//! The AccurateRip drive offset list (`crate::drive_offsets`): whether there
//! is one, and fetching it anew, which only an Administrator may do
//! (`auth::Admin`). Neither route hands out the list or the page: they are
//! AccurateRip's, "All Rights Reserved" (#431).

use crate::openapi::routes;
use axum::{Json, extract::State};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, User},
    drive_offsets::{DriveOffsetStatus, FetchError, page},
    drives,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_drive_offset_list))
        .routes(routes!(fetch_drive_offset_list))
}

/// Get the drive offset list's state
///
/// Whether the server has AccurateRip's drive offset list, which Drives'
/// read offsets are looked up in, where it came from, when it was fetched
/// and how many drive models it has; and where it is kept, which says
/// whether an Administrator can fetch it. Never the list itself.
#[utoipa::path(
    get,
    path = "/api/drive-offsets",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The list's state.", body = DriveOffsetStatus),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn get_drive_offset_list(
    _user: User,
    State(state): State<AppState>,
) -> Json<DriveOffsetStatus> {
    Json(state.drive_offsets.status())
}

/// Fetch the drive offset list from AccurateRip
///
/// Fetches <https://www.accuraterip.com/driveoffsets.htm> for this server's
/// own use, writes it as `drive-offsets.tsv` in the data directory and uses
/// it at once: every Drive's read offset is looked up again, as its
/// Agent's next report would, overrides kept, and each Drive that changed
/// gets `drive_changed`. It is fetched only when asked. A page that is too
/// big, or has too few drives to be the list, changes nothing, nor does any
/// other failure: the list in use stays.
#[utoipa::path(
    post,
    path = "/api/drive-offsets/fetch",
    tag = "drives",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The new list's state.", body = DriveOffsetStatus),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The list is the configuration's own file (`drive_offsets`), or there is no data directory to keep it in.", body = ErrorBody),
        (status = PAYLOAD_TOO_LARGE, description = "AccurateRip's page is over 16 MB, so it isn't the list.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "AccurateRip couldn't be reached, answered with an error, or its page didn't have the list's thousands of drives.", body = ErrorBody),
        (status = GATEWAY_TIMEOUT, description = "AccurateRip didn't answer in time.", body = ErrorBody),
    ),
)]
async fn fetch_drive_offset_list(
    _admin: Admin,
    State(state): State<AppState>,
) -> Result<Json<DriveOffsetStatus>, ApiError> {
    let list = state.drive_offsets.fetch().await.map_err(api_error)?;
    for (drive_id, agent_id) in drives::look_up_again(&state.db, &list).await? {
        state
            .events
            .publish(LiveEvent::DriveChanged { drive_id, agent_id });
    }
    Ok(Json(state.drive_offsets.status()))
}

fn api_error(error: FetchError) -> ApiError {
    let message = match &error {
        FetchError::Configured | FetchError::Nowhere => {
            return ApiError::Unprocessable(error.to_string());
        }
        FetchError::Page(page::Error::TooLarge) => return ApiError::TooLarge(error.to_string()),
        FetchError::Page(page::Error::TimedOut(_)) => {
            return ApiError::TimedOut {
                message: "AccurateRip didn't answer in time",
                source: error.into(),
            };
        }
        FetchError::Page(page::Error::Unreachable(_)) => "AccurateRip couldn't be reached",
        FetchError::Page(page::Error::Status(_)) => "AccurateRip answered with an error",
        FetchError::Page(page::Error::TooFew(_)) => {
            "AccurateRip's page has too few drives to be the list: has it changed? Nothing was changed"
        }
        FetchError::Page(page::Error::Insecure(_))
        | FetchError::Write(_)
        | FetchError::Parse(_) => {
            return ApiError::Internal(error.into());
        }
    };
    ApiError::Upstream {
        message,
        source: error.into(),
    }
}
