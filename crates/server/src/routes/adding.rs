//! Adding Copies: `GET /api/barcodes/{barcode}` looks a barcode up in
//! Discurator, `…/musicbrainz` and `…/discogs` on each source, and
//! `POST /api/copies/add` adds a Copy of what was picked, creating or
//! linking its Release.
//!
//! How a barcode is looked up is in [`crate::barcodes`]'s docs, and how a
//! Copy is added in [`crate::adding`]'s.

use crate::openapi::routes;
use axum::{Json, extract::State, http::StatusCode};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    adding::{self, AddCopyRequest, AddedCopy},
    auth::User,
    barcodes::{self, Barcode, BarcodeLookup, DiscogsCandidates, MusicBrainzCandidates},
    error::{ApiError, ErrorBody},
    extract::{self, Path, Query},
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(look_up_barcode))
        .routes(routes!(look_up_barcode_on_musicbrainz))
        .routes(routes!(look_up_barcode_on_discogs))
        .routes(routes!(add_copy))
}

/// Where the Copy will go.
#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct LookupParams {
    /// The Collection the Copy is to go in. Discogs is asked with its
    /// token, and its Copies of a Release found say it is owned there
    /// already.
    collection_id: i64,
}

/// Look a barcode up in Discurator
///
/// The Releases already in Discurator with a barcode, to add a Copy of one
/// of them, without asking MusicBrainz or Discogs: those have a lookup
/// each (`…/musicbrainz`, `…/discogs`), so each is shown as it answers.
/// Spaces and dashes are ignored, and a UPC-A and its EAN-13 (with a
/// leading 0) are one barcode.
#[utoipa::path(
    get,
    path = "/api/barcodes/{barcode}",
    tag = "add",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("barcode" = String, Path, description = "The barcode's digits, spaces and dashes allowed.", example = "4988000123456"),
        LookupParams,
    ),
    responses(
        (status = OK, description = "The Releases with the barcode.", body = BarcodeLookup),
        (
            status = BAD_REQUEST,
            description = "It isn't a barcode (6 to 14 digits), or there is no such Collection.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User may not add Copies to the Collection.", body = ErrorBody),
    ),
)]
async fn look_up_barcode(
    user: User,
    State(state): State<AppState>,
    Path(barcode): Path<String>,
    Query(params): Query<LookupParams>,
) -> Result<Json<BarcodeLookup>, ApiError> {
    let barcode = Barcode::parse(&barcode).map_err(ApiError::BadRequest)?;
    Ok(Json(
        barcodes::look_up(&state, &user, &barcode, params.collection_id).await?,
    ))
}

/// Look a barcode up on MusicBrainz
///
/// MusicBrainz's releases with a barcode, in any of its forms, and the
/// Releases already linked to them. A busy MusicBrainz is retried for
/// about 14 seconds before this answers `busy`.
#[utoipa::path(
    get,
    path = "/api/barcodes/{barcode}/musicbrainz",
    tag = "add",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("barcode" = String, Path, description = "The barcode's digits, spaces and dashes allowed.", example = "4988000123456"),
        LookupParams,
    ),
    responses(
        (status = OK, description = "MusicBrainz's releases with the barcode.", body = MusicBrainzCandidates),
        (
            status = BAD_REQUEST,
            description = "It isn't a barcode (6 to 14 digits), or there is no such Collection.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User may not add Copies to the Collection.", body = ErrorBody),
        (status = BAD_GATEWAY, description = "MusicBrainz failed (`upstream`).", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "MusicBrainz is busy (`busy`): try again later.", body = ErrorBody),
        (status = GATEWAY_TIMEOUT, description = "MusicBrainz didn't answer in time (`timed_out`).", body = ErrorBody),
    ),
)]
async fn look_up_barcode_on_musicbrainz(
    user: User,
    State(state): State<AppState>,
    Path(barcode): Path<String>,
    Query(params): Query<LookupParams>,
) -> Result<Json<MusicBrainzCandidates>, ApiError> {
    let barcode = Barcode::parse(&barcode).map_err(ApiError::BadRequest)?;
    Ok(Json(
        barcodes::look_up_on_musicbrainz(&state, &user, &barcode, params.collection_id).await?,
    ))
}

/// Look a barcode up on Discogs
///
/// Discogs' releases with a barcode, in each of its forms, and the
/// Releases already linked to them. Discogs is asked with the token of
/// the Collection the Copy is to go in.
#[utoipa::path(
    get,
    path = "/api/barcodes/{barcode}/discogs",
    tag = "add",
    security(("session" = []), ("personal_token" = [])),
    params(
        ("barcode" = String, Path, description = "The barcode's digits, spaces and dashes allowed.", example = "4988000123456"),
        LookupParams,
    ),
    responses(
        (status = OK, description = "Discogs' releases with the barcode.", body = DiscogsCandidates),
        (
            status = BAD_REQUEST,
            description = "It isn't a barcode (6 to 14 digits), or there is no such Collection.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User may not add Copies to the Collection.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The Collection isn't linked to a Discogs account, so there is no token to ask with; the message names it.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "Discogs failed, or refused the Collection's token (`upstream`).", body = ErrorBody),
        (status = SERVICE_UNAVAILABLE, description = "Discogs is limiting requests (`busy`): try again later.", body = ErrorBody),
        (status = GATEWAY_TIMEOUT, description = "Discogs didn't answer in time (`timed_out`).", body = ErrorBody),
    ),
)]
async fn look_up_barcode_on_discogs(
    user: User,
    State(state): State<AppState>,
    Path(barcode): Path<String>,
    Query(params): Query<LookupParams>,
) -> Result<Json<DiscogsCandidates>, ApiError> {
    let barcode = Barcode::parse(&barcode).map_err(ApiError::BadRequest)?;
    Ok(Json(
        barcodes::look_up_on_discogs(&state, &user, &barcode, params.collection_id).await?,
    ))
}

/// Add a Copy of a match
///
/// Of a Release already in Discurator, or of a MusicBrainz release, a
/// Discogs release or one of each, as a barcode lookup or a search found
/// them. A release a Release is already linked to adds a Copy of that
/// Release; otherwise a Release is created from one of them (MusicBrainz's,
/// unless `fields_from` says Discogs), as importing it would, and linked to
/// the other as well. An existing Release not yet linked to a chosen
/// release is linked to it. The Release and the Copy are made in one
/// transaction.
#[utoipa::path(
    post,
    path = "/api/copies/add",
    tag = "add",
    security(("session" = []), ("personal_token" = [])),
    request_body = AddCopyRequest,
    responses(
        (status = CREATED, description = "The new Copy, and what became of its Release.", body = AddedCopy),
        (
            status = BAD_REQUEST,
            description = "Nothing to add a Copy of, there is no such Collection, Release or \
                Location, a Disc's position isn't one of the Release's Media, a value doesn't \
                fit, or the MusicBrainz release is a pseudo-release.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User may not add Copies to the Collection.", body = ErrorBody),
        (status = NOT_FOUND, description = "The source has no such release.", body = ErrorBody),
        (
            status = CONFLICT,
            description = "The chosen releases are linked to different Releases, or to a \
                Release linked to another release of the same source; or a Discogs release is \
                needed and the Collection isn't linked to Discogs, or its token can't be used.",
            body = ErrorBody,
        ),
        (status = BAD_GATEWAY, description = "A source failed, or kept limiting requests.", body = ErrorBody),
    ),
)]
async fn add_copy(
    user: User,
    State(state): State<AppState>,
    extract::Json(request): extract::Json<AddCopyRequest>,
) -> Result<(StatusCode, Json<AddedCopy>), ApiError> {
    let added = adding::add(&state, &user, &request).await?;
    Ok((StatusCode::CREATED, Json(added)))
}
