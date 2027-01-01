//! `/api/discogs`: searching Discogs' releases and looking one up, with a
//! linked Collection's Discogs token: the one `collection_id` names, or else
//! the signed-in User's own (see [`discogs::accounts::token_for`]).
//!
//! Every request here becomes a request to Discogs, which allows 60 a
//! minute per token, so they queue: a busy moment makes them slow rather
//! than refused. Searches aren't kept; a lookup of a release a Release is
//! linked to is kept as its snapshot.

use crate::openapi::routes;
use axum::{Json, extract::State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs::{self, Release, ReleaseSummary, SearchQuery, SearchResults},
    error::{ApiError, ErrorBody},
    extract::{Path, Query},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(search_discogs_releases))
        .routes(routes!(get_discogs_release))
}

/// The longest search text, in characters.
const QUERY_MAX_CHARS: usize = 500;

/// What to search Discogs' releases for. Give at least one; the releases
/// must match all that are given.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SearchParams {
    /// Free text, matched against everything Discogs has about a release:
    /// `pink floyd the wall`. At most 500 characters.
    #[param(example = "pink floyd the wall")]
    q: Option<String>,
    /// The barcode. Spaces and dashes don't matter.
    #[param(example = "4988006782730")]
    barcode: Option<String>,
    /// The catalogue number.
    #[param(example = "TOCP-65562")]
    catalogue_number: Option<String>,
    /// How many releases to return: 1 to 100, 25 by default.
    #[param(minimum = 1, maximum = 100)]
    limit: Option<u32>,
    /// How many to skip, for the following pages: a multiple of `limit`,
    /// since Discogs answers in pages. 0 by default.
    #[param(minimum = 0)]
    offset: Option<u32>,
    /// The linked Collection whose Discogs token to search with. By
    /// default, the signed-in User's own linked Collection (the first they
    /// linked), or else any linked one.
    collection_id: Option<i64>,
}

/// Which token to look a release up with.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct LookupParams {
    /// The linked Collection whose Discogs token to ask with. By default,
    /// the signed-in User's own linked Collection (the first they linked),
    /// or else any linked one.
    collection_id: Option<i64>,
}

/// Search Discogs' releases
///
/// By free text, barcode or catalogue number, best match first. Each
/// release says which Release, if any, is linked to it.
#[utoipa::path(
    get,
    path = "/api/discogs/releases",
    tag = "discogs",
    security(("session" = []), ("personal_token" = [])),
    params(SearchParams),
    responses(
        (status = OK, description = "A page of matching releases, and how many match.", body = SearchResults),
        (
            status = BAD_REQUEST,
            description = "Nothing to search for, a parameter is out of range, there is no \
                Collection `collection_id`, or Discogs refused the search.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "No Collection is linked to Discogs (or `collection_id`'s isn't), or \
                its token can't be used: the server has no secret key, or it doesn't open.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "Discogs failed, refused the token, or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn search_discogs_releases(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
) -> Result<Json<SearchResults>, ApiError> {
    let limit = params.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 100".to_owned()));
    }
    let offset = params.offset.unwrap_or(0);
    if offset % limit != 0 {
        return Err(ApiError::BadRequest(
            "offset is a multiple of limit: Discogs answers in pages".to_owned(),
        ));
    }
    if params
        .q
        .as_deref()
        .is_some_and(|q| q.chars().count() > QUERY_MAX_CHARS)
    {
        return Err(ApiError::BadRequest(format!(
            "q is at most {QUERY_MAX_CHARS} characters"
        )));
    }
    let query = SearchQuery {
        text: params.q,
        barcode: params.barcode,
        catalogue_number: params.catalogue_number,
    };
    if query.parameters().is_none() {
        return Err(ApiError::BadRequest(
            "give words, a barcode or a catalogue number to search for".to_owned(),
        ));
    }
    let token = discogs::accounts::token_for(&state, &user, params.collection_id).await?;
    let results = state
        .discogs
        .search_releases(&token, &query, limit, offset / limit + 1)
        .await?;
    let mut releases: Vec<ReleaseSummary> = results.results.iter().map(Into::into).collect();
    let ids: Vec<i64> = releases.iter().map(|release| release.id).collect();
    let linked = discogs::linked(&state.db, &ids).await?;
    for release in &mut releases {
        release.release_id = linked.get(&release.id).copied();
    }
    Ok(Json(SearchResults {
        total: results
            .pagination
            .and_then(|pagination| pagination.items)
            .unwrap_or(releases.len() as i64),
        releases,
    }))
}

/// Look up a Discogs release
///
/// With its tracklist as Discogs has it, labels, formats, genres and
/// barcodes. When a Release is linked to it, what was fetched is kept as
/// that Release's snapshot.
#[utoipa::path(
    get,
    path = "/api/discogs/releases/{id}",
    tag = "discogs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The release's Discogs ID."), LookupParams),
    responses(
        (status = OK, description = "The release.", body = Release),
        (
            status = BAD_REQUEST,
            description = "There is no Collection `collection_id`.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "Discogs has no such release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "No Collection is linked to Discogs (or `collection_id`'s isn't), or \
                its token can't be used: the server has no secret key, or it doesn't open.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "Discogs failed, refused the token, or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_discogs_release(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<LookupParams>,
) -> Result<Json<Release>, ApiError> {
    if id <= 0 {
        return Err(ApiError::NotFound);
    }
    let token = discogs::accounts::token_for(&state, &user, params.collection_id).await?;
    let fetched = state.discogs.release(&token, id).await?;
    let mut release = Release::from(&fetched.parsed);
    if let Some(&release_id) = discogs::linked(&state.db, &[id]).await?.get(&id) {
        match discogs::keep(&state.db, release_id, id, &fetched.raw).await {
            Ok(_) => {
                release.release_id = Some(release_id);
                // Its master too (#860), as every fetch of a linked release.
                if let Some((master_id, master)) =
                    discogs::fetch_master(&state.discogs, &token, &fetched.parsed).await
                {
                    crate::snapshots::store_discogs_master(
                        &state.db,
                        release_id,
                        master_id,
                        &master.raw,
                    )
                    .await?;
                }
            }
            // Deleted meanwhile: nothing to keep it for.
            Err(ApiError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Json(release))
}
