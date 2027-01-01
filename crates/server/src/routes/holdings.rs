//! `/api/holdings` and `/api/releases/{id}/holdings`: the files of Releases
//! in Media libraries; and `/api/rips/{id}/finish` and `…/discard`, what
//! becomes of a Rip's staged files. Holdings are made by finishing Rips,
//! never through this API directly, and removed through it by a job.
//! Finishing or discarding a Rip is for any signed-in User; removing,
//! renaming, verifying a Holding, fixing its tags or writing its ReplayGain
//! is for an Administrator
//! (`auth::Admin`).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    access::Action,
    auth::{Admin, User},
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    following::restorable::{self, Restorable},
    holdings::{
        self, Holding,
        finish::{self, FinishInput, Finishing},
        list::{HoldingIds, HoldingListParams, HoldingPage, HoldingSummary},
        rename, replay_gain, retag, verify,
    },
    rips,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_release_holdings))
        .routes(routes!(list_release_restorable))
        .routes(routes!(get_holding, remove_holding))
        .routes(routes!(finish_rip))
        .routes(routes!(discard_rip))
        .routes(routes!(verify_holding))
        .routes(routes!(check_holding_rips))
        .routes(routes!(list_media_library_holdings))
        .routes(routes!(list_media_library_holding_ids))
        .routes(routes!(media_library_holding_summary))
        .routes(routes!(rename_holding))
        .routes(routes!(write_holding_replay_gain))
        .routes(routes!(fix_holding_tags))
}

/// List a Release's Holdings
///
/// Its files in each Media library, by library and number, each file with
/// its Track, the Rip it came from and its hashes, as its Agent last
/// reported them.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/holdings",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = OK, description = "The Release's Holdings.", body = Vec<Holding>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn list_release_holdings(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Holding>>, ApiError> {
    Ok(Json(holdings::list_of_release(&state.db, id).await?))
}

/// List what only Mirrors have of a Release
///
/// The Release's files that a Mirror has, or has in its trash until
/// `kept_until`, and that the library it follows has no longer. They aren't
/// Holdings of the Release; `POST /api/media-libraries/{id}/restores` makes
/// one of them again. None for a Release whose files are where they were.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/restorable",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = OK, description = "What Mirrors have of it, by folder.", body = Vec<Restorable>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn list_release_restorable(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Restorable>>, ApiError> {
    Ok(Json(restorable::of_release(&state, id).await?))
}

/// Get a Holding
#[utoipa::path(
    get,
    path = "/api/holdings/{id}",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = OK, description = "The Holding.", body = Holding),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
    ),
)]
async fn get_holding(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Holding>, ApiError> {
    Ok(Json(holdings::get(&state.db, id).await?))
}

/// The job that removes a Holding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Removing {
    pub job_id: i64,
}

/// Remove a Holding
///
/// Plans and queues the job that moves the Holding's files to its
/// library's trash (`.discurator-trash/<when planned>/`, where they stay
/// until the trash is emptied) and removes the folders that leaves empty.
/// The Holding stays, with the job among its `pending_job_ids`, until the
/// job has left it with no files; then it is forgotten. A job that fails
/// part way (a file changed since the server last saw it, say) leaves the
/// files it didn't trash, and removing again carries on. The job's
/// progress is `job_changed`, and the Holding going is `holdings_changed`.
#[utoipa::path(
    delete,
    path = "/api/holdings/{id}",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = Removing),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "A job for the Holding (finishing a Rip into it, writing its cover, removing it) hasn't ended yet; or its library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn remove_holding(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<Removing>), ApiError> {
    let job_id = holdings::remove::remove(&state, id, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(Removing { job_id })))
}

/// Finish a staged Rip
///
/// Plans and queues the job that tags the Rip's staged files from its
/// Release, names them with the library's patterns and moves them into a
/// Holding: `new` (a new Holding, or the Release's Holding in the library
/// that doesn't have the Disc's Medium yet), `replace` (the Holding named,
/// whose files of the same Tracks go to the library's trash) or
/// `alongside` (another Holding beside the Release's others). Accurate and
/// Secure Rips that can only go one way are finished as `new` without
/// asking; this is for the rest. The job's progress is `job_changed`; the
/// cover follows in a job of its own once it has succeeded.
#[utoipa::path(
    post,
    path = "/api/rips/{id}/finish",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Rip's id.")),
    request_body = FinishInput,
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = Finishing),
        (status = BAD_REQUEST, description = "The body isn't a way to finish.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Rip, or the Holding to replace isn't one of the Release's in the library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Rip has no staged files (finished or discarded already), a job \
                           is on them already, `new` would go where the Release has the Disc's \
                           Medium already (replace or alongside instead), a job is putting the \
                           Medium's files into that Holding already, another file is where one \
                           would go, or the library follows another.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "A staged file isn't of a Track of the Disc's Medium (the tracklist \
                           doesn't match the disc), the library's Agent doesn't allow its root, \
                           or its patterns name two of the Tracks the same.",
            body = ErrorBody,
        ),
    ),
)]
async fn finish_rip(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<FinishInput>,
) -> Result<(StatusCode, Json<Finishing>), ApiError> {
    rips::require(&state.db, &user, id, Action::Edit).await?;
    let finishing = finish::finish(&state, id, input, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(finishing)))
}

/// The job that discards a Rip's staged files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Discarding {
    pub job_id: i64,
}

/// Discard a staged Rip
///
/// Plans and queues the job that moves the Rip's staged files to the
/// library's trash. The Rip's record stays, and can be deleted once they
/// are gone.
#[utoipa::path(
    post,
    path = "/api/rips/{id}/discard",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Rip's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = Discarding),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Rip.", body = ErrorBody),
        (status = CONFLICT, description = "The Rip has no staged files, or a job is on them already.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn discard_rip(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<Discarding>), ApiError> {
    rips::require(&state.db, &user, id, Action::Edit).await?;
    let job_id = finish::discard(&state, id, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(Discarding { job_id })))
}

/// A job planned and queued for a Holding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingJob {
    pub job_id: i64,
}

/// Rename a Holding's files
///
/// Plans and queues the job that moves the Holding's files where the
/// library's patterns name them now (`paths_out_of_date`): each track to
/// the path its Track renders to, the cover sidecar along with the folder,
/// and the folders that leaves empty removed. The Holding takes its new
/// folder at once, which reserves it.
#[utoipa::path(
    post,
    path = "/api/holdings/{id}/rename",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = HoldingJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "Its paths are up to date, a job on its files hasn't ended yet, another Holding in the library has the folder its files would go to (or one inside or around it), or the moves can't be planned; or its library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's patterns name two of its Tracks alike, or the library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn rename_holding(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<HoldingJob>), ApiError> {
    let job_id = rename::rename(&state, id, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(HoldingJob { job_id })))
}

/// Verify a Holding's files
///
/// Plans and queues the job that hashes every file the server knows in the
/// Holding on the disk. As it ends, each file's `verified` says what was
/// found: `intact`, `changed` (other tags or pictures, the same audio),
/// `audio_changed` or `missing`, and the job's log names each file that
/// isn't intact. The server keeps the hashes it had either way.
#[utoipa::path(
    post,
    path = "/api/holdings/{id}/verify",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = HoldingJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "The Holding has no files, or a job on its files hasn't ended yet.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn verify_holding(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<HoldingJob>), ApiError> {
    let job_id = verify::verify(&state, id, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(HoldingJob { job_id })))
}

/// List a Media library's Holdings
///
/// Every Holding of the library that matches the filters, a page at a
/// time, each with its Release, folder, files and formats, whether its
/// tags differ and its paths are out of date, its Verdict, and the Copy its
/// files are (or that it is a Holding only). Holdings aren't a
/// Collection's, so every signed-in User sees them; a Copy in a Collection
/// the User may not see is left out of its row.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/holdings",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), HoldingListParams),
    responses(
        (status = OK, description = "A page of them.", body = HoldingPage),
        (status = BAD_REQUEST, description = "The query is malformed: a limit out of range, or a format that isn't one.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn list_media_library_holdings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<HoldingListParams>,
) -> Result<Json<HoldingPage>, ApiError> {
    Ok(Json(
        holdings::list::list(&state, &user, id, &params).await?,
    ))
}

/// List the ids of a Media library's Holdings
///
/// Every Holding that matches the same filters as the list, in its order,
/// without paging: what "all that match" selects for a bulk job.
/// `limit` and `offset` are ignored.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/holdings/ids",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), HoldingListParams),
    responses(
        (status = OK, description = "Their ids.", body = HoldingIds),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn list_media_library_holding_ids(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<HoldingListParams>,
) -> Result<Json<HoldingIds>, ApiError> {
    Ok(Json(holdings::list::ids(&state, &user, id, &params).await?))
}

/// Count a Media library's Holdings
///
/// How many there are, their size, and how many are in each state the list
/// filters by: tags differ, paths out of date, Suspect, no Rip, not
/// verified, and Holding only. One pass over the library, so it costs about
/// as much as a list filtered on tags differ.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/holdings/summary",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (status = OK, description = "The counts.", body = HoldingSummary),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn media_library_holding_summary(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<HoldingSummary>, ApiError> {
    Ok(Json(holdings::list::summary(&state, &user, id).await?))
}

/// Check a Holding's files for its Imported Rips
///
/// Plans and queues the job that checks the lossless files of each of the
/// Holding's Media against its disc again, as confirming the Found album it
/// was made from did (#501): each track decoded, its CRCs compared with the
/// album's rip log, and its AccurateRip and CTDB checksums looked up. Each
/// Medium checked gets a new Imported Rip; the Holding's `rip_checks` say
/// how each went.
#[utoipa::path(
    post,
    path = "/api/holdings/{id}/check-rips",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = HoldingJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "No Scan found the Holding, or none of its Media has lossless files of every Track; or its library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn check_holding_rips(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<HoldingJob>), ApiError> {
    let job_id = crate::scans::imported::plan_again(&state, id).await?;
    Ok((StatusCode::ACCEPTED, Json(HoldingJob { job_id })))
}

/// Fix a Holding's tags
///
/// Plans and queues the job that rewrites the tags of each of the
/// Holding's track files whose tags aren't what the Release gives them
/// (`tags_differ`), as a catalogue edit would: the catalogue's fields, in
/// the library's tag Variant preferences, keeping every other comment. The
/// Agent checks that each file's audio is left as it was.
#[utoipa::path(
    post,
    path = "/api/holdings/{id}/fix-tags",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The job is queued.", body = HoldingJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "Its tags are what the Release gives them already, or a job on its files hasn't ended yet; or its library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn fix_holding_tags(
    Admin(_): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<HoldingJob>), ApiError> {
    let holding = holdings::get(&state.db, id).await?;
    if !holding.pending_job_ids.is_empty() {
        return Err(ApiError::Conflict(
            "a Job on the Holding's files hasn't ended yet: fix its tags once it has".to_owned(),
        ));
    }
    match retag::retag(&state, id).await? {
        Some(job_id) => Ok((StatusCode::ACCEPTED, Json(HoldingJob { job_id }))),
        None => Err(ApiError::Conflict(
            "the Holding's tags are what the Release gives them already".to_owned(),
        )),
    }
}

/// Write ReplayGain into a Holding's tracks
///
/// Plans and queues the job that measures the loudness of the Holding's
/// tracks on its Agent (`holding_loudness`: EBU R 128, as ReplayGain 2.0
/// measures it, with the Holding as the album). Once it succeeds, the
/// server plans and queues another (`holding_replay_gain`) that writes
/// `REPLAYGAIN_TRACK_GAIN`, `…_TRACK_PEAK`, `…_ALBUM_GAIN` and
/// `…_ALBUM_PEAK` into each, against a reference of -18 LUFS. The answer
/// is the first job.
#[utoipa::path(
    post,
    path = "/api/holdings/{id}/replay-gain",
    tag = "holdings",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Holding's id.")),
    responses(
        (status = ACCEPTED, description = "The measuring job is queued.", body = HoldingJob),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Holding.", body = ErrorBody),
        (status = CONFLICT, description = "The Holding has no FLAC track files, or a job on its files hasn't ended yet; or its library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn write_holding_replay_gain(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<HoldingJob>), ApiError> {
    let job_id = replay_gain::measure(&state, id, Some(user.id)).await?;
    Ok((StatusCode::ACCEPTED, Json(HoldingJob { job_id })))
}
