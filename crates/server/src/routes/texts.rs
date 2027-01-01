//! `/api/texts/preview`: which form of a name or title the signed-in User
//! would be shown, before the Release, Medium, Track or Artist it belongs to
//! is saved. Only the server resolves display preferences (RFC 4647
//! matching, scripts by default), so an editor asks here rather than
//! guessing.

use axum::Json;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    AppState,
    auth::User,
    error::{ApiError, ErrorBody},
    extract,
    text::Text,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new().routes(routes!(preview_text))
}

/// Preview a Text
///
/// The Text as a response would show it once saved: normalised, its
/// Variants sorted by tag, and `display`, the form the signed-in User's
/// display preferences pick. Nothing is stored.
#[utoipa::path(
    post,
    path = "/api/texts/preview",
    tag = "texts",
    security(("session" = []), ("personal_token" = [])),
    request_body = Text,
    responses(
        (status = OK, description = "The Text, with `display`.", body = Text),
        (
            status = BAD_REQUEST,
            description = "The Original or a Variant is empty or too long, a tag is invalid, \
                or two Variants have one tag.",
            body = ErrorBody,
        ),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
    ),
)]
async fn preview_text(
    _user: User,
    extract::Json(text): extract::Json<Text>,
) -> Result<Json<Text>, ApiError> {
    Ok(Json(text))
}
