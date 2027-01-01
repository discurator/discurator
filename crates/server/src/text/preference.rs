//! Preference lists and the resolver that picks which form of a Text to show
//! or write.

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    Text, Variant,
    tag::{Tag, TagError, is_script},
};

/// A pattern that matches Variant tags: a language tag, or one whose
/// language is the wildcard `*`.
///
/// Matching follows RFC 4647's extended filtering: the range's subtags must
/// appear in the tag in order, and the tag may have more subtags in between
/// or after. So `ja` matches `ja-Latn` and `ja-Latn-hepburn`, `*-Latn`
/// matches `ja-Latn` and `und-Latn`, and `ja-JP` matches `ja-Latn-JP`. A tag
/// without a script is matched as if it carried its language's default
/// script, so `*-Latn` matches `en` and `*-Jpan` matches `ja`. `*` alone
/// matches every Variant.
///
/// Ranges are canonical like tags (`JA-LATN` is `ja-Latn`, `en-Latn` is
/// `en`). A wildcard is allowed only as the first subtag, because RFC 4647
/// ignores one anywhere else.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Range(String);

impl Range {
    pub fn parse(input: &str) -> Result<Self, PreferenceError> {
        if input == "*" {
            return Ok(Self("*".to_owned()));
        }
        let invalid = |reason: &str| PreferenceError::InvalidRange {
            input: input.to_owned(),
            reason: reason.to_owned(),
        };
        let (wildcard, rest) = match input.split_once('-') {
            Some(("*", rest)) => (true, rest),
            _ => (false, input),
        };
        if rest.split('-').any(|subtag| subtag == "*") {
            return Err(invalid("a wildcard is allowed only as the first subtag"));
        }
        if !wildcard {
            let tag = Tag::parse(input).map_err(|e| invalid(&e.reason))?;
            return Ok(Self(tag.into()));
        }
        // Check and canonicalise the rest as if its language were `und`,
        // which has no default script for canonicalising to drop.
        let tag = Tag::parse(&format!("und-{rest}"))
            .map_err(|TagError { reason, .. }| invalid(&reason))?;
        let rest = tag
            .as_str()
            .strip_prefix("und-")
            .ok_or_else(|| invalid("a wildcard must be followed by a script, region or variant"))?;
        Ok(Self(format!("*-{rest}")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this range matches `tag` (RFC 4647 §3.3.2, with the tag's
    /// implied script filled in).
    pub fn matches(&self, tag: &Tag) -> bool {
        let mut range = self.0.split('-');
        let first = range.next().expect("a range has a first subtag");
        if first != "*" && first != tag.language() {
            return false;
        }
        let range: Vec<&str> = range.collect();
        let mut subtags: Vec<&str> = tag.subtags().skip(1).collect();
        if let Some(script) = tag.implied_script()
            && range.first().is_some_and(|subtag| is_script(subtag))
        {
            subtags.insert(0, script);
        }
        // Canonical tags and ranges share their case, so plain comparison is
        // the case-insensitive one RFC 4647 asks for.
        let mut subtags = subtags.into_iter();
        range
            .iter()
            .all(|wanted| subtags.by_ref().any(|subtag| subtag == *wanted))
    }
}

impl FromStr for Range {
    type Err = PreferenceError;

    fn from_str(input: &str) -> Result<Self, PreferenceError> {
        Self::parse(input)
    }
}

impl TryFrom<String> for Range {
    type Error = PreferenceError;

    fn try_from(input: String) -> Result<Self, PreferenceError> {
        Self::parse(&input)
    }
}

impl From<Range> for String {
    fn from(range: Range) -> Self {
        range.0
    }
}

impl fmt::Display for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for Range {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Range({})", self.0)
    }
}

/// One entry in a preference list: a Variant matching a range, or the
/// Original. Written `"original"` or as the range, such as `"*-Latn"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Preference {
    Original,
    Variant(Range),
}

impl Preference {
    pub fn parse(input: &str) -> Result<Self, PreferenceError> {
        if input == ORIGINAL {
            Ok(Self::Original)
        } else {
            Range::parse(input).map(Self::Variant)
        }
    }
}

const ORIGINAL: &str = "original";

impl FromStr for Preference {
    type Err = PreferenceError;

    fn from_str(input: &str) -> Result<Self, PreferenceError> {
        Self::parse(input)
    }
}

impl TryFrom<String> for Preference {
    type Error = PreferenceError;

    fn try_from(input: String) -> Result<Self, PreferenceError> {
        Self::parse(&input)
    }
}

impl From<Preference> for String {
    fn from(preference: Preference) -> Self {
        match preference {
            Preference::Original => ORIGINAL.to_owned(),
            Preference::Variant(range) => range.into(),
        }
    }
}

impl fmt::Display for Preference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Original => f.write_str(ORIGINAL),
            Self::Variant(range) => range.fmt(f),
        }
    }
}

/// An ordered preference list deciding which form of a Text is shown or
/// written, such as `["ja-Latn", "*-Latn", "original"]`.
///
/// Each User has one for display, each Media library one for paths and
/// one for tags. The Original is the implied last entry, so an empty
/// list always shows the Original. Entries are unique, and nothing may
/// follow `original`, because it always matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "Vec<Preference>", into = "Vec<Preference>")]
#[schema(
    as = VariantPreferences,
    value_type = Vec<String>,
    example = json!(["ja-Latn", "*-Latn", "original"]),
)]
pub struct Preferences(Vec<Preference>);

impl Preferences {
    pub fn new(entries: Vec<Preference>) -> Result<Self, PreferenceError> {
        for (i, entry) in entries.iter().enumerate() {
            if entries[..i].contains(entry) {
                return Err(PreferenceError::Duplicate(entry.to_string()));
            }
            if *entry == Preference::Original && i + 1 < entries.len() {
                return Err(PreferenceError::AfterOriginal(entries[i + 1].to_string()));
            }
        }
        Ok(Self(entries))
    }

    /// Parse a list of entries such as `["ja-Latn", "original"]`.
    pub fn parse<S: AsRef<str>>(entries: &[S]) -> Result<Self, PreferenceError> {
        let entries = entries
            .iter()
            .map(|entry| Preference::parse(entry.as_ref()))
            .collect::<Result<_, _>>()?;
        Self::new(entries)
    }

    pub fn entries(&self) -> &[Preference] {
        &self.0
    }

    /// Of `tags` (every tag some Variant has), those this list can pick, best
    /// first: a Text resolves to its Variant whose tag comes earliest here,
    /// or to its Original when it has none of them. This is
    /// [`Text::resolve`] flattened, for SQL to apply to every row at once:
    /// tags by the entry that first matches them, and those matching one
    /// entry by fewest subtags, then by tag, as `resolve` breaks ties.
    pub fn rank<'a>(&self, tags: &'a [Tag]) -> Vec<&'a Tag> {
        let mut ranked: Vec<&Tag> = Vec::new();
        for entry in &self.0 {
            let Preference::Variant(range) = entry else {
                break;
            };
            let mut matching: Vec<&Tag> = tags
                .iter()
                .filter(|tag| range.matches(tag) && !ranked.contains(tag))
                .collect();
            matching.sort_by_key(|tag| (tag.subtags().count(), *tag));
            matching.dedup();
            ranked.extend(matching);
        }
        ranked
    }
}

impl TryFrom<Vec<Preference>> for Preferences {
    type Error = PreferenceError;

    fn try_from(entries: Vec<Preference>) -> Result<Self, PreferenceError> {
        Self::new(entries)
    }
}

impl From<Preferences> for Vec<Preference> {
    fn from(preferences: Preferences) -> Self {
        preferences.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PreferenceError {
    #[error("`{input}` is neither `original` nor a valid language range: {reason}")]
    InvalidRange { input: String, reason: String },
    #[error("`{0}` appears twice in the preference list")]
    Duplicate(String),
    #[error("`{0}` comes after `original`, which always matches, so it would never be used")]
    AfterOriginal(String),
}

/// The form of a Text that a preference list picked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form<'a> {
    Original(&'a str),
    Variant(&'a Variant),
}

impl<'a> Form<'a> {
    pub fn value(&self) -> &'a str {
        match self {
            Self::Original(value) => value,
            Self::Variant(variant) => variant.value(),
        }
    }

    /// The Variant's tag, or `None` for the Original.
    pub fn tag(&self) -> Option<&'a Tag> {
        match self {
            Self::Original(_) => None,
            Self::Variant(variant) => Some(variant.tag()),
        }
    }
}

/// `{"value": "Tokyo", "tag": "ja-Latn"}`, with a `null` tag for the
/// Original.
impl Serialize for Form<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut form = serializer.serialize_struct("Form", 2)?;
        form.serialize_field("value", self.value())?;
        form.serialize_field("tag", &self.tag())?;
        form.end()
    }
}

impl Text {
    /// The form `preferences` picks: the Variant matching the earliest entry,
    /// or the Original when an `original` entry comes first or nothing
    /// matches.
    ///
    /// When several Variants match the same entry, as `ja` matches both
    /// `ja-Latn` and `ja-Latn-hepburn`, the one with the fewest subtags wins,
    /// then the first by tag, so the choice is stable.
    pub fn resolve(&self, preferences: &Preferences) -> Form<'_> {
        for entry in preferences.entries() {
            match entry {
                Preference::Original => break,
                Preference::Variant(range) => {
                    let best = self
                        .variants()
                        .filter(|variant| range.matches(variant.tag()))
                        .min_by_key(|variant| (variant.tag().subtags().count(), variant.tag()));
                    if let Some(variant) = best {
                        return Form::Variant(variant);
                    }
                }
            }
        }
        Form::Original(self.original())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range(input: &str) -> Range {
        Range::parse(input).unwrap()
    }

    fn tag(input: &str) -> Tag {
        Tag::parse(input).unwrap()
    }

    fn matches(range_: &str, tag_: &str) -> bool {
        range(range_).matches(&tag(tag_))
    }

    fn prefs(entries: &[&str]) -> Preferences {
        Preferences::parse(entries).unwrap()
    }

    /// 東京ラブストーリー with romanised and translated Variants.
    fn tokyo() -> Text {
        Text::new(
            "東京ラブストーリー",
            [
                ("ja-Latn", "Tōkyō Rabu Sutōrī"),
                ("ja-Latn-hepburn", "Tokyo Rabu Sutori"),
                ("en", "Tokyo Love Story"),
                ("ja-Kana", "トウキョウラブストーリー"),
            ],
        )
        .unwrap()
    }

    #[test]
    fn ranges_are_canonical() {
        assert_eq!(range("JA-LATN").as_str(), "ja-Latn");
        assert_eq!(range("en-Latn").as_str(), "en");
        assert_eq!(range("*-latn").as_str(), "*-Latn");
        assert_eq!(range("*-latn-jp").as_str(), "*-Latn-JP");
        assert_eq!(range("*").as_str(), "*");
    }

    #[test]
    fn rejects_bad_ranges() {
        for input in [
            "", "*-", "*-*", "ja-*", "ja-*-JP", "jp", "*-Latin", "x-romaji", "*-x-a",
        ] {
            assert!(Range::parse(input).is_err(), "{input:?} should be rejected");
        }
        let error = Range::parse("*-Latin").unwrap_err().to_string();
        assert!(error.starts_with("`*-Latin` is neither `original` nor a valid language range"));
    }

    #[test]
    fn a_language_range_matches_its_language_with_any_more_subtags() {
        assert!(matches("ja", "ja"));
        assert!(matches("ja", "ja-Latn"));
        assert!(matches("ja", "ja-Latn-hepburn"));
        assert!(matches("ja", "ja-JP"));
        assert!(!matches("ja", "jv"));
        assert!(!matches("ja", "und-Latn"));
    }

    #[test]
    fn a_longer_range_needs_all_its_subtags_in_order() {
        assert!(matches("ja-Latn", "ja-Latn"));
        assert!(matches("ja-Latn", "ja-Latn-JP"));
        assert!(matches("ja-Latn", "ja-Latn-hepburn"));
        assert!(!matches("ja-Latn", "ja"));
        assert!(!matches("ja-Latn", "ja-Kana"));
        assert!(matches("ja-JP", "ja-Latn-JP"));
        assert!(!matches("en-GB", "en"));
        assert!(!matches("en-GB", "en-US"));
        assert!(matches("ja-Latn-hepburn", "ja-Latn-hepburn"));
        assert!(!matches("ja-Latn-hepburn", "ja-Latn"));
    }

    #[test]
    fn a_wildcard_matches_any_language() {
        assert!(matches("*-Latn", "ja-Latn"));
        assert!(matches("*-Latn", "und-Latn"));
        assert!(matches("*-Latn", "ja-Latn-JP"));
        assert!(matches("*-Latn", "ru-Latn"));
        assert!(!matches("*-Latn", "ja"));
        assert!(!matches("*-Latn", "ja-Kana"));
        assert!(matches("*-JP", "ja-Latn-JP"));
        assert!(!matches("*-JP", "ja"));
        assert!(matches("*", "ja-Kana"));
        assert!(matches("*", "en"));
    }

    #[test]
    fn a_tag_without_a_script_matches_its_languages_default_script() {
        assert!(matches("*-Latn", "en"));
        assert!(matches("*-Latn", "en-GB"));
        assert!(matches("*-Latn", "de"));
        assert!(matches("*-Jpan", "ja"));
        assert!(matches("*-Cyrl", "ru"));
        assert!(matches("*-Latn-GB", "en-GB"));
        assert!(!matches("*-Latn", "ru"));
        assert!(!matches("*-Latn", "ja"));
        // No default script for these.
        assert!(!matches("*-Hans", "zh"));
        assert!(!matches("*-Latn", "sr"));
        assert!(!matches("*-Latn", "und"));
        // The implied script doesn't get in the way of other subtags.
        assert!(matches("en-GB", "en-GB"));
        assert!(matches("*-GB", "en-GB"));
    }

    #[test]
    fn preference_entries_parse_and_print() {
        assert_eq!(Preference::parse("original").unwrap(), Preference::Original);
        assert_eq!(
            Preference::parse("JA-latn").unwrap(),
            Preference::Variant(range("ja-Latn"))
        );
        assert_eq!(Preference::parse("JA-latn").unwrap().to_string(), "ja-Latn");
        // Only the exact keyword means the Original.
        assert!(Preference::parse("Original").is_err());
    }

    #[test]
    fn preference_lists_reject_duplicates_and_dead_entries() {
        assert_eq!(
            Preferences::parse(&["en", "ja-Latn", "en-Latn"]),
            Err(PreferenceError::Duplicate("en".to_owned()))
        );
        assert_eq!(
            Preferences::parse(&["original", "original"]),
            Err(PreferenceError::AfterOriginal("original".to_owned()))
        );
        assert_eq!(
            Preferences::parse(&["ja-Latn", "original", "en"]),
            Err(PreferenceError::AfterOriginal("en".to_owned()))
        );
        assert!(Preferences::parse::<&str>(&[]).is_ok());
        assert!(Preferences::parse(&["original"]).is_ok());
    }

    #[test]
    fn preference_lists_serialise_as_arrays_of_strings() {
        let list: Preferences =
            serde_json::from_str(r#"["JA-latn", "*-Latn", "original"]"#).unwrap();
        assert_eq!(list, prefs(&["ja-Latn", "*-Latn", "original"]));
        assert_eq!(
            serde_json::to_string(&list).unwrap(),
            r#"["ja-Latn","*-Latn","original"]"#
        );
        let error = serde_json::from_str::<Preferences>(r#"["en", "en"]"#).unwrap_err();
        assert!(error.to_string().contains("`en` appears twice"), "{error}");
    }

    #[test]
    fn resolves_to_the_variant_for_the_earliest_matching_entry() {
        let text = tokyo();
        assert_eq!(text.resolve(&prefs(&["en"])).value(), "Tokyo Love Story");
        assert_eq!(
            text.resolve(&prefs(&["ja-Kana", "en"])).value(),
            "トウキョウラブストーリー"
        );
        // Entries that match nothing are skipped.
        assert_eq!(
            text.resolve(&prefs(&["fr", "ko", "en"])).value(),
            "Tokyo Love Story"
        );
        // An earlier wildcard entry wins over a later exact one.
        let form = text.resolve(&prefs(&["*-Kana", "en"]));
        assert_eq!(form.tag(), Some(&tag("ja-Kana")));
    }

    #[test]
    fn falls_back_to_the_original() {
        let text = tokyo();
        let form = text.resolve(&prefs(&["fr", "ko"]));
        assert_eq!(form, Form::Original("東京ラブストーリー"));
        assert_eq!(form.tag(), None);
        assert_eq!(
            text.resolve(&Preferences::default()).value(),
            "東京ラブストーリー"
        );
        let plain = Text::original_only("Blue").unwrap();
        assert_eq!(plain.resolve(&prefs(&["*-Latn", "*"])).value(), "Blue");
    }

    #[test]
    fn an_original_entry_stops_the_search() {
        let text = tokyo();
        let form = text.resolve(&prefs(&["fr", "original"]));
        assert_eq!(form.value(), "東京ラブストーリー");
        assert_eq!(
            text.resolve(&prefs(&["original"])).value(),
            "東京ラブストーリー"
        );
    }

    #[test]
    fn among_several_matches_the_most_general_tag_wins() {
        let text = tokyo();
        // `ja` matches ja-Latn, ja-Latn-hepburn and ja-Kana: the two
        // two-subtag tags tie, and ja-Kana sorts first.
        assert_eq!(text.resolve(&prefs(&["ja"])).tag(), Some(&tag("ja-Kana")));
        assert_eq!(
            text.resolve(&prefs(&["ja-Latn"])).tag(),
            Some(&tag("ja-Latn"))
        );
        // `*-Latn` matches en (implied), ja-Latn and ja-Latn-hepburn.
        assert_eq!(text.resolve(&prefs(&["*-Latn"])).tag(), Some(&tag("en")));
        assert_eq!(
            text.resolve(&prefs(&["ja-Latn-hepburn", "ja-Latn"]))
                .value(),
            "Tokyo Rabu Sutori"
        );
    }

    #[test]
    fn ranking_tags_agrees_with_resolving() {
        let tags: Vec<Tag> = [
            "en",
            "ja",
            "ja-Kana",
            "ja-Latn",
            "ja-Latn-hepburn",
            "ko-Latn",
            "ru",
            "und-Latn",
        ]
        .iter()
        .map(|input| tag(input))
        .collect();
        let lists: &[&[&str]] = &[
            &[],
            &["original"],
            &["ja-Latn"],
            &["ja-Latn", "original"],
            &["fr", "*-Latn"],
            &["ja"],
            &["ja-Latn-hepburn", "*-Latn", "*"],
            &["ko", "ja-Latn", "en"],
        ];
        let texts = [
            tokyo(),
            Text::new("東京", [("ja-Latn", "Tōkyō"), ("ru", "Токио")]).unwrap(),
            Text::new("서울", [("ko-Latn", "Seoul")]).unwrap(),
            Text::new("Blue", [("und-Latn", "Blue")]).unwrap(),
            Text::original_only("Blue").unwrap(),
        ];
        for list in lists {
            let list = prefs(list);
            let ranked = list.rank(&tags);
            for text in &texts {
                // What SQL does: the Variant whose tag ranks first, else the
                // Original.
                let flattened = ranked
                    .iter()
                    .find_map(|tag| text.variant(tag))
                    .map_or(Form::Original(text.original()), Form::Variant);
                assert_eq!(flattened, text.resolve(&list), "{list:?} on {text:?}");
            }
        }
        assert!(prefs(&["original",]).rank(&tags).is_empty());
        let ranked: Vec<&str> = prefs(&["*-Latn"])
            .rank(&tags)
            .iter()
            .map(|t| t.as_str())
            .collect();
        assert_eq!(
            ranked,
            ["en", "ja-Latn", "ko-Latn", "und-Latn", "ja-Latn-hepburn"]
        );
    }

    #[test]
    fn forms_serialise_with_their_tag() {
        let text = tokyo();
        let json = serde_json::to_value(text.resolve(&prefs(&["en"]))).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"value": "Tokyo Love Story", "tag": "en"})
        );
        let json = serde_json::to_value(text.resolve(&Preferences::default())).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"value": "東京ラブストーリー", "tag": null})
        );
    }
}
