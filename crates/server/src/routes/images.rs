//! Release images: `/api/releases/{id}/images` lists, uploads, changes,
//! reorders and deletes a Release's images,
//! `/api/releases/{id}/image-sources/{source}` lists and imports those its
//! Cover Art Archive and Discogs releases have, and Apple Music's albums
//! that may be it, and `/api/images/{sha256}`
//! serves the files and their thumbnails.

use crate::openapi::routes;
use axum::{
    Json,
    body::Body,
    extract::{DefaultBodyLimit, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    extract::{self, Field, Multipart, Path},
    images::{
        self, Image, ImageChange, ImageKind, ImageList, ImageOrder, ImageSource, NewImage,
        import::{ImportImages, ImportResult, SourceImageList},
        store::{self, THUMBNAIL_SIZES},
    },
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    let uploads = OpenApiRouter::new()
        .routes(routes!(list_images, upload_image))
        // The upload's own limit is the image size limit, checked as it is
        // read (`read_file`), which may be over axum's default of 2 MB.
        .layer(DefaultBodyLimit::disable());
    OpenApiRouter::new()
        .merge(uploads)
        .routes(routes!(reorder_images))
        .routes(routes!(change_image, delete_image))
        .routes(routes!(list_source_images, import_source_images))
        .routes(routes!(get_image_file))
        .routes(routes!(get_thumbnail))
}

/// List a Release's images
///
/// Its own (`medium_id` `null`) in order, then each Medium's, in Medium
/// order.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/images",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = OK, description = "The Release's images.", body = ImageList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn list_images(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<ImageList>), ApiError> {
    let mut conn = state.db.acquire().await?;
    let list = ImageList {
        order_revision: images::order_revision(&mut conn, id).await?,
        images: images::list(&mut conn, id).await?,
    };
    Ok((etag(list.order_revision), Json(list)))
}

/// An image to upload, as `multipart/form-data`.
#[derive(ToSchema)]
#[allow(dead_code)]
struct ImageUpload {
    /// The image: a JPEG, PNG, WebP or GIF, told by its bytes (its name and
    /// type don't matter), within the server's size limit.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
    kind: ImageKind,
    /// One of the Release's Media, or left out for the Release's own.
    medium_id: Option<i64>,
    comment: Option<String>,
}

/// Upload an image
///
/// It goes after the last of the Release's own images, or the Medium's. A
/// `front` becomes the Release's front, and the old front `other`. The
/// format is sniffed from the bytes, which must decode.
#[utoipa::path(
    post,
    path = "/api/releases/{id}/images",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    request_body(content = ImageUpload, content_type = "multipart/form-data"),
    responses(
        (status = CREATED, description = "The new image.", body = Image),
        (
            status = BAD_REQUEST,
            description = "A field is missing or invalid, the Medium isn't one of the Release's, \
                a front was given a Medium, or the image doesn't decode.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release has this image already, or as many images as it can.",
            body = ErrorBody,
        ),
        (
            status = PAYLOAD_TOO_LARGE,
            description = "The image is over the size limit, or too many pixels wide or tall.",
            body = ErrorBody,
        ),
        (
            status = UNSUPPORTED_MEDIA_TYPE,
            description = "It isn't a JPEG, PNG, WebP or GIF image.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The server has no data directory to keep images in.",
            body = ErrorBody,
        ),
    ),
)]
async fn upload_image(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<Image>), ApiError> {
    let bad = |message: String| ApiError::BadRequest(message);
    let mut file = None;
    let mut kind = None;
    let mut medium_id = None;
    let mut comment = None;
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => file = Some(read_file(field, state.images.max_bytes()).await?),
            "kind" => {
                let text = read_text(field).await?;
                kind = Some(
                    serde_json::from_value::<ImageKind>(serde_json::Value::String(text.clone()))
                        .map_err(|_| bad(format!("kind: {text:?} isn't a kind of image")))?,
                );
            }
            "medium_id" => {
                let text = read_text(field).await?;
                medium_id = match text.trim() {
                    "" => None,
                    text => Some(
                        text.parse::<i64>()
                            .map_err(|_| bad(format!("medium_id: {text:?} isn't an id")))?,
                    ),
                };
            }
            "comment" => comment = Some(read_text(field).await?),
            other => return Err(bad(format!("unknown field {other:?}"))),
        }
    }
    let file = file.ok_or_else(|| bad("the image's file is missing".into()))?;
    let kind = kind.ok_or_else(|| bad("kind is missing".into()))?;
    let prepared = state.images.prepare(file).await?;
    let new = NewImage {
        kind,
        medium_id,
        comment,
        source: ImageSource::Upload,
        source_id: None,
        source_url: None,
    };
    let added = images::add(&state.db, &state.images, id, &new, &prepared).await?;
    tracing::info!(
        release = id,
        image = added.value.id,
        user = user.id,
        "uploaded an image"
    );
    images::changed(&state, id, added.front);
    Ok((StatusCode::CREATED, Json(added.value)))
}

/// The file field's bytes, refused once they pass `max_bytes`.
pub(crate) async fn read_file(mut field: Field<'_>, max_bytes: u64) -> Result<Vec<u8>, ApiError> {
    let mut bytes = Vec::new();
    while let Some(chunk) = field.chunk().await? {
        if (bytes.len() + chunk.len()) as u64 > max_bytes {
            return Err(ApiError::TooLarge(format!(
                "the image is over the size limit of {max_bytes} bytes"
            )));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// A text field, at most a few kilobytes.
pub(crate) async fn read_text(field: Field<'_>) -> Result<String, ApiError> {
    let name = field.name().unwrap_or_default().to_owned();
    let bytes = read_file(field, 16 * 1024)
        .await
        .map_err(|error| match error {
            ApiError::TooLarge(_) => ApiError::BadRequest(format!("{name} is too long")),
            other => other,
        })?;
    String::from_utf8(bytes).map_err(|_| ApiError::BadRequest(format!("{name} isn't UTF-8")))
}

/// Reorder a Release's images
///
/// The Release's own images, or one Medium's: the body lists every one of
/// them in the new order. Send the `ETag` of the image list the reorder
/// started from as `If-Match`, and it is refused if anyone has reordered
/// them since, instead of putting back the order this one saw.
#[utoipa::path(
    put,
    path = "/api/releases/{id}/images/order",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `order_revision`) of the image list this reorder \
                started from. Without it, or with `*`, the images are reordered whatever their \
                order is now.",
            example = "\"3\"",
        ),
    ),
    request_body = ImageOrder,
    responses(
        (
            status = OK,
            description = "The Release's images, in their new order.",
            body = ImageList,
            headers(("ETag" = String, description = "The order's revision, `\"<order_revision>\"`.")),
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The images have been reordered since the revision `If-Match` names. \
                Fetch them again, and reorder those.",
            body = ErrorBody,
        ),
        (
            status = BAD_REQUEST,
            description = "The list isn't exactly the group's images, or the Medium isn't one \
                of the Release's.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn reorder_images(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(order): extract::Json<ImageOrder>,
) -> Result<(WithETag, Json<ImageList>), ApiError> {
    let allowed = if_match(&headers)?;
    images::reorder(&state.db, id, &order, Expected::from(&allowed)).await?;
    tracing::info!(release = id, user = user.id, "reordered images");
    images::changed(&state, id, None);
    let mut conn = state.db.acquire().await?;
    let list = ImageList {
        order_revision: images::order_revision(&mut conn, id).await?,
        images: images::list(&mut conn, id).await?,
    };
    Ok((etag(list.order_revision), Json(list)))
}

/// Change an image
///
/// Its kind, Medium or comment; a field left out stays as it is. `kind:
/// "front"` makes it the Release's front, and the old front `other`. Moved
/// to another Medium (or to the Release's own, with `medium_id: null`), it
/// goes after the last image there.
#[utoipa::path(
    patch,
    path = "/api/releases/{id}/images/{image_id}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("image_id" = i64, Path, description = "The image's id."),
    ),
    request_body = ImageChange,
    responses(
        (status = OK, description = "The image, changed.", body = Image),
        (
            status = BAD_REQUEST,
            description = "A field is invalid, the Medium isn't one of the Release's, or a front \
                was given a Medium.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Release has no such image.", body = ErrorBody),
    ),
)]
async fn change_image(
    user: User,
    State(state): State<AppState>,
    Path((id, image_id)): Path<(i64, i64)>,
    extract::Json(change): extract::Json<ImageChange>,
) -> Result<Json<Image>, ApiError> {
    let changed = images::change(&state.db, id, image_id, &change).await?;
    tracing::info!(
        release = id,
        image = image_id,
        user = user.id,
        "changed an image"
    );
    images::changed(&state, id, changed.front);
    Ok(Json(changed.value))
}

/// Delete an image
///
/// The images after it move up. Deleting the front leaves the Release
/// without one until another is made the front. The file goes once no
/// Release uses it.
#[utoipa::path(
    delete,
    path = "/api/releases/{id}/images/{image_id}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("image_id" = i64, Path, description = "The image's id."),
    ),
    responses(
        (status = NO_CONTENT, description = "The image is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Release has no such image.", body = ErrorBody),
    ),
)]
async fn delete_image(
    user: User,
    State(state): State<AppState>,
    Path((id, image_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    let deleted = images::delete(&state.db, id, image_id).await?;
    tracing::info!(
        release = id,
        image = image_id,
        user = user.id,
        "deleted an image"
    );
    images::changed(&state, id, deleted.front);
    images::collect_quietly(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// A source images are imported from.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ImportSource {
    /// The Cover Art Archive, for the Release's MusicBrainz release.
    CoverArtArchive,
    /// The Release's Discogs release, asked with the User's linked
    /// Collection's token.
    Discogs,
    /// Apple Music's albums with the Release's barcode, or found by its
    /// artist and title, for the User to pick (#436).
    AppleMusic,
}

impl From<ImportSource> for ImageSource {
    fn from(source: ImportSource) -> Self {
        match source {
            ImportSource::CoverArtArchive => Self::CoverArtArchive,
            ImportSource::Discogs => Self::Discogs,
            ImportSource::AppleMusic => Self::AppleMusic,
        }
    }
}

/// List a source's images of a Release
///
/// What the Cover Art Archive has for the Release's MusicBrainz release, or
/// Discogs for its Discogs release, each with the kind (and Medium) it would
/// become and whether the Release has it already. Asking Discogs keeps its
/// release as the Release's snapshot. Apple Music answers albums: those with
/// the Release's barcode, then those found by its artist and title, each
/// with its details (`album`), in a storefront (`storefront`, else the
/// Release's country's, else the server's default). Nothing is fetched
/// unless asked.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/image-sources/{source}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("source" = ImportSource, Path, description = "Where from."),
        SourceQuery,
    ),
    responses(
        (status = OK, description = "The source's images, in its order.", body = SourceImageList),
        (status = BAD_REQUEST, description = "The storefront isn't a country's two-letter code.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release isn't linked to the source, Discogs no longer has its \
                release, or no Collection is linked to Discogs.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed.", body = ErrorBody),
    ),
)]
async fn list_source_images(
    user: User,
    State(state): State<AppState>,
    Path((id, source)): Path<(i64, ImportSource)>,
    extract::Query(query): extract::Query<SourceQuery>,
) -> Result<Json<SourceImageList>, ApiError> {
    Ok(Json(
        images::import::list(
            &state,
            &user,
            id,
            source.into(),
            query.storefront.as_deref(),
        )
        .await?,
    ))
}

/// Where to look, for Apple Music.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct SourceQuery {
    /// Apple Music only: the storefront to search, a country's two-letter
    /// code such as `jp`. Left out, the Release's country's, else the
    /// server's default (`apple_music_country`).
    storefront: Option<String>,
}

/// Import a source's images into a Release
///
/// The chosen ones, or all, in the source's order, each after the last of
/// its group. Those the Release has already are skipped, and so are those
/// that fail to download or aren't images that can be kept; the rest are
/// added. The source's front becomes the Release's when it has none, or
/// with `set_front`. Apple Music's are picked albums (never `"all"`), each a
/// front, looked up again by id in `storefront` and downloaded at their
/// largest.
#[utoipa::path(
    post,
    path = "/api/releases/{id}/image-sources/{source}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("source" = ImportSource, Path, description = "Where from."),
    ),
    request_body = ImportImages,
    responses(
        (status = OK, description = "What was added, and what was skipped.", body = ImportResult),
        (
            status = BAD_REQUEST,
            description = "The selection names an image the source doesn't have.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release isn't linked to the source, Discogs no longer has its \
                release, or no Collection is linked to Discogs.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The server has no data directory to keep images in.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed.", body = ErrorBody),
    ),
)]
async fn import_source_images(
    user: User,
    State(state): State<AppState>,
    Path((id, source)): Path<(i64, ImportSource)>,
    extract::Json(request): extract::Json<ImportImages>,
) -> Result<Json<ImportResult>, ApiError> {
    if !state.images.is_available() {
        // Before asking the source anything.
        state.images.prepare(Vec::new()).await?;
    }
    let result = images::import::import(&state, &user, id, source.into(), &request).await?;
    tracing::info!(
        release = id,
        user = user.id,
        added = result.added.len(),
        skipped = result.skipped.len(),
        ?source,
        "imported images"
    );
    Ok(Json(result))
}

/// An image file's bytes.
#[derive(ToSchema)]
#[schema(value_type = String, format = Binary)]
#[allow(dead_code)]
struct ImageBytes(Vec<u8>);

/// Get an image file
///
/// As it came, with the type sniffed from it. The URL is named by the
/// file's hash, so it never changes: it may be cached for good
/// (`Cache-Control: immutable`).
#[utoipa::path(
    get,
    path = "/api/images/{sha256}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(("sha256" = String, Path, description = "The file's SHA-256, in lower-case hex.")),
    responses(
        (
            status = OK,
            description = "The file.",
            content(
                (ImageBytes = "image/jpeg"),
                (ImageBytes = "image/png"),
                (ImageBytes = "image/webp"),
                (ImageBytes = "image/gif"),
            ),
        ),
        (status = NOT_MODIFIED, description = "The client has it (`If-None-Match`)."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "No Release has such an image, nor any Copy the User may see such a photo.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_image_file(
    user: User,
    State(state): State<AppState>,
    Path(sha256): Path<String>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !store::is_sha256(&sha256) {
        return Err(ApiError::NotFound);
    }
    let mime_type = images::file(&state.db, &user, &sha256)
        .await?
        .ok_or(ApiError::NotFound)?;
    let path = state
        .images
        .original_path(&sha256)
        .ok_or(ApiError::NotFound)?;
    serve(&path, &mime_type, &format!("\"{sha256}\""), &headers).await
}

/// The size of a thumbnail.
#[derive(Debug, Deserialize, IntoParams)]
#[allow(dead_code)]
struct ThumbnailPath {
    /// The file's SHA-256, in lower-case hex.
    sha256: String,
    /// `256` or `512`: the square it fits in.
    size: u32,
}

/// Get an image's thumbnail
///
/// A JPEG fitting in a square of 256 or 512 pixels, keeping the image's
/// proportions and never larger than it. Cached for good, like the image.
#[utoipa::path(
    get,
    path = "/api/images/{sha256}/thumbnails/{size}",
    tag = "images",
    security(("session" = []), ("personal_token" = [])),
    params(ThumbnailPath),
    responses(
        (status = OK, description = "The thumbnail.", content((ImageBytes = "image/jpeg"))),
        (status = NOT_MODIFIED, description = "The client has it (`If-None-Match`)."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "No Release has such an image, nor any Copy the User may see such a photo, \
                or there is no thumbnail of that size.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_thumbnail(
    user: User,
    State(state): State<AppState>,
    Path((sha256, size)): Path<(String, u32)>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !store::is_sha256(&sha256) || !THUMBNAIL_SIZES.contains(&size) {
        return Err(ApiError::NotFound);
    }
    images::file(&state.db, &user, &sha256)
        .await?
        .ok_or(ApiError::NotFound)?;
    let path = state
        .images
        .thumbnail_path(&sha256, size)
        .ok_or(ApiError::NotFound)?;
    serve(
        &path,
        "image/jpeg",
        &format!("\"{sha256}.{size}\""),
        &headers,
    )
    .await
}

/// The file at `path`, cached for good: it is named by its hash.
async fn serve(
    path: &std::path::Path,
    mime_type: &str,
    etag: &str,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let cache = [
        (
            header::CACHE_CONTROL,
            // Private: only signed-in Users may see it.
            HeaderValue::from_static("private, max-age=31536000, immutable"),
        ),
        (
            header::ETAG,
            HeaderValue::from_str(etag).expect("hex is a valid header"),
        ),
    ];
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(',')
                .any(|tag| tag.trim() == etag || tag.trim() == "*")
        });
    if matches {
        return Ok((StatusCode::NOT_MODIFIED, cache).into_response());
    }
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::error!(path = %path.display(), "an image file is missing");
            return Err(ApiError::NotFound);
        }
        Err(error) => {
            return Err(ApiError::Internal(
                anyhow::Error::from(error).context("reading an image file"),
            ));
        }
    };
    Ok((
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_str(mime_type).expect("a MIME type is a valid header"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        cache,
        Body::from(bytes),
    )
        .into_response())
}
