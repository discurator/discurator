//! A Mirror taking over from its source library, and forgetting the old one
//! (`following::taking_over`, #1177).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, User},
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    following::{
        lacking::{self, LackingPage, LackingParams},
        taking_over::{self, Forget, StopFollowing},
    },
    media_libraries::{self, MediaLibrary},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_media_library_lacking))
        .routes(routes!(stop_following_media_library))
        .routes(routes!(forget_media_library))
}

/// List what a library lacks of the one it takes over from
///
/// Holding by Holding, what a Mirror hasn't got of its source: those never
/// copied, those with files missing or outdated, and the Rips staged there;
/// and besides, those it keeps that the source had removed. To be looked at
/// before it takes over (`POST …/stop-following`), whose request
/// acknowledges `holdings`.
///
/// For a library that has taken over, what it lacks of the old one
/// (`taken_over_by` there), before that one is forgotten (`POST …/forget`). It
/// has a file when one of its Holdings has the same audio, wherever that is.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/lacking",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The id of the library that takes over, or took over."),
        LackingParams,
    ),
    responses(
        (status = OK, description = "What it lacks.", body = LackingPage),
        (status = BAD_REQUEST, description = "The query is malformed, or the library took over from several and none is named.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library neither follows that one (or any) nor took over from it.", body = ErrorBody),
    ),
)]
async fn list_media_library_lacking(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<LackingParams>,
) -> Result<Json<LackingPage>, ApiError> {
    Ok(Json(lacking::list(&state, id, &params).await?))
}

/// Have a Mirror take over from its source library
///
/// It follows no library any longer: its Holdings are ordinary ones, which
/// count as their Releases' files, and it takes Rips, Scans, renames and new
/// tags as any library does. For the day the source is lost, so it works
/// while the source's Agent is offline. No file is touched, and nothing is
/// copied.
///
/// Its Holdings get what the source's were: the Copy a Found album was
/// confirmed as, the Rips their files came from, and those Rips' checks. Its
/// naming patterns, and its tag and cover settings, become the source's,
/// unless `keep_own_settings`. What it lacks (`GET …/lacking`) is to be
/// acknowledged.
///
/// `followers` follow this library from then on, and get only what differs.
/// The old source stays, with its Holdings, and says `taken_over_by`: it can
/// follow this library (`POST …/follow-dry-run`), or be forgotten
/// (`POST …/forget`).
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/stop-following",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Mirror's id.")),
    request_body = StopFollowing,
    responses(
        (status = OK, description = "The library, an ordinary one now.", body = MediaLibrary),
        (status = BAD_REQUEST, description = "The body is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "It lacks something of more Holdings by now than `lacking_holdings`, \
                           and the message says how many; or it follows no other library, its \
                           dry run isn't confirmed, or it is moving a Holding to its trash; or \
                           one of `followers` has files that this library lacks.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "It lacks something, and `lacking_holdings` isn't given; or one of \
                           `followers` doesn't follow the source, or one of `collections` \
                           hasn't got it as its default.",
            body = ErrorBody,
        ),
    ),
)]
async fn stop_following_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<StopFollowing>,
) -> Result<Json<MediaLibrary>, ApiError> {
    taking_over::stop_following(&state, &user, id, &input).await?;
    media_libraries::get(&state.db, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Forget a library that another took over from
///
/// For a library whose machine is gone for good (`taken_over_by`): it is
/// deleted with its Holdings (`holding_count`) and the Rips staged in it. No
/// file is touched, wherever they are, and no Agent is needed. What the library
/// that took over lacks of it (`GET …/lacking` there) is to be acknowledged.
/// Its queued jobs are stopped. Undoing it in the history brings back the
/// library, and not its Holdings.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/forget",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The old library's id.")),
    request_body = Forget,
    responses(
        (status = NO_CONTENT, description = "The library is gone."),
        (status = BAD_REQUEST, description = "The body is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "No library took over from it, others follow it, or something is \
                           under way in it; or the one that took over lacks something of more \
                           Holdings by now than `lacking_holdings`.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The library that took over lacks something of it, and \
                           `lacking_holdings` isn't given.",
            body = ErrorBody,
        ),
    ),
)]
async fn forget_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<Forget>,
) -> Result<StatusCode, ApiError> {
    taking_over::forget(&state, &user, id, &input).await?;
    Ok(StatusCode::NO_CONTENT)
}
