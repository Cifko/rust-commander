//! Integration tests for `theme.rs`, per docs/DESIGN.md T28 (F9's data model
//! and settings integration). `Rgb`'s own leaf hex-parsing/formatting logic
//! is unit-tested in `src/theme.rs` instead - see that module's test list
//! for why.

use commander::settings::{from_toml_str, to_toml_string, Settings};
use commander::theme::{
    contrast_ratio, CustomTheme, OsTheme, Rgb, ThemeColors, ThemeSel, ThemeSettings,
    BUILTIN_THEMES, DARK, LIGHT, WARM_PAPER,
};

// ---- F19.1: the Light/Dark/Warm Paper values; ThemeSettings::default(); colors(System, os) ----

#[test]
fn light_dark_and_warm_paper_have_the_f19_1_table_values() {
    assert_eq!(LIGHT.background, Rgb::new(0xF6, 0xF4, 0xF0));
    assert_eq!(LIGHT.text, Rgb::new(0x2B, 0x28, 0x24));
    assert_eq!(LIGHT.muted_text, Rgb::new(0x71, 0x6C, 0x62));
    assert_eq!(LIGHT.active_header, Rgb::new(0x2F, 0x55, 0xD4));
    assert_eq!(LIGHT.list_background, Rgb::new(0xFF, 0xFF, 0xFF));
    assert_eq!(LIGHT.list_stripe, Rgb::new(0xF9, 0xF7, 0xF3));
    assert_eq!(LIGHT.cursor_background, Rgb::new(0xEA, 0xF0, 0xFE));
    assert_eq!(LIGHT.cursor_text, Rgb::new(0x1E, 0x3A, 0x8A));
    assert_eq!(LIGHT.marked_text, Rgb::new(0xB4, 0x47, 0x3D));
    assert_eq!(LIGHT.accent, Rgb::new(0x4C, 0x6F, 0xEF));
    assert_eq!(LIGHT.widget_background, Rgb::new(0xEA, 0xE6, 0xDF));
    assert_eq!(LIGHT.dialog_background, Rgb::new(0xFC, 0xFB, 0xF8));
    assert_eq!(LIGHT.border, Rgb::new(0xE6, 0xE1, 0xD7));
    assert_eq!(LIGHT.error_text, Rgb::new(0xB4, 0x47, 0x3D));

    assert_eq!(DARK.background, Rgb::new(0x14, 0x16, 0x1B));
    assert_eq!(DARK.text, Rgb::new(0xE7, 0xE4, 0xDD));
    assert_eq!(DARK.muted_text, Rgb::new(0x9A, 0x96, 0x90));
    assert_eq!(DARK.active_header, Rgb::new(0x37, 0xD6, 0xC4));
    assert_eq!(DARK.list_background, Rgb::new(0x20, 0x23, 0x2B));
    assert_eq!(DARK.list_stripe, Rgb::new(0x25, 0x28, 0x30));
    assert_eq!(DARK.cursor_background, Rgb::new(0x1B, 0x37, 0x32));
    assert_eq!(DARK.cursor_text, Rgb::new(0xBF, 0xF7, 0xEE));
    assert_eq!(DARK.marked_text, Rgb::new(0xF0, 0x84, 0x7A));
    assert_eq!(DARK.accent, Rgb::new(0x37, 0xD6, 0xC4));
    assert_eq!(DARK.widget_background, Rgb::new(0x2A, 0x2E, 0x37));
    assert_eq!(DARK.dialog_background, Rgb::new(0x23, 0x26, 0x2E));
    assert_eq!(DARK.border, Rgb::new(0x2E, 0x32, 0x3C));
    assert_eq!(DARK.error_text, Rgb::new(0xF0, 0x84, 0x7A));

    assert_eq!(WARM_PAPER.background, Rgb::new(0xF2, 0xEE, 0xE6));
    assert_eq!(WARM_PAPER.text, Rgb::new(0x33, 0x2B, 0x22));
    assert_eq!(WARM_PAPER.muted_text, Rgb::new(0x86, 0x79, 0x6A));
    assert_eq!(WARM_PAPER.active_header, Rgb::new(0x6D, 0x28, 0xD9));
    assert_eq!(WARM_PAPER.list_background, Rgb::new(0xFF, 0xFD, 0xF8));
    assert_eq!(WARM_PAPER.list_stripe, Rgb::new(0xF9, 0xF5, 0xEC));
    assert_eq!(WARM_PAPER.cursor_background, Rgb::new(0xF1, 0xEB, 0xFE));
    assert_eq!(WARM_PAPER.cursor_text, Rgb::new(0x4C, 0x1D, 0x95));
    assert_eq!(WARM_PAPER.marked_text, Rgb::new(0xC2, 0x48, 0x3D));
    assert_eq!(WARM_PAPER.accent, Rgb::new(0x6D, 0x28, 0xD9));
    assert_eq!(WARM_PAPER.widget_background, Rgb::new(0xE6, 0xE0, 0xD5));
    assert_eq!(WARM_PAPER.dialog_background, Rgb::new(0xFB, 0xF8, 0xF2));
    assert_eq!(WARM_PAPER.border, Rgb::new(0xE8, 0xE1, 0xD2));
    assert_eq!(WARM_PAPER.error_text, Rgb::new(0xB0, 0x3E, 0x33));
}

#[test]
fn builtin_themes_are_light_dark_then_warm_paper_in_that_order() {
    assert_eq!(
        BUILTIN_THEMES,
        [("Light", LIGHT), ("Dark", DARK), ("Warm Paper", WARM_PAPER)]
    );
}

#[test]
fn theme_settings_default_has_active_system_and_active_sel_system() {
    let settings = ThemeSettings::default();
    assert_eq!(settings.active, "System");
    assert!(settings.custom.is_empty());
    assert_eq!(settings.active_sel(), ThemeSel::System);
}

#[test]
fn colors_of_system_gives_light_for_unknown_and_light_and_dark_for_dark() {
    let settings = ThemeSettings::default();
    assert_eq!(
        settings.colors(ThemeSel::System, OsTheme::Unknown),
        LIGHT,
        "F9.2: no OS report shows Light"
    );
    assert_eq!(settings.colors(ThemeSel::System, OsTheme::Light), LIGHT);
    assert_eq!(settings.colors(ThemeSel::System, OsTheme::Dark), DARK);

    // F19/T49: `System` never resolves to `Warm Paper`, for any OS report.
    for os in [OsTheme::Unknown, OsTheme::Light, OsTheme::Dark] {
        assert_ne!(
            settings.colors(ThemeSel::System, os),
            WARM_PAPER,
            "System must never show Warm Paper, got it for {os:?}"
        );
    }
}

#[test]
fn os_builtin_maps_dark_to_builtin_1_and_light_or_unknown_to_builtin_0() {
    assert_eq!(
        ThemeSettings::os_builtin(OsTheme::Dark),
        ThemeSel::Builtin(1)
    );
    assert_eq!(
        ThemeSettings::os_builtin(OsTheme::Light),
        ThemeSel::Builtin(0)
    );
    assert_eq!(
        ThemeSettings::os_builtin(OsTheme::Unknown),
        ThemeSel::Builtin(0)
    );
}

#[test]
fn find_is_case_insensitive_and_covers_system_builtin_and_custom() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: DARK,
    });

    assert_eq!(settings.find("system"), Some(ThemeSel::System));
    assert_eq!(settings.find("SYSTEM"), Some(ThemeSel::System));
    assert_eq!(settings.find("light"), Some(ThemeSel::Builtin(0)));
    assert_eq!(settings.find("DARK"), Some(ThemeSel::Builtin(1)));
    assert_eq!(settings.find("my dark"), Some(ThemeSel::Custom(0)));
    assert_eq!(settings.find("MY DARK"), Some(ThemeSel::Custom(0)));
    assert_eq!(settings.find("nope"), None);
}

#[test]
fn find_name_and_colors_resolve_warm_paper_as_builtin_2() {
    let settings = ThemeSettings::default();

    assert_eq!(
        settings.find("warm paper"),
        Some(ThemeSel::Builtin(2)),
        "F19/T49: Warm Paper is appended at index 2"
    );
    assert_eq!(settings.find("WARM PAPER"), Some(ThemeSel::Builtin(2)));
    assert_eq!(settings.name(ThemeSel::Builtin(2)), "Warm Paper");

    for os in [OsTheme::Unknown, OsTheme::Light, OsTheme::Dark] {
        assert_eq!(
            settings.colors(ThemeSel::Builtin(2), os),
            WARM_PAPER,
            "Builtin(2) resolves to WARM_PAPER regardless of os, got it for {os:?}"
        );
    }
}

#[test]
fn a_settings_file_with_active_warm_paper_loads_as_builtin_2_and_round_trips() {
    let settings = from_toml_str("[theme]\nactive = \"Warm Paper\"\n").expect("valid file");
    assert_eq!(settings.theme.active_sel(), ThemeSel::Builtin(2));

    let text = to_toml_string(&settings);
    let loaded = from_toml_str(&text).expect("round trip");
    assert_eq!(loaded, settings);
    assert_eq!(loaded.theme.active_sel(), ThemeSel::Builtin(2));
}

#[test]
fn active_sel_falls_back_to_system_for_an_unknown_active_name() {
    let settings = ThemeSettings {
        active: "Does not exist".to_string(),
        ..Default::default()
    };
    assert_eq!(settings.active_sel(), ThemeSel::System);
}

#[test]
fn active_sel_matches_the_active_name_case_insensitively() {
    let settings = ThemeSettings {
        active: "dark".to_string(),
        ..Default::default()
    };
    assert_eq!(settings.active_sel(), ThemeSel::Builtin(1));
}

// ---- F9.4: New/duplicate naming, including duplicate(System, Dark) ----

#[test]
fn duplicate_dark_twice_gives_dark_copy_then_dark_copy_2() {
    let mut settings = ThemeSettings::default();

    let first = settings.duplicate(ThemeSel::Builtin(1), OsTheme::Unknown);
    assert_eq!(settings.name(first), "Dark copy");
    assert_eq!(settings.colors(first, OsTheme::Unknown), DARK);

    let second = settings.duplicate(ThemeSel::Builtin(1), OsTheme::Unknown);
    assert_eq!(settings.name(second), "Dark copy 2");
    assert_eq!(settings.colors(second, OsTheme::Unknown), DARK);
}

#[test]
fn duplicate_system_in_dark_mode_gives_dark_copy_with_the_dark_values() {
    let mut settings = ThemeSettings::default();

    let sel = settings.duplicate(ThemeSel::System, OsTheme::Dark);

    assert_eq!(
        settings.name(sel),
        "Dark copy",
        "F9.4: New on System with Windows in dark mode gives \"Dark copy\""
    );
    assert_eq!(settings.colors(sel, OsTheme::Dark), DARK);
}

#[test]
fn duplicate_of_a_custom_theme_with_untrimmed_whitespace_in_its_name_trims_the_base_name() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "  Mine  ".to_string(),
        colors: DARK,
    });

    let sel = settings.duplicate(ThemeSel::Custom(0), OsTheme::Unknown);

    assert_eq!(
        settings.name(sel),
        "Mine copy",
        "the base name must be trimmed before \" copy\" is appended, \
         not \"Mine   copy\" (untrimmed name with trailing spaces)"
    );
}

#[test]
fn duplicate_warm_paper_twice_gives_warm_paper_copy_then_warm_paper_copy_2() {
    let mut settings = ThemeSettings::default();

    let first = settings.duplicate(ThemeSel::Builtin(2), OsTheme::Unknown);
    assert_eq!(settings.name(first), "Warm Paper copy");
    assert_eq!(settings.colors(first, OsTheme::Unknown), WARM_PAPER);

    let second = settings.duplicate(ThemeSel::Builtin(2), OsTheme::Unknown);
    assert_eq!(settings.name(second), "Warm Paper copy 2");
    assert_eq!(settings.colors(second, OsTheme::Unknown), WARM_PAPER);
}

#[test]
fn duplicate_returns_the_new_themes_selection() {
    let mut settings = ThemeSettings::default();
    let sel = settings.duplicate(ThemeSel::Builtin(0), OsTheme::Unknown);
    assert_eq!(sel, ThemeSel::Custom(0));
}

// ---- F9.6: both error messages, including a clash in a different case ----

#[test]
fn validate_names_rejects_an_empty_trimmed_name() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "   ".to_string(),
        colors: LIGHT,
    });
    assert_eq!(
        settings.validate_names(),
        Err("Theme name cannot be empty".to_string())
    );
}

#[test]
fn validate_names_rejects_a_name_clashing_with_a_builtin_in_a_different_case() {
    for clashing_name in ["system", "LIGHT", "Dark", "warm paper"] {
        let mut settings = ThemeSettings::default();
        settings.custom.push(CustomTheme {
            name: clashing_name.to_string(),
            colors: LIGHT,
        });
        assert_eq!(
            settings.validate_names(),
            Err(format!("A theme named \"{clashing_name}\" already exists"))
        );
    }
}

#[test]
fn validate_names_rejects_two_custom_themes_with_the_same_name_case_insensitively() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My theme".to_string(),
        colors: LIGHT,
    });
    settings.custom.push(CustomTheme {
        name: "MY THEME".to_string(),
        colors: DARK,
    });
    // Returns the first clash found, in `self.custom`'s order - here that's
    // the first entry, "My theme", not the second, "MY THEME".
    assert_eq!(
        settings.validate_names(),
        Err("A theme named \"My theme\" already exists".to_string())
    );
}

#[test]
fn validate_names_accepts_distinct_valid_names() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: DARK,
    });
    settings.custom.push(CustomTheme {
        name: "My light".to_string(),
        colors: LIGHT,
    });
    assert_eq!(settings.validate_names(), Ok(()));
}

// ---- F9.7: delete ------------------------------------------------------

#[test]
fn delete_of_a_custom_theme_removes_it_and_returns_system() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: DARK,
    });

    let sel = settings.delete(ThemeSel::Custom(0));

    assert_eq!(sel, ThemeSel::System);
    assert!(settings.custom.is_empty());
}

#[test]
fn delete_of_system_or_any_builtin_changes_nothing() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: DARK,
    });

    assert_eq!(settings.delete(ThemeSel::System), ThemeSel::System);
    assert_eq!(settings.delete(ThemeSel::Builtin(0)), ThemeSel::Builtin(0));
    assert_eq!(settings.delete(ThemeSel::Builtin(1)), ThemeSel::Builtin(1));
    assert_eq!(
        settings.delete(ThemeSel::Builtin(2)),
        ThemeSel::Builtin(2),
        "F19/T49: Warm Paper (Builtin(2)) can't be deleted either"
    );
    assert_eq!(
        settings.custom.len(),
        1,
        "deleting System/a builtin must not touch the custom themes"
    );
}

// ---- F9.8: bad hex, default active, missing active, "dark" case, unknown name ----

#[test]
fn bad_hex_makes_the_whole_settings_file_invalid() {
    let bad = "[theme]\nactive = \"System\"\n\n[[theme.custom]]\nname = \"Bad\"\n[theme.custom.colors]\nbackground = \"#12345\"\n";
    assert!(from_toml_str(bad).is_err());
    let bad = "[theme]\nactive = \"System\"\n\n[[theme.custom]]\nname = \"Bad\"\n[theme.custom.colors]\nbackground = \"blue\"\n";
    assert!(from_toml_str(bad).is_err());
}

#[test]
fn default_settings_write_active_system() {
    let text = to_toml_string(&Settings::default());
    assert!(
        text.contains("active = \"System\""),
        "expected `active = \"System\"` in:\n{text}"
    );
}

#[test]
fn a_settings_file_without_active_loads_as_system() {
    let settings = from_toml_str("").expect("empty file is valid");
    assert_eq!(settings.theme.active, "System");
    assert_eq!(settings.theme.active_sel(), ThemeSel::System);
}

#[test]
fn active_dark_lowercase_loads_as_builtin_1() {
    let settings = from_toml_str("[theme]\nactive = \"dark\"\n").expect("valid file");
    assert_eq!(settings.theme.active_sel(), ThemeSel::Builtin(1));
}

#[test]
fn an_unknown_active_name_gives_system_with_no_error() {
    let settings = from_toml_str("[theme]\nactive = \"Does not exist\"\n").expect("valid file");
    assert_eq!(settings.theme.active_sel(), ThemeSel::System);
}

// ---- F9.12: missing role keys fall back to Light -----------------------

#[test]
fn missing_role_keys_fall_back_to_light() {
    let toml = "background = \"#1E1E1E\"\ntext = \"#DCDCDC\"\nmarked_text = \"#FFB000\"\n";
    let colors: ThemeColors = toml::from_str(toml).expect("partial colours table");
    assert_eq!(colors.background, Rgb::new(0x1E, 0x1E, 0x1E));
    assert_eq!(colors.text, Rgb::new(0xDC, 0xDC, 0xDC));
    assert_eq!(colors.marked_text, Rgb::new(0xFF, 0xB0, 0x00));
    // Every other role takes Light's value.
    assert_eq!(colors.muted_text, LIGHT.muted_text);
    assert_eq!(colors.active_header, LIGHT.active_header);
    assert_eq!(colors.list_background, LIGHT.list_background);
    assert_eq!(colors.list_stripe, LIGHT.list_stripe);
    assert_eq!(colors.cursor_background, LIGHT.cursor_background);
    assert_eq!(colors.cursor_text, LIGHT.cursor_text);
    assert_eq!(colors.accent, LIGHT.accent);
    assert_eq!(colors.widget_background, LIGHT.widget_background);
    assert_eq!(colors.dialog_background, LIGHT.dialog_background);
    assert_eq!(colors.border, LIGHT.border);
    assert_eq!(colors.error_text, LIGHT.error_text);
}

#[test]
fn a_custom_theme_with_no_colors_table_at_all_uses_every_light_value() {
    let theme: CustomTheme = toml::from_str("name = \"Bare\"\n").expect("no colours table");
    assert_eq!(theme.colors, LIGHT);
}

// ---- Settings round trip with a custom theme ---------------------------

#[test]
fn settings_round_trip_with_a_custom_theme() {
    let mut settings = Settings::default();
    settings.theme.active = "My dark".to_string();
    settings.theme.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: ThemeColors {
            marked_text: Rgb::new(0xFF, 0xB0, 0x00),
            ..DARK
        },
    });

    let text = to_toml_string(&settings);
    let loaded = from_toml_str(&text).expect("round trip");
    assert_eq!(loaded, settings);
}

// ---- T47/F18.2 (F19.1 for Warm Paper): `contrast_ratio` and `ThemeColors::on_accent` ----

#[test]
fn builtin_on_accent_values_match_the_f19_1_table() {
    assert_eq!(LIGHT.on_accent(), Rgb::new(0xFF, 0xFF, 0xFF));
    assert_eq!(DARK.on_accent(), Rgb::new(0x20, 0x23, 0x2B));
    assert_eq!(WARM_PAPER.on_accent(), Rgb::new(0xFF, 0xFD, 0xF8));
}

#[test]
fn builtin_on_accent_meets_the_4_5_to_1_guideline_against_accent() {
    // F19.4: `Light`'s `accent` is only 4.35:1 against `on_accent` and stays
    // exactly as approved, so it is excluded here per Q61's resolution:
    // `#4C6FEF` is kept exactly despite being under the 4.5:1 guideline.
    // `Dark` and `Warm Paper` must still meet 4.5:1.
    for (name, theme) in BUILTIN_THEMES {
        if name == "Light" {
            continue;
        }
        let ratio = contrast_ratio(theme.on_accent(), theme.accent);
        assert!(
            ratio >= 4.5,
            "{name}: on_accent/accent contrast should be at least 4.5:1, got {ratio}"
        );
    }
}

#[test]
fn contrast_ratio_examples() {
    let black = Rgb::new(0x00, 0x00, 0x00);
    let white = Rgb::new(0xFF, 0xFF, 0xFF);
    assert!(
        (contrast_ratio(black, white) - 21.0).abs() <= 0.01,
        "black on white should be 21:1"
    );
    assert!(
        (contrast_ratio(white, black) - 21.0).abs() <= 0.01,
        "contrast_ratio should not depend on argument order"
    );
    assert!(
        (contrast_ratio(LIGHT.accent, LIGHT.accent) - 1.0).abs() <= 0.01,
        "a colour against itself should be 1:1"
    );
}

#[test]
fn on_accent_of_a_custom_theme_with_a_bright_accent_picks_text_not_list_background() {
    let theme = ThemeColors {
        accent: Rgb::new(0xFF, 0xFF, 0x00),
        ..LIGHT
    };
    assert_eq!(theme.on_accent(), Rgb::new(0x2B, 0x28, 0x24));
    assert_eq!(theme.on_accent(), theme.text);
}

// ---- T48/F1.7/F9.10 (F19.4 for Warm Paper): panel scrollbar thumb/track contrast (Q58) ----

#[test]
fn builtin_muted_text_on_background_meets_the_3_to_1_guideline() {
    for (name, theme) in BUILTIN_THEMES {
        let ratio = contrast_ratio(theme.muted_text, theme.background);
        assert!(
            ratio >= 3.0,
            "{name}: the panel scrollbar's muted_text thumb on its \
             background track should be at least 3:1, got {ratio}"
        );
    }
}

// ---- T51/Q68 (F19.6): the scrollbar track inside the rounded table area is list_background ----

#[test]
fn builtin_muted_text_on_list_background_meets_the_3_to_1_guideline() {
    for (name, theme) in BUILTIN_THEMES {
        let ratio = contrast_ratio(theme.muted_text, theme.list_background);
        assert!(
            ratio >= 3.0,
            "{name}: the panel scrollbar's muted_text thumb on its \
             list_background track (T51, Q68) should be at least 3:1, got {ratio}"
        );
    }
}

// ---- F19.4/T49: the full contrast-check table, for every built-in -----

#[test]
fn f19_4_contrast_checks_hold_for_every_builtin() {
    for (name, theme) in BUILTIN_THEMES {
        let text_on_list = contrast_ratio(theme.text, theme.list_background);
        assert!(
            text_on_list >= 4.5,
            "{name}: text on list_background should be at least 4.5:1, got {text_on_list}"
        );

        // T54/5.7: also the "Selected text in a focused field" row -
        // `set_text_field_selection` paints selected text in `cursor_text`
        // on a `cursor_background` fill, the exact same pair.
        let cursor = contrast_ratio(theme.cursor_text, theme.cursor_background);
        assert!(
            cursor >= 4.5,
            "{name}: cursor_text on cursor_background should be at least 4.5:1, got {cursor}"
        );

        // T54/5.7: "Focused field border and caret" - `set_text_field_
        // selection` paints both in `cursor_text`, on the field's own
        // `widget_background` fill (`visuals_for`'s `extreme_bg_color`
        // mapping). The 3:1 guideline for non-text UI, as T48's own
        // scrollbar row above uses.
        let cursor_on_widget_bg = contrast_ratio(theme.cursor_text, theme.widget_background);
        assert!(
            cursor_on_widget_bg >= 3.0,
            "{name}: cursor_text on widget_background should be at least \
             3:1, got {cursor_on_widget_bg}"
        );

        let marked = contrast_ratio(theme.marked_text, theme.list_background);
        assert!(
            marked >= 4.5,
            "{name}: marked_text on list_background should be at least 4.5:1, got {marked}"
        );

        let error_on_bg = contrast_ratio(theme.error_text, theme.background);
        assert!(
            error_on_bg >= 4.5,
            "{name}: error_text on background should be at least 4.5:1, got {error_on_bg}"
        );

        let error_on_dialog = contrast_ratio(theme.error_text, theme.dialog_background);
        assert!(
            error_on_dialog >= 4.5,
            "{name}: error_text on dialog_background should be at least 4.5:1, got {error_on_dialog}"
        );

        let header = contrast_ratio(theme.active_header, theme.background);
        assert!(
            header >= 4.5,
            "{name}: active_header on background should be at least 4.5:1, got {header}"
        );

        let muted = contrast_ratio(theme.muted_text, theme.background);
        assert!(
            muted >= 3.0,
            "{name}: muted_text on background should be at least 3:1, got {muted}"
        );

        // T54/5.7: also the "Highlighted item in an open combo list" row -
        // `set_list_selection` paints it in `on_accent` on the unchanged
        // `accent` fill, the exact same pair. Light is excluded from the
        // 4.5:1 check per Q61's resolution: #4C6FEF is kept exactly
        // despite being under the 4.5:1 guideline (its on_accent/accent
        // contrast is only 4.35:1) - checked against the 3:1 guideline
        // instead (T54's accepted Q61 exception).
        let on_accent = contrast_ratio(theme.on_accent(), theme.accent);
        if name == "Light" {
            assert!(
                on_accent >= 3.0,
                "{name}: on_accent on accent should be at least 3:1, got {on_accent}"
            );
        } else {
            assert!(
                on_accent >= 4.5,
                "{name}: on_accent on accent should be at least 4.5:1, got {on_accent}"
            );
        }
    }
}
