//! `/api/copies`: the Copies in Collections, with their Discs.
//!
//! A Copy has its own address, `/api/copies/{id}`, because it can move
//! between Collections. `GET /api/copies` lists, filters and searches them
//! across Collections (`?collection_id=` for one Collection's,
//! `?location_id=` for a Location's), and `/api/releases/{id}/copies` lists
//! a Release's. A Copy is edited as a whole, its Discs'
//! conditions included; Discs have no endpoints of their own.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    copies::{self, CopiesDeleted, Copy, CopyInput, CopyPage, CopySummary, NewCopy},
    discogs::push::{self, DiscogsPush},
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    listing::{self, CopyListParams, VALUES_MAX},
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_copies, create_copy))
        .routes(routes!(copy_summary))
        .routes(routes!(get_copy, replace_copy, delete_copy))
        .routes(routes!(delete_copies))
        .routes(routes!(list_release_copies))
        .routes(routes!(push_copy))
}

/// List, filter and search Copies
///
/// The Copies in every Collection the signed-in User may see, each with its
/// Release's summary, its Discs and its media condition. Every filter given
/// must hold. Ties are broken by title, then by id, so pages don't overlap.
#[utoipa::path(
    get,
    path = "/api/copies",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(CopyListParams),
    responses(
        (status = OK, description = "A page of Copies, and how many match.", body = CopyPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_copies(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<CopyListParams>,
) -> Result<Json<CopyPage>, ApiError> {
    Ok(Json(listing::copies(&state.db, &user, params).await?))
}

/// Which Copies to summarise.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct CopySummaryParams {
    /// Copies in this Collection. Repeat for any of several. Left out,
    /// every Collection the User may see, as in the list.
    #[serde(default)]
    #[param(style = Form, explode)]
    collection_id: Vec<i64>,
    /// Copies in this Location, and in every Location under it. Repeat for
    /// any of several. Left out, every Copy, with a Location or without.
    #[serde(default)]
    #[param(style = Form, explode)]
    location_id: Vec<i64>,
}

/// Summarise Copies
///
/// How many Copies are in the Collections the signed-in User may see (or
/// those asked for), or only in some Locations, how many of them are without a Location and not
/// graded, and their Releases' genres and years: the summary line above a
/// listing, and the choices its filters offer. Rip state and Holdings
/// counts join it with Rips and Holdings.
#[utoipa::path(
    get,
    path = "/api/copies/summary",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(CopySummaryParams),
    responses(
        (status = OK, description = "The summary.", body = CopySummary),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn copy_summary(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<CopySummaryParams>,
) -> Result<Json<CopySummary>, ApiError> {
    for (values, name) in [
        (&params.collection_id, "collection_id"),
        (&params.location_id, "location_id"),
    ] {
        if values.len() > VALUES_MAX {
            return Err(ApiError::BadRequest(format!(
                "{name} is given more than {VALUES_MAX} times"
            )));
        }
    }
    let CopySummaryParams {
        collection_id,
        location_id,
    } = params;
    Ok(Json(
        copies::summary(&state.db, &user, &collection_id, &location_id).await?,
    ))
}

/// List a Release's Copies
///
/// In every Collection, by when they were added. A Release has few Copies,
/// so the list isn't paged.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/copies",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id.")),
    responses(
        (status = OK, description = "Every Copy of the Release.", body = Vec<Copy>),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn list_release_copies(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Copy>>, ApiError> {
    copies::list_of_release(&state.db, &user, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// Add a Copy
///
/// To a Collection, as a copy of a Release, with a Disc of each of the
/// Release's Media. Give the Discs' conditions by the Medium each copies;
/// Discs left out are not graded.
#[utoipa::path(
    post,
    path = "/api/copies",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    request_body = NewCopy,
    responses(
        (
            status = CREATED,
            description = "The new Copy.",
            body = Copy,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "A field is invalid, there is no such Collection or Release, or a \
                Disc names a Medium that isn't the Release's.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
pub(crate) async fn create_copy(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<NewCopy>,
) -> Result<(StatusCode, WithETag, Json<Copy>), ApiError> {
    let copy = copies::create(&state.db, &user, &input).await?;
    tracing::info!(copy = copy.id, user = user.id, "added a Copy");
    publish_changed(&state, &copy);
    pushed(&state, &copy);
    Ok((StatusCode::CREATED, etag(copy.revision), Json(copy)))
}

/// Get a Copy
///
/// With its Release's summary, its Discs in their Media's order, its
/// media condition (its worst Disc's, or `null` while any Disc isn't
/// graded) and its rip state (its worst Disc's best Rip, `not_ripped` while
/// any Disc has none).
#[utoipa::path(
    get,
    path = "/api/copies/{id}",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    responses(
        (
            status = OK,
            description = "The Copy.",
            body = Copy,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
    ),
)]
async fn get_copy(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<Copy>), ApiError> {
    let found = copies::get(&state.db, &user, id).await?;
    Ok((etag(found.revision), Json(found)))
}

/// Confirmations for a change that reaches Discogs.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct ReplaceCopyParams {
    /// Moving a Copy that is a Discogs item to another Collection moves the
    /// item: it is added to the new Collection's account and then removed
    /// from the old one. `true` confirms that; without it, such a move is a
    /// 409 saying which accounts it changes.
    #[serde(default)]
    pub(crate) discogs_move: bool,
}

/// What deleting a Copy does on Discogs.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteCopyParams {
    /// `true` removes the Copy's Discogs item from its Collection's
    /// account too, in the background (see the Collection's Discogs
    /// pushes). Left out, nothing changes on Discogs.
    #[serde(default)]
    pub(crate) remove_from_discogs: bool,
}

/// Replace a Copy
///
/// Everything about it but its Release becomes what the body says, so a
/// field left out is cleared, and a Disc left out becomes ungraded. Another
/// `collection_id` moves it to that Collection.
///
/// When its Collection is linked to Discogs, the Copy is then pushed there
/// in the background: added to the account's collection if it isn't an item
/// yet and its Release is on Discogs, and its folder, conditions, Sleeve
/// Type and notes set on the item. `discogs_pushes` on the Copy says how
/// that goes.
///
/// Send the `ETag` of the Copy the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/copies/{id}",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Copy's id."),
        ReplaceCopyParams,
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Copy this edit started \
                from. Without it, or with `*`, the Copy is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = CopyInput,
    responses(
        (
            status = OK,
            description = "The Copy, changed.",
            body = Copy,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "A field is invalid, there is no such Collection, or a Disc names a \
                Medium that isn't the Release's.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "It moves a Discogs item to another Collection without \
                `discogs_move=true`, or its last move hasn't reached Discogs yet.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Copy has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_copy(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Query(params): Query<ReplaceCopyParams>,
    extract::Json(input): extract::Json<CopyInput>,
) -> Result<(WithETag, Json<Copy>), ApiError> {
    let allowed = if_match(&headers)?;
    let copy = copies::replace(
        &state.db,
        &user,
        id,
        &input,
        params.discogs_move,
        Expected::from(&allowed),
    )
    .await?;
    tracing::info!(copy = id, user = user.id, "changed a Copy");
    publish_changed(&state, &copy);
    pushed(&state, &copy);
    Ok((etag(copy.revision), Json(copy)))
}

/// Delete a Copy
///
/// With its Discs. A Copy whose Discs have Rips can't be deleted: delete
/// the Rips first. Its Discogs item stays unless `remove_from_discogs` is
/// `true`.
#[utoipa::path(
    delete,
    path = "/api/copies/{id}",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id."), DeleteCopyParams),
    responses(
        (status = NO_CONTENT, description = "The Copy is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Its Discs have Rips, it is being pushed to Discogs right now, or its \
                item is to be removed from Discogs and its Collection isn't linked.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn delete_copy(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<DeleteCopyParams>,
) -> Result<StatusCode, ApiError> {
    let deleted = copies::delete(&state.db, &user, id, params.remove_from_discogs).await?;
    tracing::info!(copy = id, user = user.id, "deleted a Copy");
    after_deleting(&state, &[deleted]).await;
    Ok(StatusCode::NO_CONTENT)
}

/// Tell of the deleted Copies, start the removals of their Discogs items,
/// and delete their photos' files.
async fn after_deleting(state: &AppState, deleted: &[copies::Deleted]) {
    if deleted.is_empty() {
        return;
    }
    for copy in deleted {
        state.events.publish(LiveEvent::CopyDeleted {
            copy_id: copy.id,
            collection_id: copy.collection_id,
            location_id: copy.location_id,
            release_id: copy.release_id,
        });
        if let Some(removal) = copy.discogs_removal {
            state.events.publish(LiveEvent::DiscogsPushChanged {
                push_id: removal,
                collection_id: copy.collection_id,
                copy_id: None,
                state: push::PushState::Pending,
            });
        }
    }
    if deleted.iter().any(|copy| copy.discogs_removal.is_some()) {
        push::kick(state);
    }
    // Their photos went with them; their files go once nothing else uses
    // them.
    crate::images::collect_quietly(state).await;
}

/// Copies to delete.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"copy_ids": [12, 40]}))]
struct DeleteCopiesInput {
    /// 1 to 1,000 Copies' ids.
    copy_ids: Vec<i64>,
    /// `true` removes the Copies' Discogs items from their Collections'
    /// accounts too, in the background. Copies that aren't Discogs items are
    /// deleted as without it. Left out, nothing changes on Discogs.
    #[serde(default)]
    remove_from_discogs: bool,
    /// `true` changes nothing: the answer is what deleting them would do
    /// now, so a page can say how many can't be deleted before asking.
    #[serde(default)]
    dry_run: bool,
}

/// Delete several Copies
///
/// Deletes those of the Copies that the User could delete one by one, with
/// their Discs, in one transaction, and leaves the others as they are,
/// listing them and why: their Discs have Rips, their Collection isn't the
/// User's to change, or they are being pushed to Discogs right now. No file
/// in a Media library is touched. Ids with no Copy the User may see are
/// skipped. With `dry_run`, nothing changes and the answer is what it would
/// do. One undo of its Change set brings them all back.
#[utoipa::path(
    post,
    path = "/api/copies/delete",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    request_body = DeleteCopiesInput,
    responses(
        (status = OK, description = "Which were deleted, and which were left and why.", body = CopiesDeleted),
        (status = BAD_REQUEST, description = "No ids, or more than 1,000.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn delete_copies(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<DeleteCopiesInput>,
) -> Result<Json<CopiesDeleted>, ApiError> {
    super::check_picked(&input.copy_ids, "Copies")?;
    let (done, deleted) = copies::delete_many(
        &state.db,
        &user,
        &input.copy_ids,
        input.remove_from_discogs,
        input.dry_run,
    )
    .await?;
    if !input.dry_run {
        tracing::info!(
            user = user.id,
            deleted = done.deleted.len(),
            kept = done.kept.len(),
            "deleted Copies"
        );
    }
    after_deleting(&state, &deleted).await;
    Ok(Json(done))
}

/// Push a Copy to Discogs
///
/// Now, in the background, as a save does: added to its Collection's
/// Discogs account if it isn't an item there, then its folder, conditions,
/// Sleeve Type and notes set on the item. `discogs_pushes` on the Copy, and
/// `discogs_push_changed` events, say how it goes.
#[utoipa::path(
    post,
    path = "/api/copies/{id}/discogs-push",
    tag = "copies",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Copy's id.")),
    responses(
        (status = ACCEPTED, description = "The push, pending.", body = DiscogsPush),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Copy.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "There is nothing to push it to: its Collection isn't linked to \
                Discogs, or it isn't an item and its Release isn't on Discogs. Or this server \
                doesn't push to Discogs (`discogs_push` in `GET /api/me`).",
            body = ErrorBody,
        ),
    ),
)]
async fn push_copy(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<DiscogsPush>), ApiError> {
    let push = push::push_copy(&state, &user, id).await?;
    Ok((StatusCode::ACCEPTED, Json(push)))
}

/// Publish and start the pushes a write asked for.
fn pushed(state: &AppState, copy: &Copy) {
    if copy
        .discogs_pushes
        .iter()
        .any(|push| push.state == push::PushState::Pending)
    {
        push::publish_for(state, copy);
        push::kick(state);
    }
}

fn publish_changed(state: &AppState, copy: &Copy) {
    state.events.publish(LiveEvent::CopyChanged {
        copy_id: copy.id,
        collection_id: copy.collection_id,
        location_id: copy.location_id,
        release_id: copy.release.id,
    });
}
