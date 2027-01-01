//! `/api/collections/{id}/discogs`: linking a Collection to a Discogs
//! account, and the account's folders and fields as Discurator keeps them
//! (`discogs::accounts`).
//!
//! The account's personal access token goes in once, with `PUT`, and never
//! comes back out: responses only say whose it is and when Discogs last
//! accepted it.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    discogs::{
        accounts::{self, Account, FieldList, FolderList, Link, LinkInput},
        conditions::{self, KeptMapping, Mapping},
        filter::{self, ImportFilter, KeptImportFilter},
        folders::{self, Applied, FolderMappings, FolderMappingsInput},
        push::{self, DiscogsPush, ListFilter, PushKind, PushPage, PushState},
    },
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
    revision::{Expected, WithETag, etag, if_match},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_discogs_link, link_discogs, unlink_discogs))
        .routes(routes!(refresh_discogs_link))
        .routes(routes!(list_discogs_folders))
        .routes(routes!(list_discogs_fields))
        .routes(routes!(
            get_discogs_condition_mapping,
            set_discogs_condition_mapping
        ))
        .routes(routes!(
            get_discogs_import_filter,
            set_discogs_import_filter
        ))
        .routes(routes!(list_discogs_pushes))
        .routes(routes!(retry_discogs_push))
        .routes(routes!(
            get_discogs_folder_mappings,
            set_discogs_folder_mappings
        ))
        .routes(routes!(apply_discogs_folder_mappings))
        .routes(routes!(dismiss_dropped_discogs_folder_mappings))
}

/// Which of a Collection's Discogs pushes to list.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct PushListParams {
    /// Only those in this state, such as `failed`.
    state: Option<PushState>,
    /// Only updates, or only removals.
    kind: Option<PushKind>,
    /// `true` for only those with `problems` (with `state=done`, the ones
    /// pushed with something left out), `false` for only those without.
    has_problems: Option<bool>,
    /// 1 to 200; 50 when left out.
    #[param(minimum = 1, maximum = 200)]
    limit: Option<i64>,
    #[param(minimum = 0)]
    offset: Option<i64>,
}

/// List a Collection's Discogs pushes
///
/// What was, or is to be, pushed to the Collection's Discogs account: each
/// Copy's update (adding it there and setting its item's folder and fields,
/// kept once done), and the removals of items (of deleted Copies, and of
/// moved Copies in the account they left), the latest changed first. A
/// removal's Copy may be gone, so it is listed here and not only on its
/// Copy. What needs a look is `?state=failed`, and
/// `?state=done&has_problems=true` for those pushed with something left out.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/pushes",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id."), PushListParams),
    responses(
        (status = OK, description = "A page of pushes, and how many match.", body = PushPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn list_discogs_pushes(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<PushListParams>,
) -> Result<Json<PushPage>, ApiError> {
    let limit = params.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 200".to_owned()));
    }
    let offset = params.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let filter = ListFilter {
        state: params.state,
        kind: params.kind,
        has_problems: params.has_problems,
        limit,
        offset,
    };
    Ok(Json(push::list(&state.db, &user, id, &filter).await?))
}

/// Retry a Discogs push
///
/// Now: a failed push, one waiting for its next attempt, or a Copy's update
/// that is done, to push the Copy again (say, after mapping the account's
/// condition options).
#[utoipa::path(
    post,
    path = "/api/discogs-pushes/{id}/retry",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The push's id.")),
    responses(
        (status = ACCEPTED, description = "The push, pending.", body = DiscogsPush),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such push.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "It is running, or it is a removal that is done. Or this server \
                doesn't push to Discogs (`discogs_push` in `GET /api/me`).",
            body = ErrorBody,
        ),
    ),
)]
async fn retry_discogs_push(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(StatusCode, Json<DiscogsPush>), ApiError> {
    let push = push::retry(&state, &user, id).await?;
    Ok((StatusCode::ACCEPTED, Json(push)))
}

/// A Collection's Discogs link
///
/// Which Discogs account the Collection is linked to, if any, and whether
/// the server can link Collections at all (it needs a secret key).
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The link.", body = Link),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn get_discogs_link(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Link>, ApiError> {
    Ok(Json(accounts::get(&state, &user, id).await?))
}

/// Link a Collection to a Discogs account
///
/// With the account's personal access token, which Discogs is asked about
/// first: it must accept it, and it says whose it is. The account's folders
/// and fields are fetched and kept. Linking a linked Collection again
/// replaces its link, with a new token for the same account or another
/// account's. An account can be linked to only one Collection.
#[utoipa::path(
    put,
    path = "/api/collections/{id}/discogs",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = LinkInput,
    responses(
        (status = OK, description = "The account the Collection is linked to now.", body = Account),
        (status = BAD_REQUEST, description = "The token is empty or malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Collection is linked to the account, or the server has no \
                secret key to keep the token sealed with.",
            body = ErrorBody,
        ),
        (status = UNPROCESSABLE_ENTITY, description = "Discogs refused the token.", body = ErrorBody),
        (
            status = BAD_GATEWAY,
            description = "Discogs failed, or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn link_discogs(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<LinkInput>,
) -> Result<Json<Account>, ApiError> {
    Ok(Json(accounts::link(&state, &user, id, &input).await?))
}

/// Unlink a Collection from Discogs
///
/// Forgets the token and the account's folders and fields. Nothing changes
/// on Discogs. Unlinking a Collection that isn't linked does nothing.
#[utoipa::path(
    delete,
    path = "/api/collections/{id}/discogs",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = NO_CONTENT, description = "The Collection isn't linked any more."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
    ),
)]
async fn unlink_discogs(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    accounts::unlink(&state, &user, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Refresh a Collection's Discogs account
///
/// Asks Discogs again, with the token the Collection was linked with,
/// whether it still accepts it, and for the account's username, folders
/// and fields. Reading the folders or fields does this by itself once they
/// are a day old.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/discogs/refresh",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The account, refreshed.", body = Account),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Collection isn't linked, Discogs no longer accepts its token, the \
                token can't be used (the server has no secret key, or it doesn't open), or the \
                Collection was linked again while this asked Discogs.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "Discogs failed, or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn refresh_discogs_link(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Account>, ApiError> {
    Ok(Json(accounts::refresh(&state, &user, id).await?))
}

/// A Collection's Discogs folders
///
/// The folders of its Discogs account's collection, as Discogs last listed
/// them: "All" (0) and "Uncategorized" (1), and the account's own. A Copy's
/// `discogs_folder_id` is one of their ids. Refreshed first when a day old;
/// when Discogs can't be asked then, what is kept is served, and
/// `refreshed_at` says how old it is.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/folders",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The folders, in Discogs' order.", body = FolderList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn list_discogs_folders(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FolderList>, ApiError> {
    Ok(Json(accounts::folders(&state, &user, id).await?))
}

/// A Collection's Discogs fields
///
/// The fields of its Discogs account's collection, with their options:
/// Media Condition, Sleeve Condition and Notes, which every account has,
/// and any the account added, such as Sleeve Type. Each says what it holds
/// of a Copy (`role`), and each option the condition its text names
/// (`grade`). Each option of Media Condition and Sleeve Condition also says
/// what Discurator reads it as (`condition`: by its text, or by the
/// Collection's condition mapping; `null` for one of the account's own
/// options that isn't mapped yet) and whether a Copy's grade is pushed as
/// it (`pushed`). Refreshed first when a day old, as the folders are; a
/// mapping of an option that is gone, or now names a grade itself, is
/// dropped then.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/fields",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The fields, in Discogs' order.", body = FieldList),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn list_discogs_fields(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FieldList>, ApiError> {
    Ok(Json(accounts::fields(&state, &user, id).await?))
}

/// A Collection's Discogs condition mapping
///
/// What the Collection's User says its Discogs account's own Media
/// Condition and Sleeve Condition options mean, such as "Needs Cleaning"
/// for VG: options whose text names no grade, which the import can't read
/// otherwise. And, for grades several options mean, which one a Copy's
/// grade is pushed to Discogs as. As kept, without asking Discogs.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/condition-mapping",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (
            status = OK,
            description = "The mapping, with its revision, which `ETag` gives too.",
            body = KeptMapping,
            headers(("ETag" = String, description = "The mapping's revision, `\"<revision>\"`.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn get_discogs_condition_mapping(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<KeptMapping>), ApiError> {
    let kept = conditions::get(&state, &user, id).await?;
    Ok((etag(kept.revision), Json(kept)))
}

/// Map a Collection's Discogs condition options
///
/// Replaces the mapping whole: each of the account's own Media Condition
/// and Sleeve Condition options listed means the grade given (`null` is not
/// graded), and those left out are unmapped. Options whose text names a
/// grade, or "Not Graded", mean that and can't be mapped. A Media
/// Condition option can't mean `Generic` or `No Cover`. `pushed` picks the
/// option a grade is pushed to Discogs as, among the options that mean it
/// (by their text or this mapping). The next import run reads the
/// account's items through the new mapping, filling in the conditions
/// pending suggested Copies were left without.
///
/// Send the `ETag` of the mapping the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of putting
/// back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/collections/{id}/discogs/condition-mapping",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Collection's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the mapping this edit started \
                from. Without it, or with `*`, the mapping is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = Mapping,
    responses(
        (
            status = OK,
            description = "The mapping as kept now, with its new revision.",
            body = KeptMapping,
            headers(("ETag" = String, description = "The mapping's revision, `\"<revision>\"`.")),
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The mapping has changed since the revision `If-Match` names. Fetch \
                it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
        (
            status = BAD_REQUEST,
            description = "An option isn't one of the account's own condition options as last \
                fetched, is listed twice, or can't mean the grade given; or a pick isn't an \
                option meaning its grade.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn set_discogs_condition_mapping(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<Mapping>,
) -> Result<(WithETag, Json<KeptMapping>), ApiError> {
    let allowed = if_match(&headers)?;
    let kept = conditions::set(&state, &user, id, &input, Expected::from(&allowed)).await?;
    Ok((etag(kept.revision), Json(kept)))
}

/// A Collection's Discogs import filter
///
/// Which of its Discogs account's collection items the Collection is for,
/// by format (such as "CD only") and by folder: the import suggests only
/// those. Items that are Copies already stay linked whatever it says.
/// Empty lists take everything, as a new link does.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/import-filter",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (
            status = OK,
            description = "The filter, with its revision, which `ETag` gives too.",
            body = KeptImportFilter,
            headers(("ETag" = String, description = "The filter's revision, `\"<revision>\"`.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn get_discogs_import_filter(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<KeptImportFilter>), ApiError> {
    let kept = filter::get(&state, &user, id).await?;
    Ok((etag(kept.revision), Json(kept)))
}

/// Set a Collection's Discogs import filter
///
/// Replaces it whole. An item of the account's collection is suggested
/// only when any of its formats (Discogs' names, such as `CD`, `Vinyl` or
/// `Box Set`, ignoring case) is one of `formats`, and it is filed in one
/// of `folder_ids`; an empty list takes any. Suggested Copies of items the
/// filter doesn't take are withdrawn now (deleted, dismissed ones too:
/// `withdrawn` says how many), and each import run leaves such items out
/// and counts them (`items_skipped`). Copies are never touched: an item
/// that is a Copy stays linked, and keeps syncing, whatever the filter
/// says.
///
/// Send the `ETag` of the filter the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since.
#[utoipa::path(
    put,
    path = "/api/collections/{id}/discogs/import-filter",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Collection's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the filter this edit started \
                from. Without it, or with `*`, the filter is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = ImportFilter,
    responses(
        (
            status = OK,
            description = "The filter as kept now, with its new revision, and how many \
                suggested Copies it withdrew.",
            body = KeptImportFilter,
            headers(("ETag" = String, description = "The filter's revision, `\"<revision>\"`.")),
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The filter has changed since the revision `If-Match` names. Fetch \
                it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
        (
            status = BAD_REQUEST,
            description = "A format is empty, too long or one of too many, or a folder isn't \
                one of the account's folders as last fetched (or is 0, \"All\").",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
pub(crate) async fn set_discogs_import_filter(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<ImportFilter>,
) -> Result<(WithETag, Json<KeptImportFilter>), ApiError> {
    let allowed = if_match(&headers)?;
    let kept = filter::set(&state, &user, id, &input, Expected::from(&allowed)).await?;
    Ok((etag(kept.revision), Json(kept)))
}

/// A Collection's Discogs folders from Locations
///
/// Locations mapped to its Discogs account's folders (#88): a Copy whose
/// Location is one of them, or under one, takes the deepest one's folder
/// when its Location changes. With how many Copies applying them would
/// change, and the mappings dropped because their folder was gone.
#[utoipa::path(
    get,
    path = "/api/collections/{id}/discogs/folder-mappings",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "The mappings.", body = FolderMappings),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn get_discogs_folder_mappings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FolderMappings>, ApiError> {
    Ok(Json(folders::get(&state, &user, id).await?))
}

/// Set a Collection's Discogs folders from Locations
///
/// Replaces every mapping. No Copy changes until their Location does, or
/// the mappings are applied (`…/folder-mappings/apply`).
#[utoipa::path(
    put,
    path = "/api/collections/{id}/discogs/folder-mappings",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    request_body = FolderMappingsInput,
    responses(
        (status = OK, description = "The mappings now.", body = FolderMappings),
        (
            status = BAD_REQUEST,
            description = "A Location is mapped twice or doesn't exist, or a folder isn't one of \
                the account's.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn set_discogs_folder_mappings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<FolderMappingsInput>,
) -> Result<Json<FolderMappings>, ApiError> {
    Ok(Json(folders::replace(&state, &user, id, &input).await?))
}

/// Apply a Collection's Discogs folders from Locations
///
/// Every Copy in a mapped Location (or under one) whose folder is another
/// takes the mapping's, and its push is queued: the items move on Discogs
/// at the pace pushes go.
#[utoipa::path(
    post,
    path = "/api/collections/{id}/discogs/folder-mappings/apply",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = OK, description = "What changed.", body = Applied),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn apply_discogs_folder_mappings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Applied>, ApiError> {
    Ok(Json(folders::apply(&state, &user, id).await?))
}

/// Dismiss the dropped Discogs folder mappings
///
/// Forgets the notes of mappings dropped because their folder was gone from
/// Discogs, once someone has seen them.
#[utoipa::path(
    delete,
    path = "/api/collections/{id}/discogs/folder-mappings/dropped",
    tag = "collections",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Collection's id.")),
    responses(
        (status = NO_CONTENT, description = "Dismissed."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = FORBIDDEN,
            description = "The signed-in User may see the Collection but not change it.",
            body = ErrorBody,
        ),
        (status = NOT_FOUND, description = "There is no such Collection.", body = ErrorBody),
        (status = CONFLICT, description = "The Collection isn't linked.", body = ErrorBody),
    ),
)]
async fn dismiss_dropped_discogs_folder_mappings(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    folders::dismiss_dropped(&state, &user, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
