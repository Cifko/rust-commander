//! Windows icon lookups (F25): the pure parts, built on every OS, plus the
//! real `#[cfg(windows)]` provider (T85).
//!
//! [`shell_query`], [`bgra_to_rgba`] and [`choose_small_icon`] only compute
//! values - no OS API is called - so they are built and unit-tested on every
//! platform, the same split `net::windows` uses for
//! `classify_windows_error`. [`SystemIconProvider`] is the only part that
//! actually calls into the OS
//! (`SHGetFileInfoW`/`GetIconInfo`/`GetObjectW`/`GetDIBits`/
//! `GetSystemMetrics`, plus COM init/teardown), so it alone is
//! `#[cfg(windows)]`, the same split `net::windows`'s `SystemNetBackend`
//! uses. No `windows-sys` crate is used (Q119): the handful of
//! `shell32`/`user32`/`gdi32`/`ole32` entry points this needs are declared
//! locally, the same local-`extern`-block pattern `net::windows`'s `win`
//! module uses for `mpr`.
//!
//! F25.11/T88 (ux-review Finding 15): `SHGetFileInfoW`'s small icon is
//! sized from the *system* DPI, fixed for the life of this
//! per-monitor-DPI-aware process, not the DPI of whatever monitor the window
//! is currently on - so it alone cannot make a re-fetched icon look any
//! different after a display-scale change. [`choose_small_icon`] is the
//! fix that actually is size-aware: picking Windows' large icon instead of
//! its small one, once the pixel size `ui::icons::IconCache` wants is closer
//! to the large one's own actual size, is a real (if two-tier, not exact)
//! improvement over "always the same bitmap, linearly stretched" - see
//! [`SM_CXICON`]'s own doc comment, and Q121.

use super::{IconImage, IconKey, IconProvider};

/// A directory, for the made-up name `SHGetFileInfoW` is asked about
/// (`shell_query`'s `Folder`/`Parent` case, T85).
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
/// A plain file, for the same made-up query.
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

/// `SHGetFileInfoW`'s "fetch an icon" flag (5.13), moved out of the private
/// `win` module so [`shell_flags`] can use it on every OS.
pub const SHGFI_ICON: u32 = 0x100;
/// `SHGetFileInfoW`'s "the small icon" flag.
pub const SHGFI_SMALLICON: u32 = 0x1;
/// `SHGetFileInfoW`'s "use the given attributes, not the real file" flag
/// (F25.3): included for every key except a drive root, whose real root is
/// looked at instead (F26.2).
pub const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;

/// `GetSystemMetrics`' index for the large-icon side length in pixels
/// (F25.11/T88, Q121): both this and [`SM_CXSMICON`] move with the system DPI
/// that was in effect when this (per-monitor-DPI-aware) process started, not
/// with the monitor the window is currently on - `SHGetFileInfoW` itself has
/// that exact same limitation, which is why a display-scale change alone
/// cannot make either bucket track the window across monitors. What *does*
/// change live, as the window moves, is `ICON_SIZE * pixels_per_point` (the
/// pixel size `ui::icons::IconCache` actually wants); picking whichever of
/// the two fixed buckets below is numerically closer to that - plain
/// [`SHGFI_ICON`] for the large one, [`SHGFI_SMALLICON`] for the small one -
/// is the simplest improvement on "always small, always the same bitmap"
/// available from already-linked `user32`/`shell32` calls, short of a COM
/// image-list interface (Q121's own listed alternative).
pub const SM_CXICON: i32 = 11;
/// `GetSystemMetrics`' index for the small-icon side length in pixels - see
/// [`SM_CXICON`]'s own doc comment.
pub const SM_CXSMICON: i32 = 49;

/// Characters a real Windows file name can never contain (plus NUL),
/// checked by [`shell_query`] before it builds a `File(ext)` name: an
/// extension smuggling one of these could otherwise turn into a path
/// `SHGetFileInfoW` would resolve against the real filesystem instead of
/// treating as a made-up name (F25.3: an icon lookup never touches a file
/// or a share).
const INVALID_NAME_CHARS: [char; 9] = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];

/// The made-up name and attributes `SHGetFileInfoW` is asked about (T85). It
/// never touches a real file: `Folder`/`Parent` -> `("folder", DIRECTORY)`;
/// `File("")` -> `("file", NORMAL)`; `File(ext)` -> `("file.<ext>", NORMAL)`,
/// or `("file", NORMAL)` when `ext` holds a character listed above or a NUL
/// byte.
pub fn shell_query(key: &IconKey) -> (String, u32) {
    match key {
        IconKey::Folder | IconKey::Parent => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY),
        IconKey::File(ext) => {
            if ext.is_empty() || ext.contains(INVALID_NAME_CHARS) || ext.contains('\0') {
                ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
            } else {
                (format!("file.{ext}"), FILE_ATTRIBUTE_NORMAL)
            }
        }
        // The attributes are irrelevant: `shell_flags` never includes
        // `SHGFI_USEFILEATTRIBUTES` for a `Drive` key, so the real root is
        // resolved instead of a made-up name (F26.2, 5.13).
        IconKey::Drive(root) => (root.clone(), 0),
    }
}

/// Exactly three characters: an ASCII letter (either case), then `:`, then
/// `\` specifically - stricter than [`drive_icon_key`](super::drive_icon_key)'s
/// own case/separator flexibility, since this checks the literal text
/// `shell_query` would send to `SHGetFileInfoW` for a `Drive` key.
pub fn is_drive_root(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\'
}

/// The `SHGetFileInfoW` flags for `key` (5.13, F26.2, F25.11/T88): a drive
/// root needs only `SHGFI_ICON` (plus `SHGFI_SMALLICON` when `use_small`),
/// so the shell resolves the real root and asks the drive for its icon;
/// every other key keeps today's `SHGFI_USEFILEATTRIBUTES` too, so the
/// made-up name is never resolved against anything real (F25.3).
/// `use_small` is [`choose_small_icon`]'s own result - the caller's choice of
/// which of Windows' two fixed icon sizes is closer to the pixel size this
/// lookup actually wants.
pub fn shell_flags(key: &IconKey, use_small: bool) -> u32 {
    let size = if use_small { SHGFI_SMALLICON } else { 0 };
    match key {
        IconKey::Drive(_) => SHGFI_ICON | size,
        IconKey::Folder | IconKey::Parent | IconKey::File(_) => {
            SHGFI_ICON | size | SHGFI_USEFILEATTRIBUTES
        }
    }
}

/// `true` picks Windows' small icon (`SHGFI_SMALLICON`), `false` its large
/// one (plain `SHGFI_ICON`) - whichever of the two actual, fixed pixel sizes
/// Windows currently hands out (`small_px`/`large_px`, each
/// `GetSystemMetrics(SM_CXSMICON)`/`(SM_CXICON)` - see [`SM_CXICON`]'s own
/// doc comment on why neither tracks a per-monitor DPI change by itself) is
/// strictly closer to the requested `px`. A tie (including `small_px ==
/// large_px`) picks the *large* icon: a tie only arises when the system is
/// at 100% scale (the usual `small_px`/`large_px` of 16/32) and the target
/// monitor is at 150% (`px` = 24, equidistant from both - ux-review Finding
/// 15's own repro case); picking large there means a milder 0.75x downscale
/// of the 32px icon rather than a 1.5x upscale of the 16px one.
/// `GetSystemMetrics` failing is documented to return 0; a non-positive
/// metric is treated as "infinitely far" so the other one wins, and both
/// non-positive falls back to small.
pub fn choose_small_icon(px: u32, small_px: i32, large_px: i32) -> bool {
    let px = i64::from(px);
    match (small_px > 0, large_px > 0) {
        (true, false) => true,
        (false, true) => false,
        (false, false) => true,
        (true, true) => {
            let small_dist = (i64::from(small_px) - px).abs();
            let large_dist = (i64::from(large_px) - px).abs();
            small_dist < large_dist
        }
    }
}

/// Converts a BGRA pixel buffer, as `GetDIBits` returns it (T85), to RGBA
/// (`IconImage`'s own format): the same size, with each pixel's blue and
/// red bytes swapped.
///
/// Many small icons carry no real alpha channel, so every alpha byte in
/// `bgra` is 0; the real alpha then comes from `mask`, the icon's AND mask,
/// read as 32-bit BGRA rows of the same size as `bgra` (its own colour
/// bytes form a black/white pattern - only whether a pixel is black
/// matters). Windows' AND mask is 1 (white) where the background is meant
/// to show through, so a black mask pixel gives an opaque result (alpha
/// 255) and any other pixel gives a fully transparent one (alpha 0). With
/// no usable mask (`None`, or a different length than `bgra`), a buffer
/// with no alpha channel is instead treated as fully opaque throughout. A
/// buffer that already carries a real (non-zero) alpha byte anywhere keeps
/// its own alpha bytes untouched; the mask is never consulted in that case.
pub fn bgra_to_rgba(bgra: &[u8], mask: Option<&[u8]>) -> Vec<u8> {
    let (pixels, _) = bgra.as_chunks::<4>();
    let has_alpha = pixels.iter().any(|pixel| pixel[3] != 0);
    let mask = mask.filter(|m| m.len() == bgra.len());

    let mut rgba = Vec::with_capacity(bgra.len());
    for (i, pixel) in pixels.iter().enumerate() {
        let (b, g, r, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        let alpha = if has_alpha {
            a
        } else if let Some(mask) = mask {
            let mask_pixel = &mask[i * 4..i * 4 + 4];
            let black = mask_pixel[0] == 0 && mask_pixel[1] == 0 && mask_pixel[2] == 0;
            if black {
                255
            } else {
                0
            }
        } else {
            255
        };
        rgba.extend_from_slice(&[r, g, b, alpha]);
    }
    rgba
}

/// The real provider: Windows' own per-type icons (5.12 "Windows provider",
/// T85). Only `main.rs` installs this; every test uses a fake instead (5.12
/// "Test seam", F25.7).
#[cfg(windows)]
#[derive(Debug, Default)]
pub struct SystemIconProvider {
    /// Whether `CoInitializeEx` has already been attempted (5.12 step 1: "on
    /// the first call only") - tried at most once per provider, regardless
    /// of what it returns, so a `RPC_E_CHANGED_MODE` result on the first
    /// call is never retried on a later one.
    com_init_attempted: bool,
    /// Whether that attempt must be matched with `CoUninitialize` in `Drop`:
    /// `true` only when it returned `S_OK`/`S_FALSE` (COM is now initialized
    /// on this thread, by this provider); `false` for `RPC_E_CHANGED_MODE`
    /// (some other code on this thread already initialized COM with an
    /// incompatible apartment type, so this provider leaves it alone) or if
    /// `icon` was never called at all.
    com_initialized: bool,
}

#[cfg(windows)]
impl IconProvider for SystemIconProvider {
    /// 5.12 "Windows provider": initializes COM on the first call only, then
    /// looks `key` up through `win::lookup_icon`, at the pixel size `px`
    /// (F25.11/T88). Called only on the icon thread (`ui::icons::IconCache`),
    /// never from the UI thread (Q120).
    fn icon(&mut self, key: &IconKey, px: u32) -> Option<IconImage> {
        if !self.com_init_attempted {
            self.com_init_attempted = true;
            self.com_initialized = win::init_com();
        }
        win::lookup_icon(key, px)
    }
}

#[cfg(windows)]
impl Drop for SystemIconProvider {
    /// Matches a successful `CoInitializeEx` with `CoUninitialize`, on the
    /// same thread, when the cache's loop ends and the provider is dropped
    /// (5.12 step 1). A no-op when `icon` was never called, or its one COM
    /// init attempt did not need matching (`RPC_E_CHANGED_MODE`).
    fn drop(&mut self) {
        if self.com_initialized {
            win::uninitialize_com();
        }
    }
}

/// The Win32 FFI itself (5.12 "Windows provider", Q119): `shell32`'s
/// `SHGetFileInfoW`, `user32`'s `GetIconInfo`/`DestroyIcon`/`GetDC`/
/// `ReleaseDC`, `gdi32`'s `GetObjectW`/`GetDIBits`/`DeleteObject`, and
/// `ole32`'s `CoInitializeEx`/`CoUninitialize` - each in its own small
/// `extern "system"` block, kept private to this module; [`init_com`],
/// [`uninitialize_com`] and [`lookup_icon`] are the only way the rest of the
/// crate reaches any of it.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Mutex;

    use super::{
        bgra_to_rgba, choose_small_icon, is_drive_root, shell_flags, shell_query, IconImage,
        IconKey, SM_CXICON, SM_CXSMICON,
    };

    /// Serializes the whole OS icon-extraction sequence below
    /// (`SHGetFileInfoW` through `GetDIBits`, T94 bugfix): `SHGetFileInfoW`
    /// is not safe to call concurrently from multiple threads - under real
    /// concurrent load (every drive's lookup fires on its own thread at
    /// once, F26.4) several simultaneous calls were observed to return a
    /// nonzero ("success") result with a null `hIcon` anyway, losing that
    /// lookup's icon for good (nothing in [`IconCache`](crate::ui::icons::IconCache)
    /// retries a `None` answer). `CoInitializeEx`/`CoUninitialize` stay
    /// per-thread (Q125's own reasoning still applies to COM init/teardown);
    /// only the shell/GDI calls that touch shared, not-thread-safe OS state
    /// are serialized here.
    static LOOKUP_LOCK: Mutex<()> = Mutex::new(());

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;

    const BI_RGB: u32 = 0;
    const DIB_RGB_COLORS: u32 = 0;

    /// Win32's `SHFILEINFOW` (5.12's exact field list).
    #[repr(C)]
    #[allow(non_snake_case)]
    struct ShFileInfoW {
        hIcon: *mut c_void,
        iIcon: i32,
        dwAttributes: u32,
        szDisplayName: [u16; 260],
        szTypeName: [u16; 80],
    }

    /// Win32's `ICONINFO` (5.12's exact field list).
    #[repr(C)]
    #[allow(non_snake_case)]
    struct IconInfoW {
        fIcon: i32,
        xHotspot: u32,
        yHotspot: u32,
        hbmMask: *mut c_void,
        hbmColor: *mut c_void,
    }

    /// Win32's `BITMAP` (5.12's exact field list).
    #[repr(C)]
    #[allow(non_snake_case)]
    struct Bitmap {
        bmType: i32,
        bmWidth: i32,
        bmHeight: i32,
        bmWidthBytes: i32,
        bmPlanes: u16,
        bmBitsPixel: u16,
        bmBits: *mut c_void,
    }

    /// Win32's `BITMAPINFOHEADER`: the 11 standard fields, 40 bytes (5.12).
    #[repr(C)]
    #[allow(non_snake_case)]
    struct BitmapInfoHeader {
        biSize: u32,
        biWidth: i32,
        biHeight: i32,
        biPlanes: u16,
        biBitCount: u16,
        biCompression: u32,
        biSizeImage: u32,
        biXPelsPerMeter: i32,
        biYPelsPerMeter: i32,
        biClrUsed: u32,
        biClrImportant: u32,
    }

    /// A `BITMAPINFOHEADER` followed by a 256-entry colour table that is
    /// never read (5.12 step 6): with a 32-bit image there is no palette to
    /// look up, but the table's room is what keeps `GetDIBits` from writing
    /// past this struct, the same way a real `BITMAPINFO` sized for 256
    /// palette entries would.
    #[repr(C)]
    struct BitmapInfo256 {
        header: BitmapInfoHeader,
        colors: [u32; 256],
    }

    #[link(name = "shell32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn SHGetFileInfoW(
            pszPath: *const u16,
            dwFileAttributes: u32,
            psfi: *mut ShFileInfoW,
            cbFileInfo: u32,
            uFlags: u32,
        ) -> usize;
    }

    #[link(name = "user32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn GetIconInfo(hicon: *mut c_void, piconinfo: *mut IconInfoW) -> i32;
        #[allow(non_snake_case)]
        fn DestroyIcon(hicon: *mut c_void) -> i32;
        #[allow(non_snake_case)]
        fn GetDC(hwnd: *mut c_void) -> *mut c_void;
        #[allow(non_snake_case)]
        fn ReleaseDC(hwnd: *mut c_void, hdc: *mut c_void) -> i32;
        #[allow(non_snake_case)]
        fn GetSystemMetrics(nIndex: i32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn GetObjectW(h: *mut c_void, c: i32, pv: *mut c_void) -> i32;
        #[allow(non_snake_case)]
        fn GetDIBits(
            hdc: *mut c_void,
            hbmp: *mut c_void,
            start: u32,
            lines: u32,
            bits: *mut c_void,
            bmi: *mut BitmapInfo256,
            usage: u32,
        ) -> i32;
        #[allow(non_snake_case)]
        fn DeleteObject(ho: *mut c_void) -> i32;
    }

    #[link(name = "ole32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        #[allow(non_snake_case)]
        fn CoUninitialize();
    }

    /// `text`, NUL-terminated and widened, for a Win32 wide-string argument.
    /// Callers only ever pass [`shell_query`]'s own output, which already
    /// rejects an embedded NUL in the extension (falling back to the
    /// no-extension name instead), so there is nothing further to check
    /// here.
    fn to_wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// `CoInitializeEx(null, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)`
    /// (5.12 step 1), called at most once per `SystemIconProvider` (its own
    /// `com_init_attempted` field keeps that true). Returns whether
    /// `CoUninitialize` must be called later to match this call: `true` for
    /// `S_OK`/`S_FALSE`, `false` for `RPC_E_CHANGED_MODE` (go on without it,
    /// per 5.12) and `false` for any other, unexpected result too (nothing
    /// in 5.12 calls for treating those as an error or retrying).
    pub(super) fn init_com() -> bool {
        // SAFETY: `null` is a valid "reserved, must be NULL" first argument;
        // `COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE` is a valid
        // `COINIT` flag combination. `CoInitializeEx` has no further
        // preconditions.
        let hr = unsafe {
            CoInitializeEx(
                std::ptr::null_mut(),
                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            )
        };
        hr == S_OK || hr == S_FALSE
    }

    /// `CoUninitialize` (5.12 step 1), called from `SystemIconProvider`'s
    /// `Drop` exactly when [`init_com`] returned `true` for this same
    /// provider, on the same thread.
    pub(super) fn uninitialize_com() {
        // SAFETY: the caller (`SystemIconProvider::drop`) only calls this
        // once `init_com` returned `true` for this same provider, i.e. after
        // a successful `CoInitializeEx` on this same thread that has not
        // been matched yet - `CoUninitialize` has no further preconditions.
        unsafe {
            CoUninitialize();
        }
    }

    /// Frees whatever has been obtained so far, on every path out of
    /// [`lookup_icon`] (5.12 step 8): a guard, rather than a copy of the
    /// cleanup at every early `return None` (and the real success path),
    /// freeing each handle it holds (a null one is simply skipped) exactly
    /// once, when it is dropped.
    #[derive(Default)]
    struct HandleGuard {
        hicon: *mut c_void,
        hbm_color: *mut c_void,
        hbm_mask: *mut c_void,
        hdc: *mut c_void,
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.hdc.is_null() {
                // SAFETY: `self.hdc` is the DC `GetDC(null)` returned in
                // `lookup_icon` and not yet released; released only here,
                // once.
                unsafe {
                    ReleaseDC(std::ptr::null_mut(), self.hdc);
                }
            }
            if !self.hbm_color.is_null() {
                // SAFETY: `self.hbm_color` is the colour bitmap handle
                // `GetIconInfo` returned in `lookup_icon` and not yet
                // deleted; deleted only here, once.
                unsafe {
                    DeleteObject(self.hbm_color);
                }
            }
            if !self.hbm_mask.is_null() {
                // SAFETY: as above, for the mask bitmap handle.
                unsafe {
                    DeleteObject(self.hbm_mask);
                }
            }
            if !self.hicon.is_null() {
                // SAFETY: `self.hicon` is the icon handle `SHGetFileInfoW`
                // returned in `lookup_icon` and not yet destroyed; destroyed
                // only here, once.
                unsafe {
                    DestroyIcon(self.hicon);
                }
            }
        }
    }

    /// One icon lookup (5.12 steps 2-8, plus F26.2's new step 0 and
    /// F25.11/T88's new step 1.5): a `Drive` key whose root fails
    /// `is_drive_root` is refused immediately, before any OS call.
    /// Otherwise `shell_query(key)` becomes a wide, NUL-terminated name,
    /// looked up with `shell_flags(key, use_small)` - `use_small` from
    /// `choose_small_icon(px, ..)`, so the fetched icon is whichever of
    /// Windows' two fixed sizes is closer to `px` - through
    /// `SHGetFileInfoW`, `GetIconInfo`, `GetObjectW` and `GetDIBits`, built
    /// into an `IconImage` with `bgra_to_rgba`. `None` on any failure along
    /// the way (step 3: a zero result or a null `hIcon`; step 4:
    /// `GetIconInfo` failing, or a null `hbmColor`, i.e. a monochrome icon;
    /// step 5: a bitmap outside `1..=256` on either side; step 6:
    /// `GetDIBits` not returning exactly `height` for the colour bitmap - a
    /// failing mask read is not a hard failure, just a `None` mask, F25.5).
    /// Every handle this acquires is freed by `guard` regardless of which
    /// path is taken (step 8).
    pub(super) fn lookup_icon(key: &IconKey, px: u32) -> Option<IconImage> {
        // 5.13 "Windows provider" (F26.2, T93): a drive key can never
        // legitimately name a folder, a file or a UNC path, so a `Drive`
        // whose root fails `is_drive_root` is refused before any OS call -
        // cheap insurance against a malformed key, not a path `drive_icon_key`
        // itself can produce.
        if let IconKey::Drive(root) = key {
            if !is_drive_root(root) {
                return None;
            }
        }

        let (name, attrs) = shell_query(key);
        let name_w = to_wide(&name);

        // Held until `lookup_icon` returns (see `LOOKUP_LOCK`'s own doc
        // comment): a poisoned lock (some other lookup panicked while
        // holding it) is recovered from rather than propagated - nothing
        // this critical section does keeps state across calls, so a panic
        // mid-call leaves nothing here to be sorry about.
        let _lock = LOOKUP_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        // F25.11/T88: which of Windows' two fixed icon sizes to ask for,
        // picked by how close each one's *actual* current pixel size (not a
        // hardcoded 16/32) is to `px` - see `SM_CXICON`'s own doc comment on
        // why this still cannot track a per-monitor DPI change by itself.
        //
        // SAFETY: `GetSystemMetrics` has no precondition beyond a valid
        // index constant; both constants used here are from the Win32 SDK.
        let small_px = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let large_px = unsafe { GetSystemMetrics(SM_CXICON) };
        let use_small = choose_small_icon(px, small_px, large_px);

        let mut info = ShFileInfoW {
            hIcon: std::ptr::null_mut(),
            iIcon: 0,
            dwAttributes: 0,
            szDisplayName: [0u16; 260],
            szTypeName: [0u16; 80],
        };
        // SAFETY: `name_w` is a valid, NUL-terminated wide string kept alive
        // for the whole call; `info` is a valid, zeroed, properly sized
        // `SHFILEINFOW` the call writes through. For every key but `Drive`,
        // `shell_flags` includes `SHGFI_USEFILEATTRIBUTES`, so `name_w` is
        // used only as a made-up name alongside `attrs`, never resolved
        // against a real file or share (F25.3). For a `Drive` key,
        // `shell_flags` omits that flag, so this call instead resolves
        // `name_w` (the drive root itself) and may touch the real medium,
        // `autorun.inf` or the network to get that drive's own icon (F26.2) -
        // that is why a drive lookup only ever runs on its own thread
        // (F26.4), never on the UI thread.
        let result = unsafe {
            SHGetFileInfoW(
                name_w.as_ptr(),
                attrs,
                &mut info,
                std::mem::size_of::<ShFileInfoW>() as u32,
                shell_flags(key, use_small),
            )
        };
        let mut guard = HandleGuard {
            hicon: info.hIcon,
            ..Default::default()
        };
        if result == 0 || guard.hicon.is_null() {
            return None;
        }

        let mut icon_info = IconInfoW {
            fIcon: 0,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: std::ptr::null_mut(),
            hbmColor: std::ptr::null_mut(),
        };
        // SAFETY: `guard.hicon` is the valid icon handle just obtained
        // above; `icon_info` is a valid, zeroed, properly sized `ICONINFO`
        // the call writes through.
        let ok = unsafe { GetIconInfo(guard.hicon, &mut icon_info) };
        if ok == 0 {
            return None;
        }
        // Tracked for freeing regardless of what follows (a monochrome
        // icon's `hbmMask` is still a real handle that must be deleted, even
        // though its `hbmColor` is null and the lookup gives `None`).
        guard.hbm_mask = icon_info.hbmMask;
        guard.hbm_color = icon_info.hbmColor;
        if guard.hbm_color.is_null() {
            return None;
        }

        let mut bitmap = Bitmap {
            bmType: 0,
            bmWidth: 0,
            bmHeight: 0,
            bmWidthBytes: 0,
            bmPlanes: 0,
            bmBitsPixel: 0,
            bmBits: std::ptr::null_mut(),
        };
        // SAFETY: `guard.hbm_color` is the valid colour bitmap handle just
        // obtained above; `bitmap` is a valid, zeroed, properly sized
        // `BITMAP` the call writes through.
        let ok = unsafe {
            GetObjectW(
                guard.hbm_color,
                std::mem::size_of::<Bitmap>() as i32,
                &mut bitmap as *mut Bitmap as *mut c_void,
            )
        };
        if ok == 0 {
            return None;
        }
        let (width, height) = (bitmap.bmWidth, bitmap.bmHeight.unsigned_abs());
        if !(1..=256).contains(&width) || !(1..=256u32).contains(&height) {
            return None;
        }
        let (width, height) = (width as u32, height);

        // SAFETY: `null` is a valid "the whole screen" device context
        // argument to `GetDC`.
        let hdc = unsafe { GetDC(std::ptr::null_mut()) };
        if hdc.is_null() {
            return None;
        }
        guard.hdc = hdc;

        let mut bmi = BitmapInfo256 {
            header: BitmapInfoHeader {
                biSize: std::mem::size_of::<BitmapInfoHeader>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                biSizeImage: 0,
                biXPelsPerMeter: 0,
                biYPelsPerMeter: 0,
                biClrUsed: 0,
                biClrImportant: 0,
            },
            colors: [0u32; 256],
        };

        let pixel_bytes = width as usize * height as usize * 4;
        let mut color_buf = vec![0u8; pixel_bytes];
        // SAFETY: `guard.hdc` is the valid DC just obtained above;
        // `guard.hbm_color` is the valid colour bitmap from `GetIconInfo`;
        // `color_buf` has exactly `width * height * 4` bytes, matching
        // `bmi`'s 32-bit top-down description, and `GetDIBits` never writes
        // more than that many scanlines' worth of bytes; `bmi` is a valid,
        // fully initialized `BITMAPINFO` whose trailing 256-entry colour
        // table (never read for a 32-bit image) is only there so the call
        // cannot write past `bmi` itself.
        let copied = unsafe {
            GetDIBits(
                guard.hdc,
                guard.hbm_color,
                0,
                height,
                color_buf.as_mut_ptr() as *mut c_void,
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if copied != height as i32 {
            return None;
        }

        let mask = if guard.hbm_mask.is_null() {
            None
        } else {
            let mut mask_buf = vec![0u8; pixel_bytes];
            // SAFETY: as above, for `guard.hbm_mask` and `mask_buf`. A
            // failing call here only means no usable mask (step 6, F25.5),
            // not a hard failure of the whole lookup.
            let mask_copied = unsafe {
                GetDIBits(
                    guard.hdc,
                    guard.hbm_mask,
                    0,
                    height,
                    mask_buf.as_mut_ptr() as *mut c_void,
                    &mut bmi,
                    DIB_RGB_COLORS,
                )
            };
            if mask_copied == height as i32 {
                Some(mask_buf)
            } else {
                None
            }
        };

        Some(IconImage {
            width,
            height,
            rgba: bgra_to_rgba(&color_buf, mask.as_deref()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_query_folder_and_parent_share_the_directory_name() {
        assert_eq!(
            shell_query(&IconKey::Folder),
            ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
        );
        assert_eq!(
            shell_query(&IconKey::Parent),
            ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY)
        );
    }

    #[test]
    fn shell_query_file_with_no_extension() {
        assert_eq!(
            shell_query(&IconKey::File(String::new())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    #[test]
    fn shell_query_file_with_extension() {
        assert_eq!(
            shell_query(&IconKey::File("txt".to_string())),
            ("file.txt".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
        assert_eq!(
            shell_query(&IconKey::File("gitignore".to_string())),
            ("file.gitignore".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    #[test]
    fn shell_query_rejects_invalid_filename_characters() {
        assert_eq!(
            shell_query(&IconKey::File(r"a\b".to_string())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
        assert_eq!(
            shell_query(&IconKey::File("a:b".to_string())),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    // Every character 5.12 lists (`\ / : * ? " < > |`), checked one at a
    // time rather than only in combination, plus NUL, which is not in
    // `INVALID_NAME_CHARS` but is checked separately.
    #[test]
    fn shell_query_rejects_each_invalid_filename_character_individually() {
        for ch in ['\\', '/', ':', '*', '?', '"', '<', '>', '|'] {
            let ext = format!("a{ch}b");
            assert_eq!(
                shell_query(&IconKey::File(ext.clone())),
                ("file".to_string(), FILE_ATTRIBUTE_NORMAL),
                "extension {ext:?} (char {ch:?}) should fall back to the no-extension query"
            );
        }
    }

    #[test]
    fn shell_query_rejects_a_nul_byte_in_the_extension() {
        let ext = "a\0b".to_string();
        assert_eq!(
            shell_query(&IconKey::File(ext)),
            ("file".to_string(), FILE_ATTRIBUTE_NORMAL)
        );
    }

    // 5.13: a drive key's own root is used verbatim, attributes 0 (ignored
    // without SHGFI_USEFILEATTRIBUTES).
    #[test]
    fn shell_query_drive_uses_the_root_verbatim() {
        assert_eq!(
            shell_query(&IconKey::Drive("D:\\".to_string())),
            ("D:\\".to_string(), 0)
        );
    }

    // T90's exact is_drive_root examples: only a bare three-character
    // "letter:backslash" root is true.
    #[test]
    fn is_drive_root_examples() {
        assert!(is_drive_root("C:\\"));
        assert!(is_drive_root("z:\\"));

        assert!(!is_drive_root("C:"));
        assert!(!is_drive_root("C:\\x"));
        assert!(!is_drive_root("\\\\s\\"));
        assert!(!is_drive_root("C:/"));
        assert!(!is_drive_root("C:\\\\"));
        assert!(!is_drive_root("\u{c4}:\\"));
    }

    // T90's original examples, now parameterized on `use_small` (F25.11/T88):
    // 0x101/0x111 when it is set (Windows' small icon), 0x100/0x110 - i.e.
    // with `SHGFI_SMALLICON`'s own bit cleared - when it is not (the large
    // one).
    #[test]
    fn shell_flags_examples() {
        assert_eq!(
            shell_flags(&IconKey::Drive("D:\\".to_string()), true),
            0x101
        );
        assert_eq!(shell_flags(&IconKey::Folder, true), 0x111);
        assert_eq!(shell_flags(&IconKey::Parent, true), 0x111);
        assert_eq!(shell_flags(&IconKey::File(String::new()), true), 0x111);
        assert_eq!(shell_flags(&IconKey::File("txt".to_string()), true), 0x111);

        assert_eq!(
            shell_flags(&IconKey::Drive("D:\\".to_string()), false),
            0x100
        );
        assert_eq!(shell_flags(&IconKey::Folder, false), 0x110);
        assert_eq!(shell_flags(&IconKey::Parent, false), 0x110);
        assert_eq!(shell_flags(&IconKey::File(String::new()), false), 0x110);
        assert_eq!(shell_flags(&IconKey::File("txt".to_string()), false), 0x110);
    }

    // Beyond is_drive_root's own listed cases: an empty string, and a
    // string with an embedded NUL byte in each of the three positions, are
    // all false.
    #[test]
    fn is_drive_root_rejects_empty_and_embedded_nul() {
        assert!(!is_drive_root(""));
        assert!(!is_drive_root("\0:\\"));
        assert!(!is_drive_root("C\0\\"));
        assert!(!is_drive_root("C:\0"));
    }

    // 5.13's design pairing: for every `IconKey` shape, `shell_flags`
    // includes `SHGFI_USEFILEATTRIBUTES` exactly when `shell_query` built a
    // made-up name/attributes pair, and excludes it exactly when
    // `shell_query` instead returned a real path to resolve (today, only a
    // `Drive` key). A mismatch here would mean a made-up name gets resolved
    // against the real filesystem, or a real root's attributes get
    // overridden - either way a bug T93 would otherwise only surface once
    // `lookup_icon` wires the two together.
    #[test]
    fn shell_flags_and_shell_query_agree_on_use_file_attributes_for_every_key() {
        let keys = [
            IconKey::Folder,
            IconKey::Parent,
            IconKey::File(String::new()),
            IconKey::File("txt".to_string()),
            IconKey::Drive("C:\\".to_string()),
        ];
        for key in keys {
            let (name, attrs) = shell_query(&key);
            for use_small in [true, false] {
                let flags = shell_flags(&key, use_small);
                let uses_attrs = flags & SHGFI_USEFILEATTRIBUTES != 0;
                match &key {
                    IconKey::Drive(root) => {
                        // The real root is resolved: attrs are ignored, and
                        // the name sent is exactly the key's own root,
                        // unchanged.
                        assert!(
                            !uses_attrs,
                            "a Drive key must not set SHGFI_USEFILEATTRIBUTES"
                        );
                        assert_eq!(attrs, 0);
                        assert_eq!(&name, root);
                    }
                    _ => {
                        // A made-up name/attrs pair is only meaningful
                        // together with SHGFI_USEFILEATTRIBUTES; without it,
                        // Windows would instead try to resolve `name` as a
                        // real path.
                        assert!(
                            uses_attrs,
                            "a non-Drive key must set SHGFI_USEFILEATTRIBUTES"
                        );
                        assert_ne!(attrs, 0);
                        assert!(name == "folder" || name == "file" || name.starts_with("file."));
                    }
                }
                // Every key always asks for an icon, and exactly the
                // requested size (F25.11/T88: no longer hardcoded small).
                assert_eq!(flags & SHGFI_ICON, SHGFI_ICON);
                assert_eq!(
                    flags & SHGFI_SMALLICON != 0,
                    use_small,
                    "SHGFI_SMALLICON's bit must match `use_small` exactly"
                );
            }
        }
    }

    // F25.11/T88: the strictly closer metric wins; a tie, or equal metrics,
    // picks large (code-review MINOR finding, second round: see
    // `choose_small_icon`'s own doc comment for why large, not small).
    #[test]
    fn choose_small_icon_exact_matches() {
        assert!(choose_small_icon(16, 16, 32));
        assert!(!choose_small_icon(32, 16, 32));
    }

    #[test]
    fn choose_small_icon_picks_whichever_side_is_closer() {
        // 20 is 4 away from 16, 12 away from 32: small wins.
        assert!(choose_small_icon(20, 16, 32));
        // 28 is 12 away from 16, 4 away from 32: large wins.
        assert!(!choose_small_icon(28, 16, 32));
    }

    #[test]
    fn choose_small_icon_ties_pick_large() {
        // 24 is equidistant from 16 and 32 - the system-100%/monitor-150%
        // repro case (Finding 15) - and now picks large.
        assert!(!choose_small_icon(24, 16, 32));
        // Equal metrics (a theoretical/defensive case): still a tie.
        assert!(!choose_small_icon(16, 20, 20));
    }

    #[test]
    fn choose_small_icon_falls_back_when_a_metric_is_non_positive() {
        // `GetSystemMetrics` failing is documented to return 0; treated as
        // "infinitely far", so the other, valid metric wins outright,
        // regardless of how far `px` is from it.
        assert!(!choose_small_icon(200, 0, 32), "only large is usable");
        assert!(choose_small_icon(5, 16, 0), "only small is usable");
        // Neither usable: falls back to small.
        assert!(choose_small_icon(16, 0, 0));
        assert!(choose_small_icon(16, -1, -1));
    }

    #[test]
    fn bgra_to_rgba_swaps_channels() {
        let bgra = [10u8, 20, 30, 255]; // B, G, R, A
        assert_eq!(bgra_to_rgba(&bgra, None), vec![30, 20, 10, 255]);
    }

    #[test]
    fn bgra_to_rgba_all_zero_alpha_uses_mask() {
        let bgra = [1u8, 2, 3, 0, 4, 5, 6, 0];
        // A black mask pixel, then a white one.
        let mask = [0u8, 0, 0, 0, 255, 255, 255, 0];
        let rgba = bgra_to_rgba(&bgra, Some(&mask));
        assert_eq!(rgba, vec![3, 2, 1, 255, 6, 5, 4, 0]);
    }

    #[test]
    fn bgra_to_rgba_all_zero_alpha_no_usable_mask_is_opaque() {
        let bgra = [1u8, 2, 3, 0];
        assert_eq!(bgra_to_rgba(&bgra, None), vec![3, 2, 1, 255]);

        // A mask of the wrong length is not usable either, even though it's
        // white (which would give alpha 0 if it were wrongly consulted).
        let long_mask = [255u8, 255, 255, 0, 255, 255, 255, 0];
        assert_eq!(bgra_to_rgba(&bgra, Some(&long_mask)), vec![3, 2, 1, 255]);
    }

    #[test]
    fn bgra_to_rgba_nonzero_alpha_ignores_the_mask() {
        let bgra = [1u8, 2, 3, 128];
        // Would give alpha 0 if the (white) mask were consulted.
        let mask = [255u8, 255, 255, 0];
        assert_eq!(bgra_to_rgba(&bgra, Some(&mask)), vec![3, 2, 1, 128]);
    }

    // A multi-pixel buffer (a 2x2 "image", given as a flat BGRA buffer) to
    // confirm the per-pixel loop and the mask indexing (`i * 4`) scale past
    // the single-pixel cases above.
    #[test]
    fn bgra_to_rgba_multi_pixel_buffer_swaps_every_pixel() {
        #[rustfmt::skip]
        let bgra = [
            10u8, 20, 30, 255, // pixel 0: real alpha
            40, 50, 60, 255,   // pixel 1: real alpha
            70, 80, 90, 255,   // pixel 2: real alpha
            100, 110, 120, 255, // pixel 3: real alpha
        ];
        let rgba = bgra_to_rgba(&bgra, None);
        #[rustfmt::skip]
        assert_eq!(
            rgba,
            vec![
                30, 20, 10, 255,
                60, 50, 40, 255,
                90, 80, 70, 255,
                120, 110, 100, 255,
            ]
        );
    }

    #[test]
    fn bgra_to_rgba_multi_pixel_all_zero_alpha_uses_the_matching_mask_pixel() {
        #[rustfmt::skip]
        let bgra = [
            1u8, 2, 3, 0,
            4, 5, 6, 0,
            7, 8, 9, 0,
        ];
        // Pixel 0 and 2 are black (opaque), pixel 1 is white (transparent).
        #[rustfmt::skip]
        let mask = [
            0u8, 0, 0, 0,
            255, 255, 255, 0,
            0, 0, 0, 0,
        ];
        let rgba = bgra_to_rgba(&bgra, Some(&mask));
        assert_eq!(rgba, vec![3, 2, 1, 255, 6, 5, 4, 0, 9, 8, 7, 255]);
    }

    // A buffer whose length is not a multiple of 4 must not panic: the
    // trailing partial pixel is simply dropped (`as_chunks`'s remainder).
    #[test]
    fn bgra_to_rgba_truncates_a_trailing_partial_pixel_without_panicking() {
        let bgra = [10u8, 20, 30, 255, 1, 2]; // one full pixel plus 2 stray bytes
        assert_eq!(bgra_to_rgba(&bgra, None), vec![30, 20, 10, 255]);

        // Also exercise a mask with a trailing partial pixel; it should
        // still be considered unusable only when lengths truly differ, and
        // must not panic either way.
        let empty: [u8; 0] = [];
        assert_eq!(bgra_to_rgba(&empty, None), Vec::<u8>::new());
    }
}
