//! `/api/artists/{id}/snapshots`: what MusicBrainz and Discogs said about an
//! Artist, as fetched, and fetching it again (#867).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    artist_pull::{self, ArtistPullDiff, ArtistPullRequest},
    artist_snapshots,
    auth::User,
    discogs,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    routes::snapshots::SnapshotRequest,
    snapshots::{Snapshot, SnapshotList, Source},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_artist_snapshots, refresh_artist_snapshots))
        .routes(routes!(get_artist_snapshot, delete_artist_snapshot))
        .routes(routes!(artist_pull_diff, pull_artist))
}

/// Which Snapshots to compare an Artist with.
#[derive(serde::Deserialize, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ArtistPullParams {
    /// MusicBrainz's Snapshot; left out, its newest.
    musicbrainz_snapshot_id: Option<i64>,
    /// Discogs'; left out, its newest.
    discogs_snapshot_id: Option<i64>,
}

/// Compare an Artist with its sources
///
/// The Artist's sort name and details beside each source it is linked to
/// (#868), from its newest Snapshot (fetched when it has none), field by
/// field: whether the source's value is the Artist's, differs or is
/// missing, and whether it changed upstream since it was last pulled.
/// Discogs has none of these fields.
#[utoipa::path(
    get,
    path = "/api/artists/{id}/pull",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id."), ArtistPullParams),
    responses(
        (status = OK, description = "The Artist beside its sources.", body = ArtistPullDiff),
        (status = BAD_REQUEST, description = "A snapshot isn't of the artist it is linked to.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "A snapshot given is gone, or no Collection's Discogs token can be used.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "A source failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn artist_pull_diff(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Query(params): extract::Query<ArtistPullParams>,
) -> Result<Json<ArtistPullDiff>, ApiError> {
    Ok(Json(
        artist_pull::diff(
            &state,
            &user,
            id,
            params.musicbrainz_snapshot_id,
            params.discogs_snapshot_id,
        )
        .await?,
    ))
}

/// Pull an Artist's fields from its sources
///
/// For each field picked, MusicBrainz's value or Discogs' (#868); those
/// left out keep the Artist's. One Change set. Answers the comparison
/// afterwards.
#[utoipa::path(
    post,
    path = "/api/artists/{id}/pull",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    request_body = ArtistPullRequest,
    responses(
        (status = OK, description = "The Artist beside its sources after the pull.", body = ArtistPullDiff),
        (
            status = BAD_REQUEST,
            description = "Nothing is picked, a source picked isn't linked, or a value doesn't fit.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (status = CONFLICT, description = "A snapshot given is gone: compare again.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "A source failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn pull_artist(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(request): extract::Json<ArtistPullRequest>,
) -> Result<Json<ArtistPullDiff>, ApiError> {
    artist_pull::pull(&state, &user, id, &request).await?;
    tracing::info!(artist = id, user = user.id, picks = ?request.picks, "pulled an Artist's fields");
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    crate::holdings::retag::changed(&state, crate::holdings::retag::Changed::Artist(id));
    Ok(Json(
        artist_pull::diff(
            &state,
            &user,
            id,
            request.musicbrainz_snapshot_id,
            request.discogs_snapshot_id,
        )
        .await?,
    ))
}

/// The Artist's snapshots
///
/// Without their documents, newest first. Each version of a source's
/// document is one snapshot.
#[utoipa::path(
    get,
    path = "/api/artists/{id}/snapshots",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    responses(
        (status = OK, description = "The Artist's snapshots, newest first.", body = SnapshotList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
    ),
)]
async fn list_artist_snapshots(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<SnapshotList>, ApiError> {
    let exists = sqlx::query_scalar!("SELECT id FROM artists WHERE id = $1", id)
        .fetch_optional(&state.db)
        .await?;
    if exists.is_none() {
        return Err(ApiError::NotFound);
    }
    Ok(Json(SnapshotList {
        snapshots: artist_snapshots::list(&state.db, id).await?,
    }))
}

/// Fetch an Artist's snapshots again
///
/// From the source's artist the Artist is linked to: MusicBrainz's with its
/// aliases, or Discogs'. A document that changed since its newest snapshot
/// becomes a new one.
#[utoipa::path(
    post,
    path = "/api/artists/{id}/snapshots",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    request_body = SnapshotRequest,
    responses(
        (status = OK, description = "The Artist's snapshots now, newest first.", body = SnapshotList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Artist isn't linked to an artist of that source, the source \
                no longer has it, or no Collection's Discogs token can be used.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn refresh_artist_snapshots(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(request): extract::Json<SnapshotRequest>,
) -> Result<Json<SnapshotList>, ApiError> {
    let links = sqlx::query!(
        "SELECT musicbrainz_id, discogs_id FROM artists WHERE id = $1",
        id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let not_linked = || {
        ApiError::Conflict(format!(
            "the Artist isn't linked to a {} artist",
            request.source.name()
        ))
    };
    let gone = |error: ApiError| match error {
        ApiError::NotFound => ApiError::Conflict(format!(
            "{} has no such artist any more",
            request.source.name()
        )),
        error => error,
    };
    match request.source {
        Source::MusicBrainz => {
            let mbid = links.musicbrainz_id.ok_or_else(not_linked)?;
            artist_snapshots::fetch_musicbrainz(&state.db, &state.musicbrainz, id, mbid)
                .await
                .map_err(gone)?;
        }
        Source::Discogs => {
            let discogs_id = links.discogs_id.ok_or_else(not_linked)?;
            let token = discogs::accounts::token_for(&state, &user, None).await?;
            artist_snapshots::fetch_discogs(&state.db, &state.discogs, &token, id, discogs_id)
                .await
                .map_err(gone)?;
        }
    }
    tracing::info!(artist = id, user = user.id, source = ?request.source, "fetched an Artist's snapshots");
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    Ok(Json(SnapshotList {
        snapshots: artist_snapshots::list(&state.db, id).await?,
    }))
}

/// One of the Artist's snapshots
///
/// With the source's document as it came.
#[utoipa::path(
    get,
    path = "/api/artists/{id}/snapshots/{snapshot_id}",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Artist's id."),
        ("snapshot_id" = i64, Path, description = "The snapshot's id."),
    ),
    responses(
        (status = OK, description = "The snapshot.", body = Snapshot),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Artist has no such snapshot.", body = ErrorBody),
    ),
)]
async fn get_artist_snapshot(
    _user: User,
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(i64, i64)>,
) -> Result<Json<Snapshot>, ApiError> {
    artist_snapshots::get(&state.db, id, snapshot_id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Delete one of the Artist's snapshots
#[utoipa::path(
    delete,
    path = "/api/artists/{id}/snapshots/{snapshot_id}",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Artist's id."),
        ("snapshot_id" = i64, Path, description = "The snapshot's id."),
    ),
    responses(
        (status = NO_CONTENT, description = "The snapshot is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The Artist has no such snapshot.", body = ErrorBody),
    ),
)]
async fn delete_artist_snapshot(
    user: User,
    State(state): State<AppState>,
    Path((id, snapshot_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    artist_snapshots::delete(&state.db, id, snapshot_id).await?;
    tracing::info!(
        artist = id,
        snapshot = snapshot_id,
        user = user.id,
        "deleted an Artist's snapshot"
    );
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    Ok(StatusCode::NO_CONTENT)
}
