//! `AppState`: the egui-free application state (two panels, which one is
//! active, the current modal dialog, if any, and the job queue/operations
//! strip state) plus `dispatch`, which turns a [`Command`] into the
//! corresponding change (F1.8-F1.10, F1.12).
//!
//! This module intentionally has no `egui` dependency, so it can be
//! unit-tested without a window (DESIGN.md section 5, T6). `Command::MkDir`
//! is wired to `Dialog::MkDir` (T11, F2), `Command::Copy`/`Command::Move` are
//! both wired to `Dialog::Transfer` (T16, F3.1-F3.4; T18, F4.1-F4.2), and
//! `Command::Delete` is wired to `Dialog::ConfirmDelete` (T20, F5.1-F5.5).
//!
//! T258/F50.4 is the one deliberate exception: `AppState::find_move_cursor`
//! takes `ui::keys::FindAction`, per DESIGN.md 5.27's own interface sketch -
//! a plain data enum with no `egui::Context`/window of its own, so this is
//! still unit-tested the same way, with no real window ever created.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::archive::extract::extract_job;
use crate::archive::temp::TempFiles;
use crate::archive::worker::{self as archive_worker, ArchiveJob, ArchiveOutcome, ArchiveResult};
use crate::archive::{
    archive_candidates, copy_into_message, format_of_name, nested_message, read_only_message,
    ArchiveIndex, ExtractItem, InnerError, COMPARE_IN_ARCHIVE_ERROR,
};
use crate::cmdline::{self, CommandLine};
use crate::command::Command;
use crate::compare::Compare;
use crate::connecting::{
    ConnectLine, ConnectLogEvent, ConnectReporter, CONNECTING_VIEW_DELAY, MAX_LOG_LINES,
};
use crate::dnd::{drag_out_items, plan_drop, DragError, DragOut, DropPlan};
use crate::findfiles::worker::FindJob;
use crate::findfiles::{FindForm, FindMsg, FindStats, FindStatus, FindWindow};
use crate::fs::volume::{LabelLookup, VolumeLabels};
use crate::fs::{is_root, list_drives, read_dir, Entry, EntryKind, ListError};
use crate::jobs::{ConflictChoice, JobEvent, JobId, JobOutcome, JobQueue, JobRun, Progress};
use crate::launch::{self, LaunchRequest, Launcher};
use crate::mask::NameMask;
use crate::net::worker::{self, NetFailure, NetJob, NetResult};
use crate::net::{
    join_server, looks_like_unc, net_error_message, no_shares_message, parse_unc, parse_unc_target,
    server_of_path, share_list_error_message, timeout_message, Credentials, Mount, Mounts,
    NetBackend, NetError, NoNetBackend, ShareName, UncPath, UncTarget, NET_TIMEOUT,
};
use crate::ops::copy::copy_job;
use crate::ops::delete::{delete_job, PermanentDelete, Trasher};
use crate::ops::mkdir::create_directory;
use crate::ops::mv::move_job;
use crate::ops::pack::{
    default_archive_name, pack_into_remote_message, pack_job, pack_ok_enabled, resolve_pack_target,
    PACK_REMOTE_SOURCE_ERROR,
};
use crate::ops::{
    is_same_or_within, normalize_lexically, resolve_destination, resolve_destination_with,
    validate, Destination, OpError, OpKind,
};
use crate::panel::{Landing, PanelState};
use crate::remote::edit::{self as remote_edit, EditEvent, EditWatch};
use crate::remote::secrets::{NoSecretStore, SecretStore, UNSUPPORTED_MESSAGE};
use crate::remote::transfer::{
    copy_job as remote_copy_job, delete_job as remote_delete_job, move_job as remote_move_job,
    upload_job as remote_upload_job, EndpointRef, TransferDest,
};
use crate::remote::worker::{
    self as remote_worker, RemoteJob, RemoteOutcome, RemoteResult, WorkerContext,
};
use crate::remote::{
    connect_error_message, folder_error_message as remote_folder_error_message, looks_like_url,
    not_open_message, parse_url, redact_urls, remote_archive_message, resolve_typed, to_entries,
    AuthInput, ConnectError, Endpoint, HostKeyInfo, KnownHosts, NoRemoteConnector, RemoteConnector,
    RemoteError, RemoteKind, RemoteLoc, RemoteMeta, RemotePath, RemoteUrl, ServerKey, Sessions,
    SkipKind, Typed, UrlPath, COMPARE_REMOTE_ERROR,
};
use crate::search::{find, Matcher, SearchDir, SearchError};
use crate::settings::{
    self, bookmark_password_key, same_folder, Settings, SettingsError, SettingsLocation,
    WindowSettings,
};
use crate::shellmenu::{menu_items, ContextTarget, MenuOutcome, MenuRequest, ShellMenuError};
use crate::teardown;
use crate::theme::{OsTheme, ThemeColors, ThemeSel};
use crate::ui::keys::FindAction;
use crate::viewer::embed::{
    is_embeddable_name, EmbedSession, ExternalAppHost, HostError, HostWindow, LaunchedApp,
    NoAppHost,
};
use crate::viewer::Viewer;

/// Which panel is active. The active panel receives navigation/marking
/// commands and draws the cursor (F1.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

/// `AppState::on_close_requested`'s result (F17.1-F17.4, F17.8): `ui/mod.rs`
/// sends `egui::ViewportCommand::CancelClose` on `Wait` (a dialog now needs
/// answering, or already is), and does nothing at all on `Close` (F17.4: no
/// dialog was needed, or a previous frame already got a `Yes`) - eframe then
/// lets the window actually close.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseDecision {
    Close,
    Wait,
}

/// A modal, in-app dialog.
///
/// `Debug` is implemented by hand below, rather than derived: the
/// `Credentials` variant holds a `password` field that must never show up in
/// a log or a test failure message (F23.5's "the credentials are never
/// saved... not in any other file"), so its arm prints `"***"` instead,
/// exactly like [`Credentials`]'s own `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub enum Dialog {
    MkDir {
        text: String,
        error: Option<String>,
    },
    /// F3.1/F4.1's Copy/Move confirm dialog: `kind` picks the title/wording
    /// (`transfer_title`/`transfer_prompt`) and, on confirm, which job gets
    /// submitted; `sources` are the operation's targets (F1.13), fixed for
    /// the life of the dialog; `text` is the editable target field, live-
    /// bound the same way `MkDir`'s `text` is; `error` is set (F3.4/F4.2)
    /// when `resolve_destination`/`validate` reject what's currently in
    /// `text`, keeping the dialog open.
    Transfer {
        kind: OpKind,
        sources: Vec<PathBuf>,
        /// F41.9/T200 (review BLOCKER B2): the active panel's remote
        /// location, captured once when the dialog opened
        /// (`Command::Copy`/`Command::Move`) - `None` for a local/share
        /// active panel. A drop (`AppState::drop_files`) always sets this
        /// `None` too, even when it dropped onto a remote panel, since
        /// F39's dragged files are always real local paths (F41.15: rows
        /// inside a remote panel are never draggable, so a remote panel is
        /// never where `sources` themselves came from). `confirm_dialog`/
        /// `apply_transfer_check`/`confirm_remote_source_local_target` read
        /// this - never `self.active_panel().remote` - to decide whether
        /// `sources` are themselves remote, so a drop's local sources are
        /// never mistaken for already being on whatever server the drop
        /// landed on.
        source_remote: Option<RemoteLoc>,
        text: String,
        error: Option<String>,
        /// F41.9/T200 (review BLOCKER B3): `Some(id)` while a background
        /// `RemoteJob::CheckTarget` with that exact id
        /// (`TransferCheck::pending`'s own `id`) is in flight for *this*
        /// dialog - `None` otherwise. `AppState::apply_transfer_check` and
        /// `poll_transfer_check`'s timeout branch both check this id
        /// matches before touching the dialog at all, and
        /// `AppState::cancel_dialog`/`replace_dialog` both clear
        /// `self.transfer_check` outright - together, a check outlived by
        /// a cancelled-then-reopened (or replaced) dialog can never land on
        /// the wrong one. `ui/dialogs.rs` shows `Checking the target...`
        /// and disables both OK and the text field while this is `Some` -
        /// the same "OK disabled" rule every other field-gated dialog
        /// already follows for `confirm_dialog`.
        checking: Option<u64>,
    },
    /// F5.1's Yes/No/Cancel delete confirmation (T20): `sources` are the
    /// operation's targets (F1.13), fixed for the life of the dialog and
    /// used, on confirm, as `delete_job`'s sources. `message` is
    /// [`confirm_delete_message`]'s already-computed wording (F5.1's file/
    /// directory/several text), decided once by `AppState::dispatch`'s
    /// `Command::Delete` arm from the cursor/marked entry's already-known
    /// `EntryKind` - not recomputed every frame from the filesystem by
    /// `ui/dialogs.rs`, so a slow path can't stall the dialog's repaint and
    /// the wording can't flip mid-dialog if something changes on disk while
    /// it's open. Unlike `Dialog::Transfer`, there is no editable field and
    /// no error state - a delete's only failure mode (a per-item Recycle Bin
    /// error, F5.4) happens after the dialog has already closed, inside the
    /// job itself, and is reported through the operations strip like any
    /// other job error, not by keeping this dialog open. `permanent` (F23.7,
    /// Q89) is also decided once, by the same `Command::Delete` arm, from
    /// `mounts.is_network(&panel.path)`: `true` for a network folder (no
    /// Recycle Bin there), picking [`confirm_permanent_delete_message`] for
    /// `message` and `ops::delete::PermanentDelete` as `confirm_dialog`'s
    /// trasher instead of `trasher_factory()`'s. Local folders keep F5
    /// unchanged (`permanent: false`, [`confirm_delete_message`],
    /// `trasher_factory()`).
    ConfirmDelete {
        sources: Vec<PathBuf>,
        message: String,
        permanent: bool,
    },
    Error {
        message: String,
    },
    /// F17.2/F17.3's close confirmation (T41): opened by
    /// `AppState::on_close_requested` and closed by `confirm_dialog`/
    /// `cancel_dialog`, per DESIGN.md 5.4 "Close handling". `in_progress` is
    /// decided once, when the close is requested (F17.9 - it never changes
    /// while this dialog stays open, even if the job it refers to finishes
    /// in the meantime): `true` shows F17.2's always-ask wording with no
    /// "don't ask again" option, `false` shows F17.3's wording with one.
    /// `dont_ask` is the checkbox's live state (F17.6, meaningless and
    /// unread while `in_progress` is `true`) - `ui/dialogs.rs` binds it the
    /// same way a `Dialog::MkDir`/`Dialog::Transfer` text field binds live to
    /// `text`.
    ConfirmExit {
        in_progress: bool,
        dont_ask: bool,
    },
    /// F23.5's "Connect to server" dialog, opened by `poll_net` when a share
    /// *being opened* (an `Open` job, not a `List` inside one already open,
    /// Q86) refuses access, or (F23.14) when a server refuses to list its
    /// shares: `side`/`target` are the panel and what the retry
    /// (`confirm_dialog`) reopens - `AppState::start_open` for
    /// `UncTarget::Path`, `AppState::start_share_list` for
    /// `UncTarget::Server`. `user` is live-bound to the `User name:` field
    /// the same way `Dialog::MkDir`'s `text` is - prefilled with the user
    /// name just tried, or this session's user for that server, or empty
    /// (5.9 "Credentials"). `password` is likewise live-bound to
    /// `Password:`, never prefilled. `error` is `Some` only after a retry
    /// that used credentials was refused again (F23.5's "The user name or
    /// password was not accepted..." line) - `None` the first time the
    /// dialog opens for a share/server.
    Credentials {
        side: Side,
        target: UncTarget,
        user: String,
        password: String,
        error: Option<String>,
    },
    /// F41.5's "Connect to server" dialog, opened by `apply_remote_result`
    /// when a non-silent `RemoteOpen`/`RemoteList` request's connect (or
    /// reconnect) fails with `ConnectError::NeedsCredentials`/`AuthFailed`,
    /// or by `open_url`/`open_typed_path` directly when no user name or
    /// password can be found at all without contacting the server
    /// (`Credentials`'s own F23.5 parallel, built on the same
    /// `show_credentials`/`credentials_ok_enabled` machinery, rendered by
    /// `ui/dialogs.rs`, T198). `url` is the parsed target, kept so `confirm_dialog`
    /// can rebuild a fresh `ServerKey`/`RemoteJob::Open` from the typed user
    /// name, and so a Cancel truly loses nothing (F41.5: "the panel stays
    /// where it was, and no error is shown"). `server_addr` is F41.5's own
    /// text - the scheme and host, plus the port when it is not the
    /// default, never the user. `user`/`password` are live-bound to their
    /// fields exactly like `Credentials` above; `error` is F41.5's "The user
    /// name or password was not accepted" line, `Some` only after a retry
    /// that used credentials was refused again.
    RemoteCredentials {
        side: Side,
        url: RemoteUrl,
        server_addr: String,
        user: String,
        password: String,
        error: Option<String>,
    },
    /// F41.4's two "Unknown server"/"Warning: server key changed" dialogs,
    /// opened by `apply_remote_result` on `ConnectError::HostKeyUnknown`/
    /// `HostKeyChanged`, and rendered by `ui/dialogs.rs::show_host_key`
    /// (T198). `url`/`server` are what `confirm_dialog`'s Trust/Replace
    /// button reconnects with, once
    /// `known_hosts.trust` has stored the offered key.
    HostKey {
        side: Side,
        url: RemoteUrl,
        server: ServerKey,
        kind: HostKeyPrompt,
    },
    /// F45.3's Pack confirm dialog, opened by `Command::Pack`'s dispatch arm
    /// (F45.2 step 6): `sources` are the operation's targets (F1.13), fixed
    /// for the life of the dialog, as `Dialog::Transfer`'s own `sources`.
    /// `folder` is the *inactive* panel's real `path`, captured once when
    /// the dialog opened - `confirm_dialog`'s `Dialog::Pack` arm resolves
    /// the final target against this, never against whatever the inactive
    /// panel shows by the time OK is pressed (as `Dialog::Transfer` already
    /// captures `source_remote` once, rather than re-reading a panel that
    /// may have navigated elsewhere in the meantime). `folder_shown` is
    /// `folder`'s `display_path` (F23.6), used in the prompt and in every
    /// F45.5 error text. `name` is live-bound to the field, exactly as
    /// `Dialog::MkDir`'s `text` is. `level` is live-bound to the compression
    /// level combo (F45.3/F45.4), `0..=9`. `error` is F45.5's inline error
    /// line, set by `confirm_dialog` when `resolve_pack_target` rejects the
    /// current `name`, keeping the dialog open.
    Pack {
        sources: Vec<PathBuf>,
        folder: PathBuf,
        folder_shown: String,
        name: String,
        level: u8,
        error: Option<String>,
    },
    /// F49.3's Mark/Unmark dialog, opened by `Command::MarkGroup`/
    /// `Command::UnmarkGroup`'s dispatch arm after F49.2's share-list
    /// refusal. `mark` is `true` for Num+ (`Mark files`), `false` for Num-
    /// (`Unmark files`) - it picks the title/prompt wording and, on confirm,
    /// whether `PanelState::set_marks_matching` marks or unmarks. `text` is
    /// live-bound to the field, exactly as `Dialog::MkDir`'s `text` is,
    /// prefilled with `AppState::last_group_mask` (F49.7) when the dialog
    /// opens. There is no error field: the only invalid input (empty, or no
    /// mask left after `NameMask::parse`) just disables OK/keeps the dialog
    /// open (F49.4), exactly as `Dialog::MkDir`'s own empty-name rule does.
    MarkGroup {
        mark: bool,
        text: String,
    },
}

/// [`Dialog::HostKey`]'s two cases (F41.4): a server never seen before, or
/// one whose key no longer matches what was trusted last time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyPrompt {
    New(HostKeyInfo),
    Changed {
        trusted: HostKeyInfo,
        offered: HostKeyInfo,
    },
}

impl std::fmt::Debug for Dialog {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Dialog::MkDir { text, error } => f
                .debug_struct("MkDir")
                .field("text", text)
                .field("error", error)
                .finish(),
            Dialog::Transfer {
                kind,
                sources,
                source_remote,
                text,
                error,
                checking,
            } => f
                .debug_struct("Transfer")
                .field("kind", kind)
                .field("sources", sources)
                .field("source_remote", source_remote)
                .field("text", text)
                .field("error", error)
                .field("checking", checking)
                .finish(),
            Dialog::ConfirmDelete {
                sources,
                message,
                permanent,
            } => f
                .debug_struct("ConfirmDelete")
                .field("sources", sources)
                .field("message", message)
                .field("permanent", permanent)
                .finish(),
            Dialog::Error { message } => f.debug_struct("Error").field("message", message).finish(),
            Dialog::ConfirmExit {
                in_progress,
                dont_ask,
            } => f
                .debug_struct("ConfirmExit")
                .field("in_progress", in_progress)
                .field("dont_ask", dont_ask)
                .finish(),
            Dialog::Credentials {
                side,
                target,
                user,
                password: _,
                error,
            } => f
                .debug_struct("Credentials")
                .field("side", side)
                .field("target", target)
                .field("user", user)
                .field("password", &"***")
                .field("error", error)
                .finish(),
            // F41.23: a password must never appear in a `Debug` output -
            // `url`'s own `Debug` already redacts its (if any), so only this
            // dialog's own `password` field needs the same `"***"`
            // treatment `Credentials` gets above.
            Dialog::RemoteCredentials {
                side,
                url,
                server_addr,
                user,
                password: _,
                error,
            } => f
                .debug_struct("RemoteCredentials")
                .field("side", side)
                .field("url", url)
                .field("server_addr", server_addr)
                .field("user", user)
                .field("password", &"***")
                .field("error", error)
                .finish(),
            Dialog::HostKey {
                side,
                url,
                server,
                kind,
            } => f
                .debug_struct("HostKey")
                .field("side", side)
                .field("url", url)
                .field("server", server)
                .field("kind", kind)
                .finish(),
            // F45: no secret fields, so this arm is a plain field-by-field
            // print, same as `MkDir`/`ConfirmDelete` above - the hand-
            // written `Debug` only ever needs to *redact* something, never
            // to hide a whole variant.
            Dialog::Pack {
                sources,
                folder,
                folder_shown,
                name,
                level,
                error,
            } => f
                .debug_struct("Pack")
                .field("sources", sources)
                .field("folder", folder)
                .field("folder_shown", folder_shown)
                .field("name", name)
                .field("level", level)
                .field("error", error)
                .finish(),
            // F49: no secret fields either, so this arm is a plain
            // field-by-field print too, same as `Pack`'s above.
            Dialog::MarkGroup { mark, text } => f
                .debug_struct("MarkGroup")
                .field("mark", mark)
                .field("text", text)
                .finish(),
        }
    }
}

/// A working copy of [`Settings`] edited inside the Settings window
/// (`AppState::settings_window`, F6.3, moved out of [`Dialog`] by F10/T34
/// since Settings is no longer modal):
/// `AppState::confirm_settings`'s OK sequence (DESIGN.md section 5.2, as
/// changed by 5.4 "Settings OK (F10, F14)") applies it to
/// `AppState::settings`; `AppState::cancel_settings` just drops it, leaving
/// the current settings and everything on disk untouched. `selected`
/// is the Theme section's live combo selection (F9.3): it starts at
/// `settings.theme.active_sel()` when the dialog opens and is otherwise only
/// ever changed by the theme combo/`New`/`Delete` (T30) - it is deliberately
/// not derived from `settings.theme.active` on every read, so picking
/// `System` in the combo and then editing other, unrelated settings doesn't
/// lose that selection. `folder_text` (T31) is the F6.12 `Folder:` field's
/// live text: it starts at `settings_location.folder`'s display text (or
/// empty when there is no location, F6.9) when the dialog opens, and is
/// otherwise only ever changed by the text field itself - it is deliberately
/// a separate `String`, not derived from anything else in `AppState`, so it
/// can hold text that doesn't parse to a valid folder yet (F6.15 step 1) while
/// the user is still typing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsDraft {
    pub settings: Settings,
    pub selected: ThemeSel,
    pub folder_text: String,
    pub error: Option<String>,
    pub tab: SettingsTab,
}

/// The Settings window's tabs (F14.1/F14.2, T36): `General` (the
/// `Settings file` section, T31, plus the `On close` group added by T37),
/// `Panels` (the `Quick search` radio buttons, T23, plus the `Drive
/// selector` group added by T37), `Theme` (the theme editor,
/// T28-T30) and `Programs` (the F21.7/F22.7 groups, T65, appended after
/// `Theme` per Q76). `#[default] General` backs `SettingsDraft::tab`'s F14.3 reset -
/// every fresh `Command::OpenSettings` starts here, never on whichever tab a
/// previous session happened to leave selected (there is no previous
/// session: `settings_window` is dropped on Cancel/OK/close, F6.3). An
/// already-open window keeps its current tab (F10.3) simply by never
/// reconstructing its draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Panels,
    Theme,
    Programs,
}

/// The outcome of the most recent quick-search query change or
/// `QuickSearchNext`/`QuickSearchPrev` step (F8.3, F8.6): `ui/panel_view.rs`
/// (T27) uses this to pick the F8.6 suffix (` (no match)`/` (invalid
/// pattern)`) shown after the query on the F8.3 status line, or no suffix at
/// all for `Found`/`Empty`. `Empty` only ever happens for an empty query
/// (reachable only via `AppState::quick_search_backspace`, since opening the
/// search always starts with at least one typed character, F8.1) - unlike
/// `NoMatch`, it is not a search failure: an empty query trivially matches
/// everything, but `quick_search_apply` deliberately never runs `find` for
/// one (see its own doc comment), so it needs a status of its own rather
/// than reusing `Found`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchStatus {
    Empty,
    Found,
    NoMatch,
    InvalidPattern,
}

/// The active panel's in-progress quick search (F8): `AppState::search` is
/// `Some` exactly while the search is open. `query` is the typed text so far
/// (F8.2, never handled as commands while the search is open) and `status`
/// is [`SearchStatus`]'s most recent result (F8.6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickSearch {
    pub query: String,
    pub status: SearchStatus,
}

/// What kind of job is running/queued, its source items and, for copy/move,
/// where they are going (F3.6: "Queued: Copy N item(s)"; F15/F16's one-line
/// strip and Queue window need the actual paths, not just a count). Tracked
/// here, alongside each [`JobId`], rather than inside
/// `jobs::JobQueue`/[`JobEvent`] themselves, since `jobs.rs` deliberately
/// stays a generic job runner with no `OpKind` of its own (see its module
/// doc) - [`AppState::submit_job`] is the one place this is recorded, for
/// T16/T18/T20 to call once they actually submit copy/move/delete jobs.
/// `destination` is the resolved target (5.4 "Job metadata"): `None` for a
/// delete job (there is no destination - its target is always the Recycle
/// Bin), and for copy/move the literal path `resolve_destination` picked -
/// `Destination::IntoDir(d)` stored as `d`, `Destination::As(p)` as `p` -
/// which `ui/queue_view.rs`'s `to_line` (T40) will show as `To: <path>`. No
/// longer `Copy`, unlike most small state structs in this module: `sources`
/// (`Vec<PathBuf>`) and `destination` (`Option<PathBuf>`) aren't `Copy`
/// types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobMeta {
    pub kind: OpKind,
    pub sources: Vec<PathBuf>,
    pub destination: Option<PathBuf>,
}

impl JobMeta {
    /// The number of source items this job has (F3.6's "Copy N item(s)"),
    /// used wherever the old `item_count` field used to be read directly.
    pub fn item_count(&self) -> usize {
        self.sources.len()
    }
}

/// The job currently running (F3.6), with the latest progress reported for
/// it, if any has arrived yet - there is a short window between `Started`
/// and the first `Progress` event where this is still `None`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunningJob {
    pub id: JobId,
    pub meta: JobMeta,
    pub progress: Option<Progress>,
}

/// A conflict prompt (F3.8) currently shown in the operations strip,
/// waiting for one of `ui/ops_strip.rs`'s buttons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingConflict {
    pub id: JobId,
    pub dest: PathBuf,
}

/// F3.10: a clean (no-error) finish/cancel auto-hides from the strip after
/// about this long.
pub const FINISHED_SUMMARY_AUTO_HIDE: Duration = Duration::from_secs(3);

/// The most recently finished job's summary (F3.10): shown in the strip
/// until dismissed (`outcome.errors` non-empty - `ui/ops_strip.rs`'s
/// "Dismiss" button, via [`AppState::dismiss_finished_summary`]) or until
/// about [`FINISHED_SUMMARY_AUTO_HIDE`] after `finished_at` has passed (a
/// clean finish/cancel).
#[derive(Debug, Clone, PartialEq)]
pub struct FinishedSummary {
    pub kind: OpKind,
    pub outcome: JobOutcome,
    pub finished_at: Instant,
}

impl FinishedSummary {
    /// Whether this summary should still be shown at `now` (F3.10): an
    /// errored finish never expires on its own (only
    /// [`AppState::dismiss_finished_summary`] clears it); a clean
    /// finish/cancel expires [`FINISHED_SUMMARY_AUTO_HIDE`] after
    /// `finished_at`.
    pub fn is_expired(&self, now: Instant) -> bool {
        if !self.outcome.errors.is_empty() {
            return false;
        }
        now.saturating_duration_since(self.finished_at) >= FINISHED_SUMMARY_AUTO_HIDE
    }

    /// How long from `now` until this summary should auto-hide on its own,
    /// or `None` if it never will (it has errors, so only an explicit
    /// dismiss clears it) or it already has. `ui/mod.rs` uses this to call
    /// `egui::Context::request_repaint_after` so the strip actually
    /// disappears around the 3s mark instead of only on the next
    /// unrelated repaint (T7's startup-frame pattern for the same reason).
    pub fn time_until_expiry(&self, now: Instant) -> Option<Duration> {
        if !self.outcome.errors.is_empty() {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.finished_at);
        FINISHED_SUMMARY_AUTO_HIDE.checked_sub(elapsed)
    }
}

/// Everything `ui/ops_strip.rs` needs to render the bottom operations strip
/// (F3.6/F3.8/F3.10) - bundled into one field on `AppState` (mirroring how
/// [`Dialog`] bundles one dialog's own state), since all of it changes
/// together, driven entirely by [`AppState::on_job_events`].
#[derive(Debug, Default)]
pub struct OpsStripState {
    pub running: Option<RunningJob>,
    /// Jobs submitted but not yet started, in FIFO order (F3.12).
    pub queued: Vec<(JobId, JobMeta)>,
    pub conflict: Option<PendingConflict>,
    pub finished: Option<FinishedSummary>,
}

impl OpsStripState {
    /// Whether the strip has anything to show this frame (F3.6: "hidden
    /// when no jobs exist"). `now` only matters for a finished summary that
    /// has already auto-hidden (F3.10) - a running/queued job, or a pending
    /// conflict, always keeps the strip visible regardless of `now`.
    pub fn is_visible(&self, now: Instant) -> bool {
        self.running.is_some()
            || !self.queued.is_empty()
            || self.conflict.is_some()
            || self.finished.as_ref().is_some_and(|f| !f.is_expired(now))
    }
}

/// F20's drive menu (`AppState::drive_menu`): the popup list of local drives
/// opened from Alt+F1/Alt+F2 for `side`'s panel. `drives` is the list read
/// when the menu opened (F20.2), and `highlighted` indexes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveMenu {
    pub side: Side,
    pub drives: Vec<PathBuf>,
    pub highlighted: usize,
    /// F31: `labels[i]` is `drives[i]`'s cleaned volume label, if the lookup
    /// (`AppState::volume_labels`) already has an answer for it - `None`
    /// while pending, on failure, or when no lookup is installed (F31.8).
    /// Set by `AppState`'s `DriveMenu(side)` dispatch when the menu opens or
    /// moves to the other panel, and refreshed again by `poll_volume_labels`
    /// whenever a fresh answer arrives while the menu stays open.
    pub labels: Vec<Option<String>>,
    /// T122 (UX review finding 31): bumped once by every `DriveMenuUp`/
    /// `DriveMenuDown`/`DriveMenuHome`/`DriveMenuEnd` dispatch while this
    /// menu is open, even one that leaves `highlighted` unchanged because it
    /// was already at that edge of `drives`. `ui/panel_view.rs::
    /// drive_menu_popup` tracks `(highlighted, nav_generation)` instead of
    /// plain `highlighted` for its `highlight_changed` call, so a manual
    /// wheel scroll followed by such a keypress still re-scrolls the
    /// highlighted row into view - see finding 31's own write-up for why: a
    /// movement key that is a no-op *because* the highlight is already at
    /// that edge is still how a keyboard user says "show me where I am".
    pub nav_generation: u32,
}

/// F24's bookmark popup (`AppState::bookmark_menu`): `Some` exactly while it
/// is open over `side`'s panel, mirroring `DriveMenu`'s own shape (5.10). The
/// bookmark list itself lives only in `self.settings.bookmarks.paths` - this
/// struct holds no copy of it, only which entry is highlighted and the F24.7
/// save-error line (`None` until a save fails).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkMenu {
    pub side: Side,
    /// Meaningless while `self.settings.bookmarks.paths` is empty.
    pub highlighted: usize,
    pub error: Option<String>,
    /// T122 (UX review finding 31): see `DriveMenu::nav_generation`'s own
    /// doc comment - the same idea, bumped by `BookmarkUp`/`BookmarkDown`/
    /// `BookmarkHome`/`BookmarkEnd` instead, and read by
    /// `ui/panel_view.rs::bookmark_menu_popup`.
    pub nav_generation: u32,
}

/// F30's history popup (`AppState::history_menu`): `Some` exactly while it
/// is open, mirroring `DriveMenu`/`BookmarkMenu`'s own shape (5.17
/// "Dispatch": at most one of the three is ever open). The list itself
/// lives only in `self.settings.command_history.commands` - this struct
/// holds no copy of it, only which entry is highlighted and the text the
/// list was last filtered with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryMenu {
    /// Index into `settings.command_history.commands` of the highlighted
    /// entry. Always one of `history_matches()`, or `None` when nothing
    /// matches (F30.5).
    pub highlighted: Option<usize>,
    /// The `command_line` text the list was last filtered with (F30.5).
    /// `sync_history_filter` keeps this in step with `command_line` as the
    /// field is edited.
    pub query: String,
    /// T122 (UX review finding 31): see `DriveMenu::nav_generation`'s own
    /// doc comment - the same idea, bumped by `HistoryOlder`/`HistoryNewer`
    /// instead (even when `move_history_highlight` itself is a no-op because
    /// `highlighted` is already at that end of `history_matches()`), and
    /// read by `ui/command_line.rs::history_popup`.
    pub nav_generation: u32,
}

/// F23.2's editable path header (`AppState::path_edit`): `Some` exactly
/// while `side`'s path header is in edit mode, holding the field's current
/// text and whether this is the first frame since `begin_path_edit` opened
/// it (`ui/panel_view.rs::path_header_shown` consumes `focus_pending` to
/// give the field keyboard focus and select all of `text`; `ui/mod.rs`'s
/// write-back after that frame's `panel_view::show` calls then clears it
/// back to `false`, since the one-shot request is always spent after that
/// frame's render). Only one side can be in edit mode at a time, the same
/// "at most one" shape `Dialog`/`drive_menu` already have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathEdit {
    pub side: Side,
    pub text: String,
    pub focus_pending: bool,
    /// T123 (UX review Finding 32, mirroring Finding 9/T112): set by
    /// `ui/mod.rs::handle_path_edit_keyboard` when this frame's Enter is
    /// preceded, in the same input batch, by a text-field edit
    /// (`ui/mod.rs::is_text_field_edit_event`) - the field's own `TextEdit`
    /// (built later this same frame, in `ui/panel_view.rs`) is what applies
    /// that edit to `text`, so resolving Enter immediately would have
    /// `confirm_path_edit` read `text` as it stood *before* the edit, and
    /// close the field before `TextEdit` ever ran, permanently dropping it.
    /// The Enter is consumed but not acted on.
    ///
    /// T123 fix round 3 (UX review Finding 32, second follow-up; code
    /// review, same round): resolved at the very top of `ui/mod.rs::
    /// handle_keyboard`, unconditionally, before that frame's own branch
    /// dispatch (and so before `handle_path_edit_keyboard` itself, if that
    /// is even the branch this frame takes) ever runs - mirroring
    /// `AppState::command_line_pending_enter`'s own resolution, right next
    /// to it, for the same reason (see that field's own doc comment for the
    /// bug this fixes). No separate defensive clearing is needed: this can
    /// only ever be set from inside `handle_path_edit_keyboard`'s own Enter
    /// arm, and is always resolved by the very next call to `handle_
    /// keyboard`, which is always exactly one frame later. `begin_path_edit`
    /// always starts a fresh edit with this `false`.
    pub enter_pending: bool,
}

/// The whole application's state: both panels, which one is active, the
/// current dialog (at most one at a time - all dialogs in this app are
/// modal), and the job queue/operations strip state.
pub struct AppState {
    pub left: PanelState,
    pub right: PanelState,
    pub active: Side,
    pub dialog: Option<Dialog>,
    pub jobs: JobQueue,
    pub ops: OpsStripState,
    pub page_rows: usize,
    /// The current (applied) settings (F6). `AppState::new`/
    /// `new_with_repaint` use `Settings::default()` (F6.10); `main.rs` is the
    /// only place that overwrites this from a real `settings::load_from`
    /// call (DESIGN.md section 5.2 "Settings file").
    pub settings: Settings,
    /// Where `self.settings` is saved to (F6.5), or `None` when there is
    /// nowhere to save (F6.9: `APPDATA` is unset). `AppState::new`/
    /// `new_with_repaint` leave this `None` - the same "safe default"
    /// pattern as `trasher_factory`/`NoTrasher` (see that field's doc
    /// comment), so a test can never read or overwrite the user's real
    /// settings or location file unless it deliberately sets this to a
    /// `tempfile` location. `main.rs` is the only place that builds a real
    /// one, from `SettingsLocation::in_app_dir(default_app_dir())`.
    pub settings_location: Option<SettingsLocation>,
    /// The OS's current light/dark preference (F9.2, F9.11), mirrored
    /// `egui`-free. `AppState::new`/`new_with_repaint` leave this `Unknown`
    /// (F9.2 treats that the same as `Light`); `ui/mod.rs` sets it from
    /// `ctx.system_theme()` every frame (T29), since it is only known once a
    /// frame starts (it must not be read in `main.rs`, DESIGN.md section
    /// 5.2 "Colours (F9)").
    pub os_theme: OsTheme,
    /// Builds a fresh `Box<dyn Trasher>` for each delete job (`delete_job`
    /// consumes ownership of one, so a factory - not a single stored value -
    /// is what lets more than one delete job ever be submitted). Defaults to
    /// [`NoTrasher`] (a zero-sized, stateless unit struct whose `trash()`
    /// always returns `Err`) in both [`AppState::new`]/
    /// [`AppState::new_with_repaint`] - **not** `SystemTrash`, per DESIGN.md's
    /// "Delete" rule ("`SystemTrash` is only used by `main.rs`" and "Tests
    /// must never send anything to the real Recycle Bin"). `main.rs` is the
    /// one place that overwrites this field with the real `SystemTrash`
    /// after construction. This makes the safety property hold even if a
    /// future test forgets to override the field before confirming a
    /// `Dialog::ConfirmDelete`: the delete job it submits would still run,
    /// but every item in it would fail with `NoTrasher`'s error (a loud,
    /// visible per-item job error), never touch the real Recycle Bin. Tests
    /// that actually want F5's delete to succeed (T20's own `tests/app.rs`
    /// cases) overwrite this field directly with a fake trasher before
    /// dispatching `Command::Delete`, the same way other tests set
    /// `state.dialog` directly.
    pub trasher_factory: Box<dyn Fn() -> Box<dyn Trasher>>,
    /// F7.4's shift-sweep state `s`: `None` when no sweep is currently in
    /// progress; `Some(s)` once the first Shift+movement of a held-Shift
    /// sequence has fixed `s` from the cursor row's mark state at that
    /// moment (`apply_select`). `end_shift_sweep` resets this to `None` -
    /// per DESIGN.md section 5.2's dispatch-order rule, `dispatch` calls it
    /// for every command that isn't one of the `Select*` ones, and
    /// `ui/mod.rs::handle_keyboard` calls it every frame Shift isn't held,
    /// so the *next* sweep always works `s` out fresh (F7.4's "the next
    /// sweep works out `s` again").
    shift_sweep: Option<bool>,
    /// F8's quick search: `Some` exactly while it is open, and always about
    /// the active panel (DESIGN.md 5.1: "always about the active panel") -
    /// switching panels closes it first (F8.11), so there is no separate
    /// `Side` to track here. `None` in `AppState::new`/`new_with_repaint`
    /// (no search open at start).
    pub search: Option<QuickSearch>,
    /// F10: `Some` exactly while the (non-modal) Settings window is open,
    /// holding the same draft `Dialog::Settings` used to hold before T34.
    /// Unlike `dialog`, this never blocks `dispatch` - F10.2's whole point is
    /// that the main window keeps working while Settings is open. Boxed
    /// since `AppState` is otherwise cheap to move around and `SettingsDraft`
    /// is not (T28's theme selection, T31's F6.12 folder field - see
    /// `SettingsDraft`'s own doc comment). `AppState::new`/
    /// `new_with_repaint` leave this `None`. Until T35 gives Settings a real
    /// separate OS window, `ui/mod.rs` renders this as a non-modal
    /// `egui::Window` floating inside the main window (F10.9).
    pub settings_window: Option<Box<SettingsDraft>>,
    /// F10.3: set by a second `Command::OpenSettings` while `settings_window`
    /// is already `Some`, asking the UI to bring the existing window to the
    /// front and focus it, instead of replacing its draft. `ui/mod.rs`
    /// (from T35) sends `ViewportCommand::Focus` and clears this back to
    /// `false`. `AppState::new`/`new_with_repaint` leave this `false`.
    pub settings_focus_request: bool,
    /// F10.6: errors that `confirm_settings` would show in `Dialog::Error`
    /// but couldn't because `dialog` was already occupied by another modal
    /// dialog, queued in the order they happened. `show_error` pushes here
    /// instead of opening `Dialog::Error` directly when `dialog` is already
    /// `Some`; `confirm_dialog`/`cancel_dialog` open the oldest one as soon
    /// as they leave `dialog == None` (DESIGN.md 5.4 "Errors from windows").
    /// Private: `show_error` is the only way to push to it, so every queued
    /// error is guaranteed to have gone through the same "open now or queue"
    /// decision.
    pending_errors: VecDeque<String>,
    /// F18's cached drive list, used by `ui/panel_view.rs`'s buttons mode
    /// (F18.2) - unlike the combo box (F1.15), which still lists drives
    /// lazily and caches them only for as long as its popup stays open
    /// (DESIGN.md 5.4 "Drive list"), buttons mode has no popup to gate a
    /// probe on, so `ui/mod.rs` refreshes this explicitly (`refresh_drives`)
    /// at the few points F18.5 calls for, and `select_drive` refreshes it
    /// again whenever a navigation actually fails. Empty from `new`/
    /// `new_with_repaint` until the first refresh.
    pub drives: Vec<PathBuf>,
    /// F18.5's and F20.2's probe of the local drive list, behind a plain
    /// function pointer so tests can substitute a fake list (`refresh_drives`
    /// calls it). Defaults to `crate::fs::list_drives`.
    pub list_drives_fn: fn() -> Vec<PathBuf>,
    /// F20: `Some` exactly while a drive menu is open (at most one at a
    /// time). `AppState::new`/`new_with_repaint` leave this `None`.
    pub drive_menu: Option<DriveMenu>,
    /// F31's volume-label cache (5.18 "Volume labels"): `VolumeLabels::
    /// disabled()` in `AppState::new`/`new_with_repaint` (F31.8), so every
    /// test and every non-Windows build reads no label; `main.rs` installs
    /// the real Windows lookup via `set_volume_label_lookup`.
    pub volume_labels: VolumeLabels,
    /// F24: `Some` exactly while the bookmark popup is open. At most one of
    /// `drive_menu` and this is ever `Some` (5.10 "Dispatch": each closes the
    /// other). `AppState::new`/`new_with_repaint` leave this `None`.
    pub bookmark_menu: Option<BookmarkMenu>,
    /// F30: `Some` exactly while the history popup is open. At most one of
    /// `drive_menu`, `bookmark_menu` and this is ever `Some` (5.17
    /// "Dispatch": each closes the other two). `AppState::new`/
    /// `new_with_repaint` leave this `None`.
    pub history_menu: Option<HistoryMenu>,
    /// F16.1: `true` while the Queue window should be showing. Unlike
    /// `settings_window` there is no separate draft to hold - F16.2-F16.5's
    /// whole content is read straight from `self.ops`/`self.jobs`, so a
    /// plain flag (mirroring `settings_focus_request`'s own shape) is all
    /// this needs. `ui/queue_view.rs::show_window` (T40) shows/hides the
    /// real viewport from this flag exactly the way
    /// `ui/settings_view.rs::show_window` does from `settings_window`.
    pub queue_window: bool,
    /// F16.1: set by a second [`AppState::open_queue_window`] call while
    /// `queue_window` is already `true`, asking the UI to bring the existing
    /// window to the front and focus it (there is at most one Queue window).
    /// `ui/queue_view.rs::show_window` sends `ViewportCommand::Focus` and
    /// clears this back to `false`, mirroring `settings_focus_request`
    /// (F10.3). `AppState::new`/`new_with_repaint` leave this `false`.
    pub queue_focus_request: bool,
    /// F44.3: `true` while the (non-modal) Keyboard shortcuts window should
    /// be showing. Like `queue_window` there is no separate draft to hold -
    /// the window only ever renders the static `ui/key_help.rs::KEY_HELP`
    /// table (T218), so a plain flag is all this needs.
    /// `ui/key_help_view.rs::show_window` (T219) shows/hides the real
    /// viewport from this flag exactly the way `ui/queue_view.rs::
    /// show_window` does from `queue_window`. `AppState::new`/
    /// `new_with_repaint` leave this `false`.
    pub key_help_window: bool,
    /// F44.1: set by a second [`AppState::open_key_help`] call while
    /// `key_help_window` is already `true`, asking the UI to bring the
    /// existing window to the front and focus it (there is at most one
    /// Keyboard shortcuts window). `ui/key_help_view.rs::show_window` (T219)
    /// sends `ViewportCommand::Focus` and clears this back to `false`,
    /// mirroring `queue_focus_request`/`settings_focus_request`.
    /// `AppState::new`/`new_with_repaint` leave this `false`.
    pub key_help_focus_request: bool,
    /// F36 (T131): every currently open viewer window, each a separate OS
    /// window (`ui/viewer_view.rs::show_windows`, mirroring `settings_window`/
    /// `queue_window` above), in no particular order - unlike Settings/Queue,
    /// any number of these can be open at once, several on the same file
    /// included (F36.4). `open_internal_viewer` is the only place that pushes
    /// one; [`AppState::close_viewer`] is the only place that removes one.
    /// `AppState::new`/`new_with_repaint` leave this empty.
    pub viewers: Vec<Viewer>,
    /// The id the next viewer window gets (`open_internal_viewer`), never
    /// reused - the same "ever-increasing, never-reused id" shape
    /// `net_next_id` already has, so a closed viewer's id can never be
    /// confused with a later one's. `AppState::new`/`new_with_repaint` start
    /// this at 1.
    next_viewer_id: u64,
    /// F42 (T212, 5.22): launches a file's default application and manages
    /// its reparented window. `AppState::new`/`new_with_repaint` install
    /// [`NoAppHost`] (F42.11): its `supported()` is `false`, so
    /// `open_internal_viewer`/`open_internal_viewer_shown` never start an
    /// embedded viewer in a test that does not install a fake host, and F3
    /// behaves exactly as F36. Only `main.rs` (T214) installs the real
    /// `Win32AppHost`.
    pub app_host: Arc<dyn ExternalAppHost>,
    /// Where the background `host.launch` thread (`AppState::embed_host_
    /// window`) sends its result - `(viewer id, launch result)`, mirroring
    /// `edit_tx`/`edit_rx`'s own shape (5.22 "Launching"). `AppState::
    /// poll_embeds` drains this. A result for a viewer id no longer in
    /// `self.viewers` (closed before the launch finished) is dropped there
    /// without ever touching `app_host` - see that method's own doc comment.
    embed_tx: Sender<(u64, Result<LaunchedApp, HostError>)>,
    embed_rx: Receiver<(u64, Result<LaunchedApp, HostError>)>,
    /// T186 (F40.8, Q208): allocates the temporary files an archive member's
    /// View/Open unpacks into (`start_unpack`). `new`/`new_with_repaint`
    /// default this to the real process-wide `archive::temp::session_dir()`
    /// (harmless to construct - it only stores a path, never touches disk on
    /// its own), the same "real-but-safe default" shape `net_timeout` already
    /// has; a test that actually drives an Unpack to completion overwrites
    /// this with its own tempdir root first, for isolation, the same way a
    /// test overwrites `launcher`/`trasher_factory`.
    pub temp_files: TempFiles,
    /// F37 (T155): every currently open compare window, each a separate OS
    /// window (`ui/compare_view.rs::show_windows`), mirroring `viewers`
    /// above - any number can be open at once, several on the same pair of
    /// files included (F37.1: "Shift+F2 twice gives two windows").
    /// `open_compare` is the only place that pushes one; [`AppState::
    /// close_compare`] is the only place that removes one. `AppState::new`/
    /// `new_with_repaint` leave this empty.
    pub compares: Vec<Compare>,
    /// The id the next compare window gets (`open_compare`), never reused -
    /// `next_viewer_id`'s own shape. `AppState::new`/`new_with_repaint`
    /// start this at 1.
    next_compare_id: u64,
    /// F17: `true` once the app's exit has actually been approved - by
    /// `Dialog::ConfirmExit`'s Yes (`confirm_dialog`) or by
    /// `on_close_requested` finding nothing to ask about at all (F17.4).
    /// `ui/mod.rs` sends `egui::ViewportCommand::Close` the frame this
    /// becomes `true` outside of a live close request (5.4 "Close handling"
    /// step 5); the next frame's close request then sees this already `true`
    /// and returns `CloseDecision::Close` at once, letting eframe close the
    /// window. `AppState::new`/`new_with_repaint` leave this `false`.
    pub exit_approved: bool,
    /// F12's command line text, edited in place by `ui/command_line.rs`'s
    /// `TextEdit` the same way a `Dialog`'s own field is (see
    /// `ui/dialogs.rs`'s module doc comment) - unlike a dialog's text, this
    /// lives directly on `AppState` since the command line is always visible
    /// (F12.1), not gated behind `dialog`. `ui/mod.rs::handle_keyboard`
    /// appends to it when a plain character starts it (F12.2) and clears it
    /// on Esc (F12.4); `run_command_line` clears it on success (F12.7, F21.5)
    /// or `cd` alone (F12.5) and leaves it as-is on any error (F12.8, F21.6).
    /// `AppState::new`/`new_with_repaint` leave this empty.
    pub command_line: String,
    /// T123 (UX review Finding 32, mirroring Finding 9/T112): set by
    /// `ui/mod.rs::handle_command_line_keyboard` when this frame's Enter is
    /// preceded, in the same input batch, by a text-field edit
    /// (`ui/mod.rs::is_text_field_edit_event`) - `ui/command_line.rs`'s own
    /// `TextEdit` is what applies that edit to `command_line`, only once it
    /// is built later this same frame, so resolving Enter immediately would
    /// run `run_command_line` against `command_line` as it stood *before*
    /// the edit. The Enter is consumed but not acted on.
    ///
    /// T148 (F12, UX review Finding 47): also set by `ui/mod.rs::handle_
    /// panel_keyboard` itself, for a same-batch Enter (no modifiers) that
    /// follows the very character which just started the command line
    /// (F12.2) - that frame's own `TextEdit` doesn't exist at all yet (it is
    /// only built once `handle_panel_keyboard` returns), so its eventual
    /// Enter handling would otherwise only surrender the focus it was just
    /// given, never run anything, silently swallowing a scripted/fast-typed
    /// `[<command>, Enter]` sent while a panel had focus.
    ///
    /// T148 fix (code review MAJOR): `handle_panel_keyboard` also drops
    /// every event still left in the same batch once it sets this, the same
    /// way `handle_command_line_keyboard`'s own `after_deferred_enter` (T123
    /// fix round 3) already does - otherwise those later events still
    /// reached this frame's newly-built `TextEdit` (e.g. `[c, d, Enter, x]`
    /// left the field reading `cdx`, so the deferred Enter ran `cdx` next
    /// frame rather than the `cd` actually typed before it; two Enters in
    /// one batch collapsed into this single flag and ran the wrong command
    /// entirely).
    ///
    /// Unlike `pending_dialog_enter`, this never needs to defer for a Tab or
    /// other focus move too: Tab has an explicit, self-contained meaning
    /// here (`Command::SwitchPanel`, mapped and dispatched directly by
    /// `handle_command_line_keyboard` itself, not routed through egui's own
    /// focus-move bookkeeping), so a value that only ever needs to live for
    /// exactly one frame is enough; there is no wrap-around case to give a
    /// second frame to.
    ///
    /// T149 (F12, UX review Finding 48): `bool` until here, now
    /// `Option<Side>` - both setters (`handle_command_line_keyboard`'s Enter
    /// arm and `handle_panel_keyboard`'s `command_line_started` arm above)
    /// record `Some(state.active)` at the moment the Enter is deferred,
    /// instead of just `true`. T123 dropped every later *keyboard* event once
    /// an Enter is deferred specifically so none of them could switch
    /// `state.active` (or the active panel's folder) before the deferred
    /// command runs next frame, against whatever `state.active` reads
    /// *then*. A mouse click, though, isn't one of the dropped `input.
    /// events`: egui builds `input.pointer`'s clicked-this-frame state
    /// separately, in its own `begin_pass`, so a click on the other panel
    /// later in the very same batch as `[Text, Enter, click on the other
    /// panel]` still switches `state.active` this frame, after the Enter
    /// above has already deferred, and the old plain `true` remembered
    /// nothing about which side that was. Recording the side right here
    /// instead, at defer time (before `ui/panel_view.rs`'s click handling
    /// runs later this same frame), and resolving the deferred command
    /// against that recorded side (`ui/mod.rs::handle_keyboard`'s own
    /// resolution, `run_command_line` taking that side as a parameter rather
    /// than reading `self.active`) closes this last route (keyboard or
    /// mouse) at once, rather than trying to extend the same
    /// drop-every-later-event approach to cover pointer input too.
    ///
    /// T123 fix round 2 (UX review Finding 32 follow-up, live-confirmed): a
    /// first version of this resolved the deferred Enter only from inside
    /// the very next call to `handle_command_line_keyboard`, with `ui/
    /// mod.rs::handle_keyboard` clearing the flag defensively on every frame
    /// whose dispatch did *not* end up calling that function at all (a drive
    /// menu/bookmark popup/path edit taking priority that frame, or the
    /// command line losing focus with the history popup also closed). That
    /// defensive clear is exactly what silently dropped the command whenever
    /// the very same input batch that deferred the Enter also opened a
    /// popup: the next frame's dispatch then favoured the open popup over
    /// the command line, so `handle_command_line_keyboard` never ran, and
    /// the clear wiped the flag before anything ever resolved it.
    ///
    /// `ui/mod.rs::handle_keyboard` now instead resolves a pending Enter
    /// unconditionally, every frame, at its own very top - before its
    /// dialog-open check and its branch-dispatch chain ever run, so no
    /// branch taken instead of `handle_command_line_keyboard` can prevent
    /// it. This is always safe: a pending Enter is always exactly one frame
    /// old (set, if at all, only by the immediately-preceding call to
    /// `handle_keyboard`), and `ui/command_line.rs`'s `TextEdit` always
    /// applies that frame's own text-field edit (while building that same
    /// frame's `Ui`, after `handle_keyboard` returns) before `handle_
    /// keyboard` is ever called again - so resolving it here can never run
    /// against text edited any later than the keystroke that deferred it,
    /// and no separate defensive clearing is needed any more. `AppState::
    /// new`/`new_with_repaint` leave this `None`.
    pub command_line_pending_enter: Option<Side>,
    /// T168 (F12, UX review Finding 56): events that followed a deferred
    /// command-line or path-edit Enter in the very same input batch -
    /// `handle_command_line_keyboard`'s and `handle_path_edit_keyboard`'s own
    /// `after_deferred_enter` guards, and `handle_panel_keyboard`'s T148
    /// equivalent for a same-batch Enter that follows the character which
    /// just started the command line - used to drop every one of those
    /// trailing events outright, rather than leave them for a `TextEdit`
    /// that either isn't live yet this frame (`handle_panel_keyboard`) or
    /// would otherwise apply them against text one edit too stale
    /// (`handle_command_line_keyboard`/`handle_path_edit_keyboard`, T123).
    /// Queued here instead, and replayed at the very front of the next
    /// frame's `egui::RawInput` by `CommanderApp::raw_input_hook` (`ui/
    /// mod.rs::apply_deferred_post_enter_replay`), the same pattern
    /// `deferred_dialog_focus_move_events` already uses: that hook runs
    /// before `egui::Context::begin_pass`, so by the time `handle_keyboard`
    /// reads this frame's events, the replayed ones are indistinguishable
    /// from this frame's own. `handle_keyboard`'s own unconditional,
    /// top-of-frame resolution of `command_line_pending_enter`/`PathEdit::
    /// enter_pending` (above/`AppState::path_edit`) always runs first, before
    /// the branch-dispatch chain that then sees these replayed events -
    /// exactly "after the top-of-frame resolution of the pending Enter", as
    /// the event that deferred the Enter no longer needs these to be held
    /// back for.
    ///
    /// Every event that reaches this queue is one of three retain closures'
    /// own `event.clone()` - `egui::Event` is cheap to clone (no original is
    /// ever read again once queued, so cloning rather than restructuring the
    /// retain loop to move it is simplest). Each of the three call sites
    /// also requests a repaint whenever it actually queues something, the
    /// same "the next frame must not wait for unrelated input" reason
    /// `defer_repaint` already requests one for the deferred Enter itself.
    ///
    /// Only ever holds events meant for the *immediately following* call,
    /// the same one-shot shape `deferred_dialog_focus_move_events` has -
    /// `apply_deferred_post_enter_replay` always drains it completely on
    /// every call, whether or not it was empty. `AppState::new`/`new_with_
    /// repaint` leave this empty.
    pub deferred_post_enter_events: Vec<egui::Event>,
    /// T168 fix round 1 (UX review MINOR, Finding 56 follow-up): how many
    /// events `ui/mod.rs::apply_deferred_post_enter_replay` actually spliced
    /// onto the very front of this frame's `egui::RawInput`, if any - `0`
    /// whenever nothing was replayed this frame (including when the queue
    /// was cleared instead of spliced, because a dialog was already open at
    /// hook time; see `deferred_post_enter_events`'s own doc comment).
    ///
    /// Read, and always cleared (one-shot), by `ui/mod.rs::handle_keyboard`'s
    /// own top-of-frame resolution of `command_line_pending_enter`/`PathEdit::
    /// enter_pending` - covers every timing distinct from the hook-time check
    /// above (a dialog already open when the hook ran): a dialog that opens
    /// *during* that very resolution (e.g. a failed `cd nope` opening an
    /// `Error` dialog), or by some other means entirely, anywhere later in
    /// this same frame (T168 fix round 2, code review MAJOR - e.g.
    /// `CommanderApp::frame`'s own close-request handling opening `Dialog::
    /// ConfirmExit` between the hook and `handle_keyboard`). `handle_keyboard`
    /// doesn't need to know, or care, which of these it is: a nonzero count
    /// here already guarantees no dialog was open back when the hook ran
    /// this same frame (`apply_deferred_post_enter_replay` clears the queue,
    /// leaving this at its default `0`, instead of splicing, whenever one
    /// was) - so a dialog that's open *now*, by the time `handle_keyboard`
    /// checks this field (after both top-of-frame resolutions, and after
    /// every other piece of this frame's own dispatch that could have opened
    /// one), necessarily opened after these events were typed, regardless of
    /// which code path opened it. With no count to consult, `handle_keyboard`
    /// would otherwise hand the replayed events straight to that dialog,
    /// letting them answer/dismiss/confirm one they were never typed for -
    /// including, unchecked, silently approving `Dialog::ConfirmExit` with
    /// the user never seeing it. `handle_keyboard` strips exactly this many
    /// events off the front of the frame's remaining input instead, in that
    /// case. `AppState::new`/`new_with_repaint` leave this `0`.
    pub deferred_post_enter_events_replayed: usize,
    /// F30.3/F30.7: set by `HistoryMenu` opening the popup and by
    /// `choose_history`, asking the UI to focus the command line, show it
    /// (F29.2) and move its text cursor to the end - `ui/mod.rs` (T102) is
    /// the only reader, and clears this back to `false` once it has acted
    /// on it, the same one-shot shape `settings_focus_request`/
    /// `queue_focus_request` already have. `AppState::new`/
    /// `new_with_repaint` leave this `false`.
    pub command_line_focus_request: bool,
    /// Finding 21/T112 (F32.4): set by `ui/mod.rs::handle_keyboard`'s
    /// dialog-open branch when this frame's Enter key press is preceded, in
    /// the very same input batch, by a Tab/Shift+Tab or a focus-moving
    /// arrow key (F32.8) - egui only applies that move once this frame's
    /// widgets are built, so `dialogs::focused_button` would still answer
    /// with the *previous* focus if read right now. The Enter is consumed
    /// but not acted on; this flag instead makes the very next frame's call
    /// resolve it first thing (via `ui/mod.rs::resolve_dialog_enter_with_
    /// grace`, in case focus itself still isn't settled even by then),
    /// against the focus egui actually settled on by then. `AppState::new`/
    /// `new_with_repaint` leave this `false`.
    ///
    /// Finding 9/T112: also set when that same Enter is instead preceded, in
    /// the same batch, by a text-field edit while a `Dialog::MkDir`/
    /// `Dialog::Transfer`/`Dialog::Credentials` text field is open -
    /// `confirm_dialog` reads that field's `text`/`user`/`password` directly,
    /// which only this frame's `TextEdit` (built later, in `dialogs::show`)
    /// applies the edit to. Resolving Enter immediately would read the field
    /// as it stood *before* the edit and, on success, close the dialog
    /// before `dialogs::show` ever ran this frame - permanently dropping the
    /// edit rather than merely delaying it. Deferring one frame the same way
    /// lets this frame's `TextEdit` apply it first (the dialog stays open
    /// specifically so that still happens), so the next frame's resolution
    /// reads the edit back.
    ///
    /// T124 redesign (code review + ux-reviewer CHANGES_REQUESTED/APPROVE
    /// WITH NOTES round, both independently confirming the same design flaw
    /// in an earlier version of this fix): both cases above are otherwise
    /// unchanged from T112/T114 - this is still a plain `bool` (always
    /// exactly one frame; the `u8` countdown an earlier design needed to let
    /// Shift+Tab/arrow wait longer turned out to be based on a mistaken
    /// premise and was already reverted to `1` well before T124, see the
    /// history below). What *did* change: a Tab/Shift+Tab/focus-moving
    /// arrow key followed, *later in the same batch*, by a text-field edit
    /// (not merely the Enter itself) is no longer handled here at all -
    /// `ui/mod.rs::CommanderApp::raw_input_hook` (see `deferred_dialog_
    /// focus_move_events`'s own doc comment) now splits that specific
    /// combination out of the batch entirely, *before* egui's `begin_pass`
    /// ever resolves the move, so neither the trailing edit nor the Enter
    /// following it are even in this frame's own input to begin with - both
    /// are replayed, as fresh events, once the move has landed, re-entering
    /// ordinary handling (this field included, if a text edit still
    /// precedes the replayed Enter) from there. A Tab/Shift+Tab/arrow
    /// followed only by an Enter, with no text-field edit anywhere in
    /// between, is *not* that combination (an Enter is not a text-field
    /// edit) and still sets this field directly, exactly as it always has.
    ///
    /// (MINOR, T112 review round: "a text-field edit" covers a typed
    /// `Event::Text` character, a paste/cut/IME commit, and an ordinary
    /// editing key press such as Backspace/Delete - the original fix only
    /// checked `Event::Text`, missing the others. Also, that same review
    /// round found an Enter deferred this way must have every text-field
    /// edit that followed it in the same batch (but not any *other* kind of
    /// event, e.g. a Space pressing an already-focused button - that must
    /// still apply this same frame) stripped from this frame's input too -
    /// see `ui/mod.rs::handle_keyboard`'s own `is_text_field_edit_event` -
    /// so a character typed *after* Enter in the same batch can never leak
    /// into the deferred frame's `TextEdit`.)
    ///
    /// A dialog can also close through some *other* path while this is
    /// still `true` - e.g. a Space key in the very same batch that presses
    /// the just-Tab-focused button directly, closing the dialog via
    /// `confirm_dialog`/`cancel_dialog` before the deferred Enter above is
    /// ever resolved against it. Left set, the flag would otherwise survive
    /// with no dialog open at all and then misapply - with no key pressed -
    /// to whatever dialog happens to open next, confirming or cancelling it
    /// on its very first idle frame. `confirm_dialog`/`cancel_dialog`
    /// therefore both clear this themselves, on every outcome path
    /// (including a no-op "OK disabled" return), as does `ui/mod.rs::
    /// handle_keyboard` itself, defensively, on every frame no dialog is
    /// open - so it can never leak from one dialog's lifetime into
    /// another's. `replace_dialog` clears it too, so a dialog swap made from
    /// *outside* this mechanism (e.g. `on_close_requested`) can never leave
    /// it set for a dialog it was never actually deferred against.
    ///
    /// (History: a 4th T109 fix round made this a `u8` countdown so
    /// Shift+Tab could wait `2` frames instead of `1`, on the mistaken
    /// premise - re-derived from egui 0.36.2's own source, `memory/mod.rs`,
    /// and found wrong - that its move lands one frame later than a plain
    /// Tab's; in fact `egui::Memory::Focus::begin_pass` applies a pending
    /// `id_next_frame` - which a Shift+Tab sets exactly the same way a plain
    /// Tab does - before that next frame's own `App::ui` ever runs, so it
    /// has already landed by the time `handle_keyboard` is called at the top
    /// of it. The 5th round reverted Shift+Tab to `1`, same as every other
    /// key, which is why this could go back to a plain `bool` once the T124
    /// redesign also stopped needing the countdown's other use, below.)
    pub pending_dialog_enter: bool,
    /// Finding 23/T114 (F32), generalized by the T124 redesign: one-shot
    /// grace used by `ui/mod.rs::resolve_dialog_enter_with_grace` -
    /// `ui/mod.rs::handle_keyboard`'s dialog-open branch calls it only from
    /// the *deferred* path (resolving `pending_dialog_enter` at the very top
    /// of the branch, one frame after Finding 9's text-edit case or Finding
    /// 21's Tab/Shift+Tab/arrow case set it) - whenever `ctx.memory(|m| m.
    /// focused())` is still `None` at that exact point. The *immediate*
    /// path (nothing deferred this Enter at all) deliberately does not go
    /// through this grace, calling `ui/mod.rs::resolve_dialog_enter`
    /// directly instead - see `resolve_dialog_enter_with_grace`'s own doc
    /// comment for why (in short: a dialog that has never once been drawn,
    /// so nothing could ever have been mid-move to wait for, must still
    /// resolve its very first Enter against the hardcoded default at once,
    /// per this crate's own long-standing 5.18 "Keyboard" step 3 fallback).
    ///
    /// A `None` at the *deferred* resolution point genuinely needs this
    /// grace for only one of the two keys this generalizes over: a
    /// *wrapping* plain Tab (pressed while the last focusable control in
    /// the dialog's build order is focused) leaves its own `give_to_next`
    /// unconsumed until the *first* widget of the *next* pass picks it up -
    /// strictly later than `handle_keyboard`'s own call that same frame, so
    /// without this grace, resolving immediately would fall back to the
    /// dialog's hardcoded default button instead of the one the user
    /// actually asked for. A cardinal arrow move (F32.8) does not have the
    /// same problem: `egui::Memory::Focus::end_pass` (egui 0.36.2, `memory/
    /// mod.rs`) resolves it once every widget of *that same* pass has been
    /// visited and its rect known - i.e. by the end of the very frame the
    /// arrow was pressed in, strictly *before* `handle_keyboard`'s next
    /// call, so it is already settled by the time this grace is even
    /// consulted. The only way an arrow move still reads back `None` here
    /// is the genuinely-unresolvable case (nothing in the dialog ever takes
    /// focus at all, e.g. `grace_already_used_falls_back_to_default_
    /// instead_of_deferring_forever` in `ui/mod.rs`) - already covered by
    /// this field's one-shot fallback below, not by anything arrow-specific.
    ///
    /// Set exactly once per deferred Enter actually being resolved, the
    /// first time `resolve_dialog_enter_with_grace` finds nothing focused -
    /// which re-arms `pending_dialog_enter` for one more frame (so the very
    /// same deferred-resolution path tries again next call) rather than
    /// resolving right away. Cleared everywhere `pending_dialog_enter`
    /// itself is (`AppState::new`/`new_with_repaint`, `confirm_dialog`,
    /// `cancel_dialog`, `replace_dialog`, and `ui/mod.rs::handle_keyboard`'s
    /// own defensive "no dialog open" clear), so it can never leak from one
    /// deferred Enter - or one dialog's lifetime - into another's, and a
    /// second, genuinely-unresolvable `None` (nothing in the dialog ever
    /// takes focus at all) still falls back to the hardcoded default after
    /// exactly one extra frame rather than waiting forever.
    pub dialog_enter_focus_grace_used: bool,
    /// T124 redesign (F32.8; code review + ux-reviewer CHANGES_REQUESTED/
    /// APPROVE WITH NOTES round, both independently confirming the same
    /// design flaw, live-confirmed by the ux-reviewer, in the version of
    /// this fix shipped first): events `ui/mod.rs::CommanderApp::
    /// raw_input_hook` held back from a frame's own raw input, to be
    /// replayed verbatim at the very front of the *next* frame's input,
    /// before anything else (including that next frame's own new events) is
    /// read.
    ///
    /// Filled by exactly one thing: **a dialog focus-move split**, scoped to
    /// a dialog with a live text field at all (`dialogs::has_live_text_
    /// field`) - there is nothing for a held-back event to misapply to
    /// otherwise, and holding one back anyway (e.g. a Space pressing an
    /// already-focused button in a pure button dialog like `ConfirmDelete`/
    /// `ConfirmExit`) would wrongly delay it a frame for no reason;
    /// `ui/mod.rs::handle_keyboard`'s own `should_defer_enter` independently
    /// still covers a pure button dialog's Tab/Shift+Tab/arrow-before-Enter
    /// case (Finding 21/T112, via `pending_dialog_enter` instead, *not*
    /// this queue), unchanged from before T124. While a dialog *with* a
    /// live field is open, `raw_input_hook` runs - via `eframe`'s own
    /// `prepare_raw_input` - *before* `egui::Context::begin_pass` ever
    /// resolves this frame's focus move, unlike `handle_keyboard` (called
    /// later, from `App::ui`, once `begin_pass` has already acted on
    /// whatever raw input it was given). It finds the *first* event in this
    /// frame's own input that will actually move focus (`ui/mod.rs::is_
    /// dialog_focus_move_key`: a plain Tab/Shift+Tab, or - only while the
    /// dialog's own live text field does not currently have focus and so
    /// cannot claim the axis, F32.8's arrow keys, otherwise left alone to
    /// move the text cursor exactly as a real egui `TextEdit` would - an
    /// arrow key) that is *also* followed, somewhere later in the same
    /// batch, by an actual text-field edit (`ui/mod.rs::is_text_field_edit_
    /// event`) *or* by a second focus-move key (Finding 50/T151: egui's own
    /// traversal only honors one such key per frame no matter how many a
    /// batch carries, so a second one left in would be lost the same way an
    /// un-applied text edit would be misapplied) - an Enter alone after it,
    /// with no text-field edit and no later focus-move key anywhere in
    /// between, is not this case at all and is left for `should_defer_
    /// enter` above to defer the ordinary way (deliberately: see `ui/
    /// mod.rs::apply_dialog_focus_move_hook`'s own `needs_split` comment
    /// for the regression that rule exists to avoid). When
    /// either condition holds, every event *after* the key is held back,
    /// leaving only events up to and including the key itself in this
    /// frame's own input (so text
    /// typed *before* it still applies to the field focused before it, this
    /// same frame, exactly as it does today). This both fixes an arrow key
    /// wrongly claimed as a focus mover while a text field has focus
    /// (confirmed live: `[ArrowLeft, i, Tab, Enter]` on `newdr`, cursor at
    /// the end, dropped the `i` instead of creating `newdir` - note this
    /// exact batch does *not* actually trigger this split at all, since
    /// nothing after the Tab is a text-field edit; `is_dialog_focus_move_
    /// key` correctly leaving the `ArrowLeft` alone, as a plain cursor
    /// move, is what the fix for *this* particular regression actually
    /// is - `should_defer_enter` alone already handles the rest once that
    /// predicate stops misreporting it) and guarantees at most one
    /// focus-move key ever reaches `begin_pass` in a single frame whenever
    /// it *does* trigger, so egui's own "only the *last* Tab/Shift+Tab in a
    /// batch is honored" behavior (`begin_pass` scans the whole batch under
    /// one `focus_direction`, overwritten event by event) can never again
    /// disagree with where this fix splits a batch with more than one such
    /// key - each extra one simply rides this queue to its own, later frame
    /// instead.
    ///
    /// (The grace mechanism `dialog_enter_focus_grace_used` documents is a
    /// *separate* one-more-frame mechanism, re-arming `pending_dialog_enter`
    /// directly rather than using this queue at all - there is no event left
    /// to replay by the time grace is even consulted, only a resolution to
    /// retry.)
    ///
    /// Once replayed, `raw_input_hook` running before `begin_pass` means the
    /// very same frame the held-back events are replayed into is also the
    /// first frame `begin_pass` can act on the move that held them back, so
    /// `ui/dialogs.rs::show` applies any replayed text-field edits to the
    /// field focus actually moved to, and `handle_keyboard` resolves any
    /// replayed Enter (if a text-field edit still precedes it, deferring it
    /// one further frame on its own, exactly as an ordinary same-batch
    /// "text, then Enter" pair would) against the focus egui actually
    /// settled on.
    ///
    /// Only ever holds events meant for the *immediately following* call -
    /// cleared, alongside the other dialog-Enter-defer state, by `confirm_
    /// dialog`, `cancel_dialog` and `replace_dialog` on every outcome path
    /// (covering a dialog that closes and a *different* one that opens
    /// within the same frame `raw_input_hook` already populated this for),
    /// and defensively by `raw_input_hook` itself whenever no dialog is open
    /// at all when it runs, or the dialog now open has no live text field
    /// (covering a dialog that closes with nothing, or a pure-button
    /// dialog, opening in its place) - so held-back events from one
    /// dialog's lifetime can never leak into a later, unrelated one, or into no
    /// dialog at all. `AppState::new`/`new_with_repaint` leave this empty.
    pub deferred_dialog_focus_move_events: Vec<egui::Event>,
    /// Finding 57/T169 (F32): the focus id `ui/mod.rs::apply_dialog_focus_
    /// move_hook` saw right before the key that triggered the split now held
    /// in `deferred_dialog_focus_move_events`, i.e. the focus as of the top
    /// of that same call, before its own frame's `begin_pass` had a chance
    /// to act on anything.
    ///
    /// egui does not always apply a focus move within the very frame it is
    /// requested, or even always the same way. A Tab that wraps around to
    /// the dialog's first control settles mid-build, the *next* time that
    /// pass runs (egui 0.36.2's `Memory::Focus::interested_in_focus`,
    /// `memory/mod.rs`, has nothing left to hand its own `give_to_next` flag
    /// to within the wrapping key's own pass - the widget it wraps *to* was
    /// already built *earlier* in that same pass) - `ui/mod.rs`'s own hook
    /// catches that case without even needing this field, since `ctx.
    /// memory(|m| m.focused())` reads back `None` for that one extra call
    /// (never the real answer for a dialog that always focuses something).
    /// A Shift+Tab is different again: `focused_widget` itself does not
    /// move at all - it still reads exactly as it did right before the key
    /// ran - and the real move is instead queued in `Memory::Focus::
    /// id_next_frame`, applied at the very top of the *next* pass's own
    /// `begin_pass`, before that pass's widgets (and so a replayed plain
    /// text edit) are built, so splicing into that exact next call is
    /// already safe with no grace at all. This field is what lets the hook
    /// tell that settled case apart from a *further* focus-move key queued
    /// directly behind the Shift+Tab, which is not safe yet: resolving a
    /// forward Tab needs its own `give_to_next` handed to the *next* widget
    /// in build order, gated by `!had_focus_last_frame` - keyed off whatever
    /// was focused *two* passes back, one pass too stale to recognize the
    /// widget `id_next_frame` just (in that very same `begin_pass`) handed
    /// focus to, so it wrongly refuses that widget and the move lands one
    /// control further along than it should (confirmed live: the Copy
    /// dialog's own `[Tab, Shift+Tab, Tab, Tab, Enter]` - this task's own
    /// "unsafe-direction" case - started a transfer instead of ending on
    /// Cancel without this check). Comparing this field against `ctx.
    /// memory(|m| m.focused())` is what recognizes that specific case: focus
    /// still reading exactly as it did right before the Shift+Tab ran, with
    /// another focus-move key next in the held queue, means the pass that
    /// would let `id_previous_frame` catch up has not happened yet.
    ///
    /// Finding 59/T171: originally only ever set alongside a non-empty
    /// `deferred_dialog_focus_move_events` (a key actually split off into
    /// the held queue), but strict one-key-per-frame delivery (a key
    /// arriving every frame, with no frame ever idle in between) showed
    /// that a *lone* focus-move key - nothing else in its own call's batch,
    /// so `apply_dialog_focus_move_hook` never has anything to split off at
    /// all - can just as easily still not have landed by the next call.
    /// This field is now also set after that bare case (with
    /// `deferred_dialog_focus_move_events` left empty), so the *next* call
    /// can still tell a still-unlanded move apart from a settled one even
    /// though no queue was ever created for it. Cleared at the top of
    /// `apply_dialog_focus_move_hook` once that call's own check finds the
    /// move it names has visibly landed (not only by the sites below that
    /// clear the queue too) - so a later, unrelated focus id (dialogs with
    /// cyclic Tab order can and do reuse ids) can never coincidentally
    /// compare equal to a long-settled move's own stale id;
    /// `dialog_focus_move_split_grace_used` is reset later in that same
    /// call instead, not at that same point (see its own doc comment). Also
    /// cleared alongside the queue itself, and alongside `dialog_focus_
    /// move_split_grace_used`, by the same sites that clear that queue
    /// (`raw_input_hook`'s own two early-return cases, `confirm_dialog`,
    /// `cancel_dialog` and `replace_dialog`), so it can never leak from one
    /// split, or one dialog's lifetime, into another's. `AppState::new`/
    /// `new_with_repaint` leave this `None`.
    pub dialog_focus_move_split_pre_focus: Option<egui::Id>,
    /// Finding 57/T169 (F32): one-shot grace, mirroring `dialog_enter_focus_
    /// grace_used`/`resolve_dialog_enter_with_grace` (T114) exactly - the
    /// first time `apply_dialog_focus_move_hook` finds focus not yet safely
    /// landed (see `dialog_focus_move_split_pre_focus`'s own doc comment for
    /// the two different ways that can be true) on the call that would
    /// otherwise replay `deferred_dialog_focus_move_events` - or, Finding
    /// 59/T171, on a call with nothing held at all, whose own leading event
    /// would contest a *bare* key's still-unlanded move the same way -
    /// this is set and the replay (or, in the bare case, this call's own
    /// events) is held back for exactly one more frame instead of happening
    /// right away. A second call in a row still finding the same condition
    /// (nothing ever actually took the move) replays/proceeds anyway rather
    /// than waiting forever. Reset later in the same `apply_dialog_focus_
    /// move_hook` call whose top clears `dialog_focus_move_split_pre_focus`
    /// (see that field's own doc comment for why the two are not cleared at
    /// that same point there), and cleared alongside it everywhere else -
    /// the sites that clear that field's queue (`raw_input_hook`'s own two
    /// early-return cases, `confirm_dialog`, `cancel_dialog` and `replace_
    /// dialog`). `AppState::new`/`new_with_repaint` leave this `false`.
    pub dialog_focus_move_split_grace_used: bool,
    /// 3rd T109 fix round (F32.7): the Settings window's own equivalent of
    /// `pending_dialog_enter` above - same reason (a Tab/Shift+Tab in the
    /// same input batch as an Enter, before egui has applied the move) and
    /// same shape, but scoped to `ui/settings_view.rs::show_window`'s own
    /// separate viewport/`InputState` rather than the main dialogs' shared
    /// one, and (T124's own scope is the main dialogs only) not given the
    /// `raw_input_hook`-based text-field-edit case `deferred_dialog_focus_
    /// move_events` now covers there - the Settings window has no live text
    /// field of its own for that to matter for. Set when that frame's Enter
    /// is deferred because it follows a
    /// Tab/Shift+Tab in the very same batch; resolved against `settings_
    /// focus` at the top of the very next call, before that call's own
    /// events are read, exactly mirroring `handle_keyboard`'s dialog-open
    /// branch. `confirm_settings`/`cancel_settings` both clear it themselves
    /// on every outcome path, and `show_window` clears it defensively
    /// whenever the window isn't open at all, so it can never leak from one
    /// Settings session into a later one. `AppState::new`/`new_with_repaint`
    /// leave this `false`.
    pub settings_pending_enter: bool,
    /// F21/F22: starts external programs (5.8 "Launching"). `new`/
    /// `new_with_repaint` install a private `NoLauncher` that refuses every
    /// request, the same safe-default pattern as `trasher_factory`, so a test
    /// can never start a program. `main.rs` sets `launch::SystemLauncher`.
    pub launcher: Box<dyn Launcher>,
    /// F23.9 / Q95: connects to shares for the background reads (5.9 "Test
    /// seam"). `new`/`new_with_repaint` install a `NoNetBackend` that refuses
    /// every share, so a test can never touch the network. Only `main.rs`
    /// installs the real backend.
    pub net_backend: Arc<dyn NetBackend>,
    /// F23.4/F23.6: the shares open in this session, and the local folder each
    /// one is reached through.
    pub mounts: Mounts,
    /// F23.9: how long a network read may take before the F23.8 timeout error
    /// (`NET_TIMEOUT`, 20 seconds). Tests set it shorter.
    pub net_timeout: Duration,
    /// F23.2: the editable path header's own state, `Some` exactly while one
    /// panel's header is in edit mode. `begin_path_edit`/`confirm_path_edit`/
    /// `cancel_path_edit` are the only writers.
    pub path_edit: Option<PathEdit>,
    /// F34/T126: set by `Command::CopyCurrentPath`'s dispatch arm to the
    /// `Display`-formatted path it resolved, asking `ui/mod.rs` to hand it to
    /// `egui::Context::copy_text` - the same one-shot "`dispatch` sets a
    /// field, `ui/mod.rs` drains it where `ctx` is available" convention
    /// `settings_focus_request`/`command_line_focus_request` already use.
    /// `ui/mod.rs` clears this back to `None` once it has copied the text, so
    /// a later, unrelated frame never re-copies stale text. `AppState::new`/
    /// `new_with_repaint` leave this `None`.
    pub pending_clipboard_text: Option<String>,
    /// F39.6 (T174): set by `start_drag_out` to what that press-and-drag
    /// carries (`drag_out_items`, F39.7), for `ui/mod.rs` (T177) to take
    /// (`Option::take`) and hand to a `DragSource` - the "`dispatch` sets a
    /// field, `ui/mod.rs` drains it" convention `pending_clipboard_text`
    /// above already uses, except this one is drained two whole `frame`
    /// calls later, not the same one (`ui/mod.rs::DragOutStage`, UX review
    /// Finding 65/T189: the OS drag loop blocks the screen from repainting,
    /// so the cursor-move/activation `start_drag_out` just made needs a
    /// shown frame of its own first). `None` means no drag is pending -
    /// either nothing has started one yet, or a previous frame already took
    /// it. `AppState::new`/`new_with_repaint` leave this `None`. T174 itself
    /// never drains this; there is no UI wiring yet.
    pub pending_drag_out: Option<DragOut>,
    /// F46.2/F46.5 (T241): set by `context_click` to the right-click's
    /// `MenuRequest`, for `ui/mod.rs` (T243) to take (`Option::take`) and
    /// hand to a `ShellMenu` - the same "`dispatch` sets a field, `ui/mod.rs`
    /// drains it two whole `frame` calls later" convention `pending_drag_out`
    /// above already uses (`ui/mod.rs::ContextMenuStage`, 5.25). `None` means
    /// no menu is pending. `AppState::new`/`new_with_repaint` leave this
    /// `None`. T241 itself never drains this; there is no UI wiring yet.
    pub pending_context_menu: Option<MenuRequest>,
    /// F46.8 (T241): set by `context_menu_finished(Invoked)` to ask for one
    /// more re-read of both panels the next time the main window regains
    /// focus (`main_window_focus_regained`, called once per entry - later
    /// focus changes do nothing once this is cleared back to `false`).
    refresh_on_focus: bool,
    /// The pending background read of each panel, by [`net_slot`] (F23.9).
    net_pending: [Option<PendingNav>; 2],
    /// The id the next background read gets. Results with another id are stale.
    net_next_id: u64,
    /// Where the worker threads send their results (`poll_net` receives them).
    net_tx: Sender<NetResult>,
    net_rx: Receiver<NetResult>,
    /// Where the archive worker thread sends its results (T184, 5.20
    /// "navigate"): a second channel, since `ArchiveResult` carries a
    /// differently-shaped outcome than `NetResult` does, but the same shared
    /// `net_pending`/`net_next_id` slot and id sequence as `net_tx`/`net_rx`
    /// above - a `PendingKind::Archive` request lives in that same array,
    /// `poll_net` just also drains this channel for it.
    archive_tx: Sender<ArchiveResult>,
    archive_rx: Receiver<ArchiveResult>,
    /// Where the remote worker thread sends its results (F41, 5.21
    /// "Worker", task T197): a third channel, on the same shared
    /// `net_pending`/`net_next_id` slot and id sequence as `net_tx`/`archive_tx`
    /// above - a `PendingKind::RemoteOpen`/`RemoteList` request lives in
    /// that same array, `poll_net` just also drains this channel for it.
    /// `RemoteCheck` (F41.9) does not: see `remote_check_tx`/`transfer_check`
    /// below.
    remote_tx: Sender<RemoteResult>,
    remote_rx: Receiver<RemoteResult>,
    /// Where the Transfer dialog's own `RemoteJob::CheckTarget` (F41.9,
    /// T200) sends its result - a *separate* channel from `remote_tx`/
    /// `remote_rx` above, kept apart on purpose: `poll_transfer_check`
    /// drains this one unconditionally, even while a dialog (`Dialog::
    /// Transfer` itself, typically) is open, and a shared channel would mean
    /// doing so could also pop an unrelated `RemoteOpen`/`RemoteList`
    /// result that must stay queued until the dialog actually closes
    /// (F23.9). `transfer_check` is the matching dedicated pending slot,
    /// `net_pending`'s own parallel for this one request kind.
    remote_check_tx: Sender<RemoteResult>,
    remote_check_rx: Receiver<RemoteResult>,
    /// The Transfer dialog's own in-flight background check (F41.9), if
    /// any. `AppState::begin_transfer_check` sets it, and
    /// `poll_transfer_check` clears it once the result lands or it times
    /// out. Deliberately not part of `net_pending` (see `remote_check_tx`
    /// above).
    transfer_check: Option<TransferCheck>,
    /// F51.3's connect log events, on their own channel, kept apart from
    /// `net_tx`/`archive_tx`/`remote_tx` on purpose (5.28 "Log events
    /// travel on their own channel"): a log line changes no panel and opens
    /// nothing, so `poll_net` drains this one first and unconditionally,
    /// even while a dialog is open - unlike every other channel above,
    /// which `poll_net` only drains once `self.dialog.is_none()` (F23.9).
    /// Every real `ConnectReporter` (`start_read`/`start_remote_read`) is
    /// built with a clone of `connect_log_tx`; `ConnectReporter::silent()`
    /// (`begin_transfer_check`, the edit-watch reconnect job) never sends on
    /// it at all.
    connect_log_tx: Sender<ConnectLogEvent>,
    connect_log_rx: Receiver<ConnectLogEvent>,
    /// F51.5/F51.4 (Q320): every request id `AppState::cancel_connect` has
    /// explicitly cancelled, so a late result for it (on `net_rx`/
    /// `remote_rx`) is recognized and disposed of (never applied to a
    /// panel, never opens a dialog) instead of just silently dropped the
    /// way an ordinary stale id already is - its own mount/session still
    /// needs disposing of, which a plain "wrong id, ignore" drop would
    /// miss. An id whose result never arrives at all stays in here forever
    /// (a few bytes each, 5.28's own accepted trade-off); `disconnect_all`
    /// clears the whole set at exit.
    cancelled_ids: HashSet<u64>,
    /// How many `net_rx`/`archive_rx`/`remote_rx`/`remote_check_rx`
    /// messages `poll_net`/`poll_transfer_check` have taken off their
    /// channel in total (whether stale, cancelled or current), exposed
    /// read-only via `AppState::results_applied`. This exists purely so
    /// integration tests (`tests/app.rs`, `tests/remote.rs`, ...) have an
    /// unambiguous "a real background result just landed" signal to wait
    /// on - unlike the app's own `repaint` callback, which (since T269)
    /// also fires once per F51.3 connect-log line, so a plain repaint
    /// count can no longer tell "one more line" apart from "the request's
    /// own final result". Never read by any production code path.
    results_applied: u64,
    /// F41, Q218/Q219: connects to SFTP/SCP/FTPS servers for the background
    /// reads (5.21 "Test seam"). `new`/`new_with_repaint` install a
    /// `NoRemoteConnector` that refuses every server, so a test can never
    /// touch the network. Only `main.rs` installs the real one (a later
    /// task - T197 does not touch `main.rs`).
    pub remote_connector: Arc<dyn RemoteConnector>,
    /// F41.4/F41.18: the trusted SSH host keys for this run. `new`/
    /// `new_with_repaint` start with an in-memory-only store (no app
    /// folder, F41.18); only `main.rs` points it at `known_hosts` in the
    /// app folder (a later task).
    pub known_hosts: KnownHosts,
    /// F41.17/F41.18 (Q229, task T208): the saved-password store. `new`/
    /// `new_with_repaint` install the refusing [`NoSecretStore`], so no test
    /// can ever touch a real password; a test installs
    /// [`crate::remote::secrets::MemorySecretStore`] instead, and only
    /// `main.rs` installs the real Windows Credential Manager backend
    /// (`crate::remote::secrets::WindowsCredentialStore`). Read through
    /// [`AppState::toggle_bookmark_password`] (F41.17's Ctrl+P) and
    /// [`AppState::saved_password_for`] (F41.5 step 3); written only by the
    /// first of those two and by [`AppState::forget_orphaned_password`]
    /// (F24.6's "Delete also removes its saved password" rule).
    pub secrets: Arc<dyn SecretStore>,
    /// F41.16: the remote sessions open this run, shared by both panels and
    /// every job that uses that server.
    sessions: Arc<Sessions>,
    /// F41.5/F41.16: the credentials a session on this server actually
    /// connected or reconnected with, keyed by [`Endpoint`] (no user, F41.5
    /// step 2: "the session credentials for that scheme, host and port, if
    /// the user name matches or the URL has no user"). Never saved to disk,
    /// never logged (F41.5's "session-only" rule) - only `apply_remote_result`'s
    /// `Listed` arm writes to this, and only when the request that just
    /// landed actually used credentials (`PendingNav::creds`, reused here
    /// exactly as `session_credentials` above reuses it for shares).
    remote_credentials: HashMap<Endpoint, Credentials>,
    /// F41.17's cache (Q230, task T208): every key `self.secrets.list()`
    /// last reported having a saved password, so `ui/panel_view.rs`'s own
    /// " · password saved" marker (and `toggle_bookmark_password`'s own
    /// save/remove decision) never need a store round-trip on every frame.
    /// Kept in sync by `toggle_bookmark_password` and
    /// `forget_orphaned_password` themselves (the only two places that ever
    /// call `secrets.put`/`secrets.remove`); `main.rs` also calls
    /// [`AppState::refresh_saved_password_keys`] once, right after
    /// installing the real backend, to seed it from whatever is already
    /// saved from an earlier run. Exposed read-only via
    /// [`AppState::saved_password_keys`].
    saved_password_keys: HashSet<ServerKey>,
    /// F23.5/F23.10: the credentials accepted for a server this session,
    /// keyed by the server name lowercased (`ShareName`'s own case-
    /// insensitive comparison, done explicitly here since a `HashMap` key
    /// needs it up front). Other shares on the same server reuse these
    /// without asking (`open_typed_path`). Never saved to disk, never
    /// logged (F23.5) - only `poll_net`'s success arm writes to this, and
    /// only when the read that just landed actually used credentials.
    session_credentials: HashMap<String, Credentials>,
    /// F41.14 (T201): every edit watch started this session, one per
    /// remote file opened for Edit (F4), running for the rest of the
    /// session (5.21 "Edit watches": "The watch stops when the app
    /// exits"). Never removed early - a later save on the same file just
    /// uploads again through the same watch, and nothing in F41.14 ever
    /// stops one before exit.
    edit_watches: Vec<EditWatchEntry>,
    /// The id the next `start_watch` call gets (`EditEvent::Changed`'s own
    /// `watch` field), never reused.
    next_edit_watch_id: u64,
    /// Where every edit watch thread sends its settled-save events
    /// (`poll_edit_watches` receives them).
    edit_tx: Sender<EditEvent>,
    edit_rx: Receiver<EditEvent>,
    /// F41.14's poll interval ("every `poll` interval (1 second)"), settable
    /// directly for a test the same way `net_timeout` already is, so a test
    /// can shorten it instead of waiting a full second per save.
    pub edit_poll: Duration,
    /// Wakes the UI when a worker has sent a result. Shared with `JobQueue`.
    repaint: Arc<dyn Fn() + Send + Sync>,
    /// F49.7: the mask text last confirmed with OK on `Dialog::MarkGroup`,
    /// by either `Command::MarkGroup` or `Command::UnmarkGroup` - shared
    /// between the two, and kept exactly as typed (not `NameMask`'s already-
    /// parsed form), so a later dialog can show it back unchanged. `dispatch`
    /// prefills a freshly opened dialog's `text` with this; `confirm_dialog`
    /// updates it on a successful OK; `cancel_dialog` leaves it alone.
    /// Session-only (F49.7: "not written to the settings file"):
    /// `AppState::new`/`new_with_repaint` start it at `"*.*"`.
    pub last_group_mask: String,
    /// F50.2: `Some` while the (non-modal) Find Files window is open - there
    /// is at most one, like `settings_window`/`queue_window` above, but
    /// (unlike those two flags) this holds the window's whole live state
    /// directly, since it has no other home (`AppState::open_find`/
    /// `close_find`). `AppState::new`/`new_with_repaint` leave this `None`.
    pub find: Option<FindWindow>,
    /// F50.2: set by a second [`AppState::open_find`] call while `find` is
    /// already `Some`, asking the UI to bring the existing window to the
    /// front (Q290) - mirroring `queue_focus_request`/`settings_focus_
    /// request`. `AppState::new`/`new_with_repaint` leave this `false`.
    pub find_focus_request: bool,
    /// F50.16: set by `AppState::find_go_to` (Go to) so `ui/mod.rs` sends
    /// `ViewportCommand::Focus` to the main window's own viewport
    /// (`ViewportId::ROOT`) - the Find Files window stays open and keeps the
    /// keyboard focus it already had, this only brings the main window back
    /// in front of it. `AppState::new`/`new_with_repaint` leave this
    /// `false`.
    pub main_focus_request: bool,
    /// F50.3's session memory: the form `close_find` last saved, reused by
    /// the next `open_find` in this session (everything but `root`, which is
    /// always refilled from the active panel). `None` before the first
    /// `close_find` - `open_find` falls back to `FindForm::default()` then.
    /// Never written to disk (F50.3: "the next app start begins from the
    /// defaults").
    find_last_form: Option<FindForm>,
}

/// What kind of background read a [`PendingNav`] is for (F23.9, F23.14):
/// plain reading inside an already-open share (`List`), connecting to a
/// share that is not open yet (`Open`), or listing a server's shares
/// (`Shares`). `poll_net`'s Credentials-dialog guard keys off `Open`/
/// `Shares`; `List` never opens that dialog (F23.5's "only for a share being
/// opened").
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingKind {
    /// Reading a folder inside an already-open share. The share, for the
    /// F23.8 texts ([`folder_error_message`]).
    List(ShareName),
    /// Connecting to a share that is not open yet, then reading `unc`'s
    /// folder (F23.3). Also what the Credentials dialog's OK retries the
    /// connection with (`AppState::confirm_dialog`).
    Open(UncPath),
    /// Listing this server's shares (F23.14). Also what the Credentials
    /// dialog's OK retries the listing with.
    Shares(String),
    /// Locating and reading an archive, or listing `target` as a plain
    /// folder when it turns out not to be inside one after all (T184, 5.20
    /// "navigate"). Exempt from the F23.9 timeout and from
    /// `net_repaint_after` (Q209): a large archive's own read may
    /// legitimately take a while, and there is nothing to time out against.
    /// The path, kept for `apply_archive_result`'s own `Plain`-failure text
    /// (`share_of`), which - unlike `List`'s own pending - has no `ShareName`
    /// of its own to fall back on.
    Archive(PathBuf),
    /// Extracting one archive member to a temporary file, for F3's `View` or
    /// Enter/F38's `Open` (T186, F40.8, 5.20 "Unpack"). Exempt from the
    /// F23.9 timeout and `net_repaint_after`, same reason as `Archive`
    /// (Q209): a large member's own extraction may legitimately take a
    /// while. `shown` is the member's own display path inside the archive -
    /// `start_unpack`'s `Unpacking <name>...` status (`<name>` is `shown`'s
    /// own file name) and `apply_archive_result`'s `Cannot open "<shown>":
    /// <reason>` error both read it. The actual cancellation flag lives on
    /// the owning `PendingNav`'s own `unpack_cancel` guard, not here, so this
    /// variant stays plain data and `PendingKind` keeps deriving `Clone`/
    /// `PartialEq`/`Eq` like every other variant.
    Unpack { for_: UnpackFor, shown: PathBuf },
    /// F41.2 (task T197): connecting to `server` (or reusing its already-open
    /// session, F41.16) then reading `url_path`'s target folder
    /// (`AppState::open_url`/`open_typed_path`'s step 0b). Unlike `Open`
    /// above, the retry data (the parsed [`RemoteUrl`]) lives on the dialog
    /// itself (`Dialog::RemoteCredentials`/`Dialog::HostKey`), not here -
    /// this is only ever read back for the F41.2/F41.8 texts and for
    /// rebuilding one when a dialog is needed (`rebuild_remote_url`).
    RemoteOpen {
        server: ServerKey,
        url_path: UrlPath,
    },
    /// F41.7 (task T197): reading an already-open (or lazily reconnected)
    /// session's folder (`AppState::navigate_remote`). The resolved
    /// location, for F41.3's display text and F41.8's error texts.
    RemoteList(RemoteLoc),
    /// F41.9's background stat of a transfer target. `url_path` is resolved
    /// against `server`'s session on the worker thread itself (review
    /// MAJOR M1) - never here, so this never carries an already-resolved
    /// `RemotePath` the way `RemoteList`/`RemoteOpen` do. Always a silent
    /// entry (`Landing::Keep`): there is no panel status text for this.
    /// Unlike every other variant here, a `PendingNav` holding this never
    /// lives in `net_pending` (T200 fix, see [`TransferCheck`]/
    /// `AppState::begin_transfer_check`) - it lives in `AppState::
    /// transfer_check` instead, so starting one can never cancel a
    /// navigation already pending on the issuing side, and `poll_net`'s own
    /// draining of it is never blocked by an open dialog either.
    RemoteCheck {
        server: ServerKey,
        url_path: UrlPath,
    },
    /// F41.12 (task T200): creating a folder inside `parent`. `attempted` is
    /// the full attempted path (`parent`'s own folder plus every part of
    /// the typed name, already joined), kept for
    /// [`remote_mkdir_error_message`]'s own texts on failure. `parent` is
    /// kept separately (review BLOCKER B1) so a connect/reconnect failure
    /// (`RemoteOutcome::OpenFailed`) can still reopen the right
    /// HostKey/Credentials dialog and, on Trust/OK, land back in `parent`
    /// via the ordinary `open_url` flow - exactly as a `RemoteList`'s own
    /// `OpenFailed` already does - rather than `pending_remote_identity`
    /// having nothing to build a `RemoteUrl` from at all. Exempt from the
    /// F23.9 timeout (Q233), like `RemoteDownload` will be.
    RemoteMkdir {
        parent: RemoteLoc,
        attempted: RemoteLoc,
    },
    /// F41.13/F41.14 (task T201): downloading `loc`'s file to a temporary
    /// copy for F3's `View`, Enter/F38's `Open` or F4's `Edit` (`for_`).
    /// `shown` is the file's own F41.3 display text (`loc.shown()`),
    /// precomputed here the same way `Unpack`'s own `shown` is - read back
    /// by both the status text (indirectly, via `PendingNav::status`) and
    /// the `Cannot open "<shown>": <reason>` error on failure. Exempt from
    /// the F23.9 timeout and `net_repaint_after`, same reason as
    /// `RemoteMkdir` (Q233): there is no fixed bound on a download either.
    /// The actual cancellation flag lives on the owning `PendingNav`'s own
    /// `unpack_cancel` guard, not here (the same split `Unpack` already
    /// has), so this variant stays plain data.
    RemoteDownload {
        for_: For,
        loc: RemoteLoc,
        shown: String,
    },
}

impl PendingKind {
    /// The server name, for the F23.8/F23.14 timeout text and
    /// `session_credentials` (5.11 "start_share_list"), or F41.2/F41.8's
    /// equivalent remote texts (`server.host_shown`, F41.3).
    fn server(&self) -> &str {
        match self {
            PendingKind::List(share) => &share.server,
            PendingKind::Open(unc) => &unc.share.server,
            PendingKind::Shares(server) => server,
            PendingKind::RemoteOpen { server, .. } => &server.host_shown,
            PendingKind::RemoteList(loc) => &loc.server.host_shown,
            PendingKind::RemoteCheck { server, .. } => &server.host_shown,
            PendingKind::RemoteMkdir { parent, .. } => &parent.server.host_shown,
            // Never actually reached: an `Archive`/`Unpack` pending is
            // excluded from the F23.9 timeout loop (the only caller that is
            // not itself guarded by `pending.creds.is_some()`, which is
            // always `false` for either of them) - kept so this match stays
            // exhaustive as new `PendingKind` variants are added.
            PendingKind::Archive(_) => {
                unreachable!("an Archive pending never reaches a call to server()")
            }
            PendingKind::Unpack { .. } => {
                unreachable!("an Unpack pending never reaches a call to server()")
            }
            // Exempt from the F23.9 timeout loop for the same reason as
            // `RemoteMkdir` (Q233) - never actually reached either.
            PendingKind::RemoteDownload { .. } => {
                unreachable!("a RemoteDownload pending never reaches a call to server()")
            }
        }
    }
}

/// F51.5's third disposal condition ("the other panel has no pending
/// `Open`/`List` on that share"): the share a `PendingKind::List`/`Open`
/// is reading or connecting to, or `None` for every other kind (nothing
/// else ever contends for an SMB mount the same way).
fn pending_share(kind: &PendingKind) -> Option<&ShareName> {
    match kind {
        PendingKind::List(share) => Some(share),
        PendingKind::Open(unc) => Some(&unc.share),
        _ => None,
    }
}

/// Which of F40.8's two triggers a [`PendingKind::Unpack`]'s result goes on
/// to do with the temporary file, once extraction succeeds (5.20 "Unpack"):
/// F3's `View` (the built-in viewer, or F22's launcher) or Enter/F38's
/// `Open` (`open_entered_file`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnpackFor {
    View,
    Open,
}

/// Which of F41.13/F41.14's three triggers a `PendingKind::RemoteDownload`'s
/// result goes on to do with the freshly downloaded temporary file
/// (`AppState::finish_remote_download`, T201): F3's `View` (the built-in
/// viewer, or F22's launcher, the F40.8 rules), Enter/F38's `Open`
/// (`open_entered_file`), or F4's `Edit` (F22's editor request, then
/// `start_watch`). The remote parallel of [`UnpackFor`], with the one extra
/// case `Unpack` has no use for (an archive member is never opened for
/// Edit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    View,
    Open,
    Edit,
}

/// T186's cancel-on-drop guard for a background `Unpack` (F40.8, 5.20
/// "Unpack"): sets `cancel` the moment this is dropped, so a `PendingNav`
/// that owns one, once superseded (a new navigation, or another F3/Enter on
/// the same panel - every one of those replaces `net_pending[slot]`, the
/// same "drop the old pending read first" rule every other kind already
/// gets from `navigate`/`start_archive_read`), stops `unpack_member`'s
/// worker-thread loop at its next chunk boundary. Lives on `PendingNav`
/// itself (not inside `PendingKind::Unpack`), which stays plain data so
/// `PendingKind` keeps deriving `Clone`/`PartialEq`/`Eq` like every other
/// variant - `PendingNav` itself derives none of those.
struct UnpackCancelGuard(Arc<AtomicBool>);

impl Drop for UnpackCancelGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A background read of one panel's folder that has not been applied yet
/// (F23.9). A request with landing `Keep` is a silent refresh (F1.16, F2.7):
/// it shows no status and reports no failure.
struct PendingNav {
    /// The request's id, matched against [`NetResult::id`].
    id: u64,
    /// When the request started, for the F23.9 timeout.
    started: Instant,
    /// What this request is for (5.11).
    kind: PendingKind,
    /// The folder as the user sees it (F23.6), for the F23.8 texts.
    shown: String,
    /// Where the cursor goes when the listing is applied.
    landing: Landing,
    /// A name to put the cursor on after a silent refresh (F2.7's new folder).
    focus: Option<String>,
    /// The F23.3 status line text while the read is pending.
    status: String,
    /// The credentials this specific attempt connected/listed with, if
    /// any - `None` for a `List` job, and for an `Open`/`Shares` job's very
    /// first try. `poll_net` reads this to decide the Credentials dialog's
    /// prefilled user name and error line (5.9 "Credentials": "`error` is
    /// set only when credentials were tried"), and to remember accepted
    /// credentials in `session_credentials` on success.
    creds: Option<Credentials>,
    /// T186 (F40.8): set only for a `PendingKind::Unpack` entry -
    /// `start_unpack` sets this right after construction, the same way
    /// `start_open`/`start_share_list` set `creds` afterwards. Dropping it
    /// (superseded by a new navigation, or another F3/Enter on the same
    /// panel) sets the worker's own cancel flag - see [`UnpackCancelGuard`]'s
    /// own doc comment. `None` for every other kind.
    unpack_cancel: Option<UnpackCancelGuard>,
    /// F51 (Q315, 5.28 "No new panel-state enum"): the cancel flag for this
    /// request's own `ConnectReporter`, set the moment this `PendingNav` is
    /// dropped for any reason - Cancel (`AppState::cancel_connect`), a
    /// replacing navigation, the F23.9 timeout, `disconnect_all`, or the
    /// whole `AppState` dropping. `start_read`/`start_remote_read` set this
    /// for every request they start (reusing `unpack_cancel`'s own `Arc`
    /// for a `RemoteDownload`, whose reconnect step shares one flag with
    /// its download loop - "the programmer's choice", 5.28). `None` only
    /// for a kind that never reaches either of those two (`Archive`/
    /// `Unpack`, started through `start_archive_read` instead, which opens
    /// no network connection of its own).
    connect_cancel: Option<UnpackCancelGuard>,
    /// F51.3's connect log for this request, drained from `connect_log_rx`
    /// by `poll_net`'s own drain step. Always empty for a silent request
    /// (F51's drain rule drops every line for one) and for a kind that
    /// never opens a connection (an already-open share/session, a reused
    /// one, `Archive`/`Unpack`). Capped at `MAX_LOG_LINES`, oldest first.
    log: Vec<ConnectLine>,
    /// F51.1/F51.10: latched `true` once `poll_net(now)` has seen `now >=
    /// started + CONNECTING_VIEW_DELAY` for a non-silent request whose
    /// `log` is non-empty - never computed live from `now` again afterwards
    /// (`AppState::connecting_view` just reads this), so it can never flip
    /// back to `false` on its own.
    view_shown: bool,
}

impl PendingNav {
    /// A request that starts now, with a placeholder id and start time, and
    /// no `creds`. `start_open`/`start_share_list` set `creds` afterwards
    /// when there are any, and `start_read` sets the real `id` and `started`
    /// once it knows which slot (and so which background read) this request
    /// becomes.
    fn new(
        kind: PendingKind,
        shown: String,
        landing: Landing,
        focus: Option<String>,
        status: String,
    ) -> Self {
        Self {
            id: 0,
            started: Instant::now(),
            kind,
            shown,
            landing,
            focus,
            status,
            creds: None,
            unpack_cancel: None,
            connect_cancel: None,
            log: Vec::new(),
            view_shown: false,
        }
    }

    /// True for a silent refresh (landing `Keep`).
    fn silent(&self) -> bool {
        self.landing == Landing::Keep
    }
}

/// `AppState::transfer_check`'s own entry (F41.9, T200): `pending.kind` is
/// always `PendingKind::RemoteCheck(loc)`, the already-resolved target
/// `loc` just stat-ed. `ends_with_sep` is `Dialog::Transfer`'s mapped-text
/// fact (5.9's trailing-separator rule) at the moment the check started -
/// kept here (rather than added to `Dialog::Transfer` itself) because the
/// dialog's own `text` field is frozen (read-only, `ui/dialogs.rs`) while
/// `checking` is set, so there is nothing for it to go stale against; this
/// is simply the one fact about the already-mapped target that isn't a
/// `RemotePath`/`RemoteLoc` itself and so doesn't already live on `pending`.
struct TransferCheck {
    pending: PendingNav,
    ends_with_sep: bool,
}

/// `AppState::edit_watches`' own entry (F41.14, T201): the watch's id
/// (matched against `EditEvent::Changed::watch`), the running [`EditWatch`]
/// guard itself (never read directly - `_watch` only so dropping the whole
/// `Vec` stops the thread; `disconnect_all` does exactly that at exit,
/// T206/5.21 "Exit" - an early removal never happens today, see
/// `edit_watches`' own field doc, but keeping the guard alive here is still
/// what lets the thread keep running at all until then), the remote file's
/// own location (what `poll_edit_watches` uploads back to) and the
/// temporary file being watched.
struct EditWatchEntry {
    id: u64,
    _watch: EditWatch,
    loc: RemoteLoc,
    temp: PathBuf,
}

/// F41.14's default poll interval ("every `poll` interval (1 second)").
const EDIT_POLL: Duration = Duration::from_secs(1);

/// Review MAJOR 2 (round 2): `poll_edit_watches`' own fallback when the
/// watch's own server has no open session (F41.16: lost since the file was
/// downloaded, e.g. an idle timeout) - reconnects with `auth` on the job's
/// own worker thread (never the UI thread), exactly as F41.14/F41.16
/// describe for the upload step specifically ("If the session has been
/// lost, the upload reconnects... If that needs a dialog, the upload fails
/// with the per-file error"): on success, the fresh session is stored back
/// into `sessions` and the upload itself runs through the ordinary
/// `upload_job`; on a reconnect failure that would need a dialog (host key
/// or credentials), this fails with the exact `RemoteError::NeedsSignIn`
/// text instead - never a dialog, since a job never opens one - and
/// anything else keeps its own reason via `connect_error_message`, the same
/// mapping `remote::worker::download`'s own reconnect uses.
/// Bundles everything `reconnect_then_upload_job` needs about the session
/// side of its own reconnect - the `remote::worker::WorkerContext` shape
/// (`sessions`/`connector`/`trust`), reused here rather than a one-off
/// struct, so this stays under `clippy::too_many_arguments` without
/// flattening `server`/`auth` into it too (those vary per call; this
/// doesn't).
fn reconnect_then_upload_job(
    worker_ctx: WorkerContext,
    server: ServerKey,
    auth: AuthInput,
    local: PathBuf,
    path: RemotePath,
    shown: String,
) -> JobRun {
    Box::new(move |ctx| {
        match worker_ctx
            .connector
            .connect(&server, &auth, &worker_ctx.trust)
        {
            Ok(fs) => {
                worker_ctx.sessions.insert(server, fs.clone());
                remote_upload_job(local, fs, path, shown)(ctx)
            }
            Err(e) => {
                let reason = match e {
                    ConnectError::HostKeyUnknown(_)
                    | ConnectError::HostKeyChanged { .. }
                    | ConnectError::NeedsCredentials
                    | ConnectError::AuthFailed => RemoteError::NeedsSignIn.reason(),
                    other => connect_error_message(&other, &server),
                };
                JobOutcome {
                    cancelled: false,
                    errors: vec![(PathBuf::from(shown), reason)],
                    completed: Vec::new(),
                }
            }
        }
    })
}

/// The index of `side`'s pending read in `AppState::net_pending`.
fn net_slot(side: Side) -> usize {
    match side {
        Side::Left => 0,
        Side::Right => 1,
    }
}

/// `path`'s own components past `base`'s, as plain strings (T184, 5.20
/// "Where \"inside an archive\" lives"/"navigate"): used both to find a
/// target's inner archive parts (`base` = the open archive's own file) and,
/// in `refresh_side`, to recover them from an already-applied `panel.path`.
/// Gives whatever case `path` itself used - the caller resolves it to the
/// archive's own spelling when that matters (`ArchiveIndex::resolve`).
pub(crate) fn relative_parts(path: &Path, base: &Path) -> Vec<String> {
    path.components()
        .skip(base.components().count())
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// `file` joined with `inner`'s parts (5.20 "navigate"/F40.6), built as text
/// rather than through `Path::join` - the same way `UncPath::display` builds
/// a share path, so the archive's own root (`inner` empty) carries a
/// trailing separator baked directly into the real `PathBuf`, exactly the
/// mechanism a share root's trailing separator already comes from (`Mount::
/// local_root`/`ShareName::root_text`), not a display-time add-on -
/// `AppState::display_path` needs no extra logic for F40.6 because of this.
/// The separator itself is `\` when `file` is a UNC path (F23.6: a share
/// always displays with `\`, on every OS) and the native separator
/// otherwise (`\` on Windows, `/` off it, F23.12 later pass T73) - the same
/// class of hardcoded-`\` bug `ops::normalize_lexically`/`archive_candidates`/
/// `cmdline::resolve_cd_target` had before this pass.
pub(crate) fn archive_path(file: &Path, inner: &[String]) -> PathBuf {
    let file_text = file.to_string_lossy();
    let sep = if looks_like_unc(&file_text) {
        '\\'
    } else {
        std::path::MAIN_SEPARATOR
    };
    let mut text = file_text.into_owned();
    if !text.ends_with(sep) {
        text.push(sep);
    }
    text.push_str(&inner.join(&sep.to_string()));
    PathBuf::from(text)
}

/// The F23.8 Error dialog text for a failed folder read (`poll_net`). `shown`
/// is the folder as the user sees it (F23.6), `share` its share.
pub fn folder_error_message(failure: &NetFailure, shown: &str, share: &ShareName) -> String {
    match failure {
        NetFailure::Net(NetError::AccessDenied(reason))
        | NetFailure::Net(NetError::Other(reason)) => cannot_open_message(shown, reason),
        NetFailure::Net(err) => net_error_message(err, share),
        NetFailure::NotFound => format!("The directory \"{shown}\" does not exist."),
        NetFailure::NotDir => format!("\"{shown}\" is not a directory."),
        NetFailure::Read(reason) => cannot_open_message(shown, reason),
    }
}

/// `Cannot open "<path>": <reason>`, or without the reason when there is none.
fn cannot_open_message(shown: &str, reason: &str) -> String {
    if reason.is_empty() {
        format!("Cannot open \"{shown}\"")
    } else {
        format!("Cannot open \"{shown}\": {reason}")
    }
}

/// F12.7's landing rule for a `cd`/typed-path navigation (`AppState::
/// open_typed_path`): the row the panel left behind
/// (`Landing::Focus(<name>)`) when `target` is `current`'s parent
/// (`settings::same_folder`, case-insensitive like every other "are these
/// two Windows folders the same" comparison in this codebase), row 0
/// (`Landing::Top`) otherwise. The same rule `run_command_line` used to work
/// out inline for its three branches (network, local-parent, local-other)
/// before this task unified them all behind `open_typed_path` + `navigate`.
fn cd_landing(current: &Path, target: &Path) -> Landing {
    let is_parent = current
        .parent()
        .is_some_and(|parent| settings::same_folder(parent, target));
    match current.file_name() {
        Some(name) if is_parent => Landing::Focus(name.to_string_lossy().into_owned()),
        _ => Landing::Top,
    }
}

/// F41.7/Q232's landing rule for `open_typed_path`'s step 0b (`AppState::
/// open_typed_path`'s `Typed::Path` case): the row the panel left behind
/// when `target` is `current`'s parent on the same server, row 0 otherwise -
/// `cd_landing`'s remote parallel, working on [`RemotePath`] rather than a
/// real Windows path.
fn remote_cd_landing(current: &RemotePath, target: &RemotePath) -> Landing {
    match (current.parent(), current.file_name()) {
        (Some(parent), Some(name)) if &parent == target => Landing::Focus(name.to_string()),
        _ => Landing::Top,
    }
}

/// [`AuthInput`]'s own credentials, if any - the shared extraction
/// `start_remote_open`/`navigate_remote`/`start_remote_check` each use to
/// fill in `PendingNav::creds` (reusing that field exactly as the share
/// navigations above already do, 5.9 "Credentials").
fn auth_creds(auth: &AuthInput) -> Option<Credentials> {
    match auth {
        AuthInput::Password(creds) => Some(creds.clone()),
        AuthInput::None => None,
    }
}

/// `start_remote_open`'s `PendingNav::shown`/F41.8 error text: the exact
/// F41.3 display text when `url_path` is already a concrete
/// [`RemotePath`] (`Absolute`), or just the server's own address
/// (`ServerKey::address_with_user`, no path) for `Home`/`HomeRelative`,
/// whose real target is not known until the request completes.
fn remote_open_shown(server: &ServerKey, url_path: &UrlPath) -> String {
    match url_path {
        UrlPath::Absolute(path) => RemoteLoc {
            server: server.clone(),
            path: path.clone(),
        }
        .shown(),
        // No user known yet (`open_url`'s own placeholder, never shown to
        // the user as a real address with an empty `user@`): falls back to
        // `address()` instead.
        _ if server.user.is_empty() => server.address(),
        _ => server.address_with_user(),
    }
}

/// F41.5's "Connect to server" dialog text: the scheme and host, plus the
/// port when it is not the scheme's default - never the user
/// (`ServerKey::address`'s own rule, worked out here directly from the
/// parsed [`RemoteUrl`] since a user may not be known yet).
fn remote_server_addr_text(url: &RemoteUrl) -> String {
    let port = url.port.unwrap_or_else(|| url.scheme.default_port());
    if port == url.scheme.default_port() {
        format!("{}://{}", url.scheme.as_str(), url.host)
    } else {
        format!("{}://{}:{}", url.scheme.as_str(), url.host, port)
    }
}

/// `Dialog::RemoteCredentials`'s own message line (T198, F41.5): "It is
/// F23.5's `Connect to server` dialog, with the same fields, buttons, keys,
/// focus rules, OK-disabled-while-blank rule and Tab order. Its text is `The
/// server "sftp://srv" needs a user name and password.`" - `server_addr` is
/// [`remote_server_addr_text`]'s own text, already carrying the "plus the
/// port when it is not the default" rule, so this just wraps it in the fixed
/// surrounding words.
pub fn remote_credentials_message(server_addr: &str) -> String {
    format!("The server \"{server_addr}\" needs a user name and password.")
}

/// F41.4's `Unknown server` dialog text (T198), split into the three pieces
/// `ui/dialogs.rs::show_host_key` needs to paint the fingerprint itself in a
/// monospace font within the one sentence (ux-review round 1 MAJOR: a
/// proportional font renders lowercase `l` and capital `I` almost
/// identically, which a base64-derived fingerprint uses freely - a misread
/// here could mean accepting a MITM'd key): the text up to and including
/// "fingerprint is ", the fingerprint itself, and everything from the
/// following "." on. Concatenating all three in order gives exactly
/// [`host_key_unknown_message`]'s own text - the port is always shown, even
/// when it is the scheme's default (unlike every other F41 text that
/// mentions a server's address), because this dialog is about the raw SSH
/// handshake, which has no notion of a "default" port of its own.
pub fn host_key_unknown_message_parts(
    server: &ServerKey,
    info: &HostKeyInfo,
) -> (String, String, String) {
    (
        format!(
            "This is the first connection to \"{}\" (port {}). Its {} key fingerprint is ",
            server.host_shown, server.port, info.key_type
        ),
        info.fingerprint.clone(),
        ". Trust this server and connect?".to_string(),
    )
}

/// F41.4's `Unknown server` dialog text, as one plain string: `This is the
/// first connection to "srv" (port 22). Its ED25519 key fingerprint is
/// SHA256:AAAA1111. Trust this server and connect?` - built from
/// [`host_key_unknown_message_parts`]'s own three pieces, so the plain-string
/// and split-for-rendering versions can never drift apart from each other.
pub fn host_key_unknown_message(server: &ServerKey, info: &HostKeyInfo) -> String {
    let (prefix, fingerprint, suffix) = host_key_unknown_message_parts(server, info);
    format!("{prefix}{fingerprint}{suffix}")
}

/// F41.4's `Warning: server key changed` dialog's first line (T198), shown
/// in `palette.error_text`: `The key of "srv" (port 22) has CHANGED since
/// you last connected. Someone may be intercepting the connection (a
/// man-in-the-middle attack), or the server's key may have been replaced by
/// its administrator.`
pub fn host_key_changed_error_text(server: &ServerKey) -> String {
    format!(
        "The key of \"{}\" (port {}) has CHANGED since you last connected. Someone may be \
intercepting the connection (a man-in-the-middle attack), or the server's key may have been \
replaced by its administrator.",
        server.host_shown, server.port
    )
}

/// F41.4's `Warning: server key changed` dialog's `ED25519 SHA256:AAAA1111`
/// value - shared by its `Trusted key:` and `Key now offered:` rows (T198,
/// ux-review round 1 MAJOR), which `ui/dialogs.rs::show_host_key` lays out
/// as a two-column `egui::Grid` (label in column 1, this value - in a
/// monospace font, so `l`/`I`/`1`/`0`/`O` stay visually distinct - in column
/// 2) rather than one combined line per key: a proportional font at two
/// different horizontal offsets (the two labels' own widths differ) made the
/// two fingerprints hard to compare character-by-character, which matters
/// because a misread here could mean accepting a MITM'd key.
pub fn host_key_fingerprint_value(info: &HostKeyInfo) -> String {
    format!("{} {}", info.key_type, info.fingerprint)
}

/// Rebuilds a [`RemoteUrl`] equivalent to the one a `RemoteOpen`/
/// `RemoteList` pending was started from, for `apply_remote_result`'s
/// `OpenFailed` arm to hand to a fresh `Dialog::RemoteCredentials`/
/// `Dialog::HostKey`. `creds` is the pending's own `PendingNav::creds` -
/// the credentials that attempt actually used, if any.
///
/// `Dialog::RemoteCredentials`'s own retry (`confirm_dialog`) only ever
/// reads `url.scheme`/`host`/`port`/`path` back out of this (never `user`/
/// `password`, which that dialog's own live fields supply instead). But
/// `Dialog::HostKey`'s Trust/Replace button restarts the connection by
/// calling `open_url(side, url)` again with this same `url` - MAJOR M1,
/// code review round 1: a `user: None, password: None` url there would
/// silently throw away a typed `sftp://bob:pw@srv` and reconnect (or, with
/// no session/saved credentials either, open the credentials dialog)
/// asking for a user name again, even though F41.4's own text ("the
/// connection starts again from the beginning") and 5.21's ("start `Open`
/// again with the same `url`") both mean *the same credentials too*. `user`
/// comes from `server.user` (empty exactly when none was ever known, F41.2/
/// F41.5's own placeholder - see `open_url`), and `password` from `creds`;
/// `RemoteUrl`'s own `Debug` already redacts it.
fn rebuild_remote_url(
    server: &ServerKey,
    url_path: &UrlPath,
    creds: Option<&Credentials>,
) -> RemoteUrl {
    RemoteUrl {
        scheme: server.scheme,
        user: (!server.user.is_empty()).then(|| server.user.clone()),
        password: creds.map(|c| c.password.clone()),
        host: server.host_shown.clone(),
        port: Some(server.port),
        path: url_path.clone(),
    }
}

/// The `(ServerKey, UrlPath)` a `RemoteOpen`/`RemoteList` pending was
/// started from, for `rebuild_remote_url` above. A `RemoteList`'s own
/// `RemoteLoc` already carries a concrete, absolute path, so it is given
/// back as `UrlPath::Absolute` unchanged.
fn pending_remote_identity(kind: &PendingKind) -> (ServerKey, UrlPath) {
    match kind {
        PendingKind::RemoteOpen { server, url_path } => (server.clone(), url_path.clone()),
        PendingKind::RemoteList(loc) => (loc.server.clone(), UrlPath::Absolute(loc.path.clone())),
        // Review BLOCKER B1: a `Mkdir` request's own connect/reconnect
        // failure reopens the HostKey/Credentials dialog exactly like a
        // `RemoteList`'s does, landing back in `parent` (the folder the
        // mkdir was attempted in) rather than the not-yet-created
        // `attempted` path - the mkdir itself is simply abandoned; the user
        // can press F7 again once reconnected.
        PendingKind::RemoteMkdir { parent, .. } => (
            parent.server.clone(),
            UrlPath::Absolute(parent.path.clone()),
        ),
        _ => unreachable!(
            "OpenFailed only ever arrives for a RemoteOpen/RemoteList/RemoteMkdir pending \
(CheckTarget maps a reconnect failure to Checked(Err(NeedsSignIn)) in remote/worker.rs instead)"
        ),
    }
}

/// `Dialog::Credentials`'s error line (5.9/5.11 "Credentials"): `Some` only
/// once credentials were actually tried and refused again
/// (`creds.is_some()`, the `AppState::poll_net` call's own `pending.creds`),
/// `None` the first time the dialog opens for a share/server.
fn credentials_retry_error(creds: Option<&Credentials>, reason: &str) -> Option<String> {
    creds.map(|_| {
        if reason.is_empty() {
            "The user name or password was not accepted".to_string()
        } else {
            format!("The user name or password was not accepted: {reason}")
        }
    })
}

/// The safe default `Launcher` behind `AppState::launcher` (see that field's
/// doc comment): it refuses every request and starts nothing.
struct NoLauncher;

impl Launcher for NoLauncher {
    fn launch(&self, _request: &LaunchRequest) -> Result<(), String> {
        Err("Launching programs is disabled in this build (no launcher configured).".to_string())
    }
}

/// The safe default `Trasher` behind `AppState::trasher_factory` (see that
/// field's doc comment): a zero-sized, stateless unit struct whose `trash()`
/// always refuses. Unlike `ops::delete::SystemTrash`, this never touches the
/// filesystem or the real Recycle Bin, so a delete job submitted against a
/// forgotten-to-override `trasher_factory` (in some future test, say) fails
/// loudly per item instead of silently deleting real files - DESIGN.md's
/// "Tests must never send anything to the real Recycle Bin" rule, enforced
/// structurally rather than by every test author remembering to override the
/// factory.
#[derive(Debug, Default, Clone, Copy)]
struct NoTrasher;

impl Trasher for NoTrasher {
    fn trash(&self, _path: &Path) -> Result<(), String> {
        Err("no trasher configured".to_string())
    }
}

/// A reasonable default page size for PageUp/PageDown before `ui/panel_view.rs`
/// (T7) measures the real visible row count from the panel's height.
const DEFAULT_PAGE_ROWS: usize = 20;

/// F37.2's message when either panel is not showing a single file to
/// compare - a share list, a directory, `[..]`, or an empty panel, on
/// either side.
const COMPARE_CURSOR_ERROR: &str = "To compare, put the cursor on a file in both panels.";

/// F51's read-only view of `side`'s pending connect (5.28, Q315):
/// `AppState::connecting_view` is the only way to get one. `title` is the
/// same text `AppState::pending_status` already shows on the status line
/// (`PendingNav::status`); `lines` is the request's own connect log so far,
/// oldest first. `ui/panel_view.rs` (T270) is the one place that renders
/// this.
pub struct ConnectingView<'a> {
    pub title: &'a str,
    pub lines: &'a [ConnectLine],
}

impl AppState {
    /// Builds the initial app state from two already-opened panels (F1.1):
    /// left active, no dialog open, no jobs. `jobs` is built with a no-op
    /// repaint callback, which keeps this constructor usable by every
    /// egui-free test (this module's own, `tests/app.rs`, ...) without a
    /// live `egui::Context` to hand it. `main.rs` (via `ui/mod.rs`) uses
    /// [`AppState::new_with_repaint`] instead, so the real app is never left
    /// running with a no-op callback.
    pub fn new(left: PanelState, right: PanelState) -> Self {
        Self::new_with_repaint(left, right, Arc::new(|| {}))
    }

    /// Same as [`AppState::new`], but with `jobs`'s `JobQueue` built with
    /// `repaint` from the start, instead of a no-op placeholder swapped out
    /// later. `main.rs` calls this with `ctx.request_repaint()` (via
    /// `eframe::CreationContext::egui_ctx`, available before
    /// `CommanderApp::new` ever runs) so a job's progress/conflict/finished
    /// events always wake the UI, from the very first job that could
    /// possibly be submitted - no "replace the queue's callback on the
    /// first frame" step (and the invariant that nothing can submit a job
    /// before then) to keep relying on. `trasher_factory` defaults to
    /// [`NoTrasher`], never `SystemTrash` - see [`AppState`]'s
    /// `trasher_factory` field doc for why, and for which tests must
    /// overwrite it before dispatching `Command::Delete` to actually
    /// exercise F5's delete.
    pub fn new_with_repaint(
        left: PanelState,
        right: PanelState,
        repaint: Arc<dyn Fn() + Send + Sync>,
    ) -> Self {
        let (net_tx, net_rx) = mpsc::channel();
        let (archive_tx, archive_rx) = mpsc::channel();
        let (remote_tx, remote_rx) = mpsc::channel();
        let (remote_check_tx, remote_check_rx) = mpsc::channel();
        let (connect_log_tx, connect_log_rx) = mpsc::channel();
        let (edit_tx, edit_rx) = mpsc::channel();
        let (embed_tx, embed_rx) = mpsc::channel();
        let job_repaint = repaint.clone();
        Self {
            left,
            right,
            active: Side::Left,
            dialog: None,
            jobs: JobQueue::new(Box::new(move || job_repaint())),
            ops: OpsStripState::default(),
            page_rows: DEFAULT_PAGE_ROWS,
            settings: Settings::default(),
            settings_location: None,
            os_theme: OsTheme::Unknown,
            trasher_factory: Box::new(|| Box::new(NoTrasher)),
            shift_sweep: None,
            search: None,
            settings_window: None,
            settings_focus_request: false,
            pending_errors: VecDeque::new(),
            drives: Vec::new(),
            list_drives_fn: list_drives,
            drive_menu: None,
            volume_labels: VolumeLabels::disabled(),
            bookmark_menu: None,
            history_menu: None,
            queue_window: false,
            queue_focus_request: false,
            key_help_window: false,
            key_help_focus_request: false,
            viewers: Vec::new(),
            next_viewer_id: 1,
            app_host: Arc::new(NoAppHost),
            embed_tx,
            embed_rx,
            temp_files: TempFiles::new(crate::archive::temp::session_dir()),
            compares: Vec::new(),
            next_compare_id: 1,
            exit_approved: false,
            command_line: String::new(),
            command_line_pending_enter: None,
            deferred_post_enter_events: Vec::new(),
            deferred_post_enter_events_replayed: 0,
            command_line_focus_request: false,
            pending_dialog_enter: false,
            dialog_enter_focus_grace_used: false,
            deferred_dialog_focus_move_events: Vec::new(),
            dialog_focus_move_split_pre_focus: None,
            dialog_focus_move_split_grace_used: false,
            settings_pending_enter: false,
            launcher: Box::new(NoLauncher),
            net_backend: Arc::new(NoNetBackend),
            mounts: Mounts::default(),
            net_timeout: NET_TIMEOUT,
            path_edit: None,
            pending_clipboard_text: None,
            pending_drag_out: None,
            pending_context_menu: None,
            refresh_on_focus: false,
            net_pending: [None, None],
            net_next_id: 1,
            net_tx,
            net_rx,
            archive_tx,
            archive_rx,
            remote_tx,
            remote_rx,
            remote_check_tx,
            remote_check_rx,
            transfer_check: None,
            connect_log_tx,
            connect_log_rx,
            cancelled_ids: HashSet::new(),
            results_applied: 0,
            remote_connector: Arc::new(NoRemoteConnector),
            known_hosts: KnownHosts::default(),
            secrets: Arc::new(NoSecretStore),
            sessions: Arc::new(Sessions::new()),
            remote_credentials: HashMap::new(),
            saved_password_keys: HashSet::new(),
            session_credentials: HashMap::new(),
            edit_watches: Vec::new(),
            next_edit_watch_id: 1,
            edit_tx,
            edit_rx,
            edit_poll: EDIT_POLL,
            repaint,
            last_group_mask: "*.*".to_string(),
            find: None,
            find_focus_request: false,
            main_focus_request: false,
            find_last_form: None,
        }
    }

    /// The currently active panel.
    pub fn active_panel(&self) -> &PanelState {
        match self.active {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    /// The currently active panel, mutably.
    pub fn active_panel_mut(&mut self) -> &mut PanelState {
        match self.active {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    /// A clone of the repaint callback (T155) - `ui/compare_view.rs` needs
    /// one to pass to `Compare::ensure_hex` when F2 first switches a compare
    /// window to Hex mode (F37.12's lazy build), the same callback
    /// `open_compare` already passes to `Compare::open`. `self.repaint`
    /// itself stays private, mirroring `current_theme`'s own "a small
    /// accessor for the `ui` layer, rather than a public field" shape.
    pub fn repaint(&self) -> Arc<dyn Fn() + Send + Sync> {
        self.repaint.clone()
    }

    /// The theme colours the app should be showing *this frame* (T29,
    /// DESIGN.md section 5.2 "Colours (F9)", changed by 5.4 "Settings OK
    /// (F10, F14)"): while the Settings window (`settings_window`) is open,
    /// the draft's own combo selection, resolved with `self.os_theme` (F9.3's
    /// live preview - so `System` in the open window follows the OS live
    /// too, F9.11); otherwise the saved, active theme
    /// (`settings.theme.active_sel()`), resolved the same way. Both routes
    /// go through `ThemeSettings::colors`, which is what actually resolves
    /// `ThemeSel::System` against `os` (F9.2) - this method itself only
    /// decides *which* selection to resolve.
    pub fn current_theme(&self) -> ThemeColors {
        match &self.settings_window {
            Some(draft) => draft.settings.theme.colors(draft.selected, self.os_theme),
            None => self
                .settings
                .theme
                .colors(self.settings.theme.active_sel(), self.os_theme),
        }
    }

    /// `dispatch`'s own preamble (DESIGN.md section 5.2's dispatch-order
    /// rules), factored out so [`AppState::find_go_to`] (F50.16) can run the
    /// exact same code for its own navigation, which is not itself a
    /// `dispatch` call (it is invoked from the separate Find Files window)
    /// but still needs "a Shift sweep ends, and a quick search, the drive
    /// menu, the bookmark popup and the history popup close" (F50.16) before
    /// it acts.
    ///
    /// - F7.4: any command that isn't itself a `Select*` ends whatever
    ///   Shift sweep is currently in progress, so a later, fresh
    ///   Shift+movement sequence works out its own `s` again instead of
    ///   reusing a stale one.
    /// - F8.11: any command that isn't itself one of the `QuickSearch*` ones
    ///   closes an open search first, and then still runs normally - this is
    ///   what makes, for example, `Command::Enter` both close the search
    ///   *and* do its own normal thing on the cursor row it left behind
    ///   (F8.10), and `Command::SwitchPanel`/`Command::OpenSettings`/etc.
    ///   close the search before doing anything else (F8.12's "Opening
    ///   Settings closes any open search").
    /// - F20.3/5.8: any command that isn't a `DriveMenu*` one closes an open
    ///   drive menu first. The keyboard never reaches this case (keys go to
    ///   the menu instead, 5.8 "Keyboard"), but direct callers can.
    /// - 5.10: the bookmark popup's own version of the rule above - any
    ///   command that isn't a `Bookmark*` one closes it first.
    /// - 5.17 (F30): the history popup's own version of the two rules
    ///   above - any command that isn't a `History*` one closes it first.
    ///   At most one of the three popups is ever open (the keyboard never
    ///   sends any of them across - each popup takes every key - but direct
    ///   callers and tests can), so closing all three unconditionally this
    ///   way is safe.
    /// - F50.16: cancels the path field's edit mode, if any is open -
    ///   `dispatch` itself never runs while that is the case (`ui/mod.rs`
    ///   routes keys to `handle_path_edit_keyboard` instead, never
    ///   `handle_panel_keyboard`/`dispatch`, while it is), but `find_go_to`
    ///   is reached from a different window entirely and has no such
    ///   guarantee.
    fn end_sweep_and_close_popups(&mut self, cmd: &Command) {
        if !matches!(
            cmd,
            Command::SelectUp
                | Command::SelectDown
                | Command::SelectPageUp
                | Command::SelectPageDown
        ) {
            self.end_shift_sweep();
        }
        if self.search.is_some() && !is_quick_search_command(cmd) {
            self.search = None;
        }
        if self.drive_menu.is_some() && !is_drive_menu_command(cmd) {
            self.drive_menu = None;
        }
        if self.bookmark_menu.is_some() && !is_bookmark_command(cmd) {
            self.bookmark_menu = None;
        }
        if self.history_menu.is_some() && !is_history_command(cmd) {
            self.history_menu = None;
        }
        self.cancel_path_edit();
    }

    /// Applies one command to the active panel (or, for `SwitchPanel`, to
    /// `self.active`). Ignored entirely while a dialog is open, per the
    /// "Keyboard" rule in DESIGN.md section 5 (while a dialog is open only
    /// the dialog gets input).
    pub fn dispatch(&mut self, cmd: Command) {
        if self.dialog.is_some() {
            return;
        }

        // F51.8 (Q322, 5.28 "The `Command` guard"): while the active panel
        // shows the Connecting view, a command that only reads/changes its
        // listing, cursor or marks does nothing at all - not even the
        // shift-sweep/quick-search/popup bookkeeping below, since the
        // listing underneath is not what the user currently sees.
        // `Command::CancelConnect` itself is explicitly not in that set
        // (`Command::reads_listing`), so it is never blocked by its own
        // guard.
        if cmd.reads_listing() && self.connecting_view(self.active).is_some() {
            return;
        }

        self.end_sweep_and_close_popups(&cmd);

        // F23.14 "Working in the share list" (T81): while the active panel
        // shows a share list, marking, `MkDir`, `Copy`, `Move`, `Delete`,
        // `View` and `Edit` do nothing at all - no dialog, no error, and
        // nothing else changes. `GoUp`/`GoRoot` already do nothing there
        // through `floor` (F23.4), so they need no guard here, and `Enter`
        // is not guarded either - `enter_row` (below) handles a share list
        // itself.
        if is_blocked_in_share_list(&cmd) && self.share_list_server(self.active).is_some() {
            return;
        }

        // F40.9 "Read-only: what is refused" (T185): the active panel's own
        // write guard, the archive analogue of the share-list guard just
        // above - `MkDir` (F7), `Move` (F6), `Delete` (F8) and `Edit` (F4)
        // show the fixed read-only message and change nothing while the
        // active panel is inside an archive. `Copy` is not here: F5 is the
        // one write-ish command F40.7 allows inside an archive, and
        // `Command::Copy`'s own arm below only refuses the *other* panel as
        // a target. `View` is not here either - F3 on a member file is
        // F40.8's job (T186's `Unpack`), not a refusal.
        if is_blocked_in_archive(&cmd) {
            if let Some(ix) = self.active_panel().archive.clone() {
                let shown = self.display_path(&ix.file);
                self.show_error(read_only_message(&shown));
                return;
            }
        }

        match cmd {
            Command::CursorUp => self.active_panel_mut().move_cursor(-1),
            Command::CursorDown => self.active_panel_mut().move_cursor(1),
            Command::PageUp => {
                let page = self.page_rows as isize;
                self.active_panel_mut().move_cursor(-page);
            }
            Command::PageDown => {
                let page = self.page_rows as isize;
                self.active_panel_mut().move_cursor(page);
            }
            Command::Home => self.active_panel_mut().cursor_home(),
            Command::End => self.active_panel_mut().cursor_end(),
            Command::SwitchPanel => {
                // F1.9: switching panels never touches either panel's
                // cursor, only which one is active.
                self.active = match self.active {
                    Side::Left => Side::Right,
                    Side::Right => Side::Left,
                };
            }
            Command::Enter => {
                let side = self.active;
                self.enter_row(side);
            }
            // F23.15 (T94): `plan_up` is asked first, so Backspace and
            // Ctrl+PageUp in a local folder, and inside a share above its
            // root, are unchanged. Only when the panel is exactly at a
            // share's root (`plan_up` is `None` there, F23.4) does this go
            // up again, to that server's share list, through the same
            // `open_server`/`start_share_list` path `cd \\server` uses
            // (`share_root_server`). Everywhere else `plan_up` is also
            // `None` - a drive root, a share list's own root - and this is
            // a no-op, as before.
            // 5.21 "Order of checks" (F41): a remote panel's own parent
            // (nothing at `/`, F1.3) is checked before the local/share
            // rules below.
            Command::GoUp => {
                let side = self.active;
                if let Some(loc) = self.active_panel().remote.clone() {
                    if let Some((parent, landing)) = Self::remote_parent(&loc) {
                        self.navigate_remote(side, loc.server, parent, landing);
                    }
                } else if let Some(plan) = self.active_panel().plan_up() {
                    self.navigate_plan(side, Some(plan));
                } else if let Some(server) = self.share_root_server(side) {
                    self.open_server(side, server);
                }
            }
            // F11.6: `Command::Enter` (reused for Ctrl+PageDown) already
            // covers F11.5, so this is the only new dispatch arm T33 adds.
            // F41: a remote panel's own root (Ctrl+\, "does nothing when
            // the panel is already there") is checked first, same order as
            // `Command::GoUp` above.
            Command::GoRoot => {
                let side = self.active;
                if let Some(loc) = self.active_panel().remote.clone() {
                    if !loc.path.is_root() {
                        self.navigate_remote(side, loc.server, RemotePath::root(), Landing::Top);
                    }
                } else {
                    let plan = self.active_panel().plan_root();
                    self.navigate_plan(side, plan);
                }
            }
            Command::ToggleMark => {
                let side = self.active;
                let idx = self.panel(side).cursor;
                let was_marked = self.panel(side).is_marked(idx);
                self.panel_mut(side).toggle_mark();
                self.start_dir_size_if_turned_on(side, idx, was_marked);
            }
            Command::ToggleMarkAndDown => {
                let side = self.active;
                let idx = self.panel(side).cursor;
                let was_marked = self.panel(side).is_marked(idx);
                let panel = self.panel_mut(side);
                panel.toggle_mark();
                panel.move_cursor(1);
                self.start_dir_size_if_turned_on(side, idx, was_marked);
            }
            // F2.1: opens the "Create directory" dialog, prefilled from the
            // cursor item per Q1 (confirmed): a file or directory (not `..`)
            // prefills its display name (extension stripped for files, via
            // `Entry::display_name`, the same split `fs/entry.rs` already
            // uses for the Name column); `..` or an empty panel leaves the
            // field empty. `ui/dialogs.rs`'s text field selects all of it.
            Command::MkDir => {
                let panel = self.active_panel();
                let text = panel
                    .entries
                    .get(panel.cursor)
                    .filter(|entry| entry.kind != EntryKind::Parent)
                    .map(|entry| entry.display_name().to_string())
                    .unwrap_or_default();
                self.replace_dialog(Dialog::MkDir { text, error: None });
            }
            // F3.1: opens the Copy confirm dialog for the active panel's
            // targets (F1.13 - "F5 with no target does nothing" is exactly
            // `targets()` returning empty here). The prefill rule
            // (`transfer_prefill`) uses the *other* (inactive) panel's shown
            // path (F23.6's `display_path`, not the raw local/mount path),
            // per F3.1/F4.1: "otherwise: `<other panel path>` followed by a
            // trailing separator". `sources`/`text` are fixed at dialog-open
            // time; `confirm_dialog`'s `Dialog::Transfer` arm re-resolves
            // `text` against them once the user confirms.
            Command::Copy => {
                let sources = self.active_panel().targets();
                if !sources.is_empty() {
                    // F23.14 "F5/F6 into a share list" (T81): the *inactive*
                    // panel, not the active one dispatch already guarded
                    // above, is checked here - a share list in the other
                    // panel is not a valid Copy/Move target.
                    if self.share_list_server(self.inactive_side()).is_some() {
                        let message = not_a_folder_target_message(
                            &self.display_path(&self.inactive_panel().path),
                        );
                        self.show_error(message);
                    } else if self.inactive_panel().archive.is_some() {
                        // F40.9 "F5/F6 into an archive": mirrors the share-
                        // list check just above - the *inactive* panel being
                        // inside an archive is not a valid Copy/Move target
                        // either.
                        let shown = self.display_path(&self.inactive_panel().path);
                        self.show_error(copy_into_message(OpKind::Copy, &shown));
                    } else {
                        let single_kind = single_source_kind(self.active_panel(), &sources);
                        let other_display = self.display_path(&self.inactive_panel().path);
                        let text = transfer_prefill(&other_display, &sources, single_kind);
                        let source_remote = self.active_panel().remote.clone();
                        self.replace_dialog(Dialog::Transfer {
                            kind: OpKind::Copy,
                            sources,
                            source_remote,
                            text,
                            error: None,
                            checking: None,
                        });
                    }
                }
            }
            // F4.1: opens the same `Dialog::Transfer` machinery as
            // `Command::Copy` above (F1.13's "F6 with no target does
            // nothing"; the same `transfer_prefill` rule per F4.1's "prefilled
            // the same way as F3.1") - only `kind` differs, which
            // `confirm_dialog` uses to submit a move job instead of a copy
            // job.
            Command::Move => {
                let sources = self.active_panel().targets();
                if !sources.is_empty() {
                    // F23.14 "F5/F6 into a share list" (T81): see
                    // `Command::Copy` above.
                    if self.share_list_server(self.inactive_side()).is_some() {
                        let message = not_a_folder_target_message(
                            &self.display_path(&self.inactive_panel().path),
                        );
                        self.show_error(message);
                    } else if self.inactive_panel().archive.is_some() {
                        // F40.9 "F5/F6 into an archive": see `Command::Copy`
                        // above.
                        let shown = self.display_path(&self.inactive_panel().path);
                        self.show_error(copy_into_message(OpKind::Move, &shown));
                    } else {
                        let single_kind = single_source_kind(self.active_panel(), &sources);
                        let other_display = self.display_path(&self.inactive_panel().path);
                        let text = transfer_prefill(&other_display, &sources, single_kind);
                        let source_remote = self.active_panel().remote.clone();
                        self.replace_dialog(Dialog::Transfer {
                            kind: OpKind::Move,
                            sources,
                            source_remote,
                            text,
                            error: None,
                            checking: None,
                        });
                    }
                }
            }
            // F5.1: opens the delete confirm dialog for the active panel's
            // targets (F1.13 - "F8/Delete with no target does nothing" is
            // exactly `targets()` returning empty here, same shape as
            // `Command::Copy`/`Command::Move` above). `sources` is fixed at
            // dialog-open time; `confirm_dialog`'s `Dialog::ConfirmDelete`
            // arm reads it back on Yes to build the delete job. `message` is
            // computed once, here, from the panel's already-known `EntryKind`
            // for a single target (never by asking the filesystem, and never
            // recomputed later by `ui/dialogs.rs`) - see
            // [`confirm_delete_message`]'s doc comment. `permanent` (F23.7,
            // Q89) is `true` whenever the active panel is in a network
            // folder, which also picks [`confirm_permanent_delete_message`]'s
            // wording instead.
            Command::Delete => {
                let panel = self.active_panel();
                let sources = panel.targets();
                if !sources.is_empty() {
                    let is_directory = single_source_kind(panel, &sources) == Some(EntryKind::Dir);
                    // F41.11 (T200): a remote panel has no Recycle Bin
                    // either, exactly like a network share (F23.7's
                    // `permanent`, Q89's parallel for F41).
                    let permanent = self.mounts.is_network(&panel.path) || panel.remote.is_some();
                    let message = if permanent {
                        confirm_permanent_delete_message(&sources, is_directory)
                    } else {
                        confirm_delete_message(&sources, is_directory)
                    };
                    self.replace_dialog(Dialog::ConfirmDelete {
                        sources,
                        message,
                        permanent,
                    });
                }
            }
            // F45.1/F45.2: opens the Pack confirm dialog for the active
            // panel's targets (F1.13 - "no target means nothing happens" is
            // exactly `targets()` returning empty here, same shape as
            // `Command::Copy`/`Command::Move`/`Command::Delete` above). The
            // dispatch guards above already cover F45.2 steps 1-2 (the
            // active panel's own share-list/archive refusals); this arm
            // covers the rest, in F45.2's exact order: step 3 (no target),
            // step 4 (the active panel is remote), step 5 (the inactive
            // panel is a share list), step 6 (the inactive panel is inside
            // an archive, `copy_into_message` with the `pack` verb) and
            // step 7 (the inactive panel is remote). Shares (F23) are
            // refused on neither side (Q258) - there is no guard for them
            // here, on either panel.
            Command::Pack => {
                let sources = self.active_panel().targets();
                if !sources.is_empty() {
                    if self.active_panel().remote.is_some() {
                        self.show_error(PACK_REMOTE_SOURCE_ERROR.to_string());
                    } else if self.share_list_server(self.inactive_side()).is_some() {
                        let message = not_a_folder_target_message(
                            &self.display_path(&self.inactive_panel().path),
                        );
                        self.show_error(message);
                    } else if self.inactive_panel().archive.is_some() {
                        let shown = self.display_path(&self.inactive_panel().path);
                        self.show_error(copy_into_message(OpKind::Pack, &shown));
                    } else if self.inactive_panel().remote.is_some() {
                        let shown = self.display_path(&self.inactive_panel().path);
                        self.show_error(pack_into_remote_message(&shown));
                    } else {
                        let single = single_source_entry(self.active_panel(), &sources);
                        let active_shown = self.display_path(&self.active_panel().path);
                        let name = default_archive_name(single, &active_shown);
                        let folder = self.inactive_panel().path.clone();
                        let folder_shown = self.display_path(&folder);
                        let level = self.settings.pack.effective_level();
                        self.replace_dialog(Dialog::Pack {
                            sources,
                            folder,
                            folder_shown,
                            name,
                            level,
                            error: None,
                        });
                    }
                }
            }
            // F49.1/F49.2/F49.3: opens the Mark/Unmark dialog for the active
            // panel. The dispatch guards above already cover the share-list
            // refusal (`is_blocked_in_share_list`, F49.2) - archive (F40) and
            // remote (F41) panels are not refused (F49.2's "marking works
            // there as with Insert"), so this arm always opens the dialog.
            // `text` is prefilled with the mask last confirmed with OK, by
            // either Num+ or Num- (F49.7) - `*.*` before the first OK
            // (`AppState::new`/`new_with_repaint`).
            Command::MarkGroup => {
                self.replace_dialog(Dialog::MarkGroup {
                    mark: true,
                    text: self.last_group_mask.clone(),
                });
            }
            Command::UnmarkGroup => {
                self.replace_dialog(Dialog::MarkGroup {
                    mark: false,
                    text: self.last_group_mask.clone(),
                });
            }
            // F50.1: opens the (non-modal) Find Files window, or brings it
            // to the front if one is already open (Q290). Works in every
            // panel kind (F50.1) - not blocked by `is_blocked_in_share_list`/
            // `is_blocked_in_archive` above, since what can be searched is
            // only checked on Start (F50.5).
            Command::FindFiles => self.open_find(),
            // F10.1/F10.3: opens the (non-modal) Settings window with a
            // draft copy of the current settings (F6.3 - the window edits a
            // draft, never `self.settings` directly), unless it is already
            // open, in which case this only asks the UI to bring it to the
            // front, keeping its draft untouched (F10.3). While a *modal*
            // dialog is open, `dispatch`'s guard above already returns before
            // this arm ever runs (F6.1/F10.7: "While a modal dialog is open,
            // Settings cannot be opened either").
            Command::OpenSettings => {
                if self.settings_window.is_some() {
                    self.settings_focus_request = true;
                    return;
                }
                // F6.12: "prefilled with the current settings folder as an
                // absolute path". With no settings location at all (F6.9,
                // `APPDATA` unset), there is no folder to prefill; the
                // `Settings file` section renders as disabled instead of
                // reading this field (`ui/settings_view.rs`).
                let folder_text = self
                    .settings_location
                    .as_ref()
                    .map(|loc| loc.folder.display().to_string())
                    .unwrap_or_default();
                self.settings_window = Some(Box::new(SettingsDraft {
                    settings: self.settings.clone(),
                    selected: self.settings.theme.active_sel(),
                    folder_text,
                    error: None,
                    // F14.3: every fresh open starts on `General`.
                    tab: SettingsTab::General,
                }));
            }
            // F7.1/F7.2: Shift+Up/Down apply one row's worth of the sweep
            // (`apply_select`'s `delta` mirrors `CursorUp`/`CursorDown`'s).
            Command::SelectUp => self.apply_select(-1),
            Command::SelectDown => self.apply_select(1),
            // F7.3: Shift+PageUp/PageDown apply a page's worth of the sweep,
            // the same `page_rows` size PageUp/PageDown (without Shift) use.
            Command::SelectPageUp => {
                let page = self.page_rows as isize;
                self.apply_select(-page);
            }
            Command::SelectPageDown => {
                let page = self.page_rows as isize;
                self.apply_select(page);
            }
            // F8.1/F8.2: opens the search (if it isn't already open) with
            // `c` as its whole query, or appends `c` to an already-open
            // one, then re-runs it from the cursor row, including it
            // (F8.5).
            Command::QuickSearchType(c) => self.quick_search_type(c),
            // F8.8.
            Command::QuickSearchBackspace => self.quick_search_backspace(),
            // F8.7: skips the cursor row itself (`include_from = false`).
            Command::QuickSearchNext => self.quick_search_apply(SearchDir::Forward, false),
            Command::QuickSearchPrev => self.quick_search_apply(SearchDir::Backward, false),
            // F8.9: the cursor and marks are left exactly as the search left
            // them - this arm touches nothing but `self.search` itself.
            Command::QuickSearchClose => self.search = None,
            // F20.1: Alt+F1/Alt+F2 (5.8 "Dispatch").
            Command::DriveMenu(side) => self.toggle_drive_menu(side),
            // F20.3: the highlight moves stop at the first/last entry (no
            // wrap-around). All of these are ignored while no menu is open.
            // T122: each bumps `nav_generation` too, even when it leaves
            // `highlighted` unchanged (already at that edge) - see
            // `DriveMenu::nav_generation`'s own doc comment.
            Command::DriveMenuUp => {
                if let Some(menu) = &mut self.drive_menu {
                    menu.highlighted = menu.highlighted.saturating_sub(1);
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::DriveMenuDown => {
                if let Some(menu) = &mut self.drive_menu {
                    let last = menu.drives.len().saturating_sub(1);
                    menu.highlighted = (menu.highlighted + 1).min(last);
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::DriveMenuHome => {
                if let Some(menu) = &mut self.drive_menu {
                    menu.highlighted = 0;
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::DriveMenuEnd => {
                if let Some(menu) = &mut self.drive_menu {
                    menu.highlighted = menu.drives.len().saturating_sub(1);
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::DriveMenuChoose => {
                if let Some(index) = self.drive_menu.as_ref().map(|menu| menu.highlighted) {
                    self.choose_drive(index);
                }
            }
            Command::DriveMenuClose => self.close_drive_menu(),
            // F20.3: a letter chooses the listed drive with that letter
            // (case-insensitive); an unlisted letter does nothing and the
            // menu stays open.
            Command::DriveMenuLetter(letter) => {
                let index = self.drive_menu.as_ref().and_then(|menu| {
                    menu.drives
                        .iter()
                        .position(|drive| drive_letter(drive) == Some(letter.to_ascii_uppercase()))
                });
                if let Some(index) = index {
                    self.choose_drive(index);
                }
            }
            // F22.1-F22.4: F3 and F4 open the cursor's file (5.8 "Dispatch").
            // T186/5.20 "Dispatch guards": inside an archive, F3 starts an
            // Unpack for `UnpackFor::View` instead - F4 needs no such split,
            // since `Edit` is already one of `is_blocked_in_archive`'s
            // commands and never reaches here from inside an archive at all.
            // 5.21 "Order of checks" (F41, T201): the remote check comes
            // before the archive one (a panel is never both at once, but
            // this keeps the same order every other dispatch arm uses).
            Command::View => {
                let side = self.active;
                if self.active_panel().remote.is_some() {
                    self.start_remote_download(side, For::View);
                } else if self.active_panel().archive.is_some() {
                    self.start_unpack(side, UnpackFor::View);
                } else {
                    self.open_cursor_file(OpenKey::View);
                }
            }
            Command::Edit => {
                let side = self.active;
                if self.active_panel().remote.is_some() {
                    self.start_remote_download(side, For::Edit);
                } else {
                    self.open_cursor_file(OpenKey::Edit);
                }
            }
            // F24.1: Ctrl+D's toggle (5.10 "Dispatch").
            Command::BookmarkMenu => self.toggle_bookmark_menu(),
            // F24.3: the highlight moves stop at the first/last entry (no
            // wrap-around), against `self.settings.bookmarks.paths`, not any
            // copy on the menu itself. All of these are ignored while no
            // popup is open.
            // T122: each bumps `nav_generation` too, even when it leaves
            // `highlighted` unchanged (already at that edge) - see
            // `DriveMenu::nav_generation`'s own doc comment.
            Command::BookmarkUp => {
                if let Some(menu) = &mut self.bookmark_menu {
                    menu.highlighted = menu.highlighted.saturating_sub(1);
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::BookmarkDown => {
                let last = self.settings.bookmarks.paths.len().saturating_sub(1);
                if let Some(menu) = &mut self.bookmark_menu {
                    menu.highlighted = (menu.highlighted + 1).min(last);
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::BookmarkHome => {
                if let Some(menu) = &mut self.bookmark_menu {
                    menu.highlighted = 0;
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::BookmarkEnd => {
                let last = self.settings.bookmarks.paths.len().saturating_sub(1);
                if let Some(menu) = &mut self.bookmark_menu {
                    menu.highlighted = last;
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            // F24.4: with a non-empty list, go to the highlighted bookmark.
            // With no bookmarks (or no popup open), this does nothing and
            // the popup (if any) stays open.
            Command::BookmarkJump => {
                if let Some(highlighted) = self.bookmark_menu.as_ref().map(|menu| menu.highlighted)
                {
                    if !self.settings.bookmarks.paths.is_empty() {
                        self.jump_to_bookmark(highlighted);
                    }
                }
            }
            // F24.3/F24.8: Esc.
            Command::BookmarkClose => self.close_bookmark_menu(),
            // F24.5: appends the panel's current folder (as its shown path,
            // F23.6) unless it is already bookmarked, in which case the
            // existing entry is highlighted instead and nothing is saved.
            Command::BookmarkAdd => {
                if let Some(side) = self.bookmark_menu.as_ref().map(|menu| menu.side) {
                    let text = self.display_path(&self.side_panel(side).path);
                    let (index, added) = self.settings.bookmarks.add(&text);
                    if let Some(menu) = &mut self.bookmark_menu {
                        menu.highlighted = index;
                    }
                    if added {
                        self.save_bookmarks();
                    }
                }
            }
            // F24.6: removes the highlighted bookmark at once (no
            // confirmation, Q107). The highlight moves to the bookmark that
            // took its place, or to the new last one (0 for an empty list).
            // F24.6/F41.17 (task T208): its saved password, if any, goes too
            // - but only once no other bookmark still names the same
            // scheme/user/host/port (`forget_orphaned_password`).
            Command::BookmarkRemove => {
                if let Some(highlighted) = self.bookmark_menu.as_ref().map(|menu| menu.highlighted)
                {
                    if let Some(removed) = self.settings.bookmarks.paths.get(highlighted).cloned() {
                        if self.settings.bookmarks.remove(highlighted) {
                            let last = self.settings.bookmarks.paths.len().saturating_sub(1);
                            if let Some(menu) = &mut self.bookmark_menu {
                                menu.highlighted = highlighted.min(last);
                            }
                            self.save_bookmarks();
                            self.forget_orphaned_password(&removed);
                        }
                    }
                }
            }
            // F24.6: Ctrl+Up/Ctrl+Down swap the highlighted bookmark with
            // its neighbour above/below, doing nothing at that edge.
            Command::BookmarkMoveUp => {
                if let Some(highlighted) = self.bookmark_menu.as_ref().map(|menu| menu.highlighted)
                {
                    if let Some(index) = self.settings.bookmarks.move_entry(highlighted, true) {
                        if let Some(menu) = &mut self.bookmark_menu {
                            menu.highlighted = index;
                        }
                        self.save_bookmarks();
                    }
                }
            }
            Command::BookmarkMoveDown => {
                if let Some(highlighted) = self.bookmark_menu.as_ref().map(|menu| menu.highlighted)
                {
                    if let Some(index) = self.settings.bookmarks.move_entry(highlighted, false) {
                        if let Some(menu) = &mut self.bookmark_menu {
                            menu.highlighted = index;
                        }
                        self.save_bookmarks();
                    }
                }
            }
            // F41.17 (Q230, task T208): Ctrl+P toggles a saved password for
            // the highlighted bookmark.
            Command::BookmarkTogglePassword => self.toggle_bookmark_password(),
            // F28.2 (5.16 "Dispatch"): the active panel's own column key
            // toggles its direction, another column's key switches to that
            // column, ascending. A pure, instant, in-memory reorder of
            // whatever the panel already has - no disk access, no network
            // request, and the other panel is untouched.
            Command::SortBy(column) => {
                let order = self.active_panel().sort_order().toggled(column);
                self.active_panel_mut().set_sort_order(order);
            }
            // F30.3: opens the popup, filtered by the command line's
            // current text, with the newest match highlighted. Ignored
            // while it is already open (`HistoryOlder`/`HistoryNewer` move
            // the highlight instead, F30.6).
            Command::HistoryMenu => {
                if self.history_menu.is_none() {
                    let highlighted = self.history_matches().last().copied();
                    self.history_menu = Some(HistoryMenu {
                        highlighted,
                        query: self.command_line.clone(),
                        nav_generation: 0,
                    });
                    self.command_line_focus_request = true;
                }
            }
            // F30.6: each of the other `History*` commands starts with
            // `sync_history_filter` (5.17 "Dispatch"), then is a no-op while
            // no popup is open, since `history_menu` (and so `highlighted`)
            // is `None` then. T122: each still bumps `nav_generation` while
            // the popup is open, even when `move_history_highlight` itself
            // is a no-op (already at that end of the matches) - see
            // `HistoryMenu::nav_generation`'s own doc comment.
            Command::HistoryOlder => {
                self.sync_history_filter();
                self.move_history_highlight(false);
                if let Some(menu) = &mut self.history_menu {
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            Command::HistoryNewer => {
                self.sync_history_filter();
                self.move_history_highlight(true);
                if let Some(menu) = &mut self.history_menu {
                    menu.nav_generation = menu.nav_generation.wrapping_add(1);
                }
            }
            // F30.7: with nothing highlighted, does nothing and the popup
            // stays open.
            Command::HistoryChoose => {
                self.sync_history_filter();
                if let Some(highlighted) =
                    self.history_menu.as_ref().and_then(|menu| menu.highlighted)
                {
                    self.choose_history(highlighted);
                }
            }
            // F30.6 Esc, F30.8.
            Command::HistoryClose => {
                self.sync_history_filter();
                self.close_history_menu();
            }
            // F34 (T126): the cursor row's full path, regardless of marks -
            // a directory/file joins its name onto the panel's path, `..`
            // resolves through `plan_up` (falling back to the panel's own
            // path at a root, the same case `plan_up` already returns `None`
            // for), and an empty panel also falls back to the panel's own
            // path. `ui/mod.rs` drains `pending_clipboard_text` into
            // `egui::Context::copy_text` and clears it back to `None`.
            //
            // T184 review MAJOR: a directory/file row's path is built via
            // `PanelState::child_path`, which goes through `archive_path`
            // (text, never `Path::join`) when the panel is inside an archive
            // - `Path::join` on a drive-prefixed archive member name (e.g.
            // `C:calc.exe`) would otherwise discard `panel.path` and copy a
            // real, wrong, drive-relative path.
            //
            // T184 review MINOR: `plan_up`'s `Path::parent()` does not carry
            // F40.6's trailing `\` convention, so `[..]` one level inside an
            // archive would copy its parent without it when that parent is
            // the archive's own root (`parent` component-wise equal to
            // `ix.file`). `archive_path(&ix.file, &[])` is used instead in
            // that case, to carry the trailing `\` the same way the panel's
            // own `path` would show it.
            //
            // F41.15/T202: a remote panel's own `..` goes through
            // `remote_parent`, the same helper `Command::GoUp`/`enter_row`
            // already use (5.21 "Order of checks") - `PanelState::plan_up`'s
            // generic `Path::parent()` has no concept of a remote URL's own
            // authority/root boundary (it would, for example, wrongly find
            // a "parent" above a remote panel already at its own `/` root,
            // where `remote_parent` correctly gives `None`, like `plan_up`
            // does at a real drive root).
            Command::CopyCurrentPath => {
                let panel = self.active_panel();
                let path = match panel.entries.get(panel.cursor) {
                    Some(entry) => match entry.kind {
                        EntryKind::Dir | EntryKind::File => panel.child_path(&entry.name),
                        EntryKind::Parent => match panel.remote.clone() {
                            Some(loc) => match Self::remote_parent(&loc) {
                                Some((parent, _)) => PathBuf::from(
                                    RemoteLoc {
                                        server: loc.server,
                                        path: parent,
                                    }
                                    .shown(),
                                ),
                                None => panel.path.clone(),
                            },
                            None => {
                                let parent = panel
                                    .plan_up()
                                    .map(|(parent, _)| parent)
                                    .unwrap_or_else(|| panel.path.clone());
                                match &panel.archive {
                                    Some(ix)
                                        if is_same_or_within(&parent, &ix.file)
                                            && parent.components().count()
                                                == ix.file.components().count() =>
                                    {
                                        archive_path(&ix.file, &[])
                                    }
                                    _ => parent,
                                }
                            }
                        },
                    },
                    None => panel.path.clone(),
                };
                // T202 review MINOR 2: kept as the original T126 text
                // (`path.display()`, native separators), not `display_path`
                // - the two are provably identical for every path this arm
                // can ever build (a remote panel's own URL text is never
                // inside a `Mounts` entry, so `display_path` would just be
                // `path.display()` again, per its own doc comment), but
                // `display_path` would also silently reinterpret a
                // *local* share-mounted path whose `Mount::local_root`
                // isn't itself UNC text - never true for a real mount today
                // (every one of those is already UNC text, see
                // `display_path`'s own doc comment), but true for the
                // `mounts_with_fake_share` test seam - so this stays the
                // plain `Display`, exactly as T126 specified, rather than
                // risk changing F34's local-path behavior as a side effect
                // of this remote-only task.
                self.pending_clipboard_text = Some(path.display().to_string());
            }
            // F35 (T127): `dest` is the panel whose path changes; `source` is
            // the other one. The path copied into `dest` is `source`'s own
            // current path, *unless* `source` is also the active panel, in
            // which case its cursor's directory (via `plan_enter`, which
            // already resolves `..` to the parent and gives `None` for a
            // file/empty panel/root-with-no-parent) is used instead. `self.
            // active` is left exactly as it was either way (no pane switch).
            //
            // A share-list `source` (review fix-up, T127 finding 1) is
            // special-cased the same way `enter_row` already special-cases
            // it: `source`'s own path/floor is `\\server`, which `navigate`
            // cannot parse as a share, and a share row under it needs the
            // full connect/credentials/mount-resolution flow `open_unc`
            // gives, not a plain network read. So this mirrors `enter_row`
            // instead of falling through to `plan_enter`/`navigate` below.
            Command::SyncPanelPath(dest) => {
                let source = match dest {
                    Side::Left => Side::Right,
                    Side::Right => Side::Left,
                };
                if let Some(server) = self.share_list_server(source) {
                    let share_row = (self.active == source)
                        .then(|| self.side_panel(source))
                        .and_then(|panel| panel.entries.get(panel.cursor))
                        .filter(|entry| entry.kind == EntryKind::Dir)
                        .map(|entry| entry.name.clone());
                    match share_row {
                        Some(share) => {
                            let unc = UncPath {
                                share: ShareName { server, share },
                                rest: Vec::new(),
                            };
                            if let Err(message) = self.open_unc(dest, unc) {
                                self.show_error(message);
                            }
                        }
                        None => self.open_server(dest, server),
                    }
                    return;
                }
                // F41.15 (5.21 "Other commands"): a remote `source` sends
                // `dest` through `open_typed_path` with the shown URL text,
                // never through `navigate` below - `source.path` is a
                // display-only URL for a remote panel (F41, Q218), never a
                // real filesystem path `navigate` could read.
                if let Some(loc) = self.side_panel(source).remote.clone() {
                    let text = self.remote_sync_text(source, &loc);
                    if let Err(message) = self.open_typed_path(dest, &text) {
                        self.show_error(message);
                    }
                    return;
                }
                let target = if self.active == source {
                    self.side_panel(source).plan_enter().map(|(p, _)| p)
                } else {
                    None
                }
                .unwrap_or_else(|| self.side_panel(source).path.clone());
                if let Err(message) = self.navigate(dest, target, Landing::Top) {
                    self.show_error(message);
                }
            }
            // F37.1 (T155): not guarded by `is_blocked_in_share_list` above -
            // `open_compare`'s own F37.2 checks cover both panels directly
            // (Q180), rather than only the active one that guard reads.
            Command::Compare => self.open_compare(),
            // F44.1 (5.23 "Dispatch (F44)"): goes through the normal
            // dispatch preamble above, so it is ignored while a dialog is
            // open, ends a Shift sweep and closes a quick search and any
            // popup, same as every other command. Not in
            // `is_blocked_in_share_list` (F44.1 applies everywhere).
            Command::ShowKeyHelp => self.open_key_help(),
            // F51.4: the Connecting view's own Cancel action (the `Cancel`
            // button, or Esc while the view is shown, F51.8) - a no-op
            // when the active panel has none showing (`cancel_connect`'s
            // own return value is not needed here; `ui/mod.rs`'s Esc path,
            // T270, reads it directly instead of going through `dispatch`).
            Command::CancelConnect => {
                self.cancel_connect(self.active);
            }
        }
    }

    /// F22: opens the active panel's cursor file in the viewer (F3) or the
    /// editor (F4), per 5.8 "Dispatch". Marks are ignored (Q77). A directory,
    /// `[..]` or an empty panel does nothing and shows no error (F22.1). A file
    /// that no longer exists gives the F22.6 error. For F3 with the `Viewer`
    /// setting empty (F36.1), this opens the built-in viewer
    /// (`open_internal_viewer`) instead of going anywhere near F22.3's
    /// program-file check, since the built-in viewer never runs anything
    /// (F36.1: "The F22.3 program-file check does not apply to the built-in
    /// viewer"). Otherwise - F4 always, and F3 with a `Viewer` program set -
    /// a program file (F22.3) gives its error instead of being run; otherwise
    /// the launcher gets the request, and a refused start shows its message.
    /// The panels are not refreshed afterwards (F22.5).
    fn open_cursor_file(&mut self, key: OpenKey) {
        let panel = self.active_panel();
        let Some(entry) = panel.entries.get(panel.cursor) else {
            return;
        };
        if entry.kind != EntryKind::File {
            return;
        }
        let name = entry.name.clone();
        let cwd = panel.path.clone();
        // T184 review MAJOR: `child_path`, not a bare `Path::join` - see
        // `PanelState::targets`'s own doc comment. This function itself is
        // no longer reachable at all for a cursor row inside an archive:
        // `Command::View`'s dispatch arm now starts an `Unpack` instead
        // (T186, 5.20 "Dispatch guards") whenever the active panel is
        // inside one, and `Command::Edit` is blocked even earlier, by
        // `is_blocked_in_archive`, before `dispatch`'s own match is ever
        // reached. `child_path` is kept here anyway as a second line of
        // defence (T184's own review finding), not because either caller
        // can still reach it with `panel.archive.is_some()`.
        let path = panel.child_path(&name);
        if !path.is_file() {
            self.show_error(format!("The file \"{}\" does not exist.", path.display()));
            return;
        }

        let setting = match key {
            OpenKey::View => self.settings.programs.viewer.clone(),
            OpenKey::Edit => self.settings.programs.editor.clone(),
        };

        // F36.1/T131: F3 with no `Viewer` program set opens the built-in
        // viewer instead of ever reaching the F22.3 program-file check below
        // - that check, and everything after it (the launcher request), is
        // for running an external program, which the built-in viewer never
        // does.
        if key == OpenKey::View && launch::program_text(&setting).is_none() {
            self.open_internal_viewer(path);
            return;
        }

        // F22.3: only `OpenKey::Edit` can still reach here with
        // `program_text(&setting).is_none()` - F3 with no `Viewer` program
        // set already returned above, into the built-in viewer, and F3 with
        // one set makes this `is_none()` false. So this check (and its
        // F22.3 wording) is F4-only since F36 (T131).
        let pathext = std::env::var("PATHEXT").ok();
        if key == OpenKey::Edit
            && launch::program_text(&setting).is_none()
            && (launch::is_program_file(&name, pathext.as_deref())
                || is_extensionless_unix_executable(&path, &name))
        {
            self.show_error(format!(
                "\"{name}\" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs."
            ));
            return;
        }

        let request = launch::file_request(&setting, &path, &cwd);
        if let Err(message) = self.launcher.launch(&request) {
            self.show_error(message);
        }
    }

    /// F20.1/F20.5: Alt+F1/Alt+F2's toggle. If a menu is open on `side`, it
    /// closes; otherwise the menu opens on `side` (moving there if it was open
    /// on the other panel).
    fn toggle_drive_menu(&mut self, side: Side) {
        if self
            .drive_menu
            .as_ref()
            .is_some_and(|menu| menu.side == side)
        {
            self.drive_menu = None;
        } else {
            self.open_drive_menu(side);
        }
    }

    /// Opens the drive menu on `side` (F20.2): re-reads the drive list, and
    /// highlights the entry for `side`'s current drive, or the first entry if
    /// that drive is not listed. If no drives are found, no menu is open
    /// afterwards: any menu already open on the other side is closed too.
    /// F31: also refreshes `volume_labels` for the freshly read list and
    /// fills the menu's own `labels` from whatever answers are already
    /// known - this is the only place a menu opens or moves to the other
    /// panel (5.18 "Dispatch").
    fn open_drive_menu(&mut self, side: Side) {
        self.refresh_drives();
        if self.drives.is_empty() {
            self.drive_menu = None;
            return;
        }
        let highlighted = drive_root_of(&self.side_panel(side).path)
            .and_then(|root| {
                self.drives
                    .iter()
                    .position(|drive| same_folder(drive, &root))
            })
            .unwrap_or(0);
        self.volume_labels.refresh(&self.drives);
        let labels = self
            .drives
            .iter()
            .map(|d| self.volume_labels.label(d).map(str::to_string))
            .collect();
        self.drive_menu = Some(DriveMenu {
            side,
            drives: self.drives.clone(),
            highlighted,
            labels,
            nav_generation: 0,
        });
    }

    /// F31: installs the real volume-label lookup, backed by `self.repaint`
    /// (`VolumeLabels::new`). `main.rs` calls this with
    /// `fs::volume::system_volume_label` on Windows only, mirroring
    /// `set_icon_provider`'s own wiring; every test and every non-Windows
    /// build keeps `volume_labels` at its `disabled()` default (F31.8).
    pub fn set_volume_label_lookup(&mut self, lookup: LabelLookup) {
        self.volume_labels = VolumeLabels::new(lookup, self.repaint.clone());
    }

    /// F31.4: drains whatever `volume_labels`' lookup threads have answered
    /// since the last call. If anything arrived and a drive menu is open,
    /// its `labels` are set again from the now-current answers, so the
    /// window repaints with the new text without any input (the menu itself
    /// grows, if it needs to, from the next frame - `ui/panel_view.rs`'s own
    /// no-wrap/no-extra-sizing-pass rule, 5.18 "Drawing"). Called once per
    /// frame, before the panels (`ui/mod.rs`).
    pub fn poll_volume_labels(&mut self) {
        if !self.volume_labels.poll() {
            return;
        }
        if let Some(menu) = &mut self.drive_menu {
            menu.labels = menu
                .drives
                .iter()
                .map(|d| self.volume_labels.label(d).map(str::to_string))
                .collect();
        }
    }

    /// F20.4: chooses `drives[index]` of the open drive menu. The menu closes
    /// first. If `side`'s panel is already at that root (`same_folder`), that
    /// is all. Otherwise `select_drive` makes the panel active and navigates
    /// there, reporting F1.11 and re-reading the list on failure (F18.5). Does
    /// nothing else if no menu is open or `index` is out of range.
    pub fn choose_drive(&mut self, index: usize) {
        let Some(menu) = self.drive_menu.take() else {
            return;
        };
        let Some(root) = menu.drives.get(index).cloned() else {
            return;
        };
        if same_folder(&self.side_panel(menu.side).path, &root) {
            return;
        }
        self.select_drive(menu.side, root);
    }

    /// F20.3/F20.5: closes the drive menu, if one is open, with no other
    /// change.
    pub fn close_drive_menu(&mut self) {
        self.drive_menu = None;
    }

    /// F24.1/5.10's toggle: if the popup is already open, it closes (Ctrl+D
    /// is "like Esc" per F24.1). Otherwise it opens on the active panel,
    /// highlighting the bookmark for its current folder (`same_folder`
    /// through `BookmarkSettings::position`), or the first entry.
    fn toggle_bookmark_menu(&mut self) {
        if self.bookmark_menu.is_some() {
            self.bookmark_menu = None;
            return;
        }
        let side = self.active;
        let current = self.display_path(&self.side_panel(side).path);
        let highlighted = self.settings.bookmarks.position(&current).unwrap_or(0);
        self.bookmark_menu = Some(BookmarkMenu {
            side,
            highlighted,
            error: None,
            nav_generation: 0,
        });
    }

    /// F24.4 (Enter, or a click on a row, T78): closes the bookmark popup
    /// and goes to its `index`-th bookmark in the popup's own panel, exactly
    /// as `cd <bookmark>` typed there would (F12.5-F12.8, F23.1-F23.8).
    /// Ignored while a modal dialog is open. A no-op (besides closing the
    /// popup) when `index` is out of range, or when the panel is already in
    /// that folder (`same_folder`, F24.2) - only the popup closes then. On
    /// `open_typed_path`'s error, shows the F12.8/F23.8 Error dialog; the
    /// command line is never touched.
    pub fn jump_to_bookmark(&mut self, index: usize) {
        if self.dialog.is_some() {
            return;
        }
        let Some(menu) = self.bookmark_menu.take() else {
            return;
        };
        let Some(text) = self.settings.bookmarks.paths.get(index).cloned() else {
            return;
        };
        let side = menu.side;
        let current = self.display_path(&self.side_panel(side).path);
        if same_folder(Path::new(&current), Path::new(&text)) {
            return;
        }
        self.end_shift_sweep();
        self.search = None;
        self.active = side;
        if let Err(message) = self.open_typed_path(side, &text) {
            self.show_error(message);
        }
    }

    /// F24.3 Esc, F24.8: closes the bookmark popup, if one is open, with no
    /// other change.
    pub fn close_bookmark_menu(&mut self) {
        self.bookmark_menu = None;
    }

    /// F24.7: saves `self.settings` at once, after every bookmark add,
    /// remove and move (never only when the popup closes). On success,
    /// clears any save-error line the popup was showing; on failure
    /// (including no settings location, F6.9), the change still applies for
    /// this session and the popup's `error` line is set to the F24.7
    /// wording. Never opens a dialog (Q104) - unlike `confirm_settings`'s
    /// own save-failure path, this never calls `show_error`.
    fn save_bookmarks(&mut self) {
        let result = match &self.settings_location {
            Some(loc) => settings::save_to(&loc.file(), &self.settings),
            None => Err(SettingsError::NoLocation),
        };
        if let Some(menu) = &mut self.bookmark_menu {
            menu.error = match result {
                Ok(()) => None,
                Err(e) => Some(format!("Bookmarks could not be saved: {e}")),
            };
        }
    }

    /// F41.17's Ctrl+P (Q230, task T208): toggles a saved password for the
    /// bookmark highlighted in the open popup - keyed by its scheme, user,
    /// host and port ([`bookmark_password_key`]), never the bookmark text.
    /// Shares the popup's own `error` line with F24.7's save-error
    /// ([`BookmarkMenu::error`]), set to one of F41.17/F41.22's exact texts
    /// on anything but a plain success (which clears it, the same way a
    /// successful `save_bookmarks` does). Ignored while no popup is open, or
    /// with an empty bookmark list.
    fn toggle_bookmark_password(&mut self) {
        let Some(highlighted) = self.bookmark_menu.as_ref().map(|menu| menu.highlighted) else {
            return;
        };
        let Some(text) = self.settings.bookmarks.paths.get(highlighted).cloned() else {
            return;
        };
        let error = match bookmark_password_key(&text) {
            None => Some(
                "Passwords can only be saved for sftp://, scp:// and ftps:// bookmarks."
                    .to_string(),
            ),
            Some(server) => self.toggle_saved_password(server),
        };
        if let Some(menu) = &mut self.bookmark_menu {
            menu.error = error;
        }
    }

    /// `toggle_bookmark_password`'s own save/remove step, once the
    /// highlighted bookmark is known to name `server` (F41.17, Q230):
    /// `None` on a plain success, `Some` of the exact message otherwise -
    /// F41.22's "not supported" text when the store cannot be used at all
    /// (checked first, so neither the save nor the remove branch below ever
    /// reaches the store itself in that case), removal when `server` is
    /// already in `saved_password_keys` (never needs session credentials -
    /// "with a password already saved: it is removed", unconditionally),
    /// otherwise F41.17's own "connect first" text with no session
    /// credentials for `server`, or a plain save when there are.
    ///
    /// Review round 3, MINOR 2 (reverting round 2's MINOR 6 fallback):
    /// `server.user` is taken exactly as `bookmark_password_key` parsed it
    /// from the bookmark's own text, with no "fall back to this session's
    /// remembered user for that `Endpoint`" step - round 2's fix added
    /// exactly that fallback here, but nowhere else: the " · password
    /// saved" marker (`ui/panel_view.rs`) and `forget_orphaned_password`'s
    /// own Delete cleanup both still key off the *unresolved*,
    /// empty-user `bookmark_password_key`, so a save that this fallback let
    /// through would succeed silently - the marker would never show, and
    /// Delete would never find the password to clean up. Keeping `server`
    /// unresolved here instead keeps all three call sites in agreement:
    /// Ctrl+P on a bookmark with no user in its own text (never written by
    /// Insert itself, F41.9's `shown()` always includes one - only
    /// reachable through a hand-edited bookmarks list) always reports "no
    /// session credentials" below, and never saves anything under that key
    /// at all, consistent with the marker and Delete's own view of it. The
    /// "connect first" message still prefers [`ServerKey::address`] (no
    /// `@user`) over the unreadable `sftp://@srv`
    /// [`ServerKey::address_with_user`] would give for an empty user -
    /// that part of round 2's MINOR 6 fix stands.
    fn toggle_saved_password(&mut self, server: ServerKey) -> Option<String> {
        if !self.secrets.supported() {
            return Some(UNSUPPORTED_MESSAGE.to_string());
        }
        let endpoint = Endpoint {
            scheme: server.scheme,
            host: server.host.clone(),
            port: server.port,
        };
        if self.saved_password_keys.contains(&server) {
            return match self.secrets.remove(&server) {
                Ok(()) => {
                    self.saved_password_keys.remove(&server);
                    None
                }
                Err(reason) => Some(format!("The password could not be removed: {reason}")),
            };
        }
        let Some(creds) = self
            .remote_credentials
            .get(&endpoint)
            .filter(|creds| creds.user == server.user)
        else {
            let address = if server.user.is_empty() {
                server.address()
            } else {
                server.address_with_user()
            };
            return Some(format!(
                "Connect to {address} once in this session first, then press Ctrl+P to save \
                 its password."
            ));
        };
        let password = creds.password.clone();
        match self.secrets.put(&server, &password) {
            Ok(()) => {
                self.saved_password_keys.insert(server);
                None
            }
            Err(reason) => Some(format!("The password could not be saved: {reason}")),
        }
    }

    /// F24.6/F41.17 (task T208): removes `removed_text`'s own saved
    /// password - if it names a remote bookmark at all - unless some other
    /// entry still left in `self.settings.bookmarks.paths` names the same
    /// scheme/user/host/port. Best effort (mirroring `Sessions::close_all`'s
    /// own "best effort" exit cleanup): a store failure here is never shown
    /// to the user (F24.6 itself has no error line of its own to show it
    /// on), and the cache is only updated once the removal actually
    /// succeeds.
    ///
    /// Review round 2, MINOR 3: this always calls `secrets.remove` (when
    /// the store is usable at all), never gated on `saved_password_keys`
    /// already having the key - `remove` is documented idempotent
    /// (`Ok(())` even with nothing saved), so the gate bought nothing on
    /// the common path, but actively broke the rare one where the cache has
    /// drifted from the real store (e.g. `secrets.list()` failed at
    /// startup and `refresh_saved_password_keys` left it empty, or a
    /// password was saved in an earlier run of a build with a different
    /// cache state) - Delete's own cleanup must not silently do nothing
    /// just because the cache does not (yet) agree a password exists.
    fn forget_orphaned_password(&mut self, removed_text: &str) {
        let Some(key) = bookmark_password_key(removed_text) else {
            return;
        };
        let still_used = self
            .settings
            .bookmarks
            .paths
            .iter()
            .any(|path| bookmark_password_key(path).as_ref() == Some(&key));
        if still_used {
            return;
        }
        if self.secrets.supported() && self.secrets.remove(&key).is_ok() {
            self.saved_password_keys.remove(&key);
        }
    }

    /// F30.1/F30.2: saves `self.settings` at once after every command the
    /// history gains. A failure (including no settings location, F6.9) is
    /// silent (Q151, F17.7's precedent): the entry is still in the history
    /// for this session, no Error dialog or message is shown, and the
    /// result is simply dropped.
    fn save_history(&mut self) {
        if let Some(loc) = &self.settings_location {
            let _ = settings::save_to(&loc.file(), &self.settings);
        }
    }

    /// F45.12: called by `confirm_dialog`'s `Dialog::Pack` arm on OK. Sets
    /// `settings.pack.level` when `level` differs from it, then saves the
    /// whole file at once - the same "set if it differs, then save
    /// silently" shape as `save_window_settings`, and the same silent
    /// failure (including no settings location at all, F6.9) as
    /// `save_history` above (Q151's precedent). Cancel never calls this, so
    /// the remembered level never changes there.
    fn save_pack_level(&mut self, level: u8) {
        let level = i64::from(level);
        if level == self.settings.pack.level {
            return;
        }
        self.settings.pack.level = level;
        if let Some(loc) = &self.settings_location {
            let _ = settings::save_to(&loc.file(), &self.settings);
        }
    }

    /// F33.2: called once, from `CommanderApp::on_exit`, with the tracked
    /// `GeometryTracker::current()`. A no-op when `window` is already equal
    /// to `self.settings.window` (F33.2: "The file is written only if a
    /// `[window]` value differs from what was loaded at startup" - since
    /// `confirm_settings` keeps `self.settings.window` live across a
    /// Settings OK too, this comparison is always against the last value
    /// actually on disk). Otherwise applies `window` and, when
    /// `settings_location` is `Some`, saves the whole file - silently
    /// ignoring any error (F17.7/Q151's precedent: no dialog, no message,
    /// and the app still exits). With no settings location (F6.9), nothing
    /// is written.
    pub fn save_window_settings(&mut self, window: WindowSettings) {
        if window == self.settings.window {
            return;
        }
        self.settings.window = window;
        if let Some(loc) = &self.settings_location {
            let _ = settings::save_to(&loc.file(), &self.settings);
        }
    }

    /// F30.5: the indices (ascending, so oldest first) of
    /// `settings.command_history.commands` that contain `command_line`,
    /// ignoring case. An empty `command_line` gives every index.
    pub fn history_matches(&self) -> Vec<usize> {
        self.settings.command_history.matches(&self.command_line)
    }

    /// F30.5: while the popup is open, keeps `history_menu`'s `query` and
    /// `highlighted` in step with `command_line` as the field is edited -
    /// `ui/mod.rs` (T102) calls this every frame the `TextEdit` may have
    /// just changed the text. A no-op while no popup is open, or while the
    /// text hasn't actually changed since the list was last filtered.
    pub fn sync_history_filter(&mut self) {
        let needs_update = self
            .history_menu
            .as_ref()
            .is_some_and(|menu| menu.query != self.command_line);
        if !needs_update {
            return;
        }
        let highlighted = self.history_matches().last().copied();
        let query = self.command_line.clone();
        if let Some(menu) = &mut self.history_menu {
            menu.query = query;
            menu.highlighted = highlighted;
        }
    }

    /// F30.6's shared `HistoryOlder`/`HistoryNewer` move: finds the
    /// highlighted entry's position within `history_matches()` and moves to
    /// the previous (`forward == false`) or next (`forward == true`)
    /// element of that list, if there is one - stopping at the oldest/newest
    /// match (no wrap-around). A no-op while no popup is open, or with
    /// nothing currently highlighted.
    fn move_history_highlight(&mut self, forward: bool) {
        let Some(highlighted) = self.history_menu.as_ref().and_then(|menu| menu.highlighted) else {
            return;
        };
        let matches = self.history_matches();
        let Some(pos) = matches.iter().position(|&i| i == highlighted) else {
            return;
        };
        let new_index = if forward {
            matches.get(pos + 1).copied()
        } else if pos > 0 {
            matches.get(pos - 1).copied()
        } else {
            None
        };
        if let Some(new_index) = new_index {
            if let Some(menu) = &mut self.history_menu {
                menu.highlighted = Some(new_index);
            }
        }
    }

    /// F30.7 (Enter, or a click on a row, T102): ignored while a modal
    /// dialog is open. Otherwise closes the popup (taking it first, as
    /// `choose_drive`/`jump_to_bookmark` do) and, if `index` is in range of
    /// `settings.command_history.commands`, puts that entry's full text
    /// into the command line and asks the UI to focus and re-cursor the
    /// field (`command_line_focus_request`). Nothing runs, and nothing else
    /// changes: not the panels, the marks, or the history itself - the
    /// entry is recorded again only when it is submitted
    /// (`run_command_line`).
    pub fn choose_history(&mut self, index: usize) {
        if self.dialog.is_some() {
            return;
        }
        if self.history_menu.take().is_none() {
            return;
        }
        if let Some(text) = self.settings.command_history.commands.get(index).cloned() {
            self.command_line = text;
            self.command_line_focus_request = true;
        }
    }

    /// F30.6 Esc, F30.8: closes the history popup, if one is open, with no
    /// other change.
    pub fn close_history_menu(&mut self) {
        self.history_menu = None;
    }

    /// `side`'s panel, read-only (the immutable twin of `panel_mut`).
    fn side_panel(&self, side: Side) -> &PanelState {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    /// Applies one Shift+movement key press (F7.1-F7.4) to the active
    /// panel: on the first Shift+movement since the last `end_shift_sweep`
    /// (i.e. `self.shift_sweep` is currently `None`), fixes this sweep's
    /// mark state `s` from the cursor row's *current* mark (`s =
    /// !is_marked(c)`), or `true` if the cursor is on `..` or the panel is
    /// empty (F7.4) - then applies `s` (reusing it as-is for every later
    /// Shift+movement in the same sweep, even across rows with mixed marks
    /// and after a direction change, F7.4/F7.5/Q24) to `delta`'s row range
    /// via `PanelState::mark_and_move`, which also moves the cursor.
    fn apply_select(&mut self, delta: isize) {
        let s = match self.shift_sweep {
            Some(s) => s,
            None => {
                let panel = self.active_panel();
                let s = match panel.entries.get(panel.cursor) {
                    Some(entry) if entry.kind != EntryKind::Parent => {
                        !panel.is_marked(panel.cursor)
                    }
                    _ => true,
                };
                self.shift_sweep = Some(s);
                s
            }
        };
        self.active_panel_mut().mark_and_move(delta, s);
    }

    /// Ends whatever shift sweep is currently in progress (F7.4), so the
    /// *next* Shift+movement sequence - even one that starts from the same
    /// cursor row - works out a fresh `s` from that row's current mark
    /// state rather than reusing this sweep's. Called by `dispatch` for
    /// every non-`Select*` command, by `click_row`/`ctrl_click_row`/
    /// `double_click_row`/`select_drive` (any mouse action on a panel), and
    /// by `ui/mod.rs::handle_keyboard` every frame Shift is not held - the
    /// exact three "the sweep ends when ..." triggers DESIGN.md's F7.4
    /// names.
    pub fn end_shift_sweep(&mut self) {
        self.shift_sweep = None;
    }

    /// F8.1/F8.2: adds `c` to the end of the query, opening the search
    /// first (F8.1 "Type opens the search if it is closed") if
    /// `self.search` is currently `None`, then re-runs it from the cursor
    /// row, including it (F8.5's `include_from = true`).
    fn quick_search_type(&mut self, c: char) {
        match &mut self.search {
            Some(search) => search.query.push(c),
            None => {
                self.search = Some(QuickSearch {
                    query: c.to_string(),
                    status: SearchStatus::Empty,
                });
            }
        }
        self.quick_search_apply(SearchDir::Forward, true);
    }

    /// F8.8: removes the last character of the query and re-runs the search
    /// (F8.5's `include_from = true`, same as typing). A no-op - the search
    /// stays open, and (since this is a distinct `Command` from `GoUp`, the
    /// two never actually collide here) the panel never falls through to
    /// its parent directory - when the query is already empty. Also a no-op
    /// if the search isn't open at all (`dispatch`'s `is_quick_search_command`
    /// guard means this is normally unreachable then, but this stays safe on
    /// its own).
    fn quick_search_backspace(&mut self) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.query.is_empty() {
            return;
        }
        search.query.pop();
        self.quick_search_apply(SearchDir::Forward, true);
    }

    /// Runs the active panel's compiled query against its entries, starting
    /// at the cursor row in `dir`, and updates both the cursor (F8.13: only
    /// the active panel's, never the inactive one's, and never any marks)
    /// and `self.search`'s status (F8.6). `include_from` is F8.5's `true`
    /// (a query change re-tests the cursor row itself, so it can stay put)
    /// or F8.7's `false` (`QuickSearchNext`/`QuickSearchPrev`, which always
    /// skip the cursor row and look past it).
    ///
    /// An empty query (only reachable via `quick_search_backspace`, since
    /// opening the search always starts with at least one character, F8.1)
    /// never calls `Matcher::new`/`search::find` and never moves the cursor,
    /// reporting `SearchStatus::Empty` instead: an empty query would
    /// otherwise trivially match every non-`..` row, which would move the
    /// cursor off of a `..` starting row and so violate F8.8's "with an
    /// empty query the cursor does not move".
    ///
    /// A no-op if the search isn't open at all (mirrors
    /// `quick_search_backspace`'s own defensive check).
    fn quick_search_apply(&mut self, dir: SearchDir, include_from: bool) {
        let Some(query) = self.search.as_ref().map(|search| search.query.clone()) else {
            return;
        };
        let status = if query.is_empty() {
            SearchStatus::Empty
        } else {
            match Matcher::new(self.settings.quick_search.mode, &query) {
                Ok(matcher) => {
                    let panel = self.active_panel();
                    let from = panel.cursor;
                    match find(&panel.entries, from, dir, include_from, &matcher) {
                        Some(idx) => {
                            self.active_panel_mut().cursor = idx;
                            SearchStatus::Found
                        }
                        None => SearchStatus::NoMatch,
                    }
                }
                Err(SearchError::InvalidPattern(_)) => SearchStatus::InvalidPattern,
            }
        };
        if let Some(search) = &mut self.search {
            search.status = status;
        }
    }

    /// The panel that is *not* currently active - F3.1/F4.1's prefill rule
    /// ("`<other panel path>` ...") refers to this one, not `active_panel`.
    fn inactive_panel(&self) -> &PanelState {
        match self.active {
            Side::Left => &self.right,
            Side::Right => &self.left,
        }
    }

    /// The `Side` of [`AppState::inactive_panel`] (T81: `Command::Copy`/
    /// `Command::Move` need the side itself, not just the panel, to call
    /// `share_list_server`).
    fn inactive_side(&self) -> Side {
        match self.active {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }

    /// A panel `side`'s `PanelState`, regardless of which one is currently
    /// active (T149: `run_command_line` needs `side`'s own folder/share
    /// state when `side` isn't `self.active`, the same reason `panel_mut`
    /// below exists).
    fn panel(&self, side: Side) -> &PanelState {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
        }
    }

    /// A panel `side`'s `PanelState`, mutably, regardless of which one is
    /// currently active (used by the mouse handlers below, which can act on
    /// either panel, not just the active one).
    fn panel_mut(&mut self, side: Side) -> &mut PanelState {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
        }
    }

    /// F52.1 (T280): after `Command::ToggleMark`/`Command::ToggleMarkAndDown`
    /// has already toggled the mark on row `idx` of `side`'s panel, starts a
    /// background directory-size calculation for it if (and only if) that
    /// toggle actually turned the entry *on* - `was_marked` is the mark state
    /// the caller captured just before toggling, so `!was_marked &&
    /// self.panel(side).is_marked(idx)` is exactly "this toggle turned it on"
    /// (never true for an unmark, and never true for `..`, which
    /// `toggle_mark_at` never marks in the first place). `PanelState::
    /// start_dir_size` itself is the one that checks the entry is a plain
    /// `Dir` and every other eligibility rule (F52.1, F52.4) - this only
    /// decides *whether* to call it, and supplies the `is_network` it can't
    /// work out on its own (`self.mounts.is_network`, never a hard-coded
    /// `false` - review round 2 of T279 closed exactly this gap for a Linux
    /// gvfs-mounted SMB share, which looks like a local path with no UNC
    /// prefix and no `archive`/`remote` set).
    fn start_dir_size_if_turned_on(&mut self, side: Side, idx: usize, was_marked: bool) {
        if was_marked || !self.panel(side).is_marked(idx) {
            return;
        }
        let Some(name) = self.panel(side).entries.get(idx).map(|e| e.name.clone()) else {
            return;
        };
        let is_network = self.mounts.is_network(&self.panel(side).path);
        self.panel_mut(side).start_dir_size(&name, is_network);
    }

    /// The "activate a panel" half of a plain click (F1.10, Q3): ends a
    /// Shift sweep and closes a quick search (F8.11's "A mouse click,
    /// double-click, Ctrl+click or drive selection on either panel also
    /// closes it first"), then makes `side` active. Pulled out of
    /// `click_row` below (T174) so that F39.3's drop and F39.6's drag-out
    /// start can reuse exactly this - a drop (unlike a click) must not move
    /// the cursor (F39.3: "The cursor and the marks of both panels do not
    /// change"), so it cannot just call `click_row` itself. Callers must
    /// check `self.dialog.is_some()` themselves first, as `click_row` does.
    fn activate_panel(&mut self, side: Side) {
        self.end_shift_sweep();
        self.search = None;
        self.active = side;
    }

    /// Plain click on row `row` of `side`'s panel (`ui/panel_view.rs`'s
    /// `PanelClick::Cursor`): moves that panel's cursor there and makes it
    /// the active panel (F1.10, Q3: "click = cursor + activate panel").
    /// Ignored while a dialog is open, like all other input.
    pub fn click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.activate_panel(side);
        let panel = self.panel_mut(side);
        if !panel.entries.is_empty() {
            panel.cursor = row.min(panel.entries.len() - 1);
        }
    }

    /// F47.2: a click on `side` panel's empty area - exactly the "activate"
    /// half of a plain row click (`activate_panel`, F1.10), and nothing
    /// else: the cursor does not move in either panel, and marks never
    /// change. Ignored while a dialog is open, like `click_row`. Unlike
    /// `click_row`, this never checks `share_list_server` or the panel's
    /// entries - there is nothing here that a share list or an empty panel
    /// needs to special-case (F47.5).
    pub fn click_background(&mut self, side: Side) {
        if self.dialog.is_some() {
            return;
        }
        self.activate_panel(side);
    }

    /// Shift+click on row `row` of `side`'s panel (`PanelClick::ShiftMark`,
    /// F48). Ignored while a dialog is open, like `click_row`.
    ///
    /// On the inactive panel, or in a share list (F48.3/F48.5), this acts
    /// exactly like a plain click: `side`'s cursor moves to `row` and it
    /// becomes active, but no mark changes anywhere - note this is read
    /// *before* `self.active` changes, so a Shift+click that activates a
    /// panel never also marks on that same click.
    ///
    /// Otherwise (a Shift+click on the already-active panel, F48.1/F48.2):
    /// activates `side` (ending the sweep and closing the search, F7.4/
    /// F8.11), then marks every row from the cursor's position at the
    /// moment of the click to `row`, both included (`PanelState::
    /// mark_range`), and moves the cursor to `row` (clamped, as `click_row`
    /// does for an empty panel).
    pub fn shift_click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        if self.active != side || self.share_list_server(side).is_some() {
            self.click_row(side, row);
            return;
        }
        self.activate_panel(side);
        let panel = self.panel_mut(side);
        let cursor = panel.cursor;
        panel.mark_range(cursor, row);
        if !panel.entries.is_empty() {
            panel.cursor = row.min(panel.entries.len() - 1);
        }
    }

    /// F39.3 (T174): a drop of `paths` on `side`'s panel - `ui/mod.rs` (T175)
    /// calls this once it has hit-tested the OS drop onto a panel. Ignored
    /// while a dialog is open (F39.4: "the drop is not kept for later").
    /// Otherwise activates `side` exactly like a click (F39.3), but leaves
    /// the cursor and both panels' marks untouched - unlike `click_row`,
    /// which is why this calls `activate_panel` directly rather than
    /// `click_row` itself.
    ///
    /// F40.10/Q216 (T187): `side`'s panel being inside an archive "always
    /// wins", exactly like F39.5's share-list check below - it is checked
    /// first, before `plan_drop` is even called, and shows
    /// `copy_into_message(Copy, <shown path>)` as an Error (the same message
    /// and wording F5/F6 already use for a Copy/Move into an archive,
    /// `Command::Copy`/`Command::Move` above) rather than going through
    /// `plan_drop`'s own F39.4 "already here" check - an archive is a
    /// different concept `plan_drop` was never designed to know about, so
    /// this guard sits in `app.rs` only and leaves `plan_drop` itself
    /// untouched.
    ///
    /// Otherwise turns [`plan_drop`]'s answer into a dialog or nothing:
    /// `Copy` opens the existing F3 Copy dialog (reusing `Dialog::Transfer`/
    /// `confirm_dialog` unchanged, per F39.3's "From here everything is
    /// F3"), `Error` shows F39.5's message, and `Ignore` does nothing
    /// (F39.4).
    pub fn drop_files(&mut self, side: Side, paths: Vec<PathBuf>) {
        if self.dialog.is_some() {
            return;
        }
        self.activate_panel(side);
        if self.side_panel(side).archive.is_some() {
            let shown = self.display_path(&self.side_panel(side).path);
            self.show_error(copy_into_message(OpKind::Copy, &shown));
            return;
        }
        let folder = self.side_panel(side).path.clone();
        let folder_display = self.display_path(&folder);
        let share_list_server = self.share_list_server(side);
        match plan_drop(
            &folder,
            &folder_display,
            share_list_server.as_deref(),
            &paths,
        ) {
            DropPlan::Ignore => {}
            DropPlan::Error(message) => self.show_error(message),
            DropPlan::Copy { sources, text } => {
                // Review BLOCKER B2: `sources` here are the dropped paths -
                // always real, local/external paths (F39), never rows read
                // out of the panel that was dropped on - so `source_remote`
                // is always `None`, even when `side` itself is remote (the
                // drop's *target*, handled entirely through `text`/
                // `map_transfer_target_remote_aware` below, same as any
                // other remote target).
                self.replace_dialog(Dialog::Transfer {
                    kind: OpKind::Copy,
                    sources,
                    source_remote: None,
                    text,
                    error: None,
                    checking: None,
                });
            }
        }
    }

    /// F39.6 (T174): starts a drag out of `side`'s panel row `row`. The
    /// gesture detection itself (a press plus more than 6 points of
    /// movement) is `ui/panel_view.rs`'s job (T177) - this is only what
    /// firing that gesture does: activate `side` and move its cursor to
    /// `row` exactly like a plain click (F39.6: "the panel becomes active
    /// and the cursor moves to the pressed row, exactly as a plain click
    /// does" - so, unlike `drop_files`, this reuses `click_row` itself),
    /// then records what is dragged (`drag_out_items`, F39.7) in
    /// `pending_drag_out` for `ui/mod.rs` (T177) to take and hand to a
    /// `DragSource`, two whole `frame` calls later (`ui/mod.rs::
    /// DragOutStage`, UX review Finding 65/T189). Ignored while a dialog is
    /// open, like `click_row`.
    pub fn start_drag_out(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.click_row(side, row);
        let is_share_list = self.share_list_server(side).is_some();
        self.pending_drag_out = drag_out_items(self.side_panel(side), row, is_share_list);
    }

    /// F39.9 (T174): shown when a `DragSource::run` call fails outright -
    /// `ui/mod.rs` (T177) calls this on `Err`. Exact wording: `Cannot drag
    /// "<path>": <reason>`.
    pub fn drag_out_failed(&mut self, e: DragError) {
        self.show_error(format!(
            "Cannot drag \"{}\": {}",
            e.path.display(),
            e.reason
        ));
    }

    /// Ctrl+click on row `row` of `side`'s panel (`PanelClick::CtrlMark`):
    /// toggles that row's mark without moving the cursor, but (UX review
    /// finding 14, T87) makes `side` the active panel first, exactly like a
    /// plain click (F1.10, F1.12, Q3) - a mark should never land on a panel
    /// whose focus ring and cursor highlight stay on the other one.
    pub fn ctrl_click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        self.end_shift_sweep();
        self.search = None; // F8.11
        self.active = side; // F1.12/T87: activate before marking, like click_row

        // F23.14 "Working in the share list" (T81): Ctrl+click marks nothing
        // there either, but (like every other mouse click, F8.11) it still
        // closes an open quick search, ends a Shift sweep and activates the
        // clicked panel first, so this guard runs after those, not before.
        if self.share_list_server(side).is_some() {
            return;
        }
        self.panel_mut(side).toggle_mark_at(row);
    }

    /// Double-click on row `row` of `side`'s panel (`PanelClick::Open`): acts
    /// like Enter (F1.10, Q3). First applies the same cursor-move +
    /// activate as a plain click (a double-click's first click already did
    /// this in practice, but this keeps the two panels' state consistent
    /// even if a caller ever invokes this directly), then opens the row the
    /// same way keyboard Enter does, including F1.11 error handling.
    pub fn double_click_row(&mut self, side: Side, row: usize) {
        if self.dialog.is_some() {
            return;
        }
        // `click_row` already calls `end_shift_sweep` and closes the search
        // (F8.11) itself, so both are covered even though `double_click_row`
        // doesn't do either a second time directly.
        self.click_row(side, row);
        self.enter_row(side);
    }

    /// F46.2, F46.3, F46.10 (T241): a right-click release on `side`'s panel,
    /// at `target` (DESIGN.md 5.25 "`AppState::context_click`, in this
    /// order"). `extended` is whether Shift was held (F46.5, Q270);
    /// `client_pos` is the release point in the main window's client area,
    /// physical pixels (`ui/mod.rs` converts egui points to this before
    /// calling in).
    ///
    /// 1. A modal dialog is open: nothing at all (F46.10), like every other
    ///    click.
    /// 2. The drive menu, the bookmark popup or the history popup is open,
    ///    or the path field is in edit mode: nothing (Q274) - their own
    ///    click-outside handling elsewhere in `ui/` is untouched.
    /// 3. Exactly what a plain click does (F46.2): `Row(r)` calls
    ///    `click_row` (cursor + activate + end sweep + close search);
    ///    `Background` calls `activate_panel` alone, which does not move the
    ///    cursor.
    /// 4. The panel is inside an archive or a remote server, or it shows a
    ///    server's share list: no menu (F46.10), even though step 3 already
    ///    happened.
    /// 5. [`menu_items`] decides what the menu would be for (F46.1, F46.3,
    ///    Q264, Q265); `None` (an out-of-range `Row`) means nothing more.
    /// 6. Otherwise `pending_context_menu` is set, for `ui/mod.rs` (T243) to
    ///    take two frames later.
    pub fn context_click(
        &mut self,
        side: Side,
        target: ContextTarget,
        extended: bool,
        client_pos: (f32, f32),
    ) {
        if self.dialog.is_some() {
            return;
        }
        if self.drive_menu.is_some()
            || self.bookmark_menu.is_some()
            || self.history_menu.is_some()
            || self.path_edit.is_some()
        {
            return;
        }
        // F51.8 (5.28 "The `Command` guard"): the right-click shell menu is
        // one of F51.8's inert commands - `side`'s own click always
        // activates that panel first (`click_row`/`activate_panel` below),
        // so checking `side`'s view here is the same thing as checking the
        // panel the click is about to make active.
        if self.connecting_view(side).is_some() {
            return;
        }
        match target {
            ContextTarget::Row(row) => self.click_row(side, row),
            ContextTarget::Background => self.activate_panel(side),
        }
        let panel = self.side_panel(side);
        if panel.archive.is_some()
            || panel.remote.is_some()
            || self.share_list_server(side).is_some()
        {
            return;
        }
        let Some((names, single_dir)) = menu_items(panel, target) else {
            return;
        };
        let folder = panel.path.clone();
        let folder_shown = self.display_path(&folder);
        self.pending_context_menu = Some(MenuRequest {
            side,
            folder,
            folder_shown,
            names,
            single_dir,
            extended,
            client_pos,
        });
    }

    /// F46.7-F46.9 (T241): `ui/mod.rs` (T243) calls this with the outcome a
    /// `ShellMenu::show` call returned for `req`, the very request
    /// `context_click` built.
    ///
    /// - `Dismissed` (F46.7): nothing - no refresh, no message, marks and
    ///   the cursor stay exactly where F46.2 left them.
    /// - `Invoked` (F46.8): both panels are read again at once, the
    ///   `on_job_events` pattern (cursors kept, marks pruned, no mark
    ///   cleared - unlike after one of this app's own jobs, it cannot know
    ///   what the entry did). `refresh_on_focus` is then set, for one more
    ///   re-read the next time the main window regains focus
    ///   (`main_window_focus_regained`), since many entries (a Delete
    ///   confirmation, a Paste progress window, 7-Zip's dialog) finish after
    ///   `InvokeCommand` has already returned.
    /// - `OpenFolder` (F46.9): only when `side`'s panel is still at
    ///   `req.folder` - it may have navigated elsewhere in the two frames
    ///   the menu took to appear, or while it was open. `req.names`' first
    ///   (and only, by `single_dir`) name is looked up by exact match among
    ///   the panel's *current* entries; found, it is opened exactly as
    ///   `double_click_row`/Enter would (F1.10, F23, F38, F40 unchanged).
    ///   Not found (renamed or removed meanwhile): nothing.
    pub fn context_menu_finished(&mut self, req: &MenuRequest, outcome: MenuOutcome) {
        match outcome {
            MenuOutcome::Dismissed => {}
            MenuOutcome::Invoked => {
                let _ = self.refresh_side(Side::Left, None);
                let _ = self.refresh_side(Side::Right, None);
                self.refresh_on_focus = true;
            }
            MenuOutcome::OpenFolder => {
                if self.side_panel(req.side).path != req.folder {
                    return;
                }
                let Some(name) = req.names.first() else {
                    return;
                };
                let Some(idx) = self
                    .side_panel(req.side)
                    .entries
                    .iter()
                    .position(|e| &e.name == name)
                else {
                    return;
                };
                self.double_click_row(req.side, idx);
            }
        }
    }

    /// F46.11 (T241): the menu could not even be built - `ui/mod.rs` (T243)
    /// calls this on `ShellMenu::show`'s `Err`. Exact wording: `Cannot show
    /// the context menu for "<path>": <reason>`, the same convention F39.9's
    /// `drag_out_failed` uses for its own OS-reported reason text.
    pub fn context_menu_failed(&mut self, e: ShellMenuError) {
        self.show_error(format!(
            "Cannot show the context menu for \"{}\": {}",
            e.path, e.reason
        ));
    }

    /// F46.8's second re-read (T241): `ui/mod.rs` calls this on every frame
    /// where it detects the main window regained focus (F18.5's
    /// `regained_focus`), in both drive-selector modes. A no-op unless
    /// `context_menu_finished(Invoked)` set `refresh_on_focus` - and even
    /// then, only once: this clears the flag before doing anything else, so
    /// a later focus change does nothing until another entry runs.
    pub fn main_window_focus_regained(&mut self) {
        if !self.refresh_on_focus {
            return;
        }
        self.refresh_on_focus = false;
        let _ = self.refresh_side(Side::Left, None);
        let _ = self.refresh_side(Side::Right, None);
    }

    /// Enter on the cursor row (F1.10), reused by `Command::Enter` (and so by
    /// Ctrl+PageDown, which sends the same command, F11.6) and by
    /// `double_click_row` above (T81). In a share list
    /// (`share_list_server`), with the cursor on a `Dir` entry (a listed
    /// share), this opens `\\<server>\<share>` exactly as typing that UNC
    /// path would (`open_unc`, the same helper `open_typed_path`'s UNC
    /// `Path` branch already uses) - an `Err` goes to `show_error`, just as
    /// `navigate_plan`'s own failures do. Otherwise, when the cursor is on an
    /// `EntryKind::File` (never true in a share list, F38.3 - it never shows
    /// files), F38 now opens that file via `open_entered_file` instead of
    /// doing nothing (Q15). Otherwise still (a directory or an empty panel)
    /// this is exactly the old `navigate_plan(side, plan_enter())` call,
    /// unchanged (F38.2). On the share root's own `[..]` row (T173, Finding
    /// 61), `plan_enter` gives `None` (`plan_up` is `None` at `floor`,
    /// F23.4), so this falls back to the same `share_root_server`/
    /// `open_server` path `Command::GoUp`'s dispatch arm already uses for
    /// Backspace/Ctrl+PageUp there, landing the same way.
    fn enter_row(&mut self, side: Side) {
        // 5.21 "Order of checks" (F41): remote comes before the share-list/
        // archive checks below. A folder row opens its child; `[..]` goes
        // to the parent (F1.3's "nothing at `/`"). A file row downloads and
        // opens it (F41.13, T201) - except an F40.1 archive name, which gets
        // F38's own remote-archive message instead (F40 is not extended to
        // remote archives, Q231) - never the local `open_entered_file` path
        // at the bottom of this function, which would misread `panel.path`'s
        // display text as a real filesystem path.
        if let Some(loc) = self.side_panel(side).remote.clone() {
            let panel = self.side_panel(side);
            match panel.entries.get(panel.cursor) {
                Some(entry) if entry.kind == EntryKind::Dir => {
                    let target = loc.path.child(&entry.name);
                    self.navigate_remote(side, loc.server, target, Landing::Top);
                }
                Some(entry) if entry.kind == EntryKind::Parent => {
                    if let Some((parent, landing)) = Self::remote_parent(&loc) {
                        self.navigate_remote(side, loc.server, parent, landing);
                    }
                }
                Some(entry) if entry.kind == EntryKind::File => {
                    let name = entry.name.clone();
                    if format_of_name(&name).is_some() {
                        // The same "another F3/Enter there cancels it" rule
                        // applies even to this no-op press (mirrors the
                        // nested-archive branch further down).
                        self.cancel_stale_remote_download(side);
                        self.show_error(remote_archive_message(&name));
                    } else {
                        self.start_remote_download(side, For::Open);
                    }
                }
                _ => {}
            }
            return;
        }
        if let Some(server) = self.share_list_server(side) {
            let panel = self.side_panel(side);
            let dir_name = panel
                .entries
                .get(panel.cursor)
                .filter(|entry| entry.kind == EntryKind::Dir)
                .map(|entry| entry.name.clone());
            if let Some(share) = dir_name {
                let unc = UncPath {
                    share: ShareName { server, share },
                    rest: Vec::new(),
                };
                if let Err(message) = self.open_unc(side, unc) {
                    self.show_error(message);
                }
                return;
            }
        }
        let panel = self.side_panel(side);
        let cursor_file = panel
            .entries
            .get(panel.cursor)
            .filter(|entry| entry.kind == EntryKind::File)
            .map(|entry| entry.name.clone());
        // T184, 5.20 "enter_row": an archive row is handled here, before the
        // ordinary file branch below - either entering it (F40.2) or, inside
        // an archive already, F40.13's "nested archive" message.
        if let Some(name) = cursor_file.filter(|name| format_of_name(name).is_some()) {
            if panel.archive.is_some() {
                // Review MINOR 1: this is a no-op press as far as the
                // listing goes, but F40.8's own text has "another F3/Enter
                // there" cancel a pending Unpack - so clear a stale one here
                // too, the same way `start_unpack`'s own early returns now
                // do, rather than leaving a stale extraction running after
                // the user's attention has already moved to this
                // nested-archive row. An unrelated pending navigation (not
                // an Unpack) is left alone - see `cancel_stale_unpack`'s own
                // doc comment (review MINOR 1, round 3).
                self.cancel_stale_unpack(side);
                self.show_error(nested_message(&name));
            } else {
                let target = panel.path.join(&name);
                if let Err(message) = self.navigate(side, target, Landing::Top) {
                    self.show_error(message);
                }
            }
            return;
        }
        let panel = self.side_panel(side);
        let on_file_row = panel
            .entries
            .get(panel.cursor)
            .is_some_and(|entry| entry.kind == EntryKind::File);
        if on_file_row {
            // T184 review MAJOR, now wired up by T186: a non-archive file
            // inside an archive used to fall through to `open_entered_file`
            // below, built from `panel.path.join(&entry.name)` - for a
            // member named like `C:calc.exe`, `Path::join` on Windows
            // discards `panel.path` entirely and returns the drive-relative
            // `C:calc.exe`, which can resolve to, and silently launch, a
            // real file on the real filesystem. 5.20's own text says this
            // case "starts an Unpack for `UnpackFor::Open` instead of
            // `open_entered_file`" - never falls through to the
            // real-filesystem open at all.
            if panel.archive.is_some() {
                self.start_unpack(side, UnpackFor::Open);
                return;
            }
            let entry = &panel.entries[panel.cursor];
            let path = panel.path.join(&entry.name);
            let cwd = panel.path.clone();
            self.open_entered_file(path, cwd);
            return;
        }
        let panel = self.side_panel(side);
        let plan = panel.plan_enter();
        let on_parent_row = panel
            .entries
            .get(panel.cursor)
            .is_some_and(|entry| entry.kind == EntryKind::Parent);
        if plan.is_none() && on_parent_row {
            // T173/Finding 61: `plan_enter` gives `None` on a `Parent` row
            // only at `floor` (drive root or share root), where `plan_up` is
            // `None`. Fall back to `Command::GoUp`'s own share-root case;
            // `share_root_server` is itself `None` at a drive root, so this
            // stays a no-op there, same as before.
            if let Some(server) = self.share_root_server(side) {
                self.open_server(side, server);
                return;
            }
        }
        self.navigate_plan(side, plan);
    }

    /// F38.1/F38.5 (T160): opens `path` (the cursor row's file, already
    /// checked by `enter_row`, which also builds `cwd`, the panel's folder)
    /// with its Windows file association, unconditionally - exactly the
    /// `LaunchRequest::Associated` request `launch::file_request("", ..)`
    /// builds, the same request F22.2's own default already builds for F3/F4
    /// (`open_cursor_file`), just reached from this new call site (Q190).
    /// Unlike `open_cursor_file`, there is no `Viewer`/`Editor` setting and
    /// no F22.3 `is_program_file` guard here: a program running is the point
    /// of Enter on a file (Explorer's own double-click behaviour), not a
    /// mistake to guard against. A file deleted outside the app since the
    /// last refresh gives the same F22.6 wording (`The file "<path>" does
    /// not exist.`); a launcher failure shows its own message - both through
    /// `show_error`, same as `open_cursor_file`. The panels are not
    /// refreshed afterwards (F38.6, same reason as F22.5).
    fn open_entered_file(&mut self, path: PathBuf, cwd: PathBuf) {
        if !path.is_file() {
            self.show_error(format!("The file \"{}\" does not exist.", path.display()));
            return;
        }
        let request = launch::file_request("", &path, &cwd);
        if let Err(message) = self.launcher.launch(&request) {
            self.show_error(message);
        }
    }

    /// Drive-combo/buttons selection on `side`'s panel (F1.15/F18.3,
    /// `ui/panel_view.rs`'s `PanelOutput::drive_selected`): activates that
    /// panel (like a row click, Q3) and navigates it to `root` via
    /// `PanelState::change_dir`, the same method regular directory
    /// navigation (`enter`/`go_up`) already uses. A failed navigation (for
    /// example, a removable drive that was ejected between listing the
    /// combo/buttons and picking it) shows `Dialog::Error`, consistent with
    /// how `dispatch`'s `Enter`/`GoUp` and `double_click_row` already report
    /// F1.11 errors, and refreshes `self.drives` (F18.5: "the list is read
    /// again") so a stale, now-gone drive stops being offered. Ignored while
    /// a dialog is open, like all other mouse input (`click_row`,
    /// `ctrl_click_row`, `double_click_row`).
    pub fn select_drive(&mut self, side: Side, root: PathBuf) {
        if self.dialog.is_some() {
            return;
        }
        self.end_shift_sweep();
        self.search = None; // F8.11
        self.active = side;
        if let Err(message) = self.navigate(side, root, Landing::Top) {
            self.refresh_drives();
            self.show_error(message);
        }
    }

    /// Navigates `side`'s panel to `target` with `landing` (F23.3, F23.9). Every
    /// navigation goes through here, so a pending background read of that panel
    /// is dropped first and its late result is ignored.
    ///
    /// Order of checks (T184, 5.20): an archive check always comes before the
    /// `mounts.is_network` one below, since a path below `\\srv\share\pack.zip`
    /// is "network" too but must never reach `NetJob::List`.
    /// - `target` inside an open archive (either panel's): applied
    ///   synchronously, `ix.list(inner)` - the index is already in memory, so
    ///   there is nothing to wait for.
    /// - otherwise, `target` itself names an archive (`archive_candidates`):
    ///   starts a background `ArchiveJob::Open` (F40.2, F40.15) and returns
    ///   `Ok` at once, the panel keeping its old listing until `poll_net`
    ///   applies the result.
    /// - otherwise, a local folder is read now (`Err` is the F1.11 text,
    ///   `Cannot open "<path>": <reason>`, not `ListError`'s own `Display` -
    ///   see the `map_err` below), and a network folder starts a background
    ///   read and returns `Ok` at once, exactly as before.
    pub fn navigate(
        &mut self,
        side: Side,
        target: PathBuf,
        landing: Landing,
    ) -> Result<(), String> {
        self.net_pending[net_slot(side)] = None;

        if let Some((ix, inner)) = self.archive_target(&target) {
            let shown = self.display_path(&target);
            return match ix.list(&inner) {
                Ok(entries) => {
                    let spelled = ix.resolve(&inner).unwrap_or(inner);
                    let path = archive_path(&ix.file, &spelled);
                    let floor = self.mounts.share_root_of(&ix.file);
                    let panel = self.panel_mut(side);
                    panel.floor = floor;
                    panel.archive = Some(ix);
                    panel.remote = None;
                    panel.remote_skipped = (0, SkipKind::None);
                    panel.apply_listing(path, entries, landing);
                    Ok(())
                }
                Err(InnerError::NotFound) => {
                    Err(format!("The directory \"{shown}\" does not exist."))
                }
                Err(InnerError::NotDir) => Err(format!("\"{shown}\" is not a directory.")),
            };
        }

        let candidates = archive_candidates(&target);
        if let Some((archive_file, _)) = candidates.first() {
            let archive_shown = self.display_path(archive_file);
            let shown = self.display_path(&target);
            let status = format!("Reading {archive_shown}...");
            let has_parent = self.has_parent_row(&target);
            let pending = PendingNav::new(
                PendingKind::Archive(target.clone()),
                shown,
                landing,
                None,
                status,
            );
            self.start_archive_read(side, ArchiveJob::Open { target, has_parent }, pending);
            return Ok(());
        }

        if !self.mounts.is_network(&target) {
            let entries = read_dir(&target).map_err(|e| match e {
                ListError::Io { source, .. } => {
                    format!("Cannot open \"{}\": {source}", target.display())
                }
            })?;
            let panel = self.panel_mut(side);
            panel.floor = None;
            panel.archive = None;
            panel.remote = None;
            panel.remote_skipped = (0, SkipKind::None);
            panel.apply_listing(target, entries, landing);
            // 5.21 "Order of checks": a remote panel's `path` is a display
            // value only (`loc.shown()`), never a real filesystem path -
            // this backstops that invariant directly on the local branch,
            // rather than relying only on every call site above (and every
            // other listing site in this file) remembering to clear
            // `remote` first.
            debug_assert!(!panel.path.to_string_lossy().contains("://"));
            return Ok(());
        }
        let share = self.share_of(&target)?;
        let has_parent = self.has_parent_row(&target);
        let shown = self.mounts.display_path(&target);
        let status = format!("Reading {shown}...");
        let pending = PendingNav::new(PendingKind::List(share), shown, landing, None, status);
        self.start_read(
            side,
            NetJob::List {
                path: target,
                has_parent,
            },
            pending,
        );
        Ok(())
    }

    /// `target`'s open archive and the inner parts below it (T184, 5.20
    /// "Where \"inside an archive\" lives"): `Some` when either panel shows a
    /// folder inside an archive and `target` is that archive's own file, or
    /// anywhere below it - the component-wise, case-insensitive comparison
    /// `ops::is_same_or_within` already uses elsewhere, not a second copy of
    /// it. The inner parts are `target`'s own components past the archive
    /// file, in whatever case `target` itself used; callers resolve them to
    /// the archive's own spelling when that matters.
    fn archive_target(&self, target: &Path) -> Option<(Arc<ArchiveIndex>, Vec<String>)> {
        for panel in [&self.left, &self.right] {
            if let Some(ix) = &panel.archive {
                if is_same_or_within(target, &ix.file) {
                    return Some((ix.clone(), relative_parts(target, &ix.file)));
                }
            }
        }
        None
    }

    /// Runs the plan of a `plan_enter`/`plan_up`/`plan_root` call (F1.10):
    /// nothing for `None`, otherwise [`AppState::navigate`]. A failure shows
    /// its message, and the panel does not change.
    fn navigate_plan(&mut self, side: Side, plan: Option<(PathBuf, Landing)>) {
        if let Some((path, landing)) = plan {
            if let Err(message) = self.navigate(side, path, landing) {
                self.show_error(message);
            }
        }
    }

    /// Starts connecting to a share that is not open yet, and then reading
    /// `unc`'s folder (F23.3). `side`'s panel keeps its folder and shows
    /// `Connecting to \\server\share...` until the result is applied by
    /// `poll_net`. `creds` are the credentials for this attempt, if any -
    /// `open_typed_path`'s first try, or the Credentials dialog's retry
    /// (`confirm_dialog`).
    pub fn start_open(
        &mut self,
        side: Side,
        unc: UncPath,
        creds: Option<Credentials>,
        landing: Landing,
    ) {
        self.net_pending[net_slot(side)] = None;
        let share = unc.share.clone();
        let status = format!("Connecting to \\\\{}\\{}...", share.server, share.share);
        let shown = unc.display();
        let mut pending =
            PendingNav::new(PendingKind::Open(unc.clone()), shown, landing, None, status);
        pending.creds = creds.clone();
        let job = NetJob::Open { share, unc, creds };
        self.start_read(side, job, pending);
    }

    /// Starts listing `server`'s shares (F23.14), with `creds` when the user
    /// gave any - this session's credentials for the server (F23.5/F23.10),
    /// or the Credentials dialog's retry (`confirm_dialog`, which now uses
    /// `share_list_landing` too, F23.15 and Q134 - T94). `side`'s panel keeps
    /// its folder and shows `Connecting to \\server...` until the result is
    /// applied by `poll_net`. `landing` is `share_list_landing`'s rule
    /// (`open_server`'s own caller, used by `open_typed_path`'s
    /// `UncTarget::Server` branch and by `GoUp`/Ctrl+PageUp at a share root,
    /// F23.15): `Focus(<share>)` when the panel is leaving a share of this
    /// same server, `Top` otherwise.
    pub fn start_share_list(
        &mut self,
        side: Side,
        server: String,
        creds: Option<Credentials>,
        landing: Landing,
    ) {
        self.net_pending[net_slot(side)] = None;
        let status = format!("Connecting to \\\\{server}...");
        let shown = format!(r"\\{server}");
        let mut pending = PendingNav::new(
            PendingKind::Shares(server.clone()),
            shown,
            landing,
            None,
            status,
        );
        pending.creds = creds.clone();
        let job = NetJob::Shares { server, creds };
        self.start_read(side, job, pending);
    }

    /// Starts `job` for `side` on a worker thread, as the panel's pending read.
    /// Any earlier pending read of that panel must already be dropped.
    fn start_read(&mut self, side: Side, job: NetJob, mut pending: PendingNav) {
        let id = self.net_next_id;
        self.net_next_id += 1;
        pending.id = id;
        pending.started = Instant::now();
        // F51 ("One cancel flag per request"): a fresh flag for every
        // request - `List`/`Open`/`Shares` never also has an
        // `unpack_cancel` to share one with (only `Archive`/`Unpack`/
        // `RemoteDownload` do, and none of those reach `start_read`).
        let cancel = Arc::new(AtomicBool::new(false));
        pending.connect_cancel = Some(UnpackCancelGuard(cancel.clone()));
        self.net_pending[net_slot(side)] = Some(pending);
        worker::spawn(
            id,
            side,
            job,
            self.net_backend.clone(),
            self.net_tx.clone(),
            self.repaint.clone(),
            ConnectReporter::new(
                id,
                side,
                cancel,
                self.connect_log_tx.clone(),
                self.repaint.clone(),
            ),
        );
    }

    /// Starts `job` for `side` on the archive worker thread, as the panel's
    /// pending read (T184, 5.20 "navigate") - `start_read`'s own pattern, on
    /// the separate `archive_tx`/`archive_rx` channel, but sharing the same
    /// `net_pending` slot and `net_next_id` sequence, so `pending_status`/
    /// `poll_net`'s id check work for an `Archive` pending exactly as they do
    /// for a `List`/`Open`/`Shares` one.
    fn start_archive_read(&mut self, side: Side, job: ArchiveJob, mut pending: PendingNav) {
        let id = self.net_next_id;
        self.net_next_id += 1;
        pending.id = id;
        pending.started = Instant::now();
        self.net_pending[net_slot(side)] = Some(pending);
        archive_worker::spawn(id, side, job, self.archive_tx.clone(), self.repaint.clone());
    }

    /// Starts `job` for `side` on the remote worker thread, as the panel's
    /// pending read (F41, 5.21 "Worker", task T197) - `start_read`'s/
    /// `start_archive_read`'s own pattern, on the separate `remote_tx`/
    /// `remote_rx` channel, but sharing the same `net_pending` slot and
    /// `net_next_id` sequence, so `pending_status`/`poll_net`'s id check
    /// work for a `RemoteOpen`/`RemoteList`/`RemoteCheck` pending exactly as
    /// they do for a `List`/`Open`/`Shares`/`Archive` one.
    fn start_remote_read(&mut self, side: Side, job: RemoteJob, mut pending: PendingNav) {
        let id = self.net_next_id;
        self.net_next_id += 1;
        pending.id = id;
        pending.started = Instant::now();
        // F51 ("One cancel flag per request"): a `RemoteDownload` already
        // has its own `unpack_cancel` flag for the download loop
        // (`start_remote_download`, set on `pending` before this call) -
        // its reconnect step shares that same `Arc` rather than getting a
        // second, independent one (5.28: "the two may share one `Arc`").
        // Every other kind reaching here (`RemoteOpen`/`RemoteList`/
        // `RemoteMkdir`) has no `unpack_cancel` of its own, so this gets a
        // fresh flag instead.
        let cancel = pending
            .unpack_cancel
            .as_ref()
            .map(|guard| guard.0.clone())
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        pending.connect_cancel = Some(UnpackCancelGuard(cancel.clone()));
        self.net_pending[net_slot(side)] = Some(pending);
        let ctx = WorkerContext {
            sessions: self.sessions.clone(),
            connector: self.remote_connector.clone(),
            trust: self.known_hosts.clone(),
            reporter: ConnectReporter::new(
                id,
                side,
                cancel,
                self.connect_log_tx.clone(),
                self.repaint.clone(),
            ),
        };
        remote_worker::spawn(
            id,
            side,
            job,
            ctx,
            self.remote_tx.clone(),
            self.repaint.clone(),
        );
    }

    /// F41.17's cache, read-only from outside `AppState` (`ui/panel_view.rs`'s
    /// own " · password saved" marker) - every write goes through
    /// `toggle_bookmark_password`/`forget_orphaned_password`/
    /// `refresh_saved_password_keys` instead.
    pub fn saved_password_keys(&self) -> &HashSet<ServerKey> {
        &self.saved_password_keys
    }

    /// Re-reads every key `self.secrets.list()` reports into
    /// `saved_password_keys` (5.21 "Key interfaces", task T208). `main.rs`
    /// calls this once, right after installing the real backend, so this
    /// run's cache starts seeded with whatever an earlier run already saved.
    /// Every other `AppState` (including every test's) keeps its own
    /// `saved_password_keys` in sync purely by calling `secrets.put`/
    /// `secrets.remove` itself, with no need to ever re-list. A read failure
    /// (or an unsupported store) leaves the cache empty, not stale.
    pub fn refresh_saved_password_keys(&mut self) {
        self.saved_password_keys = self
            .secrets
            .list()
            .unwrap_or_default()
            .into_iter()
            .collect();
    }

    /// F41.5's step 2 ("the session credentials for that scheme, host and
    /// port, if the user name matches or the URL has no user"), for a
    /// panel navigation that needs to reconnect without asking (F41.16):
    /// `server`'s own user is always already known by the time this runs
    /// (`ServerKey::user` is never empty for a request that actually
    /// starts), so this never needs the "URL has no user" half of F41.5's
    /// wording - it only ever has to check that the remembered user, if
    /// any, matches. `AuthInput::None` is still a well-formed result here:
    /// it is only ever reached for an already-open session's own
    /// navigation (`navigate_remote`), which does not need it at all
    /// unless the session has since been dropped (F41.16).
    fn remote_auth_for(&self, server: &ServerKey) -> AuthInput {
        let endpoint = Endpoint {
            scheme: server.scheme,
            host: server.host.clone(),
            port: server.port,
        };
        match self.remote_credentials.get(&endpoint) {
            Some(creds) if creds.user == server.user => AuthInput::Password(creds.clone()),
            _ => AuthInput::None,
        }
    }

    /// F41.2 (`open_typed_path`'s step 0/`open_url`, and step 0b's
    /// `Typed::Home` case): starts connecting to `server` (or reusing its
    /// already-open session, F41.16) and reading `url_path`'s target
    /// folder, in `side`'s pending slot.
    fn start_remote_open(
        &mut self,
        side: Side,
        server: ServerKey,
        url_path: UrlPath,
        auth: AuthInput,
    ) {
        self.net_pending[net_slot(side)] = None;
        let status = format!("Connecting to {}...", server.address());
        let shown = remote_open_shown(&server, &url_path);
        let landing = self.remote_open_landing(side, &server, &url_path);
        let mut pending = PendingNav::new(
            PendingKind::RemoteOpen {
                server: server.clone(),
                url_path: url_path.clone(),
            },
            shown,
            landing,
            None,
            status,
        );
        pending.creds = auth_creds(&auth);
        self.start_remote_read(
            side,
            RemoteJob::Open {
                url_path,
                server,
                auth,
            },
            pending,
        );
    }

    /// F12.7's landing rule (`cd_landing`'s remote parallel), for
    /// `start_remote_open`: `Focus(<name just left>)` when `url_path` is
    /// `Absolute` and names `side`'s *current* remote folder's own parent
    /// on the *same* server, `Top` otherwise - including every
    /// `Home`/`HomeRelative` open, since the resolved absolute path is not
    /// known until the request completes.
    fn remote_open_landing(&self, side: Side, server: &ServerKey, url_path: &UrlPath) -> Landing {
        let UrlPath::Absolute(path) = url_path else {
            return Landing::Top;
        };
        let Some(loc) = &self.side_panel(side).remote else {
            return Landing::Top;
        };
        if &loc.server != server || loc.path.parent().as_ref() != Some(path) {
            return Landing::Top;
        }
        loc.path
            .file_name()
            .map(|name| Landing::Focus(name.to_string()))
            .unwrap_or(Landing::Top)
    }

    /// F41.7: starts reading `server`'s `path` folder - an already-open
    /// session, or one that reconnects lazily (F41.16) - in `side`'s
    /// pending slot. The remote parallel of `navigate` for a local/share/
    /// archive target: unlike that function, this never runs synchronously,
    /// since even an already-open session's listing is a network round
    /// trip (F41.21, Q227).
    pub fn navigate_remote(
        &mut self,
        side: Side,
        server: ServerKey,
        path: RemotePath,
        landing: Landing,
    ) {
        self.net_pending[net_slot(side)] = None;
        let loc = RemoteLoc { server, path };
        let auth = self.remote_auth_for(&loc.server);
        let shown = loc.shown();
        let status = format!("Reading {shown}...");
        let mut pending = PendingNav::new(
            PendingKind::RemoteList(loc.clone()),
            shown,
            landing,
            None,
            status,
        );
        pending.creds = auth_creds(&auth);
        self.start_remote_read(side, RemoteJob::List { loc, auth }, pending);
    }

    /// `loc`'s parent, with F1.10's "cursor on the folder just left" landing
    /// (`[..]`, Backspace, Ctrl+PageUp and `Command::GoUp` in a remote
    /// panel, F41.7). `None` at `/`, where there is no parent (F1.3).
    fn remote_parent(loc: &RemoteLoc) -> Option<(RemotePath, Landing)> {
        let parent = loc.path.parent()?;
        let landing = loc
            .path
            .file_name()
            .map(|name| Landing::Focus(name.to_string()))
            .unwrap_or(Landing::Top);
        Some((parent, landing))
    }

    /// F41.15/F35/T202: the shown URL text `Command::SyncPanelPath`'s
    /// dispatch arm sends `dest` through `open_typed_path` when `source`'s
    /// panel is remote - mirrors `plan_enter`'s own `Dir`/`Parent`/`File`
    /// cases (used for a local `source`) with their remote equivalents
    /// (`loc.path.child`/`remote_parent`), but only while `source` is also
    /// the active panel (Q243's "the source pane is also the active one, so
    /// its cursor is meaningful" rule T127 already follows); otherwise, or
    /// on a `File` cursor, or at `/` with no parent, this falls back to
    /// `loc`'s own current folder unchanged - the same fallback the local
    /// branch uses (`side_panel(source).path.clone()`).
    fn remote_sync_text(&self, source: Side, loc: &RemoteLoc) -> String {
        if self.active == source {
            let panel = self.side_panel(source);
            match panel.entries.get(panel.cursor) {
                Some(entry) if entry.kind == EntryKind::Dir => {
                    return RemoteLoc {
                        server: loc.server.clone(),
                        path: loc.path.child(&entry.name),
                    }
                    .shown();
                }
                Some(entry) if entry.kind == EntryKind::Parent => {
                    if let Some((parent, _)) = Self::remote_parent(loc) {
                        return RemoteLoc {
                            server: loc.server.clone(),
                            path: parent,
                        }
                        .shown();
                    }
                }
                _ => {}
            }
        }
        loc.shown()
    }

    /// F41.9's background stat of a transfer target. `pub` so this task's
    /// own tests (`tests/remote.rs`) can drive it directly, the same way
    /// `start_open`/`start_share_list` are `pub` for `tests/app.rs`; the real
    /// `Dialog::Transfer` caller goes through [`AppState::begin_transfer_check`]
    /// instead, which also records the mapped text's trailing-separator fact
    /// (`ends_with_sep`) that only `Dialog::Transfer`'s own resolution step
    /// needs.
    ///
    /// T200 fix (DESIGN.md's own T197 note): unlike every other background
    /// read, this lives in its own dedicated `transfer_check` slot and its
    /// own dedicated `remote_check_tx`/`remote_check_rx` channel - never
    /// `net_pending`/`remote_tx`/`remote_rx` - so starting a check can never
    /// silently cancel a navigation already pending on the issuing side, and
    /// `poll_net`'s own draining of it (`poll_transfer_check`) never has to
    /// wait for "no dialog open" the way every other kind of background read
    /// still does (F23.9) - a check started from the already-open Transfer
    /// dialog would otherwise never be drained or time out at all.
    pub fn start_remote_check(&mut self, side: Side, loc: RemoteLoc) {
        self.begin_transfer_check(side, loc.server, UrlPath::Absolute(loc.path), false);
    }

    /// The real work behind [`AppState::start_remote_check`] above, shared
    /// with `confirm_dialog`'s `Dialog::Transfer` step: starts
    /// `RemoteJob::CheckTarget` for `server`/`url_path` in
    /// `self.transfer_check`, replacing whatever check (if any) was already
    /// running there - there is only ever one Transfer dialog open at a
    /// time, so only one check is ever meaningfully in flight. `url_path` is
    /// resolved against the session on the worker thread itself (review
    /// MAJOR M1), never here. `ends_with_sep` is [`Dialog::Transfer`]'s own
    /// mapped-text fact (5.9's trailing-separator rule), needed once the
    /// check's result lands (`AppState::apply_transfer_check`) - `false` for
    /// every caller other than `confirm_dialog`'s own, which has no such
    /// field to report. Returns the check's own id, for the caller to store
    /// on `Dialog::Transfer::checking` (review BLOCKER B3).
    fn begin_transfer_check(
        &mut self,
        side: Side,
        server: ServerKey,
        url_path: UrlPath,
        ends_with_sep: bool,
    ) -> u64 {
        let auth = self.remote_auth_for(&server);
        let shown = server.address_with_user();
        let mut pending = PendingNav::new(
            PendingKind::RemoteCheck {
                server: server.clone(),
                url_path: url_path.clone(),
            },
            shown,
            Landing::Keep,
            None,
            String::new(),
        );
        pending.creds = auth_creds(&auth);
        let id = self.net_next_id;
        self.net_next_id += 1;
        pending.id = id;
        pending.started = Instant::now();
        self.transfer_check = Some(TransferCheck {
            pending,
            ends_with_sep,
        });
        let ctx = WorkerContext {
            sessions: self.sessions.clone(),
            connector: self.remote_connector.clone(),
            trust: self.known_hosts.clone(),
            // F51.1: deliberately silent, not a stub - a `CheckTarget`
            // never lives in `net_pending` at all (see `TransferCheck`'s
            // own doc comment), so it has no `AppState::connecting_view` to
            // ever show, and must never show the Connecting view.
            reporter: ConnectReporter::silent(),
        };
        remote_worker::spawn(
            id,
            side,
            RemoteJob::CheckTarget {
                server,
                url_path,
                auth,
            },
            ctx,
            self.remote_check_tx.clone(),
            self.repaint.clone(),
        );
        id
    }

    /// 5.21 "open_url" step 1: the `ServerKey` `open_url` and `Dialog::
    /// Transfer`'s own URL-text mapping (F41.9, T200) both build the same
    /// way - the URL's own user, else this session's remembered user for
    /// that `Endpoint`, else an empty placeholder (never by itself a reason
    /// to ask - see `open_url`'s own doc comment).
    fn server_key_for_url(&self, url: &RemoteUrl) -> ServerKey {
        let host = url.host.to_ascii_lowercase();
        let port = url.port.unwrap_or_else(|| url.scheme.default_port());
        let endpoint = Endpoint {
            scheme: url.scheme,
            host: host.clone(),
            port,
        };
        let user = url
            .user
            .clone()
            .or_else(|| {
                self.remote_credentials
                    .get(&endpoint)
                    .map(|c| c.user.clone())
            })
            .unwrap_or_default();
        ServerKey {
            scheme: url.scheme,
            user,
            host,
            host_shown: url.host.clone(),
            port,
        }
    }

    /// F41.5 step 3 (F41.17/F41.18, Q230, task T208): a saved password for
    /// `server`'s own scheme, user, host and port, if any. `None` - never
    /// shown to the user - for an empty user (nothing could have been saved
    /// under it, Q230's key always has a real user) and for any store
    /// failure too: a store that cannot be read right now is, for this
    /// read-only, best-effort purpose, no different from one with nothing
    /// saved - `open_url`'s caller falls through to F41.5 step 4's
    /// credentials dialog exactly as it would for "no saved password".
    /// `BookmarkTogglePassword`'s own `toggle_saved_password` is the only
    /// place a store failure here is ever shown to the user.
    fn saved_password_for(&self, server: &ServerKey) -> Option<AuthInput> {
        if server.user.is_empty() {
            return None;
        }
        let password = self.secrets.get(server).ok().flatten()?;
        Some(AuthInput::Password(Credentials {
            user: server.user.clone(),
            password,
        }))
    }

    /// Review MINOR 2: the message for a missing session (`Sessions::get`
    /// returned `None`) at a point that would otherwise just show
    /// [`not_open_message`] - that text's "open it in a panel first" is
    /// actively wrong when a panel already shows `server` right now (its
    /// session was simply dropped, F41.16, and would reconnect lazily on
    /// the next navigation), so this gives
    /// [`remote_session_lost_message`] instead whenever that's the case.
    fn missing_session_message(&self, server: &ServerKey) -> String {
        let shown_by_a_panel = self.left.remote.as_ref().map(|loc| &loc.server) == Some(server)
            || self.right.remote.as_ref().map(|loc| &loc.server) == Some(server);
        if shown_by_a_panel {
            remote_session_lost_message(server)
        } else {
            not_open_message(server)
        }
    }

    /// F41.2 (`open_typed_path`'s step 0): opens `url`, the parsed F41.1
    /// target. Builds the `ServerKey` per 5.21's "open_url" step 1: the
    /// URL's own user, else this session's remembered user for that
    /// `Endpoint`, else an empty placeholder. Unlike a missing *password*
    /// (below), a missing *user* does not skip the connection attempt:
    /// F41.24's own `cd sftp://srv` example (no user anywhere) still
    /// reaches the `Unknown server` host-key dialog before anything asks
    /// for a user name - SSH's host-key check needs no user at all, and a
    /// real connect attempt (with `AuthInput::None`) is what eventually
    /// turns an empty user into the F41.5 dialog, once the worker reports
    /// back `ConnectError::NeedsCredentials`.
    ///
    /// An already-open session (F41.16) is reused without ever resolving
    /// auth at all: an `Absolute` path goes straight to `navigate_remote`
    /// (skipping `RemoteJob::Open` entirely, 5.21 step 2), and a
    /// `Home`/`HomeRelative` one still needs the job (to learn `home()`),
    /// but with `AuthInput::None` - the worker reuses the open session
    /// before `auth` is ever consulted (`remote/worker.rs::get_or_connect`).
    ///
    /// Otherwise (no open session), `auth` is resolved per F41.5's order -
    /// the URL's own password, then this session's remembered password for
    /// that user. F41.5's one explicit shortcut applies here: "a URL with a
    /// user but no password, and no session or saved password for that
    /// user, opens the dialog with the user name filled in. Nothing is sent
    /// to the server first" - but only when a user *is* already known; with
    /// none at all, the job still starts (see above).
    pub fn open_url(&mut self, side: Side, url: RemoteUrl) {
        let server = self.server_key_for_url(&url);

        if self.sessions.is_open(&server) {
            match &url.path {
                UrlPath::Absolute(path) => {
                    let landing = self.remote_open_landing(side, &server, &url.path);
                    self.navigate_remote(side, server, path.clone(), landing);
                }
                // F41.16: normally reused with no auth needed at all (the
                // session the `is_open` check above just saw is still
                // there by the time the worker runs) - but MAJOR M2 (code
                // review round 1): a session can be found to have been
                // dropped (`ConnectionLost`) by the time this specific
                // request's own `home()` call runs, in which case the
                // worker must reconnect it right there, and must do so
                // "using the session credentials without asking" (F41.16),
                // not with nothing.
                _ => {
                    let auth = self.remote_auth_for(&server);
                    self.start_remote_open(side, server, url.path, auth);
                }
            }
            return;
        }

        let endpoint = Endpoint {
            scheme: server.scheme,
            host: server.host.clone(),
            port: server.port,
        };
        let auth = url
            .password
            .clone()
            .map(|password| {
                AuthInput::Password(Credentials {
                    user: server.user.clone(),
                    password,
                })
            })
            .or_else(|| {
                self.remote_credentials
                    .get(&endpoint)
                    .filter(|creds| creds.user == server.user)
                    .map(|creds| AuthInput::Password(creds.clone()))
            })
            .or_else(|| self.saved_password_for(&server))
            .unwrap_or(AuthInput::None);

        if matches!(auth, AuthInput::None) && !server.user.is_empty() {
            self.open_remote_credentials_dialog(side, url, server.user, None);
            return;
        }
        self.start_remote_open(side, server, url.path, auth);
    }

    /// Opens F41.5's "Connect to server" dialog for `url`, with `user`/
    /// `error` prefilled as the caller already worked out.
    fn open_remote_credentials_dialog(
        &mut self,
        side: Side,
        url: RemoteUrl,
        user: String,
        error: Option<String>,
    ) {
        let server_addr = remote_server_addr_text(&url);
        self.replace_dialog(Dialog::RemoteCredentials {
            side,
            url,
            server_addr,
            user,
            password: String::new(),
            error,
        });
    }

    /// Applies one `remote_rx` result (F41, 5.21 "Worker"/"poll_net", task
    /// T197), under the same rules `poll_net`'s own `net_rx`/`archive_rx`
    /// draining already follow: a result whose id is not the panel's
    /// current pending one is dropped, and a session the result carries is
    /// always stored first, even for a stale result (F41.16).
    ///
    /// F51.5 (Q320): a result for an id `cancel_connect` already cancelled
    /// is the one exception to "always stored first" above - its session
    /// (if any) is never put into `Sessions` at all, and is instead closed
    /// on a detached thread (`teardown::spawn_detached`, never joined),
    /// before this even reaches the ordinary `is_current`/stale-id check
    /// below (which would have dropped it anyway, just without ever
    /// closing it).
    fn apply_remote_result(&mut self, result: RemoteResult) {
        let side = result.side;
        if self.cancelled_ids.remove(&result.id) {
            if let Some((_, fs)) = result.session {
                teardown::spawn_detached("commander-late-close", move || fs.close());
            }
            return;
        }
        if let Some((server, fs)) = result.session {
            self.sessions.insert(server, fs);
        }
        let slot = net_slot(side);
        let is_current = self.net_pending[slot]
            .as_ref()
            .is_some_and(|pending| pending.id == result.id);
        if !is_current {
            return;
        }
        let Some(pending) = self.net_pending[slot].take() else {
            return;
        };
        match result.outcome {
            RemoteOutcome::Listed { loc, listing } => {
                if let Some(creds) = &pending.creds {
                    let endpoint = Endpoint {
                        scheme: loc.server.scheme,
                        host: loc.server.host.clone(),
                        port: loc.server.port,
                    };
                    self.remote_credentials.insert(endpoint, creds.clone());
                }
                let skipped = (listing.skipped, listing.skipped_kind);
                let entries = to_entries(listing.entries, !loc.path.is_root());
                let is_mkdir = matches!(pending.kind, PendingKind::RemoteMkdir { .. });
                let panel = self.panel_mut(side);
                panel.floor = None;
                panel.archive = None;
                panel.remote = Some(loc.clone());
                panel.remote_skipped = skipped;
                panel.apply_listing(PathBuf::from(loc.shown()), entries, pending.landing);
                if let Some(name) = &pending.focus {
                    panel.focus_name(name);
                }
                // F41.12/F2.7 (review MAJOR M2): a successful Mkdir also
                // refreshes the other panel, mirroring the local
                // `Dialog::MkDir` arm's own "both panels refresh" rule - but
                // only when it actually shows this same remote folder.
                if is_mkdir {
                    let other_side = match side {
                        Side::Left => Side::Right,
                        Side::Right => Side::Left,
                    };
                    if self.side_panel(other_side).remote.as_ref() == Some(&loc) {
                        let _ = self.refresh_side(other_side, None);
                    }
                }
            }
            RemoteOutcome::OpenFailed(err) => {
                if pending.silent() {
                    return;
                }
                let (server, url_path) = pending_remote_identity(&pending.kind);
                let url = rebuild_remote_url(&server, &url_path, pending.creds.as_ref());
                match err {
                    ConnectError::HostKeyUnknown(info) => {
                        self.replace_dialog(Dialog::HostKey {
                            side,
                            url,
                            server,
                            kind: HostKeyPrompt::New(*info),
                        });
                    }
                    ConnectError::HostKeyChanged { trusted, offered } => {
                        self.replace_dialog(Dialog::HostKey {
                            side,
                            url,
                            server,
                            kind: HostKeyPrompt::Changed {
                                trusted: *trusted,
                                offered: *offered,
                            },
                        });
                    }
                    ConnectError::NeedsCredentials => {
                        self.open_remote_credentials_dialog(side, url, server.user.clone(), None);
                    }
                    ConnectError::AuthFailed => {
                        self.open_remote_credentials_dialog(
                            side,
                            url,
                            server.user.clone(),
                            Some(connect_error_message(&ConnectError::AuthFailed, &server)),
                        );
                    }
                    other => self.show_error(connect_error_message(&other, &server)),
                }
            }
            RemoteOutcome::Failed(err) => {
                if pending.silent() {
                    return;
                }
                // F41.12 (T200): a `RemoteMkdir` pending's failure gets its
                // own wording (`remote_mkdir_error_message`), not the
                // generic F41.8 folder-read text.
                if let PendingKind::RemoteMkdir { attempted, .. } = &pending.kind {
                    self.show_error(remote_mkdir_error_message(&err, attempted));
                } else {
                    self.show_error(remote_folder_error_message(&err, &pending.shown));
                }
            }
            RemoteOutcome::Checked { .. } => {
                // T200: `RemoteJob::CheckTarget`'s result always arrives on
                // `remote_check_rx`, drained by `poll_transfer_check`, never
                // here - `apply_remote_result` only ever runs for a result
                // taken off `remote_rx`, which a `CheckTarget` job is never
                // given (`begin_transfer_check` hands it `remote_check_tx`).
                unreachable!("a CheckTarget result arrives via remote_check_rx, not remote_rx");
            }
            RemoteOutcome::Downloaded(result) => {
                let PendingKind::RemoteDownload { for_, loc, shown } = pending.kind else {
                    unreachable!(
                        "apply_remote_result only ever handles a RemoteDownload pending here"
                    )
                };
                match result {
                    Ok(file) => self.finish_remote_download(for_, file, loc, shown),
                    Err(error) => {
                        self.show_error(format!("Cannot open \"{shown}\": {}", error.reason()));
                    }
                }
            }
        }
    }

    /// F41.13/F41.14's own success path (T201, `finish_unpack`'s remote
    /// parallel): what happens with the freshly downloaded temporary `file`
    /// once a `RemoteDownload` succeeds, depending on which of F3/Enter/F4
    /// started it (`for_`). `shown` is the file's own F41.3 display text
    /// (the URL), used as the built-in viewer's title path (`For::View`).
    /// - `View`: the built-in viewer when the `Viewer` setting is empty
    ///   (`Viewer::open_shown`, keeping `shown` - not `file` - as the
    ///   title's path), otherwise F22's own launcher-request mechanism with
    ///   `file` and its own parent folder as `cwd` - exactly `finish_unpack`'s
    ///   own `View` arm, just fed the downloaded file's path instead of an
    ///   extracted member's.
    /// - `Open`: F38's own `open_entered_file(file, <file's own folder>)`.
    /// - `Edit`: `start_edit_watch` (F41.14) runs *before* the launcher is
    ///   even asked to start the editor (review MINOR 2, round 2) - some
    ///   editors rewrite the file themselves on open (line-ending
    ///   normalization, an autosave), and starting the watch only
    ///   afterwards would capture that rewrite as the baseline instead of
    ///   as a real save, silently missing it. Then F22's editor request
    ///   with `file` (the `Editor` setting, or the association, same as
    ///   `open_cursor_file`'s own tail) - a launch failure drops the watch
    ///   again (it never actually opened, so there is nothing to watch for)
    ///   on top of the usual error.
    fn finish_remote_download(&mut self, for_: For, file: PathBuf, loc: RemoteLoc, shown: String) {
        let cwd = file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| file.clone());
        match for_ {
            For::View => {
                let setting = self.settings.programs.viewer.clone();
                if launch::program_text(&setting).is_none() {
                    self.open_internal_viewer_shown(file, PathBuf::from(shown));
                } else {
                    let request = launch::file_request(&setting, &file, &cwd);
                    if let Err(message) = self.launcher.launch(&request) {
                        self.show_error(message);
                    }
                }
            }
            For::Open => self.open_entered_file(file, cwd),
            For::Edit => {
                let setting = self.settings.programs.editor.clone();
                let request = launch::file_request(&setting, &file, &cwd);
                let watch_id = self.start_edit_watch(file, loc);
                if let Err(message) = self.launcher.launch(&request) {
                    self.show_error(message);
                    self.edit_watches.retain(|entry| entry.id != watch_id);
                }
            }
        }
    }

    /// F41.14 (T201): starts watching `file` (the temporary copy of `loc`
    /// just downloaded for Edit) via `remote_edit::start_watch`, and
    /// remembers `loc` so `poll_edit_watches` knows where to upload a later
    /// settled save back to. The watch keeps running for the rest of the
    /// session (`edit_watches`' own field doc) - this is never called twice
    /// for the exact same `(id, file)` pair, since each F4 download always
    /// allocates a brand new temporary file. Returns the watch's own id, so
    /// `finish_remote_download` can remove it again if the launcher then
    /// fails to actually start the editor (review MINOR 2, round 2).
    fn start_edit_watch(&mut self, file: PathBuf, loc: RemoteLoc) -> u64 {
        let id = self.next_edit_watch_id;
        self.next_edit_watch_id += 1;
        let watch = remote_edit::start_watch(
            id,
            file.clone(),
            self.edit_tx.clone(),
            self.repaint.clone(),
            self.edit_poll,
        );
        self.edit_watches.push(EditWatchEntry {
            id,
            _watch: watch,
            loc,
            temp: file,
        });
        id
    }

    /// F41.14: drains `edit_rx` - every settled save reported by an open
    /// edit watch (`EditEvent::Changed`) - and queues exactly one upload per
    /// event: `upload_job(temp, fs, path, shown)` when the watch's own
    /// server already has an open session (`sessions.get`), or
    /// `reconnect_then_upload_job` otherwise (review MAJOR 2, round 2) -
    /// which reconnects with the remembered session credentials on the
    /// job's own worker thread, only failing with the per-file
    /// `NeedsSignIn` text if *that* would need a dialog (F41.14: "If the
    /// session has been lost, the upload reconnects... If that needs a
    /// dialog, the upload fails with the per-file error"). A `watch` id
    /// with no matching entry (the watch was somehow dropped without
    /// removing its own event - never actually happens today, since nothing
    /// removes an entry early) is silently ignored. Called by `poll_net`,
    /// unconditionally - unlike `net_pending`'s own reads, an edit watch has
    /// nothing to do with panel navigation or F23.9, so a dialog being open
    /// elsewhere must never hold its uploads back.
    fn poll_edit_watches(&mut self) {
        while let Ok(EditEvent::Changed { watch }) = self.edit_rx.try_recv() {
            let Some(entry) = self.edit_watches.iter().find(|e| e.id == watch) else {
                continue;
            };
            let loc = entry.loc.clone();
            let temp = entry.temp.clone();
            let shown = loc.shown();
            let run = match self.sessions.get(&loc.server) {
                Some(fs) => remote_upload_job(temp.clone(), fs, loc.path.clone(), shown.clone()),
                None => reconnect_then_upload_job(
                    WorkerContext {
                        sessions: self.sessions.clone(),
                        connector: self.remote_connector.clone(),
                        trust: self.known_hosts.clone(),
                        // F51.1: deliberately silent, not a stub - this
                        // reconnect runs on a `JobQueue` worker thread, not
                        // a `net_pending` panel request, so there is no
                        // panel for it to ever show the Connecting view on.
                        reporter: ConnectReporter::silent(),
                    },
                    loc.server.clone(),
                    self.remote_auth_for(&loc.server),
                    temp.clone(),
                    loc.path.clone(),
                    shown.clone(),
                ),
            };
            let meta = JobMeta {
                kind: OpKind::Copy,
                sources: vec![temp],
                destination: Some(PathBuf::from(shown)),
            };
            self.submit_job(meta, run);
        }
    }

    /// Drains `remote_check_rx` (F41.9, T200), unconditionally - this is the
    /// one background read that must keep going, and time out, even while
    /// `Dialog::Transfer` (or any other dialog) is open; see `poll_net`'s
    /// own doc comment and `remote_check_tx`'s field doc for why a separate
    /// channel/slot is what makes that safe. A result whose id doesn't match
    /// `transfer_check`'s current one is a superseded/stale check, dropped
    /// exactly like any other stale background result (F23.9) - its session,
    /// if any, is still recorded first (F41.16's "always stored, even for a
    /// stale result" rule). Once a current result lands,
    /// `AppState::apply_transfer_check` finishes resolving it. A check still
    /// pending past `net_timeout` is dropped with the F23.8 timeout text put
    /// into `Dialog::Transfer`'s own `error` line (5.21's "poll_net" rule for
    /// `RemoteCheck`) rather than a separate Error dialog - there is nowhere
    /// else for it to go while that same dialog is what's still open.
    fn poll_transfer_check(&mut self, now: Instant) {
        while let Ok(result) = self.remote_check_rx.try_recv() {
            self.results_applied += 1;
            if let Some((server, fs)) = result.session {
                self.sessions.insert(server, fs);
            }
            let is_current = self
                .transfer_check
                .as_ref()
                .is_some_and(|check| check.pending.id == result.id);
            if !is_current {
                continue;
            }
            let check = self
                .transfer_check
                .take()
                .expect("is_current just confirmed transfer_check is Some");
            let RemoteOutcome::Checked {
                server,
                path,
                result,
            } = result.outcome
            else {
                // `RemoteJob::CheckTarget` only ever produces `Checked`
                // (`remote/worker.rs::run`) - kept so this stays exhaustive
                // defensively, the same way other not-yet-reachable
                // branches in this file are.
                continue;
            };
            self.apply_transfer_check(check, server, path, result);
        }

        if let Some(check) = &self.transfer_check {
            if now.saturating_duration_since(check.pending.started) >= self.net_timeout {
                let check_id = check.pending.id;
                let server = check.pending.kind.server().to_string();
                self.transfer_check = None;
                // Review BLOCKER B3: only touch `Dialog::Transfer` if it is
                // still the *same* one this check belongs to - a dialog
                // that was cancelled and/or replaced while the check was
                // still in flight (`cancel_dialog`/`replace_dialog` already
                // clear `transfer_check` itself, but a fresh `Dialog::
                // Transfer` opened in the meantime would otherwise still
                // match the `Some(Dialog::Transfer { .. })` pattern here).
                if let Some(Dialog::Transfer {
                    checking, error, ..
                }) = &mut self.dialog
                {
                    if *checking == Some(check_id) {
                        *checking = None;
                        *error = Some(timeout_message(&server));
                    }
                }
            }
        }
    }

    /// Finishes `Dialog::Transfer`'s F41.9 background check once its
    /// `Checked` result has landed (`poll_transfer_check`): resolves the
    /// target the same way F3.3/F3.4 would for a local one - [`RemoteDestKind`]
    /// in place of [`Destination`], the checked `RemoteMeta` in place of a
    /// filesystem query, and [`RemotePath::is_same_or_inside`] in place of
    /// `validate`'s canonicalizing comparisons (F41.9's own, simpler "same
    /// server, same path" rule) - then builds and submits the Copy/Move job,
    /// exactly like the synchronous branch of `confirm_dialog`'s own
    /// `Dialog::Transfer` arm does for a local target. On any failure, the
    /// dialog stays open with `error` set (and `error` is cleared the
    /// moment a *new* check starts, `confirm_dialog`'s own job - review ux
    /// MAJOR 2), the same "stay open" pattern that branch already uses.
    ///
    /// Review BLOCKER B3: this only ever acts on `Dialog::Transfer` if its
    /// own `checking` still names *this* check's id - a dialog that was
    /// cancelled and reopened (or replaced by some other dialog) while the
    /// check was still in flight is left completely alone, even though it
    /// may itself be a `Dialog::Transfer` with its own, different check
    /// running.
    fn apply_transfer_check(
        &mut self,
        check: TransferCheck,
        server: ServerKey,
        path: Option<RemotePath>,
        result: Result<Option<RemoteMeta>, RemoteError>,
    ) {
        let (kind, sources, source_remote) = match &self.dialog {
            Some(Dialog::Transfer {
                checking,
                kind,
                sources,
                source_remote,
                ..
            }) if *checking == Some(check.pending.id) => {
                (*kind, sources.clone(), source_remote.clone())
            }
            _ => return,
        };
        if let Some(Dialog::Transfer { checking, .. }) = &mut self.dialog {
            *checking = None;
        }

        let meta = match result {
            Ok(meta) => meta,
            Err(e) => {
                // Review MINOR (round 2): names the exact path that was
                // being checked whenever it resolved at all (true for
                // every `Absolute` target, and for `Home`/`HomeRelative`
                // once `fs.home()` itself succeeded) - only the bare
                // server address when resolving the path itself is what
                // failed, since there is no path to show then.
                let shown = match &path {
                    Some(p) => RemoteLoc {
                        server: server.clone(),
                        path: p.clone(),
                    }
                    .shown(),
                    None => server.address_with_user(),
                };
                if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                    *error = Some(remote_folder_error_message(&e, &shown));
                }
                return;
            }
        };
        let Some(path) = path else {
            unreachable!(
                "remote/worker.rs::check_target only ever reports Ok(meta) once `path` resolved"
            );
        };
        let loc = RemoteLoc { server, path };

        // Review BLOCKER B4: a remote item's exact name comes from the
        // panel's own listing, never re-derived from a display `PathBuf`
        // (`Path::file_name()` mis-parses a literal `\` inside a Unix file
        // name, or a name ending in `..`, as a path component). Only
        // meaningful when `source_remote` is `Some` - `sources` are plain
        // local paths otherwise (a local-to-remote transfer, or - review
        // BLOCKER B2 - a drop onto a remote panel).
        let names = if source_remote.is_some() {
            self.active_panel().target_names()
        } else {
            Vec::new()
        };
        // Review MAJOR (round 2): `single_source_kind` (not `names`, which
        // is only ever populated for a remote source above) is what tells
        // a single *local* source's own kind without touching disk - F5/F6
        // from a local panel finds it in `active_panel()`'s own listing.
        // That lookup can never succeed for a drop's sources (real local
        // paths that were never any panel's own row), so that specific
        // case falls back to a direct `is_dir()` call, exactly like the
        // plain local-to-local branch (`ops::resolve_destination`) already
        // does for a drop.
        let single_source_is_dir = match single_source_kind(self.active_panel(), &sources) {
            Some(found) => found == EntryKind::Dir,
            None => matches!(sources.as_slice(), [only] if only.is_dir()),
        };

        let dest_kind = match resolve_remote_destination(
            &loc.path,
            meta.as_ref(),
            check.ends_with_sep,
            sources.len(),
            single_source_is_dir,
        ) {
            Ok(kind) => kind,
            Err(e) => {
                if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                    *error = Some(e.to_string());
                }
                return;
            }
        };

        // F41.9's same-server "onto/into itself" checks: only meaningful
        // when the sources are themselves remote and on the exact same
        // server as the (already resolved) target - a local source, or a
        // remote one on a different server, can never land on or inside
        // itself.
        if let Some(src_loc) = &source_remote {
            if src_loc.server == loc.server {
                let op = kind.verb();
                for name in &names {
                    let src_path = src_loc.path.child(name);
                    let effective_dest = match &dest_kind {
                        RemoteDestKind::IntoDir(dir) => dir.child(name),
                        RemoteDestKind::As(p) => p.clone(),
                    };
                    if effective_dest == src_path {
                        if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                            *error = Some(format!("Cannot {op} a file onto itself"));
                        }
                        return;
                    }
                    let is_dir = self
                        .active_panel()
                        .entries
                        .iter()
                        .any(|e| e.name == *name && e.kind == EntryKind::Dir);
                    if is_dir && effective_dest.is_same_or_inside(&src_path) {
                        if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                            *error = Some(format!("Cannot {op} a directory into itself"));
                        }
                        return;
                    }
                }
            }
        }

        let target_message = self.missing_session_message(&loc.server);
        let Some(fs) = self.sessions.get(&loc.server) else {
            if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                *error = Some(target_message);
            }
            return;
        };
        let dest_path = match &dest_kind {
            RemoteDestKind::IntoDir(p) | RemoteDestKind::As(p) => p.clone(),
        };
        let dest_loc = RemoteLoc {
            server: loc.server.clone(),
            path: dest_path,
        };
        let dest_shown = dest_loc.shown();
        let dest_endpoint = |p: &RemotePath| EndpointRef::Remote {
            fs: fs.clone(),
            shown: RemoteLoc {
                server: loc.server.clone(),
                path: p.clone(),
            }
            .shown(),
            path: p.clone(),
        };
        let transfer_dest = match &dest_kind {
            RemoteDestKind::IntoDir(p) => TransferDest::IntoDir(dest_endpoint(p)),
            RemoteDestKind::As(p) => TransferDest::As(dest_endpoint(p)),
        };

        // Review MINOR 3: `JobMeta.sources` always shows the shown path
        // (`RemoteLoc::shown`, F41.3), never a display `PathBuf`'s own
        // backslashes, for a remote source.
        let (endpoint_sources, meta_sources): (Vec<EndpointRef>, Vec<PathBuf>) =
            if let Some(src_loc) = &source_remote {
                let source_message = self.missing_session_message(&src_loc.server);
                let Some(src_fs) = self.sessions.get(&src_loc.server) else {
                    if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                        *error = Some(source_message);
                    }
                    return;
                };
                names
                    .iter()
                    .map(|name| {
                        let path = src_loc.path.child(name);
                        let shown = RemoteLoc {
                            server: src_loc.server.clone(),
                            path: path.clone(),
                        }
                        .shown();
                        (
                            EndpointRef::Remote {
                                fs: src_fs.clone(),
                                shown: shown.clone(),
                                path,
                            },
                            PathBuf::from(shown),
                        )
                    })
                    .unzip()
            } else {
                (
                    sources.iter().cloned().map(EndpointRef::Local).collect(),
                    sources.clone(),
                )
            };

        self.dialog = None;
        let job_meta = JobMeta {
            kind,
            sources: meta_sources,
            destination: Some(PathBuf::from(dest_shown)),
        };
        let run = match kind {
            OpKind::Copy => remote_copy_job(endpoint_sources, transfer_dest),
            OpKind::Move => remote_move_job(endpoint_sources, transfer_dest),
            OpKind::Delete => unreachable!("Dialog::Transfer is never built with OpKind::Delete"),
            OpKind::Pack => unreachable!("Dialog::Transfer is never built with OpKind::Pack"),
        };
        self.submit_job(job_meta, run);
    }

    /// Review MINOR 1 (round 3): drops `side`'s pending slot only when what
    /// is actually sitting there is a stale `PendingKind::Unpack` - never an
    /// unrelated in-flight `List`/`Open`/`Shares`/`Archive` navigation that
    /// merely happens to be pending on the same side. `start_unpack`'s own
    /// early-return cancel and `enter_row`'s nested-archive branch both call
    /// this instead of clearing the slot unconditionally: `net_pending` is
    /// shared infrastructure (T184), so an unconditional clear there would
    /// also silently cancel that unrelated navigation, contradicting 5.20's
    /// "a folder row, `[..]` or an empty panel does nothing, as F22.1 says" -
    /// a normal (non-archive) panel's F3 on an equivalent row leaves any
    /// pending entry alone, and this should too. `start_archive_read`'s own
    /// unconditional replace (the normal "drop whatever was pending first"
    /// rule every navigation kind already gets when it actually starts a new
    /// one) is untouched by this - it only narrows the two call sites that
    /// fire for a press that may turn out to be a no-op.
    fn cancel_stale_unpack(&mut self, side: Side) {
        let is_unpack = matches!(
            self.net_pending[net_slot(side)].as_ref().map(|p| &p.kind),
            Some(PendingKind::Unpack { .. })
        );
        if is_unpack {
            self.net_pending[net_slot(side)] = None;
        }
    }

    /// F40.8 (T186, 5.20 "Unpack"): starts extracting `side`'s cursor
    /// file - already known to be a member of an open archive - to a fresh
    /// temporary file, in the panel's pending slot. Clears that slot up
    /// front when a stale Unpack is sitting there (the same "drop whatever
    /// was pending there first" rule `navigate`/`start_open`/
    /// `start_share_list` each apply at their own top), so a new navigation,
    /// or another F3/Enter on this same panel - even one of this function's
    /// own early returns below - drops an already-pending Unpack, and so its
    /// `UnpackCancelGuard`, promptly (review MINOR 1: F40.8's own text -
    /// "another F3/Enter there cancels the extraction" - reads as applying
    /// even when this particular press turns out to be a no-op, not only
    /// when it starts a new Unpack). An unrelated pending navigation (not an
    /// Unpack) is left alone - see `cancel_stale_unpack`'s own doc comment
    /// (review MINOR 1, round 3).
    /// Marks are ignored (F40.8's own "as for F3 and F38" rule): this always
    /// acts on the cursor row, never on marked targets. A folder row, `[..]`
    /// or an empty panel does nothing beyond that cancellation (F22.1/
    /// F40.4), mirroring `open_cursor_file`'s own identical early return for
    /// a non-file cursor row.
    fn start_unpack(&mut self, side: Side, for_: UnpackFor) {
        self.cancel_stale_unpack(side);
        let panel = self.side_panel(side);
        let Some(ix) = panel.archive.clone() else {
            return;
        };
        let Some(entry) = panel.entries.get(panel.cursor) else {
            return;
        };
        if entry.kind != EntryKind::File {
            return;
        }
        let name = entry.name.clone();
        let shown = panel.child_path(&name);
        let mut inner = relative_parts(&panel.path, &ix.file);
        inner.push(name.clone());
        // Defensive, mirroring `confirm_dialog`'s own identical guard around
        // `ix.plan` (T185 review round 2): can't currently happen, since the
        // cursor row always comes from a real `ix.list` entry in the first
        // place, but surfaced as an explicit error instead of silently doing
        // nothing if it ever did.
        let Some(member) = ix.member(&inner) else {
            let shown_text = self.display_path(&shown);
            self.show_error(format!(
                "\"{shown_text}\" could not be resolved inside the archive"
            ));
            return;
        };

        let dest = self.temp_files.alloc(&name);
        let status = format!("Unpacking {name}...");
        let cancel = Arc::new(AtomicBool::new(false));
        let mut pending = PendingNav::new(
            PendingKind::Unpack {
                for_,
                shown: shown.clone(),
            },
            self.display_path(&shown),
            Landing::Top,
            None,
            status,
        );
        pending.unpack_cancel = Some(UnpackCancelGuard(cancel.clone()));
        let job = ArchiveJob::Unpack {
            index: ix,
            member,
            dest,
            cancel,
        };
        self.start_archive_read(side, job, pending);
    }

    /// `cancel_stale_unpack`'s own remote parallel (F41.13, T201): drops
    /// `side`'s pending slot only when what is actually sitting there is a
    /// stale `PendingKind::RemoteDownload` - never an unrelated in-flight
    /// navigation that merely happens to be pending on the same side (the
    /// same reasoning as `cancel_stale_unpack`'s own doc comment).
    fn cancel_stale_remote_download(&mut self, side: Side) {
        let is_download = matches!(
            self.net_pending[net_slot(side)].as_ref().map(|p| &p.kind),
            Some(PendingKind::RemoteDownload { .. })
        );
        if is_download {
            self.net_pending[net_slot(side)] = None;
        }
    }

    /// F41.13/F41.14 (T201): `start_unpack`'s remote parallel - starts
    /// downloading `side`'s cursor file (a remote panel's file row) to a
    /// fresh temporary file (F40.8's `TempFiles` mechanism), in the panel's
    /// pending slot, for F3's `View`, Enter/F38's `Open` or F4's `Edit`
    /// (`for_`). Clears a stale `RemoteDownload` pending up front (the same
    /// "another F3/F4/Enter there cancels the download" rule `start_unpack`
    /// already applies even for one of its own no-op early returns), so a
    /// new navigation or another F3/F4/Enter on this panel always drops an
    /// already-pending download promptly. Marks are ignored, as for F3/F4/
    /// F38 generally: this always acts on the cursor row. A folder row,
    /// `[..]` or an empty panel does nothing beyond that cancellation
    /// (F22.1/F41.13).
    ///
    /// F22.3's program-file check (F41.14: "runs first, as for a local
    /// file") happens here, before the download ever starts - `for_ ==
    /// For::Edit` only, exactly `open_cursor_file`'s own `OpenKey::Edit`
    /// check, since F3/Enter never run that check either (F36.1/F38.1).
    fn start_remote_download(&mut self, side: Side, for_: For) {
        self.cancel_stale_remote_download(side);
        let panel = self.side_panel(side);
        let Some(loc) = panel.remote.clone() else {
            return;
        };
        let Some(entry) = panel.entries.get(panel.cursor) else {
            return;
        };
        if entry.kind != EntryKind::File {
            return;
        }
        let name = entry.name.clone();

        if for_ == For::Edit {
            let setting = self.settings.programs.editor.clone();
            let pathext = std::env::var("PATHEXT").ok();
            if launch::program_text(&setting).is_none()
                && launch::is_program_file(&name, pathext.as_deref())
            {
                self.show_error(format!(
                    "\"{name}\" is a program and F4 does not run programs. To edit it, set an editor program in Settings > Programs."
                ));
                return;
            }
        }

        let file_loc = RemoteLoc {
            server: loc.server.clone(),
            path: loc.path.child(&name),
        };
        let shown = file_loc.shown();
        let dest = self.temp_files.alloc(&name);
        let status = format!("Downloading {name}...");
        let cancel = Arc::new(AtomicBool::new(false));
        // Review MAJOR 1 (round 2): the session credentials remembered for
        // this server (F41.16), passed to the worker so it can reconnect
        // exactly like `List`/`Mkdir` do if the session has since been
        // dropped (an idle timeout, say) - never a dialog from here either
        // way (F41.16: "a job never opens a dialog").
        let auth = self.remote_auth_for(&file_loc.server);
        let mut pending = PendingNav::new(
            PendingKind::RemoteDownload {
                for_,
                loc: file_loc.clone(),
                shown: shown.clone(),
            },
            shown,
            Landing::Top,
            None,
            status,
        );
        pending.unpack_cancel = Some(UnpackCancelGuard(cancel.clone()));
        pending.creds = auth_creds(&auth);
        self.start_remote_read(
            side,
            RemoteJob::Download {
                loc: file_loc,
                dest,
                cancel,
                auth,
            },
            pending,
        );
    }

    /// The share that `path` is in: its open mount's share, or the share its
    /// UNC text names (F23.1). `Err` is the F23.1 text for a path that names no
    /// share.
    fn share_of(&self, path: &Path) -> Result<ShareName, String> {
        if let Some(mount) = self.mounts.containing(path) {
            return Ok(mount.share.clone());
        }
        parse_unc(&path.to_string_lossy()).map(|unc| unc.share)
    }

    /// True when a network folder listing gets a `[..]` row: every network
    /// folder, including a share root (T173, Finding 61, reversing Q131),
    /// gets one. Enter, double-click and Ctrl+PageDown on a share root's
    /// `[..]` row fall back to `share_root_server`/`open_server`, the same
    /// path Backspace/Ctrl+PageUp's `Command::GoUp` arm already uses there
    /// (F23.15).
    ///
    /// This cannot delegate to `is_root` (`path.parent().is_none()`): on
    /// Windows a real UNC share root's `parent()` is also `None`, which
    /// would make `is_root` true and the row vanish there. Both call sites
    /// are already past an `is_network` check, so every network path simply
    /// gets the row.
    fn has_parent_row(&self, path: &Path) -> bool {
        self.mounts.is_network(path) || !is_root(path)
    }

    /// Re-reads `side`'s folder after an operation (F1.16, F2.7), keeping the
    /// cursor and marks. A local panel is read now and its error is returned.
    /// A network panel starts a silent background read, and does nothing
    /// while a *navigation* is pending there (F23.9). A silent refresh
    /// already pending there does not block this one: it is superseded (its
    /// old request is dropped, so its late result is ignored) by a new
    /// silent read with this call's own `focus`, the same way `navigate`
    /// supersedes whatever was pending before it.
    fn refresh_side(&mut self, side: Side, focus: Option<String>) -> Result<(), String> {
        // 5.21 "Order of checks" (F41): a remote panel is checked before
        // the archive check below. Every remote listing runs in the
        // background (F41.7), so this starts a silent `List` (`Landing::
        // Keep`) exactly like a share's own refresh below, and does
        // nothing while a *navigation* is already pending there (F23.9) -
        // same `blocked` guard, checked first.
        if let Some(loc) = self.side_panel(side).remote.clone() {
            let blocked = self.net_pending[net_slot(side)]
                .as_ref()
                .is_some_and(|pending| !pending.silent());
            if blocked {
                return Ok(());
            }
            let auth = self.remote_auth_for(&loc.server);
            let mut pending = PendingNav::new(
                PendingKind::RemoteList(loc.clone()),
                loc.shown(),
                Landing::Keep,
                focus,
                String::new(),
            );
            pending.creds = auth_creds(&auth);
            self.start_remote_read(side, RemoteJob::List { loc, auth }, pending);
            return Ok(());
        }
        // T184, 5.20 "refresh_side": an archive panel is re-applied from the
        // index already in memory, synchronously, before every other check
        // below (the "Order of checks" rule) and never through the pending
        // slot - Q209's "the archive is not read again". A path inside an
        // archive is "network" too whenever the archive itself sits in a
        // share, so this must come before the `is_network` branch reaches it.
        if let Some(ix) = self.side_panel(side).archive.clone() {
            let path = self.side_panel(side).path.clone();
            let inner = relative_parts(&path, &ix.file);
            if let Ok(entries) = ix.list(&inner) {
                let panel = self.panel_mut(side);
                panel.apply_listing(path, entries, Landing::Keep);
                if let Some(name) = focus {
                    panel.focus_name(&name);
                }
            }
            return Ok(());
        }
        // F23.14 "Refresh" (T81): a share list is never re-read after a file
        // operation - it has no folder on disk to re-read, and `floor` (not
        // `mounts.is_network`, which differs per OS for `\\srv`) is what
        // tells a share list apart from an open share's own root.
        if self.share_list_server(side).is_some() {
            return Ok(());
        }
        let path = self.side_panel(side).path.clone();
        if !self.mounts.is_network(&path) {
            let panel = self.panel_mut(side);
            // Same F1.11 text as `navigate`'s local branch
            // (`Cannot open "<path>": <reason>`), not `ListError`'s own
            // `Display` (`cannot read "<path>": <reason>`) - see this
            // review fix-up's finding 4.
            let result = panel.refresh().map_err(|e| match e {
                ListError::Io { source, .. } => {
                    format!("Cannot open \"{}\": {source}", path.display())
                }
            });
            if let Some(name) = focus {
                panel.focus_name(&name);
            }
            return result;
        }
        let blocked = self.net_pending[net_slot(side)]
            .as_ref()
            .is_some_and(|pending| !pending.silent());
        if blocked {
            return Ok(());
        }
        let share = self.share_of(&path)?;
        let has_parent = self.has_parent_row(&path);
        let shown = self.mounts.display_path(&path);
        let pending = PendingNav::new(
            PendingKind::List(share),
            shown,
            Landing::Keep,
            focus,
            String::new(),
        );
        self.start_read(side, NetJob::List { path, has_parent }, pending);
        Ok(())
    }

    /// F51.1/F51.3/F51.10 (5.28 "Log events travel on their own channel"):
    /// drains `connect_log_rx` and appends each line to the matching
    /// pending's own `log`, then latches `view_shown` for every pending
    /// that has earned it. Called by `poll_net`, first and unconditionally
    /// (before even its own dialog check) - a log line never has anything
    /// to do with a dialog.
    ///
    /// A line is appended only when its id matches `net_pending[slot].id`
    /// and that pending is not silent (`PendingNav::silent`); anything else
    /// (a stale id - the request was replaced, cancelled or already timed
    /// out - or a silent refresh's own lines) is dropped outright, never
    /// even counted against `MAX_LOG_LINES`. A kept line still beyond that
    /// cap drops the oldest one first (F51.3's "at most 100 lines").
    ///
    /// Then, for each side, `view_shown` becomes `true` once both: the
    /// pending is non-silent with a non-empty `log` (F51.1's "whose worker
    /// has reported at least one connect-log line for its own id"), and
    /// `now >= started + CONNECTING_VIEW_DELAY`. It never flips back once
    /// set (`PendingNav::view_shown`'s own doc comment) - this only ever
    /// sets it, never clears it.
    fn drain_connect_log(&mut self, now: Instant) {
        while let Ok(event) = self.connect_log_rx.try_recv() {
            let slot = net_slot(event.side);
            let Some(pending) = &mut self.net_pending[slot] else {
                continue;
            };
            if pending.id != event.id || pending.silent() {
                continue;
            }
            if pending.log.len() >= MAX_LOG_LINES {
                pending.log.remove(0);
            }
            pending.log.push(event.line);
        }
        for side in [Side::Left, Side::Right] {
            let slot = net_slot(side);
            let Some(pending) = &mut self.net_pending[slot] else {
                continue;
            };
            if !pending.view_shown
                && !pending.silent()
                && !pending.log.is_empty()
                && now >= pending.started + CONNECTING_VIEW_DELAY
            {
                pending.view_shown = true;
            }
        }
    }

    /// Applies the background reads that finished since the last call (F23.9).
    /// Called by `ui/mod.rs` every frame, after `on_job_events`, with the
    /// current time (a test passes a later one to reach the timeout).
    ///
    /// Nothing is taken while a dialog is open, so the results wait (F23.9) -
    /// except the Transfer dialog's own background check (F41.9, T200),
    /// drained by `poll_transfer_check` first, unconditionally: that one
    /// needs to reach `Dialog::Transfer` (or time out) while that very
    /// dialog is still open, and its own dedicated channel/slot
    /// (`remote_check_tx`/`transfer_check`) means draining it can never also
    /// pop an unrelated result that must stay queued. Every result's mount
    /// is recorded, also a stale one's (F23.10). A result whose id is not
    /// the panel's pending one is dropped. The others are applied, or their
    /// F23.8 error is shown (nothing for a silent refresh). After that, a
    /// pending read older than `net_timeout` gets the timeout error, and is
    /// dropped, so a later result is ignored.
    ///
    /// `poll_edit_watches` (F41.14, T201) also runs unconditionally, right
    /// alongside `poll_transfer_check`: an edit watch's settled-save upload
    /// has nothing to do with panel navigation or any open dialog, so it
    /// must never wait for one to close.
    ///
    /// F51's own connect log (5.28 "Log events travel on their own
    /// channel") is drained first of all, and just as unconditionally as
    /// `poll_transfer_check`/`poll_edit_watches`: a log line changes no
    /// panel and opens nothing, so F23.9's "wait for the dialog" rule does
    /// not apply to it either.
    pub fn poll_net(&mut self, now: Instant) {
        self.drain_connect_log(now);
        self.poll_transfer_check(now);
        self.poll_edit_watches();

        if self.dialog.is_some() {
            return;
        }
        while self.dialog.is_none() {
            let Ok(result) = self.net_rx.try_recv() else {
                break;
            };
            self.results_applied += 1;
            // F51.5 (Q320): a result for an id `cancel_connect` already
            // cancelled is disposed of by its own rule, before today's
            // `mounts.add` even runs - it is always stale by now (its
            // `PendingNav` is already gone), so the `is_current` check
            // below would only ever drop it anyway, but a plain drop would
            // never apply the mount's own disposal rule at all.
            if self.cancelled_ids.remove(&result.id) {
                if let Some(mount) = result.mount {
                    self.dispose_cancelled_mount(mount);
                }
                continue;
            }
            // Captured before `result.mount` is moved into `mounts.add`
            // below (review fix-up, finding 1): whether *this* result's
            // `Open`/`Shares` actually connected, independently of whether
            // the request was one of those at all (`pending.kind`, matched
            // below). The two differ once a share connects but a later step
            // still fails (see the `connected` check further down).
            let connected = result.mount.is_some();
            if let Some(mount) = result.mount {
                self.mounts.add(mount);
            }
            let slot = net_slot(result.side);
            let is_current = self.net_pending[slot]
                .as_ref()
                .is_some_and(|pending| pending.id == result.id);
            if !is_current {
                continue;
            }
            let Some(pending) = self.net_pending[slot].take() else {
                continue;
            };
            match result.outcome {
                Ok((path, entries)) => {
                    // F23.5/F23.14/Q86: an `Open`/`Shares` that connected/
                    // listed with credentials keeps them for the rest of the
                    // session, for this server's other shares too.
                    if let Some(creds) = &pending.creds {
                        self.session_credentials
                            .insert(pending.kind.server().to_ascii_lowercase(), creds.clone());
                    }
                    match &pending.kind {
                        // F23.14 "poll_net": an empty share list is a dead
                        // end, shown as an Error dialog with the panel
                        // unchanged - never `apply_listing`.
                        PendingKind::Shares(server) if entries.is_empty() => {
                            self.show_error(no_shares_message(server));
                        }
                        PendingKind::Shares(_) => {
                            let panel = self.panel_mut(result.side);
                            panel.floor = Some(path.clone());
                            panel.archive = None;
                            panel.remote = None;
                            panel.remote_skipped = (0, SkipKind::None);
                            panel.apply_listing(path, entries, pending.landing);
                        }
                        PendingKind::List(_) | PendingKind::Open(_) => {
                            let floor = self.mounts.share_root_of(&path);
                            let panel = self.panel_mut(result.side);
                            panel.floor = floor;
                            panel.archive = None;
                            panel.remote = None;
                            panel.remote_skipped = (0, SkipKind::None);
                            panel.apply_listing(path, entries, pending.landing);
                            if let Some(name) = &pending.focus {
                                panel.focus_name(name);
                            }
                        }
                        // An `Archive`/`Unpack` pending's result always
                        // arrives on `archive_rx`, not here (see
                        // `apply_archive_result` below) - kept so this match
                        // stays exhaustive.
                        PendingKind::Archive(_) => unreachable!(
                            "an Archive pending's result arrives via archive_rx, not net_rx"
                        ),
                        PendingKind::Unpack { .. } => unreachable!(
                            "an Unpack pending's result arrives via archive_rx, not net_rx"
                        ),
                        // A `RemoteOpen`/`RemoteList`/`RemoteCheck` pending's
                        // result always arrives on `remote_rx`, not here
                        // (see `apply_remote_result` below) - kept so this
                        // match stays exhaustive.
                        PendingKind::RemoteOpen { .. }
                        | PendingKind::RemoteList(_)
                        | PendingKind::RemoteCheck { .. }
                        | PendingKind::RemoteMkdir { .. }
                        | PendingKind::RemoteDownload { .. } => unreachable!(
                            "a Remote* pending's result arrives via remote_rx, not net_rx"
                        ),
                    }
                }
                Err(failure) => {
                    if pending.silent() {
                        continue;
                    }
                    match &pending.kind {
                        PendingKind::List(share) => {
                            let message = folder_error_message(&failure, &pending.shown, share);
                            self.show_error(message);
                        }
                        // F23.5/Q86: a refusal on an `Open` prompts for
                        // credentials instead of the plain error, but only
                        // when the share itself never actually connected
                        // (`!connected`) - F23.5's dialog "is only for a
                        // share being opened"; once it *has* connected
                        // (`connected`, from `result.mount.is_some()` above),
                        // any further failure is a folder-level one inside
                        // an already-open share, and falls through to the
                        // ordinary F1.11/F12.8 error below, with no dialog.
                        // This guard is reachable now that
                        // `net::worker::run`'s `list()` runs a real OS read
                        // on Windows (T72): `classify_windows_error` can turn
                        // a folder-level error inside an already-open share
                        // (for example an ACL-denied subfolder) into
                        // `NetFailure::Net(NetError::AccessDenied(..))` too,
                        // and that case must *not* reopen the Credentials
                        // dialog - only an `Open`'s own connect failing does.
                        PendingKind::Open(unc) => {
                            // Q215's retry (T184, 5.20 "poll_net"): a share
                            // connect that *did* succeed, whose folder-level
                            // listing then failed with `NotFound`/`NotDir`,
                            // might really be an archive path reached through
                            // a share that was not open yet (e.g. `cd
                            // \\srv\share\pack.zip\docs`) - connect first,
                            // then retry as an archive path once connected,
                            // instead of showing the plain F23.8 error.
                            let retry = if connected
                                && matches!(&failure, NetFailure::NotFound | NetFailure::NotDir)
                            {
                                self.mounts
                                    .by_share(&unc.share)
                                    .map(|mount| mount.local_path(unc))
                                    .filter(|path| !archive_candidates(path).is_empty())
                            } else {
                                None
                            };
                            if let Some(path) = retry {
                                if let Err(message) =
                                    self.navigate(result.side, path, pending.landing)
                                {
                                    self.show_error(message);
                                }
                            } else if let (NetFailure::Net(NetError::AccessDenied(reason)), false) =
                                (&failure, connected)
                            {
                                let server_key = unc.share.server.to_ascii_lowercase();
                                let user = self
                                    .credentials_user_prefill(pending.creds.as_ref(), &server_key);
                                let error = credentials_retry_error(pending.creds.as_ref(), reason);
                                self.replace_dialog(Dialog::Credentials {
                                    side: result.side,
                                    target: UncTarget::Path(unc.clone()),
                                    user,
                                    password: String::new(),
                                    error,
                                });
                            } else {
                                let message =
                                    folder_error_message(&failure, &pending.shown, &unc.share);
                                self.show_error(message);
                            }
                        }
                        // F23.14 "poll_net": a share list has no partial
                        // success, so there is no `connected` check here -
                        // every `AccessDenied` reopens the Credentials
                        // dialog.
                        PendingKind::Shares(server) => {
                            let NetFailure::Net(err) = &failure else {
                                // A `Shares` job's `run` only ever produces
                                // `NetFailure::Net` (net/worker.rs) - kept
                                // exhaustive defensively, the same way
                                // `classify_read_error`'s own not-yet-
                                // reachable branches are.
                                self.show_error(share_list_error_message(
                                    &NetError::Other(String::new()),
                                    server,
                                ));
                                continue;
                            };
                            if let NetError::AccessDenied(reason) = err {
                                let server_key = server.to_ascii_lowercase();
                                let user = self
                                    .credentials_user_prefill(pending.creds.as_ref(), &server_key);
                                let error = credentials_retry_error(pending.creds.as_ref(), reason);
                                self.replace_dialog(Dialog::Credentials {
                                    side: result.side,
                                    target: UncTarget::Server(server.clone()),
                                    user,
                                    password: String::new(),
                                    error,
                                });
                            } else {
                                let message = share_list_error_message(err, server);
                                self.show_error(message);
                            }
                        }
                        // Same as the `Ok` match above: an `Archive`/
                        // `Unpack` pending's result never arrives here.
                        PendingKind::Archive(_) => unreachable!(
                            "an Archive pending's result arrives via archive_rx, not net_rx"
                        ),
                        PendingKind::Unpack { .. } => unreachable!(
                            "an Unpack pending's result arrives via archive_rx, not net_rx"
                        ),
                        PendingKind::RemoteOpen { .. }
                        | PendingKind::RemoteList(_)
                        | PendingKind::RemoteCheck { .. }
                        | PendingKind::RemoteMkdir { .. }
                        | PendingKind::RemoteDownload { .. } => unreachable!(
                            "a Remote* pending's result arrives via remote_rx, not net_rx"
                        ),
                    }
                }
            }
        }

        while self.dialog.is_none() {
            let Ok(result) = self.archive_rx.try_recv() else {
                break;
            };
            self.results_applied += 1;
            self.apply_archive_result(result);
        }

        while self.dialog.is_none() {
            let Ok(result) = self.remote_rx.try_recv() else {
                break;
            };
            self.results_applied += 1;
            self.apply_remote_result(result);
        }

        for side in [Side::Left, Side::Right] {
            let slot = net_slot(side);
            // F23.9's timeout never applies to an `Archive`/`Unpack` pending
            // (Q209): a large local 7z header, a 100,000-entry zip central
            // directory, or a huge member's own extraction can legitimately
            // take a while, and there is no server to time out against
            // anyway. `RemoteMkdir` and `RemoteDownload` are exempt too
            // (Q233, F41.12/F41.13): creating a folder, or downloading a
            // large file, has no fixed bound either.
            let expired = self.net_pending[slot].as_ref().is_some_and(|pending| {
                !matches!(
                    pending.kind,
                    PendingKind::Archive(_)
                        | PendingKind::Unpack { .. }
                        | PendingKind::RemoteMkdir { .. }
                        | PendingKind::RemoteDownload { .. }
                ) && now.saturating_duration_since(pending.started) >= self.net_timeout
            });
            if !expired {
                continue;
            }
            if let Some(pending) = self.net_pending[slot].take() {
                if !pending.silent() {
                    self.show_error(timeout_message(pending.kind.server()));
                }
            }
        }
    }

    /// Applies one `archive_rx` result (T184, 5.20 "poll_net"), under the
    /// same rules `poll_net`'s own `net_rx` draining already follows: a
    /// result whose id is not the panel's current pending one is dropped.
    /// - `Opened` with `Ok(entries)`: applied exactly as `navigate`'s own
    ///   synchronous "inside an open archive" step - `archive = Some(index)`,
    ///   `floor` from `mounts.share_root_of(&index.file)`.
    /// - `Opened` with `Err`: F12.8's texts, at the shown target (`pending.
    ///   shown`, not the archive file's own shown path - that is only ever
    ///   used for the status text).
    /// - `Plain`: applied exactly as an ordinary `NetJob::List` result is
    ///   applied today, including its own error texts, with `archive = None`.
    /// - `OpenFailed`: `Cannot open "<shown file>": <reason>` (F40.12).
    /// - `Unpacked` (T186, F40.8): `Ok(file)` goes on to `finish_unpack`;
    ///   `Err(e)` shows `Cannot open "<shown>": <e.reason()>`, where `shown`
    ///   is the member's own archive path (`PendingKind::Unpack`'s own
    ///   field), never the temporary file's.
    fn apply_archive_result(&mut self, result: ArchiveResult) {
        let slot = net_slot(result.side);
        let is_current = self.net_pending[slot]
            .as_ref()
            .is_some_and(|pending| pending.id == result.id);
        if !is_current {
            return;
        }
        let Some(pending) = self.net_pending[slot].take() else {
            return;
        };
        match result.outcome {
            ArchiveOutcome::Opened {
                index,
                inner,
                listing,
            } => match listing {
                Ok(entries) => {
                    let path = archive_path(&index.file, &inner);
                    let floor = self.mounts.share_root_of(&index.file);
                    let panel = self.panel_mut(result.side);
                    panel.floor = floor;
                    panel.archive = Some(index);
                    panel.remote = None;
                    panel.remote_skipped = (0, SkipKind::None);
                    panel.apply_listing(path, entries, pending.landing);
                }
                Err(InnerError::NotFound) => {
                    self.show_error(format!(
                        "The directory \"{}\" does not exist.",
                        pending.shown
                    ));
                }
                Err(InnerError::NotDir) => {
                    self.show_error(format!("\"{}\" is not a directory.", pending.shown));
                }
            },
            ArchiveOutcome::Plain(outcome) => match outcome {
                Ok((path, entries)) => {
                    let floor = self.mounts.share_root_of(&path);
                    let panel = self.panel_mut(result.side);
                    panel.floor = floor;
                    panel.archive = None;
                    panel.remote = None;
                    panel.remote_skipped = (0, SkipKind::None);
                    panel.apply_listing(path, entries, pending.landing);
                }
                Err(failure) => {
                    // The target may or may not actually be a network path,
                    // so `share_of` can fail here (unlike `List`'s own
                    // pending, which only ever exists for one that is) -
                    // harmless, since every `NetFailure` variant that needs a
                    // real `ShareName` can only come from a genuine
                    // share-level OS error code in the first place.
                    let PendingKind::Archive(target) = &pending.kind else {
                        unreachable!("apply_archive_result only ever handles an Archive pending")
                    };
                    let share = self.share_of(target).unwrap_or(ShareName {
                        server: String::new(),
                        share: String::new(),
                    });
                    let message = folder_error_message(&failure, &pending.shown, &share);
                    self.show_error(message);
                }
            },
            ArchiveOutcome::OpenFailed { file, error } => {
                let shown = self.display_path(&file);
                self.show_error(format!("Cannot open \"{shown}\": {}", error.reason()));
            }
            ArchiveOutcome::Unpacked(result) => {
                let PendingKind::Unpack { for_, shown } = pending.kind else {
                    unreachable!("apply_archive_result only ever handles an Unpack pending here")
                };
                match result {
                    Ok(file) => self.finish_unpack(for_, file, shown),
                    Err(error) => {
                        let shown_text = self.display_path(&shown);
                        self.show_error(format!(
                            "Cannot open \"{shown_text}\": {}",
                            error.reason()
                        ));
                    }
                }
            }
        }
    }

    /// F40.8's own success path (T186, 5.20 "Unpack"): what happens with the
    /// freshly extracted temporary `file` once an `Unpack` succeeds,
    /// depending on which of F3/Enter started it (`for_`). `shown` is the
    /// member's own display path inside the archive (Q178's title format).
    /// - `View`: the built-in viewer when the `Viewer` setting is empty
    ///   (`Viewer::open_shown`, keeping `shown` - not `file` - as the title's
    ///   path), otherwise F22's own launcher-request mechanism with `file`
    ///   and its own parent folder as `cwd` - exactly the path a real file's
    ///   F3 already takes with an external viewer set (`open_cursor_file`'s
    ///   own tail), just fed the temporary file's path instead of a real
    ///   one.
    /// - `Open`: F38's own `open_entered_file(file, <file's own folder>)`.
    fn finish_unpack(&mut self, for_: UnpackFor, file: PathBuf, shown: PathBuf) {
        let cwd = file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| file.clone());
        match for_ {
            UnpackFor::View => {
                let setting = self.settings.programs.viewer.clone();
                if launch::program_text(&setting).is_none() {
                    self.open_internal_viewer_shown(file, shown);
                } else {
                    let request = launch::file_request(&setting, &file, &cwd);
                    if let Err(message) = self.launcher.launch(&request) {
                        self.show_error(message);
                    }
                }
            }
            UnpackFor::Open => self.open_entered_file(file, cwd),
        }
    }

    /// `Dialog::Credentials`'s prefilled `User name:` field (5.9/5.11
    /// "Credentials"): the user name just tried, or this session's user for
    /// that server, or empty. `server_key` is already lowercased
    /// (`session_credentials`'s own key, F23.5/F23.10).
    fn credentials_user_prefill(&self, creds: Option<&Credentials>, server_key: &str) -> String {
        creds
            .map(|creds| creds.user.clone())
            .or_else(|| {
                self.session_credentials
                    .get(server_key)
                    .map(|creds| creds.user.clone())
            })
            .unwrap_or_default()
    }

    /// The time until the nearest pending read times out (F23.9), so `ui/mod.rs`
    /// can ask for a repaint then, without any input. `None` when nothing is
    /// pending, and also while a dialog is open (for `net_pending`'s own
    /// reads only): `poll_net` leaves every pending read there (including an
    /// already-expired one) alone until the dialog closes (F23.9), so
    /// forcing a repaint until then would only spin the UI thread in a busy
    /// redraw loop for no effect. The Transfer dialog's own background check
    /// (`transfer_check`, T200) is the one exception, folded in regardless
    /// of `self.dialog` - it keeps progressing, and can still time out,
    /// while that very dialog is open (`poll_transfer_check`'s own doc
    /// comment), so `ui/mod.rs` still needs a repaint scheduled for it.
    ///
    /// F51.10 (5.28 "Repaint"): also folds in, the same way, the moment
    /// each still-unshown Connecting view is due (`started +
    /// CONNECTING_VIEW_DELAY`) - only for a non-silent pending that has
    /// already earned a line (`!log.is_empty()`) but has not yet latched
    /// `view_shown`, so the view actually appears on schedule with no
    /// input event, instead of only on the next one that happens to come
    /// in. Unlike the timeout term just above, this one is *not* folded in
    /// while a dialog is open: `drain_connect_log` itself still runs first
    /// and unconditionally in `poll_net` even then, so `view_shown` can
    /// still latch under a dialog - but per 5.28's "Repaint" rule, a
    /// repaint is only ever requested for it "when no dialog is open", the
    /// same reasoning `pending_repaint` below already gets.
    pub fn net_repaint_after(&self, now: Instant) -> Option<Duration> {
        let check_repaint = self
            .transfer_check
            .as_ref()
            .map(|check| (check.pending.started + self.net_timeout).saturating_duration_since(now));
        if self.dialog.is_some() {
            return check_repaint;
        }
        let pending_repaint = self
            .net_pending
            .iter()
            .flatten()
            // Q209/Q233: an `Archive`/`Unpack`/`RemoteMkdir`/`RemoteDownload`
            // pending never times out, so none of them must force a repaint
            // scheduled against `net_timeout`.
            .filter(|pending| {
                !matches!(
                    pending.kind,
                    PendingKind::Archive(_)
                        | PendingKind::Unpack { .. }
                        | PendingKind::RemoteMkdir { .. }
                        | PendingKind::RemoteDownload { .. }
                )
            })
            .map(|pending| (pending.started + self.net_timeout).saturating_duration_since(now))
            .min();
        let connecting_repaint = self
            .net_pending
            .iter()
            .flatten()
            .filter(|pending| !pending.view_shown && !pending.silent() && !pending.log.is_empty())
            .map(|pending| (pending.started + CONNECTING_VIEW_DELAY).saturating_duration_since(now))
            .min();
        [check_repaint, pending_repaint, connecting_repaint]
            .into_iter()
            .flatten()
            .min()
    }

    /// F52.1/F52.6 (T280): applies the directory-size calculations that
    /// finished since the last frame, for both panels - called by
    /// `ui/mod.rs` every frame, unconditionally, the same "a background
    /// result has nothing to do with any open dialog" reasoning
    /// `drain_connect_log`/`poll_edit_watches` already follow in `poll_net`
    /// above (a size calculation is not folded into `poll_net` itself since
    /// it is not keyed by `net_pending`/`net_rx` at all, Q332).
    pub fn poll_dir_sizes(&mut self) {
        self.left.poll_dir_sizes();
        self.right.poll_dir_sizes();
    }

    /// Whether `ui/mod.rs` should keep requesting a repaint because some
    /// panel still has a directory-size calculation outstanding (F52.1/
    /// F52.5). Unlike `net_repaint_after`, a calculation has no fixed
    /// schedule to wait for (no timeout, no delay before it may finish), so
    /// this only reports whether to keep polling at all, every frame, until
    /// it next reports `false`.
    pub fn any_dir_size_calculating(&self) -> bool {
        self.left.is_calculating_dir_sizes() || self.right.is_calculating_dir_sizes()
    }

    /// The F23.3 status text of `side`'s pending read, or `None` when it has
    /// none (nothing pending, or a silent refresh).
    pub fn pending_status(&self, side: Side) -> Option<&str> {
        self.net_pending[net_slot(side)]
            .as_ref()
            .filter(|pending| !pending.silent())
            .map(|pending| pending.status.as_str())
    }

    /// F51.1 (Q315, Q316): `side`'s Connecting view, once `poll_net` has
    /// latched `view_shown` for its pending request - `None` while nothing
    /// is pending, for a silent request, or before `CONNECTING_VIEW_DELAY`
    /// has passed since a non-silent request got its first log line
    /// (`PendingNav::view_shown`/`log`). Read-only and takes no `now`
    /// (F51.10): the decision of *when* to show the view is `poll_net`'s
    /// alone, so every caller (`ui/panel_view.rs`, `AppState::dispatch`/
    /// `context_click`'s own guard, every test) sees the exact same answer
    /// between polls, however many times it asks.
    pub fn connecting_view(&self, side: Side) -> Option<ConnectingView<'_>> {
        let pending = self.net_pending[net_slot(side)].as_ref()?;
        if !pending.view_shown {
            return None;
        }
        Some(ConnectingView {
            title: &pending.status,
            lines: &pending.log,
        })
    }

    /// F51.4 (Q319): cancels `side`'s pending connect, returning whether
    /// there was one showing the view to cancel at all - a no-op (`false`)
    /// otherwise, exactly as F51.4 asks. Drops the `PendingNav` outright
    /// (never touching either panel: the listing underneath was never
    /// changed in the first place, Q315), which sets `connect_cancel`'s
    /// flag via `UnpackCancelGuard::drop` - the worker notices at its next
    /// check and the real connector's own `select!` wakes within about
    /// 50 ms (5.28) - and records the id in `cancelled_ids` so a late
    /// result is disposed of instead of silently ignored (F51.5). The UI
    /// thread never waits for any of that.
    pub fn cancel_connect(&mut self, side: Side) -> bool {
        if self.connecting_view(side).is_none() {
            return false;
        }
        let slot = net_slot(side);
        let Some(pending) = self.net_pending[slot].take() else {
            return false;
        };
        self.cancelled_ids.insert(pending.id);
        true
    }

    /// How many `net_rx`/`archive_rx`/`remote_rx`/`remote_check_rx`
    /// messages `poll_net`/`poll_transfer_check` have popped and applied in
    /// total so far (see `results_applied`'s own field doc comment) -
    /// test-only, for an integration test to wait on an unambiguous "a
    /// real background result just landed" signal, unlike the app's own
    /// repaint callback (which also fires per F51.3 connect-log line).
    pub fn results_applied(&self) -> u64 {
        self.results_applied
    }

    /// Whether a session for `server` is currently open (`Sessions::
    /// is_open`) - test-only, for an integration test to directly check
    /// F51.5's "never put into `Sessions`" rule for a late result after
    /// Cancel, the same way `results_applied` exists purely to give tests
    /// an unambiguous signal.
    pub fn session_is_open(&self, server: &ServerKey) -> bool {
        self.sessions.is_open(server)
    }

    /// F51.5's SMB disposal rule for a result whose id `poll_net`'s
    /// `net_rx` loop already found in `cancelled_ids`: `mount` is
    /// disconnected on a detached thread (`teardown::spawn_detached`, never
    /// joined - the UI thread never waits for it) when all three hold -
    /// the app made it (`owned`), no mount for that share is recorded yet
    /// (`self.mounts.by_share`), and *neither* panel has a pending
    /// `Open`/`List` on that same share (`pending_share`) - condition 3
    /// covers the cancelled side retrying the very same share just as much
    /// as the other panel already using it, since by the time this runs
    /// the cancelled pending itself is already gone from `net_pending`
    /// (`cancel_connect` took it before the result could ever be disposed
    /// of here), so any pending still found in either slot is necessarily a
    /// newer, still-live one. Otherwise the mount is recorded exactly as
    /// today (`self.mounts.add`), to be closed at exit like any other mount
    /// (F23.10) - Windows keys a share connection by its remote name, so
    /// tearing one down a panel might still be using would break it.
    fn dispose_cancelled_mount(&mut self, mount: Mount) {
        let pending_same_share = self
            .net_pending
            .iter()
            .flatten()
            .filter_map(|pending| pending_share(&pending.kind))
            .any(|share| *share == mount.share);
        let already_recorded = self.mounts.by_share(&mount.share).is_some();
        if mount.owned && !already_recorded && !pending_same_share {
            let backend = self.net_backend.clone();
            teardown::spawn_detached("commander-late-disconnect", move || {
                backend.disconnect(&mount);
            });
        } else {
            self.mounts.add(mount);
        }
    }

    /// A path as the user sees it (F23.6). See [`Mounts::display_path`].
    ///
    /// F40.6's trailing `\` at an open archive's own root needs no extra
    /// logic here: `archive_path` already bakes it into `panel.path`'s own
    /// text at the root, exactly the way a share root's trailing `\` is
    /// already baked into `Mount::local_root`/`UncPath::display()` rather
    /// than added by this method - `Mounts::display_path` is a pass-through
    /// of `path.display()` on Windows either way (`is_unc_path` is true for
    /// every mount's `local_root`), so whatever separator `path` itself ends
    /// with is exactly what is shown.
    pub fn display_path(&self, path: &Path) -> String {
        self.mounts.display_path(path)
    }

    /// F23.2: turns `side`'s path header into an editable field, pre-filled
    /// with that panel's display path (`display_path`, F23.6), and makes
    /// `side` the active panel - the same "a mouse action on a panel
    /// activates it" rule every other click on a panel already follows.
    /// Ignored while a dialog is open (`dialog.is_some()`): `ui/mod.rs`
    /// calls this from `PanelOutput::path_clicked`, and a dialog already
    /// blocks every other mouse/keyboard input the same way. Replaces
    /// whatever edit (if any) was already open for the other side.
    ///
    /// F23.2 also lists this click's own side effects, the same "opening
    /// something closes these other things first" shape `click_row`/
    /// `select_drive` (F8.11) already have: "Opening it closes an open quick
    /// search, the drive menu, the bookmark popup (F24.8), and ends a Shift
    /// sweep." F30.8 adds the history popup to that list.
    pub fn begin_path_edit(&mut self, side: Side) {
        if self.dialog.is_some() {
            return;
        }
        self.end_shift_sweep();
        self.search = None;
        self.drive_menu = None;
        self.bookmark_menu = None;
        self.history_menu = None;
        self.active = side;
        let text = self.display_path(&self.side_panel(side).path);
        self.path_edit = Some(PathEdit {
            side,
            text,
            focus_pending: true,
            enter_pending: false,
        });
    }

    /// F23.2: submits the open path edit (if any) exactly like `cd <text>`
    /// does - [`AppState::open_typed_path`] (5.9 "Typed paths"). Takes
    /// `path_edit` first, so the field closes either way: `Ok(())`
    /// (including an async share connect starting, F23.3, or empty text
    /// doing nothing at all, F23.2's "Empty text only closes it") is
    /// `open_typed_path`'s own success; `Err(message)` shows (or queues) the
    /// same F12.8/F23.8 `Error` dialog text a failed `cd` would.
    pub fn confirm_path_edit(&mut self) {
        let Some(edit) = self.path_edit.take() else {
            return;
        };
        if let Err(message) = self.open_typed_path(edit.side, &edit.text) {
            self.show_error(message);
        }
    }

    /// F23.2: closes the open path edit (if any) with no navigation - Esc,
    /// Tab (before it dispatches `SwitchPanel`), and the generic "the field
    /// lost focus" rule (5.9 "Path field": a click elsewhere, or a dialog
    /// opening) all call this.
    pub fn cancel_path_edit(&mut self) {
        self.path_edit = None;
    }

    /// F23.10/F41.16: closes every share and remote session the app itself
    /// opened, best effort, when the app is about to exit. `ui/mod.rs` calls
    /// this on the frame `exit_approved` becomes `true`, before it sends
    /// `ViewportCommand::Close` (5.9 "Exit", 5.21 "Exit").
    ///
    /// The result channel is drained first (any mount a background read just
    /// finished is recorded, so an owned mount is never forgotten even if its
    /// result landed after the close was already approved), then every
    /// pending request is dropped and `session_credentials` is cleared
    /// (F23.5/Q87: nothing survives past the session). `edit_watches` is
    /// dropped next (F41.14/T201: each `EditWatch`'s own `Drop` stops its
    /// thread), and `remote_credentials` is cleared the same way
    /// `session_credentials` just was (F41.5/F41.16).
    ///
    /// `take_owned` removes the SMB mounts the app made (Q87: a mount that
    /// already existed before the app started is left alone) and
    /// `sessions.close_all()` takes every open remote session; a single
    /// helper thread calls `net_backend.disconnect` on each mount and then
    /// `close` on each session in turn, then signals a channel. This method
    /// waits for that with `recv_timeout(budget)` and returns either way, so
    /// a `disconnect`/`close` stuck in the OS cannot delay the close past
    /// `budget` - a connection a still-blocked worker thread is itself in the
    /// middle of opening cannot be closed by the app at all (Q87). Finally,
    /// `remote_connector.shutdown` runs with whatever is left of `budget`
    /// after that wait (never more than `budget` in total), closing whatever
    /// process-wide resource the real connector owns (Q219's
    /// `tokio::runtime::Runtime`) - called unconditionally, even when there
    /// was nothing to close, so the runtime is never left running past exit.
    pub fn disconnect_all(&mut self, budget: Duration) {
        while let Ok(result) = self.net_rx.try_recv() {
            if let Some(mount) = result.mount {
                self.mounts.add(mount);
            }
        }
        self.net_pending = [None, None];
        self.session_credentials.clear();
        self.edit_watches.clear();
        self.remote_credentials.clear();
        // F51.5/5.28: "`cancelled_ids` only grows by explicit Cancels...
        // `disconnect_all` clears it" - the app is exiting, so there is no
        // later result left to still dispose of.
        self.cancelled_ids.clear();

        let owned = self.mounts.take_owned();
        let sessions = self.sessions.close_all();
        let start = Instant::now();
        if !owned.is_empty() || !sessions.is_empty() {
            let backend = self.net_backend.clone();
            let (tx, rx) = mpsc::channel::<()>();
            std::thread::spawn(move || {
                for mount in &owned {
                    backend.disconnect(mount);
                }
                for fs in &sessions {
                    fs.close();
                }
                // A send error only means the caller stopped waiting already.
                let _ = tx.send(());
            });
            let _ = rx.recv_timeout(budget);
        }
        self.remote_connector
            .shutdown(budget.saturating_sub(start.elapsed()));
    }

    /// F18.5: re-probes the drive list into `self.drives` via `list_drives_fn`
    /// (default `crate::fs::list_drives`, the same probe the F1.15 combo box
    /// already runs lazily), used by buttons mode (F18.2). Callers:
    /// `ui/mod.rs` at the points F18.5 lists (startup/mode-switch and
    /// window-focus-regained, DESIGN.md 5.4 "Drive list"); `select_drive`
    /// above whenever a drive navigation fails, so a removed drive's button
    /// disappears by the next frame instead of staying clickable and failing
    /// again; and `open_drive_menu` (F20.2), which re-reads the list each time
    /// the drive menu opens.
    pub fn refresh_drives(&mut self) {
        self.drives = (self.list_drives_fn)();
    }

    /// Opens a typed path in `side`'s panel: `run_command_line`'s `cd`
    /// argument (F12.5-F12.8), per 5.9 "Typed paths" (F23.1, F23.2). F23.2's
    /// editable path header is a separate task's caller
    /// (`confirm_path_edit`); this method is the shared logic either one
    /// would call.
    ///
    /// Trims `text` and removes one pair of surrounding quotes first, only
    /// to check whether that leaves anything at all: empty text does
    /// nothing and returns `Ok(())` (F23.2's "Empty text only closes the
    /// field" - `run_command_line`'s own `CommandLine::Cd(None)`/`Empty`
    /// cases already short-circuit before ever reaching here, so this only
    /// matters for a text that is *itself* blank, e.g. `cd ""`). The
    /// original, still-quoted `text` is what actually gets resolved below -
    /// `net::looks_like_unc`/`net::parse_unc`/`cmdline::resolve_cd_target`
    /// each remove their own one pair of quotes, so passing them the
    /// already-stripped text would remove a second pair on top of that.
    ///
    /// - a UNC path for a share (`net::looks_like_unc`/`net::parse_unc_target`,
    ///   F23.1) goes to the private [`AppState::open_unc`];
    /// - a UNC path for a bare server (F23.14's "Opening") starts listing its
    ///   shares via [`AppState::start_share_list`], with this session's
    ///   credentials for that server if there are any, landing
    ///   `Focus(<share>)` when `side`'s panel is currently inside a share of
    ///   that same server, `Top` otherwise;
    /// - inside a share list (`share_list_server`), text with no drive prefix
    ///   (F23.14 "Working in the share list") is resolved relative to the
    ///   server (`net::join_server`) and handed back to this same method, now
    ///   as UNC text - `None` (nothing left after folding `.`/`..`) does
    ///   nothing;
    /// - otherwise the text is resolved like `cd`'s argument
    ///   (`cmdline::resolve_cd_target`). When `side`'s panel has a `floor`
    ///   (F23.4, i.e. it is inside a share) and `text` is relative
    ///   (`cmdline::is_relative_cd_arg`), a result that lands outside `floor`
    ///   is clamped back to it - needed for the test seam's (and a later
    ///   macOS/Linux pass's, Q81) mount-folder shares, whose `floor` is an
    ///   ordinary local folder with no special anchor of its own, so `cd ..`/
    ///   etc. could otherwise walk out of the share into the real local
    ///   filesystem above it (a real Windows UNC mount's own path already
    ///   stops `resolve_cd_target`'s anchor there on its own, so this is a
    ///   no-op for it);
    /// - a network result (`mounts.is_network`) that is already mounted
    ///   (`mounts.containing`) navigates there directly - the worker does the
    ///   existence/directory checks, with the F23.8 texts; one with no mount
    ///   of our own yet connects first, with no credentials, via
    ///   [`AppState::start_open`] (F23.3), rather than handing `navigate`
    ///   something unmounted;
    /// - a local result is checked to exist and be a directory first
    ///   (F12.8), then navigated to - `navigate`'s own error for a directory
    ///   that exists but can't be read is the F1.11 text (F12.8's third
    ///   case).
    ///
    /// The last two bullets are actually [`AppState::open_path_with_landing`]'s
    /// own routing (shared with [`AppState::find_go_to`], F50.16, T256) -
    /// this method just computes `target` and `landing` and hands them
    /// to it.
    ///
    /// `Ok(())` (including an async start) is F12.7's success: the caller
    /// (`run_command_line`) clears the field and ends the shift sweep/an
    /// open search. `Err(message)` is the F12.8/F23.8 text for an `Error`
    /// dialog; the panel itself never changes.
    pub fn open_typed_path(&mut self, side: Side, text: &str) -> Result<(), String> {
        // `trimmed` (one pair of quotes removed) is only for the emptiness
        // check, `is_relative_cd_arg`'s classification and the share-list
        // relative-text step below, each of which needs exactly that
        // once-stripped text (their own doc comments). The original,
        // unstripped `text` goes to `looks_like_unc`/`parse_unc_target`/
        // `resolve_cd_target` below: each of those already removes one pair
        // of quotes itself, so handing them `trimmed` here would strip a
        // second pair on top of that (review fix-up, finding 3).
        let trimmed = cmdline::strip_surrounding_quotes(text.trim());
        if trimmed.is_empty() {
            return Ok(());
        }

        // F41.1 (5.21 "open_typed_path" step 0): a URL always routes here
        // first, before the existing UNC check below - `looks_like_url`
        // recognises `sftp://`/`scp://`/`ftps://`/`ftp://`, which an F23
        // UNC path (`\\server\share`) never starts with, so this can never
        // shadow F23's own routing.
        if looks_like_url(text) {
            let url = parse_url(text)?;
            self.open_url(side, url);
            return Ok(());
        }

        let current = self.side_panel(side).path.clone();

        if looks_like_unc(text) {
            return match parse_unc_target(text)? {
                UncTarget::Path(unc) => self.open_unc(side, unc),
                UncTarget::Server(server) => {
                    self.open_server(side, server);
                    Ok(())
                }
            };
        }

        // F41.7/Q232 (5.21 "open_typed_path" step 0b): while `side`'s panel
        // is remote and the text is not drive-letter text (a URL and a UNC
        // path are already excluded above), it resolves against that
        // panel's own remote folder, never reaching `cmdline::
        // resolve_cd_target` below, which only understands a real Windows
        // path - `current` above is only ever this panel's display text
        // while it is remote, and must never reach that function either
        // (5.21 "Order of checks").
        if let Some(loc) = self.side_panel(side).remote.clone() {
            if drive_letter(Path::new(trimmed)).is_none() {
                return match resolve_typed(&loc.path, trimmed) {
                    Typed::Path(path) => {
                        // MINOR m2 (code review round 1): F41.7's "`cd ..`
                        // at `/` does nothing" - a *relative* text (not
                        // starting with `/`, the only way `resolve_typed`
                        // ever folds `..` against `current` rather than
                        // reading it as absolute) that resolves to the
                        // folder already shown is a no-op, exactly like a
                        // local `[..]`/Backspace at a drive root (F1.3) -
                        // never starting a `Reading ...` request for it.
                        let relative = !trimmed.replace('\\', "/").starts_with('/');
                        if relative && path == loc.path {
                            return Ok(());
                        }
                        let landing = remote_cd_landing(&loc.path, &path);
                        self.navigate_remote(side, loc.server, path, landing);
                        Ok(())
                    }
                    Typed::Home(rest) => {
                        // F41.16 (MAJOR M2, code review round 1): reconnects
                        // "using the session credentials without asking"
                        // when the session has been lost, exactly as
                        // `navigate_remote`/`refresh_side` already do -
                        // never with nothing, which would wrongly re-prompt
                        // even though the right credentials are already
                        // remembered.
                        let auth = self.remote_auth_for(&loc.server);
                        self.start_remote_open(side, loc.server, UrlPath::HomeRelative(rest), auth);
                        Ok(())
                    }
                };
            }
        }

        if let Some(server) = self.share_list_server(side) {
            if drive_letter(Path::new(trimmed)).is_none() {
                return match join_server(&server, trimmed) {
                    Some(joined) => self.open_typed_path(side, &joined),
                    None => Ok(()),
                };
            }
        }

        let mut target = cmdline::resolve_cd_target(&current, text)?;
        if let Some(floor) = self.side_panel(side).floor.clone() {
            if cmdline::is_relative_cd_arg(trimmed) && !target.starts_with(&floor) {
                target = floor;
            }
        }

        // The rest of the routing (archive/UNC/local) is shared with
        // `AppState::find_go_to` (F50.16, T256) via `open_path_with_landing`
        // below - this call site's own `landing` (`cd_landing`) is the only
        // thing that was ever specific to a typed path, so this keeps every
        // existing `open_typed_path` test's behaviour unchanged.
        let landing = cd_landing(&current, &target);
        self.open_path_with_landing(side, &target, landing)
    }

    /// The path field's routing (F23.1-F23.3, F40.2) for a *resolved, real*
    /// path, with a caller-chosen `landing` rather than whatever
    /// [`AppState::open_typed_path`] itself always computes (`cd_landing`):
    ///
    /// - an archive (`archive_target`/`archive_candidates`) -> `navigate`;
    /// - a UNC path under an open mount -> `navigate` (T184, 5.20
    ///   "open_typed_path"/"Order of checks": the archive check always comes
    ///   first, since a path inside an archive, or one that merely names an
    ///   archive component not yet located, can be "network" too);
    /// - a UNC path with no mount -> connects first, with no credentials
    ///   (F23.3/F50.16's "connects as F23.3 does, with no credentials
    ///   first"), via [`AppState::start_open`], rather than handing
    ///   `navigate` something unmounted;
    /// - otherwise a local path, checked to exist and be a directory first
    ///   (F12.8's texts) before `navigate`.
    ///
    /// This is `open_typed_path`'s own tail, pulled out so [`AppState::
    /// find_go_to`] (F50.16) can land on a result's name (`Landing::Focus`)
    /// instead of whatever `open_typed_path` itself always uses -
    /// `open_typed_path` calls this with its own `cd_landing`, so its
    /// behaviour (and its own tests) are unchanged. Never parses URLs,
    /// server-only UNC text or relative text: `open_typed_path` has already
    /// dealt with those above this call, and F50's own results never
    /// produce them (`FoundItem::folder` is always a real, resolved path).
    pub fn open_path_with_landing(
        &mut self,
        side: Side,
        path: &Path,
        landing: Landing,
    ) -> Result<(), String> {
        let target = path.to_path_buf();

        if self.archive_target(&target).is_some() || !archive_candidates(&target).is_empty() {
            return self.navigate(side, target, landing);
        }

        if self.mounts.is_network(&target) {
            if self.mounts.containing(&target).is_some() {
                return self.navigate(side, target, landing);
            }
            // A genuine UNC path with no mount of our own yet - `is_network`
            // is `true` for any UNC-shaped path on Windows regardless
            // (`Mounts::is_network`), so this is reached only when
            // `containing` just above found none.
            let unc = parse_unc(&target.to_string_lossy())?;
            self.start_open(side, unc, None, landing);
            return Ok(());
        }

        let metadata = std::fs::metadata(&target).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("The directory \"{}\" does not exist.", target.display())
            } else {
                format!("Cannot open \"{}\": {e}", target.display())
            }
        })?;
        if !metadata.is_dir() {
            return Err(format!("\"{}\" is not a directory.", target.display()));
        }

        self.navigate(side, target, landing)
    }

    /// The UNC-path branch of [`AppState::open_typed_path`] (F23.1-F23.5):
    /// a share that is already open (`mounts.by_share`) navigates straight
    /// there via [`AppState::navigate`], landing on the folder just left
    /// ([`cd_landing`]) or row 0; a share that is not open yet starts a
    /// background `Open` job via [`AppState::start_open`] (F23.3), reusing
    /// this session's credentials for that server if there are any
    /// (`session_credentials`, F23.5/F23.10), and `None` otherwise - a fresh
    /// connect always lands on row 0 (its `current` and its eventual folder
    /// are never in the same tree, so [`cd_landing`] would pick `Top`
    /// anyway). `enter_row` (T81) also calls this, for a share picked from a
    /// share list.
    fn open_unc(&mut self, side: Side, unc: UncPath) -> Result<(), String> {
        let current = self.side_panel(side).path.clone();
        if let Some(mount) = self.mounts.by_share(&unc.share) {
            let target = mount.local_path(&unc);
            let landing = cd_landing(&current, &target);
            return self.navigate(side, target, landing);
        }
        let creds = self
            .session_credentials
            .get(&unc.share.server.to_ascii_lowercase())
            .cloned();
        self.start_open(side, unc, creds, Landing::Top);
        Ok(())
    }

    /// F23.14 "Opening" for a server name that is already parsed:
    /// `open_typed_path`'s `UncTarget::Server` branch, and `GoUp`/Ctrl+PageUp
    /// at a share root (F23.15, T94, via `share_root_server`). The landing
    /// is `share_list_landing(<side's panel path>, &server)`: `Focus(<share>)`
    /// when the panel is leaving a share of this same server, `Top`
    /// otherwise. The credentials are this session's for the server, if any.
    fn open_server(&mut self, side: Side, server: String) {
        let current = self.side_panel(side).path.clone();
        let landing = self.share_list_landing(&current, &server);
        let creds = self
            .session_credentials
            .get(&server.to_ascii_lowercase())
            .cloned();
        self.start_share_list(side, server, creds, landing);
    }

    /// `side`'s panel shows a share list (F23.14) exactly when
    /// `net::server_of_path` names its path *and* it is at its own `floor`
    /// (5.11 "Share-list panels") - both conditions are required, so no
    /// local path, which has no `floor`, can count.
    fn share_list_server(&self, side: Side) -> Option<String> {
        let panel = self.side_panel(side);
        let server = server_of_path(&panel.path)?;
        if panel.floor.as_deref() == Some(panel.path.as_path()) {
            Some(server)
        } else {
            None
        }
    }

    /// F23.15 (T94): the server of the share whose root `side`'s panel
    /// shows, for `GoUp`/Ctrl+PageUp at a share root. `Some` only when the
    /// panel is exactly at its `floor` (a share root, like `plan_up`'s own
    /// check), it is not a share list (`share_list_server` is `None` - a
    /// share list's own root must not trigger this), and `share_of` resolves
    /// the path to a share (`None` in every other case: a share list, a
    /// folder inside a share that is not its root, a local drive root, or
    /// anywhere else).
    fn share_root_server(&self, side: Side) -> Option<String> {
        let panel = self.side_panel(side);
        if panel.floor.as_deref() != Some(panel.path.as_path()) {
            return None;
        }
        if self.share_list_server(side).is_some() {
            return None;
        }
        self.share_of(&panel.path).ok().map(|share| share.server)
    }

    /// F23.14 "Opening"'s landing rule for `start_share_list`: `Focus(<share>)`
    /// when `current` is inside an open share (`mounts.is_network`) of
    /// `server` (compared ignoring ASCII case), `Top` otherwise.
    fn share_list_landing(&self, current: &Path, server: &str) -> Landing {
        if self.mounts.is_network(current) {
            if let Ok(share) = self.share_of(current) {
                if share.server.eq_ignore_ascii_case(server) {
                    return Landing::Focus(share.share);
                }
            }
        }
        Landing::Top
    }

    /// Runs the text currently in `command_line` (F12.4-F12.8), the same
    /// kind of direct navigation entry point `select_drive` above already
    /// is: parses it via `cmdline::parse`, and resolves a `cd` argument via
    /// [`AppState::open_typed_path`] (5.9 "Typed paths"), which handles both
    /// local and network (F23) targets and does all the checking. Called by
    /// `ui/mod.rs::handle_keyboard`'s Enter case while the command line has
    /// focus (5.4 "Keyboard (F10-F12)" step 3); giving the field's focus back
    /// to the panels afterwards is that caller's job, done unconditionally on
    /// Enter regardless of what this method did.
    ///
    /// `side` is the panel the command runs against - `self.active_panel()`
    /// until T149 (F12, UX review Finding 48), now a parameter instead: an
    /// immediate (non-deferred) Enter still passes `self.active`, unchanged,
    /// but a *deferred* one (`AppState::command_line_pending_enter`) must run
    /// against the side that was active when the Enter was deferred, not
    /// whatever `self.active` has become one or more frames later (e.g. from
    /// a same-batch mouse click on the other panel, which isn't one of the
    /// `input.events` T123/T148's own same-batch event-dropping can catch) -
    /// see that field's own doc comment.
    ///
    /// - empty/whitespace-only text (`CommandLine::Empty`) does nothing at
    ///   all, not even clearing the field (F12.4's "Enter on an empty or
    ///   whitespace-only field ... does nothing else");
    /// - bare `cd` (`CommandLine::Cd(None)`) clears the field and does
    ///   nothing else (F12.5's "`cd` alone: does nothing, and the field is
    ///   cleared" - deliberately different from the `Empty` case above);
    /// - any other text (`CommandLine::Run`) is started in a new terminal
    ///   window in `side`'s folder, or the Windows folder when that panel
    ///   shows a share list (F21.2-F21.4, F23.14, through `AppState::
    ///   launcher`). Success clears the field and ends a Shift sweep and an
    ///   open search, as F12.7 does for `cd` (F21.5). A launcher error opens
    ///   an `Error` dialog and keeps the text (F21.6);
    /// - `CommandLine::Cd(Some(arg))` goes to `open_typed_path`: `Ok(())`
    ///   (including an async start for a network target, F23.3/F23.9) clears
    ///   the field and ends the sweep/an open search (F12.7); `Err(message)`
    ///   opens an `Error` dialog and leaves the field's text in place
    ///   (F12.5, F12.8).
    ///
    /// Ignored (like `select_drive`) while a dialog is open - never actually
    /// reachable through the keyboard, since the command line can't have
    /// focus then (F12.10), but kept as a defensive guard for direct callers
    /// (tests) the same way `select_drive` guards itself.
    pub fn run_command_line(&mut self, side: Side) {
        if self.dialog.is_some() {
            return;
        }

        // F30.8: a direct caller could run this while the popup is open.
        self.history_menu = None;

        // F30.1/F30.2: every submitted, non-empty-after-trim text is
        // recorded before the command is handled - this covers `cd` and
        // terminal commands alike, and successes and failures alike, since
        // the handling below hasn't run yet. `record` itself ignores an
        // empty or whitespace-only field. F41.17: the stored text is
        // `redact_urls`'s own two-tier redaction, never the raw typed
        // text - the command itself is still parsed from `self.command_line`
        // below, so a typed password is still used, just never recorded.
        if self
            .settings
            .command_history
            .record(&redact_urls(&self.command_line))
        {
            self.save_history();
        }

        let arg = match cmdline::parse(&self.command_line) {
            CommandLine::Empty => return,
            CommandLine::Cd(None) => {
                self.command_line.clear();
                return;
            }
            CommandLine::Cd(Some(arg)) => arg,
            CommandLine::Run(command) => {
                // F21.2-F21.6: the command runs in a new terminal window in
                // `side`'s folder, or the Windows folder when that panel
                // shows a share list (`\\srv` is not a real folder, F23.14,
                // T81). Only a successful start clears the field, as F12.7
                // does for `cd` (F21.5).
                let cwd = match self.share_list_server(side) {
                    Some(_) => windows_folder(),
                    // F41.15/T202: a remote panel's `path` is a display-only
                    // URL (`loc.shown()`), never a real folder - the command
                    // runs in the Windows folder instead, like a share list
                    // above (5.21 "Other commands (F41.15)").
                    None if self.panel(side).remote.is_some() => windows_folder(),
                    // F40.10 (T184): inside an archive, the command runs in
                    // the real folder that holds the archive, not inside the
                    // (virtual) archive path itself.
                    None => match &self.panel(side).archive {
                        Some(ix) => ix
                            .file
                            .parent()
                            .map(Path::to_path_buf)
                            .unwrap_or_else(|| ix.file.clone()),
                        None => self.panel(side).path.clone(),
                    },
                };
                let request = launch::terminal_request(
                    &self.settings.programs,
                    &command,
                    &cwd,
                    &launch::comspec(),
                );
                match self.launcher.launch(&request) {
                    Ok(()) => {
                        self.end_shift_sweep();
                        self.search = None; // F8.11
                        self.command_line.clear();
                    }
                    Err(message) => self.show_error(message),
                }
                return;
            }
        };

        // F23.1-F23.3, F12.5-F12.8: `open_typed_path` resolves `arg` (local or
        // network, UNC or not) and does all the checking; `Ok(())` (whether
        // it navigated synchronously or just started a background read)
        // clears the field and ends the sweep/search exactly as a successful
        // `cd` always has (F12.7).
        match self.open_typed_path(side, &arg) {
            Ok(()) => {
                self.end_shift_sweep();
                self.search = None; // F8.11
                self.command_line.clear();
            }
            Err(message) => self.show_error(message),
        }
    }

    /// 4th T109 fix round (F32): the one place `self.dialog` is ever
    /// assigned a *new* `Some(..)` value, whether that overwrites `None`
    /// (a fresh open) or an already-open, *different* dialog (a same-frame
    /// swap, e.g. `on_close_requested`'s own "drop whatever dialog is open,
    /// show `ConfirmExit` instead", F17.8). Clearing `pending_dialog_enter`
    /// and setting the field are therefore one unconditional step, not two
    /// separate statements repeated at every call site, so a future dialog-
    /// opening path that goes through here can never reintroduce the
    /// stale-deferred-Enter half of the bug class a swap creates (see
    /// `pending_dialog_enter`'s own doc comment for why that half matters).
    ///
    /// This only closes half of that bug class. The stale `dialogs::
    /// DialogButtons` entry `ctx.data` holds for `dialogs::main_dialog_
    /// scope()` is the other half: `dialogs::focused_button` must never
    /// answer with it once the dialog it was registered for has been
    /// replaced, but discarding it needs `egui::Context`, which `AppState`
    /// does not have access to. `ui/mod.rs::frame`'s own `discard_stale_
    /// dialog_buttons_on_swap` does that half instead, immediately after
    /// the one call that can reach this function from *outside* `handle_
    /// keyboard` within the same frame (`on_close_requested`, today); see
    /// its own doc comment. A swap made from *inside* `handle_keyboard`
    /// (`confirm_dialog`'s/`cancel_dialog`'s own internal ones, both below)
    /// needs no such clearing: the newly swapped-in dialog's own buttons
    /// are registered when it draws, later in the very same frame, before
    /// `focused_button` is read again (on the next frame, by which time
    /// they are already correct).
    fn replace_dialog(&mut self, dialog: Dialog) {
        self.pending_dialog_enter = false;
        self.dialog_enter_focus_grace_used = false;
        self.deferred_dialog_focus_move_events.clear();
        self.dialog_focus_move_split_pre_focus = None;
        self.dialog_focus_move_split_grace_used = false;
        // T168 fix round 2 (code review MINOR, Finding 56 follow-up):
        // cleared here too, defensively, mirroring `deferred_dialog_focus_
        // move_events` just above - by construction this is already empty
        // whenever this runs (`ui/mod.rs::apply_deferred_post_enter_replay`
        // one-shot-drains it at this very frame's own hook, before
        // `handle_keyboard`/this function ever runs), but kept as the same
        // documented, locally-obvious guarantee this file gives every other
        // dialog-swap field here, rather than relying on a reader tracing
        // that drain to confirm it.
        self.deferred_post_enter_events.clear();
        // Review BLOCKER B3: whatever dialog is being replaced can never
        // be finished by a check that outlives it - a check only ever
        // belongs to the one `Dialog::Transfer` that started it, and this
        // is the one place that dialog (if any) is ever swapped out for a
        // new `Some(..)` value (this function's own doc comment above).
        // `AppState::apply_transfer_check`/`poll_transfer_check`'s timeout
        // branch also check the id directly, as a second, independent
        // guard against the same class of bug.
        self.transfer_check = None;
        self.dialog = Some(dialog);
    }

    /// `AppState::confirm_dialog`'s `Dialog::Transfer` step 1 (F41.9's
    /// "Target text resolution"), run *before* `map_transfer_target` (5.9
    /// "Display") ever sees the text:
    /// 1. URL text: its server must have an open session (F41.16), else
    ///    [`not_open_message`]/[`AppState::missing_session_message`] with
    ///    the dialog kept open (the F23.6 pattern).
    /// 2. While `active_remote` is `Some` (the active panel is remote), text
    ///    that is not absolute locally (no drive letter, not UNC - a URL is
    ///    already excluded by step 1) resolves against that panel's own
    ///    remote folder ([`resolve_typed`], F41.7).
    /// 3. Everything else - including drive-letter/UNC text typed from a
    ///    remote panel - is [`TransferMapped::Local`], unchanged, for
    ///    `map_transfer_target`/`resolve_destination` to handle exactly as
    ///    they do today.
    ///
    /// Review MAJOR M1: unlike an earlier version of this function, a
    /// `Home`/`HomeRelative` URL or `~`-text (steps 1/2) is *never* resolved
    /// here - [`TransferMapped::Remote`] carries the still-unresolved
    /// [`UrlPath`] onward, and `AppState::begin_transfer_check`'s own
    /// `RemoteJob::CheckTarget` resolves it against the session on the
    /// worker thread, exactly like `List`/`Open` already do
    /// (`remote/worker.rs::resolve_url_path`) - a `RemoteFs::home()` call is
    /// a real network round trip (SFTP `realpath`, or an SCP `pwd` exec
    /// channel) that trait's own doc comment says must never run on the UI
    /// thread, and `Sessions::is_open` only means an `Arc` is in the map, not
    /// that the connection is actually still alive.
    fn map_transfer_target_remote_aware(
        &self,
        active_remote: Option<&RemoteLoc>,
        text: &str,
    ) -> Result<TransferMapped, String> {
        let trimmed = text.trim();
        if looks_like_url(text) {
            let url = parse_url(text)?;
            let server = self.server_key_for_url(&url);
            if !self.sessions.is_open(&server) {
                return Err(self.missing_session_message(&server));
            }
            let ends_with_sep = crate::net::ends_with_separator(text);
            return Ok(TransferMapped::Remote {
                server,
                url_path: url.path,
                ends_with_sep,
            });
        }
        if let Some(loc) = active_remote {
            if drive_letter(Path::new(trimmed)).is_none() && !looks_like_unc(text) {
                let ends_with_sep = crate::net::ends_with_separator(text);
                let url_path = match resolve_typed(&loc.path, text) {
                    Typed::Path(path) => UrlPath::Absolute(path),
                    Typed::Home(rest) => UrlPath::HomeRelative(rest),
                };
                return Ok(TransferMapped::Remote {
                    server: loc.server.clone(),
                    url_path,
                    ends_with_sep,
                });
            }
        }
        Ok(TransferMapped::Local(text.to_string()))
    }

    /// F41.9's "run the existing local checks for a local one" case: a
    /// remote panel's own sources (`loc`), with a target that mapped to a
    /// local or share path (`mapped_text`) - drive-letter/UNC text typed
    /// from a remote panel, since `map_transfer_target_remote_aware`'s step
    /// 2 already claims every other kind of text. Needs no background check
    /// at all (only a *remote* target ever does, F41.9) -
    /// `resolve_destination_with` runs synchronously against the real local
    /// filesystem, exactly as it would for a local-to-local transfer.
    /// `single_source_is_dir` comes from the panel's own listing
    /// ([`single_name_is_dir`], review BLOCKER B4 - never a filesystem
    /// query, and never re-derived from `sources`' own display `PathBuf`s),
    /// since `sources` here are display text, not real local paths. F3.4's
    /// onto/into-itself check never applies (F41.9: "for the same server
    /// and the same path" - impossible once the two sides are different
    /// domains), so it is skipped entirely, unlike the synchronous
    /// local-to-local branch.
    fn confirm_remote_source_local_target(
        &mut self,
        kind: OpKind,
        sources: Vec<PathBuf>,
        loc: RemoteLoc,
        mapped_text: String,
    ) {
        let session_message = self.missing_session_message(&loc.server);
        let Some(fs) = self.sessions.get(&loc.server) else {
            if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                *error = Some(session_message);
            }
            return;
        };

        // Review MINOR 1: the same UNC mapping (5.9 "Display") the local
        // branch gets via `map_transfer_target`, before
        // `resolve_destination_with` ever sees the text - so an unopened
        // share gets F23.6's own "is not open" message instead of a
        // confusing filesystem error against a path that was never real.
        let mapped_text = match map_transfer_target(&self.mounts, &mapped_text) {
            Ok(t) => t,
            Err(e) => {
                if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                    *error = Some(e);
                }
                return;
            }
        };

        let names = self.active_panel().target_names();
        let single_source_is_dir = single_name_is_dir(self.active_panel(), &names);
        let dest = match resolve_destination_with(
            &PathBuf::new(),
            &mapped_text,
            sources.len(),
            single_source_is_dir,
        ) {
            Ok(d) => d,
            Err(e) => {
                if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                    *error = Some(e.to_string());
                }
                return;
            }
        };

        // Review MINOR 3: `JobMeta.sources` always shows the shown path
        // (`RemoteLoc::shown`), never a display `PathBuf`'s own
        // backslashes, for a remote source.
        let (endpoint_sources, meta_sources): (Vec<EndpointRef>, Vec<PathBuf>) = names
            .iter()
            .map(|name| {
                let path = loc.path.child(name);
                let shown = RemoteLoc {
                    server: loc.server.clone(),
                    path: path.clone(),
                }
                .shown();
                (
                    EndpointRef::Remote {
                        fs: fs.clone(),
                        shown: shown.clone(),
                        path,
                    },
                    PathBuf::from(shown),
                )
            })
            .unzip();
        let (transfer_dest, dest_shown) = match dest {
            Destination::IntoDir(p) => (TransferDest::IntoDir(EndpointRef::Local(p.clone())), p),
            Destination::As(p) => (TransferDest::As(EndpointRef::Local(p.clone())), p),
        };

        self.dialog = None;
        let job_meta = JobMeta {
            kind,
            sources: meta_sources,
            destination: Some(dest_shown),
        };
        let run = match kind {
            OpKind::Copy => remote_copy_job(endpoint_sources, transfer_dest),
            OpKind::Move => remote_move_job(endpoint_sources, transfer_dest),
            OpKind::Delete => unreachable!("Dialog::Transfer is never built with OpKind::Delete"),
            OpKind::Pack => unreachable!("Dialog::Transfer is never built with OpKind::Pack"),
        };
        self.submit_job(job_meta, run);
    }

    /// F41.12: starts `RemoteJob::Mkdir` for `name` (not yet split - the
    /// worker splits it, 5.21's own "F7" rule) inside `loc`'s folder, in
    /// `side`'s pending slot, with the status `Creating <shown>...` (the
    /// full attempted path, parent plus every part of `name`) and landing
    /// `Focus(<name's first part>)` for F2.2's "cursor on the new
    /// (first-level) folder" once the panel is read again. Exempt from the
    /// F23.9 timeout (Q233, `PendingKind::RemoteMkdir`).
    fn start_remote_mkdir(&mut self, side: Side, loc: RemoteLoc, name: String) {
        let normalized = name.replace('\\', "/");
        let parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty()).collect();
        let attempted_path = parts.iter().fold(loc.path.clone(), |p, part| p.child(part));
        let attempted = RemoteLoc {
            server: loc.server.clone(),
            path: attempted_path,
        };
        let landing = match parts.first() {
            Some(first) => Landing::Focus(first.to_string()),
            None => Landing::Top,
        };
        let status = format!("Creating {}...", attempted.shown());
        let shown = loc.shown();
        self.net_pending[net_slot(side)] = None;
        let auth = self.remote_auth_for(&loc.server);
        let mut pending = PendingNav::new(
            PendingKind::RemoteMkdir {
                parent: loc.clone(),
                attempted,
            },
            shown,
            landing,
            None,
            status,
        );
        pending.creds = auth_creds(&auth);
        self.start_remote_read(side, RemoteJob::Mkdir { loc, name, auth }, pending);
    }

    /// OK / Yes on the current dialog. A no-op if none is open. For
    /// `Dialog::MkDir`, this mirrors F2.4 ("empty or whitespace-only name
    /// leaves OK disabled, and Enter does nothing"): confirming does
    /// nothing at all while [`mkdir_ok_enabled`] says no, so the dialog
    /// stays open with whatever the user typed. When the name *is* usable,
    /// `ops::mkdir::create_directory` actually creates the directory in the
    /// active panel's path. On success (F2.2/F2.5) the dialog closes, both
    /// panels refresh (F2.7 - the inactive one may show the same directory)
    /// and the active panel's cursor is placed on the returned path's name.
    /// On failure (F2.6) the dialog stays open with the error message and
    /// whatever the user typed, so they can fix it and retry.
    pub fn confirm_dialog(&mut self) {
        // 3rd T109 fix round (see `pending_dialog_enter`'s own doc comment):
        // cleared here, unconditionally, before anything below runs - even
        // on a no-op "OK disabled" return - so a Tab+Enter pair deferred by
        // `ui/mod.rs::handle_keyboard` earlier in *this* dialog's lifetime
        // can never survive this call to misapply to a later one.
        //
        // 4th T109 fix round: mutation-tested against `stale_pending_enter_
        // does_not_leak_into_an_error_dialog_swapped_in_by_confirm_dialog`
        // (`ui/mod.rs`) - removing *only* this clear does not fail it,
        // since `replace_dialog`'s own clear (`open_next_pending_error`
        // below goes through it) already saves that one scenario on its
        // own; removing *both* together does. Kept anyway, as the
        // documented, locally-obvious guarantee at this function's own call
        // sites, rather than relying on a reader tracing every exit path
        // through `replace_dialog`/`handle_keyboard`'s own defensive clear
        // to confirm the same thing holds.
        self.pending_dialog_enter = false;
        self.dialog_enter_focus_grace_used = false;
        self.deferred_dialog_focus_move_events.clear();
        self.dialog_focus_move_split_pre_focus = None;
        self.dialog_focus_move_split_grace_used = false;
        // T168 fix round 2 (code review MINOR, Finding 56 follow-up): see
        // `replace_dialog`'s matching comment - kept for the same
        // locally-obvious-guarantee reason, even though this is already
        // empty by construction whenever this runs.
        self.deferred_post_enter_events.clear();
        match &self.dialog {
            Some(Dialog::MkDir { text, .. }) => {
                if !mkdir_ok_enabled(text) {
                    return;
                }
                let name = text.clone();
                // F41.12 (T200): a remote panel's F7 closes the dialog at
                // once and creates the folder in the background (Q227) -
                // unlike the local branch below, there is no synchronous
                // success/failure here, so neither F2.6's inline error nor
                // F2.7's own immediate refresh apply; `apply_remote_result`
                // finishes the job once it lands.
                if let Some(loc) = self.active_panel().remote.clone() {
                    let side = self.active;
                    self.dialog = None;
                    self.start_remote_mkdir(side, loc, name);
                } else {
                    let parent = self.active_panel().path.clone();
                    match create_directory(&parent, &name) {
                        Ok(new_path) => {
                            self.dialog = None;
                            // Both panels refresh: either could be showing
                            // the directory the new one was created in
                            // (F2.7). The other (inactive) panel's refresh
                            // is best-effort and its error is dropped; only
                            // the active panel's failure is surfaced, since
                            // that's where the user is looking.
                            let other = match self.active {
                                Side::Left => Side::Right,
                                Side::Right => Side::Left,
                            };
                            let _ = self.refresh_side(other, None);
                            let new_name = new_path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .map(str::to_string);
                            if let Err(message) = self.refresh_side(self.active, new_name) {
                                self.replace_dialog(Dialog::Error { message });
                            }
                        }
                        Err(e) => {
                            if let Some(Dialog::MkDir { error, .. }) = &mut self.dialog {
                                *error = Some(e.to_string());
                            }
                        }
                    }
                }
            }
            // F3.3/F3.4/F3.5 (shared with F4.2 for moves): resolves the
            // current target text against `sources`, then validates the
            // result before any work starts. Either failure sets `error` and
            // leaves the dialog open with whatever the user typed (same
            // "stay open" pattern as `Dialog::MkDir` above) rather than
            // closing it - re-read DESIGN.md F3.4's "the dialog stays open".
            // Success closes the dialog and hands the resolved `Destination`
            // to `submit_job` via `copy_job` or `move_job` depending on
            // `kind` (T14/T15/T17/T18): the job then runs entirely on the
            // worker thread, never blocking this call.
            //
            // T185/F40.9/F40.7 adds two more steps, both ahead of the plain
            // `resolve_destination`/`validate` pair above: a target that
            // reaches into an open (or merely on-disk) archive is refused
            // in the dialog (`copy_into_message`, the dialog stays open,
            // same shape as any other `resolve_destination` failure); and
            // when the *active* panel's own sources are archive members
            // (only possible for a Copy - F40.9 already blocks `Command::
            // Move` from an archive panel at dispatch, before this dialog
            // can ever open with such sources), the destination is resolved
            // via `resolve_destination_with` instead, `validate` is skipped
            // entirely (F40.7: "the sources are not real paths"), and the
            // job submitted is `extract_job`, not `copy_job`/`move_job` -
            // seeArchive/`TransferTarget`'s own doc comment.
            // F41.9/T200: OK (and Enter) is a no-op while the background
            // check is running, the same "OK disabled" rule every other
            // field-gated dialog already follows (`mkdir_ok_enabled`'s own
            // pattern) - `ui/dialogs.rs` also disables the button and the
            // text field itself while this is `Some`.
            Some(Dialog::Transfer {
                checking: Some(_), ..
            }) => {}
            Some(Dialog::Transfer {
                kind,
                sources,
                source_remote,
                text,
                ..
            }) => {
                if !transfer_ok_enabled(text) {
                    return;
                }
                let kind = *kind;
                let sources = sources.clone();
                // Review BLOCKER B2: `source_remote` is this dialog's own
                // frozen record of where `sources` themselves live (`None`
                // for a drop, even onto a remote panel) - never
                // `self.active_panel().remote` directly, which for a drop
                // names the *drop target*'s panel, not where the dropped
                // files came from.
                let source_remote = source_remote.clone();
                let text = text.clone();
                // The target text's own F41.9 "active panel is remote"
                // resolution rule (step 2) is a genuinely different
                // question from `source_remote` above - it is about
                // *this* dialog's target field, resolved against whichever
                // panel is active right now, independently of where
                // `sources` came from (a drop's target can still resolve a
                // relative retyped path against the remote panel it landed
                // on, even though its `sources` are local).
                let active_panel_remote = self.active_panel().remote.clone();
                let active_archive = self.active_panel().archive.clone();
                let mapped_remote_aware =
                    self.map_transfer_target_remote_aware(active_panel_remote.as_ref(), &text);
                // F41.9's own "not open" failure (`map_transfer_target_
                // remote_aware`'s step 1) is also a remote-transfer
                // outcome, even though it isn't `Ok(TransferMapped::Remote)` -
                // `looks_like_url(&text)` alone is enough to route it here
                // rather than falling through to the local/UNC branch
                // below, which would otherwise try (and fail oddly) to
                // resolve the URL text as a literal local path.
                let is_remote_transfer = source_remote.is_some()
                    || looks_like_url(&text)
                    || matches!(mapped_remote_aware, Ok(TransferMapped::Remote { .. }));

                if is_remote_transfer {
                    match mapped_remote_aware {
                        Err(message) => {
                            if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                                *error = Some(message);
                            }
                        }
                        // F41.9: the source is remote, but the (mapped)
                        // target isn't - drive-letter/UNC text typed from a
                        // remote panel, the one case
                        // `map_transfer_target_remote_aware` still hands
                        // back as `Local`. `source_remote` must be `Some`
                        // here: `is_remote_transfer` is only true for a
                        // `Local` mapping when it is.
                        Ok(TransferMapped::Local(mapped_text)) => match &source_remote {
                            Some(loc) => self.confirm_remote_source_local_target(
                                kind,
                                sources,
                                loc.clone(),
                                mapped_text,
                            ),
                            None => unreachable!(
                                "is_remote_transfer guarantees source_remote or a Remote mapping"
                            ),
                        },
                        Ok(TransferMapped::Remote {
                            server,
                            url_path,
                            ends_with_sep,
                        }) => {
                            if active_archive.is_some() {
                                // F41.9: "a source in an archive panel
                                // copying to a remote target is refused" -
                                // the extract job only ever writes local
                                // files.
                                if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                                    *error = Some(archive_to_remote_message());
                                }
                            } else {
                                let side = self.active;
                                let id = self.begin_transfer_check(
                                    side,
                                    server,
                                    url_path,
                                    ends_with_sep,
                                );
                                // Review ux MAJOR 2: a stale error from a
                                // previous, failed check must not linger
                                // under the new "Checking the target..."
                                // line.
                                if let Some(Dialog::Transfer {
                                    checking, error, ..
                                }) = &mut self.dialog
                                {
                                    *checking = Some(id);
                                    *error = None;
                                }
                            }
                        }
                    }
                    return self.open_next_pending_error();
                }

                let base = self.active_panel().path.clone();
                // 5.9 "Display": UNC text in the target field is mapped to
                // its share's local path (keeping one trailing separator,
                // so `resolve_destination`'s "must already exist" rule for
                // a target ending in a separator still applies) before
                // `resolve_destination` ever sees it - a share that is not
                // open gives the F23.6 "is not open" message instead, and
                // malformed UNC text gives its own F23.1 message, both
                // leaving the dialog open the same way a `resolve_destination`
                // failure does below.
                let outcome: Result<TransferTarget, String> =
                    map_transfer_target(&self.mounts, &text).and_then(|mapped| {
                        // F40.9: refused the same way whether or not any
                        // panel currently has that archive open - `base.
                        // join(mapped)` is normalized lexically (text-only,
                        // no filesystem query) first, since the typed text
                        // may itself contain `..`/`.` parts.
                        let joined = normalize_lexically(&base.join(&mapped));
                        if let Some((ix, inner)) = self.archive_target(&joined) {
                            // MINOR (T185 review round 2): when `inner` is
                            // empty, `joined` is exactly the archive's own
                            // file path with no trailing `\` - `archive_path`
                            // rebuilds the shown text the same way
                            // `panel.path` itself would, so this refusal still
                            // carries F40.6's trailing `\` for that case (and
                            // is identical text to `joined` otherwise).
                            let shown_path = archive_path(&ix.file, &inner);
                            let shown = self.display_path(&shown_path);
                            return Err(copy_into_message(kind, &shown));
                        }
                        // MAJOR (T185 review round 2): a candidate only
                        // reaches *inside* an archive when it has a
                        // non-empty remaining-parts list - a candidate with
                        // no remaining parts means the target path *is*
                        // itself an archive file, an ordinary file to
                        // copy/overwrite (F3.8's usual conflict prompt), not
                        // a refusal. Without this, copying `pack.zip` onto an
                        // existing same-named `pack.zip` was wrongly refused.
                        let archive_candidate_is_real_file = archive_candidates(&joined)
                            .iter()
                            .any(|(file, rest)| !rest.is_empty() && file.is_file());
                        if archive_candidate_is_real_file {
                            let shown = self.display_path(&joined);
                            return Err(copy_into_message(kind, &shown));
                        }

                        // F40.7: the active panel's own sources are archive
                        // members, not real filesystem paths - resolve and
                        // extract them instead of the plain Copy/Move path.
                        // `sources.iter().all(..)` is always true here per
                        // 5.20's own note (the dialog is modal, so sources
                        // fixed at open time can't stop being archive
                        // members mid-dialog), kept as a real check anyway
                        // rather than assumed.
                        if let Some(ix) = &active_archive {
                            if sources.iter().all(|s| is_same_or_within(s, &ix.file)) {
                                // MINOR (T185 review round 2): a source whose
                                // `ix.plan(...)` call returns `None` is
                                // surfaced as an explicit dialog error rather
                                // than silently dropped - can't currently
                                // happen given how `sources` is built (via
                                // `child_path` over real `ix.list` rows), but
                                // closing the silent-failure trap defensively.
                                let items: Vec<ExtractItem> = sources
                                    .iter()
                                    .map(|source| {
                                        let inner = relative_parts(source, &ix.file);
                                        ix.plan(&inner, source.clone()).ok_or_else(|| {
                                            format!(
                                                "\"{}\" could not be resolved inside the archive",
                                                self.display_path(source)
                                            )
                                        })
                                    })
                                    .collect::<Result<Vec<_>, String>>()?;
                                let single_source_is_dir = match items.as_slice() {
                                    [only] => only.is_dir,
                                    _ => false,
                                };
                                let dest = resolve_destination_with(
                                    &base,
                                    &mapped,
                                    sources.len(),
                                    single_source_is_dir,
                                )
                                .map_err(|e| e.to_string())?;
                                return Ok(TransferTarget::Archive {
                                    index: ix.clone(),
                                    items,
                                    dest,
                                });
                            }
                        }

                        resolve_destination(&base, &mapped, &sources)
                            .map_err(|e| e.to_string())
                            .and_then(|dest| {
                                validate(kind, &sources, &dest)
                                    .map(|()| dest)
                                    .map_err(|e| e.to_string())
                            })
                            .map(TransferTarget::Real)
                    });
                match outcome {
                    Ok(TransferTarget::Real(dest)) => {
                        self.dialog = None;
                        let destination = Some(destination_shown(&dest));
                        let meta = JobMeta {
                            kind,
                            sources: sources.clone(),
                            destination,
                        };
                        let run = match kind {
                            OpKind::Copy => copy_job(sources, dest),
                            // T18/F4.7: `ops::mv::move_job`, not the
                            // test-only `move_job_with_fallback_forced` -
                            // this is the real UI wiring.
                            OpKind::Move => move_job(sources, dest),
                            OpKind::Delete => {
                                unreachable!("Dialog::Transfer is never built with OpKind::Delete")
                            }
                            OpKind::Pack => {
                                unreachable!("Dialog::Transfer is never built with OpKind::Pack")
                            }
                        };
                        self.submit_job(meta, run);
                    }
                    Ok(TransferTarget::Archive { index, items, dest }) => {
                        self.dialog = None;
                        let destination = Some(destination_shown(&dest));
                        // F40.7/5.20 "confirm_dialog": always a Copy - F40.9
                        // already refuses `Command::Move` from an archive
                        // panel before this dialog can open with archive
                        // sources, same as `kind` itself above.
                        let meta = JobMeta {
                            kind: OpKind::Copy,
                            sources: sources.clone(),
                            destination,
                        };
                        let run = extract_job(index, items, dest);
                        self.submit_job(meta, run);
                    }
                    Err(message) => {
                        if let Some(Dialog::Transfer { error, .. }) = &mut self.dialog {
                            *error = Some(message);
                        }
                    }
                }
            }
            // F5.1/F5.3: Yes closes the dialog and submits a delete job at
            // once, the same "close + submit synchronously" pattern as
            // `Dialog::Transfer` above - there is nothing to resolve/validate
            // first (unlike copy/move, a delete's destination is always the
            // Recycle Bin, or F23.7's permanent delete for a network
            // folder), so this always succeeds; a `trash()` failure for
            // one item is a per-item job error (F5.4), reported through the
            // operations strip once the job runs, not here. `permanent`
            // (set once, at dialog-open time, by `Command::Delete`) picks
            // the `Box<dyn Trasher>` for this one job: a fresh
            // `ops::delete::PermanentDelete` for a network folder, or
            // `self.trasher_factory()`'s otherwise (F5, unchanged for local
            // folders, Q89).
            Some(Dialog::ConfirmDelete {
                sources, permanent, ..
            }) => {
                let sources = sources.clone();
                let permanent = *permanent;
                self.dialog = None;
                // F41.11 (T200): a remote panel's own delete never goes
                // through the Recycle Bin (`permanent` is already `true`
                // for it, `Command::Delete`'s own dispatch arm) and never
                // through the local `ops::delete::delete_job` either - each
                // source's name is resolved against `loc` and removed
                // through the already-open session instead. `sources`
                // themselves are never read here for their own names
                // (review BLOCKER B4): `PanelState::target_names` gives the
                // panel's real entry names back, never a name re-derived
                // from `sources`' own display `PathBuf`s via `Path::
                // file_name()`.
                if let Some(loc) = self.active_panel().remote.clone() {
                    let message = self.missing_session_message(&loc.server);
                    match self.sessions.get(&loc.server) {
                        Some(fs) => {
                            let names = self.active_panel().target_names();
                            let items: Vec<(RemotePath, String)> = names
                                .iter()
                                .map(|name| {
                                    let path = loc.path.child(name);
                                    let shown = RemoteLoc {
                                        server: loc.server.clone(),
                                        path: path.clone(),
                                    }
                                    .shown();
                                    (path, shown)
                                })
                                .collect();
                            // Review MINOR 3: `JobMeta.sources` shows the
                            // shown path (`RemoteLoc::shown`), never a
                            // display `PathBuf`'s own backslashes.
                            let meta = JobMeta {
                                kind: OpKind::Delete,
                                sources: items
                                    .iter()
                                    .map(|(_, shown)| PathBuf::from(shown.clone()))
                                    .collect(),
                                destination: None,
                            };
                            let run = remote_delete_job(fs, items);
                            self.submit_job(meta, run);
                        }
                        None => self.show_error(message),
                    }
                } else {
                    // F16.2/5.4 "Job metadata": a delete has no destination
                    // (its target is always the Recycle Bin).
                    let meta = JobMeta {
                        kind: OpKind::Delete,
                        sources: sources.clone(),
                        destination: None,
                    };
                    let trasher: Box<dyn Trasher> = if permanent {
                        Box::new(PermanentDelete)
                    } else {
                        (self.trasher_factory)()
                    };
                    let run = delete_job(sources, trasher);
                    self.submit_job(meta, run);
                }
            }
            // F45.5: OK. Mirrors `Dialog::Transfer`'s own "resolve, then
            // validate, then close+submit" shape above - `pack_ok_enabled`
            // is the field-emptiness check (`transfer_ok_enabled`'s
            // parallel), and `resolve_pack_target`'s four checks are the
            // parallel of `resolve_destination`/`validate`. `name` is
            // intentionally *not* re-read against the inactive panel's
            // current path: `folder`/`folder_shown` were captured once when
            // the dialog opened (this variant's own doc comment), exactly
            // as `Dialog::Transfer`'s `source_remote` is.
            Some(Dialog::Pack {
                sources,
                folder,
                folder_shown,
                name,
                level,
                ..
            }) => {
                if !pack_ok_enabled(name) {
                    return;
                }
                match resolve_pack_target(folder, folder_shown, name) {
                    Err(e) => {
                        if let Some(Dialog::Pack { error, .. }) = &mut self.dialog {
                            *error = Some(e.to_string());
                        }
                    }
                    Ok(target) => {
                        let sources = sources.clone();
                        let level = *level;
                        self.dialog = None;
                        self.save_pack_level(level);
                        let meta = JobMeta {
                            kind: OpKind::Pack,
                            sources: sources.clone(),
                            destination: Some(target.clone()),
                        };
                        let run = pack_job(sources, target, level);
                        self.submit_job(meta, run);
                    }
                }
            }
            // F49.6/F49.7: OK. `NameMask::parse` is also F49.4's "OK
            // disabled" check (the only invalid input is one that parses to
            // `None` - empty, or only spaces and `;`, F2.4's rule) - `None`
            // leaves the dialog open with whatever was typed, exactly like
            // `Dialog::MkDir`'s `mkdir_ok_enabled` guard above. `Some(mask)`
            // remembers `text` (as typed, not the parsed form) for the next
            // dialog (F49.7), applies it to the active panel
            // (`PanelState::set_marks_matching`) and closes the dialog - a
            // "no match" is simply `set_marks_matching` matching nothing
            // (F49.6's "no match: nothing changes, and no message appears").
            Some(Dialog::MarkGroup { mark, text }) => {
                let Some(mask) = NameMask::parse(text) else {
                    return;
                };
                self.last_group_mask = text.clone();
                let mark = *mark;
                self.active_panel_mut().set_marks_matching(&mask, mark);
                self.dialog = None;
            }
            Some(Dialog::Error { .. }) => self.dialog = None,
            // F17.2/F17.3's Yes (5.4 "Close handling" step 3): with no
            // operation in progress and "Don't ask again" ticked, turns the
            // setting off and best-effort saves it (F17.7: an error here
            // never blocks the exit, and is simply ignored - not shown, not
            // queued). Either way, approves the exit and closes the dialog.
            // Returns early, skipping `open_next_pending_error` below: 5.4
            // "Errors from windows" is explicit that "the F17 close paths do
            // not do this: they approve the exit instead" - a queued error
            // from some earlier action must not reopen and block the close
            // the user just approved.
            Some(Dialog::ConfirmExit {
                in_progress,
                dont_ask,
            }) => {
                if !*in_progress && *dont_ask {
                    self.settings.general.confirm_exit = false;
                    if let Some(loc) = &self.settings_location {
                        let _ = settings::save_to(&loc.file(), &self.settings);
                    }
                }
                self.exit_approved = true;
                // 5.23 "The window (F44.3-F44.7)" is explicit, for T219
                // specifically, that "the approved exit path sets
                // `key_help_window = false`" - unlike Queue's own
                // `queue_window` or Settings' own `settings_window`, which
                // this same approved-exit path leaves untouched (F17's
                // `has_work_in_progress` never looks at `key_help_window`
                // either way, so it can never block the exit itself).
                self.key_help_window = false;
                // F50.2: a running search does not count as work in
                // progress for F17 and is stopped silently, dropped here
                // along with the rest of the window (never joined, Q187) -
                // Settings' and Queue's own windows stay untouched either
                // way, same as `key_help_window`'s own note above.
                self.find = None;
                self.dialog = None;
                return;
            }
            // F23.5/F23.14: OK is disabled while the user name is blank -
            // the same "no-op while OK is disabled" rule `Dialog::MkDir`
            // enforces above (`mkdir_ok_enabled`). The dialog is taken
            // either way (so its fields can be moved, not cloned, Q87) and
            // put back unchanged when that's the case, same as leaving it
            // alone.
            //
            // Otherwise the user (trimmed) and password go into a fresh
            // `Credentials`, and a new `Open`/`Shares` job retries the
            // connect/listing with them (F23.3/F23.14's status line again).
            // `poll_net` applies the result: success keeps them in
            // `session_credentials` for the rest of this session; a second
            // refusal reopens this same dialog with the user name kept, an
            // empty password, and the F23.5 error line.
            Some(Dialog::Credentials { .. }) => {
                let Some(Dialog::Credentials {
                    side,
                    target,
                    user,
                    password,
                    error,
                }) = self.dialog.take()
                else {
                    return;
                };
                if !credentials_ok_enabled(&user) {
                    self.replace_dialog(Dialog::Credentials {
                        side,
                        target,
                        user,
                        password,
                        error,
                    });
                    return;
                }
                let creds = Credentials {
                    user: user.trim().to_string(),
                    password,
                };
                match target {
                    UncTarget::Path(unc) => self.start_open(side, unc, Some(creds), Landing::Top),
                    UncTarget::Server(server) => {
                        // F23.15/Q134 (T94): the same landing rule as the
                        // first attempt, not always `Top` - the panel has
                        // not moved while this modal dialog was open
                        // (results wait, F23.9), so this lands on the share
                        // just left when the panel is in a share of
                        // `server`, exactly as a fresh `cd \\server` or
                        // `GoUp` would.
                        let current = self.side_panel(side).path.clone();
                        let landing = self.share_list_landing(&current, &server);
                        self.start_share_list(side, server, Some(creds), landing)
                    }
                }
            }
            // F41.5's own "Connect to server" dialog (`Dialog::Credentials`'s
            // remote parallel): the typed user name (trimmed) and password
            // are moved into a fresh `Credentials`, the dialog closes, and
            // a new `Open` starts with `AuthInput::Password` and a
            // `ServerKey` whose `user` is the typed one - never the dialog's
            // own, possibly stale, prefilled text.
            Some(Dialog::RemoteCredentials { .. }) => {
                let Some(Dialog::RemoteCredentials {
                    side,
                    url,
                    server_addr,
                    user,
                    password,
                    error,
                }) = self.dialog.take()
                else {
                    return;
                };
                if !credentials_ok_enabled(&user) {
                    self.replace_dialog(Dialog::RemoteCredentials {
                        side,
                        url,
                        server_addr,
                        user,
                        password,
                        error,
                    });
                    return;
                }
                let server = ServerKey {
                    scheme: url.scheme,
                    user: user.trim().to_string(),
                    host: url.host.to_ascii_lowercase(),
                    host_shown: url.host.clone(),
                    port: url.port.unwrap_or_else(|| url.scheme.default_port()),
                };
                let auth = AuthInput::Password(Credentials {
                    user: server.user.clone(),
                    password,
                });
                self.start_remote_open(side, server, url.path.clone(), auth);
            }
            // F41.4's Trust/Replace button: stores (or replaces) the
            // offered key (F41.18), then starts `Open` again with the same
            // `url` - a new 20-second request (F41.2). A save failure
            // (`known_hosts.trust`'s own `Err`) is queued/shown *after* that
            // reconnect has already started, so the connection still goes
            // ahead (F41.18's "the connection still continues") - `show_error`
            // itself decides whether that lands at once or waits behind
            // whatever dialog `open_url` just opened.
            Some(Dialog::HostKey { .. }) => {
                let Some(Dialog::HostKey {
                    side,
                    url,
                    server,
                    kind,
                }) = self.dialog.take()
                else {
                    return;
                };
                let offered = match &kind {
                    HostKeyPrompt::New(info) => info,
                    HostKeyPrompt::Changed { offered, .. } => offered,
                }
                .clone();
                let save_error = self
                    .known_hosts
                    .trust(&server.host, server.port, &offered)
                    .err();
                self.open_url(side, url);
                if let Some(message) = save_error {
                    self.show_error(format!(
                        "The server key could not be saved: {message}. It is trusted for this \
session only."
                    ));
                }
            }
            None => {}
        }
        // DESIGN.md 5.4 "Errors from windows" (F10.6): whenever this leaves
        // no modal dialog open, the oldest queued error (if any) takes its
        // place, so several errors queued while a dialog/Settings OK kept
        // this slot busy still appear, one after another, in the order they
        // happened.
        self.open_next_pending_error();
    }

    /// Cancel / No / Esc on the current dialog. A no-op if none is open.
    /// Unlike `confirm_dialog`, this always closes whatever dialog is open
    /// (F2.3: "Esc or Cancel closes the dialog without touching the file
    /// system") and never has side effects.
    pub fn cancel_dialog(&mut self) {
        // 3rd T109 fix round: see the matching comment at the top of
        // `confirm_dialog`, and `pending_dialog_enter`'s own doc comment.
        // Cleared before `open_next_pending_error` below can swap in a new
        // `Dialog::Error` from the queue, so that freshly opened dialog
        // never inherits a stale pending Enter left over from this one.
        // (4th T109 fix round: now redundant with `replace_dialog`'s own
        // clear for that specific swap, and with `handle_keyboard`'s
        // defensive `dialog.is_none()` clear otherwise - see `confirm_
        // dialog`'s matching comment. Kept for the same reason.)
        self.pending_dialog_enter = false;
        self.dialog_enter_focus_grace_used = false;
        self.deferred_dialog_focus_move_events.clear();
        self.dialog_focus_move_split_pre_focus = None;
        self.dialog_focus_move_split_grace_used = false;
        // T168 fix round 2 (code review MINOR, Finding 56 follow-up): see
        // `replace_dialog`'s matching comment - kept for the same
        // locally-obvious-guarantee reason, even though this is already
        // empty by construction whenever this runs.
        self.deferred_post_enter_events.clear();
        // Review BLOCKER B3: see `replace_dialog`'s matching comment - Esc/
        // Cancel on a `Dialog::Transfer` whose check is still in flight
        // must not let that check later land on whatever dialog (if any)
        // opens next, including a *different* `Dialog::Transfer`.
        self.transfer_check = None;
        self.dialog = None;
        // See the matching comment in `confirm_dialog` (5.4 "Errors from
        // windows", F10.6).
        self.open_next_pending_error();
    }

    /// F10/F14's Settings OK sequence (DESIGN.md section 5.2 "Settings
    /// dialog OK sequence", changed by 5.4 "Settings OK (F10, F14)"): the
    /// same steps `confirm_dialog`'s old `Dialog::Settings` arm ran, but
    /// operating on `self.settings_window` (a separate, non-modal window,
    /// F10) instead of `self.dialog`. "Keep the dialog open" now means keep
    /// the window open (return without touching `settings_window`); "close
    /// the dialog" means `settings_window = None`; "open `Dialog::Error`"
    /// means `self.show_error`, which opens it at once in the main window or
    /// queues it (F10.6) depending on whether a modal dialog is already open
    /// there. A no-op if the window isn't open. F14.4: a step 1 (theme name)
    /// error also sets `draft.tab = SettingsTab::Theme`, and a step 3
    /// (settings-folder) error also sets `draft.tab = SettingsTab::General`,
    /// both regardless of whichever tab was selected when OK was clicked, so
    /// the offending section is what the user sees the error line next to.
    pub fn confirm_settings(&mut self) {
        // 3rd T109 fix round (see `settings_pending_enter`'s own doc
        // comment): cleared here, unconditionally, before anything below
        // runs (even the "window isn't open" no-op return) - mirroring
        // `confirm_dialog`'s own `pending_dialog_enter` clear.
        self.settings_pending_enter = false;
        let Some(draft) = &self.settings_window else {
            return;
        };
        // Step 1 (F9.6): validate the draft's custom theme names. On error,
        // set `draft.error` and keep the window open - nothing past this
        // point may run.
        if let Err(e) = draft.settings.theme.validate_names() {
            if let Some(draft) = &mut self.settings_window {
                draft.error = Some(e);
                // F14.4: a theme name error switches to `Theme`, even if the
                // user was on a different tab when they clicked OK.
                draft.tab = SettingsTab::Theme;
            }
            return;
        }
        // Step 2: the new value is a clone of the draft's settings, with
        // every custom theme's name trimmed (F9.6: "On OK, names are
        // trimmed") and `new.theme.active` set to the name of the combo's
        // current selection (F9.13) - whichever theme it is and whether or
        // not the selection actually changed. `name` is looked up on the
        // already-trimmed `new.theme`, not `draft.settings.theme`, so
        // `active` picks up the trimmed name when the current selection is a
        // custom theme that just got trimmed. The draft itself is never
        // mutated, so a failed OK (step 3/4 below) could be retried.
        let mut new = draft.settings.clone();
        for t in &mut new.theme.custom {
            t.name = t.name.trim().to_string();
        }
        new.theme.active = new.theme.name(draft.selected).to_string();
        // F24.7 "Settings OK": the live bookmark list (kept up to date by the
        // popup itself, not shown anywhere in the Settings window) replaces
        // the draft's stale copy, so the draft can never undo a popup change.
        new.bookmarks = self.settings.bookmarks.clone();
        // F30.2 "Settings OK": same reasoning as `bookmarks` above - the
        // live history (kept up to date by `run_command_line`, not shown
        // anywhere in the Settings window) replaces the draft's stale copy,
        // so OK never undoes a command recorded while the window was open.
        new.command_history = self.settings.command_history.clone();
        // F33.2 "Settings OK": same reasoning again - the live `[window]`
        // (kept up to date by `AppState::save_window_settings`, not shown
        // anywhere in the Settings window) replaces the draft's stale copy,
        // so OK during the run can never undo a window-geometry change (in
        // practice `save_window_settings` only ever runs from `on_exit`,
        // after the window has already closed, but this keeps the same
        // "OK never undoes a live field" invariant as bookmarks/history).
        new.window = self.settings.window;
        // F45.12 "Settings OK": same reasoning again - the live `[pack]`
        // level (kept up to date by `AppState::save_pack_level`, not shown
        // anywhere in the Settings window) replaces the draft's stale copy,
        // so OK can never undo a level stored while the window was open.
        new.pack = self.settings.pack;

        // Step 3 (F6.15): a changed settings folder moves the file.
        // `.clone()`s `self.settings_location` so the borrow doesn't outlive
        // the `settings::move_settings` call below - `loc` is only ever
        // read, never written, until a successful move needs to update
        // `self.settings_location.folder` itself.
        if let Some(loc) = self.settings_location.clone() {
            match settings::parse_folder_text(&draft.folder_text, &loc.app_dir) {
                Ok(new_folder) if !settings::same_folder(&new_folder, &loc.folder) => {
                    match settings::move_settings(&loc, &new_folder, &new) {
                        Ok(moved) => {
                            self.settings_location = Some(SettingsLocation {
                                folder: new_folder,
                                ..loc
                            });
                            self.settings = new;
                            self.settings_window = None;
                            if let Some(message) = moved.old_file_error {
                                self.show_error(message);
                            }
                            return;
                        }
                        Err(message) => {
                            if let Some(draft) = &mut self.settings_window {
                                draft.error = Some(message);
                                // F14.4: a settings-folder error switches to
                                // `General`.
                                draft.tab = SettingsTab::General;
                            }
                            return;
                        }
                    }
                }
                // The folder text parses, but names the same folder as
                // `loc.folder` (F6.14) - nothing to move, fall through to
                // step 4's plain save below.
                Ok(_) => {}
                Err(message) => {
                    if let Some(draft) = &mut self.settings_window {
                        draft.error = Some(message);
                        // F14.4: a settings-folder error switches to
                        // `General`.
                        draft.tab = SettingsTab::General;
                    }
                    return;
                }
            }
        }

        // Step 4: the folder is unchanged, or there is no location at all.
        // Apply and close the window (F6.3), then save to the current
        // location, if any (F6.5), and bring the location file in line with
        // it (F6.14). On a save/sync failure, or when there is no location
        // at all (F6.9), the new settings still apply for this session and
        // an error shows the F6.7 wording (F10.6).
        self.settings = new;
        self.settings_window = None;
        match &self.settings_location {
            Some(loc) => {
                let sync_error = settings::save_to(&loc.file(), &self.settings)
                    .err()
                    .or_else(|| settings::sync_location_file(loc).err());
                if let Some(e) = sync_error {
                    self.show_error(format!("Settings could not be saved: {e}"));
                }
            }
            None => {
                self.show_error(format!(
                    "Settings could not be saved: {}",
                    SettingsError::NoLocation
                ));
            }
        }
    }

    /// Cancel, Esc or the close button on the Settings window (F6.3/F10.4):
    /// drops the draft, leaving the current settings and everything on disk
    /// untouched. A no-op if the window isn't open.
    pub fn cancel_settings(&mut self) {
        // 3rd T109 fix round: see the matching comment at the top of
        // `confirm_settings`, and `settings_pending_enter`'s own doc comment.
        self.settings_pending_enter = false;
        self.settings_window = None;
    }

    /// F10.6: shows `message` as soon as it can. If no modal dialog is
    /// currently open in the main window, it opens `Dialog::Error` right
    /// away; otherwise it queues it in `pending_errors`, to be opened once
    /// `confirm_dialog`/`cancel_dialog` leave `dialog == None` (5.4 "Errors
    /// from windows"). This is the only place that pushes to
    /// `pending_errors`, and the only place `confirm_settings` opens an error
    /// through - every path that actually opens `Dialog::Error` (here and
    /// `open_next_pending_error` below) goes through `replace_dialog`, never
    /// a raw `self.dialog = Some(Dialog::Error { .. })`.
    pub fn show_error(&mut self, message: String) {
        if self.dialog.is_none() {
            self.replace_dialog(Dialog::Error { message });
        } else {
            self.pending_errors.push_back(message);
        }
    }

    /// Opens the oldest queued error (F10.6), if any, in `dialog`. Called by
    /// `confirm_dialog`/`cancel_dialog` whenever they leave `dialog == None`,
    /// per DESIGN.md 5.4 "Errors from windows". A no-op when `pending_errors`
    /// is empty.
    ///
    /// 4th T109 fix round: goes through `replace_dialog` like every other
    /// assignment to `self.dialog`, even though `dialog` is always `None`
    /// right before this runs (both call sites set it to `None` themselves
    /// just before calling this) - from `ui/mod.rs::handle_keyboard`'s
    /// perspective the dialog this leaves open can still look like a same-
    /// frame *swap* of whatever was open when that call started (no frame
    /// boundary separates the two), so `pending_dialog_enter` must be
    /// cleared here exactly as it would be for any other swap.
    fn open_next_pending_error(&mut self) {
        if self.dialog.is_none() {
            if let Some(message) = self.pending_errors.pop_front() {
                self.replace_dialog(Dialog::Error { message });
            }
        }
    }

    /// Submits `run` as a new job described by `meta` (its kind, source
    /// items and, for copy/move, resolved destination - used for F3.6's
    /// "Queued: Copy N item(s)" text and F15/F16's one-line strip/Queue
    /// window), recording it so `on_job_events`/`ui/ops_strip.rs` can render
    /// it once it starts. This is the one entry point T16/T18/T20 use instead
    /// of calling `self.jobs.submit` directly, since `jobs::JobQueue`
    /// deliberately doesn't know about `OpKind` itself (see `jobs.rs`'s
    /// module doc) - something has to bridge that gap for the strip to
    /// render "Copying"/"Queued: Copy N item(s)", and this is that bridge.
    pub fn submit_job(&mut self, meta: JobMeta, run: JobRun) -> JobId {
        let id = self.jobs.submit(run);
        self.ops.queued.push((id, meta));
        id
    }

    /// F15.4/F16.1: opens the Queue window - `Queue: N` and an errored
    /// summary's `Details` in `ui/ops_strip.rs` both report
    /// `OpsStripAction::OpenQueue`, which `ui/mod.rs` applies by calling
    /// this. There is at most one Queue window (F16.1): if it is already
    /// open, this only asks the UI to bring it to the front
    /// (`queue_focus_request`), mirroring `Command::OpenSettings`'s
    /// "already open -> `settings_focus_request`" pattern (F10.3) - unlike
    /// Settings there is no draft to keep untouched, since the Queue
    /// window's whole content is read straight from `self.ops`.
    pub fn open_queue_window(&mut self) {
        if self.queue_window {
            self.queue_focus_request = true;
            return;
        }
        self.queue_window = true;
    }

    /// F16.7: closes the Queue window - `ui/queue_view.rs::show_window`
    /// calls this for Esc and the native close button, the same way
    /// `AppState::cancel_settings` closes the Settings window (F10.4). Never
    /// asks for confirmation (F16.7/F17.10) and never touches `self.ops`:
    /// closing the window only stops showing it, it never cancels or
    /// otherwise controls any job (F16.8).
    pub fn close_queue_window(&mut self) {
        self.queue_window = false;
    }

    /// F44.1: opens the Keyboard shortcuts window
    /// (`AppState::key_help_window`) - `Command::ShowKeyHelp`'s dispatch arm
    /// calls this from the main window (plain F1), and the viewer, compare,
    /// Settings and Queue windows (T220) call it directly from their own key
    /// reading, bypassing `dispatch` entirely so a modal dialog in the main
    /// window never blocks them (F44.2). There is at most one window
    /// (F44.1): if it is already open, this only asks the UI to bring it to
    /// the front (`key_help_focus_request`), mirroring `AppState::
    /// open_queue_window`'s own "already open -> focus request" shape -
    /// there is no draft to keep untouched, since the window's whole content
    /// is the static `KEY_HELP` table (T218).
    pub fn open_key_help(&mut self) {
        if self.key_help_window {
            self.key_help_focus_request = true;
            return;
        }
        self.key_help_window = true;
    }

    /// F44.3: closes the Keyboard shortcuts window - `ui/key_help_view.rs::
    /// show_window` (T219) calls this for Esc and the native close button,
    /// the same way `AppState::close_queue_window` closes the Queue window.
    /// Never asks for confirmation.
    pub fn close_key_help(&mut self) {
        self.key_help_window = false;
    }

    /// F50.2/F50.3: opens the (non-modal) Find Files window, or - if one is
    /// already open - brings it to the front and changes nothing else in it
    /// (Q290), mirroring `AppState::open_queue_window`'s own "already open
    /// -> focus request" shape. Otherwise the form starts from `find_last_
    /// form` (this session's last one, F50.3) or `FindForm::default()`,
    /// with `root` always refilled from the active panel's shown folder
    /// (`display_path`, F23.6) - the same "active panel's folder" every
    /// folder-scoped command uses (F1.13). The mask field gets the keyboard
    /// focus with its text selected on the window's first frame
    /// (`focus_mask`).
    pub fn open_find(&mut self) {
        if self.find.is_some() {
            self.find_focus_request = true;
            return;
        }
        let mut form = self.find_last_form.clone().unwrap_or_default();
        form.root = self.display_path(&self.active_panel().path);
        self.find = Some(FindWindow {
            form,
            error: None,
            results: Vec::new(),
            cursor: None,
            scroll_to_cursor: false,
            status: FindStatus::Idle,
            job: None,
            focus_mask: true,
            list_page_rows: 1,
        });
    }

    /// F50.17: closes the Find Files window - `ui/find_view.rs::show_window`
    /// calls this for Esc, the native close button and `Close`. Remembers
    /// the form for the rest of the session (F50.3: everything but `root`,
    /// which `open_find` always refills) and discards the results.
    /// Dropping `find` drops any running `FindJob` with it, cancelling it
    /// without ever joining its thread (Q187) - a running search is
    /// "stopped silently" (F50.2/F50.17), never waited on.
    pub fn close_find(&mut self) {
        let Some(find) = self.find.take() else {
            return;
        };
        self.find_last_form = Some(find.form);
    }

    /// F50.5: validates the form (`FindForm::validate`) and, on success,
    /// clears the old results/cursor/error and starts the search on its own
    /// thread (`worker::FindJob::spawn`); on failure sets the inline error
    /// and starts nothing. A no-op while a search is already running
    /// (`find.job.is_some()`) - the form is disabled then anyway (F50.4),
    /// but direct callers (tests) could otherwise reach this.
    pub fn find_start(&mut self) {
        let repaint = self.repaint();
        let Some(find) = &mut self.find else {
            return;
        };
        if find.job.is_some() {
            return;
        }
        match find.form.validate() {
            Ok(query) => {
                find.error = None;
                find.results.clear();
                find.cursor = None;
                find.status = FindStatus::Running {
                    stats: FindStats::default(),
                    current: query.root_shown.clone(),
                    stopping: false,
                };
                find.job = Some(FindJob::spawn(query, repaint));
            }
            Err(message) => {
                find.error = Some(message);
            }
        }
    }

    /// F50.15: asks the running search to stop (the `Stop` button) - the
    /// status line shows `Stopping...` until `poll_find` sees the eventual
    /// `Finished(FindEnd::Stopped(..))`; the results found so far stay in
    /// the list. A no-op while no search is running.
    pub fn find_stop(&mut self) {
        let Some(find) = &mut self.find else {
            return;
        };
        let Some(job) = &find.job else {
            return;
        };
        job.stop();
        if let FindStatus::Running { stopping, .. } = &mut find.status {
            *stopping = true;
        }
    }

    /// F50.4: moves the results list's cursor, per `action`
    /// (`ui/keys.rs::FindAction`) - `ui/find_view.rs::show_window` calls
    /// this only while the list itself has focus, with `page_rows` taken
    /// from the list's own visible row count (`FindWindow::list_page_rows`,
    /// measured earlier the very same frame, once the list has actually
    /// been laid out once - unlike `AppState::page_rows`'s own one-frame
    /// lag for the main panels, `show_window` can afford to apply this
    /// move only after that frame's own `show_content` call, so there is
    /// no lag here). With no cursor yet, every action
    /// puts it on row 0 (F50.4: "With no cursor yet, any of these keys puts
    /// it on row 0"); otherwise Up/Down move one row, PageUp/PageDown move
    /// `page_rows` (at least one row, even if `page_rows` is 0 on an
    /// unmeasured first frame), and Home/End jump to the first/last row -
    /// every move clamped to the results list's own bounds, with no
    /// wrap-around (`PanelState::move_cursor`'s own F1.8 shape). Also sets
    /// `scroll_to_cursor` so the list scrolls to keep it visible
    /// (`ui/find_view.rs`'s own doc comment on that field). A no-op on an
    /// empty list (clears `cursor` back to `None`, since there is nothing to
    /// put a cursor on). `Enter`/`Close` never reach here - `show_window`
    /// handles those itself - so they are a no-op if they ever did.
    pub fn find_move_cursor(&mut self, action: FindAction, page_rows: usize) {
        let Some(find) = &mut self.find else {
            return;
        };
        if find.results.is_empty() {
            find.cursor = None;
            return;
        }
        let max = find.results.len() - 1;
        let page = page_rows.max(1);
        let new_cursor = match find.cursor {
            None => 0,
            Some(cursor) => match action {
                FindAction::Up => cursor.saturating_sub(1),
                FindAction::Down => (cursor + 1).min(max),
                FindAction::PageUp => cursor.saturating_sub(page),
                FindAction::PageDown => cursor.saturating_add(page).min(max),
                FindAction::Home => 0,
                FindAction::End => max,
                FindAction::Enter | FindAction::Close => return,
            },
        };
        find.cursor = Some(new_cursor);
        find.scroll_to_cursor = true;
    }

    /// Drains the running job, if any, and applies its messages in order
    /// (F50.14/F50.15): `Found` appends to `results`, `Progress` updates
    /// the running stats/current folder, and `Finished` ends the search
    /// (`FindStatus::Ended`) and drops the job. A disconnect with no
    /// `Finished` message (the worker thread panicked) ends it as
    /// `FindStatus::Crashed`, with the last stats `Progress` reported,
    /// instead. `ui/mod.rs` calls this every frame while `find` is `Some`,
    /// before `find_view::show_window`.
    pub fn poll_find(&mut self) {
        let Some(find) = &mut self.find else {
            return;
        };
        let Some(job) = &find.job else {
            return;
        };
        let (messages, disconnected) = job.drain();
        let mut ended = false;
        for msg in messages {
            match msg {
                FindMsg::Found(items) => find.results.extend(items),
                FindMsg::Progress { stats, current } => {
                    if let FindStatus::Running {
                        stats: s,
                        current: c,
                        ..
                    } = &mut find.status
                    {
                        *s = stats;
                        *c = current;
                    }
                }
                FindMsg::Finished(end) => {
                    find.status = FindStatus::Ended(end);
                    ended = true;
                }
            }
        }
        if ended {
            find.job = None;
        } else if disconnected {
            let stats = match &find.status {
                FindStatus::Running { stats, .. } => *stats,
                _ => FindStats::default(),
            };
            find.status = FindStatus::Crashed(stats);
            find.job = None;
        }
    }

    /// F50.16: Go to (Enter or a double-click on a result). Sets
    /// `main_focus_request` first, unconditionally, so the main window
    /// comes to the front regardless of what follows - including when a
    /// modal dialog is open there (F50.16: "nothing happens except that the
    /// main window is brought to the front, so the user sees the dialog").
    /// Otherwise runs the same preamble `dispatch` does
    /// (`end_sweep_and_close_popups`: ends a Shift sweep, closes the quick
    /// search and the three popups, and cancels the path field's edit mode)
    /// and navigates the active panel to `results[index]`'s folder, with
    /// the cursor on its name (`Landing::Focus`, F1.10) - through the same
    /// routing `open_typed_path` uses for a typed path
    /// (`open_path_with_landing`). `index` out of range, or `find` itself
    /// `None` (neither reachable from the window's own UI), is a silent
    /// no-op past the focus request. A navigation failure (F1.11) shows
    /// `Dialog::Error`; a deleted item is `open_path_with_landing`'s/
    /// `navigate`'s own miss rule (the folder, with the cursor on row 0).
    pub fn find_go_to(&mut self, index: usize) {
        self.main_focus_request = true;
        if self.dialog.is_some() {
            return;
        }
        self.end_sweep_and_close_popups(&Command::FindFiles);
        let Some(item) = self
            .find
            .as_ref()
            .and_then(|find| find.results.get(index).cloned())
        else {
            return;
        };
        let side = self.active;
        if let Err(message) =
            self.open_path_with_landing(side, &item.folder, Landing::Focus(item.name.clone()))
        {
            self.show_error(message);
        }
    }

    /// F36.4 (T131): closes exactly one viewer window - `ui/viewer_view.rs::
    /// show_windows` calls this, outside its own per-viewer closure, for Esc,
    /// the native close button or Alt+F4 on that window. Removes only the
    /// `Viewer` with this `id`; every other open viewer (including another
    /// one on the same file, F36.4) is untouched.
    ///
    /// F42.8 (T212): now takes the `Viewer` out (rather than just dropping
    /// it in place via `retain`) so its `embed`, when `Some`, can be given
    /// back to `self.app_host` via [`EmbedSession::release`] before it is
    /// dropped - restoring the embedded application's window and asking it
    /// to close, never killing it. Every other state (including `None`)
    /// simply drops whatever `embed` is holding, exactly as `retain` used
    /// to. Dropping the `Viewer` itself drops its `FileSource`, which drops
    /// its open file handle - there is nothing else to clean up (F36.4:
    /// "Nothing else changes: not the main window, the other viewers, the
    /// panels, dialogs or jobs").
    pub fn close_viewer(&mut self, id: u64) {
        let Some(pos) = self.viewers.iter().position(|viewer| viewer.id == id) else {
            return;
        };
        let viewer = self.viewers.remove(pos);
        if let Some(embed) = viewer.embed {
            embed.release(&*self.app_host);
        }
    }

    /// F42.2 (T212): builds `Viewer::embed` for a freshly opened viewer when
    /// every F42.2 condition holds, judged by `shown`'s own file name - an
    /// archive member or a remote file is judged by its own name, not the
    /// temporary copy's path (F40.8/F41.13). `file` is the real path the
    /// external application is actually launched on, which differs from
    /// `shown` for exactly those two cases. The `Viewer` setting being empty
    /// (F42.2 condition 1) is not checked here - both callers already only
    /// reach this when it is, the same precondition `open_internal_viewer`/
    /// `open_internal_viewer_shown` always had.
    ///
    /// Review round 1 (MINOR 3): uses [`display_file_name`] - the same
    /// helper T202 added for exactly this (a remote `shown` is a URL, not a
    /// Windows path) - not `Path::file_name()` directly. `Path::file_name()`
    /// mis-parses a POSIX remote name that happens to contain a literal
    /// backslash (truncating it, so every F42.4/F42.5/F42.7/Q235 message
    /// would show the wrong name) and gives `None` outright for one ending
    /// in `..` (so that file could never embed at all) - exactly the two
    /// cases `display_file_name` exists to get right.
    fn maybe_start_embed(&self, file: &Path, shown: &Path, now: Instant) -> Option<EmbedSession> {
        if !self.settings.programs.embed_external_viewers {
            return None;
        }
        if !self.app_host.supported() {
            return None;
        }
        let name = display_file_name(shown)?;
        if !is_embeddable_name(&name) {
            return None;
        }
        Some(EmbedSession::new(file.to_path_buf(), name, now))
    }

    /// F36.1/F36.3 (T131): opens one more independent viewer window on
    /// `path`, called by `open_cursor_file` right before the F22.3
    /// program-file check, when the `Viewer` setting is empty. On success,
    /// pushes the new `Viewer` (F36.4: always one more, even for a file
    /// already open in another viewer) with the next never-reused id; on
    /// `Err`, shows F36.3's `Cannot open "<path>": <reason>` and opens no
    /// viewer - so, per F42.2, that error always comes before any embedded-
    /// viewer launch could even be considered.
    ///
    /// F42.2 (T212): on success, also starts embedded mode
    /// (`maybe_start_embed`) when every F42.2 condition holds, judged by
    /// `path`'s own name (there is no separate "shown" name for a plain
    /// local file).
    fn open_internal_viewer(&mut self, path: PathBuf) {
        let id = self.next_viewer_id;
        self.next_viewer_id += 1;
        match Viewer::open(id, path.clone()) {
            Ok(mut viewer) => {
                viewer.embed = self.maybe_start_embed(&path, &path, Instant::now());
                self.viewers.push(viewer);
            }
            Err(e) => self.show_error(format!("Cannot open \"{}\": {e}", path.display())),
        }
    }

    /// T186's own counterpart to [`AppState::open_internal_viewer`] (F40.8):
    /// opens the built-in viewer on `file` (an archive member's freshly
    /// extracted temporary copy, or F41.13's downloaded remote copy), with
    /// `shown` (the member's own archive path, or the remote file's own URL)
    /// recorded separately via `Viewer::open_shown` (Q178's title format,
    /// `ui/viewer_view.rs::viewer_title`). On the (practically unreachable,
    /// since `file` was just written successfully) `Err` case, shows
    /// `Cannot open "<shown>": <reason>`, consistently with every other
    /// F40.8/F41.13 error - never the real temporary path, which would be
    /// meaningless to the user. Also still comes before any embedded-viewer
    /// launch (F42.2), since that only happens below, in the `Ok` arm.
    ///
    /// F42.2 (T212): on success, also starts embedded mode
    /// (`maybe_start_embed`) when every F42.2 condition holds, judged by
    /// `shown`'s own name - the member's or remote file's own name, not the
    /// temporary copy's.
    fn open_internal_viewer_shown(&mut self, file: PathBuf, shown: PathBuf) {
        let id = self.next_viewer_id;
        self.next_viewer_id += 1;
        match Viewer::open_shown(id, file.clone(), shown.clone()) {
            Ok(mut viewer) => {
                viewer.embed = self.maybe_start_embed(&file, &shown, Instant::now());
                self.viewers.push(viewer);
            }
            Err(e) => self.show_error(format!(
                "Cannot open \"{}\": {e}",
                self.display_path(&shown)
            )),
        }
    }

    /// F42 (T212, 5.22 "Launching"): the UI reports the viewer's own native
    /// window (or that it has none/gave up, `w: None`) for the viewer `
    /// viewer_id`'s `embed` session - a no-op when that viewer no longer
    /// exists, has no `embed` session, or `EmbedSession::set_host_window`
    /// says there is nothing to launch yet (already past `WaitingForHost`,
    /// a late or duplicate report, 5.22's own rule). Otherwise spawns the
    /// background thread that actually calls `host.launch` (the only
    /// blocking method on [`ExternalAppHost`], 5.22: "the app only ever
    /// calls on a background thread"), with `cwd` the file's own folder; the
    /// thread sends `(viewer_id, result)` on `embed_tx` and calls `repaint`
    /// once done, mirroring `start_edit_watch`'s own shape.
    ///
    /// Two failure modes that are not an `ExternalAppHost::launch` `Err`
    /// (review round 1, MAJOR 1) must still leave the session reaching a
    /// final state, never stuck at `Launching` forever showing "Opening...
    /// " with nothing to ever clear it:
    /// - a panic inside `host.launch` itself (a real risk once T214's
    ///   FFI-heavy `Win32AppHost` lands) is caught with `catch_unwind`,
    ///   mirroring `jobs.rs`'s own "a panic inside a job executor must not
    ///   leave it stuck running" rule, and reported as an ordinary
    ///   `HostError::Other` result sent on `embed_tx` exactly as a real
    ///   `Err` would be;
    /// - the OS failing to create the thread at all (`Builder::spawn`'s own
    ///   `Err`, vanishingly rare but possible) never even starts the
    ///   closure above, so there is nothing left to send on `embed_tx` at
    ///   all - this calls `on_launched` directly, synchronously, with the
    ///   failure, so the session still reaches `Failed` right away.
    pub fn embed_host_window(&mut self, viewer_id: u64, w: Option<HostWindow>, now: Instant) {
        let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == viewer_id) else {
            return;
        };
        let Some(embed) = viewer.embed.as_mut() else {
            return;
        };
        if !embed.set_host_window(w, now) {
            return;
        }
        let file = embed.file.clone();
        let cwd = file
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| file.clone());
        let host = self.app_host.clone();
        let tx = self.embed_tx.clone();
        let repaint = self.repaint.clone();
        let spawned = std::thread::Builder::new()
            .name("embed-launch".to_string())
            .spawn(move || {
                let result = panic::catch_unwind(AssertUnwindSafe(|| host.launch(&file, &cwd)))
                    .unwrap_or_else(|_| {
                        Err(HostError::Other(
                            "the launch failed unexpectedly".to_string(),
                        ))
                    });
                let _ = tx.send((viewer_id, result));
                repaint();
            });
        if let Err(e) = spawned {
            if let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == viewer_id) {
                if let Some(embed) = viewer.embed.as_mut() {
                    embed.on_launched(Err(HostError::Launch(e.to_string())), &*self.app_host, now);
                }
            }
        }
    }

    /// F42 (T212, 5.22 "poll_embeds"): drains `embed_rx` - every background
    /// launch result since the last call - then runs one non-blocking
    /// `EmbedSession::poll` pass for every viewer that still has one. Called
    /// once per frame, independently of `poll_net`/any open dialog: an
    /// embedded viewer's own progress has nothing to do with panel
    /// navigation (unlike `poll_edit_watches`, which `poll_net` does drive,
    /// this is `ui/viewer_view.rs`'s (T213) own call to make - T212 only
    /// wires the method itself up).
    ///
    /// A result whose `viewer_id` no longer matches any open `Viewer` (it
    /// was closed while the launch was still running) is dropped here
    /// without ever calling anything on `self.app_host` - the `LaunchedApp`
    /// the result carries (and, once T214 gives it a real process handle,
    /// whatever that handle owns) is simply dropped at the end of this loop
    /// iteration, exactly as "closing a viewer that is still at 'Opening...'
    /// never touches the application" (F42.8) requires: if its window ever
    /// does appear later, it stays an ordinary, separate window, never
    /// reparented. A viewer whose `embed` is `None` (every viewer that never
    /// started embedding at all) is likewise just skipped.
    pub fn poll_embeds(&mut self, now: Instant) {
        while let Ok((id, result)) = self.embed_rx.try_recv() {
            let Some(viewer) = self.viewers.iter_mut().find(|v| v.id == id) else {
                continue;
            };
            if let Some(embed) = viewer.embed.as_mut() {
                embed.on_launched(result, &*self.app_host, now);
            }
        }
        for viewer in &mut self.viewers {
            if let Some(embed) = viewer.embed.as_mut() {
                embed.poll(&*self.app_host, now);
            }
        }
    }

    /// F42.8 (T212): releases every currently embedded viewer's application
    /// back to its own window - called once, on the frame the main window's
    /// close is actually approved (`ui/mod.rs`, T213), before
    /// `disconnect_all` and `ViewportCommand::Close`, within the F23.10 exit
    /// budget. Takes (`Option::take`) each viewer's `embed`, so a `Viewer`
    /// whose session was already `Fallback`/`Closed`/`Failed` (nothing to
    /// give back) or had no `embed` at all is untouched; only `Embedded`
    /// actually calls `self.app_host.release` (`EmbedSession::release`'s own
    /// rule). `release` itself posts its restore/`WM_CLOSE` asynchronously
    /// and does not wait, so this method never blocks.
    pub fn release_all_embeds(&mut self) {
        for viewer in &mut self.viewers {
            if let Some(embed) = viewer.embed.take() {
                embed.release(&*self.app_host);
            }
        }
    }

    /// F37.3 (T155): closes exactly one compare window - `ui/compare_view.rs::
    /// show_windows` calls this, outside its own per-compare closure, for
    /// Esc, the native close button or Alt+F4 on that window. Removes only
    /// the `Compare` with this `id`; every other open compare window
    /// (including another one on the same pair of files, F37.1) is
    /// untouched. Dropping the `Compare` drops its two render `FileSource`s
    /// and, if still running, its `Job`(s) - whose own `Drop` sets the
    /// cancel flag (Q187) - so there is nothing else to clean up, mirroring
    /// `close_viewer`.
    pub fn close_compare(&mut self, id: u64) {
        self.compares.retain(|compare| compare.id != id);
    }

    /// F43.1/T216: `Command::Compare`'s dispatch arm. First computes the
    /// active panel's marked files (`PanelState::marked_files`, Q243/Q244);
    /// with 2 or more, it runs **marked mode** (F43.1-F43.2): the active
    /// panel's archive refusal, then its remote refusal (F41.15/T202), then
    /// `open_compare_pair` on the first two - the inactive panel is never
    /// read. Otherwise (0 or 1 marked files, Q245) it runs today's
    /// F37.1/F37.2 **cursor mode** unchanged: the left panel's cursor file
    /// against the right panel's, in that order, whichever panel is active
    /// (Q180), then `open_compare_pair`.
    fn open_compare(&mut self) {
        let marked = self.active_panel().marked_files();
        if marked.len() >= 2 {
            // F40.10 (T185): the active panel being inside an archive is
            // refused before the existence checks, same as cursor mode.
            if self.active_panel().archive.is_some() {
                self.show_error(COMPARE_IN_ARCHIVE_ERROR.to_string());
                return;
            }
            // F41.15/T202 (F43.2 step 2): the active panel being remote is
            // refused the same way, next to the archive check above - the
            // inactive panel is never consulted in marked mode (Q243).
            if self.active_panel().remote.is_some() {
                self.show_error(COMPARE_REMOTE_ERROR.to_string());
                return;
            }
            let mut marked = marked.into_iter();
            if let (Some(first), Some(second)) = (marked.next(), marked.next()) {
                self.open_compare_pair(first, second);
            }
            return;
        }

        let left_path = match self.compare_cursor_path(Side::Left) {
            Ok(path) => path,
            Err(()) => {
                self.show_error(COMPARE_CURSOR_ERROR.to_string());
                return;
            }
        };
        let right_path = match self.compare_cursor_path(Side::Right) {
            Ok(path) => path,
            Err(()) => {
                self.show_error(COMPARE_CURSOR_ERROR.to_string());
                return;
            }
        };
        // F40.10 (T185): either side's cursor being on a member file (both
        // `compare_cursor_path` calls above already require the cursor to
        // be on a file, real or archived) is refused before the real-
        // filesystem existence checks below, which would otherwise just
        // report a confusing "does not exist" for a member's own (never
        // real) path.
        if self.side_panel(Side::Left).archive.is_some()
            || self.side_panel(Side::Right).archive.is_some()
        {
            self.show_error(COMPARE_IN_ARCHIVE_ERROR.to_string());
            return;
        }
        // F41.15/T202: "a cursor file in a remote panel on either side" is
        // refused the same way, next to the archive check above.
        if self.side_panel(Side::Left).remote.is_some()
            || self.side_panel(Side::Right).remote.is_some()
        {
            self.show_error(COMPARE_REMOTE_ERROR.to_string());
            return;
        }
        self.open_compare_pair(left_path, right_path);
    }

    /// F37.2/F43.2's shared tail (T216): the first path existing, then the
    /// second, then `Compare::open` (which opens the first then the second
    /// for reading) - the first failure wins, and no compare window opens
    /// for any of them. `first` goes in the compare window's left pane,
    /// `second` in its right pane (F37.1/F43.1), regardless of which mode
    /// picked them.
    fn open_compare_pair(&mut self, first: PathBuf, second: PathBuf) {
        if !first.is_file() {
            self.show_error(format!("The file \"{}\" does not exist.", first.display()));
            return;
        }
        if !second.is_file() {
            self.show_error(format!("The file \"{}\" does not exist.", second.display()));
            return;
        }

        let id = self.next_compare_id;
        self.next_compare_id += 1;
        match Compare::open(id, first, second, self.repaint.clone()) {
            Ok(compare) => self.compares.push(compare),
            Err((path, e)) => self.show_error(format!("Cannot open \"{}\": {e}", path.display())),
        }
    }

    /// F37.2's first check, for one side: `side`'s panel shows a server's
    /// share list (F23.14), or its cursor entry is missing (an empty panel)
    /// or is not `EntryKind::File` (a directory or `[..]`). Marks are
    /// ignored (Q180), like `open_cursor_file`'s own cursor-only read. `Err`
    /// carries nothing - both failures share one message (F37.2) - `Ok`
    /// carries the cursor file's full path, not yet checked for existence or
    /// openability (`open_compare`'s own later steps).
    fn compare_cursor_path(&self, side: Side) -> Result<PathBuf, ()> {
        if self.share_list_server(side).is_some() {
            return Err(());
        }
        let panel = self.side_panel(side);
        let entry = panel.entries.get(panel.cursor).ok_or(())?;
        if entry.kind != EntryKind::File {
            return Err(());
        }
        // T184 review MAJOR: `child_path`, not a bare `Path::join` - see
        // `PanelState::targets`'s own doc comment.
        Ok(panel.child_path(&entry.name))
    }

    /// F17.1: whether an **operation is in progress** - a job is running
    /// (including one currently blocked at a conflict prompt, F3.8: `running`
    /// stays `Some` while `ops.conflict` is too, since only `Started`/
    /// `Finished` ever touch `running`) or at least one job is queued behind
    /// it. Read once, by `on_close_requested`, at the moment a close is
    /// requested (F17.9) - never re-read afterward for a
    /// `Dialog::ConfirmExit` that is already open.
    pub fn has_work_in_progress(&self) -> bool {
        self.ops.running.is_some() || self.ops.conflict.is_some() || !self.ops.queued.is_empty()
    }

    /// DESIGN.md 5.4 "Close handling" steps 1-2 (F17.1-F17.4, F17.8):
    /// `ui/mod.rs::frame` (`App::ui`) calls this in pass 0 of the root
    /// viewport whenever `ctx.input(|i| i.viewport().close_requested())` is
    /// true that pass, and `ui/mod.rs::CommanderApp::handle_close_while_
    /// minimized` (`App::logic`, T115/Finding 24) calls it too whenever the
    /// root viewport is not visible (minimized or occluded) and a close was
    /// requested. eframe always calls `App::logic` immediately before
    /// `App::ui` within the same pass, so **this function must stay
    /// idempotent within a single pass**: if a visible child viewport (the
    /// Settings or Queue window) keeps a pass alive while the root itself is
    /// not visible, both call sites can run for the very same close request
    /// in that one pass. This function never calls `disconnect_all` itself -
    /// each call site's own `approved_at_frame_start` snapshot (read fresh
    /// right before calling this, *after* the other call site may already
    /// have run this same pass) plus `disconnect_all`'s own idempotency
    /// (it early-returns once `mounts.take_owned()` is already empty) are
    /// what keep a second call in the same pass from disconnecting twice -
    /// see each call site's own doc comment. What the guards below
    /// (`exit_approved` and "a `Dialog::ConfirmExit` is already open") make
    /// a no-op instead is a second, redundant *dialog swap* - without the
    /// "already open" guard specifically, a second call this pass would
    /// `replace_dialog` a fresh, default `Dialog::ConfirmExit` over one
    /// already open, silently resetting a ticked "Don't ask again" (F17.6)
    /// back to unticked. Do not remove either guard on the assumption only
    /// one call site ever runs per pass.
    ///
    /// - Already approved (`exit_approved`, e.g. a previous frame's Yes, or a
    ///   previous close request that needed no dialog at all): `Close` at
    ///   once, letting eframe finish closing the window.
    /// - `Dialog::ConfirmExit` is already open: F17.8's "A close request
    ///   while the confirmation is already open changes nothing" - `Wait`,
    ///   with the dialog untouched.
    /// - An operation is in progress (F17.1): F17.8 drops whatever *other*
    ///   modal dialog might currently be open, the same way Esc would (no
    ///   side effects - `MkDir`'s typed text, a `Transfer`'s target field,
    ///   ... are simply discarded, nothing is created/moved/deleted) - via
    ///   `replace_dialog` rather than routing through `cancel_dialog` (which
    ///   would also, wrongly, pop a queued F10.6 error into the slot this is
    ///   about to fill) - and opens F17.2's always-ask dialog. `Wait`.
    ///
    /// 4th T109 fix round (F32): both swaps below go through `replace_
    /// dialog`, so `pending_dialog_enter` can never survive into the
    /// `Dialog::ConfirmExit` this leaves open - but that alone is not the
    /// whole fix for a dialog this is replacing: see `ui/mod.rs::frame`'s
    /// `discard_stale_dialog_buttons_on_swap`, called right after this
    /// function, for the other half (the stale `dialogs::DialogButtons`
    /// entry `ctx.data` still holds for whatever was open before).
    /// - Otherwise, `settings.general.confirm_exit` (F17.6) decides between
    ///   F17.3's dialog (`Wait`) and closing at once with no dialog at all
    ///   (F17.4: `exit_approved = true`, `Close`).
    pub fn on_close_requested(&mut self) -> CloseDecision {
        if self.exit_approved {
            return CloseDecision::Close;
        }
        if matches!(self.dialog, Some(Dialog::ConfirmExit { .. })) {
            return CloseDecision::Wait;
        }
        if self.has_work_in_progress() {
            self.replace_dialog(Dialog::ConfirmExit {
                in_progress: true,
                dont_ask: false,
            });
            return CloseDecision::Wait;
        }
        if self.settings.general.confirm_exit {
            self.replace_dialog(Dialog::ConfirmExit {
                in_progress: false,
                dont_ask: false,
            });
            return CloseDecision::Wait;
        }
        self.exit_approved = true;
        // See the matching note on `Dialog::ConfirmExit`'s Yes handling
        // above: 5.23 explicitly sets `key_help_window = false` here too,
        // for T219 specifically - it is not a general "every child window
        // closes on exit" rule (Queue's and Settings' own windows do not).
        self.key_help_window = false;
        // F50.2: see the matching note on the `ConfirmExit` Yes handling
        // above - a running search is stopped silently, never waited on.
        self.find = None;
        CloseDecision::Close
    }

    /// Cancels job `id` (F3.6's Cancel button, and F3.8's "Cancel job" at a
    /// conflict prompt): delegates to `jobs::JobQueue::cancel`, which both
    /// flips the job's cancel flag and, if it's currently blocked on a
    /// conflict answer, wakes it with `ConflictChoice::Cancel` - so this one
    /// call covers both strip buttons.
    ///
    /// Also clears `ops.conflict` if it currently belongs to `id`: answering
    /// a conflict via "Cancel job" would otherwise leave the stale prompt
    /// showing in the strip until a *later* `Conflict`/`Finished` event
    /// happened to reset it (same reasoning as `answer_conflict` below).
    ///
    /// `jobs::JobQueue::cancel` returns `true` only when `id` was still
    /// queued (never started), in which case no `Started`/`Finished` event
    /// will ever arrive for it - so its entry is removed from `ops.queued`
    /// here directly. Checking that return value (rather than just removing
    /// `id` from `ops.queued` unconditionally) avoids a race with a
    /// `Started` event for the same id already sitting in the channel: if
    /// the job had *already* started by the time `cancel` ran, `cancel`
    /// returns `false` and `ops.queued` is left alone for `on_job_event`'s
    /// `Started` handling to deal with as usual.
    pub fn cancel_job(&mut self, id: JobId) {
        if self.ops.conflict.as_ref().is_some_and(|c| c.id == id) {
            self.ops.conflict = None;
        }
        if self.jobs.cancel(id) {
            self.ops.queued.retain(|(qid, _)| *qid != id);
        }
    }

    /// Answers a pending conflict prompt (F3.8: Overwrite / Skip / Overwrite
    /// all / Skip all). "Cancel job" goes through `cancel_job` instead (see
    /// its doc comment for why).
    ///
    /// Also clears `ops.conflict` if it currently belongs to `id`, so the
    /// strip's "<dest> already exists" prompt and its buttons disappear as
    /// soon as the user answers, rather than staying visible (stale) for
    /// the rest of the job until a later `Conflict`/`Finished` event resets
    /// it. The job itself keeps running (or shows a fresh conflict prompt of
    /// its own later) - only this now-answered prompt goes away.
    pub fn answer_conflict(&mut self, id: JobId, choice: ConflictChoice) {
        if self.ops.conflict.as_ref().is_some_and(|c| c.id == id) {
            self.ops.conflict = None;
        }
        self.jobs.answer_conflict(id, choice);
    }

    /// Dismisses the currently shown finished-job summary (F3.10: the
    /// errored variant "stays until dismissed"). A no-op if none is
    /// showing.
    pub fn dismiss_finished_summary(&mut self) {
        self.ops.finished = None;
    }

    /// Applies every [`JobEvent`] from one `jobs.poll()` batch, in order,
    /// updating `self.ops` for `ui/ops_strip.rs` to render (F3.6/F3.8/
    /// F3.10). On `JobEvent::Finished`, both panels refresh (F3.11/F1.16)
    /// and the marks on the sources this job actually completed
    /// successfully are cleared - a source that failed or was skipped stays
    /// marked, so it's easy to see and retry.
    pub fn on_job_events(&mut self, events: Vec<JobEvent>) {
        for event in events {
            self.on_job_event(event);
        }
    }

    fn on_job_event(&mut self, event: JobEvent) {
        match event {
            JobEvent::Started(id) => {
                let meta = self
                    .ops
                    .queued
                    .iter()
                    .position(|(qid, _)| *qid == id)
                    .map(|pos| self.ops.queued.remove(pos).1)
                    .unwrap_or(JobMeta {
                        // Falls back to a zero-item Copy placeholder rather
                        // than dropping the event, for a job started without
                        // going through `submit_job` (e.g. a test, or a
                        // caller that used `self.jobs.submit` directly) -
                        // the strip still shows *something* running instead
                        // of silently showing nothing.
                        kind: OpKind::Copy,
                        sources: Vec::new(),
                        destination: None,
                    });
                self.ops.running = Some(RunningJob {
                    id,
                    meta,
                    progress: None,
                });
            }
            JobEvent::Progress(id, progress) => {
                if let Some(running) = &mut self.ops.running {
                    if running.id == id {
                        running.progress = Some(progress);
                    }
                }
            }
            JobEvent::Conflict(id, dest) => {
                self.ops.conflict = Some(PendingConflict { id, dest });
            }
            JobEvent::Finished(id, outcome) => {
                self.ops.conflict = None;
                let kind = match &self.ops.running {
                    Some(running) if running.id == id => running.meta.kind,
                    _ => OpKind::Copy,
                };
                if self.ops.running.as_ref().is_some_and(|r| r.id == id) {
                    self.ops.running = None;
                }

                // F1.16 (via F3.11): only sources this job actually
                // completed have their marks cleared. A refresh below
                // already drops marks on names that no longer exist (a
                // moved/deleted source), but a *copy*'s source stays listed
                // in its own panel, so it needs to be unmarked explicitly
                // here. Matched by parent directory (not just name) so a
                // same-named item marked in the *other* panel isn't
                // accidentally unmarked too.
                for path in &outcome.completed {
                    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                        if path.parent() == Some(self.left.path.as_path()) {
                            self.left.clear_mark(name);
                        }
                        if path.parent() == Some(self.right.path.as_path()) {
                            self.right.clear_mark(name);
                        }
                    }
                }

                // F3.11: both panels refresh when a job ends, regardless of
                // outcome (success, error or cancel). A network panel's
                // refresh runs in the background (F23.9).
                let _ = self.refresh_side(Side::Left, None);
                let _ = self.refresh_side(Side::Right, None);

                self.ops.finished = Some(FinishedSummary {
                    kind,
                    outcome,
                    finished_at: Instant::now(),
                });
            }
        }
    }
}

/// Which F22 key opened a file: F3 (`View`, the `viewer` setting) or F4
/// (`Edit`, the `editor` setting). Private to `open_cursor_file`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenKey {
    View,
    Edit,
}

/// F22.3/F23.12 (later pass T73): off Windows, a file with no extension at
/// all is still a "program" `open_cursor_file` must not hand to F4 if its
/// execute permission bit is set - `launch::is_program_file` alone never
/// catches this, since it only ever looks at an extension. Always `false` on
/// Windows, which has no such bit and where `name`'s extension (or lack of
/// one) is already fully covered by `is_program_file`.
#[cfg(unix)]
fn is_extensionless_unix_executable(path: &Path, name: &str) -> bool {
    Path::new(name).extension().is_none()
        && path
            .metadata()
            .map(|metadata| launch::is_unix_executable(&metadata))
            .unwrap_or(false)
}

#[cfg(not(unix))]
fn is_extensionless_unix_executable(_path: &Path, _name: &str) -> bool {
    false
}

/// Whether `cmd` is one of the `Command::QuickSearch*` variants - `dispatch`'s
/// own DESIGN.md section 5.2 dispatch-order rule (F8.11): every other command
/// closes an open search first. A free function (rather than an inline
/// `matches!` in `dispatch` itself) so the exact list of exempted variants is
/// named in one place, next to `Command`'s own doc comments for them.
fn is_quick_search_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::QuickSearchType(_)
            | Command::QuickSearchBackspace
            | Command::QuickSearchNext
            | Command::QuickSearchPrev
            | Command::QuickSearchClose
    )
}

/// Whether `cmd` is one of the `Command::DriveMenu*` variants (F20), so
/// `dispatch` knows which commands leave an open drive menu alone (5.8
/// "Dispatch": every other command closes it first).
fn is_drive_menu_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::DriveMenu(_)
            | Command::DriveMenuUp
            | Command::DriveMenuDown
            | Command::DriveMenuHome
            | Command::DriveMenuEnd
            | Command::DriveMenuChoose
            | Command::DriveMenuClose
            | Command::DriveMenuLetter(_)
    )
}

/// Whether `cmd` is one of the `Command::Bookmark*` variants (F24), so
/// `dispatch` knows which commands leave an open bookmark popup alone (5.10
/// "Dispatch": every other command closes it first) - the popup's own
/// version of [`is_drive_menu_command`].
fn is_bookmark_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::BookmarkMenu
            | Command::BookmarkUp
            | Command::BookmarkDown
            | Command::BookmarkHome
            | Command::BookmarkEnd
            | Command::BookmarkJump
            | Command::BookmarkClose
            | Command::BookmarkAdd
            | Command::BookmarkRemove
            | Command::BookmarkMoveUp
            | Command::BookmarkMoveDown
            | Command::BookmarkTogglePassword
    )
}

/// Whether `cmd` is one of the `Command::History*` variants (F30), so
/// `dispatch` knows which commands leave an open history popup alone (5.17
/// "Dispatch": every other command closes it first) - the popup's own
/// version of [`is_drive_menu_command`]/[`is_bookmark_command`].
fn is_history_command(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::HistoryMenu
            | Command::HistoryOlder
            | Command::HistoryNewer
            | Command::HistoryChoose
            | Command::HistoryClose
    )
}

/// Whether `cmd` is one of the commands F23.14 "Working in the share list"
/// (T81) says do nothing at all while the active panel shows a share list:
/// marking, `MkDir` (F7), `Copy`/`Move` (F5/F6), `Delete` (F8), `View`/
/// `Edit` (F3/F4), - F45.2 step 1 - `Pack` (Alt+F5), and - F49.2 - `MarkGroup`/
/// `UnmarkGroup` (Num+/Num-). `GoUp`/`GoRoot` are not here - they already do
/// nothing in a share list through `floor` (F23.4) - and neither is `Enter`,
/// which `enter_row` handles itself.
fn is_blocked_in_share_list(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::ToggleMark
            | Command::ToggleMarkAndDown
            | Command::SelectUp
            | Command::SelectDown
            | Command::SelectPageUp
            | Command::SelectPageDown
            | Command::MkDir
            | Command::Copy
            | Command::Move
            | Command::Delete
            | Command::View
            | Command::Edit
            | Command::Pack
            | Command::MarkGroup
            | Command::UnmarkGroup
    )
}

/// Whether `cmd` is one of the commands F40.9 "Read-only: what is refused"
/// (T185) says show `read_only_message` and change nothing while the active
/// panel is inside an archive: `MkDir` (F7), `Move` (F6), `Delete` (F8),
/// `Edit` (F4), and - F45.2 step 2 - `Pack` (Alt+F5). `Copy` (F5) is not
/// here - it is the one write-ish command F40.7 explicitly allows inside an
/// archive - and neither is `View` (F3), which views a member's bytes
/// rather than writing anything.
fn is_blocked_in_archive(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::MkDir | Command::Move | Command::Delete | Command::Edit | Command::Pack
    )
}

/// The drive root (`C:\`) of `path`, as `ui/panel_view.rs`'s `drive_root`
/// computes it. Repeated here so this egui-free module does not depend on
/// `ui`.
fn drive_root_of(path: &Path) -> Option<PathBuf> {
    path.ancestors()
        .last()
        .filter(|p| p.has_root())
        .map(Path::to_path_buf)
}

/// The drive letter (uppercase) of a drive root such as `C:\`, or `None` for
/// anything else (a UNC path, for example).
fn drive_letter(path: &Path) -> Option<char> {
    let mut chars = path.to_str()?.chars();
    match (chars.next(), chars.next()) {
        (Some(letter), Some(':')) if letter.is_ascii_alphabetic() => {
            Some(letter.to_ascii_uppercase())
        }
        _ => None,
    }
}

/// Whether `Dialog::MkDir`'s OK button/Enter should be active for the
/// current text field contents (F2.4): anything other than empty or
/// whitespace-only. A free function (rather than a method on `Dialog`) so
/// both `AppState::confirm_dialog` (Enter/OK doing nothing) and
/// `ui/dialogs.rs` (greying out the OK button) share the exact same rule
/// without `ui/dialogs.rs` needing an `egui`-free `Dialog::MkDir` variant
/// binding of its own.
pub fn mkdir_ok_enabled(text: &str) -> bool {
    !text.trim().is_empty()
}

/// Whether `Dialog::Credentials`'s OK button/Enter should be active (F23.5:
/// "OK is disabled while the user name is blank") - the same "non-blank"
/// rule as [`mkdir_ok_enabled`], applied to the user name field. The
/// password field has no such rule: a blank password is a legitimate value
/// to try (some accounts have none).
pub fn credentials_ok_enabled(user: &str) -> bool {
    !user.trim().is_empty()
}

/// `Dialog::Credentials`'s prompt line: F23.5's `The share "\\srv\share"
/// refused access. Enter a user name and password for the server "srv".` for
/// `UncTarget::Path`, or F23.14's
/// `The server "\\srv" refused to list its shares. Enter a user name and
/// password for the server "srv".` for `UncTarget::Server`.
pub fn credentials_message(target: &UncTarget) -> String {
    match target {
        UncTarget::Path(unc) => format!(
            "The share \"\\\\{}\\{}\" refused access. Enter a user name and password for the server \"{}\".",
            unc.share.server, unc.share.share, unc.share.server,
        ),
        UncTarget::Server(server) => format!(
            "The server \"\\\\{server}\" refused to list its shares. Enter a user name and password for the server \"{server}\".",
        ),
    }
}

/// F23.14's F5/F6 text for a share list in the *other* panel (`shown` is
/// that panel's `display_path`, for example `\\srv`): `"\\srv" lists the
/// shares of a server and is not a folder. Open one of its shares first.`
pub fn not_a_folder_target_message(shown: &str) -> String {
    format!("\"{shown}\" lists the shares of a server and is not a folder. Open one of its shares first.")
}

/// F23.14's F21 working-folder fallback, for a panel that shows a share list
/// (`\\srv` is not a real folder): the `SystemRoot` environment variable, or
/// `C:\Windows` when it is not set or empty.
fn windows_folder() -> PathBuf {
    std::env::var_os("SystemRoot")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
}

/// The `EntryKind` of `sources`' one item, read from `panel`'s already-known
/// listing - never by asking the filesystem (5.9 "Display": `transfer_prefill`
/// "uses the cursor entry's `EntryKind` instead of `is_file()`, so it
/// touches no disk"). `None` whenever `sources` has more than one item, or
/// the single one can no longer be found in the listing (a stale cursor).
/// Shared by `Command::Copy`/`Command::Move` (for [`transfer_prefill`]) and
/// `Command::Delete` (for [`confirm_delete_message`]/
/// [`confirm_permanent_delete_message`]'s `is_directory`).
fn single_source_kind(panel: &PanelState, sources: &[PathBuf]) -> Option<EntryKind> {
    let [only] = sources else { return None };
    panel
        .entries
        .iter()
        .find(|entry| panel.child_path(&entry.name) == *only)
        .map(|entry| entry.kind)
}

/// `single_source_kind`'s own twin for F45/Q250's `default_archive_name`:
/// the sources' one panel `Entry` (never just its `EntryKind`) when there is
/// exactly one target, found the exact same way - `None` for more than one
/// target, or a single one that can no longer be found in the listing (a
/// stale cursor).
fn single_source_entry<'a>(panel: &'a PanelState, sources: &[PathBuf]) -> Option<&'a Entry> {
    let [only] = sources else { return None };
    panel
        .entries
        .iter()
        .find(|entry| panel.child_path(&entry.name) == *only)
}

/// `single_source_kind`'s remote parallel (review BLOCKER B4): `names`
/// is [`PanelState::target_names`]'s own result, the panel's real entry
/// names - never re-derived from a display `PathBuf`'s `file_name()`,
/// which mis-parses a literal `\` inside a Unix file name (or a name
/// ending in `..`) as a path component. `true` only for exactly one name
/// that is a directory in `panel`'s already-known listing.
fn single_name_is_dir(panel: &PanelState, names: &[String]) -> bool {
    match names {
        [name] => panel
            .entries
            .iter()
            .any(|e| e.name == *name && e.kind == EntryKind::Dir),
        _ => false,
    }
}

/// Review MINOR (round 2): the *display* name for `source`'s own last
/// component - `Path::file_name()` for a local path (unchanged), but a
/// plain `/`-split for a remote URL display path (`looks_like_url`), never
/// `Path::file_name()` there - that treats a literal `\` inside a POSIX
/// name (legal there, just a character - only `/` is ever a real
/// separator on a remote server, even for a name typed with a backslash in
/// it) as a path component, the same mis-parsing `PanelState::target_names`
/// avoids for the real operation (review BLOCKER B4). `transfer_prefill`/
/// `transfer_prompt`/`confirm_delete_message`/`confirm_permanent_delete_
/// message` use this for their own display text instead of calling
/// `Path::file_name()` directly, so a remote item's dialog text names it
/// correctly too - cosmetic only (the operation itself already used
/// `target_names()` since the B4 fix), but still what the user reads at
/// the exact moment they decide.
fn display_file_name(source: &Path) -> Option<String> {
    let text = source.to_string_lossy();
    if looks_like_url(&text) {
        text.rsplit('/').next().map(str::to_string)
    } else {
        source.file_name().map(|n| n.to_string_lossy().into_owned())
    }
}

/// F3.1's prefill rule for `Dialog::Transfer`'s editable target field
/// (shared with F4.1): one **file** as the (only) source -> `<other panel's
/// shown path><sep><file name>`; otherwise (several sources, or a single
/// directory) -> `<other panel's shown path>` with exactly one trailing
/// separator (not appended a second time if `other_display` already ends in
/// one, such as a drive root `C:\` or a share root `\\srv\share\`).
/// `other_display` is the other panel's *shown* path (F23.6's
/// `AppState::display_path`, a UNC path for a share), not its raw local/
/// mount path. `single_kind` is the single source's `EntryKind`
/// ([`single_source_kind`]), or `None` for several sources.
///
/// The separator appended is `\` when `other_display` is itself a UNC
/// display path, `/` when it is a remote URL display path (F41.9's own
/// worked example, `sftp://bob@srv/home/bob/docs/b.txt` - T200), and
/// `std::path::MAIN_SEPARATOR` otherwise (F23.12, T73: on Windows that is
/// `\`, the same character the UNC case above already uses; off Windows it
/// is `/`, so a local source still prefills with `/` even while a share -
/// still Windows-only, F23.12's "later pass" note - would display with `\`).
fn transfer_prefill(
    other_display: &str,
    sources: &[PathBuf],
    single_kind: Option<EntryKind>,
) -> String {
    let sep = if looks_like_unc(other_display) {
        '\\'
    } else if looks_like_url(other_display) {
        '/'
    } else {
        std::path::MAIN_SEPARATOR
    };
    if let [only] = sources {
        if single_kind == Some(EntryKind::File) {
            if let Some(name) = display_file_name(only) {
                let mut text = other_display.to_string();
                if !text.ends_with(sep) {
                    text.push(sep);
                }
                text.push_str(&name);
                return text;
            }
        }
    }
    let mut text = other_display.to_string();
    if !text.ends_with(sep) {
        text.push(sep);
    }
    text
}

/// `AppState::confirm_dialog`'s `Dialog::Transfer` result (T185, 5.20
/// "`confirm_dialog`"): either a real filesystem [`Destination`] (today's
/// behavior, unchanged - `copy_job`/`move_job` run on `sources`), or an
/// archive-sourced Copy (F40.7) whose `items` (one [`ExtractItem`] per
/// source, from [`ArchiveIndex::plan`]) and `index` go to
/// [`crate::archive::extract::extract_job`] instead of `copy_job`/`move_job`.
enum TransferTarget {
    Real(Destination),
    Archive {
        index: Arc<ArchiveIndex>,
        items: Vec<ExtractItem>,
        dest: Destination,
    },
}

/// 5.4 "Job metadata": `Destination::IntoDir(d)` is recorded as `d`,
/// `Destination::As(p)` as `p`. Shared by both [`TransferTarget`] arms of
/// `AppState::confirm_dialog`'s `Dialog::Transfer` handling.
fn destination_shown(dest: &Destination) -> PathBuf {
    match dest {
        Destination::IntoDir(d) => d.clone(),
        Destination::As(p) => p.clone(),
    }
}

/// [`AppState::map_transfer_target_remote_aware`]'s result (F41.9): either a
/// local/UNC target, handled completely unchanged by `map_transfer_target`/
/// `resolve_destination` below, or a server plus a still-unresolved
/// [`UrlPath`] (review MAJOR M1 - resolving a `Home`/`HomeRelative` one
/// needs a real network round trip, so it happens on the worker thread,
/// inside [`AppState::begin_transfer_check`]'s own `RemoteJob::CheckTarget`,
/// never here) - either way, nothing else can be decided before that
/// background stat finishes (Q227).
enum TransferMapped {
    Local(String),
    Remote {
        server: ServerKey,
        url_path: UrlPath,
        ends_with_sep: bool,
    },
}

/// [`AppState::apply_transfer_check`]'s result, the remote parallel of
/// [`TransferTarget::Real`]/[`Destination`] (F41.9's "What the target is" -
/// the same three cases [`resolve_destination_with`] already implements for
/// a local target, minus [`OpError::ParentMissing`]: nothing here
/// pre-checks the remote parent folder, so a missing one simply fails
/// later, as a per-file job error, the first time `create`/`mkdir` is
/// actually attempted).
enum RemoteDestKind {
    IntoDir(RemotePath),
    As(RemotePath),
}

/// F41.9's "What the target is" rules: `meta` is the already-checked stat
/// result (`None` = missing), in place of `resolve_destination_with`'s own
/// filesystem query.
/// - an existing folder -> [`RemoteDestKind::IntoDir`];
/// - `ends_with_sep` but the target isn't that existing folder ->
///   [`OpError::TargetDirMissing`] (checked before the "existing file" case
///   below, mirroring `resolve_destination_with`'s own rule 2);
/// - an existing file, with exactly one *file* source -> [`RemoteDestKind::As`]
///   (F3.8's conflict, resolved later - not a resolution failure);
/// - missing, with exactly one source -> [`RemoteDestKind::As`] (copy-as);
/// - anything else (several sources against a missing or existing-file
///   target, or a single *directory* source against an existing file) ->
///   [`OpError::TargetDirMissing`].
fn resolve_remote_destination(
    path: &RemotePath,
    meta: Option<&RemoteMeta>,
    ends_with_sep: bool,
    source_count: usize,
    single_source_is_dir: bool,
) -> Result<RemoteDestKind, OpError> {
    match meta {
        Some(m) if m.kind == RemoteKind::Dir => Ok(RemoteDestKind::IntoDir(path.clone())),
        _ if ends_with_sep => Err(OpError::TargetDirMissing),
        Some(_) => {
            if source_count == 1 && !single_source_is_dir {
                Ok(RemoteDestKind::As(path.clone()))
            } else {
                Err(OpError::TargetDirMissing)
            }
        }
        None => {
            if source_count == 1 {
                Ok(RemoteDestKind::As(path.clone()))
            } else {
                Err(OpError::TargetDirMissing)
            }
        }
    }
}

/// F41.9's archive-to-remote refusal: "a source in an archive panel copying
/// to a remote target is refused" - the extract job (F40.7) only ever
/// writes local files, so a remote target is never reachable from it.
pub fn archive_to_remote_message() -> String {
    "Archives can only be copied to a local folder or a share in this version.".to_string()
}

/// F41.12's failure texts for `RemoteJob::Mkdir`: `"name" already exists`
/// when the last part was already there, otherwise `Cannot create
/// "<shown>": <reason>`. `attempted` is the full path `start_remote_mkdir`
/// tried to create (`loc`'s folder plus every part of the typed name).
pub fn remote_mkdir_error_message(err: &RemoteError, attempted: &RemoteLoc) -> String {
    match err {
        RemoteError::Exists => {
            let name = attempted.path.file_name().unwrap_or_default();
            format!("\"{name}\" already exists")
        }
        other => format!(
            "Cannot create \"{}\": {}",
            attempted.shown(),
            other.reason()
        ),
    }
}

/// Review MINOR 2: `AppState::missing_session_message`'s text for a
/// server that *is* shown by a panel right now, even though its session
/// has been dropped (F41.16: a lost session reconnects lazily on the next
/// navigation or job) - [`not_open_message`]'s own "open it in a panel
/// first" would be actively wrong here, since the user's panel already
/// shows it.
fn remote_session_lost_message(server: &ServerKey) -> String {
    format!(
        "The connection to \"{}\" was lost. Navigate there again to reconnect, then retry.",
        server.address_with_user()
    )
}

/// `AppState::confirm_dialog`'s `Dialog::Transfer` step (5.9 "Display"):
/// maps the target field's text before it ever reaches
/// `ops::resolve_destination`.
///
/// - Text that is not UNC (the common case, a local path) is returned
///   unchanged.
/// - UNC text for a share that `mounts` has open is mapped to that share's
///   local path with [`Mounts::to_local`], keeping one trailing separator
///   when the typed text had one - `resolve_destination`'s own "a target
///   ending in a separator must already exist as a directory" rule depends
///   on that separator still being there after the mapping, since
///   `UncPath::rest` itself drops any trailing empty piece.
/// - UNC text for a share that is not open gives the F23.6 message
///   (`The share "\\srv\share" is not open. Open it in a panel first.`).
/// - Malformed UNC text gives [`parse_unc`]'s own F23.1 message.
///
/// Either error is meant to be shown exactly like a `resolve_destination`
/// failure (`Dialog::Transfer`'s `error` field, dialog stays open).
fn map_transfer_target(mounts: &Mounts, text: &str) -> Result<String, String> {
    if !looks_like_unc(text) {
        return Ok(text.to_string());
    }
    let unc = parse_unc(text)?;
    match mounts.to_local(&unc) {
        Some(local) => {
            let mut mapped = local.to_string_lossy().into_owned();
            if crate::net::ends_with_separator(text) && !mapped.ends_with(['\\', '/']) {
                mapped.push(std::path::MAIN_SEPARATOR);
            }
            Ok(mapped)
        }
        None => Err(format!(
            "The share \"{}\" is not open. Open it in a panel first.",
            unc.share.base_text()
        )),
    }
}

/// Whether `Dialog::Transfer`'s OK button/Enter should be active for the
/// current target field contents. DESIGN.md's F3.1 doesn't spell out a
/// specific rule beyond the field starting out prefilled and non-empty, so
/// this reuses [`mkdir_ok_enabled`]'s "non-blank" rule (F2.4) for
/// consistency - an empty/whitespace-only target can never resolve to a
/// usable destination anyway (`resolve_destination` would just fail on it).
pub fn transfer_ok_enabled(text: &str) -> bool {
    !text.trim().is_empty()
}

/// `Dialog::Transfer`'s modal title (F3.1: "Copy"; F4.1: "Move").
pub fn transfer_title(kind: OpKind) -> &'static str {
    match kind {
        OpKind::Copy => "Copy",
        OpKind::Move => "Move",
        OpKind::Delete => unreachable!("Dialog::Transfer is never built with OpKind::Delete"),
        OpKind::Pack => unreachable!("Dialog::Transfer is never built with OpKind::Pack"),
    }
}

/// `Dialog::Transfer`'s prompt line: `Copy "<name>" to` / `Rename/Move
/// "<name>" to` for a single source (F3.1/F4.1), or `Copy <N> item(s) to` /
/// `Move <N> item(s) to` for several. `<name>` is the source's full file
/// name (with extension - unlike the Name column's split, F1.4), matching
/// both reference dialogs (`copy.png`, `move.png`).
pub fn transfer_prompt(kind: OpKind, sources: &[PathBuf]) -> String {
    match sources {
        [only] => {
            let name = display_file_name(only).unwrap_or_default();
            match kind {
                OpKind::Copy => format!("Copy \"{name}\" to"),
                OpKind::Move => format!("Rename/Move \"{name}\" to"),
                OpKind::Delete => {
                    unreachable!("Dialog::Transfer is never built with OpKind::Delete")
                }
                OpKind::Pack => {
                    unreachable!("Dialog::Transfer is never built with OpKind::Pack")
                }
            }
        }
        many => {
            let verb = match kind {
                OpKind::Copy => "Copy",
                OpKind::Move => "Move",
                OpKind::Delete => {
                    unreachable!("Dialog::Transfer is never built with OpKind::Delete")
                }
                OpKind::Pack => {
                    unreachable!("Dialog::Transfer is never built with OpKind::Pack")
                }
            };
            format!("{verb} {} item(s) to", many.len())
        }
    }
}

/// `Dialog::ConfirmDelete`'s message text (F5.1): one **file** ->
/// `Do you really want to move the selected file <name> to the recycle
/// bin?`; one **directory** -> the same wording with "directory" instead of
/// "file"; several sources (regardless of file/directory mix) ->
/// `Do you really want to move the <N> selected items to the recycle bin?`.
/// `is_directory` (ignored unless `sources` has exactly one item) is decided
/// by the caller (`AppState::dispatch`'s `Command::Delete` arm) from the
/// cursor/marked entry's already-known `fs::EntryKind` - never by asking the
/// filesystem here - so this can be called once, at dialog-open time, and its
/// result stored on `Dialog::ConfirmDelete` rather than recomputed from disk
/// on every frame the dialog is shown.
pub fn confirm_delete_message(sources: &[PathBuf], is_directory: bool) -> String {
    match sources {
        [only] => {
            let name = display_file_name(only).unwrap_or_default();
            if is_directory {
                format!(
                    "Do you really want to move the selected directory {name} to the recycle bin?"
                )
            } else {
                format!("Do you really want to move the selected file {name} to the recycle bin?")
            }
        }
        many => format!(
            "Do you really want to move the {} selected items to the recycle bin?",
            many.len()
        ),
    }
}

/// `Dialog::ConfirmDelete`'s message text for a network folder (F23.7,
/// Q89): the same file/directory/several shape as [`confirm_delete_message`],
/// but worded as a permanent delete (no Recycle Bin on a network folder):
/// one **file** -> `Do you really want to permanently delete the selected
/// file <name>? Files in a network folder cannot be moved to the recycle
/// bin.`; one **directory** -> the same wording with "directory"; several
/// sources -> `Do you really want to permanently delete the <N> selected
/// items? ...`. `is_directory` is decided the same way
/// [`confirm_delete_message`]'s is (never by asking the filesystem).
pub fn confirm_permanent_delete_message(sources: &[PathBuf], is_directory: bool) -> String {
    const SUFFIX: &str = "Files in a network folder cannot be moved to the recycle bin.";
    match sources {
        [only] => {
            let name = display_file_name(only).unwrap_or_default();
            if is_directory {
                format!(
                    "Do you really want to permanently delete the selected directory {name}? {SUFFIX}"
                )
            } else {
                format!(
                    "Do you really want to permanently delete the selected file {name}? {SUFFIX}"
                )
            }
        }
        many => format!(
            "Do you really want to permanently delete the {} selected items? {SUFFIX}",
            many.len()
        ),
    }
}

/// `Dialog::ConfirmExit`'s message text (F17.2/F17.3): the always-ask
/// wording while an operation is in progress, or the plain "really close"
/// wording otherwise. A free function (like [`confirm_delete_message`],
/// rather than computed inline in `ui/dialogs.rs`) so the exact wording is
/// unit-testable without a live `egui::Context`.
pub fn confirm_exit_message(in_progress: bool) -> &'static str {
    if in_progress {
        "A file operation is still in progress. Closing now cancels it and \
         all queued operations. Close anyway?"
    } else {
        "Do you really want to close Commander?"
    }
}

/// F6.6's startup-load error wording for a settings file that exists but
/// could not be read/parsed (`settings::LoadOutcome::Invalid`): `"Settings
/// file \"<path>\" could not be read (<reason>). Default settings are used;
/// the file will be overwritten when you save settings."`. `main.rs` is the
/// only place that calls `settings::load_from` (DESIGN.md section 5.2
/// "Settings file"); this is a free function, rather than inline text in
/// `main.rs`, purely so the exact wording is unit-testable without running
/// the binary.
pub fn settings_load_error_message(path: &Path, reason: &str) -> String {
    format!(
        "Settings file \"{}\" could not be read ({reason}). Default settings are used; \
         the file will be overwritten when you save settings.",
        path.display()
    )
}

/// F6.6's startup-load error wording for a location file that could not be
/// read/parsed (`settings::LocationOutcome::Invalid`): `"Settings location
/// file \"<path>\" could not be read (<reason>). The default settings folder
/// is used."`. Free function for the same reason as
/// [`settings_load_error_message`] - `main.rs` is the only caller of
/// `settings::read_location_file`.
pub fn location_load_error_message(path: &Path, reason: &str) -> String {
    format!(
        "Settings location file \"{}\" could not be read ({reason}). \
         The default settings folder is used.",
        path.display()
    )
}

/// F6.6's startup wording for a *missing* settings file in a custom settings
/// folder (Q40, e.g. a removable or network drive that isn't connected):
/// `"Settings file \"<path>\" was not found. Default settings are used; they
/// will be saved to this location when you save settings."` - distinct from
/// [`settings_load_error_message`] both in wording and in when it applies
/// (F6.6: a missing file in the *app* folder is silent; only a missing file
/// in a *custom* folder gets this message).
pub fn missing_custom_settings_message(path: &Path) -> String {
    format!(
        "Settings file \"{}\" was not found. Default settings are used; \
         they will be saved to this location when you save settings.",
        path.display()
    )
}

/// F6.6: "If more than one of these errors happens, a single Error dialog
/// shows all the messages, one paragraph each." `main.rs` collects every
/// startup message (location-file and settings-file) into one `Vec` and
/// passes it here; `None` when there is nothing to report, so callers can
/// feed the result straight into `Option<Dialog::Error>`.
pub fn combine_startup_errors(messages: &[String]) -> Option<String> {
    if messages.is_empty() {
        None
    } else {
        Some(messages.join("\n\n"))
    }
}

/// F6.6/F41.4/F41.18/T206's startup-load error wording for a `known_hosts`
/// file (`<app folder>\known_hosts`) that could not be read
/// (`KnownHosts::load`'s own `Option<String>` reason): `"Trusted server keys
/// \"<path>\" could not be read (<reason>). No server is trusted until you
/// accept it again."`. Free function for the same reason as
/// [`settings_load_error_message`]/[`location_load_error_message`] -
/// `main.rs` is the only caller of `KnownHosts::load`, and this keeps the
/// exact wording unit-testable without running the binary.
pub fn known_hosts_load_error_message(path: &Path, reason: &str) -> String {
    format!(
        "Trusted server keys \"{}\" could not be read ({reason}). No server is trusted \
         until you accept it again.",
        path.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fs::Entry;
    use crate::net::Mount;
    use crate::remote::RemoteListing;
    use crate::theme::{DARK, LIGHT};
    use crate::viewer::embed::{
        EmbedHandle, EmbedState, ForeignWindow, PhysRect, EMBED_ALIVE_POLL_INTERVAL,
    };
    use std::sync::Mutex;

    /// Review MINOR (round 2): `display_file_name` must give back a
    /// remote item's *real* name, backslash and all, rather than
    /// `Path::file_name()`'s own mis-parse of it as a path component - the
    /// same display-text concern `confirm_delete_message`/
    /// `confirm_permanent_delete_message`/`transfer_prompt`/
    /// `transfer_prefill` all rely on this for.
    #[cfg(windows)]
    #[test]
    fn display_file_name_examples() {
        assert_eq!(
            display_file_name(Path::new(r"D:\docs\a.txt")),
            Some("a.txt".to_string()),
            "a local path is unchanged (Path::file_name())"
        );
        assert_eq!(
            display_file_name(Path::new("sftp://bob@srv/home/bob/notes.txt")),
            Some("notes.txt".to_string()),
            "a remote path with an ordinary name"
        );
        assert_eq!(
            display_file_name(Path::new(r"sftp://bob@srv/home/bob/x\notes.txt")),
            Some(r"x\notes.txt".to_string()),
            "a remote name containing a literal backslash - legal on a POSIX \
             server, never a real separator there - must come back whole, \
             not truncated to `notes.txt` the way Path::file_name() would"
        );
        assert_eq!(
            display_file_name(Path::new(r"sftp://bob@srv/home/bob/a\..")),
            Some(r"a\..".to_string()),
            "a remote name ending in `..` must still come back, not None \
             the way Path::file_name() gives for a path ending in `..`"
        );
    }

    #[test]
    fn mkdir_ok_enabled_examples() {
        assert!(!mkdir_ok_enabled(""));
        assert!(!mkdir_ok_enabled("   "));
        assert!(!mkdir_ok_enabled("\t\n"));
        assert!(mkdir_ok_enabled("newdir"));
        assert!(mkdir_ok_enabled("  newdir  "));
    }

    // ---- T31 (F6.6): the startup-message helpers ----------------------

    /// F6.6's exact wording for a location file that could not be read.
    #[test]
    fn location_load_error_message_exact_f6_6_wording() {
        let path = std::path::Path::new(r"C:\Users\me\AppData\Roaming\Commander\location.toml");
        assert_eq!(
            location_load_error_message(path, "invalid TOML"),
            "Settings location file \"C:\\Users\\me\\AppData\\Roaming\\Commander\\location.toml\" \
             could not be read (invalid TOML). The default settings folder is used."
        );
    }

    /// F6.6's exact wording for a missing settings file in a *custom*
    /// settings folder (Q40).
    #[test]
    fn missing_custom_settings_message_exact_f6_6_wording() {
        let path = std::path::Path::new(r"D:\Sync\Commander\settings.toml");
        assert_eq!(
            missing_custom_settings_message(path),
            "Settings file \"D:\\Sync\\Commander\\settings.toml\" was not found. Default \
             settings are used; they will be saved to this location when you save settings."
        );
    }

    /// F6.6: "If more than one of these errors happens, a single Error
    /// dialog shows all the messages, one paragraph each." - `None` for no
    /// messages, and messages joined as `"a\n\nb"` for more than one.
    #[test]
    fn combine_startup_errors_joins_messages_as_paragraphs_or_none_when_empty() {
        assert_eq!(combine_startup_errors(&[]), None);
        assert_eq!(
            combine_startup_errors(&["a".to_string()]),
            Some("a".to_string())
        );
        assert_eq!(
            combine_startup_errors(&["a".to_string(), "b".to_string()]),
            Some("a\n\nb".to_string())
        );
    }

    /// T206's exact F6.6 wording for a `known_hosts` file that could not be
    /// read.
    #[test]
    fn known_hosts_load_error_message_exact_wording() {
        let path = std::path::Path::new(r"C:\Users\me\AppData\Roaming\Commander\known_hosts");
        assert_eq!(
            known_hosts_load_error_message(path, "access is denied"),
            "Trusted server keys \"C:\\Users\\me\\AppData\\Roaming\\Commander\\known_hosts\" \
             could not be read (access is denied). No server is trusted until you accept it \
             again."
        );
    }

    // ---- T41 (F17.2/F17.3): confirm_exit_message's exact wording -------

    #[test]
    fn confirm_exit_message_exact_f17_2_and_f17_3_wording() {
        assert_eq!(
            confirm_exit_message(true),
            "A file operation is still in progress. Closing now cancels it and \
             all queued operations. Close anyway?"
        );
        assert_eq!(
            confirm_exit_message(false),
            "Do you really want to close Commander?"
        );
    }

    // ---- T198 (F41.4/F41.5): the host-key/remote-credentials dialog
    // message helpers' exact texts -------------------------------------

    fn host_key_test_server(port: u16) -> ServerKey {
        ServerKey {
            scheme: crate::remote::Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "srv".to_string(),
            port,
        }
    }

    fn host_key_test_info(fingerprint: &str) -> HostKeyInfo {
        HostKeyInfo {
            key_type: "ED25519".to_string(),
            key_base64: "AAAA".to_string(),
            fingerprint: fingerprint.to_string(),
        }
    }

    #[test]
    fn remote_credentials_message_exact_f41_5_wording() {
        assert_eq!(
            remote_credentials_message("sftp://srv"),
            "The server \"sftp://srv\" needs a user name and password."
        );
    }

    #[test]
    fn host_key_unknown_message_exact_f41_4_wording() {
        let server = host_key_test_server(22);
        let info = host_key_test_info("SHA256:AAAA1111");
        assert_eq!(
            host_key_unknown_message(&server, &info),
            "This is the first connection to \"srv\" (port 22). Its ED25519 key fingerprint is \
SHA256:AAAA1111. Trust this server and connect?"
        );
    }

    /// [`host_key_unknown_message_parts`]'s three pieces must concatenate
    /// back into exactly [`host_key_unknown_message`]'s own text -
    /// `ui/dialogs.rs::show_host_key` relies on that to paint the
    /// fingerprint in monospace without changing the sentence itself.
    #[test]
    fn host_key_unknown_message_parts_concatenate_back_to_the_plain_message() {
        let server = host_key_test_server(22);
        let info = host_key_test_info("SHA256:AAAA1111");
        let (prefix, fingerprint, suffix) = host_key_unknown_message_parts(&server, &info);
        assert_eq!(fingerprint, info.fingerprint);
        assert_eq!(
            format!("{prefix}{fingerprint}{suffix}"),
            host_key_unknown_message(&server, &info)
        );
    }

    #[test]
    fn host_key_changed_texts_exact_f41_4_wording() {
        let server = host_key_test_server(22);
        let trusted = host_key_test_info("SHA256:AAAA1111");
        let offered = host_key_test_info("SHA256:BBBB2222");
        assert_eq!(
            host_key_changed_error_text(&server),
            "The key of \"srv\" (port 22) has CHANGED since you last connected. Someone may be \
intercepting the connection (a man-in-the-middle attack), or the server's key may have been \
replaced by its administrator."
        );
        assert_eq!(
            host_key_fingerprint_value(&trusted),
            "ED25519 SHA256:AAAA1111"
        );
        assert_eq!(
            host_key_fingerprint_value(&offered),
            "ED25519 SHA256:BBBB2222"
        );
    }

    // ---- Review fix-up: `AppState::new`'s default `trasher_factory` must
    // never be able to touch the real Recycle Bin (see this module's
    // `trasher_factory` field doc) --------------------------------------

    #[test]
    fn default_trasher_factory_refuses_instead_of_using_system_trash() {
        let (_left_dir, _right_dir, state) = two_panel_state();
        let trasher = (state.trasher_factory)();
        let result = trasher.trash(std::path::Path::new("does-not-matter"));
        assert!(
            result.is_err(),
            "AppState::new's default trasher_factory must refuse rather than \
             silently succeed (only main.rs may install the real SystemTrash)"
        );
    }

    // ---- T62: `AppState::launcher` defaults to a refusing `NoLauncher` (F21,
    // F22; the same pattern as the trasher test above) -------------------

    #[test]
    fn default_launcher_refuses_instead_of_starting_a_program() {
        let (_left_dir, _right_dir, state) = two_panel_state();
        let request = crate::launch::LaunchRequest::Associated {
            file: PathBuf::from("does-not-matter.txt"),
            cwd: PathBuf::from("."),
        };
        assert_eq!(
            state.launcher.launch(&request),
            Err(
                "Launching programs is disabled in this build (no launcher configured)."
                    .to_string()
            )
        );
    }

    // ---- T72: `AppState::net_backend` defaults to a refusing `NoNetBackend`
    // (F23.9/F23.11/Q95, the same pattern as the trasher/launcher tests
    // above) - only `main.rs` installs `SystemNetBackend` -----------------

    #[test]
    fn default_net_backend_refuses_instead_of_connecting() {
        let (_left_dir, _right_dir, state) = two_panel_state();
        let share = ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        };
        assert_eq!(
            state.net_backend.connect(&share, None),
            Err(NetError::Other(
                "Network shares are disabled in this build (no network backend configured)."
                    .to_string()
            ))
        );
    }

    // ---- T29: `current_theme` (F9.3/F9.11) ----------------------------

    /// F6.3/F9.3: `current_theme` reads `draft.selected` while the Settings
    /// window (`settings_window`) is open, not `self.settings.theme` - even
    /// after changing the draft's selection to something the saved settings
    /// don't have - and goes back to the saved, active theme once the window
    /// is cancelled (F6.3: Cancel drops the draft without applying it).
    #[test]
    fn current_theme_uses_the_draft_selection_while_settings_is_open_then_the_saved_one_after_cancel(
    ) {
        let (_left, _right, mut state) = two_panel_state();
        assert_eq!(
            state.current_theme(),
            LIGHT,
            "fresh AppState: active System, Unknown os_theme -> LIGHT"
        );

        state.dispatch(Command::OpenSettings);
        let Some(draft) = &mut state.settings_window else {
            panic!("OpenSettings should have opened the Settings window");
        };
        draft.selected = ThemeSel::Builtin(1); // "Dark"
        assert_eq!(
            state.current_theme(),
            DARK,
            "current_theme should read the draft's own selection while \
             Settings is open, not the saved settings"
        );

        state.cancel_settings();
        assert_eq!(
            state.current_theme(),
            LIGHT,
            "Cancel drops the draft without applying it (F6.3), so \
             current_theme goes back to the unchanged saved/active theme"
        );
    }

    /// F9.11: with the draft's selection at `System`, `current_theme`
    /// follows `os_theme` live while Settings stays open (the whole point of
    /// F9.3's live preview); with the draft's selection pinned to a specific
    /// built-in (`Light`), it does not.
    #[test]
    fn current_theme_system_draft_selection_follows_os_theme_but_a_pinned_one_does_not() {
        let (_left, _right, mut state) = two_panel_state();
        state.dispatch(Command::OpenSettings);

        {
            let Some(draft) = &mut state.settings_window else {
                panic!("OpenSettings should have opened the Settings window");
            };
            draft.selected = ThemeSel::System;
        }
        state.os_theme = OsTheme::Light;
        assert_eq!(state.current_theme(), LIGHT);
        state.os_theme = OsTheme::Dark;
        assert_eq!(
            state.current_theme(),
            DARK,
            "a System draft selection should follow os_theme live while \
             Settings is open"
        );

        {
            let Some(draft) = &mut state.settings_window else {
                panic!("the Settings window should still be open");
            };
            draft.selected = ThemeSel::Builtin(0); // "Light"
        }
        state.os_theme = OsTheme::Light;
        assert_eq!(state.current_theme(), LIGHT);
        state.os_theme = OsTheme::Dark;
        assert_eq!(
            state.current_theme(),
            LIGHT,
            "a draft selection pinned to a specific built-in (Light) must \
             not change when os_theme changes"
        );
    }

    // ---- T15: job queue / operations strip state ---------------------

    fn two_panel_state() -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let left_dir = tempfile::tempdir().expect("tempdir");
        let right_dir = tempfile::tempdir().expect("tempdir");
        let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
        let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
        (left_dir, right_dir, AppState::new(left, right))
    }

    fn empty_outcome() -> JobOutcome {
        JobOutcome {
            cancelled: false,
            errors: Vec::new(),
            completed: Vec::new(),
        }
    }

    fn noop_run() -> JobRun {
        Box::new(|_ctx| empty_outcome())
    }

    /// T15's tests don't care about the actual source paths or destination
    /// (T39's own `JobMeta`/`submit_job` tests below do, and build a real
    /// `JobMeta` themselves) - only `kind` and how many source items there
    /// are, via `JobMeta::item_count`. This builds a `JobMeta` with
    /// `item_count` placeholder sources and no destination, so those older
    /// tests can keep asserting on `kind`/`item_count()` without caring what
    /// the (unused) source paths actually are.
    fn meta(kind: OpKind, item_count: usize) -> JobMeta {
        JobMeta {
            kind,
            sources: (0..item_count)
                .map(|i| PathBuf::from(format!("src-{i}")))
                .collect(),
            destination: None,
        }
    }

    #[test]
    fn submit_job_records_meta_and_queues_the_job() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Copy, 3), noop_run());
        assert_eq!(state.ops.queued, vec![(id, meta(OpKind::Copy, 3))]);
        assert!(state.ops.running.is_none());
    }

    #[test]
    fn started_event_moves_the_job_from_queued_to_running() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Move, 2), noop_run());

        state.on_job_events(vec![JobEvent::Started(id)]);

        assert!(state.ops.queued.is_empty());
        let running = state.ops.running.as_ref().expect("expected a running job");
        assert_eq!(running.id, id);
        assert_eq!(running.meta, meta(OpKind::Move, 2));
        assert!(running.progress.is_none());
    }

    #[test]
    fn progress_event_updates_progress_only_for_the_matching_running_job() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        // A second, never-started job, so there's another real `JobId` to
        // prove a mismatched id's Progress event is ignored.
        let other_id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        state.on_job_events(vec![JobEvent::Started(id)]);

        let progress = Progress {
            current: PathBuf::from("a.txt"),
            files_done: 1,
            files_total: 2,
            bytes_done: 10,
            bytes_total: 20,
        };
        state.on_job_events(vec![JobEvent::Progress(id, progress.clone())]);
        assert_eq!(state.ops.running.as_ref().unwrap().progress, Some(progress));

        let other_progress = Progress {
            current: PathBuf::from("b.txt"),
            files_done: 9,
            files_total: 9,
            bytes_done: 9,
            bytes_total: 9,
        };
        state.on_job_events(vec![JobEvent::Progress(other_id, other_progress)]);
        assert_eq!(
            state
                .ops
                .running
                .as_ref()
                .unwrap()
                .progress
                .as_ref()
                .unwrap()
                .files_done,
            1,
            "a Progress event for a different job must not touch the running job's progress"
        );
    }

    #[test]
    fn conflict_event_sets_the_pending_conflict() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        state.on_job_events(vec![JobEvent::Started(id)]);

        let dest = PathBuf::from(r"C:\dest\file.txt");
        state.on_job_events(vec![JobEvent::Conflict(id, dest.clone())]);

        assert_eq!(state.ops.conflict, Some(PendingConflict { id, dest }));
    }

    #[test]
    fn stale_conflict_event_for_an_already_finished_job_does_not_corrupt_a_different_running_jobs_prompt(
    ) {
        // Only one job ever runs at a time (F3.12), and `jobs::JobQueue`
        // fully drains one job's events (through its own `Finished`) before
        // the next job's `Started` is even sent - so in practice a
        // `Conflict` event can never actually arrive here for a job that
        // has already finished. `on_job_event`'s `JobEvent::Conflict` arm
        // has no defensive check against that anyway (unlike `Progress`,
        // which is dropped unless it matches `ops.running.id`): it
        // unconditionally overwrites `ops.conflict`. This test drives that
        // arm directly with a synthetic "late" event (bypassing the real
        // queue's ordering guarantee) to pin down what actually happens:
        // a last-write-wins overwrite, not a panic and not silent
        // corruption of a genuinely different, still-running job's state.
        let (_left, _right, mut state) = two_panel_state();

        // Job A runs to a clean finish.
        let id_a = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        state.on_job_events(vec![
            JobEvent::Started(id_a),
            JobEvent::Finished(id_a, empty_outcome()),
        ]);
        assert!(state.ops.conflict.is_none());
        assert!(state.ops.finished.is_some());

        // Job B is genuinely running and hits a real conflict via the real
        // queue.
        let id_b = state.submit_job(
            meta(OpKind::Move, 1),
            Box::new(|ctx| {
                let choice = ctx.ask_conflict(std::path::Path::new(r"C:\dest\real.txt"));
                JobOutcome {
                    cancelled: choice == ConflictChoice::Cancel,
                    errors: Vec::new(),
                    completed: if choice == ConflictChoice::Overwrite {
                        vec![PathBuf::from(r"C:\dest\real.txt")]
                    } else {
                        Vec::new()
                    },
                }
            }),
        );
        wait_until_conflict(&mut state, id_b, Duration::from_secs(5));
        assert_eq!(state.ops.conflict.as_ref().map(|c| c.id), Some(id_b));

        // A stale Conflict event carrying job A's id "arrives late" -
        // synthesized directly, since the real queue can never actually
        // produce this ordering.
        let stale_dest = PathBuf::from(r"C:\dest\stale.txt");
        state.on_job_events(vec![JobEvent::Conflict(id_a, stale_dest.clone())]);
        assert_eq!(
            state.ops.conflict,
            Some(PendingConflict {
                id: id_a,
                dest: stale_dest
            }),
            "current behaviour: the stale event overwrites the real pending conflict for B \
             (last-write-wins, no ops.running-id check on Conflict) rather than being ignored \
             or panicking"
        );

        // Answering the now-showing (stale, id_a) prompt clears
        // ops.conflict (answer_conflict always clears whatever prompt is
        // currently shown for the id it's called with) and is routed to
        // `jobs::JobQueue::answer_conflict(id_a, ..)`, which is documented
        // as a no-op for an id that isn't currently waiting (id_a already
        // finished) - so job B must be left genuinely unaffected, still
        // blocked on its own conflict.
        state.answer_conflict(id_a, ConflictChoice::Overwrite);
        assert!(state.ops.conflict.is_none());

        std::thread::sleep(Duration::from_millis(50));
        assert!(
            !state
                .jobs
                .poll()
                .iter()
                .any(|e| matches!(e, JobEvent::Finished(fid, _) if *fid == id_b)),
            "the stale answer routed at id_a must not have unblocked job B"
        );

        // Answering B's real conflict for real still works normally.
        state.answer_conflict(id_b, ConflictChoice::Skip);
        let outcome_b = wait_for_finished(&mut state, id_b, Duration::from_secs(5));
        assert!(
            outcome_b.completed.is_empty(),
            "Skip must not have completed B's file"
        );
    }

    #[test]
    fn finished_event_refreshes_both_panels_and_clears_only_completed_marks() {
        let (left_dir, right_dir, mut state) = two_panel_state();
        std::fs::write(left_dir.path().join("a.txt"), b"x").expect("write a.txt");
        std::fs::write(left_dir.path().join("b.txt"), b"y").expect("write b.txt");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let a_idx = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .expect("a.txt listed");
        let b_idx = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "b.txt")
            .expect("b.txt listed");
        state.left.toggle_mark_at(a_idx);
        state.left.toggle_mark_at(b_idx);
        assert!(state.left.is_marked(a_idx));
        assert!(state.left.is_marked(b_idx));

        // Written after the panel was listed, so only a real refresh (F3.11)
        // picks it up.
        std::fs::write(left_dir.path().join("c.txt"), b"z").expect("write c.txt");
        std::fs::write(right_dir.path().join("d.txt"), b"z").expect("write d.txt");

        let id = state.submit_job(meta(OpKind::Copy, 2), noop_run());
        state.on_job_events(vec![JobEvent::Started(id)]);

        let outcome = JobOutcome {
            cancelled: false,
            errors: vec![(left_dir.path().join("b.txt"), "boom".to_string())],
            completed: vec![left_dir.path().join("a.txt")],
        };
        state.on_job_events(vec![JobEvent::Finished(id, outcome.clone())]);

        assert!(
            state.left.entries.iter().any(|e| e.name == "c.txt"),
            "F3.11: the active panel must refresh when the job ends"
        );
        assert!(
            state.right.entries.iter().any(|e| e.name == "d.txt"),
            "F3.11: the inactive panel must refresh too"
        );

        let a_idx = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "a.txt")
            .expect("a.txt still listed");
        let b_idx = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "b.txt")
            .expect("b.txt still listed");
        assert!(
            !state.left.is_marked(a_idx),
            "a completed source's mark is cleared"
        );
        assert!(
            state.left.is_marked(b_idx),
            "a failed (not completed) source stays marked"
        );

        assert!(state.ops.running.is_none());
        assert!(state.ops.conflict.is_none());
        let finished = state.ops.finished.as_ref().expect("expected a summary");
        assert_eq!(finished.kind, OpKind::Copy);
        assert_eq!(finished.outcome, outcome);
    }

    #[test]
    fn on_job_events_processes_a_whole_batch_in_order() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Delete, 1), noop_run());
        let progress = Progress {
            current: PathBuf::from("x"),
            files_done: 1,
            files_total: 1,
            bytes_done: 0,
            bytes_total: 0,
        };

        state.on_job_events(vec![
            JobEvent::Started(id),
            JobEvent::Progress(id, progress),
            JobEvent::Finished(id, empty_outcome()),
        ]);

        assert!(
            state.ops.running.is_none(),
            "a Finished later in the same batch must leave no running job"
        );
        assert!(state.ops.finished.is_some());
    }

    #[test]
    fn cancel_job_delegates_to_the_real_job_queue() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(
            meta(OpKind::Copy, 1),
            Box::new(|ctx| {
                while !ctx.is_cancelled() {
                    std::thread::sleep(Duration::from_millis(5));
                }
                JobOutcome {
                    cancelled: true,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );

        wait_until(Duration::from_secs(5), || {
            state
                .jobs
                .poll()
                .iter()
                .any(|e| matches!(e, JobEvent::Started(sid) if *sid == id))
        });

        state.cancel_job(id);

        let cancelled = wait_for_finished(&mut state, id, Duration::from_secs(5));
        assert!(cancelled.cancelled, "cancel_job must cancel the real job");
    }

    #[test]
    fn answer_conflict_delegates_to_the_real_job_queue() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(
            meta(OpKind::Copy, 1),
            Box::new(|ctx| {
                let choice = ctx.ask_conflict(std::path::Path::new(r"C:\dest\file.txt"));
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: if choice == ConflictChoice::Overwrite {
                        vec![PathBuf::from(r"C:\dest\file.txt")]
                    } else {
                        Vec::new()
                    },
                }
            }),
        );

        wait_until(Duration::from_secs(5), || {
            state
                .jobs
                .poll()
                .iter()
                .any(|e| matches!(e, JobEvent::Conflict(cid, _) if *cid == id))
        });

        state.answer_conflict(id, ConflictChoice::Overwrite);

        let outcome = wait_for_finished(&mut state, id, Duration::from_secs(5));
        assert_eq!(outcome.completed, vec![PathBuf::from(r"C:\dest\file.txt")]);
    }

    #[test]
    fn answer_conflict_clears_the_stale_prompt_but_leaves_the_job_running() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(
            meta(OpKind::Copy, 1),
            Box::new(|ctx| {
                let choice = ctx.ask_conflict(std::path::Path::new(r"C:\dest\file.txt"));
                JobOutcome {
                    cancelled: false,
                    errors: Vec::new(),
                    completed: if choice == ConflictChoice::Overwrite {
                        vec![PathBuf::from(r"C:\dest\file.txt")]
                    } else {
                        Vec::new()
                    },
                }
            }),
        );

        wait_until_conflict(&mut state, id, Duration::from_secs(5));
        assert!(state.ops.conflict.is_some(), "expected a pending conflict");
        assert!(state.ops.running.is_some());

        state.answer_conflict(id, ConflictChoice::Overwrite);

        assert!(
            state.ops.conflict.is_none(),
            "answering a conflict must clear the stale prompt immediately, not just on a \
             later Conflict/Finished event"
        );
        assert!(
            state.ops.running.is_some(),
            "the job keeps running/showing progress after being answered, only the prompt \
             itself goes away"
        );

        let outcome = wait_for_finished(&mut state, id, Duration::from_secs(5));
        assert_eq!(outcome.completed, vec![PathBuf::from(r"C:\dest\file.txt")]);
    }

    #[test]
    fn cancel_job_at_a_conflict_prompt_clears_it_immediately() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(
            meta(OpKind::Copy, 1),
            Box::new(|ctx| {
                let choice = ctx.ask_conflict(std::path::Path::new(r"C:\dest\file.txt"));
                JobOutcome {
                    cancelled: choice == ConflictChoice::Cancel,
                    errors: Vec::new(),
                    completed: Vec::new(),
                }
            }),
        );

        wait_until_conflict(&mut state, id, Duration::from_secs(5));
        assert!(state.ops.conflict.is_some(), "expected a pending conflict");

        state.cancel_job(id);

        assert!(
            state.ops.conflict.is_none(),
            "cancelling a job at a conflict prompt must clear the stale prompt immediately"
        );

        let outcome = wait_for_finished(&mut state, id, Duration::from_secs(5));
        assert!(outcome.cancelled);
    }

    #[test]
    fn cancel_job_on_a_still_queued_job_removes_it_from_ops_queued() {
        let (_left, _right, mut state) = two_panel_state();
        // Job A blocks on a gate the test controls, so job B is guaranteed
        // to still be queued (not running) while it's cancelled.
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let id_a = state.submit_job(
            meta(OpKind::Copy, 1),
            Box::new(move |_ctx| {
                let _ = gate_rx.recv();
                empty_outcome()
            }),
        );
        let id_b = state.submit_job(meta(OpKind::Move, 2), noop_run());
        assert!(
            state.ops.queued.iter().any(|(qid, _)| *qid == id_b),
            "B should be recorded as queued right after submit_job"
        );

        wait_until(Duration::from_secs(5), || {
            state
                .jobs
                .poll()
                .iter()
                .any(|e| matches!(e, JobEvent::Started(sid) if *sid == id_a))
        });

        state.cancel_job(id_b);

        assert!(
            !state.ops.queued.iter().any(|(qid, _)| *qid == id_b),
            "cancelling a still-queued job must remove its now-phantom entry from ops.queued, \
             since no Started/Finished event will ever arrive for it"
        );

        let _ = gate_tx.send(());
        wait_for_finished(&mut state, id_a, Duration::from_secs(5));

        // B never started or finished; confirm no stray events show up for
        // it either, and applying whatever did arrive doesn't resurrect it
        // in ops.queued/ops.running.
        let events = state.jobs.poll();
        assert!(!events.iter().any(
            |e| matches!(e, JobEvent::Started(sid) | JobEvent::Finished(sid, _) if *sid == id_b)
        ));
        state.on_job_events(events);
        assert!(!state.ops.queued.iter().any(|(qid, _)| *qid == id_b));
        assert!(!state.ops.running.as_ref().is_some_and(|r| r.id == id_b));
    }

    /// Polls `state.jobs` and applies every event via `on_job_events` until
    /// a `Conflict` event for `id` has been folded into `state.ops.conflict`
    /// (i.e. until `answer_conflict`/`cancel_job` would actually find a
    /// pending conflict to clear) or `timeout` elapses.
    fn wait_until_conflict(state: &mut AppState, id: JobId, timeout: Duration) {
        let start = Instant::now();
        loop {
            let events = state.jobs.poll();
            state.on_job_events(events);
            if state.ops.conflict.as_ref().is_some_and(|c| c.id == id) {
                return;
            }
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for a conflict prompt for {id:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Polls `state.jobs` (dropping whatever comes back) until `pred`
    /// matches or `timeout` elapses, in which case it panics with a clear
    /// message. Used only to *wait* for a real background job to reach a
    /// point in its lifecycle before driving `cancel_job`/`answer_conflict`.
    /// `AppState::on_job_events` is applied separately (via
    /// `wait_for_finished`), so it still sees every event, including the
    /// ones this loop's own polls silently discard.
    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) {
        let start = Instant::now();
        loop {
            if pred() {
                return;
            }
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for a condition"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Polls `state.jobs` and applies every event via `on_job_events` until
    /// a `Finished` event for `id` arrives, returning its `JobOutcome`.
    fn wait_for_finished(state: &mut AppState, id: JobId, timeout: Duration) -> JobOutcome {
        let start = Instant::now();
        loop {
            let events = state.jobs.poll();
            let finished = events.iter().find_map(|e| match e {
                JobEvent::Finished(fid, outcome) if *fid == id => Some(outcome.clone()),
                _ => None,
            });
            state.on_job_events(events);
            if let Some(outcome) = finished {
                return outcome;
            }
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for job {id:?} to finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn dismiss_finished_summary_clears_it() {
        let (_left, _right, mut state) = two_panel_state();
        let id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        state.on_job_events(vec![
            JobEvent::Started(id),
            JobEvent::Finished(id, empty_outcome()),
        ]);
        assert!(state.ops.finished.is_some());

        state.dismiss_finished_summary();
        assert!(state.ops.finished.is_none());
    }

    // ---- FinishedSummary::is_expired / time_until_expiry --------------

    #[test]
    fn finished_summary_clean_finish_expires_after_the_auto_hide_window() {
        let now = Instant::now();
        let clean = FinishedSummary {
            kind: OpKind::Copy,
            outcome: empty_outcome(),
            finished_at: now - FINISHED_SUMMARY_AUTO_HIDE - Duration::from_millis(1),
        };
        assert!(clean.is_expired(now));
        assert!(clean.time_until_expiry(now).is_none());
    }

    #[test]
    fn finished_summary_clean_finish_has_not_expired_yet_right_after_finishing() {
        let now = Instant::now();
        let fresh = FinishedSummary {
            kind: OpKind::Copy,
            outcome: empty_outcome(),
            finished_at: now,
        };
        assert!(!fresh.is_expired(now));
        assert!(fresh.time_until_expiry(now).unwrap() <= FINISHED_SUMMARY_AUTO_HIDE);
    }

    #[test]
    fn finished_summary_clean_finish_just_before_the_auto_hide_window_has_not_expired() {
        let now = Instant::now();
        let almost = FinishedSummary {
            kind: OpKind::Copy,
            outcome: empty_outcome(),
            finished_at: now - FINISHED_SUMMARY_AUTO_HIDE + Duration::from_millis(1),
        };
        assert!(
            !almost.is_expired(now),
            "1ms before the 3s mark must still be visible"
        );
        assert_eq!(
            almost.time_until_expiry(now),
            Some(Duration::from_millis(1)),
            "1ms of visible time should remain"
        );
    }

    #[test]
    fn finished_summary_clean_finish_exactly_at_the_auto_hide_window_has_expired() {
        // `is_expired` uses `>=`, so exactly `FINISHED_SUMMARY_AUTO_HIDE`
        // elapsed already counts as expired (not "one tick later").
        let now = Instant::now();
        let exactly = FinishedSummary {
            kind: OpKind::Copy,
            outcome: empty_outcome(),
            finished_at: now - FINISHED_SUMMARY_AUTO_HIDE,
        };
        assert!(
            exactly.is_expired(now),
            "exactly 3s elapsed must already count as expired"
        );
        // `time_until_expiry` computes the remaining time via
        // `checked_sub`, which is `Some(Duration::ZERO)` right at the
        // boundary rather than `None` - `is_expired` (used for visibility)
        // and this (used for scheduling a repaint) intentionally disagree
        // by this one instant; documenting both here so a future change to
        // either doesn't silently drift out of sync unnoticed.
        assert_eq!(exactly.time_until_expiry(now), Some(Duration::ZERO));
    }

    #[test]
    fn finished_summary_with_errors_never_auto_expires() {
        let now = Instant::now();
        let errored = FinishedSummary {
            kind: OpKind::Copy,
            outcome: JobOutcome {
                cancelled: false,
                errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
                completed: Vec::new(),
            },
            finished_at: now - Duration::from_secs(9999),
        };
        assert!(!errored.is_expired(now));
        assert!(errored.time_until_expiry(now).is_none());
    }

    // ---- OpsStripState::is_visible -------------------------------------

    #[test]
    fn ops_strip_is_hidden_with_no_jobs() {
        let ops = OpsStripState::default();
        assert!(
            !ops.is_visible(Instant::now()),
            "F3.6: hidden when no jobs exist"
        );
    }

    #[test]
    fn ops_strip_is_visible_while_queued_running_or_a_conflict_is_pending() {
        let (_left, _right, mut state) = two_panel_state();
        let now = Instant::now();

        let id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        assert!(state.ops.is_visible(now), "a queued job is visible");

        state.on_job_events(vec![JobEvent::Started(id)]);
        assert!(state.ops.is_visible(now), "a running job is visible");

        state.on_job_events(vec![JobEvent::Conflict(id, PathBuf::from("x"))]);
        assert!(state.ops.is_visible(now), "a pending conflict is visible");
    }

    #[test]
    fn ops_strip_finished_summary_visibility_follows_expiry_and_dismissal() {
        let (_left, _right, mut state) = two_panel_state();
        let now = Instant::now();

        let id = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        state.on_job_events(vec![
            JobEvent::Started(id),
            JobEvent::Finished(id, empty_outcome()),
        ]);
        assert!(
            state.ops.is_visible(now),
            "a just-finished clean summary is still visible immediately"
        );
        // Measured from the summary's own `finished_at` (set to
        // `Instant::now()` inside `on_job_events` above, which necessarily
        // runs a little after this test's own `now`), not from `now`
        // itself, so this doesn't race against however long the lines above
        // happened to take.
        let finished_at = state
            .ops
            .finished
            .as_ref()
            .expect("summary set")
            .finished_at;
        let later = finished_at + FINISHED_SUMMARY_AUTO_HIDE + Duration::from_millis(1);
        assert!(
            !state.ops.is_visible(later),
            "a clean finish auto-hides after ~3s (F3.10)"
        );

        let id2 = state.submit_job(meta(OpKind::Copy, 1), noop_run());
        let erroring_outcome = JobOutcome {
            cancelled: false,
            errors: vec![(PathBuf::from("a.txt"), "boom".to_string())],
            completed: Vec::new(),
        };
        state.on_job_events(vec![
            JobEvent::Started(id2),
            JobEvent::Finished(id2, erroring_outcome),
        ]);
        let far_future = now + Duration::from_secs(9999);
        assert!(
            state.ops.is_visible(far_future),
            "an errored summary stays visible until dismissed"
        );
        state.dismiss_finished_summary();
        assert!(!state.ops.is_visible(far_future));
    }

    // ---- Review fix-up (findings 1 and 2): `poll_net`'s Credentials
    // branch (F23.5, Q86) ------------------------------------------------

    /// A `PendingNav` for a `share`'s folder, with a placeholder `id` the
    /// caller can match against a hand-built `NetResult` - used by both
    /// tests below to drive `poll_net` without ever starting a real
    /// `worker::spawn` thread (this module has the private access
    /// `tests/app.rs` doesn't, per this review fix-up's instructions).
    fn pending_for_test(share: ShareName, id: u64, unc: Option<UncPath>) -> PendingNav {
        let shown = unc
            .as_ref()
            .map(|u| u.display())
            .unwrap_or_else(|| share.root_text());
        let kind = match unc {
            Some(unc) => PendingKind::Open(unc),
            None => PendingKind::List(share),
        };
        let mut pending = PendingNav::new(kind, shown, Landing::Top, None, String::new());
        pending.id = id;
        pending
    }

    /// Finding 1 (MAJOR): `poll_net`'s Credentials branch must require both
    /// "this was an `Open`" (`matches!(pending.kind, PendingKind::Open(_))`)
    /// *and* "the share never actually connected" (`!connected`, i.e.
    /// `result.mount.is_none()`) - not the `Open` match alone.
    ///
    /// `net::worker::run`'s `list()` only ever produces
    /// `NetFailure::NotFound`/`NotDir`/`Read` today (never
    /// `NetFailure::Net`), so an `Open` job's `connect` succeeding (`mount:
    /// Some(_)`) alongside a `NetFailure::Net(AccessDenied(_))` outcome
    /// cannot actually arise from `run` as written - that combination only
    /// becomes reachable once a future worker (T72's Windows backend) adds
    /// a classifier to `list()` that can turn a folder-level OS error into
    /// `NetFailure::Net` too. So this test builds the `NetResult` by hand,
    /// bypassing `start_read`/`worker::spawn` entirely, to prove the
    /// `!connected` guard already behaves correctly now, ahead of that
    /// future worker - it is dead code for today's real backends, but
    /// correct defensive coding for T72's.
    #[test]
    fn poll_net_credentials_dialog_requires_both_an_open_and_a_failed_connect() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share = ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        };
        let unc = UncPath {
            share: share.clone(),
            rest: Vec::new(),
        };
        let mount = Mount {
            share: share.clone(),
            local_root: PathBuf::from(r"\\srv\share\"),
            owned: false,
        };

        state.net_pending[net_slot(Side::Left)] =
            Some(pending_for_test(share.clone(), 7, Some(unc.clone())));
        state
            .net_tx
            .send(NetResult {
                id: 7,
                side: Side::Left,
                // The share *did* connect (unlike a real `Open` refusal,
                // where `connect` itself fails and `mount` is `None`) -
                // see this test's doc comment for why only a hand-built
                // `NetResult` can reach this combination today.
                mount: Some(mount.clone()),
                outcome: Err(NetFailure::Net(NetError::AccessDenied(
                    "Access is denied.".to_string(),
                ))),
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert_eq!(
            state.mounts.by_share(&share),
            Some(&mount),
            "a result's mount is always recorded, even alongside a failure (F23.10)"
        );
        match &state.dialog {
            Some(Dialog::Error { message }) => {
                let expected = folder_error_message(
                    &NetFailure::Net(NetError::AccessDenied("Access is denied.".to_string())),
                    &unc.display(),
                    &share,
                );
                assert_eq!(message, &expected);
            }
            other => panic!(
                "expected a plain Error dialog, not Dialog::Credentials, once the \
                 share actually connected, got {other:?}"
            ),
        }
    }

    /// Finding 2 (MAJOR): a bare `AccessDenied` on a `List` (`pending.kind`
    /// is `PendingKind::List`, as it always is for a folder inside an
    /// already-open share) must give the ordinary F1.11/F12.8 error, never
    /// `Dialog::Credentials` - exhaustively proving `poll_net`'s Credentials
    /// branch really is keyed on `pending.kind`/`connected`, not merely on
    /// which `NetFailure` came back. `tests/app.rs`'s own
    /// `a_real_access_denied_subfolder_inside_an_open_share_gives_the_cannot_open_error_not_a_dialog`
    /// is a real-filesystem integration-level complement to this - it shows
    /// a real OS denial surfaces as a plain error, but (its corrected doc
    /// comment now says) it cannot itself exercise this match arm, since a
    /// real ACL denial only ever reaches `poll_net` as `NetFailure::Read`,
    /// never `NetFailure::Net`.
    #[test]
    fn poll_net_access_denied_on_a_list_never_opens_credentials_dialog() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share = ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        };

        state.net_pending[net_slot(Side::Left)] = Some(pending_for_test(share.clone(), 3, None));
        state
            .net_tx
            .send(NetResult {
                id: 3,
                side: Side::Left,
                mount: None,
                outcome: Err(NetFailure::Net(NetError::AccessDenied(
                    "Access is denied.".to_string(),
                ))),
            })
            .expect("send");

        state.poll_net(Instant::now());

        let expected = folder_error_message(
            &NetFailure::Net(NetError::AccessDenied("Access is denied.".to_string())),
            &share.root_text(),
            &share,
        );
        assert_eq!(
            state.dialog,
            Some(Dialog::Error { message: expected }),
            "a `List`'s AccessDenied (pending.kind is PendingKind::List) must \
             never open Dialog::Credentials"
        );
    }

    // ---- T207 review MINOR 1: `PanelState::remote_skipped` wiring -------

    /// T207 review MINOR 1 (code reviewer): without this, nothing would
    /// fail if `apply_remote_result`'s `panel.remote_skipped = skipped;`
    /// line (or the whole F41.19/F41.20 plumbing it feeds) were deleted -
    /// `ui/panel_view.rs`'s own tests only ever call
    /// `append_remote_skipped_suffix` directly, never through a real
    /// `Listed` outcome. Hand-builds a `RemoteResult` exactly as the
    /// existing `poll_net_*` tests above do for `net_rx`, sends it on
    /// `remote_tx`, and drives it through the real `poll_net`/
    /// `apply_remote_result` path.
    #[test]
    fn apply_remote_result_listed_sets_remote_skipped_from_the_listing() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let loc = RemoteLoc {
            server: host_key_test_server(22),
            path: RemotePath::root(),
        };
        let pending = PendingNav::new(
            PendingKind::RemoteList(loc.clone()),
            loc.shown(),
            Landing::Top,
            None,
            "Connecting to sftp://srv...".to_string(),
        );
        let mut pending = pending;
        pending.id = 1;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        state
            .remote_tx
            .send(RemoteResult {
                id: 1,
                side: Side::Left,
                session: None,
                outcome: RemoteOutcome::Listed {
                    loc: loc.clone(),
                    listing: RemoteListing {
                        entries: Vec::new(),
                        skipped: 5,
                        skipped_kind: SkipKind::UnparsableLines,
                    },
                },
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert_eq!(
            state.side_panel(Side::Left).remote,
            Some(loc),
            "sanity: the Listed outcome should have been applied at all"
        );
        assert_eq!(
            state.side_panel(Side::Left).remote_skipped,
            (5, SkipKind::UnparsableLines),
            "a Listed outcome's own skipped count/kind must be recorded on \
             the panel (F41.19/F41.20, T207)"
        );
    }

    /// T207 review MINOR 1's other half: a later navigation away from the
    /// remote panel - to a local folder, a share, or back into an archive -
    /// must clear `remote_skipped` back to `(0, SkipKind::None)`, the same
    /// way it already clears `remote` itself. Only the local-folder route
    /// (`navigate`'s own local branch) is driven directly here; the
    /// share/archive routes share the exact same `remote_skipped = (0,
    /// SkipKind::None)` line at every one of their own `remote = None`
    /// sites (see `panel.rs::go_to` and this file's `poll_net`/
    /// `apply_archive_result`), so this one route already proves the
    /// pattern is wired, not special-cased for `navigate` alone.
    #[test]
    fn navigating_away_from_a_remote_panel_clears_remote_skipped() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let loc = RemoteLoc {
            server: host_key_test_server(22),
            path: RemotePath::root(),
        };
        state.left.remote = Some(loc);
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        let local_dir = tempfile::tempdir().expect("tempdir");
        state
            .navigate(Side::Left, local_dir.path().to_path_buf(), Landing::Top)
            .expect("navigate to a local folder");

        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) \
             alongside remote itself (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3): a fixed `RemoteLoc`,
    /// matching `ui/panel_view.rs`'s own `remote_loc_fixture`.
    fn remote_skipped_test_loc() -> RemoteLoc {
        RemoteLoc {
            server: host_key_test_server(22),
            path: RemotePath::root(),
        }
    }

    /// T207 independent acceptance (criterion 3): `navigate`'s own
    /// synchronous "inside an already-open archive" branch (`archive_
    /// target`'s own fast path, no worker thread involved) is a distinct
    /// `remote = None; remote_skipped = (0, SkipKind::None);` site from the
    /// plain-local-folder branch the existing
    /// `navigating_away_from_a_remote_panel_clears_remote_skipped` test
    /// above already drives - this exercises that one specifically. The
    /// open archive lives on the *right* panel while the reset is checked
    /// on the *left* one, since `archive_target` searches both panels (T184,
    /// "5.20 Where \"inside an archive\" lives"), matching F41's own
    /// "any panel, not just this one" shape for `floor`/`archive`.
    #[test]
    fn navigate_into_an_already_open_archive_resets_remote_skipped() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        state.right.archive = Some(index.clone());
        state.left.remote = Some(remote_skipped_test_loc());
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        state
            .navigate(Side::Left, index.file.clone(), Landing::Top)
            .expect("navigate into an already-open archive's own root");

        assert!(
            matches!(&state.left.archive, Some(ix) if Arc::ptr_eq(ix, &index)),
            "sanity: the synchronous archive branch should have actually \
             been taken"
        );
        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             navigate's own synchronous archive-entry branch too \
             (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3): `poll_net`'s own
    /// `PendingKind::Shares` success arm (F23.14, a server's own share
    /// list) - a distinct `net_rx` match arm from the `List`/`Open` one
    /// below, with its own `remote = None; remote_skipped = (0,
    /// SkipKind::None);` line.
    #[test]
    fn poll_net_shares_arm_resets_remote_skipped_when_listing_servers_shares() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.left.remote = Some(remote_skipped_test_loc());
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        let mut pending = PendingNav::new(
            PendingKind::Shares("srv".to_string()),
            r"\\srv".to_string(),
            Landing::Top,
            None,
            String::new(),
        );
        pending.id = 42;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        state
            .net_tx
            .send(NetResult {
                id: 42,
                side: Side::Left,
                mount: None,
                outcome: Ok((
                    PathBuf::from(r"\\srv"),
                    vec![Entry {
                        name: "share".to_string(),
                        kind: EntryKind::Dir,
                        size: 0,
                        modified: None,
                        hidden: false,
                    }],
                )),
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert_eq!(
            state.left.floor,
            Some(PathBuf::from(r"\\srv")),
            "sanity: the Shares arm should have actually been taken"
        );
        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             poll_net's own Shares arm too (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3): `poll_net`'s own
    /// `PendingKind::List | PendingKind::Open` success arm (connecting to,
    /// or reading a folder inside, an already-open share) - a distinct
    /// `net_rx` match arm from the `Shares` one above, with its own
    /// `remote = None; remote_skipped = (0, SkipKind::None);` line. Drives
    /// `Open` specifically (connecting to a share not open yet), the half
    /// of this shared arm no existing test reaches.
    #[test]
    fn poll_net_open_arm_resets_remote_skipped_when_connecting_to_a_share() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.left.remote = Some(remote_skipped_test_loc());
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        let unc = UncPath {
            share: ShareName {
                server: "srv".to_string(),
                share: "share".to_string(),
            },
            rest: Vec::new(),
        };
        let mut pending = pending_for_test(unc.share.clone(), 43, Some(unc.clone()));
        pending.id = 43;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        let mount = Mount {
            share: unc.share.clone(),
            local_root: PathBuf::from(r"\\srv\share\"),
            owned: false,
        };
        state
            .net_tx
            .send(NetResult {
                id: 43,
                side: Side::Left,
                mount: Some(mount),
                outcome: Ok((PathBuf::from(r"\\srv\share\"), Vec::new())),
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             poll_net's own List|Open arm too (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3): `apply_archive_result`'s
    /// own `ArchiveOutcome::Opened` success arm (a background archive-open
    /// read finishing, T184) - its own `remote = None; remote_skipped = (0,
    /// SkipKind::None);` site, distinct from `navigate`'s synchronous
    /// archive-entry branch tested above (this one runs on `archive_rx`,
    /// after a real worker-thread read).
    #[test]
    fn apply_archive_result_opened_arm_resets_remote_skipped() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        state.left.remote = Some(remote_skipped_test_loc());
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        let mut pending = PendingNav::new(
            PendingKind::Archive(index.file.clone()),
            index.file.display().to_string(),
            Landing::Top,
            None,
            String::new(),
        );
        pending.id = 44;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        let entries = index.list(&[]).expect("root must resolve");
        state
            .archive_tx
            .send(ArchiveResult {
                id: 44,
                side: Side::Left,
                outcome: ArchiveOutcome::Opened {
                    index: index.clone(),
                    inner: Vec::new(),
                    listing: Ok(entries),
                },
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert!(
            matches!(&state.left.archive, Some(ix) if Arc::ptr_eq(ix, &index)),
            "sanity: the Opened arm should have actually been taken"
        );
        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             apply_archive_result's own Opened arm too (F41.19/F41.20, T207)"
        );
    }

    /// T207 independent acceptance (criterion 3): `apply_archive_result`'s
    /// own `ArchiveOutcome::Plain` success arm (`target` turned out not to
    /// be inside any archive after all, so it is applied exactly like an
    /// ordinary `NetJob::List` result) - its own, third
    /// `remote = None; remote_skipped = (0, SkipKind::None);` site.
    #[test]
    fn apply_archive_result_plain_arm_resets_remote_skipped() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.left.remote = Some(remote_skipped_test_loc());
        state.left.remote_skipped = (5, SkipKind::UnparsableLines);

        let target = left_dir.path().to_path_buf();
        let mut pending = PendingNav::new(
            PendingKind::Archive(target.clone()),
            target.display().to_string(),
            Landing::Top,
            None,
            String::new(),
        );
        pending.id = 45;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        state
            .archive_tx
            .send(ArchiveResult {
                id: 45,
                side: Side::Left,
                outcome: ArchiveOutcome::Plain(Ok((target, Vec::new()))),
            })
            .expect("send");

        state.poll_net(Instant::now());

        assert!(
            state.left.archive.is_none(),
            "sanity: the Plain arm should have actually been taken"
        );
        assert_eq!(state.left.remote, None, "sanity: remote itself is cleared");
        assert_eq!(
            state.left.remote_skipped,
            (0, SkipKind::None),
            "remote_skipped must be cleared back to (0, SkipKind::None) by \
             apply_archive_result's own Plain arm too (F41.19/F41.20, T207)"
        );
    }

    // ---- Review fix-up (T81 finding 2): `refresh_side` must return early
    // for a share-list side, not merely happen to fail harmlessly --------

    /// Before this fix, a share-list side (`floor` equals `path`, no real
    /// folder behind `\\srv`) fell through `refresh_side` to
    /// `self.share_of(&path)?`, which cannot find `\\srv` in `self.mounts`
    /// and returns `Err` - `tests/app.rs`'s
    /// `a_share_list_is_never_re_read_after_a_job` integration test happens
    /// to pass either way, since that pre-existing failure path also leaves
    /// the panel untouched (T81 code review finding 2). This white-box test
    /// instead calls `refresh_side` directly and asserts `Ok(())`, which
    /// only the F23.14 "Refresh" early return - not the pre-existing failure
    /// path - produces.
    #[test]
    fn refresh_side_returns_ok_at_once_for_a_share_list_side() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.left.path = share_root.clone();
        state.left.floor = Some(share_root);

        assert_eq!(state.refresh_side(Side::Left, None), Ok(()));
    }

    /// Review fix-up (T173/Finding 61 BLOCKER): on a real Windows UNC share
    /// root, `Path::parent()` is `None` (same as a drive root), so
    /// `has_parent_row` must not fall back to `is_root`'s `!parent().
    /// is_none()` rule there - unlike every test above, which mounts a fake
    /// share on a tempdir (where `parent()` is always `Some`) and so never
    /// exercises this. This mounts a `Mount` whose `local_root` is a literal
    /// `\\srv\share\` and checks `has_parent_row` directly at that same
    /// path.
    #[cfg(windows)]
    #[test]
    fn has_parent_row_is_true_at_a_real_unc_share_root() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv\share\");
        state.mounts.add(Mount {
            share: ShareName {
                server: "srv".to_string(),
                share: "share".to_string(),
            },
            local_root: share_root.clone(),
            owned: false,
        });

        assert!(
            state.has_parent_row(&share_root),
            "a share root must still get a `[..]` row even though a real \
             UNC share root's `Path::parent()` is `None`"
        );
    }

    /// Tester-added, independent of `has_parent_row_is_true_at_a_real_unc_
    /// share_root` above: a different literal UNC fixture (`\\naska\Other`,
    /// the exact server/share Finding 61's own report hit live, not `\\srv\
    /// share`), and the expectation is re-derived from first principles -
    /// confirmed with a standalone `Path::new(r"\\naska\Other").parent()`
    /// probe before writing this assertion, rather than trusting
    /// `has_parent_row`'s own reasoning - instead of copied from the fix's
    /// doc comment. Also covers a trailing-separator spelling of the same
    /// root (must agree) and one level inside the share (already has a real
    /// OS parent, so this is a regression guard that merging in
    /// `mounts.is_network` did not somehow suppress the plain `!is_root`
    /// case for an ordinary subfolder).
    #[cfg(windows)]
    #[test]
    fn has_parent_row_end_to_end_for_a_different_real_unc_share_root_and_its_subfolder() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\naska\Other");
        state.mounts.add(Mount {
            share: ShareName {
                server: "naska".to_string(),
                share: "Other".to_string(),
            },
            local_root: share_root.clone(),
            owned: false,
        });

        assert_eq!(
            share_root.parent(),
            None,
            "sanity (independently re-derived, not assumed): a real UNC \
             share root has no OS parent"
        );
        assert!(
            state.has_parent_row(&share_root),
            "a share root must get a [..] row even though it has no OS parent"
        );

        let with_trailing_slash = PathBuf::from(r"\\naska\Other\");
        assert!(
            state.has_parent_row(&with_trailing_slash),
            "a trailing-separator spelling of the same root must agree"
        );

        let sub = share_root.join("docs");
        assert_eq!(
            sub.parent(),
            Some(share_root.as_path()),
            "sanity: one level inside the share already has a real OS parent"
        );
        assert!(
            state.has_parent_row(&sub),
            "an ordinary subfolder inside the share must still get a [..] row"
        );
    }

    /// Tester-added regression guard, independent fixture: an unmounted
    /// local drive root (built from this test's own tempdir rather than a
    /// hardcoded `C:\`, so it works on any drive letter) still gets no
    /// `[..]` row - the one case this task's `mounts.is_network(path) ||`
    /// addition must not flip, since a plain local drive root is neither
    /// inside a mount nor UNC-shaped.
    #[test]
    fn has_parent_row_is_still_false_at_an_unmounted_drive_root() {
        let (left_dir, _right_dir, state) = two_panel_state();
        let root: PathBuf = left_dir
            .path()
            .ancestors()
            .last()
            .expect("a root")
            .to_path_buf();
        assert_eq!(
            root.parent(),
            None,
            "sanity: a drive root has no OS parent either"
        );

        assert!(
            !state.has_parent_row(&root),
            "an unmounted local drive root must still have no [..] row"
        );

        // End-to-end agreement check: a real `PanelState::open` at that same
        // drive root (the actual `read_dir`/`is_root` path `AppState::
        // has_parent_row` is never even consulted for, since it is not
        // network) must not list a `[..]` row either.
        let panel = PanelState::open(root.clone()).expect("open the real drive root");
        assert!(
            !panel
                .entries
                .iter()
                .any(|entry| entry.kind == EntryKind::Parent),
            "a real drive root listing must contain no Parent row"
        );
    }

    /// A `Mounts` with one fake, already-open mount for `\\srv\share`,
    /// reached through `root` (a local folder standing in for the share -
    /// `Mount::local_path`'s non-UNC branch, the same shape `tests/net.rs`'s
    /// fake backend produces). Shared by `map_transfer_target`'s tests
    /// below.
    fn mounts_with_fake_share(root: &Path) -> Mounts {
        let mut mounts = Mounts::default();
        mounts.add(Mount {
            share: ShareName {
                server: "srv".to_string(),
                share: "share".to_string(),
            },
            local_root: root.to_path_buf(),
            owned: false,
        });
        mounts
    }

    /// `map_transfer_target`: UNC text with a trailing separator, for an
    /// open share, maps to the mount's local root with the trailing
    /// separator kept - `resolve_destination`'s "ends in a separator ->
    /// must already exist as a directory" rule depends on it still being
    /// there.
    #[test]
    fn map_transfer_target_keeps_trailing_separator_for_an_open_share() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mounts = mounts_with_fake_share(dir.path());

        let mapped = map_transfer_target(&mounts, r"\\srv\share\docs\").expect("should map");

        let mut expected = dir.path().join("docs").to_string_lossy().into_owned();
        expected.push(std::path::MAIN_SEPARATOR);
        assert_eq!(mapped, expected);
    }

    /// Same as above, but the typed UNC text has no trailing separator: the
    /// mapped local path gets none added either.
    #[test]
    fn map_transfer_target_adds_no_trailing_separator_when_the_input_has_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mounts = mounts_with_fake_share(dir.path());

        let mapped = map_transfer_target(&mounts, r"\\srv\share").expect("should map");

        assert_eq!(mapped, dir.path().to_string_lossy().into_owned());
        assert!(!mapped.ends_with(['\\', '/']));
    }

    /// Malformed UNC text (no share name after the server) gives
    /// `parse_unc`'s own F23.1 "share name is missing" message, not
    /// `map_transfer_target`'s own "is not open" text - the parse failure
    /// happens before any mount lookup.
    #[test]
    fn map_transfer_target_malformed_unc_gives_parse_unc_error_not_not_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mounts = mounts_with_fake_share(dir.path());

        let err = map_transfer_target(&mounts, r"\\srv").expect_err("should fail to parse");

        assert_eq!(err, parse_unc(r"\\srv").unwrap_err());
        assert!(
            !err.contains("is not open"),
            "a parse failure must not be reported as the \"is not open\" error: {err}"
        );
    }

    // ---- T126 (F34): `Command::CopyCurrentPath` --------------------------

    /// A directory under the cursor: the resolved path joins the entry's
    /// name onto the panel's own path.
    #[test]
    fn copy_current_path_on_a_directory_joins_its_name() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.left.cursor = idx;

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(
            state.pending_clipboard_text,
            Some(left_dir.path().join("sub").display().to_string())
        );
    }

    /// A file under the cursor: same join rule as a directory.
    #[test]
    fn copy_current_path_on_a_file_joins_its_name() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        std::fs::write(left_dir.path().join("a.txt"), b"x").expect("write a.txt");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::File)
            .expect("the panel should list the new file");
        state.left.cursor = idx;

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(
            state.pending_clipboard_text,
            Some(left_dir.path().join("a.txt").display().to_string())
        );
    }

    /// `..` with a real parent: the resolved path is `plan_up`'s own parent,
    /// not the panel's current path.
    #[test]
    fn copy_current_path_on_parent_with_a_parent_resolves_the_parent() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("a tempdir always has a real parent, so `..` is listed");
        state.left.cursor = idx;
        let expected = state.left.plan_up().expect("tempdir has a real parent").0;

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(
            state.pending_clipboard_text,
            Some(expected.display().to_string())
        );
    }

    /// `..` at a root with no parent (`plan_up` returns `None`): falls back
    /// to the panel's own path. The real app never actually lists a `..`
    /// row where `plan_up` is `None` (`read_dir`/`has_parent_row`/
    /// `share_entries` all leave it out there) - this hand-inserts a
    /// synthetic `..` row on the same share-list-shaped state
    /// `refresh_side_returns_ok_at_once_for_a_share_list_side` above uses,
    /// purely to exercise the defensive fallback this task's design calls
    /// for.
    #[test]
    fn copy_current_path_on_parent_at_a_root_falls_back_to_the_panels_own_path() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.left.path = share_root.clone();
        state.left.floor = Some(share_root.clone());
        state.left.entries = vec![Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.left.cursor = 0;
        assert_eq!(state.left.plan_up(), None, "floor == path must give None");

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(
            state.pending_clipboard_text,
            Some(share_root.display().to_string())
        );
    }

    /// An empty panel: falls back to the panel's own path, same as `..` at a
    /// root.
    #[test]
    fn copy_current_path_on_an_empty_panel_falls_back_to_the_panels_own_path() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.left.entries = Vec::new();
        state.left.cursor = 0;
        let expected = state.left.path.clone();

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(
            state.pending_clipboard_text,
            Some(expected.display().to_string())
        );
    }

    /// Ignored while a dialog is open, the same early-return guard every
    /// other `dispatch` arm already gets (`dispatch`'s own `if self.dialog.
    /// is_some() { return; }` at the top).
    #[test]
    fn copy_current_path_does_nothing_while_a_dialog_is_open() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });

        state.dispatch(Command::CopyCurrentPath);

        assert_eq!(state.pending_clipboard_text, None);
    }

    // ---- T127 (F35): `Command::SyncPanelPath` -----------------------------

    /// (a) dest = Left, source = Right: the source panel is active and its
    /// cursor sits on a subfolder, so the subfolder's own path - not the
    /// source's current folder - goes into `dest`. `self.active` (f) is
    /// untouched.
    #[test]
    fn sync_panel_path_left_uses_active_sources_subfolder_cursor() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        std::fs::create_dir(right_dir.path().join("sub")).expect("mkdir sub");
        state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
        let idx = state
            .right
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.right.cursor = idx;
        state.active = Side::Right;

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, right_dir.path().join("sub"));
        assert_eq!(
            state.active,
            Side::Right,
            "SyncPanelPath must never switch the active panel"
        );
    }

    /// (a) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_uses_active_sources_subfolder_cursor() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.left.cursor = idx;
        state.active = Side::Left;

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(state.right.path, left_dir.path().join("sub"));
        assert_eq!(
            state.active,
            Side::Left,
            "SyncPanelPath must never switch the active panel"
        );
    }

    /// (b) dest = Left, source = Right: the source is active and its cursor
    /// sits on `..` with a real parent - `dest` gets the resolved parent,
    /// not the source's current folder.
    #[test]
    fn sync_panel_path_left_uses_active_sources_parent_cursor() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let idx = state
            .right
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("a tempdir always has a real parent, so `..` is listed");
        state.right.cursor = idx;
        let expected = state.right.plan_up().expect("tempdir has a real parent").0;
        state.active = Side::Right;

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, expected);
        assert_eq!(state.active, Side::Right);
    }

    /// (b) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_uses_active_sources_parent_cursor() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("a tempdir always has a real parent, so `..` is listed");
        state.left.cursor = idx;
        let expected = state.left.plan_up().expect("tempdir has a real parent").0;
        state.active = Side::Left;

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(state.right.path, expected);
        assert_eq!(state.active, Side::Left);
    }

    /// (c) dest = Left, source = Right: the source is active but its cursor
    /// sits on `..` at a drive root, where `plan_up` is `None` (same case
    /// T126's own `copy_current_path_on_parent_at_a_root_...` test exercises)
    /// - `dest` falls back to the source's own current path, unchanged.
    #[test]
    fn sync_panel_path_left_source_active_parent_at_root_falls_back_to_sources_path() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        let root = right_dir
            .path()
            .ancestors()
            .last()
            .expect("a path always has a root")
            .to_path_buf();
        state.right.path = root.clone();
        state.right.floor = None;
        state.right.entries = vec![Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.right.cursor = 0;
        assert_eq!(state.right.plan_up(), None, "a drive root has no parent");
        state.active = Side::Right;

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, root);
        assert_eq!(state.active, Side::Right);
    }

    /// (c) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_source_active_parent_at_root_falls_back_to_sources_path() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let root = left_dir
            .path()
            .ancestors()
            .last()
            .expect("a path always has a root")
            .to_path_buf();
        state.left.path = root.clone();
        state.left.floor = None;
        state.left.entries = vec![Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.left.cursor = 0;
        assert_eq!(state.left.plan_up(), None, "a drive root has no parent");
        state.active = Side::Left;

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(state.right.path, root);
        assert_eq!(state.active, Side::Left);
    }

    /// (d) dest = Left, source = Right: the source is active but its cursor
    /// sits on a file - `dest` falls back to the source's own current path,
    /// unchanged.
    #[test]
    fn sync_panel_path_left_source_active_file_cursor_falls_back_to_sources_path() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        std::fs::write(right_dir.path().join("a.txt"), b"x").expect("write a.txt");
        state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
        let idx = state
            .right
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::File)
            .expect("the panel should list the new file");
        state.right.cursor = idx;
        state.active = Side::Right;
        let expected = state.right.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, expected);
        assert_eq!(state.active, Side::Right);
    }

    /// (d) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_source_active_file_cursor_falls_back_to_sources_path() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        std::fs::write(left_dir.path().join("a.txt"), b"x").expect("write a.txt");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::File)
            .expect("the panel should list the new file");
        state.left.cursor = idx;
        state.active = Side::Left;
        let expected = state.left.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(state.right.path, expected);
        assert_eq!(state.active, Side::Left);
    }

    /// (e) dest = Left, source = Right: `dest` (Left) is active instead of
    /// the source, so the source's cursor - even sitting on a subfolder - is
    /// ignored entirely: `dest` gets the source's own current path.
    #[test]
    fn sync_panel_path_left_source_not_active_uses_sources_own_path_despite_subfolder_cursor() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        std::fs::create_dir(right_dir.path().join("sub")).expect("mkdir sub");
        state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
        let idx = state
            .right
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.right.cursor = idx; // a subfolder cursor that must be ignored
        state.active = Side::Left; // dest is active, source is not
        let expected = state.right.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(
            state.left.path, expected,
            "the source's cursor must be ignored when the source isn't active"
        );
        assert_eq!(state.active, Side::Left);
    }

    /// (e) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_source_not_active_uses_sources_own_path_despite_subfolder_cursor() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        std::fs::create_dir(left_dir.path().join("sub")).expect("mkdir sub");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let idx = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.left.cursor = idx; // a subfolder cursor that must be ignored
        state.active = Side::Right; // dest is active, source is not
        let expected = state.left.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(
            state.right.path, expected,
            "the source's cursor must be ignored when the source isn't active"
        );
        assert_eq!(state.active, Side::Right);
    }

    /// (g) dest = Left, source = Right: the source's path no longer exists
    /// on disk, so `navigate` fails - `Dialog::Error` opens and `dest`'s
    /// panel is left untouched, exactly like `navigate_plan`'s own failures.
    #[test]
    fn sync_panel_path_left_navigate_failure_shows_error_and_leaves_dest_untouched() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        let gone = right_dir.path().to_path_buf();
        right_dir.close().expect("remove tempdir");
        state.active = Side::Left; // source (Right) is not active either
        let original_left_path = state.left.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Left));

        match &state.dialog {
            Some(Dialog::Error { message }) => {
                assert!(
                    message.contains(&gone.display().to_string()),
                    "expected the error to mention the missing path, got {message:?}"
                );
            }
            other => panic!("expected Dialog::Error, got {other:?}"),
        }
        assert_eq!(state.left.path, original_left_path);
        assert_eq!(state.active, Side::Left);
    }

    /// (g) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_navigate_failure_shows_error_and_leaves_dest_untouched() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let gone = left_dir.path().to_path_buf();
        left_dir.close().expect("remove tempdir");
        state.active = Side::Right; // source (Left) is not active either
        let original_right_path = state.right.path.clone();

        state.dispatch(Command::SyncPanelPath(Side::Right));

        match &state.dialog {
            Some(Dialog::Error { message }) => {
                assert!(
                    message.contains(&gone.display().to_string()),
                    "expected the error to mention the missing path, got {message:?}"
                );
            }
            other => panic!("expected Dialog::Error, got {other:?}"),
        }
        assert_eq!(state.right.path, original_right_path);
        assert_eq!(state.active, Side::Right);
    }

    /// Ignored while a dialog is open, the same early-return guard
    /// `Command::CopyCurrentPath` (T126) already gets.
    #[test]
    fn sync_panel_path_does_nothing_while_a_dialog_is_open() {
        let (_left_dir, right_dir, mut state) = two_panel_state();
        let original_left_path = state.left.path.clone();
        state.dialog = Some(Dialog::MkDir {
            text: String::new(),
            error: None,
        });

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, original_left_path);
        assert_eq!(state.right.path, right_dir.path());
    }

    /// `navigate`'s `Landing::Top` (F1.10, same as `select_drive`/
    /// `navigate_plan`) means `dest` lands on row 0 with marks cleared, not
    /// `Landing::Keep`'s "same index/name, marks on gone names dropped"
    /// refresh behaviour - the two are indistinguishable whenever `dest`'s
    /// pre-sync cursor is already 0 or the new listing has only one row, so
    /// this test deliberately avoids both: `dest` starts with its cursor on
    /// row 1 (marked), and the folder it syncs into has more than one row,
    /// so `Landing::Keep` would have clamped the old index to 1 unchanged
    /// instead of resetting it to 0.
    #[test]
    fn sync_panel_path_lands_dest_on_row_0_with_marks_cleared_not_keep() {
        let (left_dir, right_dir, mut state) = two_panel_state();
        std::fs::write(left_dir.path().join("old.txt"), b"x").expect("write old.txt");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        let old_idx = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "old.txt")
            .expect("old.txt listed");
        state.left.cursor = old_idx;
        state.left.toggle_mark_at(old_idx);
        assert!(state.left.is_marked(old_idx));
        assert_ne!(old_idx, 0, "the pre-sync cursor must not already be row 0");

        let sub = right_dir.path().join("sub");
        std::fs::create_dir(&sub).expect("mkdir sub");
        std::fs::write(sub.join("x.txt"), b"x").expect("write x.txt");
        std::fs::write(sub.join("y.txt"), b"y").expect("write y.txt");
        state.right = PanelState::open(right_dir.path().to_path_buf()).expect("reopen right");
        let sub_idx = state
            .right
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Dir)
            .expect("the panel should list the new subdirectory");
        state.right.cursor = sub_idx;
        state.active = Side::Right; // source is active, cursor on the subfolder

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.left.path, sub);
        assert!(
            state.left.entries.len() >= 2,
            "the new listing must have more than one row for this test to be meaningful"
        );
        assert_eq!(
            state.left.cursor, 0,
            "Landing::Top must land dest on row 0, not keep the old index"
        );
        assert!(
            !state.left.is_marked(0),
            "Landing::Top must clear dest's marks"
        );
    }

    // ---- Review fix-up (T127 finding 1): `source` showing a share list
    // (`\\srv`, `floor == path`) must mirror `enter_row`'s own handling of
    // that shape, not fall through to `plan_enter`/`navigate` ------------

    /// (h) dest = Left, source = Right: the source is a share-list panel but
    /// is *not* active, so its cursor (wherever it sits) is irrelevant - the
    /// fallback target is the share list itself (`\\srv`). Before the fix,
    /// this fell through to plain `navigate`, which cannot parse a bare
    /// server path and opened `Dialog::Error` instead; after the fix, `dest`
    /// gets the same `PendingKind::Shares` read `open_server`/`enter_row` on
    /// a server row would start, and no error dialog opens.
    #[test]
    fn sync_panel_path_left_source_share_list_not_active_starts_share_list_read() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.right.path = share_root.clone();
        state.right.floor = Some(share_root);
        state.right.entries = vec![Entry {
            name: "share".to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.right.cursor = 0;
        state.active = Side::Left; // dest is active, source (Right) is not

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(
            state.dialog, None,
            "a share list must not produce an error dialog"
        );
        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(pending.kind, PendingKind::Shares("srv".to_string())),
            None => panic!("expected a pending Shares read on the dest side"),
        }
        assert_eq!(state.active, Side::Left);
    }

    /// (h) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_source_share_list_not_active_starts_share_list_read() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.left.path = share_root.clone();
        state.left.floor = Some(share_root);
        state.left.entries = vec![Entry {
            name: "share".to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.left.cursor = 0;
        state.active = Side::Right; // dest is active, source (Left) is not

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(
            state.dialog, None,
            "a share list must not produce an error dialog"
        );
        match &state.net_pending[net_slot(Side::Right)] {
            Some(pending) => assert_eq!(pending.kind, PendingKind::Shares("srv".to_string())),
            None => panic!("expected a pending Shares read on the dest side"),
        }
        assert_eq!(state.active, Side::Right);
    }

    /// (i) dest = Left, source = Right: the source is a share-list panel and
    /// *is* active, with its cursor on a share row (`EntryKind::Dir`) - the
    /// same shape `enter_row` resolves via `open_unc`. Before the fix, this
    /// fell through to `plan_enter`/plain `navigate`, skipping the
    /// connect/credentials/mount-resolution flow `open_unc` gives; after the
    /// fix, `dest` gets the same `PendingKind::Open` read `enter_row` on
    /// that row would start.
    #[test]
    fn sync_panel_path_left_source_share_list_active_on_share_row_starts_open_unc() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.right.path = share_root.clone();
        state.right.floor = Some(share_root);
        state.right.entries = vec![Entry {
            name: "share".to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.right.cursor = 0;
        state.active = Side::Right; // source is active, cursor on the share row

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(state.dialog, None, "a known share row must not error");
        let expected_unc = UncPath {
            share: ShareName {
                server: "srv".to_string(),
                share: "share".to_string(),
            },
            rest: Vec::new(),
        };
        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(pending.kind, PendingKind::Open(expected_unc)),
            None => panic!("expected a pending Open read on the dest side"),
        }
        assert_eq!(state.active, Side::Right);
    }

    /// (i) mirrored: dest = Right, source = Left.
    #[test]
    fn sync_panel_path_right_source_share_list_active_on_share_row_starts_open_unc() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.left.path = share_root.clone();
        state.left.floor = Some(share_root);
        state.left.entries = vec![Entry {
            name: "share".to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: None,
            hidden: false,
        }];
        state.left.cursor = 0;
        state.active = Side::Left; // source is active, cursor on the share row

        state.dispatch(Command::SyncPanelPath(Side::Right));

        assert_eq!(state.dialog, None, "a known share row must not error");
        let expected_unc = UncPath {
            share: ShareName {
                server: "srv".to_string(),
                share: "share".to_string(),
            },
            rest: Vec::new(),
        };
        match &state.net_pending[net_slot(Side::Right)] {
            Some(pending) => assert_eq!(pending.kind, PendingKind::Open(expected_unc)),
            None => panic!("expected a pending Open read on the dest side"),
        }
        assert_eq!(state.active, Side::Left);
    }

    /// (i) variant: the source is a share-list panel and *is* active (unlike
    /// (h)), but its cursor is not on a share row - an empty share list, the
    /// shape distinct from (h) (`self.active == source` is `true` here, so
    /// the `.then()` closure in the dispatch arm actually runs, unlike (h)
    /// where it short-circuits on `false`) - so `share_row` is `None` just
    /// like (h), and `dest` falls through to the same `open_server` read.
    #[test]
    fn sync_panel_path_left_source_share_list_active_with_no_share_row_starts_share_list_read() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let share_root = PathBuf::from(r"\\srv");
        state.right.path = share_root.clone();
        state.right.floor = Some(share_root);
        state.right.entries = Vec::new(); // an empty share list: no rows at all
        state.right.cursor = 0;
        state.active = Side::Right; // source IS active, unlike (h)

        state.dispatch(Command::SyncPanelPath(Side::Left));

        assert_eq!(
            state.dialog, None,
            "a share list must not produce an error dialog"
        );
        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(pending.kind, PendingKind::Shares("srv".to_string())),
            None => panic!("expected a pending Shares read on the dest side"),
        }
        assert_eq!(state.active, Side::Right);
    }

    // ---- T186 review MAJOR (F40.8): `UnpackCancelGuard` genuinely sets
    // the cancel flag ----------------------------------------------------
    //
    // `tests/app.rs`'s own `a_new_navigation_while_an_unpack_is_pending_
    // cancels_it_with_no_viewer_opening` only proves the pre-existing
    // stale-id-drop mechanism (already true from T184 onward, whether or
    // not `UnpackCancelGuard::drop` does anything at all): a mutation that
    // made that `drop` impl a no-op still left the whole suite green.
    // These three tests instead read the cancel flag directly off the
    // (private) `PendingNav::unpack_cancel` field, which only a unit test
    // inside this module can reach - proving the flag itself, not just its
    // downstream effect, actually flips.

    /// A minimal, in-memory one-file archive index (never written to disk):
    /// every assertion below runs synchronously, before any real background
    /// `Unpack` job could finish, so there is nothing for a worker thread to
    /// read.
    fn one_file_archive_index(dir: &Path, member: &str) -> Arc<ArchiveIndex> {
        let file = dir.join("pack.zip");
        let members = vec![crate::archive::RawMember {
            index: 0,
            name: member.to_string(),
            is_dir: false,
            size: 4,
            modified: None,
            encrypted: false,
            skip: false,
        }];
        Arc::new(ArchiveIndex::from_members(
            file,
            crate::archive::ArchiveFormat::Zip,
            members,
        ))
    }

    /// Puts `state`'s left panel inside `index`'s own root listing - exactly
    /// what `apply_archive_result`'s `Opened` arm does once a real
    /// `navigate` into the archive lands, just applied synchronously with
    /// no worker thread - cursor on `member`'s row.
    fn enter_archive_index(state: &mut AppState, index: &Arc<ArchiveIndex>, member: &str) {
        let entries = index.list(&[]).expect("root must resolve");
        let path = archive_path(&index.file, &[]);
        state.left.archive = Some(index.clone());
        state.left.apply_listing(path, entries, Landing::Top);
        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.name == member)
            .unwrap_or_else(|| panic!("{member} must be listed at the archive's root"));
    }

    /// The cancel flag of whichever `Unpack` is currently pending for the
    /// left panel - panics if none is (every test below starts one first).
    fn unpack_cancel_flag(state: &AppState) -> Arc<AtomicBool> {
        state.net_pending[net_slot(Side::Left)]
            .as_ref()
            .and_then(|pending| pending.unpack_cancel.as_ref())
            .map(|guard| guard.0.clone())
            .expect("an Unpack must be pending with its own cancel guard")
    }

    #[test]
    fn unpack_cancel_flag_starts_false_and_flips_true_when_a_navigation_supersedes_it() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        state.dispatch(Command::View);
        let flag = unpack_cancel_flag(&state);
        assert!(
            !flag.load(Ordering::SeqCst),
            "the flag must not be set while this Unpack is still the current pending one"
        );

        // A navigation away from the panel (GoUp, out of the archive's own
        // root) supersedes the pending Unpack.
        state.dispatch(Command::GoUp);
        assert!(
            flag.load(Ordering::SeqCst),
            "a navigation superseding the pending Unpack must set its cancel flag"
        );
    }

    #[test]
    fn unpack_cancel_flag_flips_true_when_a_second_view_supersedes_it() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        state.dispatch(Command::View);
        let flag = unpack_cancel_flag(&state);
        assert!(!flag.load(Ordering::SeqCst));

        // A second View on the very same row starts a brand-new Unpack,
        // which must drop - and so cancel - the first one.
        state.dispatch(Command::View);
        assert!(
            flag.load(Ordering::SeqCst),
            "a second View on the same panel must cancel the first Unpack"
        );
    }

    /// Review MINOR 1: F40.8's own text - "another F3/Enter there cancels
    /// the extraction" - applies even when that second press turns out to
    /// be a no-op (here, F3 on the archive root's own `[..]` row), not only
    /// when it starts a fresh Unpack. `start_unpack` now clears the pending
    /// slot unconditionally, before any of its own early returns.
    #[test]
    fn f3_on_a_noop_row_in_the_same_panel_still_cancels_a_pending_unpack() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        state.dispatch(Command::View);
        let flag = unpack_cancel_flag(&state);
        assert!(!flag.load(Ordering::SeqCst));

        // Move the cursor to the `[..]` row - a no-op for F3 (F22.1/F40.4).
        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("the archive root has a `[..]` row");
        state.dispatch(Command::View);

        assert!(
            flag.load(Ordering::SeqCst),
            "F3 on a no-op row must still cancel a pending Unpack in the same panel"
        );
        assert!(
            state.left.archive.is_some(),
            "a no-op F3 press must not otherwise change the panel"
        );
    }

    /// Review MINOR 1 (round 3): the fix narrows `start_unpack`'s clear to a
    /// stale `PendingKind::Unpack` only - an unrelated pending navigation
    /// (here, a `List` read already in flight on the very same side, as if
    /// GoUp had just started reading the archive's share-hosted holding
    /// folder before it resolved) must survive an F3 press on a no-op row
    /// (the archive root's own `[..]`) in the same archive panel, exactly as
    /// a normal (non-archive) panel's F3 on an equivalent row would leave it
    /// alone (F22.1) - the unconditional clear from the previous round would
    /// have wrongly cancelled it.
    #[test]
    fn f3_on_a_noop_row_leaves_an_unrelated_pending_navigation_alone() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        let share = ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        };
        state.net_pending[net_slot(Side::Left)] = Some(pending_for_test(share.clone(), 7, None));

        // Move the cursor to the `[..]` row - a no-op for F3 (F22.1/F40.4).
        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("the archive root has a `[..]` row");
        state.dispatch(Command::View);

        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(
                pending.kind,
                PendingKind::List(share),
                "an unrelated pending navigation must survive a no-op F3 press \
                 on the same panel"
            ),
            None => panic!("a no-op F3 press must not clear an unrelated pending navigation"),
        }
    }

    /// `cancel_stale_unpack`'s own boundary (tester follow-up to review MINOR
    /// 1, round 3): the one existing test above only tries a stale
    /// `PendingKind::List` sitting in the slot. A `PendingKind::Open` can
    /// plausibly be the one actually pending at the moment of a no-op F3
    /// press too - e.g. a share connect started for an archive reached
    /// through `\\srv\share\pack.zip`, not yet resolved, while the user
    /// presses F3 on the `[..]` row of an *already*-open archive on the same
    /// panel's other side... in practice `navigate`'s own synchronous-apply
    /// rule means an already-open archive panel's pending slot is only ever
    /// genuinely free or holding its own `Unpack`, never a live `Open` at
    /// the same time - but `cancel_stale_unpack`'s own `matches!` guard must
    /// still get this right regardless of how the slot got into that shape,
    /// since nothing enforces that invariant structurally. Same assertion
    /// shape as the `List` version: the `Open` pending must survive.
    #[test]
    fn f3_on_a_noop_row_leaves_an_open_pending_navigation_alone() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        let share = ShareName {
            server: "srv".to_string(),
            share: "share".to_string(),
        };
        let unc = UncPath {
            share: share.clone(),
            rest: Vec::new(),
        };
        state.net_pending[net_slot(Side::Left)] =
            Some(pending_for_test(share, 9, Some(unc.clone())));

        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("the archive root has a `[..]` row");
        state.dispatch(Command::View);

        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(
                pending.kind,
                PendingKind::Open(unc),
                "an unrelated pending Open navigation must survive a no-op F3 press"
            ),
            None => panic!("a no-op F3 press must not clear an unrelated pending Open"),
        }
    }

    /// `cancel_stale_unpack`'s own boundary, continued: a stale
    /// `PendingKind::Shares` (F23.14's own server-shares listing) sitting in
    /// the slot - the scenario the task text raises explicitly ("starting to
    /// connect to a share, then entering an archive on that share, then
    /// pressing a no-op F3 before the connect finishes" is this shape, one
    /// step earlier than `Open`) - must survive a no-op F3 press on the same
    /// panel exactly like `List`/`Open` do above.
    #[test]
    fn f3_on_a_noop_row_leaves_a_shares_pending_navigation_alone() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        let mut pending = PendingNav::new(
            PendingKind::Shares("srv".to_string()),
            "\\\\srv".to_string(),
            Landing::Top,
            None,
            "Reading \\\\srv...".to_string(),
        );
        pending.id = 11;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("the archive root has a `[..]` row");
        state.dispatch(Command::View);

        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(
                pending.kind,
                PendingKind::Shares("srv".to_string()),
                "an unrelated pending Shares navigation must survive a no-op F3 press"
            ),
            None => panic!("a no-op F3 press must not clear an unrelated pending Shares"),
        }
    }

    /// `cancel_stale_unpack`'s own boundary, continued: a stale
    /// `PendingKind::Archive` (T184's own "locating and reading an archive"
    /// pending, e.g. for a *second*, not-yet-resolved archive reached from
    /// one of this archive's own rows, or from the other panel racing on the
    /// same side - however it got there) must survive a no-op F3 press too.
    #[test]
    fn f3_on_a_noop_row_leaves_an_archive_pending_navigation_alone() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        let index = one_file_archive_index(left_dir.path(), "readme.txt");
        enter_archive_index(&mut state, &index, "readme.txt");

        let other_archive = left_dir.path().join("other.zip");
        let mut pending = PendingNav::new(
            PendingKind::Archive(other_archive.clone()),
            other_archive.display().to_string(),
            Landing::Top,
            None,
            format!("Reading {}...", other_archive.display()),
        );
        pending.id = 13;
        state.net_pending[net_slot(Side::Left)] = Some(pending);

        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.kind == EntryKind::Parent)
            .expect("the archive root has a `[..]` row");
        state.dispatch(Command::View);

        match &state.net_pending[net_slot(Side::Left)] {
            Some(pending) => assert_eq!(
                pending.kind,
                PendingKind::Archive(other_archive),
                "an unrelated pending Archive navigation must survive a no-op F3 press"
            ),
            None => panic!("a no-op F3 press must not clear an unrelated pending Archive"),
        }
    }

    // ---- T212 (F42): app wiring - Viewer::embed, the launch thread,
    // poll_embeds, close_viewer's release, release_all_embeds -----------

    /// T212's own fake [`ExternalAppHost`] - deliberately a fresh one, not
    /// shared with `viewer::embed`'s own `#[cfg(test)]` fake or
    /// `tests/viewer_embed.rs`'s, per this project's tester convention of
    /// never leaning on a previous round's own fake. `launch` is the one
    /// method actually invoked from a real background thread here
    /// (`AppState::embed_host_window` spawns one, 5.22 "Launching") - every
    /// other method mirrors `viewer::embed`'s own fake's shape.
    struct FakeAppHost {
        launch_result: Mutex<Option<Result<LaunchedApp, HostError>>>,
        /// The default `launch` result's own `pid` (when `launch_result`
        /// was never scripted) - a fresh one per call, so two viewers
        /// launched through the same shared fake (the `release_all_embeds`
        /// test) get distinct `LaunchedApp`s and so distinct `poll_calls`
        /// keys below, exactly as two real, independent processes would.
        next_pid: Mutex<u32>,
        /// Review round 1 (MAJOR 1): when `true`, `launch` panics instead
        /// of returning - proving `embed_host_window`'s background thread
        /// catches that rather than silently dropping the result forever.
        panic_on_launch: Mutex<bool>,
        /// Review round 1 (MINOR 4): when `Some`, `launch` blocks on this
        /// receiver before doing anything else, so a test can close the
        /// viewer while the background thread is provably still in
        /// `launch` itself, then release the gate and observe what happens
        /// once the (now-late) result actually lands.
        launch_gate: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        find_window_at_poll: Mutex<Option<u32>>,
        /// `find_window`'s own poll count, *per `LaunchedApp::pid`* (not a
        /// single shared counter) - so scripting "found on poll 3" for one
        /// session's `LaunchedApp` is never thrown off by another session's
        /// own `find_window` calls on the same fake.
        poll_calls: Mutex<HashMap<u32, u32>>,
        exited: Mutex<bool>,
        embed_err: Mutex<Option<HostError>>,
        is_alive_result: Mutex<bool>,
        calls: Mutex<Vec<String>>,
    }

    impl FakeAppHost {
        fn new() -> Self {
            Self {
                launch_result: Mutex::new(None),
                next_pid: Mutex::new(1000),
                panic_on_launch: Mutex::new(false),
                launch_gate: Mutex::new(None),
                find_window_at_poll: Mutex::new(None),
                poll_calls: Mutex::new(HashMap::new()),
                exited: Mutex::new(false),
                embed_err: Mutex::new(None),
                is_alive_result: Mutex::new(true),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }

        fn clear_calls(&self) {
            self.calls.lock().unwrap().clear();
        }

        /// Scripts `launch`'s own result for its *next* call; consumed once
        /// (`Option::take`). Defaults to `Ok` with a fresh `pid` when never
        /// called.
        fn set_launch_result(&self, r: Result<LaunchedApp, HostError>) {
            *self.launch_result.lock().unwrap() = Some(r);
        }

        /// Review round 1 (MAJOR 1): makes the next `launch` call panic
        /// instead of returning.
        fn set_panic_on_launch(&self, v: bool) {
            *self.panic_on_launch.lock().unwrap() = v;
        }

        /// Review round 1 (MINOR 4): the next `launch` call blocks until
        /// the returned `Sender` is sent to (or dropped).
        fn gate_launch(&self) -> std::sync::mpsc::Sender<()> {
            let (tx, rx) = std::sync::mpsc::channel();
            *self.launch_gate.lock().unwrap() = Some(rx);
            tx
        }

        fn set_find_window_at_poll(&self, poll: u32) {
            *self.find_window_at_poll.lock().unwrap() = Some(poll);
        }

        fn set_exited(&self, v: bool) {
            *self.exited.lock().unwrap() = v;
        }

        fn set_embed_err(&self, e: HostError) {
            *self.embed_err.lock().unwrap() = Some(e);
        }

        /// Review round 1 (MAJOR 2): was a dead knob (set, never read) -
        /// this is the missing setter that actually lets a test drive
        /// `is_alive` to `false` and reach `EmbedState::Closed`.
        fn set_is_alive(&self, v: bool) {
            *self.is_alive_result.lock().unwrap() = v;
        }
    }

    impl ExternalAppHost for FakeAppHost {
        fn supported(&self) -> bool {
            true
        }

        fn launch(&self, file: &Path, cwd: &Path) -> Result<LaunchedApp, HostError> {
            // MINOR 4: block here, before anything else is recorded, so a
            // gated test can be sure the background thread is still inside
            // `launch` itself while it closes the viewer.
            if let Some(rx) = self.launch_gate.lock().unwrap().take() {
                let _ = rx.recv();
            }
            // MAJOR 1: a scripted panic, to prove the caller's own
            // `catch_unwind` (not this fake) is what keeps the session from
            // getting stuck.
            if *self.panic_on_launch.lock().unwrap() {
                panic!("FakeAppHost: scripted launch panic");
            }
            // MINOR 5: records `cwd` too, not just `file` - 5.22 "Launching"
            // says `cwd` is the file's own folder.
            self.calls.lock().unwrap().push(format!(
                "launch({}, cwd={})",
                file.display(),
                cwd.display()
            ));
            if let Some(r) = self.launch_result.lock().unwrap().take() {
                return r;
            }
            let mut next_pid = self.next_pid.lock().unwrap();
            let pid = *next_pid;
            *next_pid += 1;
            Ok(LaunchedApp::new(Some(pid)))
        }

        fn handler_is_packaged(&self, _file: &Path) -> bool {
            false
        }

        fn own_foreground_window(&self, _title: &str) -> Option<HostWindow> {
            None
        }

        fn own_windows_titled(&self, _title: &str) -> Vec<HostWindow> {
            Vec::new()
        }

        fn find_window(&self, app: &LaunchedApp) -> Option<ForeignWindow> {
            let key = app.pid.unwrap_or(0);
            let n = {
                let mut calls = self.poll_calls.lock().unwrap();
                let entry = calls.entry(key).or_insert(0);
                *entry += 1;
                *entry
            };
            let target = *self.find_window_at_poll.lock().unwrap();
            let found = target == Some(n);
            self.calls
                .lock()
                .unwrap()
                .push(format!("find_window(pid {key}, poll {n}) -> {found}"));
            found.then_some(ForeignWindow(1))
        }

        fn has_exited(&self, _app: &LaunchedApp) -> bool {
            *self.exited.lock().unwrap()
        }

        fn embed(
            &self,
            child: ForeignWindow,
            parent: HostWindow,
        ) -> Result<EmbedHandle, HostError> {
            let result = match self.embed_err.lock().unwrap().clone() {
                Some(e) => Err(e),
                None => Ok(EmbedHandle::new(child)),
            };
            self.calls
                .lock()
                .unwrap()
                .push(format!("embed({child:?}, {parent:?}) -> {result:?}"));
            result
        }

        fn place(&self, h: &EmbedHandle, rect: PhysRect) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("place({:?}, {rect:?})", h.window));
        }

        fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
            self.calls.lock().unwrap().push("is_alive".to_string());
            *self.is_alive_result.lock().unwrap()
        }

        fn release(&self, h: EmbedHandle) {
            self.calls
                .lock()
                .unwrap()
                .push(format!("release({:?})", h.window));
        }
    }

    /// Writes `name` into `dir` and opens a fresh left panel on it with the
    /// cursor already on that row - the shared setup every dispatch-driven
    /// T212 test below starts from.
    fn two_panel_state_with_left_file(
        name: &str,
        contents: &[u8],
    ) -> (tempfile::TempDir, tempfile::TempDir, AppState) {
        let (left_dir, right_dir, mut state) = two_panel_state();
        std::fs::write(left_dir.path().join(name), contents).expect("write file");
        state.left = PanelState::open(left_dir.path().to_path_buf()).expect("reopen left");
        state.left.cursor = state
            .left
            .entries
            .iter()
            .position(|e| e.name == name)
            .unwrap_or_else(|| panic!("{name} must be listed"));
        (left_dir, right_dir, state)
    }

    /// A fresh temp directory holding one file named exactly `name` (so a
    /// test can assert on F42's own literal messages, which always name the
    /// file by its real/shown name, never a test-only mangled one). The
    /// `TempDir` must be kept alive (bound to a variable) for as long as the
    /// returned path is used - it deletes the directory (and so the file)
    /// on drop.
    fn temp_named_file(name: &str, contents: &[u8]) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join(name);
        std::fs::write(&path, contents).expect("write temp file");
        (dir, path)
    }

    /// Spins `state.poll_embeds` (real wall-clock `Instant`s, since a real
    /// background thread is what `AppState::embed_host_window` actually
    /// spawns) until viewer `id`'s own `embed` session has left
    /// `EmbedState::Launching` - i.e. until the background `host.launch`
    /// thread's result has actually landed and been applied.
    fn wait_until_embed_left_launching(state: &mut AppState, id: u64, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        loop {
            state.poll_embeds(Instant::now());
            let viewer = state
                .viewers
                .iter()
                .find(|v| v.id == id)
                .expect("the viewer must still be open");
            let session = viewer
                .embed
                .as_ref()
                .expect("the viewer must still be embedding");
            if !matches!(session.state, EmbedState::Launching) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the background launch thread to finish"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn embed_state_of(state: &AppState, id: u64) -> &EmbedState {
        &state
            .viewers
            .iter()
            .find(|v| v.id == id)
            .expect("viewer must still be open")
            .embed
            .as_ref()
            .expect("viewer must still be embedding")
            .state
    }

    /// F42.12 example 1: a plain text file never embeds, even with the
    /// setting on and a fake host installed - `is_embeddable_name` rules it
    /// out before `app_host` is ever consulted.
    #[test]
    fn f42_12_text_file_opens_in_text_mode_with_no_launch() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();
        state.settings.programs.embed_external_viewers = true;

        let (_dir, file) = temp_named_file("notes.txt", b"hello");
        state.open_internal_viewer(file);

        assert_eq!(state.viewers.len(), 1);
        assert!(
            state.viewers[0].embed.is_none(),
            "notes.txt is not one of F42.3's types"
        );
        assert!(
            host.calls().is_empty(),
            "the fake host must never be consulted for a non-embeddable file"
        );
    }

    /// F42.12: `photo.jpg` with the setting off never embeds.
    #[test]
    fn f42_12_photo_jpg_stays_text_mode_with_the_setting_off() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();
        // `embed_external_viewers` left at its default `false`.

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);

        assert_eq!(state.viewers.len(), 1);
        assert!(state.viewers[0].embed.is_none());
        assert!(host.calls().is_empty());
    }

    /// F42.12: with `NoAppHost` (`AppState::new`'s own default, F42.11),
    /// `photo.jpg` stays Text mode even with the setting on.
    #[test]
    fn f42_12_photo_jpg_stays_text_mode_with_the_default_no_app_host() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        // `state.app_host` is left at its `NoAppHost` default.

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);

        assert_eq!(state.viewers.len(), 1);
        assert!(
            state.viewers[0].embed.is_none(),
            "NoAppHost::supported() is false"
        );
    }

    /// F42.12: `setup.exe` stays Text mode and is never handed to the
    /// embed host - F42.10's "F42 can never run a program" invariant, from
    /// the app-wiring side.
    #[test]
    fn f42_12_setup_exe_stays_text_mode_and_never_launches() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();
        state.settings.programs.embed_external_viewers = true;

        let (_dir, file) = temp_named_file("setup.exe", b"MZ");
        state.open_internal_viewer(file);

        assert_eq!(state.viewers.len(), 1);
        assert!(state.viewers[0].embed.is_none());
        assert!(host.calls().is_empty());
    }

    /// F42.12: `photo.jpg` with `Viewer` set to `notepad.exe` runs the
    /// external program instead (F36.2/F42.2 condition 1) - no built-in
    /// viewer opens at all, and the embed host is never even asked.
    #[test]
    fn f42_12_photo_jpg_with_a_viewer_program_set_never_touches_the_embed_host() {
        let (_left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("photo.jpg", b"bytes");
        state.settings.programs.embed_external_viewers = true;
        state.settings.programs.viewer = "notepad.exe".to_string();
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        struct RecordingLauncher {
            requests: Arc<Mutex<Vec<LaunchRequest>>>,
        }
        impl Launcher for RecordingLauncher {
            fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
                self.requests.lock().unwrap().push(request.clone());
                Ok(())
            }
        }
        let requests = Arc::new(Mutex::new(Vec::new()));
        state.launcher = Box::new(RecordingLauncher {
            requests: requests.clone(),
        });

        state.dispatch(Command::View);

        assert_eq!(
            state.viewers.len(),
            0,
            "a Viewer program set must never open the built-in viewer"
        );
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert!(
            host.calls().is_empty(),
            "F42.2 condition 1: a custom Viewer always wins, before F42 is ever consulted"
        );
    }

    /// Installs a `RecordingLauncher` on `state` and returns the shared
    /// `Vec` it appends every launched `LaunchRequest` to. Added by the
    /// tester (Q74 bug-fix acceptance pass) to drive the *full*
    /// request-building pipeline - `AppState::dispatch` down through
    /// `open_entered_file`/`open_cursor_file` and `launch::file_request` -
    /// rather than calling `launch::file_request` directly, so these tests
    /// prove the real F38/F22 entry points classify a file path correctly,
    /// not just the pure helper in isolation.
    fn install_recording_launcher(state: &mut AppState) -> Arc<Mutex<Vec<LaunchRequest>>> {
        struct RecordingLauncher {
            requests: Arc<Mutex<Vec<LaunchRequest>>>,
        }
        impl Launcher for RecordingLauncher {
            fn launch(&self, request: &LaunchRequest) -> Result<(), String> {
                self.requests.lock().unwrap().push(request.clone());
                Ok(())
            }
        }
        let requests = Arc::new(Mutex::new(Vec::new()));
        state.launcher = Box::new(RecordingLauncher {
            requests: requests.clone(),
        });
        requests
    }

    /// Q74 bug-fix acceptance (tester, independent pass): Enter (F38) on a
    /// file whose real on-disk name is shaped like a `%NAME%` environment
    /// reference goes, through the real `Command::Enter` ->
    /// `open_entered_file` path (never a hand-built request), to
    /// `LaunchRequest::Associated` carrying that exact literal name as data.
    /// `launch::start_line` on that very request still emits the fixed
    /// `%COMMANDER_LAUNCH_FILE%` placeholder, never the file's own text, so
    /// the full pipeline, not just `start_line`/`launch_file` tested in
    /// isolation, resolves to the env-var mechanism.
    #[test]
    fn enter_on_a_percent_named_file_routes_it_through_the_env_var_end_to_end() {
        let (_left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("report%TEMP%.txt", b"data");
        let requests = install_recording_launcher(&mut state);

        state.dispatch(Command::Enter);

        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            LaunchRequest::Associated { file, .. } => {
                assert_eq!(file.file_name().unwrap(), "report%TEMP%.txt");
            }
            other => panic!("expected Associated, got {other:?}"),
        }
        assert_eq!(
            launch::start_line(&recorded[0]),
            r#"start "" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Q74 bug-fix acceptance: F4 with no `Editor` setting (the association,
    /// same request shape as Enter) on a `%NAME%`-shaped file name, through
    /// the real `Command::Edit` -> `open_cursor_file(OpenKey::Edit)` path.
    #[test]
    fn f4_with_no_editor_set_routes_a_percent_named_file_through_the_env_var_end_to_end() {
        let (_left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("100%done.txt", b"data");
        // `state.settings.programs.editor` is left at its default (empty) -
        // F22.3's program-file check does not apply (`.txt` is never a
        // program extension), so this reaches the launcher.
        let requests = install_recording_launcher(&mut state);

        state.dispatch(Command::Edit);

        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            LaunchRequest::Associated { file, .. } => {
                assert_eq!(file.file_name().unwrap(), "100%done.txt");
            }
            other => panic!("expected Associated, got {other:?}"),
        }
        assert_eq!(
            launch::start_line(&recorded[0]),
            r#"start "" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Q74 bug-fix acceptance: F3 with a custom `Viewer` program set, on a
    /// `%NAME%`-shaped file name, through the real `Command::View` ->
    /// `open_cursor_file(OpenKey::View)` path - the `Program{File}` shape,
    /// distinct from the `Associated` shape the two tests above exercise,
    /// also resolves to the env-var placeholder end to end.
    #[test]
    fn f3_with_a_viewer_program_routes_a_percent_named_file_through_the_env_var_end_to_end() {
        let (_left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("report%TEMP%_%HOMEPATH%.txt", b"data");
        state.settings.programs.viewer = "notepad.exe".to_string();
        let requests = install_recording_launcher(&mut state);

        state.dispatch(Command::View);

        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        match &recorded[0] {
            LaunchRequest::Program { program, args, .. } => {
                assert_eq!(program, Path::new("notepad.exe"));
                match args {
                    launch::LaunchArgs::File(file) => {
                        assert_eq!(file.file_name().unwrap(), "report%TEMP%_%HOMEPATH%.txt");
                    }
                    other => panic!("expected LaunchArgs::File, got {other:?}"),
                }
            }
            other => panic!("expected Program, got {other:?}"),
        }
        assert_eq!(
            launch::start_line(&recorded[0]),
            r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Q74 bug-fix acceptance: F4 with a custom `Editor` program set behaves
    /// the same way as F3's custom program above (`Program{File}`), through
    /// `Command::Edit` -> `open_cursor_file(OpenKey::Edit)`.
    #[test]
    fn f4_with_an_editor_program_routes_a_percent_named_file_through_the_env_var_end_to_end() {
        let (_left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("résumé%TEMP%日本語.txt", b"data");
        state.settings.programs.editor = "notepad.exe".to_string();
        let requests = install_recording_launcher(&mut state);

        state.dispatch(Command::Edit);

        let recorded = requests.lock().unwrap();
        assert_eq!(recorded.len(), 1);
        assert_eq!(
            launch::start_line(&recorded[0]),
            r#"start "" "notepad.exe" "%COMMANDER_LAUNCH_FILE%""#
        );
    }

    /// Q74 bug-fix acceptance: the terminal's own `Arguments:` text
    /// (`LaunchArgs::Raw`) is the deliberately-unfixed case - it is shell
    /// text, not a real file path, so a literal `%NAME%` in it is expected
    /// to still expand the way a real `cmd` prompt would (F21.9/Q74 cost
    /// (b)). This drives it through the real `terminal_request` builder
    /// (not a hand-built `LaunchRequest`) to confirm that pipeline still
    /// produces ordinary, unescaped `%`-text, clearly distinct from the
    /// `Program{File}`/`Associated` cases above, which this bug fix now
    /// protects.
    #[test]
    fn terminal_request_pipeline_leaves_a_percent_pattern_in_raw_arguments_unprotected() {
        let cwd = Path::new(r"D:\Code\proj");
        let comspec = Path::new(r"C:\Windows\system32\cmd.exe");
        let request = launch::terminal_request(
            &crate::settings::ProgramSettings::default(),
            "echo %TEMP%",
            cwd,
            comspec,
        );
        assert_eq!(
            launch::start_line(&request),
            r#"start "" "C:\Windows\system32\cmd.exe" /K echo %TEMP%"#,
            "Raw arguments keep `%` unescaped, unlike a real file path"
        );
    }

    /// F36.3/F42.2: a file deleted since the last refresh gives its usual
    /// error, and neither opens a viewer nor ever asks the embed host
    /// anything.
    #[test]
    fn f42_2_missing_file_error_comes_before_any_launch_attempt() {
        let (left_dir, _right_dir, mut state) =
            two_panel_state_with_left_file("photo.jpg", b"bytes");
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        std::fs::remove_file(left_dir.path().join("photo.jpg")).expect("remove photo.jpg");

        state.dispatch(Command::View);

        assert!(
            state.viewers.is_empty(),
            "no viewer must open for a missing file"
        );
        assert!(
            host.calls().is_empty(),
            "F36.3's error must come before any F42 launch attempt"
        );
        assert!(
            matches!(state.dialog, Some(Dialog::Error { .. })),
            "the F22.6/F36.3 missing-file error must still show"
        );
    }

    /// F42.12: `photo.jpg` launches, the fake reports its window after 3
    /// polls (embedding it), and closing the viewer releases it - the
    /// app-level parts of F42.12's main example (the exact `place()` pixel
    /// geometry is `ui/viewer_view.rs`'s own job, T213).
    #[test]
    fn f42_12_photo_jpg_launches_embeds_after_three_polls_then_releases_on_close() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_find_window_at_poll(3);
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file.clone());
        assert_eq!(state.viewers.len(), 1);
        let id = state.viewers[0].id;
        {
            let session = state.viewers[0].embed.as_ref().expect("must embed");
            assert!(matches!(session.state, EmbedState::WaitingForHost { .. }));
            assert_eq!(
                session.message(),
                Some(format!(
                    "Opening {} with its default application...",
                    file.file_name().unwrap().to_string_lossy()
                ))
            );
        }

        // T213 (not yet landed) is normally what reports the viewer's own
        // native window each frame; T212 only wires `embed_host_window`
        // itself up, so the test plays that part directly.
        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        assert_eq!(
            host.calls()
                .iter()
                .filter(|c| c.starts_with("launch("))
                .count(),
            1,
            "exactly one launch: {:?}",
            host.calls()
        );
        assert!(matches!(
            embed_state_of(&state, id),
            EmbedState::Searching { .. }
        ));

        let now = Instant::now();
        for i in 1..=3u64 {
            state.poll_embeds(now + Duration::from_millis(i));
        }
        assert!(matches!(
            embed_state_of(&state, id),
            EmbedState::Embedded { .. }
        ));
        assert!(host.calls().iter().any(|c| c.starts_with("embed(")));

        state.close_viewer(id);
        assert!(state.viewers.is_empty());
        assert!(
            host.calls().iter().any(|c| c.starts_with("release(")),
            "closing an Embedded viewer must release it: {:?}",
            host.calls()
        );
    }

    /// Review round 1 (MINOR 5): checks `launch`'s own arguments precisely
    /// (5.22 "Launching": `cwd` is the file's own folder) - every other
    /// test here only counts `launch(` calls, never the exact file/cwd.
    #[test]
    fn f42_launch_receives_the_opened_files_own_path_and_its_parent_as_cwd() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file.clone());
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        let expected = format!(
            "launch({}, cwd={})",
            file.display(),
            file.parent().unwrap().display()
        );
        assert!(
            host.calls().iter().any(|c| c == &expected),
            "expected {expected:?} among {:?}",
            host.calls()
        );
    }

    /// F42.12: `paper.pdf`'s process exits after 1 poll with no window ever
    /// found - falls back, and `embed()` is never called.
    #[test]
    fn f42_12_paper_pdf_process_exits_before_a_window_is_found_falls_back() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("paper.pdf", b"%PDF");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        host.set_exited(true);
        state.poll_embeds(Instant::now());

        assert!(matches!(embed_state_of(&state, id), EmbedState::Fallback));
        let viewer = state.viewers.iter().find(|v| v.id == id).unwrap();
        assert_eq!(
            viewer.embed.as_ref().unwrap().message(),
            Some(
                "paper.pdf could not be shown inside this window, so it opened in its own window."
                    .to_string()
            )
        );
        assert!(host.calls().iter().all(|c| !c.starts_with("embed(")));
    }

    /// F42.12: `clip.mp4` never gets a window found at all, so searching
    /// times out at `EMBED_FIND_TIMEOUT` - falls back, and stays Fallback
    /// (no `embed()` call) even if the fake would then report a window.
    #[test]
    fn f42_12_clip_mp4_times_out_with_no_window_ever_found() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("clip.mp4", b"movie");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        let since = match embed_state_of(&state, id) {
            EmbedState::Searching { since, .. } => *since,
            other => panic!("expected Searching, got {other:?}"),
        };

        state.poll_embeds(since + Duration::from_millis(9_999));
        assert!(
            matches!(embed_state_of(&state, id), EmbedState::Searching { .. }),
            "9.999s must not yet time out"
        );
        state.poll_embeds(since + Duration::from_secs(10));
        assert!(matches!(embed_state_of(&state, id), EmbedState::Fallback));

        // Even if the window then "shows up", Fallback is final.
        host.set_find_window_at_poll(1_000_000);
        state.poll_embeds(since + Duration::from_secs(20));
        assert!(matches!(embed_state_of(&state, id), EmbedState::Fallback));
        assert!(host.calls().iter().all(|c| !c.starts_with("embed(")));
    }

    /// F42.12: `embed()` itself fails (`AccessDenied`) - falls back, and
    /// nothing more is ever recorded for that window (no `place`/`release`).
    #[test]
    fn f42_12_embed_error_falls_back_with_nothing_more_for_the_window() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_find_window_at_poll(1);
        host.set_embed_err(HostError::AccessDenied);
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));
        state.poll_embeds(Instant::now());

        assert!(matches!(embed_state_of(&state, id), EmbedState::Fallback));
        let leftover: Vec<_> = host
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("place(") || c.starts_with("release("))
            .collect();
        assert!(
            leftover.is_empty(),
            "nothing more for the window once embed() itself failed: {leftover:?}"
        );
    }

    /// The background launch thread's `Err` result (Q235) is forwarded into
    /// `on_launched` exactly like `Ok` - the app wiring must not only know
    /// how to handle a successful launch.
    ///
    /// *Changed (ux review follow-up to T213):* `HostError::Cancelled` now
    /// moves to the dedicated `EmbedState::Cancelled`, not `Failed` - the
    /// user closing the "How do you want to open this file?" prompt is
    /// their own choice, not a failure, so the viewer UI must not paint it
    /// in the error colour the way a genuine `Failed` launch error is. This
    /// test's own name and assertion follow that split; `embed.rs`'s and
    /// `viewer_view.rs`'s own tests cover a genuine `Failed` launch error
    /// through the background thread (`f42_a_panic_inside_launch_itself_
    /// still_reaches_failed_not_stuck_forever`, right below, already does
    /// so for this module).
    #[test]
    fn f42_launch_cancelled_from_the_background_thread_moves_to_cancelled() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_launch_result(Err(HostError::Cancelled));
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        assert!(matches!(
            embed_state_of(&state, id),
            EmbedState::Cancelled(_)
        ));
        let viewer = state.viewers.iter().find(|v| v.id == id).unwrap();
        assert_eq!(
            viewer.embed.as_ref().unwrap().message(),
            Some("No application was chosen to open photo.jpg.".to_string())
        );
    }

    /// F42.12's last example: closing the main window with two embedded
    /// viewers releases each exactly once.
    #[test]
    fn f42_12_release_all_embeds_releases_every_embedded_viewer_once() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_find_window_at_poll(1);
        state.app_host = host.clone();

        let dir = tempfile::tempdir().expect("tempdir");
        let a = dir.path().join("a.jpg");
        let b = dir.path().join("b.jpg");
        std::fs::write(&a, b"1").expect("write a");
        std::fs::write(&b, b"2").expect("write b");

        state.open_internal_viewer(a);
        state.open_internal_viewer(b);
        assert_eq!(state.viewers.len(), 2);
        let ids: Vec<u64> = state.viewers.iter().map(|v| v.id).collect();

        for &id in &ids {
            state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
            wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));
            state.poll_embeds(Instant::now());
            assert!(
                matches!(embed_state_of(&state, id), EmbedState::Embedded { .. }),
                "viewer {id} must be Embedded before release_all_embeds"
            );
        }

        state.release_all_embeds();

        let releases = host
            .calls()
            .into_iter()
            .filter(|c| c.starts_with("release("))
            .count();
        assert_eq!(
            releases, 2,
            "release must be called once for each embedded viewer"
        );
        assert_eq!(
            state.viewers.len(),
            2,
            "release_all_embeds must not close the viewers themselves"
        );
        for id in ids {
            assert!(
                state
                    .viewers
                    .iter()
                    .find(|v| v.id == id)
                    .unwrap()
                    .embed
                    .is_none(),
                "release_all_embeds must take embed, leaving nothing left to release again"
            );
        }
    }

    /// Required by T212's own task text: an archive member is judged by its
    /// own shown name (the member's path inside the archive), not the
    /// temporary extracted copy's path - driven directly through
    /// `finish_unpack`, `UnpackFor::View`'s own success path (5.20
    /// "Unpack"), T201 being out of scope for the *archive* case (T186
    /// landed well before T212).
    ///
    /// Review round 1 (MINOR 5): also drives the launch itself, and checks
    /// it actually runs on `file` - the real temporary extracted copy - not
    /// `shown`, which only names and judges the session.
    #[cfg(windows)]
    #[test]
    fn f42_2_judges_an_archive_member_by_its_own_shown_name() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("extracted.tmp");
        std::fs::write(&file, b"data").expect("write extracted member");
        let shown = PathBuf::from(r"D:\x\archive.zip\photo.jpg");

        state.finish_unpack(UnpackFor::View, file.clone(), shown);

        assert_eq!(state.viewers.len(), 1);
        let id = state.viewers[0].id;
        {
            let session = state.viewers[0]
                .embed
                .as_ref()
                .expect("the member's own name (photo.jpg) is embeddable");
            assert_eq!(session.name, "photo.jpg");
        }

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));
        let expected = format!(
            "launch({}, cwd={})",
            file.display(),
            file.parent().unwrap().display()
        );
        assert!(
            host.calls().iter().any(|c| c == &expected),
            "expected the temporary copy's own path in {expected:?}, got {:?}",
            host.calls()
        );
    }

    /// Required by T212's own task text: a remote file is judged by its own
    /// shown name (the URL), not the temporary downloaded copy's path -
    /// driven directly through `finish_remote_download`, `For::View`'s own
    /// success path (T201, using its own `remote_skipped_test_loc` fixture
    /// for the unused `loc` parameter).
    ///
    /// Review round 1 (MINOR 5): also drives the launch itself, and checks
    /// it actually runs on `file` - the real temporary downloaded copy -
    /// not `shown`.
    #[test]
    fn f42_2_judges_a_remote_file_by_its_own_shown_name() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("downloaded.tmp");
        std::fs::write(&file, b"data").expect("write downloaded file");
        let shown = "sftp://bob@srv/home/bob/clip.mp4".to_string();

        state.finish_remote_download(For::View, file.clone(), remote_skipped_test_loc(), shown);

        assert_eq!(state.viewers.len(), 1);
        let id = state.viewers[0].id;
        {
            let session = state.viewers[0]
                .embed
                .as_ref()
                .expect("the remote file's own name (clip.mp4) is embeddable");
            assert_eq!(session.name, "clip.mp4");
        }

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));
        let expected = format!(
            "launch({}, cwd={})",
            file.display(),
            file.parent().unwrap().display()
        );
        assert!(
            host.calls().iter().any(|c| c == &expected),
            "expected the temporary copy's own path in {expected:?}, got {:?}",
            host.calls()
        );
    }

    /// Review round 1 (MINOR 3): a remote file's name - unlike a local
    /// path - is a POSIX string, and can legally contain a literal
    /// backslash, which `Path::file_name()` would mis-parse (truncating the
    /// name at it). `display_file_name` (T202) is what `maybe_start_embed`
    /// must use instead, so this still embeds, and is still named, correctly.
    #[test]
    fn f42_2_judges_a_remote_file_with_a_literal_backslash_in_its_name_correctly() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("downloaded.tmp");
        std::fs::write(&file, b"data").expect("write downloaded file");
        // A POSIX server can legally have a literal backslash in a file
        // name - never a path separator there.
        let shown = r"sftp://bob@srv/home/bob/x\clip.mp4".to_string();

        state.finish_remote_download(For::View, file, remote_skipped_test_loc(), shown);

        assert_eq!(state.viewers.len(), 1);
        let session = state.viewers[0].embed.as_ref().expect(
            "Path::file_name() would wrongly see no `.mp4` extension past the \
             backslash and refuse to embed this file at all",
        );
        assert_eq!(
            session.name, r"x\clip.mp4",
            "the embeddable name must be the real remote name, not Path::file_name()'s \
             mis-parse of it"
        );
    }

    /// Independent tester pass (T212): `display_file_name`'s own fix for
    /// MINOR 3 (above) must not make `is_embeddable_name`'s extension check
    /// any less strict. A remote name ending in a literal `..`, with no real
    /// extension before it, is exactly the case `display_file_name`'s own
    /// doc-comment example (`a\..`) exists for: `Path::file_name()` would
    /// give `None` for it (so it could never even reach `is_embeddable_name`
    /// at all), while `display_file_name` correctly recovers the whole name.
    /// That recovered name's own *last* extension is still empty
    /// (`rsplit_once('.')` on `"report.."` splits right before the final
    /// dot), so it must still correctly refuse to embed, not be fooled into
    /// thinking the recovered name is now embeddable just because it exists.
    #[test]
    fn f42_2_remote_name_ending_in_dotdot_with_no_real_extension_is_not_embeddable() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("downloaded.tmp");
        std::fs::write(&file, b"data").expect("write downloaded file");
        let shown = r"sftp://bob@srv/home/bob/report..".to_string();

        state.finish_remote_download(For::View, file, remote_skipped_test_loc(), shown);

        assert_eq!(state.viewers.len(), 1);
        assert!(
            state.viewers[0].embed.is_none(),
            "a name ending in \"..\" has an empty extension after the final dot, so \
             it must never embed, even though display_file_name correctly recovers \
             the whole name rather than giving None the way Path::file_name() would"
        );
        assert!(host.calls().is_empty());
    }

    /// Independent tester pass (T212): the complement of the test just
    /// above - an unusual double dot immediately *before* a real extension
    /// must not confuse the extension check the other way either.
    /// `rsplit_once('.')` on `"report..docx"` still finds the real `docx`
    /// after the last dot, so this must embed, and be named by its whole
    /// recovered name (not just `docx`, and not truncated at the first dot).
    #[test]
    fn f42_2_remote_name_with_a_double_dot_before_a_real_extension_still_embeds() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("downloaded.tmp");
        std::fs::write(&file, b"data").expect("write downloaded file");
        let shown = r"sftp://bob@srv/home/bob/report..docx".to_string();

        state.finish_remote_download(For::View, file, remote_skipped_test_loc(), shown);

        assert_eq!(state.viewers.len(), 1);
        let session = state.viewers[0]
            .embed
            .as_ref()
            .expect("report..docx's own last extension (docx) is embeddable");
        assert_eq!(session.name, "report..docx");
    }

    /// Independent tester pass (T212): a non-ASCII character immediately
    /// before the extension (legal in a real remote file name) must not
    /// upset `is_embeddable_name`'s plain byte-level `rsplit_once('.')` -
    /// the ASCII `.` it looks for is unambiguous regardless of what
    /// multi-byte characters sit on either side of it.
    #[test]
    fn f42_2_remote_name_with_a_non_ascii_character_before_the_extension_still_embeds() {
        let (left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let file = left_dir.path().join("downloaded.tmp");
        std::fs::write(&file, b"data").expect("write downloaded file");
        let shown = "sftp://bob@srv/home/bob/fot\u{f6}.jpg".to_string();

        state.finish_remote_download(For::View, file, remote_skipped_test_loc(), shown);

        assert_eq!(state.viewers.len(), 1);
        let session = state.viewers[0]
            .embed
            .as_ref()
            .expect("fotö.jpg's own extension (jpg) is embeddable");
        assert_eq!(session.name, "fot\u{f6}.jpg");
    }

    /// Review round 1 (MAJOR 1): a panic inside `host.launch` itself (a
    /// real risk once T214's FFI-heavy `Win32AppHost` lands) must not leave
    /// the session stuck at `Launching` forever - `embed_host_window`'s own
    /// `catch_unwind` must turn it into an ordinary `Err` result instead.
    #[test]
    fn f42_a_panic_inside_launch_itself_still_reaches_failed_not_stuck_forever() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_panic_on_launch(true);
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));

        assert!(
            matches!(embed_state_of(&state, id), EmbedState::Failed(_)),
            "a panicking launch must still resolve to Failed, not stay stuck \
             at Launching forever"
        );
    }

    /// Review round 1 (MAJOR 2): F42.12's "the fake reports the process
    /// exited" example - the one that proves `close_viewer` on an already-
    /// `Closed` session does **not** call `host.release` (F42.8: the handle
    /// is already gone, `poll_embedded`'s own doc comment).
    #[test]
    fn f42_12_process_exit_while_embedded_moves_to_closed_and_close_viewer_never_releases() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        host.set_find_window_at_poll(1);
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());
        wait_until_embed_left_launching(&mut state, id, Duration::from_secs(5));
        state.poll_embeds(Instant::now());
        assert!(matches!(
            embed_state_of(&state, id),
            EmbedState::Embedded { .. }
        ));

        host.set_is_alive(false);
        state.poll_embeds(Instant::now() + EMBED_ALIVE_POLL_INTERVAL);

        assert!(matches!(embed_state_of(&state, id), EmbedState::Closed));
        let viewer = state.viewers.iter().find(|v| v.id == id).unwrap();
        assert_eq!(
            viewer.embed.as_ref().unwrap().message(),
            Some("The application showing photo.jpg was closed.".to_string())
        );

        host.clear_calls();
        state.close_viewer(id);
        assert!(
            host.calls().iter().all(|c| !c.starts_with("release(")),
            "closing an already-Closed viewer must never call release(): {:?}",
            host.calls()
        );
    }

    /// Required by T212's own task text: a late launch result for a viewer
    /// already closed is dropped, never touching the host at all. This is
    /// `poll_embeds`'s own stale-id branch, driven directly by injecting a
    /// result on `embed_tx` by hand (deterministic, no real thread) - see
    /// the next test for the same guarantee driven through a genuinely
    /// still-in-flight background thread.
    #[test]
    fn f42_late_launch_result_for_a_closed_viewer_is_dropped_not_leaked() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;
        assert!(state.viewers[0].embed.is_some());

        // Closed before any launch result (late or otherwise) ever arrives.
        state.close_viewer(id);
        assert!(state.viewers.is_empty());

        // The background thread's result finally lands, as if it had been
        // in flight the whole time.
        state
            .embed_tx
            .send((id, Ok(LaunchedApp::new(Some(4242)))))
            .expect("send");
        state.poll_embeds(Instant::now());

        assert!(
            state.viewers.is_empty(),
            "no viewer must be resurrected by a late result"
        );
        assert!(
            host.calls().is_empty(),
            "a stale result must never touch the host at all: {:?}",
            host.calls()
        );
    }

    /// Review round 1 (MINOR 4): the same guarantee as the test just above,
    /// but through a genuinely still-in-flight background thread, not a
    /// by-hand `embed_tx` injection - `host.launch` is gated so the test can
    /// be sure the spawned thread is still inside `launch` itself when
    /// `close_viewer` runs, then only lets it proceed afterwards.
    ///
    /// What this cannot yet check: that the stale `LaunchedApp`'s own
    /// process handle is actually closed, not merely leaked - `LaunchedApp`
    /// has no real handle at all until T214 gives it one (its `os` field is
    /// still `()`), so there is nothing yet to observe there. T214's own
    /// tests are where that becomes checkable.
    #[test]
    fn f42_a_genuinely_in_flight_late_launch_result_is_dropped_not_leaked() {
        let (_left_dir, _right_dir, mut state) = two_panel_state();
        state.settings.programs.embed_external_viewers = true;
        let host = Arc::new(FakeAppHost::new());
        let open_gate = host.gate_launch();
        state.app_host = host.clone();

        let (_dir, file) = temp_named_file("photo.jpg", b"bytes");
        state.open_internal_viewer(file);
        let id = state.viewers[0].id;

        // The background thread is now spawned and blocked inside
        // `launch`, waiting on the gate.
        state.embed_host_window(id, Some(HostWindow(1)), Instant::now());

        // Closed while the launch is still genuinely in flight.
        state.close_viewer(id);
        assert!(state.viewers.is_empty());

        // Let the gated launch proceed and actually run.
        open_gate.send(()).expect("open the launch gate");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            state.poll_embeds(Instant::now());
            if host.calls().iter().any(|c| c.starts_with("launch(")) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the gated launch to actually run"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        // Give the thread's `embed_tx` send (and `repaint`) a moment to
        // land, and keep draining so a slightly later send is still caught.
        let drain_until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < drain_until {
            state.poll_embeds(Instant::now());
            std::thread::sleep(Duration::from_millis(5));
        }

        assert!(
            state.viewers.is_empty(),
            "no viewer must be resurrected by the now-late result"
        );
        assert!(
            host.calls()
                .iter()
                .all(|c| !c.starts_with("embed(") && !c.starts_with("release(")),
            "a stale result must never reach find_window/embed/release: {:?}",
            host.calls()
        );
    }
}
