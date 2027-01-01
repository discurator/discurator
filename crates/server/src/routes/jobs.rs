//! `/api/jobs`: planning file operations in a Media library, previewing the
//! plan (the dry run), executing it on the library's Agent, and reading back
//! how it went, for signed-in Users. Only an Administrator plans, executes,
//! stops or retries a job here (`auth::Admin`); the jobs the server plans
//! itself, such as retags after a catalogue edit, need no one. A list of jobs keeps itself current
//! from `job_changed` events (`GET /api/events`), which say where a job is
//! and how far it has got.

use crate::openapi::routes;
use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
};
use discurator_protocol::{Command, JobId};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, User},
    connections::SendError,
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    jobs::{
        self, Cancelling, Job, JobFilter, JobKind, JobLogEntry, JobPage, JobResults, JobSummary,
        NewJob, PLAN_MAX_BYTES, RESULTS_LIMIT_MAX,
        planner::{self, PlanStep},
    },
    media_libraries,
    stopped::StoppedBy,
};

/// The largest body `POST /api/jobs` reads. The steps come to about the
/// plan they make (paths relative to the root rather than absolute), so a
/// plan at [`PLAN_MAX_BYTES`] fits with room for whitespace; one over the
/// plan limit is refused once planned, with a message saying by how much.
pub const BODY_MAX_BYTES: usize = PLAN_MAX_BYTES + (1 << 20);

pub fn router() -> OpenApiRouter<AppState> {
    let planning = OpenApiRouter::new()
        .routes(routes!(list_jobs, create_job))
        .layer(DefaultBodyLimit::max(BODY_MAX_BYTES));
    OpenApiRouter::new()
        .merge(planning)
        .routes(routes!(get_job))
        .routes(routes!(get_job_results))
        .routes(routes!(get_job_log))
        .routes(routes!(execute_job))
        .routes(routes!(cancel_job))
        .routes(routes!(retry_job))
}

/// What to plan.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "media_library_id": 1,
    "steps": [
        {"op": "mkdir", "path": "Utada Hikaru/1999 - First Love"},
        {"op": "write_sidecar", "path": "Utada Hikaru/1999 - First Love/notes.txt",
         "content": {"base64": "aGVsbG8="}},
    ],
}))]
pub struct JobInput {
    /// The library the operations are in. Its Agent carries them out.
    pub media_library_id: i64,
    /// What to do, in order, with paths relative to the library's root.
    pub steps: Vec<PlanStep>,
}

/// List jobs
///
/// Jobs, newest first, without their plans, results or logs (get a job and
/// its log for those). `state=queued&state=running` lists the jobs not
/// finished yet; `corrupted=true` finds the jobs that stopped because
/// writing tags or a cover would have changed a file's audio.
///
/// To keep a list current, subscribe to `GET /api/events` first: each
/// `job_changed` carries the job's state, progress, `cancel_requested` and
/// `corrupted`, enough to update its row, and its kind, Agent and library,
/// enough to tell whether a job not on the page belongs in the list (fetch
/// the page again then).
#[utoipa::path(
    get,
    path = "/api/jobs",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(JobFilter),
    responses(
        (status = OK, description = "A page of jobs.", body = JobPage),
        (status = BAD_REQUEST, description = "A parameter is malformed or out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_jobs(
    _user: User,
    State(state): State<AppState>,
    Query(filter): Query<JobFilter>,
) -> Result<Json<JobPage>, ApiError> {
    Ok(Json(jobs::list(&state.db, &filter).await?))
}

/// Plan a job
///
/// Plans the steps in a Media library: the answer is the job, `planned`,
/// whose `operations` are the dry run: exactly what its Agent will be sent,
/// with absolute paths, the folders the planner makes first, and what each
/// operation expects to find. Nothing is sent to the Agent until the job is
/// executed.
///
/// A plan has at most 10,000 operations, which come to at most 12 MiB as
/// JSON (covers and sidecars in base64, and tag values, all count): the
/// Agent gets it in one message.
#[utoipa::path(
    post,
    path = "/api/jobs",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    request_body = JobInput,
    responses(
        (status = CREATED, description = "The job, planned.", body = Job),
        (
            status = BAD_REQUEST,
            description = "A step can't be planned (the message says which and why), or there \
                           is no such library, or it has too many operations.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows another, whose files are to be changed instead.", body = ErrorBody),
        (
            status = PAYLOAD_TOO_LARGE,
            description = "The plan, or the request body, is over the size limit.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The library's Agent doesn't allow its root, so nothing may be \
                           written there.",
            body = ErrorBody,
        ),
    ),
)]
async fn create_job(
    Admin(user): Admin,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<JobInput>,
) -> Result<(StatusCode, Json<Job>), ApiError> {
    let library = media_libraries::get(&state.db, input.media_library_id)
        .await?
        .ok_or_else(|| {
            ApiError::BadRequest(format!(
                "there is no Media library {}",
                input.media_library_id
            ))
        })?;
    let operations = planner::plan(&state.db, &library, &input.steps).await?;
    let change = jobs::create(
        &state.db,
        NewJob {
            kind: JobKind::Manual,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by: Some(user.id),
        },
        false,
    )
    .await?;
    tracing::info!(
        job = change.job_id,
        library = library.id,
        operations = change.total,
        user = user.id,
        "planned a job"
    );
    state.events.publish(change.event());
    Ok((
        StatusCode::CREATED,
        Json(load(&state, change.job_id).await?),
    ))
}

/// Get a job
///
/// The job with its plan, where it is, and how each operation it has
/// carried out ended. Its log is `GET /api/jobs/{id}/log`.
///
/// The plan can be large (covers and sidecars inline, up to 12 MiB), and it
/// never changes once the job is planned: to follow a running job, fetch it
/// once, then `GET /api/jobs/{id}/results` on each `job_changed`.
#[utoipa::path(
    get,
    path = "/api/jobs/{id}",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id.")),
    responses(
        (status = OK, description = "The job.", body = Job),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
    ),
)]
async fn get_job(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Job>, ApiError> {
    Ok(Json(load(&state, id).await?))
}

/// Which results of a job to answer.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct JobResultsQuery {
    /// Only the results of the operations after this one (an index into
    /// the plan): the last one already fetched, to follow a running job.
    pub after: Option<u32>,
    /// How many results to answer at most, 0 to 1,000; 1,000 if left out.
    /// `0` answers only the job.
    pub limit: Option<u32>,
}

/// Follow a job's results
///
/// The job without its plan (as a list has it: where it is, how far it
/// has got, why it failed), and how its operations ended, in order: every
/// one so far, or with `after` only those after that operation. To follow
/// a running job, fetch this again on each of its `job_changed` events,
/// with `after` set to the last operation you have; the plan, which never
/// changes, needn't be fetched again.
///
/// At most `limit` results come at once: fewer means there are no more
/// yet. The job and its results are read together, so `job.done` counts
/// the results answered and those before them.
#[utoipa::path(
    get,
    path = "/api/jobs/{id}/results",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id."), JobResultsQuery),
    responses(
        (status = OK, description = "The job, and the results asked for.", body = JobResults),
        (status = BAD_REQUEST, description = "A parameter is malformed or out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
    ),
)]
async fn get_job_results(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<JobResultsQuery>,
) -> Result<Json<JobResults>, ApiError> {
    let limit = query.limit.unwrap_or(RESULTS_LIMIT_MAX);
    if limit > RESULTS_LIMIT_MAX {
        return Err(ApiError::BadRequest(format!(
            "limit is from 0 to {RESULTS_LIMIT_MAX}"
        )));
    }
    jobs::results(&state.db, id, query.after, limit)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Which lines of a job's log to answer.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct JobLogQuery {
    /// Only the lines after the one with this id: the last one already
    /// fetched, to follow a running job's log.
    pub after: Option<i64>,
}

/// Get a job's log
///
/// What happened to the job, for people, oldest first: planned, queued,
/// handed to its Agent, each operation that wasn't done and why, asked to
/// stop, and how it ended. A log is bounded: each line is at most 2 KiB
/// (longer ones are cut, ending in `…`), and a job keeps at most 100 lines
/// besides the one saying how it ended, the last kept saying that later
/// lines were left out. A `job_changed` event means there may be more.
#[utoipa::path(
    get,
    path = "/api/jobs/{id}/log",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id."), JobLogQuery),
    responses(
        (status = OK, description = "The log's lines, oldest first.", body = Vec<JobLogEntry>),
        (status = BAD_REQUEST, description = "A parameter is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
    ),
)]
async fn get_job_log(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<JobLogQuery>,
) -> Result<Json<Vec<JobLogEntry>>, ApiError> {
    jobs::log_lines(&state.db, id, query.after)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Execute a job
///
/// Queues a planned job for its Agent, which carries out exactly the
/// planned operations. An Agent that is offline gets it when it reconnects.
/// Each operation checks what it expects first, so a tree that has changed
/// since the plan was made fails the job at that operation, without
/// touching it. The library is checked again when the Agent is handed the
/// job, and a job that fails the check then fails without running.
#[utoipa::path(
    post,
    path = "/api/jobs/{id}/execute",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id.")),
    responses(
        (status = OK, description = "The job, queued, without its plan or results: what the list has of it.", body = JobSummary),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
        (status = CONFLICT, description = "The job isn't planned: it was executed or stopped already.", body = ErrorBody),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The job can't run in its library as it is now: the library was \
                           deleted, moved to another root or Agent since the job was planned \
                           (plan it again), its Agent no longer allows its root, or the job \
                           embeds a cover and the library doesn't embed them. The job stays \
                           planned.",
            body = ErrorBody,
        ),
    ),
)]
async fn execute_job(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobSummary>, ApiError> {
    let change = jobs::execute(&state.db, id).await?;
    tracing::info!(
        job = id,
        agent = change.agent_id,
        user = user.id,
        "queued a job"
    );
    state.events.publish(change.event());
    // Read before the nudge: once nudged, the Agent may take the job before
    // it is read, and the answer would say `running` rather than how the
    // job was executed.
    let job = summary(&state, id).await?;
    match state
        .connections
        .send(change.agent_id, Command::JobAvailable)
    {
        // Offline: it asks for its jobs when it reconnects.
        Ok(_) | Err(SendError::NotConnected) => {}
        // Stuck: it asks again when it gets to its other commands.
        Err(SendError::Backlogged) => {
            tracing::warn!(
                agent = change.agent_id,
                job = id,
                "couldn't nudge the Agent"
            )
        }
    }
    Ok(Json(job))
}

/// Stop a job
///
/// A planned or queued job is `cancelled` at once, whether its Agent is
/// online or not. A running one is asked to stop: its Agent is sent
/// `cancel_job` and stops after the operation it is in, and the job becomes
/// `cancelled` then (`cancel_requested` is true meanwhile, and asking again
/// sends the command again). A job is stopped in the middle of an operation
/// only when that sends a file from one Agent to another, or fetches it: what
/// has arrived is kept, and the job's Transfer carries on from there with
/// another job. One in another long operation (a big file copied to another
/// disk) stops when that ends.
///
/// If the running job's Agent isn't connected, nothing is running it any
/// more (an Agent stops its job when its connection ends), so it is
/// `cancelled` at once; the operation it was in may or may not have been
/// carried out, as its log says. If the Agent's connection ends before it
/// stops, the job is `cancelled` then, the same way.
#[utoipa::path(
    post,
    path = "/api/jobs/{id}/cancel",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id.")),
    responses(
        (status = OK, description = "The job, stopped or asked to stop, without its plan or results: what the list has of it.", body = JobSummary),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
        (status = CONFLICT, description = "The job has finished already.", body = ErrorBody),
    ),
)]
async fn cancel_job(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<JobSummary>, ApiError> {
    match jobs::cancel(&state.db, id, StoppedBy::User).await? {
        Cancelling::Cancelled(change) => {
            tracing::info!(job = id, user = user.id, "stopped a job");
            state.events.publish(change.event());
            crate::holdings::after_job(&state, change);
        }
        Cancelling::Requested(change) => {
            state.events.publish(change.event());
            match state
                .connections
                .send(change.agent_id, Command::CancelJob { job_id: JobId(id) })
            {
                Ok(_) => {
                    tracing::info!(job = id, user = user.id, "asked the Agent to stop a job");
                }
                // Not connected, so not running it: an Agent stops its job
                // when its connection ends, and a connection is out of the
                // registry before its end is recorded. End it here rather
                // than wait for that (which may have failed).
                Err(SendError::NotConnected) => {
                    tracing::info!(
                        job = id,
                        user = user.id,
                        "stopped a job whose Agent is offline"
                    );
                    for change in jobs::interrupt(&state.db, &[id], "its Agent was offline").await?
                    {
                        state.events.publish(change.event());
                        crate::holdings::after_job(&state, change);
                    }
                }
                // Asked again in the answer to its next job_progress.
                Err(error @ SendError::Backlogged) => {
                    tracing::warn!(job = id, agent = change.agent_id, %error, "couldn't ask the Agent to stop the job");
                }
            }
        }
    }
    Ok(Json(summary(&state, id).await?))
}

/// How to retry a job.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct RetryQuery {
    /// `false` to make the retry `planned`, for a dry run first; it is
    /// queued at once otherwise.
    pub queue: Option<bool>,
}

/// Retry a job
///
/// Make a new job of the failed or stopped job's kind, in its library,
/// with the rest of its plan: its operations from the first that wasn't
/// done on. That operation is carried out again; like every operation, it
/// checks first that the disk is as the plan expects, and is refused,
/// touching nothing, if it isn't. A file an earlier operation left is
/// expected as that operation reported it. The retry is queued for the
/// Agent at once, or with `queue=false` planned for a dry run first, and
/// says which job it retries (`retry_of`); that job says which retries it
/// (`retried_by`). A Holding's job is retried for the same Holding, and its
/// end settled as that job's would have been.
#[utoipa::path(
    post,
    path = "/api/jobs/{id}/retry",
    tag = "jobs",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The job's id."), RetryQuery),
    responses(
        (status = CREATED, description = "The retry, without its plan or results: what the list has of it.", body = JobSummary),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such job.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The job can't be retried: it isn't failed or stopped, it was \
                           retried already (retry the retry), it stopped where writing would \
                           have changed a file's audio, it had every operation done, its \
                           library is gone, the rest of it expects a file an earlier operation \
                           left without saying what it left, its Holding is gone, another job \
                           on its Holding's files hasn't ended, or its connection ended in the \
                           middle of an operation and its Agent, offline, hasn't said yet \
                           whether that operation happened. A Scan's, a dry run's and an \
                           Imported Rip check's are never retried: start those again with \
                           `POST /api/media-libraries/{id}/scans`, \
                           `POST /api/media-libraries/{id}/follow-dry-run` or \
                           `POST /api/holdings/{id}/check-rips`.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The job can't run in its library as it is now: the library moved \
                           to another root or Agent since the job was planned (plan it again), \
                           its Agent no longer allows its root, or the job embeds a cover and \
                           the library doesn't embed them.",
            body = ErrorBody,
        ),
    ),
)]
async fn retry_job(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<RetryQuery>,
) -> Result<(StatusCode, Json<JobSummary>), ApiError> {
    let queue = query.queue.unwrap_or(true);
    let retried = jobs::retry::retry(&state.db, id, Some(user.id), queue, |agent_id| {
        state.connections.is_online(agent_id)
    })
    .await?;
    let change = retried.change;
    tracing::info!(
        job = id,
        retry = change.job_id,
        user = user.id,
        queue,
        "retried a job"
    );
    state.events.publish(change.event());
    if let (Some(release_id), Some(media_library_id)) =
        (retried.release_id, change.media_library_id)
    {
        state
            .events
            .publish(crate::events::LiveEvent::HoldingsChanged {
                release_id,
                media_library_id,
            });
    }
    if let Some(rip_id) = retried.rip_id {
        crate::holdings::rip_changed(&state, rip_id).await?;
    }
    // Read before the nudge, as for executing.
    let job = summary(&state, change.job_id).await?;
    if queue {
        crate::holdings::nudge(&state, change.agent_id);
    }
    Ok((StatusCode::CREATED, Json(job)))
}

/// The job `id` as a list has it: not its plan, which can be megabytes of
/// covers, and which the caller has or can fetch once.
async fn summary(state: &AppState, id: i64) -> Result<JobSummary, ApiError> {
    Ok(jobs::results(&state.db, id, None, 0)
        .await?
        .ok_or(ApiError::NotFound)?
        .job)
}

async fn load(state: &AppState, id: i64) -> Result<Job, ApiError> {
    jobs::get(&state.db, id).await?.ok_or(ApiError::NotFound)
}
