//! Creating a Release from a source's release, and pulling fields from it
//! into a Release: `POST /api/releases/import`, and
//! `/api/releases/{id}/pull/{source}` (the diff, and pulling).
//!
//! The sources are MusicBrainz and Discogs. How each field is pulled is in
//! [`crate::pull`]'s docs.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::holdings::retag;
use crate::{
    AppState,
    auth::User,
    discogs,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    musicbrainz,
    pull::{
        self, Diff, Pulled, Selection,
        combined::{self, CombinedDiff, CombinedRequest},
    },
    releases::Release,
    revision::{Expected, WithETag, etag, if_match},
    snapshots::{ExternalId, Source},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(import_release))
        .routes(routes!(pull_diff, pull_fields))
        .routes(routes!(combined_pull_diff, combined_pull))
}

/// Which Snapshots to compare with.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct CombinedDiffParams {
    /// MusicBrainz's Snapshot; left out, its newest.
    musicbrainz_snapshot_id: Option<i64>,
    /// Discogs' Snapshot; left out, its newest.
    discogs_snapshot_id: Option<i64>,
}

/// Compare a Release with both its sources
///
/// The Release's values beside each source it is linked to (#862): that
/// source's own diff, from its newest Snapshot (or the one given), fetched
/// only when it has none, and for each field whether each source's value is
/// the Release's, differs or is missing, and whether it changed upstream
/// since it was last pulled from there. A source the Release isn't linked to
/// is `null`. Each list (`labels`, `genres`, `isrcs`) has the list Combine
/// would give, each entry with where it comes from, and the entries left
/// out as duplicates. A source that has to be fetched and doesn't answer is
/// `null` too, and listed in `failed` with why, while the comparison goes on
/// with the other (#943); fetch it again (`POST
/// /api/releases/{id}/snapshots`) and compare again to try it again. Only
/// when no source answers is the comparison an error. Answers the Release's
/// `ETag`, as `revision`, to pull with as `If-Match`.
#[utoipa::path(
    get,
    path = "/api/releases/{id}/pull",
    tag = "pull",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Release's id."), CombinedDiffParams),
    responses(
        (status = OK, description = "The Release beside both sources.", body = CombinedDiff),
        (
            status = BAD_REQUEST,
            description = "A snapshot isn't of the release the Release is linked to there, or \
                one is given for a source it isn't linked to.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "No source answered, and the first no longer has the release or no \
                Collection's Discogs token can be used to fetch it; or a snapshot given is gone \
                (compare again).",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "No source answered, and the first failed or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn combined_pull_diff(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(params): Query<CombinedDiffParams>,
) -> Result<(WithETag, Json<CombinedDiff>), ApiError> {
    let diff = combined::diff(
        &state,
        &user,
        id,
        params.musicbrainz_snapshot_id,
        params.discogs_snapshot_id,
    )
    .await?;
    Ok((etag(diff.revision), Json(diff)))
}

/// Pull fields from both sources
///
/// For each field picked, MusicBrainz's value, Discogs', or for `labels`,
/// `genres` and `isrcs` both combined with the Release's own (#862); the
/// fields left out keep the Release's. One Change set, undone as one.
/// Send the comparison's `ETag` as `If-Match`, so a Release changed while
/// the User was picking is refused rather than pulled into. A source that
/// has to be fetched and doesn't answer fails the Pull only when a field is
/// picked from it; Combine combines the sources that answered (#943).
/// Answers the comparison afterwards.
#[utoipa::path(
    post,
    path = "/api/releases/{id}/pull",
    tag = "pull",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the comparison the picks were made \
                from. Without it, or with `*`, the Release is pulled into whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = CombinedRequest,
    responses(
        (status = OK, description = "The Release beside both sources after the pull.", body = CombinedDiff),
        (
            status = BAD_REQUEST,
            description = "Nothing is picked, a source picked isn't linked, a field that isn't a \
                list is to be combined, or a value doesn't fit the Release.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The tracklist would lose a Medium that Copies have Discs of, a source \
                no longer has the release, or a snapshot given is gone (compare again).",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Release has changed since the revision `If-Match` names: compare \
                again, and pick from that.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "A source picked from failed, or kept limiting requests.",
            body = ErrorBody,
        ),
    ),
)]
async fn combined_pull(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(request): extract::Json<CombinedRequest>,
) -> Result<(WithETag, Json<CombinedDiff>), ApiError> {
    let allowed = if_match(&headers)?;
    let pulled = combined::pull(&state, &user, id, &request, Expected::from(&allowed)).await?;
    tracing::info!(release = id, user = user.id, picks = ?request.picks, "pulled fields from both sources");
    publish(&state, id, &pulled);
    let diff = combined::diff(
        &state,
        &user,
        id,
        request.musicbrainz_snapshot_id,
        request.discogs_snapshot_id,
    )
    .await?;
    Ok((etag(diff.revision), Json(diff)))
}

/// The release of a source to create a Release from.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = ReleaseImportRequest, example = json!({"source": "discogs", "external_id": "7789130"}))]
pub struct ImportRequest {
    pub source: Source,
    /// The source's ID for the release: a Discogs release number, or a
    /// MusicBrainz release ID. Kept in its canonical form: the number
    /// without leading zeros, the ID lowercase and hyphenated.
    pub external_id: String,
}

/// A Release created from a source's release.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = ReleaseImport)]
pub struct ImportResponse {
    pub release: Release,
    /// What of the source's release didn't map, such as a country without
    /// an ISO code, for people.
    pub warnings: Vec<String>,
}

/// Tell everyone the Release (and the Artists its Pull changed) changed,
/// and retag its Holdings: for a Pull of any kind.
pub(crate) fn publish(state: &AppState, release_id: i64, pulled: &Pulled) {
    for artist_id in pulled.changed_artists() {
        state.events.publish(LiveEvent::ArtistChanged { artist_id });
    }
    // An Artist given an ID may tag it in its Holdings.
    for &artist_id in &pulled.linked_artists {
        retag::changed(state, retag::Changed::Artist(artist_id));
    }
    state
        .events
        .publish(LiveEvent::ReleaseChanged { release_id });
    retag::changed(state, retag::Changed::Release(release_id));
}

/// Create a Release from a source's release
///
/// With every field pulled from it (see the pull diff for how they map),
/// linked to it, and with the release as fetched as its first snapshot.
/// Each of the release's artists is the Artist linked to it, or a new
/// Artist. A MusicBrainz release's pseudo-releases are fetched too, for the
/// Variants of its titles, and kept as snapshots.
#[utoipa::path(
    post,
    path = "/api/releases/import",
    tag = "pull",
    security(("session" = []), ("personal_token" = [])),
    request_body = ImportRequest,
    responses(
        (status = CREATED, description = "The new Release.", body = ImportResponse),
        (
            status = BAD_REQUEST,
            description = "The ID is malformed, it is a MusicBrainz pseudo-release, or a value \
                doesn't fit a Release.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "The source has no such release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "A Release is already linked to the release, or no Collection's \
                Discogs token can be used (see `/api/discogs`).",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed, or kept limiting requests.", body = ErrorBody),
    ),
)]
async fn import_release(
    user: User,
    State(state): State<AppState>,
    extract::Json(request): extract::Json<ImportRequest>,
) -> Result<(StatusCode, Json<ImportResponse>), ApiError> {
    let external_id = ExternalId::parse(request.source, &request.external_id)?;
    let linked = match external_id {
        ExternalId::Discogs(id) => discogs::linked(&state.db, &[id]).await?.get(&id).copied(),
        ExternalId::MusicBrainz(id) => musicbrainz::linked(&state.db, &[id])
            .await?
            .get(&id)
            .copied(),
    };
    if let Some(release_id) = linked {
        return Err(ApiError::Conflict(format!(
            "Release {release_id} is already linked to {} release {external_id}",
            request.source.name()
        )));
    }
    let pull::Fetched {
        raw,
        related,
        upstream,
        ..
    } = pull::fetch(
        &state,
        &external_id,
        discogs::accounts::token_for(&state, &user, None),
    )
    .await?;
    let (release, pulled) = pull::create(
        &state.db,
        &state.musicbrainz,
        &external_id,
        &raw,
        &related,
        &upstream,
    )
    .await?;
    for warning in &upstream.warnings {
        tracing::warn!(release = release.id, source = ?request.source, %external_id, "{warning}");
    }
    tracing::info!(
        release = release.id,
        user = user.id,
        source = ?request.source,
        %external_id,
        created_artists = pulled.created_artists.len(),
        linked_artists = pulled.linked_artists.len(),
        "created a Release from a source"
    );
    publish(&state, release.id, &pulled);
    Ok((
        StatusCode::CREATED,
        Json(ImportResponse {
            release,
            warnings: upstream.warnings,
        }),
    ))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct DiffParams {
    /// The snapshot to compare with, one of the Release's from this source.
    /// By default the newest, fetched first if there is none yet.
    snapshot_id: Option<i64>,
}

/// Compare a Release with a source
///
/// Each field as the Release has it and as the source's snapshot has it,
/// whether they differ, where the field was last pulled from, and whether
/// the source changed it since. It reads a stored snapshot: fetch a newer
/// one with `POST /api/releases/{id}/snapshots` first to see what the
/// source says now. A MusicBrainz release's Variants come from the newest
/// snapshots of its pseudo-releases (`related_snapshots`).
#[utoipa::path(
    get,
    path = "/api/releases/{id}/pull/{source}",
    tag = "pull",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("source" = Source, Path, description = "The source to compare with."),
        DiffParams,
    ),
    responses(
        (status = OK, description = "The Release beside the source, field by field.", body = Diff),
        (
            status = BAD_REQUEST,
            description = "The snapshot isn't of the release the Release is linked to.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release isn't linked to a release of the source, the source no \
                longer has it, no Collection's Discogs token can be used to fetch it, or the \
                Release has no snapshot `snapshot_id` (it may have been deleted).",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed, or kept limiting requests.", body = ErrorBody),
    ),
)]
async fn pull_diff(
    user: User,
    State(state): State<AppState>,
    Path((id, source)): Path<(i64, Source)>,
    Query(params): Query<DiffParams>,
) -> Result<Json<Diff>, ApiError> {
    let snapshot = pull::snapshot(&state, &user, id, source, params.snapshot_id).await?;
    let related = pull::related(&state.db, id, &snapshot).await?;
    Ok(Json(pull::diff(&state.db, id, &snapshot, &related).await?))
}

/// Which fields to pull, and from which snapshot.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = PullRequest, example = json!({"fields": ["title", "tracklist"], "snapshot_id": 12}))]
pub struct PullRequest {
    /// `"all"`, or the fields to pull.
    pub fields: Selection,
    /// The snapshot to pull from, as the diff showed it. By default the
    /// newest.
    #[serde(default)]
    pub snapshot_id: Option<i64>,
}

/// Pull fields from a source into a Release
///
/// Copies the chosen fields' values from the source's snapshot into the
/// Release, in one transaction, and records each pull. A title's Variants
/// stay unless `title_variants` (or `tracklist_variants`) is pulled, which
/// sets the source's beside the Release's own; Media and Tracks are matched
/// by position and keep their ids, and Media gain the source's disc IDs.
/// Artists the source credits that no Artist is linked to are created.
/// Answers the diff as it is afterwards.
#[utoipa::path(
    post,
    path = "/api/releases/{id}/pull/{source}",
    tag = "pull",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Release's id."),
        ("source" = Source, Path, description = "The source to pull from."),
    ),
    request_body = PullRequest,
    responses(
        (status = OK, description = "The Release beside the source after the pull.", body = Diff),
        (
            status = BAD_REQUEST,
            description = "The snapshot isn't of the release the Release is linked to, or a \
                value doesn't fit the Release.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Release isn't linked to a release of the source, the tracklist \
                would lose a Medium that Copies have Discs of, there is no snapshot and no \
                Collection's Discogs token can be used to fetch one, or the Release has no \
                snapshot `snapshot_id` (deleted since the diff showed it: compare again).",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "The source failed, or kept limiting requests.", body = ErrorBody),
    ),
)]
async fn pull_fields(
    user: User,
    State(state): State<AppState>,
    Path((id, source)): Path<(i64, Source)>,
    extract::Json(request): extract::Json<PullRequest>,
) -> Result<Json<Diff>, ApiError> {
    let fields = request.fields.fields();
    if fields.is_empty() {
        return Err(ApiError::BadRequest(
            "give at least one field to pull".to_owned(),
        ));
    }
    let snapshot = pull::snapshot(&state, &user, id, source, request.snapshot_id).await?;
    let related = pull::related(&state.db, id, &snapshot).await?;
    let (_, pulled) = pull::apply(
        &state.db,
        &state.musicbrainz,
        &user,
        id,
        &snapshot,
        &related.snapshots,
        &fields,
    )
    .await?;
    tracing::info!(
        release = id,
        user = user.id,
        ?source,
        snapshot = snapshot.id,
        ?fields,
        "pulled fields"
    );
    publish(&state, id, &pulled);
    Ok(Json(pull::diff(&state.db, id, &snapshot, &related).await?))
}
