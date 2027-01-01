//! `/api/media-libraries/{id}/follow-dry-run`: what following another library
//! would do to the files a folder has already, and an Administrator's word on
//! it (`following::dry_run`, #1176).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::Admin,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    following::{
        FollowsInput,
        dry_run::{
            self, ConfirmFollowDryRun, FileParams, FollowDryRun, FollowDryRunFilePage, PageParams,
        },
        pause::RemovalPage,
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(
            get_follow_dry_run,
            start_follow_dry_run,
            cancel_follow_dry_run
        ))
        .routes(routes!(confirm_follow_dry_run))
        .routes(routes!(list_follow_dry_run_files))
        .routes(routes!(list_follow_dry_run_holdings))
}

/// Get a library's dry run of following
///
/// What following another library would do to the files this one's folder
/// has, or how far reading them has got. Refetched on
/// `follow_dry_run_changed`.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/follow-dry-run",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (status = OK, description = "Its latest dry run.", body = FollowDryRun),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or it never had one.", body = ErrorBody),
    ),
)]
async fn get_follow_dry_run(
    Admin(_): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FollowDryRun>, ApiError> {
    Ok(Json(dry_run::get(&state.db, id).await?))
}

/// Start a library's dry run of following
///
/// For an ordinary library that is to follow the one the body names: the
/// server reads every file in its folder and works out what would become of
/// each. Nothing changes until that is confirmed, and the library goes on as
/// an ordinary one. From then on its patterns and its tag and cover settings
/// aren't used, but stay as they are.
///
/// A library made to follow (`POST /api/media-libraries` with `follows`)
/// starts its own, and starts following by itself if its folder is empty.
/// For that one, and to read an ordinary library's folder again, leave the
/// body out: what was read before is forgotten.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/follow-dry-run",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = Option<FollowsInput>,
    responses(
        (status = CREATED, description = "The dry run, reading the folder.", body = FollowDryRun),
        (status = BAD_REQUEST, description = "The body, or a speed or hours in it, is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The library can't follow another now, and the message says why: it \
                           follows one already, others follow it, it is a Collection's default \
                           library, a Rip is staged in it, or a job, Scan, Transfer or Rip \
                           session in it hasn't ended.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The library can't follow what the body says: no such library, one that \
                           follows another itself, or a kind that can't be made yet. Or there is \
                           no body for an ordinary library, or another for one made to follow. Or \
                           its Agent is older than Mirrors, or doesn't allow its root.",
            body = ErrorBody,
        ),
    ),
)]
async fn start_follow_dry_run(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<extract::Json<FollowsInput>>,
) -> Result<(StatusCode, Json<FollowDryRun>), ApiError> {
    let input = body.map(|extract::Json(input)| input);
    let started = dry_run::start(&state, &user, id, input.as_ref()).await?;
    Ok((StatusCode::CREATED, Json(started)))
}

/// Confirm a library's dry run of following
///
/// Once the folder has been looked at again and nothing in it changed, the
/// library follows, what is there already is its own, and the rest is copied.
/// If anything changed since, in the folder or in the source, nothing starts:
/// it is worked out again (`changed` says what), and waits to be confirmed
/// anew.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/follow-dry-run/confirm",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = ConfirmFollowDryRun,
    responses(
        (status = ACCEPTED, description = "The dry run, confirmed.", body = FollowDryRun),
        (status = BAD_REQUEST, description = "The body is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or it never had one.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "It isn't waiting to be confirmed, it was worked out again since \
                           `revision`, or something is under way in the library.",
            body = ErrorBody,
        ),
    ),
)]
async fn confirm_follow_dry_run(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<ConfirmFollowDryRun>,
) -> Result<(StatusCode, Json<FollowDryRun>), ApiError> {
    let confirmed = dry_run::confirm(&state, &user, id, input.revision).await?;
    Ok((StatusCode::ACCEPTED, Json(confirmed)))
}

/// Cancel a library's dry run of following
///
/// Nothing in its folder has changed. An ordinary library stays as it was;
/// one that was made to follow is deleted, and its files stay where they
/// are.
#[utoipa::path(
    delete,
    path = "/api/media-libraries/{id}/follow-dry-run",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (status = NO_CONTENT, description = "It is cancelled."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or it never had one.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows already.", body = ErrorBody),
    ),
)]
async fn cancel_follow_dry_run(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let deleted = dry_run::cancel(&state, id).await?;
    tracing::info!(
        library = id,
        user = user.id,
        deleted = deleted.is_some(),
        "cancelled a dry run of following"
    );
    if let Some(deleted) = deleted {
        state.events.publish(LiveEvent::MediaLibraryDeleted {
            media_library_id: id,
            agent_id: deleted.agent_id,
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

/// List the files of a library's dry run of following
///
/// What would become of each file in the folder, and of each the source has
/// and the folder hasn't, by path. Empty until it is worked out, and once the
/// library has started.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/follow-dry-run/files",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), FileParams),
    responses(
        (status = OK, description = "The files.", body = FollowDryRunFilePage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or it never had one.", body = ErrorBody),
    ),
)]
async fn list_follow_dry_run_files(
    Admin(_): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<FileParams>,
) -> Result<Json<FollowDryRunFilePage>, ApiError> {
    Ok(Json(dry_run::files(&state, id, &params).await?))
}

/// List the Holdings a library would lose by following
///
/// Those its source hasn't got: they become Removed Holdings, with their
/// files in the trash. By folder; none for a library made to follow.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/follow-dry-run/holdings",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), PageParams),
    responses(
        (status = OK, description = "The Holdings.", body = RemovalPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or it never had one.", body = ErrorBody),
    ),
)]
async fn list_follow_dry_run_holdings(
    Admin(_): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<PageParams>,
) -> Result<Json<RemovalPage>, ApiError> {
    Ok(Json(dry_run::removals(&state, id, &params).await?))
}
