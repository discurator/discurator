//! `/api/export`: the catalogue as JSON or CSV, to download (`export.rs`).

use crate::openapi::routes;
use axum::{
    Json,
    extract::State,
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    export::{self, CatalogueExport},
    extract::Query,
    listing::VALUES_MAX,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(export_json))
        .routes(routes!(export_csv))
}

/// Which Collections to export.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct ExportParams {
    /// Copies in this Collection. Repeat for any of several. Left out,
    /// every Collection the User may see, and every Release, Copies or not.
    #[serde(default)]
    #[param(style = Form, explode)]
    collection_id: Vec<i64>,
}

impl ExportParams {
    fn collections(&self) -> Result<&[i64], ApiError> {
        if self.collection_id.len() > VALUES_MAX {
            return Err(ApiError::BadRequest(format!(
                "collection_id is given more than {VALUES_MAX} times"
            )));
        }
        Ok(&self.collection_id)
    }
}

/// `body` as a download named `discurator-<date>.<extension>`.
fn download(
    body: impl IntoResponse,
    exported_at: chrono::DateTime<chrono::Utc>,
    extension: &str,
) -> Response {
    let name = format!(
        "attachment; filename=\"discurator-{}.{extension}\"",
        exported_at.format("%Y-%m-%d")
    );
    let mut response = body.into_response();
    if let Ok(value) = HeaderValue::from_str(&name) {
        response
            .headers_mut()
            .insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// Export the catalogue as JSON
///
/// Every Release, with its Media, Tracks, Artist credits and Variants as
/// `GET /api/releases/{id}` has them, and its Copies with their Discs as
/// `GET /api/copies/{id}` has them (without their Release, which they are
/// in), with the Collections and Locations they name. With `collection_id`,
/// only the Releases with a Copy in those Collections, and only those
/// Copies. A Collection the User may not see, or that doesn't exist, holds
/// nothing. Read in one snapshot. Sent as a download
/// (`Content-Disposition: attachment`).
#[utoipa::path(
    get,
    path = "/api/export/json",
    tag = "export",
    security(("session" = []), ("personal_token" = [])),
    params(ExportParams),
    responses(
        (status = OK, description = "The catalogue.", body = CatalogueExport,
            headers(("Content-Disposition" = String,
                description = "`attachment; filename=\"discurator-<date>.json\"`"))),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn export_json(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ExportParams>,
) -> Result<Response, ApiError> {
    let export = export::catalogue(&state.db, &user, params.collections()?).await?;
    let exported_at = export.exported_at;
    Ok(download(Json(export), exported_at, "json"))
}

/// Export the catalogue as CSV
///
/// One row per Disc, by Release, Copy and Disc number, each with its Copy's
/// fields (its Collection's name and its Location's path among them) and
/// its Release's. Titles and Artist credits come as their Original, as the
/// User is shown them, and in a column for each Variant tag the export has
/// (`title [ja-Latn]`). Releases without Copies have no rows. Filtered by
/// `collection_id` as the JSON export is. UTF-8, with CRLF line ends, as
/// RFC 4180 has it. Sent as a download (`Content-Disposition: attachment`).
#[utoipa::path(
    get,
    path = "/api/export/csv",
    tag = "export",
    security(("session" = []), ("personal_token" = [])),
    params(ExportParams),
    responses(
        (status = OK, description = "The catalogue, one row per Disc.",
            content_type = "text/csv", body = String,
            headers(("Content-Disposition" = String,
                description = "`attachment; filename=\"discurator-<date>.csv\"`"))),
        (status = BAD_REQUEST, description = "A parameter is out of range.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn export_csv(
    user: User,
    State(state): State<AppState>,
    Query(params): Query<ExportParams>,
) -> Result<Response, ApiError> {
    let export = export::catalogue(&state.db, &user, params.collections()?).await?;
    let csv = export::csv(&export);
    let body = ([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], csv);
    Ok(download(body, export.exported_at, "csv"))
}
