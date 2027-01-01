//! Displayable text fields: an Original and any number of Variants.
//!
//! Artist names and Release, Medium and Track titles are each a [`Text`]:
//! the Original as printed, in its own script, plus Variants that are
//! transliterations or translations of it, each tagged with a BCP 47
//! language [`Tag`] such as `ja-Latn`, `en` or `und-Latn`. A field has at
//! most one Variant per tag.
//!
//! Which form is shown or written is decided by a [`Preferences`] list (per
//! User for display, per Media library for paths and tags), resolved with
//! [`Text::resolve`]. Storage lives in [`store`]; how an entity adds a text
//! field is in `docs/agents/rewrite/text-fields.md`.
//!
//! In the API a Text is
//!
//! ```json
//! {
//!   "original": "東京ラブストーリー",
//!   "variants": [
//!     {"tag": "en", "value": "Tokyo Love Story"},
//!     {"tag": "ja-Latn", "value": "Tōkyō Rabu Sutōrī"}
//!   ]
//! }
//! ```
//!
//! with `variants` optional on input and sorted by tag on output. Responses
//! add `display`, the form the reader's preferences pick
//! (`{"value": "Tōkyō Rabu Sutōrī", "tag": "ja-Latn"}`, with a `null` tag for
//! the Original; see [`display`]), which input ignores.

pub mod display;
mod preference;
pub mod store;
mod tag;

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use utoipa::{
    PartialSchema, ToSchema,
    openapi::{RefOr, Schema},
};

pub use self::{
    preference::{Form, Preference, PreferenceError, Preferences, Range},
    store::TextId,
    tag::{Tag, TagError},
};

/// A displayable text field: its Original and its Variants.
///
/// Every string in it is NFC-normalised, has no leading or trailing
/// whitespace and isn't empty. Variants are kept sorted by tag, at most one
/// per tag. It serialises with `display` too, the form the reader is shown
/// ([`display`]).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TextInput")]
pub struct Text {
    original: String,
    variants: Vec<Variant>,
}

impl Serialize for Text {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut text = serializer.serialize_struct("Text", 3)?;
        text.serialize_field("original", &self.original)?;
        text.serialize_field("variants", &self.variants)?;
        text.serialize_field("display", &display::resolve(|p| self.resolve(p)))?;
        text.end()
    }
}

// The schema of `Text`, which serialises by hand. Its doc comment is the
// schema's description.
/// A displayable name or title: its Original, its Variants, and the form
/// the signed-in User is shown.
#[derive(ToSchema)]
#[schema(as = Text, example = json!({
    "original": "東京ラブストーリー",
    "variants": [
        {"tag": "en", "value": "Tokyo Love Story"},
        {"tag": "ja-Latn", "value": "Tōkyō Rabu Sutōrī"},
    ],
    "display": {"value": "Tōkyō Rabu Sutōrī", "tag": "ja-Latn"},
}))]
#[allow(dead_code)]
struct TextSchema {
    /// As printed on the Release, in its own script.
    original: String,
    /// Transliterations and translations, sorted by tag, at most one per
    /// tag. May be left out on input when there are none.
    variants: Vec<Variant>,
    /// The form the signed-in User is shown, picked by their display
    /// preferences (`GET /api/me`): a Variant, or the Original. In every
    /// response; ignored on input.
    #[schema(read_only)]
    display: DisplayFormSchema,
}

/// The form of a Text a preference list picked.
#[derive(ToSchema)]
#[schema(as = DisplayForm, example = json!({"value": "Tōkyō Rabu Sutōrī", "tag": "ja-Latn"}))]
#[allow(dead_code)]
struct DisplayFormSchema {
    value: String,
    /// The Variant's tag, or `null` for the Original.
    #[schema(required)]
    tag: Option<Tag>,
}

impl PartialSchema for Text {
    fn schema() -> RefOr<Schema> {
        TextSchema::schema()
    }
}

impl ToSchema for Text {
    fn name() -> Cow<'static, str> {
        TextSchema::name()
    }

    fn schemas(schemas: &mut Vec<(String, RefOr<Schema>)>) {
        TextSchema::schemas(schemas);
    }
}

/// A transliteration or translation of an Original, tagged with its
/// language and script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(try_from = "VariantInput")]
pub struct Variant {
    tag: Tag,
    value: String,
}

impl Text {
    /// A Text from its Original and `(tag, value)` pairs for its Variants.
    pub fn new<O, I, T, V>(original: O, variants: I) -> Result<Self, TextError>
    where
        O: AsRef<str>,
        I: IntoIterator<Item = (T, V)>,
        T: AsRef<str>,
        V: AsRef<str>,
    {
        let original = normalise(original.as_ref()).ok_or(TextError::EmptyOriginal)?;
        let mut text = Self {
            original,
            variants: Vec::new(),
        };
        let mut written: Vec<(Tag, String)> = Vec::new();
        for (input, value) in variants {
            let input = input.as_ref();
            let variant = Variant::new(Tag::parse(input)?, value.as_ref())?;
            if let Some((_, first)) = written.iter().find(|(tag, _)| *tag == variant.tag) {
                return Err(TextError::DuplicateTag {
                    tag: variant.tag,
                    first: first.clone(),
                    second: input.to_owned(),
                });
            }
            written.push((variant.tag.clone(), input.to_owned()));
            text.set_variant(variant);
        }
        Ok(text)
    }

    /// A Text with no Variants.
    pub fn original_only(original: impl AsRef<str>) -> Result<Self, TextError> {
        Self::new(original, std::iter::empty::<(&str, &str)>())
    }

    pub fn original(&self) -> &str {
        &self.original
    }

    /// This Text with another Original and the same Variants, as when a
    /// title is pulled from a source that has no Variants.
    pub fn with_original(&self, original: impl AsRef<str>) -> Result<Self, TextError> {
        Ok(Self {
            original: normalise(original.as_ref()).ok_or(TextError::EmptyOriginal)?,
            variants: self.variants.clone(),
        })
    }

    /// The Variants, sorted by tag.
    pub fn variants(&self) -> impl ExactSizeIterator<Item = &Variant> {
        self.variants.iter()
    }

    pub fn variant(&self, tag: &Tag) -> Option<&Variant> {
        self.position(tag).ok().map(|i| &self.variants[i])
    }

    /// Add a Variant, replacing and returning any with the same tag.
    pub fn set_variant(&mut self, variant: Variant) -> Option<Variant> {
        match self.position(&variant.tag) {
            Ok(i) => Some(std::mem::replace(&mut self.variants[i], variant)),
            Err(i) => {
                self.variants.insert(i, variant);
                None
            }
        }
    }

    pub fn remove_variant(&mut self, tag: &Tag) -> Option<Variant> {
        self.position(tag).ok().map(|i| self.variants.remove(i))
    }

    fn position(&self, tag: &Tag) -> Result<usize, usize> {
        self.variants
            .binary_search_by(|variant| variant.tag.cmp(tag))
    }
}

impl Variant {
    pub fn new(tag: Tag, value: impl AsRef<str>) -> Result<Self, TextError> {
        match normalise(value.as_ref()) {
            Some(value) => Ok(Self { tag, value }),
            None => Err(TextError::EmptyVariant(tag)),
        }
    }

    pub fn tag(&self) -> &Tag {
        &self.tag
    }

    pub fn value(&self) -> &str {
        &self.value
    }
}

/// NFC, so that text from different sources (macOS file names are NFD)
/// compares and searches alike, then trimmed. `None` if nothing is left.
pub(crate) fn normalise(value: &str) -> Option<String> {
    let value: String = value.nfc().collect();
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// What API input deserialises into before it is checked.
#[derive(Deserialize)]
struct TextInput {
    original: String,
    #[serde(default)]
    variants: Vec<VariantInput>,
}

#[derive(Deserialize)]
struct VariantInput {
    tag: String,
    value: String,
}

impl TryFrom<VariantInput> for Variant {
    type Error = TextError;

    fn try_from(input: VariantInput) -> Result<Self, TextError> {
        Self::new(Tag::parse(&input.tag)?, input.value)
    }
}

impl TryFrom<TextInput> for Text {
    type Error = TextError;

    fn try_from(input: TextInput) -> Result<Self, TextError> {
        Self::new(
            input.original,
            input.variants.into_iter().map(|v| (v.tag, v.value)),
        )
    }
}

/// Why a Text or Variant can't be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TextError {
    #[error("the Original is empty")]
    EmptyOriginal,
    #[error("the `{0}` Variant is empty")]
    EmptyVariant(Tag),
    #[error(transparent)]
    InvalidTag(#[from] TagError),
    #[error(
        "two Variants are tagged `{tag}` (written `{first}` and `{second}`); \
         a field has at most one Variant per tag"
    )]
    DuplicateTag {
        tag: Tag,
        first: String,
        second: String,
    },
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn tag(input: &str) -> Tag {
        Tag::parse(input).unwrap()
    }

    #[test]
    fn keeps_variants_sorted_by_canonical_tag() {
        let text = Text::new(
            "東京",
            [
                ("ja-latn", "Tōkyō"),
                ("en", "Tokyo"),
                ("ja-Kana", "トウキョウ"),
            ],
        )
        .unwrap();
        assert_eq!(text.original(), "東京");
        let tags: Vec<&str> = text.variants().map(|v| v.tag().as_str()).collect();
        assert_eq!(tags, ["en", "ja-Kana", "ja-Latn"]);
        assert_eq!(text.variant(&tag("ja-Latn")).unwrap().value(), "Tōkyō");
        assert!(text.variant(&tag("fr")).is_none());
    }

    #[test]
    fn allows_at_most_one_variant_per_tag() {
        let error = Text::new("東京", [("ja-Latn", "Tōkyō"), ("ja-latn", "Tokyo")]).unwrap_err();
        assert_eq!(
            error,
            TextError::DuplicateTag {
                tag: tag("ja-Latn"),
                first: "ja-Latn".to_owned(),
                second: "ja-latn".to_owned(),
            }
        );
        assert_eq!(
            error.to_string(),
            "two Variants are tagged `ja-Latn` (written `ja-Latn` and `ja-latn`); \
             a field has at most one Variant per tag"
        );
        // Spellings of one tag count as the same tag.
        assert!(matches!(
            Text::new("Blue", [("en", "Blue"), ("en-Latn", "Blue")]),
            Err(TextError::DuplicateTag { .. })
        ));
    }

    #[test]
    fn rejects_invalid_tags() {
        let error = Text::new("東京", [("jp-Latn", "Tokyo")]).unwrap_err();
        assert!(matches!(error, TextError::InvalidTag(_)));
        assert!(
            error
                .to_string()
                .starts_with("`jp-Latn` is not a valid language tag")
        );
    }

    #[test]
    fn trims_and_rejects_empty_strings() {
        let text = Text::new("  東京\n", [("en", "\u{3000}Tokyo ")]).unwrap();
        assert_eq!(text.original(), "東京");
        assert_eq!(text.variants().next().unwrap().value(), "Tokyo");
        assert_eq!(Text::original_only(""), Err(TextError::EmptyOriginal));
        // U+3000 is the ideographic space.
        assert_eq!(
            Text::original_only(" \u{3000} "),
            Err(TextError::EmptyOriginal)
        );
        assert_eq!(
            Text::new("東京", [("en", " ")]),
            Err(TextError::EmptyVariant(tag("en")))
        );
    }

    #[test]
    fn normalises_to_nfc() {
        // か + combining voiced mark, as macOS writes it in file names.
        let decomposed = "\u{304B}\u{3099}";
        let text = Text::new(decomposed, [("und-Latn", "Ame\u{301}lie")]).unwrap();
        assert_eq!(text.original(), "\u{304C}");
        assert_eq!(text.variants().next().unwrap().value(), "Am\u{E9}lie");
    }

    #[test]
    fn sets_and_removes_variants() {
        let mut text = Text::original_only("東京").unwrap();
        assert!(
            text.set_variant(Variant::new(tag("ja-Latn"), "Tokio").unwrap())
                .is_none()
        );
        assert!(
            text.set_variant(Variant::new(tag("en"), "Tokyo").unwrap())
                .is_none()
        );
        let old = text.set_variant(Variant::new(tag("ja-Latn"), "Tōkyō").unwrap());
        assert_eq!(old.unwrap().value(), "Tokio");
        assert_eq!(text.variants().len(), 2);
        assert_eq!(text.variant(&tag("ja-Latn")).unwrap().value(), "Tōkyō");
        assert_eq!(text.remove_variant(&tag("en")).unwrap().value(), "Tokyo");
        assert!(text.remove_variant(&tag("en")).is_none());
        let tags: Vec<&str> = text.variants().map(|v| v.tag().as_str()).collect();
        assert_eq!(tags, ["ja-Latn"]);
    }

    #[test]
    fn api_shape() {
        let text = Text::new("東京", [("ja-Latn", "Tōkyō"), ("en", "Tokyo")]).unwrap();
        assert_eq!(
            serde_json::to_value(&text).unwrap(),
            json!({
                "original": "東京",
                "variants": [
                    {"tag": "en", "value": "Tokyo"},
                    {"tag": "ja-Latn", "value": "Tōkyō"},
                ],
                "display": {"value": "東京", "tag": null},
            })
        );
        // A response's Text can go back as input: `display` is ignored.
        let echoed = serde_json::to_value(&text).unwrap();
        assert_eq!(serde_json::from_value::<Text>(echoed).unwrap(), text);
        let parsed: Text = serde_json::from_value(json!({
            "original": "東京",
            "variants": [
                {"tag": "JA-latn", "value": "Tōkyō"},
                {"tag": "en", "value": "Tokyo"},
            ],
        }))
        .unwrap();
        assert_eq!(parsed, text);
        let bare: Text = serde_json::from_value(json!({"original": "Blue"})).unwrap();
        assert_eq!(bare, Text::original_only("Blue").unwrap());
    }

    #[test]
    fn display_is_the_readers_preferred_form() {
        let text = Text::new("東京", [("ja-Latn", "Tōkyō"), ("en", "Tokyo")]).unwrap();
        let shown = |entries: &[&str]| {
            let preferences = Preferences::parse(entries).unwrap();
            display::with(&preferences, || serde_json::to_value(&text).unwrap())["display"].clone()
        };
        assert_eq!(
            shown(&["ja-Latn"]),
            json!({"value": "Tōkyō", "tag": "ja-Latn"})
        );
        assert_eq!(
            shown(&["fr", "*-Latn"]),
            json!({"value": "Tokyo", "tag": "en"})
        );
        assert_eq!(shown(&["fr"]), json!({"value": "東京", "tag": null}));
        assert_eq!(shown(&[]), json!({"value": "東京", "tag": null}));
        // Outside a reader's scope, the Original.
        assert_eq!(
            serde_json::to_value(&text).unwrap()["display"],
            json!({"value": "東京", "tag": null})
        );
    }

    #[test]
    fn api_input_is_checked() {
        let error = serde_json::from_value::<Text>(json!({
            "original": "東京",
            "variants": [{"tag": "jp", "value": "Tokyo"}],
        }))
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("`jp` is not a valid language tag"),
            "{error}"
        );
        let error = serde_json::from_value::<Text>(json!({
            "original": "東京",
            "variants": [{"tag": "en", "value": "Tokyo"}, {"tag": "en", "value": "Tokio"}],
        }))
        .unwrap_err();
        assert!(
            error.to_string().contains("two Variants are tagged `en`"),
            "{error}"
        );
        let error = serde_json::from_value::<Text>(json!({"original": " "})).unwrap_err();
        assert!(
            error.to_string().contains("the Original is empty"),
            "{error}"
        );
    }
}
