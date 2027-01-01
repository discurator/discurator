//! MusicBrainz: searching its releases, looking them up, and looking up
//! disc IDs.
//!
//! - [`client`] sends the requests: one per second for the whole process
//!   ([`RateLimiter`](crate::limiter::RateLimiter)), retried while MusicBrainz is busy, with the User-Agent
//!   it asks for. The one [`MusicBrainz`] is in `AppState`.
//! - [`model`] is MusicBrainz's JSON as it comes, parsed tolerantly.
//! - The types here are what the API answers (`/api/musicbrainz/...`):
//!   MusicBrainz's data in Discurator's words, summarised for picking a
//!   release, or whole for filling one.
//!
//! Lookups of a release that a Release is linked to (its `musicbrainz_id`)
//! store what was fetched as a [`Snapshot`](crate::snapshots), so later
//! changes upstream can be shown.
//!
//! # Filling a Release
//!
//! [`mapping`] maps a release, with its pseudo-releases, to a
//! [`pull::Upstream`](crate::pull::Upstream), as Discogs' mapping does
//! ([`crate::discogs::mapping`]); the pull module finds or creates the
//! Artists (by MusicBrainz ID) and does the rest: creating a Release, the
//! diff and pulling. Its module docs say how each field maps.
//! [`languages`] makes the Variants' tags.

pub mod aliases;
pub mod client;
pub mod languages;
pub mod mapping;
pub mod model;

use std::collections::HashMap;

use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

pub use client::{Error, Fetched, MusicBrainz, SearchQuery, Settings};

use crate::{
    error::ApiError,
    releases::PartialDate,
    snapshots::{self, ExternalId, Source},
};

/// `Some` unless it is empty.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

/// How MusicBrainz relates a release to the pseudo-release that translates
/// or transliterates its tracklist.
const TRANSLATION: &str = "transl-tracklisting";

/// One entry of a MusicBrainz artist credit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzCredit)]
pub struct Credit {
    /// The artist's MusicBrainz ID.
    pub artist_id: Option<Uuid>,
    /// The artist's own name.
    #[schema(example = "宇多田ヒカル")]
    pub name: Option<String>,
    #[schema(example = "Utada, Hikaru")]
    pub sort_name: Option<String>,
    /// What tells it apart from artists of the same name.
    pub disambiguation: Option<String>,
    /// The name as credited here, when it isn't the artist's own.
    pub credited_name: Option<String>,
    /// What follows the name, such as `" feat. "`.
    pub join_phrase: Option<String>,
    /// The artist's other names, such as in other scripts. Lookups only.
    pub aliases: Vec<Alias>,
}

/// Another name a MusicBrainz artist goes by.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzAlias)]
pub struct Alias {
    #[schema(example = "Hikaru Utada")]
    pub name: String,
    pub sort_name: Option<String>,
    /// The locale it is the name in, such as `ja`, `en` or `en_PH`.
    #[schema(example = "en")]
    pub locale: Option<String>,
    /// `Artist name`, `Legal name`, `Search hint`, …
    #[schema(example = "Artist name")]
    pub kind: Option<String>,
    /// Whether it is the name for its locale.
    pub primary: bool,
}

/// A label a MusicBrainz release came out on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzLabel)]
pub struct Label {
    /// The label's MusicBrainz ID.
    pub id: Option<Uuid>,
    #[schema(example = "EASTWORLD")]
    pub name: Option<String>,
    #[schema(example = "TOCT-27027")]
    pub catalogue_number: Option<String>,
}

/// The release group (the album, across its editions) a release is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzReleaseGroup)]
pub struct ReleaseGroup {
    pub id: Uuid,
    pub title: Option<String>,
    /// `Album`, `Single`, `EP`, …
    #[schema(example = "Album")]
    pub primary_type: Option<String>,
    /// `Compilation`, `Live`, `Soundtrack`, …
    pub secondary_types: Vec<String>,
}

/// A genre or tag, and how many people voted for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzTag)]
pub struct Tag {
    #[schema(example = "j-pop")]
    pub name: String,
    pub votes: i64,
}

/// A medium in a summary: no tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzMediumSummary)]
pub struct MediumSummary {
    pub position: Option<i64>,
    /// `CD`, `Enhanced CD`, `12" Vinyl`, …
    #[schema(example = "CD")]
    pub format: Option<String>,
    pub title: Option<String>,
    pub track_count: Option<i64>,
}

/// A MusicBrainz release, enough to pick it from a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzReleaseSummary)]
pub struct ReleaseSummary {
    /// Its MusicBrainz ID.
    pub id: Uuid,
    #[schema(example = "Utada Hikaru SINGLE COLLECTION VOL.2")]
    pub title: String,
    /// What tells it apart from releases of the same name.
    pub disambiguation: Option<String>,
    pub artist_credit: Vec<Credit>,
    /// The credit as printed: each name and its join phrase.
    #[schema(example = "宇多田ヒカル")]
    pub artist: String,
    /// `Official`, `Promotion`, `Bootleg`, `Pseudo-Release`, …
    pub status: Option<String>,
    pub date: Option<PartialDate>,
    /// An ISO 3166-1 alpha-2 code, or MusicBrainz's `XW` (worldwide), `XE`
    /// (Europe), ….
    #[schema(example = "JP")]
    pub country: Option<String>,
    pub barcode: Option<String>,
    /// The language of its titles, ISO 639-3.
    #[schema(example = "jpn")]
    pub language: Option<String>,
    /// The script of its titles, ISO 15924.
    #[schema(example = "Jpan")]
    pub script: Option<String>,
    pub labels: Vec<Label>,
    pub release_group: Option<ReleaseGroup>,
    pub media: Vec<MediumSummary>,
    /// Search results only: how well it matched, 0 to 100.
    pub score: Option<i64>,
    /// The Discurator Release linked to it, if there is one.
    pub release_id: Option<i64>,
}

/// A MusicBrainz release with its tracklist, everything a Release can be
/// filled from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzRelease)]
pub struct Release {
    pub id: Uuid,
    pub title: String,
    pub disambiguation: Option<String>,
    /// With each artist's aliases.
    pub artist_credit: Vec<Credit>,
    /// The credit as printed: each name and its join phrase.
    pub artist: String,
    pub status: Option<String>,
    pub packaging: Option<String>,
    pub date: Option<PartialDate>,
    pub country: Option<String>,
    pub barcode: Option<String>,
    /// ISO 639-3.
    pub language: Option<String>,
    /// ISO 15924.
    pub script: Option<String>,
    pub labels: Vec<Label>,
    pub release_group: Option<ReleaseGroup>,
    /// The release's genres, or its release group's when it has none; most
    /// votes first.
    pub genres: Vec<Tag>,
    /// Likewise its tags.
    pub tags: Vec<Tag>,
    /// In position order.
    pub media: Vec<Medium>,
    /// The pseudo-releases that translate or transliterate its tracklist:
    /// where Variants of its titles come from.
    pub pseudo_releases: Vec<RelatedRelease>,
    /// When it is itself a pseudo-release, the release it translates or
    /// transliterates.
    pub pseudo_release_of: Option<RelatedRelease>,
    /// The Discurator Release linked to it, if there is one.
    pub release_id: Option<i64>,
}

/// A medium of a MusicBrainz release, with its tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzMedium)]
pub struct Medium {
    pub position: Option<i64>,
    pub format: Option<String>,
    pub title: Option<String>,
    /// Every disc ID submitted for it: pressings differ, so there may be
    /// several. A Medium keeps them all.
    #[schema(example = json!(["b..efRQcGdhnfjsDJvyX.tRAtdA-"]))]
    pub disc_ids: Vec<String>,
    /// In position order.
    pub tracks: Vec<Track>,
}

/// A track of a MusicBrainz medium.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzTrack)]
pub struct Track {
    /// The track's MusicBrainz ID.
    pub id: Option<Uuid>,
    /// The recording's MusicBrainz ID.
    pub recording_id: Option<Uuid>,
    pub position: Option<i64>,
    /// As printed, such as `"7"` or `"A1"`.
    pub number: Option<String>,
    pub title: String,
    /// In milliseconds.
    pub length_ms: Option<i64>,
    /// The track's own credit, only when it isn't the release's.
    pub artist_credit: Option<Vec<Credit>>,
    /// That credit as printed.
    pub artist: Option<String>,
}

/// A release at the other end of a pseudo-release relationship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = MusicBrainzRelatedRelease)]
pub struct RelatedRelease {
    pub id: Uuid,
    #[schema(example = "Single Collection, Volume 2")]
    pub title: Option<String>,
    /// ISO 639-3.
    #[schema(example = "jpn")]
    pub language: Option<String>,
    /// ISO 15924.
    #[schema(example = "Latn")]
    pub script: Option<String>,
}

/// A page of MusicBrainz releases matching a search, and how many there
/// are.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MusicBrainzSearchResults)]
pub struct SearchResults {
    /// Best match first.
    pub releases: Vec<ReleaseSummary>,
    /// How many releases match in all.
    pub total: i64,
}

/// What a disc ID matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscIdMatchedBy)]
pub enum MatchedBy {
    /// MusicBrainz knows the disc ID: these releases have a medium with it.
    DiscId,
    /// MusicBrainz doesn't know the disc ID, but these releases have a
    /// medium with a similar table of contents.
    Toc,
}

/// The MusicBrainz releases a disc may be.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MusicBrainzDiscIdResults)]
pub struct DiscIdResults {
    #[schema(example = "Np79JDZLQ0Phu_eAfZlSdd6jWNo-")]
    pub disc_id: String,
    /// How they were found; `null` when nothing matched.
    pub matched_by: Option<MatchedBy>,
    pub matches: Vec<DiscIdMatch>,
}

/// A MusicBrainz release a disc may be, and which of its media.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = MusicBrainzDiscIdMatch)]
pub struct DiscIdMatch {
    pub release: ReleaseSummary,
    /// The positions of its media that have the disc ID: usually one.
    /// Empty when matched by table of contents.
    pub medium_positions: Vec<i64>,
    /// Releases here, not linked to this release, that may be it, with a
    /// Copy the signed-in User may edit: strongest evidence first, at most
    /// ten (#432). Never linked by themselves: editions differ, so a User
    /// picks.
    pub suggestions: Vec<crate::disc_suggestions::Suggestion>,
}

// --- From MusicBrainz's JSON ---

fn credits(entries: &[model::Credit]) -> Vec<Credit> {
    entries
        .iter()
        .map(|entry| {
            let artist = entry.artist.as_ref();
            let name = artist.and_then(|artist| non_empty(artist.name.clone()));
            let credited = non_empty(entry.name.clone());
            Credit {
                artist_id: artist.map(|artist| artist.id),
                credited_name: credited.filter(|credited| Some(credited) != name.as_ref()),
                name,
                sort_name: artist.and_then(|artist| non_empty(artist.sort_name.clone())),
                disambiguation: artist.and_then(|artist| non_empty(artist.disambiguation.clone())),
                join_phrase: non_empty(entry.joinphrase.clone()),
                aliases: artist
                    .map(|artist| {
                        artist
                            .aliases
                            .iter()
                            .filter_map(|alias| {
                                Some(Alias {
                                    name: non_empty(alias.name.clone())?,
                                    sort_name: non_empty(alias.sort_name.clone()),
                                    locale: non_empty(alias.locale.clone()),
                                    kind: non_empty(alias.kind.clone()),
                                    primary: alias.primary.unwrap_or(false),
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            }
        })
        .collect()
}

/// The credit as printed: each name as credited, then its join phrase.
fn printed(entries: &[model::Credit]) -> String {
    entries
        .iter()
        .map(|entry| {
            let name = entry
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
                .or_else(|| entry.artist.as_ref()?.name.as_deref())
                .unwrap_or_default();
            format!("{name}{}", entry.joinphrase.as_deref().unwrap_or_default())
        })
        .collect()
}

/// Whether two credits name the same artists, the same way.
fn same_credit(a: &[model::Credit], b: &[model::Credit]) -> bool {
    let key = |entry: &model::Credit| {
        (
            entry.artist.as_ref().map(|artist| artist.id),
            entry.name.clone(),
            entry.joinphrase.clone().unwrap_or_default(),
        )
    };
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| key(a) == key(b))
}

fn labels(info: &[model::LabelInfo]) -> Vec<Label> {
    info.iter()
        .map(|info| Label {
            id: info.label.as_ref().map(|label| label.id),
            name: info
                .label
                .as_ref()
                .and_then(|label| non_empty(label.name.clone())),
            catalogue_number: non_empty(info.catalog_number.clone()),
        })
        .collect()
}

fn release_group(group: &Option<model::ReleaseGroup>) -> Option<ReleaseGroup> {
    group.as_ref().map(|group| ReleaseGroup {
        id: group.id,
        title: non_empty(group.title.clone()),
        primary_type: non_empty(group.primary_type.clone()),
        secondary_types: group.secondary_types.clone(),
    })
}

/// `own`, or `fallback` when it is empty; most votes first.
fn tags(own: &[model::Tag], fallback: &[model::Tag]) -> Vec<Tag> {
    let source = if own.is_empty() { fallback } else { own };
    let mut tags: Vec<Tag> = source
        .iter()
        .filter_map(|tag| {
            Some(Tag {
                name: non_empty(tag.name.clone())?,
                votes: tag.count.unwrap_or(0),
            })
        })
        .collect();
    tags.sort_by(|a, b| b.votes.cmp(&a.votes).then_with(|| a.name.cmp(&b.name)));
    tags
}

fn date(date: &Option<String>) -> Option<PartialDate> {
    PartialDate::parse(date.as_deref()?).ok()
}

fn text_representation(
    representation: &Option<model::TextRepresentation>,
) -> (Option<String>, Option<String>) {
    match representation {
        Some(representation) => (
            non_empty(representation.language.clone()),
            non_empty(representation.script.clone()),
        ),
        None => (None, None),
    }
}

fn related(release: &model::RelatedRelease) -> RelatedRelease {
    let (language, script) = text_representation(&release.text_representation);
    RelatedRelease {
        id: release.id,
        title: non_empty(release.title.clone()),
        language,
        script,
    }
}

/// The pseudo-release relationships in `direction`.
fn translations<'a>(
    release: &'a model::Release,
    direction: &'a str,
) -> impl Iterator<Item = &'a model::RelatedRelease> {
    release.relations.iter().filter_map(move |relation| {
        (relation.kind.as_deref() == Some(TRANSLATION)
            && relation.direction.as_deref() == Some(direction))
        .then_some(relation.release.as_ref())
        .flatten()
    })
}

impl From<&model::Release> for ReleaseSummary {
    fn from(release: &model::Release) -> Self {
        let (language, script) = text_representation(&release.text_representation);
        Self {
            id: release.id,
            title: release.title.clone().unwrap_or_default(),
            disambiguation: non_empty(release.disambiguation.clone()),
            artist_credit: credits(&release.artist_credit),
            artist: printed(&release.artist_credit),
            status: non_empty(release.status.clone()),
            date: date(&release.date),
            country: non_empty(release.country.clone()),
            barcode: non_empty(release.barcode.clone()),
            language,
            script,
            labels: labels(&release.label_info),
            release_group: release_group(&release.release_group),
            media: release
                .media
                .iter()
                .map(|medium| MediumSummary {
                    position: medium.position,
                    format: non_empty(medium.format.clone()),
                    title: non_empty(medium.title.clone()),
                    track_count: medium.track_count.or_else(|| {
                        (!medium.tracks.is_empty()).then_some(medium.tracks.len() as i64)
                    }),
                })
                .collect(),
            score: release.score,
            release_id: None,
        }
    }
}

impl From<&model::Release> for Release {
    fn from(release: &model::Release) -> Self {
        let (language, script) = text_representation(&release.text_representation);
        let group = release.release_group.as_ref();
        let no_tags = Vec::new();
        let mut media: Vec<Medium> = release
            .media
            .iter()
            .map(|medium| {
                let mut tracks: Vec<Track> = medium
                    .tracks
                    .iter()
                    .map(|track| {
                        let recording = track.recording.as_ref();
                        let own = !track.artist_credit.is_empty()
                            && !same_credit(&track.artist_credit, &release.artist_credit);
                        Track {
                            id: track.id,
                            recording_id: recording.map(|recording| recording.id),
                            position: track.position,
                            number: non_empty(track.number.clone()),
                            title: non_empty(track.title.clone())
                                .or_else(|| recording.and_then(|r| non_empty(r.title.clone())))
                                .unwrap_or_default(),
                            length_ms: track
                                .length
                                .or_else(|| recording.and_then(|recording| recording.length)),
                            artist_credit: own.then(|| credits(&track.artist_credit)),
                            artist: own.then(|| printed(&track.artist_credit)),
                        }
                    })
                    .collect();
                tracks.sort_by_key(|track| track.position);
                Medium {
                    position: medium.position,
                    format: non_empty(medium.format.clone()),
                    title: non_empty(medium.title.clone()),
                    disc_ids: medium.discs.iter().map(|disc| disc.id.clone()).collect(),
                    tracks,
                }
            })
            .collect();
        media.sort_by_key(|medium| medium.position);
        Self {
            id: release.id,
            title: release.title.clone().unwrap_or_default(),
            disambiguation: non_empty(release.disambiguation.clone()),
            artist_credit: credits(&release.artist_credit),
            artist: printed(&release.artist_credit),
            status: non_empty(release.status.clone()),
            packaging: non_empty(release.packaging.clone()),
            date: date(&release.date),
            country: non_empty(release.country.clone()),
            barcode: non_empty(release.barcode.clone()),
            language,
            script,
            labels: labels(&release.label_info),
            release_group: release_group(&release.release_group),
            genres: tags(
                &release.genres,
                group.map_or(&no_tags, |group| &group.genres),
            ),
            tags: tags(&release.tags, group.map_or(&no_tags, |group| &group.tags)),
            media,
            pseudo_releases: translations(release, "forward").map(related).collect(),
            pseudo_release_of: translations(release, "backward").next().map(related),
            release_id: None,
        }
    }
}

impl DiscIdResults {
    /// What MusicBrainz answered for `disc_id`.
    pub fn new(disc_id: &str, results: &model::DiscIdResults) -> Self {
        let matched_by = match (&results.id, results.releases.is_empty()) {
            (_, true) => None,
            (Some(_), false) => Some(MatchedBy::DiscId),
            (None, false) => Some(MatchedBy::Toc),
        };
        let matches = results
            .releases
            .iter()
            .map(|release| DiscIdMatch {
                release: release.into(),
                medium_positions: release
                    .media
                    .iter()
                    .filter(|medium| medium.discs.iter().any(|disc| disc.id == disc_id))
                    .filter_map(|medium| medium.position)
                    .collect(),
                suggestions: Vec::new(),
            })
            .collect();
        Self {
            disc_id: disc_id.to_owned(),
            matched_by,
            matches,
        }
    }

    /// Nothing matched.
    pub fn none(disc_id: &str) -> Self {
        Self {
            disc_id: disc_id.to_owned(),
            matched_by: None,
            matches: Vec::new(),
        }
    }
}

/// Fill in `release_id` from `linked` (MusicBrainz ID to Release id).
pub fn link<'a>(
    summaries: impl IntoIterator<Item = &'a mut ReleaseSummary>,
    linked: &HashMap<Uuid, i64>,
) {
    for summary in summaries {
        summary.release_id = linked.get(&summary.id).copied();
    }
}

// --- Releases and snapshots ---

/// The Releases linked to these MusicBrainz releases, by MusicBrainz ID.
pub async fn linked(db: &PgPool, ids: &[Uuid]) -> sqlx::Result<HashMap<Uuid, i64>> {
    let rows = sqlx::query!(
        r#"
        SELECT id, musicbrainz_id AS "musicbrainz_id!"
        FROM releases
        WHERE musicbrainz_id = ANY($1)
        "#,
        ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.musicbrainz_id, row.id))
        .collect())
}

/// The MusicBrainz IDs of the pseudo-releases translating `release`'s
/// tracklist, where its Variants come from, each once, in its order.
pub fn pseudo_release_ids(release: &model::Release) -> Vec<Uuid> {
    let mut ids: Vec<Uuid> = Vec::new();
    for related in translations(release, "forward") {
        if !ids.contains(&related.id) {
            ids.push(related.id);
        }
    }
    ids
}

/// The release `release` translates or transliterates, when it is itself a
/// pseudo-release.
pub fn pseudo_release_of(release: &model::Release) -> Option<Uuid> {
    translations(release, "backward")
        .next()
        .map(|related| related.id)
}

/// Fetch each pseudo-release translating `release`'s tracklist, with the ID
/// `release` knows it by. One that MusicBrainz no longer has is left out,
/// with a warning for people.
pub async fn fetch_pseudo_releases(
    client: &MusicBrainz,
    release: &model::Release,
) -> Result<(Vec<(Uuid, Fetched<model::Release>)>, Vec<String>), ApiError> {
    let mut fetched = Vec::new();
    let mut warnings = Vec::new();
    for id in pseudo_release_ids(release) {
        match client.release(id).await {
            Ok(pseudo_release) => fetched.push((id, pseudo_release)),
            Err(Error::NotFound) => {
                tracing::warn!(release = %release.id, pseudo_release = %id, "MusicBrainz has no such pseudo-release");
                warnings.push(format!(
                    "MusicBrainz has no pseudo-release {id} any more, so its Variants are missing"
                ));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok((fetched, warnings))
}

/// The Variants the aliases of the MusicBrainz artist `artist` is linked to
/// offer it ([`aliases`]), from a fresh lookup. `Conflict` when it isn't
/// linked to one, or MusicBrainz no longer has it.
pub async fn artist_variant_offers(
    db: &PgPool,
    client: &MusicBrainz,
    artist: &crate::artists::Artist,
) -> Result<aliases::ArtistVariantOffers, ApiError> {
    let Some(musicbrainz_id) = artist.musicbrainz_id else {
        return Err(ApiError::Conflict(
            "the Artist isn't linked to a MusicBrainz artist".to_owned(),
        ));
    };
    let (raw, found) = match client.artist_document(musicbrainz_id).await {
        Err(Error::NotFound) => {
            return Err(ApiError::Conflict(format!(
                "MusicBrainz has no artist {musicbrainz_id} any more"
            )));
        }
        result => result?,
    };
    // Looked up, so kept as the Artist's Snapshot (#867).
    crate::artist_snapshots::store(
        db,
        artist.id,
        Source::MusicBrainz,
        &musicbrainz_id.hyphenated().to_string(),
        &raw,
    )
    .await?;
    Ok(aliases::offers(artist, musicbrainz_id, &found))
}

/// Fetch the MusicBrainz release the Release is linked to, and each
/// pseudo-release translating its tracklist, and keep them as the
/// Release's snapshots. Returns the release as fetched.
///
/// `NotFound` when there is no such Release; `Conflict` when it isn't
/// linked to a MusicBrainz release, or MusicBrainz no longer has the one it
/// is linked to. A pseudo-release MusicBrainz no longer has is skipped.
pub async fn refresh(
    db: &PgPool,
    client: &MusicBrainz,
    release_id: i64,
) -> Result<Fetched<model::Release>, ApiError> {
    let linked = sqlx::query_scalar!(
        "SELECT musicbrainz_id FROM releases WHERE id = $1",
        release_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let Some(musicbrainz_id) = linked else {
        return Err(ApiError::Conflict(
            "the Release isn't linked to a MusicBrainz release".to_owned(),
        ));
    };
    let fetched = match client.release(musicbrainz_id).await {
        Err(Error::NotFound) => {
            return Err(ApiError::Conflict(format!(
                "MusicBrainz has no release {musicbrainz_id} any more"
            )));
        }
        result => result?,
    };
    keep(db, release_id, &musicbrainz_id, &fetched.raw).await?;
    let (pseudo_releases, _) = fetch_pseudo_releases(client, &fetched.parsed).await?;
    for (id, pseudo_release) in pseudo_releases {
        keep(db, release_id, &id, &pseudo_release.raw).await?;
    }
    Ok(fetched)
}

/// Store a MusicBrainz release's JSON as a snapshot of the Release.
/// `NotFound` when the Release was deleted meanwhile.
pub async fn keep(
    db: &PgPool,
    release_id: i64,
    musicbrainz_id: &Uuid,
    raw: &serde_json::Value,
) -> Result<i64, ApiError> {
    snapshots::store(
        db,
        release_id,
        &ExternalId::MusicBrainz(*musicbrainz_id),
        raw,
    )
    .await?
    .ok_or(ApiError::NotFound)
}

/// A table of contents in MusicBrainz's form, `first last lead-out
/// offset…` (in sectors, each track's offset): checked, and normalised to
/// spaces. `+`s, as MusicBrainz writes it in URLs, separate as well.
pub fn parse_toc(input: &str) -> Result<String, String> {
    let malformed = || {
        "toc is MusicBrainz's `first last lead-out offset…`: the first and last track \
         numbers, the lead-out's offset, then each track's offset, in sectors"
            .to_owned()
    };
    let numbers: Vec<u32> = input
        .split(|c: char| c == '+' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .map(|part| part.parse().map_err(|_| malformed()))
        .collect::<Result<_, _>>()?;
    let [first, last, lead_out, offsets @ ..] = numbers.as_slice() else {
        return Err(malformed());
    };
    let well_formed = (1..=99).contains(first)
        && (first..=&99).contains(&last)
        && offsets.len() == (last - first + 1) as usize
        && offsets.windows(2).all(|pair| pair[0] < pair[1])
        && offsets.last().is_some_and(|offset| offset < lead_out);
    if !well_formed {
        return Err(malformed());
    }
    Ok(numbers
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_of_contents_are_checked() {
        assert_eq!(
            parse_toc("1+3+5000+150+1000+2000").as_deref(),
            Ok("1 3 5000 150 1000 2000")
        );
        assert_eq!(parse_toc(" 1 1 500 150 ").as_deref(), Ok("1 1 500 150"));
        for bad in [
            "",
            "1+3+5000+150+1000", // a track short
            "1+2+5000+1000+150", // out of order
            "1+2+1000+150+2000", // past the lead-out
            "0+1+500+150",       // no track 0
            "1+2+5000+150+x",
            "2+1+5000+150",
        ] {
            assert!(parse_toc(bad).is_err(), "{bad:?}");
        }
    }
}
