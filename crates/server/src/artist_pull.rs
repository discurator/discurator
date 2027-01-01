//! Pulling an Artist's details from its Snapshots (#868, ADR 0020), as a
//! Release's combined Pull does ([`crate::pull::combined`]): the Artist's
//! values beside each source it is linked to, per field, and a Pull that
//! picks each field's source. One Change set per Pull.
//!
//! The fields are [`ArtistField`]: the sort name and the details (#867),
//! all from MusicBrainz's artist (`sort-name`, `type`, `area.name`,
//! `country`, `life-span`, `disambiguation`). Discogs has none of them, so
//! its side is shown but missing everywhere.
//!
//! Each field remembers the Snapshot it was last pulled from
//! (`artist_pulls`), so "changed upstream" compares the source's value then
//! with now, and that Snapshot can't be deleted while it is.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{
    AppState, artist_snapshots,
    artists::{self, Artist, ArtistInput, ArtistType},
    auth::User,
    discogs,
    error::ApiError,
    history, musicbrainz,
    pull::combined::{Comparison, SourceField},
    releases::PartialDate,
    snapshots::{Snapshot, SnapshotInfo, Source},
};

/// A field of an Artist that can be pulled.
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
#[sqlx(type_name = "artist_field", rename_all = "snake_case")]
pub enum ArtistField {
    SortName,
    ArtistType,
    Area,
    Country,
    BeginDate,
    EndDate,
    Disambiguation,
}

impl ArtistField {
    /// Every field, in the order the diff lists them.
    pub const ALL: [Self; 7] = [
        Self::SortName,
        Self::ArtistType,
        Self::Area,
        Self::Country,
        Self::BeginDate,
        Self::EndDate,
        Self::Disambiguation,
    ];
}

/// An Artist's pullable values, as it has them or as a source would.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistValues {
    pub sort_name: Option<String>,
    pub artist_type: Option<ArtistType>,
    pub area: Option<String>,
    pub country: Option<String>,
    pub begin_date: Option<PartialDate>,
    pub end_date: Option<PartialDate>,
    pub disambiguation: Option<String>,
}

impl ArtistValues {
    pub(crate) fn of(artist: &Artist) -> Self {
        Self {
            sort_name: Some(artist.sort_name.clone()),
            artist_type: artist.artist_type,
            area: artist.area.clone(),
            country: artist.country.clone(),
            begin_date: artist.begin_date.clone(),
            end_date: artist.end_date.clone(),
            disambiguation: artist.disambiguation.clone(),
        }
    }

    /// What a source's document says.
    pub(crate) fn upstream(snapshot: &Snapshot) -> Result<Self, ApiError> {
        match snapshot.source {
            // Discogs has none of these.
            Source::Discogs => Ok(Self::default()),
            Source::MusicBrainz => {
                let artist: musicbrainz::model::Artist =
                    serde_json::from_value(snapshot.payload.clone())
                        .map_err(|error| ApiError::Internal(error.into()))?;
                let text = |value: &Option<String>| {
                    value
                        .as_deref()
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                };
                let date = |value: &Option<String>| {
                    value
                        .as_deref()
                        .and_then(|date| PartialDate::parse(date.trim()).ok())
                };
                let life_span = artist.life_span.as_ref();
                Ok(Self {
                    sort_name: text(&artist.sort_name),
                    artist_type: artist
                        .kind
                        .as_deref()
                        .and_then(ArtistType::from_musicbrainz),
                    area: artist.area.as_ref().and_then(|area| text(&area.name)),
                    country: text(&artist.country)
                        .filter(|code| {
                            code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())
                        })
                        .map(|code| code.to_ascii_uppercase()),
                    begin_date: life_span.and_then(|span| date(&span.begin)),
                    end_date: life_span.and_then(|span| date(&span.end)),
                    disambiguation: text(&artist.disambiguation),
                })
            }
        }
    }

    pub(crate) fn get(&self, field: ArtistField) -> serde_json::Value {
        let value = match field {
            ArtistField::SortName => serde_json::to_value(&self.sort_name),
            ArtistField::ArtistType => serde_json::to_value(self.artist_type),
            ArtistField::Area => serde_json::to_value(&self.area),
            ArtistField::Country => serde_json::to_value(&self.country),
            ArtistField::BeginDate => serde_json::to_value(&self.begin_date),
            ArtistField::EndDate => serde_json::to_value(&self.end_date),
            ArtistField::Disambiguation => serde_json::to_value(&self.disambiguation),
        };
        value.unwrap_or_default()
    }
}

/// Where a field was last pulled from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = ArtistPulledFrom)]
pub struct PulledFrom {
    pub source: Source,
    pub snapshot_id: i64,
    pub pulled_at: DateTime<Utc>,
}

/// One source's side of an Artist's diff.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ArtistPullSide {
    pub source: Source,
    /// The source's ID for the artist the Artist is linked to.
    pub external_id: String,
    /// The Snapshot this side is from: pull with its id to pull exactly
    /// this.
    pub snapshot: SnapshotInfo,
    pub upstream: ArtistValues,
}

/// One field of an Artist's diff.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ArtistPullField {
    pub field: ArtistField,
    /// Where it was last pulled from, if it ever was.
    pub pulled: Option<PulledFrom>,
    /// MusicBrainz's side; `null` when the Artist isn't linked there.
    pub musicbrainz: Option<SourceField>,
    /// Discogs'; `null` when the Artist isn't linked there.
    pub discogs: Option<SourceField>,
}

/// A source the Artist is linked to that didn't answer when it had to be
/// fetched (#991).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistPullFailedSource {
    pub source: Source,
    /// Why, for people: busy, unreachable, no such artist any more, or a
    /// Discogs token refused or missing.
    #[schema(
        example = "no Collection is linked to a Discogs account: link one to ask Discogs with its token"
    )]
    pub reason: String,
}

/// An Artist beside its sources, field by field.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ArtistPullDiff {
    pub current: ArtistValues,
    pub musicbrainz: Option<ArtistPullSide>,
    pub discogs: Option<ArtistPullSide>,
    pub fields: Vec<ArtistPullField>,
    /// The sources the Artist is linked to that didn't answer (#991): each
    /// is `null` above, as if it weren't linked, and fetching it again
    /// (`POST /api/artists/{id}/snapshots`) and comparing again tries it
    /// again. Empty when every linked source answered. Only when none
    /// answered is the comparison an error.
    pub failed: Vec<ArtistPullFailedSource>,
}

/// Which source to pull an Artist's field from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ArtistPick {
    MusicBrainz,
    Discogs,
}

/// What an Artist's Pull takes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"picks": {"artist_type": "musicbrainz", "begin_date": "musicbrainz"}}))]
pub struct ArtistPullRequest {
    /// For each field to pull, where from; those left out keep the Artist's.
    pub picks: BTreeMap<ArtistField, ArtistPick>,
    #[serde(default)]
    pub musicbrainz_snapshot_id: Option<i64>,
    #[serde(default)]
    pub discogs_snapshot_id: Option<i64>,
}

/// The snapshot of `source`'s artist to compare with: `snapshot_id`, or the
/// newest, fetched first when there is none. `None` when the Artist isn't
/// linked there.
async fn snapshot_of(
    state: &AppState,
    user: &User,
    artist: &Artist,
    source: Source,
    snapshot_id: Option<i64>,
) -> Result<Option<Snapshot>, ApiError> {
    let external_id = match source {
        Source::MusicBrainz => artist.musicbrainz_id.map(|id| id.hyphenated().to_string()),
        Source::Discogs => artist.discogs_id.map(|id| id.to_string()),
    };
    let Some(external_id) = external_id else {
        if snapshot_id.is_some() {
            return Err(ApiError::BadRequest(format!(
                "the Artist isn't linked to a {} artist",
                source.name()
            )));
        }
        return Ok(None);
    };
    if let Some(id) = snapshot_id {
        let snapshot = artist_snapshots::get(&state.db, artist.id, id)
            .await?
            .ok_or_else(|| {
                ApiError::Conflict(format!(
                    "the Artist has no Snapshot {id} any more: compare again"
                ))
            })?;
        if snapshot.source != source || snapshot.external_id != external_id {
            return Err(ApiError::BadRequest(format!(
                "Snapshot {id} isn't of the {} artist the Artist is linked to",
                source.name()
            )));
        }
        return Ok(Some(snapshot));
    }
    if let Some(snapshot) =
        artist_snapshots::latest(&state.db, artist.id, source, &external_id).await?
    {
        return Ok(Some(snapshot));
    }
    match source {
        Source::MusicBrainz => {
            let mbid = artist.musicbrainz_id.ok_or(ApiError::NotFound)?;
            artist_snapshots::fetch_musicbrainz(&state.db, &state.musicbrainz, artist.id, mbid)
                .await?;
        }
        Source::Discogs => {
            let id = artist.discogs_id.ok_or(ApiError::NotFound)?;
            let token = discogs::accounts::token_for(state, user, None).await?;
            artist_snapshots::fetch_discogs(&state.db, &state.discogs, &token, artist.id, id)
                .await?;
        }
    }
    Ok(artist_snapshots::latest(&state.db, artist.id, source, &external_id).await?)
}

/// The latest pull of each of the Artist's fields.
async fn pulls(
    db: &PgPool,
    artist_id: i64,
) -> sqlx::Result<BTreeMap<ArtistField, (PulledFrom, Snapshot)>> {
    let rows = sqlx::query!(
        r#"
        SELECT p.field AS "field: ArtistField", p.pulled_at, s.id, s.source AS "source: Source",
               s.external_id, s.fetched_at, s.checked_at, s.payload
        FROM artist_pulls p JOIN artist_snapshots s ON s.id = p.snapshot_id
        WHERE p.artist_id = $1
        "#,
        artist_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.field,
                (
                    PulledFrom {
                        source: row.source,
                        snapshot_id: row.id,
                        pulled_at: row.pulled_at,
                    },
                    Snapshot {
                        id: row.id,
                        source: row.source,
                        external_id: row.external_id,
                        fetched_at: row.fetched_at,
                        checked_at: row.checked_at,
                        payload: row.payload,
                    },
                ),
            )
        })
        .collect())
}

/// The Artist `artist_id` beside each source it is linked to.
pub async fn diff(
    state: &AppState,
    user: &User,
    artist_id: i64,
    musicbrainz_snapshot_id: Option<i64>,
    discogs_snapshot_id: Option<i64>,
) -> Result<ArtistPullDiff, ApiError> {
    let artist = artists::get(&state.db, artist_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let current = ArtistValues::of(&artist);
    let pulls = pulls(&state.db, artist_id).await?;
    let mut sides: Vec<(Source, Snapshot, ArtistValues)> = Vec::new();
    let mut failed: Vec<(Source, ApiError)> = Vec::new();
    for (source, snapshot_id) in [
        (Source::MusicBrainz, musicbrainz_snapshot_id),
        (Source::Discogs, discogs_snapshot_id),
    ] {
        match snapshot_of(state, user, &artist, source, snapshot_id).await {
            Ok(Some(snapshot)) => {
                let upstream = ArtistValues::upstream(&snapshot)?;
                sides.push((source, snapshot, upstream));
            }
            Ok(None) => {}
            // Fetched, since none was named: the source's answer. The
            // comparison goes on with the other (#991), as a Release's does.
            Err(error) if snapshot_id.is_none() && !matches!(error, ApiError::Internal(_)) => {
                failed.push((source, error));
            }
            Err(error) => return Err(error),
        }
    }
    if sides.is_empty() && !failed.is_empty() {
        return Err(failed.remove(0).1);
    }
    let failed = failed
        .into_iter()
        .map(|(source, error)| {
            tracing::warn!(
                artist = artist_id,
                source = source.name(),
                error = ?error,
                "a source didn't answer, so the Artist's Pull goes on without it"
            );
            ArtistPullFailedSource {
                source,
                reason: match error {
                    ApiError::NotFound => format!("{} has no such artist", source.name()),
                    error => error.to_string(),
                },
            }
        })
        .collect();
    let side = |source: Source, field: ArtistField| -> Option<SourceField> {
        let (_, snapshot, upstream) = sides.iter().find(|(s, ..)| *s == source)?;
        let theirs = upstream.get(field);
        let comparison = if theirs.is_null() {
            Comparison::Missing
        } else if theirs == current.get(field) {
            Comparison::Same
        } else {
            Comparison::Differs
        };
        let changed_upstream = pulls.get(&field).and_then(|(from, then)| {
            (from.source == source && then.external_id == snapshot.external_id).then(|| {
                then.id != snapshot.id
                    && ArtistValues::upstream(then)
                        .map(|then| then.get(field) != theirs)
                        .unwrap_or(true)
            })
        });
        Some(SourceField {
            comparison,
            changed_upstream,
        })
    };
    let fields = ArtistField::ALL
        .into_iter()
        .map(|field| ArtistPullField {
            field,
            pulled: pulls.get(&field).map(|(from, _)| from.clone()),
            musicbrainz: side(Source::MusicBrainz, field),
            discogs: side(Source::Discogs, field),
        })
        .collect();
    let side_of = |source: Source| -> Result<Option<ArtistPullSide>, ApiError> {
        let Some((_, snapshot, upstream)) = sides.iter().find(|(s, ..)| *s == source) else {
            return Ok(None);
        };
        Ok(Some(ArtistPullSide {
            source,
            external_id: snapshot.external_id.clone(),
            snapshot: SnapshotInfo {
                id: snapshot.id,
                source,
                external_id: snapshot.external_id.clone(),
                fetched_at: snapshot.fetched_at,
                checked_at: snapshot.checked_at,
                latest: true,
            },
            upstream: upstream.clone(),
        }))
    };
    Ok(ArtistPullDiff {
        musicbrainz: side_of(Source::MusicBrainz)?,
        discogs: side_of(Source::Discogs)?,
        current,
        fields,
        failed,
    })
}

/// Pull `request`'s picks into the Artist `artist_id`: one Change set.
pub async fn pull(
    state: &AppState,
    user: &User,
    artist_id: i64,
    request: &ArtistPullRequest,
) -> Result<(), ApiError> {
    if request.picks.is_empty() {
        return Err(ApiError::BadRequest(
            "pick at least one field to pull".to_owned(),
        ));
    }
    let artist = artists::get(&state.db, artist_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut sides: Vec<(Source, Snapshot, ArtistValues)> = Vec::new();
    for (source, pick, snapshot_id) in [
        (
            Source::MusicBrainz,
            ArtistPick::MusicBrainz,
            request.musicbrainz_snapshot_id,
        ),
        (
            Source::Discogs,
            ArtistPick::Discogs,
            request.discogs_snapshot_id,
        ),
    ] {
        if !request.picks.values().any(|p| *p == pick) {
            continue;
        }
        let snapshot = snapshot_of(state, user, &artist, source, snapshot_id)
            .await?
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "the Artist isn't linked to a {} artist, so nothing can be pulled from it",
                    source.name()
                ))
            })?;
        let upstream = ArtistValues::upstream(&snapshot)?;
        sides.push((source, snapshot, upstream));
    }
    let side = |pick: ArtistPick| {
        let source = match pick {
            ArtistPick::MusicBrainz => Source::MusicBrainz,
            ArtistPick::Discogs => Source::Discogs,
        };
        sides
            .iter()
            .find(|(s, ..)| *s == source)
            .expect("each pick's side was found")
    };
    let mut input = ArtistInput::new(
        artist.name.clone(),
        Some(artist.sort_name.clone()),
        artist.musicbrainz_id,
        artist.discogs_id,
    );
    input.artist_type = Some(artist.artist_type);
    input.area = Some(artist.area.clone());
    input.country = Some(artist.country.clone());
    input.begin_date = Some(artist.begin_date.clone());
    input.end_date = Some(artist.end_date.clone());
    input.disambiguation = Some(artist.disambiguation.clone());
    for (field, pick) in &request.picks {
        let (_, _, theirs) = side(*pick);
        match field {
            // A sort name can't be none: a source without one leaves it.
            ArtistField::SortName => {
                if let Some(sort_name) = &theirs.sort_name {
                    input.sort_name = Some(sort_name.clone());
                }
            }
            ArtistField::ArtistType => input.artist_type = Some(theirs.artist_type),
            ArtistField::Area => input.area = Some(theirs.area.clone()),
            ArtistField::Country => input.country = Some(theirs.country.clone()),
            ArtistField::BeginDate => input.begin_date = Some(theirs.begin_date.clone()),
            ArtistField::EndDate => input.end_date = Some(theirs.end_date.clone()),
            ArtistField::Disambiguation => {
                input.disambiguation = Some(theirs.disambiguation.clone())
            }
        }
    }
    history::set_run(history::Run::Pull);
    let mut tx = state.db.begin().await?;
    artists::replace(&mut *tx, artist_id, &input, crate::revision::Expected::Any)
        .await?
        .ok_or(ApiError::NotFound)?;
    for (field, pick) in &request.picks {
        let (_, snapshot, _) = side(*pick);
        sqlx::query!(
            r#"
            INSERT INTO artist_pulls (artist_id, field, snapshot_id)
            VALUES ($1, $2, $3)
            ON CONFLICT (artist_id, field)
                DO UPDATE SET snapshot_id = EXCLUDED.snapshot_id, pulled_at = now()
            "#,
            artist_id,
            *field as ArtistField,
            snapshot.id,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}
