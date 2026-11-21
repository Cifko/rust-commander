//! F41.17/F41.18's saved-password store (DESIGN.md 5.21 "secrets.rs", task
//! T208): the [`SecretStore`] trait every bookmark-popup Ctrl+P press
//! (`AppState::toggle_bookmark_password`) and F41.5 step 3
//! (`AppState::open_url`'s saved-password read) go through, [`NoSecretStore`]
//! (`AppState::new`/`new_with_repaint`'s default - refuses everything, so no
//! test and no build that never installs a real backend can touch a real
//! password), [`MemorySecretStore`] (tests - never touches the real store),
//! and the real backend Q229 decided: Windows Credential Manager
//! ([`WindowsCredentialStore`], `CredWriteW`/`CredReadW`/`CredDeleteW`/
//! `CredEnumerateW`, type `CRED_TYPE_GENERIC`, target
//! `Commander:<scheme>://<encoded user>@<host>:<port>`, persistence
//! `CRED_PERSIST_LOCAL_MACHINE`), reached through a module-private
//! `extern "system"` block (Q240, mirroring `net/windows.rs`'s own `mpr.dll`
//! block) - no new crate.
//!
//! **Q229 amendment (task T208, code review round 2 - a deliberate
//! correction, not an oversight left for later):** the target name's user
//! segment is percent-encoded (`percent_encode_user`), not the user's raw
//! text as Q229's own first wording implied. Two problems, both found
//! against a real `ServerKey`, not merely a theoretical one:
//! - **BLOCKER 1 (identity-splitting):** `ServerKey::user` can itself
//!   contain `'@'` (an email-style FTP login, `"me@example.com"`, is
//!   ordinary) or `':'`. A raw, unescaped user would make the target
//!   string's own `user@host:port` grammar ambiguous to parse back -
//!   exactly the kind of "the same text parsed two different ways" bug
//!   F41.1's own `parse_url`/`redact_urls` split-direction care (see
//!   `remote/mod.rs`'s `split_authority`/`split_rest` doc comments) already
//!   guards against elsewhere in this crate.
//! - **BLOCKER 2 (case collision):** Windows Credential Manager matches a
//!   generic credential's `TargetName` **case-insensitively**, but
//!   `ServerKey`'s own identity (and real Unix/FTP logins) is
//!   case-*sensitive*: `sftp://Bob@srv` and `sftp://bob@srv` are two
//!   different accounts, but would read, write and delete the exact same
//!   stored credential if the user text reached `TargetName` unescaped.
//!
//! `percent_encode_user` closes BLOCKER 1 by construction (the user segment
//! can never again contain a literal `'@'`/`':'`, so no split-direction
//! cleverness is needed to parse it back) and BLOCKER 2 using a **pure
//! allowlist**, not a lowercase-based one: review round 3 found that
//! round 2's first attempt - escaping only characters whose *lowercase*
//! form differs from themselves - still let two *different* lowercase
//! characters that fold to the *same uppercase* one pass through
//! unescaped and collide, because Windows Credential Manager's own
//! case-insensitive matching folds to uppercase, not lowercase: final
//! sigma `'ς'` and regular sigma `'σ'` both fold to `'Σ'`; long s `'ſ'`
//! and regular `'s'` both fold to `'S'`. The round 3 fix instead only ever
//! passes through ASCII `a`-`z`, `0`-`9`, `'.'`, `'_'` and `'-'` unescaped;
//! every other byte - including every uppercase ASCII letter, and every
//! byte of a non-ASCII character's UTF-8 encoding - is escaped as `%XX`
//! with uppercase hex digits. Since a literal `'%'` is always itself one
//! of the escaped bytes, an escaped `%XX` triplet can never appear in the
//! output by coincidence, so two different inputs can never produce
//! outputs that later match under *any* case-insensitive comparison
//! (upper- or lower-case folding alike) - this is now a property of the
//! output's own fixed character set, not of any particular folding rule.
//! It is deliberately one-way: nothing ever decodes it back.
//! [`WindowsCredentialStore::list`] and `get` take the real, authoritative
//! user straight from the credential's own `CREDENTIALW::UserName` field
//! instead (written verbatim, unescaped, by `put` - also what Windows' own
//! Credential Manager UI shows) - `get` additionally refuses (`Ok(None)`)
//! a `UserName` that doesn't exactly match the key it was asked for, and
//! `list` additionally refuses any entry whose own `TargetName` doesn't
//! re-derive exactly via `target_name` from the `ServerKey` just built from
//! it (review round 3, MINOR 1 - catches a foreign or hand-edited
//! `Commander:`-prefixed credential whose `UserName` doesn't actually match
//! its own `TargetName`), so an encoding/parsing bug here can never
//! silently hand one user's password to another's lookup, or wrongly mark
//! a bookmark as having a saved password it doesn't. **This still needs
//! T209's own manual check against a real Credential Manager** - code
//! review alone cannot observe Windows' actual case-folding behaviour
//! against a live store.
//!
//! A saved password never reaches `Debug`, a log, a file other than through
//! the real backend's own OS call, or an error text (F41.23): every
//! [`SecretStore`] method either returns the password briefly as a plain
//! `String` (for the caller to fold straight into an `AuthInput`) or an `Err`
//! whose text is the OS's own failure reason, never the password itself.
//!
//! Only `main.rs` installs [`WindowsCredentialStore`], and only on Windows
//! (F41.22); every other build - and every test - keeps the refusing
//! [`NoSecretStore`] default, or installs [`MemorySecretStore`] itself.

use std::collections::HashMap;
use std::sync::Mutex;

use super::{lock, ServerKey};

/// F41.17/F41.18's password store, keyed by a bookmark's own scheme, user,
/// host and port (Q230's `ServerKey` - "not the bookmark text": two
/// bookmarks on the same server share one saved password, and so does a
/// typed URL to the same server, F41.5 step 3).
pub trait SecretStore: Send + Sync {
    /// Whether this store can be used at all. `false` off Windows, or when
    /// the real backend reports it cannot be reached at all (F41.22) - every
    /// other method then only ever fails with [`UNSUPPORTED_MESSAGE`].
    /// `AppState::toggle_bookmark_password` checks this itself before ever
    /// calling `put`/`remove`, so F41.17's own Ctrl+P always shows exactly
    /// that text rather than a generic store-failure one in this case.
    fn supported(&self) -> bool;
    /// Every key with a saved password right now, for `AppState::
    /// refresh_saved_password_keys`'s cache (F41.17's " · password saved"
    /// marker, kept "without a store round-trip on every frame").
    fn list(&self) -> Result<Vec<ServerKey>, String>;
    /// The saved password for `key`, if any. `Ok(None)` (not an `Err`) when
    /// the store works but simply has nothing saved for `key`.
    fn get(&self, key: &ServerKey) -> Result<Option<String>, String>;
    /// Saves (or overwrites) the password for `key`.
    fn put(&self, key: &ServerKey, password: &str) -> Result<(), String>;
    /// Removes the saved password for `key`, if any. `Ok(())` (not an `Err`)
    /// when there was nothing saved for `key` to begin with - removal is
    /// idempotent.
    fn remove(&self, key: &ServerKey) -> Result<(), String>;
}

/// F41.22's exact wording for "no backend installed" and "the real backend
/// reports it is unavailable" alike - [`NoSecretStore`]'s own refusal and
/// `WindowsCredentialStore::supported`'s `false` case both end up showing
/// this same text through F41.17's Ctrl+P.
pub const UNSUPPORTED_MESSAGE: &str = "Saving passwords is not supported on this system.";

/// `AppState::new`/`new_with_repaint`'s default (5.21 "Key interfaces"):
/// refuses everything, so no test, and no build that never installs a real
/// backend, can save, read or even enumerate a real password.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSecretStore;

impl SecretStore for NoSecretStore {
    fn supported(&self) -> bool {
        false
    }

    fn list(&self) -> Result<Vec<ServerKey>, String> {
        Ok(Vec::new())
    }

    fn get(&self, _key: &ServerKey) -> Result<Option<String>, String> {
        Ok(None)
    }

    fn put(&self, _key: &ServerKey, _password: &str) -> Result<(), String> {
        Err(UNSUPPORTED_MESSAGE.to_string())
    }

    fn remove(&self, _key: &ServerKey) -> Result<(), String> {
        Err(UNSUPPORTED_MESSAGE.to_string())
    }
}

/// An in-memory store for tests (5.21 "secrets.rs"): never touches the real
/// Windows Credential Manager, so `cargo test` can exercise every F41.17
/// Ctrl+P case and F41.5 step 3 without ever risking the user's own saved
/// passwords. `supported()` is always `true`.
#[derive(Default)]
pub struct MemorySecretStore {
    passwords: Mutex<HashMap<ServerKey, String>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl std::fmt::Debug for MemorySecretStore {
    /// F41.23: a `Debug` impl must never show a password, even this
    /// test-only store's own - only how many are saved.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemorySecretStore")
            .field("saved_count", &lock(&self.passwords).len())
            .finish()
    }
}

impl SecretStore for MemorySecretStore {
    fn supported(&self) -> bool {
        true
    }

    fn list(&self) -> Result<Vec<ServerKey>, String> {
        Ok(lock(&self.passwords).keys().cloned().collect())
    }

    fn get(&self, key: &ServerKey) -> Result<Option<String>, String> {
        Ok(lock(&self.passwords).get(key).cloned())
    }

    fn put(&self, key: &ServerKey, password: &str) -> Result<(), String> {
        lock(&self.passwords).insert(key.clone(), password.to_string());
        Ok(())
    }

    fn remove(&self, key: &ServerKey) -> Result<(), String> {
        lock(&self.passwords).remove(key);
        Ok(())
    }
}

/// Percent-encodes `user` for [`target_name`]'s own authority segment (Q229
/// amendment - see this module's own doc comment for BLOCKER 1/BLOCKER 2,
/// the review findings this closes). A **pure allowlist** (review round 3 -
/// round 2's first attempt escaped by *lowercase*-folding, which missed
/// characters that only collide under Windows' own *uppercase* folding,
/// e.g. `'ς'`/`'σ'` or `'ſ'`/`'s'`; see the module doc comment): only ASCII
/// `a`-`z`, `0`-`9`, `'.'`, `'_'` and `'-'` pass through unescaped. Every
/// other byte - every uppercase ASCII letter, `'%'`, `'@'`, `':'`, and
/// every byte of a non-ASCII character's own UTF-8 encoding - is escaped
/// as `%XX`, with uppercase hex digits. This guarantees two different
/// inputs can never produce target strings that later compare equal under
/// *any* case-insensitive folding: the output's character set (lowercase
/// ASCII/digits/`.`/`_`/`-`, plus `%` always followed by two uppercase hex
/// digits, since a literal `%` is itself always escaped) has no two
/// distinct members that could ever fold to the same string, in either
/// direction.
///
/// Deliberately one-way: nothing ever decodes this back.
/// [`WindowsCredentialStore::list`]/`get` take the real user straight from
/// the credential's own `CREDENTIALW::UserName` field instead (written
/// verbatim, unescaped, by `put`); [`parse_target_scheme_host_port`] only
/// ever needs to skip past this segment, never decode it.
#[cfg(any(windows, test))]
fn percent_encode_user(user: &str) -> String {
    let mut out = String::with_capacity(user.len());
    for byte in user.bytes() {
        let passes_through = byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'.' | b'_' | b'-');
        if passes_through {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// [`WindowsCredentialStore`]'s own target-name format (Q229): `Commander:`
/// followed by the scheme word, `://`, [`percent_encode_user`]'s own
/// encoding of the user, `@`, the (already lowercased, [`ServerKey`]'s own
/// invariant) host, `:` and the port - always written out, unlike
/// [`ServerKey::address_with_user`]'s F41.2/F41.17 display texts, which
/// omit a scheme's default port. This is a fixed, internal-only format
/// (never shown to the user, never parsed as an F41.1 URL), so it is built
/// and parsed directly rather than through `parse_url`'s own grammar.
#[cfg(any(windows, test))]
fn target_name(key: &ServerKey) -> String {
    format!(
        "Commander:{}://{}@{}:{}",
        key.scheme.as_str(),
        percent_encode_user(&key.user),
        key.host,
        key.port
    )
}

/// [`target_name`]'s own scheme/host/port, ignoring (never decoding) its
/// encoded user segment entirely - `None` for any text that isn't exactly
/// that format (in particular, a credential some other tool or a hand-edit
/// left under the `Commander:` prefix with a shape this app never writes
/// itself). [`WindowsCredentialStore::list`] silently skips such an entry
/// rather than failing the whole enumeration over it, and takes the real
/// user from the credential's own `UserName` field instead (this module's
/// own doc comment: BLOCKER 1/2 defense-in-depth) - a direct, authoritative
/// read that can never be thrown off by an encoding/splitting bug in this
/// function.
#[cfg(any(windows, test))]
fn parse_target_scheme_host_port(target: &str) -> Option<(super::Scheme, String, u16)> {
    let rest = target.strip_prefix("Commander:")?;
    let (scheme_word, rest) = rest.split_once("://")?;
    let scheme = match scheme_word {
        "sftp" => super::Scheme::Sftp,
        "scp" => super::Scheme::Scp,
        "ftps" => super::Scheme::Ftps,
        _ => return None,
    };
    // The user segment is percent-encoded (`percent_encode_user`), so it can
    // never itself contain a literal '@' any more - the first one found
    // here is always this format's own separator (review round 2, BLOCKER
    // 1: splitting on the *first* '@' used to be ambiguous for a raw user
    // containing one, e.g. an email-style FTP login).
    let (_encoded_user, rest) = rest.split_once('@')?;
    let (host, port) = rest.rsplit_once(':')?;
    let port: u16 = port.parse().ok()?;
    if host.is_empty() {
        return None;
    }
    Some((scheme, host.to_string(), port))
}

/// The real backend (5.21 "Key interfaces", Q229): Windows Credential
/// Manager. Only `main.rs` installs this, and only on Windows (F41.22) -
/// every test uses [`MemorySecretStore`] instead (5.21 "Test seam").
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct WindowsCredentialStore;

#[cfg(windows)]
impl WindowsCredentialStore {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(windows)]
impl SecretStore for WindowsCredentialStore {
    fn supported(&self) -> bool {
        true
    }

    fn list(&self) -> Result<Vec<ServerKey>, String> {
        Ok(win::cred_list()?
            .into_iter()
            .filter_map(|(target, user)| {
                let (scheme, host, port) = parse_target_scheme_host_port(&target)?;
                let key = ServerKey {
                    scheme,
                    user,
                    host: host.clone(),
                    host_shown: host,
                    port,
                };
                // Review round 3, MINOR 1: only keep an entry whose own
                // `TargetName` is exactly what `target_name` would write
                // for the `ServerKey` just built from it - a foreign or
                // hand-edited `Commander:`-prefixed credential whose
                // `UserName` doesn't actually match its own `TargetName`
                // (e.g. a stray entry some other tool wrote, or a user
                // hand-editing one in Control Panel) would otherwise wrongly
                // mark a bookmark as having a saved password that `get`
                // (which checks `UserName` against the key it was asked
                // for) would never actually return.
                if target_name(&key) == target {
                    Some(key)
                } else {
                    None
                }
            })
            .collect())
    }

    fn get(&self, key: &ServerKey) -> Result<Option<String>, String> {
        win::cred_read(&target_name(key), &key.user)
    }

    fn put(&self, key: &ServerKey, password: &str) -> Result<(), String> {
        win::cred_write(&target_name(key), &key.user, password)
    }

    fn remove(&self, key: &ServerKey) -> Result<(), String> {
        win::cred_delete(&target_name(key))
    }
}

/// The Win32 FFI itself (Q229/Q240): `advapi32`'s `CredWriteW`/`CredReadW`/
/// `CredDeleteW`/`CredEnumerateW`/`CredFree`, in a local `extern "system"`
/// block kept private to this module - the same pattern `net/windows.rs`'s
/// `mpr.dll` block and `fs/volume.rs`'s `kernel32` block already use.
#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStrExt;

    use crate::net::os_text;

    /// `CRED_TYPE_GENERIC` from `wincred.h`.
    const CRED_TYPE_GENERIC: u32 = 1;
    /// `CRED_PERSIST_LOCAL_MACHINE` from `wincred.h` (Q229).
    const CRED_PERSIST_LOCAL_MACHINE: u32 = 2;
    /// `ERROR_NOT_FOUND`: `CredReadW`/`CredDeleteW`/`CredEnumerateW`'s own
    /// "nothing matches" result, read via `io::Error::last_os_error` right
    /// after a failed call (never `GetLastError` directly - the same
    /// pattern `ops/mv.rs` already uses for its own `kernel32` calls).
    const ERROR_NOT_FOUND: i32 = 1168;

    /// Win32's `CREDENTIALW`. Every field this module never sets stays at
    /// its zeroed default, which `CredWriteW` accepts.
    #[repr(C)]
    #[allow(non_snake_case)]
    struct CredentialW {
        Flags: u32,
        Type: u32,
        TargetName: *mut u16,
        Comment: *mut u16,
        LastWritten: [u32; 2],
        CredentialBlobSize: u32,
        CredentialBlob: *mut u8,
        Persist: u32,
        AttributeCount: u32,
        Attributes: *mut c_void,
        TargetAlias: *mut u16,
        UserName: *mut u16,
    }

    #[link(name = "advapi32")]
    extern "system" {
        #[allow(non_snake_case)]
        fn CredWriteW(credential: *mut CredentialW, flags: u32) -> i32;
        #[allow(non_snake_case)]
        fn CredReadW(
            target_name: *const u16,
            cred_type: u32,
            flags: u32,
            credential: *mut *mut CredentialW,
        ) -> i32;
        #[allow(non_snake_case)]
        fn CredDeleteW(target_name: *const u16, cred_type: u32, flags: u32) -> i32;
        #[allow(non_snake_case)]
        fn CredEnumerateW(
            filter: *const u16,
            flags: u32,
            count: *mut u32,
            credentials: *mut *mut *mut CredentialW,
        ) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    /// `text`, NUL-terminated and widened, for a Win32 wide-string argument.
    fn to_wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Reads a NUL-terminated wide string Win32 handed back, up to its first
    /// NUL. `""` for a null pointer.
    fn from_wide(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        // SAFETY: `ptr`, when non-null, is one of Win32's own NUL-terminated
        // `LPWSTR` outputs (a `CREDENTIALW::TargetName`); this walks it only
        // up to (and not past) that NUL.
        let len = unsafe {
            let mut n = 0usize;
            while *ptr.add(n) != 0 {
                n += 1;
            }
            n
        };
        // SAFETY: `len` was just measured as the distance to `ptr`'s own NUL
        // terminator, so `ptr..ptr+len` is entirely within the same
        // Win32-owned buffer.
        let units = unsafe { std::slice::from_raw_parts(ptr, len) };
        String::from_utf16_lossy(units)
    }

    /// `password`, as the raw bytes a `CREDENTIALW::CredentialBlob` holds for
    /// a generic credential: UTF-16LE, with no NUL terminator (the
    /// convention the Credential Manager UI itself expects for
    /// `CRED_TYPE_GENERIC`'s "password" field).
    fn password_blob(password: &str) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(password.len() * 2);
        for unit in password.encode_utf16() {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    /// The inverse of [`password_blob`]: `Err` only when `size` is odd (not
    /// a whole number of UTF-16 code units - never produced by this
    /// module's own `put`, but defensive against a credential some other
    /// tool wrote under our prefix).
    fn decode_blob(blob: *const u8, size: u32) -> Result<String, String> {
        if blob.is_null() || size == 0 {
            return Ok(String::new());
        }
        if !size.is_multiple_of(2) {
            return Err("the stored password is not valid UTF-16.".to_string());
        }
        // SAFETY: `blob`/`size` come straight from a successful `CredReadW`'s
        // own output, which documents `CredentialBlob` as a buffer of
        // exactly `CredentialBlobSize` bytes.
        let bytes = unsafe { std::slice::from_raw_parts(blob, size as usize) };
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| u16::from_le_bytes(pair))
            .collect();
        Ok(String::from_utf16_lossy(&units))
    }

    /// `Ok(None)` for "nothing saved under `target`" (`ERROR_NOT_FOUND`),
    /// `Err` for any other OS failure. `expected_user` is compared
    /// exactly, case-sensitively, against the found credential's own
    /// `UserName` (review round 2, BLOCKER 1/2 defense-in-depth): a
    /// mismatch is treated exactly like "nothing saved" (`Ok(None)`), never
    /// read or handed back - this is the second, independent guard against
    /// ever handing one user's saved password to another's lookup, on top
    /// of `target_name`'s own percent-encoded, per-user target string.
    pub(super) fn cred_read(target: &str, expected_user: &str) -> Result<Option<String>, String> {
        let target_wide = to_wide(target);
        let mut cred: *mut CredentialW = std::ptr::null_mut();
        // SAFETY: `target_wide` is a valid, NUL-terminated wide string kept
        // alive for the whole call; `cred` is a valid, properly aligned
        // output pointer `CredReadW` either leaves untouched (failure) or
        // sets to a freshly OS-allocated `CREDENTIALW` (success), freed
        // below via `CredFree`.
        let ok = unsafe { CredReadW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            return if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
                Ok(None)
            } else {
                Err(os_text(&err))
            };
        }
        // SAFETY: `ok != 0` means `cred` is a valid, non-null pointer
        // `CredReadW` just allocated, read here before it is freed.
        let actual_user = unsafe { from_wide((*cred).UserName) };
        if actual_user != expected_user {
            // SAFETY: `cred` was allocated by `CredReadW` above; this is its
            // only free, taken on every return path below too.
            unsafe { CredFree(cred as *mut c_void) };
            return Ok(None);
        }
        // SAFETY: `ok != 0` means `cred` is a valid, non-null pointer
        // `CredReadW` just allocated, read here before it is freed.
        let result = unsafe { decode_blob((*cred).CredentialBlob, (*cred).CredentialBlobSize) };
        // SAFETY: `cred` was allocated by `CredReadW` above and is freed
        // exactly once, after its last read.
        unsafe { CredFree(cred as *mut c_void) };
        result.map(Some)
    }

    /// Writes (or overwrites) `target`'s own generic credential, with
    /// `user` as its `UserName` and `password` as its blob.
    pub(super) fn cred_write(target: &str, user: &str, password: &str) -> Result<(), String> {
        let mut target_wide = to_wide(target);
        let mut user_wide = to_wide(user);
        let mut blob = password_blob(password);
        let mut credential = CredentialW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_wide.as_mut_ptr(),
            Comment: std::ptr::null_mut(),
            LastWritten: [0, 0],
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: std::ptr::null_mut(),
            UserName: user_wide.as_mut_ptr(),
        };
        // SAFETY: every pointer field of `credential` either is null or
        // points into a `Vec` kept alive for the whole call
        // (`target_wide`/`user_wide`/`blob`); `CredentialBlobSize` matches
        // `blob`'s own length.
        let ok = unsafe { CredWriteW(&mut credential, 0) };
        if ok == 0 {
            Err(os_text(&io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    /// `Ok(())` both when `target`'s credential was removed and when there
    /// was none to begin with (`ERROR_NOT_FOUND`) - removal is idempotent.
    pub(super) fn cred_delete(target: &str) -> Result<(), String> {
        let target_wide = to_wide(target);
        // SAFETY: `target_wide` is a valid, NUL-terminated wide string kept
        // alive for the whole call.
        let ok = unsafe { CredDeleteW(target_wide.as_ptr(), CRED_TYPE_GENERIC, 0) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
                Ok(())
            } else {
                Err(os_text(&err))
            }
        } else {
            Ok(())
        }
    }

    /// Every `(TargetName, UserName)` pair currently stored under the
    /// `Commander:` prefix (`CredEnumerateW` with the filter
    /// `"Commander:*"`) - the real `UserName`, not `TargetName`'s own
    /// encoded user segment (review round 2, BLOCKER 1/2 defense-in-depth:
    /// `WindowsCredentialStore::list` builds each `ServerKey` from this
    /// `UserName`, never by decoding `TargetName`). `Ok(Vec::new())` for
    /// "none at all" (`ERROR_NOT_FOUND`), `Err` for any other OS failure.
    pub(super) fn cred_list() -> Result<Vec<(String, String)>, String> {
        let filter = to_wide("Commander:*");
        let mut count: u32 = 0;
        let mut credentials: *mut *mut CredentialW = std::ptr::null_mut();
        // SAFETY: `filter` is a valid, NUL-terminated wide string kept alive
        // for the whole call; `count`/`credentials` are valid, properly
        // aligned output locations `CredEnumerateW` either leaves untouched
        // (failure) or fills in (success), freed below via `CredFree`.
        let ok = unsafe { CredEnumerateW(filter.as_ptr(), 0, &mut count, &mut credentials) };
        if ok == 0 {
            let err = io::Error::last_os_error();
            return if err.raw_os_error() == Some(ERROR_NOT_FOUND) {
                Ok(Vec::new())
            } else {
                Err(os_text(&err))
            };
        }
        // SAFETY: `ok != 0` means `credentials` points to an OS-allocated
        // array of exactly `count` valid, non-null `*mut CredentialW`
        // pointers, read here before the whole block is freed.
        let targets: Vec<(String, String)> = unsafe {
            std::slice::from_raw_parts(credentials, count as usize)
                .iter()
                .map(|&p| (from_wide((*p).TargetName), from_wide((*p).UserName)))
                .collect()
        };
        // SAFETY: `credentials` was allocated by `CredEnumerateW` above (one
        // block for the array and every credential it points to) and is
        // freed exactly once, after every `TargetName` has been read.
        unsafe { CredFree(credentials as *mut c_void) };
        Ok(targets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Scheme;

    fn key() -> ServerKey {
        ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "srv".to_string(),
            host_shown: "srv".to_string(),
            port: 22,
        }
    }

    // ---- target_name/parse_target_scheme_host_port ---------------------

    /// The scheme/host/port half of a round trip through `target_name`,
    /// since the user is no longer recovered from the target text at all
    /// (review round 2: `WindowsCredentialStore::list`/`get` take it from
    /// `CREDENTIALW::UserName` instead) - this only proves the structural
    /// fields survive.
    fn round_trips(k: &ServerKey) -> bool {
        parse_target_scheme_host_port(&target_name(k)) == Some((k.scheme, k.host.clone(), k.port))
    }

    #[test]
    fn target_name_scheme_host_port_round_trip_for_a_plain_user() {
        assert!(round_trips(&key()));
    }

    #[test]
    fn target_name_is_the_exact_q229_format_for_a_plain_lowercase_user() {
        assert_eq!(target_name(&key()), "Commander:sftp://bob@srv:22");
    }

    #[test]
    fn target_name_scheme_host_port_round_trip_for_every_scheme_and_a_non_default_port() {
        for scheme in [Scheme::Sftp, Scheme::Scp, Scheme::Ftps] {
            let k = ServerKey {
                scheme,
                user: "alice".to_string(),
                host: "ftp.example".to_string(),
                host_shown: "ftp.example".to_string(),
                port: 2121,
            };
            assert!(round_trips(&k));
        }
    }

    /// Review round 2, BLOCKER 1: a user containing both `'@'` and `':'`
    /// (an email-style FTP login plus an extra colon) must not break the
    /// target string's own `user@host:port` parse - `percent_encode_user`
    /// escapes both away, so the structural fields still round-trip.
    #[test]
    fn target_name_scheme_host_port_round_trip_for_a_user_containing_at_and_colon() {
        let k = ServerKey {
            scheme: Scheme::Ftps,
            user: "me@example.com:extra".to_string(),
            host: "ftp.example".to_string(),
            host_shown: "ftp.example".to_string(),
            port: 21,
        };
        assert!(round_trips(&k));
        // The encoded user can never leave a literal '@' or ':' behind for
        // `parse_target_scheme_host_port`'s own split to misread.
        let encoded = target_name(&k);
        let authority = encoded.strip_prefix("Commander:ftps://").unwrap();
        let (user_segment, _) = authority.split_once('@').unwrap();
        assert!(!user_segment.contains('@') && !user_segment.contains(':'));
    }

    /// Review round 2: an IPv6 host (already handled correctly by the
    /// existing `rsplit_once(':')` port split - this just pins that down
    /// against a regression now that the user segment's own splitting
    /// changed).
    #[test]
    fn target_name_scheme_host_port_round_trip_for_an_ipv6_host() {
        let k = ServerKey {
            scheme: Scheme::Sftp,
            user: "bob".to_string(),
            host: "::1".to_string(),
            host_shown: "::1".to_string(),
            port: 2222,
        };
        assert!(round_trips(&k));
    }

    #[test]
    fn parse_target_scheme_host_port_rejects_text_without_the_prefix() {
        assert_eq!(parse_target_scheme_host_port("sftp://bob@srv:22"), None);
    }

    #[test]
    fn parse_target_scheme_host_port_rejects_an_unknown_scheme() {
        assert_eq!(
            parse_target_scheme_host_port("Commander:ftp://bob@srv:22"),
            None
        );
    }

    #[test]
    fn parse_target_scheme_host_port_rejects_a_non_numeric_port() {
        assert_eq!(
            parse_target_scheme_host_port("Commander:sftp://bob@srv:abc"),
            None
        );
    }

    #[test]
    fn parse_target_scheme_host_port_rejects_a_missing_at_sign() {
        assert_eq!(
            parse_target_scheme_host_port("Commander:sftp://bob-srv:22"),
            None
        );
    }

    // ---- MINOR 1 (review round 3): list()'s own re-derivation check -----

    /// The core check `WindowsCredentialStore::list`'s own `filter_map`
    /// uses: a `TargetName` whose `UserName` doesn't actually match what
    /// `percent_encode_user` would have produced for it (a foreign or
    /// hand-edited `Commander:`-prefixed credential, or any other mismatch)
    /// must not re-derive its own `TargetName` via [`target_name`] - this
    /// is what lets `list()` reject such an entry instead of wrongly
    /// reporting a password as saved for the wrong user. `list()` itself
    /// can only be exercised against the real Windows Credential Manager
    /// (T209's own manual scope); this pins down the pure logic it relies
    /// on.
    #[test]
    fn a_target_with_a_mismatched_user_name_does_not_re_derive_its_own_target_name() {
        let real_target = target_name(&key());
        let (scheme, host, port) =
            parse_target_scheme_host_port(&real_target).expect("the real target parses");
        let wrong_key = ServerKey {
            scheme,
            user: "mallory".to_string(),
            host: host.clone(),
            host_shown: host,
            port,
        };
        assert_ne!(target_name(&wrong_key), real_target);
    }

    // ---- percent_encode_user: BLOCKER 2 (case-insensitive TargetName) --

    /// Two target names built from `a`/`b`'s own users must stay distinct
    /// under *both* directions of case folding - Windows Credential
    /// Manager's own `TargetName` matching folds to *uppercase* (review
    /// round 3's own correction: round 2 only checked lowercase folding,
    /// which is exactly what missed the σ/ς and ſ/s cases below), but
    /// checking both directions here is the stronger, folding-direction-
    /// agnostic guarantee `percent_encode_user`'s pure allowlist actually
    /// gives.
    fn assert_distinct_under_either_case_fold(a: &str, b: &str) {
        let target_a = target_name(&key_with_user(a));
        let target_b = target_name(&key_with_user(b));
        assert_ne!(target_a, target_b, "distinct even exact-case");
        assert_ne!(
            target_a.to_uppercase(),
            target_b.to_uppercase(),
            "distinct even after uppercase-folding both - Windows Credential \
             Manager's own TargetName matching"
        );
        assert_ne!(
            target_a.to_lowercase(),
            target_b.to_lowercase(),
            "distinct even after lowercase-folding both"
        );
    }

    fn key_with_user(user: &str) -> ServerKey {
        ServerKey {
            user: user.to_string(),
            ..key()
        }
    }

    /// The real-world risk BLOCKER 2 closes: `sftp://Bob@srv` and
    /// `sftp://bob@srv` are two different, case-sensitive accounts.
    #[test]
    fn users_differing_only_by_ascii_case_produce_distinct_target_names() {
        assert_distinct_under_either_case_fold("bob", "Bob");
    }

    /// Review round 3's own BLOCKER: round 2's lowercase-only folding check
    /// missed that Windows folds to *uppercase* - final sigma `'ς'` and
    /// regular sigma `'σ'` both fold to `'Σ'`, so a lowercase-based
    /// allowlist let them both pass through unescaped and collide.
    #[test]
    fn users_differing_by_final_and_regular_sigma_produce_distinct_target_names() {
        assert_distinct_under_either_case_fold("aσ", "aς");
    }

    /// Same BLOCKER, a second pair: long s `'ſ'` and regular `'s'` both
    /// fold to `'S'`.
    #[test]
    fn users_differing_by_long_s_and_regular_s_produce_distinct_target_names() {
        assert_distinct_under_either_case_fold("aſ", "as");
    }

    /// Independent tester-found pair (task T208 acceptance pass), the same
    /// shape of collision as the sigma/long-s pairs above but with neither
    /// character involved in either of those: micro sign `'µ'` (U+00B5,
    /// `MICRO SIGN`, the character actually typed from a "µ" key on many
    /// keyboards and layouts) and Greek small mu `'μ'` (U+03BC, `GREEK
    /// SMALL LETTER MU`) both uppercase to the same `'Μ'` (U+039C, `GREEK
    /// CAPITAL LETTER MU`) - confirmed directly against Rust's own
    /// `char::to_uppercase` (the same mapping `str::to_uppercase`, which
    /// this module's own `assert_distinct_under_either_case_fold` helper
    /// calls, uses), not just by general Unicode folding-table knowledge.
    /// This pins down that `percent_encode_user`'s pure-ASCII allowlist
    /// guards against this collision family in general, not merely the two
    /// specific pairs review round 3 happened to name.
    #[test]
    fn users_differing_by_micro_sign_and_greek_small_mu_produce_distinct_target_names() {
        assert_eq!(
            '\u{00B5}'.to_uppercase().to_string(),
            '\u{03BC}'.to_uppercase().to_string(),
            "sanity: micro sign and Greek small mu must actually collide \
             under uppercase-folding for this test to prove anything"
        );
        assert_distinct_under_either_case_fold("a\u{00B5}", "a\u{03BC}");
    }

    #[test]
    fn users_differing_only_by_case_both_still_round_trip_their_scheme_host_port() {
        assert!(round_trips(&key_with_user("bob")));
        assert!(round_trips(&key_with_user("BOB")));
    }

    /// `percent_encode_user`'s own allowlist, pinned down directly: only
    /// ASCII lowercase letters, digits, `.`, `_` and `-` ever pass through
    /// unescaped: every other character - an uppercase ASCII letter, the
    /// sigma/long-s pairs above, and the format's own `'%'`/`'@'`/`':'` -
    /// is escaped as `%XX` with uppercase hex digits.
    #[test]
    fn percent_encode_user_is_a_pure_ascii_lowercase_digit_dot_underscore_hyphen_allowlist() {
        assert_eq!(
            target_name(&key_with_user("bob.the-builder_42")),
            "Commander:sftp://bob.the-builder_42@srv:22",
            "the allowed characters pass through verbatim"
        );
        assert_eq!(
            target_name(&key_with_user("Bob")),
            "Commander:sftp://%42ob@srv:22"
        );
        assert_eq!(
            target_name(&key_with_user("me@example.com:x")),
            "Commander:sftp://me%40example.com%3Ax@srv:22"
        );
    }

    // ---- NoSecretStore --------------------------------------------------

    #[test]
    fn no_secret_store_refuses_put_and_remove_with_the_unsupported_message() {
        let store = NoSecretStore;
        assert_eq!(
            store.put(&key(), "pw"),
            Err(UNSUPPORTED_MESSAGE.to_string())
        );
        assert_eq!(store.remove(&key()), Err(UNSUPPORTED_MESSAGE.to_string()));
    }

    #[test]
    fn no_secret_store_get_and_list_are_empty_not_errors() {
        let store = NoSecretStore;
        assert_eq!(store.get(&key()), Ok(None));
        assert_eq!(store.list(), Ok(Vec::new()));
        assert!(!store.supported());
    }

    // ---- MemorySecretStore -----------------------------------------------

    #[test]
    fn memory_secret_store_put_then_get_returns_the_password() {
        let store = MemorySecretStore::new();
        store.put(&key(), "pw").expect("put");
        assert_eq!(store.get(&key()), Ok(Some("pw".to_string())));
        assert!(store.supported());
    }

    #[test]
    fn memory_secret_store_get_with_nothing_saved_is_ok_none() {
        let store = MemorySecretStore::new();
        assert_eq!(store.get(&key()), Ok(None));
    }

    #[test]
    fn memory_secret_store_remove_is_idempotent() {
        let store = MemorySecretStore::new();
        store.put(&key(), "pw").expect("put");
        assert_eq!(store.remove(&key()), Ok(()));
        assert_eq!(store.remove(&key()), Ok(()));
        assert_eq!(store.get(&key()), Ok(None));
    }

    #[test]
    fn memory_secret_store_list_reports_every_saved_key() {
        let store = MemorySecretStore::new();
        let other = ServerKey {
            scheme: Scheme::Ftps,
            user: "alice".to_string(),
            host: "ftp.example".to_string(),
            host_shown: "ftp.example".to_string(),
            port: 21,
        };
        store.put(&key(), "pw").expect("put");
        store.put(&other, "pw2").expect("put");
        let mut listed = store.list().expect("list");
        listed.sort_by_key(|k| k.user.clone());
        let mut expected = vec![key(), other];
        expected.sort_by_key(|k| k.user.clone());
        assert_eq!(listed, expected);
    }

    #[test]
    fn memory_secret_store_put_overwrites_an_existing_password() {
        let store = MemorySecretStore::new();
        store.put(&key(), "pw").expect("put");
        store.put(&key(), "pw2").expect("put");
        assert_eq!(store.get(&key()), Ok(Some("pw2".to_string())));
    }

    // ---- F41.23: never in Debug output -----------------------------------

    #[test]
    fn memory_secret_store_debug_never_shows_a_saved_password() {
        let store = MemorySecretStore::new();
        store.put(&key(), "super-secret-pw").expect("put");
        let debug = format!("{store:?}");
        assert!(
            !debug.contains("super-secret-pw"),
            "MemorySecretStore's own Debug output must never show a saved \
             password, got {debug:?}"
        );
    }
}
