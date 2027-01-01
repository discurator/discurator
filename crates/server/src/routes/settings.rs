//! `/api/settings`: the server's settings, which every User may read and
//! only an Administrator may change.

use crate::openapi::routes;
use axum::{Json, extract::State};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, User},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract,
    settings::{self, ServerSettings},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(get_settings, put_settings))
}

/// The server's settings
///
/// For every User, so Settings › MCP can show everyone whether the MCP
/// server is on.
#[utoipa::path(
    get,
    path = "/api/settings",
    tag = "settings",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The settings.", body = ServerSettings),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn get_settings(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<ServerSettings>, ApiError> {
    Ok(Json(settings::get(&state.db).await?))
}

/// Change the server's settings
///
/// The whole object, every setting given. It takes effect at the next
/// request, and a change publishes `settings_changed`. Only an Administrator
/// may change them.
#[utoipa::path(
    put,
    path = "/api/settings",
    tag = "settings",
    security(("session" = []), ("personal_token" = [])),
    request_body = ServerSettings,
    responses(
        (status = OK, description = "The settings, changed.", body = ServerSettings),
        (status = BAD_REQUEST, description = "A setting is missing or unknown.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
    ),
)]
async fn put_settings(
    Admin(user): Admin,
    State(state): State<AppState>,
    extract::Json(new): extract::Json<ServerSettings>,
) -> Result<Json<ServerSettings>, ApiError> {
    let before = settings::put(&state.db, new).await?;
    if before != new {
        tracing::info!(
            user = user.id,
            mcp_enabled = new.mcp_enabled,
            mcp_raw_api = new.mcp_raw_api,
            "changed the server's settings"
        );
        state.events.publish(LiveEvent::SettingsChanged);
    }
    Ok(Json(new))
}
