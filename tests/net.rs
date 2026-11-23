//! Tests for the pure parts of the `net` module (F23, T66).
//!
//! No test contacts a server. Everything here runs on every OS; the few
//! Windows-only cases are `#[cfg(windows)]`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use commander::net::linux::{
    classify_gio_error, classify_mount_failure, gio_answers, gio_uri, parse_gio_local_path,
};
use commander::net::windows::{classify_windows_error, share_name_from_remote};
use commander::net::{
    join_server, looks_like_unc, net_error_message, no_shares_message, parse_unc, parse_unc_target,
    server_of_path, share_entries, share_list_error_message, split_user, timeout_message,
    Credentials, Mount, Mounts, NetBackend, NetError, NoNetBackend, ShareName, UncPath, UncTarget,
    NET_TIMEOUT,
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
    // Shortened since T79 (F23.14): a bare server now lists shares rather
    // than always being rejected, so `parse_unc`'s text (reached only when a
    // caller still wants a share specifically) drops the old "browsing is
    // not supported" sentence.
    let expected = "Type a share name after the server, for example \\\\srv\\share.";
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

// ---- F23.14: parse_unc_target, server_of_path, join_server ----------------

#[test]
fn parse_unc_target_gives_server_for_a_bare_server() {
    for text in [r"\\srv", r"\\srv\", r"\\srv\\", r#""\\srv""#] {
        assert_eq!(
            parse_unc_target(text),
            Ok(UncTarget::Server("srv".to_string())),
            "{text}"
        );
    }
    // The letter case is kept as typed.
    assert_eq!(
        parse_unc_target(r" \\SRV "),
        Ok(UncTarget::Server("SRV".to_string()))
    );
}

#[cfg(windows)]
#[test]
fn parse_unc_target_gives_server_for_double_forward_slash_on_windows() {
    assert_eq!(
        parse_unc_target("//srv"),
        Ok(UncTarget::Server("srv".to_string()))
    );
}

#[test]
fn parse_unc_target_gives_path_for_a_full_unc_path() {
    assert_eq!(
        parse_unc_target(r"\\srv\share\x"),
        Ok(UncTarget::Path(ok(r"\\srv\share\x")))
    );
}

#[test]
fn parse_unc_target_rejects_not_supported_forms() {
    for text in [r"\\", r"\\\x", r"\\?", r"\\.", r"\\..", r"\\?\C:\x"] {
        let err = parse_unc_target(text).unwrap_err();
        assert_eq!(
            err,
            format!("\"{text}\" is not a supported network path."),
            "{text}"
        );
    }
}

// An empty, or merely whitespace, text has no UNC prefix at all, so it must
// be rejected rather than treated as a (nonsensical) empty-name server.
#[test]
fn parse_unc_target_rejects_empty_and_non_unc_text() {
    for text in ["", "   ", "srv", r"C:\x"] {
        assert!(parse_unc_target(text).is_err(), "{text}");
    }
}

#[test]
fn server_of_path_matches_a_bare_server_only() {
    assert_eq!(server_of_path(Path::new(r"\\srv")), Some("srv".to_string()));
    for text in [
        r"\\srv\share\",
        r"\\srv\share",
        r"C:\x",
        r"\\",
        r"\\?",
        r"\\.",
        r"\\..",
        "srv",
        "",
    ] {
        assert_eq!(server_of_path(Path::new(text)), None, "{text}");
    }
}

#[test]
fn join_server_folds_relative_text_under_the_server() {
    assert_eq!(
        join_server("srv", "share"),
        Some(r"\\srv\share".to_string())
    );
    assert_eq!(
        join_server("srv", r"share\docs"),
        Some(r"\\srv\share\docs".to_string())
    );
    assert_eq!(
        join_server("srv", r"\share"),
        Some(r"\\srv\share".to_string())
    );
    assert_eq!(
        join_server("srv", r"a\.\b\..\c"),
        Some(r"\\srv\a\c".to_string())
    );
    for text in ["..", ".", r"x\..", ""] {
        assert_eq!(join_server("srv", text), None, "{text}");
    }
}

#[cfg(windows)]
#[test]
fn join_server_treats_forward_slash_as_backslash_on_windows() {
    assert_eq!(
        join_server("srv", "share/docs"),
        Some(r"\\srv\share\docs".to_string())
    );
}

// `/` is a plain character off Windows (5.11 "`/` counts as `\` on Windows" is
// Windows-only), so `share/docs` is one folder name, not two.
#[cfg(not(windows))]
#[test]
fn join_server_keeps_forward_slash_as_a_plain_character_off_windows() {
    assert_eq!(
        join_server("srv", "share/docs"),
        Some(r"\\srv\share/docs".to_string())
    );
}

// A `join_server` result is exactly the UNC text `open_typed_path` (T80) will
// feed straight back into `parse_unc_target`, so the two pure functions must
// agree: the share and the folders beneath it must come out exactly as
// `join_server` folded them, for both a bare share and a nested one.
#[test]
fn join_server_result_reparses_as_the_expected_unc_target() {
    let text = join_server("srv", r"a\..\b\c").expect("some");
    assert_eq!(text, r"\\srv\b\c");
    assert_eq!(
        parse_unc_target(&text),
        Ok(UncTarget::Path(ok(r"\\srv\b\c")))
    );

    let root_only = join_server("srv", "share").expect("some");
    assert_eq!(
        parse_unc_target(&root_only),
        Ok(UncTarget::Path(ok(r"\\srv\share")))
    );
}

// ---- F23.14: share_entries, share_list_error_message, no_shares_message ---

#[test]
fn share_entries_drops_dollar_shares_and_duplicates_then_sorts() {
    let names = [
        "share", "C$", "ADMIN$", "Music", "private", "IPC$", "SHARE", "",
    ]
    .map(str::to_string);
    let entries = share_entries(&names);
    let shown: Vec<&str> = entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(shown, ["Music", "private", "share"]);
    assert!(entries
        .iter()
        .all(|e| e.kind == commander::fs::EntryKind::Dir));
}

// Dedup must fold full Unicode case, like `sort_entries` does, not just ASCII
// (`eq_ignore_ascii_case` would miss this pair).
#[test]
fn share_entries_drops_non_ascii_case_insensitive_duplicates() {
    let names = ["Ärger", "ärger"].map(str::to_string);
    let entries = share_entries(&names);
    let shown: Vec<&str> = entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(shown, ["Ärger"]);
}

// A share name that is *only* `$` still ends with `$` and must be dropped
// like any other `$`-suffixed name (Q110) - not just names with a prefix
// before the `$`.
#[test]
fn share_entries_drops_a_share_named_only_dollar() {
    let names = ["$".to_string(), "share".to_string()];
    let entries = share_entries(&names);
    let shown: Vec<&str> = entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(shown, ["share"]);
}

// `$` has no upper/lower case, but a lowercase admin-style share name ending
// in `$` must be filtered exactly like the uppercase `ADMIN$`/`C$` examples
// already covered above - the filter must not be accidentally case-sensitive
// on the rest of the name.
#[test]
fn share_entries_drops_dollar_shares_regardless_of_the_names_case() {
    let names = ["admin$".to_string(), "c$".to_string(), "Docs".to_string()];
    let entries = share_entries(&names);
    let shown: Vec<&str> = entries.iter().map(|e| e.display_name()).collect();
    assert_eq!(shown, ["Docs"]);
}

// A very long share list (e.g. a large NAS) must still filter, dedup and
// sort correctly with no panic - `share_entries`'s dedup scan is O(n^2), so
// this also guards against that becoming a correctness trap, not just a
// performance one, for a realistic-sized list.
#[test]
fn share_entries_handles_a_very_long_list() {
    let mut names: Vec<String> = Vec::new();
    for i in 0..500 {
        names.push(format!("share{i:04}"));
    }
    // A duplicate (different case) and a `$` share thrown in among the rest.
    names.push("SHARE0001".to_string());
    names.push("admin$".to_string());

    let entries = share_entries(&names);
    assert_eq!(entries.len(), 500);
    let shown: Vec<&str> = entries.iter().map(|e| e.display_name()).collect();
    let mut expected: Vec<String> = (0..500).map(|i| format!("share{i:04}")).collect();
    expected.sort_by_key(|n| n.to_lowercase());
    assert_eq!(shown, expected);
    assert!(entries
        .iter()
        .all(|e| e.kind == commander::fs::EntryKind::Dir));
}

#[test]
fn share_list_error_message_matches_f23_14() {
    assert_eq!(
        share_list_error_message(&NetError::Unreachable("no route".into()), "srv"),
        r#"Cannot reach the server "srv": no route"#
    );
    assert_eq!(
        share_list_error_message(&NetError::Unreachable(String::new()), "srv"),
        r#"Cannot reach the server "srv""#
    );
    assert_eq!(
        share_list_error_message(&NetError::CredentialConflict, "srv"),
        "Windows is already connected to the server \"srv\" with a different user name. \
Close that connection first, or use the same user name."
    );
    assert_eq!(
        share_list_error_message(&NetError::ToolMissing("full text".into()), "srv"),
        "full text"
    );
    assert_eq!(
        share_list_error_message(&NetError::AccessDenied("denied".into()), "srv"),
        r#"Cannot list the shares of "\\srv": denied"#
    );
    assert_eq!(
        share_list_error_message(&NetError::AccessDenied(String::new()), "srv"),
        r#"Cannot list the shares of "\\srv""#
    );
    assert_eq!(
        share_list_error_message(&NetError::Other("boom".into()), "srv"),
        r#"Cannot list the shares of "\\srv": boom"#
    );
    assert_eq!(
        share_list_error_message(&NetError::NoShare, "srv"),
        r#"Cannot list the shares of "\\srv""#
    );
}

#[test]
fn no_shares_message_matches_f23_14() {
    assert_eq!(
        no_shares_message("srv"),
        r#"The server "srv" has no shared folders to show."#
    );
}

// ---- F23.14: NetBackend::list_shares's default body ------------------------

/// A fake that implements only `connect` and `disconnect` (as every existing
/// F23 test fake does), to show the default `list_shares` body keeps it
/// compiling and behaving like `NoNetBackend`'s.
struct ConnectOnlyFake;

impl NetBackend for ConnectOnlyFake {
    fn connect(&self, share: &ShareName, _creds: Option<&Credentials>) -> Result<Mount, NetError> {
        Ok(mount(share.clone(), Path::new("."), false))
    }

    fn disconnect(&self, _mount: &Mount) {}
}

#[test]
fn no_net_backend_list_shares_is_disabled() {
    assert_eq!(
        NoNetBackend.list_shares("srv", None),
        Err(NetError::Other(
            "Network shares are disabled in this build (no network backend configured)."
                .to_string()
        ))
    );
}

#[test]
fn a_fake_with_only_connect_and_disconnect_gets_the_same_default_list_shares() {
    assert_eq!(
        ConnectOnlyFake.list_shares("srv", None),
        Err(NetError::Other(
            "Network shares are disabled in this build (no network backend configured)."
                .to_string()
        ))
    );
}

// ---- F23.14: share_name_from_remote (pure, net/windows.rs) -----------------

#[test]
fn share_name_from_remote_examples() {
    assert_eq!(
        share_name_from_remote(r"\\srv\share"),
        Some("share".to_string())
    );
    assert_eq!(
        share_name_from_remote(r"\\srv\my share"),
        Some("my share".to_string())
    );
    assert_eq!(share_name_from_remote(r"\\srv"), None);
    assert_eq!(share_name_from_remote("share"), None);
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

// ---- F23.11: gio_uri, gio_answers, parse_gio_local_path, classify_gio_error
// (pure, net/linux.rs, T75) -----------------------------------------------

#[test]
fn gio_uri_encodes_spaces_but_not_dollar_signs() {
    assert_eq!(gio_uri(&share("srv", "share")), "smb://srv/share/");
    assert_eq!(
        gio_uri(&share("my server", "my share")),
        "smb://my%20server/my%20share/"
    );
    assert_eq!(gio_uri(&share("srv", "data$")), "smb://srv/data$/");
    assert_eq!(gio_uri(&share("srv", "C$")), "smb://srv/C$/");
}

#[test]
fn gio_answers_orders_user_domain_and_password() {
    let creds = |user: &str| Credentials {
        user: user.to_string(),
        password: "pw".to_string(),
    };
    assert_eq!(gio_answers(&creds("bob")), "bob\n\npw\n");
    assert_eq!(gio_answers(&creds(r"CORP\bob")), "bob\nCORP\npw\n");
    assert_eq!(
        gio_answers(&creds("bob@corp.example")),
        "bob@corp.example\n\npw\n"
    );
}

#[test]
fn parse_gio_local_path_with_and_without_the_line() {
    let output = "uri: smb://srv/share/\n\
local path: /run/user/1000/gvfs/smb-share:server=srv,share=share\n\
type: smb\n";
    assert_eq!(
        parse_gio_local_path(output),
        Some(PathBuf::from(
            "/run/user/1000/gvfs/smb-share:server=srv,share=share"
        ))
    );
    assert_eq!(
        parse_gio_local_path("uri: smb://srv/share/\ntype: smb\n"),
        None
    );
    assert_eq!(parse_gio_local_path(""), None);
}

// The fixture strings below are real `gio` stderr text, captured against a
// real Samba server by GVfs 2.88 / Samba 4.23 on Ubuntu 26.04 (Q92), not
// invented placeholders - see T75's manual check.

#[test]
fn classify_gio_error_access_denied_real_text() {
    // `gio mount -a` against a share that requires real auth.
    let text = "gio: smb://127.0.0.1/secure/: Anonymous access denied";
    assert_eq!(
        classify_gio_error(text),
        NetError::AccessDenied(text.to_string())
    );
}

#[test]
fn classify_gio_error_unreachable_real_text() {
    // An address that actively refused the connection.
    let text =
        "gio: smb://10.255.255.1/nosuchshare/: Failed to mount Windows share: Connection refused";
    assert_eq!(
        classify_gio_error(text),
        NetError::Unreachable(text.to_string())
    );
}

#[test]
fn classify_gio_error_no_share_real_text() {
    // `gio mount -a` against a share that does not exist.
    let text = "gio: smb://127.0.0.1/doesnotexist/: Failed to mount Windows share: \
No such file or directory";
    assert_eq!(classify_gio_error(text), NetError::NoShare);
}

#[test]
fn classify_gio_error_anything_else_is_other_with_trimmed_stderr() {
    assert_eq!(
        classify_gio_error("  something else entirely  \n"),
        NetError::Other("something else entirely".to_string())
    );
}

#[test]
fn classify_mount_failure_credentials_and_empty_stderr_is_access_denied() {
    // Real-system finding (Q92): a wrong password never reaches stderr,
    // since `gio` re-prompts on stdout for a second round of credentials
    // and only one round of answers is ever piped.
    assert_eq!(
        classify_mount_failure("", true),
        NetError::AccessDenied(String::new())
    );
    assert_eq!(
        classify_mount_failure("   \n", true),
        NetError::AccessDenied(String::new())
    );
}

#[test]
fn classify_mount_failure_credentials_and_real_stderr_keeps_its_own_classification() {
    // The empty-stderr fallback must not override a real, classifiable
    // message even when credentials were supplied.
    let text = "gio: smb://127.0.0.1/secure/: Anonymous access denied";
    assert_eq!(
        classify_mount_failure(text, true),
        NetError::AccessDenied(text.to_string())
    );
}

#[test]
fn classify_mount_failure_credentials_and_unreachable_stderr_is_not_swallowed_by_the_heuristic() {
    // Closes a gap the previous test left open: that one happens to use a
    // fixture that classifies as `AccessDenied` either way (through the
    // heuristic or through `classify_gio_error` itself), so on its own it
    // cannot prove the heuristic actually defers to a real classification
    // rather than always winning when credentials were supplied. A
    // `Connection refused` fixture classifies as `Unreachable`, a different
    // variant than the heuristic's own `AccessDenied("")`, so this proves
    // the non-empty, non-`AccessDenied` real text is what wins.
    let text =
        "gio: smb://10.255.255.1/nosuchshare/: Failed to mount Windows share: Connection refused";
    assert_eq!(
        classify_mount_failure(text, true),
        NetError::Unreachable(text.to_string())
    );
}

#[test]
fn classify_mount_failure_without_credentials_falls_through_on_empty_stderr() {
    // The heuristic is gated on credentials having been supplied; with no
    // credentials, empty stderr still falls through to `classify_gio_error`
    // itself, which gives `Other("")`.
    assert_eq!(
        classify_mount_failure("", false),
        NetError::Other(String::new())
    );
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
