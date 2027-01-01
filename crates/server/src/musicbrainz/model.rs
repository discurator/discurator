//! MusicBrainz's JSON (`fmt=json`), as its web service sends it: only the
//! parts Discurator reads, under MusicBrainz's own names.
//!
//! Parsing is tolerant: every field may be missing or `null`, and a list
//! that is either is empty. MusicBrainz leaves out what an `inc=` didn't ask
//! for and sends `null` or `""` for what isn't known, and the same objects
//! come back from lookups, searches and disc-ID lookups with different
//! parts filled in. Only an entity's `id` is required. Unknown fields are
//! ignored.

use serde::{Deserialize, Deserializer};
use uuid::Uuid;

/// `null` read as the type's default (an empty list), like a missing field.
fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A release, from a lookup (`/release/{id}`), a search or a disc-ID
/// lookup.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Release {
    pub id: Uuid,
    pub title: Option<String>,
    pub disambiguation: Option<String>,
    /// `Official`, `Promotion`, `Bootleg`, `Pseudo-Release`, …
    pub status: Option<String>,
    pub packaging: Option<String>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`, or `""`.
    pub date: Option<String>,
    pub country: Option<String>,
    pub barcode: Option<String>,
    pub text_representation: Option<TextRepresentation>,
    #[serde(default, deserialize_with = "nullable")]
    pub artist_credit: Vec<Credit>,
    #[serde(default, deserialize_with = "nullable")]
    pub label_info: Vec<LabelInfo>,
    pub release_group: Option<ReleaseGroup>,
    #[serde(default, deserialize_with = "nullable")]
    pub media: Vec<Medium>,
    #[serde(default, deserialize_with = "nullable")]
    pub genres: Vec<Tag>,
    #[serde(default, deserialize_with = "nullable")]
    pub tags: Vec<Tag>,
    /// With `inc=release-rels`: links to other releases, such as
    /// pseudo-releases.
    #[serde(default, deserialize_with = "nullable")]
    pub relations: Vec<Relation>,
    /// Search results only: how well it matched, 0 to 100.
    pub score: Option<i64>,
}

impl Release {
    /// The Discogs releases its URL relations link it to, each once, in
    /// their order: none unless it was asked for with `inc=url-rels`. A
    /// Discogs master isn't a release and is left out.
    pub fn discogs_release_ids(&self) -> Vec<i64> {
        let mut ids = Vec::new();
        for relation in &self.relations {
            let Some(url) = relation
                .url
                .as_ref()
                .filter(|_| relation.kind.as_deref() == Some("discogs"))
            else {
                continue;
            };
            if let Some(id) = super::client::discogs_release_id(&url.resource)
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        ids
    }
}

/// The language and script a release's titles are written in.
#[derive(Debug, Clone, Deserialize)]
pub struct TextRepresentation {
    /// ISO 639-3, such as `jpn`.
    pub language: Option<String>,
    /// ISO 15924, such as `Jpan` or `Latn`.
    pub script: Option<String>,
}

/// One entry of an artist credit.
#[derive(Debug, Clone, Deserialize)]
pub struct Credit {
    /// The name as credited here.
    pub name: Option<String>,
    pub joinphrase: Option<String>,
    pub artist: Option<Artist>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Artist {
    pub id: Uuid,
    pub name: Option<String>,
    pub sort_name: Option<String>,
    pub disambiguation: Option<String>,
    /// `Person`, `Group`, `Orchestra`, … (#868).
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// An ISO 3166-1 code, or MusicBrainz's `XW`, `XE`.
    pub country: Option<String>,
    /// With `inc=aliases`, and in searches.
    #[serde(default, deserialize_with = "nullable")]
    pub aliases: Vec<Alias>,
    /// Where it is from.
    pub area: Option<Area>,
    #[serde(rename = "life-span")]
    pub life_span: Option<LifeSpan>,
}

/// An artist's area: a country, a city, ….
#[derive(Debug, Clone, Deserialize)]
pub struct Area {
    pub name: Option<String>,
}

/// When an artist began and ended (a person's birth and death, a group's
/// forming and breaking up), as MusicBrainz dates them.
#[derive(Debug, Clone, Deserialize)]
pub struct LifeSpan {
    pub begin: Option<String>,
    pub end: Option<String>,
}

/// An artist search's answer (`/artist?query=`).
#[derive(Debug, Clone, Deserialize)]
pub struct ArtistSearchResults {
    #[serde(default, deserialize_with = "nullable")]
    pub artists: Vec<Artist>,
}

/// Another name for an artist, such as one in another script.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Alias {
    pub name: Option<String>,
    pub sort_name: Option<String>,
    /// Such as `ja`, `en` or `en_PH`.
    pub locale: Option<String>,
    /// `Artist name`, `Legal name`, `Search hint`, …
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Whether it is the primary name for its locale.
    pub primary: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct LabelInfo {
    pub catalog_number: Option<String>,
    pub label: Option<Label>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    pub id: Uuid,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct ReleaseGroup {
    pub id: Uuid,
    pub title: Option<String>,
    /// `Album`, `Single`, `EP`, …
    pub primary_type: Option<String>,
    /// `Compilation`, `Live`, `Soundtrack`, …
    #[serde(default, deserialize_with = "nullable")]
    pub secondary_types: Vec<String>,
    /// The first release of the group, at the precision known: the
    /// Release's Original date (#859).
    pub first_release_date: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub genres: Vec<Tag>,
    #[serde(default, deserialize_with = "nullable")]
    pub tags: Vec<Tag>,
}

/// A genre or a free-form tag, with how many people voted for it.
#[derive(Debug, Clone, Deserialize)]
pub struct Tag {
    pub name: Option<String>,
    pub count: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Medium {
    pub position: Option<i64>,
    pub title: Option<String>,
    /// `CD`, `Enhanced CD`, `12" Vinyl`, …
    pub format: Option<String>,
    pub track_count: Option<i64>,
    /// With `inc=discids`, and in disc-ID lookups: the tables of contents
    /// submitted for it.
    #[serde(default, deserialize_with = "nullable")]
    pub discs: Vec<Disc>,
    /// With `inc=recordings`.
    #[serde(default, deserialize_with = "nullable")]
    pub tracks: Vec<Track>,
}

/// One table of contents submitted for a medium.
#[derive(Debug, Clone, Deserialize)]
pub struct Disc {
    pub id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct Track {
    pub id: Option<Uuid>,
    pub position: Option<i64>,
    /// As printed, such as `7` or `A1`.
    pub number: Option<String>,
    pub title: Option<String>,
    /// In milliseconds.
    pub length: Option<i64>,
    /// The track's own credit; MusicBrainz always fills it in, even when it
    /// is the release's.
    #[serde(default, deserialize_with = "nullable")]
    pub artist_credit: Vec<Credit>,
    pub recording: Option<Recording>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Recording {
    pub id: Uuid,
    pub title: Option<String>,
    pub length: Option<i64>,
    /// Asked for since #861 (`inc=isrcs`); a document fetched before has
    /// none.
    #[serde(default, deserialize_with = "nullable")]
    pub isrcs: Vec<String>,
}

/// A relationship to another release (`inc=release-rels`).
#[derive(Debug, Clone, Deserialize)]
pub struct Relation {
    /// Such as `transl-tracklisting`: the target is a translation or
    /// transliteration of this release's tracklist.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// `forward` (this release is the relationship's source) or
    /// `backward`.
    pub direction: Option<String>,
    pub release: Option<RelatedRelease>,
    /// With `inc=url-rels`: the page at the other end, such as a Discogs
    /// release's (`type` `discogs`).
    #[serde(default)]
    pub url: Option<RelatedUrl>,
}

/// The page at the other end of a URL relationship.
#[derive(Debug, Clone, Deserialize)]
pub struct RelatedUrl {
    pub resource: String,
}

/// The release at the other end of a relationship.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct RelatedRelease {
    pub id: Uuid,
    pub title: Option<String>,
    pub text_representation: Option<TextRepresentation>,
}

/// A page of release search results (`/release?query=`).
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResults {
    /// How many releases match in all.
    pub count: Option<i64>,
    #[serde(default, deserialize_with = "nullable")]
    pub releases: Vec<Release>,
}

/// The answer to a disc-ID lookup (`/discid/{id}`). When the disc ID is
/// known it is that disc, with the releases it is on; when only the `toc`
/// given matched, there is no `id` and `release-count` says how many
/// releases have a similar table of contents.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct DiscIdResults {
    pub id: Option<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub releases: Vec<Release>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_and_null_fields_are_tolerated() {
        let release: Release = serde_json::from_str(
            r#"{
                "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
                "title": null,
                "media": null,
                "artist-credit": [{"artist": null, "name": "X", "joinphrase": null}],
                "label-info": [{"label": null, "catalog-number": "TOCT-27027"}],
                "text-representation": {"language": null, "script": null},
                "unknown": {"anything": [1, 2, 3]}
            }"#,
        )
        .unwrap();
        assert!(release.title.is_none());
        assert!(release.media.is_empty());
        assert!(release.relations.is_empty());
        assert!(release.artist_credit[0].artist.is_none());
    }
}
