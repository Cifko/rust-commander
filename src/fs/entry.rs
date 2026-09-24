//! `Entry`, `EntryKind` and the `Name`/`Ext` split rule (F1.4).

use std::time::SystemTime;

/// What a listed row is. `Parent` is the synthetic `..` row (see
/// [`crate::fs::listing::read_dir`]); it is never present for a drive root
/// (F1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Parent,
    Dir,
    File,
}

/// One row in a panel listing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Full file name, e.g. `"CLAUDE.md"`; `".."` for [`EntryKind::Parent`].
    pub name: String,
    pub kind: EntryKind,
    /// 0 for `Dir`/`Parent`.
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub hidden: bool,
}

impl Entry {
    /// The Name-column text: the name without its extension for files
    /// (F1.4), and the full name for directories and `..` (F1.4:
    /// "Directories are never split").
    pub fn display_name(&self) -> &str {
        match self.kind {
            EntryKind::File => split_name_ext(&self.name).0,
            EntryKind::Dir | EntryKind::Parent => &self.name,
        }
    }

    /// The Ext-column text: always empty for directories and `..`.
    pub fn ext(&self) -> &str {
        match self.kind {
            EntryKind::File => split_name_ext(&self.name).1,
            EntryKind::Dir | EntryKind::Parent => "",
        }
    }
}

/// Splits a file name into `(name, ext)` at the last `.`, per F1.4:
/// - a leading dot does not count as a separator (`".gitignore"` has no
///   extension);
/// - a trailing dot with nothing after it does not count either (`"x."`
///   stays whole, with an empty extension);
/// - no dot at all leaves the extension empty (`"README"`).
///
/// This only makes sense for files; directories are never split
/// (`Entry::display_name`/`Entry::ext` never call this for a `Dir`/`Parent`
/// entry).
pub fn split_name_ext(file_name: &str) -> (&str, &str) {
    match file_name.rfind('.') {
        Some(idx) if idx > 0 && idx + 1 < file_name.len() => {
            (&file_name[..idx], &file_name[idx + 1..])
        }
        _ => (file_name, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // F1.4 exact examples.
    #[test]
    fn split_name_ext_examples() {
        assert_eq!(split_name_ext("CLAUDE.md"), ("CLAUDE", "md"));
        assert_eq!(split_name_ext("archive.tar.gz"), ("archive.tar", "gz"));
        assert_eq!(split_name_ext(".gitignore"), (".gitignore", ""));
        assert_eq!(split_name_ext("README"), ("README", ""));
        assert_eq!(split_name_ext("x."), ("x.", ""));
    }

    #[test]
    fn display_name_and_ext_use_split_for_files_only() {
        let file = Entry {
            name: "CLAUDE.md".to_string(),
            kind: EntryKind::File,
            size: 0,
            modified: None,
            hidden: false,
        };
        assert_eq!(file.display_name(), "CLAUDE");
        assert_eq!(file.ext(), "md");

        let dir = Entry {
            name: ".git".to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: true,
        };
        assert_eq!(dir.display_name(), ".git");
        assert_eq!(dir.ext(), "");

        let parent = Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        };
        assert_eq!(parent.display_name(), "..");
        assert_eq!(parent.ext(), "");
    }
}
