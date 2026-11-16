//! Q208's temporary-file machinery for F40.8 (viewing/opening a single
//! archive member): a per-process session folder under the OS temp
//! directory, and allocation of fresh, never-reused destination paths within
//! it, so a program that still holds an older copy of a same-named member
//! open is never overwritten by a later request.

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
    pub fn alloc(&mut self, name: &str) -> PathBuf {
        let n = self.next;
        self.next += 1;
        self.root.join(n.to_string()).join(name)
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

    #[test]
    fn alloc_paths_are_all_under_the_given_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut files = TempFiles::new(dir.path().to_path_buf());

        for _ in 0..5 {
            let p = files.alloc("a.bin");
            assert!(p.starts_with(dir.path()), "{p:?} must be under {dir:?}");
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
