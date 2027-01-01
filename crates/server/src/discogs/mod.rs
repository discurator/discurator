//! Discogs: searching its releases, looking them up, and the documents
//! Releases are created from and pull fields from.
//!
//! - [`client`] sends the requests: with a personal access token, spaced
//!   out per token to keep to Discogs' 60 a minute, retried on 429, with a
//!   User-Agent naming whoever runs the server. The one [`Discogs`] is in
//!   `AppState`.
//! - [`model`] is Discogs' JSON as it comes, parsed tolerantly.
//! - [`mapping`] turns a release into what a Release would be
//!   ([`crate::pull::Upstream`]); its docs say how each field maps, and how
//!   the tracklist is split into Media.
//! - The types here are what the API answers (`/api/discogs/...`): Discogs'
//!   data in Discurator's words, summarised for picking a release, or whole.
//!
//! Lookups of a release that a Release is linked to (its `discogs_id`)
//! store what was fetched as a [`Snapshot`](crate::snapshots), with the
//! release's number as the external ID.
//!
//! # Tokens
//!
//! Every request carries a token, and Discogs counts each token's requests
//! on its own. Each Collection linked to a Discogs account has that
//! account's token ([`accounts`]): requests for a Collection use its own
//! ([`accounts::token`]), and the rest the signed-in User's
//! ([`accounts::token_for`]).

pub mod accounts;
pub mod client;
pub mod conditions;
pub mod connections;
pub mod countries;
pub mod filter;
pub mod folders;
pub mod import;
pub mod mapping;
pub mod matching;
pub mod model;
pub mod push;
pub mod sync;

use std::collections::HashMap;

use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

pub use client::{
    Consumer, Discogs, Error, Fetched, ItemAddress, RequestToken, SearchQuery, Settings, Token,
};

use crate::{
    error::ApiError,
    releases::PartialDate,
    snapshots::{self, ExternalId},
};

pub(crate) fn non_empty(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// One entry of a Discogs artist credit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsCredit)]
pub struct Credit {
    /// The artist's Discogs ID.
    #[schema(example = 45467)]
    pub artist_id: Option<i64>,
    /// The artist's name, without the ` (2)` Discogs adds to tell artists of
    /// one name apart.
    #[schema(example = "Pink Floyd")]
    pub name: String,
    /// The name as credited here (Discogs' artist name variation), when it
    /// isn't the artist's own.
    #[schema(example = "ピンク・フロイド")]
    pub credited_name: Option<String>,
    /// What follows the name, spaced as Discogs prints it, such as `" & "`
    /// or `", "`; empty after the last.
    #[schema(example = " = ")]
    pub join_phrase: String,
}

/// A label a Discogs release came out on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsLabel)]
pub struct Label {
    /// The label's Discogs ID.
    pub id: Option<i64>,
    /// Without the ` (2)`.
    #[schema(example = "EMI")]
    pub name: String,
    #[schema(example = "TOCP-65562•63")]
    pub catalogue_number: Option<String>,
}

/// One kind of medium a Discogs release has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsFormat)]
pub struct Format {
    /// `CD`, `Vinyl`, `Cassette`, `All Media`, …
    #[schema(example = "CD")]
    pub name: String,
    /// How many of it.
    #[schema(example = 2)]
    pub quantity: Option<i64>,
    /// `Album`, `Reissue`, `Remastered`, …
    pub descriptions: Vec<String>,
    /// Free text, such as `Slipcase`.
    pub text: Option<String>,
}

/// A Discogs release, enough to pick it from a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsReleaseSummary)]
pub struct ReleaseSummary {
    /// Its Discogs ID.
    #[schema(example = 7789130)]
    pub id: i64,
    /// Discogs' `Artist - Title`.
    #[schema(example = "Pink Floyd - The Wall = ザ・ウォール")]
    pub title: String,
    pub year: Option<i64>,
    /// A country or region, by Discogs' name for it.
    #[schema(example = "Japan")]
    pub country: Option<String>,
    /// The formats' names and descriptions: `CD`, `Album`, ….
    pub formats: Vec<String>,
    pub labels: Vec<String>,
    pub catalogue_number: Option<String>,
    pub barcodes: Vec<String>,
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    /// A small cover image, on Discogs' image server.
    pub thumbnail: Option<String>,
    /// The release's master (all its editions), if it has one.
    pub master_id: Option<i64>,
    /// The Discurator Release linked to it, if there is one.
    pub release_id: Option<i64>,
}

/// A page of Discogs releases matching a search, and how many there are.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsSearchResults)]
pub struct SearchResults {
    /// Best match first.
    pub releases: Vec<ReleaseSummary>,
    /// How many releases match in all.
    pub total: i64,
}

/// A Discogs release, whole.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsRelease)]
pub struct Release {
    #[schema(example = 7789130)]
    pub id: i64,
    #[schema(example = "The Wall = ザ・ウォール")]
    pub title: String,
    pub artist_credit: Vec<Credit>,
    /// The credit as printed: each name as credited and its joining phrase.
    #[schema(example = "Pink Floyd = ピンク・フロイド")]
    pub artist: String,
    /// When it came out, at the precision Discogs knows.
    pub date: Option<PartialDate>,
    /// A country or region, by Discogs' name for it.
    #[schema(example = "Japan")]
    pub country: Option<String>,
    /// That country's ISO 3166-1 alpha-2 code (or `XE`, `XW`, …), when it
    /// has one: what a Release created from it gets.
    #[schema(example = "JP")]
    pub country_code: Option<String>,
    pub labels: Vec<Label>,
    pub formats: Vec<Format>,
    pub genres: Vec<String>,
    pub styles: Vec<String>,
    /// Every barcode it lists, as written.
    pub barcodes: Vec<String>,
    pub notes: Option<String>,
    /// Its master (all its editions), if it has one.
    pub master_id: Option<i64>,
    /// Its page on discogs.com.
    pub uri: Option<String>,
    /// The primary image, on Discogs' image server.
    pub image: Option<String>,
    /// `Correct`, `Needs Vote`, `Needs Major Changes`, …
    pub data_quality: Option<String>,
    /// Discogs' tracklist as it is: tracks, headings and index tracks, in
    /// order. How it splits into Media is the pull diff's to show.
    pub tracklist: Vec<Track>,
    /// The Discurator Release linked to it, if there is one.
    pub release_id: Option<i64>,
}

/// One entry of a Discogs tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsTrack)]
pub struct Track {
    /// As printed, such as `1-1`, `CD2-3` or `A1`; empty for headings.
    #[schema(example = "1-1")]
    pub position: String,
    /// `track`, `heading` (a title over the tracks after it) or `index` (a
    /// work whose sub-tracks are its tracks).
    #[schema(example = "track")]
    pub kind: String,
    pub title: String,
    /// As Discogs writes it, `m:ss`.
    #[schema(example = "3:19")]
    pub duration: Option<String>,
    /// In milliseconds.
    #[schema(example = 199_000)]
    pub length_ms: Option<i64>,
    /// The track's own credit, only when it isn't the release's.
    pub artist_credit: Option<Vec<Credit>>,
    /// An index track's tracks, or a track's parts.
    pub sub_tracks: Vec<SubTrack>,
}

/// A track within an index track, or a part of a track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsSubTrack)]
pub struct SubTrack {
    pub position: String,
    pub title: String,
    pub duration: Option<String>,
    pub length_ms: Option<i64>,
}

// --- From Discogs' JSON ---

pub(crate) fn credits(artists: &[model::Artist]) -> Vec<Credit> {
    mapping::credit(artists)
        .into_iter()
        .zip(artists)
        .map(|(credit, artist)| Credit {
            artist_id: artist.id,
            name: credit.artist.name.original().to_owned(),
            credited_name: credit.credited_name.map(|name| name.original().to_owned()),
            join_phrase: credit.join_phrase,
        })
        .collect()
}

/// The credit as printed.
pub(crate) fn printed(credits: &[Credit]) -> String {
    credits
        .iter()
        .map(|credit| {
            format!(
                "{}{}",
                credit.credited_name.as_deref().unwrap_or(&credit.name),
                credit.join_phrase
            )
        })
        .collect()
}

impl From<&model::SearchResult> for ReleaseSummary {
    fn from(result: &model::SearchResult) -> Self {
        let strings = |values: &[String]| values.iter().filter_map(|v| non_empty(v)).collect();
        Self {
            id: result.id,
            title: result.title.trim().to_owned(),
            year: result.year,
            country: non_empty(&result.country),
            formats: strings(&result.format),
            labels: strings(&result.label),
            catalogue_number: non_empty(&result.catno),
            barcodes: strings(&result.barcode),
            genres: strings(&result.genre),
            styles: strings(&result.style),
            thumbnail: non_empty(&result.thumb),
            master_id: result.master_id,
            release_id: None,
        }
    }
}

impl From<&model::Release> for Release {
    fn from(release: &model::Release) -> Self {
        let upstream = mapping::upstream(release, None);
        let artist_credit = credits(&release.artists);
        let image = release
            .images
            .iter()
            .find(|image| image.kind == "primary")
            .or(release.images.first())
            .and_then(|image| non_empty(&image.uri));
        Self {
            id: release.id,
            title: release.title.trim().to_owned(),
            artist: printed(&artist_credit),
            artist_credit,
            date: upstream.date,
            country: non_empty(&release.country),
            country_code: upstream.country,
            labels: release
                .labels
                .iter()
                .map(|label| Label {
                    id: label.id,
                    name: mapping::strip_number(&label.name).to_owned(),
                    catalogue_number: non_empty(&label.catno),
                })
                .collect(),
            formats: release
                .formats
                .iter()
                .map(|format| Format {
                    name: format.name.trim().to_owned(),
                    quantity: format.qty,
                    descriptions: format.descriptions.clone(),
                    text: non_empty(&format.text),
                })
                .collect(),
            genres: release.genres.clone(),
            styles: release.styles.clone(),
            barcodes: release
                .identifiers
                .iter()
                .filter(|identifier| identifier.kind == "Barcode")
                .filter_map(|identifier| non_empty(&identifier.value))
                .collect(),
            notes: non_empty(&release.notes),
            master_id: release.master_id,
            uri: non_empty(&release.uri),
            image,
            data_quality: non_empty(&release.data_quality),
            tracklist: release
                .tracklist
                .iter()
                .map(|track| Track {
                    position: track.position.trim().to_owned(),
                    kind: track.kind.clone(),
                    title: track.title.trim().to_owned(),
                    duration: non_empty(&track.duration),
                    length_ms: mapping::duration(&track.duration),
                    artist_credit: (!track.artists.is_empty()).then(|| credits(&track.artists)),
                    sub_tracks: track
                        .sub_tracks
                        .iter()
                        .map(|sub_track| SubTrack {
                            position: sub_track.position.trim().to_owned(),
                            title: sub_track.title.trim().to_owned(),
                            duration: non_empty(&sub_track.duration),
                            length_ms: mapping::duration(&sub_track.duration),
                        })
                        .collect(),
                })
                .collect(),
            release_id: None,
        }
    }
}

// --- Releases and snapshots ---

/// The Releases linked to these Discogs releases, by Discogs ID.
pub async fn linked(db: &PgPool, ids: &[i64]) -> sqlx::Result<HashMap<i64, i64>> {
    let rows = sqlx::query!(
        r#"
        SELECT id, discogs_id AS "discogs_id!"
        FROM releases
        WHERE discogs_id = ANY($1)
        "#,
        ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.discogs_id, row.id))
        .collect())
}

/// Fetch the Discogs release the Release is linked to and keep it as the
/// Release's snapshot. Returns the release as fetched.
///
/// `NotFound` when there is no such Release; `Conflict` when it isn't
/// linked to a Discogs release, or Discogs no longer has the one it is.
pub async fn refresh(
    db: &PgPool,
    client: &Discogs,
    token: &Token,
    release_id: i64,
) -> Result<Fetched<model::Release>, ApiError> {
    let linked = sqlx::query_scalar!("SELECT discogs_id FROM releases WHERE id = $1", release_id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let Some(discogs_id) = linked else {
        return Err(ApiError::Conflict(
            "the Release isn't linked to a Discogs release".to_owned(),
        ));
    };
    let fetched = match client.release(token, discogs_id).await {
        Err(Error::NotFound) => {
            return Err(ApiError::Conflict(format!(
                "Discogs has no release {discogs_id} any more"
            )));
        }
        result => result?,
    };
    keep(db, release_id, discogs_id, &fetched.raw).await?;
    if let Some((master_id, master)) = fetch_master(client, token, &fetched.parsed).await {
        snapshots::store_discogs_master(db, release_id, master_id, &master.raw).await?;
    }
    Ok(fetched)
}

/// The master of `release`, when it has one (#860), for a related snapshot
/// beside the release's: its year is the Original date. Fetched whenever
/// its release is, since masters rarely change. One more request through
/// `client`'s limiter, in its lane. `None` too when Discogs doesn't answer:
/// the release is kept without it, with a warning in the log, and the next
/// fetch tries again.
pub async fn fetch_master(
    client: &Discogs,
    token: &Token,
    release: &model::Release,
) -> Option<(i64, Fetched<model::Master>)> {
    let master_id = release.master_id.filter(|id| *id > 0)?;
    match client.master(token, master_id).await {
        Ok(master) => Some((master_id, master)),
        Err(error) => {
            tracing::warn!(master_id, %error, "Discogs' master wasn't fetched");
            None
        }
    }
}

/// Store a Discogs release's JSON as a snapshot of the Release. `NotFound`
/// when the Release was deleted meanwhile.
pub async fn keep(
    db: &PgPool,
    release_id: i64,
    discogs_id: i64,
    raw: &serde_json::Value,
) -> Result<i64, ApiError> {
    snapshots::store(db, release_id, &ExternalId::Discogs(discogs_id), raw)
        .await?
        .ok_or(ApiError::NotFound)
}
