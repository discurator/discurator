//! `GET /healthz`: whether the server is up and can reach its database.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::Serialize;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::AppState;

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(healthz))
}

/// The server's health.
#[derive(Serialize, ToSchema)]
struct Health {
    /// `ok` when the server can serve requests.
    status: HealthStatus,
    /// The server's version.
    #[schema(example = "1.0.0")]
    version: &'static str,
    /// Whether the database answers.
    database: HealthStatus,
}

#[derive(Clone, Copy, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
enum HealthStatus {
    Ok,
    Unavailable,
}

/// Health check
///
/// Whether the server is up and can reach its database. Needs no
/// authentication; meant for load balancers and container health checks.
#[utoipa::path(
    get,
    path = "/healthz",
    tag = "health",
    responses(
        (status = OK, description = "The server and its database are up.", body = Health),
        (status = SERVICE_UNAVAILABLE, description = "The database doesn't answer.", body = Health),
    ),
)]
async fn healthz(State(state): State<AppState>) -> (StatusCode, Json<Health>) {
    let database_ok = sqlx::query_scalar!(r#"SELECT 1 AS "one!""#)
        .fetch_one(&state.db)
        .await
        .is_ok();
    let (code, status) = if database_ok {
        (StatusCode::OK, HealthStatus::Ok)
    } else {
        (StatusCode::SERVICE_UNAVAILABLE, HealthStatus::Unavailable)
    };
    let health = Health {
        status,
        version: crate::VERSION,
        database: status,
    };
    (code, Json(health))
}
