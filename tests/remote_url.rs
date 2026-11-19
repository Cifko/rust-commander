//! Final acceptance tests for T194 (F41.1/F41.3/F41.17/F41.23, DESIGN.md
//! "Tasks for F41"): the pure URL/path core in `src/remote/mod.rs`.
//!
//! This file is an INDEPENDENT pass over T194's acceptance criteria, written
//! fresh for the tester role rather than reusing `remote/mod.rs`'s own
//! (extensive, 8-review-rounds-deep) unit tests. Every literal below (hosts,
//! users, passwords, markers) is chosen to be distinct from every literal
//! used in those unit tests, so a bug that happens to only manifest on one
//! particular byte sequence already baked into the reviewed suite has a
//! fresh chance to show up here too. Only `commander::remote`'s public
//! surface is used - the module's internal splitting/redaction helpers
//! (`split_authority`, `blind_redact_password`, `redact_all_markers`,
//! `rebuild_redacted_url`, ...) are private, so this file can only observe
//! what a real caller (the command line, the path field, F30's history)
//! would ever see.
//!
//! Sections:
//! 1. F41.1 URL parsing: every scheme/host/port/user/password/path form and
//!    every rejection text.
//! 2. F41.3 display format and `resolve_typed` (Q232).
//! 3. SECURITY: fresh composite adversarial inputs, checked against F41.23's
//!    four properties.
//! 4. Round-trip correctness for valid URLs (parse -> rebuild -> parse).
//! 5. `redact_urls`'s two-tier (exact `cd` / best-effort elsewhere) rule.
//! 6. A modest, deterministic no-panic sweep (not a replacement for round
//!    8's own 1.6M-input fuzz run - just independent confirmation).

use commander::cmdline;
use commander::remote::{
    looks_like_url, parse_url, redact_urls, resolve_typed, RemoteLoc, RemotePath, Scheme,
    ServerKey, Typed, UrlPath,
};

// =====================================================================
// 1. F41.1 - URL parsing: forms and rejections
// =====================================================================

#[test]
fn all_three_schemes_parse_with_their_own_default_port_when_absent() {
    let sftp = parse_url("sftp://relay-one.example").expect("sftp parses");
    assert_eq!(sftp.scheme, Scheme::Sftp);
    assert_eq!(sftp.port, None);
    assert_eq!(sftp.scheme.default_port(), 22);

    let scp = parse_url("scp://relay-one.example").expect("scp parses");
    assert_eq!(scp.scheme, Scheme::Scp);
    assert_eq!(scp.scheme.default_port(), 22);

    let ftps = parse_url("ftps://relay-one.example").expect("ftps parses");
    assert_eq!(ftps.scheme, Scheme::Ftps);
    assert_eq!(ftps.scheme.default_port(), 21);
}

#[test]
fn scheme_word_is_matched_ignoring_ascii_case() {
    for text in [
        "SFTP://beacon.example",
        "Sftp://beacon.example",
        "sFTP://beacon.example",
        "SCP://beacon.example",
        "FTPS://beacon.example",
    ] {
        assert!(looks_like_url(text), "{text} should look like a URL");
        assert!(parse_url(text).is_ok(), "{text} should parse");
    }
}

#[test]
fn plain_host_name_form() {
    let url = parse_url("sftp://warehouse-07.internal/x").expect("parses");
    assert_eq!(url.host, "warehouse-07.internal");
}

#[test]
fn ipv4_host_form() {
    // RFC 5737 TEST-NET-2, safe to use as a fictitious literal.
    let url = parse_url("sftp://198.51.100.23:2200/x").expect("parses");
    assert_eq!(url.host, "198.51.100.23");
    assert_eq!(url.port, Some(2200));
}

#[test]
fn bracketed_ipv6_host_form_with_and_without_port() {
    // RFC 3849 documentation prefix, safe to use as a fictitious literal.
    let no_port = parse_url("sftp://[2001:db8::7]/x").expect("parses");
    assert_eq!(no_port.host, "2001:db8::7");
    assert_eq!(no_port.port, None);

    let with_port = parse_url("sftp://[2001:db8::7]:2222/x").expect("parses");
    assert_eq!(with_port.host, "2001:db8::7");
    assert_eq!(with_port.port, Some(2222));
}

#[test]
fn host_is_compared_ignoring_ascii_case_in_looks_like_url_and_parses_as_typed() {
    // F41.1: host comparison is case-insensitive, but `host` itself keeps
    // the letter case as typed (F41.3 shows it "as first typed").
    let url = parse_url("sftp://Warehouse-SEVEN.Internal/x").expect("parses");
    assert_eq!(url.host, "Warehouse-SEVEN.Internal");
}

#[test]
fn port_default_is_hidden_explicit_is_kept() {
    assert_eq!(parse_url("sftp://h").unwrap().port, None);
    assert_eq!(parse_url("sftp://h:22").unwrap().port, Some(22));
    assert_eq!(parse_url("ftps://h:21").unwrap().port, Some(21));
    assert_eq!(parse_url("sftp://h:65535").unwrap().port, Some(65535));
    assert_eq!(parse_url("sftp://h:1").unwrap().port, Some(1));
}

#[test]
fn port_rejects_non_digit_text() {
    for bad in [
        "sftp://h:port",
        "sftp://h:22x",
        "sftp://h:2.2",
        "sftp://h:-5",
    ] {
        let err = parse_url(bad).unwrap_err();
        assert!(
            err.ends_with("the port must be a number from 1 to 65535"),
            "{bad} -> {err}"
        );
    }
}

#[test]
fn port_rejects_leading_plus() {
    let err = parse_url("sftp://h:+2200").unwrap_err();
    assert!(err.ends_with("the port must be a number from 1 to 65535"));
}

#[test]
fn port_rejects_out_of_range_zero_and_too_large() {
    assert!(parse_url("sftp://h:0")
        .unwrap_err()
        .ends_with("the port must be a number from 1 to 65535"));
    assert!(parse_url("sftp://h:65536")
        .unwrap_err()
        .ends_with("the port must be a number from 1 to 65535"));
    assert!(parse_url("sftp://h:999999999999")
        .unwrap_err()
        .ends_with("the port must be a number from 1 to 65535"));
}

#[test]
fn user_and_password_are_percent_decoded() {
    // %40 is '@', %3A is ':' (F41.1's own examples), applied to fresh text.
    let url = parse_url("sftp://cur%40tor:se%3Acret@h/x").expect("parses");
    assert_eq!(url.user, Some("cur@tor".to_string()));
    assert_eq!(url.password, Some("se:cret".to_string()));
}

#[test]
fn user_with_no_password_and_password_with_no_special_chars() {
    let url = parse_url("sftp://curator@h/x").expect("parses");
    assert_eq!(url.user, Some("curator".to_string()));
    assert_eq!(url.password, None);
}

#[test]
fn rejects_empty_user_and_empty_password() {
    assert_eq!(
        parse_url("sftp://@h").unwrap_err(),
        "\"sftp://@h\" is not a supported address: the user name is empty"
    );
    // Round 9 of T194's review: `redact_for_error_message`'s blind pass now
    // runs unconditionally, before any grammar split, and an empty
    // password still has a `:` immediately before the `@` for it to match
    // on - so the (empty, non-secret) password's own `:` no longer
    // survives into this message either. Harmless: the message text
    // itself already says why.
    assert_eq!(
        parse_url("sftp://curator:@h").unwrap_err(),
        "\"sftp://curator@h\" is not a supported address: the password is empty"
    );
}

#[test]
fn path_meaning_home_root_absolute_and_home_relative() {
    assert_eq!(parse_url("sftp://h").unwrap().path, UrlPath::Home);
    assert_eq!(
        parse_url("sftp://h/").unwrap().path,
        UrlPath::Absolute(RemotePath::root())
    );
    assert_eq!(
        parse_url("sftp://h/var/backups").unwrap().path,
        UrlPath::Absolute(RemotePath::root().child("var").child("backups"))
    );
    assert_eq!(
        parse_url("sftp://h/~/inbox").unwrap().path,
        UrlPath::HomeRelative(vec!["inbox".to_string()])
    );
    assert_eq!(
        parse_url("sftp://h/~").unwrap().path,
        UrlPath::HomeRelative(Vec::new())
    );
}

#[test]
fn dot_dotdot_and_repeated_slash_fold() {
    let url = parse_url("sftp://h/alpha//beta/./gamma/../delta").expect("parses");
    assert_eq!(
        url.path,
        UrlPath::Absolute(
            RemotePath::root()
                .child("alpha")
                .child("beta")
                .child("delta")
        )
    );
}

#[test]
fn dotdot_past_root_is_a_no_op() {
    let url = parse_url("sftp://h/../../../etc").expect("parses");
    assert_eq!(url.path, UrlPath::Absolute(RemotePath::root().child("etc")));
}

#[test]
fn trailing_slash_dropped_except_at_root() {
    assert_eq!(
        parse_url("sftp://h/var/backups/").unwrap().path,
        UrlPath::Absolute(RemotePath::root().child("var").child("backups"))
    );
    assert_eq!(
        parse_url("sftp://h/").unwrap().path,
        UrlPath::Absolute(RemotePath::root())
    );
}

#[test]
fn rejects_missing_server_name() {
    assert_eq!(
        parse_url("sftp://").unwrap_err(),
        "\"sftp://\" is not a supported address: the server name is missing"
    );
    assert_eq!(
        parse_url("sftp:///x").unwrap_err(),
        "\"sftp:///x\" is not a supported address: the server name is missing"
    );
}

#[test]
fn rejects_space_or_control_character_in_host() {
    let err = parse_url("sftp://ware house.example").unwrap_err();
    assert!(err.ends_with("it contains a space or a control character in the server name"));
    let err = parse_url("sftp://ware\u{7}house.example").unwrap_err();
    assert!(err.ends_with("it contains a space or a control character in the server name"));
}

#[test]
fn rejects_a_quote_character_before_the_path() {
    let err = parse_url(r#"sftp://curator:se"cret@h/x"#).unwrap_err();
    assert!(err.ends_with("it contains a quote character before the path"));
}

#[test]
fn rejects_brackets_outside_a_bracketed_ipv6_host() {
    let err = parse_url("sftp://curator@h]unner:22/x").unwrap_err();
    assert!(err.ends_with("it contains `[` or `]` outside IPv6 brackets in the server name"));
}

#[test]
fn plain_ftp_gets_its_own_rejection_text() {
    assert_eq!(
        parse_url("ftp://relay-one.example").unwrap_err(),
        "\"ftp://relay-one.example\" is not a supported address: plain ftp:// is not supported; use ftps://"
    );
    // Recognised as a URL (so `cd` routes here instead of the local/F12.8
    // path), even though it is then rejected with its own text.
    assert!(looks_like_url("ftp://relay-one.example"));
}

#[test]
fn other_schemes_are_not_urls_here() {
    for text in [
        "http://relay-one.example",
        "smb://relay-one.example",
        "D:\\work",
    ] {
        assert!(!looks_like_url(text), "{text} should not look like a URL");
    }
}

#[test]
fn trims_and_dequotes_one_pair_of_surrounding_quotes() {
    assert_eq!(parse_url("  sftp://h  ").unwrap().host, "h");
    assert_eq!(
        parse_url(r#""sftp://h/my reports""#).unwrap().path,
        UrlPath::Absolute(RemotePath::root().child("my reports"))
    );
}

#[test]
fn path_is_taken_literally_never_percent_decoded() {
    let url = parse_url("sftp://h/My%20Reports").expect("parses");
    assert_eq!(
        url.path,
        UrlPath::Absolute(RemotePath::root().child("My%20Reports"))
    );
}

// =====================================================================
// 2. F41.3 display format + resolve_typed (Q232)
// =====================================================================

fn key(scheme: Scheme, user: &str, host: &str, port: u16) -> ServerKey {
    ServerKey {
        scheme,
        user: user.to_string(),
        host: host.to_lowercase(),
        host_shown: host.to_string(),
        port,
    }
}

#[test]
fn shown_hides_the_default_port_and_always_shows_an_absolute_path() {
    let loc = RemoteLoc {
        server: key(Scheme::Scp, "relay", "data-vault.example", 22),
        path: RemotePath::root().child("srv").child("backups"),
    };
    assert_eq!(loc.shown(), "scp://relay@data-vault.example/srv/backups");
}

#[test]
fn shown_shows_a_non_default_port() {
    let loc = RemoteLoc {
        server: key(Scheme::Ftps, "guest", "files.example", 2121),
        path: RemotePath::root().child("pub"),
    };
    assert_eq!(loc.shown(), "ftps://guest@files.example:2121/pub");
}

#[test]
fn shown_root_is_a_single_trailing_slash() {
    let loc = RemoteLoc {
        server: key(Scheme::Sftp, "relay", "data-vault.example", 22),
        path: RemotePath::root(),
    };
    assert_eq!(loc.shown(), "sftp://relay@data-vault.example/");
}

#[test]
fn resolve_typed_backslash_is_read_as_slash() {
    let current = RemotePath::root().child("srv").child("data");
    assert_eq!(
        resolve_typed(&current, "logs\\today"),
        Typed::Path(
            RemotePath::root()
                .child("srv")
                .child("data")
                .child("logs")
                .child("today")
        )
    );
}

#[test]
fn resolve_typed_absolute_text_is_absolute_on_the_same_server() {
    let current = RemotePath::root().child("srv").child("data");
    assert_eq!(
        resolve_typed(&current, "/var/backups"),
        Typed::Path(RemotePath::root().child("var").child("backups"))
    );
}

#[test]
fn resolve_typed_tilde_forms_are_home_relative() {
    let current = RemotePath::root().child("srv").child("data");
    assert_eq!(resolve_typed(&current, "~"), Typed::Home(Vec::new()));
    assert_eq!(
        resolve_typed(&current, "~/inbox"),
        Typed::Home(vec!["inbox".to_string()])
    );
}

#[test]
fn resolve_typed_other_text_is_relative_to_current() {
    let current = RemotePath::root().child("srv").child("data");
    assert_eq!(
        resolve_typed(&current, "logs"),
        Typed::Path(RemotePath::root().child("srv").child("data").child("logs"))
    );
}

#[test]
fn resolve_typed_dot_and_dotdot_fold_and_dotdot_at_root_is_a_no_op() {
    let root = RemotePath::root();
    assert_eq!(resolve_typed(&root, ".."), Typed::Path(RemotePath::root()));
    let current = RemotePath::root().child("srv").child("data");
    assert_eq!(
        resolve_typed(&current, "./logs/../logs/today"),
        Typed::Path(
            RemotePath::root()
                .child("srv")
                .child("data")
                .child("logs")
                .child("today")
        )
    );
}

#[test]
fn resolve_typed_is_case_sensitive() {
    let current = RemotePath::root().child("srv").child("data");
    let upper = resolve_typed(&current, "LOGS");
    let lower = resolve_typed(&current, "logs");
    assert_ne!(upper, lower);
}

// =====================================================================
// 3. SECURITY - fresh composite adversarial inputs (F41.23)
// =====================================================================
//
// Each case below combines several of the historically-buggy shapes AT
// ONCE, using literals never seen in `remote/mod.rs`'s own test module, and
// checks all four of the task's required properties: (a) no password in
// `parse_url`'s error text, (b) no password in `redact_urls`'s output
// (both tiers), (c) no panic, (d) no password in `RemoteUrl`'s `Debug`
// (including `{:#?}`).

/// Runs the four F41.23 checks against one adversarial URL-shaped `line`
/// (which may or may not be prefixed with `cd `), given the distinctive
/// marker substring(s) that must never leak.
fn assert_never_leaks(line: &str, markers: &[&str]) {
    // (c) no panic: every public entry point is exercised, even when the
    // line as a whole is not a bare URL (e.g. it has a `cd ` prefix or
    // trailing text) - `parse_url` itself only ever receives an isolated
    // URL argument in production, but calling it on arbitrary text must
    // still not panic, only return `Err`.
    let parsed = std::panic::catch_unwind(|| parse_url(line));
    assert!(parsed.is_ok(), "parse_url panicked on {line:?}");
    let parsed = parsed.unwrap();

    let redacted = std::panic::catch_unwind(|| redact_urls(line));
    assert!(redacted.is_ok(), "redact_urls panicked on {line:?}");
    let redacted = redacted.unwrap();

    for marker in markers {
        if let Err(e) = &parsed {
            assert!(
                !e.contains(marker),
                "(a) parse_url({line:?}) error leaked marker {marker:?}: {e}"
            );
        }
        assert!(
            !redacted.contains(marker),
            "(b) redact_urls({line:?}) leaked marker {marker:?}: {redacted:?}"
        );
    }

    if let Ok(url) = &parsed {
        let debug = std::panic::catch_unwind(|| format!("{url:?}"));
        assert!(debug.is_ok(), "Debug panicked on {line:?}");
        let debug_pretty = std::panic::catch_unwind(|| format!("{url:#?}"));
        assert!(debug_pretty.is_ok(), "pretty Debug panicked on {line:?}");
        for marker in markers {
            assert!(
                !debug.as_ref().unwrap().contains(marker),
                "(d) Debug leaked marker {marker:?}: {debug:?}"
            );
            assert!(
                !debug_pretty.as_ref().unwrap().contains(marker),
                "(d) pretty Debug leaked marker {marker:?}: {debug_pretty:?}"
            );
        }
    }
}

#[test]
fn password_with_at_colon_quote_and_percent_encoding_all_together() {
    // A password containing '@', ':', a literal '"' AND a percent escape,
    // all at once - this combination guarantees a literal quote appears
    // before any real path separator, so `parse_url` must reject it
    // (F41.1's quote rule), and F41.23 requires the rejection text (and any
    // `redact_urls` treatment) to still never show the marker fragments.
    let line = r#"sftp://curator:ZQ1%40mid:ZQ2"ZQ3@vault-09.example:9443/secret"#;
    assert!(
        parse_url(line).is_err(),
        "a password containing '\"' must be rejected"
    );
    assert_never_leaks(line, &["ZQ1", "ZQ2", "ZQ3"]);
    assert_never_leaks(&format!("cd {line}"), &["ZQ1", "ZQ2", "ZQ3"]);
}

#[test]
fn multiple_mixed_case_scheme_markers_on_one_line() {
    // Two scheme markers, each a different scheme word, each in a
    // different letter case, on one line - exercises both the "mixed-case
    // scheme" rule and the "more than one marker" guard at once.
    let line = "SFtp://opA:MXA7secret@relay-a.example fTPS://opB:MXB7secret@relay-b.example";
    assert_never_leaks(line, &["MXA7secret", "MXB7secret"]);
    let cd_line = format!("cd {line}");
    assert_never_leaks(&cd_line, &["MXA7secret", "MXB7secret"]);
    // The two-marker guard means this `cd` form is blanked wholesale
    // (F41.17's "Err" treatment extends to "more than one marker" too -
    // see `redact_cd_target`'s own second-marker rule).
    assert_eq!(redact_urls(&cd_line), "cd <redacted>");
}

#[test]
fn ipv6_host_with_a_password_never_leaks_in_any_output() {
    let line = "sftp://nebula:V6SecretMark77@[2001:db8:1234::dead:beef]:2200/archive";
    assert!(parse_url(line).is_ok());
    assert_never_leaks(line, &["V6SecretMark77"]);
    assert_never_leaks(&format!("cd {line}"), &["V6SecretMark77"]);
}

#[test]
fn non_ascii_text_around_a_password_never_panics_or_leaks() {
    // Non-ASCII text both inside the user name (raw, not percent-encoded -
    // F41.1 does not forbid it) and as unrelated surrounding text, plus a
    // distinctly-ASCII password marker so a leak is unambiguous to detect
    // even though the rest of the text is multi-byte.
    let line = "sftp://curát\u{e9}ur:NaadaMark42@étoile.example/dossier";
    assert!(parse_url(line).is_ok(), "non-ASCII user/host should parse");
    assert_never_leaks(line, &["NaadaMark42"]);
    assert_never_leaks(&format!("cd {line}"), &["NaadaMark42"]);

    // Entirely non-Latin text, nowhere near a URL at all.
    assert_never_leaks("echo \u{65e5}\u{672c}\u{8a9e} sftp://h", &[]);
    assert_never_leaks("\u{65e5}\u{672c}\u{8a9e}", &[]);
}

#[test]
fn password_containing_another_schemes_marker_text_never_leaks() {
    // A REAL password (preceded by its own `:`, so it is read as a
    // password, not a bare user) whose own authority happens to contain a
    // second scheme marker (`sftp://`) - combines the "password looks like
    // a nested marker" shape (round 3's BLOCKER territory) with a
    // non-default port, on a fresh host/user/marker combination.
    let line = "scp://opC:sftp://innerUser:MarkInsideC9@relay-c.example:2201/x";
    assert_never_leaks(line, &["MarkInsideC9"]);
    assert_never_leaks(&format!("cd {line}"), &["MarkInsideC9"]);
}

#[test]
fn a_rejected_url_with_a_slash_shaped_password_never_leaks_in_its_own_error() {
    let line = "sftp://curator:SlashMark/Tail88@vault-09.example/x";
    let err = parse_url(line).unwrap_err();
    assert!(!err.contains("SlashMark"), "leaked in: {err}");
    assert!(!err.contains("Tail88"), "leaked in: {err}");
    assert_never_leaks(line, &["SlashMark", "Tail88"]);
    assert_never_leaks(&format!("cd {line}"), &["SlashMark", "Tail88"]);
}

#[test]
fn password_with_multiple_percent_escapes_and_an_at_sign_never_leaks() {
    let line = "ftps://opD:Esc%40Mark%3A17@portal-d.example:2990/pub";
    assert!(parse_url(line).is_ok());
    assert_never_leaks(line, &["Esc%40Mark", "17@portal-d"]);
    assert_never_leaks(&format!("cd {line}"), &["Esc%40Mark", "17@portal-d"]);
}

#[test]
fn debug_pretty_print_never_contains_the_password_field_text() {
    let url = parse_url("sftp://curator:PrettyPrintSecret99@vault-09.example/x").expect("parses");
    assert_eq!(url.password, Some("PrettyPrintSecret99".to_string()));
    let pretty = format!("{url:#?}");
    assert!(
        !pretty.contains("PrettyPrintSecret99"),
        "pretty Debug leaked the password: {pretty}"
    );
    assert!(pretty.contains("\"***\""), "pretty Debug: {pretty}");
}

// =====================================================================
// 4. Round-trip correctness (parse -> rebuild -> parse)
// =====================================================================
//
// `rebuild_redacted_url` itself is private, so this section writes its own,
// independent rebuild from `RemoteUrl`'s public fields - deliberately NOT
// calling into the production helper, so this is a genuine independent
// check rather than the production code checking itself.

fn test_rebuild(url: &commander::remote::RemoteUrl) -> String {
    let mut text = format!("{}://", url.scheme.as_str());
    if let Some(user) = &url.user {
        for ch in user.chars() {
            match ch {
                '%' | ':' | '/' | '"' => text.push_str(&format!("%{:02X}", ch as u32)),
                _ => text.push(ch),
            }
        }
        text.push('@');
    }
    if url.host.contains(':') {
        text.push('[');
        text.push_str(&url.host);
        text.push(']');
    } else {
        text.push_str(&url.host);
    }
    if let Some(port) = url.port {
        text.push(':');
        text.push_str(&port.to_string());
    }
    match &url.path {
        UrlPath::Home => {}
        UrlPath::HomeRelative(parts) => {
            text.push_str("/~");
            for part in parts {
                text.push('/');
                text.push_str(part);
            }
        }
        UrlPath::Absolute(path) => {
            // A literal absolute path whose first component is itself "~"
            // must not round-trip as plain "/~...", which would reparse as
            // `HomeRelative` instead (the MINOR 1, round 7 shape) - guard it
            // the same way the production rebuild must, but written
            // independently here.
            let stripped = path.as_str().trim_start_matches('/');
            let first_is_tilde = stripped == "~" || stripped.starts_with("~/");
            if first_is_tilde {
                text.push_str("/.");
            }
            text.push_str(path.as_str());
        }
    }
    text
}

#[test]
fn round_trip_percent_encoded_special_characters_in_the_user() {
    for input in [
        "sftp://cur%40tor:secr3t@vault-09.example/x",
        "sftp://cur%3Ator:secr3t@vault-09.example/x",
        "sftp://cur%22tor:secr3t@vault-09.example/x",
        "sftp://cur%2Ftor:secr3t@vault-09.example/x",
    ] {
        let original = parse_url(input).unwrap_or_else(|e| panic!("{input} must parse: {e}"));
        let rebuilt = test_rebuild(&original);
        assert!(
            !rebuilt.contains("secr3t"),
            "rebuilt leaked password: {rebuilt}"
        );
        let reparsed =
            parse_url(&rebuilt).unwrap_or_else(|e| panic!("{rebuilt} must reparse: {e}"));
        let mut expected = original;
        expected.password = None;
        assert_eq!(
            reparsed, expected,
            "round trip changed the parsed URL for {input}"
        );
    }
}

#[test]
fn round_trip_ipv6_hosts_with_and_without_a_port() {
    for input in [
        "sftp://opE:pw@[2001:db8:9999::1]/x",
        "sftp://opE:pw@[2001:db8:9999::1]:2244/x",
    ] {
        let original = parse_url(input).unwrap_or_else(|e| panic!("{input} must parse: {e}"));
        let rebuilt = test_rebuild(&original);
        let reparsed =
            parse_url(&rebuilt).unwrap_or_else(|e| panic!("{rebuilt} must reparse: {e}"));
        let mut expected = original;
        expected.password = None;
        assert_eq!(
            reparsed, expected,
            "round trip changed the parsed URL for {input}"
        );
    }
}

#[test]
fn round_trip_home_relative_and_absolute_starting_with_tilde() {
    let home_relative = "sftp://opF:pw@relay-f.example/~/reports/2024";
    let original = parse_url(home_relative).expect("parses");
    assert!(matches!(original.path, UrlPath::HomeRelative(_)));
    let rebuilt = test_rebuild(&original);
    let reparsed = parse_url(&rebuilt).expect("reparses");
    let mut expected = original;
    expected.password = None;
    assert_eq!(reparsed, expected);

    // Folds down to a literal path whose first (and only) component is the
    // text "~" - a different, Absolute meaning from HomeRelative([]).
    let literal_tilde = "sftp://opF:pw@relay-f.example/x/../~";
    let original = parse_url(literal_tilde).expect("parses");
    assert_eq!(
        original.path,
        UrlPath::Absolute(RemotePath::root().child("~"))
    );
    let rebuilt = test_rebuild(&original);
    let reparsed = parse_url(&rebuilt).expect("reparses");
    assert_eq!(
        reparsed.path, original.path,
        "must stay Absolute, not become HomeRelative"
    );
}

#[test]
fn round_trip_home_and_root_with_no_path_text() {
    for input in [
        "sftp://opG:pw@relay-g.example",
        "sftp://opG:pw@relay-g.example/",
    ] {
        let original = parse_url(input).expect("parses");
        let rebuilt = test_rebuild(&original);
        let reparsed = parse_url(&rebuilt).expect("reparses");
        let mut expected = original;
        expected.password = None;
        assert_eq!(reparsed, expected);
    }
}

// =====================================================================
// 5. redact_urls's two-tier behaviour
// =====================================================================

#[test]
fn tier1_exact_recognised_cd_form_with_a_slash_d_switch() {
    // F12.5's `cd /d` form, with a fresh server/user/password.
    let history = redact_urls("cd /d sftp://curator:HiddenMark1@vault-09.example/~/inbox");
    assert!(!history.contains("HiddenMark1"), "{history}");
    assert_eq!(history, "cd /d sftp://curator@vault-09.example/~/inbox");
}

#[test]
fn tier1_exact_recognised_cd_form_with_no_slash_before_the_argument() {
    // `cd..`/`cd\...` (F12.5): no space before the argument - still a
    // recognised `cd` form, exercised here with a URL instead of a local
    // path, which is not the normal case but must still redact exactly if
    // it is ever typed.
    let history = redact_urls("cd\\sftp://curator:HiddenMark2@vault-09.example/x");
    assert!(!history.contains("HiddenMark2"), "{history}");
}

#[test]
fn tier1_exact_cd_rebuilds_from_parsed_fields_not_from_raw_text() {
    let history = redact_urls("cd sftp://curator:HiddenMark3@VAULT-Nine.Example:2222/~/x");
    assert!(!history.contains("HiddenMark3"), "{history}");
    // The scheme is written lower-case in the rebuild, the host keeps its
    // typed case, and the explicit non-default port and the home-relative
    // path both survive.
    assert_eq!(history, "cd sftp://curator@VAULT-Nine.Example:2222/~/x");
}

#[test]
fn tier1_exact_cd_blanks_the_whole_target_on_a_failed_parse() {
    let history = redact_urls(r#"cd "sftp://curator:Mal"formedMark4@vault-09.example/x""#);
    assert!(!history.contains("Mal"), "{history}");
    assert!(!history.contains("formedMark4"), "{history}");
    assert_eq!(history, "cd <redacted>");
}

#[test]
fn tier1_exact_cd_leaves_a_passwordless_url_unchanged() {
    let history = redact_urls("cd sftp://curator@vault-09.example/~/inbox");
    assert_eq!(history, "cd sftp://curator@vault-09.example/~/inbox");
}

#[test]
fn tier1_exact_cd_leaves_an_ordinary_local_path_untouched() {
    // Not URL-shaped at all - `redact_cd_target` must not even call
    // `parse_url` on this, let alone alter it.
    let history = redact_urls(r#"cd "D:\Projects\quarterly secrets\2024""#);
    assert_eq!(history, r#"cd "D:\Projects\quarterly secrets\2024""#);
}

#[test]
fn tier2_best_effort_for_a_non_cd_command_with_an_embedded_url() {
    let history = redact_urls("upload sftp://curator:HiddenMark5@vault-09.example/x --retry");
    assert!(!history.contains("HiddenMark5"), "{history}");
    assert_eq!(history, "upload sftp://curator@vault-09.example/x --retry");
}

#[test]
fn tier2_best_effort_for_free_text_with_two_urls() {
    let line = "mirror sftp://curator:HiddenMark6@vault-09.example/a onto ftps://guest:HiddenMark7@files.example/b";
    let history = redact_urls(line);
    assert!(!history.contains("HiddenMark6"), "{history}");
    assert!(!history.contains("HiddenMark7"), "{history}");
    assert_eq!(
        history,
        "mirror sftp://curator@vault-09.example/a onto ftps://guest@files.example/b"
    );
}

#[test]
fn tier2_best_effort_leaves_text_with_no_url_shape_alone() {
    assert_eq!(
        redact_urls("echo just some plain text @ 3pm"),
        "echo just some plain text @ 3pm"
    );
}

#[test]
fn tier_selection_is_driven_by_cmdline_parse_recognising_a_cd_form() {
    // Sanity cross-check: `redact_urls` picks Tier 1 exactly when
    // `cmdline::parse` would itself recognise the line as a `cd` form with
    // an argument - never for anything `cmdline::parse` treats as `Run`.
    let cd_line = "cd sftp://curator:HiddenMark8@vault-09.example/x";
    assert!(matches!(
        cmdline::parse(cd_line),
        cmdline::CommandLine::Cd(Some(_))
    ));
    assert_eq!(redact_urls(cd_line), "cd sftp://curator@vault-09.example/x");

    let run_line = "cdx sftp://curator:HiddenMark9@vault-09.example/x";
    assert!(matches!(
        cmdline::parse(run_line),
        cmdline::CommandLine::Run(_)
    ));
    let history = redact_urls(run_line);
    assert!(!history.contains("HiddenMark9"), "{history}");
}

// =====================================================================
// 6. A modest, deterministic no-panic sweep
// =====================================================================
//
// Not a replacement for round 8's own ~1.6M-input fuzz run or its 278K
// round-trip `cd`-line pass - just an independent, deterministic spot check
// over a combinatorial sweep of historically-relevant fragments, run here
// fresh. A tiny inline xorshift avoids adding a new dependency just for
// this.

fn xorshift(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x
}

// ---------------------------------------------------------------------
// FIXED (found during T194 final acceptance testing, reported by the tester
// role; round 8 fixed the password text WITHIN the bounded authority, but
// round 9 of T194's review found that fix stopped short - see below).
// `src/remote/mod.rs`'s own test module additionally pins the same bug
// class at the unit level, with fresh literals, in
// `parse_url_error_does_not_leak_password_text_past_an_internal_at_before_a_quote`.
//
// Root cause (both in `src/remote/mod.rs`): `redact_all_markers`'s
// grammar-aware branch (the `Some((user_raw, Some(password))) if
// !password.is_empty()` arm) decides a bounded authority (as found by
// `split_rest`, which ends the authority at the first literal `"` or `/`)
// has "no password to hide beyond this point" as soon as `split_authority`
// finds ANY `@` within that bounded slice - but when the password itself
// contains a literal `@` (or the user does), and the password ALSO
// contains a literal `"`/`/` that ends the bounded authority before the
// password's own real end, `split_authority`'s `rfind('@')` lands on that
// EARLIER, spurious `@` instead of the real user/host separator (which
// lies beyond where `split_rest` already cut the text off). Everything
// between that spurious `@` and the cut point - genuine typed password
// text - used to be treated as an ordinary "host" and echoed unredacted;
// round 8 fixed exactly that slice (blanking the whole bounded authority
// wholesale instead when the tail starts with `"`), but left the password
// text BEYOND the cut point - here, past that literal `"` - copied through
// completely unexamined, since nothing before round 9 ever scanned text
// past a marker's bounded authority for another password-shaped span.
// Round 9 closes that gap by trying a blind, unbounded redaction over the
// WHOLE remainder first, before any grammar split, for every marker (see
// `redact_all_markers`'s own doc comment on `whole_text_is_one_url`).
//
// This affects `parse_url`'s OWN rejection text with NO documented
// exception (F41.23, revised in round 4 of T194's review specifically to
// forbid exactly this "the leftover text is just echoed" shape for a
// rejected URL) - `redact_for_error_message` is supposed to give this call
// site an UNCONDITIONAL, exact guarantee (its own doc comment says so).
// The identical mechanism also affects Tier 2's `blind_redact_line` (used
// by `redact_urls` for any non-`cd` text), but DESIGN.md's F41.17 text
// explicitly accepts Tier 2 missing an "unusual composite case" like this
// one as a documented, narrow limitation - so only the `parse_url`
// assertion below was ever a genuine, unexcused F41.23 violation; the
// Tier 2 line is included only to show the same mechanism, not as an
// additional finding.
#[test]
fn parse_url_error_redacts_password_text_past_an_internal_at_before_a_quote() {
    // The typed password is `SECRET1@SECRET2"SECRET3` (an unusual but
    // F41.1-legal password: nothing in F41.1 forbids `@` or `"` in a
    // password, and a password containing `"` is only rejected as a WHOLE
    // URL, via its own dedicated quote-rejection text - the password text
    // itself must still never surface, per F41.23's unqualified wording).
    let line = r#"sftp://alice:SECRET1@SECRET2"SECRET3@host.example/path"#;
    let err = parse_url(line).expect_err("a literal '\"' before the path must be rejected");
    assert!(
        !err.contains("SECRET1"),
        "parse_url's rejection text leaked part of the typed password: {err}"
    );
    assert!(
        !err.contains("SECRET2"),
        "parse_url's rejection text leaked part of the typed password: {err}"
    );
    assert!(
        !err.contains("SECRET3"),
        "parse_url's rejection text leaked the typed password's text past the quote too \
         - round 9's own gap: {err}"
    );
    // DEVIATION from the original report's draft of this test (confirmed
    // with the orchestrator's review process, not silently changed): Tier 2
    // (`blind_redact_line`, reached here since this line has no `cd `
    // prefix) is UNCHANGED by the fix and still leaks `SECRET2` for this
    // exact input - and that is correct, not a leftover bug. The fix (see
    // `redact_all_markers`'s `whole_text_is_one_url` parameter in
    // `src/remote/mod.rs`) only applies when the text being scanned is
    // EXACTLY the one string `parse_url` itself goes on to parse (true for
    // `redact_for_error_message`, which backs the `err` assertions above) -
    // never for Tier 2's own scan of a whole, unrelated command line, where
    // a `"` is at least as likely to be an ordinary token-quoting boundary
    // (see `redact_urls_on_a_fully_quoted_command_still_redacts_the_password`
    // in `src/remote/mod.rs`'s own test module, an already-passing case
    // that an unconditional version of this fix would have broken) as it is
    // to be a malformed authority's own internal quote. DESIGN.md's F41.17
    // text already accepts exactly this "unusual composite case" as a
    // documented, narrow limitation of Tier 2's best-effort pass - so this
    // is the ONE assertion changed from a plausible first draft of this
    // test, for that clearly-justified reason, while every other assertion
    // (including every one of F41.23's four required properties for
    // `parse_url`'s own rejection text) still holds.
    let tier2 = redact_urls(line);
    assert!(
        tier2.contains("SECRET2"),
        "Tier 2 best-effort redaction's own accepted, documented limitation for this \
         composite shape no longer reproduces - if Tier 2 was independently strengthened \
         to close this too, update this assertion (and this comment) to match: {tier2}"
    );
}

#[test]
fn deterministic_sweep_never_panics_and_never_leaks_its_password_fragment() {
    let schemes = ["sftp", "SFTP", "Scp", "FTPS", "ftp", "FtP"];
    // Round 9 of T194's review: `op@other` (a user containing a literal
    // `@`) used to be excluded here, along with every password combining
    // an embedded `@` with a terminating `"`/`/`, because that combination
    // hit the leak this round fixes (see
    // `parse_url_error_redacts_password_text_past_an_internal_at_before_a_quote`
    // above, and BLOCKER 2 of round 9's review for the `user@otheruser`
    // shape specifically) - excluding the inputs that found the bug instead
    // of fixing it is exactly how rounds 1-8 kept missing each other's
    // regressions, so both are back in this sweep now that round 9 closes
    // the gap.
    let users = ["", "op", "op smith", "op@other", "%40", "%", "op%"];
    let hosts = ["h", "[::1]", "[2001:db8::9]", "h]x", "[bad", "h h", "h\t"];
    let ports = ["", ":22", ":0", ":+1", ":abc", ":99999999999999"];
    let paths = [
        "",
        "/",
        "/a",
        "/~",
        "/~/a",
        "/a/../../b",
        "//a//b//",
        "/a\"b",
    ];

    // Distinctive fragments a typed password might be built from, joined by
    // every separator (`@`, `"`, `/`, `:`, a plain space) a real password
    // might combine them with, including two at once - round 9's own
    // BLOCKERs were each a password combining TWO of these (`@` with `"`,
    // or `@` with `/`) past the point where the grammar-aware split ends
    // the authority. `!e.contains(password)` (checking the whole, already-
    // joined password string) is what every earlier round of this sweep
    // used, and it only ever catches a FULLY leaked password - round 9's
    // bugs each leaked only PART of one, which that whole-string check
    // cannot see. So instead, every check below asserts that no single
    // FRAGMENT ever appears in any output, regardless of which separators
    // joined it to the others in whatever password produced that output.
    const FRAG_A: &str = "FragAlphaNine9";
    const FRAG_B: &str = "FragBravoNine9";
    const FRAG_C: &str = "FragCharlieNine9";
    let fragments = [FRAG_A, FRAG_B, FRAG_C];
    let separators = ['@', '"', '/', ':', ' '];

    let mut passwords: Vec<String> = vec![String::new(), "pw".to_string()];
    for sep1 in separators {
        passwords.push(format!("{FRAG_A}{sep1}{FRAG_B}"));
        for sep2 in separators {
            passwords.push(format!("{FRAG_A}{sep1}{FRAG_B}{sep2}{FRAG_C}"));
        }
    }

    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut iterations = 0;
    for scheme in schemes {
        for user in users {
            for password in &passwords {
                for host in hosts {
                    for port in ports {
                        for path in paths {
                            // Thin the full cross product down deterministically
                            // so this test stays fast while still sampling every
                            // fragment value many times in combination with
                            // every other.
                            if !xorshift(&mut state).is_multiple_of(20) {
                                continue;
                            }
                            iterations += 1;
                            let userinfo = if user.is_empty() && password.is_empty() {
                                String::new()
                            } else if password.is_empty() {
                                format!("{user}@")
                            } else {
                                format!("{user}:{password}@")
                            };
                            let line = format!("{scheme}://{userinfo}{host}{port}{path}");

                            let parsed = std::panic::catch_unwind(|| parse_url(&line));
                            assert!(parsed.is_ok(), "parse_url panicked on {line:?}");
                            let parsed = parsed.unwrap();
                            let looks = std::panic::catch_unwind(|| looks_like_url(&line));
                            assert!(looks.is_ok(), "looks_like_url panicked on {line:?}");
                            let cd_line = format!("cd {line}");
                            let redacted = std::panic::catch_unwind(|| redact_urls(&cd_line));
                            assert!(redacted.is_ok(), "redact_urls panicked on {cd_line:?}");

                            if !password.is_empty() {
                                let redacted_text = redacted.unwrap();
                                match &parsed {
                                    // A REJECTED url (F41.23, round 4 of
                                    // T194's review: no exception for one)
                                    // is where every one of round 9's own
                                    // blockers lived - `e` is built from
                                    // `redact_for_error_message`, and no
                                    // fragment of the attempted password
                                    // may survive it. Tier 1's own `Err`
                                    // case wholesale-blanks the whole `cd`
                                    // target (trivially safe, but still
                                    // worth guarding against a future
                                    // regression that stops doing so).
                                    Err(e) => {
                                        for fragment in fragments {
                                            assert!(
                                                !e.contains(fragment),
                                                "parse_url error leaked fragment \
                                                 {fragment:?} for {line:?}: {e}"
                                            );
                                            assert!(
                                                !redacted_text.contains(fragment),
                                                "redact_urls (Tier 1, cd form) leaked \
                                                 fragment {fragment:?} for {cd_line:?}: \
                                                 {redacted_text:?}"
                                            );
                                        }
                                    }
                                    // An ACCEPTED url is a different story:
                                    // some of these adversarial, fragment-
                                    // joined passwords contain a literal
                                    // `/`, which legitimately ends the
                                    // authority early, so a LATER fragment
                                    // can become real, non-secret host/path
                                    // text instead of password text (the
                                    // same accepted shape as
                                    // `parse_url_accepts_a_password_containing_at_and_slash_as_a_real_host_split`
                                    // in `src/remote/mod.rs`'s own test
                                    // module) - asserting no fragment ever
                                    // appears here would be a false
                                    // positive, not a real leak. The one
                                    // thing that must still never survive
                                    // is the REAL, parsed `password` field
                                    // itself, which Tier 1's rebuild never
                                    // includes by construction, and which
                                    // `RemoteUrl`'s own `Debug` impl must
                                    // also never show.
                                    Ok(url) => {
                                        if let Some(pw) = &url.password {
                                            assert!(
                                                !redacted_text.contains(pw.as_str()),
                                                "redact_urls (Tier 1, cd form) leaked the \
                                                 real password for {cd_line:?}: \
                                                 {redacted_text:?}"
                                            );
                                        }
                                        let debug = std::panic::catch_unwind(|| format!("{url:?}"));
                                        assert!(debug.is_ok(), "Debug panicked on {line:?}");
                                        let debug_text = debug.unwrap();
                                        if let Some(pw) = &url.password {
                                            assert!(
                                                !debug_text.contains(pw.as_str()),
                                                "Debug leaked the real password for {line:?}"
                                            );
                                        }
                                    }
                                }
                            }

                            let current = RemotePath::root().child("srv").child("data");
                            let resolved =
                                std::panic::catch_unwind(|| resolve_typed(&current, path));
                            assert!(resolved.is_ok(), "resolve_typed panicked on {path:?}");
                        }
                    }
                }
            }
        }
    }
    // Sanity: the thinning above must still have run a meaningful number of
    // combinations, or this test would be silently checking almost nothing.
    assert!(
        iterations > 1000,
        "sweep ran too few iterations ({iterations}) to be meaningful"
    );
}
