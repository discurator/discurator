//! Pulling fields: copying what a source says about a Release into the
//! Release, a field at a time or all at once.
//!
//! A Release's fields are its own (see [`crate::releases`]): nothing
//! overwrites them by itself. Pulling is the one way a source's value gets
//! in, when someone asks: a whole Release when it is created from a source
//! ([`create`]), or chosen [`Field`]s of an existing one ([`apply`]). What
//! is pulled always comes from a [`Snapshot`], so it is exactly what was
//! shown, and each pull is recorded (`release_pulls`: the field, the
//! snapshot, when). The [`diff`] then shows, per field, the Release's value,
//! the source's, whether they differ, and whether the source changed the
//! field since it was last pulled from it.
//!
//! This module doesn't know any source. Each one maps its document to an
//! [`Upstream`]: the Release as the source would have it, in Discurator's
//! terms, but with its Artists still the source's ([`UpstreamArtist`]).
//! Discogs' mapping is [`crate::discogs::mapping`], MusicBrainz's
//! [`crate::musicbrainz::mapping`]. [`upstream`] picks the mapping for a
//! snapshot's source.
//!
//! A source may need more than the one document: MusicBrainz keeps the
//! Variants of a release's titles in its pseudo-releases, each a release of
//! its own with its own snapshot. Those are the snapshot's *related*
//! snapshots ([`related`]): the newest of each pseudo-release the snapshot
//! names. A pull records them for the fields that read them
//! ([`Field::reads_related`]), so "changed upstream" compares them too.
//!
//! # How each field is pulled
//!
//! - **Title**: the source's title becomes the Original; the Variants stay.
//! - **Title Variants**: the source's Variants of the title are set, each
//!   replacing the Release's of the same tag; the Release's other Variants
//!   stay, since they may be its own (a translation someone added), and
//!   the Original stays.
//! - **Artist credit**: each of the source's artists is the Artist linked to
//!   it (by `discogs_id` or `musicbrainz_id`), or a new Artist made from it.
//!   A credited name that is the Artist's own is none. An Artist that
//!   exists already is left as it is. Before making one, the pull asks
//!   MusicBrainz which artist the source's ID is in the other source
//!   ([`other_links`], #399): an Artist with that ID is used, and given the
//!   ID it lacked, and a new Artist gets both IDs.
//! - **Date, label, catalogue number, barcode, country, genre, release
//!   type, packaging, comes with, release status, original date**: replaced,
//!   `null` included: a source that doesn't know a field clears it. The
//!   label and the catalogue number are the main label's (the first of the
//!   Release's Labels and of the source's): pulling one replaces that side
//!   of the first entry and keeps the Release's other Labels.
//!   Likewise the genre is the first of the Genres.
//! - **Labels**: the source's whole list replaces the Release's (#857).
//! - **Genres**: likewise (#858).
//! - **Tracklist**: Media and Tracks are matched by position. The Medium at
//!   position n keeps its id (so its Discs stay), its disc IDs with the
//!   source's added, and its title unless the source has one; the Track at
//!   position m on it keeps its id and Variants, and takes the source's
//!   number, title (as the Original), length and credit. Media and Tracks
//!   the source has beyond the Release's are new; the Release's beyond the
//!   source's are deleted, which is a 409 for a Medium that Copies have
//!   Discs of. So a source that inserted a track shifts every later Track's
//!   id by one. A Medium the tracklist adds takes the source's Format.
//! - **Formats**: each Medium takes the Format of the source's medium at its
//!   position; one the source has no medium for keeps its own.
//! - **Tracklist Variants**: the Variants of each Medium's and Track's title,
//!   set like the title's. Media are matched by position. Tracks are
//!   matched by what they are ([`matching`]): in place with the same title,
//!   by a title only one Track on each side has, or in place with about the
//!   same length, so a Release whose tracklist isn't the source's (another
//!   order, a bonus track) still gets each Variant on the right Track. Media
//!   and Tracks that match nothing are left alone, and the diff's warnings
//!   name them, as is a Medium title the Release doesn't have. Pulled with
//!   the tracklist (as `"all"` does), they apply to the tracklist as pulled,
//!   which lines up.

pub mod combined;
mod matching;

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, de};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    artist_credits::{ArtistCredit, ArtistCreditEntryInput, ArtistCreditInput},
    artists::{self, Artist, ArtistInput},
    auth::User,
    discogs,
    error::ApiError,
    formats::Format,
    history, musicbrainz,
    packaging::{Packaging, Part, ReleaseStatus},
    release_types::ReleaseType,
    releases::{
        self, MediumInput, PartialDate, Release, ReleaseInput, ReleaseLabel, TrackInput,
        TrackMusicBrainzIds,
    },
    snapshots::{self, Document, ExternalId, Snapshot, SnapshotInfo, Source},
    text::Text,
};

/// What a title is when a source has none: the Text can't be empty.
pub const UNTITLED: &str = "[untitled]";

/// A field of a Release that can be pulled from a source.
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
#[sqlx(type_name = "release_field", rename_all = "snake_case")]
#[schema(as = ReleaseField)]
pub enum Field {
    /// The title's Original.
    Title,
    /// The title's Variants, and those of the names the Release's Artist
    /// credit has as credited.
    TitleVariants,
    ArtistCredit,
    Date,
    /// The main label's label: the first entry's.
    Label,
    /// The main label's catalogue number.
    CatalogueNumber,
    /// Every label and catalogue number, the whole list (#857).
    Labels,
    Barcode,
    Country,
    /// The first genre.
    Genre,
    /// Every genre, the whole list (#858).
    Genres,
    /// What kind of Release it is (#499).
    ReleaseType,
    /// How it was published to hold its discs (#859).
    Packaging,
    /// What it was published with on top of its packaging (#859).
    ComesWith,
    /// Its release status (#859).
    Status,
    /// When the album was first released (#859).
    OriginalDate,
    /// Every Medium and Track, with their numbers, titles (their Originals),
    /// lengths and credits, and the Media's disc IDs.
    Tracklist,
    /// Each Medium's Format, by position. Media the tracklist adds take the
    /// source's anyway.
    Formats,
    /// The Variants of every Medium's and Track's title, and of the names
    /// the Tracks' own Artist credits have as credited.
    TracklistVariants,
    /// Each Track's ISRCs, by position, from MusicBrainz (#861). Only where
    /// the Release's Media and their Tracks are as many as the source's.
    Isrcs,
}

/// What people read for a Release's or an Artist's `field`, as the API spells
/// it, in the middle of a message: a Glossary term with its capital.
pub(crate) fn in_words(field: &str) -> String {
    match field {
        "artist_credit" => "Artist credit",
        "comes_with" => "Comes with",
        "formats" => "Formats",
        "genre" => "Genre",
        "genres" => "Genres",
        "isrcs" => "ISRCs",
        "label" => "Label",
        "labels" => "Labels",
        "original_date" => "Original date",
        "packaging" => "Packaging",
        "release_type" => "Release type",
        "status" => "Release status",
        "title_variants" => "title Variants",
        "tracklist_variants" => "tracklist Variants",
        _ => return field.replace('_', " "),
    }
    .to_owned()
}

impl Field {
    /// Every field, in the order the diff lists them, which is also the
    /// order they are pulled in.
    pub const ALL: [Self; 20] = [
        Self::Title,
        Self::TitleVariants,
        Self::ArtistCredit,
        Self::Date,
        Self::Label,
        Self::CatalogueNumber,
        Self::Labels,
        Self::Barcode,
        Self::Country,
        Self::Genre,
        Self::Genres,
        Self::ReleaseType,
        Self::Packaging,
        Self::ComesWith,
        Self::Status,
        Self::OriginalDate,
        Self::Tracklist,
        Self::Formats,
        Self::TracklistVariants,
        Self::Isrcs,
    ];

    /// Whether its value from `source` comes from the related snapshots
    /// too (see the module docs): MusicBrainz's Variants from its
    /// pseudo-releases, and Discogs' Original date from its master (#860).
    pub fn reads_related(self, source: Source) -> bool {
        match source {
            Source::MusicBrainz => matches!(self, Self::TitleVariants | Self::TracklistVariants),
            Source::Discogs => self == Self::OriginalDate,
        }
    }
}

// --- What a source says ---

/// How a source identifies an artist, which an Artist is linked to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ArtistLink {
    Discogs(i64),
    MusicBrainz(Uuid),
}

/// A Release as a source would have it: what a source's document maps to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upstream {
    /// [`UNTITLED`] when the source has none. Its Variants are the
    /// source's, if it has any.
    pub title: Text,
    pub artist_credit: Vec<UpstreamCredit>,
    pub date: Option<PartialDate>,
    /// Every label and catalogue number, in the source's order: the first
    /// is the main label.
    pub labels: Vec<ReleaseLabel>,
    pub barcode: Option<String>,
    /// ISO 3166-1 alpha-2, or `XE`/`XW`/….
    pub country: Option<String>,
    /// In the source's order: MusicBrainz's by votes, Discogs' genres then
    /// its styles.
    pub genres: Vec<String>,
    pub release_type: Option<ReleaseType>,
    pub packaging: Option<Packaging>,
    pub comes_with: Vec<Part>,
    pub status: Option<ReleaseStatus>,
    pub original_date: Option<PartialDate>,
    /// MusicBrainz's release group, which only MusicBrainz has.
    pub musicbrainz_release_group_id: Option<Uuid>,
    /// In order: the first is Medium 1.
    pub media: Vec<UpstreamMedium>,
    /// What didn't map, such as a country without a code, for people.
    pub warnings: Vec<String>,
}

/// One entry of an artist credit as a source has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamCredit {
    pub artist: UpstreamArtist,
    /// The name as credited, when the source says it differs, with the
    /// source's Variants of it, if it has any.
    pub credited_name: Option<Text>,
    /// Spaces included, such as `" feat. "`; empty after the last.
    pub join_phrase: String,
}

/// An artist as a source has it: what an Artist is found by, or made from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamArtist {
    /// `None` for an artist the source has no id for: it becomes a new
    /// Artist every time.
    pub link: Option<ArtistLink>,
    pub name: Text,
    pub sort_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamMedium {
    /// `None` when the source has none, which leaves the Medium's own.
    pub title: Option<Text>,
    pub format: Format,
    /// MusicBrainz disc IDs, sorted, each once.
    pub disc_ids: Vec<String>,
    /// In order: the first is Track 1.
    pub tracks: Vec<UpstreamTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamTrack {
    /// As printed, at most [`releases::NUMBER_MAX_CHARS`].
    pub number: String,
    pub title: Text,
    pub length_ms: Option<i64>,
    /// `None` when it is the release's.
    pub artist_credit: Option<Vec<UpstreamCredit>>,
    /// MusicBrainz's IDs for its recording and its track: `None` from
    /// another source, which has none.
    pub musicbrainz: Option<TrackMusicBrainzIds>,
    /// Its recording's ISRCs: `None` from a source that has none for its
    /// tracks (Discogs).
    pub isrcs: Option<Vec<String>>,
}

impl Upstream {
    /// Whether it has ISRCs for its tracks: MusicBrainz's does, even where
    /// a recording has none.
    pub fn offers_isrcs(&self) -> bool {
        self.media
            .iter()
            .flat_map(|medium| &medium.tracks)
            .any(|track| track.isrcs.is_some())
    }

    /// The first of its Labels, or an empty one.
    pub fn main_label(&self) -> ReleaseLabel {
        self.labels.first().cloned().unwrap_or_default()
    }

    /// Every artist in the Release's credit.
    fn release_artists(&self) -> impl Iterator<Item = &UpstreamArtist> {
        self.artist_credit.iter().map(|credit| &credit.artist)
    }

    /// Every artist in a Track's own credit.
    fn track_artists(&self) -> impl Iterator<Item = &UpstreamArtist> {
        self.media
            .iter()
            .flat_map(|medium| &medium.tracks)
            .flat_map(|track| track.artist_credit.iter().flatten())
            .map(|credit| &credit.artist)
    }
}

/// A snapshot's document, parsed as `T`, the source's model.
fn parse<T: serde::de::DeserializeOwned>(snapshot: &Snapshot) -> Result<T, ApiError> {
    serde_json::from_value(snapshot.payload.clone()).map_err(|error| {
        ApiError::Internal(anyhow::Error::new(error).context(format!(
            "snapshot {} isn't a {} release",
            snapshot.id,
            snapshot.source.name()
        )))
    })
}

/// The [`Upstream`] a snapshot's document maps to, by its source, with its
/// related snapshots (see [`related`]).
pub fn upstream(snapshot: &Snapshot, related: &[Snapshot]) -> Result<Upstream, ApiError> {
    match snapshot.source {
        Source::Discogs => {
            let master: Option<discogs::model::Master> = related
                .iter()
                .find(|related| snapshots::discogs_master_id(related).is_some())
                .map(parse)
                .transpose()?;
            Ok(discogs::mapping::upstream(
                &parse(snapshot)?,
                master.as_ref(),
            ))
        }
        Source::MusicBrainz => {
            let pseudo_releases = related.iter().map(parse).collect::<Result<Vec<_>, _>>()?;
            Ok(musicbrainz::mapping::upstream(
                &parse(snapshot)?,
                &pseudo_releases,
            ))
        }
    }
}

/// A snapshot's related snapshots, and what is missing of them.
#[derive(Debug, Default)]
pub struct Related {
    pub snapshots: Vec<Snapshot>,
    /// Related releases that were never fetched, for people.
    pub warnings: Vec<String>,
}

/// The snapshots of the releases `snapshot` (one of the Release's) is
/// related to, whose documents the mapping reads too: for MusicBrainz, the
/// newest snapshot of each pseudo-release translating its tracklist, in the
/// order it names them; for Discogs, the newest snapshot of its release's
/// master (#860).
pub async fn related(
    db: &PgPool,
    release_id: i64,
    snapshot: &Snapshot,
) -> Result<Related, ApiError> {
    let mut related = Related::default();
    if snapshot.source == Source::Discogs {
        let release: discogs::model::Release = parse(snapshot)?;
        if let Some(master_id) = release.master_id.filter(|id| *id > 0) {
            match snapshots::latest_discogs_master(db, release_id, master_id).await? {
                Some(master) => related.snapshots.push(master),
                None => related.warnings.push(format!(
                    "Discogs master {master_id} hasn't been fetched, so the Original date is \
                     missing: fetch the Snapshots again"
                )),
            }
        }
        return Ok(related);
    }
    let release: musicbrainz::model::Release = parse(snapshot)?;
    for id in musicbrainz::pseudo_release_ids(&release) {
        match snapshots::latest(db, release_id, &ExternalId::MusicBrainz(id)).await? {
            Some(pseudo) => related.snapshots.push(pseudo),
            None => related.warnings.push(format!(
                "MusicBrainz pseudo-release {id} hasn't been fetched, so its Variants are missing: \
                 fetch the Snapshots again"
            )),
        }
    }
    Ok(related)
}

/// The source's ID for the release the Release is linked to there.
/// `NotFound` without the Release; `Conflict` when it isn't linked.
pub async fn linked_id(
    db: &PgPool,
    release_id: i64,
    source: Source,
) -> Result<ExternalId, ApiError> {
    let row = sqlx::query!(
        "SELECT musicbrainz_id, discogs_id FROM releases WHERE id = $1",
        release_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let linked = match source {
        Source::MusicBrainz => row.musicbrainz_id.map(ExternalId::MusicBrainz),
        Source::Discogs => row.discogs_id.map(ExternalId::Discogs),
    };
    linked.ok_or_else(|| {
        ApiError::Conflict(format!(
            "the Release isn't linked to a {} release",
            source.name()
        ))
    })
}

/// The snapshot to pull from: `snapshot_id` if given, which must be one of
/// the Release's (a `Conflict` when it isn't, as when it was deleted since
/// the diff showed it) and of the release the Release is linked to in
/// `source`; otherwise the newest one,
/// fetched first if there is none yet, with `user`'s token for the source
/// (see [`discogs::accounts::token_for`]).
pub async fn snapshot(
    state: &AppState,
    user: &User,
    release_id: i64,
    source: Source,
    snapshot_id: Option<i64>,
) -> Result<Snapshot, ApiError> {
    let external_id = linked_id(&state.db, release_id, source).await?;
    if let Some(id) = snapshot_id {
        // Shown in a diff and deleted since (#725): compare again.
        let snapshot = snapshots::get(&state.db, release_id, id)
            .await?
            .ok_or_else(|| {
                ApiError::Conflict(format!(
                    "the Release has no Snapshot {id}: it may have been deleted. Compare again"
                ))
            })?;
        if !snapshot.is_of(&external_id) {
            return Err(ApiError::BadRequest(format!(
                "Snapshot {id} isn't of the {} release the Release is linked to",
                source.name()
            )));
        }
        return Ok(snapshot);
    }
    if let Some(snapshot) = snapshots::latest(&state.db, release_id, &external_id).await? {
        return Ok(snapshot);
    }
    match source {
        Source::Discogs => {
            let token = discogs::accounts::token_for(state, user, None).await?;
            discogs::refresh(&state.db, &state.discogs, &token, release_id).await?;
        }
        Source::MusicBrainz => {
            crate::musicbrainz::refresh(&state.db, &state.musicbrainz, release_id).await?;
        }
    }
    snapshots::latest(&state.db, release_id, &external_id)
        .await?
        .ok_or(ApiError::NotFound)
}

// --- Finding Artists ---

/// The Artists an upstream credit's artists are.
#[derive(Default)]
struct Artists {
    linked: HashMap<ArtistLink, Artist>,
    /// Artists made in this pull for artists the source has no id for, by
    /// name, so one credited twice is made once.
    unlinked: HashMap<String, Artist>,
}

impl Artists {
    fn get(&self, artist: &UpstreamArtist) -> Option<&Artist> {
        match artist.link {
            Some(link) => self.linked.get(&link),
            None => self.unlinked.get(artist.name.original()),
        }
    }

    /// The Artists linked to these upstream artists, where there are any.
    async fn find(db: &mut PgConnection, artists: &[&UpstreamArtist]) -> sqlx::Result<Self> {
        let mut discogs_ids = Vec::new();
        let mut musicbrainz_ids = Vec::new();
        for artist in artists {
            match artist.link {
                Some(ArtistLink::Discogs(id)) => discogs_ids.push(id),
                Some(ArtistLink::MusicBrainz(id)) => musicbrainz_ids.push(id),
                None => {}
            }
        }
        let mut ids: HashMap<i64, ArtistLink> = HashMap::new();
        if !discogs_ids.is_empty() {
            for row in sqlx::query!(
                r#"SELECT id, discogs_id AS "discogs_id!" FROM artists WHERE discogs_id = ANY ($1)"#,
                &discogs_ids,
            )
            .fetch_all(&mut *db)
            .await?
            {
                ids.insert(row.id, ArtistLink::Discogs(row.discogs_id));
            }
        }
        if !musicbrainz_ids.is_empty() {
            for row in sqlx::query!(
                r#"
                SELECT id, musicbrainz_id AS "musicbrainz_id!"
                FROM artists WHERE musicbrainz_id = ANY ($1)
                "#,
                &musicbrainz_ids,
            )
            .fetch_all(&mut *db)
            .await?
            {
                ids.insert(row.id, ArtistLink::MusicBrainz(row.musicbrainz_id));
            }
        }
        let keys: Vec<i64> = ids.keys().copied().collect();
        let linked = artists::get_many(db, &keys)
            .await?
            .into_iter()
            .filter_map(|(id, artist)| Some((*ids.get(&id)?, artist)))
            .collect();
        Ok(Self {
            linked,
            unlinked: HashMap::new(),
        })
    }

    /// The Artists these upstream artists are, making the ones there aren't
    /// yet. `others` says which ID MusicBrainz ties an artist's to in the
    /// other source: an Artist with that ID, and none from this source, is
    /// that artist, and gets this source's ID; a new Artist gets both.
    /// Returns them, the ids of those made, and those given an ID.
    async fn find_or_create(
        db: &mut PgConnection,
        artists: &[&UpstreamArtist],
        others: &OtherLinks,
    ) -> Result<(Self, Vec<i64>, Vec<i64>), ApiError> {
        let mut found = Self::find(db, artists).await?;
        let mut created = Vec::new();
        let mut linked = Vec::new();
        for &artist in artists {
            if found.get(artist).is_some() {
                continue;
            }
            let other = artist.link.and_then(|link| others.get(link));
            if let (Some(link), Some(other)) = (artist.link, other)
                && let Some(existing) = give_link(db, other, link).await?
            {
                linked.push(existing.id);
                found.linked.insert(link, existing);
                continue;
            }
            let (musicbrainz_id, discogs_id) = ids_of(&[artist.link, other]);
            let mut input = ArtistInput::new(
                artist.name.clone(),
                artist.sort_name.clone(),
                musicbrainz_id,
                discogs_id,
            );
            let made = loop {
                match artists::create(&mut *db, &input).await {
                    Ok(made) => {
                        created.push(made.id);
                        break made;
                    }
                    // Made meanwhile by another pull: use that one. Or the
                    // other source's ID was taken meanwhile: make it with
                    // this source's alone.
                    Err(ApiError::Conflict(_) | ApiError::ArtistLinkTaken { .. }) => {
                        if let Some(made) = Self::find(db, &[artist]).await?.get(artist).cloned() {
                            break made;
                        }
                        let (musicbrainz_id, discogs_id) = ids_of(&[artist.link]);
                        if (input.musicbrainz_id, input.discogs_id) == (musicbrainz_id, discogs_id)
                        {
                            return Err(ApiError::Internal(anyhow::anyhow!("an Artist went away")));
                        }
                        input.musicbrainz_id = musicbrainz_id;
                        input.discogs_id = discogs_id;
                    }
                    Err(error) => return Err(error),
                }
            };
            match artist.link {
                Some(link) => found.linked.insert(link, made),
                None => found
                    .unlinked
                    .insert(artist.name.original().to_owned(), made),
            };
        }
        Ok((found, created, linked))
    }
}

/// The MusicBrainz and Discogs IDs among `links`.
fn ids_of(links: &[Option<ArtistLink>]) -> (Option<Uuid>, Option<i64>) {
    let mut ids = (None, None);
    for link in links.iter().flatten() {
        match *link {
            ArtistLink::MusicBrainz(id) => ids.0 = ids.0.or(Some(id)),
            ArtistLink::Discogs(id) => ids.1 = ids.1.or(Some(id)),
        }
    }
    ids
}

/// The Artist with `has` (an ID from one source), given `give` (the other
/// source's) if it has none from that source yet. `None` when no Artist has
/// `has`, or it has another ID from `give`'s source, or another Artist took
/// `give` meanwhile.
async fn give_link(
    db: &mut PgConnection,
    has: ArtistLink,
    give: ArtistLink,
) -> Result<Option<Artist>, ApiError> {
    let (by_musicbrainz, by_discogs) = ids_of(&[Some(has)]);
    let holder = sqlx::query_scalar!(
        "SELECT id FROM artists WHERE musicbrainz_id = $1 OR discogs_id = $2 FOR UPDATE",
        by_musicbrainz,
        by_discogs,
    )
    .fetch_all(&mut *db)
    .await?;
    let history = history::Tracker::of(db, history::Kind::Artist, &holder).await?;
    let given = match (has, give) {
        (ArtistLink::MusicBrainz(has), ArtistLink::Discogs(give)) => {
            sqlx::query_scalar!(
                r#"
                UPDATE artists SET discogs_id = $2, updated_at = now(), revision = revision + 1
                WHERE musicbrainz_id = $1 AND discogs_id IS NULL
                  AND NOT EXISTS (SELECT 1 FROM artists WHERE discogs_id = $2)
                RETURNING id
                "#,
                has,
                give,
            )
            .fetch_optional(&mut *db)
            .await
        }
        (ArtistLink::Discogs(has), ArtistLink::MusicBrainz(give)) => {
            sqlx::query_scalar!(
                r#"
                UPDATE artists SET musicbrainz_id = $2, updated_at = now(), revision = revision + 1
                WHERE discogs_id = $1 AND musicbrainz_id IS NULL
                  AND NOT EXISTS (SELECT 1 FROM artists WHERE musicbrainz_id = $2)
                RETURNING id
                "#,
                has,
                give,
            )
            .fetch_optional(&mut *db)
            .await
        }
        // Both from one source: nothing to give.
        _ => return Ok(None),
    };
    let id = match given {
        Ok(Some(id)) => id,
        Ok(None) => return Ok(None),
        // Another pull gave it to another Artist between the check and the
        // write: leave this one.
        Err(sqlx::Error::Database(error))
            if matches!(
                error.constraint(),
                Some("artists_musicbrainz_id" | "artists_discogs_id")
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    history.record(db).await?;
    Ok(artists::get_many(db, &[id]).await?.remove(&id))
}

/// For upstream artists that no Artist has yet, the ID MusicBrainz ties
/// each to in the other source (#399).
#[derive(Debug, Default, Clone)]
pub struct OtherLinks(HashMap<ArtistLink, ArtistLink>);

impl OtherLinks {
    fn get(&self, link: ArtistLink) -> Option<ArtistLink> {
        self.0.get(&link).copied()
    }
}

/// Ask MusicBrainz, for each of `artists` that no Artist has the ID of,
/// which artist it is in the other source: a Discogs artist's MusicBrainz
/// artist (by its Discogs URL), or a MusicBrainz artist's Discogs artist (by
/// its `discogs` URL relation). Only an answer of exactly one counts; none
/// or several are left for the suggested merges. At most one request per
/// artist, through the client's rate limit, so call it before the pull's
/// transaction. A failed lookup is logged and counts as none, so the pull
/// goes on as it would without.
pub async fn other_links(
    db: &PgPool,
    musicbrainz: &musicbrainz::MusicBrainz,
    artists: &[&UpstreamArtist],
) -> Result<OtherLinks, ApiError> {
    let mut conn = db.acquire().await?;
    let found = Artists::find(&mut conn, artists).await?;
    drop(conn);
    let mut asked = HashSet::new();
    let mut others = HashMap::new();
    for artist in artists {
        let Some(link) = artist.link else { continue };
        if found.linked.contains_key(&link) || !asked.insert(link) {
            continue;
        }
        let answer =
            match link {
                ArtistLink::Discogs(id) => musicbrainz
                    .discogs_artist_musicbrainz_ids(id)
                    .await
                    .map(|ids| {
                        ids.into_iter()
                            .map(ArtistLink::MusicBrainz)
                            .collect::<Vec<_>>()
                    }),
                ArtistLink::MusicBrainz(id) => musicbrainz
                    .artist_discogs_ids(id)
                    .await
                    .map(|ids| ids.into_iter().map(ArtistLink::Discogs).collect::<Vec<_>>()),
            };
        match answer {
            Ok(links) if links.len() == 1 => {
                others.insert(link, links[0]);
            }
            Ok(links) if links.len() > 1 => {
                tracing::info!(
                    ?link,
                    ?links,
                    "MusicBrainz ties an artist to several in the other source; not guessing"
                );
            }
            Ok(_) | Err(musicbrainz::client::Error::NotFound) => {}
            Err(error) => {
                tracing::warn!(
                    ?link,
                    error = &error as &dyn std::error::Error,
                    "couldn't ask MusicBrainz about an artist; making it without"
                );
            }
        }
    }
    Ok(OtherLinks(others))
}

/// `value` as an Original-only Text, or [`UNTITLED`] when it is blank.
pub fn text(value: &str) -> Text {
    Text::original_only(value).unwrap_or_else(|_| Text::original_only(UNTITLED).expect("not blank"))
}

/// The credited name to store: none when it is the Artist's own name.
/// With `variants`, the source's Variants of it; without, its Original
/// alone.
fn credited_name(credit: &UpstreamCredit, artist: Option<&Artist>, variants: bool) -> Option<Text> {
    let name = artist.map_or(&credit.artist.name, |artist| &artist.name);
    let credited = credit
        .credited_name
        .as_ref()
        .filter(|credited| credited.original() != name.original())?;
    if variants {
        Some(credited.clone())
    } else {
        Text::original_only(credited.original()).ok()
    }
}

/// The credit to store for an upstream one whose Artists are all `artists`,
/// with its credited names' Variants or without them.
fn credit_input(
    credit: &[UpstreamCredit],
    artists: &Artists,
    variants: bool,
) -> Result<ArtistCreditInput, ApiError> {
    let entries = credit
        .iter()
        .map(|entry| {
            let artist = artists
                .get(&entry.artist)
                .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("an Artist wasn't found")))?;
            Ok(ArtistCreditEntryInput {
                artist_id: artist.id,
                credited_name: credited_name(entry, Some(artist), variants),
                join_phrase: entry.join_phrase.clone(),
            })
        })
        .collect::<Result<_, ApiError>>()?;
    ArtistCreditInput::new(entries).map_err(ApiError::BadRequest)
}

/// Each of `ours`'s entries' match among `theirs`'s, by artist: the nth
/// time an artist is credited in `ours` is the nth time in `theirs`, when
/// both credit it as often, and otherwise nothing; so is an entry without an
/// artist. Credits are matched entry by entry like this for their credited
/// names' Variants, which nothing else could tell apart.
pub(crate) fn pair_by_artist<A: PartialEq>(
    ours: &[Option<A>],
    theirs: &[Option<A>],
) -> Vec<Option<usize>> {
    let count = |side: &[Option<A>], artist: &A| {
        side.iter()
            .filter(|other| other.as_ref() == Some(artist))
            .count()
    };
    ours.iter()
        .enumerate()
        .map(|(index, artist)| {
            let artist = artist.as_ref()?;
            if count(ours, artist) != count(theirs, artist) {
                return None;
            }
            let nth = ours[..index]
                .iter()
                .filter(|other| other.as_ref() == Some(artist))
                .count();
            theirs
                .iter()
                .enumerate()
                .filter(|(_, other)| other.as_ref() == Some(artist))
                .nth(nth)
                .map(|(index, _)| index)
        })
        .collect()
}

/// `credit` with each credited name taking the Variants of the one at the
/// same entry of `before` (matched by Artist, [`pair_by_artist`]) when it is
/// the same name: what pulling an Artist credit or a tracklist keeps, as
/// pulling a title keeps its Variants.
fn keep_credited_variants(credit: &mut ArtistCreditInput, before: &ArtistCreditInput) {
    let ours: Vec<Option<i64>> = credit
        .entries()
        .iter()
        .map(|entry| Some(entry.artist_id))
        .collect();
    let theirs: Vec<Option<i64>> = before
        .entries()
        .iter()
        .map(|entry| Some(entry.artist_id))
        .collect();
    let pairs = pair_by_artist(&ours, &theirs);
    for (entry, pair) in credit.entries_mut().iter_mut().zip(pairs) {
        let (Some(name), Some(pair)) = (&entry.credited_name, pair) else {
            continue;
        };
        if let Some(old) = &before.entries()[pair].credited_name
            && old.original() == name.original()
        {
            entry.credited_name = Some(with_variants(name, old));
        }
    }
}

/// Set the Variants of `theirs`'s credited names on `ours`'s, entry by entry
/// ([`pair_by_artist`], by the Artists `artists` finds for `theirs`), where
/// both credit the Artist under the same name.
fn credit_variants(ours: &mut ArtistCreditInput, theirs: &[UpstreamCredit], artists: &Artists) {
    let our_ids: Vec<Option<i64>> = ours
        .entries()
        .iter()
        .map(|entry| Some(entry.artist_id))
        .collect();
    let their_ids: Vec<Option<i64>> = theirs
        .iter()
        .map(|entry| artists.get(&entry.artist).map(|artist| artist.id))
        .collect();
    let pairs = pair_by_artist(&our_ids, &their_ids);
    for (entry, pair) in ours.entries_mut().iter_mut().zip(pairs) {
        let (Some(name), Some(pair)) = (&entry.credited_name, pair) else {
            continue;
        };
        if let Some(source) = &theirs[pair].credited_name
            && source.original() == name.original()
        {
            entry.credited_name = Some(with_variants(name, source));
        }
    }
}

// --- Values side by side ---

/// A Release's pullable fields, as the Release has them or as a source
/// would have them: the two sides of a diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullValues)]
pub struct Values {
    /// A source's has the source's Variants, if any.
    pub title: Text,
    pub artist_credit: CreditValue,
    pub date: Option<PartialDate>,
    /// The main label's label, as the `label` field pulls it.
    pub label: Option<String>,
    /// The main label's catalogue number, as the `catalogue_number` field
    /// pulls it.
    pub catalogue_number: Option<String>,
    /// Every label and catalogue number, as the `labels` field pulls them.
    pub labels: Vec<ReleaseLabel>,
    pub barcode: Option<String>,
    pub country: Option<String>,
    /// The first genre, as the `genre` field pulls it.
    pub genre: Option<String>,
    /// Every genre, as the `genres` field pulls them.
    pub genres: Vec<String>,
    pub release_type: Option<ReleaseType>,
    pub packaging: Option<Packaging>,
    pub comes_with: Vec<Part>,
    pub status: Option<ReleaseStatus>,
    pub original_date: Option<PartialDate>,
    /// In position order.
    pub tracklist: Vec<MediumValue>,
    /// Whether this side has ISRCs to offer: the Release's does, and a
    /// source's only when it has them for its tracks (MusicBrainz).
    #[serde(skip)]
    pub offers_isrcs: bool,
}

/// An Artist credit, either side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullCredit)]
pub struct CreditValue {
    pub entries: Vec<CreditEntryValue>,
    /// As printed: each name as credited, then its joining phrase.
    pub original: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullCreditEntry)]
pub struct CreditEntryValue {
    /// The Artist. On the source's side, the Artist linked to the source's
    /// artist, or `null` when pulling would make a new one.
    pub artist_id: Option<i64>,
    /// The Artist's name, or the source's for one that would be made.
    pub name: Text,
    /// The name as printed in this credit, when it isn't the Artist's own.
    pub credited_name: Option<Text>,
    #[schema(example = " feat. ")]
    pub join_phrase: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullMedium)]
pub struct MediumValue {
    pub position: i64,
    /// On the source's side, `null` when it has none, which leaves the
    /// Medium's own.
    pub title: Option<Text>,
    pub format: Format,
    /// Sorted.
    pub disc_ids: Vec<String>,
    pub tracks: Vec<TrackValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullTrack)]
pub struct TrackValue {
    pub position: i64,
    pub number: String,
    pub title: Text,
    pub length_ms: Option<i64>,
    /// `null` means the Release's.
    pub artist_credit: Option<CreditValue>,
    /// Its ISRCs; on the side of a source without any (Discogs), none.
    pub isrcs: Vec<String>,
}

impl CreditValue {
    fn current(credit: &ArtistCredit) -> Self {
        Self {
            entries: credit
                .entries
                .iter()
                .map(|entry| CreditEntryValue {
                    artist_id: Some(entry.artist.id),
                    name: entry.artist.name.clone(),
                    credited_name: entry.credited_name.clone(),
                    join_phrase: entry.join_phrase.clone(),
                })
                .collect(),
            original: credit.original.clone(),
        }
    }

    fn upstream(credit: &[UpstreamCredit], artists: &Artists) -> Self {
        let entries: Vec<CreditEntryValue> = credit
            .iter()
            .map(|entry| {
                let artist = artists.get(&entry.artist);
                CreditEntryValue {
                    artist_id: artist.map(|artist| artist.id),
                    name: artist
                        .map_or(&entry.artist.name, |artist| &artist.name)
                        .clone(),
                    credited_name: credited_name(entry, artist, true),
                    join_phrase: entry.join_phrase.clone(),
                }
            })
            .collect();
        let original = entries
            .iter()
            .flat_map(|entry| {
                [
                    entry
                        .credited_name
                        .as_ref()
                        .unwrap_or(&entry.name)
                        .original(),
                    entry.join_phrase.as_str(),
                ]
            })
            .collect();
        Self { entries, original }
    }
}

impl Values {
    fn current(release: &Release) -> Self {
        Self {
            title: release.title.clone(),
            artist_credit: CreditValue::current(&release.artist_credit),
            date: release.date.clone(),
            label: release.label.clone(),
            catalogue_number: release.catalogue_number.clone(),
            labels: release.labels.clone(),
            barcode: release.barcode.clone(),
            country: release.country.clone(),
            genre: release.genres.first().cloned(),
            genres: release.genres.clone(),
            release_type: release.release_type,
            packaging: release.packaging,
            comes_with: release.comes_with.clone(),
            status: release.status,
            original_date: release.original_date.clone(),
            tracklist: release
                .media
                .iter()
                .map(|medium| MediumValue {
                    position: medium.position.into(),
                    title: medium.title.clone(),
                    format: medium.format,
                    disc_ids: medium.disc_ids.clone(),
                    tracks: medium
                        .tracks
                        .iter()
                        .map(|track| TrackValue {
                            position: track.position.into(),
                            number: track.number.clone(),
                            title: track.title.clone(),
                            length_ms: track.length_ms.map(i64::from),
                            artist_credit: track.artist_credit.as_ref().map(CreditValue::current),
                            isrcs: track.isrcs.clone(),
                        })
                        .collect(),
                })
                .collect(),
            offers_isrcs: true,
        }
    }

    fn upstream(upstream: &Upstream, artists: &Artists) -> Self {
        Self {
            title: upstream.title.clone(),
            artist_credit: CreditValue::upstream(&upstream.artist_credit, artists),
            date: upstream.date.clone(),
            label: upstream.main_label().label,
            catalogue_number: upstream.main_label().catalogue_number,
            labels: upstream.labels.clone(),
            barcode: upstream.barcode.clone(),
            country: upstream.country.clone(),
            genre: upstream.genres.first().cloned(),
            genres: upstream.genres.clone(),
            release_type: upstream.release_type,
            packaging: upstream.packaging,
            comes_with: upstream.comes_with.clone(),
            status: upstream.status,
            original_date: upstream.original_date.clone(),
            tracklist: upstream
                .media
                .iter()
                .zip(1..)
                .map(|(medium, position)| MediumValue {
                    position,
                    title: medium.title.clone(),
                    format: medium.format,
                    disc_ids: medium.disc_ids.clone(),
                    tracks: medium
                        .tracks
                        .iter()
                        .zip(1..)
                        .map(|(track, position)| TrackValue {
                            position,
                            number: track.number.clone(),
                            title: track.title.clone(),
                            length_ms: track.length_ms,
                            artist_credit: track
                                .artist_credit
                                .as_ref()
                                .map(|credit| CreditValue::upstream(credit, artists)),
                            isrcs: track.isrcs.clone().unwrap_or_default(),
                        })
                        .collect(),
                })
                .collect(),
            offers_isrcs: upstream.offers_isrcs(),
        }
    }
}

/// Whether two tracklists have as many Media, each with as many Tracks, so
/// that what is per Track can go across by position (#861).
fn lines_up(ours: &[MediumValue], theirs: &[MediumValue]) -> bool {
    ours.len() == theirs.len()
        && ours
            .iter()
            .zip(theirs)
            .all(|(a, b)| a.tracks.len() == b.tracks.len())
}

/// Whether `ours` already has `theirs`'s value for `field`, as pulling it
/// would leave it. Titles compare by Original (pulling keeps Variants), and
/// a Medium title `theirs` doesn't have doesn't count; Variants compare by
/// whether `ours` has each of `theirs`'s, and disc IDs likewise, since
/// pulling them keeps the others.
pub fn same(field: Field, ours: &Values, theirs: &Values) -> bool {
    match field {
        Field::Title => ours.title.original() == theirs.title.original(),
        Field::TitleVariants => {
            has_variants(&ours.title, &theirs.title)
                && credit_has_variants(&ours.artist_credit, &theirs.artist_credit)
        }
        Field::Isrcs => {
            !theirs.offers_isrcs
                || !lines_up(&ours.tracklist, &theirs.tracklist)
                || ours.tracklist.iter().zip(&theirs.tracklist).all(|(a, b)| {
                    a.tracks
                        .iter()
                        .zip(&b.tracks)
                        .all(|(a, b)| a.isrcs == b.isrcs)
                })
        }
        Field::TracklistVariants => ours.tracklist.iter().all(|a| {
            let Some(b) = theirs.tracklist.iter().find(|b| b.position == a.position) else {
                return true;
            };
            let title = match (&a.title, &b.title) {
                (Some(a), Some(b)) => has_variants(a, b),
                _ => true,
            };
            title
                && matched_tracks(&a.tracks, &b.tracks)
                    .pairs
                    .iter()
                    .all(|(a, b)| {
                        has_variants(&a.title, &b.title)
                            && match (&a.artist_credit, &b.artist_credit) {
                                (Some(a), Some(b)) => credit_has_variants(a, b),
                                _ => true,
                            }
                    })
        }),
        Field::Formats => ours.tracklist.iter().all(|a| {
            theirs
                .tracklist
                .iter()
                .find(|b| b.position == a.position)
                .is_none_or(|b| a.format == b.format)
        }),
        Field::ArtistCredit => same_credit(&ours.artist_credit, &theirs.artist_credit),
        Field::Date => ours.date == theirs.date,
        Field::Label => ours.label == theirs.label,
        Field::CatalogueNumber => ours.catalogue_number == theirs.catalogue_number,
        Field::Labels => ours.labels == theirs.labels,
        Field::Barcode => ours.barcode == theirs.barcode,
        Field::Country => ours.country == theirs.country,
        Field::Genre => ours.genre == theirs.genre,
        Field::Genres => ours.genres == theirs.genres,
        Field::ReleaseType => ours.release_type == theirs.release_type,
        Field::Packaging => ours.packaging == theirs.packaging,
        Field::ComesWith => ours.comes_with == theirs.comes_with,
        Field::Status => ours.status == theirs.status,
        Field::OriginalDate => ours.original_date == theirs.original_date,
        Field::Tracklist => {
            ours.tracklist.len() == theirs.tracklist.len()
                && ours.tracklist.iter().zip(&theirs.tracklist).all(|(a, b)| {
                    let title = match (&a.title, &b.title) {
                        (_, None) => true,
                        (Some(a), Some(b)) => a.original() == b.original(),
                        (None, Some(_)) => false,
                    };
                    title
                        && b.disc_ids
                            .iter()
                            .all(|disc_id| a.disc_ids.contains(disc_id))
                        && a.tracks.len() == b.tracks.len()
                        && a.tracks.iter().zip(&b.tracks).all(|(a, b)| {
                            a.number == b.number
                                && a.title.original() == b.title.original()
                                && a.length_ms == b.length_ms
                                && match (&a.artist_credit, &b.artist_credit) {
                                    (None, None) => true,
                                    (Some(a), Some(b)) => same_credit(a, b),
                                    _ => false,
                                }
                        })
                })
        }
    }
}

/// The Tracks of `ours` matched to `theirs`'s, both of one Medium
/// ([`matching`]).
fn matched_tracks<'a, 'b>(ours: &'a [TrackValue], theirs: &'b [TrackValue]) -> Matched<'a, 'b> {
    fn key(track: &TrackValue) -> matching::Track<'_> {
        matching::Track {
            position: track.position,
            title: track.title.original(),
            length_ms: track.length_ms,
        }
    }
    let our_keys: Vec<matching::Track<'_>> = ours.iter().map(key).collect();
    let their_keys: Vec<matching::Track<'_>> = theirs.iter().map(key).collect();
    let matched = matching::tracks(&our_keys, &their_keys);
    let ours_at = |position: i64| ours.iter().find(|track| track.position == position);
    let theirs_at = |position: i64| theirs.iter().find(|track| track.position == position);
    Matched {
        pairs: matched
            .pairs
            .iter()
            .filter_map(|&(a, b)| Some((ours_at(a)?, theirs_at(b)?)))
            .collect(),
        ours: matched.ours.iter().filter_map(|&a| ours_at(a)).collect(),
        theirs: matched
            .theirs
            .iter()
            .filter_map(|&b| theirs_at(b))
            .collect(),
    }
}

/// How one Medium's Tracks match, as the Tracks themselves.
struct Matched<'a, 'b> {
    pairs: Vec<(&'a TrackValue, &'b TrackValue)>,
    ours: Vec<&'a TrackValue>,
    theirs: Vec<&'b TrackValue>,
}

/// What of the source's credited-name Variants can't be pulled, because
/// the Release, or a Track matched to the source's, doesn't credit the
/// Artist under that name: warnings for people.
fn credit_variant_warnings(source: Source, ours: &Values, theirs: &Values) -> Vec<String> {
    let name = source.name();
    let mut warnings = Vec::new();
    let names = unpulled_names(&ours.artist_credit, &theirs.artist_credit);
    if !names.is_empty() {
        warnings.push(format!(
            "The Release's Artist credit doesn't credit {} as {name} does, so their Variants \
             can't be pulled: pull the Artist credit first",
            names.join(", ")
        ));
    }
    for medium in &theirs.tracklist {
        let Some(our_medium) = ours
            .tracklist
            .iter()
            .find(|ours| ours.position == medium.position)
        else {
            continue;
        };
        let tracks: Vec<String> = matched_tracks(&our_medium.tracks, &medium.tracks)
            .pairs
            .iter()
            .filter(|(a, b)| match (&a.artist_credit, &b.artist_credit) {
                (Some(a), Some(b)) => !unpulled_names(a, b).is_empty(),
                (None, Some(b)) => b.entries.iter().any(|entry| {
                    entry
                        .credited_name
                        .as_ref()
                        .is_some_and(|name| name.variants().len() > 0)
                }),
                _ => false,
            })
            .map(|(a, _)| a.position.to_string())
            .collect();
        if !tracks.is_empty() {
            warnings.push(format!(
                "Medium {}: the Artist credits of Tracks {} don't credit names as {name}'s do, \
                 so their Variants can't be pulled: pull the tracklist first",
                medium.position,
                tracks.join(", ")
            ));
        }
    }
    warnings
}

/// What of the source's Track and Medium title Variants can't be pulled,
/// because the Media or Tracks they are on match none of the Release's:
/// warnings for people. Nothing for a Medium without any.
fn variant_warnings(source: Source, ours: &[MediumValue], theirs: &[MediumValue]) -> Vec<String> {
    let source = source.name();
    let positions = |tracks: &[&TrackValue]| {
        tracks
            .iter()
            .map(|track| track.position.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut warnings = Vec::new();
    for medium in theirs {
        let with_variants = medium
            .tracks
            .iter()
            .any(|track| track.title.variants().len() > 0)
            || medium
                .title
                .as_ref()
                .is_some_and(|title| title.variants().len() > 0);
        if !with_variants {
            continue;
        }
        let Some(our_medium) = ours.iter().find(|ours| ours.position == medium.position) else {
            warnings.push(format!(
                "{source}'s medium {} has Variants, but the Release has no Medium {0}: pull the \
                 tracklist for them",
                medium.position
            ));
            continue;
        };
        let matched = matched_tracks(&our_medium.tracks, &medium.tracks);
        let theirs_lost: Vec<&TrackValue> = matched
            .theirs
            .iter()
            .copied()
            .filter(|track| track.title.variants().len() > 0)
            .collect();
        let mut parts = Vec::new();
        if !matched.ours.is_empty() {
            parts.push(format!(
                "Tracks {} match none of {source}'s, so they get no Variants",
                positions(&matched.ours)
            ));
        }
        if !theirs_lost.is_empty() {
            parts.push(format!(
                "{source}'s tracks {} match no Track, so their Variants can't be pulled",
                positions(&theirs_lost)
            ));
        }
        if !parts.is_empty() {
            warnings.push(format!("Medium {}: {}", medium.position, parts.join("; ")));
        }
    }
    warnings
}

/// Whether `ours` has each of `theirs`'s Variants.
fn has_variants(ours: &Text, theirs: &Text) -> bool {
    theirs
        .variants()
        .all(|variant| ours.variant(variant.tag()) == Some(variant))
}

/// The entries of `theirs` matching each of `ours`'s by Artist
/// ([`pair_by_artist`]), when both credit it under the same name.
fn paired_names<'a, 'b>(
    ours: &'a CreditValue,
    theirs: &'b CreditValue,
) -> Vec<(&'a CreditEntryValue, Option<&'b CreditEntryValue>)> {
    let ids = |credit: &CreditValue| -> Vec<Option<i64>> {
        credit.entries.iter().map(|entry| entry.artist_id).collect()
    };
    let pairs = pair_by_artist(&ids(ours), &ids(theirs));
    ours.entries
        .iter()
        .zip(pairs)
        .map(|(entry, pair)| {
            let other = pair.map(|pair| &theirs.entries[pair]).filter(|other| {
                match (&entry.credited_name, &other.credited_name) {
                    (Some(a), Some(b)) => a.original() == b.original(),
                    _ => false,
                }
            });
            (entry, other)
        })
        .collect()
}

/// Whether each credited name of `ours` has the Variants of `theirs`'s for
/// the same entry. Entries that don't match don't count: the diff warns
/// about them.
fn credit_has_variants(ours: &CreditValue, theirs: &CreditValue) -> bool {
    paired_names(ours, theirs)
        .into_iter()
        .all(|(entry, other)| match (&entry.credited_name, other) {
            (Some(name), Some(other)) => other
                .credited_name
                .as_ref()
                .is_none_or(|theirs| has_variants(name, theirs)),
            _ => true,
        })
}

/// The names `theirs` credits with Variants that no entry of `ours`
/// credits under the same name, so their Variants can't be pulled: as
/// `"name"`, for warnings.
fn unpulled_names(ours: &CreditValue, theirs: &CreditValue) -> Vec<String> {
    let reached: Vec<*const CreditEntryValue> = paired_names(ours, theirs)
        .into_iter()
        .filter_map(|(_, other)| other.map(std::ptr::from_ref))
        .collect();
    theirs
        .entries
        .iter()
        .filter(|entry| !reached.contains(&std::ptr::from_ref(*entry)))
        .filter_map(|entry| entry.credited_name.as_ref())
        .filter(|name| name.variants().len() > 0)
        .map(|name| format!("\"{}\"", name.original()))
        .collect()
}

/// `ours` with `theirs`'s Variants set, replacing any of the same tags.
fn with_variants(ours: &Text, theirs: &Text) -> Text {
    let mut text = ours.clone();
    for variant in theirs.variants() {
        text.set_variant(variant.clone());
    }
    text
}

fn same_credit(a: &CreditValue, b: &CreditValue) -> bool {
    fn credited(entry: &CreditEntryValue) -> Option<&str> {
        entry.credited_name.as_ref().map(Text::original)
    }
    a.entries.len() == b.entries.len()
        && a.entries.iter().zip(&b.entries).all(|(a, b)| {
            let artist = match (a.artist_id, b.artist_id) {
                (Some(a), Some(b)) => a == b,
                // Two sides that would both make an Artist: by name.
                (None, None) => a.name.original() == b.name.original(),
                _ => false,
            };
            artist && credited(a) == credited(b) && a.join_phrase == b.join_phrase
        })
}

// --- The diff ---

/// A Release's fields beside what a source says, from one snapshot.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = PullDiff)]
pub struct Diff {
    pub source: Source,
    /// The source's ID for the release the Release is linked to.
    #[schema(example = "7789130")]
    pub external_id: String,
    /// The snapshot the source's side comes from: pull with its id to pull
    /// exactly this.
    pub snapshot: SnapshotInfo,
    /// The snapshots of related releases the source's side comes from too:
    /// for MusicBrainz, the newest of each pseudo-release translating the
    /// release's tracklist, where the Variants come from. Pulls read the
    /// newest ones as well.
    pub related_snapshots: Vec<SnapshotInfo>,
    /// The Release's values.
    pub current: Values,
    /// The source's.
    pub upstream: Values,
    /// Every field, in a fixed order.
    pub fields: Vec<FieldDiff>,
    /// What of the source's documents didn't map, such as a country without
    /// an ISO code, or wasn't fetched, such as a pseudo-release.
    pub warnings: Vec<String>,
}

/// One field of a [`Diff`].
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = PullFieldDiff)]
pub struct FieldDiff {
    pub field: Field,
    /// Whether pulling it would change the Release.
    pub differs: bool,
    /// Where the field was last pulled from, from any source; `null` if it
    /// never was.
    pub pulled: Option<Pull>,
    /// Whether the source's value changed between the snapshots it was last
    /// pulled from and these. `null` unless it was last pulled from this
    /// source's release.
    pub changed_upstream: Option<bool>,
}

/// A recorded pull of a field.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = FieldPull)]
pub struct Pull {
    pub source: Source,
    pub external_id: String,
    pub snapshot_id: i64,
    /// The related snapshots it was pulled from too (the MusicBrainz
    /// pseudo-releases of the Variants), sorted. Empty for the fields that
    /// don't read them.
    pub related_snapshot_ids: Vec<i64>,
    pub pulled_at: DateTime<Utc>,
}

fn info(snapshot: &Snapshot, latest: bool) -> SnapshotInfo {
    SnapshotInfo {
        id: snapshot.id,
        source: snapshot.source,
        external_id: snapshot.external_id.clone(),
        fetched_at: snapshot.fetched_at,
        checked_at: snapshot.checked_at,
        latest,
    }
}

fn ids(snapshots: &[Snapshot]) -> Vec<i64> {
    let mut ids: Vec<i64> = snapshots.iter().map(|snapshot| snapshot.id).collect();
    ids.sort_unstable();
    ids
}

/// Compare the Release with what `snapshot` (one of its own) and its
/// `related` snapshots say. `NotFound` without the Release.
pub async fn diff(
    db: &PgPool,
    release_id: i64,
    snapshot: &Snapshot,
    related: &Related,
) -> Result<Diff, ApiError> {
    let mut conn = db.acquire().await?;
    let release = releases::load(&mut conn, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let upstream = upstream(snapshot, &related.snapshots)?;
    let related_ids = ids(&related.snapshots);
    let pulls = pulls(&mut conn, release_id).await?;

    // The source's value when each field was last pulled from it, by the
    // snapshots it was pulled from.
    let current_key = (snapshot.id, related_ids.clone());
    let key = |pull: &Pull| (pull.snapshot_id, pull.related_snapshot_ids.clone());
    let mut pulled_from: HashMap<(i64, Vec<i64>), Upstream> = HashMap::new();
    for pull in pulls.values() {
        let same_release =
            pull.source == snapshot.source && pull.external_id == snapshot.external_id;
        if !same_release || key(pull) == current_key || pulled_from.contains_key(&key(pull)) {
            continue;
        }
        let old = snapshots::get(db, release_id, pull.snapshot_id)
            .await?
            .ok_or(ApiError::NotFound)?;
        let mut old_related = Vec::new();
        for &id in &pull.related_snapshot_ids {
            old_related.push(
                snapshots::get(db, release_id, id)
                    .await?
                    .ok_or(ApiError::NotFound)?,
            );
        }
        pulled_from.insert(key(pull), self::upstream(&old, &old_related)?);
    }
    let named: Vec<&UpstreamArtist> = std::iter::once(&upstream)
        .chain(pulled_from.values())
        .flat_map(|upstream| upstream.release_artists().chain(upstream.track_artists()))
        .collect();
    let artists = Artists::find(&mut conn, &named).await?;

    let current = Values::current(&release);
    let theirs = Values::upstream(&upstream, &artists);
    let before: HashMap<(i64, Vec<i64>), Values> = pulled_from
        .iter()
        .map(|(key, upstream)| (key.clone(), Values::upstream(upstream, &artists)))
        .collect();
    let fields = Field::ALL
        .iter()
        .map(|&field| {
            let pulled = pulls.get(&field).cloned();
            let changed_upstream = pulled.as_ref().and_then(|pull| {
                if pull.source != snapshot.source || pull.external_id != snapshot.external_id {
                    None
                } else if key(pull) == current_key
                    || (pull.snapshot_id == snapshot.id && !field.reads_related(snapshot.source))
                {
                    Some(false)
                } else {
                    before
                        .get(&key(pull))
                        .map(|then| !(same(field, then, &theirs) && same(field, &theirs, then)))
                }
            });
            FieldDiff {
                field,
                differs: !same(field, &current, &theirs),
                pulled,
                changed_upstream,
            }
        })
        .collect();
    let latest = snapshots::is_latest(&mut *conn, release_id, snapshot).await?;
    let mut warnings = upstream.warnings;
    warnings.extend(related.warnings.iter().cloned());
    warnings.extend(variant_warnings(
        snapshot.source,
        &current.tracklist,
        &theirs.tracklist,
    ));
    warnings.extend(credit_variant_warnings(snapshot.source, &current, &theirs));
    if theirs.offers_isrcs
        && !lines_up(&current.tracklist, &theirs.tracklist)
        && theirs
            .tracklist
            .iter()
            .any(|medium| medium.tracks.iter().any(|track| !track.isrcs.is_empty()))
    {
        warnings.push(format!(
            "{}'s ISRCs aren't pulled: the Release's Media and Tracks aren't as many as its, so \
             pull the tracklist first",
            snapshot.source.name()
        ));
    }
    Ok(Diff {
        source: snapshot.source,
        external_id: snapshot.external_id.clone(),
        snapshot: info(snapshot, latest),
        // Each is the newest of its release.
        related_snapshots: related
            .snapshots
            .iter()
            .map(|related| info(related, true))
            .collect(),
        current,
        upstream: theirs,
        fields,
        warnings,
    })
}

/// The latest pull of each of the Release's fields.
async fn pulls(db: &mut PgConnection, release_id: i64) -> sqlx::Result<HashMap<Field, Pull>> {
    let rows = sqlx::query!(
        r#"
        SELECT p.field AS "field: Field", p.snapshot_id, p.pulled_at,
               s.source AS "source: Source", s.external_id,
               array(
                   SELECT r.snapshot_id FROM release_pull_related r
                   WHERE r.release_id = p.release_id AND r.field = p.field
                   ORDER BY r.snapshot_id
               ) AS "related_snapshot_ids!"
        FROM release_pulls p JOIN source_snapshots s ON s.id = p.snapshot_id
        WHERE p.release_id = $1
        "#,
        release_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.field,
                Pull {
                    source: row.source,
                    external_id: row.external_id,
                    snapshot_id: row.snapshot_id,
                    related_snapshot_ids: row.related_snapshot_ids,
                    pulled_at: row.pulled_at,
                },
            )
        })
        .collect())
}

/// Record that `fields` of the Release were pulled from `snapshot_id`, and
/// those that read them from the `related` snapshots too.
async fn record(
    db: &mut PgConnection,
    release_id: i64,
    source: Source,
    snapshot_id: i64,
    related: &[i64],
    fields: &[Field],
) -> sqlx::Result<()> {
    for &field in fields {
        sqlx::query!(
            r#"
            INSERT INTO release_pulls (release_id, field, snapshot_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (release_id, field)
                DO UPDATE SET snapshot_id = EXCLUDED.snapshot_id, pulled_at = now()
            "#,
            release_id,
            field as Field,
            snapshot_id,
        )
        .execute(&mut *db)
        .await?;
        sqlx::query!(
            "DELETE FROM release_pull_related WHERE release_id = $1 AND field = $2",
            release_id,
            field as Field,
        )
        .execute(&mut *db)
        .await?;
        if field.reads_related(source) {
            sqlx::query!(
                r#"
                INSERT INTO release_pull_related (release_id, field, snapshot_id)
                SELECT $1, $2, snapshot_id FROM unnest($3::bigint[]) AS snapshot_id
                "#,
                release_id,
                field as Field,
                related,
            )
            .execute(&mut *db)
            .await?;
        }
    }
    Ok(())
}

// --- Pulling ---

/// Which fields to pull: `"all"`, or a list of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
#[schema(as = PullSelection)]
pub enum Selection {
    All(AllFields),
    Some(Vec<Field>),
}

/// `"all"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = PullAllFields)]
pub enum AllFields {
    All,
}

impl Selection {
    /// The fields, each once, in [`Field::ALL`]'s order.
    pub fn fields(&self) -> Vec<Field> {
        match self {
            Self::All(_) => Field::ALL.to_vec(),
            Self::Some(fields) => {
                let chosen: HashSet<Field> = fields.iter().copied().collect();
                Field::ALL
                    .into_iter()
                    .filter(|field| chosen.contains(field))
                    .collect()
            }
        }
    }
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(all) if all == "all" => Ok(Self::All(AllFields::All)),
            serde_json::Value::Array(_) => serde_json::from_value(value)
                .map(Self::Some)
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom(
                "fields is \"all\" or a list of fields, such as [\"title\", \"tracklist\"]",
            )),
        }
    }
}

/// What a pull or a create from a source changed besides the Release.
#[derive(Debug, Default)]
pub struct Pulled {
    /// The Artists made for the source's artists.
    pub created_artists: Vec<i64>,
    /// Existing Artists given the source's ID because MusicBrainz ties it to
    /// the ID they had from the other source (#399).
    pub linked_artists: Vec<i64>,
}

impl Pulled {
    /// Every Artist the pull made or changed, for `artist_changed`.
    pub fn changed_artists(&self) -> impl Iterator<Item = i64> + '_ {
        self.created_artists
            .iter()
            .chain(&self.linked_artists)
            .copied()
    }
}

/// Pull `fields` of the Release from `snapshot` (one of its own) and its
/// `related` snapshots, in one transaction, and record the pulls.
/// `NotFound` without the Release; `BadRequest` when a value doesn't fit
/// (as for a `PUT`); `Conflict` when the tracklist would lose a Medium that
/// Copies have Discs of.
pub async fn apply(
    db: &PgPool,
    musicbrainz: &musicbrainz::MusicBrainz,
    user: &User,
    release_id: i64,
    snapshot: &Snapshot,
    related: &[Snapshot],
    fields: &[Field],
) -> Result<(Release, Pulled), ApiError> {
    let prepared = Prepared::new(db, musicbrainz, snapshot, related, fields).await?;
    history::set_run(history::Run::Pull);
    let mut tx = db.begin().await?;
    let (release, pulled) = apply_in(&mut tx, user, release_id, &prepared).await?;
    tx.commit().await?;
    Ok((release, pulled))
}

/// A pull from one source, worked out before its transaction: the source's
/// side, the fields in the order they apply, and what MusicBrainz said of
/// the artists it may make, which is asked at its own pace.
pub struct Prepared<'a> {
    snapshot: &'a Snapshot,
    related: &'a [Snapshot],
    upstream: Upstream,
    fields: Vec<Field>,
    others: OtherLinks,
}

impl<'a> Prepared<'a> {
    pub async fn new(
        db: &PgPool,
        musicbrainz: &musicbrainz::MusicBrainz,
        snapshot: &'a Snapshot,
        related: &'a [Snapshot],
        fields: &[Field],
    ) -> Result<Self, ApiError> {
        let upstream = upstream(snapshot, related)?;
        // In Field::ALL's order, so the tracklist's Variants apply to the
        // tracklist as pulled.
        let fields: Vec<Field> = Field::ALL
            .into_iter()
            .filter(|field| fields.contains(field))
            .collect();
        let others = other_links(db, musicbrainz, &needed(&upstream, &fields)).await?;
        Ok(Self {
            snapshot,
            related,
            upstream,
            fields,
            others,
        })
    }
}

/// The artists pulling `fields` may need an Artist for.
fn needed<'u>(upstream: &'u Upstream, fields: &[Field]) -> Vec<&'u UpstreamArtist> {
    let mut needed: Vec<&UpstreamArtist> = Vec::new();
    if fields.contains(&Field::ArtistCredit) {
        needed.extend(upstream.release_artists());
    }
    if fields.contains(&Field::Tracklist) {
        needed.extend(upstream.track_artists());
    }
    needed
}

/// Pull `prepared`'s fields into the Release `release_id` inside the
/// caller's transaction, which locks it: [`apply`]'s work, which a pull
/// from both sources does once per source (#862).
pub async fn apply_in(
    tx: &mut PgConnection,
    user: &User,
    release_id: i64,
    prepared: &Prepared<'_>,
) -> Result<(Release, Pulled), ApiError> {
    let Prepared {
        snapshot,
        related,
        upstream,
        fields,
        others,
    } = prepared;
    let (snapshot, related) = (*snapshot, *related);
    let needed = needed(upstream, fields);
    sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = $1 FOR UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let current = releases::load(&mut *tx, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    let (artists, created_artists, linked_artists) =
        Artists::find_or_create(&mut *tx, &needed, others).await?;

    let mut input = ReleaseInput::from(&current);
    for field in fields {
        match field {
            Field::Title => {
                input.title = input
                    .title
                    .with_original(upstream.title.original())
                    .unwrap_or_else(|_| text(upstream.title.original()));
            }
            Field::TitleVariants => input.title = with_variants(&input.title, &upstream.title),
            Field::ArtistCredit => {
                let mut credit = credit_input(&upstream.artist_credit, &artists, false)?;
                keep_credited_variants(&mut credit, &input.artist_credit);
                input.artist_credit = credit;
            }
            Field::Date => input.date = upstream.date.clone(),
            Field::Label | Field::CatalogueNumber => {
                let labels = input.labels.get_or_insert_with(|| current.labels.clone());
                let mut main = labels.first().cloned().unwrap_or_default();
                let theirs = upstream.main_label();
                if *field == Field::Label {
                    main.label = theirs.label;
                } else {
                    main.catalogue_number = theirs.catalogue_number;
                }
                *labels = releases::with_main_label(labels, main);
            }
            Field::Labels => input.labels = Some(upstream.labels.clone()),
            Field::Barcode => input.barcode = upstream.barcode.clone(),
            Field::Country => input.country = upstream.country.clone(),
            Field::Genre => {
                let genres = input.genres.get_or_insert_with(|| current.genres.clone());
                *genres = releases::with_main_genre(genres, upstream.genres.first().cloned());
            }
            Field::Genres => input.genres = Some(upstream.genres.clone()),
            Field::ReleaseType => input.release_type = upstream.release_type,
            Field::Packaging => input.packaging = Some(upstream.packaging),
            Field::ComesWith => input.comes_with = Some(Some(upstream.comes_with.clone())),
            Field::Status => input.status = Some(upstream.status),
            Field::OriginalDate => input.original_date = Some(upstream.original_date.clone()),
            Field::Tracklist => input.media = tracklist(&current, upstream, &artists)?,
            Field::Formats => {
                for medium in &mut input.media {
                    if let Some(theirs) = usize::try_from(medium.position - 1)
                        .ok()
                        .and_then(|index| upstream.media.get(index))
                    {
                        medium.format = Some(theirs.format);
                    }
                }
            }
            Field::TracklistVariants => {}
            // After the tracklist, so pulled with it they line up.
            Field::Isrcs => isrcs(&mut input.media, upstream),
        }
    }
    // MusicBrainz's IDs follow whatever is pulled from the release it is
    // linked to: its release group, and each Track's from the source's
    // track at its position. A Track with no counterpart keeps its own.
    if current
        .musicbrainz_id
        .is_some_and(|id| snapshot.is_of(&ExternalId::MusicBrainz(id)))
    {
        input.musicbrainz_group = Some(upstream.musicbrainz_release_group_id);
        musicbrainz_ids(&mut input.media, upstream);
    }
    // The Variants last, so they go on the credit and tracklist as pulled.
    if fields.contains(&Field::TitleVariants) || fields.contains(&Field::TracklistVariants) {
        let named: Vec<&UpstreamArtist> = upstream
            .release_artists()
            .chain(upstream.track_artists())
            .collect();
        let found = Artists::find(&mut *tx, &named).await?;
        if fields.contains(&Field::TitleVariants) {
            credit_variants(&mut input.artist_credit, &upstream.artist_credit, &found);
        }
        if fields.contains(&Field::TracklistVariants) {
            tracklist_variants(&mut input.media, upstream, &found);
        }
    }
    let release = releases::replace(&mut *tx, user, release_id, &input, releases::Expected::Any)
        .await?
        .ok_or(ApiError::NotFound)?;
    record(
        &mut *tx,
        release_id,
        snapshot.source,
        snapshot.id,
        &ids(related),
        fields,
    )
    .await?;
    Ok((
        release,
        Pulled {
            created_artists,
            linked_artists,
        },
    ))
}

/// Give each Track in `media` the MusicBrainz IDs of `upstream`'s track at
/// its position, where it has one.
fn musicbrainz_ids(media: &mut [MediumInput], upstream: &Upstream) {
    for medium in media {
        let Some(theirs) = usize::try_from(medium.position - 1)
            .ok()
            .and_then(|index| upstream.media.get(index))
        else {
            continue;
        };
        for track in &mut medium.tracks {
            if let Some(ids) = usize::try_from(track.position - 1)
                .ok()
                .and_then(|index| theirs.tracks.get(index))
                .and_then(|theirs| theirs.musicbrainz)
            {
                track.musicbrainz = Some(ids);
            }
        }
    }
}

/// Each Track's ISRCs from the source's track at its position, when the
/// source has ISRCs and the Media and their Tracks line up with its; left
/// alone otherwise, as the diff's warning says (#861).
fn isrcs(media: &mut [MediumInput], upstream: &Upstream) {
    let lines_up = media.len() == upstream.media.len()
        && media.iter().all(|medium| {
            usize::try_from(medium.position - 1)
                .ok()
                .and_then(|index| upstream.media.get(index))
                .is_some_and(|theirs| theirs.tracks.len() == medium.tracks.len())
        });
    if !upstream.offers_isrcs() || !lines_up {
        return;
    }
    for medium in media {
        let theirs = &upstream.media[usize::try_from(medium.position - 1).unwrap_or_default()];
        for track in &mut medium.tracks {
            if let Some(isrcs) = usize::try_from(track.position - 1)
                .ok()
                .and_then(|index| theirs.tracks.get(index))
                .and_then(|theirs| theirs.isrcs.clone())
            {
                track.isrcs = Some(isrcs);
            }
        }
    }
}

/// The Release's Media with the source's tracklist, matched by position
/// (see the module docs).
fn tracklist(
    current: &Release,
    upstream: &Upstream,
    artists: &Artists,
) -> Result<Vec<MediumInput>, ApiError> {
    upstream
        .media
        .iter()
        .zip(1i64..)
        .map(|(medium, position)| {
            let ours = current
                .media
                .iter()
                .find(|ours| i64::from(ours.position) == position);
            let title = match (
                medium.title.as_ref(),
                ours.and_then(|ours| ours.title.as_ref()),
            ) {
                (Some(theirs), Some(ours)) => Some(
                    ours.with_original(theirs.original())
                        .unwrap_or_else(|_| text(theirs.original())),
                ),
                (Some(theirs), None) => Some(text(theirs.original())),
                (None, ours) => ours.cloned(),
            };
            let mut disc_ids = ours.map_or_else(Vec::new, |ours| ours.disc_ids.clone());
            disc_ids.extend(medium.disc_ids.iter().cloned());
            disc_ids.sort();
            disc_ids.dedup();
            let tracks = medium
                .tracks
                .iter()
                .zip(1i64..)
                .map(|(track, position)| {
                    let ours = ours.and_then(|ours| {
                        ours.tracks
                            .iter()
                            .find(|ours| i64::from(ours.position) == position)
                    });
                    let title = track.title.original();
                    Ok(TrackInput {
                        id: ours.map(|ours| ours.id),
                        position,
                        number: Some(track.number.clone()),
                        title: ours.map_or_else(
                            || text(title),
                            |ours| {
                                ours.title
                                    .with_original(title)
                                    .unwrap_or_else(|_| text(title))
                            },
                        ),
                        artist_credit: match track.artist_credit.as_deref() {
                            Some(credit) => {
                                let mut credit = credit_input(credit, artists, false)?;
                                if let Some(before) =
                                    ours.and_then(|ours| ours.artist_credit.as_ref())
                                {
                                    keep_credited_variants(&mut credit, &before.to_input());
                                }
                                Some(credit)
                            }
                            None => None,
                        },
                        length_ms: track.length_ms,
                        musicbrainz_recording_id: None,
                        musicbrainz_track_id: None,
                        musicbrainz: None,
                        // A kept Track keeps its own: that is the ISRCs field.
                        isrcs: None,
                    })
                })
                .collect::<Result<_, ApiError>>()?;
            Ok(MediumInput {
                id: ours.map(|ours| ours.id),
                position,
                title,
                // A Medium kept keeps its own (that is the Formats field); a
                // new one is the source's.
                format: match ours {
                    Some(_) => None,
                    None => Some(medium.format),
                },
                disc_ids,
                tracks,
            })
        })
        .collect()
}

/// Set the source's Variants of each Medium's and Track's title on `media`,
/// and of the names their own Artist credits credit, Media matched by
/// position and Tracks by [`matching`] (see the module docs).
fn tracklist_variants(media: &mut [MediumInput], upstream: &Upstream, artists: &Artists) {
    for medium in media {
        let Some(theirs) = usize::try_from(medium.position - 1)
            .ok()
            .and_then(|index| upstream.media.get(index))
        else {
            continue;
        };
        if let (Some(ours), Some(theirs)) = (&mut medium.title, &theirs.title) {
            *ours = with_variants(ours, theirs);
        }
        let our_keys: Vec<matching::Track<'_>> = medium
            .tracks
            .iter()
            .map(|track| matching::Track {
                position: track.position,
                title: track.title.original(),
                length_ms: track.length_ms,
            })
            .collect();
        let their_keys: Vec<matching::Track<'_>> = theirs
            .tracks
            .iter()
            .zip(1..)
            .map(|(track, position)| matching::Track {
                position,
                title: track.title.original(),
                length_ms: track.length_ms,
            })
            .collect();
        let pairs = matching::tracks(&our_keys, &their_keys).pairs;
        for (ours, position) in pairs {
            let Some(theirs) = usize::try_from(position - 1)
                .ok()
                .and_then(|index| theirs.tracks.get(index))
            else {
                continue;
            };
            if let Some(track) = medium
                .tracks
                .iter_mut()
                .find(|track| track.position == ours)
            {
                track.title = with_variants(&track.title, &theirs.title);
                if let (Some(ours), Some(theirs)) =
                    (&mut track.artist_credit, &theirs.artist_credit)
                {
                    credit_variants(ours, theirs, artists);
                }
            }
        }
    }
}

/// A source's release as fetched, to create a Release from or link one
/// to: the document, the documents of the releases it relates to
/// (MusicBrainz's pseudo-releases, for Variants), and the Release they
/// map to.
#[derive(Debug, Clone)]
pub struct Fetched {
    pub external_id: ExternalId,
    pub raw: serde_json::Value,
    /// MusicBrainz's pseudo-releases, or a Discogs release's master.
    pub related: Vec<(Document, serde_json::Value)>,
    /// With a warning for each pseudo-release MusicBrainz no longer has.
    pub upstream: Upstream,
}

/// Fetch the release `external_id` names, and a MusicBrainz release's
/// pseudo-releases, asking Discogs with the token `discogs_token` gives
/// (awaited only for a Discogs release). `BadRequest` for a MusicBrainz
/// pseudo-release, naming the release it translates; `NotFound` when the
/// source has no such release.
pub async fn fetch(
    state: &AppState,
    external_id: &ExternalId,
    discogs_token: impl Future<Output = Result<discogs::Token, ApiError>>,
) -> Result<Fetched, ApiError> {
    match *external_id {
        ExternalId::Discogs(id) => {
            let token = discogs_token.await?;
            let fetched = state.discogs.release(&token, id).await?;
            let master = discogs::fetch_master(&state.discogs, &token, &fetched.parsed).await;
            Ok(Fetched {
                external_id: *external_id,
                upstream: discogs::mapping::upstream(
                    &fetched.parsed,
                    master.as_ref().map(|(_, master)| &master.parsed),
                ),
                raw: fetched.raw,
                related: master
                    .into_iter()
                    .map(|(id, master)| (Document::DiscogsMaster(id), master.raw))
                    .collect(),
            })
        }
        ExternalId::MusicBrainz(id) => {
            let fetched = state.musicbrainz.release(id).await?;
            if let Some(original) = musicbrainz::pseudo_release_of(&fetched.parsed) {
                return Err(ApiError::BadRequest(format!(
                    "MusicBrainz release {id} is a pseudo-release of {original}: create the \
                     Release from that one, and its Variants come from this one"
                )));
            }
            let (pseudo_releases, missing) =
                musicbrainz::fetch_pseudo_releases(&state.musicbrainz, &fetched.parsed).await?;
            let documents: Vec<_> = pseudo_releases
                .iter()
                .map(|(_, pseudo)| pseudo.parsed.clone())
                .collect();
            let mut upstream = musicbrainz::mapping::upstream(&fetched.parsed, &documents);
            upstream.warnings.extend(missing);
            Ok(Fetched {
                external_id: *external_id,
                upstream,
                raw: fetched.raw,
                related: pseudo_releases
                    .into_iter()
                    .map(|(id, pseudo)| (ExternalId::MusicBrainz(id).into(), pseudo.raw))
                    .collect(),
            })
        }
    }
}

/// Create a Release from what a source says, linked to the source's
/// release, keeping `raw` (the source's document) as its first snapshot,
/// and `related` (the documents of the releases it relates to, such as
/// MusicBrainz's pseudo-releases) as theirs, and recording every field as
/// pulled from them. In one transaction, with the Artists it needs.
/// `Conflict` when a Release is already linked to that release;
/// `BadRequest` when a value doesn't fit.
pub async fn create(
    db: &PgPool,
    musicbrainz: &musicbrainz::MusicBrainz,
    external_id: &ExternalId,
    raw: &serde_json::Value,
    related: &[(Document, serde_json::Value)],
    upstream: &Upstream,
) -> Result<(Release, Pulled), ApiError> {
    let others = upstream_other_links(db, musicbrainz, upstream).await?;
    let mut tx = db.begin().await?;
    let created = create_in(&mut tx, external_id, raw, related, upstream, &others).await?;
    tx.commit().await?;
    Ok(created)
}

/// [`other_links`] for every artist `upstream` credits, as [`create`] needs.
pub async fn upstream_other_links(
    db: &PgPool,
    musicbrainz: &musicbrainz::MusicBrainz,
    upstream: &Upstream,
) -> Result<OtherLinks, ApiError> {
    let needed: Vec<&UpstreamArtist> = upstream
        .release_artists()
        .chain(upstream.track_artists())
        .collect();
    other_links(db, musicbrainz, &needed).await
}

/// [`create`] inside the caller's transaction, with `others` from
/// [`upstream_other_links`], asked before it began.
pub(crate) async fn create_in(
    tx: &mut PgConnection,
    external_id: &ExternalId,
    raw: &serde_json::Value,
    related: &[(Document, serde_json::Value)],
    upstream: &Upstream,
    others: &OtherLinks,
) -> Result<(Release, Pulled), ApiError> {
    history::set_run(history::Run::Pull);
    let needed: Vec<&UpstreamArtist> = upstream
        .release_artists()
        .chain(upstream.track_artists())
        .collect();
    let (artists, created_artists, linked_artists) =
        Artists::find_or_create(tx, &needed, others).await?;
    let (musicbrainz_id, discogs_id) = match *external_id {
        ExternalId::MusicBrainz(id) => (Some(id), None),
        ExternalId::Discogs(id) => (None, Some(id)),
    };
    let input = ReleaseInput {
        title: upstream.title.clone(),
        artist_credit: credit_input(&upstream.artist_credit, &artists, true)?,
        date: upstream.date.clone(),
        labels: Some(upstream.labels.clone()),
        label: None,
        catalogue_number: None,
        barcode: upstream.barcode.clone(),
        country: upstream.country.clone(),
        genres: Some(upstream.genres.clone()),
        genre: None,
        release_type: upstream.release_type,
        packaging: Some(upstream.packaging),
        comes_with: Some(Some(upstream.comes_with.clone())),
        status: Some(upstream.status),
        original_date: Some(upstream.original_date.clone()),
        notes: None,
        musicbrainz_id,
        discogs_id,
        musicbrainz_release_group_id: None,
        musicbrainz_group: Some(upstream.musicbrainz_release_group_id),
        media: upstream
            .media
            .iter()
            .zip(1..)
            .map(|(medium, position)| {
                Ok(MediumInput {
                    id: None,
                    position,
                    title: medium.title.clone(),
                    format: Some(medium.format),
                    disc_ids: medium.disc_ids.clone(),
                    tracks: medium
                        .tracks
                        .iter()
                        .zip(1..)
                        .map(|(track, position)| {
                            Ok(TrackInput {
                                id: None,
                                position,
                                number: Some(track.number.clone()),
                                title: track.title.clone(),
                                artist_credit: track
                                    .artist_credit
                                    .as_deref()
                                    .map(|credit| credit_input(credit, &artists, true))
                                    .transpose()?,
                                length_ms: track.length_ms,
                                musicbrainz_recording_id: None,
                                musicbrainz_track_id: None,
                                musicbrainz: track.musicbrainz,
                                // An import sets them all, as it does the IDs.
                                isrcs: track.isrcs.clone(),
                            })
                        })
                        .collect::<Result<_, ApiError>>()?,
                })
            })
            .collect::<Result<_, ApiError>>()?,
    };
    let release = releases::create(&mut *tx, &input).await?;
    let snapshot_id = snapshots::store(&mut *tx, release.id, external_id, raw)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut related_ids = Vec::with_capacity(related.len());
    for (id, raw) in related {
        related_ids.push(
            snapshots::store_document(&mut *tx, release.id, id, raw)
                .await?
                .ok_or(ApiError::NotFound)?,
        );
    }
    related_ids.sort_unstable();
    record(
        tx,
        release.id,
        external_id.source(),
        snapshot_id,
        &related_ids,
        &Field::ALL,
    )
    .await?;
    Ok((
        release,
        Pulled {
            created_artists,
            linked_artists,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credits_are_paired_entry_by_entry_by_artist() {
        let pairs = |ours: &[Option<u8>], theirs: &[Option<u8>]| pair_by_artist(ours, theirs);
        // Wherever they are.
        assert_eq!(
            pairs(&[Some(1), Some(2)], &[Some(2), Some(1)]),
            [Some(1), Some(0)]
        );
        // The nth time to the nth time.
        assert_eq!(
            pairs(&[Some(1), Some(2), Some(1)], &[Some(1), Some(1), Some(2)]),
            [Some(0), Some(2), Some(1)]
        );
        // Credited as often, or not at all; and nothing without an artist.
        assert_eq!(
            pairs(&[Some(1), Some(1), Some(3), None], &[Some(1), None]),
            [None, None, None, None]
        );
    }
}
