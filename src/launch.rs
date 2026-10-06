//! Launching external programs (F21, F22), egui-free: the request types, the
//! pure string helpers that build a request and its `start` line, and the
//! [`Launcher`] trait the app calls. Only [`SystemLauncher`] touches the
//! process table, and only `main.rs` installs it (5.8 "Launching"); every test
//! uses a recording launcher instead.
//!
//! Every launch goes through a hidden `<ComSpec> /C start "" ...` (Q74), so
//! `start` does the work Explorer does: file associations, and a new console
//! with its own handles for console programs.

use std::path::{Path, PathBuf};

use crate::settings::ProgramSettings;

/// F21.3/F21.4 and F21.8: the terminal's default `Arguments:` text. The
/// default terminal (empty `terminal` setting) always runs with this, since
/// `terminal_arguments` only applies to a custom program.
pub const DEFAULT_TERMINAL_ARGUMENTS: &str = "/K {command}";

/// The placeholder `terminal_arguments` uses for the command text (F21.4).
const COMMAND_PLACEHOLDER: &str = "{command}";

/// Windows' default `PATHEXT` list, used when the variable is not set (F22.3).
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC";

/// Extensions that F22.3 counts as programs whatever `PATHEXT` says.
const EXTRA_PROGRAM_EXTENSIONS: [&str; 3] = ["msi", "scr", "lnk"];

/// `CREATE_NO_WINDOW` from `winbase.h`: the hidden `cmd` gets no console window
/// of its own (Q74). A local constant, so no `windows-sys` crate is needed.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// What the launcher is asked to start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRequest {
    /// F22.2: open `file` with its Windows file association, as a double-click
    /// in Explorer does.
    Associated { file: PathBuf, cwd: PathBuf },
    /// F21.3, F21.4, F22.4: start `program` with `args` in `cwd`.
    Program {
        program: PathBuf,
        args: LaunchArgs,
        cwd: PathBuf,
    },
}

/// The arguments of a [`LaunchRequest::Program`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchArgs {
    /// F22.4: the file's full path, passed as one quoted argument.
    File(PathBuf),
    /// F21: the verbatim argument text, after `{command}` has been replaced
    /// (see [`expand_terminal_arguments`]).
    Raw(String),
}

/// Starts a [`LaunchRequest`]. `Err` carries the full message the Error dialog
/// shows (F21.6, F22.6).
pub trait Launcher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String>;
}

/// The real launcher: runs the request through the hidden command interpreter
/// (5.8 "Launching"). Used by `main.rs` only.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemLauncher;

impl Launcher for SystemLauncher {
    fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
        launch_system(request)
    }
}

/// Starts `request` through `<ComSpec> /C start ...` in a hidden console and
/// returns without waiting for the program (5.8 "Launching" steps 2-3).
#[cfg(windows)]
fn launch_system(request: &LaunchRequest) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    let cwd = match request {
        LaunchRequest::Associated { cwd, .. } | LaunchRequest::Program { cwd, .. } => cwd,
    };
    let interpreter = comspec();
    let line = start_line(request);
    let spawned = Command::new(&interpreter)
        .raw_arg(format!("/C {line}"))
        .current_dir(cwd)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    // The child is dropped without being waited for. On Windows that neither
    // waits for nor kills the process, which is what F21.5 and F22.5 need.
    match spawned {
        Ok(_child) => Ok(()),
        Err(e) => Err(launch_error_message(&interpreter, &e.to_string())),
    }
}

/// Programs are only started on Windows (the app is Windows-only, F1).
#[cfg(not(windows))]
fn launch_system(_request: &LaunchRequest) -> Result<(), String> {
    Err("Launching programs is only supported on Windows.".to_string())
}

/// The command interpreter named by the `ComSpec` environment variable, or
/// `cmd.exe` when it is not set (F21.3).
pub fn comspec() -> PathBuf {
    std::env::var_os("ComSpec")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("cmd.exe"))
}

/// A program setting as a path (F21.4, F22.4): trimmed, with one pair of
/// surrounding double quotes removed. `None` when nothing is left, which means
/// "use the default" (F21.3, F22.2).
pub fn program_text(setting: &str) -> Option<PathBuf> {
    let trimmed = setting.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(trimmed);
    let text = unquoted.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

/// F21.4: the custom terminal's arguments with the command substituted. Every
/// `{command}` is replaced by `command` verbatim. A template with no
/// placeholder gets a space and the command appended. An empty template gives
/// the command alone.
pub fn expand_terminal_arguments(template: &str, command: &str) -> String {
    if template.trim().is_empty() {
        command.to_string()
    } else if template.contains(COMMAND_PLACEHOLDER) {
        template.replace(COMMAND_PLACEHOLDER, command)
    } else {
        format!("{template} {command}")
    }
}

/// F21.3/F21.4: the request for a command typed in the command line. The
/// default terminal runs `<comspec> /K <command>` (F21.3); a custom terminal
/// runs its program with the expanded `terminal_arguments` (F21.4). Both run in
/// `cwd`, the active panel's folder (F21.2).
pub fn terminal_request(
    p: &ProgramSettings,
    command: &str,
    cwd: &Path,
    comspec: &Path,
) -> LaunchRequest {
    let (program, arguments) = match program_text(&p.terminal) {
        None => (
            comspec.to_path_buf(),
            expand_terminal_arguments(DEFAULT_TERMINAL_ARGUMENTS, command),
        ),
        Some(program) => (
            program,
            expand_terminal_arguments(&p.terminal_arguments, command),
        ),
    };
    LaunchRequest::Program {
        program,
        args: LaunchArgs::Raw(arguments),
        cwd: cwd.to_path_buf(),
    }
}

/// F22.2/F22.4: the request that opens `file`. An empty program setting uses
/// the file's association; a custom program gets the file's full path as its
/// one quoted argument. `cwd` is the panel's folder.
pub fn file_request(program_setting: &str, file: &Path, cwd: &Path) -> LaunchRequest {
    match program_text(program_setting) {
        None => LaunchRequest::Associated {
            file: file.to_path_buf(),
            cwd: cwd.to_path_buf(),
        },
        Some(program) => LaunchRequest::Program {
            program,
            args: LaunchArgs::File(file.to_path_buf()),
            cwd: cwd.to_path_buf(),
        },
    }
}

/// F22.3: whether `file_name` is a program that its association would run.
/// Its extension, compared case-insensitively, is `.msi`, `.scr` or `.lnk`, or
/// an entry of `pathext` (the `PATHEXT` variable's value; `None` means Windows'
/// default list).
pub fn is_program_file(file_name: &str, pathext: Option<&str>) -> bool {
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    if EXTRA_PROGRAM_EXTENSIONS
        .iter()
        .any(|extra| ext.eq_ignore_ascii_case(extra))
    {
        return true;
    }
    pathext
        .unwrap_or(DEFAULT_PATHEXT)
        .split(';')
        .map(|entry| entry.trim().trim_start_matches('.'))
        .filter(|entry| !entry.is_empty())
        .any(|entry| entry.eq_ignore_ascii_case(ext))
}

/// Escapes `text` for the hidden `cmd /C` line (5.8 "Launching"): outside
/// double quotes, each of `^ & | < > ( )` gets a `^` in front. Inside quotes
/// nothing changes, and `%` is not escaped (Q74).
pub fn escape_cmd_metachars(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_quotes = false;
    for c in text.chars() {
        if c == '"' {
            in_quotes = !in_quotes;
            out.push(c);
        } else if !in_quotes && "^&|<>()".contains(c) {
            out.push('^');
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

/// The text that follows `/C ` on the hidden `cmd` line (5.8 "Launching"
/// step 1). The line starts with `start`, never with a quote, so `cmd /C`'s
/// quote-stripping rule does not apply.
pub fn start_line(request: &LaunchRequest) -> String {
    match request {
        LaunchRequest::Associated { file, .. } => {
            format!("start \"\" \"{}\"", file.display())
        }
        LaunchRequest::Program {
            program,
            args: LaunchArgs::File(file),
            ..
        } => format!(
            "start \"\" \"{}\" \"{}\"",
            program.display(),
            file.display()
        ),
        LaunchRequest::Program {
            program,
            args: LaunchArgs::Raw(tail),
            ..
        } => format!(
            "start \"\" \"{}\" {}",
            program.display(),
            escape_cmd_metachars(tail)
        ),
    }
}

/// The F21.6 / F22.6 message for a launch that could not start: `Cannot start
/// "<path>": <reason>`.
pub fn launch_error_message(program: &Path, reason: &str) -> String {
    format!("Cannot start \"{}\": {reason}", program.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn program_request(tail: &str) -> LaunchRequest {
        LaunchRequest::Program {
            program: PathBuf::from(r"C:\Windows\system32\cmd.exe"),
            args: LaunchArgs::Raw(tail.to_string()),
            cwd: PathBuf::from(r"D:\x"),
        }
    }

    /// 5.8 "Launching": the escape examples.
    #[test]
    fn escape_cmd_metachars_matches_the_documented_examples() {
        assert_eq!(escape_cmd_metachars("dir & pause"), "dir ^& pause");
        assert_eq!(escape_cmd_metachars("echo \"a & b\""), "echo \"a & b\"");
        assert_eq!(escape_cmd_metachars("a^b"), "a^^b");
        assert_eq!(escape_cmd_metachars("x > out.txt"), "x ^> out.txt");
        assert_eq!(escape_cmd_metachars("(a)"), "^(a^)");
    }

    #[test]
    fn escape_cmd_metachars_covers_every_metacharacter_and_leaves_percent() {
        assert_eq!(escape_cmd_metachars("a|b<c"), "a^|b^<c");
        assert_eq!(escape_cmd_metachars("100%"), "100%");
    }

    /// F22.3: PATHEXT with the default list, and the extra extensions.
    #[test]
    fn is_program_file_uses_pathext_and_the_extra_extensions() {
        for name in ["setup.EXE", "a.msi", "x.lnk"] {
            assert!(is_program_file(name, Some(".COM;.EXE")), "{name}");
            assert!(is_program_file(name, None), "{name}");
        }
        for name in ["a.txt", "README", "archive.tar.gz"] {
            assert!(!is_program_file(name, Some(".COM;.EXE")), "{name}");
            assert!(!is_program_file(name, None), "{name}");
        }
        assert!(is_program_file("run.bat", None));
        assert!(!is_program_file("run.bat", Some(".COM;.EXE")));
    }

    #[test]
    fn is_program_file_reads_the_default_list_and_scr() {
        assert!(is_program_file("tool.Msc", None));
        assert!(is_program_file("saver.SCR", None));
        assert!(is_program_file("x.wsh", None));
        assert!(!is_program_file("x.wsh", Some(".COM;.EXE")));
    }

    #[test]
    fn is_program_file_accepts_an_explicit_pathext_without_leading_dots() {
        assert!(is_program_file("x.PS1", Some("PS1; .exe ;")));
        assert!(is_program_file("x.exe", Some("PS1; .exe ;")));
        assert!(!is_program_file("x.exe", Some("PS1")));
    }

    #[test]
    fn is_program_file_catches_a_name_that_is_only_an_extension() {
        for name in [".exe", ".JS", ".lnk"] {
            assert!(is_program_file(name, None), "{name}");
            assert!(is_program_file(name, Some(".COM;.EXE;.JS")), "{name}");
        }
        for name in [".gitignore", "a.", ""] {
            assert!(!is_program_file(name, None), "{name}");
        }
    }

    /// 5.8 "Launching" step 1: one `start` line per request shape.
    #[test]
    fn start_line_for_an_associated_file() {
        let request = LaunchRequest::Associated {
            file: PathBuf::from(r"D:\x\a b.txt"),
            cwd: PathBuf::from(r"D:\x"),
        };
        assert_eq!(start_line(&request), r#"start "" "D:\x\a b.txt""#);
    }

    #[test]
    fn start_line_for_a_program_with_a_file_argument() {
        let request = LaunchRequest::Program {
            program: PathBuf::from("notepad.exe"),
            args: LaunchArgs::File(PathBuf::from(r"D:\x\a.txt")),
            cwd: PathBuf::from(r"D:\x"),
        };
        assert_eq!(
            start_line(&request),
            r#"start "" "notepad.exe" "D:\x\a.txt""#
        );
    }

    #[test]
    fn start_line_for_a_program_with_raw_arguments_escapes_them() {
        assert_eq!(
            start_line(&program_request("/K dir & pause")),
            r#"start "" "C:\Windows\system32\cmd.exe" /K dir ^& pause"#
        );
    }

    #[test]
    fn launch_error_message_has_the_f21_6_shape() {
        assert_eq!(
            launch_error_message(Path::new(r"C:\Missing\cmd.exe"), "not found"),
            r#"Cannot start "C:\Missing\cmd.exe": not found"#
        );
    }
}
