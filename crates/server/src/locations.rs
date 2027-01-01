//! Locations: the physical places Copies are kept, as one tree.
//!
//! A Location is inside another Location (its parent), or at the top, to any
//! depth: Living room → Shelf 3 → Box A. The tree is shared by every
//! Collection, because Collections share a house: one shelf can hold Copies
//! from several Collections. So Locations don't go through
//! [`crate::access`]; the Copies in them do, and every count and list of
//! Copies here only includes those in Collections the User may see.
//!
//! - **Names** are unique among siblings (and among the Locations at the
//!   top), ignoring case (`lower()`, as Collection and Agent names are).
//!   Two shelves may each hold a "Box A".
//! - **Moving** is replacing a Location with another `parent_id`. Moving one
//!   under itself or one of its descendants is a `Conflict`. The database
//!   refuses it (the `locations_no_cycle` trigger), and every move takes one
//!   advisory lock first ([`lock_tree`]), so two moves that would make a
//!   cycle together can't both pass.
//! - **Deleting** a Location that has sub-Locations or Copies is a
//!   `Conflict`: move or delete them first. Nothing is ever deleted or moved
//!   to the top as a side effect.
//!
//! The tree is stored as an adjacency list (`parent_id`) and walked with
//! recursive queries. A household has hundreds of Locations at most, so the
//! whole tree comes back in one call.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    auth::User,
    collections,
    error::ApiError,
    history,
    releases::{self, NOTES_MAX_CHARS},
    revision::Expected,
};

/// The longest Location name, in characters.
pub const NAME_MAX_CHARS: usize = 200;

/// The advisory lock every move takes before checking for a cycle. The
/// `locations_no_cycle` trigger (its function is `locations_refuse_cycle`)
/// takes the same one.
const TREE_LOCK: i64 = 7_331_030;

/// The foreign key from a Location to its parent.
const PARENT_FKEY: &str = "locations_parent_id_fkey";

/// The foreign key from a Copy to its Location.
pub(crate) const COPIES_LOCATION_FKEY: &str = "copies_location_id_fkey";

/// A physical place where Copies are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Location {
    pub id: i64,
    /// The Location it is inside; `null` at the top.
    pub parent_id: Option<i64>,
    #[schema(example = "Box A")]
    pub name: String,
    pub notes: Option<String>,
    /// Its name and its ancestors', from the top down to its own.
    #[schema(example = json!(["Living room", "Shelf 3", "Box A"]))]
    pub path: Vec<String>,
    /// How many Copies are in it, not counting its sub-Locations', in the
    /// Collections the signed-in User may see.
    pub copy_count: i64,
    /// How many Copies are in it and all its sub-Locations, in the
    /// Collections the signed-in User may see.
    pub total_copy_count: i64,
    /// The same counts by Collection, for each Collection the signed-in User
    /// may see with Copies in it or under it, by Collection id. Locations
    /// are shared, so a shelf can hold several Collections' Copies.
    pub collections: Vec<CollectionCopyCount>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
}

/// How many of a Location's Copies are in one Collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CollectionCopyCount {
    pub collection_id: i64,
    /// In the Location, not counting its sub-Locations'.
    pub copy_count: i64,
    /// In the Location and all its sub-Locations.
    pub total_copy_count: i64,
}

/// Copies by Location and Collection.
type Counts = HashMap<(i64, i64), i64>;

/// A Location to create, or everything about one to replace.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"name": "Box A", "parent_id": 2}))]
pub struct LocationInput {
    /// Trimmed; 1 to 200 characters. Unique among its siblings, ignoring
    /// case.
    pub name: String,
    /// The Location it is inside. Left out or `null`, it is at the top. On
    /// replace, another parent moves it there, with its sub-Locations.
    #[serde(default)]
    pub parent_id: Option<i64>,
    /// At most 10,000 characters; may span lines. Left out, `null` or blank,
    /// none.
    #[serde(default)]
    pub notes: Option<String>,
}

fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "the Location's name is empty".to_owned(),
        ));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the Location's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the Location's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

// --- Reading ---

struct Row {
    id: i64,
    parent_id: Option<i64>,
    name: String,
    notes: Option<String>,
    path: Vec<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
}

impl Row {
    /// The Location, with its Copies counted from `direct` (in each
    /// Location) and `total` (in each and under it), by Collection.
    fn into_location(self, direct: &Counts, total: &Counts) -> Location {
        let mut collections: Vec<CollectionCopyCount> = total
            .iter()
            .filter(|((location, _), _)| *location == self.id)
            .map(
                |(&(location, collection_id), &total_copy_count)| CollectionCopyCount {
                    collection_id,
                    copy_count: direct.get(&(location, collection_id)).copied().unwrap_or(0),
                    total_copy_count,
                },
            )
            .collect();
        collections.sort_by_key(|c| c.collection_id);
        Location {
            id: self.id,
            parent_id: self.parent_id,
            name: self.name,
            notes: self.notes,
            path: self.path,
            copy_count: collections.iter().map(|c| c.copy_count).sum(),
            total_copy_count: collections.iter().map(|c| c.total_copy_count).sum(),
            collections,
            created_at: self.created_at,
            updated_at: self.updated_at,
            revision: self.revision,
        }
    }
}

/// The Location `id` and every Location under it, at any depth; empty if
/// there is no such Location.
pub(crate) async fn subtree(db: &mut PgConnection, id: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"
        WITH RECURSIVE subtree (id) AS (
            SELECT id FROM locations WHERE id = $1
            UNION
            SELECT l.id FROM locations l JOIN subtree s ON l.parent_id = s.id
        )
        SELECT id AS "id!" FROM subtree
        "#,
        id,
    )
    .fetch_all(db)
    .await
}

/// How many Copies each of `locations` holds directly, by Collection, of
/// those in the Collections `user` may see. Pairs without any are left out.
async fn copy_counts(
    db: &mut PgConnection,
    user: &User,
    locations: Option<&[i64]>,
) -> sqlx::Result<Counts> {
    let visible = collections::visible(db, user).await?;
    let rows = sqlx::query!(
        r#"
        SELECT location_id AS "location_id!", collection_id, count(*) AS "count!"
        FROM copies
        WHERE location_id IS NOT NULL
          AND ($1::bigint[] IS NULL OR location_id = ANY ($1))
          AND collection_id = ANY ($2)
        GROUP BY location_id, collection_id
        "#,
        locations as Option<&[i64]>,
        &visible,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| ((row.location_id, row.collection_id), row.count))
        .collect())
}

/// `direct` counted towards each Location and every one of its ancestors,
/// by Collection; `parents` gives each Location's parent.
fn totals(direct: &Counts, parents: &HashMap<i64, Option<i64>>) -> Counts {
    let mut totals = Counts::with_capacity(direct.len());
    for (&(location, collection), &count) in direct {
        let mut at = Some(location);
        while let Some(id) = at {
            *totals.entry((id, collection)).or_default() += count;
            at = parents.get(&id).copied().flatten();
        }
    }
    totals
}

/// The Location `id`, if there is one, with its path and the counts of the
/// Copies in it that `user` may see.
async fn load(db: &mut PgConnection, user: &User, id: i64) -> sqlx::Result<Option<Location>> {
    let row = sqlx::query_as!(
        Row,
        r#"
        WITH RECURSIVE ancestors (id, parent_id, name, depth) AS (
            SELECT id, parent_id, name, 0 FROM locations WHERE id = $1
            UNION ALL
            SELECT l.id, l.parent_id, l.name, a.depth + 1
            FROM locations l JOIN ancestors a ON l.id = a.parent_id
        )
        SELECT l.id, l.parent_id, l.name, l.notes,
               (SELECT array_agg(name ORDER BY depth DESC) FROM ancestors) AS "path!",
               l.created_at, l.updated_at, l.revision
        FROM locations l WHERE l.id = $1
        "#,
        id,
    )
    .fetch_optional(&mut *db)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let subtree = subtree(db, id).await?;
    let direct = copy_counts(db, user, Some(&subtree)).await?;
    // Everything in the subtree counts towards this Location.
    let mut total = Counts::new();
    for (&(_, collection), &count) in &direct {
        *total.entry((id, collection)).or_default() += count;
    }
    Ok(Some(row.into_location(&direct, &total)))
}

/// Every Location, each after its parent and its siblings by name ignoring
/// case: the order of an outline of the tree.
pub async fn tree(db: &PgPool, user: &User) -> sqlx::Result<Vec<Location>> {
    let mut conn = db.acquire().await?;
    let rows = sqlx::query_as!(
        Row,
        r#"
        WITH RECURSIVE tree (id, path, sort_key) AS (
            SELECT id, ARRAY[name], ARRAY[lower(name)] FROM locations WHERE parent_id IS NULL
            UNION ALL
            SELECT l.id, t.path || l.name, t.sort_key || lower(l.name)
            FROM locations l JOIN tree t ON l.parent_id = t.id
        )
        SELECT l.id, l.parent_id, l.name, l.notes, t.path AS "path!",
               l.created_at, l.updated_at, l.revision
        FROM tree t JOIN locations l ON l.id = t.id
        ORDER BY t.sort_key
        "#,
    )
    .fetch_all(&mut *conn)
    .await?;
    let direct = copy_counts(&mut conn, user, None).await?;
    let parents: HashMap<i64, Option<i64>> =
        rows.iter().map(|row| (row.id, row.parent_id)).collect();
    let total = totals(&direct, &parents);
    Ok(rows
        .into_iter()
        .map(|row| row.into_location(&direct, &total))
        .collect())
}

/// The Location `id`. `NotFound` if there is none.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<Location, ApiError> {
    let mut conn = db.acquire().await?;
    load(&mut conn, user, id).await?.ok_or(ApiError::NotFound)
}

/// `BadRequest` unless the Location `id` exists. Its row is locked until
/// the transaction ends, so it can't be deleted meanwhile; for a Copy being
/// put in it.
pub(crate) async fn require(db: &mut PgConnection, id: i64) -> Result<(), ApiError> {
    sqlx::query_scalar!("SELECT id FROM locations WHERE id = $1 FOR KEY SHARE", id)
        .fetch_optional(db)
        .await?
        .map(|_| ())
        .ok_or_else(|| ApiError::BadRequest(format!("there is no Location with the id {id}")))
}

// --- Writing ---

/// Take the lock that moves wait for each other on, until the transaction
/// ends. Taken before any row lock: the trigger takes it too, but only once
/// the moved row is locked, and two moves holding each other's rows would
/// deadlock waiting for it.
async fn lock_tree(db: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", TREE_LOCK)
        .execute(db)
        .await?;
    Ok(())
}

/// Create a Location. `BadRequest` for a bad name or notes, or a parent that
/// doesn't exist; `Conflict` when a sibling has the name.
pub async fn create(db: &PgPool, user: &User, input: &LocationInput) -> Result<Location, ApiError> {
    let name = normalise_name(&input.name)?;
    let notes = releases::plain(input.notes.as_deref(), "notes", NOTES_MAX_CHARS, true)?;
    let mut tx = db.begin().await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO locations (id, parent_id, name, notes) OVERRIDING SYSTEM VALUE
         VALUES (coalesce($4, nextval(pg_get_serial_sequence('locations', 'id'))), $1, $2, $3)
         RETURNING id",
        input.parent_id,
        name,
        notes,
        history::restore::id(history::Kind::Location),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| refused(error, &name, input.parent_id))?;
    history::Tracker::of_created(history::Kind::Location, &[id])
        .record(&mut tx)
        .await?;
    let location = load(&mut tx, user, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(location)
}

/// Replace everything about the Location `id`, moving it (with everything
/// under it) when `input.parent_id` is another parent. `NotFound` if there
/// is none; `Conflict` for a move under itself or one of its descendants;
/// `PreconditionFailed` when `expected` doesn't hold; otherwise errors as
/// for [`create`].
pub async fn replace(
    db: &PgPool,
    user: &User,
    id: i64,
    input: &LocationInput,
    expected: Expected<'_>,
) -> Result<Location, ApiError> {
    let name = normalise_name(&input.name)?;
    let notes = releases::plain(input.notes.as_deref(), "notes", NOTES_MAX_CHARS, true)?;
    let mut tx = db.begin().await?;
    lock_tree(&mut tx).await?;
    let revision = sqlx::query_scalar!("SELECT revision FROM locations WHERE id = $1", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    expected.check("Location", revision)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Location, &[id]).await?;
    sqlx::query_scalar!(
        r#"
        UPDATE locations SET parent_id = $2, name = $3, notes = $4, updated_at = now(),
            revision = revision + 1
        WHERE id = $1
        RETURNING id
        "#,
        id,
        input.parent_id,
        name,
        notes,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| refused(error, &name, input.parent_id))?
    .ok_or(ApiError::NotFound)?;
    history.record(&mut tx).await?;
    let location = load(&mut tx, user, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(location)
}

/// Delete the Location `id`. `NotFound` if there is none, `Conflict` while
/// it has sub-Locations or Copies, counting only the Copies `user` may see.
pub async fn delete(db: &PgPool, user: &User, id: i64) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    sqlx::query!("SELECT id FROM locations WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Location, &[id]).await?;
    match sqlx::query!("DELETE FROM locations WHERE id = $1", id)
        .execute(&mut *tx)
        .await
    {
        Ok(done) if done.rows_affected() == 0 => return Err(ApiError::NotFound),
        Ok(_) => {}
        Err(sqlx::Error::Database(error))
            if matches!(error.constraint(), Some(PARENT_FKEY | COPIES_LOCATION_FKEY)) =>
        {
            drop(tx);
            return Err(in_use(db, user, id).await?);
        }
        Err(error) => return Err(error.into()),
    }
    history.record(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// The `Conflict` for deleting the Location `id`, saying what is in it:
/// how many sub-Locations, and how many of its Copies `user` may see.
async fn in_use(db: &PgPool, user: &User, id: i64) -> sqlx::Result<ApiError> {
    let mut conn = db.acquire().await?;
    let visible = collections::visible(&mut conn, user).await?;
    let what = holdings(&mut conn, &visible, id).await?;
    Ok(ApiError::Conflict(format!(
        "the Location holds {what}; move or delete them first"
    )))
}

/// What the Location `id` holds, as `in_use` says it: its sub-Locations and
/// the Copies in the Collections `visible` counted, and Copies in any other
/// Collection mentioned without a count.
async fn holdings(db: &mut PgConnection, visible: &[i64], id: i64) -> sqlx::Result<String> {
    let held = sqlx::query!(
        r#"
        SELECT (SELECT count(*) FROM locations WHERE parent_id = $1) AS "locations!",
               (SELECT count(*) FROM copies
                WHERE location_id = $1 AND collection_id = ANY ($2)) AS "copies!",
               EXISTS (SELECT FROM copies
                       WHERE location_id = $1 AND NOT collection_id = ANY ($2)) AS "hidden!"
        "#,
        id,
        visible,
    )
    .fetch_one(db)
    .await?;
    let mut what = Vec::new();
    if held.locations > 0 {
        what.push(format!(
            "{} sub-Location{}",
            held.locations,
            if held.locations == 1 { "" } else { "s" }
        ));
    }
    if held.copies > 0 {
        what.push(format!(
            "{} Cop{}",
            held.copies,
            if held.copies == 1 { "y" } else { "ies" }
        ));
    }
    if held.hidden {
        what.push(if held.copies > 0 {
            "more in Collections you may not see".to_owned()
        } else {
            "Copies in Collections you may not see".to_owned()
        });
    }
    Ok(match what.split_last() {
        // Emptied since the delete was refused.
        None => "something".to_owned(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
    })
}

/// The error for a refused insert or update.
fn refused(error: sqlx::Error, name: &str, parent_id: Option<i64>) -> ApiError {
    let constraint = match &error {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    };
    match (constraint, parent_id) {
        (Some("locations_name"), Some(_)) => ApiError::Conflict(format!(
            "the parent Location already holds a Location called {name:?}"
        )),
        (Some("locations_name"), None) => ApiError::Conflict(format!(
            "there is already a Location called {name:?} at the top"
        )),
        (Some(PARENT_FKEY), Some(parent)) => {
            ApiError::BadRequest(format!("there is no Location with the id {parent}"))
        }
        (Some("locations_no_cycle" | "locations_not_own_parent"), _) => ApiError::Conflict(
            "a Location can't be moved inside itself or one of its sub-Locations".to_owned(),
        ),
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Access can't refuse anyone yet (household access), so the HTTP tests
    /// can't show a Copy being left out; this shows a refused delete counts
    /// only the Copies in the Collections `access` allows.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn a_refused_delete_counts_only_the_visible_copies(pool: PgPool) {
        sqlx::raw_sql(
            "INSERT INTO users (issuer, subject, name) VALUES ('t', 'kim', 'Kim');
             INSERT INTO collections (owner_id, name) VALUES (1, 'Seen'), (1, 'Hidden');
             INSERT INTO texts (original) VALUES ('Someone'), ('Title');
             INSERT INTO artists (name_id, sort_name) VALUES (1, 'Someone');
             INSERT INTO artist_credits DEFAULT VALUES;
             INSERT INTO artist_credit_entries (credit_id, position, artist_id) VALUES (1, 0, 1);
             INSERT INTO releases (title_id, artist_credit_id) VALUES (2, 1);
             INSERT INTO locations (name) VALUES ('Shelf');
             INSERT INTO locations (parent_id, name) VALUES (1, 'Box');
             INSERT INTO copies (collection_id, release_id, location_id)
                 VALUES (1, 1, 1), (2, 1, 1), (1, 1, 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        let mut conn = pool.acquire().await.unwrap();
        for (visible, expected) in [
            (vec![1, 2], "1 sub-Location and 3 Copies"),
            (
                vec![1],
                "1 sub-Location, 2 Copies and more in Collections you may not see",
            ),
            (
                vec![2],
                "1 sub-Location, 1 Copy and more in Collections you may not see",
            ),
            (
                vec![],
                "1 sub-Location and Copies in Collections you may not see",
            ),
        ] {
            assert_eq!(holdings(&mut conn, &visible, 1).await.unwrap(), expected);
        }
        assert_eq!(holdings(&mut conn, &[1], 2).await.unwrap(), "something");
    }

    #[test]
    fn names_are_normalised_and_checked() {
        assert_eq!(normalise_name("  Shelf 3 \n").unwrap(), "Shelf 3");
        // NFC: a decomposed "é" becomes one character.
        assert_eq!(normalise_name("Cafe\u{301}").unwrap(), "Caf\u{e9}");
        assert!(normalise_name(" ").is_err());
        assert!(normalise_name("Box\u{7}A").is_err());
        assert!(normalise_name(&"x".repeat(NAME_MAX_CHARS + 1)).is_err());
        assert!(normalise_name(&"x".repeat(NAME_MAX_CHARS)).is_ok());
    }
}
