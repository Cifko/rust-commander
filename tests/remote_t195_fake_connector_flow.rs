//! Independent acceptance pass (tester role) over T195's `FakeConnector`
//! (`src/remote/localdir.rs`) scripting host keys, credentials and
//! `ConnectError`s "end to end for a realistic connect sequence" - the
//! angle the task asked for, as opposed to the programmer's own narrower,
//! one-concern-at-a-time unit tests in `localdir.rs`'s own test module.
//!
//! Updated for T196: `connect`'s host-key step now checks a real
//! `KnownHosts` (`src/remote/known_hosts.rs`) rather than a scripted
//! stand-in, so the "Trust"/"Replace" steps below call `KnownHosts::trust`
//! directly, exactly as the app does once a host-key dialog is accepted.
//!
//! This walks one simulated F41.24-style reconnect story for a single
//! server from start to finish, through `FakeConnector`, `LocalDirFs`,
//! `KnownHosts` and `Sessions` together, checking:
//! - the connect-time ordering `connect` itself documents (scripted error,
//!   then host key, then credentials) holds even when every later gate
//!   WOULD otherwise succeed, not just when they are left unscripted;
//! - trusting an offered key resolves `HostKeyUnknown`, and a later,
//!   DIFFERENT offered key is `HostKeyChanged` even with correct
//!   credentials supplied in the same call;
//! - a scripted `ConnectError` can be turned on and back off again on an
//!   already-otherwise-working server;
//! - `FakeConnector` routes purely by `Endpoint` (ignoring `ServerKey::user`
//!   for ROUTING), while the credentials it accepts are still compared as a
//!   whole `Credentials` value (including ITS OWN embedded user) - the two
//!   "user" concepts are independent;
//! - the returned session really works (a real `LocalDirFs` read/write) and
//!   `Sessions`' own insert/get/drop_session/close_all behave correctly
//!   across a drop-and-reconnect.

use std::sync::Arc;
use std::time::Duration;

use commander::net::Credentials;
use commander::remote::localdir::{FakeConnector, LocalDirFs};
use commander::remote::{
    AuthInput, ConnectError, Endpoint, HostKeyInfo, KnownHosts, RemoteConnector, RemoteFs,
    RemotePath, Scheme, ServerKey, Sessions,
};

fn endpoint() -> Endpoint {
    Endpoint {
        scheme: Scheme::Sftp,
        host: "srv".to_string(),
        port: 22,
    }
}

fn server_key(user: &str) -> ServerKey {
    ServerKey {
        scheme: Scheme::Sftp,
        user: user.to_string(),
        host: "srv".to_string(),
        host_shown: "srv".to_string(),
        port: 22,
    }
}

/// A distinct `key_base64` per `fingerprint` (T196: `KnownHosts::check`
/// compares key type and key material, not the caller's own fingerprint
/// text, so `k1`/`k2` below need genuinely different key material to be
/// told apart).
fn host_key(fingerprint: &str) -> HostKeyInfo {
    HostKeyInfo {
        key_type: "ED25519".to_string(),
        key_base64: format!("KEY-{fingerprint}"),
        fingerprint: fingerprint.to_string(),
    }
}

/// `Result::unwrap_err`/`expect_err` need `T: Debug`, which `Arc<dyn
/// RemoteFs>` is not - the same workaround `localdir.rs`'s own tests use,
/// written fresh here rather than imported (it is a private test helper,
/// not part of the public API).
fn expect_connect_err(result: Result<Arc<dyn RemoteFs>, ConnectError>) -> ConnectError {
    match result {
        Ok(_) => panic!("expected a ConnectError, got a working session"),
        Err(e) => e,
    }
}

#[test]
fn fake_connector_end_to_end_reconnect_story_with_sessions_and_a_real_backend() {
    let root = tempfile::tempdir().expect("tempdir");
    std::fs::create_dir_all(root.path().join("home").join("bob")).expect("mkdir home/bob");
    let local_fs = Arc::new(LocalDirFs::new(root.path().to_path_buf()));
    let home = RemotePath::root().child("home").child("bob");

    let connector = FakeConnector::new();
    connector.add_server(endpoint(), local_fs.clone(), home.clone());

    let k1 = host_key("SHA256:FIRSTKEY");
    let k2 = host_key("SHA256:SECONDKEY");
    let bob_creds = Credentials {
        user: "bob".to_string(),
        password: "s3cr3t".to_string(),
    };

    connector.set_host_key(&endpoint(), Some(k1.clone()));
    connector.require_credentials(&endpoint(), bob_creds.clone());

    // T196: a real `KnownHosts`, not `FakeConnector` itself, now holds the
    // trust `connect` checks against - exactly the argument the app's own
    // worker wiring (T197) will pass in.
    let mut trust = KnownHosts::default();

    // Step 1: nothing trusted yet -> HostKeyUnknown, even with no
    // credentials offered at all (the host-key gate comes first).
    let err = expect_connect_err(connector.connect(&server_key("bob"), &AuthInput::None, &trust));
    assert!(matches!(err, ConnectError::HostKeyUnknown(k) if *k == k1));

    // Step 2: the user accepts the dialog ("Trust") - the app's own
    // `known_hosts.trust(..)` call.
    trust.trust("srv", 22, &k1).expect("trust k1 (in memory)");

    // Step 3: host key now resolved, but no credentials given -> NeedsCredentials.
    let err = expect_connect_err(connector.connect(&server_key("bob"), &AuthInput::None, &trust));
    assert!(matches!(err, ConnectError::NeedsCredentials));

    // Step 4: a wrong password -> AuthFailed.
    let wrong = Credentials {
        user: "bob".to_string(),
        password: "wrong".to_string(),
    };
    let err = expect_connect_err(connector.connect(
        &server_key("bob"),
        &AuthInput::Password(wrong),
        &trust,
    ));
    assert!(matches!(err, ConnectError::AuthFailed));

    // Step 5: the right password -> a working session.
    let fs = connector
        .connect(
            &server_key("bob"),
            &AuthInput::Password(bob_creds.clone()),
            &trust,
        )
        .expect("connect with correct credentials");
    assert_eq!(fs.home().expect("home"), home);

    // Step 6: wire it into Sessions exactly as the real app would, and
    // confirm the map's own behaviour.
    let sessions = Sessions::new();
    sessions.insert(server_key("bob"), fs.clone());
    assert!(sessions.is_open(&server_key("bob")));
    let got = sessions.get(&server_key("bob")).expect("session present");
    assert!(Arc::ptr_eq(&got, &fs));

    // Step 7: the session is a REAL backend - round-trip a real file
    // through it, proving `FakeConnector` handed back something that
    // actually works, not just a stub.
    {
        use std::io::{Read, Write as _};
        let file = home.child("greeting.txt");
        let mut writer = fs.create(&file, 0, None).expect("create");
        writer
            .write_all(b"hello from the fake server")
            .expect("write_all");
        writer.finish().expect("finish");

        let mut reader = fs.open_read(&file).expect("open_read");
        let mut content = Vec::new();
        reader.read_to_end(&mut content).expect("read_to_end");
        assert_eq!(content, b"hello from the fake server");
    }

    // Step 8: "connection lost" - the app drops the session.
    sessions.drop_session(&server_key("bob"));
    assert!(!sessions.is_open(&server_key("bob")));
    assert!(sessions.get(&server_key("bob")).is_none());

    // Step 9: meanwhile the server's host key rotated. Reconnecting with
    // CORRECT credentials must still fail HostKeyChanged - the host-key
    // gate is checked before credentials are even looked at, so a right
    // password cannot paper over an unresolved key change.
    connector.set_host_key(&endpoint(), Some(k2.clone()));
    let err = expect_connect_err(connector.connect(
        &server_key("bob"),
        &AuthInput::Password(bob_creds.clone()),
        &trust,
    ));
    assert!(matches!(
        err,
        ConnectError::HostKeyChanged { trusted, offered }
            if trusted.key_type == k1.key_type && trusted.key_base64 == k1.key_base64
                && *offered == k2
    ));

    // Step 10: "Replace" - trust the new key - then the same correct
    // credentials succeed again.
    trust.trust("srv", 22, &k2).expect("trust k2 (in memory)");
    let fs2 = connector
        .connect(
            &server_key("bob"),
            &AuthInput::Password(bob_creds.clone()),
            &trust,
        )
        .expect("connect after trusting the rotated key");
    sessions.insert(server_key("bob"), fs2.clone());
    assert!(sessions.is_open(&server_key("bob")));

    // Step 11: a scripted outright ConnectError pre-empts an otherwise
    // fully working server (host key trusted, credentials correct), and
    // clearing it again restores normal connecting.
    connector.script_error(&endpoint(), Some(ConnectError::Timeout));
    let err = expect_connect_err(connector.connect(
        &server_key("bob"),
        &AuthInput::Password(bob_creds.clone()),
        &trust,
    ));
    assert!(matches!(err, ConnectError::Timeout));

    connector.script_error(&endpoint(), None);
    assert!(connector
        .connect(
            &server_key("bob"),
            &AuthInput::Password(bob_creds.clone()),
            &trust,
        )
        .is_ok());

    // Step 12: routing is by Endpoint only (ignoring ServerKey::user) - a
    // DIFFERENT ServerKey::user ("alice") still reaches the same server and
    // succeeds, as long as the AuthInput's own Credentials match what was
    // required - which is a value compare on the WHOLE Credentials struct,
    // including its own embedded user, independent of ServerKey::user.
    assert!(connector
        .connect(
            &server_key("alice"),
            &AuthInput::Password(bob_creds.clone()),
            &trust,
        )
        .is_ok());
    let alice_creds = Credentials {
        user: "alice".to_string(),
        password: "s3cr3t".to_string(),
    };
    let err = expect_connect_err(connector.connect(
        &server_key("alice"),
        &AuthInput::Password(alice_creds),
        &trust,
    ));
    assert!(
        matches!(err, ConnectError::AuthFailed),
        "the same server is reached whichever ServerKey::user connects, but the \
         scripted Credentials value (user included) must still match exactly"
    );

    // Step 13: tidy up - `Sessions::close_all` hands back every open
    // session for the caller to close, draining the map.
    let closed = sessions.close_all();
    assert_eq!(closed.len(), 1);
    assert!(Arc::ptr_eq(&closed[0], &fs2));
    assert!(!sessions.is_open(&server_key("bob")));

    // `shutdown` budgets are recorded too (the session map's own
    // lifecycle neighbour in this same "Test seam").
    connector.shutdown(Duration::from_millis(250));
    assert_eq!(connector.shutdowns(), vec![Duration::from_millis(250)]);

    // Every connect attempt made along the way was recorded, in order,
    // with the credentials it was actually given.
    assert_eq!(connector.connects().len(), 10);
}
