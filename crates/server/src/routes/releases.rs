//! `/api/releases`: listing, searching and editing Releases, each with its
//! Media and Tracks.
//!
//! A Release is edited as a whole: `POST` and `PUT` take it with every
//! Medium and Track, and their Artist credits inline, and store it in one
//! transaction. Media and Tracks have no endpoints of their own.
//!
//! A Release's `ETag` is its `revision`, quoted. `PUT` with `If-Match`
//! refuses (412) to replace a Release that has changed since that
//! revision, so two saves that start from the same Release can't both
//! succeed. Without `If-Match` it replaces whatever is there.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::holdings::retag;
use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    listing::{self, ReleaseListParams, VALUES_MAX},
    pressings::Pressings,
    releases::{self, Release, ReleaseInput, ReleaseListSummary, ReleasePage, ReleasesDeleted},
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_releases, create_release))
        .routes(routes!(release_summary))
        .routes(routes!(get_release, replace_release, delete_release))
        .routes(routes!(delete_releases))
        .routes(routes!(get_release_pressings))
        .routes(routes!(get_release_sleeve_type))
}

/// Which Collection a new Copy would be in.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SleeveTypeParams {
    /// Its Discogs account's Sleeve Type options are what is suggested,
    /// when it is linked to one that has the field. Left out, the
    /// packaging's own name.
    collection_id: Option<i64>,
}

/// The Sleeve type a Release's Packaging suggests
#[derive(Debug, Serialize, ToSchema)]
struct SuggestedSleeveType {
    /// Its Collection's Discogs account's Sleeve Type option for the
    /// Release's Packaging, or the packaging's own name; `null` when the
    /// Release has no Packaging, or it is `none` or `other`.
    #[schema(example = "CD: Digipak")]
    sleeve_type: Option<String>,
}

/// The Sleeve type a new Copy of the Release would have
///
/// What the Release's Packaging suggests for a Copy in `collection_id`
/// (#866), for the Add flow and the Copy forms to fill in. Only a
/// suggestion: a Copy made without a Sleeve type has none.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/sleeve-type",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id."), SleeveTypeParams),
    responses(
        (status = OK, description = "The suggestion.", body = SuggestedSleeveType),
        (status = BAD_REQUEST, description = "A parameter isn't valid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such Release, or no Collection you may see.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_release_sleeve_type(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<SleeveTypeParams>,
) -> Result<Json<SuggestedSleeveType>, ApiError> {
    let mut conn = state.db.acquire().await?;
    let packaging = sqlx::query_scalar!(
        r#"SELECT packaging AS "packaging: crate::packaging::Packaging" FROM releases WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    let options = match params.collection_id {
        None => Vec::new(),
        Some(collection_id) => {
            crate::collections::access(&mut conn, &user, collection_id, false)
                .await?
                .filter(|level| crate::access::permits(*level, crate::access::Action::View))
                .ok_or(ApiError::NotFound)?;
            crate::copies::sleeve_type_options(&mut conn, &[collection_id])
                .await?
                .remove(&collection_id)
                .unwrap_or_default()
        }
    };
    Ok(Json(SuggestedSleeveType {
        sleeve_type: crate::packaging::sleeve_type(packaging, &options),
    }))
}

/// Which Copy's Discs to show beside the pressing identifiers.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct PressingsParams {
    /// A Copy of the Release: its Discs' Pressing details, and which of the
    /// identifiers each agrees with.
    copy_id: Option<i64>,
}

/// The Discogs release's pressing identifiers
///
/// The matrix/runout and SID code identifiers of the Discogs release the
/// Release is linked to, from its newest Snapshot (#865), so a Copy's
/// Pressing details can be read beside them. Empty when the Release isn't
/// linked to Discogs, or no Snapshot was fetched. With `copy_id`, that
/// Copy's Discs, each saying which identifiers it agrees with: equal,
/// ignoring case and whitespace, and each line of a matrix on its own.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/pressings",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id."), PressingsParams),
    responses(
        (status = OK, description = "The identifiers, and the Copy's Discs.", body = Pressings),
        (status = BAD_REQUEST, description = "A parameter isn't valid.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such Release, or no Copy of it you may see.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_release_pressings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<PressingsParams>,
) -> Result<Json<Pressings>, ApiError> {
    Ok(Json(
        crate::pressings::of(&state.db, &user, id, params.copy_id).await?,
    ))
}

/// List, filter and search Releases
///
/// Each Release without its tracklist or notes, but with how many Media and
/// Tracks it has. Every filter given must hold. Ties are broken by title,
/// then by id, so pages don't overlap.
#[utoipa::path(
    get,
    path = "/api/releases",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(ReleaseListParams),
    responses(
        (status = OK, description = "A page of Releases, and how many match.", body = ReleasePage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_releases(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ReleaseListParams>,
) -> Result<Json<ReleasePage>, ApiError> {
    Ok(Json(listing::releases(&state.db, &user, params).await?))
}

/// Which Collections to summarise the Releases of.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ReleaseSummaryParams {
    /// Releases with a Copy in this Collection, and those Copies. Repeat for
    /// any of several. Left out, every Release, and the Copies in every
    /// Collection the User may see, as in the list.
    #[serde(default)]
    #[param(style = Form, explode)]
    collection_id: Vec<i64>,
}

/// Summarise Releases
///
/// How many Releases there are (with a Copy in the Collections asked for),
/// how many Copies of them, and how many the list's "not linked to
/// MusicBrainz" and "without a Copy ripped" filters keep, for the Release
/// list's summary line.
#[utoipa::path(
    get,
    path = "/api/releases/summary",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(ReleaseSummaryParams),
    responses(
        (status = OK, description = "The summary.", body = ReleaseListSummary),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn release_summary(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ReleaseSummaryParams>,
) -> Result<Json<ReleaseListSummary>, ApiError> {
    if params.collection_id.len() > VALUES_MAX {
        return Err(ApiError::BadRequest(format!(
            "collection_id is given more than {VALUES_MAX} times"
        )));
    }
    Ok(Json(
        listing::release_summary(&state.db, &user, &params.collection_id).await?,
    ))
}

/// Create a Release
///
/// With all its Media and Tracks, and their Artist credits, in one request.
/// Media and Tracks are new, so they have no ids.
#[utoipa::path(
    post,
    path = "/api/releases",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    request_body = ReleaseInput,
    responses(
        (
            status = CREATED,
            description = "The new Release.",
            body = Release,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "A field is invalid, positions aren't 1 to n, a Medium or Track has \
                an id, or a credit names an Artist that doesn't exist.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Release has that MusicBrainz or Discogs release ID.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn create_release(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<ReleaseInput>,
) -> Result<(StatusCode, WithETag, Json<Release>), ApiError> {
    let release = releases::create(&state.db, &input).await?;
    tracing::info!(release = release.id, user = user.id, "created a Release");
    state.events.publish(LiveEvent::ReleaseChanged {
        release_id: release.id,
    });
    Ok((StatusCode::CREATED, etag(release.revision), Json(release)))
}

/// Get a Release
///
/// With its Media and their Tracks in position order, and every Artist
/// credit filled in. A Track whose `artist_credit` is `null` is credited
/// like the Release.
#[utoipa::path(
    get,
    path = "/api/releases/{id}",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (
            status = OK,
            description = "The Release.",
            body = Release,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn get_release(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<Release>), ApiError> {
    let release = releases::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((etag(release.revision), Json(release)))
}

/// Replace a Release
///
/// Everything about the Release becomes what the body says, so a field
/// left out is cleared. Give each Medium and Track you keep the `id` it
/// has, so it stays the same Medium or Track (a Track may move to another
/// Medium); one without an `id` is new; and one the Release has that the
/// body leaves out is deleted.
///
/// Send the `ETag` of the Release the edit started from as `If-Match`, and
/// the save is refused if anyone has changed the Release since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/releases/{id}",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Release this edit started \
                from. Without it, or with `*`, the Release is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = ReleaseInput,
    responses(
        (
            status = OK,
            description = "The Release, changed.",
            body = Release,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "A field is invalid, positions aren't 1 to n, an id isn't one of the \
                Release's Media or Tracks, or a credit names an Artist that doesn't exist.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Release has that MusicBrainz or Discogs release ID, or the \
                body leaves out a Medium that Copies have Discs of.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Release has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_release(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<ReleaseInput>,
) -> Result<(WithETag, Json<Release>), ApiError> {
    let allowed = if_match(&headers)?;
    let release = releases::replace(&state.db, &user, id, &input, Expected::from(&allowed))
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(release = id, user = user.id, "changed a Release");
    state
        .events
        .publish(LiveEvent::ReleaseChanged { release_id: id });
    retag::changed(&state, retag::Changed::Release(id));
    Ok((etag(release.revision), Json(release)))
}

/// Delete a Release
///
/// With its Media and Tracks. Not while it has Copies: delete them first.
#[utoipa::path(
    delete,
    path = "/api/releases/{id}",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = NO_CONTENT, description = "The Release is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (status = CONFLICT, description = "The Release has Copies.", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_release(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let deleted = releases::delete(&state.db, &user, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(release = id, user = user.id, "deleted a Release");
    // Its images went with it; their files go once nothing else uses them.
    crate::images::collect_quietly(&state).await;
    state
        .events
        .publish(LiveEvent::ReleaseDeleted { release_id: id });
    for media_library_id in deleted.following {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id: id,
            media_library_id,
        });
        crate::following::changed(&state, media_library_id);
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Releases to delete.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"release_ids": [12, 40]}))]
struct DeleteReleasesInput {
    /// 1 to 1,000 Releases' ids.
    release_ids: Vec<i64>,
    /// `true` changes nothing: the answer is what deleting them would do
    /// now, so a page can say how many can't be deleted before asking.
    #[serde(default)]
    dry_run: bool,
}

/// Delete several Releases
///
/// Deletes those of the Releases that have neither Copies nor files in Media
/// libraries (Holdings), with their Media and Tracks, in one transaction. It
/// leaves the others as they are, listing them and why: a Release whose
/// Copies the User can't see is left too. No file in a Media library is
/// touched. Ids with no Release are skipped. With `dry_run`, nothing changes
/// and the answer is what it would do. One undo of its Change set brings them
/// all back.
#[utoipa::path(
    post,
    path = "/api/releases/delete",
    tag = "releases",
    security(("session" = []), ("personal_token" = [])),
    request_body = DeleteReleasesInput,
    responses(
        (status = OK, description = "Which were deleted, and which were left and why.", body = ReleasesDeleted),
        (status = BAD_REQUEST, description = "No ids, or more than 1,000.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn delete_releases(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<DeleteReleasesInput>,
) -> Result<Json<ReleasesDeleted>, ApiError> {
    super::check_picked(&input.release_ids, "Releases")?;
    let done = releases::delete_many(&state.db, &user, &input.release_ids, input.dry_run).await?;
    if input.dry_run {
        return Ok(Json(done));
    }
    tracing::info!(
        user = user.id,
        deleted = done.deleted.len(),
        kept = done.kept.len(),
        "deleted Releases"
    );
    if !done.deleted.is_empty() {
        // Their images went with them; their files go once nothing else uses
        // them.
        crate::images::collect_quietly(&state).await;
    }
    for &release_id in &done.deleted {
        state
            .events
            .publish(LiveEvent::ReleaseDeleted { release_id });
    }
    Ok(Json(done))
}
