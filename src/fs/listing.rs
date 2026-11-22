//! Reading a directory into sorted [`Entry`] rows, and enumerating local
//! drives.

use std::fs;
use std::path::{Path, PathBuf};

use super::entry::{Entry, EntryKind};
use super::sort::{sort_entries_by, SortOrder};

/// Error reading a directory for a panel (F1.11: the panel keeps its old
/// directory and the message is shown in the app).
#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error("cannot read \"{path}\": {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

impl ListError {
    fn io(path: &Path, source: std::io::Error) -> Self {
        ListError::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

/// True for a drive root such as `C:\`, which has no parent (F1.3).
pub fn is_root(path: &Path) -> bool {
    path.parent().is_none()
}

/// Reads one directory into panel rows: a leading `..` row unless `path` is
/// a drive root (F1.3), then every entry, sorted per [`sort_entries`]
/// (F1.2).
pub fn read_dir(path: &Path) -> Result<Vec<Entry>, ListError> {
    read_dir_with_parent(path, !is_root(path))
}

/// [`read_dir`] with the leading `..` row decided by the caller instead of by
/// [`is_root`]. Network folders (F23.4) use it: a share root gets a `..` row
/// too (T173, Finding 61), going up to the share list, same as every other
/// network folder - `is_root`'s drive-root rule does not apply there.
pub fn read_dir_with_parent(path: &Path, has_parent: bool) -> Result<Vec<Entry>, ListError> {
    let mut entries = Vec::new();

    if has_parent {
        entries.push(Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        });
    }

    let dir = fs::read_dir(path).map_err(|e| ListError::io(path, e))?;
    for item in dir {
        let item = item.map_err(|e| ListError::io(path, e))?;
        let metadata = item.metadata().map_err(|e| ListError::io(path, e))?;
        // `to_string_lossy` replaces any part of the name that isn't valid
        // UTF-16 (e.g. unpaired surrogates, which Windows allows in file
        // names but Rust's `String` cannot represent) with U+FFFD. Such
        // names are rare in practice but can't be round-tripped back to the
        // original path from the resulting `Entry`.
        let name = item.file_name().to_string_lossy().into_owned();
        let hidden = is_hidden(&metadata);

        // A symlink or junction (junctions report as symlinks here too) is
        // listed as its *target's* kind/size (Q12), not as a `File` just
        // because the unfollowed metadata says so. The link's own `hidden`
        // flag is kept regardless of the target.
        let (kind, size, modified) = if metadata.file_type().is_symlink() {
            match fs::metadata(item.path()) {
                Ok(target_metadata) => {
                    let kind = if target_metadata.is_dir() {
                        EntryKind::Dir
                    } else {
                        EntryKind::File
                    };
                    let size = if kind == EntryKind::Dir {
                        0
                    } else {
                        target_metadata.len()
                    };
                    (kind, size, target_metadata.modified().ok())
                }
                // Dangling link: fall back to the link's own (unfollowed)
                // attributes to tell a directory symlink/junction from a
                // file symlink.
                Err(_) => (
                    dir_kind_from_attributes(&metadata),
                    0,
                    metadata.modified().ok(),
                ),
            }
        } else {
            let kind = if metadata.is_dir() {
                EntryKind::Dir
            } else {
                EntryKind::File
            };
            let size = if kind == EntryKind::Dir {
                0
            } else {
                metadata.len()
            };
            (kind, size, metadata.modified().ok())
        };

        entries.push(Entry {
            name,
            kind,
            size,
            modified,
            hidden,
        });
    }

    sort_entries(&mut entries);
    Ok(entries)
}

/// Sorts rows per F1.2: `..` first, then all directories, then all files;
/// within each group by full name, case-insensitively (ordinal comparison
/// of the lowercased name). This is [`sort_entries_by`] at
/// [`SortOrder::default`] (F28.1); `read_dir`, `read_dir_with_parent` and
/// `net::share_entries` keep this fixed default order, while a panel's own
/// order (F28) is applied separately, on top of this.
pub fn sort_entries(entries: &mut [Entry]) {
    sort_entries_by(entries, SortOrder::default());
}

/// Lists the existing local drive roots (`C:\`, `D:\`, ...), by probing
/// every letter (F1.15 / DESIGN section 3).
#[cfg(windows)]
pub fn list_drives() -> Vec<PathBuf> {
    (b'A'..=b'Z')
        .map(|letter| PathBuf::from(format!("{}:\\", letter as char)))
        .filter(|root| root.exists())
        .collect()
}

/// Off Windows there are no drive letters, just the one filesystem root
/// (F23.12, later pass T73): the drive combo, the drive buttons and the
/// drive menu all end up listing this single entry.
#[cfg(not(windows))]
pub fn list_drives() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

/// The Windows `FILE_ATTRIBUTE_HIDDEN` bit. Hidden-ness is an OS attribute,
/// not a dot-prefixed name (a name starting with `.` is not itself hidden
/// on Windows unless the attribute is also set).
#[cfg(windows)]
fn is_hidden(metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0
}

#[cfg(not(windows))]
fn is_hidden(_metadata: &fs::Metadata) -> bool {
    false
}

/// Tells a directory symlink/junction from a file symlink for a *dangling*
/// link, using the `FILE_ATTRIBUTE_DIRECTORY` bit from the link's own
/// (unfollowed) attributes, since the target can't be resolved.
///
/// `pub(crate)` so `ops::scan` (T13) can reuse it for the same dangling-link
/// classification instead of duplicating the attribute check.
#[cfg(windows)]
pub(crate) fn dir_kind_from_attributes(metadata: &fs::Metadata) -> EntryKind {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
    if metadata.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
        EntryKind::Dir
    } else {
        EntryKind::File
    }
}

#[cfg(not(windows))]
pub(crate) fn dir_kind_from_attributes(_metadata: &fs::Metadata) -> EntryKind {
    EntryKind::File
}
