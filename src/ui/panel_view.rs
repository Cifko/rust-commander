//! Renders one panel: the path header, the Name/Ext/Size/Date table and the
//! status line (F1.7, F1.9, F1.14), plus mouse interaction (click,
//! double-click, Ctrl+click - Q3). This module never mutates [`PanelState`]
//! or [`crate::app::AppState`] itself; [`show`] takes a read-only
//! `&PanelState` and returns a [`PanelOutput`] describing what happened, and
//! `ui/mod.rs` applies that to `AppState` (moving the cursor, activating a
//! panel, toggling a mark, or opening a directory), the same way it already
//! turns keyboard events into [`crate::command::Command`]s.
//!
//! As much of the logic as makes sense without a live `egui::Context` is
//! kept in small, plain functions ([`column_width`], [`compute_page_rows`],
//! [`needs_vscroll`], [`row_name_text`], [`row_size_text`], [`row_date_text`],
//! [`click_outcome`]) so it can be unit-tested without opening a window,
//! matching the egui-free-where-possible approach already used in
//! `panel.rs`/`app.rs`.

use std::path::{Path, PathBuf};

use egui::{Color32, FontId, RichText, TextStyle, Ui};
use egui_extras::{Column, TableBuilder};

use crate::app::Side;
use crate::format::{format_date, format_size, format_status};
use crate::fs::{list_drives, Entry, EntryKind};
use crate::panel::PanelState;

/// Extra horizontal room added to a measured fixed-column text width, so a
/// column is never so tight that its widest possible value clips (cell
/// frame padding plus a small safety margin for non-monospace fonts).
const COLUMN_PADDING: f32 = 16.0;

/// Height of the table's header row.
const HEADER_HEIGHT: f32 = 20.0;

/// Extra vertical padding added to the text row height (F1.7's table row
/// spacing).
const ROW_PADDING: f32 = 4.0;

/// The widest possible Ext value is "about 6 characters" (F1.7).
const EXT_SAMPLE: &str = "MMMMMM";
/// The widest possible Size value (F1.7): `999,999,999,999`.
const SIZE_SAMPLE: &str = "999,999,999,999";
/// The widest possible Date value (F1.7): `00-00-0000 00:00`.
const DATE_SAMPLE: &str = "00-00-0000 00:00";

/// What a mouse action on a row means, before it is turned into a change to
/// `AppState` (Q3):
/// - a plain click moves the cursor there and activates the panel;
/// - Ctrl+click toggles the mark there, without moving the cursor;
/// - a double-click acts like Enter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelClick {
    Cursor(usize),
    CtrlMark(usize),
    Open(usize),
}

/// The result of one [`show`] call: the page size implied by the height
/// actually available for rows this frame (used to keep
/// `AppState::page_rows` in sync with the real window size for
/// PageUp/PageDown, F1.8), at most one click/double-click event, and the
/// drive root the user picked from the path header's drive combo (F1.15), if
/// any - reported the same way as `click` rather than applied directly,
/// since this module never mutates `PanelState`/`AppState` itself (see the
/// module doc comment).
pub struct PanelOutput {
    pub page_rows: usize,
    pub click: Option<PanelClick>,
    pub drive_selected: Option<PathBuf>,
}

/// Renders one panel (path header, table, status line) into `ui`. `side`
/// says which of the two panels this is; `ui/mod.rs` calls `show` once per
/// frame for each side with structurally identical code (same widgets built
/// in the same order), which without `side` would make `egui_extras` derive
/// the exact same auto id for both panels' `TableBuilder` (and its internal
/// `ScrollArea`) - triggering egui's "ID clash" debug warning painted over
/// both tables. Passing `side` through to `TableBuilder::id_salt` keeps the
/// two panels' table/scroll-area ids distinct regardless of what else is on
/// screen. `active` controls the header highlight and whether the cursor row
/// is drawn (F1.9: "only the active panel draws its cursor") - deliberately
/// not reused as the id salt, since it changes which panel it names when the
/// active panel changes, whereas `side` never does. `scroll_to_cursor`
/// requests that the cursor row be scrolled into view this frame; the caller
/// (`ui/mod.rs`) only sets it when the panel's cursor or directory actually
/// changed since the last frame, so that scrolling the table with the mouse
/// wheel isn't undone on the very next frame by re-snapping to the cursor.
pub fn show(
    ui: &mut Ui,
    panel: &PanelState,
    side: Side,
    active: bool,
    scroll_to_cursor: bool,
) -> PanelOutput {
    let drive_selected = path_header(ui, panel, side, active);

    // Solid (not floating) scroll bars take real layout space, so the Name
    // column shrinks to make room for the scrollbar instead of content
    // being covered by it (F1.7 / DESIGN.md "Table layout"). Scoped to this
    // panel's `Ui` only, via `Ui::style_mut` (see the T7 report for why this
    // differs from the design's `ctx.style_mut(..)` sketch).
    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();

    let font_id = TextStyle::Body.resolve(ui.style());
    let ext_w = column_width(measure_text(ui, EXT_SAMPLE, font_id.clone()));
    let size_w = column_width(measure_text(ui, SIZE_SAMPLE, font_id.clone()));
    let date_w = column_width(measure_text(ui, DATE_SAMPLE, font_id));

    let row_height = ui.text_style_height(&TextStyle::Body) + ROW_PADDING;
    // `egui_extras::TableBuilder` spaces successive rows `row_height +
    // item_spacing.y` apart (not just `row_height`), so both the page size
    // (F1.8) and the "is a scrollbar actually needed" check below must
    // account for that spacing, not just the row height alone.
    let row_spacing = ui.spacing().item_spacing.y;
    let status_h = status_line_height(ui);
    let table_body_height = (ui.available_height() - status_h - HEADER_HEIGHT).max(row_height);
    let page_rows = compute_page_rows(table_body_height, row_height, row_spacing);

    let ctrl_held = ui.input(|i| i.modifiers.ctrl);
    let mut click = None;

    // Only reserve layout width for the scrollbar when the rows actually
    // don't fit (F1.7: "if there is a scrollbar the column size should
    // shift") - `TableBuilder::available_width` always subtracts the
    // scrollbar width while `vscroll` is enabled, regardless of whether a
    // scrollbar ends up being drawn.
    let needs_scroll = needs_vscroll(
        panel.entries.len(),
        row_height,
        row_spacing,
        table_body_height,
    );

    let mut builder = TableBuilder::new(ui)
        // Distinct per side, so the left and right panels' tables (and their
        // internal `ScrollArea`, which derives its own id from the table's -
        // see the `show` doc comment) never collide, even though both
        // panels build the exact same widgets in the exact same order.
        .id_salt(match side {
            Side::Left => "panel_left_table",
            Side::Right => "panel_right_table",
        })
        .striped(true)
        // `Sense::CLICK` (unlike `Sense::click()`) doesn't add
        // `Sense::FOCUSABLE`, so table rows never become egui focus-
        // traversal targets for Tab/arrow keys.
        .sense(egui::Sense::CLICK)
        .vscroll(needs_scroll)
        .column(Column::remainder().at_least(40.0).clip(true))
        .column(Column::exact(ext_w))
        .column(Column::exact(size_w))
        .column(Column::exact(date_w))
        .max_scroll_height(table_body_height)
        .min_scrolled_height(row_height.min(table_body_height));
    if !panel.entries.is_empty() && scroll_to_cursor {
        // Keep the cursor row scrolled into view (F1.8), with the minimal
        // scroll needed rather than forcing it to the center every frame -
        // but only when the cursor/directory actually changed this frame,
        // so a manual mouse-wheel scroll isn't undone next frame.
        builder = builder.scroll_to_row(panel.cursor, None);
    }

    let table = builder.header(HEADER_HEIGHT, |mut header| {
        header.col(|ui| {
            ui.strong("Name");
        });
        header.col(|ui| {
            ui.strong("Ext");
        });
        header.col(|ui| {
            ui.strong("Size");
        });
        header.col(|ui| {
            ui.strong("Date");
        });
    });

    table.body(|body| {
        body.rows(row_height, panel.entries.len(), |mut row| {
            let idx = row.index();
            let Some(entry) = panel.entries.get(idx) else {
                return;
            };
            let marked = panel.is_marked(idx);
            row.set_selected(active && idx == panel.cursor);

            row.col(|ui| cell_label(ui, &row_name_text(entry), marked));
            row.col(|ui| cell_label(ui, entry.ext(), marked));
            row.col(|ui| cell_label(ui, &row_size_text(entry), marked));
            row.col(|ui| cell_label(ui, &row_date_text(entry), marked));

            let resp = row.response();
            if let Some(outcome) =
                click_outcome(idx, resp.double_clicked(), resp.clicked(), ctrl_held)
            {
                click = Some(outcome);
            }
        });
    });

    ui.label(format_status(&panel.summary()));

    PanelOutput {
        page_rows,
        click,
        drive_selected,
    }
}

/// Draws the path header line, highlighted with the accent colour when this
/// panel is active and muted otherwise (F1.9, section 5 "Colours"), plus a
/// drive-selector combo box (F1.15) showing the current drive letter next to
/// the full path text. Returns the drive root the user picked this frame, if
/// any; `ui/mod.rs` applies it by calling `AppState::select_drive`, the same
/// "report, don't mutate" pattern `click_outcome` uses for row clicks. The
/// combo's drive list ([`list_drives`], which probes every letter `A:` to
/// `Z:` with `Path::exists` and can stall for seconds on a disconnected
/// network drive, Q7) is computed once when the popup opens and cached in
/// `ui`'s per-frame data store for as long as it stays open, rather than on
/// every frame the popup is shown.
fn path_header(ui: &mut Ui, panel: &PanelState, side: Side, active: bool) -> Option<PathBuf> {
    let color = if active {
        ui.visuals().selection.stroke.color
    } else {
        ui.visuals().weak_text_color()
    };
    let current_drive = drive_root(&panel.path);
    let mut drive_selected = None;
    // Keys used to cache the drive list across frames while the combo popup
    // stays open (see the comment where `drives` is computed below).
    let (cache_key, was_open_key) = match side {
        Side::Left => (
            egui::Id::new("panel_left_drive_cache"),
            egui::Id::new("panel_left_drive_was_open"),
        ),
        Side::Right => (
            egui::Id::new("panel_right_drive_cache"),
            egui::Id::new("panel_right_drive_was_open"),
        ),
    };
    let was_open = ui
        .data(|d| d.get_temp::<bool>(was_open_key))
        .unwrap_or(false);
    ui.horizontal(|ui| {
        let response = egui::ComboBox::from_id_salt(match side {
            Side::Left => "panel_left_drive_combo",
            Side::Right => "panel_right_drive_combo",
        })
        .selected_text(drive_combo_label(current_drive.as_deref()))
        .show_ui(ui, |ui| {
            // Only re-probe every drive letter's `.exists()` (list_drives,
            // which can stall on a disconnected network drive, Q7) on the
            // frame the popup actually opens, not on every frame it merely
            // stays open (which would otherwise re-run on every mouse
            // movement over the popup).
            let drives = if was_open {
                ui.data(|d| d.get_temp::<Vec<PathBuf>>(cache_key))
                    .unwrap_or_default()
            } else {
                let fresh = list_drives();
                ui.data_mut(|d| d.insert_temp(cache_key, fresh.clone()));
                fresh
            };
            for drive in drives {
                let is_selected = current_drive.as_deref() == Some(drive.as_path());
                let text = drive_combo_label(Some(&drive));
                // Report the click whenever it would change the panel's
                // folder, including a click on the panel's *current* drive
                // (F1.15: "Choosing one moves that panel to the drive
                // root"), which the old `!is_selected` guard wrongly
                // dropped, e.g. clicking `C:` from `C:\Code\new-project`
                // must still navigate to `C:\`.
                if ui.selectable_label(is_selected, text).clicked() && panel.path != drive {
                    drive_selected = Some(drive);
                }
            }
        });
        let is_open_now = response.inner.is_some();
        ui.data_mut(|d| d.insert_temp(was_open_key, is_open_now));
        // `.truncate()` (F1.7's Name column already cuts long names off with
        // an ellipsis the same way) is essential, not cosmetic: a plain
        // `ui.label` here has no wrap and no clip, so `Ui::wrap_mode`
        // defaults to `TextWrapMode::Extend` inside this `horizontal`'s
        // non-wrapping layout (see `egui::Ui::wrap_mode`), and an `Extend`
        // label is laid out at its full natural text width regardless of
        // how much room is actually left. For a long path that natural
        // width is far wider than the panel column - and because
        // `Ui::horizontal` allocates the space its child actually used
        // (`Ui::scope_dyn` -> `advance_cursor_after_rect` ->
        // `Placer::expand_to_include_rect`), that oversized label rect
        // widens *this whole panel's* `Ui::max_rect`/cursor for the rest of
        // the frame. Everything painted below in the same `Ui` - the
        // `TableBuilder`'s `Column::remainder()` - then measures
        // `ui.available_width()` against that corrupted, far-too-wide
        // rect, so the Name column (and everything after it) is sized and
        // positioned way off, which paints past the panel's real screen
        // area and over the other panel (this is the actual mechanism
        // behind the long-path rendering corruption bug: a pure layout/
        // paint overflow, not `AppState`/`PanelState` being wrong - Tab
        // always moved the highlight to the right place because the
        // underlying cursor/active state was fine all along).
        // `Truncate` keeps the label's own allocated rect within
        // `available_width` (`egui::widgets::Label::layout_in_ui`: `Wrap`
        // and `Truncate` both set `layout_job.wrap.max_width =
        // available_width`, only `Extend` sets it to `f32::INFINITY`), so
        // it can no longer blow out this `Ui`'s width. `Label`'s default
        // `show_tooltip_when_elided(true)` then shows the full path on
        // hover for free whenever it actually got cut off, so the user can
        // still always see exactly where they are (no explicit
        // `on_hover_text` needed).
        ui.add(
            egui::Label::new(
                RichText::new(panel.path.display().to_string())
                    .color(color)
                    .strong(),
            )
            .truncate(),
        );
    });
    ui.separator();
    drive_selected
}

/// The drive root a path is on (e.g. `C:\` for `C:\Code\new-project`, or
/// `\\server\share\` for a UNC path), used both to mark the current drive in
/// the combo box and to compare against [`crate::fs::list_drives`]'s entries,
/// which are built the same way (`fs/listing.rs::list_drives`).
/// `Path::ancestors` walks from `path` up to its root inclusive (its very
/// last ancestor is the root, e.g. `C:\`, for an absolute path, but the
/// empty path `""` for a relative one, *not* `None` either way), so this
/// filters for an ancestor that actually `has_root()`;
/// `PanelState` never holds a relative path in practice, but a caller that
/// somehow did would get `None` here rather than a nonsensical empty-string
/// drive.
pub fn drive_root(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .last()
        .filter(|p| p.has_root())
        .map(Path::to_path_buf)
}

/// The drive combo box's label for one drive root: just the letter and colon
/// (`C:` for `C:\`), so it doesn't visually clash with the full path text
/// shown right next to it. Falls back to `"?"` for the rare case of a
/// relative current path ([`drive_root`] returning `None`).
fn drive_combo_label(drive: Option<&Path>) -> String {
    match drive.and_then(|d| d.to_str()) {
        Some(text) => text.trim_end_matches(['\\', '/']).to_string(),
        None => "?".to_string(),
    }
}

/// Renders one cell's text, in red when the row is marked (F1.12, section 5
/// "Colours"), plain otherwise.
fn cell_label(ui: &mut Ui, text: &str, marked: bool) {
    if marked {
        ui.label(RichText::new(text).color(Color32::RED));
    } else {
        ui.label(text);
    }
}

/// Measures the pixel width of `text` in `font_id`, using the current
/// `egui::Context`'s font metrics.
fn measure_text(ui: &Ui, text: &str, font_id: FontId) -> f32 {
    ui.fonts_mut(|f| {
        f.layout_no_wrap(text.to_string(), font_id, Color32::WHITE)
            .size()
            .x
    })
}

/// The vertical space reserved for the one-line status text below the table.
fn status_line_height(ui: &Ui) -> f32 {
    ui.text_style_height(&TextStyle::Body) + ui.spacing().item_spacing.y * 2.0
}

/// A fixed column's width, given the measured pixel width of its widest
/// possible value (F1.7): the text width plus room for cell padding.
pub fn column_width(text_width: f32) -> f32 {
    (text_width + COLUMN_PADDING).max(0.0)
}

/// How many full rows fit in `available_height`, used to keep
/// `AppState::page_rows` (PageUp/PageDown, F1.8) in sync with the actual
/// visible height. `egui_extras::TableBuilder` places rows `row_height +
/// row_spacing` apart (not just `row_height`), but the last visible row
/// doesn't need trailing spacing after it, so `n` rows need
/// `n * (row_height + row_spacing) - row_spacing` of height; solving that
/// for the largest `n` that fits in `available_height` gives
/// `floor((available_height + row_spacing) / (row_height + row_spacing))`.
/// Always at least 1, so PageUp/PageDown still move by a full row even in a
/// very short or degenerate (zero/negative/NaN height or row height)
/// window rather than becoming a no-op.
pub fn compute_page_rows(available_height: f32, row_height: f32, row_spacing: f32) -> usize {
    let pitch = row_height + row_spacing;
    if pitch <= 0.0 {
        return 1;
    }
    (((available_height + row_spacing) / pitch).floor() as isize).max(1) as usize
}

/// Whether the table body actually needs a vertical scrollbar: whether all
/// `entry_count` rows (each taking `row_height + row_spacing`, the same
/// pitch `egui_extras::TableBuilder` spaces rows at, except the last row
/// which doesn't need trailing spacing after it - see
/// [`compute_page_rows`]) fit in `available_height`. Passed to
/// `TableBuilder::vscroll` so the scrollbar's layout width is only reserved
/// when a scrollbar is actually shown (F1.7: "if there is a scrollbar the
/// column size should shift").
pub fn needs_vscroll(
    entry_count: usize,
    row_height: f32,
    row_spacing: f32,
    available_height: f32,
) -> bool {
    entry_count > 0
        && entry_count as f32 * (row_height + row_spacing) - row_spacing > available_height
}

/// The Name-column text (F1.4/F1.5): directories and `..` in `[brackets]`,
/// files as their name without extension.
pub fn row_name_text(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::Dir | EntryKind::Parent => format!("[{}]", entry.display_name()),
        EntryKind::File => entry.display_name().to_string(),
    }
}

/// The Size-column text (F1.5): `<DIR>` for directories and `..`, the
/// thousands-separated byte count for files.
pub fn row_size_text(entry: &Entry) -> String {
    match entry.kind {
        EntryKind::Dir | EntryKind::Parent => "<DIR>".to_string(),
        EntryKind::File => format_size(entry.size),
    }
}

/// The Date-column text (F1.6): the formatted modification time, or blank
/// when there is none (for example `..`, whose `modified` is always `None`).
pub fn row_date_text(entry: &Entry) -> String {
    match entry.modified {
        Some(t) => format_date(t),
        None => String::new(),
    }
}

/// What a row's mouse response means this frame (Q3), or `None` if nothing
/// happened. Takes plain booleans (rather than an `egui::Response`) so it is
/// unit-testable without a window. Double-click takes priority over a plain
/// click, since a double-click's second click also reports as `clicked()`.
pub fn click_outcome(
    idx: usize,
    double_clicked: bool,
    clicked: bool,
    ctrl_held: bool,
) -> Option<PanelClick> {
    if double_clicked {
        Some(PanelClick::Open(idx))
    } else if clicked {
        Some(if ctrl_held {
            PanelClick::CtrlMark(idx)
        } else {
            PanelClick::Cursor(idx)
        })
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn file(name: &str, size: u64, modified: Option<SystemTime>) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::File,
            size,
            modified,
            hidden: false,
        }
    }

    fn dir(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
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

    #[test]
    fn column_width_adds_padding_and_never_goes_negative() {
        assert_eq!(column_width(0.0), COLUMN_PADDING);
        assert_eq!(column_width(50.0), 50.0 + COLUMN_PADDING);
        assert_eq!(column_width(-100.0), 0.0);
    }

    #[test]
    fn compute_page_rows_examples() {
        // 10 rows of 20.0 with no spacing exactly fit in 200.0.
        assert_eq!(compute_page_rows(200.0, 20.0, 0.0), 10);
        // Partial rows don't count.
        assert_eq!(compute_page_rows(195.0, 20.0, 0.0), 9);
        // Less than one row still pages by at least 1 (never a no-op).
        assert_eq!(compute_page_rows(5.0, 20.0, 0.0), 1);
    }

    #[test]
    fn compute_page_rows_accounts_for_row_spacing() {
        // egui_extras's default item spacing (3.0) between rows: naively
        // dividing 200.0 / 18.0 would say 11 rows fit, but each row after
        // the first also costs 3.0 of spacing, so only 9 whole rows fit
        // (9 rows: 9 * 18 + 8 * 3 = 186 <= 200; 10 rows: 10 * 18 + 9 * 3 =
        // 207 > 200).
        assert_eq!(compute_page_rows(200.0, 18.0, 3.0), 9);
        // Exactly enough room for 5 rows plus the spacing between them
        // (5 * 18 + 4 * 3 = 102).
        assert_eq!(compute_page_rows(102.0, 18.0, 3.0), 5);
        // One byte short of that still only fits 4.
        assert_eq!(compute_page_rows(101.0, 18.0, 3.0), 4);
    }

    #[test]
    fn compute_page_rows_never_panics_or_returns_zero_on_degenerate_input() {
        assert_eq!(compute_page_rows(0.0, 20.0, 3.0), 1);
        assert_eq!(compute_page_rows(-50.0, 20.0, 3.0), 1);
        assert_eq!(compute_page_rows(200.0, 0.0, 0.0), 1);
        assert_eq!(compute_page_rows(200.0, -1.0, 0.0), 1);
        assert_eq!(compute_page_rows(f32::NAN, 20.0, 3.0), 1);
    }

    #[test]
    fn needs_vscroll_examples() {
        // 10 rows of pitch 21.0 (18.0 + 3.0), minus one trailing spacing
        // (9 * 3.0 = 189.0, not 10 * 3.0 = 210.0), need 10*18+9*3 = 207.0,
        // which doesn't fit in 200.0.
        assert!(needs_vscroll(10, 18.0, 3.0, 200.0));
        // The same 10 rows fit comfortably in 300.0.
        assert!(!needs_vscroll(10, 18.0, 3.0, 300.0));
        // No rows never need a scrollbar.
        assert!(!needs_vscroll(0, 18.0, 3.0, 0.0));
    }

    #[test]
    fn needs_vscroll_exact_boundary_fits_without_scrollbar() {
        // 5 rows of height 18.0 with 3.0 spacing between them need exactly
        // 5*18 + 4*3 = 102.0 (not 5*(18+3) = 105.0, which would wrongly
        // demand one trailing spacing too many and report a scrollbar as
        // needed when the rows actually fit exactly).
        assert!(!needs_vscroll(5, 18.0, 3.0, 102.0));
        // One byte short doesn't fit.
        assert!(needs_vscroll(5, 18.0, 3.0, 101.0));
    }

    #[test]
    fn row_name_text_examples() {
        assert_eq!(row_name_text(&parent()), "[..]");
        assert_eq!(row_name_text(&dir(".git")), "[.git]");
        assert_eq!(row_name_text(&file("CLAUDE.md", 0, None)), "CLAUDE");
        assert_eq!(row_name_text(&file("README", 0, None)), "README");
    }

    #[test]
    fn row_size_text_examples() {
        assert_eq!(row_size_text(&parent()), "<DIR>");
        assert_eq!(row_size_text(&dir("zeta")), "<DIR>");
        assert_eq!(row_size_text(&file("a.txt", 1234, None)), "1,234");
        assert_eq!(row_size_text(&file("b.txt", 0, None)), "0");
    }

    #[test]
    fn row_date_text_blank_when_no_modified_time() {
        assert_eq!(row_date_text(&parent()), "");
        assert_eq!(row_date_text(&dir("zeta")), "");
    }

    #[test]
    fn row_date_text_formats_modified_time() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(0);
        // Not asserting the exact string (depends on the local timezone),
        // just that a `Some` modified time is not left blank.
        assert_ne!(row_date_text(&file("a.txt", 0, Some(t))), "");
    }

    #[test]
    fn click_outcome_plain_click_moves_cursor() {
        assert_eq!(
            click_outcome(3, false, true, false),
            Some(PanelClick::Cursor(3))
        );
    }

    #[test]
    fn click_outcome_ctrl_click_toggles_mark() {
        assert_eq!(
            click_outcome(3, false, true, true),
            Some(PanelClick::CtrlMark(3))
        );
    }

    #[test]
    fn click_outcome_double_click_opens_regardless_of_ctrl() {
        assert_eq!(
            click_outcome(3, true, true, false),
            Some(PanelClick::Open(3))
        );
        assert_eq!(
            click_outcome(3, true, true, true),
            Some(PanelClick::Open(3))
        );
    }

    #[test]
    fn click_outcome_no_interaction_is_none() {
        assert_eq!(click_outcome(3, false, false, false), None);
        assert_eq!(click_outcome(3, false, false, true), None);
    }

    #[test]
    fn drive_root_examples() {
        assert_eq!(
            drive_root(Path::new(r"C:\Code\new-project")),
            Some(PathBuf::from(r"C:\"))
        );
        assert_eq!(drive_root(Path::new(r"D:\")), Some(PathBuf::from(r"D:\")));
    }

    #[test]
    fn drive_root_is_none_for_a_relative_path() {
        // `Path::ancestors().last()` never returns `None` (a relative path's
        // last ancestor is `Some("")`), so this must be reached through the
        // `has_root()` filter, not a bare `None` from `.last()`.
        assert_eq!(drive_root(Path::new(r"foo\bar")), None);
        assert_eq!(drive_root(Path::new("relative")), None);
    }

    #[test]
    fn drive_root_of_a_unc_path_is_the_share_root() {
        assert_eq!(
            drive_root(Path::new(r"\\server\share\x")),
            Some(PathBuf::from(r"\\server\share\"))
        );
    }

    #[test]
    fn drive_combo_label_examples() {
        assert_eq!(drive_combo_label(Some(Path::new(r"C:\"))), "C:");
        assert_eq!(drive_combo_label(None), "?");
    }

    /// Regression test for the long-path rendering corruption bug: an
    /// unbounded (`Extend`-wrap) path label overflows its `Ui`'s allotted
    /// width, and because `Ui::horizontal` allocates space for whatever its
    /// child actually used, that overflow widens the *whole panel's*
    /// `Ui::max_rect`/cursor for the rest of the frame - which is what then
    /// throws off the table's column layout painted right below it (see the
    /// long comment above the `path_header` call site this exercises).
    /// Drives `path_header` itself (not a simplified stand-in) through a
    /// real, headless `egui::Context`, with the panel's `Ui` deliberately
    /// narrower than the path text, and asserts the `Ui` doesn't end up
    /// wider than it was given - which only holds if the label is
    /// truncated/clipped rather than left to overflow.
    #[test]
    fn path_header_of_a_long_path_does_not_widen_the_panel_ui() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        // Deliberately much narrower than a temp directory's path text
        // rendered at the default font size (but still wide enough for the
        // drive combo box's own minimum width, which isn't the thing under
        // test here), so an unbounded label would blow this width out by a
        // wide margin if truncation ever regressed.
        let narrow_width: f32 = 250.0;
        let mut ui_width_after: f32 = 0.0;

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(narrow_width, 100.0), |ui| {
                let _ = path_header(ui, &panel, Side::Left, true);
                ui_width_after = ui.min_rect().width();
            });
        });
        // `FullOutput::textures_delta` must be explicitly consumed/cleared
        // (normally by uploading it to a renderer), or egui panics on drop
        // as a safeguard against silently leaking GPU textures - irrelevant
        // to this headless layout-only test.
        output.textures_delta.clear();

        // Generous slack above `narrow_width` for the combo box/spacing/
        // rounding - the point isn't pixel-perfect containment, it's that
        // the label must not have been laid out at its full, unclamped
        // natural width (which for a temp-dir path is several hundred
        // pixels wider than this).
        let max_allowed = narrow_width + 60.0;
        assert!(
            ui_width_after <= max_allowed,
            "path header overflowed its panel's Ui: {ui_width_after} > {max_allowed}"
        );
    }

    /// A short path through the *full* `path_header` (not just the label in
    /// isolation, unlike the boundary test below) must still lay out inside
    /// the room it's given, the same way the long-path regression test
    /// above checks - i.e. the fix doesn't only work for extreme cases, an
    /// ordinary short path is fine too. This can't tell whether the label
    /// text itself got needlessly clipped though (see that test's doc
    /// comment for why: `path_header`'s trailing `ui.separator()` stretches
    /// to fill the available width regardless of the label's own size, so
    /// `ui.min_rect()` here is dominated by the separator, not the label).
    #[test]
    fn path_header_of_a_short_path_stays_within_its_panel_ui() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(r"C:\src");

        let width: f32 = 250.0;
        let mut ui_width_after: f32 = 0.0;
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(width, 100.0), |ui| {
                let _ = path_header(ui, &panel, Side::Left, true);
                ui_width_after = ui.min_rect().width();
            });
        });
        output.textures_delta.clear();

        let max_allowed = width + 60.0;
        assert!(
            ui_width_after <= max_allowed,
            "a short path's header overflowed its panel's Ui: {ui_width_after} > {max_allowed}"
        );
    }

    /// Checks the actual boundary the `.truncate()` fix depends on: it must
    /// only ever *clip* a label that doesn't fit, not also shrink or alter
    /// one that already fits - which would be a regression for the (by far
    /// most common) short-path case that the long-path regression test
    /// above doesn't cover. Exercises the exact label construction
    /// `path_header` uses (`RichText::new(..).strong()` wrapped in
    /// `egui::Label::new(..).truncate()`) directly and inspects the label
    /// widget's own `Response::rect`, rather than going through the full
    /// `path_header`/`ui.min_rect()` as the other tests here do: `
    /// path_header`'s trailing `ui.separator()` always stretches to fill
    /// the available width regardless of the label's own size (egui's
    /// `Separator` docs: "The default is to take up the available
    /// width/height of the parent"), which would swamp the very thing this
    /// test needs to observe. The "just barely too long" boundary width is
    /// derived from the label's own measured natural width at runtime
    /// (via `measure_text`, the same font-metrics helper `show` itself uses
    /// for column sizing) rather than a hard-coded pixel constant, so this
    /// isn't tied to the exact font metrics of whatever machine/egui
    /// version runs it.
    #[test]
    fn truncated_path_label_is_unaltered_when_it_fits_and_clipped_right_at_the_boundary() {
        let path_text = r"C:\src";
        let ctx = egui::Context::default();

        let natural_width = {
            let mut w = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                w = measure_text(ui, path_text, TextStyle::Body.resolve(ui.style()));
            });
            output.textures_delta.clear();
            w
        };
        assert!(natural_width > 0.0, "sanity: the path text has some width");

        let label = || egui::Label::new(RichText::new(path_text.to_string()).strong()).truncate();

        // Ample room (well over the natural width): the label must come
        // out at its own natural width, not shrunk - i.e. `.truncate()`
        // must be a no-op when the text already fits. Wrapped in
        // `ui.horizontal` like `path_header` itself does: that's what
        // makes `Ui::wrap_mode` default to `TextWrapMode::Extend` (see the
        // long comment at the `path_header` call site), so this is the
        // layout context in which a missing `.truncate()` would actually
        // matter, not an ordinary top-down `Ui` (which wraps by default
        // regardless, making this assertion pass even without the fix).
        let mut ample_width: f32 = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(natural_width + 200.0, 30.0), |ui| {
                ui.horizontal(|ui| {
                    ample_width = ui.add(label()).rect.width();
                });
            });
        });
        output.textures_delta.clear();
        assert!(
            (ample_width - natural_width).abs() < 1.0,
            "a path label with ample room was altered by truncation: \
             {ample_width} vs the untruncated natural width {natural_width}"
        );

        // Just barely too little room (a handful of pixels short of the
        // natural width, not the wildly-too-long case the other regression
        // test above uses): must be clipped to fit, not left to overflow.
        let boundary_width = natural_width - 5.0;
        let mut boundary_result: f32 = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(boundary_width, 30.0), |ui| {
                ui.horizontal(|ui| {
                    boundary_result = ui.add(label()).rect.width();
                });
            });
        });
        output.textures_delta.clear();
        assert!(
            boundary_result <= boundary_width + 1.0,
            "a path label only a few pixels too wide for its available \
             width overflowed instead of being clipped: \
             {boundary_result} > {boundary_width}"
        );
    }
}
