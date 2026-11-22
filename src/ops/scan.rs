//! Builds a [`Plan`]: the recursive, flattened list of `(src, dst, kind)`
//! entries a copy/move job will act on, plus the totals the F3.6 progress
//! strip needs (T13, F3.7). This never mutates the file system - it only
//! reads metadata/directory listings to describe the work.
//!
//! # Symlinks/junctions (Q12)
//! A *file* symlink is scanned like a plain file: its target's contents (and
//! size, for the byte total) are used, matching `fs::listing::read_dir`'s
//! "listed as its target's kind" rule. A *directory* symlink or junction is
//! never recursed into (to avoid loops); instead it is recorded in
//! [`Plan::skipped`] as a skipped item, at whatever depth it's found -
//! including as a top-level source itself.

use std::fs;
use std::path::{Path, PathBuf};

use crate::fs::entry::EntryKind;
use crate::fs::listing::dir_kind_from_attributes;

use super::Destination;

/// Whether one [`PlanEntry`] is a file to copy or a directory to create.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanKind {
    File,
    Dir,
}

/// One unit of work: copy/move `src` to `dst` (a file), or create `dst` (a
/// directory - F3.7: "Empty directories are created too").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanEntry {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub kind: PlanKind,
}

/// The result of scanning every source recursively: the flattened list of
/// work plus totals for the F3.6 progress strip (`bytes_total`/
/// `files_total`), and any top-level or nested items that couldn't be
/// included (Q12 directory symlinks/junctions, or an I/O error reading a
/// source or one of its subdirectories) - reported rather than silently
/// dropped or aborting the whole scan.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub entries: Vec<PlanEntry>,
    pub skipped: Vec<(PathBuf, String)>,
    pub total_bytes: u64,
    pub total_files: u64,
    pub total_dirs: u64,
}

impl Plan {
    fn push_file(&mut self, src: PathBuf, dst: PathBuf, size: u64) {
        self.entries.push(PlanEntry {
            src,
            dst,
            kind: PlanKind::File,
        });
        self.total_files += 1;
        self.total_bytes += size;
    }

    fn push_dir(&mut self, src: PathBuf, dst: PathBuf) {
        self.entries.push(PlanEntry {
            src,
            dst,
            kind: PlanKind::Dir,
        });
        self.total_dirs += 1;
    }

    fn skip(&mut self, path: PathBuf, error: impl std::fmt::Display) {
        self.skipped.push((path, error.to_string()));
    }
}

/// Builds a [`Plan`] for copying/moving `sources` to `dest`. Each source's
/// own destination path is `dest`'s directory joined with the source's file
/// name ([`Destination::IntoDir`]), or `dest`'s literal path
/// ([`Destination::As`], meaningful for the single-source case
/// [`super::resolve_destination`] actually produces it for).
///
/// This never fails outright: a source (or something found while walking
/// one) that can't be read, or a directory symlink/junction (Q12), is
/// recorded in [`Plan::skipped`] and scanning continues with everything
/// else.
pub fn build_plan(sources: &[PathBuf], dest: &Destination) -> Plan {
    let mut plan = Plan::default();
    for src in sources {
        let dst = dest_for_source(dest, src);
        walk(src, &dst, &mut plan);
    }
    plan
}

/// `pub(super)` (visible to `ops` and its submodules, including `ops::mv`) so
/// T17's move executor can compute the same per-source effective destination
/// path `build_plan` uses internally, without duplicating this one-line rule.
pub(super) fn dest_for_source(dest: &Destination, src: &Path) -> PathBuf {
    match dest {
        Destination::IntoDir(dir) => match src.file_name() {
            Some(name) => dir.join(name),
            None => dir.clone(),
        },
        Destination::As(target) => target.clone(),
    }
}

/// Classifies `src` and adds it (and, for a plain directory, everything
/// inside it) to `plan`.
fn walk(src: &Path, dst: &Path, plan: &mut Plan) {
    let link_meta = match fs::symlink_metadata(src) {
        Ok(m) => m,
        Err(e) => {
            plan.skip(src.to_path_buf(), e);
            return;
        }
    };

    if link_meta.file_type().is_symlink() {
        walk_symlink(src, dst, &link_meta, plan);
        return;
    }

    if link_meta.is_dir() {
        walk_dir(src, dst, plan);
    } else {
        plan.push_file(src.to_path_buf(), dst.to_path_buf(), link_meta.len());
    }
}

/// Q12: a file symlink is scanned as a file, using the *target's* size. A
/// directory symlink/junction is skipped rather than followed. A dangling
/// link falls back to its own (unfollowed) attributes to tell which kind of
/// link it was, since the target can't be resolved.
fn walk_symlink(src: &Path, dst: &Path, link_meta: &fs::Metadata, plan: &mut Plan) {
    match fs::metadata(src) {
        Ok(target_meta) if target_meta.is_dir() => {
            plan.skip(
                src.to_path_buf(),
                "directory symlinks/junctions are not followed",
            );
        }
        Ok(target_meta) => {
            plan.push_file(src.to_path_buf(), dst.to_path_buf(), target_meta.len());
        }
        Err(_) => {
            if dir_kind_from_attributes(link_meta) == EntryKind::Dir {
                plan.skip(
                    src.to_path_buf(),
                    "directory symlinks/junctions are not followed",
                );
            } else {
                plan.push_file(src.to_path_buf(), dst.to_path_buf(), 0);
            }
        }
    }
}

/// Adds the directory itself (so it gets created even if empty, F3.7), then
/// recurses into every child.
fn walk_dir(src: &Path, dst: &Path, plan: &mut Plan) {
    plan.push_dir(src.to_path_buf(), dst.to_path_buf());

    let read = match fs::read_dir(src) {
        Ok(r) => r,
        Err(e) => {
            plan.skip(src.to_path_buf(), e);
            return;
        }
    };
    for item in read {
        let item = match item {
            Ok(item) => item,
            Err(e) => {
                plan.skip(src.to_path_buf(), e);
                continue;
            }
        };
        let child_src = item.path();
        let child_dst = dst.join(item.file_name());
        walk(&child_src, &child_dst, plan);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use std::process::Command;

    fn mkdir_all(path: &Path) {
        fs::create_dir_all(path).expect("create_dir_all");
    }

    fn write(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            mkdir_all(parent);
        }
        fs::write(path, contents).expect("write file");
    }

    #[test]
    fn single_file_source_produces_one_file_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("a.txt");
        write(&src, b"hello");
        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        assert_eq!(plan.total_files, 1);
        assert_eq!(plan.total_dirs, 0);
        assert_eq!(plan.total_bytes, 5);
        assert!(plan.skipped.is_empty());
        assert_eq!(
            plan.entries,
            vec![PlanEntry {
                src,
                dst: dest_dir.join("a.txt"),
                kind: PlanKind::File,
            }]
        );
    }

    #[test]
    fn empty_directory_source_produces_one_dir_entry() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("empty");
        mkdir_all(&src);
        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        assert_eq!(plan.total_dirs, 1);
        assert_eq!(plan.total_files, 0);
        assert_eq!(plan.total_bytes, 0);
        assert!(plan.skipped.is_empty());
        assert_eq!(
            plan.entries,
            vec![PlanEntry {
                src,
                dst: dest_dir.join("empty"),
                kind: PlanKind::Dir,
            }]
        );
    }

    #[test]
    fn nested_directory_tree_produces_every_entry_and_correct_totals() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("tree");
        write(&src.join("top.txt"), b"12345"); // 5 bytes
        write(&src.join("sub").join("nested.txt"), b"1234567"); // 7 bytes
        mkdir_all(&src.join("sub").join("empty_sub"));
        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        assert!(plan.skipped.is_empty());
        assert_eq!(plan.total_files, 2);
        assert_eq!(plan.total_dirs, 3); // tree, tree/sub, tree/sub/empty_sub
        assert_eq!(plan.total_bytes, 12);

        let dst_root = dest_dir.join("tree");
        let expected_pairs: Vec<(PathBuf, PathBuf)> = vec![
            (src.clone(), dst_root.clone()),
            (src.join("top.txt"), dst_root.join("top.txt")),
            (src.join("sub"), dst_root.join("sub")),
            (
                src.join("sub").join("nested.txt"),
                dst_root.join("sub").join("nested.txt"),
            ),
            (
                src.join("sub").join("empty_sub"),
                dst_root.join("sub").join("empty_sub"),
            ),
        ];
        for (src_path, dst_path) in expected_pairs {
            assert!(
                plan.entries
                    .iter()
                    .any(|e| e.src == src_path && e.dst == dst_path),
                "missing entry for {src_path:?} -> {dst_path:?} in {:#?}",
                plan.entries
            );
        }
        assert_eq!(plan.entries.len(), 5);
    }

    /// Q12: a junction inside a scanned directory is recorded as skipped,
    /// never recursed into, and never appears as a normal entry - reusing
    /// the `mklink /J` pattern from `tests/listing.rs`'s T2 tests (junctions
    /// don't need admin rights, unlike symlinks).
    #[cfg(windows)]
    #[test]
    fn directory_junction_inside_a_scanned_dir_is_skipped_not_recursed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("tree");
        write(&src.join("top.txt"), b"12345");

        let target = base.join("junction_target");
        mkdir_all(&target);
        write(&target.join("inside.txt"), b"should not appear");

        let link = src.join("link_to_target");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        // The junction is recorded as skipped, not as a normal entry.
        assert_eq!(
            plan.skipped.len(),
            1,
            "expected exactly one skipped item, got {:#?}",
            plan.skipped
        );
        assert_eq!(plan.skipped[0].0, link);

        assert!(
            !plan.entries.iter().any(|e| e.src == link),
            "junction must not appear as a normal entry: {:#?}",
            plan.entries
        );
        assert!(
            !plan.entries.iter().any(|e| e.src.starts_with(&link)),
            "junction's contents must not have been recursed into (no entry \
             should be reached through the link path): {:#?}",
            plan.entries
        );

        // The rest of `tree` was still scanned normally: `tree` itself and
        // `top.txt`.
        assert_eq!(plan.total_files, 1);
        assert_eq!(plan.total_dirs, 1);
        assert_eq!(plan.total_bytes, 5);
    }

    /// Same as `directory_junction_inside_a_scanned_dir_is_skipped_not_recursed`,
    /// but with the junction one level deeper (`tree\sub\link`), proving the
    /// skip applies at any depth and not just directly under the scanned
    /// root - the recursion code in `walk_dir` is identical at every depth,
    /// but this removes any doubt.
    #[cfg(windows)]
    #[test]
    fn directory_junction_nested_one_level_deeper_is_also_skipped_not_recursed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("tree");
        write(&src.join("top.txt"), b"12345");
        mkdir_all(&src.join("sub"));

        let target = base.join("junction_target");
        mkdir_all(&target);
        write(&target.join("inside.txt"), b"should not appear");

        let link = src.join("sub").join("link_to_target");
        let status = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        assert_eq!(
            plan.skipped.len(),
            1,
            "expected exactly one skipped item, got {:#?}",
            plan.skipped
        );
        assert_eq!(plan.skipped[0].0, link);
        assert!(
            !plan.entries.iter().any(|e| e.src.starts_with(&link)),
            "junction's contents must not have been recursed into: {:#?}",
            plan.entries
        );

        // `tree`, `tree\sub`, `tree\top.txt`.
        assert_eq!(plan.total_files, 1);
        assert_eq!(plan.total_dirs, 2);
        assert_eq!(plan.total_bytes, 5);
    }

    /// A genuine Windows access-denied fixture (mirrors `tests/panel.rs`'s
    /// `DenyReadGuard`, duplicated here since `src/`'s unit tests and
    /// `tests/`'s integration tests don't share code): denies "list folder /
    /// read data" on `path` for the current user account via `icacls`,
    /// restoring access when dropped (including on panic).
    #[cfg(windows)]
    struct DenyReadGuard {
        path: PathBuf,
        username: String,
    }

    #[cfg(windows)]
    impl DenyReadGuard {
        fn new(path: &Path) -> Self {
            let username =
                std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
            let status = Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{username}:(RD)"))
                .status()
                .expect("run icacls /deny");
            assert!(
                status.success(),
                "icacls /deny failed for {}",
                path.display()
            );
            Self {
                path: path.to_path_buf(),
                username,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for DenyReadGuard {
        fn drop(&mut self) {
            // Best-effort: never panic in a Drop impl (this can run during
            // an unwind), but still try hard to restore access so the temp
            // directory behind `self.path` can be cleaned up.
            let _ = Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.username)
                .status();
        }
    }

    /// T13 review finding 2: a scan error reading a subdirectory (a real
    /// access-denied ACE, not a missing path) is recorded in `Plan::skipped`
    /// rather than aborting the whole `build_plan` call. The unreadable
    /// directory still gets its own `Dir` entry (so an empty directory is
    /// still created at the destination, matching F3.7's "empty directories
    /// are created too"; more importantly, T14/T17's move logic only removes
    /// a source once its whole copy has *succeeded*, so it never mistakes
    /// "unreadable" for "empty" and deletes the source). A sibling file that
    /// scans fine is included normally.
    #[cfg(windows)]
    #[test]
    fn access_denied_subdirectory_is_recorded_as_skipped_not_aborting_the_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("tree");
        write(&src.join("readable.txt"), b"12345"); // 5 bytes
        let locked = src.join("locked");
        mkdir_all(&locked);

        // Guard is declared after `dir`, so it drops (restoring access)
        // before `dir` drops (recursively deleting the tree), even on
        // panic.
        let _guard = DenyReadGuard::new(&locked);

        let dest_dir = base.join("dest");
        mkdir_all(&dest_dir);

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::IntoDir(dest_dir.clone()),
        );

        assert_eq!(
            plan.skipped.len(),
            1,
            "expected exactly the locked directory to be skipped, got {:#?}",
            plan.skipped
        );
        assert_eq!(plan.skipped[0].0, locked);

        // The locked directory still gets its own `Dir` entry (it was
        // classified and pushed before `read_dir` was attempted on it), and
        // the readable sibling file is scanned normally.
        let dst_root = dest_dir.join("tree");
        assert!(
            plan.entries.iter().any(|e| e.src == locked
                && e.dst == dst_root.join("locked")
                && e.kind == PlanKind::Dir),
            "locked directory must still get its own Dir entry: {:#?}",
            plan.entries
        );
        assert!(
            plan.entries
                .iter()
                .any(|e| e.src == src.join("readable.txt")
                    && e.dst == dst_root.join("readable.txt")
                    && e.kind == PlanKind::File),
            "readable sibling file must still be scanned: {:#?}",
            plan.entries
        );

        // tree, tree\locked (both dirs) + tree\readable.txt (file).
        assert_eq!(plan.total_dirs, 2);
        assert_eq!(plan.total_files, 1);
        assert_eq!(plan.total_bytes, 5);
    }

    #[test]
    fn rename_style_destination_as_uses_the_literal_target_path() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let src = base.join("a.txt");
        write(&src, b"12345");
        let renamed = base.join("b.txt");

        let plan = build_plan(
            std::slice::from_ref(&src),
            &Destination::As(renamed.clone()),
        );

        assert_eq!(
            plan.entries,
            vec![PlanEntry {
                src,
                dst: renamed,
                kind: PlanKind::File,
            }]
        );
    }
}
