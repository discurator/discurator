//! `/api/collections/{id}/discogs/pull` and
//! `/api/collections/{id}/discogs/conflicts`: pulling a Collection from its
//! Discogs account, and resolving the conflicts found (`discogs::sync`).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs::{
        import::{self, Import},
        sync::{self, ConflictFilter, Decisions, DiscogsConflictPage, Resolved},
    },
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(pull_from_discogs))
        .routes(routes!(list_discogs_conflicts))
        .routes(routes!(resolve_discogs_conflicts))
}

/// Pull a Collection from Discogs
///
/// Runs the Collection's import again now, in the background, as the
/// server also does on a schedule (`next_pull_at`), with the Location new
/// suggested Copies got last time. Besides suggesting new items, it brings
/// what changed on Discogs to the Copies that are its items: a field only
/// Discogs changed since the two last agreed is written to the Copy, and
/// one both changed is a conflict (`GET …/discogs/conflicts`), neither
/// value written over. A Copy whose item is gone from the account's
/// collection is a conflict too. Its progress and what it did are
/// `GET …/discogs/import`.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/discogs/pull",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = ACCEPTED, description = "The import, started again.", body = Import),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Collection isn't linked to Discogs, its token can't be used, it \
                hasn't been imported yet, or its import is running.",
            body = ErrorBody,
        ),
    ),
)]
async fn pull_from_discogs(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<Import>), ApiError> {
    Ok((
        StatusCode::ACCEPTED,
        Json(import::pull(&state, &user, id).await?),
    ))
}

/// A Collection's Discogs conflicts
///
/// The fields of its Copies changed both in Discurator and on Discogs since
/// the two last agreed, to different values, by Copy then field. `item` is
/// a Copy whose Discogs item is gone from the account's collection.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/conflicts",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id."), ConflictFilter),
    responses(
        (status = OK, description = "A page of them, and how many there are.", body = DiscogsConflictPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn list_discogs_conflicts(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(filter): Query<ConflictFilter>,
) -> Result<Json<DiscogsConflictPage>, ApiError> {
    Ok(Json(sync::list(&state, &user, id, &filter).await?))
}

/// Resolve Discogs conflicts
///
/// For each conflict, keep Discurator's value (pushed to Discogs) or take
/// Discogs' (written to the Copy). For `item`, keeping Discurator's adds
/// the Copy to the account's collection again, and taking Discogs' deletes
/// the Copy. Each decision is carried out on its own; those that can't be
/// (the conflict is gone, or the Copy has Rips and can't be deleted) are
/// listed in `refused`.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/discogs/conflicts/resolve",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = Decisions,
    responses(
        (status = OK, description = "What was resolved and what wasn't.", body = Resolved),
        (status = BAD_REQUEST, description = "More than 500 decisions.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn resolve_discogs_conflicts(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(decisions): extract::Json<Decisions>,
) -> Result<Json<Resolved>, ApiError> {
    Ok(Json(sync::resolve(&state, &user, id, &decisions).await?))
}
