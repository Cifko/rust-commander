//! Windows icon lookups (F25): the pure parts, built on every OS, plus the
//! real `#[cfg(windows)]` provider (T85).
//!
//! [`shell_query`], [`bgra_to_rgba`], [`choose_icon_bucket`] and
//! [`box_filter_resize`] only compute values - no OS API is called - so they
//! are built and unit-tested on every platform, the same split `net::windows`
//! uses for `classify_windows_error`. [`SystemIconProvider`] is the only part
//! that actually calls into the OS
//! (`SHGetFileInfoW`/`GetIconInfo`/`GetObjectW`/`GetDIBits`/
//! `GetSystemMetrics`/`SHGetImageList`/`ImageList_GetIcon`, plus COM
//! init/teardown), so it alone is `#[cfg(windows)]`, the same split
//! `net::windows`'s `SystemNetBackend` uses. No `windows-sys` crate is used
//! (Q119): the handful of `shell32`/`user32`/`gdi32`/`ole32`/`comctl32` entry
//! points this needs are declared locally, the same local-`extern`-block
//! pattern `net::windows`'s `win` module uses for `mpr`.
//!
//! F25.11/T88 (ux-review Finding 15): `SHGetFileInfoW`'s small icon is
//! sized from the *system* DPI, fixed for the life of this
//! per-monitor-DPI-aware process, not the DPI of whatever monitor the window
//! is currently on - so it alone cannot make a re-fetched icon look any
//! different after a display-scale change. T88's own fix (picking Windows'
//! large icon instead of its small one, once the wanted pixel size is closer
//! to the large one's own actual size) was only ever a two-tier, nearest-
//! bucket improvement - see [`SM_CXICON`]'s own doc comment, and Q121.
//!
//! F25.11/T119 (ux-review Finding 28): [`choose_icon_bucket`] replaces that
//! nearest-bucket choice with the smallest of Windows' three fixed buckets
//! (small/large `GetSystemMetrics`, or the extra-large system image list,
//! [`SHIL_EXTRALARGE_PX`]) that is at least the wanted pixel size, and
//! [`box_filter_resize`] then area-averages whatever bitmap actually came
//! back down (or, rarely, up - the leftover case above the extra-large
//! bucket) to exactly that size, on the icon thread, before it is ever handed
//! to `egui`. So the final `IconImage` always matches the wanted pixel size
//! exactly, and `egui` never stretches or shrinks it itself
//! (`TextureOptions::LINEAR` in `ui::icons` still applies, but to a 1:1 draw).

use super::IconKey;
#[cfg(windows)]
use super::{IconImage, IconProvider};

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
/// `SHGetFileInfoW`'s "fill in `iIcon` with the system image-list index,
/// not `hIcon` with an icon handle" flag (T119/F25, Finding 28): the first
/// of the two calls [`IconBucket::ExtraLarge`] needs, the second being
/// `SHGetImageList`/`ImageList_GetIcon` (`win::fetch_extra_large_icon`).
pub const SHGFI_SYSICONINDEX: u32 = 0x4000;

/// `GetSystemMetrics`' index for the large-icon side length in pixels
/// (F25.11/T88, Q121): both this and [`SM_CXSMICON`] move with the system DPI
/// that was in effect when this (per-monitor-DPI-aware) process started, not
/// with the monitor the window is currently on - `SHGetFileInfoW` itself has
/// that exact same limitation, which is why a display-scale change alone
/// cannot make any of the three buckets below track the window across
/// monitors. What *does* change live, as the window moves, is
/// `ICON_SIZE * pixels_per_point` (the pixel size `ui::icons::IconCache`
/// actually wants); [`choose_icon_bucket`] picks the smallest of the fixed
/// buckets that reaches it, and [`box_filter_resize`] (T119/F25, Finding 28)
/// then resizes whatever bitmap that bucket actually gave back to exactly
/// that pixel size, so the display-scale tracking that matters - the final
/// image's own size - no longer depends on any of these fixed buckets moving
/// at all.
pub const SM_CXICON: i32 = 11;
/// `GetSystemMetrics`' index for the small-icon side length in pixels - see
/// [`SM_CXICON`]'s own doc comment.
pub const SM_CXSMICON: i32 = 49;
/// `SHGetImageList(SHIL_EXTRALARGE, ..)`'s own icon side length in pixels
/// (T119/F25, Finding 28): unlike [`SM_CXICON`]/[`SM_CXSMICON`], Windows has
/// no `GetSystemMetrics` index for this bucket to query at runtime -
/// Microsoft documents `SHIL_EXTRALARGE` as normally 48x48 pixels, though
/// the size can be customized by the user - so this is a plain constant,
/// used only by [`choose_icon_bucket`] to decide which bucket to reach for,
/// not trusted as the bitmap's real size. The bitmap `win::lookup_icon`
/// actually gets back is measured for real (`GetObjectW`) before anything
/// is resized, the same as the small/large buckets.
pub const SHIL_EXTRALARGE_PX: i32 = 48;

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

/// Which of Windows' three fixed icon buckets to fetch (T119/F25, Finding
/// 28): [`choose_icon_bucket`]'s own result, and [`shell_flags`]'s second
/// argument. `Small`/`Large` are `GetSystemMetrics(SM_CXSMICON)`/`(SM_CXICON)`
/// (T88); `ExtraLarge` is the 48px system image list, fetched through
/// `win::fetch_extra_large_icon` (`SHGetFileInfoW(SHGFI_SYSICONINDEX)` then
/// `SHGetImageList`/`ImageList_GetIcon`, no COM vtable call).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconBucket {
    Small,
    Large,
    ExtraLarge,
}

/// The `SHGetFileInfoW` flags for `key` at `bucket` (5.13, F26.2, F25.11/T88,
/// T119/F25): a drive root needs only the bucket's own icon flag (plus
/// `SHGFI_SMALLICON` for [`IconBucket::Small`]), so the shell resolves the
/// real root and asks the drive for its icon; every other key keeps today's
/// `SHGFI_USEFILEATTRIBUTES` too, so the made-up name is never resolved
/// against anything real (F25.3). [`IconBucket::ExtraLarge`] asks for
/// `SHGFI_SYSICONINDEX` instead of `SHGFI_ICON`/`SHGFI_SMALLICON`: that
/// bucket's own icon handle comes back through a separate
/// `SHGetImageList`/`ImageList_GetIcon` call, not through `SHGetFileInfoW`
/// itself (`win::fetch_extra_large_icon`).
pub fn shell_flags(key: &IconKey, bucket: IconBucket) -> u32 {
    let size = match bucket {
        IconBucket::Small => SHGFI_ICON | SHGFI_SMALLICON,
        IconBucket::Large => SHGFI_ICON,
        IconBucket::ExtraLarge => SHGFI_SYSICONINDEX,
    };
    match key {
        IconKey::Drive(_) => size,
        IconKey::Folder | IconKey::Parent | IconKey::File(_) => size | SHGFI_USEFILEATTRIBUTES,
    }
}

/// The smallest of Windows' three fixed icon buckets (`small_px`/`large_px`,
/// each `GetSystemMetrics(SM_CXSMICON)`/`(SM_CXICON)`, see [`SM_CXICON`]'s
/// own doc comment on why none of the three tracks a per-monitor DPI change
/// by itself; `extra_large_px`, [`SHIL_EXTRALARGE_PX`]) that is at least the
/// requested `px` (T119/F25, Finding 28) - so [`box_filter_resize`] only ever
/// has to shrink the bitmap that bucket gives back, never stretch it, for
/// every scale pairing up to the extra-large bucket's own nominal 48px.
/// `GetSystemMetrics` failing is documented to return 0; a non-positive
/// metric is treated as unusable, the same as `T88`'s own two-bucket rule
/// did. When no bucket reaches `px` (the
/// leftover case above 48px, Finding 28's own option 1 note), the largest
/// usable bucket is picked instead - a mild upscale rather than none of them
/// being tried. All three unusable falls back to `Small`, the same
/// defensive default `T88` used.
pub fn choose_icon_bucket(
    px: u32,
    small_px: i32,
    large_px: i32,
    extra_large_px: i32,
) -> IconBucket {
    let px = i64::from(px);
    let buckets = [
        (IconBucket::Small, small_px),
        (IconBucket::Large, large_px),
        (IconBucket::ExtraLarge, extra_large_px),
    ];

    let mut smallest_at_least: Option<(IconBucket, i64)> = None;
    let mut largest_usable: Option<(IconBucket, i64)> = None;
    for (bucket, size) in buckets {
        if size <= 0 {
            continue;
        }
        let size = i64::from(size);
        if size >= px && smallest_at_least.is_none_or(|(_, current)| size < current) {
            smallest_at_least = Some((bucket, size));
        }
        if largest_usable.is_none_or(|(_, current)| size > current) {
            largest_usable = Some((bucket, size));
        }
    }

    smallest_at_least
        .or(largest_usable)
        .map(|(bucket, _)| bucket)
        .unwrap_or(IconBucket::Small)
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

/// Area-averages (box-filters) `src`, an `src_w` x `src_h` RGBA8 image (`r,
/// g, b, a` bytes per pixel, straight alpha - [`bgra_to_rgba`]'s own output
/// format), down to exactly `dst_w` x `dst_h` pixels (T119/F25, Finding 28).
/// This is what lets `win::lookup_icon` hand `egui` a bitmap that already is
/// the pixel size it asked for, so `egui` draws it 1:1 instead of stretching
/// or shrinking it itself.
///
/// Each destination pixel's alpha is the plain weighted average of every
/// source pixel's own alpha that overlaps it (weighting as below). Each
/// destination pixel's *colour*, though, is averaged in premultiplied-alpha
/// space, not straight alpha (ux-review Finding 28 follow-up, code review and
/// ux-review, both independently, round 2): every source pixel's own colour
/// is first scaled by that pixel's own alpha fraction before being weighted
/// and summed, and the blended result is divided back down by the
/// destination's own blended alpha fraction at the end. Windows' icon
/// bitmaps carry R=G=B=0 at every fully-transparent pixel, so averaging
/// straight (as this function did before that round) pulls black into every
/// partly-transparent edge pixel's colour - e.g. one opaque white pixel
/// averaged with one fully transparent one gave 50 %-grey, not 50 %-
/// transparent white - a visible dark halo on every non-opaque icon edge,
/// confirmed live by the ux-reviewer across 14 real icon types. Averaging in
/// premultiplied space instead makes that same pairing come out as 50 %-
/// transparent *white*, since the fully transparent pixel contributes no
/// colour at all, only (zero) alpha. A destination pixel whose own blended
/// alpha comes out to exactly zero (every source pixel under it fully
/// transparent) gets colour 0 instead of dividing by zero, which is
/// harmless, since that pixel is fully invisible either way.
///
/// Weighting itself is unchanged: with `sx = src_w / dst_w` and `sy = src_h
/// / dst_h`, destination pixel `(dx, dy)`'s region is `x` in `dx * sx` up to
/// `(dx + 1) * sx`, `y` in `dy * sy` up to `(dy + 1) * sy`, and every source
/// pixel's own contribution (alpha, and premultiplied colour) is weighted by
/// exactly how much of that region it covers. When `dst_w`/`dst_h` are
/// smaller than `src_w`/`src_h` (the common case here - the bucket
/// `choose_icon_bucket` picks is at least `px`) this shrinks the image; when
/// they are not (the rare leftover case above [`SHIL_EXTRALARGE_PX`]) the
/// same formula still gives a sensible, if blockier, enlargement, rather
/// than needing a second code path.
///
/// `dst_w`/`dst_h`/`src_w`/`src_h` of 0 returns a buffer of `dst_w * dst_h *
/// 4` zero bytes rather than dividing by zero. `src` shorter than `src_w *
/// src_h * 4` bytes is read as zero past its own end rather than panicking
/// (defensive: every real caller already validated `src`'s own size through
/// `IconImage::is_valid` before this runs). `src_w == dst_w && src_h ==
/// dst_h` is a plain copy, with no floating-point averaging (and so no
/// premultiplying either) at all.
pub fn box_filter_resize(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let dst_len = dst_w as usize * dst_h as usize * 4;
    if dst_w == 0 || dst_h == 0 || src_w == 0 || src_h == 0 {
        return vec![0u8; dst_len];
    }
    if src_w == dst_w && src_h == dst_h {
        let mut out = vec![0u8; dst_len];
        let n = out.len().min(src.len());
        out[..n].copy_from_slice(&src[..n]);
        return out;
    }

    let sx = f64::from(src_w) / f64::from(dst_w);
    let sy = f64::from(src_h) / f64::from(dst_h);
    let channel_at = |x: u32, y: u32, c: usize| -> f64 {
        let idx = (y as usize * src_w as usize + x as usize) * 4 + c;
        f64::from(src.get(idx).copied().unwrap_or(0))
    };

    let mut out = vec![0u8; dst_len];
    for dy in 0..dst_h {
        let y0 = f64::from(dy) * sy;
        let y1 = y0 + sy;
        // `y_end > y_start` always holds: `ceil(y1) >= y1 = y0 + sy > y0 >=
        // floor(y0)`, and both sides are integers, so `ceil(y1) >
        // floor(y0)`. The same reasoning applies to `x_end`/`x_start` below.
        let y_start = y0.floor() as u32;
        let y_end = (y1.ceil() as u32).min(src_h);
        for dx in 0..dst_w {
            let x0 = f64::from(dx) * sx;
            let x1 = x0 + sx;
            let x_start = x0.floor() as u32;
            let x_end = (x1.ceil() as u32).min(src_w);

            // `sum_premult[0..3]` accumulate each source pixel's own R/G/B,
            // scaled by that same pixel's own alpha fraction (`a / 255.0`),
            // before being weighted - i.e. colour in premultiplied-alpha
            // space - while `sum_a` accumulates plain (non-premultiplied)
            // alpha, exactly as every channel did before this round's fix.
            let mut sum_premult = [0f64; 3];
            let mut sum_a = 0f64;
            let mut weight_total = 0f64;
            for y in y_start..y_end {
                let overlap_y = (f64::from(y + 1).min(y1)) - (f64::from(y).max(y0));
                if overlap_y <= 0.0 {
                    continue;
                }
                for x in x_start..x_end {
                    let overlap_x = (f64::from(x + 1).min(x1)) - (f64::from(x).max(x0));
                    if overlap_x <= 0.0 {
                        continue;
                    }
                    let weight = overlap_x * overlap_y;
                    weight_total += weight;
                    let a = channel_at(x, y, 3);
                    sum_a += a * weight;
                    let alpha_fraction = a / 255.0;
                    for (c, channel_sum) in sum_premult.iter_mut().enumerate() {
                        *channel_sum += channel_at(x, y, c) * alpha_fraction * weight;
                    }
                }
            }
            if weight_total > 0.0 {
                let out_idx = (dy as usize * dst_w as usize + dx as usize) * 4;
                // Alpha itself is a plain weighted average, same as before.
                let out_alpha = sum_a / weight_total;
                out[out_idx + 3] = out_alpha.round().clamp(0.0, 255.0) as u8;
                // Colour is divided back out of premultiplied space by the
                // destination's own blended alpha *fraction* - using the
                // unrounded `out_alpha` here, not the already-rounded output
                // byte, is what makes an exact case like one opaque source
                // pixel plus one fully transparent one come back out exactly
                // at the opaque pixel's own colour, undarkened. A zero
                // `out_alpha` (every overlapping source pixel fully
                // transparent) leaves colour at 0 - there is no premultiplied
                // colour information left to divide back out, and the result
                // is fully invisible either way.
                if out_alpha > 0.0 {
                    let out_alpha_fraction = out_alpha / 255.0;
                    for (c, channel_sum) in sum_premult.iter().enumerate() {
                        let premultiplied_avg = channel_sum / weight_total;
                        out[out_idx + c] = (premultiplied_avg / out_alpha_fraction)
                            .round()
                            .clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }
    out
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
/// `SHGetFileInfoW`/`SHGetImageList`, `user32`'s
/// `GetIconInfo`/`DestroyIcon`/`GetDC`/`ReleaseDC`/`GetSystemMetrics`,
/// `gdi32`'s `GetObjectW`/`GetDIBits`/`DeleteObject`, `comctl32`'s
/// `ImageList_GetIcon` (T119/F25, Finding 28), and `ole32`'s
/// `CoInitializeEx`/`CoUninitialize` - each in its own small `extern
/// "system"` block, kept private to this module; [`init_com`],
/// [`uninitialize_com`] and [`lookup_icon`] are the only way the rest of the
/// crate reaches any of it.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::Mutex;

    use super::{
        bgra_to_rgba, box_filter_resize, choose_icon_bucket, is_drive_root, shell_flags,
        shell_query, IconBucket, IconImage, IconKey, SHIL_EXTRALARGE_PX, SM_CXICON, SM_CXSMICON,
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

    /// `SHGetImageList`'s index for the extra-large (nominally
    /// [`SHIL_EXTRALARGE_PX`]) system image list (T119/F25, Finding 28).
    const SHIL_EXTRALARGE: i32 = 0x2;
    /// `ImageList_GetIcon`'s "draw with the image list's own mask" flag -
    /// the plain default every other icon in this module is already drawn
    /// with.
    const ILD_TRANSPARENT: u32 = 0x1;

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

    /// Win32's `GUID` (5.12's exact field list), used only to pass
    /// `IID_IImageList` to `SHGetImageList` (T119/F25, Finding 28).
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    /// `IID_IImageList` (`{46EB5926-582E-4017-9FDF-E8998DAA0950}`),
    /// Microsoft's own documented interface id for `SHGetImageList`'s `riid`
    /// argument (T119/F25, Finding 28).
    const IID_IMAGE_LIST: Guid = Guid {
        data1: 0x46EB_5926,
        data2: 0x582E,
        data3: 0x4017,
        data4: [0x9F, 0xDF, 0xE8, 0x99, 0x8D, 0xAA, 0x09, 0x50],
    };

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
        /// Returns the shell's own shared system image list for `iImageList`
        /// (T119/F25, Finding 28): a plain exported function, not a COM
        /// method - no vtable call. Microsoft documents the returned
        /// `IImageList*` as directly usable as an `HIMAGELIST` with the
        /// `ImageList_*` C functions. The normal COM out-parameter rules
        /// still apply to the reference itself, though - nothing documents
        /// this call as exempt from them - so it does formally hand back a
        /// new reference this code would owe a `Release` for. Skipping that
        /// `Release` (see [`ImageList_GetIcon`]'s own doc comment) is a
        /// deliberate tradeoff made here, not something Microsoft's own docs
        /// say is unnecessary.
        #[allow(non_snake_case)]
        fn SHGetImageList(iImageList: i32, riid: *const Guid, ppv: *mut *mut c_void) -> i32;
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

    #[link(name = "comctl32")]
    extern "system" {
        /// Returns a new icon copy, which the caller owns and must
        /// `DestroyIcon` (T119/F25, Finding 28) - a plain `comctl32` C
        /// export taking `himl` as an opaque handle, not a COM method.
        /// `himl` itself is the `IImageList*` [`SHGetImageList`] just
        /// returned, whose own COM reference this code deliberately never
        /// releases (see that function's own doc comment): a vtable call
        /// just to `Release` it is judged not worth making for a reference
        /// that, leaked, only ever costs one refcount per lookup on the
        /// shell's own list, which already lives for the whole process.
        #[allow(non_snake_case)]
        fn ImageList_GetIcon(himl: *mut c_void, i: i32, flags: u32) -> *mut c_void;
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
                // (`fetch_sized_icon`) or `ImageList_GetIcon`
                // (`fetch_extra_large_icon`, T119/F25) returned in
                // `lookup_icon` and not yet destroyed; destroyed only here,
                // once. Both are documented as the caller's own handle to
                // destroy.
                unsafe {
                    DestroyIcon(self.hicon);
                }
            }
        }
    }

    /// `SHGetFileInfoW` for [`IconBucket::Small`]/[`IconBucket::Large`]
    /// (5.12 step 3, F25.11/T88): the plain `SHGFI_ICON`(`| SHGFI_SMALLICON`)
    /// fetch that `lookup_icon` always made before T119/F25. Factored out so
    /// [`fetch_extra_large_icon`]'s own fallback (its doc comment) can reuse
    /// it. `None` on a zero result or a null `hIcon`.
    fn fetch_sized_icon(
        name_w: &[u16],
        attrs: u32,
        key: &IconKey,
        bucket: IconBucket,
    ) -> Option<*mut c_void> {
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
                shell_flags(key, bucket),
            )
        };
        if result == 0 || info.hIcon.is_null() {
            None
        } else {
            Some(info.hIcon)
        }
    }

    /// [`IconBucket::ExtraLarge`]'s own two-call fetch (T119/F25, Finding
    /// 28): `SHGetFileInfoW(SHGFI_SYSICONINDEX)` fills in only `info.iIcon`
    /// (the system image-list index), not `hIcon`; `SHGetImageList` then
    /// gets the shell's own shared extra-large image list (a plain exported
    /// function, cast directly to the `HIMAGELIST` it is documented to be
    /// compatible with; its own COM reference is deliberately never
    /// released, a tradeoff explained on `SHGetImageList`'s own doc comment,
    /// not a documented guarantee that none was owed); `ImageList_GetIcon`,
    /// a plain `comctl32` C export taking that handle, copies the one icon
    /// out of it. No COM vtable call anywhere in this path (Q119/Q121's own
    /// decision against one). `None` on any failure along the way; the
    /// caller (`lookup_icon`) falls back to [`fetch_sized_icon`] at
    /// [`IconBucket::Large`] rather than losing the icon outright - a
    /// fallback that is invisible to the user beyond the icon coming out
    /// softer than it would have at the extra-large bucket's own size,
    /// since nothing here logs or otherwise surfaces that it happened.
    fn fetch_extra_large_icon(name_w: &[u16], attrs: u32, key: &IconKey) -> Option<*mut c_void> {
        let mut info = ShFileInfoW {
            hIcon: std::ptr::null_mut(),
            iIcon: 0,
            dwAttributes: 0,
            szDisplayName: [0u16; 260],
            szTypeName: [0u16; 80],
        };
        // SAFETY: as `fetch_sized_icon`'s own SAFETY comment - `name_w` kept
        // alive for the call, `info` valid/zeroed/properly sized.
        // `SHGFI_SYSICONINDEX` fills in `iIcon` only, never `hIcon`.
        let result = unsafe {
            SHGetFileInfoW(
                name_w.as_ptr(),
                attrs,
                &mut info,
                std::mem::size_of::<ShFileInfoW>() as u32,
                shell_flags(key, IconBucket::ExtraLarge),
            )
        };
        if result == 0 {
            return None;
        }

        let mut image_list: *mut c_void = std::ptr::null_mut();
        // SAFETY: `IID_IMAGE_LIST` is a valid `GUID` for `IImageList`;
        // `image_list` is a valid, initialized out-pointer `SHGetImageList`
        // writes through.
        let hr = unsafe { SHGetImageList(SHIL_EXTRALARGE, &IID_IMAGE_LIST, &mut image_list) };
        if hr != S_OK || image_list.is_null() {
            return None;
        }

        // SAFETY: `image_list` was just obtained above from `SHGetImageList`
        // and is used here only as the opaque `HIMAGELIST` handle
        // `ImageList_GetIcon` expects, per that function's own documented
        // cast; `info.iIcon` is the matching index from the
        // `SHGFI_SYSICONINDEX` call above.
        let hicon = unsafe { ImageList_GetIcon(image_list, info.iIcon, ILD_TRANSPARENT) };
        if hicon.is_null() {
            None
        } else {
            Some(hicon)
        }
    }

    /// One icon lookup (5.12 steps 2-8, plus F26.2's new step 0 and
    /// F25.11/T88's new step 1.5, now T119/F25's step 1.5): a `Drive` key
    /// whose root fails `is_drive_root` is refused immediately, before any
    /// OS call. Otherwise `shell_query(key)` becomes a wide, NUL-terminated
    /// name; [`choose_icon_bucket`] picks which of Windows' three fixed icon
    /// buckets to fetch it at ([`fetch_sized_icon`] for `Small`/`Large`,
    /// [`fetch_extra_large_icon`] for `ExtraLarge`, falling back to
    /// `fetch_sized_icon(.., Large)` if that fails) - through `GetIconInfo`,
    /// `GetObjectW` and `GetDIBits`, built into RGBA with `bgra_to_rgba`,
    /// then [`box_filter_resize`]d to exactly `px` x `px` so the final
    /// `IconImage` always matches what was asked for, regardless of which
    /// bucket actually answered. `None` on any failure along the way (the
    /// fetch itself; step 4: `GetIconInfo` failing, or a null `hbmColor`,
    /// i.e. a monochrome icon; step 5: a bitmap outside `1..=256` on either
    /// side; step 6: `GetDIBits` not returning exactly `height` for the
    /// colour bitmap - a failing mask read is not a hard failure, just a
    /// `None` mask, F25.5). Every handle this acquires is freed by `guard`
    /// regardless of which path is taken (step 8).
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

        // F25.11/T119: which of Windows' three fixed icon buckets to ask
        // for - the smallest that is at least `px` - see `SM_CXICON`'s own
        // doc comment on why none of the three tracks a per-monitor DPI
        // change by itself; `box_filter_resize` below is what actually makes
        // the final image match `px` regardless.
        //
        // SAFETY: `GetSystemMetrics` has no precondition beyond a valid
        // index constant; both constants used here are from the Win32 SDK.
        let small_px = unsafe { GetSystemMetrics(SM_CXSMICON) };
        let large_px = unsafe { GetSystemMetrics(SM_CXICON) };
        let bucket = choose_icon_bucket(px, small_px, large_px, SHIL_EXTRALARGE_PX);

        let hicon = match bucket {
            IconBucket::ExtraLarge => fetch_extra_large_icon(&name_w, attrs, key)
                .or_else(|| fetch_sized_icon(&name_w, attrs, key, IconBucket::Large)),
            _ => fetch_sized_icon(&name_w, attrs, key, bucket),
        };
        let mut guard = HandleGuard {
            hicon: hicon.unwrap_or(std::ptr::null_mut()),
            ..Default::default()
        };
        if guard.hicon.is_null() {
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

        // T119/F25 (Finding 28): area-average the bitmap actually fetched
        // (`width`/`height`, whatever `choose_icon_bucket`'s own bucket
        // really measured as, via `GetObjectW` above) down to exactly `px`
        // x `px`, so the final `IconImage` always matches what was asked
        // for and `egui` never stretches or shrinks it itself.
        let rgba = bgra_to_rgba(&color_buf, mask.as_deref());
        Some(IconImage {
            width: px,
            height: px,
            rgba: box_filter_resize(&rgba, width, height, px, px),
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

    // T90's original examples, now parameterized on `IconBucket`
    // (F25.11/T88, T119/F25): 0x101/0x111 for `Small` (`SHGFI_SMALLICON`'s
    // bit set), 0x100/0x110 for `Large`, and 0x4000/0x4010 for `ExtraLarge`
    // (`SHGFI_SYSICONINDEX` instead of `SHGFI_ICON`).
    #[test]
    fn shell_flags_examples() {
        assert_eq!(
            shell_flags(&IconKey::Drive("D:\\".to_string()), IconBucket::Small),
            0x101
        );
        assert_eq!(shell_flags(&IconKey::Folder, IconBucket::Small), 0x111);
        assert_eq!(shell_flags(&IconKey::Parent, IconBucket::Small), 0x111);
        assert_eq!(
            shell_flags(&IconKey::File(String::new()), IconBucket::Small),
            0x111
        );
        assert_eq!(
            shell_flags(&IconKey::File("txt".to_string()), IconBucket::Small),
            0x111
        );

        assert_eq!(
            shell_flags(&IconKey::Drive("D:\\".to_string()), IconBucket::Large),
            0x100
        );
        assert_eq!(shell_flags(&IconKey::Folder, IconBucket::Large), 0x110);
        assert_eq!(shell_flags(&IconKey::Parent, IconBucket::Large), 0x110);
        assert_eq!(
            shell_flags(&IconKey::File(String::new()), IconBucket::Large),
            0x110
        );
        assert_eq!(
            shell_flags(&IconKey::File("txt".to_string()), IconBucket::Large),
            0x110
        );

        assert_eq!(
            shell_flags(&IconKey::Drive("D:\\".to_string()), IconBucket::ExtraLarge),
            0x4000
        );
        assert_eq!(
            shell_flags(&IconKey::Folder, IconBucket::ExtraLarge),
            0x4010
        );
        assert_eq!(
            shell_flags(&IconKey::Parent, IconBucket::ExtraLarge),
            0x4010
        );
        assert_eq!(
            shell_flags(&IconKey::File(String::new()), IconBucket::ExtraLarge),
            0x4010
        );
        assert_eq!(
            shell_flags(&IconKey::File("txt".to_string()), IconBucket::ExtraLarge),
            0x4010
        );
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
            for bucket in [IconBucket::Small, IconBucket::Large, IconBucket::ExtraLarge] {
                let flags = shell_flags(&key, bucket);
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
                // Each bucket asks for exactly its own icon flag
                // (F25.11/T88, T119/F25): `Small`/`Large` ask `SHGFI_ICON`
                // (plus `SHGFI_SMALLICON` for `Small`), never
                // `SHGFI_SYSICONINDEX`; `ExtraLarge` asks only
                // `SHGFI_SYSICONINDEX`, never `SHGFI_ICON`.
                match bucket {
                    IconBucket::Small => {
                        assert_eq!(flags & SHGFI_ICON, SHGFI_ICON);
                        assert_eq!(flags & SHGFI_SMALLICON, SHGFI_SMALLICON);
                        assert_eq!(flags & SHGFI_SYSICONINDEX, 0);
                    }
                    IconBucket::Large => {
                        assert_eq!(flags & SHGFI_ICON, SHGFI_ICON);
                        assert_eq!(flags & SHGFI_SMALLICON, 0);
                        assert_eq!(flags & SHGFI_SYSICONINDEX, 0);
                    }
                    IconBucket::ExtraLarge => {
                        assert_eq!(flags & SHGFI_ICON, 0);
                        assert_eq!(flags & SHGFI_SMALLICON, 0);
                        assert_eq!(flags & SHGFI_SYSICONINDEX, SHGFI_SYSICONINDEX);
                    }
                }
            }
        }
    }

    // T119/F25 (Finding 28): the smallest usable bucket that is at least
    // `px` wins outright - exact matches on either side.
    #[test]
    fn choose_icon_bucket_exact_matches() {
        assert_eq!(choose_icon_bucket(16, 16, 32, 48), IconBucket::Small);
        assert_eq!(choose_icon_bucket(32, 16, 32, 48), IconBucket::Large);
        assert_eq!(choose_icon_bucket(48, 16, 32, 48), IconBucket::ExtraLarge);
    }

    #[test]
    fn choose_icon_bucket_picks_the_smallest_bucket_that_still_reaches_px() {
        // 20 is above small (16) but reachable by large (32): large wins,
        // even though large is "farther" in absolute terms than the old
        // nearest-bucket rule would have cared about (T88's own
        // `choose_small_icon`, replaced by this function).
        assert_eq!(choose_icon_bucket(20, 16, 32, 48), IconBucket::Large);
        // 24 is Finding 15/28's own 100%-system/150%-monitor repro case: old
        // code treated this as a tie between 16 and 32; the new rule simply
        // picks the smallest bucket that reaches it (32, large) - no tie at
        // all under "smallest at least px".
        assert_eq!(choose_icon_bucket(24, 16, 32, 48), IconBucket::Large);
        // 33 is above both small and large, but reachable by extra-large
        // (48) - the common 100%/125%/150% pairings Finding 28 says T88
        // alone never fixes.
        assert_eq!(choose_icon_bucket(33, 16, 32, 48), IconBucket::ExtraLarge);
    }

    #[test]
    fn choose_icon_bucket_falls_back_to_the_largest_usable_bucket_above_extra_large() {
        // 50 is above every bucket's own nominal size (Finding 28's own
        // "acceptable leftover" case): the largest usable bucket (48,
        // extra-large) is picked rather than none at all.
        assert_eq!(choose_icon_bucket(50, 16, 32, 48), IconBucket::ExtraLarge);
    }

    // Finding 28's own 150%-system rows (small=24, large=48): at that
    // system scale the large bucket's own measured size ties exactly with
    // the extra-large bucket's nominal 48px (`SHIL_EXTRALARGE_PX`). Neither
    // of these pairings is covered by the smaller 16/32/48 fixtures used
    // above, and the tie-break direction matters: `smallest_at_least` only
    // replaces its current pick on a strictly smaller size, so the first
    // bucket to reach that tied size (`Large`, earlier in `choose_icon_bucket`'s
    // own `buckets` array than `ExtraLarge`) wins, not `ExtraLarge`. Either
    // answer gives the user a correctly-sized icon once `box_filter_resize`
    // runs (both buckets measure 48px here), but the two buckets are reached
    // through different OS calls (`fetch_sized_icon` vs the two-call
    // `fetch_extra_large_icon`), so which one actually gets tried is not
    // just a cosmetic difference.
    #[test]
    fn choose_icon_bucket_ties_between_large_and_extra_large_prefer_large() {
        assert_eq!(choose_icon_bucket(32, 24, 48, 48), IconBucket::Large);
        assert_eq!(choose_icon_bucket(40, 24, 48, 48), IconBucket::Large);
        // Below small: small (24) still wins outright, no tie involved.
        assert_eq!(choose_icon_bucket(16, 24, 48, 48), IconBucket::Small);
    }

    #[test]
    fn choose_icon_bucket_skips_non_positive_metrics() {
        // `GetSystemMetrics` failing is documented to return 0; treated as
        // unusable, so only the other, valid buckets are considered.
        assert_eq!(
            choose_icon_bucket(20, 0, 32, 48),
            IconBucket::Large,
            "only large and extra-large are usable; large already reaches 20"
        );
        assert_eq!(
            choose_icon_bucket(5, 16, 0, 0),
            IconBucket::Small,
            "only small is usable"
        );
        // None usable: falls back to `Small`, the same defensive default
        // T88's own `choose_small_icon` used.
        assert_eq!(choose_icon_bucket(16, 0, 0, 0), IconBucket::Small);
        assert_eq!(choose_icon_bucket(16, -1, -1, -1), IconBucket::Small);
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

    // T119/F25 (Finding 28): identical dimensions is a plain copy, with no
    // averaging at all - exercised with values that would not survive
    // rounding if the general path ran instead.
    #[test]
    fn box_filter_resize_identity_is_a_plain_copy() {
        #[rustfmt::skip]
        let src = [
            1u8, 2, 3, 4,
            5, 6, 7, 8,
            9, 10, 11, 12,
            13, 14, 15, 16,
        ];
        assert_eq!(box_filter_resize(&src, 2, 2, 2, 2), src);
    }

    // A 2x2 source, each pixel a different R value *and* a different alpha,
    // downsampled to a single pixel: every source pixel contributes an equal
    // (1x1) area/weight, but because alpha varies per pixel here, R is a
    // premultiplied-alpha average, not a plain mean of the four R values -
    // the less-opaque pixels (lower alpha) contribute proportionally less of
    // their own colour, not an equal quarter each (round 2 of T119/F25's own
    // fix, Finding 28 follow-up: before that round this used straight
    // per-channel averaging, giving R = 25, the plain mean of 10/20/30/40 -
    // the dark-halo bug both reviewers found).
    #[test]
    fn box_filter_resize_2x2_to_1x1_averages_colour_in_premultiplied_space() {
        #[rustfmt::skip]
        let src = [
            10u8, 0, 0, 0,
            20, 0, 0, 100,
            30, 0, 0, 200,
            40, 0, 0, 255,
        ];
        // A: (0+100+200+255)/4 = 138.75 -> 139 (unchanged: alpha is still a
        // plain average). R, premultiplied: sum of (r * a/255) over the four
        // pixels = 0 + 20*100/255 + 30*200/255 + 40*255/255 = 71.372549...;
        // divided by 4 source pixels = 17.843137...; divided back out by the
        // *unrounded* blended alpha fraction (138.75/255 = 0.5441176...)
        // gives 32.7928... -> 33.
        assert_eq!(box_filter_resize(&src, 2, 2, 1, 1), vec![33, 0, 0, 139]);
    }

    // The exact regression both the code reviewer and the ux-reviewer (live,
    // measured) called for (Finding 28 follow-up, round 2): an opaque white
    // pixel next to a fully transparent (black, per Windows' own icon
    // bitmaps) one must blend to half-transparent *white*, not half-
    // transparent *grey* - averaging straight alpha pulls the transparent
    // pixel's own R=G=B=0 into the result; averaging in premultiplied space
    // does not, since a fully transparent pixel contributes no colour at
    // all, only (zero) alpha.
    #[test]
    fn box_filter_resize_opaque_white_next_to_transparent_black_has_no_grey_halo() {
        #[rustfmt::skip]
        let src = [
            255u8, 255, 255, 255, // opaque white
            0, 0, 0, 0,           // fully transparent black
        ];
        // Alpha: (255+0)/2 = 127.5 -> 128 (unchanged by this fix). Colour:
        // premultiplied sum = 255*(255/255) + 0*(0/255) = 255; averaged over
        // 2 pixels = 127.5; divided back out by the *unrounded* blended
        // alpha fraction (127.5/255 = 0.5) gives exactly 255 - the opaque
        // pixel's own colour, undarkened - not the old buggy (128,128,128,128).
        assert_eq!(
            box_filter_resize(&src, 2, 1, 1, 1),
            vec![255, 255, 255, 128]
        );
    }

    // The code reviewer's own suggested second case: an opaque colour other
    // than white must likewise come through undarkened and with its other
    // channels still exactly 0, not partially averaged towards grey/black.
    #[test]
    fn box_filter_resize_opaque_red_next_to_transparent_black_has_no_grey_halo() {
        #[rustfmt::skip]
        let src = [
            255u8, 0, 0, 255, // opaque red
            0, 0, 0, 0,       // fully transparent black
        ];
        assert_eq!(box_filter_resize(&src, 2, 1, 1, 1), vec![255, 0, 0, 128]);
    }

    // A 3x1 source downsampled to 2x1 (scale 1.5x): the two destination
    // pixels each average a 1.5-source-pixel-wide window, so one source
    // pixel is split between them by the box filter's own fractional
    // overlap weighting rather than belonging wholly to one or the other.
    // Chosen so both results are exact, with no rounding.
    #[test]
    fn box_filter_resize_downsamples_with_fractional_pixel_overlap() {
        #[rustfmt::skip]
        let src = [
            0u8, 0, 0, 255,
            60, 0, 0, 255,
            120, 0, 0, 255,
        ];
        // Dest pixel 0 covers source [0, 1.5): all of pixel 0 (R=0, weight
        // 1) plus half of pixel 1 (R=60, weight 0.5) -> (0*1 + 60*0.5)/1.5 =
        // 20. Dest pixel 1 covers [1.5, 3): half of pixel 1 (weight 0.5)
        // plus all of pixel 2 (R=120, weight 1) -> (60*0.5 + 120*1)/1.5 =
        // 100.
        assert_eq!(
            box_filter_resize(&src, 3, 1, 2, 1),
            vec![20, 0, 0, 255, 100, 0, 0, 255]
        );
    }

    // Upscaling (the rare leftover case above `SHIL_EXTRALARGE_PX`, Finding
    // 28's own note) uses the same formula: a single source pixel's value is
    // simply repeated across every destination pixel it is the sole overlap
    // for.
    #[test]
    fn box_filter_resize_upscales_a_single_pixel_by_repeating_it() {
        let src = [40u8, 50, 60, 70];
        assert_eq!(
            box_filter_resize(&src, 1, 1, 2, 2),
            vec![40, 50, 60, 70, 40, 50, 60, 70, 40, 50, 60, 70, 40, 50, 60, 70]
        );
    }

    // A zero destination dimension returns the (empty) buffer that
    // dimension implies rather than dividing by zero or panicking; a zero
    // source dimension (defensive - every real caller already validated
    // `IconImage::is_valid` first) returns a zero-filled buffer sized to
    // the destination instead.
    #[test]
    fn box_filter_resize_zero_dimensions_do_not_panic() {
        assert_eq!(
            box_filter_resize(&[1, 2, 3, 4], 1, 1, 0, 5),
            Vec::<u8>::new()
        );
        assert_eq!(
            box_filter_resize(&[1, 2, 3, 4], 1, 1, 5, 0),
            Vec::<u8>::new()
        );
        assert_eq!(box_filter_resize(&[], 0, 0, 2, 2), vec![0u8; 2 * 2 * 4]);
    }

    // `src` shorter than `src_w * src_h * 4` bytes (defensive - never
    // happens with a real `IconImage`) is read as zero past its own end
    // rather than panicking.
    #[test]
    fn box_filter_resize_short_src_is_padded_with_zero_rather_than_panicking() {
        // Only one real pixel's worth of bytes for a nominal 2x1 image.
        let short_src = [10u8, 20, 30, 255];
        // Pixel 0 real (10,20,30,255), pixel 1 implicitly (0,0,0,0) - i.e.
        // fully transparent, the same as every missing/padded pixel. Alpha
        // still averages the two (255 and 0) to 128, but colour is averaged
        // in premultiplied space (round 2 of T119/F25's own fix, Finding 28
        // follow-up), so the padded fully-transparent pixel contributes no
        // colour at all: the result is pixel 0's own colour, unchanged, not
        // that colour halved towards black (the old, buggy (5, 10, 15, 128)).
        assert_eq!(
            box_filter_resize(&short_src, 2, 1, 1, 1),
            vec![10, 20, 30, 128]
        );
    }
}
