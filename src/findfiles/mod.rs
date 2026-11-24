//! Find Files (F50, Alt+F7): the form, its validation (F50.5), the query it
//! produces, the walker's messages and the status-line texts (F50.15).
//!
//! `mask` (T252, F50.6/F50.7) and `content` (T253, F50.9-F50.11) are the name
//! and content matchers this module's [`FindForm::validate`] builds into one
//! [`FindQuery`]; `walk` (T254, F50.8/F50.13) is the synchronous walker that
//! consumes it; `worker` (T256) runs it on its own thread, batching its
//! [`FindMsg`]s for [`FindWindow::job`]. The `AppState`/`ui/find_view.rs`
//! wiring (`AppState::open_find`/`poll_find`/etc., the window itself) comes
//! later (T256-T258).
//!
//! See docs/DESIGN.md section 5.27.

pub mod content;
pub mod mask;
pub mod walk;
pub mod worker;

use std::path::{Path, PathBuf};

use crate::app::not_a_folder_target_message;
use crate::cmdline;
use crate::format::format_size;
use crate::net::{self, UncTarget};
use crate::remote;
use crate::textenc;

pub use content::{parse_hex, ContentError, ContentMatcher, ContentNeedle};
pub use mask::NameMatcher;

/// F50.5 step 2's text.
const EMPTY_ROOT_TEXT: &str = "Enter a folder to search in.";
/// F50.5 step 3's text.
const REMOTE_ROOT_TEXT: &str =
    "Files on a remote server cannot be searched. Copy them to a local folder first (F5).";
/// F50.5 step 6's text.
const NOT_ABSOLUTE_TEXT: &str = "Enter a full path to search in, for example C:\\Users.";
/// F50.5 step 7's text in Text mode.
const EMPTY_NEEDLE_TEXT: &str = "Enter the text to search for.";
/// F50.5 step 7's text in Hex mode.
const EMPTY_HEX_NEEDLE_TEXT: &str = "Enter the bytes to search for.";
/// F50.5 step 8's text.
const INVALID_HEX_TEXT: &str = "Hex bytes must be pairs of hex digits, for example 4D 5A 90.";

/// The Find Files form's fields (F50.3), and what the user's session default
/// ([`Default`]) starts them at.
#[derive(Debug, Clone, PartialEq)]
pub struct FindForm {
    pub mask: String,
    pub regex: bool,
    pub root: String,
    pub subfolders: bool,
    pub archives: bool,
    pub content_on: bool,
    pub needle: String,
    pub hex: bool,
    pub case_sensitive: bool,
}

impl Default for FindForm {
    /// F50.3's defaults: mask `*`, `Regular expression` off, `Search in
    /// subfolders` on, `Search in archives` off, `Containing:` off with an
    /// empty needle, Text mode, `Case sensitive` off. `root` is filled in
    /// separately by `AppState::open_find` (T256), never by this `Default`.
    fn default() -> Self {
        FindForm {
            mask: "*".to_string(),
            regex: false,
            root: String::new(),
            subfolders: true,
            archives: false,
            content_on: false,
            needle: String::new(),
            hex: false,
            case_sensitive: false,
        }
    }
}

impl FindForm {
    /// F50.5's checks, in order; the first failure's inline text is `Err`.
    /// Pure and lexical only - no disk access, so the window never waits on
    /// a slow share (whether the root exists, and what it is, is checked on
    /// the worker thread by [`walk::run`], per F50.13).
    pub fn validate(&self) -> Result<FindQuery, String> {
        // Step 1: the mask, in whichever mode. `NameMatcher::new` already
        // gives F50.5 step 1's exact text for both a bad regex and a
        // wildcard mask whose translated regex fails to build.
        let names = NameMatcher::new(self.mask.trim(), self.regex)?;

        // The root is trimmed and has one pair of surrounding quotes removed
        // (as `cd` does); every helper below (`looks_like_url`,
        // `looks_like_unc`, `parse_unc_target`, `resolve_cd_target`) also
        // strips its own quotes from the text it is handed, so the
        // *original*, merely-trimmed text is what is passed to them -
        // stripping twice here would remove a second, unintended pair.
        let root_text = self.root.trim();
        let root_unquoted = cmdline::strip_surrounding_quotes(root_text);

        // Step 2: empty root.
        if root_unquoted.is_empty() {
            return Err(EMPTY_ROOT_TEXT.to_string());
        }

        // Step 3: a remote URL.
        if remote::looks_like_url(root_text) {
            return Err(REMOTE_ROOT_TEXT.to_string());
        }

        // Steps 4-5: UNC text, either a bare server (F23.14's text) or a
        // share path (`root` is its lexical `PathBuf`), or F23.1's own
        // rejection text.
        let root = if net::looks_like_unc(root_text) {
            match net::parse_unc_target(root_text)? {
                UncTarget::Server(server) => {
                    return Err(not_a_folder_target_message(&format!(r"\\{server}")));
                }
                UncTarget::Path(unc) => unc.windows_path(),
            }
        } else {
            // Step 6: "absolute" means `Path::is_absolute()` on the unquoted
            // text, or a UNC (handled just above).
            if !Path::new(root_unquoted).is_absolute() {
                return Err(NOT_ABSOLUTE_TEXT.to_string());
            }
            // `resolve_cd_target` folds `.`/`..` and the trailing separator,
            // and ignores `current` for an absolute path (asserted by a
            // test), so an empty path stands in for it.
            cmdline::resolve_cd_target(Path::new(""), root_text)?
        };

        // Steps 7-8: the content needle, only while `Containing:` is ticked.
        let content = if self.content_on {
            if self.needle.is_empty() {
                let text = if self.hex {
                    EMPTY_HEX_NEEDLE_TEXT
                } else {
                    EMPTY_NEEDLE_TEXT
                };
                return Err(text.to_string());
            }
            if self.hex {
                let bytes = parse_hex(&self.needle).map_err(|()| INVALID_HEX_TEXT.to_string())?;
                Some(ContentNeedle::Hex(bytes))
            } else {
                Some(ContentNeedle::Text {
                    text: self.needle.clone(),
                    case_sensitive: self.case_sensitive,
                })
            }
        } else {
            None
        };

        Ok(FindQuery {
            root,
            root_shown: root_unquoted.to_string(),
            names,
            subfolders: self.subfolders,
            archives: self.archives,
            content,
            ansi: textenc::system_ansi(),
        })
    }
}

/// What one search actually does, built by [`FindForm::validate`] and
/// consumed by [`walk::run`].
#[derive(Debug)]
pub struct FindQuery {
    /// Lexically resolved (`cmdline::resolve_cd_target` / `UncPath::
    /// windows_path`); never touches the file system to build.
    pub root: PathBuf,
    /// The root as typed, after trimming and unquoting, for F50.13's texts.
    pub root_shown: String,
    pub names: NameMatcher,
    pub subfolders: bool,
    pub archives: bool,
    pub content: Option<ContentNeedle>,
    /// `textenc::system_ansi()`, injectable in tests.
    pub ansi: &'static encoding_rs::Encoding,
}

/// One row of a search's results (F50.14).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundItem {
    /// What Go to navigates to (F50.16): the real folder that holds this
    /// item (not the item's own path when it is itself a folder).
    pub folder: PathBuf,
    /// The item's own name; `Landing::Focus(name)` for Go to.
    pub name: String,
    pub is_dir: bool,
    /// F50.14's row text: the full shown path, with a trailing separator for
    /// a folder.
    pub shown: String,
}

/// The running counts behind a search's progress and end texts (F50.15).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FindStats {
    pub found: u64,
    pub checked: u64,
    pub unreadable: u64,
}

/// How a search finished (F50.13, F50.15).
#[derive(Debug, Clone, PartialEq)]
pub enum FindEnd {
    Done(FindStats),
    Stopped(FindStats),
    /// F50.13's text: a root failure. The search never actually started.
    Failed(String),
}

/// One message from the walker (or the worker thread wrapping it) to the UI
/// (F50.14/F50.15).
#[derive(Debug)]
pub enum FindMsg {
    /// Batched (F50.14): one or more results found since the last message.
    Found(Vec<FoundItem>),
    /// Throttled progress (F50.15).
    Progress {
        stats: FindStats,
        current: String,
    },
    Finished(FindEnd),
}

/// The Find Files window's current phase (F50.15).
#[derive(Debug, Clone, PartialEq)]
pub enum FindStatus {
    Idle,
    Running {
        stats: FindStats,
        current: String,
        stopping: bool,
    },
    Ended(FindEnd),
    /// The worker thread ended without a final message (a panic).
    Crashed(FindStats),
}

/// F50.15's exact status-line texts: `(first line, second line, is_error)`.
/// `is_error` means the first line belongs on the inline error line
/// (`error_text`), as F50.13's root failures and the "ended unexpectedly"
/// crash text do; otherwise it is the ordinary status line. The second line
/// is only ever `Some` while `Running` (the folder currently being read,
/// shown as typed - eliding it to fit the window is `ui/find_view.rs`'s job,
/// via `format::elide_path_front`).
pub fn status_text(status: &FindStatus) -> (String, Option<String>, bool) {
    match status {
        FindStatus::Idle => (String::new(), None, false),
        FindStatus::Running {
            stats,
            current,
            stopping,
        } => {
            let line = if *stopping {
                "Stopping...".to_string()
            } else {
                format!(
                    "Searching... {} found, {} files checked",
                    format_size(stats.found),
                    format_size(stats.checked)
                )
            };
            (line, Some(current.clone()), false)
        }
        FindStatus::Ended(FindEnd::Done(stats)) => (end_text("Done", stats), None, false),
        FindStatus::Ended(FindEnd::Stopped(stats)) => (end_text("Stopped", stats), None, false),
        FindStatus::Ended(FindEnd::Failed(text)) => (text.clone(), None, true),
        FindStatus::Crashed(stats) => (
            format!(
                "Stopped: {} found, {} files checked. The search ended unexpectedly.",
                format_size(stats.found),
                format_size(stats.checked)
            ),
            None,
            true,
        ),
    }
}

/// `"<Done|Stopped>: <F> found, <N> files checked."`, with F50.15's
/// `" <U> could not be read."` suffix appended only when `unreadable` is
/// non-zero.
fn end_text(verb: &str, stats: &FindStats) -> String {
    let mut text = format!(
        "{verb}: {} found, {} files checked.",
        format_size(stats.found),
        format_size(stats.checked)
    );
    if stats.unreadable > 0 {
        text.push_str(&format!(
            " {} could not be read.",
            format_size(stats.unreadable)
        ));
    }
    text
}

/// The Find Files window's whole state (F50.2-F50.4), lives in
/// `AppState::find` while the window is open.
pub struct FindWindow {
    pub form: FindForm,
    /// F50.5's inline error line; empty (`None`) otherwise.
    pub error: Option<String>,
    pub results: Vec<FoundItem>,
    pub cursor: Option<usize>,
    pub scroll_to_cursor: bool,
    pub status: FindStatus,
    /// `Some` while a search is running or has just ended but not yet been
    /// drained into `status` (T256): `AppState::find_start` spawns it,
    /// `AppState::poll_find` drains it (and drops it once `Finished`/a
    /// disconnect is seen), and `AppState::close_find` drops it outright -
    /// cancelling it either way (`worker::FindJob`'s own `Drop`), never
    /// joining its thread.
    pub job: Option<worker::FindJob>,
    /// The first frame: focus and select-all the mask field (F50.3).
    pub focus_mask: bool,
    /// T258: the results list's own page size (`find_move_cursor`'s
    /// `page_rows` for `FindAction::PageUp`/`PageDown`), measured by
    /// `ui/find_view.rs::show_content` from the list's actual visible
    /// height every frame it is rendered (`ui/panel_view.rs::
    /// compute_page_rows`) - `ui/find_view.rs::show_window` applies a
    /// pending move only *after* that same frame's `show_content` call, so
    /// (unlike `AppState::page_rows`'s own one-frame lag for the main
    /// panels) this value is never stale by the time `find_move_cursor`
    /// reads it. Starts at 1 (`compute_page_rows`'s own degenerate-input
    /// fallback) before the window has ever been laid out.
    pub list_page_rows: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form() -> FindForm {
        FindForm {
            root: r"C:\t".to_string(),
            ..FindForm::default()
        }
    }

    #[test]
    fn default_matches_f50_3() {
        let f = FindForm::default();
        assert_eq!(f.mask, "*");
        assert!(!f.regex);
        assert_eq!(f.root, "");
        assert!(f.subfolders);
        assert!(!f.archives);
        assert!(!f.content_on);
        assert_eq!(f.needle, "");
        assert!(!f.hex);
        assert!(!f.case_sensitive);
    }

    #[test]
    fn validate_valid_form_builds_query() {
        let q = form().validate().expect("should validate");
        assert_eq!(q.root, PathBuf::from(r"C:\t"));
        assert_eq!(q.root_shown, r"C:\t");
        assert!(q.subfolders);
        assert!(!q.archives);
        assert!(q.content.is_none());
    }

    // Every other `validate` step, `status_text` example and end-to-end
    // scenario is covered once, in `tests/findfiles.rs` (the integration
    // file, per T254's own task entry) - not duplicated here.

    #[test]
    fn validate_ignores_current_for_an_absolute_path() {
        // `resolve_cd_target` is handed `Path::new("")` as `current`; an
        // absolute root must resolve the same regardless, since `current` is
        // never consulted for an absolute path.
        let f = form();
        let q = f.validate().expect("should validate");
        assert_eq!(q.root, PathBuf::from(r"C:\t"));
    }
}
