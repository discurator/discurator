//! Signing in the Mac app (ADR 0013): it opens the server's own sign-in
//! page and gets a Device token back, through an authorization code with
//! PKCE (`auth::codes`).
//!
//! 1. The app opens `GET /api/auth/device/start` in its sign-in sheet
//!    (`ASWebAuthenticationSession`), with its challenge, its `discurator:`
//!    redirect and its device's name. The server checks them and sends the
//!    browser to the web app's consent page, `/device-sign-in`, which signs
//!    the User in first if they aren't.
//! 2. The page asks "Sign in the Mac app on <device> as <User>?". Allow
//!    posts `POST /api/auth/device/allow`, which issues a code and answers
//!    the redirect to send the browser to, with the code and `state`.
//!    Cancel sends it to the redirect with `error=access_denied`.
//! 3. The app catches the redirect and posts the code and its verifier to
//!    `POST /api/auth/device/token`, which answers the Device token.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode, response::Redirect};
use serde::{Deserialize, Serialize};
use url::form_urlencoded;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{
        SessionUser,
        codes::{self, Client},
    },
    error::{ApiError, ErrorBody},
    extract::{self, Query},
    personal_tokens::{self, PersonalToken},
};

/// The web app's consent page.
pub const CONSENT_PAGE: &str = "/device-sign-in";

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(start_device_sign_in))
        .routes(routes!(allow_device_sign_in))
        .routes(routes!(exchange_device_code))
}

/// A device sign-in as a native app starts it.
#[derive(Deserialize, IntoParams, ToSchema)]
#[into_params(parameter_in = Query)]
#[serde(deny_unknown_fields)]
struct DeviceSignIn {
    /// The PKCE challenge (RFC 7636): base64url, without padding, of the
    /// SHA-256 of a verifier only the app knows.
    #[param(example = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")]
    #[schema(example = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM")]
    code_challenge: String,
    /// `S256`, the only method. The default.
    code_challenge_method: Option<String>,
    /// Where the code goes: a `discurator:` URL.
    #[param(example = "discurator://signed-in")]
    #[schema(example = "discurator://signed-in")]
    redirect_uri: String,
    /// The device's name, as the consent page and the token's name show it
    /// (such as "Studio"). Trimmed, at most 80 characters.
    #[param(example = "Studio")]
    #[schema(example = "Studio")]
    device: String,
    /// Sent back with the code, unchanged, for the app to match the
    /// redirect to the sign-in it started.
    state: Option<String>,
}

impl DeviceSignIn {
    fn check(&self) -> Result<codes::Request, ApiError> {
        codes::Request::check(
            Client::MacApp,
            &self.device,
            &self.code_challenge,
            self.code_challenge_method.as_deref(),
            &self.redirect_uri,
        )
    }
}

/// Start signing in a native app
///
/// What a native app opens in its sign-in sheet. Checks the sign-in and
/// sends the browser to the web app's consent page, `/device-sign-in`, with
/// the same parameters, where the User signs in if they need to and allows
/// it. Navigate to it; don't fetch it.
#[utoipa::path(
    get,
    path = "/api/auth/device/start",
    tag = "auth",
    params(DeviceSignIn),
    responses(
        (status = SEE_OTHER, description = "Off to the consent page.",
            headers(("Location" = String, description = "`/device-sign-in` with the sign-in's \
                parameters."))),
        (status = BAD_REQUEST, description = "The challenge isn't S256, the redirect isn't a \
            `discurator:` URL, or the device's name is empty or too long.", body = ErrorBody),
    ),
)]
async fn start_device_sign_in(Query(sign_in): Query<DeviceSignIn>) -> Result<Redirect, ApiError> {
    let request = sign_in.check()?;
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("code_challenge", &request.code_challenge)
        .append_pair("redirect_uri", request.redirect_uri.as_str())
        .append_pair("device", &request.device);
    if let Some(state) = &sign_in.state {
        query.append_pair("state", state);
    }
    Ok(Redirect::to(&format!("{CONSENT_PAGE}?{}", query.finish())))
}

/// Where to send the browser once the User has allowed a sign-in.
#[derive(Serialize, ToSchema)]
struct DeviceSignInAllowed {
    /// The app's redirect, with the one-time `code` and the sign-in's
    /// `state`. The code expires in two minutes.
    #[schema(example = "discurator://signed-in?code=dsc_…&state=…")]
    redirect_to: String,
}

/// Allow a native app's sign-in
///
/// The consent page's Allow: issues a one-time code for the signed-in User,
/// bound to the sign-in's challenge, and answers the app's redirect with
/// it. Nothing is issued without it. Only a signed-in browser can allow a
/// sign-in, so a token can't make another.
#[utoipa::path(
    post,
    path = "/api/auth/device/allow",
    tag = "auth",
    security(("session" = [])),
    request_body = DeviceSignIn,
    responses(
        (status = OK, description = "Send the browser to `redirect_to`.",
            body = DeviceSignInAllowed),
        (status = BAD_REQUEST, description = "The challenge isn't S256, the redirect isn't a \
            `discurator:` URL, or the device's name is empty or too long.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The request was authenticated with a token.",
            body = ErrorBody),
    ),
)]
async fn allow_device_sign_in(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    extract::Json(sign_in): extract::Json<DeviceSignIn>,
) -> Result<Json<DeviceSignInAllowed>, ApiError> {
    let request = sign_in.check()?;
    let redirect = codes::issue(&state.db, user.id, &request, sign_in.state.as_deref()).await?;
    tracing::info!(
        user = user.id,
        device = request.device,
        "allowed a Mac app's sign-in"
    );
    Ok(Json(DeviceSignInAllowed {
        redirect_to: redirect.into(),
    }))
}

/// A code to exchange for a Device token.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DeviceCodeExchange {
    /// The `code` from the redirect.
    code: String,
    /// The PKCE verifier whose challenge started the sign-in.
    code_verifier: String,
}

/// A Device token with the token itself.
#[derive(Serialize, ToSchema)]
struct DeviceTokenWithToken {
    /// The token as the User's token list shows it. Its `id` is what
    /// signing out revokes (`DELETE /api/me/tokens/{id}`).
    device_token: PersonalToken,
    /// What the app sends, as `Authorization: Bearer <token>`. This is the
    /// only time it is shown: the server keeps only a hash.
    #[schema(example = "dsd_9h2Tq0vXbqzLk4rN1sWm8yPcE3aJ5uDf7gHi6oRtYwZ")]
    token: String,
}

/// Exchange a native app's code for a Device token
///
/// The code from the redirect, with the verifier of the sign-in's
/// challenge, for a Device token: the User's, for the REST API, until it is
/// revoked. A code works once, and within two minutes. A Device token the
/// User already had for the same device is revoked, so each device has one.
#[utoipa::path(
    post,
    path = "/api/auth/device/token",
    tag = "auth",
    request_body = DeviceCodeExchange,
    responses(
        (status = CREATED, description = "The new Device token.", body = DeviceTokenWithToken),
        (status = BAD_REQUEST, description = "The code is unknown, expired or already used, or \
            the verifier doesn't match it. All of these are told alike.", body = ErrorBody),
    ),
)]
async fn exchange_device_code(
    State(state): State<AppState>,
    extract::Json(exchange): extract::Json<DeviceCodeExchange>,
) -> Result<(StatusCode, Json<DeviceTokenWithToken>), ApiError> {
    let grant = codes::redeem(&state.db, &exchange.code, &exchange.code_verifier).await?;
    let (device_token, token) = match grant.client {
        Client::MacApp => {
            personal_tokens::create_device(&state.db, grant.user_id, &grant.device).await?
        }
    };
    tracing::info!(
        user = grant.user_id,
        personal_token = device_token.id,
        "issued a Device token"
    );
    Ok((
        StatusCode::CREATED,
        Json(DeviceTokenWithToken {
            device_token,
            token: token.into_string(),
        }),
    ))
}
