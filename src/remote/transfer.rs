//! The remote transfer engine (DESIGN.md 5.21, task T199): F41.9's Copy job,
//! F41.10's Move job, F41.11's Delete job and F41.14's `upload_job`, built on
//! [`super::RemoteFs`]/[`super::RemoteWriter`] (T195). Egui-free, like the
//! rest of `remote/`.
//!
//! # Shape
//! [`EndpointRef`] is one side of a transfer item: either a local filesystem
//! path, or a path on an open remote session (`fs` + the F41.3 `shown` text +
//! the [`super::RemotePath`]). [`TransferDest`] mirrors [`crate::ops::Destination`]
//! for a transfer's target. [`copy_job`]/[`move_job`]/[`delete_job`]/
//! [`upload_job`] each build a [`crate::jobs::JobRun`], the same shape
//! `ops::copy`/`ops::mv`/`ops::delete` already use, so the rest of the app
//! (T200) submits them to the same [`crate::jobs::JobQueue`] unchanged.
//!
//! # Reuse of `ops::copy`
//! [`crate::ops::copy::ConflictPolicy`] (F3.8's Overwrite-all/Skip-all memory)
//! is reused as-is rather than duplicated - it only needs a `&Path` to ask
//! about, which [`shown_of`] supplies for either a local or a remote
//! destination.
//!
//! # The planner (F41.9's recursion, Q231's 64-level guard)
//! [`build_plan`]/[`walk`] flatten every source into a list of
//! [`PlanEntry`]s, exactly like `ops::scan::build_plan`, but with two
//! deliberate differences from it:
//!
//! - A symbolic link to a folder is *followed* here (F41.9), never skipped,
//!   on either side - so `depth` (levels below the top-level copied item) is
//!   tracked and capped at [`MAX_DEPTH`] to still guard against a symlink
//!   loop; a folder found deeper than that is reported as the per-item error
//!   `"<path>: too many nested folders (a symbolic link loop?)"` and that
//!   whole branch is skipped, never recursed into. [`super::RemoteFs::list`]
//!   already resolves a link row to its target's own kind, so a remote
//!   directory symlink is followed automatically by the recursion itself;
//!   `fs::metadata` (not `symlink_metadata`) does the same for the local
//!   side. On the local side, a much tighter loop (a link pointing at one of
//!   its own ancestors) is caught immediately, without waiting for
//!   [`MAX_DEPTH`], by tracking the canonicalized path of every local
//!   directory currently being walked (`local_ancestors` in [`walk`]) -
//!   there is no cheap equivalent of this on the remote side, so a remote
//!   loop relies on the depth cap and on `ctx.is_cancelled()` alone.
//! - Every [`PlanEntry`] records whether its own `src` is a link
//!   (`is_link`), never just whether its *target* is a file or a folder.
//!   This is load-bearing for [`remove_plan_source`] (F41.10's move
//!   cleanup): without it, a followed link's *contents* - which, once
//!   walked, carry plan entries whose paths resolve, through the link,
//!   outside the moved selection entirely - would be deleted file by file
//!   during source cleanup, destroying data the user never selected. A
//!   link entry is instead removed as the link itself (never recursed into
//!   for removal, mirroring F41.11's own lstat-based delete rule), and
//!   every entry nested under it is skipped outright.
//!
//! [`build_plan`]/[`walk`] also take the job's [`JobContext`] and check
//! `ctx.is_cancelled()` once per directory visited, so Cancel actually stops
//! planning itself (not just the copy that would otherwise follow it) -
//! without this, an unbounded or exponential link fan-out (independent of
//! [`MAX_DEPTH`], which only bounds *depth*, not the number of nodes) could
//! otherwise spin the job thread forever with no way to stop it.
//!
//! # Forking (Q226) and closing forked sessions
//! [`fork_sessions`] calls [`super::RemoteFs::fork`] exactly once for every
//! *distinct* remote session referenced by a job's sources and destination
//! (deduplicated by [`Arc::ptr_eq`] on the session handed to the job, before
//! forking) - never once per source item - and every operation the job goes
//! on to perform uses that forked, job-private handle instead of the
//! original. This is what keeps a large remote job from blocking the panels'
//! own use of the same session (FTPS opens a real second connection for this;
//! every other backend's `fork` just hands back `self`, so this is a cheap
//! no-op for them). Once the job is done (success, error or cancel),
//! [`close_forked_sessions`] closes every handle that `fork` actually
//! produced a *different* object for (by [`Arc::ptr_eq`] against the
//! original) - never the original, still-panel-shared session itself - so a
//! real second FTPS connection never lingers open until its last `Arc`
//! happens to drop.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use crate::jobs::{JobContext, JobOutcome, JobRun, Progress};
use crate::ops::allow_write;
use crate::ops::copy::ConflictPolicy;

use super::{RemoteError, RemoteFs, RemoteKind, RemotePath, RemoteWriter};

/// DESIGN's "Chunked copy" rule, reused here: a 1 MiB buffer, with
/// `ctx.is_cancelled()` checked between chunks (F41.9).
const CHUNK_SIZE: usize = 1024 * 1024;

/// Q231's symlink-loop guard: a folder found more than this many levels below
/// the top-level copied item is reported and skipped rather than recursed
/// into forever.
const MAX_DEPTH: u32 = 64;

// =====================================================================
// Core types (5.21 "Key interfaces")
// =====================================================================

/// One side of a transfer item: a path on the local filesystem, or a path on
/// an open remote session. `shown` (F41.3's display text for that exact
/// location) is carried alongside `fs`/`path` because [`RemoteFs`] itself has
/// no notion of a server's scheme/user/host/port to rebuild it from - the
/// caller (T200) already has it from the session's [`super::ServerKey`].
#[derive(Clone)]
pub enum EndpointRef {
    Local(PathBuf),
    Remote {
        fs: Arc<dyn RemoteFs>,
        shown: String,
        path: RemotePath,
    },
}

/// Where a transfer's sources land, mirroring [`crate::ops::Destination`]
/// (F41.9's "What the target is").
pub enum TransferDest {
    /// An existing folder: each source lands at `<dir>/<source's own name>`.
    IntoDir(EndpointRef),
    /// The literal target (copy-as, rename, or an overwrite conflict
    /// resolved by the caller - F3.8): meaningful only for a single source.
    As(EndpointRef),
}

impl TransferDest {
    fn endpoint(&self) -> &EndpointRef {
        match self {
            TransferDest::IntoDir(e) | TransferDest::As(e) => e,
        }
    }
}

/// F41.3's display text for `e`, used for every per-file error/progress entry
/// (`JobOutcome`/`Progress` only carry a `PathBuf`, by F3's existing
/// convention - a remote one is never a real filesystem path, just this
/// text).
fn shown_of(e: &EndpointRef) -> String {
    match e {
        EndpointRef::Local(p) => p.display().to_string(),
        EndpointRef::Remote { shown, .. } => shown.clone(),
    }
}

fn file_name_of(e: &EndpointRef) -> String {
    match e {
        EndpointRef::Local(p) => p
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        EndpointRef::Remote { path, .. } => path.file_name().unwrap_or("").to_string(),
    }
}

/// `child`'s own [`EndpointRef`], appending `name` onto `parent`'s path and
/// `shown` text (F41.3: the path always starts with `/`, with no trailing
/// slash except at the root - `shown`'s own trailing `/`, only possible at
/// the root, is trimmed first so the join never doubles it up).
fn child_of(parent: &EndpointRef, name: &str) -> EndpointRef {
    match parent {
        EndpointRef::Local(p) => EndpointRef::Local(p.join(name)),
        EndpointRef::Remote { fs, shown, path } => {
            let mut child_shown = shown.trim_end_matches('/').to_string();
            child_shown.push('/');
            child_shown.push_str(name);
            EndpointRef::Remote {
                fs: fs.clone(),
                shown: child_shown,
                path: path.child(name),
            }
        }
    }
}

/// True when `path` is `ancestor` or a path below it - the *same* remote
/// session (by [`Arc::ptr_eq`]) and a nested [`RemotePath`] for the remote
/// case, or a nested local path otherwise. Two endpoints of different kinds
/// (one local, one remote) are never "inside" each other.
fn same_or_inside(path: &EndpointRef, ancestor: &EndpointRef) -> bool {
    match (path, ancestor) {
        (EndpointRef::Local(p), EndpointRef::Local(a)) => p.starts_with(a),
        (
            EndpointRef::Remote {
                fs: f1, path: p, ..
            },
            EndpointRef::Remote {
                fs: f2, path: a, ..
            },
        ) => Arc::ptr_eq(f1, f2) && p.is_same_or_inside(a),
        _ => false,
    }
}

// =====================================================================
// Forking (Q226): fork once per distinct remote session in the job.
// =====================================================================

/// `(original session, its job-private forked handle)` pairs, in the order
/// each distinct session was first seen.
type ForkedSessions = Vec<(Arc<dyn RemoteFs>, Arc<dyn RemoteFs>)>;

/// Forks every distinct remote session [`EndpointRef::Remote`] in `refs`
/// references, at most once each (deduplicated by [`Arc::ptr_eq`] on the
/// session the job was handed, before forking) - never once per source item.
/// `Err` carries the shown text and reason of whichever endpoint's fork
/// failed first - after first closing every fork already made so far in this
/// same call (MINOR fix: a later failure must not leak the sessions earlier
/// ones in the same batch already opened; [`close_forked_sessions`]'s own
/// "never the original, still-shared session" rule applies here too).
fn fork_sessions<'a>(
    refs: impl Iterator<Item = &'a EndpointRef>,
) -> Result<ForkedSessions, (String, String)> {
    let mut forked: ForkedSessions = Vec::new();
    for e in refs {
        if let EndpointRef::Remote { fs, shown, .. } = e {
            if forked.iter().any(|(orig, _)| Arc::ptr_eq(orig, fs)) {
                continue;
            }
            match fs.clone().fork() {
                Ok(new_fs) => forked.push((fs.clone(), new_fs)),
                Err(err) => {
                    close_forked_sessions(&forked);
                    return Err((shown.clone(), err.reason()));
                }
            }
        }
    }
    Ok(forked)
}

/// Rebuilds `e` using its forked session (see [`fork_sessions`]), or returns
/// `e` unchanged for a local endpoint or a remote one whose session wasn't in
/// `forked` (never happens for a real caller - every endpoint in the job is
/// forked up front - but harmless either way).
fn remap(e: &EndpointRef, forked: &ForkedSessions) -> EndpointRef {
    match e {
        EndpointRef::Local(p) => EndpointRef::Local(p.clone()),
        EndpointRef::Remote { fs, shown, path } => {
            let new_fs = forked
                .iter()
                .find(|(orig, _)| Arc::ptr_eq(orig, fs))
                .map(|(_, new)| new.clone())
                .unwrap_or_else(|| fs.clone());
            EndpointRef::Remote {
                fs: new_fs,
                shown: shown.clone(),
                path: path.clone(),
            }
        }
    }
}

/// Forks every distinct remote session in `sources` and `dest`, then returns
/// them rebuilt onto their forked handles, plus the `(original, forked)`
/// pairs themselves so the caller can [`close_forked_sessions`] once the job
/// is done with them. On a fork failure, returns a ready [`JobOutcome`]
/// reporting it instead (the job cannot proceed without a working
/// connection).
fn fork_and_remap(
    sources: Vec<EndpointRef>,
    dest: TransferDest,
) -> Result<(Vec<EndpointRef>, TransferDest, ForkedSessions), JobOutcome> {
    let all = sources.iter().chain(std::iter::once(dest.endpoint()));
    let forked = fork_sessions(all).map_err(|(shown, reason)| JobOutcome {
        cancelled: false,
        errors: vec![(PathBuf::from(shown), reason)],
        completed: Vec::new(),
    })?;
    let new_sources: Vec<EndpointRef> = sources.iter().map(|s| remap(s, &forked)).collect();
    let new_dest = match &dest {
        TransferDest::IntoDir(e) => TransferDest::IntoDir(remap(e, &forked)),
        TransferDest::As(e) => TransferDest::As(remap(e, &forked)),
    };
    Ok((new_sources, new_dest, forked))
}

/// Closes every forked session [`fork_and_remap`] produced, except one whose
/// `fork()` simply handed back `self` (every backend but FTPS, Q226) - that
/// one is still the original, panel-shared session, and must never be
/// closed by a job.
fn close_forked_sessions(forked: &ForkedSessions) {
    for (orig, new) in forked {
        if !Arc::ptr_eq(orig, new) {
            new.close();
        }
    }
}

// =====================================================================
// The planner (F41.9's recursion, Q231's 64-level guard).
// =====================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlanKind {
    File,
    Dir,
}

struct PlanEntry {
    src: EndpointRef,
    dst: EndpointRef,
    kind: PlanKind,
    size: u64,
    modified: Option<SystemTime>,
    /// Whether `src` *itself* is a symbolic link/junction (never whether its
    /// followed target is one) - see this module's doc comment on
    /// [`remove_plan_source`]'s load-bearing use of this (the BLOCKER fix).
    is_link: bool,
}

#[derive(Default)]
struct Plan {
    entries: Vec<PlanEntry>,
    skipped: Vec<(EndpointRef, String)>,
    total_bytes: u64,
    total_files: u64,
    /// Set by [`walk`]/[`build_plan`] when `ctx.is_cancelled()` stopped
    /// planning before it finished - the plan is then incomplete and must
    /// never be executed (copied from or removed).
    cancelled: bool,
}

impl Plan {
    fn push_dir(&mut self, src: EndpointRef, dst: EndpointRef, is_link: bool) {
        self.entries.push(PlanEntry {
            src,
            dst,
            kind: PlanKind::Dir,
            size: 0,
            modified: None,
            is_link,
        });
    }

    fn push_file(
        &mut self,
        src: EndpointRef,
        dst: EndpointRef,
        size: u64,
        modified: Option<SystemTime>,
        is_link: bool,
    ) {
        self.entries.push(PlanEntry {
            src,
            dst,
            kind: PlanKind::File,
            size,
            modified,
            is_link,
        });
        self.total_files += 1;
        self.total_bytes += size;
    }

    fn skip(&mut self, src: EndpointRef, reason: String) {
        self.skipped.push((src, reason));
    }
}

enum NodeMeta {
    Dir,
    File {
        size: u64,
        modified: Option<SystemTime>,
    },
}

/// Metadata for `e`, *following* a symlink on either side (F41.9: "A symbolic
/// link to a folder is followed when copying" - unlike `ops::scan`'s local
/// behavior, which never follows one). `Ok(None)` means nothing exists there.
fn stat_node(e: &EndpointRef) -> Result<Option<NodeMeta>, String> {
    match e {
        EndpointRef::Local(p) => match fs::metadata(p) {
            Ok(m) if m.is_dir() => Ok(Some(NodeMeta::Dir)),
            Ok(m) => Ok(Some(NodeMeta::File {
                size: m.len(),
                modified: m.modified().ok(),
            })),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.to_string()),
        },
        EndpointRef::Remote { fs, path, .. } => match fs.stat(path) {
            Ok(Some(meta)) => Ok(Some(match meta.kind {
                RemoteKind::Dir => NodeMeta::Dir,
                RemoteKind::File => NodeMeta::File {
                    size: meta.size,
                    modified: meta.modified,
                },
            })),
            Ok(None) => Ok(None),
            Err(err) => Err(err.reason()),
        },
    }
}

/// Whether `e` itself (not what it points to) is a symbolic link/junction,
/// i.e. `lstat`'s own meaning. Used only for a top-level source in
/// [`build_plan`]; every other [`PlanEntry`]'s `is_link` comes straight from
/// [`list_children`], which already carries this for free. `Ok(false)` for a
/// missing path, since [`walk`]'s own [`stat_node`] call reports that as the
/// real `NotFound`/"the file does not exist" skip.
fn lstat_is_link(e: &EndpointRef) -> Result<bool, String> {
    match e {
        EndpointRef::Local(p) => match fs::symlink_metadata(p) {
            Ok(m) => Ok(m.file_type().is_symlink()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err.to_string()),
        },
        EndpointRef::Remote { fs, path, .. } => match fs.lstat(path) {
            Ok(Some(meta)) => Ok(meta.is_link),
            Ok(None) => Ok(false),
            Err(err) => Err(err.reason()),
        },
    }
}

enum ChildKind {
    Dir,
    File {
        size: u64,
        modified: Option<SystemTime>,
    },
    /// MINOR 4 fix: one entry's own metadata could not be read (e.g. a
    /// locked file, or a race where it disappeared mid-listing) - reported
    /// as its own skip instead of failing [`list_children`] outright and
    /// losing every sibling in the same folder.
    Unreadable(String),
}

struct Child {
    name: String,
    kind: ChildKind,
    is_link: bool,
}

/// `e`'s children, one level deep, with a followed-symlink's own target kind
/// already resolved (F41.9): [`RemoteFs::list`] already does this for the
/// remote side; `fs::symlink_metadata` followed by `fs::metadata` for a
/// symlink does the same here for the local side. A single entry whose own
/// metadata can't be read is reported as [`ChildKind::Unreadable`] rather
/// than aborting the whole listing (MINOR 4 fix) - only a failure to even
/// start reading the directory itself (`fs::read_dir`/the iterator's own
/// `Result`) still fails this function outright, since there is no single
/// entry to attribute that to.
fn list_children(e: &EndpointRef) -> Result<Vec<Child>, String> {
    match e {
        EndpointRef::Local(p) => {
            let read = fs::read_dir(p).map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for item in read {
                let item = item.map_err(|e| e.to_string())?;
                let name = item.file_name().to_string_lossy().into_owned();
                let link_meta = match fs::symlink_metadata(item.path()) {
                    Ok(m) => m,
                    Err(e) => {
                        out.push(Child {
                            name,
                            kind: ChildKind::Unreadable(e.to_string()),
                            is_link: false,
                        });
                        continue;
                    }
                };
                let is_link = link_meta.file_type().is_symlink();
                let kind = if is_link {
                    match fs::metadata(item.path()) {
                        Ok(target) if target.is_dir() => ChildKind::Dir,
                        Ok(target) => ChildKind::File {
                            size: target.len(),
                            modified: target.modified().ok(),
                        },
                        // A broken link: listed as a file of size 0 with the
                        // link's own date (matches `localdir::classify_link`'s
                        // identical rule), not an error.
                        Err(_) => ChildKind::File {
                            size: 0,
                            modified: link_meta.modified().ok(),
                        },
                    }
                } else if link_meta.is_dir() {
                    ChildKind::Dir
                } else {
                    ChildKind::File {
                        size: link_meta.len(),
                        modified: link_meta.modified().ok(),
                    }
                };
                out.push(Child {
                    name,
                    kind,
                    is_link,
                });
            }
            Ok(out)
        }
        EndpointRef::Remote { fs, path, .. } => {
            let listing = fs.list(path).map_err(|e| e.reason())?;
            Ok(listing
                .entries
                .into_iter()
                .map(|entry| {
                    let kind = match entry.meta.kind {
                        RemoteKind::Dir => ChildKind::Dir,
                        RemoteKind::File => ChildKind::File {
                            size: entry.meta.size,
                            modified: entry.meta.modified,
                        },
                    };
                    Child {
                        name: entry.name,
                        kind,
                        is_link: entry.meta.is_link,
                    }
                })
                .collect())
        }
    }
}

fn dest_for_source(dest: &TransferDest, src: &EndpointRef) -> EndpointRef {
    match dest {
        TransferDest::IntoDir(dir) => child_of(dir, &file_name_of(src)),
        TransferDest::As(target) => target.clone(),
    }
}

/// Q231's symlink-loop/error text, shared by [`MAX_DEPTH`] and the local
/// ancestor-cycle guard in [`walk`] - the latter is just a faster way to
/// reach the same conclusion for the common case of an actual cycle,
/// without waiting out [`MAX_DEPTH`] levels of recursion first.
const TOO_MANY_NESTED_FOLDERS: &str = "too many nested folders (a symbolic link loop?)";

fn build_plan(ctx: &JobContext, sources: &[EndpointRef], dest: &TransferDest) -> Plan {
    let mut plan = Plan::default();
    let mut local_ancestors: HashSet<PathBuf> = HashSet::new();
    for src in sources {
        if ctx.is_cancelled() {
            plan.cancelled = true;
            break;
        }
        let dst = dest_for_source(dest, src);
        let is_link = match lstat_is_link(src) {
            Ok(v) => v,
            Err(e) => {
                plan.skip(src.clone(), e);
                continue;
            }
        };
        walk(
            ctx,
            src.clone(),
            dst,
            0,
            is_link,
            &mut local_ancestors,
            &mut plan,
        );
        if plan.cancelled {
            break;
        }
    }
    plan
}

/// Classifies `src` (following a link, per this module's doc comment) and
/// adds it - and, for a folder, everything inside it - to `plan`.
///
/// - `depth` is how many levels below the top-level copied item `src` sits;
///   a folder found past [`MAX_DEPTH`] (Q231) is reported as skipped rather
///   than recursed into, closing a symlink loop that would otherwise never
///   terminate.
/// - `local_ancestors` holds the canonicalized path of every LOCAL
///   directory currently on the path from the top-level item down to `src`
///   (MAJOR 2 fix): before recursing into a local directory, its canonical
///   path is checked against this set - already present means `src` is its
///   own ancestor (a real cycle, reachable in far fewer than [`MAX_DEPTH`]
///   steps for e.g. a link pointing one level up), reported immediately with
///   the same [`TOO_MANY_NESTED_FOLDERS`] text instead of re-walking the
///   cycle up to 64 more times. The remote side has no cheap equivalent of
///   `canonicalize`, so it relies on [`MAX_DEPTH`] and `ctx.is_cancelled()`
///   alone.
/// - `ctx.is_cancelled()` is checked once per directory (on entry, and
///   again before listing its children) and once per child considered, so
///   Cancel actually stops planning itself - not just a copy that would
///   otherwise follow it - setting `plan.cancelled` rather than leaving an
///   unbounded or exponential link fan-out free to run forever.
fn walk(
    ctx: &JobContext,
    src: EndpointRef,
    dst: EndpointRef,
    depth: u32,
    is_link: bool,
    local_ancestors: &mut HashSet<PathBuf>,
    plan: &mut Plan,
) {
    if ctx.is_cancelled() {
        plan.cancelled = true;
        return;
    }
    if depth > MAX_DEPTH {
        plan.skip(src, TOO_MANY_NESTED_FOLDERS.to_string());
        return;
    }
    match stat_node(&src) {
        Ok(Some(NodeMeta::Dir)) => {
            if ctx.is_cancelled() {
                plan.cancelled = true;
                return;
            }

            let local_guard = if let EndpointRef::Local(p) = &src {
                let canonical = fs::canonicalize(p).unwrap_or_else(|_| p.clone());
                if !local_ancestors.insert(canonical.clone()) {
                    plan.skip(src, TOO_MANY_NESTED_FOLDERS.to_string());
                    return;
                }
                Some(canonical)
            } else {
                None
            };

            plan.push_dir(src.clone(), dst.clone(), is_link);
            match list_children(&src) {
                Ok(children) => {
                    for child in children {
                        if ctx.is_cancelled() {
                            plan.cancelled = true;
                            break;
                        }
                        let child_src = child_of(&src, &child.name);
                        match child.kind {
                            ChildKind::Dir => {
                                let child_dst = child_of(&dst, &child.name);
                                walk(
                                    ctx,
                                    child_src,
                                    child_dst,
                                    depth + 1,
                                    child.is_link,
                                    local_ancestors,
                                    plan,
                                );
                            }
                            ChildKind::File { size, modified } => {
                                let child_dst = child_of(&dst, &child.name);
                                plan.push_file(child_src, child_dst, size, modified, child.is_link);
                            }
                            ChildKind::Unreadable(reason) => plan.skip(child_src, reason),
                        }
                    }
                }
                Err(e) => plan.skip(src.clone(), e),
            }

            if let Some(canonical) = local_guard {
                local_ancestors.remove(&canonical);
            }
        }
        Ok(Some(NodeMeta::File { size, modified })) => {
            plan.push_file(src, dst, size, modified, is_link);
        }
        Ok(None) => plan.skip(src, "the file does not exist".to_string()),
        Err(e) => plan.skip(src, e),
    }
}

// =====================================================================
// Generic single-file transfer (either side local or remote).
// =====================================================================

enum DestWriter {
    Local(fs::File),
    Remote(Box<dyn RemoteWriter>),
}

impl Write for DestWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            DestWriter::Local(f) => f.write(buf),
            DestWriter::Remote(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            DestWriter::Local(f) => f.flush(),
            DestWriter::Remote(w) => w.flush(),
        }
    }
}

fn open_read(src: &EndpointRef) -> Result<Box<dyn Read + Send>, String> {
    match src {
        EndpointRef::Local(p) => fs::File::open(p)
            .map(|f| Box::new(f) as Box<dyn Read + Send>)
            .map_err(|e| e.to_string()),
        EndpointRef::Remote { fs, path, .. } => fs.open_read(path).map_err(|e| e.reason()),
    }
}

/// Clears a read-only local destination before overwriting it (Q5's "the
/// Overwrite choice clears read-only first", reused from `ops::copy`'s
/// identical rule) - meaningless, and never consulted, for a remote
/// destination (Q233: no read-only/permission carry-over).
///
/// Uses the shared `ops::allow_write` helper (T238, follow-up to T73), not a
/// direct `set_readonly(false)` - on Unix that would make `dst`
/// world-writable instead of merely clearing the read-only attribute, now
/// that this path is reachable off Windows too.
fn clear_readonly_if_present(dst: &Path) {
    if let Ok(existing) = fs::metadata(dst) {
        let mut perms = existing.permissions();
        if perms.readonly() {
            allow_write(&mut perms);
            let _ = fs::set_permissions(dst, perms);
        }
    }
}

fn create_dest(
    dst: &EndpointRef,
    size: u64,
    modified: Option<SystemTime>,
    overwrite: bool,
) -> Result<DestWriter, String> {
    match dst {
        EndpointRef::Local(p) => {
            if overwrite {
                clear_readonly_if_present(p);
                fs::File::create(p)
                    .map(DestWriter::Local)
                    .map_err(|e| e.to_string())
            } else {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(p)
                    .map(DestWriter::Local)
                    .map_err(|e| e.to_string())
            }
        }
        EndpointRef::Remote { fs, path, .. } => fs
            .create(path, size, modified)
            .map(DestWriter::Remote)
            .map_err(|e| e.reason()),
    }
}

/// Removes a partially written destination, best effort (F41.9: "a remote
/// partial file is removed best effort, and if that removal fails, it is
/// added to the error list" - this returns that failure instead of hiding
/// it). Already-gone is success, never an error.
fn remove_dest_best_effort(dst: &EndpointRef) -> Result<(), String> {
    match dst {
        EndpointRef::Local(p) => match fs::remove_file(p) {
            Ok(()) => Ok(()),
            Err(_) if !p.exists() => Ok(()),
            Err(e) => Err(e.to_string()),
        },
        EndpointRef::Remote { fs, path, .. } => match fs.remove_file(path) {
            Ok(()) => Ok(()),
            Err(RemoteError::NotFound) => Ok(()),
            Err(e) => Err(e.reason()),
        },
    }
}

fn cleanup_and_wrap_error(dst: &EndpointRef, original: String) -> String {
    match remove_dest_best_effort(dst) {
        Ok(()) => original,
        Err(cleanup_error) => {
            format!("{original}; additionally, could not remove the partial file left behind: {cleanup_error}")
        }
    }
}

/// What committing a finished write produced: fully fine, or - only for a
/// *local* destination's modified time - a non-fatal warning (the bytes are
/// still intact; only the mtime failed to carry over). MINOR 1 fix: a
/// *remote* commit failure (`RemoteWriter::finish`) is never represented
/// here - it means the server may not actually have the complete, correct
/// file (e.g. SCP/FTPS's own commit step failed), a real data-integrity
/// failure, not a merely cosmetic one - so [`finish_writer`] reports that as
/// a hard `Err` instead, handled by [`copy_file_generic`] exactly like a
/// chunk read/write failure (cleanup attempted, reported as a real per-file
/// error).
enum FinishOutcome {
    Ok,
    Warning(String),
}

/// Commits a finished write: sets the local destination's modified time
/// (F41.9's mtime preservation) - a failure there does not roll back the
/// already-copied bytes, only warns (see [`FinishOutcome`]) - or delegates to
/// [`RemoteWriter::finish`] (which already has `modified` from
/// [`create_dest`]'s own upfront hint, e.g. for SCP), whose failure is a real
/// error (MINOR 1 fix).
fn finish_writer(
    writer: DestWriter,
    modified: Option<SystemTime>,
) -> Result<FinishOutcome, String> {
    match writer {
        DestWriter::Local(file) => {
            if let Some(m) = modified {
                match file.set_modified(m) {
                    Ok(()) => Ok(FinishOutcome::Ok),
                    Err(e) => Ok(FinishOutcome::Warning(format!(
                        "copied, but could not preserve the modified time: {e}"
                    ))),
                }
            } else {
                Ok(FinishOutcome::Ok)
            }
        }
        DestWriter::Remote(w) => w
            .finish()
            .map(|()| FinishOutcome::Ok)
            .map_err(|e| e.reason()),
    }
}

enum FileCopyOutcome {
    Copied { bytes: u64, warning: Option<String> },
    Cancelled { left_partial_file: Option<String> },
}

/// Streams `src` to `dst` in [`CHUNK_SIZE`] chunks, checking
/// `ctx.is_cancelled()` between them (F41.9), on whatever combination of
/// local/remote `src`/`dst` happen to be. `overwrite` must be `true` only
/// once an F3.8 conflict at `dst` has already been resolved in the user's
/// favor (mirrors `ops::copy::copy_file_chunked`'s own rule for the local
/// side: `create_new` is used instead when `false`, so a destination that
/// appeared since the caller's own check fails rather than being silently
/// truncated).
fn copy_file_generic(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    modified: Option<SystemTime>,
    size: u64,
    overwrite: bool,
    on_progress: &mut dyn FnMut(u64),
) -> Result<FileCopyOutcome, String> {
    let mut reader = open_read(src)?;
    let mut writer = create_dest(dst, size, modified, overwrite)?;

    let mut buf = vec![0u8; CHUNK_SIZE];
    let mut copied: u64 = 0;
    loop {
        if ctx.is_cancelled() {
            drop(writer);
            let left_partial_file = remove_dest_best_effort(dst).err();
            return Ok(FileCopyOutcome::Cancelled { left_partial_file });
        }

        let read = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                drop(writer);
                return Err(cleanup_and_wrap_error(dst, e.to_string()));
            }
        };
        if let Err(e) = writer.write_all(&buf[..read]) {
            drop(writer);
            return Err(cleanup_and_wrap_error(dst, e.to_string()));
        }
        copied += read as u64;
        on_progress(copied);
    }

    match finish_writer(writer, modified) {
        Ok(FinishOutcome::Ok) => Ok(FileCopyOutcome::Copied {
            bytes: copied,
            warning: None,
        }),
        Ok(FinishOutcome::Warning(warning)) => Ok(FileCopyOutcome::Copied {
            bytes: copied,
            warning: Some(warning),
        }),
        // MINOR 1 fix: a remote commit failure is a real data-integrity
        // failure (the destination may be incomplete or corrupt), not a
        // cosmetic one - clean it up and report it exactly like a chunk
        // read/write failure, never as a "copied, but..." warning that
        // would leave it in `completed`.
        Err(e) => Err(cleanup_and_wrap_error(
            dst,
            format!("could not finish writing the file: {e}"),
        )),
    }
}

// =====================================================================
// Copy (F41.9).
// =====================================================================

enum FileOutcome {
    Copied { bytes: u64, warning: Option<String> },
    Skipped,
    Cancelled { left_partial_file: Option<String> },
}

fn ensure_dir(dst: &EndpointRef) -> Result<(), String> {
    match dst {
        EndpointRef::Local(p) => match fs::create_dir(p) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if p.is_dir() {
                    Ok(())
                } else {
                    Err(format!(
                        "\"{}\" already exists and is not a directory",
                        p.display()
                    ))
                }
            }
            Err(e) => Err(e.to_string()),
        },
        EndpointRef::Remote { fs, path, .. } => match fs.mkdir(path) {
            Ok(()) => Ok(()),
            Err(RemoteError::Exists) => match fs.stat(path) {
                Ok(Some(meta)) if meta.kind == RemoteKind::Dir => Ok(()),
                Ok(Some(_)) => Err(format!(
                    "\"{}\" already exists and is not a directory",
                    shown_of(dst)
                )),
                Ok(None) => Ok(()), // raced with something removing it; treat as merged
                Err(e) => Err(e.reason()),
            },
            Err(e) => Err(e.reason()),
        },
    }
}

/// F3.8 for one planned file: resolves a conflict at `dst` first (or applies
/// a remembered job-wide answer via `policy`), then streams the bytes.
fn copy_plan_file(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    size: u64,
    modified: Option<SystemTime>,
    policy: &mut ConflictPolicy,
    on_progress: &mut dyn FnMut(u64),
) -> Result<FileOutcome, String> {
    let existing = stat_node(dst)?;
    let mut overwrite = false;
    if let Some(meta) = existing {
        if matches!(meta, NodeMeta::Dir) {
            return Err(format!(
                "\"{}\" already exists and is not a file",
                shown_of(dst)
            ));
        }
        let shown = shown_of(dst);
        match policy.resolve(ctx, Path::new(&shown)) {
            None => {
                return Ok(FileOutcome::Cancelled {
                    left_partial_file: None,
                })
            }
            Some(false) => return Ok(FileOutcome::Skipped),
            Some(true) => overwrite = true,
        }
    }

    if ctx.is_cancelled() {
        return Ok(FileOutcome::Cancelled {
            left_partial_file: None,
        });
    }

    match copy_file_generic(ctx, src, dst, modified, size, overwrite, on_progress) {
        Ok(FileCopyOutcome::Copied { bytes, warning }) => {
            Ok(FileOutcome::Copied { bytes, warning })
        }
        Ok(FileCopyOutcome::Cancelled { left_partial_file }) => {
            Ok(FileOutcome::Cancelled { left_partial_file })
        }
        Err(e) => Err(e),
    }
}

fn owning_source_index(sources: &[EndpointRef], item: &EndpointRef) -> Option<usize> {
    sources.iter().position(|s| same_or_inside(item, s))
}

/// The F3.6 progress denominators/starting point [`execute_plan`] reports
/// against, mirroring `ops::copy::ProgressBase` (MAJOR 3 fix): [`copy_job`]
/// always starts a fresh plan at `0`/`plan.total_*` (unchanged behavior for
/// Copy, which only ever runs one `Plan` per job), but [`move_via_copy`]
/// passes a job-wide running total/offset instead, so a multi-item move's
/// progress accumulates across every cross-server item it falls back to
/// copying, rather than resetting to `0`/this-item-only totals for each one.
#[derive(Clone, Copy, Default)]
struct ProgressBase {
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
}

/// Runs `plan` to completion (or until cancelled), mirroring
/// `ops::copy::execute_plan`'s bookkeeping (per-source completion tracking,
/// job-wide `ConflictPolicy`, F3.6 progress totals) over [`EndpointRef`]s
/// instead of plain [`PathBuf`]s. `plan` must never have `plan.cancelled`
/// set (the caller must check that first and skip calling this at all).
fn execute_plan(
    ctx: &JobContext,
    sources: &[EndpointRef],
    plan: &Plan,
    policy: &mut ConflictPolicy,
    progress_base: ProgressBase,
) -> JobOutcome {
    let mut errors: Vec<(PathBuf, String)> = plan
        .skipped
        .iter()
        .map(|(src, msg)| (PathBuf::from(shown_of(src)), msg.clone()))
        .collect();
    let mut incomplete_sources: HashSet<usize> = HashSet::new();
    for (src, _) in &plan.skipped {
        if let Some(idx) = owning_source_index(sources, src) {
            incomplete_sources.insert(idx);
        }
    }

    let mut completed: Vec<PathBuf> = Vec::new();
    let mut cancelled = false;

    let files_total = progress_base.files_total;
    let bytes_total = progress_base.bytes_total;
    let mut files_done: u64 = progress_base.files_done;
    let mut bytes_done: u64 = progress_base.bytes_done;

    let mut failed_dirs: Vec<EndpointRef> = Vec::new();
    let mut current_owner: Option<usize> = None;

    for entry in &plan.entries {
        let owner = owning_source_index(sources, &entry.src);
        if owner != current_owner {
            if let Some(idx) = current_owner {
                if !incomplete_sources.contains(&idx) {
                    completed.push(PathBuf::from(shown_of(&sources[idx])));
                }
            }
            current_owner = owner;
        }

        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }

        if failed_dirs.iter().any(|d| same_or_inside(&entry.dst, d)) {
            if let Some(idx) = owner {
                incomplete_sources.insert(idx);
            }
            if entry.kind == PlanKind::File {
                files_done += 1;
                bytes_done += entry.size;
            }
            continue;
        }

        match entry.kind {
            PlanKind::Dir => {
                if let Err(e) = ensure_dir(&entry.dst) {
                    errors.push((PathBuf::from(shown_of(&entry.src)), e));
                    failed_dirs.push(entry.dst.clone());
                    if let Some(idx) = owner {
                        incomplete_sources.insert(idx);
                    }
                }
            }
            PlanKind::File => {
                let src_shown = shown_of(&entry.src);
                let mut on_progress = |file_bytes_so_far: u64| {
                    ctx.progress(Progress {
                        current: PathBuf::from(src_shown.clone()),
                        files_done,
                        files_total,
                        bytes_done: bytes_done + file_bytes_so_far,
                        bytes_total,
                    });
                };

                let result = copy_plan_file(
                    ctx,
                    &entry.src,
                    &entry.dst,
                    entry.size,
                    entry.modified,
                    policy,
                    &mut on_progress,
                );
                match result {
                    Ok(FileOutcome::Copied { bytes, warning }) => {
                        files_done += 1;
                        bytes_done += bytes;
                        if let Some(message) = warning {
                            errors.push((PathBuf::from(src_shown.clone()), message));
                            if let Some(idx) = owner {
                                incomplete_sources.insert(idx);
                            }
                        }
                    }
                    Ok(FileOutcome::Skipped) => {
                        files_done += 1;
                        bytes_done += entry.size;
                        if let Some(idx) = owner {
                            incomplete_sources.insert(idx);
                        }
                    }
                    Ok(FileOutcome::Cancelled { left_partial_file }) => {
                        cancelled = true;
                        if let Some(reason) = left_partial_file {
                            errors.push((
                                PathBuf::from(src_shown.clone()),
                                format!(
                                    "cancelled, but could not remove the partial file left at \"{}\": {reason}",
                                    shown_of(&entry.dst)
                                ),
                            ));
                            if let Some(idx) = owner {
                                incomplete_sources.insert(idx);
                            }
                        }
                    }
                    Err(message) => {
                        files_done += 1;
                        errors.push((PathBuf::from(src_shown.clone()), message));
                        if let Some(idx) = owner {
                            incomplete_sources.insert(idx);
                        }
                    }
                }

                if !cancelled {
                    ctx.progress(Progress {
                        current: PathBuf::from(src_shown),
                        files_done,
                        files_total,
                        bytes_done,
                        bytes_total,
                    });
                }
            }
        }

        if cancelled {
            break;
        }
    }

    if !cancelled {
        if let Some(idx) = current_owner {
            if !incomplete_sources.contains(&idx) {
                completed.push(PathBuf::from(shown_of(&sources[idx])));
            }
        }
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

/// F41.9: builds the [`JobRun`] for Copy (F5) to, from, or between remote
/// servers (and local/share endpoints). Forks every distinct remote session
/// referenced exactly once (Q226) before planning or copying anything, and
/// closes every forked (non-shared) session again once the job is done,
/// whatever the outcome (MINOR 2 fix).
pub fn copy_job(sources: Vec<EndpointRef>, dest: TransferDest) -> JobRun {
    Box::new(move |ctx| match fork_and_remap(sources, dest) {
        Ok((sources, dest, forked)) => {
            let plan = build_plan(ctx, &sources, &dest);
            let outcome = if plan.cancelled {
                // MAJOR 2 fix: cancelled during planning itself - nothing
                // was copied or removed, so there is nothing to execute.
                JobOutcome {
                    cancelled: true,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            } else {
                let base = ProgressBase {
                    files_done: 0,
                    files_total: plan.total_files,
                    bytes_done: 0,
                    bytes_total: plan.total_bytes,
                };
                let mut policy = ConflictPolicy::Ask;
                execute_plan(ctx, &sources, &plan, &mut policy, base)
            };
            close_forked_sessions(&forked);
            outcome
        }
        Err(outcome) => outcome,
    })
}

// =====================================================================
// Move (F41.10).
// =====================================================================

enum ItemOutcome {
    Completed,
    NotCompleted(Vec<(PathBuf, String)>),
    Cancelled(Vec<(PathBuf, String)>),
}

/// "The same server" (F41.10): the same open remote session, by identity -
/// never true when either side is local, or when the two remote sides come
/// from different sessions.
fn same_server(a: &EndpointRef, b: &EndpointRef) -> bool {
    matches!(
        (a, b),
        (EndpointRef::Remote { fs: f1, .. }, EndpointRef::Remote { fs: f2, .. })
            if Arc::ptr_eq(f1, f2)
    )
}

fn resolve_rename_conflict(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    fs: &Arc<dyn RemoteFs>,
    policy: &mut ConflictPolicy,
) -> ItemOutcome {
    let EndpointRef::Remote { path: to, .. } = dst else {
        unreachable!("resolve_rename_conflict is only called for two Remote endpoints");
    };
    let EndpointRef::Remote { path: from, .. } = src else {
        unreachable!("resolve_rename_conflict is only called for two Remote endpoints");
    };
    let shown = shown_of(dst);
    match policy.resolve(ctx, Path::new(&shown)) {
        None => ItemOutcome::Cancelled(Vec::new()),
        Some(false) => ItemOutcome::NotCompleted(Vec::new()),
        Some(true) => {
            let removed = match fs.lstat(to) {
                Ok(Some(meta)) if meta.is_link || meta.kind == RemoteKind::File => {
                    fs.remove_file(to)
                }
                Ok(Some(_)) => fs.remove_tree(to),
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            };
            match removed {
                Ok(()) => match fs.rename(from, to) {
                    Ok(()) => ItemOutcome::Completed,
                    Err(e) => {
                        ItemOutcome::NotCompleted(vec![(PathBuf::from(shown_of(src)), e.reason())])
                    }
                },
                Err(e) => {
                    ItemOutcome::NotCompleted(vec![(PathBuf::from(shown_of(src)), e.reason())])
                }
            }
        }
    }
}

/// Job-wide files/bytes progress across every top-level source in one move
/// job (F3.6, MAJOR 3 fix - mirroring `ops::mv::JobProgress`/
/// `ops::copy::ProgressBase`'s own split): grows its running totals lazily,
/// only when a chunk of work's size becomes known "for free" (a renamed
/// item's own size, or a fallback copy's [`Plan`] totals), rather than via an
/// eager, full recursive pre-scan of every source up front - which would
/// cost a same-server rename's "no bytes moved, no recursive scan needed"
/// its whole point.
#[derive(Debug, Default)]
struct JobProgress {
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
}

impl JobProgress {
    fn new() -> Self {
        Self::default()
    }

    /// Registers `files`/`bytes` of work about to start, returning the
    /// [`ProgressBase`] snapshot to report progress against while that work
    /// is running: `done` stays where it was, `total` grows to include the
    /// new work.
    fn begin(&mut self, files: u64, bytes: u64) -> ProgressBase {
        self.files_total += files;
        self.bytes_total += bytes;
        ProgressBase {
            files_done: self.files_done,
            files_total: self.files_total,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
        }
    }

    /// Marks `files`/`bytes` - previously registered via [`Self::begin`] -
    /// as done.
    fn advance(&mut self, files: u64, bytes: u64) {
        self.files_done += files;
        self.bytes_done += bytes;
    }

    /// `begin` immediately followed by `advance`, for work that completes
    /// atomically with no observable in-between state (a rename).
    fn complete_immediately(&mut self, files: u64, bytes: u64) {
        self.begin(files, bytes);
        self.advance(files, bytes);
    }
}

/// The size to credit a successfully renamed item with in [`JobProgress`]
/// (MAJOR 3's "count renamed items in files_done"): a plain file's own size
/// when cheaply known, `0` for a folder (a same-server directory rename
/// never needs a recursive scan of its own to happen at all, matching
/// `ops::mv`'s identical choice not to pay for one just for this).
fn renamed_item_size(src: &EndpointRef) -> u64 {
    match stat_node(src) {
        Ok(Some(NodeMeta::File { size, .. })) => size,
        _ => 0,
    }
}

/// F41.10's same-server move: a plain `rename`, with F3.8's conflict prompt
/// (reused via [`ConflictPolicy`]) when the target already exists. Counts
/// toward the job's progress ([`JobProgress::complete_immediately`]) only
/// once actually renamed (MAJOR 3 fix).
fn move_via_rename(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
) -> ItemOutcome {
    let EndpointRef::Remote { fs, path: from, .. } = src else {
        unreachable!("move_via_rename is only called when same_server(src, dst) holds");
    };
    let EndpointRef::Remote { path: to, .. } = dst else {
        unreachable!("move_via_rename is only called when same_server(src, dst) holds");
    };
    let size = renamed_item_size(src);
    match fs.rename(from, to) {
        Ok(()) => {
            progress.complete_immediately(1, size);
            ItemOutcome::Completed
        }
        Err(RemoteError::Exists) => {
            let outcome = resolve_rename_conflict(ctx, src, dst, fs, policy);
            if matches!(outcome, ItemOutcome::Completed) {
                progress.complete_immediately(1, size);
            }
            outcome
        }
        Err(e) => ItemOutcome::NotCompleted(vec![(PathBuf::from(shown_of(src)), e.reason())]),
    }
}

fn remove_file_generic(e: &EndpointRef) -> Result<(), String> {
    match e {
        EndpointRef::Local(p) => fs::remove_file(p).map_err(|e| e.to_string()),
        EndpointRef::Remote { fs, path, .. } => fs.remove_file(path).map_err(|e| e.reason()),
    }
}

fn remove_dir_generic(e: &EndpointRef) -> Result<(), String> {
    match e {
        EndpointRef::Local(p) => fs::remove_dir(p).map_err(|e| e.to_string()),
        EndpointRef::Remote { fs, path, .. } => fs.remove_dir(path).map_err(|e| e.reason()),
    }
}

/// Removes a followed symlink/junction as the link itself (BLOCKER fix,
/// mirroring F41.11's own lstat-based delete rule): on Windows, a directory
/// junction/symlink must be removed with the non-recursive `remove_dir`
/// (it targets the reparse point itself, never descends into whatever it
/// points at); on Unix, a symlink - even one pointing at a directory - is
/// always removed with `remove_file` instead, since `remove_dir` fails
/// against the link itself there with `ENOTDIR` (MINOR fix: the Windows-only
/// rule does not hold on Unix, where it would leave the link behind,
/// erroring, rather than removing it). A file symlink uses `remove_file` on
/// either platform, same as an ordinary file. `kind` is the owning
/// [`PlanEntry`]'s own `kind` - the link's FOLLOWED target's kind - which is
/// exactly what decides which local removal call applies. The remote side's
/// `RemoteFs::remove_file` already documents removing a link "whatever its
/// target's own kind", so it is used unconditionally there.
fn remove_link_generic(e: &EndpointRef, kind: PlanKind) -> Result<(), String> {
    match e {
        EndpointRef::Local(p) => {
            if kind == PlanKind::Dir {
                remove_dir_link(p)
            } else {
                fs::remove_file(p).map_err(|e| e.to_string())
            }
        }
        EndpointRef::Remote { fs, path, .. } => fs.remove_file(path).map_err(|e| e.reason()),
    }
}

/// Removes a local directory-kind link - a Windows junction/directory
/// symlink (the non-recursive `remove_dir`, the only call that removes the
/// reparse point itself rather than failing against it) or a Unix symlink
/// pointing at a directory (`remove_file`, since `remove_dir` there fails
/// with `ENOTDIR` against the link itself, never reaching its target).
#[cfg(windows)]
fn remove_dir_link(p: &Path) -> Result<(), String> {
    fs::remove_dir(p).map_err(|e| e.to_string())
}

#[cfg(not(windows))]
fn remove_dir_link(p: &Path) -> Result<(), String> {
    fs::remove_file(p).map_err(|e| e.to_string())
}

/// Whether `e` still physically exists, by `lstat`'s own meaning (BLOCKER
/// fix: `symlink_metadata`/`RemoteFs::lstat`, never a followed `exists`/
/// `stat`) - a dangling link whose target is missing but which is itself
/// still present must never be mistaken for "already gone" just because its
/// target can't be reached.
fn exists_generic(e: &EndpointRef) -> bool {
    match e {
        EndpointRef::Local(p) => fs::symlink_metadata(p).is_ok(),
        EndpointRef::Remote { fs, path, .. } => matches!(fs.lstat(path), Ok(Some(_))),
    }
}

/// True when `item` is strictly nested below `ancestor` - like
/// [`same_or_inside`], but excludes equality: never true when `item` *is*
/// `ancestor`.
fn strictly_inside(item: &EndpointRef, ancestor: &EndpointRef) -> bool {
    match (item, ancestor) {
        (EndpointRef::Local(p), EndpointRef::Local(a)) => p != a && p.starts_with(a),
        (
            EndpointRef::Remote {
                fs: f1, path: p, ..
            },
            EndpointRef::Remote {
                fs: f2, path: a, ..
            },
        ) => Arc::ptr_eq(f1, f2) && p != a && p.is_same_or_inside(a),
        _ => false,
    }
}

/// F41.10's "the source is only removed once its whole copy succeeded": `plan`
/// is iterated in reverse (every directory appears before its own
/// descendants, since [`walk`] always pushes a directory before recursing),
/// so a non-recursive `remove_dir` only ever sees an already-emptied
/// directory, never silently deleting anything the plan itself didn't
/// account for. Already-gone is treated as success.
///
/// BLOCKER fix: a followed symlink/junction (`entry.is_link`) is removed as
/// the link itself ([`remove_link_generic`]), never recursed into for
/// removal purposes - and every entry the plan recorded *underneath* a link
/// (its contents, which the plan had to walk to copy them, per F41.9's
/// "follow when copying") is skipped entirely here, never touched. Without
/// this, a link `S/link -> /elsewhere` would have its *target's* own files
/// deleted one by one during source cleanup - real, permanent, out-of-
/// selection data loss - since those entries' paths resolve, through the
/// link, to `/elsewhere`, not to anything the user actually selected to
/// move.
fn remove_plan_source(plan: &Plan) -> Vec<(PathBuf, String)> {
    let mut errors = Vec::new();
    let links: Vec<&EndpointRef> = plan
        .entries
        .iter()
        .filter(|e| e.is_link)
        .map(|e| &e.src)
        .collect();
    for entry in plan.entries.iter().rev() {
        if links
            .iter()
            .any(|link_src| strictly_inside(&entry.src, link_src))
        {
            continue;
        }
        let result = if entry.is_link {
            remove_link_generic(&entry.src, entry.kind)
        } else {
            match entry.kind {
                PlanKind::File => remove_file_generic(&entry.src),
                PlanKind::Dir => remove_dir_generic(&entry.src),
            }
        };
        if let Err(e) = result {
            if !exists_generic(&entry.src) {
                continue;
            }
            errors.push((
                PathBuf::from(shown_of(&entry.src)),
                format!(
                    "moved to the destination, but could not remove this item from the source \
                     during move cleanup: {e}"
                ),
            ));
        }
    }
    errors
}

/// F41.10's cross-server (or local-involved) move: copies the item (F41.9's
/// own mechanics, via [`build_plan`]/[`execute_plan`]), then removes it from
/// the source - but only once [`execute_plan`] reports the whole item fully
/// completed. `progress` is the whole job's running total (MAJOR 3 fix): a
/// multi-item move's F3.6 progress accumulates across every item that falls
/// back to this path, rather than resetting to `0`/this-item-only totals for
/// each one.
fn move_via_copy(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
) -> ItemOutcome {
    let sources = [src.clone()];
    let dest = TransferDest::As(dst.clone());
    let plan = build_plan(ctx, &sources, &dest);
    if plan.cancelled {
        // MAJOR 2 fix: cancelled during planning - nothing was copied or
        // removed for this item.
        return ItemOutcome::Cancelled(Vec::new());
    }

    let base = progress.begin(plan.total_files, plan.total_bytes);
    let sub = execute_plan(ctx, &sources, &plan, policy, base);

    if sub.cancelled {
        return ItemOutcome::Cancelled(sub.errors);
    }
    progress.advance(plan.total_files, plan.total_bytes);

    if !sub.completed.contains(&PathBuf::from(shown_of(src))) {
        return ItemOutcome::NotCompleted(sub.errors);
    }

    let removal_errors = remove_plan_source(&plan);
    if removal_errors.is_empty() {
        ItemOutcome::Completed
    } else {
        let mut errors = sub.errors;
        errors.extend(removal_errors);
        ItemOutcome::NotCompleted(errors)
    }
}

fn move_one_item(
    ctx: &JobContext,
    src: &EndpointRef,
    dst: &EndpointRef,
    policy: &mut ConflictPolicy,
    progress: &mut JobProgress,
) -> ItemOutcome {
    if same_server(src, dst) {
        move_via_rename(ctx, src, dst, policy, progress)
    } else {
        move_via_copy(ctx, src, dst, policy, progress)
    }
}

fn execute_move(ctx: &JobContext, sources: &[EndpointRef], dest: &TransferDest) -> JobOutcome {
    let mut errors = Vec::new();
    let mut completed = Vec::new();
    let mut cancelled = false;
    let mut policy = ConflictPolicy::Ask;
    let mut progress = JobProgress::new();

    for src in sources {
        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }
        let dst = dest_for_source(dest, src);
        match move_one_item(ctx, src, &dst, &mut policy, &mut progress) {
            ItemOutcome::Completed => completed.push(PathBuf::from(shown_of(src))),
            ItemOutcome::NotCompleted(item_errors) => errors.extend(item_errors),
            ItemOutcome::Cancelled(item_errors) => {
                errors.extend(item_errors);
                cancelled = true;
            }
        }
        if cancelled {
            break;
        }
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

/// F41.10: builds the [`JobRun`] for Move (F6). Closes every forked
/// (non-shared) session once the job is done, whatever the outcome (MINOR 2
/// fix).
pub fn move_job(sources: Vec<EndpointRef>, dest: TransferDest) -> JobRun {
    Box::new(move |ctx| match fork_and_remap(sources, dest) {
        Ok((sources, dest, forked)) => {
            let outcome = execute_move(ctx, &sources, &dest);
            close_forked_sessions(&forked);
            outcome
        }
        Err(outcome) => outcome,
    })
}

// =====================================================================
// Delete (F41.11).
// =====================================================================

fn delete_one(fs: &Arc<dyn RemoteFs>, path: &RemotePath) -> Result<(), String> {
    let meta = fs.lstat(path).map_err(|e| e.reason())?;
    let Some(meta) = meta else {
        return Ok(()); // already gone
    };
    if meta.is_link || meta.kind == RemoteKind::File {
        fs.remove_file(path).map_err(|e| e.reason())
    } else {
        fs.remove_tree(path).map_err(|e| e.reason())
    }
}

fn execute_delete(
    ctx: &JobContext,
    fs: &Arc<dyn RemoteFs>,
    items: &[(RemotePath, String)],
) -> JobOutcome {
    let mut errors = Vec::new();
    let mut completed = Vec::new();
    let mut cancelled = false;
    let total = items.len() as u64;

    for (index, (path, shown)) in items.iter().enumerate() {
        if ctx.is_cancelled() {
            cancelled = true;
            break;
        }
        let done = index as u64;
        ctx.progress(Progress {
            current: PathBuf::from(shown.clone()),
            files_done: done,
            files_total: total,
            bytes_done: done,
            bytes_total: total,
        });
        match delete_one(fs, path) {
            Ok(()) => completed.push(PathBuf::from(shown.clone())),
            Err(e) => errors.push((PathBuf::from(shown.clone()), e)),
        }
    }

    JobOutcome {
        cancelled,
        errors,
        completed,
    }
}

/// F41.11: builds the [`JobRun`] for Delete (F8, Delete). `fs.lstat` decides
/// each item's own handling - a link (whatever its target's kind) and a
/// plain file both get `remove_file`; a real folder gets
/// [`RemoteFs::remove_tree`], whose default implementation never follows a
/// link either (so a folder link nested anywhere inside the deleted tree is
/// removed as a link, its target untouched). Closes the forked (non-shared)
/// session once the job is done, whatever the outcome (MINOR 2 fix).
pub fn delete_job(fs: Arc<dyn RemoteFs>, items: Vec<(RemotePath, String)>) -> JobRun {
    Box::new(move |ctx| match fs.clone().fork() {
        Ok(forked) => {
            let outcome = execute_delete(ctx, &forked, &items);
            if !Arc::ptr_eq(&fs, &forked) {
                forked.close();
            }
            outcome
        }
        Err(e) => JobOutcome {
            cancelled: false,
            errors: items
                .iter()
                .map(|(_, shown)| (PathBuf::from(shown.clone()), e.reason()))
                .collect(),
            completed: Vec::new(),
        },
    })
}

// =====================================================================
// Upload (F41.14).
// =====================================================================

/// F41.14: builds the [`JobRun`] that uploads `local` to `path` on `fs`,
/// overwriting the remote file without a conflict prompt (Q228) - the edit
/// watch's own save, never a user-facing Copy dialog. The remote file's
/// modified time becomes `local`'s. Closes the forked (non-shared) session
/// once the upload is done, whatever the outcome (MINOR 2 fix).
pub fn upload_job(
    local: PathBuf,
    fs: Arc<dyn RemoteFs>,
    path: RemotePath,
    shown: String,
) -> JobRun {
    Box::new(move |ctx| {
        let forked = match fs.clone().fork() {
            Ok(f) => f,
            Err(e) => {
                return JobOutcome {
                    cancelled: false,
                    errors: vec![(PathBuf::from(shown.clone()), e.reason())],
                    completed: Vec::new(),
                }
            }
        };
        let outcome = upload_one(ctx, &local, &forked, path, &shown);
        if !Arc::ptr_eq(&fs, &forked) {
            forked.close();
        }
        outcome
    })
}

/// The real work behind [`upload_job`], split out so the forked session can
/// be closed on every return path (see [`upload_job`]'s own doc comment)
/// without duplicating that cleanup at each one.
fn upload_one(
    ctx: &JobContext,
    local: &Path,
    fs: &Arc<dyn RemoteFs>,
    path: RemotePath,
    shown: &str,
) -> JobOutcome {
    let meta = match fs::metadata(local) {
        Ok(m) => m,
        Err(e) => {
            return JobOutcome {
                cancelled: false,
                errors: vec![(PathBuf::from(shown.to_string()), e.to_string())],
                completed: Vec::new(),
            }
        }
    };
    let size = meta.len();
    let modified = meta.modified().ok();
    let src = EndpointRef::Local(local.to_path_buf());
    let dst = EndpointRef::Remote {
        fs: fs.clone(),
        shown: shown.to_string(),
        path,
    };

    let shown_for_progress = shown.to_string();
    let mut on_progress = |bytes_so_far: u64| {
        ctx.progress(Progress {
            current: PathBuf::from(shown_for_progress.clone()),
            files_done: 0,
            files_total: 1,
            bytes_done: bytes_so_far,
            bytes_total: size,
        });
    };

    match copy_file_generic(ctx, &src, &dst, modified, size, true, &mut on_progress) {
        Ok(FileCopyOutcome::Copied { bytes, warning }) => {
            ctx.progress(Progress {
                current: PathBuf::from(shown.to_string()),
                files_done: 1,
                files_total: 1,
                bytes_done: bytes,
                bytes_total: size,
            });
            let errors = warning
                .into_iter()
                .map(|w| (PathBuf::from(shown.to_string()), w))
                .collect();
            JobOutcome {
                cancelled: false,
                errors,
                completed: vec![PathBuf::from(shown.to_string())],
            }
        }
        Ok(FileCopyOutcome::Cancelled { left_partial_file }) => {
            let errors = left_partial_file
                .into_iter()
                .map(|reason| {
                    (
                        PathBuf::from(shown.to_string()),
                        format!(
                            "cancelled, but could not remove the partial file left at \"{shown}\": {reason}"
                        ),
                    )
                })
                .collect();
            JobOutcome {
                cancelled: true,
                errors,
                completed: Vec::new(),
            }
        }
        Err(message) => JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from(shown.to_string()), message)],
            completed: Vec::new(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jobs::{ConflictChoice, JobEvent, JobQueue};
    use crate::remote::localdir::{Call, LocalDirFs};
    use crate::remote::{RemoteListing, RemoteMeta};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::sync::Mutex;
    use std::thread;
    use std::time::{Duration, Instant};

    fn wait_for<F: Fn(&JobEvent) -> bool>(
        queue: &JobQueue,
        pred: F,
        timeout: Duration,
    ) -> Vec<JobEvent> {
        let start = Instant::now();
        let mut all = Vec::new();
        loop {
            all.extend(queue.poll());
            if all.iter().any(&pred) {
                return all;
            }
            if start.elapsed() > timeout {
                panic!("timed out waiting for a matching JobEvent, got {all:?}");
            }
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_finished(queue: &JobQueue, id: crate::jobs::JobId, timeout: Duration) -> JobOutcome {
        let events = wait_for(
            queue,
            |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
            timeout,
        );
        events
            .into_iter()
            .find_map(|e| match e {
                JobEvent::Finished(fid, outcome) if fid == id => Some(outcome),
                _ => None,
            })
            .expect("wait_for guarantees a matching Finished event is present")
    }

    fn noop_repaint() -> Box<dyn Fn() + Send> {
        Box::new(|| {})
    }

    fn remote(fs: &Arc<LocalDirFs>, shown: &str, path: &str) -> EndpointRef {
        let fs: Arc<dyn RemoteFs> = fs.clone();
        EndpointRef::Remote {
            fs,
            shown: shown.to_string(),
            path: path_of(path),
        }
    }

    fn path_of(s: &str) -> RemotePath {
        let mut p = RemotePath::root();
        for part in s.split('/').filter(|p| !p.is_empty()) {
            p = p.child(part);
        }
        p
    }

    fn write(path: &Path, contents: &[u8]) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create_dir_all");
        }
        fs::write(path, contents).expect("write file");
    }

    fn set_mtime(path: &Path, mtime: SystemTime) {
        let file = fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open for mtime");
        file.set_modified(mtime).expect("set_modified");
    }

    fn an_hour_ago() -> SystemTime {
        SystemTime::now() - Duration::from_secs(3600)
    }

    // ---- every direction copies byte-identical files with their times ----

    #[test]
    fn copy_local_to_remote_preserves_bytes_and_mtime() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("a.txt");
        write(&src, b"hello upload");
        let mtime = an_hour_ago();
        set_mtime(&src, mtime);

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(src.clone())],
            TransferDest::IntoDir(dest),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert!(!outcome.cancelled);

        let dst_path = remote_root.path().join("a.txt");
        assert_eq!(fs::read(&dst_path).expect("read dst"), b"hello upload");
        let dst_mtime = fs::metadata(&dst_path)
            .expect("metadata")
            .modified()
            .expect("modified");
        assert_eq!(
            dst_mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
        );
    }

    #[test]
    fn copy_remote_to_local_preserves_bytes_and_mtime() {
        let remote_root = tempfile::tempdir().expect("tempdir");
        let local_dir = tempfile::tempdir().expect("tempdir");
        let src_path = remote_root.path().join("a.txt");
        write(&src_path, b"hello download");
        let mtime = an_hour_ago();
        set_mtime(&src_path, mtime);

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let src = remote(&fs, "sftp://bob@srv/a.txt", "/a.txt");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![src],
            TransferDest::IntoDir(EndpointRef::Local(local_dir.path().to_path_buf())),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        let dst_path = local_dir.path().join("a.txt");
        assert_eq!(fs::read(&dst_path).expect("read dst"), b"hello download");
        let dst_mtime = fs::metadata(&dst_path)
            .expect("metadata")
            .modified()
            .expect("modified");
        assert_eq!(
            dst_mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
        );
    }

    #[test]
    fn copy_remote_to_same_server_preserves_bytes_and_mtime() {
        let root = tempfile::tempdir().expect("tempdir");
        let src_path = root.path().join("a.txt");
        write(&src_path, b"same server");
        let mtime = an_hour_ago();
        set_mtime(&src_path, mtime);
        fs::create_dir(root.path().join("dest")).expect("mkdir dest");

        let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let src = remote(&fs, "sftp://bob@srv/a.txt", "/a.txt");
        let dest = remote(&fs, "sftp://bob@srv/dest", "/dest");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        let dst_path = root.path().join("dest").join("a.txt");
        assert_eq!(fs::read(&dst_path).expect("read dst"), b"same server");
    }

    #[test]
    fn copy_remote_to_another_server_preserves_bytes_and_mtime() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        let src_path = root_a.path().join("a.txt");
        write(&src_path, b"cross server");
        let mtime = an_hour_ago();
        set_mtime(&src_path, mtime);

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        let src = remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        let dst_path = root_b.path().join("a.txt");
        assert_eq!(fs::read(&dst_path).expect("read dst"), b"cross server");
        let dst_mtime = fs::metadata(&dst_path)
            .expect("metadata")
            .modified()
            .expect("modified");
        assert_eq!(
            dst_mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
            mtime
                .duration_since(std::time::UNIX_EPOCH)
                .expect("duration")
                .as_secs(),
        );
    }

    // ---- empty folders survive --------------------------------------------

    #[test]
    fn copy_preserves_empty_folders() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let tree = local_dir.path().join("tree");
        fs::create_dir_all(tree.join("empty_sub")).expect("mkdir");
        write(&tree.join("file.txt"), b"x");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(tree)],
            TransferDest::IntoDir(dest),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(remote_root.path().join("tree").join("empty_sub").is_dir());
        assert!(remote_root.path().join("tree").join("file.txt").is_file());
    }

    // ---- Skip and Overwrite on a conflict ---------------------------------

    #[test]
    fn conflict_skip_leaves_destination_untouched_and_overwrite_replaces_it() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("a.txt");
        write(&src, b"new content");
        write(&remote_root.path().join("a.txt"), b"old content");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(src.clone())],
            TransferDest::IntoDir(dest.clone()),
        ));
        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
            Duration::from_secs(5),
        );
        queue.answer_conflict(id, ConflictChoice::Skip);
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(!outcome.cancelled);
        assert_eq!(
            fs::read(remote_root.path().join("a.txt")).expect("read"),
            b"old content",
            "Skip must leave the destination untouched"
        );

        let id2 = queue.submit(copy_job(
            vec![EndpointRef::Local(src)],
            TransferDest::IntoDir(dest),
        ));
        wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id2),
            Duration::from_secs(5),
        );
        queue.answer_conflict(id2, ConflictChoice::Overwrite);
        let outcome2 = wait_finished(&queue, id2, Duration::from_secs(5));
        assert!(!outcome2.cancelled);
        assert_eq!(
            fs::read(remote_root.path().join("a.txt")).expect("read"),
            b"new content",
            "Overwrite must replace the destination"
        );
    }

    // ---- Cancel mid-file removes the partial file on both a local and a --
    // ---- remote destination ------------------------------------------------

    /// Mirrors `ops::copy`'s own `cancel_mid_copy_removes_partial_destination_file`
    /// test: without a rendezvous, the worker thread can race ahead and
    /// finish copying every remaining chunk before the test thread's
    /// `queue.cancel(id)` call is even observed, letting the test pass
    /// without ever actually proving cancellation stops the copy (this
    /// really happened here with a plain "wait for a Progress event, then
    /// cancel" - a small file copies fast enough that it can finish, and the
    /// whole job with it, before that Progress event is even polled). The
    /// worker blocks after signalling the first chunk, until the test
    /// confirms `cancel()` has been called.
    fn cancel_mid_copy_via_gate(src: EndpointRef, dst: EndpointRef, size: u64) -> bool {
        let (first_chunk_tx, first_chunk_rx) = mpsc::channel::<()>();
        let (cancel_confirmed_tx, cancel_confirmed_rx) = mpsc::channel::<()>();

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(Box::new(move |ctx| {
            let mut first_chunk_seen = false;
            let result = copy_file_generic(ctx, &src, &dst, None, size, true, &mut |_| {
                if !first_chunk_seen {
                    first_chunk_seen = true;
                    let _ = first_chunk_tx.send(());
                    let _ = cancel_confirmed_rx.recv_timeout(Duration::from_secs(5));
                }
            });
            JobOutcome {
                cancelled: matches!(result, Ok(FileCopyOutcome::Cancelled { .. })),
                errors: Vec::new(),
                completed: Vec::new(),
            }
        }));

        first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first chunk callback did not fire in time");
        queue.cancel(id);
        cancel_confirmed_tx
            .send(())
            .expect("worker thread must still be waiting for cancel confirmation");

        wait_finished(&queue, id, Duration::from_secs(5)).cancelled
    }

    #[test]
    fn cancel_mid_file_removes_partial_remote_destination() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src_path = local_dir.path().join("big.bin");
        write(&src_path, &vec![9u8; CHUNK_SIZE * 5]);

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dst = remote(&fs, "sftp://bob@srv/big.bin", "/big.bin");
        let src = EndpointRef::Local(src_path);

        let cancelled = cancel_mid_copy_via_gate(src, dst, (CHUNK_SIZE * 5) as u64);
        assert!(cancelled);
        assert!(
            !remote_root.path().join("big.bin").exists(),
            "partial remote destination file must be removed on cancel"
        );
    }

    #[test]
    fn cancel_mid_file_removes_partial_local_destination() {
        let remote_root = tempfile::tempdir().expect("tempdir");
        let local_dir = tempfile::tempdir().expect("tempdir");
        let src_path = remote_root.path().join("big.bin");
        write(&src_path, &vec![9u8; CHUNK_SIZE * 5]);

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let src = remote(&fs, "sftp://bob@srv/big.bin", "/big.bin");
        let dst_path = local_dir.path().join("big.bin");
        let dst = EndpointRef::Local(dst_path.clone());

        let cancelled = cancel_mid_copy_via_gate(src, dst, (CHUNK_SIZE * 5) as u64);
        assert!(cancelled);
        assert!(
            !dst_path.exists(),
            "partial local destination file must be removed on cancel"
        );
    }

    // ---- a remote `create` that fails is reported per file while the -----
    // ---- other files continue ----------------------------------------------

    #[test]
    fn remote_create_failure_is_reported_per_file_while_others_continue() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        write(&local_dir.path().join("a.txt"), b"a");
        write(&local_dir.path().join("b.txt"), b"b");
        write(&local_dir.path().join("c.txt"), b"c");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        fs.fail(
            Call::Create(path_of("/b.txt")),
            RemoteError::PermissionDenied("nope".to_string()),
        );
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![
                EndpointRef::Local(local_dir.path().join("a.txt")),
                EndpointRef::Local(local_dir.path().join("b.txt")),
                EndpointRef::Local(local_dir.path().join("c.txt")),
            ],
            TransferDest::IntoDir(dest),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(!outcome.cancelled);
        assert_eq!(outcome.errors.len(), 1, "errors: {:?}", outcome.errors);
        assert!(outcome.errors[0].1.contains("nope"));

        assert!(remote_root.path().join("a.txt").is_file());
        assert!(!remote_root.path().join("b.txt").exists());
        assert!(remote_root.path().join("c.txt").is_file());
    }

    // ---- a same-server move records only `rename` -------------------------

    #[test]
    fn same_server_move_records_only_rename() {
        let root = tempfile::tempdir().expect("tempdir");
        write(&root.path().join("a.txt"), b"move me");
        fs::create_dir(root.path().join("dest")).expect("mkdir dest");

        let fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let src = remote(&fs, "sftp://bob@srv/a.txt", "/a.txt");
        let dest = remote(&fs, "sftp://bob@srv/dest", "/dest");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(!root.path().join("a.txt").exists());
        assert_eq!(
            fs::read(root.path().join("dest").join("a.txt")).expect("read"),
            b"move me"
        );

        let calls = fs.calls();
        assert!(
            calls.iter().any(|c| matches!(c, Call::Rename(_, _))),
            "expected a Rename call, got {calls:?}"
        );
        assert!(
            !calls
                .iter()
                .any(|c| matches!(c, Call::Create(_) | Call::OpenRead(_))),
            "a same-server move must never copy bytes, got {calls:?}"
        );
    }

    // ---- a cross-server move removes a source only after its full copy ---
    // ---- succeeded ----------------------------------------------------------

    #[test]
    fn cross_server_move_removes_source_only_after_copy_succeeds() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"move across");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        let src = remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(
            !root_a.path().join("a.txt").exists(),
            "source must be removed"
        );
        assert_eq!(
            fs::read(root_b.path().join("a.txt")).expect("read"),
            b"move across"
        );
    }

    #[test]
    fn cross_server_move_keeps_source_when_the_copy_fails() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"keep me");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        fs_b.fail(
            Call::Create(path_of("/a.txt")),
            RemoteError::PermissionDenied("denied".to_string()),
        );
        let src = remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(!outcome.errors.is_empty());

        assert_eq!(
            fs::read(root_a.path().join("a.txt")).expect("read"),
            b"keep me",
            "source must survive a failed copy"
        );
        assert!(!root_b.path().join("a.txt").exists());
    }

    // ---- delete never follows a folder link --------------------------------

    #[cfg(windows)]
    #[test]
    fn delete_never_follows_a_folder_link() {
        let root = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        fs::create_dir(root.path().join("folder")).expect("mkdir folder");
        write(&outside.path().join("keep.txt"), b"keep me");

        let link_path = root.path().join("folder").join("link_to_outside");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_path)
            .arg(outside.path())
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link_path:?}");

        let fs: Arc<dyn RemoteFs> = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(delete_job(
            fs,
            vec![(path_of("/folder"), "sftp://bob@srv/folder".to_string())],
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(!root.path().join("folder").exists());
        assert!(
            outside.path().join("keep.txt").exists(),
            "the symlink's target must survive"
        );
    }

    // ---- `fork` is called once per job per remote side ---------------------

    #[test]
    fn fork_is_called_once_per_job_per_remote_side() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"1");
        write(&root_a.path().join("b.txt"), b"2");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        let sources = vec![
            remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt"),
            remote(&fs_a, "sftp://bob@a/b.txt", "/b.txt"),
        ];
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(sources, TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert_eq!(
            fs_a.calls()
                .iter()
                .filter(|c| matches!(c, Call::Fork))
                .count(),
            1,
            "source side forked more than once: {:?}",
            fs_a.calls()
        );
        assert_eq!(
            fs_b.calls()
                .iter()
                .filter(|c| matches!(c, Call::Fork))
                .count(),
            1,
            "destination side forked more than once: {:?}",
            fs_b.calls()
        );
    }

    #[test]
    fn upload_job_forks_exactly_once() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("notes.txt");
        write(&src, b"edited contents");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let fs_dyn: Arc<dyn RemoteFs> = fs.clone();

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(upload_job(
            src,
            fs_dyn,
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert_eq!(
            fs::read(remote_root.path().join("notes.txt")).expect("read"),
            b"edited contents"
        );
        assert_eq!(
            fs.calls()
                .iter()
                .filter(|c| matches!(c, Call::Fork))
                .count(),
            1
        );
    }

    // ---- progress totals are correct ---------------------------------------

    #[test]
    fn progress_totals_are_correct() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let tree = local_dir.path().join("tree");
        write(&tree.join("a.txt"), b"12345"); // 5 bytes
        write(&tree.join("sub").join("b.txt"), b"1234567"); // 7 bytes
        fs::create_dir_all(tree.join("empty")).expect("mkdir empty");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(tree)],
            TransferDest::IntoDir(dest),
        ));
        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
            Duration::from_secs(5),
        );
        let outcome = events
            .iter()
            .find_map(|e| match e {
                JobEvent::Finished(fid, outcome) if *fid == id => Some(outcome.clone()),
                _ => None,
            })
            .expect("Finished event");
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        // The definitive "fully done" truth is the `Finished` outcome, not a
        // `Progress` event: a copy this small can finish well within
        // `jobs::PROGRESS_THROTTLE`, so the final 100%-done `Progress` call
        // can legitimately be throttled away entirely (see
        // `jobs::tests::progress_is_throttled`) - only the *first* call is
        // ever guaranteed to go through.
        assert_eq!(
            outcome.completed,
            vec![PathBuf::from(shown_of(&EndpointRef::Local(
                local_dir.path().join("tree")
            )))],
            "the whole source tree must be reported completed"
        );

        // Every `Progress` event that *did* get through must still report
        // the job's fixed totals correctly, and done counts must never
        // exceed them or go backwards.
        let progress_events: Vec<Progress> = events
            .iter()
            .filter_map(|e| match e {
                JobEvent::Progress(pid, p) if *pid == id => Some(p.clone()),
                _ => None,
            })
            .collect();
        assert!(
            !progress_events.is_empty(),
            "the first progress() call must always go through"
        );
        for p in &progress_events {
            assert_eq!(p.files_total, 2, "files_total must stay fixed: {p:?}");
            assert_eq!(p.bytes_total, 12, "bytes_total must stay fixed: {p:?}");
            assert!(p.files_done <= 2, "files_done overshot the total: {p:?}");
            assert!(p.bytes_done <= 12, "bytes_done overshot the total: {p:?}");
        }
        for pair in progress_events.windows(2) {
            assert!(
                pair[1].files_done >= pair[0].files_done,
                "files_done went backwards"
            );
            assert!(
                pair[1].bytes_done >= pair[0].bytes_done,
                "bytes_done went backwards"
            );
        }
    }

    // ---- BLOCKER: a cross-server move must never delete through a -------
    // ---- followed folder link ---------------------------------------------

    #[cfg(windows)]
    #[test]
    fn cross_server_move_of_a_folder_containing_a_link_does_not_delete_the_links_target() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        fs::create_dir(root_a.path().join("folder")).expect("mkdir folder");
        write(&root_a.path().join("folder").join("top.txt"), b"in folder");
        write(&outside.path().join("keep.txt"), b"keep me");

        let link_path = root_a.path().join("folder").join("link_to_outside");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_path)
            .arg(outside.path())
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link_path:?}");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        let src = remote(&fs_a, "sftp://bob@a/folder", "/folder");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(
            !root_a.path().join("folder").exists(),
            "source folder must be removed"
        );
        assert!(
            outside.path().join("keep.txt").exists(),
            "the link's target must survive the move - BLOCKER regression"
        );
        assert_eq!(
            fs::read(outside.path().join("keep.txt")).expect("read"),
            b"keep me"
        );
        // The link's target also got a real copy at the destination
        // (F41.9's "follow when copying"), independent of the source-side
        // bug above.
        assert_eq!(
            fs::read(
                root_b
                    .path()
                    .join("folder")
                    .join("link_to_outside")
                    .join("keep.txt")
            )
            .expect("read copied target"),
            b"keep me"
        );
    }

    // ---- MAJOR 2: planning is cancellable and bounds a real cycle --------
    // ---- without waiting out MAX_DEPTH -------------------------------------

    /// Polls `pred` until it's true or `timeout` elapses (panicking with a
    /// clear message rather than hanging forever).
    fn wait_until<F: Fn() -> bool>(pred: F, timeout: Duration) {
        let start = Instant::now();
        while !pred() {
            assert!(start.elapsed() < timeout, "condition never became true");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn cancel_during_planning_stops_before_any_copying() {
        let remote_root = tempfile::tempdir().expect("tempdir");
        fs::create_dir(remote_root.path().join("sub")).expect("mkdir");
        write(&remote_root.path().join("sub").join("a.txt"), b"data");
        let local_dest = tempfile::tempdir().expect("tempdir");

        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()).with_gate(gate_rx));
        let src = remote(&fs, "sftp://bob@srv/", "/");

        // `lstat_is_link("/")`, `stat("/")` and `list("/")` - everything
        // `build_plan` needs before it would recurse into "sub" - are let
        // through up front; the next call (`stat("/sub")`) is withheld so
        // planning is still blocked, mid-recursion, when the test cancels.
        for _ in 0..3 {
            gate_tx.send(()).expect("send gate token");
        }

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![src],
            TransferDest::IntoDir(EndpointRef::Local(local_dest.path().to_path_buf())),
        ));

        wait_until(|| fs.calls().len() >= 3, Duration::from_secs(5));
        queue.cancel(id);
        // Release the call planning is blocked in; `walk`'s own
        // `ctx.is_cancelled()` check (right before it would otherwise call
        // `list("/sub")`) must stop it from going any further - no more
        // gate tokens are ever sent, so a hang here would mean that check
        // didn't fire.
        gate_tx.send(()).expect("send gate token");

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.cancelled);
        assert!(outcome.completed.is_empty());
        assert!(
            fs::read_dir(local_dest.path())
                .expect("read_dir")
                .next()
                .is_none(),
            "nothing must have been copied once planning was cancelled"
        );
    }

    #[test]
    fn copy_reports_the_64_level_depth_guard_for_a_genuinely_deep_tree() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");

        let mut dir = local_dir.path().join("tree");
        fs::create_dir_all(&dir).expect("mkdir tree");
        for i in 0..(MAX_DEPTH + 5) {
            dir = dir.join(format!("d{i}"));
            fs::create_dir(&dir).expect("mkdir nested");
        }
        write(&dir.join("too_deep.txt"), b"never copied");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(local_dir.path().join("tree"))],
            TransferDest::IntoDir(dest),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(20));

        assert!(
            outcome
                .errors
                .iter()
                .any(|(_, msg)| msg.contains("too many nested folders")),
            "errors: {:?}",
            outcome.errors
        );

        let mut expected = remote_root.path().join("tree");
        for i in 0..5 {
            expected = expected.join(format!("d{i}"));
        }
        assert!(
            expected.is_dir(),
            "shallow levels below the guard must still be copied: {expected:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn copy_detects_a_local_symlink_loop_without_waiting_for_the_depth_cap() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let tree = local_dir.path().join("tree");
        fs::create_dir(&tree).expect("mkdir tree");

        let link = tree.join("loop");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&tree)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(tree)],
            TransferDest::IntoDir(dest),
        ));
        // Bounded well under what 64 levels of real recursion would need if
        // the ancestor-based guard did not short-circuit this immediate
        // cycle.
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));

        assert!(
            outcome
                .errors
                .iter()
                .any(|(_, msg)| msg.contains("too many nested folders")),
            "errors: {:?}",
            outcome.errors
        );
    }

    // ---- MAJOR 3: multi-item move progress accumulates across items ------

    #[test]
    fn job_progress_accumulates_across_items_instead_of_resetting() {
        let mut progress = JobProgress::new();

        let base1 = progress.begin(1, 5);
        assert_eq!(base1.files_total, 1);
        assert_eq!(base1.bytes_total, 5);
        assert_eq!(base1.files_done, 0);
        assert_eq!(base1.bytes_done, 0);
        progress.advance(1, 5);

        let base2 = progress.begin(1, 7);
        assert_eq!(
            base2.files_total, 2,
            "the second item's base must include the first item's total too"
        );
        assert_eq!(base2.bytes_total, 12);
        assert_eq!(
            base2.files_done, 1,
            "already-finished work from the first item must carry over"
        );
        assert_eq!(base2.bytes_done, 5);
        progress.advance(1, 7);

        assert_eq!(progress.files_done, 2);
        assert_eq!(progress.bytes_done, 12);
    }

    #[test]
    fn multi_item_cross_server_move_progress_accumulates_across_items() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"12345"); // 5 bytes
        write(&root_a.path().join("b.txt"), b"1234567"); // 7 bytes

        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()).with_gate(gate_rx));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        // Item 1's own fs_a calls (Lstat, Stat, OpenRead, RemoveFile - see
        // `build_plan`/`move_via_copy`/`remove_plan_source`) are let through
        // up front; item 2's calls are withheld until released below.
        for _ in 0..4 {
            gate_tx.send(()).expect("send gate token");
        }

        let sources = vec![
            remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt"),
            remote(&fs_a, "sftp://bob@a/b.txt", "/b.txt"),
        ];
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(sources, TransferDest::IntoDir(dest)));

        wait_until(|| fs_a.calls().len() >= 4, Duration::from_secs(5));
        // Past the progress throttle window, so whatever `Progress` event
        // item 1 produced is now stale - the next one is guaranteed to go
        // through rather than being dropped as "too soon".
        thread::sleep(Duration::from_millis(70));
        for _ in 0..10 {
            gate_tx.send(()).expect("send gate token");
        }

        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
            Duration::from_secs(5),
        );
        let outcome = events
            .iter()
            .find_map(|e| match e {
                JobEvent::Finished(fid, o) if *fid == id => Some(o.clone()),
                _ => None,
            })
            .expect("Finished");
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert_eq!(outcome.completed.len(), 2);

        let progress_events: Vec<Progress> = events
            .iter()
            .filter_map(|e| match e {
                JobEvent::Progress(pid, p) if *pid == id => Some(p.clone()),
                _ => None,
            })
            .collect();
        assert!(
            progress_events
                .iter()
                .any(|p| p.files_total == 2 && p.bytes_total == 12),
            "expected a Progress event reporting the whole job's totals (2 \
             files / 12 bytes) during item 2, not reset to item 2's own 1 \
             file / 7 bytes - got {progress_events:?}"
        );
    }

    // ---- MINOR 1: a failed remote commit is a real error, not a warning --

    /// A `RemoteWriter` that writes real bytes but always fails to commit -
    /// simulating e.g. an SCP/FTPS commit step failing after the data
    /// channel closed (MINOR 1 regression test).
    struct FailingFinishWriter(fs::File);

    impl Write for FailingFinishWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    impl RemoteWriter for FailingFinishWriter {
        fn finish(self: Box<Self>) -> Result<(), RemoteError> {
            Err(RemoteError::Io("commit failed".to_string()))
        }
    }

    /// A minimal `RemoteFs` whose `create` always hands back a
    /// [`FailingFinishWriter`] (MINOR 1 regression test): only the methods a
    /// single-file upload actually needs are implemented for real.
    struct FinishFailsFs {
        dir: PathBuf,
    }

    impl FinishFailsFs {
        fn local_path(&self, p: &RemotePath) -> PathBuf {
            self.dir.join(p.file_name().unwrap_or("out"))
        }
    }

    impl RemoteFs for FinishFailsFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            Ok(RemotePath::root())
        }
        fn stat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            Ok(None)
        }
        fn lstat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            Ok(None)
        }
        fn list(&self, _dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            unreachable!("not needed by this test")
        }
        fn open_read(&self, _p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            unreachable!("not needed by this test")
        }
        fn create(
            &self,
            p: &RemotePath,
            _size: u64,
            _modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            let file =
                fs::File::create(self.local_path(p)).map_err(|e| RemoteError::Io(e.to_string()))?;
            Ok(Box::new(FailingFinishWriter(file)))
        }
        fn mkdir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
            fs::remove_file(self.local_path(p)).map_err(|e| RemoteError::Io(e.to_string()))
        }
        fn remove_dir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {}
    }

    #[test]
    fn upload_reports_a_failed_remote_commit_as_a_real_error_not_a_warning() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_dir = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("notes.txt");
        write(&src, b"edited contents");

        let fs: Arc<dyn RemoteFs> = Arc::new(FinishFailsFs {
            dir: remote_dir.path().to_path_buf(),
        });

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(upload_job(
            src,
            fs,
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));

        assert!(
            !outcome.errors.is_empty(),
            "a failed remote commit must be reported as a real error"
        );
        assert!(
            outcome.completed.is_empty(),
            "a file whose remote commit failed must never be listed as completed"
        );
        assert!(
            !remote_dir.path().join("notes.txt").exists(),
            "the incompletely-committed remote file must be cleaned up"
        );
    }

    // ---- MINOR 2: forked sessions are closed when the job finishes -------

    #[test]
    fn forked_sessions_are_closed_when_the_job_finishes() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"data");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        // Simulate FTPS's "fork opens a real second connection" behavior:
        // each side's `fork()` hands back a DIFFERENT session than the one
        // the job was given (the one still shared with the panel).
        let fork_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fork_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        fs_a.fork_as(fork_a.clone());
        fs_b.fork_as(fork_b.clone());

        let src = remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(
            fork_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked source session must be closed when the job finishes"
        );
        assert!(
            fork_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked destination session must be closed when the job finishes"
        );
        assert!(
            !fs_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared source session must never be closed by the job"
        );
        assert!(
            !fs_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared destination session must never be closed by the job"
        );
    }

    // ---- MINOR 4: one unreadable local entry doesn't drop its siblings ---

    #[cfg(windows)]
    struct DenyAttributesGuard {
        path: PathBuf,
        username: String,
    }

    #[cfg(windows)]
    impl DenyAttributesGuard {
        fn new(path: &Path) -> Self {
            let username =
                std::env::var("USERNAME").expect("USERNAME env var must be set on Windows");
            let status = std::process::Command::new("icacls")
                .arg(path)
                .arg("/deny")
                .arg(format!("{username}:(RA)"))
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
    impl Drop for DenyAttributesGuard {
        fn drop(&mut self) {
            let _ = std::process::Command::new("icacls")
                .arg(&self.path)
                .arg("/remove:d")
                .arg(&self.username)
                .status();
        }
    }

    #[cfg(windows)]
    #[test]
    fn an_unreadable_local_entry_is_skipped_without_dropping_its_siblings() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let tree = local_dir.path().join("tree");
        fs::create_dir(&tree).expect("mkdir tree");
        write(&tree.join("a.txt"), b"readable a");
        write(&tree.join("blocked.txt"), b"blocked");
        write(&tree.join("c.txt"), b"readable c");

        let _guard = DenyAttributesGuard::new(&tree.join("blocked.txt"));

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(tree)],
            TransferDest::IntoDir(dest),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));

        if outcome.errors.is_empty() {
            // Some Windows configurations (e.g. an elevated/owner account)
            // can bypass a plain attribute-read deny ACE entirely, so the
            // metadata call this test means to break might simply have
            // succeeded anyway - not a regression in the code under test,
            // just this environment not cooperating with the setup.
            eprintln!(
                "skipping: denying file-attribute access did not actually block \
                 metadata here (every file copied without error)"
            );
            return;
        }
        assert!(remote_root.path().join("tree").join("a.txt").is_file());
        assert!(remote_root.path().join("tree").join("c.txt").is_file());
    }

    // =====================================================================
    // Independent acceptance pass (T199 re-review): fix interactions and
    // edge cases not already exercised directly by the fix-round tests
    // above.
    // =====================================================================

    // ---- 1: a multi-item move combines the BLOCKER symlink-cleanup fix, --
    // ---- a same-job conflict prompt, and progress accumulation ----------

    #[cfg(windows)]
    #[test]
    fn multi_item_move_combines_symlink_protection_conflict_handling_and_progress_accumulation() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");

        // Item 1: a folder containing an ordinary file plus a folder-link to
        // somewhere OUTSIDE the moved selection (the BLOCKER fix's own
        // setup).
        fs::create_dir(root_a.path().join("with_link")).expect("mkdir with_link");
        write(
            &root_a.path().join("with_link").join("top.txt"),
            b"top file",
        );
        write(&outside.path().join("keep.txt"), b"keep me safe");
        let link_path = root_a.path().join("with_link").join("out_link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_path)
            .arg(outside.path())
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link_path:?}");

        // Item 2: a plain file whose destination name already exists - a
        // real F3.8 conflict, independent of item 1's symlink.
        write(&root_a.path().join("b.txt"), b"new b contents");
        write(&root_b.path().join("b.txt"), b"old b contents");

        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()).with_gate(gate_rx));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        let sources = vec![
            remote(&fs_a, "sftp://bob@a/with_link", "/with_link"),
            remote(&fs_a, "sftp://bob@a/b.txt", "/b.txt"),
        ];
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(sources, TransferDest::IntoDir(dest)));

        // Single-step item 1's own fs_a calls through the gate until its
        // source folder has actually disappeared on disk - that only
        // happens once `remove_plan_source` has removed every one of its
        // entries (files first, the folder itself last), i.e. once item 1
        // is genuinely, fully done - without needing to hardcode exactly
        // how many fs_a calls that takes.
        let with_link_src = root_a.path().join("with_link");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            assert!(
                Instant::now() < deadline,
                "item 1 never finished moving through the gate"
            );
            let _ = gate_tx.send(());
            if !with_link_src.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(2));
        }
        // Past the progress throttle window, so item 2's own Progress
        // event is guaranteed to go through rather than being dropped as
        // "too soon" after item 1's own last one.
        thread::sleep(Duration::from_millis(70));
        for _ in 0..40 {
            let _ = gate_tx.send(());
        }

        let conflict_events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id),
            Duration::from_secs(5),
        );
        assert!(
            conflict_events.iter().any(|e| matches!(
                e,
                JobEvent::Conflict(_, path) if path.to_string_lossy().contains("b.txt")
            )),
            "the conflict must be reported against the plain file, not the \
             symlinked folder: {conflict_events:?}"
        );
        queue.answer_conflict(id, ConflictChoice::Overwrite);

        let events = wait_for(
            &queue,
            |e| matches!(e, JobEvent::Finished(fid, _) if *fid == id),
            Duration::from_secs(5),
        );
        let outcome = events
            .iter()
            .find_map(|e| match e {
                JobEvent::Finished(fid, o) if *fid == id => Some(o.clone()),
                _ => None,
            })
            .expect("Finished");
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);
        assert!(!outcome.cancelled);
        assert_eq!(
            outcome.completed.len(),
            2,
            "completed: {:?}",
            outcome.completed
        );

        // --- symlink protection (BLOCKER) still holds inside a multi-item
        // --- move ---------------------------------------------------------
        assert!(
            !root_a.path().join("with_link").exists(),
            "item 1's source folder must be removed"
        );
        assert!(
            outside.path().join("keep.txt").exists(),
            "the link's target must survive - BLOCKER regression"
        );
        assert_eq!(
            fs::read(outside.path().join("keep.txt")).expect("read"),
            b"keep me safe"
        );
        assert_eq!(
            fs::read(
                root_b
                    .path()
                    .join("with_link")
                    .join("out_link")
                    .join("keep.txt")
            )
            .expect("read copied link target"),
            b"keep me safe"
        );
        assert_eq!(
            fs::read(root_b.path().join("with_link").join("top.txt")).expect("read"),
            b"top file"
        );

        // --- conflict handling for item 2 still holds alongside item 1 ---
        assert!(
            !root_a.path().join("b.txt").exists(),
            "item 2's source must be removed once moved"
        );
        assert_eq!(
            fs::read(root_b.path().join("b.txt")).expect("read"),
            b"new b contents",
            "Overwrite must replace the conflicting destination"
        );

        // --- progress accumulates across both items, not reset per item --
        let progress_events: Vec<Progress> = events
            .iter()
            .filter_map(|e| match e {
                JobEvent::Progress(pid, p) if *pid == id => Some(p.clone()),
                _ => None,
            })
            .collect();
        let total_files: u64 = 3; // top.txt + keep.txt (item 1) + b.txt (item 2)
        let total_bytes: u64 =
            (b"top file".len() + b"keep me safe".len() + b"new b contents".len()) as u64;
        assert!(
            progress_events
                .iter()
                .any(|p| p.files_total == total_files && p.bytes_total == total_bytes),
            "expected a Progress event reporting the whole job's combined \
             totals ({total_files} files / {total_bytes} bytes) during item \
             2, not reset to item 2's own 1 file alone - got {progress_events:?}"
        );
    }

    // ---- 2: the depth-guard/cycle-detection boundary, more thoroughly ----

    /// MAJOR 2's local ancestor-cycle guard must catch a loop that closes
    /// several levels down, not just an immediate link-to-parent, well
    /// before `MAX_DEPTH` real recursions.
    #[cfg(windows)]
    #[test]
    fn copy_detects_a_deeper_local_symlink_loop_well_before_the_depth_cap() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let tree = local_dir.path().join("tree");
        let nested = tree.join("a").join("b").join("c");
        fs::create_dir_all(&nested).expect("mkdir nested");

        // The link sits 3 levels below "tree" and points all the way back
        // up to "tree" itself - a real cycle reachable in far fewer than
        // `MAX_DEPTH` steps, and NOT simply "a link pointing at its own
        // immediate parent" (already covered elsewhere).
        let link = nested.join("loop");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&tree)
            .status()
            .expect("mklink should run");
        assert!(status.success(), "mklink /J failed for {link:?}");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let dest = remote(&fs, "sftp://bob@srv/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![EndpointRef::Local(tree)],
            TransferDest::IntoDir(dest),
        ));
        // Bounded well under what 64 levels of real recursion would need if
        // the ancestor-based guard did not short-circuit this cycle as soon
        // as it closes.
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));

        assert!(
            outcome
                .errors
                .iter()
                .any(|(_, msg)| msg.contains("too many nested folders")),
            "errors: {:?}",
            outcome.errors
        );
        // The shallow, non-cyclic parts still get copied.
        assert!(remote_root
            .path()
            .join("tree")
            .join("a")
            .join("b")
            .join("c")
            .is_dir());
    }

    /// The remote side has no cheap ancestor check (Q231's own doc comment:
    /// "relies on `MAX_DEPTH` and `ctx.is_cancelled()` alone") - this must
    /// not make it trigger-happy: a legitimately deep but non-looping
    /// remote tree, just under the cap, must copy completely with no error
    /// at all.
    #[test]
    fn remote_source_near_the_depth_cap_copies_completely_without_a_false_loop_error() {
        let remote_root = tempfile::tempdir().expect("tempdir");
        let local_dir = tempfile::tempdir().expect("tempdir");

        let mut dir = remote_root.path().join("tree");
        fs::create_dir_all(&dir).expect("mkdir tree");
        let depth = MAX_DEPTH - 1; // legitimately deep, well under the cap
        for i in 0..depth {
            dir = dir.join(format!("d{i}"));
            fs::create_dir(&dir).expect("mkdir nested");
        }
        write(&dir.join("bottom.txt"), b"reached the bottom");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let src = remote(&fs, "sftp://bob@srv/tree", "/tree");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(
            vec![src],
            TransferDest::IntoDir(EndpointRef::Local(local_dir.path().to_path_buf())),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(20));

        assert!(
            outcome.errors.is_empty(),
            "a legitimately deep, non-looping remote tree must not trigger \
             the loop guard: {:?}",
            outcome.errors
        );
        assert!(!outcome.cancelled);

        let mut expected = local_dir.path().join("tree");
        for i in 0..depth {
            expected = expected.join(format!("d{i}"));
        }
        assert_eq!(
            fs::read(expected.join("bottom.txt")).expect("read bottom file"),
            b"reached the bottom",
            "the deepest file in a legitimately deep remote tree must still \
             be copied"
        );
    }

    // ---- 3: cancellation during the EXECUTE phase (not just planning) of -
    // ---- a cross-server move must still block the source cleanup --------

    /// Wraps a real [`LocalDirFs`] but intercepts `create`, handing back a
    /// writer whose `pause_at`-th [`Write::write`] call blocks until the
    /// test signals it to proceed - the only seam needed to pause a real
    /// job mid-copy at the EXECUTE phase (not planning), since
    /// [`LocalDirFs::with_gate`] only gates whole `RemoteFs` calls, never
    /// individual chunk writes on an already-open writer.
    struct GatedCreateFs {
        inner: Arc<LocalDirFs>,
        ready_tx: Mutex<Option<mpsc::Sender<()>>>,
        proceed_rx: Mutex<Option<mpsc::Receiver<()>>>,
        pause_at: u32,
    }

    impl RemoteFs for GatedCreateFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            self.inner.home()
        }
        fn stat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            self.inner.stat(p)
        }
        fn lstat(&self, p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            self.inner.lstat(p)
        }
        fn list(&self, dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            self.inner.list(dir)
        }
        fn open_read(&self, p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            self.inner.open_read(p)
        }
        fn create(
            &self,
            p: &RemotePath,
            size: u64,
            modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            let inner_writer = self.inner.create(p, size, modified)?;
            let ready_tx = self.ready_tx.lock().expect("lock").take();
            let proceed_rx = self.proceed_rx.lock().expect("lock").take();
            Ok(Box::new(GatedWriter {
                inner: inner_writer,
                write_count: 0,
                pause_at: self.pause_at,
                ready_tx,
                proceed_rx,
            }))
        }
        fn mkdir(&self, p: &RemotePath) -> Result<(), RemoteError> {
            self.inner.mkdir(p)
        }
        fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
            self.inner.remove_file(p)
        }
        fn remove_dir(&self, p: &RemotePath) -> Result<(), RemoteError> {
            self.inner.remove_dir(p)
        }
        fn rename(&self, from: &RemotePath, to: &RemotePath) -> Result<(), RemoteError> {
            self.inner.rename(from, to)
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {
            self.inner.close()
        }
    }

    struct GatedWriter {
        inner: Box<dyn RemoteWriter>,
        write_count: u32,
        pause_at: u32,
        ready_tx: Option<mpsc::Sender<()>>,
        proceed_rx: Option<mpsc::Receiver<()>>,
    }

    impl Write for GatedWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.write_count += 1;
            if self.write_count == self.pause_at {
                if let Some(tx) = self.ready_tx.take() {
                    let _ = tx.send(());
                }
                if let Some(rx) = self.proceed_rx.take() {
                    let _ = rx.recv_timeout(Duration::from_secs(5));
                }
            }
            self.inner.write_all(buf)?;
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.inner.flush()
        }
    }

    impl RemoteWriter for GatedWriter {
        fn finish(self: Box<Self>) -> Result<(), RemoteError> {
            self.inner.finish()
        }
    }

    #[test]
    fn cancel_during_execute_phase_of_a_cross_server_move_leaves_the_source_in_place() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        let src_path = root_a.path().join("big.bin");
        let contents = vec![9u8; CHUNK_SIZE * 3];
        write(&src_path, &contents);

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let inner_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let (proceed_tx, proceed_rx) = mpsc::channel::<()>();
        let fs_b: Arc<dyn RemoteFs> = Arc::new(GatedCreateFs {
            inner: inner_b.clone(),
            ready_tx: Mutex::new(Some(ready_tx)),
            proceed_rx: Mutex::new(Some(proceed_rx)),
            pause_at: 2, // block mid-way through the 2nd of 3 chunks
        });

        let src = remote(&fs_a, "sftp://bob@a/big.bin", "/big.bin");
        let dest = EndpointRef::Remote {
            fs: fs_b,
            shown: "sftp://bob@b/".to_string(),
            path: path_of("/"),
        };

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(move_job(vec![src], TransferDest::IntoDir(dest)));

        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the write loop should reach its gated chunk");
        queue.cancel(id);
        proceed_tx
            .send(())
            .expect("writer thread must still be waiting for the proceed signal");

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.cancelled);
        assert!(
            src_path.exists(),
            "a move cancelled mid-copy (during execute, not planning) must \
             never remove the source"
        );
        assert_eq!(fs::read(&src_path).expect("read src"), contents);
        assert!(
            !root_b.path().join("big.bin").exists(),
            "the partial cross-server destination must be cleaned up on cancel"
        );
    }

    // ---- 4: forked sessions are closed on CANCEL too, not just success ---

    #[test]
    fn forked_sessions_are_closed_when_the_job_is_cancelled() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        fs::create_dir(root_a.path().join("sub")).expect("mkdir");
        write(&root_a.path().join("sub").join("a.txt"), b"data");

        let (gate_tx, gate_rx) = mpsc::channel::<()>();
        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        // Simulate FTPS's "fork opens a real second connection" on both
        // sides. The gate sits on the SOURCE's forked handle - the one the
        // job actually plans/copies through once `fork_and_remap` has run,
        // not the original, since the gate must block the job's own real
        // work, not a handle it never touches again.
        let fork_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()).with_gate(gate_rx));
        let fork_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        fs_a.fork_as(fork_a.clone());
        fs_b.fork_as(fork_b.clone());

        let src = remote(&fs_a, "sftp://bob@a/", "/");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        for _ in 0..3 {
            gate_tx.send(()).expect("send gate token");
        }

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(vec![src], TransferDest::IntoDir(dest)));

        wait_until(|| fork_a.calls().len() >= 3, Duration::from_secs(5));
        queue.cancel(id);
        // Release whatever call planning is blocked in; cancellation must
        // stop it before it gets any further. `fork_a`'s gate intercepts
        // EVERY call on it, not just planning's own `stat`/`list`/`lstat` -
        // `close_forked_sessions`'s own `fork_a.close()` call once the
        // cancelled job finishes planning goes through the very same gate
        // (`LocalDirFs::close` -> `record(Call::Close)`), so a single token
        // here is not enough: that would unblock the planning call but then
        // leave `close()` permanently blocked on a token that never comes.
        // A regression test bug exactly like that (one token short) really
        // did deadlock this test's own worker thread inside `close()`
        // forever: `wait_finished`'s 5s panic unwinds the stack, which
        // drops `queue`, whose `Drop` joins the worker thread - a join
        // that then never returns, hanging the whole process rather than
        // just failing this one test. Sending a handful of spare tokens
        // (never consumed - the job has nothing left to call once it's
        // done) keeps this bounded no matter how many gated calls close
        // cleanup ends up making.
        for _ in 0..5 {
            gate_tx.send(()).expect("send gate token");
        }

        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.cancelled);

        assert!(
            fork_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked source session must be closed even when the job is cancelled"
        );
        assert!(
            fork_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked destination session - never even used for a copy, \
             since cancellation happened during planning - must still be closed"
        );
        assert!(
            !fs_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared source session must never be closed by the job"
        );
        assert!(
            !fs_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared destination session must never be closed by the job"
        );
    }

    /// Requirement 4's third outcome: forked sessions must be closed on a
    /// real per-file ERROR too, not only on success ([`forked_sessions_are_closed_when_the_job_finishes`])
    /// or cancel ([`forked_sessions_are_closed_when_the_job_is_cancelled`]).
    /// `cancelled` stays `false` here - the destination's `create` fails
    /// outright, a genuine job-level error, never a cancellation - so this
    /// exercises the one outcome variant neither of the other two covers.
    #[test]
    fn forked_sessions_are_closed_when_the_job_finishes_with_an_error() {
        let root_a = tempfile::tempdir().expect("tempdir");
        let root_b = tempfile::tempdir().expect("tempdir");
        write(&root_a.path().join("a.txt"), b"data");

        let fs_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fs_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));

        // Simulate FTPS's "fork opens a real second connection" on both
        // sides, exactly like the success/cancel siblings above.
        let fork_a = Arc::new(LocalDirFs::new(root_a.path().to_path_buf()));
        let fork_b = Arc::new(LocalDirFs::new(root_b.path().to_path_buf()));
        fs_a.fork_as(fork_a.clone());
        fs_b.fork_as(fork_b.clone());

        // The failure is scripted on the forked destination handle, since
        // that is the handle the job actually performs its real `create`
        // call through once `fork_and_remap` has run - scripting it on the
        // original `fs_b` instead would never be observed by the job at
        // all.
        fork_b.fail(
            Call::Create(path_of("/a.txt")),
            RemoteError::PermissionDenied("denied".to_string()),
        );

        let src = remote(&fs_a, "sftp://bob@a/a.txt", "/a.txt");
        let dest = remote(&fs_b, "sftp://bob@b/", "/");

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(copy_job(vec![src], TransferDest::IntoDir(dest)));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));

        assert!(!outcome.cancelled, "a real create failure is not a cancel");
        assert!(
            !outcome.errors.is_empty(),
            "the scripted create failure must be reported"
        );

        assert!(
            fork_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked source session must be closed even when the job ends in error"
        );
        assert!(
            fork_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked destination session must be closed even when the job ends in error"
        );
        assert!(
            !fs_a.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared source session must never be closed by the job"
        );
        assert!(
            !fs_b.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared destination session must never be closed by the job"
        );
    }

    /// `upload_job` forks and closes exactly like `copy_job`/`move_job`
    /// ([`upload_job`]'s own doc comment) - confirms the SUCCESS half of
    /// that for a distinct (FTPS-style) forked session, which
    /// `upload_job_forks_exactly_once` above never actually checks (it only
    /// counts `Fork` calls, and `FinishFailsFs`/`FlakyFinishFs` always
    /// `fork()` back to `self`, so neither of those existing tests can tell
    /// a real `close()` apart from a no-op one).
    #[test]
    fn upload_job_closes_a_distinct_forked_session_on_success() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("notes.txt");
        write(&src, b"edited contents");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let fork = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        fs.fork_as(fork.clone());
        let fs_dyn: Arc<dyn RemoteFs> = fs.clone();

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(upload_job(
            src,
            fs_dyn,
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(outcome.errors.is_empty(), "errors: {:?}", outcome.errors);

        assert!(
            fork.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked session must be closed once a successful upload finishes"
        );
        assert!(
            !fs.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared session must never be closed by the job"
        );
    }

    /// The same as [`upload_job_closes_a_distinct_forked_session_on_success`],
    /// but for upload's own ERROR outcome (the remote `create` call itself
    /// fails) - requirement 4's third outcome, for `upload_job` specifically.
    #[test]
    fn upload_job_closes_a_distinct_forked_session_on_error() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_root = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("notes.txt");
        write(&src, b"edited contents");

        let fs = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        let fork = Arc::new(LocalDirFs::new(remote_root.path().to_path_buf()));
        fs.fork_as(fork.clone());
        fork.fail(
            Call::Create(path_of("/notes.txt")),
            RemoteError::PermissionDenied("denied".to_string()),
        );
        let fs_dyn: Arc<dyn RemoteFs> = fs.clone();

        let queue = JobQueue::new(noop_repaint());
        let id = queue.submit(upload_job(
            src,
            fs_dyn,
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome = wait_finished(&queue, id, Duration::from_secs(5));
        assert!(!outcome.cancelled);
        assert!(
            !outcome.errors.is_empty(),
            "the scripted create failure must be reported"
        );

        assert!(
            fork.calls().iter().any(|c| matches!(c, Call::Close)),
            "the forked session must be closed even when the upload fails"
        );
        assert!(
            !fs.calls().iter().any(|c| matches!(c, Call::Close)),
            "the original, still-shared session must never be closed by the job"
        );
    }

    // ---- 5: upload_job's FinishOutcome fix: a failed upload leaves no ----
    // ---- corrupt file behind, and a later retry (edit-and-save-again) ----
    // ---- succeeds cleanly -------------------------------------------------

    /// A [`RemoteWriter`] that writes real bytes and fails to commit only
    /// the first time it is used - simulating a transient server-side
    /// hiccup on the first upload attempt, with a normal, successful
    /// commit on a later retry.
    struct FlakyFinishWriter {
        file: fs::File,
        should_fail: bool,
    }

    impl Write for FlakyFinishWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.file.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.file.flush()
        }
    }

    impl RemoteWriter for FlakyFinishWriter {
        fn finish(self: Box<Self>) -> Result<(), RemoteError> {
            if self.should_fail {
                Err(RemoteError::Io("transient commit failure".to_string()))
            } else {
                Ok(())
            }
        }
    }

    /// A minimal `RemoteFs` whose `create` fails to commit on the first
    /// call only, succeeding on every call after that (MINOR 1 regression,
    /// retried): only the methods a single-file upload actually needs are
    /// implemented for real.
    struct FlakyFinishFs {
        dir: PathBuf,
        attempts: AtomicUsize,
    }

    impl FlakyFinishFs {
        fn local_path(&self, p: &RemotePath) -> PathBuf {
            self.dir.join(p.file_name().unwrap_or("out"))
        }
    }

    impl RemoteFs for FlakyFinishFs {
        fn home(&self) -> Result<RemotePath, RemoteError> {
            Ok(RemotePath::root())
        }
        fn stat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            Ok(None)
        }
        fn lstat(&self, _p: &RemotePath) -> Result<Option<RemoteMeta>, RemoteError> {
            Ok(None)
        }
        fn list(&self, _dir: &RemotePath) -> Result<RemoteListing, RemoteError> {
            unreachable!("not needed by this test")
        }
        fn open_read(&self, _p: &RemotePath) -> Result<Box<dyn Read + Send>, RemoteError> {
            unreachable!("not needed by this test")
        }
        fn create(
            &self,
            p: &RemotePath,
            _size: u64,
            _modified: Option<SystemTime>,
        ) -> Result<Box<dyn RemoteWriter>, RemoteError> {
            let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
            let file =
                fs::File::create(self.local_path(p)).map_err(|e| RemoteError::Io(e.to_string()))?;
            Ok(Box::new(FlakyFinishWriter {
                file,
                should_fail: attempt == 0,
            }))
        }
        fn mkdir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn remove_file(&self, p: &RemotePath) -> Result<(), RemoteError> {
            fs::remove_file(self.local_path(p)).map_err(|e| RemoteError::Io(e.to_string()))
        }
        fn remove_dir(&self, _p: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn rename(&self, _from: &RemotePath, _to: &RemotePath) -> Result<(), RemoteError> {
            unreachable!("not needed by this test")
        }
        fn fork(self: Arc<Self>) -> Result<Arc<dyn RemoteFs>, RemoteError> {
            Ok(self)
        }
        fn close(&self) {}
    }

    #[test]
    fn upload_job_retry_after_a_failed_commit_leaves_no_corrupt_file_and_then_succeeds() {
        let local_dir = tempfile::tempdir().expect("tempdir");
        let remote_dir = tempfile::tempdir().expect("tempdir");
        let src = local_dir.path().join("notes.txt");
        write(&src, b"first edit");

        let fs: Arc<dyn RemoteFs> = Arc::new(FlakyFinishFs {
            dir: remote_dir.path().to_path_buf(),
            attempts: AtomicUsize::new(0),
        });

        let queue = JobQueue::new(noop_repaint());
        let id1 = queue.submit(upload_job(
            src.clone(),
            fs.clone(),
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome1 = wait_finished(&queue, id1, Duration::from_secs(5));
        assert!(
            !outcome1.errors.is_empty(),
            "the transient commit failure must be reported"
        );
        assert!(
            outcome1.completed.is_empty(),
            "a file whose commit failed must never be listed as completed"
        );
        assert!(
            !remote_dir.path().join("notes.txt").exists(),
            "a failed commit must leave no corrupt-but-present file behind"
        );

        // The user edits and saves again (F41.14's "each later save
        // uploads again") - the retry must succeed cleanly now that the
        // transient failure has passed, leaving the correct new bytes in
        // place with nothing left over from the failed attempt.
        write(&src, b"second edit, saved again");
        let id2 = queue.submit(upload_job(
            src,
            fs,
            path_of("/notes.txt"),
            "sftp://bob@srv/notes.txt".to_string(),
        ));
        let outcome2 = wait_finished(&queue, id2, Duration::from_secs(5));
        assert!(outcome2.errors.is_empty(), "errors: {:?}", outcome2.errors);
        assert_eq!(outcome2.completed.len(), 1);
        assert_eq!(
            fs::read(remote_dir.path().join("notes.txt")).expect("read"),
            b"second edit, saved again"
        );
    }
}
