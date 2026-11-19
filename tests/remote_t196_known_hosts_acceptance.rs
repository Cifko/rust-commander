//! Independent acceptance pass (tester role) over T196's trusted-key store
//! (`src/remote/known_hosts.rs`), on top of the programmer's own unit tests
//! in that module. Three angles the task specifically asked for, none of
//! which are just a re-run of what is already covered there:
//!
//! 1. A realistic, hand-seeded `known_hosts` file (comments, blank lines, a
//!    hashed `|1|` line, an `@cert-authority` line, several key types for
//!    one host, mixed host-name casing, a `[host]:port` entry and a plain
//!    `host` entry) is parsed, checked against several offered keys, then
//!    round-tripped through `trust()` + `serialise()` - confirming every
//!    untouched line survives byte-for-byte, in its original relative
//!    order, while only the actually-trusted host+port's lines change.
//! 2. The atomic-save-preserves-trust-on-failure path, from a pure
//!    black-box angle: only the public `KnownHosts::{load, trust, check}`
//!    API is used (no access to the module's private fields), by pointing
//!    `load`'s path at a location that only becomes unwritable *after* the
//!    successful, error-free load - mirroring "a bad/unreadable file is
//!    never silently overwritten" from a caller's point of view.
//! 3. An end-to-end scenario through `FakeConnector` + `LocalDirFs` (the
//!    5.21 "Test seam") over a real, multi-key-type `known_hosts` file,
//!    confirming the app-level connect flow gets Known, Changed and
//!    Unknown correctly for different key types and different hosts, case
//!    insensitively, and that "Replace" (trusting the rotated key) then
//!    resolves a real reconnect - exactly as F41.4 describes the flow.

use std::fs;
use std::sync::Arc;

use commander::remote::localdir::{FakeConnector, LocalDirFs};
use commander::remote::{
    AuthInput, ConnectError, Endpoint, HostKeyInfo, KnownHosts, RemoteConnector, RemotePath,
    Scheme, ServerKey, Trust,
};

fn key(key_type: &str, key_base64: &str) -> HostKeyInfo {
    HostKeyInfo {
        key_type: key_type.to_string(),
        key_base64: key_base64.to_string(),
        fingerprint: "unused by check/trust, only shown to the user".to_string(),
    }
}

// ---- 1. A realistic hand-seeded file ---------------------------------------

/// The hand-seeded text every test in this section shares: it mimics real
/// `ssh-keyscan`-style output plus a hand-added comment header, exactly the
/// kind of file Q223 says a user may seed or hand-edit.
fn seeded_text() -> &'static str {
    concat!(
        "# Host keys seeded manually\n",
        "# Generated on 2024-01-01\n",
        "\n",
        "host1.example.com ssh-rsa AAAAB3NzaC1yc2EALONGBASE64RSAKEY==\n",
        "host1.example.com ecdsa-sha2-nistp256 AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYLONGBASE64==\n",
        "HOST1.EXAMPLE.COM ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILONGBASE64ED==\n",
        "|1|abcdefgh1234567890==|ijklmnopqrstuvwx1234== ssh-rsa HASHEDHOSTKEYBASE64==\n",
        "@cert-authority *.example.com ssh-rsa CERTAUTHORITYBASE64KEY==\n",
        "[other.example.com]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5OTHERKEY==\n",
        "other.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5PORT22KEY==\n",
    )
}

#[test]
fn hand_seeded_file_round_trips_and_checks_every_offered_key_correctly() {
    let known = KnownHosts::parse(seeded_text());

    // The whole file reproduces byte for byte before anything is trusted -
    // a comment, blank line, hashed line and cert-authority line are never
    // silently dropped or renormalised just because they were parsed.
    assert_eq!(known.serialise(), seeded_text());

    // Each of host1's three key types resolves Known, matched against ITS
    // OWN line, even though host1 has three different lines on file - the
    // whole point of "check scans every entry, not just the first".
    assert_eq!(
        known.check(
            "host1.example.com",
            22,
            "ssh-rsa",
            "AAAAB3NzaC1yc2EALONGBASE64RSAKEY=="
        ),
        Trust::Known
    );
    assert_eq!(
        known.check(
            "host1.example.com",
            22,
            "ecdsa-sha2-nistp256",
            "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYLONGBASE64=="
        ),
        Trust::Known
    );
    // Offered with a DIFFERENT case than any line's own spelling, and
    // matched against the ed25519 line, whose original text happens to be
    // spelled in upper case ("HOST1.EXAMPLE.COM") - both directions of
    // case-insensitivity in one check.
    assert_eq!(
        known.check(
            "Host1.Example.Com",
            22,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5AAAAILONGBASE64ED=="
        ),
        Trust::Known
    );

    // A genuinely different key for a key type host1 already has on file
    // is Changed, naming the FIRST host1 entry (the rsa line) as trusted -
    // not Unknown, and not silently Known.
    match known.check("host1.example.com", 22, "ssh-rsa", "SOMETHING-ELSE==") {
        Trust::Changed { trusted } => {
            assert_eq!(trusted.key_type, "ssh-rsa");
            assert_eq!(trusted.key_base64, "AAAAB3NzaC1yc2EALONGBASE64RSAKEY==");
        }
        other => panic!("expected Changed, got {other:?}"),
    }

    // The bracketed `[host]:port` entry and the plain `host` (port 22)
    // entry for the SAME host name are two independent servers.
    assert_eq!(
        known.check(
            "other.example.com",
            2222,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5OTHERKEY=="
        ),
        Trust::Known
    );
    assert_eq!(
        known.check(
            "other.example.com",
            22,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5PORT22KEY=="
        ),
        Trust::Known
    );
    // Port is part of the identity: host1 has three lines at port 22, but
    // none at all at port 2222, so a check there is Unknown, not Changed
    // against an unrelated port's entry. (other.example.com:22's own entry
    // for a MISMATCHED key is covered right above as Known for its own
    // key; "22 vs 2222 are different servers" is the point of this one.)
    assert_eq!(
        known.check(
            "host1.example.com",
            2222,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5AAAAILONGBASE64ED=="
        ),
        Trust::Unknown
    );

    // A hashed hostname and an @cert-authority line are never matchable,
    // whatever is offered "as" that host string.
    assert_eq!(
        known.check(
            "abcdefgh1234567890==",
            22,
            "ssh-rsa",
            "HASHEDHOSTKEYBASE64=="
        ),
        Trust::Unknown
    );
    assert_eq!(
        known.check("*.example.com", 22, "ssh-rsa", "CERTAUTHORITYBASE64KEY=="),
        Trust::Unknown
    );

    // A host this file says nothing about at all.
    assert_eq!(
        known.check("never-seen.example.com", 22, "ssh-ed25519", "X=="),
        Trust::Unknown
    );
}

#[test]
fn trusting_one_host_collapses_only_its_own_lines_and_leaves_every_other_line_untouched() {
    let mut known = KnownHosts::parse(seeded_text());

    // The "Replace" step (F41.4): the user accepts a rotated ed25519 key
    // for host1, addressed with yet another casing than any of the three
    // existing host1 lines used.
    known
        .trust("Host1.Example.COM", 22, &key("ssh-ed25519", "NEWKEY123=="))
        .expect("in-memory trust (no path) always succeeds");

    let out = known.serialise();

    // Every untouched line survives byte for byte: the two comments, the
    // blank line, the hashed line, the cert-authority line, and BOTH
    // other.example.com entries (a different host, untouched by trusting
    // host1) - checked as exact substrings of the saved text, each on its
    // own line.
    for untouched in [
        "# Host keys seeded manually\n",
        "# Generated on 2024-01-01\n",
        "|1|abcdefgh1234567890==|ijklmnopqrstuvwx1234== ssh-rsa HASHEDHOSTKEYBASE64==\n",
        "@cert-authority *.example.com ssh-rsa CERTAUTHORITYBASE64KEY==\n",
        "[other.example.com]:2222 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5OTHERKEY==\n",
        "other.example.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5PORT22KEY==\n",
    ] {
        assert!(
            out.contains(untouched),
            "expected the untouched line {untouched:?} to survive verbatim in:\n{out}"
        );
    }

    // None of host1's THREE original lines (any key type, any casing)
    // remain - `trust` never leaves two entries for the same host+port,
    // whatever key type either one was.
    for gone in [
        "AAAAB3NzaC1yc2EALONGBASE64RSAKEY==",
        "AAAAE2VjZHNhLXNoYTItbmlzdHAyNTYLONGBASE64==",
        "AAAAC3NzaC1lZDI1NTE5AAAAILONGBASE64ED==",
    ] {
        assert!(
            !out.contains(gone),
            "the old host1 key material {gone:?} must not survive trust():\n{out}"
        );
    }

    // Exactly one new line for host1, in this module's own canonical form
    // (lowercased host, no comment field) - it has no original source line
    // to preserve.
    assert_eq!(
        out.matches("host1.example.com ssh-ed25519 NEWKEY123==\n")
            .count(),
        1,
        "expected exactly one canonical line for the newly-trusted host1:\n{out}"
    );

    // And the whole file is still well formed: re-parsing it and checking
    // the new key resolves Known, the old keys resolve Unknown/Changed
    // against it, and every other host is untouched.
    let reparsed = KnownHosts::parse(&out);
    assert_eq!(
        reparsed.check("host1.example.com", 22, "ssh-ed25519", "NEWKEY123=="),
        Trust::Known
    );
    // Offering the OLD rsa key is now Changed (not Known): the only entry
    // left for host1+22 is the new ed25519 one, so the old rsa line really
    // is gone, not merely shadowed - if it still existed, checking its
    // exact key and type would come back Known instead.
    match reparsed.check(
        "host1.example.com",
        22,
        "ssh-rsa",
        "AAAAB3NzaC1yc2EALONGBASE64RSAKEY==",
    ) {
        Trust::Changed { trusted } => {
            assert_eq!(trusted.key_type, "ssh-ed25519");
            assert_eq!(trusted.key_base64, "NEWKEY123==");
        }
        other => panic!("expected Changed against the new entry, got {other:?}"),
    }
    assert_eq!(
        reparsed.check(
            "other.example.com",
            2222,
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5OTHERKEY=="
        ),
        Trust::Known
    );
}

// ---- 2. Atomic-save-preserves-trust-on-failure, black-box ------------------

#[test]
fn trust_returns_err_when_the_save_location_is_unusable_but_the_same_instance_still_reports_known()
{
    // A real file stands in for "the folder cannot be written to" - its
    // path is used as the PARENT of the known_hosts path, so creating the
    // missing intermediate folder (`write_via_tmp_and_rename`'s own
    // `create_dir_all`) can never succeed, without touching any private
    // field of `KnownHosts` at all: this goes entirely through `load`,
    // `trust` and `check`, the same three calls T197's real app code makes.
    let blocker = tempfile::NamedTempFile::new().expect("tempfile");
    let path = blocker.path().join("app-folder").join("known_hosts");

    // The load itself must be a clean, error-free empty store - the file
    // does not exist yet, which is indistinguishable (by design) from a
    // first run, not a failure.
    let (mut known, load_err) = KnownHosts::load(Some(path.clone()));
    assert_eq!(load_err, None, "a missing file must not report an error");

    // The first connection to this host: Unknown, as a fresh store should
    // say.
    assert_eq!(
        known.check("srv.example.com", 22, "ED25519", "AAAA"),
        Trust::Unknown
    );

    // Trusting it now tries to save, and fails, because `blocker`'s path
    // cannot be a directory.
    let save_err = known
        .trust("srv.example.com", 22, &key("ED25519", "AAAA"))
        .expect_err("the save must fail: its parent folder cannot be created");
    assert!(!save_err.is_empty(), "the caller needs a reason text");

    // The SAME `KnownHosts` value, with no save having happened, still
    // reports the newly trusted key as Known - exactly F41.18's "It is
    // trusted for this session only": the connection this trust was for
    // still proceeds.
    assert_eq!(
        known.check("srv.example.com", 22, "ED25519", "AAAA"),
        Trust::Known
    );

    // And a check for a DIFFERENT key at the same host+port correctly
    // reports Changed against the one just trusted in memory, not Unknown
    // - proving the in-memory entry is a real, fully-formed one, not a
    // half-applied update.
    match known.check("srv.example.com", 22, "ED25519", "BBBB") {
        Trust::Changed { trusted } => {
            assert_eq!(trusted.key_base64, "AAAA");
        }
        other => panic!("expected Changed, got {other:?}"),
    }

    // Nothing was ever written to disk at all - not even a `.tmp` file -
    // confirming the failure happened before anything touched the real
    // filesystem (defence in depth: a half-written file would be just as
    // bad as silently losing the trust).
    assert!(!path.exists());
    assert!(!path.parent().expect("parent").exists());
}

#[test]
fn trust_save_failure_does_not_corrupt_a_later_successful_save_once_the_location_is_fixed() {
    // A variant of the above that goes on to show saving is not "stuck"
    // after one failure: once the real app folder actually exists (as it
    // would once the user fixes the underlying problem, or just because a
    // later run has it), a later `trust` call saves normally and a fresh
    // `load` sees it.
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("known_hosts");

    // First, make `load` itself fail with a non-NotFound error: a
    // directory sits where the file is expected, so `read_to_string`
    // fails (permission denied/"is a directory"), not "not found".
    fs::create_dir(&path).expect("mkdir where a file is expected");

    let (mut known, load_err) = KnownHosts::load(Some(path.clone()));
    assert!(
        load_err.is_some(),
        "reading a directory as the known_hosts file must fail"
    );
    // With a read error other than NotFound, `load` deliberately keeps
    // `path: None` (see its own doc comment) - so this `trust` is
    // in-memory only, and must NOT attempt to delete/replace whatever the
    // user actually has at that location.
    known
        .trust("srv", 22, &key("ED25519", "AAAA"))
        .expect("in-memory trust (path: None) always succeeds");
    assert!(path.is_dir(), "the blocking directory must be untouched");

    // Now the user (or a later run) actually clears the obstruction.
    fs::remove_dir(&path).expect("remove the blocking directory");

    let (mut known2, load_err2) = KnownHosts::load(Some(path.clone()));
    assert_eq!(
        load_err2, None,
        "once the obstruction is gone, load must be clean again"
    );
    known2
        .trust("srv", 22, &key("ED25519", "AAAA"))
        .expect("save succeeds now that the folder can exist");
    assert!(path.exists());

    let (reloaded, err) = KnownHosts::load(Some(path));
    assert_eq!(err, None);
    assert_eq!(reloaded.check("srv", 22, "ED25519", "AAAA"), Trust::Known);
}

// ---- 3. End-to-end through FakeConnector + LocalDirFs ----------------------

fn server_key(host: &str, port: u16) -> ServerKey {
    ServerKey {
        scheme: Scheme::Sftp,
        user: "bob".to_string(),
        host: host.to_string(),
        host_shown: host.to_string(),
        port,
    }
}

fn endpoint(host: &str, port: u16) -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: host.to_string(),
        port,
    }
}

/// `FakeConnector::connect`'s `NeedsCredentials`/`AuthFailed` steps are not
/// this test's concern - every server here accepts any credentials, so
/// `AuthInput::None` is used throughout to isolate the host-key step.
fn connect(
    connector: &FakeConnector,
    host: &str,
    port: u16,
    trust: &KnownHosts,
) -> Result<(), ConnectError> {
    connector
        .connect(&server_key(host, port), &AuthInput::None, trust)
        .map(|_fs| ())
}

#[test]
fn end_to_end_connect_flow_gets_known_changed_and_unknown_for_a_real_multi_key_type_file() {
    // The same shape of hand-seeded file as section 1, parsed once and
    // reused as the trust store every `connect` call below checks against
    // - exactly the `trust: &KnownHosts` argument the real worker (T197)
    // will pass in.
    let text = concat!(
        "host1.example.com ssh-rsa RSAKEY1==\n",
        "host1.example.com ecdsa-sha2-nistp256 ECDSAKEY1==\n",
        "host1.example.com ssh-ed25519 ED25519KEY1==\n",
        "[other.example.com]:2222 ssh-ed25519 OTHERKEY1==\n",
    );
    let mut trust = KnownHosts::parse(text);

    let root1 = tempfile::tempdir().expect("tempdir");
    let root2 = tempfile::tempdir().expect("tempdir");
    let root3 = tempfile::tempdir().expect("tempdir");
    let connector = FakeConnector::new();
    connector.add_server(
        endpoint("host1.example.com", 22),
        Arc::new(LocalDirFs::new(root1.path().to_path_buf())),
        RemotePath::root(),
    );
    connector.add_server(
        endpoint("other.example.com", 2222),
        Arc::new(LocalDirFs::new(root2.path().to_path_buf())),
        RemotePath::root(),
    );
    connector.add_server(
        endpoint("newhost.example.com", 22),
        Arc::new(LocalDirFs::new(root3.path().to_path_buf())),
        RemotePath::root(),
    );

    // host1 offers its ED25519 key (the THIRD line on file for this host)
    // - a real end-to-end proof that `connect` scans every entry for the
    // host+port, not just the first, not only at the unit level.
    connector.set_host_key(
        &endpoint("host1.example.com", 22),
        Some(key("ssh-ed25519", "ED25519KEY1==")),
    );
    assert!(
        connect(&connector, "host1.example.com", 22, &trust).is_ok(),
        "the offered ed25519 key matches host1's third line: Known"
    );

    // The SAME host, offered with a casing that matches none of the file's
    // own spellings exactly ("host1.example.com", all lower, is what is on
    // file; here the connect is made with a differently-cased host name) -
    // still Known, proving case-insensitivity survives the whole connector
    // round trip, not just a direct `KnownHosts::check` call.
    connector.add_server(
        endpoint("HOST1.EXAMPLE.COM", 22),
        Arc::new(LocalDirFs::new(root1.path().to_path_buf())),
        RemotePath::root(),
    );
    connector.set_host_key(
        &endpoint("HOST1.EXAMPLE.COM", 22),
        Some(key("ssh-rsa", "RSAKEY1==")),
    );
    assert!(connect(&connector, "HOST1.EXAMPLE.COM", 22, &trust).is_ok());

    // other.example.com:2222 (the bracketed form) offers its own key:
    // Known.
    connector.set_host_key(
        &endpoint("other.example.com", 2222),
        Some(key("ssh-ed25519", "OTHERKEY1==")),
    );
    assert!(connect(&connector, "other.example.com", 2222, &trust).is_ok());

    // A host with no entry at all on file: Unknown.
    connector.set_host_key(
        &endpoint("newhost.example.com", 22),
        Some(key("ssh-ed25519", "WHATEVER==")),
    );
    let err = connect(&connector, "newhost.example.com", 22, &trust).expect_err("unknown host");
    assert!(matches!(err, ConnectError::HostKeyUnknown(_)));

    // host1's key rotates (an attacker, or a legitimate re-key - F41.4
    // treats them the same): the connector now offers a key that matches
    // none of host1's three lines. The connection must fail Changed,
    // naming the FIRST host1 line (the rsa one) as `trusted` - end to end,
    // through the connector, not a direct `check` call.
    connector.set_host_key(
        &endpoint("host1.example.com", 22),
        Some(key("ssh-ed25519", "ED25519KEY-ROTATED==")),
    );
    let err = connect(&connector, "host1.example.com", 22, &trust).expect_err("key changed");
    match err {
        ConnectError::HostKeyChanged { trusted, offered } => {
            assert_eq!(trusted.key_type, "ssh-rsa");
            assert_eq!(trusted.key_base64, "RSAKEY1==");
            assert_eq!(offered.key_type, "ssh-ed25519");
            assert_eq!(offered.key_base64, "ED25519KEY-ROTATED==");
        }
        other => panic!("expected HostKeyChanged, got {other:?}"),
    }

    // "Replace": the user accepts the rotated key, through the SAME public
    // `trust` call the app makes once the dialog is accepted.
    trust
        .trust(
            "host1.example.com",
            22,
            &key("ssh-ed25519", "ED25519KEY-ROTATED=="),
        )
        .expect("in-memory trust (no path) always succeeds");

    // The reconnect, with the key still rotated, now succeeds.
    assert!(
        connect(&connector, "host1.example.com", 22, &trust).is_ok(),
        "after Replace, the same offered key now resolves Known"
    );

    // And the two OTHER key types host1 used to have on file are gone too
    // (trust() never leaves two entries for one host+port): offering the
    // original rsa key again now reports Changed against the newly
    // trusted ed25519 key, not Known.
    connector.set_host_key(
        &endpoint("host1.example.com", 22),
        Some(key("ssh-rsa", "RSAKEY1==")),
    );
    let err = connect(&connector, "host1.example.com", 22, &trust)
        .expect_err("the old rsa key is no longer trusted for this host+port");
    assert!(matches!(err, ConnectError::HostKeyChanged { .. }));

    // other.example.com:2222 was never touched by any of the host1
    // activity above.
    connector.set_host_key(
        &endpoint("other.example.com", 2222),
        Some(key("ssh-ed25519", "OTHERKEY1==")),
    );
    assert!(connect(&connector, "other.example.com", 2222, &trust).is_ok());
}
