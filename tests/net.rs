//! Tests for the pure parts of the `net` module (F23, T66).
//!
//! No test contacts a server. Everything here runs on every OS; the few
//! Windows-only cases are `#[cfg(windows)]`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use commander::net::windows::classify_windows_error;
use commander::net::{
    looks_like_unc, net_error_message, parse_unc, split_user, timeout_message, Credentials, Mount,
    Mounts, NetBackend, NetError, NoNetBackend, ShareName, UncPath, NET_TIMEOUT,
};

fn share(server: &str, name: &str) -> ShareName {
    ShareName {
        server: server.to_string(),
        share: name.to_string(),
    }
}

fn ok(text: &str) -> UncPath {
    match parse_unc(text) {
        Ok(unc) => unc,
        Err(e) => panic!("expected {text:?} to parse, got error {e:?}"),
    }
}

fn folders(unc: &UncPath) -> Vec<&str> {
    unc.rest.iter().map(String::as_str).collect()
}

// ---- F23.1: UNC parsing ----------------------------------------------------

#[test]
fn share_root_without_and_with_trailing_separator() {
    for text in [r"\\srv\share", r"\\srv\share\"] {
        let unc = ok(text);
        assert_eq!(unc.share, share("srv", "share"), "{text}");
        assert!(unc.rest.is_empty(), "{text}");
        assert_eq!(unc.display(), r"\\srv\share\", "{text}");
    }
}

#[test]
fn nested_folders_are_kept_in_order() {
    let unc = ok(r"\\srv\share\docs\2026");
    assert_eq!(folders(&unc), ["docs", "2026"]);
    assert_eq!(unc.display(), r"\\srv\share\docs\2026");
}

#[test]
fn quoted_path_with_space_in_share() {
    let unc = ok(r#""\\srv\my share\x""#);
    assert_eq!(unc.share, share("srv", "my share"));
    assert_eq!(folders(&unc), ["x"]);
}

#[test]
fn trimmed_and_quoted_text_is_accepted() {
    let unc = ok(r#"   "\\srv\share\docs"  "#);
    assert_eq!(unc.share, share("srv", "share"));
    assert_eq!(folders(&unc), ["docs"]);
}

#[test]
fn dot_dot_folds_and_stops_at_share_root() {
    assert_eq!(folders(&ok(r"\\srv\share\docs\..\..\x")), ["x"]);
    assert!(ok(r"\\srv\share\..\..").rest.is_empty());
}

#[test]
fn dot_folders_are_dropped() {
    assert_eq!(folders(&ok(r"\\srv\share\.\docs\")), ["docs"]);
}

#[test]
fn repeated_separators_count_as_one() {
    let unc = ok(r"\\srv\\share");
    assert_eq!(unc.share, share("srv", "share"));
    assert!(unc.rest.is_empty());
}

#[test]
fn ip_address_server_and_dollar_share() {
    let unc = ok(r"\\10.0.0.5\data$");
    assert_eq!(unc.share, share("10.0.0.5", "data$"));
}

#[test]
fn forward_slash_separates_folders_on_every_os() {
    let unc = ok(r"\\srv\share/docs");
    assert_eq!(folders(&unc), ["docs"]);
}

#[test]
fn letter_case_is_kept_as_typed() {
    let unc = ok(r"\\SRV\Share\Docs");
    assert_eq!(unc.share.server, "SRV");
    assert_eq!(unc.share.share, "Share");
    assert_eq!(unc.display(), r"\\SRV\Share\Docs");
}

#[test]
fn server_without_share_gives_share_missing_message() {
    let expected = "Type a share name after the server, for example \\\\srv\\share. \
Browsing a server's shares is not supported.";
    assert_eq!(parse_unc(r"\\srv").unwrap_err(), expected);
    assert_eq!(parse_unc(r"\\srv\").unwrap_err(), expected);
}

#[test]
fn not_supported_forms_are_rejected() {
    let rejected = [
        r"\\",
        r"\\\x",
        r"\\?\C:\x",
        r"\\.\pipe\x",
        r"\\srv\..",
        r"\\srv\.",
        r"\\..\share",
    ];
    for text in rejected {
        let err = parse_unc(text).unwrap_err();
        assert_eq!(
            err,
            format!("\"{text}\" is not a supported network path."),
            "{text}"
        );
    }
}

#[test]
fn not_supported_message_uses_the_quoted_text() {
    let err = parse_unc(r#""\\?\C:\x""#).unwrap_err();
    assert_eq!(err, r#""\\?\C:\x" is not a supported network path."#);
}

#[test]
fn path_without_unc_prefix_is_rejected() {
    assert!(parse_unc(r"C:\x").is_err());
    assert!(parse_unc("").is_err());
}

#[cfg(windows)]
#[test]
fn forward_slashes_are_unc_on_windows() {
    assert!(looks_like_unc("//srv/share"));
    let unc = ok("//srv/share/docs");
    assert_eq!(unc.share, share("srv", "share"));
    assert_eq!(folders(&unc), ["docs"]);
}

#[cfg(windows)]
#[test]
fn mixed_separators_are_unc_on_windows() {
    for text in [r"/\srv\share\docs", r"\/srv/share/docs"] {
        assert!(looks_like_unc(text), "{text}");
        let unc = ok(text);
        assert_eq!(unc, ok(r"\\srv\share\docs"), "{text}");
        assert_eq!(folders(&unc), ["docs"], "{text}");
    }
    assert!(looks_like_unc(r"\/srv/share"));
    let root = ok(r"\/srv/share");
    assert_eq!(root.share, share("srv", "share"));
    assert!(root.rest.is_empty());
}

#[cfg(not(windows))]
#[test]
fn mixed_separators_are_not_unc_off_windows() {
    assert!(!looks_like_unc(r"/\srv\share"));
    assert!(!looks_like_unc(r"\/srv/share"));
}

#[cfg(not(windows))]
#[test]
fn forward_slashes_are_not_unc_off_windows() {
    assert!(!looks_like_unc("//srv/share/docs"));
}

// ---- F23.1: looks_like_unc -------------------------------------------------

#[test]
fn looks_like_unc_handles_quotes_and_spaces() {
    assert!(looks_like_unc(r"\\srv\share"));
    assert!(looks_like_unc(r"   \\srv\share  "));
    assert!(looks_like_unc(r#""\\srv\my share\x""#));
    assert!(looks_like_unc(r"\\?\C:\x"));
    assert!(!looks_like_unc(r"C:\x"));
    assert!(!looks_like_unc(r"\srv\share"));
    assert!(!looks_like_unc(""));
}

// ---- F23.5: split_user and Credentials -------------------------------------

#[test]
fn split_user_takes_domain_before_backslash() {
    assert_eq!(split_user(r"D\u"), (Some("D"), "u"));
    assert_eq!(split_user("u@d.com"), (None, "u@d.com"));
    assert_eq!(split_user("u"), (None, "u"));
}

#[test]
fn credentials_debug_never_prints_the_password() {
    let creds = Credentials {
        user: "bob".to_string(),
        password: "pw".to_string(),
    };
    let text = format!("{creds:?}");
    assert!(text.contains("bob"), "{text}");
    assert!(!text.contains("pw"), "{text}");
}

// ---- F23.8: error texts ----------------------------------------------------

#[test]
fn net_error_messages_match_f23_8() {
    let s = share("srv", "share");
    assert_eq!(
        net_error_message(&NetError::Unreachable("no route".into()), &s),
        r#"Cannot reach the server "srv": no route"#
    );
    assert_eq!(
        net_error_message(&NetError::Unreachable(String::new()), &s),
        r#"Cannot reach the server "srv""#
    );
    assert_eq!(
        net_error_message(&NetError::NoShare, &s),
        r#"The share "\\srv\share" does not exist."#
    );
    assert_eq!(
        net_error_message(&NetError::CredentialConflict, &s),
        "Windows is already connected to the server \"srv\" with a different user name. \
Close that connection first, or use the same user name."
    );
    assert_eq!(
        net_error_message(&NetError::Other("boom".into()), &s),
        r#"Cannot open "\\srv\share\": boom"#
    );
    assert_eq!(
        net_error_message(&NetError::AccessDenied("denied".into()), &s),
        r#"Cannot open "\\srv\share\": denied"#
    );
    assert_eq!(
        net_error_message(&NetError::AccessDenied(String::new()), &s),
        r#"Cannot open "\\srv\share\""#
    );
    assert_eq!(
        net_error_message(&NetError::ToolMissing("full text".into()), &s),
        "full text"
    );
}

#[test]
fn timeout_message_matches_f23_9() {
    assert_eq!(NET_TIMEOUT.as_secs(), 20);
    assert_eq!(
        timeout_message("srv"),
        r#"The server "srv" did not respond within 20 seconds."#
    );
}

// ---- F23.1, F23.6: ShareName and UncPath -----------------------------------

#[test]
fn share_name_equality_ignores_case() {
    assert_eq!(share("SRV", "Share"), share("srv", "share"));
    assert_ne!(share("srv", "share"), share("srv", "other"));
    assert_eq!(share("srv", "share").root_text(), r"\\srv\share\");
}

#[test]
fn share_name_hash_agrees_with_eq() {
    fn hash_of(name: &ShareName) -> u64 {
        let mut hasher = DefaultHasher::new();
        name.hash(&mut hasher);
        hasher.finish()
    }
    let upper = share("SRV", "Share");
    let lower = share("srv", "share");
    assert_eq!(upper, lower);
    assert_eq!(hash_of(&upper), hash_of(&lower));
}

#[test]
fn uncpath_display_of_root_and_folders() {
    let root = ok(r"\\srv\share");
    assert_eq!(root.display(), r"\\srv\share\");
    assert_eq!(root.windows_path(), PathBuf::from(r"\\srv\share\"));
    assert_eq!(ok(r"\\srv\share\docs").display(), r"\\srv\share\docs");
}

// ---- Mount, NetBackend, NoNetBackend ---------------------------------------

fn mount(share: ShareName, root: &Path, owned: bool) -> Mount {
    Mount {
        share,
        local_root: root.to_path_buf(),
        owned,
    }
}

#[test]
fn mount_local_path_joins_folders_under_local_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let m = mount(share("srv", "share"), dir.path(), true);
    assert_eq!(m.local_path(&ok(r"\\srv\share")), dir.path().to_path_buf());
    assert_eq!(
        m.local_path(&ok(r"\\srv\share\docs\2026")),
        dir.path().join("docs").join("2026")
    );
}

#[test]
fn mounts_display_path_inside_and_at_root() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), dir.path(), true));

    assert_eq!(mounts.display_path(dir.path()), r"\\srv\share\");
    let deep = dir.path().join("docs").join("2026");
    assert_eq!(mounts.display_path(&deep), r"\\srv\share\docs\2026");
}

#[test]
fn mounts_display_path_outside_is_unchanged() {
    let dir = tempfile::tempdir().expect("tempdir");
    let other = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), dir.path(), true));

    assert_eq!(
        mounts.display_path(other.path()),
        other.path().display().to_string()
    );
}

#[cfg(windows)]
#[test]
fn mounts_display_path_unchanged_for_unc_local_root() {
    let mut mounts = Mounts::default();
    mounts.add(mount(
        share("srv", "share"),
        Path::new(r"\\srv\share\"),
        false,
    ));
    let inside = Path::new(r"\\srv\share\docs\2026");
    assert_eq!(mounts.display_path(inside), r"\\srv\share\docs\2026");
    assert_eq!(
        mounts.display_path(Path::new(r"\\srv\share\")),
        r"\\srv\share\"
    );
}

#[test]
fn nested_mounts_use_the_deepest_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let deep_root = dir.path().join("deep");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "outer"), dir.path(), true));
    mounts.add(mount(share("srv", "inner"), &deep_root, true));

    let inside = deep_root.join("x");
    assert_eq!(
        mounts.containing(&inside).map(|m| &m.share),
        Some(&share("srv", "inner"))
    );
    assert_eq!(
        mounts
            .containing(&dir.path().join("other"))
            .map(|m| &m.share),
        Some(&share("srv", "outer"))
    );
    assert_eq!(mounts.share_root_of(&inside), Some(deep_root.clone()));
    assert_eq!(mounts.display_path(&inside), r"\\srv\inner\x");
    assert_eq!(
        mounts.display_path(&dir.path().join("other")),
        r"\\srv\outer\other"
    );
}

#[cfg(windows)]
#[test]
fn empty_mounts_treat_unc_paths_as_network() {
    let mounts = Mounts::default();
    let path = Path::new(r"\\srv\share\docs");
    assert!(mounts.is_network(path));
    assert_eq!(
        mounts.share_root_of(path),
        Some(PathBuf::from(r"\\srv\share\"))
    );
}

#[test]
fn mounts_to_local_for_open_and_closed_shares() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), dir.path(), true));

    assert_eq!(
        mounts.to_local(&ok(r"\\srv\share\docs")),
        Some(dir.path().join("docs"))
    );
    assert_eq!(mounts.to_local(&ok(r"\\srv\other\docs")), None);
}

#[test]
fn mounts_by_share_ignores_case() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), dir.path(), true));

    assert!(mounts.by_share(&share("SRV", "SHARE")).is_some());
    assert!(mounts.by_share(&share("srv", "other")).is_none());
}

#[test]
fn mounts_share_root_of_and_is_network() {
    let dir = tempfile::tempdir().expect("tempdir");
    let outside = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), dir.path(), true));

    let inside = dir.path().join("docs").join("2026");
    assert_eq!(
        mounts.share_root_of(&inside),
        Some(dir.path().to_path_buf())
    );
    assert_eq!(
        mounts.share_root_of(dir.path()),
        Some(dir.path().to_path_buf())
    );
    assert_eq!(mounts.share_root_of(outside.path()), None);

    assert!(mounts.is_network(&inside));
    assert!(mounts.is_network(dir.path()));
    assert!(!mounts.is_network(outside.path()));
}

#[test]
fn mounts_add_replaces_the_entry_for_the_same_share() {
    let first = tempfile::tempdir().expect("tempdir");
    let second = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), first.path(), true));
    mounts.add(mount(share("SRV", "Share"), second.path(), false));

    // `local_root` (and everything else) comes from the newer mount, but
    // `owned` is OR'd with the entry it replaces, not overwritten outright
    // (see `mounts_add_ors_owned_with_the_entry_it_replaces` below) - a
    // stale no-credentials `Open` result landing after a with-credentials
    // one already connected must not turn `owned: true` into `owned: false`
    // and leak the connection at exit.
    let found = mounts.by_share(&share("srv", "share")).expect("mount");
    assert_eq!(found.local_root, second.path());
    assert!(found.owned);
    assert_eq!(mounts.take_owned().len(), 1);
}

#[test]
fn mounts_add_ors_owned_with_the_entry_it_replaces() {
    let first = tempfile::tempdir().expect("tempdir");
    let second = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("srv", "share"), first.path(), true));
    mounts.add(mount(share("srv", "share"), second.path(), false));

    let found = mounts.by_share(&share("srv", "share")).expect("mount");
    assert!(found.owned);
    assert_eq!(mounts.take_owned().len(), 1);
}

#[test]
fn mounts_take_owned_returns_only_owned_mounts() {
    let owned_dir = tempfile::tempdir().expect("tempdir");
    let kept_dir = tempfile::tempdir().expect("tempdir");
    let mut mounts = Mounts::default();
    mounts.add(mount(share("a", "one"), owned_dir.path(), true));
    mounts.add(mount(share("b", "two"), kept_dir.path(), false));

    let owned = mounts.take_owned();
    assert_eq!(owned.len(), 1);
    assert_eq!(owned[0].share, share("a", "one"));
    assert!(mounts.by_share(&share("a", "one")).is_none());
    assert!(mounts.by_share(&share("b", "two")).is_some());
    assert!(mounts.take_owned().is_empty());
}

// ---- F23.11: classify_windows_error (5.9 "Backends" table, T72) -----------

#[test]
fn classify_windows_error_access_denied_codes() {
    for code in [5, 86, 1244, 1326, 1327, 1330, 1331, 1909] {
        assert!(
            matches!(
                classify_windows_error(code),
                Some(NetError::AccessDenied(_))
            ),
            "code {code} should classify as AccessDenied"
        );
    }
}

#[test]
fn classify_windows_error_unreachable_codes() {
    for code in [51, 53, 59, 64, 121, 1203, 1222, 1231, 1232] {
        assert!(
            matches!(classify_windows_error(code), Some(NetError::Unreachable(_))),
            "code {code} should classify as Unreachable"
        );
    }
}

#[test]
fn classify_windows_error_no_share_and_credential_conflict() {
    assert_eq!(classify_windows_error(67), Some(NetError::NoShare));
    assert_eq!(
        classify_windows_error(1219),
        Some(NetError::CredentialConflict)
    );
}

#[test]
fn classify_windows_error_unrecognised_code_is_none() {
    for code in [0, 1, 2, 3, 32] {
        assert_eq!(classify_windows_error(code), None, "code {code}");
    }
}

#[test]
fn no_net_backend_refuses_with_the_exact_message() {
    let backend = NoNetBackend;
    let result = backend.connect(&share("srv", "share"), None);
    assert_eq!(
        result,
        Err(NetError::Other(
            "Network shares are disabled in this build (no network backend configured)."
                .to_string()
        ))
    );

    let creds = Credentials {
        user: "bob".to_string(),
        password: "pw".to_string(),
    };
    assert!(backend
        .connect(&share("srv", "share"), Some(&creds))
        .is_err());

    // disconnect touches nothing and must not panic.
    let dir = tempfile::tempdir().expect("tempdir");
    backend.disconnect(&mount(share("srv", "share"), dir.path(), true));
    assert!(dir.path().is_dir());
}
