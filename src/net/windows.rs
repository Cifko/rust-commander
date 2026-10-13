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
use super::{Credentials, Mount, ShareList, ShareName};

/// Windows error codes 5.9's "Backends" table maps to [`NetError::AccessDenied`].
const ACCESS_DENIED_CODES: [i32; 8] = [5, 86, 1244, 1326, 1327, 1330, 1331, 1909];
/// Windows error codes 5.9's "Backends" table maps to [`NetError::Unreachable`].
const UNREACHABLE_CODES: [i32; 9] = [51, 53, 59, 64, 121, 1203, 1222, 1231, 1232];
/// The share does not exist on the server (`ERROR_BAD_NET_NAME`).
const NO_SHARE_CODE: i32 = 67;
/// Windows is already connected to the server under another user name
/// (`ERROR_SESSION_CREDENTIAL_CONFLICT`).
const CREDENTIAL_CONFLICT_CODE: i32 = 1219;
/// The F23.8/F23.14 text for [`win::ERROR_ENUM_LIMIT_EXCEEDED`] (F23.14, T82
/// security review round 3): a provider that never finishes enumerating, or
/// never stops reporting a bigger buffer is needed, hits
/// `win::MAX_ENUM_ITERATIONS` rather than spinning (or allocating) forever.
#[cfg(windows)]
const ENUM_LIMIT_MESSAGE: &str = "The server reported too many shares to list.";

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
            Some(creds) => {
                match win::add_connection(&share.base_text(), creds, win::RESOURCETYPE_DISK) {
                    0 => Ok(Mount {
                        share: share.clone(),
                        local_root: root,
                        owned: true,
                    }),
                    code => Err(os_error_to_net_error(&io::Error::from_raw_os_error(
                        code as i32,
                    ))),
                }
            }
        }
    }

    fn disconnect(&self, mount: &Mount) {
        if !mount.owned {
            return;
        }
        // Best effort (F23.10): nothing is done with the result.
        win::cancel_connection(&mount.share.base_text());
    }

    fn list_shares(
        &self,
        server: &str,
        creds: Option<&Credentials>,
    ) -> Result<ShareList, NetError> {
        let session = match creds {
            None => None,
            Some(creds) => {
                let remote = format!(r"\\{server}\IPC$");
                match win::add_connection(&remote, creds, win::RESOURCETYPE_ANY) {
                    0 => Some(ipc_session_mount(server)),
                    code => {
                        return Err(os_error_to_net_error(&io::Error::from_raw_os_error(
                            code as i32,
                        )))
                    }
                }
            }
        };

        match enumerate_shares(server) {
            Ok(names) => Ok(ShareList { names, session }),
            Err(err) => {
                if let Some(mount) = &session {
                    // Step 1's connection succeeded but listing then failed
                    // (5.11 "Windows backend", step 3): drop it rather than
                    // leave an owned, unreported connection behind. `err` is
                    // already fully resolved by `enumerate_shares` (any
                    // `ERROR_EXTENDED_ERROR` already replaced by the
                    // provider's own code and text) before this call can
                    // overwrite that provider state - see `enumerate_shares`.
                    win::cancel_connection(&mount.share.base_text());
                }
                Err(err)
            }
        }
    }
}

/// The owned `\\server\IPC$` session [`SystemNetBackend::list_shares`] makes
/// to list with credentials (5.11 "Windows backend", step 4). `disconnect`
/// already knows how to close any owned mount, `IPC$` included.
#[cfg(windows)]
fn ipc_session_mount(server: &str) -> Mount {
    Mount {
        share: ShareName {
            server: server.to_string(),
            share: "IPC$".to_string(),
        },
        local_root: std::path::PathBuf::from(format!(r"\\{server}\IPC$\")),
        owned: true,
    }
}

/// `WNetOpenEnumW`/`WNetEnumResourceW` on `server`'s container resource
/// (5.11 "Windows backend", step 2), through `win`'s small RAII guard so the
/// enumeration handle is always closed. A failing call's raw Win32 code is
/// classified with [`classify_enum_code`] right here, inside this function,
/// while its `EnumHandle` is still alive (not yet dropped, so
/// `WNetCloseEnum` has not yet run) and before this function has even
/// returned to `list_shares` (so its own `cancel_connection` of an owned
/// `IPC$` session, if any, has not run either) - both of those calls can
/// overwrite or clear the extended-error state `WNetGetLastErrorW` reads, so
/// classification cannot wait until after either has had a chance to run.
#[cfg(windows)]
fn enumerate_shares(server: &str) -> Result<Vec<String>, NetError> {
    let handle = win::open_enum(server).map_err(classify_enum_code)?;
    win::enum_resources(&handle).map_err(classify_enum_code)
}

/// Classifies the raw Win32 result of `WNetOpenEnumW`/`WNetEnumResourceW`
/// (5.11 "Windows backend", step 2's last bullet): `win::ERROR_ENUM_LIMIT_EXCEEDED`
/// (not a real Win32 code; `enum_resources` returns it in place of one when
/// its own round-trip cap is hit, F23.14 T82 security review round 3) is
/// given [`ENUM_LIMIT_MESSAGE`] directly, rather than the OS's meaningless
/// text for a made-up code; `ERROR_EXTENDED_ERROR` is replaced by the
/// provider's own code and text from `WNetGetLastErrorW` first; any other
/// code (or an extended error `classify_windows_error` still does not
/// recognise, or one `WNetGetLastErrorW` itself reports as plain `0` with no
/// useful text - some providers return that rather than a real reason) falls
/// back to `classify_windows_error`, then the OS's text for the code - the
/// same fallback `os_error_to_net_error` uses for a connect failure.
///
/// Callers must invoke this immediately when the failing call returns -
/// see [`enumerate_shares`] - since `WNetGetLastErrorW` reads state that a
/// later `WNetCloseEnum` or `WNetCancelConnection2W` call can overwrite.
#[cfg(windows)]
fn classify_enum_code(code: u32) -> NetError {
    if code == win::ERROR_ENUM_LIMIT_EXCEEDED {
        // Not a real Win32 code - `os_message` would only produce a
        // meaningless "unknown error" text for it - so this is classified
        // directly, before any of the lookups below that assume a real code
        // (F23.14, T82 security review round 3).
        return NetError::Other(ENUM_LIMIT_MESSAGE.to_string());
    }
    if code == win::ERROR_EXTENDED_ERROR {
        if let Some((real_code, text)) = win::get_last_error() {
            // A provider that has nothing better to report can hand back
            // `0` (`NO_ERROR`) here rather than a real code - showing its
            // OS text ("The operation completed successfully.") for a
            // failure would be misleading, so that case falls through to
            // the plain classification of `ERROR_EXTENDED_ERROR` itself
            // below instead.
            if real_code != 0 {
                return classify_windows_error(real_code).unwrap_or_else(|| {
                    NetError::Other(if text.is_empty() {
                        os_message(real_code)
                    } else {
                        text
                    })
                });
            }
        }
    }
    classify_windows_error(code as i32).unwrap_or_else(|| NetError::Other(os_message(code as i32)))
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

    /// `RESOURCETYPE_DISK` from `winnetwk.h`: the ordinary share connect
    /// (`SystemNetBackend::connect`) and the share-list enumeration's
    /// container resource (F23.14, 5.11) both use this type.
    pub(super) const RESOURCETYPE_DISK: u32 = 0x0000_0001;
    /// `RESOURCETYPE_ANY` from `winnetwk.h`: the `IPC$` session a share list
    /// connects with credentials uses this type, not `RESOURCETYPE_DISK`
    /// (F23.14, 5.11 "Windows backend", step 1).
    pub(super) const RESOURCETYPE_ANY: u32 = 0x0000_0000;
    /// `RESOURCE_GLOBALNET` from `winnetwk.h`: the scope `WNetOpenEnumW`
    /// enumerates within (F23.14).
    const RESOURCE_GLOBALNET: u32 = 0x0000_0002;
    /// `RESOURCEDISPLAYTYPE_SERVER` from `winnetwk.h`: the container resource
    /// [`open_enum`] builds names one server (F23.14).
    const RESOURCEDISPLAYTYPE_SERVER: u32 = 0x0000_0002;
    /// `RESOURCEUSAGE_CONTAINER` from `winnetwk.h`: the container resource is
    /// a container of other resources (its shares), not connectable itself
    /// (F23.14).
    const RESOURCEUSAGE_CONTAINER: u32 = 0x0000_0002;
    /// `ERROR_NO_MORE_ITEMS`: [`enum_resources`] has every share (F23.14).
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    /// `ERROR_MORE_DATA`: the buffer [`enum_resources`] passed
    /// `WNetEnumResourceW` was too small for the next record (F23.14).
    const ERROR_MORE_DATA: u32 = 234;
    /// `ERROR_EXTENDED_ERROR`: the real failure is a provider-specific code
    /// only `WNetGetLastErrorW` reports (F23.14, 5.11 "Windows backend").
    pub(super) const ERROR_EXTENDED_ERROR: u32 = 1208;
    /// The cap on how large [`enum_resources`]'s buffer is ever allowed to
    /// grow in response to `ERROR_MORE_DATA`. Without this, a
    /// misbehaving or malicious provider could report an ever-larger (or
    /// merely non-growing) `size` forever, spinning a worker thread at
    /// 100% CPU indefinitely even after the UI gives up waiting (F23.14,
    /// T82 security review round 2). 16 MiB comfortably holds far more
    /// shares than any real server lists.
    const MAX_ENUM_BUFFER_BYTES: usize = 16 * 1024 * 1024;
    /// The cap on how many `WNetEnumResourceW` round-trips [`enum_resources`]
    /// will make before giving up (F23.14, T82 security review round 3). A
    /// provider that keeps returning `NO_ERROR` with `count > 0` forever
    /// (never `ERROR_NO_MORE_ITEMS`) would otherwise keep this loop - and the
    /// `names` vec it keeps appending to - growing without any bound at all.
    /// A few hundred round-trips is far more than any real server's share
    /// list, even split across many small batches, could ever need.
    const MAX_ENUM_ITERATIONS: usize = 256;
    /// A sentinel [`enum_resources`] returns in place of a real Win32 code
    /// when [`MAX_ENUM_ITERATIONS`] is hit (F23.14, T82 security review
    /// round 3). Not a real Win32 error code itself - no Win32 code is
    /// anywhere near `u32::MAX` - so [`super::classify_enum_code`]
    /// special-cases it before falling back to the OS's (meaningless, for a
    /// made-up code) text for it.
    pub(super) const ERROR_ENUM_LIMIT_EXCEEDED: u32 = u32::MAX;
    /// `CONNECT_TEMPORARY` from `winnetwk.h` (5.9 "Backends": "no persistent
    /// mapping", so no `CONNECT_UPDATE_PROFILE`).
    const CONNECT_TEMPORARY: u32 = 0x0000_0004;

    /// Win32's `NETRESOURCEW`. Only the fields 5.9 "Backends" names are ever
    /// set to anything but zero/null; the rest stay at their zeroed default,
    /// which `WNetAddConnection2W` accepts. `pub(super)`, fields included, so
    /// `win_tests` (F23.14, T82) can build one by hand for
    /// [`parse_records`]'s tests.
    #[repr(C)]
    #[allow(non_snake_case)]
    pub(super) struct NetResourceW {
        pub(super) dwScope: u32,
        pub(super) dwType: u32,
        pub(super) dwDisplayType: u32,
        pub(super) dwUsage: u32,
        pub(super) lpLocalName: *mut u16,
        pub(super) lpRemoteName: *mut u16,
        pub(super) lpComment: *mut u16,
        pub(super) lpProvider: *mut u16,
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

        #[allow(non_snake_case)]
        fn WNetOpenEnumW(
            scope: u32,
            res_type: u32,
            usage: u32,
            net_resource: *const NetResourceW,
            handle: *mut *mut std::ffi::c_void,
        ) -> u32;

        #[allow(non_snake_case)]
        fn WNetEnumResourceW(
            handle: *mut std::ffi::c_void,
            count: *mut u32,
            buffer: *mut std::ffi::c_void,
            buffer_size: *mut u32,
        ) -> u32;

        #[allow(non_snake_case)]
        fn WNetCloseEnum(handle: *mut std::ffi::c_void) -> u32;

        #[allow(non_snake_case)]
        fn WNetGetLastErrorW(
            error: *mut u32,
            error_buf: *mut u16,
            error_buf_size: u32,
            provider_buf: *mut u16,
            provider_buf_size: u32,
        ) -> u32;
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
    /// `CONNECT_INTERACTIVE`, no saved credentials). `resource_type` is
    /// `RESOURCETYPE_DISK` for an ordinary share connect and
    /// `RESOURCETYPE_ANY` for the share list's `IPC$` session (F23.14, 5.11
    /// "Windows backend", step 1). Returns the Win32 result directly: `0` on
    /// success, or an error code - *not* via `GetLastError`, per
    /// `WNetAddConnection2W`'s own contract.
    ///
    /// Returns `ERROR_INVALID_PARAMETER` without calling the OS at all if
    /// `remote`, `creds.user` or `creds.password` has an embedded NUL (see
    /// [`has_embedded_nul`]).
    pub(super) fn add_connection(remote: &str, creds: &Credentials, resource_type: u32) -> u32 {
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
            dwType: resource_type,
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

    /// An open `WNetOpenEnumW` handle (F23.14). `Drop` closes it with
    /// `WNetCloseEnum` on every path - success or failure - so
    /// [`enum_resources`] never has to remember to close it itself (5.11
    /// "Windows backend": "through a small guard").
    pub(super) struct EnumHandle(*mut std::ffi::c_void);

    impl Drop for EnumHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is the handle `WNetOpenEnumW` returned in
            // `open_enum` and that nothing else has closed yet, so it is
            // still valid to pass to `WNetCloseEnum` here.
            unsafe {
                WNetCloseEnum(self.0);
            }
        }
    }

    /// `WNetOpenEnumW` on the container resource for `server`'s shares (5.11
    /// "Windows backend", step 2): `RESOURCE_GLOBALNET`/`RESOURCETYPE_DISK`
    /// scope, `RESOURCEDISPLAYTYPE_SERVER`/`RESOURCEUSAGE_CONTAINER` on a
    /// `lpRemoteName` of `\\server`. Returns the Win32 error code directly on
    /// failure, the same contract [`add_connection`] has.
    ///
    /// Returns `ERROR_INVALID_PARAMETER` without calling the OS at all if
    /// `server` has an embedded NUL (see [`has_embedded_nul`]).
    pub(super) fn open_enum(server: &str) -> Result<EnumHandle, u32> {
        let remote = format!(r"\\{server}");
        if has_embedded_nul(&remote) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let remote_w = to_wide(&remote);
        let container = NetResourceW {
            dwScope: RESOURCE_GLOBALNET,
            dwType: RESOURCETYPE_DISK,
            dwDisplayType: RESOURCEDISPLAYTYPE_SERVER,
            dwUsage: RESOURCEUSAGE_CONTAINER,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: remote_w.as_ptr() as *mut u16,
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        let mut handle: *mut std::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `container` is a valid, fully-initialized `NETRESOURCEW`
        // whose `lpRemoteName` points at `remote_w`, a NUL-terminated wide
        // buffer kept alive for the whole call; `handle` is a valid
        // out-pointer for one pointer-sized value. `WNetOpenEnumW` only
        // reads through `container` and writes through `handle`.
        let code = unsafe {
            WNetOpenEnumW(
                RESOURCE_GLOBALNET,
                RESOURCETYPE_DISK,
                0,
                &container,
                &mut handle,
            )
        };
        if code == 0 {
            Ok(EnumHandle(handle))
        } else {
            Err(code)
        }
    }

    /// `WNetEnumResourceW` in a loop with a growing buffer (5.11 "Windows
    /// backend", step 2), returning every share's `lpRemoteName` it reports,
    /// passed through [`super::share_name_from_remote`] - or the raw Win32
    /// code of whichever call eventually fails.
    pub(super) fn enum_resources(handle: &EnumHandle) -> Result<Vec<String>, u32> {
        const INITIAL_BYTES: usize = 16 * 1024;
        let mut buffer: Vec<u64> = vec![0; INITIAL_BYTES / 8];
        let mut names = Vec::new();
        let mut iterations: usize = 0;
        loop {
            iterations += 1;
            if iterations > MAX_ENUM_ITERATIONS {
                return Err(ERROR_ENUM_LIMIT_EXCEEDED);
            }
            let mut count: u32 = u32::MAX;
            let mut size = (buffer.len() * 8) as u32;
            let base = buffer.as_ptr() as usize;
            // SAFETY: `buffer` has `size` bytes (`buffer.len() * 8`);
            // `count` and `size` are valid, properly-aligned in/out
            // pointers. `WNetEnumResourceW` writes at most `size` bytes into
            // `buffer` and reports in `count` how many whole records (never
            // more than it was given room for) it wrote there.
            let code = unsafe {
                WNetEnumResourceW(
                    handle.0,
                    &mut count,
                    buffer.as_mut_ptr() as *mut std::ffi::c_void,
                    &mut size,
                )
            };
            match code {
                0 if count == 0 => return Ok(names),
                0 => {
                    // SAFETY: `buffer` (a `Vec<u64>`) owns
                    // `buffer.len() * 8` initialized bytes for its whole
                    // lifetime, and no mutable borrow of that memory is
                    // live while this shared `&[u8]` view exists (the
                    // `&mut` passed to `WNetEnumResourceW` above ended
                    // when that call returned) - that, not anything about
                    // what the OS call did or did not write, is why
                    // viewing those same bytes as `&[u8]` here is sound.
                    let bytes = unsafe {
                        std::slice::from_raw_parts(buffer.as_ptr() as *const u8, buffer.len() * 8)
                    };
                    names.extend(parse_records(bytes, base, count));
                }
                _ if code == ERROR_NO_MORE_ITEMS => return Ok(names),
                _ if code == ERROR_MORE_DATA => {
                    let current_bytes = buffer.len() * 8;
                    let reported_bytes = size as usize;
                    // Growing to exactly `reported_bytes` every time lets a
                    // provider that reports only `current_bytes + 1` force
                    // roughly 2 million retries before `MAX_ENUM_BUFFER_BYTES`
                    // is reached, each one allocating and zeroing a bigger
                    // buffer - quadratic cost overall (F23.14, T82 security
                    // review round 3). Doubling the current size instead (when
                    // that is bigger than what was reported) bounds the number
                    // of retries to roughly log2(`MAX_ENUM_BUFFER_BYTES` /
                    // `INITIAL_BYTES`), about ten, regardless of what the
                    // provider reports.
                    let grown_bytes = reported_bytes
                        .max(current_bytes * 2)
                        .min(MAX_ENUM_BUFFER_BYTES);
                    // A grown size that does not strictly grow the buffer
                    // (including a shrink, or staying the same - zero
                    // included, and the capped size once the buffer has
                    // already reached `MAX_ENUM_BUFFER_BYTES`) would spin
                    // this loop forever without ever making progress.
                    if grown_bytes <= current_bytes {
                        return Err(ERROR_MORE_DATA);
                    }
                    buffer = vec![0; grown_bytes.div_ceil(8)];
                }
                other => return Err(other),
            }
        }
    }

    /// Parses up to `count` `NETRESOURCEW` records starting at `buffer`'s
    /// first byte, stopping early if a record would run past `buffer`'s end
    /// (OS-returned memory, bounds-checked rather than trusted). `base` is
    /// `buffer`'s own address, used by [`read_wide_in_bounds`] to tell
    /// whether a record's `lpRemoteName` pointer (a real address, when
    /// valid) actually lies inside `buffer`. A pure helper over the slice
    /// itself (5.11 "Windows backend": "the record walk is a pure helper
    /// over a byte slice and its base address"), so it is unit-tested with a
    /// hand-built buffer, without the network. `pub(super)` so `win_tests`
    /// can call it directly (F23.14, T82).
    pub(super) fn parse_records(buffer: &[u8], base: usize, count: u32) -> Vec<String> {
        let record_size = std::mem::size_of::<NetResourceW>();
        let mut names = Vec::new();
        for i in 0..count as usize {
            let offset = i * record_size;
            if offset + record_size > buffer.len() {
                break;
            }
            // SAFETY: `offset + record_size <= buffer.len()`, just checked
            // above, so these `record_size` bytes are all inside `buffer`.
            // `NETRESOURCEW` has no invalid bit patterns (plain integers and
            // pointers), so an unaligned read of one is always defined.
            let record: NetResourceW = unsafe {
                std::ptr::read_unaligned(buffer[offset..].as_ptr() as *const NetResourceW)
            };
            let ptr = record.lpRemoteName as usize;
            if let Some(text) = read_wide_in_bounds(buffer, base, ptr) {
                if let Some(name) = super::share_name_from_remote(&text) {
                    names.push(name);
                }
            }
        }
        names
    }

    /// Reads a NUL-terminated UTF-16 string out of `buffer` at `ptr`, but
    /// only when `ptr` (a real address, when valid) lies inside `buffer`
    /// (whose own address is `base`) - never past it, and the scan for the
    /// terminator never reads past `buffer`'s end either. `None` for a null
    /// or out-of-bounds pointer. `pub(super)` so `win_tests` can pin the
    /// exact boundary of "inside `buffer`" directly, rather than only
    /// through `parse_records`'s own collapsing of a rejected pointer to
    /// `None` (F23.14, T82 security review round 3).
    pub(super) fn read_wide_in_bounds(buffer: &[u8], base: usize, ptr: usize) -> Option<String> {
        if ptr == 0 || ptr < base {
            return None;
        }
        let start = ptr - base;
        if start >= buffer.len() {
            return None;
        }
        let mut units = Vec::new();
        let mut i = start;
        while i + 1 < buffer.len() {
            let unit = u16::from_ne_bytes([buffer[i], buffer[i + 1]]);
            if unit == 0 {
                break;
            }
            units.push(unit);
            i += 2;
        }
        Some(String::from_utf16_lossy(&units))
    }

    /// `WNetGetLastErrorW` (5.11 "Windows backend", step 2's last bullet):
    /// the provider's own error code and text, for when
    /// `WNetOpenEnumW`/`WNetEnumResourceW` returns `ERROR_EXTENDED_ERROR`.
    /// `None` if the call itself fails - there is then nothing better than
    /// the original `ERROR_EXTENDED_ERROR` code to classify.
    pub(super) fn get_last_error() -> Option<(i32, String)> {
        let mut code: u32 = 0;
        let mut error_buf = [0u16; 256];
        let mut provider_buf = [0u16; 256];
        // SAFETY: `code` is a valid out-pointer for one `u32`; `error_buf`
        // and `provider_buf` are each a valid, properly-aligned 256-`u16`
        // buffer, and their lengths are passed alongside them, so
        // `WNetGetLastErrorW` never writes past either.
        let got = unsafe {
            WNetGetLastErrorW(
                &mut code,
                error_buf.as_mut_ptr(),
                error_buf.len() as u32,
                provider_buf.as_mut_ptr(),
                provider_buf.len() as u32,
            )
        };
        if got == 0 {
            Some((code as i32, wide_to_string(&error_buf)))
        } else {
            None
        }
    }

    /// The text up to the first NUL (or the whole buffer, if there is none),
    /// widened back to a `String`.
    fn wide_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len])
    }
}

/// Unit tests for `win`'s NUL-rejection (see finding 2 of T72's review
/// round) and, since T82 (F23.14), `open_enum`'s own NUL check and
/// `parse_records`'s bounds safety. Each of the first group asserts
/// `add_connection`/`cancel_connection` are structured to check every string
/// *before* building any wide buffer or calling the OS, so a
/// share/user/password with an embedded NUL is caught - rather than silently
/// truncated by the OS - before it can reach the network at all. Windows-only,
/// like `win` itself; run on every real build since this repo targets
/// Windows. No network: none of these tests ever reach `WNetOpenEnumW` or any
/// other OS call.
#[cfg(all(test, windows))]
mod win_tests {
    use super::win::{
        add_connection, cancel_connection, open_enum, parse_records, read_wide_in_bounds,
        NetResourceW, ERROR_ENUM_LIMIT_EXCEEDED, ERROR_EXTENDED_ERROR,
    };
    use super::{classify_enum_code, os_message, Credentials, NetError, ENUM_LIMIT_MESSAGE};

    fn creds(user: &str, password: &str) -> Credentials {
        Credentials {
            user: user.to_string(),
            password: password.to_string(),
        }
    }

    #[test]
    fn add_connection_rejects_nul_in_share_without_calling_the_os() {
        assert_eq!(
            add_connection("\\\\srv\\sha\0re", &creds("user", "pw"), 1),
            87
        );
    }

    #[test]
    fn add_connection_rejects_nul_in_user_without_calling_the_os() {
        assert_eq!(
            add_connection(r"\\srv\share", &creds("us\0er", "pw"), 1),
            87
        );
    }

    #[test]
    fn add_connection_rejects_nul_in_password_without_calling_the_os() {
        assert_eq!(
            add_connection(r"\\srv\share", &creds("user", "p\0w"), 1),
            87
        );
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

    /// `open_enum` builds its container resource's `lpRemoteName` from
    /// `\\<server>`, so a server name with an embedded NUL must be caught the
    /// same way `add_connection`'s strings are: before any wide buffer is
    /// built or `WNetOpenEnumW` is called at all (F23.14, T82).
    #[test]
    fn open_enum_rejects_nul_in_server_without_calling_the_os() {
        match open_enum("sr\0v") {
            Err(code) => assert_eq!(code, 87),
            Ok(_) => panic!("open_enum should have refused a NUL in the server name"),
        }
    }

    /// Builds a buffer holding one `NETRESOURCEW` record followed by
    /// `remote`'s NUL-terminated wide form - the shape `WNetEnumResourceW`
    /// itself leaves in its own buffer - with `lpRemoteName` set by `make_ptr`
    /// (given the buffer's own address and the record's size, so it can
    /// build an in- or out-of-bounds pointer). Returns the buffer and its own
    /// address (`parse_records`'s `base`).
    fn record_buffer(
        remote: &str,
        make_ptr: impl FnOnce(usize, usize) -> usize,
    ) -> (Vec<u8>, usize) {
        let record_size = std::mem::size_of::<NetResourceW>();
        let wide: Vec<u16> = remote.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_bytes = wide.len() * 2;
        let mut buffer = vec![0u8; record_size + wide_bytes];
        let base = buffer.as_ptr() as usize;
        // SAFETY: `buffer[record_size..]` is exactly `wide_bytes` long (the
        // byte length of `wide`), so this copies it in full and no further.
        unsafe {
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                buffer[record_size..].as_mut_ptr(),
                wide_bytes,
            );
        }
        let record = NetResourceW {
            dwScope: 0,
            dwType: 0,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: make_ptr(base, record_size) as *mut u16,
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        // SAFETY: `buffer[..record_size]` is exactly `record_size` bytes,
        // the size of one `NetResourceW`, so writing one there (unaligned -
        // `buffer` is only byte-aligned) is in-bounds and leaves every byte
        // initialized.
        unsafe {
            std::ptr::write_unaligned(buffer.as_mut_ptr() as *mut NetResourceW, record);
        }
        (buffer, base)
    }

    /// The record-walk helper reads the share name out of a hand-built
    /// buffer whose `lpRemoteName` points at the string that immediately
    /// follows the record, inside the same buffer (F23.14, T82).
    #[test]
    fn parse_records_reads_a_share_name_from_a_hand_built_buffer() {
        let (buffer, base) = record_buffer(r"\\srv\share", |base, record_size| base + record_size);
        assert_eq!(parse_records(&buffer, base, 1), vec!["share".to_string()]);
    }

    /// A record whose `lpRemoteName` points well past the buffer's end is
    /// ignored rather than read out of bounds - the critical safety property
    /// here, since this parses raw memory an OS call filled in (F23.14, T82).
    #[test]
    fn parse_records_ignores_a_pointer_past_the_buffers_end() {
        let (buffer, base) = record_buffer(r"\\srv\share", |base, _| base + 1_000_000);
        assert!(parse_records(&buffer, base, 1).is_empty());
    }

    /// A record whose `lpRemoteName` points before the buffer's start (an
    /// address less than `base`) is likewise ignored rather than underflowed
    /// into an out-of-bounds read (F23.14, T82).
    #[test]
    fn parse_records_ignores_a_pointer_before_the_buffers_start() {
        let (buffer, base) = record_buffer(r"\\srv\share", |base, _| base.saturating_sub(4096));
        assert!(parse_records(&buffer, base, 1).is_empty());
    }

    /// Builds a buffer holding one `NETRESOURCEW` record followed by
    /// `remote`'s wide form with **no** NUL terminator at all, filling the
    /// buffer right to its own end - the shape a hostile or buggy provider
    /// could leave `WNetEnumResourceW`'s buffer in. Returns the buffer and
    /// its own address, the same as [`record_buffer`].
    fn unterminated_record_buffer(remote: &str) -> (Vec<u8>, usize) {
        let record_size = std::mem::size_of::<NetResourceW>();
        let wide: Vec<u16> = remote.encode_utf16().collect();
        let wide_bytes = wide.len() * 2;
        let mut buffer = vec![0u8; record_size + wide_bytes];
        let base = buffer.as_ptr() as usize;
        // SAFETY: `buffer[record_size..]` is exactly `wide_bytes` long (the
        // byte length of `wide`), so this copies it in full and no further.
        unsafe {
            std::ptr::copy_nonoverlapping(
                wide.as_ptr() as *const u8,
                buffer[record_size..].as_mut_ptr(),
                wide_bytes,
            );
        }
        let record = NetResourceW {
            dwScope: 0,
            dwType: 0,
            dwDisplayType: 0,
            dwUsage: 0,
            lpLocalName: std::ptr::null_mut(),
            lpRemoteName: (base + record_size) as *mut u16,
            lpComment: std::ptr::null_mut(),
            lpProvider: std::ptr::null_mut(),
        };
        // SAFETY: `buffer[..record_size]` is exactly `record_size` bytes,
        // the size of one `NetResourceW`, so writing one there (unaligned -
        // `buffer` is only byte-aligned) is in-bounds and leaves every byte
        // initialized.
        unsafe {
            std::ptr::write_unaligned(buffer.as_mut_ptr() as *mut NetResourceW, record);
        }
        (buffer, base)
    }

    /// A record whose `lpRemoteName` is in bounds but points at a wide
    /// string with no NUL terminator anywhere in the buffer, running all
    /// the way to the buffer's own end: the scan for a terminator must stop
    /// there - and still return the text read so far - rather than read
    /// past the buffer looking for a terminator that is never there
    /// (F23.14, T82 security review round 2).
    #[test]
    fn parse_records_stops_at_the_buffers_end_for_an_unterminated_string() {
        let (buffer, base) = unterminated_record_buffer(r"\\srv\share");
        assert_eq!(parse_records(&buffer, base, 1), vec!["share".to_string()]);
    }

    /// An untrusted `count` far larger than what the buffer could actually
    /// hold (`u32::MAX` against a buffer sized for exactly one record) must
    /// not be trusted to read that many records - the loop still has to stop
    /// at the buffer's own end rather than read past it (F23.14, T82
    /// security review round 2).
    #[test]
    fn parse_records_does_not_trust_an_oversized_count() {
        let (buffer, base) = record_buffer(r"\\srv\share", |base, record_size| base + record_size);
        assert_eq!(
            parse_records(&buffer, base, u32::MAX),
            vec!["share".to_string()]
        );
    }

    /// A pointer exactly `base + buffer.len()` - one byte past the buffer's
    /// last valid byte - is out of bounds and must be rejected directly by
    /// `read_wide_in_bounds`, not merely end up `None` after `parse_records`
    /// collapses it: if the bounds check were accidentally weakened (say,
    /// `start > buffer.len()` instead of `start >= buffer.len()`),
    /// `start == buffer.len()` would read an empty string (`Some("")`),
    /// which `share_name_from_remote("")` also turns into `None` - so a test
    /// that only went through `parse_records` could still pass for the wrong
    /// reason. Pinning this directly against `read_wide_in_bounds` also lets
    /// the other side of the boundary be checked: `base + buffer.len() - 2`,
    /// pointing at the buffer's own last valid UTF-16 code unit, must still
    /// be accepted (F23.14, T82 security review round 3).
    #[test]
    fn parse_records_ignores_a_pointer_exactly_at_the_buffers_end() {
        // One UTF-16 code unit, then its NUL terminator: `buffer.len()` is
        // 4, and `base + buffer.len() - 2` points right at that terminator.
        let buffer: Vec<u8> = vec![0x41, 0x00, 0x00, 0x00];
        let base = buffer.as_ptr() as usize;
        assert_eq!(
            read_wide_in_bounds(&buffer, base, base + buffer.len() - 2),
            Some(String::new())
        );
        assert_eq!(
            read_wide_in_bounds(&buffer, base, base + buffer.len()),
            None
        );
    }

    /// `classify_enum_code`'s sentinel branch (F23.14, T82 security review
    /// round 3): `win::ERROR_ENUM_LIMIT_EXCEEDED` is not a real Win32 code,
    /// so it must be classified directly, with `ENUM_LIMIT_MESSAGE`, rather
    /// than falling into any of the lookups meant for a real code (which
    /// would give a meaningless "unknown error" text instead). No OS call is
    /// reachable from this branch at all.
    #[test]
    fn classify_enum_code_for_the_iteration_limit_sentinel_is_the_limit_message() {
        assert_eq!(
            classify_enum_code(ERROR_ENUM_LIMIT_EXCEEDED),
            NetError::Other(ENUM_LIMIT_MESSAGE.to_string())
        );
    }

    /// A code 5.9's table already recognises (`ERROR_BAD_NET_NAME`, 67) is
    /// classified straight from `classify_windows_error`, without ever
    /// going through the `ERROR_EXTENDED_ERROR`/`WNetGetLastErrorW` branch -
    /// this is the ordinary, by-far-most-common path through
    /// `classify_enum_code` and needs no OS call at all.
    #[test]
    fn classify_enum_code_for_a_recognised_code_does_not_need_the_extended_error_lookup() {
        assert_eq!(classify_enum_code(67), NetError::NoShare);
    }

    /// A code that is neither the sentinel, `ERROR_EXTENDED_ERROR`, nor one
    /// of 5.9's table falls back to `NetError::Other` with the OS's own text
    /// for it - the same fallback `os_error_to_net_error` uses for a connect
    /// failure. `900_000` is not a real Win32 error code.
    #[test]
    fn classify_enum_code_for_an_unrecognised_code_falls_back_to_the_os_text() {
        assert_eq!(
            classify_enum_code(900_000),
            NetError::Other(os_message(900_000))
        );
    }

    /// `ERROR_EXTENDED_ERROR` (1208) asks `WNetGetLastErrorW` for the real
    /// code. This test's own thread has made no prior `mpr.dll` call at all
    /// (every other test in this module returns before reaching the OS, per
    /// `has_embedded_nul`'s early checks), so that call's own extended-error
    /// state is guaranteed to still be at its initial `(0, "")` - confirmed
    /// empirically: a probe reading `win::get_last_error()` directly in a
    /// fresh test run always observes `Some((0, ""))` here. That is exactly
    /// the "provider code 0" case 5.11 and this function's own doc comment
    /// call out: a provider with nothing better to report must not be shown
    /// the misleading "operation completed successfully" OS text for 0, so
    /// this falls through to classifying `ERROR_EXTENDED_ERROR` itself
    /// (1208) - which 5.9's table does not recognise either, so the result
    /// is `Other` with 1208's own OS text. This is the one `classify_enum_code`
    /// branch that does reach a real OS call (`WNetGetLastErrorW` itself,
    /// not any network I/O), so it is the closest this suite gets to
    /// covering that branch without a live provider error to observe.
    #[test]
    fn classify_enum_code_for_extended_error_with_no_provider_state_falls_back_to_1208s_own_text() {
        assert_eq!(
            classify_enum_code(ERROR_EXTENDED_ERROR),
            NetError::Other(os_message(ERROR_EXTENDED_ERROR as i32))
        );
    }
}
