//! `/api/artists`: listing, searching and editing Artists, and the Variants
//! MusicBrainz offers for their names; and
//! `/api/artist-credits/preview`, for showing an Artist credit before the
//! Release or Track it belongs to is saved.
//!
//! Artist credits have no endpoints of their own beyond the preview: each
//! belongs to one Release or Track, which takes it inline in its own request
//! body and shows it inline in its own response.

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::holdings::retag;
use crate::{
    AppState,
    artist_credits::{self, ArtistCredit, ArtistCreditInput},
    artist_list::{self, ArtistListSummary, ArtistSort, Credited, Filter, Sorting},
    artist_merge::{self, ArtistMerge, ArtistMergeInput},
    artists::{self, Artist, ArtistInput, ArtistPage, ArtistsDeleted, Page},
    auth::User,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    extract::{self, Path, Query},
    listing::{self, Order},
    musicbrainz::{self, aliases::ArtistVariantOffers},
    revision::{Expected, WithETag, etag, if_match},
    text::Variant,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_artists, create_artist))
        .routes(routes!(artist_summary))
        .routes(routes!(get_artist, replace_artist, delete_artist))
        .routes(routes!(delete_artists))
        .routes(routes!(merge_artist))
        .routes(routes!(get_artist_variant_offers))
        .routes(routes!(add_artist_variants))
        .routes(routes!(preview_artist_credit))
}

/// Which Artists to list.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ArtistListParams {
    /// Only Artists with a name form (the Original, any Variant, or the
    /// sort name) that contains this, ignoring case, or is similar to it
    /// word by word; best matches first. At most 200 characters.
    #[param(example = "utada")]
    q: Option<String>,
    /// How many Artists to return: 1 to 200, 50 by default.
    #[param(minimum = 1, maximum = 200)]
    limit: Option<i64>,
    /// How many to skip, for the following pages. 0 by default.
    #[param(minimum = 0)]
    offset: Option<i64>,
    /// Only Artists a Release credits: on its own Artist credit
    /// (`release`), or there or on a Track (`any`). `release` by default
    /// when `collection_id` is given; left out otherwise, every Artist.
    /// `none` is the Artists no Release or Track credits, whatever
    /// `collection_id` says.
    credited: Option<Credited>,
    /// Only Artists credited on a Release with a Copy in this Collection.
    /// Repeat for any of several. Each Artist's counts are in these
    /// Collections too (every one the User may see when left out).
    #[serde(default)]
    #[param(style = Form, explode)]
    collection_id: Vec<i64>,
    /// `true` for only Artists linked to MusicBrainz, `false` for only
    /// those that aren't.
    has_musicbrainz: Option<bool>,
    /// `true` for only Artists linked to Discogs, `false` for only those
    /// that aren't.
    has_discogs: Option<bool>,
    /// The order: `relevance` (the default) is best matches first when
    /// searching, else by sort name.
    sort: Option<ArtistSort>,
    /// `asc` (the default) or `desc`. A search's relevance is always best
    /// first.
    order: Option<Order>,
}

/// List or search Artists
///
/// Without `q`, every Artist by sort name, ignoring case. With `q`, the
/// Artists any of whose names match it, best matches first and then by sort
/// name. `credited`, `collection_id`, `has_musicbrainz` and `has_discogs` narrow the list
/// (Browse › Artists, #263), `sort` and `order` sort it (by name as the
/// User sees it, by sort name, or by Releases), and each Artist comes with
/// its counts.
#[utoipa::path(
    get,
    path = "/api/artists",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(ArtistListParams),
    responses(
        (status = OK, description = "A page of Artists, and how many there are.", body = ArtistPage),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn list_artists(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ArtistListParams>,
) -> Result<Json<ArtistPage>, ApiError> {
    let page = Page::new(params.limit, params.offset)?;
    let mut conn = state.db.acquire().await?;
    let filter = Filter::new(
        &mut conn,
        &user,
        params.credited,
        params.collection_id,
        params.has_musicbrainz,
        params.has_discogs,
    )
    .await?;
    let sort = params.sort.unwrap_or_default();
    let name_tags = if sort == ArtistSort::Name {
        listing::title_tags(&mut conn, &user.preferences.display_variants).await?
    } else {
        Vec::new()
    };
    drop(conn);
    let sorting = Sorting {
        sort,
        order: params.order.unwrap_or_default(),
        name_tags,
    };
    Ok(Json(
        artist_list::list(&state.db, params.q.as_deref(), &filter, &sorting, page).await?,
    ))
}

/// Which Artists to summarise.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ArtistSummaryParams {
    /// As in the list.
    credited: Option<Credited>,
    /// As in the list.
    #[serde(default)]
    #[param(style = Form, explode)]
    collection_id: Vec<i64>,
}

/// Summarise Artists
///
/// How many Artists the list has with these parameters, and how many of
/// them aren't linked to MusicBrainz, for its summary line.
#[utoipa::path(
    get,
    path = "/api/artists/summary",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(ArtistSummaryParams),
    responses(
        (status = OK, description = "The summary.", body = ArtistListSummary),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn artist_summary(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ArtistSummaryParams>,
) -> Result<Json<ArtistListSummary>, ApiError> {
    let mut conn = state.db.acquire().await?;
    let filter = Filter::new(
        &mut conn,
        &user,
        params.credited,
        params.collection_id,
        None,
        None,
    )
    .await?;
    Ok(Json(artist_list::summary(&mut conn, &filter).await?))
}

/// Create an Artist
#[utoipa::path(
    post,
    path = "/api/artists",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    request_body = ArtistInput,
    responses(
        (
            status = CREATED,
            description = "The new Artist.",
            body = Artist,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name, sort name or an ID is invalid.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Artist has that MusicBrainz or Discogs artist ID; \
                `held_by` says which.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn create_artist(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<ArtistInput>,
) -> Result<(StatusCode, WithETag, Json<Artist>), ApiError> {
    let artist = artists::create(&state.db, &input).await?;
    tracing::info!(artist = artist.id, user = user.id, "created an Artist");
    // What its sources say, kept as its Snapshots (#867).
    crate::artist_snapshots::after_linking(
        &state,
        &user,
        artist.id,
        artist.musicbrainz_id,
        artist.discogs_id,
    );
    state.events.publish(LiveEvent::ArtistChanged {
        artist_id: artist.id,
    });
    Ok((StatusCode::CREATED, etag(artist.revision), Json(artist)))
}

/// Get an Artist
#[utoipa::path(
    get,
    path = "/api/artists/{id}",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    responses(
        (
            status = OK,
            description = "The Artist.",
            body = Artist,
            headers(("ETag" = String, description = "Its `revision`, quoted.")),
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
    ),
)]
async fn get_artist(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<(WithETag, Json<Artist>), ApiError> {
    artists::get(&state.db, id)
        .await?
        .map(|found| (etag(found.revision), Json(found)))
        .ok_or(ApiError::NotFound)
}

/// Replace an Artist
///
/// Everything about the Artist becomes what the body says: its name and all
/// its Variants, its sort name, and its external IDs, so leaving one out
/// clears it. Artist credits that name it show the change.
///
/// Send the `ETag` of the Artist the edit started from as `If-Match`, and
/// the save is refused if anyone has changed it since, instead of
/// putting back what this edit saw.
#[utoipa::path(
    put,
    path = "/api/artists/{id}",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("id" = i64, Path, description = "The Artist's id."),
        (
            "If-Match" = Option<String>,
            Header,
            description = "The `ETag` (quoted `revision`) of the Artist this edit started \
                from. Without it, or with `*`, the Artist is replaced whatever it is now.",
            example = "\"3\"",
        ),
    ),
    request_body = ArtistInput,
    responses(
        (
            status = OK,
            description = "The Artist, changed.",
            body = Artist,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "The name, sort name or an ID is invalid.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Another Artist has that MusicBrainz or Discogs artist ID; \
                `held_by` says which.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "The Artist has changed since the revision `If-Match` names. \
                Fetch it again, apply the edit to it, and save that.",
            body = ErrorBody,
        ),
    ),
)]
pub(crate) async fn replace_artist(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    extract::Json(input): extract::Json<ArtistInput>,
) -> Result<(WithETag, Json<Artist>), ApiError> {
    let allowed = if_match(&headers)?;
    let before = artists::get(&state.db, id).await?;
    let artist = artists::replace(&state.db, id, &input, Expected::from(&allowed))
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(artist = id, user = user.id, "changed an Artist");
    // Linked to another source's artist: what it says, kept as a Snapshot
    // (#867).
    let was = before.as_ref();
    crate::artist_snapshots::after_linking(
        &state,
        &user,
        id,
        artist
            .musicbrainz_id
            .filter(|now| was.and_then(|a| a.musicbrainz_id) != Some(*now)),
        artist
            .discogs_id
            .filter(|now| was.and_then(|a| a.discogs_id) != Some(*now)),
    );
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    retag::changed(&state, retag::Changed::Artist(id));
    Ok((etag(artist.revision), Json(artist)))
}

/// Get the Variants offered for an Artist's name
///
/// For an Artist linked to MusicBrainz: the Variants its MusicBrainz
/// artist's aliases make, one per tag (the names it goes by in each locale,
/// the primary one first), looked up afresh and not stored. Those the
/// Artist has already, as its Original or as the Variant of the same tag,
/// are listed as skipped instead. Nothing changes until the User accepts
/// some with `POST /api/artists/{id}/variants`.
#[utoipa::path(
    get,
    path = "/api/artists/{id}/variant-offers",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    responses(
        (status = OK, description = "What MusicBrainz offers.", body = ArtistVariantOffers),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Artist isn't linked to a MusicBrainz artist, or MusicBrainz no \
                longer has the one it is linked to.",
            body = ErrorBody,
        ),
        (
            status = BAD_GATEWAY,
            description = "MusicBrainz failed, is busy or couldn't be reached.",
            body = ErrorBody,
        ),
    ),
)]
async fn get_artist_variant_offers(
    _user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ArtistVariantOffers>, ApiError> {
    let artist = artists::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(Json(
        musicbrainz::artist_variant_offers(&state.db, &state.musicbrainz, &artist).await?,
    ))
}

/// Variants to add to an Artist's name.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]}))]
struct ArtistVariantsInput {
    /// At least one, at most one per tag.
    variants: Vec<Variant>,
}

/// Add Variants to an Artist's name
///
/// Each Variant is set on the name, replacing the one of its tag if there
/// is one; the name's other Variants, and everything else about the Artist,
/// stay as they are. This is how offered Variants
/// (`GET /api/artists/{id}/variant-offers`) are accepted, and works for any
/// Variant typed in by hand too.
#[utoipa::path(
    post,
    path = "/api/artists/{id}/variants",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    request_body = ArtistVariantsInput,
    responses(
        (
            status = OK,
            description = "The Artist, with the Variants.",
            body = Artist,
            headers(("ETag" = String, description = "Its new `revision`, quoted.")),
        ),
        (
            status = BAD_REQUEST,
            description = "There are no Variants, two have one tag, or one is invalid.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
    ),
)]
async fn add_artist_variants(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<ArtistVariantsInput>,
) -> Result<(WithETag, Json<Artist>), ApiError> {
    if input.variants.is_empty() {
        return Err(ApiError::BadRequest("no Variants to add".to_owned()));
    }
    for (index, variant) in input.variants.iter().enumerate() {
        if input.variants[..index]
            .iter()
            .any(|other| other.tag() == variant.tag())
        {
            return Err(ApiError::BadRequest(format!(
                "two Variants are tagged `{}`; a name has at most one Variant per tag",
                variant.tag()
            )));
        }
    }
    let artist = artists::add_variants(&state.db, id, &input.variants)
        .await?
        .ok_or(ApiError::NotFound)?;
    tracing::info!(
        artist = id,
        user = user.id,
        variants = input.variants.len(),
        "added Variants to an Artist"
    );
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: id });
    retag::changed(&state, retag::Changed::Artist(id));
    Ok((etag(artist.revision), Json(artist)))
}

/// Delete an Artist
///
/// Refused while any Artist credit names the Artist: change those credits
/// first.
#[utoipa::path(
    delete,
    path = "/api/artists/{id}",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist's id.")),
    responses(
        (status = NO_CONTENT, description = "The Artist is gone."),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Artist.", body = ErrorBody),
        (status = CONFLICT, description = "An Artist credit names the Artist.", body = ErrorBody),
    ),
)]
pub(crate) async fn delete_artist(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !artists::delete(&state.db, id).await? {
        return Err(ApiError::NotFound);
    }
    tracing::info!(artist = id, user = user.id, "deleted an Artist");
    state
        .events
        .publish(LiveEvent::ArtistDeleted { artist_id: id });
    Ok(StatusCode::NO_CONTENT)
}

/// Artists to delete.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"artist_ids": [12, 40]}))]
struct DeleteArtistsInput {
    /// 1 to 1,000 Artists' ids.
    artist_ids: Vec<i64>,
    /// `true` changes nothing: the answer is what deleting them would do
    /// now, so a page can say how many can't be deleted before asking.
    #[serde(default)]
    dry_run: bool,
}

/// Delete several Artists
///
/// Deletes those of the Artists that no Artist credit names, in one
/// transaction, and leaves the others as they are, listing them: change
/// their credits first. Ids with no Artist are skipped. With `dry_run`,
/// nothing changes and the answer is what it would do. One undo of its Change
/// set brings them all back.
#[utoipa::path(
    post,
    path = "/api/artists/delete",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    request_body = DeleteArtistsInput,
    responses(
        (status = OK, description = "Which were deleted, and which are credited.", body = ArtistsDeleted),
        (status = BAD_REQUEST, description = "No ids, or more than 1,000.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn delete_artists(
    user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<DeleteArtistsInput>,
) -> Result<Json<ArtistsDeleted>, ApiError> {
    super::check_picked(&input.artist_ids, "Artists")?;
    let done = artists::delete_many(&state.db, &input.artist_ids, input.dry_run).await?;
    if input.dry_run {
        return Ok(Json(done));
    }
    tracing::info!(
        user = user.id,
        deleted = done.deleted.len(),
        credited = done.credited.len(),
        "deleted Artists"
    );
    for &artist_id in &done.deleted {
        state.events.publish(LiveEvent::ArtistDeleted { artist_id });
    }
    Ok(Json(done))
}

/// Merge an Artist into another
///
/// For two Artists that are the same performer (#398). In one transaction:
/// every Artist credit naming this Artist names `into` instead, with this
/// Artist's name as its credited name where the two Originals differ, so
/// the credit reads as before; `into` gets the MusicBrainz and Discogs artist
/// IDs it lacks, and this Artist's name Variants of tags it lacks; and this
/// Artist is deleted. Where both have a different ID from one source, say
/// whose to keep. With `dry_run`, nothing changes and the answer is what
/// the merge would do, clashes included.
#[utoipa::path(
    post,
    path = "/api/artists/{id}/merge",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Artist to merge, which is deleted.")),
    request_body = ArtistMergeInput,
    responses(
        (
            status = OK,
            description = "What the merge did, or would do; `artist` is the kept Artist after it.",
            body = ArtistMerge,
            headers(("ETag" = String, description = "The kept Artist's new `revision`, quoted.")),
        ),
        (status = BAD_REQUEST, description = "An Artist merged into itself.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = NOT_FOUND, description = "Either Artist doesn't exist.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "Both have a different MusicBrainz or Discogs artist ID, and the \
                request doesn't say which to keep.",
            body = ErrorBody,
        ),
        (
            status = PRECONDITION_FAILED,
            description = "An Artist has changed since the revision given for it.",
            body = ErrorBody,
        ),
    ),
)]
async fn merge_artist(
    user: User,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    extract::Json(input): extract::Json<ArtistMergeInput>,
) -> Result<(WithETag, Json<ArtistMerge>), ApiError> {
    let merge = artist_merge::merge(&state.db, id, &input)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !input.dry_run {
        tracing::info!(
            artist = id,
            into = input.into,
            user = user.id,
            releases = merge.releases,
            tracks = merge.tracks,
            "merged an Artist into another"
        );
        artist_merge::publish(&state, id, input.into, &merge);
    }
    Ok((etag(merge.artist.revision), Json(merge)))
}

/// Preview an Artist credit
///
/// The credit as a Release or Track will show it once saved with this
/// input, with its Artists filled in and its entries joined. Nothing is
/// stored.
#[utoipa::path(
    post,
    path = "/api/artist-credits/preview",
    tag = "artists",
    security(("session" = []), ("personal_token" = [])),
    request_body = ArtistCreditInput,
    responses(
        (status = OK, description = "The credit.", body = ArtistCredit),
        (
            status = BAD_REQUEST,
            description = "The credit is empty or too long, a joining phrase is invalid, \
                or an Artist doesn't exist.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn preview_artist_credit(
    _user: User,
    State(state): State<AppState>,
    extract::Json(input): extract::Json<ArtistCreditInput>,
) -> Result<Json<ArtistCredit>, ApiError> {
    let mut conn = state.db.acquire().await?;
    Ok(Json(artist_credits::preview(&mut conn, &input).await?))
}
