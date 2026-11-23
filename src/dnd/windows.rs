//! T175 (F39, 5.19 "`WinPointerProbe` (Windows)"): [`WinPointerProbe`], the
//! only Windows API call drag-in needs - finding the OS pointer position in
//! the main window's client area, in physical pixels, via `GetCursorPos`
//! then `ScreenToClient`. This matters because the drag source program holds
//! the mouse capture for the whole OS drag (Q195's own fact, read out of
//! winit's drop-target source): our window gets no move events while a drag
//! is over it, so egui's own pointer position goes stale the moment a drag
//! starts.
//!
//! T176 (F39.8, F39.9, Q198, 5.19 "`ShellDragSource::run`") adds
//! [`ShellDragSource`], the real `DragSource`: it hands the shell its own
//! `IDataObject` for the dragged rows (`SHParseDisplayName` +
//! `SHCreateDataObject`, [`ShellDragSource::prepare`]) and then runs the
//! shell's own drag loop over it (`SHDoDragDrop`), so every drop target that
//! already accepts an Explorer drag accepts this one too. `pDropSource` is
//! passed as `NULL`: Microsoft documents this as valid since Vista (the
//! shell builds its own default drop source and drag image in that case),
//! confirmed against the current documentation before this task started, so
//! no hand-written `IDropSource` fallback is built.

use std::ffi::c_void;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::dnd::{DragError, DragOut, DragOutcome, DragSource, PointerProbe};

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

/// `DROPEFFECT_COPY` (`oleidl.h`): the only effect [`ShellDragSource::run`]
/// offers Windows (F39.8, Q193 - "copy is the only allowed effect").
const DROPEFFECT_COPY: u32 = 1;
/// `SHDoDragDrop`'s own "the drop happened" result (F39.8).
const DRAGDROP_S_DROP: i32 = 0x0004_0100;
/// `SHDoDragDrop`'s own "Esc, or a drop nothing accepted" result (F39.8).
const DRAGDROP_S_CANCEL: i32 = 0x0004_0101;

/// Win32's `GUID` layout (5.19's "`ShellDragSource::run`": "a local
/// `#[repr(C)] Guid` constant") - the same field list `icons::windows`'s own
/// private `Guid` uses for its one hard-coded interface id, declared again
/// here rather than shared, since both are small file-private helpers for
/// a single constant each (Q83/Q119's "declare the handful of entry points
/// locally" choice applies to types, not just functions).
#[repr(C)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

/// `IID_IDataObject` (`{0000010E-0000-0000-C000-000000000046}`), the
/// well-known interface id `SHCreateDataObject`'s `riid` argument asks for.
const IID_IDATAOBJECT: Guid = Guid {
    data1: 0x0000_010E,
    data2: 0x0000,
    data3: 0x0000,
    data4: [0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46],
};

/// The first three entries of every COM vtable (`IUnknown`'s own layout),
/// enough to call `Release` (slot 2) on the `IDataObject`
/// `SHCreateDataObject` hands back - no `windows`/`windows-sys` crate
/// (Q198/Q83/Q119), so this is the one COM vtable call this file reaches by
/// hand rather than through a method syntax some crate provides.
#[repr(C)]
struct IUnknownVtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const Guid, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[link(name = "shell32")]
extern "system" {
    /// Resolves `pszName` into a shell item ID list (5.19
    /// "`ShellDragSource::run`"). `pbc` and `psfgaoOut` are both documented
    /// as optional; `prepare` passes `NULL` for both, and `0` for `sfgaoIn`
    /// (no attributes are requested back).
    #[allow(non_snake_case)]
    fn SHParseDisplayName(
        pszName: *const u16,
        pbc: *mut c_void,
        ppidl: *mut *mut c_void,
        sfgaoIn: u32,
        psfgaoOut: *mut u32,
    ) -> i32;
    /// Returns a pointer to the last (child) ID in `pidl`'s own list - a
    /// view into `pidl`'s existing allocation, not a new one, so nothing
    /// extra needs freeing for this call's own result (only `pidl` itself
    /// does, via `ILFree`, once).
    #[allow(non_snake_case)]
    fn ILFindLastID(pidl: *const c_void) -> *const c_void;
    /// Frees a PIDL allocated by the shell (`SHParseDisplayName`'s own
    /// result, here).
    #[allow(non_snake_case)]
    fn ILFree(pidl: *mut c_void);
    /// Builds the shell's own `IDataObject` for `cidl` children of
    /// `pidlFolder` (5.19 "`ShellDragSource::run`"): the same data object
    /// Explorer itself drags, carrying `CF_HDROP`, the shell ID lists and
    /// UNC paths (Q198). `pdtInner` (an optional inner object to aggregate)
    /// is always `NULL` here - nothing in this app has one to aggregate.
    #[allow(non_snake_case)]
    fn SHCreateDataObject(
        pidlFolder: *const c_void,
        cidl: u32,
        apidl: *const *const c_void,
        pdtInner: *mut c_void,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> i32;
    /// Runs the shell's own OS drag loop over `pDataObject`, blocking until
    /// the drop or cancel (Q200). `pDropSource: NULL` is documented (since
    /// Vista) as "use the shell's own default drop source", which this
    /// task's own brief confirmed against Microsoft's current
    /// documentation - so no hand-written `IDropSource` is passed here.
    #[allow(non_snake_case)]
    fn SHDoDragDrop(
        hwnd: *mut c_void,
        pDataObject: *mut c_void,
        pDropSource: *mut c_void,
        dwOKEffect: u32,
        pdwEffect: *mut u32,
    ) -> i32;
}

/// `path`, NUL-terminated and widened, for a Win32 wide-string argument -
/// the same `OsStrExt::encode_wide` pattern `icons::windows`'s own `to_wide`
/// uses for a `str`.
pub(crate) fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 5.19's exact rule for turning an HRESULT into [`DragError::reason`]: a
/// `0x8007xxxx`-coded failure (`HRESULT_FROM_WIN32`'s own range) is the
/// underlying Win32 error, rendered the same way the app already formats an
/// OS error elsewhere (F1.11, e.g. `app.rs`'s `Cannot open "<path>":
/// {source}`) - `io::Error`'s own `Display`, which is what F39.9's design
/// text names as the convention to match here. This is *not*
/// `net::os_text`: that helper strips `io::Error`'s own trailing `" (os
/// error N)"` suffix, which is `os_text`'s established convention for
/// *network* errors elsewhere in this codebase, not the one F1.11's own
/// "Cannot ..." dialogs use. Anything outside the `0x8007xxxx` range is
/// shown as `error 0x<8 hex digits>`.
pub(crate) fn hresult_reason(hr: i32) -> String {
    let bits = hr as u32;
    if bits & 0xFFFF_0000 == 0x8007_0000 {
        let win32_code = (bits & 0xFFFF) as i32;
        io::Error::from_raw_os_error(win32_code).to_string()
    } else {
        format!("error 0x{bits:08x}")
    }
}

/// Calls `IUnknown::Release` (vtable slot 2) on `obj`.
///
/// # Safety
///
/// `obj` must be a live, valid `IDataObject*` (or any other COM interface
/// pointer whose vtable begins with `IUnknown`'s own three slots -
/// `QueryInterface`, `AddRef`, `Release`, in that order), not yet released.
/// Calling this on a null, dangling, or already-released pointer is
/// undefined behavior.
unsafe fn release_data_object(obj: *mut c_void) {
    let vtbl = *(obj as *const *const IUnknownVtbl);
    ((*vtbl).release)(obj);
}

/// What [`ShellDragSource::prepare`] built, and the RAII guard 5.19 asks
/// for: holds every PIDL `prepare` allocated (the folder's own, and each
/// dragged item's) alongside the `IDataObject` itself, and frees all of it
/// exactly once, from `Drop`, on every exit path - a `prepare` that fails
/// partway through (via `?`) drops however much of `self` it had already
/// filled in (each field starts null/empty and `Drop` skips a null entry);
/// a `prepare` that succeeds is only dropped later, once
/// [`ShellDragSource::run`] is done with `obj` (or, in a test, once
/// `prepare`'s own `Result` goes out of scope without `run` ever being
/// called).
struct PreparedDrag {
    folder_pidl: *mut c_void,
    item_pidls: Vec<*mut c_void>,
    obj: *mut c_void,
}

impl Drop for PreparedDrag {
    fn drop(&mut self) {
        if !self.obj.is_null() {
            // SAFETY: `self.obj` is the live `IDataObject*`
            // `SHCreateDataObject` returned in `ShellDragSource::prepare`,
            // not yet released - `Drop::drop` runs at most once per
            // `PreparedDrag`, and the null check above rules out the
            // never-succeeded case.
            unsafe {
                release_data_object(self.obj);
            }
        }
        for &pidl in &self.item_pidls {
            if !pidl.is_null() {
                // SAFETY: `pidl` is one of `prepare`'s own
                // `SHParseDisplayName` results for a dragged item, not yet
                // freed - `item_pidls` is only ever drained by this `Drop`,
                // which runs at most once per `PreparedDrag`.
                unsafe {
                    ILFree(pidl);
                }
            }
        }
        if !self.folder_pidl.is_null() {
            // SAFETY: as above, for the folder's own `SHParseDisplayName`
            // result.
            unsafe {
                ILFree(self.folder_pidl);
            }
        }
    }
}

/// `SHParseDisplayName` for one path (5.19 "`ShellDragSource::run`"): `Ok`
/// with the PIDL it allocated (owned by the caller, freed with `ILFree`),
/// `Err` with the formatted OS reason (`hresult_reason`) on failure.
fn parse_display_name(path: &Path) -> Result<*mut c_void, String> {
    let wide = wide_path(path);
    let mut pidl: *mut c_void = std::ptr::null_mut();
    // SAFETY: `wide` is a live, NUL-terminated wide string for the duration
    // of this call; `pbc` and `psfgaoOut` are documented optional
    // `SHParseDisplayName` arguments, validly `NULL`; `pidl` is a valid,
    // initialized out-pointer the call writes through.
    let hr = unsafe {
        SHParseDisplayName(
            wide.as_ptr(),
            std::ptr::null_mut(),
            &mut pidl,
            0,
            std::ptr::null_mut(),
        )
    };
    if hr < 0 || pidl.is_null() {
        Err(hresult_reason(hr))
    } else {
        Ok(pidl)
    }
}

/// The path named in a [`DragError`] for several dragged items (F39.9):
/// `folder.join(names[0])`. `DragOut`'s own doc comment guarantees `names`
/// is never empty; the empty-string fallback only guards against that
/// invariant somehow not holding (it is never actually reached by any
/// caller in this codebase), rather than being a real, exercised case.
fn first_dragged_path(drag: &DragOut) -> PathBuf {
    drag.folder
        .join(drag.names.first().map_or("", |n| n.as_str()))
}

/// [`DragSource`]'s real Windows implementation (F39.8, F39.9, Q198, 5.19
/// "`ShellDragSource::run`"): hands the shell its own `IDataObject` for the
/// dragged rows, then runs the shell's own drag loop over it, so every drop
/// target that already accepts an Explorer drag accepts this one too.
pub struct ShellDragSource;

impl ShellDragSource {
    /// The half of `run` that touches no OS drag loop (5.19's own split,
    /// "so that tests can call `prepare` without ever starting a real
    /// drag"): resolves `folder` and each of `folder.join(name)` into a
    /// shell item ID list, then asks the shell to build one `IDataObject`
    /// out of all of them. `Err` names the first path that failed to
    /// resolve - `folder` itself, or the first of `names` that did not
    /// (F39.9's "for several items, `<path>` is the first one that
    /// failed" - extended here to `folder` itself failing first, which the
    /// F39.9 text does not separately name but is the only sensible choice
    /// since nothing else has a path yet at that point).
    fn prepare(folder: &Path, names: &[String]) -> Result<PreparedDrag, DragError> {
        let mut drag = PreparedDrag {
            folder_pidl: std::ptr::null_mut(),
            item_pidls: Vec::with_capacity(names.len()),
            obj: std::ptr::null_mut(),
        };

        drag.folder_pidl = parse_display_name(folder).map_err(|reason| DragError {
            path: folder.to_path_buf(),
            reason,
        })?;

        let mut children: Vec<*const c_void> = Vec::with_capacity(names.len());
        for name in names {
            let item_path = folder.join(name);
            let item_pidl = parse_display_name(&item_path).map_err(|reason| DragError {
                path: item_path.clone(),
                reason,
            })?;
            drag.item_pidls.push(item_pidl);
            // SAFETY: `item_pidl` is the live `SHParseDisplayName` result
            // just pushed into `drag.item_pidls` above, not yet freed -
            // `ILFindLastID` only reads through it and returns a pointer
            // into that same allocation.
            let child = unsafe { ILFindLastID(item_pidl) };
            children.push(child);
        }

        let mut obj: *mut c_void = std::ptr::null_mut();
        // SAFETY: `drag.folder_pidl` and every entry of `children` are live
        // `SHParseDisplayName`/`ILFindLastID` results built just above;
        // `children.len()` matches `cidl` exactly; `IID_IDATAOBJECT` is a
        // valid `GUID` for `IDataObject`; `obj` is a valid, initialized
        // out-pointer the call writes through.
        let hr = unsafe {
            SHCreateDataObject(
                drag.folder_pidl,
                children.len() as u32,
                children.as_ptr(),
                std::ptr::null_mut(),
                &IID_IDATAOBJECT,
                &mut obj,
            )
        };
        if hr < 0 || obj.is_null() {
            let path = names
                .first()
                .map(|n| folder.join(n))
                .unwrap_or_else(|| folder.to_path_buf());
            return Err(DragError {
                path,
                reason: hresult_reason(hr),
            });
        }
        drag.obj = obj;
        Ok(drag)
    }
}

impl DragSource for ShellDragSource {
    fn run(&mut self, hwnd: Option<isize>, drag: &DragOut) -> Result<DragOutcome, DragError> {
        // F39.9's own listed case, needing no Win32 call at all - checked
        // before `prepare` so that an unavailable window never even builds
        // the data object.
        let Some(hwnd) = hwnd else {
            return Err(DragError {
                path: first_dragged_path(drag),
                reason: "the main window is not available".to_string(),
            });
        };

        let prepared = Self::prepare(&drag.folder, &drag.names)?;

        let mut effect: u32 = 0;
        // SAFETY: `hwnd` names the main window's own HWND, per this
        // method's own contract (`DragSource::run`'s doc comment);
        // `prepared.obj` is the live `IDataObject*` `prepare` just built,
        // not yet released; `pDropSource: NULL` is documented (Vista+) as
        // valid, per this task's own confirmed fact; `effect` is a valid,
        // initialized out-pointer the call writes through. This call blocks
        // until the drop or cancel (Q200), running the OS's own drag loop -
        // the app's windows do not repaint or react to input until it
        // returns.
        let hr = unsafe {
            SHDoDragDrop(
                hwnd as *mut c_void,
                prepared.obj,
                std::ptr::null_mut(),
                DROPEFFECT_COPY,
                &mut effect,
            )
        };
        match hr {
            DRAGDROP_S_DROP => Ok(DragOutcome::Dropped),
            DRAGDROP_S_CANCEL => Ok(DragOutcome::Cancelled),
            // Microsoft documents `SHDoDragDrop` as possibly returning other
            // non-negative (success) HRESULTs beyond the two named above -
            // e.g. plain `S_OK`. Any such success is a real drag outcome,
            // never an error, so it is told apart by `effect` instead of
            // falling into the catch-all below (which would otherwise show
            // the user a backwards "Cannot drag ...: error 0x00000000" for
            // a drag that actually succeeded).
            h if h >= 0 => Ok(if effect & DROPEFFECT_COPY != 0 {
                DragOutcome::Dropped
            } else {
                DragOutcome::Cancelled
            }),
            _ => Err(DragError {
                path: first_dragged_path(drag),
                reason: hresult_reason(hr),
            }),
        }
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

    // ---- ShellDragSource::prepare (T176, 5.19) -----------------------------
    //
    // Never calls `SHDoDragDrop` - it would start a real OS drag and take
    // the real mouse (CLAUDE.md's headless-testing rule).

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        fn CoUninitialize();
    }

    /// `SHCreateDataObject` needs COM initialized on the calling thread -
    /// `SHParseDisplayName` does not (confirmed empirically: it resolves a
    /// path fine with no COM init at all). In the real app, winit's own
    /// `OleInitialize` on the UI thread already does this once (Q198), which
    /// no test thread ever runs. Each `#[test]` fn gets its own fresh OS
    /// thread from the test harness, so this initializes COM on it for the
    /// duration of `f` and tears it down again - without this, the two
    /// `prepare_succeeds_for_*` tests below would fail with
    /// `CO_E_NOTINITIALIZED` at their `SHCreateDataObject` call, even though
    /// `prepare_fails_for_a_deleted_file_...` never reaches that call (it
    /// fails earlier, at `SHParseDisplayName`, for the real file-not-found
    /// reason) and so does not actually depend on this wrapper.
    fn with_com<R>(f: impl FnOnce() -> R) -> R {
        const COINIT_APARTMENTTHREADED: u32 = 0x2;
        // SAFETY: `null` is the documented "reserved, must be NULL" first
        // argument; the flag is a valid `COINIT` value, and this is the
        // first `CoInitializeEx` call on this fresh test thread.
        let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        let result = f();
        if hr == 0 || hr == 1 {
            // SAFETY: matches the successful `CoInitializeEx` call above,
            // on this same thread, exactly once.
            unsafe { CoUninitialize() };
        }
        result
    }

    #[test]
    fn prepare_succeeds_for_files_and_a_folder_in_one_parent() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        std::fs::write(dir.path().join("b.txt"), b"b").expect("write b.txt");
        std::fs::create_dir(dir.path().join("sub")).expect("mkdir sub");
        let names = vec!["a.txt".to_string(), "b.txt".to_string(), "sub".to_string()];

        with_com(|| match ShellDragSource::prepare(dir.path(), &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok, got Err({e:?})"),
        });
    }

    #[test]
    fn prepare_succeeds_for_a_folder_with_spaces_and_non_ascii_in_its_name() {
        let root = tempfile::tempdir().expect("tempdir");
        let folder = root.path().join("a é folder with spaces");
        std::fs::create_dir(&folder).expect("mkdir folder");
        std::fs::write(folder.join("x.txt"), b"x").expect("write x.txt");
        let names = vec!["x.txt".to_string()];

        with_com(|| match ShellDragSource::prepare(&folder, &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok, got Err({e:?})"),
        });
    }

    #[test]
    fn prepare_fails_for_a_deleted_file_with_its_path_and_a_reason() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("gone.txt");
        std::fs::write(&missing, b"x").expect("write gone.txt");
        std::fs::remove_file(&missing).expect("remove gone.txt");
        let names = vec!["gone.txt".to_string()];

        with_com(|| {
            let err = match ShellDragSource::prepare(dir.path(), &names) {
                Err(e) => e,
                Ok(_) => panic!("expected Err for a deleted file"),
            };
            assert_eq!(err.path, missing);
            // Win32 error 2 (`ERROR_FILE_NOT_FOUND`), formatted the same way
            // `hresult_reason` formats it (`io::Error`'s own `Display`,
            // F1.11's convention - see `hresult_reason`'s own doc comment
            // for why this is deliberately not `net::os_text`).
            assert_eq!(err.reason, std::io::Error::from_raw_os_error(2).to_string());
        });
    }

    #[test]
    fn prepare_fails_on_the_middle_item_of_three_without_touching_the_others() {
        // Proves the walk over `names` stops at the first bad item and
        // reports *that* one, rather than silently skipping it (or
        // misreporting the 1st/3rd item instead).
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        let missing = dir.path().join("gone.txt");
        std::fs::write(dir.path().join("c.txt"), b"c").expect("write c.txt");
        let names = vec![
            "a.txt".to_string(),
            "gone.txt".to_string(),
            "c.txt".to_string(),
        ];

        with_com(|| {
            let err = match ShellDragSource::prepare(dir.path(), &names) {
                Err(e) => e,
                Ok(_) => panic!("expected Err for a missing middle item"),
            };
            assert_eq!(err.path, missing);
        });
    }

    /// `drag_out_items` (T174, `dnd/mod.rs`) never hands `prepare` an empty
    /// `names`: every real caller has at least the pressed row itself (an
    /// out-of-range row, `[..]`, an empty panel or a share list all come
    /// back `None` before `names` is ever built). This is therefore not a
    /// reachable case through the app - but `prepare` is still a free
    /// function that could be called with `&[]` by a future caller, so it
    /// must not panic or behave surprisingly. Empirically (confirmed by
    /// running this test against the real shell32), `SHCreateDataObject`
    /// happily builds a valid, empty `IDataObject` for `cidl: 0`, so this
    /// comes back `Ok`, not `Err` - the `PreparedDrag` guard then frees an
    /// empty `item_pidls` and the lone `folder_pidl`/`obj`, exercising the
    /// zero-item boundary of `Drop`'s own two loops.
    #[test]
    fn prepare_succeeds_with_an_empty_names_slice() {
        let dir = tempfile::tempdir().expect("tempdir");
        let names: Vec<String> = vec![];

        with_com(|| match ShellDragSource::prepare(dir.path(), &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok for an empty names slice, got Err({e:?})"),
        });
    }

    /// Boundary opposite of the empty-slice case above: exactly one name,
    /// as distinct from the existing "two files + one folder" and
    /// "spaces/non-ASCII" cases (which also happen to pass one name, but are
    /// testing something else). Also exercises `PreparedDrag::drop` with
    /// exactly one entry in `item_pidls`.
    #[test]
    fn prepare_succeeds_for_exactly_one_plain_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a.txt"), b"a").expect("write a.txt");
        let names = vec!["a.txt".to_string()];

        with_com(|| match ShellDragSource::prepare(dir.path(), &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok, got Err({e:?})"),
        });
    }

    /// A single-character file name is a legal, if unusual, boundary for
    /// the name itself (as opposed to the slice length above).
    #[test]
    fn prepare_succeeds_for_a_single_character_file_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("a"), b"x").expect("write a");
        let names = vec!["a".to_string()];

        with_com(|| match ShellDragSource::prepare(dir.path(), &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok, got Err({e:?})"),
        });
    }

    /// A long (well within NTFS's 255-character component limit, and within
    /// `MAX_PATH` once joined to a short tempdir) file name resolves like
    /// any other - `SHParseDisplayName` must not be tripped up by length
    /// alone.
    #[test]
    fn prepare_succeeds_for_a_long_file_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let long_stem: String = "a".repeat(120);
        let name = format!("{long_stem}.txt");
        std::fs::write(dir.path().join(&name), b"x").expect("write long-named file");
        let names = vec![name];

        with_com(|| match ShellDragSource::prepare(dir.path(), &names) {
            Ok(_) => {}
            Err(e) => panic!("expected Ok, got Err({e:?})"),
        });
    }

    /// As opposed to the existing "middle item missing" test (one of the
    /// *children* does not exist): here `folder` itself does not exist.
    /// `prepare` must fail at the folder's own `SHParseDisplayName` call,
    /// before ever looking at `names`, and name `folder` itself in the
    /// `DragError` - not `folder.join(names[0])`.
    #[test]
    fn prepare_fails_for_a_folder_that_does_not_exist_itself() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing_folder = dir.path().join("does_not_exist");
        let names = vec!["x.txt".to_string()];

        with_com(|| {
            let err = match ShellDragSource::prepare(&missing_folder, &names) {
                Err(e) => e,
                Ok(_) => panic!("expected Err for a non-existent folder"),
            };
            assert_eq!(err.path, missing_folder);
            assert_eq!(err.reason, std::io::Error::from_raw_os_error(2).to_string());
        });
    }

    // ---- hresult_reason (5.19's exact formatting rule) ---------------------

    /// A `0x8007xxxx`-coded HRESULT (`HRESULT_FROM_WIN32`'s own range) is
    /// shown as the underlying Win32 error's OS text - here, Win32 error 5
    /// (`ERROR_ACCESS_DENIED`), chosen to be a different code from the
    /// `ERROR_FILE_NOT_FOUND` (2) every `prepare`-level test already
    /// exercises indirectly, so this is a genuinely separate code path, not
    /// a restatement.
    #[test]
    fn hresult_reason_formats_a_win32_coded_hresult_as_the_os_text() {
        let access_denied_hr: i32 = 0x8007_0005u32 as i32;
        assert_eq!(
            hresult_reason(access_denied_hr),
            std::io::Error::from_raw_os_error(5).to_string()
        );
    }

    /// Anything outside the `0x8007xxxx` range falls back to the raw hex
    /// text, per 5.19's rule - here `E_NOINTERFACE` (`0x80004002`), a real
    /// COM HRESULT that is not Win32-coded.
    #[test]
    fn hresult_reason_formats_a_non_win32_hresult_as_raw_hex() {
        let e_nointerface: i32 = 0x8000_4002u32 as i32;
        assert_eq!(hresult_reason(e_nointerface), "error 0x80004002");
    }

    /// A plain non-negative (success-shaped) HRESULT is still just bits to
    /// `hresult_reason` - it does not special-case the sign - so it also
    /// falls into the raw-hex branch when it is not `0x8007xxxx`-coded.
    #[test]
    fn hresult_reason_formats_a_non_negative_non_win32_value_as_raw_hex_too() {
        assert_eq!(hresult_reason(0x0000_0001), "error 0x00000001");
    }

    // ---- ShellDragSource::run (F39.9's `hwnd: None` case) -----------------

    #[test]
    fn run_fails_without_a_main_window() {
        // F39.9's own listed case: `hwnd: None` must fail before any Win32
        // call, with the first dragged item's path and this exact reason.
        let drag = DragOut {
            folder: PathBuf::from("C:\\some\\folder"),
            names: vec!["a.txt".to_string(), "b.txt".to_string()],
        };

        let err = match ShellDragSource.run(None, &drag) {
            Err(e) => e,
            Ok(outcome) => panic!("expected Err, got Ok({outcome:?})"),
        };
        assert_eq!(err.path, PathBuf::from("C:\\some\\folder\\a.txt"));
        assert_eq!(err.reason, "the main window is not available");
    }
}
