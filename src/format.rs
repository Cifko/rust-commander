//! Formatting helpers for the Size, Date and status-line text (F1.5, F1.6,
//! F1.14).
//!
//! [`PanelSummary`] is defined here (rather than in `panel.rs`, which does
//! not exist yet) because [`format_status`] needs it; `panel.rs` (T5) will
//! import and reuse this type, not redefine it.

use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{Local, LocalResult, TimeZone, Utc};

/// The counts and byte totals behind one panel's status line (F1.14).
/// `..` is never counted, and only files contribute to the byte totals (a
/// marked directory adds 0 bytes, per F1.14 / Q9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PanelSummary {
    pub marked_bytes: u64,
    pub total_bytes: u64,
    pub marked_files: usize,
    pub total_files: usize,
    pub marked_dirs: usize,
    pub total_dirs: usize,
}

/// Formats a byte count with `,` thousands separators (F1.5), e.g. `1234` ->
/// `"1,234"`. Directories and `..` show `<DIR>` instead; that substitution is
/// a caller-level concern (T7's rendering), not this function's job.
pub fn format_size(bytes: u64) -> String {
    let digits = bytes.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(c);
    }
    result
}

/// Formats a modification time as local `dd-mm-yyyy HH:MM` (24h, F1.6),
/// never truncated.
///
/// `chrono`'s own `From<SystemTime> for DateTime<Utc>` panics if the
/// timestamp falls outside the range it can represent (about the year
/// +/-262,000). That range is not reachable by any real file-system
/// timestamp, but to avoid relying on that panic this function redoes the
/// conversion with the fallible `TimeZone::timestamp_opt` and falls back to
/// an empty string for the unrepresentable case rather than panicking.
pub fn format_date(t: SystemTime) -> String {
    let (secs, nsecs) = match t.duration_since(UNIX_EPOCH) {
        Ok(dur) => (dur.as_secs() as i64, dur.subsec_nanos()),
        Err(before_epoch) => {
            let dur = before_epoch.duration();
            let (secs, nsecs) = (dur.as_secs() as i64, dur.subsec_nanos());
            if nsecs == 0 {
                (-secs, 0)
            } else {
                (-secs - 1, 1_000_000_000 - nsecs)
            }
        }
    };

    match Utc.timestamp_opt(secs, nsecs) {
        LocalResult::Single(utc) => utc
            .with_timezone(&Local)
            .format("%d-%m-%Y %H:%M")
            .to_string(),
        // Out of chrono's representable range; not reachable for a real
        // file-system timestamp, but handled rather than panicking.
        _ => String::new(),
    }
}

/// The ellipsis egui itself paints when it truncates a name (F1.7) - reused
/// here (T44/F1.9, F12.1) so a front-elided path reads consistently with the
/// rest of the app's truncation rather than inventing a second convention
/// (e.g. three ASCII dots).
pub const ELLIPSIS: &str = "\u{2026}";

/// Elides `path` from the front (DESIGN.md 5.5 "Front elision of paths",
/// T44/F1.9, F12.1): `path` unchanged when `fits(path)` already holds (no
/// `ELLIPSIS` added at all). Otherwise, whole leading path components are
/// dropped - one at a time, keeping the separators (`\` and `/`) exactly as
/// written rather than normalizing them - until [`ELLIPSIS`] + the separator
/// that was just cut at + the remaining trailing components fits (so a
/// `/`-separated remote URL keeps its own `/`, never a hard-coded `\`); the
/// longest such run (the fewest components dropped) wins. If even
/// `ELLIPSIS` + that separator + the last component alone does not fit, the
/// last component itself is elided character by
/// character instead (whole `char`s only, so a multi-byte UTF-8 sequence is
/// never split in the middle): `ELLIPSIS` + the longest trailing run of its
/// characters that fits. If nothing fits even then, `ELLIPSIS` alone is
/// returned regardless of whether `fits(ELLIPSIS)` itself holds, so this
/// always returns a non-empty string and never panics.
///
/// `fits` is the only source of width, which is what keeps this function
/// (and the rest of this module) free of `egui`: the unit tests below
/// measure it with a plain character count, while the UI lays the candidate
/// out with the real font metrics of the label it's about to draw (see the
/// callers in `ui/panel_view.rs` and `ui/command_line.rs`).
pub fn elide_path_front(path: &str, fits: impl Fn(&str) -> bool) -> String {
    if fits(path) {
        return path.to_string();
    }

    // Byte offset of every separator in `path`. Each one is a single ASCII
    // byte, so the byte index right after it is always a `char` boundary,
    // even when the next component starts with a multi-byte character (e.g.
    // `D:\Projekty\žltý kôň`) - no `char_indices` bookkeeping is needed
    // beyond finding these offsets.
    let separators: Vec<usize> = path
        .char_indices()
        .filter(|(_, c)| *c == '\\' || *c == '/')
        .map(|(i, _)| i)
        .collect();

    // Ascending order: the first separator drops only the first component
    // (the longest possible remaining suffix), the last drops every
    // component except the last one. The first candidate that fits is the
    // longest-fitting run, since dropping more leading components only ever
    // shortens the candidate further.
    for &sep in &separators {
        let sep_char = &path[sep..sep + 1];
        let suffix = &path[sep + 1..];
        let candidate = format!("{ELLIPSIS}{sep_char}{suffix}");
        if fits(&candidate) {
            return candidate;
        }
    }

    // Not even `ELLIPSIS` + separator + <last component> fits (or `path` had
    // no separator at all, so the whole thing is "the last component") -
    // fall back to eliding the last component's own characters, without the
    // separator.
    let last_component = match separators.last() {
        Some(&sep) => &path[sep + 1..],
        None => path,
    };
    let chars: Vec<char> = last_component.chars().collect();
    for start in 0..chars.len() {
        let suffix: String = chars[start..].iter().collect();
        let candidate = format!("{ELLIPSIS}{suffix}");
        if fits(&candidate) {
            return candidate;
        }
    }
    ELLIPSIS.to_string()
}

/// F12.1's `cd` prompt: [`elide_path_front`] on `path`, measured together
/// with the closing `>` that is always appended (so the elision budget
/// accounts for the `>` actually painted, rather than leaving it to hang off
/// the edge unmeasured), with that `>` then appended to the result. Because
/// `elide_path_front` never returns an empty string, this always ends in
/// `>`, for every width `fits` reports.
pub fn cd_prompt(path: &str, fits: impl Fn(&str) -> bool) -> String {
    let mut prompt = elide_path_front(path, |p| fits(&format!("{p}>")));
    prompt.push('>');
    prompt
}

/// F3.8/F15.2's conflict prompt (DESIGN.md 5.5 "Front elision of paths",
/// T45/UX review finding 2): `"` + [`elide_path_front`] of `dest` + `"
/// already exists`, with `fits` checked against the *whole* message (the
/// quotes and the trailing `" already exists"` included, exactly as
/// [`cd_prompt`] checks `fits` with its own trailing `>` included) so a long
/// destination path only ever eats into the quoted path itself - the quotes
/// and `" already exists"` always survive. Before this helper the strip
/// truncated the whole message from the *end* with `egui`'s own truncation,
/// so a long destination path could leave only the common leading folders on
/// screen with the actual file name being asked about cut off, risking a
/// wrong Overwrite/Skip click (the finding this fixes).
pub fn conflict_message(dest: &str, fits: impl Fn(&str) -> bool) -> String {
    let elided = elide_path_front(dest, |candidate| {
        fits(&format!("\"{candidate}\" already exists"))
    });
    format!("\"{elided}\" already exists")
}

/// Formats a panel's status line (F1.14):
/// `{marked_k} k / {total_k} k in {marked_files} / {total_files} file(s), {marked_dirs} / {total_dirs} dir(s)`,
/// where `k = bytes / 1024` rounded down. The `, .. dir(s)` part is left out
/// entirely when `total_dirs == 0`.
pub fn format_status(s: &PanelSummary) -> String {
    let marked_k = s.marked_bytes / 1024;
    let total_k = s.total_bytes / 1024;
    let mut line = format!(
        "{marked_k} k / {total_k} k in {} / {} file(s)",
        s.marked_files, s.total_files
    );
    if s.total_dirs != 0 {
        line.push_str(&format!(", {} / {} dir(s)", s.marked_dirs, s.total_dirs));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    // F1.5 exact examples.
    #[test]
    fn format_size_examples() {
        assert_eq!(format_size(1234), "1,234");
        assert_eq!(format_size(0), "0");
        assert_eq!(format_size(1_234_567_890), "1,234,567,890");
    }

    // Grouping-boundary cases: just below/at each thousands separator
    // boundary, and the u64 maximum.
    #[test]
    fn format_size_grouping_boundaries() {
        assert_eq!(format_size(999), "999");
        assert_eq!(format_size(1_000), "1,000");
        assert_eq!(format_size(100_000), "100,000");
        assert_eq!(format_size(1_000_000), "1,000,000");
        assert_eq!(format_size(u64::MAX), "18,446,744,073,709,551,615");
    }

    // F1.6 exact example: `2026-09-23 14:05 local` -> `"23-09-2026 14:05"`.
    #[test]
    fn format_date_example() {
        let dt = Local.with_ymd_and_hms(2026, 9, 23, 14, 5, 0).unwrap();
        let t: SystemTime = dt.into();
        assert_eq!(format_date(t), "23-09-2026 14:05");
    }

    #[test]
    fn format_date_pads_single_digit_fields() {
        let dt = Local.with_ymd_and_hms(2005, 1, 2, 3, 4, 0).unwrap();
        let t: SystemTime = dt.into();
        assert_eq!(format_date(t), "02-01-2005 03:04");
    }

    // Exercises the pre-epoch branch of the `duration_since` match; must not
    // panic and must still format correctly.
    #[test]
    fn format_date_handles_dates_before_unix_epoch() {
        let dt = Local.with_ymd_and_hms(1960, 3, 15, 8, 30, 0).unwrap();
        let t: SystemTime = dt.into();
        assert_eq!(format_date(t), "15-03-1960 08:30");
    }

    // F1.14 exact example 1: two files (2,334 B, 1,971 B), none marked, 2
    // dirs.
    #[test]
    fn format_status_example_no_marks_with_dirs() {
        let total = 2_334u64 + 1_971;
        assert_eq!(total, 4_305);
        assert_eq!(total / 1024, 4);
        let summary = PanelSummary {
            marked_bytes: 0,
            total_bytes: total,
            marked_files: 0,
            total_files: 2,
            marked_dirs: 0,
            total_dirs: 2,
        };
        assert_eq!(
            format_status(&summary),
            "0 k / 4 k in 0 / 2 file(s), 0 / 2 dir(s)"
        );
    }

    // F1.14 exact example 2: three files (141,117 / 140,568 / 93,413 B), the
    // 140,568 one marked, no dirs -> the dir(s) part is omitted.
    #[test]
    fn format_status_example_marked_file_no_dirs() {
        let total = 141_117u64 + 140_568 + 93_413;
        assert_eq!(total, 375_098);
        assert_eq!(total / 1024, 366);
        assert_eq!(140_568u64 / 1024, 137);
        let summary = PanelSummary {
            marked_bytes: 140_568,
            total_bytes: total,
            marked_files: 1,
            total_files: 3,
            marked_dirs: 0,
            total_dirs: 0,
        };
        assert_eq!(format_status(&summary), "137 k / 366 k in 1 / 3 file(s)");
    }

    // Real-world-shaped case beyond the two DESIGN.md examples: a folder with
    // some marked directories (marked_dirs > 0), alongside marked files.
    // Marked directories must still add 0 bytes to marked_bytes (F1.14/Q9).
    #[test]
    fn format_status_with_marked_dirs() {
        let summary = PanelSummary {
            marked_bytes: 2_048, // only the one marked file's bytes count
            total_bytes: 10_240,
            marked_files: 1,
            total_files: 4,
            marked_dirs: 2,
            total_dirs: 5,
        };
        assert_eq!(
            format_status(&summary),
            "2 k / 10 k in 1 / 4 file(s), 2 / 5 dir(s)"
        );
    }

    #[test]
    fn format_status_rounds_k_down() {
        // 146,025 B -> 142 k (floor(146025 / 1024) = 142).
        let summary = PanelSummary {
            marked_bytes: 0,
            total_bytes: 146_025,
            marked_files: 0,
            total_files: 1,
            marked_dirs: 0,
            total_dirs: 0,
        };
        assert_eq!(format_status(&summary), "0 k / 142 k in 0 / 1 file(s)");
    }

    /// `fits` measured by character count, exactly the way T44's Tests bullet
    /// specifies (so unit tests don't need a real `egui::Context`).
    fn fits_n(n: usize) -> impl Fn(&str) -> bool {
        move |s: &str| s.chars().count() <= n
    }

    const LONG_PATH: &str = r"C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\src";

    // T44's exact worked examples for `elide_path_front`.
    #[test]
    fn elide_path_front_examples() {
        assert_eq!(elide_path_front(LONG_PATH, fits_n(200)), LONG_PATH);
        assert!(!elide_path_front(LONG_PATH, fits_n(200)).contains(ELLIPSIS));

        assert_eq!(
            elide_path_front(LONG_PATH, fits_n(30)),
            "…\\scratchpad\\testdir\\src"
        );
        assert_eq!(elide_path_front(LONG_PATH, fits_n(12)), "…\\src");
        assert_eq!(elide_path_front(LONG_PATH, fits_n(4)), "…src");
        assert_eq!(elide_path_front(LONG_PATH, fits_n(1)), "…");
        assert_eq!(elide_path_front(LONG_PATH, fits_n(0)), "…");
    }

    // Two panels in sibling folders (`src` vs `dst`) must never show the
    // same elided header - the UX review's reproduction of the finding.
    #[test]
    fn elide_path_front_sibling_folders_never_collide() {
        let dst_path = LONG_PATH.replace("src", "dst");
        let elided_src = elide_path_front(LONG_PATH, fits_n(30));
        let elided_dst = elide_path_front(&dst_path, fits_n(30));
        assert_eq!(elided_dst, "…\\scratchpad\\testdir\\dst");
        assert_ne!(elided_src, elided_dst);
    }

    #[test]
    fn elide_path_front_drive_root_fits_unchanged() {
        assert_eq!(elide_path_front(r"C:\", fits_n(3)), r"C:\");
    }

    #[test]
    fn elide_path_front_never_splits_a_multibyte_char() {
        let path = r"D:\Projekty\žltý kôň\dokumenty";
        assert_eq!(elide_path_front(path, fits_n(16)), "…\\dokumenty");
    }

    // F41 (T207/T208 UX review finding): a remote sftp:// URL is separated
    // throughout by `/`, never `\` - the split must reuse that separator
    // instead of hard-coding the Windows one, or the result reads as a
    // mixed-separator path (e.g. "…\c" for an all-`/` input).
    #[test]
    fn elide_path_front_remote_url_uses_its_own_separator() {
        assert_eq!(elide_path_front("sftp://bob@srv/a/b/c", fits_n(4)), "…/c");
    }

    // The local Windows case must still use `\`, since that is genuinely
    // its own separator - no regression from the fix above.
    #[test]
    fn elide_path_front_local_path_still_uses_backslash() {
        assert_eq!(elide_path_front(r"C:\a\b\c\d\e\f\g\h", fits_n(4)), "…\\h");
    }

    // F12.1's prompt, through `cd_prompt`.
    #[test]
    fn cd_prompt_examples() {
        assert_eq!(cd_prompt(LONG_PATH, fits_n(12)), "…\\src>");
        assert_eq!(cd_prompt(LONG_PATH, fits_n(200)), format!("{LONG_PATH}>"));
    }

    #[test]
    fn cd_prompt_always_ends_with_the_closing_bracket() {
        for n in 0..=70 {
            let prompt = cd_prompt(LONG_PATH, fits_n(n));
            assert!(
                prompt.ends_with('>'),
                "cd_prompt(.., fits_n({n})) = {prompt:?} does not end with '>'"
            );
        }
    }

    // T45's exact worked example for `conflict_message` (F15.2).
    const CONFLICT_DEST: &str =
        r"C:\Users\cifko\AppData\Local\Temp\claude\scratchpad\testdir\dst\file2.txt";

    #[test]
    fn conflict_message_examples() {
        assert_eq!(
            conflict_message(CONFLICT_DEST, fits_n(40)),
            "\"…\\testdir\\dst\\file2.txt\" already exists"
        );
        assert_eq!(
            conflict_message(CONFLICT_DEST, fits_n(200)),
            format!("\"{CONFLICT_DEST}\" already exists")
        );
    }

    // T45: whatever the width, the quotes and the trailing " already
    // exists" always survive - only the path between the quotes ever
    // shrinks.
    #[test]
    fn conflict_message_always_keeps_its_quotes_and_trailing_text() {
        for n in 0..=100 {
            let message = conflict_message(CONFLICT_DEST, fits_n(n));
            assert!(
                message.starts_with('"'),
                "conflict_message(.., fits_n({n})) = {message:?} does not start with '\"'"
            );
            assert!(
                message.ends_with("\" already exists"),
                "conflict_message(.., fits_n({n})) = {message:?} does not end with \
                 '\" already exists'"
            );
        }
    }
}
