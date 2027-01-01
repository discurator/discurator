//! Snapshots: what a metadata source (MusicBrainz, Discogs) said about a
//! Release, as fetched.
//!
//! A Release's fields are owned locally once they are pulled from a source
//! ([`crate::pull`]), and nothing overwrites them. The source's document is kept beside
//! them, so the UI can show what changed upstream since. Only documents
//! fetched for a Release are kept: searches and lookups of releases nobody
//! linked are not.
//!
//! The table keeps history, but only of real changes: [`store`] adds a row
//! when the document differs from the newest one for the same Release,
//! source and external id, and otherwise only records that it was checked
//! (`checked_at`). So the newest row is what the source says now, as far as
//! anyone looked, and an older one is what it said when a field was pulled
//! from it.
//!
//! For MusicBrainz a Release has a snapshot of the release it is linked to
//! (its `musicbrainz_id`) and one of each pseudo-release translating its
//! tracklist, where Variants come from. For Discogs it has one of the
//! release it is linked to (its `discogs_id`), with the release's number as
//! the external id.
//!
//! Pulling a field ([`crate::pull`]) reads a snapshot, never the source
//! directly, and records which one, so "changed upstream since it was
//! pulled" compares two snapshots.
//!
//! A history is found by its external id's text, so one id spelled two
//! ways would be two histories. Snapshots are only ever stored and looked
//! up by an [`ExternalId`], whose text is the source's one canonical form.

use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Acquire, PgExecutor, PgPool, Postgres};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::error::ApiError;

/// Where Release metadata comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "lowercase")]
#[sqlx(type_name = "metadata_source", rename_all = "lowercase")]
#[schema(as = MetadataSource)]
pub enum Source {
    MusicBrainz,
    Discogs,
}

impl Source {
    /// Its name, for people.
    pub fn name(self) -> &'static str {
        match self {
            Source::MusicBrainz => "MusicBrainz",
            Source::Discogs => "Discogs",
        }
    }
}

/// A source's ID for a release, as snapshots are kept under it.
///
/// Its text ([`fmt::Display`]) is the one canonical form: a Discogs release
/// number in decimal, without a sign or leading zeros (`7789130`), and a
/// MusicBrainz release ID as a lowercase, hyphenated UUID. Input in any
/// other spelling goes through [`ExternalId::parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExternalId {
    MusicBrainz(Uuid),
    Discogs(i64),
}

impl ExternalId {
    /// `input` as an ID of `source`'s, around whitespace: a positive
    /// Discogs release number (`007789130` and `+7789130` are `7789130`),
    /// or a MusicBrainz release ID in any of the UUID's spellings.
    /// `BadRequest` otherwise.
    pub fn parse(source: Source, input: &str) -> Result<Self, ApiError> {
        let trimmed = input.trim();
        let parsed = match source {
            Source::MusicBrainz => Uuid::parse_str(trimmed).ok().map(Self::MusicBrainz),
            Source::Discogs => trimmed.parse().ok().filter(|id| *id > 0).map(Self::Discogs),
        };
        parsed.ok_or_else(|| {
            ApiError::BadRequest(format!("{input:?} isn't a {} release ID", source.name()))
        })
    }

    pub fn source(&self) -> Source {
        match self {
            Self::MusicBrainz(_) => Source::MusicBrainz,
            Self::Discogs(_) => Source::Discogs,
        }
    }
}

impl fmt::Display for ExternalId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // Lowercase and hyphenated.
            Self::MusicBrainz(id) => id.hyphenated().fmt(f),
            Self::Discogs(id) => id.fmt(f),
        }
    }
}

/// A snapshot without its document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SnapshotInfo)]
pub struct SnapshotInfo {
    pub id: i64,
    pub source: Source,
    /// The source's ID for what was fetched: a MusicBrainz release ID, or
    /// a Discogs release number.
    #[schema(example = "1d231286-61e1-45b4-8d83-a83638088cb4")]
    pub external_id: String,
    /// When this version of the document was first fetched.
    pub fetched_at: DateTime<Utc>,
    /// When it was last fetched and found unchanged.
    pub checked_at: DateTime<Utc>,
    /// Whether it is the newest version for its source and external ID.
    pub latest: bool,
}

/// A snapshot, with the source's document as it came.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Snapshot {
    pub id: i64,
    pub source: Source,
    pub external_id: String,
    pub fetched_at: DateTime<Utc>,
    pub checked_at: DateTime<Utc>,
    /// The source's JSON, unchanged: a release lookup's answer.
    #[schema(value_type = Object)]
    pub payload: Value,
}

impl Snapshot {
    /// Whether it is a snapshot of `id`.
    pub fn is_of(&self, id: &ExternalId) -> bool {
        self.source == id.source() && self.external_id == id.to_string()
    }
}

/// A Release's snapshots.
#[derive(Debug, Serialize, ToSchema)]
pub struct SnapshotList {
    /// Newest first.
    pub snapshots: Vec<SnapshotInfo>,
}

/// Keep `payload` as what the source says about `external_id` for the
/// Release: a new version if it changed since the newest one, otherwise
/// that one, checked again. `None` when there is no such Release.
///
/// `db` is a pool, or a connection in a transaction, which this joins with a
/// savepoint.
pub async fn store<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    release_id: i64,
    external_id: &ExternalId,
    payload: &Value,
) -> sqlx::Result<Option<i64>> {
    store_keyed(
        db,
        release_id,
        external_id.source(),
        external_id.to_string(),
        payload,
    )
    .await
}

/// What a snapshot is of: a source's release, or (as a related snapshot
/// of a Discogs release) its master (#860).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Document {
    Release(ExternalId),
    DiscogsMaster(i64),
}

impl From<ExternalId> for Document {
    fn from(id: ExternalId) -> Self {
        Self::Release(id)
    }
}

/// Keep `payload` as what the source says about `document` for the
/// Release, as [`store`] does a release's.
pub async fn store_document<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    release_id: i64,
    document: &Document,
    payload: &Value,
) -> sqlx::Result<Option<i64>> {
    match document {
        Document::Release(id) => store(db, release_id, id, payload).await,
        Document::DiscogsMaster(id) => store_discogs_master(db, release_id, *id, payload).await,
    }
}

/// What a Discogs master's snapshots are kept under (#860): `master/<id>`,
/// apart from its releases' numbers, which masters' share.
pub fn discogs_master_key(master_id: i64) -> String {
    format!("master/{master_id}")
}

/// The master a Discogs snapshot is of, if it is one's.
pub fn discogs_master_id(snapshot: &Snapshot) -> Option<i64> {
    if snapshot.source != Source::Discogs {
        return None;
    }
    snapshot.external_id.strip_prefix("master/")?.parse().ok()
}

/// Keep `payload` as what Discogs says about the master `master_id`, a
/// related snapshot of the Release's Discogs release (#860), as [`store`]
/// keeps a release's.
pub async fn store_discogs_master<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    release_id: i64,
    master_id: i64,
    payload: &Value,
) -> sqlx::Result<Option<i64>> {
    store_keyed(
        db,
        release_id,
        Source::Discogs,
        discogs_master_key(master_id),
        payload,
    )
    .await
}

/// The newest snapshot of the Discogs master `master_id` for the Release.
pub async fn latest_discogs_master(
    db: &PgPool,
    release_id: i64,
    master_id: i64,
) -> sqlx::Result<Option<Snapshot>> {
    latest_keyed(
        db,
        release_id,
        Source::Discogs,
        &discogs_master_key(master_id),
    )
    .await
}

async fn store_keyed<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    release_id: i64,
    source: Source,
    external_id: String,
    payload: &Value,
) -> sqlx::Result<Option<i64>> {
    let mut tx = db.begin().await?;
    // One store at a time per Release, so two fetches of the same new
    // document don't both add it. NO KEY: Media can still be added.
    let exists = sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = $1 FOR NO KEY UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if exists.is_none() {
        return Ok(None);
    }
    let unchanged = sqlx::query_scalar!(
        r#"
        UPDATE source_snapshots SET checked_at = now()
        WHERE id = (
            SELECT id FROM source_snapshots
            WHERE release_id = $1 AND source = $2 AND external_id = $3
            ORDER BY fetched_at DESC, id DESC
            LIMIT 1
        ) AND payload = $4
        RETURNING id
        "#,
        release_id,
        source as Source,
        &external_id,
        payload,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let id = match unchanged {
        Some(id) => id,
        None => {
            sqlx::query_scalar!(
                r#"
                INSERT INTO source_snapshots (release_id, source, external_id, payload)
                VALUES ($1, $2, $3, $4)
                RETURNING id
                "#,
                release_id,
                source as Source,
                &external_id,
                payload,
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    tx.commit().await?;
    Ok(Some(id))
}

/// Every snapshot of the Release, newest first.
pub async fn list(db: &PgPool, release_id: i64) -> sqlx::Result<Vec<SnapshotInfo>> {
    sqlx::query_as!(
        SnapshotInfo,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at,
            id = first_value(id) OVER (
                PARTITION BY source, external_id ORDER BY fetched_at DESC, id DESC
            ) AS "latest!"
        FROM source_snapshots
        WHERE release_id = $1
        ORDER BY fetched_at DESC, id DESC
        "#,
        release_id,
    )
    .fetch_all(db)
    .await
}

/// One of the Release's snapshots, with its document.
pub async fn get(db: &PgPool, release_id: i64, id: i64) -> sqlx::Result<Option<Snapshot>> {
    sqlx::query_as!(
        Snapshot,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at, payload
        FROM source_snapshots
        WHERE release_id = $1 AND id = $2
        "#,
        release_id,
        id,
    )
    .fetch_optional(db)
    .await
}

/// Delete the Release's snapshot `id` (#725). `NotFound` when the Release
/// has no such snapshot. Refused (`Conflict`, naming them) while any of the
/// Release's fields were last pulled from it, or read it as a related
/// snapshot: it is the record of where their values came from, and of what
/// "changed upstream since" compares with. Pull them from a newer one first.
///
/// Any other snapshot may go, the newest of its release included: the next
/// newest then is, and with none left the next comparison fetches the
/// release again. A pull already open on it is refused (see
/// [`crate::pull::snapshot`]).
pub async fn delete(db: &PgPool, release_id: i64, id: i64) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    // As `store` does, so a pull recording this snapshot meanwhile (which
    // locks the Release `FOR UPDATE`) comes before or after, not during.
    sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = $1 FOR NO KEY UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let pulled = sqlx::query_scalar!(
        r#"
        SELECT DISTINCT field::text AS "field!" FROM (
            SELECT field FROM release_pulls WHERE release_id = $1 AND snapshot_id = $2
            UNION ALL
            SELECT field FROM release_pull_related WHERE release_id = $1 AND snapshot_id = $2
        ) pulled
        ORDER BY 1
        "#,
        release_id,
        id,
    )
    .fetch_all(&mut *tx)
    .await?;
    if !pulled.is_empty() {
        let pulled: Vec<String> = pulled
            .iter()
            .map(|field| crate::pull::in_words(field))
            .collect();
        return Err(ApiError::Conflict(format!(
            "the Release's {} {} last pulled from this Snapshot: pull {} from a newer one first",
            pulled.join(", "),
            if pulled.len() == 1 { "was" } else { "were" },
            if pulled.len() == 1 { "it" } else { "them" },
        )));
    }
    let deleted = sqlx::query!(
        "DELETE FROM source_snapshots WHERE release_id = $1 AND id = $2",
        release_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    if deleted.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    tx.commit().await?;
    Ok(())
}

/// The newest snapshot of what the source says about `external_id` for the
/// Release, if it was ever fetched: what pulling fields reads.
pub async fn latest(
    db: &PgPool,
    release_id: i64,
    external_id: &ExternalId,
) -> sqlx::Result<Option<Snapshot>> {
    latest_keyed(
        db,
        release_id,
        external_id.source(),
        &external_id.to_string(),
    )
    .await
}

async fn latest_keyed(
    db: &PgPool,
    release_id: i64,
    source: Source,
    external_id: &str,
) -> sqlx::Result<Option<Snapshot>> {
    sqlx::query_as!(
        Snapshot,
        r#"
        SELECT id, source AS "source: Source", external_id, fetched_at, checked_at, payload
        FROM source_snapshots
        WHERE release_id = $1 AND source = $2 AND external_id = $3
        ORDER BY fetched_at DESC, id DESC
        LIMIT 1
        "#,
        release_id,
        source as Source,
        external_id,
    )
    .fetch_optional(db)
    .await
}

/// Whether `snapshot`, one of the Release's, is the newest of its source
/// and external ID.
pub async fn is_latest(
    db: impl PgExecutor<'_>,
    release_id: i64,
    snapshot: &Snapshot,
) -> sqlx::Result<bool> {
    let newest = sqlx::query_scalar!(
        r#"
        SELECT id FROM source_snapshots
        WHERE release_id = $1 AND source = $2 AND external_id = $3
        ORDER BY fetched_at DESC, id DESC
        LIMIT 1
        "#,
        release_id,
        snapshot.source as Source,
        snapshot.external_id,
    )
    .fetch_optional(db)
    .await?;
    Ok(newest == Some(snapshot.id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discogs_ids_have_one_spelling() {
        for input in ["7789130", "007789130", "+7789130", " 7789130\n"] {
            let id = ExternalId::parse(Source::Discogs, input).unwrap();
            assert_eq!(id, ExternalId::Discogs(7789130), "{input:?}");
            assert_eq!(id.to_string(), "7789130");
        }
        for input in [
            "",
            "0",
            "-1",
            "-0",
            "x",
            "7789130x",
            "1 2",
            "99999999999999999999",
        ] {
            assert!(
                ExternalId::parse(Source::Discogs, input).is_err(),
                "{input:?}"
            );
        }
    }

    #[test]
    fn musicbrainz_ids_have_one_spelling() {
        let canonical = "1d231286-61e1-45b4-8d83-a83638088cb4";
        for input in [
            canonical,
            "1D231286-61E1-45B4-8D83-A83638088CB4",
            "1d23128661e145b48d83a83638088cb4",
            "{1d231286-61e1-45b4-8d83-a83638088cb4}",
            "urn:uuid:1d231286-61e1-45b4-8d83-a83638088cb4",
            " 1d231286-61e1-45b4-8d83-a83638088cb4 ",
        ] {
            let id = ExternalId::parse(Source::MusicBrainz, input).unwrap();
            assert_eq!(id.source(), Source::MusicBrainz);
            assert_eq!(id.to_string(), canonical, "{input:?}");
        }
        for input in ["", "7789130", "1d231286-61e1-45b4-8d83"] {
            assert!(
                ExternalId::parse(Source::MusicBrainz, input).is_err(),
                "{input:?}"
            );
        }
    }
}
