//! T242 (F46, 5.25 "`ShellContextMenu::prepare` (Windows)" and
//! "`ShellContextMenu` tracking (Windows), after `prepare`."): [`ShellContextMenu`],
//! the real, Windows-only [`ShellMenu`]. Builds a native `IContextMenu` for
//! either a set of rows (`SHParseDisplayName` + `SHBindToParent` +
//! `GetUIObjectOf`) or a panel's background (`SHParseDisplayName` +
//! `SHBindToObject` against the desktop + `CreateViewObject`), fills a real
//! `HMENU` from it (`QueryContextMenu`), shows it with Windows' own modal
//! loop (`TrackPopupMenuEx`) and - unless the chosen verb is `open` on a
//! `single_dir` request (F46.9) - hands the chosen command to the shell
//! (`InvokeCommand`). A window subclass (`menu_subclass_proc`) forwards the
//! few messages `IContextMenu2`/`IContextMenu3` need to draw their own
//! owner-drawn entries while the menu is open, and removes itself the
//! moment `TrackPopupMenuEx` returns (Q269).
//!
//! Built directly on Microsoft's own `windows` crate (Q262), unlike every
//! earlier Win32 call in this app (Q83, Q119, Q198, Q240) - section 3's "F46
//! adds one direct dependency" explains why: too many interfaces, optional
//! `QueryInterface`s and large `#[repr(C)]` structs for a hand-rolled vtable
//! to be worth it here. Everything here runs on the UI thread with no
//! `CoInitializeEx` call: winit's own `OleInitialize` (5.19 "OLE and winit")
//! already set up that thread's apartment before any of this runs.

use std::ffi::c_void;
use std::mem::size_of;
use std::path::Path;

use windows::core::{Interface, PCSTR, PCWSTR, PSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::IBindCtx;
use windows::Win32::System::Ole::OleFlushClipboard;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CONTROL, VK_SHIFT};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    DefSubclassProc, IContextMenu, IContextMenu2, IContextMenu3, ILFindLastID, ILFree,
    IShellFolder, RemoveWindowSubclass, SHBindToObject, SHBindToParent, SHParseDisplayName,
    SetWindowSubclass, CMF_EXTENDEDVERBS, CMF_NORMAL, CMIC_MASK_CONTROL_DOWN, CMIC_MASK_PTINVOKE,
    CMIC_MASK_SHIFT_DOWN, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW, SEE_MASK_UNICODE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, TrackPopupMenuEx, HMENU,
    MENUITEMINFOW, MIIM_ID, MIIM_SUBMENU, SW_SHOWNORMAL, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    WM_DRAWITEM, WM_INITMENUPOPUP, WM_MEASUREITEM, WM_MENUCHAR,
};

use super::{MenuOutcome, MenuRequest, ShellMenu, ShellMenuError};
use crate::dnd::windows::{hresult_reason, wide_path};

/// `QueryContextMenu`'s own command-id window (5.25): every id it assigns
/// falls in `ID_FIRST..=ID_LAST`, and the tracking steps subtract `ID_FIRST`
/// back off before calling `GetCommandString`/`InvokeCommand`.
const ID_FIRST: u32 = 1;
const ID_LAST: u32 = 0x7FFF;

/// `CMIC_MASK_UNICODE` (`shlobj_core.h`, documented value `0x4000`): read
/// `CMINVOKECOMMANDINFOEX`'s wide (`*W`) fields instead of its ANSI ones.
/// The `windows` crate's own 0.62.2 `Win32_UI_Shell` constants generate this
/// same value under the name `SEE_MASK_UNICODE` rather than
/// `CMIC_MASK_UNICODE` (the two names share one value in `shlobj_core.h`'s
/// own `#define`s) - reused here under its crate name instead of
/// hand-declaring a numeric literal, unlike the handful of entry points
/// elsewhere in this app that really are absent from the crate (Q83, Q119,
/// Q198, Q240).
const CMIC_MASK_UNICODE: u32 = SEE_MASK_UNICODE;

/// A unique-enough id for the one window subclass this app ever installs,
/// and only for the duration of a single `TrackPopupMenuEx` call (Q269) -
/// nothing else subclasses the main window, so collision is not a concern.
const SUBCLASS_ID: usize = 0x434D_4455; // "CMDU", arbitrary.

/// [`ShellMenu`]'s real, Windows-only implementation (F46.4-F46.6, F46.9,
/// F46.11, F46.12; Q262, Q269, Q270, Q275).
pub struct ShellContextMenu;

impl ShellContextMenu {
    /// No UI loop: resolves `req` into a filled `HMENU` behind a real
    /// `IContextMenu` (plus `IContextMenu2`/`IContextMenu3` where the
    /// target supports them). Tests call this directly, never through
    /// [`ShellMenu::show`] (5.25 "Testing").
    pub(crate) fn prepare(
        &self,
        hwnd: Option<isize>,
        req: &MenuRequest,
    ) -> Result<PreparedMenu, ShellMenuError> {
        // F39.9's own listed case, reused verbatim for F46.11 - checked
        // before anything else is parsed.
        let Some(hwnd_raw) = hwnd else {
            return Err(ShellMenuError {
                path: req.folder_shown.clone(),
                reason: "the main window is not available".to_string(),
            });
        };
        let hwnd = HWND(hwnd_raw as *mut c_void);

        let context_menu = if req.names.is_empty() {
            build_background_context_menu(hwnd, req)?
        } else {
            build_item_context_menu(hwnd, req)?
        };

        // SAFETY: `CreatePopupMenu` takes no arguments; its own `Result`
        // carries any failure.
        let hmenu = unsafe { CreatePopupMenu() }.map_err(|e| ShellMenuError {
            path: req.folder_shown.clone(),
            reason: hresult_reason(e.code().0),
        })?;

        let flags = if req.extended {
            CMF_NORMAL | CMF_EXTENDEDVERBS
        } else {
            CMF_NORMAL
        };
        // SAFETY: `hmenu` was just created above by `CreatePopupMenu` and
        // is not yet shown or read by anything else; `context_menu` is the
        // live `IContextMenu` built just above, not yet released.
        let query_result =
            unsafe { context_menu.QueryContextMenu(hmenu, 0, ID_FIRST, ID_LAST, flags) };
        if let Err(e) = query_result.ok() {
            // SAFETY: `hmenu` is the same live, not-yet-destroyed `HMENU`
            // `CreatePopupMenu` returned just above - the only cleanup this
            // error path needs before returning.
            let _ = unsafe { DestroyMenu(hmenu) };
            return Err(ShellMenuError {
                path: req.folder_shown.clone(),
                reason: hresult_reason(e.code().0),
            });
        }

        // `cast` is a safe method (plain `QueryInterface` plus, on success,
        // an `AddRef` the `windows` crate's own `Drop` later balances) -
        // both are attempted independently, keeping whichever succeed
        // (5.25's own wording), not chained off one another.
        let context_menu3 = context_menu.cast::<IContextMenu3>().ok();
        let context_menu2 = context_menu.cast::<IContextMenu2>().ok();

        Ok(PreparedMenu {
            context_menu,
            context_menu2,
            context_menu3,
            hmenu,
        })
    }
}

impl ShellMenu for ShellContextMenu {
    fn show(
        &mut self,
        hwnd: Option<isize>,
        req: &MenuRequest,
    ) -> Result<MenuOutcome, ShellMenuError> {
        let Some(hwnd_raw) = hwnd else {
            return Err(ShellMenuError {
                path: req.folder_shown.clone(),
                reason: "the main window is not available".to_string(),
            });
        };
        let prepared = self.prepare(hwnd, req)?;
        let hwnd = HWND(hwnd_raw as *mut c_void);
        track(&prepared, hwnd, req)
    }

    fn flush_clipboard(&mut self) {
        // SAFETY: `OleFlushClipboard` takes no arguments. Its `Result` is
        // intentionally discarded (Q275): a failure - for example nothing
        // of this process's own on the clipboard to flush, or another
        // process currently owning the clipboard - is not something this
        // best-effort, once-at-exit call can usefully react to.
        let _ = unsafe { OleFlushClipboard() };
    }
}

/// What [`ShellContextMenu::prepare`] built (5.25): the `IContextMenu`
/// every target supports, the optional `IContextMenu2`/`IContextMenu3` some
/// targets also support, and the filled `HMENU`. `Drop` destroys the
/// `HMENU`; the interfaces release themselves via the `windows` crate's own
/// `Drop`, in field declaration order, after this type's own `drop` runs -
/// safe, since by the time any `PreparedMenu` is dropped,
/// `TrackPopupMenuEx`/`InvokeCommand` (if either ran at all, through
/// `track`, which only ever borrows `self`) have already returned.
pub(crate) struct PreparedMenu {
    context_menu: IContextMenu,
    context_menu2: Option<IContextMenu2>,
    context_menu3: Option<IContextMenu3>,
    hmenu: HMENU,
}

impl Drop for PreparedMenu {
    fn drop(&mut self) {
        // SAFETY: `self.hmenu` is the live `HMENU` `prepare` built via
        // `CreatePopupMenu`, not yet destroyed - `Drop::drop` runs at most
        // once per `PreparedMenu`.
        let _ = unsafe { DestroyMenu(self.hmenu) };
    }
}

impl PreparedMenu {
    /// Test helper too (5.25): the canonical verb of every command in the
    /// menu, submenus included, via
    /// `GetMenuItemCount`/`GetMenuItemInfoW` + `GetCommandString(GCS_VERBW)`.
    /// `None` where a given item's verb lookup fails. Production code only
    /// ever needs one verb at a time (`track`'s own `command_verb` call),
    /// so outside this module's own tests nothing currently calls this -
    /// kept available at `pub(crate)` visibility regardless, per 5.25's own
    /// interface listing.
    #[allow(dead_code)]
    pub(crate) fn verbs(&self) -> Vec<Option<String>> {
        let mut out = Vec::new();
        collect_verbs(&self.context_menu, self.hmenu, &mut out);
        out
    }
}

/// Walks every item of `hmenu`, recursing into submenus (5.25 "every
/// command in the menu, submenus included"), pushing one entry per item
/// that carries a command id in `prepare`'s own `ID_FIRST..=ID_LAST`
/// window. Only `PreparedMenu::verbs` calls this - see its own doc comment
/// for why it is `#[allow(dead_code)]` outside tests.
#[allow(dead_code)]
fn collect_verbs(context_menu: &IContextMenu, hmenu: HMENU, out: &mut Vec<Option<String>>) {
    // SAFETY: `hmenu` is a live `HMENU` - either `PreparedMenu`'s own, or
    // one of its submenus read out of a successful `GetMenuItemInfoW` call
    // below - not yet destroyed.
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    if count <= 0 {
        return;
    }
    for i in 0..count as u32 {
        let mut info = MENUITEMINFOW {
            cbSize: size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_SUBMENU,
            ..Default::default()
        };
        // SAFETY: `info` is a valid, zero-initialized out-buffer whose
        // `cbSize` matches its own real size, as `GetMenuItemInfoW`
        // requires; `hmenu` is the same live menu as above; `i` is in
        // `0..count`, a valid zero-based item position (`fbyposition:
        // true`).
        let got = unsafe { GetMenuItemInfoW(hmenu, i, true, &mut info) };
        if got.is_err() {
            continue;
        }
        if info.wID >= ID_FIRST && info.wID <= ID_LAST {
            out.push(command_verb(context_menu, (info.wID - ID_FIRST) as usize));
        }
        if !info.hSubMenu.is_invalid() {
            collect_verbs(context_menu, info.hSubMenu, out);
        }
    }
}

/// `GetCommandString(offset, GCS_VERBW, ..)` (5.25): `None` on any failure.
/// `GetCommandString`'s buffer parameter is declared as the ANSI `PSTR` even
/// for a wide request (confirmed against the local 0.62.2 source and
/// Explorer's own sample code pattern) - `GCS_VERBW`'s low `GCS_UNICODE` bit
/// tells the handler to treat it as a `u16` buffer instead, with `cchmax`
/// counted in `u16` elements, not bytes.
fn command_verb(context_menu: &IContextMenu, offset: usize) -> Option<String> {
    let mut buf = [0u16; 256];
    let pstr = PSTR(buf.as_mut_ptr() as *mut u8);
    // SAFETY: `buf` is a live local array for the whole call; `cchmax`
    // (`buf.len()`) matches its length in `u16` elements, per
    // `GCS_VERBW`'s own convention above; `preserved: None` is the
    // documented reserved argument.
    let result =
        unsafe { context_menu.GetCommandString(offset, GCS_VERBW, None, pstr, buf.len() as u32) };
    if result.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

/// `path`, NUL-terminated and widened, joined to the shown form of `name`
/// for a [`ShellMenuError`] (5.25: "`path` is `folder_shown` joined with
/// the name being parsed"). Uses [`std::path::MAIN_SEPARATOR`], not a
/// hardcoded `\`, following the T239 fix for the same bug class (display
/// text only, never a real filesystem path).
fn joined_path(folder_shown: &str, name: &str) -> String {
    format!("{folder_shown}{}{name}", std::path::MAIN_SEPARATOR)
}

/// `SHParseDisplayName` for one path (5.25 "`ShellContextMenu::prepare`
/// (Windows)"): `Ok` with the PIDL it allocated (owned by the caller, freed
/// with `ILFree`), `Err` with the formatted OS reason (`hresult_reason`) on
/// failure. The hand-rolled `parse_display_name` in `dnd/windows.rs` calls
/// the same Win32 entry point directly (Q198); this one goes through the
/// `windows` crate instead (Q262), so the two are kept separate rather than
/// shared.
fn parse_display_name(path: &Path) -> Result<*mut ITEMIDLIST, String> {
    let wide = wide_path(path);
    let pcwstr = PCWSTR(wide.as_ptr());
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    // SAFETY: `wide` is a live, NUL-terminated wide string for the duration
    // of this call; `pbc: None` is a documented optional
    // `SHParseDisplayName` argument; `pidl` is a valid, initialized
    // out-pointer the call writes through; `psfgaoout: None` requests no
    // attributes back.
    let result = unsafe { SHParseDisplayName(pcwstr, None::<&IBindCtx>, &mut pidl, 0, None) };
    match result {
        Ok(()) if !pidl.is_null() => Ok(pidl),
        // `SHParseDisplayName` reporting success with a null PIDL is not a
        // documented outcome - `E_FAIL` (`0x80004005`) reads better than
        // "error 0x00000000" for this practically-unreachable edge case.
        Ok(()) => Err(hresult_reason(0x8000_4005u32 as i32)),
        Err(e) => Err(hresult_reason(e.code().0)),
    }
}

/// RAII guard freeing every PIDL a `prepare` helper allocates, on every
/// exit path (5.25 "Clean-up") - the same shape as `dnd/windows.rs`'s own
/// `PreparedDrag` guard (5.19), but scoped to a single helper function
/// rather than carried into a later call, since nothing after
/// `GetUIObjectOf`/`CreateViewObject` returns needs the PIDLs that built
/// it.
#[derive(Default)]
struct PidlGuard {
    pidls: Vec<*mut ITEMIDLIST>,
}

impl PidlGuard {
    fn push(&mut self, pidl: *mut ITEMIDLIST) {
        self.pidls.push(pidl);
    }
}

impl Drop for PidlGuard {
    fn drop(&mut self) {
        for &pidl in &self.pidls {
            // SAFETY: `pidl` is one of this guard's own `SHParseDisplayName`
            // results, pushed exactly once right after it was allocated and
            // never freed anywhere else - `Drop::drop` runs at most once
            // per `PidlGuard`.
            unsafe { ILFree(Some(pidl as *const _)) };
        }
    }
}

/// Item menu (`req.names` not empty, 5.25): `SHParseDisplayName` for each
/// name joined onto `req.folder`, `SHBindToParent::<IShellFolder>` on the
/// first to get the shared parent folder (every name comes from the one
/// panel, so they share it), each PIDL's own last component via
/// `ILFindLastID`, then `GetUIObjectOf`.
fn build_item_context_menu(hwnd: HWND, req: &MenuRequest) -> Result<IContextMenu, ShellMenuError> {
    let mut guard = PidlGuard::default();
    for name in &req.names {
        let item_path = req.folder.join(name);
        let pidl = parse_display_name(&item_path).map_err(|reason| ShellMenuError {
            path: joined_path(&req.folder_shown, name),
            reason,
        })?;
        guard.push(pidl);
    }

    // `req.names` is never empty on this path (`prepare` only calls this
    // helper when it is not), so `guard.pidls[0]` always exists.
    let first_pidl = guard.pidls[0];
    let first_name = &req.names[0];
    // SAFETY: `first_pidl` is the first of the PIDLs just parsed above,
    // kept alive by `guard` for the rest of this function; `ppidllast:
    // None` is not requested, since each child id is read separately below
    // via `ILFindLastID` instead.
    let parent: IShellFolder =
        unsafe { SHBindToParent(first_pidl, None) }.map_err(|e| ShellMenuError {
            path: joined_path(&req.folder_shown, first_name),
            reason: hresult_reason(e.code().0),
        })?;

    let children: Vec<*const ITEMIDLIST> = guard
        .pidls
        .iter()
        // SAFETY: each `pidl` is one of `guard`'s own live PIDLs, not yet
        // freed; `ILFindLastID` only reads through it and returns a
        // pointer into that same allocation - no new allocation to free.
        .map(|&pidl| unsafe { ILFindLastID(pidl) } as *const _)
        .collect();

    // SAFETY: `hwnd` names the main window's own HWND, per `prepare`'s own
    // contract; every entry of `children` points into one of `guard`'s live
    // PIDLs, all sharing `parent` as their real parent folder; `rgfreserved:
    // None` requests no reserved attribute flags.
    unsafe { parent.GetUIObjectOf::<IContextMenu>(hwnd, &children, None) }.map_err(|e| {
        ShellMenuError {
            path: joined_path(&req.folder_shown, first_name),
            reason: hresult_reason(e.code().0),
        }
    })
}

/// Background menu (`req.names` empty, 5.25): `SHParseDisplayName(req.folder)`,
/// `SHBindToObject::<IShellFolder>(None, pidl, None)` (a null parent means
/// the desktop, which also works for drive and share roots), then
/// `CreateViewObject`.
fn build_background_context_menu(
    hwnd: HWND,
    req: &MenuRequest,
) -> Result<IContextMenu, ShellMenuError> {
    let pidl = parse_display_name(&req.folder).map_err(|reason| ShellMenuError {
        path: req.folder_shown.clone(),
        reason,
    })?;
    let mut guard = PidlGuard::default();
    guard.push(pidl);

    // SAFETY: `pidl` is the PIDL just parsed above, kept alive by `guard`
    // for the rest of this function; `psf: None` means "bind against the
    // desktop", documented as valid for any absolute PIDL including drive
    // and share roots; `pbc: None` requests no bind context.
    let folder: IShellFolder = unsafe {
        SHBindToObject(None::<&IShellFolder>, pidl, None::<&IBindCtx>)
    }
    .map_err(|e| ShellMenuError {
        path: req.folder_shown.clone(),
        reason: hresult_reason(e.code().0),
    })?;

    // SAFETY: `hwnd` names the main window's own HWND, per `prepare`'s own
    // contract; `folder` is the live `IShellFolder` just bound above.
    unsafe { folder.CreateViewObject::<IContextMenu>(hwnd) }.map_err(|e| ShellMenuError {
        path: req.folder_shown.clone(),
        reason: hresult_reason(e.code().0),
    })
}

/// What `menu_subclass_proc` reads back through `dwRefData` (5.25's
/// tracking bullet 2): borrowed, not owned, since `track` keeps the real
/// `PreparedMenu` (and thus the real interfaces) alive for the whole call.
struct Forward<'a> {
    context_menu2: Option<&'a IContextMenu2>,
    context_menu3: Option<&'a IContextMenu3>,
}

/// RAII guard for `RemoveWindowSubclass` (5.25's tracking bullet 2): "a
/// guard calls `RemoveWindowSubclass` on every path, right after step 3
/// [`TrackPopupMenuEx`], while `forward` is still alive." `track` drops
/// this immediately after `TrackPopupMenuEx` returns, before doing
/// anything else (Q269 - "the procedure is installed only for the duration
/// of step 3").
struct SubclassGuard {
    hwnd: HWND,
}

impl Drop for SubclassGuard {
    fn drop(&mut self) {
        // SAFETY: `self.hwnd` is the same `HWND` `track` passed to
        // `SetWindowSubclass` just before creating this guard, with the
        // same procedure and id below. Removing a subclass that was never
        // actually installed (for example because `SetWindowSubclass`
        // itself failed) is documented as a harmless no-op -
        // `RemoveWindowSubclass` then just returns `FALSE`.
        let _ = unsafe { RemoveWindowSubclass(self.hwnd, Some(menu_subclass_proc), SUBCLASS_ID) };
    }
}

/// The tracking/invoking steps (5.25 "`ShellContextMenu` tracking
/// (Windows), after `prepare`."), run after [`ShellContextMenu::prepare`]
/// has already built `prepared`.
fn track(
    prepared: &PreparedMenu,
    hwnd: HWND,
    req: &MenuRequest,
) -> Result<MenuOutcome, ShellMenuError> {
    let mut pt = POINT {
        x: req.client_pos.0.round() as i32,
        y: req.client_pos.1.round() as i32,
    };
    // SAFETY: `hwnd` names the main window's own HWND, per this function's
    // own contract; `pt` is a live local the call overwrites in place with
    // the equivalent screen coordinates. Any failure is ignored
    // (best-effort: Microsoft's docs name no realistic failure mode for a
    // valid window handle) - the menu would then show at a slightly wrong
    // position rather than not show at all.
    let _ = unsafe { ClientToScreen(hwnd, &mut pt) };

    let forward = Forward {
        context_menu2: prepared.context_menu2.as_ref(),
        context_menu3: prepared.context_menu3.as_ref(),
    };
    let forward_ptr = std::ptr::addr_of!(forward) as usize;
    // SAFETY: `hwnd` is the main window's own HWND; `menu_subclass_proc` is
    // a valid `SUBCLASSPROC`; `SUBCLASS_ID` is this module's own unique id,
    // used nowhere else; `forward_ptr` names `forward`, a live local for
    // the rest of this function, read back only from inside the
    // synchronous `TrackPopupMenuEx` call below, on this same thread, for
    // the duration this subclass stays installed.
    let _ = unsafe { SetWindowSubclass(hwnd, Some(menu_subclass_proc), SUBCLASS_ID, forward_ptr) };
    let guard = SubclassGuard { hwnd };

    // SAFETY: `prepared.hmenu` is the live, filled `HMENU` `prepare` built;
    // `hwnd` is the main window's own HWND, already the foreground window
    // (the user just clicked it) per 5.25's own note, so no
    // `SetForegroundWindow`/`WM_NULL` trick is needed; `lptpm: None`
    // requests no exclusion rectangle. This call blocks until the menu
    // closes, running Windows' own modal loop - `menu_subclass_proc` may
    // run synchronously on this same thread while it does, but nothing
    // else does (5.25 "Threading and safety").
    let raw_cmd = unsafe {
        TrackPopupMenuEx(
            prepared.hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
            pt.x,
            pt.y,
            hwnd,
            None,
        )
    };
    // Removed right after step 3, while `forward` (still in scope below)
    // is still alive - Q269.
    drop(guard);

    let cmd = raw_cmd.0;
    if cmd == 0 {
        return Ok(MenuOutcome::Dismissed);
    }

    let offset = (cmd as u32).saturating_sub(ID_FIRST) as usize;
    let verb = command_verb(&prepared.context_menu, offset);
    if req.single_dir
        && verb
            .as_deref()
            .is_some_and(|v| v.eq_ignore_ascii_case("open"))
    {
        return Ok(MenuOutcome::OpenFolder);
    }

    invoke(&prepared.context_menu, hwnd, offset, pt, req);
    Ok(MenuOutcome::Invoked)
}

/// Step 5 of 5.25's tracking bullet: a zeroed `CMINVOKECOMMANDINFOEX`
/// handed to `InvokeCommand` through the `CMINVOKECOMMANDINFO*` the real
/// signature takes - documented as safe because `CMINVOKECOMMANDINFOEX`'s
/// own first nine fields are laid out identically to `CMINVOKECOMMANDINFO`
/// (both `#[repr(C)]`), with `cbSize` telling the handler which of the two
/// it actually received.
fn invoke(context_menu: &IContextMenu, hwnd: HWND, offset: usize, pt: POINT, req: &MenuRequest) {
    // SAFETY: both calls only read the current state of a physical key,
    // never change anything.
    let shift_down = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
    let control_down = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;

    let mut mask = CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE;
    if shift_down {
        mask |= CMIC_MASK_SHIFT_DOWN;
    }
    if control_down {
        mask |= CMIC_MASK_CONTROL_DOWN;
    }

    let dir_wide = wide_path(&req.folder);
    let offset_u16 = offset.min(u16::MAX as usize) as u16;

    let ici = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: mask,
        hwnd,
        lpVerb: PCSTR(offset_u16 as usize as *const u8),
        lpVerbW: PCWSTR(offset_u16 as usize as *const u16),
        lpDirectoryW: PCWSTR(dir_wide.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: pt,
        ..Default::default()
    };

    // SAFETY: `ici` is a fully initialized `CMINVOKECOMMANDINFOEX`, cast
    // below to `*const CMINVOKECOMMANDINFO` as documented (see this
    // function's own doc comment); `CMIC_MASK_UNICODE` tells the handler to
    // read the `*W` fields instead of the ANSI ones, so `lpVerb`'s
    // "fake pointer" encoding of `offset_u16` (`MAKEINTRESOURCEA`'s own
    // convention - a value below 0x10000 is a resource id, not a real
    // pointer, and a well-behaved handler never dereferences it as a
    // string) is never actually read; `dir_wide` is a live, NUL-terminated
    // wide buffer for the duration of this call. The `HRESULT` is
    // intentionally ignored (Q272) - `InvokeCommand` may run its handler
    // synchronously (no `CMIC_MASK_ASYNCOK`/`CMIC_MASK_NOASYNC` is set), so
    // this blocks until it returns, same as Explorer's own menu.
    let _ = unsafe {
        context_menu
            .InvokeCommand(&ici as *const CMINVOKECOMMANDINFOEX as *const CMINVOKECOMMANDINFO)
    };
}

/// The window-subclass procedure 5.25 describes, installed only for the
/// duration of a single `TrackPopupMenuEx` call (Q269). Never panics: no
/// `unwrap`, no indexing that can fail - this runs inside a system modal
/// loop, where a panic would unwind through foreign (Win32) stack frames.
unsafe extern "system" fn menu_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    let is_menu_message = match umsg {
        WM_INITMENUPOPUP | WM_MENUCHAR => true,
        WM_MEASUREITEM | WM_DRAWITEM => wparam.0 == 0,
        _ => false,
    };
    if is_menu_message && dwrefdata != 0 {
        // SAFETY: `dwrefdata` is the address of the `Forward` value
        // `track` keeps alive on its own stack for the whole time this
        // subclass stays installed (5.25's tracking bullet 2) - this
        // procedure only ever runs synchronously from inside that same
        // `TrackPopupMenuEx` call, on this same thread, so the pointee is
        // still live for as long as this call can happen at all.
        let forward = unsafe { &*(dwrefdata as *const Forward) };
        if let Some(menu3) = forward.context_menu3 {
            let mut lresult = LRESULT(0);
            // SAFETY: `menu3` is a live `IContextMenu3` `track`'s own
            // `PreparedMenu` still owns; `lresult` is a valid, initialized
            // out-pointer the call writes through.
            let result = unsafe { menu3.HandleMenuMsg2(umsg, wparam, lparam, Some(&mut lresult)) };
            if result.is_ok() {
                return lresult;
            }
        } else if umsg != WM_MENUCHAR {
            if let Some(menu2) = forward.context_menu2 {
                // SAFETY: `menu2` is a live `IContextMenu2` `track`'s own
                // `PreparedMenu` still owns.
                let result = unsafe { menu2.HandleMenuMsg(umsg, wparam, lparam) };
                if result.is_ok() {
                    return LRESULT(if umsg == WM_INITMENUPOPUP { 0 } else { 1 });
                }
            }
        }
    }
    // SAFETY: `hwnd` is the window this procedure was subclassed onto;
    // passing every unhandled message through to winit's own window
    // procedure unchanged is exactly what `DefSubclassProc` is for.
    unsafe { DefSubclassProc(hwnd, umsg, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Side;
    use std::path::PathBuf;

    fn req_for(folder: &Path, names: &[&str], single_dir: bool) -> MenuRequest {
        MenuRequest {
            side: Side::Left,
            folder: folder.to_path_buf(),
            folder_shown: folder.display().to_string(),
            names: names.iter().map(|s| s.to_string()).collect(),
            single_dir,
            extended: false,
            client_pos: (0.0, 0.0),
        }
    }

    /// `SHBindToObject`/`IShellFolder::CreateViewObject` (the background
    /// menu's own path) need COM initialized on the calling thread - unlike
    /// `GetUIObjectOf` (the item menu's own path), confirmed empirically:
    /// without this, `background_menu_for_the_tempdir_builds_and_has_properties`
    /// and `background_menu_for_the_drive_root_builds` below both fail with
    /// `CO_E_NOTINITIALIZED` (`0x800401f0`). In the real app, winit's own
    /// `OleInitialize` on the UI thread already does this once (Q198/5.19
    /// "OLE and winit"), which no test thread ever runs - each `#[test]` fn
    /// gets its own fresh OS thread from the test harness, so this
    /// initializes COM on it for the duration of `f` and tears it down
    /// again. The same pattern as `dnd/windows.rs`'s own `with_com`, kept
    /// separate since that one hand-declares `CoInitializeEx`/
    /// `CoUninitialize` itself (Q198) where this one goes through the
    /// `windows` crate instead (Q262).
    fn with_com<R>(f: impl FnOnce() -> R) -> R {
        use windows::Win32::System::Com::{
            CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED,
        };
        // SAFETY: `pvreserved: None` is the documented "reserved, must be
        // NULL" argument; `COINIT_APARTMENTTHREADED` is a valid `COINIT`
        // value, and this is the first `CoInitializeEx` call on this fresh
        // test thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let result = f();
        if hr.is_ok() {
            // SAFETY: matches the successful `CoInitializeEx` call above,
            // on this same thread, exactly once.
            unsafe { CoUninitialize() };
        }
        result
    }

    /// Pins `CMIC_MASK_UNICODE` to the `windows` crate's own
    /// `SEE_MASK_UNICODE` (the review that caught this: a hand-declared
    /// `0x0400_0000` literal here once silently matched
    /// `CMIC_MASK_FLAG_LOG_USAGE` instead, sending every `InvokeCommand`
    /// call as ANSI) - so a future edit can't reintroduce the wrong value
    /// without a test failing.
    #[test]
    fn cmic_mask_unicode_matches_the_crates_see_mask_unicode() {
        assert_eq!(
            CMIC_MASK_UNICODE,
            windows::Win32::UI::Shell::SEE_MASK_UNICODE
        );
    }

    /// 5.25's one case that needs no real window and no shell call at all -
    /// checked before anything else is parsed, for both the item and the
    /// background branch.
    #[test]
    fn hwnd_none_gives_the_main_window_unavailable_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        let req = req_for(dir.path(), &["a.txt"], false);

        let err = match (ShellContextMenu).prepare(None, &req) {
            Err(e) => e,
            Ok(_) => panic!("expected Err for hwnd: None"),
        };
        assert_eq!(err.reason, "the main window is not available");
    }

    /// Needs a real top-level window handle - `prepare` itself never shows
    /// anything, so a hidden message-only-adjacent window is enough and no
    /// visible window ever appears (CLAUDE.md's headless-testing rule).
    struct TestWindow {
        hwnd: HWND,
    }

    impl TestWindow {
        fn new() -> Self {
            use windows::Win32::UI::WindowsAndMessaging::{
                CreateWindowExW, WINDOW_EX_STYLE, WINDOW_STYLE,
            };
            let class_name = wide_path(Path::new("STATIC"));
            // SAFETY: `"STATIC"` is a built-in window class every process
            // can create without registering anything; every other
            // argument is either a documented default (`0`/`None`) or a
            // fixed, harmless size - this never shows a window (no
            // `WS_VISIBLE` style), so nothing ever appears on screen.
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR(class_name.as_ptr()),
                    PCWSTR(class_name.as_ptr()),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    None,
                    None,
                )
            }
            .expect("create a hidden STATIC test window");
            TestWindow { hwnd }
        }
    }

    impl Drop for TestWindow {
        fn drop(&mut self) {
            use windows::Win32::UI::WindowsAndMessaging::DestroyWindow;
            // SAFETY: `self.hwnd` is the live window `new` created above,
            // not yet destroyed - `Drop::drop` runs at most once per
            // `TestWindow`.
            let _ = unsafe { DestroyWindow(self.hwnd) };
        }
    }

    /// Counts only *top-level* items of `hmenu` that carry a real command id
    /// (`GetMenuItemInfoW` with no recursion into `hSubMenu`) - the
    /// non-recursive sibling of [`collect_verbs`], kept local to this test
    /// so it does not share a bug with the production code it is checking.
    fn top_level_command_count(hmenu: HMENU) -> usize {
        // SAFETY: `hmenu` is a live `HMENU` a test's own `PreparedMenu` owns,
        // not yet destroyed.
        let count = unsafe { GetMenuItemCount(Some(hmenu)) };
        let mut top_level_ids = 0usize;
        for i in 0..count.max(0) as u32 {
            let mut info = MENUITEMINFOW {
                cbSize: size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID,
                ..Default::default()
            };
            // SAFETY: `info` is a valid, zero-initialized out-buffer whose
            // `cbSize` matches its own real size; `hmenu` is the same live
            // menu as above; `i` is in `0..count`.
            let got = unsafe { GetMenuItemInfoW(hmenu, i, true, &mut info) };
            if got.is_ok() && info.wID >= ID_FIRST && info.wID <= ID_LAST {
                top_level_ids += 1;
            }
        }
        top_level_ids
    }

    /// Closes a real gap none of the original 17 tests covered: every one of
    /// them only ever checked top-level verbs. DESIGN.md 5.25 requires
    /// `verbs()` to walk "every command in the menu, submenus included" -
    /// a real file's classic shell menu on a real machine has at least one
    /// submenu with its own commands (`Open with`, `Send to`, `New`, a
    /// third-party cascade, ...), so comparing `verbs().len()` (which
    /// recurses) against a top-level-only count proves `collect_verbs`
    /// actually descended into at least one of them, rather than only ever
    /// reading the top level `prepare` built.
    #[test]
    fn item_menu_verbs_includes_entries_found_only_inside_a_submenu() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["a.txt"], false);

        with_com(|| {
            let prepared = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            };
            let top_level_ids = top_level_command_count(prepared.hmenu);
            let verbs = prepared.verbs();
            assert!(
                verbs.len() > top_level_ids,
                "verbs() ({}) should include entries found only inside a submenu \
                 beyond the {top_level_ids} top-level commands - got {verbs:?}",
                verbs.len(),
            );
        });
    }

    /// Closes a real gap: every one of the original 17 tests built its
    /// `MenuRequest` with `extended: false` (`req_for`'s own default), so a
    /// bug making `prepare`'s `flags` always or never include
    /// `CMF_EXTENDEDVERBS` - regardless of `req.extended` - would not have
    /// been caught. A folder background menu is used because, empirically
    /// on this machine, holding Shift while right-clicking empty folder
    /// space adds real extra commands (for example "Open PowerShell window
    /// here"/"Open Windows Terminal here"-style entries) that a plain
    /// right-click does not show - a standard, Microsoft-shipped shell
    /// feature present on any ordinary Windows install, not a third-party
    /// extra this specific machine happens to have.
    #[test]
    fn background_menu_with_extended_true_has_more_verbs_than_without_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let win = TestWindow::new();
        let mut req_extended = req_for(dir.path(), &[], false);
        req_extended.extended = true;
        let req_plain = req_for(dir.path(), &[], false);

        with_com(|| {
            let plain = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req_plain) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok for extended: false, got Err({e:?})"),
            };
            let extended =
                match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req_extended) {
                    Ok(p) => p,
                    Err(e) => panic!("expected Ok for extended: true, got Err({e:?})"),
                };
            let plain_verbs = plain.verbs();
            let extended_verbs = extended.verbs();
            assert!(
                extended_verbs.len() > plain_verbs.len(),
                "extended: true should add at least one extended-only verb over \
                 extended: false - plain: {plain_verbs:?}, extended: {extended_verbs:?}"
            );
        });
    }

    /// Closes a real gap: `req.names` mixing a file and a folder (not just
    /// "two files" or "one folder" alone) exercises the same
    /// `build_item_context_menu`/`GetUIObjectOf` path as a heterogeneous
    /// real-world multi-select, where `single_dir` is always `false`
    /// (computed by `shellmenu::menu_items`, pinned on this exact mix by
    /// `marked_folder_plus_a_file_is_not_single_dir` in `shellmenu/mod.rs`) -
    /// this test instead confirms the underlying shell call itself does not
    /// error out or behave oddly for such a selection.
    #[test]
    fn item_menu_for_a_mixed_file_and_folder_selection_builds() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["a.txt", "sub"], false);

        with_com(
            || match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(_) => {}
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            },
        );
    }

    #[test]
    fn item_menu_for_one_file_has_properties_and_delete_but_not_rename() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["a.txt"], false);

        with_com(|| {
            let prepared = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            };
            let verbs = prepared.verbs();
            let has_verb = |want: &str| {
                verbs
                    .iter()
                    .any(|v| v.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(want)))
            };
            assert!(has_verb("properties"), "verbs: {verbs:?}");
            assert!(has_verb("delete"), "verbs: {verbs:?}");
            assert!(!has_verb("rename"), "verbs: {verbs:?}");
        });
    }

    #[test]
    fn item_menu_for_two_files_builds() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        std::fs::write(dir.path().join("b.txt"), b"b").expect("write b.txt");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["a.txt", "b.txt"], false);

        with_com(
            || match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(_) => {}
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            },
        );
    }

    #[test]
    fn item_menu_for_one_folder_builds() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["sub"], true);

        with_com(
            || match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(_) => {}
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            },
        );
    }

    #[test]
    fn background_menu_for_the_tempdir_builds_and_has_properties() {
        let dir = tempfile::tempdir().expect("tempdir");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &[], false);

        with_com(|| {
            let prepared = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            };
            let verbs = prepared.verbs();
            assert!(
                verbs.iter().any(|v| v
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case("properties"))),
                "verbs: {verbs:?}"
            );
        });
    }

    #[test]
    fn background_menu_for_the_drive_root_builds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut root = PathBuf::new();
        if let Some(component) = dir.path().components().next() {
            root.push(component);
        }
        let win = TestWindow::new();
        let req = req_for(&root, &[], false);

        with_com(
            || match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(_) => {}
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            },
        );
    }

    /// `\\naska\web`'s real display form (`net::UncPath::windows_path`, via
    /// `net::ShareName::root_text`): a trailing backslash, unlike a local
    /// drive root's own `PathBuf`, which `std::path` already normalizes the
    /// same way. T245's own tests build `req.folder` this way so they match
    /// what `AppState::context_click` (T241) would actually hand `prepare`
    /// for a share's own root, not a hand-trimmed approximation of it.
    const T245_REAL_SHARE_ROOT: &str = r"\\naska\web\";

    /// T245 (F46): a bare UNC share root (`\\naska\web`, as opposed to a
    /// folder inside it) found by T244's hand check to get "no usable
    /// menu" in the real app - this is the closest working comparison the
    /// filed task names, `background_menu_for_the_drive_root_builds` above,
    /// aimed at a real share's own root instead of a local drive's.
    /// `#[ignore]`d (needs a real, reachable SMB share on this machine's
    /// LAN, not just a real local filesystem like every other test in this
    /// module) - run by hand with `cargo test -- --ignored`.
    ///
    /// Investigated for T245 (same real share, same production
    /// `prepare` call, with COM initialized the same way
    /// `background_menu_for_the_drive_root_builds` needs it): `prepare`
    /// already builds a working background menu for `\\naska\web` today -
    /// `verbs()` includes `properties` and `New`, the same shape as the
    /// local-tempdir and drive-root cases above, not a cut-down or
    /// non-filesystem menu. No `SHParseDisplayName`/`SHBindToObject`
    /// difference was found between a bare share root and a drive root or
    /// an ordinary folder, with or without a trailing backslash. This test
    /// pins that working behavior down; see this module's own report for
    /// the full investigation and why no code change followed from it.
    #[test]
    #[ignore]
    fn background_menu_for_a_real_unc_share_root_builds_and_has_properties() {
        let win = TestWindow::new();
        let share_root = PathBuf::from(T245_REAL_SHARE_ROOT);
        let req = req_for(&share_root, &[], false);

        with_com(|| {
            let prepared = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            };
            let verbs = prepared.verbs();
            assert!(
                verbs.iter().any(|v| v
                    .as_deref()
                    .is_some_and(|v| v.eq_ignore_ascii_case("properties"))),
                "verbs: {verbs:?}"
            );
        });
    }

    /// T245's item-menu half of the same real-share comparison: a real
    /// entry sitting directly at the share's own root (not one level down,
    /// which T244's hand check already found working) still gets `Copy`
    /// and `Delete`, the same as `item_menu_for_one_file_has_properties_and_delete_but_not_rename`
    /// above checks for a local file. Reads whatever the share's root
    /// happens to contain right now, rather than hardcoding one file name,
    /// so this does not depend on the share's exact contents staying the
    /// same - it is skipped (not failed) if the root is currently empty.
    /// `#[ignore]`d for the same reason as the background test above.
    #[test]
    #[ignore]
    fn item_menu_for_a_real_entry_at_a_unc_share_root_has_copy_and_delete() {
        let win = TestWindow::new();
        let share_root = PathBuf::from(T245_REAL_SHARE_ROOT);
        let Some(entry) = std::fs::read_dir(&share_root)
            .expect("read the real share's root")
            .filter_map(|e| e.ok())
            .next()
        else {
            eprintln!("skipping: {T245_REAL_SHARE_ROOT} has no entries to test against");
            return;
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        let req = req_for(&share_root, &[&name], false);

        with_com(|| {
            let prepared = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Ok(p) => p,
                Err(e) => panic!("expected Ok, got Err({e:?})"),
            };
            let verbs = prepared.verbs();
            let has_verb = |want: &str| {
                verbs
                    .iter()
                    .any(|v| v.as_deref().is_some_and(|v| v.eq_ignore_ascii_case(want)))
            };
            assert!(has_verb("copy"), "verbs: {verbs:?}");
            assert!(has_verb("delete"), "verbs: {verbs:?}");
            assert!(has_verb("properties"), "verbs: {verbs:?}");
        });
    }

    #[test]
    fn a_file_deleted_after_being_listed_gives_an_error_with_its_path_and_a_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("gone.txt");
        std::fs::write(&missing, b"x").expect("write gone.txt");
        std::fs::remove_file(&missing).expect("remove gone.txt");
        let win = TestWindow::new();
        let req = req_for(dir.path(), &["gone.txt"], false);

        with_com(|| {
            let err = match (ShellContextMenu).prepare(Some(win.hwnd.0 as isize), &req) {
                Err(e) => e,
                Ok(_) => panic!("expected Err for a deleted file"),
            };
            assert_eq!(err.path, joined_path(&req.folder_shown, "gone.txt"));
            assert!(!err.reason.is_empty());
        });
    }
}
