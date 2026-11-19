//! A second, independent final-acceptance pass over T194 (F41.1, F41.3,
//! F41.17, F41.23) in `src/remote/mod.rs`, written fresh for this specific
//! verification request rather than reusing any literal from
//! `src/remote/mod.rs`'s own unit tests or from `tests/remote_url.rs`.
//!
//! Scope, matching the request:
//! 1. `parse_url` on valid sftp/scp/ftps forms and on invalid ones.
//! 2. `RemoteUrl`'s `Debug` never shows a real password.
//! 3. Tier 1 (`cd`-form) redaction is exact for passwords combining `@`,
//!    `"`, `/`, `:` and spaces.
//! 4. Tier 2 (non-`cd`) matches its documented best-effort limitation -
//!    not stronger, not weaker than DESIGN.md's F41.17 text describes.
//! 5. `parse_url` called directly with an unsupported scheme + a password
//!    still redacts it from the rejection text.
//! 6. Round-trip correctness (host/port/path/user) through the public API.

use commander::remote::{
    looks_like_url, parse_url, redact_urls, RemoteLoc, RemotePath, Scheme, ServerKey, UrlPath,
};

// =====================================================================
// 1. parse_url: valid forms and rejections
// =====================================================================

#[test]
fn valid_sftp_scp_ftps_forms_with_every_optional_part() {
    // sftp, full form: user, password, host, explicit port, deep path.
    let sftp = parse_url("sftp://zelda:Hyrule99@castle-town.example:2299/dungeon/level1")
        .expect("full sftp URL must parse");
    assert_eq!(sftp.scheme, Scheme::Sftp);
    assert_eq!(sftp.user, Some("zelda".to_string()));
    assert_eq!(sftp.password, Some("Hyrule99".to_string()));
    assert_eq!(sftp.host, "castle-town.example");
    assert_eq!(sftp.port, Some(2299));
    assert_eq!(
        sftp.path,
        UrlPath::Absolute(RemotePath::root().child("dungeon").child("level1"))
    );

    // scp, user only, default port, home folder (no path at all).
    let scp = parse_url("scp://ganon@hyrule-castle.example").expect("scp URL must parse");
    assert_eq!(scp.scheme, Scheme::Scp);
    assert_eq!(scp.user, Some("ganon".to_string()));
    assert_eq!(scp.password, None);
    assert_eq!(scp.port, None);
    assert_eq!(scp.path, UrlPath::Home);

    // ftps, no user at all, explicit default port kept as typed, root path.
    let ftps = parse_url("ftps://lon-lon-ranch.example:21/").expect("ftps URL must parse");
    assert_eq!(ftps.scheme, Scheme::Ftps);
    assert_eq!(ftps.user, None);
    assert_eq!(ftps.password, None);
    assert_eq!(ftps.port, Some(21));
    assert_eq!(ftps.path, UrlPath::Absolute(RemotePath::root()));

    // sftp with a bracketed IPv6 host and a home-relative path.
    let v6 = parse_url("sftp://link:MasterSword1@[2001:db8:f00d::1]:2200/~/kokiri")
        .expect("IPv6 sftp URL must parse");
    assert_eq!(v6.host, "2001:db8:f00d::1");
    assert_eq!(v6.port, Some(2200));
    assert_eq!(v6.path, UrlPath::HomeRelative(vec!["kokiri".to_string()]));
}

#[test]
fn invalid_urls_are_rejected_with_the_documented_reasons() {
    assert_eq!(
        parse_url("scp://").unwrap_err(),
        "\"scp://\" is not a supported address: the server name is missing"
    );
    assert!(parse_url("ftps://host:0")
        .unwrap_err()
        .ends_with("the port must be a number from 1 to 65535"));
    assert!(parse_url("ftps://host:70000")
        .unwrap_err()
        .ends_with("the port must be a number from 1 to 65535"));
    assert!(parse_url("sftp://:pw@host")
        .unwrap_err()
        .ends_with("the user name is empty"));
    assert!(parse_url("sftp://navi:@host")
        .unwrap_err()
        .ends_with("the password is empty"));
    assert!(parse_url("sftp://de\u{0}ku-tree.example")
        .unwrap_err()
        .ends_with("it contains a space or a control character in the server name"));
    assert!(parse_url(r#"sftp://saria:for"est@host/x"#)
        .unwrap_err()
        .ends_with("it contains a quote character before the path"));
    assert_eq!(
        parse_url("ftp://zoras-domain.example").unwrap_err(),
        "\"ftp://zoras-domain.example\" is not a supported address: plain ftp:// is not supported; use ftps://"
    );
    // Not a URL at all - a different message shape (no `<why>` clause).
    assert_eq!(
        parse_url("gopher://host").unwrap_err(),
        "\"gopher://host\" is not a supported address."
    );
}

// =====================================================================
// 2. Debug never shows a real password
// =====================================================================

#[test]
fn debug_output_never_contains_the_real_password_plain_or_pretty() {
    let url =
        parse_url("scp://impa:SheikahSlateXYZ@temple-of-time.example/~/archives").expect("parses");
    assert_eq!(url.password, Some("SheikahSlateXYZ".to_string()));

    let plain = format!("{url:?}");
    let pretty = format!("{url:#?}");
    assert!(
        !plain.contains("SheikahSlateXYZ"),
        "plain Debug leaked: {plain}"
    );
    assert!(
        !pretty.contains("SheikahSlateXYZ"),
        "pretty Debug leaked: {pretty}"
    );
    // The field is still represented, just not with the real text.
    assert!(plain.contains("***"), "plain Debug: {plain}");
    assert!(pretty.contains("***"), "pretty Debug: {pretty}");

    // A URL with no password at all must show `None`, never a stray "***".
    let no_pw = parse_url("scp://impa@temple-of-time.example").expect("parses");
    let plain_no_pw = format!("{no_pw:?}");
    assert!(plain_no_pw.contains("None"), "{plain_no_pw}");
    assert!(!plain_no_pw.contains("***"), "{plain_no_pw}");
}

// =====================================================================
// 3. Tier 1 (cd-form) redaction is exact for combined special characters
// =====================================================================

#[test]
fn cd_form_redaction_is_exact_for_a_space_only_password() {
    let history = redact_urls("cd sftp://finch:TanagerLake99 Nest@roost.example/aerie");
    assert!(!history.contains("TanagerLake99"), "{history}");
    assert!(!history.contains("Nest"), "{history}");
    assert_eq!(
        history, "cd sftp://finch@roost.example/aerie",
        "password dropped, rest rebuilt exactly"
    );
}

#[test]
fn cd_form_redaction_is_exact_for_a_colon_in_the_password() {
    // The first ':' ends the user; everything after it, including a second
    // ':', is password text (F41.1's own userinfo rule).
    let history = redact_urls("cd sftp://finch:Tan:ager77@roost.example/nest");
    assert!(!history.contains("Tan"), "{history}");
    assert!(!history.contains("ager77"), "{history}");
    assert_eq!(history, "cd sftp://finch@roost.example/nest");
}

#[test]
fn cd_form_redaction_is_exact_for_an_at_sign_in_the_password() {
    // The password itself contains '@'; the LAST '@' in the authority is
    // still the real user/host separator (F41.1).
    let parsed = parse_url("sftp://finch:Tanager@Marsh88@roost.example/nest").expect("parses");
    assert_eq!(parsed.password, Some("Tanager@Marsh88".to_string()));

    let history = redact_urls("cd sftp://finch:Tanager@Marsh88@roost.example/nest");
    assert!(!history.contains("Tanager"), "{history}");
    assert!(!history.contains("Marsh88"), "{history}");
    assert_eq!(history, "cd sftp://finch@roost.example/nest");
}

#[test]
fn cd_form_redaction_blanks_wholesale_for_a_password_with_a_slash() {
    // A literal '/' in the password ends the authority early and makes
    // `parse_url` misread the rest as a bogus path/port, so the whole
    // target is rejected - Tier 1's `Err` case blanks the WHOLE `cd`
    // target, never echoing any fragment of it.
    assert!(parse_url("sftp://finch:Tan/ager66@roost.example/nest").is_err());
    let history = redact_urls("cd sftp://finch:Tan/ager66@roost.example/nest");
    assert!(!history.contains("Tan"), "{history}");
    assert!(!history.contains("ager66"), "{history}");
    assert_eq!(history, "cd <redacted>");
}

#[test]
fn cd_form_redaction_blanks_wholesale_for_a_quoted_cd_target_with_an_embedded_quote() {
    let line = r#"cd "sftp://finch:Tan"ager55@roost.example/nest""#;
    assert!(parse_url(r#"sftp://finch:Tan"ager55@roost.example/nest"#).is_err());
    let history = redact_urls(line);
    assert!(!history.contains("Tan"), "{history}");
    assert!(!history.contains("ager55"), "{history}");
    assert_eq!(history, "cd <redacted>");
}

#[test]
fn cd_form_redaction_blanks_wholesale_for_a_password_combining_every_special_character() {
    // One password containing '@', ':', a space AND '"' all at once.
    let line = r#"cd "sftp://finch:Tan@ger:33 Lake"Shore44@roost.example/nest""#;
    let history = redact_urls(line);
    for fragment in ["Tan", "ger", "33", "Lake", "Shore44"] {
        assert!(
            !history.contains(fragment),
            "leaked {fragment:?} in {history}"
        );
    }
    assert_eq!(history, "cd <redacted>");
}

#[test]
fn cd_form_redaction_exact_also_for_the_slash_d_switch_and_backslash_form() {
    let history = redact_urls("cd /d sftp://finch:SwitchFormMark1@roost.example/nest");
    assert!(!history.contains("SwitchFormMark1"), "{history}");
    assert_eq!(history, "cd /d sftp://finch@roost.example/nest");

    let history = redact_urls("cd\\sftp://finch:BackslashFormMark2@roost.example/nest");
    assert!(!history.contains("BackslashFormMark2"), "{history}");
}

// =====================================================================
// 4. Tier 2 (non-cd) matches its documented best-effort limitation
// =====================================================================

#[test]
fn tier2_is_not_weaker_than_documented_for_an_ordinary_single_url() {
    // The ordinary case Tier 2 is documented to handle: a single
    // `scheme://user:password@host` with no unusual composite shape.
    let history = redact_urls("upload sftp://wren:ThrushNote42@valley.example/data --sync");
    assert!(!history.contains("ThrushNote42"), "{history}");
    assert_eq!(history, "upload sftp://wren@valley.example/data --sync");
}

#[test]
fn tier2_is_not_weaker_than_documented_for_two_urls_on_one_line() {
    let line = "mirror sftp://wren:FirstMark91@valley.example/a to ftps://lark:SecondMark92@ridge.example/b";
    let history = redact_urls(line);
    assert!(!history.contains("FirstMark91"), "{history}");
    assert!(!history.contains("SecondMark92"), "{history}");
    assert_eq!(
        history,
        "mirror sftp://wren@valley.example/a to ftps://lark@ridge.example/b"
    );
}

#[test]
fn tier2_matches_its_documented_narrow_limitation_for_an_unusual_composite_password() {
    // DESIGN.md's F41.17 text explicitly accepts that Tier 2's best-effort
    // pass may not perfectly redact "an unusual composite case" outside a
    // recognised `cd` form. This is exactly such a case: a password that
    // contains BOTH a literal '@' and a literal '"', which makes the
    // grammar-aware bounded-authority scan land on the password's own
    // embedded '@' instead of the real user/host separator.
    //
    // This must be neither stronger (if it were, round 9/10's whole
    // rationale for Tier 2 remaining "best effort" would be moot) nor
    // weaker (the FIRST password fragment, before the spurious '@', is
    // still inside a real `user:password` match and must still be
    // redacted) than what DESIGN.md describes.
    let line = r#"sync sftp://robin:CanaryA1@CanaryB2"CanaryC3@perch.example/branch --now"#;
    // Confirm this really is the documented composite shape: a lone URL
    // argument built this way is rejected by `parse_url` itself.
    assert!(parse_url(r#"sftp://robin:CanaryA1@CanaryB2"CanaryC3@perch.example/branch"#).is_err());

    let history = redact_urls(line);
    // Not weaker: the part that a plain `user:password@host` reading finds
    // first (before the embedded '@') is still redacted.
    assert!(
        !history.contains("CanaryA1"),
        "Tier 2 regressed below its documented floor - the ordinary \
         leading password fragment leaked: {history}"
    );
    // Not stronger than documented: the text past the embedded '@' (up to
    // the stray '\"') is NOT guaranteed to be redacted by Tier 2 - if this
    // ever starts passing, Tier 2 was independently strengthened and
    // DESIGN.md's F41.17 text (and this assertion) should be updated to
    // match, not silently left stale.
    assert!(
        history.contains("CanaryB2"),
        "Tier 2's documented narrow limitation no longer reproduces for this \
         composite shape - if that is an intentional strengthening, update \
         DESIGN.md's F41.17 text and this test together: {history}"
    );
}

#[test]
fn tier2_leaves_plain_non_url_text_alone() {
    assert_eq!(
        redact_urls("echo meet me @ the usual spot, bring @ sign too"),
        "echo meet me @ the usual spot, bring @ sign too"
    );
}

// =====================================================================
// 5. parse_url called directly with an unsupported scheme + a password
// =====================================================================

#[test]
fn unsupported_schemes_called_directly_still_redact_a_typed_password() {
    for (line, marker) in [
        (
            "smb://deku:SecretForSmb1@host.example/share",
            "SecretForSmb1",
        ),
        (
            "rsync://deku:SecretForRsync2@host.example/mod",
            "SecretForRsync2",
        ),
        (
            "webdavs://deku:SecretForWebdav3@host.example/dav",
            "SecretForWebdav3",
        ),
    ] {
        // None of these are recognised F41.1 schemes at all.
        assert!(!looks_like_url(line), "{line} should not look like a URL");
        let err = parse_url(line).expect_err("an unrecognised scheme must still be rejected");
        assert!(
            !err.contains(marker),
            "parse_url's rejection text leaked a typed password for an unsupported \
             scheme called directly: {err}"
        );
    }
}

// =====================================================================
// 6. Round-trip correctness (host / port / path / user) via public API
// =====================================================================

fn server_key_from(url: &commander::remote::RemoteUrl) -> ServerKey {
    ServerKey {
        scheme: url.scheme,
        user: url.user.clone().unwrap_or_default(),
        host: url.host.to_lowercase(),
        host_shown: url.host.clone(),
        port: url.port.unwrap_or(url.scheme.default_port()),
    }
}

#[test]
fn round_trip_host_port_path_and_user_for_several_fresh_inputs() {
    for input in [
        "sftp://midna:TwilightMark1@Mirror-Chamber.Example:2244/palace/throne",
        "scp://groose:SkyMark2@Skyloft.Example/statue",
        "ftps://fi:FiMark3@Master-Sword.Example:2121/pedestal",
        "sftp://ravio:RavioMark4@lorule-market.example/", // root
    ] {
        let original = parse_url(input).unwrap_or_else(|e| panic!("{input} must parse: {e}"));
        assert!(original.password.is_some(), "fixture must have a password");

        let path = match &original.path {
            UrlPath::Absolute(p) => p.clone(),
            other => panic!("this check uses absolute-path fixtures only, got {other:?}"),
        };

        let loc = RemoteLoc {
            server: server_key_from(&original),
            path: path.clone(),
        };
        let shown = loc.shown();

        // The shown text never contains the password.
        if let Some(pw) = &original.password {
            assert!(
                !shown.contains(pw.as_str()),
                "shown() leaked password: {shown}"
            );
        }

        // Reparsing the shown text reproduces the original's non-secret
        // identity exactly: scheme, user, host (as typed/shown), port
        // (explicit when non-default, and still correct when default since
        // `shown()` just omits writing it) and path.
        let reparsed = parse_url(&shown).unwrap_or_else(|e| panic!("{shown} must reparse: {e}"));
        assert_eq!(reparsed.scheme, original.scheme, "{input}");
        assert_eq!(reparsed.user, original.user, "{input}");
        assert_eq!(
            reparsed.host, original.host,
            "{input}: host did not round-trip"
        );
        assert_eq!(
            reparsed.port.unwrap_or(reparsed.scheme.default_port()),
            original.port.unwrap_or(original.scheme.default_port()),
            "{input}: port did not round-trip"
        );
        assert_eq!(
            reparsed.path,
            UrlPath::Absolute(path),
            "{input}: path did not round-trip"
        );
        // The password is intentionally gone - round-tripping it is never
        // the goal (F41.23); only the non-secret identity must survive.
        assert_eq!(reparsed.password, None, "{input}");
    }
}

#[test]
fn round_trip_preserves_a_non_default_port_but_hides_a_default_one() {
    let non_default = parse_url("sftp://groose:pw@skyloft.example:2244/x").expect("parses");
    let loc = RemoteLoc {
        server: server_key_from(&non_default),
        path: match &non_default.path {
            UrlPath::Absolute(p) => p.clone(),
            _ => unreachable!(),
        },
    };
    assert!(loc.shown().contains(":2244"), "{}", loc.shown());

    let default_port = parse_url("sftp://groose:pw@skyloft.example:22/x").expect("parses");
    let loc = RemoteLoc {
        server: server_key_from(&default_port),
        path: match &default_port.path {
            UrlPath::Absolute(p) => p.clone(),
            _ => unreachable!(),
        },
    };
    assert!(
        !loc.shown().contains(":22"),
        "default port must be hidden in the shown text: {}",
        loc.shown()
    );
}
