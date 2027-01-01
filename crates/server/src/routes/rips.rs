//! `/api/rips`: the Rips Agents made of Discs, with their logs, and
//! `/api/copies/{id}/rips`, a Copy's. Rips are recorded by the Agents over
//! their WebSocket, never through this API; a User can only read and delete
//! them.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{StatusCode, header},
    response::IntoResponse,
};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::Path,
    rips::{self, Rip},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_copy_rips))
        .routes(routes!(get_rip, delete_rip))
        .routes(routes!(get_rip_log))
}

/// List a Copy's Rips
///
/// Every Rip of each of its Discs, by Disc in the Media's order, each
/// Disc's newest first. A Disc's rip state is its best Rip's Verdict.
#[utoipa::path(
    get,
    path = "/api/copies/{id}/rips",
    tag = "rips",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    responses(
        (status = OK, description = "The Copy's Rips.", body = Vec<Rip>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
    ),
)]
async fn list_copy_rips(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Rip>>, ApiError> {
    Ok(Json(rips::list_of_copy(&state.db, &user, id).await?))
}

/// Get a Rip
///
/// With what it was checked against: both databases' lookups, and every
/// track's checksums and matches.
#[utoipa::path(
    get,
    path = "/api/rips/{id}",
    tag = "rips",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Rip's id.")),
    responses(
        (status = OK, description = "The Rip.", body = Rip),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Rip.", body = ErrorBody),
    ),
)]
async fn get_rip(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Rip>, ApiError> {
    Ok(Json(rips::get(&state.db, &user, id).await?))
}

/// Get a Rip's log
///
/// The rip log the Agent wrote beside the files, as plain text.
#[utoipa::path(
    get,
    path = "/api/rips/{id}/log",
    tag = "rips",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Rip's id.")),
    responses(
        (status = OK, description = "The rip log.", content_type = "text/plain", body = String),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Rip.", body = ErrorBody),
    ),
)]
async fn get_rip_log(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<impl IntoResponse, ApiError> {
    let log = rips::log(&state.db, &user, id).await?;
    Ok(([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], log))
}

/// Delete a Rip
///
/// Its record and log; the files ripped are untouched. A Copy can't be
/// deleted while its Discs have Rips, since they are its ripping history.
#[utoipa::path(
    delete,
    path = "/api/rips/{id}",
    tag = "rips",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Rip's id.")),
    responses(
        (status = NO_CONTENT, description = "The Rip is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Rip.", body = ErrorBody),
        (status = CONFLICT, description = "Its files are still staged: finish or discard them first.", body = ErrorBody),
    ),
)]
async fn delete_rip(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let deleted = rips::delete(&state.db, &user, id).await?;
    tracing::info!(rip = id, user = user.id, "deleted a Rip");
    if let Some((disc_id, copy_id, collection_id)) = deleted.disc {
        state.events.publish(LiveEvent::RipDeleted {
            rip_id: id,
            disc_id,
            copy_id,
            collection_id,
            release_id: deleted.release_id,
        });
    } else {
        state.events.publish(LiveEvent::ReleaseChanged {
            release_id: deleted.release_id,
        });
    }
    Ok(StatusCode::NO_CONTENT)
}
