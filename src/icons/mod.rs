//! File-type icons in the Name column (F25): the egui-free parts.
//!
//! See `docs/DESIGN.md` section 5.12 ("Additions and rules for F25"). This
//! module holds the icon vocabulary (`IconKey`), the decoded-image type
//! (`IconImage`) and the `IconProvider` seam, plus the two pure mapping
//! functions (`icon_ext`, `icon_key`) that turn a panel row into a lookup
//! key. It touches no OS API and no `egui` type; the real source is
//! `windows::SystemIconProvider` (T85), and the cache/UI glue is
//! `ui::icons::IconCache` (T84). This mirrors `net`'s split between its pure
//! parts and `NetBackend`/`NoNetBackend`/`windows::SystemNetBackend`.

pub mod windows;

use std::path::Path;

use crate::fs::{Entry, EntryKind};

/// What an icon is looked up by (F25.2, F25.4): one key per distinct OS
/// lookup, so a folder of thousands of files costs a handful of calls.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconKey {
    /// Every directory row, including hidden and system directories and
    /// F23.14's share rows. All directories share this one key.
    Folder,
    /// The `[..]` row (on Windows also the folder icon, Q117).
    Parent,
    /// A file, keyed by `icon_ext(name)`: the lowercased icon extension, or
    /// `""` for a file with none.
    File(String),
    /// A drive root (F26.3): always the normalized form `"X:\\"`, with `X`
    /// an uppercase ASCII letter, so `c:\`, `C:\` and `C:` share one key and
    /// Windows is asked once per drive.
    Drive(String),
}

/// Builds a fresh [`IconProvider`] (F26.4, Q125): a drive lookup calls this
/// once per lookup, on that lookup's own background thread, so e.g. COM
/// init/teardown happens per-thread rather than being shared with the one
/// FIFO file-icon thread (2.26).
pub type IconProviderFactory = std::sync::Arc<dyn Fn() -> Box<dyn IconProvider> + Send + Sync>;

/// The icon key for a drive root (F26.3): `Some(Drive("C:\\"))` for `C:\`,
/// `c:\`, `C:` and `c:/` - case-insensitive, with or without a trailing
/// separator (`/` or `\`) - and `None` for anything else: a UNC root (never a
/// drive key), a path that names more than just the root, a relative path,
/// an empty path, a non-letter drive, or a multi-character "drive".
pub fn drive_icon_key(root: &Path) -> Option<IconKey> {
    let text = root.to_str()?;
    let bytes = text.as_bytes();
    if bytes.len() != 2 && bytes.len() != 3 {
        return None;
    }
    let letter = bytes[0];
    if !letter.is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    if bytes.len() == 3 && bytes[2] != b'\\' && bytes[2] != b'/' {
        return None;
    }
    Some(IconKey::Drive(format!(
        "{}:\\",
        (letter.to_ascii_uppercase()) as char
    )))
}

/// A decoded icon, ready to become a texture: top-down rows, straight
/// (non-premultiplied) alpha.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl IconImage {
    /// True when the image can be shown (F25.5): both sides are in
    /// `1..=256` (Windows never gives a bigger small/large icon), and `rgba`
    /// holds exactly `width * height * 4` bytes (RGBA8, one `u32` per
    /// pixel). An invalid image is treated the same as no icon at all.
    pub fn is_valid(&self) -> bool {
        let side_ok = |side: u32| (1..=256).contains(&side);
        side_ok(self.width)
            && side_ok(self.height)
            && self.rgba.len() as u64 == u64::from(self.width) * u64::from(self.height) * 4
    }
}

/// The seam between the app and the OS icon source (F25.9), modelled on
/// `net::NetBackend`: one replaceable component that every icon lookup goes
/// through, so a later icon source needs no change to the cache or the
/// panels.
pub trait IconProvider: Send + 'static {
    /// One lookup, for an icon `px` pixels square (F25.11/T88: `IconCache`
    /// computes this from `ICON_SIZE` and the display scale in effect at the
    /// time, so a provider that can fetch different sizes - the Windows one
    /// does, Q121 - returns a sharper image on a higher-DPI monitor instead
    /// of the same bitmap stretched to fit). Called only on the icon thread
    /// (`ui::icons::IconCache`), at most once *at a time* per key (F25.4) -
    /// not once ever per `(key, px)` pair: only one size is cached per key
    /// at a time (never two sizes side by side), so moving a window back and
    /// forth between two differently-scaled monitors re-asks for each size
    /// again every time the scale changes back to it. An answer already in
    /// flight when the display scale changes is discarded rather than
    /// cached, and the same key is asked again once, at whichever size is
    /// current by then (F25.11).
    fn icon(&mut self, key: &IconKey, px: u32) -> Option<IconImage>;

    /// `false` turns icons off: no slot is drawn, and no icon thread is
    /// started (F25.7). The default is `true`.
    fn shows_icons(&self) -> bool {
        true
    }
}

/// The default provider: icons off, used on every platform without a real
/// one (F25.7) and by every test that does not install a fake.
pub struct NoIconProvider;

impl IconProvider for NoIconProvider {
    fn icon(&mut self, _key: &IconKey, _px: u32) -> Option<IconImage> {
        None
    }

    fn shows_icons(&self) -> bool {
        false
    }
}

/// The icon-lookup extension of a file name (F25.2): the text after the
/// last `.`, lowercased. Unlike `fs::entry::split_name_ext`'s Ext-column
/// rule, a leading dot counts here, which is Windows' own rule, so a
/// dotfile's own name is its extension (`.gitignore` -> `gitignore`). `""`
/// when there is no dot, or the dot is the file name's last character.
pub fn icon_ext(file_name: &str) -> String {
    match file_name.rfind('.') {
        Some(idx) if idx + 1 < file_name.len() => file_name[idx + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// The icon key for a panel row (F25.2): `Parent` for `..`, `Folder` for
/// every directory - hidden or not, directories are looked up by type only,
/// never by name or attributes - and `File(icon_ext(name))` for a file.
pub fn icon_key(entry: &Entry) -> IconKey {
    match entry.kind {
        EntryKind::Parent => IconKey::Parent,
        EntryKind::Dir => IconKey::Folder,
        EntryKind::File => IconKey::File(icon_ext(&entry.name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn file(name: &str) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::File,
            size: 0,
            modified: None,
            hidden: false,
        }
    }

    fn dir(name: &str, hidden: bool) -> Entry {
        Entry {
            name: name.to_string(),
            kind: EntryKind::Dir,
            size: 0,
            modified: Some(SystemTime::now()),
            hidden,
        }
    }

    // F25.2's exact examples.
    #[test]
    fn icon_ext_examples() {
        assert_eq!(icon_ext("clip.MP4"), "mp4");
        assert_eq!(icon_ext("archive.tar.gz"), "gz");
        assert_eq!(icon_ext(".gitignore"), "gitignore");
        assert_eq!(icon_ext("README"), "");
        assert_eq!(icon_ext("x."), "");
        assert_eq!(icon_ext("a.TXT"), "txt");
    }

    // Edge cases beyond F25.2's own examples: names made only of dots, a dot
    // that is the very last character after other dots, consecutive dots in
    // the middle, a dotfile that itself has an extension, unicode text, and
    // an extremely long trailing run of text.
    #[test]
    fn icon_ext_dot_only_names_have_no_extension() {
        // A single dot: the dot is the file name's last character, so there
        // is nothing after it (same rule as "x.").
        assert_eq!(icon_ext("."), "");
        // Two dots: same reasoning, the last "." is still the last character.
        assert_eq!(icon_ext(".."), "");
    }

    #[test]
    fn icon_ext_trailing_dot_after_other_dots_has_no_extension() {
        assert_eq!(icon_ext("archive.tar."), "");
    }

    #[test]
    fn icon_ext_consecutive_dots_in_the_middle_use_the_text_after_the_last_one() {
        assert_eq!(icon_ext("a..b"), "b");
    }

    #[test]
    fn icon_ext_dotfile_with_its_own_extension_uses_the_last_dot_not_the_leading_one() {
        // The leading dot only "counts" in the sense that a dotfile with no
        // further dot gives its own name as the extension (".gitignore" ->
        // "gitignore"); once there is a later dot, the rule is the same
        // "after the last dot" rule as any other name.
        assert_eq!(icon_ext(".gitignore.bak"), "bak");
    }

    #[test]
    fn icon_ext_handles_unicode_file_names() {
        assert_eq!(icon_ext("\u{65e5}\u{672c}\u{8a9e}.TXT"), "txt");
        // An uppercase unicode "extension" is lowercased like any other.
        assert_eq!(icon_ext("file.\u{394}"), "\u{3b4}");
    }

    #[test]
    fn icon_ext_handles_a_very_long_extension() {
        let long_ext = "a".repeat(10_000);
        let name = format!("file.{long_ext}");
        assert_eq!(icon_ext(&name), long_ext);
    }

    #[test]
    fn icon_key_parent() {
        let parent = Entry {
            name: "..".to_string(),
            kind: EntryKind::Parent,
            size: 0,
            modified: None,
            hidden: false,
        };
        assert_eq!(icon_key(&parent), IconKey::Parent);
    }

    #[test]
    fn icon_key_dir_shares_the_folder_key_hidden_or_not() {
        assert_eq!(icon_key(&dir("sub", false)), IconKey::Folder);
        assert_eq!(icon_key(&dir(".git", true)), IconKey::Folder);
    }

    #[test]
    fn icon_key_file_delegates_to_icon_ext() {
        assert_eq!(icon_key(&file("a.TXT")), IconKey::File("txt".to_string()));
        assert_eq!(
            icon_key(&file("clip.mp4")),
            IconKey::File("mp4".to_string())
        );
        assert_eq!(icon_key(&file("README")), IconKey::File(String::new()));
        assert_eq!(
            icon_key(&file(".gitignore")),
            IconKey::File("gitignore".to_string())
        );
    }

    // A plain extension-less file and a dotfile that itself carries an
    // extension must not be confused with each other: the first has no dot
    // at all, the second's leading dot is not the one that decides its key.
    #[test]
    fn icon_key_distinguishes_no_extension_from_a_dotfile_with_an_extension() {
        assert_eq!(icon_key(&file("README")), IconKey::File(String::new()));
        assert_eq!(
            icon_key(&file(".gitignore.bak")),
            IconKey::File("bak".to_string())
        );
    }

    #[test]
    fn no_icon_provider_is_off() {
        let mut provider = NoIconProvider;
        assert!(!provider.shows_icons());
        assert_eq!(provider.icon(&IconKey::Folder, 16), None);
        assert_eq!(provider.icon(&IconKey::File("txt".to_string()), 32), None);
    }

    #[test]
    fn icon_image_is_valid() {
        let image = IconImage {
            width: 16,
            height: 16,
            rgba: vec![0u8; 16 * 16 * 4],
        };
        assert!(image.is_valid());

        let empty = IconImage {
            width: 0,
            height: 0,
            rgba: Vec::new(),
        };
        assert!(!empty.is_valid());

        let too_wide = IconImage {
            width: 257,
            height: 1,
            rgba: vec![0u8; 257 * 4],
        };
        assert!(!too_wide.is_valid());

        let wrong_len = IconImage {
            width: 16,
            height: 16,
            rgba: vec![0u8; 16 * 16 * 4 - 1],
        };
        assert!(!wrong_len.is_valid());
    }

    // Pin the exact boundary independently on each side: 256 is the largest
    // valid side (a real Windows large icon), and 257 on either side alone
    // (not just both at once, as in `icon_image_is_valid`'s 257x1 case)
    // tips it over.
    #[test]
    fn icon_image_is_valid_256x256_is_the_largest_valid_size() {
        let max = IconImage {
            width: 256,
            height: 256,
            rgba: vec![0u8; 256 * 256 * 4],
        };
        assert!(max.is_valid());
    }

    #[test]
    fn icon_image_is_valid_257_width_alone_is_too_wide() {
        let too_wide = IconImage {
            width: 257,
            height: 256,
            rgba: vec![0u8; 257 * 256 * 4],
        };
        assert!(!too_wide.is_valid());
    }

    #[test]
    fn icon_image_is_valid_257_height_alone_is_too_tall() {
        let too_tall = IconImage {
            width: 256,
            height: 257,
            rgba: vec![0u8; 256 * 257 * 4],
        };
        assert!(!too_tall.is_valid());
    }

    // F26.3's exact examples: case and separator variants of the same drive
    // all normalize to one key.
    #[test]
    fn drive_icon_key_normalizes_case_and_separator() {
        for text in ["C:\\", "c:\\", "C:", "c:/"] {
            assert_eq!(
                drive_icon_key(Path::new(text)),
                Some(IconKey::Drive("C:\\".to_string())),
                "{text:?} should normalize to Drive(\"C:\\\\\")"
            );
        }
    }

    // F26.3: a UNC root, a path naming more than just the drive root, a bare
    // relative path, an empty path, a non-letter "drive" and a
    // multi-character "drive" are all rejected.
    #[test]
    fn drive_icon_key_rejects_non_drive_paths() {
        for text in ["\\\\srv\\share\\", "C:\\x", "x", "", "1:\\", "CC:\\"] {
            assert_eq!(
                drive_icon_key(Path::new(text)),
                None,
                "{text:?} should not be a drive key"
            );
        }
    }

    // Beyond T90's own list: a lowercase letter with *no* separator at all
    // (the two-byte form, lowercased) still normalizes like its uppercase
    // and separated siblings.
    #[test]
    fn drive_icon_key_lowercase_with_no_separator_normalizes() {
        assert_eq!(
            drive_icon_key(Path::new("c:")),
            Some(IconKey::Drive("C:\\".to_string()))
        );
    }

    // Further rejected shapes not in T90's own list: a trailing separator
    // with something after it, a single character, leading/trailing
    // whitespace, a non-ASCII look-alike letter (beyond the `is_drive_root`
    // `Ä:\` case), and a non-ASCII look-alike that is itself two bytes wide
    // in UTF-8 (so the byte-length check alone, not just the character
    // check, must reject it).
    #[test]
    fn drive_icon_key_rejects_further_edge_shapes() {
        for text in [
            "C:\\x\\",    // trailing separator *and* something after it
            "C",          // exactly one character
            " C:\\",      // leading space
            "C:\\ ",      // trailing space after the separator
            "C: ",        // space where the separator would be
            "\u{c4}:\\",  // Ä: non-ASCII letter, same shape as is_drive_root's case
            "\u{421}:\\", // Cyrillic Es (U+0421), a Latin-C look-alike
        ] {
            assert_eq!(
                drive_icon_key(Path::new(text)),
                None,
                "{text:?} should not be a drive key"
            );
        }
    }

    // Non-UTF-8 text (`Path::to_str` returns `None`) is rejected before any
    // byte-shape check runs, on both platform encodings.
    #[test]
    #[cfg(unix)]
    fn drive_icon_key_rejects_non_utf8_unix_path() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let invalid = OsStr::from_bytes(&[b'C', b':', 0xFF]);
        assert_eq!(drive_icon_key(Path::new(invalid)), None);
    }

    #[test]
    #[cfg(windows)]
    fn drive_icon_key_rejects_non_utf8_windows_path() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // An unpaired surrogate: valid as a Windows wide-string path
        // component, but not valid UTF-16/UTF-8.
        let invalid = OsString::from_wide(&[b'C' as u16, b':' as u16, 0xD800]);
        assert_eq!(drive_icon_key(Path::new(&invalid)), None);
    }
}
