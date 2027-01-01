//! `/api/fill-in-pull` (#869, ADR 0020): the Fill-in pull, which fills
//! chosen empty fields of many Releases or Artists from their Snapshots in
//! the background. Any signed-in User may start one, but not with a
//! Read-only token, which may only ask what one would do.

use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::openapi::routes;
use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    extract,
    fill_in::{self, FillInInput, FillInPreview, FillInPull},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_fill_in_pull, start_fill_in_pull))
        .routes(routes!(preview_fill_in_pull))
        .routes(routes!(cancel_fill_in_pull))
        .routes(routes!(resume_fill_in_pull))
}

/// The latest Fill-in pull, if one has run: as `GET /api/link-search`
/// answers its search, an object whose field is `null` before the first,
/// rather than a body that is `null` itself (#934).
#[derive(Debug, Serialize, ToSchema)]
struct FillInPullStatus {
    pull: Option<FillInPull>,
}

/// Get the Fill-in pull
///
/// The latest Fill-in pull as `pull`, `null` before the first: what it
/// fills, its progress, what each Release or Artist came to, per field
/// those filled, the skipped and failed ones with why, and its Change set,
/// to undo it as one. Its progress also comes as `fill_in_pull_changed`.
#[utoipa::path(
    get,
    path = "/api/fill-in-pull",
    tag = "fill-in-pull",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The latest Fill-in pull.", body = FillInPullStatus),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn get_fill_in_pull(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<FillInPullStatus>, ApiError> {
    Ok(Json(FillInPullStatus {
        pull: fill_in::latest(&state.db).await?,
    }))
}

/// Start a Fill-in pull
///
/// Fills the chosen fields of the chosen Releases and Artists where they
/// are empty, each from its source's newest Snapshot kept (or, for a list,
/// combines the source's entries after the object's own), in the
/// background, one at a time, and answers the run as it starts; its
/// progress comes as `fill_in_pull_changed`. A field with a value is left
/// alone. With `fetch_again`, each one's Snapshots are fetched again first,
/// at the sources' pace in a lane that gives way to everyone's lookups, so
/// thousands take hours; Discogs with the token of the User who starts it.
/// One runs at a time for the household. Everything it fills is one Change
/// set, undone as one.
#[utoipa::path(
    post,
    path = "/api/fill-in-pull",
    tag = "fill-in-pull",
    security(("session" = []), ("personal_token" = [])),
    request_body = FillInInput,
    responses(
        (status = ACCEPTED, description = "The run, started.", body = FillInPull),
        (
            status = BAD_REQUEST,
            description = "Nothing to fill in, a field that can't be filled or combined, both ids \
                and a filter, or a filter out of range.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "One is running already (the message says whose, and how far it is), \
                or it would fetch from Discogs and the User has no Discogs account.",
            body = ErrorBody,
        ),
    ),
)]
async fn start_fill_in_pull(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<FillInInput>,
) -> Result<(StatusCode, Json<FillInPull>), ApiError> {
    let run = fill_in::start(&state, &user, input).await?;
    tracing::info!(user = user.id, total = run.total, "started a Fill-in pull");
    Ok((StatusCode::ACCEPTED, Json(run)))
}

/// Preview a Fill-in pull
///
/// What starting one with this body would do, changing nothing: how many
/// Releases and Artists it would take and, per field and source, how many
/// it would fill from the Snapshots kept, how many have a value (left
/// alone), how many aren't linked to the source and how many have no
/// Snapshot of it kept (filled only with `fetch_again`); whether the User
/// has a Discogs account, and the run going now, if one is. A Read-only
/// token may ask.
#[utoipa::path(
    post,
    path = "/api/fill-in-pull/preview",
    tag = "fill-in-pull",
    security(("session" = []), ("personal_token" = [])),
    request_body = FillInInput,
    responses(
        (status = OK, description = "What it would do.", body = FillInPreview),
        (
            status = BAD_REQUEST,
            description = "Nothing to fill in, a field that can't be filled or combined, both ids \
                and a filter, or a filter out of range.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn preview_fill_in_pull(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<FillInInput>,
) -> Result<Json<FillInPreview>, ApiError> {
    Ok(Json(fill_in::preview(&state, &user, &input).await?))
}

/// Stop the Fill-in pull
///
/// Stops the running one at the next Release or Artist. What it filled
/// stays, in its Change set, and it can be carried on.
#[utoipa::path(
    post,
    path = "/api/fill-in-pull/cancel",
    tag = "fill-in-pull",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The run, stopped.", body = FillInPull),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = CONFLICT, description = "None is running.", body = ErrorBody),
    ),
)]
async fn cancel_fill_in_pull(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<FillInPull>, ApiError> {
    let run = fill_in::cancel(&state).await?;
    tracing::info!(user = user.id, "stopped the Fill-in pull");
    Ok(Json(run))
}

/// Carry the Fill-in pull on
///
/// Carries a failed (a refused Discogs token, say), interrupted or
/// cancelled run on from the next Release or Artist, adding to its Change
/// set, and fetching from Discogs with the token of the User who carries it
/// on.
#[utoipa::path(
    post,
    path = "/api/fill-in-pull/resume",
    tag = "fill-in-pull",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = ACCEPTED, description = "The run, running again.", body = FillInPull),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "There is no stopped run, one is running, or it would fetch from \
                Discogs and the User has no Discogs account.",
            body = ErrorBody,
        ),
    ),
)]
async fn resume_fill_in_pull(
    user: User,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<FillInPull>), ApiError> {
    let run = fill_in::resume(&state, &user).await?;
    tracing::info!(user = user.id, "carried the Fill-in pull on");
    Ok((StatusCode::ACCEPTED, Json(run)))
}
