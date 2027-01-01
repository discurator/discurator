//! `/api/locations`: the tree of Locations Copies are kept in, shared by
//! every Collection.
//!
//! A Copy's Location is a field of the Copy (`location_id`), set at
//! `/api/copies`. A Location's Copies are listed by
//! `GET /api/copies?location_id=`, which takes in the Locations under it.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    locations::{self, Location, LocationInput},
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_locations, create_location))
        .routes(routes!(get_location, replace_location, delete_location))
}

/// List every Location
///
/// The whole tree, flat, in outline order: each Location comes after its
/// parent, and siblings are by name, ignoring case. Each has its
/// `parent_id` and its `path` from the top. There are few, so the list
/// isn't paged.
#[utoipa::path(
    get,
    path = "/api/locations",
    tag = "locations",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every Location.", body = Vec<Location>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_locations(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<Location>>, ApiError> {
    Ok(Json(locations::tree(&state.db, &user).await?))
}

/// Create a Location
///
/// At the top, or inside the Location `parent_id`.
#[utoipa::path(
    post,
    path = "/api/locations",
    tag = "locations",
    security(("session" = []), ("personal_token" = [])),
    request_body = LocationInput,
    responses(
        (
            status = CREATED,
            description = "The new Location.",
            body = Location,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name or notes are invalid, or there is no such parent.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "A sibling has that name, ignoring case.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn create_location(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<LocationInput>,
) -> Result<(StatusCode, WithETag, Json<Location>), ApiError> {
    let location = locations::create(&state.db, &user, &input).await?;
    tracing::info!(location = location.id, user = user.id, "created a Location");
    state.events.publish(LiveEvent::LocationChanged {
        location_id: location.id,
    });
    Ok((StatusCode::CREATED, etag(location.revision), Json(location)))
}

/// Get a Location
#[utoipa::path(
    get,
    path = "/api/locations/{id}",
    tag = "locations",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Location's id.")),
    responses(
        (
            status = OK,
            description = "The Location.",
            body = Location,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Location.", body = ErrorBody),
    ),
)]
async fn get_location(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<Location>), ApiError> {
    let found = locations::get(&state.db, &user, id).await?;
    Ok((etag(found.revision), Json(found)))
}

/// Replace a Location
///
/// Everything about it becomes what the body says, so notes left out are
/// cleared and a `parent_id` left out puts it at the top. Another
/// `parent_id` moves it there, with everything under it. It can't move
/// inside itself or one of its sub-Locations.
///
/// Send the `ETag` of the Location the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/locations/{id}",
    tag = "locations",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Location's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Location this edit started \
                from. Without it, or with `*`, the Location is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = LocationInput,
    responses(
        (
            status = OK,
            description = "The Location, changed.",
            body = Location,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name or notes are invalid, or there is no such parent.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Location.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "A sibling has that name, ignoring case, or the parent is the \
                Location itself or one of its sub-Locations.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Location has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_location(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<LocationInput>,
) -> Result<(WithETag, Json<Location>), ApiError> {
    let allowed = if_match(&headers)?;
    let location =
        locations::replace(&state.db, &user, id, &input, Expected::from(&allowed)).await?;
    tracing::info!(location = id, user = user.id, "changed a Location");
    state
        .events
        .publish(LiveEvent::LocationChanged { location_id: id });
    Ok((etag(location.revision), Json(location)))
}

/// Delete a Location
///
/// Only an empty one: move or delete its sub-Locations and Copies first.
#[utoipa::path(
    delete,
    path = "/api/locations/{id}",
    tag = "locations",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Location's id.")),
    responses(
        (status = NO_CONTENT, description = "The Location is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Location.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Location holds sub-Locations or Copies.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn delete_location(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    locations::delete(&state.db, &user, id).await?;
    tracing::info!(location = id, user = user.id, "deleted a Location");
    state
        .events
        .publish(LiveEvent::LocationDeleted { location_id: id });
    Ok(StatusCode::NO_CONTENT)
}
