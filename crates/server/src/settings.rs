//! Server settings (#460): what an Administrator changes for the whole server
//! in the web app (Settings › MCP) or on the command line (`discurator-server
//! settings …`), kept in the database rather than the configuration, so
//! changing one needs no restart and no change to the deployment.
//!
//! They are one row of `server_settings`, with a typed column each, so a
//! later setting is a column. Every User may read them (`GET /api/settings`)
//! and only an Administrator may change them (`PUT /api/settings`), which
//! publishes `settings_changed`. The row is read where a setting matters, on
//! every request, so a change takes effect at the next one: it is one row by
//! its primary key, cheaper than keeping a cache in step across the command
//! line and the server.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

/// The server's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ServerSettings {
    /// Whether the MCP server (`/api/mcp`) answers. Off, it refuses every
    /// request with 403 `mcp_disabled`; tokens keep their scopes and work
    /// again once it is on.
    pub mcp_enabled: bool,
    /// Whether the MCP server offers `api_request`, which makes any REST
    /// call, to tokens with both the API and MCP scopes. For testing.
    pub mcp_raw_api: bool,
}

/// The settings as they are now. Before anything has changed them, the
/// defaults, which the migration's row holds.
pub async fn get(db: &PgPool) -> Result<ServerSettings, sqlx::Error> {
    sqlx::query_as!(
        ServerSettings,
        "SELECT mcp_enabled, mcp_raw_api FROM server_settings WHERE one"
    )
    .fetch_one(db)
    .await
}

/// Replace the settings with `settings`, and return what they were.
pub async fn put(db: &PgPool, settings: ServerSettings) -> Result<ServerSettings, sqlx::Error> {
    sqlx::query_as!(
        ServerSettings,
        r#"
        UPDATE server_settings AS new SET mcp_enabled = $1, mcp_raw_api = $2
        FROM server_settings AS old
        WHERE new.one AND old.one
        RETURNING old.mcp_enabled, old.mcp_raw_api
        "#,
        settings.mcp_enabled,
        settings.mcp_raw_api,
    )
    .fetch_one(db)
    .await
}
