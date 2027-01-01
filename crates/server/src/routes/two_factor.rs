//! `/api/me/two-factor`: a signed-in User sets up two-factor, or turns it
//! off, and `/api/users/{id}/two-factor`: an Administrator resets it
//! ([`crate::auth::two_factor`]).

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{AdminSession, SessionUser, address::ClientAddress, session, two_factor},
    config::Secret,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract, history,
    openapi::routes,
    token,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(set_up_two_factor))
        .routes(routes!(confirm_two_factor))
        .routes(routes!(turn_off_two_factor))
        .routes(routes!(reset_two_factor))
}

/// The signed-in User's password, to show that it is them.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct OwnPassword {
    #[schema(value_type = String, format = Password)]
    password: Secret,
}

/// What an authenticator app needs. Shown only this once.
#[derive(Serialize, ToSchema)]
struct TwoFactorSetup {
    /// The secret in base32, to type into the app.
    #[schema(example = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ")]
    secret: String,
    /// The same as a link, to show as a QR code.
    #[schema(
        example = "otpauth://totp/Discurator:kim?secret=GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ&issuer=Discurator&algorithm=SHA1&digits=6&period=30"
    )]
    otpauth_url: String,
}

/// Start setting up two-factor
///
/// For someone with a password, which it takes. The answer has the secret
/// for their authenticator app. Nothing changes until
/// `/api/me/two-factor/confirm` gets the first code from it, within half an
/// hour. Starting again replaces the secret. Wrong passwords count as they do
/// when signing in.
#[utoipa::path(
    post,
    path = "/api/me/two-factor",
    tag = "users",
    security(("session" = [])),
    request_body = OwnPassword,
    responses(
        (status = OK, description = "The secret, for their app.", body = TwoFactorSetup),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_password`: the password is wrong. Or \
            `forbidden`: the request was authenticated with a token.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't possible, and `message` says why: the server \
            has no secret key to seal the secret with, two-factor is on already, or they have no \
            password.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong tries: wait `Retry-After` \
            seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
        (status = SERVICE_UNAVAILABLE, description = "Too many passwords are being checked at \
            once: try again in a moment.", body = ErrorBody),
    ),
)]
async fn set_up_two_factor(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    from: ClientAddress,
    extract::Json(input): extract::Json<OwnPassword>,
) -> Result<Json<TwoFactorSetup>, ApiError> {
    let offered = two_factor::offer(
        &state.db,
        &state.auth,
        state.secret_key.as_ref(),
        from,
        &user,
        input.password.expose(),
    )
    .await?;
    Ok(Json(TwoFactorSetup {
        secret: offered.secret,
        otpauth_url: offered.link,
    }))
}

/// The first code from an authenticator app.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct TwoFactorCode {
    /// The six digits the app shows. Spaces don't matter.
    #[schema(value_type = String, format = Password, example = "287082")]
    code: Secret,
}

/// Turn two-factor on
///
/// With the first code from the app that got the secret. From then on,
/// signing in with the password takes a code. Signing in through the
/// identity provider doesn't. Their other sessions end, and their tokens keep
/// working. Wrong codes count as wrong passwords do when signing in.
#[utoipa::path(
    post,
    path = "/api/me/two-factor/confirm",
    tag = "users",
    security(("session" = [])),
    request_body = TwoFactorCode,
    responses(
        (status = NO_CONTENT, description = "Two-factor is on."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_two_factor_code`: the code is wrong. Or \
            `forbidden`: the request was authenticated with a token.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "Nothing waits for a first code, or not any more: \
            start again. Or two-factor is on already, or the server's secret key is gone.",
            body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong tries: wait `Retry-After` \
            seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
    ),
)]
async fn confirm_two_factor(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    from: ClientAddress,
    jar: CookieJar,
    extract::Json(input): extract::Json<TwoFactorCode>,
) -> Result<StatusCode, ApiError> {
    let session = jar
        .get(session::COOKIE)
        .ok_or(ApiError::Unauthenticated)?
        .value()
        .to_owned();
    // To its end, so that no stream outlives its session.
    history::uninterrupted(async move {
        two_factor::turn_on(
            &state.db,
            &state.auth,
            state.secret_key.as_ref(),
            from,
            &user,
            &session,
            input.code.expose(),
        )
        .await?;
        let keep = token::hash(&session);
        state.events.streams().end_sessions(user.id, Some(&keep));
        state
            .events
            .publish(LiveEvent::UserChanged { user_id: user.id });
        Ok::<_, ApiError>(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Turn two-factor off
///
/// Takes the password, and no code. Signing in then takes only the password.
/// Setting it up again makes a new secret. Wrong passwords count as they do
/// when signing in.
#[utoipa::path(
    post,
    path = "/api/me/two-factor/turn-off",
    tag = "users",
    security(("session" = [])),
    request_body = OwnPassword,
    responses(
        (status = NO_CONTENT, description = "Two-factor is off."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_password`: the password is wrong. Or \
            `forbidden`: the request was authenticated with a token.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't on, or they have no password.",
            body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong tries: wait `Retry-After` \
            seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
        (status = SERVICE_UNAVAILABLE, description = "Too many passwords are being checked at \
            once: try again in a moment.", body = ErrorBody),
    ),
)]
async fn turn_off_two_factor(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    from: ClientAddress,
    extract::Json(input): extract::Json<OwnPassword>,
) -> Result<StatusCode, ApiError> {
    two_factor::turn_off(&state.db, &state.auth, from, &user, input.password.expose()).await?;
    state
        .events
        .publish(LiveEvent::UserChanged { user_id: user.id });
    Ok(StatusCode::NO_CONTENT)
}

/// Reset a User's two-factor
///
/// For someone who lost their phone: they sign in with only their password
/// again, and can set it up anew. Their password and sessions stay. It takes
/// an Administrator's browser session.
#[utoipa::path(
    delete,
    path = "/api/users/{id}/two-factor",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User's id.")),
    responses(
        (status = NO_CONTENT, description = "Two-factor is off for them."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User.", body = ErrorBody),
        (status = CONFLICT, description = "They don't have it on. Or they are the signed-in \
            User, who turns their own off with `POST /api/me/two-factor/turn-off`.",
            body = ErrorBody),
    ),
)]
async fn reset_two_factor(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    // Their own takes their password, which a session alone doesn't show.
    if id == admin.id {
        return Err(ApiError::Conflict(
            "that is your own two-factor: turn it off in your own settings".to_owned(),
        ));
    }
    if !two_factor::reset(&state.db, id).await? {
        return Err(ApiError::Conflict(
            "they don't have two-factor on".to_owned(),
        ));
    }
    tracing::info!(user = id, by = admin.id, "reset a User's two-factor");
    state.events.publish(LiveEvent::UserChanged { user_id: id });
    Ok(StatusCode::NO_CONTENT)
}
