//! `/api/suggested-merges` (#400): pairs of Artists that are likely one,
//! the search that finds them (an Administrator's), and dismissing them,
//! bringing them back or merging them.

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::openapi::routes;
use crate::{
    AppState,
    auth::{Admin, User},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    suggested_merges::{
        self, SuggestedMergeChoice, SuggestedMergeList, SuggestedMergeSearch, SuggestedMergesMerged,
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_suggested_merges))
        .routes(routes!(search_suggested_merges))
        .routes(routes!(dismiss_suggested_merge))
        .routes(routes!(undismiss_suggested_merge))
        .routes(routes!(merge_suggested_merges))
}

/// Which suggested merges to list.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SuggestedMergeListParams {
    /// `true` for the dismissed pairs instead of those suggested, whenever
    /// they were dismissed. `false` by default.
    #[serde(default)]
    dismissed: bool,
}

/// List the suggested merges
///
/// The pairs of Artists the latest search found that are still as they
/// were (neither merged, deleted or changed since) and not dismissed,
/// confirmed ones first, each with the Artist to keep preselected; how many
/// are dismissed; and the search itself. With `dismissed=true`, the
/// dismissed pairs instead, the latest first, even if an Artist has changed
/// since.
#[utoipa::path(
    get,
    path = "/api/suggested-merges",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(SuggestedMergeListParams),
    responses(
        (status = OK, description = "The suggested merges.", body = SuggestedMergeList),
        (status = BAD_REQUEST, description = "A parameter is invalid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_suggested_merges(
    _user: User,
    State(state): State<AppState>,
    Query(params): Query<SuggestedMergeListParams>,
) -> Result<Json<SuggestedMergeList>, ApiError> {
    Ok(Json(
        suggested_merges::list(&state.db, params.dismissed).await?,
    ))
}

/// Search for suggested merges
///
/// Starts the search in the background and answers it as it starts; its
/// progress comes as `suggested_merges_changed`. It asks MusicBrainz about
/// the Artists with only one source's ID, at MusicBrainz's pace, so it can
/// take minutes. Its pairs replace the ones not dismissed when it finishes.
/// Only an Administrator may run it.
#[utoipa::path(
    post,
    path = "/api/suggested-merges/search",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = ACCEPTED, description = "The search, started.", body = SuggestedMergeSearch),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "Only an Administrator may run it.", body = ErrorBody),
        (status = CONFLICT, description = "It is running already.", body = ErrorBody),
    ),
)]
async fn search_suggested_merges(
    Admin(user): Admin,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<SuggestedMergeSearch>), ApiError> {
    let search = suggested_merges::start(&state).await?;
    tracing::info!(user = user.id, "started searching for suggested merges");
    Ok((StatusCode::ACCEPTED, Json(search)))
}

/// Dismiss a suggested merge
///
/// The pair isn't suggested again, by this search or any later one, until
/// it is brought back.
#[utoipa::path(
    post,
    path = "/api/suggested-merges/{id}/dismiss",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The pair's id.")),
    responses(
        (status = NO_CONTENT, description = "Dismissed."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such pair.", body = ErrorBody),
    ),
)]
async fn dismiss_suggested_merge(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !suggested_merges::dismiss(&state.db, id).await? {
        return Err(ApiError::NotFound);
    }
    tracing::info!(pair = id, user = user.id, "dismissed a suggested merge");
    publish(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Bring back a dismissed suggested merge
///
/// The pair is suggested again, at once, from its Artists as they are now. A
/// later search keeps it if it finds it too, as any other pair. Does nothing
/// to a pair that isn't dismissed.
#[utoipa::path(
    post,
    path = "/api/suggested-merges/{id}/undismiss",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The pair's id.")),
    responses(
        (status = NO_CONTENT, description = "Suggested again."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such pair.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Artists are linked to different MusicBrainz or Discogs artists \
                now, so they can't be one.",
            body = ErrorBody,
        ),
    ),
)]
async fn undismiss_suggested_merge(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !suggested_merges::undismiss(&state.db, id).await? {
        return Err(ApiError::NotFound);
    }
    tracing::info!(pair = id, user = user.id, "brought back a suggested merge");
    publish(&state).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Suggested merges to make.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"merges": [{"id": 3}, {"id": 4, "keep_id": 812}]}))]
struct MergeSuggestedInput {
    /// 1 to 200 pairs.
    merges: Vec<SuggestedMergeChoice>,
}

/// Merge suggested pairs
///
/// Each pair still suggested is merged into the Artist it suggests keeping,
/// or the one `keep_id` picks, from the revisions it was found at, one merge at a time, as
/// `POST /api/artists/{id}/merge` does. The others are skipped, saying
/// why. Browse › Artists › Suggested merges uses it to merge every
/// confirmed pair at once.
#[utoipa::path(
    post,
    path = "/api/suggested-merges/merge",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    request_body = MergeSuggestedInput,
    responses(
        (status = OK, description = "What was merged and what skipped.", body = SuggestedMergesMerged),
        (status = BAD_REQUEST, description = "No pairs, or more than 200.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn merge_suggested_merges(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<MergeSuggestedInput>,
) -> Result<Json<SuggestedMergesMerged>, ApiError> {
    if input.merges.is_empty() || input.merges.len() > 200 {
        return Err(ApiError::BadRequest(
            "give 1 to 200 Suggested merges to make".to_owned(),
        ));
    }
    let done = suggested_merges::merge_many(&state, &input.merges).await?;
    tracing::info!(
        user = user.id,
        merged = done.merged.len(),
        skipped = done.skipped.len(),
        "merged suggested pairs of Artists"
    );
    publish(&state).await;
    Ok(Json(done))
}

/// `suggested_merges_changed`, with the search as it is.
async fn publish(state: &AppState) {
    let search = suggested_merges::search(&state.db).await.ok().flatten();
    state.events.publish(LiveEvent::SuggestedMergesChanged {
        state: search.as_ref().map(|search| search.state),
        asked: search.as_ref().map_or(0, |search| search.asked),
        to_ask: search.as_ref().map_or(0, |search| search.to_ask),
    });
}
