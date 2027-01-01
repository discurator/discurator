//! Photos of one Copy (#85): damage, a signature, a sticker, proof of its
//! condition. They are the Copy's own list, apart from its Release's images
//! (`images.rs`), ordered 1 to n, each with an optional caption. A caption
//! says what the photo shows; there are no kinds.
//!
//! Their files are kept with the Release images', by the SHA-256 of their
//! bytes ([`crate::images::store::Store`]), with the same sniffing, decoding,
//! thumbnails and size limit. A photo and a Release image of the same bytes
//! share one file, and [`crate::images::collect`] deletes a file only once
//! neither uses it. A Copy has each photo once (`copy_images_file`, 409).
//!
//! Whoever may see the Copy's Collection sees its photos; adding, changing,
//! reordering and deleting them takes edit (`access.rs`). They aren't
//! pushed to Discogs, and Media libraries don't embed them. Deleting the
//! Copy deletes them (`ON DELETE CASCADE`), and the request then collects
//! the files nothing else uses. Every change publishes `copy_changed`, since
//! a Copy carries its `photo_count`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{
    access::{self, Access, Action},
    auth::User,
    error::ApiError,
    history,
    images::{
        self, Thumbnails, Uncommitted,
        store::{Prepared, Store},
    },
};

/// The most photos a Copy has.
pub const PHOTOS_MAX: i64 = 100;

/// The longest caption, in characters.
pub const CAPTION_MAX_CHARS: usize = 200;

/// One photo of a Copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CopyPhoto {
    pub id: i64,
    pub copy_id: i64,
    /// 1, 2, 3, … within the Copy.
    pub position: i32,
    /// What it shows, if anyone said.
    #[schema(example = "Crack in the jewel case's hinge")]
    pub caption: Option<String>,
    /// The SHA-256 of the file, in hex: what its URLs are named by.
    pub sha256: String,
    /// As sniffed from its bytes: `image/jpeg`, `image/png`, `image/webp` or
    /// `image/gif`.
    #[schema(example = "image/jpeg")]
    pub mime_type: String,
    /// In pixels, as shown.
    pub width: i32,
    pub height: i32,
    pub byte_size: i64,
    /// The file as it came. It never changes: the URL is named by its hash.
    pub url: String,
    pub thumbnails: Thumbnails,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

struct Row {
    id: i64,
    copy_id: i64,
    position: i32,
    caption: Option<String>,
    sha256: String,
    mime_type: String,
    width: i32,
    height: i32,
    byte_size: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<Row> for CopyPhoto {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            copy_id: row.copy_id,
            position: row.position,
            caption: row.caption,
            url: images::url(&row.sha256),
            thumbnails: images::thumbnails(&row.sha256),
            sha256: row.sha256,
            mime_type: row.mime_type,
            width: row.width,
            height: row.height,
            byte_size: row.byte_size,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

/// What a Copy was, for the `copy_changed` a change to its photos
/// publishes.
#[derive(Debug, Clone, Copy)]
pub struct Of {
    pub copy_id: i64,
    pub collection_id: i64,
    pub location_id: Option<i64>,
    pub release_id: i64,
}

/// The Copy `copy_id`, after checking `user` may do `action` to it:
/// `NotFound` when there is none or they may not see it, `Forbidden` when
/// they may only see it. With `lock`, its row is locked against other
/// changes to its photos until the transaction ends.
async fn require(
    db: &mut PgConnection,
    user: &User,
    copy_id: i64,
    action: Action,
    lock: bool,
) -> Result<Of, ApiError> {
    let row = if lock {
        sqlx::query!(
            r#"SELECT c.collection_id, c.location_id, c.release_id,
                      access_to_collection(c.collection_id, $2, $3) AS "access!: Access"
               FROM copies c WHERE c.id = $1 FOR NO KEY UPDATE"#,
            copy_id,
            user.id,
            user.is_admin,
        )
        .fetch_optional(&mut *db)
        .await?
        .map(|row| {
            (
                row.collection_id,
                row.location_id,
                row.release_id,
                row.access,
            )
        })
    } else {
        sqlx::query!(
            r#"SELECT c.collection_id, c.location_id, c.release_id,
                      access_to_collection(c.collection_id, $2, $3) AS "access!: Access"
               FROM copies c WHERE c.id = $1"#,
            copy_id,
            user.id,
            user.is_admin,
        )
        .fetch_optional(&mut *db)
        .await?
        .map(|row| {
            (
                row.collection_id,
                row.location_id,
                row.release_id,
                row.access,
            )
        })
    };
    let (collection_id, location_id, release_id, level) = row.ok_or(ApiError::NotFound)?;
    access::require(level, action)?;
    Ok(Of {
        copy_id,
        collection_id,
        location_id,
        release_id,
    })
}

async fn load(db: &mut PgConnection, copy_id: i64) -> sqlx::Result<Vec<CopyPhoto>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT i.id, i.copy_id, i.position, i.caption, i.sha256, f.mime_type, f.width, f.height,
               f.byte_size, i.created_at, i.updated_at
        FROM copy_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.copy_id = $1
        ORDER BY i.position
        "#,
        copy_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(CopyPhoto::from).collect())
}

async fn load_one(db: &mut PgConnection, copy_id: i64, id: i64) -> Result<CopyPhoto, ApiError> {
    sqlx::query_as!(
        Row,
        r#"
        SELECT i.id, i.copy_id, i.position, i.caption, i.sha256, f.mime_type, f.width, f.height,
               f.byte_size, i.created_at, i.updated_at
        FROM copy_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.copy_id = $1 AND i.id = $2
        "#,
        copy_id,
        id,
    )
    .fetch_optional(db)
    .await?
    .map(CopyPhoto::from)
    .ok_or(ApiError::NotFound)
}

/// The photos of every Copy of `copy_ids`, by Copy, each in order: for the
/// export.
pub async fn of_copies(db: &mut PgConnection, copy_ids: &[i64]) -> sqlx::Result<Vec<CopyPhoto>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT i.id, i.copy_id, i.position, i.caption, i.sha256, f.mime_type, f.width, f.height,
               f.byte_size, i.created_at, i.updated_at
        FROM copy_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.copy_id = ANY ($1)
        ORDER BY i.copy_id, i.position
        "#,
        copy_ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(CopyPhoto::from).collect())
}

/// The Copy `copy_id`'s photos, in order. `NotFound` when there is no such
/// Copy or `user` may not see it.
pub async fn list(db: &PgPool, user: &User, copy_id: i64) -> Result<Vec<CopyPhoto>, ApiError> {
    let mut conn = db.acquire().await?;
    require(&mut conn, user, copy_id, Action::View, false).await?;
    Ok(load(&mut conn, copy_id).await?)
}

/// A caption as kept: trimmed, `None` when empty. `BadRequest` past
/// [`CAPTION_MAX_CHARS`] or with control characters.
pub fn caption(caption: Option<&str>) -> Result<Option<String>, ApiError> {
    let Some(caption) = caption.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    if caption.chars().count() > CAPTION_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the caption is longer than {CAPTION_MAX_CHARS} characters"
        )));
    }
    if caption.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the caption has control characters".to_owned(),
        ));
    }
    Ok(Some(caption.to_owned()))
}

/// Add the photo `prepared` to the Copy `copy_id`, after its others.
/// `NotFound` or `Forbidden` as for [`list`] and edit; `Conflict` when the
/// Copy has it already, or [`PHOTOS_MAX`].
pub async fn add(
    db: &PgPool,
    store: &Store,
    user: &User,
    copy_id: i64,
    caption_text: Option<&str>,
    prepared: &Prepared,
) -> Result<(CopyPhoto, Of), ApiError> {
    let caption = caption(caption_text)?;
    let mut uncommitted = Uncommitted::new(db, store);
    match add_in(
        db,
        store,
        user,
        copy_id,
        caption,
        prepared,
        &mut uncommitted,
    )
    .await
    {
        Ok(added) => {
            uncommitted.committed();
            Ok(added)
        }
        Err(error) => {
            uncommitted.abandon().await;
            Err(error)
        }
    }
}

async fn add_in(
    db: &PgPool,
    store: &Store,
    user: &User,
    copy_id: i64,
    caption: Option<String>,
    prepared: &Prepared,
    uncommitted: &mut Uncommitted,
) -> Result<(CopyPhoto, Of), ApiError> {
    let mut tx = db.begin().await?;
    let of = require(&mut tx, user, copy_id, Action::Edit, true).await?;
    let existing = sqlx::query!(
        r#"SELECT count(*) AS "count!", min(id) FILTER (WHERE sha256 = $2) AS same_file,
                  coalesce(max(position), 0) AS "last!"
           FROM copy_images WHERE copy_id = $1"#,
        copy_id,
        prepared.sha256,
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(id) = existing.same_file {
        return Err(ApiError::Conflict(format!(
            "the Copy has this Photo already (Photo {id})"
        )));
    }
    if existing.count >= PHOTOS_MAX {
        return Err(ApiError::Conflict(format!(
            "the Copy has {PHOTOS_MAX} Photos, the most it can have"
        )));
    }
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[copy_id]).await?;
    images::lock_file(&mut tx, &prepared.sha256).await?;
    uncommitted.writing(&prepared.sha256);
    store.write(prepared).await?;
    images::keep_file(&mut tx, prepared).await?;
    let id = sqlx::query_scalar!(
        "INSERT INTO copy_images (copy_id, position, caption, sha256) VALUES ($1, $2, $3, $4)
         RETURNING id",
        copy_id,
        existing.last + 1,
        caption,
        prepared.sha256,
    )
    .fetch_one(&mut *tx)
    .await?;
    history.record(&mut tx).await?;
    let photo = load_one(&mut tx, copy_id, id).await?;
    tx.commit().await?;
    Ok((photo, of))
}

/// A change to a photo: its caption, `null` or empty to clear it.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyPhotoChange {
    #[schema(example = "Signed on the inlay")]
    pub caption: Option<String>,
}

/// Change the photo `id` of the Copy `copy_id`. `NotFound` when either
/// isn't there or `user` may not see it.
pub async fn change(
    db: &PgPool,
    user: &User,
    copy_id: i64,
    id: i64,
    change: &CopyPhotoChange,
) -> Result<(CopyPhoto, Of), ApiError> {
    let caption = caption(change.caption.as_deref())?;
    let mut tx = db.begin().await?;
    let of = require(&mut tx, user, copy_id, Action::Edit, true).await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[copy_id]).await?;
    let updated = sqlx::query!(
        "UPDATE copy_images SET caption = $3, updated_at = now() WHERE copy_id = $1 AND id = $2",
        copy_id,
        id,
        caption,
    )
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::NotFound);
    }
    history.record(&mut tx).await?;
    let photo = load_one(&mut tx, copy_id, id).await?;
    tx.commit().await?;
    Ok((photo, of))
}

/// A Copy's photos in a new order.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CopyPhotoOrder {
    /// Every photo of the Copy, each once, first to last.
    pub photo_ids: Vec<i64>,
}

/// Put the Copy `copy_id`'s photos in the order `order` gives.
/// `BadRequest` unless it names each of them exactly once.
pub async fn reorder(
    db: &PgPool,
    user: &User,
    copy_id: i64,
    order: &CopyPhotoOrder,
) -> Result<(Vec<CopyPhoto>, Of), ApiError> {
    let mut tx = db.begin().await?;
    let of = require(&mut tx, user, copy_id, Action::Edit, true).await?;
    let mut current: Vec<i64> =
        sqlx::query_scalar!("SELECT id FROM copy_images WHERE copy_id = $1", copy_id)
            .fetch_all(&mut *tx)
            .await?;
    let mut asked = order.photo_ids.clone();
    current.sort_unstable();
    asked.sort_unstable();
    if current != asked {
        return Err(ApiError::BadRequest(
            "the order must have every Photo of the Copy, each once".to_owned(),
        ));
    }
    sqlx::query!(
        r#"UPDATE copy_images i SET position = o.position::integer, updated_at = now()
           FROM unnest($2::bigint[]) WITH ORDINALITY AS o(id, position)
           WHERE i.copy_id = $1 AND i.id = o.id AND i.position <> o.position"#,
        copy_id,
        &order.photo_ids,
    )
    .execute(&mut *tx)
    .await?;
    let photos = load(&mut tx, copy_id).await?;
    tx.commit().await?;
    Ok((photos, of))
}

/// Delete the photo `id` of the Copy `copy_id`, closing the gap it leaves.
/// Its file stays until [`images::collect`] finds nothing uses it.
pub async fn delete(db: &PgPool, user: &User, copy_id: i64, id: i64) -> Result<Of, ApiError> {
    let mut tx = db.begin().await?;
    let of = require(&mut tx, user, copy_id, Action::Edit, true).await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Copy, &[copy_id]).await?;
    let position = sqlx::query_scalar!(
        "DELETE FROM copy_images WHERE copy_id = $1 AND id = $2 RETURNING position",
        copy_id,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    sqlx::query!(
        "UPDATE copy_images SET position = position - 1 WHERE copy_id = $1 AND position > $2",
        copy_id,
        position,
    )
    .execute(&mut *tx)
    .await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    Ok(of)
}
