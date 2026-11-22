//! Integration tests for `launch.rs` (F21, F22; docs/DESIGN.md T62, 5.8
//! "Launching"). The pure helpers are checked directly. Requests are checked
//! through a recording launcher, never `SystemLauncher`, so no test starts a
//! program.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use commander::launch::{
    comspec, expand_terminal_arguments, file_request, program_text, start_line, terminal_request,
    LaunchArgs, LaunchRequest, Launcher,
};
use commander::settings::ProgramSettings;

/// A launcher that records every request and returns a scripted result. Used
/// only by these tests (5.8 "Launching": tests use a recording launcher).
struct Recording {
    requests: Rc<RefCell<Vec<LaunchRequest>>>,
    result: Result<(), String>,
}

impl Launcher for Recording {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        self.requests.borrow_mut().push(request.clone());
        self.result.clone()
    }
}

// ---- program_text (F21.4, F22.4) ----------------------------------------

#[test]
fn program_text_trims_and_removes_one_pair_of_quotes() {
    assert_eq!(
        program_text(r#"  "C:\Program Files\x.exe"  "#),
        Some(PathBuf::from(r"C:\Program Files\x.exe"))
    );
}

#[test]
fn program_text_of_empty_or_blank_is_none() {
    assert_eq!(program_text(""), None);
    assert_eq!(program_text("   "), None);
}

#[test]
fn program_text_leaves_a_plain_name_unchanged() {
    assert_eq!(
        program_text("notepad.exe"),
        Some(PathBuf::from("notepad.exe"))
    );
}

// ---- expand_terminal_arguments (F21.4) ----------------------------------

#[test]
fn expand_replaces_the_placeholder() {
    assert_eq!(
        expand_terminal_arguments("/K {command}", "dir /b"),
        "/K dir /b"
    );
}

#[test]
fn expand_replaces_every_placeholder() {
    assert_eq!(
        expand_terminal_arguments("{command} & {command}", "dir"),
        "dir & dir"
    );
}

#[test]
fn expand_without_a_placeholder_appends_a_space_and_the_command() {
    assert_eq!(expand_terminal_arguments("-e", "dir /b"), "-e dir /b");
}

#[test]
fn expand_with_an_empty_template_gives_the_command_alone() {
    assert_eq!(expand_terminal_arguments("", "dir /b"), "dir /b");
}

// ---- terminal_request (F21.3, F21.4, F21.9) -----------------------------

#[test]
fn terminal_request_default_runs_comspec_with_k() {
    let cwd = Path::new(r"D:\Code\proj");
    let comspec = Path::new(r"C:\Windows\system32\cmd.exe");
    let request = terminal_request(&ProgramSettings::default(), "dir /b", cwd, comspec);
    assert_eq!(
        request,
        LaunchRequest::Program {
            program: comspec.to_path_buf(),
            args: LaunchArgs::Raw("/K dir /b".to_string()),
            cwd: cwd.to_path_buf(),
        }
    );
}

#[test]
fn terminal_request_custom_program_examples() {
    let cwd = Path::new(r"D:\Code\proj");
    let comspec = Path::new(r"C:\Windows\system32\cmd.exe");

    let pwsh = ProgramSettings {
        terminal: "pwsh.exe".to_string(),
        terminal_arguments: "-NoExit -Command {command}".to_string(),
        ..ProgramSettings::default()
    };
    assert_eq!(
        terminal_request(&pwsh, "Get-ChildItem", cwd, comspec),
        LaunchRequest::Program {
            program: PathBuf::from("pwsh.exe"),
            args: LaunchArgs::Raw("-NoExit -Command Get-ChildItem".to_string()),
            cwd: cwd.to_path_buf(),
        }
    );

    let quoted = ProgramSettings {
        terminal: r#""C:\Tools\term.exe""#.to_string(),
        terminal_arguments: "-e".to_string(),
        ..ProgramSettings::default()
    };
    assert_eq!(
        terminal_request(&quoted, "dir /b", cwd, comspec),
        LaunchRequest::Program {
            program: PathBuf::from(r"C:\Tools\term.exe"),
            args: LaunchArgs::Raw("-e dir /b".to_string()),
            cwd: cwd.to_path_buf(),
        }
    );
}

// ---- file_request (F22.2, F22.4) ----------------------------------------

#[test]
fn file_request_default_uses_the_association() {
    let file = Path::new(r"D:\x\a.txt");
    let cwd = Path::new(r"D:\x");
    assert_eq!(
        file_request("", file, cwd),
        LaunchRequest::Associated {
            file: file.to_path_buf(),
            cwd: cwd.to_path_buf(),
        }
    );
}

#[test]
fn file_request_custom_program_passes_the_file_as_one_argument() {
    let file = Path::new(r"D:\x\a.txt");
    let cwd = Path::new(r"D:\x");
    let request = file_request("notepad.exe", file, cwd);
    assert!(matches!(
        request,
        LaunchRequest::Program {
            args: LaunchArgs::File(ref f),
            ..
        } if f == file
    ));
    assert_eq!(
        request,
        LaunchRequest::Program {
            program: PathBuf::from("notepad.exe"),
            args: LaunchArgs::File(file.to_path_buf()),
            cwd: cwd.to_path_buf(),
        }
    );
}

/// The recording launcher is what the app tests use, so check it here too:
/// it records each request and hands back the scripted result.
#[test]
fn recording_launcher_records_and_returns_the_scripted_result() {
    let requests = Rc::new(RefCell::new(Vec::new()));
    let launcher = Recording {
        requests: Rc::clone(&requests),
        result: Err("scripted failure".to_string()),
    };
    let request = file_request("", Path::new(r"D:\x\a.txt"), Path::new(r"D:\x"));
    assert_eq!(
        launcher.launch(&request),
        Err("scripted failure".to_string())
    );
    assert_eq!(requests.borrow().as_slice(), &[request]);
}

// ---- Added by the tester: F21.9 / F22.8 examples through `start_line` -----

/// F21.9: `dir & pause` runs as `/K dir & pause`; the hidden line escapes the
/// `&` so `cmd /C` does not split the command.
#[test]
fn f21_9_dir_and_pause_start_line() {
    let request = terminal_request(
        &ProgramSettings::default(),
        "dir & pause",
        Path::new(r"D:\Code\proj"),
        Path::new(r"C:\Windows\system32\cmd.exe"),
    );
    assert_eq!(
        start_line(&request),
        r#"start "" "C:\Windows\system32\cmd.exe" /K dir ^& pause"#
    );
}

/// F21.9: custom `"C:\Tools\term.exe"` with `-e` and `dir /b`.
#[test]
fn f21_9_custom_quoted_terminal_start_line() {
    let settings = ProgramSettings {
        terminal: r#""C:\Tools\term.exe""#.to_string(),
        terminal_arguments: "-e".to_string(),
        ..ProgramSettings::default()
    };
    let request = terminal_request(
        &settings,
        "dir /b",
        Path::new(r"D:\Code\proj"),
        Path::new(r"C:\Windows\system32\cmd.exe"),
    );
    assert_eq!(
        start_line(&request),
        r#"start "" "C:\Tools\term.exe" -e dir /b"#
    );
}

/// F21.9: `pwsh.exe -NoExit -Command Get-ChildItem`, with the working folder
/// kept as the panel's path.
#[test]
fn f21_9_custom_pwsh_request_keeps_the_panel_folder() {
    let settings = ProgramSettings {
        terminal: "pwsh.exe".to_string(),
        terminal_arguments: "-NoExit -Command {command}".to_string(),
        ..ProgramSettings::default()
    };
    let cwd = Path::new(r"D:\Code\proj");
    let request = terminal_request(
        &settings,
        "Get-ChildItem",
        cwd,
        Path::new(r"C:\Windows\system32\cmd.exe"),
    );
    assert_eq!(
        request,
        LaunchRequest::Program {
            program: PathBuf::from("pwsh.exe"),
            args: LaunchArgs::Raw("-NoExit -Command Get-ChildItem".to_string()),
            cwd: cwd.to_path_buf(),
        }
    );
}

/// F22.8: viewer `"C:\Program Files\View\v.exe"` (typed with quotes) starts
/// `C:\Program Files\View\v.exe` with the file as its one quoted argument.
#[test]
fn f22_8_quoted_viewer_with_spaces_is_unquoted_and_gets_the_file() {
    let file = Path::new(r"D:\x\a.txt");
    let request = file_request(r#""C:\Program Files\View\v.exe""#, file, Path::new(r"D:\x"));
    assert_eq!(
        request,
        LaunchRequest::Program {
            program: PathBuf::from(r"C:\Program Files\View\v.exe"),
            args: LaunchArgs::File(file.to_path_buf()),
            cwd: PathBuf::from(r"D:\x"),
        }
    );
    assert_eq!(
        start_line(&request),
        r#"start "" "C:\Program Files\View\v.exe" "%COMMANDER_LAUNCH_FILE%""#
    );
}

/// F22.8: editor `notepad.exe` gives `notepad.exe "D:\x\a.txt"`, and the
/// default (empty) setting gives the association with no program at all.
#[test]
fn f22_8_editor_notepad_start_line_and_default_association() {
    let file = Path::new(r"D:\x\a.txt");
    let cwd = Path::new(r"D:\x");
    assert_eq!(
        start_line(&file_request("notepad.exe", file, cwd)),
        r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
    );
    assert_eq!(
        start_line(&file_request("", file, cwd)),
        r#"start "" "%COMMANDER_LAUNCH_FILE%""#
    );
}

/// F21.4/F22.4: a blank quoted setting is the same as an empty one (no
/// program), and a lone quote is kept as text (only a pair is removed).
#[test]
fn program_text_quoted_blank_is_none_and_a_lone_quote_is_kept() {
    assert_eq!(program_text(r#""   ""#), None);
    assert_eq!(program_text(r#""""#), None);
    assert_eq!(program_text(r#""abc"#), Some(PathBuf::from(r#""abc"#)));
}

/// Q74's documented cost: Enter/F38 and F3/F4 open a file through
/// `LaunchRequest::Associated`/`LaunchArgs::File`, whose path is real file
/// system data, not shell text - a file literally named with a
/// `%NAME%`-shaped substring (here `%TEMP%`, almost always a defined
/// environment variable) must still reach the right path, not get expanded
/// or silently rewritten by the hidden `cmd /C` line. Fixed structurally:
/// the file's own text never appears on the line at all, whatever it
/// contains - `start_line` always emits the `%COMMANDER_LAUNCH_FILE%`
/// placeholder, which `launch_system` resolves through the real
/// environment variable it sets on the hidden `cmd`'s own environment (see
/// `real_cmd_exe_expands_the_launch_file_env_var_exactly_once` below for an
/// empirical check of that mechanism against a real, hidden `cmd.exe`).
#[test]
fn file_association_start_line_never_embeds_a_percent_named_files_text() {
    let file = Path::new(r"D:\x\report%TEMP%.txt");
    let cwd = Path::new(r"D:\x");
    assert_eq!(
        start_line(&file_request("", file, cwd)),
        r#"start "" "%COMMANDER_LAUNCH_FILE%""#
    );
    assert_eq!(
        start_line(&file_request("notepad.exe", file, cwd)),
        r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
    );
}

/// Empirically confirms, against a real (hidden, windowless) `cmd.exe`
/// rather than just string shapes, the behaviour the env-var fix above
/// relies on: `cmd` expands a `%NAME%` environment-variable reference
/// exactly once and does not re-scan the substituted value for further
/// `%`-patterns, and a metacharacter (`&`) inside the quotes that wrap the
/// reference stays literal rather than being treated as a command
/// separator. Uses the exact `<ComSpec> /C ...`, `CREATE_NO_WINDOW` shape
/// `launch_system` itself uses (duplicated here rather than calling it,
/// since `launch_system` fires-and-forgets with no way to capture output);
/// no window is ever shown and nothing but `cmd.exe` is spawned.
///
/// This test previously would have caught the broken `%%`-doubling
/// approach it replaced: doubling every `%` in the file's text and
/// embedding that directly turned `report%TEMP%.txt` -> `report%%TEMP%%.txt`,
/// which `cmd` does NOT collapse back to a single `%` on a `/C` line (that
/// rule is batch-file-only) - the inner `%TEMP%` still expanded, and an
/// unrelated plain `%` in a file name (`100%done.txt` -> `100%%done.txt`)
/// was corrupted into a name that no longer existed on disk.
#[cfg(windows)]
#[test]
fn real_cmd_exe_expands_the_launch_file_env_var_exactly_once() {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    for value in [
        r"D:\x\report%TEMP%.txt",
        r"D:\x\100%done.txt",
        r"D:\x\a & b.txt",
    ] {
        // `cmd.exe` directly, not `comspec()`: this test is about real
        // `cmd.exe` behaviour, and `comspec_reads_the_environment_and_
        // falls_back_to_cmd_exe` below briefly sets `ComSpec` to a fake
        // path while it runs (in the same test binary, possibly in
        // parallel) - going through `comspec()` here would risk an
        // intermittent spawn failure against that fake path.
        let output = std::process::Command::new("cmd.exe")
            .raw_arg(format!(
                r#"/C echo "%{}%""#,
                commander::launch::LAUNCH_FILE_ENV_VAR
            ))
            .env(commander::launch::LAUNCH_FILE_ENV_VAR, value)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .expect("cmd.exe should run for this test");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(stdout.trim(), format!("\"{value}\""), "value={value}");
    }
}

/// Decodes the bytes `cmd.exe /U ...` writes to a redirected pipe: UTF-16LE,
/// with no BOM observed in practice on this machine, trimmed of the
/// trailing `\r\n` `echo` appends. `/U` is what lets this test round-trip
/// non-ASCII text through `cmd.exe`'s redirected output reliably, instead of
/// depending on whatever OEM code page the console would otherwise use.
#[cfg(windows)]
fn decode_cmd_u_output(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair))
        .collect();
    if units.first() == Some(&0xFEFF) {
        units.remove(0); // a BOM, if this cmd.exe build emits one.
    }
    String::from_utf16_lossy(&units)
        .trim_end_matches(['\r', '\n'])
        .to_string()
}

/// Runs `cmd.exe /U /C echo "%COMMANDER_LAUNCH_FILE%"` in a hidden,
/// windowless console with `LAUNCH_FILE_ENV_VAR` set to `value`, and returns
/// the decoded, trimmed output - the same shape `launch_system` itself
/// spawns, duplicated here (as the existing
/// `real_cmd_exe_expands_the_launch_file_env_var_exactly_once` already does)
/// since `launch_system` fires-and-forgets with no way to capture output.
#[cfg(windows)]
fn echo_launch_file_env_var(value: &str) -> String {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let output = std::process::Command::new("cmd.exe")
        .raw_arg(format!(
            r#"/U /C echo "%{}%""#,
            commander::launch::LAUNCH_FILE_ENV_VAR
        ))
        .env(commander::launch::LAUNCH_FILE_ENV_VAR, value)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .expect("cmd.exe should run for this test");
    decode_cmd_u_output(&output.stdout)
}

/// Point 5 of the acceptance pass: more adversarial values through real,
/// windowless `cmd.exe`, beyond what
/// `real_cmd_exe_expands_the_launch_file_env_var_exactly_once` already
/// covers - a file literally named the placeholder text itself, multiple
/// separate `%NAME%` patterns in one name, a non-ASCII name alongside a `%`,
/// and a 260+ character path (Windows' traditional `MAX_PATH`). A literal
/// `"` cannot legitimately appear in a real Windows file name - `"` is one
/// of the reserved characters (`< > : " / \ | ? *`) the file system itself
/// rejects - so that case is not exercised here; it is not a real file-
/// launching scenario to capture from the reference app.
#[cfg(windows)]
#[test]
fn real_cmd_exe_expands_the_launch_file_env_var_for_more_adversarial_values() {
    let long_name = format!(r"D:\x\{}.txt", "a".repeat(260));
    assert!(
        long_name.len() > 260,
        "the value itself must exceed MAX_PATH"
    );

    for value in [
        r"D:\x\%COMMANDER_LAUNCH_FILE%.txt".to_string(),
        r"D:\x\%TEMP%_%HOMEPATH%_report.txt".to_string(),
        r"D:\x\résumé%TEMP%日本語.txt".to_string(),
        long_name,
    ] {
        assert_eq!(
            echo_launch_file_env_var(&value),
            format!("\"{value}\""),
            "value={value}"
        );
    }
}

/// Point 4 of the acceptance pass: each launch gets a correct, fresh value
/// for `LAUNCH_FILE_ENV_VAR` - a second file launched after a first does not
/// leak or concatenate the first value. `launch_system` sets the variable
/// with `Command::env` on each spawned child independently (never through a
/// process-wide `std::env::set_var`), so this is true by construction, but
/// this proves it empirically against real `cmd.exe`, two separate spawns in
/// a row, the same windowless shape as the other real-`cmd.exe` tests here.
#[cfg(windows)]
#[test]
fn real_cmd_exe_second_launch_does_not_leak_or_stack_the_first_files_value() {
    let first = echo_launch_file_env_var(r"D:\x\first.txt");
    assert_eq!(first, r#""D:\x\first.txt""#);

    let second = echo_launch_file_env_var(r"D:\x\second%TEMP%.txt");
    assert_eq!(second, r#""D:\x\second%TEMP%.txt""#);
    assert_ne!(
        second, first,
        "the second launch's child must not still see the first launch's value"
    );

    // And a third, back to a value sharing a prefix with the first, to rule
    // out any accidental "sticky" value left over from the second spawn.
    let third = echo_launch_file_env_var(r"D:\x\first_again.txt");
    assert_eq!(third, r#""D:\x\first_again.txt""#);
}

/// Point 5 continued: the "empty-ish" edge case a real file path cannot
/// legitimately hit (a file's path is never the empty string, and
/// `launch_system` always sets the variable before spawning, so it is never
/// literally unset either) - captured anyway as a defensive, documentary
/// check of `cmd.exe`'s own behaviour at that boundary.
///
/// This test's first assertion (`env_remove`, truly never set) was written
/// expecting a *second*, different outcome for `Command::env(VAR, "")`
/// (defined but empty): that `%NAME%` would expand to nothing. Running it
/// for real on Windows disproved that - `Command::env` with an empty value
/// produces the exact same literal, unexpanded `%COMMANDER_LAUNCH_FILE%`
/// text as never setting the variable at all. That tracks with the Win32
/// environment block, which cannot represent a `NAME=` entry with an empty
/// value - `SetEnvironmentVariableW` (which `Command::env` ultimately uses)
/// documents that an empty value deletes the variable instead of setting it
/// to empty - so "defined but empty" is not actually a distinct state to
/// test on Windows at all. The test now asserts the single, correct
/// outcome instead of the wrong one it started with.
#[cfg(windows)]
#[test]
fn real_cmd_exe_leaves_an_undefined_or_empty_reference_as_literal_text() {
    use std::os::windows::process::CommandExt;
    use std::process::Stdio;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn echo_without_setting_the_var() -> String {
        let output = std::process::Command::new("cmd.exe")
            .raw_arg(format!(
                r#"/U /C echo "%{}%""#,
                commander::launch::LAUNCH_FILE_ENV_VAR
            ))
            // Guards against the (unlikely) case where this very variable
            // happens to already be set in the ambient environment this
            // test binary inherited.
            .env_remove(commander::launch::LAUNCH_FILE_ENV_VAR)
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output()
            .expect("cmd.exe should run for this test");
        decode_cmd_u_output(&output.stdout)
    }

    assert_eq!(
        echo_without_setting_the_var(),
        r#""%COMMANDER_LAUNCH_FILE%""#,
        "a truly undefined %NAME% reference is left as literal text"
    );
    assert_eq!(
        echo_launch_file_env_var(""),
        r#""%COMMANDER_LAUNCH_FILE%""#,
        "Command::env with an empty value is indistinguishable from never \
         setting the variable at all on Windows (Win32 cannot represent an \
         empty-valued entry), so it is also left as literal text"
    );
}

// ---- is_program_file / is_unix_executable off Windows (F22.3, F23.12,
// later pass T73) -----------------------------------------------------------

/// F22.3/F23.12: off Windows, `is_program_file` uses the Unix extension list
/// (`.app`, `.command`, `.sh`, `.desktop`, `.appimage`, `.run`), case-
/// insensitively, and ignores `pathext` entirely (a Windows-only concept).
#[cfg(unix)]
#[test]
fn is_program_file_unix_extension_list() {
    use commander::launch::is_program_file;

    for name in [
        "Installer.app",
        "run.command",
        "setup.SH",
        "app.desktop",
        "Tool.AppImage",
        "install.run",
    ] {
        assert!(is_program_file(name, None), "{name}");
        // `pathext` is ignored off Windows either way.
        assert!(is_program_file(name, Some(".COM;.EXE")), "{name}");
    }
    for name in ["a.txt", "README", "archive.tar.gz", ".gitignore", "a.", ""] {
        assert!(!is_program_file(name, None), "{name}");
    }
}

/// F22.3/F23.12: off Windows, an extensionless file's execute permission bit
/// is what makes it a "program" (`is_program_file` alone never catches a
/// no-extension name) - mode `0o755` (owner/group/other all executable) is
/// true, `0o644` (no execute bit anywhere) is false, against two real files
/// on disk.
#[cfg(unix)]
#[test]
fn is_unix_executable_mode_0755_against_0644() {
    use commander::launch::is_unix_executable;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().expect("tempdir");

    let executable = dir.path().join("a_program");
    fs::write(&executable, b"#!/bin/sh\n").expect("write");
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).expect("chmod 0755");
    assert!(is_unix_executable(
        &fs::metadata(&executable).expect("metadata")
    ));

    let not_executable = dir.path().join("not_a_program");
    fs::write(&not_executable, b"just text\n").expect("write");
    fs::set_permissions(&not_executable, fs::Permissions::from_mode(0o644)).expect("chmod 0644");
    assert!(!is_unix_executable(
        &fs::metadata(&not_executable).expect("metadata")
    ));
}

/// F21.3: `ComSpec` names the interpreter; when it is unset or empty, the
/// default is `cmd.exe`. Only this test in this binary touches `ComSpec`, and
/// the original value is restored.
#[test]
fn comspec_reads_the_environment_and_falls_back_to_cmd_exe() {
    let original = std::env::var_os("ComSpec");

    std::env::set_var("ComSpec", r"D:\Shells\sh.exe");
    assert_eq!(comspec(), PathBuf::from(r"D:\Shells\sh.exe"));

    std::env::set_var("ComSpec", "");
    assert_eq!(comspec(), PathBuf::from("cmd.exe"));

    std::env::remove_var("ComSpec");
    assert_eq!(comspec(), PathBuf::from("cmd.exe"));

    match original {
        Some(value) => std::env::set_var("ComSpec", value),
        None => std::env::remove_var("ComSpec"),
    }
}
