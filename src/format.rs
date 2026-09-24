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
}
