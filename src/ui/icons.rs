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
use std::sync::mpsc::{self, Receiver, Sender};

use crate::icons::{IconImage, IconKey, IconProvider};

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
    /// never cleared during the run (F25.4).
    textures: HashMap<IconKey, Option<egui::TextureHandle>>,
    /// Keys sent to the thread whose answer hasn't arrived yet, so a key is
    /// never sent twice (F25.4) even when it is asked for on many frames in a
    /// row before the thread replies.
    requested: HashSet<IconKey>,
    /// `None` only for a disabled cache; a send that fails because the
    /// thread has ended is silently ignored and the key stays in
    /// `requested` (5.12: "If the send fails ..., the key stays in
    /// `requested`, and its slot stays empty").
    request_tx: Option<Sender<IconKey>>,
    /// `None` exactly when `request_tx` is (disabled, or never set up).
    result_rx: Option<Receiver<(IconKey, Option<IconImage>)>>,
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
        let ctx = ctx.clone();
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
                ctx.request_repaint();
            }
        });
        Self {
            enabled: true,
            textures: HashMap::new(),
            requested: HashSet::new(),
            request_tx: Some(request_tx),
            result_rx: Some(result_rx),
        }
    }

    /// Whether icons are on at all (F25.7) - `ui/panel_view.rs`'s Name cell
    /// draws no slot at all, exactly as before F25, when this is `false`.
    pub fn shows_icons(&self) -> bool {
        self.enabled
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

    /// Never blocks (F25.4): a key that already has an answer returns its
    /// texture id (or `None`, when the key has no icon); an unknown key is
    /// sent to the thread - at most once, ever, per key - and `None` is
    /// returned for this frame (and every frame until the answer arrives).
    pub fn get(&mut self, key: &IconKey) -> Option<egui::TextureId> {
        if !self.enabled {
            return None;
        }
        if let Some(texture) = self.textures.get(key) {
            return texture.as_ref().map(|t| t.id());
        }
        if self.requested.insert(key.clone()) {
            if let Some(tx) = &self.request_tx {
                let _ = tx.send(key.clone());
            }
        }
        None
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

    use std::sync::mpsc::{self, Receiver, Sender};
    use std::sync::{Arc, Mutex};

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
                },
                calls,
                tx,
            )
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
            self.calls.lock().expect("calls").push(key.clone());
            self.images.get(key).cloned()
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use super::test_support::FakeIconProvider;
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
}
