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
        r#"start "" "C:\Program Files\View\v.exe" "D:\x\a.txt""#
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
        r#"start "" "notepad.exe" "D:\x\a.txt""#
    );
    assert_eq!(
        start_line(&file_request("", file, cwd)),
        r#"start "" "D:\x\a.txt""#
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
