//! In debug builds, with `DISCURATOR_CHECK_HISTORY` set (as
//! `.cargo/config.toml` sets it for the tests), every request that may
//! change something is checked to have recorded what it changed (#540):
//! each Release, Artist, Copy, Collection, Location and Media library that
//! is different after it (made, changed or deleted) has a Change made
//! meanwhile, by a Change set that says who made it. So every test of
//! every route holds the routes, and the system runs they start, to the
//! history, and a route added later can't skip it.
//!
//! The MCP server's requests aren't checked themselves: its tools change
//! things only through the REST API, in-process, and each of those
//! requests is checked instead (#1023).
//!
//! What an object is comes from the same `history_states` the history
//! records, so a change that only a child row holds (a Track, a Photo, a
//! Grant) counts too.

use std::{collections::HashMap, sync::OnceLock};

use axum::{
    extract::{Request, State},
    http::Method,
    middleware::Next,
    response::Response,
};
use sqlx::PgPool;

use super::Kind;
use crate::AppState;

/// Whether the check is on: `DISCURATOR_CHECK_HISTORY` is set.
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("DISCURATOR_CHECK_HISTORY").is_some())
}

/// Every object's fields, by kind and id, hashed.
async fn snapshot(db: &PgPool) -> sqlx::Result<(i64, HashMap<(Kind, i64), String>)> {
    let mut tx = db.begin().await?;
    // One snapshot of the whole database, and the newest Change in it.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let newest = sqlx::query_scalar!(r#"SELECT coalesce(max(id), 0) AS "id!" FROM changes"#)
        .fetch_one(&mut *tx)
        .await?;
    let rows = sqlx::query!(
        r#"
        SELECT k.object AS "object!: Kind", s.id AS "id!", md5(s.fields::text) AS "hash!"
        FROM unnest(enum_range(NULL::history_object)) AS k (object)
        CROSS JOIN LATERAL history_states(k.object, CASE k.object
            WHEN 'release' THEN ARRAY(SELECT id FROM releases)
            WHEN 'artist' THEN ARRAY(SELECT id FROM artists)
            WHEN 'copy' THEN ARRAY(SELECT id FROM copies)
            WHEN 'collection' THEN ARRAY(SELECT id FROM collections)
            WHEN 'location' THEN ARRAY(SELECT id FROM locations)
            WHEN 'media_library' THEN ARRAY(SELECT id FROM media_libraries)
        END) AS s
        "#
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((
        newest,
        rows.into_iter()
            .map(|row| ((row.object, row.id), row.hash))
            .collect(),
    ))
}

/// The layer: snapshot before and after a request that isn't a `GET` or
/// `HEAD`, and panic, naming them, at objects that changed without a
/// Change (or with one nobody is said to have made).
pub async fn layer(State(state): State<AppState>, request: Request, next: Next) -> Response {
    // An MCP request changes nothing itself: its tools make their changes
    // through the REST API in-process, and each of those requests is
    // checked there (`build`). Snapshotting around every MCP request too
    // took about a second each way on the seeded household, read-only
    // tools included (#1023).
    if !on()
        || request.method() == Method::GET
        || request.method() == Method::HEAD
        || request.uri().path() == crate::mcp::PATH
    {
        return next.run(request).await;
    }
    let what = format!("{} {}", request.method(), request.uri().path());
    let (newest, before) = snapshot(&state.db)
        .await
        .expect("history::check couldn't read the objects");
    let response = next.run(request).await;
    let (_, after) = snapshot(&state.db)
        .await
        .expect("history::check couldn't read the objects");
    let mut changed: Vec<(Kind, i64)> = before
        .iter()
        .filter(|(key, hash)| after.get(key) != Some(hash))
        .map(|(key, _)| *key)
        .chain(
            after
                .keys()
                .filter(|key| !before.contains_key(key))
                .copied(),
        )
        .collect();
    if changed.is_empty() {
        return response;
    }
    changed.sort();
    let recorded = sqlx::query!(
        r#"
        SELECT c.object AS "object: Kind", c.object_id,
               (s.via <> 'system' OR s.run IS NOT NULL) AS "attributed!"
        FROM changes c JOIN change_sets s ON s.id = c.change_set_id
        WHERE c.id > $1
        "#,
        newest
    )
    .fetch_all(&state.db)
    .await
    .unwrap_or_default();
    let unrecorded: Vec<String> = changed
        .iter()
        .filter(|(kind, id)| {
            !recorded
                .iter()
                .any(|row| row.object == *kind && row.object_id == *id)
        })
        .map(|(kind, id)| format!("{} {id}", kind.name()))
        .collect();
    let unattributed: Vec<String> = recorded
        .iter()
        .filter(|row| !row.attributed)
        .map(|row| format!("{} {}", row.object.name(), row.object_id))
        .collect();
    assert!(
        unrecorded.is_empty(),
        "{what} changed {} without recording a Change (history::check)",
        unrecorded.join(", ")
    );
    assert!(
        unattributed.is_empty(),
        "{what} recorded Changes to {} by nobody: no User, token or system run (history::check)",
        unattributed.join(", ")
    );
    response
}
