//! Built-in file viewer (F36, T130-T134): a read-only Text/Hex viewer that
//! opens in its own OS window instead of running the file's association.
//!
//! `source.rs` (T130) holds [`FileSource`], a chunked/paged, LRU-cached
//! reader used so that a multi-GB file never has to be read into memory at
//! once (F36.9, Q173, Q175). This module (T131) adds [`Viewer`] - the
//! per-window model `AppState::viewers` (`app.rs`) holds one of for each open
//! viewer window - and the two small enums it's built from: [`ViewMode`] and
//! [`ViewerAction`] (the keyboard commands `ui/keys.rs::map_viewer_key` maps
//! to, mirroring `Command` for the main window). `ui/viewer_view.rs` is the
//! egui window on top of it.
//!
//! `text.rs` (T132) adds the Text-mode line splitting/decoding
//! [`Viewer::apply`] and [`Viewer::scroll_to_fraction`] move `top` with
//! (`top` itself, [`PageLayout`], `error` and `wheel_remainder` are all new
//! here too) - `ui/viewer_view.rs` renders from them and feeds
//! [`Viewer::note_layout`] back.
//!
//! `hex.rs` (T133) adds Hex mode on the same model: its own movement
//! ([`Viewer::apply_hex_movement`]) is pure arithmetic over `top`/`len`/
//! [`PageLayout::page_lines`] (read as a row count in this mode - never a
//! read, unlike Text mode's), so it can never itself fail; only
//! [`Viewer::toggle_mode`]'s Hex-to-Text conversion and the renderer's own
//! read of the bytes a row shows can set or clear [`Viewer::error`] while in
//! Hex mode. [`ViewerAction::ToggleMode`] now keeps F36.8's place-preserving
//! rule in both directions, replacing T131's bare flip.
//!
//! `fonts.rs` (T134) is unrelated to `Viewer`/`ViewMode` itself - a small,
//! deliberately egui-free module (F36.10, Q177) that only locates the
//! Windows system font files `ui/viewer_view.rs::install_viewer_fonts`
//! installs, the first time a viewer window opens, as lowest-priority
//! fallbacks of egui's Monospace family so CJK/Hebrew/Arabic/Devanagari text
//! gets real glyphs instead of boxes. Kept separate, and free of any
//! `egui`/OS-specific API, so its own discovery logic (`fallback_font_
//! files`) can be unit-tested with a plain temp directory - see that
//! function's own doc comment for the exact file list and order.

//! `embed.rs` (T211, F42) adds the egui-free embedded-external-viewer core:
//! [`embed::EmbedSession`]/[`embed::ExternalAppHost`]. `embed_windows.rs`
//! (T214) adds the real, Windows-only `ExternalAppHost` (`Win32AppHost`),
//! plus [`embed_windows::strip_frame_styles`]/[`embed_windows::
//! pick_candidate`] - the pure bit-math/selection helpers it is built on,
//! compiled and unit-tested on every platform.

pub mod embed;
pub mod embed_windows;
pub mod fonts;
pub mod hex;
pub mod source;
pub mod text;

pub use source::{FileSource, ReadSeek, MAX_CACHED_PAGES, PAGE_SIZE};

use std::io;
use std::path::PathBuf;

/// Text only (T190, F36 Finding 66, gap 1): the sentinel [`Viewer::
/// text_row_offset`] value meaning "land on this line's own last chunk, not
/// its first" - set whenever `PageUp`/`Bottom` (End) resolves `top`
/// to a line that might turn out taller than the content area (`Viewer::
/// is_likely_tall`'s own doc comment has exactly which lines qualify), since
/// a byte-only, egui-free `Viewer` has no way to know how many chunks an
/// as-yet-unrendered line actually has - only `ui/viewer_view.rs::layout_
/// text_page` can measure that, the next time this line is actually
/// rendered, by resolving this sentinel down to the real last-chunk offset
/// (`((total_rows - 1) / row_capacity) * row_capacity`, the same chunk
/// sequence `Viewer::step_tall_line_down` produces walking forward from the
/// first chunk). Harmless to set on a line that turns out not to need
/// chunking at all: `ui/viewer_view.rs::show_text_content`'s own effective-
/// offset-saving logic (T172 review round 1, MAJOR 2) already resets
/// `text_row_offset` back to 0 whenever the line at `top` fits the content
/// area in one page.
///
/// `pub(crate)` (review round 2, T190 fix round): `ui/viewer_view.rs`'s own
/// renderer-verification loop in [`crate::ui::viewer_view::show_text_
/// content`] (review round 2's own fix for gaps 1/3 - that function's doc
/// comment has why) needs to request this same "land on the last chunk"
/// resolution itself, probing a candidate line `Viewer` has not (and, being
/// egui-free, cannot) actually measured.
pub(crate) const LAST_CHUNK_SENTINEL: u64 = u64::MAX;

/// `LineUp`'s own distinct sentinel (review round 2, UX review MINOR
/// finding 3): entering a tall line from below one row at a time (`LineUp`/
/// the wheel, `step == 1`) must land on its very last *row*
/// (`total_rows - 1`), not jump a whole chunk back to [`LAST_CHUNK_
/// SENTINEL`]'s own last-*chunk*-start (`((total_rows - 1) / row_capacity) *
/// row_capacity`) - landing on the chunk start can be dozens of rows above
/// the last row for a line many chunks tall, which reads as a lurch for a
/// single-row step even though no content is actually skipped (`PageUp`'s
/// own multi-row step still wants the chunk start, so keeps using
/// `LAST_CHUNK_SENTINEL`: `Viewer::apply_text_movement`'s own `action ==
/// TextMovement::LineUp` check picks between the two). A second, distinct
/// value from `LAST_CHUNK_SENTINEL` so `ui/viewer_view.rs::layout_text_page`
/// can tell which resolution a given out-of-range `row_offset` actually
/// wants; still deep in the same "clearly a sentinel, not a real row
/// number" range `Viewer::step_tall_line_down_by`/`step_tall_line_up_by`'s
/// own same-frame-repeat guard (review round 2, code review finding 7)
/// checks for, so a same-frame repeat of this one is recognised exactly like
/// a repeat of the other.
pub(crate) const LAST_ROW_SENTINEL: u64 = u64::MAX - 1;

/// Which of the two read-only views a [`Viewer`] window is currently showing
/// (F36: "The window opens in Text mode ... and F2 switches it to Hex mode
/// ... and back").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Text,
    Hex,
}

/// The keyboard actions a viewer window understands (F36.5), mapped from a
/// key event by `ui/keys.rs::map_viewer_key`. `Close` is applied by the
/// caller (`ui/viewer_view.rs`), not by [`Viewer::apply`] - closing a viewer
/// means dropping its `Viewer` (and so its `FileSource`'s file handle), which
/// `AppState::close_viewer` does, not something `apply` can do to `&mut
/// self`. The six movement actions move `top` in both modes (T132's
/// `apply_text_movement`, T133's `apply_hex_movement`). `ScrollLeft`/
/// `ScrollRight` (T142, F36 Finding 41) move `h_offset` sideways by one
/// character column in Hex mode, mirroring `compare::CompareAction`'s own
/// F37.10 pair - a no-op in Text mode, where lines wrap instead of
/// scrolling sideways.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewerAction {
    ToggleMode,
    Close,
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
    ScrollLeft,
    ScrollRight,
}

/// What the renderer last measured about the page it drew (T132), fed back
/// through [`Viewer::note_layout`] and read by `apply`'s own `PageUp`/
/// `PageDown`/`Bottom` and the status bar's `%` (F36.11). Starts as `{ 1, 0,
/// false }` (`Default`) - one line, nothing yet shown past the top, not at
/// EOF - before the renderer has ever run a pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageLayout {
    /// The fully shown display lines on the last rendered page - at least 1
    /// (F36.6: "A first line taller than the area is still drawn, clipped,
    /// and counts as 1").
    pub page_lines: usize,
    /// The `next` of the last fully shown display line - where `PageDown`
    /// moves `top` to.
    pub page_end: u64,
    /// Whether the last rendered page's last line reached the file's end
    /// (or the file is empty) - F36.5's "Scrolling down stops once the end
    /// of the file is fully visible."
    pub eof_visible: bool,
    /// Hex only (T142, F36 Finding 41): how many character columns of one
    /// row's own F36.7 text fit at the last render - mirrors
    /// `compare::ModeState`'s own `TextLayout::visible_columns` (T158). 0
    /// before Hex mode has ever been rendered; set through
    /// [`Viewer::set_visible_columns`], left untouched by
    /// [`Viewer::note_layout`] itself (its own doc comment has why).
    pub visible_columns: usize,
    /// Text only (T172, F36 Finding 60): how many wrapped rows the display
    /// line at `top` actually has, as last measured by the renderer -
    /// mirrors `visible_columns`'s own "set through its own setter
    /// ([`Viewer::set_tall_line_geometry`]), left untouched by
    /// [`Viewer::note_layout`]" shape. 1 before Text mode has ever been
    /// rendered, or whenever the line at `top` fits the content area in one
    /// page already (the common case - this field only matters once it
    /// exceeds [`PageLayout::row_capacity`]). [`Viewer::apply_text_movement`]'s
    /// `PageUp`/`PageDown` compare this against `row_capacity` and
    /// `Viewer::text_row_offset` to decide whether to page further within
    /// this same line (T164's own doc comment, and `show_one`'s in
    /// `ui/viewer_view.rs`, have why a line can be taller than any fixed
    /// minimum window height: TAB expansion, a word-wrap gap, or long runs
    /// of binary-content-as-text).
    pub top_line_rows: usize,
    /// Text only (T190, F36 Finding 66, gap 4): the byte offset of the
    /// first *visible* row at the last render - `top` itself plus however
    /// far into the display line at `top` the currently-shown chunk starts
    /// (`top`'s own char-to-byte offset at `Viewer::text_row_offset`,
    /// resolved by `ui/viewer_view.rs::layout_text_page`, which is the only
    /// thing that can measure it - mirrors `top_line_rows`/`row_capacity`'s
    /// own "set through its own setter
    /// ([`Viewer::set_text_visible_top`]), left untouched by
    /// [`Viewer::note_layout`]" shape). Equal to `top` whenever the line at
    /// `top` is not taller than one page (the common case, where `text_row_
    /// offset` is always 0 anyway) - it only climbs ahead of `top` while
    /// paging row-by-row through a tall line, which is exactly the gap this
    /// field closes: `page_end` stays pinned to `top` for every chunk but
    /// the tall line's own last one (`ui/viewer_view.rs::layout_text_page`'s
    /// own doc comment on that), so the status bar's `%` and the scroll
    /// bar's thumb - both previously driven only by `page_end`/`top` -
    /// never moved between chunks and looked exactly like a stall
    /// (`status_percent`/`show_text_scrollbar`'s own doc comments have the
    /// exact formula, both now taking whichever of this field or `page_end`
    /// is further along). 0 before Text mode has ever been rendered.
    pub visible_top: u64,
    /// Text only (T172, F36 Finding 60): how many rows of text fit the
    /// content area at the last render (`floor(content_rect.height() /
    /// row_pitch)`, at least 1 - `ui/viewer_view.rs::layout_text_page`'s own
    /// doc comment on its local `row_capacity` has why `row_pitch` is
    /// measured directly from a real galley's own rows rather than taken
    /// from generic font metrics, since UX review round 1's own NEW MINOR
    /// finding alongside T172's own code review) - the same quantity
    /// `top_line_rows` is compared against. 1 before Text mode has ever
    /// been rendered.
    pub row_capacity: usize,
}

impl Default for PageLayout {
    fn default() -> Self {
        Self {
            page_lines: 1,
            page_end: 0,
            eof_visible: false,
            visible_columns: 0,
            top_line_rows: 1,
            visible_top: 0,
            row_capacity: 1,
        }
    }
}

/// One open viewer window's state (F36.4: "Any number of viewers can be open
/// at once, several on the same file included"). `AppState::viewers` holds
/// one per open window, each with its own `id` (`AppState::next_viewer_id`,
/// never reused, so a closed viewer's id is never confused with a later
/// one's) - `ui/viewer_view.rs::show_windows` keys each egui viewport off it.
pub struct Viewer {
    pub id: u64,
    pub path: PathBuf,
    /// T186 (F40.8, Q178): the path shown in the window title
    /// (`ui/viewer_view.rs::viewer_title`), kept separate from `path` (the
    /// real location `source` actually reads bytes from) for an archive
    /// member's temporary extracted copy, where the two differ - here it is
    /// the member's own path inside the archive. Equal to `path` for every
    /// other caller (`Viewer::open`/`from_source`, both of which delegate to
    /// [`Viewer::open_shown`]/[`Viewer::from_source_shown`] with `shown ==
    /// path`), so their titles are unchanged by this field's addition.
    pub shown_path: PathBuf,
    pub mode: ViewMode,
    pub source: FileSource,
    /// Set on construction (F36.4: "It gets keyboard focus when it opens"),
    /// and cleared by `ui/viewer_view.rs::show_windows` once it has sent the
    /// one-shot `ViewportCommand::Focus` - the same one-shot-flag shape
    /// `AppState::settings_focus_request`/`queue_focus_request` already use.
    pub focus_pending: bool,
    /// The top of the view: always a display-line start in Text mode (T132,
    /// an invariant `line_at`/`prev_line_start`/`line_start_containing` all
    /// assume), always a multiple of `hex::BYTES_PER_ROW` in Hex mode (T133).
    /// `apply`/`scroll_to_fraction`/`toggle_mode` keep these invariants, not
    /// the renderer.
    pub top: u64,
    /// What the renderer last measured about the page starting at `top`
    /// (T132's own doc comment on [`PageLayout`]).
    pub layout: PageLayout,
    /// Set when a read made while moving `top` or rendering the current
    /// page fails (F36.9: "A read error shows `Cannot read \"<path>\":
    /// <reason>` ... The window stays open, and the next frame tries the
    /// read again"). A later successful move or render clears it.
    pub error: Option<String>,
    /// T132 fix round 3 (code review MAJOR): whether the error currently in
    /// [`Viewer::error`], if any, was freshly set by [`Viewer::finish_move`]
    /// (`apply`'s movement actions, or `scroll_to_fraction`) rather than by
    /// a render's own read attempt - `true` on every fresh error
    /// `finish_move` sets, `false` on every success it records.
    /// `ui/viewer_view.rs::show_text_content` reads this just before its own
    /// render read, to protect a movement's own distinct failure (reading
    /// *away* from `top`) from being clobbered by that same frame's
    /// unrelated render of the still-unchanged, already-fine `top`
    /// succeeding trivially.
    ///
    /// *Changed by T132 fix round 4 (code review MAJOR):* round 3 then
    /// unconditionally reset this to `false` right after that same render,
    /// every single pass - which did not actually protect anything, since
    /// egui itself schedules one or two more repaint passes right after any
    /// input frame regardless of whether the movement that set this ever
    /// succeeded, clearing the error within about one frame either way. Now
    /// `show_text_content` leaves this flag alone whenever its own render
    /// has no fresh read failure of its own to report, so the real
    /// guarantee is: a *movement*-origin error (this flag `true`) stays on
    /// screen until the next movement that actually succeeds -
    /// `finish_move(Ok(..))` clears both `error` and this flag together -
    /// while a *render*-origin error (this flag `false`, set when a
    /// render's own read attempt is what failed) stays until a later
    /// render's own successful read of the current, unchanged `top`, same
    /// as before. This also fixes round 2's own regression (keying the
    /// protection off plain `error.is_some()`, which cannot tell "set this
    /// frame" apart from "stale from several frames ago").
    pub action_error_pending: bool,
    /// The leftover fraction of a `Point`-unit mouse wheel delta that
    /// didn't add up to a whole line yet (F36.5/T132's own rendering rule),
    /// carried over to the next wheel event so small, frequent deltas (a
    /// touchpad, a high-resolution mouse) still eventually scroll.
    pub wheel_remainder: f32,
    /// Hex only (T142, F36 Finding 41): the sideways scroll offset, in
    /// character columns - mirrors `compare::ModeState::h_offset` (T158),
    /// though unlike that type (a separate `ModeState` per mode, so its own
    /// copy really is always 0 while in Text mode) a single `Viewer` has
    /// only one `h_offset` shared across both modes, and `toggle_mode` never
    /// resets it. Unused while `mode` is `Text`, where Left/Right do nothing
    /// because lines wrap instead - but *preserved*, not reset, across a
    /// mode toggle: a Hex -> Text -> Hex round trip resumes sideways-
    /// scrolled exactly where it left off.
    pub h_offset: u64,
    /// Hex only (T142): the leftover fraction of a `Point`-unit Shift+wheel
    /// delta, carried to the next event - the horizontal counterpart of
    /// `wheel_remainder`, kept separate so accumulating one axis's
    /// fractional scroll never bleeds into the other's. Mirrors
    /// `compare::ModeState::h_wheel_remainder`.
    pub h_wheel_remainder: f32,
    /// Text only (T172, F36 Finding 60): how many of the display line at
    /// `top`'s own wrapped rows have already been scrolled past by a
    /// previous `PageDown` within that same line - the structural fix for
    /// the gap `ui/viewer_view.rs::show_one`'s own doc comment (and T164's)
    /// describe: a line whose wrapped height exceeds the content area (TAB
    /// expansion, a word-wrap gap, or long runs of binary-content-as-text
    /// can all produce one no fixed minimum window height can rule out) is
    /// now paged through row-by-row across multiple `PageDown`/`PageUp`
    /// steps instead of being skipped whole or stalling pagination.
    /// Always 0 while the line at `top` fits the content area in one page -
    /// `Viewer::finish_move` resets it to 0 on every *other* move that
    /// actually changes `top` to a different value, or that is `Top`/Home
    /// specifically (which always seeks to a line's own first chunk, even
    /// one already at `top`) - *not*, since UX review round 1's own NEW
    /// MAJOR finding alongside T172's own code review, on a move that just
    /// confirms `top` unchanged for an unrelated reason (e.g.
    /// `eof_visible`'s own no-op `PageDown`/`LineDown`/`Bottom`): resetting
    /// it there too used to make repeated `PageDown`/End/wheel-down on a
    /// tall last line flip-flop between its first and last chunk, since
    /// nothing else ever moved it back up again - `finish_move`'s own doc
    /// comment has the exact rule. `Viewer::toggle_mode` resets it on every
    /// mode flip unconditionally, since it is meaningless outside Text mode
    /// and tied to the specific line currently at `top`. Only `Viewer::
    /// step_tall_line_down`/`Viewer::step_tall_line_up` - `PageDown`/
    /// `PageUp`'s own new first move, tried before the ordinary line-level
    /// one - ever change it without also changing `top`.
    pub text_row_offset: u64,
    /// Text only (T190 review round 2, code + ux review): `true` exactly
    /// when `top`'s own display line has changed since the last time a
    /// render actually measured it - i.e. `self.layout.top_line_rows` is
    /// still [`PageLayout::default`]'s stale "not tall" placeholder for
    /// *this* line, not a real measurement of it. Set alongside that reset,
    /// by [`Viewer::finish_move`] (any move whose `top` actually changes)
    /// and [`Viewer::toggle_mode`] (either direction); cleared by
    /// [`Viewer::set_tall_line_geometry`], called on every render
    /// unconditionally, which is the only thing that ever actually measures
    /// it. Distinguishes "not yet measured" from "measured, and really is
    /// 1 row" - both leave `top_line_rows` at the same value (1), but only
    /// the former should make [`Viewer::step_tall_line_down_by`]'s own
    /// same-frame speculative fallback (its own doc comment) treat
    /// `top_line_rows` as a trustworthy "not tall" verdict rather than a
    /// stale placeholder: a multi-`LineDown` wheel notch's 2nd/3rd event,
    /// landing on a tall line's first row *this same frame* via its own 1st
    /// event, must not let `finish_move`'s ordinary "new line, not yet
    /// measured" reset read as "measured, and it's just 1 row" - which used
    /// to make the wheel skip straight over a tall line it had only just
    /// landed on.
    pub top_line_rows_fresh: bool,
    /// Text only (T190 review round 2, code + ux review, gaps 1 and 3):
    /// set by [`Viewer::apply_text_movement`]'s `PageUp` arm (to the
    /// pre-move `top`) and its `Bottom` arm, and by [`Viewer::
    /// scroll_to_fraction`]'s own `f >= 1.0` case (to the file's own
    /// length) - the position `ui/viewer_view.rs::show_text_content`'s own
    /// renderer-verification loop needs a full page, laid out forward from
    /// the new `top`, to reach (or exceed): the position being paged up
    /// *from*, for `PageUp`, or the file's own end, for `Bottom`/End. Both
    /// of those movements' own backward walks (`Viewer::is_likely_tall`'s
    /// own doc comment has why - a byte-only, egui-free `Viewer` cannot
    /// measure how many *rows* a candidate line actually wraps to) can stop
    /// short of the correct `top`, because the heuristic they lean on can
    /// be wrong; this field is what lets the renderer, which *can* measure
    /// that, correct the walk rather than accept whatever `Viewer`'s own
    /// guess landed on. Consumed (`Option::take`) by that same renderer
    /// pass, so a stale value from one frame's `PageUp`/`Bottom` can never
    /// leak into a later, unrelated render; also cleared by [`Viewer::
    /// toggle_mode`] (either direction), since it is meaningless outside
    /// the Text-mode move that set it.
    ///
    /// *Changed by T190 fix round 4 (code review MINOR 2):* no longer reset
    /// unconditionally at the top of every [`Viewer::apply_text_movement`]
    /// call (round 3's own fix for MINOR D, which this round found too
    /// aggressive) - instead reset by [`Viewer::finish_move`], but only in
    /// its own `top_changed` branch, so a later same-frame move that leaves
    /// `top` unchanged (most concretely: a speculative-only `LineDown`/
    /// `LineUp` that only touches [`Viewer::pending_rows`]/[`Viewer::
    /// pending_page_rows`]) no longer throws away an earlier same-frame
    /// `PageUp`/`Bottom`'s own correction opportunity, while a move that
    /// *does* change `top` still clears it. That means round 3's own MINOR
    /// D leak case (a stale anchor from a *previous* frame's unrelated
    /// `PageUp`, left lying around for a much later, unrelated `top`)
    /// still cannot regress, since every top-changing move reaches
    /// `finish_move` regardless of which one it is. `PageUp`/`Bottom`
    /// themselves set a *fresh* value right after their own `finish_move`
    /// call returns, not inline with computing their own result the way
    /// round 3 had it, exactly mirroring how [`Viewer::apply_text_
    /// movement`] already applies `request_last_chunk` to `text_row_
    /// offset` after `finish_move` - so their own fresh anchor is never
    /// immediately clobbered by this same reset.
    pub page_up_anchor: Option<u64>,
    /// Text only (T190 fix round 3, code review MAJOR A): how many more
    /// single/small-step `LineDown` (positive) or `LineUp` (negative) row
    /// moves were *speculated* - by [`Viewer::step_tall_line_down_by`]/
    /// [`Viewer::step_tall_line_up_by`]'s own same-frame-burst branches -
    /// against the display line currently at `top` while it was still
    /// freshly-landed-on and unmeasured ([`Viewer::top_line_rows_fresh`]),
    /// beyond whatever real geometry `text_row_offset` already reflects.
    /// Every one of those calls happens *before* the next render can
    /// actually measure the line (e.g. all three `LineDown`s of a single
    /// `Line`-unit wheel notch, applied in the same frame with no render in
    /// between) - a byte-length guess ([`Viewer::is_likely_tall`]) is all
    /// that is available in the moment, and that guess can be wrong (a line
    /// merely *close* to [`text::MAX_LINE_BYTES`] that turns out to wrap to
    /// only a handful of rows is the common case this exists to not lose:
    /// without this accumulator, every speculative step beyond the first
    /// used to be applied directly to `text_row_offset`, only to be reset
    /// straight back to 0 by the renderer's own save-back the moment it
    /// measured the line as not actually tall after all - silently
    /// swallowing the 2nd/3rd event of a burst). Resolved - and reset back
    /// to 0 - by [`Viewer::resolve_pending_rows`], called by [`Viewer::
    /// set_tall_line_geometry`] on every render once the real geometry for
    /// the line at `top` is finally known: applied as real `text_row_offset`
    /// steps if that line genuinely is taller than the content area, or
    /// replayed as that many ordinary, line-level `LineDown`/`LineUp` moves
    /// ([`Viewer::replay_pending_line_moves`]) if it is not. Reset to 0
    /// whenever `top` itself actually changes ([`Viewer::finish_move`]) or
    /// on a mode toggle ([`Viewer::toggle_mode`]), for the same reason
    /// `top_line_rows_fresh` is: any value accumulated against the
    /// *previous* line at `top` is meaningless once that line is left
    /// behind, whether by this very resolution's own replay or by an
    /// unrelated move.
    ///
    /// *Changed by T190 fix round 4 (MAJOR regression):* only ever holds
    /// *line*-sized speculation now (`step == 1`, from `LineDown`/`LineUp`
    /// and the wheel's own notches) - page-sized speculation (`PageDown`/
    /// `PageUp`, `step == row_capacity`, via [`Viewer::step_tall_line_down`]/
    /// [`Viewer::step_tall_line_up`]) now accumulates separately in
    /// [`Viewer::pending_page_rows`], that field's own doc comment has why the
    /// two must never be conflated. Before this round, both shared this one
    /// field, keyed only by the raw `step` value passed to the `_by`
    /// functions - harmless for the resolve-time "genuinely tall" branch
    /// (page-sized and line-sized speculation both resolve the same way
    /// there, plain row arithmetic against `text_row_offset`), but a MAJOR
    /// bug for the "not actually tall" branch: [`Viewer::
    /// replay_pending_line_moves`] has no way to tell a page-sized step
    /// apart from several line-sized ones once they are merged into one
    /// count, so two same-frame `PageDown`s on a line that is merely
    /// "likely tall" by byte length but turns out not to be used to replay
    /// as `row_capacity` individual line-level moves - skipping roughly a
    /// whole page's worth of *display lines*, not rows, forward (or
    /// backward) of where a single real `PageDown`/`PageUp` would have
    /// landed.
    pub pending_rows: i64,
    /// Text only (T190 fix round 4, MAJOR regression fix): [`Viewer::
    /// pending_rows`]'s own page-sized counterpart - how many more *rows*
    /// of page-sized `PageDown` (positive) or `PageUp` (negative) stepping
    /// were *speculated*, by [`Viewer::step_tall_line_down`]/[`Viewer::
    /// step_tall_line_up`]'s own same-frame-burst branches (both thin,
    /// `step == row_capacity` wrappers over [`Viewer::step_tall_line_down_
    /// by`]/[`Viewer::step_tall_line_up_by`]), against the display line
    /// currently at `top` while it was still freshly-landed-on and
    /// unmeasured.
    ///
    /// *Renamed by T193 (F36, Finding 69, item 1):* was `pending_pages` -
    /// despite the name, this never held a plain *count* of speculated
    /// `PageDown`/`PageUp` moves (1, 2, 3, ...); [`Viewer::accumulate_
    /// pending`] is handed `step` itself (already `row_capacity` rows, at
    /// the point each step was recorded), so two speculated `PageDown`s on
    /// a 40-row-capacity page leave this at 80, not 2. The old name and a
    /// couple of doc/test comments phrased that as "pages", which reads as
    /// the smaller, unscaled count this field never actually stores.
    ///
    /// Kept structurally separate from `pending_rows` - a discriminator
    /// passed in at the point each step is recorded ([`StepGranularity`]),
    /// not inferred later by comparing `step` to `row_capacity` (which is
    /// only `1` until any real layout has happened, making every step look
    /// page-sized right when it matters least to get this distinction
    /// right) - precisely so [`Viewer::resolve_pending_page_rows`] can
    /// never misinterpret a page-sized step as several line-sized ones, or
    /// vice versa, regardless of what `row_capacity` happens to be at
    /// resolve time.
    ///
    /// Resolved - and reset back to 0 - by [`Viewer::
    /// resolve_pending_page_rows`], called by [`Viewer::
    /// set_tall_line_geometry`] alongside [`Viewer::resolve_pending_rows`]
    /// on every render once the real geometry for the line at `top` is
    /// finally known:
    /// - If that line genuinely is taller than the content area: applied
    ///   directly as `text_row_offset` steps - exactly [`Viewer::
    ///   resolve_pending_rows`]'s own "genuinely tall" arithmetic, which
    ///   page-sized and line-sized speculation both resolve through
    ///   identically (this half was never the bug - the round 3 reviewer's
    ///   own finding was specific to the *not*-tall branch below).
    /// - Otherwise: unlike `pending_rows`'s own replay into that many
    ///   ordinary line-level moves, a page-sized step must never be
    ///   translated into an equivalent *count* of line-level moves (that is
    ///   exactly the bug this round fixes). Instead, at most one real,
    ///   ordinary page-sized move is applied - [`Viewer::real_page_down_
    ///   target`] or [`Viewer::real_page_up_step`], matching whichever
    ///   direction `pending_page_rows` holds - using the geometry this
    ///   render just measured, and any further leftover beyond that one
    ///   move is simply discarded rather than carried forward or ever
    ///   reinterpreted as line-sized.
    ///
    /// Reset to 0 wherever `pending_rows` is (`Viewer::finish_move`/
    /// `Viewer::toggle_mode`), for the same reason.
    pub pending_page_rows: i64,
    /// F42 (T212): `Some` exactly while this viewer is showing (or trying
    /// to show) an external application embedded in its content area,
    /// instead of the Text/Hex panes above - `ui/viewer_view.rs` (T213)
    /// checks this first and, while it is `Some`, renders
    /// [`embed::EmbedSession::message`]/the tracked child window instead of
    /// `mode`'s own Text/Hex body, and filters every key but `Close`
    /// (F42.6). Set once, by `AppState::open_internal_viewer`/
    /// `open_internal_viewer_shown` right after construction (F42.2); never
    /// set for any other `Viewer`, including every one built directly by a
    /// test that does not go through those two (`Viewer::open`/`open_shown`/
    /// `from_source`/`from_source_shown` all leave it `None`). `AppState::
    /// close_viewer` takes it and calls [`embed::EmbedSession::release`]
    /// when it is `Some` (F42.8).
    pub embed: Option<embed::EmbedSession>,
}

/// Distinguishes a page-sized speculative step ([`Viewer::step_tall_line_
/// down`]/[`Viewer::step_tall_line_up`], tried by `PageDown`/`PageUp`) from
/// a line-sized one ([`Viewer::step_tall_line_down_by`]/[`Viewer::step_
/// tall_line_up_by`]'s own `step == 1` callers: `LineDown`/`LineUp` and the
/// wheel's own notches) at the point a step is *recorded* (T190 fix round
/// 4, MAJOR regression fix) - [`Viewer::pending_rows`]'s own doc comment has
/// why this can never be inferred later by comparing `step` to `row_
/// capacity` instead. Threaded through [`Viewer::step_tall_line_down_by`]/
/// [`Viewer::step_tall_line_up_by`] to pick which of [`Viewer::pending_
/// rows`]/[`Viewer::pending_page_rows`] a given speculative step accumulates
/// into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepGranularity {
    Line,
    Page,
}

/// [`ViewerAction`] without `ToggleMode`/`Close`, which `apply` handles
/// itself without ever reaching [`Viewer::apply_text_movement`] (T132 fix
/// round 2, code review MINOR: replaces an `unreachable!()` catch-all with a
/// type the compiler itself can check is exhaustive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TextMovement {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl TextMovement {
    /// `None` for `ToggleMode`/`Close` - the two [`ViewerAction`] variants
    /// `apply` never passes on to [`Viewer::apply_text_movement`] in the
    /// first place.
    fn from_action(action: ViewerAction) -> Option<Self> {
        match action {
            ViewerAction::LineUp => Some(Self::LineUp),
            ViewerAction::LineDown => Some(Self::LineDown),
            ViewerAction::PageUp => Some(Self::PageUp),
            ViewerAction::PageDown => Some(Self::PageDown),
            ViewerAction::Top => Some(Self::Top),
            ViewerAction::Bottom => Some(Self::Bottom),
            ViewerAction::ToggleMode
            | ViewerAction::Close
            | ViewerAction::ScrollLeft
            | ViewerAction::ScrollRight => None,
        }
    }
}

/// [`ViewerAction`] without `ToggleMode`/`Close`, Hex mode's own counterpart
/// to [`TextMovement`] (T133) - same shape, same reason (a type the compiler
/// can check is exhaustive, rather than a runtime catch-all).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HexMovement {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

impl HexMovement {
    /// `None` for `ToggleMode`/`Close` - mirrors [`TextMovement::from_action`].
    fn from_action(action: ViewerAction) -> Option<Self> {
        match action {
            ViewerAction::LineUp => Some(Self::LineUp),
            ViewerAction::LineDown => Some(Self::LineDown),
            ViewerAction::PageUp => Some(Self::PageUp),
            ViewerAction::PageDown => Some(Self::PageDown),
            ViewerAction::Top => Some(Self::Top),
            ViewerAction::Bottom => Some(Self::Bottom),
            ViewerAction::ToggleMode
            | ViewerAction::Close
            | ViewerAction::ScrollLeft
            | ViewerAction::ScrollRight => None,
        }
    }
}

impl Viewer {
    /// Opens `path` through [`FileSource::open`] and starts in [`ViewMode::
    /// Text`], scrolled to the start (F36.1), with `focus_pending: true`. The
    /// `Err` case (F36.3: "a file that exists but cannot be opened for
    /// reading ... gives `Cannot open \"<path>\": <reason>`") is for the
    /// caller (`AppState::open_internal_viewer`) to turn into that error
    /// message; no `Viewer` is created for it.
    pub fn open(id: u64, path: PathBuf) -> io::Result<Self> {
        Self::open_shown(id, path.clone(), path)
    }

    /// T186 (F40.8): like [`Viewer::open`], but records `shown` - the path
    /// shown in the window title (Q178) - separately from `file`, the real
    /// path `source` reads bytes from. Used for an archive member's
    /// temporary extracted copy, where the two differ; every other caller
    /// (`Viewer::open`) passes the same path for both, which is exactly
    /// `open`'s own previous behavior.
    pub fn open_shown(id: u64, file: PathBuf, shown: PathBuf) -> io::Result<Self> {
        let source = FileSource::open(&file)?;
        Ok(Self::from_source_shown(id, file, shown, source))
    }

    /// The test seam: builds a [`Viewer`] over an already-built [`FileSource`]
    /// (e.g. one over a `Cursor<Vec<u8>>` or `SyntheticSource`), the same way
    /// `FileSource::new` is `FileSource::open`'s own test seam.
    pub fn from_source(id: u64, path: PathBuf, source: FileSource) -> Self {
        Self::from_source_shown(id, path.clone(), path, source)
    }

    /// [`Viewer::from_source`]'s own `shown_path`-aware counterpart (T186),
    /// mirroring [`Viewer::open_shown`]'s relationship to [`Viewer::open`].
    pub fn from_source_shown(
        id: u64,
        path: PathBuf,
        shown_path: PathBuf,
        source: FileSource,
    ) -> Self {
        Self {
            id,
            path,
            shown_path,
            mode: ViewMode::Text,
            source,
            focus_pending: true,
            top: 0,
            layout: PageLayout::default(),
            error: None,
            action_error_pending: false,
            wheel_remainder: 0.0,
            h_offset: 0,
            h_wheel_remainder: 0.0,
            text_row_offset: 0,
            top_line_rows_fresh: false,
            page_up_anchor: None,
            pending_rows: 0,
            pending_page_rows: 0,
            embed: None,
        }
    }

    /// Applies one [`ViewerAction`]. `ToggleMode` is [`Viewer::toggle_mode`]
    /// (F36.8's "keeps the place" rule, T133, replacing T131's bare flip);
    /// `Close` is handled by the caller (see this type's own doc comment),
    /// not here. The six movement actions move `top` in whichever mode is
    /// current: Text's own rules are `apply_text_movement`'s (T132); Hex's
    /// are `apply_hex_movement`'s (T133).
    pub fn apply(&mut self, action: ViewerAction) {
        match action {
            ViewerAction::ToggleMode => self.toggle_mode(),
            ViewerAction::Close => {}
            ViewerAction::LineUp
            | ViewerAction::LineDown
            | ViewerAction::PageUp
            | ViewerAction::PageDown
            | ViewerAction::Top
            | ViewerAction::Bottom => match self.mode {
                ViewMode::Text => {
                    // `TextMovement::from_action` can only return `None` for
                    // `ToggleMode`/`Close`, both already handled by the two
                    // arms above - never reachable here, but expressed as a
                    // `None` this match arm simply does nothing with
                    // (T132 fix round 2, code review MINOR) rather than as
                    // an `unreachable!()` that a future new `ViewerAction`
                    // variant could in principle make reachable.
                    if let Some(movement) = TextMovement::from_action(action) {
                        self.apply_text_movement(movement);
                    }
                }
                ViewMode::Hex => {
                    // Mirrors the `TextMovement` arm just above, for the
                    // same reason (T133).
                    if let Some(movement) = HexMovement::from_action(action) {
                        self.apply_hex_movement(movement);
                    }
                }
            },
            ViewerAction::ScrollLeft | ViewerAction::ScrollRight => {
                // T142 (F36 Finding 41): a no-op in Text mode ("Home/End
                // keep their current meaning" - and so, by the same rule,
                // does every other key Text mode never gave sideways
                // meaning to), mirroring `compare::Compare::apply`'s own
                // `ScrollLeft`/`ScrollRight` arm.
                if self.mode == ViewMode::Hex {
                    let columns: i64 = if action == ViewerAction::ScrollRight {
                        1
                    } else {
                        -1
                    };
                    self.apply_hex_scroll_delta(columns);
                }
            }
        }
    }

    /// `ToggleMode`'s F36.8 "keeps the place" rule (T133, replacing T131's
    /// bare flip): Text to Hex rounds `top` down to the start of the row
    /// that holds it (`top -= top % hex::BYTES_PER_ROW`) - pure arithmetic
    /// over a value already known, so this direction can never fail. Hex to
    /// Text asks `text::line_start_containing` for the display line that
    /// holds the top row's first byte - a real read, so it follows this
    /// module's usual read-failure convention (mirroring `finish_move`):
    /// `Ok` changes `mode` and `top` together and clears any earlier error;
    /// `Err` changes neither, and records the failure exactly like a failed
    /// movement's own (F36.9, `action_error_pending = true` so this frame's
    /// own trivial render of the still-current `top`/mode cannot clobber
    /// it - `Viewer::action_error_pending`'s own doc comment has the full
    /// rule). Either direction also resets `text_row_offset` to 0 (T172):
    /// it is meaningless outside Text mode, and tied to the specific line
    /// at `top`, which this may be about to leave or change.
    ///
    /// *Changed by review round 1 (code, MAJOR 2):* either direction also
    /// resets `layout.top_line_rows` to 1 (the "not tall" default,
    /// [`PageLayout::default`]) - stale geometry measured for whatever line
    /// Text mode was last showing must not be reused by `step_tall_line_
    /// down`/`step_tall_line_up` if a `PageDown`/`PageUp` runs in the same
    /// frame right after toggling Hex back to Text, before the next render
    /// has re-measured the line now actually at `top`.
    fn toggle_mode(&mut self) {
        match self.mode {
            ViewMode::Text => {
                self.top -= self.top % hex::BYTES_PER_ROW;
                self.mode = ViewMode::Hex;
                self.text_row_offset = 0;
                self.layout.top_line_rows = 1;
                self.top_line_rows_fresh = true;
                self.page_up_anchor = None;
                self.pending_rows = 0;
                self.pending_page_rows = 0;
                self.error = None;
                self.action_error_pending = false;
            }
            ViewMode::Hex => match text::line_start_containing(&mut self.source, self.top) {
                Ok(top) => {
                    self.top = top;
                    self.mode = ViewMode::Text;
                    self.text_row_offset = 0;
                    self.layout.top_line_rows = 1;
                    self.top_line_rows_fresh = true;
                    self.page_up_anchor = None;
                    self.pending_rows = 0;
                    self.pending_page_rows = 0;
                    self.error = None;
                    self.action_error_pending = false;
                }
                Err(e) => {
                    self.error = Some(self.read_error_message(&e));
                    self.action_error_pending = true;
                }
            },
        }
    }

    /// The six movement actions' Text-mode rules (F36.5, T132's own task
    /// text): `LineDown`/`PageDown` do nothing once `layout.eof_visible`
    /// (F36.5: "Scrolling down stops once the end of the file is fully
    /// visible"); `LineUp`/`PageUp` walk back through `text::prev_line_start`
    /// (`PageUp` `layout.page_lines` times); `Top` goes to 0; `Bottom` is
    /// [`Viewer::bottom_target`]. Takes [`TextMovement`], not the full
    /// [`ViewerAction`] (T132 fix round 2, code review MINOR) - `apply`'s own
    /// match arm is the only caller, and only ever for the six movement
    /// actions, but expressing that in the type itself (rather than an
    /// `unreachable!()` catch-all on `ToggleMode`/`Close`) means this match
    /// needs no catch-all arm at all: the compiler, not a runtime panic,
    /// catches a future movement action this doesn't handle.
    ///
    /// *Changed by T172 (F36, Finding 60):* `PageDown`/`PageUp` each now try
    /// [`Viewer::step_tall_line_down`]/[`Viewer::step_tall_line_up`] first -
    /// paging within a display line taller than the content area, without
    /// moving `top` at all - falling through to the unchanged line-level
    /// rule below exactly when there is nothing left to page through that
    /// way (either because the line at `top` was never that tall, or
    /// because the last render already reached its final chunk).
    ///
    /// *Fixed by review round 1 (code, MAJOR 1):* a `PageDown` applied right
    /// after an earlier same-frame move already left `layout.page_end`
    /// stale and behind `top` - most visibly `Bottom`/a run of `LineDown`s
    /// followed by `PageDown`, but also a second `PageDown` once
    /// `step_tall_line_down` above has nothing left to page through - used
    /// to fall all the way through to the line-level rule below, which
    /// reads that stale `layout.page_end` as the new `top`. When
    /// `page_end` is merely still equal to `top`, `finish_move`'s own
    /// `top_changed` check (added by review round 2's NEW MAJOR fix, see
    /// its doc comment) now makes that a harmless no-op on its own; but
    /// when a `Bottom`/`LineDown` has already moved `top` *ahead* of the
    /// stale `page_end`, falling through would move `top` backward to
    /// `page_end` - a real change `top_changed` has no way to tell apart
    /// from a legitimate `PageDown`. Caught here instead by its own early
    /// return, matching the pre-T172 no-op behaviour for a `page_end` that
    /// hasn't advanced past `top` yet.
    ///
    /// *Changed by T190 (F36, Finding 66):* closes four gaps T172 left open
    /// (its own task text named them as out of scope, and UX review's
    /// Finding 66 catalogued them in full):
    /// - `LineDown`/`LineUp` now try [`Viewer::step_tall_line_down_by`]/
    ///   [`Viewer::step_tall_line_up_by`] with a step of 1 row (not a whole
    ///   page) first, mirroring `PageDown`/`PageUp`'s own early-return arms,
    ///   so the wheel's own `Line`-unit notches (built from repeated
    ///   `LineDown`/`LineUp`, `ui/scroll.rs::wheel_moves`) page through a
    ///   tall line one row at a time instead of skipping it whole.
    /// - `LineUp`'s line-level fallback (moving to a genuinely different,
    ///   *previous* display line) and `PageUp`'s own line-stepping loop both
    ///   now check [`Viewer::is_likely_tall`] on the line they are about to
    ///   land on, setting `request_last_chunk` when it might be taller than
    ///   the content area - `PageUp`'s loop stops as soon as it finds one,
    ///   rather than continuing to spend its `page_lines` budget as if every
    ///   stepped-over line were an ordinary single-row one (the concrete
    ///   bug Finding 66 measured: stepping back over a 71-row line counted
    ///   it as "1 of 37 lines", so the budget ran out several hundred rows
    ///   later, past the line entirely, rather than stopping on it).
    /// - `Bottom` (End) is the same idea applied to [`Viewer::bottom_
    ///   target`]'s own backward walk from the file's last line.
    /// - Whenever one of the above sets `request_last_chunk`, and the move
    ///   actually succeeds, `text_row_offset` is set to [`LAST_CHUNK_
    ///   SENTINEL`] right after `finish_move` - `ui/viewer_view.rs::layout_
    ///   text_page` resolves it to the real last-chunk offset the next time
    ///   that line is rendered (this constant's own doc comment has the
    ///   exact resolution rule), harmlessly becoming 0 if that line turns
    ///   out not to need chunking after all.
    ///
    /// *Changed by T190 review round 2 (code + ux review):* `Viewer`'s own
    /// heuristic-driven backward walks (`PageUp`'s loop just below, and
    /// [`Viewer::bottom_target`]'s own) can only *guess* where to stop or
    /// how far a "likely tall" candidate really reaches - a byte-only,
    /// egui-free `Viewer` has no way to measure real row counts. Both now
    /// always record [`Viewer::page_up_anchor`] on success (`self.top`
    /// before the move, for `PageUp`; the file's own length, for `Bottom`)
    /// regardless of whether their own heuristic ever actually fired, so
    /// `ui/viewer_view.rs::show_text_content`'s own renderer-verification
    /// loop can measure the real page this landed on and keep correcting
    /// backward - exactly mirroring that function's own forward/EOF
    /// correction loop - until it is actually right, rather than accepting
    /// whatever `Viewer`'s own guess landed on (the concrete bugs this
    /// closes: `PageUp` landing far too early on an ordinary line merely
    /// *close* to [`text::MAX_LINE_BYTES`] - e.g. a long minified-JSON
    /// line - discarding the rest of its own walk budget; and the
    /// now-removed `layout.row_capacity`-as-line-count substitute, used
    /// when stepping back off an already-tall line, overshooting whenever
    /// the ordinary lines being stepped over are themselves more than one
    /// row each). `PageUp`'s own `budget` is accordingly simplified back to
    /// plain `layout.page_lines` - any shortfall either substitute used to
    /// paper over is now the renderer's own job to correct, measured
    /// exactly rather than guessed.
    ///
    /// Also: `LineUp`'s own entering sentinel is now [`LAST_ROW_SENTINEL`],
    /// not `LAST_CHUNK_SENTINEL` (ux review round 2 MINOR finding 3) - a
    /// single-row step into a tall line from below should land on its very
    /// last *row*, not jump a whole chunk back to its last *chunk*'s own
    /// start, which can be dozens of rows earlier and reads as a lurch for
    /// what the user pressed as a single-row step. `PageUp`'s own multi-row
    /// step keeps `LAST_CHUNK_SENTINEL` - chunk granularity is exactly what
    /// it already pages by.
    ///
    /// *Changed by T190 fix round 3 (code review MINOR D):* `page_up_
    /// anchor`'s own reset used to run unconditionally at the very top of
    /// this function, before even the early-return arms for `LineDown`/
    /// `LineUp`/`PageUp`/`PageDown` - round 2's placement, right after them,
    /// left a `PageUp`/`Bottom` from *earlier* this same frame's own anchor
    /// dangling whenever a *later* same-frame move was handled entirely
    /// through one of those early returns (most concretely: `End` then a
    /// speculative `LineDown`, [`Viewer::step_tall_line_down_by`]'s own
    /// same-frame burst branches, this round's own fix round for MAJOR A),
    /// which never used to reach the reset at all.
    ///
    /// *Changed by T190 fix round 4 (code review MINOR 2):* round 3's own
    /// unconditional reset, above, turned out to be too aggressive the
    /// *other* way - it cleared the anchor on a later same-frame move that
    /// does not change `top` at all (a speculative-only `LineDown`/
    /// `LineUp`), throwing away `PageUp`/`Bottom`'s own correction
    /// opportunity even though nothing conflicting actually happened. Moved
    /// into [`Viewer::finish_move`]'s own `top_changed` branch instead -
    /// [`Viewer::page_up_anchor`]'s own doc comment has the full rule, and
    /// why round 3's original leak case still cannot regress.
    ///
    /// *Changed by T192 (F36, Finding 68):* `LineUp`'s own entering arm used
    /// to set `request_last_chunk` from a single [`Viewer::is_likely_tall`]
    /// call on the line it is about to enter - that heuristic is
    /// byte-length (and hard-split) only, so a short, TAB-dense line that
    /// still wraps past the content area never tripped it: no sentinel ever
    /// got set, `text_row_offset` stayed the ordinary `0` a fresh entry
    /// always starts at, and a same-frame repeat `LineUp` (the wheel's own
    /// notch, 3 of them) read that plain `0` as "already measured, and
    /// really is 1 row" - [`Viewer::top_line_rows_fresh`]'s own doc comment
    /// has why that distinction matters - and fell through to the ordinary,
    /// *line-level* `LineUp` right here, which then moved straight past the
    /// line it had only just landed on to the one before it. Now `LineUp`
    /// always requests the last row, whether or not `is_likely_tall` agrees:
    /// [`Viewer::step_tall_line_up_by`]'s own existing, unmodified
    /// still-unresolved-sentinel branch is what then buffers any same-frame
    /// repeat against it, exactly as it already does for a line `is_likely_
    /// tall` *does* catch; harmless for a genuinely 1-row line, since
    /// [`Viewer::resolve_row_offset_sentinel`] resolves `LAST_ROW_SENTINEL`
    /// to `total_rows - 1`, which is just `0` again once a render actually
    /// measures it. `is_likely_tall` is no longer called here at all - there
    /// is no longer a result of its own left for this decision to use.
    fn apply_text_movement(&mut self, action: TextMovement) {
        match action {
            TextMovement::PageDown if !self.layout.eof_visible && self.step_tall_line_down() => {
                return;
            }
            TextMovement::PageDown
                if !self.layout.eof_visible && self.layout.page_end <= self.top =>
            {
                // `layout.page_end` hasn't advanced past `top` - either
                // still stale-equal to it (a non-final chunk from the last
                // render, or `step_tall_line_down` just returning `false`
                // with nothing left to page through), or, after an earlier
                // same-frame `Bottom`/`LineDown`, stale and now *behind*
                // `top`. Do nothing rather than falling through to
                // `finish_move(Ok(layout.page_end))`, which in the
                // behind-`top` case would move `top` backward - a real
                // change its own `top_changed` check can't catch, since
                // `top` really would be changing, just in the wrong
                // direction (see this function's own doc comment, review
                // round 1 MAJOR 1).
                return;
            }
            TextMovement::PageUp if self.step_tall_line_up() => return,
            TextMovement::LineDown
                if !self.layout.eof_visible
                    && self.step_tall_line_down_by(1, StepGranularity::Line) =>
            {
                return;
            }
            TextMovement::LineUp if self.step_tall_line_up_by(1, StepGranularity::Line) => {
                return;
            }
            _ => {}
        }
        let mut request_last_chunk = false;
        // T190 fix round 4 (code review MINOR 2): the anchor `PageUp`/
        // `Bottom` want recorded on success, applied *after* `self.finish_
        // move` below, exactly mirroring how `request_last_chunk` is
        // already applied to `text_row_offset` after that same call - so
        // `finish_move`'s own `top_changed` reset ([`Viewer::page_up_
        // anchor`]'s own doc comment) clears whatever stale anchor was
        // already there first, without immediately clobbering the fresh
        // one this same call is about to set.
        let mut anchor_to_set: Option<u64> = None;
        let result = match action {
            TextMovement::LineDown => {
                if self.layout.eof_visible {
                    Ok(self.top)
                } else {
                    // T132 fix round 2 (code review MAJOR): refuse to
                    // advance past a line that already reaches EOF, even
                    // though `layout.eof_visible` (set by the *previous*
                    // frame's render) hasn't caught up yet - otherwise a
                    // burst of `LineDown`s applied within one frame (one
                    // `Line`-unit wheel notch is 3 of them) can walk `top`
                    // one line at a time right up to `len`, a fully blank
                    // page, before the renderer ever gets a chance to notice
                    // and set `eof_visible`.
                    text::line_at(&mut self.source, self.top).map(|line| {
                        if line.next >= self.source.len() {
                            self.top
                        } else {
                            line.next
                        }
                    })
                }
            }
            // T192 (F36, Finding 68): no longer asks `Viewer::is_likely_tall`
            // about the line it is entering - see this function's own doc
            // comment for why always requesting the last row here, rather
            // than only when that byte-length heuristic agrees, is both
            // necessary (it can miss a short, TAB-dense tall line) and
            // harmless (it resolves right back to row 0 for a genuinely
            // 1-row line once a render measures it for real).
            TextMovement::LineUp => text::prev_line_start(&mut self.source, self.top)
                .inspect(|_| request_last_chunk = true),
            TextMovement::PageDown => Ok(self.real_page_down_target()),
            TextMovement::PageUp => {
                // T190 review round 2: the pre-move `top` - `Viewer::
                // page_up_anchor`'s own doc comment has why this is handed
                // to the renderer unconditionally below, rather than only
                // when this loop's own heuristic fires.
                //
                // *Changed by T190 fix round 4:* the walk itself is now
                // [`Viewer::real_page_up_step`] (extracted so [`Viewer::
                // resolve_pending_page_rows`] can also apply "one ordinary
                // PageUp" when resolving a page-sized speculative step
                // against a line that turns out not to be tall after all);
                // recording the anchor is deferred to `anchor_to_set`,
                // applied after `self.finish_move` below (that variable's
                // own comment, just above this match, has why).
                let anchor = self.top;
                match self.real_page_up_step() {
                    Ok((pos, tall)) => {
                        request_last_chunk = tall;
                        anchor_to_set = Some(anchor);
                        Ok(pos)
                    }
                    Err(e) => Err(e),
                }
            }
            TextMovement::Top => Ok(0),
            TextMovement::Bottom => match self.bottom_target() {
                Ok((pos, tall)) => {
                    request_last_chunk = tall;
                    // T190 review round 2: the file's own length - mirrors
                    // `PageUp`'s own `page_up_anchor`, just above, set
                    // unconditionally on success for the same reason
                    // (`Viewer::page_up_anchor`'s own doc comment).
                    //
                    // *Changed by T190 fix round 4:* deferred to `anchor_to_
                    // set`, same as `PageUp`'s own arm just above.
                    anchor_to_set = Some(self.source.len());
                    Ok(pos)
                }
                Err(e) => Err(e),
            },
        };
        // UX review round 1 (NEW MAJOR, found alongside T172's own code
        // review): only `Top` (Home) forces `text_row_offset` back to 0
        // even when the resolved `top` is the *same* value `self.top`
        // already had - seeking to the line's own first chunk is exactly
        // what Home means, regardless of whether `top` itself needed to
        // move to get there. Every other movement that resolves to an
        // unchanged `top` (most commonly `PageDown`/`LineDown`/`Bottom`
        // once `eof_visible`, each with their own explicit `Ok(self.top)`
        // no-op arm above) must leave `text_row_offset` alone - see
        // `finish_move`'s own doc comment for why unconditionally
        // resetting it here used to make repeated `PageDown`/End/wheel-down
        // on a tall last line flip-flop between its first and last chunk.
        let succeeded = result.is_ok();
        self.finish_move(result, matches!(action, TextMovement::Top));
        // T190 (Finding 66, gap 1): applied *after* `finish_move`, which
        // would otherwise reset `text_row_offset` back to 0 (the "entered a
        // new line, start at its first chunk" rule every other move needs) -
        // overriding that, here, specifically asks for the *last* row or
        // chunk instead, resolved by the renderer the next time this line
        // is actually drawn (`LAST_CHUNK_SENTINEL`/[`LAST_ROW_SENTINEL`]'s
        // own doc comments). Harmless to set again on a no-op move that
        // already left it there (idempotent: the renderer resolves the same
        // sentinel to the same real offset either way), so this does not
        // need to check whether `top` itself actually changed.
        //
        // *Changed by T190 review round 2 (ux review MINOR finding 3):*
        // `LineUp` specifically - the only one-row-at-a-time move among the
        // three that can set `request_last_chunk` - uses `LAST_ROW_
        // SENTINEL`, not `LAST_CHUNK_SENTINEL`: entering a tall line one row
        // at a time should land on its very last *row*, not jump a whole
        // chunk back to the last chunk's own start. `PageUp`/`Bottom` keep
        // `LAST_CHUNK_SENTINEL` - both already page by a whole chunk at a
        // time.
        if succeeded {
            // T190 fix round 4 (code review MINOR 2): applied here, after
            // `finish_move` - which, in its own `top_changed` branch, just
            // reset `page_up_anchor` to `None` first - rather than inline
            // while computing `result` above, so `PageUp`/`Bottom`'s own
            // fresh anchor (`anchor_to_set`, set only by those two arms) is
            // never immediately clobbered by that same reset (`Viewer::
            // page_up_anchor`'s own doc comment has the full rule).
            if let Some(anchor) = anchor_to_set {
                self.page_up_anchor = Some(anchor);
            }
            if request_last_chunk {
                self.text_row_offset = if action == TextMovement::LineUp {
                    LAST_ROW_SENTINEL
                } else {
                    LAST_CHUNK_SENTINEL
                };
            }
        }
    }

    /// `Bottom`'s target (F36.5's End, and `scroll_to_fraction`'s `f >= 1.0`
    /// case, T132): 0 for an empty file; otherwise the start of the display
    /// line containing the file's last byte, stepped back one more time for
    /// every line of `layout.page_lines` but the last, so the *whole* last
    /// window-full ends up on screen (F36.5: "End ... goes to the last
    /// window-full").
    ///
    /// *Changed by T190 (F36, Finding 66, gap 3):* also returns whether the
    /// line landed on might be taller than the content area
    /// ([`Viewer::is_likely_tall`]), checked on the file's last line itself
    /// first (so `Bottom`/End only reaches EOF when that line is tall, not
    /// a chunk or two short of it - [`Viewer::apply_text_movement`]'s own
    /// doc comment has how the caller acts on this) and, if that line is
    /// not the culprit, on every earlier line this still steps back over -
    /// stopping there instead of continuing to treat it as just one more
    /// ordinary row of the backward walk's own `page_lines` budget, the same
    /// reasoning as `PageUp`'s own loop in `apply_text_movement`.
    fn bottom_target(&mut self) -> io::Result<(u64, bool)> {
        let len = self.source.len();
        if len == 0 {
            return Ok((0, false));
        }
        let mut pos = text::line_start_containing(&mut self.source, len - 1)?;
        if self.is_likely_tall(pos)? {
            return Ok((pos, true));
        }
        for _ in 0..self.layout.page_lines.saturating_sub(1) {
            let prev = text::prev_line_start(&mut self.source, pos)?;
            if prev == pos {
                // Already at the file's very first line - no further
                // backward progress is possible (`text::prev_line_start`'s
                // own "0 always stays 0" rule).
                break;
            }
            pos = prev;
            if self.is_likely_tall(pos)? {
                return Ok((pos, true));
            }
        }
        Ok((pos, false))
    }

    /// [`Viewer::apply_text_movement`]'s `PageUp` own backward walk (T190
    /// fix round 4, MAJOR regression fix): extracted, unchanged, from that
    /// function's own `PageUp` arm so [`Viewer::resolve_pending_page_rows`] can
    /// also apply "one ordinary `PageUp`" when resolving a page-sized
    /// speculative step against a line that turns out, once a render
    /// actually measures it, not to be taller than the content area after
    /// all (`Viewer::pending_page_rows`'s own doc comment has why that must
    /// never instead be translated into an equivalent *count* of line-level
    /// moves, mirroring [`Viewer::pending_rows`]'s own replay). Walks back
    /// through `text::prev_line_start` up to `layout.page_lines` times,
    /// stopping early the moment [`Viewer::is_likely_tall`] agrees a
    /// stepped-over line might itself be taller than the content area
    /// (rather than spending the rest of this walk's own budget as if that
    /// line, possibly many rows tall, were just one more ordinary row -
    /// `apply_text_movement`'s own doc comment has the concrete bug this
    /// closes). Returns the furthest position reached and whether that
    /// stopping line might be tall; does not itself touch [`Viewer::
    /// page_up_anchor`] - every caller decides when, and against which
    /// pre-move `top`, to record that.
    fn real_page_up_step(&mut self) -> io::Result<(u64, bool)> {
        let mut pos = self.top;
        let mut stepped = Ok(pos);
        let mut request_last_chunk = false;
        let budget = self.layout.page_lines.max(1);
        for _ in 0..budget {
            match text::prev_line_start(&mut self.source, pos) {
                Ok(p) => {
                    pos = p;
                    stepped = Ok(pos);
                    match self.is_likely_tall(pos) {
                        Ok(true) => {
                            request_last_chunk = true;
                            break;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            stepped = Err(e);
                            break;
                        }
                    }
                }
                Err(e) => {
                    stepped = Err(e);
                    break;
                }
            }
        }
        stepped.map(|p| (p, request_last_chunk))
    }

    /// [`Viewer::apply_text_movement`]'s `PageDown` own ordinary, line-level
    /// target (T190 fix round 4, MAJOR regression fix): extracted,
    /// unchanged, from that function's own `PageDown` arm so [`Viewer::
    /// resolve_pending_page_rows`] can also apply "one ordinary `PageDown`" -
    /// pure arithmetic over values already known from the last render (like
    /// [`Viewer::step_tall_line_down`]'s own reasoning), so this can never
    /// fail: `self.top` once `layout.eof_visible` (a no-op - already at the
    /// end), otherwise `layout.page_end`, the position a full page laid out
    /// forward from `top` reached.
    fn real_page_down_target(&self) -> u64 {
        if self.layout.eof_visible {
            self.top
        } else {
            self.layout.page_end
        }
    }

    /// [`Viewer::apply_text_movement`]'s `PageDown` own first move (T172,
    /// F36 Finding 60): if the display line at `top` is taller than the
    /// content area (`layout.top_line_rows > layout.row_capacity`) and the
    /// last render did not yet reach its final chunk (`text_row_offset +
    /// row_capacity < top_line_rows`), advances `text_row_offset` by one
    /// page's worth of rows (`layout.row_capacity`) and returns `true` -
    /// `top` itself is left unchanged, since this pages *within* the
    /// current line rather than past it. Pure arithmetic over values
    /// already known from the last render, so - mirroring
    /// [`Viewer::apply_hex_movement`]'s own reasoning - this can never fail,
    /// and clears `action_error_pending` (but not `error` itself, by that
    /// same reasoning) exactly like that function does.
    ///
    /// Returns `false` once there is nothing left to page through within
    /// this line this way: either it was never taller than the content area
    /// in the first place (the common case), or the previous render already
    /// showed its final chunk (`page_end` has already moved on to this
    /// line's own `next`, so the ordinary line-level `PageDown` right below
    /// this call in `apply_text_movement` picks up from there exactly as
    /// before T172).
    ///
    /// *Changed by T190 (F36, Finding 66, gap 2):* the former MINOR 6
    /// follow-up gap this doc comment used to flag - `LineDown`/`LineUp`,
    /// and so the wheel's own `Line`-unit notches built from them, still
    /// moving by a whole display line even within a tall one - is closed:
    /// [`Viewer::step_tall_line_down_by`] (this function's own thin, `step
    /// == row_capacity` wrapper over it) is now also called with `step ==
    /// 1` by `apply_text_movement`'s own `LineDown` arm.
    fn step_tall_line_down(&mut self) -> bool {
        let capacity = self.layout.row_capacity.max(1) as u64;
        self.step_tall_line_down_by(capacity, StepGranularity::Page)
    }

    /// [`Viewer::step_tall_line_down`]'s own generalisation (T190, F36
    /// Finding 66, gap 2): identical rule, but by `step` rows instead of
    /// always a whole page's worth (`layout.row_capacity`) - `PageDown`'s
    /// own call (`step_tall_line_down`, above) still pages a full page at a
    /// time; `apply_text_movement`'s `LineDown` arm calls this directly with
    /// `step == 1`, so the wheel's own `Line`-unit notches (3 `LineDown`s
    /// each, `ui/scroll.rs::wheel_moves`) step through a tall line one row
    /// at a time instead of skipping it whole. The stopping rule - whether
    /// there is a further chunk left to page to at all - is unchanged by
    /// `step`: it only ever depends on `remaining > capacity`, i.e. whether
    /// the *rest* of the line (from wherever `text_row_offset` already is)
    /// still exceeds one page, regardless of how big a step this call takes
    /// to get there - so a `step` smaller than `capacity` simply means more
    /// calls are needed to reach the same last-chunk offset, not a
    /// different one once it is reached.
    ///
    /// *Changed by T190 review round 2 (code review finding 7):* first
    /// resolves `text_row_offset` away from either sentinel
    /// ([`Viewer::resolve_row_offset_sentinel`]'s own doc comment) - a
    /// same-frame repeat move must not do raw `+ step` arithmetic directly
    /// on one (`MAX - n`/`MAX - 1 - n` for a growing `n` all still resolve,
    /// at render time, to the exact same offset regardless of `n`, silently
    /// swallowing every one of those extra moves).
    ///
    /// *Changed by T190 review round 2 (code + ux review):* also tried when
    /// `remaining <= capacity` - meaning `self.layout.top_line_rows` says
    /// this line is not (or no longer) tall - but only when [`Viewer::
    /// top_line_rows_fresh`] says that is not yet a real measurement of the
    /// line actually at `top` (that field's own doc comment has the exact
    /// distinction): a multi-`LineDown` wheel notch's 2nd/3rd event, landing
    /// on a tall line's own first row *this same frame* via its own 1st
    /// event (which moved `top` there, and so reset `top_line_rows` to the
    /// stale "not tall" default), used to read that stale default as a real
    /// "only 1 row, nothing to step through" verdict and fall through to
    /// the ordinary line-level `LineDown` right below this call in
    /// `apply_text_movement` - skipping straight over the tall line it had
    /// only just landed on, the same symptom T190's own gap 2 fix closed
    /// for the *first* event of a notch, just reached a different way.
    /// `Viewer::is_likely_tall`'s own byte-length heuristic is the only hint
    /// available before the next render actually measures this line - if it
    /// agrees this might be tall, that speculation is now recorded in
    /// [`Viewer::pending_rows`] rather than applied to `text_row_offset`
    /// directly (*changed by T190 fix round 3, code review MAJOR A* - see
    /// that field's own doc comment for why: on a common line-length class
    /// that is merely "likely tall" by byte length but turns out *not*
    /// actually tall once measured, applying every speculative step
    /// straight to `text_row_offset` used to lose every one of them beyond
    /// the first the instant the renderer's own save-back saw the real
    /// measurement and reset it back to 0 - a same-frame burst of several
    /// `LineDown`s, one `Line`-unit wheel notch's worth, moved only one
    /// display line instead of several, both LineDown and LineUp.
    /// [`Viewer::resolve_pending_rows`], called once that render actually
    /// happens, is what now turns this into either real `text_row_offset`
    /// steps or that many ordinary line-level moves, depending on what the
    /// render finds).
    ///
    /// *Changed by T190 fix round 3 (ux review MINOR C):* once `remaining <=
    /// capacity` - previously always an immediate `false` once `top_line_
    /// rows_fresh` is `false` (the line is confirmed, not newly-landed-on) -
    /// a `step` smaller than `capacity` (`LineDown`/a wheel notch, as
    /// opposed to `PageDown`'s own `step == capacity`, which keeps its
    /// existing "stop once on the last chunk" behaviour unchanged) keeps
    /// advancing `text_row_offset` one `step` at a time until it actually
    /// reaches this line's own last row (`total_rows - 1`), rather than
    /// jumping straight past however many rows (up to `capacity - 1` of
    /// them) were still left to reveal one at a time - the `PageDown`-style
    /// "whole chunk at once" jump makes sense for a full-page step, but
    /// reads as a lurch for a single-row one.
    ///
    /// *Changed by T192 (F36, Finding 68):* the `top_line_rows_fresh` branch
    /// below used to call [`Viewer::is_likely_tall`] and only speculate when
    /// it agreed the line might be tall - but that heuristic is byte-length
    /// (and hard-split) only, so a short, TAB-dense line (a TSV row with
    /// hundreds of short/empty fields, say) that still wraps past the
    /// content area at the current window width never tripped it, and a
    /// same-frame repeat move landing here fell through to the ordinary
    /// line-level `LineDown` instead - skipping straight over it, the exact
    /// "jumped over" symptom T190 closed for every *other* class of tall
    /// line. Dropped entirely: `top_line_rows_fresh` alone already means
    /// nothing real is known about this line's height yet this frame, so
    /// speculating unconditionally is the only way to never skip it - and it
    /// is safe now that [`Viewer::resolve_pending_rows`]/[`Viewer::
    /// resolve_pending_page_rows`]'s own "not actually tall" replay path is
    /// lossless, so a speculative step buffered against a line that turns
    /// out ordinary costs nothing beyond that one extra, harmless check.
    fn step_tall_line_down_by(&mut self, step: u64, granularity: StepGranularity) -> bool {
        self.resolve_row_offset_sentinel();
        if self.text_row_offset >= LAST_CHUNK_SENTINEL / 2 {
            // Still unresolved (`top_line_rows_fresh`: no render has
            // measured this line yet this frame) - accumulate the
            // speculated step in `pending_rows`/`pending_page_rows`, picked by
            // `granularity` (T190 fix round 3, MAJOR A; split into the two
            // separate fields by T190 fix round 4's own MAJOR regression
            // fix - that round's doc comment on [`StepGranularity`] has
            // why) - and report "handled" so the line-level `LineDown`
            // below does not skip past it; this self-corrects, via
            // [`Viewer::resolve_pending_rows`]/[`Viewer::
            // resolve_pending_page_rows`], once a render actually measures
            // the line and resolves the sentinel for real.
            self.accumulate_pending(step as i64, granularity);
            return true;
        }
        let total_rows = self.layout.top_line_rows as u64;
        let capacity = self.layout.row_capacity.max(1) as u64;
        if total_rows <= capacity {
            // Confirmed, by an actual render, not to be (or no longer be) a
            // tall line at all - nothing for this function to do, unless
            // this is still the freshly-landed-on, not-yet-measured line a
            // same-frame burst's own earlier event just moved `top` onto
            // (`top_line_rows_fresh`). T192 (F36, Finding 68): speculate
            // unconditionally in that case - no call to `Viewer::
            // is_likely_tall` here any more (this function's own doc
            // comment has why its byte-length heuristic is not trustworthy
            // enough to gate this).
            if self.top_line_rows_fresh {
                self.accumulate_pending(step as i64, granularity);
                self.action_error_pending = false;
                return true;
            }
            return false;
        }
        let last_row = total_rows - 1;
        let remaining = total_rows.saturating_sub(self.text_row_offset);
        if remaining > capacity || (step < capacity && self.text_row_offset < last_row) {
            self.text_row_offset = (self.text_row_offset + step).min(last_row);
            self.action_error_pending = false;
            true
        } else {
            false
        }
    }

    /// [`Viewer::step_tall_line_down`]'s own reverse (T172, F36 Finding 60),
    /// tried first by `PageUp` in [`Viewer::apply_text_movement`]: if
    /// `text_row_offset` is still past 0 - meaning the last render showed
    /// some chunk of the tall line at `top` other than its first - steps it
    /// back by one page's worth of rows (never underflowing past 0) and
    /// returns `true`, leaving `top` unchanged. Returns `false` once back at
    /// this line's own first chunk (`text_row_offset` already 0, whether
    /// because it was never a tall line or because this has already walked
    /// all the way back to its start), leaving the ordinary line-level
    /// `PageUp` right below this call to step `top` back to the *previous*
    /// display line exactly as before T172 - landing on that previous
    /// line's own first chunk, not its last, if it too turns out to be
    /// taller than the content area.
    ///
    /// *Scope note (review round 1, MINOR 5):* landing on the first chunk
    /// rather than the last, when `PageUp`/`LineUp` is entering a tall line
    /// fresh (from `text_row_offset == 0`, i.e. this function itself returns
    /// `false`) rather than continuing to walk back within one it is
    /// already mid-way through, used to be a deliberate, narrow-scope
    /// choice, not a hard requirement of the egui-free arithmetic itself -
    /// resolved exactly as this doc comment's own round 1 sketch proposed:
    /// see `LAST_CHUNK_SENTINEL`'s own doc comment and `apply_text_
    /// movement`'s `LineUp`/`PageUp` arms (T190, F36 Finding 66, gap 1).
    ///
    /// *Changed by T190 (F36, Finding 66, gap 2):* generalised into
    /// [`Viewer::step_tall_line_up_by`] (this function's own thin, `step ==
    /// row_capacity` wrapper over it), mirroring [`Viewer::step_tall_line_
    /// down`]'s own split - `apply_text_movement`'s `LineUp` arm calls that
    /// with `step == 1`.
    fn step_tall_line_up(&mut self) -> bool {
        let capacity = self.layout.row_capacity.max(1) as u64;
        self.step_tall_line_up_by(capacity, StepGranularity::Page)
    }

    /// [`Viewer::step_tall_line_up`]'s own generalisation (T190, F36 Finding
    /// 66, gap 2) - mirrors [`Viewer::step_tall_line_down_by`]'s own doc
    /// comment, just stepping `text_row_offset` back towards 0 instead of
    /// forward.
    ///
    /// *Changed by T190 review round 2 (code review finding 7):* first
    /// resolves `text_row_offset` away from either sentinel ([`Viewer::
    /// resolve_row_offset_sentinel`]'s own doc comment), for the same reason
    /// [`Viewer::step_tall_line_down_by`] does.
    ///
    /// *Changed by T190 review round 2 (code + ux review):* if it is *still*
    /// unresolved after that (`top_line_rows_fresh`: `LineUp`'s own entering
    /// move, earlier this same frame, set [`LAST_ROW_SENTINEL`] on a line no
    /// render has measured yet, so there is nothing real to resolve it to
    /// yet), report "handled" rather than falling through to the ordinary
    /// line-level `LineUp` right below this call in `apply_text_movement` -
    /// without this, a multi-`LineUp` wheel notch's 2nd/3rd event, landing
    /// on a tall line's own last row *this same frame* via its own 1st
    /// event, would skip straight past it to the *previous* display line,
    /// mirroring [`Viewer::step_tall_line_down_by`]'s own symmetric fix.
    /// Unlike that function's own speculative branch, this never needs to
    /// call `Viewer::is_likely_tall` again itself: the entering move that
    /// set the still-unresolved sentinel already called it once, which is
    /// exactly why a sentinel is there to resolve in the first place - see
    /// that entering arm's own T192 change note (`Viewer::apply_text_
    /// movement`'s `LineUp` arm) for why it no longer takes that single
    /// call's own verdict as the last word.
    ///
    /// *Changed by T190 fix round 3 (code review MAJOR A):* a same-frame
    /// repeat move landing on this still-unresolved branch now also
    /// accumulates the swallowed backward step in [`Viewer::pending_rows`]
    /// (negative, mirroring [`Viewer::step_tall_line_down_by`]'s own
    /// positive accumulation) - without this, every one of those repeats
    /// beyond the first (one `Line`-unit wheel notch's worth of `LineUp`s,
    /// say) used to be dropped outright the instant a render measured this
    /// line as not actually tall after all, since nothing ever recorded
    /// that they had been attempted at all. [`Viewer::resolve_pending_
    /// rows`], called once that render happens, turns this into either
    /// real `text_row_offset` steps or that many ordinary line-level
    /// `LineUp` moves, depending on what the render finds.
    ///
    /// *Changed by T190 fix round 4 (MAJOR regression fix):* takes
    /// `granularity` ([`StepGranularity`]'s own doc comment), threaded
    /// through to [`Viewer::accumulate_pending`] exactly like [`Viewer::
    /// step_tall_line_down_by`]'s own matching change - splits what used to
    /// be one shared accumulator into [`Viewer::pending_rows`] (line-sized)
    /// and [`Viewer::pending_page_rows`] (page-sized), so [`Viewer::resolve_
    /// pending_page_rows`] can never misinterpret a page-sized backward step as
    /// several line-sized ones.
    fn step_tall_line_up_by(&mut self, step: u64, granularity: StepGranularity) -> bool {
        self.resolve_row_offset_sentinel();
        if self.text_row_offset >= LAST_CHUNK_SENTINEL / 2 {
            self.accumulate_pending(-(step as i64), granularity);
            return true;
        }
        if self.text_row_offset > 0 {
            self.text_row_offset = self.text_row_offset.saturating_sub(step);
            self.action_error_pending = false;
            true
        } else {
            false
        }
    }

    /// T190 fix round 4 (MAJOR regression fix): accumulates a speculated
    /// `delta` row count into whichever of [`Viewer::pending_rows`]
    /// (line-sized) or [`Viewer::pending_page_rows`] (page-sized) `granularity`
    /// selects - both are row counts (T193, F36 Finding 69's own rename of
    /// the latter field has why; `delta` is already `step` rows at the
    /// point it is recorded, never a plain count of speculated moves) -
    /// [`StepGranularity`]'s own doc comment has why the two must
    /// be kept structurally separate rather than merged into one field keyed
    /// by comparing `step` to `row_capacity` later. Shared by [`Viewer::
    /// step_tall_line_down_by`]'s and [`Viewer::step_tall_line_up_by`]'s own
    /// same-frame speculative branches (`delta` positive for the former,
    /// negative for the latter).
    fn accumulate_pending(&mut self, delta: i64, granularity: StepGranularity) {
        match granularity {
            StepGranularity::Line => {
                self.pending_rows = self.pending_rows.saturating_add(delta);
            }
            StepGranularity::Page => {
                self.pending_page_rows = self.pending_page_rows.saturating_add(delta);
            }
        }
    }

    /// T190 review round 2 (code review finding 7): resolves `text_row_
    /// offset` away from either sentinel ([`LAST_CHUNK_SENTINEL`]/
    /// [`LAST_ROW_SENTINEL`]) using the real geometry [`Viewer::
    /// top_line_rows_fresh`] says is actually known for the line at `top` -
    /// a no-op (the common case: `text_row_offset` is an ordinary, already
    /// in-range row/chunk number, not a sentinel at all) unless it is
    /// exactly `>= LAST_CHUNK_SENTINEL / 2` (`LAST_ROW_SENTINEL`, one below
    /// `LAST_CHUNK_SENTINEL`, is comfortably inside that range too), in
    /// which case:
    /// - If [`Viewer::top_line_rows_fresh`] is `false` - geometry for the
    ///   line at `top` is real, measured by an actual render - resolves
    ///   straight to it: `total_rows - 1` (this line's own last row) for
    ///   `LAST_ROW_SENTINEL`, or `((total_rows - 1) / capacity) * capacity`
    ///   (this line's own last chunk's start, the same formula `ui/
    ///   viewer_view.rs::layout_text_page` itself resolves the same
    ///   sentinel to) for `LAST_CHUNK_SENTINEL`.
    /// - If it is `true` - no render has measured this line yet, so there
    ///   is nothing real to resolve to - left exactly as it was: still a
    ///   sentinel, for [`Viewer::step_tall_line_down_by`]/[`Viewer::
    ///   step_tall_line_up_by`]'s own callers to read as "not yet resolved
    ///   this frame" rather than a real offset.
    ///
    /// Called by both `_by` functions before doing any further arithmetic
    /// on `text_row_offset`, so a same-frame repeat move (key repeat, or a
    /// wheel notch's 2nd/3rd event) never does raw arithmetic directly on
    /// the sentinel itself - `MAX - n`/`MAX - 1 - n` for a growing `n` used
    /// to still resolve, at render time, to the exact same offset regardless
    /// of `n`, silently swallowing every one of those extra moves instead of
    /// actually moving further.
    fn resolve_row_offset_sentinel(&mut self) {
        if self.text_row_offset < LAST_CHUNK_SENTINEL / 2 || self.top_line_rows_fresh {
            return;
        }
        let total_rows = self.layout.top_line_rows.max(1) as u64;
        let capacity = self.layout.row_capacity.max(1) as u64;
        self.text_row_offset = if self.text_row_offset == LAST_ROW_SENTINEL {
            total_rows - 1
        } else {
            ((total_rows - 1) / capacity) * capacity
        };
    }

    /// T190 (F36, Finding 66, gaps 1 and 3): whether the display line
    /// starting at `pos` is likely taller than the content area, checked
    /// without any render (`Viewer` is deliberately egui-free - this
    /// function's own callers' doc comments have why). Two bytes-only
    /// signals, since wrapped row count itself depends on pixel geometry
    /// this type never has:
    /// - [`text::is_hard_split`]: a display line that needed splitting at
    ///   [`text::MAX_LINE_BYTES`] because no LF came first. Every tall line
    ///   this feature's own fixtures and acceptance criteria exercise (TAB
    ///   expansion or a long run of binary-content-as-text, `step_tall_
    ///   line_down`'s own doc comment) is long enough to need one in the
    ///   first place - reaching a page's worth of *wrapped* rows without
    ///   ever reaching the 1024-byte cap first would need an implausibly
    ///   narrow window, well under this app's own 480-wide minimum (F36.4).
    /// - A close call on byte length alone (`content_end - start` within 8
    ///   of [`text::MAX_LINE_BYTES`]): [`text::is_hard_split`]'s own `next <
    ///   len` half can never hold for the file's *last* display line -
    ///   nothing ever follows it, hard split or not - so `Bottom`/End
    ///   (gap 3) needs this second check to catch a tall line that happens
    ///   to also be the file's last one. The small slack covers [`text::
    ///   line_at`]'s own UTF-8-boundary back-off (up to 3 bytes short of the
    ///   cap).
    ///
    /// Neither is a guarantee - a line that wraps to more rows than a page
    /// fits *without* ever reaching either signal (an unusually narrow
    /// window wrapping an otherwise ordinary, short line) is not caught,
    /// and still lands on its first chunk as before this task. Over-
    /// triggering the other way is harmless either way:
    /// `ui/viewer_view.rs::show_text_content`'s own effective-offset-saving
    /// logic already resets `text_row_offset` back to 0 once a line turns
    /// out to fit the content area after all.
    fn is_likely_tall(&mut self, pos: u64) -> io::Result<bool> {
        let line = text::line_at(&mut self.source, pos)?;
        let len = self.source.len();
        if text::is_hard_split(&line, len) {
            return Ok(true);
        }
        let byte_len = line.content_end.saturating_sub(line.start);
        Ok(byte_len + 8 >= text::MAX_LINE_BYTES as u64)
    }

    /// Records a move's outcome (shared by `apply_text_movement` and
    /// [`Viewer::scroll_to_fraction`]'s own Text-mode branch, T132's own task
    /// text): `Ok` moves `top` there and clears `error`; `Err` sets `error`
    /// to F36.9's message and leaves `top` where it was. Also maintains
    /// `action_error_pending` (T132 fix round 3, code review MAJOR: its own
    /// doc comment has why) in step with `error` itself.
    ///
    /// *Changed by T172 (F36, Finding 60):* an `Ok` outcome whose `top`
    /// actually changes also resets `text_row_offset` to 0 - every caller of
    /// this function that actually moves `top` moves it to a (new) display
    /// line's own start, never mid-line, so any row offset a previous
    /// `PageDown` left mid-line no longer applies. The only moves that
    /// change `text_row_offset` without going through this function at all
    /// are [`Viewer::step_tall_line_down`]/[`Viewer::step_tall_line_up`]
    /// themselves, which leave `top` unchanged.
    ///
    /// *Changed by review round 1 (code, MAJOR 2):* an `Ok` outcome whose
    /// `top` actually differs from the current one also resets
    /// `layout.top_line_rows` to 1 - the geometry it describes belongs to
    /// the *previous* line at `top`, which this move is leaving, so it must
    /// not be reused by `step_tall_line_down`/`step_tall_line_up` if a
    /// second `PageDown`/`PageUp` runs in the same frame right after this
    /// one moved `top` onto a different line, before the next render has
    /// re-measured it for real. Left alone when `top` is confirmed
    /// unchanged (e.g. `eof_visible`'s own no-op `Ok(self.top)`): the line
    /// at `top` is still the same one, so its geometry is not actually
    /// stale.
    ///
    /// *Changed by UX review round 1 (NEW MAJOR, alongside T172's own code
    /// review):* `text_row_offset` used to be reset to 0 on every `Ok`
    /// outcome unconditionally, even one that resolves to the *same* `top`
    /// the caller already had (most commonly `PageDown`/`LineDown`/`Bottom`
    /// at EOF, each with their own explicit `Ok(self.top)` no-op arm in
    /// [`Viewer::apply_text_movement`]) - on a tall last line, this made a
    /// second `PageDown` (or End, or a wheel notch down) jump backward from
    /// the line's last chunk to its first and flip-flop on every further
    /// press, since nothing else ever moved `text_row_offset` back up again.
    /// Now takes `force_reset_offset` (only ever `true` for `Top`/Home,
    /// [`Viewer::apply_text_movement`]'s own call has why) so the common
    /// case - `top` genuinely unchanged - leaves `text_row_offset` alone,
    /// while `Top` still always seeks to the line's own first chunk even if
    /// `top` itself happened to already be 0.
    fn finish_move(&mut self, result: io::Result<u64>, force_reset_offset: bool) {
        match result {
            Ok(top) => {
                let top_changed = top != self.top;
                if top_changed {
                    self.layout.top_line_rows = 1;
                    // T190 review round 2: this line's own geometry has not
                    // been measured by a render yet - `Viewer::
                    // top_line_rows_fresh`'s own doc comment has why that is
                    // distinct from "measured, and really is 1 row".
                    self.top_line_rows_fresh = true;
                    // T190 fix round 3 (code review MAJOR A): any row moves
                    // speculated against the line this is *leaving* are
                    // meaningless against whatever new line `top` now
                    // points at - `Viewer::pending_rows`'s own doc comment
                    // has why. This also fires right after `Viewer::
                    // replay_pending_line_moves`' own calls into this same
                    // function, which is exactly right: each replayed step
                    // is itself a genuinely new `top`. *Note (round 2's own
                    // fix):* `replay_pending_line_moves` writes any further
                    // leftover of the burst it is replaying straight back
                    // into `pending_rows` itself, immediately after this call
                    // returns - overwriting whatever reset this branch just
                    // did to that field, not some separate loop-counter
                    // mechanism. `pending_page_rows` leftovers are not carried
                    // forward the same way: `resolve_pending_page_rows`
                    // discards them by design (its own doc comment has why),
                    // so the reset here is the one that sticks for that
                    // field.
                    self.pending_rows = 0;
                    self.pending_page_rows = 0;
                    // T190 fix round 4 (code review MINOR 2): moved here,
                    // from an unconditional reset at the very top of
                    // `apply_text_movement`, so only a move that actually
                    // changes `top` clears a `page_up_anchor` set by an
                    // earlier same-frame `PageUp`/`Bottom` - `Viewer::
                    // page_up_anchor`'s own doc comment, and `apply_text_
                    // movement`'s own doc comment, have why a later
                    // same-frame move that leaves `top` unchanged (most
                    // concretely: a speculative-only `LineDown`/`LineUp` that
                    // only touches `pending_rows`/`pending_page_rows`) must not
                    // throw away that anchor's own correction opportunity -
                    // while a move that *does* change `top` still must: the
                    // anchor was computed against the *previous* `top`, so
                    // it is meaningless once `top` has actually moved again,
                    // the original leak this reset exists to prevent (T190
                    // fix round 3, code review MINOR D).
                    self.page_up_anchor = None;
                }
                if top_changed || force_reset_offset {
                    self.text_row_offset = 0;
                }
                self.top = top;
                self.error = None;
                self.action_error_pending = false;
            }
            Err(e) => {
                self.error = Some(self.read_error_message(&e));
                self.action_error_pending = true;
            }
        }
    }

    /// F36.9's error message, shared by every read failure this module
    /// records (`finish_move`'s `Err` branch and `toggle_mode`'s Hex-to-Text
    /// conversion) - also used as-is by `ui/viewer_view.rs`'s own
    /// render-origin errors in both modes, so the wording can never drift
    /// between the two call sites.
    pub(crate) fn read_error_message(&self, e: &io::Error) -> String {
        format!("Cannot read \"{}\": {e}", self.path.display())
    }

    /// Hex mode's own six movement actions (F36.5, T133's own "Model"):
    /// `top` is always a multiple of `hex::BYTES_PER_ROW`; `rows =
    /// hex::row_count(len)`; `max_top = hex::max_top(len, layout.
    /// page_lines)` (the same [`PageLayout::page_lines`] field Text mode
    /// uses, read here as a row count instead of a line count - F36.7's own
    /// "the same scroll bar and wheel handling as T132, with rows in place
    /// of lines"). `LineUp`/`LineDown` move by one row, `PageUp`/`PageDown`
    /// by `layout.page_lines` rows, `Top` to 0 and `Bottom` to `max_top`,
    /// every one of them clamped into `0..=max_top`.
    ///
    /// Unlike [`Viewer::apply_text_movement`], this can never fail: every
    /// input (`len`, `layout.page_lines`) is already known without reading
    /// anything, since a hex row's own position is pure arithmetic (`hex.rs`'s
    /// own module doc comment). `error` itself is left exactly as it was -
    /// clearing it here, on a move that never actually attempted the read
    /// that set it, would be reporting a success this never verified; only
    /// `toggle_mode`'s Hex-to-Text conversion and the renderer's own read of
    /// a row's bytes (`ui/viewer_view.rs::show_hex_content`) can do that.
    ///
    /// *Changed by T133 fix round 2 (code review MAJOR):* `action_error_
    /// pending` itself, unlike `error`, *is* cleared here - this move always
    /// succeeds (it is pure arithmetic), and `action_error_pending`'s own
    /// doc comment's rule is that a movement-origin error "stays until the
    /// next movement that actually succeeds". Before this fix, the only
    /// thing that ever set the flag in Hex mode was a failed Hex-to-Text
    /// `toggle_mode` (F2); since no Hex movement ever cleared it, one failed
    /// F2 left it `true` forever after, which made `show_hex_content` keep
    /// replacing the hex content with that stale error message on every
    /// later render even once every one of its own reads was succeeding
    /// again (`show_hex_content` only clears `viewer.error` itself when the
    /// flag is `false`). `error` is deliberately left untouched by this same
    /// change: this frame's own render, right after, either clears it on a
    /// successful read of the new `top` or replaces it with a fresh failure
    /// based on what it actually reads - never this function's own say.
    fn apply_hex_movement(&mut self, action: HexMovement) {
        let len = self.source.len();
        let page_rows = self.layout.page_lines as u64;
        let max_top = hex::max_top(len, page_rows);
        let raw = match action {
            HexMovement::LineUp => self.top.saturating_sub(hex::BYTES_PER_ROW),
            HexMovement::LineDown => self.top.saturating_add(hex::BYTES_PER_ROW),
            HexMovement::PageUp => self.top.saturating_sub(page_rows * hex::BYTES_PER_ROW),
            HexMovement::PageDown => self.top.saturating_add(page_rows * hex::BYTES_PER_ROW),
            HexMovement::Top => 0,
            HexMovement::Bottom => max_top,
        };
        self.top = raw.min(max_top);
        self.action_error_pending = false;
    }

    /// F36 Finding 41's Hex-mode sideways scroll (T142): moves `h_offset` by
    /// `columns` (positive right, negative left), clamped by
    /// [`hex::clamp_h_offset`] to the last-rendered row width
    /// (`layout.visible_columns`) and the file's own real row width
    /// (`hex::row_char_width_for` over `hex::effective_row_cells`, so a short
    /// file's single, partly-empty row never lets this scroll into its own
    /// blank filler - mirrors `compare::Compare::apply_hex_scroll_delta`'s
    /// own ux-review round 2 fix). `pub` so `ui/viewer_view.rs`'s own
    /// Shift+wheel handling (`scroll::shift_wheel_columns`) can apply a raw
    /// column count straight through, rather than being limited to
    /// `ViewerAction::ScrollLeft`/`ScrollRight`'s own fixed ±1. A no-op in
    /// Text mode is the caller's job (`apply`'s own `ScrollLeft`/
    /// `ScrollRight` arm) - this always scrolls, regardless of `self.mode`.
    pub fn apply_hex_scroll_delta(&mut self, columns: i64) {
        let len = self.source.len();
        let width = hex::offset_width(len);
        let cell_count = hex::effective_row_cells(len);
        let row_width = hex::row_char_width_for(width, cell_count);
        let visible = self.layout.visible_columns;
        let new_offset = if columns >= 0 {
            self.h_offset.saturating_add(columns as u64)
        } else {
            self.h_offset.saturating_sub(columns.unsigned_abs())
        };
        self.h_offset = hex::clamp_h_offset(new_offset, row_width, visible);
    }

    /// Jumps to the fraction `f` of the file (T132: dragging the scroll
    /// bar's thumb, F36.5). In Text mode, `Bottom`'s own target when
    /// `f >= 1.0`, otherwise the display line containing byte `floor(f *
    /// len)` (computed in `f64` so this stays exact for a multi-GB file,
    /// Q171), clamped into `0..len` first. In Hex mode (T133, F36.7's own
    /// "Model"): `min(floor(f * rows), max_top / hex::BYTES_PER_ROW) *
    /// hex::BYTES_PER_ROW` - pure arithmetic, same as every other Hex-mode
    /// movement, so this branch never touches `error` either
    /// (`apply_hex_movement`'s own doc comment has why). *Changed by T133
    /// fix round 2 (code review MAJOR):* it does clear `action_error_
    /// pending`, for the same reason, and by the same fix round, that
    /// function now does too.
    pub fn scroll_to_fraction(&mut self, f: f64) {
        match self.mode {
            ViewMode::Text => {
                let mut request_last_chunk = false;
                // T190 fix round 4 (code review MINOR 2): deferred to after
                // `self.finish_move` below, exactly like [`Viewer::apply_
                // text_movement`]'s own matching change - `finish_move`'s
                // own `top_changed` branch now resets `page_up_anchor`
                // itself (moved there from an unconditional reset at the
                // top of this function, which this comment used to be
                // attached to: that reset would otherwise immediately
                // clobber the fresh value this `f >= 1.0` branch is about
                // to set, since `finish_move` runs *after* it).
                let mut anchor_to_set: Option<u64> = None;
                let result = if f >= 1.0 {
                    match self.bottom_target() {
                        Ok((pos, tall)) => {
                            request_last_chunk = tall;
                            // T190 review round 2: mirrors `apply_text_
                            // movement`'s own `Bottom` arm - set
                            // unconditionally on success, not only when
                            // `tall` ends up true (`Viewer::page_up_anchor`'s
                            // own doc comment has why).
                            anchor_to_set = Some(self.source.len());
                            Ok(pos)
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    let len = self.source.len();
                    if len == 0 {
                        Ok(0)
                    } else {
                        let offset = (f.max(0.0) * len as f64).floor() as u64;
                        text::line_start_containing(&mut self.source, offset.min(len - 1))
                    }
                };
                // Never forces a reset (unlike `Top`/Home,
                // `apply_text_movement`'s own call) - dragging the scroll
                // bar's thumb back onto a line it's already resolved to
                // (most plausibly the very top or bottom, where repeated
                // small drags can keep landing on the same line) should
                // leave whatever chunk of a tall line is currently showing
                // alone, exactly like `PageDown`/`Bottom`'s own no-op case.
                let succeeded = result.is_ok();
                self.finish_move(result, false);
                if succeeded {
                    if let Some(anchor) = anchor_to_set {
                        self.page_up_anchor = Some(anchor);
                    }
                    // T190 (F36, Finding 66, gap 1/3): mirrors `apply_text_
                    // movement`'s own `Bottom` handling - dragging the
                    // thumb all the way to the end must reach the tall
                    // final line's own last chunk, not just its start.
                    if request_last_chunk {
                        self.text_row_offset = LAST_CHUNK_SENTINEL;
                    }
                }
            }
            ViewMode::Hex => {
                let len = self.source.len();
                let rows = hex::row_count(len);
                let page_rows = self.layout.page_lines as u64;
                let max_top_rows = hex::max_top(len, page_rows) / hex::BYTES_PER_ROW;
                let row = ((f.max(0.0) * rows as f64).floor() as u64).min(max_top_rows);
                self.top = row * hex::BYTES_PER_ROW;
                self.action_error_pending = false;
            }
        }
    }

    /// Records what the renderer just measured about the page it drew from
    /// `top` (T132's own task text: "set by the renderer through
    /// `note_layout(..)`"), read back by `apply`'s `PageUp`/`PageDown`/
    /// `Bottom` and the status bar's `%` (F36.11). `page_lines` is clamped
    /// to at least 1 here too, on top of the renderer's own "at least 1"
    /// (F36.6) - belt and suspenders, since `PageUp`'s loop above would
    /// otherwise silently do nothing for a 0 it was handed by mistake.
    pub fn note_layout(&mut self, page_lines: usize, page_end: u64, eof_visible: bool) {
        self.layout = PageLayout {
            page_lines: page_lines.max(1),
            page_end,
            eof_visible,
            // T142: left as whatever it already was - a Text-mode render
            // never measures this, and a Hex-mode render sets it separately
            // through `set_visible_columns`, mirroring
            // `compare::ModeState::note_layout`'s own reason.
            visible_columns: self.layout.visible_columns,
            // T172: left as whatever it already was, for the same reason -
            // set separately through `set_tall_line_geometry` by the
            // Text-mode renderer, which is the only one that ever measures
            // it.
            top_line_rows: self.layout.top_line_rows,
            // T190: left as whatever it already was, for the same reason as
            // `top_line_rows`/`row_capacity` just above - set separately
            // through `set_text_visible_top` by the Text-mode renderer.
            visible_top: self.layout.visible_top,
            row_capacity: self.layout.row_capacity,
        };
    }

    /// Hex only (T142, F36 Finding 41): records how many character columns
    /// of one row's own text fit at the last render -
    /// [`PageLayout::visible_columns`]'s own doc comment. Mirrors
    /// `compare::ModeState::set_visible_columns`.
    pub fn set_visible_columns(&mut self, visible_columns: usize) {
        self.layout.visible_columns = visible_columns;
    }

    /// Text only (T172, F36 Finding 60): records how many wrapped rows the
    /// display line at `top` has, and how many rows of text fit the content
    /// area, as just measured by the renderer -
    /// [`PageLayout::top_line_rows`]/[`PageLayout::row_capacity`]'s own doc
    /// comments. Mirrors [`Viewer::set_visible_columns`]'s own shape; both
    /// are clamped to at least 1 (a line always has at least one row, and a
    /// window always fits at least one row of it, however little of that
    /// row's own height may be clipped away).
    ///
    /// *Changed by T190 review round 2 (code + ux review):* also clears
    /// [`Viewer::top_line_rows_fresh`] - called on every render
    /// unconditionally (this function's own callers' doc comments), so this
    /// is the one place that can actually say the line now at `top` has
    /// been measured for real.
    ///
    /// *Changed by T190 fix round 3 (code review MAJOR A):* also resolves
    /// [`Viewer::pending_rows`] ([`Viewer::resolve_pending_rows`]) against
    /// the geometry just measured - the one place that can, since it is the
    /// one place a render's own real measurement of the line at `top`
    /// arrives.
    ///
    /// *Changed by T190 fix round 4 (MAJOR regression fix):* also resolves
    /// [`Viewer::pending_page_rows`] ([`Viewer::resolve_pending_page_rows`]),
    /// `pending_rows`'s own page-sized counterpart - that field's own doc
    /// comment has why it needs a distinct resolution rule rather than
    /// sharing `resolve_pending_rows`'s own.
    pub fn set_tall_line_geometry(&mut self, top_line_rows: usize, row_capacity: usize) {
        let total_rows = top_line_rows.max(1) as u64;
        let capacity = row_capacity.max(1) as u64;
        self.layout.top_line_rows = total_rows as usize;
        self.layout.row_capacity = capacity as usize;
        self.top_line_rows_fresh = false;
        self.resolve_pending_rows(total_rows, capacity);
        self.resolve_pending_page_rows(total_rows, capacity);
    }

    /// Text only (T190, F36 Finding 66, gap 4): records the byte offset of
    /// the first visible row, as just resolved by the renderer -
    /// [`PageLayout::visible_top`]'s own doc comment has the exact rule.
    /// Mirrors [`Viewer::set_tall_line_geometry`]'s own shape.
    pub fn set_text_visible_top(&mut self, visible_top: u64) {
        self.layout.visible_top = visible_top;
    }

    /// T190 fix round 3 (code review MAJOR A): resolves [`Viewer::
    /// pending_rows`] now that [`Viewer::set_tall_line_geometry`] (this
    /// function's only caller) has just recorded a real render's own
    /// measurement of the line at `top` - `total_rows`/`capacity` are that
    /// same call's own, already-clamped arguments. A no-op whenever
    /// `pending_rows` is 0, the overwhelming common case: nothing was ever
    /// speculated against the line at `top` this frame.
    ///
    /// - If the line genuinely is taller than the content area
    ///   (`total_rows` exceeds `capacity`): resolves `text_row_offset` away
    ///   from whatever sentinel it may still be holding ([`Viewer::
    ///   resolve_row_offset_sentinel`]), then applies every accumulated row
    ///   of `pending_rows` on top of that result, clamped into the line's
    ///   own valid row range - exactly the real `text_row_offset` steps
    ///   each of those speculated moves would have produced had this
    ///   line's real height been known at the time.
    /// - Otherwise, this line turns out not to need any special handling
    ///   after all: hands `pending_rows` to [`Viewer::
    ///   replay_pending_line_moves`], which - *changed by T192 fix round 2,
    ///   code + ux review MAJOR regression fix* - replays at most one of
    ///   those swallowed moves as an ordinary, line-level `LineDown`/
    ///   `LineUp` step, writing back whatever is left of `pending_rows` for
    ///   this function to be called again, against the fresh line that step
    ///   landed on, once a render has actually measured it (`ui/
    ///   viewer_view.rs::show_text_content`'s own early-resolve loop is what
    ///   drives those repeat calls within one frame) - that function's own
    ///   doc comment has why a burst can no longer simply be replayed in one
    ///   flat pass here.
    fn resolve_pending_rows(&mut self, total_rows: u64, capacity: u64) {
        if self.pending_rows == 0 {
            return;
        }
        let pending = self.pending_rows;
        self.pending_rows = 0;
        if total_rows > capacity {
            self.resolve_row_offset_sentinel();
            let base = self.text_row_offset.min(total_rows - 1) as i64;
            let resolved = (base + pending).clamp(0, (total_rows - 1) as i64);
            self.text_row_offset = resolved as u64;
        } else {
            self.replay_pending_line_moves(pending);
        }
    }

    /// [`Viewer::resolve_pending_rows`]'s own "not actually tall after all"
    /// branch (T190 fix round 3, code review MAJOR A): replays `pending`
    /// swallowed `LineDown` (positive) or `LineUp` (negative) moves as the
    /// plain, line-level steps [`Viewer::apply_text_movement`]'s own
    /// `LineDown`/`LineUp` arms would have made had this line's real height
    /// been known at the time - mirroring their own "move to the next/
    /// previous display line" rule. Each step goes through [`Viewer::
    /// finish_move`] itself, so `top`/`text_row_offset`/`top_line_rows_
    /// fresh` all stay exactly as consistent as a real move would leave
    /// them.
    ///
    /// *Changed by T192 fix round 2 (code + ux review MAJOR regression fix):*
    /// this used to replay the *entire* `pending` count in one flat loop,
    /// with none of `LineUp`'s own `is_likely_tall`/`LAST_ROW_SENTINEL`
    /// entry logic - correct back when only a byte-length-"likely tall" line
    /// could ever land here with `pending` more than 1 behind it (a case
    /// this function's replay already made ordinary by definition, so
    /// nothing further down the burst could be tall either). T192 broke that
    /// assumption: it buffers a same-frame burst against *any* freshly-
    /// entered, unmeasured line regardless of byte length, so `pending` can
    /// now be several swallowed steps deep into a burst that crosses more
    /// than one line before this is ever called - and the *next* line a
    /// flat replay stepped onto here could itself be genuinely tall, with no
    /// chance to enter it properly (no `LAST_ROW_SENTINEL` request for an
    /// upward step, landing it at row 0 instead of its own last row) before
    /// blindly consuming more of `pending` against it. Now takes exactly
    /// *one* step - landing `top` on the next/previous display line, same as
    /// before - then stops immediately: for an upward step, sets
    /// `text_row_offset` to [`LAST_ROW_SENTINEL`] right after `finish_move`
    /// resets it to 0, mirroring [`Viewer::apply_text_movement`]'s own
    /// `LineUp` arm exactly, so a genuinely tall line landed on here is
    /// entered the same way a real `LineUp` would enter it rather than
    /// defaulting to its first row. Any leftover beyond that one step is
    /// written back to [`Viewer::pending_rows`] (not discarded) rather than
    /// being replayed against the line this just left - `ui/
    /// viewer_view.rs::show_text_content`'s own early-resolve loop is what
    /// then measures *this* newly-entered line for real and calls [`Viewer::
    /// set_tall_line_geometry`] again, which resolves that leftover against
    /// it (as a real `text_row_offset` step if it turns out genuinely tall,
    /// or one more single-step replay through here if it does not) -
    /// repeating until the burst is exhausted or a step makes no further
    /// progress, exactly the way crossing several ordinary ``short'' lines
    /// before finally reaching a tall one needs to work.
    ///
    /// Still stops immediately, discarding whatever is left of `pending`
    /// rather than writing it back, the moment a step makes no further
    /// progress at all (BOF/EOF - `text::prev_line_start`'s/`line_at`'s own
    /// "0 always stays 0"/"already at EOF" rules) or a read fails (recorded
    /// through `error`/`action_error_pending`, the same way `finish_move`'s
    /// own `Err` branch does) - there is no line left to resolve the
    /// leftover against either way.
    fn replay_pending_line_moves(&mut self, pending: i64) {
        if pending > 0 {
            let moved = if self.layout.eof_visible {
                Ok(self.top)
            } else {
                text::line_at(&mut self.source, self.top).map(|line| {
                    if line.next >= self.source.len() {
                        self.top
                    } else {
                        line.next
                    }
                })
            };
            match moved {
                Ok(top) if top == self.top => {}
                Ok(top) => {
                    self.finish_move(Ok(top), false);
                    let leftover = pending - 1;
                    if leftover != 0 {
                        self.pending_rows = leftover;
                    }
                }
                Err(e) => {
                    self.error = Some(self.read_error_message(&e));
                    self.action_error_pending = true;
                }
            }
        } else if pending < 0 {
            match text::prev_line_start(&mut self.source, self.top) {
                Ok(top) if top == self.top => {}
                Ok(top) => {
                    self.finish_move(Ok(top), false);
                    // Mirrors `Viewer::apply_text_movement`'s own `LineUp`
                    // arm: request this newly-entered line's own last row,
                    // not the row 0 `finish_move` just reset it to, in case
                    // it also turns out genuinely tall once measured.
                    self.text_row_offset = LAST_ROW_SENTINEL;
                    let leftover = pending + 1;
                    if leftover != 0 {
                        self.pending_rows = leftover;
                    }
                }
                Err(e) => {
                    self.error = Some(self.read_error_message(&e));
                    self.action_error_pending = true;
                }
            }
        }
    }

    /// [`Viewer::pending_page_rows`]'s own resolution (T190 fix round 4, MAJOR
    /// regression fix) - [`Viewer::resolve_pending_rows`]'s page-sized
    /// counterpart, called alongside it by [`Viewer::set_tall_line_
    /// geometry`] (this function's only caller) with the same, already-
    /// clamped `total_rows`/`capacity`. A no-op whenever `pending_page_rows` is
    /// 0, the overwhelming common case.
    ///
    /// - If the line genuinely is taller than the content area
    ///   (`total_rows` exceeds `capacity`): resolved exactly like [`Viewer::
    ///   resolve_pending_rows`]'s own matching branch - every accumulated
    ///   page of `pending_page_rows` (each already `row_capacity`-sized at the
    ///   point it was recorded, [`Viewer::step_tall_line_down`]/[`Viewer::
    ///   step_tall_line_up`]'s own doc comments) applies on top of
    ///   `text_row_offset`, clamped into the line's own valid row range.
    ///   This half was never the bug the round 3 reviewer's own mutation
    ///   testing found - page-sized and line-sized speculation both resolve
    ///   through identical arithmetic here.
    /// - Otherwise - the MAJOR regression this round fixes - a page-sized
    ///   step must never be translated into that many individual,
    ///   line-level moves the way `pending_rows` is
    ///   (`Viewer::pending_page_rows`'s own doc comment has why:
    ///   `replay_pending_line_moves`
    ///   cannot tell a page-sized step apart from several line-sized ones
    ///   once merged into one count, which used to make two same-frame
    ///   `PageDown`s/`PageUp`s on a line merely "likely tall" by byte
    ///   length but not actually tall skip roughly a whole page's worth of
    ///   *display lines*, not rows). Instead, at most one real, ordinary
    ///   page-sized move is applied - using this render's own measurement,
    ///   exactly what a single real `PageDown`/`PageUp` would have done -
    ///   and any further leftover is simply discarded, never carried
    ///   forward and never reinterpreted as line-sized: a positive
    ///   `pending_page_rows` (speculated `PageDown`s) applies [`Viewer::real_
    ///   page_down_target`]; a negative one (speculated `PageUp`s) applies
    ///   [`Viewer::real_page_up_step`], also recording a fresh [`Viewer::
    ///   page_up_anchor`] (the pre-move `top`) so the renderer's own
    ///   correction loop gets exactly the same chance to run it already
    ///   gets for an ordinary `PageUp` - since this applies at most one
    ///   such move per render, that loop is never asked to run twice in the
    ///   same frame, sidestepping the second-`PageUp`-clobbers-the-first's-
    ///   anchor half of this round's own MAJOR regression entirely.
    fn resolve_pending_page_rows(&mut self, total_rows: u64, capacity: u64) {
        if self.pending_page_rows == 0 {
            return;
        }
        let pending = self.pending_page_rows;
        self.pending_page_rows = 0;
        if total_rows > capacity {
            self.resolve_row_offset_sentinel();
            let base = self.text_row_offset.min(total_rows - 1) as i64;
            let resolved = (base + pending).clamp(0, (total_rows - 1) as i64);
            self.text_row_offset = resolved as u64;
            return;
        }
        if pending > 0 {
            let target = self.real_page_down_target();
            self.finish_move(Ok(target), false);
        } else {
            let anchor = self.top;
            match self.real_page_up_step() {
                Ok((pos, tall)) => {
                    self.finish_move(Ok(pos), false);
                    // T190 fix round 4: applied after `finish_move`, which
                    // (in its own `top_changed` branch) just reset this to
                    // `None` first - `Viewer::page_up_anchor`'s own doc
                    // comment, and `apply_text_movement`'s own matching
                    // pattern, have why this must come after, not before.
                    self.page_up_anchor = Some(anchor);
                    if tall {
                        self.text_row_offset = LAST_CHUNK_SENTINEL;
                    }
                }
                Err(e) => {
                    self.error = Some(self.read_error_message(&e));
                    self.action_error_pending = true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn viewer_over(bytes: &[u8]) -> Viewer {
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes.to_vec())), len);
        Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source)
    }

    #[test]
    fn from_source_starts_in_text_mode_with_focus_pending() {
        let viewer = viewer_over(b"hello");
        assert_eq!(viewer.mode, ViewMode::Text);
        assert!(viewer.focus_pending);
        assert_eq!(viewer.id, 1);
        assert_eq!(viewer.path, PathBuf::from(r"D:\x\a.txt"));
    }

    #[test]
    fn toggle_mode_flips_between_text_and_hex() {
        let mut viewer = viewer_over(b"hello");
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Text);
    }

    /// `Close` is handled by the caller (`AppState::close_viewer`), not by
    /// `apply` - still a no-op here.
    #[test]
    fn close_and_hex_mode_movement_actions_are_no_ops_for_now() {
        let mut viewer = viewer_over(b"hello");
        viewer.apply(ViewerAction::Close);
        assert_eq!(viewer.mode, ViewMode::Text);
        assert_eq!(viewer.top, 0);

        // "hello" is 5 bytes - one Hex row, already fully visible with the
        // default `PageLayout` (`page_lines: 1`), so `max_top` is 0 and
        // every one of these genuinely has nowhere to move `top` to - not
        // because Hex-mode movement is still a no-op (T133 gives it real
        // rules), but because this particular file is too short for any of
        // them to have anywhere else to go.
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);
        for action in [
            ViewerAction::LineUp,
            ViewerAction::LineDown,
            ViewerAction::PageUp,
            ViewerAction::PageDown,
            ViewerAction::Top,
            ViewerAction::Bottom,
        ] {
            viewer.apply(action);
            assert_eq!(
                viewer.top, 0,
                "{action:?} has nowhere to move `top` to in a one-row file"
            );
        }
    }

    /// T133/F36.5: Hex mode's own movement actions, on a file long enough
    /// to actually move around in - two rows (32 bytes), with
    /// `page_lines: 1` (one row fits), so `max_top` is 16.
    #[test]
    fn hex_mode_movement_actions_move_top_by_whole_rows() {
        let bytes = (0u8..32).collect::<Vec<u8>>();
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);
        viewer.note_layout(1, 0, false);

        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, 16);
        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, 16, "clamped to max_top, which is 16 here");

        viewer.apply(ViewerAction::LineUp);
        assert_eq!(viewer.top, 0);
        viewer.apply(ViewerAction::LineUp);
        assert_eq!(viewer.top, 0, "clamped to 0, never underflows");

        viewer.apply(ViewerAction::Bottom);
        assert_eq!(viewer.top, 16);
        viewer.apply(ViewerAction::Top);
        assert_eq!(viewer.top, 0);

        viewer.apply(ViewerAction::PageDown);
        assert_eq!(viewer.top, 16, "page_lines == 1, so PageDown moves one row");
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(viewer.top, 0);
    }

    /// T133 fix round 2 (code review MAJOR): replaces a test that used to
    /// lock in the opposite, buggy behaviour - that a Hex-mode movement
    /// never touches a pending error at all. That left `action_error_
    /// pending` stuck `true` forever after one failed Hex-to-Text
    /// `toggle_mode` (F2), the only thing that ever set it in Hex mode,
    /// since nothing ever cleared it again - contradicting `action_error_
    /// pending`'s own doc comment's rule that a movement-origin error
    /// "stays until the next movement that actually succeeds", and making
    /// `ui/viewer_view.rs::show_hex_content` (which only clears `viewer.
    /// error` itself when the flag is `false`) keep replacing perfectly
    /// readable hex content with that one stale error message forever.
    /// A Hex-mode movement is pure arithmetic and so always succeeds - by
    /// that very same rule it must clear the flag, exactly like any other
    /// movement that actually succeeds does. `error` itself is left
    /// untouched here (this function's own doc comment has why): that is
    /// this same frame's later render's own job, not this one's.
    #[test]
    fn hex_mode_movement_after_a_pending_error_clears_the_pending_flag() {
        let bytes = (0u8..32).collect::<Vec<u8>>();
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.note_layout(1, 0, false);
        viewer.error = Some("Cannot read \"x\": stale".to_string());
        viewer.action_error_pending = true;

        viewer.apply(ViewerAction::LineDown);

        assert_eq!(viewer.top, 16, "the move itself must still happen");
        assert!(
            !viewer.action_error_pending,
            "a Hex movement always succeeds, so it must clear the pending flag"
        );
        assert_eq!(
            viewer.error.as_deref(),
            Some("Cannot read \"x\": stale"),
            "`error` itself is this frame's later render's own job to clear, not this move's"
        );
    }

    #[test]
    fn open_on_missing_path_errors() {
        let missing = std::env::temp_dir().join("commander-viewer-mod-test-missing.bin");
        assert!(Viewer::open(1, missing).is_err());
    }

    #[test]
    fn open_on_a_real_file_opens_in_text_mode() {
        let mut file = tempfile::NamedTempFile::new().expect("tempfile");
        std::io::Write::write_all(&mut file, b"hello from disk").expect("write");
        let viewer = Viewer::open(1, file.path().to_path_buf()).expect("open");
        assert_eq!(viewer.mode, ViewMode::Text);
        assert!(viewer.focus_pending);
    }

    /// A 100-line file, each line `line NN\n` (8 bytes): a fixture for the
    /// `note_layout`-driven movement tests below, matching T132's own
    /// worked example.
    fn hundred_lines() -> Viewer {
        let mut text = String::new();
        for n in 0..100u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text.into_bytes();
        assert_eq!(bytes.len(), 800, "every line must be exactly 8 bytes");
        let source = FileSource::new(Box::new(Cursor::new(bytes)), 800);
        Viewer::from_source(1, PathBuf::from(r"D:\x\lines.txt"), source)
    }

    /// T132's own worked example: with `note_layout(10, 80, false)`,
    /// `PageDown` gives `top` 80.
    #[test]
    fn page_down_moves_to_the_noted_page_end() {
        let mut viewer = hundred_lines();
        viewer.note_layout(10, 80, false);
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(viewer.top, 80);
        assert!(viewer.error.is_none());
    }

    /// Review round 2 (code, MINOR 2): isolates `apply_text_movement`'s own
    /// early-return arm (review round 1, MAJOR 1) on its own - the
    /// `ui/viewer_view.rs` test
    /// `a_second_page_down_in_the_same_frame_near_the_tall_lines_end_does_
    /// not_jump_backward` only pins that arm together with `finish_move`'s
    /// own `top_changed` rule (review round 2's NEW MAJOR), since there
    /// `layout.page_end` only ever goes stale-*equal* to `top`, which
    /// `top_changed` alone already makes a no-op. Here `layout.page_end`
    /// is stale and *behind* `top` instead - as if an earlier same-frame
    /// `Bottom`/`LineDown` had already moved `top` past a `page_end` noted
    /// before that move - so falling through to the line-level rule would
    /// make `top` actually change (backward), which `top_changed` cannot
    /// tell apart from a real move. Only the early-return arm itself
    /// catches this.
    #[test]
    fn page_down_with_a_stale_page_end_behind_top_does_not_move_top_backward() {
        let mut viewer = hundred_lines();
        viewer.top = 80;
        viewer.note_layout(10, 0, false); // Stale: page_end left behind top.
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(
            viewer.top, 80,
            "a stale page_end behind top must not move top backward"
        );
    }

    /// Tester (T172), independent of the test just above: a different
    /// `top` (400, not 80) and a different stale `page_end` (160, not 0 -
    /// still behind `top`, but not the degenerate "left at the file's very
    /// start" case either) and a different `page_lines` (5, not 10), to
    /// confirm `apply_text_movement`'s own early-return arm (review round 1,
    /// code MAJOR 1) is a general rule and not one only checked against the
    /// reviewer's own exact numbers.
    #[test]
    fn page_down_with_a_different_stale_page_end_behind_a_different_top_does_not_move_top_backward()
    {
        let mut viewer = hundred_lines();
        viewer.top = 400;
        viewer.note_layout(5, 160, false); // Stale: page_end left behind top.
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(
            viewer.top, 400,
            "a stale page_end behind top must not move top backward"
        );
    }

    /// Once `eof_visible` is noted, `LineDown`/`PageDown` do nothing
    /// (F36.5: "Scrolling down stops once the end of the file is fully
    /// visible").
    #[test]
    fn line_down_and_page_down_do_nothing_once_eof_is_visible() {
        let mut viewer = hundred_lines();
        viewer.top = 720;
        viewer.note_layout(10, 800, true);
        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, 720);
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(viewer.top, 720);
    }

    /// T132 fix round 2 (code review MAJOR): a burst of `LineDown`s applied
    /// within one frame - exactly what one `Line`-unit mouse wheel notch is,
    /// 3 of them - must not walk `top` past the line that already reaches
    /// EOF, even when `layout.eof_visible` is still stale (`false`, as noted
    /// by a *previous*, different `top`'s render) going into the burst.
    /// Without the `line_at(top).next >= len` guard, the first `LineDown`
    /// would have moved to `top == len` (a fully blank page) and the
    /// remaining two would then have been no-ops only by accident (nothing
    /// left to read), not because anything noticed EOF.
    #[test]
    fn line_down_burst_stops_at_the_last_line_even_with_stale_eof_visible() {
        let mut viewer = hundred_lines();
        viewer.top = 792; // the start of "line 99\n", the file's last line.
        viewer.note_layout(1, 792, false); // Stale: not yet noted as EOF.
        for _ in 0..3 {
            viewer.apply(ViewerAction::LineDown);
        }
        assert_eq!(viewer.top, 792, "must not overshoot past the last line");
        assert!(viewer.error.is_none());
    }

    /// T132's own worked example: with `note_layout(10, 80, false)`,
    /// `Bottom` gives `top` 720 (line 90) - the last line's own start (792,
    /// line 99), stepped back `page_lines - 1 == 9` more lines.
    #[test]
    fn bottom_lands_a_whole_page_before_the_last_line() {
        let mut viewer = hundred_lines();
        viewer.note_layout(10, 80, false);
        viewer.apply(ViewerAction::Bottom);
        assert_eq!(viewer.top, 720);
    }

    /// F36.5/T132 (tester-added - a real coverage gap: `PageDown`'s own
    /// worked example is tested just above, but nothing exercised `PageUp`
    /// moving by `layout.page_lines` lines at once rather than just one):
    /// from `top` 160 (line 20) with `page_lines == 10`, `PageUp` steps back
    /// 10 lines to `top` 80 (line 10) - matching `bottom_target`'s own
    /// `page_lines`-many `prev_line_start` steps, just applied forward from
    /// an arbitrary `top` instead of from the file's last line.
    #[test]
    fn page_up_moves_back_by_the_noted_page_lines_count() {
        let mut viewer = hundred_lines();
        viewer.top = 160;
        viewer.note_layout(10, 240, false);
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(
            viewer.top, 80,
            "must step back 10 lines (80 bytes), not just 1"
        );
    }

    /// F36.5/T132 (tester-added, same gap as just above): `PageUp` stops at
    /// 0 - never underflows - when `top` is less than `page_lines` lines
    /// from the start (here 3 lines in, with `page_lines == 10`).
    #[test]
    fn page_up_near_the_start_stops_at_zero_not_past_it() {
        let mut viewer = hundred_lines();
        viewer.top = 24; // line 3.
        viewer.note_layout(10, 104, false);
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(viewer.top, 0);
        assert!(viewer.error.is_none());
    }

    /// `Bottom` on an empty file gives 0 (`bottom_target`'s own doc
    /// comment).
    #[test]
    fn bottom_on_an_empty_file_gives_zero() {
        let source = FileSource::new(Box::new(Cursor::new(Vec::new())), 0);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\empty.txt"), source);
        viewer.apply(ViewerAction::Bottom);
        assert_eq!(viewer.top, 0);
    }

    /// `LineUp`/`LineDown`/`Top` move exactly one line, or to the start.
    #[test]
    fn line_up_line_down_and_top_move_by_one_line_or_to_the_start() {
        let mut viewer = hundred_lines();
        viewer.note_layout(10, 8, false);
        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, 8, "line 1 starts at byte 8");

        viewer.top = 16;
        viewer.apply(ViewerAction::LineUp);
        assert_eq!(viewer.top, 8);

        viewer.apply(ViewerAction::Top);
        assert_eq!(viewer.top, 0);
    }

    /// T132's own worked example: `scroll_to_fraction(0.5)` gives 400.
    #[test]
    fn scroll_to_fraction_a_half_gives_four_hundred() {
        let mut viewer = hundred_lines();
        viewer.scroll_to_fraction(0.5);
        assert_eq!(viewer.top, 400);
        assert!(viewer.error.is_none());
    }

    /// `scroll_to_fraction(1.0)` (and anything past it) behaves exactly like
    /// `Bottom`.
    #[test]
    fn scroll_to_fraction_at_or_past_one_behaves_like_bottom() {
        let mut viewer = hundred_lines();
        viewer.note_layout(10, 80, false);
        viewer.scroll_to_fraction(1.0);
        assert_eq!(viewer.top, 720);

        let mut viewer2 = hundred_lines();
        viewer2.note_layout(10, 80, false);
        viewer2.scroll_to_fraction(1.5);
        assert_eq!(viewer2.top, 720);
    }

    /// A reader that always fails, so `apply`/`scroll_to_fraction`'s error
    /// path (F36.9's message, `top` left unchanged) can be exercised without
    /// a real unreadable file.
    struct FailingReader;

    impl std::io::Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other("synthetic failure"))
        }
    }

    impl std::io::Seek for FailingReader {
        fn seek(&mut self, _pos: std::io::SeekFrom) -> io::Result<u64> {
            Err(io::Error::other("synthetic failure"))
        }
    }

    /// F36.9/T132's own task text: "An `io::Error` from any of these sets
    /// `error` ... and leaves `top` unchanged. A later successful read
    /// clears it."
    #[test]
    fn a_failing_read_sets_error_and_leaves_top_unchanged_until_it_succeeds() {
        let source = FileSource::new(Box::new(FailingReader), 100);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\broken.txt"), source);

        viewer.apply(ViewerAction::LineDown);
        assert_eq!(viewer.top, 0, "a failed read must leave `top` unchanged");
        let message = viewer.error.as_deref().expect("error must be set");
        assert!(
            message.starts_with(r#"Cannot read "D:\x\broken.txt": "#),
            "got {message:?}"
        );

        // `Top` needs no read at all, so it still succeeds and clears the
        // error even though the underlying reader is still broken.
        viewer.apply(ViewerAction::Top);
        assert_eq!(viewer.top, 0);
        assert!(viewer.error.is_none());
    }

    /// T133/F36.5: `scroll_to_fraction` in Hex mode, per its own formula
    /// (`min(floor(f * rows), max_top / 16) * 16`) - a 100-byte file (7
    /// rows), `page_lines: 2` (`max_top == 80`, 5 rows * 16).
    #[test]
    fn hex_scroll_to_fraction_follows_its_own_formula() {
        let bytes = vec![0u8; 100];
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.note_layout(2, 0, false);

        viewer.scroll_to_fraction(0.0);
        assert_eq!(viewer.top, 0);

        // floor(0.5 * 7) == 3 rows -> byte 48.
        viewer.scroll_to_fraction(0.5);
        assert_eq!(viewer.top, 48);

        // f >= 1.0 clamps to max_top (80), same as `Bottom`.
        viewer.scroll_to_fraction(1.0);
        assert_eq!(viewer.top, 80);
        viewer.scroll_to_fraction(2.0);
        assert_eq!(viewer.top, 80);
    }

    /// T133/F36.9: `toggle_mode`'s Hex-to-Text conversion is a real read
    /// (`text::line_start_containing`) and so follows this module's usual
    /// read-failure convention: a failing read leaves `mode`/`top`
    /// unchanged and sets a pending error, exactly like a failed movement.
    #[test]
    fn toggle_mode_hex_to_text_on_a_failing_read_leaves_mode_and_top_unchanged() {
        let source = FileSource::new(Box::new(FailingReader), 100);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\broken.txt"), source);
        viewer.apply(ViewerAction::ToggleMode); // Text to Hex: pure arithmetic, cannot fail.
        assert_eq!(viewer.mode, ViewMode::Hex);
        assert!(viewer.error.is_none());

        viewer.apply(ViewerAction::ToggleMode); // Hex to Text: a real, failing read.

        assert_eq!(
            viewer.mode,
            ViewMode::Hex,
            "a failed conversion must not switch modes"
        );
        assert_eq!(viewer.top, 0);
        let message = viewer.error.as_deref().expect("error must be set");
        assert!(
            message.starts_with(r#"Cannot read "D:\x\broken.txt": "#),
            "got {message:?}"
        );
        assert!(viewer.action_error_pending);
    }

    /// T133/F36.8: Text to Hex always succeeds (pure arithmetic) and clears
    /// any earlier error - even one left over from Hex mode's own failed
    /// `toggle_mode` attempt, since rounding `top` down to a row start
    /// never itself needs to read anything.
    #[test]
    fn toggle_mode_text_to_hex_clears_an_earlier_error() {
        let source = FileSource::new(Box::new(FailingReader), 100);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\broken.txt"), source);
        viewer.error = Some("Cannot read \"x\": stale".to_string());
        viewer.action_error_pending = true;

        viewer.apply(ViewerAction::ToggleMode);

        assert_eq!(viewer.mode, ViewMode::Hex);
        assert!(viewer.error.is_none());
        assert!(!viewer.action_error_pending);
    }

    /// T142 (F36 Finding 41): `ScrollLeft`/`ScrollRight` move `h_offset` by
    /// one character column in Hex mode - a 100-byte file (7 rows,
    /// `offset_width` 8, full row width 76 columns), with
    /// `layout.visible_columns` set directly (as a render would have left
    /// it) rather than through a real render.
    #[test]
    fn scroll_left_and_right_move_h_offset_by_one_column_in_hex_mode() {
        let bytes = vec![0u8; 100];
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.layout.visible_columns = 40;

        viewer.apply(ViewerAction::ScrollLeft);
        assert_eq!(viewer.h_offset, 0, "Left at offset 0 does nothing");

        viewer.apply(ViewerAction::ScrollRight);
        assert_eq!(viewer.h_offset, 1);
        viewer.apply(ViewerAction::ScrollRight);
        assert_eq!(viewer.h_offset, 2);

        viewer.apply(ViewerAction::ScrollLeft);
        assert_eq!(viewer.h_offset, 1);
    }

    /// T142: `ScrollRight` clamps `h_offset` to `row_width -
    /// visible_columns` (76 - 70 == 6 here), never scrolling into the row's
    /// own blank filler past its real end.
    #[test]
    fn scroll_right_clamps_at_the_rows_own_width() {
        let bytes = vec![0u8; 100];
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.layout.visible_columns = 70;

        for _ in 0..20 {
            viewer.apply(ViewerAction::ScrollRight);
        }
        assert_eq!(viewer.h_offset, 6);
    }

    /// T142: `ScrollLeft`/`ScrollRight` do nothing in Text mode ("Home/End
    /// keep their current meaning" - and, by the same rule, so does every
    /// other key Text mode never gave sideways meaning to, since lines wrap
    /// there instead).
    #[test]
    fn scroll_left_and_right_do_nothing_in_text_mode() {
        let bytes = vec![0u8; 100];
        let mut viewer = viewer_over(&bytes);
        assert_eq!(viewer.mode, ViewMode::Text);

        viewer.apply(ViewerAction::ScrollRight);
        assert_eq!(viewer.h_offset, 0);
        viewer.apply(ViewerAction::ScrollLeft);
        assert_eq!(viewer.h_offset, 0);
    }

    /// T142's code review follow-up (MINOR): `h_offset`'s own doc comment
    /// used to claim it is "always 0 in Text mode" - but `toggle_mode` never
    /// actually resets it, so a Hex -> Text -> Hex round trip preserves
    /// whatever sideways position it was left at, rather than snapping back
    /// to 0.
    #[test]
    fn h_offset_survives_a_hex_to_text_to_hex_round_trip() {
        let bytes = vec![0u8; 100];
        let mut viewer = viewer_over(&bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.layout.visible_columns = 40;
        viewer.apply(ViewerAction::ScrollRight);
        viewer.apply(ViewerAction::ScrollRight);
        assert_eq!(viewer.h_offset, 2);

        viewer.apply(ViewerAction::ToggleMode); // Hex -> Text.
        assert_eq!(viewer.mode, ViewMode::Text);
        assert_eq!(viewer.h_offset, 2, "unused in Text mode, but not reset");

        viewer.apply(ViewerAction::ToggleMode); // Text -> Hex.
        assert_eq!(viewer.mode, ViewMode::Hex);
        assert_eq!(viewer.h_offset, 2, "still the same value it left off at");
    }

    /// Review round 1 (code, MINOR 4): pure arithmetic coverage for
    /// `step_tall_line_down`/`step_tall_line_up` directly, independent of
    /// any real render - `Viewer::set_tall_line_geometry` stands in for
    /// what a render would have measured.
    #[test]
    fn step_tall_line_down_and_up_on_an_exact_multiple_of_row_capacity() {
        let mut viewer = viewer_over(b"x");
        viewer.set_tall_line_geometry(30, 10); // Exactly 3 capacities, no remainder.

        assert!(viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 10);
        assert!(viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 20);
        // Remaining (30 - 20 = 10) exactly equals capacity - already this
        // line's own last chunk, nothing left to step to.
        assert!(!viewer.step_tall_line_down());
        assert_eq!(
            viewer.text_row_offset, 20,
            "no overshoot past the last chunk"
        );

        assert!(viewer.step_tall_line_up());
        assert_eq!(viewer.text_row_offset, 10);
        assert!(viewer.step_tall_line_up());
        assert_eq!(viewer.text_row_offset, 0);
        assert!(!viewer.step_tall_line_up(), "already at the first chunk");
        assert_eq!(viewer.text_row_offset, 0);
    }

    /// Review round 1 (code, MINOR 4): one row past an exact capacity - the
    /// smallest possible second chunk.
    #[test]
    fn step_tall_line_down_and_up_with_one_row_more_than_a_single_capacity() {
        let mut viewer = viewer_over(b"x");
        viewer.set_tall_line_geometry(11, 10); // capacity + 1 row.

        assert!(viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 10);
        // Remaining (11 - 10 = 1) fits well within capacity - last chunk.
        assert!(!viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 10);

        assert!(viewer.step_tall_line_up());
        assert_eq!(viewer.text_row_offset, 0);
        assert!(!viewer.step_tall_line_up());
        assert_eq!(viewer.text_row_offset, 0);
    }

    /// T190 fix round 3 (ux review MINOR C): a `step` smaller than
    /// `capacity` (`LineDown`/a wheel notch, via `step_tall_line_down_by`
    /// directly - `step_tall_line_down` itself always uses `step ==
    /// capacity`, so it can never exercise this) must keep revealing a tall
    /// line's own remaining rows one `step` at a time all the way to its
    /// very last row, not stop the instant the *rest* of the line already
    /// fits within one page the way `PageDown`'s own full-page step
    /// correctly does. Measured (round 3's own finding): a 70-row line at
    /// capacity 37 - `ArrowDown` used to jump straight from offset 33 to
    /// the next line entirely, skipping ~36 rows' worth of single-row
    /// stepping.
    #[test]
    fn step_tall_line_down_by_a_small_step_keeps_revealing_rows_past_where_pagedown_would_stop() {
        let mut viewer = viewer_over(b"x");
        viewer.set_tall_line_geometry(70, 37);

        // Matches `step_tall_line_down`'s own first jump (`step ==
        // capacity`): a full page, landing right where its own "remaining
        // <= capacity" rule already correctly stops a *full-page* step.
        assert!(viewer.step_tall_line_down_by(37, StepGranularity::Page));
        assert_eq!(viewer.text_row_offset, 37);
        assert!(
            !viewer.step_tall_line_down_by(37, StepGranularity::Page),
            "a full-page step must still stop here - PageDown's own \
             existing, correct behaviour must be unchanged by this fix"
        );
        viewer.text_row_offset = 33; // Back to a single-row-stepped offset.

        // From offset 33 (remaining = 70 - 33 = 37, i.e. exactly capacity -
        // the exact boundary the bug measured), a single-row step must
        // keep going one row at a time, all the way to the line's own very
        // last row (69), not jump straight past the rest of it.
        for expected in 34..70u64 {
            assert!(
                viewer.step_tall_line_down_by(1, StepGranularity::Line),
                "must still have rows left to reveal one at a time up to \
                 {expected}"
            );
            assert_eq!(viewer.text_row_offset, expected);
        }
        // The very last row (69, total_rows - 1): nothing left to step to.
        assert!(
            !viewer.step_tall_line_down_by(1, StepGranularity::Line),
            "once genuinely at the line's own last row, a further \
             single-row step must finally fall through to the ordinary \
             line-level LineDown"
        );
        assert_eq!(viewer.text_row_offset, 69);
    }

    /// T190 fix round 3 (code review MINOR E): direct, mutation-resistant
    /// coverage for `Viewer::resolve_row_offset_sentinel` itself - every
    /// existing test before this round reached it only indirectly, through
    /// `step_tall_line_down_by`/`step_tall_line_up_by`'s own further
    /// arithmetic, which a mutation that made `resolve_row_offset_sentinel`
    /// a no-op could still happen to pass by coincidence (both still
    /// report "handled"). Pins the exact resolved value on both sentinels,
    /// each read through the one call that uses it (`LAST_ROW_SENTINEL`
    /// through `step_tall_line_up_by`'s own plain `saturating_sub`;
    /// `LAST_CHUNK_SENTINEL` through `step_tall_line_down_by`, which - once
    /// resolved to `111`, a chunk-aligned position still short of this
    /// line's own last row `138` - keeps going per this round's own MINOR
    /// C fix just above, landing one `step` further at `112`; pinning
    /// *that* combined value, rather than a bare `111`, is itself this
    /// round's own answer to "pin whatever the correct resolved behaviour
    /// is at that exact boundary").
    #[test]
    fn resolve_row_offset_sentinel_resolves_both_sentinels_to_the_right_real_offset() {
        let mut up = viewer_over(b"x");
        up.top_line_rows_fresh = false;
        up.set_tall_line_geometry(139, 37);
        up.text_row_offset = LAST_ROW_SENTINEL;

        assert!(up.step_tall_line_up_by(1, StepGranularity::Line));
        assert_eq!(
            up.text_row_offset, 137,
            "LAST_ROW_SENTINEL must resolve to this line's own last row \
             (138), then step back 1 more"
        );

        let mut down = viewer_over(b"x");
        down.top_line_rows_fresh = false;
        down.set_tall_line_geometry(139, 37);
        down.text_row_offset = LAST_CHUNK_SENTINEL;

        assert!(down.step_tall_line_down_by(1, StepGranularity::Line));
        assert_eq!(
            down.text_row_offset, 112,
            "LAST_CHUNK_SENTINEL must resolve to this line's own last \
             chunk's start (((139 - 1) / 37) * 37 == 111), then - this \
             round's own MINOR C fix - step 1 further since 111 is not yet \
             this line's own last row (138)"
        );
    }

    /// Review round 1 (code, MINOR 4): the default, never-yet-rendered (or
    /// "fits in one page") geometry must never page within the line at all.
    #[test]
    fn step_tall_line_down_and_up_are_no_ops_at_the_default_one_by_one_geometry() {
        let mut viewer = viewer_over(b"x");
        assert_eq!(viewer.layout.top_line_rows, 1);
        assert_eq!(viewer.layout.row_capacity, 1);

        assert!(!viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 0);
        assert!(!viewer.step_tall_line_up());
        assert_eq!(viewer.text_row_offset, 0);
    }

    /// Review round 1 (code, MINOR 4): `row_capacity` changing between two
    /// steps (a window resize between renders) must change how far the
    /// *next* step moves - neither function may cache an earlier capacity.
    #[test]
    fn step_tall_line_down_uses_the_current_row_capacity_not_one_cached_from_an_earlier_step() {
        let mut viewer = viewer_over(b"x");
        viewer.set_tall_line_geometry(30, 10);
        assert!(viewer.step_tall_line_down());
        assert_eq!(viewer.text_row_offset, 10);

        // Neither `Viewer::finish_move` nor `Viewer::toggle_mode` ran here,
        // so `text_row_offset` itself is untouched by this - only
        // `row_capacity` changes, exactly as a render measuring a resized
        // window would feed back through `set_tall_line_geometry` on its
        // own, without any movement action in between.
        viewer.set_tall_line_geometry(30, 5);
        assert!(viewer.step_tall_line_down());
        assert_eq!(
            viewer.text_row_offset, 15,
            "must step by the *current* row_capacity (5), not the 10 it \
             was first set to"
        );
    }

    /// UX review round 1 (NEW MAJOR, found alongside T172's own code
    /// review): on a tall line at EOF already showing its own last chunk, a
    /// further `PageDown`, `Bottom` (End), or a `Line`-unit wheel notch's
    /// own `LineDown`s (3 of them, same as every other wheel-notch test in
    /// this codebase) must all stay a true no-op - previously, `finish_
    /// move(Ok(top))`'s *unconditional* `text_row_offset = 0` reset made
    /// each of them jump backward from the line's last chunk to its first,
    /// flip-flopping on every further press since nothing else ever moved
    /// it back up again. `Top`/Home, in contrast, must still force the
    /// reset even though `top` itself does not need to move to get there.
    #[test]
    fn page_down_end_and_repeated_line_down_at_eof_do_not_reset_a_tall_lines_mid_chunk_offset() {
        let bytes = b"tail\n".to_vec();
        let mut viewer = viewer_over(&bytes);
        viewer.set_tall_line_geometry(28, 10); // several chunks tall.
        viewer.text_row_offset = 20; // already past the first two chunks.
        viewer.note_layout(1, bytes.len() as u64, true); // EOF fully visible.

        for action in [ViewerAction::PageDown, ViewerAction::Bottom] {
            viewer.apply(action);
            assert_eq!(viewer.top, 0, "{action:?} must not move top at EOF");
            assert_eq!(
                viewer.text_row_offset, 20,
                "{action:?} must not reset text_row_offset back to 0 - the \
                 exact flip-flop this test guards against"
            );
        }

        for _ in 0..3 {
            viewer.apply(ViewerAction::LineDown);
        }
        assert_eq!(viewer.top, 0);
        assert_eq!(
            viewer.text_row_offset, 20,
            "a wheel notch's own LineDowns are just as much a no-op at EOF"
        );

        viewer.apply(ViewerAction::Top);
        assert_eq!(viewer.top, 0);
        assert_eq!(
            viewer.text_row_offset, 0,
            "Top/Home must still force the reset even though top was \
             already 0"
        );
    }

    /// T190 review round 2 (code review finding 5, mutation-test gap): a
    /// `LineUp` at offset 0, entering a tall line from below, must request
    /// its own last *row* ([`LAST_ROW_SENTINEL`]) - mutating `apply_text_
    /// movement`'s `LineUp` arm's `request_last_chunk = tall` to `tall &&
    /// false` made no existing test fail before this one was added.
    #[test]
    fn line_up_entering_a_tall_line_from_below_requests_the_last_row() {
        let mut bytes = b"short\n".to_vec();
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n'); // a real LF - see text.rs's own prev_line_start
                           // gap, documented on the sibling renderer test
                           // in ui/viewer_view.rs, for why not a hard split.
        bytes.extend_from_slice(b"after\n");
        let after_start = tall_start + 1_021;
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        viewer.top = after_start;
        viewer.note_layout(1, len, false);

        viewer.apply(ViewerAction::LineUp);

        assert_eq!(
            viewer.top, tall_start,
            "must land on the tall line's own start"
        );
        assert_eq!(
            viewer.text_row_offset, LAST_ROW_SENTINEL,
            "LineUp entering a tall line from below must request its own \
             last row, not just its first"
        );
    }

    /// T190 fix round 3 (code review MINOR D) established that `page_up_
    /// anchor` must survive a *later* same-frame movement that `apply_
    /// text_movement` handles entirely through one of its own early-return
    /// arms (here: `LineDown`'s speculative `step_tall_line_down_by`,
    /// landing on a still-unresolved sentinel `PageUp` itself just set one
    /// `apply` call earlier, with no render in between) - but round 3's own
    /// fix (an unconditional reset at the very top of `apply_text_
    /// movement`, run before *every* call including this one) went too far
    /// the other way: it cleared the anchor on *any* later same-frame move,
    /// including this one, even though `top` never actually changed.
    ///
    /// *Changed by T190 fix round 4 (code review MINOR 2):* pins the
    /// corrected contract instead - a later same-frame move that leaves
    /// `top` unchanged (this `LineDown`, handled entirely through `step_
    /// tall_line_down_by`'s own still-unresolved-sentinel early return,
    /// landing on the exact same tall line `PageUp` just did) must *not*
    /// discard `PageUp`'s own correction opportunity: the anchor is still
    /// describing exactly the `top` the eventual render will see, so it is
    /// still valid. The sibling test `page_up_anchor_is_cleared_once_a_
    /// later_same_frame_move_actually_changes_top` pins the genuine leak
    /// case that must still not regress: a later move that *does* change
    /// `top` to something else.
    #[test]
    fn page_up_anchor_survives_a_later_same_frame_speculative_only_move() {
        let mut bytes = Vec::new();
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n'); // a real LF - see the sibling test above for why.
        bytes.extend_from_slice(b"after\n");
        let after_start = 1_021u64;
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        viewer.top = after_start;
        viewer.note_layout(1, len, false);

        viewer.apply(ViewerAction::PageUp);
        assert_eq!(viewer.top, 0, "sanity: landed on the tall line's start");
        assert_eq!(
            viewer.page_up_anchor,
            Some(after_start),
            "sanity: PageUp must have set an anchor to the position it was \
             pressed from"
        );
        assert_eq!(
            viewer.text_row_offset, LAST_CHUNK_SENTINEL,
            "sanity: still an unresolved sentinel - nothing has rendered \
             yet this frame"
        );

        // Same frame, no render in between - handled entirely through
        // `step_tall_line_down_by`'s own still-unresolved-sentinel early
        // return (`Viewer::apply_text_movement`'s own `LineDown` arm), so
        // `top` never changes.
        viewer.apply(ViewerAction::LineDown);

        assert_eq!(viewer.top, 0, "sanity: still the same tall line");
        assert_eq!(
            viewer.page_up_anchor,
            Some(after_start),
            "a later same-frame LineDown that leaves `top` unchanged must \
             not throw away PageUp's own anchor - nothing about this move \
             invalidates it"
        );
    }

    /// T190 fix round 4 (code review MINOR 2): the genuine leak case the
    /// round above's own doc comment points to - a later same-frame move
    /// that *does* change `top` (an ordinary `LineUp` here, to a genuinely
    /// different display line) must still clear a stale `page_up_anchor`
    /// from an earlier `PageUp`, since that anchor was computed against a
    /// `top` this move has now left behind. This is `Viewer::finish_move`'s
    /// own `top_changed` branch, not `apply_text_movement`'s (removed by
    /// this same round) - pinned here directly so a future regression that
    /// brings the old unconditional reset back, or drops the new one from
    /// `finish_move` without replacing it, is caught either way.
    #[test]
    fn page_up_anchor_is_cleared_once_a_later_same_frame_move_actually_changes_top() {
        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("line {n}\n").as_bytes());
        }
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        viewer.top = 4 * 7; // "line 4\n"'s own start.
        viewer.note_layout(1, len, false);

        viewer.apply(ViewerAction::PageUp);
        assert!(
            viewer.page_up_anchor.is_some(),
            "sanity: PageUp must have set an anchor"
        );
        let top_after_page_up = viewer.top;

        // Same frame, no render in between - an ordinary `LineUp`, to a
        // genuinely different display line, not handled through any
        // early-return arm.
        viewer.apply(ViewerAction::LineUp);

        assert_ne!(
            viewer.top, top_after_page_up,
            "sanity: LineUp must have actually moved `top` to a different \
             line"
        );
        assert!(
            viewer.page_up_anchor.is_none(),
            "a later same-frame move that actually changes `top` must \
             still clear a stale anchor computed against the `top` it \
             left behind"
        );
    }

    /// T190 review round 2 (code review finding 5, mutation-test gap):
    /// `scroll_to_fraction(f >= 1.0)` on a file ending in a tall line must
    /// request that line's own last *chunk* ([`LAST_CHUNK_SENTINEL`]) -
    /// mutating `scroll_to_fraction`'s own `f >= 1.0` branch to ignore
    /// `bottom_target`'s `tall` result made no existing test fail before
    /// this one was added.
    ///
    /// *Changed by T190 fix round 4:* also pins that [`Viewer::page_up_
    /// anchor`] is actually set to the file's own length on success - a
    /// necessary consequence of moving `page_up_anchor`'s own reset into
    /// [`Viewer::finish_move`]'s `top_changed` branch (MINOR 2): this
    /// function's own `f >= 1.0` branch used to set the anchor *before*
    /// calling `finish_move`, which would otherwise immediately clobber it
    /// right back to `None` the moment `finish_move`'s new reset ran -
    /// fixed by deferring the assignment to after that call, mirroring
    /// [`Viewer::apply_text_movement`]'s own matching change.
    #[test]
    fn scroll_to_fraction_at_the_end_of_a_tall_last_line_requests_the_last_chunk() {
        let mut bytes = Vec::new();
        for n in 0..30u32 {
            bytes.extend_from_slice(format!("line {n:02}\n").as_bytes());
        }
        let tall_start = bytes.len() as u64;
        // No trailing LF - this hard split is the file's own last line.
        bytes.extend(std::iter::repeat_n(b'\t', text::MAX_LINE_BYTES));
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        viewer.note_layout(1, 0, false);

        viewer.scroll_to_fraction(1.0);

        assert_eq!(
            viewer.top, tall_start,
            "must land on the tall line's own start"
        );
        assert_eq!(
            viewer.text_row_offset, LAST_CHUNK_SENTINEL,
            "scroll_to_fraction(f >= 1.0) on a file ending in a tall line \
             must request its own last chunk"
        );
        assert_eq!(
            viewer.page_up_anchor,
            Some(len),
            "must still record the file's own length as the anchor on \
             success, not leave it cleared by finish_move's own reset"
        );
    }

    /// T190 review round 2 (code review, "core problem 2"): a multi-
    /// `LineDown` burst landing on a tall line's own first row *within the
    /// same frame* (`finish_move` resetting `top_line_rows` to the stale
    /// "not measured yet" default, before any render has re-measured the
    /// line now at `top`) must keep reporting "handled" for every further
    /// `LineDown` of that burst, not fall through and skip the line
    /// outright, as long as `Viewer::is_likely_tall` still agrees it might
    /// be tall. Drives `step_tall_line_down_by` directly (the same call
    /// `apply_text_movement`'s own `LineDown` arm makes), simulating the
    /// burst a wheel notch's own three `LineDown`s produce without a render
    /// in between.
    ///
    /// *Changed by T190 fix round 3 (code review MAJOR A):* this used to
    /// assert each speculative step landed straight on `text_row_offset`
    /// (`1`, then `2`) - exactly the shape the round's own MAJOR A finding
    /// identified as the bug: every one of those speculative writes was
    /// silently discarded the instant a render measured the line as not
    /// actually tall after all (`ui/viewer_view.rs::show_text_content`'s
    /// own save-back resets `text_row_offset` straight back to 0 whenever
    /// `first_line_rows <= row_capacity`), so a 3-`LineDown` wheel notch
    /// over a common line-length class that is merely "likely tall" by byte
    /// length but wraps to only a handful of rows moved only 1 display line
    /// instead of 3. Now pins the *new*, round-3 contract instead:
    /// `text_row_offset` itself is left completely untouched by the
    /// speculative branch (asserted `0` throughout), while `Viewer::
    /// pending_rows` accumulates the swallowed steps, and - the two
    /// scenarios `Viewer::resolve_pending_rows` itself branches on -
    /// resolves into either real `text_row_offset` steps (confirmed tall)
    /// or that many ordinary line-level moves (confirmed not tall),
    /// mirroring `Viewer::set_tall_line_geometry`'s own two tests just
    /// below this one.
    #[test]
    fn step_tall_line_down_by_speculates_into_pending_rows_on_a_freshly_entered_unmeasured_tall_line(
    ) {
        let mut bytes = b"short\n".to_vec();
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        // Simulates the state right after an earlier same-frame `LineDown`
        // (the notch's own first) just moved `top` onto the tall line via
        // the ordinary line-level path: `finish_move`'s own reset, not a
        // render.
        viewer.top = tall_start;
        viewer.note_layout(1, tall_start, false);
        viewer.top_line_rows_fresh = true;
        assert_eq!(viewer.layout.top_line_rows, 1, "still the stale default");

        assert!(
            viewer.step_tall_line_down_by(1, StepGranularity::Line),
            "must report 'handled' - accumulating speculatively, not \
             falling through to a whole-line skip"
        );
        assert_eq!(viewer.top, tall_start, "must not have moved top");
        assert_eq!(
            viewer.text_row_offset, 0,
            "must not be touched by the speculative branch any more - \
             round 3's own fix for MAJOR A"
        );
        assert_eq!(viewer.pending_rows, 1);

        assert!(viewer.step_tall_line_down_by(1, StepGranularity::Line));
        assert_eq!(viewer.text_row_offset, 0);
        assert_eq!(viewer.pending_rows, 2);
    }

    /// T190 fix round 3 (code review MAJOR A): the confirmed-tall half of
    /// `Viewer::resolve_pending_rows`, continuing straight on from the test
    /// just above - once a render actually measures the line at `top` as
    /// genuinely taller than the content area, every row accumulated in
    /// `pending_rows` while it was still unmeasured must land as real
    /// `text_row_offset` steps, not be lost.
    #[test]
    fn set_tall_line_geometry_applies_pending_rows_once_confirmed_tall() {
        let mut viewer = viewer_over(b"x");
        viewer.pending_rows = 2;
        viewer.text_row_offset = 0;

        viewer.set_tall_line_geometry(140, 37);

        assert_eq!(
            viewer.text_row_offset, 2,
            "the 2 speculated rows must land as real text_row_offset steps \
             now that this line is confirmed tall"
        );
        assert_eq!(viewer.pending_rows, 0, "consumed, not left to leak");
    }

    /// T190 fix round 3 (code review MAJOR A): the *not*-tall half of
    /// `Viewer::resolve_pending_rows` - the one the original bug report
    /// measured (a common line-length class that is merely "likely tall"
    /// by byte length but wraps to only a handful of rows at a normal/wide
    /// window) - replays `pending_rows` as that many ordinary line-level
    /// moves instead of losing them.
    ///
    /// *Changed by T192 fix round 2 (code + ux review MAJOR regression fix):*
    /// `Viewer::set_tall_line_geometry` (via `Viewer::replay_pending_line_
    /// moves`) now only ever replays *one* swallowed step per call, leaving
    /// the rest in `pending_rows` for a further call once the line it just
    /// landed on has actually been measured - `replay_pending_line_moves`'s
    /// own doc comment has why a flat, single-call replay of the whole
    /// burst is no longer safe. This test now drives that second call
    /// itself, mirroring `ui/viewer_view.rs::show_text_content`'s own
    /// early-resolve loop, to pin that the two pending rows still add up to
    /// the same end result across the two calls that a real render would
    /// make.
    #[test]
    fn set_tall_line_geometry_replays_pending_rows_as_line_moves_once_confirmed_not_tall() {
        // Every line exactly 7 bytes ("line N\n"), so each line's own start
        // is a plain multiple of 7 - no need to search the bytes for it.
        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("line {n}\n").as_bytes());
        }
        assert_eq!(bytes.len(), 5 * 7, "sanity: every line really is 7 bytes");
        let len = bytes.len() as u64;
        let source = FileSource::new(Box::new(Cursor::new(bytes)), len);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\a.txt"), source);
        viewer.top = 2 * 7; // "line 2\n"'s own start.
        viewer.note_layout(1, viewer.top, false);
        viewer.pending_rows = 2;
        viewer.text_row_offset = 0;

        viewer.set_tall_line_geometry(1, 37);

        assert_eq!(
            viewer.top,
            3 * 7,
            "the first pending row replays as one ordinary line-level move, \
             landing on \"line 3\\n\""
        );
        assert_eq!(
            viewer.pending_rows, 1,
            "the second pending row is left for a further resolve pass \
             against this newly-entered line, not replayed within the same \
             call (T192 fix round 2)"
        );

        // Mirrors `show_text_content`'s own early-resolve loop: a render
        // that measures "line 3\n" for real and calls this again drains the
        // rest of the burst.
        viewer.set_tall_line_geometry(1, 37);

        assert_eq!(
            viewer.top,
            4 * 7,
            "the 2 pending rows must still add up to 2 ordinary line-level \
             moves across the two calls, landing 2 display lines further \
             than where this line started \
             (\"line 2\\n\" -> \"line 3\\n\" -> \"line 4\\n\")"
        );
        assert_eq!(viewer.text_row_offset, 0);
        assert_eq!(viewer.pending_rows, 0, "consumed, not left to leak");
    }

    /// T190 review round 2 (code review finding 7): a same-frame repeat
    /// move on a still-unresolved sentinel must not do raw arithmetic on it
    /// (`LAST_ROW_SENTINEL - step`, `LAST_ROW_SENTINEL - 2 * step`, ... all
    /// still resolve, at render time, to the exact same row regardless of
    /// how many repeats there were) - it must instead report "handled"
    /// without moving `text_row_offset` any further this frame, leaving it
    /// for the next render to resolve for real. Mutating `step_tall_line_
    /// up_by` back to unconditional `saturating_sub` on the raw sentinel
    /// made no existing test fail before this one was added.
    #[test]
    fn step_tall_line_up_by_does_not_drift_a_same_frame_unresolved_sentinel() {
        let mut viewer = viewer_over(b"x");
        viewer.top_line_rows_fresh = true;
        viewer.text_row_offset = LAST_ROW_SENTINEL;

        assert!(viewer.step_tall_line_up_by(1, StepGranularity::Line));
        assert_eq!(
            viewer.text_row_offset, LAST_ROW_SENTINEL,
            "a same-frame repeat must leave the still-unresolved sentinel \
             exactly as it was, not drift it by raw arithmetic"
        );

        assert!(viewer.step_tall_line_up_by(1, StepGranularity::Line));
        assert_eq!(viewer.text_row_offset, LAST_ROW_SENTINEL);
    }

    /// T190 fix round 4 (MAJOR regression fix): the confirmed-tall half of
    /// `Viewer::resolve_pending_page_rows`, mirroring `set_tall_line_geometry_
    /// applies_pending_rows_once_confirmed_tall`'s own `pending_rows`
    /// coverage - once a render actually measures the line at `top` as
    /// genuinely taller than the content area, every page accumulated in
    /// `pending_page_rows` while it was still unmeasured must land as real
    /// `text_row_offset` steps, exactly like `pending_rows`'s own matching
    /// branch (this half was never the bug this round fixes - only the
    /// *not*-tall branch the two tests below cover was).
    #[test]
    fn set_tall_line_geometry_applies_pending_page_rows_once_confirmed_tall() {
        let mut viewer = viewer_over(b"x");
        viewer.pending_page_rows = 2;
        viewer.text_row_offset = 0;

        viewer.set_tall_line_geometry(140, 37);

        assert_eq!(
            viewer.text_row_offset, 2,
            "the 2 pending page rows must land as real text_row_offset \
             steps now that this line is confirmed tall"
        );
        assert_eq!(viewer.pending_page_rows, 0, "consumed, not left to leak");
    }

    /// T190 fix round 4 (MAJOR regression fix): the double-`PageDown`
    /// repro the round 3 reviewer's own scratch probe measured - a line
    /// merely "likely tall" by byte length ([`Viewer::is_likely_tall`]'s
    /// own heuristic: close to [`text::MAX_LINE_BYTES`]) but not actually
    /// tall once a render measures it (15 rows at a 37-row capacity, well
    /// under it) must not have two same-frame `PageDown`s (a Page-unit
    /// mouse wheel reporting `WheelMove::Pages(2)`, or batched key-repeat,
    /// would apply them exactly this way - no render in between) replayed
    /// as `row_capacity` individual line-level moves once the render that
    /// follows confirms the line is not tall after all - the regression
    /// [`Viewer::pending_rows`]'s own doc comment describes: before this
    /// round split page-sized speculation into [`Viewer::pending_page_rows`],
    /// both `PageDown`s' own page-sized steps shared `pending_rows` with
    /// `LineDown`'s line-sized ones, and [`Viewer::replay_pending_line_
    /// moves`] cannot tell them apart once merged - skipping roughly a
    /// whole page's worth of real display lines forward, not just one.
    #[test]
    fn two_same_frame_page_downs_on_a_merely_likely_tall_line_land_one_real_page_forward_not_a_capacity_of_display_lines(
    ) {
        let mut bytes = Vec::new();
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let line1_start = bytes.len() as u64; // 1021.
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64; // 2042.
        for n in 0..60u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes()); // 10 bytes each.
        }
        let len = bytes.len() as u64; // 2642.
        let mut viewer = viewer_over(&bytes);

        // A prior render already measured line 0 (the near-cap TAB run at
        // `top`) as genuinely NOT tall - 15 rows at a 37-row capacity - and
        // already laid out one page's worth of content forward from it,
        // landing exactly on line 1's own start (also a near-cap TAB run,
        // by construction): a plausible, self-consistent "prior render" a
        // real `layout_text_page` could have produced, fed directly since
        // `Viewer` is deliberately egui-free and cannot lay anything out
        // itself (every other `Viewer`-level test in this module does the
        // same).
        viewer.note_layout(37, line1_start, false);
        viewer.set_tall_line_geometry(15, 37);
        assert!(!viewer.top_line_rows_fresh, "sanity: already measured");

        // Two same-frame PageDowns, exactly as a Page-unit mouse wheel
        // reporting `WheelMove::Pages(n >= 2)`, or batched key-repeat on a
        // slow frame, would apply them - with no render in between.
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(
            viewer.top, line1_start,
            "the first PageDown's own ordinary move, using the geometry \
             already known from the prior render"
        );
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(
            viewer.top, line1_start,
            "the second PageDown must not move `top` further on its own - \
             it lands on the freshly-entered, not-yet-measured line 1 the \
             first PageDown just moved onto (also near text::MAX_LINE_BYTES, \
             so is_likely_tall still agrees it might be tall), and must \
             speculate instead of skipping ahead on a mere guess"
        );
        assert_eq!(
            viewer.pending_page_rows, 37,
            "a page-sized step, accumulated in pending_page_rows - not \
             pending_rows, the MAJOR regression this round fixes"
        );
        assert_eq!(viewer.pending_rows, 0);

        // The render that follows measures line 1 as, unsurprisingly, also
        // not tall, and lays out one more real page's worth of ordinary
        // content forward from it.
        let page_end_2 = after_start + 22 * 10;
        assert!(
            page_end_2 < len,
            "sanity: fixture must have enough real content past the \
             second page"
        );
        viewer.note_layout(37, page_end_2, false);
        viewer.set_tall_line_geometry(15, 37);

        assert_eq!(
            viewer.top,
            page_end_2,
            "must land exactly one further real page forward - not \
             replayed as 37 individual line-level moves (before this \
             round's own fix, that landed at {}, skipping real content \
             between it and the correct {page_end_2}), and not stuck at \
             line 1's own start either",
            after_start + 36 * 10,
        );
        assert_eq!(viewer.pending_page_rows, 0, "consumed, not left to leak");
    }

    /// T190 fix round 4 (MAJOR regression fix): the double-`PageUp` repro
    /// symmetric to the double-`PageDown` test just above - two same-frame
    /// `PageUp`s on the same kind of merely-likely-tall-but-not-actually-
    /// tall line must land one real page back, not replayed as `row_
    /// capacity` individual line-level moves. Also pins the MINOR 2 fix
    /// alongside it: the *second* same-frame `PageUp` - handled entirely
    /// through `step_tall_line_up_by`'s own still-unresolved-sentinel early
    /// return, so `top` never changes - must not clobber the *first*
    /// `PageUp`'s own [`Viewer::page_up_anchor`], so the renderer's own
    /// correction loop still gets a fair chance to run once the resolve
    /// below applies its own single real backward step - never needing to
    /// run that loop twice in the same frame in the first place.
    #[test]
    fn two_same_frame_page_ups_on_a_merely_likely_tall_line_land_one_real_page_back_not_a_capacity_of_display_lines(
    ) {
        let mut bytes = Vec::new();
        for n in 0..60u32 {
            bytes.extend_from_slice(format!("before {n:03}\n").as_bytes()); // 11 bytes each.
        }
        let line0_start = bytes.len() as u64; // 660.
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let line1_start = bytes.len() as u64; // 1681.
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64; // 2702.
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }
        let len = bytes.len() as u64;
        let mut viewer = viewer_over(&bytes);

        // A prior render already measured the ordinary short line at `top`
        // (the first "after NNN" line) as 1 row at a 37-row capacity - just
        // enough to establish `layout.row_capacity`/`layout.page_lines`
        // realistically; nothing about this line is tall.
        viewer.top = after_start;
        viewer.note_layout(37, len, false);
        viewer.set_tall_line_geometry(1, 37);

        // Two same-frame PageUps, with no render in between.
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(
            viewer.top, line1_start,
            "the first PageUp's own ordinary backward walk, stopping on \
             line 1 - also near text::MAX_LINE_BYTES, so is_likely_tall \
             agrees it might be tall"
        );
        assert_eq!(
            viewer.page_up_anchor,
            Some(after_start),
            "sanity: the first PageUp's own anchor"
        );
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(
            viewer.top, line1_start,
            "the second PageUp must not move `top` further on its own - \
             it lands on the freshly-entered, not-yet-measured line 1 the \
             first PageUp just moved onto, and must speculate instead"
        );
        assert_eq!(
            viewer.pending_page_rows, -37,
            "a page-sized step, accumulated in pending_page_rows - not \
             pending_rows"
        );
        assert_eq!(viewer.pending_rows, 0);
        assert_eq!(
            viewer.page_up_anchor,
            Some(after_start),
            "T190 fix round 4 (MINOR 2): the second, speculative-only \
             PageUp must not clobber the first one's own anchor - top \
             never changed, so nothing invalidates it"
        );

        // The render that follows measures line 1 as, unsurprisingly, also
        // not tall, and the resolve below applies one further real PageUp
        // step back from it.
        viewer.note_layout(37, len, false);
        viewer.set_tall_line_geometry(15, 37);

        assert_eq!(
            viewer.top, line0_start,
            "must land exactly one further real page back, on line 0 - \
             not replayed as 37 individual line-level moves (before this \
             round's own fix, that landed deep inside the leading \
             \"before NNN\" lines instead), and not stuck at line 1's own \
             start either"
        );
        assert_eq!(viewer.pending_page_rows, 0, "consumed, not left to leak");
        assert_eq!(
            viewer.page_up_anchor,
            Some(line1_start),
            "the resolve's own real PageUp step must still record a fresh \
             anchor, giving the renderer's own correction loop a fair \
             chance to run - not left at None, and not left stuck on the \
             earlier, now-superseded anchor either"
        );
    }

    // ---- T190 independent tester coverage (fresh fixtures/literals,
    // not copies of the programmer's/reviewers' own tests above) ----

    /// Criterion 1's own core formula, pinned directly against a fresh
    /// `(total_rows, capacity)` pair neither the task's own acceptance
    /// fixture nor any sibling test above happens to use: `PageUp`
    /// entering a tall line from below must resolve `LAST_CHUNK_SENTINEL`
    /// to the exact same last-chunk start `PageDown` would reach walking
    /// forward from the first chunk (`((total_rows - 1) / capacity) *
    /// capacity`) - verified here via `resolve_row_offset_sentinel`
    /// directly, independent of any render or key-event plumbing.
    #[test]
    fn last_chunk_sentinel_resolves_to_the_same_formula_pagedown_walks_to_for_a_fresh_geometry() {
        let mut viewer = viewer_over(b"x");
        viewer.text_row_offset = LAST_CHUNK_SENTINEL;
        viewer.top_line_rows_fresh = false;
        viewer.layout.top_line_rows = 201;
        viewer.layout.row_capacity = 14;

        viewer.resolve_row_offset_sentinel();

        let expected = ((201u64 - 1) / 14) * 14; // 196.
        assert_eq!(
            viewer.text_row_offset, expected,
            "LAST_CHUNK_SENTINEL must resolve to the same chunk-start \
             formula a forward PageDown walk would land on"
        );

        // Walking `PageDown` forward from chunk 0 in steps of `capacity`
        // must reach that exact same offset, confirming "the same chunk
        // sequence PageDown produces" independently of the sentinel path.
        let mut forward = viewer_over(b"x");
        forward.layout.top_line_rows = 201;
        forward.layout.row_capacity = 14;
        forward.top_line_rows_fresh = false;
        forward.text_row_offset = 0;
        loop {
            if !forward.step_tall_line_down() {
                break;
            }
        }
        assert_eq!(
            forward.text_row_offset, expected,
            "walking PageDown forward one page at a time must land on the \
             same last-chunk start the PageUp-entering sentinel resolves \
             to"
        );
    }

    /// Criterion 2, a fresh `(total_rows, capacity)` pair: stepping a tall
    /// line one row at a time, both directions, must never skip a row and
    /// must never advance/retreat more than requested - pinned directly via
    /// `step_tall_line_down_by`/`step_tall_line_up_by` with `step == 1`,
    /// independent of the wheel/key plumbing the render-level sibling tests
    /// exercise.
    #[test]
    fn stepping_one_row_at_a_time_through_a_confirmed_tall_line_never_skips_a_row() {
        let mut viewer = viewer_over(b"x");
        viewer.layout.top_line_rows = 50;
        viewer.layout.row_capacity = 12;
        viewer.top_line_rows_fresh = false;
        viewer.text_row_offset = 0;

        for expected in 1..50u64 {
            assert!(
                viewer.step_tall_line_down_by(1, StepGranularity::Line),
                "must still report handled at row {expected}"
            );
            assert_eq!(
                viewer.text_row_offset, expected,
                "each single-row step must advance by exactly 1, not skip"
            );
        }
        // Already on the last row (49) - one more single-row step must be
        // a no-op (nothing further to reveal), reported as "not handled" so
        // the caller's own line-level fallback does not try to move `top`.
        assert!(!viewer.step_tall_line_down_by(1, StepGranularity::Line));
        assert_eq!(viewer.text_row_offset, 49);

        for expected in (0..49u64).rev() {
            assert!(
                viewer.step_tall_line_up_by(1, StepGranularity::Line),
                "must still report handled at row {expected}"
            );
            assert_eq!(
                viewer.text_row_offset, expected,
                "each single-row step back must retreat by exactly 1, not \
                 skip"
            );
        }
        assert!(!viewer.step_tall_line_up_by(1, StepGranularity::Line));
        assert_eq!(viewer.text_row_offset, 0);
    }

    /// Criterion 5(a), independent literals and a 3-press burst (not the
    /// 2-press burst the programmer's own sibling test above pins): three
    /// same-frame `PageDown`s on a line merely "likely tall" by byte length
    /// but, once measured, not actually taller than the content area must
    /// still land exactly one real page forward - never replayed as
    /// `row_capacity` (here 25) individual line-level moves, and never more
    /// than one page even though three `PageDown`s were pressed.
    #[test]
    fn three_same_frame_page_downs_on_a_merely_likely_tall_line_land_one_real_page_forward() {
        let mut bytes = Vec::new();
        bytes.extend(std::iter::repeat_n(b'\t', 1_019));
        bytes.push(b'\n');
        let line1_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_019));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64;
        for n in 0..80u32 {
            bytes.extend_from_slice(format!("row {n:03}\n").as_bytes()); // 8 bytes each.
        }
        let len = bytes.len() as u64;
        let mut viewer = viewer_over(&bytes);

        // A prior render already measured line 0 as 20 rows at a 25-row
        // capacity - genuinely not tall - and laid out one page forward
        // from it, landing on line 1's own start.
        viewer.note_layout(25, line1_start, false);
        viewer.set_tall_line_geometry(20, 25);
        assert!(!viewer.top_line_rows_fresh, "sanity: already measured");

        // Three same-frame PageDowns, no render in between.
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(viewer.top, line1_start, "the first PageDown's own move");
        viewer.apply(ViewerAction::PageDown);
        viewer.apply(ViewerAction::PageDown);
        assert_eq!(
            viewer.top, line1_start,
            "the second and third PageDowns must not move top further on \
             their own - both land on the freshly-entered, unmeasured line \
             1"
        );
        assert_eq!(
            viewer.pending_page_rows, 50,
            "two page-sized speculative steps (2 * 25), not three - the \
             first PageDown was a real move, only the second and third \
             speculated"
        );
        assert_eq!(viewer.pending_rows, 0);

        // The render that follows measures line 1 as, unsurprisingly, also
        // not tall, and lays out one more real page's worth of ordinary
        // content forward from it.
        let page_end_2 = after_start + 24 * 8;
        assert!(page_end_2 < len, "sanity: enough real content left");
        viewer.note_layout(25, page_end_2, false);
        viewer.set_tall_line_geometry(20, 25);

        assert_eq!(
            viewer.top,
            page_end_2,
            "must land exactly one further real page forward, not \
             replayed as 2 * 25 individual line-level moves (which would \
             land at {}, skipping real content between it and the correct \
             {page_end_2}), and not stuck at line 1's own start either",
            after_start + 49 * 8,
        );
        assert_eq!(viewer.pending_page_rows, 0, "consumed, not left to leak");
    }

    /// Criterion 5(a), the `PageUp` mirror of the test just above, also with
    /// a 3-press burst and independent literals.
    #[test]
    fn three_same_frame_page_ups_on_a_merely_likely_tall_line_land_one_real_page_back() {
        let mut bytes = Vec::new();
        for n in 0..80u32 {
            bytes.extend_from_slice(format!("row {n:03}\n").as_bytes()); // 8 bytes each.
        }
        let line0_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_019));
        bytes.push(b'\n');
        let line1_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_019));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64;
        for n in 0..6u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }
        let mut viewer = viewer_over(&bytes);

        viewer.top = after_start;
        viewer.note_layout(25, bytes.len() as u64, false);
        viewer.set_tall_line_geometry(1, 25);

        viewer.apply(ViewerAction::PageUp);
        assert_eq!(viewer.top, line1_start, "the first PageUp's own move");
        viewer.apply(ViewerAction::PageUp);
        viewer.apply(ViewerAction::PageUp);
        assert_eq!(
            viewer.top, line1_start,
            "the second and third PageUps must not move top further on \
             their own"
        );
        assert_eq!(
            viewer.pending_page_rows, -50,
            "two page-sized speculative steps back, not three"
        );
        assert_eq!(viewer.pending_rows, 0);

        viewer.note_layout(25, bytes.len() as u64, false);
        viewer.set_tall_line_geometry(20, 25);

        assert_eq!(
            viewer.top, line0_start,
            "must land exactly one further real page back, on line 0 - \
             not replayed as 2 * 25 individual line-level moves"
        );
        assert_eq!(viewer.pending_page_rows, 0, "consumed, not left to leak");
    }
}
