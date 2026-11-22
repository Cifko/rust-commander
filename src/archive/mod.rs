//! F40's egui-free archive core (DESIGN.md 5.20): which files count as
//! archives (`ArchiveFormat`, `format_of_name`, F40.1), how a typed path is
//! split into "the archive file" and "the parts inside it"
//! (`archive_candidates`, Q205), what a backend reports about one entry
//! (`RawMember`), the error type and its F40.12 texts (`ArchiveError`,
//! `reason`), the read-only folder tree built from a flat member list
//! (`ArchiveIndex`, F40.11) and the F40.9/F40.10/F40.13 message helpers.
//!
//! Nothing here touches `egui`, and only [`read_index`] and
//! [`extract_members`] touch the file system - both are declared here with
//! their final signatures but, until T181/T182 add the real `zip.rs`/
//! `sevenz.rs` backends, their bodies just fail with [`ArchiveError::Invalid`].

use std::collections::{BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::fs::{Entry, EntryKind};
use crate::ops::OpKind;

pub mod extract;
pub mod sevenz;
pub mod temp;
pub mod worker;
pub mod zip;

/// Which archive format a file is (F40.1). Also doubles as the `<reason>`
/// placeholder's format name in [`ArchiveError::Invalid`] (via its own
/// `Display`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    SevenZ,
}

impl std::fmt::Display for ArchiveFormat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            ArchiveFormat::Zip => "ZIP",
            ArchiveFormat::SevenZ => "7z",
        })
    }
}

/// F40.1: `name` ends in `.zip` or `.7z`, ignoring ASCII case, with at least
/// one character before the dot (`.zip` alone is `None`). Nothing else
/// counts - not the content, and not other Zip-based extensions (`.jar`,
/// `.docx`).
pub fn format_of_name(name: &str) -> Option<ArchiveFormat> {
    // Only ASCII letters are folded (`to_ascii_lowercase` leaves every other
    // byte, including UTF-8 continuation bytes, untouched), so this can't
    // split a multi-byte character and stays "ASCII-case-insensitive" rather
    // than fully Unicode case-insensitive, per F40.1.
    let lower = name.to_ascii_lowercase();
    if lower.len() > 4 && lower.ends_with(".zip") {
        return Some(ArchiveFormat::Zip);
    }
    if lower.len() > 3 && lower.ends_with(".7z") {
        return Some(ArchiveFormat::SevenZ);
    }
    None
}

/// Q205: every *prefix* of `path` whose last component passes
/// [`format_of_name`], shortest first, each paired with the path's remaining
/// components as strings. `C:\a.zip\b.7z\c` gives `[(C:\a.zip,
/// ["b.7z","c"]), (C:\a.zip\b.7z, ["c"])]`. Empty when no component
/// qualifies. This is purely lexical - it does not check which candidate (if
/// any) is really a file; that is a background step (5.20 "Locating").
///
/// T185 review round 2: builds each prefix the same way
/// [`crate::ops::normalize_lexically`] does (BLOCKER fix there) - only the
/// leading prefix/root component of `path` uses [`PathBuf::push`] (trusted,
/// since it comes from a real, already-resolved absolute path); every
/// component after it is appended as plain text. The previous version pushed
/// every component, including `Normal` ones, which shares `normalize_lexically`'s
/// pre-fix quirk: a component that looks like a drive-relative prefix (e.g. a
/// drive-prefixed archive member name such as `C:evil`) made `PathBuf::push`
/// silently discard everything accumulated so far. The reviewer noted this
/// call site currently "fails safe" (it only ever drives an `is_file()` stat
/// that can trigger a refusal, never a write) - fixed anyway, for consistency
/// and to close the hole before some future caller relies on it differently.
pub fn archive_candidates(path: &Path) -> Vec<(PathBuf, Vec<String>)> {
    // F23.12 (later pass, T73): the native separator (`\` on Windows, `/`
    // off it), not a hardcoded `\` - the same class of bug
    // `ops::normalize_lexically`/`cmdline::resolve_cd_target` had before
    // this pass, which would otherwise have left every joined component
    // below glued together with a literal backslash on Unix, so no archive
    // ever actually opened there.
    let sep = std::path::MAIN_SEPARATOR;
    let components: Vec<_> = path.components().collect();
    let mut result = Vec::new();
    let mut root = PathBuf::new();
    let mut extra = String::new();
    let mut past_root = false;
    // Whether a real `Component::RootDir` was seen while building `root`, as
    // opposed to a bare `Component::Prefix` with no following root (a
    // drive-relative root like `C:` in `C:x`, which is relative to that
    // drive's own ambient current directory - a different thing from a
    // drive-rooted path like `C:\x`). Only a genuine root justifies inserting
    // a `\` separator right after it; a prefix-only root must stay
    // drive-relative (`C:` + `x` gives `C:x`, not `C:\x`).
    let mut has_root_dir = false;
    for (i, component) in components.iter().enumerate() {
        if !past_root
            && matches!(
                component,
                std::path::Component::Prefix(_) | std::path::Component::RootDir
            )
        {
            root.push(component.as_os_str());
            has_root_dir |= matches!(component, std::path::Component::RootDir);
        } else {
            past_root = true;
            if !extra.is_empty() {
                extra.push(sep);
            } else {
                let r = root.to_string_lossy();
                if has_root_dir && !r.ends_with('\\') && !r.ends_with('/') {
                    extra.push(sep);
                }
            }
            extra.push_str(&component.as_os_str().to_string_lossy());
        }
        let prefix = if past_root {
            let mut text = root.to_string_lossy().into_owned();
            text.push_str(&extra);
            PathBuf::from(text)
        } else {
            root.clone()
        };

        let std::path::Component::Normal(name) = component else {
            continue;
        };
        let Some(name) = name.to_str() else {
            continue;
        };
        if format_of_name(name).is_none() {
            continue;
        }
        let remaining = components[i + 1..]
            .iter()
            .filter_map(|c| match c {
                std::path::Component::Normal(n) => n.to_str().map(str::to_string),
                _ => None,
            })
            .collect();
        result.push((prefix, remaining));
    }
    result
}

/// What a backend reports, one per archive entry (5.20).
#[derive(Debug, Clone)]
pub struct RawMember {
    /// The backend's own entry index (archive order).
    pub index: usize,
    /// As stored; `/` or `\` separators (F40.11).
    pub name: String,
    pub is_dir: bool,
    /// Uncompressed.
    pub size: u64,
    /// Q217.
    pub modified: Option<SystemTime>,
    pub encrypted: bool,
    /// A 7z anti-item or similar: never listed at all, regardless of its
    /// other fields.
    pub skip: bool,
}

/// F40.12's errors, opening an archive or extracting one member from it.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The OS text for an I/O failure - the archive file is gone, locked, or
    /// access is denied, or (per member) a write failure such as a full disk
    /// or access denied.
    #[error("{0}")]
    Io(#[from] std::io::Error),
    /// The file is not a valid archive of `0`'s format, or it is damaged.
    #[error("the file is not a valid {0} archive, or it is damaged")]
    Invalid(ArchiveFormat),
    /// A 7z archive whose names are themselves encrypted: it cannot be
    /// listed at all.
    #[error("the archive is encrypted. Encrypted archives are not supported")]
    EncryptedHeader,
    /// One member is encrypted (its name is still known and listed; only
    /// extracting it fails).
    #[error("the file is encrypted. Encrypted archives are not supported")]
    Encrypted,
    /// One member uses a compression method the backend can't decode.
    #[error("the file is compressed with a method that is not supported ({0})")]
    Unsupported(String),
    /// One member's data fails its checksum.
    #[error("the file is damaged in the archive (checksum mismatch)")]
    Damaged,
    /// F40.11: the member's name has a Windows-invalid character, so it is
    /// never written.
    #[error("the name is not valid on Windows")]
    InvalidName,
    /// The crate reports a split (multi-volume) archive.
    #[error("split (multi-volume) archives are not supported")]
    Split,
    /// The read or extraction was cancelled (F23.9/F3.9's own machinery);
    /// F40.12 has no dedicated text for this because a cancellation is never
    /// shown as an error.
    #[error("the operation was cancelled")]
    Cancelled,
}

impl ArchiveError {
    /// F40.12's exact `<reason>` text (the part after `Cannot open "...": `
    /// or `<path inside the archive>: ` - callers add that prefix
    /// themselves). This is just [`ArchiveError`]'s own `Display` (derived
    /// by `thiserror` from the `#[error(...)]` attributes above), named
    /// `reason` to match the design's sketch.
    pub fn reason(&self) -> String {
        self.to_string()
    }
}

/// Why [`ArchiveIndex::resolve`]/[`ArchiveIndex::list`] couldn't find
/// `inner`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InnerError {
    NotFound,
    NotDir,
}

/// One file planned for extraction (F40.7): a member index, where it lands
/// relative to the item being extracted (`""` for a single-file item), and
/// the data `extract_job` (T185) needs without looking anything up again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMember {
    pub member: usize,
    /// Where this file lands relative to the item's own root (`""` for a
    /// single-file item). Always built via [`join_rel`] rather than
    /// `Path::join`/`PathBuf::push` on the raw leaf text, which keeps any
    /// *parent* folder in `rel` safely joined on rather than replaced
    /// outright - [`join_rel`]'s own doc comment explains why `Path::join`
    /// can't be used for that. That guarantee only covers a parent that is
    /// actually there, though: a file sitting directly under the item's own
    /// root (an empty `prefix`) whose own name is itself drive-prefixed,
    /// e.g. member `a/C:x.txt` planned as item `a`, still gives
    /// `rel == PathBuf::from("C:x.txt")` - which *does* parse with a
    /// `Prefix` component, since there is no parent path for `join_rel` to
    /// protect here. This is harmless today only because such a leaf's
    /// `name_ok` is already `false`. **`rel` must never be joined onto a
    /// destination path without checking `name_ok` first, with no
    /// exception for this or any other case**: when `name_ok` is `false`,
    /// this member must not be extracted at all (F40.12's "the name is not
    /// valid on Windows"), regardless of what `rel` contains or how safe it
    /// looks. T183's extraction planning must honor this for every
    /// `PlannedMember` it writes, not just for `ExtractItem`'s own
    /// top-level `name_ok`.
    pub rel: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub encrypted: bool,
    pub name_ok: bool,
}

/// One marked row (an F1.13 target) planned for extraction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractItem {
    /// Its location as shown in the panel (F40.6), for errors/metadata.
    pub source: PathBuf,
    pub is_dir: bool,
    /// Whether the item's own name (its row's name, i.e. `inner`'s last
    /// part) is itself Windows-valid (F40.11, including the reserved-device-
    /// name check). `false` means `dirs` and `files` are both empty - the
    /// item's own folder (or file) can never be created/written on Windows,
    /// so nothing beneath it is planned either - and T183 should refuse the
    /// whole item with F40.12's `the name is not valid on Windows` error
    /// rather than silently extracting nothing. A single-file item mirrors
    /// its one [`PlannedMember::name_ok`] here for convenience.
    pub name_ok: bool,
    /// Relative folders to create, parents first (`""` = the item's own
    /// root, for an item that is itself an empty folder). Lists only the
    /// *deepest* empty folder on each branch, not every ancestor level: a
    /// folder whose own subtree holds no extractable file (see
    /// [`needs_own_dirs_entry`]: a file whose own name is unsafe doesn't
    /// count, since T183 refuses it at once instead of writing it) still
    /// gets no entry of its own here if it has a [`name_part_ok`] folder
    /// child that already got one (or that holds real files) - creating that
    /// child/descendant (T183 always does so with a *recursive* directory
    /// create, e.g. `create_dir_all`, not a single-level `create_dir`)
    /// brings every missing parent, including this one, along for free.
    /// Every other folder (one that genuinely holds no empty-or-unsafe-only
    /// descendant of its own) is created as a side effect of writing a file
    /// into it. A folder whose own name fails the Windows-name check
    /// (F40.11) never appears here, and nothing nested under it is collected
    /// either - see [`collect_plan`].
    ///
    /// This "one entry per all-empty branch, not per level" rule is what
    /// keeps `dirs` (and the time to build it) O(archive size) rather than
    /// O(depth^2): the previous "one entry per level" contract let a single,
    /// tiny Zip member name encode a chain of tens of thousands of nested
    /// empty folders (Zip's own per-entry name-length limit is generous
    /// enough for this), each of those levels getting its own full `rel`
    /// built up one path segment at a time - quadratic in the chain's depth,
    /// both in time and in the memory `dirs` itself held, regardless of how
    /// short any real Windows path limit might otherwise have made that
    /// chain look bounded. The leaf-only rule emits at most one `rel` per
    /// real empty-branch leaf, each no longer than some real member's own
    /// path, so the total cost tracks the archive's own size instead of the
    /// square of its nesting depth.
    pub dirs: Vec<PathBuf>,
    /// `rel == ""` for a single-file item.
    pub files: Vec<PlannedMember>,
}

/// One node of the private folder tree [`ArchiveIndex`] builds from a flat
/// member list (F40.11).
///
/// Deliberately does not derive `Debug`: formatting one would walk the whole
/// subtree (recursively, to the tree's own nesting depth) just like the bug
/// [`DirNode`]'s own `Drop` impl exists to avoid - see that impl's doc
/// comment. Nothing outside this module ever needs to format a `Node`
/// directly, so there is no replacement impl either.
enum Node {
    Dir(DirNode),
    File(FileNode),
}

#[derive(Default)]
struct DirNode {
    /// `true` once a real member (a directory entry, or an implied parent of
    /// one) has set `modified` - so a later, redundant directory entry at
    /// the same path can't override the first one (F40.11's "first wins").
    explicit: bool,
    modified: Option<SystemTime>,
    /// Keyed by the member's own exact spelling; construction never merges
    /// differently-cased names (only lookup, in [`DirNode::get`], folds
    /// case).
    children: HashMap<String, Node>,
    /// The order each key was first added to `children`, which (since
    /// members are processed in archive order) is the archive's own member
    /// order. [`DirNode::get`]'s case-insensitive fallback scans this
    /// instead of `children` directly, so the match it picks is
    /// deterministic - never a `HashMap`'s randomized iteration order - when
    /// an archive legally contains two differently-cased "same" names
    /// (F40.4 is a matching convenience, not a construction-time merge).
    order: Vec<String>,
    /// Whether this folder's own subtree (itself and every descendant
    /// folder) holds any file that [`collect_plan`] will genuinely extract -
    /// identical to what a fresh, from-scratch walk of this subtree would
    /// find (see [`compute_has_files`]'s doc comment for the exact
    /// definition, including which files don't count). Computed exactly
    /// once, bottom-up, by [`compute_has_files`] at the end of
    /// [`ArchiveIndex::from_members`], after which the tree is read-only -
    /// every constructor below sets this to `false` as a placeholder, since
    /// the real value isn't known until the whole tree exists. Reading this
    /// field is what makes the `!has_files` half of
    /// [`needs_own_dirs_entry`]'s check O(1) (a plain field read, not a walk
    /// of the whole remaining subtree) - [`needs_own_dirs_entry`] itself is
    /// not O(1) in isolation, since its other half still scans this folder's
    /// *direct* children looking for a [`name_part_ok`] folder child. That
    /// scan is bounded by this folder's own direct-child count, and
    /// [`collect_plan`] already visits each of those same children itself as
    /// it walks the tree, so the cost is amortized rather than paid again
    /// from scratch - the net effect is what keeps a single [`collect_plan`]
    /// call overall O(n) (the number of nodes it actually visits), not O(1)
    /// per [`needs_own_dirs_entry`] call on its own.
    has_files: bool,
}

impl Drop for DirNode {
    /// Without this, dropping a deeply nested tree would overflow the stack
    /// just as surely as the recursive `collect_plan`/`compute_has_files`
    /// used to: the compiler's default drop glue for `children:
    /// HashMap<String, Node>` drops each `Node::Dir`'s own `DirNode` in
    /// turn, which (absent this override) would drop *its* `children` the
    /// same way, recursing to the tree's own nesting depth. This overrides
    /// that with an explicit worklist instead, the same technique used to
    /// make `collect_plan`/`compute_has_files` iterative: pop one folder's
    /// `children` at a time and drain them onto the worklist rather than
    /// letting each nested `DirNode` drop its own children by recursing.
    /// Every `DirNode` popped off the worklist already has an empty
    /// `children` (drained before being dropped), so when it is dropped at
    /// the end of the loop body, this same `drop` runs again but finds
    /// nothing left to do - no recursion, regardless of how deep the
    /// original tree was.
    fn drop(&mut self) {
        let mut worklist: Vec<Node> = self.children.drain().map(|(_, node)| node).collect();
        while let Some(node) = worklist.pop() {
            if let Node::Dir(mut dir) = node {
                worklist.extend(dir.children.drain().map(|(_, node)| node));
            }
        }
    }
}

#[derive(Debug)]
struct FileNode {
    member: usize,
    size: u64,
    modified: Option<SystemTime>,
    encrypted: bool,
    name_ok: bool,
}

/// A resolved node, borrowed from the tree (used by `resolve_node`, which
/// backs [`ArchiveIndex::list`], [`ArchiveIndex::plan`] and
/// [`ArchiveIndex::member`]).
enum NodeRef<'a> {
    Dir(&'a DirNode),
    File(&'a FileNode),
}

impl DirNode {
    /// Looks up `part` among this folder's children: exact spelling first,
    /// then ASCII- and non-ASCII-aware (`to_lowercase`) case folding
    /// (F40.4), picking the first match in `order` (the archive's own
    /// member order) rather than `children`'s randomized hash order.
    /// Returns the child's own spelling alongside it, for
    /// [`ArchiveIndex::resolve`].
    fn get(&self, part: &str) -> Option<(&str, &Node)> {
        if let Some((name, node)) = self.children.get_key_value(part) {
            return Some((name.as_str(), node));
        }
        let lower = part.to_lowercase();
        let name = self
            .order
            .iter()
            .find(|name| name.to_lowercase() == lower)?;
        self.children
            .get_key_value(name.as_str())
            .map(|(name, node)| (name.as_str(), node))
    }

    /// The child folder named exactly `name`, creating it (with
    /// `modified: None`, F40.11's "implied folder") if it doesn't exist yet.
    /// A child that is currently a *file* is replaced by an (empty) folder -
    /// F40.11's "folder wins" rule applies just as much to a folder implied
    /// by a deeper member's path as it does to an explicit directory entry.
    fn ensure_child_dir(&mut self, name: &str) -> &mut DirNode {
        if !self.children.contains_key(name) {
            self.order.push(name.to_string());
        }
        let slot = self
            .children
            .entry(name.to_string())
            .or_insert_with(|| Node::Dir(DirNode::default()));
        if !matches!(slot, Node::Dir(_)) {
            *slot = Node::Dir(DirNode::default());
        }
        match slot {
            Node::Dir(dir) => dir,
            Node::File(_) => unreachable!("just normalized to Node::Dir above"),
        }
    }

    /// Inserts an explicit directory entry (F40.11).
    fn insert_dir_leaf(&mut self, name: &str, modified: Option<SystemTime>) {
        match self.children.get_mut(name) {
            Some(Node::Dir(dir)) => {
                // First explicit entry at this path wins (F40.11); an
                // implied folder (not yet `explicit`) always loses to the
                // first real directory entry, in either order.
                if !dir.explicit {
                    dir.explicit = true;
                    dir.modified = modified;
                }
            }
            Some(slot @ Node::File(_)) => {
                // Folder wins over a file at the same path.
                *slot = Node::Dir(DirNode {
                    explicit: true,
                    modified,
                    children: HashMap::new(),
                    order: Vec::new(),
                    // Placeholder; `compute_has_files` sets the real value
                    // once the whole tree is built.
                    has_files: false,
                });
            }
            None => {
                self.order.push(name.to_string());
                self.children.insert(
                    name.to_string(),
                    Node::Dir(DirNode {
                        explicit: true,
                        modified,
                        children: HashMap::new(),
                        order: Vec::new(),
                        has_files: false,
                    }),
                );
            }
        }
    }

    /// Inserts a file entry (F40.11): a folder already at this path always
    /// wins, and between two files the first one in the archive wins - both
    /// cases simply keep whatever is already there.
    fn insert_file_leaf(&mut self, name: &str, raw: &RawMember, name_ok: bool) {
        if self.children.contains_key(name) {
            return;
        }
        self.order.push(name.to_string());
        self.children.insert(
            name.to_string(),
            Node::File(FileNode {
                member: raw.index,
                size: raw.size,
                modified: raw.modified,
                encrypted: raw.encrypted,
                name_ok,
            }),
        );
    }
}

/// Splits a raw member name into its folder parts per F40.11: `/` and `\`
/// both separate folders, empty and `.` parts are dropped (this also
/// absorbs leading separators, since they produce a leading empty part), and
/// a member with a `..` part or a drive-letter first part (`C:`) is dropped
/// entirely (returns `None`) - the zip-slip guard (Q212). Also returns
/// `None` if nothing is left after dropping empty/`.` parts.
fn split_member_name(name: &str) -> Option<Vec<String>> {
    let parts: Vec<String> = name
        .split(['/', '\\'])
        .filter(|part| !part.is_empty() && *part != ".")
        .map(str::to_string)
        .collect();
    if parts.is_empty() {
        return None;
    }
    if parts.iter().any(|part| part == "..") {
        return None;
    }
    if is_drive_prefix(&parts[0]) {
        return None;
    }
    Some(parts)
}

/// True for a bare drive letter + colon (`C:`), F40.11's drive-prefix guard.
fn is_drive_prefix(part: &str) -> bool {
    let bytes = part.as_bytes();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// True for every character Windows allows in a file name: not one of
/// `< > : " | ? *`, and not a control character (F40.11).
fn is_windows_valid_char(c: char) -> bool {
    !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*') && !c.is_control()
}

/// True for a reserved Windows device name (F40.11): `CON`, `PRN`, `AUX`,
/// `NUL`, `COM1`-`COM9` or `LPT1`-`LPT9`, matched ignoring case, with any
/// extension, and ignoring a trailing dot or space - so `con`, `NUL.txt` and
/// `com1 ` (a trailing space) all count, but `contract.txt` and `icon.png`
/// (the reserved word only as a substring of a longer base name) do not.
fn is_reserved_device_name(part: &str) -> bool {
    const RESERVED: &[&str] = &[
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    let trimmed = part.trim_end_matches(['.', ' ']);
    let base = trimmed.split('.').next().unwrap_or(trimmed);
    RESERVED
        .iter()
        .any(|reserved| reserved.eq_ignore_ascii_case(base))
}

/// True for one path part that is safe to use as a Windows file or folder
/// name: no disallowed character (F40.11) and not a reserved device name.
fn name_part_ok(part: &str) -> bool {
    part.chars().all(is_windows_valid_char) && !is_reserved_device_name(part)
}

/// Appends every segment in `parts`, in order, onto `prefix` as plain text,
/// never through `Path::join`/`PathBuf::push`. Those replace `prefix`
/// outright when a part parses as having its own Windows path prefix but no
/// root - e.g. `Path::new("s").join("C:x.txt")` gives `"C:x.txt"`, silently
/// dropping `s` - exactly the kind of name [`name_part_ok`] already rejects
/// and [`collect_plan`] must still be able to report a `rel` for (with
/// `name_ok: false`) without that `rel` losing its real parent folder when
/// it has one. Building the joined path by hand instead means the result's
/// own component parsing never re-examines a later part as if it were the
/// start of a fresh path once anything (`prefix`, or an earlier part) has
/// already been appended, so the result can only ever contain `Normal`
/// components *in that case*. When `prefix` is empty and `parts` is a
/// single element (nothing earlier to protect), this is equivalent to
/// `PathBuf::from(parts[0])`, so a drive-prefixed first part directly under
/// the item's own root (e.g. `C:x.txt`) still parses with its own `Prefix`
/// component here - see [`PlannedMember::rel`]'s doc comment for why that
/// one remaining case is harmless only because `name_ok` is already `false`
/// for it, never because `rel` itself is safe to join.
///
/// Builds the whole result in a single pass over one growing buffer, rather
/// than copying everything appended so far on every individual append - the
/// latter is what an earlier version of this function (taking one `name: &
/// str` instead of `parts: &[&str]`, called once per path segment while
/// descending) cost [`collect_plan`]: it called that version once per folder
/// *visited*, including folders that never end up in `dirs` or `files` at
/// all, each call copying the entire path built so far. On a single
/// `DEPTH`-deep chain that was O(DEPTH) work at every one of `DEPTH` levels,
/// i.e. O(DEPTH^2) overall - independently of (and in addition to) the
/// old from-scratch "does this subtree have files" walk's own quadratic
/// cost [`compute_has_files`] fixes by caching `has_files`.
/// `collect_plan` now defers building any `PathBuf` at all until it
/// actually has something to store (one `dirs` or `files` entry), calling
/// this once per such entry (with every segment from `dir` down to that
/// entry, collected along the way at no extra cost) instead of once per
/// folder visited - see `collect_plan`'s own doc comment for the traversal
/// change that makes that possible.
fn join_rel(prefix: &Path, parts: &[&str]) -> PathBuf {
    let mut buf = prefix.as_os_str().to_os_string();
    for part in parts {
        if buf.is_empty() {
            buf.push(part);
        } else {
            buf.push(std::path::MAIN_SEPARATOR_STR);
            buf.push(part);
        }
    }
    PathBuf::from(buf)
}

fn insert_member(root: &mut DirNode, parts: &[String], raw: &RawMember) {
    let (dirs, leaf) = parts.split_at(parts.len() - 1);
    let mut dir = root;
    for part in dirs {
        dir = dir.ensure_child_dir(part);
    }
    let leaf_name = &leaf[0];
    if raw.is_dir {
        dir.insert_dir_leaf(leaf_name, raw.modified);
    } else {
        // A file's own `name_ok` is about *its* leaf name only - never about
        // any ancestor folder's name. A folder above it (even one outside
        // the planned root's `rel`, or one that itself fails this check) is
        // a separate concern that `collect_plan` already handles on its own
        // terms (excluding the whole unsafe-named subtree); it must not also
        // poison every file nested under it with a `false` it didn't earn.
        dir.insert_file_leaf(leaf_name, raw, name_part_ok(leaf_name));
    }
}

/// True if `dir` needs its own [`ExtractItem::dirs`] entry: it holds no file
/// anywhere beneath it that `collect_plan` will genuinely extract, *and* it
/// is the deepest such point on its own branch (it has no
/// [`name_part_ok`] folder child of its own - see this function's own doc
/// history below for why that second part matters, and for why checking only
/// the first, on its own, reintroduces the O(depth^2) MAJOR described there).
///
/// "Holds no file" (the `!has_files` half) excludes two kinds of file, for
/// the same underlying reason - `collect_plan` will never actually write
/// them, so their mere presence must not hide a folder that otherwise needs
/// its own `dirs` entry:
/// - a file sitting under a subfolder whose own name fails
///   [`name_part_ok`]: that subfolder (and everything beneath it) is
///   excluded from `dirs`/`files` by `collect_plan` itself;
/// - a file whose own leaf name fails [`name_part_ok`] (its `name_ok` is
///   `false`): T183's extraction refuses it at once (F40.12) and never
///   writes it, even though `collect_plan` still lists it in `files` for
///   that per-file error to be reported.
///
/// Ignoring either would make a perfectly safe, legitimately non-empty
/// folder whose *only* descendants happen to be unsafe-named (as a folder or
/// as a file) look "has files" and get skipped from `dirs` entirely, even
/// though nothing will ever create it on disk.
///
/// An *encrypted* file is deliberately not given the same treatment here,
/// even though T183's extraction similarly refuses it at once without
/// writing it (DESIGN.md 5.20 "Extraction"): T180 has no real backend that
/// ever sets `RawMember::encrypted` to `true`, so there is nothing yet to
/// exercise that case against, and the right place to decide how planning
/// should treat an encrypted-only folder is alongside whichever of
/// T181/T182/T183 first wires in real encryption detection - not as a
/// speculative change here with no real producer to test it.
///
/// Two rounds of cost fix are behind this function's own two checks:
/// - `has_files` itself used to be recomputed by walking `dir`'s whole
///   remaining subtree from scratch on every call (iteratively, via a
///   worklist, to avoid a stack overflow), which made a single `plan()` call
///   O(n * depth) overall - `collect_plan` calls this once per folder it
///   visits, and each call re-walked everything below that folder again.
///   [`compute_has_files`] now computes `has_files` for every [`DirNode`]
///   exactly once, bottom-up, right after [`ArchiveIndex::from_members`]
///   finishes building the tree (which is read-only from that point on, so
///   the cached value can never go stale) - so reading it here is O(1).
/// - Even after that fix, *emitting* a `dirs` entry for every folder with
///   `has_files == false` (one per ancestor level, not just the deepest)
///   left `dirs` itself - not just the time to build it - O(depth^2) for a
///   chain of nested empty folders, since each entry's own `rel` is rebuilt
///   one path segment at a time: a single crafted Zip member name (well
///   within Zip's own per-entry name-length limit) can encode tens of
///   thousands of nested empty folders, which then produced that many
///   separate `dirs` entries, together totalling far more memory than the
///   archive itself ever needed to describe. The second check below (`dir`
///   has no [`name_part_ok`] `Dir` child of its own) rules this out: it only
///   ever examines `dir`'s own *direct* children (never descends further),
///   so across one whole [`collect_plan`] walk every child edge is examined
///   this way at most once - O(n) overall, not O(n * depth) - while still
///   only emitting one `dirs` entry per all-empty *branch* rather than one
///   per *level*, since any folder with such a child is, by induction (its
///   own `has_files` must also be `false` for that child to matter here),
///   covered by that child's own entry lower down instead - a recursive
///   directory create (T183) on that deeper entry brings every missing
///   parent, including this one, along for free.
fn needs_own_dirs_entry(dir: &DirNode) -> bool {
    !dir.has_files
        && !dir
            .children
            .iter()
            .any(|(name, node)| matches!(node, Node::Dir(_)) && name_part_ok(name))
}

/// Computes every [`DirNode`]'s own `has_files` field in the tree rooted at
/// `root`, bottom-up, in a single O(n) pass (`n` = the number of nodes in the
/// tree) - called exactly once, from [`ArchiveIndex::from_members`], right
/// after the tree is fully built. `has_files` must end up identical to what a
/// from-scratch walk of that same `DirNode`'s subtree would have found,
/// computed here as: `true` if the
/// folder has any direct file child with `name_ok == true`, or any direct
/// `Dir` child that itself passes [`name_part_ok`] and whose own
/// (already-computed) `has_files` is `true`. [`needs_own_dirs_entry`] builds
/// on this cached field (plus one extra, uncached check of its own) to decide
/// which folders need their own [`ExtractItem::dirs`] entry - see that
/// function's own doc comment.
///
/// This cannot be a plain recursive post-order walk (process every child
/// before its parent): recursion depth would equal the archive's own
/// folder-nesting depth, which is untrusted and can be made arbitrarily deep,
/// exactly the stack-overflow risk `collect_plan`/`compute_has_files`'s own
/// iterative design and [`DirNode`]'s `Drop` impl already exist to avoid
/// elsewhere in this module. A plain worklist (as those two use) doesn't work
/// here either, though, because *this* walk needs to mutate a node only after
/// all of its children have already been visited and their results folded
/// in, unlike a plain preorder worklist, which visits parents before
/// children.
///
/// Instead, each folder's children are temporarily moved out of it onto a
/// heap-allocated stack of frames (so recursion depth, and therefore native
/// stack usage, stays at one frame regardless of tree depth), processed
/// (recursing into any further `Dir` children by pushing more frames), and
/// then moved back in as each frame finishes - a manual, heap-stack-based
/// version of "build the result bottom-up, child before parent" that a
/// recursive function gets for free from the call stack. Each node is moved
/// at most twice (out of its original parent, back into its rebuilt one) and
/// visited exactly once, so the whole pass is O(n), not O(n * depth).
fn compute_has_files(root: &mut DirNode) {
    /// One folder mid-reconstruction: its own fields (besides `children`,
    /// which is being rebuilt piece by piece in `finished_children`), the
    /// key this folder is stored under in its parent (`None` for `root`,
    /// which has no parent), the dir children not yet processed, and the
    /// `has_files` value accumulated so far from file children (counted
    /// immediately) and already-finished dir children (folded in as each one
    /// completes).
    struct Frame {
        explicit: bool,
        modified: Option<SystemTime>,
        order: Vec<String>,
        name_in_parent: Option<String>,
        finished_children: HashMap<String, Node>,
        pending_dirs: Vec<(String, DirNode)>,
        has_files: bool,
    }

    /// Splits `dir`'s children into "ready now" (file children, moved
    /// straight into `finished_children`, folding their `name_ok` into
    /// `has_files` immediately) and "needs its own frame" (dir children,
    /// moved into `pending_dirs` to be pushed as frames of their own).
    ///
    /// `dir`'s `children`/`order` are lifted out via `mem::take` rather than
    /// destructured by value, since `DirNode` implements `Drop` (to stay
    /// stack-overflow-safe on its own deep-drop path - see that impl's doc
    /// comment) and a type with a `Drop` impl can't have its fields moved out
    /// of it directly. `dir` itself is then simply dropped at the end of this
    /// function with both fields already emptied, so that drop does no real
    /// work (no recursion, nothing left to drain).
    fn start_frame(mut dir: DirNode, name_in_parent: Option<String>) -> Frame {
        let children = std::mem::take(&mut dir.children);
        let order = std::mem::take(&mut dir.order);
        let explicit = dir.explicit;
        let modified = dir.modified;

        let mut finished_children = HashMap::with_capacity(children.len());
        let mut pending_dirs = Vec::new();
        let mut has_files = false;
        for (name, node) in children {
            match node {
                Node::File(file) => {
                    if file.name_ok {
                        has_files = true;
                    }
                    finished_children.insert(name, Node::File(file));
                }
                Node::Dir(sub) => pending_dirs.push((name, sub)),
            }
        }
        Frame {
            explicit,
            modified,
            order,
            name_in_parent,
            finished_children,
            pending_dirs,
            has_files,
        }
    }

    let placeholder = std::mem::take(root);
    let mut stack: Vec<Frame> = vec![start_frame(placeholder, None)];
    loop {
        let top = stack
            .last_mut()
            .expect("stack is never empty inside the loop");
        if let Some((name, child)) = top.pending_dirs.pop() {
            stack.push(start_frame(child, Some(name)));
            continue;
        }
        // `top` has no dir children left to process, so it is fully known
        // now: rebuild it into a real `DirNode` and either hand it back to
        // `root` (it was the outermost frame) or fold it into its own
        // parent's frame (still on the stack below it).
        let finished = stack.pop().expect("just borrowed via last_mut above");
        let has_files = finished.has_files;
        let rebuilt = DirNode {
            explicit: finished.explicit,
            modified: finished.modified,
            children: finished.finished_children,
            order: finished.order,
            has_files,
        };
        match finished.name_in_parent {
            None => {
                *root = rebuilt;
                debug_assert!(stack.is_empty(), "root's frame must be the last one left");
                break;
            }
            Some(name) => {
                let parent = stack.last_mut().expect("a named frame always has a parent");
                if has_files && name_part_ok(&name) {
                    parent.has_files = true;
                }
                parent.finished_children.insert(name, Node::Dir(rebuilt));
            }
        }
    }
}

/// Fills `dirs` with one entry per all-empty branch under `dir` (F40.7's
/// "empty subfolders", leaf-only per [`needs_own_dirs_entry`] - **not** every
/// ancestor folder along the way to one), and `files` with every file under
/// it, both with paths relative to `prefix`.
///
/// A folder whose own name fails the Windows-name check (F40.11, e.g.
/// `C:evil` - a drive-prefixed name that is not the bare 2-byte `C:` the
/// zip-slip guard in [`split_member_name`] already drops, since that only
/// catches a *first* part, not a deeper one) is skipped entirely: it is
/// never added to `dirs`, and its subtree is never descended into either.
/// This matters beyond just not listing the bad name - `Path::join` on
/// Windows *replaces* the whole path when joined with a drive-prefixed part
/// like `C:evil` rather than appending to it, so creating that folder (or
/// anything under it) during extraction could otherwise land outside the
/// target folder entirely, the same hole F40.11's zip-slip guard closes for
/// a member's *first* path part. Its files still carry their own per-file
/// `name_ok` (set at insert time), but that is moot here since none of them
/// are ever collected once the folder itself is excluded.
fn collect_plan<'a>(
    dir: &'a DirNode,
    prefix: &Path,
    dirs: &mut Vec<PathBuf>,
    files: &mut Vec<PlannedMember>,
) {
    // Iterative rather than recursive, for the same reason
    // `compute_has_files` is (an explicit stack of frames stands in
    // for the call stack, keeping native-stack depth at one frame regardless
    // of the archive's own folder-nesting depth) - but unlike a flat
    // worklist of "whole paths built so far" (this function's own pre-fix
    // shape), frames here only ever hold a folder's *children iterator*;
    // the path from `dir` down to whichever folder is currently on top of
    // `stack` is tracked separately, in `path_stack`, as borrowed name
    // segments (no copying) pushed when descending into a `Dir` child and
    // popped when that child's own frame is fully drained. A `PathBuf` is
    // only ever materialized (via `join_rel`, which is itself a single
    // O(depth) pass, not a loop of O(depth) copies) at the two points that
    // actually need one: a `dirs` entry or a `files` entry - never just to
    // visit a folder on the way further down. This is what keeps the whole
    // walk O(n) (the number of nodes actually visited) rather than
    // O(n * depth): the previous shape rebuilt (via `join_rel`) a full
    // copy of the path-so-far at *every* folder visited, not just at the
    // folders that end up stored anywhere.
    //
    // A folder's own `dirs` entry (if any) is still pushed strictly before
    // its own frame is pushed onto `stack` (i.e. before any descendant can
    // be reached at all) - harmless bookkeeping order, not a correctness
    // requirement: under the leaf-only rule a folder and any of its own
    // descendants are never *both* given a `dirs` entry (see
    // `needs_own_dirs_entry`'s doc comment), so there is no "parent before
    // child" ordering left to preserve among `dirs` entries themselves.
    struct Frame<'a> {
        children: std::collections::hash_map::Iter<'a, String, Node>,
    }

    let mut path_stack: Vec<&'a str> = Vec::new();
    let mut stack: Vec<Frame<'a>> = vec![Frame {
        children: dir.children.iter(),
    }];
    while let Some(frame) = stack.last_mut() {
        match frame.children.next() {
            Some((name, node)) => match node {
                Node::File(file) => {
                    path_stack.push(name);
                    files.push(PlannedMember {
                        member: file.member,
                        rel: join_rel(prefix, &path_stack),
                        size: file.size,
                        modified: file.modified,
                        encrypted: file.encrypted,
                        name_ok: file.name_ok,
                    });
                    path_stack.pop();
                }
                Node::Dir(sub) => {
                    if !name_part_ok(name) {
                        continue;
                    }
                    path_stack.push(name);
                    if needs_own_dirs_entry(sub) {
                        dirs.push(join_rel(prefix, &path_stack));
                    }
                    // Still pushes `sub`'s own frame even when it just got a
                    // `dirs` entry: `needs_own_dirs_entry(sub)` only
                    // guarantees `sub` has no further *folder* descendants of
                    // its own (see that function's doc comment) - it may
                    // still have direct file children whose own `name_ok` is
                    // `false` (the only kind a folder with `has_files ==
                    // false` can have), which still need collecting into
                    // `files` so T183 can report their own F40.12 error.
                    stack.push(Frame {
                        children: sub.children.iter(),
                    });
                    // `path_stack`'s new entry stays pushed - it is popped
                    // once `sub`'s own frame (just pushed) is fully drained,
                    // in the `None` arm below.
                }
            },
            None => {
                // This frame has no children left, so it is done: the frame
                // below it (if any) is the one whose own `Dir` child it was,
                // and that child's `path_stack` entry (pushed when this
                // frame was created) can now be popped too. The very first
                // frame (for `dir` itself) has no corresponding `path_stack`
                // entry, since `dir` is the walk's own starting point, not
                // anyone's named child.
                let has_parent_frame = stack.len() > 1;
                stack.pop();
                if has_parent_frame {
                    path_stack.pop();
                }
            }
        }
    }
}

/// The read-only folder tree built from one archive's flat member list
/// (F40.11), plus the lookups a panel inside it needs. Wrapped in `Arc` by
/// its callers (Q209) so every panel showing a folder inside the same read
/// shares one copy.
///
/// Deliberately does not derive `Debug`: `tree`'s nesting can run to tens of
/// thousands of levels deep (an untrusted archive's own folder structure), so
/// a derived, recursive `Debug` impl would walk it exactly as deep and risk
/// the same stack overflow `DirNode`'s own `Drop` impl exists to avoid - see
/// that impl's doc comment. `impl Debug` below instead prints only
/// non-recursive summary info.
pub struct ArchiveIndex {
    pub file: PathBuf,
    pub format: ArchiveFormat,
    tree: DirNode,
}

impl std::fmt::Debug for ArchiveIndex {
    /// Summary only - `file`, `format`, and a total node count (folders plus
    /// files) computed via [`count_nodes`]'s own iterative (not recursive)
    /// walk, never `tree` itself.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArchiveIndex")
            .field("file", &self.file)
            .field("format", &self.format)
            .field("nodes", &count_nodes(&self.tree))
            .finish()
    }
}

/// The total number of nodes (folders plus files) in `dir`'s subtree,
/// including `dir` itself. Iterative rather than recursive, for the same
/// reason as [`compute_has_files`] and [`collect_plan`]: the archive's own
/// folder-nesting depth is untrusted and
/// can be made arbitrarily deep. Only used for [`ArchiveIndex`]'s `Debug`
/// impl, so it is not worth caching alongside `has_files` - unlike `plan()`,
/// formatting an `ArchiveIndex` is not expected to happen on any hot path.
fn count_nodes(dir: &DirNode) -> usize {
    let mut count = 1;
    let mut worklist: Vec<&DirNode> = vec![dir];
    while let Some(current) = worklist.pop() {
        for node in current.children.values() {
            count += 1;
            if let Node::Dir(sub) = node {
                worklist.push(sub);
            }
        }
    }
    count
}

impl ArchiveIndex {
    /// Builds the tree per F40.11: `members` not in archive order is not
    /// supported - "the first one in the archive wins" is implemented as
    /// "the first one in `members` wins", so a backend must hand its members
    /// over in archive order (which is also the order their own `index`
    /// fields imply).
    pub fn from_members(file: PathBuf, format: ArchiveFormat, members: Vec<RawMember>) -> Self {
        let mut root = DirNode::default();
        for raw in &members {
            if raw.skip {
                continue;
            }
            let Some(parts) = split_member_name(&raw.name) else {
                continue;
            };
            insert_member(&mut root, &parts, raw);
        }
        // The tree is read-only from this point on, so `has_files` can be
        // computed exactly once here and never invalidated - see
        // `compute_has_files`'s own doc comment for why this matters for
        // `plan()`'s overall cost.
        compute_has_files(&mut root);
        ArchiveIndex {
            file,
            format,
            tree: root,
        }
    }

    /// Resolves a node for `inner` (empty for the root), matching each part
    /// first by exact name, then case-insensitively (F40.4). A part that
    /// resolves to a file before the last part gives `NotFound` (matching
    /// `std::fs::metadata`'s own behaviour for a real path that walks
    /// through a file on Windows - it can't be descended into further, but
    /// that is reported as "the path doesn't exist", not "not a
    /// directory"); the file only resolves successfully, or as `NotDir`
    /// (from callers such as [`ArchiveIndex::list`]), as the very last part.
    fn resolve_node(&self, inner: &[String]) -> Result<NodeRef<'_>, InnerError> {
        let mut dir = &self.tree;
        for (i, part) in inner.iter().enumerate() {
            let (_, node) = dir.get(part).ok_or(InnerError::NotFound)?;
            let is_last = i + 1 == inner.len();
            match node {
                Node::Dir(sub) => {
                    if is_last {
                        return Ok(NodeRef::Dir(sub));
                    }
                    dir = sub;
                }
                Node::File(file) => {
                    if is_last {
                        return Ok(NodeRef::File(file));
                    }
                    return Err(InnerError::NotFound);
                }
            }
        }
        Ok(NodeRef::Dir(dir))
    }

    /// `inner` matched exactly per part, then ignoring case (F40.4) - the
    /// fallback is deterministic (see [`DirNode::get`]). `Ok` gives the parts
    /// in the archive's own spelling. A missing part anywhere gives
    /// `NotFound`; so does a file hit before the last part asked for
    /// (matching `std::fs::metadata`'s own behaviour for a real path that
    /// walks through a file on Windows, per [`Self::resolve_node`]'s doc
    /// comment) - resolving a file as the very last part is `Ok`, since
    /// `resolve` itself does not care whether the final part is a file or a
    /// folder (callers such as [`ArchiveIndex::list`] make that distinction).
    pub fn resolve(&self, inner: &[String]) -> Result<Vec<String>, InnerError> {
        let mut dir = &self.tree;
        let mut out = Vec::with_capacity(inner.len());
        for (i, part) in inner.iter().enumerate() {
            let (name, node) = dir.get(part).ok_or(InnerError::NotFound)?;
            out.push(name.to_string());
            let is_last = i + 1 == inner.len();
            match node {
                Node::Dir(sub) => dir = sub,
                Node::File(_) if !is_last => return Err(InnerError::NotFound),
                Node::File(_) => {}
            }
        }
        Ok(out)
    }

    /// Rows of the folder at `inner`, Parent row first (always, F40.3);
    /// unsorted (`apply_listing` sorts). `NotFound` if a part of `inner`
    /// doesn't exist; `NotDir` if `inner` resolves to a file instead of a
    /// folder.
    pub fn list(&self, inner: &[String]) -> Result<Vec<Entry>, InnerError> {
        let dir = match self.resolve_node(inner)? {
            NodeRef::Dir(dir) => dir,
            NodeRef::File(_) => return Err(InnerError::NotDir),
        };
        let mut rows = vec![Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }];
        for (name, node) in &dir.children {
            rows.push(match node {
                Node::Dir(sub) => Entry {
                    name: name.clone(),
                    kind: EntryKind::Dir,
                    size: 0,
                    modified: sub.modified,
                    hidden: false,
                },
                Node::File(file) => Entry {
                    name: name.clone(),
                    kind: EntryKind::File,
                    size: file.size,
                    modified: file.modified,
                    hidden: false,
                },
            });
        }
        Ok(rows)
    }

    /// F40.7: a folder item lists the deepest empty subfolder on each
    /// all-empty branch (as a relative path in `dirs` - see
    /// [`ExtractItem::dirs`]'s own doc comment for why it is *not* every
    /// ancestor level) and every file under it (in `files`, each with `rel`
    /// relative to the folder); a single file item has one `PlannedMember`
    /// with `rel == ""`. `None` for something that doesn't resolve - which
    /// includes `[..]`, since no archive member is ever named `..`
    /// ([`split_member_name`] drops any member with such a part), so
    /// looking it up always reports `NotFound`.
    ///
    /// If the item's own name (`inner`'s last part) fails the Windows-name
    /// check (F40.11), the returned `ExtractItem` has `name_ok: false` and
    /// both `dirs` and `files` empty - see [`ExtractItem::name_ok`] and
    /// [`collect_plan`].
    pub fn plan(&self, inner: &[String], source: PathBuf) -> Option<ExtractItem> {
        match self.resolve_node(inner).ok()? {
            NodeRef::File(file) => Some(ExtractItem {
                source,
                is_dir: false,
                name_ok: file.name_ok,
                dirs: Vec::new(),
                files: vec![PlannedMember {
                    member: file.member,
                    rel: PathBuf::new(),
                    size: file.size,
                    modified: file.modified,
                    encrypted: file.encrypted,
                    name_ok: file.name_ok,
                }],
            }),
            NodeRef::Dir(dir) => {
                let name_ok = inner.last().is_none_or(|last| name_part_ok(last));
                let mut dirs = Vec::new();
                let mut files = Vec::new();
                if name_ok {
                    if needs_own_dirs_entry(dir) {
                        // The item's own root is itself the deepest point of
                        // an all-empty branch (including the trivial "wholly
                        // empty folder, no children at all" case) - it needs
                        // its own `""` entry since no deeper `dirs` entry or
                        // file write will ever bring it into existence
                        // instead.
                        dirs.push(PathBuf::new());
                    }
                    collect_plan(dir, &PathBuf::new(), &mut dirs, &mut files);
                }
                Some(ExtractItem {
                    source,
                    is_dir: true,
                    name_ok,
                    dirs,
                    files,
                })
            }
        }
    }

    /// The one file at `inner`, or `None` if it's a folder or doesn't
    /// exist.
    pub fn member(&self, inner: &[String]) -> Option<PlannedMember> {
        match self.resolve_node(inner).ok()? {
            NodeRef::File(file) => Some(PlannedMember {
                member: file.member,
                rel: PathBuf::new(),
                size: file.size,
                modified: file.modified,
                encrypted: file.encrypted,
                name_ok: file.name_ok,
            }),
            NodeRef::Dir(_) => None,
        }
    }
}

/// Opens `file` read-only, reads the whole index, closes the file.
///
/// `format` dispatches to the real backend module: `zip.rs` (T181) or
/// `sevenz.rs` (T182).
pub fn read_index(file: &Path) -> Result<ArchiveIndex, ArchiveError> {
    let format = file
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(format_of_name)
        .unwrap_or(ArchiveFormat::Zip);
    let members = match format {
        ArchiveFormat::Zip => zip::read_members(file)?,
        ArchiveFormat::SevenZ => sevenz::read_members(file)?,
    };
    Ok(ArchiveIndex::from_members(
        file.to_path_buf(),
        format,
        members,
    ))
}

/// Opens `file` read-only and streams the `wanted` members in archive order.
/// `visit` gets each one's reader and returns `Ok(true)` to continue or
/// `Ok(false)` to stop. A per-member failure (unsupported method, CRC) is
/// passed to `on_error` and the stream continues when the backend can.
///
/// Shared backend contract for a `visit` call that itself returns `Err`
/// (T182's review, MAJOR 2c): whatever the cause - a destination-side
/// failure such as a full disk, a future cancellation, or anything else that
/// is not the backend's own archive-reading problem - it is passed to
/// `on_error` for that one member and the stream continues, exactly like any
/// other per-member failure; it is never returned as `extract_members`'s own
/// `Err`. Both backends (`zip.rs`, `sevenz.rs`) follow this.
///
/// `format` dispatches to the real backend module: `zip.rs` (T181) or
/// `sevenz.rs` (T182).
pub fn extract_members(
    file: &Path,
    format: ArchiveFormat,
    wanted: &BTreeSet<usize>,
    visit: &mut dyn FnMut(usize, &mut dyn Read) -> Result<bool, ArchiveError>,
    on_error: &mut dyn FnMut(usize, ArchiveError),
) -> Result<(), ArchiveError> {
    match format {
        ArchiveFormat::Zip => zip::extract_members(file, wanted, visit, on_error),
        ArchiveFormat::SevenZ => sevenz::extract_members(file, wanted, visit, on_error),
    }
}

/// F40.9: the fixed text shown when a write command (F4/F6/F7/F8) is tried
/// inside an archive.
pub fn read_only_message(archive_shown: &str) -> String {
    format!(
        "The archive \"{archive_shown}\" is read-only. Inside an archive you can only view files (F3) and copy them out (F5)."
    )
}

/// F40.9: the fixed text shown when a Copy/Move/Pack target is inside an
/// archive. `kind` picks "copy", "move" or "pack" (reusing [`OpKind::verb`],
/// the same wording `ops::validate`'s own errors use - except `pack`, which
/// `validate` itself never sees, F45.2 step 6).
pub fn copy_into_message(kind: OpKind, target_shown: &str) -> String {
    format!(
        "Cannot {} into \"{target_shown}\": the archive is read-only.",
        kind.verb()
    )
}

/// F40.13: Enter on a member named `inner.zip`/`inner.7z` inside an archive.
pub fn nested_message(name: &str) -> String {
    format!("\"{name}\" is inside another archive. Copy it out first (F5) to open it.")
}

/// F40.10: Shift+F2 with either panel's cursor on a member.
pub const COMPARE_IN_ARCHIVE_ERROR: &str =
    "Files inside an archive cannot be compared. Copy them out first (F5).";

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn some_time() -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_700_000_000)
    }

    fn member(index: usize, name: &str, is_dir: bool, size: u64) -> RawMember {
        RawMember {
            index,
            name: name.to_string(),
            is_dir,
            size,
            modified: Some(some_time()),
            encrypted: false,
            skip: false,
        }
    }

    fn entry_named<'a>(entries: &'a [Entry], name: &str) -> &'a Entry {
        entries
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("no entry named {name:?} in {entries:?}"))
    }

    // ---- F40.3's worked example --------------------------------------

    fn worked_example() -> ArchiveIndex {
        let members = vec![
            member(0, "readme.txt", false, 120),
            member(1, "docs/", true, 0),
            member(2, "docs/a.txt", false, 2_048),
            member(3, "docs/b.md", false, 300),
            member(4, "docs/img/logo.png", false, 5_000),
            member(5, "tools/run.bat", false, 40),
        ];
        ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        )
    }

    #[test]
    fn root_listing_matches_f40_3() {
        let index = worked_example();
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(root.len(), 4, "{root:?}");
        assert_eq!(
            root[0].kind,
            EntryKind::Parent,
            "the Parent row must be first, F40.3: {root:?}"
        );
        assert_eq!(entry_named(&root, "..").kind, EntryKind::Parent);

        let docs = entry_named(&root, "docs");
        assert_eq!(docs.kind, EntryKind::Dir);
        assert_eq!(docs.modified, Some(some_time()), "docs has its own entry");

        let tools = entry_named(&root, "tools");
        assert_eq!(tools.kind, EntryKind::Dir);
        assert_eq!(tools.modified, None, "tools is implied, F40.3");

        let readme = entry_named(&root, "readme.txt");
        assert_eq!(readme.kind, EntryKind::File);
        assert_eq!(readme.size, 120);
    }

    #[test]
    fn docs_listing_matches_f40_3() {
        let index = worked_example();
        let docs = index
            .list(&["docs".to_string()])
            .expect("docs must resolve");
        assert_eq!(docs.len(), 4, "{docs:?}");
        assert_eq!(
            docs[0].kind,
            EntryKind::Parent,
            "the Parent row must be first at every level, F40.3: {docs:?}"
        );
        assert_eq!(entry_named(&docs, "..").kind, EntryKind::Parent);
        assert_eq!(entry_named(&docs, "img").kind, EntryKind::Dir);
        assert_eq!(entry_named(&docs, "a.txt").size, 2_048);
        assert_eq!(entry_named(&docs, "b.md").size, 300);
    }

    #[test]
    fn resolve_is_case_insensitive_and_spells_like_the_archive() {
        let index = worked_example();
        assert_eq!(
            index.resolve(&["DOCS".to_string()]),
            Ok(vec!["docs".to_string()])
        );
    }

    #[test]
    fn case_insensitive_fallback_picks_the_first_member_order_match() {
        // An archive can legally contain both "Docs" and "docs" as separate
        // folders (F40.4 is a matching convenience, not a construction-time
        // merge). The case-insensitive fallback must then resolve "DOCS"
        // deterministically to the first one in the archive's own member
        // order ("Docs", member 0) - never to whichever one a `HashMap`'s
        // randomized iteration happens to visit first.
        let members = vec![
            member(0, "Docs/", true, 0),
            member(1, "docs/", true, 0),
            member(2, "Docs/a.txt", false, 1),
            member(3, "docs/b.txt", false, 2),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        assert_eq!(
            index.resolve(&["DOCS".to_string()]),
            Ok(vec!["Docs".to_string()])
        );
        let docs = index
            .list(&["DOCS".to_string()])
            .expect("DOCS must resolve to Docs");
        assert_eq!(entry_named(&docs, "a.txt").size, 1, "{docs:?}");
    }

    #[test]
    fn list_missing_folder_is_not_found() {
        let index = worked_example();
        assert_eq!(index.list(&["nope".to_string()]), Err(InnerError::NotFound));
    }

    #[test]
    fn list_on_a_file_is_not_dir() {
        let index = worked_example();
        assert_eq!(
            index.list(&["readme.txt".to_string()]),
            Err(InnerError::NotDir)
        );
    }

    #[test]
    fn descending_past_a_file_is_not_found_not_not_dir() {
        // The *last* part resolving to a file is `NotDir` (the test above).
        // A file hit *before* the last part is different: it matches
        // `std::fs::metadata`'s own behaviour for a real path that walks
        // through a file on Windows (`NotFound`, "the system cannot find the
        // path specified"), not `NotDir`.
        let index = worked_example();
        assert_eq!(
            index.list(&["readme.txt".to_string(), "x".to_string()]),
            Err(InnerError::NotFound)
        );
        assert_eq!(
            index.resolve(&["readme.txt".to_string(), "x".to_string()]),
            Err(InnerError::NotFound)
        );
    }

    // ---- F40.11's matrix -----------------------------------------------

    #[test]
    fn dotdot_and_drive_prefixed_members_are_dropped_entirely() {
        let members = vec![
            member(0, "../x", false, 1),
            member(1, "a/../../x", false, 1),
            member(2, "C:/x", false, 1),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(root.len(), 1, "only the Parent row: {root:?}");
    }

    #[test]
    fn leading_separator_and_backslash_separated_names_are_normalized() {
        let members = vec![
            member(0, "/lead/x.txt", false, 1),
            member(1, r"a\b\c.txt", false, 2),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        assert_eq!(
            index.resolve(&["lead".to_string(), "x.txt".to_string()]),
            Ok(vec!["lead".to_string(), "x.txt".to_string()])
        );
        assert_eq!(
            index.resolve(&["a".to_string(), "b".to_string(), "c.txt".to_string()]),
            Ok(vec!["a".to_string(), "b".to_string(), "c.txt".to_string()])
        );
    }

    #[test]
    fn dot_and_empty_parts_are_dropped() {
        let members = vec![member(0, "a/./b.txt", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        assert_eq!(
            index.resolve(&["a".to_string(), "b.txt".to_string()]),
            Ok(vec!["a".to_string(), "b.txt".to_string()])
        );
    }

    #[test]
    fn invalid_windows_name_is_listed_but_not_name_ok() {
        let members = vec![member(0, "a:b", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(entry_named(&root, "a:b").kind, EntryKind::File);
        let planned = index
            .member(&["a:b".to_string()])
            .expect("a:b must be a file");
        assert!(!planned.name_ok);
    }

    #[test]
    fn reserved_device_names_are_not_name_ok() {
        for bad in ["CON", "con.txt", "NUL", "com1", "LPT9.log", "aux "] {
            let members = vec![member(0, bad, false, 1)];
            let index = ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                ArchiveFormat::Zip,
                members,
            );
            let planned = index
                .member(&[bad.to_string()])
                .unwrap_or_else(|| panic!("{bad:?} must be a file"));
            assert!(!planned.name_ok, "{bad:?} must not be name_ok");
        }
    }

    #[test]
    fn names_that_merely_contain_a_reserved_word_stay_name_ok() {
        for ok in ["contract.txt", "icon.png"] {
            let members = vec![member(0, ok, false, 1)];
            let index = ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                ArchiveFormat::Zip,
                members,
            );
            let planned = index
                .member(&[ok.to_string()])
                .unwrap_or_else(|| panic!("{ok:?} must be a file"));
            assert!(planned.name_ok, "{ok:?} must stay name_ok");
        }
    }

    #[test]
    fn reserved_device_name_look_alikes_are_not_reserved() {
        // Independent-pass negative coverage flagged (as an accepted,
        // non-blocking gap) by the last review round: `NULL` is not `NUL`,
        // and `COM0`/`COM10`/`LPT0` are outside the reserved `COM1`-`COM9`/
        // `LPT1`-`LPT9` ranges, so none of these may be flagged unsafe.
        for ok in ["NULL", "COM0", "COM10", "LPT0", "COM0.txt", "COM10.txt"] {
            let members = vec![member(0, ok, false, 1)];
            let index = ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                ArchiveFormat::Zip,
                members,
            );
            let planned = index
                .member(&[ok.to_string()])
                .unwrap_or_else(|| panic!("{ok:?} must be a file"));
            assert!(
                planned.name_ok,
                "{ok:?} looks like a reserved device name but is not one, \
                 and must stay name_ok"
            );
        }
    }

    #[test]
    fn a_control_character_in_a_name_is_not_name_ok() {
        // F40.11 also disallows control characters, not just the seven
        // punctuation characters - exercised separately from the `a:b` case
        // above, since no existing test used a control byte.
        let bad = "bad\u{0007}bell.txt";
        let members = vec![member(0, bad, false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let planned = index
            .member(&[bad.to_string()])
            .expect("must still be listed as a file");
        assert!(!planned.name_ok, "a control character must not be name_ok");
    }

    #[test]
    fn duplicate_path_first_member_wins() {
        let members = vec![
            member(0, "dup.txt", false, 10),
            member(1, "dup.txt", false, 20),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let planned = index
            .member(&["dup.txt".to_string()])
            .expect("dup.txt must be a file");
        assert_eq!(planned.member, 0);
        assert_eq!(planned.size, 10);
    }

    #[test]
    fn folder_wins_over_file_at_the_same_path_file_first() {
        let members = vec![member(0, "x", false, 1), member(1, "x/", true, 0)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(entry_named(&root, "x").kind, EntryKind::Dir);
        assert_eq!(index.member(&["x".to_string()]), None);
    }

    #[test]
    fn folder_wins_over_file_at_the_same_path_folder_first() {
        let members = vec![member(0, "x/", true, 0), member(1, "x", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(entry_named(&root, "x").kind, EntryKind::Dir);
        assert_eq!(index.member(&["x".to_string()]), None);
    }

    #[test]
    fn implied_folder_replaces_an_earlier_file_entry() {
        // `x` is a file first, then `x/y.txt` implies `x` is a folder - the
        // reverse ordering of the two tests above (there the clash is an
        // explicit directory entry; here it's only implied by a deeper
        // member's path, going through `DirNode::ensure_child_dir` rather
        // than `insert_dir_leaf`). Folder still wins either way (F40.11).
        let members = vec![member(0, "x", false, 1), member(1, "x/y.txt", false, 2)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(entry_named(&root, "x").kind, EntryKind::Dir);
        assert_eq!(index.member(&["x".to_string()]), None);
        assert_eq!(
            entry_named(&index.list(&["x".to_string()]).unwrap(), "y.txt").size,
            2
        );
    }

    #[test]
    fn skip_member_is_never_listed() {
        let mut secret = member(0, "secret.txt", false, 1);
        secret.skip = true;
        let members = vec![secret];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(root.len(), 1, "only the Parent row: {root:?}");
        assert_eq!(index.member(&["secret.txt".to_string()]), None);
    }

    // ---- plan() ----------------------------------------------------------

    /// Every path `plan()` ever puts in an `ExtractItem::dirs`: relative, no
    /// `Prefix` component, and no part that fails the Windows-name check -
    /// the invariant the zip-slip-equivalent fix (F40.11) exists to uphold.
    fn assert_dir_is_extraction_safe(path: &Path) {
        assert!(path.is_relative(), "{path:?} must be relative");
        for component in path.components() {
            match component {
                std::path::Component::Prefix(_) => {
                    panic!("{path:?} must carry no Prefix component")
                }
                std::path::Component::Normal(part) => {
                    let part = part.to_str().expect("test paths are valid UTF-8");
                    assert!(name_part_ok(part), "{path:?} has an unsafe part {part:?}");
                }
                _ => {}
            }
        }
    }

    #[test]
    fn plan_for_a_folder_lists_its_files_and_empty_subfolders() {
        let members = vec![
            member(0, "docs/a.txt", false, 2_048),
            member(1, "docs/b.md", false, 300),
            member(2, "docs/img/logo.png", false, 5_000),
            member(3, "docs/empty/", true, 0),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\docs");
        let item = index
            .plan(&["docs".to_string()], source.clone())
            .expect("docs must plan");
        assert_eq!(item.source, source);
        assert!(item.is_dir);
        assert!(item.name_ok);
        assert_eq!(item.dirs, vec![PathBuf::from("empty")]);
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
        }

        let mut rels: Vec<_> = item.files.iter().map(|f| f.rel.clone()).collect();
        rels.sort();
        assert_eq!(
            rels,
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.md"),
                PathBuf::from("img").join("logo.png"),
            ]
        );
    }

    #[test]
    fn plan_for_a_wholly_empty_folder_creates_its_own_root() {
        let members = vec![member(0, "empty/", true, 0)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\empty");
        let item = index
            .plan(&["empty".to_string()], source.clone())
            .expect("empty must plan");
        assert!(item.is_dir);
        assert!(item.name_ok);
        assert_eq!(item.dirs, vec![PathBuf::new()]);
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
        }
        assert!(item.files.is_empty());
    }

    #[test]
    fn plan_for_a_single_file_has_an_empty_rel() {
        let members = vec![member(0, "readme.txt", false, 120)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\readme.txt");
        let item = index
            .plan(&["readme.txt".to_string()], source.clone())
            .expect("readme.txt must plan");
        assert_eq!(item.source, source);
        assert!(!item.is_dir);
        assert!(item.name_ok);
        assert!(item.dirs.is_empty());
        assert_eq!(item.files.len(), 1);
        assert_eq!(item.files[0].rel, PathBuf::new());
        assert_eq!(item.files[0].size, 120);
    }

    #[test]
    fn plan_returns_none_for_parent_row_and_unresolved_paths() {
        let index = worked_example();
        assert_eq!(index.plan(&["..".to_string()], PathBuf::new()), None);
        assert_eq!(index.plan(&["nope".to_string()], PathBuf::new()), None);
    }

    #[test]
    fn plan_never_creates_a_folder_whose_own_name_is_unsafe() {
        // `a/C:evil` is a deeper, drive-prefixed folder name - not caught by
        // the first-part zip-slip guard in `split_member_name` (which only
        // drops a member whose *first* part is a bare 2-byte drive prefix),
        // but still dangerous: `Path::join` on Windows replaces the whole
        // path when joined with a part like `C:evil`. `collect_plan` must
        // exclude it (and everything nested under it) from `dirs`/`files`.
        let members = vec![
            member(0, "a/C:evil/", true, 0),
            member(1, "a/C:evil/f.txt", false, 1),
            member(2, "a/x.txt", false, 2),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\a");
        let item = index
            .plan(&["a".to_string()], source.clone())
            .expect("a must plan");
        assert!(item.name_ok);
        assert!(
            !item
                .dirs
                .iter()
                .any(|d| d.to_string_lossy().contains("evil")),
            "{:?}",
            item.dirs
        );
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
        }
        assert!(
            !item
                .files
                .iter()
                .any(|f| f.rel.to_string_lossy().contains("evil")),
            "{:?}",
            item.files
        );
        let rels: Vec<_> = item.files.iter().map(|f| f.rel.clone()).collect();
        assert_eq!(rels, vec![PathBuf::from("x.txt")]);
    }

    #[test]
    fn plan_on_a_top_level_item_with_an_unsafe_own_name_is_empty() {
        // Not caught by `split_member_name` either, for the same reason as
        // above - "C:top" is longer than the bare 2-byte drive prefix the
        // zip-slip guard matches. The item's own name is unsafe, so nothing
        // under it may be planned (its own folder could never be created in
        // the right place to begin with).
        let members = vec![member(0, "C:top/f.txt", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\C:top");
        let item = index
            .plan(&["C:top".to_string()], source.clone())
            .expect("C:top must still resolve for browsing purposes");
        assert!(!item.name_ok);
        assert!(item.dirs.is_empty(), "{:?}", item.dirs);
        assert!(item.files.is_empty(), "{:?}", item.files);
    }

    #[test]
    fn subtree_has_files_ignores_descendants_excluded_by_an_unsafe_folder_name() {
        // `b` is a safe-named folder whose only descendant file sits under an
        // unsafe-named subfolder (`C:evil`), which `collect_plan` already
        // excludes from `dirs`/`files` (round-1's MAJOR fix). `has_files`
        // must agree that `b` "has no files" for planning purposes, and `b`
        // has no safe-named dir child of its own (its only child, `C:evil`,
        // is unsafe), so `b` itself still gets its own `dirs` entry instead
        // of silently vanishing because nothing will ever write inside it.
        let members = vec![
            member(0, "a/b/C:evil/f.txt", false, 1),
            member(1, "a/k.txt", false, 2),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\a");
        let item = index.plan(&["a".to_string()], source).expect("a must plan");
        assert_eq!(
            item.dirs,
            vec![PathBuf::from("b")],
            "b must still get a dirs entry even though its only descendant \
             file is excluded as unsafe: {:?}",
            item.dirs
        );
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
        }
        let rels: Vec<_> = item.files.iter().map(|f| f.rel.clone()).collect();
        assert_eq!(rels, vec![PathBuf::from("k.txt")]);
    }

    #[test]
    fn subtree_has_files_ignores_a_file_with_an_unsafe_own_name() {
        // `s` is a safe-named folder whose only content is `a:b`, a file
        // whose own leaf name fails the Windows-name check. `collect_plan`
        // still lists `a:b` in `files` (with `name_ok: false`, for its
        // per-file F40.12 error), but T183 never writes it - so `s` itself
        // must still get its own `dirs` entry, exactly like the already-
        // fixed unsafe-*folder*-name case above, or it would never be
        // created even though a normal copy would create `s` and only fail
        // to write the one bad file inside it.
        let members = vec![member(0, "a/s/a:b", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\a");
        let item = index.plan(&["a".to_string()], source).expect("a must plan");
        assert_eq!(
            item.dirs,
            vec![PathBuf::from("s")],
            "s must still get a dirs entry even though its only content is \
             a file with an unsafe own name: {:?}",
            item.dirs
        );
        // `a` itself (the item's own root) also has no genuinely extractable
        // file anywhere beneath it (its only descendant is the unsafe-named
        // `a:b`), but unlike a wholly-empty folder with no children at all,
        // `a` has one safe-named dir child (`s`) - and `s` already got its
        // own `dirs` entry above, per the leaf-only rule (T180 review round
        // 3's MAJOR fix): `a` must NOT also get a redundant `PathBuf::new()`
        // entry, since T183 creates `s` with a recursive directory create,
        // which brings `a` into existence for free. (It would be harmless
        // either way, since the item's destination root is always created
        // separately by `extract_job` regardless of `dirs` - F3.8 merges
        // into an existing folder either way - but the leaf-only contract
        // means it must not appear here.)
        assert!(
            !item.dirs.contains(&PathBuf::new()),
            "a's own root must not get a redundant entry once s already \
             covers it: {:?}",
            item.dirs
        );
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
        }
        assert_eq!(item.files.len(), 1, "{:?}", item.files);
        // Built via `join_rel`, not `Path::join` (which would replace `s`
        // outright here - the very pitfall `join_rel` exists to avoid, see
        // its own doc comment).
        assert_eq!(item.files[0].rel, join_rel(Path::new("s"), &["a:b"]));
        assert!(!item.files[0].name_ok);
    }

    #[test]
    fn file_name_ok_is_its_own_leaf_name_not_its_whole_path() {
        // `C:top` is itself unsafe-named but sits *above* the planned root
        // (`C:top/sub`), so it's outside `sub`'s own `rel` - round-1's fix
        // already guarantees every part of `rel` itself is safe for the
        // top-level item. `f.txt`'s own `name_ok` must come from its own
        // leaf name alone, not from re-checking `C:top` as if it were part
        // of this file's path.
        let members = vec![member(0, "C:top/sub/f.txt", false, 10)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\C:top\sub");
        let item = index
            .plan(&["C:top".to_string(), "sub".to_string()], source)
            .expect("C:top/sub must plan");
        assert!(item.name_ok, "sub's own name is safe");
        assert_eq!(item.files.len(), 1, "{:?}", item.files);
        assert!(
            item.files[0].name_ok,
            "f.txt's own leaf name is safe, regardless of the unsafe C:top \
             ancestor above rel: {:?}",
            item.files[0]
        );
    }

    #[test]
    fn an_unsafe_file_leaf_keeps_its_parent_in_rel_instead_of_being_replaced() {
        // `Path::join`/`PathBuf::push` on Windows replace the whole path
        // outright when the pushed fragment parses as having its own prefix
        // but no root (like `C:x.txt`) - losing `s` entirely and giving a
        // bare, drive-rooted `rel`. `collect_plan` must build `rel` so this
        // file still genuinely represents "under s", with no `Prefix`
        // component at all.
        let members = vec![member(0, "a/s/C:x.txt", false, 5)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\a");
        let item = index.plan(&["a".to_string()], source).expect("a must plan");
        assert_eq!(item.files.len(), 1, "{:?}", item.files);
        let rel = &item.files[0].rel;
        assert!(
            !rel.components()
                .any(|c| matches!(c, std::path::Component::Prefix(_))),
            "{rel:?} must carry no Prefix component"
        );
        let parts: Vec<_> = rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        assert_eq!(
            parts,
            vec!["s".to_string(), "C:x.txt".to_string()],
            "rel must keep its real parent `s`, not be replaced outright: {rel:?}"
        );
        assert!(!item.files[0].name_ok);
    }

    #[cfg(windows)]
    #[test]
    fn an_unsafe_file_leaf_directly_under_the_root_can_still_parse_with_a_prefix() {
        // Known, accepted exception (see `PlannedMember::rel`'s and
        // `join_rel`'s doc comments): when the file sits directly under the
        // item's own root, `join_rel` is called with an *empty* prefix and a
        // single-segment `parts`, so there is no real parent path for it to
        // protect - the result is equivalent to `PathBuf::from(parts[0])`
        // verbatim, and a drive-prefixed name like `C:x.txt` then does parse
        // with a `Prefix` component. This is only harmless because
        // `name_ok` is already `false` for it; it must never be joined onto
        // a destination path.
        let members = vec![member(0, "a/C:x.txt", false, 5)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let source = PathBuf::from(r"C:\dl\pack.zip\a");
        let item = index.plan(&["a".to_string()], source).expect("a must plan");
        assert_eq!(item.files.len(), 1, "{:?}", item.files);
        let rel = &item.files[0].rel;
        assert_eq!(rel, &PathBuf::from("C:x.txt"));
        assert!(
            rel.components()
                .any(|c| matches!(c, std::path::Component::Prefix(_))),
            "{rel:?} is the one documented exception that does parse with a \
             Prefix component, precisely because there is no parent to \
             protect here"
        );
        assert!(
            !item.files[0].name_ok,
            "the only reason this Prefix-parsing rel is harmless"
        );
    }

    // ---- independent tester pass: more path-safety edge cases -------

    #[test]
    fn mixed_separator_dotdot_variants_are_all_dropped() {
        // Forward-slash-only, backslash-only and mixed separators, each
        // hiding a `..` part, must all be dropped exactly like the plain
        // `../x` case - the split on `['/', '\\']` must not let a mixed
        // separator sequence dodge the `..`-part check.
        let members = vec![
            member(0, "a/..\\../x", false, 1),
            member(1, "a\\../x", false, 1),
            member(2, "a\\..\\x", false, 1),
            member(3, "a/./..\\b/x", false, 1),
            member(4, "..\\x", false, 1),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(
            root.len(),
            1,
            "every member above must be dropped entirely, leaving only the \
             Parent row: {root:?}"
        );
    }

    #[test]
    fn lowercase_drive_prefix_is_also_dropped() {
        // The existing F40.11 test only covers an uppercase `C:/x`; the
        // guard must not be case-sensitive about the drive letter itself.
        let members = vec![member(0, "c:/x", false, 1)];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(root.len(), 1, "{root:?}");
    }

    #[test]
    fn names_that_normalize_to_nothing_vanish_entirely() {
        // A member whose name is only separators and/or `.` parts must not
        // create any entry at all - not even a weird empty-named row - once
        // every part has been dropped.
        let members = vec![
            member(0, "/", false, 1),
            member(1, "///", false, 1),
            member(2, ".", false, 1),
            member(3, "./.", false, 1),
            member(4, "\\\\", false, 1),
            member(5, "\\.\\", true, 0),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        assert_eq!(
            root.len(),
            1,
            "a name with nothing left after normalizing must vanish \
             entirely, not create any entry: {root:?}"
        );
    }

    #[test]
    fn unicode_lookalikes_of_dotdot_and_drive_are_literal_names() {
        // Fullwidth variants of `.` and `:` (U+FF0E, U+FF1A) are distinct
        // Unicode code points, not the ASCII characters Windows itself
        // treats specially - they must stay literal, ordinary name parts,
        // never interpreted as `..` or a drive prefix, and (since the
        // fullwidth colon is not one of F40.11's seven disallowed ASCII
        // characters) the member must also stay `name_ok`.
        let members = vec![
            member(0, "．．/x.txt", false, 1),  // fullwidth ".."
            member(1, "C：evil.txt", false, 1), // fullwidth ":"
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        // Parent row + the "．．" folder + the "C：evil.txt" file = 3.
        assert_eq!(root.len(), 3, "{root:?}");
        assert_eq!(entry_named(&root, "．．").kind, EntryKind::Dir);
        let planned = index
            .member(&["C：evil.txt".to_string()])
            .expect("must be a file");
        assert!(
            planned.name_ok,
            "a fullwidth colon is not the ASCII drive separator or an \
             ASCII-disallowed character"
        );

        // And it must not have been dropped as a drive-prefixed first part
        // either - `is_drive_prefix` must only match the literal 2-byte
        // ASCII pattern.
        let inner = index
            .list(&["．．".to_string()])
            .expect("the fullwidth-dot folder must resolve, not be dropped");
        assert_eq!(entry_named(&inner, "x.txt").size, 1);
    }

    #[test]
    fn drive_letter_appearing_after_a_non_drive_first_part_is_blocked_by_the_char_check() {
        // Attempts to smuggle a drive-looking segment past the guard - which
        // only inspects a member's *first* part - by putting something else
        // first. Each must still end up unsafe enough that planning never
        // creates anything on disk from inside it: the offending ancestor
        // segment itself fails `name_part_ok` (the bare "C:" contains ':';
        // the literal "?" segment, mimicking `\\?\C:\...`, contains '?'), so
        // `collect_plan` never descends into it at all.
        let members = vec![
            member(0, "a/C:/evil.txt", false, 1),
            member(1, "?/C:/evil2.txt", false, 1),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        assert!(item.name_ok);
        for dir in &item.dirs {
            assert_dir_is_extraction_safe(dir);
            assert!(!dir.to_string_lossy().contains("evil"), "{:?}", item.dirs);
        }
        assert!(
            !item
                .files
                .iter()
                .any(|f| f.rel.to_string_lossy().contains("evil")),
            "neither unsafe subtree may be collected at all: {:?}",
            item.files
        );
    }

    #[test]
    fn extremely_long_names_round_trip_without_truncation() {
        // A long safe name must come back intact (no hidden length limit
        // reinterprets it), and a long name with a disallowed character
        // buried deep inside it must still be caught - not silently
        // accepted because some prefix got truncated away before the check.
        let long_name = "a".repeat(300);
        let long_bad_name = format!("{}:bad", "b".repeat(300));
        let members = vec![
            member(0, &format!("dir/{long_name}.txt"), false, 42),
            member(1, &long_bad_name, false, 1),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let dir = index.list(&["dir".to_string()]).expect("dir must resolve");
        let full = format!("{long_name}.txt");
        let entry = entry_named(&dir, &full);
        assert_eq!(entry.size, 42);

        let root = index.list(&[]).expect("root must resolve");
        let bad_entry = entry_named(&root, &long_bad_name);
        assert_eq!(bad_entry.kind, EntryKind::File);
        let planned = index
            .member(std::slice::from_ref(&long_bad_name))
            .expect("must be a file");
        assert!(
            !planned.name_ok,
            "a disallowed character far inside a long name must still be \
             caught"
        );
    }

    // ---- has_files caching vs. the pre-fix definition -------------------

    /// A small, deterministic xorshift64 PRNG (no new dependency needed just
    /// for test-only randomness) used to build varied, reproducible random
    /// archive shapes below.
    struct Xorshift(u64);

    impl Xorshift {
        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn next_range(&mut self, n: usize) -> usize {
            (self.next_u64() % n as u64) as usize
        }
    }

    /// The *pre-fix* definition of "does this subtree have any extractable
    /// file", word-for-word what an earlier implementation recomputed from
    /// scratch on every call before this round cached it as
    /// `DirNode::has_files` (see `compute_has_files`'s doc comment): a plain
    /// recursive walk, re-done from scratch for every `DirNode` it's asked
    /// about. Deliberately kept recursive (not the iterative/worklist style
    /// the real, production `compute_has_files` uses) since this is only
    /// ever called
    /// on small, randomly-generated trees below, nowhere near deep enough to
    /// overflow a stack - its entire purpose is to be an obviously-correct,
    /// independent reference to check `has_files` against, not to be fast or
    /// stack-safe itself.
    fn naive_subtree_has_files(dir: &DirNode) -> bool {
        for (name, node) in &dir.children {
            match node {
                Node::File(file) => {
                    if file.name_ok {
                        return true;
                    }
                }
                Node::Dir(sub) => {
                    if name_part_ok(name) && naive_subtree_has_files(sub) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// Calls `f` with every `DirNode` in `dir`'s subtree, including `dir`
    /// itself. Recursive, for the same "small trees only" reason as
    /// `naive_subtree_has_files` above.
    fn for_each_dir<'a>(dir: &'a DirNode, f: &mut impl FnMut(&'a DirNode)) {
        f(dir);
        for node in dir.children.values() {
            if let Node::Dir(sub) = node {
                for_each_dir(sub, f);
            }
        }
    }

    /// Builds a random, varied member list: random nesting depth, a mix of
    /// explicit directory entries and implied ones, and a mix of
    /// `name_part_ok` and not-`name_part_ok` segments (so both the "counts"
    /// and "excluded, don't count" branches of `has_files`'s definition get
    /// exercised), with repeated segment names so paths collide and reuse
    /// folders the way a real archive's would.
    fn random_members(rng: &mut Xorshift, count: usize) -> Vec<RawMember> {
        // A mix of ordinary safe names and ones that fail `name_part_ok`
        // (a colon, a reserved device name) so excluded subtrees are
        // actually exercised, not just safe ones.
        const SEGMENTS: &[&str] = &["a", "b", "c", "bad:seg", "CON", "d", "e"];
        let mut members = Vec::with_capacity(count);
        for i in 0..count {
            let depth = 1 + rng.next_range(5);
            let parts: Vec<&str> = (0..depth)
                .map(|_| SEGMENTS[rng.next_range(SEGMENTS.len())])
                .collect();
            let is_dir = rng.next_range(4) == 0;
            let joined = parts.join("/");
            let name = if is_dir { format!("{joined}/") } else { joined };
            members.push(member(i, &name, is_dir, 1));
        }
        members
    }

    #[test]
    fn has_files_cache_matches_naive_recursive_definition_on_random_trees() {
        // Direct equivalence check for this round's MAJOR fix: `has_files`
        // (computed once, bottom-up, by `compute_has_files`) must agree with
        // `naive_subtree_has_files`'s from-scratch walk - the exact
        // computation an earlier implementation redid from scratch on every
        // call, before this round cached it as `DirNode::has_files` - for
        // every `DirNode` in a tree, not just the ones the
        // existing hand-picked example tests happen to cover. Run across
        // many different random, varied tree shapes (different seeds, sizes)
        // for broader coverage than any one fixed example could give.
        for seed in 1..=30u64 {
            let mut rng = Xorshift(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1);
            let count = 20 + rng.next_range(80);
            let members = random_members(&mut rng, count);
            let index = ArchiveIndex::from_members(
                PathBuf::from(r"C:\dl\pack.zip"),
                ArchiveFormat::Zip,
                members,
            );
            let mut checked = 0usize;
            for_each_dir(&index.tree, &mut |dir| {
                checked += 1;
                assert_eq!(
                    dir.has_files,
                    naive_subtree_has_files(dir),
                    "seed {seed}: cached has_files disagrees with the \
                     pre-fix recursive definition for some folder"
                );
            });
            assert!(checked > 0, "seed {seed}: must visit at least the root");
        }
    }

    #[test]
    fn very_deeply_nested_chain_plans_quickly_and_without_crashing() {
        // This used to document a real bug: plan()'s recursion
        // (collect_plan, and the earlier, from-scratch "does this subtree
        // have files" walk that became `compute_has_files`) overflowed the
        // thread stack on a sufficiently deeply nested archive and aborted
        // the whole process (STATUS_STACK_OVERFLOW, not a catchable panic) -
        // see the tester's report for T180. Measured bisection found the
        // threshold between 2200 (survived) and 2400 (crashed) levels on a
        // default ~2 MiB test-thread stack. Both `collect_plan` and (as of
        // the current round) that "does this subtree have files" walk are
        // iterative/O(1)-per-call rather than recursive, so native recursion
        // depth no longer tracks archive nesting depth at all.
        //
        // Once the crash was fixed, a follow-up review round found that the
        // "does this subtree have files" walk was *still* re-walking each
        // folder's whole remaining subtree from scratch on every
        // `collect_plan` call, making a single `plan()` call O(n * depth)
        // overall - slow enough to hang the UI thread for seconds to minutes
        // on a deep chain, even though it no longer crashed (a single
        // crafted Zip member name can encode roughly 32,000 nested folder
        // levels in a tiny archive, per Zip's own ~64KB per-entry name-length
        // limit). `has_files` is now cached once per `DirNode`
        // (`compute_has_files`, called from `from_members`), making the
        // `!has_files` half of `needs_own_dirs_entry`'s check an O(1) field
        // read and the whole `plan()` call O(n) in the number of nodes it
        // visits.
        //
        // DEPTH here (100,000) is well beyond the ~32,000-level ceiling a
        // Zip member name could ever actually encode, and the wall-clock
        // bound is tight enough that this test would fail under either the
        // original O(depth^2) recursive cost or the intermediate, still-
        // quadratic iterative cost - only a genuinely O(n) `plan()` finishes
        // this fast at this depth. (A previous round of this test only
        // checked 1,200-5,000 levels, which - per the review that flagged
        // this - never actually exercised the quadratic cost: even the
        // unfixed O(depth^2) cost is trivial at those depths, so that
        // version of this test passed before *and* after the real fix.)
        const DEPTH: usize = 100_000;
        let mut parts: Vec<String> = (0..DEPTH).map(|i| format!("d{i}")).collect();
        parts.push("leaf.txt".to_string());
        let name = parts.join("/");
        let members = vec![member(0, &name, false, 1)];
        let start = std::time::Instant::now();
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        let elapsed = start.elapsed();
        assert_eq!(item.files.len(), 1);
        assert_eq!(item.dirs.len(), 0, "every folder on the chain holds a file beneath it, so none of them are 'empty subfolders'");
        assert!(
            elapsed.as_secs() < 5,
            "building the index and planning a {DEPTH}-deep chain took \
             {elapsed:?}, which looks like a quadratic (or worse) blow-up \
             rather than a genuinely O(n) walk"
        );
    }

    #[test]
    fn one_chain_of_many_empty_folders_gets_only_its_deepest_leaf_entry() {
        // T180 review round 3's MAJOR, reproduced with the reviewer's own
        // concrete trigger: a *single* Zip directory member whose name is
        // nothing but repeated "a/" segments - about 65 KB, comfortably
        // under Zip's own per-entry name-length limit - decodes (via
        // `split_member_name`) into a chain of 32,767 nested empty folders,
        // from one tiny archive entry. Under the pre-fix "one `dirs` entry
        // per ancestor level" contract this produced 32,768 entries
        // totalling over 1 GB of path data and took seconds in a release
        // build, over a minute in debug - squarely violating F40.15's "the
        // UI never waits for an archive" guarantee on `plan()`'s synchronous
        // UI-thread call path. Under the leaf-only contract, only the
        // chain's own deepest folder (the one true leaf of this single
        // all-empty branch) gets a `dirs` entry - everything above it is
        // covered for free once T183 creates that one entry with a
        // recursive directory create.
        const LEVELS: usize = 32_767;
        let name = "a/".repeat(LEVELS);
        let members = vec![member(0, &name, true, 0)];
        let start = std::time::Instant::now();
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        let elapsed = start.elapsed();
        assert_eq!(
            item.dirs.len(),
            1,
            "only the chain's own deepest folder should get a dirs entry, \
             not one per ancestor level: {} entries",
            item.dirs.len()
        );
        // `len() == 1` alone doesn't say *which* folder that one entry names
        // - a regression that emitted the topmost (or any other single)
        // folder on the chain instead of the genuinely deepest leaf would
        // still pass it. The chain is LEVELS folders deep, each segment
        // named "a", so the one entry's own path depth must be exactly
        // LEVELS - anything shallower names an ancestor, not the leaf.
        assert_eq!(
            item.dirs[0].components().count(),
            LEVELS,
            "the single dirs entry must be the chain's own deepest folder \
             (depth {LEVELS}), not some other folder along the chain: {:?}",
            item.dirs[0]
        );
        assert!(item.files.is_empty(), "{:?}", item.files);
        assert!(
            elapsed.as_millis() < 1_000,
            "a single tiny archive entry describing a chain of {LEVELS} \
             empty folders took {elapsed:?} to plan (even in a debug \
             build) - looks like the depth^2 dirs-emission regression is \
             back"
        );
    }

    #[test]
    fn several_distinct_empty_branches_each_get_exactly_one_dirs_entry() {
        // Independent-pass coverage for the reviewer's own worked example
        // (flagged as untested by any existing test, which only ever
        // exercises one empty branch at a time): several distinct empty
        // branches at different depths under one root, alongside a real file
        // next to one of them, must each get exactly one `dirs` entry - no
        // branch merged with another, none missed, and no duplicates. This
        // directly pins down the "no safe folder is left out, no double
        // entries" induction argument `needs_own_dirs_entry`'s own doc
        // comment describes but that no committed test exercised with more
        // than one branch at once.
        let members = vec![
            member(0, "a/", true, 0),
            member(1, "b/c/d/", true, 0),
            member(2, "e/f/", true, 0),
            member(3, "e/g/h/i/", true, 0),
            member(4, "k/x.txt", false, 1),
            member(5, "k/l/", true, 0),
        ];
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");

        let mut dirs: Vec<String> = item
            .dirs
            .iter()
            .map(|d| d.to_string_lossy().to_string())
            .collect();
        dirs.sort();
        let mut expected = vec![
            "a".to_string(),
            join_rel(Path::new("b"), &["c", "d"])
                .to_string_lossy()
                .to_string(),
            join_rel(Path::new("e"), &["f"])
                .to_string_lossy()
                .to_string(),
            join_rel(Path::new("e"), &["g", "h", "i"])
                .to_string_lossy()
                .to_string(),
            join_rel(Path::new("k"), &["l"])
                .to_string_lossy()
                .to_string(),
        ];
        expected.sort();
        assert_eq!(
            dirs, expected,
            "exactly one dirs entry per distinct empty branch, no \
             duplicates and nothing merged or missed"
        );
        assert_eq!(item.dirs.len(), 5, "no duplicates: {:?}", item.dirs);

        let rels: Vec<_> = item.files.iter().map(|f| f.rel.clone()).collect();
        assert_eq!(
            rels,
            vec![join_rel(Path::new("k"), &["x.txt"])],
            "k/x.txt is the only real file, and k/l stays a separate, \
             genuinely empty branch of its own: {:?}",
            item.files
        );
    }

    #[test]
    fn thousands_of_members_with_mixed_unsafe_folders_plan_quickly_and_correctly() {
        // A scale sanity check with breadth rather than depth: thousands of
        // sibling folders, each holding one safe file and one unsafe-named
        // subfolder, must all plan correctly and quickly - no accidental
        // quadratic blow-up from the per-folder exclusion checks, and the
        // unsafe subfolders must never leak into the plan.
        const N: usize = 5000;
        let mut members = Vec::with_capacity(N * 2);
        for i in 0..N {
            let idx = members.len();
            members.push(member(idx, &format!("d{i}/ok.txt"), false, 1));
            let idx = members.len();
            members.push(member(idx, &format!("d{i}/bad:folder/inner.txt"), false, 1));
        }
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let start = std::time::Instant::now();
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        let elapsed = start.elapsed();
        assert_eq!(
            item.files.len(),
            N,
            "exactly one safe file per d{{i}} must survive planning"
        );
        assert!(
            !item
                .files
                .iter()
                .any(|f| f.rel.to_string_lossy().contains("bad")),
            "the unsafe subfolder must never leak into the plan"
        );
        assert!(
            elapsed.as_secs() < 10,
            "planning {N} members took {elapsed:?}"
        );
    }

    // ---- independent tester pass: more adversarial shapes ---------------

    #[test]
    fn from_members_indexes_a_large_flat_archive_quickly() {
        // None of the four code-review rounds load-tested `from_members`
        // itself (the last reviewer's own note: "I didn't check
        // from_members, which isn't part of this fix") - only `plan()`.
        // Tens of thousands of members, all at the same shallow depth (not
        // nested at all), is a different shape from every other timing test
        // here, which all vary *depth*: this stresses building the tree
        // (`insert_member`/`DirNode::ensure_child_dir`/`insert_file_leaf`,
        // one `HashMap` insert per member into one flat root) and `list()`
        // (collecting every child into `Vec<Entry>`), not `plan()`.
        const N: usize = 50_000;
        let members: Vec<RawMember> = (0..N)
            .map(|i| member(i, &format!("f{i}.txt"), false, 1))
            .collect();
        let start = std::time::Instant::now();
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let root = index.list(&[]).expect("root must resolve");
        let elapsed = start.elapsed();
        assert_eq!(root.len(), N + 1, "N files plus the Parent row");
        assert!(
            elapsed.as_secs() < 5,
            "indexing and listing a flat {N}-member archive took {elapsed:?}, \
             which looks like a hidden quadratic cost in from_members or list"
        );
    }

    #[test]
    fn many_separate_deep_chains_plan_quickly_and_correctly() {
        // The four review rounds' own probes each tried exactly *one* deep
        // chain, one wide-and-flat tree, a comb and a broom - never many
        // separate deep chains at once. A cost that is merely linear in one
        // chain's own depth, but accidentally carries state (or re-scans
        // something) *across* sibling chains, would only show up with more
        // than one chain present. Each of `CHAINS` top-level branches is its
        // own `DEPTH`-deep chain of nested folders ending in one real file,
        // so `plan()` on the root must collect exactly `CHAINS` files (no
        // `dirs` entries at all, since every chain ends in a file, not an
        // empty folder) and stay fast.
        const CHAINS: usize = 200;
        const DEPTH: usize = 2_000;
        let mut members = Vec::with_capacity(CHAINS);
        for c in 0..CHAINS {
            let mut parts: Vec<String> = (0..DEPTH).map(|d| format!("d{d}")).collect();
            parts.push("leaf.txt".to_string());
            let name = format!("branch{c}/{}", parts.join("/"));
            members.push(member(c, &name, false, 1));
        }
        let start = std::time::Instant::now();
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        let elapsed = start.elapsed();
        assert_eq!(item.files.len(), CHAINS, "{:?}", item.files.len());
        assert!(
            item.dirs.is_empty(),
            "every chain ends in a file, not an empty folder: {:?}",
            item.dirs
        );
        for f in &item.files {
            assert!(f.name_ok);
            assert_dir_is_extraction_safe(&f.rel);
        }
        assert!(
            elapsed.as_secs() < 10,
            "indexing and planning {CHAINS} separate {DEPTH}-deep chains \
             took {elapsed:?}, which looks like cost that compounds across \
             chains rather than staying linear in the total archive size"
        );
    }

    #[test]
    fn many_members_sharing_a_long_common_prefix_plan_quickly() {
        // Members whose paths share a long common prefix stress whatever
        // string/path-building sits in the hot path (`join_rel`,
        // `DirNode::get`/`ensure_child_dir`'s `String` keys) differently from
        // the "one single deep chain" tests above: here many *files* fan out
        // from the *same* long shared ancestor path, rather than one lone
        // leaf at the bottom of a chain, so any cost that scales with the
        // number of files sharing a prefix (not just with the prefix's own
        // depth) would show up here.
        const PREFIX_DEPTH: usize = 50;
        const FILES: usize = 20_000;
        let prefix: Vec<String> = (0..PREFIX_DEPTH).map(|d| format!("p{d}")).collect();
        let prefix_joined = prefix.join("/");
        let members: Vec<RawMember> = (0..FILES)
            .map(|i| member(i, &format!("{prefix_joined}/f{i}.txt"), false, 1))
            .collect();
        let start = std::time::Instant::now();
        let index = ArchiveIndex::from_members(
            PathBuf::from(r"C:\dl\pack.zip"),
            ArchiveFormat::Zip,
            members,
        );
        let item = index
            .plan(&[], PathBuf::from(r"C:\dl\pack.zip"))
            .expect("root must plan");
        let elapsed = start.elapsed();
        assert_eq!(item.files.len(), FILES);
        assert!(
            item.dirs.is_empty(),
            "every file makes its own ancestor chain non-empty: {:?}",
            item.dirs
        );
        assert!(
            elapsed.as_secs() < 10,
            "indexing and planning {FILES} files sharing a {PREFIX_DEPTH}-deep \
             common prefix took {elapsed:?}"
        );
        // Spot-check a couple of rels for correctness, not just speed.
        let mut expected_tail = prefix.clone();
        expected_tail.push("f0.txt".to_string());
        let rel0 = &item
            .files
            .iter()
            .find(|f| f.member == 0)
            .expect("f0.txt must be planned")
            .rel;
        let parts: Vec<_> = rel0
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        assert_eq!(parts, expected_tail, "{rel0:?}");
    }

    // ---- format_of_name ----------------------------------------------

    #[test]
    fn format_of_name_examples() {
        assert_eq!(format_of_name("pack.ZIP"), Some(ArchiveFormat::Zip));
        assert_eq!(format_of_name("x.7z"), Some(ArchiveFormat::SevenZ));
        assert_eq!(format_of_name(".zip"), None);
        assert_eq!(format_of_name("a.zip.001"), None);
        assert_eq!(format_of_name("a.jar"), None);
    }

    // ---- archive_candidates --------------------------------------------

    #[cfg(windows)]
    #[test]
    fn archive_candidates_nested_example() {
        let candidates = archive_candidates(Path::new(r"C:\a.zip\b.7z\c"));
        assert_eq!(
            candidates,
            vec![
                (
                    PathBuf::from(r"C:\a.zip"),
                    vec!["b.7z".to_string(), "c".to_string()]
                ),
                (PathBuf::from(r"C:\a.zip\b.7z"), vec!["c".to_string()]),
            ]
        );
    }

    #[test]
    fn archive_candidates_empty_when_nothing_qualifies() {
        let candidates = archive_candidates(Path::new(r"C:\dl\notes\readme.txt"));
        assert!(candidates.is_empty(), "{candidates:?}");
    }

    #[test]
    fn archive_candidates_bare_archive_path() {
        let candidates = archive_candidates(Path::new(r"C:\dl\pack.zip"));
        assert_eq!(candidates, vec![(PathBuf::from(r"C:\dl\pack.zip"), vec![])]);
    }

    /// T185 review round 2, remaining MINOR - sibling of
    /// `ops::normalize_lexically_keeps_a_drive_relative_root_un_rooted`: this
    /// function's own prefix-building (its doc comment: "builds each prefix
    /// the same way `normalize_lexically` does") shares the exact same bug
    /// for a drive-*relative* root with no `Component::RootDir` (`C:x...`,
    /// as opposed to the drive-*rooted* `C:\x...`) - it inserts a `\`
    /// separator right after the bare prefix regardless of whether a real
    /// root separator was present in the input, so `C:x\pack.zip\y` wrongly
    /// becomes rooted candidate path `C:\x\pack.zip` instead of staying
    /// drive-relative as `C:x\pack.zip`.
    ///
    /// No real caller currently reaches `archive_candidates` with a
    /// drive-relative (non-rooted) path - every call site in `app.rs`/
    /// `worker.rs` passes an already-absolute `self.active_panel().path`-
    /// derived path - but `archive_candidates` is `pub`, not `pub(crate)`,
    /// so it is directly unit-testable with this shape regardless, and this
    /// pins the same intended fix as `normalize_lexically`'s sibling test.
    /// EXPECTED TO FAIL against the as-shipped T185 code (which currently
    /// gives `C:\x\pack.zip`); needs the same programmer fix (track whether
    /// a real `Component::RootDir` was seen before inserting the separator
    /// right after the root).
    #[cfg(windows)]
    #[test]
    fn archive_candidates_keeps_a_drive_relative_root_un_rooted() {
        let candidates = archive_candidates(Path::new(r"C:x\pack.zip\y"));
        assert_eq!(
            candidates,
            vec![(PathBuf::from(r"C:x\pack.zip"), vec!["y".to_string()])],
            "a drive-relative input (no `Component::RootDir` after the \
             prefix) must produce a drive-relative candidate path, not one \
             rooted at C:\\"
        );
    }

    // ---- message helpers -------------------------------------------------

    #[test]
    fn read_only_message_text() {
        assert_eq!(
            read_only_message(r"C:\dl\pack.zip"),
            "The archive \"C:\\dl\\pack.zip\" is read-only. Inside an archive you can only view \
             files (F3) and copy them out (F5)."
        );
    }

    #[test]
    fn copy_into_message_text() {
        assert_eq!(
            copy_into_message(OpKind::Copy, r"C:\dl\pack.zip\docs"),
            "Cannot copy into \"C:\\dl\\pack.zip\\docs\": the archive is read-only."
        );
        assert_eq!(
            copy_into_message(OpKind::Move, r"C:\dl\pack.zip\docs"),
            "Cannot move into \"C:\\dl\\pack.zip\\docs\": the archive is read-only."
        );
        // T233 (F45.2 step 6): the same wording, verb "pack".
        assert_eq!(
            copy_into_message(OpKind::Pack, r"C:\dl\pack.zip\docs"),
            "Cannot pack into \"C:\\dl\\pack.zip\\docs\": the archive is read-only."
        );
    }

    #[test]
    fn nested_message_text() {
        assert_eq!(
            nested_message("inner.zip"),
            "\"inner.zip\" is inside another archive. Copy it out first (F5) to open it."
        );
    }

    #[test]
    fn compare_in_archive_error_text() {
        assert_eq!(
            COMPARE_IN_ARCHIVE_ERROR,
            "Files inside an archive cannot be compared. Copy them out first (F5)."
        );
    }

    // ---- reason() texts (F40.12) ------------------------------------

    #[test]
    fn reason_texts() {
        assert_eq!(
            ArchiveError::Invalid(ArchiveFormat::Zip).reason(),
            "the file is not a valid ZIP archive, or it is damaged"
        );
        assert_eq!(
            ArchiveError::Invalid(ArchiveFormat::SevenZ).reason(),
            "the file is not a valid 7z archive, or it is damaged"
        );
        assert_eq!(
            ArchiveError::EncryptedHeader.reason(),
            "the archive is encrypted. Encrypted archives are not supported"
        );
        assert_eq!(
            ArchiveError::Encrypted.reason(),
            "the file is encrypted. Encrypted archives are not supported"
        );
        assert_eq!(
            ArchiveError::Unsupported("PPMd".to_string()).reason(),
            "the file is compressed with a method that is not supported (PPMd)"
        );
        assert_eq!(
            ArchiveError::Damaged.reason(),
            "the file is damaged in the archive (checksum mismatch)"
        );
        assert_eq!(
            ArchiveError::InvalidName.reason(),
            "the name is not valid on Windows"
        );
        assert_eq!(
            ArchiveError::Split.reason(),
            "split (multi-volume) archives are not supported"
        );
        let io = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "access is denied");
        assert_eq!(
            ArchiveError::Io(std::io::Error::new(io.kind(), io.to_string())).reason(),
            io.to_string()
        );
    }
}
