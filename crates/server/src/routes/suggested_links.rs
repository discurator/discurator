//! `/api/link-search` and `/api/suggested-links` (ADR 0014, #697, #698):
//! the Link search, which finds Releases' and Artists' missing MusicBrainz
//! or Discogs entry in the background, and the Suggested links it finds, to
//! link or dismiss.
//! Any signed-in User may use them, but not with a Read-only token.

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;

use crate::openapi::routes;
use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    revision::{Expected, if_match},
    suggested_links::{
        self, SuggestedLink, SuggestedLinkFilter, SuggestedLinkPage,
        link::{self, LinkInput, LinkResult, LinkStrongInput},
        search::{self, LinkSearch, LinkSearchInput, LinkSearchPreview},
        sheet::{self, SheetCandidateInput, SheetCandidates, SheetSearchInput},
    },
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(get_link_search, start_link_search))
        .routes(routes!(cancel_link_search))
        .routes(routes!(resume_link_search))
        .routes(routes!(preview_link_search))
        .routes(routes!(list_suggested_links))
        .routes(routes!(dismiss_suggested_link))
        .routes(routes!(link_suggested_link))
        .routes(routes!(link_strong_suggested_links))
        .routes(routes!(search_suggested_link_source))
        .routes(routes!(grade_suggested_link_candidate))
}

/// The latest Link search, if one has run, and the one before it.
#[derive(Debug, Serialize, ToSchema)]
struct LinkSearchStatus {
    search: Option<LinkSearch>,
    /// The search that ended before `search` started, as it was then: the
    /// last finished one, to show while another runs (#710).
    previous: Option<LinkSearch>,
}

/// Get the Link search
///
/// The latest Link search, with its progress, or `null` before the first,
/// and the one that ended before it started. Its progress also comes as
/// `link_search_changed`.
#[utoipa::path(
    get,
    path = "/api/link-search",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The latest Link search.", body = LinkSearchStatus),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn get_link_search(
    _user: User,
    State(state): State<AppState>,
) -> Result<Json<LinkSearchStatus>, ApiError> {
    Ok(Json(LinkSearchStatus {
        search: search::latest(&state.db).await?,
        previous: search::previous(&state.db).await?,
    }))
}

/// Start a Link search
///
/// Searches the chosen Releases and Artists that are linked to exactly one
/// of MusicBrainz and Discogs for their entry in the other (or in
/// `source`), in the background, one at a time, Releases first, and
/// answers the search as it starts; its progress comes as `link_search_changed`. What it finds
/// becomes Suggested links; it links nothing. It asks the sources at their
/// pace, in a lane that gives way to everyone's lookups, so thousands take
/// hours. Discogs is asked with the token of the User who
/// starts it. One runs at a time for the household.
#[utoipa::path(
    post,
    path = "/api/link-search",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    request_body = LinkSearchInput,
    responses(
        (status = ACCEPTED, description = "The search, started.", body = LinkSearch),
        (status = BAD_REQUEST, description = "Both ids and a filter, or a filter out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "A search is running already, or it would look in Discogs and the User \
                has no Discogs account.",
            body = ErrorBody,
        ),
    ),
)]
async fn start_link_search(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<LinkSearchInput>,
) -> Result<(StatusCode, Json<LinkSearch>), ApiError> {
    let search = search::start(&state, &user, input).await?;
    tracing::info!(
        user = user.id,
        total = search.total,
        "started a Link search"
    );
    Ok((StatusCode::ACCEPTED, Json(search)))
}

/// Preview a Link search
///
/// What starting one with this body would do, changing nothing: how many
/// of the chosen Releases and Artists it would search, in which source,
/// which it would skip and why, whether the User has a Discogs account to ask with,
/// whether a search is running now, and about how long it would take. A
/// Read-only token may ask.
#[utoipa::path(
    post,
    path = "/api/link-search/preview",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    request_body = LinkSearchInput,
    responses(
        (status = OK, description = "What it would take.", body = LinkSearchPreview),
        (status = BAD_REQUEST, description = "Both ids and a filter, or a filter out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn preview_link_search(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<LinkSearchInput>,
) -> Result<Json<LinkSearchPreview>, ApiError> {
    Ok(Json(search::preview(&state, &user, &input).await?))
}

/// Stop the Link search
///
/// Stops the running search at the next Release or Artist. What it found so far is
/// kept, and it can be resumed.
#[utoipa::path(
    post,
    path = "/api/link-search/cancel",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = OK, description = "The search, stopped.", body = LinkSearch),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = CONFLICT, description = "No search is running.", body = ErrorBody),
    ),
)]
async fn cancel_link_search(
    user: User,
    State(state): State<AppState>,
) -> Result<Json<LinkSearch>, ApiError> {
    let search = search::cancel(&state).await?;
    tracing::info!(user = user.id, "stopped the Link search");
    Ok(Json(search))
}

/// Resume the Link search
///
/// Carries a failed, interrupted or cancelled search on from the one after
/// the last it searched, asking Discogs with the token of the
/// User who resumes it.
#[utoipa::path(
    post,
    path = "/api/link-search/resume",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    responses(
        (status = ACCEPTED, description = "The search, running again.", body = LinkSearch),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "There is no stopped search, or it would look in Discogs and the User \
                has no Discogs account.",
            body = ErrorBody,
        ),
    ),
)]
async fn resume_link_search(
    user: User,
    State(state): State<AppState>,
) -> Result<(StatusCode, Json<LinkSearch>), ApiError> {
    let search = search::resume(&state, &user).await?;
    tracing::info!(user = user.id, "resumed the Link search");
    Ok((StatusCode::ACCEPTED, Json(search)))
}

/// List Suggested links
///
/// Newest first unless `sort` says otherwise, each with its Release or Artist and its candidates, best
/// first: what each is, how strong, why, and the Release or Artist already
/// linked to it, if any (most likely a duplicate Release, or an Artist to
/// merge into). One linked to the source since is no longer listed.
#[utoipa::path(
    get,
    path = "/api/suggested-links",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    params(SuggestedLinkFilter),
    responses(
        (status = OK, description = "A page of Suggested links.", body = SuggestedLinkPage),
        (status = BAD_REQUEST, description = "A parameter out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_suggested_links(
    user: User,
    State(state): State<AppState>,
    Query(filter): Query<SuggestedLinkFilter>,
) -> Result<Json<SuggestedLinkPage>, ApiError> {
    let preferences = &user.preferences.display_variants;
    Ok(Json(
        suggested_links::list(&state.db, preferences, &filter).await?,
    ))
}

/// Whether a Suggested link is dismissed.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct DismissInput {
    /// `true` to dismiss it (no match on that source), `false` to take
    /// that back.
    dismissed: bool,
}

/// Dismiss a Suggested link
///
/// A dismissed one isn't listed unless asked for (`dismissed=true`), and
/// later searches skip its object unless told to include dismissed ones.
#[utoipa::path(
    patch,
    path = "/api/suggested-links/{id}",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Suggested link's id.")),
    request_body = DismissInput,
    responses(
        (status = OK, description = "The Suggested link.", body = SuggestedLink),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Suggested link.", body = ErrorBody),
    ),
)]
async fn dismiss_suggested_link(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<DismissInput>,
) -> Result<Json<SuggestedLink>, ApiError> {
    let link = suggested_links::dismiss(&state.db, &user, id, input.dismissed).await?;
    tracing::info!(
        suggested_link = id,
        user = user.id,
        dismissed = input.dismissed,
        "dismissed a Suggested link"
    );
    state.events.publish(LiveEvent::SuggestedLinksChanged {});
    Ok(Json(link))
}

/// Link a Suggested link
///
/// Links the Release or Artist to one of the candidates, or to any other
/// ID or link of the source's, or, given nothing, to the preselected one.
/// It sets the link and pulls nothing: the fields stay as they are. A
/// Release keeps the source's document as its snapshot (fetched then, for
/// another ID), and its credited Artists' Suggested links take what its
/// snapshots now say. An Artist's Holdings are retagged. One Change set,
/// which `change_set_id` names.
#[utoipa::path(
    post,
    path = "/api/suggested-links/{id}/link",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Suggested link's id."),
        (
            "If-Match" = Option<String>, Header,
            description = "The Release's or Artist's revision as read (`revision`): linking \
                fails with 412 if it has changed since.",
        ),
    ),
    request_body = LinkInput,
    responses(
        (status = OK, description = "What was linked.", body = LinkResult),
        (status = BAD_REQUEST, description = "Not an ID or link of the source's.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = NOT_FOUND, description = "No such Suggested link, or the source has no such release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "It is linked to the source by now, another Release or Artist is linked \
                to that ID (an Artist's names it in `held_by`), nothing is preselected, or Discogs \
                needs an account.",
            body = ErrorBody,
        ),
        (status = PRECONDITION_FAILED, description = "It changed since `If-Match`.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The source failed.", body = ErrorBody),
    ),
)]
async fn link_suggested_link(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<LinkInput>,
) -> Result<Json<LinkResult>, ApiError> {
    let allowed = if_match(&headers)?;
    let done = link::link_one(&state, &user, id, input, Expected::from(&allowed)).await?;
    tracing::info!(
        suggested_link = id,
        user = user.id,
        "linked a Suggested link"
    );
    Ok(Json(done))
}

/// Link all strong matches
///
/// Links every Suggested link (of `kind` and `source`, if given) whose
/// preselected candidate is Strong, each to it, as linking one does. Those
/// that can't be linked any more are skipped, saying why. One Change set
/// for them all, so they are undone as one.
#[utoipa::path(
    post,
    path = "/api/suggested-links/link-strong",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    request_body = LinkStrongInput,
    responses(
        (status = OK, description = "What was linked and what skipped.", body = LinkResult),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
    ),
)]
async fn link_strong_suggested_links(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<LinkStrongInput>,
) -> Result<Json<LinkResult>, ApiError> {
    let done = link::link_strong(&state, input).await?;
    tracing::info!(
        user = user.id,
        linked = done.linked.len(),
        skipped = done.skipped.len(),
        "linked strong Suggested links"
    );
    Ok(Json(done))
}

/// Search the source from a Suggested link
///
/// One search of the source the Suggested link looks in (a barcode, a
/// catalogue number, or free text; an Artist by its name), its results
/// graded against the Release or Artist as the Link search grades them,
/// with `strength`, `why`, `linked_to` and the per-Track comparison, before
/// anything is linked. Every result is kept, whatever agrees. With `keep`,
/// they join the Suggested link's candidates. Asked at once, in the lane
/// people's lookups use; Discogs with the User's own token.
#[utoipa::path(
    post,
    path = "/api/suggested-links/{id}/search",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Suggested link's id.")),
    request_body = SheetSearchInput,
    responses(
        (status = OK, description = "What the search found, graded.", body = SheetCandidates),
        (status = BAD_REQUEST, description = "Not exactly one of `barcode`, `catalogue_number` and `text`.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Suggested link.", body = ErrorBody),
        (status = CONFLICT, description = "Searching Discogs needs a Discogs account.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The source failed.", body = ErrorBody),
    ),
)]
async fn search_suggested_link_source(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<SheetSearchInput>,
) -> Result<Json<SheetCandidates>, ApiError> {
    Ok(Json(sheet::search(&state, &user, id, input).await?))
}

/// Grade an ID for a Suggested link
///
/// Fetches the release (or artist) an ID or link names and answers it as a
/// candidate graded against the Release or Artist, so it can be shown
/// beside it before it is linked. With `keep`, it joins the Suggested
/// link's candidates (a release with its document, so linking it then
/// needs no request).
#[utoipa::path(
    post,
    path = "/api/suggested-links/{id}/candidate",
    tag = "suggested-links",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Suggested link's id.")),
    request_body = SheetCandidateInput,
    responses(
        (status = OK, description = "The candidate, graded.", body = SheetCandidates),
        (status = BAD_REQUEST, description = "Not an ID or link of the source's.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "A Read-only token.", body = ErrorBody),
        (status = NOT_FOUND, description = "No such Suggested link, or the source has no such release or artist.", body = ErrorBody),
        (status = CONFLICT, description = "Searching Discogs needs a Discogs account.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "The source failed.", body = ErrorBody),
    ),
)]
async fn grade_suggested_link_candidate(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<SheetCandidateInput>,
) -> Result<Json<SheetCandidates>, ApiError> {
    Ok(Json(sheet::candidate(&state, &user, id, input).await?))
}
