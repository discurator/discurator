//! `/api/media-libraries`: the Media libraries on the Agents' machines,
//! previews of how they name a Release's folders and files, and their
//! trash, for signed-in Users. Only an Administrator makes, changes, moves or
//! deletes one, or empties its trash (`auth::Admin`).

use std::num::NonZeroU32;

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
    auth::{Admin, User},
    bulk::BulkJob,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    following::{
        self, dry_run,
        pause::{self, RemovalPage, RemovalParams, Resume},
        restorable::{self, RestorableIdParams, RestorableIds, RestorablePage, RestorableParams},
        restore::{self, RestoreInput},
    },
    media_libraries::{
        self, MediaLibrary, MediaLibraryInput, Preview, PreviewSettings,
        deletion::{self, Deletion},
        naming::Naming,
        trash::{self, EmptyTrash, Emptying, Trash},
    },
    revision::{Expected, WithETag, etag, if_match},
    stopped::StoppedBy,
    text::Preferences,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_media_libraries, create_media_library))
        .routes(routes!(
            get_media_library,
            replace_media_library,
            delete_media_library
        ))
        .routes(routes!(get_media_library_deletion))
        .routes(routes!(preview_naming))
        .routes(routes!(preview_media_library))
        .routes(routes!(get_media_library_trash))
        .routes(routes!(empty_media_library_trash))
        .routes(routes!(list_media_library_removals))
        .routes(routes!(resume_media_library))
        .routes(routes!(try_media_library_again))
        .routes(routes!(list_media_library_restorable))
        .routes(routes!(list_media_library_restorable_ids))
        .routes(routes!(create_restore))
}

/// Get a Media library's trash
///
/// What the library's trash (`.discurator-trash/` in its root) holds, as
/// far as the server knows: every file a job moved there and no job has
/// removed, by trash folder, oldest first. A folder is named by when the
/// job that filled it was planned, and is as old as the last file that went
/// there. Files put there otherwise aren't counted.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/trash",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (status = OK, description = "The library's trash.", body = Trash),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn get_media_library_trash(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Trash>, ApiError> {
    Ok(Json(trash::get(&state.db, id).await?))
}

/// Empty a Media library's trash
///
/// Plans the job that removes the library's trash folders: every one, or
/// those whose last file went there more than `older_than_days` days ago,
/// each with everything in it (files the server didn't record too). The job is planned, a dry run listing
/// the folders it removes, until it is executed
/// (`POST /api/jobs/{id}/execute`), or queued at once with `execute`. When
/// more files have gone into one of its folders by the time it would run, the
/// server stops it, and nothing is removed. Libraries with `trash_retention_days` are emptied of older folders by
/// themselves, hourly. The job's progress is `job_changed`, and the
/// library's new `trash_size` is a `media_library_changed` once it ends.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/trash/empty",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = EmptyTrash,
    responses(
        (status = CREATED, description = "The job is planned, or queued with `execute`.", body = Emptying),
        (status = BAD_REQUEST, description = "The body is malformed, or `older_than_days` is over 3,650.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "Another job emptying the trash hasn't ended, or nothing in the trash is that old.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn empty_media_library_trash(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<extract::Json<EmptyTrash>>,
) -> Result<(StatusCode, Json<Emptying>), ApiError> {
    let input = body.map(|extract::Json(input)| input).unwrap_or_default();
    let emptying = trash::empty(&state, id, &input, Some(user.id)).await?;
    Ok((StatusCode::CREATED, Json(emptying)))
}

/// List what a following library's source has no longer
///
/// The Holdings a library that follows another has, and its source no
/// longer: those that would be removed while it is paused, those on their
/// way out, and those an Administrator keeps (`kept`). By folder.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/removals",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The following library's id."), RemovalParams),
    responses(
        (status = OK, description = "The Holdings.", body = RemovalPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows no other.", body = ErrorBody),
    ),
)]
async fn list_media_library_removals(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<RemovalParams>,
) -> Result<Json<RemovalPage>, ApiError> {
    Ok(Json(pause::list(&state, id, &params).await?))
}

/// Answer a paused library
///
/// A library that follows another pauses when more than 10 of its Holdings
/// and more than 5% of them would be removed, counting those of the last 24
/// hours: an unmounted disk makes its source look empty. This says what
/// becomes of them, and the library carries on. `remove` moves them to its
/// trash; `keep` leaves them where they are, and when the source has the
/// same music again they are matched with it, not copied again.
///
/// In a library that isn't paused, `remove` is about the Holdings it kept
/// before.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/resume",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The following library's id.")),
    request_body = Resume,
    responses(
        (status = OK, description = "The library, which carries on.", body = MediaLibrary),
        (status = BAD_REQUEST, description = "The body is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "More Holdings would be removed by now than `holdings`, and the \
                           message says how many; or the library follows no other, or isn't \
                           paused and keeps none but those being restored from it.",
            body = ErrorBody,
        ),
        (status = UNPROCESSABLE_ENTITY, description = "`remove` without `holdings`.", body = ErrorBody),
    ),
)]
async fn resume_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<Resume>,
) -> Result<Json<MediaLibrary>, ApiError> {
    pause::resume(&state, id, user.id, &input).await?;
    media_libraries::get(&state.db, id)
        .await?
        .map(Json)
        .ok_or(ApiError::NotFound)
}

/// List what can be restored from a Mirror
///
/// What a Mirror has that the library it follows no longer has as it was:
/// Holdings that were removed there, while their files are in the Mirror's
/// trash (`removed`), were kept (`kept`), or wait for an answer while the
/// Mirror is paused (`waiting`); and Holdings with files a verify or a Scan
/// found damaged or missing (`damaged`). `why_not` says why one can't be
/// restored now; the dry run looks closer.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/restorable",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Mirror's id."), RestorableParams),
    responses(
        (status = OK, description = "What can be restored.", body = RestorablePage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows no other.", body = ErrorBody),
    ),
)]
async fn list_media_library_restorable(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<RestorableParams>,
) -> Result<Json<RestorablePage>, ApiError> {
    Ok(Json(restorable::list(&state, id, &params).await?))
}

/// List the ids of what can be restored from a Mirror
///
/// All that match, on every page of the list, as `items` to plan a restore
/// of; without what is being restored already.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/restorable/ids",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Mirror's id."), RestorableIdParams),
    responses(
        (status = OK, description = "What to restore them by.", body = RestorableIds),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows no other.", body = ErrorBody),
    ),
)]
async fn list_media_library_restorable_ids(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<RestorableIdParams>,
) -> Result<Json<RestorableIds>, ApiError> {
    Ok(Json(restorable::ids(&state, id, &params).await?))
}

/// Plan restoring files from a Mirror
///
/// Puts files back in the library a Mirror follows, from the Mirror: a bulk
/// job of the action `restore`, whose `media_library_id` is the Mirror and
/// `target_media_library_id` the library the files go back to. This plans it,
/// a dry run that changes nothing; `POST /api/bulk-jobs/{id}/execute` carries
/// it out. An item that can't be restored is skipped, saying why.
///
/// A Holding that was removed is one of the library again, at its old folder
/// if that is free, else at the next number's. A damaged file goes to the
/// library's trash and the Mirror's takes its place, if it is still what the
/// last verify or Scan found. Every file is checked by its hash.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/restores",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Mirror's id.")),
    request_body = RestoreInput,
    responses(
        (status = CREATED, description = "The bulk job, being planned.", body = BulkJob),
        (
            status = BAD_REQUEST,
            description = "The body is malformed, or names nothing, too much, something twice, or \
                           what is in neither library.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library isn't a Mirror.", body = ErrorBody),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "An Agent doesn't allow its library's root or is too old, or the server \
                           can't relay files between the two.",
            body = ErrorBody,
        ),
    ),
)]
async fn create_restore(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<RestoreInput>,
) -> Result<(StatusCode, Json<BulkJob>), ApiError> {
    let bulk = restore::create(&state, id, &input, user.id).await?;
    Ok((StatusCode::CREATED, Json(bulk)))
}

/// Try a following library again
///
/// Starts bringing it in step now, with the files that failed, instead of
/// when each is due: after making room on a full disk, for example. The
/// tries it makes by itself go on as before, and a paused library stays
/// paused.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/try-again",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The following library's id.")),
    responses(
        (status = ACCEPTED, description = "The round starts; the library says how it goes."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "The library follows no other.", body = ErrorBody),
    ),
)]
async fn try_media_library_again(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    following::try_again(&state, id).await?;
    tracing::info!(
        library = id,
        user = user.id,
        "a following library is tried again by hand"
    );
    Ok(StatusCode::ACCEPTED)
}

/// Which libraries to list.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ListQuery {
    /// Only this Agent's.
    agent_id: Option<i64>,
}

/// List Media libraries
///
/// Every library, by name. There are few, so the list isn't paged.
#[utoipa::path(
    get,
    path = "/api/media-libraries",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(ListQuery),
    responses(
        (status = OK, description = "The libraries.", body = Vec<MediaLibrary>),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_media_libraries(
    _user: User,
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<MediaLibrary>>, ApiError> {
    Ok(Json(
        media_libraries::list(&state.db, query.agent_id).await?,
    ))
}

/// Create a Media library
///
/// On an Agent that can host Media libraries, under one of the roots its
/// configuration allows, and not inside or around another library on the
/// same Agent. Nothing is written on the Agent's machine yet.
///
/// With `follows`, it follows another library from the start: the server
/// alone changes its files, to keep it in step with its source. Its folder is
/// looked at first: an empty one is filled at once, and one that has files
/// waits for an Administrator to confirm what is to become of them
/// (`GET /api/media-libraries/{id}/follow-dry-run`).
#[utoipa::path(
    post,
    path = "/api/media-libraries",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    request_body = MediaLibraryInput,
    responses(
        (
            status = CREATED,
            description = "The new library.",
            body = MediaLibrary,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name, root path, a pattern or a Variant preference list is \
                           malformed, or there is no such Agent.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another library has that name, or its root overlaps this one on \
                           the same Agent.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The Agent can't host Media libraries, or doesn't allow them there \
                           (or hasn't said where it does), or the library can't follow what \
                           `follows` says: no such library, one that follows another itself, \
                           or a kind that can't be made yet; or it is on its source's Agent \
                           and is given a highest speed or copying hours.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn create_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<MediaLibraryInput>,
) -> Result<(StatusCode, WithETag, Json<MediaLibrary>), ApiError> {
    if let Some(Some(follows)) = &input.follows {
        crate::following::check_reach(&state, input.agent_id, follows).await?;
    }
    let library = media_libraries::create(&state.db, &input, Some(user.id)).await?;
    tracing::info!(
        library = library.id,
        agent = library.agent_id,
        root = library.root_path,
        user = user.id,
        "created a Media library"
    );
    state.events.publish(LiveEvent::MediaLibraryChanged {
        media_library_id: library.id,
        agent_id: library.agent_id,
    });
    Ok((StatusCode::CREATED, etag(library.revision), Json(library)))
}

/// Get a Media library
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (
            status = OK,
            description = "The library.",
            body = MediaLibrary,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn get_media_library(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<MediaLibrary>), ApiError> {
    media_libraries::get(&state.db, id)
        .await?
        .map(|found| (etag(found.revision), Json(found)))
        .ok_or(ApiError::NotFound)
}

/// Replace a Media library
///
/// Rename it, change how it names things, or move it to another root or
/// Agent, checked as on create. A field left out takes its default. A
/// library staying where it is can be changed even while its Agent no
/// longer allows its root. Moving it moves no files yet. What a library
/// follows can't be changed: `follows` left out, or as it is, stays. Its
/// speed and hours can, and those left out of `follows` stay too.
///
/// Send the `ETag` of the Media library the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/media-libraries/{id}",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The library's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Media library this edit started \
                from. Without it, or with `*`, the Media library is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = MediaLibraryInput,
    responses(
        (
            status = OK,
            description = "The library, changed.",
            body = MediaLibrary,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name, root path, a pattern or a Variant preference list is \
                           malformed, or there is no such Agent.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another library has that name, its root overlaps this one on the \
                           same Agent, or it follows another and can't have a Scan schedule, \
                           or it would move while it has a dry run of following.",
            body = ErrorBody,
        ),
        (
            status = UNPROCESSABLE_ENTITY,
            description = "The library would move to an Agent that can't host Media \
                           libraries, or to a root the Agent doesn't allow, or `follows` isn't \
                           what it follows, or gives a highest speed or copying hours to one \
                           on its source's Agent.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Media library has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<MediaLibraryInput>,
) -> Result<(WithETag, Json<MediaLibrary>), ApiError> {
    let before = media_libraries::get(&state.db, id).await?;
    let allowed = if_match(&headers)?;
    let library = media_libraries::replace(
        &state.db,
        id,
        &input,
        Expected::from(&allowed),
        Some(user.id),
    )
    .await?;
    tracing::info!(
        library = id,
        agent = library.agent_id,
        root = library.root_path,
        user = user.id,
        "changed a Media library"
    );
    state.events.publish(LiveEvent::MediaLibraryChanged {
        media_library_id: id,
        agent_id: library.agent_id,
    });
    if let Some(follows) = &library.follows {
        // For the file under way too.
        state.following.speed.set(id, follows.max_mbit_per_second);
    }
    crate::following::changed(&state, id);
    // Its Holdings' tags take the forms its tag preferences pick.
    if before.is_some_and(|before| before.tag_variants != library.tag_variants) {
        crate::holdings::retag::changed(&state, crate::holdings::retag::Changed::Library(id));
    }
    Ok((etag(library.revision), Json(library)))
}

/// See what deleting a Media library does
///
/// How many Holdings the server forgets with it, and what has to end first.
/// Nothing is deleted.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/deletion",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    responses(
        (status = OK, description = "What deleting it does.", body = Deletion),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn get_media_library_deletion(
    _: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Deletion>, ApiError> {
    Ok(Json(deletion::get(&state.db, id).await?))
}

/// What the User was told that goes with a Media library.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub(crate) struct DeleteMediaLibraryParams {
    /// How many Holdings may be forgotten with the library: `holdings` of
    /// `GET …/deletion`. Left out, a library that has any isn't deleted,
    /// unless it follows another. With more by now, it isn't either.
    #[param(minimum = 0, example = 1204)]
    forget_holdings: Option<i64>,
}

/// Delete a Media library
///
/// The server forgets the library, and its Holdings if `forget_holdings`
/// says how many it has; no file is touched. Their Releases, Copies and Rips
/// stay. The Collections it was the default library of have none afterwards.
/// One that follows another is forgotten with its Holdings unasked. One that
/// others follow, or that has a staged Rip or work under way, can't be
/// deleted: `GET …/deletion` says what is in the way.
#[utoipa::path(
    delete,
    path = "/api/media-libraries/{id}",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), DeleteMediaLibraryParams),
    responses(
        (status = NO_CONTENT, description = "The library is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "It has Holdings and `forget_holdings` isn't given, or it has more by now; or something is in the way.", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_media_library(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<DeleteMediaLibraryParams>,
) -> Result<StatusCode, ApiError> {
    let reading = dry_run::job(&state.db, id).await?;
    let deleted = media_libraries::delete(&state.db, id, params.forget_holdings).await?;
    if let Some(job_id) = reading {
        crate::transfers::stop(&state, job_id, StoppedBy::User).await?;
    }
    tracing::info!(
        library = id,
        user = user.id,
        holdings = params.forget_holdings,
        "deleted a Media library"
    );
    state.events.publish(LiveEvent::MediaLibraryDeleted {
        media_library_id: id,
        agent_id: deleted.agent_id,
    });
    for collection_id in deleted.collections {
        state
            .events
            .publish(LiveEvent::CollectionChanged { collection_id });
    }
    // It is done, whatever becomes of these: none can start without it.
    for job_id in deleted.planned {
        if let Err(error) = crate::transfers::stop(&state, job_id, StoppedBy::Server).await {
            tracing::error!(
                job = job_id,
                error = &error as &dyn std::error::Error,
                "couldn't stop a Job planned in a Media library that was deleted"
            );
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Naming settings to try on a Release, as a library being created or
/// edited has them. A field left out takes its default.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "release_id": 1,
    "folder_pattern": "{album_artist}/<{year} - >{album}",
    "path_variants": ["ja-Latn"],
}))]
struct NamingPreview {
    /// The Release to name.
    release_id: i64,
    /// Default `{album_artist}/<{year} - >{album}`.
    #[serde(default = "media_libraries::default_folder_pattern")]
    folder_pattern: String,
    /// Default `CD{disc}`; empty for none.
    #[serde(default = "media_libraries::default_medium_pattern")]
    medium_pattern: String,
    /// Default `{track:02} - {title}`.
    #[serde(default = "media_libraries::default_track_pattern")]
    track_pattern: String,
    /// Default `[]`: the Originals.
    #[serde(default)]
    path_variants: Preferences,
    /// Default `[]`: the Originals.
    #[serde(default)]
    tag_variants: Preferences,
    /// Which of the Holdings in the same folder this would be: from 2 on,
    /// its folder gets the distinguishing number. Default 1.
    #[serde(default)]
    #[schema(value_type = Option<u32>, minimum = 1, example = 2)]
    holding: Option<NonZeroU32>,
}

/// Preview naming settings
///
/// What a library with these patterns and Variant preference lists would
/// call a Release's folders and files, and the names it would put in their
/// tags. Patterns are checked as on create, so this also says whether they
/// can be saved.
#[utoipa::path(
    post,
    path = "/api/media-libraries/preview",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    request_body = NamingPreview,
    responses(
        (status = OK, description = "The names.", body = Preview),
        (
            status = BAD_REQUEST,
            description = "A pattern or a Variant preference list is malformed.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
    ),
)]
async fn preview_naming(
    _user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<NamingPreview>,
) -> Result<Json<Preview>, ApiError> {
    let naming = Naming::parse(
        &input.folder_pattern,
        &input.medium_pattern,
        &input.track_pattern,
    )
    .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let settings = PreviewSettings {
        naming: &naming,
        path_variants: &input.path_variants,
        tag_variants: &input.tag_variants,
        holding: input.holding,
    };
    Ok(Json(
        media_libraries::preview(&state.db, input.release_id, settings).await?,
    ))
}

/// Which Release to preview a library's naming with.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct PreviewQuery {
    /// The Release to name.
    release_id: i64,
    /// Which of the Holdings in the same folder this would be: from 2 on,
    /// its folder gets the distinguishing number. Default 1.
    #[param(value_type = Option<u32>, minimum = 1)]
    holding: Option<NonZeroU32>,
}

/// Preview a Media library's naming
///
/// What the library would call a Release's folders and files, and the
/// names it would put in their tags.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/preview",
    tag = "media_libraries",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), PreviewQuery),
    responses(
        (status = OK, description = "The names.", body = Preview),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = NOT_FOUND,
            description = "There is no such library, or no such Release.",
            body = ErrorBody,
        ),
    ),
)]
async fn preview_media_library(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<PreviewQuery>,
) -> Result<Json<Preview>, ApiError> {
    let library = media_libraries::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let naming = library.naming()?;
    let settings = PreviewSettings {
        naming: &naming,
        path_variants: &library.path_variants,
        tag_variants: &library.tag_variants,
        holding: query.holding,
    };
    Ok(Json(
        media_libraries::preview(&state.db, query.release_id, settings).await?,
    ))
}
