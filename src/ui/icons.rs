//! File-type icons in the Name column (F25): the `egui`-side cache.
//!
//! See `docs/DESIGN.md` section 5.12 ("Additions and rules for F25"), "Cache
//! and thread (F25.4, F25.5)". [`IconCache`] is the glue between the
//! egui-free [`crate::icons::IconProvider`] seam and the panels: it owns one
//! background thread (modelled on `net::worker`'s "spawn a thread, `mpsc`
//! channels, poll every frame" pattern) that calls the provider, and turns
//! whatever comes back into `egui` textures the UI thread can paint. The UI
//! thread itself never calls an OS icon function and never waits for one -
//! [`IconCache::get`] never blocks, and [`IconCache::poll`] only drains
//! whatever has already arrived.
//!
//! [`IconCache::disabled()`] (no thread, no provider call) is what every test
//! and every non-Windows build gets from `CommanderApp::new` (F25.7); a real
//! provider is only ever wired in through [`IconCache::new`]
//! (`CommanderApp::set_icon_provider`, T85 on Windows).

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};

use crate::icons::{drive_icon_key, IconImage, IconKey, IconProvider, IconProviderFactory};

/// The icon slot's side length, in points (F25.1): `ICON_SIZE.min(row_height)`
/// is what `ui/panel_view.rs`'s Name cell actually allocates, so a row
/// shorter than this (never happens today, but keeps the invariant explicit)
/// still never grows to fit it.
pub const ICON_SIZE: f32 = 16.0;

/// `ICON_SIZE` points, rounded to the nearest whole pixel at `scale`, at
/// least 1 (F25.11/T88): the pixel size the Windows provider is asked to
/// fetch, so a higher-DPI monitor gets a sharper icon (as close as the
/// provider can get, Q121) instead of a texture rasterized for a different
/// scale being stretched or shrunk to fit.
fn icon_px(scale: f32) -> u32 {
    (ICON_SIZE * scale).round().max(1.0) as u32
}

/// The icon cache (5.12 "Cache and thread"): one answer per [`IconKey`] for
/// the whole run (F25.4 - "nothing is evicted during the run"), fetched on a
/// background thread so the UI thread never waits for the OS.
pub struct IconCache {
    /// `false` means icons are off (F25.7): no thread was ever started, and
    /// [`get`](Self::get) always returns `None` without asking anything.
    enabled: bool,
    /// Every key that has been answered, `None` for "no icon" (F25.5) -
    /// file-type keys are never cleared (F25.4); answered `Drive` keys can be
    /// forgotten by `retain_drives` (F26.5). The `u32` is the pixel size
    /// (`icon_px`) the stored answer was actually fetched at (F25.11/T88): a
    /// display-scale change does not evict this entry on its own (so the
    /// slot keeps showing the old icon rather than going blank, ux-review
    /// Finding 15); `get` notices the mismatch, starts a fresh lookup at the
    /// current size, and this entry is simply overwritten - never
    /// side-by-side with another size for the same key - once that answer
    /// arrives, so nothing here outlives its own key's latest answer.
    textures: HashMap<IconKey, (u32, Option<egui::TextureHandle>)>,
    /// Keys whose lookup was started (sent to the file thread, or given their
    /// own drive thread) and has not yet been answered, so a key is never
    /// looked up twice at once (F25.4) even when it is asked for on many
    /// frames in a row, or its answer is discarded as stale (below) and
    /// re-armed. The pixel size actually in flight is whatever `get` read
    /// from `last_px` when it sent the request - not tracked here, since at
    /// most one lookup per key is ever outstanding.
    requested: HashSet<IconKey>,
    /// F25.11/T88 (MAJOR fix): keys in `requested` whose in-flight answer was
    /// started before the most recent display-scale change, so it was fetched
    /// at a now-stale pixel size. Tagging each cached texture with the `px`
    /// it was answered at (`textures`' own `u32`) already stops `get` from
    /// ever treating a wrong-size answer as valid on its own, so that is not
    /// what `stale` is for. What `stale` actually guards against is the
    /// scale oscillating faster than a lookup answers - e.g. B -> A -> B,
    /// back to B before A's in-flight answer arrives: without `stale`, that
    /// late A answer would land after the cache has already moved back to B
    /// and overwrite the texture `textures[key]` already holds for B (which
    /// is still correct and still current) with a wrong one, forcing a
    /// needless extra fetch to put B back. `poll` discards such an answer
    /// instead of storing it, and removes the key from both `stale` and
    /// `requested`, freeing it for a fresh request at the current size on
    /// the next `get` if the cache is not already up to date. A key is never
    /// left in `stale` without also being in `requested` - that is what
    /// stops a second lookup (and, for a `Drive` key, a second thread) from
    /// starting for the same key while the stale one is still outstanding.
    stale: HashSet<IconKey>,
    /// `None` only for a disabled cache; a send that fails because the
    /// thread has ended is silently ignored and the key stays in
    /// `requested` (5.12: "If the send fails ..., the key stays in
    /// `requested`, and its slot stays empty"). The `u32` is the pixel size
    /// this particular request was made at.
    request_tx: Option<Sender<(IconKey, u32)>>,
    /// `None` exactly when `request_tx` is (disabled, or never set up). The
    /// `u32` is the pixel size the answer was actually fetched at.
    result_rx: Option<Receiver<(IconKey, u32, Option<IconImage>)>>,
    /// F26.4/5.13 "Cache": a clone of the result channel's `Sender`, so a
    /// per-drive thread (there is no single shared drive thread, unlike the
    /// file thread above) can also send its answer on the very same channel
    /// `poll` already drains. `None` for a disabled cache.
    drive_result_tx: Option<Sender<(IconKey, u32, Option<IconImage>)>>,
    /// F26.4/5.13 "Cache": a clone of the `egui::Context` given to `new`, so
    /// a drive thread can call `ctx.request_repaint()` too, the same as the
    /// shared file thread does. `None` for a disabled cache.
    ctx: Option<egui::Context>,
    /// F26.9: set by `set_drive_provider` once it has confirmed (via one
    /// one-off probe call) that the installed drive provider shows icons at
    /// all - `None` on a disabled cache, and `None` until `set_drive_provider`
    /// succeeds.
    drive_make: Option<IconProviderFactory>,
    /// F25.11/T88: the pixel size (`icon_px`) last computed by `poll` from
    /// `ctx.native_pixels_per_point()`, `None` before its first call. This is
    /// the *native* scale - not `pixels_per_point()`, which also moves with
    /// egui's own Ctrl+Plus/Minus/0 zoom (never disabled in this app) and
    /// would otherwise make every zoom keystroke re-fetch every icon for no
    /// benefit, since the OS bitmap size is tied to the native/system DPI,
    /// not egui's zoom (code-review MINOR finding). When
    /// `native_pixels_per_point()` is `None` (not reported by this backend),
    /// the scale-change check is skipped entirely and `last_px` is left
    /// untouched. Stays `None` forever on a disabled cache, which never
    /// caches anything to begin with.
    last_px: Option<u32>,
}

impl IconCache {
    /// Icons off: no thread is started and the provider is never touched
    /// (F25.7). `CommanderApp::new`'s default, so every test gets this unless
    /// it explicitly installs a fake provider via [`IconCache::new`].
    pub fn disabled() -> Self {
        Self {
            enabled: false,
            textures: HashMap::new(),
            requested: HashSet::new(),
            stale: HashSet::new(),
            request_tx: None,
            result_rx: None,
            drive_result_tx: None,
            ctx: None,
            drive_make: None,
            last_px: None,
        }
    }

    /// Spawns one thread that owns `provider` and answers lookups sent to it
    /// (5.12 "Cache and thread"), unless `provider.shows_icons()` is `false`,
    /// in which case this is exactly [`IconCache::disabled()`] and the
    /// provider is dropped here, on the calling thread, having never been
    /// asked anything.
    pub fn new(mut provider: Box<dyn IconProvider>, ctx: &egui::Context) -> Self {
        if !provider.shows_icons() {
            return Self::disabled();
        }
        let (request_tx, request_rx) = mpsc::channel::<(IconKey, u32)>();
        let (result_tx, result_rx) = mpsc::channel::<(IconKey, u32, Option<IconImage>)>();
        // A clone kept on `Self`, for drive threads (F26) to send on too -
        // see `drive_result_tx`'s own doc comment.
        let drive_result_tx = result_tx.clone();
        let thread_ctx = ctx.clone();
        std::thread::spawn(move || {
            // The loop (and so the provider, dropped right after it, on this
            // same thread) ends once `request_tx` - the sender half of
            // `request_rx` - is dropped, which happens when the `IconCache`
            // that owns it is (5.12: "The loop ends when the cache, and so
            // its `Sender`, is dropped.").
            for (key, px) in request_rx {
                let image = provider.icon(&key, px).filter(IconImage::is_valid);
                if result_tx.send((key, px, image)).is_err() {
                    // The cache (and so the matching `Receiver`) is gone.
                    break;
                }
                thread_ctx.request_repaint();
            }
        });
        Self {
            enabled: true,
            textures: HashMap::new(),
            requested: HashSet::new(),
            stale: HashSet::new(),
            request_tx: Some(request_tx),
            result_rx: Some(result_rx),
            drive_result_tx: Some(drive_result_tx),
            ctx: Some(ctx.clone()),
            drive_make: None,
            last_px: None,
        }
    }

    /// Whether icons are on at all (F25.7) - `ui/panel_view.rs`'s Name cell
    /// draws no slot at all, exactly as before F25, when this is `false`.
    pub fn shows_icons(&self) -> bool {
        self.enabled
    }

    /// F26.9: turns drive icons on for an *enabled* cache - a no-op
    /// (`make` is never even called) on a disabled one, since icons as a
    /// whole are off. Builds exactly one provider, via `make()` on the
    /// calling thread, purely to read its `shows_icons()`; that one-off
    /// provider is then dropped, on this thread, having never been asked for
    /// an icon. `false` leaves drive icons off; `true` stores `make` so every
    /// future drive lookup (`get`) builds its own fresh provider, on its own
    /// thread (5.13 "Cache").
    pub fn set_drive_provider(&mut self, make: IconProviderFactory) {
        if !self.enabled {
            return;
        }
        let probe = make();
        if probe.shows_icons() {
            self.drive_make = Some(make);
        }
    }

    /// Whether drive icons are on (F26.9): the cache as a whole is enabled
    /// *and* `set_drive_provider` installed a provider that shows icons.
    pub fn shows_drive_icons(&self) -> bool {
        self.enabled && self.drive_make.is_some()
    }

    /// Drains every result the thread has sent since the last call (5.12
    /// "Cache and thread"), turning each valid image into a texture
    /// (`None` stays `None`, F25.5's "no icon"). Called once per frame,
    /// before the panels are drawn, never blocking - only `try_recv`'d
    /// results already waiting are taken.
    ///
    /// Runs [`Self::sync_scale`] first (F25.11/T88). Then, for each drained
    /// `(key, px, image)`: if `key` is in `stale` (its answer was started
    /// before a display-scale change moved on to a different `px`), the
    /// answer is discarded - not stored - and `key` leaves both `stale` and
    /// `requested`, so the next `get` starts a fresh lookup at the current
    /// size (the MAJOR fix: this stops a late answer from an earlier scale
    /// from landing after the cache has already moved on - e.g. the scale
    /// oscillating back to a size it had already settled on - and
    /// overwriting a texture that is already current with a stale one,
    /// wasting a further fetch just to put it back). Otherwise the key
    /// simply leaves `requested`, and `textures[key]` becomes `(px,
    /// handle)` - `None` `image` becomes `None` `handle` (F25.5's "no icon"),
    /// replacing whatever was there before, if anything (so there is never
    /// more than one pixel size cached per key at once, F25.11's own
    /// no-leak rule).
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.sync_scale(ctx);
        let Some(rx) = &self.result_rx else {
            return;
        };
        while let Ok((key, px, image)) = rx.try_recv() {
            if self.stale.remove(&key) {
                self.requested.remove(&key);
                continue;
            }
            let handle = image.map(|img| {
                ctx.load_texture(
                    format!("icon:{key:?}@{px}"),
                    egui::ColorImage::from_rgba_unmultiplied(
                        [img.width as usize, img.height as usize],
                        &img.rgba,
                    ),
                    egui::TextureOptions::LINEAR,
                )
            });
            self.requested.remove(&key);
            self.textures.insert(key, (px, handle));
        }
    }

    /// F25.11/T88 (ux-review Finding 15): notices a display-scale change -
    /// `ctx.native_pixels_per_point()` (deliberately not `pixels_per_point()`,
    /// which also moves with egui's own un-disabled zoom, code-review MINOR
    /// finding) differing from the pixel size `poll` last saw - so a window
    /// dragged to (or the OS scale changing to) a different-DPI monitor ends
    /// up fetching every icon that is asked for again at the new size,
    /// instead of going on drawing a texture rasterized for the old one,
    /// linearly stretched or shrunk to fit.
    ///
    /// Nothing here is cleared outright: `textures` keeps showing the old
    /// answer (so the slot does not flash blank, ux-review Finding 15's own
    /// "minor" point) until `get` notices the size mismatch and a fresh
    /// answer actually arrives, at which point `poll`, above, overwrites it.
    /// What this does do is overlay every key still in `requested` - i.e. an
    /// answer already in flight - into `stale`, so that in-flight answer
    /// (fetched at the old size) is discarded rather than stored once it
    /// arrives (the MAJOR fix), while the key stays in `requested` too, so no
    /// second lookup (and, for a `Drive` key, no second thread) is started
    /// for it in the meantime.
    ///
    /// The very first call (`last_px` still `None`), and any call where
    /// `native_pixels_per_point()` is `None`, only (or never) records the
    /// scale - there is nothing to mark stale yet. A disabled cache
    /// (`enabled == false`) never caches or requests anything to begin with,
    /// so this is a no-op for it.
    fn sync_scale(&mut self, ctx: &egui::Context) {
        if !self.enabled {
            return;
        }
        let Some(native) = ctx.native_pixels_per_point() else {
            return;
        };
        let px = icon_px(native);
        if self.last_px.is_some_and(|previous| previous != px) {
            self.stale.extend(self.requested.iter().cloned());
        }
        self.last_px = Some(px);
    }

    /// Never blocks (F25.4, F26.4): a key answered at the current pixel size
    /// (`icon_px` of the scale `poll` last saw) returns its texture id (or
    /// `None`, when the key has no icon). A key with no answer at all, or
    /// only an answer fetched at a different size (F25.11/T88: a
    /// display-scale change since it was fetched), is (re-)sent - at most
    /// once at a time per key, ever - and meanwhile this still returns
    /// whatever answer, if any, is already cached for it (the old size, if
    /// that is all there is), so the slot does not go blank just because a
    /// fresher answer happens to be on the way (ux-review Finding 15).
    ///
    /// A `Drive` key never reaches the shared file thread (5.13 "Cache":
    /// "Drive keys never go there"; `Folder`/`Parent`/`File` keys are
    /// unchanged from 5.12): with drive icons off, this returns `None` at
    /// once, asking nothing; with them on, an unanswered key spawns its own
    /// one-off thread instead (5.13 "Cache").
    pub fn get(&mut self, key: &IconKey) -> Option<egui::TextureId> {
        if !self.enabled {
            return None;
        }
        if matches!(key, IconKey::Drive(_)) && self.drive_make.is_none() {
            return None;
        }
        let px = self.last_px.unwrap_or_else(|| icon_px(1.0));
        let up_to_date = self
            .textures
            .get(key)
            .is_some_and(|(cached_px, _)| *cached_px == px);
        if !up_to_date && self.requested.insert(key.clone()) {
            if matches!(key, IconKey::Drive(_)) {
                self.spawn_drive_lookup(key.clone(), px);
            } else if let Some(tx) = &self.request_tx {
                let _ = tx.send((key.clone(), px));
            }
        }
        self.textures
            .get(key)
            .and_then(|(_, texture)| texture.as_ref().map(|t| t.id()))
    }

    /// F26.4/Q125: one short-lived thread per drive lookup, never joined (a
    /// hung lookup must not delay app exit). The thread builds its own
    /// provider via `self.drive_make` (so e.g. COM init/teardown happens on
    /// that thread, not a shared one), filters an invalid image out exactly
    /// as the file thread does, `drop`s the provider explicitly, then sends
    /// the answer on the same result channel `poll` already drains and
    /// requests a repaint. A failed spawn, or a failed send (the cache was
    /// dropped meanwhile), simply leaves `key` in `requested` forever - its
    /// slot just stays empty (5.12's existing "failed send is ignored" rule,
    /// carried over to drive lookups).
    fn spawn_drive_lookup(&self, key: IconKey, px: u32) {
        let (Some(make), Some(tx), Some(ctx)) = (
            self.drive_make.clone(),
            self.drive_result_tx.clone(),
            self.ctx.clone(),
        ) else {
            return;
        };
        let _ = std::thread::Builder::new()
            .name("drive-icon".into())
            .spawn(move || {
                let mut p = make();
                let img = p.icon(&key, px).filter(IconImage::is_valid);
                drop(p);
                if tx.send((key, px, img)).is_ok() {
                    ctx.request_repaint();
                }
            });
    }

    /// F26.5: forgets every *answered* `Drive` key whose drive root is not in
    /// `drives` - `drive_icon_key(d)` for every `d` in `drives` is the set
    /// kept; its cached texture (if any) is dropped, so the next `get` for it
    /// starts a fresh lookup. A still-pending `Drive` lookup is never
    /// cancelled just because its drive left the list - `requested` is not
    /// touched - and no non-`Drive` key is ever touched (F25.4: file-type
    /// icons are never forgotten). Passing the same list again forgets
    /// nothing.
    pub fn retain_drives(&mut self, drives: &[PathBuf]) {
        let keep: HashSet<IconKey> = drives.iter().filter_map(|d| drive_icon_key(d)).collect();
        self.textures
            .retain(|key, _| !matches!(key, IconKey::Drive(_)) || keep.contains(key));
    }

    /// Whether any request is still unanswered - for tests only (5.12 "Test
    /// seam"): they run frames until this turns `false`, with a deadline,
    /// rather than sleeping a fixed time.
    pub fn waiting(&self) -> bool {
        !self.requested.is_empty()
    }
}

#[cfg(test)]
pub(crate) mod test_support {
    //! A fake [`IconProvider`] for every F25 UI test in this crate (5.12
    //! "Test seam"): `Send`, returns scripted images per key, records every
    //! call it was asked to make, and can optionally block until released -
    //! so a test can assert the UI stays responsive while an answer is still
    //! pending. `pub(crate)` (not private to this module's own `#[cfg(test)]`
    //! block) so `ui/mod.rs` and `ui/panel_view.rs`'s own tests can reuse it
    //! rather than each writing their own near-identical fake.

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Condvar, Mutex};

    use super::*;

    /// One fake provider's scripted answers and call log.
    pub(crate) struct FakeIconProvider {
        images: HashMap<IconKey, IconImage>,
        calls: Arc<Mutex<Vec<IconKey>>>,
        /// When `Some`, `icon` blocks on this receiver before answering,
        /// the first time only - see `released` below.
        release: Option<Receiver<()>>,
        /// Set the first time `icon` unblocks (`released` is only ever read
        /// and written from the icon thread, which calls `icon` once at a
        /// time, so a plain `bool` - no `Mutex` - is enough): every call
        /// after that first one returns at once, without touching `release`
        /// again, so a single send on [`FakeIconProvider::blocking`]'s
        /// returned `Sender` unblocks every call, past and future, not just
        /// the one call it happened to land on.
        released: bool,
        /// F26 test seam (`FakeDriveFactory`): when `Some`, only *this* key's
        /// lookup waits on `gate` below - every other key is answered at
        /// once, never touching the gate at all. Unlike `release`/`released`
        /// above (which gate the first call of *any* key), this lets a test
        /// hold up one chosen drive while every other drive (and every file
        /// key) answers normally.
        gated_key: Option<IconKey>,
        /// `(is_open, condvar)`: `icon` waits for `is_open` to become `true`
        /// when asked for `gated_key`. Opened, once, by
        /// `FakeDriveFactory::open_gate`.
        gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    }

    impl FakeIconProvider {
        /// A provider with no pre-scripted images at all - every key gets
        /// `None` (recorded as a call all the same).
        pub(crate) fn empty() -> (Self, Arc<Mutex<Vec<IconKey>>>) {
            Self::with_images(HashMap::new())
        }

        /// A provider that answers `images` (and `None` for any other key),
        /// plus a shared handle to its call log.
        pub(crate) fn with_images(
            images: HashMap<IconKey, IconImage>,
        ) -> (Self, Arc<Mutex<Vec<IconKey>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    images,
                    calls: calls.clone(),
                    release: None,
                    released: false,
                    gated_key: None,
                    gate: None,
                },
                calls,
            )
        }

        /// A provider that blocks every call until the returned [`Sender`]
        /// is sent to once (every call already waiting, and every later
        /// call too, unblocks from that single send - see `released`'s own
        /// doc comment).
        pub(crate) fn blocking(
            images: HashMap<IconKey, IconImage>,
        ) -> (Self, Arc<Mutex<Vec<IconKey>>>, Sender<()>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let (tx, rx) = mpsc::channel();
            (
                Self {
                    images,
                    calls: calls.clone(),
                    release: Some(rx),
                    released: false,
                    gated_key: None,
                    gate: None,
                },
                calls,
                tx,
            )
        }

        /// Like `with_images`, but shares an *already-existing* call log
        /// instead of creating a fresh one - `FakeDriveFactory` uses this so
        /// every fresh provider its factory builds records into one shared
        /// log (5.13 "Test seam") - and, when `gated_key` is given, blocks
        /// only that key's `icon` call behind `gate` until a test opens it
        /// (`FakeDriveFactory::open_gate`); every other key is answered at
        /// once, never touching `gate`.
        pub(crate) fn with_shared_log(
            images: HashMap<IconKey, IconImage>,
            calls: Arc<Mutex<Vec<IconKey>>>,
            gated_key: Option<IconKey>,
            gate: Option<Arc<(Mutex<bool>, Condvar)>>,
        ) -> Self {
            Self {
                images,
                calls,
                release: None,
                released: false,
                gated_key,
                gate,
            }
        }

        /// A 16x16 solid-colour image (F25.10's own worked example), `rgb`
        /// repeated for every pixel with full alpha.
        pub(crate) fn solid_color(rgb: [u8; 3]) -> IconImage {
            let mut rgba = Vec::with_capacity(16 * 16 * 4);
            for _ in 0..16 * 16 {
                rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
            IconImage {
                width: 16,
                height: 16,
                rgba,
            }
        }
    }

    impl IconProvider for FakeIconProvider {
        /// `px` is ignored - every scripted image is returned as-is
        /// regardless of the pixel size asked for; the `IconCache`-level
        /// tests below (not this fake) are what exercise `px` itself.
        fn icon(&mut self, key: &IconKey, _px: u32) -> Option<IconImage> {
            if !self.released {
                if let Some(release) = &self.release {
                    // Blocks until released; a closed channel (the test
                    // dropped the sender) also stops the wait rather than
                    // hanging the thread forever.
                    let _ = release.recv();
                }
                self.released = true;
            }
            if self.gated_key.as_ref() == Some(key) {
                if let Some(gate) = &self.gate {
                    let (is_open, condvar) = &**gate;
                    let mut open = is_open.lock().expect("gate");
                    while !*open {
                        open = condvar.wait(open).expect("gate wait");
                    }
                }
            }
            self.calls.lock().expect("calls").push(key.clone());
            self.images.get(key).cloned()
        }
    }

    /// F26 test seam (5.13 "Test seam"): builds an [`IconProviderFactory`]
    /// for [`IconCache::set_drive_provider`]/`get` whose every call returns a
    /// fresh [`FakeIconProvider`], all sharing one image map and one call
    /// log, so a test can tell drive lookups apart from file ones (and one
    /// drive's lookups from another's) by what ends up in that one log.
    pub(crate) struct FakeDriveFactory;

    /// [`FakeDriveFactory::build`]'s return type: the factory itself; the
    /// shared call log; a counter of how many times the factory was called;
    /// and the gate a gated key's lookup waits on.
    pub(crate) type DriveFactoryHandles = (
        IconProviderFactory,
        Arc<Mutex<Vec<IconKey>>>,
        Arc<AtomicUsize>,
        Arc<(Mutex<bool>, Condvar)>,
    );

    impl FakeDriveFactory {
        /// `images`/`gated_key` are exactly `FakeIconProvider::with_shared_log`'s
        /// own parameters, built fresh inside the factory on every call.
        /// Returns: the factory itself; the shared call log; a counter of how
        /// many times the factory was called (one per lookup, F26.4's "one
        /// thread per drive"); and, when `gated_key` is `Some`, the gate that
        /// key's lookup waits on until a test calls
        /// [`FakeDriveFactory::open_gate`] - every other key's lookup never
        /// touches the gate at all.
        pub(crate) fn build(
            images: HashMap<IconKey, IconImage>,
            gated_key: Option<IconKey>,
        ) -> DriveFactoryHandles {
            let calls = Arc::new(Mutex::new(Vec::new()));
            let factory_calls = Arc::new(AtomicUsize::new(0));
            let gate = Arc::new((Mutex::new(false), Condvar::new()));

            let calls_for_make = calls.clone();
            let factory_calls_for_make = factory_calls.clone();
            let gate_for_make = gate.clone();
            let make: IconProviderFactory = Arc::new(move || {
                factory_calls_for_make.fetch_add(1, Ordering::SeqCst);
                Box::new(FakeIconProvider::with_shared_log(
                    images.clone(),
                    calls_for_make.clone(),
                    gated_key.clone(),
                    Some(gate_for_make.clone()),
                )) as Box<dyn IconProvider>
            });

            (make, calls, factory_calls, gate)
        }

        /// Opens `gate` (returned by [`FakeDriveFactory::build`]), releasing
        /// its gated key's lookup - any call already waiting, and any later
        /// one too, the same "sticky, one-time open" rule as
        /// [`FakeIconProvider::blocking`].
        pub(crate) fn open_gate(gate: &Arc<(Mutex<bool>, Condvar)>) {
            let (is_open, condvar) = &**gate;
            *is_open.lock().expect("gate") = true;
            condvar.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::test_support::{FakeDriveFactory, FakeIconProvider};
    use super::*;

    /// Runs `ctx.poll` on `cache` until `!cache.waiting()`, or panics once
    /// `deadline` has passed - the 5.12 "Test seam" approach ("never sleep a
    /// fixed time").
    fn wait_until_ready(cache: &mut IconCache, ctx: &egui::Context, deadline: Duration) {
        let start = Instant::now();
        while cache.waiting() {
            if start.elapsed() > deadline {
                panic!("icon cache did not answer within {deadline:?}");
            }
            cache.poll(ctx);
            std::thread::yield_now();
        }
    }

    /// Runs `ctx.poll` on `cache` until `pred` is true, or panics once
    /// `deadline` has passed - like `wait_until_ready`, but for a condition
    /// narrower than "nothing at all is pending" (F26's tests need to assert
    /// on one key's answer while another key is still deliberately held up).
    fn wait_until(
        cache: &mut IconCache,
        ctx: &egui::Context,
        deadline: Duration,
        mut pred: impl FnMut(&mut IconCache) -> bool,
    ) {
        let start = Instant::now();
        loop {
            cache.poll(ctx);
            if pred(cache) {
                return;
            }
            if start.elapsed() > deadline {
                panic!("condition not met within {deadline:?}");
            }
            std::thread::yield_now();
        }
    }

    #[test]
    fn disabled_never_spawns_a_thread_or_calls_a_provider() {
        let mut cache = IconCache::disabled();
        assert!(!cache.shows_icons());
        // `get` must not even try: no texture, and no pending request either
        // (nothing to poll for, ever).
        assert_eq!(cache.get(&IconKey::Folder), None);
        assert!(!cache.waiting());
        let ctx = egui::Context::default();
        cache.poll(&ctx); // must be a harmless no-op with no receiver at all.
        assert_eq!(cache.get(&IconKey::Folder), None);
    }

    /// A provider whose `shows_icons` is `false` (not `FakeIconProvider`,
    /// which is always "on") makes `new` behave exactly like `disabled()`,
    /// per F25.7/5.12 ("`disabled()` when `!shows_icons()`") - and never even
    /// calls `icon` once.
    #[test]
    fn new_with_a_provider_that_shows_no_icons_is_disabled_and_never_called() {
        struct OffProvider {
            called: std::sync::Arc<std::sync::Mutex<bool>>,
        }
        impl IconProvider for OffProvider {
            fn icon(&mut self, _key: &IconKey, _px: u32) -> Option<IconImage> {
                *self.called.lock().expect("called") = true;
                None
            }
            fn shows_icons(&self) -> bool {
                false
            }
        }
        let called = std::sync::Arc::new(std::sync::Mutex::new(false));
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(
            Box::new(OffProvider {
                called: called.clone(),
            }),
            &ctx,
        );
        assert!(!cache.shows_icons());
        assert_eq!(cache.get(&IconKey::Folder), None);
        // Give a real (if misbehaving) thread every chance to run.
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            !*called.lock().expect("called"),
            "icon() must never be called"
        );
    }

    #[test]
    fn a_key_is_sent_to_the_thread_at_most_once_even_asked_for_on_many_frames() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([10, 20, 30]));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        // Ask for the same key many times before the thread could possibly
        // have answered (no `poll` in between).
        for _ in 0..50 {
            assert_eq!(cache.get(&IconKey::Folder), None);
        }
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(calls.lock().expect("calls").as_slice(), [IconKey::Folder]);

        // And it stays answered - re-asking after the answer arrived must not
        // call the provider again either.
        for _ in 0..50 {
            assert!(cache.get(&IconKey::Folder).is_some());
        }
        assert_eq!(calls.lock().expect("calls").len(), 1);
    }

    #[test]
    fn an_invalid_image_counts_as_no_icon_and_is_cached_as_such() {
        let mut images = HashMap::new();
        // 0x0: fails `IconImage::is_valid` (T83).
        images.insert(
            IconKey::File("bad".to_string()),
            IconImage {
                width: 0,
                height: 0,
                rgba: Vec::new(),
            },
        );
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        let key = IconKey::File("bad".to_string());
        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(cache.get(&key), None, "an invalid image is no icon at all");
        // Still answered only once - an invalid image is cached as "no
        // icon", not retried.
        assert_eq!(calls.lock().expect("calls").as_slice(), [key]);
    }

    #[test]
    fn get_returns_none_for_a_provider_that_has_no_answer_for_the_key() {
        let (provider, calls) = FakeIconProvider::empty();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        let key = IconKey::File("mp4".to_string());
        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(cache.get(&key), None);
        assert_eq!(calls.lock().expect("calls").as_slice(), [key]);
    }

    #[test]
    fn waiting_is_true_only_while_a_request_is_unanswered() {
        let mut images = HashMap::new();
        images.insert(IconKey::Parent, FakeIconProvider::solid_color([1, 2, 3]));
        let (provider, _calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        assert!(!cache.waiting(), "nothing requested yet");
        let _ = cache.get(&IconKey::Parent);
        assert!(cache.waiting(), "a request is now pending");
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(!cache.waiting(), "the answer has arrived");
    }

    /// 5.12's blocking test seam: while a provider is blocked, `get` still
    /// never blocks the caller, and `waiting()` stays `true` until released.
    #[test]
    fn a_blocking_provider_never_blocks_the_caller_and_answers_once_released() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([9, 9, 9]));
        let (provider, calls, release) = FakeIconProvider::blocking(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        let start = Instant::now();
        assert_eq!(cache.get(&IconKey::Folder), None);
        assert!(
            start.elapsed() < Duration::from_millis(500),
            "get() must never block on the provider"
        );
        // A few frames' worth of polling while still blocked: no answer yet.
        for _ in 0..5 {
            cache.poll(&ctx);
            assert!(cache.waiting());
            assert_eq!(cache.get(&IconKey::Folder), None);
        }
        assert!(calls.lock().expect("calls").is_empty());

        release.send(()).expect("release");
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&IconKey::Folder).is_some());

        // A second, distinct key: the channel is FIFO, so by the time *its*
        // answer has arrived, the thread must already have processed (and so
        // the fake must already have recorded) every request queued ahead of
        // it - including any duplicate `Folder` request the polling above
        // might have (wrongly) sent while still blocked. This makes the next
        // assertion deterministic rather than a timing race with
        // `wait_until_ready` returning as soon as the *first* answer (ie.
        // `Folder`'s) arrives.
        assert_eq!(cache.get(&IconKey::Parent), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));

        // Still asked exactly once for `Folder`, then once for `Parent` -
        // every `poll`/`get` while still blocked, above, must not have
        // resent the request.
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder, IconKey::Parent]
        );
    }

    // --- F25.11/T88 (ux-review Finding 15): display-scale changes ------

    /// Sets the ROOT viewport's `native_pixels_per_point` for the next pass
    /// (code-review MINOR finding: `IconCache` reacts to this, not
    /// `ctx.pixels_per_point()`, which also moves with egui's own
    /// Ctrl+Plus/Minus/0 zoom - see `zoom_alone_never_triggers_a_rescan`
    /// below). The same `raw_input.viewports.insert(ViewportId::ROOT, ..)`
    /// pattern `ui/mod.rs`'s own `frame_with_viewport_info` test helper uses.
    fn set_native_scale(ctx: &egui::Context, native_pixels_per_point: Option<f32>) {
        let mut raw_input = egui::RawInput::default();
        raw_input.viewports.insert(
            egui::ViewportId::ROOT,
            egui::ViewportInfo {
                native_pixels_per_point,
                ..Default::default()
            },
        );
        // `FullOutput::textures_delta` panics on drop if left unapplied
        // (epaint's own debug check) - this pass paints nothing, but any
        // texture this cache already loaded still shows up as a pending
        // delta, so it must be cleared rather than just dropped.
        let mut warmup = ctx.run_ui(raw_input, |_ui| {});
        warmup.textures_delta.clear();
        assert_eq!(
            ctx.native_pixels_per_point(),
            native_pixels_per_point,
            "sanity: the new native scale should already be in effect"
        );
    }

    /// The core Finding 15 regression, as redesigned for the MAJOR review
    /// findings: once a key is answered and cached, a later
    /// `native_pixels_per_point()` change must make the next `get` start a
    /// fresh lookup - but, unlike the old (buggy) "clear everything at once"
    /// design, the *old* texture must go on being returned, with no blank
    /// gap, until the fresh answer actually arrives.
    #[test]
    fn get_re_requests_a_cached_texture_and_keeps_showing_the_old_one_until_the_new_one_arrives() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([11, 22, 33]));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        let old_id = cache.get(&IconKey::Folder).expect("answered at scale 1.0");
        assert_eq!(calls.lock().expect("calls").as_slice(), [IconKey::Folder]);

        set_native_scale(&ctx, Some(2.0));
        cache.poll(&ctx);

        // The old texture is still returned - no blank slot - even though a
        // fresh lookup has now started for the new scale (ux-review Finding
        // 15's "minor", no-flash point).
        assert_eq!(
            cache.get(&IconKey::Folder),
            Some(old_id),
            "the old texture must keep showing until the new one is ready"
        );
        assert!(cache.waiting(), "a fresh lookup must have started");
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        let new_id = cache
            .get(&IconKey::Folder)
            .expect("answered again at scale 2.0");
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder, IconKey::Folder],
            "the scale change must have re-asked the provider for the same key"
        );
        // Once the new answer is in, the old one is gone (no leak, F25.11).
        assert_ne!(old_id, new_id, "sanity: a different texture was loaded");
        for _ in 0..20 {
            cache.poll(&ctx);
            assert_eq!(cache.get(&IconKey::Folder), Some(new_id));
        }
    }

    /// Same regression, for a key the provider has no icon for at all
    /// (F25.5's cached "no icon" answer): it must be re-asked too, not just
    /// a successfully-answered one.
    #[test]
    fn get_re_requests_a_cached_no_icon_answer_when_the_native_scale_changes() {
        let (provider, calls) = FakeIconProvider::empty();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        let key = IconKey::File("mp4".to_string());
        cache.poll(&ctx);
        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(cache.get(&key), None);
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            std::slice::from_ref(&key)
        );

        set_native_scale(&ctx, Some(1.5));
        cache.poll(&ctx);
        assert_eq!(
            cache.get(&key),
            None,
            "still no icon, but this must be a fresh lookup, not just the old cached answer"
        );
        // `waiting()` becoming true here, then false once more below, is
        // exactly what proves a fresh lookup actually ran rather than the
        // old cached `None` simply still being there.
        assert!(cache.waiting(), "the key must have been re-armed");
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(cache.get(&key), None);
        assert_eq!(calls.lock().expect("calls").as_slice(), [key.clone(), key]);
    }

    /// A drive key's answered texture (F26) must be re-asked by a native
    /// scale change exactly as a file/folder one is.
    #[test]
    fn get_re_requests_a_cached_drive_texture_when_the_native_scale_changes() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        let key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(key.clone(), FakeIconProvider::solid_color([44, 55, 66]));
        let (make, _calls, factory_calls, _gate) = FakeDriveFactory::build(images, None);
        cache.set_drive_provider(make);
        let after_probe = factory_calls.load(Ordering::SeqCst);

        cache.poll(&ctx);
        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        let old_id = cache.get(&key).expect("answered at scale 1.0");
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 1);

        set_native_scale(&ctx, Some(1.5));
        cache.poll(&ctx);
        assert_eq!(
            cache.get(&key),
            Some(old_id),
            "the old drive texture must keep showing while the new lookup runs"
        );
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&key).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 2,
            "the scale change must have re-asked the drive factory for the same key"
        );
    }

    /// Regression guard the other way: `poll` running many times (as it does
    /// every real frame) at an *unchanged* native scale must not re-request
    /// anything - otherwise every one of this module's other tests, which
    /// all poll in a loop, would themselves be hiding this bug by re-asking
    /// so fast it looks like a cache hit. This pins "no change, no
    /// re-request" directly: the same key asked across 50 polls at a steady
    /// scale is still answered from just the one original call.
    #[test]
    fn poll_at_an_unchanged_native_scale_never_re_requests() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([5, 6, 7]));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&IconKey::Folder).is_some());

        for _ in 0..50 {
            cache.poll(&ctx);
            assert!(cache.get(&IconKey::Folder).is_some());
        }
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder],
            "an unchanged native scale must never re-ask an already-answered key"
        );
    }

    /// Code-review MINOR finding: egui's own zoom (Ctrl+Plus/Minus/0, never
    /// disabled in this app) changes `ctx.pixels_per_point()` without
    /// touching `ctx.native_pixels_per_point()` at all. `IconCache` must
    /// watch the latter, not the former, or every zoom keystroke would
    /// re-fetch every icon for no benefit (the OS bitmap size is tied to the
    /// native/system DPI, not egui's zoom).
    #[test]
    fn zoom_alone_never_triggers_a_rescan() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([8, 8, 8]));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&IconKey::Folder).is_some());

        // Zooms egui itself, not the native/OS scale: `pixels_per_point()`
        // changes, `native_pixels_per_point()` does not. `set_native_scale`
        // is used for the warmup pass too (passing the *same* `Some(1.0)`
        // again), rather than a bare default `RawInput`, because a backend
        // reports its native scale every single frame - a real one would
        // never suddenly stop doing so just because the user zoomed.
        ctx.set_pixels_per_point(2.0);
        set_native_scale(&ctx, Some(1.0));
        assert_eq!(ctx.pixels_per_point(), 2.0, "sanity: egui's own zoom moved");

        for _ in 0..20 {
            cache.poll(&ctx);
            assert!(cache.get(&IconKey::Folder).is_some());
        }
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder],
            "egui's own zoom must never re-ask an already-answered key"
        );
    }

    /// A cache whose backend never reports `native_pixels_per_point()` at
    /// all (`None` forever, e.g. a backend that does not set it) must behave
    /// exactly as before T88: the scale-change check is skipped entirely,
    /// never clearing or re-requesting anything on its own.
    #[test]
    fn a_backend_that_never_reports_native_scale_never_triggers_a_rescan() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([3, 1, 4]));
        let (provider, calls) = FakeIconProvider::with_images(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        for _ in 0..20 {
            cache.poll(&ctx);
            let _ = cache.get(&IconKey::Folder);
        }
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        for _ in 0..20 {
            cache.poll(&ctx);
            assert!(cache.get(&IconKey::Folder).is_some());
        }
        assert_eq!(calls.lock().expect("calls").as_slice(), [IconKey::Folder]);
    }

    /// MAJOR review finding: an answer already in flight when the native
    /// scale changes is discarded once it arrives rather than served, and
    /// the key still ends up answered (by a second, fresh lookup) rather
    /// than stuck forever. Uses `FakeIconProvider::blocking` to hold the
    /// first (pre-scale-change) answer back until after the scale has
    /// already changed, then releases it and checks both of those things.
    ///
    /// Note what this test does *not* prove: the key here has no earlier
    /// cached texture, so the `px` tag `poll` stores alongside each texture
    /// would, on its own, already force a second fetch once the discarded
    /// answer's `px` fails to match the new scale - `calls` reaching 2 does
    /// not depend on `stale` existing (removing `stale` entirely still
    /// passes this test). What `stale` actually guards against - a late
    /// answer overwriting a texture that is already current, when the scale
    /// has oscillated back to a size it had already settled on - is covered
    /// by `an_oscillating_scale_change_does_not_let_a_late_answer_overwrite_the_current_texture`
    /// below.
    #[test]
    fn a_stale_in_flight_answer_from_before_a_scale_change_is_discarded_not_stored() {
        let mut images = HashMap::new();
        images.insert(IconKey::Folder, FakeIconProvider::solid_color([1, 2, 3]));
        let (provider, calls, release) = FakeIconProvider::blocking(images);
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        // Starts the lookup; the fake blocks on `release` before answering
        // (and before even recording the call), so nothing has arrived yet.
        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), None);
        assert!(cache.waiting());

        // The scale changes while that lookup is still blocked: `Folder`'s
        // in-flight (old-scale) answer is now marked stale.
        set_native_scale(&ctx, Some(2.0));
        cache.poll(&ctx);
        assert_eq!(
            cache.get(&IconKey::Folder),
            None,
            "no answer yet at either scale"
        );
        // Asking again, while the stale lookup is still outstanding, must
        // not start a second one for the same key.
        assert_eq!(cache.get(&IconKey::Folder), None);

        // Release the fake: its first call (queued before the scale change)
        // now answers `Folder` at the *old* scale. `poll` discards it
        // rather than storing it, which frees the key for a fresh lookup -
        // `get` is called every iteration below so that fresh lookup
        // actually gets sent as soon as the key is free again. (As the
        // function doc above notes, a second call would happen here either
        // way, `stale` or not, since there is no earlier cached texture for
        // the discard to protect - this loop only proves the key does not
        // get stuck, not that `stale` itself did anything.)
        release.send(()).expect("release");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cache.poll(&ctx);
            let _ = cache.get(&IconKey::Folder);
            if calls.lock().expect("calls").len() >= 2 {
                break;
            }
            if Instant::now() > deadline {
                panic!("the key was never re-requested after its stale answer was discarded");
            }
            std::thread::yield_now();
        }
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(
            cache.get(&IconKey::Folder).is_some(),
            "the key must end up answered by the fresh (second) lookup, not stuck forever"
        );
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder, IconKey::Folder],
            "exactly two calls: the discarded stale one, then the fresh one - never more"
        );
    }

    /// The actual, narrower race `stale` exists to prevent (code-review
    /// MINOR finding, second round): not "a wrong-size answer could
    /// otherwise be accepted as valid" - the `px` tag `poll` stores
    /// alongside each texture already rules that out on its own - but a
    /// *late* answer from a scale the cache has since moved away from, and
    /// back to, overwriting a texture that is already correct and current.
    ///
    /// Scale B -> A -> B, all before A's in-flight answer arrives: by the
    /// second switch back to B, `textures[Folder]` already holds a texture
    /// fetched at B, so `get` is already up to date and starts no third
    /// lookup. Releasing A's now-stale answer must not disturb any of
    /// that: the cached texture (and its id) must stay exactly as it was,
    /// and no third provider call must ever be made.
    #[test]
    fn an_oscillating_scale_change_does_not_let_a_late_answer_overwrite_the_current_texture() {
        // A hand-rolled fake (rather than `FakeIconProvider::blocking`,
        // which blocks only its very first call): this test needs the
        // *first* call (scale B's) to answer at once, so there is already a
        // cached texture by the time scale A's lookup - the *second* call -
        // starts and blocks.
        struct BlockSecondCall {
            calls: std::sync::Arc<std::sync::Mutex<Vec<IconKey>>>,
            count: AtomicUsize,
            unblock_second: std::sync::Mutex<Option<std::sync::mpsc::Receiver<()>>>,
        }
        impl IconProvider for BlockSecondCall {
            fn icon(&mut self, key: &IconKey, _px: u32) -> Option<IconImage> {
                if self.count.fetch_add(1, Ordering::SeqCst) == 1 {
                    if let Some(rx) = self.unblock_second.lock().expect("unblock").take() {
                        let _ = rx.recv();
                    }
                }
                self.calls.lock().expect("calls").push(key.clone());
                Some(FakeIconProvider::solid_color([9, 9, 9]))
            }
        }

        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let provider = BlockSecondCall {
            calls: calls.clone(),
            count: AtomicUsize::new(0),
            unblock_second: std::sync::Mutex::new(Some(release_rx)),
        };
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(Box::new(provider), &ctx);

        // Scale B = 1.0: the first (unblocked) call answers `Folder`, and
        // it is cached, tagged with B's own `px`.
        set_native_scale(&ctx, Some(1.0));
        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        let b_id = cache.get(&IconKey::Folder).expect("answered at scale B");
        assert_eq!(calls.lock().expect("calls").as_slice(), [IconKey::Folder]);

        // Scale changes to A = 2.0: `get` sees the cached texture's `px` no
        // longer matches and starts a second lookup - the one that blocks.
        set_native_scale(&ctx, Some(2.0));
        cache.poll(&ctx);
        assert_eq!(
            cache.get(&IconKey::Folder),
            Some(b_id),
            "B's texture keeps showing while A's lookup is in flight"
        );
        assert!(cache.waiting(), "A's lookup must still be outstanding");

        // Back to B, before A's answer has arrived: `textures[Folder]` is
        // already current for B again, so `get` must not start a third
        // lookup for it.
        set_native_scale(&ctx, Some(1.0));
        cache.poll(&ctx);
        assert_eq!(cache.get(&IconKey::Folder), Some(b_id));

        // Release A's answer: `poll` must discard it as stale rather than
        // store it.
        release_tx.send(()).expect("release");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            cache.poll(&ctx);
            if calls.lock().expect("calls").len() >= 2 {
                break;
            }
            if Instant::now() > deadline {
                panic!("A's blocked answer never arrived");
            }
            std::thread::yield_now();
        }
        // A few more frames, to give a wrongly-stored (or wrongly
        // re-fetched) answer every chance to show up.
        for _ in 0..20 {
            cache.poll(&ctx);
            assert_eq!(
                cache.get(&IconKey::Folder),
                Some(b_id),
                "the cached B texture must be unchanged by A's late, stale answer"
            );
        }
        assert_eq!(
            calls.lock().expect("calls").as_slice(),
            [IconKey::Folder, IconKey::Folder],
            "exactly two calls ever: B's original fetch and A's now-stale one - never a third"
        );
    }

    /// Drive-thread-leak regression tied to the MAJOR review finding: a
    /// drive lookup that never returns must not get a second thread spawned
    /// for the same key just because the display scale changes meanwhile -
    /// the pre-review design cleared `requested` outright on every scale
    /// change, which re-armed a hung lookup and would spawn a fresh thread,
    /// forever blocked on the same stuck state, every single time the scale
    /// changed.
    #[test]
    fn a_hung_drive_lookup_is_not_re_spawned_by_a_scale_change() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);
        set_native_scale(&ctx, Some(1.0));

        let key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(key.clone(), FakeIconProvider::solid_color([9, 9, 9]));
        // `key` is the gated key, and its gate is never opened in this test
        // - its lookup "hangs" forever, on purpose.
        let (make, _calls, factory_calls, _gate) =
            FakeDriveFactory::build(images, Some(key.clone()));
        cache.set_drive_provider(make);
        let after_probe = factory_calls.load(Ordering::SeqCst);

        cache.poll(&ctx);
        assert_eq!(cache.get(&key), None);
        // Wait (deadline, not a fixed sleep) for the gated lookup's own
        // thread to actually call `make()` - the same pattern
        // `a_drive_key_asked_across_many_frames_starts_exactly_one_lookup`
        // uses - before relying on `factory_calls` below.
        let deadline = Instant::now() + Duration::from_secs(5);
        while factory_calls.load(Ordering::SeqCst) == after_probe {
            if Instant::now() > deadline {
                panic!("the gated lookup's thread never called make()");
            }
            std::thread::yield_now();
        }
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 1);

        // Several scale changes, each followed by polling and re-asking,
        // while the one lookup above is still (and stays) hung: not one of
        // them must spawn a second thread for the same key.
        for scale in [2.0, 1.0, 1.5, 3.0] {
            set_native_scale(&ctx, Some(scale));
            for _ in 0..10 {
                cache.poll(&ctx);
                assert_eq!(cache.get(&key), None);
            }
            assert_eq!(
                factory_calls.load(Ordering::SeqCst),
                after_probe + 1,
                "a scale change must never spawn a second thread for a still-pending drive key"
            );
        }
        assert!(cache.waiting(), "the hung lookup is still outstanding");
    }

    // --- F26 (T91): drive lookups --------------------------------------

    #[test]
    fn disabled_cache_set_drive_provider_is_a_no_op() {
        let mut cache = IconCache::disabled();
        let factory_calls = Arc::new(AtomicUsize::new(0));
        let fc = factory_calls.clone();
        let make: IconProviderFactory = Arc::new(move || {
            fc.fetch_add(1, Ordering::SeqCst);
            Box::new(FakeIconProvider::empty().0) as Box<dyn IconProvider>
        });

        cache.set_drive_provider(make);
        assert!(!cache.shows_drive_icons());
        assert_eq!(cache.get(&IconKey::Drive("C:\\".to_string())), None);
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            0,
            "the factory must never be called on a disabled cache, not even the probe"
        );
    }

    #[test]
    fn enabled_cache_with_a_drive_factory_that_shows_no_icons_stays_off() {
        struct OffProvider {
            icon_calls: Arc<AtomicUsize>,
        }
        impl IconProvider for OffProvider {
            fn icon(&mut self, _key: &IconKey, _px: u32) -> Option<IconImage> {
                self.icon_calls.fetch_add(1, Ordering::SeqCst);
                None
            }
            fn shows_icons(&self) -> bool {
                false
            }
        }

        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let factory_calls = Arc::new(AtomicUsize::new(0));
        let icon_calls = Arc::new(AtomicUsize::new(0));
        let fc = factory_calls.clone();
        let ic = icon_calls.clone();
        let make: IconProviderFactory = Arc::new(move || {
            fc.fetch_add(1, Ordering::SeqCst);
            Box::new(OffProvider {
                icon_calls: ic.clone(),
            }) as Box<dyn IconProvider>
        });

        cache.set_drive_provider(make);
        assert!(!cache.shows_drive_icons());
        assert_eq!(cache.get(&IconKey::Drive("C:\\".to_string())), None);
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            1,
            "exactly the one-off probe call"
        );
        assert_eq!(
            icon_calls.load(Ordering::SeqCst),
            0,
            "icon() must never be called"
        );
    }

    #[test]
    fn a_drive_key_asked_across_many_frames_starts_exactly_one_lookup() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(key.clone(), FakeIconProvider::solid_color([10, 20, 30]));
        // `key` is the gated key, so its lookup blocks until the test opens
        // the gate below - this holds the lookup open across all 50 frames,
        // so a duplicate spawn (which `get` would otherwise race to observe)
        // is caught for certain, not just "probably".
        let (make, _calls, factory_calls, gate) =
            FakeDriveFactory::build(images, Some(key.clone()));
        cache.set_drive_provider(make);
        assert!(cache.shows_drive_icons());
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);
        assert_eq!(after_probe, 1);

        // Starts the gated lookup; its thread is spawned off this call, so
        // wait (with a deadline, not a fixed sleep) for its own `make()` call
        // to land before asserting no *second* one ever does.
        assert_eq!(cache.get(&key), None);
        let deadline = Instant::now() + Duration::from_secs(5);
        while factory_calls.load(Ordering::SeqCst) == after_probe {
            if Instant::now() > deadline {
                panic!("the gated lookup's thread never called make()");
            }
            std::thread::yield_now();
        }

        for _ in 0..50 {
            cache.poll(&ctx);
            assert_eq!(cache.get(&key), None);
            assert_eq!(
                factory_calls.load(Ordering::SeqCst),
                after_probe + 1,
                "asking again while the lookup is still pending must not start a second one"
            );
        }

        FakeDriveFactory::open_gate(&gate);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 1);

        for _ in 0..50 {
            assert!(cache.get(&key).is_some());
        }
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 1,
            "re-asking after the answer arrived must not start a new lookup"
        );
    }

    #[test]
    fn drive_and_file_lookups_never_cross_providers() {
        let ctx = egui::Context::default();

        let file_key = IconKey::File("txt".to_string());
        let mut file_images = HashMap::new();
        file_images.insert(file_key.clone(), FakeIconProvider::solid_color([1, 1, 1]));
        let (file_provider, file_calls) = FakeIconProvider::with_images(file_images);
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let drive_key = IconKey::Drive("C:\\".to_string());
        let mut drive_images = HashMap::new();
        drive_images.insert(drive_key.clone(), FakeIconProvider::solid_color([2, 2, 2]));
        let (make, drive_calls, _factory_calls, _gate) =
            FakeDriveFactory::build(drive_images, None);
        cache.set_drive_provider(make);

        assert_eq!(cache.get(&file_key), None);
        assert_eq!(cache.get(&drive_key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));

        assert_eq!(
            file_calls.lock().expect("calls").as_slice(),
            [file_key],
            "the drive key must never reach the file provider"
        );
        assert_eq!(
            drive_calls.lock().expect("calls").as_slice(),
            [drive_key],
            "the file key must never reach the drive factory's providers"
        );
    }

    #[test]
    fn a_blocked_drive_lookup_never_holds_up_other_drives_or_files() {
        let ctx = egui::Context::default();

        let file_key = IconKey::File("txt".to_string());
        let mut file_images = HashMap::new();
        file_images.insert(file_key.clone(), FakeIconProvider::solid_color([9, 9, 9]));
        let (file_provider, _file_calls) = FakeIconProvider::with_images(file_images);
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let c_key = IconKey::Drive("C:\\".to_string());
        let d_key = IconKey::Drive("D:\\".to_string());
        let e_key = IconKey::Drive("E:\\".to_string());
        let mut drive_images = HashMap::new();
        drive_images.insert(c_key.clone(), FakeIconProvider::solid_color([1, 0, 0]));
        drive_images.insert(d_key.clone(), FakeIconProvider::solid_color([0, 1, 0]));
        drive_images.insert(e_key.clone(), FakeIconProvider::solid_color([0, 0, 1]));
        let (make, _calls, _factory_calls, gate) =
            FakeDriveFactory::build(drive_images, Some(d_key.clone()));
        cache.set_drive_provider(make);

        assert_eq!(cache.get(&c_key), None);
        assert_eq!(cache.get(&d_key), None);
        assert_eq!(cache.get(&e_key), None);
        assert_eq!(cache.get(&file_key), None);

        let deadline = Duration::from_secs(5);
        wait_until(&mut cache, &ctx, deadline, |c| {
            c.get(&c_key).is_some() && c.get(&e_key).is_some() && c.get(&file_key).is_some()
        });
        assert_eq!(cache.get(&d_key), None, "D: must still be pending");
        assert!(cache.waiting(), "D:'s lookup is still outstanding");

        FakeDriveFactory::open_gate(&gate);
        wait_until(&mut cache, &ctx, deadline, |c| c.get(&d_key).is_some());
        assert!(!cache.waiting());
    }

    #[test]
    fn retain_drives_forgets_an_answered_drive_not_in_the_list() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let e_key = IconKey::Drive("E:\\".to_string());
        let mut images = HashMap::new();
        images.insert(e_key.clone(), FakeIconProvider::solid_color([5, 5, 5]));
        let (make, _calls, factory_calls, _gate) = FakeDriveFactory::build(images, None);
        cache.set_drive_provider(make);
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);

        assert_eq!(cache.get(&e_key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&e_key).is_some());
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 1);

        // `E:` is no longer in the freshly read list.
        cache.retain_drives(&[PathBuf::from(r"C:\")]);
        assert_eq!(
            cache.get(&e_key),
            None,
            "forgotten: the next get starts a fresh lookup, not a cache hit"
        );
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&e_key).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 2,
            "asked again after being forgotten"
        );
    }

    #[test]
    fn retain_drives_never_touches_folder_or_file_keys() {
        let ctx = egui::Context::default();
        let folder_key = IconKey::Folder;
        let file_key = IconKey::File("txt".to_string());
        let mut file_images = HashMap::new();
        file_images.insert(folder_key.clone(), FakeIconProvider::solid_color([1, 2, 3]));
        file_images.insert(file_key.clone(), FakeIconProvider::solid_color([4, 5, 6]));
        let (file_provider, file_calls) = FakeIconProvider::with_images(file_images);
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        assert_eq!(cache.get(&folder_key), None);
        assert_eq!(cache.get(&file_key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&folder_key).is_some());
        assert!(cache.get(&file_key).is_some());

        cache.retain_drives(&[]); // no drives at all - only `Drive` keys are affected

        assert!(cache.get(&folder_key).is_some());
        assert!(cache.get(&file_key).is_some());
        assert_eq!(
            file_calls.lock().expect("calls").len(),
            2,
            "neither key was asked again"
        );
    }

    #[test]
    fn retain_drives_keeps_a_pending_lookup_and_its_late_answer_is_still_stored() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let d_key = IconKey::Drive("D:\\".to_string());
        let mut images = HashMap::new();
        images.insert(d_key.clone(), FakeIconProvider::solid_color([7, 7, 7]));
        let (make, _calls, _factory_calls, gate) =
            FakeDriveFactory::build(images, Some(d_key.clone()));
        cache.set_drive_provider(make);

        assert_eq!(cache.get(&d_key), None); // starts the (gated) lookup

        // `D:` is not in the freshly read list, but its lookup is still
        // pending - it must not be cancelled.
        cache.retain_drives(&[PathBuf::from(r"C:\")]);
        assert_eq!(cache.get(&d_key), None, "still pending, not re-asked");
        assert!(cache.waiting());

        FakeDriveFactory::open_gate(&gate);
        wait_until(&mut cache, &ctx, Duration::from_secs(5), |c| {
            c.get(&d_key).is_some()
        });
        assert!(
            cache.get(&d_key).is_some(),
            "the late answer is still stored"
        );
    }

    #[test]
    fn retain_drives_with_the_same_list_forgets_nothing() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let c_key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(c_key.clone(), FakeIconProvider::solid_color([8, 8, 8]));
        let (make, _calls, factory_calls, _gate) = FakeDriveFactory::build(images, None);
        cache.set_drive_provider(make);
        // `set_drive_provider` itself already made one (one-off probe) call.
        let after_probe = factory_calls.load(Ordering::SeqCst);

        let drives = vec![PathBuf::from(r"C:\")];
        assert_eq!(cache.get(&c_key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&c_key).is_some());
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 1);

        cache.retain_drives(&drives);
        cache.retain_drives(&drives); // twice, for good measure
        assert!(cache.get(&c_key).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 1,
            "no re-ask: nothing was forgotten"
        );
    }

    /// Gap found during T91 review: `retain_drives` with an *empty* list (a
    /// plausible real scenario - every drive briefly missing from a fresh
    /// read, e.g. between enumerations) must forget every answered `Drive`
    /// key, not just the ones that happen to be named in a shorter list, and
    /// must not panic.
    #[test]
    fn retain_drives_with_an_empty_list_forgets_every_answered_drive() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let c_key = IconKey::Drive("C:\\".to_string());
        let d_key = IconKey::Drive("D:\\".to_string());
        let mut images = HashMap::new();
        images.insert(c_key.clone(), FakeIconProvider::solid_color([1, 1, 1]));
        images.insert(d_key.clone(), FakeIconProvider::solid_color([2, 2, 2]));
        let (make, _calls, factory_calls, _gate) = FakeDriveFactory::build(images, None);
        cache.set_drive_provider(make);
        let after_probe = factory_calls.load(Ordering::SeqCst);

        assert_eq!(cache.get(&c_key), None);
        assert_eq!(cache.get(&d_key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&c_key).is_some());
        assert!(cache.get(&d_key).is_some());
        assert_eq!(factory_calls.load(Ordering::SeqCst), after_probe + 2);

        // Every drive briefly gone from the list (no panic on an empty
        // slice).
        cache.retain_drives(&[]);

        assert_eq!(
            cache.get(&c_key),
            None,
            "C: must be forgotten by an empty retain list"
        );
        assert_eq!(
            cache.get(&d_key),
            None,
            "D: must be forgotten by an empty retain list"
        );
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&c_key).is_some());
        assert!(cache.get(&d_key).is_some());
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            after_probe + 4,
            "both drives were asked again after being forgotten"
        );
    }

    /// Gap found during T91 review: 5.13 only documents what
    /// `set_drive_provider` does the *first* time it successfully turns
    /// drive icons on; nothing says it is a no-op afterwards. The
    /// implementation re-probes and replaces `drive_make` on every call, so a
    /// second call whose provider also shows icons must swap in the new
    /// factory - future lookups use it, not the first one - and the
    /// first factory must never be asked for an actual icon (only its
    /// probe).
    #[test]
    fn set_drive_provider_called_again_replaces_the_stored_factory() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let key = IconKey::Drive("C:\\".to_string());
        let mut first_images = HashMap::new();
        first_images.insert(key.clone(), FakeIconProvider::solid_color([1, 0, 0]));
        let (first_make, first_calls, first_factory_calls, _first_gate) =
            FakeDriveFactory::build(first_images, None);
        cache.set_drive_provider(first_make);
        assert!(cache.shows_drive_icons());
        assert_eq!(
            first_factory_calls.load(Ordering::SeqCst),
            1,
            "only the first probe so far"
        );

        let mut second_images = HashMap::new();
        second_images.insert(key.clone(), FakeIconProvider::solid_color([0, 1, 0]));
        let (second_make, second_calls, second_factory_calls, _second_gate) =
            FakeDriveFactory::build(second_images, None);
        cache.set_drive_provider(second_make);
        assert!(cache.shows_drive_icons());
        assert_eq!(
            second_factory_calls.load(Ordering::SeqCst),
            1,
            "only the second probe so far"
        );

        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(cache.get(&key).is_some());

        assert!(
            first_calls.lock().expect("calls").is_empty(),
            "the first (replaced) factory's provider must never be asked for an actual icon"
        );
        assert_eq!(
            second_calls.lock().expect("calls").as_slice(),
            [key],
            "the second (current) factory answered the lookup"
        );
        assert_eq!(
            first_factory_calls.load(Ordering::SeqCst),
            1,
            "the first factory was never called again"
        );
        assert_eq!(
            second_factory_calls.load(Ordering::SeqCst),
            2,
            "the second factory: one probe, one real lookup"
        );
    }

    /// Gap found during T91 review: a *second* `set_drive_provider` call
    /// whose probe reports `shows_icons() == false` must not turn drive
    /// icons back off - 5.13 only documents turning them on, and the
    /// implementation only ever replaces `drive_make` inside the `if
    /// probe.shows_icons()` branch, so an unsuccessful later probe leaves the
    /// previously-installed (working) factory in place.
    #[test]
    fn set_drive_provider_called_again_with_a_failing_probe_keeps_the_previous_factory() {
        struct OffProvider;
        impl IconProvider for OffProvider {
            fn icon(&mut self, _key: &IconKey, _px: u32) -> Option<IconImage> {
                None
            }
            fn shows_icons(&self) -> bool {
                false
            }
        }

        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(key.clone(), FakeIconProvider::solid_color([5, 6, 7]));
        let (make, calls, factory_calls, _gate) = FakeDriveFactory::build(images, None);
        cache.set_drive_provider(make);
        assert!(cache.shows_drive_icons());

        let off_calls = Arc::new(AtomicUsize::new(0));
        let oc = off_calls.clone();
        let off_make: IconProviderFactory = Arc::new(move || {
            oc.fetch_add(1, Ordering::SeqCst);
            Box::new(OffProvider) as Box<dyn IconProvider>
        });
        cache.set_drive_provider(off_make);

        assert!(
            cache.shows_drive_icons(),
            "an unsuccessful later probe must not turn drive icons back off"
        );
        assert_eq!(off_calls.load(Ordering::SeqCst), 1, "just the one probe");

        assert_eq!(cache.get(&key), None);
        wait_until_ready(&mut cache, &ctx, Duration::from_secs(5));
        assert!(
            cache.get(&key).is_some(),
            "the previously-installed factory is still in effect"
        );
        assert_eq!(calls.lock().expect("calls").as_slice(), [key]);
        assert_eq!(
            factory_calls.load(Ordering::SeqCst),
            2,
            "the previous factory: one probe, one real lookup"
        );
    }

    /// Gap found during T91 review: if `set_icon_provider` replaces the
    /// whole cache (dropping the old `IconCache`, and so its `result_rx`)
    /// while one of its drive threads is still in flight, that thread's
    /// later `tx.send(..)` fails (the receiving end is gone). 5.13/F25.4
    /// already promise this is handled the same way as any other failed
    /// send - the key simply stays `requested` forever and its slot stays
    /// empty - so this must not panic or hang the test process. This proves
    /// it at the `IconCache` level; `ui::drive_icon_retain_tests` (added
    /// alongside this test) proves the same thing end-to-end through
    /// `CommanderApp::set_icon_provider`.
    #[test]
    fn a_drive_threads_failed_send_after_its_cache_is_dropped_does_not_panic_or_hang() {
        let ctx = egui::Context::default();
        let (file_provider, _file_calls) = FakeIconProvider::empty();
        let mut cache = IconCache::new(Box::new(file_provider), &ctx);

        let key = IconKey::Drive("C:\\".to_string());
        let mut images = HashMap::new();
        images.insert(key.clone(), FakeIconProvider::solid_color([3, 3, 3]));
        let (make, calls, _factory_calls, gate) =
            FakeDriveFactory::build(images, Some(key.clone()));
        cache.set_drive_provider(make);

        // Starts the gated lookup, then the whole cache (its `result_rx`,
        // the receiving half the drive thread's cloned `Sender` talks to) is
        // dropped while that lookup is still blocked on the gate.
        assert_eq!(cache.get(&key), None);
        drop(cache);

        // Release the gate now that nothing is listening any more; give the
        // thread every chance to run its (now-doomed) send, the same
        // "generous fixed wait" the disabled-provider test above already
        // uses for a background thread this module does not join.
        FakeDriveFactory::open_gate(&gate);
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.lock().expect("calls").is_empty() {
            if Instant::now() > deadline {
                panic!("the gated lookup's icon() call never happened");
            }
            std::thread::yield_now();
        }
        // `icon()` was called (and so returned, and so the thread reached
        // its `tx.send(..)` with no receiver left) without this test thread
        // ever observing a panic or a hang - the whole test completing at
        // all, deterministically, already demonstrates the graceful-failure
        // path this test targets.
        std::thread::sleep(Duration::from_millis(50));
    }
}
