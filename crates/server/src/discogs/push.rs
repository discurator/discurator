//! Pushing Copies to their Collections' Discogs accounts.
//!
//! A Copy of a Collection linked to Discogs is one item of the account's
//! collection (its `discogs_instance_id`). What Discurator has is pushed to
//! that item after every save, in the background, so a save never waits for
//! Discogs and never fails because of it. Each push is a row of
//! `discogs_pushes`, kept until it is done, and failures are kept there for
//! people to see, then retried.
//!
//! # What is pushed
//!
//! An **update** is a Copy's own (one per Copy). It:
//!
//! 1. adds the Copy to the account's collection when it isn't an item there
//!    yet and its Release is linked to a Discogs release, in the Copy's
//!    folder (or "Uncategorized"), and keeps the new item's instance id on
//!    the Copy;
//! 2. reads the item as Discogs has it now, and sets what differs: its
//!    folder, Media Condition (the Copy's, its worst Disc's), Sleeve
//!    Condition, Sleeve Type and Notes.
//!
//! The conditions go through the account's own options and the User's
//! [mapping](super::conditions): an item whose option already means the
//! Copy's grade is left alone, and a grade no option means (or that several
//! do, with none picked) is a problem, never a guess. A Sleeve Type that
//! isn't one of the account's options is a problem too. Problems are kept on
//! the push (`problems`) and the rest is still pushed. A Copy whose media
//! condition is not graded (a Disc isn't) leaves the item's Media Condition
//! as it is, since pushing "Not Graded" would wipe a grade Discogs has for
//! the Discs that are graded; and a sleeve that isn't graded leaves an item's
//! option alone when Discurator can't read it (an account's own option not
//! mapped yet), since that is a value Discurator never had.
//!
//! A **removal** takes one item out of an account's collection: a deleted
//! Copy's, when the User asked for that, or a moved Copy's in the account it
//! left. It remembers the item (the account, instance and release) as it was,
//! since the Copy may be gone by the time it runs.
//!
//! # Moving a Copy to another Collection
//!
//! The item moves with it, after the User confirms: the Copy is added to the
//! new Collection's account (the update), the new instance id replaces the
//! old one, and only then is the old item removed (a removal that waits for
//! the update, `after_id`). Without a linked account in the new Collection,
//! the old item is removed straight away, and the Copy's instance id is
//! cleared once it is. A failure on either side is kept and retried, and
//! nothing is removed from the old account until the new one has the item,
//! so neither account ends up without it, or with it twice, unknown.
//!
//! # Running
//!
//! [`drain`] takes due pushes one at a time (`FOR UPDATE SKIP LOCKED`, so any
//! number of them can run at once) until none is left. A write that asks for
//! a push starts one ([`kick`]); [`run`], started with the server, drains
//! whatever comes due later, such as retries. Every request goes through the
//! one client with the Collection's token, so pushes keep to its rate limit.
//!
//! A failure that may pass (Discogs limiting requests past the client's
//! retries, or unreachable) is retried with growing waits, up to
//! [`MAX_ATTEMPTS`] in all; one that won't (Discogs refusing the token, the
//! item gone from the collection) fails at once. A failed push stays failed
//! until it is retried ([`retry`]) or the Copy is saved again. A push the
//! server stopped during is taken up again at startup ([`interrupt_running`]).
//! An add whose answer never came (the connection dropped) may have made the
//! item anyway: `adding_since` records it, and the next attempt adopts an
//! item of the release that appeared since and that no Copy is, instead of
//! adding another.
//!
//! # Pushing off
//!
//! With the `discogs_push` setting off (a dev instance on a copy of
//! production's database), nothing runs: [`kick`], [`drain`] and [`run`]
//! do nothing, so saves still ask for pushes but they wait, `pending`,
//! until it is on again. Pushing a Copy now and retrying are refused
//! (`Conflict`). The client refuses every write as well
//! ([`Settings::push`](super::client::Settings::push)), so nothing reaches
//! Discogs even if something here missed the setting.

use std::{collections::HashSet, time::Duration};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use super::{
    Error, ItemAddress, Token,
    accounts::{self, FieldRole},
    conditions::{self, ConditionField, Conditions, Push},
    model::CollectionItem,
    sync::{self, SyncField},
};
use crate::{
    AppState,
    access::{self, Access, Action},
    auth::User,
    collections,
    condition::SleeveCondition,
    copies::{self, Copy},
    error::ApiError,
    events::LiveEvent,
    history,
    releases::NOTES_MAX_CHARS,
};

/// How many attempts a push gets before it fails and waits for a User.
pub const MAX_ATTEMPTS: i32 = 8;

/// The folder an item goes in when the Copy names none: "Uncategorized".
pub const UNCATEGORIZED: i64 = 1;

/// The folder every item is in, which can't hold one itself.
const ALL_FOLDER: i64 = 0;

/// How long before an add an item may say it was added and still be the
/// add's: Discogs' clock and the server's differ.
const ADOPT_SLACK: chrono::TimeDelta = chrono::TimeDelta::minutes(10);

/// The longest the scheduler sleeps before looking for due pushes again.
const POLL: Duration = Duration::from_secs(60);

/// What a push does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "discogs_push_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsPushKind)]
pub enum PushKind {
    /// The Copy's own: add it to the account's collection if it isn't an
    /// item there, then set the item's folder and fields.
    Update,
    /// Take an item out of an account's collection.
    Remove,
}

/// Where a push is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "discogs_push_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsPushState)]
pub enum PushState {
    /// Waiting for its turn (`next_attempt_at`), or for the update it comes
    /// after (`waiting`).
    Pending,
    /// Being pushed now.
    Running,
    /// Pushed; `problems` says what couldn't be.
    Done,
    /// It couldn't be pushed, and won't be retried until a User asks:
    /// `error` says why.
    Failed,
}

/// Why an item is removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "discogs_removal_reason", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsRemovalReason)]
pub enum RemovalReason {
    /// Its Copy was deleted, and the User asked for the item to go too.
    Deleted,
    /// Its Copy moved to another Collection.
    Moved,
}

/// Something of a Copy that couldn't be pushed, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = DiscogsPushProblem)]
pub struct Problem {
    /// The Discogs field (or "Folder").
    #[schema(example = "Sleeve Condition")]
    pub field: String,
    /// For people.
    #[schema(
        example = "none of the Discogs account's Sleeve Condition options means VG+: map one of \
                   its own options to it"
    )]
    pub message: String,
}

impl Problem {
    fn new(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            message: message.into(),
        }
    }
}

/// One push to a Discogs account: a Copy's update, or an item's removal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsPush)]
pub struct DiscogsPush {
    pub id: i64,
    pub kind: PushKind,
    /// The Collection whose account it pushes to.
    pub collection_id: i64,
    /// The Copy it pushes; `null` for a removal whose Copy was deleted.
    pub copy_id: Option<i64>,
    /// A removal's account, by its username.
    #[schema(example = "example-user")]
    pub username: Option<String>,
    /// A removal's item.
    pub instance_id: Option<i64>,
    /// Why a removal removes it.
    pub reason: Option<RemovalReason>,
    /// A removal waiting for its Copy to be added to its new Collection's
    /// account first.
    pub waiting: bool,
    pub state: PushState,
    /// What couldn't be pushed the last time it was done.
    pub problems: Vec<Problem>,
    /// Why the last attempt failed, for people.
    pub error: Option<String>,
    /// Attempts since it was last asked for.
    pub attempts: i32,
    /// When it is tried next, while it is pending.
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// When it was last done or failed.
    pub finished_at: Option<DateTime<Utc>>,
}

/// A page of a Collection's pushes, and how many there are.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsPushPage)]
pub struct PushPage {
    pub pushes: Vec<DiscogsPush>,
    pub total: i64,
}

struct Row {
    id: i64,
    kind: PushKind,
    collection_id: i64,
    copy_id: Option<i64>,
    username: Option<String>,
    instance_id: Option<i64>,
    reason: Option<RemovalReason>,
    after_id: Option<i64>,
    state: PushState,
    problems: Json<Vec<Problem>>,
    error: Option<String>,
    attempts: i32,
    next_attempt_at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

impl From<Row> for DiscogsPush {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            kind: row.kind,
            collection_id: row.collection_id,
            copy_id: row.copy_id,
            username: row.username,
            instance_id: row.instance_id,
            reason: row.reason,
            waiting: row.after_id.is_some(),
            state: row.state,
            problems: row.problems.0,
            error: row.error,
            attempts: row.attempts,
            next_attempt_at: (row.state == PushState::Pending).then_some(row.next_attempt_at),
            created_at: row.created_at,
            updated_at: row.updated_at,
            finished_at: row.finished_at,
        }
    }
}

// --- Reading ---

/// The pushes the Copies `ids` show: each one's update, and the removals of
/// its items that aren't done, by Copy.
pub(crate) async fn for_copies(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<Vec<(i64, DiscogsPush)>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT id, kind AS "kind: PushKind", collection_id, copy_id, username, instance_id,
               reason AS "reason: RemovalReason", after_id, state AS "state: PushState",
               problems AS "problems: Json<Vec<Problem>>", error, attempts, next_attempt_at,
               created_at, updated_at, finished_at
        FROM discogs_pushes
        WHERE copy_id = ANY ($1) AND (kind = 'update' OR state <> 'done')
        ORDER BY copy_id, kind, id
        "#,
        ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| Some((row.copy_id?, row.into())))
        .collect())
}

async fn load(db: &mut PgConnection, id: i64) -> sqlx::Result<Option<DiscogsPush>> {
    let row = sqlx::query_as!(
        Row,
        r#"
        SELECT id, kind AS "kind: PushKind", collection_id, copy_id, username, instance_id,
               reason AS "reason: RemovalReason", after_id, state AS "state: PushState",
               problems AS "problems: Json<Vec<Problem>>", error, attempts, next_attempt_at,
               created_at, updated_at, finished_at
        FROM discogs_pushes WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(Into::into))
}

/// Which of a Collection's pushes to list.
#[derive(Debug, Default)]
pub struct ListFilter {
    pub state: Option<PushState>,
    pub kind: Option<PushKind>,
    /// Whether it has `problems`.
    pub has_problems: Option<bool>,
    pub limit: i64,
    pub offset: i64,
}

/// The Collection `id`'s pushes, the latest changed first. `NotFound` when
/// there is no such Collection.
pub async fn list(
    db: &PgPool,
    user: &User,
    id: i64,
    filter: &ListFilter,
) -> Result<PushPage, ApiError> {
    let mut conn = db.acquire().await?;
    let level = collections::access(&mut conn, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)?;
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT id, kind AS "kind: PushKind", collection_id, copy_id, username, instance_id,
               reason AS "reason: RemovalReason", after_id, state AS "state: PushState",
               problems AS "problems: Json<Vec<Problem>>", error, attempts, next_attempt_at,
               created_at, updated_at, finished_at
        FROM discogs_pushes
        WHERE collection_id = $1 AND ($2::discogs_push_state IS NULL OR state = $2)
          AND ($3::discogs_push_kind IS NULL OR kind = $3)
          AND ($6::bool IS NULL OR (problems <> '[]'::jsonb) = $6)
        ORDER BY updated_at DESC, id DESC
        LIMIT $4 OFFSET $5
        "#,
        id,
        filter.state as Option<PushState>,
        filter.kind as Option<PushKind>,
        filter.limit,
        filter.offset,
        filter.has_problems,
    )
    .fetch_all(&mut *conn)
    .await?;
    let total = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!" FROM discogs_pushes
        WHERE collection_id = $1 AND ($2::discogs_push_state IS NULL OR state = $2)
          AND ($3::discogs_push_kind IS NULL OR kind = $3)
          AND ($4::bool IS NULL OR (problems <> '[]'::jsonb) = $4)
        "#,
        id,
        filter.state as Option<PushState>,
        filter.kind as Option<PushKind>,
        filter.has_problems,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(PushPage {
        pushes: rows.into_iter().map(Into::into).collect(),
        total,
    })
}

// --- Asking for pushes, inside a Copy's write ---

/// Ask for the Copy `copy_id`'s update, inside the transaction that wrote it
/// (after the Copy's row is locked), when there is something to push: its
/// Collection is linked to Discogs, and it is an item or its Release is on
/// Discogs. One already pending is due now; one running runs again once it
/// is done. When there is nothing to push, its update (if not running) is
/// dropped, with what it said about another Collection. The answer is the
/// update's id.
pub(crate) async fn enqueue_update(
    db: &mut PgConnection,
    copy_id: i64,
) -> sqlx::Result<Option<i64>> {
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO discogs_pushes (kind, collection_id, copy_id)
        SELECT 'update', c.collection_id, c.id
        FROM copies c JOIN releases r ON r.id = c.release_id
        WHERE c.id = $1
          -- A Digital Copy is never sent to Discogs (ADR 0009).
          AND c.kind = 'physical'
          AND EXISTS (SELECT 1 FROM discogs_accounts a WHERE a.collection_id = c.collection_id)
          AND (c.discogs_instance_id IS NOT NULL OR r.discogs_id IS NOT NULL)
        ON CONFLICT (copy_id) WHERE kind = 'update' DO UPDATE SET
            collection_id = EXCLUDED.collection_id,
            state = CASE WHEN discogs_pushes.state = 'running'
                         THEN 'running'::discogs_push_state ELSE 'pending' END,
            again = discogs_pushes.state = 'running',
            attempts = CASE WHEN discogs_pushes.state = 'running'
                            THEN discogs_pushes.attempts ELSE 0 END,
            next_attempt_at = now(),
            updated_at = now()
        RETURNING id
        "#,
        copy_id,
    )
    .fetch_optional(&mut *db)
    .await?;
    if id.is_none() {
        sqlx::query!(
            "DELETE FROM discogs_pushes WHERE copy_id = $1 AND kind = 'update' AND state <> 'running'",
            copy_id
        )
        .execute(db)
        .await?;
    }
    Ok(id)
}

/// The Discogs account a Collection is linked to.
struct LinkedAccount {
    discogs_user_id: i64,
    username: String,
}

async fn linked_account(
    db: &mut PgConnection,
    collection_id: i64,
) -> sqlx::Result<Option<LinkedAccount>> {
    sqlx::query_as!(
        LinkedAccount,
        "SELECT discogs_user_id, username FROM discogs_accounts WHERE collection_id = $1",
        collection_id
    )
    .fetch_optional(db)
    .await
}

/// A Collection's name, for messages.
async fn collection_name(db: &mut PgConnection, id: i64) -> sqlx::Result<String> {
    Ok(
        sqlx::query_scalar!("SELECT name FROM collections WHERE id = $1", id)
            .fetch_optional(db)
            .await?
            .unwrap_or_else(|| format!("Collection {id}")),
    )
}

/// What moving a Copy that is a Discogs item does to its item.
pub(crate) enum Move {
    /// Its old Collection isn't linked any more, so its item can't be
    /// removed: the Copy forgets it.
    Forget,
    /// The old item is removed by this removal, once the Copy is added to
    /// the new account (if it has one).
    Remove(i64),
}

/// Check, and prepare, the move of the Copy `copy_id`, the Discogs item
/// `instance_id` of its Collection `from`, to the Collection `to`, inside
/// the transaction that moves it (with the Copy's row locked). `Conflict`
/// unless the User `confirmed` it (saying which accounts it changes), or
/// while the Copy's last move is still being pushed.
pub(crate) async fn prepare_move(
    db: &mut PgConnection,
    copy_id: i64,
    instance_id: i64,
    from: i64,
    to: i64,
    confirmed: bool,
) -> Result<Move, ApiError> {
    let moving = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (SELECT 1 FROM discogs_pushes
                       WHERE copy_id = $1 AND kind = 'remove' AND reason = 'moved'
                         AND state <> 'done') AS "moving!"
        "#,
        copy_id
    )
    .fetch_one(&mut *db)
    .await?;
    if moving {
        return Err(ApiError::Conflict(
            "the Copy's last move hasn't reached Discogs yet: wait for it, or retry it, before \
             moving the Copy again"
                .to_owned(),
        ));
    }
    let old = linked_account(db, from).await?;
    let new = linked_account(db, to).await?;
    if !confirmed {
        let to_name = collection_name(db, to).await?;
        let added = match &new {
            Some(new) => format!("adds it to {}'s Discogs collection", new.username),
            None => format!("leaves it off Discogs, since {to_name} isn't linked to an account"),
        };
        let message = match &old {
            Some(old) => format!(
                "the Copy is an item in {}'s Discogs collection: moving it to {to_name} {added} \
                 and removes it from {}'s; confirm the move to go ahead",
                old.username, old.username
            ),
            None => format!(
                "the Copy is a Discogs item of an account its Collection is no longer linked to: \
                 moving it to {to_name} forgets that item, which stays on Discogs, and {added}; \
                 confirm the move to go ahead"
            ),
        };
        return Err(ApiError::Conflict(message));
    }
    let Some(old) = old else {
        return Ok(Move::Forget);
    };
    let removal = sqlx::query_scalar!(
        r#"
        INSERT INTO discogs_pushes (kind, collection_id, copy_id, discogs_user_id, username,
                                    instance_id, discogs_release_id, reason)
        SELECT 'remove', $2, c.id, $3, $4, $5, r.discogs_id, 'moved'
        FROM copies c JOIN releases r ON r.id = c.release_id
        WHERE c.id = $1
        RETURNING id
        "#,
        copy_id,
        from,
        old.discogs_user_id,
        old.username,
        instance_id,
    )
    .fetch_one(&mut *db)
    .await?;
    Ok(Move::Remove(removal))
}

/// Make the removal `removal` wait for the update `update`.
pub(crate) async fn wait_for(db: &mut PgConnection, removal: i64, update: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE discogs_pushes SET after_id = $2 WHERE id = $1",
        removal,
        update
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Which of the Copies `copy_ids` (with their rows locked) are being pushed
/// to Discogs right now, and so can't be deleted: an item being added for one
/// would be left behind. None starts until the transaction ends.
pub(crate) async fn being_pushed(
    db: &mut PgConnection,
    copy_ids: &[i64],
) -> sqlx::Result<HashSet<i64>> {
    let updates = sqlx::query!(
        r#"
        SELECT copy_id AS "copy_id!", state AS "state: PushState" FROM discogs_pushes
        WHERE copy_id = ANY ($1) AND kind = 'update'
        ORDER BY id
        FOR UPDATE
        "#,
        copy_ids
    )
    .fetch_all(db)
    .await?;
    Ok(updates
        .into_iter()
        .filter(|update| update.state == PushState::Running)
        .map(|update| update.copy_id)
        .collect())
}

/// Ask for the removal of the deleted Copy `copy_id`'s item `instance_id`
/// from its Collection `collection_id`'s account, inside the transaction
/// that deletes it, before the Copy's row goes. A removal of the item asked
/// for already (by a move) is enough. `Conflict` when the Collection isn't
/// linked, since then the item can't be removed. The answer is the
/// removal's id, if a new one.
pub(crate) async fn enqueue_removal(
    db: &mut PgConnection,
    copy_id: i64,
    collection_id: i64,
    instance_id: i64,
) -> Result<Option<i64>, ApiError> {
    let asked = sqlx::query_scalar!(
        r#"
        SELECT EXISTS (SELECT 1 FROM discogs_pushes
                       WHERE kind = 'remove' AND instance_id = $1 AND state <> 'done')
            AS "asked!"
        "#,
        instance_id
    )
    .fetch_one(&mut *db)
    .await?;
    if asked {
        return Ok(None);
    }
    let account = linked_account(db, collection_id).await?.ok_or_else(|| {
        ApiError::Conflict(
            "the Collection isn't linked to Discogs any more, so the Copy's item can't be \
             removed from there: delete the Copy without removing it from Discogs"
                .to_owned(),
        )
    })?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO discogs_pushes (kind, collection_id, copy_id, discogs_user_id, username,
                                    instance_id, discogs_release_id, reason)
        SELECT 'remove', $2, c.id, $3, $4, $5, r.discogs_id, 'deleted'
        FROM copies c JOIN releases r ON r.id = c.release_id
        WHERE c.id = $1
        RETURNING id
        "#,
        copy_id,
        collection_id,
        account.discogs_user_id,
        account.username,
        instance_id,
    )
    .fetch_one(&mut *db)
    .await?;
    Ok(Some(id))
}

/// Forget the Copies `copy_ids`' updates, inside the transaction that
/// deletes them. The removals waiting for them go ahead.
pub(crate) async fn forget_updates(db: &mut PgConnection, copy_ids: &[i64]) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM discogs_pushes WHERE copy_id = ANY ($1) AND kind = 'update'",
        copy_ids
    )
    .execute(db)
    .await?;
    Ok(())
}

// --- Asking for pushes, from the API ---

/// Push the Copy `id` now. `NotFound` when there is no such Copy;
/// `Conflict` when there is nothing to push it to (its Collection isn't
/// linked, or it isn't an item and its Release isn't on Discogs).
pub async fn push_copy(state: &AppState, user: &User, id: i64) -> Result<DiscogsPush, ApiError> {
    refuse_when_off(state)?;
    let mut tx = state.db.begin().await?;
    copies::lock_release_of(&mut tx, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let collection_id = sqlx::query_scalar!(
        "SELECT collection_id FROM copies WHERE id = $1 FOR NO KEY UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let level = collections::access(&mut tx, user, collection_id, true)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    access::require(level, Action::Edit)?;
    let push = enqueue_update(&mut tx, id).await?.ok_or_else(|| {
        ApiError::Conflict(
            "there is nothing to push the Copy to: its Collection isn't linked to Discogs, or it \
             isn't a Discogs item and its Release isn't linked to a Discogs release"
                .to_owned(),
        )
    })?;
    let push = load(&mut tx, push).await?.ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    publish(state, &push);
    kick(state);
    Ok(push)
}

/// Try the push `id` again now: a failed one, one waiting for its next
/// attempt, or a Copy's update that is done (to push it again, say after
/// mapping the account's options). `NotFound` when there is no such push;
/// `Conflict` while it is running, or for a removal that is done.
pub async fn retry(state: &AppState, user: &User, id: i64) -> Result<DiscogsPush, ApiError> {
    refuse_when_off(state)?;
    let mut tx = state.db.begin().await?;
    let row = sqlx::query!(
        r#"
        SELECT p.kind AS "kind: PushKind", p.state AS "state: PushState",
               access_to_collection(k.id, $2, $3) AS "access!: Access"
        FROM discogs_pushes p JOIN collections k ON k.id = p.collection_id
        WHERE p.id = $1
        FOR NO KEY UPDATE OF p
        "#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    access::require(row.access, Action::Edit)?;
    match (row.kind, row.state) {
        (_, PushState::Running) => {
            return Err(ApiError::Conflict(
                "it is being pushed right now".to_owned(),
            ));
        }
        (PushKind::Remove, PushState::Done) => {
            return Err(ApiError::Conflict("the item is removed already".to_owned()));
        }
        _ => {}
    }
    sqlx::query!(
        r#"
        UPDATE discogs_pushes
        SET state = 'pending', attempts = 0, next_attempt_at = now(), updated_at = now()
        WHERE id = $1
        "#,
        id
    )
    .execute(&mut *tx)
    .await?;
    let push = load(&mut tx, id).await?.ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    tracing::info!(push = id, user = user.id, "retrying a Discogs push");
    publish(state, &push);
    kick(state);
    Ok(push)
}

/// `Conflict` when this server doesn't push to Discogs (`discogs_push`).
fn refuse_when_off(state: &AppState) -> Result<(), ApiError> {
    if state.discogs.pushes() {
        Ok(())
    } else {
        Err(ApiError::Conflict(super::client::PUSHES_OFF.to_owned()))
    }
}

/// Publish `discogs_push_changed` for `push`.
pub fn publish(state: &AppState, push: &DiscogsPush) {
    state.events.publish(LiveEvent::DiscogsPushChanged {
        push_id: push.id,
        collection_id: push.collection_id,
        copy_id: push.copy_id,
        state: push.state,
    });
}

/// Publish `discogs_push_changed` for each of `copy`'s pushes.
pub fn publish_for(state: &AppState, copy: &Copy) {
    for push in &copy.discogs_pushes {
        publish(state, push);
    }
}

// --- Running ---

/// Push what is due, in the background. Nothing, with pushing off.
pub fn kick(state: &AppState) {
    if !state.discogs.pushes() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = drain(&state).await {
            tracing::warn!(error = %error, "couldn't push to Discogs");
        }
    });
}

/// Push what is due until nothing is, one push at a time. Nothing, with
/// pushing off: the pushes wait.
pub async fn drain(state: &AppState) -> sqlx::Result<()> {
    if !state.discogs.pushes() {
        return Ok(());
    }
    while let Some(claimed) = claim(&state.db).await? {
        publish_state(state, &claimed, PushState::Running);
        // Each push is a system run of its own.
        let author = history::Author::system(history::Run::DiscogsPush, None);
        let outcome = history::scope(author, async {
            match claimed.kind {
                PushKind::Update => update(state, &claimed).await,
                PushKind::Remove => remove(state, &claimed).await,
            }
        })
        .await
        .unwrap_or_else(|outcome| outcome);
        finish(state, &claimed, outcome).await?;
    }
    Ok(())
}

/// Drain the due pushes now and whenever more come due, for as long as the
/// server runs. With pushing off it returns at once.
pub async fn run(state: AppState) {
    if !state.discogs.pushes() {
        return;
    }
    loop {
        if let Err(error) = drain(&state).await {
            tracing::warn!(error = %error, "couldn't push to Discogs");
        }
        let next = sqlx::query_scalar!(
            "SELECT min(next_attempt_at) FROM discogs_pushes \
             WHERE state = 'pending' AND after_id IS NULL"
        )
        .fetch_one(&state.db)
        .await
        .ok()
        .flatten();
        let wait = next
            .and_then(|next| next.signed_duration_since(Utc::now()).to_std().ok())
            .unwrap_or(POLL)
            .clamp(Duration::from_secs(1), POLL);
        tokio::time::sleep(wait).await;
    }
}

/// Put the pushes the server stopped during back in the queue: an add among
/// them is looked for before it is made again (`adding_since`).
pub async fn interrupt_running(db: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE discogs_pushes
        SET state = 'pending', next_attempt_at = now(), updated_at = now()
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

/// A push taken to run.
struct Claimed {
    id: i64,
    kind: PushKind,
    collection_id: i64,
    copy_id: Option<i64>,
    discogs_user_id: Option<i64>,
    username: Option<String>,
    instance_id: Option<i64>,
    discogs_release_id: Option<i64>,
    reason: Option<RemovalReason>,
    adding_since: Option<DateTime<Utc>>,
    /// This attempt's number.
    attempts: i32,
}

/// Take the next due push, marking it running.
async fn claim(db: &PgPool) -> sqlx::Result<Option<Claimed>> {
    sqlx::query_as!(
        Claimed,
        r#"
        UPDATE discogs_pushes p
        SET state = 'running', again = false, attempts = p.attempts + 1, updated_at = now()
        WHERE p.id = (SELECT id FROM discogs_pushes
                      WHERE state = 'pending' AND after_id IS NULL AND next_attempt_at <= now()
                      ORDER BY next_attempt_at, id
                      LIMIT 1
                      FOR UPDATE SKIP LOCKED)
        RETURNING p.id, p.kind AS "kind: PushKind", p.collection_id, p.copy_id,
                  p.discogs_user_id, p.username, p.instance_id, p.discogs_release_id,
                  p.reason AS "reason: RemovalReason", p.adding_since, p.attempts
        "#
    )
    .fetch_optional(db)
    .await
}

fn publish_state(state: &AppState, claimed: &Claimed, now: PushState) {
    state.events.publish(LiveEvent::DiscogsPushChanged {
        push_id: claimed.id,
        collection_id: claimed.collection_id,
        copy_id: claimed.copy_id,
        state: now,
    });
}

/// How an attempt ended.
#[derive(Debug)]
enum Outcome {
    /// Pushed, but for `problems`.
    Done(Vec<Problem>),
    /// There is nothing to push (the Copy is gone, or its Collection isn't
    /// linked): the update is dropped.
    Nothing,
    /// It may work later.
    Retry(String),
    /// It won't until something changes.
    Failed(String),
}

impl From<sqlx::Error> for Outcome {
    fn from(error: sqlx::Error) -> Self {
        tracing::warn!(error = %error, "a Discogs push couldn't read or write the database");
        Self::Retry("the server couldn't read or write its database".to_owned())
    }
}

impl From<Error> for Outcome {
    fn from(error: Error) -> Self {
        match error {
            Error::Busy => Self::Retry("Discogs is limiting requests".to_owned()),
            // `drain` doesn't run with pushing off; should one get here, it
            // waits for pushing to be on, as the rest do.
            Error::PushesOff => Self::Retry(Error::PushesOff.to_string()),
            Error::Unreachable(_) => Self::Retry("Discogs couldn't be reached".to_owned()),
            Error::Status(status) if status.is_server_error() => {
                Self::Retry(format!("Discogs answered {status}"))
            }
            Error::Unauthorized => Self::Failed(
                "Discogs refused the token: link the Collection to its account again".to_owned(),
            ),
            Error::NotFound => Self::Failed("Discogs has no such item or folder".to_owned()),
            Error::Refused(message) => Self::Failed(format!("Discogs refused it: {message}")),
            error @ (Error::Status(_)
            | Error::Malformed(_)
            | Error::TooLarge { .. }
            | Error::MissingOAuth) => Self::Retry(error.to_string()),
        }
    }
}

impl From<ApiError> for Outcome {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::Conflict(message) => Self::Failed(message),
            error => {
                tracing::warn!(error = %error, "a Discogs push failed");
                Self::Retry(error.to_string())
            }
        }
    }
}

/// The wait before attempt `attempts + 1`: half a minute, growing fourfold,
/// at most six hours.
fn backoff(attempts: i32) -> chrono::TimeDelta {
    let seconds =
        30i64.saturating_mul(4i64.saturating_pow(attempts.saturating_sub(1).max(0) as u32));
    chrono::TimeDelta::seconds(seconds.min(6 * 60 * 60))
}

/// Record how the attempt at `claimed` ended.
async fn finish(state: &AppState, claimed: &Claimed, outcome: Outcome) -> sqlx::Result<()> {
    let mut tx = state.db.begin().await?;
    let now = match &outcome {
        Outcome::Nothing => {
            let deleted = sqlx::query!(
                "DELETE FROM discogs_pushes WHERE id = $1 AND NOT again",
                claimed.id
            )
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if deleted > 0 {
                Some(PushState::Done)
            } else {
                // Saved again meanwhile: that save may have something to push.
                sqlx::query_scalar!(
                    r#"
                    UPDATE discogs_pushes
                    SET state = 'pending', attempts = 0, again = false, next_attempt_at = now(),
                        updated_at = now()
                    WHERE id = $1
                    RETURNING state AS "state: PushState"
                    "#,
                    claimed.id,
                )
                .fetch_optional(&mut *tx)
                .await?
            }
        }
        Outcome::Done(problems) => {
            sqlx::query_scalar!(
                r#"
                UPDATE discogs_pushes
                SET state = CASE WHEN again THEN 'pending'::discogs_push_state ELSE 'done' END,
                    attempts = CASE WHEN again THEN 0 ELSE attempts END,
                    again = false, problems = $2, error = NULL, next_attempt_at = now(),
                    updated_at = now(), finished_at = now()
                WHERE id = $1
                RETURNING state AS "state: PushState"
                "#,
                claimed.id,
                Json(problems) as _,
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        Outcome::Retry(error) | Outcome::Failed(error) => {
            let retry = matches!(outcome, Outcome::Retry(_));
            sqlx::query_scalar!(
                r#"
                UPDATE discogs_pushes
                SET state = CASE WHEN again OR ($3 AND attempts < $4)
                                 THEN 'pending'::discogs_push_state ELSE 'failed' END,
                    next_attempt_at = CASE WHEN again THEN now() ELSE now() + $5 END,
                    attempts = CASE WHEN again THEN 0 ELSE attempts END,
                    again = false, error = $2, updated_at = now(),
                    finished_at = CASE WHEN again OR ($3 AND attempts < $4)
                                       THEN finished_at ELSE now() END
                WHERE id = $1
                RETURNING state AS "state: PushState"
                "#,
                claimed.id,
                error,
                retry,
                MAX_ATTEMPTS,
                interval(backoff(claimed.attempts)),
            )
            .fetch_optional(&mut *tx)
            .await?
        }
    };
    if now == Some(PushState::Done) {
        // The removals waiting for this update go ahead.
        sqlx::query!(
            "UPDATE discogs_pushes SET after_id = NULL WHERE after_id = $1",
            claimed.id
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    match &outcome {
        Outcome::Retry(error) | Outcome::Failed(error) => tracing::warn!(
            push = claimed.id,
            collection = claimed.collection_id,
            copy = claimed.copy_id,
            error,
            "a Discogs push failed"
        ),
        Outcome::Done(problems) if !problems.is_empty() => tracing::info!(
            push = claimed.id,
            copy = claimed.copy_id,
            problems = problems.len(),
            "pushed a Copy to Discogs, but for some of its fields"
        ),
        _ => tracing::debug!(push = claimed.id, "pushed to Discogs"),
    }
    // What this made due (the waiting removals, or the update again) is
    // taken by the drain that ran this.
    if let Some(now) = now {
        publish_state(state, claimed, now);
    }
    Ok(())
}

fn interval(delta: chrono::TimeDelta) -> sqlx::postgres::types::PgInterval {
    sqlx::postgres::types::PgInterval {
        months: 0,
        days: 0,
        microseconds: delta.num_microseconds().unwrap_or(i64::MAX),
    }
}

type Step<T> = Result<T, Outcome>;

/// The item `instance_id` among `items`, if it is there.
fn find(items: &[CollectionItem], instance_id: i64) -> Option<&CollectionItem> {
    items
        .iter()
        .find(|item| item.instance_id == Some(instance_id))
}

/// An item's value for the field `field_id`: empty when it has none.
fn value_of(item: &CollectionItem, field_id: i64) -> &str {
    item.notes
        .iter()
        .find(|note| note.field_id == Some(field_id))
        .map_or("", |note| note.value.trim())
}

/// Run a Copy's update.
async fn update(state: &AppState, claimed: &Claimed) -> Step<Outcome> {
    let Some(copy_id) = claimed.copy_id else {
        return Ok(Outcome::Nothing);
    };
    let mut conn = state.db.acquire().await?;
    let Some(copy) = copies::load_many(&mut conn, &[copy_id]).await?.pop() else {
        return Ok(Outcome::Nothing);
    };
    let Some(account) = linked_account(&mut conn, copy.collection_id).await? else {
        return Ok(Outcome::Nothing);
    };
    drop(conn);
    let token = accounts::token(state, copy.collection_id).await?;
    accounts::fresh(state, copy.collection_id).await?;

    let mut conn = state.db.acquire().await?;
    // The Copy's item in its Collection's account: not the one it had in
    // the Collection it moved from, which a removal is waiting to remove.
    let instance = match copy.discogs_instance_id {
        Some(instance) => {
            let old = sqlx::query_scalar!(
                r#"
                SELECT EXISTS (SELECT 1 FROM discogs_pushes
                               WHERE kind = 'remove' AND copy_id = $1 AND instance_id = $2
                                 AND state <> 'done') AS "old!"
                "#,
                copy.id,
                instance
            )
            .fetch_one(&mut *conn)
            .await?;
            (!old).then_some(instance)
        }
        None => None,
    };
    let fields = accounts::kept_fields(&mut conn, copy.collection_id).await?;
    let folders: HashSet<i64> = sqlx::query_scalar!(
        "SELECT id FROM discogs_folders WHERE collection_id = $1",
        copy.collection_id
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .collect();
    drop(conn);

    let mut problems = Vec::new();
    let folder_problem = |folder: i64| {
        Problem::new(
            "Folder",
            format!(
                "{folder} isn't one of the folders of {}'s Discogs collection",
                account.username
            ),
        )
    };
    let wanted_folder = match copy.discogs_folder_id {
        Some(folder) if folder != ALL_FOLDER && folders.contains(&folder) => Some(folder),
        Some(folder) => {
            problems.push(folder_problem(folder));
            None
        }
        None => None,
    };

    let item = match (instance, copy.release.discogs_id) {
        (Some(instance), Some(release)) => {
            let items = state
                .discogs
                .release_items(&token, &account.username, release)
                .await?;
            match find(&items, instance) {
                Some(item) => item.clone(),
                None => {
                    return Ok(Outcome::Failed(format!(
                        "the Copy's item isn't in {}'s Discogs collection any more: it was \
                         removed there, or the Collection is linked to another account now",
                        account.username
                    )));
                }
            }
        }
        (Some(_), None) => {
            return Ok(Outcome::Failed(
                "the Copy's Release isn't linked to a Discogs release any more, so its item \
                 can't be found: link the Release to it again"
                    .to_owned(),
            ));
        }
        (None, None) => return Ok(Outcome::Nothing),
        (None, Some(release)) => {
            let folder = wanted_folder.unwrap_or(UNCATEGORIZED);
            match add(state, claimed, &copy, &account, &token, release, folder).await? {
                Some(item) => item,
                // It moved meanwhile: the next round pushes it to its new
                // Collection, and this item is removed.
                None => return Ok(Outcome::Done(problems)),
            }
        }
    };
    // What changed on Discogs since the two last agreed isn't written over:
    // a change only Discogs made is the Copy's now, and one both made is a
    // conflict for a User.
    let remote = sync::remote_values(&item, &fields);
    let Some(reconciled) = sync::reconcile(
        &state.db,
        copy.collection_id,
        account.discogs_user_id,
        copy.id,
        item.instance_id.unwrap_or_default(),
        &remote,
        sync::By::Push,
    )
    .await?
    else {
        // It moved, or is another item now: the next round pushes that.
        return Ok(Outcome::Done(problems));
    };
    if reconciled.conflicts_changed {
        state.events.publish(LiveEvent::DiscogsConflictsChanged {
            collection_id: copy.collection_id,
        });
    }
    let mut conflicts: Vec<_> = reconciled.conflicts.iter().copied().collect();
    conflicts.sort();
    for field in conflicts {
        problems.push(Problem::new(
            field.name(),
            "it was changed on Discogs too since the two last agreed, so it is left as it is \
             there: resolve the Discogs conflict",
        ));
    }
    // Fields compared and not Discurator's to send: in step, taken from
    // Discogs, or in conflict.
    let sends =
        |field: SyncField| !remote.contains_key(&field) || reconciled.to_push.contains(&field);
    let mut sent = Vec::new();
    let release = item.id.or(copy.release.discogs_id).unwrap_or_default();
    let mut address = ItemAddress {
        folder_id: item.folder_id.unwrap_or(UNCATEGORIZED),
        release_id: release,
        instance_id: item.instance_id.unwrap_or_default(),
    };
    let discogs = &state.discogs;
    let username = account.username.as_str();

    if let Some(folder) = wanted_folder
        && folder != address.folder_id
        && sends(SyncField::Folder)
    {
        discogs
            .move_item(&token, username, &address, folder)
            .await?;
        address.folder_id = folder;
        sent.push(SyncField::Folder);
    }

    let conditions = Conditions::new(fields.clone());
    let mut set = Vec::new();
    // Not graded while a Disc isn't: left as Discogs has it.
    if let Some(media) = copy.media_condition
        && sends(SyncField::MediaCondition)
    {
        let current = conditions
            .field(ConditionField::Media)
            .map(|field| value_of(&item, field.id));
        match conditions.option_for_grade(
            ConditionField::Media,
            Some(SleeveCondition::from(media)),
            current,
        ) {
            Ok(Push::Keep) => {}
            Ok(Push::Set { field_id, option }) => {
                set.push((SyncField::MediaCondition, field_id, option.to_owned()));
            }
            Err(problem) => problems.push(Problem::new("Media Condition", problem.to_string())),
        }
    }
    let sleeve = conditions.field(ConditionField::Sleeve);
    let current = sleeve.map(|field| value_of(&item, field.id));
    match (copy.sleeve_condition, sleeve, current) {
        _ if !sends(SyncField::SleeveCondition) => {}
        // Not graded, and Discogs has an option of the account's own that
        // isn't mapped: a value Discurator never had, so it stays.
        (None, Some(field), Some(current))
            if !current.is_empty()
                && conditions::read(ConditionField::Sleeve, field, current).is_none() =>
        {
            problems.push(Problem::new(
                field.name.clone(),
                format!(
                    "the item's {} is {current:?} on Discogs, which isn't mapped to a grade, so \
                     it is left as it is: map the option, or grade the sleeve",
                    field.name
                ),
            ));
        }
        (grade, _, current) => {
            match conditions.option_for_grade(ConditionField::Sleeve, grade, current) {
                Ok(Push::Keep) => {}
                Ok(Push::Set { field_id, option }) => {
                    set.push((SyncField::SleeveCondition, field_id, option.to_owned()));
                }
                Err(problem) => {
                    problems.push(Problem::new("Sleeve Condition", problem.to_string()));
                }
            }
        }
    }
    let role = |role| fields.iter().find(|field| field.role == Some(role));
    match (role(FieldRole::SleeveType), copy.sleeve_type.as_deref()) {
        _ if !sends(SyncField::SleeveType) => {}
        (None, None) => {}
        (None, Some(_)) => problems.push(Problem::new(
            "Sleeve Type",
            "the Discogs account has no Sleeve Type field",
        )),
        (Some(field), wanted) => {
            let wanted = wanted.unwrap_or("");
            if wanted != value_of(&item, field.id) {
                if !wanted.is_empty()
                    && !field
                        .options
                        .iter()
                        .any(|option| option.value.trim() == wanted)
                {
                    problems.push(Problem::new(
                        field.name.clone(),
                        format!(
                            "{wanted:?} isn't one of the Discogs account's {} options",
                            field.name
                        ),
                    ));
                } else {
                    set.push((SyncField::SleeveType, field.id, wanted.to_owned()));
                }
            }
        }
    }
    match role(FieldRole::Notes) {
        _ if !sends(SyncField::Notes) => {}
        Some(field) => {
            let wanted = copy.notes.as_deref().unwrap_or("");
            let current = value_of(&item, field.id);
            if wanted != current {
                if wanted.is_empty() && current.chars().count() > NOTES_MAX_CHARS {
                    problems.push(Problem::new(
                        field.name.clone(),
                        format!(
                            "the item's notes on Discogs are longer than Discurator keeps \
                         ({NOTES_MAX_CHARS} characters), so they are left as they are"
                        ),
                    ));
                } else {
                    set.push((SyncField::Notes, field.id, wanted.to_owned()));
                }
            }
        }
        None if copy.notes.is_some() => problems.push(Problem::new(
            "Notes",
            "the Discogs account has no Notes field",
        )),
        None => {}
    }
    for (field, field_id, value) in set {
        discogs
            .set_field(&token, username, &address, field_id, &value)
            .await?;
        sent.push(field);
    }
    // The two agree on what was sent.
    let local = sync::values_of(&copy);
    let agreed: Vec<_> = sent
        .into_iter()
        .filter_map(|field| Some((field, local.get(&field)?.clone())))
        .collect();
    sync::pushed(
        &state.db,
        copy.id,
        account.discogs_user_id,
        address.instance_id,
        &agreed,
    )
    .await?;
    Ok(Outcome::Done(problems))
}

/// Add the Copy to its Collection's account as an item of the Discogs
/// release `release`, in the folder `folder`, and keep the item's instance
/// id on it: the item as it is new. `None` when the Copy moved to another
/// Collection meanwhile, in which case the item is removed again.
async fn add(
    state: &AppState,
    claimed: &Claimed,
    copy: &Copy,
    account: &LinkedAccount,
    token: &Token,
    release: i64,
    folder: i64,
) -> Step<Option<CollectionItem>> {
    let discogs = &state.discogs;
    let mut adopted = None;
    if let Some(since) = claimed.adding_since {
        // An earlier add's answer never came: it may have made the item.
        let items = discogs
            .release_items(token, &account.username, release)
            .await?;
        let instances: Vec<i64> = items.iter().filter_map(|item| item.instance_id).collect();
        let known: HashSet<i64> = sqlx::query_scalar!(
            r#"
            SELECT discogs_instance_id AS "id!" FROM copies WHERE discogs_instance_id = ANY ($1)
            UNION
            SELECT instance_id AS "id!" FROM discogs_pushes WHERE instance_id = ANY ($1)
            UNION
            SELECT discogs_instance_id AS "id!" FROM suggested_copies
            WHERE discogs_instance_id = ANY ($1)
            "#,
            &instances,
        )
        .fetch_all(&state.db)
        .await?
        .into_iter()
        .collect();
        adopted = items
            .into_iter()
            .filter(|item| item.instance_id.is_some_and(|id| !known.contains(&id)))
            .filter(|item| {
                DateTime::parse_from_rfc3339(&item.date_added)
                    .is_ok_and(|added| added.with_timezone(&Utc) >= since - ADOPT_SLACK)
            })
            .max_by_key(|item| item.instance_id);
        if let Some(item) = &adopted {
            tracing::info!(
                push = claimed.id,
                copy = copy.id,
                instance = item.instance_id,
                "an earlier add to Discogs had made the item: keeping it"
            );
        }
    }
    let item = match adopted {
        Some(item) => item,
        None => {
            sqlx::query!(
                "UPDATE discogs_pushes SET adding_since = now() WHERE id = $1",
                claimed.id
            )
            .execute(&state.db)
            .await?;
            let instance = discogs
                .add_item(token, &account.username, folder, release)
                .await?;
            tracing::info!(
                copy = copy.id,
                instance,
                username = account.username,
                "added a Copy to its Collection's Discogs collection"
            );
            CollectionItem {
                id: Some(release),
                instance_id: Some(instance),
                folder_id: Some(folder),
                date_added: String::new(),
                basic_information: serde_json::Value::Null,
                notes: Vec::new(),
            }
        }
    };
    let instance = item.instance_id.unwrap_or_default();

    let mut tx = state.db.begin().await?;
    copies::lock_release_of(&mut tx, copy.id).await?;
    sqlx::query!(
        "SELECT id FROM copies WHERE id = $1 FOR NO KEY UPDATE",
        copy.id
    )
    .fetch_optional(&mut *tx)
    .await?;
    // The item's folder, for a Copy without one.
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[copy.id]).await?;
    let stored = sqlx::query!(
        r#"
        UPDATE copies
        SET discogs_instance_id = $2,
            discogs_folder_id = coalesce(discogs_folder_id, $4),
            revision = revision + (discogs_folder_id IS NULL AND $4::bigint IS NOT NULL)::int
        WHERE id = $1 AND collection_id = $3
        RETURNING collection_id, location_id, release_id
        "#,
        copy.id,
        instance,
        copy.collection_id,
        item.folder_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if stored.is_none() {
        sqlx::query!(
            r#"
            INSERT INTO discogs_pushes (kind, collection_id, copy_id, discogs_user_id, username,
                                        instance_id, discogs_release_id, reason)
            VALUES ('remove', $1, $2, $3, $4, $5, $6, 'moved')
            "#,
            copy.collection_id,
            copy.id,
            account.discogs_user_id,
            account.username,
            instance,
            release,
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        "UPDATE discogs_pushes SET adding_since = NULL WHERE id = $1",
        claimed.id
    )
    .execute(&mut *tx)
    .await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    match stored {
        Some(row) => {
            state.events.publish(LiveEvent::CopyChanged {
                copy_id: copy.id,
                collection_id: row.collection_id,
                location_id: row.location_id,
                release_id: row.release_id,
            });
            Ok(Some(item))
        }
        None => Ok(None),
    }
}

/// Run a removal.
async fn remove(state: &AppState, claimed: &Claimed) -> Step<Outcome> {
    let username = claimed.username.clone().unwrap_or_default();
    let yourself = format!("remove it from {username}'s collection on Discogs yourself");
    let mut conn = state.db.acquire().await?;
    let account = linked_account(&mut conn, claimed.collection_id).await?;
    drop(conn);
    match account {
        None => {
            return Ok(Outcome::Failed(format!(
                "the Collection isn't linked to Discogs any more, so the item can't be removed: \
                 {yourself}"
            )));
        }
        Some(account) if Some(account.discogs_user_id) != claimed.discogs_user_id => {
            return Ok(Outcome::Failed(format!(
                "the Collection is linked to another Discogs account now, so the item can't be \
                 removed: {yourself}"
            )));
        }
        Some(_) => {}
    }
    let (Some(instance), Some(release)) = (claimed.instance_id, claimed.discogs_release_id) else {
        return Ok(Outcome::Failed(format!(
            "the Copy's Release wasn't linked to a Discogs release, so the item can't be found: \
             {yourself}"
        )));
    };
    let token = accounts::token(state, claimed.collection_id).await?;
    let items = state
        .discogs
        .release_items(&token, &username, release)
        .await?;
    if let Some(item) = find(&items, instance) {
        let address = ItemAddress {
            folder_id: item.folder_id.unwrap_or(UNCATEGORIZED),
            release_id: release,
            instance_id: instance,
        };
        state
            .discogs
            .remove_item(&token, &username, &address)
            .await?;
        tracing::info!(
            push = claimed.id,
            instance,
            username,
            "removed an item from a Discogs collection"
        );
    }
    if claimed.reason == Some(RemovalReason::Moved)
        && let Some(copy_id) = claimed.copy_id
    {
        let mut tx = state.db.begin().await?;
        copies::lock_release_of(&mut tx, copy_id).await?;
        let cleared = sqlx::query!(
            r#"
            UPDATE copies SET discogs_instance_id = NULL
            WHERE id = $1 AND discogs_instance_id = $2
            RETURNING collection_id, location_id, release_id
            "#,
            copy_id,
            instance,
        )
        .fetch_optional(&mut *tx)
        .await?;
        tx.commit().await?;
        if let Some(row) = cleared {
            state.events.publish(LiveEvent::CopyChanged {
                copy_id,
                collection_id: row.collection_id,
                location_id: row.location_id,
                release_id: row.release_id,
            });
        }
    }
    Ok(Outcome::Done(Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_wait_longer_each_time() {
        assert_eq!(backoff(1), chrono::TimeDelta::seconds(30));
        assert_eq!(backoff(2), chrono::TimeDelta::minutes(2));
        assert_eq!(backoff(3), chrono::TimeDelta::minutes(8));
        assert_eq!(backoff(7), chrono::TimeDelta::hours(6));
        assert_eq!(backoff(40), chrono::TimeDelta::hours(6));
    }

    #[test]
    fn failures_that_may_pass_are_retried() {
        assert!(matches!(Outcome::from(Error::Busy), Outcome::Retry(_)));
        assert!(matches!(
            Outcome::from(Error::Status(reqwest::StatusCode::BAD_GATEWAY)),
            Outcome::Retry(_)
        ));
        assert!(matches!(
            Outcome::from(Error::Unauthorized),
            Outcome::Failed(_)
        ));
        assert!(matches!(Outcome::from(Error::NotFound), Outcome::Failed(_)));
        assert!(matches!(
            Outcome::from(ApiError::Conflict("not linked".to_owned())),
            Outcome::Failed(_)
        ));
    }
}
