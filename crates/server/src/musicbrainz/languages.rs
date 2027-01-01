//! MusicBrainz's languages and scripts as BCP 47 language tags, for the
//! Variants its pseudo-releases give.
//!
//! A release's language is an ISO 639-3 code (`jpn`) and its script an ISO
//! 15924 code (`Latn`). BCP 47 takes a language's two-letter ISO 639-1 code
//! where it has one (`ja`) and its three-letter code otherwise (`yue`), so
//! [`ISO_639_1`] maps the 184 languages that have one. The tag is then
//! canonicalised like any other ([`Tag::parse`]): `jpn` in `Latn` is
//! `ja-Latn`, `eng` in `Latn` is `en` (Latin is English's own script), `zho`
//! in `Hant` is `zh-Hant`.
//!
//! MusicBrainz's own codes: `mul` (several languages), `zxx` (no linguistic
//! content) and an unknown language are `und`, which needs a script to make
//! a tag (`und-Latn`); `Qaaa` (several scripts) and an unknown script are no
//! script, which leaves the language alone.

use crate::text::Tag;

/// ISO 639-3 codes and their ISO 639-1 codes, sorted by the first: every
/// language that has a two-letter code. From SIL's code tables
/// (`iso-639-3.tab`, the `Id` and `Part1` columns).
pub const ISO_639_1: [(&str, &str); 184] = [
    ("aar", "aa"), // Afar
    ("abk", "ab"), // Abkhazian
    ("afr", "af"), // Afrikaans
    ("aka", "ak"), // Akan
    ("amh", "am"), // Amharic
    ("ara", "ar"), // Arabic
    ("arg", "an"), // Aragonese
    ("asm", "as"), // Assamese
    ("ava", "av"), // Avaric
    ("ave", "ae"), // Avestan
    ("aym", "ay"), // Aymara
    ("aze", "az"), // Azerbaijani
    ("bak", "ba"), // Bashkir
    ("bam", "bm"), // Bambara
    ("bel", "be"), // Belarusian
    ("ben", "bn"), // Bengali
    ("bis", "bi"), // Bislama
    ("bod", "bo"), // Tibetan
    ("bos", "bs"), // Bosnian
    ("bre", "br"), // Breton
    ("bul", "bg"), // Bulgarian
    ("cat", "ca"), // Catalan
    ("ces", "cs"), // Czech
    ("cha", "ch"), // Chamorro
    ("che", "ce"), // Chechen
    ("chu", "cu"), // Church Slavic
    ("chv", "cv"), // Chuvash
    ("cor", "kw"), // Cornish
    ("cos", "co"), // Corsican
    ("cre", "cr"), // Cree
    ("cym", "cy"), // Welsh
    ("dan", "da"), // Danish
    ("deu", "de"), // German
    ("div", "dv"), // Dhivehi
    ("dzo", "dz"), // Dzongkha
    ("ell", "el"), // Modern Greek (1453-)
    ("eng", "en"), // English
    ("epo", "eo"), // Esperanto
    ("est", "et"), // Estonian
    ("eus", "eu"), // Basque
    ("ewe", "ee"), // Ewe
    ("fao", "fo"), // Faroese
    ("fas", "fa"), // Persian
    ("fij", "fj"), // Fijian
    ("fin", "fi"), // Finnish
    ("fra", "fr"), // French
    ("fry", "fy"), // Western Frisian
    ("ful", "ff"), // Fulah
    ("gla", "gd"), // Scottish Gaelic
    ("gle", "ga"), // Irish
    ("glg", "gl"), // Galician
    ("glv", "gv"), // Manx
    ("grn", "gn"), // Guarani
    ("guj", "gu"), // Gujarati
    ("hat", "ht"), // Haitian
    ("hau", "ha"), // Hausa
    ("hbs", "sh"), // Serbo-Croatian
    ("heb", "he"), // Hebrew
    ("her", "hz"), // Herero
    ("hin", "hi"), // Hindi
    ("hmo", "ho"), // Hiri Motu
    ("hrv", "hr"), // Croatian
    ("hun", "hu"), // Hungarian
    ("hye", "hy"), // Armenian
    ("ibo", "ig"), // Igbo
    ("ido", "io"), // Ido
    ("iii", "ii"), // Sichuan Yi
    ("iku", "iu"), // Canadian Inuktut
    ("ile", "ie"), // Interlingue
    ("ina", "ia"), // Interlingua (IALA)
    ("ind", "id"), // Indonesian
    ("ipk", "ik"), // Inupiaq
    ("isl", "is"), // Icelandic
    ("ita", "it"), // Italian
    ("jav", "jv"), // Javanese
    ("jpn", "ja"), // Japanese
    ("kal", "kl"), // Kalaallisut
    ("kan", "kn"), // Kannada
    ("kas", "ks"), // Kashmiri
    ("kat", "ka"), // Georgian
    ("kau", "kr"), // Kanuri
    ("kaz", "kk"), // Kazakh
    ("khm", "km"), // Khmer
    ("kik", "ki"), // Kikuyu
    ("kin", "rw"), // Kinyarwanda
    ("kir", "ky"), // Kirghiz
    ("kom", "kv"), // Komi
    ("kon", "kg"), // Kongo
    ("kor", "ko"), // Korean
    ("kua", "kj"), // Kuanyama
    ("kur", "ku"), // Kurdish
    ("lao", "lo"), // Lao
    ("lat", "la"), // Latin
    ("lav", "lv"), // Latvian
    ("lim", "li"), // Limburgan
    ("lin", "ln"), // Lingala
    ("lit", "lt"), // Lithuanian
    ("ltz", "lb"), // Luxembourgish
    ("lub", "lu"), // Luba-Katanga
    ("lug", "lg"), // Ganda
    ("mah", "mh"), // Marshallese
    ("mal", "ml"), // Malayalam
    ("mar", "mr"), // Marathi
    ("mkd", "mk"), // Macedonian
    ("mlg", "mg"), // Malagasy
    ("mlt", "mt"), // Maltese
    ("mon", "mn"), // Mongolian
    ("mri", "mi"), // Maori
    ("msa", "ms"), // Malay (macrolanguage)
    ("mya", "my"), // Burmese
    ("nau", "na"), // Nauru
    ("nav", "nv"), // Navajo
    ("nbl", "nr"), // South Ndebele
    ("nde", "nd"), // North Ndebele
    ("ndo", "ng"), // Ndonga
    ("nep", "ne"), // Nepali (macrolanguage)
    ("nld", "nl"), // Dutch
    ("nno", "nn"), // Norwegian Nynorsk
    ("nob", "nb"), // Norwegian Bokmål
    ("nor", "no"), // Norwegian
    ("nya", "ny"), // Chichewa
    ("oci", "oc"), // Occitan (post 1500)
    ("oji", "oj"), // Ojibwa
    ("ori", "or"), // Oriya (macrolanguage)
    ("orm", "om"), // Oromo
    ("oss", "os"), // Iron Ossetic
    ("pan", "pa"), // Panjabi
    ("pli", "pi"), // Pali
    ("pol", "pl"), // Polish
    ("por", "pt"), // Portuguese
    ("pus", "ps"), // Pushto
    ("que", "qu"), // Quechua
    ("roh", "rm"), // Romansh
    ("ron", "ro"), // Romanian
    ("run", "rn"), // Rundi
    ("rus", "ru"), // Russian
    ("sag", "sg"), // Sango
    ("san", "sa"), // Sanskrit
    ("sin", "si"), // Sinhala
    ("slk", "sk"), // Slovak
    ("slv", "sl"), // Slovenian
    ("sme", "se"), // Northern Sami
    ("smo", "sm"), // Samoan
    ("sna", "sn"), // Shona
    ("snd", "sd"), // Sindhi
    ("som", "so"), // Somali
    ("sot", "st"), // Southern Sotho
    ("spa", "es"), // Spanish
    ("sqi", "sq"), // Albanian
    ("srd", "sc"), // Sardinian
    ("srp", "sr"), // Serbian
    ("ssw", "ss"), // Swati
    ("sun", "su"), // Sundanese
    ("swa", "sw"), // Swahili (macrolanguage)
    ("swe", "sv"), // Swedish
    ("tah", "ty"), // Tahitian
    ("tam", "ta"), // Tamil
    ("tat", "tt"), // Tatar
    ("tel", "te"), // Telugu
    ("tgk", "tg"), // Tajik
    ("tgl", "tl"), // Tagalog
    ("tha", "th"), // Thai
    ("tir", "ti"), // Tigrinya
    ("ton", "to"), // Tonga (Tonga Islands)
    ("tsn", "tn"), // Tswana
    ("tso", "ts"), // Tsonga
    ("tuk", "tk"), // Turkmen
    ("tur", "tr"), // Turkish
    ("twi", "tw"), // Twi
    ("uig", "ug"), // Uighur
    ("ukr", "uk"), // Ukrainian
    ("urd", "ur"), // Urdu
    ("uzb", "uz"), // Uzbek
    ("ven", "ve"), // Venda
    ("vie", "vi"), // Vietnamese
    ("vol", "vo"), // Volapük
    ("wln", "wa"), // Walloon
    ("wol", "wo"), // Wolof
    ("xho", "xh"), // Xhosa
    ("yid", "yi"), // Yiddish
    ("yor", "yo"), // Yoruba
    ("zha", "za"), // Zhuang
    ("zho", "zh"), // Chinese
    ("zul", "zu"), // Zulu
];

/// The two-letter code of an ISO 639-3 code that has one.
pub fn iso_639_1(code: &str) -> Option<&'static str> {
    ISO_639_1
        .binary_search_by(|(three, _)| (*three).cmp(code))
        .ok()
        .map(|index| ISO_639_1[index].1)
}

/// The tag of a release whose titles are in `language` (ISO 639-3) and
/// `script` (ISO 15924), as MusicBrainz has them. `None` when neither is
/// known, or the result isn't a valid tag.
pub fn tag(language: Option<&str>, script: Option<&str>) -> Option<Tag> {
    let language = language.map(str::trim).map(str::to_ascii_lowercase);
    let language = match language.as_deref() {
        None | Some("" | "mul" | "zxx" | "und") => "und".to_owned(),
        Some(code) => iso_639_1(code).map_or_else(|| code.to_owned(), str::to_owned),
    };
    let script = script
        .map(str::trim)
        .filter(|script| !script.is_empty() && !script.eq_ignore_ascii_case("Qaaa"));
    let tag = match script {
        Some(script) => format!("{language}-{script}"),
        None if language == "und" => return None,
        None => language,
    };
    Tag::parse(&tag).ok()
}

/// The tag of a MusicBrainz locale, such as `en`, `en_PH` or `zh_Hant_TW`,
/// as aliases have them. `None` when it isn't a valid tag.
pub fn locale_tag(locale: &str) -> Option<Tag> {
    Tag::parse(&locale.trim().replace('_', "-")).ok()
}

/// The tag of an alias `name` in a MusicBrainz `locale`: the locale's tag
/// ([`locale_tag`]), with `Latn` added when the name is in Latin letters
/// but the locale doesn't say so. MusicBrainz's locales have no script
/// of their own, so a romanised Japanese name in the `ja` locale is
/// `ja-Latn`, not `ja`; `ja` stays for a name in Japanese script, and
/// `en` stays `en`.
pub fn alias_tag(locale: &str, name: &str) -> Option<Tag> {
    let tag = locale_tag(locale)?;
    if tag.written_in() != Some("Latn")
        && is_latin(name)
        && let Some(latin) = tag.with_script("Latn")
    {
        return Some(latin);
    }
    Some(tag)
}

/// Whether every letter of `text` is a Latin one, and it has some.
fn is_latin(text: &str) -> bool {
    let mut letters = text.chars().filter(|c| c.is_alphabetic()).peekable();
    letters.peek().is_some()
        && letters.all(|c| {
            matches!(c,
                'A'..='Z' | 'a'..='z'
                | '\u{AA}' | '\u{BA}'
                | '\u{C0}'..='\u{24F}'     // Latin-1 Supplement, Extended-A and -B
                | '\u{250}'..='\u{2AF}'    // IPA Extensions
                | '\u{1E00}'..='\u{1EFF}'  // Latin Extended Additional
                | '\u{2C60}'..='\u{2C7F}'  // Latin Extended-C
                | '\u{A720}'..='\u{A7FF}'  // Latin Extended-D
                | '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}' // fullwidth
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag_of(language: Option<&str>, script: Option<&str>) -> Option<String> {
        tag(language, script).map(|tag| tag.to_string())
    }

    #[test]
    fn the_table_is_sorted_and_every_code_is_a_tag() {
        assert!(ISO_639_1.windows(2).all(|pair| pair[0].0 < pair[1].0));
        for (three, two) in ISO_639_1 {
            assert_eq!(three.len(), 3, "{three}");
            assert_eq!(two.len(), 2, "{two}");
            // The two-letter code is in the registry; the three-letter
            // one isn't, since BCP 47 only takes the shorter.
            assert!(Tag::parse(two).is_ok(), "{two}");
            assert!(Tag::parse(three).is_err(), "{three}");
        }
    }

    #[test]
    fn languages_and_scripts_make_tags() {
        assert_eq!(
            tag_of(Some("jpn"), Some("Latn")).as_deref(),
            Some("ja-Latn")
        );
        // A language's own script is left out.
        assert_eq!(tag_of(Some("jpn"), Some("Jpan")).as_deref(), Some("ja"));
        assert_eq!(tag_of(Some("eng"), Some("Latn")).as_deref(), Some("en"));
        assert_eq!(tag_of(Some("eng"), None).as_deref(), Some("en"));
        assert_eq!(
            tag_of(Some("zho"), Some("Hant")).as_deref(),
            Some("zh-Hant")
        );
        assert_eq!(
            tag_of(Some("kor"), Some("Latn")).as_deref(),
            Some("ko-Latn")
        );
        assert_eq!(
            tag_of(Some("rus"), Some("Latn")).as_deref(),
            Some("ru-Latn")
        );
        // Languages without a two-letter code keep their own.
        assert_eq!(
            tag_of(Some("yue"), Some("Latn")).as_deref(),
            Some("yue-Latn")
        );
        assert_eq!(
            tag_of(Some("cmn"), Some("Latn")).as_deref(),
            Some("cmn-Latn")
        );
        // MusicBrainz's codes for several languages, none, or several
        // scripts.
        assert_eq!(
            tag_of(Some("mul"), Some("Latn")).as_deref(),
            Some("und-Latn")
        );
        assert_eq!(
            tag_of(Some("zxx"), Some("Latn")).as_deref(),
            Some("und-Latn")
        );
        assert_eq!(tag_of(None, Some("Latn")).as_deref(), Some("und-Latn"));
        assert_eq!(tag_of(Some("jpn"), Some("Qaaa")).as_deref(), Some("ja"));
        assert_eq!(tag_of(Some("mul"), Some("Qaaa")), None);
        assert_eq!(tag_of(None, None), None);
        assert_eq!(tag_of(Some("xyzzy"), Some("Latn")), None);
    }

    #[test]
    fn locales_make_tags() {
        let tag = |locale| locale_tag(locale).map(|tag| tag.to_string());
        assert_eq!(tag("en").as_deref(), Some("en"));
        assert_eq!(tag("en_PH").as_deref(), Some("en-PH"));
        assert_eq!(tag("zh_Hans").as_deref(), Some("zh-Hans"));
        assert_eq!(tag("zh_Hant_TW").as_deref(), Some("zh-Hant-TW"));
        assert_eq!(tag("not a locale"), None);
    }

    #[test]
    fn a_latin_alias_in_a_locale_of_another_script_is_latn() {
        let tag = |locale, name| alias_tag(locale, name).map(|tag| tag.to_string());
        assert_eq!(tag("ja", "Utada Hikaru").as_deref(), Some("ja-Latn"));
        assert_eq!(tag("ja", "Utada Hikaru (ō)").as_deref(), Some("ja-Latn"));
        assert_eq!(tag("ja_JP", "Utada Hikaru").as_deref(), Some("ja-Latn-JP"));
        assert_eq!(tag("zh", "Yuduotian Guang").as_deref(), Some("zh-Latn"));
        assert_eq!(tag("ru", "Kino").as_deref(), Some("ru-Latn"));
        // In the locale's own script, or one that is Latin anyway.
        assert_eq!(tag("ja", "宇多田ヒカル").as_deref(), Some("ja"));
        assert_eq!(tag("ja", "宇多田 Hikaru").as_deref(), Some("ja"));
        assert_eq!(tag("en", "Hikaru Utada").as_deref(), Some("en"));
        assert_eq!(tag("en_PH", "Utada Hikaru").as_deref(), Some("en-PH"));
        assert_eq!(tag("zh_Hans", "Yuduotian").as_deref(), Some("zh-Hans"));
        // Nothing but digits and punctuation says nothing about the script.
        assert_eq!(tag("ja", "1986").as_deref(), Some("ja"));
        assert_eq!(tag("not a locale", "Utada"), None);
    }
}
