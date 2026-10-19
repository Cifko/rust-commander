//! Filesystem listing: directory entries, sorting and drive enumeration.
//!
//! See `docs/DESIGN.md` section 5 ("fs/entry.rs", "fs/listing.rs") for the
//! module split. `entry.rs` holds the plain data (`Entry`, `EntryKind`,
//! `split_name_ext`) and `listing.rs` holds the filesystem-touching
//! functions (`read_dir`, `sort_entries`, `list_drives`) and `ListError`.
//! `sort.rs` holds the egui-free, I/O-free sort-by-column logic for F28
//! (`SortColumn`, `SortDirection`, `SortOrder`, `sort_entries_by`), which
//! `sort_entries` is built on top of.

pub mod entry;
pub mod listing;
pub mod sort;

pub use entry::{split_name_ext, Entry, EntryKind};
pub use listing::{is_root, list_drives, read_dir, read_dir_with_parent, sort_entries, ListError};
pub use sort::{sort_entries_by, SortColumn, SortDirection, SortOrder};
