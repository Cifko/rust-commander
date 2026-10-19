//! Sorting a panel by column (F28): [`SortColumn`], [`SortDirection`],
//! [`SortOrder`] and [`sort_entries_by`]. Egui-free and does no I/O; see
//! `docs/DESIGN.md` section 5.16 ("Sort algorithm").

use std::time::SystemTime;

use super::entry::{Entry, EntryKind};

/// The column a panel is sorted by (F28.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortColumn {
    Name,
    Ext,
    Date,
    Size,
}

/// The direction a panel is sorted in (F28.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortDirection {
    Ascending,
    Descending,
}

/// A panel's sort order: a column and a direction (F28.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortOrder {
    pub column: SortColumn,
    pub direction: SortDirection,
}

impl Default for SortOrder {
    /// F28.1: at start both panels are Name ascending.
    fn default() -> Self {
        SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        }
    }
}

impl SortOrder {
    /// F28.2: the key of the column this order is already sorted by flips
    /// the direction. The key of another column switches to that column,
    /// ascending (Q136).
    pub fn toggled(self, column: SortColumn) -> SortOrder {
        if column == self.column {
            SortOrder {
                column,
                direction: match self.direction {
                    SortDirection::Ascending => SortDirection::Descending,
                    SortDirection::Descending => SortDirection::Ascending,
                },
            }
        } else {
            SortOrder {
                column,
                direction: SortDirection::Ascending,
            }
        }
    }
}

/// The group an entry sorts into: `[..]` first, then directories, then
/// files (F28.3), the same order as F1.2.
fn group(entry: &Entry) -> u8 {
    match entry.kind {
        EntryKind::Parent => 0,
        EntryKind::Dir => 1,
        EntryKind::File => 2,
    }
}

/// The per-column sort key, compared ascending (F28.3). `None` sorts before
/// `Some` for `Date`, which is `Option<SystemTime>`'s natural `Ord`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum ColumnKey {
    Text(String),
    Date(Option<SystemTime>),
    Size(u64),
}

fn column_key(entry: &Entry, column: SortColumn) -> ColumnKey {
    match column {
        SortColumn::Name => ColumnKey::Text(entry.name.to_lowercase()),
        SortColumn::Ext => ColumnKey::Text(entry.ext().to_lowercase()),
        SortColumn::Date => ColumnKey::Date(entry.modified),
        SortColumn::Size => ColumnKey::Size(entry.size),
    }
}

/// The full composite sort key for one entry: `(group, column key,
/// lowercased name, exact name)` (F28.3's "Sort algorithm").
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct EntryKey {
    group: u8,
    column: ColumnKey,
    lowercased_name: String,
    name: String,
}

fn entry_key(entry: &Entry, column: SortColumn) -> EntryKey {
    EntryKey {
        group: group(entry),
        column: column_key(entry, column),
        lowercased_name: entry.name.to_lowercase(),
        name: entry.name.clone(),
    }
}

/// F28.3: `[..]`, then directories, then files; inside each group by
/// `order`. Works in two steps (5.16 "Sort algorithm"):
/// 1. sort ascending, with a stable sort, by the composite key `(group,
///    column key, lowercased name, exact name)`;
/// 2. for [`SortDirection::Descending`], reverse the run of directories and
///    the run of files separately, each on its own. `[..]` stays at index 0.
///
/// This makes descending the exact reverse of ascending inside each group,
/// ties included (Q137). Keys are computed once per entry
/// (`sort_by_cached_key`), not recomputed on every comparison.
pub fn sort_entries_by(entries: &mut [Entry], order: SortOrder) {
    entries.sort_by_cached_key(|e| entry_key(e, order.column));

    if order.direction == SortDirection::Descending {
        let dirs_start = entries.partition_point(|e| group(e) == 0);
        let files_start = dirs_start + entries[dirs_start..].partition_point(|e| group(e) == 1);
        entries[dirs_start..files_start].reverse();
        entries[files_start..].reverse();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn dir(name: &str, modified: Option<SystemTime>) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified,
            hidden: false,
        }
    }

    fn file(name: &str, size: u64, modified: Option<SystemTime>) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::File,
            size,
            modified,
            hidden: false,
        }
    }

    fn parent() -> Entry {
        Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    fn time(days_since_epoch: u64) -> SystemTime {
        // A stand-in clock: distinct days map to distinct, ordered
        // `SystemTime`s. The exact value doesn't matter, only the ordering
        // between the entries built with it.
        SystemTime::UNIX_EPOCH + Duration::from_secs(days_since_epoch * 86_400)
    }

    /// The F28.3 worked example: `[..]`, the directories `Alpha`/`beta`/
    /// `Gamma` and the files `a.md`/`b.txt`/`C.TXT`/`README`/`d.md`, with the
    /// exact modification times/sizes from the design table.
    fn f28_3_example() -> Vec<Entry> {
        vec![
            parent(),
            dir("Alpha", Some(time(3))),         // 03-01-2026
            dir("beta", Some(time(1))),          // 01-01-2026
            dir("Gamma", Some(time(2))),         // 02-01-2026
            file("a.md", 100, Some(time(33))),   // 03-02-2026
            file("b.txt", 300, Some(time(31))),  // 01-02-2026
            file("C.TXT", 200, Some(time(32))),  // 02-02-2026
            file("README", 300, Some(time(34))), // 04-02-2026
            file("d.md", 100, Some(time(31))),   // 01-02-2026 (same as b.txt)
        ]
    }

    fn names(entries: &[Entry]) -> Vec<&str> {
        entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn order(column: SortColumn, direction: SortDirection) -> SortOrder {
        SortOrder { column, direction }
    }

    #[test]
    fn f28_3_name_ascending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Ascending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Alpha", "beta", "Gamma", "a.md", "b.txt", "C.TXT", "d.md", "README"]
        );
    }

    #[test]
    fn f28_3_name_descending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Descending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Gamma", "beta", "Alpha", "README", "d.md", "C.TXT", "b.txt", "a.md"]
        );
    }

    #[test]
    fn f28_3_ext_ascending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Ext, SortDirection::Ascending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Alpha", "beta", "Gamma", "README", "a.md", "d.md", "b.txt", "C.TXT"]
        );
    }

    #[test]
    fn f28_3_ext_descending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Ext, SortDirection::Descending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Gamma", "beta", "Alpha", "C.TXT", "b.txt", "d.md", "a.md", "README"]
        );
    }

    #[test]
    fn f28_3_date_ascending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Ascending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "beta", "Gamma", "Alpha", "b.txt", "d.md", "C.TXT", "a.md", "README"]
        );
    }

    #[test]
    fn f28_3_date_descending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Descending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Alpha", "Gamma", "beta", "README", "a.md", "C.TXT", "d.md", "b.txt"]
        );
    }

    #[test]
    fn f28_3_size_ascending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Ascending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Alpha", "beta", "Gamma", "a.md", "d.md", "C.TXT", "b.txt", "README"]
        );
    }

    #[test]
    fn f28_3_size_descending() {
        let mut entries = f28_3_example();
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Descending),
        );
        assert_eq!(
            names(&entries),
            vec!["..", "Gamma", "beta", "Alpha", "README", "b.txt", "C.TXT", "d.md", "a.md"]
        );
    }

    /// F28.3 "More examples": `.gitignore` and `x.` have no extension
    /// (F1.4), so under Ext ascending they tie for "no extension" and come
    /// before any file with one, in name order ignoring case; `B` also has
    /// no extension.
    #[test]
    fn ext_ascending_no_extension_comes_first() {
        let mut entries = vec![
            file(".gitignore", 1, None),
            file("x.", 1, None),
            file("a.md", 1, None),
            file("B", 1, None),
        ];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Ext, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec![".gitignore", "B", "x.", "a.md"]);
    }

    /// F28.3 "More examples": an entry with no modification time sorts
    /// before every entry with one under Date ascending, and after every
    /// entry with one under Date descending.
    #[test]
    fn date_none_sorts_first_ascending_last_descending() {
        let mut entries = vec![
            file("has_time.txt", 1, Some(time(5))),
            file("no_time.txt", 1, None),
        ];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["no_time.txt", "has_time.txt"]);

        let mut entries = vec![
            file("has_time.txt", 1, Some(time(5))),
            file("no_time.txt", 1, None),
        ];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["has_time.txt", "no_time.txt"]);
    }

    /// F28.3 "More examples": a case-sensitive share can show two names
    /// equal ignoring case; they break the tie by exact (ordinal) name.
    #[test]
    fn name_ties_break_by_exact_name_both_directions() {
        let mut entries = vec![file("a.txt", 1, None), file("A.txt", 1, None)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["A.txt", "a.txt"]);

        let mut entries = vec![file("a.txt", 1, None), file("A.txt", 1, None)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["a.txt", "A.txt"]);
    }

    /// F28.3 "More examples": a drive root has no `[..]` row, and still
    /// sorts directories before files under any order.
    #[test]
    fn no_parent_row_still_keeps_directories_before_files() {
        let mut entries = vec![file("zzz.txt", 1, Some(time(1))), dir("aaa", Some(time(2)))];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["aaa", "zzz.txt"]);

        let mut entries = vec![file("zzz.txt", 1, Some(time(1))), dir("aaa", Some(time(2)))];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["aaa", "zzz.txt"]);
    }

    /// The result does not depend on the input order: reversing or rotating
    /// the F28.3 example's input must give the same eight results.
    #[test]
    fn result_is_independent_of_input_order() {
        let orders = [
            order(SortColumn::Name, SortDirection::Ascending),
            order(SortColumn::Name, SortDirection::Descending),
            order(SortColumn::Ext, SortDirection::Ascending),
            order(SortColumn::Ext, SortDirection::Descending),
            order(SortColumn::Date, SortDirection::Ascending),
            order(SortColumn::Date, SortDirection::Descending),
            order(SortColumn::Size, SortDirection::Ascending),
            order(SortColumn::Size, SortDirection::Descending),
        ];

        let original = f28_3_example();
        let mut reversed = original.clone();
        reversed.reverse();
        let mut rotated = original.clone();
        rotated.rotate_left(3);

        for sort_order in orders {
            let mut expected = original.clone();
            sort_entries_by(&mut expected, sort_order);
            let expected_names: Vec<String> =
                names(&expected).iter().map(|s| s.to_string()).collect();

            let mut from_reversed = reversed.clone();
            sort_entries_by(&mut from_reversed, sort_order);
            let reversed_names: Vec<String> = names(&from_reversed)
                .iter()
                .map(|s| s.to_string())
                .collect();
            assert_eq!(
                reversed_names, expected_names,
                "reversed input differed for {sort_order:?}"
            );

            let mut from_rotated = rotated.clone();
            sort_entries_by(&mut from_rotated, sort_order);
            let rotated_names: Vec<String> =
                names(&from_rotated).iter().map(|s| s.to_string()).collect();
            assert_eq!(
                rotated_names, expected_names,
                "rotated input differed for {sort_order:?}"
            );
        }
    }

    /// `sort_entries` (the existing F1.2 function) and
    /// `sort_entries_by(.., SortOrder::default())` both give F1.2's existing
    /// example order, proving the wrapper preserves old behaviour.
    #[test]
    fn sort_entries_and_default_sort_order_match_f1_2_example() {
        let built = |kind, name: &str| Entry {
            name: name.to_string(),
            kind,
            size: 0,
            modified: None,
            hidden: false,
        };
        let make_example = || {
            vec![
                built(EntryKind::File, "b.txt"),
                built(EntryKind::File, "a.md"),
                built(EntryKind::File, ".gitignore"),
                built(EntryKind::File, "C.log"),
                built(EntryKind::Dir, "zeta"),
                built(EntryKind::Dir, ".hidden"),
                built(EntryKind::Dir, "Alpha"),
            ]
        };
        let expected = vec![
            ".hidden",
            "Alpha",
            "zeta",
            ".gitignore",
            "a.md",
            "b.txt",
            "C.log",
        ];

        let mut via_sort_entries = make_example();
        super::super::listing::sort_entries(&mut via_sort_entries);
        assert_eq!(names(&via_sort_entries), expected);

        let mut via_sort_entries_by = make_example();
        sort_entries_by(&mut via_sort_entries_by, SortOrder::default());
        assert_eq!(names(&via_sort_entries_by), expected);
    }

    #[test]
    fn default_is_name_ascending() {
        let default = SortOrder::default();
        assert_eq!(default.column, SortColumn::Name);
        assert_eq!(default.direction, SortDirection::Ascending);
    }

    /// F28.2's exact example sequence, starting from Name ascending.
    #[test]
    fn toggled_follows_f28_2_example_sequence() {
        let order = SortOrder::default();
        assert_eq!(order.column, SortColumn::Name);
        assert_eq!(order.direction, SortDirection::Ascending);

        let order = order.toggled(SortColumn::Name);
        assert_eq!(order.column, SortColumn::Name);
        assert_eq!(order.direction, SortDirection::Descending);

        let order = order.toggled(SortColumn::Name);
        assert_eq!(order.column, SortColumn::Name);
        assert_eq!(order.direction, SortDirection::Ascending);

        let order = order.toggled(SortColumn::Date);
        assert_eq!(order.column, SortColumn::Date);
        assert_eq!(order.direction, SortDirection::Ascending);

        let order = order.toggled(SortColumn::Date);
        assert_eq!(order.column, SortColumn::Date);
        assert_eq!(order.direction, SortDirection::Descending);

        let order = order.toggled(SortColumn::Size);
        assert_eq!(order.column, SortColumn::Size);
        assert_eq!(order.direction, SortDirection::Ascending);

        // Switching back to Date starts ascending again: it does not
        // remember Date's earlier descending state.
        let order = order.toggled(SortColumn::Date);
        assert_eq!(order.column, SortColumn::Date);
        assert_eq!(order.direction, SortDirection::Ascending);
    }

    /// `sort_entries_by` must not panic on the degenerate inputs the
    /// `partition_point`-based descending reversal has to handle: an empty
    /// slice and a single-entry slice, with and without a `[..]` row, for
    /// every column and both directions.
    #[test]
    fn empty_and_single_entry_slices_do_not_panic() {
        let columns = [
            SortColumn::Name,
            SortColumn::Ext,
            SortColumn::Date,
            SortColumn::Size,
        ];
        let directions = [SortDirection::Ascending, SortDirection::Descending];

        for &column in &columns {
            for &direction in &directions {
                let sort_order = order(column, direction);

                let mut empty: Vec<Entry> = Vec::new();
                sort_entries_by(&mut empty, sort_order);
                assert_eq!(empty.len(), 0);

                let mut just_parent = vec![parent()];
                sort_entries_by(&mut just_parent, sort_order);
                assert_eq!(names(&just_parent), vec![".."]);

                let mut just_dir = vec![dir("solo", None)];
                sort_entries_by(&mut just_dir, sort_order);
                assert_eq!(names(&just_dir), vec!["solo"]);

                let mut just_file = vec![file("solo.txt", 10, None)];
                sort_entries_by(&mut just_file, sort_order);
                assert_eq!(names(&just_file), vec!["solo.txt"]);
            }
        }
    }

    /// F28.3's exact-name tie-break (two names equal ignoring case, broken by
    /// exact/ordinal name) must hold under every column, not just Name: two
    /// entries that tie on the chosen column's key (same extension, same
    /// modification time, same size) still come out in a deterministic,
    /// case-exact order, and descending is the exact reverse.
    #[test]
    fn exact_name_tie_break_is_deterministic_under_every_column() {
        let same_time = Some(time(5));

        // Ext: "A.TXT" and "a.txt" have the same (lowercased) extension,
        // the same modification time and the same size, so only the final
        // exact-name tie-break can order them.
        let mut entries = vec![file("A.TXT", 100, same_time), file("a.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Ext, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["A.TXT", "a.txt"]);

        let mut entries = vec![file("A.TXT", 100, same_time), file("a.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Ext, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["a.txt", "A.TXT"]);

        // Date: same modification time, same size, names equal ignoring
        // case only.
        let mut entries = vec![file("a.txt", 100, same_time), file("A.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["A.txt", "a.txt"]);

        let mut entries = vec![file("a.txt", 100, same_time), file("A.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Date, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["a.txt", "A.txt"]);

        // Size: same size, same modification time, names equal ignoring
        // case only.
        let mut entries = vec![file("a.txt", 100, same_time), file("A.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["A.txt", "a.txt"]);

        let mut entries = vec![file("a.txt", 100, same_time), file("A.txt", 100, same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["a.txt", "A.txt"]);

        // Directories tie the same way: same group, and Ext/Size are always
        // equal for directories, and Date can tie too.
        let mut entries = vec![dir("a", same_time), dir("A", same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["A", "a"]);

        let mut entries = vec![dir("a", same_time), dir("A", same_time)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Size, SortDirection::Descending),
        );
        assert_eq!(names(&entries), vec!["a", "A"]);
    }

    /// Non-ASCII case folding: `sort_entries_by` uses `str::to_lowercase`
    /// (full Unicode case folding, not ASCII-only), matching the bar set by
    /// `share_entries`'s existing non-ASCII case-insensitive test
    /// (`tests/net.rs`,
    /// `share_entries_drops_non_ascii_case_insensitive_duplicates`). Two
    /// names equal only up to accented-letter case still land next to each
    /// other in the right order, and ties break by exact name.
    #[test]
    fn name_sort_folds_non_ascii_case_like_share_entries() {
        let mut entries = vec![file("ärger.txt", 1, None), file("Ärger.txt", 1, None)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["Ärger.txt", "ärger.txt"]);

        // The comparison is ordinal (byte-wise UTF-8 on the lowercased
        // name, F28.3), not locale-aware collation: 'ä' (U+00E4) sorts
        // after every ASCII letter, so "Zebra.txt" comes first here.
        let mut entries = vec![file("Ärger.txt", 1, None), file("Zebra.txt", 1, None)];
        sort_entries_by(
            &mut entries,
            order(SortColumn::Name, SortDirection::Ascending),
        );
        assert_eq!(names(&entries), vec!["Zebra.txt", "Ärger.txt"]);
    }

    /// Sanity check, not a rigorous benchmark: sorting several thousand
    /// entries completes quickly, which would not be true if the
    /// cached-key computation or the descending-reversal step were
    /// accidentally quadratic (for example recomputing `to_lowercase()` or
    /// `group()` per comparison instead of once per entry).
    #[test]
    fn large_entry_count_sorts_without_quadratic_slowdown() {
        let mut entries = vec![parent()];
        for i in 0..4000u64 {
            // Mix directories and files, varied names, sizes and times, so
            // every column has real work to do and no group is trivially
            // pre-sorted.
            if i % 7 == 0 {
                entries.push(dir(&format!("Dir{:05}", 4000 - i), Some(time(i % 500))));
            } else {
                entries.push(file(
                    &format!("file{:05}.ext{}", (i * 37) % 4000, i % 13),
                    (i * 97) % 100_000,
                    Some(time(i % 500)),
                ));
            }
        }

        let start = std::time::Instant::now();
        for sort_order in [
            order(SortColumn::Name, SortDirection::Ascending),
            order(SortColumn::Ext, SortDirection::Descending),
            order(SortColumn::Date, SortDirection::Ascending),
            order(SortColumn::Size, SortDirection::Descending),
        ] {
            let mut copy = entries.clone();
            sort_entries_by(&mut copy, sort_order);
            // `[..]` stays first and the directory/file groups stay intact.
            assert_eq!(copy[0].kind, EntryKind::Parent);
        }
        let elapsed = start.elapsed();

        // A few thousand entries, sorted four times, should take well under
        // a second even on a slow debug build if the algorithm is the
        // intended O(n log n); a hidden O(n^2) (e.g. re-lowercasing names
        // inside the comparator) would make this take much longer as sizes
        // grow. This is a generous bound meant to catch a regression, not a
        // precise performance target.
        assert!(
            elapsed.as_secs() < 5,
            "sorting 4000 entries four times took {elapsed:?}, suspiciously slow"
        );
    }
}
