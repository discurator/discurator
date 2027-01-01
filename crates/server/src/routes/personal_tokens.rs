//! `/api/me/tokens`: the signed-in User's personal API tokens, for their
//! scripts and other programs that aren't a browser.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{SessionUser, User},
    error::{ApiError, ErrorBody},
    extract::{self, Path},
    personal_tokens::{self, PersonalToken, Scopes},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_personal_tokens, create_personal_token))
        .routes(routes!(revoke_personal_token))
}

/// A personal API token to make.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewPersonalToken {
    /// What it is for. Unique among the User's tokens, ignoring case;
    /// trimmed, at most 100 characters.
    #[schema(example = "backup script")]
    name: String,
    /// Whether it may be used for the REST API. The default is `true`.
    #[serde(default = "yes")]
    api: bool,
    /// Whether it may be used for the MCP server (`/api/mcp`). The default
    /// is `false`. A token needs at least one of `api` and `mcp`.
    #[serde(default)]
    mcp: bool,
    /// Whether it may only read, through either: any method but GET and
    /// HEAD is refused, except the few POSTs that only read. The default is
    /// `false`.
    #[serde(default)]
    read_only: bool,
}

fn yes() -> bool {
    true
}

/// A personal API token with the token itself.
#[derive(Serialize, ToSchema)]
struct PersonalTokenWithToken {
    personal_token: PersonalToken,
    /// What the program sends, as `Authorization: Bearer <token>`. This is
    /// the only time it is shown: the server keeps only a hash. Lost, it
    /// can't be recovered; revoke it and make another.
    #[schema(example = "dsp_9h2Tq0vXbqzLk4rN1sWm8yPcE3aJ5uDf7gHi6oRtYwZ")]
    token: String,
}

/// List the signed-in User's personal API tokens
///
/// Without the tokens themselves, which only their creation shows.
#[utoipa::path(
    get,
    path = "/api/me/tokens",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Their tokens, by name.", body = Vec<PersonalToken>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_personal_tokens(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<PersonalToken>>, ApiError> {
    Ok(Json(personal_tokens::list(&state.db, user.id).await?))
}

/// Create a personal API token
///
/// For a script, an MCP client or another program to act as the signed-in
/// User: within its Token scopes it can do whatever they can, until it is
/// revoked. The scopes are `api` (the REST API, by default), `mcp` (the MCP
/// server) and `read_only`, and never change: a wider token is a new one.
/// The response holds the token, which is shown only this once. Only a
/// signed-in browser can make one, so a token can't make another.
#[utoipa::path(
    post,
    path = "/api/me/tokens",
    tag = "users",
    security(("session" = [])),
    request_body = NewPersonalToken,
    responses(
        (status = CREATED, description = "The new token.", body = PersonalTokenWithToken),
        (
            status = BAD_REQUEST,
            description = "The name is empty or too long, or the token would have neither the API \
                           nor the MCP scope.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The request was authenticated with a personal API token.",
            body = ErrorBody,
        ),
        (status = CONFLICT, description = "They have a token with that name.", body = ErrorBody),
    ),
)]
async fn create_personal_token(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    extract::Json(new): extract::Json<NewPersonalToken>,
) -> Result<(StatusCode, Json<PersonalTokenWithToken>), ApiError> {
    let scopes = Scopes {
        api: new.api,
        mcp: new.mcp,
        read_only: new.read_only,
    };
    let (personal_token, token) =
        personal_tokens::create(&state.db, user.id, &new.name, scopes).await?;
    tracing::info!(
        user = user.id,
        personal_token = personal_token.id,
        scopes = scopes.describe(),
        "created a personal API token"
    );
    Ok((
        StatusCode::CREATED,
        Json(PersonalTokenWithToken {
            personal_token,
            token: token.into_string(),
        }),
    ))
}

/// Revoke a personal API token
///
/// It stops working at once, even when it is the token this request was sent
/// with.
#[utoipa::path(
    delete,
    path = "/api/me/tokens/{id}",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The token's id.")),
    responses(
        (status = NO_CONTENT, description = "The token is revoked."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "The signed-in User has no such token.",
            body = ErrorBody,
        ),
    ),
)]
async fn revoke_personal_token(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !personal_tokens::revoke(&state.db, user.id, id).await? {
        return Err(ApiError::NotFound);
    }
    tracing::info!(
        user = user.id,
        personal_token = id,
        "revoked a personal API token"
    );
    Ok(StatusCode::NO_CONTENT)
}
