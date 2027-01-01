//! The edit history (ADR 0012): `/api/change-sets`, the feed of Change
//! sets and undoing one, and `/api/history/{object}/{id}`, an object's.

use crate::openapi::routes;
use axum::{Json, extract::State};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    extract::{Path, Query},
    history::{
        Kind,
        read::{self, ChangeSet, ChangeSetPage, FeedQuery, HistoryToken, ObjectHistory, PageQuery},
        undo::{self, UndoPreview, Undone},
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_change_sets))
        .routes(routes!(list_change_set_tokens))
        .routes(routes!(get_change_set))
        .routes(routes!(preview_undo, undo_change_set))
        .routes(routes!(get_history))
}

/// List Change sets
///
/// Everything one request or system run changed, newest first: who made it
/// and how, and its first 20 Changes, each the fields it changed with
/// their old and new values. Only the Change sets you may see what they
/// changed of, and of each only the Changes you may see: a Collection's
/// and its Copies' go by the Collection's access. A token's name is shown
/// to its own User and Administrators only. `q` finds those that changed what
/// has a name, and `order` puts the oldest first.
#[utoipa::path(
    get,
    path = "/api/change-sets",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    params(FeedQuery),
    responses(
        (status = OK, description = "A page of Change sets.", body = ChangeSetPage),
        (status = BAD_REQUEST, description = "A filter or the page is invalid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_change_sets(
    user: User,
    State(state): State<AppState>,
    Query(query): Query<FeedQuery>,
) -> Result<Json<ChangeSetPage>, ApiError> {
    Ok(Json(read::feed(&state.db, &user, &query).await?))
}

/// List the tokens that made Change sets
///
/// The personal API tokens you may filter the feed by: your own, or every
/// User's for an Administrator, revoked ones included, by name.
#[utoipa::path(
    get,
    path = "/api/change-sets/tokens",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The tokens.", body = [HistoryToken]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_change_set_tokens(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<HistoryToken>>, ApiError> {
    Ok(Json(read::tokens(&state.db, &user).await?))
}

/// Get a Change set
///
/// With a page of its Changes (those you may see), by id.
#[utoipa::path(
    get,
    path = "/api/change-sets/{id}",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Change set's id."), PageQuery),
    responses(
        (status = OK, description = "The Change set.", body = ChangeSet),
        (status = BAD_REQUEST, description = "The page is invalid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such Change set, or you may see nothing it changed.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_change_set(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<PageQuery>,
) -> Result<Json<ChangeSet>, ApiError> {
    Ok(Json(read::change_set(&state.db, &user, id, &query).await?))
}

/// Preview undoing a Change set
///
/// Each field undoing it would put back, from what it is now to what it
/// was before. It leaves out, and says why, a field changed since, an
/// object deleted since, a Photo it removed (the image isn't kept) and a
/// Discogs link. An object it made is deleted, if nothing has changed it
/// since. An object it deleted is made again (`restore`) with its id and
/// final state, with everything else it deleted, and the references it
/// cleared put back. A Merge is undone the same way: the merged Artist
/// back, and the credits it moved naming it again, but those edited since.
/// `possible` says whether it can be undone now, and `refused` why not
/// (a name taken since, what an object was in deleted since).
#[utoipa::path(
    get,
    path = "/api/change-sets/{id}/undo",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Change set's id.")),
    responses(
        (status = OK, description = "What undoing it would do.", body = UndoPreview),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such Change set, or you may see nothing it changed.",
            body = ErrorBody,
        ),
    ),
)]
async fn preview_undo(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<UndoPreview>, ApiError> {
    Ok(Json(undo::preview(&state.db, &user, id).await?))
}

/// Undo a Change set
///
/// Does what the preview says, as a new Change set that undoes this one:
/// each object is saved through its own route, as an edit, so the same
/// checks, revisions, live events and Discogs pushes apply, and the undo
/// can itself be undone.
#[utoipa::path(
    post,
    path = "/api/change-sets/{id}/undo",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Change set's id.")),
    responses(
        (status = OK, description = "What it did, and the new Change set.", body = Undone),
        (
            status = BAD_REQUEST,
            description = "A value put back isn't valid any more, as for a `PUT`.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "It changed something you may not change, or the token is Read-only.",
            body = ErrorBody,
        ),
        (
            status = NOT_FOUND,
            description = "There is no such Change set, or you may see nothing it changed.",
            body = ErrorBody,
        ),
        (
            status = CONFLICT,
            description = "It can't be undone (nothing is left to put back), or a route refused \
                part of it.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "Something it changed was changed meanwhile: preview it again.",
            body = ErrorBody,
        ),
    ),
)]
async fn undo_change_set(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Undone>, ApiError> {
    Ok(Json(undo::undo(&state, &user, id).await?))
}

/// Get an object's history
///
/// The Change sets that changed the Release, Artist, Copy, Collection,
/// Location or Media library, newest first, each with only its Changes to
/// it. One made before Discurator kept a history has
/// `history_starts_here`. A deleted object's history stays.
#[utoipa::path(
    get,
    path = "/api/history/{object}/{id}",
    tag = "history",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("object" = Kind, Path, description = "What kind of object it is."),
        ("id" = i64, Path, description = "Its id."),
        PageQuery,
    ),
    responses(
        (status = OK, description = "Its history.", body = ObjectHistory),
        (status = BAD_REQUEST, description = "The page is invalid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such object, or you may not see it or its history.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_history(
    user: User,
    State(state): State<AppState>,
    Path((object, id)): Path<(Kind, i64)>,
    Query(query): Query<PageQuery>,
) -> Result<Json<ObjectHistory>, ApiError> {
    Ok(Json(
        read::of_object(&state.db, &user, object, id, &query).await?,
    ))
}
