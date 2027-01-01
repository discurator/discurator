//! Rip sessions (`crate::rip_sessions`) for signed-in Users: the discs in
//! the Drives, starting and cancelling their Rips, and the trays.

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    openapi::routes,
    rip_sessions::{self, RipSession, SessionLog, StartInput},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_rip_sessions))
        .routes(routes!(get_rip_session))
        .routes(routes!(get_rip_session_log))
        .routes(routes!(start_rip))
        .routes(routes!(cancel_rip))
        .routes(routes!(eject_drive))
        .routes(routes!(load_drive))
}

/// List the current Rip sessions
///
/// Every session whose disc is in a Drive, and every one ripping, by Drive.
/// Each has the Discs its disc may be (`candidates`, by MusicBrainz disc
/// ID). A `rip_session_changed` event says when one changes.
#[utoipa::path(
    get,
    path = "/api/rip-sessions",
    tag = "rip-sessions",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The current sessions.", body = Vec<RipSession>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_rip_sessions(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<RipSession>>, ApiError> {
    Ok(Json(rip_sessions::current(&state.db, &user).await?))
}

/// Get a Rip session
#[utoipa::path(
    get,
    path = "/api/rip-sessions/{id}",
    tag = "rip-sessions",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The session's id.")),
    responses(
        (status = OK, description = "The session.", body = RipSession),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such session.", body = ErrorBody),
    ),
)]
async fn get_rip_session(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<RipSession>, ApiError> {
    rip_sessions::get(&state.db, &user, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SessionLogQuery {
    /// Where to start, in bytes of the log: the `length` of the last answer,
    /// to fetch only what is new. Default 0.
    #[serde(default)]
    offset: usize,
}

/// A running Rip's log so far
///
/// What the Agent has written of the session's Rip's log while it rips
/// (#762): its head, then each track finished, without the databases'
/// matches. Ask from the last answer's `length` to get only what is new,
/// on `rip_session_changed`. Empty, with `available: false`, from an Agent
/// that doesn't send it, or before the first. Once the Rip is recorded,
/// `GET /api/rips/{id}/log` is the log of record.
#[utoipa::path(
    get,
    path = "/api/rip-sessions/{id}/log",
    tag = "rip-sessions",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The session's id."), SessionLogQuery),
    responses(
        (status = OK, description = "The log from `offset` on.", body = SessionLog),
        (status = BAD_REQUEST, description = "The offset is past the log's end, or inside a character.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such session.", body = ErrorBody),
    ),
)]
async fn get_rip_session_log(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<SessionLogQuery>,
) -> Result<Json<SessionLog>, ApiError> {
    rip_sessions::log(&state.db, id, query.offset)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Rip a session's disc
///
/// Rip it as the Disc `disc_id`, into the Media library `media_library_id`,
/// which must be on the Drive's own Agent, and finish it into a Holding as
/// `finish` says once it is Accurate or Secure (a Suspect Rip waits for a
/// User). The Disc's Medium learns the disc's MusicBrainz disc ID. A
/// session that ripped, failed or was cancelled can be started again while
/// its disc is in.
#[utoipa::path(
    post,
    path = "/api/rip-sessions/{id}/start",
    tag = "rip-sessions",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The session's id.")),
    request_body = StartInput,
    responses(
        (status = ACCEPTED, description = "The Agent was told; the session is ripping.", body = RipSession),
        (status = BAD_REQUEST, description = "A track isn't on the disc.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User may not change the Disc's Collection.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such session.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The disc came out, it is ripping already, the Drive's read offset \
                           isn't known (set it with `PATCH /api/drives/{id}`), its Agent isn't \
                           connected, or the Media library follows another.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "There is no such Disc or library, or the library is on another \
                           Agent or not allowed there now.",
            body = ErrorBody,
        ),
    ),
)]
async fn start_rip(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<StartInput>,
) -> Result<(StatusCode, Json<RipSession>), ApiError> {
    let session = rip_sessions::start(&state, &user, id, input).await?;
    Ok((StatusCode::ACCEPTED, Json(session)))
}

/// Stop a session's Rip
///
/// The Agent stops it and removes what it staged; the session then ends
/// `cancelled`.
#[utoipa::path(
    post,
    path = "/api/rip-sessions/{id}/cancel",
    tag = "rip-sessions",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The session's id.")),
    responses(
        (status = ACCEPTED, description = "The Agent was told."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such session.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't ripping, or the Agent isn't connected.", body = ErrorBody),
    ),
)]
async fn cancel_rip(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    rip_sessions::cancel(&state, id).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Open a Drive's tray
///
/// Waits for the Agent to open it, up to 30 seconds. Refused by the Agent
/// while the Drive rips, and by the drive itself when it can't (the
/// message says why). The disc coming out ends its session's time in the
/// Drive.
#[utoipa::path(
    post,
    path = "/api/drives/{id}/eject",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    responses(
        (status = ACCEPTED, description = "The Agent moved the tray."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Drive is absent, its Agent isn't connected, or the Agent refused: \
                the message is the Agent's.",
            body = ErrorBody,
        ),
        (status = GATEWAY_TIMEOUT, description = "The Agent didn't answer in time (`timed_out`).", body = ErrorBody),
    ),
)]
async fn eject_drive(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    rip_sessions::tray(&state, id, true).await?;
    Ok(StatusCode::ACCEPTED)
}

/// Close a Drive's tray
///
/// Waits for the Agent to close it, up to 30 seconds. Refused by the Agent
/// while the Drive rips, and by a drive without a motorised tray (the
/// message says why).
#[utoipa::path(
    post,
    path = "/api/drives/{id}/load",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    responses(
        (status = ACCEPTED, description = "The Agent moved the tray."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Drive is absent, its Agent isn't connected, or the Agent refused: \
                the message is the Agent's.",
            body = ErrorBody,
        ),
        (status = GATEWAY_TIMEOUT, description = "The Agent didn't answer in time (`timed_out`).", body = ErrorBody),
    ),
)]
async fn load_drive(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    rip_sessions::tray(&state, id, false).await?;
    Ok(StatusCode::ACCEPTED)
}
