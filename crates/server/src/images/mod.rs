//! Release images: scans and photos of a Release's packaging and of its
//! Media, uploaded or imported from the Cover Art Archive, Discogs or
//! Apple Music.
//!
//! # Ownership and order
//!
//! An image belongs to a Release, and optionally to one of its Media (a box
//! set's discs each have their own sleeve and label). Images are ordered
//! 1 to n within the Release's own and within each Medium's. Each has an
//! [`ImageKind`]. The `front` is the Release's front cover, the one cover
//! views show and Media libraries embed: a Release has at most one, never a
//! Medium's, and the database holds to both (`release_images_front`,
//! `release_images_front_of_release`). Making another image the front
//! makes the old one `other`. A Release whose front is deleted has none
//! until one is chosen.
//!
//! A Medium the Release drops (`PUT /api/releases/{id}`, a pull of the
//! tracklist) hands its images to the Release, after the Release's own
//! ([`detach_media`]), so nothing is lost with it.
//!
//! # Files
//!
//! Files are kept by [`store::Store`], by the SHA-256 of their bytes, with
//! two JPEG thumbnails each ([`store::THUMBNAIL_SIZES`]); `image_files`
//! holds what they are (MIME type, dimensions, size). Releases with the
//! same image share its file, and so do photos of Copies (`copy_photos.rs`,
//! #85), which keep theirs here too, and a Release has each image once
//! (`release_images_file`, a 409). Deleting an image, the Release, a
//! Copy's photo or the Copy leaves a file nothing uses, which [`collect`]
//! deletes with its row once neither a Release image nor a photo uses it.
//! Keeping and deleting a file both take its hash's advisory lock
//! ([`lock_file`]), so a file being added again can't be deleted under it.
//!
//! [`add`] writes the file inside the transaction that adds its row, so no
//! committed row is ever without its file. Should that transaction not
//! commit (a failed statement or commit, or the request given up on
//! half-way), the file is deleted again unless a row names it by then: it
//! is content-addressed and may be another Release's already, or another
//! add's of the same bytes, waiting on the lock. A crash in between leaves
//! the file; [`sweep`] sets those aside at startup.
//!
//! # The startup sweep
//!
//! A file no row names looks the same whether a crash left it or the
//! server is looking at the wrong database (a fresh one, another
//! instance's, or one not restored yet), and the files can't be made again
//! from the database. So [`sweep`] never deletes them outright. When more
//! than [`SWEEP_MAX`] have no row, more than interrupted adds leave, it
//! moves none and says so in the log. Otherwise it moves them to
//! `images/quarantine/<when>/`, from where a later start puts back any a
//! row names by then (the right database is back) and deletes the rest
//! after [`QUARANTINE_DAYS`].
//!
//! # The front-changed hook
//!
//! Everything that changes a Release's images ends in [`changed`], after
//! its transaction commits. It publishes `release_images_changed`, and,
//! when the front changed (a new front, another image made the front, the
//! front deleted or made another kind), `release_front_changed` with the
//! new front's id. Keeping files in step (#58) re-embeds the front in the
//! Release's Holdings from there: it is the one place the front changes,
//! and [`front`] says what it is now.

pub mod apple_music;
pub mod cover_art_archive;
pub mod import;
pub mod store;

use chrono::{DateTime, Utc};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{AppState, auth::User, error::ApiError, events::LiveEvent, revision::Expected};
use store::{Prepared, Store, THUMBNAIL_SIZES};

/// The most images a Release has, its Media's included.
pub const IMAGES_MAX: i64 = 300;

/// The longest comment, in characters.
pub const COMMENT_MAX_CHARS: usize = 500;

/// The advisory lock namespace image files are locked in ([`lock_file`]).
const FILE_LOCK: i32 = 7_331_036;

/// The most image files no row names that [`sweep`] sets aside at a start.
/// Each add in progress when the server stopped leaves at most one; more
/// than this means the database isn't the one the files belong to, and
/// they are left where they are.
pub const SWEEP_MAX: usize = 10;

/// How long [`sweep`] keeps the files it set aside, in days, for a row to
/// name them again, before deleting them.
pub const QUARANTINE_DAYS: i64 = 30;

/// What an image shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "image_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ImageKind {
    /// The Release's front cover, the one covers show and Media libraries
    /// embed. A Release has at most one, and a Medium none.
    Front,
    /// The back cover.
    Back,
    /// A disc's label side.
    Cd,
    /// The tray inlay (the card behind the disc tray).
    Inlay,
    /// The booklet, or a page of it.
    Booklet,
    Spine,
    Obi,
    /// A Medium's own sleeve, front side, as in a box set.
    SleeveFront,
    /// A Medium's own sleeve, back side.
    SleeveBack,
    Other,
}

/// Where an image came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "image_source", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ImageSource {
    /// Uploaded by a User.
    Upload,
    /// The Cover Art Archive, for the Release's MusicBrainz release.
    CoverArtArchive,
    /// The Release's Discogs release.
    Discogs,
    /// An album's artwork on Apple Music, picked by a User (#436).
    AppleMusic,
}

/// Where an image's thumbnails are: JPEGs fitting in a square of 256 and of
/// 512 pixels, keeping the image's proportions, never larger than the
/// image. Like the image's own URL, they never change: they are named by
/// its hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Thumbnails {
    /// Fits in 256 × 256.
    #[schema(
        example = "/api/images/5feceb66ffc86f38d952786c6d696c79c2dbc239dd4e91b46729d73a27fb57e9/thumbnails/256"
    )]
    pub small: String,
    /// Fits in 512 × 512.
    pub large: String,
}

/// One image of a Release, or of one of its Media.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Image {
    pub id: i64,
    pub release_id: i64,
    /// The Medium it belongs to; `null` for the Release's own packaging.
    pub medium_id: Option<i64>,
    pub kind: ImageKind,
    /// 1, 2, 3, … within the Release's own images, or within its Medium's.
    pub position: i32,
    pub comment: Option<String>,
    pub source: ImageSource,
    /// The source's id for it: the Cover Art Archive's image id, the file
    /// Discogs' image URL names, or Apple Music's album id. `null` for
    /// uploads.
    #[schema(example = "34513403509")]
    pub source_id: Option<String>,
    /// Where it was downloaded from. `null` for uploads.
    pub source_url: Option<String>,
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
    #[schema(
        example = "/api/images/5feceb66ffc86f38d952786c6d696c79c2dbc239dd4e91b46729d73a27fb57e9"
    )]
    pub url: String,
    pub thumbnails: Thumbnails,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// A Release's front image, as Release and Copy summaries carry it, so a
/// cover view needs nothing more per row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FrontImage {
    /// The image's id.
    pub id: i64,
    pub sha256: String,
    pub width: i32,
    pub height: i32,
    pub url: String,
    pub thumbnails: Thumbnails,
}

impl FrontImage {
    pub fn new(id: i64, sha256: String, width: i32, height: i32) -> Self {
        Self {
            id,
            url: url(&sha256),
            thumbnails: thumbnails(&sha256),
            sha256,
            width,
            height,
        }
    }
}

/// A Release's images: its own, in order, then each Medium's, in Medium
/// order.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImageList {
    pub images: Vec<Image>,
    /// The order's revision: it starts at 1 and goes up with every reorder.
    /// Their `ETag` is `"<order_revision>"`, and a reorder with `If-Match`
    /// is refused when the order has changed since (#283). Adding, moving
    /// or deleting an image changes which images there are, which a
    /// reorder must list exactly, so only a reorder counts.
    pub order_revision: i64,
}

/// The Release `release_id`'s image order revision ([`ImageList`]).
/// `NotFound` without the Release.
pub async fn order_revision(db: &mut PgConnection, release_id: i64) -> Result<i64, ApiError> {
    sqlx::query_scalar!(
        "SELECT image_order_revision FROM releases WHERE id = $1",
        release_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)
}

/// `/api/images/<sha256>`.
pub fn url(sha256: &str) -> String {
    format!("/api/images/{sha256}")
}

/// `/api/images/<sha256>/thumbnails/<size>`, for each size.
pub fn thumbnails(sha256: &str) -> Thumbnails {
    let [small, large] =
        THUMBNAIL_SIZES.map(|size| format!("/api/images/{sha256}/thumbnails/{size}"));
    Thumbnails { small, large }
}

// --- Downloading ---

/// An image downloaded from a source.
#[derive(Debug)]
pub struct Download {
    pub bytes: Vec<u8>,
    /// The URL asked for (before any redirects).
    pub url: String,
}

/// Why downloading an image failed.
#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("the image is over the size limit of {limit} bytes")]
    TooLarge { limit: u64 },
    #[error("the source is busy")]
    Busy,
    #[error("couldn't download the image: {0}")]
    Unreachable(#[source] reqwest::Error),
    #[error("the source answered {0}")]
    Status(StatusCode),
}

/// The body of `response`, refused once it passes `max_bytes`
/// ([`crate::capped`]).
pub async fn read_capped(
    response: reqwest::Response,
    url: &str,
    max_bytes: u64,
) -> Result<Download, DownloadError> {
    let bytes = crate::capped::read(response, max_bytes)
        .await
        .map_err(|error| match error {
            crate::capped::Error::TooLarge { limit } => DownloadError::TooLarge { limit },
            crate::capped::Error::Unreachable(error) => DownloadError::Unreachable(error),
        })?;
    Ok(Download {
        bytes,
        url: url.to_owned(),
    })
}

// --- Reading ---

struct ImageRow {
    id: i64,
    release_id: i64,
    medium_id: Option<i64>,
    kind: ImageKind,
    position: i32,
    comment: Option<String>,
    source: ImageSource,
    source_id: Option<String>,
    source_url: Option<String>,
    sha256: String,
    mime_type: String,
    width: i32,
    height: i32,
    byte_size: i64,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl From<ImageRow> for Image {
    fn from(row: ImageRow) -> Self {
        Self {
            id: row.id,
            release_id: row.release_id,
            medium_id: row.medium_id,
            kind: row.kind,
            position: row.position,
            comment: row.comment,
            source: row.source,
            source_id: row.source_id,
            source_url: row.source_url,
            url: url(&row.sha256),
            thumbnails: thumbnails(&row.sha256),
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

/// The Release's images, its own first, then each Medium's; `NotFound`
/// without the Release.
pub async fn list(db: &mut PgConnection, release_id: i64) -> Result<Vec<Image>, ApiError> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM releases WHERE id = $1) AS "exists!""#,
        release_id
    )
    .fetch_one(&mut *db)
    .await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    let rows = sqlx::query_as!(
        ImageRow,
        r#"
        SELECT i.id, i.release_id, i.medium_id, i.kind AS "kind: ImageKind", i.position,
               i.comment, i.source AS "source: ImageSource", i.source_id, i.source_url,
               i.sha256, f.mime_type, f.width, f.height, f.byte_size, i.created_at,
               i.updated_at
        FROM release_images i
        JOIN image_files f ON f.sha256 = i.sha256
        LEFT JOIN media m ON m.id = i.medium_id
        WHERE i.release_id = $1
        ORDER BY m.position NULLS FIRST, i.position
        "#,
        release_id,
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(rows.into_iter().map(Image::from).collect())
}

/// The image `id` of the Release `release_id`; `NotFound` when it isn't
/// one of its.
pub async fn get(db: &mut PgConnection, release_id: i64, id: i64) -> Result<Image, ApiError> {
    sqlx::query_as!(
        ImageRow,
        r#"
        SELECT i.id, i.release_id, i.medium_id, i.kind AS "kind: ImageKind", i.position,
               i.comment, i.source AS "source: ImageSource", i.source_id, i.source_url,
               i.sha256, f.mime_type, f.width, f.height, f.byte_size, i.created_at,
               i.updated_at
        FROM release_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.id = $1 AND i.release_id = $2
        "#,
        id,
        release_id,
    )
    .fetch_optional(db)
    .await?
    .map(Image::from)
    .ok_or(ApiError::NotFound)
}

/// A Release's front image file, as Media libraries embed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Front {
    pub image_id: i64,
    pub sha256: String,
    pub mime_type: String,
    pub width: i32,
    pub height: i32,
}

/// The Release's front, if it has one. [`Store::original_path`] says where
/// its file is.
pub async fn front(db: &mut PgConnection, release_id: i64) -> sqlx::Result<Option<Front>> {
    sqlx::query_as!(
        Front,
        r#"
        SELECT i.id AS image_id, i.sha256, f.mime_type, f.width, f.height
        FROM release_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.release_id = $1 AND i.kind = 'front'
        "#,
        release_id,
    )
    .fetch_optional(db)
    .await
}

/// The front images of the Releases `release_ids` that have one, by
/// Release, in one query.
pub async fn fronts(db: &mut PgConnection, release_ids: &[i64]) -> sqlx::Result<Vec<(i64, Front)>> {
    Ok(sqlx::query!(
        r#"
        SELECT i.release_id, i.id AS image_id, i.sha256, f.mime_type, f.width, f.height
        FROM release_images i JOIN image_files f ON f.sha256 = i.sha256
        WHERE i.release_id = ANY ($1) AND i.kind = 'front'
        "#,
        release_ids,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| {
        let front = Front {
            image_id: row.image_id,
            sha256: row.sha256,
            mime_type: row.mime_type,
            width: row.width,
            height: row.height,
        };
        (row.release_id, front)
    })
    .collect())
}

/// What the file `sha256` is, if `user` may see it: a Release image uses
/// it, or a photo of a Copy in a Collection they may see.
pub async fn file(db: &PgPool, user: &User, sha256: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT f.mime_type FROM image_files f
        WHERE f.sha256 = $1
          AND (EXISTS (SELECT 1 FROM release_images i WHERE i.sha256 = f.sha256)
               OR EXISTS (SELECT 1 FROM copy_images p JOIN copies c ON c.id = p.copy_id
                          WHERE p.sha256 = f.sha256
                            AND access_to_collection(c.collection_id, $2, $3) >= 'view'))
        "#,
        sha256,
        user.id,
        user.is_admin,
    )
    .fetch_optional(db)
    .await
}

/// Keep the row for the file `prepared` (written already, its lock held),
/// unless there is one: another image or photo may have the same bytes.
pub(crate) async fn keep_file(db: &mut PgConnection, prepared: &Prepared) -> sqlx::Result<()> {
    sqlx::query!(
        r#"
        INSERT INTO image_files (sha256, mime_type, width, height, byte_size)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (sha256) DO NOTHING
        "#,
        prepared.sha256,
        prepared.format.mime_type(),
        prepared.width as i32,
        prepared.height as i32,
        prepared.bytes.len() as i64,
    )
    .execute(db)
    .await?;
    Ok(())
}

// --- Writing ---

/// Lock the release row for a change to its images: one change at a time
/// per Release, so positions stay 1 to n and fronts one. `NO KEY` lets
/// Copies and snapshots go on referencing it meanwhile. `NotFound` without
/// it.
async fn lock_release(db: &mut PgConnection, release_id: i64) -> Result<(), ApiError> {
    sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = $1 FOR NO KEY UPDATE",
        release_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)
    .map(drop)
}

/// Take the advisory lock on the file `sha256` until the transaction ends:
/// keeping a file and deleting it ([`collect`]) both hold it.
pub async fn lock_file(db: &mut PgConnection, sha256: &str) -> sqlx::Result<()> {
    let key = u32::from_str_radix(&sha256[..8], 16).expect("a SHA-256 in hex") as i32;
    sqlx::query!("SELECT pg_advisory_xact_lock($1, $2)", FILE_LOCK, key)
        .execute(db)
        .await
        .map(drop)
}

/// Check that `medium_id` is one of the Release's Media and that a front
/// isn't given one.
async fn check_place(
    db: &mut PgConnection,
    release_id: i64,
    kind: ImageKind,
    medium_id: Option<i64>,
) -> Result<(), ApiError> {
    let Some(medium_id) = medium_id else {
        return Ok(());
    };
    if kind == ImageKind::Front {
        return Err(ApiError::BadRequest(
            "the front is the Release's own: it can't belong to a Medium (choose Sleeve front for \
             a Medium's sleeve)"
                .to_owned(),
        ));
    }
    let found = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM media WHERE id = $1 AND release_id = $2) AS "found!""#,
        medium_id,
        release_id,
    )
    .fetch_one(db)
    .await?;
    if found {
        Ok(())
    } else {
        Err(ApiError::BadRequest(format!(
            "the Release has no Medium with the id {medium_id}"
        )))
    }
}

/// A comment as kept: trimmed, NFC, `None` when blank.
pub fn comment(comment: Option<&str>) -> Result<Option<String>, ApiError> {
    use unicode_normalization::UnicodeNormalization;
    let Some(comment) = comment.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let comment: String = comment.nfc().collect();
    if comment.chars().count() > COMMENT_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "comment is longer than {COMMENT_MAX_CHARS} characters"
        )));
    }
    Ok(Some(comment))
}

/// Make the Release's front, if it has one, `other`. Whether it had one.
async fn demote_front(db: &mut PgConnection, release_id: i64) -> sqlx::Result<bool> {
    let demoted = sqlx::query!(
        "UPDATE release_images SET kind = 'other', updated_at = now() \
         WHERE release_id = $1 AND kind = 'front'",
        release_id,
    )
    .execute(db)
    .await?;
    Ok(demoted.rows_affected() > 0)
}

/// The position after the last of the Release's own images
/// (`medium_id` `None`) or of a Medium's.
async fn next_position(
    db: &mut PgConnection,
    release_id: i64,
    medium_id: Option<i64>,
) -> sqlx::Result<i32> {
    sqlx::query_scalar!(
        r#"
        SELECT coalesce(max(position), 0) + 1 AS "next!" FROM release_images
        WHERE release_id = $1 AND medium_id IS NOT DISTINCT FROM $2
        "#,
        release_id,
        medium_id,
    )
    .fetch_one(db)
    .await
}

/// Close the gap an image leaves at `position` among its group's.
async fn close_gap(
    db: &mut PgConnection,
    release_id: i64,
    medium_id: Option<i64>,
    position: i32,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE release_images SET position = position - 1 \
         WHERE release_id = $1 AND medium_id IS NOT DISTINCT FROM $2 AND position > $3",
        release_id,
        medium_id,
        position,
    )
    .execute(db)
    .await
    .map(drop)
}

/// An image to add, besides its file.
#[derive(Debug, Clone)]
pub struct NewImage {
    pub kind: ImageKind,
    pub medium_id: Option<i64>,
    /// As given; [`add`] trims it.
    pub comment: Option<String>,
    pub source: ImageSource,
    pub source_id: Option<String>,
    pub source_url: Option<String>,
}

/// What a change did, for [`changed`].
#[derive(Debug)]
pub struct Changed<T> {
    pub value: T,
    /// When the front changed, the id of the front now, if any.
    pub front: Option<Option<i64>>,
}

/// The id of the Release's front, if it has one.
async fn front_id(db: &mut PgConnection, release_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM release_images WHERE release_id = $1 AND kind = 'front'",
        release_id
    )
    .fetch_optional(db)
    .await
}

/// [`front_id`] when `front_changed`, for [`Changed::front`].
async fn front_if(
    db: &mut PgConnection,
    release_id: i64,
    front_changed: bool,
) -> sqlx::Result<Option<Option<i64>>> {
    Ok(match front_changed {
        true => Some(front_id(db, release_id).await?),
        false => None,
    })
}

/// Add `prepared` as an image of the Release, after the last of its group,
/// writing its file unless it is kept already. A `front` makes the
/// Release's front `other`. `NotFound` without the Release; `BadRequest`
/// for a Medium that isn't one of its, or a front given one; `Conflict`
/// when the Release has the image already (by its bytes, or by its source's
/// id), or has [`IMAGES_MAX`].
pub async fn add(
    db: &PgPool,
    store: &Store,
    release_id: i64,
    new: &NewImage,
    prepared: &Prepared,
) -> Result<Changed<Image>, ApiError> {
    let mut uncommitted = Uncommitted::new(db, store);
    match add_in(db, store, release_id, new, prepared, &mut uncommitted).await {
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

/// [`add`]'s transaction, arming `uncommitted` before it writes the file.
async fn add_in(
    db: &PgPool,
    store: &Store,
    release_id: i64,
    new: &NewImage,
    prepared: &Prepared,
    uncommitted: &mut Uncommitted,
) -> Result<Changed<Image>, ApiError> {
    let comment = comment(new.comment.as_deref())?;
    let mut tx = db.begin().await?;
    lock_release(&mut tx, release_id).await?;
    check_place(&mut tx, release_id, new.kind, new.medium_id).await?;
    let existing = sqlx::query!(
        r#"
        SELECT count(*) AS "count!",
               min(id) FILTER (WHERE sha256 = $2) AS same_file,
               min(id) FILTER (WHERE source = $3 AND source_id = $4) AS same_source
        FROM release_images WHERE release_id = $1
        "#,
        release_id,
        prepared.sha256,
        new.source as ImageSource,
        new.source_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(id) = existing.same_file {
        return Err(ApiError::Conflict(format!(
            "the Release has this image already (image {id})"
        )));
    }
    if let Some(id) = existing.same_source {
        return Err(ApiError::Conflict(format!(
            "the Release has this image of the source already (image {id})"
        )));
    }
    if existing.count >= IMAGES_MAX {
        return Err(ApiError::Conflict(format!(
            "the Release has {IMAGES_MAX} images, the most it can have"
        )));
    }
    let front_changed = new.kind == ImageKind::Front;
    if front_changed {
        demote_front(&mut tx, release_id).await?;
    }
    let position = next_position(&mut tx, release_id, new.medium_id).await?;

    lock_file(&mut tx, &prepared.sha256).await?;
    uncommitted.writing(&prepared.sha256);
    store.write(prepared).await?;
    keep_file(&mut tx, prepared).await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO release_images
            (release_id, medium_id, kind, position, comment, source, source_id, source_url, sha256)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        RETURNING id
        "#,
        release_id,
        new.medium_id,
        new.kind as ImageKind,
        position,
        comment,
        new.source as ImageSource,
        new.source_id,
        new.source_url,
        prepared.sha256,
    )
    .fetch_one(&mut *tx)
    .await?;
    let image = get(&mut tx, release_id, id).await?;
    let front = front_if(&mut tx, release_id, front_changed).await?;
    tx.commit().await?;
    Ok(Changed {
        value: image,
        front,
    })
}

/// The file of an image [`add`] is adding, from just before it is written
/// until its row is committed. A file is written inside the transaction
/// that adds its row, so that it is never missing for a row anyone can
/// see; should that transaction not commit, the file is deleted again,
/// unless a row names it by then ([`remove_if_unnamed`]). [`abandon`]
/// does that when the add fails; dropping it armed, as when the request
/// is given up on half-way and the add's future with it, does it in a task
/// of its own.
///
/// [`abandon`]: Self::abandon
pub(crate) struct Uncommitted {
    db: PgPool,
    store: Store,
    sha256: Option<String>,
}

impl Uncommitted {
    pub(crate) fn new(db: &PgPool, store: &Store) -> Self {
        Self {
            db: db.clone(),
            store: store.clone(),
            sha256: None,
        }
    }

    /// The file `sha256` is about to be written.
    pub(crate) fn writing(&mut self, sha256: &str) {
        self.sha256 = Some(sha256.to_owned());
    }

    /// Its row is committed: the file stays.
    pub(crate) fn committed(mut self) {
        self.sha256 = None;
    }

    /// The add failed: delete the file now, unless something else uses it.
    pub(crate) async fn abandon(mut self) {
        if let Some(sha256) = self.sha256.take() {
            remove_abandoned(&self.db, &self.store, &sha256).await;
        }
    }
}

impl Drop for Uncommitted {
    fn drop(&mut self) {
        let Some(sha256) = self.sha256.take() else {
            return;
        };
        let (db, store) = (self.db.clone(), self.store.clone());
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move { remove_abandoned(&db, &store, &sha256).await });
            }
            Err(_) => {
                tracing::warn!(
                    sha256,
                    "an image add was given up on outside a runtime, so its file may be left until the next start"
                );
            }
        }
    }
}

/// [`remove_if_unnamed`] for a file an add gave up on, logging rather than
/// failing: the next start's [`sweep`] tries again.
async fn remove_abandoned(db: &PgPool, store: &Store, sha256: &str) {
    match remove_if_unnamed(db, store, sha256).await {
        Ok(true) => tracing::debug!(
            sha256,
            "deleted the file of an image add that didn't commit"
        ),
        Ok(false) => {}
        Err(error) => tracing::warn!(
            sha256,
            error = format!("{error:#}"),
            "couldn't delete the file of an image add that didn't commit"
        ),
    }
}

/// Delete the file `sha256` and its thumbnails if no `image_files` row
/// names it, checked with its lock held ([`lock_file`]): an add of the same
/// bytes either committed its row before (and the file stays) or waits for
/// the lock and writes the file again after. Returns whether it deleted.
async fn remove_if_unnamed(db: &PgPool, store: &Store, sha256: &str) -> anyhow::Result<bool> {
    let mut tx = db.begin().await?;
    lock_file(&mut tx, sha256).await?;
    let named = is_named(&mut tx, sha256).await?;
    if !named {
        store.remove(sha256).await?;
    }
    tx.commit().await?;
    Ok(!named)
}

/// Whether an `image_files` row names the file `sha256`.
async fn is_named(db: &mut PgConnection, sha256: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM image_files WHERE sha256 = $1) AS "named!""#,
        sha256,
    )
    .fetch_one(db)
    .await
}

/// A change to an image: a field left out stays as it is.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageChange {
    /// `front` makes it the Release's front, and the old front `other`.
    pub kind: Option<ImageKind>,
    /// Another of the Release's Media, or `null` for the Release's own: it
    /// goes after the last image there.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<i64>)]
    pub medium_id: Option<Option<i64>>,
    /// `null` clears it.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<String>)]
    pub comment: Option<Option<String>>,
}

/// Change the image `id`'s kind, Medium or comment. `NotFound` when it
/// isn't one of the Release's; `BadRequest` as for [`add`].
pub async fn change(
    db: &PgPool,
    release_id: i64,
    id: i64,
    change: &ImageChange,
) -> Result<Changed<Image>, ApiError> {
    let mut tx = db.begin().await?;
    lock_release(&mut tx, release_id).await?;
    let current = sqlx::query!(
        r#"
        SELECT kind AS "kind: ImageKind", medium_id, position, comment
        FROM release_images WHERE id = $1 AND release_id = $2
        "#,
        id,
        release_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let kind = change.kind.unwrap_or(current.kind);
    let medium_id = change.medium_id.unwrap_or(current.medium_id);
    let comment = match &change.comment {
        Some(given) => comment(given.as_deref())?,
        None => current.comment,
    };
    check_place(&mut tx, release_id, kind, medium_id).await?;
    let becomes_front = kind == ImageKind::Front && current.kind != ImageKind::Front;
    let front_changed = becomes_front || (current.kind == ImageKind::Front && kind != current.kind);
    if becomes_front {
        demote_front(&mut tx, release_id).await?;
    }
    let position = if medium_id == current.medium_id {
        current.position
    } else {
        close_gap(&mut tx, release_id, current.medium_id, current.position).await?;
        next_position(&mut tx, release_id, medium_id).await?
    };
    sqlx::query!(
        r#"
        UPDATE release_images
        SET kind = $2, medium_id = $3, position = $4, comment = $5, updated_at = now()
        WHERE id = $1
        "#,
        id,
        kind as ImageKind,
        medium_id,
        position,
        comment,
    )
    .execute(&mut *tx)
    .await?;
    let image = get(&mut tx, release_id, id).await?;
    let front = front_if(&mut tx, release_id, front_changed).await?;
    tx.commit().await?;
    Ok(Changed {
        value: image,
        front,
    })
}

/// A new order for the Release's own images, or one Medium's.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImageOrder {
    /// Whose images: a Medium's, or `null` (or left out) for the Release's
    /// own.
    #[serde(default)]
    pub medium_id: Option<i64>,
    /// Every one of their ids, once, in the new order.
    pub image_ids: Vec<i64>,
}

/// Put the Release's own images, or a Medium's, in the order `order` lists
/// them, which must be all of them. `NotFound` without the Release;
/// `BadRequest` when the list isn't exactly the group's;
/// `PreconditionFailed` when the order has changed since a revision
/// `expected` allows.
pub async fn reorder(
    db: &PgPool,
    release_id: i64,
    order: &ImageOrder,
    expected: Expected<'_>,
) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    lock_release(&mut tx, release_id).await?;
    expected.check("image order", order_revision(&mut tx, release_id).await?)?;
    check_place(&mut tx, release_id, ImageKind::Other, order.medium_id).await?;
    let mut current = sqlx::query_scalar!(
        "SELECT id FROM release_images WHERE release_id = $1 AND medium_id IS NOT DISTINCT FROM $2",
        release_id,
        order.medium_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut given = order.image_ids.clone();
    current.sort_unstable();
    given.sort_unstable();
    if current != given {
        return Err(ApiError::BadRequest(format!(
            "the order must have each of the {} {} once",
            current.len(),
            match order.medium_id {
                Some(_) => "images of the Medium",
                None => "Release's own images",
            }
        )));
    }
    sqlx::query!(
        r#"
        UPDATE release_images i SET position = o.position::integer, updated_at = now()
        FROM unnest($1::bigint[]) WITH ORDINALITY AS o (id, position)
        WHERE i.id = o.id AND i.position <> o.position
        "#,
        &order.image_ids,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE releases SET image_order_revision = image_order_revision + 1 WHERE id = $1",
        release_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// Delete the image `id` of the Release, closing the gap it leaves.
/// `NotFound` when it isn't one of the Release's. Its file stays until
/// [`collect`].
pub async fn delete(db: &PgPool, release_id: i64, id: i64) -> Result<Changed<()>, ApiError> {
    let mut tx = db.begin().await?;
    lock_release(&mut tx, release_id).await?;
    let deleted = sqlx::query!(
        r#"
        DELETE FROM release_images WHERE id = $1 AND release_id = $2
        RETURNING kind AS "kind: ImageKind", medium_id, position
        "#,
        id,
        release_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    close_gap(&mut tx, release_id, deleted.medium_id, deleted.position).await?;
    tx.commit().await?;
    Ok(Changed {
        value: (),
        front: (deleted.kind == ImageKind::Front).then_some(None),
    })
}

/// Hand the images of the Media `medium_ids`, which the Release is about to
/// drop, to the Release: after its own, a Medium's at a time in Medium
/// order. Called by `releases::replace` in its transaction, with the
/// Release locked.
pub async fn detach_media(
    db: &mut PgConnection,
    release_id: i64,
    medium_ids: &[i64],
) -> sqlx::Result<()> {
    if medium_ids.is_empty() {
        return Ok(());
    }
    sqlx::query!(
        r#"
        WITH top AS (
            SELECT coalesce(max(position), 0) AS position FROM release_images
            WHERE release_id = $1 AND medium_id IS NULL
        ), moving AS (
            SELECT i.id, row_number() OVER (ORDER BY m.position, i.position) AS n
            FROM release_images i JOIN media m ON m.id = i.medium_id
            WHERE i.release_id = $1 AND i.medium_id = ANY ($2)
        )
        UPDATE release_images i
        SET medium_id = NULL, position = top.position + moving.n::integer, updated_at = now()
        FROM moving, top
        WHERE i.id = moving.id
        "#,
        release_id,
        medium_ids,
    )
    .execute(db)
    .await
    .map(drop)
}

/// Delete the files no Release image uses any more, with their rows: after
/// deleting an image or a Release. Each is checked again with its lock
/// held, so a file being added again at the same moment is kept. Returns
/// how many were deleted. A file that can't be deleted is logged and kept
/// with its row, for the next time.
pub async fn collect(db: &PgPool, store: &Store) -> sqlx::Result<usize> {
    let unused = sqlx::query_scalar!(
        "SELECT sha256 FROM image_files f \
         WHERE NOT EXISTS (SELECT 1 FROM release_images i WHERE i.sha256 = f.sha256) \
           AND NOT EXISTS (SELECT 1 FROM copy_images p WHERE p.sha256 = f.sha256)"
    )
    .fetch_all(db)
    .await?;
    let mut deleted = 0;
    for sha256 in unused {
        let mut tx = db.begin().await?;
        lock_file(&mut tx, &sha256).await?;
        let gone = sqlx::query_scalar!(
            "DELETE FROM image_files f WHERE sha256 = $1 \
             AND NOT EXISTS (SELECT 1 FROM release_images i WHERE i.sha256 = f.sha256) \
             AND NOT EXISTS (SELECT 1 FROM copy_images p WHERE p.sha256 = f.sha256) \
             RETURNING sha256",
            sha256,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if gone.is_none() {
            continue;
        }
        // The file goes before the row is committed: should the commit
        // fail, the row is left without a file and nothing using it, which
        // is harmless (adding the image again writes the file).
        if let Err(error) = store.remove(&sha256).await {
            tracing::warn!(sha256, error = %error, "couldn't delete an image file nothing uses");
            continue;
        }
        tx.commit().await?;
        deleted += 1;
    }
    if deleted > 0 {
        tracing::debug!(files = deleted, "deleted image files nothing uses");
    }
    Ok(deleted)
}

/// What [`sweep`] did, by image (a file and its thumbnails).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Swept {
    /// Put back from quarantine, since a row names them again.
    pub restored: usize,
    /// Deleted from quarantine, [`QUARANTINE_DAYS`] after they were set
    /// aside.
    pub expired: usize,
    /// Set aside in quarantine, since no row names them.
    pub quarantined: usize,
    /// When more than [`SWEEP_MAX`] files have no row, how many: none of
    /// them were moved.
    pub refused: Option<usize>,
    /// How many images there are files of in place, after the sweep.
    pub kept: usize,
}

/// [`sweep_at`] now: the server runs it at startup.
pub async fn sweep(db: &PgPool, store: &Store) -> anyhow::Result<Swept> {
    sweep_at(db, store, Utc::now()).await
}

/// Sweep the files under `images/` as if at `now`. First, put back from
/// quarantine the files a row names again, and delete those set aside
/// [`QUARANTINE_DAYS`] before `now`. Then set aside the files no
/// `image_files` row names, with their thumbnails, unless there are more
/// than [`SWEEP_MAX`] of them: only a crash (or a database that isn't
/// these files') between [`add`] writing a file and committing its row
/// leaves one, since a failed or abandoned add deletes its own. Each file
/// is checked again with its lock held, so this is safe beside adds.
pub async fn sweep_at(db: &PgPool, store: &Store, now: DateTime<Utc>) -> anyhow::Result<Swept> {
    let mut swept = Swept::default();

    let quarantined = store.quarantined().await?;
    if !quarantined.is_empty() {
        let mut hashes: Vec<String> = quarantined.iter().map(|q| q.sha256.clone()).collect();
        hashes.sort();
        hashes.dedup();
        let unnamed = unnamed(db, &hashes).await?;
        for q in quarantined.iter().filter(|q| !unnamed.contains(&q.sha256)) {
            let mut tx = db.begin().await?;
            lock_file(&mut tx, &q.sha256).await?;
            if is_named(&mut tx, &q.sha256).await? {
                store.unquarantine(q).await?;
                swept.restored += 1;
            }
            tx.commit().await?;
        }
    }
    swept.expired = store
        .expire_quarantine(now - chrono::Duration::days(QUARANTINE_DAYS))
        .await?;

    let on_disk = store.hashes().await?;
    swept.kept = on_disk.len();
    if on_disk.is_empty() {
        return Ok(swept);
    }
    let unnamed = unnamed(db, &on_disk).await?;
    if unnamed.len() > SWEEP_MAX {
        swept.refused = Some(unnamed.len());
        return Ok(swept);
    }
    for sha256 in unnamed {
        let mut tx = db.begin().await?;
        lock_file(&mut tx, &sha256).await?;
        if !is_named(&mut tx, &sha256).await? {
            store.quarantine(&sha256, now).await?;
            swept.quarantined += 1;
            swept.kept -= 1;
        }
        tx.commit().await?;
    }
    Ok(swept)
}

/// Those of `hashes` no `image_files` row names.
async fn unnamed(db: &PgPool, hashes: &[String]) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT d.sha256 AS "sha256!" FROM unnest($1::text[]) AS d (sha256)
        WHERE NOT EXISTS (SELECT 1 FROM image_files f WHERE f.sha256 = d.sha256)
        "#,
        hashes,
    )
    .fetch_all(db)
    .await
}

/// [`collect`], logging rather than failing: the request that left the
/// files unused has succeeded, and the next collection tries again.
pub async fn collect_quietly(state: &AppState) {
    if let Err(error) = collect(&state.db, &state.images).await {
        tracing::warn!(error = %error, "couldn't delete unused image files");
    }
}

/// The Release's images changed (its transaction committed): publish
/// `release_images_changed`, and when the front changed (`front` is
/// [`Changed::front`]), `release_front_changed` with the front it has now.
/// This is the hook #58 (keeping files in step) re-embeds covers from.
pub fn changed(state: &AppState, release_id: i64, front: Option<Option<i64>>) {
    state
        .events
        .publish(LiveEvent::ReleaseImagesChanged { release_id });
    if let Some(image_id) = front {
        state.events.publish(LiveEvent::ReleaseFrontChanged {
            release_id,
            image_id,
        });
        // A new front goes into the Release's files; without one they
        // keep theirs.
        if image_id.is_some() {
            crate::holdings::covers::refresh_release(state, release_id);
        }
    }
}
