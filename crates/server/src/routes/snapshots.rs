//! `/api/releases/{id}/snapshots`: what MusicBrainz and Discogs said about a
//! Release, as fetched, and fetching it again.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    musicbrainz,
    snapshots::{self, Snapshot, SnapshotList, Source},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_snapshots, refresh_snapshots))
        .routes(routes!(get_snapshot, delete_snapshot))
}

/// The Release's snapshots
///
/// Without their documents. Each version of a source's document is one
/// snapshot; fetching an unchanged document again only moves its
/// `checked_at`.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/snapshots",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = OK, description = "The Release's snapshots, newest first.", body = SnapshotList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn list_snapshots(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<SnapshotList>, ApiError> {
    let exists = sqlx::query_scalar!("SELECT id FROM releases WHERE id = $1", id)
        .fetch_optional(&state.db)
        .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(Json(SnapshotList {
        snapshots: snapshots::list(&state.db, id).await?,
    }))
}

/// Which source to fetch a Release's documents from.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SnapshotRequest {
    pub source: Source,
}

/// Fetch a Release's snapshots again
///
/// From MusicBrainz: the release the Release is linked to, and each
/// pseudo-release translating its tracklist, one request a second. From
/// Discogs: the release the Release is linked to. A document that changed
/// since its newest snapshot becomes a new one.
#[utoipa::path(
    post,
    path = "/api/releases/{id}/snapshots",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    request_body = SnapshotRequest,
    responses(
        (status = OK, description = "The Release's snapshots now, newest first.", body = SnapshotList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release isn't linked to a release of that source, the source \
                no longer has it, or no Collection's Discogs token can be used (see \
                `/api/discogs`).",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn refresh_snapshots(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(request): extract::Json<SnapshotRequest>,
) -> Result<Json<SnapshotList>, ApiError> {
    match request.source {
        Source::MusicBrainz => {
            musicbrainz::refresh(&state.db, &state.musicbrainz, id).await?;
        }
        Source::Discogs => {
            let token = discogs::accounts::token_for(&state, &user, None).await?;
            discogs::refresh(&state.db, &state.discogs, &token, id).await?;
        }
    }
    tracing::info!(release = id, user = user.id, source = ?request.source, "fetched snapshots");
    Ok(Json(SnapshotList {
        snapshots: snapshots::list(&state.db, id).await?,
    }))
}

/// One of the Release's snapshots
///
/// With the source's document as it came.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/snapshots/{snapshot_id}",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("snapshot_id" = i64, Path, description = "The snapshot's id."),
    ),
    responses(
        (status = OK, description = "The snapshot.", body = Snapshot),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Release has no such snapshot.", body = ErrorBody),
    ),
)]
async fn get_snapshot(
    _user: User,
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(i64, i64)>,
) -> Result<Json<Snapshot>, ApiError> {
    snapshots::get(&state.db, id, snapshot_id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Delete one of the Release's snapshots
///
/// Not one its fields were last pulled from: that is where their values
/// came from, and what "changed upstream" compares with, so pull them from
/// a newer one first. Any other may go, the newest included: then the next
/// newest is, and with none left the next comparison fetches the release
/// again. A pull that names a deleted snapshot is refused, so compare again.
#[utoipa::path(
    delete,
    path = "/api/releases/{id}/snapshots/{snapshot_id}",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("snapshot_id" = i64, Path, description = "The snapshot's id."),
    ),
    responses(
        (status = NO_CONTENT, description = "The snapshot is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Release has no such snapshot.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Fields of the Release were last pulled from it; the message names them.",
            body = ErrorBody,
        ),
    ),
)]
async fn delete_snapshot(
    user: User,
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    snapshots::delete(&state.db, id, snapshot_id).await?;
    tracing::info!(
        release = id,
        snapshot = snapshot_id,
        user = user.id,
        "deleted a snapshot"
    );
    state
        .events
        .publish(LiveEvent::ReleaseChanged { release_id: id });
    Ok(StatusCode::NO_CONTENT)
}
