//! The Windows network-share backend (F23.11, 5.9 "Backends", T72).
//!
//! [`classify_windows_error`] is pure and built on every OS, like the rest of
//! this module's doc-level helpers, so it can be unit-tested without
//! Windows. [`SystemNetBackend`] itself - the only part that actually calls
//! into the OS - is `#[cfg(windows)]`, the same split `ops/copy.rs` and
//! `ops/mv.rs` already use for their own small `kernel32` FFI blocks. No
//! `windows-sys` crate is used; the handful of `mpr.dll` entry points this
//! needs are declared locally.

use std::io;

use super::NetError;
#[cfg(windows)]
use super::{Credentials, Mount, ShareName};

/// Windows error codes 5.9's "Backends" table maps to [`NetError::AccessDenied`].
const ACCESS_DENIED_CODES: [i32; 8] = [5, 86, 1244, 1326, 1327, 1330, 1331, 1909];
/// Windows error codes 5.9's "Backends" table maps to [`NetError::Unreachable`].
const UNREACHABLE_CODES: [i32; 9] = [51, 53, 59, 64, 121, 1203, 1222, 1231, 1232];
/// The share does not exist on the server (`ERROR_BAD_NET_NAME`).
const NO_SHARE_CODE: i32 = 67;
/// Windows is already connected to the server under another user name
/// (`ERROR_SESSION_CREDENTIAL_CONFLICT`).
const CREDENTIAL_CONFLICT_CODE: i32 = 1219;

/// Classifies a raw Windows error code into a [`NetError`], per 5.9
/// "Backends"'s table. `None` means the code is not one of the network
/// failures that table lists, so the caller falls back to its own generic
/// text (`NetError::Other`/`NetFailure::Read`).
///
/// Pure: it only looks the code up and, for the two variants that carry a
/// reason, asks `io::Error::from_raw_os_error` for the OS's message text - no
/// share is contacted. Built and tested on every OS (the codes are just
/// numbers; only `SystemNetBackend`, which actually produces them, is
/// Windows-only).
pub fn classify_windows_error(code: i32) -> Option<NetError> {
    if ACCESS_DENIED_CODES.contains(&code) {
        Some(NetError::AccessDenied(os_message(code)))
    } else if UNREACHABLE_CODES.contains(&code) {
        Some(NetError::Unreachable(os_message(code)))
    } else if code == NO_SHARE_CODE {
        Some(NetError::NoShare)
    } else if code == CREDENTIAL_CONFLICT_CODE {
        Some(NetError::CredentialConflict)
    } else {
        None
    }
}

/// The OS's message text for a raw error code, the same way
/// `net::os_text` renders any other `io::Error` (5.9 "Backends": "The reason
/// text is the OS message for the code").
fn os_message(code: i32) -> String {
    super::os_text(&io::Error::from_raw_os_error(code))
}

/// The share name out of a `NETRESOURCEW.lpRemoteName` string (F23.14,
/// 5.11): `Some("share")` for `\\srv\share` (a server and a share, with
/// nothing after), `None` otherwise - no prefix, no share, or anything past
/// the share. Pure, so it is built and tested on every OS; only the
/// enumeration that produces these strings (T82) is Windows-only.
pub fn share_name_from_remote(remote: &str) -> Option<String> {
    let rest = remote.strip_prefix(r"\\")?;
    let (server, share) = rest.split_once('\\')?;
    if server.is_empty() || share.is_empty() || share.contains('\\') {
        return None;
    }
    Some(share.to_string())
}

/// The real backend: Windows' own network-drive connections (5.9
/// "Backends", Windows). Only `main.rs` installs this; every test uses a
/// fake instead (5.9 "Test seam").
#[cfg(windows)]
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNetBackend;

#[cfg(windows)]
impl super::NetBackend for SystemNetBackend {
    fn connect(&self, share: &ShareName, creds: Option<&Credentials>) -> Result<Mount, NetError> {
        let root = std::path::PathBuf::from(share.root_text());
        match creds {
            None => match std::fs::metadata(&root) {
                Ok(_) => Ok(Mount {
                    share: share.clone(),
                    local_root: root,
                    owned: false,
                }),
                Err(e) => Err(os_error_to_net_error(&e)),
            },
            Some(creds) => match win::add_connection(&share.base_text(), creds) {
                0 => Ok(Mount {
                    share: share.clone(),
                    local_root: root,
                    owned: true,
                }),
                code => Err(os_error_to_net_error(&io::Error::from_raw_os_error(
                    code as i32,
                ))),
            },
        }
    }

    fn disconnect(&self, mount: &Mount) {
        if !mount.owned {
            return;
        }
        // Best effort (F23.10): nothing is done with the result.
        win::cancel_connection(&mount.share.base_text());
    }
}

/// Classifies an I/O error from a connect attempt: `classify_windows_error`
/// on its raw OS code first, falling back to `NetError::Other` with the OS's
/// text when the code is not one of 5.9's table (or there is none).
#[cfg(windows)]
fn os_error_to_net_error(e: &io::Error) -> NetError {
    e.raw_os_error()
        .and_then(classify_windows_error)
        .unwrap_or_else(|| NetError::Other(super::os_text(e)))
}

/// The `mpr.dll` FFI (5.9 "Backends", Windows; Q83: no `windows-sys` crate,
/// the same local-`extern`-block pattern `ops/copy.rs` and `ops/mv.rs` use
/// for `kernel32`).
#[cfg(windows)]
mod win {
    use std::os::windows::ffi::OsStrExt;

    use super::Credentials;

    /// `RESOURCETYPE_DISK` from `winnetwk.h`.
    const RESOURCETYPE_DISK: u32 = 0x0000_0001;
    /// `CONNECT_TEMPORARY` from `winnetwk.h` (5.9 "Backends": "no persistent
    /// mapping", so no `CONNECT_UPDATE_PROFILE`).
    const CONNECT_TEMPORARY: u32 = 0x0000_0004;

    /// Win32's `NETRESOURCEW`. Only the fields 5.9 "Backends" names are ever
    /// set to anything but zero/null; the rest stay at their zeroed default,
    /// which `WNetAddConnection2W` accepts.
    #[repr(C)]
    #[allow(non_snake_case)]
    struct NetResourceW {
        dwScope: u32,
        dwType: u32,
        dwDisplayType: u32,
        dwUsage: u32,
        lpLocalName: *mut u16,
        lpRemoteName: *mut u16,
        lpComment: *mut u16,
        lpProvider: *mut u16,
    }

    #[link(name = "mpr")]
    extern "system" {
        #[allow(non_snake_case)]
        fn WNetAddConnection2W(
            net_resource: *const NetResourceW,
            password: *const u16,
            username: *const u16,
            flags: u32,
        ) -> u32;

        #[allow(non_snake_case)]
        fn WNetCancelConnection2W(name: *const u16, flags: u32, force: i32) -> u32;
    }

    /// `text`, NUL-terminated and widened, for a Win32 wide-string argument.
    fn to_wide(text: &str) -> Vec<u16> {
        std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// `ERROR_INVALID_PARAMETER`: what [`add_connection`] returns, without
    /// calling the OS at all, when the share name, user name or password has
    /// an embedded NUL - a wide string built by [`to_wide`] from such a
    /// string is silently truncated at that NUL by the Win32 API, which
    /// could connect to (or disconnect) a shorter remote name than the one
    /// recorded in the `Mount`, or send a truncated credential.
    const ERROR_INVALID_PARAMETER: u32 = 87;

    /// Whether `text` has an embedded NUL - the one character [`to_wide`]
    /// cannot carry through to the OS, since it reads the wide string up to
    /// its own first NUL regardless of how many `u16`s follow. Pure, so
    /// [`add_connection`] and [`cancel_connection`] can check every string
    /// they are about to pass the OS before calling it at all.
    fn has_embedded_nul(text: &str) -> bool {
        text.contains('\0')
    }

    /// `WNetAddConnection2W(remote, creds.password, creds.user, CONNECT_TEMPORARY)`
    /// (5.9 "Backends", Windows: no `CONNECT_UPDATE_PROFILE`, no
    /// `CONNECT_INTERACTIVE`, no saved credentials). Returns the Win32 result
    /// directly: `0` on success, or an error code - *not* via
    /// `GetLastError`, per `WNetAddConnection2W`'s own contract.
    ///
    /// Returns `ERROR_INVALID_PARAMETER` without calling the OS at all if
    /// `remote`, `creds.user` or `creds.password` has an embedded NUL (see
    /// [`has_embedded_nul`]).
    pub(super) fn add_connection(remote: &str, creds: &Credentials) -> u32 {
        if has_embedded_nul(remote)
            || has_embedded_nul(&creds.user)
            || has_embedded_nul(&creds.password)
        {
            return ERROR_INVALID_PARAMETER;
        }
        let remote_w = to_wide(remote);
        let user_w = to_wide(&creds.user);
        let password_w = to_wide(&creds.password);
        let resource = NetResourceW {
            dwScope: 0,
            dwType: RESOURCETYPE_DISK,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: remote_w.as_ptr() as *mut u16,
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        // SAFETY: `resource` is a valid, fully-initialized `NETRESOURCEW`;
        // `lpRemoteName` points at `remote_w`, a NUL-terminated wide buffer
        // kept alive for the whole call. `password_w` and `user_w` are each a
        // valid, NUL-terminated wide buffer, likewise kept alive until the
        // call returns. `WNetAddConnection2W` only reads through these
        // pointers.
        unsafe {
            WNetAddConnection2W(
                &resource,
                password_w.as_ptr(),
                user_w.as_ptr(),
                CONNECT_TEMPORARY,
            )
        }
    }

    /// `WNetCancelConnection2W(remote, 0, FALSE)` (5.9 "Backends", Windows).
    /// Best effort (F23.10): any failure is ignored, there is nothing more
    /// the app can do about a connection it owns refusing to drop.
    ///
    /// A no-op, without calling the OS at all, if `remote` has an embedded
    /// NUL (see [`has_embedded_nul`]) - there is no well-defined Win32 result
    /// to return here either way, since the caller (`disconnect`) already
    /// ignores it.
    pub(super) fn cancel_connection(remote: &str) {
        if has_embedded_nul(remote) {
            return;
        }
        let remote_w = to_wide(remote);
        // SAFETY: `remote_w` is a valid, NUL-terminated wide buffer kept
        // alive for the whole call. `WNetCancelConnection2W` only reads
        // through it.
        unsafe {
            WNetCancelConnection2W(remote_w.as_ptr(), 0, 0);
        }
    }
}

/// Unit tests for `win`'s NUL-rejection (see finding 2 of T72's review
/// round): each asserts `add_connection`/`cancel_connection` are structured
/// to check every string *before* building any wide buffer or calling the
/// OS, so a share/user/password with an embedded NUL is caught - rather than
/// silently truncated by the OS - before it can reach the network at all.
/// Windows-only, like `win` itself; run on every real build since this repo
/// targets Windows.
#[cfg(all(test, windows))]
mod win_tests {
    use super::win::{add_connection, cancel_connection};
    use super::Credentials;

    fn creds(user: &str, password: &str) -> Credentials {
        Credentials {
            user: user.to_string(),
            password: password.to_string(),
        }
    }

    #[test]
    fn add_connection_rejects_nul_in_share_without_calling_the_os() {
        assert_eq!(add_connection("\\\\srv\\sha\0re", &creds("user", "pw")), 87);
    }

    #[test]
    fn add_connection_rejects_nul_in_user_without_calling_the_os() {
        assert_eq!(add_connection(r"\\srv\share", &creds("us\0er", "pw")), 87);
    }

    #[test]
    fn add_connection_rejects_nul_in_password_without_calling_the_os() {
        assert_eq!(add_connection(r"\\srv\share", &creds("user", "p\0w")), 87);
    }

    #[test]
    fn cancel_connection_with_nul_in_name_is_a_no_op() {
        // The NUL is caught before any wide buffer is built or the OS is
        // called at all (same early check as `add_connection`'s), so this
        // only has to return without ever reaching the network - there is
        // nothing else to observe, since `disconnect` already discards
        // whatever a real call would have returned.
        cancel_connection("\\\\srv\\sha\0re");
    }
}
