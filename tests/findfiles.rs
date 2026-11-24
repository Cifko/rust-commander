//! T254 (F50): integration tests for `findfiles::walk::run` (F50.8, F50.13
//! for real folders) and `findfiles::{FindForm::validate, status_text}`
//! (F50.5, F50.15), exercised through the crate's public API only, on a
//! tempdir copy of F50's example tree (section 4, right after
//! "### F50 - Find Files"):
//!
//! ```text
//! a.txt            "Hello World" CR LF, UTF-8 without a BOM
//! b.TXT            FF FE, then "Ahoj svet" in UTF-16LE
//! c.log            9E 6C 74 FD 20 6B F4 F2   ("žltý kôň" in Windows-1250)
//! d.bin            00 4D 5A 90 00 FF
//! docs.zip         PLACEHOLDER: random bytes, not a real archive (T255's job)
//! sub\e.txt        "hello again", UTF-8
//! sub\deep\f.md    "nothing here", UTF-8
//! sub\Text\        an empty folder
//! ```
//!
//! Archives are T255's job - `docs.zip` here is a placeholder file of
//! pseudo-random bytes, never a real zip, per T254's own scope.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use commander::findfiles::mask::NameMatcher;
use commander::findfiles::walk::{run, WalkEvent};
use commander::findfiles::{
    status_text, ContentNeedle, FindEnd, FindForm, FindQuery, FindStats, FindStatus, FoundItem,
};
use encoding_rs::WINDOWS_1252;

fn write_file(path: &Path, contents: &[u8]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("mkdir_all");
    }
    let mut f = std::fs::File::create(path).expect("create file");
    f.write_all(contents).expect("write file");
}

fn mkdir_all(path: &Path) {
    std::fs::create_dir_all(path).expect("mkdir_all");
}

/// Builds F50's example tree under `root`, `docs.zip` replaced by a
/// placeholder file of pseudo-random bytes (T255 builds real archives).
fn example_tree(root: &Path) {
    write_file(&root.join("a.txt"), b"Hello World\r\n");
    let mut b_txt = vec![0xFF, 0xFE];
    b_txt.extend(b"Ahoj svet".iter().flat_map(|&b| [b, 0]));
    write_file(&root.join("b.TXT"), &b_txt);
    write_file(
        &root.join("c.log"),
        &[0x9E, 0x6C, 0x74, 0xFD, 0x20, 0x6B, 0xF4, 0xF2],
    );
    write_file(&root.join("d.bin"), &[0x00, 0x4D, 0x5A, 0x90, 0x00, 0xFF]);
    // Pseudo-random, not a real zip: its bytes have a constant step (37 mod
    // 256) between consecutive values, so no short ASCII run (e.g. "hello")
    // can ever appear in it (every needle used below has non-constant
    // letter-to-letter deltas).
    let placeholder: Vec<u8> = (0..64u32).map(|i| ((i * 37 + 11) % 256) as u8).collect();
    write_file(&root.join("docs.zip"), &placeholder);
    write_file(&root.join("sub").join("e.txt"), b"hello again");
    write_file(&root.join("sub").join("deep").join("f.md"), b"nothing here");
    mkdir_all(&root.join("sub").join("Text"));
}

fn query(root: &Path, mask: &str, subfolders: bool) -> FindQuery {
    FindQuery {
        root: root.to_path_buf(),
        root_shown: root.display().to_string(),
        names: NameMatcher::new(mask, false).expect("mask should compile"),
        subfolders,
        archives: false,
        content: None,
        ansi: WINDOWS_1252,
    }
}

fn query_regex(root: &Path, pattern: &str, subfolders: bool) -> FindQuery {
    FindQuery {
        names: NameMatcher::new(pattern, true).expect("regex should compile"),
        ..query(root, "*", subfolders)
    }
}

fn run_collect(q: &FindQuery) -> (Vec<FoundItem>, FindStats) {
    let cancel = AtomicBool::new(false);
    let mut found = Vec::new();
    let stats = run(q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.push(item);
        }
    })
    .expect("walk should finish normally");
    (found, stats)
}

fn shown(items: &[FoundItem]) -> Vec<String> {
    items.iter().map(|i| i.shown.clone()).collect()
}

const SEP: char = std::path::MAIN_SEPARATOR;

fn dir_text(path: &Path) -> String {
    format!("{}{SEP}", path.display())
}

// ---------------------------------------------------------------------
// F50.6/F50.7 name-matching examples, in order.
// ---------------------------------------------------------------------

#[test]
fn star_dot_txt_example_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, stats) = run_collect(&query(&root, "*.txt", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 7);
}

#[test]
fn question_dot_txt_example_matches_the_same_three() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "?.txt", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
}

#[test]
fn multi_part_mask_example() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "*.txt; *.md", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
            root.join("sub")
                .join("deep")
                .join("f.md")
                .display()
                .to_string(),
        ]
    );
}

#[test]
fn bare_word_matches_folder_names_too() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "te", true));
    assert_eq!(
        shown(&found),
        vec![dir_text(&root.join("sub").join("Text"))]
    );
    assert!(found[0].is_dir);
}

#[test]
fn star_and_star_dot_star_and_empty_mask_give_every_entry_in_order() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let expected = vec![
        dir_text(&root.join("sub")),
        root.join("a.txt").display().to_string(),
        root.join("b.TXT").display().to_string(),
        root.join("c.log").display().to_string(),
        root.join("d.bin").display().to_string(),
        root.join("docs.zip").display().to_string(),
        dir_text(&root.join("sub").join("deep")),
        dir_text(&root.join("sub").join("Text")),
        root.join("sub").join("e.txt").display().to_string(),
        root.join("sub")
            .join("deep")
            .join("f.md")
            .display()
            .to_string(),
    ];

    for mask in ["*", "*.*", ""] {
        let (found, _) = run_collect(&query(&root, mask, true));
        assert_eq!(shown(&found), expected, "mask {mask:?}");
    }
}

#[test]
fn regex_mode_examples() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query_regex(&root, r"^[ab]\.", true));
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
        ]
    );

    let (found2, _) = run_collect(&query_regex(&root, r"\.(md|log)$", true));
    assert_eq!(
        shown(&found2),
        vec![
            root.join("c.log").display().to_string(),
            root.join("sub")
                .join("deep")
                .join("f.md")
                .display()
                .to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// Subfolders off.
// ---------------------------------------------------------------------

#[test]
fn subfolders_off_only_lists_the_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "*", false));
    assert_eq!(
        shown(&found),
        vec![
            dir_text(&root.join("sub")),
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("c.log").display().to_string(),
            root.join("d.bin").display().to_string(),
            root.join("docs.zip").display().to_string(),
        ]
    );
}

// ---------------------------------------------------------------------
// Content search.
// ---------------------------------------------------------------------

#[test]
fn content_hello_finds_a_txt_and_sub_e_txt_never_folders() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let mut q = query(&root, "*", true);
    q.content = Some(ContentNeedle::Text {
        text: "hello".to_string(),
        case_sensitive: false,
    });
    let (found, _) = run_collect(&q);
    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert!(found.iter().all(|f| !f.is_dir));
}

// ---------------------------------------------------------------------
// FoundItem's exact fields for a folder result.
// ---------------------------------------------------------------------

#[test]
fn found_item_fields_for_sub_text_folder() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let (found, _) = run_collect(&query(&root, "te", true));
    assert_eq!(found.len(), 1);
    let item = &found[0];
    assert_eq!(item.folder, root.join("sub"));
    assert_eq!(item.name, "Text");
    assert!(item.is_dir);
    assert!(item.shown.ends_with(SEP));
}

// ---------------------------------------------------------------------
// Windows-only: a directory junction is a candidate, never entered.
// ---------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn directory_junction_is_a_candidate_but_never_entered() {
    use std::process::Command;

    let dir = tempfile::tempdir().expect("tempdir");
    let base = dir.path();
    let root = base.join("t");
    example_tree(&root);

    // The junction points at the root's own PARENT folder - the actual
    // upward/cyclic case that matters for an iterative walker (Q12): if it
    // were (wrongly) entered, the walker would re-discover `root` itself
    // through the link and could loop forever. `base` (the parent) holds a
    // marker file that must never show up as a result.
    write_file(&base.join("should_not_appear.txt"), b"nope");

    let link = root.join("link_to_parent");
    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(&link)
        .arg(base)
        .status()
        .expect("mklink should run");
    assert!(status.success(), "mklink /J failed for {link:?}");

    let (found, _) = run_collect(&query(&root, "*", true));

    assert!(found.iter().any(|f| f.name == "link_to_parent" && f.is_dir));
    assert!(!found.iter().any(|f| f.name == "should_not_appear.txt"));
}

// ---------------------------------------------------------------------
// Windows-only: an access-denied subfolder counts as unreadable.
// ---------------------------------------------------------------------

#[cfg(windows)]
struct DenyReadGuard {
    path: PathBuf,
    username: String,
}

#[cfg(windows)]
impl DenyReadGuard {
    fn new(path: &Path) -> Self {
        use std::process::Command;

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
        use std::process::Command;

        let _ = Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg(&self.username)
            .status();
    }
}

#[cfg(windows)]
#[test]
fn access_denied_subfolder_counts_as_unreadable_and_the_walk_goes_on() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let locked = root.join("sub").join("deep");
    // Declared after `dir`, so it drops (restoring access) before `dir`
    // drops (recursively deleting the tree), even on panic.
    let _guard = DenyReadGuard::new(&locked);

    // F50.15's own worked example: mask `*.txt`, `deep` (the only folder
    // holding a `.md` file) denied. `a.txt`, `b.TXT` and `sub\e.txt` still
    // match - this demonstrates the walk actually continues past the denied
    // folder with the rest of the tree intact, not just that `f.md` itself
    // is never seen.
    let (found, stats) = run_collect(&query(&root, "*.txt", true));

    assert_eq!(
        shown(&found),
        vec![
            root.join("a.txt").display().to_string(),
            root.join("b.TXT").display().to_string(),
            root.join("sub").join("e.txt").display().to_string(),
        ]
    );
    assert_eq!(stats.checked, 6);
    assert_eq!(stats.unreadable, 1);
}

// ---------------------------------------------------------------------
// Cancel.
// ---------------------------------------------------------------------

#[test]
fn cancel_after_first_found_stops_with_exactly_one_result() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let q = query(&root, "*", true);
    let cancel = AtomicBool::new(false);
    let found: Mutex<Vec<FoundItem>> = Mutex::new(Vec::new());
    let result = run(&q, &cancel, &mut |event| {
        if let WalkEvent::Found(item) = event {
            found.lock().expect("lock").push(item);
            cancel.store(true, Ordering::Relaxed);
        }
    });
    match result {
        Err(FindEnd::Stopped(stats)) => assert_eq!(stats.found, 1),
        other => panic!("expected Err(Stopped(..)), got {other:?}"),
    }
    assert_eq!(found.lock().expect("lock").len(), 1);
}

// ---------------------------------------------------------------------
// Root failures.
// ---------------------------------------------------------------------

#[test]
fn root_failure_missing_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("does_not_exist");
    let cancel = AtomicBool::new(false);
    match run(&query(&root, "*", true), &cancel, &mut |_| {}) {
        Err(FindEnd::Failed(text)) => assert!(
            text.starts_with(&format!("Cannot open \"{}\":", root.display())),
            "unexpected text: {text:?}"
        ),
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

#[test]
fn root_failure_plain_file_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("plain.txt");
    write_file(&root, b"just a file");
    let cancel = AtomicBool::new(false);
    match run(&query(&root, "*", true), &cancel, &mut |_| {}) {
        Err(FindEnd::Failed(text)) => {
            assert_eq!(text, format!("\"{}\" is not a folder.", root.display()));
        }
        other => panic!("expected Err(Failed(..)), got {other:?}"),
    }
}

// ---------------------------------------------------------------------
// FindForm::validate (F50.5), every step's exact text, in order.
// ---------------------------------------------------------------------

fn form() -> FindForm {
    FindForm {
        root: r"C:\t".to_string(),
        ..FindForm::default()
    }
}

#[test]
fn validate_step1_bad_regex() {
    let f = FindForm {
        regex: true,
        mask: "[".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "The regular expression is not valid."
    );
}

#[test]
fn validate_step2_empty_root() {
    let f = FindForm {
        root: "   ".to_string(),
        ..form()
    };
    assert_eq!(f.validate().unwrap_err(), "Enter a folder to search in.");
}

#[test]
fn validate_step3_remote_url() {
    let f = FindForm {
        root: "sftp://h/x".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "Files on a remote server cannot be searched. Copy them to a local folder first (F5)."
    );
}

#[test]
fn validate_step4_bare_unc_server() {
    let f = FindForm {
        root: r"\\srv".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "\"\\\\srv\" lists the shares of a server and is not a folder. Open one of its shares first."
    );
}

#[test]
fn validate_step5_unc_parse_failure() {
    let f = FindForm {
        root: r"\\?\x".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "\"\\\\?\\x\" is not a supported network path."
    );
}

#[test]
fn validate_step6_not_absolute() {
    for root in ["docs", r"\x", "C:x"] {
        let f = FindForm {
            root: root.to_string(),
            ..form()
        };
        assert_eq!(
            f.validate().unwrap_err(),
            "Enter a full path to search in, for example C:\\Users.",
            "{root:?} should not be absolute"
        );
    }
}

#[test]
fn validate_step7_empty_needle_text_and_hex() {
    let f = FindForm {
        content_on: true,
        ..form()
    };
    assert_eq!(f.validate().unwrap_err(), "Enter the text to search for.");

    let f_hex = FindForm {
        content_on: true,
        hex: true,
        ..form()
    };
    assert_eq!(
        f_hex.validate().unwrap_err(),
        "Enter the bytes to search for."
    );
}

#[test]
fn validate_step8_invalid_hex() {
    let f = FindForm {
        content_on: true,
        hex: true,
        needle: "4G".to_string(),
        ..form()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "Hex bytes must be pairs of hex digits, for example 4D 5A 90."
    );
}

#[test]
fn validate_two_errors_give_the_earlier_one() {
    let f = FindForm {
        regex: true,
        mask: "[".to_string(),
        root: String::new(),
        ..FindForm::default()
    };
    assert_eq!(
        f.validate().unwrap_err(),
        "The regular expression is not valid."
    );
}

#[test]
fn validate_dot_dot_resolution() {
    let f = FindForm {
        root: r"C:\t\..\t\".to_string(),
        ..form()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, PathBuf::from(r"C:\t"));
}

/// Regression test (T254 review): a root typed with a `..` detour resolves
/// to a clean `q.root`, but a bug once built every shown path and
/// `Entering` text from `q.root_shown` (the as-typed text, kept only for
/// F50.13's two failure texts) instead - so a valid root containing `..`
/// produced visibly wrong, unresolved result paths. Every shown/entering
/// text must come from the resolved root: no `..` segment, no stray `/`.
#[test]
fn validate_then_run_uses_the_resolved_root_for_every_shown_path() {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("t");
    example_tree(&root);

    let typed = format!(r"{}\t\..\t\", dir.path().display());
    let f = FindForm {
        root: typed,
        ..FindForm::default()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, root);
    // The bug this guards against: `root_shown` is the as-typed text, which
    // legitimately differs from the resolved root and must only ever feed
    // F50.13's failure texts, never a shown/entering path.
    assert_ne!(q.root_shown, root.display().to_string());

    let cancel = AtomicBool::new(false);
    let mut found = Vec::new();
    let mut entering = Vec::new();
    let stats = run(&q, &cancel, &mut |event| match event {
        WalkEvent::Found(item) => found.push(item),
        WalkEvent::Entering(text) => entering.push(text.to_string()),
        WalkEvent::Stats(_) => {}
    })
    .expect("walk should finish normally");
    assert!(stats.found > 0, "expected results on the example tree");

    for text in found
        .iter()
        .map(|f| f.shown.as_str())
        .chain(entering.iter().map(String::as_str))
    {
        assert!(
            !text.contains(".."),
            "must not contain a `..` segment: {text:?}"
        );
        assert!(!text.contains('/'), "must use `\\` only, no `/`: {text:?}");
    }
}

#[test]
fn validate_strips_one_pair_of_quotes() {
    let f = FindForm {
        root: "\"C:\\t\"".to_string(),
        ..form()
    };
    let q = f.validate().expect("should validate");
    assert_eq!(q.root, PathBuf::from(r"C:\t"));
    assert_eq!(q.root_shown, r"C:\t");
}

#[test]
fn validate_empty_mask_means_star() {
    let f = FindForm {
        mask: "   ".to_string(),
        ..form()
    };
    let q = f.validate().expect("empty mask is not an error");
    assert!(q.names.is_match("anything.ext"));
}

// ---------------------------------------------------------------------
// status_text (F50.15).
// ---------------------------------------------------------------------

#[test]
fn status_text_examples() {
    assert_eq!(status_text(&FindStatus::Idle), (String::new(), None, false));

    let stats = FindStats {
        found: 1234,
        checked: 5000,
        unreadable: 0,
    };
    let running = FindStatus::Running {
        stats,
        current: r"C:\t\sub".to_string(),
        stopping: false,
    };
    assert_eq!(
        status_text(&running),
        (
            "Searching... 1,234 found, 5,000 files checked".to_string(),
            Some(r"C:\t\sub".to_string()),
            false
        )
    );

    let stopping = FindStatus::Running {
        stats,
        current: r"C:\t\sub".to_string(),
        stopping: true,
    };
    assert_eq!(status_text(&stopping).0, "Stopping...");

    let done = FindStats {
        found: 3,
        checked: 7,
        unreadable: 0,
    };
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Done(done))).0,
        "Done: 3 found, 7 files checked."
    );
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Stopped(done))).0,
        "Stopped: 3 found, 7 files checked."
    );

    let with_unreadable = FindStats {
        found: 2,
        checked: 6,
        unreadable: 1,
    };
    assert_eq!(
        status_text(&FindStatus::Ended(FindEnd::Done(with_unreadable))).0,
        "Done: 2 found, 6 files checked. 1 could not be read."
    );

    let (line, second, is_error) =
        status_text(&FindStatus::Ended(FindEnd::Failed("boom".to_string())));
    assert_eq!((line, second, is_error), ("boom".to_string(), None, true));

    let crashed = FindStats {
        found: 1,
        checked: 2,
        unreadable: 0,
    };
    let (line, _, is_error) = status_text(&FindStatus::Crashed(crashed));
    assert_eq!(
        line,
        "Stopped: 1 found, 2 files checked. The search ended unexpectedly."
    );
    assert!(is_error);
}
