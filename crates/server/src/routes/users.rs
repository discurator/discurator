//! `/api/me`: the signed-in User, and the preferences they set for
//! themselves; `/api/admins`, who the Administrators are; and `/api/users`,
//! every User, to share a Collection with.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use axum_extra::extract::CookieJar;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{
        SessionUser, User, address::ClientAddress, connect, password_sign_in, session, two_factor,
    },
    config::Secret,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract,
    managed_users::{self, UserUpdate},
    token,
    users::{self, UserPreferences, UserPreferencesUpdate},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(me, update_me))
        .routes(routes!(update_preferences))
        .routes(routes!(change_password))
        .routes(routes!(list_admins))
        .routes(routes!(list_users))
}

/// The Administrators
///
/// Who may manage Agents, Drives and Media libraries, and start jobs and
/// file operations by hand, so a User who isn't one knows whom to ask. By
/// name.
#[utoipa::path(
    get,
    path = "/api/admins",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every Administrator, by name.", body = [users::Admin]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_admins(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<users::Admin>>, ApiError> {
    Ok(Json(users::admins(&state.db).await?))
}

/// Every User
///
/// By name, so the owner of a Collection can pick whom to share it with
/// (`/api/collections/{id}/sharing`). A User is here once they have signed
/// in through the identity provider, or have been added.
#[utoipa::path(
    get,
    path = "/api/users",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every User, by name.", body = [crate::collections::UserSummary]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_users(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<crate::collections::UserSummary>>, ApiError> {
    Ok(Json(users::everyone(&state.db).await?))
}

/// The signed-in User, and where their live updates stand.
#[derive(Debug, Serialize, ToSchema)]
struct Me {
    #[serde(flatten)]
    user: User,
    /// The live update stream's position when this answer was made.
    /// `GET /api/events` with it as `Last-Event-ID` gets every event
    /// published since, so a client that fetches what it shows after this
    /// and connects afterwards misses no change. Opaque, like every event id.
    #[schema(example = "9f1c2a7b5e3d4c6a-42")]
    event_id: String,
    /// Whether they have an identity at the identity provider, which then
    /// decides their name and email address. `username` says whether they
    /// have a password.
    identity_provider: bool,
    /// Whether signing in with their password takes a code from an
    /// authenticator app.
    two_factor: bool,
    /// Whether two-factor can be set up on this server. It needs the
    /// server's secret key, which whoever runs the server sets.
    two_factor_available: bool,
    /// Whether this server pushes Copies to Discogs. When false (the
    /// `discogs_push` setting, off on a test instance), nothing is written
    /// to Discogs: saves leave their pushes waiting, and pushing now or
    /// retrying is a 409.
    discogs_push: bool,
}

/// The signed-in User
///
/// With their preferences: `display_variants` decides which form of every
/// name and title they are shown (each Text's `display`) and how their lists
/// sort by title. And `event_id`, to start live updates from.
#[utoipa::path(
    get,
    path = "/api/me",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Who is signed in.", body = Me),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn me(user: User, State(state): State<AppState>) -> Result<Json<Me>, ApiError> {
    // First: what changes after it is an event after it.
    let event_id = state.events.position();
    Ok(Json(Me {
        identity_provider: connect::is_connected(&state.db, user.id).await?,
        two_factor: two_factor::is_on(&state.db, user.id).await?,
        two_factor_available: state.secret_key.is_some(),
        user,
        event_id,
        discogs_push: state.discogs.pushes(),
    }))
}

/// Changes to the signed-in User's own details. A field left out stays as it
/// is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct MeUpdate {
    /// What they are called.
    #[schema(nullable = false, example = "Kim Example")]
    name: Option<String>,
    /// Their email address, or null for none.
    #[serde(default, deserialize_with = "managed_users::nullable")]
    #[schema(value_type = Option<String>)]
    email: Option<Option<String>>,
}

/// Change the signed-in User's name or email address
///
/// For someone who signs in with only a password: the identity provider
/// decides them for everyone else. Only a signed-in browser can do this, so
/// a token can't.
#[utoipa::path(
    patch,
    path = "/api/me",
    tag = "users",
    security(("session" = [])),
    request_body = MeUpdate,
    responses(
        (status = OK, description = "The User, changed.", body = User),
        (status = BAD_REQUEST, description = "The name or the email address can't be one.",
            body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The request was authenticated with a token.",
            body = ErrorBody),
        (status = CONFLICT, description = "They come from the identity provider.",
            body = ErrorBody),
    ),
)]
async fn update_me(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<MeUpdate>,
) -> Result<Json<User>, ApiError> {
    let update = UserUpdate {
        name: input.name,
        email: input.email,
        ..UserUpdate::default()
    };
    let changed = managed_users::update(&state.db, None, user.id, &update)
        .await?
        .user;
    state
        .events
        .publish(LiveEvent::UserChanged { user_id: user.id });
    Ok(Json(User {
        name: changed.name,
        email: changed.email,
        ..user
    }))
}

/// Change the signed-in User's preferences
///
/// A field left out stays as it is. Takes effect from the next request:
/// refetch what is shown to see names in the new forms.
#[utoipa::path(
    patch,
    path = "/api/me/preferences",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    request_body = UserPreferencesUpdate,
    responses(
        (status = OK, description = "The preferences, changed.", body = UserPreferences),
        (
            status = BAD_REQUEST,
            description = "An entry isn't `original` or a valid language tag or range, comes \
                twice or after `original`, or there are more than 20.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn update_preferences(
    user: User,
    State(state): State<AppState>,
    extract::Json(update): extract::Json<UserPreferencesUpdate>,
) -> Result<Json<UserPreferences>, ApiError> {
    Ok(Json(users::update(&state.db, user.id, update).await?))
}

/// A new password for the signed-in User.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordChange {
    /// The password they have now.
    #[schema(value_type = String, format = Password)]
    current_password: Secret,
    /// The one to have instead. 12 to 256 characters, and no other rules.
    #[schema(value_type = String, format = Password)]
    new_password: Secret,
}

/// Change the signed-in User's password
///
/// Ends their other sessions. Their tokens keep working: revoke those one by
/// one. Only a signed-in browser can do this, so a token can't. Wrong tries
/// count as they do when signing in.
#[utoipa::path(
    put,
    path = "/api/me/password",
    tag = "users",
    security(("session" = [])),
    request_body = PasswordChange,
    responses(
        (status = NO_CONTENT, description = "The password is changed."),
        (status = BAD_REQUEST, description = "The new password is too short or too long, or is \
            the current one again.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "`wrong_password`: the current password is wrong. Or \
            `forbidden`: the request was authenticated with a token.", body = ErrorBody),
        (status = NOT_FOUND, description = "Password sign-in is off.", body = ErrorBody),
        (status = CONFLICT, description = "The User has no password: they only sign in through \
            the identity provider.", body = ErrorBody),
        (status = TOO_MANY_REQUESTS, description = "Too many wrong tries: wait `Retry-After` \
            seconds.", body = ErrorBody,
            headers(("Retry-After" = u64, description = "How many seconds to wait."))),
        (status = SERVICE_UNAVAILABLE, description = "Too many passwords are being checked at \
            once: try again in a moment.", body = ErrorBody),
    ),
)]
async fn change_password(
    SessionUser(user): SessionUser,
    State(state): State<AppState>,
    from: ClientAddress,
    jar: CookieJar,
    extract::Json(change): extract::Json<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    let session = jar.get(session::COOKIE).ok_or(ApiError::Unauthenticated)?;
    password_sign_in::change(
        &state.db,
        &state.auth,
        from,
        &user,
        session.value(),
        change.current_password.expose(),
        change.new_password.expose(),
    )
    .await?;
    state
        .events
        .streams()
        .end_sessions(user.id, Some(&token::hash(session.value())));
    Ok(StatusCode::NO_CONTENT)
}
