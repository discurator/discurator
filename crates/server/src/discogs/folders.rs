//! Discogs folders from Locations (#88).
//!
//! A linked Collection can map Locations to its Discogs account's folders.
//! A mapping covers the Location and the Locations under it, and when a
//! Copy's Location changes, the deepest mapped Location from it up to the
//! top sets its Discogs folder ([`folder_for`], the SQL function
//! `discogs_mapped_folder`). Its push then moves the item, through the
//! usual queue and limiter. Discurator is the source of truth: a folder
//! changed on Discogs never sets a Location.
//!
//! - **Where it applies:** every change of a Copy's Location (an edit, a
//!   bulk move, Adding Copies, a suggestion accepted into a Location), and
//!   a move to another Collection, which applies that Collection's
//!   mappings. A Copy whose new Location isn't mapped keeps its folder.
//! - **By hand:** a User may still set a Copy's folder by hand, and it
//!   stays until the Copy's Location (or Collection) changes again, when a
//!   mapping that applies sets it once more. The Copy says when its folder
//!   is its Location's (`discogs_folder_location`).
//! - **A new or changed mapping** touches no Copy by itself: [`apply`]
//!   brings the Copies in mapped Locations into line once the User has
//!   seen how many ([`FolderMappings::to_apply`]), queuing their pushes.
//! - **Gone:** a Location deleted drops its mappings with it. A folder gone
//!   from the account drops its mappings on the refresh that finds it gone
//!   ([`drop_gone`]), and keeps a note of each
//!   (`discogs_folder_mappings_dropped`) for the web app to say so, until
//!   someone dismisses it.
//! - **Pushing off** (`discogs_push = false`) still sets the folders: only
//!   the pushes wait.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::push;
use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    error::ApiError,
    events::LiveEvent,
    history,
};

/// A Location mapped to a Discogs folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsFolderMapping)]
pub struct FolderMapping {
    pub location_id: i64,
    /// The Location's name and its ancestors', from the top down.
    pub location_path: Vec<String>,
    pub folder_id: i64,
    #[schema(example = "Shelf A")]
    pub folder_name: String,
}

/// A mapping dropped because its folder was gone from Discogs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsDroppedFolderMapping)]
pub struct DroppedMapping {
    /// The Location's path when it was dropped.
    pub location_path: Vec<String>,
    pub folder_name: String,
    pub dropped_at: DateTime<Utc>,
}

/// A linked Collection's folders from Locations.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsFolderMappings)]
pub struct FolderMappings {
    /// By the Location's path.
    pub mappings: Vec<FolderMapping>,
    /// Those dropped since someone last dismissed them, newest first.
    pub dropped: Vec<DroppedMapping>,
    /// How many Copies are in mapped Locations with another folder:
    /// what applying the mappings would change.
    pub to_apply: i64,
}

/// A linked Collection's new folders from Locations, replacing what it had.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsFolderMappingsInput)]
pub struct FolderMappingsInput {
    /// Each Location at most once, to one of the account's folders (not
    /// "All", 0).
    pub mappings: Vec<FolderMappingInput>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsFolderMappingInput)]
pub struct FolderMappingInput {
    pub location_id: i64,
    pub folder_id: i64,
}

/// What applying the mappings changed.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsFolderMappingsApplied)]
pub struct Applied {
    /// The Copies whose folder was set, each with its push queued.
    pub copies: i64,
}

/// `NotFound` unless `user` may see the Collection `id`, `Forbidden` unless
/// they may do `action`; `Conflict` when it isn't linked to Discogs.
async fn require(
    db: &mut PgConnection,
    user: &User,
    id: i64,
    action: Action,
) -> Result<(), ApiError> {
    let level = collections::access(db, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, action)?;
    let linked = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM discogs_accounts WHERE collection_id = $1) AS "linked!""#,
        id
    )
    .fetch_one(db)
    .await?;
    if !linked {
        return Err(ApiError::Conflict(
            "the Collection isn't linked to Discogs".to_owned(),
        ));
    }
    Ok(())
}

async fn load(db: &mut PgConnection, id: i64) -> sqlx::Result<FolderMappings> {
    let mappings = sqlx::query!(
        r#"
        WITH RECURSIVE paths (id, path) AS (
            SELECT id, ARRAY[name] FROM locations WHERE parent_id IS NULL
            UNION ALL
            SELECT l.id, p.path || l.name FROM locations l JOIN paths p ON p.id = l.parent_id
        )
        SELECT m.location_id, p.path AS "path!", m.folder_id, m.folder_name
        FROM discogs_folder_mappings m JOIN paths p ON p.id = m.location_id
        WHERE m.collection_id = $1
        ORDER BY p.path
        "#,
        id
    )
    .fetch_all(&mut *db)
    .await?;
    let dropped = sqlx::query_as!(
        DroppedMapping,
        "SELECT location_path, folder_name, dropped_at FROM discogs_folder_mappings_dropped
         WHERE collection_id = $1 ORDER BY dropped_at DESC, id DESC",
        id
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(FolderMappings {
        mappings: mappings
            .into_iter()
            .map(|row| FolderMapping {
                location_id: row.location_id,
                location_path: row.path,
                folder_id: row.folder_id,
                folder_name: row.folder_name,
            })
            .collect(),
        dropped,
        to_apply: to_apply(db, id).await?,
    })
}

/// How many of the Collection `id`'s Copies a mapping applies to with
/// another folder than theirs.
async fn to_apply(db: &mut PgConnection, id: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "count!" FROM copies c
        CROSS JOIN LATERAL discogs_mapped_folder(c.collection_id, c.location_id) m
        WHERE c.collection_id = $1 AND c.discogs_folder_id IS DISTINCT FROM m.folder_id
        "#,
        id
    )
    .fetch_one(db)
    .await
}

/// The Collection `id`'s folders from Locations.
pub async fn get(state: &AppState, user: &User, id: i64) -> Result<FolderMappings, ApiError> {
    let mut conn = state.db.acquire().await?;
    require(&mut conn, user, id, Action::View).await?;
    Ok(load(&mut conn, id).await?)
}

/// Replace the Collection `id`'s folders from Locations. Touches no Copy:
/// [`apply`] does. `BadRequest` for a Location named twice or that doesn't
/// exist, or a folder that isn't one of the account's (or is "All").
pub async fn replace(
    state: &AppState,
    user: &User,
    id: i64,
    input: &FolderMappingsInput,
) -> Result<FolderMappings, ApiError> {
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, id, Action::Edit).await?;
    // The link's row: a refresh replacing the folders waits.
    sqlx::query!(
        "SELECT collection_id FROM discogs_accounts WHERE collection_id = $1 FOR NO KEY UPDATE",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut seen = std::collections::HashSet::new();
    for mapping in &input.mappings {
        if !seen.insert(mapping.location_id) {
            return Err(ApiError::BadRequest(format!(
                "the Location {} is mapped twice",
                mapping.location_id
            )));
        }
    }
    let locations: Vec<i64> = input.mappings.iter().map(|m| m.location_id).collect();
    let folders: Vec<i64> = input.mappings.iter().map(|m| m.folder_id).collect();
    sqlx::query!(
        "DELETE FROM discogs_folder_mappings WHERE collection_id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    let inserted = sqlx::query!(
        r#"
        INSERT INTO discogs_folder_mappings (collection_id, location_id, folder_id, folder_name)
        SELECT $1, g.location_id, g.folder_id, f.name
        FROM unnest($2::bigint[], $3::bigint[]) AS g (location_id, folder_id)
        JOIN discogs_folders f ON f.collection_id = $1 AND f.id = g.folder_id AND f.id <> 0
        "#,
        id,
        &locations,
        &folders,
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db)
            if db.constraint() == Some("discogs_folder_mappings_location_id_fkey") =>
        {
            ApiError::BadRequest("a mapping names a Location that doesn't exist".to_owned())
        }
        _ => error.into(),
    })?;
    if inserted.rows_affected() != input.mappings.len() as u64 {
        return Err(ApiError::BadRequest(
            "a mapping names a folder that isn't one of the Discogs account's (refresh the link if \
             it is new)"
                .to_owned(),
        ));
    }
    let mappings = load(&mut tx, id).await?;
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        mappings = mappings.mappings.len(),
        "set a Collection's Discogs folders from Locations"
    );
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    Ok(mappings)
}

/// Set the folder of every Copy of the Collection `id` that a mapping
/// applies to with another folder, and queue their pushes.
pub async fn apply(state: &AppState, user: &User, id: i64) -> Result<Applied, ApiError> {
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, id, Action::Edit).await?;
    // Locked in id order, as one transaction locking many Copies must, and
    // read for their history before they change.
    let due = sqlx::query_scalar!(
        r#"
        SELECT c.id
        FROM copies c CROSS JOIN LATERAL discogs_mapped_folder(c.collection_id, c.location_id) m
        WHERE c.collection_id = $1 AND c.discogs_folder_id IS DISTINCT FROM m.folder_id
        ORDER BY c.id
        FOR NO KEY UPDATE OF c
        "#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &due).await?;
    let changed = sqlx::query!(
        r#"
        WITH due AS (
            SELECT c.id, m.folder_id
            FROM copies c CROSS JOIN LATERAL discogs_mapped_folder(c.collection_id, c.location_id) m
            WHERE c.collection_id = $1 AND c.discogs_folder_id IS DISTINCT FROM m.folder_id
            ORDER BY c.id
            FOR NO KEY UPDATE OF c
        )
        UPDATE copies c SET discogs_folder_id = due.folder_id, updated_at = now(),
                            revision = revision + 1
        FROM due WHERE c.id = due.id
        RETURNING c.id, c.location_id, c.release_id
        "#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    for copy in &changed {
        push::enqueue_update(&mut tx, copy.id).await?;
    }
    history.record(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        copies = changed.len(),
        "applied a Collection's Discogs folders from Locations"
    );
    for copy in &changed {
        state.events.publish(LiveEvent::CopyChanged {
            copy_id: copy.id,
            collection_id: id,
            location_id: copy.location_id,
            release_id: copy.release_id,
        });
    }
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    push::kick(state);
    Ok(Applied {
        copies: changed.len() as i64,
    })
}

/// Forget the notes of mappings dropped from the Collection `id`.
pub async fn dismiss_dropped(state: &AppState, user: &User, id: i64) -> Result<(), ApiError> {
    let mut conn = state.db.acquire().await?;
    require(&mut conn, user, id, Action::Edit).await?;
    sqlx::query!(
        "DELETE FROM discogs_folder_mappings_dropped WHERE collection_id = $1",
        id
    )
    .execute(&mut *conn)
    .await?;
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    Ok(())
}

/// The folder a Copy of the Collection `collection_id` in the Location
/// `location_id` takes from a mapping, if one applies.
pub(crate) async fn folder_for(
    db: &mut PgConnection,
    collection_id: i64,
    location_id: Option<i64>,
) -> sqlx::Result<Option<i64>> {
    let Some(location_id) = location_id else {
        return Ok(None);
    };
    sqlx::query_scalar!(
        r#"SELECT folder_id AS "folder_id!" FROM discogs_mapped_folder($1, $2)"#,
        collection_id,
        location_id,
    )
    .fetch_optional(db)
    .await
}

/// After the Collection `id`'s folders were replaced (a refresh): mappings
/// whose folder is gone are dropped, with a note of each, and the others
/// take their folder's name as it is now.
pub(crate) async fn drop_gone(db: &mut PgConnection, id: i64) -> sqlx::Result<u64> {
    let dropped = sqlx::query!(
        r#"
        WITH RECURSIVE paths (id, path) AS (
            SELECT id, ARRAY[name] FROM locations WHERE parent_id IS NULL
            UNION ALL
            SELECT l.id, p.path || l.name FROM locations l JOIN paths p ON p.id = l.parent_id
        ), gone AS (
            DELETE FROM discogs_folder_mappings m
            WHERE m.collection_id = $1
              AND NOT EXISTS (SELECT 1 FROM discogs_folders f
                              WHERE f.collection_id = m.collection_id AND f.id = m.folder_id)
            RETURNING m.location_id, m.folder_name
        )
        INSERT INTO discogs_folder_mappings_dropped (collection_id, location_path, folder_name)
        SELECT $1, coalesce(p.path, '{}'), gone.folder_name
        FROM gone LEFT JOIN paths p ON p.id = gone.location_id
        "#,
        id
    )
    .execute(&mut *db)
    .await?
    .rows_affected();
    sqlx::query!(
        "UPDATE discogs_folder_mappings m SET folder_name = f.name
         FROM discogs_folders f
         WHERE m.collection_id = $1 AND f.collection_id = m.collection_id AND f.id = m.folder_id
           AND m.folder_name <> f.name",
        id
    )
    .execute(&mut *db)
    .await?;
    Ok(dropped)
}
