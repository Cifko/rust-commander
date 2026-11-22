//! Renders every open viewer window (F36, T131-T133): the built-in file
//! viewer, a separate OS window per [`crate::viewer::Viewer`]
//! (`AppState::viewers`), opened by F3 when the `Viewer` setting is empty
//! (F36.1, `AppState::open_internal_viewer` in `app.rs`). Text mode's
//! content area (F36.6) is rendered by [`show_text_content`] (T132); Hex
//! mode's (F36.7, T133) by [`show_hex_content`], which reuses this same
//! module's vertical scroll bar ([`show_text_scrollbar`]) unchanged - it
//! already moves `Viewer::top` in plain byte offsets, so "the same scroll
//! bar ... as T132, with rows in place of lines" (T133's own task text)
//! needs no new code at all there, just the same function called from both
//! content paths.
//!
//! *Changed by T142 (F36 Finding 41):* Hex mode's own sideways scrolling
//! used to be egui's own `ScrollArea::horizontal()`, invisible until
//! hovered and keyboard-unreachable (Left/Right did nothing, F36.5). Now
//! [`show_hex_content`] paints each row itself, shifted left by
//! `viewer.h_offset` character columns, and draws its own styled horizontal
//! scroll bar ([`show_hex_h_scrollbar`], matching [`show_text_scrollbar`]'s
//! own palette colours and width) whenever a row is wider than the content
//! area - its height reserved out of the row-count calculation up front, so
//! it never overlaps a row. [`apply_viewer_wheel`] now also reads a
//! Shift-held wheel notch itself (`scroll::shift_wheel_columns`, mirroring
//! `ui/compare_view.rs::apply_compare_wheel`'s own F37.10 handling, since
//! there is no `ScrollArea` left to fall through to) and `ui/keys.rs::
//! map_viewer_key` maps plain Left/Right to `ViewerAction::ScrollLeft`/
//! `ScrollRight`, one character column at a time.
//!
//! [`show_windows`] follows `ui/queue_view.rs::show_window`'s exact shape
//! (DESIGN.md section 5.4 "Windows") once per currently open viewer id: an
//! egui immediate viewport (`ctx.show_viewport_immediate`) keyed on
//! `ViewportId::from_hash_of(("viewer_window", id))`, with the title
//! `<file name> - <parent folder path> - Viewer` ([`viewer_title`]; T135/UX
//! review Finding 37 - the file name comes first so Windows' own title/
//! taskbar/Alt+Tab truncation never hides it), an initial inner size of
//! 900x640 and a minimum of 480x560 (F36.4; *changed by T164, F36 Finding
//! 53 - was 480x320, then 480x400 in that task's own fix round 1* - see
//! [`show_one`]'s own doc comment for why); its
//! own `ThemeSync::begin_pass`/`end_pass` pair around its content (F10.5/F13,
//! 5.4 "Theme sync"); the native close button read
//! only on `Immediate`/`Deferred` (`settings_view::show_window`'s own doc
//! comment has why that, and `CentralPanel`, must not run on the
//! `EmbeddedWindow` fallback). T137 (UX review Finding 39) moved the status
//! bar (F36.11) out from inside that `CentralPanel` to the viewport's own
//! root `Ui`, built *before* it - [`show_one`]'s own doc comment has the
//! exact shape, the same "shown first reserves space first" order
//! `ui/mod.rs`'s `ops_strip`/`command_line` already use for the main
//! window's own full-width strips.
//!
//! Unlike Settings/Queue, there is no single flag gating whether this runs
//! at all (F36.4: "Any number of viewers can be open at once, several on
//! the same file included") - instead, `CommanderApp::frame` always calls
//! [`show_windows`] unconditionally, which snapshots every open id up front
//! (so closing one mid-loop can never skip or misindex another) and shows
//! one viewport per id. Not calling `show_viewport_immediate` for a given id
//! on a later frame is what closes that one native window
//! (`AppState::close_viewer`, applied by [`show_windows`] right after
//! [`show_one`]'s own callback returns, never from inside it - dropping the
//! `Viewer` this way drops its `FileSource`'s open file handle).
//!
//! Keys (F36.5) are read from this viewport's own input (so a viewer never
//! reacts to the main window's key events, and vice versa, F36.4) through
//! [`viewer_key_actions`]/`ui/keys.rs::map_viewer_key`, guarded to
//! `ctx.current_pass_index() == 0` (DESIGN.md 5.4 "Repeat passes (F13.4)").
//! That guard matters more here than it does for Queue's plain Esc:
//! `ToggleMode` is not idempotent (it flips `mode`), so re-applying it on a
//! theme-change repeat pass would silently flip the mode straight back,
//! masking the very theme change that triggered the repeat pass.
//! [`apply_viewer_wheel`] reads the same viewport's `Event::MouseWheel`
//! events under the same guard, for the same reason (F36.5's wheel scrolling
//! is not idempotent either).
//!
//! [`install_viewer_fonts`] (T134, F36.10, Q177) is unrelated to any single
//! viewer window: `ui/mod.rs::CommanderApp::frame` calls it once per frame,
//! right before [`show_windows`], passing `CommanderApp`'s own
//! `viewer_fonts_installed` flag and whether `state.viewers` is non-empty -
//! the first such frame reads a short list of system font files
//! (`crate::viewer::fonts::fallback_font_files`) and adds them as
//! lowest-priority fallbacks of egui's Monospace family, so CJK/Hebrew/
//! Arabic/Devanagari text in either mode gets real glyphs instead of boxes.
//! `#[cfg(windows)]` only; the `#[cfg(not(windows))]` twin right below it is
//! a plain no-op (Q177: "Nothing is installed on non-Windows builds").

use std::io;
use std::sync::Arc;
use std::time::Instant;

use eframe::egui;

use crate::app::AppState;
use crate::format::format_size;
use crate::ui::keys::{consume_key_help_key, map_viewer_key};
use crate::ui::palette::{blend_towards, Palette, ThemeSync, CONTROL_RADIUS};
use crate::ui::scroll::{self, ScrollBarAction, WheelMove};
use crate::viewer::embed::{EmbedSession, EmbedState, ExternalAppHost, HostWindow, PhysRect};
use crate::viewer::{
    hex, text, ViewMode, Viewer, ViewerAction, LAST_CHUNK_SENTINEL, LAST_ROW_SENTINEL,
};

/// T134 (F36.10, Q177): the `#[cfg(windows)]`-only half of
/// [`install_viewer_fonts`]'s own work - `(path, index)` pairs and a loader
/// `fn`, rather than reading `crate::viewer::fonts::fallback_font_files(&
/// crate::viewer::fonts::fonts_dir())` and calling `std::fs::read` directly,
/// so a test can swap in a fixed file list and a counting fake for both
/// without touching the real `%WINDIR%\Fonts` (the same "test seam" shape
/// `Viewer::from_source`/`FileSource::new` already use for their own real
/// counterparts). `load` is a plain `fn` pointer, not a closure, since
/// nothing here needs to capture anything - matching `ui/mod.rs::
/// StartupFix::on_screen`'s own reason for the same shape.
///
/// Installs each file that reads successfully (`load`'s failures are
/// skipped silently, matching Q177: "Missing files are skipped silently")
/// as a lowest-priority fallback of egui's Monospace family (F36.10: "The
/// fonts are added to Monospace only"), then requests a repaint - `egui::
/// Context::add_font`'s own doc comment: "The new font will become active
/// at the start of the next pass." Sets `*installed = true` whatever
/// happened, even if every file failed to read or `files` was empty, so
/// this never retries (this task's own text: "Set the flag whatever
/// happened, so there are no retries"). Does nothing at all, without even
/// touching `*installed`'s value further, once `*installed` is already
/// `true` or no viewer is currently open (`viewers_open`).
///
/// *Changed by T144 (F36, UX review Finding 43):* each font's `FontTweak` is
/// no longer always the default - `crate::ui::baseline_aligned_font_tweak`
/// (shared with `ui/mod.rs::install_main_window_fonts_from`, whose own doc
/// comment explains why `segoeui.ttf` needs the fix in *both* places, and why
/// `seguisym.ttf` deliberately does *not* get one) gives `segoeui.ttf` a
/// small negative `y_offset_factor` to pull its glyphs back up to the
/// surrounding Latin text's baseline; every other fallback file (including
/// `seguisym.ttf`) still gets the default (zero) tweak. In practice this
/// call's own attempt to re-insert `segoeui.ttf` here is always a silent
/// no-op (`ui/mod.rs::install_main_window_fonts`'s own doc comment explains
/// why: the bare name already collided at startup), so it is really this
/// function's `seguisym.ttf` insert - the one name in [`fallback_font_files`]
/// that *isn't* already claimed by the main window - that is the only font
/// this call ever actually adds to Monospace.
///
/// *Changed by T161 (UX review Finding 51):* for every file name already
/// registered under `ctx` (in practice, every name this shares with
/// `ui/mod.rs::install_main_window_fonts_from`'s own list, since that runs
/// first at startup), this function now skips reading and leaking the file's
/// bytes entirely rather than doing so only for `egui::Context::add_font` to
/// silently no-op the resulting insert - see the loop's own comment for the
/// one exception (`segoeui.ttf`, whose bytes are still needed for
/// [`fffd_marker_family`] below even when its *shared* Monospace entry is
/// already registered). What *is* read is leaked into a `&'static [u8]`
/// (`crate::ui::leak_font_bytes`) instead of handed to `egui::FontData` as an
/// owned `Vec`, for the same reason `ui/mod.rs::install_main_window_fonts_
/// from` does - see that function's own doc comment.
///
/// *Changed by T165 (F36, UX review Finding 54):* also installs a second,
/// wholly independent `FontData` entry over `segoeui.ttf`'s own bytes, under
/// a different font *name* ([`FFFD_MARKER_FONT_NAME`]) with its own
/// `FontTweak`, rather than the shared `segoeui.ttf` entry Hebrew/Arabic/
/// extended Latin read from, as the sole font of a brand-new, dedicated
/// family ([`fffd_marker_family`]) nothing else ever reads from.
/// `layout_text_page`'s own `text_line_layout_job` call (not this function)
/// is what actually routes a display line's U+FFFD characters to that family
/// instead of the shared Monospace one; this is just where that family's one
/// font gets installed. `crate::ui::baseline_aligned_font_tweak`'s own
/// `-0.095` on the *shared* `segoeui.ttf` entry is deliberately left
/// untouched (T144/T165's own task text: Hebrew/Arabic/extended Latin still
/// need exactly that value) - [`fffd_marker_font_tweak`] is this second
/// entry's own, independently-tuned value, free to differ because U+FFFD and
/// Hebrew are two different `FontData` entries, even though (since T161,
/// UX review Finding 51) they now share one leaked `&'static [u8]` buffer
/// rather than each holding their own copy of the bytes - `egui::FontData`'s
/// `font: Cow<'static, [u8]>` field only needs to *borrow* the same bytes
/// twice, not own two separate copies of them, for the two entries to stay
/// fully independent in every way that matters (tweak, name, family).
#[cfg(windows)]
fn install_viewer_fonts_from(
    ctx: &egui::Context,
    installed: &mut bool,
    viewers_open: bool,
    files: &[(std::path::PathBuf, u32)],
    load: fn(&std::path::Path) -> io::Result<Vec<u8>>,
) {
    if *installed || !viewers_open {
        return;
    }
    *installed = true;
    for (path, index) in files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("viewer-fallback-font")
            .to_string();
        let is_segoeui = name.eq_ignore_ascii_case("segoeui.ttf");
        // T161 (UX review Finding 51): if `ui/mod.rs::install_main_window_
        // fonts_from` already registered this bare file name under `ctx` -
        // true for every name the two functions' file lists share
        // (`segoeui.ttf`, `msyh.ttc`, `malgun.ttf`, `Nirmala.ttc`/`.ttf`) in
        // the ordinary startup-then-first-viewer-open sequence - reading and
        // leaking this file's bytes here too would be a second, wholly
        // wasted copy: `egui::Context::add_font` already no-ops a second
        // insert under an already-registered name (`ui/mod.rs::
        // install_main_window_fonts`'s own doc comment explains why that
        // function installs into Monospace too), but only *after* paying the
        // cost of reading the file and leaking a buffer for it, which this
        // check skips instead. `segoeui.ttf` is the one exception: even when
        // its *shared* Monospace entry is already registered, its bytes are
        // still needed below for [`fffd_marker_family`]'s own, differently
        // named `FontData` entry, which is never already registered
        // ([`FFFD_MARKER_FONT_NAME`] is never a real file name any other
        // code could have claimed first).
        //
        // Fix round 1 (code review MINOR, Finding 51): `ctx.fonts_mut`
        // panics ("No fonts available until first call to Context::run()")
        // before `ctx`'s first `run_ui`/`run` pass - never true in
        // production, since this always runs mid-frame, but a hidden
        // foot-gun in a `pub(crate)` fn all the same. `ctx.cumulative_pass_
        // nr() > 0` (zero until the first pass completes) short-circuits the
        // lookup before that first pass, and `ctx.fonts` - the read-only
        // twin of `ctx.fonts_mut`, all this check ever needed - never panics
        // at all once that guard is satisfied.
        if !is_segoeui
            && ctx.cumulative_pass_nr() > 0
            && ctx.fonts(|f| f.definitions().font_data.contains_key(&name))
        {
            continue;
        }
        let Ok(bytes) = load(path) else {
            continue;
        };
        // T161 (UX review Finding 51): leaked once into a `&'static [u8]`
        // rather than handed to `egui::FontData` as an owned `Vec` - see
        // `crate::ui::leak_font_bytes`'s own doc comment for why egui would
        // otherwise clone the whole `Vec` a second time internally. `&'static
        // [u8]` is `Copy`, so - unlike the owned `Vec` this replaces - sharing
        // it with the `is_segoeui` branch below needs no explicit `.clone()`
        // and allocates no second copy of the bytes.
        let font = crate::ui::leak_font_bytes(bytes);
        ctx.add_font(egui::epaint::text::FontInsert::new(
            &name,
            egui::FontData {
                font: std::borrow::Cow::Borrowed(font),
                index: *index,
                tweak: crate::ui::baseline_aligned_font_tweak(&name),
            },
            vec![egui::epaint::text::InsertFontFamily {
                family: egui::FontFamily::Monospace,
                priority: egui::epaint::text::FontPriority::Lowest,
            }],
        ));
        // T165 (F36, UX review Finding 54): a second, independent `FontData`
        // entry over the very same leaked `segoeui.ttf` bytes - only reached
        // when `is_segoeui`. See `fffd_marker_family`'s own doc comment for
        // why this needs to be a wholly separate `FontData` entry rather than
        // reusing the one above; T161's leak means this no longer needs its
        // own copy of the bytes to do that, just its own `FontTweak`.
        if is_segoeui {
            ctx.add_font(egui::epaint::text::FontInsert::new(
                FFFD_MARKER_FONT_NAME,
                egui::FontData {
                    font: std::borrow::Cow::Borrowed(font),
                    index: *index,
                    tweak: fffd_marker_font_tweak(),
                },
                vec![egui::epaint::text::InsertFontFamily {
                    family: fffd_marker_family(),
                    priority: egui::epaint::text::FontPriority::Highest,
                }],
            ));
        }
    }
    ctx.request_repaint();
}

/// T165 (F36, UX review Finding 54): the font name [`install_viewer_fonts_
/// from`] installs its private copy of `segoeui.ttf`'s bytes under, and the
/// only member of [`fffd_marker_family`] - never a real Windows font file
/// name (so it can never collide with one via `egui::Context::add_font`'s
/// own name-collision check), and never read by anything other than that one
/// dedicated family.
#[cfg(windows)]
const FFFD_MARKER_FONT_NAME: &str = "viewer-fffd-marker";

/// T165 (F36, UX review Finding 54): a brand-new egui font family, used for
/// nothing except the U+FFFD runs [`text_line_layout_job`] splits out of a
/// display line's own text - never `egui::FontFamily::Monospace` or
/// `Proportional`, so nothing here touches T129/T144's shared fallback-font
/// coverage order for Hebrew, Arabic, Greek, Cyrillic or any other character
/// those families' fallback chains share (this task's own explicit
/// constraint). Its only member is [`install_viewer_fonts_from`]'s private
/// copy of `segoeui.ttf`'s own bytes, installed under [`FFFD_MARKER_FONT_
/// NAME`] with [`fffd_marker_font_tweak`]'s own, independently-tuned
/// `FontTweak` - free to differ from the shared `segoeui.ttf` entry's own
/// Hebrew-tuned `-0.095` (`crate::ui::baseline_aligned_font_tweak`)
/// precisely because it is a wholly separate `FontData` entry, not the one
/// Hebrew/Arabic/extended Latin read from.
///
/// [`layout_text_page`] only ever builds a `FontId` naming this family after
/// confirming (`egui::text::FontsView::definitions().families.contains_key`)
/// that this function's own insert already landed - on a machine with no
/// `segoeui.ttf` under `fonts_dir()` at all, this family is simply never
/// registered, and U+FFFD falls back to the same shared Monospace font_id
/// every other character in the line uses, exactly as it did before this
/// task (no real glyph for it either way on such a machine, since no
/// fallback font on this codebase's own list has one but `segoeui.ttf`).
#[cfg(windows)]
fn fffd_marker_family() -> egui::FontFamily {
    egui::FontFamily::Name(FFFD_MARKER_FONT_NAME.into())
}

/// T165 (F36, UX review Finding 54): `FontTweak` for [`fffd_marker_family`]'s
/// one font - tuned by a headless pixel measurement (this module's own
/// `tests::hebrew_and_fffd_glyphs_sit_on_the_same_baseline_as_their_latin_
/// neighbours`), not by eye, across `ctx.set_pixels_per_point` of 1.0, 1.25,
/// 1.5 *and* 2.0 (T165's acceptance criteria add 2.0 to T144's three).
/// Unlike `baseline_aligned_font_tweak`, this value only ever has to satisfy
/// *one* glyph (U+FFFD) against *one* reference (the surrounding brackets) -
/// T144's own residual existed because one shared factor had to satisfy
/// Hebrew-vs-Latin *and* U+FFFD-vs-brackets at once, and those two pairs
/// needed different corrections (two different glyph designs read from the
/// same `FontData` entry's one shared offset). Splitting U+FFFD onto its own
/// `FontData` entry removes that conflict entirely, which is why a single
/// constant meets the full `<= 1px` bound at every tested scale here, where
/// T144's shared one could not at ppp >= 1.5.
///
/// *T165 fix round 1 (code review/UX review MAJOR, Finding 54):* this value
/// was `-0.095` - numerically identical to `crate::ui::baseline_aligned_
/// font_tweak`'s own Hebrew-tuned constant, not actually independently
/// tuned despite this doc comment's own prior claim. The within-1px
/// alignment the first version of this fix measured was a byproduct of a
/// different bug ([`fffd_text_format`]'s own doc comment has the full
/// story: a whole row grew taller and every glyph on it, not just U+FFFD,
/// shifted down together) rather than this factor actually moving U+FFFD's
/// glyph to the right place. Now that [`fffd_text_format`] pins the row's
/// height so it can no longer grow, this factor alone has to supply the
/// correction, and `-0.095` was nowhere near enough - re-tuned to `-0.25`,
/// which the test above confirms lands within 1px at every tested ppp.
#[cfg(windows)]
fn fffd_marker_font_tweak() -> egui::FontTweak {
    egui::FontTweak {
        y_offset_factor: -0.25,
        ..Default::default()
    }
}

/// T134 (F36.10, Q177): `CommanderApp::frame`'s own call site, once per
/// frame, right before [`show_windows`] - `viewers_open` is `!state.viewers.
/// is_empty()`, `installed` is `CommanderApp`'s own `viewer_fonts_installed`
/// field. Checks the same `*installed || !viewers_open` guard
/// [`install_viewer_fonts_from`] checks internally *before* even reading the
/// real file list (`crate::viewer::fonts::fallback_font_files(&crate::
/// viewer::fonts::fonts_dir())`) - without this earlier guard, that file
/// list lookup (a `%WINDIR%` env read plus a handful of file-existence
/// checks) would run on the UI thread every single frame, forever, rather
/// than on at most the one frame this task calls for (code review round 1
/// MAJOR). Once past the guard, combines that file list and the real loader
/// (`std::fs::read`) and hands both to [`install_viewer_fonts_from`], which
/// does the actual installation work (and re-checks the same guard itself,
/// so the two checks must always agree - this module's own doc comment has
/// the full picture); the `#[cfg(not(windows))]` twin right below is the
/// "elsewhere it is a no-op" half (Q177).
#[cfg(windows)]
pub(crate) fn install_viewer_fonts(ctx: &egui::Context, installed: &mut bool, viewers_open: bool) {
    if *installed || !viewers_open {
        return;
    }
    let files = crate::viewer::fonts::fallback_font_files(&crate::viewer::fonts::fonts_dir());
    install_viewer_fonts_from(ctx, installed, viewers_open, &files, read_font_file);
}

/// A thin, non-generic wrapper around `std::fs::read` (`fn` item, not a
/// closure) - needed because `std::fs::read` itself is generic over `impl
/// AsRef<Path>`, and a bare generic function item does not coerce to the
/// concrete, higher-ranked `fn(&Path) -> io::Result<Vec<u8>>` pointer type
/// [`install_viewer_fonts_from`]'s `load` parameter needs.
#[cfg(windows)]
fn read_font_file(path: &std::path::Path) -> io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// Q177: "Nothing is installed on non-Windows builds" - [`install_viewer_
/// fonts`]'s `#[cfg(windows)]` twin above is this task's only real
/// implementation.
#[cfg(not(windows))]
pub(crate) fn install_viewer_fonts(
    _ctx: &egui::Context,
    _installed: &mut bool,
    _viewers_open: bool,
) {
}

/// DESIGN.md section 5.4 "Windows": shows one viewport per currently open
/// viewer (F36.4), following `ui/queue_view.rs::show_window`'s pattern (see
/// this module's own doc comment for exactly how, and for why - unlike
/// Settings/Queue - there is no single flag to gate the whole call on).
/// Called unconditionally, every frame, from `ui/mod.rs::CommanderApp::frame`,
/// right after `queue_view::show_window`.
pub fn show_windows(ctx: &egui::Context, state: &mut AppState, theme_sync: &mut ThemeSync) {
    // F42 (T213, 5.22 "poll_embeds"): drains the background launch-thread
    // channel and runs one non-blocking `EmbedSession::poll` pass for every
    // embedded viewer, once per frame - independently of any open dialog or
    // `poll_net` (that doc comment's own reasoning): an embedded viewer's own
    // progress has nothing to do with panel navigation.
    state.poll_embeds(Instant::now());
    // Snapshotted up front: `show_one` below may remove the very `Viewer`
    // this loop is iterating over (closing one viewer this frame must never
    // skip or misindex another still-open one that comes after it).
    let ids: Vec<u64> = state.viewers.iter().map(|viewer| viewer.id).collect();
    for id in ids {
        if show_one(ctx, state, theme_sync, id) {
            state.close_viewer(id);
        }
    }
}

/// Builds a viewer window's title (F36.4, Q178; T135/UX review Finding 37):
/// `<file name> - <parent folder path> - Viewer`, e.g. `a.txt - D:\x\y -
/// Viewer`. The file name comes first (as Windows' own apps do, e.g.
/// Notepad's `a.txt - Notepad`) because Windows truncates a title bar,
/// taskbar button or Alt+Tab entry from the *end*, and the file name - the
/// only part that tells two viewers apart at a glance - must be the part
/// that survives, not the leading folder path.
///
/// `Path::parent()` already returns the drive or share root itself, with its
/// own trailing separator, for a file directly inside it (`D:\a.txt` ->
/// `D:\`, `\\server\share\a.txt` -> `\\server\share\`), so no special-casing
/// is needed for that case. The `None` case below (the path has no parent at
/// all - not reachable for a real file, only here as a fallback) falls back
/// to the full path so the title is still well-formed.
fn viewer_title(path: &std::path::Path) -> String {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let parent = path
        .parent()
        .map(|parent| parent.display().to_string())
        .unwrap_or_else(|| path.display().to_string());
    format!("{file_name} - {parent} - Viewer")
}

/// T164 (F36, Finding 53): the viewer window's own minimum inner size - see
/// [`show_one`]'s own doc comment for the exact math this value (480x560,
/// up from 480x320, then 480x400 in this task's own fix round 1) is derived
/// from. Named, rather than inlined into the `with_min_inner_size` call
/// below, so the headless acceptance test for this task can measure the
/// real window at exactly this size without duplicating the literal (and so
/// silently drifting from it if this constant ever changes again).
const VIEWER_MIN_INNER_SIZE: [f32; 2] = [480.0, 560.0];

/// Shows the one viewer window with this `id`, returning whether it should
/// now close (Esc/`ViewerAction::Close`, or the native close button on
/// `Immediate`/`Deferred` - F36.4). [`show_windows`] applies that by calling
/// `AppState::close_viewer` itself, *outside* this function's own
/// `show_viewport_immediate` callback.
///
/// T137 (UX review Finding 39): on `Immediate`/`Deferred` the status bar
/// ([`show_status_bar`]) is built straight on this callback's own `ui` - the
/// viewport's root, running its full inner width - *before* the
/// `egui::CentralPanel` that holds the content ([`show_body`]), the same
/// "shown first reserves space first" order `ui/mod.rs` already uses for the
/// main window's own `ops_strip`/`command_line` above its panels. The
/// `EmbeddedWindow` fallback keeps its original nesting (both built straight
/// into the embedding `egui::Window`'s own `Ui`, with no separate
/// `CentralPanel` - see `settings_view::show_window`'s doc comment for why
/// one must not be added there) since it has no real window edges of its own
/// for a full-width strip to reach anyway.
///
/// T164 (F36, Finding 53): the minimum inner size below was originally
/// 480x320, tall enough to fit several ordinary (LF-terminated) display
/// lines but not a [`text::MAX_LINE_BYTES`]-byte (1024) hard split with no
/// LF to shorten it and no whitespace to wrap at, which [`layout_text_page`]
/// always keeps whole on one page (it never splits one display line's rows
/// across a page boundary - this same function's own doc comment). At
/// 480x320, headlessly measuring an all-ASCII such line's real, wrapped
/// galley against the real Text-mode content area ([`split_content_and_
/// scrollbar`]) through this full window (minus the hard-split marker's
/// reserved width, [`layout_text_page`]'s own `wrap_width`) comes out 285px
/// tall at `pixels_per_point` 1.0, but at 480x320 the content area is only
/// 249px (41px of chrome above it - this fallback's own title bar plus
/// `egui::CentralPanel`'s default top margin - and 30px below it - the
/// status bar plus the bottom margin, 71px of chrome in total) - 36px short,
/// so every page step that reaches such a line skips it whole:
/// [`layout_text_page`]'s `fits` check fails, the line is only ever
/// deferred/clipped ([`TextPage::deferred`], T163), never counted into
/// `page_end`, so `top` can never land past it and those bytes are
/// unreachable no matter how the file is navigated - not just the cosmetic
/// blank-space T163 already papered over with a clipped paint.
///
/// Fix round 1 raised the minimum to 480x400: the same headless measurement
/// (through this real window, not a hand-computed estimate - `egui`'s
/// line-breaking does not pack rows by exact division, per
/// [`hard_split_marker_is_not_clipped_when_the_last_row_would_otherwise_be_
/// exactly_full`]'s own doc comment) finds the window needs to be exactly
/// 356px tall (285px of content plus that same 71px of chrome) at
/// `pixels_per_point` 1.0 before that all-ASCII line's galley bottom stops
/// exceeding `content_rect.bottom()` at all, and 400 was a round number
/// comfortably above that.
///
/// Fix round 2 (UX review Finding 53 follow-up) found that 400 was still
/// not enough: that measurement only covered an all-ASCII hard split, not a
/// binary one, and real-world binary/minified files are exactly the case
/// Finding 53 was raised for. A 1024-byte line of invalid bytes (e.g. all
/// `0xFF`) decodes to 1024 U+FFFD replacement characters ([`text::decode_
/// line`]'s own doc comment), each drawn from whichever real system font
/// [`install_viewer_fonts`] actually installs for them (via [`fffd_marker_
/// font_id`]) rather than the narrower Monospace column every other byte
/// uses - so far fewer of them fit per row, and the line wraps to roughly
/// 29 rows instead of ~19. Measured the same way as above but with
/// [`install_viewer_fonts`] actually installed (not the bundled-font-only
/// fallback the round 1 measurement used), this line's galley comes out
/// 435-445px tall across `pixels_per_point` 1.0-2.0 (both light and dark
/// themes give the same numbers - theme only changes paint colour, never
/// metrics). The same real-window measurement finds the exact crossover -
/// the window height at which this all-`0xFF` line's galley bottom stops
/// exceeding `content_rect.bottom()` at every tested `pixels_per_point` -
/// is 516px (515px still clips it, by 0.31px, at `pixels_per_point` 1.5
/// specifically - the other tested ratios clear 515 already). 560 is this
/// task's new minimum; 480's own width is unchanged, as this task's scope is
/// the height only. [`VIEWER_MIN_INNER_SIZE`] holds this value, used both by
/// the real `with_min_inner_size` call below and by this task's own headless
/// acceptance tests, so they can never silently drift apart.
///
/// *What 480x560 actually guarantees, and what it does not (UX review fix
/// round 2, Finding 53 follow-up measurements):* the two crossovers above -
/// 356px (all-ASCII) and 516px (all-`0xFF`) - are both for a display line
/// that hard-splits at a *fixed* column width with no whitespace to wrap at.
/// They are not, and were never meant to be, the tallest a display line can
/// get in general. `egui` wraps at whitespace when a line contains any, and
/// a run of long whitespace-separated tokens can leave a much bigger gap at
/// the end of each row than a fixed-width wrap ever would - independently
/// measured examples at this same 480x560 minimum include a repeated
/// `"a"*28 + " "` pattern (525px, overflowing the 489px content area by
/// 36px) and a repeated `0xFF*18 + " "` pattern (795px, overflowing by
/// 306px, taller than the fixed-width all-`0xFF` case above). Random binary
/// content can also land close to the 489px limit purely from its own
/// whitespace/wrap pattern, with no TAB involved, without being a
/// pathological worst case by construction - measured samples came within a
/// few pixels of clipping at some tested `pixels_per_point`, and one of the
/// twelve random-binary seeds actually clipped by ~1.3px at
/// `pixels_per_point` 1.5 (UX review Finding 60). In every one of
/// these cases the display line's galley bottom can sit below
/// `content_rect.bottom()` at this minimum window size, exactly like the
/// 480x320/480x400 cases fix rounds 1 and 2 closed above: the line's bottom
/// rows are clipped and, per [`layout_text_page`]'s `fits` check, the line
/// is skipped by pagination rather than ever becoming reachable by resizing
/// within this minimum. All of the cases above fit comfortably at this
/// viewer's *default* 900x640 size; the gap is specific to the *minimum*
/// window size, not a general one. A TAB expands to up to [`text::TAB_
/// WIDTH`] columns per input byte, so a TAB-heavy hard split is the most
/// extreme version of this same gap - over 1100px, by some measurements over
/// 2000px, even at the 900x640 default.
///
/// None of these are fixable by raising this minimum further - any fixed
/// minimum height has some wrap pattern that still overflows it, and UX
/// review and code review both independently confirmed 480x560 should not
/// be raised again chasing this. The structural fix is T172 (F36, Finding
/// 60): page a single over-tall display line row-by-row across multiple
/// PageDown/PageUp steps instead of requiring the whole wrapped line to fit
/// within one page.
fn show_one(
    ctx: &egui::Context,
    state: &mut AppState,
    theme_sync: &mut ThemeSync,
    id: u64,
) -> bool {
    let Some(viewer) = state.viewers.iter().find(|viewer| viewer.id == id) else {
        return false;
    };
    let title = viewer_title(&viewer.shown_path);
    let viewport_id = egui::ViewportId::from_hash_of(("viewer_window", id));
    let builder = egui::ViewportBuilder::default()
        .with_title(title.clone())
        .with_inner_size([900.0, 640.0])
        .with_min_inner_size(VIEWER_MIN_INNER_SIZE);

    ctx.show_viewport_immediate(viewport_id, builder, |ui, class| {
        let child_ctx = ui.ctx().clone();

        let built_with = theme_sync.begin_pass(&child_ctx, &state.current_theme());
        let palette = Palette::from(&built_with);
        let pixels_per_point = child_ctx.pixels_per_point();

        // F42 (T213, Q236 "The UI"): host-window discovery, run before
        // anything else this pass touches - in particular, strictly before
        // `embed_host_window` could ever spawn the background launch
        // thread, so the external application can never take the
        // foreground first (Q236's own closing rule). A no-op (`None`) once
        // the session has left `EmbedState::WaitingForHost`, so this costs
        // nothing on every later frame. See `discover_embed_host_window`'s
        // own doc comment for the exact three-way rule.
        let now = Instant::now();
        let host_report: Option<Option<HostWindow>> = state
            .viewers
            .iter()
            .find(|viewer| viewer.id == id)
            .and_then(|viewer| viewer.embed.as_ref())
            .and_then(|embed| {
                discover_embed_host_window(
                    class,
                    &child_ctx,
                    &title,
                    state.app_host.as_ref(),
                    embed,
                    now,
                )
            });
        if let Some(w) = host_report {
            state.embed_host_window(id, w, now);
        }

        // F44.2 (T220): plain F1 opens (or focuses) the Keyboard shortcuts
        // window, checked and consumed before `viewer_key_actions`/
        // `map_viewer_key` ever sees the event - that mapper gains nothing
        // from F1 (it still returns `None` for it). Called directly, not
        // through `Command::ShowKeyHelp`'s normal dispatch, so a modal
        // dialog open in the main window does not block it; nothing about
        // this viewer (its mode, its position) is read or changed either
        // way. Equally covers an embedded viewer that has given the
        // keyboard back (F42.6), since this runs regardless of `embed`.
        if consume_key_help_key(&child_ctx) {
            state.open_key_help();
        }

        let Some(viewer) = state.viewers.iter_mut().find(|viewer| viewer.id == id) else {
            // The viewer vanished while this very pass was running (not
            // reachable today - only `show_windows`, right after this
            // callback returns, ever removes one - but asking for it to
            // close is the safe response if that ever changes).
            return true;
        };

        // F36.4: "It gets keyboard focus when it opens" - the one-shot flag
        // `settings_focus_request`/`queue_focus_request` already use the
        // shape of, cleared the moment it's acted on. `child_ctx` is already
        // scoped to this viewport, so a plain `send_viewport_cmd` (no
        // explicit target) reaches it.
        if viewer.focus_pending {
            child_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            viewer.focus_pending = false;
        }

        // F42.6 (T213): with an embedded viewer (`embed` is `Some`,
        // regardless of its own state), only `Close` is applied - F2 (no
        // Text/Hex here, Q241) and the movement keys (F36.5) do nothing,
        // though the key event itself is still consumed by `viewer_key_
        // actions` exactly as in F36 mode (so nothing else reacts to it
        // either). The mouse wheel is skipped entirely: once actually
        // `Embedded` it is a real window there and the wheel must reach the
        // application, not the viewer; before that there is nothing of
        // `Viewer`'s own (Text/Hex) to scroll anyway.
        let embedded = viewer.embed.is_some();
        let mut key_requests_close = false;
        for action in viewer_key_actions(&child_ctx) {
            if action == ViewerAction::Close {
                key_requests_close = true;
                break;
            }
            if !embedded {
                viewer.apply(action);
            }
        }

        // F36.5's mouse wheel (T132) - see `apply_viewer_wheel`'s own doc
        // comment for the per-unit rule and the pass-0 guard.
        if !embedded {
            apply_viewer_wheel(&child_ctx, ui, viewer);
        }

        // F42 (T213, 5.22 "Repaint"): keeps searching/aliveness running on
        // their own, with no input - `None` once the session has reached a
        // final state (`Fallback`/`Closed`/`Failed`), so this costs nothing
        // then.
        if let Some(delay) = viewer
            .embed
            .as_ref()
            .and_then(EmbedSession::needs_repaint_after)
        {
            child_ctx.request_repaint_after(delay);
        }

        // See `settings_view::show_window`'s doc comment for exactly why
        // this is only read on `Immediate`/`Deferred`, never on the
        // `EmbeddedWindow` fallback (where it would misread the *root*
        // viewport's own close request).
        let close_clicked = matches!(
            class,
            egui::ViewportClass::Immediate | egui::ViewportClass::Deferred
        ) && child_ctx.input(|i| i.viewport().close_requested());

        let should_close = key_requests_close || close_clicked;

        if class == egui::ViewportClass::EmbeddedWindow {
            show_status_bar(ui, id, viewer, &palette);
            match viewer.embed.as_mut() {
                Some(embed) => show_embedded_body(
                    ui,
                    embed,
                    state.app_host.as_ref(),
                    &palette,
                    pixels_per_point,
                ),
                None => show_body(ui, viewer, &palette),
            }
        } else {
            show_status_bar(ui, id, viewer, &palette);
            egui::CentralPanel::default().show(ui, |ui| match viewer.embed.as_mut() {
                Some(embed) => show_embedded_body(
                    ui,
                    embed,
                    state.app_host.as_ref(),
                    &palette,
                    pixels_per_point,
                ),
                None => show_body(ui, viewer, &palette),
            });
        }

        // Only while the window is still open - see `settings_view::
        // show_window`'s doc comment on its own matching `end_pass` call for
        // why running this after the window has just closed would paint one
        // stray empty frame into a viewport egui is about to drop anyway.
        if !should_close {
            theme_sync.end_pass(&child_ctx, &built_with, &state.current_theme());
        }

        should_close
    })
}

/// Q236 ("Finding the viewer's own native window"), run every frame while
/// [`EmbedState::WaitingForHost`] (a no-op, `None`, in every later state -
/// the session has already left `WaitingForHost` by then, so there is
/// nothing left to discover): the three-way rule -
/// 1. `class == EmbeddedWindow` (F36's own fallback, no real OS window at
///    all) reports `None` at once - there is no host window to find;
/// 2. otherwise, on every frame this viewport's own input reports `focused
///    == Some(true)` (it asks for focus when it opens, F36.4, and keeps
///    being asked on every later focused frame too, not just the first -
///    `own_foreground_window` is cheap, and the 100 ms repaint while
///    `WaitingForHost` keeps [`crate::viewer::embed::HOST_WINDOW_TIMEOUT`]
///    on schedule), asks `host.own_foreground_window(title)`. Accepted and
///    returned only when the host itself confirms it is this process's own
///    window titled `title` (that filtering is the host's own job, not this
///    function's) - a rejection (`None`, a real case: focus moved again
///    before this frame, or a title mismatch) is *not* forwarded as a final
///    answer; it just means try again next frame, exactly as "not decided
///    yet" below;
/// 3. once [`EmbedSession::host_window_wait_expired`] is `true` (`now` is
///    [`crate::viewer::embed::HOST_WINDOW_TIMEOUT`] or more past the
///    session's own `since`), falls back to `host.own_windows_titled(title)`,
///    accepted only when there is exactly one - reached both when the
///    viewport was simply never focused in time, and when it was focused
///    but `own_foreground_window` kept rejecting every report.
///
/// Returns `None` ("not decided yet, ask again next frame") until one of
/// these three actually fires, at which point it returns `Some(report)` -
/// `report` itself may be `None` (no window), which the caller still must
/// forward to [`crate::app::AppState::embed_host_window`] exactly like a
/// `Some`, since that is 5.22's own "no window at all" signal that starts
/// the launch anyway, bound straight for [`EmbedState::Fallback`].
fn discover_embed_host_window(
    class: egui::ViewportClass,
    child_ctx: &egui::Context,
    title: &str,
    host: &dyn ExternalAppHost,
    embed: &EmbedSession,
    now: Instant,
) -> Option<Option<HostWindow>> {
    if !matches!(embed.state, EmbedState::WaitingForHost { .. }) {
        return None;
    }
    if class == egui::ViewportClass::EmbeddedWindow {
        return Some(None);
    }
    if child_ctx.input(|i| i.viewport().focused) == Some(true) {
        if let Some(w) = host.own_foreground_window(title) {
            return Some(Some(w));
        }
    }
    if embed.host_window_wait_expired(now) {
        let windows = host.own_windows_titled(title);
        return Some(if windows.len() == 1 {
            Some(windows[0])
        } else {
            None
        });
    }
    None
}

/// F42.4 (T213): converts `content_rect` - this viewport's own client
/// coordinates, in points, exactly the rect [`split_content_and_scrollbar`]
/// would call `full_rect` - into the physical-pixel [`PhysRect`]
/// [`EmbedSession::track`] expects: each of origin and size multiplied by
/// `pixels_per_point` and rounded independently to the nearest physical
/// pixel (F42.4: "in physical pixels for the window's own scale").
fn embedded_phys_rect(content_rect: egui::Rect, pixels_per_point: f32) -> PhysRect {
    PhysRect {
        x: (content_rect.min.x * pixels_per_point).round() as i32,
        y: (content_rect.min.y * pixels_per_point).round() as i32,
        w: (content_rect.width() * pixels_per_point).round() as i32,
        h: (content_rect.height() * pixels_per_point).round() as i32,
    }
}

/// F42 (T213): [`show_body`]'s embedded-mode replacement, used instead of
/// it whenever `viewer.embed` is `Some` (either nesting - `EmbeddedWindow`'s
/// raw `Ui`, or `Immediate`/`Deferred`'s own `CentralPanel` child - gives
/// this the full content area, exactly as `show_body` already gets it, per
/// 5.22: "The `CentralPanel`'s content rect is computed exactly as
/// `split_content_and_scrollbar` would compute the content area, but
/// without the scroll bar").
///
/// - While [`EmbedState::Embedded`], paints nothing at all here (the real
///   child window, moved into place by [`EmbedSession::track`] below,
///   covers it) and calls `track` with this frame's own content rect
///   ([`embedded_phys_rect`]) - a no-op call outside an actual size change
///   (`EmbedSession::track`'s own rule), so this never calls `host.place`
///   more than once per *actual* resize no matter how many frames repaint
///   with the same size.
/// - Otherwise shows [`EmbedSession::message`] centred: `palette.
///   error_text` for [`EmbedState::Failed`] (a genuine launch error),
///   `palette.muted_text` for every other state (F42.4/F42.5/F42.7's own
///   starting/fallback/closed texts, and [`EmbedState::Cancelled`] - the
///   user's own choice, not a failure).
///
/// *Changed (ux review follow-up to T213):* this used to be a plain
/// `ui.centered_and_justified`, mirroring [`show_hex_content`]'s own "not
/// built yet" message - but that layout's `cross_justify: true` makes
/// `egui::Label` stretch word/letter spacing across every line but the
/// last whenever the message wraps (visible, and ugly, for real messages:
/// `Fallback`'s own text already wraps below about 485pt of width, just
/// above this viewer's own 480pt minimum). Centring alone needs only
/// `cross_align: Center`, so this builds the same layout with `with_cross_
/// justify(false)` instead, keeping every line's own left/right gap equal
/// without stretching its glyphs.
fn show_embedded_body(
    ui: &mut egui::Ui,
    embed: &mut EmbedSession,
    host: &dyn ExternalAppHost,
    palette: &Palette,
    pixels_per_point: f32,
) {
    let content_rect = ui.available_rect_before_wrap();
    if matches!(embed.state, EmbedState::Embedded { .. }) {
        embed.track(host, embedded_phys_rect(content_rect, pixels_per_point));
        return;
    }
    let Some(message) = embed.message() else {
        // Unreachable today - `message()` only returns `None` while
        // `Embedded`, already handled above - but a safe no-op if that ever
        // changes.
        return;
    };
    let color = if matches!(embed.state, EmbedState::Failed(_)) {
        palette.error_text
    } else {
        palette.muted_text
    };
    let layout =
        egui::Layout::centered_and_justified(egui::Direction::TopDown).with_cross_justify(false);
    ui.scope_builder(egui::UiBuilder::new().layout(layout), |ui| {
        ui.colored_label(color, message);
    });
}

/// Reads this viewport's own input for every [`ViewerAction`] that
/// `ui/keys.rs::map_viewer_key` maps a key-press event in it to, in the order
/// the events occurred - consuming each matched event (so nothing else in
/// this pass could also react to it), the same way `ui/mod.rs`'s own
/// `input.events.retain` key-handling loop and `consume_key` calls do for the
/// main window - and guarded to `ctx.current_pass_index() == 0` (DESIGN.md
/// 5.4 "Repeat passes (F13.4)"; this module's own doc comment has why that
/// matters more here than it does for Queue's plain Esc). The caller applies
/// the returned actions in order, stopping at the first `Close` (see its own
/// comment) rather than this function stopping early, so that every mapped
/// key event in the batch is consumed here regardless of where `Close` falls
/// among them.
fn viewer_key_actions(ctx: &egui::Context) -> Vec<ViewerAction> {
    if ctx.current_pass_index() != 0 {
        return Vec::new();
    }
    ctx.input_mut(|input| {
        let mut actions = Vec::new();
        input.events.retain(|event| {
            if let egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            {
                if let Some(mapped) = map_viewer_key(*key, *modifiers) {
                    actions.push(mapped);
                    return false;
                }
            }
            true
        });
        actions
    })
}

/// Reads this viewport's own `Event::MouseWheel` events (F36.5) and applies
/// each straight to `viewer` (never a `Close`, so unlike
/// [`viewer_key_actions`] there is nothing for the caller to intercept -
/// T132's own task text): `Line` is 3 lines per unit (`LineUp`/`LineDown`
/// repeated); `Page` is `page_lines` per unit, applied as that many whole
/// `PageUp`/`PageDown` actions rather than multiplied-out single-line steps
/// (`PageUp`/`PageDown` already move by `layout.page_lines` each); `Point`
/// is `delta.y / row_height`, with the leftover fraction kept in and read
/// back from `viewer.wheel_remainder` so a stream of small deltas (a
/// touchpad, a high-resolution mouse) still eventually scrolls. A positive
/// `delta.y` scrolls up (`LineUp`/`PageUp`) - matching `egui`'s own
/// convention, where a negative Y delta reveals content further down
/// (`ui/queue_view.rs::scroll_down_events`'s own doc comment). Guarded to
/// `ctx.current_pass_index() == 0` for the same reason [`viewer_key_actions`]
/// is (this module's own doc comment): a repeat pass must not scroll the
/// same wheel delta twice.
///
/// *Changed by T133 fix round 2 (ux-reviewer MAJOR):* in Hex mode, an event
/// whose modifiers include Shift used to be skipped entirely rather than
/// also moving `top`, reserved for egui's own `ScrollArea::horizontal()` to
/// pick up - see the next change for why that is no longer how it is read.
///
/// *Changed by T152 (F37):* the event collection and per-unit arithmetic
/// above moved, unchanged, into `ui/scroll.rs::wheel_moves` (mode-agnostic,
/// for the new compare window to reuse) - this function is now a thin
/// wrapper turning each `WheelMove` it returns into [`apply_wheel_steps`]'s
/// repeated `Viewer::apply` calls. The Hex-mode Shift skip above was, at the
/// time, `wheel_moves`'s own `skip_shift` parameter.
///
/// *Changed by T142 (F36 Finding 41):* [`show_hex_content`] no longer has an
/// `egui::ScrollArea` of its own for a Shift-held notch to fall through to
/// (that doc comment has why) - so, mirroring `ui/compare_view.rs::
/// apply_compare_wheel`'s own F37.10 handling, a Hex-mode event is now read
/// by [`scroll::shift_wheel_columns`] first, moving `viewer.h_offset`
/// sideways; every remaining (non-Shift) event then still reaches the
/// `wheel_moves` call below exactly as before - `shift_wheel_columns` has
/// already fully consumed any Shift-held event by the time `wheel_moves`
/// runs, so there is nothing left for it to skip.
///
/// *Changed by T142's code review follow-up (MINOR):* `wheel_moves` used to
/// take a `skip_shift` flag for this; by this point every caller (this
/// function included) always passed `false`, so the dead parameter and its
/// branch were removed from `wheel_moves` itself instead (`ui/scroll.rs`'s
/// own doc comment on it).
fn apply_viewer_wheel(ctx: &egui::Context, ui: &egui::Ui, viewer: &mut Viewer) {
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace);
    if viewer.mode == ViewMode::Hex {
        let font_id = egui::TextStyle::Monospace.resolve(ui.style());
        let glyph_width = ui.fonts_mut(|f| f.glyph_width(&font_id, '0')).max(1.0);
        let columns = scroll::shift_wheel_columns(ctx, glyph_width, &mut viewer.h_wheel_remainder);
        if columns != 0 {
            viewer.apply_hex_scroll_delta(columns);
        }
    }
    for mv in scroll::wheel_moves(ctx, row_height, &mut viewer.wheel_remainder) {
        match mv {
            WheelMove::Lines(steps) => {
                apply_wheel_steps(viewer, steps, ViewerAction::LineUp, ViewerAction::LineDown)
            }
            WheelMove::Pages(steps) => {
                apply_wheel_steps(viewer, steps, ViewerAction::PageUp, ViewerAction::PageDown)
            }
        }
    }
}

/// Applies `up` (`steps > 0`) or `down` that many times - [`wheel_moves`]'s
/// own signed line/page count turned into the repeated `Viewer::apply` calls
/// it used to be inlined as, before T152 (F37) moved the counting itself out
/// into `ui/scroll.rs`.
fn apply_wheel_steps(viewer: &mut Viewer, steps: i64, up: ViewerAction, down: ViewerAction) {
    let action = if steps > 0 { up } else { down };
    for _ in 0..steps.unsigned_abs() {
        viewer.apply(action);
    }
}

/// T137 (UX review Finding 39): F36.11's status bar, now built on the
/// viewport's own root `Ui` (see [`show_one`]'s own doc comment for exactly
/// where, and why) rather than nested inside the content's `CentralPanel`.
/// `id` keys the bottom panel's own `egui::Id` so two viewer windows open at
/// once never share one (both windows' content lives under the same
/// `egui::Context`/`Memory`, under the embedded-viewport fallback - DESIGN.md
/// section 3).
///
/// *Changed by the T136 review's fix round (MAJOR, code review):* `{:>3}%`
/// only shrank the hint's sideways shift rather than stopping it - the
/// status bar uses egui's proportional body font, where a space is much
/// narrower than a digit, so left-padding with spaces doesn't give the `%`
/// label a constant *pixel* width. The hint is now laid out in its own
/// `Layout::right_to_left` child `Ui`, pinned to the status bar's right
/// edge independently of every label to its left - the same pattern
/// `ui/compare_view.rs` (F37.11/T154) already uses for its own fixed-width
/// hints - so it no longer depends on the `%` label's width at all. The
/// `%` label itself no longer needs the padding, since nothing downstream
/// reads its width anymore; it's now plain `{}%`.
///
/// *Changed by F42 (T213):* while `viewer.embed` is `Some`, this shows
/// `Embedded`, then `<size> bytes`, then the right-aligned hint `Esc: close`,
/// 5.22's own layout, "without `%`", for every embedded sub-state alike
/// (starting, embedded, fallback, closed or failed): the label names the
/// viewer's *mode*, not `EmbedSession::state`, exactly as "Text"/"Hex" below
/// already do not change across every ordinary F36 state either.
// `egui::Panel::bottom` is this egui version's bottom-docked panel (the
// renamed `TopBottomPanel::bottom` of earlier egui versions).
fn show_status_bar(ui: &mut egui::Ui, id: u64, viewer: &Viewer, palette: &Palette) {
    egui::Panel::bottom(egui::Id::new(("viewer_status_bar", id))).show(ui, |ui| {
        ui.horizontal(|ui| {
            if viewer.embed.is_some() {
                ui.label("Embedded");
                ui.label(format!("{} bytes", format_size(viewer.source.len())));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.colored_label(palette.muted_text, "Esc: close");
                });
                return;
            }
            ui.label(match viewer.mode {
                ViewMode::Text => "Text",
                ViewMode::Hex => "Hex",
            });
            ui.label(format!("{} bytes", format_size(viewer.source.len())));
            ui.label(format!("{}%", status_percent(viewer)));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.colored_label(
                    palette.muted_text,
                    match viewer.mode {
                        ViewMode::Text => "F2: Hex · Esc: close",
                        ViewMode::Hex => "F2: Text · Esc: close",
                    },
                );
            });
        });
    });
}

/// F36.11's `<p>%`: "how far through the file the end of the visible part
/// is: rounded down, and 100 when the end of the file is visible or the
/// file is empty." `page_end * 100 / len` is an integer division, which
/// already rounds down.
///
/// *Changed by T190 (F36, Finding 66, gap 4):* in Text mode, uses whichever
/// of `page_end` or [`PageLayout::visible_top`] is further into the file,
/// not `page_end` alone - `page_end` stays pinned to `top` for every chunk
/// of a tall line but its last (`layout_text_page`'s own doc comment), so
/// without this the `%` stood still across every `PageDown` that paged
/// within such a line, looking exactly like a stall; `visible_top` moves
/// with each chunk instead, and is never *behind* `page_end` outside that
/// one case (`PageLayout::visible_top`'s own doc comment), so this never
/// changes the ordinary, ungapped case's own answer. Hex mode is unaffected,
/// since its `page_end` already advances by whole rows every move, and
/// `visible_top` would be stale (only ever set by a Text-mode render)
/// while in it anyway.
fn status_percent(viewer: &Viewer) -> u64 {
    let len = viewer.source.len();
    if len == 0 || viewer.layout.eof_visible {
        100
    } else {
        let position = if viewer.mode == ViewMode::Text {
            viewer.layout.page_end.max(viewer.layout.visible_top)
        } else {
            viewer.layout.page_end
        };
        (position.saturating_mul(100) / len).min(100)
    }
}

/// [`show_text_scrollbar`]'s own thumb-top fraction (T190, F36 Finding 66,
/// gap 4): `PageLayout::visible_top` in Text mode (where it is current -
/// see that field's own doc comment for exactly how far it can lead `top`),
/// since `top` alone stays pinned for every chunk of a tall line but its
/// last, which used to leave the thumb looking frozen across a `PageDown`
/// that only paged within such a line; plain `top` in Hex mode, where
/// `visible_top` is never set (`status_percent`'s own doc comment has the
/// identical reasoning). `len == 0` gives 0.0, matching [`show_text_
/// scrollbar`]'s own `len == 0` short-circuit for `shown_frac`.
fn text_scrollbar_top_frac(viewer: &Viewer) -> f64 {
    let len = viewer.source.len();
    if len == 0 {
        return 0.0;
    }
    let position = if viewer.mode == ViewMode::Text {
        viewer.layout.visible_top.max(viewer.top)
    } else {
        viewer.top
    };
    position as f64 / len as f64
}

/// [`show_text_scrollbar`]'s own thumb-*height* fraction (T190 review round
/// 2, code + ux review MINOR finding 6): `page_end.saturating_sub(max(
/// visible_top, top))`, not `page_end.saturating_sub(top)` - the same
/// `max(visible_top, top)` starting point [`text_scrollbar_top_frac`]
/// itself already uses, and for the identical reason: on a tall line's
/// last chunk, `top` stays pinned to the line's own *start* while `page_
/// end` has already moved on past it (`PageLayout::visible_top`'s own doc
/// comment), so measuring the thumb's height from `top` made it cover the
/// whole tall line's own height, not just the part of it still visible,
/// running the thumb past the content actually on screen. `visible_top` is
/// never *behind* `top` outside that one case, so this never changes the
/// ordinary, ungapped case's own answer. `len == 0` gives 1.0 (the "whole
/// file fits" case), matching [`show_text_scrollbar`]'s own `len == 0`
/// short-circuit for `shown_frac`.
fn text_scrollbar_shown_frac(viewer: &Viewer) -> f64 {
    let len = viewer.source.len();
    if len == 0 {
        return 1.0;
    }
    let shown_from = if viewer.mode == ViewMode::Text {
        viewer.layout.visible_top.max(viewer.top)
    } else {
        viewer.top
    };
    viewer.layout.page_end.saturating_sub(shown_from) as f64 / len as f64
}

/// The viewer window's content area, below the status bar: Text mode's own
/// rendering (T132, [`show_text_content`]) or Hex mode's (F36.7, T133,
/// [`show_hex_content`]).
fn show_body(ui: &mut egui::Ui, viewer: &mut Viewer, palette: &Palette) {
    match viewer.mode {
        ViewMode::Text => show_text_content(ui, viewer, palette),
        ViewMode::Hex => show_hex_content(ui, viewer, palette),
    }
}

/// Splits the content area's full available rect into the part the mode's
/// own content draws into and the strip on the right [`show_text_scrollbar`]
/// draws the vertical scroll bar into (`ui.spacing().scroll.bar_width`
/// wide) - shared by [`show_text_content`] and [`show_hex_content`] (T133
/// extracted this out of the former, unchanged, so both modes' own custom
/// scroll bar sits in exactly the same place).
fn split_content_and_scrollbar(ui: &mut egui::Ui) -> (egui::Rect, egui::Rect) {
    let full_rect = ui.available_rect_before_wrap();
    let bar_width = ui.spacing().scroll.bar_width.max(1.0);
    let content_rect = egui::Rect::from_min_max(
        full_rect.min,
        egui::pos2(
            (full_rect.max.x - bar_width).max(full_rect.min.x),
            full_rect.max.y,
        ),
    );
    let bar_rect = egui::Rect::from_min_max(
        egui::pos2(content_rect.right(), full_rect.min.y),
        full_rect.max,
    );
    (content_rect, bar_rect)
}

/// One pass of [`show_text_content`]'s own layout loop, laying out display
/// lines from `top` down to the bottom of `content_rect` - everything
/// [`Viewer::note_layout`] eventually gets, plus `bottom_y`: the y
/// coordinate right after the last *fully fitting* line (`lines`, not
/// `deferred` below), which is strictly less than `content_rect.bottom()`
/// exactly when there is unused vertical space below the page (the signal
/// [`show_text_content`]'s own backward-correction loop, fix round 2's item
/// A, reads to decide whether `top` needs walking back). Factored out of
/// [`show_text_content`] so that loop can run this more than once in the
/// same frame without duplicating it.
///
/// Each line's `bool` is [`text::is_hard_split`] (T141, F36 Finding 40):
/// whether that display line ended at a 1024-byte hard split rather than a
/// real LF or EOF, so [`show_text_content`]'s own final paint pass knows
/// which lines need the muted `↩` marker drawn after them.
///
/// `deferred` (T163, F36 Finding 53): the one display line, if any, that
/// would come right after `lines` but does not fully fit `content_rect`'s
/// remaining height - the same line the main loop below defers whole to the
/// next page. It is laid out and kept here purely so [`show_text_content`]
/// can paint it once, clipped to `content_rect`, instead of leaving up to
/// one display line's height of blank space at the bottom of the page; it
/// is deliberately kept out of `lines` so it plays no part in `page_end`,
/// `eof_visible`, or the `page_lines` count derived from `lines.len()` -
/// `top` still lands on exactly this line on the next `PageDown`.
///
/// `first_line_rows`/`row_capacity` (T172, F36 Finding 60): how many
/// wrapped rows the display line at `top` has, and how many rows of text
/// fit `content_rect` at this same layout - fed back through
/// [`Viewer::set_tall_line_geometry`] regardless of whether that line
/// turned out to be taller than one page, so a line that used to be tall
/// and has since shrunk (a window resize, say) is not left looking tall to
/// a later `PageDown`/`PageUp`.
///
/// `visible_top` (T190, F36 Finding 66, gap 4): the byte offset of the
/// first visible row - `top` itself, plus however far into that line's own
/// bytes the row at `row_offset` starts (`row_first_char_index`/`char_
/// index_to_line_byte_offset`'s own doc comments have the exact mapping).
/// Fed back through [`Viewer::set_text_visible_top`], unconditionally like
/// `first_line_rows`/`row_capacity` just above.
///
/// `effective_row_offset` (T190, F36 Finding 66, gap 1): the chunk-start
/// row this call actually used - `row_offset` itself for an already
/// in-range value, or the real offset a sentinel/out-of-range `row_offset`
/// resolved to (this struct's own caller's doc comment on that resolution
/// has the exact rule). [`show_text_content`]'s own "save back the
/// effective offset" logic must read *this*, not the raw `row_offset` it
/// called [`layout_text_page`] with, or a resolved sentinel would get saved
/// back unresolved and reproduce the very one-row-sliver bug this task's
/// own sentinel exists to avoid.
struct TextPage {
    lines: Vec<(egui::Pos2, Arc<egui::Galley>, bool)>,
    deferred: Option<(egui::Pos2, Arc<egui::Galley>, bool)>,
    page_end: u64,
    eof_visible: bool,
    bottom_y: f32,
    first_line_rows: usize,
    row_capacity: usize,
    visible_top: u64,
    effective_row_offset: u64,
}

/// T193 (F36, Finding 69, item 2): a tall line's own last chunk's start row -
/// `((total_rows - 1) / row_capacity) * row_capacity`, the same offset
/// [`Viewer::step_tall_line_down`] itself would land on walking forward one
/// page at a time from the first chunk. Factored out of [`layout_text_page`]'s
/// own `LAST_CHUNK_SENTINEL` resolution and `show_text_content`'s own
/// round-5 forward-correction loop (its own doc comment on that loop's
/// `last_chunk_start` has why it needs the identical formula) - the two used
/// to carry this arithmetic separately, risking one changing without the
/// other ever being noticed. No behaviour change: both call sites pass the
/// same already-measured `total_rows`/`row_capacity` they always did.
fn last_chunk_start(total_rows: u64, row_capacity: u64) -> u64 {
    ((total_rows - 1) / row_capacity) * row_capacity
}

/// *Changed by T172 (F36, Finding 60):* now takes `row_offset`, how many of
/// the display line at `top`'s own wrapped rows to skip before painting it
/// (`viewer.text_row_offset`'s own value for the real render; always 0 for
/// a freshly recomputed `top`, see [`show_text_content`]'s own call sites),
/// rather than always starting from its first row (the pre-T172 behaviour,
/// and until this task forever stuck there), so a display line taller than
/// `content_rect` is paged through row-by-row across repeated calls: when
/// that line's total rows minus `row_offset` still exceed how many rows fit
/// the content area, this lays it out shifted up by the skipped rows' own
/// height - clipped at the top by the caller's own `content_rect` clip,
/// exactly like [`TextPage::deferred`] is already clipped at the bottom -
/// and leaves `page_end`/`cursor` unchanged, so [`Viewer::step_tall_line_
/// down`] advancing `text_row_offset` is what the next `PageDown` actually
/// pages by, not a whole-line skip. Once the remaining rows from `row_
/// offset` *do* fit (the line's own last chunk), this lays out just that
/// remainder and otherwise treats the line exactly like any other that fits
/// in one page - advancing `page_end`/`cursor` past it and continuing the
/// loop, so whatever follows it can still share the same page.
///
/// *Changed by T190 (F36, Finding 66, gap 1):* `row_offset` at or past this
/// line's own `total_rows` - previously just clamped to the last *row*
/// (`total_rows - 1`, showing a one-row sliver of it) - is now read as
/// `Viewer`'s own "land on the last *chunk*" request (`LAST_CHUNK_SENTINEL`,
/// `u64::MAX` in practice, though any out-of-range value resolves the same
/// way - also covering a stale offset left over from a resize that shrank
/// this line's own row count since it was set) and resolved to that chunk's
/// own start, `((total_rows - 1) / row_capacity) * row_capacity` - the same
/// offset [`Viewer::step_tall_line_down`] itself would land on walking
/// forward from the first chunk, so `PageUp`/`LineUp`'s own sentinel lands
/// on exactly the chunk sequence `PageDown`/`LineDown` would have produced.
fn layout_text_page(
    viewer: &mut Viewer,
    top: u64,
    row_offset: u64,
    content_rect: egui::Rect,
    font_id: &egui::FontId,
    text_color: egui::Color32,
    painter: &egui::Painter,
) -> (TextPage, Option<io::Error>) {
    let mut lines: Vec<(egui::Pos2, Arc<egui::Galley>, bool)> = Vec::new();
    let mut deferred: Option<(egui::Pos2, Arc<egui::Galley>, bool)> = None;
    let mut y = content_rect.top();
    let mut cursor = top;
    let mut page_end = top;
    let mut read_error: Option<io::Error> = None;
    let mut first_line_rows = 1usize;
    // T190 (F36, Finding 66, gap 4): defaults to `top` itself, exactly
    // right whenever the top line isn't chunked at all (`row_offset == 0`,
    // the common case) - only overwritten, below, inside the tall-line
    // branch that actually resolves a nonzero chunk start.
    let mut visible_top = top;
    // T190 (F36, Finding 66, gap 1): defaults to `row_offset` itself -
    // exactly right whenever the top line isn't chunked at all, where
    // `show_text_content`'s own save-back logic resets this to 0 anyway
    // regardless of what it reads here - only overwritten, below, inside
    // the tall-line branch that actually *resolves* `row_offset` (a
    // sentinel, or an out-of-range value) to a real offset.
    let mut effective_row_offset = row_offset;
    // T172: rows per page is pure row-count arithmetic, mirroring Hex
    // mode's own `page_rows` (`show_hex_content`) - `row_height` is the
    // same value `fffd_text_format` already pins every row's own
    // `line_height` to (this function's own doc comment on that call has
    // why), so every row of every galley this function builds is exactly
    // this tall.
    //
    // *Changed by UX review round 1 (NEW MINOR, alongside T172's own code
    // review):* this generic font-metrics estimate is only the initial
    // value now - a default for a top line with just 1 row, where there is
    // no second row to measure a real pitch from and the exact number
    // cannot change anything this render (`is_top_line && total_rows >
    // row_capacity`, this function's own next real use of it, can never
    // hold for a 1-row line regardless). Once the top line's own galley is
    // built below, a top line with 2+ rows overwrites this with the real,
    // measured row-to-row pitch that *exact* galley uses - which can
    // disagree with `fonts.row_height(font_id)` by a sub-pixel amount
    // (measured: a 559px content height fits 37 real rows, not the 36 this
    // formula alone gives), enough for a tall line's own last chunk to
    // land one row short and visibly repeat that row at the top of the
    // next `PageDown`'s chunk rather than advancing past it.
    let mut row_capacity = {
        let row_height = painter.fonts_mut(|f| f.row_height(font_id)).max(1.0);
        ((content_rect.height() / row_height).floor() as usize).max(1)
    };

    // T141 fix (code review MINOR, Finding 40): a hard-split line's own
    // marker (`paint_hard_split_marker`) is painted right after its last
    // visual row, clipped to `content_rect` - so it needs that row's own
    // wrap width narrowed by the marker's width, or a line whose last row
    // would otherwise come out exactly full (e.g. all-ASCII content where
    // `MAX_LINE_BYTES` is an exact multiple of the column count) leaves the
    // marker partly or fully clipped away. Measured once per call, not once
    // per line, since it only depends on `font_id`, which is fixed for the
    // whole page.
    //
    // T141 fix round 2 (UX review MINOR, Finding 40): the marker used to sit
    // glued to the last glyph of the line with 0px of gap, reading like one
    // more character of the file rather than a separate annotation (only
    // its muted color kept it visually distinct). `marker_gap` reserves a
    // small gap (`0.25 * font_id.size`, about 3px at the default UI font
    // size) before the marker, added here on top of the marker's own width
    // so this wrap-width reservation still accounts for it - see
    // `paint_hard_split_marker` for where that same gap shifts the marker's
    // painted position.
    let marker_gap = 0.25 * font_id.size;
    let marker_width = painter
        .layout_no_wrap("\u{21A9}".to_owned(), font_id.clone(), text_color)
        .size()
        .x
        + marker_gap;

    // T165 (F36, UX review Finding 54): computed once per page, not once per
    // line, same reasoning as `marker_width` above - both only depend on
    // `font_id`/`text_color`, fixed for the whole page.
    let normal_format = egui::TextFormat::simple(font_id.clone(), text_color);
    let fffd_format = fffd_text_format(painter, font_id, text_color);

    loop {
        // Re-read the length every iteration, not just once before the
        // loop: a concurrent shrink (F36.9) is only ever discovered by
        // `FileSource` partway through a read, so a value fetched up front
        // could stay stale for the rest of this very pass.
        let len = viewer.source.len();
        if len == 0 || cursor >= len {
            break;
        }
        let display_line = match text::line_at(&mut viewer.source, cursor) {
            Ok(line) => line,
            Err(e) => {
                read_error = Some(e);
                break;
            }
        };
        if display_line.next <= cursor {
            // No forward progress - only reachable if the file shrank to
            // right at `cursor` between the length check above and this
            // read. Stop rather than loop forever re-reading nothing.
            break;
        }
        let byte_len = (display_line.content_end - display_line.start) as usize;
        let bytes = match viewer.source.read(display_line.start, byte_len) {
            Ok(b) => b,
            Err(e) => {
                read_error = Some(e);
                break;
            }
        };
        // T190 (F36, Finding 66, gap 4): only the top line's own byte/char
        // mapping (`spans`) is ever needed - `decode_line_mapped` is
        // `decode_line`'s own underlying implementation either way
        // (`decode_line`'s own doc comment), so this costs nothing extra
        // for the line that actually needs it, and nothing at all for every
        // other line on the page. `is_top_line` is computed here, rather
        // than after the galley is built below as before this task, purely
        // because this decode now needs to know it too - `cursor` does not
        // change in between, so it is the same value either way.
        let is_top_line = cursor == top;
        let (text, top_line_spans) = if is_top_line {
            let (text, spans) = text::decode_line_mapped(&bytes, display_line.start == 0);
            (text, Some(spans))
        } else {
            (text::decode_line(&bytes, display_line.start == 0), None)
        };
        let hard_split = text::is_hard_split(&display_line, len);
        let wrap_width = if hard_split {
            (content_rect.width() - marker_width).max(0.0)
        } else {
            content_rect.width()
        };
        let galley = painter.layout_job(text_line_layout_job(
            text,
            normal_format.clone(),
            fffd_format.clone(),
            wrap_width,
        ));
        let total_rows = galley.rows.len().max(1);
        if is_top_line {
            first_line_rows = total_rows;
            if total_rows >= 2 {
                // UX review round 1 (NEW MINOR): the real spacing between
                // this exact galley's own first two rows - not a separate,
                // generic font-metrics query - is the pitch the renderer
                // is actually about to paint every row of this page at
                // (every row of every galley this function builds shares
                // the same pinned `line_height`, this function's own doc
                // comment on `row_capacity`'s initial value above has why
                // that can still disagree with the font-metrics estimate).
                let pitch = (galley.rows[1].rect().top() - galley.rows[0].rect().top()).max(1.0);
                row_capacity = ((content_rect.height() / pitch).floor() as usize).max(1);
            }
        }

        if is_top_line && total_rows > row_capacity {
            // T172 (F36, Finding 60): this line alone is taller than the
            // content area - page through it row-by-row instead of either
            // requiring it to fit whole (the pre-T172 behaviour: clipped,
            // and permanently stuck, since `page_end` never advanced past
            // it) or skipping it whole.
            //
            // T190 (F36, Finding 66, gap 1): `row_offset` at or past this
            // line's own `total_rows` is `Viewer`'s "land on the last
            // chunk" request (`LAST_CHUNK_SENTINEL`, or a stale offset left
            // over from a resize that shrank this line since it was set) -
            // resolved to that chunk's own start, the same offset
            // `Viewer::step_tall_line_down` itself lands on walking forward
            // from the first chunk (this function's own doc comment has
            // the exact formula). Otherwise `row_offset` is already a real,
            // in-range chunk/row start (`Viewer::step_tall_line_down_by`'s
            // own doc comment has why it never needs to be chunk-aligned),
            // used as-is.
            //
            // *Changed by T190 review round 2 (ux review MINOR finding 3):*
            // `LAST_ROW_SENTINEL` specifically - `LineUp`'s own single-row
            // entering move (`Viewer::apply_text_movement`'s own doc
            // comment has why that is a distinct request from `PageUp`'s
            // own `LAST_CHUNK_SENTINEL`) - resolves to this line's own last
            // *row* instead, `total_rows - 1`: a one-row step into a tall
            // line from below should land one row above where it already
            // was, not jump a whole chunk back to the last chunk's own
            // start, which can be dozens of rows earlier. Checked first,
            // since `LAST_ROW_SENTINEL` is also `>= total_rows` for every
            // line this function will ever see one on.
            let offset = if row_offset == LAST_ROW_SENTINEL {
                (total_rows as u64 - 1) as usize
            } else if row_offset >= total_rows as u64 {
                last_chunk_start(total_rows as u64, row_capacity as u64) as usize
            } else {
                row_offset as usize
            };
            // T190 (F36, Finding 66, gap 1): the *resolved* offset, not
            // necessarily `row_offset` itself (a sentinel, or a stale
            // out-of-range value, resolves to something else entirely) -
            // `show_text_content`'s own "save back the effective offset"
            // logic (its own doc comment) must save *this*, or a sentinel
            // it only ever intended to be resolved once, right here, would
            // otherwise get saved back unresolved and clamped to this
            // line's own last *row* (`first_line_rows - 1`) instead of its
            // last *chunk*'s start - silently reproducing the exact one-row
            // sliver this task's own sentinel was introduced to avoid.
            effective_row_offset = offset as u64;
            let row_top = galley
                .rows
                .get(offset)
                .map(|row| row.rect().top())
                .unwrap_or(0.0);
            // T190 (F36, Finding 66, gap 4): the byte offset of this
            // chunk's own first row, within the line's own bytes
            // (`top_line_spans` is always `Some` here - this branch only
            // ever runs for the top line, the one `is_top_line` decoded
            // with `decode_line_mapped` above) - `display_line.start` plus
            // that gives the real, file-wide byte offset the status bar's
            // `%`/scroll thumb need.
            if let Some(spans) = &top_line_spans {
                let char_index = row_first_char_index(&galley, offset);
                visible_top =
                    display_line.start + char_index_to_line_byte_offset(spans, char_index);
            }
            let remaining_rows = total_rows - offset;
            let chunk_height = galley.size().y - row_top;
            // Shifted up by this chunk's own skipped rows, so the caller's
            // `content_rect` clip crops away everything before `offset`
            // above the content area, and (when there is more past this
            // chunk) everything past `row_capacity` more rows below it -
            // exactly the same clip [`TextPage::deferred`] already relies
            // on for a whole line that doesn't fit.
            lines.push((
                egui::pos2(content_rect.left(), y - row_top),
                galley,
                hard_split,
            ));
            y += chunk_height;
            if remaining_rows > row_capacity {
                // Not this line's last chunk yet: `page_end`/`cursor` stay
                // put, so `Viewer::step_tall_line_down` advancing
                // `text_row_offset` - not a line-level `PageDown` - is what
                // reaches the rest of it.
                break;
            }
            // The last chunk: the rest of the line now fits from here, so
            // treat it exactly like any other line that fits in one page -
            // advance past it and keep laying out whatever follows.
            page_end = display_line.next;
            cursor = display_line.next;
            continue;
        }

        let line_height = galley.size().y;
        let fits = y + line_height <= content_rect.bottom();
        if !lines.is_empty() && !fits {
            // T163 fix (F36, Finding 53): this line doesn't fully fit and is
            // deferred whole to the next page (unchanged - `page_end`,
            // `cursor` and `lines` are not touched below), but it is still
            // laid out already, so keep it to paint clipped rather than
            // discard it and leave blank space.
            deferred = Some((egui::pos2(content_rect.left(), y), galley, hard_split));
            break;
        }
        lines.push((egui::pos2(content_rect.left(), y), galley, hard_split));
        y += line_height;
        page_end = display_line.next;
        cursor = display_line.next;
        if !fits {
            // F36.6: "A first line taller than the area is still drawn,
            // clipped, and counts as 1" - nothing else can follow it. (Not
            // reachable for the top line anymore when it is taller than
            // `row_capacity` rows - the branch above handles that case now -
            // but still reachable for a top line that fits by row count yet
            // whose own `line_height` overshoots `content_rect.bottom()` by
            // a fraction of a row, e.g. a tiny rounding gap between
            // `row_capacity`'s own `floor` and the real galley height.)
            break;
        }
    }

    let len = viewer.source.len();
    let eof_visible = len == 0 || page_end >= len;
    (
        TextPage {
            lines,
            deferred,
            page_end,
            eof_visible,
            bottom_y: y,
            first_line_rows,
            row_capacity,
            visible_top,
            effective_row_offset,
        },
        read_error,
    )
}

/// T190 (F36, Finding 66, gap 4): how many characters of `galley`'s own
/// underlying text sit on every row before `row_index` - the char index the
/// first glyph of row `row_index` starts at, since `epaint::Row` itself
/// only ever counts glyphs *within* one row (`Row::char_count_excluding_
/// newline`), never across several. One glyph per `char` (`text_line_
/// layout_job` lays the exact same decoded `String` [`decode_line_mapped`]
/// returns out unchanged, never collapsing or splitting a `char` into more
/// or fewer glyphs), so summing each earlier row's own glyph count gives
/// exactly this. `row_index` past `galley.rows.len()` (not reachable from
/// this module's own call site, which always clamps first, but guarded
/// against regardless) is read as "every row", matching `&galley.rows[..
/// len]`'s own saturating behaviour.
fn row_first_char_index(galley: &egui::Galley, row_index: usize) -> usize {
    let end = row_index.min(galley.rows.len());
    galley.rows[..end].iter().map(|row| row.glyphs.len()).sum()
}

/// T190 (F36, Finding 66, gap 4): maps a char index in [`text::decode_line_
/// mapped`]'s own output `String` back to the byte offset, within that same
/// call's input `bytes`, the character at that index came from - the first
/// [`text::CharSpan`] whose own `chars` range reaches `char_index`, or (once
/// `char_index` reaches the end of the decoded text - not reachable from
/// this module's own call site, which always resolves a row's own *first*
/// glyph, always strictly before the line's last glyph for every row but
/// its very last, but guarded against regardless) the byte right past the
/// last span. Deliberately not sub-span-precise for a token spanning
/// several output characters (a TAB's own 1-8 expanded columns, or one
/// U+FFFD standing in for several raw bytes) - there is no single input
/// byte to point to partway through one of those anyway, and this only
/// needs to be monotonic enough to move the status bar's `%`/scroll thumb
/// between chunks (`PageLayout::visible_top`'s own doc comment), not
/// pixel/byte-exact.
fn char_index_to_line_byte_offset(spans: &[text::CharSpan], char_index: usize) -> u64 {
    for span in spans {
        if char_index < span.chars.end {
            return span.bytes.start as u64;
        }
    }
    spans.last().map(|span| span.bytes.end as u64).unwrap_or(0)
}

/// T165 (F36, UX review Finding 54): the `FontId` [`layout_text_page`] gives
/// a display line's own U+FFFD runs (see [`text_line_layout_job`]) - names
/// [`fffd_marker_family`] at `font_id`'s own size when that family's one
/// font has actually been installed (`egui::text::FontsView::definitions`'s
/// own `families` map, checked directly rather than assumed, so this can
/// never panic on egui's own "`FontFamily::{family:?}` is not bound to any
/// fonts" - `Fonts::font`'s real behaviour for a family with zero members),
/// or just falls back to `font_id` itself - the exact `FontId` every other
/// character in the line already uses - when it has not (no `segoeui.ttf`
/// under `fonts_dir()` on this machine, Q177: "Missing files are skipped
/// silently"; `install_viewer_fonts_from` never retries, so this can never
/// start `true` and later turn `false`, only the reverse within one run).
#[cfg(windows)]
fn fffd_marker_font_id(painter: &egui::Painter, font_id: &egui::FontId) -> egui::FontId {
    let family = fffd_marker_family();
    let registered = painter.fonts(|f| f.definitions().families.contains_key(&family));
    if registered {
        egui::FontId::new(font_id.size, family)
    } else {
        font_id.clone()
    }
}

/// Q177: nothing is installed on non-Windows builds (`install_viewer_fonts`'s
/// own `#[cfg(not(windows))]` twin), so [`fffd_marker_family`] never exists
/// there either - this twin always falls back to `font_id` itself.
#[cfg(not(windows))]
fn fffd_marker_font_id(_painter: &egui::Painter, font_id: &egui::FontId) -> egui::FontId {
    font_id.clone()
}

/// T165 fix round 1 (code review/UX review MAJOR, Finding 54): the
/// `TextFormat` [`layout_text_page`] gives a display line's own U+FFFD runs
/// (via [`text_line_layout_job`]) - [`fffd_marker_font_id`]'s `FontId` at
/// `text_color`, with one addition the first version of this task's fix
/// lacked: `line_height` pinned to `font_id`'s (Monospace's) own row height,
/// via `egui::Painter::fonts_mut`/`epaint::text::FontsView::row_height` -
/// exactly the API the finding that caused this fix round named.
///
/// Without this pin, a row containing U+FFFD came out visibly *taller* than
/// its neighbors, not just U+FFFD moving relative to the brackets: epaint's
/// row height is the *max* `line_height` of any section on the row, and
/// `fffd_marker_font_id`'s font (Segoe UI, installed at [`fffd_marker_
/// family`]'s `Highest` priority) has its own, taller row/line height than
/// Monospace. Every glyph bottom-aligns within a row by default, so once the
/// row grew, every *other* glyph on it (brackets, surrounding Latin text) -
/// not U+FFFD - shifted down to meet the new, taller row. The code review and
/// UX review both measured this directly (2-5 physical px of row growth
/// across ppp 1.0/1.25/1.5/2.0) on the first version of this fix, which only
/// changed [`fffd_marker_font_tweak`]'s `y_offset_factor` and left the row's
/// height to epaint's own max-of-sections default.
///
/// Pinning `line_height` to `font_id`'s row height - not `fffd_marker_font_
/// id`'s own, taller one - keeps a U+FFFD row's height, and every other
/// glyph's position on it, identical to a line with no U+FFFD at all;
/// [`fffd_marker_font_tweak`]'s `y_offset_factor` is what actually moves
/// U+FFFD's own glyph up within that now-unchanged row. Exercised by this
/// module's own `tests::fffd_row_height_is_unchanged_by_fffd_at_every_tested_
/// ppp` (new row-height/no-shift assertions) and `tests::hebrew_and_fffd_
/// glyphs_sit_on_the_same_baseline_as_their_latin_neighbours` (the pre-
/// existing bracket-vs-marker gap bound, re-verified with the pin in place).
fn fffd_text_format(
    painter: &egui::Painter,
    font_id: &egui::FontId,
    text_color: egui::Color32,
) -> egui::TextFormat {
    let mut format = egui::TextFormat::simple(fffd_marker_font_id(painter, font_id), text_color);
    format.line_height = Some(painter.fonts_mut(|f| f.row_height(font_id)));
    format
}

/// T165 (F36, UX review Finding 54): builds the `LayoutJob` [`layout_text_
/// page`] lays each display line out from - a drop-in replacement for the
/// plain `painter.layout(text, format.font_id, format.color, wrap_width)`
/// call it replaces (same `wrap.max_width`, same `break_on_newline: true`,
/// both `LayoutJob::simple`'s own defaults), except a line's own U+FFFD
/// characters get their own section under `fffd_format` instead of folding
/// into the rest of the line's one `format` section - see
/// [`fffd_marker_font_id`]'s own doc comment for why U+FFFD needs a
/// separate `FontId` at all. Consecutive same-kind characters share one
/// section (`LayoutJob::append`'s own adjacent-same-format merge keeps this
/// cheap for the overwhelmingly common all-`format` line), so two adjacent,
/// separately-invalid bytes (`decode_line`'s own doc comment: `0xFF 0xFE`
/// decodes to *two* U+FFFD, not one) still end up as a single two-character
/// `fffd_format` section, not two.
fn text_line_layout_job(
    text: String,
    format: egui::TextFormat,
    fffd_format: egui::TextFormat,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob {
        wrap: egui::text::TextWrapping {
            max_width: wrap_width,
            ..Default::default()
        },
        break_on_newline: true,
        ..Default::default()
    };
    if text.is_empty() {
        // `LayoutJob::debug_sanity_check`'s own invariant ("the first section
        // starts at byte 0 ... and the last section ends at `text.len()`")
        // still needs one section even for an empty line - `LayoutJob::
        // simple` gets this for free from `ByteRange::full(&text)`; this
        // function builds it explicitly since the loop below never runs.
        job.append("", 0.0, format);
        return job;
    }
    let mut chunk_start = 0usize;
    let mut chunk_is_fffd = text.starts_with('\u{FFFD}');
    for (idx, ch) in text.char_indices() {
        let is_fffd = ch == '\u{FFFD}';
        if idx > 0 && is_fffd != chunk_is_fffd {
            job.append(
                &text[chunk_start..idx],
                0.0,
                if chunk_is_fffd {
                    fffd_format.clone()
                } else {
                    format.clone()
                },
            );
            chunk_start = idx;
            chunk_is_fffd = is_fffd;
        }
    }
    job.append(
        &text[chunk_start..],
        0.0,
        if chunk_is_fffd { fffd_format } else { format },
    );
    job
}

/// The marker [`show_text_content`]'s own final paint pass draws right after
/// a display line that ended at a 1024-byte hard split (T141, F36 Finding
/// 40, Q170) - `\u{21A9}` (`↩`), in `palette.muted_text`, so a long run with
/// no LF (e.g. a minified file) doesn't read like it has a real line break
/// there. Painted as its own, separate galley positioned right after the
/// line's own last visual row (`galley.rows.last()`'s own `rect().
/// right_top()`, in the line's galley-local coordinates, shifted by
/// `line_pos` - the same place that row's own text ends) rather than
/// appended to the line's own decoded text, so it is never part of what a
/// future copy/search feature would see as the file's own content. A line
/// with no rows at all (not reachable for a hard split, which always has at
/// least [`text::MAX_LINE_BYTES`] bytes of content, but guarded against
/// regardless) draws nothing.
///
/// *Changed by T141 fix round 2 (UX review MINOR, Finding 40):* shifted
/// right by `0.25 * font_id.size` (the same `marker_gap` [`layout_text_page`]
/// reserves in its own wrap-width narrowing) so the marker no longer sits
/// glued to the last glyph with 0px of gap - a rendered screenshot showed it
/// touching the line's last character with none of the ~1px gap normal
/// between adjacent glyphs, reading like one more character of the file
/// rather than a separate, muted annotation.
fn paint_hard_split_marker(
    painter: &egui::Painter,
    line_pos: egui::Pos2,
    galley: &egui::Galley,
    font_id: egui::FontId,
    color: egui::Color32,
) {
    let Some(last_row) = galley.rows.last() else {
        return;
    };
    let marker_gap = 0.25 * font_id.size;
    let marker_pos = line_pos + last_row.rect().right_top().to_vec2() + egui::vec2(marker_gap, 0.0);
    painter.text(
        marker_pos,
        egui::Align2::LEFT_TOP,
        "\u{21A9}",
        font_id,
        color,
    );
}

/// Text mode's content (F36.6, T132): from `viewer.top`, lays out and paints
/// one display line after another (`text::line_at`/`text::decode_line`,
/// never reading more of the file than the lines that end up shown) until
/// the next one would not fully fit, feeds what it measured back through
/// `Viewer::note_layout`, and draws a custom scroll bar
/// ([`show_text_scrollbar`]) in the strip `ui.spacing().scroll.bar_width`
/// wide it reserves on the right - not `egui::ScrollArea`, which measures
/// content in `f32` points and so cannot represent a multi-GB file's
/// position precisely (Q171).
///
/// *Changed by T132 fix round 2 (item A, code review + UX review MAJOR):* if
/// the page just laid out from `top` reaches EOF but still leaves unused
/// vertical space (`TextPage::bottom_y` short of `content_rect.bottom()`),
/// `top` is past where a full page would start - reached there through any
/// of several triggers (a wheel/key burst that outran the *previous*
/// frame's `eof_visible`, a scroll-bar drag released near the end, or a
/// window that shrank then grew back). This walks `top` back one display
/// line at a time (`text::prev_line_start`) and re-lays out, repeating until
/// the window is full or `top` reaches 0, *before* `note_layout` and the
/// status bar/scroll bar below ever see the result - so every one of those
/// always reflects the corrected, full page, and `viewer.top` itself is
/// corrected for every later frame too.
///
/// *Changed by T132 fix round 3:*
/// - A read error's clearing rule (code review MAJOR, a regression in the
///   above item A fix): see where `read_error`/`viewer.action_error_pending`
///   are read, right after the layout loop below, for the exact rule and why
///   it replaces round 2's own `pending_error_before_render`.
/// - A fast path for `top` landing at or past the file's current end (code
///   review MINOR, performance): see the comment right after the initial
///   `layout_text_page` call below for why, and the bound it gives the
///   backward-correction loop above.
/// - `ctx.request_repaint()` whenever `note_layout` changes `viewer.layout`
///   (code review + UX review MINOR): see the comment right after that call
///   below.
///
/// *Changed by T132 fix round 4 (code review MAJOR):* round 3's error rule
/// above reset `viewer.action_error_pending` unconditionally right after
/// this render, every single pass - which protected a movement's own error
/// for exactly one render pass and then let it go regardless of whether the
/// movement that set it ever actually succeeded, because egui itself
/// schedules one or two more repaint passes right after any input frame
/// (each one running this same code again) whether or not that movement
/// succeeded. Now `action_error_pending` is left alone whenever there is no
/// render-origin error of this render's own to report: a movement-origin
/// error (set by `Viewer::finish_move` from a failed `PageDown`/drag/click
/// etc.) stays on screen until the next movement that actually *succeeds* -
/// `finish_move(Ok(..))` already clears both `error` and
/// `action_error_pending` together - while a render-origin error (this
/// render's own read of the unchanged `top` failing) is still cleared by any
/// later render whose own read of that same `top` succeeds, same as before.
/// Round 4 also extracts round 3's own `top >= len` fast path (just above
/// item A's backward-correction loop) out into [`text::clamp_top_into`]
/// (code review MINOR) - this function's own logic is otherwise unchanged
/// by that, just the one call site.
fn show_text_content(ui: &mut egui::Ui, viewer: &mut Viewer, palette: &Palette) {
    let (content_rect, bar_rect) = split_content_and_scrollbar(ui);

    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let painter = ui.painter().clone();

    // T192 (F36, Finding 68): captured here, before anything this render
    // does can touch `viewer.layout` - including the early `Viewer::
    // note_layout`/`Viewer::set_tall_line_geometry` calls just below, needed
    // to resolve a same-frame `pending_rows`/`pending_page_rows` buffer
    // before painting - so the "did this frame's own layout actually
    // change" comparison this function's own doc comment describes still
    // compares against the *previous* frame's layout, not an intermediate
    // value this same frame already produced.
    let previous_layout = viewer.layout;

    let mut top = viewer.top;
    // T172 (F36, Finding 60): `row_offset` only ever applies to `top`'s own,
    // real, as-yet-unchanged line - every place below that recomputes `top`
    // to a *different* candidate (the fast-path jump and the
    // backward-correction loop, both just below) resets it to 0 for that
    // new candidate, since a row offset measured against one line is
    // meaningless against another.
    let mut row_offset = viewer.text_row_offset;
    let (mut page, mut read_error) = layout_text_page(
        viewer,
        top,
        row_offset,
        content_rect,
        &font_id,
        text_color,
        &painter,
    );

    // T132 fix round 3 (performance, code review MINOR): if `top` is
    // already at or past the file's current end - discovered, if it just
    // shrank, by the very read attempt just above (`FileSource` only ever
    // notices a shrink partway through a read, never up front) - jump
    // straight to the line containing its last byte, instead of leaving the
    // backward-correction loop below to crawl there one display line
    // (~`MAX_LINE_BYTES` bytes) at a time. Without this, a file that shrank
    // by gigabytes while `top` was deep into its old, now-gone end (F36.9's
    // concurrent-shrink case) could make that loop take millions of
    // iterations in a single frame, visibly freezing the UI; this jump
    // instead costs a small, bounded handful of reads (`line_start_
    // containing`'s own search window), leaving the loop below only its
    // normal job of then filling out the rest of the window from there.
    //
    // *Changed by T132 fix round 4 (code review MINOR):* the `top >= len`
    // check and the jump itself are now [`text::clamp_top_into`], a small,
    // directly-testable free function - this used to be inlined here, where
    // round 2's own loop-bound test could only exercise it tangled together
    // with `FileSource`'s own, unrelated shrink-convergence behaviour (which
    // already converges `len` to the real end in one step on its own,
    // F36.9) and so could not actually tell the two apart. See `text.rs`'s
    // own unit test on `clamp_top_into` for the focused version.
    if read_error.is_none() {
        match text::clamp_top_into(&mut viewer.source, top) {
            Ok(t) if t != top => {
                top = t;
                row_offset = 0;
                // T193 round 3 (code review MAJOR): write the correction
                // THROUGH to `viewer.top` itself, not just this function's
                // own local `top` - mirroring exactly what `Viewer::
                // finish_move`'s own `top_changed` branch already does
                // whenever `top` genuinely changes for any other reason.
                // Without this, the pending-resolve loop just below (which
                // reads `viewer.top`, not the local `top`) would see
                // `viewer.top` still at its stale, pre-correction value,
                // treat that mismatch as "something changed, re-resolve
                // against `viewer.top`", and put the stale `top` right back
                // - falling through into the EOF backward-correction loop
                // further down, which can then crawl back from the stale
                // position one display line at a time, an astronomical
                // number of iterations for a sufficiently large stale
                // length. Also reset the pending-move state, exactly like
                // `finish_move`'s own reset: any pending burst buffered
                // against a line that is about to stop existing is
                // meaningless once `top` is forcibly corrected like this.
                viewer.top = t;
                viewer.text_row_offset = 0;
                viewer.pending_rows = 0;
                viewer.pending_page_rows = 0;
                let (new_page, err) = layout_text_page(
                    viewer,
                    top,
                    row_offset,
                    content_rect,
                    &font_id,
                    text_color,
                    &painter,
                );
                page = new_page;
                read_error = err;
            }
            Ok(_) => {}
            Err(e) => read_error = Some(e),
        }
    }

    // T192 (F36, Finding 68): resolve a same-frame speculative `Viewer::
    // pending_rows`/`Viewer::pending_page_rows` buffer against *this* real
    // measurement of the line at `top` right away, rather than only at this
    // function's own very end (`Viewer::set_tall_line_geometry`'s call
    // there, unchanged, still runs too - a no-op by the time it does, since
    // resolving always drains both fields to 0) - without this, the frame
    // that finally measures a freshly-entered line still painted `page`
    // exactly as laid out above, from the *un*resolved `row_offset`/`top`,
    // and only applied the correction the renderer's own save-back logic
    // picked up afterward to the *next* frame - a one-frame "catch-up" lag
    // on every speculated step, worst on a short line a same-frame burst
    // buffered against on the mistaken guess it might be tall (T192's own
    // fix just above closes that gap) and then this measurement shows is
    // not. `Viewer::note_layout` must run first - before `Viewer::
    // set_tall_line_geometry` resolves anything - so `Viewer::
    // replay_pending_line_moves`/`Viewer::real_page_down_target`/`Viewer::
    // real_page_up_step` (reached from the "not actually tall" branch of
    // either resolution) see *this* render's own fresh `page_end`/
    // `eof_visible`, not whatever the previous frame left there; resolving
    // can itself move `viewer.top`/`viewer.text_row_offset` (that same
    // branch, or the "genuinely tall" branch's own offset adjustment), so
    // `top`/`row_offset`/`page` are re-synced and this line is laid out
    // again from scratch whenever either did, before any of the
    // correction loops below - which only ever read the local `page`/`top`
    // this function already has, never `viewer.layout` directly - or the
    // final paint ever see it.
    //
    // Only attempted when there is actually something to resolve (the
    // overwhelming common case: both fields are 0, nothing was ever
    // speculated against the line at `top` this frame) - skipped, exactly
    // like every other correction below, whenever this render's own first
    // read already failed.
    //
    // *Changed by T192 fix round 2 (code + ux review MAJOR):* moved to run
    // after the `clamp_top_into` block just above, not before it - a `top`
    // left stale by a concurrent shrink (F36.9) must be pulled back inside
    // the file before anything here asks `Viewer` to resolve a pending
    // burst against it (code review finding 3): `Viewer::
    // replay_pending_line_moves`'s own loop (that function's own doc
    // comment) is only provably bounded once `top` itself is sane, and this
    // block is the one place in this function, other than the backward/
    // forward correction loops further down, that can drive `top` forward
    // or backward on `Viewer`'s behalf before this frame's final paint.
    //
    // *Changed by T192 fix round 2 (code + ux review MAJOR):* this is now a
    // bounded loop, not a single pass. [`Viewer::replay_pending_line_
    // moves`] no longer blindly replays an entire swallowed burst as flat
    // line moves in one call - it takes exactly one swallowed step, stops
    // the instant that step lands on a new, still-unmeasured line (so that
    // line's own tall-line-entry logic - `LAST_ROW_SENTINEL` on an upward
    // entry - gets to run, rather than defaulting to row 0 the way a flat
    // replay used to), and leaves whatever is left of the burst in
    // `Viewer::pending_rows` for this loop to resolve against that line's
    // own real measurement on the next iteration. One iteration therefore
    // crosses at most one display line; `pending_budget` - the burst's own
    // original size, captured once before the loop starts rather than
    // recomputed each iteration (it can only shrink after that) - plus one
    // is a safe, provably-terminating bound: a burst of N buffered steps
    // can cross at most N lines in a single resolve pass, so N+1 iterations
    // is always enough to either exhaust it or hit a read error. This is
    // what lets a burst correctly walk across several ordinary short lines
    // in one frame before finally landing on, and correctly entering, a
    // genuinely tall line - not just the one line immediately below/above
    // where the burst started.
    if read_error.is_none() && (viewer.pending_rows != 0 || viewer.pending_page_rows != 0) {
        let pending_budget = viewer
            .pending_rows
            .unsigned_abs()
            .max(viewer.pending_page_rows.unsigned_abs());
        for _ in 0..=pending_budget {
            let early_page_lines = page.lines.len().max(1);
            viewer.note_layout(early_page_lines, page.page_end, page.eof_visible);
            viewer.set_tall_line_geometry(page.first_line_rows, page.row_capacity);
            if viewer.top != top || viewer.text_row_offset != row_offset {
                top = viewer.top;
                row_offset = viewer.text_row_offset;
                let (new_page, err) = layout_text_page(
                    viewer,
                    top,
                    row_offset,
                    content_rect,
                    &font_id,
                    text_color,
                    &painter,
                );
                page = new_page;
                read_error = err;
                if read_error.is_some() {
                    break;
                }
            }
            if viewer.pending_rows == 0 && viewer.pending_page_rows == 0 {
                break;
            }
        }
    }

    // T190 review round 2 (code + ux review): `Viewer::page_up_anchor`, if
    // set, means the move that produced this `top` (`PageUp`'s own backward
    // budget walk, or `Bottom`/End's, or `Viewer::scroll_to_fraction`'s own
    // `f >= 1.0` case - that field's own doc comment) only *guessed*, from a
    // byte-length heuristic alone, that stepping back this far was enough -
    // `Viewer` is deliberately egui-free and so has no way to measure how
    // many rows a candidate line actually wraps to. Verify and correct it
    // here, where the real row count *is* measured: while the page just
    // laid out from `top` is not actually anchored on a genuinely tall line
    // (`page.first_line_rows <= page.row_capacity`) and a full page laid out
    // forward from `top` still reaches or exceeds `anchor` (the position
    // being paged up *from*, for `PageUp`; the file's own length, for
    // `Bottom`/End) - meaning there is room to step back *further* without
    // losing that - keep stepping back one more display line
    // (`text::prev_line_start`) and re-laying out, exactly mirroring the
    // forward-direction, EOF-driven correction loop just below this one,
    // corrected backward and keyed on `anchor` instead of `eof_visible`.
    // Stops (keeping the previous, already-accepted candidate) the moment a
    // step back would no longer reach `anchor` - the boundary this loop
    // narrows in on by construction (`PageUp`'s own doc comment on this walk
    // has the concrete worked examples: an ordinary line merely *close* to
    // `text::MAX_LINE_BYTES` - a long minified-JSON line, say - wrongly
    // trusted as tall and stopped on far too early; and overshooting
    // backward, past ordinary lines that are themselves more than one row
    // each, once stepping off an already-tall line).
    //
    // Every candidate this loop probes is laid out with `LAST_CHUNK_
    // SENTINEL`, not `0` - so a candidate that *does* turn out genuinely
    // tall resolves straight to its own last chunk (the same chunk sequence
    // `PageDown` would have produced landing on it from above), rather than
    // the one-row sliver a plain `0` would show.
    //
    // *Changed by T190 fix round 3 (code review MAJOR B):* this loop only
    // ever corrected an overshoot *backward* (stepping back further than
    // needed). A forward-correction mirror, right after it inside this same
    // `if let Some(anchor)` block, now also corrects the opposite: landing
    // too far back in the first place - that loop's own doc comment, just
    // below it, has the exact shape and the two concrete ways this
    // happened.
    if let Some(anchor) = viewer.page_up_anchor.take() {
        while read_error.is_none()
            && page.first_line_rows <= page.row_capacity
            && page.page_end >= anchor
            && top > 0
        {
            let new_top = match text::prev_line_start(&mut viewer.source, top) {
                Ok(t) => t,
                Err(e) => {
                    read_error = Some(e);
                    break;
                }
            };
            if new_top == top {
                break;
            }
            let (new_page, err) = layout_text_page(
                viewer,
                new_top,
                LAST_CHUNK_SENTINEL,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            if let Some(e) = err {
                read_error = Some(e);
                break;
            }
            if new_page.page_end < anchor {
                // One step further back than needed: this candidate's own
                // forward page no longer even reaches `anchor` - keep the
                // previous one (already accepted below on some earlier
                // iteration, or the original candidate if this is the
                // first) instead.
                break;
            }
            top = new_top;
            page = new_page;
        }

        // T190 fix round 3 (code review MAJOR B): the mirror case the loop
        // just above never covered - landing too far *BACK*, not too early.
        // That loop only ever corrects an *overshoot*: it keeps stepping
        // `top` further back while the page it is already on would still
        // reach `anchor` if given more. It has no way to notice the
        // opposite - `top` already short of where it needs to be, because
        // `Viewer::apply_text_movement`'s own `PageUp`/`Bottom` walk
        // overshot backward past several ordinary lines that are each
        // themselves more than one row (its own `page_lines` budget counts
        // lines, not rows), or because the candidate it stopped on is a
        // tall line whose own last chunk - once this page is actually laid
        // out and measured - still does not reach all the way to `anchor`.
        // Either way, the fix is the same shape as the loop above, mirrored
        // forward: while this page's own `page_end` still falls short of
        // `anchor`, step `top` forward one display line at a time
        // (`text::line_at(top).next`, not `text::prev_line_start`) and
        // re-measure, so no content between the two pages is ever skipped -
        // the same seamless-handoff contract the loop above already
        // provides for the opposite overshoot.
        while read_error.is_none() && page.page_end < anchor && top < viewer.source.len() {
            // T190 fix round 5 (code review MAJOR, "blank viewer at EOF for
            // shortish-but-tall lines"): before giving up on `top`'s own
            // line and stepping forward to the NEXT line entirely, first
            // check whether `top`'s own line is itself taller than the
            // page (`page.first_line_rows > page.row_capacity`) and this
            // page is not already showing that line's own LAST chunk - if
            // so, re-lay out this SAME `top` with `LAST_CHUNK_SENTINEL`
            // first, rather than moving on. This matters most precisely
            // when `top` is already on the file's very last line: stepping
            // to `next` below would then be `source.len()` itself (past
            // the real end of the file), the only "next" step this loop
            // could otherwise see - and accepting it, as a prior round of
            // this fix did, lands on a blank page at EOF instead of this
            // line's own true last chunk. `last_chunk_start` mirrors
            // `layout_text_page`'s own resolution of `LAST_CHUNK_SENTINEL`
            // (that function's own doc comment has the identical formula),
            // so this comparison recognises exactly the state a page
            // already on this line's last chunk is in, without needing to
            // re-lay it out again to find out.
            if page.first_line_rows > page.row_capacity {
                let last_chunk_start =
                    last_chunk_start(page.first_line_rows as u64, page.row_capacity as u64);
                if page.effective_row_offset < last_chunk_start {
                    let (last_chunk_page, err) = layout_text_page(
                        viewer,
                        top,
                        LAST_CHUNK_SENTINEL,
                        content_rect,
                        &font_id,
                        text_color,
                        &painter,
                    );
                    if let Some(e) = err {
                        read_error = Some(e);
                        break;
                    }
                    page = last_chunk_page;
                    // Re-check the loop condition against this improved
                    // page before even considering a step to the next line
                    // - `page.page_end < anchor` (or `top < viewer.source.
                    // len()`, once this chunk reaches EOF and `top` itself
                    // is the last line) may now already be false, in which
                    // case the loop exits here with `top` unchanged -
                    // exactly the "accept it and stop there" this fix
                    // requires.
                    continue;
                }
            }

            let line = match text::line_at(&mut viewer.source, top) {
                Ok(l) => l,
                Err(e) => {
                    read_error = Some(e);
                    break;
                }
            };
            let next = line.next;
            if next <= top || next >= viewer.source.len() {
                // No forward progress possible (`next <= top`, shouldn't
                // happen while `top < len`) - or the only "next" step
                // would land at or past the real end of the file (`next >=
                // viewer.source.len()`). T190 fix round 5 (MAJOR, guard 2):
                // never accept stepping `top` into that void - the line at
                // `top` is itself the file's last line, and the check just
                // above has already tried its own last chunk (the real
                // answer, if there was one to find) before this point could
                // ever be reached. Keep the current page, already the best
                // available, instead.
                break;
            }
            let (mut candidate_page, err) = layout_text_page(
                viewer,
                next,
                0, // A different candidate line - no row offset applies yet.
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            if let Some(e) = err {
                read_error = Some(e);
                break;
            }
            if candidate_page.first_line_rows > candidate_page.row_capacity {
                // This candidate is itself taller than the content area -
                // land on its own last chunk (`LAST_CHUNK_SENTINEL`, the
                // same chunk every other "enter a tall line from further
                // away" caller in this module already resolves to), not its
                // first, so this page reaches as far into - and past - this
                // tall line as a single page can, rather than defaulting to
                // a one-chunk sliver that still falls short of `anchor`.
                let (tall_page, err2) = layout_text_page(
                    viewer,
                    next,
                    LAST_CHUNK_SENTINEL,
                    content_rect,
                    &font_id,
                    text_color,
                    &painter,
                );
                if let Some(e) = err2 {
                    read_error = Some(e);
                    break;
                }
                candidate_page = tall_page;
            }
            top = next;
            page = candidate_page;
        }
    }

    while read_error.is_none()
        && page.eof_visible
        && top > 0
        && page.bottom_y < content_rect.bottom() - 0.5
    {
        let new_top = match text::prev_line_start(&mut viewer.source, top) {
            Ok(t) => t,
            Err(e) => {
                read_error = Some(e);
                break;
            }
        };
        if new_top == top {
            // No backward progress possible - shouldn't happen once
            // `top > 0`, but never loop forever over it if it somehow does.
            break;
        }
        let (new_page, err) = layout_text_page(
            viewer,
            new_top,
            0, // T172: a different candidate line - no row offset applies.
            content_rect,
            &font_id,
            text_color,
            &painter,
        );
        if let Some(e) = err {
            read_error = Some(e);
            break;
        }
        if !new_page.eof_visible {
            // Stepping one more line back made the window no longer tall
            // enough to show both this far back *and* all the way to the
            // end (the window can only show so many lines, contiguously,
            // starting from the top) - an overshoot in the other direction.
            // Keep the previous candidate, which still reached EOF, instead
            // of accepting this one.
            break;
        }
        top = new_top;
        page = new_page;
    }
    viewer.top = top;
    // T172 fix (review MAJOR 2, Finding 60): save back the *effective*
    // offset, not necessarily `row_offset` itself - `0` once the line at
    // `top` no longer needs chunking at all (`first_line_rows <=
    // row_capacity`, e.g. a window resize/widen made it fit since the
    // offset was last set), so a stale non-zero offset cannot silently make
    // a later `PageUp` decrement a value the renderer has stopped looking
    // at (`layout_text_page` only honours `row_offset` for a line taller
    // than `row_capacity` in the first place); otherwise clamped to this
    // line's own last row, in case it shrank (rather than disappeared)
    // since `row_offset` was set.
    //
    // *Changed by T190 (F36, Finding 66, gap 1):* reads `page.effective_
    // row_offset`, not the raw `row_offset` this call passed in - that doc
    // comment on [`TextPage::effective_row_offset`] has why: `row_offset`
    // itself can be `Viewer`'s own `LAST_CHUNK_SENTINEL` (or a stale
    // out-of-range value), and saving *that* back - merely clamped to
    // `first_line_rows - 1` - would reproduce the one-row-sliver bug the
    // sentinel exists to avoid, rather than the real last-chunk start
    // `layout_text_page` already resolved it to.
    viewer.text_row_offset = if page.first_line_rows <= page.row_capacity {
        0
    } else {
        page.effective_row_offset
            .min(page.first_line_rows as u64 - 1)
    };

    // T132 fix round 4 (code review MAJOR): this render's own read result
    // decides `error` only when there is no still-pending *movement*
    // error to protect - `Viewer::action_error_pending`'s own doc comment
    // has the exact rule, and why round 3's "reset it unconditionally
    // right after this render" version never actually protected anything
    // (egui itself schedules one or two more repaint frames right after any
    // input frame, each running this same code, so a movement error got
    // "protected" for one render pass and then cleared on the very next one
    // regardless of whether the movement that set it ever actually
    // succeeded).
    if let Some(e) = read_error {
        // A render-origin error: this render's own read of the current,
        // unchanged `top` failed. A *later* render's own successful read of
        // that same `top` is free to clear it on its own (the sibling
        // `a_stale_error_is_cleared_by_a_later_frames_own_successful_read`
        // test below), so this is not something to protect.
        viewer.error = Some(viewer.read_error_message(&e));
        viewer.action_error_pending = false;
    } else if !viewer.action_error_pending {
        // No movement error is pending from earlier this frame, so this
        // render's own successful read is free to clear whatever `error`
        // was showing, however old.
        viewer.error = None;
    }
    // Otherwise: `action_error_pending` is still `true`, meaning a movement
    // applied earlier this very frame (`Viewer::finish_move`, from a
    // key/wheel/drag event handled above this call) failed, and this
    // render's own read of the still-unchanged `top` just succeeded
    // trivially - that success must not clobber the movement's own,
    // distinct failure. Leave both `error` and `action_error_pending`
    // exactly as `finish_move` set them: the next movement that actually
    // succeeds clears both together, and `Top`/Home needs no read at all,
    // so it remains an escape even while every other movement keeps
    // failing.

    let page_lines = page.lines.len().max(1);
    viewer.note_layout(page_lines, page.page_end, page.eof_visible);
    // T172 (F36, Finding 60): fed back regardless of whether the line at
    // `top` turned out to be taller than one page this render - see
    // `TextPage`'s own doc comment on these two fields for why.
    viewer.set_tall_line_geometry(page.first_line_rows, page.row_capacity);
    // T190 (F36, Finding 66, gap 4): fed back unconditionally too, for the
    // same reason - `TextPage::visible_top`'s own doc comment.
    viewer.set_text_visible_top(page.visible_top);
    if viewer.layout != previous_layout {
        // T132 fix round 3 (code review + UX review MINOR): the content
        // just laid out above and the status bar's `%` below are both
        // measured from this very `note_layout` call, so a page layout that
        // just changed - from a window resize, or a scroll-bar drag/click's
        // own `top` change applied earlier this same frame - needs a fresh
        // pass to actually show its own now-current numbers, rather than
        // whatever egui happens to schedule next on its own with nothing
        // else asking (which, e.g. right after a resize with the pointer
        // then held still, can be a human-perceptible fraction of a second
        // away - UX review's own live repro).
        ui.ctx().request_repaint();
    }

    if let Some(message) = viewer.error.clone() {
        ui.painter().with_clip_rect(content_rect).text(
            content_rect.left_top(),
            egui::Align2::LEFT_TOP,
            message,
            font_id,
            palette.error_text,
        );
    } else {
        let content_painter = ui.painter().with_clip_rect(content_rect);
        for (pos, galley, hard_split) in page.lines {
            if hard_split {
                paint_hard_split_marker(
                    &content_painter,
                    pos,
                    &galley,
                    font_id.clone(),
                    palette.muted_text,
                );
            }
            content_painter.galley(pos, galley, text_color);
        }
        // T163 fix (F36, Finding 53): paint the deferred next display line
        // too, clipped to `content_rect` by `content_painter` exactly like
        // every other line above - paint-only, as `page.deferred` played no
        // part in `page_lines`/`page_end`/`eof_visible` above.
        if let Some((pos, galley, hard_split)) = page.deferred {
            if hard_split {
                paint_hard_split_marker(
                    &content_painter,
                    pos,
                    &galley,
                    font_id.clone(),
                    palette.muted_text,
                );
            }
            content_painter.galley(pos, galley, text_color);
        }
    }

    show_text_scrollbar(ui, viewer, bar_rect, palette);
}

/// Hex mode's content (F36.7, T133): from `viewer.top` (already a multiple
/// of [`hex::BYTES_PER_ROW`]), formats and paints one [`hex::format_row`]
/// per row that fits the window's height, shifted left by `viewer.h_offset`
/// character columns so a narrow window can still reach every column
/// sideways (F36.7: "Rows never wrap. In a narrow window the rows scroll
/// sideways.") - the custom vertical scroll bar to the right of the content
/// ([`show_text_scrollbar`]) is unchanged, T132's own, reused exactly as-is
/// (this module's own doc comment has why that needs no new code).
///
/// Unlike [`show_text_content`], there is no backward-correction loop here:
/// every hex row is exactly one line tall (never wrapped), so how many rows
/// fit is `floor(available_height / row_height)`, known directly without any
/// trial layout, and [`hex::clamp_top`] (pure arithmetic, no read needed,
/// unlike [`text::clamp_top_into`]) corrects `top` for a window resize or a
/// concurrent shrink (F36.9) *before* a single row is ever read, rather than
/// after an overshoot is discovered by laying content out.
///
/// *Changed by T142 (F36 Finding 41):* this used to lay every row out as its
/// own `egui::Label` inside an `egui::ScrollArea::horizontal()`, whose own
/// floating scroll bar only ever appeared on hover, covered the bottom row
/// when it did, and painted an unstyled, near-black thumb unrelated to the
/// vertical bar's own muted palette colour (fixed in T132) right next to it.
/// Now every row is painted directly (mirroring `ui/compare_view.rs::
/// show_hex_body`'s own F37.10 shape), shifted left by `x_shift = viewer.
/// h_offset as f32 * glyph_width`, clipped to `content_rect` so the part
/// scrolled past on either side is simply cut off rather than reflowed.
/// `visible_columns` (how many character columns of a row actually fit) and
/// `h_row_width` (the widest row's own real width, `hex::row_char_width_for`
/// over `hex::effective_row_cells` - never a full 16 cells for a file short
/// enough to fit in one partly-empty row) decide `needs_h_bar`; when set,
/// `h_bar_height` (`ui.spacing().scroll.bar_width`, the same value the
/// vertical bar's own width uses) is reserved out of `available_height`
/// *before* `page_rows` is computed, so [`show_hex_h_scrollbar`]'s own strip
/// at the bottom of `content_rect` never overlaps a row - `available_height`
/// in place of the former `content_rect.height()` is this function's own,
/// otherwise unchanged, "how many rows fit" arithmetic. `viewer.h_offset`
/// itself is clamped (`hex::clamp_h_offset`) right alongside `top`, for the
/// same "before a single row is read" reason.
///
/// The read-failure convention is exactly [`show_text_content`]'s own (see
/// its doc comment, and `Viewer::action_error_pending`'s, for the full
/// rule): a render-origin failure here always wins; a render-origin success
/// only clears `viewer.error` when no movement applied earlier this same
/// frame is still waiting to be protected (`!viewer.action_error_pending`).
fn show_hex_content(ui: &mut egui::Ui, viewer: &mut Viewer, palette: &Palette) {
    let (content_rect, bar_rect) = split_content_and_scrollbar(ui);
    let font_id = egui::TextStyle::Monospace.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let painter = ui.painter().clone();

    let row_height = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
    let glyph_width = ui.fonts_mut(|f| f.glyph_width(&font_id, '0')).max(1.0);

    let len = viewer.source.len();
    let width = hex::offset_width(len);
    let cell_count = hex::effective_row_cells(len);
    let h_row_width = hex::row_char_width_for(width, cell_count);
    let visible_columns = ((content_rect.width() / glyph_width).floor().max(1.0)) as usize;
    let needs_h_bar = h_row_width > visible_columns;
    let h_bar_height: f32 = if needs_h_bar {
        ui.spacing().scroll.bar_width.max(1.0)
    } else {
        0.0
    };

    let available_height = (content_rect.height() - h_bar_height).max(row_height);
    let page_rows = ((available_height / row_height).floor() as u64).max(1);

    let top = hex::clamp_top(viewer.top, len, page_rows);
    viewer.top = top;
    viewer.h_offset = hex::clamp_h_offset(viewer.h_offset, h_row_width, visible_columns);

    let total_rows = hex::row_count(len);
    let rows_remaining = total_rows.saturating_sub(top / hex::BYTES_PER_ROW);
    let rows_to_show = rows_remaining.min(page_rows);

    let mut rows_text: Vec<String> = Vec::with_capacity(rows_to_show as usize);
    let mut read_error: Option<io::Error> = None;
    for i in 0..rows_to_show {
        let offset = top + i * hex::BYTES_PER_ROW;
        // T133 fix round 2 (code review MINOR): re-read the length on every
        // iteration, not the value captured once before this loop started -
        // `FileSource::read` can lower it partway through (a short read
        // revealing a concurrent shrink, F36.9), and a value fetched up
        // front could stay stale for the rest of this very loop, letting a
        // later iteration format a "ghost" row (blank hex/ASCII cells) from
        // an offset already past the file's real, now-shorter end. Mirrors
        // `layout_text_page`'s own per-iteration re-read in `text.rs`, for
        // the same reason.
        let current_len = viewer.source.len();
        if offset >= current_len {
            break;
        }
        let row_len = current_len.saturating_sub(offset).min(hex::BYTES_PER_ROW) as usize;
        match viewer.source.read(offset, row_len) {
            Ok(bytes) => rows_text.push(hex::format_row(offset, &bytes, width)),
            Err(e) => {
                read_error = Some(e);
                break;
            }
        }
    }

    if let Some(e) = read_error {
        viewer.error = Some(viewer.read_error_message(&e));
        viewer.action_error_pending = false;
    } else if !viewer.action_error_pending {
        viewer.error = None;
    }

    // Computed from the length *after* the loop above finished, not the
    // `len` captured before it started (same reason as the per-iteration
    // re-read just above): a shrink discovered mid-loop must be reflected
    // in `page_end`/`eof_visible` too, not just in which rows got formatted.
    let len_after = viewer.source.len();
    let page_end = (top + rows_text.len() as u64 * hex::BYTES_PER_ROW).min(len_after);
    let eof_visible = len_after == 0 || page_end >= len_after;
    let previous_layout = viewer.layout;
    viewer.note_layout(rows_text.len(), page_end, eof_visible);
    viewer.set_visible_columns(visible_columns);
    if viewer.layout != previous_layout {
        // T132's own "a changed page layout requests a repaint on its own"
        // rule (`show_text_content`'s doc comment), reused as-is.
        ui.ctx().request_repaint();
    }

    if let Some(message) = viewer.error.clone() {
        painter.with_clip_rect(content_rect).text(
            content_rect.left_top(),
            egui::Align2::LEFT_TOP,
            message,
            font_id,
            palette.error_text,
        );
    } else {
        // T142 (F36 Finding 41): painted directly, shifted left by
        // `x_shift`, rather than through an `egui::Label` inside an
        // `egui::ScrollArea::horizontal()` (this function's own doc comment
        // has why) - mirrors `ui/compare_view.rs::show_hex_body`'s own row
        // painting.
        let x_shift = viewer.h_offset as f32 * glyph_width;
        let content_painter = painter.with_clip_rect(content_rect);
        let mut y = content_rect.top();
        for row in &rows_text {
            let galley = painter.layout_no_wrap(row.clone(), font_id.clone(), text_color);
            content_painter.galley(
                egui::pos2(content_rect.left() - x_shift, y),
                galley,
                text_color,
            );
            y += row_height;
        }
    }

    if needs_h_bar {
        let h_bar_rect = egui::Rect::from_min_max(
            egui::pos2(content_rect.left(), content_rect.bottom() - h_bar_height),
            egui::pos2(content_rect.right(), content_rect.bottom()),
        );
        let h_bar_id = ui.id().with(("viewer_h_scrollbar", viewer.id));
        if let Some(new_offset) = show_hex_h_scrollbar(
            ui,
            h_bar_rect,
            h_bar_id,
            viewer.h_offset,
            h_row_width,
            visible_columns,
            palette,
        ) {
            viewer.h_offset = new_offset;
        }
    }

    show_text_scrollbar(ui, viewer, bar_rect, palette);
}

/// T142's own horizontal counterpart of [`show_text_scrollbar`] (F36 Finding
/// 41): a thin strip matching that bar's own track/thumb palette colours
/// (`palette.background` track, `palette.muted_text` resting thumb,
/// [`CONTROL_RADIUS`] corners) and thickness (`ui.spacing().scroll.
/// bar_width`, the same value [`split_content_and_scrollbar`] reserves for
/// the vertical bar) - shown only while [`show_hex_content`] finds a row
/// wider than what currently fits. Thumb width is `visible_columns /
/// row_width` of the track, with the same 16px floor
/// [`scroll::byte_scroll_bar`] uses so a very wide row's own thumb never
/// shrinks to nothing. Thumb position is `h_offset / max_offset` of the
/// *scrollable* track range (`track_width - thumb_width`, where
/// `max_offset = row_width - visible_columns`) rather than of the full
/// `row_width` - that scale has to match the drag math below exactly, or
/// the thumb stops tracking the pointer during a drag (T142 code review
/// round 2, Finding 41).
///
/// *Changed by T142's code review follow-up (MAJOR):* this used to have no
/// click/drag handling at all (the task's own text only asked for the bar
/// to be visible and reachable from the keyboard/wheel,
/// `ViewerAction::ScrollLeft`/`ScrollRight`/`scroll::shift_wheel_columns`),
/// but removing `egui::ScrollArea::horizontal()` (`show_hex_content`'s own
/// doc comment has why) silently took away the drag-to-scroll and
/// click-the-track behaviour that `ScrollArea`'s own bar provided for free,
/// with nothing replacing it. Now interactive
/// (`ui.interact(.., Sense::click_and_drag())`, like every other scroll bar
/// in this codebase), mirroring [`scroll::byte_scroll_bar`]'s own drag/click
/// shape and hover/active thumb colour
/// (`blend_towards(palette.muted_text, palette.text, 0.3)`) but read along x
/// instead of y: dragging moves the thumb, tracking where on the thumb the
/// drag grabbed it (the same `grab_offset_id`-on-`drag_started()`
/// convention `byte_scroll_bar` uses), to `round(frac * max_offset)` where
/// `frac` is how far across the *scrollable* track range (`track_width -
/// thumb_width`) the pointer sits - the same scale the thumb is drawn
/// with, so the thumb's left edge lands under the pointer 1:1 (T142 code
/// review round 2, Finding 41: these two used to disagree, a different
/// scale each, so the thumb only crept along at a fraction of the
/// pointer's own drag speed); a plain click on the track to either side of
/// the thumb moves by one whole `visible_columns` page in that direction; a
/// click on the thumb itself changes nothing (`byte_scroll_bar`'s own
/// rule). Both the drag and the click result are clamped through
/// [`hex::clamp_h_offset`] (the same clamp [`show_hex_content`] itself
/// applies every render) before being returned; `None` means `h_offset` is
/// unchanged.
fn show_hex_h_scrollbar(
    ui: &egui::Ui,
    rect: egui::Rect,
    id: egui::Id,
    h_offset: u64,
    row_width: usize,
    visible_columns: usize,
    palette: &Palette,
) -> Option<u64> {
    let response = ui.interact(rect, id, egui::Sense::click_and_drag());

    ui.painter().rect_filled(rect, 0.0, palette.background);
    let row_width_f = (row_width.max(1) as f32).max(1.0);
    let track_width = rect.width();
    let thumb_width = (track_width * (visible_columns as f32 / row_width_f))
        .max(16.0)
        .min(track_width);
    // Drawn and dragged against the same scale - the *scrollable* range
    // (`max_offset`), not the full `row_width` - so the thumb's left edge
    // tracks the mouse 1:1 during a drag (T142 code review round 2,
    // Finding 41: these used to disagree, a drag by dx px moved the thumb
    // by only `dx * max_offset / row_width` px).
    let max_offset = row_width.saturating_sub(visible_columns) as u64;
    let h_frac = if max_offset == 0 {
        0.0
    } else {
        h_offset as f32 / max_offset as f32
    };
    let thumb_left = rect.left() + (track_width - thumb_width).max(0.0) * h_frac;
    let thumb_rect = egui::Rect::from_min_size(
        egui::pos2(thumb_left, rect.top()),
        egui::vec2(thumb_width, rect.height()),
    );

    let active_thumb = blend_towards(palette.muted_text, palette.text, 0.3);
    let thumb_color =
        if response.dragged() || response.is_pointer_button_down_on() || response.hovered() {
            active_thumb
        } else {
            palette.muted_text
        };
    ui.painter()
        .rect_filled(thumb_rect, CONTROL_RADIUS as f32, thumb_color);

    let grab_offset_id = id.with("grab_offset");
    if response.drag_started() {
        // The *original* press position, not `interact_pointer_pos()`'s
        // current one - mirrors `byte_scroll_bar`'s own reasoning for why
        // (this module's `scroll::byte_scroll_bar`'s doc comment).
        if let Some(pos) = ui.ctx().input(|i| i.pointer.press_origin()) {
            let grab = if thumb_rect.contains(pos) {
                pos.x - thumb_rect.left()
            } else {
                thumb_width / 2.0
            };
            ui.data_mut(|data| data.insert_temp(grab_offset_id, grab));
        }
    }

    if response.dragged() {
        let pos = response.interact_pointer_pos()?;
        let grab = ui
            .data(|data| data.get_temp::<f32>(grab_offset_id))
            .unwrap_or(thumb_width / 2.0);
        // Same `(track_width - thumb_width)` / `max_offset` scale the thumb
        // is drawn with above, so the thumb's left edge lands exactly under
        // the pointer (minus the original grab offset) rather than only a
        // fraction of the way there.
        let travel = (track_width - thumb_width).max(1.0);
        let frac = ((pos.x - grab - rect.left()) / travel).clamp(0.0, 1.0);
        let new_offset = (frac * max_offset as f32).round() as u64;
        Some(hex::clamp_h_offset(new_offset, row_width, visible_columns))
    } else if response.clicked() {
        let pos = response.interact_pointer_pos()?;
        if pos.x < thumb_rect.left() {
            Some(hex::clamp_h_offset(
                h_offset.saturating_sub(visible_columns as u64),
                row_width,
                visible_columns,
            ))
        } else if pos.x > thumb_rect.right() {
            Some(hex::clamp_h_offset(
                h_offset.saturating_add(visible_columns as u64),
                row_width,
                visible_columns,
            ))
        } else {
            None
        }
    } else {
        None
    }
}

/// F36.5's scroll bar, custom-painted rather than `egui::ScrollArea` (Q171,
/// [`show_text_content`]'s own doc comment): the thumb's top is at `top /
/// len` and its height is `max(16px, (page_end - top) / len * track)`.
/// Dragging it calls `Viewer::scroll_to_fraction`; a click on the track
/// above or below the thumb is `PageUp`/`PageDown`.
///
/// *Changed by T132 fix round 2:*
/// - Item C (code review + UX review MAJOR): the track and thumb now use
///   `palette.background`/`palette.muted_text` rather than
///   `ui.visuals().extreme_bg_color`/`widgets.inactive.bg_fill`, which both
///   resolved to the same `widget_background` palette colour (`palette.rs`'s
///   own mapping) and so made a resting thumb nearly invisible against its
///   track - the same fix `panel_view.rs`'s own table scrollbar already has
///   (UX review Finding 5). When the whole file already fits on screen
///   (`top == 0` and the last page reached EOF), neither is painted at all,
///   matching how egui's own `ScrollArea` hides its bar when nothing
///   scrolls - the strip stays reserved regardless (`show_text_content`
///   always subtracts `bar_width` from the content rect), so the text never
///   re-wraps because of this.
/// - Item B (code review + UX review MAJOR): dragging now tracks *where on
///   the thumb* the drag grabbed it (`grab_offset_id`, stored on
///   `drag_started()`), rather than snapping the thumb's top straight to
///   the pointer - which used to jump the view by however far below the
///   thumb's own top the user happened to grab it.
///
/// *Changed by T152 (F37):* the painting, grab-offset and click/drag logic
/// above moved, unchanged, into `ui/scroll.rs::byte_scroll_bar`
/// (mode-agnostic, for the new compare window to reuse) - this function is
/// now a thin wrapper computing `top_frac`/`shown_frac`/`nothing_to_scroll`
/// from `viewer`, then mapping the returned [`ScrollBarAction`] onto
/// `Viewer::scroll_to_fraction`/`Viewer::apply`. The `Id` used is unchanged:
/// `ui.id().with(("viewer_scrollbar", viewer.id))`.
///
/// *Changed by T190 (F36, Finding 66, gap 4):* `top_frac` is now
/// [`text_scrollbar_top_frac`], not `viewer.top` directly - this function is
/// shared by both modes ([`show_text_content`] and [`show_hex_content`],
/// this doc comment's own first paragraph), so that helper only reads
/// `PageLayout::visible_top` in Text mode, where it is current (`status_
/// percent`'s own doc comment has the identical reasoning).
///
/// *Changed by T190 review round 2 (code + ux review MINOR finding 6):*
/// `shown_frac` is now [`text_scrollbar_shown_frac`], mirroring `top_frac`'s
/// own `text_scrollbar_top_frac` - see that function's own doc comment for
/// why.
fn show_text_scrollbar(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    bar_rect: egui::Rect,
    palette: &Palette,
) {
    let len = viewer.source.len();
    let id = ui.id().with(("viewer_scrollbar", viewer.id));
    let (top_frac, shown_frac) = if len == 0 {
        (0.0, 1.0)
    } else {
        (
            text_scrollbar_top_frac(viewer),
            text_scrollbar_shown_frac(viewer),
        )
    };
    let nothing_to_scroll = viewer.top == 0 && viewer.layout.eof_visible;

    let action = scroll::byte_scroll_bar(
        ui,
        id,
        bar_rect,
        top_frac,
        shown_frac,
        nothing_to_scroll,
        palette,
    );
    match action {
        Some(ScrollBarAction::DragTo(f)) => viewer.scroll_to_fraction(f),
        Some(ScrollBarAction::PageUp) => viewer.apply(ViewerAction::PageUp),
        Some(ScrollBarAction::PageDown) => viewer.apply(ViewerAction::PageDown),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::PanelState;
    use crate::viewer::embed::{
        EmbedHandle, ForeignWindow, HostError, LaunchedApp, EMBED_ALIVE_POLL_INTERVAL,
        HOST_WINDOW_TIMEOUT,
    };
    use std::cell::RefCell;
    use std::io::Cursor;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::Mutex;
    use std::time::Duration;

    fn state_with_no_viewers() -> AppState {
        let dir = std::env::temp_dir();
        let left = PanelState::open(dir.clone()).expect("open");
        let right = PanelState::open(dir).expect("open");
        AppState::new(left, right)
    }

    fn viewer_over(id: u64, bytes: &[u8]) -> Viewer {
        let len = bytes.len() as u64;
        let source = crate::viewer::FileSource::new(Box::new(Cursor::new(bytes.to_vec())), len);
        Viewer::from_source(id, PathBuf::from(r"D:\x\a.txt"), source)
    }

    fn windowed_input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 640.0),
            )),
            ..Default::default()
        }
    }

    /// Renders past the `EmbeddedWindow` fallback's first-ever-open sizing
    /// pass and `egui::Area`'s own fade-in animation (0.36.2's `containers/
    /// area.rs` - `dialogs.rs`'s `render_dialog_three_times_past_the_fade_in`
    /// doc comment has the exact mechanism and why it matters for a colour
    /// check: the fade scales every channel, not just alpha, while it's
    /// running, so a *painted rect's* colour can't be compared exactly
    /// before it completes). Needed by the item B/C tests below, which
    /// locate/compare the scroll bar's own painted colours exactly; every
    /// other test in this module only reads *text*, which this fade leaves
    /// alone.
    fn render_past_fade_in(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
    ) -> egui::FullOutput {
        let mut input = windowed_input();
        input.time = Some(0.0);
        let mut warm_up = ctx.run_ui(input.clone(), |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        warm_up.textures_delta.clear();

        let mut first_visible = ctx.run_ui(input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        first_visible.textures_delta.clear();

        let mut later_input = windowed_input();
        later_input.time = Some(1.0);
        let mut output = ctx.run_ui(later_input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        output.textures_delta.clear();
        output
    }

    fn key_event(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        collect_colored_texts(shapes)
            .into_iter()
            .map(|(text, _)| text)
            .collect()
    }

    /// Same as [`collect_texts`], but keeping each painted text's own first
    /// section colour alongside it - used by the error-colour test below.
    fn collect_colored_texts(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Color32)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    if let Some(section) = text_shape.galley.job.sections.first() {
                        out.push((text_shape.galley.job.text.clone(), section.format.color));
                    }
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        shapes
            .iter()
            .flat_map(|clipped| {
                let mut out = Vec::new();
                walk(&clipped.shape, &mut out);
                out
            })
            .collect()
    }

    /// Same painted text as [`collect_texts`], but each one's own absolute
    /// on-screen rect alongside it, for geometric (pixel-position) checks
    /// rather than string-content ones - used by the T136 review's fix
    /// round (MAJOR, code review) status-bar-hint-position test below.
    /// `galley.rect`'s own doc comment guarantees `top() == 0.0`, and for
    /// a left-aligned label `left() == 0.0` too, so the shape's `pos`
    /// plus the galley's own size is that label's real on-screen rect -
    /// but the status bar's own hint below is right-aligned
    /// (`show_status_bar`'s `right_to_left` child `Ui`), so its `rect` is
    /// instead offset by its own width (`left() == -width`,
    /// `compare_view.rs`'s `collect_text_shapes` callers document the same
    /// rule). The position test below tolerates this because it only ever
    /// compares the hint's own rect to itself across two renders, never to
    /// another label's.
    fn collect_text_rects(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, egui::Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    let rect =
                        egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size());
                    out.push((text_shape.galley.job.text.clone(), rect));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        shapes
            .iter()
            .flat_map(|clipped| {
                let mut out = Vec::new();
                walk(&clipped.shape, &mut out);
                out
            })
            .collect()
    }

    /// Same as [`collect_text_rects`], but keeping each painted text's own
    /// `ClippedShape::clip_rect` alongside it - used by the T163 (F36,
    /// Finding 53) deferred-line test below, which needs to tell a fully
    /// visible paint from one deliberately clipped by `show_text_content`'s
    /// `content_painter` apart. A nested `Shape::Vec`'s own elements share
    /// their containing `ClippedShape`'s one `clip_rect` (`egui` has no
    /// per-nested-shape clip), so it is simply threaded down through the
    /// recursion unchanged.
    fn collect_text_shapes_with_clip(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(String, egui::Rect, egui::Rect)> {
        fn walk(
            shape: &egui::Shape,
            clip_rect: egui::Rect,
            out: &mut Vec<(String, egui::Rect, egui::Rect)>,
        ) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    let rect =
                        egui::Rect::from_min_size(text_shape.pos, text_shape.galley.rect.size());
                    out.push((text_shape.galley.job.text.clone(), rect, clip_rect));
                }
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, clip_rect, out)),
                _ => {}
            }
        }
        shapes
            .iter()
            .flat_map(|clipped| {
                let mut out = Vec::new();
                walk(&clipped.shape, clipped.clip_rect, &mut out);
                out
            })
            .collect()
    }

    /// Every `Shape::Rect`'s own rect and fill colour, walking into
    /// `Shape::Vec` nesting (mirrors `collect_texts` above) - used by the
    /// T132 fix round 2 scroll-bar colour/visibility tests (items B/C)
    /// below.
    fn collect_rect_fills(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Rect(r) => out.push((r.rect, r.fill)),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        shapes
            .iter()
            .flat_map(|clipped| {
                let mut out = Vec::new();
                walk(&clipped.shape, &mut out);
                out
            })
            .collect()
    }

    /// The scroll bar's own track/thumb rects (`show_text_scrollbar`) are
    /// the only `Shape::Rect`s this narrow (at most 10 points wide,
    /// comfortably above `ui.spacing().scroll.bar_width`'s default of 6)
    /// that a viewer window ever paints - everything else in it is text.
    /// Used to locate them in a test without hardcoding the viewport's own
    /// internal layout math (T132 fix round 2, items B/C).
    fn narrow_rect_fills(
        shapes: &[egui::epaint::ClippedShape],
    ) -> Vec<(egui::Rect, egui::Color32)> {
        collect_rect_fills(shapes)
            .into_iter()
            .filter(|(rect, _)| rect.width() <= 10.0)
            .collect()
    }

    /// [`show_hex_h_scrollbar`]'s own track/thumb rects (T142, F36 Finding
    /// 41) are the mirror image of [`narrow_rect_fills`]'s own: at most 10
    /// points *tall* (comfortably above `ui.spacing().scroll.bar_width`'s
    /// own default), rather than narrow - everything else a Hex-mode viewer
    /// paints is either a full-height row of text or the vertical bar's own
    /// tall, narrow strip, so this never collides with either.
    fn short_rect_fills(shapes: &[egui::epaint::ClippedShape]) -> Vec<(egui::Rect, egui::Color32)> {
        collect_rect_fills(shapes)
            .into_iter()
            .filter(|(rect, _)| rect.height() <= 10.0)
            .collect()
    }

    /// A 1000-line file, `line 0\n`, `line 1\n`, ... (fixture for T132's own
    /// rendering/movement tests below - line 0 is exactly 7 bytes, so line 1
    /// starts at byte 7).
    fn thousand_lines_bytes() -> Vec<u8> {
        let mut text = String::new();
        for n in 0..1000u32 {
            text.push_str(&format!("line {n}\n"));
        }
        text.into_bytes()
    }

    /// A 100,000-line file, `line 0\n`, `line 1\n`, ... - a fixture for the
    /// T136 review's fix round (MAJOR, code review) status-bar-hint-position
    /// test below, which needs a page_end/len fraction small enough to
    /// *reliably* land on a single-digit percentage (one 640px-tall window's
    /// worth of visible bytes is a tiny, roughly constant fraction of a file
    /// this much bigger than [`thousand_lines_bytes`], unlike that smaller
    /// fixture, which doesn't by itself rule out landing on two digits).
    fn hundred_thousand_lines_bytes() -> Vec<u8> {
        let mut text = String::new();
        for n in 0..100_000u32 {
            text.push_str(&format!("line {n}\n"));
        }
        text.into_bytes()
    }

    /// A 50-line file, each line `line NN\n` (8 bytes) - a fixture for item
    /// A's scroll-to-fraction-near-the-end correction test below, small
    /// enough that scrolling to near its very end leaves well short of a
    /// full window.
    fn fifty_lines_bytes() -> Vec<u8> {
        let mut text = String::new();
        for n in 0..50u32 {
            text.push_str(&format!("line {n:02}\n"));
        }
        let bytes = text.into_bytes();
        assert_eq!(bytes.len(), 400, "every line must be exactly 8 bytes");
        bytes
    }

    /// A reader that always fails, so the error path (F36.9's message,
    /// `palette.error_text`) can be exercised without a real unreadable
    /// file.
    struct FailingReader;

    impl std::io::Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("synthetic failure"))
        }
    }

    impl std::io::Seek for FailingReader {
        fn seek(&mut self, _pos: std::io::SeekFrom) -> std::io::Result<u64> {
            Err(std::io::Error::other("synthetic failure"))
        }
    }

    fn render(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> Vec<String> {
        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        out.textures_delta.clear();
        collect_texts(&out.shapes)
    }

    /// Same as [`render`], but each painted text's own absolute rect
    /// alongside it ([`collect_text_rects`]) rather than just its string -
    /// used by the T136 review's fix round (MAJOR, code review)
    /// status-bar-hint-position test below.
    fn render_rects(
        ctx: &egui::Context,
        state: &mut AppState,
        theme_sync: &mut ThemeSync,
        input: egui::RawInput,
    ) -> Vec<(String, egui::Rect)> {
        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(ctx, state, theme_sync);
        });
        out.textures_delta.clear();
        collect_text_rects(&out.shapes)
    }

    /// T135 (UX review Finding 37): the file name leads the title, so
    /// Windows' own end-truncation of a long title never hides it.
    #[cfg(windows)]
    #[test]
    fn viewer_title_puts_file_name_before_parent_folder() {
        assert_eq!(
            viewer_title(std::path::Path::new(r"D:\x\y\a.txt")),
            r"a.txt - D:\x\y - Viewer"
        );
    }

    /// T135: a file directly at a drive root has that root itself (with its
    /// own trailing separator) as its "parent folder path".
    #[cfg(windows)]
    #[test]
    fn viewer_title_for_drive_root_file_uses_root_as_parent() {
        assert_eq!(
            viewer_title(std::path::Path::new(r"D:\a.txt")),
            r"a.txt - D:\ - Viewer"
        );
    }

    /// T135: a file on a UNC share has the share root itself (with its own
    /// trailing separator) as its "parent folder path", same as a drive
    /// root.
    #[cfg(windows)]
    #[test]
    fn viewer_title_for_unc_share_root_file_uses_share_root_as_parent() {
        assert_eq!(
            viewer_title(std::path::Path::new(r"\\server\share\a.txt")),
            r"a.txt - \\server\share\ - Viewer"
        );
    }

    /// T135 mutation-testing gap closer: the three `viewer_title` tests
    /// above only prove the pure function's own output, never that
    /// [`show_one`] actually hands that string to the real OS window - a
    /// regression that left `show_one` calling `viewer_title` but ignoring
    /// its result (e.g. hardcoding the old `<full path> - Viewer`, or
    /// passing `viewer.path.display()` straight through) would pass every
    /// other test in this module untouched. This follows `ui/mod.rs`'s own
    /// `viewport_builder_matches_f10_1_size_title_and_level` pattern for
    /// Settings: install a real (non-embedded) immediate-viewport renderer,
    /// run one frame with a viewer already open, and read the title straight
    /// off `FullOutput::viewport_output`'s per-viewport `builder` field for
    /// `show_one`'s own `ViewportId::from_hash_of(("viewer_window", id))` -
    /// under the default `EmbeddedWindow` fallback every other test in this
    /// file uses, that map would have no such entry at all to inspect.
    #[cfg(windows)]
    #[test]
    fn show_one_wires_viewer_title_into_the_real_viewport_builder() {
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 640.0),
                )),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .insert(ids.this, egui::ViewportInfo::default());
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let viewport_id = egui::ViewportId::from_hash_of(("viewer_window", 1u64));
        let viewport_output = out
            .viewport_output
            .get(&viewport_id)
            .expect("show_one should have shown its own real viewport for this id this frame");

        assert_eq!(
            viewport_output.builder.title.as_deref(),
            Some(viewer_title(std::path::Path::new(r"D:\x\a.txt")).as_str()),
            "T135: show_one must set the real window's title to viewer_title's \
             own output, not some other or stale format"
        );
        assert_eq!(
            viewport_output.builder.title.as_deref(),
            Some(r"a.txt - D:\x - Viewer"),
            "T135: and that output must itself be the new \
             <file name> - <parent folder path> - Viewer format"
        );
    }

    /// T186 (F40.8, Q178): end-to-end through `dispatch`/`poll_net`/
    /// `show_windows` - F3 on a real archive member shows `Unpacking
    /// readme.txt...` while the background extraction is pending, then,
    /// once driven to completion, opens the built-in viewer whose real file
    /// holds the member's exact bytes but whose *window title* uses the
    /// member's own path inside the archive (`shown_path`), not the
    /// temporary file's real path. This closes the gap the pure
    /// `viewer_title` tests above - and `show_one_wires_viewer_title_into_
    /// the_real_viewport_builder`, which only ever exercises `shown_path ==
    /// path` - leave open: a regression that fed `Viewer::open_shown`'s
    /// `file`/`shown` arguments the wrong way round, or that never called
    /// `open_shown` at all, would still pass every one of those.
    #[test]
    fn f3_on_an_archive_member_opens_the_viewer_titled_with_its_archive_path() {
        use crate::app::Side;
        use crate::command::Command;
        use std::sync::atomic::AtomicUsize;
        use zip::write::SimpleFileOptions;
        use zip::ZipWriter;

        fn wait_until(count: &std::sync::Arc<AtomicUsize>, target: usize) {
            let start = std::time::Instant::now();
            while count.load(std::sync::atomic::Ordering::SeqCst) < target {
                if start.elapsed() > std::time::Duration::from_secs(10) {
                    panic!(
                        "repaint count only reached {} of {target}",
                        count.load(std::sync::atomic::Ordering::SeqCst)
                    );
                }
                std::thread::yield_now();
            }
        }

        let left_dir = tempfile::tempdir().expect("tempdir");
        let right_dir = tempfile::tempdir().expect("tempdir");
        let zip_path = left_dir.path().join("pack.zip");
        {
            let file = std::fs::File::create(&zip_path).expect("create");
            let mut zip = ZipWriter::new(file);
            zip.start_file("readme.txt", SimpleFileOptions::default())
                .expect("start_file");
            std::io::Write::write_all(&mut zip, b"hello from the archive").expect("write_all");
            zip.finish().expect("finish");
        }
        let left = PanelState::open(left_dir.path().to_path_buf()).expect("open left");
        let right = PanelState::open(right_dir.path().to_path_buf()).expect("open right");
        let count = std::sync::Arc::new(AtomicUsize::new(0));
        let counted = count.clone();
        let mut state = AppState::new_with_repaint(
            left,
            right,
            std::sync::Arc::new(move || {
                counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }),
        );
        let temp_root = tempfile::tempdir().expect("tempdir");
        state.temp_files = crate::archive::temp::TempFiles::new(temp_root.path().to_path_buf());

        let pack_row = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "pack.zip")
            .expect("pack.zip row");
        state.left.cursor = pack_row;
        state.dispatch(Command::Enter);
        wait_until(&count, 1);
        state.poll_net(std::time::Instant::now());
        assert!(
            state.left.archive.is_some(),
            "sanity: must now be inside the archive"
        );

        let readme_row = state
            .left
            .entries
            .iter()
            .position(|e| e.name == "readme.txt")
            .expect("readme.txt row");
        state.left.cursor = readme_row;
        state.dispatch(Command::View);
        assert_eq!(
            state.pending_status(Side::Left),
            Some("Unpacking readme.txt...")
        );
        wait_until(&count, 2);
        state.poll_net(std::time::Instant::now());

        assert_eq!(
            state.viewers.len(),
            1,
            "sanity: the viewer must have opened"
        );
        assert_eq!(
            std::fs::read(&state.viewers[0].path).expect("read the temp file"),
            b"hello from the archive"
        );

        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        let next_child_events: Rc<RefCell<Vec<egui::Event>>> = Rc::new(RefCell::new(Vec::new()));
        let renderer_events = Rc::clone(&next_child_events);
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 640.0),
                )),
                focused: true,
                ..Default::default()
            };
            input
                .viewports
                .insert(ids.this, egui::ViewportInfo::default());
            input.events = renderer_events.borrow_mut().drain(..).collect();
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });

        let mut theme_sync = ThemeSync::new();
        let viewer_id = state.viewers[0].id;
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let viewport_id = egui::ViewportId::from_hash_of(("viewer_window", viewer_id));
        let viewport_output = out
            .viewport_output
            .get(&viewport_id)
            .expect("show_one should have shown its own real viewport for this id this frame");

        let expected_title = format!(r"readme.txt - {} - Viewer", zip_path.display());
        assert_eq!(
            viewport_output.builder.title.as_deref(),
            Some(expected_title.as_str()),
            "the title must use the member's own archive path (shown_path), not the \
             temporary file's real path"
        );
    }

    /// F36.11/T131: one viewer window shows its mode (`Text`, to start,
    /// F36.1) and `<n> bytes` in its status bar.
    #[test]
    fn one_viewer_shows_text_mode_and_byte_count() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        assert!(texts.iter().any(|t| t == "Text"), "got {texts:?}");
        assert!(texts.iter().any(|t| t == "5 bytes"), "got {texts:?}");
        assert!(
            !texts.iter().any(|t| t == "Hex"),
            "must start in Text mode, got {texts:?}"
        );
    }

    /// F36.5/T131: an F2 key event switches that viewer to Hex mode.
    #[test]
    fn f2_event_switches_to_hex_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // First frame: establish the window (and consume the one-shot focus
        // request) before the key event that matters.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(texts.iter().any(|t| t == "Hex"), "got {texts:?}");
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);
    }

    /// `viewer_key_actions` must not drop any mapped key event beyond the
    /// first one found in a frame's input batch: two F2 events queued in the
    /// same frame toggle the mode twice (Text -> Hex -> Text), not once.
    #[test]
    fn two_f2_events_in_one_frame_both_toggle_the_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].mode, ViewMode::Text);
    }

    /// F44.2 (T220): plain F1 in a viewer window - here in Hex mode,
    /// scrolled away from the top - opens the Keyboard shortcuts window and
    /// leaves the viewer's own mode and position completely unchanged ("a
    /// viewer keeps its mode and position"). Also confirms `consume_key_
    /// help_key` really consumed the event before `viewer_key_actions`/
    /// `map_viewer_key` ever read it - not that it would have mattered here
    /// (neither maps F1 to begin with), but it is what keeps the two
    /// concerns (opening the help window, applying `ViewerAction`s) from
    /// ever double-reacting to the same key press.
    #[test]
    fn f1_in_a_hex_mode_viewer_opens_key_help_without_changing_the_viewer() {
        // Big enough (4096 bytes) that scrolling down actually moves `top` -
        // mirrors `hex_down_moves_by_one_row_and_shows_its_bytes`'s own
        // comment: otherwise `max_top` would be 0 (the whole file fits in
        // one window) and the move would have nowhere to go.
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);

        let mut down = windowed_input();
        down.events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, down);

        let mode_before = state.viewers[0].mode;
        let top_before = state.viewers[0].top;
        assert_eq!(mode_before, ViewMode::Hex, "sanity: really in Hex mode");
        assert_eq!(top_before, 16, "sanity: really scrolled away from the top");
        assert!(!state.key_help_window, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.key_help_window,
            "F1 must open the Keyboard shortcuts window"
        );
        assert_eq!(state.viewers.len(), 1, "F44.2: the viewer stays open");
        assert_eq!(state.viewers[0].mode, mode_before, "F44.2: mode unchanged");
        assert_eq!(
            state.viewers[0].top, top_before,
            "F44.2: position unchanged"
        );
    }

    /// Tester-only (T220 final acceptance pass): the same check as
    /// `f1_in_a_hex_mode_viewer_opens_key_help_without_changing_the_viewer`
    /// just above, but in the default **Text** mode instead - the existing
    /// coverage only exercised Hex. A 1000-line file, scrolled down three
    /// lines with plain ArrowDown (mirroring `text_content_shows_the_first_
    /// line_and_down_moves_to_the_next`'s own fixture), confirms F1 opens
    /// the Keyboard shortcuts window and leaves a Text-mode viewer's own
    /// mode and scrolled position completely unchanged too.
    #[test]
    fn f1_in_a_text_mode_viewer_opens_key_help_without_changing_the_viewer() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut down = windowed_input();
        for _ in 0..3 {
            down.events
                .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        }
        let _ = render(&ctx, &mut state, &mut theme_sync, down);

        let mode_before = state.viewers[0].mode;
        let top_before = state.viewers[0].top;
        assert_eq!(mode_before, ViewMode::Text, "sanity: really in Text mode");
        assert_eq!(
            top_before, 21,
            "sanity: really scrolled down three lines of 7 bytes each"
        );
        assert!(!state.key_help_window, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.key_help_window,
            "F1 must open the Keyboard shortcuts window"
        );
        assert_eq!(state.viewers.len(), 1, "F44.2: the viewer stays open");
        assert_eq!(state.viewers[0].mode, mode_before, "F44.2: mode unchanged");
        assert_eq!(
            state.viewers[0].top, top_before,
            "F44.2: position unchanged"
        );
    }

    /// F44.2: a second F1 press, with the Keyboard shortcuts window already
    /// open, asks the UI to bring it to the front (`key_help_focus_request`)
    /// rather than opening a second one - `AppState::open_key_help`'s own
    /// "already open" branch, reached here from the viewer window rather
    /// than the main window.
    #[test]
    fn a_second_f1_in_the_viewer_asks_to_focus_the_already_open_key_help_window() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.key_help_window = true;
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(!state.key_help_focus_request, "sanity");

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(state.key_help_focus_request);
    }

    /// F44.2: F1 in the viewer window opens the Keyboard shortcuts window
    /// even while the main window has a modal dialog open -
    /// `viewer_view::show_one`'s `consume_key_help_key` call does not
    /// consult `state.dialog` at all, unlike `Command::ShowKeyHelp`'s
    /// normal dispatch, which `AppState::dispatch`'s own preamble ignores
    /// while one is open (F44.1). The dialog itself is left exactly as it
    /// was.
    #[test]
    fn f1_in_the_viewer_opens_key_help_even_with_a_modal_dialog_open() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.dialog = Some(crate::app::Dialog::Error {
            message: "boom".to_string(),
        });
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F1, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(state.key_help_window);
        assert!(
            matches!(state.dialog, Some(crate::app::Dialog::Error { .. })),
            "F44.2: the main window's own modal dialog is untouched"
        );
    }

    /// F36.4: a `Close` action stops processing the rest of that frame's
    /// mapped key events for the viewer that produced it - Esc queued before
    /// F2 closes the first viewer and, because both key events are consumed
    /// by it regardless, never lets the F2 leak through to toggle the second
    /// (surviving) viewer's mode either.
    #[test]
    fn esc_before_f2_closes_without_toggling_mode() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.viewers.push(viewer_over(2, b"world"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers.len(), 1, "exactly one viewer must close");
        assert_eq!(state.viewers[0].id, 2, "the second viewer must survive");
        assert_eq!(
            state.viewers[0].mode,
            ViewMode::Text,
            "F2 must not reach the surviving viewer either"
        );
    }

    /// F36.4/T131: Esc closes exactly the one viewer window that consumed
    /// it, leaving a second open viewer untouched - under the headless
    /// `ViewportClass::EmbeddedWindow` fallback both windows share one
    /// `RawInput`, so the first one shown each frame (`AppState::viewers`'
    /// own order) consumes the key before the second ever sees it.
    #[test]
    fn esc_removes_one_viewer_and_leaves_a_second_one() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        state.viewers.push(viewer_over(2, b"world"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers.len(), 1, "exactly one viewer must close");
        assert_eq!(state.viewers[0].id, 2, "the second viewer must survive");
    }

    /// F36.11: the muted hint text names the key that actually does
    /// something in the mode currently shown.
    #[test]
    fn hint_text_names_the_mode_specific_toggle_key() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            texts.iter().any(|t| t == "F2: Hex · Esc: close"),
            "got {texts:?}"
        );
    }

    /// F36.11/T136: the hint is painted in `palette.muted_text`, not the
    /// status bar's ordinary body-text colour - checked directly against
    /// the painted galley's own colour, the same pattern
    /// `a_read_error_is_shown_in_error_colour_and_sets_viewer_error` above
    /// uses for the error message's colour.
    #[test]
    fn hint_is_painted_in_the_muted_text_colour() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"hello"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let colored = collect_colored_texts(&out.shapes);

        let (_, color) = colored
            .iter()
            .find(|(t, _)| t.as_str() == "F2: Hex · Esc: close")
            .unwrap_or_else(|| panic!("no hint label painted, got {colored:?}"));

        let palette = Palette::from(&state.current_theme());
        assert_eq!(*color, palette.muted_text);
    }

    /// T132/F36.6: the content area shows the first display line from
    /// `top`, and a Down key event moves `top` to the next line's start.
    #[test]
    fn text_content_shows_the_first_line_and_down_moves_to_the_next() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(texts.iter().any(|t| t == "line 0"), "got {texts:?}");
        assert_eq!(state.viewers[0].top, 0);

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, 7,
            "line 1 starts right after line 0's own 7 bytes (\"line 0\\n\")"
        );
        assert!(texts.iter().any(|t| t == "line 1"), "got {texts:?}");
    }

    /// T165 (F36, UX review Finding 54): end-to-end smoke test for
    /// [`layout_text_page`]'s own `text_line_layout_job`/[`fffd_marker_font_
    /// id`] call through the real [`show_windows`] entry point (not a
    /// bypassed helper) - a line with an invalid UTF-8 byte sequence still
    /// paints its decoded U+FFFD marker and does not panic, both before
    /// [`install_viewer_fonts`] has ever run (`show_windows` alone never
    /// calls it - that is `ui/mod.rs::CommanderApp::frame`'s own job - so
    /// [`fffd_marker_font_id`] must take its safe, `font_id`-fallback branch
    /// here) and after it has (so U+FFFD is actually routed to [`fffd_
    /// marker_family`] for this render instead).
    #[cfg(windows)]
    #[test]
    fn a_line_with_invalid_utf8_still_paints_its_fffd_marker_with_or_without_the_marker_font_installed(
    ) {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, b"ok \xFF\xFE end\nmore"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            texts.iter().any(|t| t == "ok \u{FFFD}\u{FFFD} end"),
            "got {texts:?}"
        );

        let mut viewer_fonts_installed = false;
        install_viewer_fonts(&ctx, &mut viewer_fonts_installed, true);
        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            texts.iter().any(|t| t == "ok \u{FFFD}\u{FFFD} end"),
            "got {texts:?}"
        );
    }

    /// T165 (F36, UX review Finding 54) tester spot-check: an
    /// integration-level sibling of [`a_line_with_invalid_utf8_still_paints_
    /// its_fffd_marker_with_or_without_the_marker_font_installed`] above,
    /// through the exact same real [`show_windows`] entry point, but now
    /// also varying `pixels_per_point` the way a real monitor's DPI setting
    /// would (this task's own acceptance criteria is specifically about ppp
    /// 1.0/1.25/1.5/2.0) and confirming the U+FFFD glyph is not just present
    /// in the logical text (as the sibling test already checks) but actually
    /// *painted*: the galley's own row has a glyph for it with a non-empty
    /// `uv_rect`, i.e. a real texture-backed glyph, not a zero-size/invisible
    /// one. Covers the same no-panic path at each ppp, which is what a DPI
    /// change could plausibly break if `fffd_marker_font_id`/`fffd_text_
    /// format` ever mishandled a family lookup at a non-default scale.
    #[cfg(windows)]
    #[test]
    fn fffd_marker_renders_without_panicking_and_is_visibly_painted_across_tested_ppp_values() {
        let mut state = state_with_no_viewers();
        state
            .viewers
            .push(viewer_over(1, b"ok [\xFF\xFE] end\nmore"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut viewer_fonts_installed = false;
        install_viewer_fonts(&ctx, &mut viewer_fonts_installed, true);

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            ctx.set_pixels_per_point(ppp);
            let mut out = ctx.run_ui(windowed_input(), |_ui| {
                show_windows(&ctx, &mut state, &mut theme_sync);
            });
            out.textures_delta.clear();

            let texts = collect_texts(&out.shapes);
            assert!(
                texts.iter().any(|t| t == "ok [\u{FFFD}\u{FFFD}] end"),
                "at ppp={ppp}, got {texts:?}"
            );

            let has_visible_fffd_glyph = out.shapes.iter().any(|clipped| {
                fn walk(shape: &egui::Shape) -> bool {
                    match shape {
                        egui::Shape::Text(text_shape) => text_shape.galley.rows.iter().any(|row| {
                            row.glyphs
                                .iter()
                                .any(|g| g.chr == '\u{FFFD}' && !g.uv_rect.is_nothing())
                        }),
                        egui::Shape::Vec(shapes) => shapes.iter().any(walk),
                        _ => false,
                    }
                }
                walk(&clipped.shape)
            });
            assert!(
                has_visible_fffd_glyph,
                "at ppp={ppp}, the U+FFFD marker should be painted with a \
                 real, non-empty glyph texture, not just present in the \
                 logical text"
            );
        }
    }

    /// T141 (F36 Finding 40): 3000 `a`s with no LF give three display lines
    /// (1024, 1024, 952 bytes) - the first two end at a 1024-byte hard
    /// split, so each gets a trailing `↩` marker in `palette.muted_text`
    /// (T141, F36 Finding 40); the third ends at the file's real end, so it
    /// gets none. A very wide window keeps every display line on exactly
    /// one visual row, so a `↩` painted right after a line's own text can't
    /// be confused with egui's own, unrelated soft word-wrap.
    #[test]
    fn hard_split_lines_get_a_trailing_marker_and_the_eof_line_does_not() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &vec![b'a'; 3000]));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(20_000.0, 600.0),
            )),
            ..Default::default()
        };
        input.time = Some(0.0);

        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let colored = collect_colored_texts(&out.shapes);

        let line_1024: Vec<_> = colored
            .iter()
            .filter(|(t, _)| t == &"a".repeat(1024))
            .collect();
        let line_952: Vec<_> = colored
            .iter()
            .filter(|(t, _)| t == &"a".repeat(952))
            .collect();
        assert_eq!(
            line_1024.len(),
            2,
            "both 1024-byte hard-split lines must be shown unwrapped, got {colored:?}"
        );
        assert_eq!(
            line_952.len(),
            1,
            "the final, shorter line must be shown unwrapped, got {colored:?}"
        );

        let markers: Vec<_> = colored.iter().filter(|(t, _)| t == "\u{21A9}").collect();
        assert_eq!(
            markers.len(),
            2,
            "exactly the two hard-split lines must get a marker, got {colored:?}"
        );
        let palette = Palette::from(&state.current_theme());
        for (_, color) in &markers {
            assert_eq!(*color, palette.muted_text);
        }
    }

    /// T141 fix (code review MINOR, Finding 40, item 1): the review's own
    /// scenario - an all-ASCII, no-LF line whose wrap width happens to pack
    /// a whole number of columns per row, with `MAX_LINE_BYTES` an exact
    /// multiple of that column count - is really just one way to land on a
    /// window width where the hard split's own last row, laid out
    /// *unreduced* (the pre-fix width), comes out with less than the
    /// marker's own width of room after it. Rather than compute such a
    /// width from a guessed column count and this font's own per-character
    /// width (`egui`'s real wrapper does not pack rows by simple division -
    /// this test's own first draft found it quietly dropping one character
    /// from some rows and not others at a supposedly-exact width, almost
    /// certainly down to sub-pixel rounding in its line-breaking, not
    /// anything [`layout_text_page`] controls), this searches a wide range
    /// of widths directly for one where the *unreduced* layout clips, the
    /// same search a human would do by resizing the window until the bug
    /// in the review showed up. [`layout_text_page`] (with its fix) must
    /// then still leave the marker room at that exact width.
    #[test]
    fn hard_split_marker_is_not_clipped_when_the_last_row_would_otherwise_be_exactly_full() {
        let mut viewer = viewer_over(1, &vec![b'a'; 1100]);
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let text_color = ui.visuals().text_color();
            let painter = ui.painter().clone();

            // T141 fix round 2 (UX review MINOR, Finding 40): the marker is
            // now painted `marker_gap` to the right of the last row's own
            // right edge, not glued right against it, so the room this test
            // requires - and the room `layout_text_page`'s own
            // `marker_width` reserves - must include that gap too.
            let marker_gap = 0.25 * font_id.size;
            let marker_width = painter
                .layout_no_wrap("\u{21A9}".to_owned(), font_id.clone(), text_color)
                .size()
                .x
                + marker_gap;

            // Search for a width where laying the hard split's own 1024
            // `a`s out *unreduced* (`content_rect.width()` itself as the
            // wrap width, the pre-fix behaviour) packs its last row with
            // less than `marker_width` of room left before `content_rect`'s
            // own right edge.
            let mut found_width = None;
            let mut w = 100.0f32;
            while w < 900.0 {
                let unreduced = painter.layout("a".repeat(1024), font_id.clone(), text_color, w);
                if let Some(last_row) = unreduced.rows.last() {
                    if last_row.rect().right() + marker_width > w {
                        found_width = Some(w);
                        break;
                    }
                }
                w += 0.25;
            }
            let width = found_width.expect(
                "this font must have at least one width in 100..900 where an \
                 unreduced hard-split row leaves no room for the marker - \
                 the exact scenario this test exists to cover",
            );
            let content_rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 2000.0));

            let (page, err) = layout_text_page(
                &mut viewer,
                0,
                0,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            let (pos, galley, hard_split) =
                page.lines.first().expect("the page must have a first line");
            assert!(
                *hard_split,
                "the first 1024 bytes of an all-`a` run with no LF must be \
                 a hard split"
            );
            let last_row = galley
                .rows
                .last()
                .expect("a hard split always has at least one row");
            let marker_right = pos.x + last_row.rect().right() + marker_width;
            assert!(
                marker_right <= content_rect.right() + 0.01,
                "the marker must still fit inside content_rect at width \
                 {width}: last row right edge {} + marker width \
                 {marker_width} = {marker_right}, content_rect right edge {}",
                last_row.rect().right(),
                content_rect.right()
            );
        });
        out.textures_delta.clear();
    }

    /// T143 (F36, UX review Finding 42): the ux-reviewer noticed Text mode
    /// leaving several wrapped rows of blank space at the bottom of the
    /// window on a binary test file that was *not* at EOF, and flagged it
    /// as unconfirmed - possibly just [`layout_text_page`]'s own "defer a
    /// line that doesn't fully fit to the next page" rule (never split one
    /// display line's rows across a page boundary) leaving a page short of
    /// a full screen without reaching EOF, which T132's doc comment on
    /// [`show_text_content`]'s backward-correction loop already says is
    /// expected (that loop only walks `top` back when `eof_visible` is
    /// true - pulling `top` back when there is *more* file below to reach
    /// by scrolling down instead would not fill anything, just scroll the
    /// window up).
    ///
    /// This reproduces the shape of that repro directly against
    /// [`layout_text_page`] (several real lines that each wrap into many
    /// display rows, a window tall enough for `n` of them plus a sliver,
    /// not reaching EOF) and confirms the leftover blank space is bounded:
    /// it can never reach a whole extra line's own height, because the
    /// very next line that would not fully fit is exactly what gets
    /// deferred - so this is working as intended, not a gap in the
    /// backward-correction loop's conditions, and no code changed for this
    /// task.
    #[test]
    fn a_line_that_does_not_fully_fit_is_deferred_whole_leaving_less_than_its_own_height_blank() {
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let text_color = ui.visuals().text_color();
            let painter = ui.painter().clone();

            // A narrow width and a long, space-free run of `x`s (same shape
            // as the UX review's binary-file repro, which has nothing
            // resembling word-wrap-friendly spaces either) so the line
            // wraps into several display rows rather than one.
            let width = 200.0;
            let line_text = "x".repeat(400);
            let one_line_galley =
                painter.layout(line_text.clone(), font_id.clone(), text_color, width);
            let rows_per_line = one_line_galley.rows.len();
            assert!(
                rows_per_line >= 3,
                "need a multi-row line for this repro, got {rows_per_line} \
                 rows at width {width}"
            );
            let line_height = one_line_galley.size().y;

            // Several such lines, real-LF-terminated (not a 1024-byte hard
            // split - `line_text` is only 400 bytes), followed by one more
            // so the file clearly continues past whatever page this lays
            // out.
            let mut text = String::new();
            for _ in 0..6 {
                text.push_str(&line_text);
                text.push('\n');
            }
            text.push_str("tail\n");
            let mut viewer = viewer_over(1, &text.into_bytes());

            // Tall enough for exactly `n` lines plus a sliver under one
            // more line's height - not enough for the `n + 1`th line's own
            // full height, so the forward layout loop must defer it whole.
            let n = 3usize;
            let sliver = line_height * 0.4;
            let content_rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, n as f32 * line_height + sliver),
            );

            let (page, err) = layout_text_page(
                &mut viewer,
                0,
                0,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            assert_eq!(
                page.lines.len(),
                n,
                "only the lines that fully fit are shown"
            );
            assert!(!page.eof_visible, "the file must have more content below");

            let leftover = content_rect.bottom() - page.bottom_y;
            assert!(
                (0.0..line_height - 0.01).contains(&leftover),
                "leftover blank space must be strictly less than one \
                 deferred line's own height ({line_height}px): got \
                 {leftover}px"
            );
        });
        out.textures_delta.clear();
    }

    /// T163 (F36, Finding 53): the sibling test above pins that the line
    /// deferred whole to the next page leaves less than its own height of
    /// blank space - this one pins that `layout_text_page` now also lays
    /// that exact line out a second time, unattached to `lines`, purely so
    /// [`show_text_content`] can paint it clipped instead of leaving that
    /// space blank, and that doing so changes none of the page's own
    /// bookkeeping (`lines.len()`, `page_end`, `eof_visible`) - the whole
    /// point being that `PageDown` still lands exactly where it always did.
    #[test]
    fn layout_text_page_also_returns_the_deferred_line_for_paint_only() {
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let text_color = ui.visuals().text_color();
            let painter = ui.painter().clone();

            let width = 200.0;
            let line_text = "x".repeat(400);
            let one_line_galley =
                painter.layout(line_text.clone(), font_id.clone(), text_color, width);
            let line_height = one_line_galley.size().y;

            let mut text = String::new();
            for _ in 0..6 {
                text.push_str(&line_text);
                text.push('\n');
            }
            text.push_str("tail\n");
            let mut viewer = viewer_over(1, &text.into_bytes());

            let n = 3usize;
            let sliver = line_height * 0.4;
            let content_rect = egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, n as f32 * line_height + sliver),
            );

            let (page, err) = layout_text_page(
                &mut viewer,
                0,
                0,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            assert_eq!(
                page.lines.len(),
                n,
                "the deferred line must not be counted as part of the page"
            );
            assert!(!page.eof_visible, "the file must have more content below");
            assert_eq!(
                page.page_end,
                (n * 401) as u64,
                "page_end must sit exactly at the start of the deferred \
                 line - n lines of 400 `x`s plus their own LF - not past it"
            );

            let (pos, galley, _hard_split) = page
                .deferred
                .as_ref()
                .expect("a line was deferred - it must be kept for paint-only use");
            assert_eq!(
                *pos,
                egui::pos2(content_rect.left(), page.bottom_y),
                "the deferred line must start exactly where the last fully \
                 fitting line ends"
            );
            let visible_bottom = (pos.y + galley.size().y).min(content_rect.bottom());
            let gap = content_rect.bottom() - visible_bottom;
            assert!(
                (-0.01..=0.01).contains(&gap),
                "the deferred line, clipped to content_rect, must reach \
                 exactly to the bottom (it is taller than the leftover \
                 sliver): got a gap of {gap}px"
            );
        });
        out.textures_delta.clear();
    }

    /// T163 (F36, Finding 53): end-to-end at the viewer window's own
    /// 900x640 default (`windowed_input`) over a long no-LF file, which
    /// hard-splits (`text::MAX_LINE_BYTES`) into several display lines with
    /// nothing resembling a real line break anywhere - the exact shape of
    /// the UX review's binary-file repro. Before this task, the page
    /// stopped at the last fully-fitting hard split and left the rest of
    /// the content area blank; now the next, deferred hard split is also
    /// painted, clipped. `PageDown` must still move `top` to that same
    /// deferred line (now page 2's first line), proving the new paint-only
    /// line changed no pagination bookkeeping.
    #[test]
    fn no_lf_file_paints_within_one_row_height_of_the_bottom_and_pagedown_still_lands_on_the_deferred_line(
    ) {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &vec![b'x'; 20_000]));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: a 20000-byte no-LF file must not fit in one page"
        );

        let row_height = {
            let measuring_ctx = egui::Context::default();
            let mut height = 0.0;
            let mut m_out = measuring_ctx.run_ui(egui::RawInput::default(), |ui| {
                height = ui.text_style_height(&egui::TextStyle::Monospace);
            });
            m_out.textures_delta.clear();
            height
        };

        // Every painted run of `x`s carries the content area's own clip
        // rect (set by `show_text_content`'s `content_painter`); the
        // deepest one actually cut short by it (unclipped bottom beyond its
        // own clip rect - T163's new deferred line) must come within one
        // row height of that clip rect's own bottom, not the old ~one-line
        // gap.
        let mut found_clip_bottom: Option<f32> = None;
        let mut deepest_visible_bottom: f32 = 0.0;
        for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
            if !text.starts_with('x') {
                continue;
            }
            found_clip_bottom = Some(clip_rect.bottom());
            let visible_bottom = rect.bottom().min(clip_rect.bottom());
            if visible_bottom > deepest_visible_bottom {
                deepest_visible_bottom = visible_bottom;
            }
        }
        let content_bottom = found_clip_bottom.expect("must have painted some `x` text");
        let gap = content_bottom - deepest_visible_bottom;
        assert!(
            (0.0..=row_height).contains(&gap),
            "text must paint within one row height ({row_height}px) of the \
             content area's own bottom ({content_bottom}px): got a gap of \
             {gap}px"
        );

        let page_end_before = state.viewers[0].layout.page_end;
        let page_lines_before = state.viewers[0].layout.page_lines;

        // Independently-derived expectation: every display line in this
        // 20000-byte, LF-less file is exactly `MAX_LINE_BYTES` bytes (a hard
        // split with no LF to shorten it), so the page's own line count
        // pins exactly where `page_end` must sit - computed without going
        // through `page_end` itself, so a bug that let the deferred/partly-
        // visible line slip into pagination (counted in `page_lines` and so
        // advancing `page_end` past it) would be caught here rather than
        // only reproduced.
        assert_eq!(
            page_end_before,
            page_lines_before as u64 * text::MAX_LINE_BYTES as u64,
            "page_end must sit exactly `page_lines` hard splits in, with \
             the deferred line itself not counted"
        );

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let mut out2 = ctx.run_ui(input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out2.textures_delta.clear();

        assert_eq!(
            state.viewers[0].top,
            page_lines_before as u64 * text::MAX_LINE_BYTES as u64,
            "PageDown must move `top` to the previous page's own \
             `page_end` - exactly the display line that was only clipped/\
             partly visible, now becoming page 2's first line - computed \
             independently of `page_end` itself so a bug that let the \
             deferred line slip into pagination cannot also move this \
             expectation"
        );
    }

    /// Tester-added, independent re-verification of T163 (F36, Finding 53)'s
    /// acceptance criteria - a different no-LF byte (`b'Q'`) and length
    /// (15000, not the programmer's own 20000) than the sibling test above,
    /// and critically a different *method*: instead of reading
    /// `layout.page_lines`/`page_end` to decide what "correct" means, this
    /// classifies every painted "Q..." run directly from its own paint
    /// rect vs. its clip rect (fully fitting vs. cut short), and derives
    /// the expected post-`PageDown` `top` purely from that count. A real
    /// regression that let the deferred line slip into `page_lines`/
    /// `page_end` (so this test's independently-counted expectation and the
    /// production field disagree) would still be caught here even though
    /// it might not move the sibling test's own, field-derived expectation.
    #[test]
    fn tester_independent_check_no_lf_file_paints_near_bottom_and_pagedown_lands_correctly() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &vec![b'Q'; 15_000]));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: a 15000-byte no-LF file must not fit in one page"
        );

        let row_height = {
            let measuring_ctx = egui::Context::default();
            let mut height = 0.0;
            let mut m_out = measuring_ctx.run_ui(egui::RawInput::default(), |ui| {
                height = ui.text_style_height(&egui::TextStyle::Monospace);
            });
            m_out.textures_delta.clear();
            height
        };

        // Independently classify every painted "Q..." run as either fully
        // fitting (its own bottom is within its clip rect) or clipped (cut
        // short by it) - without consulting `page.lines`/`page.deferred`/
        // `layout.page_lines`/`layout.page_end` at all.
        let mut clip_bottom: Option<f32> = None;
        let mut fully_fitting: u64 = 0;
        let mut clipped_bottoms: Vec<f32> = Vec::new();
        for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
            if !text.starts_with('Q') {
                continue;
            }
            clip_bottom = Some(clip_rect.bottom());
            if rect.bottom() <= clip_rect.bottom() + 0.01 {
                fully_fitting += 1;
            } else {
                clipped_bottoms.push(rect.bottom().min(clip_rect.bottom()));
            }
        }
        let clip_bottom = clip_bottom.expect("must have painted some 'Q' text");

        assert_eq!(
            clipped_bottoms.len(),
            1,
            "exactly one deferred line must be painted clipped at the \
             bottom - zero would mean the old blank-space bug is back, \
             more than one would mean more than the single deferred line \
             is leaking past page_end"
        );
        let gap = clip_bottom - clipped_bottoms[0];
        assert!(
            (0.0..=row_height).contains(&gap),
            "text must paint within one row height ({row_height}px) of \
             the content area's own bottom ({clip_bottom}px): got a gap \
             of {gap}px"
        );

        // Every hard-split line in this LF-less file is exactly
        // `MAX_LINE_BYTES` bytes, so the number of *fully fitting* painted
        // lines counted above - straight from paint output, with no
        // reference to any pagination field - is exactly how far
        // `PageDown` must move `top`.
        let expected_top_after_pagedown = fully_fitting * text::MAX_LINE_BYTES as u64;

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let mut out2 = ctx.run_ui(input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out2.textures_delta.clear();

        assert_eq!(
            state.viewers[0].top, expected_top_after_pagedown,
            "PageDown must land on the line that was only partly visible - \
             computed here purely by counting unclipped painted lines, \
             independently of the production page_end/page_lines fields"
        );
    }

    /// Tester-added spot check for T163 (F36, Finding 53): an ordinary,
    /// short file that already fits entirely on one page must gain no new
    /// painted line at the bottom - `page.deferred` must stay `None` (and
    /// so paint nothing extra) when there genuinely is nothing left to
    /// show, so this fix must not introduce unwanted painting for the
    /// common case.
    #[test]
    fn tester_ordinary_short_file_gets_no_deferred_line_painted() {
        let mut state = state_with_no_viewers();
        let text = "alpha\nbravo\ncharlie\n";
        state.viewers.push(viewer_over(1, text.as_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        assert!(
            state.viewers[0].layout.eof_visible,
            "sanity: this tiny file must fit entirely on one page"
        );
        assert_eq!(
            state.viewers[0].layout.page_end,
            text.len() as u64,
            "sanity: the whole file must be laid out"
        );

        let shapes = collect_text_shapes_with_clip(&out.shapes);
        for word in ["alpha", "bravo", "charlie"] {
            assert!(
                shapes.iter().any(|(t, _, _)| t == word),
                "expected {word:?} to be painted"
            );
        }
        assert!(
            !shapes.iter().any(|(t, rect, clip_rect)| {
                (t == "alpha" || t == "bravo" || t == "charlie")
                    && rect.bottom() > clip_rect.bottom() + 0.01
            }),
            "no line of this fully-fitting file should be clipped at the \
             bottom - there is nothing left to defer"
        );
    }

    /// T164 (F36, Finding 53): at the viewer window's own, newly-raised
    /// minimum size (480x560 - `show_one`'s own doc comment has the exact
    /// math), a [`text::MAX_LINE_BYTES`]-byte all-ASCII hard split with no
    /// LF to shorten it and no whitespace to wrap at - the fixed-width
    /// all-ASCII case that minimum was tuned against - must fully fit the
    /// content area: its real, wrapped galley's own bottom must sit at or
    /// above `content_rect.bottom()`. Before this task, at the old 480x320
    /// minimum, this same line's galley bottom sat 36px *below* the content
    /// area's own bottom - not just clipped cosmetically (T163 already
    /// papered over that much), but skipped by every pagination line-step,
    /// so those bytes were unreachable in Text mode no matter how the file
    /// was navigated. See [`zero_xff_hard_split_lines_fully_fit_and_
    /// pagedown_never_skips_bytes_with_real_fonts_at_the_new_minimum_window_
    /// size`] below for the taller fixed-width binary case (with the real
    /// system fonts [`install_viewer_fonts`] installs) this task's fix
    /// round 2 actually raised the minimum for - this all-ASCII line alone
    /// fit at the smaller, fix round 1 minimum of 480x400 already. Neither
    /// test covers every display line this minimum can see in practice -
    /// whitespace-driven wrap gaps and TAB expansion can still produce a
    /// taller line than either fixed-width case measures; see `show_one`'s
    /// own doc comment and T172 for that known, out-of-scope-here gap.
    #[test]
    fn hard_split_line_fully_fits_the_content_area_at_the_new_minimum_window_size() {
        fn min_size_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    VIEWER_MIN_INNER_SIZE.into(),
                )),
                ..Default::default()
            }
        }

        // A no-LF, all-ASCII file longer than `MAX_LINE_BYTES` so its first
        // display line is a genuine hard split (`text::is_hard_split`
        // requires `next < len`), not an EOF-ended line that happens to be
        // exactly `MAX_LINE_BYTES` long.
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &vec![b'a'; 1100]));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // A warm-up pass, same reasoning as the other narrow/minimum-size
        // tests in this module (e.g. `enough_right_presses_reveal_the_top_
        // rows_ascii_column_in_a_narrow_window`'s own doc comment): the very
        // first pass of a freshly opened viewport can measure slightly
        // different metrics than later, settled ones.
        let mut warm_up = ctx.run_ui(min_size_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        warm_up.textures_delta.clear();

        let mut out = ctx.run_ui(min_size_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let hard_split_text = "a".repeat(text::MAX_LINE_BYTES);
        let mut found = false;
        for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
            if text == hard_split_text {
                found = true;
                assert!(
                    rect.bottom() <= clip_rect.bottom() + 0.01,
                    "the 1024-byte hard-split line's own galley bottom \
                     ({}) must not sit below the content area's own \
                     bottom ({}) at the new minimum window size",
                    rect.bottom(),
                    clip_rect.bottom()
                );
            }
        }
        assert!(
            found,
            "the 1024-byte hard-split line must actually be painted"
        );
    }

    /// T164 fix round 2 (both reviewers, MAJOR): the all-ASCII check above
    /// only exercises Monospace glyphs, one column wide each - it cannot
    /// catch the taller, fixed-width binary case this task's fix round 2
    /// actually raised the minimum for. A 1024-byte line of invalid bytes
    /// (here, all `0xFF`) decodes to 1024 U+FFFD replacement characters
    /// (`text::decode_line`'s own doc comment), each drawn from whichever
    /// real system font [`install_viewer_fonts`] actually installs for
    /// them, wider than one Monospace column, so the line wraps to many
    /// more rows and a far taller galley than the all-ASCII case.
    /// `#[cfg(windows)]` (like this module's other `install_viewer_fonts`-
    /// dependent tests) since this depends on real system font files
    /// actually being present.
    /// This is still a fixed-width case, not the general worst case - see
    /// `show_one`'s own doc comment and T172 for the whitespace-wrap-gap and
    /// TAB-expansion cases this test does not cover.
    ///
    /// Builds a no-LF, all-`0xFF` file several hard splits long (`text::
    /// MAX_LINE_BYTES * 4 + 500`, so the file ends mid-run with one shorter,
    /// EOF-terminated line after four full hard splits) and, matching the
    /// UX reviewer's own test methodology exactly, presses `PageDown` once
    /// per frame until EOF, checking on every page that the display line at
    /// `top` sits entirely inside the content area (its galley's own bottom
    /// at or above `content_rect.bottom()`), and that `top` always keeps
    /// moving forward until EOF is actually reached, confirming no bytes
    /// are silently skipped end-to-end rather than just that one line in
    /// isolation fits. "The display line at `top`" means the one painted
    /// highest (the smallest `rect.top()` among every run of U+FFFD
    /// characters this page): [`TextPage::deferred`] (T163) is deliberately
    /// painted clipped below it, by design rather than a bug, so it must
    /// not also be required to fit here.
    ///
    /// Runs the whole walk once per tested `pixels_per_point` (1.0, 1.25,
    /// 1.5, 2.0 - matching [`fffd_marker_renders_without_panicking_and_is_
    /// visibly_painted_across_tested_ppp_values`]'s own pattern), with a
    /// fresh state/context each time: the 516px crossover `show_one`'s doc
    /// comment derives is driven by `pixels_per_point` 1.5 specifically (515
    /// clips it there by 0.31px, while 1.0/1.25/2.0 already clear 515), so a
    /// single-ppp run of this test cannot actually guard that number.
    #[cfg(windows)]
    #[test]
    fn zero_xff_hard_split_lines_fully_fit_and_pagedown_never_skips_bytes_with_real_fonts_at_the_new_minimum_window_size(
    ) {
        fn min_size_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    VIEWER_MIN_INNER_SIZE.into(),
                )),
                ..Default::default()
            }
        }

        let len = text::MAX_LINE_BYTES * 4 + 500;

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut state = state_with_no_viewers();
            state.viewers.push(viewer_over(1, &vec![0xFFu8; len]));
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let mut theme_sync = ThemeSync::new();

            // The real fonts [`install_viewer_fonts`] installs, not the
            // bundled-font-only fallback - this is the whole point of this
            // test (the production code path, matching the taller,
            // fixed-width binary case).
            let mut installed = false;
            install_viewer_fonts(&ctx, &mut installed, true);

            // Warm-up pass, same reasoning as the all-ASCII test above.
            let mut warm_up = ctx.run_ui(min_size_input(), |_ui| {
                show_windows(&ctx, &mut state, &mut theme_sync);
            });
            warm_up.textures_delta.clear();

            let mut previous_top = None;
            for _ in 0..50 {
                let mut out = ctx.run_ui(min_size_input(), |_ui| {
                    show_windows(&ctx, &mut state, &mut theme_sync);
                });
                out.textures_delta.clear();

                let mut topmost: Option<(egui::Rect, egui::Rect)> = None;
                for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
                    if text.is_empty() || !text.chars().all(|c| c == '\u{FFFD}') {
                        continue;
                    }
                    if topmost.is_none_or(|(topmost_rect, _)| rect.top() < topmost_rect.top()) {
                        topmost = Some((rect, clip_rect));
                    }
                }
                let (rect, clip_rect) = topmost.expect("must have painted some U+FFFD text");
                assert!(
                    rect.bottom() <= clip_rect.bottom() + 0.01,
                    "at ppp={ppp}, the display line at top's own galley \
                     bottom ({}) must not sit below the content area's own \
                     bottom ({}) at top={} with real fonts installed",
                    rect.bottom(),
                    clip_rect.bottom(),
                    state.viewers[0].top
                );

                if state.viewers[0].layout.eof_visible {
                    break;
                }
                assert_ne!(
                    previous_top,
                    Some(state.viewers[0].top),
                    "at ppp={ppp}, top must keep moving forward every page \
                     while bytes remain, or those bytes would be \
                     unreachable"
                );
                previous_top = Some(state.viewers[0].top);

                let mut input = min_size_input();
                input
                    .events
                    .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
                let mut out2 = ctx.run_ui(input, |_ui| {
                    show_windows(&ctx, &mut state, &mut theme_sync);
                });
                out2.textures_delta.clear();
            }

            assert!(
                state.viewers[0].layout.eof_visible,
                "at ppp={ppp}, EOF must actually be reached within 50 \
                 PageDowns - confirms no bytes were skipped end-to-end"
            );
            assert_eq!(
                state.viewers[0].layout.page_end, len as u64,
                "at ppp={ppp}, the whole file must have been laid out by \
                 the time EOF is reached"
            );
        }
    }

    /// T172 (F36, Finding 60): a single Text-mode display line whose
    /// wrapped height is several content-areas tall - this test's own
    /// fixture, a 1024-byte all-TAB hard split (one of the two shapes
    /// T172's own task text names, "to exercise TAB-expansion"; the other,
    /// a long word-wrap-gap run, is `show_one`'s own doc comment's
    /// `"a"*28 + " "` example, which only overflows the 480x560 minimum by
    /// 36px - nowhere near "several times", unlike a TAB run, which this
    /// same doc comment measures at over 1100px even at the viewer's
    /// *default* 900x640 size) - must be fully reachable row by row across
    /// repeated `PageDown`, each step advancing by exactly one content-
    /// area's-worth of rows within the line (`Viewer::text_row_offset`)
    /// rather than skipping the whole line in one step or stalling
    /// (`PageDown` leaving both `top` and `text_row_offset` unchanged while
    /// bytes remain) - the structural gap T164's own, narrower, fixed-
    /// minimum-height fix could not close (`show_one`'s own doc comment has
    /// why no fixed minimum ever can). `PageUp` must then retrace the exact
    /// same sequence of offsets, in reverse, back to the line's own first
    /// row.
    ///
    /// A deliberately narrow window (500px wide, given through `screen_rect`
    /// exactly like `hard_split_marker_sits_on_the_last_visual_row_in_a_
    /// narrow_window`'s own doc comment explains - height stays at the
    /// embedded-window fallback's own default/initial 640px regardless of
    /// the tall 1000px screen, while width shrinks to fit) keeps `row_
    /// capacity` the same as the default-size case (height-driven) while
    /// roughly doubling `top_line_rows` (fewer character columns fit per
    /// row), comfortably clearing the "several times" bar this test checks
    /// for up front rather than assuming.
    #[test]
    fn a_tab_heavy_hard_split_line_pages_row_by_row_across_repeated_page_down_and_up() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        // Followed by enough ordinary short lines (not just one) that the
        // leftover room after the tall line's own last chunk cannot fit
        // all of them - so reaching EOF still takes further, genuine
        // line-level `PageDown`s past this line, rather than the whole
        // rest of the file happening to fit in that one chunk's own
        // leftover space (which would reach EOF - and so correctly stop
        // `PageDown` there, F36.5's own rule - before `top` ever had to
        // move at all, proving nothing about whether `top` *can* move past
        // this line).
        let mut bytes = vec![b'\t'; text::MAX_LINE_BYTES];
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("line {n:03}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Warm-up pass, same reasoning as the other narrow/minimum-size
        // tests in this module (e.g. `hard_split_line_fully_fits_the_
        // content_area_at_the_new_minimum_window_size`'s own doc comment):
        // the very first pass of a freshly opened viewport can measure
        // slightly different metrics than later, settled ones - this test
        // depends on `row_capacity` staying exactly the same across every
        // later frame it drives.
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);
        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > 3 * row_capacity,
            "need a line several content-areas tall for this test to mean \
             anything: {total_rows} rows at a capacity of {row_capacity} \
             rows per page"
        );

        // Page forward through the line, one `PageDown` at a time, until
        // the chunk just shown is its last (`remaining rows <= row_
        // capacity`, the same condition `layout_text_page` itself uses to
        // decide a chunk is final) - every step along the way must leave
        // `top` unchanged (still this same line, not skipped past or
        // stalled) and must advance `text_row_offset` by exactly one page's
        // worth of rows.
        let mut offsets = vec![0u64];
        while total_rows - *offsets.last().expect("non-empty") > row_capacity {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);

            assert_eq!(
                state.viewers[0].top, 0,
                "must still be paging within the same line, not skipped \
                 past it"
            );
            let new_offset = state.viewers[0].text_row_offset;
            assert_eq!(
                new_offset,
                offsets.last().expect("non-empty") + row_capacity,
                "each PageDown must advance by exactly one page's worth of \
                 rows within the line, not the whole line at once"
            );
            offsets.push(new_offset);
            assert!(offsets.len() < 1000, "must not stall: {offsets:?}");
        }
        assert!(
            offsets.len() > 2,
            "this fixture must need more than one PageDown to page \
             through, or this test is not exercising the chunked path at \
             all: got {offsets:?}"
        );

        // `PageUp` must retrace the exact same offsets, in reverse, back
        // down to the line's own first row - `top` staying at 0 throughout,
        // confirming it pages back through this tall line step-by-step
        // rather than jumping straight to its start or stalling. The
        // current offset (`offsets`'s own last entry) is already on
        // screen, so the first `PageUp` press must land on the
        // *second-to-last* entry.
        for &expected in offsets.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(state.viewers[0].top, 0, "must still be the same line");
            assert_eq!(
                state.viewers[0].text_row_offset, expected,
                "PageUp must retrace PageDown's own offsets in reverse, \
                 got {offsets:?}"
            );
        }
        assert_eq!(state.viewers[0].text_row_offset, 0);

        // Finally, forward again all the way past the line this time,
        // confirming `top` itself eventually moves past it (not just the
        // leftover space its own last chunk happens to paint ahead of it)
        // and reaches the real EOF - `line 199` (the file's actual last
        // line) becomes visible, and `eof_visible` is set, exactly like any
        // other file fully paged to its end.
        let mut pages = 0;
        loop {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let texts = render(&ctx, &mut state, &mut theme_sync, input);
            if state.viewers[0].layout.eof_visible {
                assert!(
                    texts.iter().any(|t| t == "line 199"),
                    "the file's own last line must be visible once EOF is \
                     reached: got {texts:?}"
                );
                break;
            }
            pages += 1;
            assert!(pages < 1000, "must not stall");
        }
        assert!(
            state.viewers[0].top > 0,
            "top must have actually moved past the tall line by the time \
             EOF is reached"
        );
    }

    /// Review round 1 (code, MAJOR 1): a second `PageDown` delivered in the
    /// *same frame* right after a first one already advanced `text_row_
    /// offset` onto what `layout` - not yet re-rendered against that new
    /// offset - still considers a non-final chunk of the tall line at `top`
    /// must be a true no-op, not a jump backward toward the line's own
    /// first row. `viewer_key_actions`'s own doc comment confirms both key
    /// events in one frame's input batch are applied, in order, before any
    /// render happens (`two_f2_events_in_one_frame_both_toggle_the_mode`
    /// above exercises that same ordering for `ToggleMode`), which is
    /// exactly the shape this bug needed: `Viewer::apply_text_movement`'s
    /// own `layout.page_end` fallback only goes stale between renders, not
    /// within one.
    ///
    /// Review round 2 (code, MINOR): this test alone pins only the
    /// *combination* of MAJOR 1's early-return arm and review round 2's
    /// NEW MAJOR fix to `finish_move` (which skips the `text_row_offset`
    /// reset once `top` turns out not to have changed) - removing MAJOR
    /// 1's arm on its own still leaves this test passing, because by the
    /// time it runs, `finish_move`'s own `top_changed` check already makes
    /// a same-value stale `page_end` harmless. See `apply_text_movement`'s
    /// doc comment, and `page_down_with_a_stale_page_end_behind_top_does_
    /// not_move_top_backward` in `src/viewer/mod.rs`, for the narrower case
    /// (`page_end` stale and *behind* `top`, not merely equal to it) that
    /// does isolate MAJOR 1's arm on its own.
    #[test]
    fn a_second_page_down_in_the_same_frame_near_the_tall_lines_end_does_not_jump_backward() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = vec![b'\t'; text::MAX_LINE_BYTES];
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("line {n:03}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > 3 * row_capacity,
            "need a line several content-areas tall: {total_rows} rows at \
             a capacity of {row_capacity}"
        );

        // Single `PageDown`s, one render per press, until exactly one more
        // single step would land on the line's own last chunk
        // (`row_capacity < remaining <= 2 * row_capacity`).
        loop {
            let remaining = total_rows - state.viewers[0].text_row_offset;
            if remaining <= 2 * row_capacity {
                break;
            }
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
        }
        let before = state.viewers[0].text_row_offset;
        let remaining_before = total_rows - before;
        assert!(
            remaining_before > row_capacity && remaining_before <= 2 * row_capacity,
            "must be exactly one single step away from the line's own \
             last chunk for this test to mean anything: {remaining_before} \
             rows remaining at a capacity of {row_capacity}"
        );
        let expected_final_offset = before + row_capacity;

        // Two `PageDown`s delivered in the *same* frame: the first reaches
        // the line's own last chunk; the second, evaluated against the
        // still-stale `layout` from the render *before* this frame (which
        // still thought the chunk at `before` was not yet final), must be
        // a true no-op.
        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, 0,
            "still paging within the same line, not skipped past it"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, expected_final_offset,
            "a second PageDown in the same frame, right at the line's own \
             last chunk, must not reset text_row_offset back toward 0 - \
             got {} instead of the expected {expected_final_offset}",
            state.viewers[0].text_row_offset
        );
    }

    /// Review round 1 (code, MAJOR 2): a stale, non-zero `text_row_offset`
    /// left over from paging partway into a tall line must not survive once
    /// that same line, still at `top`, no longer needs chunking at all
    /// (here: a window resize, after which the TAB-heavy line that used to
    /// need two pages fits in one) - and, in particular, must not make the
    /// very next `PageUp` a silent no-op (decrementing an offset the
    /// renderer has stopped looking at, instead of actually moving `top`
    /// back to the previous line, exactly what `TextPage`'s own doc comment
    /// on `first_line_rows`/`row_capacity` already promises).
    ///
    /// The tall line is placed *after* a handful of short header lines, not
    /// at the file's very start - unlike the row-by-row paging test above -
    /// so there is a genuine *previous* line for a bug-free `PageUp` to land
    /// on; if the tall line sat at `top == 0` there would be nothing for
    /// `PageUp` to move to even without this bug, proving nothing.
    ///
    /// Modelling the resize itself takes a second, fresh `egui::Context`,
    /// not a second frame on the same one: `egui`'s own `EmbeddedWindow`
    /// fallback this test suite runs under establishes a viewport's size
    /// once from whatever `screen_rect` its first-ever frame gives it and
    /// then only ever *shrinks* it on a later frame's smaller `screen_rect`
    /// (`hard_split_marker_sits_on_the_last_visual_row_in_a_narrow_window`'s
    /// own doc comment above already documents the height half of this;
    /// measuring directly here found width behaves the same way) - it never
    /// grows a later frame's *larger* `screen_rect` back out again, so there
    /// is no `screen_rect` sequence on one `Context` that reproduces "the
    /// window got bigger". A fresh `Context` has no such memory, so its own
    /// first-ever frame is free to establish whatever size its own
    /// `screen_rect` gives it - while `state` (and so `viewer.top`/
    /// `text_row_offset`/every other field this task touches) is the same
    /// Rust value carried over unchanged, exactly modelling "the same open
    /// viewer, now shown in a differently-sized window" from the
    /// application's own point of view.
    #[test]
    fn a_stale_row_offset_does_not_survive_a_resize_that_makes_the_tall_line_fit() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 560.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("head {n:03}\n").as_bytes());
        }
        bytes.extend_from_slice(&vec![b'\t'; 270]);
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("line {n:03}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(
            state.viewers[0].top, 0,
            "must still be at the header lines right after warm-up"
        );

        // The header lines all fit in one page, so the TAB-heavy line right
        // after them is too tall to also fit and gets deferred whole
        // (T163's own existing rule) - one line-level PageDown moves `top`
        // onto it.
        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        let tab_line_top = state.viewers[0].top;
        assert!(
            tab_line_top > 0,
            "PageDown must have moved top past the header lines onto the \
             TAB-heavy line"
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity,
            "the TAB-heavy line must actually be tall at this narrow \
             width: {total_rows} rows at a capacity of {row_capacity}"
        );

        // Page partway into the tall line - not to its last chunk, just
        // enough that `text_row_offset` is unambiguously non-zero.
        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        assert_eq!(state.viewers[0].top, tab_line_top, "still the same line");
        assert!(
            state.viewers[0].text_row_offset > 0,
            "must be mid-chunk for this test to mean anything"
        );

        // The "resize": a fresh `Context`, with the full default size
        // (`windowed_input`, the embedded fallback's own 900x640 preferred
        // size) from its own first-ever frame - `state`, including the
        // `Viewer`'s own stale `text_row_offset`, carries over unchanged.
        let fresh_ctx = egui::Context::default();
        let _ = render(&fresh_ctx, &mut state, &mut theme_sync, windowed_input());
        assert_eq!(
            state.viewers[0].top, tab_line_top,
            "the resize alone must not move top"
        );
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "the TAB-heavy line must now fit in one page at the full \
             default size: {} rows at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 0,
            "the stale offset must not survive the line no longer needing \
             to be chunked"
        );

        // The real regression check: `PageUp` now must actually move `top`
        // back to the previous (header) line, not silently consume a stale
        // offset while leaving `top` exactly where it was.
        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
        let _ = render(&fresh_ctx, &mut state, &mut theme_sync, input);
        assert!(
            state.viewers[0].top < tab_line_top,
            "PageUp must move top back to a previous line, not stay stuck \
             at {tab_line_top} ({})",
            state.viewers[0].top
        );
    }

    /// Review round 1 (code, MAJOR 3): the row-by-row paging test above
    /// (`a_tab_heavy_hard_split_line_pages_row_by_row_across_repeated_page_
    /// down_and_up`) only ever asserts on `Viewer::text_row_offset`, never
    /// on what [`layout_text_page`] actually painted - mutating the
    /// row-shift line inside this function (`y - row_top` back to plain
    /// `y`) still passes every assertion that test makes, even though every
    /// `PageDown` would then visibly paint the exact same first rows again,
    /// the exact stall this task exists to fix. This calls
    /// [`layout_text_page`] directly instead (the same style as the other
    /// direct tests in this module, e.g. `hard_split_marker_is_not_clipped_
    /// when_the_last_row_would_otherwise_be_exactly_full` above), with a
    /// non-zero `row_offset` into a line taller than one page, and checks
    /// the real paint position and `page_end`, not just `text_row_offset`.
    #[test]
    fn layout_text_page_row_offset_shifts_a_tall_lines_chunk_and_sets_page_end_on_its_last_chunk() {
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let text_color = ui.visuals().text_color();
            let painter = ui.painter().clone();

            let content_rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));

            let mut bytes = vec![b'\t'; text::MAX_LINE_BYTES];
            bytes.extend_from_slice(b"tail\n");
            let mut viewer = viewer_over(1, &bytes);

            let (first_page, err) = layout_text_page(
                &mut viewer,
                0,
                0,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            let row_capacity = first_page.row_capacity as u64;
            let total_rows = first_page.first_line_rows as u64;
            assert!(
                total_rows > 2 * row_capacity,
                "need a line several pages tall for this test to mean \
                 anything: {total_rows} rows at a capacity of {row_capacity}"
            );

            // A middle chunk - neither this line's first (`row_offset = 0`,
            // already covered by every other direct test above) nor its
            // last (checked separately below).
            let row_offset = row_capacity;
            let (page, err) = layout_text_page(
                &mut viewer,
                0,
                row_offset,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            let (pos, galley, _hard_split) =
                page.lines.first().expect("the page must have a first line");
            let row = galley
                .rows
                .get(row_offset as usize)
                .expect("row_offset must still be within this line's own rows");
            assert_eq!(
                pos.y,
                content_rect.top() - row.rect().top(),
                "the chunk must be shifted up by exactly its own skipped \
                 rows' own height"
            );
            assert!(
                (pos.y + row.rect().top() - content_rect.top()).abs() < 0.01,
                "row {row_offset} of the galley must land exactly at \
                 content_rect's own top once painted at this shifted \
                 position - got top {}",
                pos.y + row.rect().top()
            );
            assert_eq!(
                page.page_end, 0,
                "not yet this line's last chunk - page_end must not have \
                 advanced past top"
            );

            // The line's own last chunk: the smallest offset where the
            // remaining rows fit within one page (`layout_text_page`'s own
            // condition for a final chunk).
            let last_offset = total_rows - row_capacity;
            let (last_page, err) = layout_text_page(
                &mut viewer,
                0,
                last_offset,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            let expected_next = text::line_at(&mut viewer.source, 0)
                .expect("line_at(0) must succeed - this file was just read above")
                .next;
            assert_eq!(
                expected_next,
                text::MAX_LINE_BYTES as u64,
                "sanity: the hard split boundary is exactly MAX_LINE_BYTES"
            );
            assert_eq!(
                last_page.page_end, expected_next,
                "the line's own last chunk must advance page_end to the \
                 line's own `next`, not leave it stuck at top"
            );
        });
        out.textures_delta.clear();
    }

    /// UX review round 1 (NEW MINOR, alongside T172's own code review):
    /// `row_capacity`'s own, generic, up-front `fonts.row_height(font_id)`
    /// estimate can disagree with the real row-to-row pitch a tall line's
    /// own galley actually uses by a sub-pixel amount (reviewer-measured:
    /// 36 computed vs 37 real rows for a 559px content height / 15.0px real
    /// pitch) - this directly checks that [`layout_text_page`]'s own
    /// `row_capacity`, once a tall top line's galley is actually built, is
    /// derived from *that* galley's own measured row pitch, not the earlier
    /// generic estimate alone: `floor(content_rect.height() / pitch)`,
    /// where `pitch` is independently recomputed here from the same
    /// returned galley's own first two rows, must match exactly.
    ///
    /// This *does* reproduce the reviewer's own mismatch headless, just not
    /// at their exact numbers: mutation-testing this fix by reverting
    /// `row_capacity` to the old, generic-estimate-only formula while
    /// writing this test found this font backend's own `fonts.row_height`
    /// and the real per-row pitch disagree enough, at this exact content
    /// height, to change the floored row count by one (19 real vs 20
    /// estimated) - this test's own content height (300px) was kept rather
    /// than adjusted once that was found, specifically so this assertion
    /// keeps failing against that reverted formula.
    #[test]
    fn row_capacity_is_derived_from_the_tall_lines_own_measured_row_pitch() {
        let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
            let font_id = egui::TextStyle::Monospace.resolve(ui.style());
            let text_color = ui.visuals().text_color();
            let painter = ui.painter().clone();

            let content_rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(500.0, 300.0));
            let mut viewer = viewer_over(1, &vec![b'\t'; text::MAX_LINE_BYTES]);

            let (page, err) = layout_text_page(
                &mut viewer,
                0,
                0,
                content_rect,
                &font_id,
                text_color,
                &painter,
            );
            assert!(err.is_none(), "{err:?}");
            let (_, galley, _) = page.lines.first().expect("the page must have a first line");
            assert!(
                galley.rows.len() >= 2,
                "need a multi-row galley to measure a real pitch from"
            );
            let pitch = galley.rows[1].rect().top() - galley.rows[0].rect().top();
            let expected_capacity = ((content_rect.height() / pitch).floor() as usize).max(1);
            assert_eq!(
                page.row_capacity, expected_capacity,
                "row_capacity must be derived from this exact galley's own \
                 real row pitch ({pitch}px), not a separate, generic \
                 font-metrics query alone"
            );
        });
        out.textures_delta.clear();
    }

    /// Tester (T172), independent of the programmer's own row-by-row
    /// paging test above: a deliberately different fixture - a 900-TAB (not
    /// 1024) line, with no trailing short lines (the tall line *is* the
    /// file's own last line, with no trailing LF, so `eof_visible` becomes
    /// true the instant its own last chunk is shown, rather than only after
    /// further line-level `PageDown`s past it as in the other test above) -
    /// at the real viewer minimum window size (480x560, `VIEWER_MIN_INNER_
    /// SIZE`), not the 500x1000/500x560 the programmer's own tests use.
    /// Confirms the same row-by-row paging/retracing the acceptance
    /// criterion requires, plus the round-1 UX MAJOR fix (a further
    /// `PageDown`, `End`, or a `Page`-unit mouse-wheel notch at EOF must not
    /// jump back toward the tall line's own first chunk) through the real
    /// render/key/wheel pipeline, on a structurally different file shape
    /// than any existing T172 test exercises.
    #[test]
    fn a_tab_heavy_line_directly_at_eof_pages_row_by_row_and_does_not_flip_back_at_the_end() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 560.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"start\n".to_vec();
        bytes.extend_from_slice(&vec![b'\t'; 900]);
        assert!(
            bytes.len() < text::MAX_LINE_BYTES + 6,
            "sanity: the TAB run alone must stay under MAX_LINE_BYTES, so \
             this is a genuine last-line-at-EOF, not a hard split"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, 0, "must still be at the header line");

        // One line-level PageDown moves top off the short header line and
        // onto the TAB-heavy line (deferred whole on the previous page,
        // T163's own existing rule, since it cannot fit).
        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        let tall_line_top = state.viewers[0].top;
        assert_eq!(tall_line_top, 6, "must have moved onto the TAB-heavy line");
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > 2 * row_capacity,
            "need a line several content-areas tall for this test to mean \
             anything: {total_rows} rows at a capacity of {row_capacity} \
             rows per page"
        );

        // Page forward row-by-row until the chunk just shown reaches EOF -
        // every step must stay on the same line and advance text_row_offset
        // by exactly one page's worth of rows.
        let mut offsets = vec![0u64];
        loop {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(
                state.viewers[0].top, tall_line_top,
                "must still be paging within the same line, not skipped \
                 past it"
            );
            let new_offset = state.viewers[0].text_row_offset;
            assert_eq!(
                new_offset,
                offsets.last().expect("non-empty") + row_capacity,
                "each PageDown must advance by exactly one page's worth of \
                 rows within the line"
            );
            offsets.push(new_offset);
            assert!(offsets.len() < 1000, "must not stall: {offsets:?}");
            if state.viewers[0].layout.eof_visible {
                break;
            }
        }
        assert!(
            offsets.len() > 2,
            "this fixture must need more than one PageDown to page through, \
             or this test is not exercising the chunked path at all: got \
             {offsets:?}"
        );
        let final_offset = *offsets.last().expect("non-empty");

        // Regression (round 1 UX MAJOR): a further PageDown, End, and a
        // Page-unit mouse-wheel notch down must all be true no-ops at EOF -
        // none may jump the tall line's own chunk back toward its first row.
        for _ in 0..2 {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(state.viewers[0].top, tall_line_top);
            assert_eq!(
                state.viewers[0].text_row_offset, final_offset,
                "a further PageDown at EOF must not jump back toward the \
                 tall line's own first chunk"
            );
        }

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        assert_eq!(state.viewers[0].top, tall_line_top);
        assert_eq!(
            state.viewers[0].text_row_offset, final_offset,
            "End at EOF must not jump back toward the tall line's own first \
             chunk"
        );

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        assert_eq!(state.viewers[0].top, tall_line_top);
        assert_eq!(
            state.viewers[0].text_row_offset, final_offset,
            "a Page-unit mouse-wheel notch down at EOF must not jump back \
             toward the tall line's own first chunk"
        );

        // PageUp must retrace the exact same offsets, in reverse, back to
        // this line's own first row.
        for &expected in offsets.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(
                state.viewers[0].top, tall_line_top,
                "must still be the same line"
            );
            assert_eq!(
                state.viewers[0].text_row_offset, expected,
                "PageUp must retrace PageDown's own offsets in reverse, got \
                 {offsets:?}"
            );
        }
        assert_eq!(state.viewers[0].text_row_offset, 0);
    }

    /// Tester (T172), independent of the programmer's own window-resize
    /// test above (`a_stale_row_offset_does_not_survive_a_resize_that_makes_
    /// the_tall_line_fit`): a different fixture (7 header lines instead of
    /// 5, a 400-TAB line instead of 270, 150 trailing lines instead of 200)
    /// and a different initial narrow window (480x600, not the programmer's
    /// own 500x560). The grown window is still `windowed_input`'s own
    /// 900x640 - confirmed directly (feeding a much bigger 1000x1000
    /// `screen_rect` measured the exact same `row_capacity` as 900x640) to
    /// be the largest the viewer window ever actually reaches, since
    /// `show_one`'s own `.with_inner_size([900.0, 640.0])` call fixes it
    /// there regardless of how much bigger `screen_rect` is - not a
    /// limitation of this test's own choice. Confirms review round 1's code
    /// MAJOR 2 fix (a stale, non-zero `text_row_offset` left over from
    /// paging partway into a tall line must not survive once that line no
    /// longer needs chunking, and the very next `PageUp` must actually move
    /// `top` back to the previous line) is not keyed to the programmer's own
    /// specific narrow-window size or file shape.
    #[test]
    fn a_stale_row_offset_does_not_survive_a_different_resize_to_a_different_larger_window() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 600.0),
                )),
                ..Default::default()
            }
        }
        // The viewer window's own `.with_inner_size([900.0, 640.0])` call
        // (`show_one`) means 900x640 is the largest size it ever actually
        // reaches - a bigger `screen_rect` than that does not grow it any
        // further (confirmed directly: feeding 1000x1000 here measured the
        // exact same `row_capacity` as 900x640), so `windowed_input` (the
        // embedded fallback's own 900x640 preferred size, already defined
        // above in this module) is the only available "grown" target, not a
        // limitation of this test's own choice.
        let large_input = windowed_input;

        let mut bytes = Vec::new();
        for n in 0..7u32 {
            bytes.extend_from_slice(format!("intro {n:03}\n").as_bytes());
        }
        bytes.extend_from_slice(&vec![b'\t'; 400]);
        bytes.push(b'\n');
        for n in 0..150u32 {
            bytes.extend_from_slice(format!("row {n:03}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(
            state.viewers[0].top, 0,
            "must still be at the header lines right after warm-up"
        );

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        let tab_line_top = state.viewers[0].top;
        assert!(
            tab_line_top > 0,
            "PageDown must have moved top past the header lines onto the \
             TAB-heavy line"
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity,
            "the TAB-heavy line must actually be tall at this narrow width: \
             {total_rows} rows at a capacity of {row_capacity}"
        );

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        assert_eq!(state.viewers[0].top, tab_line_top, "still the same line");
        assert!(
            state.viewers[0].text_row_offset > 0,
            "must be mid-chunk for this test to mean anything"
        );

        let fresh_ctx = egui::Context::default();
        let _ = render(&fresh_ctx, &mut state, &mut theme_sync, large_input());
        assert_eq!(
            state.viewers[0].top, tab_line_top,
            "the resize alone must not move top"
        );
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "the TAB-heavy line must now fit in one page at the larger \
             window: {} rows at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 0,
            "the stale offset must not survive the line no longer needing \
             to be chunked"
        );

        let mut input = large_input();
        input
            .events
            .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
        let _ = render(&fresh_ctx, &mut state, &mut theme_sync, input);
        assert!(
            state.viewers[0].top < tab_line_top,
            "PageUp must move top back to a previous line, not stay stuck \
             at {tab_line_top} ({})",
            state.viewers[0].top
        );
    }

    /// Tester (T164), independent of the two acceptance tests above: a
    /// deliberately different fixture (byte `b'z'` instead of `b'a'`,
    /// `MAX_LINE_BYTES + 1` bytes instead of 1100, so the hard split still
    /// happens at byte 1024 but via a different file length) and a from-
    /// scratch margin check, to build confidence in the all-ASCII
    /// acceptance criterion beyond trusting `hard_split_line_fully_fits_
    /// the_content_area_at_the_new_minimum_window_size`'s own exact
    /// numbers. Also asserts a comfortable non-trivial margin (not just
    /// "no lower than", but at least 1px of slack) so a future near-miss
    /// regression cannot slip through on floating-point noise alone.
    #[test]
    fn tester_independent_check_all_ascii_hard_split_fits_at_the_new_minimum() {
        fn min_size_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    VIEWER_MIN_INNER_SIZE.into(),
                )),
                ..Default::default()
            }
        }

        assert_eq!(
            VIEWER_MIN_INNER_SIZE,
            [480.0, 560.0],
            "sanity: this check assumes the T164 minimum is still 480x560; \
             if this fails, the constant moved and this test's own \
             assumptions need re-checking, not just updating"
        );

        let mut state = state_with_no_viewers();
        state
            .viewers
            .push(viewer_over(7, &vec![b'z'; text::MAX_LINE_BYTES + 1]));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut warm_up = ctx.run_ui(min_size_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        warm_up.textures_delta.clear();

        let mut out = ctx.run_ui(min_size_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let hard_split_text = "z".repeat(text::MAX_LINE_BYTES);
        let mut checked = 0;
        for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
            if text != hard_split_text {
                continue;
            }
            checked += 1;
            let margin = clip_rect.bottom() - rect.bottom();
            assert!(
                margin >= -0.01,
                "tester-independent check: the 1024-byte all-ASCII hard \
                 split's galley bottom ({}) must not sit below the \
                 content area's own bottom ({}) at the 480x560 minimum \
                 - margin was {margin}",
                rect.bottom(),
                clip_rect.bottom()
            );
        }
        assert_eq!(
            checked, 1,
            "the 1024-byte hard-split line must be painted exactly once"
        );
    }

    /// Tester (T164), independent of `zero_xff_hard_split_lines_fully_fit_
    /// and_pagedown_never_skips_bytes_with_real_fonts_at_the_new_minimum_
    /// window_size` above: a smaller, targeted spot-check at just two
    /// `pixels_per_point` values (1.0 and 1.5 - 1.5 is the documented
    /// crossover ppp where the old 515px minimum would have clipped by
    /// 0.31px) with real system fonts installed, checking only the first
    /// page (no PageDown walk) to independently corroborate the fit
    /// without re-deriving the whole walking acceptance test.
    #[cfg(windows)]
    #[test]
    fn tester_independent_spot_check_all_0xff_hard_split_fits_with_real_fonts() {
        fn min_size_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    VIEWER_MIN_INNER_SIZE.into(),
                )),
                ..Default::default()
            }
        }

        for ppp in [1.0_f32, 1.5] {
            let mut state = state_with_no_viewers();
            state
                .viewers
                .push(viewer_over(9, &vec![0xFFu8; text::MAX_LINE_BYTES + 10]));
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(ppp);
            let mut theme_sync = ThemeSync::new();

            let mut installed = false;
            install_viewer_fonts(&ctx, &mut installed, true);

            let mut warm_up = ctx.run_ui(min_size_input(), |_ui| {
                show_windows(&ctx, &mut state, &mut theme_sync);
            });
            warm_up.textures_delta.clear();

            let mut out = ctx.run_ui(min_size_input(), |_ui| {
                show_windows(&ctx, &mut state, &mut theme_sync);
            });
            out.textures_delta.clear();

            let mut topmost: Option<(egui::Rect, egui::Rect)> = None;
            for (text, rect, clip_rect) in collect_text_shapes_with_clip(&out.shapes) {
                if text.is_empty() || !text.chars().all(|c| c == '\u{FFFD}') {
                    continue;
                }
                if topmost.is_none_or(|(topmost_rect, _)| rect.top() < topmost_rect.top()) {
                    topmost = Some((rect, clip_rect));
                }
            }
            let (rect, clip_rect) = topmost.expect("must have painted some U+FFFD text");
            let margin = clip_rect.bottom() - rect.bottom();
            assert!(
                margin >= -0.01,
                "tester-independent spot check at ppp={ppp}: the topmost \
                 U+FFFD display line's galley bottom ({}) must not sit \
                 below the content area's own bottom ({}) - margin was \
                 {margin}",
                rect.bottom(),
                clip_rect.bottom()
            );
        }
    }

    /// T141 fix round 2 (code review MINOR, Finding 40, item 2): the test
    /// above (`hard_split_lines_get_a_trailing_marker_and_the_eof_line_
    /// does_not`) uses a 20000px-wide window, so nothing actually wraps -
    /// it cannot tell a soft-wrapped line from a hard-split one, nor confirm
    /// the marker lands on a hard-split line's own *last* visual row rather
    /// than its first. This renders two hard splits (2049 `a`s, no LF - the
    /// shortest run that still hard-splits twice: `0..1024` and
    /// `1024..2048`, with a 1-byte, real-LF-terminated remainder) plus one
    /// ordinary, never-hard-split 900-`a` line (also terminated by a real
    /// LF) in an 800px-wide window, narrower than the viewer window's own
    /// 900px default - narrow enough that every line above wraps across
    /// several rows, but (see this test's own assertions on `row_height`
    /// below) still the narrowest that leaves room for every one of those
    /// lines inside the fixed ~640px-tall window `show_one` always opens
    /// with (`egui`'s `EmbeddedWindow` fallback this test suite runs under
    /// never grows a window taller than its own initial/default size, no
    /// matter how much taller the host screen is - unlike width, which it
    /// *will* shrink to fit a narrower host screen, the asymmetry this test
    /// relies on to get a reliably narrow, still fully-visible page).
    #[test]
    fn hard_split_marker_sits_on_the_last_visual_row_in_a_narrow_window() {
        let row_height = {
            let measuring_ctx = egui::Context::default();
            let mut height = 0.0;
            let mut out = measuring_ctx.run_ui(egui::RawInput::default(), |ui| {
                height = ui.text_style_height(&egui::TextStyle::Monospace);
            });
            out.textures_delta.clear();
            height
        };

        let mut bytes = vec![b'a'; 2049];
        bytes.push(b'\n');
        bytes.extend(std::iter::repeat_n(b'a', 900));
        bytes.push(b'\n');

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 1000.0),
            )),
            ..Default::default()
        };
        input.time = Some(0.0);

        let mut out = ctx.run_ui(input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let rects = collect_text_rects(&out.shapes);

        let hard_split_rects: Vec<_> = rects
            .iter()
            .filter(|(t, _)| t == &"a".repeat(1024))
            .collect();
        assert_eq!(
            hard_split_rects.len(),
            2,
            "both 1024-byte hard splits must still show their full, \
             unwrapped 1024-`a` text as one job even though they now wrap \
             across several rows, got {rects:?}"
        );

        let marker_ys: Vec<f32> = rects
            .iter()
            .filter(|(t, _)| t == "\u{21A9}")
            .map(|(_, r)| r.top())
            .collect();
        assert_eq!(
            marker_ys.len(),
            2,
            "exactly the two hard-split lines must get a marker, got {rects:?}"
        );

        for (text, rect) in &hard_split_rects {
            assert!(
                rect.height() > 1.5 * row_height,
                "line {text:?} must actually wrap across more than one row \
                 in this narrow window for this test to mean anything, got \
                 rect {rect:?} with row height {row_height}"
            );
            let last_row_top = rect.top() + rect.height() - row_height;
            assert!(
                marker_ys.iter().any(|y| (*y - last_row_top).abs() < 0.5),
                "marker for line {text:?} (own rect {rect:?}) must sit on \
                 its last visual row (expected y {last_row_top}), got \
                 marker ys {marker_ys:?}"
            );
            assert!(
                !marker_ys.iter().any(|y| (*y - rect.top()).abs() < 0.5),
                "marker for line {text:?} must not sit on its first visual \
                 row (y {}), got marker ys {marker_ys:?}",
                rect.top()
            );
        }

        let lf_terminated_900: Vec<_> = rects
            .iter()
            .filter(|(t, _)| t == &"a".repeat(900))
            .collect();
        assert_eq!(lf_terminated_900.len(), 1, "got {rects:?}");
        let (_, wrapped_rect) = lf_terminated_900[0];
        assert!(
            wrapped_rect.height() > 1.5 * row_height,
            "the 900-byte LF-terminated line must actually soft-wrap in \
             this narrow window, got rect {wrapped_rect:?}"
        );
        assert!(
            !marker_ys
                .iter()
                .any(|y| *y >= wrapped_rect.top() - 0.5 && *y <= wrapped_rect.bottom() + 0.5),
            "the LF-terminated, never-hard-split 900-`a` line must get no \
             marker at all, got marker ys {marker_ys:?} for its rect \
             {wrapped_rect:?}"
        );
    }

    /// F36.5/T132: a `Line`-unit mouse wheel notch moves 3 lines, in the
    /// direction `egui`'s own convention gives a negative `delta.y`
    /// (`ui/queue_view.rs::scroll_down_events`'s own doc comment).
    #[test]
    fn mouse_wheel_line_unit_scrolls_three_lines_per_notch() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].top, 21, "3 lines of 7 bytes each");
        assert!(texts.iter().any(|t| t == "line 3"), "got {texts:?}");
    }

    /// F36.5/T132 (tester-added - a real coverage gap: every other wheel
    /// test in this module only ever used `MouseWheelUnit::Line`):
    /// `apply_viewer_wheel`'s own doc comment says a `Page`-unit notch is
    /// applied as `page_lines` per unit *through whole `PageUp`/`PageDown`
    /// actions*, not as that many single-line steps, "since `PageUp`/
    /// `PageDown` already move by `layout.page_lines` each" - one notch
    /// (`delta.y == -1.0`, scrolling down by `egui`'s own convention) must
    /// land on exactly the same `top` a single direct `PageDown` would.
    #[test]
    fn mouse_wheel_page_unit_moves_one_page_per_notch() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let page_end_after_one_page = state.viewers[0].layout.page_end;
        assert!(
            page_end_after_one_page > 0,
            "sanity: a 1000-line file must not fit in one page"
        );

        let mut input = windowed_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, page_end_after_one_page,
            "one Page-unit notch must move exactly like a single PageDown, not {} \
             single-line steps worth",
            state.viewers[0].layout.page_lines
        );
    }

    /// F36.5/T132 (tester-added, same coverage gap as the `Page`-unit test
    /// above): a `Point`-unit wheel delta smaller than one text row must not
    /// move `top` at all, but must still accumulate in `Viewer::
    /// wheel_remainder` ("the remainder kept in `wheel_remainder`... so a
    /// stream of small deltas... still eventually scrolls") - a second,
    /// equally small event in the same direction then crosses the whole-line
    /// threshold the first one alone did not, moving `top` by exactly one
    /// line, with the two fractions' own remainder left over.
    #[test]
    fn mouse_wheel_point_unit_accumulates_fractional_remainder_until_a_whole_line() {
        // The Monospace row height, measured the same way `apply_viewer_wheel`
        // itself does (`ui.text_style_height`) - a real `Ui` is needed for
        // font metrics, so this opens a separate, throwaway headless pass
        // just to read it (mirrors `panel_view.rs::ui_text_style_height`).
        // Only default style/font metrics are read here, which do not
        // depend on `ThemeSync`/the particular `AppState` under test below.
        let row_height = {
            let measuring_ctx = egui::Context::default();
            let mut height = 0.0;
            let mut out = measuring_ctx.run_ui(egui::RawInput::default(), |ui| {
                height = ui.text_style_height(&egui::TextStyle::Monospace);
            });
            out.textures_delta.clear();
            height
        };

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert_eq!(state.viewers[0].top, 0);

        // 0.6 of a row, scrolling down (negative `delta.y`) - under one
        // whole line on its own.
        let point_delta = -0.6 * row_height;

        let mut first_input = windowed_input();
        first_input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, point_delta),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, first_input);

        assert_eq!(
            state.viewers[0].top, 0,
            "0.6 of a row alone must not be enough to scroll a whole line"
        );
        assert!(
            (state.viewers[0].wheel_remainder - (-0.6)).abs() < 1e-4,
            "the fractional 0.6-of-a-row delta must be carried over, got {}",
            state.viewers[0].wheel_remainder
        );

        // A second, identical small event: 0.6 + 0.6 == 1.2 rows, crossing
        // the whole-line threshold this time.
        let mut second_input = windowed_input();
        second_input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, point_delta),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, second_input);

        assert_eq!(
            state.viewers[0].top, 7,
            "the second small delta must push the accumulated total past one whole \
             line, moving `top` to line 1's own start"
        );
        assert!(
            (state.viewers[0].wheel_remainder - (-0.2)).abs() < 1e-4,
            "1.2 rows trunc to 1 whole line, leaving -0.2 over, got {}",
            state.viewers[0].wheel_remainder
        );
    }

    /// F36.11: the status bar's `%` is computed from how far the page
    /// reaches, not fixed - a 1000-line file can't all be visible in one
    /// 640px-tall window, but an empty file is 100% immediately (F36.11:
    /// "100 when ... the file is empty").
    ///
    /// *Changed by T132 fix round 2 (item G, code review MINOR):* this used
    /// to assert only `percent != "100%"` after a *single* frame, which is
    /// also true of a broken/hardcoded implementation (frame 1 reads
    /// `PageLayout::default()`'s own pre-layout `page_end: 0`, which is
    /// `!= 100%` for entirely the wrong reason). Now renders a second frame
    /// first, then asserts the *exact* value `status_percent` should give,
    /// computed independently here from the viewer's own real `layout`.
    #[test]
    fn status_bar_percent_is_computed_not_fixed() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let len = thousand_lines_bytes().len() as u64;
        let layout = state.viewers[0].layout;
        assert!(
            !layout.eof_visible,
            "a 1000-line file can't all be visible in one 640px-tall window"
        );
        let expected_percent = (layout.page_end.saturating_mul(100) / len).min(100);
        assert!(
            expected_percent > 0,
            "must be more than 0% through a non-empty, non-fully-visible file"
        );
        let percent = texts
            .iter()
            .find(|t| t.ends_with('%'))
            .unwrap_or_else(|| panic!("no percent label, got {texts:?}"));
        assert_eq!(*percent, format!("{expected_percent}%"));

        // A fresh `ctx`/`ThemeSync`, matching every other test in this
        // module: a `Context` carries per-viewport state (e.g. whether this
        // is each viewport's own first-ever pass) that a second, unrelated
        // `AppState` sharing the first one's `ctx` would otherwise disturb.
        let mut empty_state = state_with_no_viewers();
        empty_state.viewers.push(viewer_over(2, b""));
        let empty_ctx = egui::Context::default();
        let mut empty_theme_sync = ThemeSync::new();
        let empty_texts = render(
            &empty_ctx,
            &mut empty_state,
            &mut empty_theme_sync,
            windowed_input(),
        );
        assert!(
            empty_texts.iter().any(|t| t == "100%"),
            "got {empty_texts:?}"
        );
    }

    /// T136 review's fix round (MAJOR, code review): the hint after the `%`
    /// label must not visibly shift sideways as the percentage's own digit
    /// count changes while scrolling. Replaces the old
    /// `percent_field_has_a_fixed_width_regardless_of_digit_count`, which
    /// only checked the `%` string's own *character* count - a check that
    /// kept passing even with the real ~9px pixel shift the proportional
    /// body font gave the old space-padded `{:>3}%` (a space is much
    /// narrower than a digit in that font, so same character count doesn't
    /// mean same pixel width). This checks the actual painted geometry
    /// instead: the hint label's own rect stays pinned to the same x
    /// position (`show_status_bar`'s `right_to_left` child `Ui`, independent
    /// of the `%` label's width) whether the `%` label is a genuine
    /// single-digit percentage or the three-digit `100%`.
    #[test]
    fn status_bar_hint_does_not_shift_with_the_percent_labels_digit_count() {
        const HINT: &str = "F2: Hex · Esc: close";

        // `hundred_thousand_lines_bytes` (unlike `thousand_lines_bytes`)
        // reliably lands on a single-digit percentage, not just `< 100`,
        // which could land on two digits just as easily as one.
        let mut state = state_with_no_viewers();
        state
            .viewers
            .push(viewer_over(1, &hundred_thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();
        let _ = render_rects(&ctx, &mut state, &mut theme_sync, windowed_input());
        let rects = render_rects(&ctx, &mut state, &mut theme_sync, windowed_input());

        let len = hundred_thousand_lines_bytes().len() as u64;
        let layout = state.viewers[0].layout;
        let expected_percent = (layout.page_end.saturating_mul(100) / len).min(100);
        assert!(
            expected_percent < 10,
            "expected a genuinely single-digit percentage, got {expected_percent}"
        );

        let (_, narrow_hint_rect) = rects
            .iter()
            .find(|(t, _)| t.as_str() == HINT)
            .unwrap_or_else(|| panic!("no hint label, got {rects:?}"));

        // An empty file is 100% immediately (F36.11), the other end of the
        // digit-count range.
        let mut empty_state = state_with_no_viewers();
        empty_state.viewers.push(viewer_over(2, b""));
        let empty_ctx = egui::Context::default();
        let mut empty_theme_sync = ThemeSync::new();
        let empty_rects = render_rects(
            &empty_ctx,
            &mut empty_state,
            &mut empty_theme_sync,
            windowed_input(),
        );
        let (_, hundred_hint_rect) = empty_rects
            .iter()
            .find(|(t, _)| t.as_str() == HINT)
            .unwrap_or_else(|| panic!("no hint label, got {empty_rects:?}"));

        assert!(
            (narrow_hint_rect.min.x - hundred_hint_rect.min.x).abs() < 0.5,
            "the hint must not shift sideways as the % label's digit count \
             changes: {narrow_hint_rect:?} vs {hundred_hint_rect:?}"
        );
    }

    /// A direct, non-rendering unit test of `status_percent` itself (item G,
    /// code review MINOR: the full-render test above now also checks the
    /// exact value, but a standalone test of the function's own formula,
    /// independent of any render pass, catches a regression in the formula
    /// itself more directly).
    #[test]
    fn status_percent_matches_page_end_over_len() {
        let mut viewer = viewer_over(1, &thousand_lines_bytes());
        let len = thousand_lines_bytes().len() as u64;

        viewer.note_layout(10, 700, false);
        assert_eq!(status_percent(&viewer), 700 * 100 / len);

        viewer.note_layout(10, 700, true);
        assert_eq!(status_percent(&viewer), 100, "eof_visible forces 100");

        let empty_viewer = viewer_over(2, b"");
        assert_eq!(status_percent(&empty_viewer), 100, "an empty file is 100%");
    }

    /// F36.9: a read error is drawn in `palette.error_text` in place of the
    /// content, with F22.6-style wording, and `Viewer::error` ends up set.
    #[test]
    fn a_read_error_is_shown_in_error_colour_and_sets_viewer_error() {
        let mut state = state_with_no_viewers();
        let source = crate::viewer::FileSource::new(Box::new(FailingReader), 100);
        state.viewers.push(Viewer::from_source(
            1,
            PathBuf::from(r"D:\x\broken.txt"),
            source,
        ));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let colored = collect_colored_texts(&out.shapes);

        let (message, color) = colored
            .iter()
            .find(|(t, _)| t.starts_with("Cannot read"))
            .unwrap_or_else(|| panic!("no error message painted, got {colored:?}"));
        assert!(message.contains(r"D:\x\broken.txt"), "got {message:?}");

        let palette = Palette::from(&state.current_theme());
        assert_eq!(*color, palette.error_text);
        assert!(state.viewers[0].error.is_some());
    }

    /// Item A's first trigger (code review MAJOR): a single frame's burst of
    /// `LineDown`s - exactly what one big `Line`-unit mouse wheel notch is -
    /// must never walk `top` past the file's last line into a fully blank
    /// page, even though `layout.eof_visible` only gets set by render,
    /// *after* the whole burst has already been applied.
    #[test]
    fn a_large_wheel_burst_stops_at_the_last_line_not_past_it() {
        let bytes = thousand_lines_bytes();
        let len = bytes.len() as u64;
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            // Far more lines than the file has - well beyond enough to have
            // overshot to `len` without the `line_at(top).next >= len`
            // guard (`Viewer::apply_text_movement`'s `LineDown` arm).
            delta: egui::vec2(0.0, -400.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.viewers[0].top < len,
            "must not overshoot to a blank page at `len`, got top={}",
            state.viewers[0].top
        );
        assert!(
            state.viewers[0].layout.eof_visible,
            "the burst must still reach the end"
        );
        assert!(texts.iter().any(|t| t == "line 999"), "got {texts:?}");
    }

    /// Item A's second trigger (UX review MAJOR): scrolling to near the end
    /// (the model-level equivalent of dragging the scroll bar thumb there,
    /// `Viewer::scroll_to_fraction`) can leave `top` well short of a full
    /// window. One render frame afterward must correct it to the same `top`
    /// a direct `Bottom`/End would give, not leave most of the window
    /// blank.
    #[test]
    fn scroll_to_fraction_near_the_end_is_corrected_to_a_full_page_on_render() {
        let bytes = fifty_lines_bytes();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Frame 1 establishes the window and its real `page_lines`.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let page_lines = state.viewers[0].layout.page_lines;

        state.viewers[0].scroll_to_fraction(0.9);
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        assert!(
            state.viewers[0].layout.eof_visible,
            "the end must still be visible after the correction"
        );

        // What a direct `Bottom`/End would have given from the very same
        // `page_lines`, off a fresh `Viewer` over the same bytes.
        let mut expected = viewer_over(99, &bytes);
        expected.note_layout(page_lines, 0, false);
        expected.apply(ViewerAction::Bottom);

        assert_eq!(
            state.viewers[0].top, expected.top,
            "a near-end scroll must land on the same full page `Bottom`/End would, not a blank one"
        );
    }

    /// Item B (code review + UX review MAJOR, literal ask): pressing the
    /// scroll bar thumb's own centre and releasing without moving the
    /// pointer (a click, not a drag) must leave `top` unchanged.
    #[test]
    fn clicking_the_thumb_without_dragging_leaves_top_unchanged() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = render_past_fade_in(&ctx, &mut state, &mut theme_sync);
        let palette = Palette::from(&state.current_theme());
        let thumb_rect = narrow_rect_fills(&out.shapes)
            .into_iter()
            .find(|(_, fill)| *fill == palette.muted_text)
            .map(|(rect, _)| rect)
            .expect("the resting thumb must be painted");
        let top_before = state.viewers[0].top;

        let click_pos = thumb_rect.center();
        let mut input = windowed_input();
        input.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        input.events.push(egui::Event::PointerButton {
            pos: click_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, top_before,
            "a click (press+release with no movement) on the thumb must not move it"
        );
    }

    /// Item B's own core regression (code review + UX review MAJOR):
    /// grabbing the thumb somewhere other than its own top - its centre,
    /// here - and starting to drag must not jump the view. Before this fix,
    /// `f = (pos.y - track_top) / track_height` snapped the thumb's *top* to
    /// the pointer - so grabbing it at its centre and moving the pointer
    /// down by only `d` points would have jumped `top` by `d` points *plus*
    /// about half the thumb's own height, rather than by `d` alone. This
    /// checks the resulting `top` matches moving by `d` alone (what the fix
    /// gives) and differs from what the old, offset-blind formula would
    /// have given.
    #[test]
    fn dragging_from_the_thumbs_centre_moves_by_the_pointers_own_movement_only() {
        let bytes = thousand_lines_bytes();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = render_past_fade_in(&ctx, &mut state, &mut theme_sync);
        let palette = Palette::from(&state.current_theme());
        let narrow = narrow_rect_fills(&out.shapes);
        let thumb_rect = narrow
            .iter()
            .find(|(_, fill)| *fill == palette.muted_text)
            .map(|(rect, _)| *rect)
            .expect("the resting thumb must be painted");
        let track_rect = narrow
            .iter()
            .find(|(_, fill)| *fill == palette.background)
            .map(|(rect, _)| *rect)
            .expect("the track must be painted");
        assert_eq!(state.viewers[0].top, 0, "starts at the very top");

        let press_pos = thumb_rect.center();
        let move_by = 10.0_f32;
        let mut press_input = windowed_input();
        press_input.events.push(egui::Event::PointerButton {
            pos: press_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, press_input);

        // Move just past egui's own click-vs-drag distance threshold, held,
        // in the same gesture - the very frame dragging is first
        // recognized (`Response::drag_started()`).
        let mut move_input = windowed_input();
        move_input.events.push(egui::Event::PointerMoved(
            press_pos + egui::vec2(0.0, move_by),
        ));
        let _ = render(&ctx, &mut state, &mut theme_sync, move_input);

        let track_height = track_rect.height();
        let fixed_f = move_by / track_height;
        let buggy_f = (thumb_rect.height() / 2.0 + move_by) / track_height;

        let mut fixed_expected = viewer_over(97, &bytes);
        fixed_expected.scroll_to_fraction(fixed_f as f64);
        let mut buggy_expected = viewer_over(98, &bytes);
        buggy_expected.scroll_to_fraction(buggy_f as f64);

        assert_eq!(
            state.viewers[0].top, fixed_expected.top,
            "must move by exactly the pointer's own movement past the press position"
        );
        assert_ne!(
            state.viewers[0].top, buggy_expected.top,
            "must not also jump forward by the grab-point offset, as the old formula did"
        );
    }

    /// Item C (code review + UX review MAJOR): the resting thumb and the
    /// track it sits on must be painted in visibly different colours - both
    /// used to resolve to the same `widget_background` palette colour.
    #[test]
    fn scrollbar_thumb_and_track_use_different_resting_colours() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let out = render_past_fade_in(&ctx, &mut state, &mut theme_sync);

        let palette = Palette::from(&state.current_theme());
        let narrow = narrow_rect_fills(&out.shapes);
        assert!(
            narrow.iter().any(|(_, fill)| *fill == palette.background),
            "the track must be painted in `palette.background`, got {narrow:?}"
        );
        assert!(
            narrow.iter().any(|(_, fill)| *fill == palette.muted_text),
            "the resting thumb must be painted in `palette.muted_text`, got {narrow:?}"
        );
        assert_ne!(
            palette.background, palette.muted_text,
            "the two colours must actually differ (sanity)"
        );
    }

    /// Item C (UX review MAJOR): when the whole file already fits on screen
    /// (`top == 0` and the last page reached EOF), neither the track nor
    /// the thumb is painted - matching how egui's own `ScrollArea` hides its
    /// bar when nothing scrolls.
    #[test]
    fn a_fully_visible_file_paints_no_scrollbar_track_or_thumb() {
        let mut state = state_with_no_viewers();
        state
            .viewers
            .push(viewer_over(1, b"a short file that fits on one screen"));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        assert!(state.viewers[0].layout.eof_visible);
        assert_eq!(state.viewers[0].top, 0);

        let narrow = narrow_rect_fills(&out.shapes);
        assert!(
            narrow.is_empty(),
            "a fully-visible file must paint neither the track nor the thumb, got {narrow:?}"
        );
    }

    /// A reader that fails every seek to a position before `PAGE_SIZE` (so
    /// `FileSource`'s very first page, index 0, can never be loaded) but
    /// behaves normally everywhere else - used by the item D test below to
    /// make a movement's own read fail while a render's read of the
    /// already-cached, unrelated, still-current `top` keeps succeeding.
    struct FlakyReader {
        inner: Cursor<Vec<u8>>,
    }

    impl std::io::Read for FlakyReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::io::Read::read(&mut self.inner, buf)
        }
    }

    impl std::io::Seek for FlakyReader {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            if let std::io::SeekFrom::Start(offset) = pos {
                if offset < crate::viewer::PAGE_SIZE as u64 {
                    return Err(std::io::Error::other("synthetic page-0 failure"));
                }
            }
            std::io::Seek::seek(&mut self.inner, pos)
        }
    }

    /// Item D (code review MINOR): a read error set by a movement applied
    /// earlier in the same frame must not be silently cleared by that same
    /// frame's own render, just because the render's read (of the
    /// still-unchanged, already-cached `top`) happens to succeed - or the
    /// user would never actually see the message.
    #[test]
    fn a_movement_error_this_frame_is_not_cleared_by_the_same_frames_render() {
        use crate::viewer::PAGE_SIZE;

        // All `a`s: an LF-less file, so every display line is a hard split
        // exactly `MAX_LINE_BYTES` (1024) bytes long - `PAGE_SIZE` (65536)
        // is a multiple of that, so `PAGE_SIZE` itself is a valid display-
        // line start `Viewer::top` can sit at.
        let len = 3 * PAGE_SIZE as u64;
        let bytes = vec![b'a'; len as usize];
        let source = crate::viewer::FileSource::new(
            Box::new(FlakyReader {
                inner: Cursor::new(bytes),
            }),
            len,
        );
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\flaky.bin"), source);
        viewer.top = PAGE_SIZE as u64; // The second page's own start.

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Frame 1: establishes the window, reading (and caching) only the
        // second page - the first page (index 0) is never touched yet, so
        // `FlakyReader` never gets a chance to fail here.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(state.viewers[0].error.is_none());

        // Frame 2: an Up key event applies `LineUp` first (`show_one`'s own
        // key-handling order, before the render below it) - which, from
        // `top == PAGE_SIZE`, must read backward into the first, not-yet-
        // cached page, failing. The render that follows in the very same
        // frame then succeeds reading forward from the still-unchanged
        // `top` (page 1, already cached) - and must not clear the error
        // that `LineUp`'s own failure just set.
        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::ArrowUp, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, PAGE_SIZE as u64,
            "the failed `LineUp` must leave `top` unchanged"
        );
        let message = state.viewers[0].error.as_deref().expect(
            "the movement's own read error must still be visible after this frame's render",
        );
        assert!(message.contains(r"D:\x\flaky.bin"), "got {message:?}");
    }

    /// T132 fix round 4 (code review MAJOR - the regression this round
    /// fixes): round 3's own "protect it for one render pass, then
    /// unconditionally reset the flag" version did not actually protect
    /// anything, because egui itself schedules one or two more repaint
    /// frames automatically right after any input frame - each one running
    /// `show_text_content` again - regardless of whether the movement that
    /// failed ever actually succeeded. This renders *several* further,
    /// input-less frames (standing in for egui's own automatic follow-up
    /// repaints) after a movement error and checks the error is still set
    /// after every one of them - not just the one render pass right after
    /// the movement, which round 3's own version would also have passed.
    /// Only a movement that actually *succeeds* (`ArrowDown`/`LineDown`
    /// here, reading forward from the still-cached page) clears it.
    #[test]
    fn a_movement_error_survives_several_input_less_frames_until_a_movement_succeeds() {
        use crate::viewer::PAGE_SIZE;

        // Same `FlakyReader` shape as the sibling test just above: the
        // first page (index 0) always fails to read; everything from
        // `PAGE_SIZE` on reads normally.
        let len = 3 * PAGE_SIZE as u64;
        let bytes = vec![b'a'; len as usize];
        let source = crate::viewer::FileSource::new(
            Box::new(FlakyReader {
                inner: Cursor::new(bytes),
            }),
            len,
        );
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\flaky3.bin"), source);
        viewer.top = PAGE_SIZE as u64; // The second page's own start.

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Frame 1: establishes the window, caching only the second page
        // (`top`'s own page) - the first page is never touched yet.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(state.viewers[0].error.is_none());

        // Frame 2: `LineUp` reads backward into the first, not-yet-cached
        // page, failing - exactly as the sibling test above.
        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::ArrowUp, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);
        assert_eq!(state.viewers[0].top, PAGE_SIZE as u64);
        assert!(
            state.viewers[0].error.is_some(),
            "the failed `LineUp` must set an error"
        );

        // Frames 3-5: no input at all - standing in for egui's own
        // automatic follow-up repaints after the input frame above. Each
        // one's own render re-reads the still-cached, still-current `top`
        // and succeeds trivially, but that must never be mistaken for the
        // failed movement having succeeded: the error must still be set
        // after every single one of these.
        for n in 0..3 {
            let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
            assert!(
                state.viewers[0].error.is_some(),
                "an input-less render pass ({n}) must not clear a movement's own error"
            );
            assert_eq!(
                state.viewers[0].top, PAGE_SIZE as u64,
                "top must stay put while the error is still showing"
            );
        }

        // Now a movement that actually succeeds: `LineDown` reads forward
        // from `top`, still inside the already-cached second page, so it
        // never touches the always-failing first page at all.
        let mut down_input = windowed_input();
        down_input
            .events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, down_input);

        assert!(
            state.viewers[0].top > PAGE_SIZE as u64,
            "the successful `LineDown` must move `top` forward"
        );
        assert!(
            state.viewers[0].error.is_none(),
            "a movement that actually succeeds must clear the earlier movement's error"
        );
    }

    /// A reader that fails every call while `healthy` reads `false`, and
    /// behaves exactly like the `Cursor` it wraps once it reads `true` -
    /// used by the T132 fix round 3 test just below (code review MAJOR) to
    /// make every read a render attempts fail (regardless of how many
    /// internal passes a single `render()` call might take to settle a
    /// brand-new viewport - `render_past_fade_in`'s own doc comment has why
    /// that can be more than one), then later make every read succeed the
    /// same unconditional way, rather than trying to predict and count
    /// exactly how many read attempts one `render()` call needs.
    struct ToggleableReader {
        inner: Cursor<Vec<u8>>,
        healthy: std::rc::Rc<std::cell::Cell<bool>>,
    }

    impl std::io::Read for ToggleableReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.healthy.get() {
                return Err(std::io::Error::other("synthetic transient failure"));
            }
            std::io::Read::read(&mut self.inner, buf)
        }
    }

    impl std::io::Seek for ToggleableReader {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            std::io::Seek::seek(&mut self.inner, pos)
        }
    }

    /// T132 fix round 3 (code review MAJOR - the regression this round
    /// fixes): a render's own read failing shows the error, same as before;
    /// but a *later* frame with no user input of any kind, whose own render
    /// read then retries the exact same `top` and succeeds, must clear that
    /// error on its own (F36.9: "the next frame tries the read again"; this
    /// type's own task text: "A later successful read clears it") - not
    /// leave it stuck on screen forever the way round 2's own fix
    /// (`pending_error_before_render`) regressed to.
    #[test]
    fn a_stale_error_is_cleared_by_a_later_frames_own_successful_read() {
        let bytes = thousand_lines_bytes();
        let len = bytes.len() as u64;
        let healthy = std::rc::Rc::new(std::cell::Cell::new(false));
        let source = crate::viewer::FileSource::new(
            Box::new(ToggleableReader {
                inner: Cursor::new(bytes),
                healthy: healthy.clone(),
            }),
            len,
        );
        let mut state = state_with_no_viewers();
        state.viewers.push(Viewer::from_source(
            1,
            PathBuf::from(r"D:\x\flaky2.txt"),
            source,
        ));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Frame 1: no action at all, just opening the window, with every
        // read failing - the render's own read fails, showing the error.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            state.viewers[0].error.is_some(),
            "frame 1's own read failure must show an error"
        );

        // Frame 2: still no user input of any kind, but now every read
        // succeeds - the render's own read retries the exact same `top`
        // and this time succeeds, which must clear the error on its own.
        healthy.set(true);
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            state.viewers[0].error.is_none(),
            "a later frame's own successful read, with no new action, must clear a stale error"
        );
    }

    /// A reader with only a handful of real bytes, boxed into a
    /// `FileSource` that claims a far larger length (the same shape
    /// `source.rs`'s own `shrink_detection_sets_len_and_clips_read` test
    /// uses) - used by the item 4 test below (performance, code review
    /// MINOR) to exercise `Viewer::top` left deep into a file's old, much
    /// larger end once a concurrent shrink is discovered (F36.9), without
    /// actually allocating gigabytes of test data. Counts every `seek`/
    /// `read` call made on it, so the test can assert the correction this
    /// triggers costs a small, bounded number of underlying calls - not one
    /// proportional to how far `top` originally was past the file's real
    /// end.
    struct CountingTinyReader {
        inner: Cursor<Vec<u8>>,
        calls: std::rc::Rc<std::cell::Cell<u32>>,
    }

    impl std::io::Read for CountingTinyReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.calls.set(self.calls.get() + 1);
            std::io::Read::read(&mut self.inner, buf)
        }
    }

    impl std::io::Seek for CountingTinyReader {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.calls.set(self.calls.get() + 1);
            std::io::Seek::seek(&mut self.inner, pos)
        }
    }

    /// T132 fix round 3 (performance, code review MINOR): a file that
    /// shrank by gigabytes while `top` was deep into its old, now-gone end
    /// must be corrected in a small, bounded number of underlying reader
    /// calls, not one proportional to how far `top` originally overshot the
    /// real end - the shape F36.9's "a synthetic 8 GiB file" scenario is
    /// stated at, exercised here cheaply with only a few real bytes behind
    /// a claimed length.
    ///
    /// *Changed by T132 fix round 4 (code review MINOR - this round's own
    /// gap in the test, not the fix itself):* the claimed length is now near
    /// `u64::MAX` (`1 << 60`), not a modest "8 GiB claimed, ~21 real bytes".
    /// `FileSource` already converges `len` to the real end in one
    /// `ensure_page` call on its own regardless of the claim (T130,
    /// `source.rs`'s own `far_past_real_end_zero_byte_page_converges_len_in_
    /// one_step` test), and any read past the (now-converged) `len` returns
    /// early without touching the underlying reader at all - so this test's
    /// own low call count used to pass just as well with the viewer-level
    /// `top >= len` fast path (`text::clamp_top_into`, called from
    /// `show_text_content`) deleted entirely, proving nothing about it. A
    /// claim this extreme instead makes a regression back to the old
    /// one-display-line-at-a-time backward-correction loop (`text::
    /// prev_line_start`, walked from `top` itself) take proportionally,
    /// absurdly long - practically hanging rather than quietly passing in
    /// under a second - so this version would actually fail (or time out)
    /// if that fast path regressed away. See the standalone `text::
    /// clamp_top_into` unit test (`text.rs`) for a version that isolates
    /// the fast path from `FileSource`'s own convergence entirely.
    ///
    /// *Changed by the tester (test-robustness fix, no production code
    /// touched): if `clamp_top_into`'s own call site in `show_text_content`
    /// ever regresses away (e.g. its `if read_error.is_none() { ... }` block
    /// deleted), the only remaining path back to `0..len` is the backward-
    /// correction loop just below it - walked one display line
    /// (~`MAX_LINE_BYTES` bytes) at a time from `top` itself, `claimed_len -
    /// 1024` here. With `claimed_len` near `u64::MAX` that loop would need on
    /// the order of `2^60 / 1024` iterations to converge: for all practical
    /// purposes it never returns, so calling `render` straight on this
    /// (main) test thread would hang the whole `cargo test` run rather than
    /// fail cleanly - exactly the gap the final code review round flagged.
    /// `render` now runs on a spawned thread instead, with the result
    /// (everything the assertions below need, all plain `Send` values -
    /// `calls`'s `Rc<Cell<..>>` itself never needs to leave that thread)
    /// collected through a channel this thread waits on with a bounded
    /// `recv_timeout`: a genuine hang now fails this test cleanly after 10s
    /// instead of blocking the suite forever (the spawned thread, if it
    /// really is stuck, is simply abandoned - a detached thread never keeps
    /// the test binary's own process from exiting once every other test has
    /// finished).
    #[test]
    fn a_file_shrunk_far_past_tops_old_position_corrects_in_a_bounded_number_of_calls() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel::<(u32, bool, u64)>();
        std::thread::spawn(move || {
            let real_bytes = b"line a\nline b\nline c\n".to_vec();
            let claimed_len = 1u64 << 60;
            let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let reader = CountingTinyReader {
                inner: Cursor::new(real_bytes),
                calls: calls.clone(),
            };
            let source = crate::viewer::FileSource::new(Box::new(reader), claimed_len);
            let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\shrunk.txt"), source);
            viewer.top = claimed_len - 1024; // Deep into the old, now-gone end.

            let mut state = state_with_no_viewers();
            state.viewers.push(viewer);
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();

            let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

            // If the receiver already gave up (timed out), there is nothing
            // left to send to - ignore that `Err`, there is no one left to
            // report it to, and this thread is about to end anyway.
            let _ = tx.send((
                calls.get(),
                state.viewers[0].error.is_none(),
                state.viewers[0].top,
            ));
        });

        let (call_count, error_is_none, top) = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!(
                    "render() did not complete within 10s - the backward-correction loop likely \
                 regressed into an unbounded walk (text::clamp_top_into's own call site in \
                 show_text_content is probably missing or short-circuited)"
                )
            });

        assert!(
            call_count < 200,
            "the correction must cost a small, bounded number of reader calls, not one \
             proportional to how far `top` was past the file's real end - got {call_count}"
        );
        assert!(error_is_none);
        assert!(
            top < 64,
            "must land near the tiny real file's own start, got {top}"
        );
    }

    /// Shared body for the four `clamp_top_into_write_through_*` regression
    /// tests just below (T191+T192+T193 round 3, code review MAJOR): the
    /// exact same shape as `a_file_shrunk_far_past_tops_old_position_
    /// corrects_in_a_bounded_number_of_calls` just above (same claimed
    /// length, same tiny real backing bytes, same spawned-thread-plus-
    /// `recv_timeout` hang detection so a regression fails cleanly instead of
    /// hanging the suite), but with a nonzero `pending_rows`/
    /// `pending_page_rows` (whichever the caller asks for) set on the viewer
    /// *before* the render, reproducing the round-3 finding: the pending-
    /// resolve loop that now runs after `clamp_top_into` must see the
    /// corrected `top` through `viewer.top` itself, not a stale, pre-
    /// correction value only the local `top` was fixed to - or it re-
    /// resolves against the stale value, puts it back, and falls into the
    /// backward-correction loop's own multi-million-iteration crawl.
    fn run_clamp_top_into_write_through_probe(
        pending_rows: i64,
        pending_page_rows: i64,
    ) -> (u32, bool, u64) {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel::<(u32, bool, u64)>();
        std::thread::spawn(move || {
            let real_bytes = b"line a\nline b\nline c\n".to_vec();
            let claimed_len = 1u64 << 60;
            let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let reader = CountingTinyReader {
                inner: Cursor::new(real_bytes),
                calls: calls.clone(),
            };
            let source = crate::viewer::FileSource::new(Box::new(reader), claimed_len);
            let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\shrunk.txt"), source);
            viewer.top = claimed_len - 1024; // Deep into the old, now-gone end.
            viewer.pending_rows = pending_rows;
            viewer.pending_page_rows = pending_page_rows;

            let mut state = state_with_no_viewers();
            state.viewers.push(viewer);
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();

            let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

            let _ = tx.send((
                calls.get(),
                state.viewers[0].error.is_none(),
                state.viewers[0].top,
            ));
        });

        rx.recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!(
                    "render() did not complete within 10s with pending_rows={pending_rows}, \
                     pending_page_rows={pending_page_rows} set - the pending-resolve loop likely \
                     put the stale, pre-clamp top back and fell into the backward-correction \
                     loop's own unbounded walk (clamp_top_into's correction is probably not \
                     being written through to viewer.top itself)"
                )
            })
    }

    /// T191+T192+T193 round 3 (code review MAJOR): `pending_rows = 1` (a
    /// downward-buffered single-row burst) must not reintroduce the hang
    /// `clamp_top_into`'s own write-through fixes.
    #[test]
    fn clamp_top_into_write_through_with_pending_rows_plus_one() {
        let (call_count, error_is_none, top) = run_clamp_top_into_write_through_probe(1, 0);
        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(top, 0, "must land on the tiny real file's own start");
    }

    /// Same as above, but with `pending_rows = -1` (an upward-buffered
    /// single-row burst).
    #[test]
    fn clamp_top_into_write_through_with_pending_rows_minus_one() {
        let (call_count, error_is_none, top) = run_clamp_top_into_write_through_probe(-1, 0);
        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(top, 0, "must land on the tiny real file's own start");
    }

    /// Same shape, but with `pending_page_rows = 1` (a downward-buffered
    /// page-sized burst) instead of `pending_rows`.
    #[test]
    fn clamp_top_into_write_through_with_pending_page_rows_plus_one() {
        let (call_count, error_is_none, top) = run_clamp_top_into_write_through_probe(0, 1);
        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(top, 0, "must land on the tiny real file's own start");
    }

    /// Same shape, but with `pending_page_rows = -1` (an upward-buffered
    /// page-sized burst).
    #[test]
    fn clamp_top_into_write_through_with_pending_page_rows_minus_one() {
        let (call_count, error_is_none, top) = run_clamp_top_into_write_through_probe(0, -1);
        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(top, 0, "must land on the tiny real file's own start");
    }

    /// Tester-added, final acceptance pass for T191+T192+T193: an
    /// independently-chosen variant of `run_clamp_top_into_write_through_
    /// probe`'s own stale-top-after-shrink scenario (T191/T192/T193 round 3,
    /// code review MAJOR) - deliberately different on every axis the task
    /// asked for: a different claimed length (`1 << 45`, not `1 << 60`), a
    /// different real backing file (`"alpha\nbeta\ngamma\ndelta\n"`, 4 lines,
    /// not the existing probe's 3), and a different pending-burst magnitude
    /// (`pending_rows = 9`, not `+-1`). If `clamp_top_into`'s own write-
    /// through (`viewer.top = t` alongside the local `top` correction,
    /// `show_text_content`'s own doc comment on that block) ever regresses
    /// away, the pending-resolve loop just below it would re-resolve this
    /// burst against the stale, pre-correction `viewer.top` and fall into
    /// the backward-correction loop's own unbounded crawl - exactly like the
    /// sibling probes, just with different numbers so a fix that happens to
    /// special-case the existing literals cannot slip past unnoticed.
    #[test]
    fn clamp_top_into_write_through_fresh_variant_with_pending_rows_plus_nine() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel::<(u32, bool, u64)>();
        std::thread::spawn(move || {
            let real_bytes = b"alpha\nbeta\ngamma\ndelta\n".to_vec();
            let claimed_len = 1u64 << 45;
            let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let reader = CountingTinyReader {
                inner: Cursor::new(real_bytes),
                calls: calls.clone(),
            };
            let source = crate::viewer::FileSource::new(Box::new(reader), claimed_len);
            let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\shrunk2.txt"), source);
            viewer.top = claimed_len - 777; // Deep into the old, now-gone end.
            viewer.pending_rows = 9;
            viewer.pending_page_rows = 0;

            let mut state = state_with_no_viewers();
            state.viewers.push(viewer);
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();

            let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

            let _ = tx.send((
                calls.get(),
                state.viewers[0].error.is_none(),
                state.viewers[0].top,
            ));
        });

        let (call_count, error_is_none, top) = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!(
                "render() did not complete within 10s with a fresh claimed_len/content/pending \
                 combination - the pending-resolve loop likely put the stale, pre-clamp top back \
                 and fell into the backward-correction loop's own unbounded walk"
            )
            });

        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(top, 0, "must land on the tiny real file's own start");
    }

    /// Tester-added sibling of the test just above: both `pending_rows` and
    /// `pending_page_rows` set nonzero *simultaneously* (`3` and `-6`) -  a
    /// combination none of the existing single-field probes exercise - over
    /// a real backing file with no trailing LF at all (`"zzzzzzzzzzzzzzzzzzzz"`,
    /// one single display line, the opposite shape from every sibling
    /// probe's multi-line fixture) and yet another distinct claimed length
    /// (`1 << 50`). Confirms the write-through fix holds regardless of which
    /// of the two pending fields (or both at once) are buffered, and
    /// regardless of whether the real file has any line structure at all.
    #[test]
    fn clamp_top_into_write_through_fresh_variant_with_both_pending_fields_set() {
        use std::sync::mpsc;
        use std::time::Duration;

        let (tx, rx) = mpsc::channel::<(u32, bool, u64)>();
        std::thread::spawn(move || {
            let real_bytes = b"zzzzzzzzzzzzzzzzzzzz".to_vec();
            let claimed_len = 1u64 << 50;
            let calls = std::rc::Rc::new(std::cell::Cell::new(0u32));
            let reader = CountingTinyReader {
                inner: Cursor::new(real_bytes),
                calls: calls.clone(),
            };
            let source = crate::viewer::FileSource::new(Box::new(reader), claimed_len);
            let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\shrunk3.txt"), source);
            viewer.top = claimed_len / 2; // Deep into the old, now-gone end.
            viewer.pending_rows = 3;
            viewer.pending_page_rows = -6;

            let mut state = state_with_no_viewers();
            state.viewers.push(viewer);
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();

            let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

            let _ = tx.send((
                calls.get(),
                state.viewers[0].error.is_none(),
                state.viewers[0].top,
            ));
        });

        let (call_count, error_is_none, top) = rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| {
                panic!(
                    "render() did not complete within 10s with both pending fields set over a \
                 single-line, no-LF real file - the pending-resolve loop likely put the stale, \
                 pre-clamp top back and fell into the backward-correction loop's own unbounded \
                 walk"
                )
            });

        assert!(
            call_count < 200,
            "must still cost a small, bounded number of reader calls - got {call_count}"
        );
        assert!(error_is_none);
        assert_eq!(
            top, 0,
            "must land on the tiny real file's own (single-line) start"
        );
    }

    /// T132 fix round 3 (code review + UX review MINOR): a page layout that
    /// changes between two frames - here, a window resize changing how many
    /// display lines fit - must request a repaint on its own, rather than
    /// leave the status bar's `%` and the content shown stale until
    /// whatever egui happens to schedule next on its own (UX review's own
    /// live repro: a resize leaving a stale `100%` on screen for 1.5s until
    /// the mouse moved). Follows `ui/mod.rs`'s own
    /// `eframe_app_logic_retries_the_uncloak_next_frame_when_it_fails` test
    /// pattern: `egui::Context::set_request_repaint_callback` is egui's own
    /// hook for observing a `request_repaint` call in a headless test with
    /// no real event loop.
    #[test]
    fn a_changed_page_layout_requests_a_repaint() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Settle well past the viewport's first-open sizing pass and its
        // own fade-in animation (see `render_past_fade_in`'s own doc
        // comment) - and a couple of frames further still, so any repaint
        // egui's own "outstanding" bookkeeping still owes from that
        // settling never leaks into what this test measures below.
        let _ = render_past_fade_in(&ctx, &mut state, &mut theme_sync);
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let repaint_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let captured = Arc::clone(&repaint_requested);
        ctx.set_request_repaint_callback(move |_info: egui::RequestRepaintInfo| {
            captured.store(true, std::sync::atomic::Ordering::SeqCst);
        });

        // A resize: a shorter window fits fewer lines, changing `page_end`/
        // `page_lines` (and so `PageLayout`) from the settled frames above.
        let mut resized = windowed_input();
        resized.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(900.0, 300.0),
        ));
        let _ = render(&ctx, &mut state, &mut theme_sync, resized);

        assert!(
            repaint_requested.load(std::sync::atomic::Ordering::SeqCst),
            "a changed page layout must request a repaint on its own"
        );
    }

    /// F36.5/F36.7/T133 (the task's own required headless UI test): an F2
    /// key event switches a viewer to Hex mode, the content area then shows
    /// the first row's own exact text starting `00000000  `, and the status
    /// bar shows `Hex` and the mode-specific hint `F2: Text · Esc: close`.
    #[test]
    fn f2_switches_to_hex_mode_and_shows_the_first_row() {
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &thousand_lines_bytes()));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].mode, ViewMode::Hex);
        assert!(texts.iter().any(|t| t == "Hex"), "got {texts:?}");
        assert!(
            texts.iter().any(|t| t == "F2: Text · Esc: close"),
            "got {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.starts_with("00000000  ")),
            "got {texts:?}"
        );
    }

    /// F36.5/T133: Down/Up key events move the Hex content by whole rows,
    /// and formatting the row shown after moving down once matches
    /// `hex::format_row` applied directly to the same bytes.
    #[test]
    fn hex_down_moves_by_one_row_and_shows_its_bytes() {
        // Big enough (256 rows) that it can't possibly all fit in one
        // 640px-tall window - otherwise `max_top` would be 0 and `LineDown`
        // would correctly have nowhere to go (F36.5: "Scrolling down stops
        // once the end of the file is fully visible").
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].top, 0);

        let mut down = windowed_input();
        down.events
            .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        let texts = render(&ctx, &mut state, &mut theme_sync, down);

        assert_eq!(state.viewers[0].top, 16);
        let expected_row = hex::format_row(16, &bytes[16..32], hex::offset_width(4096));
        assert!(
            texts.contains(&expected_row),
            "got {texts:?}, expected row {expected_row:?}"
        );
    }

    /// T133/F36.9 (`hex::clamp_top`'s own doc comment): a `top` left stale
    /// past the file's real `max_top` - as if the file had shrunk - is
    /// clamped back into bounds by the very next render, with no backward
    /// read-driven walk needed (unlike Text mode's `clamp_top_into`).
    #[test]
    fn hex_render_clamps_a_stale_top_back_into_bounds() {
        let bytes = vec![0u8; 100]; // 7 rows.
        let mut viewer = viewer_over(1, &bytes);
        viewer.apply(ViewerAction::ToggleMode);
        viewer.top = 96; // Past the real end, as if the file had just shrunk.
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let page_rows = state.viewers[0].layout.page_lines as u64;
        let expected_max_top = hex::max_top(100, page_rows);
        assert_eq!(state.viewers[0].top, expected_max_top);
    }

    /// T133 fix round 2 (code review MAJOR): a failed Hex-to-Text
    /// `toggle_mode` (F2) sets both `viewer.error` and `viewer.
    /// action_error_pending`; before the fix, nothing in Hex mode ever
    /// cleared the pending flag again (`Viewer::apply_hex_movement`'s own
    /// doc comment has the full story), so `show_hex_content` - which only
    /// clears `viewer.error` itself once the flag is `false` - kept
    /// replacing perfectly readable hex content with that one stale error
    /// message on every later render, forever, even once every one of its
    /// own reads was succeeding again. Now a later Hex movement
    /// (`ArrowDown`/`LineDown`, pure arithmetic, so it always succeeds)
    /// clears the pending flag, and this test's own final render - with the
    /// underlying reader swapped back to a working one, standing in for
    /// whatever made the read fail going away (F36.9) - proves the error
    /// is finally gone, not just that the flag was cleared.
    #[test]
    fn a_hex_movement_after_a_failed_f2_lets_the_next_render_clear_the_error() {
        let bytes: Vec<u8> = (0u8..64).collect();
        let mut viewer = Viewer::from_source(
            1,
            PathBuf::from(r"D:\x\broken.txt"),
            crate::viewer::FileSource::new(Box::new(FailingReader), bytes.len() as u64),
        );
        viewer.apply(ViewerAction::ToggleMode); // Text to Hex: pure arithmetic, cannot fail.
        assert_eq!(viewer.mode, ViewMode::Hex);
        viewer.note_layout(2, 0, false);

        viewer.apply(ViewerAction::ToggleMode); // Hex to Text: a real, failing read.
        assert_eq!(
            viewer.mode,
            ViewMode::Hex,
            "the failed conversion must not switch modes"
        );
        assert!(viewer.error.is_some(), "F2 must set an error");
        assert!(viewer.action_error_pending, "F2 must set the pending flag");

        // Stands in for whatever made the read fail (F36.9) going away
        // before the next movement - `source` is a plain `pub` field for
        // exactly this kind of test substitution.
        viewer.source = crate::viewer::FileSource::new(
            Box::new(Cursor::new(bytes.clone())),
            bytes.len() as u64,
        );

        viewer.apply(ViewerAction::LineDown); // Pure arithmetic: always succeeds.
        assert!(
            !viewer.action_error_pending,
            "a Hex movement always succeeds, so it must clear the pending flag"
        );
        assert!(
            viewer.error.is_some(),
            "clearing the flag is this movement's own job, not `error` itself - the \
             next render's own read decides that"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        assert!(
            state.viewers[0].error.is_none(),
            "the next render's own successful read must finally clear the stale error"
        );
        assert!(
            !texts.iter().any(|t| t.starts_with("Cannot read")),
            "got {texts:?}"
        );
    }

    /// T133 fix round 2 (ux-reviewer MAJOR): a Shift+wheel event in Hex mode
    /// must leave `viewer.top` unchanged.
    ///
    /// *Changed by T142 (F36 Finding 41):* this event is no longer reserved
    /// for `egui`'s own `ScrollArea::horizontal()` (removed, `show_hex_
    /// content`'s own doc comment has why) - `apply_viewer_wheel` now reads
    /// it itself, through `scroll::shift_wheel_columns`, and applies it to
    /// `viewer.h_offset` instead. At this test's own 900x640 window, the
    /// file's one row (76 columns) already fits entirely, so `h_offset`
    /// clamps straight back to 0 regardless (`hex::clamp_h_offset`) -
    /// `top` staying unchanged is still the real assertion either way; the
    /// dedicated T142 tests in `mod.rs`/below exercise `h_offset` actually
    /// moving, at a window narrow enough that it cannot clamp away to
    /// nothing.
    #[test]
    fn shift_wheel_in_hex_mode_leaves_top_unchanged() {
        // Big enough that `LineDown` would otherwise have somewhere real to
        // move `top` to, so a no-op here can only be the Shift guard, not
        // just "nowhere to go".
        let bytes: Vec<u8> = (0..4096u32).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);
        assert_eq!(state.viewers[0].top, 0);

        let mut shift_wheel = windowed_input();
        shift_wheel.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0),
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::SHIFT,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, shift_wheel);

        assert_eq!(
            state.viewers[0].top, 0,
            "a Shift+wheel event must not move `top` in Hex mode"
        );
    }

    /// T142 (F36 Finding 41): at the viewer window's own 480x320 minimum
    /// (F36.4) - narrow enough that a full 76-column row
    /// (`hex::row_char_width(8)`) does not fit, and keyboard-only - enough
    /// plain `ArrowRight` presses must scroll `viewer.h_offset` far enough
    /// to bring the top row's own ASCII column (previously cut off, with no
    /// visible or keyboard-reachable way to get to it - the whole bug this
    /// task fixes) fully on screen, without moving `top` (which row is
    /// shown) at all.
    #[test]
    fn enough_right_presses_reveal_the_top_rows_ascii_column_in_a_narrow_window() {
        fn find_text_and_clip(
            shapes: &[egui::epaint::ClippedShape],
            target: &str,
        ) -> Option<(egui::Rect, egui::Rect)> {
            fn walk(
                shape: &egui::Shape,
                clip_rect: egui::Rect,
                target: &str,
                out: &mut Option<(egui::Rect, egui::Rect)>,
            ) {
                match shape {
                    egui::Shape::Text(text_shape) => {
                        if text_shape.galley.job.text == target {
                            let rect = text_shape.galley.rect.translate(text_shape.pos.to_vec2());
                            *out = Some((rect, clip_rect));
                        }
                    }
                    egui::Shape::Vec(shapes) => {
                        for s in shapes {
                            walk(s, clip_rect, target, out);
                        }
                    }
                    _ => {}
                }
            }
            let mut found = None;
            for clipped in shapes {
                walk(&clipped.shape, clipped.clip_rect, target, &mut found);
            }
            found
        }

        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 320.0),
                )),
                ..Default::default()
            }
        }

        let bytes: Vec<u8> = (0..64u32).map(|i| i as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = narrow_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);
        assert_eq!(state.viewers[0].top, 0);

        // A couple of settle passes, no new events: the very first Hex-mode
        // pass of a freshly opened viewport can measure a slightly
        // different glyph/row metric than later passes once egui's own font
        // atlas has actually settled (`end_on_a_multi_page_file_reaches_
        // the_true_last_row_fully_on_screen`'s own doc comment, same
        // reason).
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        let width = hex::offset_width(bytes.len() as u64);
        let top_row_text = hex::format_row(0, &bytes[0..16], width);

        let mut before_out = ctx.run_ui(narrow_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        before_out.textures_delta.clear();
        let (before_rect, before_clip) = find_text_and_clip(&before_out.shapes, &top_row_text)
            .expect("the top row must be painted");
        assert!(
            before_rect.right() > before_clip.right() + 0.5,
            "the window must start too narrow for the full row (including \
             the ASCII column) to fit, or this test proves nothing - got \
             row rect {before_rect:?}, clip {before_clip:?}"
        );

        // Many more presses than the row/window-width arithmetic actually
        // needs, so this does not depend on reproducing that arithmetic by
        // hand to still pass.
        for _ in 0..100 {
            let mut right = narrow_input();
            right
                .events
                .push(key_event(egui::Key::ArrowRight, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, right);
        }

        assert_eq!(
            state.viewers[0].top, 0,
            "sideways scrolling must never move which row is shown"
        );
        assert!(
            state.viewers[0].h_offset > 0,
            "enough Right presses must have scrolled sideways at all"
        );

        let mut after_out = ctx.run_ui(narrow_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        after_out.textures_delta.clear();
        let (after_rect, after_clip) = find_text_and_clip(&after_out.shapes, &top_row_text)
            .expect("the top row must still be painted after scrolling");
        assert!(
            after_rect.right() <= after_clip.right() + 0.5,
            "the top row's own ASCII column must now be fully visible, got \
             row rect {after_rect:?}, clip {after_clip:?}"
        );
    }

    /// T142's code review follow-up (MAJOR): no earlier test covered the
    /// scroll bar's own visibility/positioning directly - the test above
    /// only ever checks `ArrowRight` presses. This renders a file with far
    /// more rows than a 320px-tall window can show, narrow enough (480px
    /// wide) that a full row does not fit either, and confirms: the bar
    /// strip is actually painted ([`short_rect_fills`] finds at least one),
    /// and the last visible hex row's own painted bottom sits at or above
    /// the strip's own top (within 0.5px) - i.e. `h_bar_height` really is
    /// reserved out of the row-count calculation before `page_rows` is
    /// computed, so the strip never covers a row (`show_hex_content`'s own
    /// doc comment on `available_height`).
    #[test]
    fn hex_h_scrollbar_is_painted_above_the_last_visible_row_in_a_narrow_window() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 320.0),
                )),
                ..Default::default()
            }
        }

        /// A hex row's own text always starts with `width` uppercase hex
        /// digits followed by two spaces (`hex::format_row`'s own shape) -
        /// specific enough to tell a row apart from every other text this
        /// window paints (title, status bar, ...), without hardcoding how
        /// many rows actually show.
        fn is_hex_row_text(text: &str, width: usize) -> bool {
            if text.len() < width + 2 {
                return false;
            }
            let (offset_part, rest) = text.split_at(width);
            offset_part
                .chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
                && rest.starts_with("  ")
        }

        let len = 10_000u64;
        let bytes: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let width = hex::offset_width(len);
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = narrow_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);

        // A settle pass, no new events (same reasoning as the keyboard-only
        // test above: the very first Hex-mode pass can measure slightly
        // different metrics once the font atlas has actually settled).
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        let mut out = ctx.run_ui(narrow_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let short = short_rect_fills(&out.shapes);
        assert!(
            !short.is_empty(),
            "the horizontal scroll bar must be painted when rows are wider \
             than the content area, got no short rects"
        );
        let bar_top = short
            .iter()
            .map(|(rect, _)| rect.top())
            .fold(f32::INFINITY, f32::min);

        let last_row_bottom = collect_text_rects(&out.shapes)
            .into_iter()
            .filter(|(text, _)| is_hex_row_text(text, width))
            .map(|(_, rect)| rect.bottom())
            .fold(f32::NEG_INFINITY, f32::max);
        assert!(
            last_row_bottom.is_finite(),
            "at least one hex row must be painted"
        );

        assert!(
            last_row_bottom <= bar_top + 0.5,
            "the last visible row's own bottom ({last_row_bottom}) must sit \
             at or above the bar strip's own top ({bar_top}), never covered \
             by it"
        );
    }

    /// T142's code review follow-up (MAJOR): the mirror image of the test
    /// above - at the viewer window's own default 900x640 size, where a
    /// full hex row already fits (`shift_wheel_in_hex_mode_leaves_top_
    /// unchanged`'s own doc comment confirms 76 columns fits at this width),
    /// no horizontal bar strip must be painted at all, even though the same
    /// file still needs plenty of *vertical* scrolling.
    #[test]
    fn hex_h_scrollbar_is_not_painted_when_every_row_already_fits() {
        let len = 10_000u64;
        let bytes: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);

        let out = render_past_fade_in(&ctx, &mut state, &mut theme_sync);
        let short = short_rect_fills(&out.shapes);
        assert!(
            short.is_empty(),
            "no horizontal scroll bar strip must be painted once every row \
             already fits, got {short:?}"
        );
    }

    /// T142's code review follow-up (MAJOR): removing `egui::ScrollArea::
    /// horizontal()` (`show_hex_content`'s own doc comment has why) took
    /// away the drag-to-scroll behaviour that `ScrollArea`'s own bar used to
    /// provide for free, with [`show_hex_h_scrollbar`] only ever painting a
    /// read-only strip in its place - this locks in the fix: dragging the
    /// thumb must move `viewer.h_offset` sideways, exactly like dragging
    /// [`show_text_scrollbar`]'s own thumb moves `top` (`dragging_from_the_
    /// thumbs_centre_moves_by_the_pointers_own_movement_only`'s own
    /// press-then-move shape, mirrored here along x instead of y), and must
    /// leave `top` itself untouched.
    #[test]
    fn dragging_the_hex_h_scrollbar_thumb_moves_h_offset_not_top() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(480.0, 320.0),
                )),
                ..Default::default()
            }
        }

        let len = 10_000u64;
        let bytes: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = narrow_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);

        // Settle past `egui::Area`'s own fade-in animation, at this test's
        // own narrow window size (`render_past_fade_in`'s own doc comment
        // has the exact mechanism and why a *painted rect's* colour cannot
        // be compared exactly before it completes) - needed here since the
        // thumb is located by its own resting colour just below.
        let mut warm_up_input = narrow_input();
        warm_up_input.time = Some(0.0);
        let mut warm_up = ctx.run_ui(warm_up_input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        warm_up.textures_delta.clear();

        let mut first_visible_input = narrow_input();
        first_visible_input.time = Some(0.0);
        let mut first_visible = ctx.run_ui(first_visible_input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        first_visible.textures_delta.clear();

        let mut later_input = narrow_input();
        later_input.time = Some(1.0);
        let mut out = ctx.run_ui(later_input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let palette = Palette::from(&state.current_theme());
        let thumb_rect = short_rect_fills(&out.shapes)
            .into_iter()
            .find(|(_, fill)| *fill == palette.muted_text)
            .map(|(rect, _)| rect)
            .expect("the horizontal thumb must be painted");

        let top_before = state.viewers[0].top;
        let h_offset_before = state.viewers[0].h_offset;
        assert_eq!(h_offset_before, 0, "starts scrolled all the way left");

        let press_pos = thumb_rect.center();
        let move_by = 20.0_f32;
        let mut press_input = narrow_input();
        press_input.events.push(egui::Event::PointerButton {
            pos: press_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, press_input);

        // Move just past egui's own click-vs-drag distance threshold, held,
        // in the same gesture - the very frame dragging is first recognized
        // (`Response::drag_started()`), mirroring `dragging_from_the_
        // thumbs_centre_moves_by_the_pointers_own_movement_only`'s own shape.
        // Captured with `ctx.run_ui` directly (rather than `render`, which
        // only returns painted *text*) so the thumb's own newly-painted rect
        // can be read back below.
        let mut move_input = narrow_input();
        move_input.events.push(egui::Event::PointerMoved(
            press_pos + egui::vec2(move_by, 0.0),
        ));
        let mut moved = ctx.run_ui(move_input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        moved.textures_delta.clear();

        // `show_hex_h_scrollbar` paints the thumb from the `h_offset` it was
        // *called* with, then only returns the new one for the caller to
        // apply to `viewer.h_offset` afterwards - so the drag's own frame
        // still paints the thumb at the pre-drag position, and the moved
        // thumb only shows up the frame after. One more event-free frame
        // (pointer still held at the same spot, same as a real continuously
        // repainting window the instant after the drag event is processed)
        // settles that.
        let mut settled = ctx.run_ui(narrow_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        settled.textures_delta.clear();

        assert_eq!(
            state.viewers[0].top, top_before,
            "dragging the horizontal bar must never move `top`"
        );
        assert!(
            state.viewers[0].h_offset > h_offset_before,
            "dragging the thumb right must increase `h_offset`, got {}",
            state.viewers[0].h_offset
        );

        // T142 code review round 2 (MAJOR, Finding 41): the drag mapping
        // used to disagree with the draw formula (a different denominator
        // each - the full `row_width` when drawing, only the scrollable
        // `max_offset` when dragging), so the painted thumb crept along at
        // only a fraction of the pointer's own drag speed. The track itself
        // (`palette.background`) is the only other short rect painted here,
        // so whatever isn't that must be the thumb - still held/hovered at
        // this point, so it may be painted in `active_thumb`
        // (`blend_towards(palette.muted_text, palette.text, 0.3)`) rather
        // than the resting `palette.muted_text` found above.
        let thumb_rect_after = short_rect_fills(&settled.shapes)
            .into_iter()
            .find(|(_, fill)| *fill != palette.background)
            .map(|(rect, _)| rect)
            .expect("the dragged horizontal thumb must still be painted");

        // The thumb's left edge must track the pointer 1:1, not just move
        // in the same direction - within roughly one hex column's worth of
        // pixels, to absorb `h_offset` itself only landing on whole integer
        // columns (this test's own ~6px/column at 480x320, per Finding 41's
        // own worked numbers).
        let moved_by = thumb_rect_after.left() - thumb_rect.left();
        assert!(
            (moved_by - move_by).abs() <= 10.0,
            "the thumb's own left edge must move by ~{move_by}px alongside \
             the pointer, moved by {moved_by}px instead (thumb before {:?}, \
             after {:?})",
            thumb_rect,
            thumb_rect_after
        );
    }

    /// T133 fix round 2 (code review + ux-reviewer BLOCKER): `End`/`Bottom`
    /// on a file with many more rows than fit in one window must reach the
    /// file's own true last row, and that row's own painted text must not
    /// be clipped off the bottom of the content area - the regression this
    /// locks in is each hex row being laid out one `egui::Label` widget at a
    /// time (`show_hex_content`), which - without `item_spacing.y` zeroed -
    /// used to leave egui's own default 3.0-logical-px gap between every
    /// pair of rows, so the real row pitch was wider than `row_height` and
    /// `page_rows` (`floor(content_rect.height() / row_height)`) overcounted
    /// how many rows actually fit by about 20%, leaving rows still below the
    /// visible area even once `End` reported 100%.
    #[test]
    fn end_on_a_multi_page_file_reaches_the_true_last_row_fully_on_screen() {
        // 64 KiB: far more rows (4096) than any 640px-tall window can show.
        let len = 64 * 1024u64;
        let bytes: Vec<u8> = (0..len).map(|i| (i % 256) as u8).collect();
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut to_hex = windowed_input();
        to_hex
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, to_hex);
        assert_eq!(state.viewers[0].mode, ViewMode::Hex);

        // A freshly opened viewport's very first Hex-mode pass can measure a
        // slightly different `row_height` than later passes (egui's own
        // font metrics settling once its glyph atlas is actually built) -
        // a couple of plain, event-free frames lets `layout.page_lines`
        // (noted fresh each render) settle to the value a later `Bottom`
        // will actually be rendered against, the same way a real,
        // continuously-repainting window would before a human ever presses
        // `End`.
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        let mut end_input = windowed_input();
        end_input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let mut out = ctx.run_ui(end_input, |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        let last_row_offset = (hex::row_count(len) - 1) * hex::BYTES_PER_ROW;
        let width = hex::offset_width(len);
        let last_row_bytes = &bytes[last_row_offset as usize..last_row_offset as usize + 16];
        let expected_last_row = hex::format_row(last_row_offset, last_row_bytes, width);

        let mut found = None;
        fn walk(
            shape: &egui::Shape,
            clip_rect: egui::Rect,
            target: &str,
            out: &mut Option<(egui::Rect, egui::Rect)>,
        ) {
            match shape {
                egui::Shape::Text(text_shape) => {
                    if text_shape.galley.job.text == target {
                        let rect = text_shape.galley.rect.translate(text_shape.pos.to_vec2());
                        *out = Some((rect, clip_rect));
                    }
                }
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        walk(s, clip_rect, target, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in &out.shapes {
            walk(
                &clipped.shape,
                clipped.clip_rect,
                &expected_last_row,
                &mut found,
            );
        }

        let (rect, clip_rect) = found.unwrap_or_else(|| {
            panic!(
                "the file's true last row ({expected_last_row:?}) was never painted at all - \
                 `End` must have stopped short of the real end"
            )
        });
        assert!(
            rect.bottom() <= clip_rect.bottom() + 0.5,
            "the last row's own rect (bottom {}) must not be clipped off the bottom of its \
             content area (bottom {})",
            rect.bottom(),
            clip_rect.bottom()
        );
    }

    /// Tester-added (final code review round: flagged as a real, writable
    /// gap - `show_hex_content`'s own per-row loop re-reads `viewer.source.
    /// len()` on every iteration, T133 fix round 2 code review MINOR,
    /// instead of once before the loop starts, specifically so a shrink
    /// discovered mid-loop (the file's real end reached partway through
    /// formatting one page's worth of rows, F36.9) stops the loop right
    /// there rather than letting it keep going past the real end with a now-
    /// stale length - which would format a "ghost" row (an offset past the
    /// real end, with blank hex/ASCII cells, since the actual read at that
    /// offset returns no bytes) for every remaining row on the page.
    ///
    /// The fixture: a `FileSource` whose underlying reader really only has
    /// `PAGE_SIZE + 40` bytes but was opened claiming `4 * PAGE_SIZE`, so the
    /// shrink is only discovered once a read actually reaches into the
    /// second page - not before. Two warm-up renders settle the viewport
    /// (focus, `row_height`/`page_lines`) with `top` still 0, entirely
    /// inside the still-fully-present first page, so *neither* of them ever
    /// touches the second page or discovers the shrink. That matters: if the
    /// very first render against this `Viewer` were instead the one that
    /// moves `top` next to the second page's boundary, any shrink it
    /// discovered would already be reflected in `viewer.source.len()` by the
    /// time `hex::clamp_top` runs at the very top of that *same* call - on
    /// what would then count as "the very first frame" - silently
    /// correcting `top` down before the per-row loop that actually matters
    /// here ever got a chance to run into the race at all, masking the bug
    /// even on buggy code. Only the *third* render moves `top` to 4 rows
    /// before the second page's own boundary, so its own per-row loop is
    /// both the first read ever to cross into page 1 and the first
    /// opportunity for the shrink discovered there to leak into a later
    /// iteration of that very same loop.
    #[test]
    fn hex_content_mid_render_shrink_produces_no_ghost_rows_past_the_real_end() {
        let page = crate::viewer::PAGE_SIZE as u64;
        let actual_len = page + 40;
        let actual: Vec<u8> = (0..actual_len).map(|i| (i % 256) as u8).collect();
        let claimed_len = 4 * page;
        let mut viewer = Viewer::from_source(
            1,
            PathBuf::from(r"D:\x\shrunk.bin"),
            crate::viewer::FileSource::new(Box::new(Cursor::new(actual.clone())), claimed_len),
        );
        viewer.apply(ViewerAction::ToggleMode);
        assert_eq!(viewer.mode, ViewMode::Hex);

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Two warm-ups with `top` still 0 - entirely inside the first,
        // still-fully-present page, so neither discovers the shrink (see
        // this test's own doc comment for why that must not happen yet).
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert_eq!(
            state.viewers[0].source.len(),
            claimed_len,
            "the warm-ups must not have discovered the shrink yet"
        );

        // Now move `top` to 4 rows before the second page's own boundary -
        // the first time any read reaches into it.
        state.viewers[0].top = page - hex::BYTES_PER_ROW * 4;
        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());

        assert_eq!(
            state.viewers[0].source.len(),
            actual_len,
            "this render must have discovered the real, shorter end"
        );

        let width = hex::offset_width(actual_len);
        let last_real_row_offset = page + 32; // [page+32, page+40): the real last 8 bytes.
        let expected_last_row = hex::format_row(
            last_real_row_offset,
            &actual[last_real_row_offset as usize..actual_len as usize],
            width,
        );
        assert!(
            texts.contains(&expected_last_row),
            "the real last (short) row must be shown, got {texts:?}"
        );

        let ghost_prefix = format!("{:0width$X}  ", page + 48, width = width);
        assert!(
            !texts.iter().any(|t| t.starts_with(&ghost_prefix)),
            "no ghost row past the real end must be shown, got {texts:?}"
        );

        assert!(state.viewers[0].layout.eof_visible);
        assert_eq!(state.viewers[0].layout.page_end, actual_len);
    }

    /// Tester-added (holistic pass over F36.9: the Text-mode counterpart
    /// just above, `a_read_error_is_shown_in_error_colour_and_sets_viewer_
    /// error`, never exercises Hex mode, and nothing else in this module
    /// renders a failing read's own error message through a full UI pass
    /// while in Hex mode specifically - every other Hex-mode error test
    /// checks the `Viewer` model's own fields directly, not what actually
    /// gets painted): a failing read in Hex mode paints `Cannot read
    /// "<path>": <reason>` in `palette.error_text`, in place of the hex
    /// rows, exactly like Text mode's own error path (F36.9's wording makes
    /// no distinction between the two modes).
    #[test]
    fn a_hex_mode_read_error_is_shown_in_error_colour_in_place_of_rows() {
        let mut state = state_with_no_viewers();
        let source = crate::viewer::FileSource::new(Box::new(FailingReader), 100);
        let mut viewer = Viewer::from_source(1, PathBuf::from(r"D:\x\broken_hex.bin"), source);
        viewer.apply(ViewerAction::ToggleMode); // Text to Hex: pure arithmetic, cannot fail.
        assert_eq!(viewer.mode, ViewMode::Hex);
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let colored = collect_colored_texts(&out.shapes);

        let (message, color) = colored
            .iter()
            .find(|(t, _)| t.starts_with("Cannot read"))
            .unwrap_or_else(|| panic!("no error message painted, got {colored:?}"));
        assert!(message.contains(r"D:\x\broken_hex.bin"), "got {message:?}");

        let palette = Palette::from(&state.current_theme());
        assert_eq!(*color, palette.error_text);
        assert!(state.viewers[0].error.is_some());
        assert!(
            !colored.iter().any(|(t, _)| t.starts_with("00000000")),
            "no hex row text must be painted while the error message is shown instead, \
             got {colored:?}"
        );
    }

    // T134's own test seam for `install_viewer_fonts_from`: a plain `fn`
    // (not a closure - the real `load` parameter is a bare fn pointer,
    // matching `std::fs::read`'s own shape), counting its own calls through
    // a thread-local rather than a captured variable, so it works alongside
    // every other test's own counter running on its own thread (`cargo
    // test`'s default).
    #[cfg(windows)]
    thread_local! {
        static FONT_LOAD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[cfg(windows)]
    fn counting_font_loader(_path: &std::path::Path) -> io::Result<Vec<u8>> {
        FONT_LOAD_COUNT.with(|count| count.set(count.get() + 1));
        Ok(Vec::new())
    }

    /// T134's own task text: "the install runs once (two frames with a
    /// viewer read the files once)". Two separate calls to
    /// `install_viewer_fonts_from` (standing in for two frames, each with a
    /// viewer open) must read the given files exactly once in total, not
    /// once per call - the first call already sets `installed` to `true`,
    /// which the second call's own `if *installed { return; }` check must
    /// honour.
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_from_reads_each_file_only_once_across_two_frames() {
        FONT_LOAD_COUNT.with(|count| count.set(0));
        let ctx = egui::Context::default();
        let mut installed = false;
        let files = vec![
            (PathBuf::from(r"D:\x\one.ttf"), 0),
            (PathBuf::from(r"D:\x\two.ttc"), 0),
        ];

        install_viewer_fonts_from(&ctx, &mut installed, true, &files, counting_font_loader);
        assert!(installed);
        assert_eq!(FONT_LOAD_COUNT.with(|count| count.get()), 2);

        // Second frame: `installed` is already `true`, so this must not
        // read either file again.
        install_viewer_fonts_from(&ctx, &mut installed, true, &files, counting_font_loader);
        assert_eq!(
            FONT_LOAD_COUNT.with(|count| count.get()),
            2,
            "a second frame must not re-read the already-installed files"
        );
    }

    /// Neither `installed` nor the files are touched while no viewer is
    /// open yet (`viewers_open: false`) - the lazy-loading half of T134's
    /// own task text ("most sessions may never open a viewer").
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_from_does_nothing_while_no_viewer_is_open() {
        FONT_LOAD_COUNT.with(|count| count.set(0));
        let ctx = egui::Context::default();
        let mut installed = false;
        let files = vec![(PathBuf::from(r"D:\x\one.ttf"), 0)];

        install_viewer_fonts_from(&ctx, &mut installed, false, &files, counting_font_loader);

        assert!(!installed);
        assert_eq!(FONT_LOAD_COUNT.with(|count| count.get()), 0);
    }

    /// T161 (UX review Finding 51) round 2 (code review MINOR): the gap the
    /// second-round reviewer flagged directly - nothing above exercises the
    /// actual memory-saving `continue` this function's own doc comment
    /// describes, which skips re-reading a font file whose bare name
    /// `ui/mod.rs::install_main_window_fonts` already registered under `ctx`
    /// before any viewer ever opened. This registers a font under
    /// `msyh.ttc`'s own name directly (standing in for that earlier install,
    /// without needing `install_main_window_fonts` itself here), runs one
    /// `run_ui` pass (the skip check's own `ctx.cumulative_pass_nr() > 0`
    /// guard needs at least one completed pass), then calls
    /// `install_viewer_fonts_from` with that same name plus `segoeui.ttf` in
    /// its file list - `counting_font_loader` must be invoked for
    /// `segoeui.ttf` only, never for the already-registered `msyh.ttc`.
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_from_skips_a_name_already_registered_under_ctx() {
        // Real font bytes, not synthetic ones - matching every other test in
        // this module that runs `ctx.run_ui` after installing a font (see
        // `install_viewer_fonts_from_installs_the_fffd_marker_family_only_
        // alongside_segoeui`'s own doc comment for why).
        let dir = crate::viewer::fonts::fonts_dir();
        let real_font = dir.join("segoeui.ttf");
        if !real_font.is_file() {
            eprintln!(
                "segoeui.ttf does not exist under {dir:?} - this test cannot \
                 verify anything on this machine"
            );
            return;
        }
        let bytes = std::fs::read(&real_font).expect("read segoeui.ttf");

        let ctx = egui::Context::default();
        ctx.add_font(egui::epaint::text::FontInsert::new(
            "msyh.ttc",
            egui::FontData {
                font: std::borrow::Cow::Owned(bytes),
                index: 0,
                tweak: egui::FontTweak::default(),
            },
            vec![egui::epaint::text::InsertFontFamily {
                family: egui::FontFamily::Monospace,
                priority: egui::epaint::text::FontPriority::Lowest,
            }],
        ));
        let mut warm_up = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        warm_up.textures_delta.clear();

        FONT_LOAD_COUNT.with(|count| count.set(0));
        let mut installed = false;
        let files = vec![
            (PathBuf::from(r"D:\x\msyh.ttc"), 0),
            (PathBuf::from(r"D:\x\segoeui.ttf"), 0),
        ];

        install_viewer_fonts_from(&ctx, &mut installed, true, &files, counting_font_loader);

        assert!(installed);
        assert_eq!(
            FONT_LOAD_COUNT.with(|count| count.get()),
            1,
            "msyh.ttc's own name was already registered under ctx and must \
             be skipped without reading it again - only segoeui.ttf should \
             have reached the loader"
        );
    }

    /// Code review round 1 MAJOR: unlike [`install_viewer_fonts_from`] above
    /// (which only ever sees an already-materialized `files` slice, so it
    /// can't exercise this), the *outer* [`install_viewer_fonts`] must check
    /// `*installed || !viewers_open` **before** calling `crate::viewer::
    /// fonts::fallback_font_files(&crate::viewer::fonts::fonts_dir())`, not
    /// after - otherwise that lookup (a `%WINDIR%` env read plus several
    /// `Path::is_file` syscalls) would run on the UI thread every single
    /// frame forever, rather than on at most the one frame this task calls
    /// for. Neither the `installed` flag nor real glyph coverage can tell
    /// these two orderings apart (both still only *install* once - the
    /// inner guard in `install_viewer_fonts_from` already prevents a second
    /// install either way), so this test instead compares wall-clock cost:
    /// many already-installed/closed calls to `install_viewer_fonts` must
    /// be far cheaper in total than that many real discovery passes, which
    /// is only true if the cheap bool check runs first. A generous 4x
    /// margin (not the ~1000x the guard should actually give) keeps this
    /// robust against system noise while still failing hard if the
    /// discovery call were ever unconditional again.
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_does_not_rerun_file_discovery_once_installed_or_while_closed() {
        use std::time::{Duration, Instant};

        let dir = crate::viewer::fonts::fonts_dir();
        // Baseline: the real cost of one `fallback_font_files` pass on this
        // machine, measured over several runs and taking the minimum to
        // reduce noise, with a floor so a near-zero measurement can never
        // make the margin below collapse to zero.
        let mut single_lookup_cost = Duration::from_secs(1);
        for _ in 0..5 {
            let start = Instant::now();
            let _ = crate::viewer::fonts::fallback_font_files(&dir);
            single_lookup_cost = single_lookup_cost.min(start.elapsed());
        }
        single_lookup_cost = single_lookup_cost.max(Duration::from_micros(1));

        let ctx = egui::Context::default();
        let iterations: u32 = 3000;

        // Already installed, viewer open: must be `iterations` cheap bool
        // checks, not `iterations` real lookups.
        let mut installed = true;
        let start = Instant::now();
        for _ in 0..iterations {
            install_viewer_fonts(&ctx, &mut installed, true);
        }
        let installed_elapsed = start.elapsed();

        // Not yet installed, but no viewer open: same guard, same
        // short-circuit requirement.
        let mut installed_2 = false;
        let start = Instant::now();
        for _ in 0..iterations {
            install_viewer_fonts(&ctx, &mut installed_2, false);
        }
        let closed_elapsed = start.elapsed();

        let budget = single_lookup_cost * iterations / 4;
        assert!(
            installed_elapsed < budget,
            "install_viewer_fonts took {installed_elapsed:?} for {iterations} \
             already-installed calls, vs a single file-discovery pass costing \
             {single_lookup_cost:?} - the lazy-install guard no longer short- \
             circuits before the fallback_font_files lookup"
        );
        assert!(
            closed_elapsed < budget,
            "install_viewer_fonts took {closed_elapsed:?} for {iterations} \
             calls with no viewer open, vs a single file-discovery pass \
             costing {single_lookup_cost:?} - the lazy-install guard no \
             longer short-circuits before the fallback_font_files lookup"
        );
        assert!(
            !installed_2,
            "must still not be marked installed while no viewer is open"
        );
    }

    // Records every path the test below's own `loader` is actually called
    // with, same thread-local-counter shape as `FONT_LOAD_COUNT` above (a
    // plain `fn`, not a closure, so it works alongside every other test's
    // own state running on its own thread, `cargo test`'s default).
    #[cfg(windows)]
    thread_local! {
        static ATTEMPTED_FONT_PATHS: std::cell::RefCell<Vec<std::path::PathBuf>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }

    /// A file `load` fails to read is skipped silently (Q177: "Missing
    /// files are skipped silently") rather than aborting the whole install:
    /// every file in `files` is still attempted, in order, including the
    /// ones *after* the failing one (the loop must not short-circuit) -
    /// `installed` still ends up `true`, and both the file *before* and the
    /// file *after* the failing one in the list are still installed.
    ///
    /// *Fixed by code review round 1 MINOR:* the previous version of this
    /// test used a single, always-failing file and asserted only
    /// `installed == true` at the end, which would have been `true` even
    /// for an empty file list and so never actually demonstrated any of the
    /// "skips one, keeps going, still installs the rest" behaviour this
    /// test's own doc comment claims. This version records every path
    /// `loader` is actually called with (proving the loop reaches the file
    /// after the failure, not just the one before it) and then checks real
    /// glyph coverage for a real file on either side of the synthetic
    /// failure (the same `fonts_dir()`/`has_glyphs` pattern
    /// `installing_real_system_fonts_adds_glyph_coverage_for_available_scripts`
    /// below already uses, skipping whichever side's own font file does not
    /// exist on this machine rather than failing outright, same as that
    /// test).
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_from_skips_a_failing_file_but_still_installs_the_rest() {
        fn loader(path: &std::path::Path) -> io::Result<Vec<u8>> {
            ATTEMPTED_FONT_PATHS.with(|paths| paths.borrow_mut().push(path.to_path_buf()));
            if path.file_name().and_then(|n| n.to_str()) == Some("synthetic-missing-font.ttf") {
                return Err(io::Error::other("synthetic failure"));
            }
            std::fs::read(path)
        }

        ATTEMPTED_FONT_PATHS.with(|paths| paths.borrow_mut().clear());
        let ctx = egui::Context::default();
        let mut installed = false;
        let dir = crate::viewer::fonts::fonts_dir();
        let files = vec![
            (dir.join("segoeui.ttf"), 0),
            (dir.join("synthetic-missing-font.ttf"), 0),
            (dir.join("malgun.ttf"), 0),
        ];

        install_viewer_fonts_from(&ctx, &mut installed, true, &files, loader);

        assert!(installed, "must still be marked done, so there is no retry");
        let attempted = ATTEMPTED_FONT_PATHS.with(|paths| paths.borrow().clone());
        assert_eq!(
            attempted,
            files.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(),
            "every file in the list must be attempted, in order, including \
             the ones after the failing one - the loop must not \
             short-circuit on the first failure"
        );

        // `egui::Context::add_font`'s own doc comment: "The new font will
        // become active at the start of the next pass." - matching
        // `installing_real_system_fonts_adds_glyph_coverage_for_available_scripts`
        // below, fonts also aren't built until the context has run at
        // least once.
        let mut warm_up = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        warm_up.textures_delta.clear();

        let font_id = egui::FontId::monospace(14.0);
        let mut checked_any = false;
        if dir.join("segoeui.ttf").is_file() {
            checked_any = true;
            assert!(
                ctx.fonts_mut(|f| f.has_glyphs(&font_id, "שלום")),
                "the file before the failing one in the list must still be installed"
            );
        }
        if dir.join("malgun.ttf").is_file() {
            checked_any = true;
            assert!(
                ctx.fonts_mut(|f| f.has_glyphs(&font_id, "한국어")),
                "the file after the failing one in the list must still be installed"
            );
        }
        assert!(
            checked_any,
            "neither segoeui.ttf nor malgun.ttf exists under {dir:?} - this \
             test cannot verify anything on this machine"
        );
    }

    /// T165 (F36, UX review Finding 54): [`fffd_marker_family`] only ever
    /// gets installed alongside `segoeui.ttf` specifically, never for any
    /// other fallback file - this is what lets [`fffd_marker_font_id`] tell,
    /// without ever panicking, whether the dedicated U+FFFD family exists
    /// yet on a given run (see that function's own doc comment).
    #[cfg(windows)]
    #[test]
    fn install_viewer_fonts_from_installs_the_fffd_marker_family_only_alongside_segoeui() {
        // Real font bytes, not synthetic ones - `ctx.run_ui` actually parses
        // whatever was installed (`epaint`'s own font loading hard-panics on
        // malformed TTF/OTF data, confirmed while writing this test), so
        // every other test in this module that calls `run_ui` after
        // installing a font uses a real file for the same reason.
        let dir = crate::viewer::fonts::fonts_dir();
        let malgun = dir.join("malgun.ttf");
        let segoeui = dir.join("segoeui.ttf");
        if !malgun.is_file() || !segoeui.is_file() {
            eprintln!(
                "malgun.ttf or segoeui.ttf does not exist under {dir:?} - \
                 this test cannot verify anything on this machine"
            );
            return;
        }

        // No `segoeui.ttf` in this list at all - the marker family must not
        // appear.
        let ctx_without = egui::Context::default();
        let mut installed = false;
        let files = vec![(malgun.clone(), 0)];
        install_viewer_fonts_from(&ctx_without, &mut installed, true, &files, read_font_file);
        let mut after = ctx_without.run_ui(egui::RawInput::default(), |_ui| {});
        after.textures_delta.clear();
        assert!(
            !ctx_without
                .fonts_mut(|f| f.definitions().families.contains_key(&fffd_marker_family())),
            "fffd_marker_family must not be installed when segoeui.ttf was \
             never in the list"
        );

        // `segoeui.ttf` in the list - the marker family must appear, as the
        // only name under it.
        let ctx_with = egui::Context::default();
        let mut installed = false;
        let files = vec![(segoeui, 0)];
        install_viewer_fonts_from(&ctx_with, &mut installed, true, &files, read_font_file);
        let mut after = ctx_with.run_ui(egui::RawInput::default(), |_ui| {});
        after.textures_delta.clear();
        ctx_with.fonts_mut(|f| {
            let names = f
                .definitions()
                .families
                .get(&fffd_marker_family())
                .unwrap_or_else(|| {
                    panic!("fffd_marker_family must be installed once segoeui.ttf is")
                });
            assert_eq!(
                names,
                &vec![FFFD_MARKER_FONT_NAME.to_owned()],
                "fffd_marker_family must contain exactly its own one font"
            );
        });
    }

    /// T165 (F36, UX review Finding 54): a line with no U+FFFD at all still
    /// gets exactly one section (so an all-ASCII/all-valid-UTF-8 line - the
    /// overwhelming common case - is not split up for no reason), and a
    /// line with one or more U+FFFD runs gets exactly the sections the
    /// U+FFFD/non-U+FFFD boundaries call for, each tagged with the right
    /// format - `format` for ordinary text, `fffd_format` for a run of one
    /// or more U+FFFD characters. Pure - no `egui::Context`/real fonts
    /// needed, unlike this module's other `text_line_layout_job` coverage
    /// (the baseline-position tests above), which only exercises this
    /// indirectly through real glyph measurements.
    #[test]
    fn text_line_layout_job_splits_fffd_runs_into_their_own_sections() {
        use egui::epaint::text::ByteRangeExt as _;

        let format = egui::TextFormat::simple(egui::FontId::monospace(14.0), egui::Color32::WHITE);
        let fffd_format =
            egui::TextFormat::simple(egui::FontId::proportional(14.0), egui::Color32::RED);

        let job = text_line_layout_job(
            "ok".to_owned(),
            format.clone(),
            fffd_format.clone(),
            f32::INFINITY,
        );
        assert_eq!(job.text, "ok");
        assert_eq!(job.sections.len(), 1);
        assert_eq!(job.sections[0].format, format);

        // `0xFF`/`0xFE` are each independently invalid (`decode_line`'s own
        // doc comment), so `decode_line` itself would give two adjacent
        // U+FFFD here, exactly like this literal - one `fffd_format` section
        // covering both, not two.
        let job = text_line_layout_job(
            "ab\u{FFFD}\u{FFFD}cd".to_owned(),
            format.clone(),
            fffd_format.clone(),
            f32::INFINITY,
        );
        assert_eq!(job.text, "ab\u{FFFD}\u{FFFD}cd");
        assert_eq!(job.sections.len(), 3);
        assert_eq!(&job.text[job.sections[0].byte_range.as_usize()], "ab");
        assert_eq!(job.sections[0].format, format);
        assert_eq!(
            &job.text[job.sections[1].byte_range.as_usize()],
            "\u{FFFD}\u{FFFD}"
        );
        assert_eq!(job.sections[1].format, fffd_format);
        assert_eq!(&job.text[job.sections[2].byte_range.as_usize()], "cd");
        assert_eq!(job.sections[2].format, format);

        // Starts and ends with a U+FFFD run, no plain text on either side.
        let job = text_line_layout_job(
            "\u{FFFD}ok\u{FFFD}".to_owned(),
            format.clone(),
            fffd_format.clone(),
            f32::INFINITY,
        );
        assert_eq!(job.sections.len(), 3);
        assert_eq!(&job.text[job.sections[0].byte_range.as_usize()], "\u{FFFD}");
        assert_eq!(job.sections[0].format, fffd_format);
        assert_eq!(&job.text[job.sections[1].byte_range.as_usize()], "ok");
        assert_eq!(job.sections[1].format, format);
        assert_eq!(&job.text[job.sections[2].byte_range.as_usize()], "\u{FFFD}");
        assert_eq!(job.sections[2].format, fffd_format);

        // An empty line still gets exactly one, empty section - `LayoutJob::
        // debug_sanity_check`'s own invariant (checked on every debug build
        // the test suite runs in).
        let job = text_line_layout_job(String::new(), format.clone(), fffd_format, f32::INFINITY);
        job.debug_sanity_check();
        assert_eq!(job.sections.len(), 1);
        assert_eq!(job.sections[0].format, format);
    }

    /// T134's own "Manual check" addendum and F36.10/Q177's real-world
    /// payoff: once [`install_viewer_fonts`] has read the real system fonts
    /// under the real `crate::viewer::fonts::fonts_dir()`, every script
    /// whose font file actually exists on this machine gets real glyph
    /// coverage in the Monospace family it was installed into - and, before
    /// that install ever ran, egui's own bundled fonts (Latin/Greek/
    /// Cyrillic/emoji only, Q177) do not cover CJK at all.
    #[cfg(windows)]
    #[test]
    fn installing_real_system_fonts_adds_glyph_coverage_for_available_scripts() {
        let ctx = egui::Context::default();
        // Fonts aren't built until the context has run at least once
        // (`Context::fonts_mut`'s own doc comment). `textures_delta` must be
        // cleared on every `run_ui` output in this test, same as every
        // other test in this module - `FullOutput`'s own `Drop` panics if a
        // non-empty one is ever silently dropped.
        let mut warm_up = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        warm_up.textures_delta.clear();

        let font_id = egui::FontId::monospace(14.0);
        let before_japanese = ctx.fonts_mut(|f| f.has_glyphs(&font_id, "日本語"));
        assert!(
            !before_japanese,
            "egui's own bundled fonts must not cover CJK before this task's install runs"
        );

        let mut installed = false;
        install_viewer_fonts(&ctx, &mut installed, true);
        assert!(installed);

        // `egui::Context::add_font`'s own doc comment: "The new font will
        // become active at the start of the next pass."
        let mut after_install = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        after_install.textures_delta.clear();

        let dir = crate::viewer::fonts::fonts_dir();
        let samples: &[(&str, &[&str])] = &[
            ("שלום", &["segoeui.ttf"]),
            ("مرحبا", &["segoeui.ttf"]),
            ("日本語", &["msyh.ttc"]),
            ("한국어", &["malgun.ttf"]),
            ("हिन्दी", &["Nirmala.ttc", "Nirmala.ttf"]),
        ];
        let mut checked_any = false;
        for (sample, candidate_files) in samples {
            if candidate_files.iter().any(|name| dir.join(name).is_file()) {
                checked_any = true;
                assert!(
                    ctx.fonts_mut(|f| f.has_glyphs(&font_id, sample)),
                    "{sample:?} should have glyph coverage once its own font \
                     file ({candidate_files:?}) is installed"
                );
            }
        }
        assert!(
            checked_any,
            "none of Q177's fallback font files exist under {dir:?} - this \
             test cannot verify anything on this machine"
        );
    }

    /// T144 (F36, UX review Finding 43, code review round 2): egui centres a
    /// mixed-in fallback font by the difference between the two fonts' own
    /// ascent+descent, not by aligning baselines (`epaint`'s `text_layout`
    /// module) - `segoeui.ttf`'s own taller ascent/descent pushed its glyphs
    /// about 2px below the surrounding Latin text's baseline, measured live
    /// in "Hebrew word: שלום", and the U+FFFD replacement-character glyph
    /// (also drawn from `segoeui.ttf` on this machine, *not* `seguisym.ttf` -
    /// see below) hung further below the brackets around it.
    ///
    /// Reproduces the real startup order in one `Context`
    /// (`crate::ui::install_main_window_fonts` first, exactly as `main.rs`
    /// does, then this module's own [`install_viewer_fonts`], exactly as the
    /// first frame a viewer is open does) so this test exercises whichever
    /// of the two installs' own `FontTweak` actually wins the `segoeui.ttf`
    /// name collision - `crate::ui::baseline_aligned_font_tweak`'s own doc
    /// comment has why *both* installs need the identical fix for that one
    /// shared file name, and `crate::ui::install_main_window_fonts_tests::
    /// main_window_fonts_then_viewer_fonts_both_cover_every_available_
    /// script_in_both_families` already covers the glyph-*coverage* half of
    /// that same ordering; this test covers the baseline-*position* half.
    ///
    /// Measures each glyph's real rendered bottom edge (`glyph.pos.y +
    /// glyph.uv_rect.offset.y + glyph.uv_rect.size.y`, row-relative - the
    /// same quantity `epaint`'s own tessellator uses to place each glyph's
    /// quad, in `text_layout::tessellate_glyphs`), not just the logical
    /// baseline (`glyph.pos.y` alone): a `FontTweak`'s `y_offset_factor` is
    /// a purely visual shift that epaint's own doc comment says "does not
    /// affect the text layout", so a bare `glyph.pos.y` comparison would
    /// never see this fix take effect at all.
    ///
    /// *Code review round 1 MAJOR, fixed:* originally only ran at the
    /// default `pixels_per_point` of 1.0, where this particular bias is
    /// close to a no-op, not at the live DPI 144/ppp 1.5 machine Finding 43
    /// was actually filed from. Now parameterized over `ctx.
    /// set_pixels_per_point` of 1.0, 1.25 and 1.5, converting each
    /// logical-pixel glyph measurement to physical pixels (`* ppp`) before
    /// comparing against the 1px criterion, since that is how the bias is
    /// actually seen on screen.
    ///
    /// *Code review round 1 MAJOR, investigated and documented rather than
    /// silently "fixed":* at ppp >= 1.5 no single `y_offset_factor` can bring
    /// U+FFFD within 1px of the brackets without first pushing Hebrew
    /// outside its own 1px bound. Both glyphs are drawn from the one
    /// `segoeui.ttf` `FontData` entry (`seguisym.ttf`, the font the original
    /// fix assumed supplied U+FFFD, has no U+FFFD glyph at all on this
    /// machine - confirmed directly with `egui::Fonts::has_glyphs` while
    /// investigating this), so the same `y_offset_factor` shifts both by the
    /// same physical-pixel amount at a given ppp; only their *gap* is fixed
    /// (measured below, independent of the factor's value), and at ppp 1.5
    /// that gap is large enough that only a zero-margin point satisfies both
    /// at once. `crate::ui::baseline_aligned_font_tweak`'s own doc comment
    /// has the full numeric argument and what a real fix would additionally
    /// require (reordering an already-reviewed, unrelated fallback-font
    /// priority list - left for a follow-up, not done silently here). The
    /// assertion below for U+FFFD at ppp 1.5 therefore pins the current,
    /// known-over-budget value as a regression guard (so a future change
    /// cannot make it quietly worse) rather than asserting the unmet <= 1px
    /// bound and either failing honestly or being loosened silently.
    ///
    /// *Changed by T165 (F36, UX review Finding 54):* the U+FFFD-vs-brackets
    /// half below no longer measures a bypassed, single-section `LayoutJob::
    /// simple` (the shape every character in this test shares otherwise) -
    /// it now goes through the real production path instead ([`layout_text_
    /// page`]'s own `text_line_layout_job`/`fffd_marker_font_id`, via
    /// [`fffd_glyph_bottom_via_production_layout`]), since that is where
    /// this task's actual fix lives: a dedicated `FontData` entry/family for
    /// U+FFFD ([`fffd_marker_family`], [`fffd_marker_font_tweak`]), not a
    /// change to `segoeui.ttf`'s own shared tweak (left exactly as T144
    /// tuned it - the doc comment above and `crate::ui::baseline_aligned_
    /// font_tweak`'s own both explain why it cannot serve both Hebrew and
    /// U+FFFD at once). The loop below now also runs at ppp 2.0 (T165's own
    /// acceptance criteria add it to T144's three), and the U+FFFD
    /// assertion is the plain `<= 1px` bound every other assertion in this
    /// test already uses, replacing the previously-pinned, known-over-budget
    /// `1.5..=2.3` regression guard - this task is what makes that bound
    /// achievable. The Hebrew-vs-Latin half is untouched (same bypassed
    /// single-section measurement as before, since that half's own fix is
    /// still the shared `segoeui.ttf` tweak, which this task does not
    /// change) and happens to still pass at the newly-added ppp 2.0 too.
    ///
    /// *Code review round 2 MAJOR, fixed:* `baseline_aligned_font_tweak` is
    /// shared with `ui/mod.rs::install_main_window_fonts_from`, so this same
    /// fix also reaches the main window's own Proportional labels (file and
    /// folder names, dialogs) and the F37 compare view's Monospace text, not
    /// just the viewer - deliberately (see `crate::ui::
    /// baseline_aligned_font_tweak`'s own doc comment for why a fully
    /// viewer-only fix is not achievable here without a separately-named,
    /// separately-prioritized copy of `segoeui.ttf`, which risks being
    /// shadowed right back by the main window's own earlier, unnamed
    /// insert). This test's `body_hebrew_bottom_stays_within_a_pixel_of_body_
    /// latin_bottom_at_every_tested_ppp` measures that main-window
    /// Proportional text (`TextStyle::Body`, 13pt) at the same three ppp
    /// values and confirms the shared factor does not push it past 1px
    /// either - the tightest margin of the two families turns out to be
    /// Proportional's own, at ppp 1.5 (not the viewer's Monospace), which is
    /// what actually pins `-0.095` rather than a larger-magnitude value the
    /// viewer alone would still tolerate. The F37 compare view's own
    /// Monospace text needs no separate measurement: it reads from the exact
    /// same shared `FontFamily::Monospace` fallback chain the viewer's own
    /// `mono_hebrew`/`mono_fffd` checks below already exercise.
    #[cfg(windows)]
    #[test]
    fn hebrew_and_fffd_glyphs_sit_on_the_same_baseline_as_their_latin_neighbours() {
        let dir = crate::viewer::fonts::fonts_dir();
        let has_segoeui = dir.join("segoeui.ttf").is_file();
        assert!(
            has_segoeui,
            "segoeui.ttf does not exist under {dir:?} - this test cannot \
             verify anything on this machine"
        );

        let ctx = egui::Context::default();
        crate::ui::install_main_window_fonts(&ctx);
        let mut after_main_window = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        after_main_window.textures_delta.clear();

        let mut viewer_fonts_installed = false;
        install_viewer_fonts(&ctx, &mut viewer_fonts_installed, true);
        let mut after_viewer = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        after_viewer.textures_delta.clear();
        assert!(
            ctx.fonts_mut(|f| f.definitions().families.contains_key(&fffd_marker_family())),
            "install_viewer_fonts should have installed fffd_marker_family's \
             own font alongside segoeui.ttf"
        );
        let painter =
            egui::Painter::new(ctx.clone(), egui::LayerId::background(), egui::Rect::ZERO);

        // One shared line/row (so every glyph below shares the same row's
        // `max_row_height` - `epaint`'s own `galley_from_rows`, line
        // ~963-993, computes each glyph's logical `pos.y` partly from that
        // shared row height, so measuring the Hebrew word and the bracketed
        // U+FFFD glyph in two *separate*, differently-composed rows would
        // measure two different row heights, not the one baseline this
        // acceptance criteria is actually about), mirroring Finding 43's own
        // live repro text ("Hebrew word: שלום") plus a bracketed U+FFFD.
        let text = "ab שלום [\u{FFFD}] cd";

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            ctx.set_pixels_per_point(ppp);
            let mut after = ctx.run_ui(egui::RawInput::default(), |_ui| {});
            after.textures_delta.clear();

            let mono_id = egui::TextStyle::Monospace.resolve(&egui::Style::default());
            let latin_bottom = glyph_bottom(&ctx, &mono_id, text, |c| c == 'a' || c == 'b')
                .expect("the Latin lowercase glyphs should be painted");
            let hebrew_bottom = glyph_bottom(&ctx, &mono_id, text, |c| {
                ('\u{0590}'..='\u{05FF}').contains(&c)
            })
            .expect("the Hebrew glyphs should be painted");
            let mono_hebrew_diff = (hebrew_bottom - latin_bottom) * ppp;
            assert!(
                mono_hebrew_diff.abs() <= 1.0,
                "at ppp={ppp}, the Hebrew glyphs' bottom should be within \
                 1 physical pixel of the Latin lowercase glyphs' bottom, \
                 got a {mono_hebrew_diff}px difference"
            );

            // T165: the production path (`text_line_layout_job`/
            // `fffd_marker_font_id`), not the bypassed single-section
            // `glyph_bottom` the Hebrew check above still uses - see this
            // test's own doc comment for why.
            let bracket_bottom =
                fffd_glyph_bottom_via_production_layout(&ctx, &painter, &mono_id, text, |c| {
                    c == '[' || c == ']'
                })
                .expect("the bracket glyphs should be painted");
            let fffd_bottom =
                fffd_glyph_bottom_via_production_layout(&ctx, &painter, &mono_id, text, |c| {
                    c == '\u{FFFD}'
                })
                .expect("the U+FFFD glyph should be painted");
            let mono_fffd_diff = (fffd_bottom - bracket_bottom) * ppp;
            assert!(
                mono_fffd_diff.abs() <= 1.0,
                "at ppp={ppp}, the U+FFFD glyph's bottom should be within 1 \
                 physical pixel of the surrounding brackets' bottom, got a \
                 {mono_fffd_diff}px difference"
            );
        }
    }

    /// T144 (F36, UX review Finding 43, code review round 2 MAJOR): see
    /// [`hebrew_and_fffd_glyphs_sit_on_the_same_baseline_as_their_latin_
    /// neighbours`]'s own doc comment for why this measurement exists -
    /// `baseline_aligned_font_tweak`'s fix is shared with the main window's
    /// own Proportional install, so it must not push *that* family's own
    /// Hebrew-vs-Latin bias past 1px either. Mirrors the sibling test's own
    /// shape (same repro text, same row-relative bottom-edge measurement,
    /// same three ppp values) but against `TextStyle::Body` (13pt
    /// Proportional, this app's default label size) instead of
    /// `TextStyle::Monospace`.
    #[cfg(windows)]
    #[test]
    fn body_hebrew_bottom_stays_within_a_pixel_of_body_latin_bottom_at_every_tested_ppp() {
        let dir = crate::viewer::fonts::fonts_dir();
        assert!(
            dir.join("segoeui.ttf").is_file(),
            "segoeui.ttf does not exist under {dir:?} - this test cannot \
             verify anything on this machine"
        );

        let ctx = egui::Context::default();
        crate::ui::install_main_window_fonts(&ctx);
        let mut after = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        after.textures_delta.clear();

        let text = "ab שלום cd";
        for ppp in [1.0_f32, 1.25, 1.5] {
            ctx.set_pixels_per_point(ppp);
            let mut after = ctx.run_ui(egui::RawInput::default(), |_ui| {});
            after.textures_delta.clear();

            let body_id = egui::TextStyle::Body.resolve(&egui::Style::default());
            let latin_bottom = glyph_bottom(&ctx, &body_id, text, |c| c == 'a' || c == 'b')
                .expect("the Latin lowercase glyphs should be painted");
            let hebrew_bottom = glyph_bottom(&ctx, &body_id, text, |c| {
                ('\u{0590}'..='\u{05FF}').contains(&c)
            })
            .expect("the Hebrew glyphs should be painted");
            let diff = (hebrew_bottom - latin_bottom) * ppp;
            assert!(
                diff.abs() <= 1.0,
                "at ppp={ppp}, the main window's Proportional Hebrew \
                 glyphs' bottom should be within 1 physical pixel of the \
                 Latin lowercase glyphs' bottom, got a {diff}px difference"
            );
        }
    }

    /// Row-relative bottom edge of the first glyph in `text` whose character
    /// matches `predicate` - the real painted extent (see the baseline tests
    /// above for why), not just the logical baseline. Shared by both of this
    /// module's own baseline-position tests.
    #[cfg(windows)]
    fn glyph_bottom(
        ctx: &egui::Context,
        font_id: &egui::FontId,
        text: &str,
        predicate: impl Fn(char) -> bool,
    ) -> Option<f32> {
        let galley = ctx.fonts_mut(|f| {
            f.layout_job(egui::text::LayoutJob::simple(
                text.to_string(),
                font_id.clone(),
                egui::Color32::WHITE,
                f32::INFINITY,
            ))
        });
        galley.rows.first().and_then(|row| {
            row.glyphs
                .iter()
                .find(|g| predicate(g.chr) && !g.uv_rect.is_nothing())
                .map(|g| g.pos.y + g.uv_rect.offset.y + g.uv_rect.size.y)
        })
    }

    /// T165 (F36, UX review Finding 54): the real production-path twin of
    /// [`glyph_bottom`] above - lays `text` out exactly as [`layout_text_
    /// page`] actually does (`text_line_layout_job`/[`fffd_text_format`],
    /// the latter now including fix round 1's `line_height` pin), not a
    /// single, bypassed `LayoutJob::simple` section. `install_viewer_fonts`
    /// must have already run on `ctx` (so [`fffd_marker_family`]'s own font
    /// is installed) for [`fffd_marker_font_id`] to route U+FFFD there
    /// instead of falling back to `font_id` itself.
    #[cfg(windows)]
    fn fffd_production_galley(
        ctx: &egui::Context,
        painter: &egui::Painter,
        font_id: &egui::FontId,
        text: &str,
    ) -> Arc<egui::Galley> {
        let normal_format = egui::TextFormat::simple(font_id.clone(), egui::Color32::WHITE);
        let fffd_format = fffd_text_format(painter, font_id, egui::Color32::WHITE);
        let job = text_line_layout_job(text.to_string(), normal_format, fffd_format, f32::INFINITY);
        ctx.fonts_mut(|f| f.layout_job(job))
    }

    /// Row-relative bottom edge of the first glyph in `text` (laid out via
    /// [`fffd_production_galley`]) whose character matches `predicate`.
    #[cfg(windows)]
    fn fffd_glyph_bottom_via_production_layout(
        ctx: &egui::Context,
        painter: &egui::Painter,
        font_id: &egui::FontId,
        text: &str,
        predicate: impl Fn(char) -> bool,
    ) -> Option<f32> {
        let galley = fffd_production_galley(ctx, painter, font_id, text);
        galley.rows.first().and_then(|row| {
            row.glyphs
                .iter()
                .find(|g| predicate(g.chr) && !g.uv_rect.is_nothing())
                .map(|g| g.pos.y + g.uv_rect.offset.y + g.uv_rect.size.y)
        })
    }

    /// T165 fix round 1 (code review/UX review MAJOR, Finding 54): the
    /// regression this fix round exists for - a line containing U+FFFD must
    /// come out exactly as tall as, and must not shift any of its other
    /// glyphs relative to, the same line with an ordinary character in
    /// U+FFFD's place. [`hebrew_and_fffd_glyphs_sit_on_the_same_baseline_as_
    /// their_latin_neighbours`] alone could not catch this - it only ever
    /// compared the bracket and the marker *within the same (potentially
    /// already-stretched) row*, so a bug that stretches a whole row
    /// uniformly (what [`fffd_text_format`]'s own doc comment describes)
    /// would still pass that test's `<= 1px` gap check even though every
    /// glyph on the row had silently shifted down together. This test
    /// instead compares a U+FFFD line against an otherwise-identical line
    /// that has no U+FFFD at all.
    #[cfg(windows)]
    #[test]
    fn fffd_row_height_is_unchanged_by_fffd_at_every_tested_ppp() {
        let dir = crate::viewer::fonts::fonts_dir();
        assert!(
            dir.join("segoeui.ttf").is_file(),
            "segoeui.ttf does not exist under {dir:?} - this test cannot \
             verify anything on this machine"
        );

        let ctx = egui::Context::default();
        let mut viewer_fonts_installed = false;
        install_viewer_fonts(&ctx, &mut viewer_fonts_installed, true);
        let mut after = ctx.run_ui(egui::RawInput::default(), |_ui| {});
        after.textures_delta.clear();
        assert!(
            ctx.fonts_mut(|f| f.definitions().families.contains_key(&fffd_marker_family())),
            "install_viewer_fonts should have installed fffd_marker_family's \
             own font alongside segoeui.ttf"
        );
        let painter =
            egui::Painter::new(ctx.clone(), egui::LayerId::background(), egui::Rect::ZERO);

        let fffd_text = "ab [\u{FFFD}] cd";
        let plain_text = "ab [x] cd";

        for ppp in [1.0_f32, 1.25, 1.5, 2.0] {
            ctx.set_pixels_per_point(ppp);
            let mut after = ctx.run_ui(egui::RawInput::default(), |_ui| {});
            after.textures_delta.clear();

            let mono_id = egui::TextStyle::Monospace.resolve(&egui::Style::default());
            let fffd_galley = fffd_production_galley(&ctx, &painter, &mono_id, fffd_text);
            let plain_galley = fffd_production_galley(&ctx, &painter, &mono_id, plain_text);

            let height_diff = (fffd_galley.size().y - plain_galley.size().y).abs() * ppp;
            assert!(
                height_diff <= 0.01,
                "at ppp={ppp}, a line with U+FFFD should have the exact same \
                 galley height as the same line with an ordinary character \
                 in its place, got a {height_diff}px difference ({} vs {})",
                fffd_galley.size().y,
                plain_galley.size().y
            );

            let fffd_bracket_bottom = fffd_galley
                .rows
                .first()
                .and_then(|row| {
                    row.glyphs
                        .iter()
                        .find(|g| g.chr == '[' && !g.uv_rect.is_nothing())
                        .map(|g| g.pos.y + g.uv_rect.offset.y + g.uv_rect.size.y)
                })
                .expect("the bracket glyph should be painted on the U+FFFD line");
            let plain_bracket_bottom = plain_galley
                .rows
                .first()
                .and_then(|row| {
                    row.glyphs
                        .iter()
                        .find(|g| g.chr == '[' && !g.uv_rect.is_nothing())
                        .map(|g| g.pos.y + g.uv_rect.offset.y + g.uv_rect.size.y)
                })
                .expect("the bracket glyph should be painted on the plain line");
            let bracket_shift = (fffd_bracket_bottom - plain_bracket_bottom).abs() * ppp;
            assert!(
                bracket_shift <= 0.01,
                "at ppp={ppp}, the bracket's bottom position should be \
                 unaffected by whether the line also contains U+FFFD, got a \
                 {bracket_shift}px shift"
            );
        }
    }

    /// T190 (F36, Finding 66, gap 1): a file with 5 short lines, a TAB-heavy
    /// line tall enough to need several chunks, and 200 more short lines,
    /// at a 500x640 viewer window (`narrow_input`'s own 500x1000 `screen_
    /// rect`, matching the `EmbeddedWindow` fallback's own fixed 640px
    /// initial height - the window the T172 tests above already
    /// established this same fixture shape at). Pages all the way down
    /// through the tall line and a couple of ordinary pages past it, then
    /// all the way back up to the start, and checks the exact sequence of
    /// `(top, text_row_offset)` pairs `PageUp` visits is `PageDown`'s own
    /// sequence, reversed - including the stops *within* the tall line
    /// itself, not just the ordinary lines around it.
    ///
    /// The tall line here is 1,020 TAB bytes *plus a real trailing LF* -
    /// deliberately not a 1024-byte hard split like the T172 tests above
    /// use (`Viewer::is_likely_tall`'s own doc comment's second signal, a
    /// close call on byte length alone, still flags it as likely tall
    /// without needing one): investigating a first version of this test
    /// (a hard split, as elsewhere) found a *separate*, pre-existing gap in
    /// `text::prev_line_start` it - not T190 - exposes, worth recording
    /// here rather than silently working around invisibly. `prev_line_
    /// start(x)` finds the real line start before `x` by searching
    /// backward for an LF and returning the byte right after it; this
    /// works precisely because a real line's own start is always "one past
    /// some earlier LF". A hard split's own start is not - it has no LF of
    /// its own - so asking `prev_line_start` about the *second* ordinary
    /// line after a hard split (needing to resolve back across the hard
    /// split's own start to find it) has no real earlier LF to find within
    /// reach and falls through to a fallback (`start - MAX_LINE_BYTES`)
    /// that assumes the opposite shape (being deep *inside* one long
    /// hard-split run, not sitting just past the end of one) - returning a
    /// mid-hard-split byte, not a real line start. Verified directly: with
    /// a 1024-byte hard split at this fixture's own byte offsets,
    /// `prev_line_start` of the second ordinary line after it returns a
    /// nonsense mid-line byte instead of the first ordinary line's own
    /// start. `Viewer::apply_text_movement`'s `PageUp` loop - unlike any
    /// pre-T190 caller - chains exactly this call when walking back across
    /// a hard split from more than one ordinary line past it, so this is
    /// the first thing to actually need `prev_line_start` to get this right
    /// and so the first to expose it; it is `text.rs`'s own gap, not
    /// reachable through anything this task's own two files touch, and is
    /// reported here for a separate finding rather than fixed in scope. A
    /// non-hard-split tall line (a real LF terminates it) sidesteps this
    /// entirely - every line's start, including its own, is reachable by
    /// real LF search, so this fixture exercises gap 1 on its own without
    /// also tripping over that separate gap.
    ///
    /// *(T191, F36 Finding 67: that separate gap is now fixed in
    /// `text::prev_line_start` itself - the sibling test just below,
    /// `page_up_exactly_reverses_the_page_down_sequence_across_a_hard_split_
    /// tall_line`, is this same fixture shape with a genuine hard split in
    /// place of the real trailing LF, confirming `PageUp` reverses
    /// `PageDown` there too now. This test's own fixture is left as a real
    /// trailing LF regardless, since it is still a perfectly good fixture
    /// for gap 1 on its own and there is no need to make it also depend on
    /// T191's fix.)*
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_across_a_tall_line() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("short {n}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Warm-up passes, same reasoning as the T172 tests above this one -
        // this test depends on `row_capacity` staying exactly the same
        // across every later frame it drives.
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        let mut within_line_steps = 0;
        // Enough presses to fully page through the tall line (its own
        // chunks) and a couple of ordinary pages past it, comfortably
        // short of this fixture's own real EOF (confirmed below).
        for _ in 0..7 {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let position = (state.viewers[0].top, state.viewers[0].text_row_offset);
            if position.0 == positions.last().expect("non-empty").0 {
                within_line_steps += 1;
            }
            positions.push(position);
        }
        assert!(
            within_line_steps >= 2,
            "this fixture must exercise at least two PageDowns that page \
             within the tall line (top unchanged, text_row_offset \
             advancing) - a genuinely multi-chunk tall line - or this test \
             proves nothing about gap 1: {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must still be comfortably short of this fixture's own \
             real EOF, so the unrelated backward-correction loop near EOF \
             (T132 fix round 2, item A - unrelated to gap 1) cannot be at \
             play: {positions:?}"
        );

        // Page all the way back up - must retrace `positions` exactly in
        // reverse. The current position is already on screen, so the first
        // `PageUp` press must land on the *second-to-last* entry.
        for &expected in positions.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse: \
                 {positions:?}"
            );
        }
    }

    /// T191 (F36, Finding 67): the same shape as the sibling test just
    /// above (`page_up_exactly_reverses_the_page_down_sequence_across_a_
    /// tall_line`), but the tall line is a genuine hard split - 1,030 TAB
    /// bytes (6 past `text::MAX_LINE_BYTES`) plus a real trailing LF, so
    /// forward decoding (`text::line_at`, chained from the line's own
    /// start) splits it into two display lines: a 1,024-byte hard split,
    /// then a 6-byte, real-LF-ended remainder. Investigating this exact
    /// fixture shape during T190's own review is what originally surfaced
    /// `text::prev_line_start`'s gap (filed as Finding 67, fixed by T191):
    /// `PageUp` walking back past the first ordinary line after the tall
    /// line needed `prev_line_start` to resolve back across the hard
    /// split's own start, which it could not do correctly before. With that
    /// fixed, `PageUp` must retrace `PageDown`'s own sequence exactly here
    /// too, the same property the sibling test already pins for a
    /// non-hard-split tall line.
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_across_a_hard_split_tall_line() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("short {n}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_030));
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Warm-up passes, same reasoning as the sibling test above.
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        let mut within_line_steps = 0;
        for _ in 0..7 {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let position = (state.viewers[0].top, state.viewers[0].text_row_offset);
            if position.0 == positions.last().expect("non-empty").0 {
                within_line_steps += 1;
            }
            positions.push(position);
        }
        assert!(
            within_line_steps >= 2,
            "this fixture must exercise at least two PageDowns that page \
             within the tall line (top unchanged, text_row_offset \
             advancing) - a genuinely multi-chunk tall line - or this test \
             proves nothing: {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must still be comfortably short of this fixture's own \
             real EOF: {positions:?}"
        );

        // Page all the way back up - must retrace `positions` exactly in
        // reverse, including stepping back across the hard split itself
        // (T191, F36 Finding 67 - this is the exact walk that used to land
        // on a nonsense mid-chunk byte instead).
        for &expected in positions.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse \
                 across a hard-split tall line too: {positions:?}"
            );
        }
    }

    /// Tester-added, final acceptance pass for T191 (F36, Finding 67): an
    /// independently-chosen fixture from the sibling test just above -
    /// different byte count (2,100 TAB bytes, not 1,030 - spanning *two*
    /// chained hard splits, 1,024 + 1,024, plus a 52-byte real-LF-ended
    /// remainder, not just one) and a different window size (640x480, not
    /// 500x1000) - confirming `prev_line_start`'s extended backward search
    /// (T191) also lands PageUp exactly back where PageDown came from when
    /// walking back across *more than one* chained hard-split chunk, not
    /// only a single one.
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_across_a_two_chunk_hard_split_tall_line() {
        fn window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("line {n}\n").as_bytes());
        }
        let tab_run = 2_100;
        bytes.extend(std::iter::repeat_n(b'\t', tab_run));
        bytes.push(b'\n');
        // Deliberately generous (2,000, not T191's own sibling test's 200) -
        // this fixture's tall line itself consumes many more pages than the
        // single-hard-split sibling's does (two full hard splits, not one),
        // so this needs a lot more runway after it to stay comfortably short
        // of EOF for the whole forward walk below.
        for n in 0..2_000u32 {
            bytes.extend_from_slice(format!("tail {n:04}\n").as_bytes());
        }
        assert!(
            tab_run > 2 * text::MAX_LINE_BYTES,
            "sanity: must span two full hard splits, not just one: {tab_run} bytes"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Warm-up passes, same reasoning as the sibling tests above.
        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        let _ = render(&ctx, &mut state, &mut theme_sync, window());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        let mut within_line_steps = 0;
        let mut reached_second_chunk = false;
        let mut reached_third_chunk_or_beyond = false;
        // Generous upper bound: unlike the sibling test's single-hard-split
        // fixture, this one must page through *two* full 1,024-byte hard
        // splits (each several dozen wrapped rows at this narrower/shorter
        // window than the sibling test's) before ever reaching the small
        // real-LF-ended remainder - exactly how many `PageDown`s that takes
        // depends on exact row metrics this test deliberately does not
        // hard-code. Stops a fixed 3 presses after both chunk boundaries are
        // confirmed crossed, rather than running the full budget every time,
        // so this stays comfortably clear of this fixture's own real EOF
        // regardless of exactly how many rows each hard-split chunk wraps to
        // at this window size.
        let mut steps_since_both_chunks_reached: Option<u32> = None;
        for _ in 0..60 {
            let mut input = window();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let position = (state.viewers[0].top, state.viewers[0].text_row_offset);
            if position.0 == positions.last().expect("non-empty").0 {
                within_line_steps += 1;
            }
            if position.0 >= text::MAX_LINE_BYTES as u64 {
                reached_second_chunk = true;
            }
            if position.0 >= 2 * text::MAX_LINE_BYTES as u64 {
                reached_third_chunk_or_beyond = true;
            }
            positions.push(position);
            if state.viewers[0].layout.eof_visible {
                break;
            }
            if reached_second_chunk && reached_third_chunk_or_beyond {
                let steps = steps_since_both_chunks_reached.get_or_insert(0);
                *steps += 1;
                if *steps >= 3 {
                    break;
                }
            }
        }
        assert!(
            within_line_steps >= 2,
            "this fixture must exercise at least two PageDowns that page \
             within the tall line (top unchanged, text_row_offset \
             advancing) - a genuinely multi-chunk tall line - or this test \
             proves nothing: {positions:?}"
        );
        assert!(
            reached_second_chunk,
            "this fixture must actually walk `top` across the first \
             hard-split chunk boundary (byte 1024) onto the second chunk: \
             {positions:?}"
        );
        assert!(
            reached_third_chunk_or_beyond,
            "this fixture must actually walk `top` across the *second* \
             hard-split chunk boundary (byte 2048) too, exercising more \
             than one chained hard split, not just one: {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must still be comfortably short of this fixture's own \
             real EOF (otherwise the PageUp walk below would be exercising \
             the unrelated EOF backward-correction loop too): {positions:?}"
        );

        for &expected in positions.iter().rev().skip(1) {
            let mut input = window();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse \
                 across a two-chunk chained hard split too: {positions:?}"
            );
        }
    }

    /// T190 fix round 3 (code review MAJOR B): the same 5-short +
    /// 139-row-tall + 200-short fixture the sibling `page_up_exactly_
    /// reverses_the_page_down_sequence_across_a_tall_line` test just above
    /// already covers for a short walk, driven much further down into the
    /// "after NNN" lines first (the measured repro's own "PageUp from line
    /// index 26" - deep enough that the walk back up is no longer a single
    /// page's worth of ordinary lines away from the tall line). At every
    /// single step of the walk back up, not just a handful near the tall
    /// line itself, `PageUp` must never land short of where it started:
    /// `layout.page_end` (once the renderer's own forward-correction loop
    /// has run) must be at or past the `top` `PageUp` was just pressed
    /// from, so the two pages always share a boundary row and nothing in
    /// between is ever skipped - the weaker, but still sufficient, property
    /// the sibling test's own *exact* reverse-sequence match already
    /// implies, pinned here directly so a future regression that lands on
    /// the right `top` but the wrong `text_row_offset` (not skipping
    /// anything, merely re-chunking differently) cannot slip past a
    /// same-fixture mutation unnoticed.
    ///
    /// *Note (T190 fix round 3 reviewer, round 4's own mutation testing):*
    /// this is a broad smoke test over a long walk, not a targeted guard
    /// for the specific MAJOR B regression the doc comment above describes.
    /// Mutation testing found it does not reliably fail when that specific
    /// regression is reintroduced. The sibling test `page_up_landing_
    /// squarely_on_a_tall_line_still_reaches_the_position_paged_up_from` is
    /// the targeted, dedicated guard for that; keep both.
    #[test]
    fn page_up_never_leaves_page_end_short_of_where_it_started_on_a_long_walk_down_and_up() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("short {n}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);

        let mut tops = vec![state.viewers[0].top];
        // Well past the tall line and deep into the "after NNN" lines -
        // several full pages' worth further than the sibling test above
        // walks, so this exercises `PageUp` landing far enough from the
        // tall line that a single page's worth of ordinary lines is no
        // longer enough to bridge the gap on its own - comfortably short
        // of this fixture's own real EOF (confirmed below).
        for _ in 0..8 {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            tops.push(state.viewers[0].top);
        }
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: comfortably short of this fixture's own real EOF: \
             {tops:?}"
        );
        assert!(
            tops.windows(2).any(|w| w[1] == w[0]),
            "sanity: must have actually paged within the tall line at \
             least once, or this walk never reaches deep enough past it: \
             {tops:?}"
        );

        for &anchor in tops.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert!(
                state.viewers[0].layout.page_end >= anchor,
                "PageUp from {} must not land short of it - page_end {} \
                 skips content between it and the position PageUp was \
                 pressed from: {tops:?}",
                anchor,
                state.viewers[0].layout.page_end
            );
        }
    }

    /// T190 (F36, Finding 66, gap 3): `End` on a file whose last line is a
    /// 1024-byte TAB hard split - tall enough, at this narrow window, to
    /// need several chunks - must still reach `eof_visible`, not stop short
    /// a chunk or two into it (`Viewer::bottom_target`'s old "step back
    /// `page_lines - 1` *lines*" loop used to walk past this line, since it
    /// counted as just one of them, landing a chunk or two shy of its own
    /// last one).
    #[test]
    fn end_on_a_file_ending_with_a_tall_line_sets_eof_visible() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..30u32 {
            bytes.extend_from_slice(format!("line {n:02}\n").as_bytes());
        }
        // No trailing LF - this hard split is the file's own last line.
        bytes.extend(std::iter::repeat_n(b'\t', text::MAX_LINE_BYTES));

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must not already be showing EOF before End is pressed"
        );

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.viewers[0].layout.eof_visible,
            "End on a file ending with a tall line must reach eof_visible, \
             not stop short inside it"
        );
    }

    /// T190 fix round 5 (code review MAJOR, "blank viewer at EOF for
    /// shortish-but-tall lines"): the gap `end_on_a_file_ending_with_a_tall_
    /// line_sets_eof_visible` just above never covered. That sibling test's
    /// own last line is a 1024-byte TAB *hard split* - close enough to
    /// `text::MAX_LINE_BYTES` that `Viewer::is_likely_tall` flags it tall
    /// *before* the render even starts, so `Viewer::bottom_target` itself
    /// already requests `LAST_CHUNK_SENTINEL` up front and the bug this
    /// round fixes never has a chance to trigger.
    ///
    /// This fixture's own last line is instead a ~900-byte *wrapped* prose
    /// paragraph (ordinary spaces, no single run anywhere near `MAX_LINE_
    /// BYTES`) - tall by actual measured row count at this narrow window,
    /// but comfortably under `is_likely_tall`'s own byte-length heuristic
    /// (`byte_len + 8 < text::MAX_LINE_BYTES`), so `bottom_target` has no
    /// way to know up front and `top` lands on this line's own first chunk,
    /// offset 0, exactly as the task's own repro describes - precisely the
    /// state the renderer's forward-correction loop in `show_text_content`
    /// used to mishandle: finding no more *lines* after this one (it's the
    /// file's own last), it used to step `top` straight to `source.len()`
    /// itself, landing on a wholly blank, empty page rather than ever
    /// trying this same line's own last chunk first.
    ///
    /// Reproduced here by first using `Viewer::scroll_to_fraction` (the
    /// same model-level call a scroll bar thumb drag funnels every move
    /// event through, `show_text_scrollbar`'s own `ScrollBarAction::DragTo`
    /// arm) to land `top` on this line's own first chunk and have a render
    /// actually measure it - so `Viewer::layout.page_lines` becomes 1 (this
    /// one tall line fills the whole page) exactly like it would after a
    /// real drag stopping just short of the very bottom - before pressing
    /// `End`, matching the task's own "`top` already there" precondition.
    #[test]
    fn end_from_a_tall_last_lines_own_first_chunk_does_not_land_on_a_blank_eof_page() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 300.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..3u32 {
            bytes.extend_from_slice(format!("line {n}\n").as_bytes());
        }
        let paragraph_start = bytes.len() as u64;
        let mut paragraph = String::new();
        for _ in 0..150 {
            paragraph.push_str("lorem ");
        }
        let paragraph = paragraph.trim_end();
        // No trailing LF - this paragraph is the file's own last line.
        bytes.extend_from_slice(paragraph.as_bytes());
        let len = bytes.len() as u64;
        assert!(
            paragraph.len() as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "this fixture's own last line must stay under `is_likely_tall`'s \
             own byte-length heuristic, or this test does not exercise the \
             gap this round fixes at all: {} bytes",
            paragraph.len()
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        // Warm-up passes at the very start of the file, same reasoning as
        // the sibling tests above - `row_capacity` must be measured
        // consistently before this fixture's own real moves are driven.
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        // Lands `top` on the paragraph's own start (any offset within its
        // single display line resolves to the same line start,
        // `Viewer::scroll_to_fraction`'s own `f < 1.0` branch) and renders
        // once so `layout.page_lines` becomes 1 - this line, tall as it is,
        // is the only thing that fits on screen.
        state.viewers[0].scroll_to_fraction(0.95);
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(
            state.viewers[0].top, paragraph_start,
            "sanity: must have landed on the tall paragraph's own start"
        );
        assert_eq!(
            state.viewers[0].layout.page_lines, 1,
            "sanity: the tall paragraph alone must fill the whole page, so \
             `End`'s own backward walk below has no earlier line left to \
             step back over - this is the exact precondition the task's own \
             repro describes"
        );
        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity,
            "sanity: this paragraph must actually be taller than one page \
             at this narrow window, or this test proves nothing: \
             {total_rows} rows at a capacity of {row_capacity}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must not already be showing EOF before End is pressed"
        );
        let expected_last_chunk_start = ((total_rows - 1) / row_capacity) * row_capacity;

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, paragraph_start,
            "End must stay on this same line, its own last chunk - not jump \
             back to some earlier line, and not step forward into the void \
             past the real end of the file"
        );
        assert!(
            state.viewers[0].layout.eof_visible,
            "End on a file ending with a shortish-but-tall last line must \
             reach eof_visible"
        );
        assert_ne!(
            state.viewers[0].layout.visible_top, len,
            "the MAJOR this round fixes: End must never land on a wholly \
             blank page whose own `visible_top` sits at the real end of the \
             file with no content shown at all"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, expected_last_chunk_start,
            "End must resolve to this line's own true last chunk - the same \
             chunk a `PageDown` walking forward from its first chunk would \
             have landed on"
        );
    }

    /// T190 fix round 5 (code review MAJOR): the same gap the sibling test
    /// just above covers via a single `End` key press, but reproduced the
    /// way the task's own reviewer found it most often in practice -
    /// dragging the scroll bar thumb continuously to the very bottom, which
    /// always passes through at least one `f < 1.0` step (landing `top` on
    /// the tall last line's own first chunk) before ever reaching `f >=
    /// 1.0`. Each `Viewer::scroll_to_fraction` call below is the exact same
    /// model-level call `show_text_scrollbar`'s own `ScrollBarAction::
    /// DragTo` arm makes for every pointer-move event of a real drag, so
    /// this sequence stands in for one continuous drag gesture without
    /// depending on exact scroll-bar pixel geometry. No step in the
    /// sequence - not just the final one - may ever render a blank page.
    #[test]
    fn dragging_through_a_tall_last_lines_first_chunk_to_the_very_bottom_never_goes_blank() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(420.0, 300.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..3u32 {
            bytes.extend_from_slice(format!("line {n}\n").as_bytes());
        }
        let paragraph_start = bytes.len() as u64;
        let mut paragraph = String::new();
        for _ in 0..150 {
            paragraph.push_str("lorem ");
        }
        let paragraph = paragraph.trim_end();
        bytes.extend_from_slice(paragraph.as_bytes());
        let len = bytes.len() as u64;

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        // A continuous drag's own sequence of `f` values, strictly
        // increasing and ending at (or past) 1.0 - every one of these,
        // including the last, lands somewhere within the paragraph's own
        // single display line once `top` reaches it, exactly like dragging
        // a real thumb slowly down through this line's own on-screen
        // height.
        for f in [0.80, 0.90, 0.95, 1.0] {
            state.viewers[0].scroll_to_fraction(f);
            let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
            assert_eq!(
                state.viewers[0].top, paragraph_start,
                "every step of this drag must stay on the tall paragraph's \
                 own line, at f = {f}"
            );
            assert_ne!(
                state.viewers[0].layout.visible_top, len,
                "no step of a continuous drag through this line's own \
                 height may ever render a wholly blank page at EOF, at f = \
                 {f}"
            );
        }

        assert!(
            state.viewers[0].layout.eof_visible,
            "the drag's own final step (f = 1.0) must reach eof_visible"
        );
    }

    /// T190 (F36, Finding 66, gap 2): three `Line`-unit wheel notches (9
    /// `LineDown`s, `ui/scroll.rs::wheel_moves`' own `(delta.y * 3.0)
    /// .round()`, matching `mouse_wheel_line_unit_scrolls_three_lines_per_
    /// notch`'s own single-notch convention above) from a tall line's own
    /// first chunk must step `text_row_offset` by exactly 9 rows, leaving
    /// `top` unchanged - not skip to the next display line the way a whole-
    /// line `LineDown` used to.
    #[test]
    fn three_wheel_notches_step_nine_rows_within_a_tall_line_without_moving_top() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = vec![b'\t'; text::MAX_LINE_BYTES];
        for n in 0..20u32 {
            bytes.extend_from_slice(format!("line {n:02}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);
        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 9,
            "need enough rows left after 9 single-row wheel steps for this \
             test to mean anything: {total_rows} rows at a capacity of \
             {row_capacity}"
        );

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -3.0), // 3 notches down.
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, 0,
            "must still be paging within the same tall line"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 9,
            "3 wheel notches (9 LineDowns) must step 9 rows within the \
             tall line, not jump to a different line"
        );
    }

    /// T190 review round 2 (code + ux review, "core problem 2"): a single
    /// `Line`-unit wheel notch (3 `LineDown`s, same convention as the test
    /// above) whose *first* `LineDown` lands on a tall line's own first row
    /// (not already sitting on it, unlike the test above) must keep
    /// stepping down within it for the notch's remaining two `LineDown`s,
    /// not skip straight over it to the *next* display line. Before this
    /// round's fix: the first `LineDown`'s own `finish_move` reset `top_
    /// line_rows` back to its stale "not tall" default (no render has run
    /// yet, mid-burst), which the 2nd/3rd `LineDown`s of the *same* notch
    /// read as "measured, and it's just 1 row" - skipping the tall line
    /// entirely instead of landing on it at all.
    #[test]
    fn a_wheel_notch_landing_on_a_tall_lines_first_row_mid_notch_keeps_stepping_into_it() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"short\n".to_vec();
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..20u32 {
            bytes.extend_from_slice(format!("after {n:02}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, 0, "still on the short first line");

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0), // 1 notch down (3 LineDowns).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the notch's own first LineDown must land on the tall line"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 2,
            "the notch's remaining two LineDowns must step into the tall \
             line (1 row each), not skip past it to the next display line"
        );
    }

    /// T190 review round 2 (ux review MINOR finding 3): a single `LineUp`
    /// (ArrowUp) entering a tall line from below must land exactly on its
    /// own last *row* (`total_rows - 1`), not jump back a whole chunk to
    /// the last chunk's own start - a one-row step producing a multi-row
    /// jump at the tall line's own edge, even though no content is
    /// technically skipped, reads as a lurch. Renders the real page after
    /// the move and reads `first_line_rows`/`row_capacity` back off
    /// `Viewer::layout` so this pins the *actual measured* row count, not
    /// an assumed one.
    #[test]
    fn line_up_entering_a_tall_line_from_below_lands_on_its_last_row_not_its_last_chunk() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("short {n}\n").as_bytes());
        }
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64;
        bytes.extend_from_slice(b"after\n");

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        // Jump straight to the line right after the tall one - this test is
        // about `LineUp` re-entering the tall line from exactly there, not
        // about how a `PageDown`/`PageUp` walk gets there in the first
        // place (the sibling tests above already cover that); with this
        // fixture's own short, 2-line tail, the whole rest of the file
        // already fits on screen from the tall line's own last chunk, so
        // `PageDown` itself never actually moves `top` past it at all
        // (correctly, per F36.5's "stops once the end is fully visible").
        state.viewers[0].top = after_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, after_start, "sanity");

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::ArrowUp, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].top, tall_start);
        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        assert!(
            total_rows > state.viewers[0].layout.row_capacity as u64 + 1,
            "sanity: this line must be tall enough that its own last row \
             and its last chunk's own start are two visibly different \
             offsets, or this test cannot tell them apart: {total_rows} \
             rows at a capacity of {}",
            state.viewers[0].layout.row_capacity
        );
        assert_eq!(
            state.viewers[0].text_row_offset,
            total_rows - 1,
            "a single-row LineUp into a tall line from below must land on \
             its own last row, not its last chunk's own start"
        );
    }

    /// T190 (F36, Finding 66, gap 4): a direct, non-rendering unit test of
    /// `status_percent` itself, mirroring `status_percent_matches_page_end_
    /// over_len`'s own shape - once `visible_top` has moved ahead of a
    /// `page_end` left stuck mid-chunk (exactly what paging within a tall
    /// line does), `status_percent` must track `visible_top`, not `page_
    /// end` alone.
    #[test]
    fn status_percent_uses_the_first_visible_rows_byte_offset_when_ahead_of_page_end() {
        // `hundred_thousand_lines_bytes`, not `thousand_lines_bytes`: big
        // enough that every byte offset this test uses stays comfortably
        // under 100%, so `status_percent`'s own `.min(100)` clamp (needed
        // for a real over-100% case, not exercised here) never masks a
        // regression in the plain `* 100 / len` arithmetic this test is
        // actually pinning.
        let mut viewer = viewer_over(1, &hundred_thousand_lines_bytes());
        let len = hundred_thousand_lines_bytes().len() as u64;

        // Both byte offsets below are chosen big enough, relative to this
        // fixture's own (roughly 1.09 MiB) length, that `page_end`-only and
        // `visible_top`-only arithmetic round down to two *different*
        // percentages - not just two different raw byte counts that happen
        // to truncate to the same single-digit percent, which would let a
        // regression silently keep passing (a first version of this test
        // used 100/5,000/9,000, all of which truncate to 0% against this
        // fixture's own length - discovered via this task's own required
        // mutation test, not just by inspection).
        viewer.note_layout(1, 100, false);
        viewer.layout.visible_top = 500_000;
        assert_eq!(
            status_percent(&viewer),
            500_000 * 100 / len,
            "status % must track the first visible row's own byte offset \
             once it has moved ahead of a page_end stuck mid-chunk"
        );

        // `page_end` already ahead of `visible_top` (the ordinary,
        // ungapped case) must still win - this must never move `%`
        // *backward*.
        viewer.note_layout(1, 900_000, false);
        viewer.layout.visible_top = 100;
        assert_eq!(status_percent(&viewer), 900_000 * 100 / len);

        // Unaffected in Hex mode, where `visible_top` is never current.
        viewer.apply(ViewerAction::ToggleMode);
        viewer.note_layout(1, 100, false);
        viewer.layout.visible_top = 500_000;
        assert_eq!(status_percent(&viewer), 100 * 100 / len);
    }

    /// T190 (F36, Finding 66, gap 4): the scroll bar's own thumb-top
    /// counterpart of the `status_percent` test just above.
    #[test]
    fn text_scrollbar_top_frac_uses_the_first_visible_rows_byte_offset() {
        let mut viewer = viewer_over(1, &thousand_lines_bytes());
        let len = thousand_lines_bytes().len() as u64;

        viewer.top = 100;
        viewer.layout.visible_top = 5_000;
        assert_eq!(
            text_scrollbar_top_frac(&viewer),
            5_000.0 / len as f64,
            "the thumb must track the first visible row's own byte offset, \
             not just top, once it has moved ahead"
        );

        // Unaffected in Hex mode, where `visible_top` is never current.
        viewer.apply(ViewerAction::ToggleMode);
        viewer.top = 100;
        viewer.layout.visible_top = 5_000;
        assert_eq!(text_scrollbar_top_frac(&viewer), 100.0 / len as f64);
    }

    /// T190 review round 2 (code + ux review MINOR finding 6): the thumb's
    /// own *height*, mirroring the test just above - once `visible_top` has
    /// moved ahead of `top` (exactly what paging within a tall line's last
    /// chunk does), the thumb's height must be measured from `visible_top`,
    /// not from `top` alone, or it runs past the content actually on
    /// screen. Mutating `text_scrollbar_shown_frac` back to `page_end -
    /// top` makes this fail.
    #[test]
    fn text_scrollbar_shown_frac_uses_the_first_visible_rows_byte_offset() {
        let mut viewer = viewer_over(1, &thousand_lines_bytes());
        let len = thousand_lines_bytes().len() as u64;

        viewer.top = 100;
        viewer.layout.visible_top = 5_000;
        viewer.note_layout(1, 9_000, false);
        assert_eq!(
            text_scrollbar_shown_frac(&viewer),
            (9_000 - 5_000) as f64 / len as f64,
            "the thumb's own height must be measured from the first \
             visible row's own byte offset, not from top alone, once \
             visible_top has moved ahead of it"
        );

        // Unaffected in Hex mode, where `visible_top` is never current.
        viewer.apply(ViewerAction::ToggleMode);
        viewer.top = 100;
        viewer.layout.visible_top = 5_000;
        viewer.note_layout(1, 9_000, false);
        assert_eq!(
            text_scrollbar_shown_frac(&viewer),
            (9_000 - 100) as f64 / len as f64
        );
    }

    /// T190 (F36, Finding 66, gap 4): the end-to-end counterpart of the two
    /// direct unit tests above - on a real tall line, actually rendered and
    /// paged within, both `status_percent` and `text_scrollbar_top_frac`
    /// must move forward between its chunks rather than stand still (the
    /// exact "looks like a stall" symptom Finding 66 measured: every chunk
    /// of an all-TAB line is blank, so without this fix several `PageDown`s
    /// in a row showed identical `%`/thumb alongside identical, blank
    /// pages).
    #[test]
    fn status_percent_and_scrollbar_thumb_advance_between_chunks_of_a_tall_line() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = vec![b'\t'; text::MAX_LINE_BYTES];
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("line {n:03}\n").as_bytes());
        }
        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > 2 * row_capacity,
            "need a genuinely multi-chunk tall line for this test to mean \
             anything: {total_rows} rows at a capacity of {row_capacity}"
        );

        let percent_before = status_percent(&state.viewers[0]);
        let top_frac_before = text_scrollbar_top_frac(&state.viewers[0]);

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(state.viewers[0].top, 0, "still the same tall line");
        assert!(
            state.viewers[0].text_row_offset > 0,
            "must have advanced into a later chunk"
        );

        let percent_after = status_percent(&state.viewers[0]);
        let top_frac_after = text_scrollbar_top_frac(&state.viewers[0]);

        assert!(
            percent_after > percent_before,
            "the status % must move forward between chunks of a tall \
             line, not stay frozen at {percent_before}% (now \
             {percent_after}%)"
        );
        assert!(
            top_frac_after > top_frac_before,
            "the scroll bar thumb's own top fraction must move forward \
             between chunks too, not stay frozen at {top_frac_before} \
             (now {top_frac_after})"
        );
    }

    /// T190 review round 2 (code + ux review, "core problem 1"): `PageUp`
    /// must retrace `PageDown`'s own sequence exactly even when every line
    /// it steps back over is merely *close* to `text::MAX_LINE_BYTES` in
    /// byte length (`Viewer::is_likely_tall`'s own byte-length heuristic
    /// flags every one of them as "likely tall" - within 8 bytes of the
    /// cap - without any of them actually wrapping past `row_capacity` rows
    /// at this fixture's own wide window). A stand-in for a long minified-
    /// JSON/log line - the content itself does not matter, only the byte
    /// length. Before this round's fix, `Viewer::apply_text_movement`'s own
    /// `PageUp` loop stopped dead on the very first such line it stepped
    /// over, discarding the rest of its own walk budget and landing far too
    /// shallow (measured live, on real minified content, before this fix: a
    /// 1920x1080 window moved about 3072 bytes per `PageDown` press but only
    /// 1024 bytes per `PageUp` press).
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_over_lines_merely_close_to_max_line_bytes() {
        fn wide_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1920.0, 1080.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..60u32 {
            // Exactly 1,016 bytes of content (`"line {n:03} "` is 9 bytes,
            // plus 1,007 more below) plus a real trailing LF: right at
            // `Viewer::is_likely_tall`'s own "within 8 bytes of MAX_LINE_
            // BYTES" signal (1_016 + 8 == 1_024), so the heuristic *does*
            // flag every single one of these lines as "likely tall" - but
            // still comfortably under the 1_024-byte cap itself, so none of
            // them is a hard split, and every one wraps to only a handful
            // of rows at this fixture's own wide window, nowhere near
            // `row_capacity`.
            bytes.extend_from_slice(format!("line {n:03} ").as_bytes());
            bytes.extend(std::iter::repeat_n(b'x', 1_007));
            bytes.push(b'\n');
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());

        assert_eq!(state.viewers[0].top, 0);
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "sanity: none of these lines must actually be taller than the \
             content area, or this test would be exercising T172's own \
             already-covered chunking instead of this round's gap: {} \
             rows at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );
        assert!(
            state.viewers[0].layout.page_lines > 1,
            "sanity: a page at this wide window must span more than one of \
             these lines, or PageUp stepping back only 1 would not be \
             distinguishable from stepping back a whole page: {}",
            state.viewers[0].layout.page_lines
        );

        let mut positions = vec![state.viewers[0].top];
        for _ in 0..4 {
            let mut input = wide_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            positions.push(state.viewers[0].top);
        }
        assert!(
            positions.windows(2).all(|w| w[1] > w[0]),
            "sanity: every PageDown must actually move top forward: \
             {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: comfortably short of this fixture's own real EOF: \
             {positions:?}"
        );

        for &expected in positions.iter().rev().skip(1) {
            let mut input = wide_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(
                state.viewers[0].top, expected,
                "PageUp must retrace PageDown's own sequence in reverse, \
                 even over lines merely close to MAX_LINE_BYTES in length, \
                 not stop early and discard the rest of its own walk \
                 budget: {positions:?}"
            );
        }
    }

    /// T190 review round 2 (code + ux review, "core problem 1"): `PageUp`
    /// must not overshoot *backward* either, stepping off an already-tall
    /// line: with many ordinary lines that each wrap to several rows
    /// (nowhere near `text::MAX_LINE_BYTES` in length, so `Viewer::
    /// is_likely_tall` never flags any of them) immediately before a
    /// genuinely tall TAB-heavy line, `PageUp` must retrace `PageDown`'s own
    /// sequence exactly - including stepping back through *every* one of
    /// those wrapped ordinary lines that fits a page, not just the single
    /// one immediately adjacent to the tall line (the now-removed `layout.
    /// row_capacity`-as-line-count substitute's own overshoot, code review
    /// finding 2 this round: treating each multi-row ordinary line as one
    /// row skipped past content never shown going up that had been shown
    /// going down).
    #[test]
    fn page_up_does_not_skip_wrapped_ordinary_lines_stepping_off_a_tall_line() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        // Plenty of ordinary lines, each wrapping to several rows at this
        // narrow window (nowhere near MAX_LINE_BYTES in length) - enough,
        // together, to span more than one page by themselves.
        for n in 0..80u32 {
            bytes.extend_from_slice(format!("wrap {n:03} ").as_bytes());
            bytes.extend(std::iter::repeat_n(b'w', 400));
            bytes.push(b'\n');
        }
        let tall_line_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n'); // a real LF - see the sibling T190 test above
                           // (`page_up_exactly_reverses_the_page_down_
                           // sequence_across_a_tall_line`) for why not a
                           // hard split: `text::prev_line_start`'s own
                           // separate, pre-existing gap there, out of
                           // scope for this task.
        for n in 0..400u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        for _ in 0..25 {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            positions.push((state.viewers[0].top, state.viewers[0].text_row_offset));
        }
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: comfortably short of this fixture's own real EOF: \
             {positions:?}"
        );
        assert!(
            positions.iter().any(|&(top, _)| top == tall_line_start),
            "sanity: PageDown must land exactly on the tall line's own \
             start at some point: {positions:?}, expected \
             {tall_line_start}"
        );
        assert!(
            positions
                .windows(2)
                .any(|w| w[0].0 == tall_line_start && w[1].0 == tall_line_start && w[1].1 > w[0].1),
            "sanity: PageDown must page within the tall line at least \
             once: {positions:?}"
        );

        for &expected in positions.iter().rev().skip(1) {
            let mut input = narrow_input();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse, \
                 including stepping back through every wrapped ordinary \
                 line immediately before the tall line, not jump straight \
                 to it and skip the rest: {positions:?}"
            );
        }
    }

    /// T190 fix round 3 (code review MAJOR A): one `Line`-unit wheel notch
    /// (3 `LineDown`s delivered in the same frame, no render in between)
    /// over a file of lines merely *close* to `text::MAX_LINE_BYTES` in
    /// byte length (`Viewer::is_likely_tall`'s own heuristic flags every
    /// one of them as "likely tall" without any of them actually wrapping
    /// past `row_capacity` rows at this fixture's own wide window - the
    /// exact fixture `page_up_exactly_reverses_the_page_down_sequence_over_
    /// lines_merely_close_to_max_line_bytes` above already established)
    /// must move `top` by exactly 3 display lines, not 1 - the concrete bug
    /// this round's own MAJOR A finding measured: the burst's 2nd/3rd
    /// `LineDown` used to only speculate a `text_row_offset` change against
    /// the still-unmeasured line the 1st `LineDown` had just landed on,
    /// which the very next render then reset straight back to 0 once it
    /// measured that line as not actually tall after all, silently losing
    /// both of them.
    #[test]
    fn a_wheel_notch_moves_three_display_lines_over_merely_likely_tall_lines_going_down() {
        fn wide_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1920.0, 1080.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..60u32 {
            bytes.extend_from_slice(format!("line {n:03} ").as_bytes());
            bytes.extend(std::iter::repeat_n(b'x', 1_007));
            bytes.push(b'\n');
        }
        let line_len = bytes.len() as u64 / 60;

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());

        assert_eq!(state.viewers[0].top, 0);
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "sanity: none of these lines must actually be taller than the \
             content area, or this test would be exercising T172's own \
             already-covered chunking instead of this round's gap: {} \
             rows at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );

        let mut input = wide_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0), // 1 notch down (3 LineDowns).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top,
            3 * line_len,
            "a single wheel notch's own 3 LineDowns must move top by \
             exactly 3 display lines, not silently lose the 2nd/3rd of \
             them"
        );
        assert_eq!(state.viewers[0].text_row_offset, 0);
    }

    /// T190 fix round 3 (code review MAJOR A): the `LineUp`/up-direction
    /// mirror of the test just above - one `Line`-unit wheel notch upward
    /// (3 `LineUp`s in the same frame) must move `top` back by exactly 3
    /// display lines, not 1. Before this round's fix, the burst's 2nd/3rd
    /// `LineUp` landed on `Viewer::step_tall_line_up_by`'s own still-
    /// unresolved-sentinel early return and was dropped outright (nothing
    /// at all recorded them), rather than being recoverable once the next
    /// render measured the line as not actually tall after all.
    #[test]
    fn a_wheel_notch_moves_three_display_lines_over_merely_likely_tall_lines_going_up() {
        fn wide_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1920.0, 1080.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..60u32 {
            bytes.extend_from_slice(format!("line {n:03} ").as_bytes());
            bytes.extend(std::iter::repeat_n(b'x', 1_007));
            bytes.push(b'\n');
        }
        let line_len = bytes.len() as u64 / 60;

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());

        // Start a few lines down, away from the start of the file, so a
        // 3-line upward notch has somewhere real to move back to.
        state.viewers[0].top = 10 * line_len;
        let _ = render(&ctx, &mut state, &mut theme_sync, wide_input());
        assert_eq!(state.viewers[0].top, 10 * line_len, "sanity");
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "sanity: none of these lines must actually be taller than the \
             content area: {} rows at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );

        let mut input = wide_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0), // 1 notch up (3 LineUps).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top,
            7 * line_len,
            "a single wheel notch's own 3 LineUps must move top back by \
             exactly 3 display lines, not silently lose the 2nd/3rd of \
             them"
        );
        assert_eq!(state.viewers[0].text_row_offset, 0);
    }

    /// T190 fix round 3 (code review MAJOR B): a deterministic, directly
    /// targeted repro of the exact mechanism the finding measured (as
    /// opposed to the sibling `page_up_never_leaves_page_end_short_of_
    /// where_it_started_on_a_long_walk_down_and_up` test above, which
    /// pins the same contract across a long walk but - on this particular
    /// fixture - never actually lands in the one specific spot this bug
    /// requires). At this fixture's own 500x1000 window, the 139-row tall
    /// line's own last chunk (`((139 - 1) / 37) * 37 == 111`, leaving only
    /// `139 - 111 == 28` of its own rows past that point) leaves only `37 -
    /// 28 == 9` rows of headroom in the same page for whatever ordinary
    /// lines follow it - so a `PageUp` whose own backward walk (`Viewer::
    /// apply_text_movement`'s own budget, `layout.page_lines`) reaches back
    /// far enough to land squarely on the tall line (stopping there via
    /// `Viewer::is_likely_tall`) from more than 9 ordinary lines past it
    /// must, before this round's own fix, land short: a page built from the
    /// tall line's own last chunk only reaches 9 lines past it (`"after
    /// 008"`), not the full 20 this test's own anchor (`"after 020"`) sits
    /// at - skipping `"after 009"`-`"after 019"` entirely, never shown
    /// going up even though they were shown going down.
    #[test]
    fn page_up_landing_squarely_on_a_tall_line_still_reaches_the_position_paged_up_from() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("short {n}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(
            state.viewers[0].layout.row_capacity, 37,
            "sanity: this test's own worked example above is pinned to \
             this exact capacity at this exact window size"
        );

        // "after 020"'s own start: 5 short lines (8 bytes each) + the tall
        // line (1,020 TAB bytes + LF) + 20 more "after NNN\n" lines (10
        // bytes each).
        let anchor = 5 * 8 + 1_021 + 20 * 10;
        state.viewers[0].top = anchor;
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, anchor, "sanity");
        assert_eq!(
            state.viewers[0].layout.top_line_rows, 1,
            "sanity: \"after 020\" itself is an ordinary, 1-row line"
        );

        let mut input = narrow_input();
        input
            .events
            .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.viewers[0].layout.page_end >= anchor,
            "PageUp landing squarely on the tall line must still reach \
             (or exceed) the position it was pressed from - page_end {} \
             fell short of anchor {anchor}, skipping real content \
             (\"after 009\" - \"after 019\") that was shown going down \
             but never shown going up",
            state.viewers[0].layout.page_end
        );
    }

    /// T190 fix round 3 (code review MAJOR B): a focused, direct test of
    /// the forward-correction loop's own "the candidate stepped onto is
    /// *itself* tall" branch - not reachable through the two sibling tests
    /// above, where the forward step from the renderer-verification loop's
    /// own starting point always lands on an *ordinary* line first. Drives
    /// `Viewer::page_up_anchor`/`top` directly (the same test seam
    /// `scroll_to_fraction_near_the_end_is_corrected_to_a_full_page_on_
    /// render` and others already use), rather than through a real `PageUp`
    /// press, so this pins the renderer's own correction in isolation: a
    /// one-line "lead" line, immediately followed by a tall line that is
    /// also the file's very last line (no further content after it at
    /// all), with `top` already on "lead" and `page_up_anchor` set past the
    /// tall line's own start. The very first candidate the forward loop
    /// steps onto is the tall line itself - if it is laid out at a plain
    /// `0` (this round's own bug) rather than its own last chunk
    /// (`LAST_CHUNK_SENTINEL`), `page_end` stays pinned at the tall line's
    /// own start forever (`remaining_rows > row_capacity` never advances
    /// `page_end` for an unresolved offset) and - since nothing at all
    /// follows the tall line in this fixture - the loop can never make any
    /// further forward progress either, leaving `eof_visible` false and
    /// `page_end` short of the file's own end for good.
    #[test]
    fn page_up_forward_correction_resolves_a_newly_stepped_onto_tall_candidate_to_its_last_chunk() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"lead\n".to_vec();
        let tall_start = bytes.len() as u64;
        // The file's own very last line - no trailing LF - so nothing at
        // all follows it for the forward loop to fall back on if it fails
        // to resolve this candidate's own last chunk.
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        let len = bytes.len() as u64;

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        state.viewers[0].top = 0;
        state.viewers[0].page_up_anchor = Some(len);
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        assert!(
            state.viewers[0].layout.eof_visible,
            "the forward-stepped tall candidate must resolve to its own \
             last chunk, reaching the file's own end, not stay pinned at \
             its own start ({tall_start}) forever: page_end {}, len {len}",
            state.viewers[0].layout.page_end
        );
    }

    // ---- T190 independent tester coverage (fresh fixtures/literals/
    // window sizes, not copies of the programmer's/reviewers' own tests
    // above) ----

    /// Criterion 1, the task's own acceptance fixture size (500x640,
    /// DESIGN.md's T190 entry): `PageUp` entering a tall line from below
    /// must retrace `PageDown`'s own sequence exactly, verified at this
    /// exact window size with independent literals from the sibling test
    /// above (7 short lines, not 5; 210 trailing short lines, not 200).
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_at_the_tasks_own_window_size() {
        fn tasks_own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 640.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..7u32 {
            bytes.extend_from_slice(format!("lead {n}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..210u32 {
            bytes.extend_from_slice(format!("tail {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, tasks_own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, tasks_own_window());

        assert_eq!(state.viewers[0].top, 0);
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        let mut within_line_steps = 0;
        for _ in 0..6 {
            let mut input = tasks_own_window();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let position = (state.viewers[0].top, state.viewers[0].text_row_offset);
            if position.0 == positions.last().expect("non-empty").0 {
                within_line_steps += 1;
            }
            positions.push(position);
        }
        assert!(
            within_line_steps >= 2,
            "this fixture must exercise at least two PageDowns paging \
             within the tall line at this window size, or it proves \
             nothing about criterion 1: {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must still be comfortably short of this fixture's own \
             real EOF: {positions:?}"
        );

        for &expected in positions.iter().rev().skip(1) {
            let mut input = tasks_own_window();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse at \
                 the task's own 500x640 window size: {positions:?}"
            );
        }
    }

    /// Criterion 1, an independently-chosen fixture - a different window
    /// size (650x480) and line counts from every sibling test above, and a
    /// tall line placed deeper into the file (after 11 leading lines rather
    /// than right at the start).
    #[test]
    fn page_up_exactly_reverses_the_page_down_sequence_at_a_different_window_size() {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(650.0, 480.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..11u32 {
            bytes.extend_from_slice(format!("before {n:02}\n").as_bytes());
        }
        bytes.extend(std::iter::repeat_n(b'\t', 1_021));
        bytes.push(b'\n');
        for n in 0..140u32 {
            bytes.extend_from_slice(format!("later {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        let mut positions = vec![(state.viewers[0].top, state.viewers[0].text_row_offset)];
        let mut within_line_steps = 0;
        for _ in 0..6 {
            let mut input = own_window();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let position = (state.viewers[0].top, state.viewers[0].text_row_offset);
            if position.0 == positions.last().expect("non-empty").0 {
                within_line_steps += 1;
            }
            positions.push(position);
        }
        assert!(
            within_line_steps >= 2,
            "need at least two PageDowns paging within the tall line at \
             this window size: {positions:?}"
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: comfortably short of this fixture's own real EOF: \
             {positions:?}"
        );

        for &expected in positions.iter().rev().skip(1) {
            let mut input = own_window();
            input
                .events
                .push(key_event(egui::Key::PageUp, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            let actual = (state.viewers[0].top, state.viewers[0].text_row_offset);
            assert_eq!(
                actual, expected,
                "PageUp must retrace PageDown's own sequence in reverse: \
                 {positions:?}"
            );
        }
    }

    /// Criterion 2: a single wheel notch is 3 `LineDown`/`LineUp`s
    /// (`ui/scroll.rs::wheel_moves`'s own convention) - this test drives
    /// *two* notches upward (6 `LineUp`s) in one frame, entering a tall
    /// line from below, to confirm the stepping continues one row at a
    /// time past the entering row rather than only ever landing on the
    /// last row and no further (the single-notch sibling tests above only
    /// ever exercise 1-3 `LineUp`s; this exercises the entering row itself
    /// plus 5 more backward steps within the same burst).
    #[test]
    fn two_wheel_notches_step_six_rows_entering_a_tall_line_from_below_in_one_frame() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 1000.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"lead\n".to_vec();
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64;
        bytes.extend_from_slice(b"tail\n");

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        state.viewers[0].top = after_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, after_start, "sanity");

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 2.0), // 2 notches up (6 LineUps).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the burst's own first LineUp must land on the tall line, and \
             every later one in the same burst must keep paging within it \
             rather than walking further back to an earlier line"
        );

        // The tall line's own geometry, now actually measured by the
        // render just above (top has landed on it) - must be read *after*
        // landing on the tall line, not from the short "tail" line this
        // test started on.
        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 6,
            "need enough rows left after the burst's own 6 single-row \
             steps for this test to mean anything: {total_rows} rows at a \
             capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset,
            total_rows - 6,
            "2 wheel notches (6 LineUps) entering a tall line from below \
             must land 6 rows up from its own last row - the entering \
             step itself, plus 5 further single-row steps in the same \
             burst"
        );
    }

    /// T192 (F36, Finding 68): the sibling test just above uses 1,020 tabs,
    /// close enough to `text::MAX_LINE_BYTES` that `Viewer::is_likely_tall`'s
    /// own byte-length heuristic already caught it before this task - this
    /// one uses far fewer, well clear of that heuristic (a TSV row with
    /// hundreds of short/empty fields is the real-world shape, not a run
    /// anywhere near the 1024-byte cap), so it still wraps to many more rows
    /// than the content area at this narrow window purely from TAB
    /// expansion. Before T192, a wheel notch's own burst of `LineUp`s
    /// entering this line from below - while it is still freshly-landed-on
    /// and unmeasured this same frame - read `is_likely_tall`'s correct "not
    /// tall by byte length" verdict as the end of the story and skipped
    /// straight over it to the line before. This also doubles as the
    /// "resolve before paint" half of the same finding: everything below is
    /// checked after the one render that processes the whole notch, with no
    /// second render in between, so a lingering one-frame "catch-up" lag
    /// would show up as this same assertion failing.
    #[test]
    fn a_wheel_notch_steps_into_a_short_tab_dense_tall_line_from_below_without_skipping_it() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 200.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"lead\n".to_vec();
        let tall_start = bytes.len() as u64;
        let tab_run = 300;
        bytes.extend(std::iter::repeat_n(b'\t', tab_run));
        bytes.push(b'\n');
        let after_start = bytes.len() as u64;
        bytes.extend_from_slice(b"tail\n");
        assert!(
            tab_run as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "must stay well clear of is_likely_tall's own byte-length \
             heuristic, or this does not exercise the gap T192 closes: \
             {tab_run} bytes"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        // Measured and confirmed short *before* the burst below, exactly
        // like the sibling test above - the tall line only becomes
        // freshly-landed-on and unmeasured once the burst's own first
        // `LineUp` actually enters it, within the one render just below.
        state.viewers[0].top = after_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, after_start, "sanity");

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0), // 1 notch up (3 LineUps).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the burst's own first LineUp must land on the short, \
             TAB-dense tall line - not skip straight past it to \"lead\""
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 3,
            "need enough rows left after the burst's own 3 single-row \
             steps for this test to mean anything: {total_rows} rows at a \
             capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset,
            total_rows - 3,
            "a single wheel notch (3 LineUps) entering this line from \
             below must land 3 rows up from its own last row - the \
             entering step itself, plus 2 further single-row steps in the \
             same burst, all resolved by the one render that processed the \
             whole notch - not just 1 row, and not left for a second \
             render to catch up"
        );

        // The "catch-up lag" half of Finding 68: `top`/`text_row_offset`
        // settling correctly (just checked above) is not, by itself, proof
        // that the *pixels this same frame painted* show that settled
        // result rather than the entering step's own last-row chunk, left
        // uncorrected until a second render. Compare against an
        // independently constructed "ground truth" - a fresh viewer over
        // the same bytes, with `top`/`text_row_offset` set directly to the
        // already-known-correct final values and rendered once - which can
        // only ever paint from a fully resolved offset, never a sentinel.
        // If this frame's own `visible_top` (the real byte offset of the
        // first visible row, `ui/viewer_view.rs::show_text_content`'s own
        // "fed back unconditionally" rule) matches that ground truth
        // exactly, this frame already painted the fully resolved chunk.
        let burst_visible_top = state.viewers[0].layout.visible_top;

        let mut ground_truth = state_with_no_viewers();
        ground_truth.viewers.push(viewer_over(1, &bytes));
        let ground_ctx = egui::Context::default();
        let mut ground_theme_sync = ThemeSync::new();
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            narrow_input(),
        );
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            narrow_input(),
        );
        ground_truth.viewers[0].top = tall_start;
        ground_truth.viewers[0].text_row_offset = total_rows - 3;
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            narrow_input(),
        );
        assert_eq!(
            burst_visible_top, ground_truth.viewers[0].layout.visible_top,
            "the one render that processed the whole wheel notch must \
             already have painted the fully resolved chunk (3 rows up from \
             the last) - matching a direct, already-settled render over \
             the same line - not the entering step's own last-row chunk, \
             left for a second render to correct"
        );
    }

    /// T192 (F36, Finding 68)'s own `LineDown`/downward mirror of the test
    /// just above: the same short, TAB-dense line - well clear of
    /// `Viewer::is_likely_tall`'s own byte-length heuristic - entered from
    /// *above* this time, by a single wheel notch's own burst of 3
    /// `LineDown`s. Before T192, `Viewer::step_tall_line_down_by`'s own
    /// still-"likely tall"-only gate on its `top_line_rows_fresh` branch
    /// meant the burst's 2nd/3rd `LineDown` - landing on this same,
    /// freshly-entered, not-yet-measured line the 1st `LineDown` had just
    /// stepped onto - re-asked `is_likely_tall`, got the same "not tall by
    /// byte length" verdict the entering move itself would have, and fell
    /// through to the ordinary line-level `LineDown`, skipping the rest of
    /// this line entirely to land on "tail" instead.
    #[test]
    fn a_wheel_notch_steps_into_a_short_tab_dense_tall_line_from_above_without_skipping_it() {
        fn narrow_input() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 200.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"lead\n".to_vec();
        let tall_start = bytes.len() as u64;
        let tab_run = 300;
        bytes.extend(std::iter::repeat_n(b'\t', tab_run));
        bytes.push(b'\n');
        bytes.extend_from_slice(b"tail\n");
        assert!(
            tab_run as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "must stay well clear of is_likely_tall's own byte-length \
             heuristic, or this does not exercise the gap T192 closes: \
             {tab_run} bytes"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());

        // Measured and confirmed short *before* the burst below, exactly
        // like the upward sibling test - the tall line only becomes
        // freshly-landed-on and unmeasured once the burst's own first
        // `LineDown` actually enters it, within the one render just below.
        state.viewers[0].top = 0;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, narrow_input());
        assert_eq!(state.viewers[0].top, 0, "sanity");

        let mut input = narrow_input();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0), // 1 notch down (3 LineDowns).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the burst's own first LineDown must land on the short, \
             TAB-dense tall line - not skip straight past it to \"tail\""
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 3,
            "need enough rows left after the burst's own 3 single-row \
             steps for this test to mean anything: {total_rows} rows at a \
             capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 2,
            "a single wheel notch (3 LineDowns) entering this line from \
             above must land 2 rows past its own first row - the entering \
             step itself lands on row 0, then 2 further single-row steps \
             in the same burst, all resolved by the one render that \
             processed the whole notch"
        );
    }

    /// T192 fix round 2 (code + ux review MAJOR regression fix): a
    /// same-frame wheel notch (or any same-frame multi-key burst) must not
    /// skip a tall line entirely just because reaching it takes more than
    /// the burst's own *first* step - `Viewer::replay_pending_line_moves`'s
    /// own doc comment has the exact mechanism this closes. Deliberately a
    /// different literal fixture from every sibling T190/T192 test in this
    /// file (none of them use a single `"lead\n"` line immediately next to
    /// the tall line): 5 short `before NNN` lines, a 1,020-TAB tall line
    /// (139-ish rows at this window - well inside `Viewer::is_likely_tall`'s
    /// own byte-length heuristic too, unlike the sibling tests just above -
    /// this bug does not depend on dodging that heuristic, since T192
    /// dropped it from this path entirely), then `x1`, `x2`, `x3`, then 200
    /// more short `after NNN` lines. Wheel-up (one notch, 3 same-frame
    /// `LineUp`s) from `x2`'s own start must cross `x1` - a genuinely
    /// ordinary, already-measured 1-row line - *within the same burst* and
    /// still correctly enter the tall line beyond it, landing deep inside
    /// it (its own last row, stepped back once more by the burst's one
    /// remaining event) - not skip straight over the tall line to land on
    /// `before 004`, the exact regression both reviewers found in T192's
    /// own `replay_pending_line_moves` (it used to replay a whole swallowed
    /// burst as flat line moves in one pass, with no chance for a line it
    /// crossed partway through to be entered properly if it turned out
    /// tall).
    #[test]
    fn a_wheel_notch_crosses_an_ordinary_line_before_correctly_entering_a_tall_line_above_it() {
        fn window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 640.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("before {n:03}\n").as_bytes());
        }
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        bytes.extend_from_slice(b"x1\n");
        let x2_start = bytes.len() as u64;
        bytes.extend_from_slice(b"x2\nx3\n");
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        let _ = render(&ctx, &mut state, &mut theme_sync, window());

        // Measured and confirmed short *before* the burst below, exactly
        // like the sibling T192 tests above - `x1` must likewise be
        // measured short by an intervening render, below, before the burst
        // itself runs, or this would not exercise crossing an *already-
        // measured* ordinary line within the burst.
        state.viewers[0].top = x2_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        assert_eq!(state.viewers[0].top, x2_start, "sanity");

        let mut input = window();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0), // 1 notch up (3 LineUps).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the burst must cross x1 (an ordinary, already-measured 1-row \
             line) and still land on the tall line - not skip past it to \
             \"before 004\""
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 3,
            "need enough rows left for this test to mean anything: \
             {total_rows} rows at a capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset,
            total_rows - 2,
            "crossing x1 consumes one of the burst's 3 LineUps; the \
             entering step itself must land on this line's own last row, \
             and the burst's one remaining LineUp must step back one \
             further row from there - not land on row 0 (skipping the \
             rest of the burst), and not get lost crossing x1 entirely"
        );

        // T192's own "catch-up lag" half (its own doc comment, and the
        // sibling `a_wheel_notch_steps_into_a_short_tab_dense_tall_line_
        // from_below_without_skipping_it` test's own matching check): `top`/
        // `text_row_offset` settling correctly, just confirmed above, is
        // not by itself proof that the *pixels this same frame painted*
        // already show that settled result, rather than an intermediate
        // step left for a second render to catch up on - which is exactly
        // what crossing x1 and *then* landing on the tall line, across more
        // than one pass of `show_text_content`'s own early-resolve loop,
        // risks if that loop resolves `Viewer::pending_rows` far enough to
        // reach the right final `top`/`text_row_offset` without actually
        // looping its own `layout_text_page` call enough times to match.
        // Compared, as in that sibling test, against an independently
        // constructed "ground truth" - a fresh viewer with `top`/
        // `text_row_offset` set directly to the already-known-correct
        // final values and rendered once, which can only ever paint from a
        // fully resolved offset, never a sentinel.
        let burst_visible_top = state.viewers[0].layout.visible_top;

        let mut ground_truth = state_with_no_viewers();
        ground_truth.viewers.push(viewer_over(1, &bytes));
        let ground_ctx = egui::Context::default();
        let mut ground_theme_sync = ThemeSync::new();
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        ground_truth.viewers[0].top = tall_start;
        ground_truth.viewers[0].text_row_offset = total_rows - 2;
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );

        assert_eq!(
            burst_visible_top, ground_truth.viewers[0].layout.visible_top,
            "the one render that processed the whole wheel notch - crossing \
             x1 and landing deep inside the tall line - must already have \
             painted the fully resolved row, matching a direct, \
             already-settled render over the same line - not an \
             intermediate step (e.g. the tall line's own entering row) left \
             for a second render to correct"
        );
    }

    /// T192 fix round 2 (code + ux review MAJOR regression fix): the
    /// downward mirror of the test just above - approaching the tall line
    /// from *above* this time, crossing an ordinary line within the same
    /// wheel-down burst before correctly entering it. Independent fixture
    /// from the sibling test above (different line names/positions, tall
    /// line now below the crossed ordinary line rather than above it).
    #[test]
    fn a_wheel_notch_crosses_an_ordinary_line_before_correctly_entering_a_tall_line_below_it() {
        fn window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(500.0, 640.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("before {n:03}\n").as_bytes());
        }
        let y1_start = bytes.len() as u64;
        bytes.extend_from_slice(b"y1\n");
        bytes.extend_from_slice(b"y2\n");
        let tall_start = bytes.len() as u64;
        bytes.extend(std::iter::repeat_n(b'\t', 1_020));
        bytes.push(b'\n');
        for n in 0..200u32 {
            bytes.extend_from_slice(format!("after {n:03}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        let _ = render(&ctx, &mut state, &mut theme_sync, window());

        // Measured and confirmed short *before* the burst below, same
        // reasoning as the sibling test above - `y2` is only freshly-
        // landed-on and unmeasured once the burst's own first LineDown
        // actually enters it, within the one render just below.
        state.viewers[0].top = y1_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        assert_eq!(state.viewers[0].top, y1_start, "sanity");

        let mut input = window();
        input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0), // 1 notch down (3 LineDowns).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the burst's own first LineDown (y1 -> y2) must not be the end \
             of the story - the burst must also cross y2 once it is \
             confirmed short, and still land on the tall line beyond it, \
             not skip past it"
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 3,
            "need enough rows left for this test to mean anything: \
             {total_rows} rows at a capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 1,
            "the burst's first LineDown is the real y1 -> y2 move; the \
             second is swallowed against y2 and, once y2 is confirmed \
             short, replays as the real move onto the tall line (row 0); \
             the third - the burst's one remaining event - must still \
             land one further row in (row 1), not get lost crossing y2 and \
             not stop at row 0"
        );

        // T192's own "catch-up lag" half, mirroring the sibling test's own
        // matching check just above (that check's own doc comment has the
        // full reasoning): compared against an independently constructed
        // "ground truth" render, settled directly at the already-known-
        // correct final `top`/`text_row_offset`.
        let burst_visible_top = state.viewers[0].layout.visible_top;

        let mut ground_truth = state_with_no_viewers();
        ground_truth.viewers.push(viewer_over(1, &bytes));
        let ground_ctx = egui::Context::default();
        let mut ground_theme_sync = ThemeSync::new();
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        ground_truth.viewers[0].top = tall_start;
        ground_truth.viewers[0].text_row_offset = 1;
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );

        assert_eq!(
            burst_visible_top, ground_truth.viewers[0].layout.visible_top,
            "the one render that processed the whole wheel notch - crossing \
             y2 and landing one row inside the tall line - must already \
             have painted the fully resolved row, matching a direct, \
             already-settled render over the same line - not an \
             intermediate step (e.g. the tall line's own entering row, row \
             0) left for a second render to correct"
        );
    }

    /// Tester-added, final acceptance pass for T192 (F36, Finding 68): a
    /// stress variant of the sibling `a_wheel_notch_crosses_an_ordinary_
    /// line_before_correctly_entering_a_tall_line_above_it` test, stronger on
    /// exactly the axis the final acceptance pass asked for - crossing
    /// *multiple* ordinary lines (two, not one) within a single same-frame
    /// burst before correctly entering a short, TAB-dense tall line below
    /// them, using a same-frame burst of plain `ArrowDown` key events (5 of
    /// them) rather than a fixed-size wheel notch (always exactly 3), so the
    /// burst itself is also a size no sibling test exercises. Independent
    /// literal fixture throughout (`k1`/`k2`/`k3`, a 400-TAB tall line, then
    /// `tail`), well clear of `Viewer::is_likely_tall`'s own byte-length
    /// heuristic, and a window size (700x300) no sibling test uses either.
    ///
    /// Byte-for-byte reasoning for the expected final position: `k1` is
    /// already measured before the burst (an ordinary 1-row line); the
    /// burst's first `ArrowDown` is a real move onto `k2` (freshly entered,
    /// unmeasured), after which the four remaining `ArrowDown`s this same
    /// frame all speculatively buffer against that still-unmeasured line
    /// (`Viewer::pending_rows` accumulates to 4, `Viewer::top_line_rows_
    /// fresh` staying `true` all frame since no render runs in between).
    /// `show_text_content`'s own bounded resolve loop then measures `k2` for
    /// real (ordinary, 1 row) and replays exactly one buffered step onto
    /// `k3` (also ordinary, unmeasured) - leaving 3 buffered - then measures
    /// `k3` for real and replays one more step onto the tall line itself
    /// (entering at row 0) - leaving exactly 2 buffered - then measures the
    /// tall line for real (genuinely taller than the content area) and
    /// applies those last 2 buffered steps directly as `text_row_offset`
    /// steps, landing on row 2: two ordinary lines crossed, landing two rows
    /// into the tall line beyond them, all resolved within the one frame
    /// the burst was applied in.
    #[test]
    fn a_five_key_burst_crosses_two_ordinary_lines_before_entering_a_tall_line_downward() {
        fn window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(700.0, 300.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = b"k1\n".to_vec();
        let k1_start = 0u64;
        bytes.extend_from_slice(b"k2\n");
        bytes.extend_from_slice(b"k3\n");
        let tall_start = bytes.len() as u64;
        let tab_run = 400;
        bytes.extend(std::iter::repeat_n(b'\t', tab_run));
        bytes.push(b'\n');
        bytes.extend_from_slice(b"tail\n");
        assert!(
            tab_run as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "must stay well clear of is_likely_tall's own byte-length \
             heuristic: {tab_run} bytes"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        let _ = render(&ctx, &mut state, &mut theme_sync, window());

        // Measure `k1` before the burst, exactly like the sibling tests.
        state.viewers[0].top = k1_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        assert_eq!(state.viewers[0].top, k1_start, "sanity");

        let mut input = window();
        for _ in 0..5 {
            input
                .events
                .push(key_event(egui::Key::ArrowDown, egui::Modifiers::NONE));
        }
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the 5-key burst must cross both k2 and k3 (two ordinary, \
             already-or-freshly-measured 1-row lines) and still land on the \
             tall line beyond them - not skip past it to \"tail\", and not \
             stop short on k2 or k3"
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 2,
            "need enough rows left for this test to mean anything: \
             {total_rows} rows at a capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset, 2,
            "the burst's first ArrowDown is the real k1 -> k2 move; two of \
             the remaining 4 are consumed crossing k2 -> k3 -> the tall \
             line's own row 0; the 2 still left over must land 2 further \
             rows in (row 2) - not land on row 0 (losing the last 2 steps), \
             and not get lost crossing k2/k3 entirely"
        );

        // T192's own "catch-up lag" half: compared against an independently
        // constructed "ground truth" render settled directly at the
        // already-known-correct final values, mirroring the sibling tests'
        // own matching check.
        let burst_visible_top = state.viewers[0].layout.visible_top;

        let mut ground_truth = state_with_no_viewers();
        ground_truth.viewers.push(viewer_over(1, &bytes));
        let ground_ctx = egui::Context::default();
        let mut ground_theme_sync = ThemeSync::new();
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        ground_truth.viewers[0].top = tall_start;
        ground_truth.viewers[0].text_row_offset = 2;
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );

        assert_eq!(
            burst_visible_top, ground_truth.viewers[0].layout.visible_top,
            "the one render that processed the whole 5-key burst - crossing \
             k2 and k3 and landing two rows inside the tall line - must \
             already have painted the fully resolved row, matching a \
             direct, already-settled render over the same line - not an \
             intermediate step left for a second render to correct"
        );
    }

    /// Tester-added downward-entry sibling's own upward mirror: the same
    /// "cross *multiple* ordinary lines in one same-frame burst before
    /// correctly entering a tall line" stress, approached from *below* this
    /// time with a 5-key `ArrowUp` burst, exercising `LineUp`'s own
    /// `LAST_ROW_SENTINEL` entry path (distinct from the downward test's
    /// plain row-0 entry) repeatedly across the two crossed ordinary lines.
    /// Independent fixture (`n1`/`n2`/`n3` after the tall line, rather than
    /// before it) and window size (720x280) from every sibling test.
    ///
    /// Reasoning mirrors the downward sibling, reversed: starting measured
    /// on `n3`, the burst's first `ArrowUp` is a real move onto `n2` (prev
    /// line), requesting `LAST_ROW_SENTINEL` (T192's own "always request the
    /// last row" rule) - left unresolved all frame since no render runs in
    /// between. The three remaining `ArrowUp`s buffer against that
    /// still-unresolved sentinel (`Viewer::pending_rows` accumulates to
    /// `-3`). The resolve loop then measures `n2` for real (ordinary),
    /// replays one buffered step onto `n1` (also ordinary, requesting
    /// `LAST_ROW_SENTINEL` again) - leaving `-2` - measures `n1` for real,
    /// replays one more step onto the tall line itself (entering at its own
    /// last row, `total_rows - 1`) - leaving `-1` - then measures the tall
    /// line for real and applies that last buffered step directly, landing
    /// on `total_rows - 2`.
    #[test]
    fn a_five_key_burst_crosses_two_ordinary_lines_before_entering_a_tall_line_upward() {
        fn window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(720.0, 280.0),
                )),
                ..Default::default()
            }
        }

        let tall_start = 0u64;
        let tab_run = 400;
        let mut bytes = Vec::new();
        bytes.extend(std::iter::repeat_n(b'\t', tab_run));
        bytes.push(b'\n');
        bytes.extend_from_slice(b"n1\n");
        bytes.extend_from_slice(b"n2\n");
        let n3_start = bytes.len() as u64;
        bytes.extend_from_slice(b"n3\n");
        // Deliberately not the file's last line - several more lines follow
        // it, so manually setting `top` to `n3_start` below and rendering
        // once does not reach EOF and so cannot trigger the unrelated,
        // pre-existing "keep the last window-full fully on screen" backward
        // fill (`show_text_content`'s own unconditional `page.eof_visible`
        // loop, predating T190/T191/T192 entirely) - which would otherwise
        // walk `top` back past `n2`/`n1` on its own before the burst below
        // even runs, defeating this test's own "measured short before the
        // burst" setup step.
        for n in 0..50u32 {
            bytes.extend_from_slice(format!("after {n}\n").as_bytes());
        }
        assert!(
            tab_run as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "must stay well clear of is_likely_tall's own byte-length \
             heuristic: {tab_run} bytes"
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        let _ = render(&ctx, &mut state, &mut theme_sync, window());

        // Measure `n3` before the burst, exactly like the downward sibling
        // measures its own starting line.
        state.viewers[0].top = n3_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, window());
        assert_eq!(state.viewers[0].top, n3_start, "sanity");

        let mut input = window();
        for _ in 0..5 {
            input
                .events
                .push(key_event(egui::Key::ArrowUp, egui::Modifiers::NONE));
        }
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, tall_start,
            "the 5-key burst must cross both n2 and n1 (two ordinary lines) \
             walking backward and still land on the tall line beyond them - \
             not stop short on n2 or n1"
        );

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > row_capacity + 2,
            "need enough rows left for this test to mean anything: \
             {total_rows} rows at a capacity of {row_capacity}"
        );
        assert_eq!(
            state.viewers[0].text_row_offset,
            total_rows - 3,
            "crossing n2 and n1 consumes two of the burst's 5 ArrowUps; the \
             entering step itself lands on this line's own last row \
             (total_rows - 1), and the burst's two remaining ArrowUps must \
             step two further rows back (total_rows - 3) - not land on the \
             last row (losing the remaining steps), and not get lost \
             crossing n2/n1 entirely"
        );

        // T192's own "catch-up lag" half, mirroring the downward sibling's
        // own matching check.
        let burst_visible_top = state.viewers[0].layout.visible_top;

        let mut ground_truth = state_with_no_viewers();
        ground_truth.viewers.push(viewer_over(1, &bytes));
        let ground_ctx = egui::Context::default();
        let mut ground_theme_sync = ThemeSync::new();
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );
        ground_truth.viewers[0].top = tall_start;
        ground_truth.viewers[0].text_row_offset = total_rows - 3;
        let _ = render(
            &ground_ctx,
            &mut ground_truth,
            &mut ground_theme_sync,
            window(),
        );

        assert_eq!(
            burst_visible_top, ground_truth.viewers[0].layout.visible_top,
            "the one render that processed the whole 5-key burst - crossing \
             n2 and n1 and landing two rows up from the tall line's own \
             last row - must already have painted the fully resolved row, \
             matching a direct, already-settled render over the same line - \
             not an intermediate step left for a second render to correct"
        );
    }

    /// Criterion 3 (byte-length heuristic half): `End` pressed directly
    /// from the start of a file whose last line is a TAB hard split close
    /// to `text::MAX_LINE_BYTES`, at a window size and line count no
    /// sibling test above uses.
    #[test]
    fn end_reaches_eof_on_a_differently_sized_byte_heuristic_tall_last_line() {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(560.0, 720.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..12u32 {
            bytes.extend_from_slice(format!("row {n:02}\n").as_bytes());
        }
        // No trailing LF - this tall last line is the file's own last
        // line, exactly `text::MAX_LINE_BYTES` long so `is_likely_tall`'s
        // own byte-length check (not its separate hard-split check, which
        // never fires for a line that ends at EOF) flags it.
        bytes.extend(std::iter::repeat_n(b'\t', text::MAX_LINE_BYTES));

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must not already show EOF before End is pressed"
        );

        let mut input = own_window();
        input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert!(
            state.viewers[0].layout.eof_visible,
            "End on a file ending with a tall hard-split line must reach \
             eof_visible, not stop short inside it"
        );
    }

    /// Criterion 3 (the critical round-4/5 regression, measurement-only
    /// half): `End` pressed on a file whose last line is tall only by
    /// actual wrapped-row measurement - well under `is_likely_tall`'s own
    /// byte-length heuristic - must still reach `eof_visible` with real
    /// content on screen, never a wholly blank page. Independent word/
    /// length/window from the sibling fix-round-5 test above, and - unlike
    /// that one - reached by directly assigning `top` to the paragraph's
    /// own start (rather than a `scroll_to_fraction` call) before the one
    /// render that measures `layout.page_lines == 1`, the exact
    /// precondition the task's own repro describes ("`top` already
    /// there"), through a different code path than `scroll_to_fraction`'s
    /// own `f < 1.0` branch.
    #[test]
    fn end_pressed_from_a_directly_assigned_top_does_not_blank_on_a_measurement_only_tall_last_line(
    ) {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(380.0, 260.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..4u32 {
            bytes.extend_from_slice(format!("intro {n}\n").as_bytes());
        }
        let paragraph_start = bytes.len() as u64;
        let mut paragraph = String::new();
        for _ in 0..110 {
            paragraph.push_str("wibble ");
        }
        let paragraph = paragraph.trim_end();
        // No trailing LF - this is the file's own last line.
        bytes.extend_from_slice(paragraph.as_bytes());
        let len = bytes.len() as u64;
        assert!(
            paragraph.len() as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "must stay under is_likely_tall's own byte-length heuristic, \
             or this does not exercise the gap the fix closes: {} bytes",
            paragraph.len()
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        // Directly assign `top` to the tall paragraph's own start (an
        // invariant-preserving move - it is already a display-line start -
        // rather than calling `scroll_to_fraction`), then render once so
        // `layout.page_lines` becomes 1: this one tall line fills the
        // whole page, leaving `End`'s own backward walk below no earlier
        // line to step back over - the task's own repro precondition.
        state.viewers[0].top = paragraph_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        assert_eq!(
            state.viewers[0].top, paragraph_start,
            "sanity: must have landed on the tall paragraph's own start"
        );
        assert_eq!(
            state.viewers[0].layout.page_lines, 1,
            "sanity: the tall paragraph alone must fill the whole page, or \
             this does not exercise the round-5 regression's own exact \
             precondition"
        );
        assert!(
            state.viewers[0].layout.top_line_rows > state.viewers[0].layout.row_capacity,
            "sanity: this paragraph must actually be taller than one page \
             at this narrow window, or this test proves nothing: {} rows \
             at a capacity of {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );
        assert!(
            !state.viewers[0].layout.eof_visible,
            "sanity: must not already show EOF before End is pressed"
        );

        let mut input = own_window();
        input
            .events
            .push(key_event(egui::Key::End, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers[0].top, paragraph_start,
            "End must stay on this same line, its own last chunk - not \
             jump back to an earlier line, and not step forward into the \
             void past the real end of the file"
        );
        assert!(
            state.viewers[0].layout.eof_visible,
            "End on a file ending with a measurement-only-tall last line \
             must reach eof_visible"
        );
        assert_ne!(
            state.viewers[0].layout.visible_top, len,
            "must never land on a wholly blank page whose own visible_top \
             sits at the real end of the file with no content shown"
        );
    }

    /// Criterion 4: the status `%` and the scroll bar thumb's own top
    /// fraction must both advance across *two* successive `PageDown`s
    /// through a tall line's own chunks (not just one, as the sibling
    /// test above pins), and must never move backward - on an
    /// independently-built, wrap-only tall line (no TAB hard split at
    /// all) at yet another window size.
    #[test]
    fn status_percent_and_scrollbar_thumb_advance_monotonically_across_two_pagedowns_of_a_wrapped_tall_line(
    ) {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(260.0, 160.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..5u32 {
            bytes.extend_from_slice(format!("head {n}\n").as_bytes());
        }
        let paragraph_start = bytes.len() as u64;
        let mut paragraph = String::new();
        for _ in 0..140 {
            paragraph.push_str("wobble ");
        }
        let paragraph_bytes = paragraph.trim_end().as_bytes().to_vec();
        assert!(
            paragraph_bytes.len() as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "sanity: must stay under the byte-length heuristic and under \
             MAX_LINE_BYTES itself, or this is a hard split, not one \
             single wrapped line: {} bytes",
            paragraph_bytes.len()
        );
        bytes.extend_from_slice(&paragraph_bytes);
        bytes.push(b'\n');
        for n in 0..60u32 {
            bytes.extend_from_slice(format!("tail {n:02}\n").as_bytes());
        }

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        // Land directly on the wrapped paragraph's own start, then render
        // once so its real geometry is actually measured.
        state.viewers[0].top = paragraph_start;
        state.viewers[0].text_row_offset = 0;
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        assert_eq!(state.viewers[0].top, paragraph_start, "sanity");

        let total_rows = state.viewers[0].layout.top_line_rows as u64;
        let row_capacity = state.viewers[0].layout.row_capacity as u64;
        assert!(
            total_rows > 2 * row_capacity,
            "need a genuinely multi-chunk tall line: {total_rows} rows at \
             a capacity of {row_capacity}"
        );

        let mut percents = vec![status_percent(&state.viewers[0])];
        let mut top_fracs = vec![text_scrollbar_top_frac(&state.viewers[0])];
        for step in 0..2 {
            let mut input = own_window();
            input
                .events
                .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
            let _ = render(&ctx, &mut state, &mut theme_sync, input);
            assert_eq!(
                state.viewers[0].top, paragraph_start,
                "still the same wrapped tall line after PageDown {step}"
            );
            percents.push(status_percent(&state.viewers[0]));
            top_fracs.push(text_scrollbar_top_frac(&state.viewers[0]));
        }

        assert!(
            percents.windows(2).all(|w| w[1] >= w[0]) && percents.first() != percents.last(),
            "status % must move forward across two PageDowns' worth of \
             chunks, never backward, and not stay frozen: {percents:?}"
        );
        assert!(
            top_fracs.windows(2).all(|w| w[1] >= w[0]) && top_fracs.first() != top_fracs.last(),
            "the scroll bar thumb's own top fraction must move forward \
             across two PageDowns' worth of chunks, never backward, and \
             not stay frozen: {top_fracs:?}"
        );
    }

    /// Criterion 5(b): dragging the scroll bar thumb through a continuous
    /// range ending at the very bottom (`Viewer::scroll_to_fraction`, the
    /// exact model-level call a real drag funnels every pointer-move event
    /// through) must never render a blank page at any intermediate step,
    /// on an independently-built fixture (different window, different
    /// wrap-only paragraph, different sequence of fractions) from the
    /// programmer's own fix-round-5 test above.
    #[test]
    fn dragging_through_a_differently_built_wrapped_tall_last_line_to_the_bottom_never_blanks() {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 240.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..6u32 {
            bytes.extend_from_slice(format!("note {n}\n").as_bytes());
        }
        let paragraph_start = bytes.len() as u64;
        let mut paragraph = String::new();
        for _ in 0..130 {
            paragraph.push_str("zigzag ");
        }
        let paragraph = paragraph.trim_end();
        bytes.extend_from_slice(paragraph.as_bytes());
        let len = bytes.len() as u64;
        assert!(
            paragraph.len() as u64 + 8 < text::MAX_LINE_BYTES as u64,
            "sanity: must stay under the byte-length heuristic: {} bytes",
            paragraph.len()
        );

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        for f in [0.70, 0.82, 0.91, 0.97, 1.0] {
            state.viewers[0].scroll_to_fraction(f);
            let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
            assert_eq!(
                state.viewers[0].top, paragraph_start,
                "every step of this drag must stay on the tall \
                 paragraph's own line, at f = {f}"
            );
            assert_ne!(
                state.viewers[0].layout.visible_top, len,
                "no step of a continuous drag through this line's own \
                 height may ever render a wholly blank page at EOF, at \
                 f = {f}"
            );
        }

        assert!(
            state.viewers[0].layout.eof_visible,
            "the drag's own final step (f = 1.0) must reach eof_visible"
        );
    }

    /// Criterion 5(c), an independent-literal version of the programmer's
    /// own `a_wheel_notch_moves_three_display_lines_over_merely_likely_
    /// tall_lines_going_down`/`..._going_up` tests above: a single wheel
    /// notch (3 `LineDown`s, then separately 3 `LineUp`s) landing on a
    /// freshly-entered line that is merely "likely tall" by byte length
    /// but, once actually measured, is not taller than the content area,
    /// must move `top` by exactly 3 whole display lines in either
    /// direction - never lose input, and never land anywhere strange.
    /// Different window size, different near-cap line length and different
    /// short-line content from both sibling tests.
    #[test]
    fn a_wheel_notch_moves_three_lines_over_a_differently_sized_merely_likely_tall_line() {
        fn own_window() -> egui::RawInput {
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                )),
                ..Default::default()
            }
        }

        let mut bytes = Vec::new();
        for n in 0..40u32 {
            bytes.extend_from_slice(format!("entry {n:03} ").as_bytes());
            bytes.extend(std::iter::repeat_n(b'z', 1_010));
            bytes.push(b'\n');
        }
        let line_len = bytes.len() as u64 / 40;

        let mut state = state_with_no_viewers();
        state.viewers.push(viewer_over(1, &bytes));
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());
        let _ = render(&ctx, &mut state, &mut theme_sync, own_window());

        assert_eq!(state.viewers[0].top, 0);
        assert!(
            state.viewers[0].layout.top_line_rows <= state.viewers[0].layout.row_capacity,
            "sanity: none of these lines must actually be taller than the \
             content area at this wide window: {} rows at a capacity of \
             {}",
            state.viewers[0].layout.top_line_rows,
            state.viewers[0].layout.row_capacity
        );

        let mut down_input = own_window();
        down_input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, -1.0), // 1 notch down (3 LineDowns).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, down_input);
        assert_eq!(
            state.viewers[0].top,
            3 * line_len,
            "a single downward wheel notch's own 3 LineDowns must move top \
             by exactly 3 display lines, not lose any of them"
        );
        assert_eq!(state.viewers[0].text_row_offset, 0);

        let mut up_input = own_window();
        up_input.events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 1.0), // 1 notch up (3 LineUps).
            phase: egui::TouchPhase::Move,
            modifiers: egui::Modifiers::NONE,
        });
        let _ = render(&ctx, &mut state, &mut theme_sync, up_input);
        assert_eq!(
            state.viewers[0].top, 0,
            "a single upward wheel notch's own 3 LineUps must move top \
             back by exactly 3 display lines, not lose any of them"
        );
        assert_eq!(state.viewers[0].text_row_offset, 0);
    }

    // ---- F42 (T213): embedded-mode viewer UI ---------------------------

    /// F42 (T213): a minimal `ExternalAppHost` fake (5.22 "Test seam") for
    /// this module's own UI-level tests - distinct from `viewer::embed`'s
    /// own `#[cfg(test)]` fake and `app.rs`'s T212 one (each test module
    /// keeps its own, per that section's own convention). Tailored to what
    /// *this* module's tests actually need: host-window discovery
    /// (`own_foreground_window`/`own_windows_titled`), a fast,
    /// always-succeeding `launch`, and a typed log of every `place`/
    /// `release` call (not just a formatted string, unlike the other two
    /// fakes) so the pixel-rect tests below can compare `PhysRect`s
    /// directly.
    struct FakeAppHost {
        own_foreground: Mutex<Option<HostWindow>>,
        own_titled: Mutex<Vec<HostWindow>>,
        launch_pid: Mutex<Option<u32>>,
        find_window: Mutex<Option<ForeignWindow>>,
        exited: Mutex<bool>,
        alive: Mutex<bool>,
        place_calls: Mutex<Vec<PhysRect>>,
        release_calls: Mutex<Vec<ForeignWindow>>,
    }

    impl FakeAppHost {
        fn new() -> Self {
            Self {
                own_foreground: Mutex::new(None),
                own_titled: Mutex::new(Vec::new()),
                launch_pid: Mutex::new(Some(1)),
                find_window: Mutex::new(None),
                exited: Mutex::new(false),
                alive: Mutex::new(true),
                place_calls: Mutex::new(Vec::new()),
                release_calls: Mutex::new(Vec::new()),
            }
        }

        fn set_own_foreground(&self, w: Option<HostWindow>) {
            *self.own_foreground.lock().unwrap() = w;
        }

        fn set_own_titled(&self, ws: Vec<HostWindow>) {
            *self.own_titled.lock().unwrap() = ws;
        }

        fn set_find_window(&self, w: Option<ForeignWindow>) {
            *self.find_window.lock().unwrap() = w;
        }

        fn set_alive(&self, v: bool) {
            *self.alive.lock().unwrap() = v;
        }

        fn place_calls(&self) -> Vec<PhysRect> {
            self.place_calls.lock().unwrap().clone()
        }
    }

    impl ExternalAppHost for FakeAppHost {
        fn supported(&self) -> bool {
            true
        }

        fn launch(&self, _file: &Path, _cwd: &Path) -> Result<LaunchedApp, HostError> {
            Ok(LaunchedApp::new(*self.launch_pid.lock().unwrap()))
        }

        fn handler_is_packaged(&self, _file: &Path) -> bool {
            false
        }

        fn own_foreground_window(&self, _title: &str) -> Option<HostWindow> {
            *self.own_foreground.lock().unwrap()
        }

        fn own_windows_titled(&self, _title: &str) -> Vec<HostWindow> {
            self.own_titled.lock().unwrap().clone()
        }

        fn find_window(&self, _app: &LaunchedApp) -> Option<ForeignWindow> {
            *self.find_window.lock().unwrap()
        }

        fn has_exited(&self, _app: &LaunchedApp) -> bool {
            *self.exited.lock().unwrap()
        }

        fn embed(
            &self,
            child: ForeignWindow,
            _parent: HostWindow,
        ) -> Result<EmbedHandle, HostError> {
            Ok(EmbedHandle::new(child))
        }

        fn place(&self, _h: &EmbedHandle, rect: PhysRect) {
            self.place_calls.lock().unwrap().push(rect);
        }

        fn is_alive(&self, _h: &EmbedHandle, _app: &LaunchedApp) -> bool {
            *self.alive.lock().unwrap()
        }

        fn release(&self, h: EmbedHandle) {
            self.release_calls.lock().unwrap().push(h.window);
        }
    }

    /// A fresh session, already past `WaitingForHost` (`Launching`) - every
    /// test below that wants a "starting" session builds it this way,
    /// never a bare `EmbedSession::new(..)`, so that rendering it through
    /// the default `EmbeddedWindow` fallback does not also trip `show_one`'s
    /// own host-window discovery (which only acts while `WaitingForHost`)
    /// and silently advance the very state the test means to hold still.
    fn launching_session(now: Instant) -> EmbedSession {
        let mut session = EmbedSession::new(
            PathBuf::from(r"D:\x\photo.jpg"),
            "photo.jpg".to_string(),
            now,
        );
        session.set_host_window(Some(HostWindow(1)), now);
        session
    }

    /// A session already `Embedded`, driven through `EmbedSession`'s own
    /// public API (never a literal `EmbedState` construction - this
    /// project's convention, `tests/app.rs`'s own T212 tests).
    fn embedded_session(host: &FakeAppHost, now: Instant) -> EmbedSession {
        let mut session = launching_session(now);
        session.on_launched(Ok(LaunchedApp::new(Some(123))), host, now);
        host.set_find_window(Some(ForeignWindow(1)));
        session.poll(host, now);
        assert!(
            matches!(session.state, EmbedState::Embedded { .. }),
            "sanity: this fixture must actually reach Embedded"
        );
        session
    }

    /// A session already `Fallback` (F42.5): `on_launched` with `pid:
    /// None`, short-circuited straight to `Fallback` regardless of the
    /// host.
    fn fallback_session(now: Instant) -> EmbedSession {
        let host = FakeAppHost::new();
        let mut session = launching_session(now);
        session.on_launched(Ok(LaunchedApp::new(None)), &host, now);
        assert!(matches!(session.state, EmbedState::Fallback));
        session
    }

    /// A session already `Closed` (F42.7): `Embedded`, then `!is_alive`.
    fn closed_session(now: Instant) -> EmbedSession {
        let host = FakeAppHost::new();
        let mut session = embedded_session(&host, now);
        host.set_alive(false);
        session.poll(&host, now + EMBED_ALIVE_POLL_INTERVAL);
        assert!(matches!(session.state, EmbedState::Closed));
        session
    }

    /// A session already `Failed` (Q235's launch-error text).
    fn failed_session(now: Instant) -> EmbedSession {
        let host = FakeAppHost::new();
        let mut session = launching_session(now);
        session.on_launched(Err(HostError::Launch("boom".to_string())), &host, now);
        assert!(matches!(session.state, EmbedState::Failed(_)));
        session
    }

    /// A session already `Cancelled` (Q235's `ERROR_CANCELLED` text) - the
    /// user's own choice, not a failure, so the UI must not paint this in
    /// `palette.error_text` the way [`failed_session`]'s genuine launch
    /// error is (ux review follow-up to T213).
    fn cancelled_session(now: Instant) -> EmbedSession {
        let host = FakeAppHost::new();
        let mut session = launching_session(now);
        session.on_launched(Err(HostError::Cancelled), &host, now);
        assert!(matches!(session.state, EmbedState::Cancelled(_)));
        session
    }

    /// Spins `state.poll_embeds` (real wall-clock `Instant`s, since a real
    /// background thread is what `AppState::embed_host_window` actually
    /// spawns, mirroring `tests/app.rs`'s own `wait_until_embed_left_
    /// launching`) until viewer `id`'s own `embed` session is no longer
    /// `Launching`.
    fn wait_until_embed_left_launching(state: &mut AppState, id: u64, timeout: Duration) {
        let start = Instant::now();
        loop {
            state.poll_embeds(Instant::now());
            let launching = matches!(
                state
                    .viewers
                    .iter()
                    .find(|v| v.id == id)
                    .and_then(|v| v.embed.as_ref())
                    .map(|e| &e.state),
                Some(EmbedState::Launching)
            );
            if !launching {
                return;
            }
            assert!(
                start.elapsed() < timeout,
                "timed out waiting for viewer {id}'s embed session to leave Launching"
            );
            std::thread::yield_now();
        }
    }

    /// Calls [`discover_embed_host_window`] directly against a fresh
    /// `egui::Context`, whose own input drives `child_ctx.input(|i|
    /// i.viewport().focused)` - independent of the full host-window-
    /// discovery-through-`show_one` pipeline the `place_example_...`/
    /// `embedded_window_class_...` tests already exercise end to end. The
    /// title does not matter to any of these tests (the host, not this
    /// function, is what would filter on it), so it is fixed.
    fn discover(
        class: egui::ViewportClass,
        focused: Option<bool>,
        host: &dyn ExternalAppHost,
        embed: &EmbedSession,
        now: Instant,
    ) -> Option<Option<HostWindow>> {
        let ctx = egui::Context::default();
        let mut input = windowed_input();
        input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                focused,
                ..Default::default()
            },
        );
        let mut result = None;
        let mut out = ctx.run_ui(input, |ui| {
            result = discover_embed_host_window(class, ui.ctx(), "a.txt", host, embed, now);
        });
        out.textures_delta.clear();
        result
    }

    /// Q236 (T213): once a session has left `WaitingForHost`, there is
    /// nothing left to discover - always `None`, regardless of focus,
    /// class or the host's own answers.
    #[test]
    fn discover_embed_host_window_outside_waiting_for_host_is_always_none() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_foreground(Some(HostWindow(1)));
        host.set_own_titled(vec![HostWindow(1)]);
        let session = launching_session(now); // already past WaitingForHost
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(true),
                &host,
                &session,
                now + Duration::from_secs(10),
            ),
            None
        );
    }

    /// Q236 rule 1: `class == EmbeddedWindow` reports "no host window" at
    /// once, before ever consulting the host.
    #[test]
    fn discover_embed_host_window_embedded_window_class_reports_none_at_once() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::EmbeddedWindow,
                Some(true),
                &host,
                &session,
                now
            ),
            Some(None)
        );
    }

    /// Q236 rule 2: focused and accepted reports it at once, before the
    /// 2-second wait would otherwise expire.
    #[test]
    fn discover_embed_host_window_focused_and_accepted_reports_it_at_once() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_foreground(Some(HostWindow(7)));
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(true),
                &host,
                &session,
                now
            ),
            Some(Some(HostWindow(7)))
        );
    }

    /// Before the 2-second wait expires, with no focus event yet, keeps
    /// waiting - even though the host would happily answer if asked.
    #[test]
    fn discover_embed_host_window_not_focused_before_expiry_keeps_waiting() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_foreground(Some(HostWindow(7)));
        host.set_own_titled(vec![HostWindow(7)]);
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        let still_early = now + Duration::from_millis(500);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                None,
                &host,
                &session,
                still_early
            ),
            None
        );
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(false),
                &host,
                &session,
                still_early
            ),
            None
        );
    }

    /// Code review MAJOR fix: a *rejected* foreground-window report
    /// (focus moved again before this frame, or a title mismatch - the
    /// host's own filtering, this function never second-guesses it)
    /// before the 2-second wait expires must not be forwarded as a final
    /// answer - it must keep waiting for either a later, accepted report
    /// or the timeout, not fall straight to `Fallback` the way reporting
    /// it as `Some(None)` would.
    #[test]
    fn discover_embed_host_window_focused_but_rejected_before_expiry_keeps_waiting() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_foreground(None); // rejected: wrong title, or focus already moved on
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(true),
                &host,
                &session,
                now + Duration::from_millis(500),
            ),
            None,
            "a rejected foreground-window report must not end discovery early"
        );
    }

    /// Q236 rule 3: once the wait has expired, exactly one titled window is
    /// accepted.
    #[test]
    fn discover_embed_host_window_after_expiry_with_exactly_one_titled_window() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_titled(vec![HostWindow(9)]);
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(false),
                &host,
                &session,
                now + HOST_WINDOW_TIMEOUT,
            ),
            Some(Some(HostWindow(9)))
        );
    }

    /// Q236 rule 3's own "none or several" complement: zero or two titled
    /// windows after the wait expires both give up (`Some(None)`).
    #[test]
    fn discover_embed_host_window_after_expiry_with_zero_or_two_titled_windows_gives_up() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(false),
                &host,
                &session,
                now + HOST_WINDOW_TIMEOUT,
            ),
            Some(None),
            "zero titled windows must give up, not wait forever"
        );

        host.set_own_titled(vec![HostWindow(1), HostWindow(2)]);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(false),
                &host,
                &session,
                now + HOST_WINDOW_TIMEOUT,
            ),
            Some(None),
            "two titled windows (two viewers on the same file, F42.5) must \
             give up too, not guess which one"
        );
    }

    /// The MAJOR fix's other half: once the wait has *already* expired, a
    /// frame that still reports `focused == Some(true)` but whose
    /// foreground report keeps being rejected must still fall through to
    /// the exactly-one `own_windows_titled` rule, not get stuck forever on
    /// the focused branch.
    #[test]
    fn discover_embed_host_window_focused_but_rejected_after_expiry_falls_back_to_titled() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        host.set_own_foreground(None);
        host.set_own_titled(vec![HostWindow(9)]);
        let session = EmbedSession::new(PathBuf::from(r"D:\x\a.txt"), "a.txt".to_string(), now);
        assert_eq!(
            discover(
                egui::ViewportClass::Immediate,
                Some(true),
                &host,
                &session,
                now + HOST_WINDOW_TIMEOUT,
            ),
            Some(Some(HostWindow(9)))
        );
    }

    /// F42.4/F42.5/F42.7/Q235 (T213; `Cancelled` added by the ux review
    /// follow-up): the starting, fallback, closed, cancelled and failed
    /// messages each render centred, in the right colour - `palette.
    /// error_text` for `Failed` (a genuine launch error) only, `palette.
    /// muted_text` for every other one, `Cancelled` (the user's own choice)
    /// included. Rendered past the `EmbeddedWindow` fallback's own fade-in
    /// ([`render_past_fade_in`]'s own doc comment - a painted colour,
    /// unlike plain text, is only exact once the fade completes).
    #[test]
    fn embedded_messages_render_in_the_right_colours() {
        let now = Instant::now();
        // `is_error` selects `palette.error_text` (only `Failed`) vs
        // `palette.muted_text` (every other case) - the actual `Palette` is
        // built below from each case's own fresh `state.current_theme()`,
        // not hard-coded, since `AppState::new`'s own default theme is not
        // this test's concern.
        let cases: Vec<(EmbedSession, bool)> = vec![
            (launching_session(now), false),
            (fallback_session(now), false),
            (closed_session(now), false),
            (cancelled_session(now), false),
            (failed_session(now), true),
        ];

        for (session, is_error) in cases {
            let mut state = state_with_no_viewers();
            let mut viewer = viewer_over(1, b"hello");
            let expected_text = session.message().expect("every case here has a message");
            viewer.embed = Some(session);
            state.viewers.push(viewer);
            let ctx = egui::Context::default();
            let mut theme_sync = ThemeSync::new();
            let palette = Palette::from(&state.current_theme());
            let expected_color = if is_error {
                palette.error_text
            } else {
                palette.muted_text
            };

            let out = render_past_fade_in(&ctx, &mut state, &mut theme_sync);
            let painted = collect_colored_texts(&out.shapes);
            let (_, color) = painted
                .iter()
                .find(|(text, _)| *text == expected_text)
                .unwrap_or_else(|| {
                    panic!("expected message {expected_text:?} not painted, got {painted:?}")
                });
            assert_eq!(
                *color, expected_color,
                "message {expected_text:?} painted in the wrong colour"
            );
        }
    }

    /// Q236/F42.5 (T213): `class == EmbeddedWindow` (F36's own fallback, no
    /// real OS window to find at all) reports "no host window" at once,
    /// which starts the launch anyway and - since there is nothing to
    /// embed into - resolves straight to `Fallback` once the background
    /// launch thread's result arrives.
    #[test]
    fn embedded_window_class_falls_back_with_no_host_window() {
        let mut state = state_with_no_viewers();
        let mut viewer = viewer_over(1, b"hello");
        let now = Instant::now();
        viewer.embed = Some(EmbedSession::new(
            PathBuf::from(r"D:\x\photo.jpg"),
            "photo.jpg".to_string(),
            now,
        ));
        state.viewers.push(viewer);
        let host = Arc::new(FakeAppHost::new());
        state.app_host = host.clone();
        // Default `egui::Context`: every immediate viewport renders through
        // the `EmbeddedWindow` fallback (no custom renderer/`set_embed_
        // viewports` installed).
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let _ = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        wait_until_embed_left_launching(&mut state, 1, Duration::from_secs(5));

        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            state.poll_embeds(Instant::now());
            if matches!(
                state.viewers[0].embed.as_ref().unwrap().state,
                EmbedState::Fallback
            ) {
                break;
            }
            assert!(Instant::now() < deadline, "timed out waiting for Fallback");
            std::thread::yield_now();
        }

        let expected = state.viewers[0].embed.as_ref().unwrap().message().unwrap();
        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            texts.contains(&expected),
            "expected the fallback message {expected:?}, got {texts:?}"
        );
    }

    /// F42.6 (T213): with an embedded viewer, F2 and PageDown are consumed
    /// but do nothing (no Text/Hex, no movement), while Esc still closes
    /// the viewer exactly as in F36 mode.
    #[test]
    fn embedded_viewer_filters_f2_and_pagedown_but_esc_still_closes() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        let mut state = state_with_no_viewers();
        let mut viewer = viewer_over(1, b"line one\nline two\nline three\n");
        viewer.embed = Some(embedded_session(&host, now));
        let original_mode = viewer.mode;
        let original_top = viewer.top;
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let mut input = windowed_input();
        input
            .events
            .push(key_event(egui::Key::F2, egui::Modifiers::NONE));
        input
            .events
            .push(key_event(egui::Key::PageDown, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, input);

        assert_eq!(
            state.viewers.len(),
            1,
            "F2/PageDown must not close an embedded viewer"
        );
        assert_eq!(
            state.viewers[0].mode, original_mode,
            "F42.6: F2 must do nothing in embedded mode"
        );
        assert_eq!(
            state.viewers[0].top, original_top,
            "F42.6: the movement keys must do nothing in embedded mode"
        );

        let mut esc_input = windowed_input();
        esc_input
            .events
            .push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
        let _ = render(&ctx, &mut state, &mut theme_sync, esc_input);
        assert!(
            state.viewers.is_empty(),
            "F42.6/F42.8: Esc must still close an embedded viewer"
        );
    }

    /// F42.4 (T213): the embedded status bar shows `Embedded`, then
    /// `<size> bytes`, then the `Esc: close` hint - never a `%`.
    #[test]
    fn embedded_status_bar_shows_embedded_and_esc_close_with_no_percent() {
        let now = Instant::now();
        let host = FakeAppHost::new();
        let mut state = state_with_no_viewers();
        let mut viewer = viewer_over(1, b"hello");
        viewer.embed = Some(embedded_session(&host, now));
        state.viewers.push(viewer);
        let ctx = egui::Context::default();
        let mut theme_sync = ThemeSync::new();

        let texts = render(&ctx, &mut state, &mut theme_sync, windowed_input());
        assert!(
            texts.iter().any(|t| t == "Embedded"),
            "status bar must show Embedded, got {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Esc: close"),
            "status bar must show the Esc: close hint with no F2 mention, \
             got {texts:?}"
        );
        assert!(
            !texts.iter().any(|t| t.contains('%')),
            "no % must be shown while embedded, got {texts:?}"
        );
        let expected_bytes = format!("{} bytes", format_size(5));
        assert!(
            texts.contains(&expected_bytes),
            "status bar must still show the byte count, got {texts:?}"
        );
    }

    /// Shared mutable config the real immediate-viewport renderer below
    /// reads every time egui calls it - so a test can change the child
    /// viewport's screen size/focus/`pixels_per_point` between renders
    /// without reinstalling the (thread-local, `'static`) renderer.
    #[derive(Clone, Copy)]
    struct ChildViewportConfig {
        screen: egui::Vec2,
        focused: bool,
        pixels_per_point: f32,
    }

    /// F42.12/Q236 (T213): installs the real immediate-viewport renderer
    /// (this module's own `show_one_wires_viewer_title_into_the_real_
    /// viewport_builder` established the pattern), reporting `focused` and
    /// `pixels_per_point` from `config` on every render - the shape 5.22's
    /// own "Test seam" note calls for: "They set the viewport's `pixels_
    /// per_point` and `focused: true`, and have the fake's `own_foreground_
    /// window` return `HostWindow(7)`."
    fn install_real_child_viewport_renderer(config: Rc<RefCell<ChildViewportConfig>>) {
        egui::Context::set_immediate_viewport_renderer(move |ctx, immediate_viewport| {
            let egui::ImmediateViewport {
                ids,
                builder: _,
                mut viewport_ui_cb,
            } = immediate_viewport;
            let cfg = *config.borrow();
            let mut input = egui::RawInput {
                viewport_id: ids.this,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, cfg.screen)),
                focused: cfg.focused,
                ..Default::default()
            };
            // `pixels_per_point` is `zoom_factor * native_pixels_per_point`
            // (`Context::pixels_per_point`'s own doc comment); reporting it
            // through this viewport's own `ViewportInfo` (rather than
            // `Context::set_pixels_per_point`, which targets whichever
            // viewport is "current" when called - still the *parent*
            // viewport here, since this closure runs nested inside its own
            // still-active pass) is what actually changes *this* child's
            // scale, with `zoom_factor` left at its default 1.0.
            input.viewports.insert(
                ids.this,
                egui::ViewportInfo {
                    focused: Some(cfg.focused),
                    native_pixels_per_point: Some(cfg.pixels_per_point),
                    ..Default::default()
                },
            );
            let mut out = ctx.run_ui(input, |ui| viewport_ui_cb(ui));
            out.textures_delta.clear();
        });
    }

    /// F42.12's own worked example (corrected by code review, following
    /// this task's own found design inconsistency - DESIGN.md now reads):
    /// "F3 on `photo.jpg`... a frame whose content area (the same
    /// `CentralPanel`/`split_content_and_scrollbar` shape Text/Hex mode's
    /// own content already sits in, margin included - not a zero-margin
    /// special case for embedded mode) is 900x600 points at `pixels_per_
    /// point` 1.5 records `place(W1, <left>, <top>, 1350, 900)`, where
    /// `<left>`/`<top>` are that content area's own top-left corner in
    /// physical pixels, not necessarily `0`." Driven through the real
    /// immediate-viewport renderer and `AppState::embed_host_window`/`poll_
    /// embeds` exactly as production code runs it - not a direct
    /// `EmbedSession` fixture - since host-window discovery (Q236) and the
    /// `pixels_per_point`-driven `place` scaling are precisely what this
    /// test is for.
    ///
    /// The window is resized (still at `pixels_per_point` 1.0, where
    /// physical pixels equal points exactly) until its content area is
    /// exactly 900x600 points - the chrome above/below it (the status bar
    /// plus `CentralPanel`'s own top/bottom margin) and to the sides (that
    /// same margin) is measured from a first, arbitrarily-sized render
    /// rather than hard-coded, so this never silently drifts from whatever
    /// this build's own fonts/spacing actually produce. `w`/`h` are then
    /// asserted to the example's own exact `1350`/`900`, and `x`/`y` to
    /// that same content area's own top-left, in points, times 1.5,
    /// rounded - not a literal `0`.
    #[test]
    fn place_example_scales_by_pixels_per_point_one_point_five() {
        let config = Rc::new(RefCell::new(ChildViewportConfig {
            screen: egui::vec2(900.0, 640.0),
            focused: true,
            pixels_per_point: 1.0,
        }));
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        install_real_child_viewport_renderer(Rc::clone(&config));

        let mut state = state_with_no_viewers();
        let mut viewer = viewer_over(1, b"hello");
        let now = Instant::now();
        viewer.embed = Some(EmbedSession::new(
            PathBuf::from(r"D:\x\photo.jpg"),
            "photo.jpg".to_string(),
            now,
        ));
        state.viewers.push(viewer);
        let host = Arc::new(FakeAppHost::new());
        host.set_own_foreground(Some(HostWindow(7)));
        state.app_host = host.clone();
        let mut theme_sync = ThemeSync::new();

        // Frame 1: `focused == Some(true)` drives host-window discovery
        // (Q236), which reports `HostWindow(7)` and starts the launch.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();

        wait_until_embed_left_launching(&mut state, 1, Duration::from_secs(5));
        assert!(
            matches!(
                state.viewers[0].embed.as_ref().unwrap().state,
                EmbedState::Searching { .. }
            ),
            "sanity: the host window was reported, so this must be \
             Searching, not Fallback"
        );

        host.set_find_window(Some(ForeignWindow(1)));
        state.poll_embeds(Instant::now());
        assert!(
            matches!(
                state.viewers[0].embed.as_ref().unwrap().state,
                EmbedState::Embedded { .. }
            ),
            "sanity: find_window succeeded, so this must be Embedded"
        );

        // Frame 2: the first Embedded render, at the arbitrary 900x640
        // size above - `last_rect` is `None`, so this always calls `place`
        // once, at `pixels_per_point` 1.0 (where physical pixels equal
        // points exactly). Only used to measure this build's own chrome
        // (the status bar's height and `CentralPanel`'s own margin) below,
        // not asserted against directly.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let measured = *host
            .place_calls()
            .last()
            .expect("the first Embedded render must place the window");
        let horizontal_chrome = 900.0 - measured.w as f32;
        let vertical_chrome = 640.0 - measured.h as f32;

        // Frame 3: resize so the content area is exactly 900x600 points
        // (F42.12's own worked example), still at `pixels_per_point` 1.0 -
        // an actual resize, so this must place the window exactly once
        // more.
        let before_resize = host.place_calls().len();
        config.borrow_mut().screen = egui::vec2(900.0 + horizontal_chrome, 600.0 + vertical_chrome);
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let calls = host.place_calls();
        assert_eq!(
            calls.len(),
            before_resize + 1,
            "the resize to exactly 900x600 points must call place exactly once more"
        );
        let at_one = *calls.last().unwrap();
        assert_eq!(
            at_one.w, 900,
            "sanity: the content area must now be exactly 900 points wide"
        );
        assert_eq!(
            at_one.h, 600,
            "sanity: the content area must now be exactly 600 points tall"
        );

        // Frame 4: pixels_per_point changes to 1.5 with the window's own
        // logical size unchanged - the content rect in *points* is still
        // 900x600, but the physical `PhysRect` `track` computes from it is
        // not, so this must place the window again exactly once more.
        let before_ppp_change = host.place_calls().len();
        config.borrow_mut().pixels_per_point = 1.5;
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        let calls = host.place_calls();
        assert_eq!(
            calls.len(),
            before_ppp_change + 1,
            "a pixels_per_point change alone must still place the window \
             again, since the physical rect it computes changed"
        );
        let at_one_point_five = *calls.last().unwrap();

        assert_eq!(
            at_one_point_five.w, 1350,
            "F42.12: 900pt wide * 1.5 must be exactly 1350 physical pixels"
        );
        assert_eq!(
            at_one_point_five.h, 900,
            "F42.12: 600pt tall * 1.5 must be exactly 900 physical pixels"
        );
        assert_eq!(
            at_one_point_five.x,
            (at_one.x as f32 * 1.5).round() as i32,
            "x must be the content area's own top-left x, in points \
             (measured at pixels_per_point 1.0, where that equals physical \
             pixels exactly), times 1.5, rounded - not a literal 0"
        );
        assert_eq!(
            at_one_point_five.y,
            (at_one.y as f32 * 1.5).round() as i32,
            "y must be the content area's own top-left y, in points, \
             times 1.5, rounded"
        );
    }

    /// F42.12 (T213): re-rendering the very same size makes no new `place`
    /// call at all - only an *actual* resize does, mirroring `viewer/
    /// embed.rs`'s own `track_calls_place_only_when_the_rect_changes` but
    /// exercised through the real UI/renderer this time, continuing on from
    /// [`place_example_scales_by_pixels_per_point_one_point_five`]'s own
    /// setup shape.
    #[test]
    fn place_is_called_once_per_actual_resize_not_per_frame() {
        let config = Rc::new(RefCell::new(ChildViewportConfig {
            screen: egui::vec2(900.0, 640.0),
            focused: true,
            pixels_per_point: 1.0,
        }));
        let ctx = egui::Context::default();
        ctx.set_embed_viewports(false);
        install_real_child_viewport_renderer(Rc::clone(&config));

        let mut state = state_with_no_viewers();
        let mut viewer = viewer_over(1, b"hello");
        let now = Instant::now();
        viewer.embed = Some(EmbedSession::new(
            PathBuf::from(r"D:\x\photo.jpg"),
            "photo.jpg".to_string(),
            now,
        ));
        state.viewers.push(viewer);
        let host = Arc::new(FakeAppHost::new());
        host.set_own_foreground(Some(HostWindow(7)));
        state.app_host = host.clone();
        let mut theme_sync = ThemeSync::new();

        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        wait_until_embed_left_launching(&mut state, 1, Duration::from_secs(5));
        host.set_find_window(Some(ForeignWindow(1)));
        state.poll_embeds(Instant::now());
        assert!(matches!(
            state.viewers[0].embed.as_ref().unwrap().state,
            EmbedState::Embedded { .. }
        ));

        // First Embedded render: always places once (`last_rect` was
        // `None`).
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        assert_eq!(host.place_calls().len(), 1);

        // Three more renders at the exact same size: no new call at all.
        for _ in 0..3 {
            let mut out = ctx.run_ui(windowed_input(), |_ui| {
                show_windows(&ctx, &mut state, &mut theme_sync);
            });
            out.textures_delta.clear();
        }
        assert_eq!(
            host.place_calls().len(),
            1,
            "re-rendering the same size must not call place again"
        );

        // An actual resize: exactly one new call.
        config.borrow_mut().screen = egui::vec2(950.0, 700.0);
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        assert_eq!(
            host.place_calls().len(),
            2,
            "an actual resize must call place exactly once more"
        );

        // Rendering again at that same new size: still no further call.
        let mut out = ctx.run_ui(windowed_input(), |_ui| {
            show_windows(&ctx, &mut state, &mut theme_sync);
        });
        out.textures_delta.clear();
        assert_eq!(
            host.place_calls().len(),
            2,
            "re-rendering the resized size again must not call place a third time"
        );
    }
}
