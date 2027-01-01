//! `/api/me/identity-provider`: a signed-in User connects their identity at
//! the provider, or disconnects it ([`crate::auth::connect`]). The provider
//! sends the browser back to `/api/auth/callback`, as for a sign-in.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use super::{
    auth::{local_path, provider},
    user_groups::changing_access,
};
use crate::{
    AppState,
    auth::{
        SessionUser,
        connect::{self, Changed},
        oidc, session,
    },
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract,
    managed_users::Ways,
    openapi::routes,
    token,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(
        connect_identity_provider,
        disconnect_identity_provider
    ))
}

/// Where to go once connected.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ConnectProvider {
    /// The path on this server to come back to, which gets
    /// `identity_provider=` in its query. Defaults to `/`.
    #[schema(example = "/settings/security")]
    return_to: Option<String>,
}

/// Where the User proves who they are.
#[derive(Serialize, ToSchema)]
struct ConnectingProvider {
    /// The provider's authorization URL.
    #[schema(example = "https://auth.example/authorize?…")]
    redirect_to: String,
}

/// Start connecting the identity provider
///
/// For someone who signs in with a password: they can then sign in either
/// way, as the same User. Send this browser to `redirect_to`. The provider
/// sends it back to `/api/auth/callback`, which puts the identity on the
/// signed-in User and goes on to `return_to`. The provider asks them to log
/// in there, even if they are already. Their name and email address
/// come from the provider from then on, and its groups count as at any
/// sign-in through it.
///
/// It has to be finished in this browser, by this session, within ten
/// minutes. However it goes, the browser comes back to `return_to`, with
/// `identity_provider=` in its query:
/// - `connected`;
/// - `denied`: they said no at the provider;
/// - `another_user`: another User signs in with that identity;
/// - `not_allowed`: they aren't in the provider's group that this server
///   requires;
/// - `session_ended`: this browser is no longer signed in as it was;
/// - `failed`, or any other word: something else went wrong, and nothing was
///   changed.
#[utoipa::path(
    post,
    path = "/api/me/identity-provider",
    tag = "users",
    security(("session" = [])),
    request_body = ConnectProvider,
    responses(
        (status = OK, description = "Send the browser to `redirect_to`. A cookie ties what \
            follows to this browser.", body = ConnectingProvider),
        (status = BAD_REQUEST, description = "`return_to` isn't a path on this server.",
            body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The request was authenticated with a token.",
            body = ErrorBody),
        (status = NOT_FOUND, description = "No OIDC provider is configured.", body = ErrorBody),
        (status = CONFLICT, description = "They are connected already.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The provider couldn't be reached.",
            body = ErrorBody),
    ),
)]
async fn connect_identity_provider(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    headers: HeaderMap,
    jar: CookieJar,
    extract::Json(input): extract::Json<ConnectProvider>,
) -> Result<(CookieJar, Json<ConnectingProvider>), ApiError> {
    let provider = provider(&state)?;
    let return_to = local_path(input.return_to.as_deref())?;
    let session = jar.get(session::COOKIE).ok_or(ApiError::Unauthenticated)?;
    let session = token::hash(session.value());
    if connect::is_connected(&state.db, user.id).await? {
        return Err(ApiError::Conflict(connect::CONNECTED.to_owned()));
    }
    let (url, sign_in_state) = provider.begin(&state.db, return_to, Some(&session)).await?;
    Ok((
        jar.add(oidc::cookie(
            sign_in_state,
            state.auth.cookie_security(&headers),
        )),
        Json(ConnectingProvider {
            redirect_to: url.into(),
        }),
    ))
}

/// Disconnect the identity provider
///
/// The signed-in User then signs in with only their password. Refused while
/// that wouldn't work: they have none, or a Temporary one, or signing in
/// with a password is off. Their name and email address stay. What the
/// provider's groups gave them goes: being an Administrator by its admin group,
/// and being in the User groups that take members from it. Signing in through
/// the provider afterwards makes a new User.
#[utoipa::path(
    delete,
    path = "/api/me/identity-provider",
    tag = "users",
    security(("session" = [])),
    responses(
        (status = NO_CONTENT, description = "Disconnected."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The request was authenticated with a token.",
            body = ErrorBody),
        (status = CONFLICT, description = "It isn't possible, and `message` says why: they \
            aren't connected, couldn't sign in afterwards, or are the last Administrator who can sign \
            in, by the provider's admin group.", body = ErrorBody),
    ),
)]
async fn disconnect_identity_provider(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    changing_access(state, move |state| async move {
        let ways = Ways::of(&state.auth);
        let changed = connect::disconnect(&state.db, &ways, user.id).await?;
        tracing::info!(user = user.id, "disconnected the identity provider");
        Ok(((), Some(publishing(&state, changed))))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// End what `changed` ends, and the events to publish about it.
pub(super) fn publishing(state: &AppState, changed: Changed) -> Vec<LiveEvent> {
    if changed.admin {
        state.events.streams().end(changed.user_id);
    }
    let groups = changed
        .user_groups
        .into_iter()
        .map(|user_group_id| LiveEvent::UserGroupChanged { user_group_id });
    std::iter::once(LiveEvent::UserChanged {
        user_id: changed.user_id,
    })
    .chain(groups)
    .collect()
}
