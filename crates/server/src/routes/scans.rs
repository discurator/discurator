//! Scans of Media libraries and their Found albums (ADR 0010, #59): starting
//! a Scan, what it changed, and reviewing what it found. Administrator-only
//! (`auth::Admin`). The review's web UI is #79.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::Admin,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    openapi::routes,
    scans::{
        self, ChangeKind, Scan, ScanChange, StartScan,
        albums::{
            self, CopyChoice, FoundAlbum, FoundAlbumChoice, FoundAlbumDetail, FoundAlbumFilter,
            FoundAlbumPage, ReleaseChoice,
        },
        confirm::{
            self, ConfirmFoundAlbum, ConfirmFoundAlbums, ConfirmedFoundAlbum, ConfirmedFoundAlbums,
        },
        matching,
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_media_library_scans, start_media_library_scan))
        .routes(routes!(get_scan))
        .routes(routes!(list_scan_changes))
        .routes(routes!(list_found_albums))
        .routes(routes!(confirm_found_albums))
        .routes(routes!(choose_for_found_albums))
        .routes(routes!(match_found_albums))
        .routes(routes!(get_found_album))
        .routes(routes!(choose_for_found_album))
        .routes(routes!(confirm_found_album))
        .routes(routes!(ignore_found_album))
        .routes(routes!(unignore_found_album))
        .routes(routes!(match_found_album))
}

/// Start a Scan of a Media library
///
/// Plans and queues the library's Scan, a `library_scan` job of one `scan`
/// of its root, skipping its Excluded paths: its Agent walks the tree and
/// sends every file it finds, which `scan_changed` counts. When the job
/// ends, a Scan that heard every file reconciles the library with them
/// (files checked and recognised where they moved, Holdings whose files
/// are all gone forgotten) and groups the files no Holding has into Found
/// albums, which are then matched in the background (`found_album_changed`
/// for each). Nothing on the disk changes. A Scan that didn't hear every
/// file changes nothing.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/scans",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = StartScan,
    responses(
        (status = CREATED, description = "The Scan, running.", body = Scan),
        (status = BAD_REQUEST, description = "The body is malformed, or there is no such Collection.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
        (status = CONFLICT, description = "Another Scan of the library hasn't ended, or the library follows another.", body = ErrorBody),
        (status = UNPROCESSABLE_ENTITY, description = "The library's Agent doesn't allow its root.", body = ErrorBody),
    ),
)]
async fn start_media_library_scan(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<extract::Json<StartScan>>,
) -> Result<(StatusCode, Json<Scan>), ApiError> {
    let input = body.map(|extract::Json(input)| input).unwrap_or_default();
    let scan = scans::start(&state, &user, id, &input).await?;
    Ok((StatusCode::CREATED, Json(scan)))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ScanListQuery {
    /// 1 to 100; default 20.
    limit: Option<i64>,
}

/// List a Media library's Scans
///
/// Newest first.
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/scans",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), ScanListQuery),
    responses(
        (status = OK, description = "Its Scans.", body = Vec<Scan>),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn list_media_library_scans(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<ScanListQuery>,
) -> Result<Json<Vec<Scan>>, ApiError> {
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 100".to_owned()));
    }
    Ok(Json(scans::list(&state.db, id, limit).await?))
}

/// Get a Scan
///
/// How it is going or went: the files its Agent has sent so far, and once
/// it succeeded, what reconciling changed (`summary`).
#[utoipa::path(
    get,
    path = "/api/scans/{id}",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Scan's id.")),
    responses(
        (status = OK, description = "The Scan.", body = Scan),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Scan.", body = ErrorBody),
    ),
)]
async fn get_scan(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Scan>, ApiError> {
    Ok(Json(scans::get(&state.db, id).await?))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ChangesQuery {
    /// Only changes of this kind.
    kind: Option<ChangeKind>,
    /// Only those after the change with this id.
    after: Option<i64>,
    /// 1 to 1,000; default 200.
    limit: Option<i64>,
}

/// List what a Scan changed
///
/// Every change reconciling made or found, in order: Holdings forgotten
/// and why, files moved, changed or missing, Found albums new, found with
/// other files, or gone.
#[utoipa::path(
    get,
    path = "/api/scans/{id}/changes",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Scan's id."), ChangesQuery),
    responses(
        (status = OK, description = "Its changes.", body = Vec<ScanChange>),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Scan.", body = ErrorBody),
    ),
)]
async fn list_scan_changes(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<ChangesQuery>,
) -> Result<Json<Vec<ScanChange>>, ApiError> {
    let limit = query.limit.unwrap_or(200);
    if !(1..=1000).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 1,000".to_owned()));
    }
    Ok(Json(
        scans::changes(&state.db, id, query.kind, query.after.unwrap_or(0), limit).await?,
    ))
}

/// List a Media library's Found albums
///
/// By folder unless `sort` says otherwise, with what matching suggested and what confirming would do
/// now (`proposal`).
#[utoipa::path(
    get,
    path = "/api/media-libraries/{id}/found-albums",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id."), FoundAlbumFilter),
    responses(
        (status = OK, description = "A page of them.", body = FoundAlbumPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn list_found_albums(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(filter): Query<FoundAlbumFilter>,
) -> Result<Json<FoundAlbumPage>, ApiError> {
    let preferences = &user.preferences.display_variants;
    Ok(Json(
        albums::list(&state.db, preferences, id, &filter).await?,
    ))
}

/// Confirm Found albums together
///
/// Each as its proposal says, on its own: one that can't be (no Release to
/// go by, its files another Holding's) is skipped, saying why. With
/// `strong` and no ids, every waiting album whose best suggestion is
/// strong: never by itself, only on this request.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/found-albums/confirm",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = ConfirmFoundAlbums,
    responses(
        (status = OK, description = "What was confirmed, and what was skipped.", body = ConfirmedFoundAlbums),
        (status = BAD_REQUEST, description = "The body is malformed, names no album and isn't `strong`, or names too many.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library.", body = ErrorBody),
    ),
)]
async fn confirm_found_albums(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<ConfirmFoundAlbums>,
) -> Result<Json<ConfirmedFoundAlbums>, ApiError> {
    Ok(Json(
        confirm::confirm_many(&state, &user, id, &input).await?,
    ))
}

/// What to choose for several Found albums at once.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ChooseForFoundAlbums {
    /// The library's Found albums, waiting for review.
    ids: Vec<i64>,
    /// Left out: each keeps its own; `null`: back to the best suggestion.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ReleaseChoice>)]
    release: Option<Option<ReleaseChoice>>,
    /// Left out: each keeps its own; `null`: back to the proposal.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<CopyChoice>)]
    copy: Option<Option<CopyChoice>>,
}

/// `Some(None)` for `null`, so a field given as `null` can be told from one
/// left out.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Choose for several Found albums
///
/// Sets the Release and Copy each is confirmed as, over its suggestion and
/// proposal: to set their Collection together, say, with `{"copy": {"kind":
/// "new_digital_copy", "collection_id": …}}`. A field left out keeps each
/// album's own choice; `null` goes back to its suggestion or proposal.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/found-albums/choose",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = ChooseForFoundAlbums,
    responses(
        (status = OK, description = "The albums, as they are now.", body = Vec<FoundAlbum>),
        (status = BAD_REQUEST, description = "The body is malformed, or names a Release, Copy or Collection that doesn't exist.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or one of the albums isn't its.", body = ErrorBody),
        (status = CONFLICT, description = "One of the albums isn't waiting for review.", body = ErrorBody),
    ),
)]
async fn choose_for_found_albums(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<ChooseForFoundAlbums>,
) -> Result<Json<Vec<FoundAlbum>>, ApiError> {
    let ours = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM found_albums
           WHERE media_library_id = $1 AND id = ANY($2)"#,
        id,
        &input.ids
    )
    .fetch_one(&state.db)
    .await?;
    let mut distinct = input.ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    if ours != distinct.len() as i64 {
        return Err(ApiError::NotFound);
    }
    let keep = albums::Keep {
        release: input.release.is_none(),
        copy: input.copy.is_none(),
    };
    let choice = FoundAlbumChoice {
        release: input.release.flatten(),
        copy: input.copy.flatten(),
    };
    let chosen = albums::choose(&state.db, &distinct, &choice, keep).await?;
    for album in &chosen {
        state.events.publish(LiveEvent::FoundAlbumChanged {
            found_album_id: album.id,
            media_library_id: album.media_library_id,
        });
    }
    Ok(Json(chosen))
}

/// Which Found albums to match again.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct MatchFoundAlbums {
    /// These of the library's. Left out or `null`: every one waiting for
    /// review. Empty: none.
    #[serde(default)]
    ids: Option<Vec<i64>>,
}

/// How many Found albums are matched again.
#[derive(Debug, Serialize, ToSchema)]
struct MatchingFoundAlbums {
    /// Those that were waiting for review, and now wait to be matched.
    count: usize,
}

/// Match Found albums again
///
/// Forgets the suggestions of the library's Found albums that wait for
/// review, the ones `ids` names or else all of them, and matches them again
/// in the background, asking the sources again: after Releases were added,
/// say, or the matching got better. The Release and Copy an Administrator chose
/// are kept, and those confirmed or ignored are left alone. Until it has been
/// matched, an album has no suggestion; `found_album_changed` says when
/// each is done. A large library's take hours.
#[utoipa::path(
    post,
    path = "/api/media-libraries/{id}/found-albums/match",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The library's id.")),
    request_body = MatchFoundAlbums,
    responses(
        (status = ACCEPTED, description = "How many are waiting to be matched.", body = MatchingFoundAlbums),
        (status = BAD_REQUEST, description = "The body is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such library, or one of the albums isn't its.", body = ErrorBody),
    ),
)]
async fn match_found_albums(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<extract::Json<MatchFoundAlbums>>,
) -> Result<(StatusCode, Json<MatchingFoundAlbums>), ApiError> {
    let input = body.map(|extract::Json(input)| input).unwrap_or_default();
    let count = matching::rematch_many(&state, id, input.ids.as_deref()).await?;
    Ok((StatusCode::ACCEPTED, Json(MatchingFoundAlbums { count })))
}

/// Get a Found album
///
/// With its files: tracks by disc and number with their tags and
/// properties, then its cover and Extra files.
#[utoipa::path(
    get,
    path = "/api/found-albums/{id}",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    responses(
        (status = OK, description = "The Found album.", body = FoundAlbumDetail),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album.", body = ErrorBody),
    ),
)]
async fn get_found_album(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FoundAlbumDetail>, ApiError> {
    Ok(Json(albums::get(&state.db, id).await?))
}

/// Choose for a Found album
///
/// The Release and Copy it is confirmed as, over its suggestion and
/// proposal; `null` (or left out) goes back to them.
#[utoipa::path(
    put,
    path = "/api/found-albums/{id}/choice",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    request_body = FoundAlbumChoice,
    responses(
        (status = OK, description = "The Found album, as it is now.", body = FoundAlbum),
        (status = BAD_REQUEST, description = "The body is malformed, or names a Release, Copy or Collection that doesn't exist.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't waiting for review.", body = ErrorBody),
    ),
)]
async fn choose_for_found_album(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(choice): extract::Json<FoundAlbumChoice>,
) -> Result<Json<FoundAlbum>, ApiError> {
    let album = albums::choose(&state.db, &[id], &choice, albums::Keep::default())
        .await?
        .remove(0);
    state.events.publish(LiveEvent::FoundAlbumChanged {
        found_album_id: album.id,
        media_library_id: album.media_library_id,
    });
    Ok(Json(album))
}

/// Confirm a Found album
///
/// Makes a Holding of its files as they are, nothing on the disk changing,
/// of the Release `release` names (else its proposal's), with the Copy
/// `copy` says (else its proposal's): the files of a physical Copy, a new
/// Digital Copy, or none. A Release from MusicBrainz or Discogs is created
/// if none is linked to it; one from the tags is made of them. The Holding
/// shows `tags_differ` and `paths_out_of_date` where the files differ from
/// the library's rules.
#[utoipa::path(
    post,
    path = "/api/found-albums/{id}/confirm",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    request_body = ConfirmFoundAlbum,
    responses(
        (status = CREATED, description = "The Holding, and what else was made.", body = ConfirmedFoundAlbum),
        (status = BAD_REQUEST, description = "The body is malformed, or names a Copy of another Release.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album, or the source has no such release.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't waiting for review, has no Release to go by, was found again with other files, another Holding has its files or folder, or its library follows another.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "MusicBrainz or Discogs failed.", body = ErrorBody),
    ),
)]
async fn confirm_found_album(
    Admin(user): Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<extract::Json<ConfirmFoundAlbum>>,
) -> Result<(StatusCode, Json<ConfirmedFoundAlbum>), ApiError> {
    let input = body.map(|extract::Json(input)| input).unwrap_or_default();
    let confirmed = confirm::confirm(&state, &user, id, &input).await?;
    Ok((StatusCode::CREATED, Json(confirmed)))
}

/// Ignore a Found album
///
/// Later Scans keep it ignored, until it is un-ignored.
#[utoipa::path(
    post,
    path = "/api/found-albums/{id}/ignore",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    responses(
        (status = OK, description = "The Found album, ignored.", body = FoundAlbum),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album.", body = ErrorBody),
        (status = CONFLICT, description = "It was confirmed.", body = ErrorBody),
    ),
)]
async fn ignore_found_album(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FoundAlbum>, ApiError> {
    let album = albums::set_ignored(&state.db, id, true).await?;
    state.events.publish(LiveEvent::FoundAlbumChanged {
        found_album_id: id,
        media_library_id: album.media_library_id,
    });
    Ok(Json(album))
}

/// Un-ignore a Found album
///
/// It waits for review again.
#[utoipa::path(
    post,
    path = "/api/found-albums/{id}/unignore",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    responses(
        (status = OK, description = "The Found album, waiting for review.", body = FoundAlbum),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album.", body = ErrorBody),
        (status = CONFLICT, description = "It was confirmed.", body = ErrorBody),
    ),
)]
async fn unignore_found_album(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<FoundAlbum>, ApiError> {
    let album = albums::set_ignored(&state.db, id, false).await?;
    state.events.publish(LiveEvent::FoundAlbumChanged {
        found_album_id: id,
        media_library_id: album.media_library_id,
    });
    if !album.matched {
        matching::spawn(&state, album.media_library_id);
    }
    Ok(Json(album))
}

/// Match a Found album again
///
/// Forgets its suggestions and matches it again in the background, asking
/// the sources again: after a source failed, say, or a Release was added
/// that it may be. `found_album_changed` says when it is done.
#[utoipa::path(
    post,
    path = "/api/found-albums/{id}/match",
    tag = "scans",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Found album's id.")),
    responses(
        (status = ACCEPTED, description = "It is waiting to be matched."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Found album.", body = ErrorBody),
        (status = CONFLICT, description = "It isn't waiting for review.", body = ErrorBody),
    ),
)]
async fn match_found_album(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    matching::rematch(&state, id).await?;
    Ok(StatusCode::ACCEPTED)
}
