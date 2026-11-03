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
//! [`Viewer::note_layout`] back. Hex mode (`hex.rs`, T133) still has no
//! content of its own yet; its movement actions remain no-ops until then.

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
/// self`. The movement actions are no-ops until T132/T133 give `Viewer` the
/// `top`/`layout` state they move.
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
}

impl Default for PageLayout {
    fn default() -> Self {
        Self {
            page_lines: 1,
            page_end: 0,
            eof_visible: false,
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
    pub mode: ViewMode,
    pub source: FileSource,
    /// Set on construction (F36.4: "It gets keyboard focus when it opens"),
    /// and cleared by `ui/viewer_view.rs::show_windows` once it has sent the
    /// one-shot `ViewportCommand::Focus` - the same one-shot-flag shape
    /// `AppState::settings_focus_request`/`queue_focus_request` already use.
    pub focus_pending: bool,
    /// The top of the view: always a display-line start in Text mode (T132),
    /// an invariant `apply`/`scroll_to_fraction` keep (not the renderer),
    /// since `line_at`/`prev_line_start`/`line_start_containing` all assume
    /// it.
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
            ViewerAction::ToggleMode | ViewerAction::Close => None,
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
        let source = FileSource::open(&path)?;
        Ok(Self::from_source(id, path, source))
    }

    /// The test seam: builds a [`Viewer`] over an already-built [`FileSource`]
    /// (e.g. one over a `Cursor<Vec<u8>>` or `SyntheticSource`), the same way
    /// `FileSource::new` is `FileSource::open`'s own test seam.
    pub fn from_source(id: u64, path: PathBuf, source: FileSource) -> Self {
        Self {
            id,
            path,
            mode: ViewMode::Text,
            source,
            focus_pending: true,
            top: 0,
            layout: PageLayout::default(),
            error: None,
            action_error_pending: false,
            wheel_remainder: 0.0,
        }
    }

    /// Applies one [`ViewerAction`]. `ToggleMode` flips `mode` (F36: "F2
    /// switches it to Hex mode ... and back" - T133 still owns F36.8's "keeps
    /// the place" rule on top of this bare flip); `Close` is handled by the
    /// caller (see this type's own doc comment), not here. The six movement
    /// actions move `top` in Text mode (T132, `apply_text_movement`'s own doc
    /// comment); in Hex mode they remain a no-op until T133 gives `Viewer`
    /// its own Hex movement rules.
    pub fn apply(&mut self, action: ViewerAction) {
        match action {
            ViewerAction::ToggleMode => {
                self.mode = match self.mode {
                    ViewMode::Text => ViewMode::Hex,
                    ViewMode::Hex => ViewMode::Text,
                };
            }
            ViewerAction::Close => {}
            ViewerAction::LineUp
            | ViewerAction::LineDown
            | ViewerAction::PageUp
            | ViewerAction::PageDown
            | ViewerAction::Top
            | ViewerAction::Bottom => {
                if self.mode == ViewMode::Text {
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
            }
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
    fn apply_text_movement(&mut self, action: TextMovement) {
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
        self.finish_move(result);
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

    /// Records a move's outcome (shared by `apply_text_movement` and
    /// [`Viewer::scroll_to_fraction`], T132's own task text): `Ok` moves
    /// `top` there and clears `error`; `Err` sets `error` to F36.9's message
    /// and leaves `top` where it was. Also maintains `action_error_pending`
    /// (T132 fix round 3, code review MAJOR: its own doc comment has why)
    /// in step with `error` itself.
    fn finish_move(&mut self, result: io::Result<u64>) {
        match result {
            Ok(top) => {
                self.top = top;
                self.error = None;
                self.action_error_pending = false;
            }
            Err(e) => {
                self.error = Some(format!("Cannot read \"{}\": {e}", self.path.display()));
                self.action_error_pending = true;
            }
        }
    }

    /// Jumps to the fraction `f` of the file (T132: dragging the scroll
    /// bar's thumb, F36.5) - `Bottom`'s own target when `f >= 1.0`,
    /// otherwise the display line containing byte `floor(f * len)` (computed
    /// in `f64` so this stays exact for a multi-GB file, Q171), clamped into
    /// `0..len` first. A no-op in Hex mode for now: T133 gives `scroll_to_
    /// fraction` its own Hex-mode formula.
    pub fn scroll_to_fraction(&mut self, f: f64) {
        if self.mode != ViewMode::Text {
            return;
        }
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
        self.finish_move(result);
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
        };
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
    /// `apply` - still a no-op here. In Hex mode (T133 not implemented yet)
    /// every movement action also remains a no-op for now.
    #[test]
    fn close_and_hex_mode_movement_actions_are_no_ops_for_now() {
        let mut viewer = viewer_over(b"hello");
        viewer.apply(ViewerAction::Close);
        assert_eq!(viewer.mode, ViewMode::Text);
        assert_eq!(viewer.top, 0);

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
                "{action:?} must not move `top` in Hex mode yet"
            );
        }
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
}
