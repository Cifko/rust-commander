//! Q208's temporary-file machinery for F40.8 (viewing/opening a single
//! archive member): a per-process session folder under the OS temp
//! directory, and allocation of fresh, never-reused destination paths within
//! it, so a program that still holds an older copy of a same-named member
//! open is never overwritten by a later request.

use std::ffi::OsString;
use std::path::PathBuf;

/// `<std::env::temp_dir()>\Commander\<process id>` (Q208) - the one session
/// folder this running process ever extracts F40.8 temporary files into.
/// Shared by [`TempFiles::new`]'s normal (non-test) callers and by
/// [`cleanup_session`], which removes exactly this directory.
pub fn session_dir() -> PathBuf {
    std::env::temp_dir()
        .join("Commander")
        .join(std::process::id().to_string())
}

/// Allocates fresh, never-reused destination paths under one `root` for
/// F40.8's "extract one member to a new temporary file" (Q208). An
/// `AppState` field in the real app, constructed with [`session_dir`]; tests
/// pass their own tempdir instead.
pub struct TempFiles {
    root: PathBuf,
    next: u64,
}

impl TempFiles {
    pub fn new(root: PathBuf) -> Self {
        TempFiles { root, next: 0 }
    }

    /// A fresh path for a member named `name`: `<root>\<n>\<name>`, with `n`
    /// a new number on every call, so two requests for a same-named member
    /// (the same file viewed twice, or two different members that happen to
    /// share a leaf name) never collide (Q208) - whoever actually writes the
    /// file (`archive::extract::write_chunked`, via `unpack_member`) creates
    /// `<root>\<n>` itself; this never touches the file system on its own.
    ///
    /// Built as plain text concatenation, the same way `app::archive_path`/
    /// `app::child_path` already build an archive path, never through
    /// `Path::join`/`PathBuf::push` on `name` - T186's own task text
    /// upgraded this from "consider" to "required", given that the identical
    /// `Path::join`-on-an-untrusted-component quirk (a drive-prefixed part
    /// like `C:evil` discards everything already joined before it, on
    /// Windows) has now been found and independently fixed six separate
    /// times across this whole feature (T180/T183/T184 x2/T185 x2), twice
    /// while actually writing a real file to disk during testing. `name`
    /// reaches here *before* `unpack_member`'s own `encrypted`/`!name_ok`
    /// rejection runs (that ordering is kept regardless, as a second line of
    /// defence, per the same task text) - so this must stay safe for any
    /// text at all, including an unsafe member name like `C:evil` or `a:b`,
    /// not just an already-validated one.
    pub fn alloc(&mut self, name: &str) -> PathBuf {
        let n = self.next;
        self.next += 1;
        // F23.12 (later pass, T73): the native separator (`\` on Windows,
        // `/` off it), not a hardcoded `\` - the same class of bug
        // `ops::normalize_lexically`/`cmdline::resolve_cd_target` had before
        // this pass. `MAIN_SEPARATOR` is ASCII on every OS this builds for,
        // so comparing/pushing it a byte at a time is safe here, same as the
        // old backslash-only check this replaces.
        let sep = std::path::MAIN_SEPARATOR;
        let sep_str = sep.to_string();
        let mut text: OsString = self.root.as_os_str().to_owned();
        let ends_with_sep = text.as_encoded_bytes().last() == Some(&(sep as u8));
        if !ends_with_sep {
            text.push(&sep_str);
        }
        text.push(n.to_string());
        text.push(&sep_str);
        text.push(name);
        PathBuf::from(text)
    }
}

/// Best-effort removal of the whole [`session_dir`] (Q208): any error is
/// ignored outright. A file still locked by another program, or a leftover
/// from a crashed session, is an explicit non-goal (DESIGN.md 5.20's
/// "Temporary files" rule) - `main.rs` calls this once, after
/// `eframe::run_native` returns.
pub fn cleanup_session() {
    let _ = std::fs::remove_dir_all(session_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`session_dir`] is one fixed, process-wide path (keyed only on the
    /// test binary's own PID, not on which test is running), so the two
    /// `cleanup_session`-calling tests below would otherwise race on it if
    /// `cargo test`'s default parallel test threads ran them at the same
    /// time (one test's held-open "locked" file could block the other
    /// test's "the whole root is gone" assertion, or vice versa). This
    /// serializes just those two tests relative to each other.
    static SESSION_DIR_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn alloc_gives_distinct_paths_for_the_same_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut files = TempFiles::new(dir.path().to_path_buf());

        let a = files.alloc("readme.txt");
        let b = files.alloc("readme.txt");
        assert_ne!(a, b, "two allocations for the same name must never collide");
        assert_eq!(a.file_name().unwrap(), "readme.txt");
        assert_eq!(b.file_name().unwrap(), "readme.txt");
    }

    /// Review MINOR 2 (round 3): `alloc`'s portable `as_encoded_bytes().
    /// last() == Some(&b'\\')` replacement for the old `std::os::windows`-
    /// only check must behave identically for a root that already ends in
    /// `\` (no doubled separator) and one that doesn't (one inserted) -
    /// exercised directly here, rather than only incidentally through
    /// `tempdir()`'s own (never trailing-backslash) paths like the other
    /// tests above do.
    #[cfg(windows)]
    #[test]
    fn alloc_handles_a_root_with_or_without_a_trailing_backslash() {
        let dir = tempfile::tempdir().expect("tempdir");

        let mut plain = TempFiles::new(dir.path().to_path_buf());
        let with_trailing =
            TempFiles::new(PathBuf::from(format!("{}\\", dir.path().to_string_lossy())))
                .alloc("a.bin");
        let without_trailing = plain.alloc("a.bin");

        assert_eq!(
            with_trailing.file_name(),
            without_trailing.file_name(),
            "a trailing backslash on the root must not change the allocated file name"
        );
        assert!(with_trailing.starts_with(dir.path()));
        assert!(without_trailing.starts_with(dir.path()));
        assert!(
            !with_trailing.as_os_str().to_string_lossy().contains("\\\\"),
            "{with_trailing:?} must not have a doubled separator from the root's own \
             trailing backslash"
        );
    }

    #[test]
    fn alloc_paths_are_all_under_the_given_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut files = TempFiles::new(dir.path().to_path_buf());

        for _ in 0..5 {
            let p = files.alloc("a.bin");
            assert!(p.starts_with(dir.path()), "{p:?} must be under {dir:?}");
        }
    }

    /// T186's own advisory (the identical drive-prefix `Path::join` escape
    /// already found and fixed six separate times elsewhere across this
    /// feature): a member name shaped like a Windows drive-relative path
    /// (`C:evil.txt`) must still land *under* `root`, as plain text, never
    /// discard it the way `root.join("C:evil.txt")` would. `unpack_member`
    /// itself still refuses to ever read or write such a member (its own
    /// `!name_ok` guard) - this test is about `alloc`'s own path
    /// construction staying safe regardless, as the design's own "required,
    /// not just a second line of defence" framing asks for.
    #[cfg(windows)]
    #[test]
    fn alloc_never_escapes_the_root_for_a_drive_prefixed_name() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut files = TempFiles::new(dir.path().to_path_buf());

        for unsafe_name in ["C:evil.txt", "a:b", r"C:\evil.txt"] {
            let p = files.alloc(unsafe_name);
            assert!(
                p.starts_with(dir.path()),
                "{p:?} (from name {unsafe_name:?}) must stay under {dir:?}, not escape via a \
                 drive-prefixed component"
            );
        }
    }

    #[test]
    fn session_dir_is_under_the_temp_dir_and_includes_the_process_id() {
        let dir = session_dir();
        assert!(dir.starts_with(std::env::temp_dir()));
        assert!(dir.ends_with(std::process::id().to_string()));
        assert!(dir
            .parent()
            .expect("session_dir has a parent")
            .ends_with("Commander"));
    }

    /// T183's review MINOR 8 (part a): the previous version of this test
    /// never actually asserted the session root itself was gone, only that
    /// one file nested inside it was - this closes that gap for the normal
    /// (nothing locked) case.
    #[test]
    fn cleanup_session_removes_its_root_when_nothing_is_locked() {
        let _guard = SESSION_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = session_dir();
        let _ = std::fs::remove_dir_all(&root); // start clean, best effort

        let mut files = TempFiles::new(root.clone());
        let plain = files.alloc("plain.bin");
        std::fs::create_dir_all(plain.parent().unwrap()).expect("create_dir_all");
        std::fs::write(&plain, b"plain file").expect("write");

        cleanup_session();

        assert!(
            !root.exists(),
            "the whole session root must be removed when nothing blocks it"
        );
    }

    /// T183's review MINOR 8 (part b): a plain `File::open` allows
    /// delete-sharing by default on Windows, so the previous version of this
    /// test's "locked file" was never actually locked at all - its own
    /// `cleanup_session` call would have fully succeeded either way,
    /// proving nothing about the "tolerates a locked file" claim in this
    /// module's doc comment. Opening with `share_mode(0)` (no sharing
    /// whatsoever) genuinely blocks both deletion and any other open of the
    /// file while this handle is held, so `cleanup_session` is guaranteed to
    /// hit a real removal failure for it here - the only thing this test
    /// asserts is that `cleanup_session` still doesn't panic or propagate an
    /// error because of that (best effort, per this module's own doc
    /// comment); it deliberately does not assert `!root.exists()`, since the
    /// lock legitimately prevents that - instead (T183's review MINOR D) it
    /// asserts the *locked file itself* is still there (proving the lock
    /// genuinely blocked its removal, the actual point of this test - a
    /// previous version only checked "didn't panic", which would just as
    /// happily pass if the locking had no effect at all), then releases the
    /// lock and removes the leftover directory itself, so repeated local
    /// `cargo test` runs don't keep accumulating real, genuinely-undeletable
    /// garbage under the OS temp directory (the reviewer observed real
    /// leftover directories piling up under `%TEMP%\Commander` across
    /// repeated runs, since nothing else ever removes a locked-and-abandoned
    /// one).
    #[test]
    #[cfg(windows)]
    fn cleanup_session_tolerates_a_genuinely_locked_file() {
        use std::os::windows::fs::OpenOptionsExt;

        let _guard = SESSION_DIR_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let root = session_dir();
        let _ = std::fs::remove_dir_all(&root); // start clean, best effort

        let mut files = TempFiles::new(root.clone());
        let locked_path = files.alloc("locked.bin");
        std::fs::create_dir_all(locked_path.parent().unwrap()).expect("create_dir_all");
        std::fs::write(&locked_path, b"hold me open").expect("write");

        let held_open = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&locked_path)
            .expect("open with no sharing at all");

        cleanup_session();

        assert!(
            locked_path.exists(),
            "the lock must have genuinely prevented this one file's removal"
        );

        // Release the lock and clean up the leftover directory ourselves,
        // since `cleanup_session` could not - leaving nothing behind for a
        // later test run to find.
        drop(held_open);
        let _ = std::fs::remove_dir_all(&root);
    }
}
