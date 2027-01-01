//! What a Release was published in and with, and its release status
//! (#859, ADR 0020).
//!
//! - **Packaging** ([`Packaging`]): how the edition holds its discs, in
//!   MusicBrainz's terms, since that is the only controlled list either
//!   source has.
//! - **Comes with** ([`Part`]): an obi or a slipcase, on top of the
//!   packaging. A Copy's Missing parts are drawn from the same set (#864).
//! - **Release status** ([`ReleaseStatus`]).
//!
//! **From MusicBrainz** ([`from_musicbrainz`], [`status_from_musicbrainz`]):
//! its `packaging`, one to one, with Fatbox as a jewel case and the cases
//! that have no term of their own (Keep Case, Clamshell Case, Snap Case,
//! SnapPack, Slidepack, Discbox Slider, Metal Tin, Longbox, Cassette Case,
//! and any MusicBrainz adds later) as Other. Slipcase is no packaging: it
//! is what the Release comes with. Its `status` likewise; Expunged is none.
//!
//! **From Discogs** ([`from_discogs`], [`status_from_discogs`]), which has
//! no packaging field: keywords, ignoring case, in its formats' free text,
//! then a `Box Set` format, then its notes. The first text with one
//! decides, and the keywords are tried in this order: "slim" with "jewel"
//! (slim jewel case), "jewel" (jewel case), "digipak" or "digipack",
//! "digifile", "digibook", "gatefold" (gatefold cover), and "cardboard
//! sleeve", "paper sleeve", "card sleeve" or "mini-lp" (cardboard sleeve).
//! Nothing matching leaves it empty: a pull never guesses. Words for the
//! pressing in the same text (SHM-CD, Blu-spec CD) aren't packaging. It
//! comes with an obi when "obi" is a word of its formats' text, its notes
//! or an identifier's description ("Printed On OBI"), and with a slipcase
//! when "slipcase" is in its formats' text or notes. Its status is
//! Promotion for a `Promo` format description, Bootleg for `Unofficial
//! Release`, and Official otherwise.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::discogs::model;

/// How a Release was published to hold its discs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "release_packaging", rename_all = "snake_case")]
pub enum Packaging {
    JewelCase,
    SlimJewelCase,
    SuperJewelBox,
    Digipak,
    Digifile,
    Digibook,
    Book,
    Box,
    CardboardSleeve,
    GatefoldCover,
    PlasticSleeve,
    Other,
    /// Published without any.
    None,
}

impl Packaging {
    /// Its name, for people, as MusicBrainz writes it.
    pub fn name(self) -> &'static str {
        match self {
            Self::JewelCase => "Jewel Case",
            Self::SlimJewelCase => "Slim Jewel Case",
            Self::SuperJewelBox => "Super Jewel Box",
            Self::Digipak => "Digipak",
            Self::Digifile => "Digifile",
            Self::Digibook => "Digibook",
            Self::Book => "Book",
            Self::Box => "Box",
            Self::CardboardSleeve => "Cardboard Sleeve",
            Self::GatefoldCover => "Gatefold Cover",
            Self::PlasticSleeve => "Plastic Sleeve",
            Self::Other => "Other",
            Self::None => "None",
        }
    }
}

/// Something a Release comes with on top of its Packaging, and that a Copy
/// may be missing.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    ToSchema,
    sqlx::Type,
)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "release_part", rename_all = "snake_case")]
#[schema(as = ReleasePart)]
pub enum Part {
    Obi,
    Slipcase,
}

impl Part {
    /// As PostgreSQL's `release_part` has it.
    pub fn sql(self) -> &'static str {
        match self {
            Self::Obi => "obi",
            Self::Slipcase => "slipcase",
        }
    }
}

/// Whether a Release is official, a promotion, a bootleg…
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "release_status", rename_all = "snake_case")]
pub enum ReleaseStatus {
    Official,
    Promotion,
    Bootleg,
    PseudoRelease,
    Withdrawn,
    Cancelled,
}

/// A MusicBrainz release's `packaging` as Packaging and what the Release
/// comes with (see the module docs).
pub fn from_musicbrainz(packaging: Option<&str>) -> (Option<Packaging>, Vec<Part>) {
    let Some(packaging) = packaging.map(str::trim).filter(|p| !p.is_empty()) else {
        return (None, Vec::new());
    };
    let packaging = match packaging.to_ascii_lowercase().as_str() {
        "jewel case" | "fatbox" => Packaging::JewelCase,
        "slim jewel case" => Packaging::SlimJewelCase,
        "super jewel box" | "super jewel case" => Packaging::SuperJewelBox,
        "digipak" => Packaging::Digipak,
        "digifile" => Packaging::Digifile,
        "digibook" => Packaging::Digibook,
        "book" => Packaging::Book,
        "box" => Packaging::Box,
        "cardboard/paper sleeve" | "cardboard sleeve" | "paper sleeve" => {
            Packaging::CardboardSleeve
        }
        "gatefold cover" => Packaging::GatefoldCover,
        "plastic sleeve" => Packaging::PlasticSleeve,
        "none" => Packaging::None,
        "slipcase" => return (None, vec![Part::Slipcase]),
        _ => Packaging::Other,
    };
    (Some(packaging), Vec::new())
}

impl ReleaseStatus {
    /// Its MusicBrainz term, in lower case, as Picard tags it
    /// (`RELEASESTATUS`).
    pub fn tag(self) -> &'static str {
        match self {
            Self::Official => "official",
            Self::Promotion => "promotion",
            Self::Bootleg => "bootleg",
            Self::PseudoRelease => "pseudo-release",
            Self::Withdrawn => "withdrawn",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A MusicBrainz release's `status`.
pub fn status_from_musicbrainz(status: Option<&str>) -> Option<ReleaseStatus> {
    match status?.trim().to_ascii_lowercase().as_str() {
        "official" => Some(ReleaseStatus::Official),
        "promotion" => Some(ReleaseStatus::Promotion),
        "bootleg" => Some(ReleaseStatus::Bootleg),
        "pseudo-release" => Some(ReleaseStatus::PseudoRelease),
        "withdrawn" => Some(ReleaseStatus::Withdrawn),
        "cancelled" => Some(ReleaseStatus::Cancelled),
        _ => None,
    }
}

/// The Packaging a piece of Discogs' free text names, if any.
fn named_in(text: &str) -> Option<Packaging> {
    let text = text.to_lowercase();
    let has = |word: &str| text.contains(word);
    if has("slim") && has("jewel") {
        Some(Packaging::SlimJewelCase)
    } else if has("jewel") {
        Some(Packaging::JewelCase)
    } else if has("digipak") || has("digipack") {
        Some(Packaging::Digipak)
    } else if has("digifile") {
        Some(Packaging::Digifile)
    } else if has("digibook") {
        Some(Packaging::Digibook)
    } else if has("gatefold") {
        Some(Packaging::GatefoldCover)
    } else if ["cardboard sleeve", "paper sleeve", "card sleeve", "mini-lp"]
        .iter()
        .any(|words| has(words))
    {
        Some(Packaging::CardboardSleeve)
    } else {
        None
    }
}

/// Whether `word` is a word of `text`, ignoring case: "obi" is in "OBI
/// strip" and "Obi-strip", not in "Mobile".
fn has_word(text: &str, word: &str) -> bool {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .any(|part| part == word)
}

/// A Discogs release's Packaging and what it comes with (see the module
/// docs).
pub fn from_discogs(release: &model::Release) -> (Option<Packaging>, Vec<Part>) {
    let texts: Vec<&str> = release
        .formats
        .iter()
        .map(|format| format.text.as_str())
        .filter(|text| !text.trim().is_empty())
        .collect();
    let packaging = texts
        .iter()
        .find_map(|text| named_in(text))
        .or_else(|| {
            release
                .formats
                .iter()
                .any(|format| format.name.eq_ignore_ascii_case("Box Set"))
                .then_some(Packaging::Box)
        })
        .or_else(|| named_in(&release.notes));
    let mut parts = Vec::new();
    let obi = texts
        .iter()
        .copied()
        .chain([release.notes.as_str()])
        .chain(
            release
                .identifiers
                .iter()
                .map(|identifier| identifier.description.as_str()),
        )
        .any(|text| has_word(text, "obi"));
    if obi {
        parts.push(Part::Obi);
    }
    let slipcase = texts
        .iter()
        .copied()
        .chain([release.notes.as_str()])
        .any(|text| text.to_lowercase().contains("slipcase"));
    if slipcase {
        parts.push(Part::Slipcase);
    }
    (packaging, parts)
}

/// A Discogs release's status, from its formats' descriptions.
pub fn status_from_discogs(release: &model::Release) -> Option<ReleaseStatus> {
    let described = |what: &str| {
        release.formats.iter().any(|format| {
            format
                .descriptions
                .iter()
                .any(|description| description.trim().eq_ignore_ascii_case(what))
        })
    };
    Some(if described("Unofficial Release") {
        ReleaseStatus::Bootleg
    } else if described("Promo") {
        ReleaseStatus::Promotion
    } else {
        ReleaseStatus::Official
    })
}

/// Names that mean the same packaging, as Discogs accounts' Sleeve Type
/// options write them (#866), folded as [`words`] folds them.
const SYNONYMS: &[&[&str]] = &[
    &["digipak", "digipack"],
    &["jewel case", "jewelcase"],
    &["cardboard sleeve", "card sleeve", "paper sleeve"],
];

/// `text` as words, lower case, without punctuation.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Whether `phrase`'s words come in `option`'s, one after another.
fn says(option: &[String], phrase: &[String]) -> bool {
    !phrase.is_empty() && option.windows(phrase.len()).any(|window| window == phrase)
}

/// The Sleeve type a Release's Packaging suggests for a Copy (#866): the
/// first of `options` (a Discogs account's Sleeve Type options) that names
/// the packaging, or one of its synonyms, ignoring case and punctuation
/// ("CD: Digipak" for a digipak); otherwise the packaging's own name. None
/// without a Packaging, or for `none` and `other`. A suggestion only: the
/// server never sets a Copy's Sleeve type by itself.
pub fn sleeve_type(packaging: Option<Packaging>, options: &[String]) -> Option<String> {
    let packaging = packaging.filter(|p| !matches!(p, Packaging::None | Packaging::Other))?;
    let name = packaging.name();
    let named = words(name);
    let phrases: Vec<Vec<String>> = SYNONYMS
        .iter()
        .find(|group| group.iter().any(|synonym| words(synonym) == named))
        .map_or_else(
            || vec![named.clone()],
            |group| group.iter().map(|synonym| words(synonym)).collect(),
        );
    options
        .iter()
        .find(|option| {
            let option = words(option);
            option == named || phrases.iter().any(|phrase| says(&option, phrase))
        })
        .cloned()
        .or_else(|| Some(name.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleeve_type_is_the_accounts_option_for_the_packaging_or_its_name() {
        let options: Vec<String> = [
            "CD: Standard Jewel Case",
            "CD: Double Jewel Case",
            "CD: Super Jewel Box",
            "CD: Digipack",
            "CD: Gatefold Card Sleeve",
            "CD: Book",
            "CD: Other",
        ]
        .map(str::to_owned)
        .to_vec();
        let suggest = |packaging| sleeve_type(Some(packaging), &options);
        assert_eq!(suggest(Packaging::Digipak).as_deref(), Some("CD: Digipack"));
        assert_eq!(
            suggest(Packaging::JewelCase).as_deref(),
            Some("CD: Standard Jewel Case")
        );
        assert_eq!(
            suggest(Packaging::SuperJewelBox).as_deref(),
            Some("CD: Super Jewel Box")
        );
        assert_eq!(
            suggest(Packaging::CardboardSleeve).as_deref(),
            Some("CD: Gatefold Card Sleeve")
        );
        assert_eq!(suggest(Packaging::Book).as_deref(), Some("CD: Book"));
        // Not "CD: Book" for a digibook.
        assert_eq!(suggest(Packaging::Digibook).as_deref(), Some("Digibook"));
        // Without an account's options, the packaging's own name.
        assert_eq!(
            sleeve_type(Some(Packaging::Digipak), &[]).as_deref(),
            Some("Digipak")
        );
        for none in [None, Some(Packaging::None), Some(Packaging::Other)] {
            assert_eq!(sleeve_type(none, &options), None);
        }
    }

    #[test]
    fn musicbrainz_packaging_maps_one_to_one_and_a_slipcase_comes_with() {
        assert_eq!(
            from_musicbrainz(Some("Jewel Case")),
            (Some(Packaging::JewelCase), vec![])
        );
        assert_eq!(
            from_musicbrainz(Some("Fatbox")),
            (Some(Packaging::JewelCase), vec![])
        );
        assert_eq!(
            from_musicbrainz(Some("Cardboard/Paper Sleeve")),
            (Some(Packaging::CardboardSleeve), vec![])
        );
        assert_eq!(
            from_musicbrainz(Some("Keep Case")),
            (Some(Packaging::Other), vec![])
        );
        assert_eq!(
            from_musicbrainz(Some("Slipcase")),
            (None, vec![Part::Slipcase])
        );
        assert_eq!(
            from_musicbrainz(Some("None")),
            (Some(Packaging::None), vec![])
        );
        assert_eq!(from_musicbrainz(None), (None, vec![]));
        assert_eq!(
            status_from_musicbrainz(Some("Pseudo-Release")),
            Some(ReleaseStatus::PseudoRelease)
        );
        assert_eq!(status_from_musicbrainz(Some("Expunged")), None);
    }

    fn discogs(
        formats: serde_json::Value,
        notes: &str,
        identifiers: serde_json::Value,
    ) -> model::Release {
        serde_json::from_value(serde_json::json!({
            "id": 1,
            "title": "T",
            "formats": formats,
            "notes": notes,
            "identifiers": identifiers,
        }))
        .unwrap()
    }

    #[test]
    fn discogs_packaging_is_read_from_its_words_and_never_guessed() {
        let cd = |text: &str| serde_json::json!([{"name": "CD", "qty": "1", "text": text}]);
        let packaging = |release: &model::Release| from_discogs(release).0;
        for (text, expected) in [
            ("Slim Jewel Case", Some(Packaging::SlimJewelCase)),
            ("Jewel case", Some(Packaging::JewelCase)),
            ("Digipack", Some(Packaging::Digipak)),
            ("digifile", Some(Packaging::Digifile)),
            (
                "Slipcase, Gatefold Cardboard Sleeve",
                Some(Packaging::GatefoldCover),
            ),
            ("Paper Sleeve", Some(Packaging::CardboardSleeve)),
            ("Mini-LP", Some(Packaging::CardboardSleeve)),
            ("SHM-CD", None),
            ("", None),
        ] {
            assert_eq!(
                packaging(&discogs(cd(text), "", serde_json::json!([]))),
                expected,
                "{text}"
            );
        }
        // A box set, then the notes.
        let boxed =
            serde_json::json!([{"name": "Box Set", "qty": "1"}, {"name": "CD", "qty": "3"}]);
        assert_eq!(
            packaging(&discogs(boxed, "Comes in a digipak", serde_json::json!([]))),
            Some(Packaging::Box)
        );
        assert_eq!(
            packaging(&discogs(
                cd(""),
                "Issued in a cardboard sleeve.",
                serde_json::json!([])
            )),
            Some(Packaging::CardboardSleeve)
        );
    }

    #[test]
    fn discogs_says_what_comes_with_it_by_word() {
        let parts = |release: &model::Release| from_discogs(release).1;
        let cd = serde_json::json!([{"name": "CD", "qty": "1"}]);
        assert_eq!(
            parts(&discogs(
                cd.clone(),
                "",
                serde_json::json!([{"type": "Barcode", "value": "1", "description": "Printed On OBI"}])
            )),
            [Part::Obi]
        );
        assert_eq!(
            parts(&discogs(
                cd.clone(),
                "Comes with obi strip and a slipcase.",
                serde_json::json!([])
            )),
            [Part::Obi, Part::Slipcase]
        );
        assert_eq!(
            parts(&discogs(
                cd,
                "Mobile Fidelity pressing",
                serde_json::json!([])
            )),
            []
        );
    }

    #[test]
    fn discogs_status_is_from_the_format_descriptions() {
        let described = |what: &str| {
            discogs(
                serde_json::json!([{"name": "CD", "qty": "1", "descriptions": ["Album", what]}]),
                "",
                serde_json::json!([]),
            )
        };
        assert_eq!(
            status_from_discogs(&described("Promo")),
            Some(ReleaseStatus::Promotion)
        );
        assert_eq!(
            status_from_discogs(&described("Unofficial Release")),
            Some(ReleaseStatus::Bootleg)
        );
        assert_eq!(
            status_from_discogs(&described("Stereo")),
            Some(ReleaseStatus::Official)
        );
    }
}
