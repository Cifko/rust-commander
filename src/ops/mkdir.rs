//! `create_directory`: F2's synchronous "create a directory" operation
//! (F2.2, F2.5, F2.6). Runs on the UI thread (see DESIGN section 5 "Rules
//! the modules must share" - unlike copy/move/delete, this never recurses
//! into existing content, so it doesn't need the job queue).

use std::fs;
use std::path::{Component, Path, PathBuf};

use super::OpError;

/// Creates `parent/name`, including any missing intermediate directories
/// (F2.5), and returns the path of the directory that the active panel
/// should put its cursor on afterwards.
///
/// `name` may be a single component (`"newdir"`) or contain separators
/// (`"a\b\c"` or `"a/b/c"` - both work, since [`Path`] treats either as a
/// separator on Windows). Leading/trailing whitespace is trimmed first.
///
/// # Return value: "first path component", not "first newly created one"
///
/// F2.5 says that creating `a\b\c` moves the cursor to `[a]`. The panel that
/// receives that cursor placement only ever lists `parent`'s direct
/// children, so the only path this function can usefully return is
/// `parent.join(<first component of name>)` - regardless of whether `a`
/// itself already existed before this call. (If `a` already existed and only
/// `a\b\c` was newly created, "the first *newly created* component" would be
/// `a\b`, which isn't a row in `parent`'s listing at all and so couldn't be
/// focused.) This matches the literal "returns the first path component"
/// wording used for this function in DESIGN.md's task list.
///
/// # Errors
/// - [`OpError::AlreadyExists`] if `parent/name` already exists, as a file
///   or as a directory (F2.6) - nothing is created in that case.
/// - [`OpError::Io`] for an empty/whitespace-only name, a name that isn't a
///   plain relative path (e.g. it contains a `..` component anywhere, or a
///   root/drive component), or any other OS error while creating the
///   directories (invalid characters, access denied, a non-directory
///   blocking an intermediate component, ...), using the OS error text
///   (F2.6).
pub fn create_directory(parent: &Path, name: &str) -> Result<PathBuf, OpError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(OpError::invalid_name(name, "name must not be empty"));
    }

    let relative = Path::new(name);
    let mut first = None;
    for component in relative.components() {
        match component {
            Component::CurDir => continue,
            Component::Normal(part) => {
                if first.is_none() {
                    first = Some(part);
                }
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OpError::invalid_name(
                    name,
                    "must be a relative directory name",
                ));
            }
        }
    }
    let Some(first) = first else {
        return Err(OpError::invalid_name(name, "name must not be empty"));
    };

    let target = parent.join(relative);
    if target.exists() {
        return Err(OpError::AlreadyExists {
            name: name.to_string(),
        });
    }

    fs::create_dir_all(&target).map_err(OpError::Io)?;

    Ok(parent.join(first))
}
