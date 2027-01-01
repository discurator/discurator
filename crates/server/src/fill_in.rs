//! The Fill-in pull (#869, ADR 0020): chosen fields pulled over many
//! Releases or Artists at once, filling only what is empty. Nothing is
//! backfilled from Snapshots by itself, so this is how a large library
//! takes up the new fields.
//!
//! - **What it takes:** picked Releases and Artists, or those the lists'
//!   filters match, as the Link search takes them
//!   ([`crate::suggested_links::search`]), and for each chosen field a
//!   source: MusicBrainz, Discogs, or for a list field (`labels`, `genres`,
//!   `isrcs`) `combine`.
//! - **The preview** ([`preview`]) counts, per field and source, those it
//!   would fill from the Snapshots kept, those with a value (left alone),
//!   those not linked to the source and those linked without a Snapshot
//!   (filled only with `fetch_again`), in one query over the database, so
//!   a dialog can ask it as the picks change. Whether a Snapshot has a
//!   value for the field is only known by pulling: the result says.
//! - **Filling:** a field the object has empty gets the source's value; a
//!   combined list gets the object's entries, then the sources'
//!   ([`pull::combined`]); a field with a value is left alone. The values
//!   come from the newest Snapshots kept, so nothing is fetched, unless
//!   `fetch_again`, which re-fetches each object's Snapshots first in the
//!   limiters' background lane (Discogs with the token of the User who
//!   started it). A Release is pulled from the revision it was compared at
//!   (`If-Match`, as the combined Pull takes it), so a value typed in
//!   meanwhile is never pulled over: it is compared again, once.
//! - **Running:** one at a time for the household (409 while one runs,
//!   saying whose and how far it is), in the background, one object at a
//!   time, each in a transaction of its own. Each object's outcome is
//!   written in a transaction that checks the run is still this one and
//!   running, so cancelling stops it at the next object. A refused Discogs
//!   token stops it, as `failed`; a server stopping marks it `interrupted`
//!   at startup. **Carry on** ([`resume`]) goes on from the next object.
//! - **History:** every object's Changes go to one Change set
//!   ([`history::Run::FillIn`]), whose key the run keeps, so carrying it on
//!   adds to the same one and Undo reverses all of it.
//! - **The result** ([`latest`]) counts the outcomes, and per field what
//!   it came to ([`FieldOutcome`], #946): filled (or, for a combined list,
//!   gained entries, and how many in all), left alone with a value, left
//!   empty because the sources had none, not linked or without a Snapshot.
//!   It lists the skipped and failed objects with why and their names, for
//!   listing them and trying those again.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgPool, types::Json};
use utoipa::ToSchema;

use crate::{
    AppState,
    artist_credits::ArtistCredit,
    artist_list,
    artist_pull::{self, ArtistField, ArtistPick, ArtistPullRequest, ArtistValues},
    artist_snapshots, artists,
    auth::User,
    discogs,
    error::ApiError,
    events::LiveEvent,
    history, listing, musicbrainz,
    pull::{
        Field,
        combined::{self, CombinedRequest, Comparison, Pick},
    },
    releases,
    revision::Expected,
    snapshots::{self, ExternalId, Source},
    stopped::StoppedBy,
    suggested_links::{
        SuggestedLinkKind,
        search::{ArtistSelection, ReleaseSelection},
    },
    text::Text,
};

/// The Release fields a Fill-in pull can fill: those that can be empty.
pub const RELEASE_FIELDS: [Field; 11] = [
    Field::Date,
    Field::Labels,
    Field::Barcode,
    Field::Country,
    Field::Genres,
    Field::ReleaseType,
    Field::Packaging,
    Field::ComesWith,
    Field::Status,
    Field::OriginalDate,
    Field::Isrcs,
];

/// The Artist fields it can fill: all but the sort name, which is never
/// empty.
pub const ARTIST_FIELDS: [ArtistField; 6] = [
    ArtistField::ArtistType,
    ArtistField::Area,
    ArtistField::Country,
    ArtistField::BeginDate,
    ArtistField::EndDate,
    ArtistField::Disambiguation,
];

/// The most skipped and failed objects a result lists, of each.
pub const ITEMS_LISTED: i64 = 1000;

/// Where the latest Fill-in pull is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "fill_in_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FillInState {
    Running,
    /// Done: everything it took was gone through.
    Finished,
    /// Stopped by an error, which `error` says (a refused Discogs token,
    /// say): carry it on.
    Failed,
    /// Stopped by the server stopping: carry it on.
    Interrupted,
    /// Stopped by a User: carry it on, or start another.
    Cancelled,
}

/// What one Release or Artist came to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "fill_in_outcome", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FillInOutcome {
    /// A field of it was filled, or a combined list gained entries.
    Filled,
    /// Nothing to fill: every chosen field has a value, or the sources
    /// have none.
    Unchanged,
    /// Not linked to the sources the fields need, without a Snapshot of
    /// them, or deleted since.
    Skipped,
    /// A Pull or a fetch failed: `reason` says why.
    Failed,
}

/// What a Fill-in pull fills, and from where: kept with it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = FillInFields)]
pub struct Fields {
    /// For each Release field to fill, where from: `musicbrainz`,
    /// `discogs`, or for `labels`, `genres` and `isrcs`, `combine`.
    #[serde(default)]
    pub release_fields: BTreeMap<Field, Pick>,
    /// For each Artist field to fill, where from.
    #[serde(default)]
    pub artist_fields: BTreeMap<ArtistField, ArtistPick>,
    /// Fetch each one's Snapshots again first, in the background lane.
    /// `false` by default: only the Snapshots kept are read.
    #[serde(default)]
    pub fetch_again: bool,
}

/// What starting (or previewing) a Fill-in pull takes.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "releases": {"ids": [12, 13]},
    "release_fields": {"packaging": "musicbrainz", "labels": "combine"},
}))]
pub struct FillInInput {
    /// The Releases to fill in. Left out, none.
    pub releases: Option<ReleaseSelection>,
    /// The Artists to fill in. Left out, none.
    pub artists: Option<ArtistSelection>,
    #[serde(flatten)]
    pub fields: Fields,
}

/// A Release or Artist a Fill-in pull skipped or failed for.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FillInItem {
    pub kind: SuggestedLinkKind,
    pub id: i64,
    pub outcome: FillInOutcome,
    /// Why, for people.
    pub reason: Option<String>,
    /// What it is called, as the lists show it (#946); `null` once it is
    /// deleted.
    pub label: Option<FillInItemLabel>,
}

/// A listed Release's title and Artist credit, or an Artist's name.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FillInItemLabel {
    /// The Release's title, or the Artist's name.
    pub title: Text,
    /// The Release's Artist credit; `null` for an Artist.
    pub artist_credit: Option<ArtistCredit>,
}

/// What a Fill-in pull came to for one chosen field of one object (#946).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FieldOutcome {
    /// Filled, or for a combined list, gained entries.
    Filled,
    /// Left alone: it had a value, or a combined list had every entry the
    /// sources have.
    HadValue,
    /// Left empty: the source, or for a combined list both, had none.
    SourceEmpty,
    /// Not linked to the source it is filled from.
    NotLinked,
    /// Linked, but no Snapshot of the source is kept.
    NoSnapshot,
}

/// [`FieldOutcome`], with the entries a combined list gained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct FieldDone {
    outcome: FieldOutcome,
    #[serde(default, skip_serializing_if = "is_zero")]
    entries: i64,
}

fn is_zero(n: &i64) -> bool {
    *n == 0
}

impl From<FieldOutcome> for FieldDone {
    fn from(outcome: FieldOutcome) -> Self {
        Self {
            outcome,
            entries: 0,
        }
    }
}

/// What a Fill-in pull came to for one field, over the objects it went
/// through: how many were filled, and why the others weren't (#946).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FillInFieldResult {
    /// The field: a Release's (`labels`) or an Artist's (`artist_type`).
    pub field: String,
    /// Those whose field was filled, or whose combined list gained entries.
    pub filled: i64,
    /// Of a combined list, the entries gained in all.
    pub entries: i64,
    /// Those left alone: the field had a value, or a combined list had
    /// every entry the sources have.
    pub had_value: i64,
    /// Those left empty because the source, or for a combined list both
    /// sources, had no value.
    pub source_empty: i64,
    /// Those not linked to the source the field is filled from.
    pub not_linked: i64,
    /// Those linked without a Snapshot of it kept.
    pub no_snapshot: i64,
}

/// The latest Fill-in pull.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct FillInPull {
    pub state: FillInState,
    /// Who stopped it, when it was `cancelled`: `null` for one stopped before
    /// 1.9.
    pub stopped_by: Option<StoppedBy>,
    /// What it fills.
    #[serde(flatten)]
    pub fields: Fields,
    /// Who started it, or last carried it on, by id and name. `null` once
    /// that User is gone.
    pub user_id: Option<i64>,
    pub started_by: Option<String>,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    pub started_by_username: Option<String>,
    /// When it started, or was last carried on.
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The Releases and Artists it takes.
    pub total: i64,
    /// Of `total`, those gone through so far, and what each came to.
    pub done: i64,
    pub filled: i64,
    pub unchanged: i64,
    pub skipped: i64,
    pub failed: i64,
    /// Per field, those filled: every chosen field, in the order chosen.
    pub field_results: Vec<FillInFieldResult>,
    /// The skipped and failed ones, with why: at most [`ITEMS_LISTED`] of
    /// each, failed first.
    pub items: Vec<FillInItem>,
    /// The Change set it made, to undo it as one: `null` until it has
    /// filled something.
    pub change_set_id: Option<i64>,
    /// Why it failed or stopped, for people.
    pub error: Option<String>,
}

/// The latest Fill-in pull, if one has run.
pub async fn latest(db: &PgPool) -> sqlx::Result<Option<FillInPull>> {
    let Some(row) = sqlx::query!(
        r#"
        SELECT f.state AS "state: FillInState", f.stopped_by AS "stopped_by: StoppedBy", f.fields AS "fields: Json<Fields>", f.user_id,
               u.name AS "started_by?", u.username AS started_by_username, f.started_at, f.finished_at, f.error,
               (SELECT c.id FROM change_sets c WHERE c.key = f.change_set_key) AS change_set_id,
               (SELECT count(*) FROM fill_in_pull_items) AS "total!",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome IS NOT NULL) AS "done!",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome = 'filled') AS "filled!",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome = 'unchanged')
                   AS "unchanged!",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome = 'skipped') AS "skipped!",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome = 'failed') AS "failed!"
        FROM fill_in_pulls f LEFT JOIN users u ON u.id = f.user_id
        "#
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let counts: BTreeMap<String, i64> = sqlx::query!(
        r#"
        SELECT field AS "field!", count(*) AS "count!"
        FROM fill_in_pull_items, unnest(filled) AS field
        GROUP BY field
        "#
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| (row.field, row.count))
    .collect();
    // Per field and outcome, how many, and the entries gained.
    let mut outcomes: BTreeMap<(String, String), (i64, i64)> = BTreeMap::new();
    for row in sqlx::query!(
        r#"
        SELECT o.key AS "field!", o.value->>'outcome' AS "outcome!", count(*) AS "count!",
               coalesce(sum((o.value->>'entries')::bigint), 0)::bigint AS "entries!"
        FROM fill_in_pull_items, jsonb_each(field_outcomes) AS o
        GROUP BY 1, 2
        "#
    )
    .fetch_all(db)
    .await?
    {
        outcomes.insert((row.field, row.outcome), (row.count, row.entries));
    }
    let fields = row.fields.0;
    let field_results = fields
        .release_fields
        .keys()
        .map(name)
        .chain(fields.artist_fields.keys().map(name))
        .map(|field| {
            let of = |outcome: FieldOutcome| {
                outcomes
                    .get(&(field.clone(), name(&outcome)))
                    .copied()
                    .unwrap_or((0, 0))
            };
            FillInFieldResult {
                filled: counts.get(&field).copied().unwrap_or(0),
                entries: of(FieldOutcome::Filled).1,
                had_value: of(FieldOutcome::HadValue).0,
                source_empty: of(FieldOutcome::SourceEmpty).0,
                not_linked: of(FieldOutcome::NotLinked).0,
                no_snapshot: of(FieldOutcome::NoSnapshot).0,
                field,
            }
        })
        .collect();
    let rows = sqlx::query!(
        r#"
        (SELECT kind AS "kind!: SuggestedLinkKind", object_id AS "id!",
                outcome AS "outcome!: FillInOutcome", reason
         FROM fill_in_pull_items WHERE outcome = 'failed' ORDER BY position LIMIT $1)
        UNION ALL
        (SELECT kind, object_id, outcome, reason
         FROM fill_in_pull_items WHERE outcome = 'skipped' ORDER BY position LIMIT $1)
        "#,
        ITEMS_LISTED,
    )
    .fetch_all(db)
    .await?;
    // Their names, in a fixed number of queries.
    let ids_of = |kind: SuggestedLinkKind| -> Vec<i64> {
        rows.iter()
            .filter(|row| row.kind == kind)
            .map(|row| row.id)
            .collect()
    };
    let mut conn = db.acquire().await?;
    let releases = releases::summaries(&mut conn, &ids_of(SuggestedLinkKind::Release)).await?;
    let artists = artists::get_many(&mut conn, &ids_of(SuggestedLinkKind::Artist)).await?;
    drop(conn);
    let items = rows
        .into_iter()
        .map(|row| FillInItem {
            label: match row.kind {
                SuggestedLinkKind::Release => {
                    releases.get(&row.id).map(|release| FillInItemLabel {
                        title: release.title.clone(),
                        artist_credit: Some(release.artist_credit.clone()),
                    })
                }
                SuggestedLinkKind::Artist => artists.get(&row.id).map(|artist| FillInItemLabel {
                    title: artist.name.clone(),
                    artist_credit: None,
                }),
            },
            kind: row.kind,
            id: row.id,
            outcome: row.outcome,
            reason: row.reason,
        })
        .collect();
    Ok(Some(FillInPull {
        state: row.state,
        stopped_by: row.stopped_by,
        fields,
        user_id: row.user_id,
        started_by: row.started_by,
        started_by_username: row.started_by_username,
        started_at: row.started_at,
        finished_at: row.finished_at,
        total: row.total,
        done: row.done,
        filled: row.filled,
        unchanged: row.unchanged,
        skipped: row.skipped,
        failed: row.failed,
        field_results,
        items,
        change_set_id: row.change_set_id,
        error: row.error,
    }))
}

/// A field's name, as the API spells it.
fn name(field: &impl Serialize) -> String {
    serde_json::to_value(field)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Mark a run the last server left running as interrupted, at startup.
pub async fn interrupt_running(db: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE fill_in_pulls
        SET state = 'interrupted', finished_at = now(),
            error = 'the server stopped while it ran: carry it on'
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

/// Tell the status bar where the run is.
async fn announce(state: &AppState) {
    let row = sqlx::query!(
        r#"
        SELECT f.state AS "state: FillInState",
               (SELECT count(*) FROM fill_in_pull_items WHERE outcome IS NOT NULL) AS "done!",
               (SELECT count(*) FROM fill_in_pull_items) AS "total!"
        FROM fill_in_pulls f
        "#
    )
    .fetch_optional(&state.db)
    .await;
    match row {
        Ok(Some(row)) => {
            state.events.publish(LiveEvent::FillInPullChanged {
                state: row.state,
                done: row.done,
                total: row.total,
            });
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(error = %error, "couldn't read the Fill-in pull"),
    }
}

/// `Conflict` naming the running one, while one runs.
async fn refuse_while_running(db: &PgPool) -> Result<(), ApiError> {
    let Some(run) = latest(db).await? else {
        return Ok(());
    };
    if run.state != FillInState::Running {
        return Ok(());
    }
    Err(ApiError::Conflict(format!(
        "a Fill-in pull {} is running, {} of {} done: wait for it, or stop it",
        run.started_by
            .map(|name| format!("started by {name}"))
            .unwrap_or_default(),
        run.done,
        run.total
    )))
}

/// `BadRequest` for fields a Fill-in pull can't fill, or nothing chosen.
fn check(input: &FillInInput) -> Result<(), ApiError> {
    if input.releases.is_none() && input.artists.is_none() {
        return Err(ApiError::BadRequest(
            "say which Releases or Artists to fill in, or both".to_owned(),
        ));
    }
    let fields = &input.fields;
    if input.releases.is_some() && fields.release_fields.is_empty()
        || input.artists.is_some() && fields.artist_fields.is_empty()
    {
        return Err(ApiError::BadRequest(
            "choose at least one field to fill in, for each of the Releases and Artists chosen"
                .to_owned(),
        ));
    }
    for (field, pick) in &fields.release_fields {
        if !RELEASE_FIELDS.contains(field) {
            return Err(ApiError::BadRequest(format!(
                "{} can't be filled in: it is never empty, or is another field's first entry",
                crate::pull::in_words(&name(field))
            )));
        }
        if *pick == Pick::Combine && !combined::combinable(*field) {
            return Err(ApiError::BadRequest(format!(
                "{} isn't a list, so it can't be combined: pick a source",
                crate::pull::in_words(&name(field))
            )));
        }
    }
    if let Some(field) = fields
        .artist_fields
        .keys()
        .find(|field| !ARTIST_FIELDS.contains(field))
    {
        return Err(ApiError::BadRequest(format!(
            "{} can't be filled in: it is never empty",
            crate::pull::in_words(&name(field))
        )));
    }
    Ok(())
}

fn both() -> ApiError {
    ApiError::BadRequest("give the ids or a filter, not both".to_owned())
}

/// The Releases and Artists `input` chooses, each in its order: its ids,
/// those its filter matches, or with neither, every one.
async fn chosen(
    state: &AppState,
    user: &User,
    input: &FillInInput,
) -> Result<(Vec<i64>, Vec<i64>), ApiError> {
    let releases = match &input.releases {
        None => Vec::new(),
        Some(selection) => match (&selection.ids, &selection.filter) {
            (Some(_), Some(_)) => return Err(both()),
            (Some(ids), None) => ids.clone(),
            (None, Some(filter)) => listing::release_ids(&state.db, user, filter.clone()).await?,
            (None, None) => {
                sqlx::query_scalar!("SELECT id FROM releases ORDER BY id")
                    .fetch_all(&state.db)
                    .await?
            }
        },
    };
    let artists = match &input.artists {
        None => Vec::new(),
        Some(selection) => match (&selection.ids, &selection.filter) {
            (Some(_), Some(_)) => return Err(both()),
            (Some(ids), None) => ids.clone(),
            (None, Some(filter)) => artist_list::ids(&state.db, user, filter).await?,
            (None, None) => {
                sqlx::query_scalar!("SELECT id FROM artists ORDER BY id")
                    .fetch_all(&state.db)
                    .await?
            }
        },
    };
    Ok((releases, artists))
}

/// Whether filling `fields` asks Discogs.
fn asks_discogs(fields: &Fields) -> bool {
    fields
        .release_fields
        .values()
        .any(|pick| *pick != Pick::MusicBrainz)
        || fields
            .artist_fields
            .values()
            .any(|pick| *pick == ArtistPick::Discogs)
}

const NO_TOKEN: &str = "fetching Discogs again needs a Discogs account: link one of your \
                        Collections to Discogs, or fill in from the Snapshots kept";

/// The Discogs token to fetch with, for `user`; `Conflict` when the run
/// would fetch from Discogs and they have none.
async fn token(
    state: &AppState,
    user: &User,
    fields: &Fields,
) -> Result<Option<discogs::Token>, ApiError> {
    let token = discogs::accounts::token_for(state, user, None).await.ok();
    if fields.fetch_again && asks_discogs(fields) && token.is_none() {
        return Err(ApiError::Conflict(NO_TOKEN.to_owned()));
    }
    Ok(token)
}

/// What a Fill-in pull would do with one field.
#[derive(Debug, Clone, Default, Serialize, ToSchema)]
pub struct FillInFieldPreview {
    /// The field: a Release's (`labels`) or an Artist's (`artist_type`).
    pub field: String,
    /// Where from: `musicbrainz`, `discogs` or `combine`.
    pub source: String,
    /// Those it would fill from the Snapshots kept: empty (for `combine`,
    /// any), with a Snapshot of the source (for `combine`, of a source
    /// they're linked to). Whether that Snapshot has a value is known by
    /// pulling.
    pub to_fill: i64,
    /// Those with a value, left alone. Never for `combine`.
    pub has_value: i64,
    /// Those not linked to the source (for `combine`, to neither): skipped.
    pub not_linked: i64,
    /// Those linked without a Snapshot of the source kept, and empty:
    /// filled only with `fetch_again`, otherwise skipped.
    pub no_snapshot: i64,
}

/// What starting a Fill-in pull would do, before it starts.
#[derive(Debug, Serialize, ToSchema)]
pub struct FillInPreview {
    /// The Releases and Artists it would take.
    pub releases: i64,
    pub artists: i64,
    /// Each chosen field, Releases' first, in the order chosen.
    pub fields: Vec<FillInFieldPreview>,
    /// Whether the User has a Discogs token to fetch with: `fetch_again`
    /// from Discogs is refused without one.
    pub discogs_account: bool,
    /// The one running now, if one is: starting another is refused.
    pub running: Option<FillInPull>,
}

/// What starting a Fill-in pull with `input` as `user` would do. Changes
/// nothing. `BadRequest` as for [`start`].
pub async fn preview(
    state: &AppState,
    user: &User,
    input: &FillInInput,
) -> Result<FillInPreview, ApiError> {
    check(input)?;
    let (releases, artists) = chosen(state, user, input).await?;
    let mut fields = Vec::new();
    if !input.fields.release_fields.is_empty() {
        let rows = sqlx::query!(
            r#"
            SELECT r.musicbrainz_id IS NOT NULL AS "mb!", r.discogs_id IS NOT NULL AS "dg!",
                   EXISTS (SELECT 1 FROM source_snapshots s
                           WHERE s.release_id = r.id AND s.source = 'musicbrainz'
                             AND s.external_id = r.musicbrainz_id::text) AS "mb_kept!",
                   EXISTS (SELECT 1 FROM source_snapshots s
                           WHERE s.release_id = r.id AND s.source = 'discogs'
                             AND s.external_id = r.discogs_id::text) AS "dg_kept!",
                   ARRAY[
                       r.date IS NULL,
                       NOT EXISTS (SELECT 1 FROM release_labels l WHERE l.release_id = r.id),
                       r.barcode IS NULL,
                       r.country IS NULL,
                       cardinality(r.genres) = 0,
                       r.release_type IS NULL,
                       r.packaging IS NULL,
                       cardinality(r.comes_with) = 0,
                       r.status IS NULL,
                       r.original_date IS NULL,
                       NOT EXISTS (SELECT 1 FROM media m JOIN tracks t ON t.medium_id = m.id
                                   WHERE m.release_id = r.id AND cardinality(t.isrcs) > 0)
                   ] AS "empty!"
            FROM releases r WHERE r.id = ANY($1)
            "#,
            &releases,
        )
        .fetch_all(&state.db)
        .await?;
        for (field, pick) in &input.fields.release_fields {
            let index = RELEASE_FIELDS
                .iter()
                .position(|f| f == field)
                .unwrap_or_default();
            let mut count = FillInFieldPreview {
                field: name(field),
                source: name(pick),
                ..FillInFieldPreview::default()
            };
            for row in &rows {
                let empty = row.empty.get(index).copied().unwrap_or(false);
                let (linked, kept) = match pick {
                    Pick::MusicBrainz => (row.mb, row.mb_kept),
                    Pick::Discogs => (row.dg, row.dg_kept),
                    Pick::Combine => (row.mb || row.dg, row.mb_kept || row.dg_kept),
                };
                tally(&mut count, *pick == Pick::Combine || empty, linked, kept);
            }
            fields.push(count);
        }
    }
    if !input.fields.artist_fields.is_empty() {
        let rows = sqlx::query!(
            r#"
            SELECT a.musicbrainz_id IS NOT NULL AS "mb!", a.discogs_id IS NOT NULL AS "dg!",
                   EXISTS (SELECT 1 FROM artist_snapshots s
                           WHERE s.artist_id = a.id AND s.source = 'musicbrainz'
                             AND s.external_id = a.musicbrainz_id::text) AS "mb_kept!",
                   EXISTS (SELECT 1 FROM artist_snapshots s
                           WHERE s.artist_id = a.id AND s.source = 'discogs'
                             AND s.external_id = a.discogs_id::text) AS "dg_kept!",
                   ARRAY[a.artist_type IS NULL, a.area IS NULL, a.country IS NULL,
                         a.begin_date IS NULL, a.end_date IS NULL,
                         a.disambiguation IS NULL] AS "empty!"
            FROM artists a WHERE a.id = ANY($1)
            "#,
            &artists,
        )
        .fetch_all(&state.db)
        .await?;
        for (field, pick) in &input.fields.artist_fields {
            let index = ARTIST_FIELDS
                .iter()
                .position(|f| f == field)
                .unwrap_or_default();
            let mut count = FillInFieldPreview {
                field: name(field),
                source: name(pick),
                ..FillInFieldPreview::default()
            };
            for row in &rows {
                let empty = row.empty.get(index).copied().unwrap_or(false);
                let (linked, kept) = match pick {
                    ArtistPick::MusicBrainz => (row.mb, row.mb_kept),
                    ArtistPick::Discogs => (row.dg, row.dg_kept),
                };
                tally(&mut count, empty, linked, kept);
            }
            fields.push(count);
        }
    }
    let running = latest(&state.db)
        .await?
        .filter(|run| run.state == FillInState::Running);
    Ok(FillInPreview {
        releases: i64::try_from(releases.len()).unwrap_or(i64::MAX),
        artists: i64::try_from(artists.len()).unwrap_or(i64::MAX),
        fields,
        discogs_account: discogs::accounts::token_for(state, user, None)
            .await
            .is_ok(),
        running,
    })
}

/// Count one object for a field: `wanted` (empty, or combined).
fn tally(count: &mut FillInFieldPreview, wanted: bool, linked: bool, kept: bool) {
    if !linked {
        count.not_linked += 1;
    } else if !wanted {
        count.has_value += 1;
    } else if kept {
        count.to_fill += 1;
    } else {
        count.no_snapshot += 1;
    }
}

/// Start a Fill-in pull as `user`, and answer it as it starts. `Conflict`
/// while one runs (saying whose, and how far it is), or when it would
/// fetch from Discogs and `user` has no Discogs token; `BadRequest` for a
/// field it can't fill.
pub async fn start(
    state: &AppState,
    user: &User,
    input: FillInInput,
) -> Result<FillInPull, ApiError> {
    check(&input)?;
    refuse_while_running(&state.db).await?;
    let token = token(state, user, &input.fields).await?;
    let (releases, artists) = chosen(state, user, &input).await?;
    let author = history::current().carried_on(history::Run::FillIn);
    let mut tx = state.db.begin().await?;
    let claimed = sqlx::query_scalar!(
        r#"
        INSERT INTO fill_in_pulls (state, user_id, fields, change_set_key)
        VALUES ('running', $1, $2, $3)
        ON CONFLICT (one) DO UPDATE
        SET state = 'running', user_id = $1, fields = $2, change_set_key = $3,
            started_at = now(), finished_at = NULL, error = NULL, stopped_by = NULL
        WHERE fill_in_pulls.state <> 'running'
        RETURNING started_at
        "#,
        user.id,
        Json(&input.fields) as _,
        author.key(),
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(started_at) = claimed else {
        drop(tx);
        refuse_while_running(&state.db).await?;
        return Err(ApiError::Conflict(
            "a Fill-in pull is running already".to_owned(),
        ));
    };
    sqlx::query!("DELETE FROM fill_in_pull_items")
        .execute(&mut *tx)
        .await?;
    let kinds: Vec<SuggestedLinkKind> = releases
        .iter()
        .map(|_| SuggestedLinkKind::Release)
        .chain(artists.iter().map(|_| SuggestedLinkKind::Artist))
        .collect();
    let ids: Vec<i64> = releases.iter().chain(&artists).copied().collect();
    sqlx::query!(
        r#"
        INSERT INTO fill_in_pull_items (position, kind, object_id)
        SELECT n::integer, kind, id
        FROM unnest($1::suggested_link_kind[], $2::bigint[]) WITH ORDINALITY AS t (kind, id, n)
        "#,
        &kinds as &[SuggestedLinkKind],
        &ids,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    spawn(state, user, started_at, input.fields, token, author).await
}

/// Carry the latest run on from its next object, as `user` (whose Discogs
/// token it then fetches with), adding to its Change set. `Conflict`
/// unless it failed, was interrupted or was cancelled, or when it would
/// fetch from Discogs and `user` has no token.
pub async fn resume(state: &AppState, user: &User) -> Result<FillInPull, ApiError> {
    let run = sqlx::query!(
        r#"SELECT fields AS "fields: Json<Fields>", change_set_key FROM fill_in_pulls"#
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::Conflict("there is no Fill-in pull to carry on".to_owned()))?;
    let fields = run.fields.0;
    let token = token(state, user, &fields).await?;
    let started_at = sqlx::query_scalar!(
        r#"
        UPDATE fill_in_pulls
        SET state = 'running', user_id = $1, started_at = now(), finished_at = NULL, error = NULL,
            stopped_by = NULL
        WHERE state IN ('failed', 'interrupted', 'cancelled')
        RETURNING started_at
        "#,
        user.id,
    )
    .fetch_optional(&state.db)
    .await?;
    let Some(started_at) = started_at else {
        refuse_while_running(&state.db).await?;
        return Err(ApiError::Conflict(
            "the Fill-in pull finished: there is nothing to carry on".to_owned(),
        ));
    };
    let author = history::current()
        .carried_on(history::Run::FillIn)
        .with_key(run.change_set_key);
    spawn(state, user, started_at, fields, token, author).await
}

/// Stop the running Fill-in pull, for a User: it stops at the next object. What it
/// filled stays, in its Change set.
pub async fn cancel(state: &AppState) -> Result<FillInPull, ApiError> {
    sqlx::query!(
        r#"
        UPDATE fill_in_pulls
        SET state = 'cancelled', stopped_by = 'user', finished_at = now(),
            error = 'stopped by User: carry it on, or start another'
        WHERE state = 'running' RETURNING 1 AS "one!"
        "#
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::Conflict("no Fill-in pull is running".to_owned()))?;
    announce(state).await;
    latest(&state.db)
        .await?
        .ok_or_else(|| sqlx::Error::RowNotFound.into())
}

/// Answer the run as it starts, and run it in the background as `author`.
async fn spawn(
    state: &AppState,
    user: &User,
    started_at: DateTime<Utc>,
    fields: Fields,
    token: Option<discogs::Token>,
    author: history::Author,
) -> Result<FillInPull, ApiError> {
    let run = latest(&state.db).await?.ok_or(sqlx::Error::RowNotFound)?;
    announce(state).await;
    let task = state.clone();
    let user = user.clone();
    tokio::spawn(history::scope(author, async move {
        if let Err(error) = go(&task, &user, started_at, &fields, token.as_ref()).await {
            tracing::error!(error = %error, "the Fill-in pull failed");
            let _ = sqlx::query!(
                r#"
                UPDATE fill_in_pulls SET state = 'failed', finished_at = now(), error = $2
                WHERE started_at = $1 AND state = 'running'
                "#,
                started_at,
                error.to_string(),
            )
            .execute(&task.db)
            .await;
        }
        announce(&task).await;
    }));
    Ok(run)
}

/// What filling one object came to.
struct Done {
    outcome: FillInOutcome,
    filled: Vec<String>,
    reason: Option<String>,
    /// Each chosen field's outcome, by its name.
    fields: BTreeMap<String, FieldDone>,
}

impl Done {
    fn skipped(reason: String, fields: BTreeMap<String, FieldDone>) -> Self {
        Self {
            outcome: FillInOutcome::Skipped,
            filled: Vec::new(),
            reason: Some(reason),
            fields,
        }
    }

    fn unchanged(fields: BTreeMap<String, FieldDone>) -> Self {
        Self {
            outcome: FillInOutcome::Unchanged,
            filled: Vec::new(),
            reason: None,
            fields,
        }
    }

    fn filled(filled: Vec<String>, fields: BTreeMap<String, FieldDone>) -> Self {
        Self {
            outcome: FillInOutcome::Filled,
            filled,
            reason: None,
            fields,
        }
    }

    fn failed(reason: String) -> Self {
        Self {
            outcome: FillInOutcome::Failed,
            filled: Vec::new(),
            reason: Some(reason),
            fields: BTreeMap::new(),
        }
    }
}

/// Whether `error` is Discogs refusing the token, which every object after
/// would meet too.
fn token_refused(error: &ApiError) -> bool {
    matches!(error, ApiError::Upstream { message, .. } if message.contains("refused the token"))
}

/// The run that started at `started_at`, from its next object.
async fn go(
    state: &AppState,
    user: &User,
    started_at: DateTime<Utc>,
    fields: &Fields,
    token: Option<&discogs::Token>,
) -> Result<(), ApiError> {
    loop {
        let next = sqlx::query!(
            r#"
            SELECT i.position, i.kind AS "kind: SuggestedLinkKind", i.object_id
            FROM fill_in_pull_items i
            WHERE i.outcome IS NULL AND EXISTS (SELECT 1 FROM fill_in_pulls f
                                                WHERE f.started_at = $1 AND f.state = 'running')
            ORDER BY i.position LIMIT 1
            "#,
            started_at,
        )
        .fetch_optional(&state.db)
        .await?;
        let Some(next) = next else {
            break;
        };
        let done = match next.kind {
            SuggestedLinkKind::Release => release(state, user, next.object_id, fields, token).await,
            SuggestedLinkKind::Artist => artist(state, user, next.object_id, fields, token).await,
        };
        let done = match done {
            Ok(done) => done,
            Err(ApiError::NotFound) => {
                Done::skipped("deleted since the run started".to_owned(), BTreeMap::new())
            }
            // Every one after would fail too: stop, to carry on once the
            // account is linked again.
            Err(error) if token_refused(&error) => {
                return Err(ApiError::Conflict(format!(
                    "{error}: link the Collection to its Discogs account again, then carry it on"
                )));
            }
            Err(ApiError::Internal(error)) => return Err(ApiError::Internal(error)),
            Err(error) => {
                tracing::warn!(
                    kind = next.kind.name(),
                    id = next.object_id,
                    error = %error,
                    "the Fill-in pull couldn't fill one in"
                );
                Done::failed(error.to_string())
            }
        };
        if !record(state, started_at, next.position, &done).await? {
            // Cancelled, or overtaken by a newer run.
            return Ok(());
        }
        announce(state).await;
    }
    sqlx::query!(
        r#"
        UPDATE fill_in_pulls SET state = 'finished', finished_at = now()
        WHERE started_at = $1 AND state = 'running'
        "#,
        started_at,
    )
    .execute(&state.db)
    .await?;
    Ok(())
}

/// Keep what an object came to, if the run is still this one and running;
/// `false` when it isn't.
async fn record(
    state: &AppState,
    started_at: DateTime<Utc>,
    position: i32,
    done: &Done,
) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    let still = sqlx::query_scalar!(
        r#"
        SELECT 1 AS "one!" FROM fill_in_pulls
        WHERE started_at = $1 AND state = 'running' FOR UPDATE
        "#,
        started_at,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if still.is_none() {
        return Ok(false);
    }
    sqlx::query!(
        r#"
        UPDATE fill_in_pull_items
        SET outcome = $2, filled = $3, reason = $4, field_outcomes = $5
        WHERE position = $1
        "#,
        position,
        done.outcome as FillInOutcome,
        &done.filled,
        done.reason,
        Json(&done.fields) as _,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

/// Fill in the Release `id`.
async fn release(
    state: &AppState,
    user: &User,
    id: i64,
    fields: &Fields,
    token: Option<&discogs::Token>,
) -> Result<Done, ApiError> {
    let links = sqlx::query!(
        "SELECT musicbrainz_id, discogs_id FROM releases WHERE id = $1",
        id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let wants = |source: Source| {
        fields.release_fields.values().any(|pick| match pick {
            Pick::MusicBrainz => source == Source::MusicBrainz,
            Pick::Discogs => source == Source::Discogs,
            Pick::Combine => true,
        })
    };
    let mut musicbrainz_snapshot_id = None;
    let mut discogs_snapshot_id = None;
    let mut missing = Vec::new();
    // Why a source wanted can't be filled from: not linked, or no Snapshot.
    let mut unusable: Vec<(Source, FieldOutcome)> = Vec::new();
    for (source, external_id) in [
        (
            Source::MusicBrainz,
            links.musicbrainz_id.map(ExternalId::MusicBrainz),
        ),
        (Source::Discogs, links.discogs_id.map(ExternalId::Discogs)),
    ] {
        if !wants(source) {
            continue;
        }
        let Some(external_id) = external_id else {
            missing.push(format!("not linked to {}", source.name()));
            unusable.push((source, FieldOutcome::NotLinked));
            continue;
        };
        if fields.fetch_again {
            match source {
                Source::MusicBrainz => {
                    musicbrainz::refresh(&state.db, &state.musicbrainz.background(), id).await?;
                }
                Source::Discogs => {
                    let token = token.ok_or_else(|| ApiError::Conflict(NO_TOKEN.to_owned()))?;
                    discogs::refresh(&state.db, &state.discogs.background(), token, id).await?;
                }
            }
        }
        match snapshots::latest(&state.db, id, &external_id).await? {
            Some(snapshot) => match source {
                Source::MusicBrainz => musicbrainz_snapshot_id = Some(snapshot.id),
                Source::Discogs => discogs_snapshot_id = Some(snapshot.id),
            },
            None => {
                missing.push(format!("no Snapshot of {} kept", source.name()));
                unusable.push((source, FieldOutcome::NoSnapshot));
            }
        }
    }
    // Why a field can't be filled when its sources can't be used: the
    // Snapshot missing over not being linked, when a combined list has one
    // of each.
    let unusable_for = |pick: Pick| -> Option<FieldOutcome> {
        let of = |source: Source| {
            unusable
                .iter()
                .find(|(s, _)| *s == source)
                .map(|(_, outcome)| *outcome)
        };
        match pick {
            Pick::MusicBrainz => of(Source::MusicBrainz),
            Pick::Discogs => of(Source::Discogs),
            Pick::Combine => match (of(Source::MusicBrainz), of(Source::Discogs)) {
                (Some(a), Some(b)) => Some(if a == FieldOutcome::NoSnapshot { a } else { b }),
                _ => None,
            },
        }
    };
    if musicbrainz_snapshot_id.is_none() && discogs_snapshot_id.is_none() {
        let outcomes = fields
            .release_fields
            .iter()
            .filter_map(|(field, pick)| Some((name(field), unusable_for(*pick)?.into())))
            .collect();
        return Ok(Done::skipped(missing.join(", "), outcomes));
    }
    // Compared again, once, when the Release changes in between.
    for _ in 0..2 {
        let diff = combined::diff_kept(
            state,
            user,
            id,
            musicbrainz_snapshot_id,
            discogs_snapshot_id,
        )
        .await?;
        let mut picks = BTreeMap::new();
        let mut outcomes = BTreeMap::new();
        for (field, pick) in &fields.release_fields {
            let Some(entry) = diff.fields.iter().find(|entry| entry.field == *field) else {
                continue;
            };
            let done: FieldDone = match pick {
                Pick::MusicBrainz | Pick::Discogs => {
                    let side = if *pick == Pick::MusicBrainz {
                        &entry.musicbrainz
                    } else {
                        &entry.discogs
                    };
                    match side {
                        None => unusable_for(*pick)
                            .unwrap_or(FieldOutcome::NoSnapshot)
                            .into(),
                        Some(_) if !combined::missing(*field, &diff.current) => {
                            FieldOutcome::HadValue.into()
                        }
                        Some(side) if side.comparison == Comparison::Missing => {
                            FieldOutcome::SourceEmpty.into()
                        }
                        Some(_) => FieldOutcome::Filled.into(),
                    }
                }
                // The Release's entries come first, so nothing goes: worth a
                // Pull only where a source adds entries.
                Pick::Combine => {
                    let gained = entry.combined.as_ref().map_or(0, |combination| {
                        combination
                            .entries
                            .iter()
                            .filter(|entry| entry.origin != combined::Origin::Release)
                            .count() as i64
                    });
                    let sides = [&entry.musicbrainz, &entry.discogs];
                    if gained > 0 {
                        FieldDone {
                            outcome: FieldOutcome::Filled,
                            entries: gained,
                        }
                    } else if sides.iter().all(|side| {
                        side.as_ref()
                            .is_none_or(|side| side.comparison == Comparison::Missing)
                    }) {
                        FieldOutcome::SourceEmpty.into()
                    } else {
                        FieldOutcome::HadValue.into()
                    }
                }
            };
            if done.outcome == FieldOutcome::Filled {
                picks.insert(*field, *pick);
            }
            outcomes.insert(name(field), done);
        }
        if picks.is_empty() {
            return Ok(Done::unchanged(outcomes));
        }
        let filled: Vec<String> = picks.keys().map(name).collect();
        let revision = [diff.revision];
        let pulled = combined::pull_kept(
            state,
            user,
            id,
            &CombinedRequest {
                picks,
                musicbrainz_snapshot_id,
                discogs_snapshot_id,
            },
            Expected::OneOf(&revision),
        )
        .await;
        match pulled {
            Ok(pulled) => {
                crate::routes::pull::publish(state, id, &pulled);
                return Ok(Done::filled(filled, outcomes));
            }
            Err(ApiError::PreconditionFailed(_)) => continue,
            Err(error) => return Err(error),
        }
    }
    Err(ApiError::Conflict(
        "the Release kept changing while it was filled in: try it again".to_owned(),
    ))
}

/// Fill in the Artist `id`.
async fn artist(
    state: &AppState,
    user: &User,
    id: i64,
    fields: &Fields,
    token: Option<&discogs::Token>,
) -> Result<Done, ApiError> {
    let artist = artists::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let current = ArtistValues::of(&artist);
    let mut sides: Vec<(ArtistPick, i64, ArtistValues)> = Vec::new();
    let mut missing = Vec::new();
    // Why a source wanted can't be filled from: not linked, or no Snapshot.
    let mut unusable: Vec<(ArtistPick, FieldOutcome)> = Vec::new();
    for (pick, source, external_id) in [
        (
            ArtistPick::MusicBrainz,
            Source::MusicBrainz,
            artist.musicbrainz_id.map(|id| id.hyphenated().to_string()),
        ),
        (
            ArtistPick::Discogs,
            Source::Discogs,
            artist.discogs_id.map(|id| id.to_string()),
        ),
    ] {
        if !fields.artist_fields.values().any(|p| *p == pick) {
            continue;
        }
        let Some(external_id) = external_id else {
            missing.push(format!("not linked to {}", source.name()));
            unusable.push((pick, FieldOutcome::NotLinked));
            continue;
        };
        if fields.fetch_again {
            match (source, artist.musicbrainz_id, artist.discogs_id) {
                (Source::MusicBrainz, Some(mbid), _) => {
                    artist_snapshots::fetch_musicbrainz(
                        &state.db,
                        &state.musicbrainz.background(),
                        id,
                        mbid,
                    )
                    .await?;
                }
                (Source::Discogs, _, Some(discogs_id)) => {
                    let token = token.ok_or_else(|| ApiError::Conflict(NO_TOKEN.to_owned()))?;
                    artist_snapshots::fetch_discogs(
                        &state.db,
                        &state.discogs.background(),
                        token,
                        id,
                        discogs_id,
                    )
                    .await?;
                }
                _ => {}
            }
        }
        match artist_snapshots::latest(&state.db, id, source, &external_id).await? {
            Some(snapshot) => {
                let upstream = ArtistValues::upstream(&snapshot)?;
                sides.push((pick, snapshot.id, upstream));
            }
            None => {
                missing.push(format!("no Snapshot of {} kept", source.name()));
                unusable.push((pick, FieldOutcome::NoSnapshot));
            }
        }
    }
    let mut picks = BTreeMap::new();
    let mut outcomes = BTreeMap::new();
    for (field, pick) in &fields.artist_fields {
        let outcome = match sides.iter().find(|(p, ..)| p == pick) {
            None => unusable
                .iter()
                .find(|(p, _)| p == pick)
                .map_or(FieldOutcome::NoSnapshot, |(_, outcome)| *outcome),
            Some(_) if !current.get(*field).is_null() => FieldOutcome::HadValue,
            Some((_, _, upstream)) if upstream.get(*field).is_null() => FieldOutcome::SourceEmpty,
            Some(_) => {
                picks.insert(*field, *pick);
                FieldOutcome::Filled
            }
        };
        outcomes.insert(name(field), FieldDone::from(outcome));
    }
    if sides.is_empty() {
        return Ok(Done::skipped(missing.join(", "), outcomes));
    }
    if picks.is_empty() {
        return Ok(Done::unchanged(outcomes));
    }
    let snapshot_of = |pick| {
        sides
            .iter()
            .find(|(p, ..)| *p == pick)
            .map(|(_, id, _)| *id)
    };
    let filled: Vec<String> = picks.keys().map(name).collect();
    artist_pull::pull(
        state,
        user,
        id,
        &ArtistPullRequest {
            picks,
            musicbrainz_snapshot_id: snapshot_of(ArtistPick::MusicBrainz),
            discogs_snapshot_id: snapshot_of(ArtistPick::Discogs),
        },
    )
    .await?;
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    Ok(Done::filled(filled, outcomes))
}
