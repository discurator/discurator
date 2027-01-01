//! Language tags (BCP 47) that say what a Variant is.

use std::{fmt, str::FromStr};

use language_tags::LanguageTag;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A BCP 47 language tag naming a Variant's language and script, such as
/// `ja-Latn`, `en` or `und-Latn`.
///
/// Every tag is valid against the IANA Language Subtag Registry and in its
/// canonical form, so two spellings of the same tag compare equal:
///
/// - case is normalised: `JA-latn` is `ja-Latn`;
/// - a language's default script is dropped: `en-Latn` is `en` and
///   `ja-Jpan` is `ja` (the registry's Suppress-Script);
/// - deprecated and extended-language subtags become their preferred values:
///   `iw` is `he`, `zh-yue` is `yue`.
///
/// Only language, script, region and variant subtags are accepted. Extensions
/// (`en-u-…`), private use (`x-…`) and irregular grandfathered tags without a
/// modern equivalent have no use in naming a Variant and are rejected.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "String", into = "String")]
#[schema(as = LanguageTag, examples("ja-Latn", "en", "und-Latn"))]
pub struct Tag(String);

impl Tag {
    pub fn parse(input: &str) -> Result<Self, TagError> {
        let error = |reason: String| TagError {
            input: input.to_owned(),
            reason,
        };
        let tag = LanguageTag::parse(input).map_err(|e| error(e.to_string()))?;
        tag.validate().map_err(|e| error(e.to_string()))?;
        let tag = tag.canonicalize().map_err(|e| error(e.to_string()))?;
        if tag.private_use().is_some() || tag.primary_language().starts_with("x-") {
            return Err(error("private-use subtags are not supported".to_owned()));
        }
        if tag.extension().is_some() {
            return Err(error("extension subtags are not supported".to_owned()));
        }
        // An irregular grandfathered tag such as `i-default` parses as one
        // primary language containing a dash.
        if tag.primary_language().contains('-') {
            return Err(error(
                "grandfathered tags without a modern equivalent are not supported".to_owned(),
            ));
        }
        Ok(Self(tag.into_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The subtags, in order: language first, then script, region and
    /// variants where present.
    pub(super) fn subtags(&self) -> impl Iterator<Item = &str> {
        self.0.split('-')
    }

    pub(super) fn language(&self) -> &str {
        self.subtags().next().expect("a tag has a language subtag")
    }

    pub(super) fn script(&self) -> Option<&str> {
        self.subtags().nth(1).filter(|s| is_script(s))
    }

    /// The script this tag is written in when it names none itself, which
    /// is the language's Suppress-Script in the registry: `Latn` for `en`,
    /// `Jpan` for `ja`. `None` for languages written in several scripts
    /// (`zh`, `sr`) and for tags that name a script.
    pub(super) fn implied_script(&self) -> Option<&'static str> {
        if self.script().is_some() {
            return None;
        }
        // The registry isn't public in `language_tags`, but canonicalising
        // drops exactly the Suppress-Script, which tells us what it is.
        let language = self.language();
        IMPLIED_SCRIPT_CANDIDATES.iter().copied().find(|script| {
            LanguageTag::parse(&format!("{language}-{script}"))
                .ok()
                .and_then(|tag| tag.canonicalize().ok())
                .is_some_and(|tag| tag.as_str() == language)
        })
    }

    /// The script this tag says its text is in: the one it names, or else
    /// its language's default (`Latn` for `en`, `Jpan` for `ja`). `None`
    /// for a language written in several scripts that names none (`zh`).
    pub fn written_in(&self) -> Option<&str> {
        self.script().or_else(|| self.implied_script())
    }

    /// This tag with `script` (ISO 15924, such as `Latn`) as its script,
    /// canonical: `ja` and `Latn` make `ja-Latn`, `ja-JP` and `Latn` make
    /// `ja-Latn-JP`, and `en` and `Latn` stay `en`. `None` when the tag
    /// names a script already, or the result isn't a valid tag.
    pub fn with_script(&self, script: &str) -> Option<Self> {
        if self.script().is_some() {
            return None;
        }
        let mut subtags = self.subtags();
        let language = subtags.next()?;
        let rest: Vec<&str> = subtags.collect();
        let tag = std::iter::once(language)
            .chain(std::iter::once(script))
            .chain(rest)
            .collect::<Vec<_>>()
            .join("-");
        Self::parse(&tag).ok()
    }
}

/// Every script that is some language's Suppress-Script in the IANA
/// registry `language_tags` carries, most common first.
const IMPLIED_SCRIPT_CANDIDATES: &[&str] = &[
    "Latn", "Cyrl", "Deva", "Arab", "Hebr", "Ethi", "Beng", "Tibt", "Thai", "Thaa", "Telu", "Taml",
    "Sinh", "Orya", "Nkoo", "Mymr", "Mlym", "Laoo", "Kore", "Knda", "Khmr", "Jpan", "Guru", "Gujr",
    "Grek", "Geor", "Blis", "Armn",
];

/// Whether a subtag is a script subtag: the only kind with four letters.
pub(super) fn is_script(subtag: &str) -> bool {
    subtag.len() == 4 && subtag.bytes().all(|b| b.is_ascii_alphabetic())
}

impl FromStr for Tag {
    type Err = TagError;

    fn from_str(input: &str) -> Result<Self, TagError> {
        Self::parse(input)
    }
}

impl TryFrom<String> for Tag {
    type Error = TagError;

    fn try_from(input: String) -> Result<Self, TagError> {
        Self::parse(&input)
    }
}

impl From<Tag> for String {
    fn from(tag: Tag) -> Self {
        tag.0
    }
}

impl fmt::Display for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Tag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Tag({})", self.0)
    }
}

/// Why a string is not a usable language tag.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{input}` is not a valid language tag: {reason}")]
pub struct TagError {
    pub input: String,
    pub reason: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(input: &str) -> String {
        Tag::parse(input).unwrap().to_string()
    }

    fn reason(input: &str) -> String {
        Tag::parse(input).unwrap_err().reason
    }

    #[test]
    fn accepts_language_script_region_and_variant_subtags() {
        for tag in [
            "ja-Latn",
            "en",
            "und-Latn",
            "ja-Kana",
            "zh-Hant-TW",
            "pt-BR",
            "es-419",
            "ja-Latn-hepburn",
        ] {
            assert_eq!(canonical(tag), tag);
        }
    }

    #[test]
    fn normalises_case() {
        assert_eq!(canonical("JA-latn"), "ja-Latn");
        assert_eq!(canonical("zh-hant-tw"), "zh-Hant-TW");
        assert_eq!(canonical("JA-LATN-HEPBURN"), "ja-Latn-hepburn");
    }

    #[test]
    fn drops_a_languages_default_script() {
        assert_eq!(canonical("en-Latn"), "en");
        assert_eq!(canonical("ja-Jpan"), "ja");
        assert_eq!(canonical("ru-Cyrl"), "ru");
        // Other scripts stay.
        assert_eq!(canonical("ru-Latn"), "ru-Latn");
        assert_eq!(canonical("ja-Hira"), "ja-Hira");
    }

    #[test]
    fn replaces_deprecated_and_extended_language_subtags() {
        assert_eq!(canonical("iw"), "he");
        assert_eq!(canonical("zh-yue"), "yue");
        assert_eq!(canonical("i-klingon"), "tlh");
    }

    #[test]
    fn rejects_subtags_missing_from_the_registry() {
        // A likely mistake: JP is Japan, not Japanese.
        assert!(reason("jp-Latn").contains("primary language"));
        // ISO 639-3 codes that have a two-letter equivalent aren't registered.
        assert!(reason("jpn-Latn").contains("primary language"));
        assert!(reason("ja-Latin").contains("variant"));
        assert!(reason("ja-Abcd").contains("script"));
        assert!(reason("ja-JA").contains("region"));
    }

    #[test]
    fn rejects_malformed_tags() {
        for input in [
            "",
            "ja_JP",
            "ja-",
            "-ja",
            "ja--Latn",
            "ja-Latn-toolongsubtag",
            "日本語",
        ] {
            assert!(Tag::parse(input).is_err(), "{input:?} should be rejected");
        }
    }

    #[test]
    fn rejects_extensions_private_use_and_irregular_tags() {
        assert!(reason("en-u-ca-gregory").contains("extension"));
        assert!(reason("x-romaji").contains("private-use"));
        assert!(reason("ja-x-romaji").contains("private-use"));
        assert!(reason("i-default").contains("grandfathered"));
    }

    #[test]
    fn errors_name_the_input() {
        let error = Tag::parse("jp-Latn").unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("`jp-Latn` is not a valid language tag: "),
            "{error}"
        );
    }

    #[test]
    fn knows_the_script_a_language_implies() {
        let implied = |tag: &str| Tag::parse(tag).unwrap().implied_script();
        assert_eq!(implied("en"), Some("Latn"));
        assert_eq!(implied("en-GB"), Some("Latn"));
        assert_eq!(implied("ja"), Some("Jpan"));
        assert_eq!(implied("ko"), Some("Kore"));
        assert_eq!(implied("ru"), Some("Cyrl"));
        // Written in several scripts, so none is implied.
        assert_eq!(implied("zh"), None);
        assert_eq!(implied("sr"), None);
        assert_eq!(implied("und"), None);
        // A tag that names its script implies nothing more.
        assert_eq!(implied("ja-Latn"), None);
    }

    #[test]
    fn knows_the_script_it_is_written_in() {
        let written_in = |tag: &str| Tag::parse(tag).unwrap().written_in().map(str::to_owned);
        assert_eq!(written_in("ja").as_deref(), Some("Jpan"));
        assert_eq!(written_in("ja-Latn").as_deref(), Some("Latn"));
        assert_eq!(written_in("en-PH").as_deref(), Some("Latn"));
        assert_eq!(written_in("zh-Hans").as_deref(), Some("Hans"));
        assert_eq!(written_in("zh"), None);
    }

    #[test]
    fn a_script_goes_after_the_language() {
        let with = |tag: &str, script: &str| {
            Tag::parse(tag)
                .unwrap()
                .with_script(script)
                .map(|tag| tag.to_string())
        };
        assert_eq!(with("ja", "Latn").as_deref(), Some("ja-Latn"));
        assert_eq!(with("ja-JP", "Latn").as_deref(), Some("ja-Latn-JP"));
        assert_eq!(with("zh-TW", "Hant").as_deref(), Some("zh-Hant-TW"));
        // The language's own script is left out again.
        assert_eq!(with("en", "Latn").as_deref(), Some("en"));
        // A tag that names a script keeps it.
        assert_eq!(with("ja-Kana", "Latn"), None);
        assert_eq!(with("ja", "Abcd"), None);
    }

    #[test]
    fn serialises_as_its_canonical_string() {
        let tag: Tag = serde_json::from_str(r#""JA-latn""#).unwrap();
        assert_eq!(tag.as_str(), "ja-Latn");
        assert_eq!(serde_json::to_string(&tag).unwrap(), r#""ja-Latn""#);
        let error = serde_json::from_str::<Tag>(r#""jp""#).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("`jp` is not a valid language tag")
        );
    }
}
