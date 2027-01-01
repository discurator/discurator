//! Discogs' JSON, as its API sends it: only the parts Discurator reads,
//! under Discogs' own names.
//!
//! Parsing is tolerant: every field may be missing or `null`, and a list
//! that is either is empty. Discogs sends `""` for much that isn't known
//! (an artist's `anv` and `join`, a track's `position` and `duration`), and
//! some numbers as strings in one place and numbers in another (a search
//! result's `year`). Only a release's `id` is required. Unknown fields are
//! ignored.

use serde::{Deserialize, Deserializer, de};

/// `null` read as the type's default (an empty list or string), like a
/// missing field.
fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

/// A number Discogs may send as a string; `""`, `0` and anything else that
/// isn't a positive number are `None`.
fn loose_number<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Loose {
        Number(i64),
        Text(String),
        Other(de::IgnoredAny),
    }
    let number = match Option::<Loose>::deserialize(deserializer)? {
        Some(Loose::Number(number)) => Some(number),
        Some(Loose::Text(text)) => text.trim().parse().ok(),
        Some(Loose::Other(_)) | None => None,
    };
    Ok(number.filter(|number| *number > 0))
}

/// A master, from a lookup (`/masters/{id}`): what every version of a
/// release has in common (#860).
#[derive(Debug, Clone, Deserialize)]
pub struct Master {
    #[serde(default, deserialize_with = "loose_number")]
    pub id: Option<i64>,
    /// The year of its first release; 0 when Discogs doesn't know it.
    #[serde(default, deserialize_with = "loose_number")]
    pub year: Option<i64>,
    #[serde(default, deserialize_with = "nullable")]
    pub title: String,
}

/// A release, from a lookup (`/releases/{id}`).
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub id: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub title: String,
    #[serde(default, deserialize_with = "nullable")]
    pub artists: Vec<Artist>,
    /// The credit as Discogs prints it for sorting, such as `Pink Floyd =
    /// Pink Floyd`.
    #[serde(default, deserialize_with = "nullable")]
    pub artists_sort: String,
    #[serde(default, deserialize_with = "nullable")]
    pub labels: Vec<Label>,
    #[serde(default, deserialize_with = "nullable")]
    pub formats: Vec<Format>,
    #[serde(default, deserialize_with = "nullable")]
    pub genres: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub styles: Vec<String>,
    /// A country or region by name: `Japan`, `UK`, `Europe`, `UK & Europe`.
    #[serde(default, deserialize_with = "nullable")]
    pub country: String,
    /// `YYYY-MM-DD`, with `00` for an unknown month or day, or `YYYY`.
    #[serde(default, deserialize_with = "nullable")]
    pub released: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub year: Option<i64>,
    /// Barcodes, matrix numbers, rights societies, …
    #[serde(default, deserialize_with = "nullable")]
    pub identifiers: Vec<Identifier>,
    #[serde(default, deserialize_with = "nullable")]
    pub tracklist: Vec<Track>,
    #[serde(default, deserialize_with = "nullable")]
    pub notes: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub master_id: Option<i64>,
    /// The release's page on discogs.com.
    #[serde(default, deserialize_with = "nullable")]
    pub uri: String,
    /// `Accepted`, `Draft`, `Deleted`, `Rejected`.
    #[serde(default, deserialize_with = "nullable")]
    pub status: String,
    /// `Correct`, `Needs Vote`, `Needs Minor Changes`, …
    #[serde(default, deserialize_with = "nullable")]
    pub data_quality: String,
    #[serde(default, deserialize_with = "nullable")]
    pub images: Vec<Image>,
}

/// One entry of an artist credit, on a release or a track.
#[derive(Debug, Clone, Deserialize)]
pub struct Artist {
    /// `0` for some artists that aren't in the database.
    #[serde(default, deserialize_with = "loose_number")]
    pub id: Option<i64>,
    /// The artist's name, with a ` (2)` after it when another artist has
    /// the same one.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// The name as credited here (artist name variation), when it isn't
    /// the artist's own; otherwise `""`.
    #[serde(default, deserialize_with = "nullable")]
    pub anv: String,
    /// What joins it to the next entry, such as `,`, `&`, `Feat.` or `=`,
    /// without spaces; `""` after the last.
    #[serde(default, deserialize_with = "nullable")]
    pub join: String,
}

/// A label a release came out on, with its catalogue number there.
#[derive(Debug, Clone, Deserialize)]
pub struct Label {
    #[serde(default, deserialize_with = "loose_number")]
    pub id: Option<i64>,
    /// With a ` (2)` when another label has the same name, and `Not On
    /// Label (…)` for a release without one.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// `none` when it has none.
    #[serde(default, deserialize_with = "nullable")]
    pub catno: String,
}

/// One kind of medium a release has, and how many.
#[derive(Debug, Clone, Deserialize)]
pub struct Format {
    /// `CD`, `Vinyl`, `Cassette`, `All Media`, …
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub qty: Option<i64>,
    /// `Album`, `Reissue`, `Remastered`, `LP`, `12"`, …
    #[serde(default, deserialize_with = "nullable")]
    pub descriptions: Vec<String>,
    /// Free text, such as `Slipcase`.
    #[serde(default, deserialize_with = "nullable")]
    pub text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Identifier {
    /// `Barcode`, `Matrix / Runout`, `Rights Society`, …
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, deserialize_with = "nullable")]
    pub value: String,
    /// Such as `Scanned` or `Printed On OBI`.
    #[serde(default, deserialize_with = "nullable")]
    pub description: String,
}

/// One entry of a tracklist: a track, a heading, or an index track
/// grouping sub-tracks.
#[derive(Debug, Clone, Deserialize)]
pub struct Track {
    /// As printed, such as `1-1`, `CD2-3`, `A1` or `5`; `""` for headings
    /// and often for index tracks.
    #[serde(default, deserialize_with = "nullable")]
    pub position: String,
    /// `track`, `heading` or `index`.
    #[serde(rename = "type_", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, deserialize_with = "nullable")]
    pub title: String,
    /// `m:ss` or `h:mm:ss`, or `""`.
    #[serde(default, deserialize_with = "nullable")]
    pub duration: String,
    /// The track's own credit, only when it isn't the release's.
    #[serde(default, deserialize_with = "nullable")]
    pub artists: Vec<Artist>,
    /// An index track's tracks, or a track's parts.
    #[serde(default, deserialize_with = "nullable")]
    pub sub_tracks: Vec<Track>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Image {
    /// `primary` or `secondary`.
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, deserialize_with = "nullable")]
    pub uri: String,
    #[serde(default, deserialize_with = "nullable")]
    pub uri150: String,
    #[serde(default, deserialize_with = "nullable")]
    pub width: u32,
    #[serde(default, deserialize_with = "nullable")]
    pub height: u32,
}

/// A page of search results (`/database/search`).
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResults {
    pub pagination: Option<Pagination>,
    #[serde(default, deserialize_with = "nullable")]
    pub results: Vec<SearchResult>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Pagination {
    #[serde(default, deserialize_with = "loose_number")]
    pub items: Option<i64>,
    /// How many pages there are.
    #[serde(default, deserialize_with = "loose_number")]
    pub pages: Option<i64>,
}

/// One release in a search, summarised by Discogs.
#[derive(Debug, Clone, Deserialize)]
pub struct SearchResult {
    pub id: i64,
    /// `Artist - Title`, as Discogs combines them.
    #[serde(default, deserialize_with = "nullable")]
    pub title: String,
    #[serde(default, deserialize_with = "nullable")]
    pub country: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub year: Option<i64>,
    /// Each format's name and descriptions, flattened: `CD`, `Album`, ….
    #[serde(default, deserialize_with = "nullable")]
    pub format: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub label: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub catno: String,
    #[serde(default, deserialize_with = "nullable")]
    pub barcode: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub genre: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub style: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub thumb: String,
    #[serde(default, deserialize_with = "nullable")]
    pub uri: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub master_id: Option<i64>,
}

/// An artist, as `/artists/{id}` has it (#698).
#[derive(Debug, Clone, Deserialize)]
pub struct ArtistPage {
    pub id: i64,
    /// With a ` (2)` after it when another artist has the same name.
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub realname: String,
    /// The other names it is credited as.
    #[serde(default, deserialize_with = "nullable")]
    pub namevariations: Vec<String>,
    #[serde(default, deserialize_with = "nullable")]
    pub profile: String,
}

/// A page of an artist's releases (`/artists/{id}/releases`, #715).
#[derive(Debug, Clone, Deserialize)]
pub struct ArtistReleases {
    pub pagination: Option<Pagination>,
    #[serde(default, deserialize_with = "nullable")]
    pub releases: Vec<ArtistRelease>,
}

/// One of an artist's releases, or masters.
#[derive(Debug, Clone, Deserialize)]
pub struct ArtistRelease {
    pub id: i64,
    /// `release` or `master`.
    #[serde(rename = "type", default, deserialize_with = "nullable")]
    pub kind: String,
    /// A master's main release.
    #[serde(default, deserialize_with = "loose_number")]
    pub main_release: Option<i64>,
}

/// Who a token belongs to (`/oauth/identity`).
#[derive(Debug, Clone, Deserialize)]
pub struct Identity {
    pub id: i64,
    pub username: String,
}

/// An account's collection folders (`/users/{username}/collection/folders`).
#[derive(Debug, Clone, Deserialize)]
pub struct Folders {
    #[serde(default, deserialize_with = "nullable")]
    pub folders: Vec<Folder>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Folder {
    pub id: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    #[serde(default, deserialize_with = "nullable")]
    pub count: i64,
}

/// An account's collection fields (`/users/{username}/collection/fields`).
#[derive(Debug, Clone, Deserialize)]
pub struct Fields {
    #[serde(default, deserialize_with = "nullable")]
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Field {
    pub id: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub name: String,
    /// `dropdown` or `textarea`.
    #[serde(default, rename = "type", deserialize_with = "nullable")]
    pub kind: String,
    #[serde(default, deserialize_with = "nullable")]
    pub position: i64,
    #[serde(default, deserialize_with = "nullable")]
    pub public: bool,
    /// A dropdown's.
    #[serde(default)]
    pub options: Option<Vec<String>>,
    /// A textarea's.
    #[serde(default)]
    pub lines: Option<i64>,
}

/// A page of the items in a collection folder
/// (`/users/{username}/collection/folders/{id}/releases`).
#[derive(Debug, Clone, Deserialize)]
pub struct CollectionPage {
    pub pagination: Option<Pagination>,
    #[serde(default, deserialize_with = "nullable")]
    pub releases: Vec<CollectionItem>,
}

/// One item of a collection: one copy of a release that the account has.
#[derive(Debug, Clone, Deserialize)]
pub struct CollectionItem {
    /// The release's id. Required, like `instance_id`; an item without
    /// either is skipped.
    #[serde(default, deserialize_with = "loose_number")]
    pub id: Option<i64>,
    /// The item's own id, unique across Discogs: two copies of a release
    /// are two items.
    #[serde(default, deserialize_with = "loose_number")]
    pub instance_id: Option<i64>,
    /// The folder it is filed in: 1 is "Uncategorized".
    #[serde(default, deserialize_with = "loose_number")]
    pub folder_id: Option<i64>,
    /// When it was added, such as `2017-03-04T05:06:07-08:00`.
    #[serde(default, deserialize_with = "nullable")]
    pub date_added: String,
    /// The release summarised ([`BasicInformation`]), kept as it came.
    #[serde(default)]
    pub basic_information: serde_json::Value,
    /// The item's values for the collection's fields.
    #[serde(default, deserialize_with = "nullable")]
    pub notes: Vec<ItemNote>,
}

/// What adding a release to a collection folder answers: the new item.
#[derive(Debug, Clone, Deserialize)]
pub struct Added {
    /// Required: an answer without one is malformed.
    #[serde(deserialize_with = "loose_number")]
    pub instance_id: Option<i64>,
}

/// A collection item's value for one of the collection's fields.
#[derive(Debug, Clone, Deserialize)]
pub struct ItemNote {
    #[serde(default, deserialize_with = "loose_number")]
    pub field_id: Option<i64>,
    /// A dropdown's option text, or a textarea's text.
    #[serde(default, deserialize_with = "loose_text")]
    pub value: String,
}

/// A release as a collection item summarises it.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct BasicInformation {
    #[serde(default, deserialize_with = "nullable")]
    pub title: String,
    #[serde(default, deserialize_with = "loose_number")]
    pub year: Option<i64>,
    #[serde(default, deserialize_with = "nullable")]
    pub artists: Vec<Artist>,
    #[serde(default, deserialize_with = "nullable")]
    pub labels: Vec<Label>,
    #[serde(default, deserialize_with = "nullable")]
    pub formats: Vec<Format>,
    #[serde(default, deserialize_with = "nullable")]
    pub thumb: String,
}

/// Text Discogs may send as a number, or not at all; anything else is
/// empty.
fn loose_text<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(
        match Option::<serde_json::Value>::deserialize(deserializer)? {
            Some(serde_json::Value::String(text)) => text,
            Some(serde_json::Value::Number(number)) => number.to_string(),
            _ => String::new(),
        },
    )
}
