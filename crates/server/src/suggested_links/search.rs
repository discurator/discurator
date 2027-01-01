//! The Link search (ADR 0014): one at a time for the household, in the
//! background, like the suggested-merge search and the Discogs import.
//!
//! Starting claims the one row of `link_searches` (409 while one runs) and
//! lists what it takes in `link_search_items` in the same transaction: the
//! chosen Releases linked to exactly one source, lacking the one it looks
//! in, without a pending Suggested link for it (unless `search_again`) or a
//! dismissed one (unless `include_dismissed`). It answers the search as it
//! starts and then spawns the run, which takes the items in order, one
//! Release at a time, asking the sources in the limiters' background lane
//! with the Discogs token of the User who started it.
//!
//! Each Release's result and the counts are written in one transaction
//! that checks the search is still this one and running, so cancelling
//! stops it at the next Release, and a search the server stopped during
//! (marked `interrupted` at startup) or that failed carries on from the
//! next item when resumed.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    SuggestedLinkKind,
    find::{self, Askers, Found},
    find_artist, strength_name,
};
use crate::{
    AppState,
    artist_list::{self, ArtistFilterInput},
    auth::User,
    discogs::accounts,
    error::ApiError,
    events::LiveEvent,
    listing::{self, ReleaseListParams},
    scans::albums::Strength,
    snapshots::Source,
    stopped::StoppedBy,
};

/// Where the latest Link search is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "link_search_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LinkSearchState {
    Running,
    /// Done: everything it took was searched.
    Finished,
    /// Stopped by an error, which `error` says: resume it.
    Failed,
    /// Stopped by the server stopping: resume it.
    Interrupted,
    /// Stopped by a User: resume it, or start another.
    Cancelled,
}

/// Which source a Link search looks in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LinkSearchSource {
    MusicBrainz,
    Discogs,
    /// Whichever each Release lacks.
    #[default]
    Either,
}

impl LinkSearchSource {
    fn only(self) -> Option<Source> {
        match self {
            Self::MusicBrainz => Some(Source::MusicBrainz),
            Self::Discogs => Some(Source::Discogs),
            Self::Either => None,
        }
    }
}

/// The latest Link search.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LinkSearch {
    pub state: LinkSearchState,
    /// Who stopped it, when it was `cancelled`: `null` for one stopped before
    /// 1.9.
    #[serde(default)]
    pub stopped_by: Option<StoppedBy>,
    pub source: LinkSearchSource,
    pub search_again: bool,
    pub include_dismissed: bool,
    /// Who started (or last resumed) it: Discogs is asked with their
    /// token. `null` once that User is gone.
    pub user_id: Option<i64>,
    /// Their name.
    pub started_by: Option<String>,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    #[serde(default)]
    pub started_by_username: Option<String>,
    /// When it started, or was last resumed.
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The Releases and Artists it takes.
    pub total: i64,
    /// Of `total`, the Releases and the Artists.
    pub releases: i64,
    pub artists: i64,
    /// Of `total`, those searched so far.
    pub searched: i64,
    /// Searched objects a source failed for (busy, unreachable): their
    /// Suggested links say so.
    pub failed: i64,
    /// Searched objects whose best candidate is of each strength.
    pub strong: i64,
    pub good: i64,
    pub weak: i64,
    /// Searched objects nothing was found for.
    pub nothing: i64,
    /// About how long what is left would take, in seconds, while it runs:
    /// as the preview's estimate.
    pub estimated_seconds_left: Option<i64>,
    /// Why it failed or stopped, for people.
    pub error: Option<String>,
}

/// Which Releases a Link search takes.
#[derive(Debug, Default, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ReleaseSelection {
    /// These Releases.
    pub ids: Option<Vec<i64>>,
    /// Every Release the Release list's filters match, as
    /// `GET /api/releases` takes them; its `limit`, `offset` and `sort`
    /// don't apply. Neither `ids` nor `filter` is every Release.
    pub filter: Option<ReleaseListParams>,
}

/// Which Artists a Link search takes (#698).
#[derive(Debug, Default, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtistSelection {
    /// These Artists.
    pub ids: Option<Vec<i64>>,
    /// Every Artist the Artist list's filters match, as `GET /api/artists`
    /// takes them. Neither `ids` nor `filter` is every Artist.
    pub filter: Option<ArtistFilterInput>,
}

/// What a Link search is to search: Releases, Artists, or both.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkSearchInput {
    /// The Releases to take. Only those linked to exactly one source, and
    /// lacking the one it looks in, are searched. Left out, none.
    pub releases: Option<ReleaseSelection>,
    /// The Artists to take, likewise. Left out, none.
    pub artists: Option<ArtistSelection>,
    /// Where to look: `either` (the default) for whichever each lacks.
    #[serde(default)]
    pub source: LinkSearchSource,
    /// Also search those with a pending Suggested link for the source.
    /// `false` by default.
    #[serde(default)]
    pub search_again: bool,
    /// Also search those whose Suggested link for the source is
    /// dismissed (they stay dismissed). `false` by default.
    #[serde(default)]
    pub include_dismissed: bool,
}

/// The latest Link search, if one has run.
pub async fn latest(db: &sqlx::PgPool) -> sqlx::Result<Option<LinkSearch>> {
    let row = sqlx::query!(
        r#"
        SELECT s.state AS "state: LinkSearchState", s.stopped_by AS "stopped_by: StoppedBy",
               s.source AS "source: Source", s.search_again,
               s.include_dismissed, s.user_id, u.name AS "started_by?",
               u.username AS started_by_username, s.started_at,
               s.finished_at, s.total, s.searched, s.failed, s.strong, s.good, s.weak,
               s.nothing, s.error,
               (SELECT count(*) FROM link_search_items i WHERE i.kind = 'release') AS "releases!",
               (SELECT count(*) FROM link_search_items i WHERE i.kind = 'artist') AS "artists!"
        FROM link_searches s LEFT JOIN users u ON u.id = s.user_id
        "#
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| LinkSearch {
        started_by: row.started_by,
        started_by_username: row.started_by_username,
        nothing: row.nothing.into(),
        estimated_seconds_left: (row.state == LinkSearchState::Running)
            .then(|| seconds_for(i64::from(row.total) - i64::from(row.searched))),
        state: row.state,
        stopped_by: row.stopped_by,
        source: match row.source {
            Some(Source::MusicBrainz) => LinkSearchSource::MusicBrainz,
            Some(Source::Discogs) => LinkSearchSource::Discogs,
            None => LinkSearchSource::Either,
        },
        search_again: row.search_again,
        include_dismissed: row.include_dismissed,
        user_id: row.user_id,
        started_at: row.started_at,
        finished_at: row.finished_at,
        total: row.total.into(),
        releases: row.releases,
        artists: row.artists,
        searched: row.searched.into(),
        failed: row.failed.into(),
        strong: row.strong.into(),
        good: row.good.into(),
        weak: row.weak.into(),
        error: row.error,
    }))
}

/// The search that ended before the latest one started, as it was then
/// (#710), if one did.
pub async fn previous(db: &sqlx::PgPool) -> sqlx::Result<Option<LinkSearch>> {
    let previous = sqlx::query_scalar!("SELECT previous FROM link_searches")
        .fetch_optional(db)
        .await?
        .flatten();
    // One kept by an older server that no longer reads is left out.
    Ok(previous.and_then(|value| serde_json::from_value(value).ok()))
}

/// Mark a search the last server left running as interrupted, at startup.
pub async fn interrupt_running(db: &sqlx::PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE link_searches
        SET state = 'interrupted', finished_at = now(),
            error = 'the server stopped while it ran: resume it'
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

async fn announce(state: &AppState) {
    match latest(&state.db).await {
        Ok(Some(search)) => {
            state.events.publish(LiveEvent::LinkSearchChanged {
                state: search.state,
                searched: search.searched,
                total: search.total,
            });
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(error = %error, "couldn't read the Link search"),
    }
}

/// The Discogs token to ask with, for `user`, when they have one.
async fn token(state: &AppState, user: &User) -> Option<crate::discogs::Token> {
    accounts::token_for(state, user, None).await.ok()
}

const NO_TOKEN: &str = "looking in Discogs needs a Discogs account: link one of your \
                        Collections to Discogs, or look in MusicBrainz only";

/// Why a chosen Release or Artist isn't searched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Skip {
    LinkedToBoth,
    LinkedToNeither,
    /// It lacks the other source than the one asked for.
    OtherSource,
    Pending,
    Dismissed,
}

/// Each chosen object of `kind` (`ids`, or every one), in id order, with
/// the source it lacks and why it is skipped, if it is.
async fn classify(
    db: &mut sqlx::PgConnection,
    kind: SuggestedLinkKind,
    ids: Option<&[i64]>,
    input: &LinkSearchInput,
) -> sqlx::Result<Vec<(i64, Option<Source>, Option<Skip>)>> {
    let rows: Vec<(i64, bool, Option<Source>, Option<bool>)> = match kind {
        SuggestedLinkKind::Release => sqlx::query!(
            r#"
            WITH chosen AS (
                SELECT r.id, r.musicbrainz_id IS NOT NULL AND r.discogs_id IS NOT NULL AS both,
                       CASE WHEN r.musicbrainz_id IS NULL AND r.discogs_id IS NOT NULL
                                THEN 'musicbrainz'::metadata_source
                            WHEN r.discogs_id IS NULL AND r.musicbrainz_id IS NOT NULL
                                THEN 'discogs'::metadata_source END AS lacks
                FROM releases r
                WHERE $1::bigint[] IS NULL OR r.id = ANY($1)
            )
            SELECT c.id, c.both AS "both!", c.lacks AS "lacks: Source",
                   s.dismissed AS "dismissed?"
            FROM chosen c
            LEFT JOIN suggested_links s ON s.release_id = c.id AND s.source = c.lacks
            ORDER BY c.id
            "#,
            ids,
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.both, row.lacks, row.dismissed))
        .collect(),
        SuggestedLinkKind::Artist => sqlx::query!(
            r#"
            WITH chosen AS (
                SELECT a.id, a.musicbrainz_id IS NOT NULL AND a.discogs_id IS NOT NULL AS both,
                       CASE WHEN a.musicbrainz_id IS NULL AND a.discogs_id IS NOT NULL
                                THEN 'musicbrainz'::metadata_source
                            WHEN a.discogs_id IS NULL AND a.musicbrainz_id IS NOT NULL
                                THEN 'discogs'::metadata_source END AS lacks
                FROM artists a
                WHERE $1::bigint[] IS NULL OR a.id = ANY($1)
            )
            SELECT c.id, c.both AS "both!", c.lacks AS "lacks: Source",
                   s.dismissed AS "dismissed?"
            FROM chosen c
            LEFT JOIN suggested_links s ON s.artist_id = c.id AND s.source = c.lacks
            ORDER BY c.id
            "#,
            ids,
        )
        .fetch_all(db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.both, row.lacks, row.dismissed))
        .collect(),
    };
    let only = input.source.only();
    Ok(rows
        .into_iter()
        .map(|(id, both, lacks, dismissed)| {
            let skip = match (lacks, dismissed) {
                _ if both => Some(Skip::LinkedToBoth),
                (None, _) => Some(Skip::LinkedToNeither),
                (Some(lacks), _) if only.is_some_and(|only| only != lacks) => {
                    Some(Skip::OtherSource)
                }
                (_, Some(true)) if !input.include_dismissed => Some(Skip::Dismissed),
                (_, Some(false)) if !input.search_again => Some(Skip::Pending),
                _ => None,
            };
            (id, lacks, skip)
        })
        .collect())
}

/// What `input` chooses, by kind: `None` for a kind it doesn't take,
/// `Some(None)` for every one, else the ids (its own, or those its
/// filter matches). `BadRequest` for neither kind, or ids and a filter
/// together.
async fn chosen(
    state: &AppState,
    user: &User,
    input: &LinkSearchInput,
) -> Result<[(SuggestedLinkKind, Option<Option<Vec<i64>>>); 2], ApiError> {
    if input.releases.is_none() && input.artists.is_none() {
        return Err(ApiError::BadRequest(
            "say which Releases or Artists to search, or both".to_owned(),
        ));
    }
    let both = || ApiError::BadRequest("give the ids or a filter, not both".to_owned());
    let releases = match &input.releases {
        None => None,
        Some(selection) => Some(match (&selection.ids, &selection.filter) {
            (Some(_), Some(_)) => return Err(both()),
            (Some(ids), None) => Some(ids.clone()),
            (None, Some(filter)) => {
                Some(listing::release_ids(&state.db, user, filter.clone()).await?)
            }
            (None, None) => None,
        }),
    };
    let artists = match &input.artists {
        None => None,
        Some(selection) => Some(match (&selection.ids, &selection.filter) {
            (Some(_), Some(_)) => return Err(both()),
            (Some(ids), None) => Some(ids.clone()),
            (None, Some(filter)) => Some(artist_list::ids(&state.db, user, filter).await?),
            (None, None) => None,
        }),
    };
    Ok([
        (SuggestedLinkKind::Release, releases),
        (SuggestedLinkKind::Artist, artists),
    ])
}

/// Every chosen object, by kind, classified.
type Classified = Vec<(SuggestedLinkKind, Vec<(i64, Option<Source>, Option<Skip>)>)>;

async fn classify_all(
    db: &mut sqlx::PgConnection,
    chosen: [(SuggestedLinkKind, Option<Option<Vec<i64>>>); 2],
    input: &LinkSearchInput,
) -> sqlx::Result<Classified> {
    let mut all = Vec::new();
    for (kind, ids) in chosen {
        if let Some(ids) = ids {
            all.push((kind, classify(&mut *db, kind, ids.as_deref(), input).await?));
        }
    }
    Ok(all)
}

/// What a Link search would take, before it is started: for the dialog
/// that starts one.
#[derive(Debug, Serialize, ToSchema)]
pub struct LinkSearchPreview {
    /// The Releases and Artists it would search, together.
    pub to_search: i64,
    /// What it would do with the chosen Releases, and with the Artists.
    pub releases: LinkSearchPreviewPart,
    pub artists: LinkSearchPreviewPart,
    /// Whether the User has a Discogs token to ask with. Without one, a
    /// search that would look in Discogs is refused.
    pub discogs_account: bool,
    /// Whether a search is running now, so another would be refused.
    pub running: bool,
    /// About how long it would take, in seconds: five requests a Release
    /// at a second each, the sources' pace. People's lookups go first, so it
    /// can take longer.
    pub estimated_seconds: i64,
}

/// What a Link search would do with the chosen objects of one kind.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct LinkSearchPreviewPart {
    /// Those it would search.
    pub to_search: i64,
    /// Of those, the ones it would look for in MusicBrainz and in Discogs.
    pub in_musicbrainz: i64,
    pub in_discogs: i64,
    /// Those it would skip, by why.
    pub skipped: LinkSearchSkipped,
}

/// The chosen objects of a kind a Link search would skip.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct LinkSearchSkipped {
    /// Linked to both sources: nothing is missing.
    pub linked_to_both: i64,
    /// Linked to neither: nothing to go on yet.
    pub linked_to_neither: i64,
    /// Missing the other source than the one asked for.
    pub other_source: i64,
    /// With a pending Suggested link for the source (`search_again`).
    pub pending: i64,
    /// With a dismissed one (`include_dismissed`).
    pub dismissed: i64,
}

/// About how many requests searching one Release takes.
const REQUESTS_PER_RELEASE: u32 = 5;

/// About how long searching `releases` takes, in seconds: one at a time,
/// each a handful of requests at a second each, the sources' pace.
fn seconds_for(releases: i64) -> i64 {
    releases.max(0) * i64::from(REQUESTS_PER_RELEASE)
}

/// What starting a Link search with `input` as `user` would take.
/// `BadRequest` as for [`start`].
pub async fn preview(
    state: &AppState,
    user: &User,
    input: &LinkSearchInput,
) -> Result<LinkSearchPreview, ApiError> {
    let chosen = chosen(state, user, input).await?;
    let classified = classify_all(&mut *state.db.acquire().await?, chosen, input).await?;
    let mut preview = LinkSearchPreview {
        to_search: 0,
        releases: LinkSearchPreviewPart::default(),
        artists: LinkSearchPreviewPart::default(),
        discogs_account: token(state, user).await.is_some(),
        running: latest(&state.db)
            .await?
            .is_some_and(|search| search.state == LinkSearchState::Running),
        estimated_seconds: 0,
    };
    for (kind, objects) in classified {
        let part = match kind {
            SuggestedLinkKind::Release => &mut preview.releases,
            SuggestedLinkKind::Artist => &mut preview.artists,
        };
        for (_, lacks, skip) in objects {
            let skipped = &mut part.skipped;
            match skip {
                Some(Skip::LinkedToBoth) => skipped.linked_to_both += 1,
                Some(Skip::LinkedToNeither) => skipped.linked_to_neither += 1,
                Some(Skip::OtherSource) => skipped.other_source += 1,
                Some(Skip::Pending) => skipped.pending += 1,
                Some(Skip::Dismissed) => skipped.dismissed += 1,
                None => {
                    part.to_search += 1;
                    match lacks {
                        Some(Source::MusicBrainz) => part.in_musicbrainz += 1,
                        _ => part.in_discogs += 1,
                    }
                }
            }
        }
    }
    preview.to_search = preview.releases.to_search + preview.artists.to_search;
    preview.estimated_seconds = seconds_for(preview.to_search);
    Ok(preview)
}

/// Start a Link search as `user`, and answer it as it starts. `Conflict`
/// while one runs, or when it would look in Discogs and `user` has no
/// Discogs token; `BadRequest` for a filter out of range.
pub async fn start(
    state: &AppState,
    user: &User,
    input: LinkSearchInput,
) -> Result<LinkSearch, ApiError> {
    let chosen = chosen(state, user, &input).await?;
    let token = token(state, user).await;
    let only = input.source.only();
    // The one that ended, kept beside the new one. A running one isn't:
    // starting is refused then.
    let ended = latest(&state.db)
        .await?
        .filter(|search| search.state != LinkSearchState::Running)
        .map(|search| serde_json::to_value(search).map_err(anyhow::Error::from))
        .transpose()?;
    let mut tx = state.db.begin().await?;
    let claimed = sqlx::query_scalar!(
        r#"
        INSERT INTO link_searches (state, user_id, source, search_again, include_dismissed)
        VALUES ('running', $1, $2, $3, $4)
        ON CONFLICT (one) DO UPDATE
        SET state = 'running', user_id = $1, source = $2, search_again = $3,
            include_dismissed = $4, started_at = now(), finished_at = NULL, total = 0,
            searched = 0, failed = 0, strong = 0, good = 0, weak = 0, nothing = 0, error = NULL,
            stopped_by = NULL,
            previous = coalesce($5, link_searches.previous)
        WHERE link_searches.state <> 'running'
        RETURNING started_at
        "#,
        user.id,
        only as Option<Source>,
        input.search_again,
        input.include_dismissed,
        ended,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if claimed.is_none() {
        return Err(ApiError::Conflict(
            "a Link search is running already: wait for it, or stop it".to_owned(),
        ));
    }
    // Releases first, then Artists, whose Suggested links the Releases'
    // links can feed.
    let taken: Vec<(SuggestedLinkKind, i64, Option<Source>)> =
        classify_all(&mut tx, chosen, &input)
            .await?
            .into_iter()
            .flat_map(|(kind, objects)| {
                objects
                    .into_iter()
                    .filter(|(_, _, skip)| skip.is_none())
                    .map(move |(id, lacks, _)| (kind, id, lacks))
            })
            .collect();
    if token.is_none()
        && taken
            .iter()
            .any(|(_, _, lacks)| *lacks == Some(Source::Discogs))
    {
        return Err(ApiError::Conflict(NO_TOKEN.to_owned()));
    }
    sqlx::query!("DELETE FROM link_search_items")
        .execute(&mut *tx)
        .await?;
    let kinds: Vec<SuggestedLinkKind> = taken.iter().map(|(kind, ..)| *kind).collect();
    let ids: Vec<i64> = taken.iter().map(|(_, id, _)| *id).collect();
    sqlx::query!(
        r#"
        INSERT INTO link_search_items (position, kind, object_id)
        SELECT n::integer, kind, id
        FROM unnest($1::suggested_link_kind[], $2::bigint[]) WITH ORDINALITY AS t (kind, id, n)
        "#,
        &kinds as &[SuggestedLinkKind],
        &ids,
    )
    .execute(&mut *tx)
    .await?;
    let started_at = sqlx::query_scalar!(
        "UPDATE link_searches SET total = $1 RETURNING started_at",
        i32::try_from(ids.len()).unwrap_or(i32::MAX),
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    spawn(state, started_at, token).await
}

/// Carry the latest search on from where it stopped, as `user` (whose
/// Discogs token it then asks with). `Conflict` unless it failed, was
/// interrupted or cancelled, or when it would look in Discogs and `user`
/// has no token.
pub async fn resume(state: &AppState, user: &User) -> Result<LinkSearch, ApiError> {
    let token = token(state, user).await;
    let mut tx = state.db.begin().await?;
    let needs_discogs = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT 1 FROM link_search_items i
            LEFT JOIN releases r ON i.kind = 'release' AND r.id = i.object_id
            LEFT JOIN artists a ON i.kind = 'artist' AND a.id = i.object_id
            WHERE NOT i.done AND (r.discogs_id IS NULL AND r.id IS NOT NULL
                                  OR a.discogs_id IS NULL AND a.id IS NOT NULL)) AS "needs!"
        "#
    )
    .fetch_one(&mut *tx)
    .await?;
    if needs_discogs && token.is_none() {
        return Err(ApiError::Conflict(NO_TOKEN.to_owned()));
    }
    // A new `started_at`: a run still finishing its Release after a cancel
    // finds the search isn't its own any more.
    let started_at = sqlx::query_scalar!(
        r#"
        UPDATE link_searches
        SET state = 'running', user_id = $1, started_at = now(), finished_at = NULL, error = NULL,
            stopped_by = NULL
        WHERE state IN ('failed', 'interrupted', 'cancelled')
        RETURNING started_at
        "#,
        user.id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::Conflict("there is no stopped Link search to resume".to_owned()))?;
    tx.commit().await?;
    spawn(state, started_at, token).await
}

/// Stop the running search, for a User: it stops at the next Release.
pub async fn cancel(state: &AppState) -> Result<LinkSearch, ApiError> {
    sqlx::query!(
        r#"
        UPDATE link_searches SET state = 'cancelled', stopped_by = 'user', finished_at = now(),
                                 error = 'stopped by User: resume it, or start another'
        WHERE state = 'running' RETURNING 1 AS "one!"
        "#
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::Conflict("no Link search is running".to_owned()))?;
    announce(state).await;
    latest(&state.db)
        .await?
        .ok_or_else(|| sqlx::Error::RowNotFound.into())
}

/// Answer the search as it starts, and run it in the background.
async fn spawn(
    state: &AppState,
    started_at: DateTime<Utc>,
    token: Option<crate::discogs::Token>,
) -> Result<LinkSearch, ApiError> {
    let search = latest(&state.db).await?.ok_or(sqlx::Error::RowNotFound)?;
    announce(state).await;
    let task = state.clone();
    tokio::spawn(async move {
        if let Err(error) = run(&task, started_at, token).await {
            tracing::error!(error = %error, "the Link search failed");
            let _ = sqlx::query!(
                r#"
                UPDATE link_searches SET state = 'failed', finished_at = now(), error = $2
                WHERE started_at = $1 AND state = 'running'
                "#,
                started_at,
                error.to_string(),
            )
            .execute(&task.db)
            .await;
        }
        announce(&task).await;
    });
    Ok(search)
}

/// The search that started at `started_at`, from its next item.
async fn run(
    state: &AppState,
    started_at: DateTime<Utc>,
    token: Option<crate::discogs::Token>,
) -> Result<(), ApiError> {
    let askers = Askers::background(state, token);
    let only = sqlx::query_scalar!(
        r#"SELECT source AS "source: Source" FROM link_searches WHERE started_at = $1"#,
        started_at
    )
    .fetch_optional(&state.db)
    .await?
    .flatten();
    loop {
        let next = sqlx::query!(
            r#"
            SELECT i.position, i.kind AS "kind: SuggestedLinkKind", i.object_id
            FROM link_search_items i
            WHERE NOT i.done AND EXISTS (SELECT 1 FROM link_searches s
                                         WHERE s.started_at = $1 AND s.state = 'running')
            ORDER BY i.position LIMIT 1
            "#,
            started_at,
        )
        .fetch_optional(&state.db)
        .await?;
        let Some(next) = next else {
            break;
        };
        // What it lacks now: one linked by hand meanwhile is skipped.
        let lacks = sqlx::query!(
            r#"
            SELECT musicbrainz_id IS NULL AS "mb!", discogs_id IS NULL AS "dg!"
            FROM releases WHERE $1 = 'release' AND id = $2
            UNION ALL
            SELECT musicbrainz_id IS NULL, discogs_id IS NULL
            FROM artists WHERE $1 = 'artist' AND id = $2
            "#,
            next.kind.name(),
            next.object_id
        )
        .fetch_optional(&state.db)
        .await?
        .and_then(|row| match (row.mb, row.dg) {
            (true, false) => Some(Source::MusicBrainz),
            (false, true) => Some(Source::Discogs),
            _ => None,
        })
        .filter(|lacks| only.is_none_or(|only| only == *lacks));
        let found = match lacks {
            Some(source) => {
                let found = match next.kind {
                    SuggestedLinkKind::Release => {
                        find::release(state, &askers, next.object_id, source).await
                    }
                    SuggestedLinkKind::Artist => {
                        find_artist::artist(state, &askers, next.object_id, source).await
                    }
                };
                match found {
                    Ok(found) => Some((source, found)),
                    Err(ApiError::NotFound) => None,
                    Err(error) => return Err(error),
                }
            }
            None => None,
        };
        let object = (next.kind, next.object_id);
        if !record(state, started_at, next.position, object, found).await? {
            // Cancelled, or overtaken by a newer search.
            return Ok(());
        }
        announce(state).await;
    }
    sqlx::query!(
        r#"
        UPDATE link_searches SET state = 'finished', finished_at = now()
        WHERE started_at = $1 AND state = 'running'
        "#,
        started_at,
    )
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Keep what was found for a Release and count it, if the search is still
/// this one and running; `false` when it isn't, and nothing is kept.
async fn record(
    state: &AppState,
    started_at: DateTime<Utc>,
    position: i32,
    (kind, object_id): (SuggestedLinkKind, i64),
    found: Option<(Source, Found)>,
) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    let still = sqlx::query_scalar!(
        r#"
        SELECT 1 AS "one!" FROM link_searches
        WHERE started_at = $1 AND state = 'running' FOR UPDATE
        "#,
        started_at,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if still.is_none() {
        return Ok(false);
    }
    let best = found
        .as_ref()
        .and_then(|(_, found)| found.candidates.first())
        .map(|candidate| candidate.strength);
    let failed = found
        .as_ref()
        .is_some_and(|(_, found)| found.lookup_failed.is_some());
    let nothing = found
        .as_ref()
        .is_some_and(|(_, found)| found.candidates.is_empty() && found.lookup_failed.is_none());
    if let Some((source, found)) = found {
        store(&mut tx, kind, object_id, source, &found).await?;
    }
    let counts = |strength| i32::from(best == Some(strength));
    sqlx::query!(
        r#"
        UPDATE link_searches
        SET searched = searched + 1, failed = failed + $2, strong = strong + $3,
            good = good + $4, weak = weak + $5, nothing = nothing + $6
        WHERE started_at = $1
        "#,
        started_at,
        i32::from(failed),
        counts(Strength::Strong),
        counts(Strength::Good),
        counts(Strength::Weak),
        i32::from(nothing),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE link_search_items SET done = true WHERE position = $1",
        position
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Keep `found` as the Suggested link of the object for `source`: what a
/// search found replaces what an earlier one did, and one with nothing
/// found and nothing failed is deleted, unless it is dismissed.
pub(crate) async fn store(
    tx: &mut sqlx::PgConnection,
    kind: SuggestedLinkKind,
    object_id: i64,
    source: Source,
    found: &Found,
) -> Result<(), ApiError> {
    let (release_id, artist_id) = match kind {
        SuggestedLinkKind::Release => (Some(object_id), None),
        SuggestedLinkKind::Artist => (None, Some(object_id)),
    };
    if found.candidates.is_empty() && found.lookup_failed.is_none() {
        sqlx::query!(
            r#"
            DELETE FROM suggested_links
            WHERE (release_id = $1 OR artist_id = $2) AND source = $3 AND NOT dismissed
            "#,
            release_id,
            artist_id,
            source as Source,
        )
        .execute(&mut *tx)
        .await?;
        return Ok(());
    }
    let best = found.candidates.first().map(|c| strength_name(c.strength));
    let candidates = serde_json::to_value(&found.candidates).map_err(anyhow::Error::from)?;
    let documents = serde_json::to_value(&found.documents).map_err(anyhow::Error::from)?;
    let updated = sqlx::query!(
        r#"
        UPDATE suggested_links
        SET candidates = $4, documents = $5, best = $6, lookup_failed = $7, searched_at = now()
        WHERE (release_id = $1 OR artist_id = $2) AND source = $3
        RETURNING id
        "#,
        release_id,
        artist_id,
        source as Source,
        candidates,
        documents,
        best,
        found.lookup_failed,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if updated.is_none() {
        sqlx::query!(
            r#"
            INSERT INTO suggested_links
                (kind, release_id, artist_id, source, candidates, documents, best, lookup_failed)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
            kind as SuggestedLinkKind,
            release_id,
            artist_id,
            source as Source,
            candidates,
            documents,
            best,
            found.lookup_failed,
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}
