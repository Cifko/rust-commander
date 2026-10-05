//! Integration tests for `theme.rs`, per docs/DESIGN.md T28 (F9's data model
//! and settings integration). `Rgb`'s own leaf hex-parsing/formatting logic
//! is unit-tested in `src/theme.rs` instead - see that module's test list
//! for why.

use commander::settings::{from_toml_str, to_toml_string, Settings};
use commander::theme::{
    contrast_ratio, CustomTheme, OsTheme, Rgb, ThemeColors, ThemeSel, ThemeSettings,
    BUILTIN_THEMES, DARK, LIGHT,
};

// ---- F9.2: the Light/Dark values; ThemeSettings::default(); colors(System, os) ----

#[test]
fn light_and_dark_have_the_f9_table_values() {
    assert_eq!(LIGHT.background, Rgb::new(0xF3, 0xF3, 0xF3));
    assert_eq!(LIGHT.text, Rgb::new(0x1A, 0x1A, 0x1A));
    assert_eq!(LIGHT.muted_text, Rgb::new(0x7A, 0x7A, 0x7A));
    assert_eq!(LIGHT.active_header, Rgb::new(0x0A, 0x5F, 0xC8));
    assert_eq!(LIGHT.list_background, Rgb::new(0xFF, 0xFF, 0xFF));
    assert_eq!(LIGHT.list_stripe, Rgb::new(0xF5, 0xF7, 0xFA));
    assert_eq!(LIGHT.cursor_background, Rgb::new(0xCC, 0xE4, 0xF7));
    assert_eq!(LIGHT.cursor_text, Rgb::new(0x00, 0x00, 0x00));
    assert_eq!(LIGHT.marked_text, Rgb::new(0xD0, 0x00, 0x00));
    assert_eq!(LIGHT.accent, Rgb::new(0x0A, 0x64, 0xD2));
    assert_eq!(LIGHT.widget_background, Rgb::new(0xE6, 0xE6, 0xE6));
    assert_eq!(LIGHT.dialog_background, Rgb::new(0xFA, 0xFA, 0xFA));
    assert_eq!(LIGHT.border, Rgb::new(0xC8, 0xC8, 0xC8));
    assert_eq!(LIGHT.error_text, Rgb::new(0xC0, 0x00, 0x00));

    assert_eq!(DARK.background, Rgb::new(0x1E, 0x1E, 0x1E));
    assert_eq!(DARK.text, Rgb::new(0xDC, 0xDC, 0xDC));
    assert_eq!(DARK.muted_text, Rgb::new(0x8C, 0x8C, 0x8C));
    assert_eq!(DARK.active_header, Rgb::new(0x5A, 0xA0, 0xFF));
    assert_eq!(DARK.list_background, Rgb::new(0x18, 0x18, 0x18));
    assert_eq!(DARK.list_stripe, Rgb::new(0x20, 0x20, 0x20));
    assert_eq!(DARK.cursor_background, Rgb::new(0x26, 0x4F, 0x78));
    assert_eq!(DARK.cursor_text, Rgb::new(0xFF, 0xFF, 0xFF));
    assert_eq!(DARK.marked_text, Rgb::new(0xFF, 0x50, 0x50));
    assert_eq!(DARK.accent, Rgb::new(0x3C, 0x8C, 0xE6));
    assert_eq!(DARK.widget_background, Rgb::new(0x2D, 0x2D, 0x2D));
    assert_eq!(DARK.dialog_background, Rgb::new(0x25, 0x25, 0x26));
    assert_eq!(DARK.border, Rgb::new(0x3C, 0x3C, 0x3C));
    assert_eq!(DARK.error_text, Rgb::new(0xFF, 0x64, 0x64));
}

#[test]
fn builtin_themes_are_light_then_dark_in_that_order() {
    assert_eq!(BUILTIN_THEMES, [("Light", LIGHT), ("Dark", DARK)]);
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
    for clashing_name in ["system", "LIGHT", "Dark"] {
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
fn delete_of_system_light_or_dark_changes_nothing() {
    let mut settings = ThemeSettings::default();
    settings.custom.push(CustomTheme {
        name: "My dark".to_string(),
        colors: DARK,
    });

    assert_eq!(settings.delete(ThemeSel::System), ThemeSel::System);
    assert_eq!(settings.delete(ThemeSel::Builtin(0)), ThemeSel::Builtin(0));
    assert_eq!(settings.delete(ThemeSel::Builtin(1)), ThemeSel::Builtin(1));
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

// ---- T47/F18.2: `contrast_ratio` and `ThemeColors::on_accent` ----------

#[test]
fn builtin_on_accent_values_match_the_f9_table() {
    assert_eq!(LIGHT.on_accent(), Rgb::new(0xFF, 0xFF, 0xFF));
    assert_eq!(DARK.on_accent(), Rgb::new(0x18, 0x18, 0x18));
}

#[test]
fn builtin_on_accent_meets_the_4_5_to_1_guideline_against_accent() {
    for theme in [&LIGHT, &DARK] {
        let ratio = contrast_ratio(theme.on_accent(), theme.accent);
        assert!(
            ratio >= 4.5,
            "{theme:?}: on_accent/accent contrast should be at least 4.5:1, got {ratio}"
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
    assert_eq!(theme.on_accent(), Rgb::new(0x1A, 0x1A, 0x1A));
    assert_eq!(theme.on_accent(), theme.text);
}

// ---- T48/F1.7/F9.10: panel scrollbar thumb/track contrast (Q58) --------

#[test]
fn builtin_muted_text_on_background_meets_the_3_to_1_guideline() {
    for theme in [&LIGHT, &DARK] {
        let ratio = contrast_ratio(theme.muted_text, theme.background);
        assert!(
            ratio >= 3.0,
            "{theme:?}: the panel scrollbar's muted_text thumb on its \
             background track should be at least 3:1, got {ratio}"
        );
    }
}
