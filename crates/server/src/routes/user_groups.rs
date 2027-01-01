//! `/api/user-groups`: the User groups, which every User sees and an
//! Administrator at a browser changes ([`crate::user_groups`]). Granting one
//! something on a Collection is part of its sharing
//! (`/api/collections/{id}/sharing`).

use std::collections::{BTreeSet, HashSet};

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::{Admin, AdminSession, User},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path},
    history,
    user_groups::{self, NewUserGroup, ProviderGroup, UserGroup, UserGroupUpdate},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_user_groups, create_user_group))
        .routes(routes!(
            get_user_group,
            update_user_group,
            delete_user_group
        ))
        .routes(routes!(add_user_group_member, remove_user_group_member))
        .routes(routes!(list_provider_groups))
}

/// List the identity provider's groups
///
/// The names that Users' last sign-ins through the provider had, to choose
/// a User group's `provider_group` from. One that nobody here is in isn't
/// known. Empty when the server has no identity provider.
#[utoipa::path(
    get,
    path = "/api/identity-provider/groups",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The groups seen, by name.", body = [ProviderGroup]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
    ),
)]
async fn list_provider_groups(
    Admin(_): Admin,
    State(state): State<AppState>,
) -> Result<Json<Vec<ProviderGroup>>, ApiError> {
    Ok(Json(user_groups::provider_groups(&state.db).await?))
}

/// List User groups
///
/// Every User group, by name, with who is in it and the Collections it has
/// a grant on that the signed-in User may see. There are few, so the list
/// isn't paged.
#[utoipa::path(
    get,
    path = "/api/user-groups",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "Every User group, by name.", body = [UserGroup]),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_user_groups(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<Vec<UserGroup>>, ApiError> {
    Ok(Json(user_groups::list(&state.db, &user).await?))
}

/// Make a User group
///
/// With nobody in it yet, or with everyone the identity provider has in the
/// group it names. It takes an Administrator's browser session: no API token
/// can change who sees what.
#[utoipa::path(
    post,
    path = "/api/user-groups",
    tag = "users",
    security(("session" = [])),
    request_body = NewUserGroup,
    responses(
        (status = CREATED, description = "The new User group.", body = UserGroup),
        (
            status = BAD_REQUEST,
            description = "The name is empty or too long.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = CONFLICT, description = "There is a User group by that name.", body = ErrorBody),
    ),
)]
async fn create_user_group(
    AdminSession(user): AdminSession,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<NewUserGroup>,
) -> Result<(StatusCode, Json<UserGroup>), ApiError> {
    let group = changing_access(state, move |state| async move {
        let group = user_groups::create(&state.db, &user, &input).await?;
        let user_group_id = group.id;
        tracing::info!(
            user_group = user_group_id,
            user = user.id,
            "made a User group"
        );
        Ok((
            group,
            Some(vec![LiveEvent::UserGroupChanged { user_group_id }]),
        ))
    })
    .await?;
    Ok((StatusCode::CREATED, Json(group)))
}

/// Get a User group
///
/// With who is in it, and the Collections it has a grant on that the
/// signed-in User may see: all of them for an Administrator, so that deleting
/// it can say which stop being shared with these Users.
#[utoipa::path(
    get,
    path = "/api/user-groups/{id}",
    tag = "users",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The User group's id.")),
    responses(
        (status = OK, description = "The User group.", body = UserGroup),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such User group.", body = ErrorBody),
    ),
)]
async fn get_user_group(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<UserGroup>, ApiError> {
    Ok(Json(user_groups::get(&state.db, &user, id).await?))
}

/// Change a User group
///
/// Its name, and which of the identity provider's groups its members come
/// from beside those added by hand. A field left out stays as it is. Naming a
/// group, or none, changes who is in it at once. It takes an Administrator's
/// browser session.
#[utoipa::path(
    patch,
    path = "/api/user-groups/{id}",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User group's id.")),
    request_body = UserGroupUpdate,
    responses(
        (status = OK, description = "The User group, changed.", body = UserGroup),
        (
            status = BAD_REQUEST,
            description = "The name is empty or too long.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User group.", body = ErrorBody),
        (status = CONFLICT, description = "Another User group has that name.", body = ErrorBody),
    ),
)]
async fn update_user_group(
    AdminSession(user): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<UserGroupUpdate>,
) -> Result<Json<UserGroup>, ApiError> {
    let group = changing_access(state, move |state| async move {
        let group = user_groups::update(&state.db, &user, id, &input).await?;
        tracing::info!(user_group = id, user = user.id, "changed a User group");
        Ok((
            group,
            Some(vec![LiveEvent::UserGroupChanged { user_group_id: id }]),
        ))
    })
    .await?;
    Ok(Json(group))
}

/// Delete a User group
///
/// Its grants go with it, so the Collections it had one on are no longer
/// shared with its members through it: `collections` of
/// `GET /api/user-groups/{id}` says which. It takes an Administrator's browser
/// session.
#[utoipa::path(
    delete,
    path = "/api/user-groups/{id}",
    tag = "users",
    security(("session" = [])),
    params(("id" = i64, Path, description = "The User group's id.")),
    responses(
        (status = NO_CONTENT, description = "The User group is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User group.", body = ErrorBody),
    ),
)]
async fn delete_user_group(
    AdminSession(user): AdminSession,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    changing_access(state, move |state| async move {
        user_groups::delete(&state.db, id).await?;
        tracing::info!(user_group = id, user = user.id, "deleted a User group");
        Ok((
            (),
            Some(vec![LiveEvent::UserGroupDeleted { user_group_id: id }]),
        ))
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Add someone to a User group
///
/// They get what its grants give at once. Adding someone who is in it
/// changes nothing. It takes an Administrator's browser session.
#[utoipa::path(
    put,
    path = "/api/user-groups/{id}/members/{user_id}",
    tag = "users",
    security(("session" = [])),
    params(
        ("id" = i64, Path, description = "The User group's id."),
        ("user_id" = i64, Path, description = "The User's id."),
    ),
    responses(
        (status = OK, description = "The User group, with them in it.", body = UserGroup),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (
            status = NOT_FOUND,
            description = "There is no such User group, or no such User.",
            body = ErrorBody,
        ),
    ),
)]
async fn add_user_group_member(
    AdminSession(user): AdminSession,
    State(state): State<AppState>,
    Path((id, member)): Path<(i64, i64)>,
) -> Result<Json<UserGroup>, ApiError> {
    let (db, by) = (state.db.clone(), user.id);
    changing_access(state, move |state| async move {
        let added = user_groups::add_member(&state.db, id, member).await?;
        if added {
            tracing::info!(
                user_group = id,
                member,
                user = by,
                "added someone to a User group"
            );
        }
        let events = added.then(|| vec![LiveEvent::UserGroupChanged { user_group_id: id }]);
        Ok(((), events))
    })
    .await?;
    Ok(Json(user_groups::get(&db, &user, id).await?))
}

/// Take someone out of a User group
///
/// They lose what only its grants gave them at once. Taking out someone who
/// isn't in it changes nothing. Someone who is in it through the identity
/// provider too (`from_provider`) stays: only leaving the provider's group
/// takes them out. It takes an Administrator's browser session.
#[utoipa::path(
    delete,
    path = "/api/user-groups/{id}/members/{user_id}",
    tag = "users",
    security(("session" = [])),
    params(
        ("id" = i64, Path, description = "The User group's id."),
        ("user_id" = i64, Path, description = "The User's id."),
    ),
    responses(
        (
            status = OK,
            description = "The User group, without them unless they are in it through the \
                identity provider.",
            body = UserGroup,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The User isn't an Administrator. Or they are, but the request came with a \
                token instead of a browser session.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such User group.", body = ErrorBody),
    ),
)]
async fn remove_user_group_member(
    AdminSession(user): AdminSession,
    State(state): State<AppState>,
    Path((id, member)): Path<(i64, i64)>,
) -> Result<Json<UserGroup>, ApiError> {
    let (db, by) = (state.db.clone(), user.id);
    changing_access(state, move |state| async move {
        let removed = user_groups::remove_member(&state.db, id, member).await?;
        if removed {
            tracing::info!(
                user_group = id,
                member,
                user = by,
                "took someone out of a User group"
            );
        }
        let events = removed.then(|| vec![LiveEvent::UserGroupChanged { user_group_id: id }]);
        Ok(((), events))
    })
    .await?;
    Ok(Json(user_groups::get(&db, &user, id).await?))
}

/// Do `change` to who is in User groups, or to the groups themselves, and
/// give what it answers. With that it says which events to publish about the
/// groups it changed, or `None` if nothing changed. The streams that are open
/// then follow it at once: the bus learns who may see what before anything
/// more is published, and each Collection one of those groups has or had a
/// grant on gets a `collection_changed`, for whoever could see it before or
/// can now, so that a page someone may no longer see finds out.
///
/// It runs to its end once begun, even if the client goes away: the bus
/// would go on sending someone just taken out what they may not see.
pub(super) async fn changing_access<T, F>(
    state: AppState,
    change: impl FnOnce(AppState) -> F + Send + 'static,
) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: Future<Output = Result<(T, Option<Vec<LiveEvent>>), ApiError>> + Send,
{
    history::uninterrupted(async move {
        let mut before = state.events.sharing().of_user_groups();
        let (answer, events) = change(state.clone()).await?;
        let Some(events) = events else {
            return Ok(answer);
        };
        state.events.sharing().refresh(&state.db).await;
        let mut groups = HashSet::new();
        for event in events {
            if let LiveEvent::UserGroupChanged { user_group_id }
            | LiveEvent::UserGroupDeleted { user_group_id } = &event
            {
                groups.insert(*user_group_id);
            }
            state.events.publish(event);
        }
        let now = state.events.sharing().of_user_groups();
        let collections: BTreeSet<i64> = before
            .iter()
            .chain(&now)
            .filter(|(_, sharing)| {
                let mut granted = sharing.user_groups.iter();
                granted.any(|grant| groups.contains(&grant.user_group_id))
            })
            .map(|(collection, _)| *collection)
            .collect();
        for collection_id in collections {
            state.events.publish_shared(
                before.remove(&collection_id),
                LiveEvent::CollectionChanged { collection_id },
            );
        }
        Ok(answer)
    })
    .await
}
