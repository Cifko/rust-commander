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

pub mod fonts;
pub mod hex;
pub mod source;
pub mod text;

pub use source::{FileSource, ReadSeek, MAX_CACHED_PAGES, PAGE_SIZE};

use std::io;
use std::path::PathBuf;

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
                self.error = None;
                self.action_error_pending = false;
            }
            ViewMode::Hex => match text::line_start_containing(&mut self.source, self.top) {
                Ok(top) => {
                    self.top = top;
                    self.mode = ViewMode::Text;
                    self.text_row_offset = 0;
                    self.layout.top_line_rows = 1;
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
            _ => {}
        }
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
            TextMovement::LineUp => text::prev_line_start(&mut self.source, self.top),
            TextMovement::PageDown => {
                if self.layout.eof_visible {
                    Ok(self.top)
                } else {
                    Ok(self.layout.page_end)
                }
            }
            TextMovement::PageUp => {
                let mut pos = self.top;
                let mut stepped = Ok(pos);
                for _ in 0..self.layout.page_lines {
                    match text::prev_line_start(&mut self.source, pos) {
                        Ok(p) => {
                            pos = p;
                            stepped = Ok(pos);
                        }
                        Err(e) => {
                            stepped = Err(e);
                            break;
                        }
                    }
                }
                stepped
            }
            TextMovement::Top => Ok(0),
            TextMovement::Bottom => self.bottom_target(),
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
        self.finish_move(result, matches!(action, TextMovement::Top));
    }

    /// `Bottom`'s target (F36.5's End, and `scroll_to_fraction`'s `f >= 1.0`
    /// case, T132): 0 for an empty file; otherwise the start of the display
    /// line containing the file's last byte, stepped back one more time for
    /// every line of `layout.page_lines` but the last, so the *whole* last
    /// window-full ends up on screen (F36.5: "End ... goes to the last
    /// window-full").
    fn bottom_target(&mut self) -> io::Result<u64> {
        let len = self.source.len();
        if len == 0 {
            return Ok(0);
        }
        let mut pos = text::line_start_containing(&mut self.source, len - 1)?;
        for _ in 0..self.layout.page_lines.saturating_sub(1) {
            pos = text::prev_line_start(&mut self.source, pos)?;
        }
        Ok(pos)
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
    /// *Known follow-up gap (MINOR 6, flagged for a future ux-review
    /// finding, not fixed by this task):* only `PageDown`/`PageUp`
    /// themselves call this - `LineDown`/`LineUp`, and the `Line`-unit wheel
    /// notches built from them (`scroll::wheel_moves`), still move by whole
    /// display lines even within a tall line, so a `LineDown` press on a
    /// line several pages tall jumps straight past all of it in one step
    /// rather than advancing one row. T172's own task text only ever names
    /// `PageDown`/`PageUp`, so this is out of scope here.
    fn step_tall_line_down(&mut self) -> bool {
        let total_rows = self.layout.top_line_rows as u64;
        let capacity = self.layout.row_capacity.max(1) as u64;
        let remaining = total_rows.saturating_sub(self.text_row_offset);
        if remaining > capacity {
            self.text_row_offset += capacity;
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
    /// rather than the last is a deliberate choice to keep this task's own
    /// scope narrow, not a hard requirement of the egui-free arithmetic
    /// itself - knowing how many chunks an as-yet-unvisited line has does
    /// require actually rendering it, which this function cannot do without
    /// a render in between, but a cheap, render-free workaround (e.g. a
    /// sentinel `text_row_offset` value such as `u64::MAX`, resolved to a
    /// real offset by `layout_text_page` the next time that line is
    /// actually rendered) would make this symmetric without much added
    /// complexity. Left for a future task/ux-review finding to weigh
    /// whether that symmetry is worth it - the current narrower behaviour
    /// (the next `PageDown`/`PageUp` pair, once that line has been rendered
    /// once, pages through it exactly as it would any other tall line) is
    /// acceptable either way.
    fn step_tall_line_up(&mut self) -> bool {
        if self.text_row_offset > 0 {
            let capacity = self.layout.row_capacity.max(1) as u64;
            self.text_row_offset = self.text_row_offset.saturating_sub(capacity);
            self.action_error_pending = false;
            true
        } else {
            false
        }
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
                let result = if f >= 1.0 {
                    self.bottom_target()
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
                self.finish_move(result, false);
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
    pub fn set_tall_line_geometry(&mut self, top_line_rows: usize, row_capacity: usize) {
        self.layout.top_line_rows = top_line_rows.max(1);
        self.layout.row_capacity = row_capacity.max(1);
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
}
