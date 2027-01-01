//! `/api/users/{id}` and what else an Administrator at a browser does with
//! Users ([`crate::managed_users`]). `GET /api/users`, the names every User
//! sees, is in [`super::users`].
//!
//! All of it takes an [`AdminSession`]: a token that leaked must not be able
//! to leave a way in behind (ADR 0023). Each change is logged with who made
//! it, never with a password.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::AdminSession,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    history,
    managed_users::{self, ManagedUser, UserUpdate, Ways},
    openapi::routes,
    routes::user_groups::changing_access,
    users::{self, NewUser},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_managed_users))
        .routes(routes!(add_user))
        .routes(routes!(get_managed_user, update_user, delete_user))
        .routes(routes!(reset_user_password))
}

/// List Users, to manage them
///
/// Every User, by name, with how each can sign in, whether they are an
/// Administrator and why, and what they own. It takes an Administrator's
/// browser session: every User gets the names from `GET /api/users`.
#[utoipa::path(
    get,
    path = "/api/users/managed",
    tag = "users",
    security(("session" = [])),
    responses(
        (status = OK, description = "Every User, by name.", body = [ManagedUser]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
    ),
)]
async fn list_managed_users(
    AdminSession(_): AdminSession,
    State(state): State<AppState>,
) -> Result<Json<Vec<ManagedUser>>, ApiError> {
    Ok(Json(managed_users::list(&state.db).await?))
}

/// Someone to add, who will sign in with a password.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct AddedUser {
    /// What they will sign in with: `a` to `z`, digits, `.`, `_` and `-`, at
    /// most 64 of them. Nobody else may have it, whatever its case.
    #[schema(example = "kim")]
    username: String,
    /// What they are called.
    #[schema(example = "Kim Example")]
    name: String,
    /// Their email address, if it's known. The server sends no email.
    email: Option<String>,
}

/// A User and the Temporary password they were just given.
#[derive(Serialize, ToSchema)]
struct GivenPassword {
    user: ManagedUser,
    /// The Temporary password, shown only this once: pass it on. It works
    /// for 7 days, and only to choose a password of their own.
    #[schema(example = "k7m2-x9pq-4rtz-8hwn")]
    temporary_password: String,
}

/// Add a User
///
/// Someone who signs in with a username and a password. The answer has a
/// Temporary password for them, the only time it is shown. It takes an
/// Administrator's browser session.
#[utoipa::path(
    post,
    path = "/api/users",
    tag = "users",
    security(("session" = [])),
    request_body = AddedUser,
    responses(
        (status = CREATED, description = "The new User, and their Temporary password.",
            body = GivenPassword),
        (status = BAD_REQUEST, description = "The username, the name or the email address can't \
            be one.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = CONFLICT, description = "Another User has the username.", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Too many passwords are being checked at \
            once: try again in a moment.", body = ErrorBody),
    ),
)]
async fn add_user(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<AddedUser>,
) -> Result<(StatusCode, Json<GivenPassword>), ApiError> {
    let new = NewUser::check(&input.username, &input.name, input.email.as_deref())?;
    let (id, temporary) = users::add(&state.db, &new, false).await?;
    tracing::info!(user = id, by = admin.id, "added a User");
    state.events.publish(LiveEvent::UserChanged { user_id: id });
    let given = GivenPassword {
        user: managed_users::get(&state.db, id).await?,
        temporary_password: temporary.into_string(),
    };
    Ok((StatusCode::CREATED, Json(given)))
}

/// Get a User, to manage them
///
/// It takes an Administrator's browser session.
#[utoipa::path(
    get,
    path = "/api/users/{id}",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User's id.")),
    responses(
        (status = OK, description = "The User.", body = ManagedUser),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User.", body = ErrorBody),
    ),
)]
async fn get_managed_user(
    AdminSession(_): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ManagedUser>, ApiError> {
    Ok(Json(managed_users::get(&state.db, id).await?))
}

/// Change a User
///
/// Their name and email address, whether they are an Administrator, and whether
/// they are disabled. A field left out stays as it is, and either all of the
/// change is made or none of it.
///
/// Disabling someone ends their sessions and open live update streams,
/// refuses their tokens and either way of signing in, and keeps everything
/// they own. Their schedules and Discogs syncs go on. It takes an
/// Administrator's browser session.
#[utoipa::path(
    patch,
    path = "/api/users/{id}",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User's id.")),
    request_body = UserUpdate,
    responses(
        (status = OK, description = "The User, changed.", body = ManagedUser),
        (status = BAD_REQUEST, description = "The name or the email address can't be one.",
            body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't possible, and `message` says why: they are \
            the last Administrator who can sign in, the identity provider's admin group makes them an \
            Administrator, or their name comes from the provider.", body = ErrorBody),
    ),
)]
async fn update_user(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<UserUpdate>,
) -> Result<Json<ManagedUser>, ApiError> {
    // To its end, so that no stream outlives what it was opened with.
    let user = history::uninterrupted(async move {
        let ways = Ways::of(&state.auth);
        let updated = managed_users::update(&state.db, Some(&ways), id, &input).await?;
        tracing::info!(
            user = id,
            by = admin.id,
            named = input.name.is_some(),
            email = input.email.is_some(),
            is_admin = input.is_admin,
            disabled = input.disabled,
            "changed a User"
        );
        if updated.ends_streams {
            state.events.streams().end(id);
        }
        state.events.publish(LiveEvent::UserChanged { user_id: id });
        Ok::<_, ApiError>(updated.user)
    })
    .await?;
    Ok(Json(user))
}

/// Delete a User
///
/// For one added by mistake: disabling someone keeps what they own. Refused
/// while they own Collections, which another User has to be given first.
/// Their sessions, tokens, grants and User group memberships go with them,
/// and the edit history keeps their name. It takes an Administrator's browser
/// session.
#[utoipa::path(
    delete,
    path = "/api/users/{id}",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User's id.")),
    responses(
        (status = NO_CONTENT, description = "The User is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User.", body = ErrorBody),
        (status = CONFLICT, description = "They own Collections, which `message` names, or are \
            the last Administrator who can sign in.", body = ErrorBody),
    ),
)]
async fn delete_user(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    changing_access(state, move |state| async move {
        let ways = Ways::of(&state.auth);
        let deleted = managed_users::delete(&state.db, Some(&ways), id).await?;
        tracing::info!(user = id, by = admin.id, "deleted a User");
        state.events.streams().end(id);
        let events = std::iter::once(LiveEvent::UserDeleted { user_id: id })
            .chain(
                deleted
                    .user_groups
                    .into_iter()
                    .map(|user_group_id| LiveEvent::UserGroupChanged { user_group_id }),
            )
            .chain(
                deleted
                    .collections
                    .into_iter()
                    .map(|collection_id| LiveEvent::CollectionChanged { collection_id }),
            )
            .collect();
        Ok(((), Some(events)))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// For someone who has no username yet, the one to give them.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct PasswordReset {
    /// Needed for someone who only signs in through the identity provider,
    /// and gives them both ways in. Left out for anyone else.
    #[schema(example = "kim")]
    username: Option<String>,
}

/// Give a User a Temporary password
///
/// For someone who forgot theirs, or who has only signed in through the
/// identity provider. The answer has it, the only time it is shown. The
/// password they had stops working, and their sessions end; their tokens
/// keep working. It takes an Administrator's browser session.
#[utoipa::path(
    post,
    path = "/api/users/{id}/password",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User's id.")),
    request_body = PasswordReset,
    responses(
        (status = OK, description = "The User, and their Temporary password.",
            body = GivenPassword),
        (status = BAD_REQUEST, description = "They have no username, and none was given, or it \
            can't be one.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User.", body = ErrorBody),
        (status = CONFLICT, description = "Another User has the username, or they have one \
            already. Or they are the signed-in User, who changes their own password with \
            `PUT /api/me/password`.", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Too many passwords are being checked at \
            once: try again in a moment.", body = ErrorBody),
    ),
)]
async fn reset_user_password(
    AdminSession(admin): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<PasswordReset>,
) -> Result<Json<GivenPassword>, ApiError> {
    // It would sign them out before they have seen the password, and the
    // last Administrator would be locked out.
    if id == admin.id && admin.username.is_some() {
        return Err(ApiError::Conflict(
            "that is your own password: change it in your own settings".to_owned(),
        ));
    }
    let given = history::uninterrupted(async move {
        let (_, temporary) =
            users::reset_password(&state.db, id, input.username.as_deref()).await?;
        tracing::info!(user = id, by = admin.id, "gave a User a Temporary password");
        // Someone who had no password keeps their sessions, and connects
        // again.
        state.events.streams().end_sessions(id, None);
        state.events.publish(LiveEvent::UserChanged { user_id: id });
        Ok::<_, ApiError>(GivenPassword {
            user: managed_users::get(&state.db, id).await?,
            temporary_password: temporary.into_string(),
        })
    })
    .await?;
    Ok(Json(given))
}
