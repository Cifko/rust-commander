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
#[cfg(windows)]
const DEFAULT_PATHEXT: &str = ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC";

/// Extensions that F22.3 counts as programs whatever `PATHEXT` says.
#[cfg(windows)]
const EXTRA_PROGRAM_EXTENSIONS: [&str; 3] = ["msi", "scr", "lnk"];

/// `CREATE_NO_WINDOW` from `winbase.h`: the hidden `cmd` gets no console window
/// of its own (Q74). A local constant, so no `windows-sys` crate is needed.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The environment variable [`launch_system`] carries a real file path
/// through, instead of putting the path's own text on the hidden `cmd /C`
/// line (Q74, 5.8 "Launching"). `cmd` expands a `%NAME%` reference exactly
/// once and does not re-scan the substituted value for further
/// `%`-patterns, so a file name that happens to look like a reference
/// itself (for example `report%TEMP%.txt`) reaches `start` unchanged -
/// unlike embedding the path's text directly, where `cmd`'s own pass over
/// the quoted command line would expand such a substring before `start`
/// ever saw it.
pub const LAUNCH_FILE_ENV_VAR: &str = "COMMANDER_LAUNCH_FILE";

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
    let mut command = Command::new(&interpreter);
    command
        .raw_arg(format!("/C {line}"))
        .current_dir(cwd)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The real file path, if this request has one, travels as an
    // environment variable rather than as text on `line` (see
    // `LAUNCH_FILE_ENV_VAR`'s doc comment for why). The started program
    // inherits it along with the rest of this process's environment, which
    // is harmless.
    if let Some(file) = launch_file(request) {
        command.env(LAUNCH_FILE_ENV_VAR, file);
    }
    let spawned = command.spawn();
    // The child is dropped without being waited for. On Windows that neither
    // waits for nor kills the process, which is what F21.5 and F22.5 need.
    match spawned {
        Ok(_child) => Ok(()),
        Err(e) => Err(launch_error_message(&interpreter, &e.to_string())),
    }
}

/// The non-Windows body (F23.12, later pass T73). There is no hidden command
/// interpreter to go through off Windows (that mechanism, Q74, is Windows-
/// only): [`LaunchRequest::Associated`] spawns the platform opener directly
/// (`open` on macOS, `xdg-open` on Linux - picked with a `cfg!` check rather
/// than a split function, since this body is shared between the two, not
/// split further) with the file as its only argument, and
/// [`LaunchArgs::File`] spawns `program` the same way with the file as its
/// one argument. [`LaunchArgs::Raw`] (F21's terminal request) is not run at
/// all: there is no terminal mechanism off Windows yet, so this returns the
/// F23.12 error message instead. Every spawn uses `cwd` as the child's
/// working directory and null stdio, and leaves no zombie process: the
/// `Child` is handed to a detached thread that just `wait()`s for it, since
/// (unlike Windows) dropping a `Child` without waiting leaves a zombie.
#[cfg(not(windows))]
fn launch_system(request: &LaunchRequest) -> Result<(), String> {
    match request {
        LaunchRequest::Associated { file, cwd } => {
            spawn_detached(Path::new(unix_opener()), file, cwd)
        }
        LaunchRequest::Program {
            program,
            args: LaunchArgs::File(file),
            cwd,
        } => spawn_detached(program, file, cwd),
        LaunchRequest::Program {
            args: LaunchArgs::Raw(_),
            ..
        } => Err("Running commands in a terminal is only supported on Windows.".to_string()),
    }
}

/// `open` on macOS, `xdg-open` on Linux (F23.12's "F3 and F4 with the default
/// setting" rule) - the two platforms' equivalent of Windows' file
/// association launch.
#[cfg(not(windows))]
fn unix_opener() -> &'static str {
    if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    }
}

/// Starts `program` with `file` as its one argument in `cwd`, null stdio,
/// and leaves no zombie process behind: the spawned [`std::process::Child`]
/// is handed to a detached thread that only `wait()`s for it, since this
/// process never otherwise reaps it.
#[cfg(not(windows))]
fn spawn_detached(program: &Path, file: &Path, cwd: &Path) -> Result<(), String> {
    use std::process::Stdio;

    let mut command = std::process::Command::new(program);
    command
        .arg(file)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    match command.spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(launch_error_message(program, &e.to_string())),
    }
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
#[cfg(windows)]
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

/// F22.3/F23.12 (later pass T73) off Windows: `.app`, `.command`, `.sh`,
/// `.desktop`, `.appimage` and `.run`, compared case-insensitively.
/// `pathext` is a Windows-only concept and is ignored here. This list is
/// shared between macOS and Linux rather than split further, even though
/// some entries (`.app`, `.command`) only ever occur on macOS and others
/// (`.desktop`, `.appimage`) only on Linux - an extension that doesn't occur
/// on the running OS simply never matches a real file there.
/// [`is_unix_executable`] covers the other half of F22.3 off Windows: a file
/// with no extension at all that has an execute permission bit.
#[cfg(not(windows))]
const UNIX_PROGRAM_EXTENSIONS: [&str; 6] = ["app", "command", "sh", "desktop", "appimage", "run"];

#[cfg(not(windows))]
pub fn is_program_file(file_name: &str, _pathext: Option<&str>) -> bool {
    let Some((_, ext)) = file_name.rsplit_once('.') else {
        return false;
    };
    if ext.is_empty() {
        return false;
    }
    UNIX_PROGRAM_EXTENSIONS
        .iter()
        .any(|extra| ext.eq_ignore_ascii_case(extra))
}

/// F22.3's execute-bit half off Windows (later pass T73): whether `metadata`
/// has any of the owner/group/other execute bits set - Unix's equivalent of
/// a no-extension name being a program. `metadata` is expected to come from
/// [`Path::metadata`] (which follows symlinks), the way `open_cursor_file`'s
/// only caller gets it, so a symlink to an executable counts as executable
/// too, same as running it from a shell would. `open_cursor_file` only calls
/// this for a file with no extension at all; a file with an extension is
/// decided by [`is_program_file`] alone, whatever its permission bits are.
#[cfg(unix)]
pub fn is_unix_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

/// The real file path `request` needs carried through
/// [`LAUNCH_FILE_ENV_VAR`]: [`LaunchRequest::Associated`]'s `file`, and
/// [`LaunchArgs::File`]'s path. `None` for [`LaunchArgs::Raw`], whose text is
/// shell-like and already expands the way a real `cmd` prompt would (Q74),
/// so it is put on `line` as text, not carried through the environment.
/// Windows-only: the `LAUNCH_FILE_ENV_VAR` mechanism it supports exists only
/// to work around `cmd /C`'s own `%NAME%` expansion (Q74) - the non-Windows
/// `launch_system` body passes a file's path as a real argument instead, with
/// no shell of its own to (mis)expand it.
#[cfg(windows)]
fn launch_file(request: &LaunchRequest) -> Option<&Path> {
    match request {
        LaunchRequest::Associated { file, .. } => Some(file),
        LaunchRequest::Program {
            args: LaunchArgs::File(file),
            ..
        } => Some(file),
        LaunchRequest::Program {
            args: LaunchArgs::Raw(_),
            ..
        } => None,
    }
}

/// Escapes `text` for the hidden `cmd /C` line (5.8 "Launching"): outside
/// double quotes, each of `^ & | < > ( )` gets a `^` in front. Inside quotes
/// nothing changes, and `%` is not escaped (Q74) - see
/// [`LAUNCH_FILE_ENV_VAR`] for why a real file path is handled differently
/// (it never reaches this function at all).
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
///
/// A real file path ([`LaunchRequest::Associated`]'s `file`, or
/// [`LaunchArgs::File`]'s path) never appears as text here, whatever
/// characters it contains - it is referenced as `%COMMANDER_LAUNCH_FILE%`
/// ([`LAUNCH_FILE_ENV_VAR`]), which [`launch_system`] sets to the real path
/// on the child's environment before starting it.
pub fn start_line(request: &LaunchRequest) -> String {
    let file_placeholder = format!("%{LAUNCH_FILE_ENV_VAR}%");
    match request {
        LaunchRequest::Associated { .. } => {
            format!("start \"\" \"{file_placeholder}\"")
        }
        LaunchRequest::Program {
            program,
            args: LaunchArgs::File(_),
            ..
        } => format!(
            "start \"\" \"{}\" \"{file_placeholder}\"",
            program.display()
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
    /// Windows-only: off Windows `is_program_file` uses a different, fixed
    /// extension list and ignores `pathext` entirely (its own test below).
    #[cfg(windows)]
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

    #[cfg(windows)]
    #[test]
    fn is_program_file_reads_the_default_list_and_scr() {
        assert!(is_program_file("tool.Msc", None));
        assert!(is_program_file("saver.SCR", None));
        assert!(is_program_file("x.wsh", None));
        assert!(!is_program_file("x.wsh", Some(".COM;.EXE")));
    }

    #[cfg(windows)]
    #[test]
    fn is_program_file_accepts_an_explicit_pathext_without_leading_dots() {
        assert!(is_program_file("x.PS1", Some("PS1; .exe ;")));
        assert!(is_program_file("x.exe", Some("PS1; .exe ;")));
        assert!(!is_program_file("x.exe", Some("PS1")));
    }

    #[cfg(windows)]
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

    /// F22.3/F23.12 (later pass T73) off Windows: the Unix extension list,
    /// case-insensitively, with `pathext` ignored.
    #[cfg(not(windows))]
    #[test]
    fn is_program_file_uses_the_unix_extension_list() {
        for name in [
            "Installer.app",
            "run.command",
            "setup.sh",
            "app.desktop",
            "Tool.AppImage",
            "install.run",
        ] {
            assert!(is_program_file(name, None), "{name}");
            assert!(is_program_file(name, Some(".COM;.EXE")), "{name}");
        }
        for name in ["a.txt", "README", "archive.tar.gz", ".gitignore", "a.", ""] {
            assert!(!is_program_file(name, None), "{name}");
        }
    }

    /// 5.8 "Launching" step 1: one `start` line per request shape. A real
    /// file path is never embedded as text - it is always the
    /// `%COMMANDER_LAUNCH_FILE%` placeholder (see
    /// `start_line_never_embeds_a_file_paths_own_text` below for why).
    #[test]
    fn start_line_for_an_associated_file() {
        let request = LaunchRequest::Associated {
            file: PathBuf::from(r"D:\x\a b.txt"),
            cwd: PathBuf::from(r"D:\x"),
        };
        assert_eq!(
            start_line(&request),
            r#"start "" "%COMMANDER_LAUNCH_FILE%""#
        );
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
            r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    #[test]
    fn start_line_for_a_program_with_raw_arguments_escapes_them() {
        assert_eq!(
            start_line(&program_request("/K dir & pause")),
            r#"start "" "C:\Windows\system32\cmd.exe" /K dir ^& pause"#
        );
    }

    /// Q74's documented cost - a real file name shaped like a `%NAME%`
    /// environment-variable reference getting expanded (or worse, since
    /// `TEMP` is near-universally defined, turned into a different path
    /// entirely) - is avoided structurally: whatever the file path's text
    /// is, `start_line` never puts it on the `cmd /C` line at all, so there
    /// is nothing there for `cmd` to (mis)expand. `launch_file` is what
    /// `launch_system` uses to find the real path and carry it through
    /// `LAUNCH_FILE_ENV_VAR` instead (not exercised here, since that needs a
    /// real `cmd.exe`; see `tests/launch.rs` for that empirical check).
    #[test]
    fn start_line_never_embeds_a_file_paths_own_text() {
        for file in [
            r"D:\x\report%TEMP%.txt",
            r"D:\x\100%done.txt",
            r"D:\x\a & b.txt",
        ] {
            let associated = LaunchRequest::Associated {
                file: PathBuf::from(file),
                cwd: PathBuf::from(r"D:\x"),
            };
            assert_eq!(
                start_line(&associated),
                r#"start "" "%COMMANDER_LAUNCH_FILE%""#,
                "{file}"
            );

            let with_program = LaunchRequest::Program {
                program: PathBuf::from("notepad.exe"),
                args: LaunchArgs::File(PathBuf::from(file)),
                cwd: PathBuf::from(r"D:\x"),
            };
            assert_eq!(
                start_line(&with_program),
                r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#,
                "{file}"
            );
        }
    }

    /// The program path itself (the user's `Program:` setting, shell-like
    /// text per Q74) and a `Raw` arguments tail keep `%` unescaped - a real
    /// file path is the only thing protected from `cmd`'s expansion, and
    /// it's protected by never being embedded at all (see above).
    #[test]
    fn start_line_leaves_percent_alone_in_the_program_path_and_raw_arguments() {
        let request = LaunchRequest::Program {
            program: PathBuf::from(r"C:\Tools\%EDITOR_HOME%\e.exe"),
            args: LaunchArgs::Raw("%TEMP%".to_string()),
            cwd: PathBuf::from(r"D:\x"),
        };
        assert_eq!(
            start_line(&request),
            r#"start "" "C:\Tools\%EDITOR_HOME%\e.exe" %TEMP%"#
        );
    }

    /// `launch_file`: the real path for `Associated` and `File` args, and
    /// `None` for `Raw` (so `launch_system` knows when to set the env var).
    /// Windows-only: `launch_file` itself only exists there (see its own doc
    /// comment).
    #[cfg(windows)]
    #[test]
    fn launch_file_finds_the_real_path_for_associated_and_file_args_only() {
        let file = PathBuf::from(r"D:\x\a.txt");
        let cwd = PathBuf::from(r"D:\x");
        assert_eq!(
            launch_file(&LaunchRequest::Associated {
                file: file.clone(),
                cwd: cwd.clone(),
            }),
            Some(file.as_path())
        );
        assert_eq!(
            launch_file(&LaunchRequest::Program {
                program: PathBuf::from("notepad.exe"),
                args: LaunchArgs::File(file.clone()),
                cwd: cwd.clone(),
            }),
            Some(file.as_path())
        );
        assert_eq!(
            launch_file(&LaunchRequest::Program {
                program: PathBuf::from("cmd.exe"),
                args: LaunchArgs::Raw("/K dir".to_string()),
                cwd,
            }),
            None
        );
    }

    // ---- Added by the tester (Q74 bug-fix acceptance pass, independent of
    // the tests above): the full `file_request` pipeline, and adversarial
    // filenames beyond `report%TEMP%.txt`/`100%done.txt`/`a & b.txt`. ------

    /// Point 1 of the acceptance pass: not just `start_line` or `launch_file`
    /// checked separately, but the full `file_request` pipeline - Enter/F38
    /// (empty setting) and F3/F4 with a custom `Program:` setting both go
    /// through `file_request`, and both correctly classify a `%NAME%`-shaped
    /// file name as a real file path: `launch_file` finds it, and
    /// `start_line` never embeds its text. Windows-only: `launch_file` itself
    /// only exists there.
    #[cfg(windows)]
    #[test]
    fn file_request_pipeline_routes_a_percent_named_file_through_the_env_var_for_every_shape() {
        let file = Path::new(r"D:\x\report%TEMP%.txt");
        let cwd = Path::new(r"D:\x");

        let associated = file_request("", file, cwd);
        assert_eq!(launch_file(&associated), Some(file));
        assert_eq!(
            start_line(&associated),
            r#"start "" "%COMMANDER_LAUNCH_FILE%""#
        );

        let with_program = file_request("notepad.exe", file, cwd);
        assert_eq!(launch_file(&with_program), Some(file));
        assert_eq!(
            start_line(&with_program),
            r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Point 2: a file whose actual on-disk name IS exactly the placeholder
    /// text `start_line` itself emits (`%COMMANDER_LAUNCH_FILE%`) cannot be
    /// confused with the env-var reference - the real value only ever lives
    /// in the environment variable `launch_system` sets (never re-parsed
    /// from the file's name), so `start_line` still emits the fixed
    /// placeholder text no matter what the file is actually named, and
    /// `launch_file` still reports the real, literal name (placeholder text
    /// and all) as the path to carry through that variable. Windows-only:
    /// `launch_file` itself only exists there.
    #[cfg(windows)]
    #[test]
    fn launch_file_and_start_line_are_unconfused_by_a_file_literally_named_the_placeholder() {
        let cwd = Path::new(r"D:\x");

        let file = Path::new(r"D:\x\%COMMANDER_LAUNCH_FILE%.txt");
        let associated = file_request("", file, cwd);
        assert_eq!(launch_file(&associated), Some(file));
        assert_eq!(
            start_line(&associated),
            r#"start "" "%COMMANDER_LAUNCH_FILE%""#
        );

        // No extension at all: the file's name is *exactly* the placeholder.
        let exact = Path::new(r"D:\x\%COMMANDER_LAUNCH_FILE%");
        let with_program = file_request("notepad.exe", exact, cwd);
        assert_eq!(launch_file(&with_program), Some(exact));
        assert_eq!(
            start_line(&with_program),
            r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Point 2 continued: multiple separate `%NAME%`-shaped patterns in one
    /// file name, and a non-ASCII name alongside a `%`, are both still
    /// carried through whole, structurally - `launch_file` finds the exact
    /// path and `start_line` never embeds any part of its text. Windows-only:
    /// `launch_file` itself only exists there.
    #[cfg(windows)]
    #[test]
    fn launch_file_and_start_line_handle_multiple_percent_patterns_and_unicode_names() {
        let cwd = Path::new(r"D:\x");
        for file in [
            Path::new(r"D:\x\%TEMP%_%HOMEPATH%_report.txt"),
            Path::new(r"D:\x\résumé%TEMP%日本語.txt"),
        ] {
            let associated = file_request("", file, cwd);
            assert_eq!(launch_file(&associated), Some(file), "{file:?}");
            assert_eq!(
                start_line(&associated),
                r#"start "" "%COMMANDER_LAUNCH_FILE%""#,
                "{file:?}"
            );
        }
    }

    /// Point 3: `terminal_request`'s `Arguments:` text (`LaunchArgs::Raw`) is
    /// genuinely excluded from the env-var mechanism even when it contains a
    /// `%NAME%`-shaped substring - the exact text that WOULD be protected if
    /// it were a real file's name instead. The distinction is about which
    /// `LaunchRequest` shape a request is, built through the real
    /// `terminal_request`/`file_request` functions, not about the text's
    /// own shape. Windows-only: `launch_file` itself only exists there.
    #[cfg(windows)]
    #[test]
    fn terminal_request_raw_arguments_are_excluded_even_when_percent_shaped() {
        let settings = ProgramSettings {
            terminal: "pwsh.exe".to_string(),
            terminal_arguments: "-NoExit -Command {command}".to_string(),
            ..ProgramSettings::default()
        };
        let request = terminal_request(
            &settings,
            "echo %TEMP%",
            Path::new(r"D:\x"),
            Path::new(r"C:\Windows\system32\cmd.exe"),
        );
        assert_eq!(launch_file(&request), None);

        // The very same text, if it were instead a real file's name, IS
        // carried through the env var.
        let as_file_name = file_request("", Path::new(r"D:\x\echo %TEMP%"), Path::new(r"D:\x"));
        assert_eq!(
            launch_file(&as_file_name),
            Some(Path::new(r"D:\x\echo %TEMP%"))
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
