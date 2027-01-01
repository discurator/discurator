//! `/api/me/discogs`: the signed-in User's Discogs connection through
//! OAuth (#86), `discogs::connections`. Connecting is a round trip through
//! Discogs in the browser: `POST …/connect` answers Discogs' authorize page,
//! and Discogs sends the browser back to `GET …/callback`, which finishes
//! and redirects to the web app's Settings › Discogs.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Redirect,
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs::connections::{self, ConnectionState},
    error::{ApiError, ErrorBody},
    extract::Query,
};

/// Where the callback sends the browser back to, with `?discogs=` saying
/// how it went.
pub const SETTINGS_PATH: &str = "/settings/discogs";

/// The callback's path, which Discogs is told to send the browser back to.
pub const CALLBACK_PATH: &str = "/api/me/discogs/callback";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_discogs_connection, disconnect_discogs))
        .routes(routes!(connect_discogs))
        .routes(routes!(finish_discogs_connection))
}

/// The signed-in User's Discogs connection
///
/// Their connected account and the Collections linked through it, and
/// whether this server can connect one at all.
#[utoipa::path(
    get,
    path = "/api/me/discogs",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The connection, if any.", body = ConnectionState),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn get_discogs_connection(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<ConnectionState>, ApiError> {
    Ok(Json(connections::get(&state, &user).await?))
}

/// Where to send the browser to connect a Discogs account.
#[derive(Debug, Serialize, ToSchema)]
pub struct DiscogsAuthorize {
    /// Discogs' page where the User lets this server use their account.
    /// Discogs then sends the browser back to `/api/me/discogs/callback`.
    #[schema(example = "https://www.discogs.com/oauth/authorize?oauth_token=abc")]
    pub authorize_url: String,
}

/// Where browsers reach this server: the OIDC redirect URL's origin, or,
/// without a provider (the dev sign-in), the browser's own `Origin` (a dev
/// proxy such as Vite's changes the `Host`), else the request's `Host`.
fn origin(state: &AppState, headers: &HeaderMap) -> Result<String, ApiError> {
    if let Some(provider) = &state.auth.oidc {
        return Ok(provider.origin());
    }
    if let Some(origin) = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| url::Url::parse(value).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
    {
        return Ok(origin.origin().ascii_serialization());
    }
    crate::web::origin(state, headers)
        .ok_or_else(|| ApiError::BadRequest("the request has no Host".to_owned()))
}

/// Connect a Discogs account
///
/// Asks Discogs for a request token, and answers its authorize page for the
/// browser to go to. For a signed-in browser: Discogs sends it back to
/// `/api/me/discogs/callback`, which needs the session.
#[utoipa::path(
    post,
    path = "/api/me/discogs/connect",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Where to send the browser.", body = DiscogsAuthorize),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "This server has no Discogs app, or no secret key.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "Discogs refused the app, failed, or couldn't be reached.",
            body = ErrorBody,
        ),
    ),
)]
async fn connect_discogs(
    user: User,
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<DiscogsAuthorize>, ApiError> {
    let callback = format!("{}{CALLBACK_PATH}", origin(&state, &headers)?);
    let authorize_url = connections::start(&state, &user, &callback).await?;
    Ok(Json(DiscogsAuthorize { authorize_url }))
}

/// What Discogs sends the browser back with.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct CallbackQuery {
    /// The request token, when the User let the app in.
    oauth_token: Option<String>,
    /// The verifier, with it.
    oauth_verifier: Option<String>,
    /// The request token, when the User said no.
    denied: Option<String>,
}

/// Finish connecting a Discogs account
///
/// Where Discogs sends the browser back. Trades the request token and the
/// verifier for the access token, asks Discogs whose account it is, keeps
/// the connection, and redirects to Settings › Discogs with
/// `?discogs=connected`, or `denied` when the User said no, or
/// `failed&message=…` when it couldn't be finished.
#[utoipa::path(
    get,
    path = "/api/me/discogs/callback",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    params(CallbackQuery),
    responses(
        (
            status = SEE_OTHER,
            description = "Back to Settings › Discogs, saying how it went.",
            headers(("Location" = String, description = "`/settings/discogs?discogs=…`.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn finish_discogs_connection(
    user: User,
    State(state): State<AppState>,
    Query(query): Query<CallbackQuery>,
) -> Redirect {
    let back = |outcome: &str, message: Option<String>| {
        let mut url = format!("{SETTINGS_PATH}?discogs={outcome}");
        if let Some(message) = message {
            url.push_str("&message=");
            url.push_str(
                &url::form_urlencoded::byte_serialize(message.as_bytes()).collect::<String>(),
            );
        }
        Redirect::to(&url)
    };
    if let Some(token) = query.denied {
        return match connections::denied(&state, &user, &token).await {
            Ok(()) => back("denied", None),
            Err(error) => back("failed", Some(error.to_string())),
        };
    }
    let (Some(token), Some(verifier)) = (query.oauth_token, query.oauth_verifier) else {
        return back(
            "failed",
            Some("Discogs sent the browser back without a token and verifier".to_owned()),
        );
    };
    match connections::finish(&state, &user, &token, &verifier).await {
        Ok(_) => back("connected", None),
        Err(error) => {
            tracing::info!(user = user.id, error = %error, "a Discogs account wasn't connected");
            back("failed", Some(error.to_string()))
        }
    }
}

/// The Collections a disconnect left to be linked again.
#[derive(Debug, Serialize, ToSchema)]
pub struct DiscogsDisconnected {
    /// By name. Their links stay, but can't reach Discogs until linked
    /// again.
    pub collections: Vec<connections::LinkedCollection>,
}

/// Disconnect a Discogs account
///
/// Forgets the signed-in User's connection. The Collections linked through
/// it keep their links but can't use them until they are linked again.
/// Nothing changes on Discogs: revoke the app there to stop it for good.
#[utoipa::path(
    delete,
    path = "/api/me/discogs",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Disconnected.", body = DiscogsDisconnected),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn disconnect_discogs(
    user: User,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<DiscogsDisconnected>), ApiError> {
    let collections = connections::disconnect(&state, &user).await?;
    Ok((StatusCode::OK, Json(DiscogsDisconnected { collections })))
}
