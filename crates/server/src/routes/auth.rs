//! Signing in and out.
//!
//! - `GET /api/auth/login?return_to=/path`: redirect to the OIDC provider.
//! - `GET /api/auth/callback`: where the provider sends the browser back;
//!   starts a session and redirects to `return_to`.
//! - `GET /api/auth/options`: what the sign-in page needs to know.
//! - `POST /api/auth/password`: sign in with a username and password.
//! - `POST /api/auth/setup`: make a new server's first User, an Administrator,
//!   with its Setup code.
//! - `POST /api/auth/logout`: end the session.
//! - `POST /api/auth/dev-login`: debug builds only, and only with
//!   `DISCURATOR_DEV_SIGN_IN`; signs in without a provider. It isn't in the
//!   OpenAPI document, which must not differ between debug and release
//!   builds, and no client should depend on it.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::Redirect,
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{
        self, User,
        address::ClientAddress,
        connect, cookies, oidc,
        password_sign_in::{self, Credentials},
        session, setup,
    },
    config::Secret,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Query},
    routes::{identity_provider::publishing, user_groups::changing_access},
    token,
    users::NewUser,
};

pub fn router() -> OpenApiRouter<AppState> {
    let router = OpenApiRouter::new()
        .routes(routes!(login))
        .routes(routes!(callback))
        .routes(routes!(get_sign_in_options))
        .routes(routes!(sign_in_with_password))
        .routes(routes!(set_up_server))
        .routes(routes!(logout));
    // Not compiled into release builds at all, whatever the configuration.
    #[cfg(debug_assertions)]
    let router = router.route("/api/auth/dev-login", axum::routing::post(dev::login));
    router
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct LoginQuery {
    /// The path on this server to come back to once signed in. Defaults to
    /// `/`.
    #[param(example = "/releases")]
    return_to: Option<String>,
}

/// Sign in
///
/// Starts an OIDC sign-in: redirects the browser to the provider, with a
/// short-lived cookie that ties the sign-in to this browser. Navigate to it;
/// don't fetch it.
#[utoipa::path(
    get,
    path = "/api/auth/login",
    tag = "auth",
    params(LoginQuery),
    responses(
        (status = SEE_OTHER, description = "Off to the OIDC provider.",
            headers(("Location" = String, description = "The provider's authorization URL."))),
        (status = BAD_REQUEST, description = "`return_to` isn't a path on this server.",
            body = ErrorBody),
        (status = NOT_FOUND, description = "No OIDC provider is configured.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The provider couldn't be reached.",
            body = ErrorBody),
    ),
)]
async fn login(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<LoginQuery>,
) -> Result<(CookieJar, Redirect), ApiError> {
    let provider = provider(&state)?;
    let return_to = local_path(query.return_to.as_deref())?;
    let (url, sign_in_state) = provider.begin(&state.db, return_to, None).await?;
    Ok((
        jar.add(oidc::cookie(
            sign_in_state,
            state.auth.cookie_security(&headers),
        )),
        Redirect::to(url.as_str()),
    ))
}

/// What the provider sends back (OIDC Core 3.1.2.5 and 3.1.2.6).
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
struct CallbackQuery {
    /// The sign-in's `state`, which must match this browser's cookie.
    state: Option<String>,
    /// The authorization code, on success.
    code: Option<String>,
    /// The provider's error code, when it ended the sign-in.
    error: Option<String>,
}

/// Finish signing in
///
/// Where the OIDC provider sends the browser back. Exchanges the code,
/// checks the ID token and the group claim, creates the User on their first
/// sign-in, sets the session cookie and redirects to `return_to`. Or, when
/// the signed-in User started connecting the provider
/// (`POST /api/me/identity-provider`), puts the identity on them and
/// redirects to its `return_to` with `identity_provider=` and how it went,
/// whatever that was: the errors below are then only for a sign-in that isn't
/// this browser's, or has expired.
#[utoipa::path(
    get,
    path = "/api/auth/callback",
    tag = "auth",
    params(CallbackQuery),
    responses(
        (status = SEE_OTHER, description = "Signed in; back to `return_to`, with the session \
            cookie set.",
            headers(("Location" = String, description = "The `return_to` path."))),
        (status = BAD_REQUEST, description = "The sign-in wasn't started in this browser, \
            expired, or was already finished. When the browser came back without the sign-in's \
            cookie over plain HTTP (`X-Forwarded-Proto`, or else the redirect URL, says so) off \
            a loopback address, the message says that is the likely cause.", body = ErrorBody),
        (status = FORBIDDEN, description = "Not in the required group, or the provider ended \
            the sign-in.", body = ErrorBody),
        (status = NOT_FOUND, description = "No OIDC provider is configured.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The provider failed or sent something that \
            didn't verify.", body = ErrorBody),
    ),
)]
async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    Query(query): Query<CallbackQuery>,
) -> Result<(CookieJar, Redirect), ApiError> {
    let provider = provider(&state)?;
    let started_here = jar
        .get(oidc::COOKIE)
        .map(|cookie| cookie.value().to_owned());
    let security = state.auth.cookie_security(&headers);
    let jar = jar.remove(oidc::removal(security));
    // The state must be the one this browser was given, or anyone could make
    // a victim's browser finish the attacker's sign-in.
    let sign_in_state = match (query.state, started_here) {
        (Some(state), Some(expected)) if state == expected => state,
        (_, started_here) => {
            let mut message =
                "this sign-in wasn't started in this browser, or it expired; sign in again"
                    .to_owned();
            let forwarded_proto = cookies::forwarded_proto(&headers);
            // Where plain HTTP is allowed, the cookie wasn't Secure.
            if started_here.is_none()
                && !state.auth.allow_plain_http
                && provider.drops_secure_cookies(forwarded_proto)
            {
                tracing::warn!(
                    "a sign-in came back over plain HTTP without its cookie: browsers drop \
                     Secure cookies over plain HTTP, so signing in needs HTTPS"
                );
                message.push_str(
                    ". This server is reached over plain HTTP, where browsers drop the \
                     sign-in's cookie (it is Secure), which is the likely cause: signing in \
                     needs HTTPS, or a localhost address",
                );
            }
            return Err(ApiError::BadRequest(message));
        }
    };
    let pending = provider.take(&state.db, &sign_in_state).await?;
    if let Some(started) = &pending.connecting_session {
        // A page of ours is waiting to hear how it went.
        let outcome = if query.error.as_deref() == Some("access_denied") {
            connect::Outcome::Denied
        } else {
            let proved = prove(provider, &pending, query.error, query.code);
            match finish_connecting(state.clone(), &jar, started, proved).await {
                Ok(()) => connect::Outcome::Connected,
                Err(error) => {
                    let outcome = connect::Outcome::of(&error);
                    // Which logs what went wrong, if that was the server.
                    let why = error.into_body().message;
                    tracing::info!(why, "the identity provider wasn't connected");
                    outcome
                }
            }
        };
        return Ok((jar, Redirect::to(&outcome.back_to(&pending.return_to))));
    }
    let (identity, groups) = prove(provider, &pending, query.error, query.code).await?;
    // It can put them in User groups and take them out, which other sessions
    // of theirs have to follow. The bus learns who may see what each time,
    // even when no group changed: two first sign-ins at once don't see each
    // other's.
    let user = changing_access(state.clone(), move |state| async move {
        let (user, changed) = auth::sign_in_through_provider(&state.db, &identity, &groups).await?;
        let events = changed
            .into_iter()
            .map(|user_group_id| LiveEvent::UserGroupChanged { user_group_id })
            .collect();
        Ok((user, Some(events)))
    })
    .await?;
    let lifetime = state.auth.session_lifetime;
    let token = session::create(&state.db, user.id, lifetime).await?;
    tracing::info!(user = user.id, "signed in");
    Ok((
        jar.add(session::cookie(token, lifetime, security)),
        Redirect::to(&pending.return_to),
    ))
}

/// Who the browser that came back from the provider is there, with the code
/// or the error it brought.
async fn prove(
    provider: &oidc::Provider,
    pending: &oidc::PendingSignIn,
    error: Option<String>,
    code: Option<String>,
) -> Result<(auth::Identity, auth::Groups), ApiError> {
    if let Some(error) = error {
        return Err(ApiError::Forbidden(format!(
            "the identity provider ended the sign-in: {error}"
        )));
    }
    let code =
        code.ok_or_else(|| ApiError::BadRequest("the identity provider sent no code".into()))?;
    provider.complete(pending, code).await
}

/// Put the identity that `proved` finds on the User whose session `started`
/// is, which has to be this browser's: it may have been signed in as someone
/// else since.
async fn finish_connecting(
    state: AppState,
    jar: &CookieJar,
    started: &[u8],
    proved: impl Future<Output = Result<(auth::Identity, auth::Groups), ApiError>>,
) -> Result<(), ApiError> {
    let session = jar
        .get(session::COOKIE)
        .map(|cookie| token::hash(cookie.value()))
        .filter(|session| session.as_bytes() == started)
        .ok_or_else(|| ApiError::BadRequest(connect::ANOTHER_SESSION.to_owned()))?;
    let (identity, groups) = proved.await?;
    changing_access(state, move |state| async move {
        let changed = connect::connect(&state.db, &session, &identity, &groups).await?;
        tracing::info!(user = changed.user_id, "connected the identity provider");
        Ok(((), Some(publishing(&state, changed))))
    })
    .await
}

/// How Users can sign in to this server.
#[derive(Serialize, ToSchema)]
struct SignInOptions {
    /// Whether a username and password work (`POST /api/auth/password`).
    password: bool,
    /// The identity provider Users can sign in through
    /// (`GET /api/auth/login`), when there is one.
    identity_provider: Option<SignInProvider>,
    /// Whether signing in works over plain HTTP
    /// (`DISCURATOR_ALLOW_PLAIN_HTTP`). When it's `false`, the session's
    /// cookie is always `Secure`, which browsers drop over plain HTTP except
    /// on a loopback address: a sign-in there can't work, so a page should
    /// say that it needs HTTPS instead of offering one.
    plain_http: bool,
    /// Whether this is a new server that nobody can sign in to yet: it has
    /// password sign-in on and no Users. Its first one is made with the Setup
    /// code in its log (`POST /api/auth/setup`).
    setup_needed: bool,
}

/// The identity provider, as the sign-in page offers it.
#[derive(Serialize, ToSchema)]
struct SignInProvider {
    /// What to call it, if whoever runs the server has given it a name
    /// (`DISCURATOR_OIDC_DISPLAY_NAME`).
    #[schema(example = "Authentik")]
    name: Option<String>,
}

/// What the sign-in page offers
///
/// What a page needs to know before anyone signs in. Needs no
/// authentication.
#[utoipa::path(
    get,
    path = "/api/auth/options",
    tag = "auth",
    responses(
        (status = OK, description = "The ways in that are turned on.", body = SignInOptions),
    ),
)]
async fn get_sign_in_options(
    State(state): State<AppState>,
) -> Result<Json<SignInOptions>, ApiError> {
    let setup_needed = match &state.auth.passwords {
        Some(passwords) => passwords.setup.is_needed(&state.db).await?,
        None => false,
    };
    Ok(Json(SignInOptions {
        password: state.auth.passwords.is_some(),
        identity_provider: state.auth.oidc.as_ref().map(|provider| SignInProvider {
            name: provider.display_name().map(str::to_owned),
        }),
        plain_http: state.auth.allow_plain_http,
        setup_needed,
    }))
}

/// A username and password to sign in with.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordSignIn {
    /// The User's username. Its case doesn't matter.
    #[schema(example = "kim")]
    username: String,
    /// Their password, or the Temporary password they were given.
    #[schema(value_type = String, format = Password)]
    password: Secret,
    /// With a Temporary password only: the password of their own they choose
    /// in its place. 12 to 256 characters, and no other rules.
    #[schema(value_type = Option<String>, format = Password)]
    new_password: Option<Secret>,
    /// With two-factor on: the six digits their authenticator app shows.
    /// Spaces don't matter, and each code works once. Ignored for someone
    /// who doesn't have it on.
    #[schema(value_type = Option<String>, format = Password, example = "287082")]
    code: Option<Secret>,
}

/// Sign in with a password
///
/// Starts a session, whose cookie the answer sets. A Temporary password is
/// answered with `new_password_needed` and starts none: send it again with
/// `new_password`, which becomes the User's password and ends any other
/// session they have.
///
/// Someone with two-factor on is answered with `two_factor_code_needed`:
/// send all of it again with `code`. That comes before `new_password_needed`,
/// which leaves the code unused, so that it can be sent again with the new
/// password while it lasts, about a minute.
///
/// Every refusal is the same `wrong_password`, so it doesn't tell whether
/// anyone has the username, or, sent with a code, which of the two is wrong.
/// After five wrong tries for a username, each
/// further one has to wait, up to a minute.
#[utoipa::path(
    post,
    path = "/api/auth/password",
    tag = "auth",
    request_body = PasswordSignIn,
    responses(
        (status = OK, description = "Signed in, with the session cookie set.", body = User),
        (status = BAD_REQUEST, description = "The new password is too short or too long, is the \
            Temporary one again, or was sent with a password that isn't Temporary.",
            body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_password`, or `new_password_needed` for the \
            right Temporary password without a new one, or `two_factor_code_needed` for the \
            right password of someone with two-factor on, without a code.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "The password is right, but two-factor codes can't \
            be checked: the server's secret key is missing or has changed.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong tries for this username: \
            wait `Retry-After` seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
        (status = SERVICE_UNAVAILABLE, description = "Too many Users are signing in at once: \
            try again in a moment.", body = ErrorBody),
    ),
)]
async fn sign_in_with_password(
    State(state): State<AppState>,
    from: ClientAddress,
    headers: HeaderMap,
    jar: CookieJar,
    extract::Json(request): extract::Json<PasswordSignIn>,
) -> Result<(CookieJar, Json<User>), ApiError> {
    let (user, token) = password_sign_in::sign_in(
        &state.db,
        &state.auth,
        state.secret_key.as_ref(),
        from,
        Credentials {
            username: &request.username,
            password: request.password.expose(),
            code: request.code.as_ref().map(Secret::expose),
            new_password: request.new_password.as_ref().map(Secret::expose),
        },
    )
    .await?;
    if request.new_password.is_some() {
        // Its sessions ended with the Temporary password.
        state.events.streams().end_sessions(user.id, None);
    }
    Ok((
        jar.add(session::cookie(
            token,
            state.auth.session_lifetime,
            state.auth.cookie_security(&headers),
        )),
        Json(user),
    ))
}

/// The first User of a new server, who becomes an Administrator.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ServerSetup {
    /// The Setup code from the server's log. Its case and its hyphens don't
    /// matter.
    #[schema(value_type = String, format = Password, example = "k7m2-x9pq-4rtz-8hwn")]
    setup_code: Secret,
    /// What they will sign in with: `a` to `z`, digits, `.`, `_` and `-`,
    /// at most 64 of them.
    #[schema(example = "kim")]
    username: String,
    /// What they are called.
    #[schema(example = "Kim Example")]
    name: String,
    /// The password they choose. 12 to 256 characters, and no other rules.
    #[schema(value_type = String, format = Password)]
    password: Secret,
}

/// Set up a new server
///
/// Makes the server's first User, an Administrator, and starts their session,
/// whose cookie the answer sets. It takes the Setup code, which the server
/// writes to its log at each start while it has no Users (`setup_needed` in
/// `GET /api/auth/options`).
///
/// A code works once. As soon as there is any User it's refused for good.
/// After five wrong codes, each further one has to wait, up to a minute.
#[utoipa::path(
    post,
    path = "/api/auth/setup",
    tag = "auth",
    request_body = ServerSetup,
    responses(
        (status = CREATED, description = "The first User is made and signed in, with the session \
            cookie set.", body = User),
        (status = BAD_REQUEST, description = "The username, the name or the password can't be \
            one.", body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_setup_code`: not the code in the log since the \
            server last started.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "The server has a User already.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong codes: wait `Retry-After` \
            seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
        (status = SERVICE_UNAVAILABLE, description = "Too many Users are signing in at once: \
            try again in a moment.", body = ErrorBody),
    ),
)]
async fn set_up_server(
    State(state): State<AppState>,
    from: ClientAddress,
    headers: HeaderMap,
    jar: CookieJar,
    extract::Json(request): extract::Json<ServerSetup>,
) -> Result<(StatusCode, CookieJar, Json<User>), ApiError> {
    let new = NewUser::check(&request.username, &request.name, None)?;
    let (user, token) = setup::first_admin(
        &state.db,
        &state.auth,
        from,
        request.setup_code.expose(),
        &new,
        request.password.expose(),
    )
    .await?;
    let cookie = session::cookie(
        token,
        state.auth.session_lifetime,
        state.auth.cookie_security(&headers),
    );
    Ok((StatusCode::CREATED, jar.add(cookie), Json(user)))
}

/// Sign out
///
/// Ends the session and deletes its cookie. Succeeds whether or not anyone
/// was signed in, so a client can call it to be sure.
#[utoipa::path(
    post,
    path = "/api/auth/logout",
    tag = "auth",
    responses(
        (status = NO_CONTENT, description = "Signed out."),
    ),
)]
async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
) -> Result<(CookieJar, StatusCode), ApiError> {
    if let Some(cookie) = jar.get(session::COOKIE) {
        session::delete(&state.db, cookie.value()).await?;
    }
    let security = state.auth.cookie_security(&headers);
    Ok((
        jar.remove(session::removal(security)),
        StatusCode::NO_CONTENT,
    ))
}

pub(super) fn provider(state: &AppState) -> Result<&oidc::Provider, ApiError> {
    state.auth.oidc.as_ref().ok_or(ApiError::NotFound)
}

/// `return_to`, if it is a path on this server: anything else would make the
/// sign-in an open redirect. Defaults to `/`.
pub(super) fn local_path(return_to: Option<&str>) -> Result<&str, ApiError> {
    let Some(path) = return_to else {
        return Ok("/");
    };
    let local = path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains('\\')
        && !path.chars().any(char::is_control);
    if local {
        Ok(path)
    } else {
        Err(ApiError::BadRequest(
            "return_to must be a path on this server".into(),
        ))
    }
}

/// The fake sign-in for local development (ADR 0005). It exists only in debug
/// builds, and even there only answers with `DISCURATOR_DEV_SIGN_IN` set.
#[cfg(debug_assertions)]
mod dev {
    use axum::{Json, extract::State, http::HeaderMap};
    use axum_extra::extract::CookieJar;
    use serde::Deserialize;

    use crate::{
        AppState,
        auth::{self, DEV_ISSUER, Identity, User, session},
        error::ApiError,
        extract, users,
    };

    /// Who to sign in as; every field is optional, and an empty body signs
    /// in as `dev`.
    #[derive(Default, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub(super) struct DevLogin {
        subject: Option<String>,
        name: Option<String>,
        email: Option<String>,
        /// Make them an Administrator (`true`) or not (`false`), as the command
        /// line does; left out, they stay as they were.
        is_admin: Option<bool>,
    }

    pub(super) async fn login(
        State(state): State<AppState>,
        headers: HeaderMap,
        jar: CookieJar,
        body: Option<extract::Json<DevLogin>>,
    ) -> Result<(CookieJar, Json<User>), ApiError> {
        if !state.auth.dev_sign_in {
            return Err(ApiError::NotFound);
        }
        let request = body.map(|extract::Json(body)| body).unwrap_or_default();
        let subject = request.subject.unwrap_or_else(|| "dev".to_owned());
        let identity = Identity {
            issuer: DEV_ISSUER.to_owned(),
            name: request.name.unwrap_or_else(|| subject.clone()),
            subject,
            email: request.email,
        };
        let mut user = auth::sign_in(&state.db, &identity).await?;
        if let Some(is_admin) = request.is_admin
            && let Some(before) = users::set_admin(&state.db, user.id, is_admin).await?
        {
            user.is_admin = is_admin || before.group;
        }
        let lifetime = state.auth.session_lifetime;
        let token = session::create(&state.db, user.id, lifetime).await?;
        tracing::warn!(user = user.id, "signed in through the dev sign-in");
        let security = state.auth.cookie_security(&headers);
        Ok((
            jar.add(session::cookie(token, lifetime, security)),
            Json(user),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn return_to_must_be_local() {
        assert_eq!(local_path(None).unwrap(), "/");
        assert_eq!(
            local_path(Some("/releases?page=2")).unwrap(),
            "/releases?page=2"
        );
        for bad in [
            "https://evil.example/",
            "//evil.example/",
            "/\\evil.example",
            "releases",
            "/a\nb",
        ] {
            assert!(local_path(Some(bad)).is_err(), "{bad}");
        }
    }
}
