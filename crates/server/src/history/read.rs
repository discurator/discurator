//! Reading the history: an object's Change sets, and the feed of every
//! Change set, newest first.
//!
//! A Change set is shown to whoever may see what it changed, under the
//! objects' own rules: every User sees the catalogue (Releases, Artists),
//! Locations and Media libraries; a Collection's Changes and its Copies'
//! are seen by whoever may see the Collection now (`access_to_collection`,
//! either Collection for a Copy that moved). A Change set that changed
//! something a User can't see shows them only the Changes they can, and one
//! with none they can see isn't shown at all. A token's name is shown only
//! to its own User and to Administrators; everyone else sees only how the
//! change came (`via`).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use utoipa::{IntoParams, ToSchema};

use super::{Action, Kind, Run, Via};
use crate::{
    auth::User,
    error::ApiError,
    listing::{Order, Search},
};

/// The most Change sets a page holds, and the most Changes a Change set
/// shows in a list.
pub const PAGE_MAX: i64 = 200;
pub const PAGE_DEFAULT: i64 = 50;
pub const CHANGES_IN_LIST: i64 = 20;

/// Who made a Change set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangeSetUser {
    /// `null` once the User is removed.
    pub id: Option<i64>,
    /// Their name when they made it.
    pub name: String,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password, or has been removed.
    #[schema(example = "kim")]
    pub username: Option<String>,
    /// Whether the User has been removed since.
    pub removed: bool,
}

/// The personal API token a Change set was made with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangeSetToken {
    pub id: i64,
    /// Its name when the change was made.
    #[schema(example = "agent")]
    pub name: String,
    /// Whether it has been revoked since.
    pub revoked: bool,
}

/// One field a Change changed. Fields of a Release's Media and Tracks, a
/// Copy's Discs and Photos and a Collection's Grants are fields of their
/// own, named for what they are: `medium:3`, `track:12` (with its
/// `medium_id`), `disc:3` (the Disc of Medium 3, by its media condition),
/// `photo:7` (its caption), `grant:5` (User 5's access),
/// `user_group_grant:3` (User group 3's access, with its `name`).
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct FieldChange {
    #[schema(example = "title")]
    pub field: String,
    /// What it was: any JSON value (a string, a number, a boolean, an
    /// array, an object), as the field holds it; `null` for none, and for a
    /// creation.
    pub old: Value,
    /// What it became: any JSON value, as `old`; `null` for none, and for a
    /// deletion.
    pub new: Value,
    /// The User group's name, for a `user_group_grant:3`: as it was when the
    /// Change was made, or in an undo's preview, as it is now. The group may
    /// be gone. Left out for every other field.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "Family", nullable = false)]
    pub name: Option<String>,
}

/// One new revision of an object: the fields that changed.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Change {
    pub id: i64,
    pub object: Kind,
    pub object_id: i64,
    /// The object's name or title then.
    #[schema(example = "Hatsukoi")]
    pub label: String,
    /// `created` holds every field, `deleted` the final state.
    pub action: Action,
    /// The revision it made; a deletion's is the object's last.
    pub revision: i64,
    /// By field name.
    pub fields: Vec<FieldChange>,
}

/// Everything one request or one system run changed.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ChangeSet {
    pub id: i64,
    pub made_at: DateTime<Utc>,
    /// Who made it, or started the system run; `null` for a run the server
    /// started itself.
    pub user: Option<ChangeSetUser>,
    /// How the request came.
    pub via: Via,
    /// The token for `token` and `mcp`, only to its own User and
    /// Administrators: everyone else has `null`, and `via` to go by.
    pub token: Option<ChangeSetToken>,
    /// The MCP tool, for `mcp`.
    #[schema(example = "update_release")]
    pub tool: Option<String>,
    /// The system run that made it, if one did.
    pub run: Option<Run>,
    /// The Change set it undoes.
    pub undoes: Option<i64>,
    /// The Change sets that undo it, oldest first.
    pub undone_by: Vec<i64>,
    /// How many Changes it has that you may see.
    pub change_count: i64,
    /// Every Change of it you may see, counted by kind of object and what
    /// it did, so a large run can be summed up ("312 Releases and 312
    /// Copies made"). In an object's history too, where `changes` holds
    /// only the Changes to that object.
    pub counts: Vec<ChangeCount>,
    /// Those Changes, by id; in a list, the first 20, those a search found
    /// before the others (`GET
    /// /api/change-sets/{id}` pages through them all).
    pub changes: Vec<Change>,
}

/// How many of a Change set's Changes did `action` to an `object`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ChangeCount {
    pub object: Kind,
    pub action: Action,
    pub count: i64,
}

/// A personal API token that made Change sets, for filtering by it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HistoryToken {
    pub id: i64,
    /// Its name when it last made a change.
    pub name: String,
    /// Whether it has been revoked since.
    pub revoked: bool,
    /// Whose it is.
    pub user: Option<ChangeSetUser>,
}

/// A page of Change sets, newest first unless asked otherwise.
#[derive(Debug, Serialize, ToSchema)]
pub struct ChangeSetPage {
    pub change_sets: Vec<ChangeSet>,
    /// How many there are in all the pages.
    pub total: i64,
}

/// An object's history: the Change sets that changed it, newest first,
/// each with only its Changes to the object.
#[derive(Debug, Serialize, ToSchema)]
pub struct ObjectHistory {
    pub object: Kind,
    pub id: i64,
    pub change_sets: Vec<ChangeSet>,
    pub total: i64,
    /// Whether its history starts partway: it was made before Discurator
    /// kept a history, so its oldest Change isn't its creation. Shown as
    /// "history starts here" after the oldest.
    pub history_starts_here: bool,
}

/// The feed's filters and page.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct FeedQuery {
    /// Only those made by this User.
    pub user_id: Option<i64>,
    /// Only those made this way: `web`, `token`, `mcp` or `system`.
    pub via: Option<Via>,
    /// Only those made with this personal API token (yours, unless you are
    /// an Administrator).
    pub token_id: Option<i64>,
    /// Only those that changed an object of this kind.
    pub object: Option<Kind>,
    /// Only those made at or after this time (RFC 3339).
    pub since: Option<DateTime<Utc>>,
    /// Only those made before this time (RFC 3339).
    pub until: Option<DateTime<Utc>>,
    /// Only those that changed an object with a name or title that contains
    /// this, ignoring case and accents: a name it has or had, a deleted one's
    /// too, in any of its Variants; a Copy goes by its Release's title. Of
    /// what else a Change set changed, these Changes come first. Only names
    /// you may see count. At most 200 characters.
    #[param(example = "hatsukoi")]
    pub q: Option<String>,
    /// `desc`, the default, for the newest first; `asc` for the oldest.
    pub order: Option<Order>,
    /// At most 200; 50 when left out.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// A page of Changes.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct PageQuery {
    /// At most 200; 50 when left out.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

fn page(limit: Option<i64>, offset: Option<i64>) -> Result<(i64, i64), ApiError> {
    let limit = limit.unwrap_or(PAGE_DEFAULT);
    let offset = offset.unwrap_or(0);
    if !(1..=PAGE_MAX).contains(&limit) {
        return Err(ApiError::BadRequest(format!(
            "limit must be 1 to {PAGE_MAX}"
        )));
    }
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    Ok((limit, offset))
}

/// A `change_sets` row as read, with whether its User and token are still
/// there.
struct SetRow {
    id: i64,
    made_at: DateTime<Utc>,
    user_id: Option<i64>,
    user_name: Option<String>,
    username: Option<String>,
    via: Via,
    token_id: Option<i64>,
    token_name: Option<String>,
    tool: Option<String>,
    run: Option<Run>,
    undoes: Option<i64>,
    token_current: bool,
}

/// Objects by kind and id, side by side as SQL takes them.
#[derive(Debug, Default)]
struct Objects {
    kinds: Vec<Kind>,
    ids: Vec<i64>,
}

/// The objects (of `kind` only, when given) with a name that `search` is in,
/// for the feed to list the Changes `reader` may see of. Their names are what
/// the Changes the reader may see call them, so a hidden Collection's name
/// finds nothing; and for the catalogue, which everyone sees, every form they
/// have now, or had when they were deleted. A Copy's are its Release's. An
/// object found by the catalogue's names may be a Copy the reader can't see:
/// the feed leaves its Changes out like any others of its.
async fn named(
    db: &PgPool,
    reader: &User,
    search: &Search,
    kind: Option<Kind>,
) -> sqlx::Result<Objects> {
    let rows = sqlx::query!(
        r#"
        WITH hits AS (
            SELECT id FROM texts WHERE original_folded LIKE $1
            UNION
            SELECT text_id FROM text_variants WHERE value_folded LIKE $1
        ),
        deleted AS (
            SELECT c.object, c.object_id FROM changes c
            WHERE c.action = 'deleted' AND c.object IN ('release', 'artist')
              AND EXISTS (
                  SELECT 1 FROM jsonb_path_query(
                      c.fields,
                      '$.*.old ? (exists(@.original)).variants[*].value'
                  ) AS form
                  WHERE search_fold(form #>> '{}') LIKE $1)
        ),
        named_releases AS (
            SELECT id FROM releases WHERE title_id IN (SELECT id FROM hits)
            UNION
            SELECT object_id FROM deleted WHERE object = 'release'
        ),
        named AS (
            SELECT c.object, c.object_id FROM changes c
            WHERE c.label_folded LIKE $1
              AND ($3 OR cardinality(c.collection_ids) = 0
                   OR EXISTS (SELECT 1 FROM unnest(c.collection_ids) AS k (id)
                              WHERE access_to_collection(k.id, $2, false) >= 'view'))
            UNION
            SELECT object, object_id FROM deleted
            UNION
            SELECT 'release', id FROM named_releases
            UNION
            SELECT 'artist', id FROM artists
            WHERE name_id IN (SELECT id FROM hits) OR sort_name_folded LIKE $1
            UNION
            SELECT 'copy', id FROM copies WHERE release_id IN (SELECT id FROM named_releases)
            UNION
            SELECT 'copy', c.object_id FROM changes c
            WHERE c.action = 'deleted' AND c.object = 'copy'
              AND (c.fields #>> '{release_id,old}')::bigint IN (SELECT id FROM named_releases)
        )
        SELECT object AS "object!: Kind", object_id AS "object_id!" FROM named
        WHERE $4::history_object IS NULL OR object = $4
        "#,
        search.contains,
        reader.id,
        reader.is_admin,
        kind as Option<Kind>,
    )
    .fetch_all(db)
    .await?;
    let mut found = Objects::default();
    for row in rows {
        found.kinds.push(row.object);
        found.ids.push(row.object_id);
    }
    Ok(found)
}

/// The Changes `reader` may see of the Change sets `ids` (of `object`'s
/// `object_id` only, when given), by set: at most `limit` of each from
/// `offset`, those to an object of `first` before the others, and how many
/// there are.
async fn changes_of(
    db: &PgPool,
    reader: &User,
    ids: &[i64],
    only: Option<(Kind, i64)>,
    first: &Objects,
    limit: i64,
    offset: i64,
) -> sqlx::Result<HashMap<i64, (i64, Vec<Change>)>> {
    let (object, object_id) = only.unzip();
    let rows = sqlx::query!(
        r#"
        SELECT change_set_id AS "change_set_id!", id AS "id!", object AS "object!: Kind",
               object_id AS "object_id!", action AS "action!: Action", revision AS "revision!",
               label AS "label!", fields AS "fields!", total AS "total!"
        FROM (
            SELECT c.*, count(*) OVER (PARTITION BY c.change_set_id) AS total,
                   row_number() OVER (
                       PARTITION BY c.change_set_id
                       ORDER BY (c.object, c.object_id) IN (
                                    SELECT * FROM unnest($8::history_object[], $9::bigint[])
                                ) DESC,
                                c.id
                   ) AS n
            FROM changes c
            WHERE c.change_set_id = ANY ($1)
              AND ($2::history_object IS NULL OR (c.object = $2 AND c.object_id = $3))
              AND ($5 OR cardinality(c.collection_ids) = 0
                   OR EXISTS (SELECT 1 FROM unnest(c.collection_ids) AS k (id)
                              WHERE access_to_collection(k.id, $4, false) >= 'view'))
        ) c
        WHERE n > $6 AND n <= $6 + $7
        ORDER BY n
        "#,
        ids,
        object as Option<Kind>,
        object_id,
        reader.id,
        reader.is_admin,
        offset,
        limit,
        &first.kinds as &[Kind],
        &first.ids,
    )
    .fetch_all(db)
    .await?;
    let mut by_set: HashMap<i64, (i64, Vec<Change>)> = HashMap::new();
    for row in rows {
        let mut fields: Vec<FieldChange> = match row.fields {
            Value::Object(fields) => fields
                .into_iter()
                .map(|(field, pair)| FieldChange {
                    field,
                    old: pair["old"].clone(),
                    new: pair["new"].clone(),
                    name: pair["name"].as_str().map(str::to_owned),
                })
                .collect(),
            _ => Vec::new(),
        };
        fields.sort_by(|a, b| field_order(&a.field).cmp(&field_order(&b.field)));
        let entry = by_set
            .entry(row.change_set_id)
            .or_insert_with(|| (row.total, Vec::new()));
        entry.1.push(Change {
            id: row.id,
            object: row.object,
            object_id: row.object_id,
            label: row.label,
            action: row.action,
            revision: row.revision,
            fields,
        });
    }
    Ok(by_set)
}

/// The order fields are listed in: the object's own first, by name, then
/// its parts (`medium:3`), by kind and number.
pub(crate) fn field_order(field: &str) -> (bool, &str, i64, &str) {
    match field.split_once(':') {
        Some((part, number)) => (true, part, number.parse().unwrap_or(i64::MAX), field),
        None => (false, field, 0, field),
    }
}

/// The Change sets `rows`, as `reader` is shown them, with their Changes
/// from `changes_of`.
async fn shape(
    db: &PgPool,
    reader: &User,
    rows: Vec<SetRow>,
    mut changes: HashMap<i64, (i64, Vec<Change>)>,
) -> sqlx::Result<Vec<ChangeSet>> {
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut undone_by: HashMap<i64, Vec<i64>> = HashMap::new();
    for row in sqlx::query!(
        r#"SELECT id, undoes AS "undoes!" FROM change_sets WHERE undoes = ANY ($1) ORDER BY id"#,
        &ids
    )
    .fetch_all(db)
    .await?
    {
        undone_by.entry(row.undoes).or_default().push(row.id);
    }
    let mut counts: HashMap<i64, Vec<ChangeCount>> = HashMap::new();
    for row in sqlx::query!(
        r#"
        SELECT c.change_set_id, c.object AS "object: Kind", c.action AS "action: Action",
               count(*) AS "count!"
        FROM changes c
        WHERE c.change_set_id = ANY ($1)
          AND ($3 OR cardinality(c.collection_ids) = 0
               OR EXISTS (SELECT 1 FROM unnest(c.collection_ids) AS k (id)
                          WHERE access_to_collection(k.id, $2, false) >= 'view'))
        GROUP BY c.change_set_id, c.object, c.action
        ORDER BY c.change_set_id, c.object, c.action
        "#,
        &ids,
        reader.id,
        reader.is_admin,
    )
    .fetch_all(db)
    .await?
    {
        counts
            .entry(row.change_set_id)
            .or_default()
            .push(ChangeCount {
                object: row.object,
                action: row.action,
                count: row.count,
            });
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let user = row.user_name.map(|name| ChangeSetUser {
                id: row.user_id,
                name,
                username: row.username,
                removed: row.user_id.is_none(),
            });
            let shown =
                reader.is_admin || (row.user_id.is_some() && row.user_id == Some(reader.id));
            let token = match (row.token_id, row.token_name) {
                (Some(id), Some(name)) if shown => Some(ChangeSetToken {
                    id,
                    name,
                    revoked: !row.token_current,
                }),
                _ => None,
            };
            let (change_count, changes) = changes.remove(&row.id).unwrap_or_default();
            ChangeSet {
                id: row.id,
                made_at: row.made_at,
                user,
                via: row.via,
                token,
                tool: row.tool,
                run: row.run,
                undoes: row.undoes,
                undone_by: undone_by.remove(&row.id).unwrap_or_default(),
                change_count,
                counts: counts.remove(&row.id).unwrap_or_default(),
                changes,
            }
        })
        .collect())
}

/// The feed: the Change sets `reader` may see that `query` asks for, the
/// newest first unless it says otherwise, each with its first Changes.
pub async fn feed(
    db: &PgPool,
    reader: &User,
    query: &FeedQuery,
) -> Result<ChangeSetPage, ApiError> {
    let (limit, offset) = page(query.limit, query.offset)?;
    let search = Search::new(&mut *db.acquire().await?, query.q.as_deref()).await?;
    let found = match &search {
        Some(search) => named(db, reader, search, query.object).await?,
        None => Objects::default(),
    };
    let rows = sqlx::query!(
        r#"
        SELECT s.id, s.made_at, s.user_id, s.user_name,
               (SELECT u.username FROM users u WHERE u.id = s.user_id) AS username, s.via AS "via: Via", s.token_id,
               s.token_name, s.tool, s.run AS "run: Run", s.undoes,
               EXISTS (SELECT 1 FROM personal_tokens t WHERE t.id = s.token_id)
                   AS "token_current!",
               count(*) OVER () AS "total!"
        FROM change_sets s
        WHERE EXISTS (
                SELECT 1 FROM changes c
                WHERE c.change_set_id = s.id
                  AND ($3::history_object IS NULL OR c.object = $3)
                  AND (NOT $11 OR (c.object, c.object_id) IN (
                          SELECT * FROM unnest($12::history_object[], $13::bigint[])))
                  AND ($2 OR cardinality(c.collection_ids) = 0
                       OR EXISTS (SELECT 1 FROM unnest(c.collection_ids) AS k (id)
                                  WHERE access_to_collection(k.id, $1, false) >= 'view'))
              )
          AND ($4::bigint IS NULL OR s.user_id = $4)
          AND ($5::change_via IS NULL OR s.via = $5)
          AND ($6::bigint IS NULL OR (s.token_id = $6 AND ($2 OR s.user_id = $1)))
          AND ($7::timestamptz IS NULL OR s.made_at >= $7)
          AND ($8::timestamptz IS NULL OR s.made_at < $8)
        ORDER BY CASE WHEN $14 THEN s.made_at END, CASE WHEN $14 THEN s.id END,
                 s.made_at DESC, s.id DESC
        LIMIT $9 OFFSET $10
        "#,
        reader.id,
        reader.is_admin,
        query.object as Option<Kind>,
        query.user_id,
        query.via as Option<Via>,
        query.token_id,
        query.since,
        query.until,
        limit,
        offset,
        search.is_some(),
        &found.kinds as &[Kind],
        &found.ids,
        query.order == Some(Order::Asc),
    )
    .fetch_all(db)
    .await?;
    let total = rows.first().map_or(0, |row| row.total);
    let rows: Vec<SetRow> = rows
        .into_iter()
        .map(|row| SetRow {
            id: row.id,
            made_at: row.made_at,
            user_id: row.user_id,
            user_name: row.user_name,
            username: row.username,
            via: row.via,
            token_id: row.token_id,
            token_name: row.token_name,
            tool: row.tool,
            run: row.run,
            undoes: row.undoes,
            token_current: row.token_current,
        })
        .collect();
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let changes = changes_of(db, reader, &ids, None, &found, CHANGES_IN_LIST, 0).await?;
    Ok(ChangeSetPage {
        change_sets: shape(db, reader, rows, changes).await?,
        total,
    })
}

/// The personal API tokens that made Change sets, as `reader` may filter
/// by them: their own, or every User's for an Administrator. Revoked ones too,
/// named as they last made a change; by name.
pub async fn tokens(db: &PgPool, reader: &User) -> sqlx::Result<Vec<HistoryToken>> {
    let mut tokens: Vec<HistoryToken> = sqlx::query!(
        r#"
        SELECT DISTINCT ON (s.token_id) s.token_id AS "id!", s.token_name AS "name!",
               s.user_id, s.user_name,
               (SELECT u.username FROM users u WHERE u.id = s.user_id) AS username,
               EXISTS (SELECT 1 FROM personal_tokens t WHERE t.id = s.token_id)
                   AS "current!"
        FROM change_sets s
        WHERE s.token_id IS NOT NULL AND ($2 OR s.user_id = $1)
        ORDER BY s.token_id, s.id DESC
        "#,
        reader.id,
        reader.is_admin,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| HistoryToken {
        id: row.id,
        name: row.name,
        revoked: !row.current,
        user: row.user_name.map(|name| ChangeSetUser {
            id: row.user_id,
            name,
            username: row.username,
            removed: row.user_id.is_none(),
        }),
    })
    .collect();
    tokens.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
    Ok(tokens)
}

/// The Change sets `ids`, as read, in the order given.
async fn sets(db: &PgPool, ids: &[i64]) -> sqlx::Result<Vec<SetRow>> {
    let mut rows: HashMap<i64, SetRow> = sqlx::query!(
        r#"
        SELECT s.id, s.made_at, s.user_id, s.user_name,
               (SELECT u.username FROM users u WHERE u.id = s.user_id) AS username, s.via AS "via: Via", s.token_id,
               s.token_name, s.tool, s.run AS "run: Run", s.undoes,
               EXISTS (SELECT 1 FROM personal_tokens t WHERE t.id = s.token_id)
                   AS "token_current!"
        FROM change_sets s WHERE s.id = ANY ($1)
        "#,
        ids
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        (
            row.id,
            SetRow {
                id: row.id,
                made_at: row.made_at,
                user_id: row.user_id,
                user_name: row.user_name,
                username: row.username,
                via: row.via,
                token_id: row.token_id,
                token_name: row.token_name,
                tool: row.tool,
                run: row.run,
                undoes: row.undoes,
                token_current: row.token_current,
            },
        )
    })
    .collect();
    Ok(ids.iter().filter_map(|id| rows.remove(id)).collect())
}

/// The Change set `id` with a page of the Changes `reader` may see.
/// `NotFound` without it, or when they may see none of it.
pub async fn change_set(
    db: &PgPool,
    reader: &User,
    id: i64,
    query: &PageQuery,
) -> Result<ChangeSet, ApiError> {
    let (limit, offset) = page(query.limit, query.offset)?;
    let rows = sets(db, &[id]).await?;
    let changes = changes_of(db, reader, &[id], None, &Objects::default(), limit, offset).await?;
    let visible = changes.contains_key(&id) || {
        // A page past the end: whether any is visible at all.
        offset > 0
            && !changes_of(db, reader, &[id], None, &Objects::default(), 1, 0)
                .await?
                .is_empty()
    };
    if !visible {
        return Err(ApiError::NotFound);
    }
    shape(db, reader, rows, changes)
        .await?
        .pop()
        .ok_or(ApiError::NotFound)
}

/// Whether `reader` may see `object`'s `id` as it is now: `None` when it
/// doesn't exist.
async fn may_see_now(
    db: &PgPool,
    reader: &User,
    object: Kind,
    id: i64,
) -> sqlx::Result<Option<bool>> {
    let mut conn = db.acquire().await?;
    let Some(state) = super::states(&mut conn, object, &[id]).await?.remove(&id) else {
        return Ok(None);
    };
    if reader.is_admin || state.collection_ids.is_empty() {
        return Ok(Some(true));
    }
    let seen = sqlx::query_scalar!(
        r#"SELECT bool_or(access_to_collection(k, $2, false) >= 'view') AS "seen!"
           FROM unnest($1::bigint[]) AS k"#,
        &state.collection_ids,
        reader.id,
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Some(seen))
}

/// The history of `object`'s `id`, as `reader` may see it, newest first.
/// `NotFound` when it doesn't exist (or they may not see it) and they may
/// see none of its history.
pub async fn of_object(
    db: &PgPool,
    reader: &User,
    object: Kind,
    id: i64,
    query: &PageQuery,
) -> Result<ObjectHistory, ApiError> {
    let (limit, offset) = page(query.limit, query.offset)?;
    let found = sqlx::query!(
        r#"
        SELECT c.change_set_id AS "id!", bool_or(c.action = 'created') AS "created!",
               count(*) OVER () AS "total!"
        FROM changes c
        WHERE c.object = $1 AND c.object_id = $2
          AND ($4 OR cardinality(c.collection_ids) = 0
               OR EXISTS (SELECT 1 FROM unnest(c.collection_ids) AS k (id)
                          WHERE access_to_collection(k.id, $3, false) >= 'view'))
        GROUP BY c.change_set_id
        ORDER BY c.change_set_id DESC
        "#,
        object as Kind,
        id,
        reader.id,
        reader.is_admin,
    )
    .fetch_all(db)
    .await?;
    let total = found.first().map_or(0, |row| row.total);
    let created = found.iter().any(|row| row.created);
    if found.is_empty() && may_see_now(db, reader, object, id).await? != Some(true) {
        return Err(ApiError::NotFound);
    }
    let ids: Vec<i64> = found
        .iter()
        .skip(offset as usize)
        .take(limit as usize)
        .map(|row| row.id)
        .collect();
    let rows = sets(db, &ids).await?;
    let changes = changes_of(
        db,
        reader,
        &ids,
        Some((object, id)),
        &Objects::default(),
        PAGE_MAX,
        0,
    )
    .await?;
    Ok(ObjectHistory {
        object,
        id,
        change_sets: shape(db, reader, rows, changes).await?,
        total,
        history_starts_here: !created,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_objects_own_fields_come_before_its_parts() {
        let mut fields = vec!["track:10", "title", "medium:2", "track:9", "date"];
        fields.sort_by(|a, b| field_order(a).cmp(&field_order(b)));
        assert_eq!(fields, ["date", "title", "medium:2", "track:9", "track:10"]);
    }
}
