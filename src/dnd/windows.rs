//! T175 (F39, 5.19 "`WinPointerProbe` (Windows)"): [`WinPointerProbe`], the
//! only Windows API call drag-in needs - finding the OS pointer position in
//! the main window's client area, in physical pixels, via `GetCursorPos`
//! then `ScreenToClient`. This matters because the drag source program holds
//! the mouse capture for the whole OS drag (Q195's own fact, read out of
//! winit's drop-target source): our window gets no move events while a drag
//! is over it, so egui's own pointer position goes stale the moment a drag
//! starts. T176 adds `ShellDragSource` (drag out) to this same file; this
//! task adds nothing else here.

use std::ffi::c_void;

use crate::dnd::PointerProbe;

/// Win32's `POINT`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetCursorPos(lp_point: *mut Point) -> i32;
    fn ScreenToClient(hwnd: *mut c_void, lp_point: *mut Point) -> i32;
}

/// [`PointerProbe`]'s real implementation (5.19): `GetCursorPos` for the
/// pointer's current screen position, then `ScreenToClient(hwnd, ..)` to
/// convert it into `hwnd`'s own client area - both already in physical
/// pixels, matching [`PointerProbe::client_pos`]'s own contract (`ui/mod.rs`,
/// T175, divides by `ctx.pixels_per_point()` itself). `None` when `hwnd`
/// itself is `None` (no window to convert against yet), or when either
/// Win32 call fails (a zero return, Win32's own convention for both of
/// these) - `ui/mod.rs` then falls back to the active panel (Q195).
pub struct WinPointerProbe;

impl PointerProbe for WinPointerProbe {
    fn client_pos(&self, hwnd: Option<isize>) -> Option<(f32, f32)> {
        let hwnd = hwnd?;
        let mut pt = Point::default();
        // SAFETY: `pt` is a live local for the duration of this call only;
        // `GetCursorPos` only writes the current screen position through the
        // pointer.
        if unsafe { GetCursorPos(&mut pt) } == 0 {
            return None;
        }
        // SAFETY: `hwnd` names the main window's own HWND, read once at
        // creation (`main.rs`) and never reused after the real window is
        // destroyed; `pt` is the same live local as above, read and
        // overwritten in place by `ScreenToClient` for the duration of this
        // call only.
        if unsafe { ScreenToClient(hwnd as *mut c_void, &mut pt) } == 0 {
            return None;
        }
        Some((pt.x as f32, pt.y as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The one case this can test without a real window: `hwnd: None` must
    /// give `None` without calling either Win32 function. 5.19's own
    /// "Testing" section lists a Windows-only unit test only for `T176`'s
    /// `ShellDragSource::prepare` (tempdir files, no real window needed
    /// either) - not for `WinPointerProbe` itself, which it instead expects
    /// `ui/mod.rs`'s headless tests to exercise through a fake `PointerProbe`.
    /// A real `GetCursorPos`/`ScreenToClient` round trip would need a live
    /// window handle and would depend on the actual mouse position, so it is
    /// deliberately not attempted here.
    #[test]
    fn no_hwnd_gives_none() {
        assert_eq!(WinPointerProbe.client_pos(None), None);
    }
}
