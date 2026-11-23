//! The Linux network-share backend (F23.11, 5.9 "Backends", T75).
//!
//! `gio_uri`, `gio_answers`, `parse_gio_local_path`, [`classify_gio_error`]
//! and [`classify_mount_failure`] are pure and built on every OS, like the
//! rest of this module's doc-level helpers, so they can be unit-tested
//! without Linux or GVfs.
//! [`SystemNetBackend`] itself - the only part that actually spawns `gio` -
//! is `#[cfg(target_os = "linux")]`, the same split `windows.rs` uses for
//! its own OS-only parts.

use super::{Credentials, NetError, ShareName};

/// Characters a `smb://` URI's server/share segment never needs escaped:
/// RFC 3986's unreserved characters plus its sub-delimiters, `:` and `@`.
/// `$` is a sub-delimiter, so admin-style share names like `C$` pass
/// through unescaped - the same as `gio` itself accepts them - while a
/// space (not in this set) is escaped.
const URI_SAFE: &[u8] =
    b"-._~!$&'()*+,;=:@ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// Percent-encodes one `smb://` URI segment (5.9 "Backends", Linux): every
/// byte not in [`URI_SAFE`] becomes its `%XX` escape.
fn percent_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if URI_SAFE.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push_str(&format!("{byte:02X}"));
        }
    }
    out
}

/// `smb://server/share/` (5.9 "Backends", Linux), with the server and share
/// each percent-encoded for a URI (see [`percent_encode`]) - a space becomes
/// `%20`, but `$` (a common admin-share character, as in `C$`) is left
/// alone, since `gio` accepts it unescaped.
pub fn gio_uri(share: &ShareName) -> String {
    format!(
        "smb://{}/{}/",
        percent_encode(&share.server),
        percent_encode(&share.share)
    )
}

/// `"user\ndomain\npassword\n"` (5.9 "Backends", Linux): the order `gio
/// mount`'s interactive SMB prompt asks for stdin answers in. The domain
/// line is empty unless `creds.user` is `DOMAIN\user` ([`split_user`]'s own
/// doc comment): a plain `user` or a `user@domain` form both give an empty
/// domain line, with the whole string kept as the user name.
///
/// [`split_user`]: super::split_user
pub fn gio_answers(creds: &Credentials) -> String {
    let (domain, user) = super::split_user(&creds.user);
    format!("{user}\n{}\n{}\n", domain.unwrap_or(""), creds.password)
}

/// The path after a `local path:` line in `gio info`'s output (5.9
/// "Backends", Linux: `gio info`'s actual format is `local path:
/// /run/user/1000/gvfs/smb-share:server=...,share=...`), trimmed - or
/// `None` if there is no such line (the share is not mounted through
/// GVfs's FUSE daemon, or `gvfsd-fuse` is missing entirely).
pub fn parse_gio_local_path(output: &str) -> Option<std::path::PathBuf> {
    output
        .lines()
        .find_map(|line| line.trim_start().strip_prefix("local path:"))
        .map(|rest| std::path::PathBuf::from(rest.trim()))
}

/// Access-denied keywords in `gio`'s (English, `LC_ALL=C`) stderr (5.9
/// "Backends").
const ACCESS_DENIED_WORDS: [&str; 5] = [
    "authentication",
    "permission denied",
    "access denied",
    "password",
    "logon failure",
];
/// Unreachable-server keywords in `gio`'s stderr (5.9 "Backends").
const UNREACHABLE_WORDS: [&str; 7] = [
    "no route to host",
    "unknown host",
    "could not resolve",
    "timed out",
    "connection refused",
    "unreachable",
    "server connection failed",
];

/// Classifies `gio`'s stderr text into a [`NetError`] (5.9 "Backends",
/// Linux): lower-cased first, then matched against fixed keyword lists for
/// [`NetError::AccessDenied`] and [`NetError::Unreachable`], "share"
/// together with "not exist", "not found" or "no such" for
/// [`NetError::NoShare`], and anything else falls back to
/// `NetError::Other` with the original (not lower-cased) stderr, trimmed.
///
/// Pure, so it is built and tested on every OS; only [`SystemNetBackend`],
/// which actually produces this text, is Linux-only. The exact wording was
/// checked on a real system (Q92: GVfs 2.88 / Samba 4.23 on Ubuntu 26.04)
/// and is recorded in the tests.
pub fn classify_gio_error(stderr: &str) -> NetError {
    let lower = stderr.to_lowercase();
    let reason = stderr.trim().to_string();
    if ACCESS_DENIED_WORDS.iter().any(|w| lower.contains(w)) {
        NetError::AccessDenied(reason)
    } else if UNREACHABLE_WORDS.iter().any(|w| lower.contains(w)) {
        NetError::Unreachable(reason)
    } else if lower.contains("share")
        && (lower.contains("not exist") || lower.contains("not found") || lower.contains("no such"))
    {
        NetError::NoShare
    } else {
        NetError::Other(reason)
    }
}

/// Classifies a failed `gio mount`'s stderr into a [`NetError`], applying a
/// real-system-verified fallback (Q92): when credentials were supplied and
/// `gio` reports nothing on stderr at all, that is always a rejected
/// credential, not an uninformative generic failure - every other real
/// failure mode (unreachable, anonymous access denied, no such share,
/// malformed input) was confirmed on a real system to always produce
/// non-empty stderr text. A rejected credential itself never reaches
/// stderr: GVfs's interactive auth-retry protocol re-prompts on stdout for
/// a second round of credentials, and since only one round of answers is
/// ever piped, stdin hits EOF and `gio` exits with empty stderr - the same
/// empty stderr a true anonymous connect used to see before the `-a` fix,
/// which is why this only applies when credentials were actually given.
///
/// Pure, so it is tested on every OS without `gio`.
pub fn classify_mount_failure(stderr: &str, has_credentials: bool) -> NetError {
    if has_credentials && stderr.trim().is_empty() {
        NetError::AccessDenied(String::new())
    } else {
        classify_gio_error(stderr)
    }
}

/// The real backend: GVfs's `gio` command (5.9 "Backends", Linux). Only
/// `main.rs` installs this; every test uses a fake instead (5.9 "Test
/// seam").
#[cfg(target_os = "linux")]
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemNetBackend;

#[cfg(target_os = "linux")]
impl super::NetBackend for SystemNetBackend {
    fn connect(
        &self,
        share: &ShareName,
        creds: Option<&Credentials>,
    ) -> Result<super::Mount, NetError> {
        gio::connect(share, creds)
    }

    fn disconnect(&self, mount: &super::Mount) {
        gio::disconnect(mount);
    }
}

/// The `gio` process handling (5.9 "Backends", Linux). A private module so
/// its `use`s (only needed for the real, process-spawning backend) stay out
/// of the rest of `linux.rs`, which is built on every OS.
#[cfg(target_os = "linux")]
mod gio {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{classify_mount_failure, gio_answers, gio_uri, parse_gio_local_path};
    use crate::net::{os_text, Credentials, Mount, NetError, ShareName, NET_TIMEOUT};

    /// How often a running `gio` child is polled for exit (5.9 "Backends").
    const POLL_INTERVAL: Duration = Duration::from_millis(50);

    /// The F23.8 text for GVfs itself missing - `gio` could not even be
    /// started (not on `PATH`, not executable, or anything else that stops
    /// `Command::spawn` from succeeding).
    fn gio_missing_message(reason: &str) -> String {
        format!(
            "Opening network shares needs GVfs: \"gio\" could not be started ({reason}). \
Install the gvfs and gvfs-backends packages."
        )
    }

    /// The F23.8 text for GVfs mounting a share but reporting no local
    /// folder through `gio info` (`gvfsd-fuse` not running). `share` is
    /// shown as its UNC-style text (`\\server\share`), matching F23.8's own
    /// example - not the `gio://` URI `connect`/`disconnect` actually use.
    fn no_local_folder_message(share: &ShareName) -> String {
        format!(
            "GVfs opened \"{}\" but gave it no local folder. Make sure gvfsd-fuse is running \
(package gvfs-fuse).",
            share.base_text()
        )
    }

    /// What a finished `gio` call reported: `Success` holds its stdout
    /// (collected only when the caller asked for it; empty otherwise),
    /// `Failed` holds its stderr.
    enum Outcome {
        Success(String),
        Failed(String),
    }

    /// Reads a child's whole output stream to a `String`, or an empty one
    /// if there is no stream (stdout was not piped) or the read fails.
    fn read_all(stream: Option<impl Read>) -> String {
        let mut text = String::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_string(&mut text);
        }
        text
    }

    /// Runs `gio` with `args` and `LC_ALL=C` (5.9 "Backends", every `gio`
    /// call): `stdin_data` is written and the pipe closed when `Some`, or
    /// stdin is null when `None`; stdout is piped only when `read_stdout` is
    /// set (5.9 "Backends": "null stdout ... except where it is read");
    /// stderr is always piped. Polled with `try_wait` every
    /// [`POLL_INTERVAL`] up to [`NET_TIMEOUT`]; past that the child is
    /// killed and this returns `Unreachable("timed out")`. A spawn failure
    /// (`gio` itself missing, chief among the reasons) gives `ToolMissing`
    /// with [`gio_missing_message`].
    fn run_gio(
        args: &[&str],
        stdin_data: Option<&str>,
        read_stdout: bool,
    ) -> Result<Outcome, NetError> {
        let mut command = Command::new("gio");
        command.args(args);
        command.env("LC_ALL", "C");
        command.stdin(if stdin_data.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stdout(if read_stdout {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        command.stderr(Stdio::piped());

        let mut child = command
            .spawn()
            .map_err(|e| NetError::ToolMissing(gio_missing_message(&os_text(&e))))?;

        if let Some(data) = stdin_data {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(data.as_bytes());
            }
        }

        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = read_all(child.stdout.take());
                    let stderr = read_all(child.stderr.take());
                    return Ok(if status.success() {
                        Outcome::Success(stdout)
                    } else {
                        Outcome::Failed(stderr)
                    });
                }
                Ok(None) => {
                    if start.elapsed() >= NET_TIMEOUT {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(NetError::Unreachable("timed out".to_string()));
                    }
                    std::thread::sleep(POLL_INTERVAL);
                }
                Err(e) => return Err(NetError::Other(os_text(&e))),
            }
        }
    }

    /// `SystemNetBackend::connect` (5.9 "Backends", Linux steps 1-3).
    pub(super) fn connect(
        share: &ShareName,
        creds: Option<&Credentials>,
    ) -> Result<Mount, NetError> {
        let uri = gio_uri(share);

        // Step 1: already mounted (by this app or anyone else).
        if let Outcome::Success(stdout) = run_gio(&["info", &uri], None, true)? {
            if let Some(path) = parse_gio_local_path(&stdout) {
                return Ok(Mount {
                    share: share.clone(),
                    local_root: path,
                    owned: false,
                });
            }
        }

        // Step 2: mount it, answering the user/domain/password prompt only
        // when there are credentials. With no credentials, `-a`
        // ("anonymous") is required: `gio mount`'s interactive SMB auth
        // prompt only ever talks over stdout, never stderr, so with null
        // stdin and no `-a` a guest-ok share's prompt hits immediate EOF and
        // fails with an empty, useless stderr - verified on a real system
        // (Q92). `-a` skips that prompt and attempts a true anonymous
        // connect instead, which succeeds for a guest share and still fails
        // with real stderr text for one that actually needs auth.
        let answers = creds.map(gio_answers);
        let args: &[&str] = if creds.is_some() {
            &["mount", &uri]
        } else {
            &["mount", "-a", &uri]
        };
        if let Outcome::Failed(stderr) = run_gio(args, answers.as_deref(), false)? {
            // Step 3. Empty stderr with credentials means a rejected
            // password (Q92): see `classify_mount_failure`.
            return Err(classify_mount_failure(&stderr, creds.is_some()));
        }

        // `gio mount` exited 0: read back where GVfs put it.
        match run_gio(&["info", &uri], None, true)? {
            Outcome::Success(stdout) => match parse_gio_local_path(&stdout) {
                Some(path) => Ok(Mount {
                    share: share.clone(),
                    local_root: path,
                    owned: true,
                }),
                None => Err(NetError::ToolMissing(no_local_folder_message(share))),
            },
            Outcome::Failed(_) => Err(NetError::ToolMissing(no_local_folder_message(share))),
        }
    }

    /// `SystemNetBackend::disconnect`: `gio mount -u <uri>`, best effort
    /// (F23.10) - nothing is done with the result, the same pattern
    /// `windows.rs`'s own `disconnect` uses.
    pub(super) fn disconnect(mount: &Mount) {
        if !mount.owned {
            return;
        }
        let uri = gio_uri(&mount.share);
        let _ = run_gio(&["mount", "-u", &uri], None, false);
    }
}
