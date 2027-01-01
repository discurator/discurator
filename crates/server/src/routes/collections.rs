//! `/api/collections`: the Collections Users own.
//!
//! The Copies in a Collection are listed by
//! `GET /api/copies?collection_id=` and edited at `/api/copies`.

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
    collections::{self, Collection, CollectionInput, CollectionSharing, CollectionSharingInput},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    history,
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_collections, create_collection))
        .routes(routes!(
            get_collection,
            replace_collection,
            delete_collection
        ))
        .routes(routes!(get_collection_sharing, replace_collection_sharing))
}

/// List Collections
///
/// Every Collection, whoever owns it, by name and then by owner's name.
/// There are few, so the list isn't paged.
#[utoipa::path(
    get,
    path = "/api/collections",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every Collection the signed-in User may see.", body = Vec<Collection>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_collections(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<Collection>>, ApiError> {
    Ok(Json(collections::list(&state.db, &user).await?))
}

/// Create a Collection
///
/// Owned by the signed-in User unless the body names another owner.
#[utoipa::path(
    post,
    path = "/api/collections",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    request_body = CollectionInput,
    responses(
        (
            status = CREATED,
            description = "The new Collection.",
            body = Collection,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name is empty or too long, or there is no such owner.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The owner already has a Collection by that name, or the default \
                           library follows another.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn create_collection(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<CollectionInput>,
) -> Result<(StatusCode, WithETag, Json<Collection>), ApiError> {
    let collection = collections::create(&state.db, &user, &input).await?;
    tracing::info!(
        collection = collection.id,
        user = user.id,
        "created a Collection"
    );
    // Before publishing, so its events go to whoever may see it.
    state.events.sharing().refresh(&state.db).await;
    state.events.publish(LiveEvent::CollectionChanged {
        collection_id: collection.id,
    });
    Ok((
        StatusCode::CREATED,
        etag(collection.revision),
        Json(collection),
    ))
}

/// Get a Collection
#[utoipa::path(
    get,
    path = "/api/collections/{id}",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (
            status = OK,
            description = "The Collection.",
            body = Collection,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn get_collection(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<Collection>), ApiError> {
    let found = collections::get(&state.db, &user, id).await?;
    Ok((etag(found.revision), Json(found)))
}

/// Replace a Collection
///
/// Rename it, or give it to another owner. Without `owner_id`, its owner
/// stays.
///
/// Send the `ETag` of the Collection the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/collections/{id}",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Collection's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Collection this edit started \
                from. Without it, or with `*`, the Collection is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = CollectionInput,
    responses(
        (
            status = OK,
            description = "The Collection, changed.",
            body = Collection,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name is empty or too long, or there is no such owner.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Collection but not change it, or, \
                giving it to another owner, isn't its owner or an Administrator.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The owner already has a Collection by that name, or the default \
                           library follows another.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Collection has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_collection(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<CollectionInput>,
) -> Result<(WithETag, Json<Collection>), ApiError> {
    let allowed = if_match(&headers)?;
    let before = state.events.sharing().get(id);
    let collection =
        collections::replace(&state.db, &user, id, &input, Expected::from(&allowed)).await?;
    tracing::info!(collection = id, user = user.id, "changed a Collection");
    // Its owner may have changed, and with it who may see it.
    state.events.sharing().refresh(&state.db).await;
    state
        .events
        .publish_shared(before, LiveEvent::CollectionChanged { collection_id: id });
    Ok((etag(collection.revision), Json(collection)))
}

/// Delete a Collection
///
/// Only an empty one: move or delete its Copies first.
#[utoipa::path(
    delete,
    path = "/api/collections/{id}",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = NO_CONTENT, description = "The Collection is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection holds Copies.", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_collection(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    collections::delete(&state.db, &user, id).await?;
    tracing::info!(collection = id, user = user.id, "deleted a Collection");
    // To whoever could see it, then forgotten.
    state
        .events
        .publish(LiveEvent::CollectionDeleted { collection_id: id });
    state.events.sharing().refresh(&state.db).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Get who may see a Collection
///
/// Its household level, what every signed-in User may do with it, and the
/// Users and User groups granted more. For its owner and Administrators.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/sharing",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (
            status = OK,
            description = "Who may see or change the Collection.",
            body = CollectionSharing,
            headers(("ETag" = String, description = "The Collection's `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User isn't the Collection's owner or an Administrator.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn get_collection_sharing(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<CollectionSharing>), ApiError> {
    let sharing = collections::sharing(&state.db, &user, id).await?;
    Ok((etag(sharing.revision), Json(sharing)))
}

/// Change who may see a Collection
///
/// Replaces its household level and every User's grant, and every User
/// group's unless `user_group_grants` is left out. For its owner and
/// Administrators. The owner and Administrators may always see and change it,
/// whatever this says.
#[utoipa::path(
    put,
    path = "/api/collections/{id}/sharing",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Collection's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Collection this change started \
                from. Without it, or with `*`, its sharing is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = CollectionSharingInput,
    responses(
        (
            status = OK,
            description = "Who may see or change the Collection now.",
            body = CollectionSharing,
            headers(("ETag" = String, description = "The Collection's new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "A User or a User group is named twice, granted `hidden` or doesn't \
                exist, or a User is the owner.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User isn't the Collection's owner or an Administrator.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = PRECONDITION_FAILED,
            description = "The Collection has changed since the revision `If-Match` names. \
                Fetch its sharing again, apply the change to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_collection_sharing(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<CollectionSharingInput>,
) -> Result<(WithETag, Json<CollectionSharing>), ApiError> {
    let allowed = if_match(&headers)?;
    // To its end once begun: someone it takes the Collection from mustn't
    // keep getting its events because this client went away.
    let sharing = history::uninterrupted(async move {
        let before = state.events.sharing().get(id);
        let sharing =
            collections::replace_sharing(&state.db, &user, id, &input, Expected::from(&allowed))
                .await?;
        tracing::info!(
            collection = id,
            user = user.id,
            household = ?sharing.household_access,
            grants = sharing.grants.len(),
            user_group_grants = sharing.user_group_grants.len(),
            "changed who may see a Collection"
        );
        state.events.sharing().refresh(&state.db).await;
        // To those who could see it before too, whose pages then refetch it
        // and find it gone.
        state
            .events
            .publish_shared(before, LiveEvent::CollectionChanged { collection_id: id });
        Ok::<_, ApiError>(sharing)
    })
    .await?;
    Ok((etag(sharing.revision), Json(sharing)))
}
