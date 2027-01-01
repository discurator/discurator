//! Making names safe to use as file and folder names, on any filesystem a
//! Media library may end up on.
//!
//! The rules are the intersection of what Linux (ext4, XFS, Btrfs), macOS
//! (APFS), Windows (NTFS, SMB shares) and exFAT (memory cards, portable
//! players) accept, not just what the Agent's own filesystem does: a library
//! gets copied, synced and backed up, and a name that is legal on ext4 but
//! not on exFAT is found out much later, when the copy silently skips it.
//!
//! A value from a Release (a title, an Artist's name) goes through [`scrub`]
//! before it is put into a naming pattern, so a `/` in "AC/DC" can't become a
//! folder; each rendered component then goes through [`component`]:
//!
//! 1. **Unicode** is normalised to NFC, so the same title is always the same
//!    bytes (macOS's APFS keeps whatever it is given; ext4 compares bytes).
//! 2. **Reserved characters** (`/ \ : * ? " < > |`) are replaced with a
//!    look-alike that is allowed, so the name stays legible ([`REPLACEMENTS`]):
//!    "AC/DC" is `AC-DC`, "Alien: Resurrection" is `Alien - Resurrection`.
//! 3. **Control characters** (C0, DEL, C1) and the invisible bidirectional
//!    controls, which can make a name display as something it isn't, are
//!    dropped; a tab or newline becomes a space. Every kind of space but the
//!    ideographic one (U+3000, which belongs in Japanese titles) becomes a
//!    plain space, and runs of spaces become one.
//! 4. **Leading dots** are dropped, because a name starting with one is
//!    hidden on Linux and macOS ("...And Justice for All" is
//!    `And Justice for All`); that also rules out `.` and `..`. **Trailing
//!    dots and spaces** are dropped, because Windows drops them itself, so
//!    the name would come back as another one after a copy.
//! 5. **Reserved device names** (`CON`, `PRN`, `AUX`, `NUL`, `COM0`–`COM9`,
//!    `LPT0`–`LPT9`, with superscript digits too, `CONIN$`, `CONOUT$`), which
//!    Windows can't open whatever the extension, get a leading `_`:
//!    `_CON.flac`.
//! 6. **Length**: at most [`MAX_COMPONENT_BYTES`] bytes of UTF-8, the limit
//!    of ext4 and most Linux filesystems, cut at a character boundary. NTFS
//!    and exFAT count UTF-16 units instead, which are never more than UTF-8
//!    bytes, so that fits them too. A file's extension counts.
//! 7. A name with nothing left is [`FALLBACK`].

use unicode_normalization::UnicodeNormalization;

/// The longest file or folder name, in bytes of UTF-8, extension included.
pub const MAX_COMPONENT_BYTES: usize = 255;

/// What a name with nothing usable left in it becomes.
pub const FALLBACK: &str = "_";

/// The characters some filesystem reserves, and what each becomes. A
/// look-alike rather than nothing, so names stay legible.
pub const REPLACEMENTS: [(char, &str); 9] = [
    ('/', "-"),
    ('\\', "-"),
    (':', " -"),
    ('*', "+"),
    ('?', ""),
    ('"', "'"),
    ('<', "("),
    ('>', ")"),
    ('|', "-"),
];

/// Whether `c` is one a filesystem reserves, so a naming pattern may not
/// have it as literal text.
pub fn is_reserved(c: char) -> bool {
    REPLACEMENTS.iter().any(|(reserved, _)| *reserved == c)
}

/// Whether `c` is dropped from names: a control character, or an invisible
/// bidirectional control.
pub fn is_dropped(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'              // Arabic letter mark
            | '\u{200E}' | '\u{200F}' // left-to-right and right-to-left marks
            | '\u{202A}'..='\u{202E}' // embeddings and overrides
            | '\u{2066}'..='\u{2069}' // isolates
            | '\u{FEFF}' // byte order mark
        )
}

/// Whether `c` becomes a plain space.
fn is_space(c: char) -> bool {
    c.is_whitespace() && c != '\u{3000}'
}

/// A value to put into a naming pattern: NFC, with reserved characters
/// replaced, control characters dropped, spaces collapsed and the ends
/// trimmed. What [`component`] does to the whole name is left to it.
pub fn scrub(value: &str) -> String {
    let mut scrubbed = String::with_capacity(value.len());
    for c in value.nfc() {
        if let Some((_, replacement)) = REPLACEMENTS.iter().find(|(reserved, _)| *reserved == c) {
            scrubbed.push_str(replacement);
        } else if is_space(c) || matches!(c, '\t' | '\n' | '\r' | '\u{0B}' | '\u{0C}') {
            // Before dropping controls, or a tab would weld two words.
            scrubbed.push(' ');
        } else if !is_dropped(c) {
            scrubbed.push(c);
        }
    }
    collapse_spaces(&scrubbed)
}

/// `text` with runs of spaces made one, and none at the ends.
fn collapse_spaces(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    for word in text.split(' ').filter(|word| !word.is_empty()) {
        if !collapsed.is_empty() {
            collapsed.push(' ');
        }
        collapsed.push_str(word);
    }
    collapsed
}

/// One file or folder name, made safe (see the module docs): `text` is the
/// name without its extension, and `extension` (such as `"flac"`, or `""`
/// for a folder) is added after a dot and counts towards the length.
pub fn component(text: &str, extension: &str) -> String {
    component_with_suffix(text, "", extension)
}

/// [`component`], with `suffix` (such as `" [2]"`, already safe) added to the
/// name before its extension and kept whole when the name is cut to length.
pub fn component_with_suffix(text: &str, suffix: &str, extension: &str) -> String {
    let budget = MAX_COMPONENT_BYTES
        - suffix.len()
        - if extension.is_empty() {
            0
        } else {
            extension.len() + 1
        };
    let scrubbed = scrub(text);
    let mut name = fit(scrubbed.trim_start_matches(['.', ' ']), budget);
    if name.is_empty() {
        name = FALLBACK.to_owned();
    }
    if is_reserved_name(&format!("{name}{suffix}")) {
        name = fit(&format!("_{name}"), budget);
    }
    name.push_str(suffix);
    if !extension.is_empty() {
        name.push('.');
        name.push_str(extension);
    }
    name
}

/// `text` cut to `bytes`, without the trailing dots and spaces that leaves.
fn fit(text: &str, bytes: usize) -> String {
    truncate(text, bytes)
        .trim_end_matches(['.', ' '])
        .to_owned()
}

/// The longest prefix of `text` that is at most `bytes` long, cut at a
/// character boundary.
fn truncate(text: &str, bytes: usize) -> &str {
    if text.len() <= bytes {
        return text;
    }
    let mut end = bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether `stem` is a name Windows reserves for a device, with any
/// extension: what comes before its first dot, without trailing spaces, is
/// one of them whatever the case.
fn is_reserved_name(stem: &str) -> bool {
    let base = stem.split_once('.').map_or(stem, |(base, _)| base);
    let base = base.trim_end_matches(' ').to_ascii_uppercase();
    if matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let Some(number) = base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
    else {
        return false;
    };
    let mut digits = number.chars();
    matches!(
        (digits.next(), digits.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(text: &str) -> String {
        component(text, "")
    }

    #[test]
    fn reserved_characters_become_look_alikes() {
        for (raw, safe) in [
            ("AC/DC", "AC-DC"),
            ("AC\\DC", "AC-DC"),
            ("Alien: Resurrection", "Alien - Resurrection"),
            ("12:34", "12 -34"),
            ("What?", "What"),
            ("Who? What? Where?", "Who What Where"),
            ("The \"Chirping\" Crickets", "The 'Chirping' Crickets"),
            ("Either/Or <Remaster>", "Either-Or (Remaster)"),
            ("A|B", "A-B"),
            ("2*3", "2+3"),
            ("*", "+"),
        ] {
            assert_eq!(folder(raw), safe, "{raw:?}");
        }
        for (reserved, _) in REPLACEMENTS {
            assert!(is_reserved(reserved));
            assert!(!folder(&format!("a{reserved}b")).contains(reserved));
        }
        assert!(!is_reserved('-'));
    }

    #[test]
    fn spaces_are_collapsed_and_trimmed() {
        for (raw, safe) in [
            ("  Leading", "Leading"),
            ("Too   many\tspaces", "Too many spaces"),
            ("line\nbreak\r\nhere", "line break here"),
            ("no\u{00A0}break", "no break"),
            ("thin\u{2009}space", "thin space"),
            // The ideographic space is part of the title.
            (
                "宇多田ヒカル\u{3000}SINGLE COLLECTION",
                "宇多田ヒカル\u{3000}SINGLE COLLECTION",
            ),
        ] {
            assert_eq!(folder(raw), safe, "{raw:?}");
        }
    }

    #[test]
    fn control_and_bidi_characters_are_dropped() {
        assert_eq!(folder("Bad\u{0}Name\u{1F}"), "BadName");
        assert_eq!(folder("del\u{7F}ete"), "delete");
        assert_eq!(folder("c1\u{85}\u{9F}x"), "c1 x");
        // An override that would show "flac.exe" as something else.
        assert_eq!(folder("abc\u{202E}calf.exe"), "abccalf.exe");
        assert_eq!(folder("\u{FEFF}BOM"), "BOM");
        assert_eq!(folder("a\u{2066}b\u{2069}c\u{200F}"), "abc");
        // Joiners are part of emoji and of some scripts.
        assert_eq!(folder("👩\u{200D}🎤"), "👩\u{200D}🎤");
        assert_eq!(folder("می\u{200C}خواهم"), "می\u{200C}خواهم");
    }

    #[test]
    fn leading_dots_and_trailing_dots_and_spaces_go() {
        for (raw, safe) in [
            ("...And Justice for All", "And Justice for All"),
            (". . . hidden", "hidden"),
            ("Trailing dot.", "Trailing dot"),
            ("Trailing space ", "Trailing space"),
            ("Ellipsis...", "Ellipsis"),
            ("Mixed. . .", "Mixed"),
            ("Mr. Bungle", "Mr. Bungle"),
            ("a.b", "a.b"),
        ] {
            assert_eq!(folder(raw), safe, "{raw:?}");
        }
    }

    #[test]
    fn nothing_usable_is_the_fallback() {
        for raw in ["", "   ", ".", "..", "...", "???", "\u{0}\u{1}", " . "] {
            assert_eq!(folder(raw), FALLBACK, "{raw:?}");
        }
        assert_eq!(component("?", "flac"), "_.flac");
    }

    #[test]
    fn reserved_device_names_get_an_underscore() {
        for (raw, safe) in [
            ("CON", "_CON"),
            ("con", "_con"),
            ("Con", "_Con"),
            ("nul", "_nul"),
            ("AUX", "_AUX"),
            ("PRN", "_PRN"),
            ("COM1", "_COM1"),
            ("COM0", "_COM0"),
            ("lpt9", "_lpt9"),
            ("COM¹", "_COM¹"),
            ("LPT³", "_LPT³"),
            ("CONIN$", "_CONIN$"),
            ("conout$", "_conout$"),
            ("CON.txt", "_CON.txt"),
            ("CON .txt", "_CON .txt"),
            ("NUL.tar.gz", "_NUL.tar.gz"),
        ] {
            assert_eq!(folder(raw), safe, "{raw:?}");
        }
        assert_eq!(component("CON", "flac"), "_CON.flac");
        assert_eq!(component("aux", "jpg"), "_aux.jpg");
        for fine in [
            "CONTROL",
            "Console",
            "COM10",
            "LPT",
            "COM",
            "NULL",
            "Auxiliary",
            "PRN2",
        ] {
            assert_eq!(folder(fine), fine, "{fine:?}");
        }
        assert_eq!(component("Nul Points", "flac"), "Nul Points.flac");
    }

    #[test]
    fn names_are_cut_to_the_byte_limit_at_a_character_boundary() {
        let latin = folder(&"x".repeat(300));
        assert_eq!(latin.len(), MAX_COMPONENT_BYTES);
        // Three bytes each in UTF-8: 85 fit.
        let japanese = folder(&"東".repeat(100));
        assert_eq!(japanese, "東".repeat(85));
        // Four bytes each, cut between them, never inside one.
        let emoji = folder(&"🎵".repeat(100));
        assert_eq!(emoji.len(), 252);
        assert!(emoji.chars().all(|c| c == '🎵'));
        // A cut that leaves a trailing space or dot drops it.
        let spaced = folder(&format!("{} tail", "x".repeat(254)));
        assert_eq!(spaced, "x".repeat(254));
    }

    #[test]
    fn the_extension_counts_towards_the_limit() {
        let file = component(&"x".repeat(300), "flac");
        assert_eq!(file.len(), MAX_COMPONENT_BYTES);
        assert!(file.ends_with("x.flac"));
        let file = component(&"東".repeat(100), "flac");
        assert!(file.len() <= MAX_COMPONENT_BYTES);
        assert_eq!(file, format!("{}.flac", "東".repeat(83)));
        // The underscore for a reserved name fits too.
        let long_con = format!("CON.{}", "x".repeat(300));
        let file = component(&long_con, "flac");
        assert!(file.starts_with("_CON."));
        assert_eq!(file.len(), MAX_COMPONENT_BYTES);
    }

    #[test]
    fn a_suffix_is_kept_whole() {
        assert_eq!(
            component_with_suffix("Greatest Hits", " [2]", ""),
            "Greatest Hits [2]"
        );
        let long = component_with_suffix(&"x".repeat(300), " [2]", "");
        assert_eq!(long.len(), MAX_COMPONENT_BYTES);
        assert!(long.ends_with("x [2]"));
        let long_con = component_with_suffix(&format!("CON.{}", "x".repeat(300)), " [12]", "");
        assert!(long_con.starts_with("_CON.") && long_con.ends_with("x [12]"));
        assert_eq!(long_con.len(), MAX_COMPONENT_BYTES);
        // A suffix after a reserved name: still the device to Windows.
        assert_eq!(component_with_suffix("NUL", ".old", ""), "_NUL.old");
        assert_eq!(component_with_suffix("CON", " [2]", ""), "CON [2]");
        assert_eq!(component_with_suffix("???", " [2]", "flac"), "_ [2].flac");
    }

    #[test]
    fn unicode_is_normalised_to_nfc() {
        // "é" as e + combining acute, and precomposed: the same name.
        let decomposed = "Beyonce\u{301}";
        assert_eq!(folder(decomposed), "Beyoncé");
        assert_eq!(folder(decomposed).len(), "Beyoncé".len());
        assert_eq!(folder("ﾃｽﾄ"), "ﾃｽﾄ", "NFC, not NFKC: half-width kana stay");
        assert_eq!(folder("Björk"), "Björk");
        assert_eq!(folder("Мумий Тролль"), "Мумий Тролль");
        assert_eq!(folder("東京事変"), "東京事変");
    }

    #[test]
    fn scrubbing_a_value_keeps_its_dots() {
        // The pattern decides where the value lands; only the whole name
        // loses its leading and trailing dots.
        assert_eq!(scrub("...And Justice for All"), "...And Justice for All");
        assert_eq!(scrub(" a / b "), "a - b");
        assert_eq!(scrub("../../etc"), "..-..-etc");
    }
}
