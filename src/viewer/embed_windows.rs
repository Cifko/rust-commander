//! T214 (F42, 5.22 "The real host (`Win32AppHost`, Q235-Q240)"): the real,
//! Windows-only [`ExternalAppHost`] - [`Win32AppHost`] - plus the pure
//! helpers it is built on, [`strip_frame_styles`]/[`strip_frame_ex_styles`]
//! (the bit math behind `embed`'s step 4) and [`pick_candidate`] (`find_
//! window`'s own selection logic over a [`Candidate`] list). Those two
//! pieces are deliberately *not* behind `#[cfg(windows)]`: they touch no OS
//! API at all (plain integer arithmetic/filtering), so they are compiled and
//! unit-tested on every platform, the same split `window_geometry.rs` uses
//! for its own pure/OS halves. [`Win32AppHost`] itself, and every `extern
//! "system"` block, are `#[cfg(windows)]` - the Q240 decision: module-private
//! `extern "system"` blocks here (`shell32`, `user32`, `kernel32`, `ole32`,
//! `shlwapi`), no `windows`/`windows-sys` crate.
//!
//! Per CLAUDE.md's headless-testing rule, nothing in this module's own test
//! module ever launches a real process or touches a real window - only
//! [`strip_frame_styles`]/[`strip_frame_ex_styles`]/[`pick_candidate`] are
//! unit-tested here; [`Win32AppHost`]'s own OS-calling methods are exercised
//! only by T215's manual check (5.22 "Test seam").

#[cfg(windows)]
use std::path::Path;

#[cfg(windows)]
use super::embed::{
    EmbedHandle, ExternalAppHost, ForeignWindow, HostError, HostWindow, LaunchedApp, PhysRect,
};

// ---------------------------------------------------------------------------
// Pure helpers (every platform): `embed`'s own frame-style bit math.
// ---------------------------------------------------------------------------

/// `WS_CAPTION` (`winuser.h`).
const WS_CAPTION: u32 = 0x00C0_0000;
/// `WS_THICKFRAME`.
const WS_THICKFRAME: u32 = 0x0004_0000;
/// `WS_SYSMENU`.
const WS_SYSMENU: u32 = 0x0008_0000;
/// `WS_MINIMIZEBOX`.
const WS_MINIMIZEBOX: u32 = 0x0002_0000;
/// `WS_MAXIMIZEBOX`.
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
/// `WS_POPUP`.
const WS_POPUP: u32 = 0x8000_0000;
/// `WS_CHILD`.
const WS_CHILD: u32 = 0x4000_0000;
/// `WS_EX_DLGMODALFRAME`.
const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
/// `WS_EX_WINDOWEDGE`.
const WS_EX_WINDOWEDGE: u32 = 0x0000_0100;
/// `WS_EX_CLIENTEDGE`.
const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
/// `WS_EX_APPWINDOW`.
const WS_EX_APPWINDOW: u32 = 0x0004_0000;

/// 5.22 "embed" step 4's own bit mask: every style bit removed from the
/// embedded child's `GWL_STYLE` (its window frame/chrome and its top-level
/// `WS_POPUP` bit, if it had one).
const FRAME_STYLE_MASK: u32 =
    WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_POPUP;

/// 5.22 "embed" step 4's own ex-style mask: every ex-style bit removed from
/// `GWL_EXSTYLE`.
const FRAME_EX_STYLE_MASK: u32 =
    WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE | WS_EX_DLGMODALFRAME;

/// 5.22 "embed" step 4's own bit math for `GWL_STYLE`: removes `WS_CAPTION |
/// WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_POPUP`
/// and adds `WS_CHILD`. Pure (no OS call) and built on every platform so it
/// can be unit-tested headlessly (CLAUDE.md) - `Win32AppHost::embed` is its
/// only real caller, passing it `old` straight from `GetWindowLongPtrW
/// (GWL_STYLE)`.
pub fn strip_frame_styles(style: u32) -> u32 {
    (style & !FRAME_STYLE_MASK) | WS_CHILD
}

/// 5.22 "embed" step 4's own bit math for `GWL_EXSTYLE`: removes
/// `WS_EX_APPWINDOW | WS_EX_WINDOWEDGE | WS_EX_CLIENTEDGE |
/// WS_EX_DLGMODALFRAME`. Pure, same shape as [`strip_frame_styles`].
pub fn strip_frame_ex_styles(ex_style: u32) -> u32 {
    ex_style & !FRAME_EX_STYLE_MASK
}

// ---------------------------------------------------------------------------
// Pure helpers (every platform): `find_window`'s own candidate selection.
// ---------------------------------------------------------------------------

/// One top-level window `Win32AppHost::find_window`'s real `EnumWindows`
/// pass considered, already known to belong to the launched process
/// (`GetWindowThreadProcessId == pid` is checked by the `EnumWindows`
/// callback itself, before a `Candidate` is even built - there is no
/// "wrong pid" case here for [`pick_candidate`] to filter, since a mismatched
/// window is never turned into one).
///
/// Carries no class-name information at all (review round 2, MINOR 4: an
/// earlier version added `class_is_application_frame_window` purely to pin,
/// in `pick_candidate`'s own unit tests, that selection does not exclude a
/// Store/UWP frame - but `pick_candidate` never read it, the real
/// `EnumWindows` callback never set it to anything but `false`, and the two
/// tests built around it could not have failed no matter what it did, so it
/// was dead weight). 5.22's own "The class name `ApplicationFrameWindow`
/// gives 'not embeddable', which `embed` turns into `NotEmbeddable`" is
/// `Win32AppHost::embed`'s own, independent `GetClassNameW` check on the one
/// window it is actually asked to reparent - nothing `find_window`/
/// `pick_candidate` need know about at selection time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Candidate {
    /// The raw `HWND`, as the bits `pick_candidate` hands back unchanged.
    pub hwnd: isize,
    /// `IsWindowVisible`.
    pub visible: bool,
    /// `GetWindow(hwnd, GW_OWNER) != NULL`.
    pub has_owner: bool,
    /// `GetWindowLongPtrW(GWL_EXSTYLE) & WS_EX_TOOLWINDOW != 0`.
    pub tool_window: bool,
    /// `GetWindowRect`'s width, in physical pixels.
    pub width: i32,
    /// `GetWindowRect`'s height, in physical pixels.
    pub height: i32,
}

/// 5.22 "find_window"'s own selection rule: among `candidates` that are
/// visible, unowned (`!has_owner`), not a tool window, and at least 100x100
/// physical pixels, the one with the largest area (`width * height`, widened
/// to `i64` so a pathological synthetic candidate can never overflow) wins;
/// its `hwnd` is returned. `None` when no candidate passes every filter
/// (including the empty list). A tie keeps `Iterator::max_by_key`'s own
/// "last maximum wins" rule - 5.22 does not say which of two exactly-equal
/// areas should win, and nothing in this codebase's own callers ever
/// produces one in practice (two real top-level windows essentially never
/// share an identical pixel-for-pixel size).
///
/// Pure (no OS call) and built on every platform, so it can be unit-tested
/// headlessly (CLAUDE.md) with a synthetic `Candidate` list - `Win32AppHost::
/// find_window` is its only real caller, from one `EnumWindows` pass.
pub fn pick_candidate(candidates: &[Candidate]) -> Option<isize> {
    candidates
        .iter()
        .filter(|c| {
            c.visible && !c.has_owner && !c.tool_window && c.width >= 100 && c.height >= 100
        })
        .max_by_key(|c| i64::from(c.width) * i64::from(c.height))
        .map(|c| c.hwnd)
}

// ---------------------------------------------------------------------------
// The real host (Windows only).
// ---------------------------------------------------------------------------

/// The Win32 FFI itself (Q240): `ole32`'s `CoInitializeEx`/`CoUninitialize`,
/// `shell32`'s `ShellExecuteExW`, `shlwapi`'s `AssocQueryStringW`,
/// `kernel32`'s `GetProcessId`/`CloseHandle`/`WaitForSingleObject`/
/// `GetCurrentProcessId`/`SetLastError`, and `user32`'s window/EnumWindows/
/// style/position functions, each in its own small `extern "system"` block
/// kept private to this module - the same pattern `window_geometry.rs`'s own
/// `win` module, `icons::windows`'s own `win` module, and `net::windows`'s
/// own `win` module already use.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;

    /// Win32's `RECT`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct Rect {
        pub(super) left: i32,
        pub(super) top: i32,
        pub(super) right: i32,
        pub(super) bottom: i32,
    }

    /// Win32's `POINT`.
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    pub(super) struct Point {
        pub(super) x: i32,
        pub(super) y: i32,
    }

    /// Win32's `SHELLEXECUTEINFOW` (Q235's exact field list - every field
    /// `Win32AppHost::launch` does not itself set stays zeroed/null, which
    /// `ShellExecuteExW` accepts for every optional one).
    #[repr(C)]
    #[allow(non_snake_case)]
    pub(super) struct ShellExecuteInfoW {
        pub(super) cbSize: u32,
        pub(super) fMask: u32,
        pub(super) hwnd: *mut c_void,
        pub(super) lpVerb: *const u16,
        pub(super) lpFile: *const u16,
        pub(super) lpParameters: *const u16,
        pub(super) lpDirectory: *const u16,
        pub(super) nShow: i32,
        pub(super) hInstApp: *mut c_void,
        pub(super) lpIDList: *mut c_void,
        pub(super) lpClass: *const u16,
        pub(super) hkeyClass: *mut c_void,
        pub(super) dwHotKey: u32,
        pub(super) hIconOrMonitor: *mut c_void,
        pub(super) hProcess: *mut c_void,
    }

    /// `COINIT_APARTMENTTHREADED` (Q235).
    pub(super) const COINIT_APARTMENTTHREADED: u32 = 0x2;
    pub(super) const S_OK: i32 = 0;
    pub(super) const S_FALSE: i32 = 1;

    /// `SEE_MASK_NOCLOSEPROCESS` (Q235).
    pub(super) const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    /// `SEE_MASK_NOASYNC` - the same bit as [`SEE_MASK_FLAG_DDEWAIT`] below
    /// (the historical name), both named explicitly by 5.22's own spec text.
    pub(super) const SEE_MASK_NOASYNC: u32 = 0x0000_0100;
    /// `SEE_MASK_FLAG_DDEWAIT`.
    pub(super) const SEE_MASK_FLAG_DDEWAIT: u32 = 0x0000_0100;
    /// `SW_SHOWNORMAL`.
    pub(super) const SW_SHOWNORMAL: i32 = 1;
    /// `ERROR_CANCELLED` (Q235: the user closed the "How do you want to open
    /// this file?" prompt).
    pub(super) const ERROR_CANCELLED: i32 = 1223;
    /// `ERROR_ACCESS_DENIED` - `SetParent`'s own UIPI-blocked failure (5.22
    /// "embed" step 3).
    pub(super) const ERROR_ACCESS_DENIED: i32 = 5;

    /// `ASSOCF_INIT_IGNOREUNKNOWN` (Q235).
    pub(super) const ASSOCF_INIT_IGNOREUNKNOWN: u32 = 0x0000_0400;
    /// `ASSOCSTR_APPID` (Q235).
    pub(super) const ASSOCSTR_APPID: i32 = 21;

    /// `GWL_STYLE`.
    pub(super) const GWL_STYLE: i32 = -16;
    /// `GWL_EXSTYLE`.
    pub(super) const GWL_EXSTYLE: i32 = -20;
    /// `GW_OWNER`.
    pub(super) const GW_OWNER: u32 = 4;
    /// `WS_EX_TOOLWINDOW` (5.22 "find_window").
    pub(super) const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    /// `WS_CLIPCHILDREN` - T214's own run-time assertion on the host window
    /// (5.22 "Window styles of the host").
    pub(super) const WS_CLIPCHILDREN: u32 = 0x0200_0000;

    /// `SWP_NOSIZE`.
    pub(super) const SWP_NOSIZE: u32 = 0x0001;
    /// `SWP_NOMOVE`.
    pub(super) const SWP_NOMOVE: u32 = 0x0002;
    /// `SWP_NOZORDER`.
    pub(super) const SWP_NOZORDER: u32 = 0x0004;
    /// `SWP_FRAMECHANGED`.
    pub(super) const SWP_FRAMECHANGED: u32 = 0x0020;
    /// `SWP_NOACTIVATE`.
    pub(super) const SWP_NOACTIVATE: u32 = 0x0010;
    /// `SWP_ASYNCWINDOWPOS` (F42.9).
    pub(super) const SWP_ASYNCWINDOWPOS: u32 = 0x4000;

    /// `WM_CLOSE` (5.22 "release" step 3).
    pub(super) const WM_CLOSE: u32 = 0x0010;
    /// `WAIT_OBJECT_0` - `WaitForSingleObject`'s own "signalled" result
    /// (`has_exited`'s zero-timeout wait).
    pub(super) const WAIT_OBJECT_0: u32 = 0;

    #[link(name = "ole32")]
    extern "system" {
        pub(super) fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        pub(super) fn CoUninitialize();
    }

    #[link(name = "shell32")]
    extern "system" {
        #[allow(non_snake_case)]
        pub(super) fn ShellExecuteExW(lpExecInfo: *mut ShellExecuteInfoW) -> i32;
    }

    #[link(name = "shlwapi")]
    extern "system" {
        /// Q235: used only for the Store-app check (`ASSOCSTR_APPID`).
        #[allow(non_snake_case)]
        pub(super) fn AssocQueryStringW(
            flags: u32,
            str_: i32,
            pszAssoc: *const u16,
            pszExtra: *const u16,
            pszOut: *mut u16,
            pcchOut: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub(super) fn GetProcessId(process: *mut c_void) -> u32;
        pub(super) fn CloseHandle(object: *mut c_void) -> i32;
        pub(super) fn WaitForSingleObject(handle: *mut c_void, millis: u32) -> u32;
        pub(super) fn GetCurrentProcessId() -> u32;
        pub(super) fn SetLastError(code: u32);
    }

    #[link(name = "user32")]
    extern "system" {
        pub(super) fn EnumWindows(
            callback: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            lparam: isize,
        ) -> i32;
        pub(super) fn GetWindowThreadProcessId(hwnd: *mut c_void, pid: *mut u32) -> u32;
        pub(super) fn IsWindowVisible(hwnd: *mut c_void) -> i32;
        pub(super) fn GetWindow(hwnd: *mut c_void, cmd: u32) -> *mut c_void;
        pub(super) fn GetWindowRect(hwnd: *mut c_void, rect: *mut Rect) -> i32;
        pub(super) fn GetClassNameW(hwnd: *mut c_void, buffer: *mut u16, max_count: i32) -> i32;
        pub(super) fn GetWindowTextW(hwnd: *mut c_void, buffer: *mut u16, max_count: i32) -> i32;
        pub(super) fn GetForegroundWindow() -> *mut c_void;
        pub(super) fn IsWindow(hwnd: *mut c_void) -> i32;
        pub(super) fn IsHungAppWindow(hwnd: *mut c_void) -> i32;
        pub(super) fn GetWindowLongPtrW(hwnd: *mut c_void, index: i32) -> isize;
        pub(super) fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, new_long: isize) -> isize;
        pub(super) fn GetParent(hwnd: *mut c_void) -> *mut c_void;
        pub(super) fn SetParent(hwnd: *mut c_void, new_parent: *mut c_void) -> *mut c_void;
        pub(super) fn SetWindowPos(
            hwnd: *mut c_void,
            insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            flags: u32,
        ) -> i32;
        pub(super) fn PostMessageW(
            hwnd: *mut c_void,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> i32;
        pub(super) fn MapWindowPoints(
            from: *mut c_void,
            to: *mut c_void,
            points: *mut Point,
            count: u32,
        ) -> i32;
    }
}

#[cfg(windows)]
use std::ffi::c_void;
#[cfg(windows)]
use std::io;

/// `embed.rs`'s own [`super::embed::LaunchedApp`]/`OsHandle::drop` calls this
/// (via `crate::viewer::embed_windows::close_process_handle`) to actually
/// close the real Win32 process handle `Win32AppHost::launch` kept - the one
/// wrapper that lets that `Drop` impl, outside this module, reach into this
/// file's own `kernel32` block (Q240) without an `extern "system"` block of
/// its own.
///
/// # Safety
///
/// `raw` must be a still-open Win32 handle (`SHELLEXECUTEINFOW::hProcess`,
/// Q235) that this call's caller exclusively owns, not already closed and
/// never closed again afterwards - `CloseHandle` on an invalid, already-
/// closed, or still-in-use-elsewhere handle is undefined behaviour. Review
/// round 2 (MINOR 6): `pub(crate) unsafe fn`, not a safe wrapper, since
/// nothing about this function's own signature (a bare `isize`) can enforce
/// that contract itself - `OsHandle::drop`'s own `unsafe` block (`embed.rs`)
/// is where it is actually satisfied, via `Option::take`'s "at most once"
/// guarantee.
#[cfg(windows)]
pub(crate) unsafe fn close_process_handle(raw: isize) {
    // SAFETY: forwarded verbatim from this function's own `# Safety`
    // contract above - the caller guarantees `raw` is exactly this.
    unsafe {
        win::CloseHandle(raw as *mut c_void);
    }
}

/// `path`, NUL-terminated and widened, for a Win32 wide-string argument - the
/// same `OsStrExt::encode_wide` pattern every other Windows backend in this
/// crate uses (`icons::windows::to_wide`, `dnd::windows::wide_path`,
/// `remote::secrets::win::to_wide`).
#[cfg(windows)]
fn wide(text: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// `GetClassNameW(hwnd, ..)`'s result, read into a fixed buffer - every real
/// Win32 class name (`ApplicationFrameWindow` included, 22 characters) is far
/// shorter than this. `""` on failure.
#[cfg(windows)]
fn class_name(hwnd: *mut c_void) -> String {
    let mut buf = [0u16; 128];
    // SAFETY: `hwnd` is a valid window handle for the duration of this call
    // (the caller's own contract); `buf` is a live local `GetClassNameW`
    // only writes into, bounded by its own `max_count` argument (`buf.len()`).
    let len = unsafe { win::GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// `GetWindowTextW(hwnd, ..)`'s result, read the same way as [`class_name`].
#[cfg(windows)]
fn window_text(hwnd: *mut c_void) -> String {
    let mut buf = [0u16; 512];
    // SAFETY: `hwnd` is a valid window handle for the duration of this call;
    // `buf` is a live local `GetWindowTextW` only writes into, bounded by its
    // own `max_count` argument.
    let len = unsafe { win::GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

/// Q236: `hwnd` is both one of this process's own windows and titled
/// exactly `title` - [`Win32AppHost::own_foreground_window`]'s and
/// [`Win32AppHost::own_windows_titled`]'s shared filter.
#[cfg(windows)]
fn is_own_window_titled(hwnd: *mut c_void, title: &str) -> bool {
    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is a window handle the caller just got from the OS
    // (`GetForegroundWindow`/`EnumWindows`), valid for this call; `pid` is a
    // live local only written through.
    unsafe {
        win::GetWindowThreadProcessId(hwnd, &mut pid);
    }
    // SAFETY: takes no arguments, reads only this process's own id.
    let current_pid = unsafe { win::GetCurrentProcessId() };
    if pid != current_pid {
        return false;
    }
    window_text(hwnd) == title
}

/// The `lparam` payload [`Win32AppHost::find_window`]'s own `EnumWindows`
/// callback reads back - a live local in `find_window` itself, never kept
/// past that one call.
#[cfg(windows)]
struct FindWindowCtx<'a> {
    pid: u32,
    candidates: &'a mut Vec<Candidate>,
}

/// `find_window`'s own `WNDENUMPROC` (5.22, Q237): builds one [`Candidate`]
/// for every top-level window of `ctx.pid`, leaving the actual selection to
/// [`pick_candidate`] (called once, back in `find_window`, after this whole
/// `EnumWindows` pass finishes) - this callback itself excludes nothing.
#[cfg(windows)]
unsafe extern "system" fn find_window_callback(hwnd: *mut c_void, lparam: isize) -> i32 {
    // SAFETY: `lparam` is `find_window`'s own live, local `FindWindowCtx`,
    // passed to `EnumWindows` unchanged below - it outlives this whole call,
    // and `EnumWindows` never hands this callback any other `lparam` value.
    let ctx = unsafe { &mut *(lparam as *mut FindWindowCtx) };

    let mut pid: u32 = 0;
    // SAFETY: `hwnd` is one of `EnumWindows`'s own live top-level windows,
    // valid for the duration of this callback; `pid` is a live local
    // `GetWindowThreadProcessId` only writes through.
    unsafe {
        win::GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid != ctx.pid {
        return 1; // keep enumerating
    }

    // SAFETY: `hwnd` is the same valid window handle as above.
    let visible = unsafe { win::IsWindowVisible(hwnd) } != 0;
    // SAFETY: `hwnd` is the same valid window handle as above.
    let owner = unsafe { win::GetWindow(hwnd, win::GW_OWNER) };
    // SAFETY: `hwnd` is the same valid window handle as above.
    let ex_style = unsafe { win::GetWindowLongPtrW(hwnd, win::GWL_EXSTYLE) };
    let mut rect = win::Rect::default();
    // SAFETY: `hwnd` is the same valid window handle; `rect` is a live local
    // `GetWindowRect` only writes through for this call's own duration.
    let got_rect = unsafe { win::GetWindowRect(hwnd, &mut rect) } != 0;
    let (width, height) = if got_rect {
        (rect.right - rect.left, rect.bottom - rect.top)
    } else {
        (0, 0)
    };

    ctx.candidates.push(Candidate {
        hwnd: hwnd as isize,
        visible,
        has_owner: !owner.is_null(),
        tool_window: (ex_style as u32) & win::WS_EX_TOOLWINDOW != 0,
        width,
        height,
    });
    1 // keep enumerating
}

/// The `lparam` payload [`Win32AppHost::own_windows_titled`]'s own
/// `EnumWindows` callback reads back.
#[cfg(windows)]
struct TitleWindowsCtx<'a> {
    title: &'a str,
    found: &'a mut Vec<HostWindow>,
}

/// `own_windows_titled`'s own `WNDENUMPROC` (Q236): collects every top-level
/// window of this process titled exactly `ctx.title`.
#[cfg(windows)]
unsafe extern "system" fn title_windows_callback(hwnd: *mut c_void, lparam: isize) -> i32 {
    // SAFETY: `lparam` is `own_windows_titled`'s own live, local
    // `TitleWindowsCtx`, passed to `EnumWindows` unchanged below.
    let ctx = unsafe { &mut *(lparam as *mut TitleWindowsCtx) };
    if is_own_window_titled(hwnd, ctx.title) {
        ctx.found.push(HostWindow(hwnd as isize));
    }
    1 // keep enumerating
}

/// 5.22 "embed" step 6: undoes step 3 (`SetParent`) and, if it got that far,
/// step 4 (`SetWindowLongPtrW`), then puts the window back at its own
/// pre-embed screen position (step 2's own `GetWindowRect`, `old_rect`) -
/// called only when step 4 or step 5 failed. No result is checked: there is
/// nothing further to roll back to on a second failure here, and `embed`
/// always returns `Err` right after calling this regardless.
#[cfg(windows)]
fn rollback(
    child: *mut c_void,
    old_style: isize,
    old_ex_style: isize,
    old_parent: *mut c_void,
    old_rect: (i32, i32, i32, i32),
) {
    // SAFETY: `child` is the same window `embed` just reparented/restyled,
    // per this function's own contract; `old_style` is exactly the value
    // `embed` read from `child` itself before changing anything.
    unsafe {
        win::SetWindowLongPtrW(child, win::GWL_STYLE, old_style);
    }
    // SAFETY: `child` is the same valid window; `old_ex_style` is exactly
    // the value `embed` read from `child` itself before changing anything.
    unsafe {
        win::SetWindowLongPtrW(child, win::GWL_EXSTYLE, old_ex_style);
    }
    // SAFETY: `child` is the same valid window; `old_parent` is exactly the
    // `GetParent` value `embed` read from `child` before `SetParent`
    // reparented it (`0`/null restores it to the desktop, i.e. top-level).
    unsafe {
        win::SetParent(child, old_parent);
    }
    // SAFETY: `child` is the same valid window; `old_rect` is exactly the
    // pre-embed `GetWindowRect` `embed` read from `child` before anything
    // changed. Review round 2 (MINOR 1): `SWP_FRAMECHANGED` (the restored
    // style actually needs the non-client frame recalculated, the same as
    // `embed`'s own step 5 after changing it the other way) and
    // `SWP_ASYNCWINDOWPOS` (F42.9: never block on a possibly-hung child) are
    // both needed here too - `SetParent` alone leaves the window's numeric
    // position interpreted in the *new* parent's coordinate space, so
    // without this call the window would not actually move back to
    // `old_rect`'s screen position at all.
    unsafe {
        win::SetWindowPos(
            child,
            std::ptr::null_mut(),
            old_rect.0,
            old_rect.1,
            old_rect.2,
            old_rect.3,
            win::SWP_NOZORDER
                | win::SWP_NOACTIVATE
                | win::SWP_FRAMECHANGED
                | win::SWP_ASYNCWINDOWPOS,
        );
    }
}

/// The real [`ExternalAppHost`] (F42, Q240): `main.rs` installs this on
/// Windows, the same `#[cfg(windows)]`-gated wiring T203/T206/T208 already
/// use for their own real backends.
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct Win32AppHost;

#[cfg(windows)]
impl ExternalAppHost for Win32AppHost {
    fn supported(&self) -> bool {
        true
    }

    /// Q235: `CoInitializeEx(null, COINIT_APARTMENTTHREADED)` (and
    /// `CoUninitialize` when it succeeded), then `ShellExecuteExW` with the
    /// default verb, `SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC |
    /// SEE_MASK_FLAG_DDEWAIT`, `nShow: SW_SHOWNORMAL`.
    fn launch(&self, file: &Path, cwd: &Path) -> Result<LaunchedApp, HostError> {
        let file_wide = wide(file.as_os_str());
        let cwd_wide = wide(cwd.as_os_str());

        // SAFETY: `null` is the documented "reserved, must be NULL" first
        // argument; `COINIT_APARTMENTTHREADED` is a valid `COINIT` value.
        // `launch` only ever runs on the fresh background thread `app.rs::
        // embed_host_window` spawns per launch (5.22 "Launching"), so this is
        // that thread's first `CoInitializeEx` call.
        let co_hr =
            unsafe { win::CoInitializeEx(std::ptr::null_mut(), win::COINIT_APARTMENTTHREADED) };
        let co_initialized = co_hr == win::S_OK || co_hr == win::S_FALSE;

        let mut info = win::ShellExecuteInfoW {
            cbSize: std::mem::size_of::<win::ShellExecuteInfoW>() as u32,
            fMask: win::SEE_MASK_NOCLOSEPROCESS
                | win::SEE_MASK_NOASYNC
                | win::SEE_MASK_FLAG_DDEWAIT,
            hwnd: std::ptr::null_mut(),
            lpVerb: std::ptr::null(),
            lpFile: file_wide.as_ptr(),
            lpParameters: std::ptr::null(),
            lpDirectory: cwd_wide.as_ptr(),
            nShow: win::SW_SHOWNORMAL,
            hInstApp: std::ptr::null_mut(),
            lpIDList: std::ptr::null_mut(),
            lpClass: std::ptr::null(),
            hkeyClass: std::ptr::null_mut(),
            dwHotKey: 0,
            hIconOrMonitor: std::ptr::null_mut(),
            hProcess: std::ptr::null_mut(),
        };
        // SAFETY: `info` is a live local, correctly sized via `cbSize`;
        // `file_wide`/`cwd_wide` are live, NUL-terminated wide strings kept
        // alive for the whole call; `lpVerb`/`lpParameters`/`lpClass` are
        // documented-optional and validly `NULL`. `ShellExecuteExW` only
        // reads the input fields and writes `hProcess` back through `info`.
        let ok = unsafe { win::ShellExecuteExW(&mut info) };
        let result = if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(win::ERROR_CANCELLED) {
                Err(HostError::Cancelled)
            } else {
                // F1.11's own convention for a "Cannot ...: <reason>" message
                // (`launch.rs::launch_error_message`'s own `e.to_string()`),
                // not `net::os_text` - see `dnd::windows::hresult_reason`'s
                // own doc comment for why those are deliberately different.
                Err(HostError::Launch(err.to_string()))
            }
        } else if info.hProcess.is_null() {
            // Q235: a DDE hand-off, a Store app, or an existing instance
            // taking the file over - "nothing to track" (F42.5's fallback).
            Ok(LaunchedApp::new(None))
        } else {
            // SAFETY: `info.hProcess` is the live handle `ShellExecuteExW`
            // just returned (`SEE_MASK_NOCLOSEPROCESS` keeps it open), not
            // yet closed.
            let raw_pid = unsafe { win::GetProcessId(info.hProcess) };
            let pid = if raw_pid == 0 { None } else { Some(raw_pid) };
            // SAFETY: `info.hProcess` is still that same still-open handle;
            // `SEE_MASK_NOCLOSEPROCESS` above is exactly what guarantees
            // `launch` (and so this call) exclusively owns it, with nothing
            // else in Win32 about to close it out from under the
            // `LaunchedApp` this transfers it into.
            Ok(unsafe { LaunchedApp::with_handle(pid, info.hProcess as isize) })
        };

        if co_initialized {
            // SAFETY: matches the successful `CoInitializeEx` call above, on
            // this same thread, exactly once.
            unsafe { win::CoUninitialize() };
        }
        result
    }

    /// Q235: `AssocQueryStringW(ASSOCF_INIT_IGNOREUNKNOWN, ASSOCSTR_APPID,
    /// ".<ext>", null, ..)` - a non-empty result means a packaged (Store)
    /// handler. Any failure (no extension, or the call itself failing)
    /// gives `false`.
    fn handler_is_packaged(&self, file: &Path) -> bool {
        let Some(ext) = file.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        let assoc = wide(std::ffi::OsStr::new(&format!(".{ext}")));
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        // SAFETY: `assoc` is a live, NUL-terminated wide string for the
        // whole call; `pszExtra` is documented optional and validly `NULL`;
        // `buf`/`len` are a live local buffer and its own capacity, which
        // `AssocQueryStringW` only writes through for this call's duration.
        let hr = unsafe {
            win::AssocQueryStringW(
                win::ASSOCF_INIT_IGNOREUNKNOWN,
                win::ASSOCSTR_APPID,
                assoc.as_ptr(),
                std::ptr::null(),
                buf.as_mut_ptr(),
                &mut len,
            )
        };
        if hr < 0 {
            return false;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        end > 0
    }

    /// Q236: `GetForegroundWindow`, accepted only when it is this process's
    /// own window titled `title`.
    fn own_foreground_window(&self, title: &str) -> Option<HostWindow> {
        // SAFETY: takes no arguments; simply reads current OS state.
        let hwnd = unsafe { win::GetForegroundWindow() };
        if hwnd.is_null() || !is_own_window_titled(hwnd, title) {
            return None;
        }
        Some(HostWindow(hwnd as isize))
    }

    /// Q236: every top-level window of this process titled `title`, via one
    /// `EnumWindows` pass.
    fn own_windows_titled(&self, title: &str) -> Vec<HostWindow> {
        let mut found: Vec<HostWindow> = Vec::new();
        let mut ctx = TitleWindowsCtx {
            title,
            found: &mut found,
        };
        // SAFETY: `&mut ctx` is a live local for the whole call below;
        // `title_windows_callback` only reads/writes through it via the raw
        // pointer `EnumWindows` hands back unchanged, and never keeps it
        // past the call (this crate's own callback, not a foreign one).
        unsafe {
            win::EnumWindows(
                title_windows_callback,
                &mut ctx as *mut TitleWindowsCtx as isize,
            );
        }
        found
    }

    /// Q237: one `EnumWindows` pass, building a [`Candidate`] for every
    /// window of `app`'s own process, then [`pick_candidate`] over the
    /// result.
    fn find_window(&self, app: &LaunchedApp) -> Option<ForeignWindow> {
        let pid = app.pid?;
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut ctx = FindWindowCtx {
            pid,
            candidates: &mut candidates,
        };
        // SAFETY: `&mut ctx` is a live local for the whole call below;
        // `find_window_callback` only reads/writes through it via the raw
        // pointer `EnumWindows` hands back unchanged, and never keeps it
        // past the call.
        unsafe {
            win::EnumWindows(
                find_window_callback,
                &mut ctx as *mut FindWindowCtx as isize,
            );
        }
        pick_candidate(&candidates).map(ForeignWindow)
    }

    /// A zero-timeout `WaitForSingleObject` on `app`'s own process handle -
    /// `false` (never exited) when there is none to wait on at all (`app.
    /// pid`'s own no-handle cases, Q235).
    fn has_exited(&self, app: &LaunchedApp) -> bool {
        let Some(handle) = app.raw_handle() else {
            return false;
        };
        // SAFETY: `handle` is this `LaunchedApp`'s own live `SHELLEXECUTEINFOW
        // ::hProcess` value, not yet closed (`has_exited` only ever borrows
        // `app`, so its `Drop` has not run); a zero timeout makes
        // `WaitForSingleObject` poll once and return immediately rather than
        // block this call.
        let wait = unsafe { win::WaitForSingleObject(handle as *mut c_void, 0) };
        wait == win::WAIT_OBJECT_0
    }

    /// 5.22 "embed": the `WS_CLIPCHILDREN` run-time assertion on `parent`,
    /// then the `ApplicationFrameWindow` check on `child` (`Err(NotEmbeddable)`
    /// for either), then steps 1-5 - `IsHungAppWindow`, saving the child's
    /// style/ex-style/parent/rect, `SetParent`, `strip_frame_styles`/
    /// `strip_frame_ex_styles` plus `SetWindowLongPtrW` x2, and the frame-
    /// change-only `SetWindowPos` - rolling back (step 6) on a step 4/5
    /// failure.
    fn embed(&self, child: ForeignWindow, parent: HostWindow) -> Result<EmbedHandle, HostError> {
        let host_hwnd = parent.0 as *mut c_void;
        let child_hwnd = child.0 as *mut c_void;

        // T214's own "WS_CLIPCHILDREN run-time assertion" (5.22 "Window
        // styles of the host"): winit already creates the host with
        // `WS_CLIPCHILDREN`, so this should never actually fail - checked
        // anyway, before anything is touched, so a future winit change
        // degrades to the fallback instead of silently painting over the
        // embedded child.
        // SAFETY: `host_hwnd` names our own viewer window (`HostWindow`'s
        // own contract from the caller), valid for the duration of this call.
        let host_style = unsafe { win::GetWindowLongPtrW(host_hwnd, win::GWL_STYLE) };
        if (host_style as u32) & win::WS_CLIPCHILDREN == 0 {
            return Err(HostError::NotEmbeddable);
        }

        // Q237's "ApplicationFrameWindow -> NotEmbeddable" rule: a fresh,
        // independent `GetClassNameW` check on `child` itself - deliberately
        // not threaded through `find_window`'s own `Candidate` (see that
        // type's own doc comment).
        if class_name(child_hwnd) == "ApplicationFrameWindow" {
            return Err(HostError::NotEmbeddable);
        }

        // Step 1.
        // SAFETY: `child_hwnd` names the application's own top-level window
        // `find_window` just found, valid for the duration of this call.
        if unsafe { win::IsHungAppWindow(child_hwnd) } != 0 {
            return Err(HostError::Hung);
        }

        // Step 2: save everything needed to restore/roll back.
        // SAFETY: `child_hwnd` names the application's own top-level window,
        // valid for the duration of this call (same window checked above).
        let old_style = unsafe { win::GetWindowLongPtrW(child_hwnd, win::GWL_STYLE) };
        // SAFETY: `child_hwnd` is the same valid window handle as above.
        let old_ex_style = unsafe { win::GetWindowLongPtrW(child_hwnd, win::GWL_EXSTYLE) };
        // SAFETY: `child_hwnd` is the same valid window handle as above.
        let old_parent = unsafe { win::GetParent(child_hwnd) };
        let mut old_rect = win::Rect::default();
        // SAFETY: `child_hwnd` is the same valid window handle as above;
        // `old_rect` is a live local that `GetWindowRect` only writes
        // through for the duration of this call.
        let got_old_rect = unsafe { win::GetWindowRect(child_hwnd, &mut old_rect) } != 0;
        // Review round 2 (MINOR 3): `GetWindowRect`'s result was not checked
        // here before - a failure left `saved_rect` at `(0, 0, 0, 0)`, which
        // a later rollback (step 6) or `release`'s own fallback
        // (`EmbedHandle::pre_embed_rect`) would then have used to shrink the
        // window to nothing, a real visible bug rather than a theoretical
        // one. Nothing has changed yet at this point (`SetParent`, step 3,
        // has not run), so it is safe to bail out here.
        if !got_old_rect {
            return Err(HostError::Other(
                "the application's window rect could not be read".to_string(),
            ));
        }
        let saved_rect = (
            old_rect.left,
            old_rect.top,
            old_rect.right - old_rect.left,
            old_rect.bottom - old_rect.top,
        );

        // Step 3.
        // SAFETY: `child_hwnd`/`host_hwnd` are both valid window handles, per
        // this method's own contract; nothing has changed yet if this fails.
        let prev_parent = unsafe { win::SetParent(child_hwnd, host_hwnd) };
        if prev_parent.is_null() {
            let err = io::Error::last_os_error();
            return Err(if err.raw_os_error() == Some(win::ERROR_ACCESS_DENIED) {
                HostError::AccessDenied
            } else {
                HostError::Other(err.to_string())
            });
        }

        // Step 4: the pure bit math, then apply it. `SetLastError(0)` before
        // each `SetWindowLongPtrW`, then checking `GetLastError` after a
        // zero return, is that function's own MSDN-documented way to tell
        // "the previous value was genuinely 0" apart from "the call failed".
        let new_style = strip_frame_styles(old_style as u32);
        let new_ex_style = strip_frame_ex_styles(old_ex_style as u32);
        // SAFETY: takes one argument by value, nothing to read or write
        // through a pointer.
        unsafe { win::SetLastError(0) };
        // SAFETY: `child_hwnd` is the same valid window handle checked above.
        let style_set =
            unsafe { win::SetWindowLongPtrW(child_hwnd, win::GWL_STYLE, new_style as isize) };
        let style_failed = style_set == 0 && io::Error::last_os_error().raw_os_error() != Some(0);
        // SAFETY: as above.
        unsafe { win::SetLastError(0) };
        // SAFETY: `child_hwnd` is the same valid window handle as above.
        let ex_style_set =
            unsafe { win::SetWindowLongPtrW(child_hwnd, win::GWL_EXSTYLE, new_ex_style as isize) };
        let ex_style_failed =
            ex_style_set == 0 && io::Error::last_os_error().raw_os_error() != Some(0);
        if style_failed || ex_style_failed {
            rollback(child_hwnd, old_style, old_ex_style, old_parent, saved_rect);
            return Err(HostError::Other(
                "the application's window could not be restyled for embedding".to_string(),
            ));
        }

        // Step 5.
        // SAFETY: `child_hwnd` is the same valid window handle; `SWP_NOMOVE`/
        // `SWP_NOSIZE` mean the position/size arguments below (all zero) are
        // ignored, and `SWP_NOZORDER` means `hWndInsertAfter` (null) is too -
        // this call only asks Windows to reapply the non-client frame
        // (`SWP_FRAMECHANGED`) for the style change just above.
        let pos_ok = unsafe {
            win::SetWindowPos(
                child_hwnd,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                win::SWP_FRAMECHANGED
                    | win::SWP_NOMOVE
                    | win::SWP_NOSIZE
                    | win::SWP_NOZORDER
                    | win::SWP_NOACTIVATE
                    | win::SWP_ASYNCWINDOWPOS,
            )
        };
        if pos_ok == 0 {
            rollback(child_hwnd, old_style, old_ex_style, old_parent, saved_rect);
            return Err(HostError::Other(
                "the application's window could not be repositioned for embedding".to_string(),
            ));
        }

        Ok(EmbedHandle::with_saved(
            child,
            parent,
            old_style,
            old_ex_style,
            old_parent as isize,
            saved_rect,
        ))
    }

    /// `SetWindowPos(child, 0, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE |
    /// SWP_ASYNCWINDOWPOS)`, then remembers `rect` for `release`'s own later
    /// use (`EmbedHandle::remember_rect`).
    fn place(&self, h: &EmbedHandle, rect: PhysRect) {
        let hwnd = h.window.0 as *mut c_void;
        // SAFETY: `hwnd` names the embedded child window; `SWP_NOZORDER`
        // means `hWndInsertAfter` (null here) is ignored, `SWP_NOACTIVATE`
        // never steals focus, and `SWP_ASYNCWINDOWPOS` (F42.9) posts the
        // request rather than waiting for a possibly-hung child to process
        // it.
        unsafe {
            win::SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                rect.x,
                rect.y,
                rect.w,
                rect.h,
                win::SWP_NOZORDER | win::SWP_NOACTIVATE | win::SWP_ASYNCWINDOWPOS,
            );
        }
        h.remember_rect(rect);
    }

    /// `IsWindow` (still a window at all) and `!has_exited` (its process has
    /// not exited).
    fn is_alive(&self, h: &EmbedHandle, app: &LaunchedApp) -> bool {
        let hwnd = h.window.0 as *mut c_void;
        // SAFETY: `hwnd` is whatever `embed` most recently reparented - it
        // may since have been destroyed by its own process; `IsWindow`
        // handles that by simply returning `FALSE`, never undefined
        // behaviour.
        if unsafe { win::IsWindow(hwnd) } == 0 {
            return false;
        }
        !self.has_exited(app)
    }

    /// 5.22 "release": if the window is still a window and not hung, restores
    /// its saved style/ex-style and parent, moves it to the screen rect its
    /// last tracked content-area rect maps to (`MapWindowPoints(host, 0,
    /// ..)`, `SWP_ASYNCWINDOWPOS | SWP_FRAMECHANGED`), then `PostMessageW
    /// (child, WM_CLOSE, 0, 0)` - never `TerminateProcess`.
    fn release(&self, h: EmbedHandle) {
        let child = h.window.0 as *mut c_void;
        // SAFETY: `child` may have been destroyed by the application itself
        // by now - `IsWindow` handles that by simply returning `FALSE`.
        if unsafe { win::IsWindow(child) } == 0 {
            return;
        }
        // SAFETY: `child` is the same window, confirmed still a window above.
        if unsafe { win::IsHungAppWindow(child) } != 0 {
            return;
        }
        let Some((style, ex_style, parent)) = h.saved_state() else {
            return;
        };

        // SAFETY: `child` is the same valid, non-hung window checked above;
        // `style` is exactly the `GWL_STYLE` value `embed` saved before
        // changing it.
        unsafe {
            win::SetWindowLongPtrW(child, win::GWL_STYLE, style);
        }
        // SAFETY: `child` is the same valid window; `ex_style` is exactly
        // the `GWL_EXSTYLE` value `embed` saved before changing it.
        unsafe {
            win::SetWindowLongPtrW(child, win::GWL_EXSTYLE, ex_style);
        }
        let parent_hwnd = parent as *mut c_void;
        // SAFETY: `child` is the same valid window; `parent_hwnd` is either
        // the saved real parent handle or null - Win32 treats a null
        // new-parent as "reparent to the desktop" (top-level again), which
        // is exactly what a saved `GetParent` result of `0` (no parent)
        // means to begin with.
        unsafe {
            win::SetParent(child, parent_hwnd);
        }

        // 5.22's own "move it to the screen rect the viewer's content area
        // had" rect, in screen coordinates: the *live* content-area rect
        // `place` last recorded (mapped through the host, via
        // `MapWindowPoints`), when there is one - the primary source, per
        // this struct's own doc comment (`EmbedHandle::last_rect`). Review
        // round 2 (MINOR 2): when `release` runs before `place`/`track` ever
        // ran (`last_rect` still `None`, e.g. the window was found and
        // embedded but the session closed before the next frame tracked a
        // rect), falling through to no repositioning at all would leave the
        // now-detached, now-top-level window at its raw numeric coordinates
        // - misinterpreted as screen coordinates instead of the host-client-
        // relative ones they actually were, visually misplacing it. The
        // pre-embed `GetWindowRect` (`EmbedHandle::pre_embed_rect`) is the
        // fallback for exactly that case only - never consulted while a live
        // rect exists.
        let screen_rect = match (h.saved_host(), h.last_rect()) {
            (Some(host), Some(rect)) => {
                let host_hwnd = host.0 as *mut c_void;
                let mut points = [
                    win::Point {
                        x: rect.x,
                        y: rect.y,
                    },
                    win::Point {
                        x: rect.x + rect.w,
                        y: rect.y + rect.h,
                    },
                ];
                // SAFETY: `host_hwnd` names our own viewer window, still
                // alive (the main window outlives every viewer window);
                // `points` is a live local, exactly 2 entries long to match
                // `count`, that `MapWindowPoints` only overwrites in place
                // for this call.
                unsafe {
                    win::MapWindowPoints(host_hwnd, std::ptr::null_mut(), points.as_mut_ptr(), 2);
                }
                let (left, top) = (points[0].x, points[0].y);
                let (right, bottom) = (points[1].x, points[1].y);
                Some((left, top, right - left, bottom - top))
            }
            _ => h.pre_embed_rect(),
        };

        if let Some((x, y, w, ht)) = screen_rect {
            // SAFETY: `child` is the same valid window as above.
            unsafe {
                win::SetWindowPos(
                    child,
                    std::ptr::null_mut(),
                    x,
                    y,
                    w,
                    ht,
                    win::SWP_ASYNCWINDOWPOS | win::SWP_FRAMECHANGED,
                );
            }
        }

        // SAFETY: `child` is the same valid window as above. `PostMessageW`
        // queues the message and returns immediately, so a hung or busy
        // application can never block this call (F42.9) - step 3 (5.22
        // "release"), and the only message this method ever sends - never
        // `TerminateProcess`.
        unsafe {
            win::PostMessageW(child, win::WM_CLOSE, 0, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- strip_frame_styles / strip_frame_ex_styles --------------------

    #[test]
    fn strip_frame_styles_removes_the_frame_bits_and_adds_ws_child() {
        let old = WS_CAPTION
            | WS_THICKFRAME
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_POPUP
            | 0x0000_0001; // one unrelated bit, which must survive untouched.
        let new = strip_frame_styles(old);
        assert_eq!(new & FRAME_STYLE_MASK, 0, "every frame bit must be gone");
        assert_ne!(new & WS_CHILD, 0, "WS_CHILD must be set");
        assert_ne!(
            new & 0x0000_0001,
            0,
            "a bit outside the mask must be left alone"
        );
    }

    #[test]
    fn strip_frame_styles_is_a_no_op_on_bits_outside_the_mask() {
        let old = 0x0000_0002;
        assert_eq!(strip_frame_styles(old), old | WS_CHILD);
    }

    #[test]
    fn strip_frame_styles_already_a_child_stays_a_child() {
        // A window that was already `WS_CHILD` (unusual for `find_window`'s
        // own top-level-only candidates, but the function itself must not
        // care either way) keeps exactly one `WS_CHILD` bit, not a toggled-off
        // one from the mask removal followed by re-adding it.
        let old = WS_CHILD | WS_CAPTION;
        assert_eq!(strip_frame_styles(old), WS_CHILD);
    }

    #[test]
    fn strip_frame_ex_styles_removes_exactly_the_four_ex_bits() {
        let old = WS_EX_APPWINDOW
            | WS_EX_WINDOWEDGE
            | WS_EX_CLIENTEDGE
            | WS_EX_DLGMODALFRAME
            | 0x0000_0080; // WS_EX_TOOLWINDOW-shaped bit, unrelated to this mask.
        let new = strip_frame_ex_styles(old);
        assert_eq!(new, 0x0000_0080, "only the unrelated bit must survive");
    }

    #[test]
    fn strip_frame_ex_styles_is_a_no_op_with_none_of_the_four_bits_set() {
        let old = 0x0000_0080 | 0x0000_0008;
        assert_eq!(strip_frame_ex_styles(old), old);
    }

    // ---- pick_candidate ------------------------------------------------

    fn valid_candidate(hwnd: isize, width: i32, height: i32) -> Candidate {
        Candidate {
            hwnd,
            visible: true,
            has_owner: false,
            tool_window: false,
            width,
            height,
        }
    }

    #[test]
    fn pick_candidate_empty_list_gives_none() {
        assert_eq!(pick_candidate(&[]), None);
    }

    #[test]
    fn pick_candidate_picks_the_only_valid_candidate() {
        let c = valid_candidate(42, 400, 300);
        assert_eq!(pick_candidate(&[c]), Some(42));
    }

    #[test]
    fn pick_candidate_excludes_an_owned_window() {
        let mut owned = valid_candidate(1, 500, 500);
        owned.has_owner = true;
        let winner = valid_candidate(2, 100, 100);
        assert_eq!(
            pick_candidate(&[owned, winner]),
            Some(2),
            "an owned window must never win, even with a much larger area"
        );
    }

    #[test]
    fn pick_candidate_excludes_a_tool_window() {
        let mut tool = valid_candidate(1, 500, 500);
        tool.tool_window = true;
        let winner = valid_candidate(2, 100, 100);
        assert_eq!(
            pick_candidate(&[tool, winner]),
            Some(2),
            "a tool window must never win, even with a much larger area"
        );
    }

    #[test]
    fn pick_candidate_excludes_a_window_smaller_than_100x100() {
        let small_width = valid_candidate(1, 99, 500);
        let small_height = valid_candidate(2, 500, 99);
        let winner = valid_candidate(3, 100, 100);
        assert_eq!(
            pick_candidate(&[small_width, small_height, winner]),
            Some(3),
            "either dimension below 100 must exclude the candidate"
        );
    }

    #[test]
    fn pick_candidate_100x100_exactly_is_not_excluded() {
        let c = valid_candidate(1, 100, 100);
        assert_eq!(c.width, 100);
        assert_eq!(pick_candidate(&[c]), Some(1), "exactly 100x100 must count");
    }

    #[test]
    fn pick_candidate_excludes_an_invisible_window() {
        let mut invisible = valid_candidate(1, 500, 500);
        invisible.visible = false;
        let winner = valid_candidate(2, 100, 100);
        assert_eq!(pick_candidate(&[invisible, winner]), Some(2));
    }

    #[test]
    fn pick_candidate_largest_area_wins_among_several_valid_candidates() {
        let small = valid_candidate(1, 200, 200); // 40,000
        let medium = valid_candidate(2, 300, 300); // 90,000
        let large = valid_candidate(3, 1000, 100); // 100,000
        assert_eq!(pick_candidate(&[small, medium, large]), Some(3));
        // Order must not matter.
        assert_eq!(pick_candidate(&[large, small, medium]), Some(3));
    }
}
