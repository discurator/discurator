//! The first import of a Collection from its Discogs account: every item of
//! the account's collection becomes a [suggested Copy](crate::suggested_copies),
//! which a User then accepts as a Copy, in bulk, or dismisses.
//!
//! # A run
//!
//! [`start`] claims the Collection's import row (one run at a time), reads
//! and publishes it as it starts, which is the answer, and only then spawns
//! [`run`], which goes on after the request (a run spawned first can move
//! on, or finish, before the read: #309):
//!
//! 1. **Listing.** It pages through the collection's "All" folder, oldest
//!    item first, [`PER_PAGE`] at a time, and keeps each item as a suggested
//!    Copy, by its instance id: the Discogs release, the folder, when it was
//!    added, what Discogs listed of the release, and the item's field values
//!    mapped through the account's fields ([`map_values`]). Items the
//!    Collection's [import filter](super::filter) doesn't take (by format or
//!    folder) aren't suggested, and their suggestions are withdrawn; the run
//!    counts them. Items that are Copies already aren't suggested, whatever
//!    the filter says: they are [reconciled](sync) with their Copies, which
//!    is what makes running it again a pull. A run that
//!    listed every item Discogs counted deletes the suggestions of items no
//!    longer there, and records Copies whose items are gone as conflicts.
//! 2. **Fetching.** For each Discogs release among them that no Release is
//!    linked to, it fetches the release and keeps the document on its
//!    suggestions, to create the Release from when one is accepted. A
//!    release that is linked meanwhile, perhaps by another Collection's
//!    import, isn't fetched.
//!
//! Every request goes through the one client, with the Collection's own
//! token, so it keeps to that token's rate limit: a few hundred items are
//! a few pages and, at worst, a request a second for each release.
//! Progress is the import's row, published as `discogs_import_changed`.
//!
//! # Running it again
//!
//! A run keeps what it has done as it goes, so it is safe to stop and to
//! run again: items are matched by instance id, a document already fetched
//! isn't fetched again (unless the item now names another release), and a
//! dismissed suggestion stays dismissed. A run that fails (Discogs refusing
//! the token, or limiting requests past the client's retries) or is
//! interrupted by the server stopping ([`interrupt_running`]) carries on
//! from there when run again.
//!
//! # Values
//!
//! The item's values are mapped by the account's fields' roles
//! ([`accounts::FieldRole`]): what an option means for the conditions (the
//! grade its text names, or the one the User mapped an account's own
//! option to, [`conditions`]), the text for Sleeve Type and Notes. A value
//! that doesn't map, such as an account's own Sleeve Condition option
//! ("Needs Cleaning") that isn't mapped yet, a field Discurator has no
//! place for, or notes over the length limit, isn't guessed at: the field is
//! left empty and the value reported among the suggestion's `problems`.
//! Discogs grades a collection item's media as a whole, so every Disc of
//! the Copy gets its Media Condition.
//!
//! # Locks
//!
//! Writes of suggested Copies lock the Collection's Discogs link
//! `FOR KEY SHARE` before any suggestion, as unlinking (and relinking to
//! another account) locks the link and then deletes them. A page of the
//! listing locks it `FOR SHARE` instead, to read the import filter as
//! saved ([`super::filter`]'s Locks).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use std::collections::HashSet;

use super::{Error, Token, accounts, conditions, filter::ImportFilter, mapping, model, sync};
use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    condition::{Condition, SleeveCondition},
    error::ApiError,
    events::LiveEvent,
    history, locations,
    releases::{self, FIELD_MAX_CHARS, NOTES_MAX_CHARS},
    suggested_copies::{self, Status},
};

/// How many items a page of the collection asks for: Discogs' most.
pub const PER_PAGE: u32 = 100;

/// The folder every item is in.
const ALL_FOLDER: i64 = 0;

// --- Mapping an item's values ---

/// A value of a collection item that didn't map to the Copy, and why. The
/// field it belongs to is left empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SuggestedCopyProblem)]
pub struct Problem {
    /// The Discogs field's name.
    #[schema(example = "Sleeve Condition")]
    pub field: String,
    /// The item's value for it, as Discogs has it.
    #[schema(example = "Needs Cleaning")]
    pub value: String,
    /// Why it didn't map, for people.
    #[schema(example = "names no grade on the Discogs scale, so the sleeve is left not graded")]
    pub message: String,
}

/// What a collection item's values give a Copy.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Mapped {
    pub media_condition: Option<Condition>,
    pub sleeve_condition: Option<SleeveCondition>,
    pub sleeve_type: Option<String>,
    pub notes: Option<String>,
    pub problems: Vec<Problem>,
    /// The roles of the fields whose values didn't map.
    pub unreadable: Vec<accounts::FieldRole>,
}

/// Map a collection item's `notes` (its value for each field) through the
/// account's `fields`, as [`accounts::kept_fields`] gives them (with the
/// User's mapping of condition options). Empty values are none.
pub fn map_values(notes: &[model::ItemNote], fields: &[accounts::Field]) -> Mapped {
    use accounts::FieldRole;
    use conditions::ConditionField;
    const MAP_IT: &str = "map the option to a grade for the Collection's Discogs account, then \
                          run the import again";
    let mut mapped = Mapped::default();
    for note in notes {
        let value = note.value.trim();
        if value.is_empty() {
            continue;
        }
        let field = note
            .field_id
            .and_then(|id| fields.iter().find(|field| field.id == id));
        let Some(field) = field else {
            mapped.problems.push(Problem {
                field: note
                    .field_id
                    .map_or_else(|| "a field".to_owned(), |id| format!("field {id}")),
                value: value.to_owned(),
                message: "isn't one of the account's fields as Discurator last fetched them: \
                          refresh the Discogs link and run the import again"
                    .to_owned(),
            });
            continue;
        };
        let mut problem = |message: String| {
            if let Some(role) = field.role {
                mapped.unreadable.push(role);
            }
            mapped.problems.push(Problem {
                field: field.name.clone(),
                value: value.to_owned(),
                message,
            });
        };
        match field.role {
            Some(FieldRole::MediaCondition) => {
                match conditions::read(ConditionField::Media, field, value) {
                    Some(grade) => mapped.media_condition = grade.and_then(SleeveCondition::grade),
                    None if accounts::grade(value).is_some() => problem(format!(
                        "is a Sleeve Condition, not a Media Condition, so the Discs are left not \
                         graded: {MAP_IT}"
                    )),
                    None => problem(format!(
                        "names no grade on the Discogs scale, so the Discs are left not graded: \
                         {MAP_IT}"
                    )),
                }
            }
            Some(FieldRole::SleeveCondition) => {
                match conditions::read(ConditionField::Sleeve, field, value) {
                    Some(grade) => mapped.sleeve_condition = grade,
                    None => problem(format!(
                        "names no grade on the Discogs scale, so the sleeve is left not graded: \
                         {MAP_IT}"
                    )),
                }
            }
            Some(FieldRole::SleeveType) => {
                match releases::plain(Some(value), "Sleeve type", FIELD_MAX_CHARS, false) {
                    Ok(text) => mapped.sleeve_type = text,
                    Err(error) => problem(format!("{error}, so it isn't kept")),
                }
            }
            Some(FieldRole::Notes) => {
                match releases::plain(Some(value), "notes", NOTES_MAX_CHARS, true) {
                    Ok(text) => mapped.notes = text,
                    Err(error) => problem(format!("{error}, so they aren't kept")),
                }
            }
            None => problem("Discurator has no place for this field, so it isn't kept".to_owned()),
        }
    }
    mapped
}

// --- The import's state ---

/// Where a Collection's import is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "discogs_import_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsImportState)]
pub enum ImportState {
    /// It was never run (or the Collection was linked to another account
    /// since).
    NotStarted,
    /// Listing the collection or fetching releases.
    Running,
    /// Done: every item is a suggested Copy (or a Copy already).
    Finished,
    /// Stopped by an error, which `error` says: run it again to carry on.
    Failed,
    /// Stopped by the server stopping: run it again to carry on.
    Interrupted,
}

/// How many of a Collection's suggested Copies there are, by status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SuggestedCopyCounts)]
pub struct SuggestionCounts {
    /// Those not dismissed.
    pub pending: i64,
    /// Not dismissed, and a Release is linked to their Discogs release
    /// (those that match a Copy aside).
    pub matched: i64,
    /// Not dismissed, and one of the Collection's Copies that isn't a
    /// Discogs item yet: accepting them links those Copies.
    pub matched_copy: i64,
    /// Not dismissed, and a new Release is created from their Discogs
    /// release when one is accepted.
    pub new_release: i64,
    /// Not dismissed, and their Discogs release is still to be fetched.
    pub waiting: i64,
    /// Not dismissed, and their Discogs release couldn't be fetched.
    pub failed: i64,
    /// Not dismissed, and not matching a Copy: with values that didn't
    /// map, whose release couldn't be fetched, or that Copies may be but
    /// none is sure.
    pub needs_review: i64,
    pub dismissed: i64,
}

/// A Collection's import from its Discogs account, and its suggested
/// Copies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsImport)]
pub struct Import {
    pub state: ImportState,
    /// The Location new suggested Copies get, if any.
    pub location_id: Option<i64>,
    /// When the latest run started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it stopped.
    pub finished_at: Option<DateTime<Utc>>,
    /// How many items Discogs says the collection has, once it has said.
    pub items_total: Option<i64>,
    /// How many of them the run has listed.
    pub items_listed: i64,
    /// How many Discogs releases no Release is linked to the run fetches.
    pub releases_total: i64,
    /// How many of them it has fetched.
    pub releases_fetched: i64,
    /// Why it failed or was interrupted, for people.
    pub error: Option<String>,
    /// How many Copies the run wrote Discogs' changes to.
    pub copies_updated: i64,
    /// How many conflicts it found that weren't there before.
    pub conflicts_found: i64,
    /// How many items it found that weren't suggested before.
    pub items_suggested: i64,
    /// How many items it left out because the Collection's import filter
    /// (`/api/collections/{id}/discogs/import-filter`) doesn't take them:
    /// not suggested, and their suggestions withdrawn. Items that are
    /// Copies already aren't counted; they stay linked.
    pub items_skipped: i64,
    /// The Collection's suggested Copies now.
    pub suggestions: SuggestionCounts,
    /// How many of the Collection's fields are in conflict now
    /// (`/api/collections/{id}/discogs/conflicts`).
    pub conflicts: i64,
    /// When the server pulls from Discogs next, running the import again:
    /// `null` while it runs, before the first run, and when the server
    /// doesn't pull on a schedule.
    pub next_pull_at: Option<DateTime<Utc>>,
}

/// How to start an import.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsImportInput)]
pub struct ImportInput {
    /// The Location the items it suggests as Copies get; each can be
    /// changed before it is accepted. Left out or `null`, none. Suggestions
    /// kept from an earlier run keep theirs.
    #[serde(default)]
    pub location_id: Option<i64>,
}

struct Row {
    state: ImportState,
    location_id: Option<i64>,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    items_total: Option<i32>,
    items_listed: i32,
    releases_total: i32,
    releases_fetched: i32,
    error: Option<String>,
    copies_updated: i32,
    conflicts_found: i32,
    items_suggested: i32,
    items_skipped: i32,
}

async fn counts(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<SuggestionCounts> {
    let mut counts = SuggestionCounts::default();
    for brief in suggested_copies::overview(db, collection_id).await? {
        if brief.dismissed {
            counts.dismissed += 1;
            continue;
        }
        counts.pending += 1;
        match brief.status {
            Status::Matched => counts.matched += 1,
            Status::NewRelease => counts.new_release += 1,
            Status::Waiting => counts.waiting += 1,
            Status::Failed => counts.failed += 1,
            Status::MatchedCopy => counts.matched_copy += 1,
        }
        if brief.needs_review {
            counts.needs_review += 1;
        }
    }
    Ok(counts)
}

async fn row(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<Option<Row>> {
    sqlx::query_as!(
        Row,
        r#"
        SELECT state AS "state: ImportState", location_id, started_at, finished_at,
               items_total, items_listed, releases_total, releases_fetched, error,
               copies_updated, conflicts_found, items_suggested, items_skipped
        FROM discogs_imports WHERE collection_id = $1
        "#,
        collection_id,
    )
    .fetch_optional(db)
    .await
}

/// The import as it stands, without an access check.
async fn load(db: &PgPool, collection_id: i64) -> sqlx::Result<Import> {
    let mut tx = db.begin().await?;
    // One snapshot for both, so the state and the counts are from the same
    // moment. Suggestions are committed before the state says finished, so
    // a client polling for the end then sees every one of them (#217).
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let suggestions = counts(&mut tx, collection_id).await?;
    let row = row(&mut tx, collection_id).await?;
    let conflicts = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM discogs_conflicts WHERE collection_id = $1"#,
        collection_id
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(match row {
        Some(row) => Import {
            next_pull_at: match (row.state, sync::every()) {
                (ImportState::Running, _) | (_, None) => None,
                (_, Some(every)) => chrono::TimeDelta::from_std(every).ok().and_then(|every| {
                    row.finished_at
                        .unwrap_or(row.started_at)
                        .checked_add_signed(every)
                }),
            },
            copies_updated: row.copies_updated.into(),
            conflicts_found: row.conflicts_found.into(),
            items_suggested: row.items_suggested.into(),
            items_skipped: row.items_skipped.into(),
            conflicts,
            state: row.state,
            location_id: row.location_id,
            started_at: Some(row.started_at),
            finished_at: row.finished_at,
            items_total: row.items_total.map(Into::into),
            items_listed: row.items_listed.into(),
            releases_total: row.releases_total.into(),
            releases_fetched: row.releases_fetched.into(),
            error: row.error,
            suggestions,
        },
        None => Import {
            state: ImportState::NotStarted,
            location_id: None,
            started_at: None,
            finished_at: None,
            items_total: None,
            items_listed: 0,
            releases_total: 0,
            releases_fetched: 0,
            error: None,
            copies_updated: 0,
            conflicts_found: 0,
            items_suggested: 0,
            items_skipped: 0,
            suggestions,
            conflicts,
            next_pull_at: None,
        },
    })
}

/// The Collection `id`'s import. `NotFound` when there is no such
/// Collection.
pub async fn get(state: &AppState, user: &User, id: i64) -> Result<Import, ApiError> {
    let mut conn = state.db.acquire().await?;
    let level = collections::access(&mut conn, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)?;
    drop(conn);
    Ok(load(&state.db, id).await?)
}

async fn publish(state: &AppState, collection_id: i64) {
    match load(&state.db, collection_id).await {
        Ok(import) => announce(state, collection_id, &import),
        Err(error) => tracing::warn!(
            collection = collection_id,
            error = %error,
            "couldn't read the Discogs import to publish its progress"
        ),
    }
}

fn announce(state: &AppState, collection_id: i64, import: &Import) {
    state.events.publish(LiveEvent::DiscogsImportChanged {
        collection_id,
        state: import.state,
        items_listed: import.items_listed,
        items_total: import.items_total,
        releases_fetched: import.releases_fetched,
        releases_total: import.releases_total,
    });
}

/// Run the import that started at `started_at` in the background, and
/// answer it as it starts. The import is read and published first: once the
/// run is going, a read can see its progress, or find it finished (#309).
async fn spawn_run(
    state: &AppState,
    id: i64,
    started_at: DateTime<Utc>,
) -> Result<Import, ApiError> {
    let started = load(&state.db, id).await;
    if let Ok(import) = &started {
        announce(state, id, import);
    }
    let task = state.clone();
    // A Discogs pull: one Change set, carried on from the request that
    // started it, or the server's own when it is scheduled.
    let author = history::current().carried_on(history::Run::DiscogsPull);
    tokio::spawn(history::scope(author, async move {
        run(task, id, started_at).await
    }));
    Ok(started?)
}

// --- Running it ---

/// Start the Collection `id`'s import, or run it again, in the background:
/// the answer is the import as it starts. `NotFound` when there is no such
/// Collection; `BadRequest` for a Location that doesn't exist; `Conflict`
/// when it isn't linked, its token can't be used, or it is running.
pub async fn start(
    state: &AppState,
    user: &User,
    id: i64,
    input: &ImportInput,
) -> Result<Import, ApiError> {
    let mut tx = state.db.begin().await?;
    let level = collections::access(&mut tx, user, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    let linked = sqlx::query_scalar!(
        "SELECT discogs_user_id FROM discogs_accounts WHERE collection_id = $1 FOR KEY SHARE",
        id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if linked.is_none() {
        return Err(not_linked());
    }
    if let Some(location) = input.location_id {
        locations::require(&mut tx, location).await?;
    }
    // Before claiming the row: a token that doesn't open is the User's to
    // fix, and nothing should look as if it ran.
    accounts::token(state, id).await?;
    let started_at = sqlx::query_scalar!(
        r#"
        INSERT INTO discogs_imports (collection_id, discogs_user_id, state, location_id)
        SELECT collection_id, discogs_user_id, 'running', $2
        FROM discogs_accounts WHERE collection_id = $1
        ON CONFLICT (collection_id) DO UPDATE SET
            discogs_user_id = excluded.discogs_user_id,
            state = 'running',
            location_id = excluded.location_id,
            started_at = now(),
            finished_at = NULL,
            items_total = NULL,
            items_listed = 0,
            releases_total = 0,
            releases_fetched = 0,
            error = NULL,
            copies_updated = 0,
            conflicts_found = 0,
            items_suggested = 0,
            items_skipped = 0
        WHERE discogs_imports.state <> 'running'
        RETURNING started_at
        "#,
        id,
        input.location_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict("the Collection's Discogs import is running already".to_owned())
    })?;
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        "started the Collection's Discogs import"
    );
    spawn_run(state, id, started_at).await
}

/// Pull the Collection `id` from its Discogs account: run its import again,
/// with the Location it had, as the signed-in `user` asked.
pub async fn pull(state: &AppState, user: &User, id: i64) -> Result<Import, ApiError> {
    let mut conn = state.db.acquire().await?;
    let level = collections::access(&mut conn, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    drop(conn);
    let import = restart(state, id).await?;
    tracing::info!(collection = id, user = user.id, "started a Discogs pull");
    Ok(import)
}

/// Run the Collection `id`'s import again, with the Location it had: a
/// pull, answered as it starts. `Conflict` when it isn't linked, its token
/// doesn't open, it has never been imported, or it is running.
pub(crate) async fn restart(state: &AppState, id: i64) -> Result<Import, ApiError> {
    accounts::token(state, id).await?;
    let mut tx = state.db.begin().await?;
    collections::owner(&mut tx, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    sqlx::query_scalar!(
        "SELECT discogs_user_id FROM discogs_accounts WHERE collection_id = $1 FOR KEY SHARE",
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_linked)?;
    let was = sqlx::query_scalar!(
        r#"
        SELECT state AS "state: ImportState" FROM discogs_imports WHERE collection_id = $1
        FOR NO KEY UPDATE
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict(
            "the Collection hasn't been imported from Discogs yet: import it first".to_owned(),
        )
    })?;
    if was == ImportState::Running {
        return Err(ApiError::Conflict(
            "the Collection's Discogs import is running already".to_owned(),
        ));
    }
    let started_at = sqlx::query_scalar!(
        r#"
        UPDATE discogs_imports i SET
            discogs_user_id = a.discogs_user_id,
            state = 'running',
            started_at = now(),
            finished_at = NULL,
            items_total = NULL,
            items_listed = 0,
            releases_total = 0,
            releases_fetched = 0,
            error = NULL,
            copies_updated = 0,
            conflicts_found = 0,
            items_suggested = 0,
            items_skipped = 0
        FROM discogs_accounts a
        WHERE i.collection_id = $1 AND a.collection_id = i.collection_id
        RETURNING i.started_at
        "#,
        id,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    spawn_run(state, id, started_at).await
}

fn not_linked() -> ApiError {
    ApiError::Conflict("the Collection isn't linked to a Discogs account".to_owned())
}

/// Mark the imports the server was running when it last stopped as
/// interrupted, at startup. Running one again carries on from where it
/// was.
pub async fn interrupt_running(db: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE discogs_imports
        SET state = 'interrupted', finished_at = now(),
            error = 'the server stopped while it ran: run it again to carry on'
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

/// Why a run stopped before the end.
enum Stop {
    /// The run isn't the Collection's latest any more: it was unlinked,
    /// linked to another account, or its row was marked interrupted.
    Overtaken,
    /// It failed, for this reason, for people.
    Failed(String),
}

impl From<sqlx::Error> for Stop {
    fn from(error: sqlx::Error) -> Self {
        tracing::error!(error = %error, "the Discogs import failed");
        Self::Failed("the server failed: its log says why".to_owned())
    }
}

impl From<ApiError> for Stop {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Internal(error) => {
                tracing::error!(error = format!("{error:#}"), "the Discogs import failed");
                Self::Failed("the server failed: its log says why".to_owned())
            }
            error => Self::Failed(error.to_string()),
        }
    }
}

/// A Discogs error that stops the run.
fn stopped_by(error: Error) -> Stop {
    Stop::Failed(match error {
        Error::Unauthorized => "Discogs no longer accepts the token the Collection was linked \
                                with: link it again with a new one, and run the import again"
            .to_owned(),
        Error::Busy => {
            "Discogs kept limiting requests: run the import again to carry on".to_owned()
        }
        Error::Unreachable(_) => {
            "Discogs couldn't be reached: run the import again to carry on".to_owned()
        }
        error => format!("{error}: run the import again to carry on"),
    })
}

/// What one run works with.
struct Run<'a> {
    state: &'a AppState,
    collection_id: i64,
    /// The run's identity: its row's `started_at`.
    started_at: DateTime<Utc>,
}

/// The Collection `collection_id`'s import, from listing to the end, as the
/// run that started at `started_at`; its row says how it ended.
pub(crate) async fn run(state: AppState, collection_id: i64, started_at: DateTime<Utc>) {
    let run = Run {
        state: &state,
        collection_id,
        started_at,
    };
    let (ended, error) = match run.import().await {
        Ok(()) => (ImportState::Finished, None),
        Err(Stop::Overtaken) => {
            tracing::info!(
                collection = collection_id,
                "stopped the Collection's Discogs import: it was unlinked or linked again"
            );
            return;
        }
        Err(Stop::Failed(message)) => (ImportState::Failed, Some(message)),
    };
    let written = sqlx::query!(
        r#"
        UPDATE discogs_imports SET state = $3, error = $4, finished_at = now()
        WHERE collection_id = $1 AND started_at = $2 AND state = 'running'
        "#,
        collection_id,
        started_at,
        ended as ImportState,
        error,
    )
    .execute(&state.db)
    .await;
    match (&written, &error) {
        (Err(written), _) => tracing::error!(
            collection = collection_id,
            error = %written,
            "couldn't record how the Discogs import ended"
        ),
        (Ok(_), None) => tracing::info!(
            collection = collection_id,
            "finished the Collection's Discogs import"
        ),
        (Ok(_), Some(error)) => tracing::warn!(
            collection = collection_id,
            error,
            "the Collection's Discogs import failed"
        ),
    }
    publish(&state, collection_id).await;
}

impl Run<'_> {
    async fn import(&self) -> Result<(), Stop> {
        let state = self.state;
        let id = self.collection_id;
        // The fields map the values, so they had better be today's.
        accounts::fresh(state, id).await?;
        // With the User's mapping as it is now: mapping an option and
        // running the import again fills in what it left empty.
        let fields = accounts::kept_fields(&mut *state.db.acquire().await?, id).await?;
        let token = accounts::token(state, id).await?;
        let account = sqlx::query!(
            r#"
            SELECT a.username, a.discogs_user_id, i.location_id
            FROM discogs_accounts a JOIN discogs_imports i USING (collection_id)
            WHERE a.collection_id = $1 AND i.started_at = $2 AND i.state = 'running'
                AND i.discogs_user_id = a.discogs_user_id
            "#,
            id,
            self.started_at,
        )
        .fetch_optional(&state.db)
        .await?
        .ok_or(Stop::Overtaken)?;

        let mut page = 1;
        let mut listed = 0i64;
        let mut seen = HashSet::new();
        let total = loop {
            let found = state
                .discogs
                .collection_items(&token, &account.username, ALL_FOLDER, PER_PAGE, page)
                .await
                .map_err(stopped_by)?;
            let pagination = found.pagination.as_ref();
            let total = pagination.and_then(|pagination| pagination.items);
            let pages = pagination.and_then(|pagination| pagination.pages);
            listed += self
                .keep(
                    account.discogs_user_id,
                    account.location_id,
                    &found.releases,
                    &fields,
                )
                .await?;
            seen.extend(found.releases.iter().filter_map(|item| item.instance_id));
            self.progress(Progress::Listed { listed, total }).await?;
            if found.releases.is_empty() || pages.is_none_or(|pages| i64::from(page) >= pages) {
                break total;
            }
            page += 1;
        };
        // Only a listing that saw every item can tell what is gone: items
        // removed meanwhile move the others up a page, past the listing.
        if total == Some(listed) {
            let gone = sqlx::query!(
                "DELETE FROM suggested_copies WHERE collection_id = $1 AND listed_at < $2",
                id,
                self.started_at,
            )
            .execute(&state.db)
            .await?
            .rows_affected();
            if gone > 0 {
                tracing::info!(
                    collection = id,
                    gone,
                    "deleted the suggested Copies of items gone from the Discogs collection"
                );
            }
            let removed = sync::removed(&state.db, id, account.discogs_user_id, &seen).await?;
            if removed > 0 {
                tracing::info!(
                    collection = id,
                    removed,
                    "Copies' items are gone from the Discogs collection"
                );
                self.tally(Tally {
                    conflicts: removed,
                    ..Tally::default()
                })
                .await?;
                state
                    .events
                    .publish(LiveEvent::DiscogsConflictsChanged { collection_id: id });
            }
        }
        // Accepted while the listing kept them.
        sqlx::query!(
            r#"
            DELETE FROM suggested_copies s
            WHERE s.collection_id = $1
                AND EXISTS (SELECT 1 FROM copies c
                            WHERE c.discogs_instance_id = s.discogs_instance_id)
            "#,
            id,
        )
        .execute(&state.db)
        .await?;

        let wanted = sqlx::query_scalar!(
            r#"
            SELECT DISTINCT s.discogs_release_id
            FROM suggested_copies s
            WHERE s.collection_id = $1 AND NOT s.dismissed AND s.release_document IS NULL
                AND NOT EXISTS (SELECT 1 FROM releases r WHERE r.discogs_id = s.discogs_release_id)
            ORDER BY s.discogs_release_id
            "#,
            id,
        )
        .fetch_all(&state.db)
        .await?;
        let total = wanted.len() as i64;
        self.progress(Progress::Fetching { fetched: 0, total })
            .await?;
        for (release, fetched) in wanted.into_iter().zip(1..) {
            self.fetch(&token, release).await?;
            self.progress(Progress::Fetching { fetched, total }).await?;
        }
        Ok(())
    }

    /// Keep one page of `items` as suggested Copies, in one transaction;
    /// how many items it had.
    async fn keep(
        &self,
        discogs_user_id: i64,
        location_id: Option<i64>,
        items: &[model::CollectionItem],
        fields: &[accounts::Field],
    ) -> Result<i64, Stop> {
        let id = self.collection_id;
        let mut tx = self.state.db.begin().await?;
        // The link before the suggestions (see the module docs), and still
        // the account this run reads. `FOR SHARE`, to read the import
        // filter as saved: a save waits for this page, or this page for it
        // (`filter`'s Locks).
        let link = sqlx::query!(
            r#"
            SELECT discogs_user_id, import_formats, import_folder_ids
            FROM discogs_accounts WHERE collection_id = $1 FOR SHARE
            "#,
            id,
        )
        .fetch_optional(&mut *tx)
        .await?
        .filter(|link| link.discogs_user_id == discogs_user_id)
        .ok_or(Stop::Overtaken)?;
        let filter = ImportFilter {
            formats: link.import_formats,
            folder_ids: link.import_folder_ids,
        };
        // A Location deleted since the run started gives none.
        let location_id = match location_id {
            Some(location) => {
                sqlx::query_scalar!(
                    "SELECT id FROM locations WHERE id = $1 FOR KEY SHARE",
                    location
                )
                .fetch_optional(&mut *tx)
                .await?
            }
            None => None,
        };
        let mut count = 0;
        let mut suggested = 0;
        let mut outside = Vec::new();
        for item in items {
            count += 1;
            let (Some(release_id), Some(instance_id)) = (item.id, item.instance_id) else {
                tracing::warn!(
                    collection = id,
                    "skipped a Discogs collection item without a release or instance id"
                );
                continue;
            };
            if !filter.admits(&item.basic_information, item.folder_id) {
                outside.push(instance_id);
                continue;
            }
            let mapped = map_values(&item.notes, fields);
            let date_added = DateTime::parse_from_rfc3339(item.date_added.trim())
                .ok()
                .map(|date| date.with_timezone(&Utc));
            let listing = if item.basic_information.is_object() {
                item.basic_information.clone()
            } else {
                serde_json::json!({})
            };
            let inserted = sqlx::query_scalar!(
                r#"
                INSERT INTO suggested_copies
                    (collection_id, discogs_instance_id, discogs_release_id, discogs_folder_id,
                     date_added, listing, media_condition, sleeve_condition, sleeve_type, notes,
                     problems, location_id, listed_at)
                SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13
                WHERE NOT EXISTS (SELECT 1 FROM copies WHERE discogs_instance_id = $2)
                ON CONFLICT (discogs_instance_id) DO UPDATE SET
                    discogs_release_id = excluded.discogs_release_id,
                    discogs_folder_id = excluded.discogs_folder_id,
                    date_added = excluded.date_added,
                    listing = excluded.listing,
                    media_condition = excluded.media_condition,
                    sleeve_condition = excluded.sleeve_condition,
                    sleeve_type = excluded.sleeve_type,
                    notes = excluded.notes,
                    problems = excluded.problems,
                    listed_at = excluded.listed_at,
                    -- What was fetched is of the release the item named.
                    release_document = CASE
                        WHEN suggested_copies.discogs_release_id = excluded.discogs_release_id
                        THEN suggested_copies.release_document END,
                    release_warnings = CASE
                        WHEN suggested_copies.discogs_release_id = excluded.discogs_release_id
                        THEN suggested_copies.release_warnings ELSE '{}' END,
                    release_error = CASE
                        WHEN suggested_copies.discogs_release_id = excluded.discogs_release_id
                        THEN suggested_copies.release_error END,
                    barcodes = CASE
                        WHEN suggested_copies.discogs_release_id = excluded.discogs_release_id
                        THEN suggested_copies.barcodes ELSE '{}' END,
                    updated_at = now()
                WHERE suggested_copies.collection_id = excluded.collection_id
                RETURNING (xmax = 0) AS "inserted!"
                "#,
                id,
                instance_id,
                release_id,
                item.folder_id.filter(|folder| *folder > ALL_FOLDER),
                date_added,
                listing,
                mapped.media_condition as Option<Condition>,
                mapped.sleeve_condition as Option<SleeveCondition>,
                mapped.sleeve_type,
                mapped.notes,
                Json(&mapped.problems) as _,
                location_id,
                self.started_at,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if inserted == Some(true) {
                suggested += 1;
            }
        }
        // Items outside the filter: their suggestions are withdrawn, and
        // those that aren't Copies are what it skipped. Copies stay linked,
        // and are reconciled below like the rest.
        let mut skipped = 0;
        if !outside.is_empty() {
            let withdrawn = sqlx::query!(
                "DELETE FROM suggested_copies WHERE collection_id = $1 \
                 AND discogs_instance_id = ANY ($2)",
                id,
                &outside,
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if withdrawn > 0 {
                tracing::info!(
                    collection = id,
                    withdrawn,
                    "withdrew suggested Copies the Discogs import filter doesn't take"
                );
            }
            skipped = sqlx::query_scalar!(
                r#"
                SELECT count(*) AS "count!" FROM unnest($1::bigint[]) AS item (instance_id)
                WHERE NOT EXISTS (SELECT 1 FROM copies c
                                  WHERE c.discogs_instance_id = item.instance_id)
                "#,
                &outside,
            )
            .fetch_one(&mut *tx)
            .await?;
        }
        tx.commit().await?;

        // The items that are Copies of the Collection.
        let instances: Vec<i64> = items.iter().filter_map(|item| item.instance_id).collect();
        let copies = sqlx::query!(
            r#"
            SELECT id, discogs_instance_id AS "instance_id!" FROM copies
            WHERE collection_id = $1 AND discogs_instance_id = ANY ($2)
            "#,
            id,
            &instances,
        )
        .fetch_all(&self.state.db)
        .await?;
        let (mut updated, mut conflicts, mut conflicts_changed) = (0, 0, false);
        for copy in copies {
            let Some(item) = items
                .iter()
                .find(|item| item.instance_id == Some(copy.instance_id))
            else {
                continue;
            };
            let remote = sync::remote_values(item, fields);
            let reconciled = sync::reconcile(
                &self.state.db,
                id,
                discogs_user_id,
                copy.id,
                copy.instance_id,
                &remote,
                sync::By::Pull {
                    push_waiting: false,
                },
            )
            .await?;
            let Some(reconciled) = reconciled else {
                continue;
            };
            conflicts += reconciled.new_conflicts;
            conflicts_changed |= reconciled.conflicts_changed;
            if reconciled.applied {
                updated += 1;
                self.state.events.publish(LiveEvent::CopyChanged {
                    copy_id: copy.id,
                    collection_id: id,
                    location_id: reconciled.location_id,
                    release_id: reconciled.release_id,
                });
            }
        }
        if conflicts_changed {
            self.state
                .events
                .publish(LiveEvent::DiscogsConflictsChanged { collection_id: id });
        }
        self.tally(Tally {
            updated,
            conflicts,
            suggested,
            skipped,
        })
        .await?;
        Ok(count)
    }

    /// Add to what the run has done.
    async fn tally(&self, tally: Tally) -> Result<(), Stop> {
        if tally == Tally::default() {
            return Ok(());
        }
        let clamp = |value: i64| i32::try_from(value).unwrap_or(i32::MAX);
        let written = sqlx::query!(
            r#"
            UPDATE discogs_imports
            SET copies_updated = least(copies_updated::bigint + $3, 2147483647)::integer,
                conflicts_found = least(conflicts_found::bigint + $4, 2147483647)::integer,
                items_suggested = least(items_suggested::bigint + $5, 2147483647)::integer,
                items_skipped = least(items_skipped::bigint + $6, 2147483647)::integer
            WHERE collection_id = $1 AND started_at = $2 AND state = 'running'
            "#,
            self.collection_id,
            self.started_at,
            i64::from(clamp(tally.updated)),
            i64::from(clamp(tally.conflicts)),
            i64::from(clamp(tally.suggested)),
            i64::from(clamp(tally.skipped)),
        )
        .execute(&self.state.db)
        .await?
        .rows_affected();
        if written == 0 {
            return Err(Stop::Overtaken);
        }
        Ok(())
    }

    /// Fetch the Discogs release `release` for the suggested Copies of it,
    /// unless a Release is linked to it by now.
    async fn fetch(&self, token: &Token, release: i64) -> Result<(), Stop> {
        let db = &self.state.db;
        let linked = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM releases WHERE discogs_id = $1) AS "linked!""#,
            release,
        )
        .fetch_one(db)
        .await?;
        if linked {
            return Ok(());
        }
        let (document, warnings, error, barcodes) = match self
            .state
            .discogs
            .release(token, release)
            .await
        {
            Ok(fetched) => {
                let warnings = mapping::upstream(&fetched.parsed, None).warnings;
                // To match Copies by (see `super::matching`).
                let barcodes: Vec<String> = fetched
                    .parsed
                    .identifiers
                    .iter()
                    .filter(|identifier| identifier.kind == "Barcode")
                    .map(|identifier| identifier.value.trim().to_owned())
                    .filter(|value| !value.is_empty())
                    .collect();
                (Some(fetched.raw), warnings, None, barcodes)
            }
            Err(Error::NotFound) => (
                None,
                Vec::new(),
                Some("Discogs has no such release".to_owned()),
                Vec::new(),
            ),
            Err(
                error @ (Error::Refused(_)
                | Error::Malformed(_)
                | Error::TooLarge { .. }
                | Error::Status(_)),
            ) => {
                tracing::warn!(release, error = %error, "couldn't fetch a Discogs release to import");
                (None, Vec::new(), Some(error.to_string()), Vec::new())
            }
            Err(error) => return Err(stopped_by(error)),
        };
        sqlx::query!(
            r#"
            UPDATE suggested_copies
            SET release_document = $3, release_warnings = $4, release_error = $5,
                barcodes = $6, updated_at = now()
            WHERE collection_id = $1 AND discogs_release_id = $2
            "#,
            self.collection_id,
            release,
            document,
            &warnings,
            error,
            &barcodes,
        )
        .execute(db)
        .await?;
        Ok(())
    }

    /// Record how far the run is, and publish it. `Overtaken` when the run
    /// isn't the Collection's latest any more.
    async fn progress(&self, progress: Progress) -> Result<(), Stop> {
        let clamp = |value: i64| i32::try_from(value).unwrap_or(i32::MAX);
        let written = match progress {
            Progress::Listed { listed, total } => sqlx::query!(
                r#"
                UPDATE discogs_imports SET items_listed = $3, items_total = $4
                WHERE collection_id = $1 AND started_at = $2 AND state = 'running'
                "#,
                self.collection_id,
                self.started_at,
                clamp(listed),
                total.map(clamp),
            )
            .execute(&self.state.db)
            .await?
            .rows_affected(),
            Progress::Fetching { fetched, total } => sqlx::query!(
                r#"
                UPDATE discogs_imports SET releases_fetched = $3, releases_total = $4
                WHERE collection_id = $1 AND started_at = $2 AND state = 'running'
                "#,
                self.collection_id,
                self.started_at,
                clamp(fetched),
                clamp(total),
            )
            .execute(&self.state.db)
            .await?
            .rows_affected(),
        };
        if written == 0 {
            return Err(Stop::Overtaken);
        }
        publish(self.state, self.collection_id).await;
        Ok(())
    }
}

/// What a page of the run did, to add to its row.
#[derive(Debug, Default, PartialEq, Eq)]
struct Tally {
    /// Copies Discogs' changes were written to.
    updated: i64,
    /// Conflicts found that weren't there before.
    conflicts: i64,
    /// Items suggested that weren't before.
    suggested: i64,
    /// Items the import filter left out, that aren't Copies.
    skipped: i64,
}

enum Progress {
    Listed { listed: i64, total: Option<i64> },
    Fetching { fetched: i64, total: i64 },
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::discogs::accounts::{Field, FieldOption, FieldRole};

    fn dropdown(id: i64, name: &str, options: &[&str]) -> Field {
        Field {
            id,
            name: name.to_owned(),
            kind: "dropdown".to_owned(),
            position: id,
            public: false,
            role: FieldRole::of(name),
            options: options
                .iter()
                .map(|option| FieldOption::new((*option).to_owned()))
                .collect(),
            lines: None,
        }
    }

    fn textarea(id: i64, name: &str) -> Field {
        Field {
            kind: "textarea".to_owned(),
            options: Vec::new(),
            lines: Some(3),
            ..dropdown(id, name, &[])
        }
    }

    fn note(field_id: i64, value: &str) -> model::ItemNote {
        model::ItemNote {
            field_id: Some(field_id),
            value: value.to_owned(),
        }
    }

    fn fields() -> Vec<Field> {
        vec![
            dropdown(1, "Media Condition", &["Mint (M)", "Very Good Plus (VG+)"]),
            dropdown(
                2,
                "Sleeve Condition",
                &[
                    "Near Mint (NM or M-)",
                    "Generic",
                    "Not Graded",
                    "Needs Cleaning",
                ],
            ),
            textarea(3, "Notes"),
            dropdown(4, "Sleeve Type", &["CD: Digipak"]),
            textarea(5, "Purchase Price"),
        ]
    }

    #[test]
    fn values_map_through_the_fields() {
        let mapped = map_values(
            &[
                note(1, "Very Good Plus (VG+)"),
                note(2, "Near Mint (NM or M-)"),
                note(3, "  Signed inlay.\nObi kept. "),
                note(4, "CD: Digipak"),
            ],
            &fields(),
        );
        assert_eq!(
            mapped,
            Mapped {
                media_condition: Some(Condition::VeryGoodPlus),
                sleeve_condition: Some(SleeveCondition::NearMint),
                sleeve_type: Some("CD: Digipak".to_owned()),
                notes: Some("Signed inlay.\nObi kept.".to_owned()),
                problems: Vec::new(),
                unreadable: Vec::new(),
            }
        );
        assert_eq!(
            map_values(&[note(2, "Generic")], &fields()).sleeve_condition,
            Some(SleeveCondition::Generic)
        );
        assert_eq!(map_values(&[], &fields()), Mapped::default());
        assert_eq!(
            map_values(&[note(2, "Not Graded"), note(3, " ")], &fields()),
            Mapped::default()
        );
    }

    #[test]
    fn values_that_dont_map_are_reported() {
        let mapped = map_values(
            &[
                note(1, "Generic"),
                note(2, "Needs Cleaning"),
                note(5, "12.50"),
                note(9, "Something"),
                note(4, &"x".repeat(201)),
            ],
            &fields(),
        );
        assert_eq!(mapped.media_condition, None);
        assert_eq!(mapped.sleeve_condition, None);
        assert_eq!(mapped.sleeve_type, None);
        let reported: Vec<(&str, &str)> = mapped
            .problems
            .iter()
            .map(|problem| (problem.field.as_str(), problem.value.as_str()))
            .collect();
        assert_eq!(
            reported,
            [
                ("Media Condition", "Generic"),
                ("Sleeve Condition", "Needs Cleaning"),
                ("Purchase Price", "12.50"),
                ("field 9", "Something"),
                ("Sleeve Type", "x".repeat(201).as_str()),
            ]
        );
        assert!(mapped.problems[1].message.contains("no grade"));
        assert!(mapped.problems[2].message.contains("no place"));
    }

    #[test]
    fn the_users_mapping_says_what_options_mean() {
        use crate::discogs::conditions::{self, MappedOption, Mapping};
        let mut fields = fields();
        conditions::resolve(
            &mut fields,
            &Mapping {
                options: vec![
                    MappedOption {
                        field_id: 2,
                        value: "Needs Cleaning".to_owned(),
                        grade: Some(SleeveCondition::VeryGood),
                    },
                    MappedOption {
                        field_id: 1,
                        value: "Generic".to_owned(),
                        grade: None,
                    },
                ],
                pushed: Vec::new(),
            },
        );
        // "Generic" isn't one of Media Condition's options here, so it still
        // reads by its text.
        let mapped = map_values(&[note(1, "Mint (M)"), note(2, "Needs Cleaning")], &fields);
        assert_eq!(mapped.media_condition, Some(Condition::Mint));
        assert_eq!(mapped.sleeve_condition, Some(SleeveCondition::VeryGood));
        assert_eq!(mapped.problems, []);
        assert_eq!(map_values(&[note(1, "Generic")], &fields).problems.len(), 1);
    }
}
