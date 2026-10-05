//! Customizable colour themes (F9): [`Rgb`], the 14 [`ThemeColors`] roles,
//! the `LIGHT`/`DARK` built-in colour sets, and [`ThemeSettings`] (the
//! `[theme]` section of the settings file, F9.8). This module is
//! `egui`-free, by design (DESIGN.md section 5.1: "theme.rs (F9) ... "); the
//! `egui::Color32`/`egui::Visuals` side of theming (`Palette`, `visuals_for`,
//! `apply_theme`, `os_theme_from`) is `ui/palette.rs`'s job, added in T29.
//!
//! T28 builds the whole data model and its settings-file integration: this
//! module, `Settings::theme` (`settings.rs`), `AppState::os_theme` and
//! `SettingsDraft::selected` (`app.rs`), and the `AppState::confirm_dialog`
//! Settings OK sequence's step 1 (`validate_names`) and step 2 (`new.theme.
//! active` from `name(draft.selected)`, F9.13). There is no UI for any of
//! this yet - the Settings dialog still shows T23's empty `Theme` section
//! placeholder until T30.

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// An opaque RGB colour, serialized as a `"#RRGGBB"` TOML string (F9.8):
/// [`Rgb::from_hex`] reads the two hex digits per channel case-insensitively
/// (`u8::from_str_radix` with radix 16 already accepts both cases), and
/// [`Rgb::to_hex`]/[`Serialize`] always write uppercase hex digits, matching
/// F9.8's "Hex colours are read case-insensitively and written in uppercase
/// (`#0A64D2`)".
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Builds an `Rgb` directly from its three channels - used by the `LIGHT`/
    /// `DARK` constants below, where a `const fn` lets the F9 table's values
    /// be written as plain `const` items instead of built at runtime.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parses a `"#RRGGBB"` string (F9.8): the leading `#` is required, and
    /// the six characters after it must be hex digits (either case). Anything
    /// else - a wrong length, no `#`, or a non-hex character, e.g. `#12345`
    /// or `"blue"` from F9.8's own examples - is an `Err` describing what was
    /// wrong, which callers (`Rgb`'s `Deserialize` impl, in particular) turn
    /// into "the whole file is invalid" (F6.6/F9.8).
    pub fn from_hex(s: &str) -> Result<Rgb, String> {
        let digits = s
            .strip_prefix('#')
            .ok_or_else(|| format!("invalid colour {s:?}: expected \"#RRGGBB\""))?;
        if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "invalid colour {s:?}: expected 6 hex digits after '#'"
            ));
        }
        let channel = |part: &str| {
            u8::from_str_radix(part, 16)
                .map_err(|_| format!("invalid colour {s:?}: {part:?} is not a hex byte"))
        };
        let r = channel(&digits[0..2])?;
        let g = channel(&digits[2..4])?;
        let b = channel(&digits[4..6])?;
        Ok(Rgb { r, g, b })
    }

    /// Formats as `"#RRGGBB"` with uppercase hex digits (F9.8).
    pub fn to_hex(&self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// The colour's relative luminance, in the usual `[0, 1]` sRGB sense
    /// (linearize each 8-bit channel, then weight by
    /// `0.2126 R + 0.7152 G + 0.0722 B`). F9.9 uses this on `background` to
    /// pick egui's dark-or-light base visuals (below 0.5 is dark).
    pub fn relative_luminance(&self) -> f32 {
        fn linearize(channel: u8) -> f32 {
            let c = channel as f32 / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linearize(self.r) + 0.7152 * linearize(self.g) + 0.0722 * linearize(self.b)
    }
}

impl Serialize for Rgb {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RgbVisitor;
        impl Visitor<'_> for RgbVisitor {
            type Value = Rgb;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a \"#RRGGBB\" colour string")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> Result<Rgb, E> {
                Rgb::from_hex(v).map_err(de::Error::custom)
            }
        }
        deserializer.deserialize_str(RgbVisitor)
    }
}

/// The 14 colour roles a theme fixes (F9's role table). `#[serde(default)]`
/// on the struct means a `[theme.custom.colors]` table missing some of these
/// keys takes the missing ones from [`Default::default`] - which this type
/// implements as [`LIGHT`], matching F9.12 ("A custom theme in the file that
/// is missing some role keys takes those roles from `Light`").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeColors {
    pub background: Rgb,
    pub text: Rgb,
    pub muted_text: Rgb,
    pub active_header: Rgb,
    pub list_background: Rgb,
    pub list_stripe: Rgb,
    pub cursor_background: Rgb,
    pub cursor_text: Rgb,
    pub marked_text: Rgb,
    pub accent: Rgb,
    pub widget_background: Rgb,
    pub dialog_background: Rgb,
    pub border: Rgb,
    pub error_text: Rgb,
}

impl Default for ThemeColors {
    /// F9.12: missing roles come from `Light`.
    fn default() -> Self {
        LIGHT
    }
}

impl ThemeColors {
    /// The label colour to use on an `accent`-filled surface (F18.2, T47;
    /// DESIGN.md 5.5 "Text on an `accent` fill"): whichever of
    /// `list_background` and `text` has the higher [`contrast_ratio`]
    /// against `accent`, `list_background` winning a tie. Derived from the
    /// existing roles rather than a 15th one (Q56), so this needs no
    /// settings-schema change and works for custom themes automatically.
    pub fn on_accent(&self) -> Rgb {
        let list_contrast = contrast_ratio(self.list_background, self.accent);
        let text_contrast = contrast_ratio(self.text, self.accent);
        if list_contrast >= text_contrast {
            self.list_background
        } else {
            self.text
        }
    }
}

/// The WCAG relative-luminance contrast ratio between two colours (T47;
/// DESIGN.md 5.5 "Text on an `accent` fill"): `(L1 + 0.05) / (L2 + 0.05)`,
/// where `L1`/`L2` are `a`/`b`'s [`Rgb::relative_luminance`] with the larger
/// one as `L1` - so the result is always `>= 1.0` and does not depend on
/// argument order (`contrast_ratio(a, b) == contrast_ratio(b, a)`), matching
/// the usual WCAG definition (black on white, or white on black, is 21:1).
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let la = a.relative_luminance();
    let lb = b.relative_luminance();
    let (lighter, darker) = if la >= lb { (la, lb) } else { (lb, la) };
    (lighter + 0.05) / (darker + 0.05)
}

/// The built-in `Light` theme (F9's colour table, "Light" column).
pub const LIGHT: ThemeColors = ThemeColors {
    background: Rgb::new(0xF3, 0xF3, 0xF3),
    text: Rgb::new(0x1A, 0x1A, 0x1A),
    muted_text: Rgb::new(0x7A, 0x7A, 0x7A),
    active_header: Rgb::new(0x0A, 0x5F, 0xC8),
    list_background: Rgb::new(0xFF, 0xFF, 0xFF),
    list_stripe: Rgb::new(0xF5, 0xF7, 0xFA),
    cursor_background: Rgb::new(0xCC, 0xE4, 0xF7),
    cursor_text: Rgb::new(0x00, 0x00, 0x00),
    marked_text: Rgb::new(0xD0, 0x00, 0x00),
    accent: Rgb::new(0x0A, 0x64, 0xD2),
    widget_background: Rgb::new(0xE6, 0xE6, 0xE6),
    dialog_background: Rgb::new(0xFA, 0xFA, 0xFA),
    border: Rgb::new(0xC8, 0xC8, 0xC8),
    error_text: Rgb::new(0xC0, 0x00, 0x00),
};

/// The built-in `Dark` theme (F9's colour table, "Dark" column).
pub const DARK: ThemeColors = ThemeColors {
    background: Rgb::new(0x1E, 0x1E, 0x1E),
    text: Rgb::new(0xDC, 0xDC, 0xDC),
    muted_text: Rgb::new(0x8C, 0x8C, 0x8C),
    active_header: Rgb::new(0x5A, 0xA0, 0xFF),
    list_background: Rgb::new(0x18, 0x18, 0x18),
    list_stripe: Rgb::new(0x20, 0x20, 0x20),
    cursor_background: Rgb::new(0x26, 0x4F, 0x78),
    cursor_text: Rgb::new(0xFF, 0xFF, 0xFF),
    marked_text: Rgb::new(0xFF, 0x50, 0x50),
    accent: Rgb::new(0x3C, 0x8C, 0xE6),
    widget_background: Rgb::new(0x2D, 0x2D, 0x2D),
    dialog_background: Rgb::new(0x25, 0x25, 0x26),
    border: Rgb::new(0x3C, 0x3C, 0x3C),
    error_text: Rgb::new(0xFF, 0x64, 0x64),
};

/// The two non-`System` built-ins, in the F9.3 combo order (`System` itself
/// comes first there, but has no entry here - it has no colours of its own,
/// F9.2). [`ThemeSettings::os_builtin`] indexes into this by position:
/// `Builtin(0)` is `Light`, `Builtin(1)` is `Dark`.
pub const BUILTIN_THEMES: [(&str, ThemeColors); 2] = [("Light", LIGHT), ("Dark", DARK)];

/// The reserved name of the `System` entry (F9.2): follows the OS light/dark
/// setting live and has no colours or name of its own.
pub const SYSTEM_THEME_NAME: &str = "System";

/// An `egui`-free mirror of `Option<egui::Theme>` (`ui/palette.rs`'s
/// `os_theme_from`, T29, builds one from the real thing every frame). Kept
/// here, not in `ui/palette.rs`, so `theme.rs` and `AppState` can reason
/// about "what does `System` currently show" (F9.2) without depending on
/// `egui`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum OsTheme {
    /// No OS preference is known yet (before the first frame reports one,
    /// or the platform/windowing backend never does). F9.2: treated the same
    /// as `Light`.
    #[default]
    Unknown,
    Light,
    Dark,
}

/// One user-defined theme (F9.4-F9.6): a name, unique among every theme
/// (built-in or custom, case-insensitively, F9.6), and its 14 role colours.
/// `colors` is `#[serde(default)]` so a `[[theme.custom]]` entry with no
/// `[theme.custom.colors]` table at all (every role missing) is valid too,
/// the same as one missing only some roles (F9.12).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomTheme {
    pub name: String,
    #[serde(default)]
    pub colors: ThemeColors,
}

/// The `[theme]` section of the settings file (F9.8): which theme is active,
/// and the user's custom themes. `#[serde(default)]` on the struct, plus a
/// `Default` impl matching F6.10's "follow the OS" default, means a file
/// missing `[theme]` entirely - or missing `active` within it - loads with
/// `active == "System"` and no custom themes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub active: String,
    pub custom: Vec<CustomTheme>,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            active: SYSTEM_THEME_NAME.to_string(),
            custom: Vec::new(),
        }
    }
}

/// Which theme is selected: the reserved `System` entry, one of the two
/// built-ins (indexing [`BUILTIN_THEMES`]), or one of `ThemeSettings::custom`
/// (indexing that `Vec`). Both indices are only ever handed out by
/// `ThemeSettings`'s own methods (`find`, `active_sel`, `duplicate`), so they
/// stay in bounds for the `ThemeSettings` they came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeSel {
    System,
    Builtin(usize),
    Custom(usize),
}

impl ThemeSettings {
    /// Which built-in `System` currently shows for a given OS preference
    /// (F9.2): `Dark` while Windows reports dark mode, `Light` while it
    /// reports light mode or reports nothing at all
    /// (`OsTheme::Light`/`OsTheme::Unknown` are treated the same). Does not
    /// depend on `self` - `System`'s resolved theme is purely a function of
    /// the OS preference, never of the user's custom themes.
    pub fn os_builtin(os: OsTheme) -> ThemeSel {
        match os {
            OsTheme::Dark => ThemeSel::Builtin(1),
            OsTheme::Light | OsTheme::Unknown => ThemeSel::Builtin(0),
        }
    }

    /// Looks up a theme by name, case-insensitively (F9.8): `"system"` (any
    /// case) is always [`ThemeSel::System`], a built-in name is its
    /// `Builtin` index, and otherwise the first custom theme with a matching
    /// name (if any) is its `Custom` index. `None` if nothing matches.
    pub fn find(&self, name: &str) -> Option<ThemeSel> {
        if name.eq_ignore_ascii_case(SYSTEM_THEME_NAME) {
            return Some(ThemeSel::System);
        }
        if let Some(idx) = BUILTIN_THEMES
            .iter()
            .position(|(builtin_name, _)| name.eq_ignore_ascii_case(builtin_name))
        {
            return Some(ThemeSel::Builtin(idx));
        }
        self.custom
            .iter()
            .position(|custom| custom.name.eq_ignore_ascii_case(name))
            .map(ThemeSel::Custom)
    }

    /// The active theme's selection (F9.8): `find(&self.active)`, falling
    /// back to `System` when `active` names a theme that no longer exists
    /// ("If `theme.active` names a theme that does not exist, `System` is
    /// used with no error").
    pub fn active_sel(&self) -> ThemeSel {
        self.find(&self.active).unwrap_or(ThemeSel::System)
    }

    /// The canonical display/stored name of a selection: `"System"`, the
    /// matching entry of [`BUILTIN_THEMES`], or a custom theme's own `name`.
    pub fn name(&self, sel: ThemeSel) -> &str {
        match sel {
            ThemeSel::System => SYSTEM_THEME_NAME,
            ThemeSel::Builtin(idx) => BUILTIN_THEMES[idx].0,
            ThemeSel::Custom(idx) => &self.custom[idx].name,
        }
    }

    /// The 14 role colours a selection currently resolves to. `System`
    /// resolves through [`Self::os_builtin`] (F9.2), so it changes with `os`
    /// even though `self` doesn't.
    pub fn colors(&self, sel: ThemeSel, os: OsTheme) -> ThemeColors {
        match sel {
            ThemeSel::System => self.colors(Self::os_builtin(os), os),
            ThemeSel::Builtin(idx) => BUILTIN_THEMES[idx].1,
            ThemeSel::Custom(idx) => self.custom[idx].colors,
        }
    }

    /// F9.4's `New`: duplicates `sel` into a new custom theme named
    /// `"<name> copy"` (or `"<name> copy 2"`, `"<name> copy 3"`, ... if that
    /// name is already taken, case-insensitively) with `sel`'s current
    /// colours, and returns the new theme's selection. For `System`, both the
    /// base name and the colours come from the built-in it currently shows
    /// (`os_builtin(os)`), per F9.4's own `System`/dark-mode example.
    pub fn duplicate(&mut self, sel: ThemeSel, os: OsTheme) -> ThemeSel {
        let base_sel = match sel {
            ThemeSel::System => Self::os_builtin(os),
            other => other,
        };
        let base_name = self.name(base_sel).trim().to_string();
        let colors = self.colors(base_sel, os);

        let mut candidate = format!("{base_name} copy");
        let mut suffix = 2;
        while self.find(&candidate).is_some() {
            candidate = format!("{base_name} copy {suffix}");
            suffix += 1;
        }

        self.custom.push(CustomTheme {
            name: candidate,
            colors,
        });
        ThemeSel::Custom(self.custom.len() - 1)
    }

    /// F9.7's `Delete`: removes the custom theme `sel` points at, and
    /// returns `System` (`Delete` always moves the selection there, F9.7).
    /// `System` and the built-ins can't be deleted, so `sel` comes back
    /// unchanged for those - `Delete` is disabled for them in the UI (T30),
    /// but this stays a safe no-op rather than panicking either way.
    pub fn delete(&mut self, sel: ThemeSel) -> ThemeSel {
        match sel {
            ThemeSel::Custom(idx) => {
                self.custom.remove(idx);
                ThemeSel::System
            }
            other => other,
        }
    }

    /// F9.6: checks every custom theme's name, trimmed. An empty name (after
    /// trimming) fails with `"Theme name cannot be empty"`; a name equal
    /// (case-insensitively, once trimmed) to a built-in name (`System`,
    /// `Light` or `Dark`) or to another theme's name fails with
    /// `"A theme named \"<name>\" already exists"`, using the trimmed name in
    /// the message. Returns the first failure found, in `self.custom`'s
    /// order. This only checks; trimming the *stored* names (so what's saved
    /// matches what was validated, F9.6) happens in step 2 of `AppState::
    /// confirm_settings`'s OK-sequence (`app.rs`) - a `&self` method can't
    /// rewrite the draft it's validating.
    pub fn validate_names(&self) -> Result<(), String> {
        for (i, theme) in self.custom.iter().enumerate() {
            let name = theme.name.trim();
            if name.is_empty() {
                return Err("Theme name cannot be empty".to_string());
            }
            let clashes_with_builtin = name.eq_ignore_ascii_case(SYSTEM_THEME_NAME)
                || BUILTIN_THEMES
                    .iter()
                    .any(|(builtin_name, _)| name.eq_ignore_ascii_case(builtin_name));
            let clashes_with_other_custom = self
                .custom
                .iter()
                .enumerate()
                .any(|(j, other)| j != i && other.name.trim().eq_ignore_ascii_case(name));
            if clashes_with_builtin || clashes_with_other_custom {
                return Err(format!("A theme named \"{name}\" already exists"));
            }
        }
        Ok(())
    }
}

// Higher-level behaviour (`ThemeColors`/`LIGHT`/`DARK`, `ThemeSettings` and
// its methods, F9.2/F9.4/F9.6/F9.7/F9.8/F9.12, the settings round trip) is
// covered by `tests/theme.rs` instead of an inline `mod tests` here, per
// DESIGN.md section 5.1's file list (`tests/ ... theme.rs # new`). Only
// `Rgb`'s own leaf parsing/formatting logic - which nothing outside this
// module depends on - is unit-tested here, next to the code.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_hex_parses_case_insensitively() {
        assert_eq!(
            Rgb::from_hex("#0a64d2").expect("lowercase hex"),
            Rgb::new(0x0A, 0x64, 0xD2)
        );
        assert_eq!(
            Rgb::from_hex("#0A64D2").expect("uppercase hex"),
            Rgb::new(0x0A, 0x64, 0xD2)
        );
    }

    #[test]
    fn to_hex_is_always_uppercase() {
        assert_eq!(Rgb::new(0x0a, 0x64, 0xd2).to_hex(), "#0A64D2");
    }

    #[test]
    fn from_hex_round_trips_through_to_hex() {
        let rgb = Rgb::new(0x12, 0xAB, 0xFF);
        assert_eq!(Rgb::from_hex(&rgb.to_hex()).expect("valid hex"), rgb);
    }

    #[test]
    fn from_hex_rejects_bad_strings() {
        // F9.8's own examples of an invalid colour string.
        assert!(Rgb::from_hex("#12345").is_err(), "too short");
        assert!(Rgb::from_hex("blue").is_err(), "no '#', not hex at all");
        assert!(Rgb::from_hex("#1234567").is_err(), "too long");
        assert!(Rgb::from_hex("#GGGGGG").is_err(), "not hex digits");
    }

    #[test]
    fn from_hex_rejects_multibyte_char_without_panicking() {
        // 6 *bytes* after '#' (é is 2 bytes), but not 6 *chars* - must not
        // panic by slicing mid-character, must just be an `Err`.
        assert!(Rgb::from_hex("#aéaaa").is_err());
    }

    #[test]
    fn from_hex_rejects_leading_plus_sign() {
        // `u8::from_str_radix` accepts a leading '+', but '+' is not a hex
        // digit, so this must still be rejected.
        assert!(Rgb::from_hex("#+F+F+F").is_err());
    }

    #[test]
    fn relative_luminance_orders_black_below_white() {
        assert!(
            Rgb::new(0, 0, 0).relative_luminance() < Rgb::new(255, 255, 255).relative_luminance()
        );
    }

    #[test]
    fn theme_colors_default_is_light() {
        assert_eq!(ThemeColors::default(), LIGHT);
    }
}
