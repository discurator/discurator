//! A Pull from both sources at once (#862, ADR 0020): for each field, keep
//! the Release's own value, take MusicBrainz's, take Discogs', or for a list
//! field **Combine** them. Nothing is merged by itself, and neither source
//! wins by default.
//!
//! - **The diff** puts the Release's values beside each source it is linked
//!   to (that source's whole [`Diff`], from its newest Snapshot unless told
//!   another, fetched only when it has none), and says for each field
//!   whether each source's value is the Release's, differs, or is missing,
//!   and whether it changed upstream since it was last pulled from there.
//! - **Pulling** takes the picks in one transaction, so a Pull is one
//!   Change set, undone as one: the fields picked from MusicBrainz, then
//!   those from Discogs, as each source's own Pull applies them
//!   ([`super::apply_in`]), then the combined ones.
//! - **Combine** ([`combine_labels`], [`combine_genres`], ISRCs) is the
//!   Release's entries, then MusicBrainz's, then Discogs', without
//!   duplicates, compared as matching compares them: catalogue numbers by
//!   their folded code (`search_code`), labels by prefix, genres ignoring
//!   case, ISRCs exactly. An entry whose catalogue number is one already
//!   there gives its label to that entry when it has none. A combined field
//!   is recorded as pulled from MusicBrainz's Snapshot where the Release is
//!   linked there, else from Discogs'. The diff shows each list's
//!   [`Combination`] before pulling: the list Combine would give, each
//!   entry with where it comes from, and the entries left out as
//!   duplicates. Pulling applies the same one.
//! - **A stale Pull is refused** as a stale save is (`revision`): the diff
//!   carries the Release's `revision`, and a Pull with `If-Match` naming it
//!   fails with 412 when the Release changed since.
//! - **A source that doesn't answer** (#943), when it has no Snapshot and
//!   has to be fetched, doesn't fail the rest: the diff goes on with the
//!   source that did, and lists the other in `failed` with why ([`Failed`]).
//!   A Pull may pick only from a source that answered, and Combine
//!   combines those. Only when no source answers does the diff fail, with
//!   the first one's error. Trying again is fetching that source
//!   (`POST /api/releases/{id}/snapshots`) and comparing again: the other's
//!   Snapshot is kept, so it isn't fetched again.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::{Diff, Field, Prepared, Pulled, Upstream, Values};
use crate::{
    AppState,
    auth::User,
    error::ApiError,
    history, releases,
    releases::{Release, ReleaseInput, ReleaseLabel},
    revision::Expected,
    snapshots::{Snapshot, Source},
};

/// What to pull a field from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = PullPick)]
pub enum Pick {
    MusicBrainz,
    Discogs,
    /// The Release's entries, then each source's, without duplicates: for
    /// `labels`, `genres` and `isrcs` only.
    Combine,
}

/// How a source's value of a field stands beside the Release's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = PullComparison)]
pub enum Comparison {
    /// Pulling it would change nothing.
    Same,
    /// Pulling it would change the Release.
    Differs,
    /// The source has no value for it.
    Missing,
}

/// One source's side of a field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = CombinedPullSource)]
pub struct SourceField {
    pub comparison: Comparison,
    /// Whether the source's value changed since the field was last pulled
    /// from it; `null` unless it was pulled from this source's release.
    pub changed_upstream: Option<bool>,
}

/// One field of a [`CombinedDiff`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = CombinedPullField)]
pub struct CombinedField {
    pub field: Field,
    /// Whether it can be combined: `labels`, `genres`, `isrcs`.
    pub combinable: bool,
    /// MusicBrainz's side; `null` when the Release isn't linked there.
    pub musicbrainz: Option<SourceField>,
    /// Discogs'; `null` when the Release isn't linked there.
    pub discogs: Option<SourceField>,
    /// For a list (`labels`, `genres`, `isrcs`), what Combine would give.
    pub combined: Option<Combination>,
}

/// Where an entry of a combined list comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = PullOrigin)]
pub enum Origin {
    Release,
    MusicBrainz,
    Discogs,
}

impl From<Source> for Origin {
    fn from(source: Source) -> Self {
        match source {
            Source::MusicBrainz => Self::MusicBrainz,
            Source::Discogs => Self::Discogs,
        }
    }
}

/// An entry of a combined list: one of `label`, `genre` or `isrc` is set,
/// by the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullCombinedEntry)]
pub struct CombinedEntry {
    pub origin: Origin,
    /// A Labels entry.
    pub label: Option<ReleaseLabel>,
    /// A genre.
    pub genre: Option<String>,
    /// An ISRC, of the Track at `track` of the Medium at `medium`.
    pub isrc: Option<String>,
    pub medium: Option<i32>,
    pub track: Option<i32>,
    /// For an entry left out, the index in `entries` of the one it
    /// duplicates. A Labels entry left out may have given that one its
    /// label, when it had none.
    pub duplicate_of: Option<i32>,
}

impl CombinedEntry {
    fn new(origin: Origin) -> Self {
        Self {
            origin,
            label: None,
            genre: None,
            isrc: None,
            medium: None,
            track: None,
            duplicate_of: None,
        }
    }
}

/// What Combine would make of a list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = PullCombination)]
pub struct Combination {
    /// The combined list, in order: the Release's entries, then
    /// MusicBrainz's, then Discogs'.
    pub entries: Vec<CombinedEntry>,
    /// The entries left out as duplicates of one in `entries`.
    pub left_out: Vec<CombinedEntry>,
}

/// A source the Release is linked to that didn't answer when it had to be
/// fetched (#943).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = CombinedPullFailedSource)]
pub struct Failed {
    pub source: Source,
    /// Why, for people: busy, unreachable, refused, no such release any
    /// more, or a Discogs token refused or missing.
    #[schema(example = "Discogs refused the token")]
    pub reason: String,
}

/// The Release beside both sources, field by field.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = CombinedPullDiff)]
pub struct CombinedDiff {
    /// The Release's revision, to pull with as `If-Match`.
    pub revision: i64,
    /// The Release's values.
    pub current: Values,
    /// MusicBrainz's side, as its own Pull shows it; `null` when the
    /// Release isn't linked there.
    pub musicbrainz: Option<Diff>,
    /// Discogs' side; `null` when the Release isn't linked there.
    pub discogs: Option<Diff>,
    /// Every field, in the order they are pulled.
    pub fields: Vec<CombinedField>,
    /// The sources the Release is linked to that didn't answer (#943): each
    /// is `null` above, as if it weren't linked, and fetching it again
    /// (`POST /api/releases/{id}/snapshots`) and comparing again tries it
    /// again. Empty when every linked source answered.
    pub failed: Vec<Failed>,
}

/// What a combined Pull takes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = CombinedPullRequest, example = json!({
    "picks": {"title": "musicbrainz", "packaging": "discogs", "labels": "combine"},
}))]
pub struct CombinedRequest {
    /// For each field to pull, where from; the fields left out keep the
    /// Release's own.
    pub picks: BTreeMap<Field, Pick>,
    /// MusicBrainz's Snapshot to pull from, as the diff showed it; left
    /// out, its newest.
    #[serde(default)]
    pub musicbrainz_snapshot_id: Option<i64>,
    /// Discogs' Snapshot to pull from; left out, its newest.
    #[serde(default)]
    pub discogs_snapshot_id: Option<i64>,
}

/// Whether `field` is a list that can be combined.
pub fn combinable(field: Field) -> bool {
    matches!(field, Field::Labels | Field::Genres | Field::Isrcs)
}

/// Whether `values` (a source's) has nothing for `field`.
pub(crate) fn missing(field: Field, values: &Values) -> bool {
    match field {
        Field::Title => false,
        Field::TitleVariants => {
            values.title.variants().len() == 0
                && values.artist_credit.entries.iter().all(|entry| {
                    entry
                        .credited_name
                        .as_ref()
                        .is_none_or(|n| n.variants().len() == 0)
                })
        }
        Field::ArtistCredit => values.artist_credit.entries.is_empty(),
        Field::Date => values.date.is_none(),
        Field::Label => values.label.is_none(),
        Field::CatalogueNumber => values.catalogue_number.is_none(),
        Field::Labels => values.labels.is_empty(),
        Field::Barcode => values.barcode.is_none(),
        Field::Country => values.country.is_none(),
        Field::Genre => values.genre.is_none(),
        Field::Genres => values.genres.is_empty(),
        Field::ReleaseType => values.release_type.is_none(),
        Field::Packaging => values.packaging.is_none(),
        Field::ComesWith => values.comes_with.is_empty(),
        Field::Status => values.status.is_none(),
        Field::OriginalDate => values.original_date.is_none(),
        Field::Tracklist | Field::Formats => values.tracklist.is_empty(),
        Field::TracklistVariants => values.tracklist.iter().all(|medium| {
            medium
                .title
                .as_ref()
                .is_none_or(|t| t.variants().len() == 0)
                && medium
                    .tracks
                    .iter()
                    .all(|track| track.title.variants().len() == 0)
        }),
        Field::Isrcs => {
            !values.offers_isrcs
                || values
                    .tracklist
                    .iter()
                    .all(|medium| medium.tracks.iter().all(|track| track.isrcs.is_empty()))
        }
    }
}

/// One source's side of each field, from its diff.
fn side(diff: &Diff, field: Field) -> Option<SourceField> {
    let entry = diff.fields.iter().find(|entry| entry.field == field)?;
    Some(SourceField {
        comparison: if missing(field, &diff.upstream) {
            Comparison::Missing
        } else if entry.differs {
            Comparison::Differs
        } else {
            Comparison::Same
        },
        changed_upstream: entry.changed_upstream,
    })
}

/// The Release's links, as `(musicbrainz, discogs)`. `NotFound` without it.
async fn links(state: &AppState, release_id: i64) -> Result<(bool, bool), ApiError> {
    let row = sqlx::query!(
        "SELECT musicbrainz_id, discogs_id FROM releases WHERE id = $1",
        release_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok((row.musicbrainz_id.is_some(), row.discogs_id.is_some()))
}

/// Each source's snapshot to compare with or pull from, and its related
/// ones, where the Release is linked there.
struct Sides {
    /// The sources that answered, MusicBrainz first.
    answered: Vec<(Source, Snapshot, Vec<Snapshot>)>,
    /// Those that had no Snapshot and couldn't be fetched, with why.
    failed: Vec<(Source, ApiError)>,
}

impl Sides {
    /// What the diff shows of the sources that failed, logging each.
    fn failed(&self, release_id: i64) -> Vec<Failed> {
        self.failed
            .iter()
            .map(|(source, error)| {
                tracing::warn!(
                    release = release_id,
                    source = source.name(),
                    error = ?error,
                    "a source didn't answer, so the Pull goes on without it"
                );
                Failed {
                    source: *source,
                    reason: reason(*source, error),
                }
            })
            .collect()
    }

    /// Err with the first failure when no source answered.
    fn any(mut self) -> Result<Self, ApiError> {
        if self.answered.is_empty() && !self.failed.is_empty() {
            return Err(self.failed.remove(0).1);
        }
        Ok(self)
    }
}

/// Why `source` didn't answer, for people.
fn reason(source: Source, error: &ApiError) -> String {
    match error {
        ApiError::NotFound => format!("{} has no such release", source.name()),
        error => error.to_string(),
    }
}

/// The snapshot to compare with or pull from for each source the Release is
/// linked to, and its related ones. A source with none named that has to
/// be fetched and fails is in `failed`; anything else wrong is an error.
async fn sides(
    state: &AppState,
    user: &User,
    release_id: i64,
    musicbrainz_snapshot_id: Option<i64>,
    discogs_snapshot_id: Option<i64>,
    fetch: Fetch,
) -> Result<Sides, ApiError> {
    let (musicbrainz, discogs) = links(state, release_id).await?;
    let mut sides = Sides {
        answered: Vec::new(),
        failed: Vec::new(),
    };
    for (source, linked, snapshot_id) in [
        (Source::MusicBrainz, musicbrainz, musicbrainz_snapshot_id),
        (Source::Discogs, discogs, discogs_snapshot_id),
    ] {
        if !linked {
            if snapshot_id.is_some() {
                return Err(ApiError::BadRequest(format!(
                    "the Release isn't linked to a {} release",
                    source.name()
                )));
            }
            continue;
        }
        if fetch == Fetch::Never && snapshot_id.is_none() {
            continue;
        }
        let snapshot = match super::snapshot(state, user, release_id, source, snapshot_id).await {
            Ok(snapshot) => snapshot,
            // Fetched, since none was named: the source's answer.
            Err(error) if snapshot_id.is_none() && !matches!(error, ApiError::Internal(_)) => {
                sides.failed.push((source, error));
                continue;
            }
            Err(error) => return Err(error),
        };
        let related = super::related(&state.db, release_id, &snapshot).await?;
        sides.answered.push((source, snapshot, related.snapshots));
    }
    Ok(sides)
}

/// Whether a source with no Snapshot named is fetched when it has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fetch {
    /// As the endpoints do.
    WhenNone,
    /// Left out instead: only the Snapshots named are read (the Fill-in
    /// pull's, which fetches only when asked to).
    Never,
}

/// The Release `release_id` beside both sources it is linked to.
pub async fn diff(
    state: &AppState,
    user: &User,
    release_id: i64,
    musicbrainz_snapshot_id: Option<i64>,
    discogs_snapshot_id: Option<i64>,
) -> Result<CombinedDiff, ApiError> {
    diff_with(
        state,
        user,
        release_id,
        musicbrainz_snapshot_id,
        discogs_snapshot_id,
        Fetch::WhenNone,
    )
    .await
}

/// [`diff`], with only the Snapshots named: a source without one is left
/// out, as if the Release weren't linked there, and nothing is fetched.
pub(crate) async fn diff_kept(
    state: &AppState,
    user: &User,
    release_id: i64,
    musicbrainz_snapshot_id: Option<i64>,
    discogs_snapshot_id: Option<i64>,
) -> Result<CombinedDiff, ApiError> {
    diff_with(
        state,
        user,
        release_id,
        musicbrainz_snapshot_id,
        discogs_snapshot_id,
        Fetch::Never,
    )
    .await
}

async fn diff_with(
    state: &AppState,
    user: &User,
    release_id: i64,
    musicbrainz_snapshot_id: Option<i64>,
    discogs_snapshot_id: Option<i64>,
    fetch: Fetch,
) -> Result<CombinedDiff, ApiError> {
    let sides = sides(
        state,
        user,
        release_id,
        musicbrainz_snapshot_id,
        discogs_snapshot_id,
        fetch,
    )
    .await?
    .any()?;
    let failed = sides.failed(release_id);
    let sides = sides.answered;
    let mut musicbrainz = None;
    let mut discogs = None;
    for (source, snapshot, related) in &sides {
        let related = super::Related {
            snapshots: related.clone(),
            warnings: Vec::new(),
        };
        let diff = super::diff(&state.db, release_id, snapshot, &related).await?;
        match source {
            Source::MusicBrainz => musicbrainz = Some(diff),
            Source::Discogs => discogs = Some(diff),
        }
    }
    let mut conn = state.db.acquire().await?;
    let release = releases::load(&mut conn, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let current = match (&musicbrainz, &discogs) {
        (Some(diff), _) | (None, Some(diff)) => diff.current.clone(),
        (None, None) => Values::current(&release),
    };
    let upstreams = upstreams(&sides)?;
    let mut combinations = combinations(&mut conn, &release, &upstreams).await?;
    let fields = Field::ALL
        .into_iter()
        .map(|field| CombinedField {
            field,
            combinable: combinable(field),
            musicbrainz: musicbrainz.as_ref().and_then(|diff| side(diff, field)),
            discogs: discogs.as_ref().and_then(|diff| side(diff, field)),
            combined: combinations.remove(&field),
        })
        .collect();
    Ok(CombinedDiff {
        revision: release.revision,
        current,
        musicbrainz,
        discogs,
        fields,
        failed,
    })
}

/// `values` folded as matching folds them (`search_code`), in order.
async fn folded(db: &mut PgConnection, values: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT coalesce(search_code(v), '') AS "folded!"
        FROM unnest($1::text[]) WITH ORDINALITY AS t (v, n)
        ORDER BY n
        "#,
        values,
    )
    .fetch_all(db)
    .await
}

/// Whether two folded labels agree, as matching has it: one is the other,
/// or starts with it.
fn labels_agree(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short.len() >= 3 && long.starts_with(short)
}

/// `lists` (the Release's Labels, then each source's) as one, without
/// duplicates (see the module docs). `fold` is each entry's folded label
/// and catalogue number, in the same order.
pub fn combine_labels(entries: &[ReleaseLabel], fold: &[(String, String)]) -> Vec<ReleaseLabel> {
    trace_labels(entries, fold)
        .0
        .into_iter()
        .map(|(_, entry)| entry)
        .collect()
}

/// [`combine_labels`], tracing it: the list, each entry with the index in
/// `entries` it came from (with the label it may have been given), and the
/// entries left out, as `(index in entries, index in the list)`.
#[allow(clippy::type_complexity)]
fn trace_labels(
    entries: &[ReleaseLabel],
    fold: &[(String, String)],
) -> (Vec<(usize, ReleaseLabel)>, Vec<(usize, usize)>) {
    // Each kept entry, with where it came from and its folded label and
    // catalogue number.
    let mut combined: Vec<(usize, ReleaseLabel, String, String)> = Vec::new();
    let mut left_out = Vec::new();
    for (index, (entry, (label, number))) in entries.iter().zip(fold).enumerate() {
        let same = combined
            .iter()
            .position(|(_, _, their_label, their_number)| {
                let labels =
                    label.is_empty() || their_label.is_empty() || labels_agree(label, their_label);
                if number.is_empty() && their_number.is_empty() {
                    !label.is_empty() && labels_agree(label, their_label)
                } else {
                    number == their_number && labels
                }
            });
        match same {
            Some(at) => {
                let (_, kept, their_label, _) = &mut combined[at];
                if kept.label.is_none() && entry.label.is_some() {
                    kept.label = entry.label.clone();
                    *their_label = label.clone();
                }
                left_out.push((index, at));
            }
            None => combined.push((index, entry.clone(), label.clone(), number.clone())),
        }
    }
    (
        combined
            .into_iter()
            .map(|(index, entry, _, _)| (index, entry))
            .collect(),
        left_out,
    )
}

/// Each source's [`Upstream`], MusicBrainz's first, as `sides` has them.
fn upstreams(
    sides: &[(Source, Snapshot, Vec<Snapshot>)],
) -> Result<Vec<(Source, Upstream)>, ApiError> {
    sides
        .iter()
        .map(|(source, snapshot, related)| Ok((*source, super::upstream(snapshot, related)?)))
        .collect()
}

/// What Combine makes of each list of `release` with `upstreams`: the one
/// rule for the diff's preview and for the Pull.
async fn combinations(
    db: &mut PgConnection,
    release: &Release,
    upstreams: &[(Source, Upstream)],
) -> sqlx::Result<BTreeMap<Field, Combination>> {
    let mut combinations = BTreeMap::new();

    // Labels.
    let entries: Vec<(Origin, ReleaseLabel)> = release
        .labels
        .iter()
        .map(|entry| (Origin::Release, entry.clone()))
        .chain(upstreams.iter().flat_map(|(source, upstream)| {
            upstream
                .labels
                .iter()
                .map(|entry| (Origin::from(*source), entry.clone()))
        }))
        .collect();
    let mut values = Vec::with_capacity(entries.len() * 2);
    for (_, entry) in &entries {
        values.push(entry.label.clone().unwrap_or_default());
        values.push(entry.catalogue_number.clone().unwrap_or_default());
    }
    let fold: Vec<(String, String)> = folded(&mut *db, &values)
        .await?
        .chunks(2)
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect();
    let plain: Vec<ReleaseLabel> = entries.iter().map(|(_, entry)| entry.clone()).collect();
    let (kept, left) = trace_labels(&plain, &fold);
    let label_entry = |origin: Origin, entry: ReleaseLabel| CombinedEntry {
        label: Some(entry),
        ..CombinedEntry::new(origin)
    };
    combinations.insert(
        Field::Labels,
        Combination {
            entries: kept
                .into_iter()
                .map(|(index, entry)| label_entry(entries[index].0, entry))
                .collect(),
            left_out: left
                .into_iter()
                .map(|(index, at)| CombinedEntry {
                    duplicate_of: i32::try_from(at).ok(),
                    ..label_entry(entries[index].0, entries[index].1.clone())
                })
                .collect(),
        },
    );

    // Genres, each once ignoring case.
    let mut genres = Combination::default();
    let lists = std::iter::once((Origin::Release, release.genres.as_slice())).chain(
        upstreams
            .iter()
            .map(|(source, upstream)| (Origin::from(*source), upstream.genres.as_slice())),
    );
    for (origin, list) in lists {
        for genre in list {
            let entry = CombinedEntry {
                genre: Some(genre.clone()),
                ..CombinedEntry::new(origin)
            };
            let same = genres.entries.iter().position(|kept| {
                kept.genre
                    .as_deref()
                    .is_some_and(|kept| kept.to_lowercase() == genre.to_lowercase())
            });
            match same {
                Some(at) => genres.left_out.push(CombinedEntry {
                    duplicate_of: i32::try_from(at).ok(),
                    ..entry
                }),
                None => genres.entries.push(entry),
            }
        }
    }
    combinations.insert(Field::Genres, genres);

    // ISRCs, Track by Track, from a source whose Medium has as many Tracks.
    let mut isrcs = Combination::default();
    for medium in &release.media {
        for track in &medium.tracks {
            let theirs = upstreams.iter().map(|(source, upstream)| {
                let list = usize::try_from(medium.position - 1)
                    .ok()
                    .and_then(|index| upstream.media.get(index))
                    .filter(|theirs| theirs.tracks.len() == medium.tracks.len())
                    .and_then(|theirs| {
                        usize::try_from(track.position - 1)
                            .ok()
                            .and_then(|index| theirs.tracks.get(index))
                    })
                    .and_then(|theirs| theirs.isrcs.clone())
                    .unwrap_or_default();
                (Origin::from(*source), list)
            });
            let lists = std::iter::once((Origin::Release, track.isrcs.clone())).chain(theirs);
            let first = isrcs.entries.len();
            for (origin, list) in lists {
                for isrc in list {
                    let entry = CombinedEntry {
                        isrc: Some(isrc.clone()),
                        medium: Some(i32::from(medium.position)),
                        track: Some(i32::from(track.position)),
                        ..CombinedEntry::new(origin)
                    };
                    let same = isrcs.entries[first..]
                        .iter()
                        .position(|kept| kept.isrc.as_deref() == Some(isrc.as_str()));
                    match same {
                        Some(at) => isrcs.left_out.push(CombinedEntry {
                            duplicate_of: i32::try_from(first + at).ok(),
                            ..entry
                        }),
                        None => isrcs.entries.push(entry),
                    }
                }
            }
        }
    }
    combinations.insert(Field::Isrcs, isrcs);
    Ok(combinations)
}

/// `lists` (the Release's Genres, then each source's) as one, each genre
/// once ignoring case.
pub fn combine_genres<'a>(lists: impl IntoIterator<Item = &'a [String]>) -> Vec<String> {
    releases::genre_list(lists.into_iter().flatten().cloned())
}

/// Pull `request`'s picks into the Release `release_id`, in one
/// transaction (see the module docs), from one of the revisions `expected`
/// allows. `BadRequest` for a pick of a source the Release isn't linked to,
/// or Combine on a field that isn't a list; `PreconditionFailed` when the
/// Release changed since.
pub async fn pull(
    state: &AppState,
    user: &User,
    release_id: i64,
    request: &CombinedRequest,
    expected: Expected<'_>,
) -> Result<Pulled, ApiError> {
    pull_with(state, user, release_id, request, expected, Fetch::WhenNone).await
}

/// [`pull`], with only the Snapshots `request` names (see [`diff_kept`]).
pub(crate) async fn pull_kept(
    state: &AppState,
    user: &User,
    release_id: i64,
    request: &CombinedRequest,
    expected: Expected<'_>,
) -> Result<Pulled, ApiError> {
    pull_with(state, user, release_id, request, expected, Fetch::Never).await
}

async fn pull_with(
    state: &AppState,
    user: &User,
    release_id: i64,
    request: &CombinedRequest,
    expected: Expected<'_>,
    fetch: Fetch,
) -> Result<Pulled, ApiError> {
    if request.picks.is_empty() {
        return Err(ApiError::BadRequest(
            "pick at least one field to pull".to_owned(),
        ));
    }
    if let Some((field, _)) = request
        .picks
        .iter()
        .find(|(field, pick)| **pick == Pick::Combine && !combinable(**field))
    {
        return Err(ApiError::BadRequest(format!(
            "{} isn't a list, so it can't be combined: pick a source",
            super::in_words(
                serde_json::to_value(field)
                    .unwrap_or_default()
                    .as_str()
                    .unwrap_or_default()
            )
        )));
    }
    let sides = sides(
        state,
        user,
        release_id,
        request.musicbrainz_snapshot_id,
        request.discogs_snapshot_id,
        fetch,
    )
    .await?
    .any()?;
    // A source picked that didn't answer fails the Pull with its error.
    let Sides { answered, failed } = sides;
    for (source, error) in failed {
        let pick = match source {
            Source::MusicBrainz => Pick::MusicBrainz,
            Source::Discogs => Pick::Discogs,
        };
        if request.picks.values().any(|p| *p == pick) {
            return Err(error);
        }
        tracing::warn!(release = release_id, source = source.name(), error = ?error, "a source didn't answer; nothing is picked from it");
    }
    let sides = answered;
    for (pick, source) in [
        (Pick::MusicBrainz, Source::MusicBrainz),
        (Pick::Discogs, Source::Discogs),
    ] {
        if request.picks.values().any(|p| *p == pick) && !sides.iter().any(|(s, ..)| *s == source) {
            return Err(ApiError::BadRequest(format!(
                "the Release isn't linked to a {} release, so nothing can be pulled from it",
                source.name()
            )));
        }
    }
    let picked = |pick: Pick| -> Vec<Field> {
        request
            .picks
            .iter()
            .filter(|(_, p)| **p == pick)
            .map(|(field, _)| *field)
            .collect()
    };
    let combined = picked(Pick::Combine);
    let mut prepared = Vec::new();
    for (source, snapshot, related) in &sides {
        let pick = match source {
            Source::MusicBrainz => Pick::MusicBrainz,
            Source::Discogs => Pick::Discogs,
        };
        let fields = picked(pick);
        if !fields.is_empty() {
            prepared.push(
                Prepared::new(&state.db, &state.musicbrainz, snapshot, related, &fields).await?,
            );
        }
    }

    history::set_run(history::Run::Pull);
    let mut tx = state.db.begin().await?;
    // Checked once, before the first source's fields change it.
    let revision = sqlx::query_scalar!(
        "SELECT revision FROM releases WHERE id = $1 FOR UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    expected.check("Release", revision)?;
    let mut pulled = Pulled {
        created_artists: Vec::new(),
        linked_artists: Vec::new(),
    };
    for prepared in &prepared {
        let (_, made) = super::apply_in(&mut tx, user, release_id, prepared).await?;
        pulled.created_artists.extend(made.created_artists);
        pulled.linked_artists.extend(made.linked_artists);
    }
    if !combined.is_empty() {
        combine_in(&mut tx, user, release_id, &sides, &combined).await?;
    }
    tx.commit().await?;
    Ok(pulled)
}

/// Combine `fields` (lists) of the Release with both sources' (`sides`),
/// inside the caller's transaction.
async fn combine_in(
    tx: &mut PgConnection,
    user: &User,
    release_id: i64,
    sides: &[(Source, Snapshot, Vec<Snapshot>)],
    fields: &[Field],
) -> Result<(), ApiError> {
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
    // MusicBrainz's first, then Discogs': `sides` is in that order.
    let upstreams = upstreams(sides)?;
    let mut combinations = combinations(&mut *tx, &current, &upstreams).await?;
    let mut input = ReleaseInput::from(&current);
    if fields.contains(&Field::Labels) {
        let labels = combinations.remove(&Field::Labels).unwrap_or_default();
        input.labels = Some(
            labels
                .entries
                .into_iter()
                .filter_map(|entry| entry.label)
                .collect(),
        );
    }
    if fields.contains(&Field::Genres) {
        let genres = combinations.remove(&Field::Genres).unwrap_or_default();
        input.genres = Some(
            genres
                .entries
                .into_iter()
                .filter_map(|entry| entry.genre)
                .collect(),
        );
    }
    if fields.contains(&Field::Isrcs) {
        let isrcs = combinations.remove(&Field::Isrcs).unwrap_or_default();
        for medium in &mut input.media {
            for track in &mut medium.tracks {
                track.isrcs = Some(
                    isrcs
                        .entries
                        .iter()
                        .filter(|entry| {
                            entry.medium.map(i64::from) == Some(medium.position)
                                && entry.track.map(i64::from) == Some(track.position)
                        })
                        .filter_map(|entry| entry.isrc.clone())
                        .collect(),
                );
            }
        }
    }
    releases::replace(&mut *tx, user, release_id, &input, releases::Expected::Any)
        .await?
        .ok_or(ApiError::NotFound)?;
    // Recorded as pulled from MusicBrainz's where it is linked, else
    // Discogs'.
    if let Some((source, snapshot, related)) = sides.first() {
        super::record(
            &mut *tx,
            release_id,
            *source,
            snapshot.id,
            &super::ids(related),
            fields,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: Option<&str>, number: Option<&str>) -> ReleaseLabel {
        ReleaseLabel::new(label, number)
    }

    fn fold(entries: &[ReleaseLabel]) -> Vec<(String, String)> {
        let code = |value: &Option<String>| {
            value
                .as_deref()
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect::<String>()
        };
        entries
            .iter()
            .map(|entry| (code(&entry.label), code(&entry.catalogue_number)))
            .collect()
    }

    #[test]
    fn labels_combine_by_catalogue_number_and_label_without_duplicates() {
        let entries = [
            // The Release's.
            entry(Some("EMI"), Some("TOCP-65562")),
            entry(None, Some("TOCP-65563")),
            // MusicBrainz's: the same numbers, spelt otherwise, one with
            // its label, and one more.
            entry(Some("EMI Japan"), Some("tocp 65562")),
            entry(Some("EMI"), Some("TOCP65563")),
            entry(Some("Toshiba EMI"), Some("TOCP-65564")),
            // Discogs': a number another label has is another entry.
            entry(Some("Sony"), Some("TOCP-65562")),
        ];
        let combined = combine_labels(&entries, &fold(&entries));
        assert_eq!(
            combined,
            [
                entry(Some("EMI"), Some("TOCP-65562")),
                entry(Some("EMI"), Some("TOCP-65563")),
                entry(Some("Toshiba EMI"), Some("TOCP-65564")),
                entry(Some("Sony"), Some("TOCP-65562")),
            ]
        );
    }

    #[test]
    fn genres_combine_ignoring_case() {
        let ours = vec!["Rock".to_owned()];
        let theirs = vec!["rock".to_owned(), "Prog Rock".to_owned()];
        assert_eq!(
            combine_genres([ours.as_slice(), theirs.as_slice()]),
            ["Rock", "Prog Rock"]
        );
    }
}
