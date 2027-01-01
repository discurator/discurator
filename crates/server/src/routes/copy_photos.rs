//! `/api/copies/{id}/photos`: a Copy's own photos (#85). The rules are in
//! `copy_photos.rs`.

use crate::openapi::routes;
use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    copy_photos::{self, CopyPhoto, CopyPhotoChange, CopyPhotoOrder, Of},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Multipart, Path},
    routes::images::{read_file, read_text},
};

pub fn router() -> OpenApiRouter<AppState> {
    let uploads = OpenApiRouter::new()
        .routes(routes!(list_copy_photos, upload_copy_photo))
        // The image size limit applies as the file is read (`read_file`).
        .layer(DefaultBodyLimit::disable());
    OpenApiRouter::new()
        .merge(uploads)
        .routes(routes!(reorder_copy_photos))
        .routes(routes!(change_copy_photo, delete_copy_photo))
}

/// The Copy's photo count changed, or a photo did: whoever shows the Copy
/// refetches it, and its photos.
fn changed(state: &AppState, of: &Of) {
    state.events.publish(LiveEvent::CopyChanged {
        copy_id: of.copy_id,
        collection_id: of.collection_id,
        location_id: of.location_id,
        release_id: of.release_id,
    });
}

/// List a Copy's photos
///
/// Its own photos, first to last: not its Release's images.
#[utoipa::path(
    get,
    path = "/api/copies/{id}/photos",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    responses(
        (status = OK, description = "The Copy's photos, in order.", body = Vec<CopyPhoto>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
    ),
)]
async fn list_copy_photos(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<CopyPhoto>>, ApiError> {
    Ok(Json(copy_photos::list(&state.db, &user, id).await?))
}

/// A photo to upload, as `multipart/form-data`.
#[derive(ToSchema)]
#[allow(dead_code)]
struct CopyPhotoUpload {
    /// The photo: a JPEG, PNG, WebP or GIF, told by its bytes (its name and
    /// type don't matter), within the server's size limit.
    #[schema(value_type = String, format = Binary)]
    file: Vec<u8>,
    /// What it shows; at most 200 characters.
    caption: Option<String>,
}

/// Upload a photo of a Copy
///
/// It goes after the Copy's other photos. The format is sniffed from the
/// bytes, which must decode.
#[utoipa::path(
    post,
    path = "/api/copies/{id}/photos",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    request_body(content = CopyPhotoUpload, content_type = "multipart/form-data"),
    responses(
        (status = CREATED, description = "The new photo.", body = CopyPhoto),
        (
            status = BAD_REQUEST,
            description = "The file is missing, the caption is too long, or the image doesn't decode.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Copy's Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Copy has this photo already, or as many photos as it can.",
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
async fn upload_copy_photo(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<CopyPhoto>), ApiError> {
    let bad = |message: String| ApiError::BadRequest(message);
    let mut file = None;
    let mut caption = None;
    while let Some(field) = multipart.next_field().await? {
        let name = field.name().unwrap_or_default().to_owned();
        match name.as_str() {
            "file" => file = Some(read_file(field, state.images.max_bytes()).await?),
            "caption" => caption = Some(read_text(field).await?),
            other => return Err(bad(format!("unknown field {other:?}"))),
        }
    }
    let file = file.ok_or_else(|| bad("the Photo's file is missing".into()))?;
    let prepared = state.images.prepare(file).await?;
    let (photo, of) = copy_photos::add(
        &state.db,
        &state.images,
        &user,
        id,
        caption.as_deref(),
        &prepared,
    )
    .await?;
    tracing::info!(
        copy = id,
        photo = photo.id,
        user = user.id,
        "uploaded a photo of a Copy"
    );
    changed(&state, &of);
    Ok((StatusCode::CREATED, Json(photo)))
}

/// Reorder a Copy's photos
///
/// The body lists every one of its photos, first to last.
#[utoipa::path(
    put,
    path = "/api/copies/{id}/photos/order",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    request_body = CopyPhotoOrder,
    responses(
        (status = OK, description = "The Copy's photos, in their new order.", body = Vec<CopyPhoto>),
        (
            status = BAD_REQUEST,
            description = "The list doesn't name every photo of the Copy exactly once.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Copy's Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
    ),
)]
async fn reorder_copy_photos(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(order): extract::Json<CopyPhotoOrder>,
) -> Result<Json<Vec<CopyPhoto>>, ApiError> {
    let (photos, of) = copy_photos::reorder(&state.db, &user, id, &order).await?;
    changed(&state, &of);
    Ok(Json(photos))
}

/// Change a photo's caption
#[utoipa::path(
    patch,
    path = "/api/copies/{id}/photos/{photo_id}",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Copy's id."),
        ("photo_id" = i64, Path, description = "The photo's id."),
    ),
    request_body = CopyPhotoChange,
    responses(
        (status = OK, description = "The photo, changed.", body = CopyPhoto),
        (status = BAD_REQUEST, description = "The caption is too long.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Copy's Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "The Copy has no such photo.", body = ErrorBody),
    ),
)]
pub(crate) async fn change_copy_photo(
    user: User,
    State(state): State<AppState>,
    Path((id, photo_id)): Path<(i64, i64)>,
    extract::Json(change): extract::Json<CopyPhotoChange>,
) -> Result<Json<CopyPhoto>, ApiError> {
    let (photo, of) = copy_photos::change(&state.db, &user, id, photo_id, &change).await?;
    changed(&state, &of);
    Ok(Json(photo))
}

/// Delete a photo of a Copy
///
/// The photos after it move up. Its file goes once nothing else uses it.
#[utoipa::path(
    delete,
    path = "/api/copies/{id}/photos/{photo_id}",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Copy's id."),
        ("photo_id" = i64, Path, description = "The photo's id."),
    ),
    responses(
        (status = NO_CONTENT, description = "The photo is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Copy's Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "The Copy has no such photo.", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_copy_photo(
    user: User,
    State(state): State<AppState>,
    Path((id, photo_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    let of = copy_photos::delete(&state.db, &user, id, photo_id).await?;
    tracing::info!(
        copy = id,
        photo = photo_id,
        user = user.id,
        "deleted a photo of a Copy"
    );
    changed(&state, &of);
    crate::images::collect_quietly(&state).await;
    Ok(StatusCode::NO_CONTENT)
}
