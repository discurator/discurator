//! Release types: what kind of Release it is (#499). Media servers group
//! albums by it, so the tag planner writes it, and naming patterns can use
//! it (`{type}`).
//!
//! - **From MusicBrainz:** the release group's first secondary type that is
//!   Compilation, Live or Soundtrack wins; otherwise its primary type
//!   decides (Album, Single, EP), and any other primary type (Broadcast,
//!   Other) is Other. A release group without either is unknown.
//! - **From Discogs:** the formats' descriptions. Compilation wins, then
//!   EP (`EP`, `Mini-Album`), Single (`Single`, `Maxi-Single`) and Album
//!   (`Album`, `LP`). Without any of them, unknown.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::discogs::model;

/// What kind of Release it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "release_type", rename_all = "snake_case")]
pub enum ReleaseType {
    Album,
    Single,
    Ep,
    Compilation,
    Live,
    Soundtrack,
    Other,
}

impl ReleaseType {
    /// Every type, in the order a form lists them.
    pub const ALL: [Self; 7] = [
        Self::Album,
        Self::Single,
        Self::Ep,
        Self::Compilation,
        Self::Live,
        Self::Soundtrack,
        Self::Other,
    ];

    /// Its name, for people and for naming patterns' `{type}`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Album => "Album",
            Self::Single => "Single",
            Self::Ep => "EP",
            Self::Compilation => "Compilation",
            Self::Live => "Live",
            Self::Soundtrack => "Soundtrack",
            Self::Other => "Other",
        }
    }

    /// As the `RELEASETYPE` tag has it, in lower case as MusicBrainz Picard
    /// writes it.
    pub fn tag(self) -> &'static str {
        match self {
            Self::Album => "album",
            Self::Single => "single",
            Self::Ep => "ep",
            Self::Compilation => "compilation",
            Self::Live => "live",
            Self::Soundtrack => "soundtrack",
            Self::Other => "other",
        }
    }
}

/// A MusicBrainz release group's types as a [`ReleaseType`].
pub fn from_musicbrainz(primary: Option<&str>, secondary: &[String]) -> Option<ReleaseType> {
    for kind in secondary {
        match kind.trim().to_ascii_lowercase().as_str() {
            "compilation" => return Some(ReleaseType::Compilation),
            "live" => return Some(ReleaseType::Live),
            "soundtrack" => return Some(ReleaseType::Soundtrack),
            _ => {}
        }
    }
    let primary = primary
        .map(str::trim)
        .filter(|primary| !primary.is_empty())?;
    Some(match primary.to_ascii_lowercase().as_str() {
        "album" => ReleaseType::Album,
        "single" => ReleaseType::Single,
        "ep" => ReleaseType::Ep,
        _ => ReleaseType::Other,
    })
}

/// A Discogs release's formats' descriptions as a [`ReleaseType`].
pub fn from_discogs(formats: &[model::Format]) -> Option<ReleaseType> {
    let described = |names: &[&str]| {
        formats.iter().any(|format| {
            format.descriptions.iter().any(|description| {
                names
                    .iter()
                    .any(|name| description.trim().eq_ignore_ascii_case(name))
            })
        })
    };
    [
        (&["Compilation"][..], ReleaseType::Compilation),
        (&["EP", "Mini-Album"], ReleaseType::Ep),
        (&["Single", "Maxi-Single"], ReleaseType::Single),
        (&["Album", "LP"], ReleaseType::Album),
    ]
    .into_iter()
    .find(|(names, _)| described(names))
    .map(|(_, kind)| kind)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn musicbrainz_secondary_types_win() {
        let types = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            from_musicbrainz(Some("Album"), &types(&["Compilation"])),
            Some(ReleaseType::Compilation)
        );
        assert_eq!(
            from_musicbrainz(Some("Album"), &types(&["Remix", "Live"])),
            Some(ReleaseType::Live)
        );
        assert_eq!(
            from_musicbrainz(Some("Album"), &types(&["Remix"])),
            Some(ReleaseType::Album)
        );
        assert_eq!(from_musicbrainz(Some("EP"), &[]), Some(ReleaseType::Ep));
        assert_eq!(
            from_musicbrainz(Some("Single"), &[]),
            Some(ReleaseType::Single)
        );
        assert_eq!(
            from_musicbrainz(Some("Broadcast"), &[]),
            Some(ReleaseType::Other)
        );
        assert_eq!(from_musicbrainz(None, &[]), None);
    }

    #[test]
    fn discogs_descriptions_decide() {
        let formats = |descriptions: serde_json::Value| -> Vec<model::Format> {
            serde_json::from_value(
                json!([{"name": "CD", "qty": "1", "descriptions": descriptions}]),
            )
            .unwrap()
        };
        assert_eq!(
            from_discogs(&formats(json!(["Album", "Compilation"]))),
            Some(ReleaseType::Compilation)
        );
        assert_eq!(
            from_discogs(&formats(json!(["Maxi-Single"]))),
            Some(ReleaseType::Single)
        );
        assert_eq!(from_discogs(&formats(json!(["EP"]))), Some(ReleaseType::Ep));
        assert_eq!(
            from_discogs(&formats(json!(["LP", "Reissue"]))),
            Some(ReleaseType::Album)
        );
        assert_eq!(from_discogs(&formats(json!(["Reissue"]))), None);
    }
}
