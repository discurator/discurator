//! `/api/musicbrainz`: searching MusicBrainz's releases, looking one up and
//! looking up disc IDs, through the server's rate-limited client.
//!
//! Every request here becomes at least one request to MusicBrainz, which
//! allows one a second from the server, so they queue: a busy moment makes
//! them slow rather than refused. Searches aren't kept; a lookup of a
//! release a Release is linked to is kept as its snapshot.

use crate::openapi::routes;
use axum::{Json, extract::State};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::{
    AppState,
    auth::User,
    disc_suggestions,
    error::{ApiError, ErrorBody},
    extract::{Path, Query},
    musicbrainz::{
        self, DiscIdResults, Error, Release, ReleaseSummary, SearchQuery, SearchResults,
    },
    releases,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(search_musicbrainz_releases))
        .routes(routes!(get_musicbrainz_release))
        .routes(routes!(look_up_disc_id))
}

/// The longest search text, in characters.
const QUERY_MAX_CHARS: usize = 500;

/// What to search MusicBrainz's releases for. Give at least one; the
/// releases must match all that are given.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct SearchParams {
    /// Free text, in MusicBrainz's search syntax: `初恋`, or
    /// `release:"The Wall" AND country:JP`. At most 500 characters.
    #[param(example = "SINGLE COLLECTION VOL.2")]
    q: Option<String>,
    /// The barcode, exactly.
    #[param(example = "5099902894423")]
    barcode: Option<String>,
    /// The catalogue number, exactly (ignoring case).
    #[param(example = "TOCT-27027")]
    catalogue_number: Option<String>,
    /// How many releases to return: 1 to 100, 25 by default.
    #[param(minimum = 1, maximum = 100)]
    limit: Option<u32>,
    /// How many to skip, for the following pages. 0 by default.
    #[param(minimum = 0)]
    offset: Option<u32>,
}

/// Search MusicBrainz's releases
///
/// By free text, barcode or catalogue number, best match first. Each
/// release says which Release, if any, is linked to it.
#[utoipa::path(
    get,
    path = "/api/musicbrainz/releases",
    tag = "musicbrainz",
    security(("session" = []), ("personal_token" = [])),
    params(SearchParams),
    responses(
        (status = OK, description = "A page of matching releases, and how many match.", body = SearchResults),
        (
            status = BAD_REQUEST,
            description = "Nothing to search for, a parameter is out of range, or MusicBrainz \
                couldn't parse the query.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "MusicBrainz failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn search_musicbrainz_releases(
    _user: User,
    State(state): State<AppState>,
    Query(params): Query<SearchParams>,
) -> Result<Json<SearchResults>, ApiError> {
    let limit = params.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 100".to_owned()));
    }
    if params
        .q
        .as_deref()
        .is_some_and(|q| q.chars().count() > QUERY_MAX_CHARS)
    {
        return Err(ApiError::BadRequest(format!(
            "q is at most {QUERY_MAX_CHARS} characters"
        )));
    }
    let query = SearchQuery {
        text: params.q,
        barcode: params.barcode,
        catalogue_number: params.catalogue_number,
    }
    .lucene()
    .ok_or_else(|| {
        ApiError::BadRequest("give words, a barcode or a catalogue number to search for".to_owned())
    })?;
    let results = state
        .musicbrainz
        .search_releases(&query, limit, params.offset.unwrap_or(0))
        .await?;
    let mut releases: Vec<ReleaseSummary> = results.releases.iter().map(Into::into).collect();
    let ids: Vec<Uuid> = releases.iter().map(|release| release.id).collect();
    musicbrainz::link(&mut releases, &musicbrainz::linked(&state.db, &ids).await?);
    Ok(Json(SearchResults {
        total: results.count.unwrap_or(releases.len() as i64),
        releases,
    }))
}

/// Look up a MusicBrainz release
///
/// With its tracklist, disc IDs, labels, genres, the artists' aliases and
/// its pseudo-releases: everything a Release can be filled from. When a
/// Release is linked to it, what was fetched is kept as that Release's
/// snapshot.
#[utoipa::path(
    get,
    path = "/api/musicbrainz/releases/{id}",
    tag = "musicbrainz",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = Uuid, Path, description = "The release's MusicBrainz ID.")),
    responses(
        (status = OK, description = "The release.", body = Release),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "MusicBrainz has no such release.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "MusicBrainz failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn get_musicbrainz_release(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<Uuid>,
) -> Result<Json<Release>, ApiError> {
    let fetched = state.musicbrainz.release(id).await?;
    let mut release = Release::from(&fetched.parsed);
    // MusicBrainz answers for a merged-away ID with the release it was
    // merged into: a Release may be linked to either.
    let linked = musicbrainz::linked(&state.db, &[id, release.id]).await?;
    let link = linked
        .get(&id)
        .map(|&release_id| (release_id, id))
        .or_else(|| {
            linked
                .get(&release.id)
                .map(|&release_id| (release_id, release.id))
        });
    if let Some((release_id, linked_id)) = link {
        match musicbrainz::keep(&state.db, release_id, &linked_id, &fetched.raw).await {
            Ok(_) => release.release_id = Some(release_id),
            // Deleted meanwhile: nothing to keep it for.
            Err(ApiError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(Json(release))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct DiscIdParams {
    /// The disc's table of contents, MusicBrainz's `first last lead-out
    /// offset…` in sectors, separated by spaces or `+`. With it, a disc ID
    /// MusicBrainz doesn't know falls back to releases with a similar table
    /// of contents.
    #[param(example = "1 2 5000 150 2000")]
    toc: Option<String>,
}

/// Look up a disc ID on MusicBrainz
///
/// The releases with a medium of this disc ID, and which of their media
/// have it. Pressings share tables of contents, so several are usual. CD
/// stubs (unreviewed submissions) are left out. Nothing matching is an
/// empty list, not a 404. Each release says which Release is linked to it,
/// and suggests Releases not linked to it that may be the same, by barcode,
/// catalogue number, Discogs link or name, with their Copies the User may
/// edit.
#[utoipa::path(
    get,
    path = "/api/musicbrainz/discids/{disc_id}",
    tag = "musicbrainz",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("disc_id" = String, Path, description = "A MusicBrainz disc ID: 28 characters, the last `-`."),
        DiscIdParams,
    ),
    responses(
        (status = OK, description = "The releases the disc may be.", body = DiscIdResults),
        (status = BAD_REQUEST, description = "The disc ID or table of contents is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "MusicBrainz failed, or stayed busy.", body = ErrorBody),
    ),
)]
async fn look_up_disc_id(
    user: User,
    State(state): State<AppState>,
    Path(disc_id): Path<String>,
    Query(params): Query<DiscIdParams>,
) -> Result<Json<DiscIdResults>, ApiError> {
    if !releases::is_disc_id(&disc_id) {
        return Err(ApiError::BadRequest(format!(
            "{disc_id:?} is not a MusicBrainz disc ID"
        )));
    }
    let toc = params
        .toc
        .as_deref()
        .map(musicbrainz::parse_toc)
        .transpose()
        .map_err(ApiError::BadRequest)?;
    let mut results = match state.musicbrainz.disc_id(&disc_id, toc.as_deref()).await {
        Ok(found) => DiscIdResults::new(&disc_id, &found),
        Err(Error::NotFound) => DiscIdResults::none(&disc_id),
        Err(error) => return Err(error.into()),
    };
    let ids: Vec<Uuid> = results.matches.iter().map(|m| m.release.id).collect();
    let linked = musicbrainz::linked(&state.db, &ids).await?;
    musicbrainz::link(results.matches.iter_mut().map(|m| &mut m.release), &linked);
    // The toc's first, last and lead-out, then an offset per track.
    let disc_tracks = toc
        .as_deref()
        .map(|toc| toc.split(' ').count().saturating_sub(3) as i64);
    disc_suggestions::suggest(&state.db, &user, &mut results.matches, disc_tracks).await?;
    Ok(Json(results))
}
