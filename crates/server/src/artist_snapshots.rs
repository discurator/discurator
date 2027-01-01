//! What a metadata source said about an Artist, as fetched (#867, ADR
//! 0020), kept as [`crate::snapshots`] keeps a Release's: `artist_snapshots`
//! has a new row only when a document changed since the newest one for the
//! same Artist, source and external ID, and otherwise that row's
//! `checked_at` moves on.
//!
//! MusicBrainz's document is the artist lookup with its aliases
//! (`artist/<mbid>?inc=aliases`, `client::ARTIST_INC`); Discogs' is
//! `/artists/<id>`. A document is kept when an Artist is linked to the
//! source, when its MusicBrainz artist is looked up for its Variant offers,
//! and when the Artist's Sources tab fetches them again
//! (`POST /api/artists/{id}/snapshots`). A Pull of an Artist's details
//! (#868) reads them.

use serde_json::Value;
use sqlx::{Acquire, PgPool, Postgres};

use crate::{
    discogs,
    error::ApiError,
    musicbrainz,
    snapshots::{Snapshot, SnapshotInfo, Source},
};

/// Keep `payload` as what `source` says about the artist `external_id` for
/// the Artist `artist_id`: a new version if it changed, otherwise the newest
/// checked again. `None` when there is no such Artist.
pub async fn store<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    artist_id: i64,
    source: Source,
    external_id: &str,
    payload: &Value,
) -> sqlx::Result<Option<i64>> {
    let mut tx = db.begin().await?;
    // One store at a time per Artist, so two fetches of one new document
    // don't both add it.
    let exists = sqlx::query_scalar!(
        "SELECT id FROM artists WHERE id = $1 FOR NO KEY UPDATE",
        artist_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(None);
    }
    let unchanged = sqlx::query_scalar!(
        r#"
        UPDATE artist_snapshots SET checked_at = now()
        WHERE id = (
            SELECT id FROM artist_snapshots
            WHERE artist_id = $1 AND source = $2 AND external_id = $3
            ORDER BY fetched_at DESC, id DESC
            LIMIT 1
        ) AND payload = $4
        RETURNING id
        "#,
        artist_id,
        source as Source,
        external_id,
        payload,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let id = match unchanged {
        Some(id) => id,
        None => {
            sqlx::query_scalar!(
                r#"
                INSERT INTO artist_snapshots (artist_id, source, external_id, payload)
                VALUES ($1, $2, $3, $4)
                RETURNING id
                "#,
                artist_id,
                source as Source,
                external_id,
                payload,
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    tx.commit().await?;
    Ok(Some(id))
}

/// Every snapshot of the Artist, newest first.
pub async fn list(db: &PgPool, artist_id: i64) -> sqlx::Result<Vec<SnapshotInfo>> {
    sqlx::query_as!(
        SnapshotInfo,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at,
            id = first_value(id) OVER (
                PARTITION BY source, external_id ORDER BY fetched_at DESC, id DESC
            ) AS "latest!"
        FROM artist_snapshots
        WHERE artist_id = $1
        ORDER BY fetched_at DESC, id DESC
        "#,
        artist_id,
    )
    .fetch_all(db)
    .await
}

/// One of the Artist's snapshots, with its document.
pub async fn get(db: &PgPool, artist_id: i64, id: i64) -> sqlx::Result<Option<Snapshot>> {
    sqlx::query_as!(
        Snapshot,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at, payload
        FROM artist_snapshots
        WHERE artist_id = $1 AND id = $2
        "#,
        artist_id,
        id,
    )
    .fetch_optional(db)
    .await
}

/// The newest snapshot of `source`'s artist `external_id` for the Artist.
pub async fn latest(
    db: &PgPool,
    artist_id: i64,
    source: Source,
    external_id: &str,
) -> sqlx::Result<Option<Snapshot>> {
    sqlx::query_as!(
        Snapshot,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at, payload
        FROM artist_snapshots
        WHERE artist_id = $1 AND source = $2 AND external_id = $3
        ORDER BY fetched_at DESC, id DESC
        LIMIT 1
        "#,
        artist_id,
        source as Source,
        external_id,
    )
    .fetch_optional(db)
    .await
}

/// Delete the Artist's snapshot `id`. `NotFound` when it has no such one;
/// `Conflict`, naming them, while any of the Artist's fields were last
/// pulled from it (#868).
pub async fn delete(db: &PgPool, artist_id: i64, id: i64) -> Result<(), ApiError> {
    let pulled = sqlx::query_scalar!(
        r#"SELECT field::text AS "field!" FROM artist_pulls
           WHERE artist_id = $1 AND snapshot_id = $2 ORDER BY 1"#,
        artist_id,
        id,
    )
    .fetch_all(db)
    .await?;
    if !pulled.is_empty() {
        let pulled: Vec<String> = pulled
            .iter()
            .map(|field| crate::pull::in_words(field))
            .collect();
        return Err(ApiError::Conflict(format!(
            "the Artist's {} {} last pulled from this Snapshot: pull {} from a newer one first",
            pulled.join(", "),
            if pulled.len() == 1 { "was" } else { "were" },
            if pulled.len() == 1 { "it" } else { "them" },
        )));
    }
    let deleted = sqlx::query!(
        "DELETE FROM artist_snapshots WHERE artist_id = $1 AND id = $2",
        artist_id,
        id
    )
    .execute(db)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

/// Fetch the MusicBrainz artist `mbid` and keep it for the Artist.
pub async fn fetch_musicbrainz(
    db: &PgPool,
    client: &musicbrainz::MusicBrainz,
    artist_id: i64,
    mbid: uuid::Uuid,
) -> Result<(), ApiError> {
    let (raw, _) = client.artist_document(mbid).await?;
    store(
        db,
        artist_id,
        Source::MusicBrainz,
        &mbid.hyphenated().to_string(),
        &raw,
    )
    .await?;
    Ok(())
}

/// Fetch the Discogs artist `id` and keep it for the Artist.
pub async fn fetch_discogs(
    db: &PgPool,
    client: &discogs::Discogs,
    token: &discogs::Token,
    artist_id: i64,
    id: i64,
) -> Result<(), ApiError> {
    let fetched = client.artist_document(token, id).await?;
    store(
        db,
        artist_id,
        Source::Discogs,
        &id.to_string(),
        &fetched.raw,
    )
    .await?;
    Ok(())
}

/// Fetch and keep what each source the Artist `artist_id` is linked to
/// says, as linking it does: after the request, in a task of its own,
/// through the limiters' background lane, so a save never waits for a
/// source (#922). A source that fails or isn't set up is left for the next
/// fetch, with a warning in the log, since the link stands without it.
pub fn after_linking(
    state: &crate::AppState,
    user: &crate::auth::User,
    artist_id: i64,
    musicbrainz_id: Option<uuid::Uuid>,
    discogs_id: Option<i64>,
) {
    if musicbrainz_id.is_none() && discogs_id.is_none() {
        return;
    }
    let state = state.clone();
    let user = user.clone();
    tokio::spawn(async move {
        if let Some(mbid) = musicbrainz_id
            && let Err(error) =
                fetch_musicbrainz(&state.db, &state.musicbrainz.background(), artist_id, mbid).await
        {
            tracing::warn!(artist = artist_id, %error, "MusicBrainz's artist wasn't kept");
        }
        if let Some(id) = discogs_id {
            let fetched = match discogs::accounts::token_for(&state, &user, None).await {
                Ok(token) => {
                    fetch_discogs(
                        &state.db,
                        &state.discogs.background(),
                        &token,
                        artist_id,
                        id,
                    )
                    .await
                }
                Err(error) => Err(error),
            };
            if let Err(error) = fetched {
                tracing::warn!(artist = artist_id, %error, "Discogs' artist wasn't kept");
            }
        }
    });
}
