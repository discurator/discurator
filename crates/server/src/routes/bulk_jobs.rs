//! Bulk jobs (#503, #80): one action on many Holdings of a Media library,
//! surveyed and planned as a dry run first, then executed as one job per
//! Holding (`bulk`). Administrator-only (`auth::Admin`).

use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::Admin,
    bulk::{
        self, BulkItem, BulkItemPage, BulkItemSort, BulkJob, ItemFilter, ItemState, NewBulkJob,
    },
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    listing::Order,
    openapi::routes,
    work_filters::StartedBy,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_media_library_bulk_jobs, create_bulk_job))
        .routes(routes!(list_bulk_jobs))
        .routes(routes!(get_bulk_job))
        .routes(routes!(list_bulk_job_items))
        .routes(routes!(get_bulk_job_item))
        .routes(routes!(execute_bulk_job))
        .routes(routes!(cancel_bulk_job))
}

/// Start a bulk job on a library's Holdings
///
/// Stores one item per Holding, in the order given, and queues the
/// surveys of their folders (`bulk_survey` jobs of read-only `survey`
/// operations): what is in each folder that isn't the Holding's. As they
/// come back, each item is planned as its own job (the dry run), with the
/// files it would leave behind and what `left_behind` does with them; one
/// that can't be is skipped, saying why. Once none is surveying, the bulk
/// job is `planned`, nothing on the disk has changed, and
/// `POST /api/bulk-jobs/{id}/execute` carries it out. `bulk_job_changed`
/// says when it changes.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/bulk-jobs",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = NewBulkJob,
    responses(
        (status = CREATED, description = "The bulk job, surveying.", body = BulkJob),
        (status = BAD_REQUEST, description = "The body is malformed, there are no Holdings or too many, or one isn't the library's.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library, or the one to copy or move to, follows another, whose files are to be changed instead. (One that follows another can be verified, and copied from.)", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn create_bulk_job(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<NewBulkJob>,
) -> Result<(StatusCode, Json<BulkJob>), ApiError> {
    let bulk = bulk::create(&state, id, &input, Some(user.id)).await?;
    Ok((StatusCode::CREATED, Json(bulk)))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct BulkJobListQuery {
    /// 1 to 100; default 20.
    limit: Option<i64>,
}

/// List a library's bulk jobs
///
/// Newest first.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/bulk-jobs",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), BulkJobListQuery),
    responses(
        (status = OK, description = "Its bulk jobs.", body = Vec<BulkJob>),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn list_media_library_bulk_jobs(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<BulkJobListQuery>,
) -> Result<Json<Vec<BulkJob>>, ApiError> {
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 100".to_owned()));
    }
    Ok(Json(bulk::list(&state.db, id, limit).await?))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct BulkJobsQuery {
    /// Only those with a Holding whose folder (as it was when the bulk job
    /// was made, or as it is now) or Release's title (its Original or a
    /// Variant) contains this, or whose Media library's name, or the
    /// library's it copies, moves or restores to or from, does, ignoring case
    /// and accents (#1233).
    q: Option<String>,
    /// Only this library's.
    media_library_id: Option<i64>,
    /// Only those in, or copying, moving or restoring to or from, a library
    /// of this Agent's (#1233).
    agent_id: Option<i64>,
    /// Only those started by any of these; repeat for several (#1233).
    #[serde(default)]
    #[param(inline)]
    started_by: Vec<StartedBy>,
    /// `true` for those not ended (surveying, planned, executing, running),
    /// `false` for those ended (finished, cancelled); every one without it.
    active: Option<bool>,
    /// `true` for those that finished with a Holding not done, failed or
    /// refused; `false` for every other one, those not ended included.
    failed: Option<bool>,
    /// `desc`, the default, for the newest first, `asc` for the oldest
    /// (#1233).
    #[param(inline)]
    order: Option<Order>,
    /// 1 to 100; default 50.
    limit: Option<i64>,
    offset: Option<i64>,
}

/// List bulk jobs
///
/// Every library's, or one's, newest first unless `order` says otherwise,
/// a page at a time: Jobs › Bulk jobs (#524).
#[utoipa::path(
    get,
    path = "/api/bulk-jobs",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(BulkJobsQuery),
    responses(
        (status = OK, description = "A page of bulk jobs, and how many match.", body = bulk::BulkJobPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
    ),
)]
async fn list_bulk_jobs(
    _admin: Admin,
    State(state): State<AppState>,
    Query(query): Query<BulkJobsQuery>,
) -> Result<Json<bulk::BulkJobPage>, ApiError> {
    let limit = query.limit.unwrap_or(50);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 100".to_owned()));
    }
    let offset = query.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let filter = bulk::BulkJobFilter {
        q: query.q,
        library_id: query.media_library_id,
        agent_id: query.agent_id,
        started_by: query.started_by,
        order: query.order,
        active: query.active,
        failed: query.failed,
        limit,
        offset,
    };
    Ok(Json(bulk::list_all(&state.db, &filter).await?))
}

/// Get a bulk job
///
/// Its state, and counts of its items: how many are surveying, planned,
/// skipped, refused, cancelled, or have jobs queued, running, succeeded or
/// failed; and over the planned ones, how many of the Holdings' files move
/// and how many files that aren't theirs are left, brought along or
/// trashed.
#[utoipa::path(
    get,
    path = "/api/bulk-jobs/{id}",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The bulk job's id.")),
    responses(
        (status = OK, description = "The bulk job.", body = BulkJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such bulk job.", body = ErrorBody),
    ),
)]
async fn get_bulk_job(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<BulkJob>, ApiError> {
    bulk::get(&state.db, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct BulkItemQuery {
    /// Only items whose folder, as it was or as planned, contains this,
    /// ignoring case and accents (#1233).
    q: Option<String>,
    /// Only items in these states; repeat for several.
    #[serde(default)]
    #[param(inline)]
    state: Vec<ItemState>,
    /// Only items that leave something behind: as planned, or as their
    /// job found when it kept a folder.
    #[serde(default)]
    left_behind: bool,
    /// Only items whose job or Transfer failed, or was stopped by itself
    /// while the bulk job went on.
    #[serde(default)]
    failed: bool,
    /// What to sort by (#1233). In the bulk job's own order by default.
    #[serde(default)]
    #[param(inline)]
    sort: BulkItemSort,
    #[serde(default)]
    #[param(inline)]
    order: Order,
    /// 1 to 500; default 100.
    limit: Option<i64>,
    #[serde(default)]
    offset: i64,
}

/// List a bulk job's items
///
/// In order unless `sort` says otherwise, each with its plan once planned: the folder it moves from and
/// to, the first few of its own files' moves (`move_count` says how many),
/// and every file in the folders it leaves that isn't the Holding's, with
/// what becomes of it (`left`, `brought` with `to`, or `trashed`; `why` it
/// is left despite the choice). Once its job has run, `kept` lists each
/// folder the job kept because something is still in it, and what.
#[utoipa::path(
    get,
    path = "/api/bulk-jobs/{id}/items",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The bulk job's id."), BulkItemQuery),
    responses(
        (status = OK, description = "A page of its items.", body = BulkItemPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such bulk job.", body = ErrorBody),
    ),
)]
async fn list_bulk_job_items(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<BulkItemQuery>,
) -> Result<Json<BulkItemPage>, ApiError> {
    let limit = query.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    if query.offset < 0 {
        return Err(ApiError::BadRequest("offset is 0 or more".to_owned()));
    }
    let filter = ItemFilter {
        states: query.state,
        left_behind: query.left_behind,
        failed: query.failed,
        q: query.q,
        sort: query.sort,
        order: query.order,
        limit,
        offset: query.offset,
        all_moves: false,
    };
    Ok(Json(bulk::items(&state.db, id, &filter).await?))
}

/// Get one item of a bulk job
///
/// As in the list, with every one of its own files' moves.
#[utoipa::path(
    get,
    path = "/api/bulk-jobs/{id}/items/{position}",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The bulk job's id."),
        ("position" = i32, Path, description = "The item's position, from 0."),
    ),
    responses(
        (status = OK, description = "The item.", body = BulkItem),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such bulk job, or item.", body = ErrorBody),
    ),
)]
async fn get_bulk_job_item(
    _admin: Admin,
    State(state): State<AppState>,
    Path((id, position)): Path<(i64, i32)>,
) -> Result<Json<BulkItem>, ApiError> {
    if position < 0 {
        return Err(ApiError::NotFound);
    }
    Ok(Json(bulk::item(&state.db, id, position).await?))
}

/// Execute a bulk job
///
/// Makes each planned item into a job of its own, queued, in order, in
/// the background: one job per Holding, so a disconnect costs one
/// Holding's work. Each is checked again first, and refused (saying why)
/// if its Holding changed since the dry run. A restart carries on where it
/// stopped.
#[utoipa::path(
    post,
    path = "/api/bulk-jobs/{id}/execute",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The bulk job's id.")),
    responses(
        (status = ACCEPTED, description = "The bulk job, executing.", body = BulkJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such bulk job.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't planned: still surveying, executed already, or stopped.", body = ErrorBody),
    ),
)]
async fn execute_bulk_job(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<BulkJob>), ApiError> {
    let bulk = bulk::execute(&state, id).await?;
    Ok((StatusCode::ACCEPTED, Json(bulk)))
}

/// Stop a bulk job
///
/// What hasn't started won't: its surveys, the items not yet made into
/// jobs, and their jobs still queued. A Holding's job already running
/// finishes. A copy's, move's or restore's Transfers that haven't finished
/// stop too, and what they had placed goes to the trash, but for files put
/// back in a Holding that is there. A move whose Holding has switched
/// libraries finishes, and a failed Transfer stays, to be retried or stopped
/// by itself. What is done stays done.
#[utoipa::path(
    post,
    path = "/api/bulk-jobs/{id}/cancel",
    tag = "bulk_jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The bulk job's id.")),
    responses(
        (status = OK, description = "The bulk job, stopped.", body = BulkJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such bulk job.", body = ErrorBody),
        (status = CONFLICT, description = "It is stopped already, or nothing of it is left to stop.", body = ErrorBody),
    ),
)]
async fn cancel_bulk_job(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<BulkJob>, ApiError> {
    Ok(Json(bulk::cancel(&state, id).await?))
}
