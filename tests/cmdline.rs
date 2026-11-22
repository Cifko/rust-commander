//! Integration tests for `cmdline::{parse, resolve_cd_target}`, per
//! docs/DESIGN.md T42 (F12.5, F12.6, F12.9). Both functions are pure (no
//! disk access), so every case here uses literal paths rather than a
//! tempdir; the disk-based F12.7-F12.9 cases (does the resolved path exist,
//! is it a directory, …) belong to T43's `AppState` tests instead.

use std::path::{Path, PathBuf};

use commander::cmdline::{parse, resolve_cd_target, CommandLine};

fn cd(arg: &str) -> CommandLine {
    CommandLine::Cd(Some(arg.to_string()))
}

// ---- parse (F12.4/F12.5) ----------------------------------------------

#[test]
fn parse_empty_and_whitespace_only_is_empty() {
    assert_eq!(parse(""), CommandLine::Empty);
    assert_eq!(parse("   "), CommandLine::Empty);
    assert_eq!(parse("\t \t"), CommandLine::Empty);
}

#[test]
fn parse_bare_cd_is_cd_none() {
    assert_eq!(parse("cd"), CommandLine::Cd(None));
    assert_eq!(parse("  cd  "), CommandLine::Cd(None));
    assert_eq!(parse("CD"), CommandLine::Cd(None));
}

#[test]
fn parse_cd_path_form() {
    assert_eq!(parse("cd src"), cd("src"));
    assert_eq!(parse("cd   src"), cd("src"));
}

#[test]
fn parse_is_case_insensitive_on_the_cd_word() {
    assert_eq!(parse("CD src"), cd("src"));
    assert_eq!(parse("Cd src"), cd("src"));
    assert_eq!(parse("cD src"), cd("src"));
}

#[test]
fn parse_cd_dotdot_without_a_space() {
    assert_eq!(parse("cd.."), cd(".."));
    assert_eq!(parse("CD.."), cd(".."));
}

#[test]
fn parse_cd_backslash_without_a_space() {
    assert_eq!(parse(r"cd\x"), cd(r"\x"));
    assert_eq!(parse(r"cd\Code"), cd(r"\Code"));
    assert_eq!(parse(r"cd \"), cd(r"\"));
}

#[test]
fn parse_cd_slash_d_switch_is_accepted_and_ignored_any_case() {
    assert_eq!(parse(r"cd /d C:\Program Files"), cd(r"C:\Program Files"));
    assert_eq!(parse(r"cd /D C:\Program Files"), cd(r"C:\Program Files"));
    assert_eq!(parse("cd /d src"), cd("src"));
}

#[test]
fn parse_cd_with_quoted_path_keeps_the_quotes_for_resolve() {
    // F12.6 (not parse) is what strips the quotes; parse just hands the
    // trimmed argument text straight through.
    assert_eq!(
        parse(r#"cd "C:\Program Files""#),
        cd(r#""C:\Program Files""#)
    );
}

// ---- parse: the F21.9 examples and Q75 (anything else is Run) ----------

fn run(text: &str) -> CommandLine {
    CommandLine::Run(text.to_string())
}

#[test]
fn parse_dir_with_a_switch_is_run() {
    assert_eq!(parse("dir /b"), run("dir /b"));
}

#[test]
fn parse_surrounding_whitespace_is_trimmed_before_run() {
    // F21.2: the command is the trimmed field text, exactly as typed inside.
    assert_eq!(parse("  git status  "), run("git status"));
}

#[test]
fn parse_metacharacters_are_passed_through_unchanged() {
    assert_eq!(parse("dir & pause"), run("dir & pause"));
}

#[test]
fn parse_cdx_is_run_not_a_cd_typo() {
    // "cdx" starts with "cd" but the rest is neither whitespace nor `.`/`\`,
    // so it must NOT be parsed as `cd x` (Q75).
    assert_eq!(parse("cdx"), run("cdx"));
}

#[test]
fn parse_chdir_is_run() {
    assert_eq!(parse("chdir"), run("chdir"));
    assert_eq!(parse("chdir src"), run("chdir src"));
}

#[test]
fn parse_cd_slash_d_without_a_space_is_run() {
    // Q75: `cd/d x` is not one of the F12.5 forms, so it goes to the terminal.
    assert_eq!(parse("cd/d x"), run("cd/d x"));
}

#[test]
fn parse_notepad_with_an_argument_is_run() {
    assert_eq!(parse("notepad a.txt"), run("notepad a.txt"));
}

#[test]
fn parse_cd_forms_from_f21_9_are_cd_not_run() {
    assert_eq!(parse("cd src"), cd("src"));
    assert_eq!(parse("CD .."), cd(".."));
    assert_eq!(parse(r"cd \"), cd(r"\"));
    assert_eq!(parse("cd nosuch"), cd("nosuch"));
    assert_eq!(parse(r"cd /d C:\Code\proj"), cd(r"C:\Code\proj"));
}

#[test]
fn parse_other_words_are_run_with_the_first_word_intact() {
    assert_eq!(parse("copy a b"), run("copy a b"));
    // Leading whitespace is trimmed before the text is handed over.
    assert_eq!(parse("  dir  /w"), run("dir  /w"));
}

// ---- resolve_cd_target (F12.6/F12.9) -----------------------------------

fn proj() -> PathBuf {
    PathBuf::from(r"D:\Code\proj")
}

/// Resolves `arg` and renders it back to its exact string form, so tests can
/// assert on case, separators, trailing backslashes and literal `.`/`..`
/// handling that `PathBuf`'s `PartialEq` would silently paper over on
/// Windows (it case-folds drive letters, and treats `/` vs `\`, a trailing
/// separator, and interior `.` components as equal).
#[cfg(windows)]
fn res(cur: &Path, arg: &str) -> String {
    resolve_cd_target(cur, arg)
        .expect("resolves")
        .into_os_string()
        .into_string()
        .expect("valid utf-8")
}

#[cfg(windows)]
#[test]
fn resolve_relative_path_joins_onto_current() {
    assert_eq!(
        resolve_cd_target(&proj(), "src"),
        Ok(PathBuf::from(r"D:\Code\proj\src"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_dotdot_without_a_space_form() {
    // `cd..`: parse() hands resolve_cd_target the bare `..` argument.
    assert_eq!(
        resolve_cd_target(&proj(), ".."),
        Ok(PathBuf::from(r"D:\Code"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_backslash_without_a_space_form() {
    // `cd\Code`: parse() hands resolve_cd_target the `\Code` argument.
    assert_eq!(
        resolve_cd_target(&proj(), r"\Code"),
        Ok(PathBuf::from(r"D:\Code"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_slash_d_argument_after_switch_removal() {
    // `cd /d C:\Program Files`: parse() has already stripped `/d`.
    assert_eq!(
        resolve_cd_target(&proj(), r"C:\Program Files"),
        Ok(PathBuf::from(r"C:\Program Files"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_quoted_path() {
    assert_eq!(
        resolve_cd_target(&proj(), r#""C:\Program Files""#),
        Ok(PathBuf::from(r"C:\Program Files"))
    );
}

#[test]
fn resolve_single_stray_quote_is_left_alone() {
    // Not a matched pair, so it stays part of the path text (no crash /
    // special-casing beyond "one pair is removed").
    let resolved = resolve_cd_target(&proj(), "\"x").expect("resolves");
    assert!(resolved.to_string_lossy().contains('"'));
}

#[cfg(windows)]
#[test]
fn resolve_doubled_quotes_leaves_only_one_pair_removed() {
    // Review fix-up (finding 3): resolving the *raw*, doubly-quoted text
    // strips only this function's own single pair, leaving one quote on
    // each side of the remaining `x`. `AppState::open_typed_path` must hand
    // this function that raw text, never a text some caller already
    // stripped once itself (which would wrongly remove a second pair here).
    let resolved = resolve_cd_target(&proj(), "\"\"x\"\"").expect("resolves");
    assert_eq!(resolved, proj().join("\"x\""));
}

#[cfg(windows)]
#[test]
fn resolve_forward_slash_counts_as_backslash() {
    assert_eq!(res(&proj(), "C:/Program Files"), r"C:\Program Files");
}

#[cfg(windows)]
#[test]
fn resolve_leading_backslash_alone_is_active_drive_root() {
    assert_eq!(resolve_cd_target(&proj(), r"\"), Ok(PathBuf::from(r"D:\")));
}

#[cfg(windows)]
#[test]
fn resolve_leading_backslash_with_path_is_rooted_on_active_drive() {
    assert_eq!(
        resolve_cd_target(&proj(), r"\Code"),
        Ok(PathBuf::from(r"D:\Code"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_drive_letter_alone_is_that_drives_root() {
    assert_eq!(resolve_cd_target(&proj(), "D:"), Ok(PathBuf::from(r"D:\")));
    assert_eq!(res(&proj(), "c:"), r"c:\");
}

#[cfg(windows)]
#[test]
fn resolve_drive_relative_path_anchors_at_that_drives_root() {
    // `D:x` -> `D:\x`: no per-drive current directory (Q48), unlike
    // cmd.exe, which would resolve this against drive D's own cwd.
    assert_eq!(
        resolve_cd_target(&proj(), "D:x"),
        Ok(PathBuf::from(r"D:\x"))
    );
    assert_eq!(
        resolve_cd_target(&proj(), "E:foo"),
        Ok(PathBuf::from(r"E:\foo"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_absolute_drive_path_is_used_as_is() {
    assert_eq!(
        resolve_cd_target(&proj(), r"D:\x\y"),
        Ok(PathBuf::from(r"D:\x\y"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_mid_path_drive_component_does_not_reset_the_anchor() {
    // A typo/bad paste like `C:\x\D:\y` must not let the mid-path `D:`
    // trigger `PathBuf::push`'s Windows-specific "pushing something that
    // parses as a drive prefix replaces the whole accumulated path"
    // behavior. If it did, this would silently resolve to the relative,
    // non-absolute `D:y` instead of staying anchored and absolute.
    assert_eq!(res(&proj(), r"C:\x\D:\y"), r"C:\x\D:\y");
    assert!(resolve_cd_target(&proj(), r"C:\x\D:\y")
        .expect("resolves")
        .is_absolute());
}

#[cfg(windows)]
#[test]
fn resolve_mid_path_drive_component_in_a_relative_path_is_literal() {
    // `foo\C:` (relative to `current`) must stay anchored under `current`,
    // not silently collapse down to just `C:`.
    assert_eq!(res(&proj(), r"foo\C:"), r"D:\Code\proj\foo\C:");
}

#[cfg(windows)]
#[test]
fn resolve_dotdot_past_the_root_stays_at_the_root() {
    assert_eq!(
        resolve_cd_target(&proj(), r"..\..\..\.."),
        Ok(PathBuf::from(r"D:\"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_dotdot_past_the_root_on_an_explicit_drive_path() {
    assert_eq!(
        resolve_cd_target(&proj(), r"D:\x\..\..\.."),
        Ok(PathBuf::from(r"D:\"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_dot_component_is_a_no_op() {
    assert_eq!(res(&proj(), r".\src"), r"D:\Code\proj\src");
}

#[cfg(windows)]
#[test]
fn resolve_trailing_backslash_is_dropped() {
    assert_eq!(res(&proj(), r"src\"), r"D:\Code\proj\src");
}

#[cfg(windows)]
#[test]
fn resolve_trailing_backslash_on_a_drive_root_is_kept() {
    assert_eq!(
        resolve_cd_target(&proj(), r"D:\"),
        Ok(PathBuf::from(r"D:\"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_keeps_the_case_the_user_typed() {
    assert_eq!(res(&proj(), "c:"), r"c:\");
    assert_eq!(res(&proj(), r"c:\users"), r"c:\users");
    // `PathBuf`'s `PartialEq` compares `Normal` components byte-for-byte
    // (only drive-prefix comparison is case-insensitive), so this one is a
    // meaningful check as-is.
    assert_eq!(
        resolve_cd_target(&proj(), "SRC"),
        Ok(PathBuf::from(r"D:\Code\proj\SRC"))
    );
}

#[cfg(windows)]
#[test]
fn resolve_full_f12_9_walkthrough() {
    let current = proj();
    assert_eq!(
        resolve_cd_target(&current, "src"),
        Ok(PathBuf::from(r"D:\Code\proj\src"))
    );
    assert_eq!(
        resolve_cd_target(&current, ".."),
        Ok(PathBuf::from(r"D:\Code"))
    );
    assert_eq!(resolve_cd_target(&current, r"\"), Ok(PathBuf::from(r"D:\")));
    assert_eq!(
        resolve_cd_target(&current, r"\Code"),
        Ok(PathBuf::from(r"D:\Code"))
    );
    assert_eq!(
        resolve_cd_target(&current, r#""C:\Program Files""#),
        Ok(PathBuf::from(r"C:\Program Files"))
    );
    assert_eq!(res(&current, "C:/Program Files"), r"C:\Program Files");
    assert_eq!(res(&current, "c:"), r"c:\");
    assert_eq!(
        resolve_cd_target(&current, r"..\..\..\.."),
        Ok(PathBuf::from(r"D:\"))
    );
    // "cd nosuch" and "cd a.txt" resolve successfully here (existence and
    // file-vs-directory checks are T43's job, done against the real disk);
    // this only confirms the pure resolution.
    assert_eq!(
        resolve_cd_target(&current, "nosuch"),
        Ok(PathBuf::from(r"D:\Code\proj\nosuch"))
    );
    assert_eq!(
        resolve_cd_target(&current, "a.txt"),
        Ok(PathBuf::from(r"D:\Code\proj\a.txt"))
    );
}

/// Sanity check that `resolve_cd_target`'s signature takes `&Path`, not
/// `&PathBuf`, per DESIGN.md's `cmdline.rs` interface.
#[cfg(windows)]
#[test]
fn resolve_cd_target_accepts_a_path_reference() {
    let current: &Path = &proj();
    assert_eq!(
        resolve_cd_target(current, "src"),
        Ok(PathBuf::from(r"D:\Code\proj\src"))
    );
}

// ---- resolve_cd_target off Windows (F23.12, later pass T73) -------------

#[cfg(unix)]
#[test]
fn resolve_cd_target_absolute_path_off_windows() {
    assert_eq!(
        resolve_cd_target(Path::new("/home/me"), "/tmp"),
        Ok(PathBuf::from("/tmp"))
    );
}

#[cfg(unix)]
#[test]
fn resolve_cd_target_dotdot_at_root_stays_at_root_off_windows() {
    assert_eq!(
        resolve_cd_target(Path::new("/"), ".."),
        Ok(PathBuf::from("/"))
    );
}

#[cfg(unix)]
#[test]
fn resolve_cd_target_relative_subfolder_off_windows() {
    assert_eq!(
        resolve_cd_target(Path::new("/home/me"), "a/b"),
        Ok(PathBuf::from("/home/me/a/b"))
    );
}

#[cfg(unix)]
#[test]
fn resolve_cd_target_quoted_name_with_a_space_off_windows() {
    assert_eq!(
        resolve_cd_target(Path::new("/home/me"), r#""x y""#),
        Ok(PathBuf::from("/home/me/x y"))
    );
}

#[cfg(unix)]
#[test]
fn resolve_cd_target_keeps_a_backslash_inside_a_name_off_windows() {
    // F23.12: "`\` is an ordinary character" off Windows - never a
    // separator, so it stays part of the one component it's typed in.
    assert_eq!(
        resolve_cd_target(Path::new("/home/me"), r"fo\o"),
        Ok(PathBuf::from("/home/me/fo\\o"))
    );
}
