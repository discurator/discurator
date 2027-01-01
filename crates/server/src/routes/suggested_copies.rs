//! `/api/collections/{id}/discogs/import` and
//! `/api/collections/{id}/suggested-copies`: importing a Collection's
//! Discogs collection as suggested Copies (`discogs::import`), and
//! reviewing, accepting and dismissing them (`suggested_copies`).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs::import::{self, Import, ImportInput},
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    suggested_copies::{
        self, Accept, AcceptItemPage, AcceptItemParams, AcceptRun, Change, Changed, ListParams,
        SuggestedCopyPage,
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_discogs_import, start_discogs_import))
        .routes(routes!(list_suggested_copies, change_suggested_copies))
        .routes(routes!(
            get_suggested_copies_accept,
            accept_suggested_copies
        ))
        .routes(routes!(list_suggested_copies_accept_results))
}

/// A Collection's Discogs import
///
/// Where the import of the Collection's Discogs collection is, and how many
/// suggested Copies it has left, by status. `state` is `not_started` until
/// it is first run.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/import",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The import.", body = Import),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn get_discogs_import(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Import>, ApiError> {
    Ok(Json(import::get(&state, &user, id).await?))
}

/// Import a Collection's Discogs collection
///
/// Starts the import, or runs it again, in the background, with the
/// Collection's own Discogs token. It lists every item of the account's
/// collection as a suggested Copy (an item that is a Copy already is left
/// out), with its folder, conditions, sleeve type and notes mapped through
/// the account's fields; values that don't map are left empty and reported
/// in the suggestion's `problems`. Then it fetches each Discogs release no
/// Release is linked to, for accepting to create the Release from. It keeps
/// to Discogs' rate limit, so a few hundred items take a few minutes; its
/// progress is `GET` here and `discogs_import_changed` events.
///
/// Running it again is safe and carries on: items are matched by their
/// Discogs instance id, releases fetched aren't fetched again, dismissed
/// suggestions stay dismissed, and a complete listing drops the suggestions
/// of items gone from Discogs. Running it again is also a pull (`POST
/// …/discogs/pull`, which keeps the Location): items that are Copies get
/// what changed only on Discogs, and conflicts where both sides changed.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/discogs/import",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = ImportInput,
    responses(
        (status = ACCEPTED, description = "The import, started.", body = Import),
        (status = BAD_REQUEST, description = "There is no such Location.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Collection isn't linked to Discogs, its token can't be used, or \
                its import is running.",
            body = ErrorBody,
        ),
    ),
)]
async fn start_discogs_import(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    input: Option<extract::Json<ImportInput>>,
) -> Result<(StatusCode, Json<Import>), ApiError> {
    let input = input.map(|extract::Json(input)| input).unwrap_or_default();
    let import = import::start(&state, &user, id, &input).await?;
    Ok((StatusCode::ACCEPTED, Json(import)))
}

/// A Collection's suggested Copies
///
/// The items of its Discogs collection that aren't Copies yet, by the
/// Discogs release's title, each with what its Copy would be and whether a
/// Release is linked to its Discogs release (`status`). Dismissed ones only
/// with `dismissed=true`. `q`, `discogs_folder_id` and `format` narrow the
/// list, `sort` and `order` put it in another order, and the page says which
/// folders and Formats there are to choose from.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/suggested-copies",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id."), ListParams),
    responses(
        (status = OK, description = "A page of them, and how many match.", body = SuggestedCopyPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn list_suggested_copies(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<ListParams>,
) -> Result<Json<SuggestedCopyPage>, ApiError> {
    Ok(Json(
        suggested_copies::list(&state, &user, id, &params).await?,
    ))
}

/// Change suggested Copies
///
/// Set the Location their Copies go in (for the whole batch with
/// `"all"`, or for some), or dismiss them, or take them back. Fields left
/// out stay as they are.
#[utoipa::path(
    patch,
    path = "/api/collections/{id}/suggested-copies",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = Change,
    responses(
        (status = OK, description = "How many changed.", body = Changed),
        (
            status = BAD_REQUEST,
            description = "A suggested Copy isn't the Collection's, the Location doesn't exist, \
                or nothing is to change.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked to Discogs.", body = ErrorBody),
    ),
)]
async fn change_suggested_copies(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(change): extract::Json<Change>,
) -> Result<Json<Changed>, ApiError> {
    Ok(Json(
        suggested_copies::change(&state, &user, id, &change).await?,
    ))
}

/// Accepting a Collection's suggested Copies
///
/// Where its latest run is: how many suggestions it takes, and how many it
/// has accepted and skipped. `state` is `not_started` until one is first
/// started. Its progress is `suggested_copies_accept_changed` events.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/suggested-copies/accept",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The run.", body = AcceptRun),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn get_suggested_copies_accept(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<AcceptRun>, ApiError> {
    Ok(Json(suggested_copies::get_run(&state, &user, id).await?))
}

/// Accept suggested Copies
///
/// Starts accepting them in the background, so a few thousand aren't tied
/// to one request: the answer is the run as it starts, its progress is
/// `GET` here and `suggested_copies_accept_changed` events (with
/// `suggested_copies_changed` after each batch), and what became of each
/// is `GET …/accept/results`.
///
/// Each becomes a Copy in the Collection, as its Discogs item (its
/// `discogs_instance_id`), with its folder, conditions, sleeve type, notes
/// and Location, each in its own transaction. Its Release is the one linked
/// to its Discogs release, else one created from the release as the import
/// fetched it, so an item another Collection has a Copy of becomes a Copy
/// of the same Release. One that can't be accepted (its release still to
/// fetch, say) is skipped, saying why, and the rest go on.
///
/// Starting again after a run that failed or was interrupted carries it on:
/// what it accepted stays among the results, and a list may still name
/// those.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/suggested-copies/accept",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = Accept,
    responses(
        (status = ACCEPTED, description = "The run, started.", body = AcceptRun),
        (
            status = BAD_REQUEST,
            description = "A suggested Copy isn't the Collection's, or a list was narrowed.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Collection isn't linked to Discogs, or its suggested Copies are \
                being accepted already.",
            body = ErrorBody,
        ),
    ),
)]
async fn accept_suggested_copies(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(accept): extract::Json<Accept>,
) -> Result<(StatusCode, Json<AcceptRun>), ApiError> {
    let run = suggested_copies::accept(&state, &user, id, &accept).await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

/// What accepting suggested Copies did
///
/// The latest run's suggestions, in the order it takes them (by the
/// Discogs release's title), each with what became of it: `pending`,
/// `accepted` (with its Copy and Release) or `skipped` (with why).
#[utoipa::path(
    get,
    path = "/api/collections/{id}/suggested-copies/accept/results",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id."), AcceptItemParams),
    responses(
        (status = OK, description = "A page of them, and how many match.", body = AcceptItemPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn list_suggested_copies_accept_results(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<AcceptItemParams>,
) -> Result<Json<AcceptItemPage>, ApiError> {
    Ok(Json(
        suggested_copies::results(&state, &user, id, &params).await?,
    ))
}
