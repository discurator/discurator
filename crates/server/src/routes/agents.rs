//! `/api/agents`: registering and managing Agents, for signed-in Users; and
//! `/api/agent/self`, for an Agent itself, with its token.
//!
//! Every signed-in User sees the Agents; only an Administrator registers,
//! changes or deletes one or regenerates its token (`auth::Admin`).

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    agents::{self, Agent, AgentChanges, AuthenticatedAgent, NewAgent},
    auth::{Admin, User},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    token::Plaintext,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_agents, register_agent))
        .routes(routes!(get_agent, update_agent, delete_agent))
        .routes(routes!(regenerate_agent_token))
        .routes(routes!(agent_self))
}

/// An Agent to register.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct AgentRegistration {
    /// Unique, ignoring case; trimmed, at most 100 characters.
    #[schema(example = "kitchen-pc")]
    name: String,
    /// Whether it has Drives to rip with.
    #[serde(default)]
    can_rip: bool,
    /// Whether Media libraries can live on its machine.
    #[serde(default)]
    can_host_media_libraries: bool,
}

/// What to change about an Agent. Leave out a field to keep it as it is.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct AgentUpdate {
    /// Unique, ignoring case; trimmed, at most 100 characters.
    #[schema(nullable = false)]
    name: Option<String>,
    /// Whether it has Drives to rip with.
    #[schema(nullable = false)]
    can_rip: Option<bool>,
    /// Whether Media libraries can live on its machine.
    #[schema(nullable = false)]
    can_host_media_libraries: Option<bool>,
    /// `false` makes the server refuse the Agent's token until it is `true`
    /// again.
    #[schema(nullable = false)]
    enabled: Option<bool>,
}

/// An Agent with its newly generated token.
#[derive(Serialize, ToSchema)]
struct AgentWithToken {
    agent: Agent,
    /// What the Agent authenticates with, as `Authorization: Bearer
    /// <token>`. This is the only time it is shown: the server keeps only a
    /// hash. Lost, it can only be regenerated.
    #[schema(example = "dsa_9h2Tq0vXbqzLk4rN1sWm8yPcE3aJ5uDf7gHi6oRtYwZ")]
    token: String,
}

impl AgentWithToken {
    fn new((agent, token): (Agent, Plaintext)) -> Self {
        Self {
            agent,
            token: token.into_string(),
        }
    }
}

/// List Agents
#[utoipa::path(
    get,
    path = "/api/agents",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every Agent, by name.", body = Vec<Agent>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_agents(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<Agent>>, ApiError> {
    let agents = agents::list(&state.db).await?;
    Ok(Json(
        agents
            .into_iter()
            .map(|agent| presence(&state, agent))
            .collect(),
    ))
}

/// Register an Agent
///
/// The Agent starts enabled. The response holds its token, which is shown
/// only this once.
#[utoipa::path(
    post,
    path = "/api/agents",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    request_body = AgentRegistration,
    responses(
        (status = CREATED, description = "The new Agent and its token.", body = AgentWithToken),
        (status = BAD_REQUEST, description = "The name is empty or too long.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = CONFLICT, description = "Another Agent has that name.", body = ErrorBody),
    ),
)]
async fn register_agent(
    Admin(user): Admin,
    State(state): State<AppState>,
    extract::Json(registration): extract::Json<AgentRegistration>,
) -> Result<(StatusCode, Json<AgentWithToken>), ApiError> {
    let new = NewAgent {
        name: registration.name,
        can_rip: registration.can_rip,
        can_host_media_libraries: registration.can_host_media_libraries,
    };
    let created = agents::create(&state.db, new).await?;
    state.events.publish(LiveEvent::AgentChanged {
        agent_id: created.0.id,
    });
    tracing::info!(agent = created.0.id, user = user.id, "registered an Agent");
    Ok((StatusCode::CREATED, Json(AgentWithToken::new(created))))
}

/// Get an Agent
#[utoipa::path(
    get,
    path = "/api/agents/{id}",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Agent's id.")),
    responses(
        (status = OK, description = "The Agent.", body = Agent),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Agent.", body = ErrorBody),
    ),
)]
async fn get_agent(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Agent>, ApiError> {
    agents::get(&state.db, id)
        .await?
        .map(|agent| Json(presence(&state, agent)))
        .ok_or(ApiError::NotFound)
}

/// Change an Agent
///
/// Rename it, change its capabilities, or enable or disable it. A disabled
/// Agent's token is refused, and works again once it is enabled.
#[utoipa::path(
    patch,
    path = "/api/agents/{id}",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Agent's id.")),
    request_body = AgentUpdate,
    responses(
        (status = OK, description = "The Agent, changed.", body = Agent),
        (status = BAD_REQUEST, description = "The name is empty or too long.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Agent.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Agent has that name, or it would stop hosting Media \
                           libraries while it has some.",
            body = ErrorBody,
        ),
    ),
)]
async fn update_agent(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(update): extract::Json<AgentUpdate>,
) -> Result<Json<Agent>, ApiError> {
    let changes = AgentChanges {
        name: update.name,
        can_rip: update.can_rip,
        can_host_media_libraries: update.can_host_media_libraries,
        enabled: update.enabled,
    };
    let agent = agents::update(&state.db, id, changes)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !agent.enabled {
        state.connections.revoke(id);
    }
    state
        .events
        .publish(LiveEvent::AgentChanged { agent_id: id });
    tracing::info!(
        agent = agent.id,
        user = user.id,
        enabled = agent.enabled,
        "changed an Agent"
    );
    Ok(Json(presence(&state, agent)))
}

/// Delete an Agent
///
/// Its token stops working at once, and its connection is closed. An Agent
/// with Media libraries can't be deleted: delete or move them first.
#[utoipa::path(
    delete,
    path = "/api/agents/{id}",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Agent's id.")),
    responses(
        (status = NO_CONTENT, description = "The Agent is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Agent.", body = ErrorBody),
        (status = CONFLICT, description = "The Agent has Media libraries.", body = ErrorBody),
    ),
)]
async fn delete_agent(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    agents::delete(&state.db, id).await?;
    state.connections.revoke(id);
    state
        .events
        .publish(LiveEvent::AgentChanged { agent_id: id });
    tracing::info!(agent = id, user = user.id, "deleted an Agent");
    Ok(StatusCode::NO_CONTENT)
}

/// Regenerate an Agent's token
///
/// The old token stops working at once, and the connection made with it is
/// closed. The response holds the new one, which is shown only this once.
#[utoipa::path(
    post,
    path = "/api/agents/{id}/token",
    tag = "agents",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Agent's id.")),
    responses(
        (status = OK, description = "The Agent and its new token.", body = AgentWithToken),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Agent.", body = ErrorBody),
    ),
)]
async fn regenerate_agent_token(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<AgentWithToken>, ApiError> {
    let regenerated = agents::regenerate_token(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    state.connections.revoke(id);
    state
        .events
        .publish(LiveEvent::AgentChanged { agent_id: id });
    tracing::info!(agent = id, user = user.id, "regenerated an Agent's token");
    Ok(Json(AgentWithToken::new(regenerated)))
}

/// The authenticated Agent
///
/// For an Agent to check its token: its own record, with `last_seen_at`
/// set to now.
#[utoipa::path(
    get,
    path = "/api/agent/self",
    tag = "agents",
    security(("agent_token" = [])),
    responses(
        (status = OK, description = "The Agent the token belongs to.", body = Agent),
        (
            status = UNAUTHORIZED,
            description = "No token, or one that isn't any Agent's current token.",
            body = ErrorBody,
        ),
        (status = FORBIDDEN, description = "The Agent is disabled.", body = ErrorBody),
    ),
)]
async fn agent_self(
    AuthenticatedAgent(agent): AuthenticatedAgent,
    State(state): State<AppState>,
) -> Json<Agent> {
    Json(presence(&state, agent))
}

/// `agent`, `online` if it is connected now. A disabled Agent's connection
/// is on its way out, so it never counts.
fn presence(state: &AppState, mut agent: Agent) -> Agent {
    agent.online = agent.enabled && state.connections.is_online(agent.id);
    agent
}
