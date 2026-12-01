//! Renders one panel: the path header, the Name/Ext/Size/Date table and the
//! status line (F1.7, F1.9, F1.14), plus mouse interaction (click,
//! double-click, Ctrl+click - Q3; the F39.6 drag-out gesture, T177). This
//! module never mutates [`PanelState`] or [`crate::app::AppState`] itself;
//! [`show`] takes a read-only `&PanelState` and returns a [`PanelOutput`]
//! describing what happened, and `ui/mod.rs` applies that to `AppState`
//! (moving the cursor, activating a panel, toggling a mark, opening a
//! directory, or starting a drag out), the same way it already turns
//! keyboard events into [`crate::command::Command`]s.
//!
//! As much of the logic as makes sense without a live `egui::Context` is
//! kept in small, plain functions ([`column_width`], [`compute_page_rows`],
//! [`needs_vscroll`], [`row_name_text`], [`row_size_text`], [`row_date_text`],
//! [`click_outcome`], [`drag_start_row`]) so it can be unit-tested without
//! opening a window, matching the egui-free-where-possible approach already
//! used in `panel.rs`/`app.rs`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use egui::{Align, Color32, FontId, Label, Layout, RichText, TextStyle, Ui};
use egui_extras::{Column, Size, StripBuilder, TableBuilder};

use crate::app::{BookmarkMenu, ConnectingView, DriveMenu, QuickSearch, SearchStatus, Side};
use crate::connecting::format_line;
use crate::format::{elide_path_front, format_date, format_size, format_status, ELLIPSIS};
use crate::fs::{list_drives, Entry, EntryKind, SortColumn, SortDirection};
use crate::icons::{drive_icon_key, icon_key};
use crate::net::server_of_path;
use crate::panel::{DirSize, PanelState};
use crate::remote::{ServerKey, SkipKind};
use crate::settings::{bookmark_password_key, DriveSelector, MatchMode};
use crate::shellmenu::ContextTarget;
use crate::ui::icons::{IconCache, ICON_SIZE};
use crate::ui::palette::{
    blend_towards, set_list_selection, set_text_field_selection, Palette, CONTAINER_RADIUS,
    CONTROL_RADIUS,
};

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

/// The Name column's own floor (F1.7: `Column::remainder().at_least(..)`
/// below) - below this width the Name column stops shrinking any further.
/// This is the plain `at_least` floor passed to the table unconditionally,
/// regardless of icons (T89 fix round 2/3, UX review MAJOR regression - see
/// the `at_least` call site's own comment for why a separate icons-on floor
/// there turned out to be unnecessary). [`name_min_width`] (T89/F25, UX
/// review finding 16) grows this by the icon slot's own width when icons
/// are on, but only for [`shrink_date_width`]'s (T58/F1.6, UX review finding
/// 11) own budget - working out how much of the panel's width is left for
/// the Date column once Name's floor and the Ext/Size columns are accounted
/// for - not for the `at_least` floor itself.
const NAME_MIN_WIDTH: f32 = 40.0;

/// F28.7's header mark geometry: the gap, in px, between the title's right
/// edge and the mark's left edge.
const SORT_MARK_GAP: f32 = 4.0;
/// F28.7's header mark geometry: the mark's width, in px.
const SORT_MARK_WIDTH: f32 = 7.0;
/// F28.7's header mark geometry: the mark's height, in px.
const SORT_MARK_HEIGHT: f32 = 4.0;

/// F23.6: the drive combo's own selected text while the panel is in an open
/// share, in place of a drive letter.
const UNC_COMBO_LABEL: &str = r"\\";

/// F41 (T207, 5.21 "Spacing invariant"): the drive combo's own selected text
/// while the panel shows a remote (SFTP/SCP/FTPS) folder, in place of a
/// drive letter - the parallel of [`UNC_COMBO_LABEL`] above, chosen to fit
/// the combo's fixed width the same way `\\` does.
const REMOTE_COMBO_LABEL: &str = "//";

/// F39.6/Q199 (5.19 "Drag out", T177): the distance, in points, the pointer
/// must travel from the press origin before a press-and-drag on a row starts
/// a drag out. This is egui's own click/drag distance
/// (`egui::InputOptions::max_click_dist`, 6.0 by default) rather than the
/// Windows `SM_CXDRAG`/`SM_CYDRAG` drag rectangle Q199 also considered and
/// rejected - a plain, hard-coded `6.0` here (not read from the live
/// `InputOptions`) matches Q199's own wording ("That is egui's own click
/// distance") and keeps the drag-start check below independent of whatever
/// a caller's style happens to set `max_click_dist` to.
const DRAG_START_DISTANCE: f32 = 6.0;

/// What a mouse action on a row means, before it is turned into a change to
/// `AppState` (Q3):
/// - a plain click moves the cursor there and activates the panel;
/// - Ctrl+click toggles the mark there and activates the panel, without
///   moving the cursor;
/// - Shift+click (F48) marks the range from the panel's cursor to the
///   clicked row and moves the cursor there;
/// - a double-click acts like Enter;
/// - a click on the empty area below the last row (F47) only activates the
///   panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelClick {
    Cursor(usize),
    CtrlMark(usize),
    Open(usize),
    ShiftMark(usize),
    Background,
}

/// F46.1/F46.5 (5.25, T243): a right-click release on this panel this frame -
/// a row (including `[..]`) or the empty area below the last row. `pos` is
/// egui's own `PointerState::interact_pos()` at the release, in points (the
/// same per-panel value [`drag_start_row`]'s own gesture detection already
/// reads for `press_origin`/`interact_pos`, reused here rather than asking
/// each row's own `Response::interact_pointer_pos()` - it is one global
/// pointer position regardless of which row the hit-test lands on); `ui/
/// mod.rs` converts it to the main window's client-area physical pixels
/// (`* ctx.pixels_per_point()`) before calling `AppState::context_click`.
/// `shift` is whether Shift was held at the release (F46.5, Q270). Reported
/// the same way as `click`/`drag_start` rather than applied directly (see the
/// module doc comment): `AppState::context_click` (T241) decides whether a
/// menu is actually allowed (F46.10), this module stays free of that logic.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ContextClick {
    pub target: ContextTarget,
    pub pos: egui::Pos2,
    pub shift: bool,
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
    /// F20.4: the index (into the menu's own list) of the entry the user
    /// clicked in this panel's drive menu this frame, if any. `ui/mod.rs`
    /// applies it with `AppState::choose_drive`.
    pub drive_menu_choice: Option<usize>,
    /// F20.5: the user clicked somewhere outside this panel's drive menu this
    /// frame (not on the frame the menu opened). `ui/mod.rs` applies it with
    /// `AppState::close_drive_menu`.
    pub drive_menu_dismissed: bool,
    /// F24.8 (T78): the index (into `chrome.bookmarks`) of the row the user
    /// clicked in this panel's bookmark popup this frame, if any. `ui/mod.rs`
    /// applies it with `AppState::jump_to_bookmark`.
    pub bookmark_choice: Option<usize>,
    /// F24.8 (T78): the user clicked somewhere outside this panel's bookmark
    /// popup this frame (not on the frame the popup opened, and not on the
    /// hint/empty-list/error lines, which are inside the popup's own `Area`).
    /// `ui/mod.rs` applies it with `AppState::close_bookmark_menu`.
    pub bookmark_dismissed: bool,
    /// F23.2: the user clicked this panel's path label this frame (only ever
    /// `true` while this panel is *not* already in edit mode - the label
    /// isn't even drawn once it is, see [`path_header_shown`]). `ui/mod.rs`
    /// applies it with `AppState::begin_path_edit`.
    pub path_clicked: bool,
    /// F39.1/F39.2/T175 (5.19 "Outline"): this panel's whole rectangle, from
    /// the path header through the status line - captured as `ui.max_rect()`
    /// before anything else in [`show`] is drawn, so it is exactly the
    /// column `ui/mod.rs`'s `Ui::columns` call handed this side, unaffected
    /// by whatever is actually painted inside it. `ui/mod.rs` keeps this in
    /// `panel_rects` for the *next* frame's drag-in hit test (F39.1, Q195);
    /// `show` itself also uses it this same frame, to paint the outline
    /// (`PanelChrome::drop_target`) just inside this exact rect.
    pub panel_rect: egui::Rect,
    /// F39.6/Q199/T177 (5.19 "Drag out"): the row index a press-and-drag
    /// gesture fired on this frame, if any - the first frame in which the
    /// press is still down and attributed to a draggable row (not `[..]`,
    /// not a share list's rows, and not a popup painted over it -
    /// `Response::is_pointer_button_down_on()`), and the pointer has moved
    /// more than [`DRAG_START_DISTANCE`] from that press's origin
    /// ([`drag_start_row`]). Reported the same way as `click` rather than
    /// applied directly (see the module doc comment); `ui/mod.rs` turns a
    /// `Some` into `AppState::start_drag_out(side, row)`.
    pub drag_start: Option<usize>,
    /// F46.1/F46.5/T243 (5.25): the right-click release this frame, if any -
    /// on a row (`Sense::CLICK`'s own `secondary_clicked()`, alongside the
    /// existing primary-only `click_outcome`) or on the empty area below the
    /// last row ([`ContextClick`]'s own doc comment). `ui/mod.rs` turns a
    /// `Some` into `AppState::context_click(side, c.target, c.shift, ..)`.
    pub context_click: Option<ContextClick>,
    /// F51.4/T270 (5.28, Q322): the user clicked this panel's `Cancel`
    /// button this frame, while [`PanelChrome::connecting`] was `Some` -
    /// reported the same way as `click` rather than applied directly (see
    /// the module doc comment); `ui/mod.rs` turns a `true` into
    /// `AppState::cancel_connect(side)`. Always `false` while `connecting`
    /// is `None` (there is no button to click).
    pub cancel_connect: bool,
}

/// [`show`]'s per-frame rendering context beyond the panel's own state,
/// bundled into one parameter (mirroring `ui/dialogs.rs`'s `TextModalParams`)
/// so `show` stays under clippy's `too_many_arguments` limit: `search`/`mode`
/// (T27, F8.3/F8.12) and `palette` (T29, F9.1) are documented on `show`
/// itself. `drive_selector` and `drives` (T38, F18) pick the path header's
/// F1.15 combo box (`DriveSelector::Combo`, unchanged) or F18.2's one-
/// button-per-drive row (`DriveSelector::Buttons`) - `drives` is only read
/// in the latter mode (the combo still lists drives lazily itself, DESIGN.md
/// 5.4 "Drive list"), and is expected to already be in drive-letter order,
/// same as `crate::fs::list_drives`'s own result (which is what
/// `ui/mod.rs` caches into `AppState::drives` for this).
///
/// `drive_menu` (T61, F20.2) is `Some` only on the side whose drive menu is
/// open (`ui/mod.rs` filters it per side); `show` draws the popup over the
/// panel's drive selector when it is.
pub struct PanelChrome<'a> {
    pub search: Option<&'a QuickSearch>,
    pub mode: MatchMode,
    pub palette: &'a Palette,
    pub drive_selector: DriveSelector,
    pub drives: &'a [PathBuf],
    pub drive_menu: Option<&'a DriveMenu>,
    /// F24.2/T78: `Some` only on the side whose bookmark popup is open
    /// (`ui/mod.rs` filters it per side, the same way `drive_menu` above is) -
    /// `show` draws the popup over the panel's table area when it is. Unlike
    /// `DriveMenu` (which carries its own drive list), the bookmark list
    /// itself lives only in `AppState::settings.bookmarks.paths` - `bookmarks`
    /// below carries it in.
    pub bookmark_menu: Option<&'a BookmarkMenu>,
    /// F24.2/T78: the bookmark list, in saved order - the same list for both
    /// sides (there is only one list, `AppState::settings.bookmarks.paths`),
    /// only read while `bookmark_menu` above is `Some` for this side, the
    /// same "pass the real data, `show` only reads it when relevant" contract
    /// `drives` already has for buttons mode.
    pub bookmarks: &'a [String],
    /// F41.17's cache (Q230, task T208): `AppState::saved_password_keys`,
    /// read while `bookmark_menu` above is `Some`, exactly the way
    /// `bookmarks` is - every key with a saved password, so
    /// [`bookmark_menu_popup`] can show each remote bookmark's own
    /// [`PASSWORD_SAVED_MARKER`] without a store round-trip of its own.
    pub saved_password_keys: &'a HashSet<ServerKey>,
    /// F23.3: the status text of this panel's pending network read, shown in
    /// place of F1.14's status text on the same line (`AppState::pending_status`).
    pub pending: Option<&'a str>,
    /// F23.6: this panel's current path as the user sees it
    /// (`AppState::display_path`) - a UNC path (`\\srv\share\docs`) while the
    /// panel is inside an open share, the local path unchanged otherwise.
    /// [`path_header`] paints this (and its front-elision/tooltip) instead of
    /// `panel.path.display()` directly, so a share's real, local mount path
    /// (kept in `panel.path` itself for the file operations that need it,
    /// T69) never leaks into anything the header shows or hovers.
    pub shown_path: &'a str,
    /// F23.2: `Some` exactly on the one side whose path header is in edit
    /// mode (`AppState::path_edit`, filtered by side the same way
    /// `drive_menu` above is) - `path_header_shown` draws an editable field
    /// instead of the plain label while this is `Some`. `text` is a local,
    /// caller-owned copy of `AppState::path_edit`'s own text, not a live
    /// reference into `AppState` itself (this module never mutates
    /// `PanelState`/`AppState`, see the module doc comment): `ui/mod.rs`
    /// clones it in before `show` runs, and writes back whatever the field's
    /// own in-place typing left it with afterwards.
    pub path_edit: Option<PathEditChrome<'a>>,
    /// F25 (T84): the icon cache, shared by both panels - `ui/mod.rs` passes
    /// `Some(&mut self.icons)` to this side's `show` call, then the other
    /// side's, one after the other (never both at once). `None` means no
    /// icons at all: no slot is drawn and the Name cell is exactly as before
    /// F25 (F25.1's "when icons are off"); existing tests pass `None`. A
    /// `Some` cache with `shows_icons() == false` (icons off at the provider
    /// level, F25.7) draws no slot either - see the Name cell's own code in
    /// [`show`].
    pub icons: Option<&'a mut IconCache>,
    /// F39.1/F39.2/T175 (5.19 "Outline"): `true` exactly when this side is
    /// the current OS drag-in drop target (`ui/mod.rs`'s `drop_hover`,
    /// computed before either panel was built this frame) - `show` paints
    /// the 2 px `accent` outline just inside [`PanelOutput::panel_rect`]
    /// when this is `true`, and nothing extra at all otherwise. Existing
    /// tests pass `false`.
    pub drop_target: bool,
    /// F51.1/F51.2/T270 (5.28, Q315/Q316/Q324): `Some` exactly while this
    /// side's pending request has `AppState::connecting_view` latched -
    /// `show` then draws the Connecting view (heading, scrolling log,
    /// `Cancel`) inside the table area instead of the `TableBuilder`, in
    /// exactly the rect the table would otherwise take; the path header,
    /// drive selector and status line are unaffected (unchanged, read from
    /// `shown_path`/`pending` as always). `None` is today's plain table.
    pub connecting: Option<ConnectingView<'a>>,
}

/// [`PanelChrome::path_edit`]'s payload (F23.2): the field's current text
/// (a local copy, see that field's own doc comment) and whether this is the
/// first frame since `AppState::begin_path_edit` opened it - the frame
/// `path_header_shown` gives the field keyboard focus and selects all of its
/// text, mirroring `AppState::path_edit`'s own `focus_pending` flag.
pub struct PathEditChrome<'a> {
    pub text: &'a mut String,
    pub focus_pending: bool,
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
///
/// `search` (T27, F8.3) is `Some` exactly when *this* panel currently has an
/// open quick search (`ui/mod.rs` only ever passes `state.search.as_ref()`
/// for the active side, `None` for the other - the search always belongs to
/// the active panel, F8.13) - when it is, the status line below the table is
/// replaced by the quick-search line instead (`quick_search_line_text`,
/// F8.3), with the F8.6 no-match/invalid-pattern suffix appended in
/// `palette.error_text` when `search.status` calls for one. `mode` is the
/// current `quick_search.mode` setting (F8.12), used for the line's
/// `<Mode>:` prefix regardless of whether `search` is `Some` this frame.
///
/// `palette` (T29, F9.1/F9.9) is this frame's resolved theme colours, used
/// directly for everything DESIGN.md section 5.2's "Colours (F9)" rule says
/// this module paints itself rather than through `egui::Visuals` alone: the
/// table area's `list_background`, the cursor row's `cursor_background`
/// (inside the table's `Ui` only), cell text (`marked_text`/`cursor_text`/
/// `text`), the path header (`active_header`/`muted_text`) and the F8 line
/// (`text` plus the F8.6 suffix's `error_text`).
pub fn show(
    ui: &mut Ui,
    panel: &PanelState,
    side: Side,
    active: bool,
    scroll_to_cursor: bool,
    chrome: PanelChrome,
) -> PanelOutput {
    let PanelChrome {
        search,
        mode,
        palette,
        drive_selector,
        drives,
        drive_menu,
        bookmark_menu,
        bookmarks,
        saved_password_keys,
        pending,
        shown_path,
        path_edit,
        mut icons,
        drop_target,
        connecting,
    } = chrome;
    // F39.1/F39.2/T175: captured before anything else below is drawn, so
    // this is exactly the column `ui/mod.rs`'s `Ui::columns` call handed
    // this side (F19.7: reading it here changes no layout) - "the whole
    // rectangle, from the path header through the status line" (5.19
    // "Outline").
    let panel_rect = ui.max_rect();
    let header = path_header_shown(
        ui,
        panel,
        side,
        active,
        drive_selector,
        drives,
        palette,
        shown_path,
        path_edit,
        icons.as_deref_mut(),
    );
    let drive_selected = header.drive_selected;

    // F20.2/F20.5 (T61): the drive menu popup, if this side's menu is open.
    // Whether it was already shown on the previous frame is tracked here,
    // because only this function sees every frame of this side's popup (see
    // `drive_menu_popup`'s `just_opened` parameter).
    let was_open_key = egui::Id::new(match side {
        Side::Left => "panel_left_drive_menu_was_open",
        Side::Right => "panel_right_drive_menu_was_open",
    });
    let menu_was_open = ui
        .data(|d| d.get_temp::<bool>(was_open_key))
        .unwrap_or(false);
    ui.data_mut(|d| d.insert_temp(was_open_key, drive_menu.is_some()));
    let (drive_menu_choice, drive_menu_dismissed) = match drive_menu {
        Some(menu) => drive_menu_popup(
            ui.ctx(),
            menu,
            side,
            header.selector_rect,
            drive_selector,
            !menu_was_open,
            palette,
            icons.as_deref_mut(),
        ),
        None => (None, false),
    };

    // Solid (not floating) scroll bars take real layout space, so the Name
    // column shrinks to make room for the scrollbar instead of content
    // being covered by it (F1.7 / DESIGN.md "Table layout"). Scoped to this
    // panel's `Ui` only, via `Ui::style_mut` (see the T7 report for why this
    // differs from the design's `ctx.style_mut(..)` sketch).
    let ColumnMetrics {
        ext_w,
        size_w,
        full_date_w,
        min_date_w,
    } = panel_column_metrics(ui);

    let row_height = ui.text_style_height(&TextStyle::Body) + ROW_PADDING;
    // `egui_extras::TableBuilder` spaces successive rows `row_height +
    // item_spacing.y` apart (not just `row_height`), so both the page size
    // (F1.8) and the "is a scrollbar actually needed" check below must
    // account for that spacing, not just the row height alone.
    let row_spacing = ui.spacing().item_spacing.y;
    let status_h = status_line_height(ui);

    let ctrl_held = ui.input(|i| i.modifiers.ctrl);
    // F46.5/Q270/T243: read once, here, alongside `ctrl_held` above, rather
    // than inside the row/empty-area closures below (which would need their
    // own `ui.input` access to a `Ui` that, by then, belongs to
    // `egui_extras`' table machinery, not this one) - the same "read the raw
    // pointer/modifier state once per panel" pattern `press_origin`/
    // `interact_pos` just below already uses for the drag-out gesture.
    let shift_held = ui.input(|i| i.modifiers.shift);
    let mut click = None;
    let mut context_click: Option<ContextClick> = None;
    let mut page_rows = 1;
    // F51.4/T270: set from [`connecting_view`]'s return value, inside the
    // strip cell below, only while `connecting` is `Some` - stays `false`
    // otherwise (`PanelOutput::cancel_connect`'s own doc comment).
    let mut cancel_connect = false;

    // F39.6/Q199/T177 (5.19 "Drag out"): the raw pointer state this frame -
    // read once, here, rather than per row, since none of it depends on
    // which row (if any) the press landed on. `press_origin`/`interact_pos`
    // are egui's own `PointerState` fields (`press_origin`: "where did the
    // current click/drag originate - `None` if no mouse button is down";
    // `interact_pos`: the position to use "if you detect a click or drag and
    // want to know where it happened"), read directly instead of through
    // `Response::dragged()`/`drag_started()` - those are driven by egui's
    // own time-based `is_decidedly_dragging` (Q199 explicitly rejects that:
    // "a long press without moving is still a click", which
    // `is_decidedly_dragging` does not guarantee once `max_click_duration`
    // has simply elapsed).
    let (press_origin, interact_pos) =
        ui.input(|i| (i.pointer.press_origin(), i.pointer.interact_pos()));
    let drag_distance = press_origin
        .zip(interact_pos)
        .map(|(origin, pos)| origin.distance(pos));
    let is_share_list = panel_is_share_list(panel);
    // "At most once per press" (5.19): the press origin a drag has already
    // fired for, kept in `egui`'s own temp data (shared by every `Ui` of
    // this `ctx`, keyed per side so the two panels' presses never
    // interfere). Keyed on the press itself, not a bare bool - a code
    // review found a bare bool, cleared only once `press_origin` goes
    // `None`, can stay `true` across a same-frame release-then-press and
    // silently swallow the next drag's own, later press. Comparing against
    // the *current* `press_origin` sidesteps that: a new press has a
    // different origin (the only exception, a new press landing at the
    // exact same point as the one that just fired, is accepted as the
    // design's own `press_origin`-keyed guard still has), so `already_fired`
    // below is naturally `false` for it, with no explicit reset needed when
    // the button comes back up either (`press_origin` is `None` then, which
    // can never equal a stored `Some(..)`).
    let drag_fired_key = egui::Id::new(match side {
        Side::Left => "panel_left_drag_fired",
        Side::Right => "panel_right_drag_fired",
    });
    let fired_for_press: Option<egui::Pos2> = ui
        .data(|d| d.get_temp::<Option<egui::Pos2>>(drag_fired_key))
        .unwrap_or(None);
    let already_fired = press_origin.is_some() && fired_for_press == press_origin;
    let mut drag_start: Option<usize> = None;
    // ux review round 3 (MINOR 1/2, T243): the real bottom of the last row
    // `body.rows` actually painted, tracked here (rather than computed from
    // `row_height`/`row_spacing` pitch arithmetic) for the empty area's own
    // top edge below - see that block's own doc comment for why. `None`
    // until the row loop below sets it at least once; stays `None` with no
    // rows at all.
    let mut last_row_bottom: Option<f32> = None;
    // F24.2/T78: the table area's rect, set inside the strip cell below (the
    // only place it is computed) and read again once the whole `StripBuilder`
    // has returned, so the bookmark popup below can anchor to its top-left
    // corner (`list_rect.min`) and match its width - "drawn after the table",
    // per 5.10's "Bookmark popup".
    let mut list_rect = egui::Rect::NOTHING;

    // Pin the status line to the very bottom of the panel's remaining
    // height (below the path header), with the table filling everything
    // above it, rather than the table and status line simply stacking
    // top-down (which left the status line sitting right under the last
    // row - with empty space below it - whenever the panel had few enough
    // entries not to fill the panel, unlike the reference's status line,
    // which is always flush with the panel's bottom edge - section 2.1).
    // `Size::remainder()` for the table and `Size::exact(status_h)` for the
    // status line make the strip itself subtract `status_h` from the
    // available height, the same amount the old
    // `ui.available_height() - status_h - HEADER_HEIGHT` computation did by
    // hand - `table_body_height` below only needs to further subtract
    // `HEADER_HEIGHT` (and, see its own comment, `row_spacing`) from *its*
    // cell's height, since the strip has already set that cell's height to
    // "everything except the status line". Unlike the old top-down
    // stacking, this also pins the status line to the bottom instead of
    // merely shrinking the table to make room for it wherever it happens to
    // end up.
    StripBuilder::new(ui)
        .size(Size::remainder())
        .size(Size::exact(status_h))
        .vertical(|mut strip| {
            strip.cell(|ui| {
                // F9.1/DESIGN.md 5.2 "Colours (F9)": the table area (header
                // and rows alike) is painted with `list_background`, distinct
                // from the panel's own `background` (`visuals_for`'s
                // `panel_fill`) - a plain rect fill behind everything else
                // this cell builds below.
                //
                // F19.5/T51: the table area is a rounded container (the
                // container radius), so its bottom corners are masked after
                // the body is painted - see the `corner mask` block below
                // `table.body`.
                list_rect = ui.available_rect_before_wrap();
                ui.painter().rect_filled(
                    list_rect,
                    egui::CornerRadius::same(CONTAINER_RADIUS),
                    palette.list_background,
                );

                // F19.5/5.6 "Clip the table to its area" (T51 code review):
                // `egui_extras` paints each row's stripe/cursor fill a few
                // px wider than its column rect on both sides (its own
                // overhang, independent of the bottom-corner mask below),
                // so without this clip those fills could show past the
                // rounded table area's left/right edges. Shrinking this
                // `Ui`'s clip rect to `list_rect` confines everything painted
                // by the table/`ScrollArea` built from it - rows, stripes
                // and the scrollbar - to the table area. This changes
                // painting only, not layout: nothing below reads the clip
                // rect to size or place anything.
                //
                // *Changed by F27 (T95):* rows paint no hover fill at all
                // now (`row.set_hovered(false)` below), so there is nothing
                // of theirs left to confine here either - only the stripe/
                // cursor fill and the scrollbar still need this clip.
                ui.shrink_clip_rect(list_rect);

                // `builder.header(HEADER_HEIGHT, ..)` below allocates the
                // header row via an internal `ui.allocate_rect`, which
                // (like every widget) leaves one `item_spacing.y` gap after
                // it before the table body starts - so the body's actual
                // height is `available_height - HEADER_HEIGHT -
                // row_spacing`, not just `- HEADER_HEIGHT`. Omitting
                // `row_spacing` here undercounted the header by that one
                // gap, so `compute_page_rows` (and so the status line,
                // pinned by the strip above to sit right below the table)
                // ended up about `row_spacing` (3px) too low once the
                // listing needed to scroll.
                let table_body_height =
                    (ui.available_height() - HEADER_HEIGHT - row_spacing).max(row_height);
                page_rows = compute_page_rows(table_body_height, row_height, row_spacing);

                // F51.2/T270 (5.28, Q315/Q324): while this side's pending
                // request has the Connecting view latched, it replaces the
                // whole table (header, rows, scrollbar, empty-area and
                // corner mask below) - drawn inside `list_rect`, the exact
                // rect the table area just painted `list_background` into,
                // above. `page_rows` keeps whatever `compute_page_rows` just
                // gave it a moment ago; nothing reads it while the F51.8
                // guard is on (`Command::reads_listing`), and it is
                // recomputed correctly again the moment the view goes away.
                if let Some(view) = &connecting {
                    cancel_connect = connecting_view(ui, view, palette, list_rect);
                } else {
                    // Only reserve layout width for the scrollbar when the rows
                    // actually don't fit (F1.7: "if there is a scrollbar the
                    // column size should shift") - `TableBuilder::
                    // available_width` always subtracts the scrollbar width
                    // while `vscroll` is enabled, regardless of whether a
                    // scrollbar ends up being drawn.
                    let needs_scroll = needs_vscroll(
                        panel.entries.len(),
                        row_height,
                        row_spacing,
                        table_body_height,
                    );

                    // T58/F1.6 (UX review finding 11): shrink the Date column
                    // into whatever width is actually left once the Name
                    // column's own floor and the Ext/Size columns are
                    // accounted for, instead of leaving it at its full fixed
                    // width and letting the table end up wider than the panel
                    // (the pre-T58 bug: the table-wide clip then cut the Date
                    // text off hard, with no ellipsis, and could also push the
                    // scrollbar out of view). `ui.available_width()` here is
                    // the same width `TableBuilder::available_width` will see
                    // below (nothing between here and `TableBuilder::new`
                    // changes it); subtracting the scrollbar's own reserved
                    // width when one is shown (`needs_scroll`, just computed
                    // above) mirrors exactly what `TableBuilder::vscroll` does
                    // internally, so Date doesn't shrink past what the
                    // scrollbar will actually leave it. [`scrollbar_reserved_width`]
                    // (T120, UX review finding 29, round 2) is the same read
                    // [`measured_min_table_width`] uses for its own scrollbar
                    // term, so the two can't drift apart.
                    let scrollbar_w = if needs_scroll {
                        scrollbar_reserved_width(ui)
                    } else {
                        0.0
                    };
                    // `egui_extras::Sizing::to_lengths` (what `TableBuilder`
                    // uses internally to turn each column's `Size` into a
                    // width) treats the gaps between columns - one
                    // `item_spacing.x` between each of the 4 columns, 3 gaps in
                    // total - as part of what the Name column's own remainder
                    // arithmetic must leave room for, the same as every other
                    // column's width; subtracting it here too keeps Date's own
                    // shrink budget consistent with that, so the 4 columns plus
                    // their 3 gaps add up to no more than the panel's width
                    // once Name is at its own [`name_min_width`] floor.
                    // [`column_gaps_width`] (T120, UX review finding 29) is the
                    // same helper [`min_table_width`] uses for its own gaps
                    // term, so the two can't drift apart.
                    let column_gaps = column_gaps_width(ui.spacing().item_spacing.x);
                    // T89/F25 (UX review finding 16): with icons on, the Name
                    // column's floor must also fit the icon slot
                    // (`ICON_SIZE.min(row_height)`, same cap `show`'s Name cell
                    // itself applies below) plus the one `item_spacing.x` gap
                    // before the name text - otherwise the slot alone ate
                    // almost all of the icons-off floor, leaving no room for
                    // the name. `icons.as_ref()` only reads whether icons are
                    // on; the row closure further down still owns the cache for
                    // actually drawing/polling it.
                    //
                    // *Changed by T89's fix round 2 (UX review MAJOR
                    // regression):* `name_min_w` below now only feeds
                    // `shrink_date_width`'s own budget, so Date starts shrinking
                    // as soon as Name-at-its-icon-slot-floor needs the room; the
                    // `Column::remainder().at_least(..)` floor actually passed
                    // to the table a few lines down stays the plain
                    // `NAME_MIN_WIDTH` constant, unconditionally, regardless of
                    // icons. Once `date_w` below is already at its own
                    // `min_date_w` floor, `Column::remainder()`'s own arithmetic
                    // (`available_for_columns - ext_w - size_w - date_w`, before
                    // the `at_least` floor is even applied) naturally gives the
                    // icon slot's width back to Name - the same "give back the
                    // slot rather than overflow" behaviour fix round 2 had to
                    // add a dedicated function for, here for free, because the
                    // remainder column was never told to hold onto the
                    // icon-slot-sized floor in the first place.
                    let shows_icons = icons.as_ref().is_some_and(|c| c.shows_icons());
                    let icon_slot_w = ICON_SIZE.min(row_height) + ui.spacing().item_spacing.x;
                    let name_min_w = name_min_width(shows_icons, icon_slot_w);
                    let available_for_columns = ui.available_width() - scrollbar_w - column_gaps;
                    let date_w = shrink_date_width(
                        available_for_columns,
                        name_min_w,
                        ext_w,
                        size_w,
                        full_date_w,
                        min_date_w,
                    );

                    // DESIGN.md 5.2 "Colours (F9)": inside the table's `Ui` only,
                    // `selection.bg_fill` (what `egui_extras::TableBuilder` paints
                    // a `set_selected(true)` row's background with) becomes
                    // `cursor_background`, kept separate from `accent` (which
                    // `visuals_for` already put there for every other selection
                    // highlight, e.g. text-field selections). `Ui::visuals_mut`
                    // only affects this `Ui` and the widgets built inside it
                    // below, not the app-wide style.
                    ui.visuals_mut().selection.bg_fill = palette.cursor_background;

                    // 5.5 "Panel scrollbar" (T48, F1.7/F9.10, Q58): still inside
                    // this same table-scoped `Ui`, make the table's vertical
                    // scrollbar's track and thumb visually distinct from each
                    // other. Without this, both `extreme_bg_color` (the track)
                    // and `widgets.inactive.bg_fill` (the thumb) come from
                    // `visuals_for`'s app-wide mapping, which gives both the
                    // same `widget_background` - so a thumb drawn over the
                    // track is nearly invisible (UX review finding 5). Setting
                    // these on `ui.visuals_mut()` here, like the
                    // `selection.bg_fill` override just above, only reaches this
                    // `Ui` and the `TableBuilder`/`ScrollArea` built from it
                    // below - not the app-wide style, so every other scrollbar
                    // (the Queue window, the Settings Theme tab) and every other
                    // widget that reads `extreme_bg_color` or
                    // `widgets.inactive/hovered/active.bg_fill` (for example a
                    // `TextEdit`'s background) keeps `widget_background`.
                    //
                    // `widgets.hovered` is also exactly what `egui_extras` used
                    // to read to paint a non-selected row's hover highlight
                    // (`egui_extras::layout::StripLayout::add`, gated on the
                    // table's `Sense::CLICK` above being interactive and on the
                    // row not having called `set_hovered(false)`) - from this
                    // *same* `Ui`, since the `ScrollArea`/`TableBody` built from
                    // `ui` below are its descendants. Before F27 (T95), leaving
                    // this unaddressed meant hovering any row painted it with
                    // this scrollbar thumb-hover colour instead of the row's
                    // own hover tint (UX review follow-up to finding 5).
                    //
                    // *Changed by F27 (T95):* rows no longer have a hover tint
                    // to protect (each row calls `row.set_hovered(false)`
                    // below), so `base_widgets`/`base_extreme` and the
                    // `TableBody::ui_mut()` restore below are no longer needed
                    // for that reason. They stay anyway, as a defensive guard:
                    // so these scrollbar-only overrides (`widgets.inactive`/
                    // `hovered`/`active.bg_fill`, `extreme_bg_color`) can never
                    // reach row painting through some other field egui_extras
                    // might start reading from this `Ui` in the future, while
                    // the scrollbar itself (painted from this outer `ui` once
                    // the whole table/body closure has returned, by
                    // `egui::containers::scroll_area::Prepared::end`) still
                    // sees the overrides set just below.
                    let base_widgets = ui.visuals().widgets.clone();
                    let base_extreme = ui.visuals().extreme_bg_color;
                    // F19.6/5.5 "Track colour inside the rounded table area"
                    // (T51, Q68): the track is `list_background`, not
                    // `background` - since T51 the table area behind it is a
                    // rounded `list_background` surface, and a `background`
                    // track would square off that rounded corner where the two
                    // meet at the top right and bottom.
                    ui.visuals_mut().extreme_bg_color = palette.list_background;
                    ui.visuals_mut().widgets.inactive.bg_fill = palette.muted_text;
                    let active_thumb = blend_towards(palette.muted_text, palette.text, 0.3);
                    ui.visuals_mut().widgets.hovered.bg_fill = active_thumb;
                    ui.visuals_mut().widgets.active.bg_fill = active_thumb;

                    let mut builder = TableBuilder::new(ui)
                        // Distinct per side, so the left and right panels'
                        // tables (and their internal `ScrollArea`, which
                        // derives its own id from the table's - see the `show`
                        // doc comment) never collide, even though both panels
                        // build the exact same widgets in the exact same order.
                        .id_salt(match side {
                            Side::Left => "panel_left_table",
                            Side::Right => "panel_right_table",
                        })
                        .striped(true)
                        // `Sense::CLICK | Sense::DRAG` (unlike `Sense::
                        // click_and_drag()`) doesn't add `Sense::FOCUSABLE`, so
                        // table rows never become egui focus-traversal targets
                        // for Tab/arrow keys - the same reason plain `Sense::
                        // CLICK` was already used here before T177/F39 added the
                        // `DRAG` half for the drag-out gesture (5.19 "Drag out":
                        // "rows sense `Sense::CLICK | Sense::DRAG` and must not
                        // add `FOCUSABLE`"). This does not reintroduce the
                        // selectable-label-steals-the-click bug `ui/mod.rs`'s
                        // `row_click_through_label_tests` module documents
                        // (`main.rs` turns `selectable_labels` off globally, so a
                        // cell's own `Label` only ever senses hover now, win or
                        // lose, regardless of what `Sense` the row around it
                        // carries) - the drag-start gesture itself is detected
                        // below from the raw pointer state directly, not from
                        // any `Response::dragged()` these per-cell widgets might
                        // otherwise compete over.
                        .sense(egui::Sense::CLICK | egui::Sense::DRAG)
                        // F39.6/T177 (5.19 "Drag out", "No drag-to-scroll"): a
                        // row-drag gesture must never scroll the table (Q24
                        // stands). `egui_extras`' own default
                        // (`DragScroll::OnTouch`) already never scrolls for a
                        // mouse - only a detected touch screen - but this is set
                        // explicitly rather than relying on that default, so the
                        // table never starts drag-scrolling regardless of what a
                        // test or a future pointer backend reports through
                        // `i.has_touch_screen()`.
                        .drag_to_scroll(egui::scroll_area::DragScroll::Never)
                        // Each cell's `Ui` takes this layout (egui_extras
                        // `TableBuilder::new` otherwise inherits the enclosing
                        // `Ui`'s top-down layout, which pins every cell's text
                        // to the cell's top edge). `left_to_right(Align::Center)`
                        // centres the text vertically; the Name column stays
                        // left-aligned, the Ext/Size/Date cells centre
                        // horizontally in `table_cell_centered`.
                        .cell_layout(Layout::left_to_right(Align::Center))
                        .vscroll(needs_scroll)
                        .column(Column::remainder().at_least(NAME_MIN_WIDTH).clip(true))
                        .column(Column::exact(ext_w))
                        .column(Column::exact(size_w))
                        .column(Column::exact(date_w))
                        .max_scroll_height(table_body_height)
                        .min_scrolled_height(row_height.min(table_body_height));
                    if !panel.entries.is_empty() && scroll_to_cursor {
                        // Keep the cursor row scrolled into view (F1.8), with
                        // the minimal scroll needed rather than forcing it to
                        // the center every frame - but only when the cursor/
                        // directory actually changed this frame, so a manual
                        // mouse-wheel scroll isn't undone next frame.
                        builder = builder.scroll_to_row(panel.cursor, None);
                    }

                    // F28.7: the header of the column this panel is sorted by
                    // (`panel.sort_order()`) gets its direction's mark; the
                    // other three get none.
                    let order = panel.sort_order();
                    let mark_for =
                        |column: SortColumn| (order.column == column).then_some(order.direction);
                    let table = builder.header(HEADER_HEIGHT, |mut header| {
                        header.col(|ui| {
                            header_title(ui, "Name", mark_for(SortColumn::Name));
                        });
                        header.col(|ui| {
                            table_cell_centered(ui, |ui| {
                                header_title(ui, "Ext", mark_for(SortColumn::Ext));
                            })
                        });
                        header.col(|ui| {
                            table_cell_centered(ui, |ui| {
                                header_title(ui, "Size", mark_for(SortColumn::Size));
                            })
                        });
                        header.col(|ui| {
                            table_cell_centered(ui, |ui| {
                                header_title(ui, "Date", mark_for(SortColumn::Date));
                            })
                        });
                    });

                    table.body(|mut body| {
                        // Restore the row-painting `Ui`'s `widgets`/
                        // `extreme_bg_color` to their pre-scrollbar-override
                        // values (`base_widgets`/`base_extreme`, captured
                        // above) before any row is painted. `TableBody::
                        // ui_mut()` (egui_extras 0.36.2 `table.rs:948`) returns
                        // `&mut egui::Ui` for exactly the `Ui` `egui_extras`'s
                        // row-painting code (`layout.rs:145-150`) reads
                        // `selection.bg_fill` from (and, before F27, read
                        // `widgets.hovered.bg_fill` from too) - a descendant of
                        // this cell's `ui` created by the table's own
                        // `ScrollArea`, separate from the `ui` the scrollbar
                        // itself paints from (see the comment above
                        // `base_widgets`).
                        //
                        // *Changed by F27 (T95):* now that every row calls
                        // `row.set_hovered(false)`, there is no row hover tint
                        // left for this restore to protect - `selection.bg_fill`
                        // (the cursor row) was never touched by the scrollbar
                        // override above, so nothing here is strictly needed any
                        // more. It stays as a defensive guard anyway, so the
                        // scrollbar's `widgets`/`extreme_bg_color` overrides can
                        // never leak into row painting through some other field.
                        body.ui_mut().visuals_mut().widgets = base_widgets;
                        body.ui_mut().visuals_mut().extreme_bg_color = base_extreme;

                        body.rows(row_height, panel.entries.len(), |mut row| {
                            let idx = row.index();
                            let Some(entry) = panel.entries.get(idx) else {
                                return;
                            };
                            let marked = panel.is_marked(idx);
                            let is_cursor_row = active && idx == panel.cursor;
                            row.set_selected(is_cursor_row);
                            // F27/5.15 (T95): turn off `egui_extras`' own hover
                            // fill for this row's cells. SPEC item 27: the mouse
                            // pointer must change nothing on a row. This is the
                            // crate's public switch for exactly that fill - it
                            // does not touch the row's `Sense` or its
                            // click/double-click/Ctrl+click response below
                            // (`row.response()`), and it leaves `set_selected`'s
                            // cursor-row fill (read from `selection.bg_fill`,
                            // untouched by hover) alone.
                            row.set_hovered(false);

                            row.col(|ui| {
                                // F25.1/F25.6 (5.12 "Name cell"): a small icon
                                // slot to the left of the name text, inside the
                                // row's own height - only when icons are on and
                                // this row's key has an answer. `Sense::hover()`
                                // takes no clicks, so the row's own
                                // `Sense::CLICK` (set on the whole `TableBuilder`
                                // above) still gets a click, double-click or
                                // Ctrl+click anywhere on the slot, same as the
                                // rest of the row.
                                if let Some(cache) = icons.as_mut() {
                                    if cache.shows_icons() {
                                        let side = ICON_SIZE.min(row_height);
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(side, side),
                                            egui::Sense::hover(),
                                        );
                                        if let Some(id) = cache.get(&icon_key(entry)) {
                                            // `rect` (the `allocate_exact_size`d
                                            // slot, centred by the cell's own
                                            // `Align::Center` layout) routinely
                                            // lands on a fractional pixel y -
                                            // `paint_icon` (F26: also used by the
                                            // drive widgets) snaps just the
                                            // painted rect's top-left corner to
                                            // the pixel grid, so a crisp 16x16
                                            // image doesn't get smeared across
                                            // two pixel rows under
                                            // `TextureOptions::LINEAR` filtering
                                            // (`rect` itself is left alone, since
                                            // hit-testing/layout still use it).
                                            paint_icon(ui, id, rect);
                                        }
                                    }
                                }
                                cell_label(
                                    ui,
                                    &row_name_text(entry),
                                    marked,
                                    is_cursor_row,
                                    palette,
                                )
                            });
                            row.col(|ui| {
                                table_cell_centered(ui, |ui| {
                                    cell_label(ui, entry.ext(), marked, is_cursor_row, palette)
                                })
                            });
                            row.col(|ui| {
                                table_cell_centered(ui, |ui| {
                                    // F52.2: a directory's cached/in-progress
                                    // size (`None` for `..`/a file, or a
                                    // directory with no calculation started)
                                    // - `Calculating...` always paints in
                                    // `palette.muted_text`, overriding the
                                    // usual marked/cursor-row colors
                                    // `cell_label` would otherwise pick,
                                    // since it's a placeholder, not data.
                                    let dir_size = (entry.kind == EntryKind::Dir)
                                        .then(|| panel.dir_size(&entry.name))
                                        .flatten();
                                    if matches!(dir_size, Some(DirSize::Calculating)) {
                                        ui.colored_label(
                                            palette.muted_text,
                                            row_size_text(entry, dir_size),
                                        );
                                    } else {
                                        cell_label(
                                            ui,
                                            &row_size_text(entry, dir_size),
                                            marked,
                                            is_cursor_row,
                                            palette,
                                        )
                                    }
                                })
                            });
                            row.col(|ui| {
                                table_cell_centered(ui, |ui| {
                                    cell_label(
                                        ui,
                                        &row_date_text(entry),
                                        marked,
                                        is_cursor_row,
                                        palette,
                                    )
                                })
                            });

                            let resp = row.response();
                            // ux review round 3 (MINOR 1, T243): the empty
                            // area's own top edge, below, needs this row's real
                            // bottom - rows are painted in increasing `idx`
                            // order, so the last one's is always the largest,
                            // but `max` keeps that true even if that ever
                            // changed.
                            last_row_bottom = Some(
                                last_row_bottom
                                    .map_or(resp.rect.bottom(), |b| b.max(resp.rect.bottom())),
                            );
                            if let Some(outcome) = click_outcome(
                                idx,
                                resp.double_clicked(),
                                resp.clicked(),
                                ctrl_held,
                                shift_held,
                            ) {
                                click = Some(outcome);
                            }

                            // F46.1/F46.5/T243 (5.25 "`ui/panel_view.rs`"):
                            // `secondary_clicked()` is egui's own right-button
                            // release-over-press-origin detection (the same
                            // "released less than the click distance from where
                            // it was pressed" rule `clicked()` uses for the
                            // primary button, 5.25/F46.1) - this leaves
                            // `click_outcome` above completely unchanged, since
                            // `clicked()`/`double_clicked()` only ever answer for
                            // the primary button in egui, never the secondary
                            // one. `interact_pos` (read once per panel above,
                            // alongside `press_origin`/`drag_distance`) is the
                            // release point: it is the one global pointer
                            // position for this frame's click/drag, the same
                            // value every row's own `Response::
                            // interact_pointer_pos()` would answer for the row
                            // actually hit, so there is no need to ask `resp`
                            // itself for it. The `unwrap_or` fallback can only
                            // matter if egui ever reports `secondary_clicked()`
                            // true with no interact position at all, which this
                            // version of egui never does for a real click.
                            if resp.secondary_clicked() {
                                context_click = Some(ContextClick {
                                    target: ContextTarget::Row(idx),
                                    pos: interact_pos.unwrap_or(resp.rect.center()),
                                    shift: shift_held,
                                });
                            }

                            // F39.6/Q199/T177 (5.19 "Drag out"):
                            // `resp.is_pointer_button_down_on()` is egui's own
                            // layer-aware hit test result from press time
                            // onwards ("true if the pointer is pressing down or
                            // dragging a widget, even when dragging outside the
                            // widget" - its own doc comment), not a geometric
                            // `resp.rect.contains(press_origin)` check - a
                            // code-review MAJOR found the geometric check also
                            // fires for a press that egui itself attributed to
                            // a popup painted over this row (the bookmark
                            // popup, the drive menu, the command-line history
                            // popup can all sit on top of table rows, and a
                            // geometry-only check can't tell the two apart,
                            // since none of them is `state.dialog`). `[..]`
                            // (`EntryKind::Parent`) and a share list's rows are
                            // never draggable (F39.6); `drag_start_row`
                            // additionally guards "at most once per press" and
                            // the 6pt distance threshold.
                            let draggable = !is_share_list && entry.kind != EntryKind::Parent;
                            if drag_start_row(
                                draggable,
                                already_fired,
                                resp.is_pointer_button_down_on(),
                                drag_distance,
                            ) {
                                drag_start = Some(idx);
                            }
                        });
                    });
                    // F39.6/Q199/T177: remember that this press already started
                    // a drag, keyed on the press's own origin (see
                    // `fired_for_press` above), so a later row in this same
                    // frame's loop (there can be at most one: a press has one
                    // origin) - or, more to the point, a later *frame* of this
                    // same still-held press - never fires `drag_start_row` a
                    // second time for this press.
                    if drag_start.is_some() {
                        ui.data_mut(|d| d.insert_temp(drag_fired_key, press_origin));
                    }

                    // F46.1/F46.4/T243 (5.25 "`ui/panel_view.rs`", "The empty
                    // area"): after the table body above, the empty part of the
                    // list below the last drawn row, when the rows don't fill
                    // the list - a right-click there is the folder's background
                    // menu (F46.4). `rows_bottom` is derived from
                    // `last_row_bottom` (set inside the row loop above, from
                    // each row's own real `resp.rect`), not from
                    // `compute_page_rows`/`needs_vscroll`'s own row-pitch
                    // arithmetic ("`n` rows need `n * (row_height +
                    // row_spacing) - row_spacing`") this used to use instead.
                    //
                    // ux review round 3 (MINOR 2, T243): the real gap this is
                    // closing is not the pitch arithmetic disagreeing with the
                    // real row bottom - the two were already within ~0.03pt of
                    // each other even before round 1's fix. It is that
                    // `egui_extras` widens each row's selection/cursor *fill*
                    // (its `gapless_rect`) by half the row spacing past
                    // `resp.rect.bottom()` on the way to the next row, so the
                    // fill's real bottom is `resp.rect.bottom() + 0.5 *
                    // row_spacing`. Between two interior rows this never
                    // matters: row `i`'s own (unexpanded) `resp.rect` ends at
                    // some `Y`, row `i + 1`'s starts a full `row_spacing` later
                    // at `Y + row_spacing` (ordinary widget layout - `egui_
                    // extras::layout::StripLayout::add` advances its cursor by
                    // the *full* `item_spacing.y`, only the *fill* is expanded
                    // by half of it on each side), so egui's nearest-widget hit
                    // test - which, absent a direct hit, gives the point to
                    // whichever widget's own `rect` is geometrically closer -
                    // splits that gap at its midpoint, `Y + 0.5 * row_spacing`,
                    // which is exactly where the two rows' fills meet. The
                    // *last* row has nothing below it except the empty area, so
                    // to get that same midpoint "for free" the empty area's own
                    // top edge has to start a full `row_spacing` below the last
                    // row's `resp.rect.bottom()` too - *not* just half of it,
                    // which would put the empty area's own edge closer to that
                    // midpoint than the row is and so still win the tie. Short
                    // of that, a right-click (or even a left-click) anywhere in
                    // the last row's own lower half-gap of highlighted fill hit
                    // the empty area's interact instead of the row's - the
                    // folder's background menu instead of that file's item
                    // menu, and a left click there failing to move the cursor
                    // at all (a real F46.14 regression). With no rows at all,
                    // `last_row_bottom` is `None` (the row loop above never
                    // ran), so this falls back to `body_top`, making the empty
                    // area the whole list body, as F46.1 asks for.
                    let body_top = list_rect.top() + HEADER_HEIGHT + row_spacing;
                    let rows_bottom = last_row_bottom.map_or(body_top, |b| b + row_spacing);
                    // ux review round 3 (MAJOR 1, T243): only build the empty
                    // area at all when the rows don't already fill (or exceed)
                    // the list - i.e. `!needs_scroll`, the same flag computed
                    // above for the table's own scrollbar. When the rows do fill
                    // the list (`needs_scroll` is `true` and the table got its
                    // own scrollbar), rounding in `last_row_bottom` can still
                    // land a point or two *above* `list_rect.bottom()` - e.g. 61
                    // entries, ppp 1.0, window height 653.3 painted a last row
                    // bottom of 621.1 against a list bottom of 621.3 - which
                    // used to build a sliver-thin empty area spanning the full
                    // row width, *including the scrollbar column*, that
                    // F46.1 says must never count as empty area. Gating on
                    // `!needs_scroll` restores the guarantee explicitly (the old,
                    // pre-round-1 pitch-arithmetic formula had it implicitly,
                    // because `needs_vscroll`'s own `n` counted every entry, so
                    // its `rows_bottom` was always far past `list_rect.bottom()`
                    // whenever `needs_scroll` was `true`) instead of relying on
                    // rounding to keep `rows_bottom` short of
                    // `list_rect.bottom()`.
                    if !needs_scroll && rows_bottom < list_rect.bottom() {
                        let empty_rect = egui::Rect::from_min_max(
                            egui::pos2(list_rect.left(), rows_bottom.max(body_top)),
                            egui::pos2(list_rect.right(), list_rect.bottom()),
                        );
                        // `Sense::CLICK`, never `Sense::click()` - the latter
                        // adds `FOCUSABLE`, and table widgets must not become
                        // focus-traversal targets (the same 5.19 "Drag out" note
                        // the table's own `Sense::CLICK | Sense::DRAG` above
                        // follows). F47 (5.26, T247): a primary click here no
                        // longer stays the no-op F46.14 left it as - it now
                        // reports `PanelClick::Background` below, same as
                        // `secondary_clicked()` already reports a context click.
                        // `ui.id()` alone would be the same `Id` for both panels
                        // here (`show`'s own doc comment: "structurally
                        // identical code in the same order" for both sides, the
                        // same reason the table itself needs its own `id_salt`
                        // a few lines above) - salted on `side` too, so the two
                        // panels' empty-area interactions never clash.
                        let empty_id = ui.id().with(match side {
                            Side::Left => "panel_left_context_empty_area",
                            Side::Right => "panel_right_context_empty_area",
                        });
                        let empty_resp = ui.interact(empty_rect, empty_id, egui::Sense::CLICK);
                        // F47 (5.26): rows and the empty area never both report a
                        // click in the same frame, because egui gives the press
                        // to one widget - but guard with `click.is_none()` anyway
                        // so a row's click always wins if that ever changed.
                        if empty_resp.clicked() && click.is_none() {
                            click = Some(PanelClick::Background);
                        }
                        if empty_resp.secondary_clicked() {
                            context_click = Some(ContextClick {
                                target: ContextTarget::Background,
                                pos: interact_pos.unwrap_or(empty_rect.center()),
                                shift: shift_held,
                            });
                        }
                    }

                    // F19.5/5.6 "Panel table area" (T51): egui does not clip
                    // content to a rounded container, so the square corners of
                    // a row's stripe/cursor fill or the scrollbar thumb in the
                    // last visible row would poke out past the rounded bottom
                    // edge. Paint an outside stroke in the canvas colour
                    // (`palette.background`) over just the bottom band of the
                    // table area: it covers the slivers between the rounded
                    // edge and the square corners, and the clip keeps the rest
                    // of the stroke (outside the table) from being painted. The
                    // stroke is at least 0.42 * radius wide, which is what
                    // reaches the sliver's furthest point. The top corners need
                    // no mask (the header has no fill and the body is clipped
                    // below it).
                    //
                    // *Changed by F27 (T95):* rows paint no hover tint any more
                    // (`row.set_hovered(false)` above), so there is one less
                    // fill this mask ever needed to cover.
                    let r = CONTAINER_RADIUS;
                    let bottom_band = egui::Rect::from_min_max(
                        egui::pos2(list_rect.left(), list_rect.bottom() - r as f32),
                        list_rect.max,
                    );
                    ui.painter_at(bottom_band).rect_stroke(
                        list_rect,
                        egui::CornerRadius::same(r),
                        egui::Stroke::new(r as f32 / 2.0, palette.background),
                        egui::StrokeKind::Outside,
                    );
                }
            });
            strip.cell(|ui| {
                // F1.14's status line, horizontally centered within the
                // panel's width - or, while this panel has an open quick
                // search (F8.3), that line instead (T27).
                centered(ui, |ui| match (search, pending) {
                    (Some(search), _) => quick_search_line(ui, search, mode, palette),
                    // F23.3: a pending network read shows its status instead.
                    // UX review #83/T277: a long pending status (e.g. a slow
                    // sftp:// host name, more common since F51) at a narrow
                    // panel width used to wrap onto a second row under
                    // `ui.label`'s default wrap under `centered`'s justified
                    // layout - the same stretched, letter-spaced look the
                    // F1.14/F41.19-F41.20 suffix fix below this match
                    // documents for the other arm of this same status line.
                    // `.truncate()` keeps it to exactly one row with a
                    // trailing `…`. UX review #87/T281: egui's own
                    // `show_tooltip_when_elided` hover tooltip carries the
                    // label's `RichText::color` (`muted_text`) into the
                    // tooltip, making it noticeably fainter than every
                    // other tooltip in the app - including the path
                    // header's own full-path tooltip just below, which uses
                    // the normal tooltip text colour because it's a plain
                    // `&str` tooltip, not an elided `RichText` label's
                    // auto-tooltip. Fix: disable egui's own tooltip
                    // (`.show_tooltip_when_elided(false)`) and, when the
                    // text would actually be elided at this width, attach
                    // the full text ourselves with `.on_hover_text(text)` -
                    // the path header's own pattern - so the tooltip uses
                    // the normal `palette.text` colour instead.
                    //
                    // `Label::layout_in_ui(ui)` is public and returns the
                    // `Arc<Galley>` it laid out, whose `elided` flag could be
                    // read directly - the exact way to decide this - but that
                    // means painting the galley ourselves instead of a plain
                    // `ui.add(Label::new(..))`, so this instead checks it the
                    // cheaper way the path header's own `fits` closure does:
                    // compare the text's natural, unwrapped width against the
                    // width actually available here. egui's own `LayoutJob::
                    // effective_wrap_width()` only wraps (and so, for a
                    // single-row `.truncate()` label, only elides) when the
                    // natural width exceeds the available width by more than
                    // 0.5px of GUI rounding (`paragraph_width <= max_width +
                    // 0.5`); matching that `+ 0.5` tolerance here closes most
                    // of the narrow band where this check and egui's own
                    // layout used to disagree (reviews #87-follow-up/T281).
                    // It does not close all of it: egui's wrapped layout
                    // compares against a pixel-snapped cursor position
                    // (`epaint::text::text_layout`'s `rows_from_paragraphs`),
                    // not the same unsnapped sum this check's `measure_text`
                    // returns, leaving a residual sub-pixel sliver - smaller
                    // than before this `+ 0.5`, but not nothing. Reading the
                    // galley's own `elided` flag would close that too, if it
                    // turns out to matter in practice.
                    (None, Some(text)) => {
                        let font_id = TextStyle::Body.resolve(ui.style());
                        let elided = measure_text(ui, text, font_id) > ui.available_width() + 0.5;
                        let response = ui.add(
                            egui::Label::new(egui::RichText::new(text).color(palette.muted_text))
                                .truncate()
                                .show_tooltip_when_elided(false),
                        );
                        if elided {
                            response.on_hover_text(text);
                        }
                    }
                    (None, None) => {
                        let (skipped, skipped_kind) = panel.remote_skipped;
                        let status = append_remote_skipped_suffix(
                            format_status(&panel.summary()),
                            skipped,
                            skipped_kind,
                        );
                        // F41.19/F41.20 (T207 review MAJOR): the F41.19/
                        // F41.20 suffix can be long enough, at a narrow
                        // panel width, to wrap onto a second line under the
                        // ordinary `ui.label` this band otherwise uses -
                        // which both overflows the band's fixed
                        // `Size::exact(status_h)` height (F19.7) and gives
                        // the wrapped first line's justified layout a
                        // stretched, uneven word-spacing look. `.truncate()`
                        // keeps this to one row with a trailing `…`, the
                        // same pattern already used for text that doesn't
                        // fit elsewhere in this app (the path header,
                        // narrow columns) - a deliberate consistency choice
                        // over a custom elision scheme that tried to keep
                        // the count visible.
                        ui.add(egui::Label::new(status).truncate());
                    }
                });
            });
        });

    // F24.2/T78: the bookmark popup, drawn after the table (5.10 "Bookmark
    // popup": "panel_view::show draws it, after the table..."), if this
    // side's popup is open. `menu_was_open`/`just_opened` mirror the drive
    // menu's own tracking just above, with its own, distinct temp-data key -
    // only this function sees every frame of this side's popup.
    let bookmark_was_open_key = egui::Id::new(match side {
        Side::Left => "panel_left_bookmark_menu_was_open",
        Side::Right => "panel_right_bookmark_menu_was_open",
    });
    let bookmark_menu_was_open = ui
        .data(|d| d.get_temp::<bool>(bookmark_was_open_key))
        .unwrap_or(false);
    ui.data_mut(|d| d.insert_temp(bookmark_was_open_key, bookmark_menu.is_some()));
    let (bookmark_choice, bookmark_dismissed) = match bookmark_menu {
        Some(menu) => bookmark_menu_popup(
            ui.ctx(),
            menu,
            BookmarkRows {
                bookmarks,
                saved_password_keys,
            },
            side,
            list_rect,
            !bookmark_menu_was_open,
            palette,
        ),
        None => (None, false),
    };

    // F39.1/F39.2/T175 (5.19 "Outline"): drawn last, on top of everything
    // else this panel just painted, with this panel's own painter (not a
    // sub-`Ui`'s, which might clip it) - `rect_stroke`'s `StrokeKind::
    // Outside` keeps the whole 2 px line outside `panel_rect`, in the 8pt
    // margin that already surrounds every panel, so it never overlaps real
    // content (text stems, the scroll-bar thumb, the drive combo's rounded
    // corner - UX review Finding 62/T178). This changes no layout (F19.7):
    // nothing below this point reads `panel_rect` to size or place anything,
    // only to paint, and the central panel's clip rect covers the margin.
    if drop_target {
        ui.painter().rect_stroke(
            panel_rect,
            egui::CornerRadius::ZERO,
            egui::Stroke::new(2.0, palette.accent),
            egui::StrokeKind::Outside,
        );
    }

    PanelOutput {
        page_rows,
        click,
        drive_selected,
        drive_menu_choice,
        drive_menu_dismissed,
        bookmark_choice,
        bookmark_dismissed,
        path_clicked: header.path_clicked,
        panel_rect,
        drag_start,
        context_click,
        cancel_connect,
    }
}

/// F51.2/T270 (5.28, Q324/Q325): draws the Connecting view inside `rect` -
/// the table area `show` already painted with `palette.list_background` and
/// the container rounding, unconditionally, before this is ever called (so
/// this function paints no background of its own) - with a 12 px margin:
/// the heading (`view.title`, the same text `pending_status` shows on the
/// status line, in `palette.text`, 2 pt larger than the log's own body text
/// to actually read as a heading - UX review Finding 80/T274, below; the
/// heading is capped at 2 rows, elided with `…` if longer, with the full
/// text available on hover - UX review Finding 84/T278), a
/// clean 8 px below it the scrolling, stick-to-bottom log (one
/// `<elapsed>  <text>` row per `view.lines`, the time right-aligned in a
/// column, in `palette.muted_text`, the text in `palette.text`, wrapping
/// instead of being clipped when a line is too long for the row - UX review
/// Finding 79/T273), and, pinned to the bottom of `rect` with a clean 8 px
/// gap above it (so its position never depends on how many lines the log
/// holds - UX review Finding 82/T276), a `Cancel` button, left-aligned, with
/// the same plain `egui::Button` the Find Files window's own `Stop` button
/// uses (`ui/find_view.rs`). The log fills the space between the heading and
/// that fixed-position button, rather than sizing itself to its own content
/// and letting `Cancel` follow after it. Returns whether `Cancel` was
/// clicked this frame (`PanelOutput::cancel_connect`'s own doc comment) -
/// this function itself never touches `AppState` (see the module doc
/// comment).
fn connecting_view(
    ui: &mut Ui,
    view: &ConnectingView<'_>,
    palette: &Palette,
    rect: egui::Rect,
) -> bool {
    const MARGIN: f32 = 12.0;
    const GAP: f32 = 8.0;

    let mut cancel = false;
    let inner = rect.shrink(MARGIN);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::LEFT)),
        |ui| {
            // F19.5 (T51, same reasoning as the table area's own clip
            // below `ui.shrink_clip_rect(list_rect)` in `show`): confines
            // everything this closure paints to `inner`, regardless of any
            // rounding in the height budget just below.
            ui.shrink_clip_rect(inner);

            // UX review Finding 81/T275: a clean 8 px gap, not 8 px plus
            // the layout's own default `item_spacing.y` stacked on top (the
            // spacing egui inserts between every pair of sibling widgets
            // regardless of any `add_space` already between them) - so each
            // `add_space` below only makes up the *rest* of `GAP` beyond
            // that automatic spacing.
            let item_gap = ui.spacing().item_spacing.y;
            let extra_gap = (GAP - item_gap).max(0.0);

            // UX review Finding 80/T274: egui resolves an explicit
            // `RichText::color` before `strong` (`WidgetText::get_text_color`
            // returns early on `Some(text_color)`, never even looking at
            // `strong`), so `.strong()` after `.color(palette.text)` painted
            // nothing different from a plain label - a larger font than the
            // log's own body text is used instead, to actually read as a
            // heading.
            let body_font = TextStyle::Body.resolve(ui.style());
            // UX review Finding 84/T278: an extreme (very long, multi-label)
            // host name made this heading wrap unboundedly, squeezing the
            // log's reserved `log_h` down to a sliver and - since `Cancel`
            // is laid out right after it, at a fixed offset from the top of
            // `inner` - pushing `Cancel` below `inner` and clipping it away
            // entirely (`ui.shrink_clip_rect(inner)` above). A `LayoutJob`
            // with `wrap.max_rows = 2` caps the heading at 2 rows (about
            // 34 px for this font), eliding the rest with `…`. Passing a
            // `LayoutJob` (rather than a plain string/`RichText`) still gets
            // `Label`'s own default `show_tooltip_when_elided` hover tooltip
            // for free, showing `view.title` in full - `galley.job.text`
            // keeps the complete, un-elided input text regardless of how
            // many rows the layout itself was capped to.
            //
            // UX review Finding 88/T282: `break_anywhere` is laid out in two
            // passes rather than left on unconditionally, because it has a
            // real cost for ordinary headings. With word-boundary breaking
            // (`break_anywhere = false`), a 2-row heading that fits wraps
            // the same way it did before T278 - e.g. after "Connecting to "
            // - which reads cleanly. Turning `break_anywhere` on
            // unconditionally instead splits those same, non-elided
            // headings mid-word (e.g. inside "example.com"), which looks
            // broken rather than intentionally wrapped. But word-boundary
            // breaking has its own failure mode on #84's *extreme* headings:
            // the first row breaks at the space after "Connecting to ",
            // leaving row 2 for the host alone, which then elides to
            // "Connecting to " / "sftp://…" at the panel's minimum width,
            // losing the host entirely. So `break_anywhere` is only turned
            // on for the case that actually needs it: lay the heading out
            // first with `break_anywhere = false`, and only if that layout
            // comes back `elided` (word-boundary wrapping couldn't fit it
            // in 2 rows), lay it out again with `break_anywhere = true` so
            // the elided heading packs as much of the host in before the
            // `…` as the 2-row budget allows.
            let heading_width = ui.available_width();
            let heading_font = egui::FontId::new(body_font.size + 2.0, body_font.family.clone());
            let build_heading_job = |break_anywhere: bool| {
                let mut job = egui::text::LayoutJob::single_section(
                    view.title.to_string(),
                    egui::TextFormat::simple(heading_font.clone(), palette.text),
                );
                job.wrap.max_width = heading_width;
                job.wrap.max_rows = 2;
                job.wrap.break_anywhere = break_anywhere;
                job
            };
            let word_break_job = build_heading_job(false);
            let word_break_galley = ui.fonts_mut(|fonts| fonts.layout_job(word_break_job.clone()));
            let heading_job = if word_break_galley.elided {
                build_heading_job(true)
            } else {
                word_break_job
            };
            ui.label(heading_job);
            ui.add_space(extra_gap);

            // The `Cancel` button's own height, measured the same way its
            // real rendered size would be (text height plus button padding,
            // floored at the theme's minimum interactive size) - reserved
            // now, before the log's `ScrollArea` is built, so the log never
            // pushes the button out of `inner`.
            let button_text_h = ui.text_style_height(&TextStyle::Button);
            let button_h = (button_text_h + 2.0 * ui.spacing().button_padding.y)
                .max(ui.spacing().interact_size.y);
            let log_h = (ui.available_height() - GAP - button_h).max(0.0);

            // F51.2: the time column is as wide as this frame's widest
            // elapsed text, so every row's time lines up on the right
            // regardless of how many digits it has (`0.4 s` vs `12.0 s`).
            let row_h = ui.text_style_height(&TextStyle::Body);
            let time_col_w = view
                .lines
                .iter()
                .map(|line| measure_text(ui, &format_line(line).0, body_font.clone()))
                .fold(0.0_f32, f32::max);

            // #82/T276: `auto_shrink([false, false])` (the same pattern
            // `settings_view.rs` already uses for its tab content) keeps the
            // `ScrollArea` filling the whole `log_h` reserved above rather
            // than shrinking to its own content's height - otherwise, with
            // few lines, `Cancel` (added right after this closure returns)
            // would sit directly below the short scroll area instead of at
            // the fixed position `log_h` reserves for it, and so would
            // drift down one row (21 px) per log line as the content grew
            // toward `log_h`.
            //
            // Code review MINOR 1/T276: `ScrollArea`'s own default
            // `min_scrolled_height` (64.0) otherwise wins over `max_height`
            // whenever `log_h` is smaller than that (a tall/wrapping
            // heading on a short window, UX review Finding 84) - pinning it
            // to `log_h` too keeps the area's height exactly `log_h`
            // regardless, so `Cancel` (reserved right after it at the fixed
            // `log_h` offset) is never pushed below `inner` and clipped
            // away.
            egui::ScrollArea::vertical()
                .stick_to_bottom(true)
                .max_height(log_h)
                .min_scrolled_height(log_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for line in view.lines {
                        let (time, text) = format_line(line);
                        // UX review Finding 79/T273: a plain
                        // `ui.horizontal` + `colored_label` left egui's
                        // default `TextWrapMode::Extend` in effect, so a
                        // long line (e.g. an SSH host-key fingerprint) was
                        // silently clipped by the `ScrollArea`'s own clip
                        // rect instead of wrapping - `Layout::left_to_right
                        // (Align::Min)` plus a wrapping `Label` lets it wrap
                        // onto extra rows within the row's available width
                        // instead.
                        ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                            ui.allocate_ui(egui::vec2(time_col_w, row_h), |ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.colored_label(palette.muted_text, time);
                                });
                            });
                            ui.add(Label::new(RichText::new(text).color(palette.text)).wrap());
                        });
                    }
                });

            ui.add_space(extra_gap);
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        },
    );
    cancel
}

/// F20.2/F20.4/F20.5 (T61, 5.8 "Drive menu popup"): draws one panel's drive
/// menu as an `egui::Area` over the panel, anchored at the bottom-left corner
/// of its drive selector (`anchor`: the combo box, or the buttons row, as
/// [`path_header`] reports it). Returns `(choice, dismissed)`: a click on an
/// entry chooses it, and a click anywhere outside the popup dismisses it -
/// except on `just_opened`, the frame the menu first appeared, when the
/// popup's own `clicked_elsewhere` has no meaningful rect yet.
///
/// The entries are drawn through the same [`drive_entry`] the combo's own
/// list uses (Q124, F26.1), with the highlighted one filled `accent` and its
/// text `on_accent` (the first statement of the area's `Ui` is
/// `set_list_selection`, 5.7) - and, with drive icons on, its icon too, drawn
/// on that same fill (F26.7). The list scrolls inside the room left between
/// the anchor and the bottom of the main window's content rect, and the
/// highlighted entry is kept in view. In combo mode the popup is at least as
/// wide as the combo box.
///
/// The popup is an overlay (`Order::Foreground`), so it takes no layout space
/// and no other rect in the window moves (F20.2, F19.7) - except, in buttons
/// mode, its own width when drive icons are on (F26.8).
///
/// 8 plain parameters (one over clippy's default limit): `icons` (F26) is
/// reborrowed into [`drive_entry`] for each entry, `None`/icons-off drawing
/// the plain pre-F26 `selectable_label` with no slot.
#[allow(clippy::too_many_arguments)]
fn drive_menu_popup(
    ctx: &egui::Context,
    menu: &DriveMenu,
    side: Side,
    anchor: egui::Rect,
    drive_selector: DriveSelector,
    just_opened: bool,
    palette: &Palette,
    mut icons: Option<&mut IconCache>,
) -> (Option<usize>, bool) {
    let id = egui::Id::new(match side {
        Side::Left => "drive_menu_left",
        Side::Right => "drive_menu_right",
    });
    let scroll_id = egui::Id::new(match side {
        Side::Left => "drive_menu_left_scroll",
        Side::Right => "drive_menu_right_scroll",
    });
    let content_bottom = ctx.content_rect().bottom();
    let mut choice = None;
    // T106 (Finding 20): only this frame's highlighted row (if any) scrolls
    // itself into view below, not every frame's - see `highlight_changed`'s
    // own doc comment. T122 (Finding 31): `nav_generation` rides along so a
    // keypress that leaves `highlighted` unchanged (already at that edge of
    // `drives`) still counts as a change, re-scrolling a manually-scrolled
    // highlight back into view - see `DriveMenu::nav_generation`'s own doc
    // comment.
    let highlight_changed = highlight_changed(
        ctx,
        id,
        (menu.highlighted, menu.nav_generation),
        just_opened,
    );
    let response = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(anchor.left_bottom())
        // An `Area` keeps its size while hidden, so a menu reopened in a
        // different drive selector mode would stay as wide as it was last
        // time (combo mode's width, say). Re-measure on the frame it opens,
        // as egui's own `Popup` does (`!was_open_last_frame`).
        .sizing_pass(just_opened)
        .show(ctx, |ui| {
            set_list_selection(ui.visuals_mut(), palette);
            // F31.3/5.18 "Drawing": a label is never wrapped or cut, and a
            // wider entry (once its label arrives) widens the menu from the
            // next frame - scoped to this popup's own `Ui` only, not the
            // combo's list or any other menu.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let frame = egui::Frame::popup(ui.style());
            // The room below the anchor, less the popup frame's own vertical
            // margins, so the whole popup stays inside the window.
            let margin = frame.total_margin().sum();
            let room = (content_bottom - anchor.bottom() - margin.y).max(0.0);
            frame.show(ui, |ui| {
                if drive_selector == DriveSelector::Combo {
                    ui.set_min_width((anchor.width() - margin.x).max(0.0));
                }
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .max_height(room)
                    .show(ui, |ui| {
                        // Justified, as egui's own combo list is, so each
                        // entry's highlight and click area fill the popup's
                        // width rather than hugging its label.
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            for (index, drive) in menu.drives.iter().enumerate() {
                                let is_highlighted = index == menu.highlighted;
                                let letter = drive_combo_label(Some(drive));
                                let label = menu.labels.get(index).and_then(|l| l.as_deref());
                                let text = drive_menu_text(&letter, label);
                                let entry = drive_entry(
                                    ui,
                                    is_highlighted,
                                    Some(drive),
                                    text,
                                    icons.as_deref_mut(),
                                );
                                if is_highlighted && highlight_changed {
                                    entry.scroll_to_me(None);
                                }
                                if entry.clicked() {
                                    choice = Some(index);
                                }
                            }
                        });
                    });
            });
        });
    let dismissed = !just_opened && response.response.clicked_elsewhere();
    (choice, dismissed)
}

/// F24.2/F24.3's hint line (5.10 "Bookmark popup"), wrapped to the popup's
/// width. F41.17 (Q230, task T208) adds the `Ctrl+P` clause.
///
/// ux-review round 2 (MINOR): every space *within* a clause is `\u{00A0}`
/// (non-breaking), so epaint's own line breaker - which skips
/// `Whitespace::NON_BREAKING_SPACE` when it looks for a place to wrap
/// (epaint 0.36's `text_layout.rs`) - can never split a clause itself
/// across two lines; only the plain spaces around each ` · ` separator are
/// real break points, so a line only ever breaks between whole clauses.
/// Keep `ui/mod.rs`'s `bookmark_menu_tests::HINT` (a hand-duplicated copy
/// of this exact literal, for that module's own tests) in sync with any
/// future change here.
const BOOKMARK_HINT: &str = "Enter:\u{a0}go\u{a0}to\u{a0}folder · Insert:\u{a0}add\u{a0}current\u{a0}folder · Delete:\u{a0}remove · Ctrl+Up/Down:\u{a0}move · Ctrl+P:\u{a0}save/forget\u{a0}password · Esc:\u{a0}close";

/// F24.2's empty-list text, in `muted_text`, shown instead of any rows while
/// the bookmark list is empty (and nothing is highlighted then).
const NO_BOOKMARKS_TEXT: &str = "No bookmarks yet.";

/// F41.17's own trailing marker (Q230, task T208), appended in `muted_text`
/// to a remote bookmark row with a saved password.
const PASSWORD_SAVED_MARKER: &str = " · password saved";

/// [`bookmark_menu_popup`]'s own `bookmarks`/`saved_password_keys` pair,
/// bundled into one parameter (clippy's `too_many_arguments`, task T208) -
/// both are read-only snapshots `show` already has to hand, the same
/// "pass the real data" contract `PanelChrome::bookmarks`'s own doc comment
/// already follows.
struct BookmarkRows<'a> {
    bookmarks: &'a [String],
    saved_password_keys: &'a HashSet<ServerKey>,
}

/// The height `text` would occupy wrapped to `wrap_width` in `font_id`, via
/// the same per-context font metrics [`measure_text`] uses for its own
/// (unwrapped) width measurement - used by [`bookmark_menu_popup`] to reserve
/// room for the hint/error lines before the scroll area above them is built
/// (both are laid out below it, so their height must be known first).
fn wrapped_text_height(ui: &Ui, text: &str, font_id: FontId, wrap_width: f32) -> f32 {
    ui.fonts_mut(|f| {
        f.layout(text.to_string(), font_id, Color32::WHITE, wrap_width)
            .size()
            .y
    })
}

/// F24.2 (T78, 5.10 "Bookmark popup"): draws one panel's bookmark popup as an
/// `egui::Area` over its table area, anchored at `list_rect`'s top-left
/// corner (`list_rect.min`, directly below the path header in both
/// drive-selector modes) and exactly as wide as `list_rect` - unlike
/// [`drive_menu_popup`]'s combo-only `set_min_width`, this is an *exact*
/// width (`ui.set_width`) in every mode, so the popup never covers the other
/// panel. Returns `(choice, dismissed)`, the same shape `drive_menu_popup`
/// returns: a click on a row chooses it, and a click anywhere else in the
/// window (except on the hint/empty-list/error lines, which are inside the
/// popup's own `Area` and so never count as "elsewhere") dismisses it -
/// except on `just_opened`, the frame the popup first appeared, when the
/// popup's own `clicked_elsewhere` has no meaningful rect yet.
///
/// Inside, top to bottom: the scrollable list (`set_list_selection` as the
/// first statement of the list's own `Ui` - the `ScrollArea`'s, not the
/// `Area`'s, since unlike [`drive_menu_popup`] this popup also has the
/// hint/error lines outside the list, which must stay in the default
/// selection colours - then one `selectable_label` per bookmark, front-elided
/// to the row's own width (reserving room for [`PASSWORD_SAVED_MARKER`]
/// first, F41.17/Q230/task T208, when `saved_password_keys` has that row's
/// own [`bookmark_password_key`]) with a hover tooltip when elided, or
/// [`NO_BOOKMARKS_TEXT`] in `muted_text` with an empty list - nothing
/// highlighted then), [`BOOKMARK_HINT`] in `muted_text`, and - only when
/// `menu.error` is `Some` - the F24.7/F41.17 error line in `error_text`, both
/// wrapped to the popup's width. The scroll area's `max_height` leaves room
/// below it for the hint/error lines (measured with [`wrapped_text_height`]
/// before the scroll area is built, since both are drawn below it) so they
/// always stay visible, per 5.10's "so those always stay visible".
fn bookmark_menu_popup(
    ctx: &egui::Context,
    menu: &BookmarkMenu,
    rows: BookmarkRows<'_>,
    side: Side,
    list_rect: egui::Rect,
    just_opened: bool,
    palette: &Palette,
) -> (Option<usize>, bool) {
    let BookmarkRows {
        bookmarks,
        saved_password_keys,
    } = rows;
    let id = egui::Id::new(match side {
        Side::Left => "bookmark_menu_left",
        Side::Right => "bookmark_menu_right",
    });
    let scroll_id = egui::Id::new(match side {
        Side::Left => "bookmark_menu_left_scroll",
        Side::Right => "bookmark_menu_right_scroll",
    });
    let content_bottom = ctx.content_rect().bottom();
    let mut choice = None;
    // T106 (Finding 20)/T122 (Finding 31): see `drive_menu_popup`'s own
    // identical comment.
    let highlight_changed = highlight_changed(
        ctx,
        id,
        (menu.highlighted, menu.nav_generation),
        just_opened,
    );
    let response = egui::Area::new(id)
        .order(egui::Order::Foreground)
        .fixed_pos(list_rect.min)
        // See `drive_menu_popup`'s own comment: re-measure on the frame the
        // popup opens, so it is never stuck at a stale size from before (e.g.
        // a path longer than any bookmark shown since).
        .sizing_pass(just_opened)
        .show(ctx, |ui| {
            let frame = egui::Frame::popup(ui.style());
            let margin = frame.total_margin().sum();
            frame.show(ui, |ui| {
                // F24.2/5.10: "The frame's outer width is list_rect.width()" -
                // always exact, unlike the drive menu's combo-only minimum.
                ui.set_width((list_rect.width() - margin.x).max(0.0));

                let font_id = TextStyle::Body.resolve(ui.style());
                let gap = ui.spacing().item_spacing.y;
                let wrap_width = ui.available_width();
                let hint_height =
                    wrapped_text_height(ui, BOOKMARK_HINT, font_id.clone(), wrap_width);
                let error_height = menu
                    .error
                    .as_deref()
                    .map(|error| wrapped_text_height(ui, error, font_id.clone(), wrap_width));
                let below_list = gap + hint_height + error_height.map_or(0.0, |h| gap + h);
                let room = (content_bottom - list_rect.top() - margin.y - below_list).max(0.0);

                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .max_height(room)
                    .show(ui, |ui| {
                        // 5.10: "set_list_selection(...) as the first
                        // statement of the list's own Ui" - scoped to this
                        // `ScrollArea`'s `Ui` only, unlike the Area-level call
                        // `drive_menu_popup` makes (which has no hint/error
                        // lines outside its own list to leave untouched).
                        set_list_selection(ui.visuals_mut(), palette);
                        // Justified, as the drive menu's own list is, so each
                        // row's highlight and click area fill the popup's
                        // width rather than hugging its label.
                        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
                            if bookmarks.is_empty() {
                                ui.label(
                                    RichText::new(NO_BOOKMARKS_TEXT).color(palette.muted_text),
                                );
                            } else {
                                for (index, path) in bookmarks.iter().enumerate() {
                                    let is_highlighted = index == menu.highlighted;
                                    // A `selectable_label` is a `Button`,
                                    // which wraps its text at
                                    // `available_width - 2 * button_padding.x`
                                    // (`egui::widgets::button`), not at the
                                    // bare `available_width` - subtract the
                                    // padding here too, or a path whose text
                                    // is up to that much narrower than the
                                    // row can pass this "does it fit" check
                                    // and still wrap onto a second line
                                    // inside the button instead of getting
                                    // front-elided (review finding, T78).
                                    let row_width = (ui.available_width()
                                        - 2.0 * ui.spacing().button_padding.x)
                                        .max(0.0);
                                    // F41.17/Q230 (task T208): reserve
                                    // `PASSWORD_SAVED_MARKER`'s own width
                                    // first, so a saved-password row's front
                                    // elision leaves room for it instead of
                                    // measuring the path text alone and then
                                    // overflowing once the marker is
                                    // appended.
                                    let has_password = bookmark_password_key(path)
                                        .is_some_and(|key| saved_password_keys.contains(&key));
                                    let marker_width = if has_password {
                                        measure_text(ui, PASSWORD_SAVED_MARKER, font_id.clone())
                                    } else {
                                        0.0
                                    };
                                    let path_row_width = (row_width - marker_width).max(0.0);
                                    let text = elide_path_front(path, |candidate| {
                                        measure_text(ui, candidate, font_id.clone())
                                            <= path_row_width
                                    });
                                    let was_elided = text != *path;
                                    // `Color32::PLACEHOLDER` lets the row's
                                    // own text take whatever colour the
                                    // widget's current state (selected,
                                    // hovered, plain) already paints a
                                    // `selectable_label`'s text in - the
                                    // same technique the drive combo's own
                                    // icon-reserving label uses (see that
                                    // `LayoutJob`'s own doc comment).
                                    //
                                    // ux-review round 2 (MAJOR): the marker
                                    // itself cannot just stay `muted_text`
                                    // unconditionally the way this comment
                                    // used to justify (by analogy with the
                                    // drive combo's PLACEHOLDER-only label) -
                                    // unlike that combo, THIS row can be
                                    // painted on `accent` (highlighted), and
                                    // `muted_text` on `accent` measures as
                                    // low as ~1.2:1 across the built-in
                                    // themes, effectively invisible on
                                    // exactly the row Ctrl+P just acted on
                                    // (it always targets the highlighted
                                    // row). `palette.on_accent` is the same
                                    // colour `set_list_selection` already
                                    // gives the row's own PLACEHOLDER text
                                    // once highlighted (`selection.stroke.
                                    // color`), so using it here keeps the
                                    // marker exactly as readable as the
                                    // path text next to it.
                                    let marker_color = if is_highlighted {
                                        palette.on_accent
                                    } else {
                                        palette.muted_text
                                    };
                                    let mut job = egui::text::LayoutJob::default();
                                    job.append(
                                        &text,
                                        0.0,
                                        egui::TextFormat::simple(
                                            font_id.clone(),
                                            Color32::PLACEHOLDER,
                                        ),
                                    );
                                    if has_password {
                                        job.append(
                                            PASSWORD_SAVED_MARKER,
                                            0.0,
                                            egui::TextFormat::simple(font_id.clone(), marker_color),
                                        );
                                    }
                                    let entry = ui.selectable_label(is_highlighted, job);
                                    let entry = if was_elided {
                                        entry.on_hover_text(path)
                                    } else {
                                        entry
                                    };
                                    if is_highlighted && highlight_changed {
                                        entry.scroll_to_me(None);
                                    }
                                    if entry.clicked() {
                                        choice = Some(index);
                                    }
                                }
                            }
                        });
                    });
                ui.label(RichText::new(BOOKMARK_HINT).color(palette.muted_text));
                if let Some(error) = &menu.error {
                    ui.label(RichText::new(error.as_str()).color(palette.error_text));
                }
            });
        });
    let dismissed = !just_opened && response.response.clicked_elsewhere();
    (choice, dismissed)
}

/// Runs `add_contents` in a `Ui` whose layout centers its children both
/// horizontally and vertically within the `Ui`'s rect (F1.14's status line,
/// which sits in its own strip cell rather than in the table). Centring on
/// the main (vertical) axis matters here: a plain `Layout::top_down` pins the
/// line of text to the cell's top edge and leaves the whole spare height
/// below it, so the status band looked about twice as tall as its text. This
/// is the same layout [`table_cell_centered`] uses.
fn centered(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.with_layout(
        Layout::centered_and_justified(egui::Direction::TopDown),
        add_contents,
    );
}

/// Runs `add_contents` in a table cell's `Ui`, centring its children
/// horizontally and vertically within the cell (F1.7's Ext/Size/Date column
/// header and cell text). This is the same layout [`centered`] uses for the
/// status line; a plain `Layout::top_down` would pin a line of text to the
/// cell's top edge. The Name column keeps the table's own left-aligned
/// `cell_layout` (see `show`), which centres vertically only.
fn table_cell_centered(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.with_layout(
        Layout::centered_and_justified(egui::Direction::TopDown),
        add_contents,
    );
}

/// F28.7's header mark geometry: the 3 points of the small filled triangle
/// painted just after a sorted column's title, given that title label's own
/// rect and the direction to point it in. `x0` is the mark's left edge (the
/// title's right edge plus [`SORT_MARK_GAP`]); `cy` is the title's vertical
/// centre. Ascending points up, descending points down.
fn sort_mark_points(title: egui::Rect, direction: SortDirection) -> [egui::Pos2; 3] {
    let x0 = title.right() + SORT_MARK_GAP;
    let cy = title.center().y;
    let w = SORT_MARK_WIDTH;
    let h = SORT_MARK_HEIGHT;
    match direction {
        SortDirection::Ascending => [
            egui::pos2(x0, cy + h / 2.0),
            egui::pos2(x0 + w, cy + h / 2.0),
            egui::pos2(x0 + w / 2.0, cy - h / 2.0),
        ],
        SortDirection::Descending => [
            egui::pos2(x0, cy - h / 2.0),
            egui::pos2(x0 + w, cy - h / 2.0),
            egui::pos2(x0 + w / 2.0, cy + h / 2.0),
        ],
    }
}

/// Draws one table header title exactly as before F28 (`ui.strong(title)`),
/// then - only when `mark` is `Some(direction)` - additionally paints
/// [`sort_mark_points`]'s filled triangle in empty space right after it
/// (F28.7). Nothing is allocated for the mark: no `allocate_*` call, no
/// extra label, and no change to the title's own text or position, so the
/// title sits in exactly the same place with or without a mark (F28.7,
/// F19.7). Callers run this directly for the Name column, and inside
/// [`table_cell_centered`] for Ext/Size/Date, exactly where `ui.strong(title)`
/// used to be called directly.
///
/// For Ext/Size/Date, `table_cell_centered`'s layout centres *and justifies*
/// the label, so `response.rect` itself is the whole, wide cell (sized for
/// `EXT_SAMPLE`/`SIZE_SAMPLE`/`DATE_SAMPLE`, not the short title) - using it
/// directly for `sort_mark_points` would put the mark at the cell's far
/// edge, past the visible glyphs and often into the next column. The title
/// actually painted (`ui.strong`'s own `TextShape`) sits centred *inside*
/// that rect, at `response.intrinsic_size()` (the label's un-justified,
/// natural size, per `Response::intrinsic_size`'s own doc comment) - which
/// is exactly the slack DESIGN.md 5.16 "Header mark" means by "the Ext,
/// Size and Date cells have room for the mark beside their centred titles".
/// Placing that intrinsic size back within `response.rect` using `ui`'s own
/// layout (the same `Layout::align_size_within_rect` a `Label` itself uses
/// to place its galley) recovers the title's own tight, visible rect.
/// `intrinsic_size()` is actually `Some` for every title here, including
/// Name's - a `Label` always sets it, per `Response::intrinsic_size`'s own
/// doc comment - but Name's cell isn't justified/stretched like
/// Ext/Size/Date's, so `response.rect` is already tight around its visible
/// text there, and placing that same size within an already-tight rect is a
/// no-op. The `None` fallback below exists only because the API's own
/// contract allows it; it isn't actually reachable for a `Label` in
/// practice.
fn header_title(ui: &mut Ui, title: &str, mark: Option<SortDirection>) {
    let response = ui.strong(title);
    if let Some(direction) = mark {
        let color = ui.visuals().strong_text_color();
        let title_rect = match response.intrinsic_size() {
            Some(size) => ui
                .layout()
                .align_size_within_rect(size.min(response.rect.size()), response.rect),
            None => response.rect,
        };
        let points = sort_mark_points(title_rect, direction);
        ui.painter().add(egui::Shape::convex_polygon(
            points.to_vec(),
            color,
            egui::Stroke::NONE,
        ));
    }
}

/// Test-only convenience wrapper around [`path_header_shown`] (T70): calls
/// it with `shown_path` set to `panel.path.display()`, exactly what every
/// `path_header` test wrote by hand before `PanelChrome` grew its own
/// `shown_path` field - so none of them had to change when `show` itself
/// moved to [`path_header_shown`] for F23.6. See that function's own doc
/// comment for what this (and `show`, the only other caller) actually
/// draws.
#[cfg(test)]
fn path_header(
    ui: &mut Ui,
    panel: &PanelState,
    side: Side,
    active: bool,
    drive_selector: DriveSelector,
    drives: &[PathBuf],
    palette: &Palette,
) -> HeaderOutput {
    let shown_path = panel.path.display().to_string();
    path_header_shown(
        ui,
        panel,
        side,
        active,
        drive_selector,
        drives,
        palette,
        &shown_path,
        None,
        None,
    )
}

/// Draws the path header line, highlighted with the accent colour when this
/// panel is active and muted otherwise (F1.9, section 5 "Colours"), plus,
/// in `DriveSelector::Combo` mode (F1.15, unchanged by T38), a drive-
/// selector combo box showing the current drive letter next to the full
/// path text. In `DriveSelector::Buttons` mode (F18.2/T38) the combo box is
/// not shown at all; instead [`drive_buttons_row`] draws one button per
/// drive in `drives` in its own row directly above this one. Returns (in
/// [`HeaderOutput`]) the drive root the user picked this frame, if any (from
/// whichever of the two is active) - `ui/mod.rs` applies it by calling
/// `AppState::select_drive`, the same "report, don't mutate" pattern
/// `click_outcome` uses for row clicks - and the rect of the drive selector,
/// which the T61 drive menu anchors to. The combo's own drive list ([`list_drives`], which probes every
/// letter `A:` to `Z:` with `Path::exists` and can stall for seconds on a
/// disconnected network drive, Q7) is computed once when the popup opens and
/// cached in `ui`'s per-frame data store for as long as it stays open,
/// rather than on every frame the popup is shown - buttons mode instead
/// reads the already-computed `drives` (`AppState::drives`, kept fresh by
/// `ui/mod.rs`/`AppState::refresh_drives`, F18.5), since there is no popup
/// to gate a probe on.
///
/// Paints `shown_path` (F23.6's display path, `AppState::display_path`/
/// `PanelChrome::shown_path`) in the header and its tooltip instead of
/// `panel.path.display()` directly, and - via `panel.floor.is_some()`,
/// `true` only while the panel is inside an open share (`AppState::
/// poll_net` and `AppState::navigate` set it to `Some`; `PanelState::go_to`,
/// in `src/panel.rs`, is the only other writer, clearing it back to `None` -
/// those three are `floor`'s only writers) - never highlighting a drive, in
/// the combo list or the buttons row, and showing `\\` as the combo's own
/// selected text, while the panel is in a share (F23.6: "The drive combo
/// shows `\\`... No drive is highlighted"). `panel.remote.is_some()` (F41,
/// T207) is the exact parallel for a remote (SFTP/SCP/FTPS) folder: `//` in
/// place of `\\`, and the same "never highlighted" rule, via `in_remote`/
/// `no_drive_highlight` below. `show` is the only production caller, and
/// always passes a real `shown_path`/relies on `in_share`/`in_remote`;
/// [`path_header`] above is only a test-only convenience wrapper that every
/// pre-T70 test still calls (`in_share` and `in_remote` are both always
/// `false` there, matching a local, non-share, non-remote panel's behaviour
/// exactly).
///
/// 10 plain parameters (three over clippy's default limit): kept this way
/// rather than bundled into a chrome-style struct (as `PanelChrome` is for
/// [`show`]) because, unlike `show`, this has only two call sites in the
/// whole crate - [`show`] itself and [`path_header`] above - neither of
/// which repeats across dozens of tests the way `PanelChrome` literals do.
///
/// `icons` (F26, 5.13 "Drive entries"/"Closed combo"): reborrowed
/// (`as_deref_mut`) into [`drive_buttons_row`] in buttons mode, or into the
/// combo's own `show_ui` list and the `retain_drives` call right after its
/// fresh `list_drives` read in combo mode - `None` (every pre-F26 test, via
/// [`path_header`] above) draws every drive widget exactly as before F26.
#[allow(clippy::too_many_arguments)]
fn path_header_shown(
    ui: &mut Ui,
    panel: &PanelState,
    side: Side,
    active: bool,
    drive_selector: DriveSelector,
    drives: &[PathBuf],
    palette: &Palette,
    shown_path: &str,
    mut path_edit: Option<PathEditChrome<'_>>,
    mut icons: Option<&mut IconCache>,
) -> HeaderOutput {
    let color = if active {
        palette.active_header
    } else {
        palette.muted_text
    };
    let current_drive = drive_root(&panel.path);
    let in_share = panel.floor.is_some();
    // F41 (T207, the parallel of `in_share` above): `true` exactly while
    // this panel shows a remote (SFTP/SCP/FTPS) folder (`panel.remote.
    // is_some()`) - never highlighting a drive, in the combo list or the
    // buttons row, and showing `//` as the combo's own selected text, the
    // same way `in_share` already does for a share's `\\`.
    let in_remote = panel.remote.is_some();
    // Neither a share nor a remote folder sits on a local drive, so no
    // drive is ever drawn selected/highlighted while either is true -
    // passed to `drive_buttons_row` below under its own `in_share`
    // parameter (shared with the combo list's own `is_selected` check
    // further down), which only cares that *some* non-drive location is
    // active, not which kind.
    let no_drive_highlight = in_share || in_remote;

    // F18.2/F18.4: the buttons row is its own line, above the combo/path
    // line below - drawn first so it ends up visually on top.
    // `selector_rect` is the drive selector's own rect (the buttons row, or
    // the combo box below), the anchor of the T61 drive menu popup.
    let mut path_clicked = false;
    let (mut drive_selected, mut selector_rect) = if drive_selector == DriveSelector::Buttons {
        drive_buttons_row(
            ui,
            panel,
            current_drive.as_deref(),
            drives,
            palette,
            no_drive_highlight,
            icons.as_deref_mut(),
        )
    } else {
        (None, egui::Rect::NOTHING)
    };

    // Keys used to cache the drive list across frames while the combo popup
    // stays open (see the comment where `drives` is computed below). Only
    // read/written in `DriveSelector::Combo` mode.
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
    ui.horizontal(|ui| {
        if drive_selector == DriveSelector::Combo {
            let was_open = ui
                .data(|d| d.get_temp::<bool>(was_open_key))
                .unwrap_or(false);
            let label = if in_remote {
                REMOTE_COMBO_LABEL.to_string()
            } else if in_share {
                UNC_COMBO_LABEL.to_string()
            } else {
                drive_combo_label(current_drive.as_deref())
            };
            // F26.1/F26.8 (5.13 "Closed combo"): with drive icons on, the
            // label is a `LayoutJob` whose one section reserves `side + gap`
            // of empty space before it (`leading_space`) - the slot itself
            // is painted below, once `show_ui` has returned - instead of
            // the plain label string used when drive icons are off (or no
            // `icons` at all), which keeps this branch byte-identical to
            // before F26 in that state. `Color32::PLACEHOLDER` makes the
            // combo paint the label text in its own state colour, exactly
            // as plain text would (2.26: "`Painter::galley`'s fallback
            // colour replaces placeholder text").
            let shows_drive_icons = icons
                .as_deref()
                .is_some_and(|cache| cache.shows_drive_icons());
            let slot_side = shows_drive_icons.then(|| drive_slot_side(ui));
            let selected_text: egui::WidgetText = match slot_side {
                Some(side) => {
                    let gap = ui.spacing().icon_spacing;
                    let mut job = egui::text::LayoutJob::default();
                    job.append(
                        &label,
                        side + gap,
                        egui::TextFormat::simple(
                            TextStyle::Button.resolve(ui.style()),
                            egui::Color32::PLACEHOLDER,
                        ),
                    );
                    job.into()
                }
                None => label.into(),
            };
            let response = egui::ComboBox::from_id_salt(match side {
                Side::Left => "panel_left_drive_combo",
                Side::Right => "panel_right_drive_combo",
            })
            .selected_text(selected_text)
            .show_ui(ui, |ui| {
                // T54 (5.7, Q59 revised): the first statement, before
                // anything else in the closure - so the highlighted
                // current drive reads like the F18.2 drive buttons/F14 tab
                // row (`palette.on_accent`) instead of egui's low-contrast
                // base pair, scoped to this list's own `Ui` only.
                set_list_selection(ui.visuals_mut(), palette);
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
                    // F26.5/5.13 "Retain triggers" (1): the combo's own
                    // fresh drive-list read, the frame its list opens, is
                    // one of the two places a drive list counts as
                    // "freshly read" - forget any answered drive icon whose
                    // drive has left the list since it was last read.
                    if let Some(cache) = icons.as_deref_mut() {
                        cache.retain_drives(&fresh);
                    }
                    fresh
                };
                for drive in drives {
                    // F23.6/F23.11 (and F41's own parallel, T207): never
                    // highlighted while in a share or a remote folder, even
                    // if a fake backend's local mount folder happens to sit
                    // on one of these very drives.
                    let is_selected =
                        !no_drive_highlight && current_drive.as_deref() == Some(drive.as_path());
                    let text = drive_combo_label(Some(&drive));
                    // Report the click whenever it would change the panel's
                    // folder, including a click on the panel's *current* drive
                    // (F1.15: "Choosing one moves that panel to the drive
                    // root"), which the old `!is_selected` guard wrongly
                    // dropped, e.g. clicking `C:` from `C:\Code\new-project`
                    // must still navigate to `C:\`.
                    let entry =
                        drive_entry(ui, is_selected, Some(&drive), text, icons.as_deref_mut());
                    if entry.clicked() && panel.path != drive {
                        drive_selected = Some(drive);
                    }
                }
            });
            let is_open_now = response.inner.is_some();
            ui.data_mut(|d| d.insert_temp(was_open_key, is_open_now));
            selector_rect = response.response.rect;

            // F26.1/F26.2/F26.8 (5.13 "Closed combo"): paint the current
            // drive's icon into the slot the layout job above reserved,
            // now that `show_ui`'s own closure (and so its borrow of
            // `icons`) has ended. The slot needs no `Sense` of its own -
            // the combo button's own click covers its whole rect, so a
            // click on the icon still opens the list (F26.7). An empty
            // slot, with nothing looked up, while the panel is in a share
            // (`\\`, Q127), a remote folder (`//`, T207), or has no drive
            // root at all (`?`).
            if let Some(side) = slot_side {
                let r = selector_rect;
                let pad = ui.spacing().button_padding;
                let slot = egui::Rect::from_min_size(
                    egui::pos2(r.left() + pad.x, r.center().y - side / 2.0),
                    egui::Vec2::splat(side),
                );
                let key = if no_drive_highlight {
                    None
                } else {
                    current_drive.as_deref().and_then(drive_icon_key)
                };
                if let (Some(key), Some(cache)) = (key, icons) {
                    if let Some(id) = cache.get(&key) {
                        paint_icon(ui, id, slot);
                    }
                }
            }
        }
        // T44/F1.9 (UX review finding 1): the header elides from the
        // *front* (keeping the trailing path component visible, so two
        // panels in sibling folders never show the same header) instead of
        // the end, via the shared, egui-free `elide_path_front` (5.5
        // "Front elision of paths"). `fits` lays a candidate out with the
        // same font metrics `measure_text` already uses for column sizing
        // (`layout_no_wrap`, matching what the label below actually paints)
        // and compares it against the width left in this `horizontal` after
        // the combo box (or the full header width in buttons mode, since
        // nothing else has claimed any of it yet) - the same "whole header
        // text is elided to the width left after the drive combo" rule 5.5
        // spells out.
        //
        // A plain `ui.label` here would otherwise have no wrap and no clip
        // (`Ui::wrap_mode` defaults to `TextWrapMode::Extend` inside this
        // `horizontal`'s non-wrapping layout, see `egui::Ui::wrap_mode`),
        // laid out at its full natural text width regardless of how much
        // room is actually left - and because `Ui::horizontal` allocates
        // the space its child actually used (`Ui::scope_dyn` ->
        // `advance_cursor_after_rect` -> `Placer::expand_to_include_rect`),
        // an oversized label rect would widen *this whole panel's*
        // `Ui::max_rect`/cursor for the rest of the frame, throwing off
        // everything painted below in the same `Ui` (this was the exact
        // mechanism behind an earlier long-path rendering corruption bug).
        // Pre-eliding the text to a string that already fits `fits` avoids
        // that without needing egui's own truncation: `.extend()` (no wrap,
        // no clip, no egui-added `…`) is used instead of `.truncate()`
        // precisely because a `…` added by egui at the end would undo the
        // front elision just performed (5.5).
        let available = ui.available_width();
        let font_id = TextStyle::Body.resolve(ui.style());
        match &mut path_edit {
            // F23.2: while this side is being edited, an editable field
            // takes the label's exact place - same remaining width
            // (`desired_width(available)`, the same `available` the label
            // itself would have been elided to below, F19.7), the label's
            // own font, and no frame/margin of its own (a `TextEdit`'s
            // default frame and text margin would otherwise both shift and
            // visibly box the text, unlike the plain label), so nothing in
            // the header - or anything below it - moves. `edit.text` is a
            // local copy `ui/mod.rs` owns (never a live reference into
            // `AppState::path_edit`, see `PanelChrome::path_edit`'s own doc
            // comment), so this module still never mutates `AppState`
            // itself. T54 (5.7)'s selection/caret colours are scoped to just
            // this field, like every other text field in the app.
            Some(edit) => {
                let field_id = path_edit_id(side);
                // MINOR (post-T71 review finding 4): `desired_width` is
                // `available` minus a few pixels, not `available` itself -
                // the outline painted below is now drawn a few pixels
                // *outside* the field's own rect (`expand2`, see that
                // comment), so reserving the full `available` here would
                // push the outline's right edge past this column's own
                // boundary (overlapping the drive combo/separator) and clip
                // the caret at the end of a long path.
                let field_width = (available - 3.0).max(0.0);
                // F23.2 (post-T71 review finding, this task): `ui/mod.rs::
                // CommanderApp::frame` already calls `prime_path_edit_focus`
                // for `field_id` *before* this field is ever built (see that
                // function's own doc comment), so on the normal, already-
                // primed path this field already has focus - and a correctly
                // installed `escape: true` event filter, from `handle_events`
                // noticing `id_previous_frame == field_id` - the instant it's
                // built below. Captured *before* `ui.add` so it reflects the
                // state `prime_path_edit_focus` left behind, not anything
                // `handle_events` itself may change while building the field.
                let primed = ui.ctx().memory(|m| m.has_focus(field_id));
                let response = ui
                    .scope(|ui| {
                        set_text_field_selection(ui.visuals_mut(), palette);
                        ui.add(
                            egui::TextEdit::singleline(edit.text)
                                .id(field_id)
                                .font(TextStyle::Body)
                                .frame(egui::Frame::NONE)
                                .margin(egui::Margin::ZERO)
                                .desired_width(field_width)
                                // MINOR (finding 3): `TextEdit`'s own
                                // default event filter doesn't capture
                                // Escape (`escape: false` - see its own doc
                                // comment: "tab and escape [move focus
                                // away] by default"), so `egui` itself
                                // would otherwise surrender this field's
                                // focus the instant it sees an
                                // `Event::Key(Escape)`, in `Context::
                                // begin_pass` - *before* `handle_keyboard`
                                // (which runs inside the very same pass,
                                // but afterwards) ever gets to look at
                                // `ctx.memory(|m| m.has_focus(..))` to
                                // decide whether `handle_path_edit_keyboard`
                                // 's own Escape arm (`cancel_path_edit`)
                                // applies this frame. Without this, that
                                // arm is never actually reached - the
                                // field already reads as unfocused by the
                                // time `handle_keyboard` checks, so Esc
                                // falls through to whichever of the command
                                // line/panel keymap would otherwise handle
                                // it, which can have its own, unrelated
                                // side effects (e.g. closing an open quick
                                // search). The same fix
                                // `ui/command_line.rs`'s own field already
                                // has, for the same reason.
                                .event_filter(egui::EventFilter {
                                    horizontal_arrows: true,
                                    vertical_arrows: true,
                                    tab: false,
                                    escape: true,
                                }),
                        )
                    })
                    .inner;
                // F23.2: "On the first frame, the field requests focus and
                // selects all of its text." `ui/mod.rs::CommanderApp::
                // frame` already primes both of these
                // (`prime_path_edit_focus`, below) the instant `AppState::
                // begin_path_edit` opens the edit - *before* this field is
                // ever built - so by the time this module first draws it,
                // it already has focus (and this selection) from this very
                // first paint onward (post-T71 review finding 2: a request
                // made only here, after the field is built, left that very
                // first frame unfocused, and any key event arriving during
                // it went to `handle_panel_keyboard` instead of this
                // field - a one-frame window `ui/mod.rs::handle_keyboard`'s
                // own doc comment on the dispatch order explains).
                // Repeating the request/selection here is then a no-op in
                // that normal, already-primed case; it only matters for a
                // caller that builds this field directly - as this
                // module's own unit tests do - without going through `ui/
                // mod.rs`'s priming call first. Gated on `!primed` (post-T71
                // review finding, this task): when `ui/mod.rs` already
                // primed this field, repeating `request_focus` here would
                // re-run `Memory::request_focus`, which resets the focused
                // widget's event filter back to `TextEdit`'s own default
                // (`escape: false`) - wiping out the `escape: true` filter
                // `handle_events` just installed above on this very same
                // build, since priming already made `id_previous_frame ==
                // field_id` by the time it ran. It would also re-select all
                // of `edit.text`, which by this point already contains
                // whatever the user typed *this* frame, clobbering that
                // keystroke's effect by the next frame instead of appending
                // to it.
                if edit.focus_pending && !primed {
                    response.request_focus();
                    select_all_path_edit_text(ui.ctx(), field_id, edit.text);
                }
                // F23.2: "The outline is painted on top" - an accent-
                // coloured border the plain label never has, so edit mode
                // reads as clearly editable. MINOR (finding 4): at
                // `CONTROL_RADIUS`, not `CONTAINER_RADIUS` - this field is
                // only ~15-18px tall, and `CONTAINER_RADIUS` on something
                // this short draws a near-pill whose stroke visually
                // collides with the glyphs/caret right at the field's own
                // edges. Painted a few pixels outside the field's own rect
                // (`expand2`, not the field's exact rect), so there is
                // breathing room around the glyphs/caret without allocating
                // any extra layout space - painting-only, so this changes
                // nothing about which width anything else gets (F19.7
                // safe).
                ui.painter().rect_stroke(
                    response.rect.expand2(egui::vec2(3.0, 2.0)),
                    egui::CornerRadius::same(CONTROL_RADIUS),
                    egui::Stroke::new(1.0, palette.accent),
                    egui::StrokeKind::Inside,
                );
            }
            None => {
                // T44/F1.9 (UX review finding 1): the header elides from the
                // *front* (keeping the trailing path component visible, so two
                // panels in sibling folders never show the same header) instead of
                // the end, via the shared, egui-free `elide_path_front` (5.5
                // "Front elision of paths"). `fits` lays a candidate out with the
                // same font metrics `measure_text` already uses for column sizing
                // (`layout_no_wrap`, matching what the label below actually paints)
                // and compares it against the width left in this `horizontal` after
                // the combo box (or the full header width in buttons mode, since
                // nothing else has claimed any of it yet) - the same "whole header
                // text is elided to the width left after the drive combo" rule 5.5
                // spells out.
                //
                // A plain `ui.label` here would otherwise have no wrap and no clip
                // (`Ui::wrap_mode` defaults to `TextWrapMode::Extend` inside this
                // `horizontal`'s non-wrapping layout, see `egui::Ui::wrap_mode`),
                // laid out at its full natural text width regardless of how much
                // room is actually left - and because `Ui::horizontal` allocates
                // the space its child actually used (`Ui::scope_dyn` ->
                // `advance_cursor_after_rect` -> `Placer::expand_to_include_rect`),
                // an oversized label rect would widen *this whole panel's*
                // `Ui::max_rect`/cursor for the rest of the frame, throwing off
                // everything painted below in the same `Ui` (this was the exact
                // mechanism behind an earlier long-path rendering corruption bug).
                // Pre-eliding the text to a string that already fits `fits` avoids
                // that without needing egui's own truncation: `.extend()` (no wrap,
                // no clip, no egui-added `…`) is used instead of `.truncate()`
                // precisely because a `…` added by egui at the end would undo the
                // front elision just performed (5.5).
                //
                // F23.2: `Sense::click()` (plus `on_hover_cursor`'s text-cursor
                // hint) turns a click here into `path_clicked` - `ui/mod.rs`
                // applies it with `AppState::begin_path_edit`, replacing this
                // very label with the field above on the next frame.
                let elided_path = elide_path_front(shown_path, |candidate| {
                    measure_text(ui, candidate, font_id.clone()) <= available
                });
                let was_elided = elided_path != shown_path;
                let response = ui
                    .add(
                        egui::Label::new(RichText::new(elided_path).color(color).strong())
                            .sense(egui::Sense::click())
                            .extend(),
                    )
                    .on_hover_cursor(egui::CursorIcon::Text);
                if response.clicked() {
                    path_clicked = true;
                }
                // `.extend()` (unlike `.truncate()`) doesn't get egui's own
                // `show_tooltip_when_elided` hover tooltip - it was never truncated
                // by egui, so egui has no idea the text was shortened at all - so
                // when `elide_path_front` actually dropped something, attach the
                // full path as an explicit hover tooltip ourselves (found both by
                // the code reviewer and by the ux-reviewer driving the real app:
                // without this, there was no way left in the app to see a folder's
                // full path short of maximizing the window). Skip it when nothing
                // was elided, so a short/already-fitting path doesn't grow a
                // redundant tooltip that repeats what's already on screen.
                if was_elided {
                    response.on_hover_text(shown_path);
                }
            }
        }
    });
    ui.separator();
    HeaderOutput {
        drive_selected,
        selector_rect,
        path_clicked,
    }
}

/// What [`path_header`] reports back to [`show`]: the drive root picked this
/// frame (see `path_header`'s own doc comment), the rect of the drive
/// selector (combo box or buttons row) that the drive menu anchors to (T61),
/// and whether the path label was clicked this frame (F23.2, `None` while
/// this side is already being edited - see [`path_header_shown`]'s `match`).
struct HeaderOutput {
    drive_selected: Option<PathBuf>,
    selector_rect: egui::Rect,
    path_clicked: bool,
}

/// F23.2: the stable `egui::Id` of `side`'s path-edit `TextEdit`, shared
/// between [`path_header_shown`] (which builds the field under this id) and
/// `ui/mod.rs::handle_keyboard` (which checks its focus, the same
/// `command_line::command_line_id`-style contract `ui/command_line.rs`
/// documents for its own field).
pub fn path_edit_id(side: Side) -> egui::Id {
    egui::Id::new(match side {
        Side::Left => "path_edit_field_left",
        Side::Right => "path_edit_field_right",
    })
}

/// F23.2: selects all of `text` in the field `field_id`'s own
/// `TextEditState` - the same "pre-selected" effect `ui/dialogs.rs::
/// store_select_all` gives a freshly opened dialog field, duplicated here
/// (rather than imported) since this module has no other reason to depend
/// on `ui/dialogs.rs` and the whole function is a handful of lines.
fn select_all_path_edit_text(ctx: &egui::Context, field_id: egui::Id, text: &str) {
    let mut state = egui::text_edit::TextEditState::load(ctx, field_id).unwrap_or_default();
    let select_all = egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(text.chars().count()),
    );
    state.cursor.set_char_range(Some(select_all));
    state.store(ctx, field_id);
}

/// F23.2 (post-T71 review finding 2): gives `side`'s path-edit field
/// keyboard focus and pre-selects all of `text`, *before* the field is ever
/// built - `ui/mod.rs::CommanderApp::frame` calls this the instant
/// `AppState::begin_path_edit` opens the edit (the same frame as the click
/// that opened it, right after `path_header_shown` has drawn this frame's
/// plain label - the field itself isn't built until the *next* frame).
///
/// Unlike `ui/dialogs.rs`'s modal fields (`text_input_modal`'s own doc
/// comment on `store_select_all`'s before-and-after dance), there is no
/// first-ever-open "sizing pass" to work around here: this field is never
/// inside an `egui::Area`/`egui::Modal` of its own - the panel's `Ui` is
/// always enabled - so a single request made before the field exists at
/// all is always enough. `egui::Context::begin_pass` on the very next
/// frame already has the focus (and the stored selection) in place before
/// `path_header_shown` ever runs that frame, so `ui/mod.rs::handle_keyboard`
/// (which runs *before* this module draws anything) already routes that
/// frame's keyboard input to `handle_path_edit_keyboard` instead of
/// `handle_panel_keyboard`, and the field paints already focused/selected
/// on its very first visible frame.
pub fn prime_path_edit_focus(ctx: &egui::Context, side: Side, text: &str) {
    let field_id = path_edit_id(side);
    ctx.memory_mut(|m| m.request_focus(field_id));
    select_all_path_edit_text(ctx, field_id, text);
}

/// F26.1: the drive icon slot's side length - `ICON_SIZE` (16 points), or the
/// button's own inner height (`spacing.interact_size.y` minus twice
/// `spacing.button_padding.y`) if that is smaller (so a future, shorter row
/// would still never make the slot taller than its own row). Not the text
/// style's line height: that is narrower than the inner height and would
/// scale the icon down and blur it (found during T92's UX review). Centring
/// and the gap to the label are left to the caller (`drive_entry`'s atom
/// layout, or the closed combo's own slot rect).
fn drive_slot_side(ui: &Ui) -> f32 {
    ICON_SIZE.min(ui.spacing().interact_size.y - 2.0 * ui.spacing().button_padding.y)
}

/// F25/F26 (5.12 "Name cell", 5.13 "Drive entries"): snaps `rect`'s top-left
/// corner to the pixel grid (`GuiRounding::round_to_pixels`) before painting
/// `id` there at `rect`'s own size, with a plain full-opacity UV rect
/// (`(0,0)`-`(1,1)`). `rect` itself (the slot egui laid out and hit-tests
/// against) is left alone - only the painted copy is snapped - because the
/// slot's rect routinely lands on a fractional pixel (it is centred inside a
/// taller row/button by egui's own layout), and a crisp icon painted there
/// unsnapped gets smeared across two pixel rows under
/// `TextureOptions::LINEAR` filtering. Factored out of the Name cell's own
/// icon paint (F25, T84) so the drive widgets (F26: `drive_entry` and the
/// closed combo's own slot) share the exact same code, with no change to the
/// Name cell's own behaviour.
fn paint_icon(ui: &Ui, id: egui::TextureId, rect: egui::Rect) {
    use egui::emath::GuiRounding as _;
    let img_rect =
        egui::Rect::from_min_size(rect.min.round_to_pixels(ui.pixels_per_point()), rect.size());
    ui.painter().image(
        id,
        img_rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        egui::Color32::WHITE,
    );
}

/// F26.1/F26.7/F26.8 (5.13 "Drive entries"): one drive widget - a button, a
/// combo-list item, or a drive-menu entry - with its icon slot. `selected`,
/// `text` and the returned `Response` mean exactly what they do for
/// `ui.selectable_label`, the widget this *is* when icons are off: when
/// `icons` is `None`, or a `Some` cache whose `shows_drive_icons()` is
/// `false` (icons off at the provider level, or no drive provider at all,
/// F26.9), this is exactly `ui.selectable_label(selected, text)` - no slot,
/// byte-identical to every call site's pre-F26 code (F26.8's "with drive
/// icons off, every drive widget is exactly as before F26").
///
/// Otherwise, a square `drive_slot_side` atom is reserved before the label
/// (egui's own `icon_spacing` gap between atoms, F26.1) via
/// `egui::Atom::custom`/`Button::selectable(..).atom_ui(ui)` - the same
/// widget, so T47's `selection.stroke` override (the buttons row) and T54's
/// `set_list_selection` (the combo list, the drive menu) still apply
/// unchanged, and the slot is reserved whether or not the icon has arrived
/// (F26.4's "its slot is empty" while pending), so nothing shifts once it
/// does. `drive`'s icon (via `drive_icon_key`) is painted into the atom's own
/// rect, with `paint_icon`, only once the cache already has an answer for
/// it - `drive` is `None` for a widget with no drive root (not used by any
/// call site today, but keeps the signature uniform and the fallback total).
/// The whole widget's `Response` is returned either way, so a click anywhere
/// on the slot is a click on the entry (F26.7) - the caller's own
/// click/selection logic around this call does not change.
fn drive_entry(
    ui: &mut Ui,
    selected: bool,
    drive: Option<&Path>,
    text: String,
    icons: Option<&mut IconCache>,
) -> egui::Response {
    let cache = match icons {
        Some(cache) if cache.shows_drive_icons() => cache,
        _ => return ui.selectable_label(selected, text),
    };
    let side = drive_slot_side(ui);
    let slot = egui::Id::new("drive_icon_slot"); // only needs to be unique within one button
    let out = egui::Button::selectable(
        selected,
        (egui::Atom::custom(slot, egui::Vec2::splat(side)), text),
    )
    .atom_ui(ui);
    if let (Some(rect), Some(key)) = (out.rect(slot), drive.and_then(drive_icon_key)) {
        if let Some(id) = cache.get(&key) {
            paint_icon(ui, id, rect);
        }
    }
    out.response
}

/// F18.2/F18.4's drive-buttons row (`DriveSelector::Buttons`), drawn by
/// [`path_header`] in place of the F1.15 combo box: one button per drive in
/// `drives` (already in drive-letter order, the same order
/// [`crate::fs::list_drives`] returns and the combo box lists them in),
/// labelled the same way the combo's own items are ([`drive_combo_label`],
/// e.g. `C:`). `Ui::horizontal_wrapped` lays widgets out left to right and
/// wraps onto a new row once it runs out of the `Ui`'s available width
/// (rather than clipping or scrolling, F18.4) - since [`show`] renders this
/// inside the panel's own column `Ui`, that width is exactly the panel's
/// width, so the row wraps exactly when the buttons don't fit the panel.
/// `current_drive`'s button (if present in `drives`) is drawn selected via
/// `ui.selectable_label`, the same widget - and so the same `accent`
/// highlight (`palette::visuals_for`'s `selection.bg_fill`) - the combo's
/// own drive items already use; every other button in the row is never
/// selected (F18.2: "There are no other buttons in the row"). The selected
/// button's label is painted in `palette.on_accent` (T47/F18.2, 5.5 "Text on
/// an `accent` fill"), set on this row's own child `Ui` only, not app-wide
/// (see this function's own `ui.visuals_mut()` line below). Returns the
/// drive root the user clicked this frame, if any, skipping the report only
/// when the panel is already exactly at that root (F18.3 still reports a
/// click on the *current* drive's own button when the panel is somewhere
/// under it, not at its root - the same "report unless it would be a true
/// no-op" rule `path_header`'s combo loop uses). Like every clickable
/// widget in this app besides text fields, a button here never holds
/// keyboard focus (F18.6): egui 0.36 doesn't give a widget focus on a
/// click, only `TextEdit` requests it, so a drive button clicked with the
/// mouse never becomes egui's focused widget in the first place; separately,
/// `ui/mod.rs::handle_keyboard` maps Tab through `map_key` regardless of
/// what egui's own focus currently is, and clears any Tab-driven focus move
/// every frame no dialog is open, the same generic mechanism that already
/// covers the menu bar's `Settings` button.
///
/// `no_drive_highlight` (F23.6/F23.11, T70; F41's own parallel, T207) is
/// `true` while the panel is inside an open share (`panel.floor.is_some()`)
/// or shows a remote folder (`panel.remote.is_some()`), checked by the
/// caller, [`path_header_shown`]: no button is drawn selected then,
/// regardless of `current_drive` - which otherwise could spuriously match a
/// local drive a fake backend's mount folder (tests) or a stale
/// `current_drive` happens to sit on.
///
/// F26.1/F26.8: `icons` is reborrowed (`as_deref_mut`) into [`drive_entry`]
/// for each button, which draws the plain pre-F26 `selectable_label` (no
/// icon, no width change) whenever `icons` is `None` or drive icons are off.
fn drive_buttons_row(
    ui: &mut Ui,
    panel: &PanelState,
    current_drive: Option<&Path>,
    drives: &[PathBuf],
    palette: &Palette,
    no_drive_highlight: bool,
    mut icons: Option<&mut IconCache>,
) -> (Option<PathBuf>, egui::Rect) {
    let mut drive_selected = None;
    let row = ui.horizontal_wrapped(|ui| {
        // T47/F18.2/5.5 "Mechanism": scoped to this row's own child `Ui`
        // only (the closure `horizontal_wrapped` hands this `ui` is a copy
        // of the style, not the app-wide one) - set first, before any
        // `selectable_label` below paints with it. Not set on `visuals_for`/
        // app-wide, which would also repaint a focused `TextEdit`'s border
        // and the ops-strip progress bar's percentage text in `on_accent`
        // (5.5 "Not global").
        ui.visuals_mut().selection.stroke.color = palette.on_accent;
        for drive in drives {
            let is_selected = !no_drive_highlight && current_drive == Some(drive.as_path());
            let text = drive_combo_label(Some(drive));
            let resp = drive_entry(ui, is_selected, Some(drive), text, icons.as_deref_mut());
            if resp.clicked() && panel.path != *drive {
                drive_selected = Some(drive.clone());
            }
        }
    });
    (drive_selected, row.response.rect)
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
/// relative current path ([`drive_root`] returning `None`). Off Windows
/// (F23.12, later pass T73) the only drive is the filesystem root, `/`:
/// trimming every trailing separator from it would otherwise leave an empty
/// label, so that case keeps the text as-is.
fn drive_combo_label(drive: Option<&Path>) -> String {
    match drive.and_then(|d| d.to_str()) {
        Some(text) => {
            let trimmed = text.trim_end_matches(['\\', '/']);
            if trimmed.is_empty() {
                text.to_string()
            } else {
                trimmed.to_string()
            }
        }
        None => "?".to_string(),
    }
}

/// F31.2/5.18 "Drawing": the drive menu entry's own text - `letter` alone
/// with no label, or `"{letter} {label}"` with one (`C: Data`). Private: only
/// [`drive_menu_popup`] uses this - the combo box, its list and the drive
/// buttons keep calling [`drive_combo_label`] alone (F31.1).
fn drive_menu_text(letter: &str, label: Option<&str>) -> String {
    match label {
        Some(label) => format!("{letter} {label}"),
        None => letter.to_string(),
    }
}

/// F41.19/F41.20's own suffix (T207), appended to F1.14's status line text
/// (`format_status`'s own `status`) whenever the active remote listing left
/// rows out (`PanelState::remote_skipped`): SCP's
/// `<status> · <N> name(s) with line breaks not shown` for
/// `SkipKind::LineBreaks`, or FTPS's
/// `<status> · <N> line(s) the server sent could not be read` for
/// `SkipKind::UnparsableLines`. Returns `status` unchanged for
/// `SkipKind::None` (`skipped` is always `0` then, by
/// `RemoteListing::skipped_kind`'s own contract) - every local, share and
/// archive panel, since their `remote_skipped` is always `(0, SkipKind::
/// None)` (see that field's own doc comment).
fn append_remote_skipped_suffix(status: String, skipped: usize, kind: SkipKind) -> String {
    match kind {
        SkipKind::None => status,
        SkipKind::LineBreaks => {
            format!("{status} · {skipped} name(s) with line breaks not shown")
        }
        SkipKind::UnparsableLines => {
            format!("{status} · {skipped} line(s) the server sent could not be read")
        }
    }
}

/// The `<Mode>:` prefix used by [`quick_search_line_text`] (F8.3), matching
/// the setting's radio-button labels (F8.12) and their worked example
/// (`Prefix: co`).
fn mode_label(mode: MatchMode) -> &'static str {
    match mode {
        MatchMode::Prefix => "Prefix",
        MatchMode::Substring => "Substring",
        MatchMode::Regex => "Regex",
    }
}

/// F8.3's quick-search line text, without the F8.6 suffix (kept separate so
/// it can be given its own colour - see [`quick_search_line`]):
/// `<Mode>: <query>`, for example `Prefix: co`.
pub fn quick_search_line_text(query: &str, mode: MatchMode) -> String {
    format!("{}: {}", mode_label(mode), query)
}

/// F8.6's suffix appended right after the query on the quick-search line,
/// or `None` for `Found`/`Empty` (no suffix at all - an empty query is not a
/// search failure, DESIGN.md's own `SearchStatus::Empty` doc comment).
pub fn quick_search_suffix(status: SearchStatus) -> Option<&'static str> {
    match status {
        SearchStatus::Empty | SearchStatus::Found => None,
        SearchStatus::NoMatch => Some(" (no match)"),
        SearchStatus::InvalidPattern => Some(" (invalid pattern)"),
    }
}

/// Renders F8.3's quick-search line in place of the panel's normal status
/// line: `<Mode>: <query>` in `palette.text`, immediately followed by F8.6's
/// suffix, if any, in `palette.error_text` (section 5.2's "Colours (F9)"
/// rule, T29). Both sections are laid out as a single `LayoutJob` rendered by
/// one `ui.label` call (rather than `ui.horizontal` with two labels) so the
/// surrounding `centered()` wrapper - which centers a `Ui`'s children, not
/// the text within a single child that always claims the full row width -
/// actually centers this line, matching the normal status line it replaces.
fn quick_search_line(ui: &mut Ui, search: &QuickSearch, mode: MatchMode, palette: &Palette) {
    let font_id = TextStyle::Body.resolve(ui.style());
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &quick_search_line_text(&search.query, mode),
        0.0,
        egui::TextFormat {
            font_id: font_id.clone(),
            color: palette.text,
            ..Default::default()
        },
    );
    if let Some(suffix) = quick_search_suffix(search.status) {
        job.append(
            suffix,
            0.0,
            egui::TextFormat {
                font_id,
                color: palette.error_text,
                ..Default::default()
            },
        );
    }
    ui.label(job);
}

/// Renders one cell's text (section 5.2 "Colours (F9)"): `marked_text` when
/// the row is marked (F1.12) - taking priority over the cursor row's own
/// colour, matching the reference's marked-row styling staying visible on
/// the cursor row too - `cursor_text` for the unmarked cursor row, `text`
/// otherwise.
fn cell_label(ui: &mut Ui, text: &str, marked: bool, is_cursor_row: bool, palette: &Palette) {
    let color = if marked {
        palette.marked_text
    } else if is_cursor_row {
        palette.cursor_text
    } else {
        palette.text
    };
    ui.label(RichText::new(text).color(color));
}

/// Measures the pixel width of `text` in `font_id`, using the current
/// `egui::Context`'s font metrics. `pub(crate)` (rather than private) so
/// `ui/command_line.rs::show` can reuse it for `cd_prompt`'s `fits` closure
/// (T44/F12.1) instead of duplicating the same `layout_no_wrap` call.
pub(crate) fn measure_text(ui: &Ui, text: &str, font_id: FontId) -> f32 {
    ui.fonts_mut(|f| {
        f.layout_no_wrap(text.to_string(), font_id, Color32::WHITE)
            .size()
            .x
    })
}

/// T106 (Finding 20): whether a popup's highlighted row (`highlighted`)
/// changed since the last frame it was visible, tracked in `ctx.data` keyed
/// off the popup's own `id`. The drive menu, the bookmark popup and the
/// history popup each call this once per frame, *before* building their
/// list, and only call `scroll_to_me` on a row this frame reports `true`
/// for. Calling it unconditionally on every frame the row stays highlighted
/// fought the user's own mouse wheel and the scroll bar (it kept re-centring
/// the highlighted row even while they were actively scrolling elsewhere).
/// `pub(crate)` so `ui/command_line.rs::history_popup` can share it rather
/// than duplicating the same `ctx.data` dance.
///
/// Cleared on `just_opened` (the same "reset on reopen" shape
/// `history_popup`'s own press latch already uses), so a stale value left
/// over from a previous, now-closed session of the same popup can never
/// silently suppress its reopened self's first scroll.
pub(crate) fn highlight_changed<T>(
    ctx: &egui::Context,
    id: egui::Id,
    highlighted: T,
    just_opened: bool,
) -> bool
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let key = id.with("highlighted");
    if just_opened {
        ctx.data_mut(|d| d.remove::<T>(key));
    }
    let previous = ctx.data(|d| d.get_temp::<T>(key));
    ctx.data_mut(|d| d.insert_temp(key, highlighted.clone()));
    previous != Some(highlighted)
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

/// T120 (UX review finding 29): the total width taken up by the gaps between
/// the table's 4 columns (Name/Ext/Size/Date), 3 gaps of `item_spacing_x`
/// each - `egui_extras::Sizing::to_lengths` treats these as part of what the
/// columns' own widths must leave room for, the same as every other column's
/// width. `show`'s own `column_gaps` (the real thing that decides whether
/// this frame's Date column, and so the whole table, overflows the panel -
/// see that call site's own comment) and [`min_table_width`] (the *predicted*
/// overflow threshold [`measured_min_table_width`] budgets the main window's
/// `min_inner_size` for) both call this, instead of each writing `3.0 *
/// item_spacing_x` out by hand, so the two can never drift apart by one of
/// them being updated (say, if a column were ever added or removed) without
/// the other.
fn column_gaps_width(item_spacing_x: f32) -> f32 {
    3.0 * item_spacing_x
}

/// T89/F25 (UX review finding 16): the Name column's *soft* floor for this
/// frame - [`NAME_MIN_WIDTH`] unchanged when `shows_icons` is `false`, or
/// `NAME_MIN_WIDTH + icon_slot_w` when it's `true`. F25 (T85) added a square
/// icon slot plus one `item_spacing.x` gap before the name text
/// (`icon_slot_w`, which the caller computes the same way `show`'s Name
/// cell itself does, `ICON_SIZE.min(row_height) + item_spacing.x`), but
/// left `NAME_MIN_WIDTH`
/// itself unchanged, so at a narrow window the slot ate most of the floor,
/// leaving almost no room for the name text - the icons-off floor still
/// showed a few characters (`clip`, `notes`), the icons-on one collapsed to
/// a lone ellipsis. Growing the floor by the slot's own width keeps the same
/// amount of name text visible alongside the icon that was visible without
/// it.
///
/// *Changed by T89's fix round 2 (UX review MAJOR regression):* this
/// function's result (`name_min_w`) is no longer `show`'s *actual*
/// `Column::remainder().at_least(..)` argument - that stays the plain
/// [`NAME_MIN_WIDTH`] constant unconditionally. `name_min_w` only feeds
/// `shrink_date_width`'s budget, so Date starts shrinking as soon as Name-
/// at-its-icon-slot-floor needs the room; once Date is already at *its* own
/// floor and the panel is still too narrow, `Column::remainder()`'s own
/// arithmetic (computed from the plain `NAME_MIN_WIDTH` floor, with no
/// further mechanism needed) naturally gives the icon slot's width back to
/// Name instead of forcing an overflow - see the `at_least` call site's own
/// comment - so turning icons on no longer moves the point at which the
/// table overflows the panel.
pub fn name_min_width(shows_icons: bool, icon_slot_w: f32) -> f32 {
    if shows_icons {
        NAME_MIN_WIDTH + icon_slot_w
    } else {
        NAME_MIN_WIDTH
    }
}

/// The fixed/floor column widths `show` and [`measured_min_table_width`]
/// both need every frame, measured the same way by [`panel_column_metrics`]
/// below - kept as one struct (rather than 4 loose return values) so the
/// two call sites can't accidentally pass the wrong measurement into the
/// wrong parameter of whatever they feed it to.
struct ColumnMetrics {
    ext_w: f32,
    size_w: f32,
    full_date_w: f32,
    min_date_w: f32,
}

/// T120 (UX review finding 29, round 2): applies the same `ScrollStyle::
/// solid()` override (see its call site in `show` for why solid, not
/// floating, scroll bars matter here) and measures the same
/// `TextStyle::Body`-font `EXT_SAMPLE`/`SIZE_SAMPLE`/`DATE_SAMPLE`/
/// [`ELLIPSIS`] samples `show` and [`measured_min_table_width`] both need -
/// the one place that does this, so a future change to the font, the
/// samples, or the scroll style can't update one call site's copy without
/// the other silently falling out of sync (exactly the drift the first T120
/// pass's [`column_gaps_width`] already closed for the column-gap term; this
/// closes it for the column widths themselves).
fn panel_column_metrics(ui: &mut Ui) -> ColumnMetrics {
    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
    let font_id = TextStyle::Body.resolve(ui.style());
    let ext_w = column_width(measure_text(ui, EXT_SAMPLE, font_id.clone()));
    let size_w = column_width(measure_text(ui, SIZE_SAMPLE, font_id.clone()));
    let full_date_w = column_width(measure_text(ui, DATE_SAMPLE, font_id.clone()));
    // T58/F1.6 (UX review finding 11): the smallest the Date column may
    // shrink to at a narrow panel width - just enough for one `ELLIPSIS`
    // character plus the same cell padding every fixed column gets
    // (`column_width`), so it never disappears outright, mirroring the Name
    // column's own [`name_min_width`] floor. Computed from the same font as
    // the other samples above, before that `font_id` is consumed.
    let min_date_w = column_width(measure_text(ui, ELLIPSIS, font_id));
    ColumnMetrics {
        ext_w,
        size_w,
        full_date_w,
        min_date_w,
    }
}

/// The vertical scroll bar's own reserved layout width under the
/// `ScrollStyle::solid()` override [`panel_column_metrics`] applies - one
/// read shared by `show` (which only charges it against the available width
/// when a scrollbar is actually needed this frame) and
/// [`measured_min_table_width`] (which always budgets for it; see
/// [`min_table_width`]'s own doc comment for why).
fn scrollbar_reserved_width(ui: &Ui) -> f32 {
    ui.spacing().scroll.allocated_width()
}

/// T58/F1.6 (UX review finding 11): the Date column's width for this frame.
/// Normally the column stays at its full, fixed [`DATE_SAMPLE`] width
/// (`full_date_w`) - but when the panel is too narrow to fit the Name
/// column at its own [`name_min_width`] floor (`name_min_w`) plus the Ext,
/// Size and full Date widths side by side (`available_for_columns`, the
/// table's own available width minus the scrollbar's reserved width when
/// one is shown), the Date column shrinks into whatever is left, down to
/// `min_date_w` at the smallest so it never disappears outright - mirroring
/// the Name column's own floor. Only Date shrinks, never Ext or Size: Date
/// is the widest fixed column, so it's the one this fallback gives up first
/// when the panel physically can't fit the full Name-at-its-floor, Ext,
/// Size and Date widths side by side - this is not an attempt to mimic the
/// reference app's own truncation behaviour (SPEC.md says not to copy that),
/// just what's left once there's nowhere else to take the space from.
///
/// This only picks the width; it does no truncation itself. `Column::
/// exact`'s own `clip(true)` (set unconditionally by `egui_extras`,
/// independent of this function) makes the cell's `Ui` truncate its actual
/// date text with an ellipsis to fit whatever width this returns, the same
/// way the Name column already truncates long names - see the `show` call
/// site.
pub fn shrink_date_width(
    available_for_columns: f32,
    name_min_w: f32,
    ext_w: f32,
    size_w: f32,
    full_date_w: f32,
    min_date_w: f32,
) -> f32 {
    let budget = available_for_columns - name_min_w - ext_w - size_w;
    full_date_w.min(budget.max(min_date_w))
}

/// T118/F1 (UX review finding 27): the narrowest one panel's table can be
/// and still never end up wider than the panel itself, for whatever this
/// frame's already-measured `ext_w`/`size_w`/`min_date_w`/`item_spacing_x`/
/// `scrollbar_w` are (the same values `show` itself measures every frame -
/// see [`measured_min_table_width`] for the version that measures them from
/// a real `egui::Context`). Built from the same per-column floors `show`'s
/// own `Column::remainder().at_least(..)`/[`shrink_date_width`] call sites
/// use: the plain [`NAME_MIN_WIDTH`] floor - unconditionally, *not* the
/// icons-on [`name_min_width`] soft floor, which only ever widens
/// `shrink_date_width`'s Date budget, never the Name column's own `at_least`
/// floor passed to the table (see that function's own doc comment, and UX
/// review finding 29/T120's note: `name_min_width` is not what decides
/// whether the table overflows) - plus the fixed Ext/Size widths, the
/// narrowest Date may shrink to (`min_date_w`), the 3 gaps between the
/// table's 4 columns ([`column_gaps_width`], the same helper `show`'s own
/// `column_gaps` calls, so this can't drift from it), and the scrollbar's
/// own reserved width (`scrollbar_w`) - always budgeted for here, even for a
/// panel that doesn't currently need one, since a scrollbar appearing is
/// the narrower, more overflow-prone case (`show`'s own `available_for_
/// columns` already subtracts it the same way before `shrink_date_width`
/// ever runs).
///
/// A pure function of its already-measured inputs, unlike `show` itself, so
/// it can be unit-tested without a live `Ui`.
pub fn min_table_width(
    ext_w: f32,
    size_w: f32,
    min_date_w: f32,
    item_spacing_x: f32,
    scrollbar_w: f32,
) -> f32 {
    NAME_MIN_WIDTH + ext_w + size_w + min_date_w + column_gaps_width(item_spacing_x) + scrollbar_w
}

/// [`min_table_width`]'s inputs, measured from `ctx` the same way `show`
/// itself measures them (same `EXT_SAMPLE`/`SIZE_SAMPLE`/`ELLIPSIS` samples,
/// same `ScrollStyle::solid()` override, same `TextStyle::Body` font) via a
/// throwaway headless pass - the same "open a `run_ui` pass just to read a
/// style/font value" shape this module's own tests already use (e.g.
/// `ui_min_date_w`). `main.rs` calls this to size the main window's
/// `NativeOptions::viewport.min_inner_size` before `eframe::run_native` ever
/// creates a real window - the only place in startup with no live panel
/// `Ui` of its own to measure from.
pub fn measured_min_table_width(ctx: &egui::Context) -> f32 {
    let mut width = 0.0;
    let mut output = ctx.run_ui(Default::default(), |ui| {
        let ColumnMetrics {
            ext_w,
            size_w,
            min_date_w,
            ..
        } = panel_column_metrics(ui);
        let item_spacing_x = ui.spacing().item_spacing.x;
        let scrollbar_w = scrollbar_reserved_width(ui);
        width = min_table_width(ext_w, size_w, min_date_w, item_spacing_x, scrollbar_w);
    });
    output.textures_delta.clear();
    width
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

/// The Size-column text (F1.5/F52.2): `<DIR>` for `..` always, and for a
/// plain directory with no cached or in-progress size (`dir_size` is
/// `None`); `Calculating...` while one is in progress (`Some(DirSize::
/// Calculating)`); the formatted byte count once it is done (`Some(DirSize::
/// Done(bytes))`, via the same `format_size` a file uses) regardless of the
/// entry's current mark state (F52.2); the thousands-separated byte count
/// for a file. `dir_size` is only ever meaningful for a `Dir` entry - the
/// caller (`panel_view::show`) passes `None` for `Parent`/`File` rows, and
/// this never looks it up itself; it also doesn't choose the
/// `Calculating...` text's colour (`palette.muted_text`, F52.2) - that's the
/// caller's job, since this function only returns the text.
pub fn row_size_text(entry: &Entry, dir_size: Option<DirSize>) -> String {
    match entry.kind {
        EntryKind::Parent => "<DIR>".to_string(),
        EntryKind::Dir => match dir_size {
            Some(DirSize::Calculating) => "Calculating...".to_string(),
            Some(DirSize::Done(bytes)) => format_size(bytes),
            None => "<DIR>".to_string(),
        },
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
/// click, since a double-click's second click also reports as `clicked()`;
/// among single clicks, Ctrl takes priority over Shift (F48.4: "Ctrl wins").
pub fn click_outcome(
    idx: usize,
    double_clicked: bool,
    clicked: bool,
    ctrl_held: bool,
    shift_held: bool,
) -> Option<PanelClick> {
    if double_clicked {
        Some(PanelClick::Open(idx))
    } else if clicked {
        Some(if ctrl_held {
            PanelClick::CtrlMark(idx)
        } else if shift_held {
            PanelClick::ShiftMark(idx)
        } else {
            PanelClick::Cursor(idx)
        })
    } else {
        None
    }
}

/// Whether `panel` currently shows a server's share list (F23.14) - the
/// same two-part check `AppState::share_list_server` makes (the panel is at
/// its own `floor`, and `net::server_of_path` names its path), reimplemented
/// here rather than shared, since that one lives on `AppState` and takes a
/// `Side`, while every row below only ever has `&PanelState` to ask. F39.6:
/// none of a share list's rows are draggable.
fn panel_is_share_list(panel: &PanelState) -> bool {
    panel.floor.as_deref() == Some(panel.path.as_path()) && server_of_path(&panel.path).is_some()
}

/// F39.6/Q199 (5.19 "Drag out"): whether a press currently on a row should
/// start a drag out this frame - pure and unit-testable, the same "plain
/// function, `show` wires the live `egui`/pointer state into it" split
/// [`click_outcome`] above already uses.
/// - `draggable` is `false` for `[..]` and for every row of a share list
///   (F39.6's "these are not draggable" list - `show` folds both checks
///   together before calling this, since neither changes mid-press).
/// - `already_fired` is the "at most once per press" guard `show` keeps in
///   `egui::Ui` temp data, keyed on the press's own origin (see `show`'s
///   `fired_for_press`) rather than a bare bool - a code review found a
///   bare bool, cleared only once the button came back up, can stay `true`
///   across a same-frame release-then-press and silently swallow the next
///   drag.
/// - `pointer_down_on_row` is `Response::is_pointer_button_down_on()` -
///   egui's own layer-aware hit test result from press time onwards, true
///   only while the button is down *and* the press that is still down was
///   attributed to this row's own response, not a geometric
///   `rect.contains(press_origin)` check (a code-review MAJOR found the
///   geometric check also fires for a press that egui itself attributed to
///   a popup painted over the row - the bookmark popup, the drive menu and
///   the command-line history popup can all sit on top of table rows).
/// - `drag_distance` is the distance already travelled from the press
///   origin, when there both still is a press and a known pointer position
///   this frame (`None` otherwise) - checked against more than (not "at
///   least") [`DRAG_START_DISTANCE`] (Finding 64/T188: egui's own
///   click/drag boundary is strictly `> max_click_dist`, so at exactly
///   6.0pt a quick press-move-release both started a drag and still
///   registered as a click, toggling a mark it shouldn't have), and not
///   egui's own time-based "decidedly dragging" (Q199 explicitly rejects
///   that: "a long press without moving is still a click").
fn drag_start_row(
    draggable: bool,
    already_fired: bool,
    pointer_down_on_row: bool,
    drag_distance: Option<f32>,
) -> bool {
    draggable
        && !already_fired
        && pointer_down_on_row
        && drag_distance.is_some_and(|d| d > DRAG_START_DISTANCE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::SortOrder;
    use crate::theme::{BUILTIN_THEMES, DARK, LIGHT};
    use std::collections::HashMap;
    use std::time::{Duration, Instant, SystemTime};

    /// A fixed `Palette` (built from the `LIGHT` built-in) for tests below
    /// that drive `show`/`path_header` through a real `egui::Context` but
    /// aren't themselves about theming (T29).
    fn test_palette() -> Palette {
        Palette::from(&LIGHT)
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

    /// A fixed `RemoteLoc` for the tests below (T207): `sftp://bob@srv/home/
    /// bob`, matching F41.24's own worked example.
    fn remote_loc_fixture() -> crate::remote::RemoteLoc {
        crate::remote::RemoteLoc {
            server: crate::remote::ServerKey {
                scheme: crate::remote::Scheme::Sftp,
                user: "bob".to_string(),
                host: "srv".to_string(),
                host_shown: "srv".to_string(),
                port: crate::remote::Scheme::Sftp.default_port(),
            },
            path: crate::remote::RemotePath::root().child("home").child("bob"),
        }
    }

    #[test]
    fn column_width_adds_padding_and_never_goes_negative() {
        assert_eq!(column_width(0.0), COLUMN_PADDING);
        assert_eq!(column_width(50.0), 50.0 + COLUMN_PADDING);
        assert_eq!(column_width(-100.0), 0.0);
    }

    #[test]
    fn name_min_width_examples() {
        // icon_slot_w = 24.0 throughout (`ICON_SIZE` 16.0 + a default
        // `item_spacing.x` of 8.0, the UX review finding's own "new 24px
        // icon slot" number).
        for (label, shows_icons, icon_slot_w, expected) in [
            // Icons off: plain `NAME_MIN_WIDTH`, `icon_slot_w` ignored
            // entirely (never added, whatever it is).
            ("icons off", false, 24.0, NAME_MIN_WIDTH),
            (
                "icons off, slot width ignored",
                false,
                999.0,
                NAME_MIN_WIDTH,
            ),
            // Icons on: `NAME_MIN_WIDTH` grows by the slot's width.
            (
                "icons on, default spacing",
                true,
                24.0,
                NAME_MIN_WIDTH + 24.0,
            ),
            // A row height small enough that the slot's own `ICON_SIZE.min(
            // row_height)` cap (computed by the caller, not this function)
            // shrank it below `ICON_SIZE`, plus a non-default item spacing.
            (
                "icons on, a smaller slot",
                true,
                11.0,
                NAME_MIN_WIDTH + 11.0,
            ),
            // Degenerate: a zero slot width (e.g. `item_spacing.x` of 0)
            // still just adds zero, never panics or goes negative.
            ("icons on, zero slot width", true, 0.0, NAME_MIN_WIDTH),
        ] {
            let actual = name_min_width(shows_icons, icon_slot_w);
            assert_eq!(
                actual, expected,
                "{label}: name_min_width({shows_icons}, {icon_slot_w}) should \
                 be {expected}, got {actual}"
            );
        }
    }

    #[test]
    fn shrink_date_width_examples() {
        // name_min_w = 40.0, ext_w = 30.0, size_w = 80.0 throughout (so the
        // fixed part of the budget - everything `shrink_date_width`
        // subtracts before comparing against `full_date_w`/`min_date_w` -
        // is always 150.0), full_date_w = 120.0, min_date_w = 20.0.
        for (label, available_for_columns, expected) in [
            // Plenty of room (budget 250.0, well above full_date_w): Date
            // stays at its full fixed width.
            ("wide panel", 400.0, 120.0),
            // Boundary: budget exactly equals full_date_w.
            ("budget == full_date_w", 270.0, 120.0),
            // Mid-range (budget 70.0, strictly between min_date_w and
            // full_date_w): Date shrinks to exactly that budget.
            ("mid-range panel", 220.0, 70.0),
            // Boundary: budget exactly equals min_date_w.
            ("budget == min_date_w", 170.0, 20.0),
            // Sub-floor (budget 10.0, below min_date_w): Date never goes
            // below its own floor.
            ("narrow panel", 160.0, 20.0),
            // Deeply sub-floor (negative budget): still clamped at the
            // floor, never negative.
            ("degenerate panel", 0.0, 20.0),
        ] {
            let actual = shrink_date_width(available_for_columns, 40.0, 30.0, 80.0, 120.0, 20.0);
            assert_eq!(
                actual, expected,
                "{label}: shrink_date_width({available_for_columns}, ..) should be {expected}, \
                 got {actual}"
            );
        }
    }

    /// T118/F1 (UX review finding 27): [`min_table_width`] is just
    /// `NAME_MIN_WIDTH` plus its 5 arguments, added up - `ext_w` = 30.0,
    /// `size_w` = 80.0, `min_date_w` = 20.0 (the same fixed values
    /// `shrink_date_width_examples` above uses), `item_spacing_x` = 8.0
    /// (egui's own default `Spacing::item_spacing.x`), `scrollbar_w` = 10.0
    /// (`ScrollStyle::solid()`'s own `bar_inner_margin + bar_width +
    /// bar_outer_margin`, the override `show` itself applies) - so
    /// `NAME_MIN_WIDTH` (40.0) + 30.0 + 80.0 + 20.0 + 3 * 8.0 (24.0) + 10.0 =
    /// 204.0.
    #[test]
    fn min_table_width_sums_the_panel_floors_plus_gaps_and_scrollbar() {
        let actual = min_table_width(30.0, 80.0, 20.0, 8.0, 10.0);
        assert_eq!(
            actual, 204.0,
            "min_table_width(30.0, 80.0, 20.0, 8.0, 10.0) should be 204.0, got {actual}"
        );
    }

    /// Unlike [`shrink_date_width`], [`min_table_width`] never clamps - each
    /// argument should move the result by exactly its own weight (1x for
    /// `ext_w`/`size_w`/`min_date_w`/`scrollbar_w`, 3x for `item_spacing_x`,
    /// the 3 gaps between the table's 4 columns).
    #[test]
    fn min_table_width_is_a_plain_sum_with_no_hidden_floor() {
        let base = min_table_width(0.0, 0.0, 0.0, 0.0, 0.0);
        assert_eq!(base, NAME_MIN_WIDTH);
        assert_eq!(min_table_width(1.0, 0.0, 0.0, 0.0, 0.0), base + 1.0);
        assert_eq!(min_table_width(0.0, 1.0, 0.0, 0.0, 0.0), base + 1.0);
        assert_eq!(min_table_width(0.0, 0.0, 1.0, 0.0, 0.0), base + 1.0);
        assert_eq!(min_table_width(0.0, 0.0, 0.0, 1.0, 0.0), base + 3.0);
        assert_eq!(min_table_width(0.0, 0.0, 0.0, 0.0, 1.0), base + 1.0);
    }

    /// [`overflow_threshold_is_unchanged_by_icons_on`] below fixes its own
    /// `NAME_MIN_WIDTH + EXT_W + SIZE_W + MIN_DATE_W` threshold at 170.0,
    /// with the exact same `EXT_W`/`SIZE_W`/`MIN_DATE_W` this test uses -
    /// that is the threshold below which the table overflows the panel.
    /// [`min_table_width`] must be exactly that threshold plus the 3 column
    /// gaps and the scrollbar's own width, so the two formulas - one
    /// deciding when the table overflows, the other sizing the window so
    /// the user can never reach that width - can never silently drift apart
    /// (UX review finding 29/T120's own concern, just for this pair of
    /// numbers rather than `name_min_width`).
    #[test]
    fn min_table_width_matches_the_overflow_threshold_used_elsewhere() {
        const EXT_W: f32 = 30.0;
        const SIZE_W: f32 = 80.0;
        const MIN_DATE_W: f32 = 20.0;
        const ITEM_SPACING_X: f32 = 8.0;
        const SCROLLBAR_W: f32 = 10.0;
        let threshold = NAME_MIN_WIDTH + EXT_W + SIZE_W + MIN_DATE_W;
        assert_eq!(
            threshold, 170.0,
            "sanity check on this test's own arithmetic"
        );

        let actual = min_table_width(EXT_W, SIZE_W, MIN_DATE_W, ITEM_SPACING_X, SCROLLBAR_W);
        assert_eq!(
            actual,
            threshold + 3.0 * ITEM_SPACING_X + SCROLLBAR_W,
            "min_table_width should be the overflow threshold plus the 3 \
             column gaps and the scrollbar's own width, got {actual}"
        );
    }

    /// T118/F1 (UX review finding 27) MINOR 4 (code reviewer): the
    /// render-and-check logic
    /// [`measured_min_table_width_is_wide_enough_to_avoid_the_overflow_bug`]
    /// below exercises at exactly [`measured_min_table_width`]'s own floor,
    /// factored out so a test can also check that it correctly *fails* at a
    /// width just below the floor (without this, a broken/vacuous check
    /// could pass at the floor by accident with nothing to catch it - see
    /// `measured_min_table_width_minus_ten_px_does_overflow_the_panel`
    /// below). Renders `panel` through `show` at `width`, with enough rows
    /// to force a scrollbar (the narrower, more overflow-prone case
    /// [`measured_min_table_width`] always budgets for) and `icons` wired
    /// in as this panel's own icon cache when `Some` (T89/T120: exercises
    /// with a real render, not just arithmetic, whether the hard
    /// [`NAME_MIN_WIDTH`] floor `show`'s own `Column::remainder().
    /// at_least(..)` actually uses - not the icons-on [`name_min_width`]
    /// *soft* floor - is what decides overflow, regardless of icons).
    /// Settles the scroll animation the same way `show_until_scroll_
    /// settles` does, then returns `None` if neither of T118's two overflow
    /// symptoms shows (the scrollbar track pushed past the panel's own
    /// width, or the Date header's clip width collapsed below its own
    /// `min_date_w` floor - `header_text_clip_width`'s own doc comment:
    /// that, not the clip rect's right edge, is what actually catches an
    /// overflow), or `Some(reason)` describing whichever one did.
    fn overflow_symptoms_at_width(
        ctx: &egui::Context,
        panel: &PanelState,
        palette: &Palette,
        width: f32,
        mut icons: Option<&mut IconCache>,
    ) -> Option<String> {
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(width, 300.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        true,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette,
                            icons: icons.as_deref_mut(),
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }

        let tracks = scrollbar_track_rects(&shapes, palette);
        if tracks.len() != 1 {
            return Some(format!(
                "expected exactly one scrollbar track to be painted with \
                 this many entries at {width}px, got {tracks:?}"
            ));
        }
        if tracks[0].right() > width + 0.5 {
            return Some(format!(
                "the scrollbar track's right edge ({}) was pushed past the \
                 panel's own width ({width}px)",
                tracks[0].right()
            ));
        }

        let min_date_w = ui_min_date_w(ctx);
        let date_width = header_text_clip_width(&shapes, "Date");
        if date_width < min_date_w - 0.5 {
            return Some(format!(
                "the Date header's clip width ({date_width}) collapsed \
                 below its own min width ({min_date_w}) at {width}px - the \
                 table overflowed the panel"
            ));
        }
        None
    }

    /// T118/F1 (UX review finding 27) regression test: rendering the panel
    /// at exactly [`measured_min_table_width`]'s own floor must not let the
    /// table overflow the panel - see [`overflow_symptoms_at_width`]'s own
    /// doc comment for exactly what that checks.
    #[test]
    fn measured_min_table_width_is_wide_enough_to_avoid_the_overflow_bug() {
        let (_dir, panel) = panel_with_files(40);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let floor = measured_min_table_width(&ctx);

        assert_eq!(
            overflow_symptoms_at_width(&ctx, &panel, &palette, floor, None),
            None,
            "the computed floor ({floor}px) should not overflow the panel"
        );
    }

    /// MINOR 4 (code reviewer): without this, a broken or vacuous
    /// [`overflow_symptoms_at_width`] (e.g. one that always returns `None`)
    /// would make the test above pass for the wrong reason - this checks
    /// that it correctly reports an overflow some way *below* the floor,
    /// where the table genuinely does not fit the panel.
    ///
    /// *A few px isn't actually enough, measured live*: `egui_extras`'s
    /// `Column::remainder().at_least(NAME_MIN_WIDTH)` is enforced as a true
    /// hard minimum even once the panel can no longer fit it - the deficit
    /// is absorbed first by the *scrollbar's own* reserved width shrinking
    /// (gracefully - still no visible symptom, since the whole table area
    /// still fits exactly inside `width`, scrollbar included), and only
    /// once that reserved width (a few px at this project's default style)
    /// is itself exhausted does the scrollbar track actually vanish (one of
    /// Finding 27's own two reported symptoms - "the scrollbar gets pushed
    /// out of the panel **or disappears**" - the other being the Date
    /// header clip collapsing, [`overflow_symptoms_at_width`]'s own other
    /// check). 10px comfortably clears that margin (checked live down to
    /// 1px steps: this fixture's own scrollbar reserve is under 7px), with
    /// headroom against float/font-metric jitter across machines.
    #[test]
    fn measured_min_table_width_minus_ten_px_does_overflow_the_panel() {
        let (_dir, panel) = panel_with_files(40);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let floor = measured_min_table_width(&ctx);

        assert!(
            overflow_symptoms_at_width(&ctx, &panel, &palette, floor - 10.0, None).is_some(),
            "10px below the computed floor ({floor}px) should overflow the \
             panel, but overflow_symptoms_at_width reported no symptoms"
        );
    }

    /// T120's own judgement call, exercised with a real render rather than
    /// only cross-checked against arithmetic the way
    /// `overflow_threshold_is_unchanged_by_icons_on` does below: the hard
    /// floor that decides overflow is the plain [`NAME_MIN_WIDTH`]
    /// regardless of icons, *not* the icons-on [`name_min_width`] soft
    /// floor (~24px wider) - so [`measured_min_table_width`]'s own floor
    /// must stay overflow-free with icons on too, the same way
    /// `measured_min_table_width_is_wide_enough_to_avoid_the_overflow_bug`
    /// above checks it with icons off.
    #[test]
    fn measured_min_table_width_is_wide_enough_with_icons_on_too() {
        let (_dir, panel) = panel_with_files(40);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let floor = measured_min_table_width(&ctx);

        let (provider, _calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        assert_eq!(
            overflow_symptoms_at_width(&ctx, &panel, &palette, floor, Some(&mut cache)),
            None,
            "the computed floor ({floor}px) should not overflow the panel \
             with icons on either"
        );
    }

    /// T89 fix round 2 (UX review MAJOR regression): the width below which
    /// the table overflows the panel must be the same whether icons are on
    /// or off - not ~24px (one icon slot) wider with icons on, which is
    /// exactly the regression the ux-reviewer caught in the first T89 fix.
    ///
    /// For every `available_for_columns` in this sweep (straddling
    /// `NAME_MIN_WIDTH + ext_w + size_w + min_date_w` - 170.0 with this
    /// test's fixed 30.0/80.0/20.0, the HEAD/icons-off overflow threshold),
    /// the *total* rendered column width (`name_off`/`name_on` + `ext_w` +
    /// `size_w` + `date_w`, ignoring the column gaps both cases pay
    /// identically, each a plain `Column::remainder().at_least(
    /// NAME_MIN_WIDTH)` simulation fed the matching `date_off`/`date_on`)
    /// comes out byte-for-byte identical whether `shrink_date_width`'s own
    /// `name_min_w` budget is the plain icons-off `NAME_MIN_WIDTH` or the
    /// icons-on `NAME_MIN_WIDTH + icon_slot_w` - even though `date_w`/
    /// `name_off`/`name_on` individually can briefly disagree in the
    /// (170.0, 194.0) sub-band where Date-on (whose
    /// own budget is always `icon_slot_w` smaller) has already clamped at
    /// `min_date_w` while Date-off hasn't quite yet, because each side's own
    /// slack between its floor and its natural remainder exactly cancels
    /// out. So the overflow amount (`total - available_for_columns`,
    /// positive below the threshold, <= 0 at/above it) is identical too -
    /// proving the threshold itself hasn't moved.
    #[test]
    fn overflow_threshold_is_unchanged_by_icons_on() {
        const EXT_W: f32 = 30.0;
        const SIZE_W: f32 = 80.0;
        const FULL_DATE_W: f32 = 120.0;
        const MIN_DATE_W: f32 = 20.0;
        const ICON_SLOT_W: f32 = 24.0;
        let name_min_w_off = NAME_MIN_WIDTH;
        let name_min_w_on = NAME_MIN_WIDTH + ICON_SLOT_W;
        // The HEAD (pre-T89) overflow threshold: below this, even Name at
        // plain NAME_MIN_WIDTH plus Ext/Size/Date-at-its-floor don't fit.
        let threshold = NAME_MIN_WIDTH + EXT_W + SIZE_W + MIN_DATE_W;
        assert_eq!(
            threshold, 170.0,
            "sanity check on this test's own arithmetic"
        );

        for available_for_columns in [
            threshold - 70.0,
            threshold - 10.0,
            threshold - 0.01,
            threshold,
            threshold + 0.01,
            threshold + 10.0,
            threshold + 70.0,
        ] {
            let date_off = shrink_date_width(
                available_for_columns,
                name_min_w_off,
                EXT_W,
                SIZE_W,
                FULL_DATE_W,
                MIN_DATE_W,
            );
            let date_on = shrink_date_width(
                available_for_columns,
                name_min_w_on,
                EXT_W,
                SIZE_W,
                FULL_DATE_W,
                MIN_DATE_W,
            );
            // `date_off`/`date_on` and the two `name_off`/`name_on` values
            // just below need not individually agree this close to the
            // threshold - in the (170.0, 194.0) sub-band Date-on (whose
            // budget is always `ICON_SLOT_W` smaller) is already clamped
            // at `MIN_DATE_W` while Date-off is not yet - but the *total*
            // rendered column width below always still comes out
            // byte-for-byte identical either way (each one's own slack
            // between its floor and its natural remainder exactly cancels
            // out), which is what actually decides whether the table
            // overflows. `name_off`/`name_on` mirror what `Column::
            // remainder().at_least(NAME_MIN_WIDTH)` itself computes at
            // `show`'s own call site (the plain constant, unconditionally -
            // see the code reviewer's MINOR 2 in the T89 fix round 3
            // report): the remainder left once Ext/Size/Date are accounted
            // for, floored at `NAME_MIN_WIDTH`, regardless of icons.
            let name_off = (available_for_columns - EXT_W - SIZE_W - date_off).max(NAME_MIN_WIDTH);
            let name_on = (available_for_columns - EXT_W - SIZE_W - date_on).max(NAME_MIN_WIDTH);
            let total_off = name_off + EXT_W + SIZE_W + date_off;
            let total_on = name_on + EXT_W + SIZE_W + date_on;
            assert_eq!(
                total_off, total_on,
                "available_for_columns = {available_for_columns}: the total \
                 rendered column width must be identical whether icons are on \
                 or off this close to the overflow threshold - T89 must not \
                 widen the overflow band"
            );

            let overflow = total_off - available_for_columns;
            if available_for_columns >= threshold {
                assert!(
                    overflow <= 0.001,
                    "available_for_columns = {available_for_columns} is at or \
                     above the HEAD threshold ({threshold}): the table should \
                     fit (overflow {overflow}), with or without icons"
                );
            } else {
                assert!(
                    overflow > 0.0,
                    "available_for_columns = {available_for_columns} is below \
                     the HEAD threshold ({threshold}): the table should \
                     overflow (by {overflow}) - otherwise this sweep isn't \
                     actually straddling the threshold"
                );
            }
        }
    }

    /// `overflow_threshold_is_unchanged_by_icons_on`'s own sweep only
    /// samples the give-back band `(170.0, 194.0)` comfortably inside each
    /// regime (170.0 itself, plus 180.0 and 240.0) - never within a point or
    /// two of its *upper* edge, `name_min_w_on + ext_w + size_w +
    /// min_date_w` = 194.0 with this test's fixed constants, the exact
    /// `available_for_columns` where `shrink_date_width`'s icons-on budget
    /// stops shrinking and clamps at `min_date_w`, which is also exactly
    /// where `Column::remainder()`'s own arithmetic stops sitting at the
    /// full icons-on floor (`name_min_w_on`) and starts giving the icon
    /// slot's width back to Name. This test checks that exact edge: at and
    /// above 194.0 the simulated Name floor is still the full `name_min_w_on`
    /// (no give-back yet, Date-on still has - or has just run out of - room
    /// to shrink on its own); one unit below, Date-on is already pinned at
    /// `min_date_w` *and* the simulated Name floor has already dropped below
    /// `name_min_w_on`, by exactly the same one unit, so the two always move
    /// in lockstep right at the edge rather than one leading the other.
    #[test]
    fn name_on_floor_gives_back_the_icon_slot_exactly_at_the_date_on_floor_boundary() {
        const EXT_W: f32 = 30.0;
        const SIZE_W: f32 = 80.0;
        const FULL_DATE_W: f32 = 120.0;
        const MIN_DATE_W: f32 = 20.0;
        const ICON_SLOT_W: f32 = 24.0;
        let name_min_w_on = NAME_MIN_WIDTH + ICON_SLOT_W;
        // Where `shrink_date_width`'s icons-on budget (`available_for_columns
        // - name_min_w_on - ext_w - size_w`) exactly equals `min_date_w`.
        let boundary = name_min_w_on + EXT_W + SIZE_W + MIN_DATE_W;
        assert_eq!(
            boundary, 194.0,
            "sanity check on this test's own arithmetic"
        );

        let name_on_at = |available_for_columns: f32| {
            let date_on = shrink_date_width(
                available_for_columns,
                name_min_w_on,
                EXT_W,
                SIZE_W,
                FULL_DATE_W,
                MIN_DATE_W,
            );
            let name_on = (available_for_columns - EXT_W - SIZE_W - date_on).max(NAME_MIN_WIDTH);
            (date_on, name_on)
        };

        // Just above the boundary: Date-on still has a sliver of room to
        // shrink on its own (budget > min_date_w), so the remainder already
        // sits at the full icons-on floor with no give-back needed.
        let (date_above, name_above) = name_on_at(boundary + 1.0);
        assert!(
            date_above > MIN_DATE_W,
            "just above the boundary Date-on should still be above its own \
             floor, got {date_above}"
        );
        assert_eq!(
            name_above, name_min_w_on,
            "just above the boundary the simulated Name floor should still \
             be the full icons-on floor, got {name_above}"
        );

        // Exactly at the boundary: Date-on's budget equals `min_date_w`
        // exactly, so it is already (boundary-inclusive) at its floor - but
        // the remainder still comes out to the full icons-on floor, since no
        // width has had to be given back yet.
        let (date_at, name_at) = name_on_at(boundary);
        assert_eq!(
            date_at, MIN_DATE_W,
            "at the boundary Date-on's budget should equal min_date_w \
             exactly, got {date_at}"
        );
        assert_eq!(
            name_at, name_min_w_on,
            "at the boundary the simulated Name floor should still be the \
             full icons-on floor (no give-back yet), got {name_at}"
        );

        // One unit below the boundary: Date-on is pinned at its floor, and
        // the remainder has started giving the icon slot's width back to
        // Name - by exactly the same one unit the panel narrowed by, not
        // zero (no give-back) and not the full slot width all at once.
        let (date_below, name_below) = name_on_at(boundary - 1.0);
        assert_eq!(
            date_below, MIN_DATE_W,
            "one unit below the boundary Date-on should already be pinned \
             at its floor, got {date_below}"
        );
        assert_eq!(
            name_below,
            name_min_w_on - 1.0,
            "one unit below the boundary the simulated Name floor should \
             have given back exactly one unit of the icon slot, got \
             {name_below}"
        );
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

    /// F8.3's worked example: `Prefix: co`.
    #[test]
    fn quick_search_line_text_examples() {
        assert_eq!(
            quick_search_line_text("co", MatchMode::Prefix),
            "Prefix: co"
        );
        assert_eq!(
            quick_search_line_text("cla", MatchMode::Substring),
            "Substring: cla"
        );
        assert_eq!(
            quick_search_line_text(r"\.md$", MatchMode::Regex),
            r"Regex: \.md$"
        );
        assert_eq!(quick_search_line_text("", MatchMode::Prefix), "Prefix: ");
    }

    /// F8.6: no suffix for `Empty`/`Found`, the two exact wordings for
    /// `NoMatch`/`InvalidPattern`.
    #[test]
    fn quick_search_suffix_examples() {
        assert_eq!(quick_search_suffix(SearchStatus::Empty), None);
        assert_eq!(quick_search_suffix(SearchStatus::Found), None);
        assert_eq!(
            quick_search_suffix(SearchStatus::NoMatch),
            Some(" (no match)")
        );
        assert_eq!(
            quick_search_suffix(SearchStatus::InvalidPattern),
            Some(" (invalid pattern)")
        );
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
        assert_eq!(row_size_text(&parent(), None), "<DIR>");
        assert_eq!(row_size_text(&dir("zeta"), None), "<DIR>");
        assert_eq!(row_size_text(&file("a.txt", 1234, None), None), "1,234");
        assert_eq!(row_size_text(&file("b.txt", 0, None), None), "0");
    }

    #[test]
    fn row_size_text_shows_dir_size_cache_state() {
        assert_eq!(
            row_size_text(&dir("zeta"), Some(DirSize::Calculating)),
            "Calculating..."
        );
        assert_eq!(
            row_size_text(&dir("zeta"), Some(DirSize::Done(12345))),
            "12,345"
        );
        // A `Parent` row (`..`) always shows `<DIR>`, even if a caller
        // somehow passed a cache lookup for it (F52.1's own "`..` can never
        // be marked, so no calculation is ever started for it" rule means
        // this never actually happens in practice).
        assert_eq!(row_size_text(&parent(), Some(DirSize::Done(1))), "<DIR>");
    }

    /// F52.2 (T280): while a `Dir`'s background size calculation is still
    /// running, the real `show` pipeline paints `Calculating...` in the Size
    /// column, in `palette.muted_text` - rendered directly through `show`
    /// (via `show_until_scroll_settles`), never through `AppState::
    /// poll_dir_sizes`, so nothing can ever drain the cache out from under
    /// this test no matter how fast the real background walk finishes (it
    /// does not matter here, since this test never polls it either way).
    #[test]
    fn calculating_dir_size_row_paints_muted_calculating_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.start_dir_size("sub", false);
        assert_eq!(panel.dir_size("sub"), Some(DirSize::Calculating), "sanity");

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        assert_eq!(
            text_color(&shapes, "Calculating..."),
            Some(palette.muted_text),
            "F52.2: Calculating... must paint in palette.muted_text"
        );
    }

    /// F52.2 (T280): once a `Dir`'s calculation is `Done`, the real `show`
    /// pipeline paints the formatted byte total in the Size column instead
    /// of `<DIR>` - this time genuinely waiting for the real background walk
    /// to finish (deterministic: a `Done` state, unlike an in-progress one,
    /// has nothing left to race).
    #[test]
    fn done_dir_size_row_paints_the_formatted_total() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        std::fs::write(dir.path().join("sub").join("a.txt"), b"12345").expect("write a.txt");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.start_dir_size("sub", false);

        let timeout = std::time::Duration::from_secs(5);
        let start = std::time::Instant::now();
        while panel.is_calculating_dir_sizes() {
            assert!(start.elapsed() < timeout, "the calculation never finished");
            panel.poll_dir_sizes();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(panel.dir_size("sub"), Some(DirSize::Done(5)), "sanity");

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        assert!(
            text_color(&shapes, "5").is_some(),
            "expected the formatted byte total (5) to be painted"
        );
        assert!(
            text_color(&shapes, "Calculating...").is_none(),
            "Calculating... must not still be painted once done"
        );
    }

    /// F52.2 ("regardless of the entry's current mark state"): once a
    /// `Dir`'s calculation is `Done`, unmarking it again must not make the
    /// real `show` pipeline revert its Size column back to `<DIR>` - the
    /// formatted total keeps painting either way. Complements `tests/
    /// app.rs`'s `unmarking_a_dir_after_its_calculation_finished_still_
    /// shows_the_size`, which drives the same scenario through real
    /// `AppState::dispatch`/`row_size_text` but never through actual egui
    /// paint output; this one renders through `show` directly instead, the
    /// same as `done_dir_size_row_paints_the_formatted_total` above.
    #[test]
    fn done_dir_size_row_keeps_painting_the_total_after_unmarking() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(dir.path().join("sub")).expect("create_dir_all");
        std::fs::write(dir.path().join("sub").join("a.txt"), b"12345").expect("write a.txt");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let idx = panel
            .entries
            .iter()
            .position(|e| e.name == "sub")
            .expect("sub is listed");
        panel.toggle_mark_at(idx);
        panel.start_dir_size("sub", false);

        let timeout = std::time::Duration::from_secs(5);
        let start = std::time::Instant::now();
        while panel.is_calculating_dir_sizes() {
            assert!(start.elapsed() < timeout, "the calculation never finished");
            panel.poll_dir_sizes();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(panel.dir_size("sub"), Some(DirSize::Done(5)), "sanity");

        panel.toggle_mark_at(idx); // unmark
        assert!(!panel.is_marked(idx), "sanity: unmarked again");

        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        // `..` always shows `<DIR>` regardless (F1.5), so this only checks
        // that the real total is still painted and `Calculating...` is
        // gone, the same two checks `done_dir_size_row_paints_the_formatted_
        // total` above makes - not a blanket "no <DIR> anywhere" assertion,
        // which `..`'s own row would always fail on its own.
        assert!(
            text_color(&shapes, "5").is_some(),
            "F52.2: the formatted byte total (5) must still be painted \
             after unmarking"
        );
        assert!(
            text_color(&shapes, "Calculating...").is_none(),
            "Calculating... must never reappear just because it was unmarked"
        );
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
            click_outcome(3, false, true, false, false),
            Some(PanelClick::Cursor(3))
        );
    }

    #[test]
    fn click_outcome_ctrl_click_toggles_mark() {
        assert_eq!(
            click_outcome(3, false, true, true, false),
            Some(PanelClick::CtrlMark(3))
        );
    }

    #[test]
    fn click_outcome_double_click_opens_regardless_of_ctrl() {
        assert_eq!(
            click_outcome(3, true, true, false, false),
            Some(PanelClick::Open(3))
        );
        assert_eq!(
            click_outcome(3, true, true, true, false),
            Some(PanelClick::Open(3))
        );
    }

    #[test]
    fn click_outcome_no_interaction_is_none() {
        assert_eq!(click_outcome(3, false, false, false, false), None);
        assert_eq!(click_outcome(3, false, false, true, false), None);
    }

    // ---- click_outcome: Shift (F48) ---------------------------------------

    #[test]
    fn click_outcome_shift_click_marks_range() {
        assert_eq!(
            click_outcome(3, false, true, false, true),
            Some(PanelClick::ShiftMark(3))
        );
    }

    #[test]
    fn click_outcome_ctrl_shift_click_toggles_mark() {
        // F48.4: Ctrl wins over Shift.
        assert_eq!(
            click_outcome(3, false, true, true, true),
            Some(PanelClick::CtrlMark(3))
        );
    }

    #[test]
    fn click_outcome_shift_double_click_opens() {
        // F48.4: the first click of a Shift+double-click marks the range
        // (not tested here, that is `shift_click_row`'s own job); the
        // double-click itself still opens like Enter, regardless of Shift.
        assert_eq!(
            click_outcome(3, true, true, false, true),
            Some(PanelClick::Open(3))
        );
    }

    // ---- drag_start_row (F39.6/Q199) --------------------------------------

    #[test]
    fn drag_start_row_fires_once_distance_passes_the_threshold() {
        // Finding 64/T188: strictly *more* than `DRAG_START_DISTANCE`, not
        // "at least" - see the `exactly_6_points_does_not_fire` test below
        // for the boundary itself.
        assert!(drag_start_row(true, false, true, Some(6.001)));
        assert!(drag_start_row(true, false, true, Some(8.0)));
    }

    #[test]
    fn drag_start_row_does_not_fire_below_the_threshold() {
        assert!(!drag_start_row(true, false, true, Some(3.0)));
        assert!(!drag_start_row(true, false, true, Some(5.999)));
    }

    #[test]
    fn drag_start_row_does_not_fire_at_exactly_6_points() {
        // Finding 64/T188: at exactly `DRAG_START_DISTANCE`, egui's own
        // click/drag boundary (`> max_click_dist`) still calls this a
        // click, not a drag - firing here too let a quick cancelled drag
        // also toggle a Ctrl+click mark, which F39.7 says marks must never
        // do.
        assert!(!drag_start_row(true, false, true, Some(6.0)));
    }

    #[test]
    fn drag_start_row_does_not_fire_with_no_known_distance() {
        // `None` means either the button isn't down or the pointer position
        // is unknown this frame - either way there is nothing to measure a
        // distance from, so this must not fire regardless of the other
        // flags.
        assert!(!drag_start_row(true, false, true, None));
    }

    #[test]
    fn drag_start_row_never_fires_on_an_undraggable_row() {
        // F39.6: `[..]` and a share list's rows (folded into `draggable`
        // before this is called) never start a drag, however far the
        // pointer moves.
        assert!(!drag_start_row(false, false, true, Some(100.0)));
    }

    #[test]
    fn drag_start_row_does_not_refire_once_already_fired_for_this_press() {
        assert!(!drag_start_row(true, true, true, Some(100.0)));
    }

    #[test]
    fn drag_start_row_requires_the_pointer_down_on_this_row() {
        // Covers both the old "primary button down" and "press landed on
        // this row" checks at once: a code-review MAJOR found that a
        // geometric `rect.contains(press_origin)` check for the latter
        // missed egui's own layering (a popup painted over the row would
        // still geometrically "contain" the press, even though egui itself
        // attributed the press to the popup, not this row) -
        // `Response::is_pointer_button_down_on()` is `false` in both cases,
        // so this one flag replaces both.
        assert!(!drag_start_row(true, false, false, Some(100.0)));
    }

    // ---- panel_is_share_list ------------------------------------------------

    #[test]
    fn panel_is_share_list_true_only_at_the_share_lists_own_floor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(r"\\srv");
        panel.floor = Some(PathBuf::from(r"\\srv"));
        assert!(panel_is_share_list(&panel));
    }

    #[test]
    fn panel_is_share_list_false_for_a_plain_local_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        assert!(!panel_is_share_list(&panel));
    }

    #[test]
    fn panel_is_share_list_false_for_a_share_root_inside_a_share() {
        // `floor` names the share root, but `path` is the share itself (not
        // a server name) - `server_of_path` must reject this, same as
        // `AppState::share_list_server` does.
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(r"\\srv\share");
        panel.floor = Some(PathBuf::from(r"\\srv\share"));
        assert!(!panel_is_share_list(&panel));
    }

    // ---- show: "at most once per press" drag-start guard (5.19 "Drag out") -

    /// 5.19 "Drag out": "a drag starts at most once per press" - holding the
    /// button down well past `DRAG_START_DISTANCE`, across many frames, must
    /// report `PanelOutput::drag_start` as `Some` only in the one frame that
    /// first crosses the threshold, never again for that same press - then,
    /// once released and pressed again (even on a different row), a new
    /// drag starts right back up for the new press. A code review found
    /// this guard untested at the `show` level, and a mutation that removed
    /// it (always letting `drag_start_row` refire) passed every other test
    /// in this module unnoticed.
    #[test]
    fn show_fires_drag_start_at_most_once_per_press_then_again_for_a_new_press() {
        let (_dir, panel) = panel_with_files(3);
        let palette = test_palette();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let render = |ctx: &egui::Context, input: egui::RawInput| {
            show_plain(ctx, input, &panel, Side::Left, true, &palette)
        };

        let (shapes0, _) = render(&ctx, windowed_input());
        let row0_rect = text_rect(&shapes0, "f000").expect("f000's row should be painted");
        let row1_rect = text_rect(&shapes0, "f001").expect("f001's row should be painted");
        let origin = row0_rect.center();

        let _ = render(&ctx, press_event_input(origin));
        let (_, out) = render(&ctx, move_event_input(origin + egui::vec2(8.0, 0.0)));
        assert_eq!(
            out.drag_start,
            Some(1),
            "crossing the threshold should fire the drag once"
        );

        // Several more frames, button still down, no new movement at all -
        // the guard must not refire for this same press.
        for _ in 0..5 {
            let (_, out) = render(&ctx, windowed_input());
            assert_eq!(
                out.drag_start, None,
                "the same still-held press must never fire a second drag"
            );
        }

        let _ = render(&ctx, release_event_input(origin + egui::vec2(8.0, 0.0)));

        // A fresh press, on a different row, must start its own drag once
        // it crosses the threshold too.
        let new_origin = row1_rect.center();
        let _ = render(&ctx, press_event_input(new_origin));
        let (_, out) = render(&ctx, move_event_input(new_origin + egui::vec2(8.0, 0.0)));
        assert_eq!(
            out.drag_start,
            Some(2),
            "a new press, after the old one released, must fire its own drag"
        );
    }

    /// A code review found the "at most once per press" guard could be a
    /// bare bool, only cleared once nothing at all is pressed - which stays
    /// `true` across a same-frame release-then-press and silently swallows
    /// the new press's own, later drag. Keying the guard on the press's own
    /// origin (`drag_start_row`'s `already_fired`, set in `show` from
    /// `fired_for_press`) fixes this structurally, since a new press almost
    /// always has a different origin. This exercises that exact sequence: a
    /// release and a new press, at a different point, arrive as the *same*
    /// frame's events (egui processes events in order, so by the time `show`
    /// reads the pointer state this frame, the button is down again, at the
    /// new origin) - and the new press's own drag must still fire once it
    /// crosses the threshold, same as an ordinary, not-same-frame press.
    ///
    /// This is `panel_view::show`'s own per-press guard only - it calls the
    /// `show_plain` test helper directly, never `CommanderApp::
    /// raw_input_hook`, so it says nothing about that hook's *own*
    /// same-frame release-then-press scenario (the synthetic drag-out
    /// release it inserts at the front of a frame's events, 5.19 "Drag
    /// out"); `ui/mod.rs::drag_out_tests::
    /// a_same_frame_move_and_new_press_after_a_drag_still_registers_as_down`
    /// covers that one, through the real hook.
    #[test]
    fn show_a_same_frame_release_then_press_does_not_block_the_new_presss_drag() {
        let (_dir, panel) = panel_with_files(3);
        let palette = test_palette();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let render = |ctx: &egui::Context, input: egui::RawInput| {
            show_plain(ctx, input, &panel, Side::Left, true, &palette)
        };

        let (shapes0, _) = render(&ctx, windowed_input());
        let row0_rect = text_rect(&shapes0, "f000").expect("f000's row should be painted");
        let row1_rect = text_rect(&shapes0, "f001").expect("f001's row should be painted");
        let old_origin = row0_rect.center();
        let new_origin = row1_rect.center();

        let _ = render(&ctx, press_event_input(old_origin));
        let (_, out) = render(&ctx, move_event_input(old_origin + egui::vec2(8.0, 0.0)));
        assert_eq!(
            out.drag_start,
            Some(1),
            "sanity: the first press's drag should fire"
        );

        let mut same_frame = windowed_input();
        same_frame.events.push(egui::Event::PointerButton {
            pos: old_origin + egui::vec2(8.0, 0.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        same_frame.events.push(egui::Event::PointerButton {
            pos: new_origin,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, same_frame);

        let (_, out) = render(&ctx, move_event_input(new_origin + egui::vec2(8.0, 0.0)));
        assert_eq!(
            out.drag_start,
            Some(2),
            "the new press's own drag must still fire, not be swallowed by \
             the old press's guard"
        );
    }

    #[cfg(windows)]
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

    #[cfg(windows)]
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
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    &test_palette(),
                );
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
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    &test_palette(),
                );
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

    /// Regression test for the "missing center alignment on Ext/Size/Date
    /// columns and status bar" bug fix. [`centered`] now serves only the
    /// status line; table cells use [`table_cell_centered`], which is covered
    /// by the table rendering tests. This drives `centered` through a real,
    /// headless `egui::Context` and measures the *painted* text (the
    /// `Shape::Text` for "Ext" in `output.shapes`), not the label's
    /// `Response::rect`: under `Layout::centered_and_justified` that rect is
    /// the whole justified cell, so its centre is always the cell's centre
    /// whatever the text alignment. The test fails if a future egui upgrade,
    /// or a change to `centered`'s layout, stops placing the text's ink
    /// horizontally centred.
    #[test]
    fn centered_centers_its_content_horizontally_within_the_given_width() {
        let ctx = egui::Context::default();
        let width: f32 = 200.0;

        // Control: the same label, same width, but *not* routed through
        // `centered` - i.e. `Ui`'s own default (left-aligned/top-down)
        // layout, the behavior the bug report described.
        let mut area_left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(width, 40.0), |ui| {
                area_left = ui.max_rect().left();
                ui.label("Ext");
            });
        });
        output.textures_delta.clear();
        let left_aligned_center_x = painted_text_ink(&output.shapes, "Ext")
            .expect("\"Ext\" must be painted")
            .center()
            .x
            - area_left;

        // The same label and width, this time through `centered`.
        let mut area_left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(width, 40.0), |ui| {
                area_left = ui.max_rect().left();
                centered(ui, |ui| {
                    ui.label("Ext");
                });
            });
        });
        output.textures_delta.clear();
        let centered_center_x = painted_text_ink(&output.shapes, "Ext")
            .expect("\"Ext\" must be painted")
            .center()
            .x
            - area_left;

        assert!(
            (centered_center_x - width / 2.0).abs() < 5.0,
            "a short label routed through `centered` in a {width}-wide area \
             should paint its text at roughly the horizontal center ({}), not {centered_center_x}",
            width / 2.0
        );
        assert!(
            centered_center_x - left_aligned_center_x > 20.0,
            "`centered` should paint its text meaningfully to the right \
             of the same text's default left-aligned position \
             (centered: {centered_center_x}, left-aligned: {left_aligned_center_x}) \
             - otherwise this test can't actually tell `centered` apart from \
             a no-op"
        );
    }

    /// Ext/Size/Date table cells (F1.7) must stay horizontally centred within
    /// their column. The rendering test checks vertical placement only, so
    /// this checks `table_cell_centered` directly in a fixed-width area.
    #[test]
    fn table_cell_centered_centers_its_content_horizontally_within_the_given_width() {
        let ctx = egui::Context::default();
        let width: f32 = 200.0;

        let mut area_left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(width, 40.0), |ui| {
                area_left = ui.max_rect().left();
                ui.label("Ext");
            });
        });
        output.textures_delta.clear();
        let left_aligned_center_x = painted_text_ink(&output.shapes, "Ext")
            .expect("\"Ext\" must be painted")
            .center()
            .x
            - area_left;

        let mut area_left = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(width, 40.0), |ui| {
                area_left = ui.max_rect().left();
                table_cell_centered(ui, |ui| {
                    ui.label("Ext");
                });
            });
        });
        output.textures_delta.clear();
        let cell_center_x = painted_text_ink(&output.shapes, "Ext")
            .expect("\"Ext\" must be painted")
            .center()
            .x
            - area_left;

        assert!(
            (cell_center_x - width / 2.0).abs() < 5.0,
            "a short label in a table cell in a {width}-wide area should paint \
             its text at roughly the horizontal center ({}), not {cell_center_x}",
            width / 2.0
        );
        assert!(
            cell_center_x - left_aligned_center_x > 20.0,
            "`table_cell_centered` should paint its text meaningfully to the \
             right of the default left-aligned position (cell: {cell_center_x}, \
             left-aligned: {left_aligned_center_x})"
        );
    }

    /// Checks the general boundary egui's own `.truncate()` depends on: it
    /// must only ever *clip* a label that doesn't fit, not also shrink or
    /// alter one that already fits. Pre-T44, `path_header` built exactly
    /// this label (`RichText::new(..).strong()` wrapped in
    /// `egui::Label::new(..).truncate()`); T44 replaced that with
    /// pre-eliding the text itself (`elide_path_front`) and `.extend()`
    /// instead, so **this no longer exercises any of `path_header`'s own
    /// code** - it is a standalone check of the underlying egui mechanics
    /// the old approach relied on (still exercised elsewhere in this app,
    /// e.g. `ops_strip.rs`'s own `.truncate()` labels), kept here as a
    /// regression test for the layout context (`Ui::horizontal`'s
    /// `TextWrapMode::Extend` default) that made a missing `.truncate()`
    /// matter in the first place. See
    /// `path_header_shows_the_full_path_when_it_fits_and_elides_right_at_the_boundary`
    /// below for the equivalent boundary check actually driven through
    /// `path_header` itself. Inspects the label widget's own
    /// `Response::rect` directly, rather than going through the full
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
    fn egui_truncate_label_is_unaltered_when_it_fits_and_clipped_right_at_the_boundary() {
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

    /// The real boundary test the code reviewer asked for (finding
    /// 2/MINOR): driven through `path_header` itself, not a standalone
    /// `egui::Label`. `DriveSelector::Buttons` with an empty `drives` slice
    /// is used so nothing but the label claims any of the horizontal's
    /// width (`drive_buttons_row`'s `ui.horizontal_wrapped` is a no-op with
    /// no drives, and lives on its own row above anyway), so `available`
    /// inside `path_header`'s own `ui.available_width()` call lines up
    /// exactly with `measure_text`'s natural-width measurement here,
    /// letting this pin the boundary precisely rather than needing the
    /// generous slack the panel-width tests above do (those go through the
    /// combo box, which claims an a-priori-unknown share of the row).
    #[test]
    fn path_header_shows_the_full_path_when_it_fits_and_elides_right_at_the_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let path_text = r"C:\src";
        panel.path = PathBuf::from(path_text);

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

        // Ample room (well over the natural width): the path is shown in
        // full, with no ellipsis added.
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(natural_width + 200.0, 100.0), |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &[],
                    &test_palette(),
                );
            });
        });
        output.textures_delta.clear();
        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == path_text),
            "expected the full, unelided path among the painted texts, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains(crate::format::ELLIPSIS)),
            "a path with ample room should not have been elided: {texts:?}"
        );

        // Just a few pixels too narrow: the label becomes `…`-prefixed, and
        // its own painted rect must not exceed what's actually available.
        let boundary_width = natural_width - 5.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(boundary_width, 100.0), |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &[],
                    &test_palette(),
                );
            });
        });
        output.textures_delta.clear();
        let texts = collect_texts(&output.shapes);
        let elided = texts
            .iter()
            .find(|t| t.starts_with(crate::format::ELLIPSIS))
            .unwrap_or_else(|| panic!("expected an elided header among {texts:?}"));
        let elided_rect =
            text_rect(&output.shapes, elided).expect("the elided header should have been painted");
        assert!(
            elided_rect.width() <= boundary_width + 1.0,
            "an elided header {elided_rect:?} is wider than the {boundary_width} \
             actually available"
        );
    }

    /// Renders `path_header` for `panel` (`DriveSelector::Buttons` with no
    /// drives, as the boundary test above uses, so nothing but the label
    /// claims any width) in a fixed-size `Ui`, with `input` on top of
    /// `windowed_input`'s 1200x800 `screen_rect`.
    fn render_path_header(
        ctx: &egui::Context,
        panel: &PanelState,
        mut input: egui::RawInput,
    ) -> egui::FullOutput {
        input.screen_rect = windowed_input().screen_rect;
        let mut output = ctx.run_ui(input, |ui| {
            ui.allocate_ui(egui::vec2(150.0, 100.0), |ui| {
                let _ = path_header(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &[],
                    &test_palette(),
                );
            });
        });
        output.textures_delta.clear();
        output
    }

    /// T44/F1.9 (UX review finding 1, both the code reviewer's and the
    /// ux-reviewer's MAJOR/blocking finding): before T44, `path_header`'s
    /// `.truncate()`d label got egui's own `show_tooltip_when_elided` hover
    /// tooltip for free whenever it was actually cut off. T44 switched to
    /// pre-eliding the text and painting it with `.extend()` (so egui's own
    /// truncation never fires, and so never thinks anything was elided),
    /// silently losing that tooltip - confirmed by the ux-reviewer on the
    /// real running app: hovering a long header showed nothing, with no
    /// other way left in the app to see a folder's full path short of
    /// maximizing the window. `path_header` now calls `.on_hover_text(full_path)`
    /// itself whenever `elide_path_front` actually dropped something.
    ///
    /// This drives a *real* hover, not `Memory::set_everything_is_visible`
    /// (tried first - it also forces any closed popup, such as the drive
    /// combo's own, into looking "open" in `Memory::is_popup_open`, and
    /// `Tooltip::should_show_tooltip` suppresses every tooltip in a layer
    /// that has an open popup, so it silently hid this very tooltip): pass
    /// 1 moves the pointer onto the header (establishing both the hover and
    /// egui's own "last pointer movement" timestamp), and the next passes
    /// advance `RawInput::time` well past `Style::interaction.tooltip_delay`
    /// (default 0.5s) with no new pointer event, which - like
    /// `PointerButton`'s down state - carries the previous pass's pointer
    /// position forward (`PointerState::begin_pass` only overwrites
    /// `latest_pos` on an actual `Event::PointerMoved`), satisfying
    /// `should_show_tooltip`'s delay and stillness checks for real. Two
    /// such passes are needed, not one: on the first pass where
    /// `should_show_tooltip` turns true, egui opens the tooltip's `Area`
    /// for the very first time this session and reserves it a position/
    /// size without yet painting its content (the same "one pass to
    /// settle" egui gives any newly-opened popup/area); only the following
    /// pass, with the `Area` now known, actually paints the tooltip's text.
    /// Reuses one `ctx` across passes, the same multi-pass pattern
    /// `ui/mod.rs::front_elision_tests::command_line_prompt_elides_and_
    /// follows_the_active_panel_after_tab` already uses for a Tab key
    /// press.
    #[test]
    fn path_header_shows_a_full_path_tooltip_only_when_hovered_and_front_elided() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let full_path = r"C:\nested-dir-00\nested-dir-01\nested-dir-02\nested-dir-03\src";
        panel.path = PathBuf::from(full_path);

        let ctx = egui::Context::default();

        // Pass 0 (no pointer): find the elided header's own painted rect.
        let output0 = render_path_header(&ctx, &panel, Default::default());
        let texts0 = collect_texts(&output0.shapes);
        let elided = texts0
            .iter()
            .find(|t| t.starts_with(crate::format::ELLIPSIS))
            .unwrap_or_else(|| panic!("no elided header among {texts0:?}"));
        let rect = text_rect(&output0.shapes, elided).expect("elided header painted");
        assert!(
            !texts0.iter().any(|t| *t == full_path),
            "the full path must not be painted before any hover, got {texts0:?}"
        );

        // Pass 1: move the pointer onto the header.
        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render_path_header(&ctx, &panel, hover_input);

        // Passes 2 and 3: let enough time pass (no new `PointerMoved`, so
        // the pointer stays right where pass 1 left it) - pass 2 opens the
        // tooltip's `Area`, pass 3 is the one whose output actually paints
        // its text (see the doc comment above).
        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render_path_header(&ctx, &panel, later_input());
        let output3 = render_path_header(&ctx, &panel, later_input());
        let texts3 = collect_texts(&output3.shapes);
        assert!(
            texts3.iter().any(|t| *t == full_path),
            "expected a hover tooltip showing the full, un-elided path \
             among the painted texts once the pointer rests on the \
             elided header, got {texts3:?}"
        );
    }

    /// Same hover/time sequence as above, but with a path that already
    /// fits: `path_header` never calls `.on_hover_text` at all when nothing
    /// was elided, so hovering it must not add a redundant tooltip - the
    /// full path should be painted exactly once (the label itself).
    #[test]
    fn path_header_has_no_tooltip_when_hovered_and_the_path_already_fits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let short_path = r"C:\src";
        panel.path = PathBuf::from(short_path);

        let ctx = egui::Context::default();

        let output0 = render_path_header(&ctx, &panel, Default::default());
        let rect = text_rect(&output0.shapes, short_path).expect("header painted in full");

        let mut hover_input = egui::RawInput {
            time: Some(0.0),
            ..Default::default()
        };
        hover_input
            .events
            .push(egui::Event::PointerMoved(rect.center()));
        let _ = render_path_header(&ctx, &panel, hover_input);

        // Passes 2 and 3: same "let the tooltip delay elapse, then settle"
        // sequence as the positive test above, so a redundant tooltip would
        // have had every chance to paint its text by the time we assert.
        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render_path_header(&ctx, &panel, later_input());
        let output3 = render_path_header(&ctx, &panel, later_input());
        let texts3 = collect_texts(&output3.shapes);
        let occurrences = texts3.iter().filter(|t| *t == short_path).count();
        assert_eq!(
            occurrences, 1,
            "a short, unelided path must be painted exactly once with no \
             redundant tooltip even once hovered, got {texts3:?}"
        );
    }

    /// Regression test for the "status bar not pinned to bottom" bug fix:
    /// drives the real `show` through a real, headless `egui::Context` with
    /// a fixed, generous height and truly zero entries (`panel.entries`
    /// cleared, rather than just the "only `..`" near-empty case - the
    /// StripBuilder fix must hold even for a genuinely empty directory
    /// listing, e.g. an empty removable drive), and checks that the `Ui`
    /// `show` was given still ends up consumed to (approximately) its full
    /// given height. Before the fix, the table and status line simply
    /// stacked top-down, so with next to no rows the whole panel's content
    /// (and so `ui.min_rect()`) would fall far short of the given height,
    /// leaving the status line stranded right under the (nearly empty)
    /// table instead of flush with the panel's bottom edge; this is what
    /// the `StripBuilder::new(ui).size(Size::remainder())
    /// .size(Size::exact(status_h))` strip in `show` fixes, since a strip
    /// always claims its full given height regardless of how much its cells
    /// actually use.
    #[test]
    fn show_fills_its_given_height_with_zero_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.entries.clear();
        assert!(panel.entries.is_empty(), "sanity: truly zero entries");

        let ctx = egui::Context::default();
        let given_height: f32 = 500.0;
        let mut consumed_height: f32 = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, given_height), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &test_palette(),
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
                consumed_height = ui.min_rect().height();
            });
        });
        output.textures_delta.clear();

        assert!(
            (consumed_height - given_height).abs() < 1.0,
            "a panel with zero entries should still fill the entire height \
             it was given (so its status line stays pinned to the bottom, \
             not stranded right under an empty table): consumed \
             {consumed_height} of {given_height}"
        );
    }

    /// Most padding the status band may add on each side of its one line of
    /// text (F1.14). The band's own reserved height is the text height plus
    /// `2 * item_spacing.y` (3px per side today), so this allowance sits just
    /// above that and well below a second line of text.
    const STATUS_BAND_MAX_PADDING_PER_SIDE: f32 = 4.0;

    /// Regression test for the status band looking about twice its text's
    /// height: drives the real `show` (with a few files, so the table and the
    /// status line both paint), then measures the painted geometry. The
    /// status band is the strip cell below the table; the `StripBuilder` puts
    /// `item_spacing.y` between the table and that cell, so the cell spans
    /// from the table background's bottom plus that gap down to the panel's
    /// bottom edge. Asserts that (a) that cell is no taller than the body
    /// text line plus `STATUS_BAND_MAX_PADDING_PER_SIDE` on each side, and (b)
    /// the status text has the same spare space above it as below it (within
    /// 1px), i.e. it is vertically centred rather than pinned to the top, and
    /// (c) the status text's painted glyph ink is horizontally centred on the
    /// list's rect (the status cell spans the same width as the list above
    /// it), within 1px.
    #[test]
    fn status_band_is_one_text_line_tall_with_even_padding() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let status = format_status(&panel.summary());
        let palette = test_palette();

        let ctx = egui::Context::default();
        let mut text_height = 0.0;
        let mut strip_gap = 0.0;
        let mut given_bottom = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            text_height = ui.text_style_height(&TextStyle::Body);
            strip_gap = ui.spacing().item_spacing.y;
            let resp = ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
            given_bottom = resp.response.rect.bottom();
        });
        output.textures_delta.clear();

        let mut table_rect: Option<egui::Rect> = None;
        let mut status_text = None;
        for clipped in &output.shapes {
            match &clipped.shape {
                egui::Shape::Rect(r) if r.fill == palette.list_background => {
                    table_rect = Some(r.rect);
                }
                egui::Shape::Text(t) if t.galley.job.text == status => {
                    status_text = Some((
                        t.pos.y,
                        t.pos.y + t.galley.size().y,
                        t.visual_bounding_rect(),
                    ));
                }
                _ => {}
            }
        }
        let table_rect = table_rect.expect("the table background must be painted");
        let table_bottom = table_rect.bottom();
        let (text_top, text_bottom, status_ink) =
            status_text.expect("the status text must be painted");

        // The status cell sits under the list and spans its width, so the
        // painted status text (its glyph ink, not the galley's layout box)
        // must be centred on the list rect's horizontal centre (within 1px).
        let status_center_x = status_ink.center().x;
        assert!(
            (status_center_x - table_rect.center().x).abs() <= 1.0,
            "the status text should be horizontally centred under the list \
             (list centre x {}), but its painted centre is at {status_center_x}",
            table_rect.center().x
        );

        let band_top = table_bottom + strip_gap;
        let band_height = given_bottom - band_top;
        let max_height = text_height + 2.0 * STATUS_BAND_MAX_PADDING_PER_SIDE;
        assert!(
            band_height <= max_height,
            "the status band should be one text line tall plus at most \
             {STATUS_BAND_MAX_PADDING_PER_SIDE}px per side (<= {max_height}px), \
             got {band_height}px (text line {text_height}px)"
        );

        let space_above = text_top - band_top;
        let space_below = given_bottom - text_bottom;
        assert!(
            (space_above - space_below).abs() <= 1.0,
            "the status text should be vertically centred in its band, but \
             has {space_above}px above and {space_below}px below"
        );
    }

    /// Every painted rect (each `Shape::Rect`'s own rect, each
    /// `Shape::Text`'s painted rect), in paint order - the same comparison
    /// `ui/mod.rs`'s own `spacing_invariant_tests::painted_rects` (T51,
    /// F19.7) runs across a whole frame, scoped here to a single
    /// `path_header`/`path_header_shown` call.
    fn header_painted_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(r) => out.push(r.rect),
                egui::Shape::Text(t) => {
                    out.push(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// F19.7 (T70, F23.5/F23.6/F23.9's own "the T51 layout helper's rects
    /// ... are identical to before" test bullet): a local, non-share panel's
    /// header must paint exactly the same rects whether `show` computes
    /// `shown_path`/`in_share` itself through [`path_header_shown`], or a
    /// caller already worked out the equivalent values by hand (the pre-T70
    /// [`path_header`] test wrapper, which every pre-T70 test still calls -
    /// see its own doc comment). `panel.floor` is `None` either way (a plain
    /// local tempdir), so `in_share` is `false` on both sides - this is
    /// exactly the "T70's changes are not in play" case for a local panel.
    #[test]
    fn path_header_rects_for_a_local_panel_are_unchanged_by_t70() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let palette = test_palette();

        fn render(
            panel: &PanelState,
            palette: &Palette,
            via_shown: bool,
        ) -> (Vec<egui::Rect>, egui::Rect) {
            let ctx = egui::Context::default();
            let mut header: Option<HeaderOutput> = None;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 60.0), |ui| {
                    header = Some(if via_shown {
                        let shown_path = panel.path.display().to_string();
                        path_header_shown(
                            ui,
                            panel,
                            Side::Left,
                            true,
                            DriveSelector::Combo,
                            &[],
                            palette,
                            &shown_path,
                            None,
                            None,
                        )
                    } else {
                        path_header(
                            ui,
                            panel,
                            Side::Left,
                            true,
                            DriveSelector::Combo,
                            &[],
                            palette,
                        )
                    });
                });
            });
            output.textures_delta.clear();
            let header = header.expect("the closure above always builds it");
            (header_painted_rects(&output.shapes), header.selector_rect)
        }

        let (rects_before, selector_before) = render(&panel, &palette, false);
        let (rects_after, selector_after) = render(&panel, &palette, true);

        assert_eq!(
            selector_before, selector_after,
            "the drive selector's own rect should be identical"
        );
        assert_eq!(
            rects_before, rects_after,
            "a local panel's header rects must be identical whether painted \
             through the pre-T70 `path_header` wrapper or through \
             `path_header_shown` directly"
        );
    }

    /// F19.7/F23.3 (T70, the same DESIGN.md test bullet as the test above):
    /// "With a pending status, the status line's rect is unchanged." The
    /// status band itself - the same band `status_band_is_one_text_line_
    /// tall_with_even_padding` above measures (the table's own bottom edge
    /// plus the strip gap, down to the panel's own bottom edge) - is
    /// computed independently of whatever text is painted inside it, so it
    /// must come out identical whether `PanelChrome::pending` carries
    /// F23.3's connecting status or is `None` (F1.14's usual status text).
    #[test]
    fn status_band_rect_is_unchanged_by_a_pending_status() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let palette = test_palette();

        fn render(
            panel: &PanelState,
            palette: &Palette,
            pending: Option<&str>,
        ) -> (egui::Rect, f32) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();

            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom)
        }

        let (table_before, bottom_before) = render(&panel, &palette, None);
        let (table_after, bottom_after) =
            render(&panel, &palette, Some(r"Connecting to \\srv\share..."));

        assert_eq!(
            table_before, table_after,
            "the table area above the status band should not move when a \
             pending status is shown"
        );
        assert_eq!(
            bottom_before, bottom_after,
            "the status band's bottom edge (the panel's own bottom edge) \
             should not move when a pending status is shown"
        );
    }

    /// F19.7 (F23.14, T81, the same invariant the test above checks for
    /// F23.3's pending status): a share list panel (`floor` equal to `path`,
    /// no `[..]` row, every entry a `Dir`, F23.14) must not move the table
    /// area or the status band either, compared with an ordinary local panel
    /// that happens to have the same number of rows - only `path`/`floor`/
    /// `entries`/`shown_path` differ between the two renders below, nothing
    /// about the table/status layout itself.
    #[test]
    fn share_list_does_not_move_the_table_or_the_status_band() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(tempdir.path().join(name), b"x").expect("write");
        }
        // Three rows: `..`, `a.txt`, `b.txt` - the same row count as the
        // three-share list below (which has no `[..]` row of its own).
        let local_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let mut share_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        share_panel.path = PathBuf::from(r"\\srv");
        share_panel.floor = Some(PathBuf::from(r"\\srv"));
        share_panel.entries = vec![dir("Music"), dir("private"), dir("share")];
        let palette = test_palette();

        fn render(panel: &PanelState, palette: &Palette, shown_path: &str) -> (egui::Rect, f32) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path,
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();

            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom)
        }

        let local_shown = local_panel.path.display().to_string();
        let (table_local, bottom_local) = render(&local_panel, &palette, &local_shown);
        let (table_share, bottom_share) = render(&share_panel, &palette, r"\\srv");

        assert_eq!(
            table_local, table_share,
            "the table area must sit in exactly the same place for a share \
             list as for a local folder with the same row count"
        );
        assert_eq!(
            bottom_local, bottom_share,
            "the panel's own bottom edge (the status band's bottom edge) \
             must not move either"
        );
    }

    /// F19.7 (T71, the same invariant the two tests above check for F23.3's
    /// pending status): opening the path edit field in place of the plain
    /// label must not move the table area or the status band either -
    /// `PanelChrome::path_edit` only ever replaces the label's own widget
    /// within the header row (same remaining width, F19.7's "the path field
    /// takes exactly the label's rect"), so everything below it (table,
    /// status line) stays exactly where it was.
    #[test]
    fn path_edit_open_does_not_move_the_table_or_the_status_band() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let palette = test_palette();

        fn render(panel: &PanelState, palette: &Palette, editing: bool) -> (egui::Rect, f32) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut text = panel.path.display().to_string();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: editing.then_some(PathEditChrome {
                                text: &mut text,
                                focus_pending: false,
                            }),
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();

            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom)
        }

        let (table_before, bottom_before) = render(&panel, &palette, false);
        let (table_after, bottom_after) = render(&panel, &palette, true);

        assert_eq!(
            table_before, table_after,
            "the table area above the status band should not move when the \
             path edit field is open"
        );
        assert_eq!(
            bottom_before, bottom_after,
            "the status band's bottom edge should not move when the path \
             edit field is open"
        );
    }

    /// F23.2: a click on the plain path label (`path_edit: None`) reports
    /// `HeaderOutput::path_clicked` - `ui/mod.rs` applies it with
    /// `AppState::begin_path_edit`. The same two-pass "find the rect, then
    /// click it" technique `buttons_mode_click_on_the_other_drive_button_
    /// reports_drive_selected` below uses for a drive button.
    #[test]
    fn clicking_the_path_label_reports_path_clicked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let shown_path = panel.path.display().to_string();
        let ctx = egui::Context::default();

        // Pass 1: pure layout, to find the label's own painted rect.
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &test_palette(),
            );
        });
        let label_rect =
            text_rect(&output.shapes, &shown_path).expect("the label should be painted");
        output.textures_delta.clear();

        // Pass 2: a synthetic click squarely on the label's text.
        let mut path_clicked = false;
        let mut output = ctx.run_ui(click_input(label_rect.center()), |ui| {
            path_clicked = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &test_palette(),
            )
            .path_clicked;
        });
        output.textures_delta.clear();

        assert!(
            path_clicked,
            "clicking the label should report path_clicked"
        );
    }

    /// F23.2 (Q85): clicking the drive combo - a different, non-overlapping
    /// widget on the same header row - must not also open the path field.
    #[test]
    fn clicking_the_drive_combo_does_not_report_path_clicked() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let ctx = egui::Context::default();

        // Pass 1: pure layout, to find the drive combo's own rect (T61's
        // `selector_rect`, the drive menu's own anchor).
        let mut selector_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            selector_rect = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &test_palette(),
            )
            .selector_rect;
        });
        output.textures_delta.clear();

        // Pass 2: a synthetic click squarely on the drive combo.
        let mut path_clicked = false;
        let mut output = ctx.run_ui(click_input(selector_rect.center()), |ui| {
            path_clicked = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &test_palette(),
            )
            .path_clicked;
        });
        output.textures_delta.clear();

        assert!(
            !path_clicked,
            "clicking the drive combo must not open the path field"
        );
    }

    /// F23.2: "On the first frame, the field requests focus and selects all
    /// of its text" - driven through the real `path_header_shown`, not just
    /// `AppState`'s own `focus_pending` bookkeeping.
    #[test]
    fn opening_the_path_edit_field_focuses_it_and_selects_all_its_text() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let shown_path = panel.path.display().to_string();
        let ctx = egui::Context::default();
        let mut text = shown_path.clone();

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &test_palette(),
                &shown_path,
                Some(PathEditChrome {
                    text: &mut text,
                    focus_pending: true,
                }),
                None,
            );
        });
        output.textures_delta.clear();

        let field_id = path_edit_id(Side::Left);
        assert!(
            ctx.memory(|m| m.has_focus(field_id)),
            "the field should have keyboard focus on the first frame"
        );
        let state = egui::text_edit::TextEditState::load(&ctx, field_id)
            .expect("the field's TextEditState should have been stored");
        let range = state
            .cursor
            .char_range()
            .expect("a cursor range should be set");
        let expected = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(shown_path.chars().count()),
        );
        assert_eq!(range, expected, "the whole text should be selected");
    }

    /// T54 (5.7)/F23.2: the path edit field's own `set_text_field_selection`
    /// scope (the same scoped-colours pattern every other text field in the
    /// app uses) - the caret is painted with `palette.cursor_text`, not
    /// egui's low-contrast base `text_cursor.stroke.color`. Checks the caret
    /// (a `Shape::LineSegment`, mirroring `ui/command_line.rs`'s own
    /// equivalent test) rather than the select-all highlight itself, since
    /// that is baked straight into the galley's own text mesh rather than
    /// painted as a separate shape. Two passes, like `ui/dialogs.rs`'s own
    /// focus-on-open fields: `egui::TextEdit` paints a field's caret from
    /// whatever `has_focus` it already finds *at the start* of the pass
    /// that builds it - the first pass's own post-build `request_focus`
    /// (`focus_pending`) only takes effect for the *next* pass's paint,
    /// exactly like every other first-ever-opened text field in this app.
    #[test]
    fn path_edit_field_uses_set_text_field_selection_colours() {
        use crate::ui::palette::visuals_for;

        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let shown_path = panel.path.display().to_string();
        let palette = test_palette();
        let ctx = egui::Context::default();
        let mut text = shown_path.clone();
        let field_id = path_edit_id(Side::Left);

        let render = |ctx: &egui::Context, text: &mut String, focus_pending: bool| {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    &palette,
                    &shown_path,
                    Some(PathEditChrome {
                        text,
                        focus_pending,
                    }),
                    None,
                );
            });
            output.textures_delta.clear();
            output
        };

        // Pass 1: `focus_pending`, matching `AppState::begin_path_edit`'s
        // first frame - requests focus, visible from the *next* pass onward
        // (see this test's own doc comment).
        let _ = render(&ctx, &mut text, true);
        // Pass 2: a later frame of the same still-open edit (`focus_pending`
        // already spent, per `ui/mod.rs::frame`'s own write-back) - this is
        // the first pass that actually paints the focused field's caret.
        let output = render(&ctx, &mut text, false);

        let field_rect = ctx
            .read_response(field_id)
            .expect("the field's response should have been recorded this pass")
            .rect;

        fn line_segments(
            shapes: &[egui::epaint::ClippedShape],
        ) -> Vec<([egui::Pos2; 2], egui::Stroke)> {
            fn walk(shape: &egui::Shape, out: &mut Vec<([egui::Pos2; 2], egui::Stroke)>) {
                match shape {
                    egui::Shape::LineSegment { points, stroke } => out.push((*points, *stroke)),
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for clipped in shapes {
                walk(&clipped.shape, &mut out);
            }
            out
        }

        // The caret's own line segment is a touch taller than the field's
        // measured response rect (egui lays it out from the font's row
        // height, not the response rect itself), so only its *x* position -
        // not both endpoints' *y* - is checked against the field's rect.
        let caret = line_segments(&output.shapes)
            .into_iter()
            .find(|(points, stroke)| {
                stroke.width > 0.0
                    && points.iter().all(|p| {
                        (field_rect.left() - 1.0..=field_rect.right() + 1.0).contains(&p.x)
                    })
            })
            .unwrap_or_else(|| {
                panic!(
                    "expected a stroked line segment (the caret) inside the \
                     focused field's rect {field_rect:?}"
                )
            });
        assert_eq!(
            caret.1.color, palette.cursor_text,
            "the caret should be palette.cursor_text, got {:?}",
            caret.1
        );
        assert_ne!(
            palette.cursor_text,
            visuals_for(&LIGHT).text_cursor.stroke.color,
            "sanity: cursor_text must actually differ from the base caret \
             colour for the check above to be meaningful"
        );
    }

    /// MINOR (post-T71 review finding 4): the outline painted over the open
    /// path-edit field uses `CONTROL_RADIUS`, not the near-pill
    /// `CONTAINER_RADIUS` a field this short (~15-18px tall) would
    /// otherwise draw with its stroke colliding with the glyphs/caret, and
    /// stays inside the header row even though it is painted a few pixels
    /// *outside* the field's own rect (`expand2`, for breathing room): it
    /// must not reach past the drive combo on its left (`selector_rect`)
    /// or past the header's own right edge (the column separator -
    /// simulated here by the allocated `Ui`'s own width, since
    /// `path_header_shown` is never given more room than that in
    /// production either).
    #[test]
    fn path_edit_outline_uses_control_radius_and_stays_within_the_header() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let shown_path = panel.path.display().to_string();
        let palette = test_palette();
        let ctx = egui::Context::default();
        let mut text = shown_path.clone();
        const WIDTH: f32 = 300.0;

        let mut selector_rect = egui::Rect::NOTHING;
        let mut header_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let resp = ui.allocate_ui(egui::vec2(WIDTH, 100.0), |ui| {
                let out = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    &palette,
                    &shown_path,
                    Some(PathEditChrome {
                        text: &mut text,
                        focus_pending: false,
                    }),
                    None,
                );
                selector_rect = out.selector_rect;
            });
            header_rect = resp.response.rect;
        });
        output.textures_delta.clear();

        fn stroked_rects(
            shapes: &[egui::epaint::ClippedShape],
            color: egui::Color32,
        ) -> Vec<(egui::Rect, egui::CornerRadius)> {
            fn walk(
                shape: &egui::Shape,
                color: egui::Color32,
                out: &mut Vec<(egui::Rect, egui::CornerRadius)>,
            ) {
                match shape {
                    egui::Shape::Rect(r) if r.stroke.color == color => {
                        out.push((r.rect, r.corner_radius));
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, color, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for clipped in shapes {
                walk(&clipped.shape, color, &mut out);
            }
            out
        }

        let (outline_rect, radius) = stroked_rects(&output.shapes, palette.accent)
            .into_iter()
            .next()
            .expect("the field's accent outline should have been painted");

        assert_eq!(
            radius,
            egui::CornerRadius::same(CONTROL_RADIUS),
            "the outline must use CONTROL_RADIUS, not the near-pill CONTAINER_RADIUS"
        );
        assert!(
            outline_rect.right() <= header_rect.right() + 0.5,
            "the outline {outline_rect:?} must not reach past the header's \
             own right edge {header_rect:?} (the column separator)"
        );
        assert!(
            outline_rect.left() >= selector_rect.right() - 0.5,
            "the outline {outline_rect:?} must not overlap the drive combo \
             {selector_rect:?}"
        );
    }

    /// Tester finding 5 (coverage gap): compares the field's own painted
    /// rect with the plain label's, at the same available width, driven
    /// through the real `path_header_shown` for both (`DriveSelector::
    /// Buttons` with no drives, so nothing else claims any of this row's
    /// width - the same technique `path_header_shows_the_full_path_when_
    /// it_fits_and_elides_right_at_the_boundary` above uses). A path chosen
    /// to exactly fill the available width (so the label is never elided)
    /// pins both rects' positions and widths precisely - this is what
    /// would have caught a mutation that widened the field's own
    /// `desired_width` by 40px, which no test before this one did (every
    /// other F19.7 check in this file only compares the *table*'s rect,
    /// which the header's own internal width changes never move).
    #[test]
    fn path_edit_field_rect_matches_the_labels_rect_minus_the_outline_margin() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let path_text = r"C:\src";
        panel.path = PathBuf::from(path_text);
        let palette = test_palette();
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

        // The label, unelided (`available` equals its own natural width
        // exactly, so `elide_path_front`'s `fits` check keeps it whole).
        let mut label_output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(natural_width, 100.0), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &[],
                    &palette,
                    path_text,
                    None,
                    None,
                );
            });
        });
        label_output.textures_delta.clear();
        let label_rect =
            text_rect(&label_output.shapes, path_text).expect("the label should be painted");

        // The field, at the same available width.
        let mut text = path_text.to_string();
        let field_id = path_edit_id(Side::Left);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(natural_width, 100.0), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &[],
                    &palette,
                    path_text,
                    Some(PathEditChrome {
                        text: &mut text,
                        focus_pending: false,
                    }),
                    None,
                );
            });
        });
        output.textures_delta.clear();
        let field_rect = ctx
            .read_response(field_id)
            .expect("the field's response should have been recorded this pass")
            .rect;

        assert!(
            (field_rect.left() - label_rect.left()).abs() <= 0.5,
            "the field must start where the label did: {field_rect:?} vs {label_rect:?}"
        );
        assert!(
            (field_rect.top() - label_rect.top()).abs() <= 1.0,
            "the field must be on the same row as the label: {field_rect:?} vs {label_rect:?}"
        );
        assert!(
            (label_rect.width() - field_rect.width() - 3.0).abs() <= 0.5,
            "the field should be exactly 3px narrower than the label \
             (finding 4's outline-breathing-room adjustment), got label \
             width {} vs field width {}",
            label_rect.width(),
            field_rect.width()
        );
    }

    /// F8.3, driven through the real `show` (not just `quick_search_line_text`
    /// in isolation, unlike `quick_search_line_text_examples` above): with an
    /// open search passed in, the painted status-line area shows the
    /// `<Mode>: <query>` line instead of the panel's normal F1.14 status
    /// text. Inspects the real painted output (`egui::FullOutput::shapes`,
    /// specifically the `Shape::Text` variant's `galley.job.text`) rather
    /// than calling the private `quick_search_line` helper directly, so this
    /// actually proves `show`'s `match search { Some(..) => .., None => .. }`
    /// wiring (T27's UI glue), not just that the helper functions compute the
    /// right strings.
    #[test]
    fn show_with_open_search_renders_the_quick_search_line_instead_of_the_status_line() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let normal_status = format_status(&panel.summary());

        let search = QuickSearch {
            query: "co".to_string(),
            status: SearchStatus::Found,
        };

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: Some(&search),
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &test_palette(),
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });

        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) => Some(text_shape.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();

        assert!(
            texts.iter().any(|t| t == "Prefix: co"),
            "expected the F8.3 quick-search line 'Prefix: co' to be painted, \
             got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t == &normal_status),
            "the normal F1.14 status line must not be painted while a quick \
             search is open, got {texts:?}"
        );
    }

    /// F8.6, also through the real `show`: a `NoMatch` search status paints
    /// one combined line (`quick_search_line` builds a single `LayoutJob` so
    /// `centered()` centers the whole thing, per its own doc comment) whose
    /// second section - the ` (no match)` suffix - uses the visuals'
    /// `error_fg_color`, while the first section (the `<Mode>: <query>` part)
    /// does not.
    #[test]
    fn show_with_no_match_status_appends_the_f8_6_suffix_in_error_colour() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        let search = QuickSearch {
            query: "zz".to_string(),
            status: SearchStatus::NoMatch,
        };

        let ctx = egui::Context::default();
        // T29: the F8.6 suffix now comes from `Palette::error_text`
        // directly, not `ui.visuals().error_fg_color` - the same `Palette`
        // passed into `show` below, so this can't accidentally compare
        // against some other colour if the mapping ever changes.
        let palette = test_palette();
        let expected_error_color = palette.error_text;

        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: Some(&search),
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });

        let mut found = false;
        for clipped in &output.shapes {
            if let egui::Shape::Text(text_shape) = &clipped.shape {
                if text_shape.galley.job.text == "Prefix: zz (no match)" {
                    found = true;
                    let sections = &text_shape.galley.job.sections;
                    assert_eq!(
                        sections.len(),
                        2,
                        "expected two sections: the query text and the F8.6 suffix"
                    );
                    assert_ne!(
                        sections[0].format.color, expected_error_color,
                        "the 'Prefix: zz' part must not use the error colour"
                    );
                    assert_eq!(
                        sections[1].format.color, expected_error_color,
                        "the F8.6 ' (no match)' suffix must use the error colour"
                    );
                }
            }
        }
        output.textures_delta.clear();

        assert!(
            found,
            "expected the combined F8.3/F8.6 line 'Prefix: zz (no match)' to be painted"
        );
    }

    /// The same "always fills its given height" guarantee, this time at the
    /// scroll-needed/not-needed boundary itself: exactly as many entries as
    /// fit on one page (no scrollbar, `needs_vscroll` false) versus one more
    /// than that (a scrollbar just barely becomes needed, `needs_vscroll`
    /// true) - the two cases `needs_vscroll_exact_boundary_fits_without_
    /// scrollbar` already covers numerically, but this drives the real
    /// widget through both of them (rather than the pure formula in
    /// isolation) to catch any regression specific to how `show` wires
    /// `StripBuilder`/`TableBuilder` together at that boundary. The page
    /// size used for the boundary is measured from a real first pass's
    /// `PanelOutput::page_rows` (at the same height/row metrics `show`
    /// itself computes), rather than a hard-coded row count, so this isn't
    /// tied to the exact font metrics of whatever machine/egui version runs
    /// it.
    #[test]
    fn show_fills_its_given_height_right_at_the_scroll_boundary() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..300 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), b"x").expect("write");
        }
        let given_height: f32 = 400.0;
        let ctx = egui::Context::default();

        // First pass, with far more entries than can possibly fit, just to
        // measure how many rows actually fit per page at this height.
        let page_rows = {
            let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
            let mut page_rows = 0usize;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, given_height), |ui| {
                    let out = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &test_palette(),
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                    page_rows = out.page_rows;
                });
            });
            output.textures_delta.clear();
            page_rows
        };
        assert!(
            (1..300).contains(&page_rows),
            "sanity: {given_height} should fit some, but not all, of 300 rows \
             (measured page_rows = {page_rows})"
        );

        // `page_rows` total entries (including the panel's own `..` row)
        // exactly fill one page - `needs_vscroll` should be false.
        let exact_fit_dir = tempfile::tempdir().expect("tempdir");
        for i in 0..page_rows.saturating_sub(1) {
            std::fs::write(exact_fit_dir.path().join(format!("f{i}.txt")), b"x").expect("write");
        }
        let exact_fit_panel = PanelState::open(exact_fit_dir.path().to_path_buf()).expect("open");
        assert_eq!(exact_fit_panel.entries.len(), page_rows);

        // One more entry than that - just barely needs a scrollbar.
        let overflow_dir = tempfile::tempdir().expect("tempdir");
        for i in 0..page_rows {
            std::fs::write(overflow_dir.path().join(format!("f{i}.txt")), b"x").expect("write");
        }
        let overflow_panel = PanelState::open(overflow_dir.path().to_path_buf()).expect("open");
        assert_eq!(overflow_panel.entries.len(), page_rows + 1);

        for (label, panel) in [
            ("exact fit (no scroll needed)", &exact_fit_panel),
            ("one over (scroll just barely needed)", &overflow_panel),
        ] {
            let mut consumed_height: f32 = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, given_height), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &test_palette(),
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                    consumed_height = ui.min_rect().height();
                });
            });
            output.textures_delta.clear();

            assert!(
                (consumed_height - given_height).abs() < 1.0,
                "{label}: a panel right at the scroll boundary should still \
                 fill the entire height it was given: consumed \
                 {consumed_height} of {given_height}"
            );
        }
    }

    /// ux review round 3 (MINOR 2, T243): F46.1/F46.4's own item menu, not
    /// the background one, must still fire for a right-click that lands
    /// within the last row's own highlighted *fill* - not just its
    /// narrower `resp.rect`. `egui_extras` paints each row's selection/
    /// cursor fill half a `row_spacing` wider than `resp.rect` on every
    /// side (`flags.selected`'s own `gapless_rect`, in `egui_extras::
    /// layout::StripLayout::add` - "make sure we don't have a gap in the
    /// stripe/frame/selection background"), so adjacent rows' fills touch
    /// with no visible seam; `fill_bottom` below (measured via the same
    /// cursor-row-fill technique `ui/mod.rs::context_menu_tests` uses) is
    /// exactly `resp.rect.bottom() + 0.5 * row_spacing`. Between two
    /// interior rows this half-gap costs nothing - row `i + 1` starts a
    /// full `row_spacing` below row `i`'s own `resp.rect.bottom()`
    /// (ordinary widget layout), so egui's nearest-widget hit-testing (which,
    /// absent a direct hit, gives the point to whichever widget's `rect` is
    /// geometrically closer) splits that full gap at its midpoint, which
    /// lands exactly where the two rows' fills meet - but the *last* row
    /// has nothing painted below it except the empty area, so without
    /// giving the empty area's own top edge that same full `row_spacing`
    /// margin below `resp.rect.bottom()` (not just half of it, which would
    /// leave the empty area's edge closer to that midpoint than the row
    /// is), the last row would lose its lower half-gap of fill to the empty
    /// area's interact instead. This probes exactly that band: just inside
    /// `fill_bottom` must still hit the row; comfortably past it must still
    /// give the background menu (F46.1), unchanged.
    ///
    /// (An earlier version of this test, and the round-1 fix it was
    /// checking, blamed a different root cause - the row-pitch arithmetic
    /// `n * (row_height + row_spacing) - row_spacing` disagreeing with the
    /// real row bottom by about 1.4pt. That arithmetic was already
    /// accurate to within about 0.03pt of the row's real
    /// `resp.rect.bottom()`; the real ~1.5pt gap was always this
    /// fill-widening, which that earlier version of the test probed too
    /// close to `resp.rect.bottom()` itself to ever catch.)
    #[test]
    fn right_click_just_inside_the_last_rows_fill_hits_that_row_not_the_empty_area() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let last_idx = panel.entries.len() - 1;
        assert_eq!(
            panel.entries[last_idx].name, "c.txt",
            "sanity: c.txt should sort last"
        );
        // So the cursor-row fill below paints on the last row specifically.
        panel.cursor = last_idx;
        let palette = test_palette();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let shown_path = panel.path.display().to_string();
        let saved_password_keys = HashSet::new();

        let chrome = || PanelChrome {
            search: None,
            mode: MatchMode::Prefix,
            drive_selector: DriveSelector::Combo,
            drives: &[],
            drive_menu: None,
            bookmark_menu: None,
            bookmarks: &[],
            saved_password_keys: &saved_password_keys,
            pending: None,
            shown_path: &shown_path,
            path_edit: None,
            palette: &palette,
            icons: None,
            drop_target: false,
            connecting: None,
        };

        fn secondary_click_input(pos: egui::Pos2) -> egui::RawInput {
            let mut input = windowed_input();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input
        }

        // Pass 0: a throwaway warm-up call, so the baseline measurement
        // below and the real click-test calls further down are *both*
        // reading `show`'s settled, post-first-pass geometry (column
        // auto-sizing/wrapping can still be settling on the very first
        // call) rather than comparing a measurement from an unsettled
        // first pass against a click made on a later, settled one.
        let mut warm_up = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &panel, Side::Left, true, false, chrome());
        });
        warm_up.textures_delta.clear();
        // Pass 1: no click, just to measure the last row's own highlighted
        // *fill* bottom - the cursor row's own fill, same technique
        // `ui/mod.rs::context_menu_tests` uses. `fill_bottom` here is
        // exactly `resp.rect.bottom() + 0.5 * row_spacing` (see this test's
        // own doc comment).
        let mut baseline = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &panel, Side::Left, true, false, chrome());
        });
        let cursor_fills = rects_filled_with(&baseline.shapes, palette.cursor_background);
        assert!(
            !cursor_fills.is_empty(),
            "the last row's own cursor fill should have been painted"
        );
        let fill_bottom = cursor_fills
            .iter()
            .map(|r| r.bottom())
            .fold(f32::MIN, f32::max);
        let fill_center_x = cursor_fills
            .iter()
            .map(|r| r.center().x)
            .fold(0.0, |a, b| a + b)
            / cursor_fills.len() as f32;
        baseline.textures_delta.clear();

        // Just inside the last row's own highlighted fill - F46.1/F46.4's
        // own item menu, not the background one, is what a right-click
        // here must give.
        let inside = egui::pos2(fill_center_x, fill_bottom - 0.5);
        let mut right_click_out = None;
        let mut right_click_output = ctx.run_ui(secondary_click_input(inside), |ui| {
            right_click_out = Some(show(ui, &panel, Side::Left, true, false, chrome()));
        });
        right_click_output.textures_delta.clear();
        match right_click_out.expect("show should have run").context_click {
            Some(ContextClick {
                target: ContextTarget::Row(idx),
                ..
            }) => assert_eq!(
                idx, last_idx,
                "the item menu must be for the last row, not some other one"
            ),
            other => panic!(
                "just inside the last row's own fill, a right-click must \
                 give that row's own item menu (`ContextTarget::Row`), not \
                 the background one: got {other:?}"
            ),
        }

        // Comfortably past the last row's own fill must give the
        // background menu (F46.1).
        let outside = egui::pos2(fill_center_x, fill_bottom + 1.0);
        let mut bg_click_out = None;
        let mut bg_click_output = ctx.run_ui(secondary_click_input(outside), |ui| {
            bg_click_out = Some(show(ui, &panel, Side::Left, true, false, chrome()));
        });
        bg_click_output.textures_delta.clear();
        assert_eq!(
            bg_click_out.expect("show should have run").context_click,
            Some(ContextClick {
                target: ContextTarget::Background,
                pos: outside,
                shift: false,
            }),
            "comfortably past the last row's own fill, a right-click must \
             still give the background menu, unchanged"
        );
    }

    /// ux review round 3 (MINOR 2, T243): F46.14's own "left click on the
    /// empty area stays a no-op" rule, checked from the opposite direction:
    /// a left click *just inside the last row's own highlighted fill* (the
    /// same `fill_bottom` boundary
    /// `right_click_just_inside_the_last_rows_fill_hits_that_row_not_the_
    /// empty_area` measures and probes - see that test's own doc comment
    /// for why the fill, not the narrower `resp.rect`, is the real
    /// boundary) must still move the cursor there, not land on the empty
    /// area's own interact (which only ever reads `secondary_clicked()`
    /// and leaves a left click a no-op).
    #[test]
    fn left_click_just_inside_the_last_rows_fill_still_moves_the_cursor_there() {
        let dir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.path().join(name), b"x").expect("write");
        }
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let last_idx = panel.entries.len() - 1;
        assert_eq!(
            panel.entries[last_idx].name, "c.txt",
            "sanity: c.txt should sort last"
        );
        // Measuring the fill boundary needs the cursor already on the last
        // row (see the sibling right-click test's own doc comment) - put
        // it back on the first row afterward, so the probe click below is
        // a real, meaningful move rather than a no-op.
        panel.cursor = last_idx;
        let palette = test_palette();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        let shown_path = panel.path.display().to_string();
        let saved_password_keys = HashSet::new();

        let chrome = || PanelChrome {
            search: None,
            mode: MatchMode::Prefix,
            drive_selector: DriveSelector::Combo,
            drives: &[],
            drive_menu: None,
            bookmark_menu: None,
            bookmarks: &[],
            saved_password_keys: &saved_password_keys,
            pending: None,
            shown_path: &shown_path,
            path_edit: None,
            palette: &palette,
            icons: None,
            drop_target: false,
            connecting: None,
        };

        fn primary_click_input(pos: egui::Pos2) -> egui::RawInput {
            let mut input = windowed_input();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input
        }

        // Pass 0: a throwaway warm-up call, so the baseline measurement
        // below and the real click-test call further down are *both*
        // reading `show`'s settled, post-first-pass geometry (column
        // auto-sizing/wrapping can still be settling on the very first
        // call) rather than comparing a measurement from an unsettled
        // first pass against a click made on a later, settled one - see
        // the sibling right-click test's own doc comment for how this was
        // confirmed necessary.
        let mut warm_up = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &panel, Side::Left, true, false, chrome());
        });
        warm_up.textures_delta.clear();
        let mut baseline = ctx.run_ui(windowed_input(), |ui| {
            let _ = show(ui, &panel, Side::Left, true, false, chrome());
        });
        let cursor_fills = rects_filled_with(&baseline.shapes, palette.cursor_background);
        assert!(
            !cursor_fills.is_empty(),
            "the last row's own cursor fill should have been painted"
        );
        let fill_bottom = cursor_fills
            .iter()
            .map(|r| r.bottom())
            .fold(f32::MIN, f32::max);
        let fill_center_x = cursor_fills
            .iter()
            .map(|r| r.center().x)
            .fold(0.0, |a, b| a + b)
            / cursor_fills.len() as f32;
        baseline.textures_delta.clear();
        let inside = egui::pos2(fill_center_x, fill_bottom - 0.5);

        panel.cursor = 0;
        let mut click_out = None;
        let mut click_output = ctx.run_ui(primary_click_input(inside), |ui| {
            click_out = Some(show(ui, &panel, Side::Left, true, false, chrome()));
        });
        click_output.textures_delta.clear();
        assert_eq!(
            click_out.expect("show should have run").click,
            Some(PanelClick::Cursor(last_idx)),
            "F1.10/F46.14: a left click just inside the last row's own \
             fill must still move the cursor there, not do nothing"
        );
    }

    /// ux review round 3 (MAJOR 1, T243): the empty area below the last row
    /// must never be built at all once the rows already fill (or overflow)
    /// the list - i.e. whenever `needs_scroll` is `true` - so no right-click
    /// anywhere at the very bottom of `list_rect` (over a row column or over
    /// the scrollbar column alike) may ever report `ContextTarget::
    /// Background` (F46.1: the scrollbar must never count as empty area).
    ///
    /// Before this fix, rounding in `last_row_bottom` could still land it a
    /// point or two *above* `list_rect.bottom()` even while scrolled all the
    /// way to the end of a long list - the ux-reviewer's own repro: 61
    /// entries, `pixels_per_point` 1.0, window height 653.3, where
    /// `last_row_bottom` (621.1) landed short of `list_rect.bottom()`
    /// (621.3) - opening a spurious sliver of "empty area" spanning the full
    /// row width, including the scrollbar column. This sweeps a few
    /// `pixels_per_point`/height combinations, including that repro, and
    /// right-clicks `list_rect.bottom() - 0.1` (measured via the scrollbar
    /// track's own bottom edge, which sits flush with `list_rect.bottom()`)
    /// over both columns at each one.
    #[test]
    fn right_click_at_the_very_bottom_of_a_full_list_never_hits_the_background() {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..60 {
            std::fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").expect("write");
        }
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let last_idx = panel.entries.len() - 1;
        panel.cursor = last_idx;
        let palette = test_palette();
        let width = 500.0;

        fn secondary_click_input(pos: egui::Pos2) -> egui::RawInput {
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            input.events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
            input
        }

        // A few (pixels_per_point, height) combinations, including the
        // ux-reviewer's own repro - deliberately heights that don't evenly
        // divide the row pitch, which is what exposed the rounding bug.
        let shown_path = panel.path.display().to_string();
        let saved_password_keys = HashSet::new();
        for (ppp, height) in [
            (1.0_f32, 653.3_f32),
            (1.0, 400.0),
            (1.25, 500.0),
            (1.5, 337.7),
        ] {
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);

            let chrome = || PanelChrome {
                search: None,
                mode: MatchMode::Prefix,
                drive_selector: DriveSelector::Combo,
                drives: &[],
                drive_menu: None,
                bookmark_menu: None,
                bookmarks: &[],
                saved_password_keys: &saved_password_keys,
                pending: None,
                shown_path: &shown_path,
                path_edit: None,
                palette: &palette,
                icons: None,
                drop_target: false,
                connecting: None,
            };

            // Settle `scroll_to_row`'s animated scroll (see
            // `show_until_scroll_settles`'s own doc comment for why this
            // many passes), measuring the scrollbar track's own bottom edge
            // (which sits flush with `list_rect.bottom()`, since the table's
            // `ScrollArea` fills `list_rect` below the header) and left edge
            // (so a probe "over the scrollbar column" lands inside it) along
            // the way - both settle to their final values once the scroll
            // animation itself has.
            let mut list_bottom = None;
            let mut scrollbar_left = None;
            for _ in 0..40 {
                let mut output = ctx.run_ui(Default::default(), |ui| {
                    ui.allocate_ui(egui::vec2(width, height), |ui| {
                        let _ = show(ui, &panel, Side::Left, true, true, chrome());
                    });
                });
                if let Some(track) = scrollbar_track_rects(&output.shapes, &palette).first() {
                    list_bottom = Some(track.bottom());
                    scrollbar_left = Some(track.left());
                }
                output.textures_delta.clear();
            }
            let list_bottom = list_bottom.unwrap_or_else(|| {
                panic!(
                    "ppp {ppp}/height {height}: expected a scrollbar track to \
                     be painted (needs_scroll should be true with {} entries)",
                    panel.entries.len()
                )
            });
            let scrollbar_left = scrollbar_left.expect("set alongside list_bottom");
            let row_x = scrollbar_left - 20.0;
            let scrollbar_x = scrollbar_left + 2.0;

            for (label, x) in [
                ("a row column", row_x),
                ("the scrollbar column", scrollbar_x),
            ] {
                let pos = egui::pos2(x, list_bottom - 0.1);
                let mut out = None;
                let mut output = ctx.run_ui(secondary_click_input(pos), |ui| {
                    ui.allocate_ui(egui::vec2(width, height), |ui| {
                        out = Some(show(ui, &panel, Side::Left, true, true, chrome()));
                    });
                });
                output.textures_delta.clear();
                let context_click = out.expect("show should have run").context_click;
                assert_ne!(
                    context_click.map(|c| c.target),
                    Some(ContextTarget::Background),
                    "ppp {ppp}/height {height}: a right-click at \
                     list_rect.bottom() - 0.1, over {label}, must never hit \
                     the background menu while the list is full (last row \
                     is index {last_idx}), got {context_click:?}"
                );
            }
        }
    }

    /// T29/F9.1 ("the red marked text... [and] no hard-coded colours
    /// remain"): real-rendering check that a marked row's cell text is
    /// painted from `palette.marked_text` (taking priority over the cursor
    /// row's own colour, per `cell_label`'s own doc comment) and an
    /// unmarked cursor row's from `palette.cursor_text` - not a literal
    /// `Color32::RED`/similar. Two different palettes (`LIGHT`/`DARK`, whose
    /// `marked_text`/`cursor_text` values genuinely differ) so a colour
    /// hard-coded to one of them by coincidence still fails the other.
    #[test]
    fn show_paints_marked_and_cursor_cell_text_in_palette_colours() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("alpha"), b"a").expect("write");
        std::fs::write(dir.path().join("beta"), b"b").expect("write");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let marked_idx = panel
            .entries
            .iter()
            .position(|e| e.name == "alpha")
            .expect("alpha present");
        let cursor_idx = panel
            .entries
            .iter()
            .position(|e| e.name == "beta")
            .expect("beta present");
        panel.toggle_mark_at(marked_idx);
        panel.cursor = cursor_idx;

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            let texts: Vec<(String, egui::Color32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) => text_shape
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| (text_shape.galley.job.text.clone(), s.format.color)),
                    _ => None,
                })
                .collect();
            output.textures_delta.clear();

            let marked_color = texts.iter().find(|(t, _)| t == "alpha").map(|(_, c)| *c);
            assert_eq!(
                marked_color,
                Some(palette.marked_text),
                "marked row's cell text should use palette.marked_text for \
                 theme {theme:?}, got {texts:?}"
            );

            let cursor_color = texts.iter().find(|(t, _)| t == "beta").map(|(_, c)| *c);
            assert_eq!(
                cursor_color,
                Some(palette.cursor_text),
                "unmarked cursor row's cell text should use palette.cursor_text \
                 for theme {theme:?}, got {texts:?}"
            );
        }
    }

    /// T29/F9.1: the path header's active/inactive text colour (F1.9) comes
    /// from `palette.active_header`/`palette.muted_text` - real-rendering
    /// check, the counterpart to `path_header_of_a_long_path_does_not_widen_
    /// the_panel_ui` above (which only checks layout, not colour).
    #[test]
    fn path_header_paints_active_and_muted_text_colours() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(r"C:\src");

        fn header_text_color(
            panel: &PanelState,
            active: bool,
            palette: &Palette,
        ) -> Option<egui::Color32> {
            let ctx = egui::Context::default();
            let mut color = None;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(250.0, 100.0), |ui| {
                    let _ = path_header(
                        ui,
                        panel,
                        Side::Left,
                        active,
                        DriveSelector::Combo,
                        &[],
                        palette,
                    );
                });
            });
            for clipped in &output.shapes {
                if let egui::Shape::Text(text_shape) = &clipped.shape {
                    if text_shape.galley.job.text == r"C:\src" {
                        color = text_shape
                            .galley
                            .job
                            .sections
                            .first()
                            .map(|s| s.format.color);
                    }
                }
            }
            output.textures_delta.clear();
            color
        }

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            assert_eq!(
                header_text_color(&panel, true, &palette),
                Some(palette.active_header),
                "the active panel's path header should use palette.active_header \
                 for theme {theme:?}"
            );
            assert_eq!(
                header_text_color(&panel, false, &palette),
                Some(palette.muted_text),
                "the inactive panel's path header should use palette.muted_text \
                 for theme {theme:?}"
            );
        }
    }

    // T38/F18: `DriveSelector::Buttons`'s one-button-per-drive row.

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        }
    }

    fn click_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    /// F39.6/T177 (5.19 "Drag out"): one raw pointer event, as a single
    /// frame's `RawInput` - `ui/mod.rs::drag_out_tests` keeps its own,
    /// identical copies of this trio (each test module in this file keeps
    /// its own copy of small fixtures like this, per the project's existing
    /// convention), since that module drives a whole `CommanderApp` while
    /// this one drives `show` directly.
    fn press_event_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    fn release_event_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        input
    }

    fn move_event_input(pos: egui::Pos2) -> egui::RawInput {
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerMoved(pos));
        input
    }

    /// Every string painted by a `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting, the same as `path_header_paints_active_and_
    /// muted_text_colours` above does for a single string).
    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text_shape) => out.push(text_shape.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The screen-space rect of the first `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting) whose text is exactly `text`, or `None`.
    fn text_rect(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(
                    egui::Rect::from_min_size(text_shape.pos, text_shape.galley.size()),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// The colour of the first `Shape::Text` shape (walking into
    /// `Shape::Vec` nesting) whose text is exactly `text`, read from its
    /// galley's first section (same lookup `show_paints_marked_and_cursor_
    /// cell_text_in_palette_colours`/`path_header_paints_active_and_muted_
    /// text_colours` above inline), or `None`.
    fn text_color(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Color32> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => text_shape
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|s| s.format.color),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Code review MINOR 5/T270: the colour of the first `Shape::Text` shape
    /// whose text is exactly `text` *and* whose own position lies inside
    /// `rect` - unlike [`text_color`], which returns the first match
    /// anywhere, this disambiguates two shapes that happen to paint the
    /// same string (e.g. the Connecting view's heading and the F23.3 status
    /// line below the table, which share `view.title`'s text while a
    /// network read is pending) by where each one is actually painted.
    fn text_color_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<egui::Color32> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    text_shape
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| s.format.color)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// The screen-space *ink* bounds (`TextShape::visual_bounding_rect`, i.e.
    /// the galley's glyph mesh bounds offset by the shape's position) of the
    /// first `Shape::Text` whose text is exactly `text`, or `None`. Unlike
    /// [`text_rect`], which uses the galley's layout box, this is where the
    /// glyphs are actually painted, so it is the right measure for where text
    /// sits horizontally in a centred or aligned layout.
    fn painted_text_ink(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    Some(text_shape.visual_bounding_rect())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Like [`text_rect`], but only considers a `Shape::Text` whose own
    /// position lies inside `rect` - the same disambiguation
    /// [`text_color_in_rect`] above uses for colour (e.g. the Connecting
    /// view's heading vs. the F23.3 status line below the table, which
    /// share the same string), applied to the galley's own layout box
    /// instead.
    fn text_rect_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<egui::Rect> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    Some(egui::Rect::from_min_size(
                        text_shape.pos,
                        text_shape.galley.size(),
                    ))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// T278: how many rows the first `Shape::Text` shape whose text is
    /// exactly `text` *and* whose own position lies inside `rect` actually
    /// laid out (`Galley::rows.len()`) - the same disambiguation
    /// [`text_rect_in_rect`] above uses, for the row count instead of the
    /// rect. `galley.job.text` is always the complete, un-elided input
    /// (unaffected by a `wrap.max_rows` cap), so this still finds the
    /// Connecting view's heading by its full, original text even once an
    /// extreme heading elides most of it on screen.
    fn text_row_count_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<usize> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<usize> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    Some(text_shape.galley.rows.len())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// T282: the painted text of each row (`Row::text()`, which includes
    /// egui's `…` overflow glyph on an elided row) of the first
    /// `Shape::Text` shape whose text is exactly `text` *and* whose own
    /// position lies inside `rect` - the same disambiguation
    /// [`text_rect_in_rect`]/[`text_row_count_in_rect`] above use, but
    /// returning each row separately instead of a joined string (unlike
    /// [`painted_rendered_text`]) or just a count, so a test can check
    /// *where* the heading actually wrapped (e.g. after "Connecting to "
    /// at a word boundary, vs. mid-word).
    fn text_rows_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<Vec<String>> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<Vec<String>> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    Some(text_shape.galley.rows.iter().map(|r| r.text()).collect())
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// The font size (`FontId::size`) of the first `Shape::Text` shape
    /// whose text is exactly `text`, read from its galley's first section -
    /// the same lookup [`text_color`] above does for colour.
    fn text_font_size(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<f32> {
        fn walk(shape: &egui::Shape, text: &str) -> Option<f32> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => text_shape
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|s| s.format.font_id.size),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text)),
                _ => None,
            }
        }
        shapes.iter().find_map(|clipped| walk(&clipped.shape, text))
    }

    /// Like [`text_font_size`], but only considers a `Shape::Text` whose own
    /// position lies inside `rect` - the same disambiguation
    /// [`text_color_in_rect`] above uses for colour.
    fn text_font_size_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<f32> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<f32> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    text_shape
                        .galley
                        .job
                        .sections
                        .first()
                        .map(|s| s.format.font_id.size)
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that
    /// fully contains `inner`, with no fill-colour filter - used to find the
    /// Cancel button's own painted frame from its label text's rect (UX
    /// review Finding 81/T275 regression coverage), since the frame always
    /// sits a little outside its own label for the button's padding. Unlike
    /// [`tightest_containing_rect`] below, this is not Windows-only, since
    /// it does not need a fill colour to disambiguate candidates.
    fn smallest_containing_rect(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<egui::Rect> {
        fn walk(shape: &egui::Shape, inner: egui::Rect, best: &mut Option<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner) {
                        let better = match best {
                            Some(b) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some(candidate);
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, inner, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// The smallest `Shape::Rect` (walking into `Shape::Vec` nesting) that
    /// fully contains `inner`, together with its fill colour - used to find
    /// a drive button's own painted frame from its label text's rect, and
    /// to read whether it was drawn "selected" (F18.2's `accent` highlight).
    /// `egui::Frame::paint` always emits a `Shape::Rect` for a button's
    /// frame, even when its fill is fully transparent (an unselected drive
    /// button, since `Button::selectable`'s `frame_when_inactive` is only
    /// `true` for the selected one) - so this finds every button's frame,
    /// not just the selected one's.
    #[cfg(windows)]
    fn tightest_containing_rect(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
    ) -> Option<(egui::Rect, egui::Color32)> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            best: &mut Option<(egui::Rect, egui::Color32)>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if candidate.contains_rect(inner) {
                        let better = match best {
                            Some((b, _)) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some((candidate, rect_shape.fill));
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, inner, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, &mut best);
        }
        best
    }

    /// Like [`tightest_containing_rect`], but only considers a candidate
    /// rect whose own fill is *exactly* `fill` - the F26 drive-menu analogue
    /// needed because a highlighted entry there sits inside a
    /// `ScrollArea`/`Frame::popup`/`Area` stack that can also paint other,
    /// non-opaque rects around the same spot (e.g. the popup's own shadow),
    /// which the plain smallest-area rule alone can't tell apart from the
    /// real `selection.bg_fill` highlight.
    #[cfg(windows)]
    fn containing_rect_with_exact_fill(
        shapes: &[egui::epaint::ClippedShape],
        inner: egui::Rect,
        fill: egui::Color32,
    ) -> Option<egui::Rect> {
        fn walk(
            shape: &egui::Shape,
            inner: egui::Rect,
            fill: egui::Color32,
            best: &mut Option<egui::Rect>,
        ) {
            match shape {
                egui::Shape::Rect(rect_shape) => {
                    let candidate = rect_shape.rect;
                    if rect_shape.fill == fill && candidate.contains_rect(inner) {
                        let better = match best {
                            Some(b) => candidate.area() < b.area(),
                            None => true,
                        };
                        if better {
                            *best = Some(candidate);
                        }
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, inner, fill, best);
                    }
                }
                _ => {}
            }
        }
        let mut best = None;
        for clipped in shapes {
            walk(&clipped.shape, inner, fill, &mut best);
        }
        best
    }

    /// A tempdir's `PanelState` plus a sanity check that it really is on
    /// `C:` on this machine (every Windows dev/CI box this runs on has
    /// `TEMP`/`TMP` under `C:\Users\...`), so the fake `[C:\, D:\]` drive
    /// list the tests below use actually exercises "the current drive" vs.
    /// "the other drive" the way T38's task line describes.
    #[cfg(windows)]
    fn panel_on_drive_c() -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        assert_eq!(
            drive_root(&panel.path),
            Some(PathBuf::from(r"C:\")),
            "sanity: this test's fake drive list assumes the tempdir is on C:"
        );
        (dir, panel)
    }

    /// F18.2: buttons mode paints one button per drive in `drives`
    /// (`C:`/`D:`, not just the current one), with the panel's actual
    /// current drive (`C:`) drawn selected (the `accent` highlight, checked
    /// here via `Style::visuals.selection.bg_fill`'s propagation into
    /// `Button::selectable`'s frame fill - see `widget_style.rs`'s
    /// `SELECTED_CLASS` handling) and no other button in the row selected -
    /// each label appearing exactly once rules out a stray extra widget
    /// (e.g. the combo box) also drawing a `C:`.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_shows_one_button_per_drive_with_the_current_one_selected() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];

        let ctx = egui::Context::default();
        let mut expected_selected_fill = egui::Color32::TRANSPARENT;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            expected_selected_fill = ui.visuals().selection.bg_fill;
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &test_palette(),
            );
        });

        let texts = collect_texts(&output.shapes);
        assert_eq!(
            texts.iter().filter(|t| *t == "C:").count(),
            1,
            "expected exactly one 'C:' (the drive button, no separate combo \
             also showing it), got {texts:?}"
        );
        assert_eq!(
            texts.iter().filter(|t| *t == "D:").count(),
            1,
            "expected exactly one 'D:' button, got {texts:?}"
        );

        let c_text_rect = text_rect(&output.shapes, "C:").expect("C: button painted");
        let d_text_rect = text_rect(&output.shapes, "D:").expect("D: button painted");
        let (_, c_fill) =
            tightest_containing_rect(&output.shapes, c_text_rect).expect("C: button's frame rect");
        let (_, d_fill) =
            tightest_containing_rect(&output.shapes, d_text_rect).expect("D: button's frame rect");
        output.textures_delta.clear();

        assert_eq!(
            c_fill, expected_selected_fill,
            "the panel's current drive (C:) should be drawn selected (F18.2)"
        );
        assert_ne!(
            d_fill, expected_selected_fill,
            "no other button in the row (D:) should be drawn selected (F18.2)"
        );
    }

    /// F18.3, the buttons-mode counterpart to the combo's own click
    /// handling: clicking a drive button other than the panel's current one
    /// reports it through the same `Option<PathBuf>` return `path_header`'s
    /// combo already uses (`PanelOutput::drive_selected` once wired through
    /// `show`).
    #[cfg(windows)]
    #[test]
    fn buttons_mode_click_on_the_other_drive_button_reports_drive_selected() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let ctx = egui::Context::default();

        // Pass 1: pure layout, just to learn where the "D:" button landed.
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &test_palette(),
            );
        });
        let d_rect = text_rect(&output.shapes, "D:").expect("D: button painted");
        output.textures_delta.clear();

        // Pass 2: a synthetic click squarely on the "D:" button.
        let mut drive_selected = None;
        let mut output = ctx.run_ui(click_input(d_rect.center()), |ui| {
            drive_selected = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &test_palette(),
            )
            .drive_selected;
        });
        output.textures_delta.clear();

        assert_eq!(
            drive_selected,
            Some(PathBuf::from(r"D:\")),
            "clicking the other drive's button should report it (F18.3), \
             the same way the combo already does"
        );
    }

    /// T47/F18.2 (UX review finding 4): with the theme's real visuals
    /// actually applied (`palette::apply_theme`, the same thing
    /// `ui/mod.rs::CommanderApp::frame` does every pass via `ThemeSync`),
    /// the selected drive button's label (the panel's current drive, `C:`)
    /// is painted in `on_accent`, not the low-contrast colour egui's
    /// default selected-widget style would otherwise use - and the other
    /// button's label (`D:`, not selected) stays `text`, in both `Light`
    /// and `Dark`.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_paints_the_selected_buttons_label_in_on_accent() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);

            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &drives,
                    &palette,
                );
            });

            // Button/selectable-label text is laid out with
            // `Color32::PLACEHOLDER` sections (`WidgetText`'s own doc) and
            // only gets its real colour at paint time, via `TextShape::
            // override_text_color` (if set) or else `fallback_color` - not
            // `galley.job.sections[..].format.color`, which is what the
            // T29 `show_paints_marked_and_cursor_cell_text_in_palette_colours`
            // test above reads, because table cells there are built with an
            // explicit `RichText::color(..)` instead.
            let texts: Vec<(String, egui::Color32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) => Some((
                        text_shape.galley.job.text.clone(),
                        text_shape
                            .override_text_color
                            .unwrap_or(text_shape.fallback_color),
                    )),
                    _ => None,
                })
                .collect();
            output.textures_delta.clear();

            let rgb_color32 = |rgb: crate::theme::Rgb| egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b);

            let c_color = texts.iter().find(|(t, _)| t == "C:").map(|(_, c)| *c);
            assert_eq!(
                c_color,
                Some(rgb_color32(theme.on_accent())),
                "selected drive button's label should be on_accent for \
                 {theme:?}, got {texts:?}"
            );

            let d_color = texts.iter().find(|(t, _)| t == "D:").map(|(_, c)| *c);
            assert_eq!(
                d_color,
                Some(rgb_color32(theme.text)),
                "unselected drive button's label should stay text for \
                 {theme:?}, got {texts:?}"
            );
        }
    }

    /// Tester-added companion to
    /// `buttons_mode_paints_the_selected_buttons_label_in_on_accent`: that
    /// test only exercises the two built-ins, whose `on_accent` happens to
    /// be plain white/near-black - which could pass even if the row's code
    /// painted a hardcoded colour instead of genuinely reading
    /// `palette.on_accent`. A custom theme (Light's values with
    /// `accent = #FFFF00`, the same one `tests/theme.rs::
    /// on_accent_of_a_custom_theme_with_a_bright_accent_picks_text_not_list_background`
    /// uses) picks `text` (`#2B2824`), not `list_background` (`#FFFFFF`) -
    /// a value distinct from both built-ins' `on_accent` - so this rules out
    /// that failure mode.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_paints_the_selected_buttons_label_in_on_accent_for_a_custom_theme() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];

        let theme = crate::theme::ThemeColors {
            accent: crate::theme::Rgb::new(0xFF, 0xFF, 0x00),
            ..LIGHT
        };
        assert_eq!(
            theme.on_accent(),
            theme.text,
            "sanity: this custom theme's on_accent should be text, not list_background"
        );
        let palette = Palette::from(&theme);
        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &theme);

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
            );
        });

        let texts: Vec<(String, egui::Color32)> = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text_shape) => Some((
                    text_shape.galley.job.text.clone(),
                    text_shape
                        .override_text_color
                        .unwrap_or(text_shape.fallback_color),
                )),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();

        let rgb_color32 = |rgb: crate::theme::Rgb| egui::Color32::from_rgb(rgb.r, rgb.g, rgb.b);

        let c_color = texts.iter().find(|(t, _)| t == "C:").map(|(_, c)| *c);
        assert_eq!(
            c_color,
            Some(rgb_color32(theme.on_accent())),
            "selected drive button's label should be this custom theme's \
             on_accent, got {texts:?}"
        );

        let d_color = texts.iter().find(|(t, _)| t == "D:").map(|(_, c)| *c);
        assert_eq!(
            d_color,
            Some(rgb_color32(theme.text)),
            "unselected drive button's label should stay text, got {texts:?}"
        );
    }

    /// T47/F18.2's "Not global" rule (5.5): `drive_buttons_row`'s
    /// `on_accent` override is scoped to that row's own child `Ui`
    /// (`ui.horizontal_wrapped`'s closure), so it must not leak out - after
    /// `show` returns, both the calling `Ui`'s own
    /// `visuals().selection.stroke.color` and `ctx.style().visuals.
    /// selection.stroke.color` must still be the base, unmodified
    /// `visuals_for(theme).selection.stroke.color`, not `on_accent`. This is
    /// the regression guard for the first version of T47, which set
    /// `selection.stroke.color` app-wide in `visuals_for` and so broke a
    /// focused `TextEdit`'s border and the ops-strip progress bar's
    /// percentage text.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_does_not_leak_the_on_accent_override_out_of_its_row() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme)
                .selection
                .stroke
                .color;

            let mut calling_ui_color = None;
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Buttons,
                        drives: &drives,
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
                calling_ui_color = Some(ui.visuals().selection.stroke.color);
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_color,
                Some(expected),
                "the calling Ui's selection.stroke.color should not be \
                 changed by drive_buttons_row's scoped override, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                assert_eq!(
                    ctx.style_of(ui_theme).visuals.selection.stroke.color,
                    expected,
                    "ctx.style_of({ui_theme:?})'s selection.stroke.color should \
                     not be changed by drive_buttons_row's scoped override, \
                     for {theme:?}"
                );
            }
        }
    }

    /// F18.2's "The combo box is not shown" in buttons mode, and its mirror
    /// image: combo mode must not draw a drive-buttons row either (the two
    /// modes are mutually exclusive). Passes the same fake `[C:\, D:\]` list
    /// buttons mode uses, even though combo mode ignores `drives` entirely
    /// (it lists lazily on its own popup, DESIGN.md 5.4 "Drive list") - so
    /// this would also catch a regression that made combo mode start
    /// reading it.
    #[cfg(windows)]
    #[test]
    fn combo_mode_shows_no_drive_buttons_row() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &test_palette(),
            );
        });
        let texts = collect_texts(&output.shapes);
        output.textures_delta.clear();

        assert!(
            !texts.iter().any(|t| t == "D:"),
            "combo mode must not paint a button for a drive other than the \
             one the closed combo box already shows, got {texts:?}"
        );
        assert_eq!(
            texts.iter().filter(|t| *t == "C:").count(),
            1,
            "combo mode should show exactly one 'C:' - the closed combo \
             box's own selected-text button, not also a separate drive \
             button - got {texts:?}"
        );
    }

    /// T54 (5.7, Q59 revised): the drive combo's highlighted current item
    /// (F1.15) must read like the drive buttons/F14 tab row -
    /// `palette.on_accent` on the unchanged `accent` fill - via
    /// `set_list_selection`, scoped to the popup list's own `Ui` only.
    /// Opens the popup with a real synthetic click on the closed combo's
    /// own button, then renders past both the popup's own first-ever-open
    /// sizing pass and `egui::Area`'s fade-in (0.36.2's `containers/
    /// area.rs`, see `ui/dialogs.rs`'s `render_dialog_three_times_past_the_
    /// fade_in` for the same mechanism and why it matters for a colour
    /// check like this one).
    #[cfg(windows)]
    #[test]
    fn combo_mode_drive_combo_highlighted_item_uses_on_accent() {
        let (_dir, panel) = panel_on_drive_c();
        let drives: Vec<PathBuf> = Vec::new(); // ignored by DriveSelector::Combo

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);

            let mut input = windowed_input();
            input.time = Some(0.0);

            let mut warm_up = ctx.run_ui(input.clone(), |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &drives,
                    &palette,
                );
            });
            warm_up.textures_delta.clear();
            let mut layout = ctx.run_ui(input.clone(), |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &drives,
                    &palette,
                );
            });
            layout.textures_delta.clear();

            let button_rect = text_rect(&layout.shapes, "C:")
                .expect("the closed combo's own \"C:\" button should be painted");

            let mut click = click_input(button_rect.center());
            click.time = Some(0.0);
            let mut opened = ctx.run_ui(click, |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &drives,
                    &palette,
                );
            });
            opened.textures_delta.clear();

            // The popup's own `Area` first-ever appearance is a sizing
            // pass (mirroring `egui::Modal`'s), so the list is only
            // actually visible from the *next* frame onward.
            let mut first_visible = ctx.run_ui(input, |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &drives,
                    &palette,
                );
            });
            first_visible.textures_delta.clear();

            let mut later = windowed_input();
            later.time = Some(1.0);
            let mut output = ctx.run_ui(later, |ui| {
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &drives,
                    &palette,
                );
            });
            output.textures_delta.clear();

            let mut texts: Vec<(String, egui::Color32, f32)> = output
                .shapes
                .iter()
                .filter_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text_shape) => Some((
                        text_shape.galley.job.text.clone(),
                        text_shape
                            .override_text_color
                            .unwrap_or(text_shape.fallback_color),
                        text_shape.pos.y,
                    )),
                    _ => None,
                })
                .collect();
            texts.sort_by(|a, b| a.2.total_cmp(&b.2));

            // "C:" is painted at least twice, top to bottom: the closed
            // combo's own button label (smallest pos.y) in `text`, and the
            // list's highlighted current item (below the button, so the
            // largest pos.y among "C:" occurrences) in `on_accent`.
            let c_occurrences: Vec<&(String, egui::Color32, f32)> =
                texts.iter().filter(|(t, ..)| t == "C:").collect();
            assert!(
                c_occurrences.len() >= 2,
                "expected \"C:\" painted at least twice (the combo button's \
                 own label and the list's highlighted item), got {c_occurrences:?}"
            );
            let button_color = c_occurrences[0].1;
            let list_item_color = c_occurrences[c_occurrences.len() - 1].1;
            assert_eq!(
                button_color, palette.text,
                "the combo button's own label should stay text, got {button_color:?}"
            );
            assert_eq!(
                list_item_color, palette.on_accent,
                "the list's highlighted \"C:\" item should be on_accent, \
                 got {list_item_color:?}"
            );

            // Any other drive item actually on this machine (a real
            // probe, `list_drives`, so which letters exist varies) stays
            // text.
            for (text, color, _) in &texts {
                if text == "C:" || !(text.len() == 2 && text.ends_with(':')) {
                    continue;
                }
                assert_eq!(
                    *color, palette.text,
                    "unselected drive item {text:?} should stay text, \
                     got {color:?}"
                );
            }
        }
    }

    /// F18.4: with far more drives than fit on one line of a narrow panel,
    /// the buttons wrap onto more than one row (`Ui::horizontal_wrapped`),
    /// and every single one still lands fully inside the panel - none cut
    /// off, hidden, or spilling past the panel's edge (and no horizontal
    /// scrolling, which this app never adds a `ScrollArea` for here at all).
    #[cfg(windows)]
    #[test]
    fn buttons_mode_wraps_many_drives_and_keeps_every_button_inside_the_panel() {
        let (_dir, panel) = panel_on_drive_c();
        let drives: Vec<PathBuf> = ('A'..='Z')
            .map(|c| PathBuf::from(format!("{c}:\\")))
            .collect();
        assert_eq!(drives.len(), 26, "sanity: 26 fake drives, A: through Z:");

        let panel_width: f32 = 300.0;
        let ctx = egui::Context::default();
        let mut panel_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(panel_width, 600.0), |ui| {
                panel_rect = ui.max_rect();
                let _ = path_header(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &drives,
                    &test_palette(),
                );
            });
        });

        let mut button_rects = Vec::new();
        for letter in 'A'..='Z' {
            let label = format!("{letter}:");
            let text_rect =
                text_rect(&output.shapes, &label).unwrap_or_else(|| panic!("{label} painted"));
            let (button_rect, _) = tightest_containing_rect(&output.shapes, text_rect)
                .unwrap_or_else(|| panic!("{label} button's frame rect"));
            button_rects.push(button_rect);
        }
        output.textures_delta.clear();

        // F18.4: wraps onto more than one row - bucket each button's top
        // edge to a whole pixel to sidestep meaningless float noise between
        // buttons on what's visually the same row.
        let distinct_rows = button_rects
            .iter()
            .map(|r| r.top().round() as i32)
            .collect::<std::collections::BTreeSet<_>>()
            .len();
        assert!(
            distinct_rows > 1,
            "26 drive buttons in a {panel_width}px-wide panel should wrap \
             onto more than one row, got {distinct_rows} distinct row(s): \
             {button_rects:?}"
        );

        // F18.4: no button is cut off, hidden or spills outside the panel.
        let panel_bounds = panel_rect.expand(0.5); // float rounding slack
        for (letter, rect) in ('A'..='Z').zip(&button_rects) {
            assert!(
                panel_bounds.contains_rect(*rect),
                "the '{letter}:' button's rect {rect:?} does not fit fully \
                 inside the panel bounds {panel_bounds:?}"
            );
        }
    }

    /// F18.4's "The file table takes the remaining height", driven through
    /// the real `show` (not just `path_header` in isolation, unlike the
    /// wrap/no-clipping test above): the same "always fills its given
    /// height" guarantee `show_fills_its_given_height_with_zero_entries`
    /// already proves for combo mode's single-line header, this time with
    /// `DriveSelector::Buttons` and enough fake drives (the same 26-drive,
    /// 300px-wide setup as the test above) to force the buttons row onto
    /// several lines - so the table/status strip below it has visibly less
    /// room than a one-line combo header would leave, and this checks that
    /// `show`'s `StripBuilder` (built *after* `path_header` returns, so it
    /// only ever sees `ui.available_height()` once the buttons row has
    /// already claimed its own space) still consumes exactly whatever is
    /// left, not a stale/precomputed amount that would either leave a gap
    /// above the status line or overflow the panel.
    #[cfg(windows)]
    #[test]
    fn show_in_buttons_mode_still_fills_its_given_height_with_a_wrapped_button_strip() {
        let (_dir, panel) = panel_on_drive_c();
        let drives: Vec<PathBuf> = ('A'..='Z')
            .map(|c| PathBuf::from(format!("{c}:\\")))
            .collect();

        let ctx = egui::Context::default();
        let given_height: f32 = 600.0;
        let panel_width: f32 = 300.0;
        let mut consumed_height: f32 = 0.0;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(panel_width, given_height), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Buttons,
                        drives: &drives,
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &test_palette(),
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
                consumed_height = ui.min_rect().height();
            });
        });
        output.textures_delta.clear();

        assert!(
            (consumed_height - given_height).abs() < 1.0,
            "a panel in buttons mode, with a wrapped multi-row drive-button \
             strip above it, should still fill the entire height it was \
             given - i.e. the file table takes whatever height the buttons \
             row left over (F18.4), not a gap-leaving or overflowing fixed \
             amount: consumed {consumed_height} of {given_height}"
        );
    }

    // T48/F1.7/F9.10 (Q58): the panel scrollbar's track/thumb contrast.

    /// Every `Shape::Rect` (walking into `Shape::Vec` nesting, the same way
    /// `text_rect`/`tightest_containing_rect` above do) whose fill is
    /// exactly `fill`, as a screen-space rect. Used below to find the
    /// scrollbar's thumb (`palette.muted_text`) by colour, since - unlike
    /// every other shape `show` paints - it has no text of its own to anchor
    /// on. The track is `list_background` since T51 (Q68), so it has its own
    /// helper, [`scrollbar_track_rects`].
    fn rects_filled_with(
        shapes: &[egui::epaint::ClippedShape],
        fill: egui::Color32,
    ) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, fill: egui::Color32, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Rect(rect_shape) if rect_shape.fill == fill => {
                    out.push(rect_shape.rect);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, fill, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, fill, &mut out);
        }
        out
    }

    /// T51 (5.6 "Panel table area"): the rounded table area's own
    /// `list_background` fill - the one with the container radius. Used
    /// instead of [`rects_filled_with`] now that the scrollbar track (Q68)
    /// is `list_background` too.
    fn table_area_rects(
        shapes: &[egui::epaint::ClippedShape],
        palette: &Palette,
    ) -> Vec<egui::Rect> {
        flat_shapes(shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r)
                    if r.fill == palette.list_background
                        && r.corner_radius == egui::CornerRadius::same(CONTAINER_RADIUS) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect()
    }

    /// T51 (5.5 "Panel scrollbar", Q68): the scrollbar track, painted in
    /// `list_background` like the table area. egui paints the track with
    /// the inactive widget's corner radius (`CONTROL_RADIUS`), not the table
    /// area's `CONTAINER_RADIUS`, so the two are told apart by that radius.
    fn scrollbar_track_rects(
        shapes: &[egui::epaint::ClippedShape],
        palette: &Palette,
    ) -> Vec<egui::Rect> {
        flat_shapes(shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r)
                    if r.fill == palette.list_background
                        && r.corner_radius != egui::CornerRadius::same(CONTAINER_RADIUS) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .collect()
    }

    /// A row's own cell fills - stripe and/or cursor (`egui_extras::
    /// layout::StripLayout::add` paints each with `CornerRadius::ZERO`,
    /// `layout.rs:130-150`) - whose vertical centre falls within 3px of
    /// `row_center_y` (the same tolerance the pre-F27 hover tests used) and
    /// whose right edge sits left of `scrollbar_left`. Excludes the table
    /// area's own background fill (painted with `CONTAINER_RADIUS`) and the
    /// scrollbar's track/thumb (their own non-zero radius, and to the right
    /// of `scrollbar_left` in any case). Used by the F27 hover tests (T95,
    /// 5.15's test seam) to compare a row's fills before and after hovering
    /// it, leaving the scrollbar out of the comparison.
    fn row_cell_fills(
        shapes: &[egui::epaint::ClippedShape],
        row_center_y: f32,
        scrollbar_left: f32,
    ) -> Vec<(egui::Color32, egui::Rect)> {
        flat_shapes(shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r)
                    if r.corner_radius == egui::CornerRadius::ZERO
                        && (r.rect.center().y - row_center_y).abs() <= 3.0
                        && r.rect.right() <= scrollbar_left + 0.5 =>
                {
                    Some((r.fill, r.rect))
                }
                _ => None,
            })
            .collect()
    }

    /// A tempdir with `file_count` files plus the panel's own `..` row
    /// (`read_dir`'s F1.2 rule for a non-root directory), opened as a
    /// `PanelState` with `file_count + 1` entries in total.
    fn panel_with_files(file_count: usize) -> (tempfile::TempDir, PanelState) {
        let dir = tempfile::tempdir().expect("tempdir");
        for i in 0..file_count {
            std::fs::write(dir.path().join(format!("f{i:03}.txt")), b"x").expect("write");
        }
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        (dir, panel)
    }

    /// Renders `panel` through `show`, in a 500x300 `Ui` (wide enough that
    /// the Ext/Size/Date fixed-width columns fit without pushing the table,
    /// and so the scrollbar, past the cell's right edge - T48's "about 300
    /// px tall" only constrains height, not width), repeatedly on the same
    /// `egui::Context` - each `ctx.run_ui` call leaves `RawInput::time`
    /// `None`, so `egui::InputState::begin_pass` advances the context's
    /// clock by `RawInput::predicted_dt` (1/60 s) every pass - so that
    /// `TableBuilder::scroll_to_row`'s animated scroll (`style::
    /// ScrollAnimation`'s default 0.1-0.3 s duration, `egui::containers::
    /// scroll_area`) has settled on its target offset by the final pass,
    /// rather than only reporting this one frame's half-way point. Returns
    /// that final pass's painted shapes.
    fn show_until_scroll_settles(
        ctx: &egui::Context,
        panel: &PanelState,
        palette: &Palette,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        true,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }
        shapes
    }

    /// Tester follow-up for T161 (UX review Finding 51): an integration-level
    /// sanity check, run through the *real* panel-listing render pipeline
    /// rather than a synthetic `FontId` built by hand, that a file/directory
    /// name needing Yu Gothic specifically - not covered by `msyh.ttc` alone,
    /// see `viewer::fonts::main_window_fallback_font_files`'s own doc comment
    /// and `ui::install_main_window_fonts_tests::proportional_family_covers_
    /// real_kanji_yu_gothic_adds_over_msyh_alone` - renders with real glyphs,
    /// not missing-glyph boxes, once `crate::ui::install_main_window_fonts`
    /// (the exact call `main.rs` makes at startup) has run. Uses a directory
    /// named with `𠮷` (U+20BB7, the task's own "a filename using 𠮷 or 塚"
    /// example) and a file whose stem contains U+FA10 (塚, a CJK
    /// Compatibility Ideograph - the other representative codepoint the
    /// T161 regression test above pins). Checks the font actually resolved
    /// for the painted Name cell - not one this test constructs itself -
    /// really has glyphs for that text, via `egui::Fonts::has_glyphs` on the
    /// painted `TextShape`'s own `FontId`.
    #[cfg(windows)]
    #[test]
    fn panel_listing_renders_real_yu_gothic_only_names_with_no_missing_glyphs() {
        let fonts_dir = crate::viewer::fonts::fonts_dir();
        if !fonts_dir.join("YuGothR.ttc").is_file() {
            eprintln!(
                "YuGothR.ttc does not exist under {fonts_dir:?} - skipping, \
                 nothing to verify here"
            );
            return;
        }

        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("\u{20BB7}\u{91CE}\u{5BB6}")).expect("mkdir");
        std::fs::write(dir.path().join("test\u{FA10}.txt"), b"x").expect("write");

        let ctx = egui::Context::default();
        crate::ui::install_main_window_fonts(&ctx);

        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let palette = test_palette();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        fn find_text_shape<'a>(
            shapes: &'a [egui::epaint::ClippedShape],
            text: &str,
        ) -> Option<&'a egui::epaint::TextShape> {
            fn walk<'a>(
                shape: &'a egui::Shape,
                text: &str,
                out: &mut Option<&'a egui::epaint::TextShape>,
            ) {
                match shape {
                    egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                        *out = Some(text_shape);
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
                    _ => {}
                }
            }
            let mut out = None;
            for clipped in shapes {
                walk(&clipped.shape, text, &mut out);
            }
            out
        }

        for (label, painted_name, sample) in [
            (
                "directory named with U+20BB7 (𠮷)",
                "[\u{20BB7}\u{91CE}\u{5BB6}]",
                "\u{20BB7}\u{91CE}\u{5BB6}",
            ),
            (
                "file stem containing U+FA10 (塚)",
                "test\u{FA10}",
                "test\u{FA10}",
            ),
        ] {
            let text_shape = find_text_shape(&shapes, painted_name)
                .unwrap_or_else(|| panic!("{label}'s own Name cell should have been painted"));
            let font_id = text_shape
                .galley
                .job
                .sections
                .first()
                .expect("a painted row's text job should have at least one section")
                .format
                .font_id
                .clone();
            assert!(
                ctx.fonts_mut(|f| f.has_glyphs(&font_id, sample)),
                "{label} should render with real glyphs, not missing-glyph \
                 boxes, once install_main_window_fonts has run - painted \
                 with {font_id:?}"
            );
        }
    }

    /// F1.7 table rows, vertical centring: every cell's text in a row must sit
    /// centred on the row's own vertical middle, not pinned to its top edge.
    /// Real-rendering check on `f001.txt`: row 2 (`..` is row 0), which
    /// egui_extras stripes (even rows), with the cursor parked on `..` so
    /// the selection fill does not stand in for the stripe. The stripe is
    /// `faint_bg_color`, which egui's default visuals make fully transparent
    /// (so it is never painted), so this test opts into an opaque stripe
    /// colour to find the row's rect. The Name, Ext, Size and Date texts'
    /// centre y must each equal the row rect's centre y within 0.5 px.
    #[test]
    fn table_row_text_is_vertically_centered_in_its_row() {
        let (_dir, mut panel) = panel_with_files(3);
        panel.cursor = 0;
        let entry = panel
            .entries
            .iter()
            .find(|e| e.display_name() == "f001")
            .expect("f001 present");
        let texts = [
            row_name_text(entry),
            entry.ext().to_string(),
            row_size_text(entry, None),
            row_date_text(entry),
        ];
        let stripe = egui::Color32::from_rgb(0x12, 0x34, 0x56);
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        ctx.global_style_mut(|style| style.visuals.faint_bg_color = stripe);
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        let name_rect = text_rect(&shapes, &texts[0]).expect("name text painted");
        let row = flat_shapes(&shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r) if r.fill == stripe && r.rect.contains(name_rect.center()) => {
                    Some(r.rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("the striped row's rect around the name text");

        for text in texts.iter().filter(|t| !t.is_empty()) {
            // `text_rect` returns the first match, and every row here shares
            // the `txt` extension, so look for this text inside this row.
            let text_rect = flat_shapes(&shapes)
                .iter()
                .filter_map(|(_, s)| match s {
                    egui::Shape::Text(t) if t.galley.job.text == *text => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()))
                    }
                    _ => None,
                })
                .find(|r| row.top() <= r.center().y && r.center().y <= row.bottom())
                .unwrap_or_else(|| panic!("cell text {text:?} should be painted in the row"));
            let offset = text_rect.center().y - row.center().y;
            assert!(
                offset.abs() <= 0.5,
                "cell text {text:?} should be vertically centred in its row: \
                 text centre y {} vs row centre y {} (offset {offset} px)",
                text_rect.center().y,
                row.center().y,
            );
        }
    }

    /// 5.5 "Panel scrollbar" (T48, Q68), real-rendering check: with enough
    /// entries to overflow a ~300 px-tall panel, the table's vertical
    /// scrollbar paints a `palette.list_background`-filled track (T51, Q68:
    /// it was `background` under T48) and a shorter, `palette.muted_text`-
    /// filled thumb inside it (not both `widget_background`,
    /// indistinguishable from each other - UX review finding 5). With the
    /// cursor on row 0 the thumb sits at the track's top; after moving the
    /// cursor to the last row (as End would), the thumb sits at the track's
    /// bottom - proving the thumb really tracks scroll position, not just a
    /// fixed decoration.
    #[test]
    fn scrollbar_track_and_thumb_use_list_background_and_muted_text() {
        let (_dir, mut panel) = panel_with_files(46);
        assert_eq!(
            panel.entries.len(),
            47,
            "sanity: 46 files + '..' should be 47 entries"
        );
        let palette = Palette::from(&LIGHT);

        panel.cursor = 0;
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        let mut track_rects = scrollbar_track_rects(&shapes, &palette);
        let mut thumb_rects = rects_filled_with(&shapes, palette.muted_text);
        assert_eq!(
            track_rects.len(),
            1,
            "expected exactly one scrollbar track rect filled with \
             palette.list_background, got {track_rects:?}"
        );
        assert_eq!(
            thumb_rects.len(),
            1,
            "expected exactly one scrollbar thumb rect filled with \
             palette.muted_text, got {thumb_rects:?}"
        );
        let track = track_rects.remove(0);
        let thumb = thumb_rects.remove(0);

        // The track itself must sit at the table's right edge, inside the
        // width F1.7 reserves for the scrollbar (T48's Tests bullet) - not
        // just "the thumb is somewhere inside the track". The table area's
        // own background fill (painted once, over `ui.available_rect_
        // before_wrap()`, right at the top of `show`'s strip cell) spans the
        // table's full width, so its right edge is the panel's right edge
        // to compare the track against.
        let mut table_rects = table_area_rects(&shapes, &palette);
        assert_eq!(
            table_rects.len(),
            1,
            "expected exactly one table-area background rect filled with \
             palette.list_background, got {table_rects:?}"
        );
        let table_area = table_rects.remove(0);
        assert!(
            (track.right() - table_area.right()).abs() <= 2.0,
            "the track's right edge ({}) should sit at the table's right \
             edge ({}), ±2 px",
            track.right(),
            table_area.right()
        );
        let expected_bar_width = egui::style::ScrollStyle::solid().bar_width;
        assert!(
            (track.width() - expected_bar_width).abs() <= 1.0,
            "the track's width ({}) should be about `ScrollStyle::solid()`'s \
             bar_width ({expected_bar_width}), the width F1.7 reserves for \
             the scrollbar",
            track.width()
        );

        assert!(
            track.x_range().contains(thumb.center().x),
            "the thumb {thumb:?} should sit inside the track's column \
             {track:?}"
        );
        assert!(
            thumb.height() < track.height(),
            "the thumb {thumb:?} should be shorter than the track {track:?} \
             (47 rows overflow a ~300 px panel)"
        );
        assert!(
            (thumb.top() - track.top()).abs() <= 2.0,
            "with the cursor on row 0 the thumb's top ({}) should sit at \
             the track's top ({}), ±2 px",
            thumb.top(),
            track.top()
        );

        // After End (cursor on the last row): the thumb's bottom should sit
        // at the track's bottom.
        panel.cursor = panel.entries.len() - 1;
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);
        let track = scrollbar_track_rects(&shapes, &palette)
            .into_iter()
            .next()
            .expect("the scrollbar track should still be painted");
        let thumb = rects_filled_with(&shapes, palette.muted_text)
            .into_iter()
            .next()
            .expect("the scrollbar thumb should still be painted");
        assert!(
            (thumb.bottom() - track.bottom()).abs() <= 2.0,
            "after End the thumb's bottom ({}) should sit at the track's \
             bottom ({}), ±2 px",
            thumb.bottom(),
            track.bottom()
        );
    }

    /// Every painted shape in paint order, with `Shape::Vec` nesting
    /// flattened and each shape's clip rect kept alongside it.
    fn flat_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, &egui::Shape)> {
        fn walk<'a>(
            clip: egui::Rect,
            shape: &'a egui::Shape,
            out: &mut Vec<(egui::Rect, &'a egui::Shape)>,
        ) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(clip, s, out)),
                other => out.push((clip, other)),
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(clipped.clip_rect, &clipped.shape, &mut out);
        }
        out
    }

    /// T51 (F19.5, 5.6 "Panel table area"): with 47 entries (more than fit,
    /// so the scrollbar is painted) and the cursor on the last entry (as
    /// End would leave it), the table area's `list_background` fill has the
    /// container radius, and after the last row's shapes and the scrollbar
    /// thumb, a stroke in `palette.background` with the same rect and
    /// radius - the corner mask - is painted with `StrokeKind::Outside`, a
    /// width of at least 0.42 * `CONTAINER_RADIUS`, and a clip rect that
    /// covers only the bottom `CONTAINER_RADIUS` px of the table area.
    #[test]
    fn table_area_has_container_radius_and_a_bottom_corner_mask_after_the_last_row() {
        let (_dir, mut panel) = panel_with_files(46);
        assert_eq!(panel.entries.len(), 47, "sanity: 46 files + '..'");
        let palette = Palette::from(&LIGHT);
        panel.cursor = panel.entries.len() - 1;

        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);
        let flat = flat_shapes(&shapes);

        // The scrollbar track is `list_background` too (Q68), so only the
        // fill with the container radius is the table area.
        let fills: Vec<(usize, egui::Rect, egui::CornerRadius)> = flat
            .iter()
            .enumerate()
            .filter_map(|(i, (_, s))| match s {
                egui::Shape::Rect(r)
                    if r.fill == palette.list_background
                        && r.corner_radius == egui::CornerRadius::same(CONTAINER_RADIUS) =>
                {
                    Some((i, r.rect, r.corner_radius))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            fills.len(),
            1,
            "expected exactly one list_background table-area fill, got {fills:?}"
        );
        let (fill_idx, table, fill_radius) = fills[0];
        assert_eq!(
            fill_radius,
            egui::CornerRadius::same(CONTAINER_RADIUS),
            "the table area should have the container radius"
        );

        let last_text = panel.entries.last().map(row_name_text).expect("entries");
        let last_row_idx = flat
            .iter()
            .rposition(|(_, s)| matches!(s, egui::Shape::Text(t) if t.galley.job.text == last_text))
            .expect("the last row's name should be painted");
        let thumb_idx = flat
            .iter()
            .rposition(|(_, s)| matches!(s, egui::Shape::Rect(r) if r.fill == palette.muted_text))
            .expect("the scrollbar thumb should be painted at 47 entries");
        assert!(fill_idx < last_row_idx, "the table fill is painted first");

        let masks: Vec<(usize, egui::Rect, &egui::epaint::RectShape)> = flat
            .iter()
            .enumerate()
            .filter_map(|(i, (clip, s))| match s {
                egui::Shape::Rect(r) if r.rect == table && r.stroke.color == palette.background => {
                    Some((i, *clip, r))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            masks.len(),
            1,
            "expected exactly one corner-mask stroke over the table area, got {}",
            masks.len()
        );
        let (mask_idx, clip, mask) = masks[0];
        assert!(
            mask_idx > last_row_idx && mask_idx > thumb_idx,
            "the corner mask ({mask_idx}) must be painted after the last row \
             ({last_row_idx}) and the scrollbar thumb ({thumb_idx})"
        );
        assert_eq!(
            mask.corner_radius,
            egui::CornerRadius::same(CONTAINER_RADIUS)
        );
        assert_eq!(mask.stroke_kind, egui::StrokeKind::Outside);
        let min_width = 0.42 * CONTAINER_RADIUS as f32;
        assert!(
            mask.stroke.width >= min_width,
            "the mask stroke width ({}) should be at least {min_width}",
            mask.stroke.width
        );
        assert!(
            (clip.top() - (table.bottom() - CONTAINER_RADIUS as f32)).abs() <= 0.5,
            "the mask's clip top ({}) should be CONTAINER_RADIUS px above the \
             table's bottom ({})",
            clip.top(),
            table.bottom()
        );
        assert!(
            clip.bottom() >= table.bottom() - 0.5 && clip.bottom() <= table.bottom() + 0.5,
            "the mask's clip bottom ({}) should be the table's bottom ({})",
            clip.bottom(),
            table.bottom()
        );
        assert!(
            clip.x_range().contains(table.left()) && clip.x_range().contains(table.right() - 0.5),
            "the mask's clip {clip:?} should span the table's width {table:?}"
        );
        // T51 code review: the clip must not extend past the table area's
        // left/right edges either - it should sit flush with them, not
        // merely cover them.
        assert!(
            clip.left() >= table.left() - 0.5,
            "the mask's clip left ({}) should not extend past the table's \
             left edge ({})",
            clip.left(),
            table.left()
        );
        assert!(
            clip.right() <= table.right() + 0.5,
            "the mask's clip right ({}) should not extend past the table's \
             right edge ({})",
            clip.right(),
            table.right()
        );

        // Q68 track check, in this same End frame: the scrollbar track is
        // `list_background` and flush with the table's right edge, and the
        // thumb inside it is still `muted_text`.
        let tracks = scrollbar_track_rects(&shapes, &palette);
        assert_eq!(
            tracks.len(),
            1,
            "expected exactly one scrollbar track filled with list_background, got {tracks:?}"
        );
        let track = tracks[0];
        assert!(
            (track.right() - table.right()).abs() <= 0.5,
            "the scrollbar track's right edge ({}) should equal the table area's right edge ({})",
            track.right(),
            table.right()
        );
        let thumbs = rects_filled_with(&shapes, palette.muted_text);
        assert_eq!(
            thumbs.len(),
            1,
            "expected exactly one scrollbar thumb filled with muted_text, got {thumbs:?}"
        );
        assert!(
            track.contains(thumbs[0].center()),
            "the thumb {:?} should sit inside the track {track:?}",
            thumbs[0]
        );
    }

    /// Asserts the T51 row-clip rule (5.6 "Clip the table to its area", Q68)
    /// for one painted frame: every shape painted after the table area's
    /// `list_background` fill and before its corner mask has a clip rect
    /// inside the table area (±0.5 px). Each fill in `must_see` (the cursor
    /// row, stripes) must be present in that range, and each such rect,
    /// intersected with its clip rect, must start no further left than the
    /// table's left edge - 0.5 px and end no further right than its right
    /// edge + 0.5 px.
    fn assert_table_rows_are_clipped(
        shapes: &[egui::epaint::ClippedShape],
        palette: &Palette,
        must_see: &[(&str, egui::Color32)],
        frame: &str,
    ) {
        let flat = flat_shapes(shapes);
        let table_fills: Vec<(usize, egui::Rect)> = flat
            .iter()
            .enumerate()
            .filter_map(|(i, (_, s))| match s {
                egui::Shape::Rect(r)
                    if r.fill == palette.list_background
                        && r.corner_radius == egui::CornerRadius::same(CONTAINER_RADIUS) =>
                {
                    Some((i, r.rect))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            table_fills.len(),
            1,
            "{frame}: expected exactly one table-area fill, got {table_fills:?}"
        );
        let (fill_idx, table) = table_fills[0];
        let mask_idx = flat
            .iter()
            .position(|(_, s)| {
                matches!(s, egui::Shape::Rect(r)
                    if r.rect == table && r.stroke.color == palette.background)
            })
            .expect("the corner mask should be painted");
        assert!(
            fill_idx < mask_idx,
            "{frame}: the table fill precedes the mask"
        );

        let inside = |clip: egui::Rect| {
            clip.left() >= table.left() - 0.5
                && clip.right() <= table.right() + 0.5
                && clip.top() >= table.top() - 0.5
                && clip.bottom() <= table.bottom() + 0.5
        };
        for (i, (clip, shape)) in flat.iter().enumerate() {
            if i <= fill_idx || i >= mask_idx {
                continue;
            }
            assert!(
                inside(*clip),
                "{frame}: shape #{i} ({shape:?}) is clipped to {clip:?}, which is \
                 outside the table area {table:?}"
            );
        }

        for (name, fill) in must_see {
            let mut seen = 0;
            for (i, (clip, shape)) in flat.iter().enumerate() {
                if i <= fill_idx || i >= mask_idx {
                    continue;
                }
                let egui::Shape::Rect(r) = shape else {
                    continue;
                };
                if r.fill != *fill {
                    continue;
                }
                seen += 1;
                let visible = r.rect.intersect(*clip);
                assert!(
                    visible.left() >= table.left() - 0.5 && visible.right() <= table.right() + 0.5,
                    "{frame}: the {name} fill {visible:?} (its rect {:?}, clipped to {clip:?}) \
                     extends past the table area {table:?}",
                    r.rect
                );
            }
            assert!(
                seen > 0,
                "{frame}: expected at least one {name} fill, got none"
            );
        }
    }

    /// T51 (5.6 "Clip the table to its area", Q68; the row clip fix): with
    /// the cursor on the last entry (End) and, in a second frame, the
    /// pointer resting over the visible row above it, every shape painted
    /// between the table area fill and its corner mask is clipped to the
    /// table area. The cursor-row and stripe fills stay inside its left and
    /// right edges in both frames, and (F27/T95) no hover fill is painted in
    /// row f044's band in the hover frame either. Checked for every built-in
    /// theme.
    #[test]
    fn table_rows_are_clipped_to_the_table_area_in_end_and_hover_frames() {
        let (_dir, mut panel) = panel_with_files(46);
        assert_eq!(panel.entries.len(), 47, "sanity: 46 files + '..'");
        panel.cursor = panel.entries.len() - 1;

        for (name, theme) in BUILTIN_THEMES {
            let palette = Palette::from(&theme);
            let hover_fill = crate::ui::palette::visuals_for(&theme)
                .widgets
                .hovered
                .bg_fill;

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
            crate::ui::palette::apply_theme(&ctx, &theme);

            let end_shapes = show_until_scroll_settles(&ctx, &panel, &palette);
            assert_table_rows_are_clipped(
                &end_shapes,
                &palette,
                &[
                    ("cursor-row", palette.cursor_background),
                    ("stripe", palette.list_stripe),
                ],
                &format!("{name}, End frame"),
            );

            // Hover the visible row "f044" (directly above the cursor row
            // "f045"; `sort_entries` puts `f000.txt`..`f045.txt` after `..`).
            let row_rect = text_rect(&end_shapes, "f044").expect("row f044 painted");
            let render = |ctx: &egui::Context, input: egui::RawInput| {
                let mut output = ctx.run_ui(input, |ui| {
                    ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                        let _ = show(
                            ui,
                            &panel,
                            Side::Left,
                            true,
                            false,
                            PanelChrome {
                                search: None,
                                mode: MatchMode::Prefix,
                                drive_selector: DriveSelector::Combo,
                                drives: &[],
                                drive_menu: None,
                                bookmark_menu: None,
                                bookmarks: &[],
                                saved_password_keys: &HashSet::new(),
                                pending: None,
                                shown_path: &panel.path.display().to_string(),
                                path_edit: None,
                                palette: &palette,
                                icons: None,
                                drop_target: false,
                                connecting: None,
                            },
                        );
                    });
                });
                let shapes = std::mem::take(&mut output.shapes);
                output.textures_delta.clear();
                shapes
            };
            // Pass 1 moves the pointer onto the row; pass 2 (no new pointer
            // event) paints the hover tint, as the hover test above does.
            let mut hover_input = windowed_input();
            hover_input
                .events
                .push(egui::Event::PointerMoved(row_rect.center()));
            let _ = render(&ctx, hover_input);
            let hover_shapes = render(&ctx, windowed_input());

            let hovered = rects_filled_with(&hover_shapes, hover_fill);
            assert!(
                !hovered
                    .iter()
                    .any(|r| (r.center().y - row_rect.center().y).abs() <= 3.0),
                "{name}: no rect in row f044's band should be filled with the hover \
                 colour (F27), got {hovered:?}"
            );
            assert_table_rows_are_clipped(
                &hover_shapes,
                &palette,
                &[
                    ("cursor-row", palette.cursor_background),
                    ("stripe", palette.list_stripe),
                ],
                &format!("{name}, hover frame"),
            );
        }
    }

    /// 5.5 "Panel scrollbar": with too few entries to overflow the panel,
    /// `TableBuilder::vscroll(false)` disables vertical scrolling on the
    /// `ScrollArea` it still builds internally, so neither the track nor
    /// the thumb is painted.
    #[test]
    fn scrollbar_track_and_thumb_are_not_painted_without_overflow() {
        let (_dir, panel) = panel_with_files(4);
        assert_eq!(
            panel.entries.len(),
            5,
            "sanity: 4 files + '..' should be 5 entries, well short of a \
             300 px panel's capacity"
        );
        let palette = Palette::from(&LIGHT);
        let ctx = egui::Context::default();
        let shapes = show_until_scroll_settles(&ctx, &panel, &palette);

        assert!(
            rects_filled_with(&shapes, palette.muted_text).is_empty(),
            "a panel with no overflow should not paint a scrollbar thumb"
        );
        assert!(
            scrollbar_track_rects(&shapes, &palette).is_empty(),
            "a panel with no overflow should not paint a scrollbar track \
             either"
        );
    }

    /// 5.5 "Panel scrollbar": the override is set via `ui.visuals_mut()` on
    /// the `StripBuilder` cell's own child `Ui` (the same pattern as the
    /// `selection.bg_fill` override just above it), so it must not leak out.
    /// After `show` returns, both the calling `Ui`'s own
    /// `extreme_bg_color`/`widgets.{inactive,hovered,active}.bg_fill` and
    /// `ctx.style_of(..)`'s must still be `visuals_for(theme)`'s base,
    /// unmodified values (all `widget_background`-derived), not the
    /// scrollbar's `list_background`/`muted_text`. This is T48's counterpart to
    /// T47's `buttons_mode_does_not_leak_the_on_accent_override_out_of_its_
    /// row` above: the same mistake (an app-wide override reaching
    /// unrelated widgets, here every other scrollbar and every `TextEdit`)
    /// would otherwise go unnoticed.
    #[test]
    fn show_does_not_leak_the_scrollbar_override_out_of_the_table() {
        let (_dir, panel) = panel_with_files(46);

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme);

            let mut calling_ui_visuals = None;
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 300.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                    calling_ui_visuals = Some(ui.visuals().clone());
                });
            });
            output.textures_delta.clear();

            let calling_ui_visuals = calling_ui_visuals.expect("show was called");
            assert_eq!(
                calling_ui_visuals.extreme_bg_color, expected.extreme_bg_color,
                "the calling Ui's extreme_bg_color should not be changed by \
                 show's table-scoped scrollbar override, for {theme:?}"
            );
            assert_eq!(
                calling_ui_visuals.widgets.inactive.bg_fill, expected.widgets.inactive.bg_fill,
                "the calling Ui's widgets.inactive.bg_fill should not be \
                 changed by show's table-scoped scrollbar override, for \
                 {theme:?}"
            );
            assert_eq!(
                calling_ui_visuals.widgets.hovered.bg_fill, expected.widgets.hovered.bg_fill,
                "the calling Ui's widgets.hovered.bg_fill should not be \
                 changed by show's table-scoped scrollbar override, for \
                 {theme:?}"
            );
            assert_eq!(
                calling_ui_visuals.widgets.active.bg_fill, expected.widgets.active.bg_fill,
                "the calling Ui's widgets.active.bg_fill should not be \
                 changed by show's table-scoped scrollbar override, for \
                 {theme:?}"
            );

            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                let style = ctx.style_of(ui_theme);
                assert_eq!(
                    style.visuals.extreme_bg_color, expected.extreme_bg_color,
                    "ctx.style_of({ui_theme:?})'s extreme_bg_color should not \
                     be changed by show's table-scoped scrollbar override, \
                     for {theme:?}"
                );
                assert_eq!(
                    style.visuals.widgets.inactive.bg_fill, expected.widgets.inactive.bg_fill,
                    "ctx.style_of({ui_theme:?})'s widgets.inactive.bg_fill \
                     should not be changed by show's table-scoped scrollbar \
                     override, for {theme:?}"
                );
                assert_eq!(
                    style.visuals.widgets.hovered.bg_fill, expected.widgets.hovered.bg_fill,
                    "ctx.style_of({ui_theme:?})'s widgets.hovered.bg_fill \
                     should not be changed by show's table-scoped scrollbar \
                     override, for {theme:?}"
                );
                assert_eq!(
                    style.visuals.widgets.active.bg_fill, expected.widgets.active.bg_fill,
                    "ctx.style_of({ui_theme:?})'s widgets.active.bg_fill \
                     should not be changed by show's table-scoped scrollbar \
                     override, for {theme:?}"
                );
            }
        }
    }

    /// T54 (5.7)'s "Blast radius" rule (the T47/T48 lesson): the drive
    /// combo's `set_list_selection` override is scoped to the popup list's
    /// own `Ui` only, so it must not leak out of `show` either - opens the
    /// popup with a real synthetic click (the same technique
    /// `combo_mode_drive_combo_highlighted_item_uses_on_accent` above
    /// uses), then checks that after `show` returns, both the calling
    /// `Ui`'s own `visuals().selection`/`text_cursor` and
    /// `ctx.style_of(..)`'s (both slots) still equal the base, unmodified
    /// `visuals_for(theme)` values.
    #[cfg(windows)]
    #[test]
    fn show_does_not_leak_the_list_selection_override_out_of_the_drive_combo() {
        let (_dir, panel) = panel_on_drive_c();

        for theme in [&LIGHT, &DARK] {
            let palette = Palette::from(theme);
            let ctx = egui::Context::default();
            crate::ui::palette::apply_theme(&ctx, theme);
            let expected = crate::ui::palette::visuals_for(theme);
            let shown_path = panel.path.display().to_string();
            let saved_password_keys = HashSet::new();

            let chrome = || PanelChrome {
                search: None,
                mode: MatchMode::Prefix,
                drive_selector: DriveSelector::Combo,
                drives: &[],
                drive_menu: None,
                bookmark_menu: None,
                bookmarks: &[],
                saved_password_keys: &saved_password_keys,
                pending: None,
                shown_path: &shown_path,
                path_edit: None,
                palette: &palette,
                icons: None,
                drop_target: false,
                connecting: None,
            };

            let mut input = windowed_input();
            input.time = Some(0.0);

            let mut warm_up = ctx.run_ui(input.clone(), |ui| {
                let _ = show(ui, &panel, Side::Left, true, false, chrome());
            });
            warm_up.textures_delta.clear();
            let mut layout = ctx.run_ui(input.clone(), |ui| {
                let _ = show(ui, &panel, Side::Left, true, false, chrome());
            });
            layout.textures_delta.clear();

            let button_rect = text_rect(&layout.shapes, "C:")
                .expect("the closed combo's own \"C:\" button should be painted");

            let mut click = click_input(button_rect.center());
            click.time = Some(0.0);
            let mut opened = ctx.run_ui(click, |ui| {
                let _ = show(ui, &panel, Side::Left, true, false, chrome());
            });
            opened.textures_delta.clear();

            let mut calling_ui_selection = None;
            let mut calling_ui_text_cursor = None;
            let mut output = ctx.run_ui(input, |ui| {
                let _ = show(ui, &panel, Side::Left, true, false, chrome());
                calling_ui_selection = Some(ui.visuals().selection);
                calling_ui_text_cursor = Some(ui.visuals().text_cursor.clone());
            });
            output.textures_delta.clear();

            assert_eq!(
                calling_ui_selection,
                Some(expected.selection),
                "the calling Ui's selection should not be changed by the \
                 drive combo's scoped override, for {theme:?}"
            );
            assert_eq!(
                calling_ui_text_cursor,
                Some(expected.text_cursor.clone()),
                "the calling Ui's text_cursor should not be changed by the \
                 drive combo's scoped override, for {theme:?}"
            );
            for ui_theme in [egui::Theme::Light, egui::Theme::Dark] {
                let style = ctx.style_of(ui_theme);
                assert_eq!(
                    style.visuals.selection, expected.selection,
                    "ctx.style_of({ui_theme:?})'s selection should not be \
                     changed by the drive combo's scoped override, for {theme:?}"
                );
                assert_eq!(
                    style.visuals.text_cursor, expected.text_cursor,
                    "ctx.style_of({ui_theme:?})'s text_cursor should not be \
                     changed by the drive combo's scoped override, for {theme:?}"
                );
            }
        }
    }

    /// Runs `show` (no icons) through one pass of `ctx`, in the same
    /// 500x300 `Ui` the hover/click tests above and below use, returning
    /// the painted shapes and the [`PanelOutput`]. `textures_delta` is
    /// cleared, as every other test in this module does. The F27 hover
    /// tests below (T95, 5.15) share this instead of each repeating the
    /// same `PanelChrome` boilerplate.
    fn show_plain(
        ctx: &egui::Context,
        input: egui::RawInput,
        panel: &PanelState,
        side: Side,
        active: bool,
        palette: &Palette,
    ) -> (Vec<egui::epaint::ClippedShape>, PanelOutput) {
        let mut out = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                out = Some(show(
                    ui,
                    panel,
                    side,
                    active,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                ));
            });
        });
        let shapes = std::mem::take(&mut output.shapes);
        output.textures_delta.clear();
        (shapes, out.expect("show always returns a PanelOutput"))
    }

    /// F27 (5.15, T95): hovering a panel row paints nothing at all - no
    /// `widgets.hovered.bg_fill` (the base hover tint `egui_extras` painted
    /// before T95) and no T48 scrollbar thumb-hover colour either (the bug
    /// this test's predecessor, `hovering_a_row_keeps_the_base_hover_tint_
    /// not_the_scrollbar_override`, regression-tested: see 2.28 for how the
    /// scrollbar's table-scoped override used to leak into row painting).
    /// SPEC item 27 removes the tint outright instead of just fixing which
    /// colour it used, which is why T52 (`docs/UX_REVIEW.md` finding 6, a
    /// weaker tint) is retired in favour of this. Hovers row index 5 (not
    /// row 0, so it can't be confused with cursor-row/`selection.bg_fill`
    /// styling), for every built-in theme, and checks:
    /// - no rect in row 5's band is filled with either colour;
    /// - row 5's own fills (left of the scrollbar) are exactly the same
    ///   whether or not it is hovered;
    /// - the scrollbar's track and thumb are each still painted exactly
    ///   once (F27.4: hover feedback elsewhere is unaffected);
    /// - a click at the same point still reports `PanelClick::Cursor(5)` -
    ///   the sanity step 5.15 calls for, proving the pointer really was
    ///   over row 5's own clickable area, so the "no tint" assertions
    ///   above aren't passing vacuously because the hover never
    ///   registered.
    ///
    /// `selectable_labels` must be turned off (`main.rs`'s
    /// `eframe::run_native` closure, see `ui/mod.rs`'s
    /// `disabling_selectable_labels_lets_the_row_see_the_click`) for a row's
    /// hover to ever register at all here: with the default style, each
    /// cell's `ui.label(..)` adds its own `Sense::click_and_drag()` text-
    /// selection region on top of the row's own `Sense::CLICK`, and since
    /// it is registered after (so on top of) the row, it - not the row -
    /// wins egui's hit-test, leaving `row.response().hovered()` false no
    /// matter how many passes run. This is the same pointer-hit-testing
    /// quirk `ui/mod.rs`'s `selectable_label_text_can_steal_a_click_from_
    /// its_row` documents for clicks; it affects hover identically.
    #[test]
    fn hovering_a_row_paints_no_hover_tint() {
        let (_dir, mut panel) = panel_with_files(46);
        panel.cursor = 0;

        for (theme_name, theme) in BUILTIN_THEMES {
            let palette = Palette::from(&theme);
            let expected = crate::ui::palette::visuals_for(&theme);
            let scrollbar_hover_color = blend_towards(palette.muted_text, palette.text, 0.3);

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
            crate::ui::palette::apply_theme(&ctx, &theme);

            // Let the scroll-to-cursor animation settle first (same helper
            // the scrollbar geometry tests above use), then find row 5's
            // Name-column text ("f004": entries[0] is ".." and entries[1..]
            // are "f000.txt".."f045.txt" sorted, `fs::listing::
            // sort_entries`; the Name column shows the base name without
            // its extension, F1.4/F1.7) painted rect, before any hover.
            let shapes0 = show_until_scroll_settles(&ctx, &panel, &palette);
            let row_rect = text_rect(&shapes0, "f004").expect("row 5's name painted");
            let scrollbar_left = scrollbar_track_rects(&shapes0, &palette)
                .first()
                .expect("the scrollbar track should be painted before any hover")
                .left();
            let fills_before = row_cell_fills(&shapes0, row_rect.center().y, scrollbar_left);

            let render = |ctx: &egui::Context, input: egui::RawInput| {
                show_plain(ctx, input, &panel, Side::Left, true, &palette)
            };

            // Pass 1: move the pointer onto row 5. `egui_extras` only
            // captures this pass's hover into its own per-row `Ui` data for
            // *next* pass's paint (`TableBody::capture_hover_state`,
            // `table.rs:1231-1238`), so this pass's own output does not yet
            // reflect the hover - see pass 2 below.
            let mut hover_input = windowed_input();
            hover_input
                .events
                .push(egui::Event::PointerMoved(row_rect.center()));
            let _ = render(&ctx, hover_input);

            // Pass 2: no new pointer event, so the pointer stays where pass
            // 1 left it (`PointerState::begin_pass` only overwrites
            // `latest_pos` on an actual `Event::PointerMoved`, as the
            // path-header tooltip tests above also rely on) - this is the
            // pass that would have painted the hover tint before F27.
            let (hover_shapes, _) = render(&ctx, windowed_input());

            let leaked_base = rects_filled_with(&hover_shapes, expected.widgets.hovered.bg_fill)
                .into_iter()
                .filter(|r| (r.center().y - row_rect.center().y).abs() <= 3.0)
                .collect::<Vec<_>>();
            assert!(
                leaked_base.is_empty(),
                "{theme_name}: no rect in row 5's band should be filled with the \
                 base widgets.hovered.bg_fill ({:?}) - F27 removes the row hover \
                 tint entirely, got {leaked_base:?}",
                expected.widgets.hovered.bg_fill
            );
            let leaked_scrollbar = rects_filled_with(&hover_shapes, scrollbar_hover_color)
                .into_iter()
                .filter(|r| (r.center().y - row_rect.center().y).abs() <= 3.0)
                .collect::<Vec<_>>();
            assert!(
                leaked_scrollbar.is_empty(),
                "{theme_name}: no rect in row 5's band should be filled with the \
                 scrollbar's thumb-hover colour ({scrollbar_hover_color:?}) either, \
                 got {leaked_scrollbar:?}"
            );

            let fills_after = row_cell_fills(&hover_shapes, row_rect.center().y, scrollbar_left);
            assert_eq!(
                fills_after, fills_before,
                "{theme_name}: row 5's fills (left of the scrollbar) should be \
                 exactly the same whether or not it is hovered"
            );

            // The scrollbar itself must still show its own T48 track/thumb
            // colours in this same frame - F27 must not disturb hover
            // feedback outside the panel rows (F27.4).
            assert_eq!(
                scrollbar_track_rects(&hover_shapes, &palette).len(),
                1,
                "{theme_name}: the scrollbar track (palette.list_background, \
                 T51/Q68) should still be painted exactly once while row 5 is \
                 hovered"
            );
            assert_eq!(
                rects_filled_with(&hover_shapes, palette.muted_text).len(),
                1,
                "{theme_name}: the scrollbar thumb (palette.muted_text) should \
                 still be painted exactly once while row 5 is hovered"
            );

            // Sanity (5.15): a click at the same point must still move the
            // cursor to row 5, proving the pointer really was over its own
            // clickable area.
            let (_click_shapes, click_out) = render(&ctx, click_input(row_rect.center()));
            assert_eq!(
                click_out.click,
                Some(PanelClick::Cursor(5)),
                "{theme_name}: a click at the same point should report \
                 PanelClick::Cursor(5)"
            );
        }
    }

    /// Two-pass hover (5.15's test seam): moves the pointer to `pos`, then
    /// runs a second pass with no new pointer event so the pointer stays
    /// put - the pass in which `egui_extras` would have painted a row's
    /// hover tint before F27 (T95). Returns that second pass's shapes and
    /// `PanelOutput`.
    fn hover_twice(
        ctx: &egui::Context,
        panel: &PanelState,
        side: Side,
        active: bool,
        palette: &Palette,
        pos: egui::Pos2,
    ) -> (Vec<egui::epaint::ClippedShape>, PanelOutput) {
        let mut hover_input = windowed_input();
        hover_input.events.push(egui::Event::PointerMoved(pos));
        let _ = show_plain(ctx, hover_input, panel, side, active, palette);
        show_plain(ctx, windowed_input(), panel, side, active, palette)
    }

    /// F27 (5.15, T95): hovering the cursor row of the active panel changes
    /// nothing about it. `set_selected`'s `selection.bg_fill` was never
    /// read from hover state even before F27 (2.28), so this nails that
    /// down with a real headless pass instead of just trusting the code
    /// reading: both the row's own fills and its `cursor_text` text colour
    /// are exactly the same whether or not the pointer rests on it.
    #[test]
    fn hovering_the_cursor_row_does_not_change_its_fills_or_cursor_text() {
        let (_dir, mut panel) = panel_with_files(4);
        panel.cursor = 1; // entries[0] is "..", entries[1] is "f000.txt"
                          // (the Name column shows "f000", F1.4/F1.7).
        let palette = test_palette();

        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);

        let (shapes_before, _) =
            show_plain(&ctx, windowed_input(), &panel, Side::Left, true, &palette);
        let row_rect = text_rect(&shapes_before, "f000").expect("cursor row's name painted");
        let fills_before = row_cell_fills(&shapes_before, row_rect.center().y, f32::INFINITY);
        let text_before = text_color(&shapes_before, "f000");
        assert_eq!(
            text_before,
            Some(palette.cursor_text),
            "sanity: the cursor row's text should start as palette.cursor_text"
        );

        let (shapes_after, _) =
            hover_twice(&ctx, &panel, Side::Left, true, &palette, row_rect.center());
        let fills_after = row_cell_fills(&shapes_after, row_rect.center().y, f32::INFINITY);
        assert_eq!(
            fills_after, fills_before,
            "the cursor row's fills should be unchanged by hovering it"
        );
        assert_eq!(
            text_color(&shapes_after, "f000"),
            text_before,
            "the cursor row's cursor_text colour should be unchanged by \
             hovering it"
        );
    }

    /// F27 (5.15, T95): hovering a marked row changes nothing about it
    /// either - its text stays `marked_text` (taking priority over the
    /// hover state, same as it already does over the cursor row's own
    /// colour, F1.12/2.28), and its fills equal the no-hover frame's.
    #[test]
    fn hovering_a_marked_row_keeps_marked_text_and_unchanged_fills() {
        let (_dir, mut panel) = panel_with_files(4);
        let marked_idx = panel
            .entries
            .iter()
            .position(|e| e.name == "f001.txt")
            .expect("f001.txt present");
        panel.toggle_mark_at(marked_idx);
        panel.cursor = 0; // keep the cursor off the marked row.
        let palette = test_palette();

        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);

        let (shapes_before, _) =
            show_plain(&ctx, windowed_input(), &panel, Side::Left, true, &palette);
        let row_rect = text_rect(&shapes_before, "f001").expect("marked row's name painted");
        let fills_before = row_cell_fills(&shapes_before, row_rect.center().y, f32::INFINITY);
        assert_eq!(
            text_color(&shapes_before, "f001"),
            Some(palette.marked_text),
            "sanity: the marked row's text should start as palette.marked_text"
        );

        let (shapes_after, _) =
            hover_twice(&ctx, &panel, Side::Left, true, &palette, row_rect.center());
        assert_eq!(
            text_color(&shapes_after, "f001"),
            Some(palette.marked_text),
            "the marked row's text should stay palette.marked_text once hovered"
        );
        let fills_after = row_cell_fills(&shapes_after, row_rect.center().y, f32::INFINITY);
        assert_eq!(
            fills_after, fills_before,
            "the marked row's fills should be unchanged by hovering it"
        );
    }

    /// F27 (5.15, T95; Q142): hovering a row of the *inactive* panel paints
    /// no hover fill either - the switch in `show`'s `body.rows` closure
    /// does not read `active` at all, so this holds for the inactive panel
    /// exactly as it does for the active one.
    #[test]
    fn hovering_a_row_of_the_inactive_panel_paints_no_hover_fill() {
        let (_dir, mut panel) = panel_with_files(4);
        panel.cursor = 0;
        let palette = test_palette();
        let expected = crate::ui::palette::visuals_for(&LIGHT);

        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        crate::ui::palette::apply_theme(&ctx, &LIGHT);

        let (shapes0, _) = show_plain(&ctx, windowed_input(), &panel, Side::Left, false, &palette);
        let row_rect = text_rect(&shapes0, "f001").expect("row painted in the inactive panel");
        let fills_before = row_cell_fills(&shapes0, row_rect.center().y, f32::INFINITY);

        let (shapes_after, _) =
            hover_twice(&ctx, &panel, Side::Left, false, &palette, row_rect.center());
        let leaked = rects_filled_with(&shapes_after, expected.widgets.hovered.bg_fill)
            .into_iter()
            .filter(|r| (r.center().y - row_rect.center().y).abs() <= 3.0)
            .collect::<Vec<_>>();
        assert!(
            leaked.is_empty(),
            "no rect in the inactive panel's hovered row should be filled \
             with widgets.hovered.bg_fill, got {leaked:?}"
        );
        let fills_after = row_cell_fills(&shapes_after, row_rect.center().y, f32::INFINITY);
        assert_eq!(
            fills_after, fills_before,
            "the inactive panel's hovered row's fills should be unchanged by hovering it"
        );
    }

    // F25 (T84): the icon slot's geometry and its "part of the row, not a
    // widget of its own" click behaviour (5.12 "Name cell", "Test seam").

    use crate::icons::{IconImage, IconKey};
    use crate::ui::icons::test_support::{FakeDriveFactory, FakeIconProvider};

    fn click_input_at(pos: egui::Pos2, time: f64) -> egui::RawInput {
        let mut input = click_input(pos);
        input.time = Some(time);
        input
    }

    /// Runs `show` (with `cache` wired in) through one pass of `ctx`,
    /// returning the painted shapes and the [`PanelOutput`]. `textures_delta`
    /// is cleared, as every other test in this module does.
    fn show_with_icons(
        ctx: &egui::Context,
        input: egui::RawInput,
        panel: &PanelState,
        side: Side,
        active: bool,
        cache: &mut IconCache,
        palette: &Palette,
    ) -> (Vec<egui::epaint::ClippedShape>, PanelOutput) {
        let mut out = None;
        let mut output = ctx.run_ui(input, |ui| {
            ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                out = Some(show(
                    ui,
                    panel,
                    side,
                    active,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette,
                        icons: Some(cache),
                        drop_target: false,
                        connecting: None,
                    },
                ));
            });
        });
        output.textures_delta.clear();
        (
            output.shapes,
            out.expect("show must always return an output"),
        )
    }

    /// Renders `panel` with `cache` repeatedly until every request `show`
    /// made has been answered (5.12 "Test seam": "run frames until
    /// `!icons.waiting()`, with a deadline"), returning the final pass's
    /// shapes.
    fn render_until_icons_ready(
        ctx: &egui::Context,
        panel: &PanelState,
        cache: &mut IconCache,
        palette: &Palette,
    ) -> Vec<egui::epaint::ClippedShape> {
        let start = Instant::now();
        loop {
            let (_shapes, _out) = show_with_icons(
                ctx,
                windowed_input(),
                panel,
                Side::Left,
                true,
                cache,
                palette,
            );
            cache.poll(ctx);
            if !cache.waiting() {
                // `show` just above already asked for every key this pass
                // needs, but it asked *before* the `poll` right above it
                // could have turned this pass's own answers into textures -
                // so `shapes` here can still be one pass stale (textureless)
                // for a key that arrived exactly now. One more pass, with
                // nothing left to wait for, is guaranteed fully painted.
                let (final_shapes, _out) = show_with_icons(
                    ctx,
                    windowed_input(),
                    panel,
                    Side::Left,
                    true,
                    cache,
                    palette,
                );
                return final_shapes;
            }
            if start.elapsed() > Duration::from_secs(5) {
                panic!("icon cache did not answer within 5s");
            }
            std::thread::yield_now();
        }
    }

    /// Every `Shape::Mesh` among `shapes` (walking into `Shape::Vec`
    /// nesting) - what `ui.painter().image(..)` paints the icon slot with
    /// (`egui::Shape::image` builds a textured quad `Mesh`, 5.12 "Name
    /// cell") - as its bounds, which for a single-quad mesh built from
    /// `add_rect_with_uv(rect, ..)` are exactly `rect` itself.
    fn mesh_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Mesh(_) => out.push(shape.visual_bounding_rect()),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The only painted icon mesh among `shapes` - for scenes with exactly
    /// one answered icon.
    fn only_mesh_rect(shapes: &[egui::epaint::ClippedShape]) -> egui::Rect {
        let rects = mesh_rects(shapes);
        assert_eq!(
            rects.len(),
            1,
            "expected exactly one painted icon mesh, got {rects:?}"
        );
        rects[0]
    }

    /// The one painted icon mesh whose vertical centre falls inside `row`
    /// (for scenes with more than one row's icon painted, e.g. every file
    /// sharing the same extension key) - the same "find the shape near this
    /// row's own rect" approach the cell-text lookup in
    /// `table_row_text_is_vertically_centered_in_its_row` already uses.
    fn mesh_rect_in_row(shapes: &[egui::epaint::ClippedShape], row: egui::Rect) -> egui::Rect {
        let matches: Vec<egui::Rect> = mesh_rects(shapes)
            .into_iter()
            .filter(|r| row.top() <= r.center().y && r.center().y <= row.bottom())
            .collect();
        assert_eq!(
            matches.len(),
            1,
            "expected exactly one painted icon mesh inside row {row:?}, got {matches:?}"
        );
        matches[0]
    }

    /// F25.1/F25.6: the icon slot's painted rect lies inside its own row's
    /// rect, is at most the row height tall, and sits to the left of the
    /// name text with the cell's own item spacing between them - checked
    /// from the actual painted geometry (the row's stripe fill, the name
    /// text and the icon's mesh), not just the code that builds them.
    #[test]
    fn icon_slot_is_inside_its_row_left_of_the_name_text_and_at_most_row_height() {
        let (_dir, mut panel) = panel_with_files(3);
        panel.cursor = 0; // keep the cursor off row 2 (`f001`), as the
                          // similarly-shaped `table_row_text_is_vertically_centered_in_its_row`
                          // test above does, so the striped fill (not the cursor fill) finds
                          // the row.
        let entry = panel
            .entries
            .iter()
            .find(|e| e.display_name() == "f001")
            .expect("f001 present")
            .clone();

        let mut images = HashMap::new();
        images.insert(
            crate::icons::icon_key(&entry),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let stripe = egui::Color32::from_rgb(0x12, 0x34, 0x56);
        ctx.global_style_mut(|style| style.visuals.faint_bg_color = stripe);
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        let palette = Palette::from(&LIGHT);

        let shapes = render_until_icons_ready(&ctx, &panel, &mut cache, &palette);

        let name_rect = text_rect(&shapes, "f001").expect("name text painted");
        let row = flat_shapes(&shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Rect(r) if r.fill == stripe && r.rect.contains(name_rect.center()) => {
                    Some(r.rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("the striped row's rect around the name text");

        let icon_rect = mesh_rect_in_row(&shapes, row);

        let row_height = ui_text_style_height(&ctx) + ROW_PADDING;
        assert!(
            icon_rect.height() <= row_height + 0.5,
            "icon slot {icon_rect:?} must be at most the row height \
             ({row_height}) tall"
        );
        assert!(
            (icon_rect.width() - icon_rect.height()).abs() <= 0.5,
            "icon slot {icon_rect:?} must be square"
        );
        assert!(
            row.top() - 0.5 <= icon_rect.top() && icon_rect.bottom() <= row.bottom() + 0.5,
            "icon slot {icon_rect:?} must lie inside its row's own rect {row:?}"
        );
        assert!(
            icon_rect.right() <= name_rect.left() + 0.5,
            "icon slot {icon_rect:?} must sit to the left of the name text \
             {name_rect:?}"
        );
    }

    /// The `TextStyle::Body` line height, measured the same way `show`
    /// itself measures `row_height` (minus `ROW_PADDING`, added by the
    /// caller) - a real `Ui` is needed for font metrics, so this opens one
    /// headless, throwaway pass just to read it.
    fn ui_text_style_height(ctx: &egui::Context) -> f32 {
        let mut height = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            height = ui.text_style_height(&TextStyle::Body);
        });
        output.textures_delta.clear();
        height
    }

    /// F25.6/Q3: the icon slot has no click behaviour of its own - it is
    /// just part of the row's existing clickable area. A first click on the
    /// slot moves the cursor there (same as a plain click anywhere else on
    /// the row), and a quick second click on the same spot (a real
    /// double-click, via `egui`'s own click-timing - not a synthetic
    /// `PanelClick`) on a *directory* row's slot opens it, same as a
    /// double-click anywhere else on that row.
    #[test]
    fn click_and_double_click_on_the_icon_slot_act_like_the_rest_of_the_row() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let sub_idx = panel
            .entries
            .iter()
            .position(|e| e.name == "sub")
            .expect("sub is in the listing");

        // Only `Folder` (the `sub` row) has a scripted answer - `..` is
        // `Parent`, left unanswered, so it paints no icon and so no stray
        // mesh - which makes the "only one mesh" lookup below unambiguous.
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([9, 9, 9]));
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        let palette = Palette::from(&LIGHT);

        let shapes = render_until_icons_ready(&ctx, &panel, &mut cache, &palette);
        let icon_rect = only_mesh_rect(&shapes);
        let pos = icon_rect.center();

        let start_time = ctx.input(|i| i.time);
        let (_shapes, out1) = show_with_icons(
            &ctx,
            click_input_at(pos, start_time),
            &panel,
            Side::Left,
            true,
            &mut cache,
            &palette,
        );
        assert_eq!(
            out1.click,
            Some(PanelClick::Cursor(sub_idx)),
            "a (first) click on the icon slot should move the cursor there, \
             exactly as a click anywhere else on the row would"
        );

        // Well inside `max_double_click_delay` (0.3s, egui's default).
        let (_shapes, out2) = show_with_icons(
            &ctx,
            click_input_at(pos, start_time + 0.1),
            &panel,
            Side::Left,
            true,
            &mut cache,
            &palette,
        );
        assert_eq!(
            out2.click,
            Some(PanelClick::Open(sub_idx)),
            "a quick second click on the same spot (a real double-click) on \
             a directory row's icon slot should open it, exactly as a \
             double-click anywhere else on the row would"
        );
    }

    /// The painted icon mesh inside `row` (via [`mesh_rect_in_row`]), paired
    /// with its own `texture_id` - for F28/F25 cross-checks where several
    /// rows each have their own, distinct icon key.
    fn mesh_texture_id_in_row(
        shapes: &[egui::epaint::ClippedShape],
        row: egui::Rect,
    ) -> egui::TextureId {
        fn walk(shape: &egui::Shape, row: egui::Rect, out: &mut Vec<egui::TextureId>) {
            match shape {
                egui::Shape::Mesh(mesh) => {
                    let bounds = mesh.calc_bounds();
                    if row.top() <= bounds.center().y && bounds.center().y <= row.bottom() {
                        out.push(mesh.texture_id);
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, row, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, row, &mut out);
        }
        assert_eq!(
            out.len(),
            1,
            "expected exactly one painted icon mesh inside row {row:?}, got {out:?}"
        );
        out[0]
    }

    /// F28.6/F25/F26: icons are keyed by each row's own `Entry` (its kind
    /// and extension, `icons::icon_key`), never by row index - so a sorted
    /// listing's icons must still line up with the correct rows once the
    /// order reverses them. A real directory (`subdir`) and two real files
    /// with distinct extensions (`a.aaa`, `b.bbb`) are listed at Name
    /// descending, which (F28.3: `[..]`, then directories, then files,
    /// each group reversed) swaps `a.aaa` and `b.bbb`'s rows relative to
    /// Name ascending while leaving the lone directory where it is - and
    /// each row's painted icon mesh must still be the texture for *that*
    /// row's own entry (checked by `IconCache::get`'s own texture id for
    /// each key, not merely "some icon is painted somewhere").
    #[test]
    fn sorting_keeps_each_rows_icon_matched_to_its_own_entry_not_its_row_index() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("subdir")).unwrap();
        std::fs::write(dir.path().join("a.aaa"), b"x").unwrap();
        std::fs::write(dir.path().join("b.bbb"), b"x").unwrap();
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.set_sort_order(SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Descending,
        });
        // Sanity: the files are genuinely swapped relative to Name
        // ascending order ('subdir' first either way, as a directory).
        let names: Vec<&str> = panel.entries.iter().map(|e| e.display_name()).collect();
        assert_eq!(
            names,
            vec!["..", "subdir", "b", "a"],
            "sanity: Name descending should list the directory first, then \
             the files in reverse name order"
        );

        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([9, 9, 9]));
        images.insert(
            IconKey::File("aaa".to_string()),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        images.insert(
            IconKey::File("bbb".to_string()),
            FakeIconProvider::solid_color([40, 50, 60]),
        );
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        let palette = Palette::from(&LIGHT);

        let shapes = render_until_icons_ready(&ctx, &panel, &mut cache, &palette);

        let subdir_row = text_rect(&shapes, "[subdir]").expect("'[subdir]' row painted");
        let b_row = text_rect(&shapes, "b").expect("'b' row painted");
        let a_row = text_rect(&shapes, "a").expect("'a' row painted");

        let subdir_icon = mesh_texture_id_in_row(&shapes, subdir_row);
        let b_icon = mesh_texture_id_in_row(&shapes, b_row);
        let a_icon = mesh_texture_id_in_row(&shapes, a_row);

        let folder_id = cache.get(&IconKey::Folder).expect("folder icon ready");
        let aaa_id = cache
            .get(&IconKey::File("aaa".to_string()))
            .expect("'aaa' icon ready");
        let bbb_id = cache
            .get(&IconKey::File("bbb".to_string()))
            .expect("'bbb' icon ready");

        assert_eq!(
            subdir_icon, folder_id,
            "the directory's row must show the folder icon"
        );
        assert_eq!(
            b_icon, bbb_id,
            "'b.bbb' (now above 'a.aaa' after the Name-descending re-sort) \
             must show *its own* '.bbb' icon, not '.aaa's"
        );
        assert_eq!(
            a_icon, aaa_id,
            "'a.aaa' (now below 'b.bbb') must show *its own* '.aaa' icon, \
             not '.bbb's"
        );
        assert_ne!(
            b_icon, a_icon,
            "sanity: the two files' icons must actually differ"
        );
    }

    /// F27 (5.15, T95; F25.6): with icons on, hovering the pointer exactly
    /// on row 5's icon slot paints no hover fill either - the slot's own
    /// `Sense::hover()` (5.12 "Name cell") never painted anything for hover
    /// to begin with, and the row's own `set_hovered(false)` (5.15) still
    /// turns off its cells' fill even when the pointer sits on the slot
    /// rather than elsewhere in the row. A click on the slot still reports
    /// `PanelClick::Cursor(5)` (F25.6/Q3), unaffected by F27.
    #[test]
    fn hovering_the_icon_slot_paints_no_hover_fill_and_click_still_works() {
        let (_dir, panel) = panel_with_files(46);
        let entry = panel
            .entries
            .iter()
            .find(|e| e.name == "f004.txt")
            .expect("f004.txt present (row 5, entries[0] is '..')")
            .clone();

        let mut images = HashMap::new();
        images.insert(icon_key(&entry), FakeIconProvider::solid_color([7, 7, 7]));
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.interaction.selectable_labels = false);
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        let palette = Palette::from(&LIGHT);
        let expected = crate::ui::palette::visuals_for(&LIGHT);

        let shapes0 = render_until_icons_ready(&ctx, &panel, &mut cache, &palette);
        let row_rect = text_rect(&shapes0, "f004").expect("row 5's name painted");
        // Every `.txt` file shares `icon_key`'s extension-only key (F25.2),
        // so more than one row's icon mesh is painted here - `mesh_rect_in_
        // row`, not `only_mesh_rect`, finds row 5's own one.
        let icon_rect = mesh_rect_in_row(&shapes0, row_rect);

        // Two-pass hover (5.15's test seam), pointer on the icon slot
        // itself rather than the row generally.
        let mut hover_input = windowed_input();
        hover_input
            .events
            .push(egui::Event::PointerMoved(icon_rect.center()));
        let _ = show_with_icons(
            &ctx,
            hover_input,
            &panel,
            Side::Left,
            true,
            &mut cache,
            &palette,
        );
        let (hover_shapes, _) = show_with_icons(
            &ctx,
            windowed_input(),
            &panel,
            Side::Left,
            true,
            &mut cache,
            &palette,
        );

        let leaked = rects_filled_with(&hover_shapes, expected.widgets.hovered.bg_fill)
            .into_iter()
            .filter(|r| (r.center().y - row_rect.center().y).abs() <= 3.0)
            .collect::<Vec<_>>();
        assert!(
            leaked.is_empty(),
            "no rect in row 5's band should be filled with \
             widgets.hovered.bg_fill while the pointer is on its icon slot, \
             got {leaked:?}"
        );

        let (_click_shapes, click_out) = show_with_icons(
            &ctx,
            click_input(icon_rect.center()),
            &panel,
            Side::Left,
            true,
            &mut cache,
            &palette,
        );
        assert_eq!(
            click_out.click,
            Some(PanelClick::Cursor(5)),
            "a click on row 5's icon slot should still report \
             PanelClick::Cursor(5)"
        );
    }

    /// F25.1: "When icons are off, there is no slot, and the Name cell is
    /// exactly as before F25", and (genuinely on) "the text starts after the
    /// slot". Checked by comparing a real icons-*off* pass (`icons: None`)
    /// against a real icons-*on* pass (a real `IconCache` backed by a
    /// [`FakeIconProvider`] that actually answers `f000.txt`'s key, settled
    /// with `render_until_icons_ready` until the icon has actually arrived
    /// and been painted, and proven genuinely on by asserting a mesh IS
    /// painted): with icons off, no mesh is painted and the name text starts
    /// exactly where the slot's own left edge sits when icons are on (i.e.
    /// at the Name cell's own left edge, F25.1's "exactly as before F25");
    /// with icons genuinely on, the slot is painted there instead and the
    /// name text is pushed right to just after it.
    ///
    /// This test used to compare `icons: None` against `Some(IconCache::
    /// disabled())` - both "off" states (`IconCache::new` turns a provider
    /// whose `shows_icons()` is `false` into exactly `disabled()` again,
    /// 5.12 "Cache and thread"), so it compared one icons-off state against
    /// another and could never fail no matter what the real icons-on code
    /// did (the same bug `icons_off_paints_no_image_and_leaves_every_f19_7_
    /// rect_unchanged` in `src/ui/mod.rs` had, and was fixed the same way
    /// there). Asserting the name text's x is *identical* between a
    /// genuinely-off and a genuinely-on pass would be the wrong fix: F25.1
    /// is explicit that, on, "the text starts after the slot", so the name
    /// text is supposed to move right by the slot's width plus the cell's
    /// item spacing - which this test now asserts directly, instead of
    /// asserting the two are equal.
    #[test]
    fn icons_off_paints_no_image_and_on_shifts_the_name_text_after_the_slot() {
        let (_dir, panel) = panel_with_files(1);
        let palette = Palette::from(&LIGHT);

        let ctx_off = egui::Context::default();
        let shapes_off = show_until_scroll_settles(&ctx_off, &panel, &palette);
        let has_mesh_off = flat_shapes(&shapes_off)
            .iter()
            .any(|(_, s)| matches!(s, egui::Shape::Mesh(_)));
        assert!(!has_mesh_off, "icons: None: no icon mesh must be painted");
        let name_off = text_rect(&shapes_off, "f000").expect("name painted (icons off)");

        let mut images = HashMap::new();
        images.insert(
            IconKey::File("txt".to_string()),
            FakeIconProvider::solid_color([9, 9, 9]),
        );
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx_on = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx_on);
        let shapes_on = render_until_icons_ready(&ctx_on, &panel, &mut cache, &palette);
        let icon_rect = only_mesh_rect(&shapes_on);
        let name_on = text_rect(&shapes_on, "f000").expect("name painted (icons on)");

        assert!(
            (icon_rect.left() - name_off.left()).abs() <= 0.5,
            "the slot's own left edge ({}), with icons genuinely on, should \
             sit exactly where the name text starts with icons off ({}) - \
             the Name cell's own left edge is unchanged by F25.1",
            icon_rect.left(),
            name_off.left()
        );
        assert!(
            icon_rect.right() <= name_on.left() + 0.5,
            "the slot {icon_rect:?} must sit to the left of the name text \
             {name_on:?}"
        );
        assert!(
            name_on.left() > name_off.left() + icon_rect.width() - 0.5,
            "with icons genuinely on, the name text ({}) must start after \
             the slot, strictly to the right of where it starts with icons \
             off ({}) by at least the slot's own width ({})",
            name_on.left(),
            name_off.left(),
            icon_rect.width()
        );
    }

    // F26 (T92): drive icons in the drive buttons, the combo and the drive
    // menu - the F26.11 examples not already covered by T91 (which tested
    // the cache/threading/retain mechanics directly; these are about
    // rendering). A fresh `IconCache` (file icons on, via an empty F25
    // fake, plus a fake per-drive provider via `FakeDriveFactory`) is built
    // directly, the same seam `ui/mod.rs`'s own F26 tests use one level up.

    #[cfg(windows)]
    fn drive_key_for(letter: char) -> IconKey {
        IconKey::Drive(format!("{letter}:\\"))
    }

    /// A cache with file icons on (an empty F25 fake - this section never
    /// looks up a file key, only drive keys) and a fake per-drive provider
    /// installed via `FakeDriveFactory`, whose shared call log the caller
    /// can still inspect through the second return value.
    fn drive_icon_cache(
        ctx: &egui::Context,
        images: HashMap<IconKey, IconImage>,
    ) -> (IconCache, std::sync::Arc<std::sync::Mutex<Vec<IconKey>>>) {
        let (make, calls, _factory_calls, _gate) = FakeDriveFactory::build(images, None);
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), ctx);
        cache.set_drive_provider(make);
        assert!(
            cache.shows_drive_icons(),
            "sanity: drive icons should be on"
        );
        (cache, calls)
    }

    /// `drive_slot_side`/`icon_spacing`, measured from a real `Ui` the same
    /// way the production code reads them, for tests that need to predict
    /// exact pixel geometry rather than just compare two renders.
    #[cfg(windows)]
    fn measure_drive_slot_geometry(ctx: &egui::Context) -> (f32, f32) {
        let mut side = 0.0;
        let mut gap = 0.0;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            side = drive_slot_side(ui);
            gap = ui.spacing().icon_spacing;
        });
        out.textures_delta.clear();
        (side, gap)
    }

    /// `drive_slot_side`'s formula (5.13: `ICON_SIZE.min(interact_size.y -
    /// 2 * button_padding.y)`) has no floor at zero. A `button_padding.y`
    /// over half of `interact_size.y` - unrealistic at the defaults (1 vs.
    /// 18), but not something either value's own type rules out, and
    /// `Style::spacing` is user/theme-reachable - drives the subtraction
    /// negative, so `drive_slot_side` returns a negative side rather than
    /// clamping to `0.0`. This is not a T92 acceptance criterion (F26.1 only
    /// specifies the normal, non-pathological case), so this test does not
    /// gate PASS/FAIL on the missing floor; it pins down today's actual
    /// behaviour (no panic, no NaN) so a future change to either
    /// `drive_slot_side` or `drive_entry`/`Atom::custom`'s own handling of a
    /// negative size is a deliberate, visible change rather than a silent
    /// one. See the task report for why a defensive floor was not added
    /// here (a tester may only touch test files).
    #[test]
    fn drive_slot_side_can_go_negative_with_pathological_button_padding_and_drive_entry_does_not_panic_or_produce_nan(
    ) {
        let ctx = egui::Context::default();
        let mut side = 0.0;
        let mut out = ctx.run_ui(Default::default(), |ui| {
            ui.spacing_mut().button_padding.y = 30.0;
            side = drive_slot_side(ui);
        });
        out.textures_delta.clear();
        assert!(
            side < 0.0,
            "button_padding.y (30.0) over half of the default \
             interact_size.y (18.0) should drive drive_slot_side negative \
             with today's formula (no floor at 0.0): got {side}"
        );

        // Driving it through drive_entry/paint_icon must not panic, and must
        // not produce a NaN response rect (which would poison every rect
        // comparison/layout downstream of it).
        let (mut cache, _calls) = drive_icon_cache(&ctx, HashMap::new());
        let mut response_rect = None;
        let mut out2 = ctx.run_ui(windowed_input(), |ui| {
            ui.spacing_mut().button_padding.y = 30.0;
            let response = drive_entry(
                ui,
                false,
                Some(&PathBuf::from(r"C:\")),
                "C:".to_string(),
                Some(&mut cache),
            );
            response_rect = Some(response.rect);
        });
        out2.textures_delta.clear();
        let rect = response_rect.expect("drive_entry should return a response");
        assert!(
            rect.is_finite(),
            "drive_entry's response rect must stay finite (no NaN/infinity) \
             even with a negative slot side: {rect:?}"
        );
    }

    /// Every painted rect (`Shape::Text`, walking into `Shape::Vec` nesting)
    /// whose text is exactly `text`, in paint order - the F26 analogue of
    /// `text_rect` above (which only returns the first), needed once the
    /// same label (e.g. `"C:"`) can be painted by more than one widget at
    /// once (the closed combo and its own open list).
    #[cfg(windows)]
    fn text_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Rect> {
        fn walk(shape: &egui::Shape, text: &str, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    out.push(egui::Rect::from_min_size(
                        text_shape.pos,
                        text_shape.galley.size(),
                    ));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, text, &mut out);
        }
        out
    }

    /// Every painted icon mesh's own 2D centre, bounds and texture id
    /// (`Shape::Mesh`, walking into `Shape::Vec` nesting) - the F26 analogue
    /// of `mesh_rects`/`mesh_rect_in_row` above, which only need a *row*'s
    /// y-range because the Name column has one slot per row; several drive
    /// widgets (buttons, combo list items, menu entries) can share a row's
    /// y-range, so these are told apart by their full 2D position instead.
    #[cfg(windows)]
    fn drive_mesh_centers(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Pos2, egui::Rect, egui::TextureId)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Pos2, egui::Rect, egui::TextureId)>) {
            match shape {
                egui::Shape::Mesh(mesh) => {
                    let bounds = mesh.calc_bounds();
                    out.push((bounds.center(), bounds, mesh.texture_id));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// The painted icon mesh (its own bounds and texture id) whose centre is
    /// closest to `near` - for scenes with more than one slot painted at a
    /// similar height (several drive buttons/list items/menu entries in a
    /// row or column).
    #[cfg(windows)]
    fn nearest_drive_mesh(
        shapes: &[egui::epaint::ClippedShape],
        near: egui::Pos2,
    ) -> Option<(egui::Rect, egui::TextureId)> {
        drive_mesh_centers(shapes)
            .into_iter()
            .min_by(|a, b| a.0.distance(near).total_cmp(&b.0.distance(near)))
            .map(|(_, rect, id)| (rect, id))
    }

    /// Renders one pass via `pass` (building the drive widget(s) under test,
    /// with `cache` wired in), waits for every lookup that pass started to
    /// answer - polling only, never sleeping a fixed time (5.13 "Test
    /// seam") - then renders one final pass and returns its shapes plus the
    /// first-pixel colour of every texture any pass uploaded (the same
    /// `textures_delta.set` walk `ui/mod.rs`'s own `settle_icons` uses).
    /// Simpler than the F25 Name-cell's own `render_until_icons_ready`
    /// above, which has to re-render on every loop pass because a newly-
    /// scrolled-into-view row might not have been requested yet - every
    /// drive widget here is drawn in full on every single pass, so one
    /// render already starts every lookup the scene needs.
    #[cfg(windows)]
    fn settle_drive_icons(
        ctx: &egui::Context,
        cache: &mut IconCache,
        mut pass: impl FnMut(&egui::Context, &mut IconCache) -> egui::FullOutput,
    ) -> (
        Vec<egui::epaint::ClippedShape>,
        HashMap<egui::TextureId, egui::Color32>,
    ) {
        let mut colors = HashMap::new();
        fn record(out: &egui::FullOutput, colors: &mut HashMap<egui::TextureId, egui::Color32>) {
            for (id, deltas) in &out.textures_delta.set {
                for delta in deltas {
                    let egui::epaint::ImageData::Color(image) = &delta.image;
                    if let Some(&pixel) = image.pixels.first() {
                        colors.insert(*id, pixel);
                    }
                }
            }
        }
        // A warm-up pass: a widget built inside an `egui::Area` with its own
        // "first ever appearance is a sizing pass" quirk (the drive menu's
        // own popup, 5.8; the open combo list, 2.26) is invisible - and so
        // asks for nothing - on the very first external pass after it
        // opens; only the *next* pass actually draws (and so requests) its
        // content. Harmless for widgets with no such `Area` (the buttons
        // row, the closed combo's own slot), which paint identically on
        // every pass.
        let mut warm_up = pass(ctx, cache);
        record(&warm_up, &mut colors);
        warm_up.textures_delta.clear();

        let mut first = pass(ctx, cache);
        record(&first, &mut colors);
        first.textures_delta.clear();
        let start = Instant::now();
        while cache.waiting() {
            if start.elapsed() > Duration::from_secs(5) {
                panic!("drive icon cache did not answer within 5s");
            }
            cache.poll(ctx);
            std::thread::yield_now();
        }
        let mut final_out = pass(ctx, cache);
        record(&final_out, &mut colors);
        final_out.textures_delta.clear();
        (final_out.shapes, colors)
    }

    /// F26.11: buttons mode, with a fake per-drive provider - each button's
    /// slot shows its own drive's colour, and the selected drive's (`C:`)
    /// icon is painted on the `accent` fill (same visual treatment F18.2
    /// already gives its label, F26.7).
    #[cfg(windows)]
    #[test]
    fn buttons_mode_each_slot_shows_its_drives_colour_and_selected_is_on_accent() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![
            PathBuf::from(r"C:\"),
            PathBuf::from(r"D:\"),
            PathBuf::from(r"E:\"),
        ];
        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        images.insert(
            drive_key_for('D'),
            FakeIconProvider::solid_color([40, 50, 60]),
        );
        images.insert(
            drive_key_for('E'),
            FakeIconProvider::solid_color([70, 80, 90]),
        );

        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let (mut cache, _calls) = drive_icon_cache(&ctx, images);
        let palette = Palette::from(&LIGHT);
        let shown_path = panel.path.display().to_string();

        let mut expected_fill = egui::Color32::TRANSPARENT;
        let (shapes, colors) = settle_drive_icons(&ctx, &mut cache, |ctx, cache| {
            ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &drives,
                    &palette,
                    &shown_path,
                    None,
                    Some(cache),
                );
                expected_fill = ui.visuals().selection.bg_fill;
            })
        });

        for (letter, rgb) in [
            ('C', [10u8, 20, 30]),
            ('D', [40, 50, 60]),
            ('E', [70, 80, 90]),
        ] {
            let label = format!("{letter}:");
            let text =
                text_rect(&shapes, &label).unwrap_or_else(|| panic!("{label} should be painted"));
            let (_, id) =
                nearest_drive_mesh(&shapes, egui::pos2(text.left() - 4.0, text.center().y))
                    .unwrap_or_else(|| panic!("{label}'s icon slot should be painted"));
            let actual = colors
                .get(&id)
                .unwrap_or_else(|| panic!("{label}'s icon texture's colour was never recorded"));
            assert_eq!(
                *actual,
                egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                "{label}'s slot should show its own drive's colour"
            );
        }

        let c_text = text_rect(&shapes, "C:").expect("C: painted");
        let (c_fill, c_fill_color) =
            tightest_containing_rect(&shapes, c_text).expect("C:'s button frame");
        assert_eq!(
            c_fill_color, expected_fill,
            "C: (the panel's current drive) should still be drawn selected \
             (F18.2) with drive icons on"
        );
        let (c_mesh, _) =
            nearest_drive_mesh(&shapes, egui::pos2(c_text.left() - 4.0, c_text.center().y))
                .expect("C:'s icon mesh");
        assert!(
            c_fill.contains_rect(c_mesh),
            "C:'s icon {c_mesh:?} should be drawn on its selected button's \
             own accent fill {c_fill:?} (F26.7)"
        );
    }

    /// F26.8/Q123: a drive button's height is unchanged by drive icons, and
    /// its width grows by exactly `drive_slot_side` + `icon_spacing` - the
    /// one deliberate exception to F19.7.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_height_is_unchanged_and_width_grows_by_the_slot_plus_gap() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx_off = egui::Context::default();
        let mut off = ctx_off.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
                &shown_path,
                None,
                None,
            );
        });
        let c_text_off = text_rect(&off.shapes, "C:").expect("C: painted (off)");
        let (c_frame_off, _) =
            tightest_containing_rect(&off.shapes, c_text_off).expect("C:'s frame (off)");
        off.textures_delta.clear();

        let ctx_on = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx_on, HashMap::new());
        let mut on = ctx_on.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        let c_text_on = text_rect(&on.shapes, "C:").expect("C: painted (on)");
        let (c_frame_on, _) =
            tightest_containing_rect(&on.shapes, c_text_on).expect("C:'s frame (on)");
        on.textures_delta.clear();

        let (side, gap) = measure_drive_slot_geometry(&ctx_on);

        assert!(
            (c_frame_on.height() - c_frame_off.height()).abs() <= 0.5,
            "a drive button's height must be unchanged by drive icons: \
             off {c_frame_off:?}, on {c_frame_on:?}"
        );
        assert!(
            (c_frame_on.width() - (c_frame_off.width() + side + gap)).abs() <= 0.5,
            "a drive button's width must grow by exactly side ({side}) + \
             icon_spacing ({gap}): off {c_frame_off:?}, on {c_frame_on:?}"
        );
    }

    /// F18.3/F26.7: a click on `D:`'s icon slot is a click on that button,
    /// same as a click anywhere else on it.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_click_on_drives_icon_slot_reports_that_drive() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let mut images = HashMap::new();
        images.insert(
            drive_key_for('D'),
            FakeIconProvider::solid_color([40, 50, 60]),
        );

        let ctx = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx, images);

        let (shapes, _colors) = settle_drive_icons(&ctx, &mut cache, |ctx, cache| {
            ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    &drives,
                    &palette,
                    &shown_path,
                    None,
                    Some(cache),
                );
            })
        });

        let d_text = text_rect(&shapes, "D:").expect("D: painted");
        let (slot_rect, _id) =
            nearest_drive_mesh(&shapes, egui::pos2(d_text.left() - 4.0, d_text.center().y))
                .expect("D:'s icon slot should be painted");

        let mut drive_selected = None;
        let mut out = ctx.run_ui(click_input(slot_rect.center()), |ui| {
            drive_selected = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            )
            .drive_selected;
        });
        out.textures_delta.clear();

        assert_eq!(
            drive_selected,
            Some(PathBuf::from(r"D:\")),
            "clicking D:'s icon slot should report D:\\, same as clicking \
             anywhere else on that button (F26.7)"
        );
    }

    /// F26.8/Q123: unlike the drive buttons, the closed combo's own rect is
    /// identical whether drive icons are on or off - it already has enough
    /// unused width (2.26's `max(text + 18, 92)`).
    #[cfg(windows)]
    #[test]
    fn combo_mode_closed_rect_is_identical_with_drive_icons_on_and_off() {
        let (_dir, panel) = panel_on_drive_c();
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx_off = egui::Context::default();
        let mut selector_off = egui::Rect::NOTHING;
        let mut off = ctx_off.run_ui(windowed_input(), |ui| {
            selector_off = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                None,
            )
            .selector_rect;
        });
        off.textures_delta.clear();

        let ctx_on = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx_on, HashMap::new());
        let mut selector_on = egui::Rect::NOTHING;
        let mut on = ctx_on.run_ui(windowed_input(), |ui| {
            selector_on = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            )
            .selector_rect;
        });
        on.textures_delta.clear();

        assert_eq!(
            selector_off, selector_on,
            "the closed combo's own rect must be identical with drive icons \
             on and off (F26.8, Q123)"
        );
    }

    /// F26.1/F26.2: the closed combo's own slot shows the current drive's
    /// colour, and its label starts `side + icon_spacing` further right than
    /// with icons off (measured from the actual painted glyphs, not the
    /// galley's own box, since the reserved leading space is part of that
    /// box either way).
    #[cfg(windows)]
    #[test]
    fn combo_mode_closed_slot_shows_the_current_drives_icon_and_shifts_the_text_right() {
        let (_dir, panel) = panel_on_drive_c();
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx_off = egui::Context::default();
        let mut off = ctx_off.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                None,
            );
        });
        let c_off_ink = painted_text_ink(&off.shapes, "C:").expect("C: painted (off)");
        off.textures_delta.clear();

        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        let ctx_on = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx_on, images);

        let (shapes, colors) = settle_drive_icons(&ctx_on, &mut cache, |ctx, cache| {
            ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header_shown(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    &palette,
                    &shown_path,
                    None,
                    Some(cache),
                );
            })
        });

        let c_on_ink = painted_text_ink(&shapes, "C:").expect("C: painted (on)");
        let (side, gap) = measure_drive_slot_geometry(&ctx_on);

        assert!(
            (c_on_ink.left() - (c_off_ink.left() + side + gap)).abs() <= 1.0,
            "the combo's \"C:\" text should start side ({side}) + \
             icon_spacing ({gap}) further right than with icons off: \
             off {c_off_ink:?}, on {c_on_ink:?}"
        );

        let (_, _, id) = drive_mesh_centers(&shapes)
            .into_iter()
            .find(|(center, _, _)| (center.y - c_on_ink.center().y).abs() <= 4.0)
            .expect("the combo's own icon slot should be painted");
        let actual = colors
            .get(&id)
            .expect("the slot's texture colour should have been recorded");
        assert_eq!(
            *actual,
            egui::Color32::from_rgb(10, 20, 30),
            "the combo's slot should show C:'s own colour"
        );
    }

    /// F26.1/F26.7: a click on the closed combo's icon slot opens the list,
    /// same as a click on its text.
    #[cfg(windows)]
    #[test]
    fn combo_mode_click_on_the_closed_slot_opens_the_list() {
        let (_dir, panel) = panel_on_drive_c();
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx, HashMap::new());

        let mut input = windowed_input();
        input.time = Some(0.0);

        let mut warm_up = ctx.run_ui(input.clone(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        warm_up.textures_delta.clear();

        let (side, _gap) = measure_drive_slot_geometry(&ctx);
        let mut pad = egui::Vec2::ZERO;
        let mut selector_rect = egui::Rect::NOTHING;
        let mut layout = ctx.run_ui(input.clone(), |ui| {
            pad = ui.spacing().button_padding;
            selector_rect = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            )
            .selector_rect;
        });
        layout.textures_delta.clear();

        // The exact slot-rect formula `path_header_shown` itself uses
        // (5.13 "Closed combo"), so the click lands squarely on the icon
        // rather than on the text next to it.
        let slot_center = egui::pos2(
            selector_rect.left() + pad.x + side / 2.0,
            selector_rect.center().y,
        );

        let mut click = click_input(slot_center);
        click.time = Some(0.0);
        let mut opened = ctx.run_ui(click, |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        opened.textures_delta.clear();

        // The popup's own `Area` first-ever appearance is a sizing pass
        // (mirroring `egui::Modal`'s), so the list is only actually visible
        // from the *next* frame onward - the same quirk
        // `combo_mode_drive_combo_highlighted_item_uses_on_accent` notes.
        let mut first_visible = ctx.run_ui(input, |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        first_visible.textures_delta.clear();

        let mut later = windowed_input();
        later.time = Some(1.0);
        let mut output = ctx.run_ui(later, |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        let c_count = text_rects(&output.shapes, "C:").len();
        output.textures_delta.clear();

        assert!(
            c_count >= 2,
            "clicking the closed combo's icon slot should open its list \
             (showing \"C:\" again, this time as a list item, since the \
             tempdir is on C: - T38's own assumption), same as clicking its \
             text would - got {c_count} painted \"C:\" labels"
        );
    }

    /// F26.1/F26.8: using the real `list_drives` (not a fake - only `C:\` is
    /// asserted on, since that is guaranteed present via this test's own
    /// tempdir, T38's own assumption): the open list's item for `C:` has its
    /// icon, and the list's width is unchanged from icons off.
    #[cfg(windows)]
    #[test]
    fn combo_list_item_for_c_has_its_icon_and_the_list_width_is_unchanged() {
        let (_dir, panel) = panel_on_drive_c();
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        // Opens the combo's own list (warm-up, layout-measure, click,
        // first-visible - the same sequence `combo_mode_drive_combo_
        // highlighted_item_uses_on_accent` uses, since the popup's own
        // `Area` first-ever appearance is a sizing pass), waits for any
        // drive lookup that *first-visible* pass started to answer
        // (polling only, no further click or time reset, so the list stays
        // open exactly as it was), then renders one final, settled pass -
        // returning its shapes and the closed combo's own rect (to tell
        // its "C:" from the list item's own, see below).
        fn open_list(
            ctx: &egui::Context,
            panel: &PanelState,
            palette: &Palette,
            shown_path: &str,
            mut cache: Option<&mut IconCache>,
        ) -> (Vec<egui::epaint::ClippedShape>, egui::Rect) {
            let mut input = windowed_input();
            input.time = Some(0.0);

            let mut warm_up = ctx.run_ui(input.clone(), |ui| {
                let _ = path_header_shown(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    palette,
                    shown_path,
                    None,
                    cache.as_deref_mut(),
                );
            });
            warm_up.textures_delta.clear();

            let mut selector_rect = egui::Rect::NOTHING;
            let mut layout = ctx.run_ui(input.clone(), |ui| {
                selector_rect = path_header_shown(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    palette,
                    shown_path,
                    None,
                    cache.as_deref_mut(),
                )
                .selector_rect;
            });
            layout.textures_delta.clear();

            let mut click = click_input(selector_rect.center());
            click.time = Some(0.0);
            let mut opened = ctx.run_ui(click, |ui| {
                let _ = path_header_shown(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    palette,
                    shown_path,
                    None,
                    cache.as_deref_mut(),
                );
            });
            opened.textures_delta.clear();

            let mut first_visible = ctx.run_ui(input, |ui| {
                let _ = path_header_shown(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    palette,
                    shown_path,
                    None,
                    cache.as_deref_mut(),
                );
            });
            first_visible.textures_delta.clear();

            if let Some(cache) = cache.as_deref_mut() {
                let start = Instant::now();
                while cache.waiting() {
                    if start.elapsed() > Duration::from_secs(5) {
                        panic!("drive icon cache did not answer within 5s");
                    }
                    cache.poll(ctx);
                    std::thread::yield_now();
                }
            }

            let mut later = windowed_input();
            later.time = Some(1.0);
            let mut output = ctx.run_ui(later, |ui| {
                let _ = path_header_shown(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Combo,
                    &[],
                    palette,
                    shown_path,
                    None,
                    cache.as_deref_mut(),
                );
            });
            let shapes = output.shapes.clone();
            output.textures_delta.clear();
            (shapes, selector_rect)
        }

        // Off.
        let ctx_off = egui::Context::default();
        let (shapes_off, selector_off) = open_list(&ctx_off, &panel, &palette, &shown_path, None);
        // `C:` is painted twice (the closed combo, still visible, and the
        // list's own item for it) - the list item is the one below the
        // combo's own rect.
        let c_item_off = text_rects(&shapes_off, "C:")
            .into_iter()
            .find(|r| r.top() > selector_off.bottom())
            .expect("the open list's own C: item should be painted (off)");
        let (c_frame_off, _) =
            tightest_containing_rect(&shapes_off, c_item_off).expect("C:'s list item frame (off)");

        // On.
        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        let ctx_on = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx_on, images);

        let (shapes_on, selector_on) =
            open_list(&ctx_on, &panel, &palette, &shown_path, Some(&mut cache));
        let c_item_on = text_rects(&shapes_on, "C:")
            .into_iter()
            .find(|r| r.top() > selector_on.bottom())
            .expect("the open list's own C: item should be painted (on)");
        let (c_frame_on, _) =
            tightest_containing_rect(&shapes_on, c_item_on).expect("C:'s list item frame (on)");

        assert!(
            (c_frame_on.width() - c_frame_off.width()).abs() <= 0.5,
            "the open combo list's own width must be unchanged by drive \
             icons (F26.8): off {c_frame_off:?}, on {c_frame_on:?}"
        );
        assert!(
            (c_frame_on.height() - c_frame_off.height()).abs() <= 0.5,
            "the open combo list's item height must be unchanged by drive \
             icons (F26.8): off {c_frame_off:?}, on {c_frame_on:?}"
        );

        let (c_mesh, _) = nearest_drive_mesh(
            &shapes_on,
            egui::pos2(c_item_on.left() - 4.0, c_item_on.center().y),
        )
        .expect("C:'s own list item should show its icon");
        assert!(
            c_frame_on.contains_rect(c_mesh),
            "the nearest icon mesh {c_mesh:?} must belong to the list \
             item itself (frame {c_frame_on:?}), not the closed combo's \
             own icon drawn above it"
        );
    }

    /// F20.2/F26.1/Q124: the Alt+F1/F2 drive menu shows the same icons the
    /// combo's own list does, and the highlighted entry's icon is drawn on
    /// the `accent` fill (same visual treatment F18.2 gives the buttons).
    #[cfg(windows)]
    #[test]
    fn drive_menu_entries_show_their_icons_and_the_highlighted_one_is_on_accent() {
        let (_dir, panel) = panel_on_drive_c();
        let menu = DriveMenu {
            side: Side::Left,
            drives: vec![
                PathBuf::from(r"C:\"),
                PathBuf::from(r"D:\"),
                PathBuf::from(r"E:\"),
            ],
            highlighted: 0,
            labels: vec![None; 3],
            nav_generation: 0,
        };

        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        images.insert(
            drive_key_for('D'),
            FakeIconProvider::solid_color([40, 50, 60]),
        );
        images.insert(
            drive_key_for('E'),
            FakeIconProvider::solid_color([70, 80, 90]),
        );

        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let (mut cache, _calls) = drive_icon_cache(&ctx, images);
        let palette = Palette::from(&LIGHT);
        let shown_path = panel.path.display().to_string();

        let mut expected_fill = egui::Color32::TRANSPARENT;
        // The drive menu's own `Area` fades in over `animation_time` (2.26,
        // `egui::containers::area`'s own `fade_in`), based on *real* elapsed
        // `RawInput::time` between passes - each pass below sets its own,
        // comfortably spaced-out time so the final pass's fill is fully
        // opaque rather than still mid-fade, the same explicit-time idiom
        // `combo_mode_click_on_the_closed_slot_opens_the_list` already uses.
        let mut call = 0;
        let (shapes, colors) = settle_drive_icons(&ctx, &mut cache, |ctx, cache| {
            call += 1;
            let mut input = windowed_input();
            input.time = Some(f64::from(call) * 2.0);
            let out = ctx.run_ui(input, |ui| {
                ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: Some(&menu),
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &shown_path,
                            path_edit: None,
                            palette: &palette,
                            icons: Some(cache),
                            drop_target: false,
                            connecting: None,
                        },
                    );
                    expected_fill = ui.visuals().selection.bg_fill;
                });
            });
            out
        });

        for (letter, rgb) in [
            ('C', [10u8, 20, 30]),
            ('D', [40, 50, 60]),
            ('E', [70, 80, 90]),
        ] {
            let label = format!("{letter}:");
            // `C:` is painted twice - once by the (still-visible) closed
            // combo and once by the menu's own entry, in that paint order
            // (the combo is drawn first, the menu overlay after) - the
            // *last* match is always the menu's own entry, exactly `D:`/
            // `E:`'s single match when there is only one.
            let text = *text_rects(&shapes, &label)
                .last()
                .unwrap_or_else(|| panic!("{label} entry should be painted"));
            let (_, id) =
                nearest_drive_mesh(&shapes, egui::pos2(text.left() - 4.0, text.center().y))
                    .unwrap_or_else(|| panic!("{label}'s icon should be painted"));
            let actual = colors
                .get(&id)
                .unwrap_or_else(|| panic!("{label}'s icon texture's colour was never recorded"));
            assert_eq!(
                *actual,
                egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                "{label}'s menu entry should show its own drive's colour"
            );
        }

        let c_text = *text_rects(&shapes, "C:").last().expect("C: entry painted");
        // Unlike the buttons row (a plain `Ui`), the menu's highlighted
        // entry sits inside a `ScrollArea`/`Frame::popup`/`Area` stack that
        // can also paint other, non-opaque rects (e.g. the popup's own
        // shadow) around the same spot - `tightest_containing_rect`'s
        // smallest-area rule alone isn't enough to rule those out, so this
        // also requires an exact fill match to the real `selection.bg_fill`
        // captured above.
        let c_fill = containing_rect_with_exact_fill(&shapes, c_text, expected_fill)
            .expect("C:'s entry should be painted on the accent fill (F20.4/T54)");
        let (c_mesh, _) =
            nearest_drive_mesh(&shapes, egui::pos2(c_text.left() - 4.0, c_text.center().y))
                .expect("C:'s icon mesh");
        assert!(
            c_fill.contains_rect(c_mesh),
            "the highlighted entry's icon {c_mesh:?} should be drawn on its \
             own accent fill {c_fill:?} (F26.7)"
        );
    }

    /// T108/F31.3: with drive icons on *and* volume labels set, the icon is
    /// still painted before the entry's whole text (`"C: Windows"`, not just
    /// `"C:"`) - a label only changes the text passed to the same
    /// `drive_entry` widget F26 already draws the icon slot into, so the two
    /// never swap order.
    #[cfg(windows)]
    #[test]
    fn drive_menu_entries_with_labels_still_show_their_icons_before_the_label_text() {
        let (_dir, panel) = panel_on_drive_c();
        let menu = DriveMenu {
            side: Side::Left,
            drives: vec![
                PathBuf::from(r"C:\"),
                PathBuf::from(r"D:\"),
                PathBuf::from(r"E:\"),
            ],
            highlighted: 0,
            labels: vec![
                Some("Windows".to_string()),
                None,
                Some("Backup".to_string()),
            ],
            nav_generation: 0,
        };

        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        images.insert(
            drive_key_for('D'),
            FakeIconProvider::solid_color([40, 50, 60]),
        );
        images.insert(
            drive_key_for('E'),
            FakeIconProvider::solid_color([70, 80, 90]),
        );

        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let (mut cache, _calls) = drive_icon_cache(&ctx, images);
        let palette = Palette::from(&LIGHT);
        let shown_path = panel.path.display().to_string();

        let mut call = 0;
        let (shapes, colors) = settle_drive_icons(&ctx, &mut cache, |ctx, cache| {
            call += 1;
            let mut input = windowed_input();
            input.time = Some(f64::from(call) * 2.0);
            ctx.run_ui(input, |ui| {
                ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: Some(&menu),
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &shown_path,
                            path_edit: None,
                            palette: &palette,
                            icons: Some(cache),
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            })
        });

        for (letter, label, rgb) in [
            ('C', "C: Windows", [10u8, 20, 30]),
            ('D', "D:", [40, 50, 60]),
            ('E', "E: Backup", [70, 80, 90]),
        ] {
            let text = *text_rects(&shapes, label)
                .last()
                .unwrap_or_else(|| panic!("{label} entry should be painted"));
            let (_, id) =
                nearest_drive_mesh(&shapes, egui::pos2(text.left() - 4.0, text.center().y))
                    .unwrap_or_else(|| {
                        panic!("{letter}'s icon should be painted before its label text")
                    });
            let actual = colors
                .get(&id)
                .unwrap_or_else(|| panic!("{letter}'s icon texture's colour was never recorded"));
            assert_eq!(
                *actual,
                egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2]),
                "{letter}'s menu entry should show its own drive's colour, \
                 with its icon still before its (now longer) label text"
            );
        }
    }

    /// Renders the Alt+F1/F2 drive menu (`menu`, over `panel`) to a settled
    /// state - enough fade-in passes (2.26) for the highlighted entry's
    /// `accent` fill to be fully opaque, and, with `icons` on, for every
    /// lookup a pass started to answer - then returns the final pass's
    /// shapes plus that pass's own `selection.bg_fill`. Shared by the two
    /// tests below that each need the highlighted entry's own painted frame
    /// (`containing_rect_with_exact_fill`), once with drive icons off and
    /// once on.
    #[cfg(windows)]
    fn render_drive_menu_settled(
        ctx: &egui::Context,
        panel: &PanelState,
        menu: &DriveMenu,
        palette: &Palette,
        shown_path: &str,
        mut icons: Option<&mut IconCache>,
    ) -> (Vec<egui::epaint::ClippedShape>, egui::Color32) {
        let mut expected_fill = egui::Color32::TRANSPARENT;
        let mut shapes = Vec::new();
        for call in 1..=4 {
            let mut input = windowed_input();
            input.time = Some(f64::from(call) * 2.0);
            let mut out = ctx.run_ui(input, |ui| {
                ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: Some(menu),
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path,
                            path_edit: None,
                            palette,
                            icons: icons.as_deref_mut(),
                            drop_target: false,
                            connecting: None,
                        },
                    );
                    expected_fill = ui.visuals().selection.bg_fill;
                });
            });
            if let Some(cache) = icons.as_deref_mut() {
                let start = Instant::now();
                while cache.waiting() {
                    if start.elapsed() > Duration::from_secs(5) {
                        panic!("drive icon cache did not answer within 5s");
                    }
                    cache.poll(ctx);
                    std::thread::yield_now();
                }
            }
            shapes = out.shapes.clone();
            out.textures_delta.clear();
        }
        (shapes, expected_fill)
    }

    /// F26.8: a drive-menu entry's own height is unchanged by drive icons,
    /// checked directly on `drive_menu_popup`'s own output rather than only
    /// inferred from the open combo list's height-equality test
    /// (`combo_list_item_for_c_has_its_icon_and_the_list_width_is_unchanged`)
    /// on the grounds that both call the very same `drive_entry` (5.13
    /// "Drive entries") - a code-review finding during T92 reasoned the
    /// shared call site makes a dedicated menu test redundant, since
    /// `drive_entry`'s own widget sizing (`Button::selectable` plus its
    /// `drive_slot_side` atom) reads only `ui.spacing()` and the entry's own
    /// `selected` state, never anything about its caller's surrounding
    /// container (a `ScrollArea` under `ComboBox::show_ui` here, `Frame::
    /// popup`/`Area` there) - this test exercises that claim directly
    /// instead of leaving it as an inference.
    #[cfg(windows)]
    #[test]
    fn drive_menu_entry_height_is_unchanged_by_drive_icons() {
        let (_dir, panel) = panel_on_drive_c();
        let menu = DriveMenu {
            side: Side::Left,
            drives: vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")],
            highlighted: 0,
            labels: vec![None; 2],
            nav_generation: 0,
        };
        let palette = Palette::from(&LIGHT);
        let shown_path = panel.path.display().to_string();

        let ctx_off = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx_off, &LIGHT);
        let (shapes_off, fill_off) =
            render_drive_menu_settled(&ctx_off, &panel, &menu, &palette, &shown_path, None);
        let c_text_off = *text_rects(&shapes_off, "C:")
            .last()
            .expect("C: entry should be painted (off)");
        let c_frame_off = containing_rect_with_exact_fill(&shapes_off, c_text_off, fill_off)
            .expect("C:'s highlighted frame should be painted (off)");

        let mut images = HashMap::new();
        images.insert(
            drive_key_for('C'),
            FakeIconProvider::solid_color([10, 20, 30]),
        );
        images.insert(
            drive_key_for('D'),
            FakeIconProvider::solid_color([40, 50, 60]),
        );
        let ctx_on = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx_on, &LIGHT);
        let (mut cache, _calls) = drive_icon_cache(&ctx_on, images);
        let (shapes_on, fill_on) = render_drive_menu_settled(
            &ctx_on,
            &panel,
            &menu,
            &palette,
            &shown_path,
            Some(&mut cache),
        );
        let c_text_on = *text_rects(&shapes_on, "C:")
            .last()
            .expect("C: entry should be painted (on)");
        let c_frame_on = containing_rect_with_exact_fill(&shapes_on, c_text_on, fill_on)
            .expect("C:'s highlighted frame should be painted (on)");

        assert!(
            (c_frame_on.height() - c_frame_off.height()).abs() <= 0.5,
            "a drive-menu entry's height must be unchanged by drive icons \
             (F26.8): off {c_frame_off:?}, on {c_frame_on:?}"
        );
    }

    /// T108/F31.3: a label longer than any drive letter is never wrapped or
    /// cut (one row, the whole text), stays inside the popup's own frame
    /// rect, and widens the menu compared to the same list with no labels.
    #[cfg(windows)]
    #[test]
    fn drive_menu_long_label_is_never_wrapped_and_widens_the_menu() {
        fn find_text_shape<'a>(
            shapes: &'a [egui::epaint::ClippedShape],
            text: &str,
        ) -> Option<&'a egui::epaint::TextShape> {
            fn walk<'a>(
                shape: &'a egui::Shape,
                text: &str,
                out: &mut Option<&'a egui::epaint::TextShape>,
            ) {
                match shape {
                    egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                        *out = Some(text_shape);
                    }
                    egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
                    _ => {}
                }
            }
            let mut out = None;
            for clipped in shapes {
                walk(&clipped.shape, text, &mut out);
            }
            out
        }

        let (_dir, panel) = panel_on_drive_c();
        let long_label = "A Very Long Volume Label Indeed For Testing No Wrap";
        let menu_short = DriveMenu {
            side: Side::Left,
            drives: vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")],
            highlighted: 0,
            labels: vec![None, None],
            nav_generation: 0,
        };
        let menu_long = DriveMenu {
            labels: vec![Some(long_label.to_string()), None],
            ..menu_short.clone()
        };
        let palette = Palette::from(&LIGHT);
        let shown_path = panel.path.display().to_string();

        let ctx_short = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx_short, &LIGHT);
        let (_shapes_short, _fill_short) =
            render_drive_menu_settled(&ctx_short, &panel, &menu_short, &palette, &shown_path, None);
        let area_short = ctx_short
            .memory(|m| m.area_rect(egui::Id::new("drive_menu_left")))
            .expect("the popup should have been drawn (short)");

        let ctx_long = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx_long, &LIGHT);
        let (shapes_long, _fill_long) =
            render_drive_menu_settled(&ctx_long, &panel, &menu_long, &palette, &shown_path, None);
        let area_long = ctx_long
            .memory(|m| m.area_rect(egui::Id::new("drive_menu_left")))
            .expect("the popup should have been drawn (long)");

        let expected_text = format!("C: {long_label}");
        let text = find_text_shape(&shapes_long, &expected_text).unwrap_or_else(|| {
            panic!("the whole label {expected_text:?} should be painted, not wrapped or cut")
        });
        assert_eq!(
            text.galley.rows.len(),
            1,
            "a long label must still render on a single line"
        );
        let text_rect = egui::Rect::from_min_size(text.pos, text.galley.size());

        assert!(
            area_long.width() > area_short.width(),
            "a wider entry should widen the menu: short {area_short:?}, long {area_long:?}"
        );
        assert!(
            area_long.contains_rect(text_rect),
            "the label {text_rect:?} should stay inside the popup's own frame rect {area_long:?}"
        );
    }

    /// T106 (Finding 20), the `highlight_changed` helper itself: `true` on
    /// the very first frame (nothing stored yet), `false` on a later frame
    /// where `highlighted` is unchanged, `true` again once it changes, and
    /// `true` again right after a fresh `just_opened` even when `highlighted`
    /// happens to come back to the same value it had just before the popup
    /// closed - the stale-value case the doc comment calls out.
    #[test]
    fn highlight_changed_only_reports_true_when_the_highlight_actually_moves() {
        let ctx = egui::Context::default();
        let id = egui::Id::new("highlight_changed_test");

        assert!(
            highlight_changed(&ctx, id, 0usize, true),
            "the first frame (just_opened) should report changed"
        );
        assert!(
            !highlight_changed(&ctx, id, 0usize, false),
            "the same highlighted value on a later frame should not report changed"
        );
        assert!(
            !highlight_changed(&ctx, id, 0usize, false),
            "repeating the same value yet again should still not report changed"
        );
        assert!(
            highlight_changed(&ctx, id, 1usize, false),
            "a genuinely different value should report changed"
        );
        assert!(
            !highlight_changed(&ctx, id, 1usize, false),
            "and settle back to unchanged once it's been seen once"
        );
        // Reopening (just_opened) with the *same* value the popup last had
        // before it closed must still report changed - a stale stored value
        // from the previous session must never suppress the reopened popup's
        // own first scroll.
        assert!(
            highlight_changed(&ctx, id, 1usize, true),
            "just_opened must report changed even if `highlighted` happens to \
             match the value from before the popup last closed"
        );
    }

    /// T106 (Finding 20): the drive menu's highlighted row only scrolls
    /// itself into view on the frame the highlight actually changes, not on
    /// every frame - otherwise it fights the user's own scroll bar/mouse
    /// wheel. Drives the real, private `drive_menu_popup` with enough drives
    /// and little enough room that the list genuinely needs to scroll, then:
    /// settles with row 0 highlighted (so the list sits at the top, already
    /// fully visible - nothing for `scroll_to_me` to do), then feeds the
    /// `ScrollArea` real `egui::Event::MouseWheel` events (hovered over the
    /// popup, like a real mouse wheel) over many frames with `highlighted`
    /// left unchanged throughout, standing in for the user manually
    /// scrolling the list themselves - unconditionally calling `scroll_to_me`
    /// every frame would drag the first entry straight back into view and
    /// the wheel scroll would never visibly take hold. Then moves the
    /// highlight to the last row and checks that *does* scroll it into view,
    /// proving the gating doesn't also suppress the real, intended scroll.
    #[test]
    fn drive_menu_lets_a_manual_wheel_scroll_stick_until_the_highlight_changes() {
        let drives: Vec<PathBuf> = (0..26)
            .map(|i| PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char)))
            .collect();
        let labels = vec![None; drives.len()];
        let palette = Palette::from(&LIGHT);
        // A small room (anchor near the bottom of the 800px-tall window)
        // guarantees the 26-entry list can't fit without scrolling.
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 740.0), egui::vec2(100.0, 20.0));
        let area_id = egui::Id::new("drive_menu_left");

        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let mut menu = DriveMenu {
            side: Side::Left,
            drives: drives.clone(),
            highlighted: 0,
            labels: labels.clone(),
            nav_generation: 0,
        };

        let mut time = 0.0_f64;
        let mut render = |menu: &DriveMenu,
                          just_opened: bool,
                          wheel_delta_y: f32,
                          pointer: Option<egui::Pos2>|
         -> Vec<egui::epaint::ClippedShape> {
            time += 0.05;
            let mut input = windowed_input();
            input.time = Some(time);
            if let Some(pos) = pointer {
                input.events.push(egui::Event::PointerMoved(pos));
            }
            if wheel_delta_y != 0.0 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, wheel_delta_y),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let mut out = ctx.run_ui(input, |_ui| {
                let _ = drive_menu_popup(
                    &ctx,
                    menu,
                    Side::Left,
                    anchor,
                    DriveSelector::Buttons,
                    just_opened,
                    &palette,
                    None,
                );
            });
            out.textures_delta.clear();
            out.shapes
        };

        // Open and settle with row 0 (already visible) highlighted -
        // `scroll_to_me` has nothing to do here.
        render(&menu, true, 0.0, None);
        for _ in 0..10 {
            render(&menu, false, 0.0, None);
        }
        let area_rect = ctx
            .memory(|m| m.area_rect(area_id))
            .expect("the popup should have been drawn");
        let pointer = area_rect.center();

        // Scroll the mouse wheel down, over many frames, with `highlighted`
        // left unchanged throughout.
        for _ in 0..10 {
            render(&menu, false, -400.0, Some(pointer));
        }

        // Stop sending wheel input, but keep rendering idle frames with the
        // *same* highlighted row - long enough (`ScrollAnimation::default()`'s
        // own 0.3s max duration, T106's own `ScrollAnimation` reference) for
        // any `scroll_to_me`-driven animation to fully resolve. If
        // `scroll_to_me` fired on every one of these idle frames (the bug),
        // it would keep re-requesting row 0 be scrolled into view and this
        // settling time would be enough for it to actually arrive there,
        // undoing the manual scroll above with no further wheel input at
        // all.
        let mut shapes = Vec::new();
        for _ in 0..30 {
            shapes = render(&menu, false, 0.0, None);
        }
        let first_entry_visible =
            text_rect(&shapes, "A:").is_some_and(|rect| area_rect.intersects(rect));
        assert!(
            !first_entry_visible,
            "a manual mouse-wheel scroll, with the highlight unchanged, \
             should stick even after the wheel stops and the popup idles - \
             not be fought back into view every frame"
        );

        // Now actually move the highlight to the last row - the gating must
        // not suppress this genuine, intended scroll.
        menu.highlighted = drives.len() - 1;
        let mut shapes_after_change = Vec::new();
        for _ in 0..20 {
            shapes_after_change = render(&menu, false, 0.0, None);
        }
        let last_letter = drive_combo_label(Some(&drives[drives.len() - 1]));
        let last_rect = text_rect(&shapes_after_change, &last_letter)
            .expect("the newly highlighted last entry should be painted");
        assert!(
            area_rect.intersects(last_rect),
            "moving the highlight to the last row should still scroll it \
             into view: area {area_rect:?}, entry {last_rect:?}"
        );
    }

    /// T122 (UX review finding 31): after a manual wheel scroll carries the
    /// highlighted row off-screen, a movement key that is a no-op *because*
    /// the highlight is already at that edge (`DriveMenuUp` on the first
    /// entry) must still scroll it back into view - unlike T106's own gating
    /// (the test just above), which only re-scrolls on a frame `highlighted`
    /// itself changes. Settles with row 0 highlighted (visible), wheels it
    /// off-screen exactly as the test above does, then - leaving
    /// `highlighted` at 0, standing in for `AppState::dispatch`'s own
    /// `DriveMenuUp` no-op at the top (`Command::DriveMenuUp`'s match arm) -
    /// bumps `nav_generation` alone and checks the first entry is scrolled
    /// back into view.
    #[test]
    fn drive_menu_nav_key_noop_at_the_edge_still_scrolls_the_highlight_back_into_view() {
        let drives: Vec<PathBuf> = (0..26)
            .map(|i| PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char)))
            .collect();
        let labels = vec![None; drives.len()];
        let palette = Palette::from(&LIGHT);
        let anchor = egui::Rect::from_min_size(egui::pos2(10.0, 740.0), egui::vec2(100.0, 20.0));
        let area_id = egui::Id::new("drive_menu_left");

        let ctx = egui::Context::default();
        crate::ui::palette::apply_theme(&ctx, &LIGHT);
        let mut menu = DriveMenu {
            side: Side::Left,
            drives: drives.clone(),
            highlighted: 0,
            labels: labels.clone(),
            nav_generation: 0,
        };

        let mut time = 0.0_f64;
        let mut render = |menu: &DriveMenu,
                          just_opened: bool,
                          wheel_delta_y: f32,
                          pointer: Option<egui::Pos2>|
         -> Vec<egui::epaint::ClippedShape> {
            time += 0.05;
            let mut input = windowed_input();
            input.time = Some(time);
            if let Some(pos) = pointer {
                input.events.push(egui::Event::PointerMoved(pos));
            }
            if wheel_delta_y != 0.0 {
                input.events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, wheel_delta_y),
                    phase: egui::TouchPhase::Move,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let mut out = ctx.run_ui(input, |_ui| {
                let _ = drive_menu_popup(
                    &ctx,
                    menu,
                    Side::Left,
                    anchor,
                    DriveSelector::Buttons,
                    just_opened,
                    &palette,
                    None,
                );
            });
            out.textures_delta.clear();
            out.shapes
        };

        // Open and settle with row 0 (already visible) highlighted.
        render(&menu, true, 0.0, None);
        for _ in 0..10 {
            render(&menu, false, 0.0, None);
        }
        let area_rect = ctx
            .memory(|m| m.area_rect(area_id))
            .expect("the popup should have been drawn");
        let pointer = area_rect.center();

        // Manually wheel-scroll row 0 off-screen, with `highlighted`
        // unchanged throughout - exactly as the test above does.
        for _ in 0..10 {
            render(&menu, false, -400.0, Some(pointer));
        }
        let mut shapes = Vec::new();
        for _ in 0..30 {
            shapes = render(&menu, false, 0.0, None);
        }
        assert!(
            !text_rect(&shapes, "A:").is_some_and(|rect| area_rect.intersects(rect)),
            "the manual scroll should have carried row 0 off-screen first"
        );

        // `DriveMenuUp` at the top is a no-op on `highlighted` - only
        // `nav_generation` moves, exactly as `AppState::dispatch`'s own
        // `Command::DriveMenuUp` arm leaves it when `menu.highlighted` is
        // already 0.
        menu.nav_generation += 1;
        let mut shapes_after_noop_key = Vec::new();
        for _ in 0..20 {
            shapes_after_noop_key = render(&menu, false, 0.0, None);
        }
        let first_rect = text_rect(&shapes_after_noop_key, "A:")
            .expect("the first entry should still be painted (off-screen or not)");
        assert!(
            area_rect.intersects(first_rect),
            "a no-op DriveMenuUp at the top, after a manual scroll carried \
             the highlight off-screen, must still bring it back into view: \
             area {area_rect:?}, entry {first_rect:?}"
        );
    }

    /// F23.14/F26.2 (Q127): a panel in a share shows `\\` with an empty
    /// icon slot, and no drive key is ever asked for it - reusing F23.14's
    /// existing fake-network test rig (a `floor` equal to `path`). What
    /// this actually proves: the harness below (the shared `calls` log,
    /// plus `cache.waiting()`) can tell "a request was asked" apart from
    /// "none was", so the assertions aren't vacuously true. It does *not*
    /// prove the `in_share` guard itself is doing anything here - `\\srv`
    /// is a UNC root, and `drive_icon_key` already returns `None` for any
    /// UNC path regardless of whether the guard exists at all. See
    /// `share_mounted_on_a_drive_root_asks_no_drive_key` below for the case
    /// that actually exercises the guard.
    #[test]
    fn share_panel_combo_shows_an_empty_slot_and_asks_no_drive_key() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(r"\\srv");
        panel.floor = Some(PathBuf::from(r"\\srv"));
        panel.entries = vec![dir("Music"), dir("private"), dir("share")];

        let palette = test_palette();
        let ctx = egui::Context::default();
        let (mut cache, calls) = drive_icon_cache(&ctx, HashMap::new());

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &panel.path.display().to_string(),
                None,
                Some(&mut cache),
            );
        });
        let has_mesh = flat_shapes(&output.shapes)
            .iter()
            .any(|(_, s)| matches!(s, egui::Shape::Mesh(_)));
        output.textures_delta.clear();

        assert!(
            !has_mesh,
            "a panel in a share shows the combo's \\\\ with an empty icon \
             slot - no image should be painted (F23.14, Q127)"
        );
        // `requested` (what `waiting()` checks) is filled synchronously
        // inside `get()`, before any lookup thread is spawned - unlike the
        // call log below, this check is not subject to a race against a
        // background thread, so it alone already proves nothing was even
        // asked for, not just "nothing answered yet".
        assert!(
            !cache.waiting(),
            "no drive key should ever be requested for a share (F26.2, Q127)"
        );
        assert!(
            calls.lock().expect("calls").is_empty(),
            "no drive key should ever be asked for a share (F26.2, Q127)"
        );
    }

    /// F23.14/F26.2 (Q127): a baseline alongside the test above - a panel on
    /// a plain drive root (not a share, `in_share` is `false` by
    /// construction) legitimately looks up its drive's icon key, proving a
    /// real request *can* happen through this same code path. Together with
    /// the share test above, this shows the harness correctly distinguishes
    /// "asked" from "not asked" - but neither test exercises the `in_share`
    /// guard's `true` branch on a path that would otherwise yield a `Some`
    /// key (the share test's `\\srv` never would, guard or no guard), so
    /// neither would notice if that guard were removed.
    /// `share_mounted_on_a_drive_root_asks_no_drive_key` below covers that
    /// case, with a share whose local mount sits on a drive root exactly
    /// like F23.14's own `mount_left_panel_in_the_share` fixture (`ui/mod.rs`).
    #[cfg(windows)]
    #[test]
    fn non_share_drive_root_combo_does_ask_for_a_drive_key() {
        let (_dir, mut panel) = panel_on_drive_c();
        panel.path = PathBuf::from(r"C:\");
        panel.floor = None;
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();
        let ctx = egui::Context::default();
        let (mut cache, _calls) = drive_icon_cache(&ctx, HashMap::new());

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        output.textures_delta.clear();

        assert!(
            cache.waiting(),
            "a panel on a plain drive root (not a share) should request \
             its drive's icon key (F26.2)"
        );
    }

    /// F23.14/F26.2 (Q127): the case the two tests above cannot reach - a
    /// share whose own local mount point sits on a drive root, exactly the
    /// shape `ui/mod.rs`'s own `mount_left_panel_in_the_share` fixture
    /// builds (`path` a subfolder of the mount, `floor` the mount root
    /// itself) - built here with `panel_on_drive_c`'s own tempdir, already
    /// asserted to live on `C:`. Unlike either test above, `current_drive`
    /// (`drive_root` on this very path) is a real `Some(C:\)` here, so
    /// without the `in_share` guard this would yield a genuine `Drive(...)`
    /// key and trigger a lookup - this is the one test that would actually
    /// fail if the guard were ever removed or broken.
    #[cfg(windows)]
    #[test]
    fn share_mounted_on_a_drive_root_asks_no_drive_key() {
        let (dir, mut panel) = panel_on_drive_c();
        let mount_root = dir.path().to_path_buf();
        std::fs::create_dir(mount_root.join("docs")).expect("mkdir");
        panel.path = mount_root.join("docs");
        panel.floor = Some(mount_root);
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();
        let ctx = egui::Context::default();
        let (mut cache, calls) = drive_icon_cache(&ctx, HashMap::new());

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        output.textures_delta.clear();

        // Same reasoning as `share_panel_combo_shows_an_empty_slot_and_asks_no_drive_key`
        // above: `waiting()` is filled synchronously inside `get()`, so this
        // alone already proves nothing was asked, not just "nothing
        // answered yet" - but unlike that test, the path here genuinely
        // would produce a `Some` drive key if `in_share` were not checked.
        assert!(
            !cache.waiting(),
            "a share mounted on a local drive root must still ask no \
             drive key (F26.2, Q127)"
        );
        assert!(
            calls.lock().expect("calls").is_empty(),
            "a share mounted on a local drive root must never ask for a \
             drive key (F26.2, Q127)"
        );
    }

    /// F26.9: a real, *enabled* `IconCache` (file icons genuinely on) with
    /// no drive provider installed falls back to exactly today's
    /// `ui.selectable_label` - no slot, no image - the same as `icons: None`
    /// already proven elsewhere, but here with a cache that is genuinely
    /// `Some` and `shows_icons()`, just not `shows_drive_icons()`.
    #[cfg(windows)]
    #[test]
    fn a_real_cache_with_no_drive_provider_draws_no_drive_icon_slot() {
        let (_dir, panel) = panel_on_drive_c();
        let drives = vec![PathBuf::from(r"C:\"), PathBuf::from(r"D:\")];
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);
        assert!(cache.shows_icons(), "sanity: file icons are on");
        assert!(
            !cache.shows_drive_icons(),
            "sanity: no drive provider was installed"
        );

        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
                &shown_path,
                None,
                Some(&mut cache),
            );
        });
        let has_mesh = flat_shapes(&output.shapes)
            .iter()
            .any(|(_, s)| matches!(s, egui::Shape::Mesh(_)));
        output.textures_delta.clear();

        assert!(
            !has_mesh,
            "with no drive provider installed, no image should be painted \
             in any drive widget, even with a real, enabled IconCache (F26.9)"
        );
    }

    // F28.7/T98: the header mark.

    /// [`sort_mark_points`]'s exact geometry (5.16 "Header mark"), for both
    /// directions, mirroring the formula in the design word for word so a
    /// typo in either place would show up as a test failure.
    #[test]
    fn sort_mark_points_matches_the_spec_formula() {
        let rect = egui::Rect::from_min_size(egui::pos2(120.0, 40.0), egui::vec2(37.0, 18.0));
        let x0 = rect.right() + SORT_MARK_GAP;
        let cy = rect.center().y;
        let w = SORT_MARK_WIDTH;
        let h = SORT_MARK_HEIGHT;

        let ascending = sort_mark_points(rect, SortDirection::Ascending);
        assert_eq!(ascending[0].x, x0);
        assert_eq!(ascending[0].y, cy + h / 2.0);
        assert_eq!(ascending[1].x, x0 + w);
        assert_eq!(ascending[1].y, cy + h / 2.0);
        assert_eq!(ascending[2].x, x0 + w / 2.0);
        assert_eq!(ascending[2].y, cy - h / 2.0);

        let descending = sort_mark_points(rect, SortDirection::Descending);
        assert_eq!(descending[0].x, x0);
        assert_eq!(descending[0].y, cy - h / 2.0);
        assert_eq!(descending[1].x, x0 + w);
        assert_eq!(descending[1].y, cy - h / 2.0);
        assert_eq!(descending[2].x, x0 + w / 2.0);
        assert_eq!(descending[2].y, cy + h / 2.0);
    }

    /// `ui.visuals().strong_text_color()` as `header_title` would see it on
    /// `ctx`, read via a disposable frame (there's no other way to reach a
    /// context's current visuals without going through a `Ui`).
    fn strong_text_color_of(ctx: &egui::Context) -> Color32 {
        let mut color = Color32::BLACK;
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            color = ui.visuals().strong_text_color();
        });
        output.textures_delta.clear();
        color
    }

    /// Every painted triangle filled with `color` (5.16's test seam: "the
    /// one `Shape::Path` that is closed, has 3 points and is filled with
    /// the title colour") - the colour check is what tells our one sort
    /// mark apart from, for example, the drive combo's own dropdown arrow,
    /// which `egui::ComboBox` also happens to paint as a closed 3-point
    /// `Shape::Path`, just in a different colour.
    fn mark_shapes(shapes: &[egui::epaint::ClippedShape], color: Color32) -> Vec<Vec<egui::Pos2>> {
        flat_shapes(shapes)
            .iter()
            .filter_map(|(_, s)| match s {
                egui::Shape::Path(p) if p.closed && p.points.len() == 3 && p.fill == color => {
                    Some(p.points.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Renders `panel` through `show` in a 500x300 `Ui`, wide/tall enough
    /// that a 5-or-6-entry panel needs no scrollbar (so column widths are
    /// settled on the first pass, unlike [`show_until_scroll_settles`]'s
    /// animated-scroll case). Returns that one frame's painted shapes.
    fn render_header_frame(
        ctx: &egui::Context,
        panel: &PanelState,
        active: bool,
        palette: &Palette,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.allocate_ui(egui::vec2(500.0, 300.0), |ui| {
                let _ = show(
                    ui,
                    panel,
                    Side::Left,
                    active,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        let shapes = std::mem::take(&mut output.shapes);
        output.textures_delta.clear();
        shapes
    }

    /// The header title text for a column, matching `show`'s header closure.
    fn column_title(column: SortColumn) -> &'static str {
        match column {
            SortColumn::Name => "Name",
            SortColumn::Ext => "Ext",
            SortColumn::Size => "Size",
            SortColumn::Date => "Date",
        }
    }

    /// The eight sort orders F28.3's table enumerates, in the same order as
    /// F28.2's worked example (Name, Ext, Date, Size, each ascending then
    /// descending).
    fn all_sort_orders() -> [SortOrder; 8] {
        [
            SortOrder {
                column: SortColumn::Name,
                direction: SortDirection::Ascending,
            },
            SortOrder {
                column: SortColumn::Name,
                direction: SortDirection::Descending,
            },
            SortOrder {
                column: SortColumn::Ext,
                direction: SortDirection::Ascending,
            },
            SortOrder {
                column: SortColumn::Ext,
                direction: SortDirection::Descending,
            },
            SortOrder {
                column: SortColumn::Date,
                direction: SortDirection::Ascending,
            },
            SortOrder {
                column: SortColumn::Date,
                direction: SortDirection::Descending,
            },
            SortOrder {
                column: SortColumn::Size,
                direction: SortDirection::Ascending,
            },
            SortOrder {
                column: SortColumn::Size,
                direction: SortDirection::Descending,
            },
        ]
    }

    /// The direction [`sort_mark_points`]'s formula implies for an already-
    /// painted mark: two points sharing the larger `y` (the flat base) means
    /// the lone remaining point (the apex) sits above them, pointing up
    /// (ascending); two points sharing the smaller `y` means the apex sits
    /// below, pointing down (descending).
    fn mark_direction(points: &[egui::Pos2]) -> SortDirection {
        let max_y = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        let at_max = points.iter().filter(|p| (p.y - max_y).abs() < 0.01).count();
        if at_max == 2 {
            SortDirection::Ascending
        } else {
            SortDirection::Descending
        }
    }

    /// F28.7/F19.7, for every one of the eight sort orders: exactly one mark
    /// is painted, beside the title of `order.column`, pointing the right
    /// way, filled with `strong_text_color()`, [`SORT_MARK_WIDTH`]/
    /// [`SORT_MARK_HEIGHT`] in size, its left edge `SORT_MARK_GAP` px after
    /// that title's own painted ink (`painted_text_ink`, not the widget's
    /// `Response::rect` - see `header_title`'s own doc comment for why: for
    /// Ext/Size/Date that rect is the whole, wide, `table_cell_centered`
    /// cell, not the short title) and its vertical centre within 1px of the
    /// title's own centre height - and nothing else moves: the four titles'
    /// text rects, the table area's fill and the status line's text rect
    /// all equal the Name-ascending frame's (the panel's own starting
    /// order), the `[..]` row (F28.3: always row 0, whatever the order) is
    /// painted in the same rect too, and so is the *set* of data rows'
    /// rects below it - which file is in which row changes with the
    /// order, but the rects themselves, compared by y-position rather than
    /// which name is painted where, do not.
    #[test]
    fn header_mark_appears_on_the_sorted_column_for_every_order() {
        let (_dir, mut panel) = panel_with_files(5);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let expected_color = strong_text_color_of(&ctx);

        let baseline_shapes = render_header_frame(&ctx, &panel, true, &palette);
        let titles = ["Name", "Ext", "Size", "Date"];
        let baseline_titles: Vec<egui::Rect> = titles
            .iter()
            .map(|t| text_rect(&baseline_shapes, t).unwrap_or_else(|| panic!("{t} painted")))
            .collect();
        let baseline_ink: Vec<egui::Rect> = titles
            .iter()
            .map(|t| painted_text_ink(&baseline_shapes, t).unwrap_or_else(|| panic!("{t} painted")))
            .collect();
        let baseline_table = {
            let mut rects = table_area_rects(&baseline_shapes, &palette);
            assert_eq!(rects.len(), 1, "expected exactly one table-area fill");
            rects.remove(0)
        };
        let status_text = format_status(&panel.summary());
        let baseline_status =
            text_rect(&baseline_shapes, &status_text).expect("status line painted");
        let baseline_row0 = text_rect(&baseline_shapes, "[..]").expect("'..' row painted");
        // The 5 data rows' own names - which row holds which name changes
        // with the order, so these are gathered and sorted by y-position
        // below, not compared name-by-name like `[..]` above.
        let row_names: Vec<String> = (0..5).map(|i| format!("f{i:03}")).collect();
        let sorted_row_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<egui::Rect> {
            let mut rects: Vec<egui::Rect> = row_names
                .iter()
                .map(|n| text_rect(shapes, n).unwrap_or_else(|| panic!("{n} painted")))
                .collect();
            rects.sort_by(|a, b| a.top().partial_cmp(&b.top()).unwrap());
            rects
        };
        let baseline_rows = sorted_row_rects(&baseline_shapes);

        for order in all_sort_orders() {
            panel.set_sort_order(order);
            let shapes = render_header_frame(&ctx, &panel, true, &palette);

            // Nothing moves (F19.7).
            for (t, baseline) in titles.iter().zip(&baseline_titles) {
                let rect = text_rect(&shapes, t).unwrap_or_else(|| panic!("{t} painted"));
                assert_eq!(rect, *baseline, "{t} should not move for order {order:?}");
            }
            let mut table_rects = table_area_rects(&shapes, &palette);
            assert_eq!(table_rects.len(), 1);
            assert_eq!(
                table_rects.remove(0),
                baseline_table,
                "the table area's fill should not move for order {order:?}"
            );
            let status = text_rect(&shapes, &status_text).expect("status line painted");
            assert_eq!(
                status, baseline_status,
                "the status line should not move for order {order:?}"
            );
            let row0 = text_rect(&shapes, "[..]").expect("'..' row painted");
            assert_eq!(
                row0, baseline_row0,
                "'..' should stay on row 0 for order {order:?} (F28.3)"
            );
            let rows = sorted_row_rects(&shapes);
            assert_eq!(
                rows, baseline_rows,
                "the data rows' rects (by y-position, not by which name is \
                 painted where) should not move for order {order:?}"
            );

            // Exactly one mark, beside the sorted column's title.
            let marks = mark_shapes(&shapes, expected_color);
            assert_eq!(
                marks.len(),
                1,
                "expected exactly one mark for order {order:?}, got {marks:?}"
            );
            let points = &marks[0];
            let title_index = titles
                .iter()
                .position(|t| *t == column_title(order.column))
                .expect("every column has a title");
            let title_ink = baseline_ink[title_index];

            let left = points.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
            let right = points.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
            let top = points.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
            let bottom = points.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
            assert!(
                (left - (title_ink.right() + SORT_MARK_GAP)).abs() <= 2.0,
                "mark left edge ({left}) should sit {SORT_MARK_GAP}px after {:?}'s \
                 ink ({title_ink:?}) for order {order:?}",
                column_title(order.column)
            );
            assert!(
                (right - left - SORT_MARK_WIDTH).abs() <= 0.1,
                "mark width should be {SORT_MARK_WIDTH} for order {order:?}, got {}",
                right - left
            );
            assert!(
                (bottom - top - SORT_MARK_HEIGHT).abs() <= 0.1,
                "mark height should be {SORT_MARK_HEIGHT} for order {order:?}, got {}",
                bottom - top
            );
            let mark_cy = (top + bottom) / 2.0;
            assert!(
                (mark_cy - title_ink.center().y).abs() <= 1.0,
                "mark vertical centre ({mark_cy}) should be within 1px of {:?}'s \
                 centre ({}) for order {order:?}",
                column_title(order.column),
                title_ink.center().y
            );
            assert_eq!(
                mark_direction(points),
                order.direction,
                "mark should point {:?} for order {order:?}",
                order.direction
            );
        }
    }

    /// F28.7: "Both panels show their own mark, active or not" - the
    /// inactive panel (`active = false`) paints its mark too, at the same
    /// place and in the same direction as the active panel would.
    #[test]
    fn header_mark_also_shows_on_the_inactive_panel() {
        let (_dir, mut panel) = panel_with_files(5);
        panel.set_sort_order(SortOrder {
            column: SortColumn::Date,
            direction: SortDirection::Descending,
        });
        let palette = test_palette();
        let ctx = egui::Context::default();
        let expected_color = strong_text_color_of(&ctx);

        let active_shapes = render_header_frame(&ctx, &panel, true, &palette);
        let inactive_shapes = render_header_frame(&ctx, &panel, false, &palette);

        let active_marks = mark_shapes(&active_shapes, expected_color);
        let inactive_marks = mark_shapes(&inactive_shapes, expected_color);
        assert_eq!(active_marks.len(), 1, "active panel should show one mark");
        assert_eq!(
            inactive_marks.len(),
            1,
            "inactive panel should show its own mark too (F28.7)"
        );
        assert_eq!(
            active_marks[0], inactive_marks[0],
            "the mark should be the same whether or not the panel is active"
        );
    }

    /// Renders `panel` through `show` in a `width`x300 `Ui` (narrower than
    /// [`render_header_frame`]'s fixed 500px, to force the Name column -
    /// `Column::remainder().at_least(40.0)` - down to its 40px floor),
    /// settling over several passes the same way [`show_until_scroll_
    /// settles`] does for the animated scroll, since `egui_extras::
    /// TableBuilder`'s column widths likewise take a few frames to
    /// converge on a new, narrower width. Returns the final pass's shapes.
    fn render_header_frame_at_width(
        ctx: &egui::Context,
        panel: &PanelState,
        width: f32,
        palette: &Palette,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut shapes = Vec::new();
        for _ in 0..8 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(width, 300.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }
        shapes
    }

    /// 5.16 "Header mark"'s documented, ux-reviewer-accepted deviation: "In
    /// a very narrow Name column the mark is clipped together with the
    /// title (`Column::clip(true)`)." At the Name column's 40px floor
    /// (`Column::remainder().at_least(40.0)`, reached once the panel is
    /// narrow enough that the fixed Ext/Size/Date columns leave Name no
    /// more room), "Name" itself (about 34px wide) still fits, but there
    /// isn't room left for `SORT_MARK_GAP` + `SORT_MARK_WIDTH` (11px)
    /// beyond it - so the mark's own clip rect (not just its raw,
    /// unclipped geometry) must cut it off a few pixels in, while the
    /// title's painted rect must stay entirely inside the column, exactly
    /// where it is with no mark at all (sorted by a different column) -
    /// proving `header_title`'s `align_size_within_rect`/`intrinsic_size`
    /// geometry math for the mark never feeds back into the title's own,
    /// already-painted `ui.strong(title)` text or position.
    #[test]
    fn header_mark_in_an_extremely_narrow_name_column_clips_the_mark_not_the_title() {
        let (_dir, mut panel) = panel_with_files(5);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let expected_color = strong_text_color_of(&ctx);
        // Narrow enough that the fixed Ext/Size/Date columns leave the
        // remainder column at its 40px floor (confirmed empirically: the
        // Name column stops shrinking any further below this width).
        const NARROW_WIDTH: f32 = 220.0;

        panel.set_sort_order(SortOrder {
            column: SortColumn::Ext,
            direction: SortDirection::Ascending,
        });
        let unmarked_shapes = render_header_frame_at_width(&ctx, &panel, NARROW_WIDTH, &palette);
        let unmarked_name_rect =
            text_rect(&unmarked_shapes, "Name").expect("'Name' painted with no mark");

        panel.set_sort_order(SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        });
        let marked_shapes = render_header_frame_at_width(&ctx, &panel, NARROW_WIDTH, &palette);
        let marked_name_rect =
            text_rect(&marked_shapes, "Name").expect("'Name' painted with its own mark");

        assert_eq!(
            marked_name_rect, unmarked_name_rect,
            "the title's own painted rect must be identical with or without \
             the mark, even in this very narrow column"
        );
        assert!(
            marked_name_rect.width() < 40.0,
            "sanity: the title itself must fit inside the 40px floor \
             unclipped, got {marked_name_rect:?}"
        );

        let flat = flat_shapes(&marked_shapes);
        let (mark_clip, mark_points) = flat
            .iter()
            .find_map(|(clip, s)| match s {
                egui::Shape::Path(p)
                    if p.closed && p.points.len() == 3 && p.fill == expected_color =>
                {
                    Some((*clip, p.points.clone()))
                }
                _ => None,
            })
            .expect("exactly one mark should be painted on the Name column");
        let mark_right = mark_points
            .iter()
            .map(|p| p.x)
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            mark_right - mark_clip.right() > 1.0,
            "sanity: the mark's own geometry ({mark_right}) should extend \
             past its clip rect's right edge ({}) in this narrow column - \
             otherwise this test isn't exercising the clipped case at all",
            mark_clip.right()
        );
        // The Name column's own floor is `Column::remainder().at_least(40.0)`
        // (5.16's own interface listing), with the column's left edge at 0
        // in this test (the first column) - so the mark's clip rect should
        // end at that 40px floor, a few pixels past the title's own ~34px
        // right edge, not at the mark's full, unclipped 7px-wide geometry.
        assert!(
            (mark_clip.right() - 40.0).abs() <= 1.0,
            "the mark's clip rect should end at the Name column's 40px \
             floor, got {mark_clip:?}"
        );
    }

    /// Same as [`render_header_frame_at_width`], but with `cache` wired in
    /// as this panel's icon cache (T89/F25, UX review finding 16), so
    /// `name_min_width`'s `shows_icons` branch is exercised and
    /// `shrink_date_width`'s icons-on budget is what's under test - the
    /// Name column's own `at_least` floor stays the plain `NAME_MIN_WIDTH`
    /// either way (fix round 3).
    fn render_header_frame_at_width_with_icons(
        ctx: &egui::Context,
        panel: &PanelState,
        width: f32,
        palette: &Palette,
        cache: &mut IconCache,
    ) -> Vec<egui::epaint::ClippedShape> {
        let mut shapes = Vec::new();
        for _ in 0..8 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(width, 300.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette,
                            icons: Some(cache),
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }
        shapes
    }

    /// The clip rect's right edge of the one sort-mark triangle painted in
    /// `shapes` - the same lookup as the inline one in `header_mark_in_an_
    /// extremely_narrow_name_column_clips_the_mark_not_the_title` above,
    /// factored out so [`name_column_floor_is_wider_with_icons_on_in_the_
    /// mid_shrink_band`] below can reuse it for two renders instead of one.
    /// `Column::clip(true)` clips the mark (and the title) to the Name
    /// column's own rect, so this is the column's actual rendered width,
    /// with the column's left edge at 0 (it's the first column).
    fn mark_clip_right(shapes: &[egui::epaint::ClippedShape], color: Color32) -> f32 {
        flat_shapes(shapes)
            .iter()
            .find_map(|(clip, s)| match s {
                egui::Shape::Path(p) if p.closed && p.points.len() == 3 && p.fill == color => {
                    Some(clip.right())
                }
                _ => None,
            })
            .expect("exactly one mark should be painted on the Name column")
    }

    /// The clip rect's own *width* of the first `Shape::Text` shape
    /// (walking into `Shape::Vec` nesting) whose text is exactly `text` -
    /// the same "read the clip, not the shape's own geometry" trick
    /// [`mark_clip_right`] uses for the sort mark, applied instead to a
    /// header title's own text, painted inside the same `Column::
    /// clip(true)` cell. Used below to read the Date header cell's actual
    /// rendered width.
    ///
    /// *Not* the clip rect's right edge (an earlier version of the T89 fix
    /// round 2 regression tests below checked that instead): a clip rect's
    /// right edge can never exceed the enclosing `Ui`'s own clip rect -
    /// `ui.shrink_clip_rect(list_rect)` in `show`, confining everything to
    /// the panel's own width - regardless of whether the column layout
    /// underneath actually overflowed, so asserting `right() <=
    /// panel_width` alone is a tautology that can never catch an overflow
    /// (T89 fix round 3, code reviewer MAJOR). The clip rect's *width*
    /// isn't protected that way: when the Name column claims more than the
    /// table's rendered width can hold, the columns after it (Ext/Size/
    /// Date) are pushed partly or fully past the panel's clip edge, so the
    /// *intersection* that becomes this cell's final clip rect collapses
    /// well below the cell's own un-clipped width - this is what the
    /// regression tests below check against `min_date_w` instead.
    fn header_text_clip_width(shapes: &[egui::epaint::ClippedShape], text: &str) -> f32 {
        flat_shapes(shapes)
            .iter()
            .find_map(|(clip, s)| match s {
                egui::Shape::Text(t) if t.galley.job.text == text => Some(clip.width()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("{text:?} header text should be painted"))
    }

    /// The `min_date_w` floor `show` itself computes this frame -
    /// `column_width(measure_text(ui, ELLIPSIS, font_id))` for the same
    /// `TextStyle::Body` font `show` measures it from - a real `Ui` is
    /// needed for font metrics, same reason [`ui_text_style_height`] above
    /// opens one headless, throwaway pass just to read a style/font value.
    /// Used by the T89 fix round 3 regression tests below to assert the
    /// Date header cell's own clip *width* (not its right edge, which can
    /// never fail - see [`header_text_clip_width`]) stays at least this
    /// wide, rather than collapsing because the table overflowed the panel.
    fn ui_min_date_w(ctx: &egui::Context) -> f32 {
        let mut min_date_w = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let font_id = TextStyle::Body.resolve(ui.style());
            min_date_w = column_width(measure_text(ui, ELLIPSIS, font_id));
        });
        output.textures_delta.clear();
        min_date_w
    }

    /// T89 fix round 2/F25.1 (UX review MAJOR regression, replacing the
    /// pre-fix `name_column_floor_is_wider_with_icons_on_at_a_narrow_width`
    /// test, which asserted the buggy behaviour this fix removes - see
    /// [`icons_on_does_not_widen_the_overflow_threshold`] below for the
    /// regression check itself): at a width inside the shrink band for
    /// *both* an icons-on and an icons-off Name floor (Date shrinking, per
    /// [`shrink_date_width`]'s own budget, but not yet at its own
    /// `min_date_w` floor for either side - see
    /// `overflow_threshold_is_unchanged_by_icons_on`'s own doc comment for
    /// where that floor sits), the Name column's rendered floor is still
    /// the full icons-on `NAME_MIN_WIDTH + icon_slot_w`, wider than the
    /// icons-off `NAME_MIN_WIDTH` floor by the slot's own width - `Column::
    /// remainder()`'s own arithmetic only gives that width back once Date
    /// is already at *its* floor, not before. Also covers the code
    /// reviewer's MINOR 1: with icons on, Date is narrower than its full
    /// width here, and the whole table (Date being the rightmost column)
    /// still stays within the panel.
    #[test]
    fn name_column_floor_is_wider_with_icons_on_in_the_mid_shrink_band() {
        let (_dir, mut panel) = panel_with_files(5);
        panel.set_sort_order(SortOrder {
            column: SortColumn::Name,
            direction: SortDirection::Ascending,
        });
        let palette = test_palette();
        let entry = panel
            .entries
            .iter()
            .find(|e| matches!(e.kind, EntryKind::File))
            .expect("at least one file entry");
        let full_date = row_date_text(entry);
        // Wide enough that Date hasn't hit its own floor for either case
        // (that floor sits at NAME_MIN_WIDTH + ext_w + size_w + min_date_w,
        // ~170px with this test's fixture font metrics - see
        // `overflow_threshold_is_unchanged_by_icons_on`), narrow enough
        // that both Name floors are actually binding (below ~500px, where
        // the fixed Ext/Size/full-Date columns stop leaving Name more room
        // than either floor needs).
        const MID_WIDTH: f32 = 350.0;

        let ctx_off = egui::Context::default();
        let expected_color_off = strong_text_color_of(&ctx_off);
        let off_shapes = render_header_frame_at_width(&ctx_off, &panel, MID_WIDTH, &palette);
        let off_floor = mark_clip_right(&off_shapes, expected_color_off);
        assert!(
            (off_floor - NAME_MIN_WIDTH).abs() <= 1.0,
            "sanity: the icons-off floor should still be the plain \
             NAME_MIN_WIDTH floor, got {off_floor}"
        );

        let (provider, _calls) = FakeIconProvider::empty();
        let ctx_on = egui::Context::default();
        let expected_color_on = strong_text_color_of(&ctx_on);
        let mut cache = IconCache::new(Box::new(provider), &ctx_on);
        let on_shapes = render_header_frame_at_width_with_icons(
            &ctx_on, &panel, MID_WIDTH, &palette, &mut cache,
        );
        let on_floor = mark_clip_right(&on_shapes, expected_color_on);

        let row_height = ui_text_style_height(&ctx_on) + ROW_PADDING;
        let icon_slot_w = ICON_SIZE.min(row_height) + ui_item_spacing_x(&ctx_on);
        let expected_on_floor = NAME_MIN_WIDTH + icon_slot_w;
        assert!(
            (on_floor - expected_on_floor).abs() <= 1.0,
            "the icons-on Name floor should be {expected_on_floor} \
             (NAME_MIN_WIDTH + the icon slot's own width), got {on_floor}"
        );
        assert!(
            on_floor > off_floor + 1.0,
            "the icons-on Name floor ({on_floor}) should be wider than the \
             icons-off one ({off_floor}) in the mid-shrink band"
        );

        // MINOR 1 (code reviewer): Date is narrower than its full width
        // here, and the table (Date being the last column) stays within
        // the panel.
        let rendered_date = painted_rendered_text(&on_shapes, &full_date).unwrap_or_else(|| {
            panic!("the Date column should still paint something at {MID_WIDTH}px, got nothing")
        });
        assert!(
            rendered_date.len() < full_date.len(),
            "Date should be shrunk narrower than its full width ({full_date:?}) \
             in the shrink band, got {rendered_date:?}"
        );
        // The clip rect's right edge can't be used here: it is always
        // clamped to the panel's own clip rect regardless of whether the
        // table actually overflowed (see `header_text_clip_width`'s own
        // doc comment), so instead check that the Date header cell's clip
        // *width* hasn't collapsed below its `min_date_w` floor, which only
        // happens once the Name column ahead of it has claimed more room
        // than the table can hold.
        let min_date_w = ui_min_date_w(&ctx_on);
        let table_width = header_text_clip_width(&on_shapes, "Date");
        assert!(
            table_width >= min_date_w - 0.5,
            "the Date header's clip width ({table_width}) collapsed below \
             its own min width ({min_date_w}) - the table overflowed the \
             panel with icons on at {MID_WIDTH}px"
        );
    }

    /// T89 fix round 2/F25.1 (UX review MAJOR regression): this is the
    /// regression test itself - with icons on, the table must still fit
    /// within the panel at (just above) the same width it always did with
    /// icons off (HEAD's own overflow threshold), not ~24px (one icon
    /// slot) wider the way the first T89 fix made it. See
    /// `overflow_threshold_is_unchanged_by_icons_on` above for the exact
    /// numbers this derives from.
    #[test]
    fn icons_on_does_not_widen_the_overflow_threshold() {
        let (_dir, panel) = panel_with_files(5);
        let palette = test_palette();
        // A few px above the HEAD/icons-off overflow threshold at this
        // panel's real font metrics (`NAME_MIN_WIDTH + ext_w + size_w +
        // min_date_w`, plus the 3 column gaps) - comfortably inside the
        // "giving back the icon slot" regime (where Date is already at its
        // own `min_date_w` floor but the panel is still too narrow for the
        // full icons-on Name floor - see
        // `overflow_threshold_is_unchanged_by_icons_on`'s own doc comment),
        // where the first T89 fix would have made the table overflow but
        // this fix must not.
        const WIDTH_AT_HEAD_THRESHOLD: f32 = 295.0;

        let off_ctx = egui::Context::default();
        let min_date_w = ui_min_date_w(&off_ctx);
        let off_shapes =
            render_header_frame_at_width(&off_ctx, &panel, WIDTH_AT_HEAD_THRESHOLD, &palette);
        // The clip rect's right edge can't be used here - it's always
        // clamped to the panel's own clip rect regardless of whether the
        // table actually overflowed, so it can never catch a regression
        // (see `header_text_clip_width`'s own doc comment). Checking the
        // Date header cell's clip *width* instead is sensitive to that: it
        // collapses well below `min_date_w` once the table overflows,
        // since the columns after the (too-wide) Name column get pushed
        // partly past the panel's own clip edge.
        let off_width = header_text_clip_width(&off_shapes, "Date");
        assert!(
            off_width >= min_date_w - 0.5,
            "sanity: icons off should fit at this width ({off_width} vs \
             min_date_w {min_date_w}) - this has never regressed, so if \
             this itself fails, this test's own width is wrong"
        );

        let (provider, _calls) = FakeIconProvider::empty();
        let on_ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &on_ctx);
        let on_shapes = render_header_frame_at_width_with_icons(
            &on_ctx,
            &panel,
            WIDTH_AT_HEAD_THRESHOLD,
            &palette,
            &mut cache,
        );
        let on_width = header_text_clip_width(&on_shapes, "Date");
        // Not compared against `off_width` directly: per
        // `overflow_threshold_is_unchanged_by_icons_on`'s own doc comment,
        // `date_off`/`date_on` may legitimately disagree this close to the
        // threshold (icons-on's smaller budget can clamp at `min_date_w`
        // a little before icons-off does) - it's only the *total* rendered
        // width that must agree, which is exactly what not overflowing the
        // panel on either side (both assertions here) is a proxy for.
        assert!(
            on_width >= min_date_w - 0.5,
            "the Date header's clip width ({on_width}) collapsed below its \
             own min width ({min_date_w}) with icons on at this width - the \
             table overflowed the panel, exactly what the first T89 fix \
             regressed (it needed ~24px more before it stopped \
             overflowing)"
        );
    }

    /// `ui.spacing().item_spacing.x` as `show` itself would see it on
    /// `ctx`: a real `Ui` is needed to read it, same reason
    /// [`ui_text_style_height`] above opens one headless, throwaway pass
    /// just for a style value.
    fn ui_item_spacing_x(ctx: &egui::Context) -> f32 {
        let mut x = 0.0;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            x = ui.spacing().item_spacing.x;
        });
        output.textures_delta.clear();
        x
    }

    /// The actual, painted (possibly elided) text of the first `Shape::Text`
    /// shape (walking into `Shape::Vec` nesting, same as [`text_rect`]/
    /// [`collect_texts`]) whose *un-truncated source* text (`galley.job.
    /// text`, which egui keeps in full regardless of elision - see
    /// `epaint::Galley::text`'s own doc comment) is exactly `source_text` -
    /// i.e. what actually ends up on screen, by joining every row's own
    /// glyphs (`Row::text()`, which include egui's `…` overflow character
    /// when elided) - or `None` if no such shape was painted at all (e.g.
    /// clipped away entirely in a sub-floor panel width, see
    /// [`shrink_date_width`]'s own doc comment). T58/F1.6 (UX review
    /// finding 11)'s own test seam, mirroring [`text_rect`]/[`text_color`].
    fn painted_rendered_text(
        shapes: &[egui::epaint::ClippedShape],
        source_text: &str,
    ) -> Option<String> {
        fn walk(shape: &egui::Shape, source_text: &str) -> Option<String> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == source_text => Some(
                    text_shape
                        .galley
                        .rows
                        .iter()
                        .map(|r| r.text())
                        .collect::<String>(),
                ),
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, source_text)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, source_text))
    }

    /// T58/F1.6 (UX review finding 11): at a comfortably wide panel width
    /// the Date column is painted in full, unelided (sanity check, so the
    /// narrow-width assertion below is known to actually exercise the new
    /// shrinking behaviour rather than always-on truncation) - but at a
    /// narrow one (310px, matching the 640x420 width the finding was
    /// reproduced at, split into two ~310px-wide panels) the same date text
    /// is truncated with egui's own end-ellipsis, the same mechanism the
    /// Name column already uses for an over-long name (F1.7).
    #[test]
    fn date_column_truncates_with_an_ellipsis_at_a_narrow_panel_width() {
        let (_dir, panel) = panel_with_files(5);
        let palette = test_palette();
        let entry = panel
            .entries
            .iter()
            .find(|e| matches!(e.kind, EntryKind::File))
            .expect("at least one file entry");
        let full_date = row_date_text(entry);
        assert!(
            !full_date.is_empty(),
            "a real file should have a modification time to format"
        );

        let wide_ctx = egui::Context::default();
        let wide_shapes = render_header_frame_at_width(&wide_ctx, &panel, 500.0, &palette);
        assert_eq!(
            painted_rendered_text(&wide_shapes, &full_date),
            Some(full_date.clone()),
            "at a comfortably wide panel width the full Date text should be \
             painted unelided"
        );

        let narrow_ctx = egui::Context::default();
        let narrow_shapes = render_header_frame_at_width(&narrow_ctx, &panel, 310.0, &palette);
        let rendered = painted_rendered_text(&narrow_shapes, &full_date).unwrap_or_else(|| {
            panic!("the Date column should still paint something at 310px, got nothing")
        });
        assert!(
            rendered.ends_with(ELLIPSIS),
            "the Date column's text should be truncated with an ellipsis at \
             a narrow panel width, got {rendered:?}"
        );
        assert!(
            rendered.len() < full_date.len(),
            "the truncated Date text ({rendered:?}) should be shorter than \
             the full text ({full_date:?})"
        );
    }

    /// T58/F1.6 (UX review finding 11): the Date column shrinking into the
    /// available width (previous test) must not come at the cost of the
    /// panel scrollbar - with enough rows to actually need one
    /// (`needs_vscroll`, F1.7's "if there is a scrollbar the column size
    /// should shift"), the scrollbar's track/thumb (Q68, [`scrollbar_track_
    /// rects`]) must still be painted, and stay inside the panel's own
    /// width - not pushed out past its right edge the way the pre-T58 bug
    /// (UX review finding 11) did.
    #[test]
    fn scrollbar_stays_visible_inside_the_panel_at_a_narrow_width_with_overflow() {
        let (_dir, panel) = panel_with_files(40);
        let palette = test_palette();
        let ctx = egui::Context::default();
        const NARROW_WIDTH: f32 = 310.0;
        // `show_until_scroll_settles`'s own 40-pass settle (its own doc
        // comment), at `NARROW_WIDTH` instead of its hardcoded 500px, so
        // `TableBuilder`'s column widths (and so the scrollbar) have
        // converged, the same way that helper already does for its own
        // (wide) scrollbar tests.
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(NARROW_WIDTH, 300.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        true,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }

        let tracks = scrollbar_track_rects(&shapes, &palette);
        assert_eq!(
            tracks.len(),
            1,
            "expected exactly one scrollbar track to be painted with this \
             many entries, got {tracks:?}"
        );
        let track = tracks[0];
        assert!(
            track.right() <= NARROW_WIDTH + 0.5,
            "the scrollbar track's right edge ({}) should stay inside the \
             panel's own width ({NARROW_WIDTH}), not be pushed past it",
            track.right()
        );
        assert!(
            track.width() > 1.0,
            "the scrollbar track should have real, visible width, got \
             {track:?}"
        );
    }

    /// T58/F1.6 (UX review finding 11), tester-added: the two tests above
    /// each exercise one half of the UX review's trickiest combination - a
    /// narrow panel width that elides Date (`date_column_truncates_with_an_
    /// ellipsis_at_a_narrow_panel_width`, with only 5 files, too few to need
    /// a scrollbar) and a scrollbar that must stay visible at a narrow
    /// width (`scrollbar_stays_visible_inside_the_panel_at_a_narrow_width_
    /// with_overflow`, which never checks the Date text itself) - but
    /// neither exercises both at once. That combination is exactly what the
    /// `scrollbar_w` subtraction at the `shrink_date_width` call site
    /// exists for (see its comment there): with a scrollbar also eating
    /// into the available width, if that width weren't subtracted before
    /// computing Date's shrink budget, Date could be sized too wide for
    /// what's actually left once the scrollbar takes its own space,
    /// clipping hard without an ellipsis instead of eliding cleanly.
    #[test]
    fn date_column_truncates_with_an_ellipsis_at_a_narrow_width_with_a_scrollbar() {
        let (_dir, panel) = panel_with_files(40);
        let palette = test_palette();
        let entry = panel
            .entries
            .iter()
            .find(|e| matches!(e.kind, EntryKind::File))
            .expect("at least one file entry");
        let full_date = row_date_text(entry);
        assert!(
            !full_date.is_empty(),
            "a real file should have a modification time to format"
        );

        let ctx = egui::Context::default();
        const NARROW_WIDTH: f32 = 310.0;
        // Same 40-pass settle as `scrollbar_stays_visible_inside_the_panel_
        // at_a_narrow_width_with_overflow`, so `TableBuilder`'s column
        // widths (and the scrollbar) have converged before asserting.
        let mut shapes = Vec::new();
        for _ in 0..40 {
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                ui.allocate_ui(egui::vec2(NARROW_WIDTH, 300.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        true,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            shapes = std::mem::take(&mut output.shapes);
            output.textures_delta.clear();
        }

        // Sanity: this combination actually needs a scrollbar - otherwise
        // this test would silently degrade into the already-covered
        // narrow-but-no-scrollbar case instead of the combination it's
        // meant to exercise.
        let tracks = scrollbar_track_rects(&shapes, &palette);
        assert_eq!(
            tracks.len(),
            1,
            "expected exactly one scrollbar track to be painted with this \
             many entries, got {tracks:?}"
        );

        let rendered = painted_rendered_text(&shapes, &full_date).unwrap_or_else(|| {
            panic!(
                "the Date column should still paint something at \
                 {NARROW_WIDTH}px with a scrollbar present, got nothing"
            )
        });
        assert!(
            rendered.ends_with(ELLIPSIS),
            "the Date column's text should be truncated with an ellipsis at \
             a narrow panel width even with a scrollbar present, got \
             {rendered:?}"
        );
        assert!(
            rendered.len() < full_date.len(),
            "the truncated Date text ({rendered:?}) should be shorter than \
             the full text ({full_date:?})"
        );
    }

    // T207/F41: the panel UI for remote panels.

    /// F41.3/F41 (T207, the parallel of `UNC_COMBO_LABEL`'s own share
    /// tests): a remote panel's combo shows `//` (never a drive letter),
    /// and the header paints `RemoteLoc::shown()`'s own F41.3 display text.
    #[test]
    fn remote_panel_combo_shows_double_slash_and_the_header_text() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let loc = remote_loc_fixture();
        let shown = loc.shown();
        panel.path = PathBuf::from(&shown);
        panel.remote = Some(loc);
        panel.entries = vec![dir("docs"), file("notes.txt", 10, None)];

        let palette = test_palette();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header_shown(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &[],
                &palette,
                &shown,
                None,
                None,
            );
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == REMOTE_COMBO_LABEL),
            "a remote panel's combo should show {REMOTE_COMBO_LABEL:?}, got {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == &shown),
            "a remote panel's header should show its own display text \
             ({shown:?}), got {texts:?}"
        );
    }

    /// Every painted colour (`override_text_color`, falling back to
    /// `fallback_color`) of a `Shape::Text` whose galley text is exactly
    /// `text` - used below to tell a highlighted ("on_accent") drive item
    /// apart from a plain one regardless of the ambient `egui::Context`'s
    /// own default visuals (which a bare `egui::Context::default()` never
    /// matches this app's theme), since `is_selected` being forced `false`
    /// means the real colour painted is the only reliable signal.
    #[cfg(windows)]
    fn text_colors(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Color32> {
        shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Text(t) if t.galley.job.text == text => {
                    Some(t.override_text_color.unwrap_or(t.fallback_color))
                }
                _ => None,
            })
            .collect()
    }

    /// F41/F23.6's parallel (T207, mirroring `share_mounted_on_a_drive_
    /// root_asks_no_drive_key`'s own stronger shape): no drive is ever drawn
    /// selected/highlighted in the buttons row while the active panel is
    /// remote - exercised here by setting `panel.path` to a real local
    /// drive root while `panel.remote` is `Some`, the only way to make
    /// `current_drive` actually match one of `drives` and so give the
    /// `in_remote` guard something real to suppress (a genuine remote
    /// panel's own `path`, `PathBuf::from(loc.shown())`, never matches a
    /// drive root on its own, F41, 5.21 "Where \"remote\" lives").
    #[cfg(windows)]
    #[test]
    fn remote_panel_highlights_no_drive_in_the_buttons_row() {
        let (_dir, mut panel) = panel_on_drive_c();
        panel.path = PathBuf::from(r"C:\");
        panel.remote = Some(remote_loc_fixture());
        let drives = vec![PathBuf::from(r"C:\")];
        let palette = test_palette();

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
            );
        });
        output.textures_delta.clear();

        let colors = text_colors(&output.shapes, "C:");
        assert!(
            !colors.is_empty(),
            "expected a \"C:\" button to be painted in buttons mode"
        );
        assert!(
            colors.iter().all(|c| *c != palette.on_accent),
            "no \"C:\" button should be drawn on_accent (highlighted) while \
             the panel is remote, got {colors:?}"
        );
    }

    /// F41/F23.6's parallel (T207, mirroring `combo_mode_drive_combo_
    /// highlighted_item_uses_on_accent`'s own open-popup dance): with the
    /// drive combo's own popup open, its list's real current-drive item
    /// (`C:`, probed live by `list_drives` the same way that test's own
    /// comment explains) must not be drawn `on_accent`, exercised here by
    /// setting `panel.path` to a real local drive root while `panel.remote`
    /// is `Some` - the only way to make `current_drive` actually match a
    /// real drive and so give the `in_remote` guard something real to
    /// suppress (a genuine remote panel's own `path`,
    /// `PathBuf::from(loc.shown())`, never matches a drive root on its own,
    /// F41, 5.21 "Where \"remote\" lives").
    #[cfg(windows)]
    #[test]
    fn remote_panel_combo_list_highlights_no_drive() {
        let (_dir, mut panel) = panel_on_drive_c();
        panel.path = PathBuf::from(r"C:\");
        panel.remote = Some(remote_loc_fixture());
        let drives: Vec<PathBuf> = Vec::new(); // ignored by DriveSelector::Combo
        let palette = test_palette();

        let ctx = egui::Context::default();
        let mut input = windowed_input();
        input.time = Some(0.0);

        let mut warm_up = ctx.run_ui(input.clone(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &palette,
            );
        });
        warm_up.textures_delta.clear();
        let mut layout = ctx.run_ui(input.clone(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &palette,
            );
        });
        layout.textures_delta.clear();

        let button_rect = text_rect(&layout.shapes, REMOTE_COMBO_LABEL)
            .expect("the closed combo's own \"//\" button should be painted");

        let mut click = click_input(button_rect.center());
        click.time = Some(0.0);
        let mut opened = ctx.run_ui(click, |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &palette,
            );
        });
        opened.textures_delta.clear();

        // The popup's own `Area` first-ever appearance is a sizing pass, so
        // the list is only actually visible from the *next* frame onward
        // (see `combo_mode_drive_combo_highlighted_item_uses_on_accent`'s
        // own comment for the same mechanism).
        let mut first_visible = ctx.run_ui(input, |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &palette,
            );
        });
        first_visible.textures_delta.clear();

        let mut later = windowed_input();
        later.time = Some(1.0);
        let mut output = ctx.run_ui(later, |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Combo,
                &drives,
                &palette,
            );
        });
        output.textures_delta.clear();

        let colors = text_colors(&output.shapes, "C:");
        assert!(
            !colors.is_empty(),
            "expected the open list's real \"C:\" item to be painted"
        );
        assert!(
            colors.iter().all(|c| *c != palette.on_accent),
            "no \"C:\" list item should be drawn on_accent (highlighted) \
             while the panel is remote, got {colors:?}"
        );
    }

    /// F41.19 (T207): the SCP wording for a listing that skipped names
    /// containing a line break, appended to F1.14's own status text.
    #[test]
    fn remote_status_line_appends_the_scp_line_break_suffix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (2, SkipKind::LineBreaks);

        let expected = format!(
            "{} · 2 name(s) with line breaks not shown",
            format_status(&panel.summary())
        );
        let status =
            append_remote_skipped_suffix(format_status(&panel.summary()), 2, SkipKind::LineBreaks);
        assert_eq!(status, expected);
    }

    /// F41.20 (T207): the FTPS wording for a listing that skipped lines the
    /// client could not parse, appended to F1.14's own status text.
    #[test]
    fn remote_status_line_appends_the_ftps_unparsable_line_suffix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let panel = PanelState::open(dir.path().to_path_buf()).expect("open");

        let expected = format!(
            "{} · 1 line(s) the server sent could not be read",
            format_status(&panel.summary())
        );
        let status = append_remote_skipped_suffix(
            format_status(&panel.summary()),
            1,
            SkipKind::UnparsableLines,
        );
        assert_eq!(status, expected);
    }

    /// T207 review MINOR 1 (code reviewer): the two tests above only call
    /// `append_remote_skipped_suffix` directly - nothing would fail if
    /// `show`'s own wiring (`panel.remote_skipped`, matched just above
    /// `append_remote_skipped_suffix`'s call site) were deleted. Drives the
    /// real `show` with `remote_skipped` actually set and checks the full,
    /// suffixed text is what gets painted - wide enough (600px) that the
    /// suffix is never truncated, so exact string equality is meaningful.
    #[test]
    fn remote_panel_status_line_wiring_paints_the_skipped_suffix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (2, SkipKind::LineBreaks);
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();
        let expected = format!(
            "{} · 2 name(s) with line breaks not shown",
            format_status(&panel.summary())
        );

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(600.0, 500.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &shown_path,
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == &expected),
            "expected the full suffixed F1.14 status text to be painted \
             via `show` itself, got {texts:?}"
        );
    }

    /// F23.3's own pending-status mechanism (`PanelChrome::pending`) is
    /// generic over what started the read - F41's remote reads reuse it
    /// unchanged (5.21), so a remote panel's pending text is shown exactly
    /// like a share's, in place of F1.14's text (T197's own worker wiring,
    /// confirmed here to still hold for a panel whose `remote` is `Some`).
    /// `PENDING_TEXT` is `AppState::start_remote_open`'s own real F41.2 text
    /// (`format!("Connecting to {}...", server.address())`, which - unlike
    /// `address_with_user` - leaves the user name out), not a hand-typed
    /// guess at it (review MINOR 3).
    #[test]
    fn remote_panel_pending_status_replaces_f1_14_text() {
        const PENDING_TEXT: &str = "Connecting to sftp://srv...";
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.remote = Some(remote_loc_fixture());
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(PENDING_TEXT),
                        shown_path: &shown_path,
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == PENDING_TEXT),
            "the pending status text should replace F1.14's own text, got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains("file(s)")),
            "F1.14's own status text should not be painted while a pending \
             status is shown, got {texts:?}"
        );
    }

    /// F19.7 (T207, the same invariant `share_list_does_not_move_the_table_
    /// or_the_status_band` checks for a share): a remote panel must not move
    /// the table area or the status band, compared with an ordinary local
    /// panel that happens to have the same row count - only `path`/`remote`/
    /// `entries`/`shown_path` differ between the two renders below, nothing
    /// about the table/status layout itself.
    #[test]
    fn remote_panel_does_not_move_the_table_or_the_status_band() {
        let tempdir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(tempdir.path().join(name), b"x").expect("write");
        }
        // Three rows: `..`, `a.txt`, `b.txt` - the same row count as the
        // two-entry remote listing below (`docs`, `notes.txt`) plus its own
        // `[..]` row.
        let local_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let mut remote_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let loc = remote_loc_fixture();
        let shown = loc.shown();
        remote_panel.path = PathBuf::from(&shown);
        remote_panel.remote = Some(loc);
        remote_panel.entries = vec![parent(), dir("docs"), file("notes.txt", 10, None)];
        let palette = test_palette();

        fn render(panel: &PanelState, palette: &Palette, shown_path: &str) -> (egui::Rect, f32) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(300.0, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path,
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();

            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom)
        }

        let local_shown = local_panel.path.display().to_string();
        let (table_local, bottom_local) = render(&local_panel, &palette, &local_shown);
        let (table_remote, bottom_remote) = render(&remote_panel, &palette, &shown);

        assert_eq!(
            table_local, table_remote,
            "the table area must sit in exactly the same place for a remote \
             panel as for a local folder with the same row count"
        );
        assert_eq!(
            bottom_local, bottom_remote,
            "the panel's own bottom edge (the status band's bottom edge) \
             must not move either"
        );
    }

    /// T207 review MAJOR follow-up: the test above never actually sets
    /// `remote_skipped`, so it could not have caught the wrapping/overflow
    /// bug both reviewers independently found - re-checks the exact same
    /// invariant, but at [`measured_min_table_width`]'s own narrow floor and
    /// with a large `remote_skipped` count set on the remote panel (F41.20's
    /// FTPS wording). After the `.truncate()` fix, the suffix is cut to one
    /// row with an ellipsis rather than wrapping onto a second one, so the
    /// table/status band geometry must still match a local panel's exactly,
    /// at the narrowest width this app actually renders at.
    #[test]
    fn remote_panel_with_a_skipped_suffix_does_not_move_the_table_or_the_status_band_at_a_narrow_width(
    ) {
        let tempdir = tempfile::tempdir().expect("tempdir");
        for name in ["a.txt", "b.txt"] {
            std::fs::write(tempdir.path().join(name), b"x").expect("write");
        }
        let local_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let mut remote_panel = PanelState::open(tempdir.path().to_path_buf()).expect("open");
        let loc = remote_loc_fixture();
        let shown = loc.shown();
        remote_panel.path = PathBuf::from(&shown);
        remote_panel.remote = Some(loc);
        remote_panel.entries = vec![parent(), dir("docs"), file("notes.txt", 10, None)];
        remote_panel.remote_skipped = (123_456, SkipKind::UnparsableLines);
        let palette = test_palette();
        let width = measured_min_table_width(&egui::Context::default());

        fn render(
            panel: &PanelState,
            palette: &Palette,
            shown_path: &str,
            width: f32,
        ) -> (egui::Rect, f32) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(width, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path,
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();

            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom)
        }

        let local_shown = local_panel.path.display().to_string();
        let (table_local, bottom_local) = render(&local_panel, &palette, &local_shown, width);
        let (table_remote, bottom_remote) = render(&remote_panel, &palette, &shown, width);

        assert_eq!(
            table_local, table_remote,
            "a huge skipped-count suffix at a narrow width must not move \
             the table area, compared with a local folder with the same \
             row count"
        );
        assert_eq!(
            bottom_local, bottom_remote,
            "the panel's own bottom edge (the status band's bottom edge) \
             must not move either, even with a huge skipped-count suffix"
        );
    }

    /// The painted `Shape::Text` whose galley text (`galley.job.text`, the
    /// full un-elided input, per [`egui::epaint::Galley`]'s own contract)
    /// *contains* `needle`, together with its painted rect, whether egui
    /// actually elided it (`Galley::elided`), and how many rows it laid out
    /// (`Galley::rows.len()`) - the same proof-of-truncation shape
    /// `ui/ops_strip.rs`'s own `text_shape_containing` uses, extended with
    /// the row count this module's own MAJOR fix needs (T207 review).
    ///
    /// Uses `TextShape::visual_bounding_rect()` for the painted rect, not
    /// `Rect::from_min_size(text_shape.pos, text_shape.galley.size())`: this
    /// label's `halign` is `Center` (`centered`'s justified layout, F1.14),
    /// for which `pos` is the anchor `rect.center_top()`
    /// (`egui::widgets::Label::layout_in_ui`'s own `match galley.job.halign`),
    /// not the galley's top-left corner - naively combining it with
    /// `galley.size()` (itself stretched to the job's full `wrap.max_width`
    /// by `justify`, regardless of the actual, possibly-elided, glyph
    /// content) overstates the painted rect by about half the available
    /// width and shifts it right by the same amount, which is exactly what a
    /// first, buggy version of this helper did - the real, tight glyph ink
    /// `visual_bounding_rect()` reports is in fact fully inside the panel,
    /// confirmed with a throwaway diagnostic test against this exact fixture
    /// before writing this comment.
    fn text_shape_containing(
        shapes: &[egui::epaint::ClippedShape],
        needle: &str,
    ) -> Option<(egui::Rect, bool, usize)> {
        fn walk(shape: &egui::Shape, needle: &str) -> Option<(egui::Rect, bool, usize)> {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text.contains(needle) => {
                    Some((
                        text_shape.visual_bounding_rect(),
                        text_shape.galley.elided,
                        text_shape.galley.rows.len(),
                    ))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, needle)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, needle))
    }

    /// T207 review MAJOR: before this fix, `ui.label` (no explicit wrap
    /// mode) defaulted to `TextWrapMode::Wrap` under `centered`'s vertical
    /// `centered_and_justified` layout (`Ui::wrap_mode`'s own
    /// "layout.is_vertical() -> Wrap" rule, since `centered`'s `main_dir` is
    /// `Direction::TopDown`), so a long F41.19/F41.20 suffix at a narrow
    /// panel width wrapped onto a second, visibly justified-and-stretched
    /// line that spilled past the status band's fixed `Size::exact(status_h)`
    /// height. With `.truncate()`, a huge skipped count (123456) at
    /// [`measured_min_table_width`]'s own narrow floor must instead stay
    /// exactly one row, elided with "…", and sit fully within the status
    /// band's own y-range (the same band
    /// `status_band_is_one_text_line_tall_with_even_padding` measures) - no
    /// different from a local panel's own status row position.
    #[test]
    fn remote_status_line_with_a_large_skipped_count_stays_one_line_within_the_status_band() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (123_456, SkipKind::UnparsableLines);
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();

        let ctx = egui::Context::default();
        let width = measured_min_table_width(&ctx);
        let mut strip_gap = 0.0;
        let mut given_bottom = 0.0;
        let mut panel_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            strip_gap = ui.spacing().item_spacing.y;
            let resp = ui.allocate_ui(egui::vec2(width, 500.0), |ui| {
                panel_rect = ui.max_rect();
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &shown_path,
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
            given_bottom = resp.response.rect.bottom();
        });
        output.textures_delta.clear();

        let table_bottom = output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect.bottom()),
                _ => None,
            })
            .expect("the table background must be painted");
        let band_top = table_bottom + strip_gap;

        let (rect, elided, rows) =
            text_shape_containing(&output.shapes, "line(s) the server sent could not be read")
                .expect("the status line's F41.20 suffix should be painted");

        assert_eq!(
            rows, 1,
            "a huge skipped count at a narrow width must stay one row, not \
             wrap onto a second one, got {rows} rows at rect {rect:?}"
        );
        assert!(
            elided,
            "a huge skipped count at a narrow width should be truncated \
             with an ellipsis, not silently fit or wrap"
        );
        assert!(
            rect.right() <= panel_rect.right() + 0.5,
            "the status text must stay within the panel's own width, got \
             {rect:?} vs panel {panel_rect:?}"
        );
        assert!(
            rect.top() >= band_top - 0.5 && rect.bottom() <= given_bottom + 0.5,
            "the status text must stay within the status band's own \
             y-range ({band_top}..{given_bottom}), matching a local panel's \
             status row position, got {rect:?}"
        );
    }

    // ---- T207 independent tester pass: new acceptance coverage ---------

    /// T207 independent acceptance (criterion 1): finds the exact digit-
    /// count boundary, at a width this app actually uses for an ordinary
    /// (non-minimum) window - deliberately *not*
    /// [`measured_min_table_width`]'s own narrow floor, which
    /// `remote_status_line_with_a_large_skipped_count_stays_one_line_within_
    /// the_status_band` already covers - where the F41.20 suffix's own text
    /// first stops fitting on one line. Before the MAJOR fix, this would
    /// have wrapped onto a visibly justified second line and overflowed the
    /// status band's fixed height, even at a perfectly ordinary window
    /// width, not just an extreme minimum one; `.truncate()` must instead
    /// keep it one row with a trailing ellipsis starting at exactly this
    /// boundary, and must leave the row just below the boundary completely
    /// untouched (no ellipsis, no truncation - the common case where the
    /// suffix simply fits).
    #[test]
    fn remote_status_suffix_truncates_right_at_the_digit_count_boundary_at_a_normal_width() {
        const WIDTH: f32 = 500.0;

        fn repunit(digits: u32) -> usize {
            (0..digits).fold(0usize, |acc, _| acc * 10 + 1)
        }

        fn render_at(skipped: usize) -> (bool, usize, String, String) {
            let dir = tempfile::tempdir().expect("tempdir");
            let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
            panel.remote = Some(remote_loc_fixture());
            panel.remote_skipped = (skipped, SkipKind::UnparsableLines);
            let palette = test_palette();
            let shown_path = panel.path.display().to_string();
            let full_status = append_remote_skipped_suffix(
                format_status(&panel.summary()),
                skipped,
                SkipKind::UnparsableLines,
            );

            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(WIDTH, 500.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path: &shown_path,
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
            });
            output.textures_delta.clear();

            let (_, elided, rows) = text_shape_containing(&output.shapes, &full_status)
                .expect("the status line should be painted");
            let rendered = painted_rendered_text(&output.shapes, &full_status)
                .expect("the status line should be painted");
            (elided, rows, rendered, full_status)
        }

        // Sanity: a comfortably small count fits whole at this width - the
        // common case the MAJOR fix must not regress.
        let (elided, rows, rendered, full) = render_at(2);
        assert!(
            !elided && rows == 1 && rendered == full,
            "a short suffix should not be elided at a normal width, got \
             elided={elided}, rows={rows}, rendered={rendered:?} vs {full:?}"
        );

        // Find the smallest digit count whose suffix no longer fits.
        let mut boundary_digits = None;
        for digits in 1..=20u32 {
            let (elided, rows, _, _) = render_at(repunit(digits));
            assert_eq!(
                rows, 1,
                "the suffix must never wrap onto a second row, even while \
                 searching for the truncation boundary (digits={digits})"
            );
            if elided {
                boundary_digits = Some(digits);
                break;
            }
        }
        let boundary_digits = boundary_digits.unwrap_or_else(|| {
            panic!(
                "expected some digit count up to 20 (usize's own practical \
                 ceiling) to overflow a {WIDTH}px status line; none did - \
                 this test's own WIDTH may need adjusting"
            )
        });

        // Just below the boundary: still whole, not elided.
        if boundary_digits > 1 {
            let (elided, rows, rendered, full) = render_at(repunit(boundary_digits - 1));
            assert!(
                !elided && rows == 1 && rendered == full,
                "one digit narrower than the boundary should still fit \
                 whole, got elided={elided}, rows={rows}, rendered={rendered:?}"
            );
        }

        // At the boundary: truncated, not wrapped.
        let (elided, rows, rendered, full) = render_at(repunit(boundary_digits));
        assert!(
            elided && rows == 1,
            "right at the boundary the suffix should be truncated to one \
             row with an ellipsis, not wrapped, got elided={elided}, rows={rows}"
        );
        assert!(
            rendered.ends_with(ELLIPSIS),
            "the truncated status line should end with the ellipsis, got {rendered:?}"
        );
        assert!(
            rendered.chars().count() < full.chars().count(),
            "the truncated text ({rendered:?}) should have fewer characters \
             than the full text ({full:?}) - comparing character counts, \
             not byte lengths, since the single multi-byte ellipsis \
             character can be close in *byte* length to the handful of \
             ASCII characters it replaces"
        );
    }

    /// T207 independent acceptance (criterion 5): a remote listing that
    /// skipped nothing at all (`SkipKind::None`) must paint exactly F1.14's
    /// own status text, with no "· 0 ..." suffix of any kind appended -
    /// `append_remote_skipped_suffix`'s `None` arm returns `status`
    /// completely unchanged; this proves `show`'s own wiring really reaches
    /// that arm for a real remote panel, not just the function in isolation
    /// (`remote_status_line_appends_the_scp_line_break_suffix` and its FTPS
    /// sibling above only ever call the function directly).
    #[test]
    fn remote_panel_with_skipkind_none_paints_f1_14_text_with_no_suffix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.remote = Some(remote_loc_fixture());
        panel.remote_skipped = (0, SkipKind::None);
        let palette = test_palette();
        let shown_path = panel.path.display().to_string();
        let expected = format_status(&panel.summary());
        assert!(
            !expected.contains('·'),
            "sanity: F1.14's own text for an empty folder has no '·' in it"
        );

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(600.0, 500.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &shown_path,
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            texts.iter().any(|t| t == &expected),
            "expected F1.14's own unmodified status text to be painted, \
             got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains('·')),
            "no '· ...' suffix of any kind should be painted for \
             SkipKind::None, got {texts:?}"
        );
    }

    /// T207 independent acceptance (criterion 5, other half): the "skipped
    /// == 0 paired with a non-None kind" combination that
    /// `PanelState::remote_skipped`'s own doc comment calls out as
    /// impossible "by `RemoteListing::skipped_kind`'s own contract" - every
    /// real listing route (`scp.rs::parse_ls_at`, `ftps.rs::parse_mlsd`/
    /// `parse_list`) only ever moves `skipped_kind` away from `None` in the
    /// same branch that increments `skipped`, so this combination is never
    /// reachable through any real `RemoteListing` - only by setting
    /// `PanelState::remote_skipped` directly, as this test does (it is a
    /// `pub` field with no invariant-checking setter). This documents,
    /// rather than "fixes", what `append_remote_skipped_suffix` actually
    /// does if this state were ever reached anyway: it matches on `kind`
    /// alone, so it appends "· 0 ..." regardless of the count being zero.
    /// There is no reachable path to this today, but pinning the actual
    /// behaviour means a future change to that contract would show up here
    /// rather than flowing through silently.
    #[test]
    fn append_remote_skipped_suffix_with_zero_skipped_and_a_non_none_kind_still_appends_a_suffix() {
        let status = "0 k / 0 k in 0 / 0 file(s)".to_string();

        assert_eq!(
            append_remote_skipped_suffix(status.clone(), 0, SkipKind::LineBreaks),
            format!("{status} · 0 name(s) with line breaks not shown"),
            "documenting today's actual (unreachable in practice through any \
             real listing) behaviour for skipped == 0 with a non-None kind"
        );
        assert_eq!(
            append_remote_skipped_suffix(status.clone(), 0, SkipKind::UnparsableLines),
            format!("{status} · 0 line(s) the server sent could not be read"),
            "documenting today's actual (unreachable in practice through any \
             real listing) behaviour for skipped == 0 with a non-None kind"
        );
    }

    /// T207 independent acceptance (criterion 2): a long remote server
    /// address/path (needing the header's own front elision, F1.9/T44) and a
    /// large F41.20 skipped-suffix count (needing the status line's own end
    /// truncation, this task's MAJOR fix) at once, at a narrow panel width -
    /// neither corrupts or displaces the other, and the status band still
    /// doesn't overflow (F19.7), exactly as it must with either alone.
    #[test]
    fn remote_panel_with_a_long_path_and_a_long_skipped_suffix_do_not_corrupt_each_other_at_a_narrow_width(
    ) {
        let loc = crate::remote::RemoteLoc {
            server: crate::remote::ServerKey {
                scheme: crate::remote::Scheme::Sftp,
                user: "bob".to_string(),
                host: "a-very-long-example-hostname-for-this-fixture.example.corp.internal"
                    .to_string(),
                host_shown: "a-very-long-example-hostname-for-this-fixture.example.corp.internal"
                    .to_string(),
                port: crate::remote::Scheme::Sftp.default_port(),
            },
            path: crate::remote::RemotePath::root()
                .child("srv")
                .child("data")
                .child("projects")
                .child("2024")
                .child("quarterly-reports")
                .child("archive-folder-with-a-fairly-long-name"),
        };
        let shown = loc.shown();
        assert!(
            shown.len() > 100,
            "sanity: this fixture's own shown path should be long enough to \
             actually need front elision, got {shown:?} ({} chars)",
            shown.len()
        );

        let dir = tempfile::tempdir().expect("tempdir");
        let mut panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        panel.path = PathBuf::from(&shown);
        panel.remote = Some(loc);
        panel.remote_skipped = (123_456, SkipKind::UnparsableLines);
        let palette = test_palette();
        let width = measured_min_table_width(&egui::Context::default());

        let local_panel = PanelState::open(dir.path().to_path_buf()).expect("open");
        let local_shown = local_panel.path.display().to_string();

        fn render(
            panel: &PanelState,
            palette: &Palette,
            shown_path: &str,
            width: f32,
        ) -> (egui::Rect, f32, Vec<egui::epaint::ClippedShape>) {
            let ctx = egui::Context::default();
            let mut given_bottom = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                let resp = ui.allocate_ui(egui::vec2(width, 500.0), |ui| {
                    let _ = show(
                        ui,
                        panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: None,
                            shown_path,
                            path_edit: None,
                            palette,
                            icons: None,
                            drop_target: false,
                            connecting: None,
                        },
                    );
                });
                given_bottom = resp.response.rect.bottom();
            });
            output.textures_delta.clear();
            let table_rect = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Rect(r) if r.fill == palette.list_background => Some(r.rect),
                    _ => None,
                })
                .expect("the table background must be painted");
            (table_rect, given_bottom, output.shapes)
        }

        let (table_local, bottom_local, _) = render(&local_panel, &palette, &local_shown, width);
        let (table_remote, bottom_remote, remote_shapes) = render(&panel, &palette, &shown, width);

        assert_eq!(
            table_local, table_remote,
            "a long path plus a long skipped suffix together must not move \
             the table area, compared with a local folder"
        );
        assert_eq!(
            bottom_local, bottom_remote,
            "the status band's bottom edge must not move either"
        );

        // The header shows its own front-elided text (shorter than the full
        // `shown`, starting with the ellipsis) - never the raw, un-elided
        // `shown` text verbatim (far too long to fit this narrow a panel).
        // At this narrow a width, `elide_path_front` drops whole leading
        // components first and, once even "ellipsis + separator + the last
        // whole component" no longer fits, falls back to eliding the last
        // component itself character by character - so only the *tail end*
        // of it (not necessarily the whole component) is guaranteed to
        // survive; `"long-name"` is a short, guaranteed-kept suffix of this
        // fixture's own trailing component
        // ("archive-folder-with-a-fairly-long-name").
        let header_texts = collect_texts(&remote_shapes);
        assert!(
            !header_texts.iter().any(|t| t == &shown),
            "the full, un-elided path text should not be painted at this \
             narrow a width, got {header_texts:?}"
        );
        let elided_header = header_texts
            .iter()
            .find(|t| t.ends_with("long-name"))
            .unwrap_or_else(|| {
                panic!(
                    "expected a front-elided header text ending in at least \
                     the tail of the trailing path component, got {header_texts:?}"
                )
            });
        assert!(
            elided_header.starts_with(ELLIPSIS),
            "the header's front elision should start with the ellipsis, \
             got {elided_header:?}"
        );
        assert!(
            elided_header.chars().count() < shown.chars().count(),
            "the elided header text should be shorter than the full path"
        );

        // The status line's own suffix is still painted as one truncated
        // row, not wrapped, and not mixed into the header's own text shape.
        let (_, elided, rows) =
            text_shape_containing(&remote_shapes, "line(s) the server sent could not be read")
                .expect("the status line's F41.20 suffix should be painted");
        assert_eq!(
            rows, 1,
            "the status line must stay one row even alongside a long header path"
        );
        assert!(
            elided,
            "the huge skipped count should still be truncated with an ellipsis"
        );
        assert!(
            !elided_header.contains("line(s)"),
            "the header's own text must not have absorbed any of the \
             status line's suffix text, got {elided_header:?}"
        );
    }

    /// T207 independent acceptance (criterion 4): the no-drive-highlight
    /// rule must keep working correctly as a single panel *transitions*
    /// between states, not just when freshly constructed in one state - a
    /// panel that was share-mounted, then becomes remote, then drops back to
    /// a plain local drive, with `path` deliberately left on a real `C:\`
    /// drive root throughout (the same trick `remote_panel_highlights_no_
    /// drive_in_the_buttons_row` above uses) so `current_drive` genuinely
    /// matches `drives` at every step - the only way any of this is a real
    /// test of the guard rather than an accident of `current_drive` being
    /// `None` anyway.
    #[cfg(windows)]
    #[test]
    fn drive_highlight_updates_correctly_when_toggling_between_share_remote_and_local_drive_states()
    {
        let (_dir, mut panel) = panel_on_drive_c();
        panel.path = PathBuf::from(r"C:\");
        let drives = vec![PathBuf::from(r"C:\")];
        let palette = test_palette();

        fn is_highlighted(panel: &PanelState, drives: &[PathBuf], palette: &Palette) -> bool {
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(windowed_input(), |ui| {
                let _ = path_header(
                    ui,
                    panel,
                    Side::Left,
                    true,
                    DriveSelector::Buttons,
                    drives,
                    palette,
                );
            });
            output.textures_delta.clear();
            let colors = text_colors(&output.shapes, "C:");
            assert!(
                !colors.is_empty(),
                "expected a \"C:\" button to be painted in every state of \
                 this test"
            );
            colors.contains(&palette.on_accent)
        }

        // Step 1: share-mounted (`floor = Some`, `remote = None`).
        panel.floor = Some(PathBuf::from(r"C:\"));
        panel.remote = None;
        assert!(
            !is_highlighted(&panel, &drives, &palette),
            "no drive should be highlighted while the panel is share-mounted"
        );

        // Step 2: remote (`floor = None`, `remote = Some`) - the share state
        // must not have left any stale `floor` behind that would otherwise
        // keep suppressing the highlight for the wrong reason.
        panel.floor = None;
        panel.remote = Some(remote_loc_fixture());
        assert!(
            !is_highlighted(&panel, &drives, &palette),
            "no drive should be highlighted while the panel is remote"
        );

        // Step 3: back to a plain local drive (`floor = None`,
        // `remote = None`) - the highlight must come back; neither the
        // earlier share nor remote state should leave any stale suppression
        // behind.
        panel.remote = None;
        assert!(
            is_highlighted(&panel, &drives, &palette),
            "the current drive should be highlighted again once the panel \
             is a plain local drive, with no stale suppression left over \
             from the earlier share/remote states"
        );
    }

    /// T207 independent acceptance (criterion 6): `DriveSelector::Buttons`
    /// has no combo box at all (`path_header_shown`'s own doc comment: "In
    /// `DriveSelector::Buttons` mode... the combo box is not shown at
    /// all") - so there is no "//" (or "\\") text to paint there in the
    /// first place. A remote panel in buttons mode shows only its
    /// drive-letter buttons (already covered for the no-highlight rule by
    /// `remote_panel_highlights_no_drive_in_the_buttons_row` above) and
    /// never paints [`REMOTE_COMBO_LABEL`] anywhere. This is the independent
    /// check that buttons mode genuinely needs no "//" rendering of its own,
    /// rather than assuming it from the combo-mode tests above.
    #[cfg(windows)]
    #[test]
    fn buttons_mode_remote_panel_never_paints_the_double_slash_combo_label() {
        let (_dir, mut panel) = panel_on_drive_c();
        panel.path = PathBuf::from(r"C:\");
        panel.remote = Some(remote_loc_fixture());
        let drives = vec![PathBuf::from(r"C:\")];
        let palette = test_palette();

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            let _ = path_header(
                ui,
                &panel,
                Side::Left,
                true,
                DriveSelector::Buttons,
                &drives,
                &palette,
            );
        });
        output.textures_delta.clear();

        let texts = collect_texts(&output.shapes);
        assert!(
            !texts.iter().any(|t| t == REMOTE_COMBO_LABEL),
            "DriveSelector::Buttons has no combo box at all, so it should \
             never paint {REMOTE_COMBO_LABEL:?}, got {texts:?}"
        );
    }

    // F51.2/T270 (5.28, Q322/Q324/Q325): the Connecting view itself, driven
    // straight through `show`/`PanelChrome::connecting` with a plain,
    // hand-built `ConnectingView` fixture - no `AppState`/networking is
    // needed at all, since `ConnectingView`'s own fields are already a
    // read-only, fully-public snapshot (`connecting_view`'s own doc
    // comment). The Cancel-click-through-`AppState` and Esc/Tab end-to-end
    // behaviour (F51.4/F51.8) are covered separately, through a real
    // pending connect, in `ui/mod.rs`'s own `t270_connecting_view_tests`.

    use crate::connecting::ConnectLine;

    /// Every position (walking into `Shape::Vec` nesting, same as
    /// [`text_rect`]) a `Shape::Text` shape whose text is exactly `text` is
    /// painted at - unlike `text_rect`, which only reports the first match,
    /// this is for text that may legitimately be painted more than once
    /// (e.g. two panels built with the same fixture names) and the caller
    /// cares about *where*, not just *whether*.
    fn text_positions(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Pos2> {
        fn walk(shape: &egui::Shape, text: &str, out: &mut Vec<egui::Pos2>) {
            match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => {
                    out.push(text_shape.pos);
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, text, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, text, &mut out);
        }
        out
    }

    /// Every `ClippedShape::clip_rect` a `Shape::Text` shape whose text is
    /// exactly `text` was actually painted with (walking into `Shape::Vec`
    /// nesting, via [`flat_shapes`]) - used below to check that a specific,
    /// named shape (not every shape `show` happens to paint, which also
    /// includes the path header/status line built outside this function's
    /// own clip - those are bounded by the real app's `CentralPanel`/
    /// `Ui::columns` instead, not by this test's own plain `ui.allocate_ui`)
    /// is confined to a given rect.
    fn text_clip_rects(shapes: &[egui::epaint::ClippedShape], text: &str) -> Vec<egui::Rect> {
        flat_shapes(shapes)
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                egui::Shape::Text(text_shape) if text_shape.galley.job.text == text => Some(clip),
                _ => None,
            })
            .collect()
    }

    /// Code review MINOR 4/T270: the same lookup as [`text_clip_rects`],
    /// further narrowed to shapes whose own painted position lies inside
    /// `area` - needed for the heading specifically, since its text
    /// (`view.title`) is deliberately the same string the F23.3 status line
    /// below the table shows while a network read is pending, and that
    /// status line's own copy, in this test module's plain `ui.allocate_ui`
    /// harness (unlike the real app's `CentralPanel`), is painted with no
    /// clip at all - [`text_clip_rects`]'s own doc comment above notes the
    /// same harness limitation. Restricting to shapes positioned inside the
    /// view's own table-area rect picks out the real heading unambiguously.
    fn text_clip_rects_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        area: egui::Rect,
    ) -> Vec<egui::Rect> {
        flat_shapes(shapes)
            .into_iter()
            .filter_map(|(clip, shape)| match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && area.contains(text_shape.pos) =>
                {
                    Some(clip)
                }
                _ => None,
            })
            .collect()
    }

    /// F51.2 (T270): with the active (Left) panel's `connecting` set, the
    /// table cell draws the view instead of `TableBuilder` - inside Left's
    /// own table-area rect, the heading, a log line's own text and its
    /// `0.0 s`-style time, and `Cancel` are all painted, and *no* old file
    /// name is; the Right panel, built right alongside it with no
    /// `connecting` of its own (`ui.columns(2, ..)`, the same split `ui/
    /// mod.rs::frame` itself uses for the two real panels), still shows its
    /// own file names in its own table-area rect. Both panels are built
    /// from `panel_with_files(2)`, deliberately with the *same* file names
    /// on both sides (`f000`/`f001`) - what this proves is *where* a name
    /// is (or is not) painted, not that the two panels' own names differ.
    #[test]
    fn connecting_view_replaces_only_the_shown_sides_table_with_no_old_rows() {
        let (_left_dir, left_panel) = panel_with_files(2);
        let (_right_dir, right_panel) = panel_with_files(2);
        let palette = test_palette();
        let title = "Connecting to \\\\srv\\share...";
        let lines = vec![
            ConnectLine {
                at: Duration::ZERO,
                text: "Opening \\\\srv\\share...".to_string(),
            },
            ConnectLine {
                at: Duration::from_millis(400),
                text: "Connected.".to_string(),
            },
        ];

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(windowed_input(), |ui| {
            ui.columns(2, |columns| {
                let _ = show(
                    &mut columns[0],
                    &left_panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(title),
                        shown_path: &left_panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: Some(ConnectingView {
                            title,
                            lines: &lines,
                        }),
                    },
                );
                let _ = show(
                    &mut columns[1],
                    &right_panel,
                    Side::Right,
                    false,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &right_panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        output.textures_delta.clear();

        let table_rects = table_area_rects(&output.shapes, &palette);
        assert_eq!(
            table_rects.len(),
            2,
            "both panels should paint their own table-area fill, got {table_rects:?}"
        );
        let left_rect = *table_rects
            .iter()
            .min_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("sanity: at least one table-area rect");
        let right_rect = *table_rects
            .iter()
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .expect("sanity: at least one table-area rect");

        let in_left = |text: &str| {
            text_positions(&output.shapes, text)
                .iter()
                .any(|p| left_rect.contains(*p))
        };
        let in_right = |text: &str| {
            text_positions(&output.shapes, text)
                .iter()
                .any(|p| right_rect.contains(*p))
        };

        assert!(
            in_left(title),
            "the heading should be painted inside Left's table-area rect"
        );
        assert!(
            in_left("Opening \\\\srv\\share..."),
            "a log line's own text should be painted inside Left's table-area rect"
        );
        assert!(
            in_left("0.0 s"),
            "the first line's \"0.0 s\"-style time should be painted inside \
             Left's table-area rect"
        );
        assert!(
            in_left("Cancel"),
            "the Cancel button's label should be painted inside Left's \
             table-area rect"
        );
        assert!(
            !in_left("f000") && !in_left("f001"),
            "no old file name should be painted inside Left's table-area \
             rect while the view is shown"
        );
        assert!(
            in_right("f000") || in_right("f001"),
            "Right's table-area rect should still show its own file names"
        );
    }

    /// F51.2/Q324 (T270): the Connecting view's background rect (the
    /// `list_background` fill with the container radius) is exactly the
    /// table area's own rect from a normal render of the same panel size -
    /// not an overlay of a different size. Rendered at a fixed, identical
    /// `ui.allocate_ui` size both times, on two independent contexts.
    #[test]
    fn connecting_views_background_rect_is_exactly_the_plain_table_areas_rect() {
        let (_dir, panel) = panel_with_files(5);
        let palette = test_palette();
        let size = egui::vec2(400.0, 400.0);

        let ctx_plain = egui::Context::default();
        let mut plain_out = ctx_plain.run_ui(Default::default(), |ui| {
            ui.allocate_ui(size, |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: None,
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: None,
                    },
                );
            });
        });
        plain_out.textures_delta.clear();
        let plain_rects = table_area_rects(&plain_out.shapes, &palette);
        assert_eq!(plain_rects.len(), 1, "sanity: exactly one table area");

        let title = "Connecting to srv...";
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: "Opening srv...".to_string(),
        }];
        let ctx_connecting = egui::Context::default();
        let mut connecting_out = ctx_connecting.run_ui(Default::default(), |ui| {
            ui.allocate_ui(size, |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(title),
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: Some(ConnectingView {
                            title,
                            lines: &lines,
                        }),
                    },
                );
            });
        });
        connecting_out.textures_delta.clear();
        let connecting_rects = table_area_rects(&connecting_out.shapes, &palette);
        assert_eq!(connecting_rects.len(), 1, "sanity: exactly one table area");

        assert_eq!(
            plain_rects[0], connecting_rects[0],
            "the Connecting view's background rect must be exactly the plain \
             table area's own rect at the same panel size"
        );
    }

    /// F51.2/Q325 (T270): with 100 log lines, every named view shape
    /// actually painted this frame (`Cancel`, the heading, and whichever
    /// `step N` rows are visible) stays clipped inside Left's own
    /// `panel_rect` (F19.5's existing clip-to-area guarantee, extended here
    /// to the view itself - the `ScrollArea`'s own `max_height` plus this
    /// function's own `shrink_clip_rect(inner)`), and the newest (last)
    /// line's own text is painted (stick-to-bottom, Q325 - with 100 lines
    /// in a short panel, only the tail can possibly be visible).
    #[test]
    fn connecting_view_with_100_lines_stays_clipped_and_shows_the_newest_line() {
        let (_dir, panel) = panel_with_files(2);
        let palette = test_palette();
        let title = "Connecting to srv...";
        let lines: Vec<ConnectLine> = (0..100)
            .map(|i| ConnectLine {
                at: Duration::from_millis(i as u64 * 50),
                text: format!("step {i}"),
            })
            .collect();

        // Several passes on the same `egui::Context` (`show_until_scroll_
        // settles`'s own reason, just above the T51 clip tests, applies
        // here too): the log's `ScrollArea::stick_to_bottom` only commits to
        // the bottom-most offset once it has a previous frame's content
        // height to compare against, so the very first pass can still show
        // the *top* of a 100-line log rather than its newest, bottom line.
        let ctx = egui::Context::default();
        let mut panel_rect = egui::Rect::NOTHING;
        let mut output = ctx.run_ui(Default::default(), |_| {});
        for _ in 0..5 {
            output.textures_delta.clear();
            output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                    let out = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title,
                                lines: &lines,
                            }),
                        },
                    );
                    panel_rect = out.panel_rect;
                });
            });
        }
        output.textures_delta.clear();

        // Checked by name (`Cancel` and the newest line - both unique to
        // the view, unlike the heading, whose text is deliberately the same
        // as the F23.3 status line's own, below the table, so a plain text
        // match can't tell the two apart) - not literally every shape
        // `show` happens to paint this frame, since the path header/status
        // line built outside this function's own clip calls are bounded by
        // the real app's `CentralPanel`/`Ui::columns` instead, not by this
        // test's own plain `ui.allocate_ui` harness.
        let inside = |clip: egui::Rect| {
            clip.left() >= panel_rect.left() - 0.5
                && clip.right() <= panel_rect.right() + 0.5
                && clip.top() >= panel_rect.top() - 0.5
                && clip.bottom() <= panel_rect.bottom() + 0.5
        };

        let cancel_clips = text_clip_rects(&output.shapes, "Cancel");
        assert!(
            !cancel_clips.is_empty(),
            "expected \"Cancel\" to be painted at least once"
        );
        for clip in cancel_clips {
            assert!(
                inside(clip),
                "\"Cancel\" is clipped to {clip:?}, outside Left's panel \
                 rect {panel_rect:?}"
            );
        }

        // Code review MINOR 4/T270: every `step N` line this frame actually
        // painted, not just the newest - the `ScrollArea` only paints the
        // rows within its own viewport (an off-screen row's `Label` skips
        // painting it at all, rather than emitting a shape clipped to
        // nothing), so most of the 100 lines are never painted this frame
        // and are rightly skipped here, but every one that is painted must
        // still stay within Left's panel rect.
        for i in 0..100 {
            let text = format!("step {i}");
            for clip in text_clip_rects(&output.shapes, &text) {
                assert!(
                    inside(clip),
                    "{text:?} is clipped to {clip:?}, outside Left's panel \
                     rect {panel_rect:?}"
                );
            }
        }

        // The heading, too - but picked out by [`text_clip_rects_in_rect`],
        // restricted to the table-area rect, since a plain text match
        // (`text_clip_rects`) would also catch the status line's own
        // unclipped copy of the same string in this bare `ui.allocate_ui`
        // harness (the comment just above), which would otherwise fail
        // this check for a reason that has nothing to do with the view
        // itself.
        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };
        let heading_clips = text_clip_rects_in_rect(&output.shapes, title, table_area);
        assert!(
            !heading_clips.is_empty(),
            "expected the heading {title:?} to be painted inside the table area"
        );
        for clip in heading_clips {
            assert!(
                inside(clip),
                "the heading {title:?} is clipped to {clip:?}, outside \
                 Left's panel rect {panel_rect:?}"
            );
        }

        assert!(
            collect_texts(&output.shapes).iter().any(|t| t == "step 99"),
            "the newest (last) line's own text should be painted \
             (stick-to-bottom)"
        );
    }

    /// F51.2 (T270): in both built-in themes, the heading uses
    /// `palette.text` and a log line's time uses `palette.muted_text` -
    /// a colour check on the actually painted text shapes, not just on the
    /// `Palette` value itself.
    #[test]
    fn heading_and_time_colours_match_the_palette_in_both_built_in_themes() {
        let (_dir, panel) = panel_with_files(1);

        for (name, theme) in [("Light", &LIGHT), ("Dark", &DARK)] {
            let palette = Palette::from(theme);
            let title = "Connecting to srv...";
            let lines = vec![ConnectLine {
                at: Duration::from_millis(400),
                text: "Connected.".to_string(),
            }];

            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(400.0, 400.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title,
                                lines: &lines,
                            }),
                        },
                    );
                });
            });
            output.textures_delta.clear();

            // Code review MINOR 5/T270: `pending` is `Some(title)`, so the
            // F23.3 status line below the table paints the very same
            // string as the heading - find the heading specifically by its
            // position inside the table-area rect, rather than trusting
            // that the heading happens to paint first.
            let table_rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(table_rects.len(), 1, "sanity: exactly one table area");
            let table_area = table_rects[0];

            assert_eq!(
                text_color_in_rect(&output.shapes, title, table_area),
                Some(palette.text),
                "{name}: the heading should use palette.text"
            );
            assert_eq!(
                text_color(&output.shapes, "0.4 s"),
                Some(palette.muted_text),
                "{name}: the log line's time should use palette.muted_text"
            );
        }
    }

    /// UX review Finding 79/T273: a log line too long for the row's
    /// available width (e.g. an SSH host-key fingerprint line) must wrap
    /// onto additional rows, not get silently clipped mid-glyph by the
    /// `ScrollArea`'s own clip rect. Checked by comparing the painted text
    /// shape's own ink height against a single row's height
    /// (`ui.text_style_height(&TextStyle::Body)`, the same measure
    /// `connecting_view` itself uses for `row_h`): a clipped single line
    /// would keep that one-line height (just losing width to the clip),
    /// while a wrapped line's galley is genuinely taller, spanning more
    /// than one visual row.
    #[test]
    fn connecting_view_wraps_a_long_log_line_instead_of_clipping_it() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let title = "Connecting to srv...";
        let long_text = "ssh-ed25519 SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789/+abcdefghijklmnopqrstuvwxyz (and 1 more address)".to_string();
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: long_text.clone(),
        }];

        let ctx = egui::Context::default();
        let mut row_h = 0.0_f32;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                row_h = ui.text_style_height(&TextStyle::Body);
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(title),
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: Some(ConnectingView {
                            title,
                            lines: &lines,
                        }),
                    },
                );
            });
        });
        output.textures_delta.clear();

        let rect = text_rect(&output.shapes, &long_text)
            .expect("the long line's own full text should be painted (not truncated)");
        assert!(
            rect.height() > row_h * 1.5,
            "a long log line should wrap onto more than one row (height \
             {}) instead of being clipped to a single row's height ({row_h})",
            rect.height()
        );
    }

    /// UX review Findings 80/81 (T274/T275), regression coverage: the
    /// heading's painted font size is exactly the log's own body text size
    /// plus 2.0 pt (Finding 80 - large enough to actually read as a
    /// heading, since `.strong()` after `.color(palette.text)` paints no
    /// differently from a plain label), and the view's `GAP` (8 px) is a
    /// *clean* 8 px, not that plus the layout's own default
    /// `item_spacing.y` stacked on top of it (Finding 81) - checked from
    /// the heading down to the log's first row. With this test's own
    /// short, two-line log, `Cancel` is pinned below blank space rather
    /// than following the log directly (T276/#82, below), so the gap from
    /// the last row down to the `Cancel` button's own painted frame (its
    /// outer rect, not its text rect, which sits inside the button's own
    /// padding and would understate the gap) is only checked to be *at
    /// least* 8 px here; [`connecting_view_cancel_position_does_not_
    /// depend_on_log_line_count`], below, checks the clean 8 px gap
    /// directly on an overflowing log, where the last row sits flush
    /// against `Cancel`.
    #[test]
    fn connecting_view_heading_size_and_row_gaps_match_the_spec() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let title = "Connecting to srv...";
        let lines = vec![
            ConnectLine {
                at: Duration::from_millis(100),
                text: "first line".to_string(),
            },
            ConnectLine {
                at: Duration::from_millis(200),
                text: "second line".to_string(),
            },
        ];

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                let _ = show(
                    ui,
                    &panel,
                    Side::Left,
                    true,
                    false,
                    PanelChrome {
                        search: None,
                        mode: MatchMode::Prefix,
                        drive_selector: DriveSelector::Combo,
                        drives: &[],
                        drive_menu: None,
                        bookmark_menu: None,
                        bookmarks: &[],
                        saved_password_keys: &HashSet::new(),
                        pending: Some(title),
                        shown_path: &panel.path.display().to_string(),
                        path_edit: None,
                        palette: &palette,
                        icons: None,
                        drop_target: false,
                        connecting: Some(ConnectingView {
                            title,
                            lines: &lines,
                        }),
                    },
                );
            });
        });
        output.textures_delta.clear();

        // Finding 80: disambiguated from the F23.3 status line's own
        // unclipped copy of the same string by restricting to the table
        // area, the same way `heading_and_time_colours_match_the_palette_
        // in_both_built_in_themes` above does for colour.
        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };
        let heading_size = text_font_size_in_rect(&output.shapes, title, table_area)
            .expect("the heading should be painted inside the table area");
        let body_size = text_font_size(&output.shapes, "first line")
            .expect("the first log line's own text should be painted");
        assert!(
            (heading_size - (body_size + 2.0)).abs() < 0.01,
            "the heading's font size {heading_size} should be the body \
             text's own size {body_size} plus 2.0"
        );

        // Finding 81: a clean 8 px gap from the heading down to the first
        // row, and from the last row down to the Cancel button's own
        // frame.
        let heading_rect = text_rect_in_rect(&output.shapes, title, table_area)
            .expect("the heading should be painted inside the table area");
        let first_row_rect =
            text_rect(&output.shapes, "first line").expect("the first line should be painted");
        let last_row_rect =
            text_rect(&output.shapes, "second line").expect("the second line should be painted");
        let cancel_text_rect =
            text_rect(&output.shapes, "Cancel").expect("the Cancel button should be painted");
        let cancel_frame_rect = smallest_containing_rect(&output.shapes, cancel_text_rect)
            .expect("the Cancel button should paint its own frame rect");

        let heading_to_first_row = first_row_rect.top() - heading_rect.bottom();
        assert!(
            (heading_to_first_row - 8.0).abs() <= 0.5,
            "expected an 8 px gap from the heading to the first log row, \
             got {heading_to_first_row} (heading {heading_rect:?}, first \
             row {first_row_rect:?})"
        );

        // T276 (#82): with only two short lines the log no longer pulls
        // `Cancel` up to sit a clean 8 px below the last row - `Cancel` is
        // now pinned to the bottom of the view's inner area
        // (`rect.shrink(MARGIN)`, `MARGIN` = 12.0 in `connecting_view`)
        // regardless of how little content the log holds, so the two short
        // lines leave blank space below them instead. The gap from the
        // last row to the button can only be the clean 8 px this test used
        // to require when the log's content fills (or overflows) the
        // space reserved for it; with short content it must be at least
        // that much. [`connecting_view_cancel_position_does_not_depend_on_
        // log_line_count`], below, is the direct regression test for the
        // pin itself.
        let last_row_to_button = cancel_frame_rect.top() - last_row_rect.bottom();
        assert!(
            last_row_to_button >= 8.0 - 0.5,
            "expected at least an 8 px gap from the last log row to the \
             Cancel button's own frame, got {last_row_to_button} (last row \
             {last_row_rect:?}, button frame {cancel_frame_rect:?})"
        );
        const MARGIN: f32 = 12.0;
        let expected_button_bottom = table_area.bottom() - MARGIN;
        assert!(
            (cancel_frame_rect.bottom() - expected_button_bottom).abs() <= 1.0,
            "expected Cancel's frame to be pinned to the bottom of the \
             view's inner area ({expected_button_bottom}), got \
             {cancel_frame_rect:?}"
        );
    }

    /// T276 (#82), the direct regression test for the fix: `Cancel`'s
    /// painted frame must sit at the same y-position whether the log holds
    /// few lines or many - unlike the old layout, where `Cancel` followed
    /// directly after the log's own `ScrollArea`, so each additional line
    /// (until the log filled the available height) pushed it down one row
    /// (21 px). Uses the same multi-pass settle as [`connecting_view_
    /// with_100_lines_stays_clipped_and_shows_the_newest_line`] above for
    /// the 100-line render, since `ScrollArea::stick_to_bottom` only
    /// commits to the bottom-most offset once it has a previous frame's
    /// content height to compare against.
    ///
    /// Code review MINOR 2/T276: also checks, directly on the 100-line
    /// (overflowing, stuck-to-bottom) render, that the gap from the log's
    /// last visible row (`step 99`) up to `Cancel`'s own frame is a clean
    /// 8 px - the `last_row_to_button >= 8.0` check in
    /// [`connecting_view_heading_size_and_row_gaps_match_the_spec`] only
    /// requires *at least* 8 px (deliberately, for its own short, two-line
    /// case, where `Cancel` is pinned below blank space rather than
    /// following the log directly), so on its own it would not catch a
    /// bug that enlarges both the `log_h` reservation and this gap
    /// together by the same wrong amount.
    #[test]
    fn connecting_view_cancel_position_does_not_depend_on_log_line_count() {
        let palette = test_palette();
        let title = "Connecting to srv...";

        fn render(
            palette: &Palette,
            title: &str,
            lines: &[ConnectLine],
        ) -> (egui::Rect, Vec<egui::epaint::ClippedShape>) {
            let (_dir, panel) = panel_with_files(1);
            let ctx = egui::Context::default();
            let mut output = ctx.run_ui(Default::default(), |_| {});
            for _ in 0..5 {
                output.textures_delta.clear();
                output = ctx.run_ui(Default::default(), |ui| {
                    ui.allocate_ui(egui::vec2(300.0, 400.0), |ui| {
                        let _ = show(
                            ui,
                            &panel,
                            Side::Left,
                            true,
                            false,
                            PanelChrome {
                                search: None,
                                mode: MatchMode::Prefix,
                                drive_selector: DriveSelector::Combo,
                                drives: &[],
                                drive_menu: None,
                                bookmark_menu: None,
                                bookmarks: &[],
                                saved_password_keys: &HashSet::new(),
                                pending: Some(title),
                                shown_path: &panel.path.display().to_string(),
                                path_edit: None,
                                palette,
                                icons: None,
                                drop_target: false,
                                connecting: Some(ConnectingView { title, lines }),
                            },
                        );
                    });
                });
            }
            output.textures_delta.clear();

            let cancel_text_rect =
                text_rect(&output.shapes, "Cancel").expect("Cancel should be painted");
            let cancel_frame_rect = smallest_containing_rect(&output.shapes, cancel_text_rect)
                .expect("Cancel should paint its own frame rect");
            (cancel_frame_rect, output.shapes)
        }

        let few_lines: Vec<ConnectLine> = (0..3)
            .map(|i| ConnectLine {
                at: Duration::from_millis(i as u64 * 50),
                text: format!("step {i}"),
            })
            .collect();
        let many_lines: Vec<ConnectLine> = (0..100)
            .map(|i| ConnectLine {
                at: Duration::from_millis(i as u64 * 50),
                text: format!("step {i}"),
            })
            .collect();

        let (few_rect, _) = render(&palette, title, &few_lines);
        let (many_rect, many_shapes) = render(&palette, title, &many_lines);

        assert!(
            (few_rect.top() - many_rect.top()).abs() <= 0.5
                && (few_rect.bottom() - many_rect.bottom()).abs() <= 0.5,
            "Cancel's frame must not move with the log's line count: \
             3 lines -> {few_rect:?}, 100 lines -> {many_rect:?}"
        );

        let last_row_rect = text_rect(&many_shapes, "step 99")
            .expect("the newest (last) line's own text should be painted");
        let last_row_to_button = many_rect.top() - last_row_rect.bottom();
        assert!(
            (last_row_to_button - 8.0).abs() <= 0.5,
            "expected a clean 8 px gap from the log's last visible row to \
             Cancel's own frame when the log overflows and sticks to the \
             bottom, got {last_row_to_button} (last row {last_row_rect:?}, \
             button frame {many_rect:?})"
        );
    }

    /// Code review MINOR 1/T276: `ScrollArea`'s own default
    /// `min_scrolled_height` is 64.0, which wins over `.max_height(log_h)`
    /// whenever `log_h` is smaller than that - with this small a panel
    /// (300x150), the heading alone leaves `log_h` at roughly 21 px, well
    /// under 64, so without pinning `min_scrolled_height` to `log_h` too
    /// the log area is forced to 64 px regardless, pushing `Cancel` (laid
    /// out at the fixed `log_h` offset right after it) down past the
    /// view's own `inner` area and off the edge of `shrink_clip_rect`'s
    /// clip, so it fails to paint at all. With the fix, `Cancel`'s frame
    /// bottom must sit exactly at `inner`'s own bottom edge
    /// (`table_area.bottom() - MARGIN`), the same pin
    /// [`connecting_view_heading_size_and_row_gaps_match_the_spec`] checks
    /// at a comfortably tall panel size.
    #[test]
    fn connecting_view_cancel_stays_pinned_and_visible_when_log_h_is_small() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let title = "Connecting to srv...";
        let lines: Vec<ConnectLine> = (0..3)
            .map(|i| ConnectLine {
                at: Duration::from_millis(i as u64 * 50),
                text: format!("step {i}"),
            })
            .collect();

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |_| {});
        for _ in 0..5 {
            output.textures_delta.clear();
            output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 150.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title,
                                lines: &lines,
                            }),
                        },
                    );
                });
            });
        }
        output.textures_delta.clear();

        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };

        let cancel_text_rect = text_rect(&output.shapes, "Cancel")
            .expect("Cancel must still be painted even with a small log_h");
        let cancel_frame_rect = smallest_containing_rect(&output.shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");

        const MARGIN: f32 = 12.0;
        let expected_button_bottom = table_area.bottom() - MARGIN;
        assert!(
            (cancel_frame_rect.bottom() - expected_button_bottom).abs() <= 1.0,
            "expected Cancel's frame to stay pinned to the bottom of the \
             view's inner area ({expected_button_bottom}) even with a \
             small log_h, got {cancel_frame_rect:?}"
        );
    }

    /// UX review Finding 84/T278: an extreme (very long, multi-label) host
    /// name must not grow the heading past 2 rows (`wrap.max_rows = 2`,
    /// `wrap.break_anywhere = true`, eliding the rest with `…`) - otherwise,
    /// per Finding 84's own measurement, it reaches 11 rows at this window
    /// size, squeezing the log to a clipped sliver and pushing `Cancel`
    /// below `inner` where `ui.shrink_clip_rect(inner)` clips it away
    /// entirely. Rendered at a single panel's own realistic inner width -
    /// the same 300 px fixture [`connecting_view_cancel_position_does_not_
    /// depend_on_log_line_count`]/[`connecting_view_cancel_stays_pinned_
    /// and_visible_when_log_h_is_small`] (T276) already use, since a real
    /// app window is split into two side-by-side panels rather than giving
    /// one panel the whole window width, with a height (250 px) close to a
    /// real panel's own inner-area proportions - with the same hand-built
    /// `ConnectingView` fixture harness the other Connecting-view tests in
    /// this module use (no `AppState`/networking needed). The host name is
    /// built the same way Finding 84 reproduced the bug: 4 labels of 60
    /// characters each.
    #[test]
    fn connecting_view_caps_an_extreme_heading_at_two_rows_and_keeps_cancel_and_the_log_visible() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let label = "a".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.example");
        let title = format!("Connecting to sftp://{host}:2222...");
        let lines = vec![
            ConnectLine {
                at: Duration::ZERO,
                text: format!("Looking up {host}..."),
            },
            ConnectLine {
                at: Duration::from_millis(100),
                text: format!("{host} is 203.0.113.5"),
            },
            ConnectLine {
                at: Duration::from_millis(200),
                text: "Signed in.".to_string(),
            },
        ];

        let ctx = egui::Context::default();
        let mut row_h = 0.0_f32;
        let mut output = ctx.run_ui(Default::default(), |_| {});
        for _ in 0..5 {
            output.textures_delta.clear();
            output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 250.0), |ui| {
                    row_h = ui.text_style_height(&TextStyle::Body);
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title.as_str()),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title: &title,
                                lines: &lines,
                            }),
                        },
                    );
                });
            });
        }
        output.textures_delta.clear();

        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };
        const MARGIN: f32 = 12.0;
        const GAP: f32 = 8.0;
        let inner = table_area.shrink(MARGIN);

        let heading_rows = text_row_count_in_rect(&output.shapes, &title, table_area).expect(
            "the heading should be painted inside the table area, even \
             elided",
        );
        assert!(
            heading_rows <= 2,
            "expected the heading to be capped at 2 rows, got {heading_rows}"
        );
        let heading_rect = text_rect_in_rect(&output.shapes, &title, table_area)
            .expect("the heading's own painted rect should be found inside the table area");

        let cancel_text_rect = text_rect(&output.shapes, "Cancel")
            .expect("Cancel should still be painted with an extreme heading");
        let cancel_frame_rect = smallest_containing_rect(&output.shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");
        assert!(
            inner.expand(0.5).contains_rect(cancel_frame_rect),
            "expected Cancel's frame {cancel_frame_rect:?} to be painted \
             fully inside the view's inner rect {inner:?}, even with an \
             extreme heading"
        );

        // Code review MINOR 2/T278: proves the log area genuinely has room
        // for a few rows, not just a sliver - the space between the
        // (2-row-capped) heading's bottom plus the clean 8 px gap and
        // Cancel's own frame top minus its clean 8 px gap must fit at least
        // 2-3 single-row heights.
        let log_h = (cancel_frame_rect.top() - GAP) - (heading_rect.bottom() + GAP);
        assert!(
            log_h >= row_h * 2.0,
            "expected the log area to have room for at least 2-3 rows \
             (row height {row_h}), got log_h {log_h} (heading bottom \
             {}, Cancel frame top {})",
            heading_rect.bottom(),
            cancel_frame_rect.top()
        );

        let signed_in_rect = text_rect(&output.shapes, "Signed in.")
            .expect("expected the newest log line's text to be painted");
        assert!(
            inner.expand(0.5).contains_rect(signed_in_rect),
            "expected the newest log line's text {signed_in_rect:?} to be \
             painted fully inside the view's inner rect {inner:?}, not \
             squeezed away by an unbounded heading"
        );
        assert!(
            signed_in_rect.bottom() <= cancel_frame_rect.top() + 0.5,
            "expected the newest log line's text {signed_in_rect:?} to be \
             fully above Cancel's own frame {cancel_frame_rect:?}, not \
             overlapping or painted below it"
        );

        // T282/#88: an extreme heading like this one must still be *elided*
        // (word-boundary wrapping alone cannot fit it in 2 rows, so the
        // `break_anywhere = true` fallback pass must have been used) and
        // pack as much of the host into row 1 as the 2-row budget allows -
        // starting with "Connecting to sftp://a", the same content T278's
        // own measurement recorded, not falling back to the word-boundary
        // layout's much shorter "Connecting to " first row.
        let rows = text_rows_in_rect(&output.shapes, &title, table_area)
            .expect("the heading's rows should be found inside the table area");
        assert_eq!(rows.len(), 2, "expected the heading to use exactly 2 rows");
        assert!(
            rows[0].starts_with("Connecting to sftp://a"),
            "expected row 1 to pack host text past the word boundary after \
             \"Connecting to \", got {:?}",
            rows[0]
        );
        let (elided, _) = text_elided_and_rows_in_rect(&output.shapes, &title, table_area)
            .expect("the heading should report whether it was elided");
        assert!(
            elided,
            "expected the extreme heading to still be elided after T282's \
             two-pass layout"
        );
    }

    /// T282/#88: an *ordinary* heading that needs 2 rows but fits cleanly
    /// should keep breaking at a word boundary - the same place it broke
    /// before T278 ever introduced `break_anywhere` - instead of splitting
    /// mid-word inside the host name. Before this task, `break_anywhere =
    /// true` applied unconditionally, which split this exact host
    /// (`build-server-01.example.com`) as `Connecting to sftp://build-
    /// server-01.exa` / `mple.com...`, per #88's own measurement. Uses the
    /// same 300x250 single-panel fixture as the other Connecting-view
    /// tests in this module (T276/T278's own review round), not an
    /// unrealistically wide full-window render.
    #[test]
    fn connecting_view_ordinary_two_row_heading_wraps_at_a_word_boundary() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let host = "build-server-01.example.com";
        let title = format!("Connecting to sftp://{host}...");
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: format!("Looking up {host}..."),
        }];

        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |_| {});
        for _ in 0..5 {
            output.textures_delta.clear();
            output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(egui::vec2(300.0, 250.0), |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title.as_str()),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title: &title,
                                lines: &lines,
                            }),
                        },
                    );
                });
            });
        }
        output.textures_delta.clear();

        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };
        const MARGIN: f32 = 12.0;
        let inner = table_area.shrink(MARGIN);

        let (elided, row_count) = text_elided_and_rows_in_rect(&output.shapes, &title, table_area)
            .expect("the heading should be painted inside the table area");
        assert_eq!(
            row_count, 2,
            "expected this host to need exactly 2 rows to fit"
        );
        assert!(
            !elided,
            "expected an ordinary 2-row heading to fit without eliding, so \
             the word-boundary (break_anywhere = false) layout should be \
             used, not the break_anywhere fallback"
        );

        let rows = text_rows_in_rect(&output.shapes, &title, table_area)
            .expect("the heading's rows should be found inside the table area");
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0], "Connecting to ",
            "expected row 1 to break at the word boundary after \
             \"Connecting to \", not mid-word inside the host, got {:?}",
            rows[0]
        );
        assert!(
            rows[1].starts_with("sftp://"),
            "expected row 2 to start with the full \"sftp://\" scheme, not \
             a fragment of it, got {:?}",
            rows[1]
        );
        assert!(
            !rows[0].contains("exa") && !rows[1].starts_with("mple"),
            "expected the host \"example.com\" not to be split mid-word \
             (the pre-T282 bug), got rows {rows:?}"
        );

        let heading_rect = text_rect_in_rect(&output.shapes, &title, table_area)
            .expect("the heading's own painted rect should be found inside the table area");
        assert!(
            inner.expand(0.5).contains_rect(heading_rect),
            "expected the heading {heading_rect:?} to be painted fully \
             inside the view's inner rect {inner:?}"
        );
    }

    // ---- Independent tester coverage for T278 (F51.2, #84/#88) --------
    //
    // The tests above this point (through
    // `connecting_view_caps_an_extreme_heading_at_two_rows_and_keeps_
    // cancel_and_the_log_visible`) are the programmer's own. Everything
    // below is the independent tester's own coverage, written from
    // scratch against the acceptance criteria in `docs/DESIGN.md`'s T278
    // bullet and `docs/UX_REVIEW.md` findings #84/#88, deliberately using
    // different host/log fixtures and its own derivation of "realistic
    // panel size" so it cannot pass or fail in lockstep with the
    // programmer's own test by sharing its exact inputs.

    /// Like [`text_row_count_in_rect`], but also reports whether egui
    /// actually elided the text (`Galley::elided`) - the same
    /// disambiguation-by-position [`text_row_count_in_rect`] uses, extended
    /// with the `elided` flag [`text_shape_containing`] reports (without
    /// that function's own position-agnostic lookup, which cannot tell the
    /// Connecting view's heading apart from the F23.3 status line's own
    /// unclipped copy of the same string).
    fn text_elided_and_rows_in_rect(
        shapes: &[egui::epaint::ClippedShape],
        text: &str,
        rect: egui::Rect,
    ) -> Option<(bool, usize)> {
        fn walk(shape: &egui::Shape, text: &str, rect: egui::Rect) -> Option<(bool, usize)> {
            match shape {
                egui::Shape::Text(text_shape)
                    if text_shape.galley.job.text == text && rect.contains(text_shape.pos) =>
                {
                    Some((text_shape.galley.elided, text_shape.galley.rows.len()))
                }
                egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| walk(s, text, rect)),
                _ => None,
            }
        }
        shapes
            .iter()
            .find_map(|clipped| walk(&clipped.shape, text, rect))
    }

    /// Renders `connecting_view` (via `show`'s own hand-built
    /// `ConnectingView` fixture seam) at a fixed `size`, settling the
    /// `ScrollArea`'s `stick_to_bottom` the same way the programmer's own
    /// 100-line tests above do (several passes on one `egui::Context`),
    /// and returns the final frame's shapes together with the table area's
    /// own rect. A fresh one-file panel and `egui::Context` per call, so
    /// callers never share state across renders.
    fn tester_render_connecting_view(
        size: egui::Vec2,
        title: &str,
        lines: &[ConnectLine],
    ) -> (Vec<egui::epaint::ClippedShape>, egui::Rect) {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |_| {});
        for _ in 0..5 {
            output.textures_delta.clear();
            output = ctx.run_ui(Default::default(), |ui| {
                ui.allocate_ui(size, |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView { title, lines }),
                        },
                    );
                });
            });
        }
        output.textures_delta.clear();
        let table_area = {
            let mut rects = table_area_rects(&output.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };
        (output.shapes, table_area)
    }

    /// Tester check 1 (T278, #84/#88's own reproduction scenario): an
    /// extreme, legal, multi-label host name (4 labels of ~60 characters
    /// each - a different label/host than the programmer's own fixture,
    /// deliberately, so this cannot pass only because it happens to share
    /// the exact same string), rendered at the *measured* minimum realistic
    /// single-panel width/height - `measured_min_table_width`/
    /// `min_inner_size_floor`, the very floors `main.rs` sends the OS as
    /// the window's `min_inner_size`, not a hand-picked literal that could
    /// silently drift from them. Confirms: the heading has <= 2 rows,
    /// `Cancel`'s frame is fully inside the view's inner rect (checked with
    /// `Rect::contains_rect`, not merely "some Cancel shape exists
    /// somewhere"), and the newest log line's own text rect is fully
    /// inside the inner rect *and* fully above `Cancel`'s frame top - not
    /// just "some text shape exists", but genuinely visible and
    /// unobstructed. Without T278's `wrap.max_rows`/`break_anywhere` cap,
    /// this would fail exactly as #84 describes: an unbounded heading
    /// squeezes `log_h` to a sliver and pushes `Cancel` below
    /// `shrink_clip_rect`'s own clip, where it is clipped away entirely.
    #[test]
    fn tester_extreme_hostname_at_measured_minimum_panel_size_keeps_cancel_and_newest_log_line_visible(
    ) {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;
        assert!(
            (270.0..=305.0).contains(&panel_w),
            "sanity: expected a realistic single-panel width around \
             276-300px (per docs/DESIGN.md's own T278 bullet), got \
             {panel_w}"
        );

        let label = "b".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.corp");
        let title = format!("Connecting to sftp://u@{host}:2222...");
        let lines = vec![
            ConnectLine {
                at: Duration::ZERO,
                text: format!("Resolving {host}..."),
            },
            ConnectLine {
                at: Duration::from_millis(50),
                text: format!("{host} resolved to 198.51.100.9"),
            },
            ConnectLine {
                at: Duration::from_millis(150),
                text: "Authenticated.".to_string(),
            },
        ];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), &title, &lines);
        let inner = table_area.shrink(12.0);

        let heading_rows = text_row_count_in_rect(&shapes, &title, table_area)
            .expect("the heading should be painted inside the table area, even elided");
        assert!(
            heading_rows <= 2,
            "expected the heading capped at 2 rows at the measured \
             minimum panel size, got {heading_rows}"
        );

        let cancel_text_rect = text_rect(&shapes, "Cancel").expect(
            "Cancel must still be painted with an extreme heading at the measured minimum size",
        );
        let cancel_frame_rect = smallest_containing_rect(&shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");
        assert!(
            inner.expand(0.5).contains_rect(cancel_frame_rect),
            "expected Cancel's frame {cancel_frame_rect:?} fully inside \
             the view's inner rect {inner:?} at the measured minimum \
             panel size, not clipped or pushed out"
        );

        let newest_rect = text_rect(&shapes, "Authenticated.")
            .expect("the newest log line's text should be painted and visible");
        assert!(
            inner.expand(0.5).contains_rect(newest_rect),
            "expected the newest log line's text {newest_rect:?} fully \
             inside the view's inner rect {inner:?}"
        );
        assert!(
            newest_rect.bottom() <= cancel_frame_rect.top() + 0.5,
            "expected the newest log line's text {newest_rect:?} to sit \
             fully above, not overlapping, Cancel's frame \
             {cancel_frame_rect:?}"
        );
    }

    /// Tester check 2 (T278, Code review MINOR 2's own concern, checked
    /// independently): at the measured minimum panel size with the same
    /// 2-row-capped extreme heading as the check above, the log area has
    /// *real*, usable room - not just technically more than zero pixels -
    /// computed from the heading's own painted bottom and `Cancel`'s own
    /// painted frame top (both already-rendered rects, not the
    /// `connecting_view` function's own internal `log_h` formula), and
    /// required to fit at least 3 ordinary log rows, a stronger bound than
    /// the programmer's own "2 rows" check above. Would fail if a future
    /// change widened the heading's cap, enlarged its font, or shrank the
    /// `GAP`/`MARGIN` constants enough to squeeze the log back down near a
    /// sliver while still technically leaving `Cancel` just inside the
    /// inner rect.
    #[test]
    fn tester_two_row_heading_leaves_room_for_several_log_rows() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;
        let row_h = {
            let mut row_h = 0.0;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                row_h = ui.text_style_height(&TextStyle::Body);
            });
            output.textures_delta.clear();
            row_h
        };

        let label = "c".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.example.org");
        let title = format!("Connecting to sftp://{host}:2222...");
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: "Opening...".to_string(),
        }];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), &title, &lines);

        let heading_rows = text_row_count_in_rect(&shapes, &title, table_area)
            .expect("the heading should be painted inside the table area");
        assert_eq!(
            heading_rows, 2,
            "sanity: this extreme host should hit the 2-row cap, got \
             {heading_rows}"
        );
        let heading_rect = text_rect_in_rect(&shapes, &title, table_area)
            .expect("the heading's own painted rect should be found");

        let cancel_text_rect = text_rect(&shapes, "Cancel").expect("Cancel should be painted");
        let cancel_frame_rect = smallest_containing_rect(&shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");

        const GAP: f32 = 8.0;
        let log_h = (cancel_frame_rect.top() - GAP) - (heading_rect.bottom() + GAP);
        assert!(
            log_h >= row_h * 3.0,
            "expected the log area to have room for at least 3 ordinary \
             rows (row height {row_h}) once the heading is capped at 2 \
             rows, got log_h {log_h} (heading bottom {}, Cancel frame top \
             {})",
            heading_rect.bottom(),
            cancel_frame_rect.top()
        );
    }

    /// Tester check 3 (T278): an ordinary, short heading
    /// ("Connecting to sftp://srv...") at the same measured minimum panel
    /// size used above must render exactly as it would have before this
    /// task - a single row, positioned flush at the view's inner top-left
    /// corner, with a clean 8px gap down to the first log line and
    /// `Cancel` still pinned to the bottom of the inner rect (T276's own
    /// invariant) - proving T278's `LayoutJob`/`wrap.max_rows` change is a
    /// cap that only engages for an elided heading, not a change to the
    /// ordinary, already-correct 1-row layout.
    #[test]
    fn tester_short_heading_is_unaffected_one_row_at_the_views_top_left() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;

        let title = "Connecting to sftp://srv...";
        let lines = vec![
            ConnectLine {
                at: Duration::from_millis(10),
                text: "Opening sftp://srv...".to_string(),
            },
            ConnectLine {
                at: Duration::from_millis(220),
                text: "Signed in.".to_string(),
            },
        ];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), title, &lines);
        const MARGIN: f32 = 12.0;
        let inner = table_area.shrink(MARGIN);

        let heading_rows = text_row_count_in_rect(&shapes, title, table_area)
            .expect("the heading should be painted inside the table area");
        assert_eq!(
            heading_rows, 1,
            "a short, ordinary heading should still be exactly 1 row, got \
             {heading_rows}"
        );
        let heading_rect = text_rect_in_rect(&shapes, title, table_area)
            .expect("the heading's own painted rect should be found");
        assert!(
            (heading_rect.top() - inner.top()).abs() <= 0.5
                && (heading_rect.left() - inner.left()).abs() <= 0.5,
            "a short heading should sit flush at the view's inner \
             top-left corner {inner:?}, got {heading_rect:?}"
        );

        let first_row_rect =
            text_rect(&shapes, "Opening sftp://srv...").expect("the first line should be painted");
        let gap = first_row_rect.top() - heading_rect.bottom();
        assert!(
            (gap - 8.0).abs() <= 0.5,
            "expected a clean 8px gap from the heading to the first log \
             row, got {gap} (heading {heading_rect:?}, first row \
             {first_row_rect:?})"
        );

        let cancel_text_rect = text_rect(&shapes, "Cancel").expect("Cancel should be painted");
        let cancel_frame_rect = smallest_containing_rect(&shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");
        let expected_button_bottom = inner.bottom();
        assert!(
            (cancel_frame_rect.bottom() - expected_button_bottom).abs() <= 1.0,
            "Cancel should still be pinned to the bottom of the view's \
             inner area ({expected_button_bottom}) with an unaffected, \
             short heading, got {cancel_frame_rect:?}"
        );
    }

    /// Tester check 4 (T278): the full, original heading text must
    /// actually be retrievable once it is elided - both the structural
    /// signal (`Galley::elided`, read via [`text_elided_and_rows_in_rect`])
    /// and, more end-to-end, a real synthetic hover that lets egui's own
    /// default `show_tooltip_when_elided` behaviour (the mechanism T278's
    /// own doc comment at `connecting_view` says the `LayoutJob` label
    /// keeps "for free") actually paint a tooltip. Uses the same
    /// hover-then-advance-time, two-settle-pass sequence
    /// `path_header_shows_a_full_path_tooltip_only_when_hovered_and_front_
    /// elided` above already established works for egui's tooltip timing
    /// in this harness (`PointerMoved` once, then two passes with no new
    /// pointer event so `PointerState::begin_pass` carries the position
    /// forward while `RawInput::time` advances past the tooltip delay).
    /// Before the hover, the full un-elided text must not be painted
    /// anywhere else (no silent duplicate); after it, the full title text
    /// must be painted a second time (the tooltip's own un-elided, un-
    /// capped galley), which can only happen somewhere outside the
    /// heading's own 2-row rect, since the heading itself never paints
    /// more than 2 rows of it.
    #[test]
    fn tester_elided_heading_shows_the_full_text_via_the_elided_flag_and_a_real_hover() {
        let (_dir, panel) = panel_with_files(1);
        let palette = test_palette();

        let label = "d".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.example.net");
        let title = format!("Connecting to sftp://{host}:2222...");
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: "Opening...".to_string(),
        }];
        let size = egui::vec2(300.0, 250.0);

        let render = |ctx: &egui::Context, input: egui::RawInput| {
            let mut output = ctx.run_ui(input, |ui| {
                ui.allocate_ui(size, |ui| {
                    let _ = show(
                        ui,
                        &panel,
                        Side::Left,
                        true,
                        false,
                        PanelChrome {
                            search: None,
                            mode: MatchMode::Prefix,
                            drive_selector: DriveSelector::Combo,
                            drives: &[],
                            drive_menu: None,
                            bookmark_menu: None,
                            bookmarks: &[],
                            saved_password_keys: &HashSet::new(),
                            pending: Some(title.as_str()),
                            shown_path: &panel.path.display().to_string(),
                            path_edit: None,
                            palette: &palette,
                            icons: None,
                            drop_target: false,
                            connecting: Some(ConnectingView {
                                title: &title,
                                lines: &lines,
                            }),
                        },
                    );
                });
            });
            output.textures_delta.clear();
            output
        };

        let ctx = egui::Context::default();
        // Settle the one-time layout pass, as the other fixed-size tests
        // above do, before trusting any rect.
        let output0 = render(&ctx, Default::default());
        let table_area = {
            let mut rects = table_area_rects(&output0.shapes, &palette);
            assert_eq!(rects.len(), 1, "sanity: exactly one table area");
            rects.remove(0)
        };

        let (elided, rows) = text_elided_and_rows_in_rect(&output0.shapes, &title, table_area)
            .expect("the heading should be painted inside the table area");
        assert!(
            elided,
            "an extreme heading at this panel width should be elided \
             (Galley::elided), got rows={rows}"
        );
        assert_eq!(rows, 2, "sanity: capped at 2 rows, got {rows}");

        // Baseline occurrence count, *before* any hover: this harness's
        // `pending: Some(title)` also paints the F23.3 status line's own
        // copy of the same text directly below the table (same harness
        // limitation `text_rect_in_rect`'s own doc comment above notes),
        // and - since T277 - that status line is itself a `.truncate()`d
        // `Label`, whose `Galley::job.text` is, by the same "always the
        // complete, un-elided input" contract this test's own
        // `text_elided_and_rows_in_rect` call above relies on, still the
        // *full* title even though it is visually truncated too. So 2
        // occurrences (heading + status line) is the expected baseline
        // here, not 1 - checked as a lower bound (not pinned exactly to 2)
        // so this test does not itself start failing if that harness
        // detail ever changes; what actually matters is the *increase*
        // once hovered, asserted via the diff below.
        let occurrences_before = collect_texts(&output0.shapes)
            .iter()
            .filter(|t| **t == title)
            .count();
        assert!(
            occurrences_before >= 1,
            "the full title text should be painted at least once before \
             any hover (the elided heading itself), got \
             {occurrences_before}"
        );

        let heading_rect = text_rect_in_rect(&output0.shapes, &title, table_area)
            .expect("the heading's own painted rect should be found");

        let hover_input = egui::RawInput {
            time: Some(0.0),
            events: vec![egui::Event::PointerMoved(heading_rect.center())],
            ..Default::default()
        };
        let _ = render(&ctx, hover_input);

        let later_input = || egui::RawInput {
            time: Some(1.0),
            ..Default::default()
        };
        let _ = render(&ctx, later_input());
        let output3 = render(&ctx, later_input());

        let occurrences_after = collect_texts(&output3.shapes)
            .iter()
            .filter(|t| **t == title)
            .count();
        assert!(
            occurrences_after > occurrences_before,
            "expected the full title text to be painted at least one \
             more time than the {occurrences_before} baseline \
             occurrence(s) (egui's own show_tooltip_when_elided hover \
             tooltip) once the elided heading is hovered and the tooltip \
             delay has passed, got {occurrences_after} occurrence(s) \
             among {:?}",
            collect_texts(&output3.shapes)
        );
    }

    /// Tester check 5 (T278 x T276 interaction): the heading-to-log and
    /// log-to-Cancel 8px gaps T276 established must hold whether the
    /// heading is 1 row (an ordinary host) or 2 rows (an extreme, elided
    /// one) - T278 reserves the heading's own height dynamically from
    /// however many rows it actually laid out, so a regression that
    /// hard-coded a 1-row heading height, or that applied `GAP` only once
    /// regardless of row count, would change one of these gaps without
    /// necessarily breaking the simpler single-scenario checks above.
    /// Splits the two gaps across two fixtures, as the programmer's own
    /// `connecting_view_heading_size_and_row_gaps_match_the_spec`/
    /// `connecting_view_cancel_position_does_not_depend_on_log_line_count`
    /// tests do: a short, non-overflowing log for the heading-to-first-row
    /// gap (so the first line's own position is meaningful), and a long,
    /// overflowing, stuck-to-bottom log for the last-row-to-Cancel gap (so
    /// the last visible row sits flush against the log's own reserved
    /// height, the same way the programmer's 100-line test pins that gap
    /// down to a clean 8px rather than merely "at least 8px").
    #[test]
    fn tester_t276_eight_pixel_gaps_hold_for_both_one_row_and_two_row_headings() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;
        let size = egui::vec2(panel_w, panel_h);

        let short_title = "Connecting to sftp://srv...";
        let label = "e".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.example.net");
        let extreme_title = format!("Connecting to sftp://{host}:2222...");

        // Sub-check A: heading-to-first-row gap, short (non-overflowing) log.
        let short_lines = vec![
            ConnectLine {
                at: Duration::ZERO,
                text: "first".to_string(),
            },
            ConnectLine {
                at: Duration::from_millis(10),
                text: "second".to_string(),
            },
        ];
        for (title, label) in [(short_title, "1-row"), (extreme_title.as_str(), "2-row")] {
            let (shapes, table_area) = tester_render_connecting_view(size, title, &short_lines);
            let heading_rows = text_row_count_in_rect(&shapes, title, table_area)
                .unwrap_or_else(|| panic!("{label}: heading should be painted"));
            let expected_rows = if label == "1-row" { 1 } else { 2 };
            assert_eq!(
                heading_rows, expected_rows,
                "sanity: {label} heading should have {expected_rows} row(s)"
            );
            let heading_rect = text_rect_in_rect(&shapes, title, table_area)
                .unwrap_or_else(|| panic!("{label}: heading rect should be found"));
            let first_row_rect = text_rect(&shapes, "first")
                .unwrap_or_else(|| panic!("{label}: first log row should be painted"));
            let gap = first_row_rect.top() - heading_rect.bottom();
            assert!(
                (gap - 8.0).abs() <= 0.5,
                "{label}: expected a clean 8px heading-to-log gap, got \
                 {gap} (heading {heading_rect:?}, first row \
                 {first_row_rect:?})"
            );
        }

        // Sub-check B: last-visible-row-to-Cancel gap, a long, overflowing,
        // stuck-to-bottom log.
        let long_lines: Vec<ConnectLine> = (0..60)
            .map(|i| ConnectLine {
                at: Duration::from_millis(i as u64 * 10),
                text: format!("row {i}"),
            })
            .collect();
        for (title, label) in [(short_title, "1-row"), (extreme_title.as_str(), "2-row")] {
            let (shapes, _table_area) = tester_render_connecting_view(size, title, &long_lines);
            let last_row_rect = text_rect(&shapes, "row 59")
                .unwrap_or_else(|| panic!("{label}: the newest line should be painted"));
            let cancel_text_rect = text_rect(&shapes, "Cancel")
                .unwrap_or_else(|| panic!("{label}: Cancel should be painted"));
            let cancel_frame_rect = smallest_containing_rect(&shapes, cancel_text_rect)
                .unwrap_or_else(|| panic!("{label}: Cancel should paint its own frame rect"));
            let gap = cancel_frame_rect.top() - last_row_rect.bottom();
            assert!(
                (gap - 8.0).abs() <= 0.5,
                "{label}: expected a clean 8px log-to-Cancel gap with an \
                 overflowing, stuck-to-bottom log, got {gap} (last row \
                 {last_row_rect:?}, Cancel frame {cancel_frame_rect:?})"
            );
        }
    }

    // ---- Independent tester coverage for T282 (F51.2, #88) ------------
    //
    // Fresh coverage for T282's own fix (lay the heading out twice - first
    // with `break_anywhere = false`, T278's pre-existing word-boundary
    // behaviour; only if *that* layout comes back `elided`, lay it out
    // again with `break_anywhere = true` and use that instead), written
    // from scratch against `docs/DESIGN.md`'s T282 bullet and
    // `docs/UX_REVIEW.md` finding #88. Reuses this module's existing
    // render/measurement helpers (`tester_render_connecting_view`,
    // `text_elided_and_rows_in_rect`, `text_rows_in_rect`) but with its
    // own fixtures, geometry derivation (the *measured* minimum
    // single-panel size, not a literal) and thresholds, so it cannot pass
    // or fail in lockstep with the programmer's own two T282 tests above
    // by sharing their exact inputs.

    /// T282 check 1 (#88's own reproduction case): an ordinary host that
    /// needs exactly 2 rows to fit - `build-server-01.example.com`, the
    /// exact host #88's own measurement table used - must wrap at the
    /// word boundary after "Connecting to ", not mid-word inside
    /// "example.com" the way `break_anywhere = true` unconditionally (T278
    /// alone) did: `...build-server-01.exa` / `mple.com...`, per #88's own
    /// "Before T278" vs "T278 alone" columns. Rendered at the *measured*
    /// minimum realistic single-panel size via
    /// `measured_min_table_width`/`min_inner_size_floor` (not a
    /// hand-picked literal), with its own log-line fixture.
    #[test]
    fn tester2_t282_ordinary_two_row_heading_wraps_at_a_word_boundary_not_elided() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;

        let host = "build-server-01.example.com";
        let title = format!("Connecting to sftp://{host}...");
        let lines = vec![
            ConnectLine {
                at: Duration::ZERO,
                text: "Resolving DNS...".to_string(),
            },
            ConnectLine {
                at: Duration::from_millis(80),
                text: format!("Connected to {host}"),
            },
        ];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), &title, &lines);

        let (elided, row_count) = text_elided_and_rows_in_rect(&shapes, &title, table_area)
            .expect("the heading should be painted inside the table area");
        assert_eq!(
            row_count, 2,
            "sanity: this host should need exactly 2 rows to fit, got {row_count}"
        );
        assert!(
            !elided,
            "expected an ordinary host that fits in 2 rows not to be \
             elided after T282's fix, got elided={elided}"
        );

        let rows = text_rows_in_rect(&shapes, &title, table_area)
            .expect("the heading's rows should be found inside the table area");
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0], "Connecting to ",
            "expected row 1 to be exactly \"Connecting to \" \
             (break_anywhere = false, word-boundary wrap), got {:?}",
            rows[0]
        );
        assert_eq!(
            rows[1],
            format!("sftp://{host}..."),
            "expected row 2 to hold the full scheme and host intact, not \
             split mid-word, got {:?}",
            rows[1]
        );
        assert!(
            !rows[0].ends_with("exa") && !rows[1].starts_with("mple"),
            "expected \"example.com\" not to be split mid-word (the \
             pre-T282, break_anywhere-always-on bug), got rows {rows:?}"
        );
    }

    /// T282 check 2 (#84/T278's own extreme-heading scenario, still): a
    /// 4-label, 60-character-per-label host (a different label letter
    /// than the programmer's own fixture, deliberately) must still be
    /// capped at 2 rows, still elided with "…", and `Cancel`'s frame must
    /// still be fully inside the view's inner rect - T282's two-pass
    /// change must not reopen #84 by leaving `break_anywhere` off when the
    /// word-boundary pass genuinely cannot fit the text.
    #[test]
    fn tester2_t282_extreme_heading_is_still_capped_elided_and_keeps_cancel_inside() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;

        let label = "y".repeat(60);
        let host = format!("{label}.{label}.{label}.{label}.example");
        let title = format!("Connecting to sftp://u@{host}:22...");
        let lines = vec![ConnectLine {
            at: Duration::ZERO,
            text: "Opening channel...".to_string(),
        }];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), &title, &lines);
        let inner = table_area.shrink(12.0);

        let (elided, row_count) = text_elided_and_rows_in_rect(&shapes, &title, table_area)
            .expect("the heading should be painted inside the table area, even elided");
        assert_eq!(
            row_count, 2,
            "expected the extreme heading to use exactly 2 rows, got {row_count}"
        );
        assert!(
            elided,
            "expected the extreme heading to still be elided - T278's cap \
             must still be in force after T282's two-pass change"
        );

        let rows = text_rows_in_rect(&shapes, &title, table_area)
            .expect("the heading's rows should be found inside the table area");
        assert!(
            rows[0].starts_with("Connecting to sftp://u@y"),
            "expected row 1 to pack host text past the word boundary \
             (the break_anywhere fallback pass must have engaged), got \
             {:?}",
            rows[0]
        );

        let cancel_text_rect = text_rect(&shapes, "Cancel")
            .expect("Cancel should still be painted with an extreme heading");
        let cancel_frame_rect = smallest_containing_rect(&shapes, cancel_text_rect)
            .expect("Cancel should paint its own frame rect");
        assert!(
            inner.expand(0.5).contains_rect(cancel_frame_rect),
            "expected Cancel's frame {cancel_frame_rect:?} to stay fully \
             inside the view's inner rect {inner:?} with an extreme \
             heading, even after T282's change"
        );
    }

    /// T282 check 3: a short host that fits on a single row must render
    /// exactly as before - 1 row, never elided - proving the two-pass
    /// change only ever engages once a heading already needs 2 rows.
    #[test]
    fn tester2_t282_short_heading_stays_a_single_row_and_unelided() {
        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;

        let title = "Connecting to sftp://db1...";
        let lines = vec![ConnectLine {
            at: Duration::from_millis(5),
            text: "Opening sftp://db1...".to_string(),
        }];

        let (shapes, table_area) =
            tester_render_connecting_view(egui::vec2(panel_w, panel_h), title, &lines);

        let (elided, row_count) = text_elided_and_rows_in_rect(&shapes, title, table_area)
            .expect("the heading should be painted inside the table area");
        assert_eq!(
            row_count, 1,
            "a short host should still need just 1 row, got {row_count}"
        );
        assert!(
            !elided,
            "a short, fully-fitting heading should never be elided"
        );
    }

    /// T282 check 4: the fallback from `break_anywhere = false` to
    /// `break_anywhere = true` must engage exactly when, and only when,
    /// the first (word-boundary) pass would have elided the heading - not
    /// before (which would needlessly mid-word-split a host that already
    /// fit, check 1's failure mode) and not after (which would needlessly
    /// leave a host elided that `break_anywhere` could have shown in
    /// full). Grows a single-label host one character at a time and
    /// binary-searches, against the *actually rendered* heading (not a
    /// reimplementation of `connecting_view`'s own two-pass logic), for
    /// the exact host length at which the painted row 1 stops being
    /// exactly "Connecting to " (the unmistakable signature of the
    /// word-boundary-only pass) and starts packing host characters into
    /// row 1 instead (the signature of the `break_anywhere` fallback).
    /// Both immediately below and immediately at that length, the full
    /// heading must still be shown, un-elided - proving the switch costs
    /// no visible content right at the boundary.
    #[test]
    fn tester2_t282_fallback_switches_on_at_the_exact_length_word_boundary_stops_fitting() {
        fn host_for(n: usize) -> String {
            format!("{}.example.com", "q".repeat(n))
        }
        fn probe(panel_w: f32, panel_h: f32, n: usize) -> (bool, bool, usize) {
            let host = host_for(n);
            let title = format!("Connecting to sftp://{host}...");
            let lines = vec![ConnectLine {
                at: Duration::ZERO,
                text: "probe".to_string(),
            }];
            let (shapes, table_area) =
                tester_render_connecting_view(egui::vec2(panel_w, panel_h), &title, &lines);
            let (elided, row_count) = text_elided_and_rows_in_rect(&shapes, &title, table_area)
                .expect("the heading should be painted inside the table area");
            let rows = text_rows_in_rect(&shapes, &title, table_area)
                .expect("the heading's rows should be found inside the table area");
            let used_fallback = row_count == 2 && rows[0] != "Connecting to ";
            (used_fallback, elided, row_count)
        }

        let ctx = egui::Context::default();
        let panel_w = measured_min_table_width(&ctx);
        let panel_h = crate::ui::min_inner_size_floor(&ctx).y;

        let mut lo = 10usize;
        let mut hi = 160usize;
        let (lo_fallback, lo_elided, lo_rows) = probe(panel_w, panel_h, lo);
        assert!(
            !lo_fallback && !lo_elided,
            "sanity: a {lo}-char label should still fit via plain \
             word-boundary wrapping without the fallback, got \
             fallback={lo_fallback}, elided={lo_elided}, rows={lo_rows}"
        );
        let (hi_fallback, _, _) = probe(panel_w, panel_h, hi);
        assert!(
            hi_fallback,
            "sanity: a {hi}-char label should already need the \
             break_anywhere fallback"
        );

        // Binary search for the smallest n in (lo, hi] where the fallback
        // is used - monotonic in n, since a longer host can only ever fit
        // the same or worse under identical word-boundary rules.
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            let (used, _, _) = probe(panel_w, panel_h, mid);
            if used {
                hi = mid;
            } else {
                lo = mid;
            }
        }

        let (below_fallback, below_elided, below_rows) = probe(panel_w, panel_h, lo);
        assert!(
            !below_fallback,
            "expected the host just below the threshold ({lo} chars) to \
             still use the plain word-boundary pass"
        );
        assert!(
            !below_elided,
            "expected the host just below the threshold ({lo} chars, \
             {below_rows} row(s)) to be fully shown, not elided"
        );

        let (at_fallback, at_elided, at_rows) = probe(panel_w, panel_h, hi);
        assert!(
            at_fallback,
            "expected the host right at the threshold ({hi} chars) to use \
             the break_anywhere fallback pass"
        );
        assert!(
            !at_elided,
            "expected the host right at the threshold ({hi} chars, \
             {at_rows} row(s)) to still be shown in full via the \
             fallback - if it were elided here, the fallback would have \
             kicked in one character too late, losing content it could \
             have shown in full"
        );
    }
}
