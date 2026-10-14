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

/// The icon cache (5.12 "Cache and thread"): one answer per [`IconKey`] for
/// the whole run (F25.4 - "nothing is evicted during the run"), fetched on a
/// background thread so the UI thread never waits for the OS.
pub struct IconCache {
    /// `false` means icons are off (F25.7): no thread was ever started, and
    /// [`get`](Self::get) always returns `None` without asking anything.
    enabled: bool,
    /// Every key that has been answered, `None` for "no icon" (F25.5) -
    /// file-type keys are never cleared (F25.4); answered `Drive` keys can be
    /// forgotten by `retain_drives` (F26.5).
    textures: HashMap<IconKey, Option<egui::TextureHandle>>,
    /// Keys whose lookup was started (sent to the file thread, or given their
    /// own drive thread), so a key is never looked up twice (F25.4) even when
    /// it is asked for on many frames in a row before an answer arrives.
    requested: HashSet<IconKey>,
    /// `None` only for a disabled cache; a send that fails because the
    /// thread has ended is silently ignored and the key stays in
    /// `requested` (5.12: "If the send fails ..., the key stays in
    /// `requested`, and its slot stays empty").
    request_tx: Option<Sender<IconKey>>,
    /// `None` exactly when `request_tx` is (disabled, or never set up).
    result_rx: Option<Receiver<(IconKey, Option<IconImage>)>>,
    /// F26.4/5.13 "Cache": a clone of the result channel's `Sender`, so a
    /// per-drive thread (there is no single shared drive thread, unlike the
    /// file thread above) can also send its answer on the very same channel
    /// `poll` already drains. `None` for a disabled cache.
    drive_result_tx: Option<Sender<(IconKey, Option<IconImage>)>>,
    /// F26.4/5.13 "Cache": a clone of the `egui::Context` given to `new`, so
    /// a drive thread can call `ctx.request_repaint()` too, the same as the
    /// shared file thread does. `None` for a disabled cache.
    ctx: Option<egui::Context>,
    /// F26.9: set by `set_drive_provider` once it has confirmed (via one
    /// one-off probe call) that the installed drive provider shows icons at
    /// all - `None` on a disabled cache, and `None` until `set_drive_provider`
    /// succeeds.
    drive_make: Option<IconProviderFactory>,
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
            request_tx: None,
            result_rx: None,
            drive_result_tx: None,
            ctx: None,
            drive_make: None,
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
        let (request_tx, request_rx) = mpsc::channel::<IconKey>();
        let (result_tx, result_rx) = mpsc::channel::<(IconKey, Option<IconImage>)>();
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
            for key in request_rx {
                let image = provider.icon(&key).filter(IconImage::is_valid);
                if result_tx.send((key, image)).is_err() {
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
            request_tx: Some(request_tx),
            result_rx: Some(result_rx),
            drive_result_tx: Some(drive_result_tx),
            ctx: Some(ctx.clone()),
            drive_make: None,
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
    pub fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.result_rx else {
            return;
        };
        while let Ok((key, image)) = rx.try_recv() {
            let handle = image.map(|img| {
                ctx.load_texture(
                    format!("icon:{key:?}"),
                    egui::ColorImage::from_rgba_unmultiplied(
                        [img.width as usize, img.height as usize],
                        &img.rgba,
                    ),
                    egui::TextureOptions::LINEAR,
                )
            });
            self.requested.remove(&key);
            self.textures.insert(key, handle);
        }
    }

    /// Never blocks (F25.4, F26.4): a key that already has an answer returns
    /// its texture id (or `None`, when the key has no icon); an unknown key
    /// is sent off - at most once, ever, per key - and `None` is returned
    /// for this frame (and every frame until the answer arrives).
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
        if let Some(texture) = self.textures.get(key) {
            return texture.as_ref().map(|t| t.id());
        }
        if matches!(key, IconKey::Drive(_)) {
            if self.requested.insert(key.clone()) {
                self.spawn_drive_lookup(key.clone());
            }
            return None;
        }
        if self.requested.insert(key.clone()) {
            if let Some(tx) = &self.request_tx {
                let _ = tx.send(key.clone());
            }
        }
        None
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
    fn spawn_drive_lookup(&self, key: IconKey) {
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
                let img = p.icon(&key).filter(IconImage::is_valid);
                drop(p);
                if tx.send((key, img)).is_ok() {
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
        fn icon(&mut self, key: &IconKey) -> Option<IconImage> {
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
            fn icon(&mut self, _key: &IconKey) -> Option<IconImage> {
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
            fn icon(&mut self, _key: &IconKey) -> Option<IconImage> {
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
            fn icon(&mut self, _key: &IconKey) -> Option<IconImage> {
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
