//! The Drives the Agents report (`crate::drives`): listing an Agent's, a
//! Drive's history of read rates, and naming a Drive, overriding its read
//! offset or changing its read settings, or having its features detected
//! again, which only an Administrator may do (`auth::Admin`).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, User},
    drives::{self, C2Mode, Drive, DriveCache, DriveChanges, ReadRates},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_agent_drives))
        .routes(routes!(get_drive, update_drive))
        .routes(routes!(get_drive_read_rates))
        .routes(routes!(detect_drive))
}

/// What to change about a Drive. Leave out a field to keep it as it is, and
/// set it to `null` to clear it.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DriveUpdate {
    /// What to call it: trimmed, at most 100 characters. Blank or `null`
    /// clears it.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<String>, example = "Top bay")]
    name: Option<Option<String>>,
    /// The read offset to rip with, in samples, between -10000 and 10000,
    /// instead of the looked-up one. `null` goes back to the looked-up one.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<i32>, example = 6)]
    offset_override: Option<Option<i32>>,
    /// The read speed to ask the drive for before every pass: `max`,
    /// `drive`, `full`, `none`, or times 1× from 1 to 370 (`48` or `48x`).
    /// It can't be `null`: `max` is the default.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<String>, example = "max")]
    read_speed: Option<Option<String>>,
    /// The percent of the Drive's usual rate, from 1 to 100, under which a
    /// pass is slow. `null` doesn't go by the history.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<i16>, example = 70)]
    slow_below_percent: Option<Option<i16>>,
    /// The lower limit where the Drive has no usual rate yet, in times 1× at
    /// the start of the disc: above 0, at most 370. `null` finds nothing
    /// slow there.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<f64>, example = 4.0)]
    slow_below_times: Option<Option<f64>>,
    /// How the Agent treats the Drive's cache (#815): `{"mode": "detect"}`
    /// (the default), `{"mode": "none"}`, or `{"mode": "size", "kib": 4096}`.
    /// It can't be `null`.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<DriveCache>)]
    cache: Option<Option<DriveCache>>,
    /// Whether the Agent uses the Drive's C2 pointers: `detect` (the
    /// default) or `off`. It can't be `null`.
    #[serde(default, deserialize_with = "extract::given")]
    #[schema(value_type = Option<C2Mode>)]
    c2: Option<Option<C2Mode>>,
}

/// List an Agent's Drives
///
/// Every Drive the Agent has reported, present ones first. A Drive its
/// latest report left out is kept, `present: false`, with what was last
/// known about it.
#[utoipa::path(
    get,
    path = "/api/agents/{id}/drives",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Agent's id.")),
    responses(
        (status = OK, description = "The Agent's Drives.", body = Vec<Drive>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Agent.", body = ErrorBody),
    ),
)]
async fn list_agent_drives(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Drive>>, ApiError> {
    drives::list(&state.db, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Get a Drive
#[utoipa::path(
    get,
    path = "/api/drives/{id}",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    responses(
        (status = OK, description = "The Drive.", body = Drive),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
    ),
)]
async fn get_drive(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Drive>, ApiError> {
    drives::get(&state.db, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Get a Drive's read rates
///
/// What its latest Rips measured where the disc was clean, by band of the
/// disc: each band's median rate, and whether enough Rips measured it to
/// be the Drive's usual rate there. The Agent judges a pass slow by the
/// usual rate, and by `slow_below_times` where there is none.
#[utoipa::path(
    get,
    path = "/api/drives/{id}/read-rates",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    responses(
        (status = OK, description = "The Drive's read rates.", body = ReadRates),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
    ),
)]
async fn get_drive_read_rates(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ReadRates>, ApiError> {
    let drive = drives::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut db = state.db.acquire().await?;
    Ok(Json(drives::read_rates(&mut db, drive.id).await?))
}

/// Change a Drive
///
/// Name it, override its read offset, or change its read settings. The
/// override is kept beside the looked-up offset, which stays visible as
/// `looked_up_offset`; `offset` is the override while there is one. The
/// read settings go to the Agent with the next Rip.
#[utoipa::path(
    patch,
    path = "/api/drives/{id}",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    request_body = DriveUpdate,
    responses(
        (status = OK, description = "The Drive, changed.", body = Drive),
        (
            status = BAD_REQUEST,
            description = "The name is too long, the offset or a read setting out of bounds.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
    ),
)]
async fn update_drive(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(update): extract::Json<DriveUpdate>,
) -> Result<Json<Drive>, ApiError> {
    if update.read_speed == Some(None) {
        return Err(ApiError::BadRequest(
            "a Drive always has a read speed: max is the default".to_owned(),
        ));
    }
    if update.cache == Some(None) || update.c2 == Some(None) {
        return Err(ApiError::BadRequest(
            "a Drive always has cache and C2 settings: detect is the default".to_owned(),
        ));
    }
    let changes = DriveChanges {
        name: update.name,
        offset_override: update.offset_override,
        read_speed: update.read_speed.flatten(),
        slow_below_percent: update.slow_below_percent,
        slow_below_times: update.slow_below_times,
        cache: update.cache.flatten(),
        c2: update.c2.flatten(),
    };
    let drive = drives::update(&state.db, id, changes)
        .await?
        .ok_or(ApiError::NotFound)?;
    state.events.publish(LiveEvent::DriveChanged {
        drive_id: drive.id,
        agent_id: drive.agent_id,
    });
    tracing::info!(
        drive = drive.id,
        user = user.id,
        offset = drive.offset,
        read_speed = drive.read_speed,
        slow_below_percent = drive.slow_below_percent,
        slow_below_times = drive.slow_below_times,
        cache = ?drive.cache,
        c2 = ?drive.c2,
        "changed a Drive"
    );
    Ok(Json(drive))
}

/// Detect a Drive's features again
///
/// Has the Drive's Agent detect its accurate stream, C2 pointers and cache
/// now, with the native engine, and waits for it, up to two minutes: it
/// reads the disc for some seconds. The features arrive as the Drive's
/// `features`, with a `drive_changed` event. Refused while the Drive has no
/// disc or rips, and by the Agent when it can't (the message says why).
#[utoipa::path(
    post,
    path = "/api/drives/{id}/detect",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Drive's id.")),
    responses(
        (status = ACCEPTED, description = "The Agent detected the features and sent them."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Drive.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Drive is absent, has no disc or rips, its Agent isn't connected, \
                or the Agent refused: the message is the Agent's.",
            body = ErrorBody,
        ),
        (status = GATEWAY_TIMEOUT, description = "The Agent didn't answer in time (`timed_out`).", body = ErrorBody),
    ),
)]
async fn detect_drive(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    tracing::info!(
        drive = id,
        user = user.id,
        "detecting a Drive's features again"
    );
    crate::rip_sessions::detect(&state, id).await?;
    Ok(StatusCode::ACCEPTED)
}
