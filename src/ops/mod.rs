//! Shared types for file-system-mutating operations (create/copy/move/
//! delete): [`OpError`], [`OpKind`], [`Destination`], [`resolve_destination`]
//! and [`validate`] (T13, F3.3/F3.4/F4.2). `scan` (T13, F3.7/Q12) builds the
//! recursive copy/move plan on top of a resolved [`Destination`]; `copy`
//! (T14, F3.7-F3.10) executes it.

use std::path::{Component, Path, PathBuf, Prefix};

pub mod copy;
pub mod delete;
pub mod mkdir;
pub mod mv;
pub mod pack;
pub mod scan;

/// Which kind of job a [`Destination`] is being resolved/validated for.
/// `validate`'s error wording depends on this (F3.4 says "copy", F4.2 says
/// "move"). `Delete` never goes through `resolve_destination`/`validate`
/// (F5 targets don't have a destination), but it's part of the same enum
/// per DESIGN.md section 5's `ops/mod.rs` sketch, since `jobs::JobQueue`
/// (T12) and the eventual `submit` entry point key everything off one
/// `OpKind`. `Pack` (F45, T233) likewise never goes through
/// `resolve_destination`/`validate` - packing has its own target resolution
/// (`ops::pack::resolve_pack_target`) - and is never used to build a
/// `Dialog::Transfer` (F15/F16's strip/Queue only show `Copy`/`Move`/`Delete`
/// that way); every exhaustive match over `OpKind` in that Transfer-only code
/// has an `unreachable!` arm for it, same as it already does for `Delete`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpKind {
    Copy,
    Move,
    Delete,
    Pack,
}

impl OpKind {
    /// The verb used in `validate`'s error messages ("Cannot {verb} a file
    /// onto itself", F3.4/F4.2). `pub(crate)` so `archive::copy_into_message`
    /// (F40.9) can reuse the exact same "copy"/"move"/"pack" wording instead
    /// of duplicating it.
    pub(crate) fn verb(self) -> &'static str {
        match self {
            OpKind::Copy => "copy",
            OpKind::Move => "move",
            OpKind::Delete => "delete",
            OpKind::Pack => "pack",
        }
    }
}

/// Where a copy/move's sources land, per F3.3's resolution rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    /// `T` is an existing directory: each source `S` goes to
    /// `T\<name of S>`.
    IntoDir(PathBuf),
    /// `T` does not exist (and there is exactly one source), or `T` exists
    /// as a file and the single source is also a file (see
    /// [`resolve_destination`]'s doc comment for why that existing-file case
    /// also resolves here rather than erroring): the source is copied/moved
    /// **to the literal name `T`** (copy-as / rename / overwrite-conflict,
    /// the last of which is handled later - F3.8, T14 - not here).
    As(PathBuf),
}

/// Errors from an operation that mutates the file system.
#[derive(Debug, thiserror::Error)]
pub enum OpError {
    /// F2.6: the target name already exists, as a file or as a directory.
    /// Kept as its own variant (rather than folded into `Io`) so callers -
    /// the T11 mkdir dialog, and later the copy/move conflict handling - can
    /// show the exact wording `"<name>" already exists` without parsing an
    /// OS error string.
    #[error("\"{name}\" already exists")]
    AlreadyExists { name: String },

    /// Any other OS error (invalid characters such as `a?b`, access denied,
    /// a file blocking a path component, ...), shown using the underlying
    /// `io::Error`'s message (F2.6: "using the OS error text").
    #[error("{0}")]
    Io(#[from] std::io::Error),

    /// F3.3: the target text does not resolve to a usable directory - either
    /// it does not exist and there are several sources, or it ends with a
    /// path separator but is not an existing directory, or it exists but not
    /// as a directory and there is more than one source.
    #[error("Target directory does not exist")]
    TargetDirMissing,

    /// F3.3: the target does not exist and there is exactly one source, but
    /// the target's parent directory doesn't exist either, so there is
    /// nowhere to create it.
    #[error("\"{parent}\" does not exist")]
    ParentMissing { parent: PathBuf },

    /// F3.4/F4.2: a *file* source would land on its own current path.
    #[error("Cannot {op} a file onto itself")]
    FileOntoItself { op: &'static str },

    /// F3.4/F4.2: a *directory* source would land on itself or inside one of
    /// its own subdirectories.
    #[error("Cannot {op} a directory into itself")]
    DirIntoItself { op: &'static str },
}

impl OpError {
    /// Builds an [`OpError::Io`] for an input that is rejected before any OS
    /// call is made (e.g. an empty name), so it still surfaces through the
    /// same "OS error text" path callers already handle.
    fn invalid_name(name: &str, reason: &str) -> Self {
        OpError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("\"{name}\": {reason}"),
        ))
    }
}

/// Resolves the copy/move target field's text into a [`Destination`], per
/// F3.3 (shared by F4.2, with "move" wording supplied by [`validate`], not
/// here - this function's own errors don't mention copy or move at all).
///
/// `target_text` is trimmed and made absolute relative to `base` (the active
/// panel's path): if it is itself an absolute Windows path, [`Path::join`]
/// uses it as-is; otherwise it is resolved under `base`.
///
/// Resolution order (F3.3):
/// 1. The resolved target is an existing directory -> [`Destination::IntoDir`].
/// 2. The (trimmed) text ends with `\` or `/` but the resolved target is not
///    an existing directory -> [`OpError::TargetDirMissing`] ("the same
///    error" as rule 4 below - checked here, before rule 3, because a
///    trailing separator means the user explicitly asked for a directory,
///    even if a same-named file happens to exist without the slash).
/// 3. The resolved target exists (as a file, since rule 1 already excluded
///    directories), there is exactly one source, and that source is a
///    *file* -> [`Destination::As`]. F3.3 calls this "a conflict" (F3.8) -
///    which is an execution-time concern (T14: overwrite/skip prompting),
///    not a resolution failure, so it still resolves to a `Destination`
///    here. With more than one source, or a single source that is a
///    *directory* (which has no sensible resolution against an existing
///    file target), this falls through to the same error as rule 4.
/// 4. The resolved target does not exist and there is exactly one source ->
///    [`Destination::As`], provided the target's parent exists as a
///    directory ([`OpError::ParentMissing`] otherwise). With more than one
///    source (or an existing-non-directory target, or a directory source
///    against an existing-file target, from rule 3) -> [`OpError::TargetDirMissing`].
///
/// Delegates to [`resolve_destination_with`] (T183), passing `sources.len()`
/// and whether the single source (when there is exactly one) is a directory,
/// the two facts rule 3 needs about `sources` without needing the real
/// `&[PathBuf]` slice itself. No behavior change from before T183: every case
/// above reads `sources` only through `sources.len()` and, when that is `1`,
/// `sources[0].is_dir()`.
pub fn resolve_destination(
    base: &Path,
    target_text: &str,
    sources: &[PathBuf],
) -> Result<Destination, OpError> {
    let single_source_is_dir = sources.len() == 1 && sources[0].is_dir();
    resolve_destination_with(base, target_text, sources.len(), single_source_is_dir)
}

/// The general form of [`resolve_destination`] (T183, for F40.7): identical
/// resolution rules, but driven by `source_count` and `single_source_is_dir`
/// instead of a real `&[PathBuf]` slice - an archive's [`crate::archive::ExtractItem`]/
/// [`crate::archive::PlannedMember`] sources (F40) aren't real filesystem
/// paths, so there is nothing to pass as `sources` there. `single_source_is_dir`
/// is only consulted when `source_count == 1`; callers with more than one
/// source may pass either value.
pub fn resolve_destination_with(
    base: &Path,
    target_text: &str,
    source_count: usize,
    single_source_is_dir: bool,
) -> Result<Destination, OpError> {
    let trimmed = target_text.trim();
    let ends_with_sep = trimmed.ends_with('\\') || trimmed.ends_with('/');
    if let Some(err) = reject_drive_relative(trimmed) {
        return Err(err);
    }
    // Normalized *before* any `is_dir`/`exists`/`parent` check below, so a
    // target text containing `..` (e.g. `..\x\` while sitting in `D:\x`)
    // can't slip past those checks - and past `validate`'s "onto/into
    // itself" rejection - as a textually-different path that Windows would
    // actually open at the exact same location as an unnormalized sibling
    // path (see `normalize_lexically`'s doc comment).
    let target_path = normalize_lexically(&base.join(trimmed));

    if target_path.is_dir() {
        return Ok(Destination::IntoDir(target_path));
    }
    if ends_with_sep {
        return Err(OpError::TargetDirMissing);
    }
    if target_path.exists() {
        return if source_count == 1 {
            if single_source_is_dir {
                // F3.3 only defines "existing file target counts as a
                // conflict" for a *file* source; a directory source has no
                // sensible resolution against an existing file (there is no
                // way to "merge" a directory into a file). Fail here rather
                // than deferring to a confusing failure deep inside T14's
                // create-dir step.
                Err(OpError::TargetDirMissing)
            } else {
                Ok(Destination::As(target_path))
            }
        } else {
            Err(OpError::TargetDirMissing)
        };
    }

    if source_count == 1 {
        match target_path.parent() {
            Some(parent) if parent.is_dir() => Ok(Destination::As(target_path)),
            Some(parent) => Err(OpError::ParentMissing {
                parent: parent.to_path_buf(),
            }),
            None => Err(OpError::ParentMissing {
                parent: target_path.clone(),
            }),
        }
    } else {
        Err(OpError::TargetDirMissing)
    }
}

/// Rejects a drive-relative target text (a drive letter + colon with no
/// following root separator, e.g. `C:` or `C:foo`) rather than letting it be
/// resolved: `Path::join`/`PathBuf::push` treat a path with a prefix but no
/// root as *replacing* `base` entirely (per their own docs), so
/// `base.join(trimmed)` in [`resolve_destination`] would silently produce
/// `C:foo` - a path Windows itself resolves against the current directory of
/// drive `C:` *within this process*, not against `base` and not clearly
/// relative to anything the user typed. DESIGN.md's F3.3 doesn't cover this
/// case, and silently resolving it against a process-global, essentially
/// arbitrary current directory is the actually dangerous behavior - so this
/// is rejected with a clear error instead.
///
/// Only a plain [`Prefix::Disk`] (a bare drive letter, e.g. `C:`) is checked
/// here: other prefix kinds (`UNC`, `VerbatimUNC`, `VerbatimDisk`,
/// `Verbatim`, `DeviceNS`, ...) have their own, different rules for what
/// follows the prefix, and [`Path::components`] doesn't reliably report a
/// `RootDir` component right after them even for a path that is already
/// fully absolute (e.g. `\\?\UNC\server\share` or `\\?\C:` on their own -
/// both `\\?\`-verbatim forms) - so applying this same check to them would
/// reject legitimate paths as a false positive. Returns `None` when
/// `trimmed` isn't drive-relative (including when it has no prefix at all,
/// or a non-`Disk` prefix).
fn reject_drive_relative(trimmed: &str) -> Option<OpError> {
    let Some(Component::Prefix(prefix)) = Path::new(trimmed).components().next() else {
        return None;
    };
    if matches!(prefix.kind(), Prefix::Disk(_))
        && !matches!(
            Path::new(trimmed).components().nth(1),
            Some(Component::RootDir)
        )
    {
        return Some(OpError::invalid_name(
            trimmed,
            "drive-relative paths (e.g. \"C:\" or \"C:foo\") are not supported; \
             use a full path such as \"C:\\foo\"",
        ));
    }
    None
}

/// Lexically normalizes `path` by folding `.` and `..` components against
/// their preceding component (stopping at a root/prefix - a leading `..`
/// past the root is a no-op, matching how Windows itself resolves `..`).
/// This is *not* filesystem canonicalization ([`Path::canonicalize`]): it
/// never touches the file system and does not require the path (or any of
/// its components) to exist, which matters here because
/// `resolve_destination` must normalize a target that may not exist yet.
///
/// This exists because a target's text can contain `..` (e.g. `..\x\`
/// typed while the active panel is `D:\x`), which [`Path::join`] does not
/// collapse - so without this, two paths that Windows would open at the
/// exact same location (`D:\x\..\x` and `D:\x`) would compare as different
/// both to `is_dir`/`exists` probes here and to `validate`'s purely textual
/// path comparison, defeating the "copy/move onto/into itself" rejection.
///
/// `pub(crate)` (T185, 5.20 "`confirm_dialog`") so `app.rs` can normalize a
/// typed Transfer target the same lexical way before checking whether it
/// reaches into an open archive (F40.9), rather than writing a second copy
/// of this same `.`/`..` folding.
///
/// T185 review round 2 (BLOCKER, the fifth real instance of the
/// drive-prefixed-member-name escape, this time reachable from a typed
/// Transfer target while the active panel sits inside a drive-prefixed
/// archive folder - see `app.rs`'s `confirm_dialog` for the full
/// reproduction): the previous version of this function built `out` entirely
/// through `out.push(other.as_os_str())`, including for `Normal` components.
/// `PathBuf::push`, on Windows, treats an argument like `C:evil` not as an
/// ordinary folder name but as a drive-relative prefix, discarding everything
/// already accumulated in `out` before it - exactly the quirk
/// `archive_path`/`child_path` (T184) already avoid by building a path as
/// text instead. Only the leading prefix/root component of `path` itself
/// (`root`, below) is trusted (it comes from a real, already-resolved
/// absolute path, never from an archive member name), so only that part is
/// still built via `push`; every component after it - whether an ordinary
/// `Normal` name, or a `..`/leading-`..` kept literally per the folding rule
/// below - is appended as plain text (`segments`, joined with the native
/// separator - `\` on Windows, `/` off it, F23.12 later pass T73 - and
/// wrapped in `PathBuf::from` at the end, never reparsed as a path).
pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
    let mut root = PathBuf::new();
    let mut has_root = false;
    // Distinct from `has_root` above: `has_root` also goes true for a bare
    // `Component::Prefix` with no following `Component::RootDir` (a
    // drive-relative root like `C:` in `C:x`, which is relative to that
    // drive's own ambient current directory - a different thing from a
    // drive-rooted path like `C:\x`). `has_root_dir` only goes true when a
    // real `RootDir` was seen, so the text-building step below can tell the
    // two apart and avoid wrongly rooting a drive-relative input.
    let mut has_root_dir = false;
    let mut segments: Vec<String> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match segments.last().map(String::as_str) {
                Some(last) if last != ".." => {
                    segments.pop();
                }
                Some(_) => {
                    // The last kept segment is itself a literal `..` with
                    // nothing to fold against - keep this one too (matches
                    // the previous behavior: `out.components().next_back()`
                    // on an `out` ending in a pushed ".." reports
                    // `Component::ParentDir`, not `Normal`, so it never
                    // folds either).
                    segments.push("..".to_string());
                }
                None => {
                    if has_root {
                        // Already at the root: `..` past it is a no-op.
                    } else {
                        // A leading `..` with nothing to fold against (only
                        // possible for a relative `path`, which `resolve_destination`
                        // never passes in since it always joins onto an
                        // absolute `base`) - keep it literally.
                        segments.push("..".to_string());
                    }
                }
            },
            Component::Normal(s) => segments.push(s.to_string_lossy().into_owned()),
            Component::RootDir | Component::Prefix(_) => {
                root.push(component.as_os_str());
                has_root = true;
                has_root_dir |= matches!(component, Component::RootDir);
            }
        }
    }
    if segments.is_empty() {
        return root;
    }
    // F23.12 (later pass, T73): joined with the native separator (`\` on
    // Windows, `/` off it - the only two `MAIN_SEPARATOR` is ever defined
    // for), not a hardcoded `\`, so a target text resolved off Windows
    // doesn't end up with literal backslashes inside what should be separate
    // path components (the same class of bug `cmdline::resolve_cd_target`
    // had before this pass).
    let sep = std::path::MAIN_SEPARATOR;
    let mut text = root.to_string_lossy().into_owned();
    if has_root_dir && !text.ends_with('\\') && !text.ends_with('/') {
        text.push(sep);
    }
    text.push_str(&segments.join(&sep.to_string()));
    PathBuf::from(text)
}

/// Rejects a resolved [`Destination`] that would copy/move a source onto or
/// into itself (F3.4/F4.2), before any work starts. `kind` picks the error
/// wording ("copy" vs "move"; `OpKind::Delete` never reaches this function).
///
/// For each source, this computes the *effective* destination path it would
/// land on (`dir.join(source's file name)` for [`Destination::IntoDir`], or
/// the literal target for [`Destination::As`]) and compares it against the
/// source's own current path, checked in this order for every source
/// (regardless of file/dir):
/// - the effective destination is exactly the source's own current path ->
///   [`OpError::FileOntoItself`] (F4.2's "moving an item onto its own path",
///   e.g. a no-op rename through the target field back to the same name -
///   this uses the *file* wording even for a directory source, per F4.2).
/// - otherwise, if the source is a directory and the effective destination
///   is anywhere inside it (a strict descendant, since exact equality was
///   already ruled out above) -> [`OpError::DirIntoItself`].
///
/// Path comparison is case-insensitive component-by-component (Windows
/// paths). Three comparisons are run for each source, any of which can
/// trigger the rejection:
/// - a purely textual one (via [`normalize_lexically`]) that never touches
///   the file system, so it still works when the destination doesn't exist
///   yet (the common case) - this alone defeats `..` aliasing (whether
///   already folded away by [`resolve_destination`], or present because this
///   is called directly with some other `Destination`);
/// - a real-filesystem one (via [`canonicalize_named`]/
///   [`canonicalize_destination`]) that additionally catches Windows path
///   *aliasing* the textual comparison can't see: a trailing dot or space on
///   a file or directory name (e.g. target `a.txt.` for source `a.txt`, or
///   `x.\` for real directory `x`), a `\\?\`-prefixed target aliasing a
///   plain-path source, an 8.3 short name, or a junction/symlink along a
///   parent directory - Windows silently resolves all of these to the same
///   real location when the path is actually opened, even though they
///   differ as text. This deliberately does *not* follow a final symlink on
///   the source side (see [`canonicalize_named`]'s doc comment), so it's the
///   right check for the two directory-identity comparisons above, which
///   care about the *link's own* location, not its target's;
/// - a fully-resolved one (`src.canonicalize()` against the effective
///   destination's own `.canonicalize()`, both following any final symlink)
///   that catches the case the previous check deliberately misses: per Q12,
///   copying/moving a *file* symlink acts on its target's contents, so if
///   `src` is a symlink whose destination is the very file/directory it
///   would land on, the copy would read through the link while truncating
///   what it points at. Only `FileOntoItself` is raised here (not
///   `DirIntoItself`): this is specifically the "read through a link, write
///   to its target" hazard, not a directory-identity question. Both sides
///   must exist and canonicalize successfully for this to apply - a
///   not-yet-existing destination can't yet be "read through" this way, and
///   `resolve_destination` never produces a `Destination` for a directory
///   source landing on an existing file, so `is_dir` doesn't need to be
///   checked here.
///
/// Every check is skipped (falling back to whichever comparisons still work)
/// when canonicalization fails - e.g. a path component doesn't exist, or
/// access is denied - since `validate` must still work for the common case
/// of a destination that doesn't exist yet.
///
/// All three comparisons only rely on the source and destination paths
/// already being absolute, which holds for every source (a panel item's real
/// path) and every `Destination`.
///
/// Defense in depth for whoever implements T14 (the copy/move executor):
/// even with all three checks here, some Windows path-equivalence case could
/// in principle still slip through (this function can't cover every alias
/// Windows recognizes). T14's copy step should independently guard against
/// overwriting the file it is currently reading from - e.g. by comparing the
/// source and destination's file index/volume serial number on the open
/// handles - as a backstop that doesn't depend on path comparison at all.
pub fn validate(kind: OpKind, sources: &[PathBuf], dest: &Destination) -> Result<(), OpError> {
    let op = kind.verb();
    for src in sources {
        let src_norm = normalize_lexically(src);
        let effective_dest_norm = normalize_lexically(&effective_destination_text(dest, &src_norm));
        let is_dir = src_norm.is_dir();

        // Exact-path equality is checked first, for every source regardless
        // of file/dir: F4.2 says "moving an item onto its own path" (an
        // exact match) always gets the file wording, even for a directory
        // source - only a destination *strictly inside* the source (not
        // equal to it) is the "directory into itself" case.
        if paths_equal(&effective_dest_norm, &src_norm) {
            return Err(OpError::FileOntoItself { op });
        }
        if is_dir && is_same_or_within(&effective_dest_norm, &src_norm) {
            return Err(OpError::DirIntoItself { op });
        }

        if let (Some(real_src), Some(real_dest)) =
            (canonicalize_named(src), canonicalize_destination(dest, src))
        {
            if paths_equal(&real_dest, &real_src) {
                return Err(OpError::FileOntoItself { op });
            }
            if is_dir && is_same_or_within(&real_dest, &real_src) {
                return Err(OpError::DirIntoItself { op });
            }
        }

        // Fully-resolved comparison (T13 review round 3, finding 1): unlike
        // `canonicalize_named` above, `Path::canonicalize` follows a final
        // symlink on *both* sides, so this specifically catches a source
        // that is itself a file symlink landing on (or via alias, on) its
        // own target - see this function's doc comment.
        if let (Ok(fully_resolved_src), Ok(fully_resolved_dest)) =
            (src.canonicalize(), effective_dest_norm.canonicalize())
        {
            if paths_equal(&fully_resolved_dest, &fully_resolved_src) {
                return Err(OpError::FileOntoItself { op });
            }
        }
    }
    Ok(())
}

/// The textual effective destination for `src` under `dest` (see
/// [`validate`]'s doc comment): `dir.join(src's file name)` for
/// [`Destination::IntoDir`], or the literal target for [`Destination::As`].
fn effective_destination_text(dest: &Destination, src: &Path) -> PathBuf {
    match dest {
        Destination::IntoDir(dir) => match src.file_name() {
            Some(name) => dir.join(name),
            None => dir.clone(),
        },
        Destination::As(target) => target.clone(),
    }
}

/// Canonicalizes `path`'s *parent* and rejoins `path`'s own file name, so the
/// real (alias-free) location of `path` can be compared without following
/// `path` itself if it happens to be a symlink - canonicalizing `path`
/// directly would resolve through the symlink to its target, which is a
/// different location than the link path itself and must not be conflated
/// with it here. Returns `None` if `path` has no file name/parent, or the
/// parent can't be canonicalized (doesn't exist, access denied, ...).
///
/// This not-following behavior is correct for [`validate`]'s two
/// directory-identity comparisons (exact match / strictly-inside), which ask
/// "is the destination the source *link itself*, or somewhere inside it" -
/// following the link there would compare the wrong thing (the link's
/// target) against the destination. It is *not* sufficient on its own,
/// though: `validate` also runs a second, fully-resolved comparison directly
/// via [`Path::canonicalize`] (which *does* follow a final symlink on both
/// sides), to catch the Q12 case where a *file* symlink's own copied content
/// is its target's - copying/moving that link onto its own resolved target
/// would destroy the target even though the link's path and the target's
/// path look unrelated as plain paths. Both comparisons run; either can
/// trigger the rejection.
fn canonicalize_named(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?;
    let parent = path.parent()?;
    let canonical_parent = parent.canonicalize().ok()?;
    Some(canonical_parent.join(name))
}

/// The real (canonicalized) effective destination for `src` under `dest`,
/// mirroring [`effective_destination_text`] but resolving through the real
/// file system so path aliasing (trailing dots/spaces, `\\?\` prefixes,
/// short names, junctions) can't hide an actual same-location destination
/// (see [`validate`]'s doc comment). Returns `None` when the relevant path
/// can't be canonicalized (most commonly: the destination doesn't exist
/// yet), in which case `validate` falls back to the textual comparison
/// alone.
fn canonicalize_destination(dest: &Destination, src: &Path) -> Option<PathBuf> {
    match dest {
        // `IntoDir` is only ever constructed once the target has already
        // been confirmed to exist as a directory (see
        // `resolve_destination`), so canonicalizing it directly - rather
        // than going through `canonicalize_named` - is both correct and
        // simpler.
        Destination::IntoDir(dir) => {
            let canonical_dir = dir.canonicalize().ok()?;
            Some(canonical_dir.join(src.file_name()?))
        }
        // An `As` target may or may not exist yet (copy-as/rename vs.
        // overwrite-conflict, F3.3): canonicalize it directly when it
        // exists, otherwise fall back to canonicalizing its parent and
        // rejoining its own name, same as the source side.
        Destination::As(target) => {
            if target.exists() {
                target.canonicalize().ok()
            } else {
                canonicalize_named(target)
            }
        }
    }
}

/// Path components normalized for same-path comparison, without touching
/// the file system: lower-cased on Windows (NTFS is case-insensitive) via
/// [`component_key`], or kept exactly as typed off it.
fn normalize_components(path: &Path) -> Vec<String> {
    path.components().map(component_key).collect()
}

/// Q101 (F23.12, later pass T73): the same case-sensitivity split as
/// `settings::same_folder` - Windows folds case (NTFS is case-insensitive),
/// off Windows the comparison is case-sensitive (most Unix filesystems are),
/// so this one rule is shared between macOS and Linux rather than split
/// further. Without this split, `validate`'s "onto/into itself" check
/// (below) would wrongly refuse copying `a.txt` onto a same-folder `A.txt`
/// on a case-sensitive filesystem, treating two different files as one.
#[cfg(windows)]
fn component_key(component: Component<'_>) -> String {
    component.as_os_str().to_string_lossy().to_lowercase()
}

#[cfg(not(windows))]
fn component_key(component: Component<'_>) -> String {
    component.as_os_str().to_string_lossy().into_owned()
}

/// True if `path` and `ancestor` are the same path, or `path` is anywhere
/// inside `ancestor` (component-prefix match, case-insensitive). `pub(crate)`
/// (T184, 5.20 "Where \"inside an archive\" lives") so `app.rs` can reuse it
/// unchanged to decide whether a path is at or below an open archive's own
/// file, rather than writing a second copy of the same comparison.
pub(crate) fn is_same_or_within(path: &Path, ancestor: &Path) -> bool {
    let path_components = normalize_components(path);
    let ancestor_components = normalize_components(ancestor);
    ancestor_components.len() <= path_components.len()
        && path_components[..ancestor_components.len()] == ancestor_components[..]
}

/// True if `a` and `b` are the same path (case-insensitive).
fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_components(a) == normalize_components(b)
}

/// Clears the read-only bit so an overwrite (Q5: "the Overwrite choice
/// clears read-only first"), an extraction's own overwrite-prep
/// (`archive::extract::clear_readonly`), a delete of a read-only
/// file/directory (F5), a move's cross-volume copy-then-remove fallback, or a
/// remote transfer's own overwrite-prep can proceed. On Windows this is
/// exactly `Permissions::set_readonly(false)` - the read-only *attribute*,
/// with no other side effect. On Unix, `set_readonly(false)` is documented to
/// instead OR in *every* write bit (owner, group, other, `0o222`), which
/// would make the file world-writable - not what "clear read-only" means
/// here - so this only adds the owner's own write bit (`0o200`) instead,
/// leaving every other permission bit exactly as it was.
///
/// `pub(crate)` (T238, follow-up to T73): originally a private helper inside
/// `ops::copy`, moved here so every other site that needs to clear read-only
/// on Unix (`archive::extract`, `ops::delete`, `ops::mv`, `remote::transfer`)
/// can share this exact same fix instead of each carrying its own
/// `set_readonly(false)` call - which, left as-is, would make a file
/// world-writable on Unix at each of those sites too, now that T73 landed
/// real Unix support.
#[cfg(windows)]
pub(crate) fn allow_write(perms: &mut std::fs::Permissions) {
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(false);
}

#[cfg(unix)]
pub(crate) fn allow_write(perms: &mut std::fs::Permissions) {
    use std::os::unix::fs::PermissionsExt;
    perms.set_mode(perms.mode() | 0o200);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mkdir_all(path: &Path) {
        std::fs::create_dir_all(path).expect("create_dir_all");
    }

    fn touch(path: &Path) {
        if let Some(parent) = path.parent() {
            mkdir_all(parent);
        }
        std::fs::write(path, b"x").expect("write file");
    }

    // ---- resolve_destination -------------------------------------------

    #[test]
    fn existing_directory_target_resolves_to_into_dir() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let target_dir = base.join("dest");
        mkdir_all(&target_dir);
        let source = base.join("a.txt");
        touch(&source);

        let dest = resolve_destination(base, "dest", &[source]).expect("resolve_destination");
        assert_eq!(dest, Destination::IntoDir(target_dir));
    }

    #[test]
    fn nonexistent_single_source_target_resolves_to_as() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);

        let dest = resolve_destination(base, "b.txt", &[source]).expect("resolve_destination");
        assert_eq!(dest, Destination::As(base.join("b.txt")));
    }

    #[test]
    fn nonexistent_target_with_several_sources_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        let b = base.join("b.txt");
        touch(&a);
        touch(&b);

        let err = resolve_destination(base, "nope", &[a, b]).expect_err("must fail");
        assert!(matches!(err, OpError::TargetDirMissing));
        assert_eq!(err.to_string(), "Target directory does not exist");
    }

    #[test]
    fn trailing_separator_on_nonexistent_target_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);

        for text in ["nope\\", "nope/"] {
            let err = resolve_destination(base, text, std::slice::from_ref(&source))
                .expect_err("must fail");
            assert!(matches!(err, OpError::TargetDirMissing), "text={text:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn nonexistent_target_whose_parent_is_also_missing_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);

        let err = resolve_destination(base, "missing_parent\\new_name", &[source])
            .expect_err("must fail");
        match err {
            OpError::ParentMissing { parent } => {
                assert_eq!(parent, base.join("missing_parent"));
            }
            other => panic!("expected ParentMissing, got {other:?}"),
        }
    }

    #[test]
    fn existing_file_target_with_one_source_resolves_to_as_conflict() {
        // F3.3: "counts as a conflict" (F3.8) - still resolves here; the
        // actual overwrite prompt is an execution-time concern (T14).
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);
        let existing_target = base.join("existing.txt");
        touch(&existing_target);

        let dest =
            resolve_destination(base, "existing.txt", &[source]).expect("resolve_destination");
        assert_eq!(dest, Destination::As(existing_target));
    }

    #[test]
    fn existing_file_target_with_several_sources_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        let b = base.join("b.txt");
        touch(&a);
        touch(&b);
        touch(&base.join("existing.txt"));

        let err = resolve_destination(base, "existing.txt", &[a, b]).expect_err("must fail");
        assert!(matches!(err, OpError::TargetDirMissing));
    }

    // ---- validate ---------------------------------------------------------

    #[test]
    fn copy_onto_itself_is_rejected_with_copy_wording() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::IntoDir(base.to_path_buf());
        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[test]
    fn move_onto_itself_is_rejected_with_move_wording() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::IntoDir(base.to_path_buf());
        let err = validate(OpKind::Move, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot move a file onto itself");
    }

    /// Q101 (F23.12, later pass T73): on Windows, `copy_onto_itself_is_
    /// rejected_with_copy_wording` above would also reject this input, since
    /// `component_key` lower-cases there - but off Windows (ext4 and most
    /// other Unix filesystems are case-sensitive by default), `A.TXT` and
    /// `a.txt` are two different names, so copying `a.txt` "as" `A.TXT` in
    /// the same directory must succeed, not be rejected as "onto itself".
    /// This pins down that `component_key`'s `#[cfg(not(windows))]` body
    /// (which keeps case exactly as typed) is genuinely wired into
    /// `validate`'s own comparison, not just present but unused - the
    /// regression this would have caught is the MINOR T73's review round 1
    /// found and fixed: `paths_equal`/`is_same_or_within` still lower-casing
    /// on Unix despite the new case-sensitive decision.
    #[cfg(not(windows))]
    #[test]
    fn copy_as_a_case_differing_name_in_the_same_folder_is_not_onto_itself_off_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::As(base.join("A.TXT"));
        validate(OpKind::Copy, &[a], &dest).expect(
            "a.txt and A.TXT are different files on a case-sensitive filesystem, not the same path",
        );
    }

    /// The exact-case counterpart of the test above: `a.txt` "as" `a.txt` in
    /// the same directory (no case difference at all) must still be
    /// rejected as "onto itself" off Windows, same as it always was - the
    /// case-sensitivity split only changes behaviour when the case actually
    /// differs.
    #[cfg(not(windows))]
    #[test]
    fn copy_as_the_exact_same_name_in_the_same_folder_is_still_onto_itself_off_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::As(base.join("a.txt"));
        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[test]
    fn directory_copied_onto_its_own_exact_path_is_rejected_with_file_wording() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        mkdir_all(&sub);

        // Copying `sub` with target `.` (base) means each source lands at
        // `base\<name>` - i.e. `sub`'s own exact path. F4.2: an exact-path
        // match always gets the file wording, even for a directory source -
        // "directory into itself" is reserved for a *strictly nested*
        // destination (see `directory_copied_into_its_own_subdirectory_is_rejected`
        // below).
        let dest = Destination::IntoDir(base.to_path_buf());
        let err = validate(OpKind::Copy, &[sub], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[test]
    fn directory_copied_into_its_own_subdirectory_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        let nested = sub.join("nested");
        mkdir_all(&nested);

        // Target text resolves to `sub\nested`, itself inside `sub`.
        let dest = Destination::IntoDir(nested.clone());
        let err = validate(OpKind::Copy, &[sub], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a directory into itself");
    }

    #[test]
    fn move_onto_own_path_via_rename_is_rejected() {
        // F4.2: "Moving an item onto its own path is rejected with `Cannot
        // move a file onto itself`" - a rename-style `Destination::As` whose
        // target is exactly the source's current path.
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::As(a.clone());
        let err = validate(OpKind::Move, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot move a file onto itself");
    }

    #[test]
    fn valid_copy_into_other_directory_passes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);
        let other = base.join("other");
        mkdir_all(&other);

        let dest = Destination::IntoDir(other);
        validate(OpKind::Copy, &[a], &dest).expect("valid copy must pass");
    }

    #[test]
    fn valid_rename_to_a_different_name_passes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let dest = Destination::As(base.join("b.txt"));
        validate(OpKind::Move, &[a], &dest).expect("valid rename must pass");
    }

    #[test]
    fn valid_directory_copy_to_unrelated_directory_passes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        mkdir_all(&sub);
        let elsewhere = base.join("elsewhere");
        mkdir_all(&elsewhere);

        let dest = Destination::IntoDir(elsewhere);
        validate(OpKind::Copy, &[sub], &dest).expect("valid directory copy must pass");
    }

    // ---- `..` normalization (T13 review finding 1) ------------------------

    #[cfg(windows)]
    #[test]
    fn dotdot_target_resolving_to_source_directory_is_rejected_as_file_onto_itself() {
        // Reproduces the data-loss scenario from the T13 review: in panel
        // `<base>`, copying `<base>\a.txt` with a target text like
        // `..\<base's own name>\` textually differs from `<base>`, but
        // Windows resolves it to the exact same directory -
        // `resolve_destination` must normalize `..` away before `validate`
        // runs, or the "copy onto itself" rejection is bypassed and T14
        // would treat it as a same-name conflict instead (and Overwrite
        // would truncate the very file being copied).
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let base_name = base
            .file_name()
            .expect("tempdir has a name")
            .to_str()
            .expect("tempdir name is valid UTF-8");
        let a = base.join("a.txt");
        touch(&a);

        let target_text = format!("..\\{base_name}\\");
        let dest = resolve_destination(base, &target_text, std::slice::from_ref(&a))
            .expect("resolve_destination");
        assert_eq!(dest, Destination::IntoDir(base.to_path_buf()));

        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[cfg(windows)]
    #[test]
    fn dotdot_target_into_own_subdirectory_is_rejected_as_dir_into_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        let nested = sub.join("nested");
        mkdir_all(&nested);

        // `sub\..\sub\nested` textually differs from `sub\nested` but
        // normalizes to the exact same directory, still inside `sub`.
        let dest = resolve_destination(base, "sub\\..\\sub\\nested", std::slice::from_ref(&sub))
            .expect("resolve_destination");
        assert_eq!(dest, Destination::IntoDir(nested));

        let err = validate(OpKind::Copy, &[sub], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a directory into itself");
    }

    // ---- resolve_destination edge cases (T13 review findings 4, 5) --------

    #[cfg(windows)]
    #[test]
    fn target_whose_parent_is_an_existing_file_resolves_to_parent_missing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);
        let parent_as_file = base.join("somefile.txt");
        touch(&parent_as_file);

        let err = resolve_destination(base, "somefile.txt\\new", &[source]).expect_err("must fail");
        match err {
            OpError::ParentMissing { parent } => assert_eq!(parent, parent_as_file),
            other => panic!("expected ParentMissing, got {other:?}"),
        }
    }

    #[test]
    fn directory_source_onto_existing_file_target_is_an_error() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        mkdir_all(&sub);
        touch(&base.join("existing.txt"));

        let err = resolve_destination(base, "existing.txt", &[sub]).expect_err("must fail");
        assert!(matches!(err, OpError::TargetDirMissing));
    }

    #[cfg(windows)]
    #[test]
    fn drive_relative_target_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let source = base.join("a.txt");
        touch(&source);

        // A bare drive letter, or a drive letter followed by a relative
        // path with no root separator, is ambiguous (Windows resolves it
        // against the process's current directory on that drive) - reject
        // it outright rather than silently resolving it that way.
        for text in ["C:", "C:foo", "c:bar\\baz"] {
            let err = resolve_destination(base, text, std::slice::from_ref(&source))
                .expect_err("must fail");
            assert!(matches!(err, OpError::Io(_)), "text={text:?}, err={err:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn verbatim_and_unc_prefixed_targets_are_not_rejected_as_drive_relative() {
        // T13 review round 3, finding 3: only a plain `Prefix::Disk` (e.g.
        // `C:`) is drive-relative in the way this check cares about.
        // `\\?\C:` and `\\?\C:\foo` are `VerbatimDisk`, and
        // `\\?\UNC\server\share` is `VerbatimUNC` - neither is drive-relative,
        // even though `Path::components()` doesn't report a `RootDir` right
        // after the bare `\\?\C:` or `\\?\UNC\server\share` forms (nothing
        // follows the prefix at all). A plain UNC path is unaffected either
        // way (its `RootDir` is always present). Checked directly against
        // `reject_drive_relative`, rather than through `resolve_destination`,
        // to avoid touching the real file system for paths that don't exist
        // (a nonexistent UNC server path can hang trying to resolve).
        for text in [
            r"\\?\C:",
            r"\\?\C:\foo",
            r"\\?\UNC\server\share",
            r"\\?\UNC\server\share\foo",
            r"\\server\share",
            r"\\server\share\foo",
        ] {
            assert!(
                reject_drive_relative(text).is_none(),
                "text={text:?} must not be rejected as drive-relative"
            );
        }

        // Sanity check that the helper still rejects the genuinely
        // drive-relative cases (mirrors `drive_relative_target_is_rejected`
        // above, which exercises the same rejection through the full
        // `resolve_destination` path).
        for text in ["C:", "C:foo", "c:bar\\baz"] {
            assert!(
                reject_drive_relative(text).is_some(),
                "text={text:?} must be rejected as drive-relative"
            );
        }
    }

    // ---- real-filesystem path aliasing (T13 review round 2) ---------------
    //
    // These reproduce the Windows path-equivalence tricks that a purely
    // textual comparison can't see (see `validate`'s doc comment): a
    // trailing dot/space on a name, an extended-length `\\?\` prefix, and
    // combinations of those that would otherwise let a copy/move land back
    // on (or inside) its own source undetected.

    #[cfg(windows)]
    #[test]
    fn trailing_dot_file_target_matching_source_is_rejected_as_onto_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        // "a.txt." is a different string than "a.txt", but Windows silently
        // drops the trailing dot when the path is actually opened, so it is
        // really the same file.
        let alias = PathBuf::from(format!("{}.", a.display()));
        let dest = Destination::As(alias);
        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[cfg(windows)]
    #[test]
    fn trailing_dot_or_space_directory_target_matching_source_is_rejected_as_onto_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let x = base.join("x");
        mkdir_all(&x);

        for suffix in [".", " "] {
            let alias = PathBuf::from(format!("{}{suffix}", x.display()));
            let dest = Destination::As(alias);
            let err =
                validate(OpKind::Move, std::slice::from_ref(&x), &dest).expect_err("must fail");
            assert_eq!(
                err.to_string(),
                "Cannot move a file onto itself",
                "suffix={suffix:?}"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn extended_length_prefixed_target_matching_plain_path_source_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("a.txt");
        touch(&a);

        let verbatim = PathBuf::from(format!(r"\\?\{}", a.display()));
        let dest = Destination::As(verbatim);
        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    #[cfg(windows)]
    #[test]
    fn trailing_dot_directory_target_landing_source_inside_itself_is_rejected_as_into_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let sub = base.join("sub");
        mkdir_all(&sub);

        // `IntoDir("sub.")` aliases the real `sub` directory, so copying
        // `sub` "into" it actually means landing `sub` inside itself
        // (`sub\sub`) - textually `sub.\sub` looks unrelated to `sub`, but
        // it is a real subdirectory of it.
        let alias = PathBuf::from(format!("{}.", sub.display()));
        let dest = Destination::IntoDir(alias);
        let err = validate(OpKind::Copy, &[sub], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a directory into itself");
    }

    #[test]
    fn text_only_match_rejects_onto_itself_when_canonicalize_cannot_run_at_all() {
        // T13 review round 3, finding 2: the previous version of this test
        // created `a.txt` before comparing, so the destination existed and
        // canonicalized successfully - the real-filesystem comparisons in
        // `validate` would have caught the rejection on their own, proving
        // nothing about the textual fallback specifically. Here `missing`
        // itself doesn't exist, so `Path::canonicalize()` fails for the
        // source's parent *and* the destination's parent (and, for the
        // fully-resolved check, for the source/destination paths
        // themselves too) - only the purely textual comparison can catch
        // this rejection, proving that fallback path actually works.
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let a = base.join("missing").join("a.txt");

        let dest = Destination::As(a.clone());
        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    /// T13 review round 3, finding 1: `a.lnk` is a *file* symlink pointing at
    /// `b.txt`. Copying `a.lnk` with target text `"b.txt"` must be rejected:
    /// per Q12, copying a file symlink copies its *target's* contents, so
    /// this would read `b.txt` through the link while truncating `b.txt`
    /// itself for writing - destroying it. Before this fix, the source side
    /// (`canonicalize_named`, which deliberately doesn't follow `a.lnk`'s own
    /// final symlink) and the destination side (`b.txt.canonicalize()`,
    /// which does follow symlinks) were resolved inconsistently, so neither
    /// the textual nor the real-filesystem comparison caught this.
    ///
    /// Creating a file symlink on Windows requires Developer Mode or admin
    /// privileges; if `symlink_file` fails for that reason, this test skips
    /// itself rather than failing - `tests/listing.rs`'s T2 tests sidestep
    /// the same requirement by using junctions (`mklink /J`) instead, but a
    /// junction can't stand in for a *file* symlink here since this
    /// specifically exercises the file-symlink-onto-its-own-target hazard.
    #[cfg(windows)]
    #[test]
    fn file_symlink_copied_onto_its_own_target_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let b = base.join("b.txt");
        touch(&b);
        let a = base.join("a.lnk");

        if let Err(e) = std::os::windows::fs::symlink_file(&b, &a) {
            eprintln!(
                "skipping file_symlink_copied_onto_its_own_target_is_rejected: \
                 creating a file symlink failed ({e}) - this requires \
                 Developer Mode or admin privileges on Windows"
            );
            return;
        }

        let dest = resolve_destination(base, "b.txt", std::slice::from_ref(&a))
            .expect("resolve_destination");
        assert_eq!(dest, Destination::As(b));

        let err = validate(OpKind::Copy, &[a], &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    /// Regression test for the third, fully-resolved comparison in
    /// [`validate`] (T13 review round 3, finding 1), covering the same code
    /// path as `file_symlink_copied_onto_its_own_target_is_rejected` above
    /// but *without* needing symlink-creation privilege: a directory
    /// *junction* (`mklink /J`, the same pattern used by `tests/listing.rs`'s
    /// T2 tests and by `src/ops/scan.rs`'s own junction tests) needs no
    /// elevated privilege at all, unlike `symlink_file`/`symlink_dir`.
    ///
    /// Here the *source* itself is the junction `link` (pointing at the real
    /// directory `real`), and the destination is `Destination::As(real)` -
    /// the real directory reached directly, not through the junction. This
    /// isolates the third check specifically:
    /// - the purely textual comparison sees `link` and `real` as unrelated
    ///   paths (they don't even share a path component beyond `base`), so it
    ///   can't catch this;
    /// - `canonicalize_named`'s parent-only canonicalization deliberately
    ///   does not follow `src` itself, only its parent - and the reparse
    ///   point here is on `link`'s own component, not on its parent (which is
    ///   just `base`, an ordinary directory) - so it still sees the source as
    ///   the literal `<base>\link` path, unresolved. The assertion below
    ///   pins this down directly, so the test doesn't silently start passing
    ///   for the wrong reason if that helper's behavior ever changes;
    /// - only `src.canonicalize()` (which opens the path and therefore
    ///   follows *any* reparse point along it, including a junction as the
    ///   final component - unlike `canonicalize_named`) resolves `link` to
    ///   the exact same real location as `real`'s own canonicalization. That
    ///   is precisely what the third check in `validate` does, and nothing
    ///   else does.
    ///
    /// If the third check were removed from `validate`, this call would
    /// return `Ok(())` instead of failing (going on to have T14 copy `real`'s
    /// own contents into itself through the junction).
    #[cfg(windows)]
    #[test]
    fn directory_junction_source_landing_on_its_own_real_target_is_rejected() {
        let dir = tempfile::tempdir().expect("tempdir");
        let base = dir.path();
        let real = base.join("real");
        mkdir_all(&real);
        touch(&real.join("inside.txt"));

        let link = base.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&real)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        // Sanity check that this test is actually pinned to the *third*
        // check and not something the parent-canonicalized-not-following
        // check (the second one) would already catch on its own.
        let dest = Destination::As(real.clone());
        let real_src_via_parent_only = canonicalize_named(&link).expect("parent canonicalizes");
        let real_dest_via_parent_only =
            canonicalize_destination(&dest, &link).expect("destination canonicalizes");
        assert!(
            !paths_equal(&real_dest_via_parent_only, &real_src_via_parent_only),
            "test setup invalid: the parent-only check already treats {link:?} \
             and {real:?} as the same path ({real_src_via_parent_only:?} vs \
             {real_dest_via_parent_only:?}), so this test would no longer be \
             specific to the fully-resolved (third) check"
        );

        let err =
            validate(OpKind::Copy, std::slice::from_ref(&link), &dest).expect_err("must fail");
        assert_eq!(err.to_string(), "Cannot copy a file onto itself");
    }

    // ---- allow_write (T238, follow-up to T73) ------------------------------
    //
    // No existing test, on either platform, called `allow_write` directly -
    // every other test only exercises it indirectly through a full
    // copy/move/delete/extract pipeline, which can't isolate what the
    // function itself does to a `Permissions` value. The `#[cfg(unix)]` test
    // below in particular can't run in this sandbox (Windows-only CI/dev
    // machine), but it pins down the exact bit arithmetic by hand so a
    // regression (e.g. someone "simplifying" back to `mode | 0o222`) is
    // caught the moment it's actually built on Unix.

    #[cfg(windows)]
    #[test]
    fn allow_write_clears_the_readonly_attribute() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("a.txt");
        touch(&path);
        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).expect("set_permissions");

        let mut perms = std::fs::metadata(&path).expect("metadata").permissions();
        assert!(perms.readonly(), "test setup: file must start read-only");
        allow_write(&mut perms);
        assert!(
            !perms.readonly(),
            "allow_write must clear the read-only attribute"
        );
    }

    /// Pins down the exact bit arithmetic behind T238's fix: on Unix,
    /// `allow_write` must OR in exactly the owner-write bit (`0o200`) and
    /// nothing else - it must never touch the group/other write bits
    /// (`0o020`/`0o002`), the way the original bug
    /// (`Permissions::set_readonly(false)`, documented to OR in `0o222`)
    /// did, since that would make a file world-writable instead of merely
    /// clearing the read-only attribute.
    #[cfg(unix)]
    #[test]
    fn allow_write_adds_only_the_owner_write_bit_on_unix() {
        use std::os::unix::fs::PermissionsExt;

        // The common case this fix targets (read-only for everyone,
        // matching the original T73 bug report, and `allow_write`'s own doc
        // comment): 0o444 -> 0o644 (owner gains write; group/other stay
        // read-only, matching the original T73 fix's intent exactly).
        let mut perms = std::fs::Permissions::from_mode(0o444);
        allow_write(&mut perms);
        assert_eq!(perms.mode() & 0o777, 0o644);
        assert!(
            !perms.readonly(),
            "allow_write must clear std's own readonly() check (mode & 0o222 == 0) too"
        );

        // No permissions at all (0o000): `allow_write` must still only add
        // 0o200 - it must never also grant group/other write access the
        // way `mode | 0o222` (the old bug) would have.
        let mut perms = std::fs::Permissions::from_mode(0o000);
        allow_write(&mut perms);
        assert_eq!(perms.mode() & 0o777, 0o200);

        // A file that already has group/other write bits set (unusual, but
        // possible) keeps them exactly as they were: `allow_write` only
        // ever ORs in 0o200, so it can neither be the source of a newly
        // world-writable file nor clear a bit that was already set.
        let mut perms = std::fs::Permissions::from_mode(0o646);
        allow_write(&mut perms);
        assert_eq!(perms.mode() & 0o777, 0o646);

        // Owner already had write (0o200 already set): OR-ing it again is a
        // no-op, not a toggle.
        let mut perms = std::fs::Permissions::from_mode(0o600);
        allow_write(&mut perms);
        assert_eq!(perms.mode() & 0o777, 0o600);
    }

    // ---- normalize_lexically (T185 review round 2, remaining MINOR) -------

    /// Pins the pre-regression behavior for a path whose root is a bare
    /// drive prefix with *no* `Component::RootDir` - a genuinely
    /// drive-*relative* path (`C:x`, as opposed to the drive-*rooted*
    /// `C:\x`). The rewritten `normalize_lexically` (T185's BLOCKER fix)
    /// sets `has_root = true` for *any* `Component::Prefix`, rooted or not,
    /// so it always inserts a `\` separator between the prefix and the
    /// first segment - giving `"C:\\y"` (rooted at `C:\`) here, a genuinely
    /// different filesystem location than the `"C:y"` (still relative to
    /// drive C:'s own current directory) the old, pre-rewrite code gave.
    ///
    /// No caller can currently reach this with a real write (callers reject
    /// drive-relative target text via `reject_drive_relative` before ever
    /// calling `normalize_lexically`, and every other caller only ever
    /// passes an already-absolute, rooted path) - but it is a real, silent
    /// behavior change for any future caller, so this is pinned here as a
    /// `#[should_panic]`-free, directly-failing regression test rather than
    /// left undocumented. This test is EXPECTED TO FAIL against the
    /// as-shipped T185 code (it currently returns `"C:\\y"`); a programmer
    /// needs to track whether a real `Component::RootDir` was seen (not
    /// just any `Component::Prefix`) before inserting that separator, per
    /// the reviewer's suggested fix in `normalize_lexically`'s own doc
    /// comment.
    #[cfg(windows)]
    #[test]
    fn normalize_lexically_keeps_a_drive_relative_root_un_rooted() {
        let normalized = normalize_lexically(Path::new(r"C:x\..\y"));
        assert_eq!(
            normalized,
            PathBuf::from("C:y"),
            "a drive-relative input (no `Component::RootDir` after the \
             prefix) must stay drive-relative - got {normalized:?}, which \
             is rooted at C:\\ instead, a different filesystem location"
        );
    }
}
