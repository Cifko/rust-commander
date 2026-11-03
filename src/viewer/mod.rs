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
//! egui window on top of it; the content area it paints stays empty until
//! `text.rs`/`hex.rs` (T132/T133).

pub mod source;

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
        }
    }

    /// Applies one [`ViewerAction`]. Only `ToggleMode` does anything for now
    /// (F36: "F2 switches it to Hex mode ... and back") - every movement
    /// action is a no-op until T132/T133 give `Viewer` the state (`top`/
    /// `layout`) they move, and `Close` is handled by the caller (see this
    /// type's own doc comment), not here.
    pub fn apply(&mut self, action: ViewerAction) {
        match action {
            ViewerAction::ToggleMode => {
                self.mode = match self.mode {
                    ViewMode::Text => ViewMode::Hex,
                    ViewMode::Hex => ViewMode::Text,
                };
            }
            ViewerAction::Close
            | ViewerAction::LineUp
            | ViewerAction::LineDown
            | ViewerAction::PageUp
            | ViewerAction::PageDown
            | ViewerAction::Top
            | ViewerAction::Bottom => {}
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

    /// T132/T133 give these real meaning; for now each is a no-op (`mode`
    /// stays put, nothing panics).
    #[test]
    fn movement_actions_are_no_ops_for_now() {
        for action in [
            ViewerAction::LineUp,
            ViewerAction::LineDown,
            ViewerAction::PageUp,
            ViewerAction::PageDown,
            ViewerAction::Top,
            ViewerAction::Bottom,
            ViewerAction::Close,
        ] {
            let mut viewer = viewer_over(b"hello");
            viewer.apply(action);
            assert_eq!(viewer.mode, ViewMode::Text);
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
}
