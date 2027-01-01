//! Keeping Copies and their Discogs items in step: pulling what changed on
//! Discogs, and conflicts where both sides changed.
//!
//! A Collection's [import](super::import) runs again on a schedule
//! ([`schedule`], every [`Config::discogs_pull_minutes`](crate::config::Config))
//! and when a User asks (`POST /api/collections/{id}/discogs/pull`). Besides
//! keeping new items as suggested Copies, each run [reconciles](reconcile)
//! every listed item that is a Copy of the Collection, and records items
//! that left the account's collection as conflicts ([`removed`]).
//!
//! # Since they last agreed
//!
//! For each field of a Copy (its folder, media condition, sleeve condition,
//! Sleeve Type and notes) `discogs_sync_bases` keeps what each side had when
//! the two last agreed. A side whose value is no longer that one has changed
//! it since. Comparing what each has now with that ([`decide`]):
//!
//! - **Both the same now:** in step; the base moves to it.
//! - **Only Discogs changed:** the pull writes Discogs' value to the Copy.
//! - **Only Discurator changed:** it is the [push](super::push)'s to send.
//! - **Both changed, to different values:** a **conflict**, kept in
//!   `discogs_conflicts` until a User keeps Discurator's value (which is then
//!   pushed) or takes Discogs' ([`resolve`]). Neither side is written over
//!   meanwhile: the push leaves a field in conflict alone, and so does the
//!   pull.
//!
//! A field Discurator has never seen the two agree on (a Copy from before
//! pulling, or never pushed) is a conflict when they differ, unless its push
//! is waiting to run or running: the push sends it then, and records the
//! base. A local change that hasn't reached Discogs (its push is pending or
//! failed) is a change since the base, so a Discogs change of the same field
//! is a conflict, never a value the pull writes over it.
//!
//! Values are compared in Discurator's terms: an option of the account's
//! own is read through the Collection's condition mapping, so two options
//! meaning the same grade are the same value. A value the item has that
//! Discurator can't read (an option not mapped yet) isn't compared. A Copy
//! with no folder takes the item's as it is.
//!
//! # Items gone from Discogs
//!
//! A complete listing that no longer has an item a Copy was in step with is
//! an `item` conflict: keeping Discurator's adds the Copy to the account
//! again; taking Discogs' deletes the Copy.
//!
//! # Locks
//!
//! Each Copy is reconciled in a transaction of its own that locks its
//! Release `FOR SHARE` and then the Copy `FOR NO KEY UPDATE`, as a save of
//! the Copy does, and reads its values under the lock.

use std::{
    collections::{HashMap, HashSet},
    sync::OnceLock,
    time::Duration,
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use super::{
    accounts::{self, FieldRole},
    import,
    model::CollectionItem,
    push,
};
use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    condition::{Condition, SleeveCondition},
    copies,
    error::ApiError,
    events::LiveEvent,
    history,
    releases::{self, ReleaseSummary},
};

/// A field of a Copy as it is on both sides.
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
#[sqlx(type_name = "discogs_sync_field", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsSyncField)]
pub enum SyncField {
    /// The Discogs folder it is filed in, by Discogs' id.
    Folder,
    /// The Copy's media condition (its worst Disc's) and the item's Media
    /// Condition.
    MediaCondition,
    SleeveCondition,
    SleeveType,
    Notes,
    /// The item itself: a conflict of this field is an item gone from the
    /// account's collection while its Copy is still here.
    Item,
}

impl SyncField {
    /// For people, as Discogs names its fields.
    pub fn name(self) -> &'static str {
        match self {
            Self::Folder => "Folder",
            Self::MediaCondition => "Media Condition",
            Self::SleeveCondition => "Sleeve Condition",
            Self::SleeveType => "Sleeve Type",
            Self::Notes => "Notes",
            Self::Item => "Item",
        }
    }
}

/// One side's values, by field, as JSON: a condition's abbreviation, a
/// folder's id, text, or `null` for none. A field left out isn't compared.
pub(crate) type Values = HashMap<SyncField, Value>;

fn json<T: Serialize>(value: T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

/// A Copy's values.
pub(crate) fn local_values(
    folder: Option<i64>,
    media: Option<Condition>,
    sleeve: Option<SleeveCondition>,
    sleeve_type: Option<&str>,
    notes: Option<&str>,
) -> Values {
    HashMap::from([
        (SyncField::Folder, json(folder)),
        (SyncField::MediaCondition, json(media)),
        (SyncField::SleeveCondition, json(sleeve)),
        (SyncField::SleeveType, json(sleeve_type)),
        (SyncField::Notes, json(notes)),
    ])
}

/// A Copy's values, as loaded.
pub(crate) fn values_of(copy: &copies::Copy) -> Values {
    local_values(
        copy.discogs_folder_id,
        copy.media_condition,
        copy.sleeve_condition,
        copy.sleeve_type.as_deref(),
        copy.notes.as_deref(),
    )
}

/// A collection item's values, mapped through the account's `fields` (as
/// [`accounts::kept_fields`] gives them). Fields the account lacks, and
/// values Discurator can't read, are left out.
pub(crate) fn remote_values(item: &CollectionItem, fields: &[accounts::Field]) -> Values {
    let mapped = import::map_values(&item.notes, fields);
    let mut values = HashMap::new();
    if let Some(folder) = item.folder_id.filter(|folder| *folder > 0) {
        values.insert(SyncField::Folder, json(folder));
    }
    let readable = |role| {
        fields.iter().any(|field| field.role == Some(role)) && !mapped.unreadable.contains(&role)
    };
    if readable(FieldRole::MediaCondition) {
        values.insert(SyncField::MediaCondition, json(mapped.media_condition));
    }
    if readable(FieldRole::SleeveCondition) {
        values.insert(SyncField::SleeveCondition, json(mapped.sleeve_condition));
    }
    if readable(FieldRole::SleeveType) {
        values.insert(SyncField::SleeveType, json(&mapped.sleeve_type));
    }
    if readable(FieldRole::Notes) {
        values.insert(SyncField::Notes, json(&mapped.notes));
    }
    values
}

/// A suggested Copy's values, as the import mapped them from its item
/// (with the `problems` it found) through the account's `fields`: what
/// [`remote_values`] gives for the item.
pub(crate) fn suggested_values(
    folder: Option<i64>,
    media: Option<Condition>,
    sleeve: Option<SleeveCondition>,
    sleeve_type: Option<&str>,
    notes: Option<&str>,
    problems: &[import::Problem],
    fields: &[accounts::Field],
) -> Values {
    let mut values = HashMap::new();
    if let Some(folder) = folder.filter(|folder| *folder > 0) {
        values.insert(SyncField::Folder, json(folder));
    }
    // A field the account has whose value didn't map is left out.
    let readable = |role| {
        fields.iter().any(|field| {
            field.role == Some(role) && !problems.iter().any(|problem| problem.field == field.name)
        })
    };
    if readable(FieldRole::MediaCondition) {
        values.insert(SyncField::MediaCondition, json(media));
    }
    if readable(FieldRole::SleeveCondition) {
        values.insert(SyncField::SleeveCondition, json(sleeve));
    }
    if readable(FieldRole::SleeveType) {
        values.insert(SyncField::SleeveType, json(sleeve_type));
    }
    if readable(FieldRole::Notes) {
        values.insert(SyncField::Notes, json(notes));
    }
    values
}

/// What both sides had when they last agreed on a field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Base {
    pub local: Value,
    pub discogs: Value,
}

/// Who is comparing: what to do when the two have never been seen to agree
/// differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    /// A pull. `push_waiting`: the Copy's push is pending or running, so it
    /// will send what was never seen to agree, and record the base.
    Pull { push_waiting: bool },
    /// The Copy's push, sending a save.
    Push,
}

/// What to do with one field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision {
    /// The same on both sides: the base moves to it.
    InStep,
    /// Only Discurator changed it: the push's to send.
    Local,
    /// Only Discogs changed it: written to the Copy.
    Apply,
    /// Both changed it, to different values.
    Conflict,
    /// Nothing, this time.
    Leave,
}

/// Decide a field from its `base`, the two values now, and whether it is
/// in conflict already (which only a User ends, unless the two come to
/// agree).
pub(crate) fn decide(
    field: SyncField,
    base: Option<&Base>,
    local: &Value,
    remote: &Value,
    in_conflict: bool,
    by: By,
) -> Decision {
    // A Copy with no folder takes the item's.
    if local == remote || (field == SyncField::Folder && local.is_null()) {
        return Decision::InStep;
    }
    if in_conflict {
        return Decision::Conflict;
    }
    match (base, by) {
        (None, By::Push) => Decision::Local,
        (None, By::Pull { push_waiting: true }) => Decision::Leave,
        (
            None,
            By::Pull {
                push_waiting: false,
            },
        ) => Decision::Conflict,
        (Some(base), _) if *remote == base.discogs => Decision::Local,
        (Some(base), _) if *local == base.local => Decision::Apply,
        (Some(_), _) => Decision::Conflict,
    }
}

/// What reconciling a Copy did.
#[derive(Debug, Default)]
pub(crate) struct Reconciled {
    /// The fields only Discurator changed, for the push to send.
    pub to_push: HashSet<SyncField>,
    /// The fields in conflict, new or not.
    pub conflicts: HashSet<SyncField>,
    /// Conflicts recorded that weren't there before.
    pub new_conflicts: i64,
    /// Whether any conflict was recorded, changed or ended.
    pub conflicts_changed: bool,
    /// Whether Discogs' values were written to the Copy.
    pub applied: bool,
    pub location_id: Option<i64>,
    pub release_id: i64,
}

/// Reconcile the Copy `copy_id`, the item `instance_id` of the account
/// `discogs_user_id` linked to the Collection `collection_id`, with the
/// item's `remote` values. `None` when the Copy is gone, is in another
/// Collection or is another item now, or (for a pull) is being pushed.
pub(crate) async fn reconcile(
    db: &PgPool,
    collection_id: i64,
    discogs_user_id: i64,
    copy_id: i64,
    instance_id: i64,
    remote: &Values,
    by: By,
) -> sqlx::Result<Option<Reconciled>> {
    let mut tx = db.begin().await?;
    let Some(release_id) = copies::lock_release_of(&mut tx, copy_id).await? else {
        return Ok(None);
    };
    let Some(copy) = sqlx::query!(
        r#"
        SELECT location_id, sleeve_condition AS "sleeve_condition: SleeveCondition",
               sleeve_type, notes, discogs_folder_id
        FROM copies
        WHERE id = $1 AND collection_id = $2 AND discogs_instance_id = $3
        FOR NO KEY UPDATE
        "#,
        copy_id,
        collection_id,
        instance_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let by = match by {
        By::Pull { .. } => {
            let push = sqlx::query_scalar!(
                r#"
                SELECT state AS "state: push::PushState" FROM discogs_pushes
                WHERE copy_id = $1 AND kind = 'update'
                "#,
                copy_id
            )
            .fetch_optional(&mut *tx)
            .await?;
            // Reading an item while it is being pushed would see half of it.
            if push == Some(push::PushState::Running) {
                return Ok(None);
            }
            By::Pull {
                push_waiting: push == Some(push::PushState::Pending),
            }
        }
        By::Push => By::Push,
    };
    history::set_run(match by {
        By::Pull { .. } => history::Run::DiscogsPull,
        By::Push => history::Run::DiscogsPush,
    });
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[copy_id]).await?;
    // The Discs the Copy has: a missing one isn't graded (#506).
    let media = Condition::worst(
        sqlx::query_scalar!(
            r#"SELECT media_condition AS "media_condition: Condition" FROM discs
               WHERE copy_id = $1 AND NOT missing"#,
            copy_id
        )
        .fetch_all(&mut *tx)
        .await?,
    );
    let local = local_values(
        copy.discogs_folder_id,
        media,
        copy.sleeve_condition,
        copy.sleeve_type.as_deref(),
        copy.notes.as_deref(),
    );
    let bases = bases(&mut tx, copy_id, discogs_user_id, instance_id).await?;
    let conflicts: HashSet<SyncField> = sqlx::query_scalar!(
        r#"SELECT field AS "field: SyncField" FROM discogs_conflicts WHERE copy_id = $1"#,
        copy_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .collect();

    let mut done = Reconciled {
        location_id: copy.location_id,
        release_id,
        ..Reconciled::default()
    };
    // The item is listed: it isn't gone.
    if conflicts.contains(&SyncField::Item) {
        delete_conflict(&mut tx, copy_id, SyncField::Item).await?;
        done.conflicts_changed = true;
    }
    let mut fields: Vec<_> = remote.keys().copied().collect();
    fields.sort();
    for field in fields {
        let (Some(local), Some(remote)) = (local.get(&field), remote.get(&field)) else {
            continue;
        };
        let base = bases.get(&field);
        let in_conflict = conflicts.contains(&field);
        match decide(field, base, local, remote, in_conflict, by) {
            Decision::InStep => {
                let agreed = Base {
                    local: local.clone(),
                    discogs: remote.clone(),
                };
                if base != Some(&agreed) {
                    record(
                        &mut tx,
                        copy_id,
                        field,
                        discogs_user_id,
                        instance_id,
                        &agreed,
                    )
                    .await?;
                }
                if in_conflict {
                    delete_conflict(&mut tx, copy_id, field).await?;
                    done.conflicts_changed = true;
                }
            }
            Decision::Local => {
                done.to_push.insert(field);
            }
            Decision::Apply => {
                write_field(&mut tx, copy_id, field, remote).await?;
                let agreed = Base {
                    local: remote.clone(),
                    discogs: remote.clone(),
                };
                record(
                    &mut tx,
                    copy_id,
                    field,
                    discogs_user_id,
                    instance_id,
                    &agreed,
                )
                .await?;
                done.applied = true;
            }
            Decision::Conflict => {
                let new = sqlx::query_scalar!(
                    r#"
                    INSERT INTO discogs_conflicts
                        (collection_id, copy_id, field, instance_id, local, discogs)
                    VALUES ($1, $2, $3, $4, $5, $6)
                    ON CONFLICT (copy_id, field) DO UPDATE SET
                        collection_id = excluded.collection_id,
                        instance_id = excluded.instance_id,
                        local = excluded.local,
                        discogs = excluded.discogs,
                        updated_at = now()
                    WHERE (discogs_conflicts.local, discogs_conflicts.discogs,
                           discogs_conflicts.instance_id)
                          IS DISTINCT FROM (excluded.local, excluded.discogs, excluded.instance_id)
                    RETURNING (xmax = 0) AS "new!"
                    "#,
                    collection_id,
                    copy_id,
                    field as SyncField,
                    instance_id,
                    local,
                    remote,
                )
                .fetch_optional(&mut *tx)
                .await?;
                if let Some(new) = new {
                    done.conflicts_changed = true;
                    if new {
                        done.new_conflicts += 1;
                    }
                }
                done.conflicts.insert(field);
            }
            Decision::Leave => {}
        }
    }
    if done.applied {
        sqlx::query!(
            "UPDATE copies SET updated_at = now(), revision = revision + 1 WHERE id = $1",
            copy_id
        )
        .execute(&mut *tx)
        .await?;
    }
    history.record(&mut tx).await?;
    tx.commit().await?;
    Ok(Some(done))
}

/// The bases of the Copy `copy_id` for its item `instance_id` of the
/// account `discogs_user_id`.
async fn bases(
    db: &mut PgConnection,
    copy_id: i64,
    discogs_user_id: i64,
    instance_id: i64,
) -> sqlx::Result<HashMap<SyncField, Base>> {
    Ok(sqlx::query!(
        r#"
        SELECT field AS "field: SyncField", local, discogs FROM discogs_sync_bases
        WHERE copy_id = $1 AND discogs_user_id = $2 AND instance_id = $3
        "#,
        copy_id,
        discogs_user_id,
        instance_id,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        (
            row.field,
            Base {
                local: row.local,
                discogs: row.discogs,
            },
        )
    })
    .collect())
}

/// Record that both sides agreed on `field` as `base`.
async fn record(
    db: &mut PgConnection,
    copy_id: i64,
    field: SyncField,
    discogs_user_id: i64,
    instance_id: i64,
    base: &Base,
) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO discogs_sync_bases (copy_id, field, discogs_user_id, instance_id, local, discogs)
        VALUES ($1, $2, $3, $4, $5, $6)
        ON CONFLICT (copy_id, field) DO UPDATE SET
            discogs_user_id = excluded.discogs_user_id,
            instance_id = excluded.instance_id,
            local = excluded.local,
            discogs = excluded.discogs,
            synced_at = now()
        "#,
        copy_id,
        field as SyncField,
        discogs_user_id,
        instance_id,
        base.local,
        base.discogs,
    )
    .execute(db)
    .await?;
    Ok(())
}

async fn delete_conflict(
    db: &mut PgConnection,
    copy_id: i64,
    field: SyncField,
) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM discogs_conflicts WHERE copy_id = $1 AND field = $2",
        copy_id,
        field as SyncField,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Write Discogs' `value` for `field` to the Copy `copy_id`, locked by the
/// caller. Media Condition is every Disc's, as Discogs grades the item's
/// media as a whole.
async fn write_field(
    db: &mut PgConnection,
    copy_id: i64,
    field: SyncField,
    value: &Value,
) -> sqlx::Result<()> {
    let text = value.as_str();
    match field {
        SyncField::Folder => {
            sqlx::query!(
                "UPDATE copies SET discogs_folder_id = $2 WHERE id = $1",
                copy_id,
                value.as_i64().filter(|folder| *folder > 0),
            )
            .execute(db)
            .await?;
        }
        SyncField::MediaCondition => {
            let condition: Option<Condition> = serde_json::from_value(value.clone()).ok().flatten();
            // Every Disc the Copy has: a missing one stays ungraded (#506).
            sqlx::query!(
                "UPDATE discs SET media_condition = $2 WHERE copy_id = $1 AND NOT missing",
                copy_id,
                condition as Option<Condition>,
            )
            .execute(db)
            .await?;
        }
        SyncField::SleeveCondition => {
            let condition: Option<SleeveCondition> =
                serde_json::from_value(value.clone()).ok().flatten();
            sqlx::query!(
                "UPDATE copies SET sleeve_condition = $2 WHERE id = $1",
                copy_id,
                condition as Option<SleeveCondition>,
            )
            .execute(db)
            .await?;
        }
        SyncField::SleeveType => {
            sqlx::query!(
                "UPDATE copies SET sleeve_type = $2 WHERE id = $1",
                copy_id,
                text.filter(|text| !text.is_empty()),
            )
            .execute(db)
            .await?;
        }
        SyncField::Notes => {
            sqlx::query!(
                "UPDATE copies SET notes = $2 WHERE id = $1",
                copy_id,
                text.filter(|text| !text.is_empty()),
            )
            .execute(db)
            .await?;
        }
        SyncField::Item => {}
    }
    Ok(())
}

/// Record that the push of the Copy `copy_id` set `values` on its item
/// `instance_id` of the account `discogs_user_id`: both sides agree on them.
pub(crate) async fn pushed(
    db: &PgPool,
    copy_id: i64,
    discogs_user_id: i64,
    instance_id: i64,
    values: &[(SyncField, Value)],
) -> sqlx::Result<()> {
    let mut tx = db.begin().await?;
    agreed(&mut tx, copy_id, discogs_user_id, instance_id, values).await?;
    tx.commit().await
}

/// Record that the Copy `copy_id` and its item `instance_id` of the account
/// `discogs_user_id` agree on `values`, in the caller's transaction: a push
/// that set them, or a Copy just made from its item's values (accepting a
/// suggested Copy, #999), so a later change on either side is told apart.
pub(crate) async fn agreed<'a>(
    db: &mut PgConnection,
    copy_id: i64,
    discogs_user_id: i64,
    instance_id: i64,
    values: impl IntoIterator<Item = &'a (SyncField, Value)>,
) -> sqlx::Result<()> {
    for (field, value) in values {
        let base = Base {
            local: value.clone(),
            discogs: value.clone(),
        };
        record(db, copy_id, *field, discogs_user_id, instance_id, &base).await?;
    }
    Ok(())
}

/// After a complete listing of the account `discogs_user_id`'s collection,
/// whose items are `listed`: record an `item` conflict for each Copy of the
/// Collection `collection_id` whose item isn't there any more, which it was
/// in step with, and which isn't being pushed. Answers how many are new.
pub(crate) async fn removed(
    db: &PgPool,
    collection_id: i64,
    discogs_user_id: i64,
    listed: &HashSet<i64>,
) -> sqlx::Result<i64> {
    let listed: Vec<i64> = listed.iter().copied().collect();
    let new = sqlx::query_scalar!(
        r#"
        INSERT INTO discogs_conflicts (collection_id, copy_id, field, instance_id, local, discogs)
        SELECT c.collection_id, c.id, 'item', c.discogs_instance_id,
               to_jsonb(c.discogs_instance_id), 'null'::jsonb
        FROM copies c
        WHERE c.collection_id = $1
            AND c.discogs_instance_id IS NOT NULL
            AND c.discogs_instance_id <> ALL ($3)
            AND EXISTS (SELECT 1 FROM discogs_sync_bases b
                        WHERE b.copy_id = c.id AND b.discogs_user_id = $2
                            AND b.instance_id = c.discogs_instance_id)
            AND NOT EXISTS (SELECT 1 FROM discogs_pushes p
                            WHERE p.copy_id = c.id AND p.state IN ('pending', 'running'))
        ON CONFLICT (copy_id, field) DO NOTHING
        RETURNING 1 AS "one!"
        "#,
        collection_id,
        discogs_user_id,
        &listed,
    )
    .fetch_all(db)
    .await?;
    Ok(new.len() as i64)
}

// --- The API ---

/// A field of a Copy changed both in Discurator and on Discogs since they
/// last agreed, to different values. Neither is written over until a User
/// keeps one.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct DiscogsConflict {
    pub id: i64,
    pub copy_id: i64,
    /// The Copy's Location, if it has one.
    pub location_id: Option<i64>,
    /// The Copy's Release.
    pub release: ReleaseSummary,
    pub field: SyncField,
    /// The Discogs item, by its instance id.
    pub instance_id: i64,
    /// The Copy's value as last seen, in Discurator's terms: a condition's
    /// abbreviation, a folder's id, text, or `null` for none. For `item`,
    /// the item's instance id.
    pub local: Value,
    /// The item's value on Discogs as last seen, in the same terms. For
    /// `item`, `null`: the item is gone.
    pub discogs: Value,
    /// When the two last agreed on the field, if they ever did.
    pub synced_at: Option<DateTime<Utc>>,
    /// When a pull or push first found the conflict.
    pub found_at: DateTime<Utc>,
    /// When either value last changed while in conflict.
    pub updated_at: DateTime<Utc>,
}

/// A Collection's conflicts, by Copy, then field.
#[derive(Debug, Serialize, ToSchema)]
pub struct DiscogsConflictPage {
    pub conflicts: Vec<DiscogsConflict>,
    pub total: i64,
}

#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ConflictFilter {
    /// One Copy's only.
    pub copy_id: Option<i64>,
    /// 1 to 500; 100 when left out.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

pub async fn list(
    state: &AppState,
    user: &User,
    collection_id: i64,
    filter: &ConflictFilter,
) -> Result<DiscogsConflictPage, ApiError> {
    let limit = filter.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit must be 1 to 500".to_owned()));
    }
    let offset = filter.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let mut tx = state.db.begin().await?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let level = collections::access(&mut tx, user, collection_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)?;
    let total = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!" FROM discogs_conflicts
        WHERE collection_id = $1 AND ($2::bigint IS NULL OR copy_id = $2)
        "#,
        collection_id,
        filter.copy_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    let rows = sqlx::query!(
        r#"
        SELECT k.id, k.copy_id, c.location_id, c.release_id, k.field AS "field: SyncField",
               k.instance_id, k.local, k.discogs, b.synced_at AS "synced_at?", k.found_at,
               k.updated_at
        FROM discogs_conflicts k
        JOIN copies c ON c.id = k.copy_id
        LEFT JOIN discogs_sync_bases b ON b.copy_id = k.copy_id AND b.field = k.field
        WHERE k.collection_id = $1 AND ($2::bigint IS NULL OR k.copy_id = $2)
        ORDER BY k.copy_id, k.field
        LIMIT $3 OFFSET $4
        "#,
        collection_id,
        filter.copy_id,
        limit,
        offset,
    )
    .fetch_all(&mut *tx)
    .await?;
    let release_ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
    let summaries = releases::summaries(&mut tx, &release_ids).await?;
    tx.commit().await?;
    let conflicts = rows
        .into_iter()
        .filter_map(|row| {
            Some(DiscogsConflict {
                id: row.id,
                copy_id: row.copy_id,
                location_id: row.location_id,
                release: summaries.get(&row.release_id).cloned()?,
                field: row.field,
                instance_id: row.instance_id,
                local: row.local,
                discogs: row.discogs,
                synced_at: row.synced_at,
                found_at: row.found_at,
                updated_at: row.updated_at,
            })
        })
        .collect();
    Ok(DiscogsConflictPage { conflicts, total })
}

/// Which side's value a User keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscogsConflictSide)]
pub enum Side {
    /// Keep the Copy's value, and push it to Discogs. For `item`, add the
    /// Copy to the account's collection again.
    Discurator,
    /// Take Discogs' value into the Copy. For `item`, delete the Copy.
    Discogs,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsConflictDecision)]
pub struct Decided {
    pub conflict_id: i64,
    pub keep: Side,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsConflictDecisions)]
pub struct Decisions {
    /// At most 500.
    pub decisions: Vec<Decided>,
}

/// A decision that couldn't be carried out, and why.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsConflictRefusal)]
pub struct Refusal {
    pub conflict_id: i64,
    pub message: String,
}

#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsConflictsResolved)]
pub struct Resolved {
    /// The conflicts ended.
    pub resolved: Vec<i64>,
    /// The decisions that weren't carried out: the conflict is gone, or
    /// deleting the Copy was refused (it has Rips).
    pub refused: Vec<Refusal>,
}

/// Carry out a User's decisions on the Collection `collection_id`'s
/// conflicts, each in a transaction of its own.
pub async fn resolve(
    state: &AppState,
    user: &User,
    collection_id: i64,
    decisions: &Decisions,
) -> Result<Resolved, ApiError> {
    if decisions.decisions.len() > 500 {
        return Err(ApiError::BadRequest(
            "at most 500 decisions at a time".to_owned(),
        ));
    }
    let mut conn = state.db.acquire().await?;
    let level = collections::access(&mut conn, user, collection_id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    drop(conn);
    let mut done = Resolved {
        resolved: Vec::new(),
        refused: Vec::new(),
    };
    let mut pushed = false;
    for decided in &decisions.decisions {
        match resolve_one(state, user, collection_id, decided).await {
            Ok(push) => {
                pushed |= push;
                done.resolved.push(decided.conflict_id);
            }
            Err(ApiError::Conflict(message) | ApiError::BadRequest(message)) => {
                done.refused.push(Refusal {
                    conflict_id: decided.conflict_id,
                    message,
                });
            }
            Err(ApiError::NotFound) => done.refused.push(Refusal {
                conflict_id: decided.conflict_id,
                message: "there is no such Discogs conflict any more".to_owned(),
            }),
            Err(error) => return Err(error),
        }
    }
    if pushed {
        push::kick(state);
    }
    if !done.resolved.is_empty() {
        state
            .events
            .publish(LiveEvent::DiscogsConflictsChanged { collection_id });
    }
    Ok(done)
}

/// Carry out one decision. Answers whether a push was asked for.
async fn resolve_one(
    state: &AppState,
    user: &User,
    collection_id: i64,
    decided: &Decided,
) -> Result<bool, ApiError> {
    let found = sqlx::query!(
        r#"
        SELECT copy_id, field AS "field: SyncField" FROM discogs_conflicts
        WHERE id = $1 AND collection_id = $2
        "#,
        decided.conflict_id,
        collection_id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    if found.field == SyncField::Item && decided.keep == Side::Discogs {
        let deleted = copies::delete(&state.db, user, found.copy_id, false).await?;
        state.events.publish(LiveEvent::CopyDeleted {
            copy_id: found.copy_id,
            collection_id: deleted.collection_id,
            location_id: deleted.location_id,
            release_id: deleted.release_id,
        });
        return Ok(false);
    }
    let mut tx = state.db.begin().await?;
    copies::lock_release_of(&mut tx, found.copy_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let copy = sqlx::query!(
        "SELECT location_id, release_id FROM copies WHERE id = $1 FOR NO KEY UPDATE",
        found.copy_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[found.copy_id]).await?;
    let conflict = sqlx::query!(
        r#"
        DELETE FROM discogs_conflicts WHERE id = $1 AND collection_id = $2
        RETURNING field AS "field: SyncField", instance_id, discogs
        "#,
        decided.conflict_id,
        collection_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let discogs_user_id = sqlx::query_scalar!(
        "SELECT discogs_user_id FROM discogs_accounts WHERE collection_id = $1 FOR KEY SHARE",
        collection_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let push = match (conflict.field, decided.keep) {
        (SyncField::Item, _) => {
            // Added to the account again, as a new item.
            sqlx::query!(
                "UPDATE copies SET discogs_instance_id = NULL WHERE id = $1",
                found.copy_id
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                "DELETE FROM discogs_sync_bases WHERE copy_id = $1",
                found.copy_id
            )
            .execute(&mut *tx)
            .await?;
            push::enqueue_update(&mut tx, found.copy_id).await?;
            true
        }
        (field, Side::Discurator) => {
            // Discogs' value as the User saw it is the one the push then
            // changes; a change of it before the push runs is a conflict
            // again.
            let base = Base {
                local: unpushed(),
                discogs: conflict.discogs.clone(),
            };
            record(
                &mut tx,
                found.copy_id,
                field,
                discogs_user_id,
                conflict.instance_id,
                &base,
            )
            .await?;
            push::enqueue_update(&mut tx, found.copy_id).await?;
            true
        }
        (field, Side::Discogs) => {
            write_field(&mut tx, found.copy_id, field, &conflict.discogs).await?;
            sqlx::query!(
                "UPDATE copies SET updated_at = now(), revision = revision + 1 WHERE id = $1",
                found.copy_id
            )
            .execute(&mut *tx)
            .await?;
            let base = Base {
                local: conflict.discogs.clone(),
                discogs: conflict.discogs.clone(),
            };
            record(
                &mut tx,
                found.copy_id,
                field,
                discogs_user_id,
                conflict.instance_id,
                &base,
            )
            .await?;
            false
        }
    };
    history.record(&mut tx).await?;
    tx.commit().await?;
    state.events.publish(LiveEvent::CopyChanged {
        copy_id: found.copy_id,
        collection_id,
        location_id: copy.location_id,
        release_id: copy.release_id,
    });
    Ok(push)
}

/// The base of a Copy's value the User kept over Discogs' and that isn't
/// pushed yet: no value is it, so the Copy's counts as changed since.
fn unpushed() -> Value {
    serde_json::json!({"unpushed": true})
}

// --- The schedule ---

static EVERY: OnceLock<Duration> = OnceLock::new();

/// How often each Collection is pulled, when the server pulls on a
/// schedule.
pub fn every() -> Option<Duration> {
    EVERY.get().copied()
}

/// How often [`schedule`] looks for Collections due a pull.
const LOOK_EVERY: Duration = Duration::from_secs(60);

/// Pull each Collection whose import has run once, `every` after its last
/// run ended. Runs as long as the server does.
pub async fn schedule(state: AppState, every: Duration) {
    let _ = EVERY.set(every);
    let mut tick = tokio::time::interval(LOOK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        if let Err(error) = pull_due(&state, every).await {
            tracing::warn!(error = %error, "couldn't look for Collections due a Discogs pull");
        }
    }
}

/// Start a pull of every Collection due one.
pub async fn pull_due(state: &AppState, every: Duration) -> sqlx::Result<()> {
    let every = sqlx::postgres::types::PgInterval {
        months: 0,
        days: 0,
        microseconds: i64::try_from(every.as_micros()).unwrap_or(i64::MAX),
    };
    let due = sqlx::query_scalar!(
        r#"
        SELECT i.collection_id FROM discogs_imports i
        JOIN discogs_accounts a USING (collection_id)
        WHERE i.state <> 'running' AND coalesce(i.finished_at, i.started_at) <= now() - $1::interval
        ORDER BY coalesce(i.finished_at, i.started_at)
        "#,
        every,
    )
    .fetch_all(&state.db)
    .await?;
    for collection_id in due {
        match import::restart(state, collection_id).await {
            Ok(_) => tracing::info!(
                collection = collection_id,
                "started a scheduled Discogs pull"
            ),
            Err(ApiError::Conflict(message)) => tracing::info!(
                collection = collection_id,
                message,
                "didn't start a scheduled Discogs pull"
            ),
            Err(ApiError::Internal(error)) => {
                return Err(sqlx::Error::Protocol(format!("{error:#}")));
            }
            Err(error) => tracing::info!(
                collection = collection_id,
                error = %error,
                "didn't start a scheduled Discogs pull"
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn base(local: Value, discogs: Value) -> Base {
        Base { local, discogs }
    }

    const PULL: By = By::Pull {
        push_waiting: false,
    };

    #[test]
    fn decides_by_what_changed_since_they_agreed() {
        let notes = SyncField::Notes;
        let agreed = base(json!("a"), json!("a"));
        // Neither changed, or both to the same.
        assert_eq!(
            decide(notes, Some(&agreed), &json!("a"), &json!("a"), false, PULL),
            Decision::InStep
        );
        assert_eq!(
            decide(notes, Some(&agreed), &json!("b"), &json!("b"), false, PULL),
            Decision::InStep
        );
        // Only Discogs.
        assert_eq!(
            decide(notes, Some(&agreed), &json!("a"), &json!("c"), false, PULL),
            Decision::Apply
        );
        // Only Discurator.
        assert_eq!(
            decide(notes, Some(&agreed), &json!("b"), &json!("a"), false, PULL),
            Decision::Local
        );
        assert_eq!(
            decide(
                notes,
                Some(&agreed),
                &json!("b"),
                &json!("a"),
                false,
                By::Push
            ),
            Decision::Local
        );
        // Both.
        assert_eq!(
            decide(notes, Some(&agreed), &json!("b"), &json!("c"), false, PULL),
            Decision::Conflict
        );
        assert_eq!(
            decide(
                notes,
                Some(&agreed),
                &json!("b"),
                &json!("c"),
                false,
                By::Push
            ),
            Decision::Conflict
        );
    }

    #[test]
    fn never_agreed_is_a_conflict_unless_a_push_sends_it() {
        let sleeve = SyncField::SleeveCondition;
        assert_eq!(
            decide(sleeve, None, &json!("VG"), &json!("NM"), false, PULL),
            Decision::Conflict
        );
        assert_eq!(
            decide(
                sleeve,
                None,
                &json!("VG"),
                &json!("NM"),
                false,
                By::Pull { push_waiting: true }
            ),
            Decision::Leave
        );
        assert_eq!(
            decide(sleeve, None, &json!("VG"), &json!("NM"), false, By::Push),
            Decision::Local
        );
        assert_eq!(
            decide(sleeve, None, &json!("VG"), &json!("VG"), false, PULL),
            Decision::InStep
        );
    }

    #[test]
    fn a_conflict_stays_until_the_two_agree() {
        let agreed = base(json!("a"), json!("a"));
        // Discurator went back to what was agreed: still the User's call.
        assert_eq!(
            decide(
                SyncField::Notes,
                Some(&agreed),
                &json!("a"),
                &json!("c"),
                true,
                PULL
            ),
            Decision::Conflict
        );
        assert_eq!(
            decide(
                SyncField::Notes,
                Some(&agreed),
                &json!("c"),
                &json!("c"),
                true,
                PULL
            ),
            Decision::InStep
        );
    }

    #[test]
    fn a_copy_without_a_folder_takes_the_items() {
        assert_eq!(
            decide(
                SyncField::Folder,
                None,
                &Value::Null,
                &json!(5),
                false,
                PULL
            ),
            Decision::InStep
        );
        assert_eq!(
            decide(SyncField::Folder, None, &json!(4), &json!(5), false, PULL),
            Decision::Conflict
        );
    }
}
