//! Pure, `egui`-free command-line logic (F12, F21): parsing the text typed
//! into the command line (F21.1, F12.4/F12.5) and resolving a `cd` argument
//! against the active panel's path (F12.6). Neither function touches the file
//! system - `AppState::run_command_line` (T43) does that, deciding success
//! (F12.7) or failure (F12.8) from the resolved [`PathBuf`] this module
//! hands back. Text that is not a `cd` form is handed back as
//! [`CommandLine::Run`] for the terminal (F21).

use std::path::{Component, Path, PathBuf};

/// The result of [`parse`]ing the command line's text (F12.4/F12.5).
#[derive(Debug, PartialEq, Eq)]
pub enum CommandLine {
    /// Empty or whitespace-only text: nothing to do but clear the field and
    /// give focus back to the panels (F12.4, F12.5).
    Empty,
    /// `cd` with an argument to resolve via [`resolve_cd_target`] (F12.5).
    /// `None` is bare `cd` with nothing after it, which behaves exactly like
    /// [`CommandLine::Empty`] (F12.5's "`cd` alone: does nothing"); it is
    /// kept as a separate case so callers can tell the two apart if they
    /// ever need to (e.g. for tests), even though F12 treats them the same.
    Cd(Option<String>),
    /// Any other text, trimmed, to be run in the terminal exactly as typed
    /// (F21.1, F21.2). The app does not quote, split or expand it.
    Run(String),
}

/// Parses the command line's text (F21.1, F12.4/F12.5). Never fails: any text
/// that is not empty and not a `cd` form is a [`CommandLine::Run`].
///
/// Accepted `cd` forms, matched case-insensitively on the `cd` word:
/// - empty or whitespace-only text -> [`CommandLine::Empty`];
/// - `cd` alone -> [`CommandLine::Cd`]`(None)`;
/// - `cd <path>` -> [`CommandLine::Cd`]`(Some(<path>))`;
/// - `cd..` / `cd\…`, written without a space as in cmd.exe -> the same as
///   `cd ..` / `cd \…`;
/// - `cd /d <path>` (any case): the `/d` switch is accepted and ignored.
///
/// Everything else, including `cdx`, `chdir` and `cd/d x` (Q75), is
/// [`CommandLine::Run`] with the trimmed text.
pub fn parse(text: &str) -> CommandLine {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return CommandLine::Empty;
    }

    let is_cd = trimmed
        .get(..2)
        .is_some_and(|head| head.eq_ignore_ascii_case("cd"));
    if !is_cd {
        return CommandLine::Run(trimmed.to_string());
    }
    // `get(..2)` only returns `Some` on a char-boundary split, so this slice
    // is safe.
    let rest = &trimmed[2..];

    if rest.is_empty() {
        return CommandLine::Cd(None);
    }

    let arg = if rest.starts_with(['.', '\\']) {
        // `cd..`/`cd\…`: no space before the argument, as in cmd.exe.
        rest.to_string()
    } else if rest.starts_with(char::is_whitespace) {
        strip_d_switch(rest.trim_start())
    } else {
        // Some other word that merely starts with "cd" (e.g. `cdx`).
        return CommandLine::Run(trimmed.to_string());
    };

    let arg = arg.trim();
    if arg.is_empty() {
        CommandLine::Cd(None)
    } else {
        CommandLine::Cd(Some(arg.to_string()))
    }
}

/// Strips a leading `/d` switch (any case), in any case accepted and
/// ignored (F12.5), from an already left-trimmed argument. `text` is
/// returned unchanged if it doesn't start with the switch as a whole word
/// (followed by whitespace or nothing).
fn strip_d_switch(text: &str) -> String {
    let is_switch = text
        .get(..2)
        .is_some_and(|head| head.eq_ignore_ascii_case("/d"))
        && text[2..].chars().next().is_none_or(char::is_whitespace);
    if is_switch {
        text[2..].trim_start().to_string()
    } else {
        text.to_string()
    }
}

/// Resolves a `cd` argument against the active panel's current path (F12.6),
/// with no per-drive current directory (Q48): cmd.exe rules, except that
/// `D:` and `D:x` both resolve against the drive's root rather than a
/// per-drive current directory. Never touches the file system - the result
/// may not exist, may be a file, or may be unreadable; `AppState` (T43)
/// checks that separately (F12.7/F12.8).
///
/// - trims `arg`, drops one surrounding pair of `"`, and treats `/` as `\`;
/// - `\\server\share\…` (UNC) is rejected with the F12.6 message;
/// - `D:\x\y` (absolute) and `D:x`/`D:` (drive-relative, resolved at the
///   drive's root) both anchor at that drive's root;
/// - `\x` and `\` anchor at the active panel's drive root;
/// - anything else (`x\y`, `.`, `..`, `..\..`, …) is relative to `current`;
/// - `.`/`..` components are folded lexically (no disk access), and `..`
///   past a root stays at the root;
/// - a trailing `\` is dropped except on a drive root (which always renders
///   with one);
/// - the letter case of every component is kept exactly as typed.
pub fn resolve_cd_target(current: &Path, arg: &str) -> Result<PathBuf, String> {
    let trimmed = arg.trim();
    let unquoted = strip_surrounding_quotes(trimmed);
    let normalized = unquoted.replace('/', "\\");

    if normalized.starts_with(r"\\") {
        return Err("Network paths are not supported.".to_string());
    }

    let arg_path = Path::new(&normalized);
    let mut components = arg_path.components().peekable();

    let (anchor, stack) = match components.peek().copied() {
        Some(Component::Prefix(prefix)) => {
            // `D:\x\y` (absolute) and `D:`/`D:x` (drive-relative) both
            // anchor at that drive's own root (Q48: no per-drive current
            // directory), so the only difference between them - whether a
            // `RootDir` component follows - just decides whether there is
            // one to skip here.
            let mut anchor = PathBuf::from(prefix.as_os_str());
            anchor.push(r"\");
            components.next();
            if components.peek() == Some(&Component::RootDir) {
                components.next();
            }
            (anchor, fold_components(Vec::new(), components))
        }
        Some(Component::RootDir) => {
            // `\x` / `\`: rooted on the active panel's drive.
            components.next();
            (
                active_drive_root(current),
                fold_components(Vec::new(), components),
            )
        }
        _ => {
            // `x\y`, `.`, `..`, `..\..`, …: relative to `current`.
            let initial = current
                .components()
                .filter_map(|component| match component {
                    Component::Normal(part) => Some(part.to_os_string()),
                    _ => None,
                })
                .collect();
            (
                active_drive_root(current),
                fold_components(initial, components),
            )
        }
    };

    // Built by concatenating raw `OsString` parts rather than `PathBuf::push`:
    // pushing a component that itself parses as a drive prefix (e.g. a
    // mid-path `D:` typed by the user) makes `PathBuf::push` *replace* the
    // whole accumulated path instead of appending to it on Windows, which
    // would silently turn an anchored result into a relative, drive-relative
    // one. `anchor` already ends in exactly one `\`, so each stacked part
    // just needs a `\` separator before it, past the first.
    let mut resolved = anchor.into_os_string();
    for (index, part) in stack.iter().enumerate() {
        if index > 0 {
            resolved.push("\\");
        }
        resolved.push(part);
    }
    Ok(PathBuf::from(resolved))
}

/// The root of `path`'s own drive (e.g. `D:\` for `D:\Code\proj`), the same
/// way `PanelState::go_root` finds it (F11.6).
fn active_drive_root(path: &Path) -> PathBuf {
    path.ancestors()
        .last()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Folds `components` onto `stack` without touching the file system:
/// `Component::CurDir` is dropped, `Component::ParentDir` pops the last
/// pushed part (or is a no-op on an empty `stack`, which is what keeps `..`
/// at a root from escaping it - `stack` never holds anything below the
/// caller's chosen anchor), and `Component::Normal` is pushed as typed. A
/// leftover `RootDir`/`Prefix` (not expected from any of `resolve_cd_target`'s
/// call sites, which only ever pass components after their own anchor) is
/// ignored rather than panicking.
fn fold_components<'a>(
    mut stack: Vec<std::ffi::OsString>,
    components: impl Iterator<Item = Component<'a>>,
) -> Vec<std::ffi::OsString> {
    for component in components {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(part) => stack.push(part.to_os_string()),
            Component::RootDir | Component::Prefix(_) => {}
        }
    }
    stack
}

/// Removes one pair of surrounding double quotes from `text`, if present
/// (F12.6). A single stray quote (e.g. just `"`) is left alone.
fn strip_surrounding_quotes(text: &str) -> &str {
    if text.len() >= 2 && text.starts_with('"') && text.ends_with('"') {
        &text[1..text.len() - 1]
    } else {
        text
    }
}
