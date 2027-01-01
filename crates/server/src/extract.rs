//! axum's `Json`, `Multipart`, `Path` and `Query` extractors, rejecting
//! with an [`ApiError`] so a malformed body, path parameter or query gets
//! the same `{code, message}` body as every other error, rather than axum's
//! plain text.
//!
//! Use these in handlers instead of `axum::Json`,
//! `axum::extract::Multipart`, `axum::extract::Path` and
//! `axum::extract::Query` for anything a client sends. Responses can keep
//! using `axum::Json`.

use axum::{
    body::{Body, Bytes},
    extract::{FromRequest, FromRequestParts, OptionalFromRequest, Request, multipart},
    http::{StatusCode, request::Parts},
};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};

use crate::error::ApiError;

/// A JSON request body. A missing or wrong `Content-Type`, invalid JSON or
/// the wrong shape is a 400 whose message says which; a body over the
/// route's limit (`DefaultBodyLimit`, 2 MB unless the route sets another)
/// is a 413.
///
/// `Option<Json<T>>` takes an optional body: an empty one, whatever its
/// `Content-Type`, is `None`, and anything else is read as above.
pub struct Json<T>(pub T);

impl<S, T> FromRequest<S> for Json<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        <axum::Json<T> as FromRequest<S>>::from_request(request, state)
            .await
            .map(|axum::Json(value)| Self(value))
            .map_err(|rejection| body_error(rejection.status(), rejection.body_text()))
    }
}

impl<S, T> OptionalFromRequest<S> for Json<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Option<Self>, ApiError> {
        let headers = request.headers().clone();
        let bytes = <Bytes as FromRequest<S>>::from_request(request, state)
            .await
            .map_err(|rejection| body_error(rejection.status(), rejection.body_text()))?;
        if bytes.is_empty() {
            return Ok(None);
        }
        // Only the headers and the body matter to `Json`.
        let mut request = Request::new(Body::from(bytes));
        *request.headers_mut() = headers;
        <Self as FromRequest<S>>::from_request(request, state)
            .await
            .map(Some)
    }
}

/// A body that couldn't be read: over the route's limit (413), or anything
/// else (400, saying what).
fn body_error(status: StatusCode, message: String) -> ApiError {
    match status {
        StatusCode::PAYLOAD_TOO_LARGE => {
            ApiError::TooLarge("the request body is larger than the server accepts here".to_owned())
        }
        _ => ApiError::BadRequest(message),
    }
}

/// A `multipart/form-data` request body, read a field at a time. One that
/// isn't multipart, or has no boundary, is a 400; one that breaks off or
/// strays from its boundary is a 400 when the field is read, and one over
/// the route's limit a 413.
pub struct Multipart(axum::extract::Multipart);

impl<S> FromRequest<S> for Multipart
where
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        <axum::extract::Multipart as FromRequest<S>>::from_request(request, state)
            .await
            .map(Self)
            .map_err(|_| {
                ApiError::BadRequest(
                    "the body must be multipart/form-data, with a boundary".to_owned(),
                )
            })
    }
}

impl Multipart {
    /// The next field, or `None` after the last.
    pub async fn next_field(&mut self) -> Result<Option<Field<'_>>, ApiError> {
        self.0
            .next_field()
            .await
            .map(|field| field.map(Field))
            .map_err(multipart_error)
    }
}

/// One field of a [`Multipart`] body.
pub struct Field<'a>(multipart::Field<'a>);

impl Field<'_> {
    /// The field's name, from its `Content-Disposition`.
    pub fn name(&self) -> Option<&str> {
        self.0.name()
    }

    /// The next chunk of the field's value, or `None` after the last.
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, ApiError> {
        self.0.chunk().await.map_err(multipart_error)
    }
}

fn multipart_error(error: multipart::MultipartError) -> ApiError {
    body_error(error.status(), error.body_text())
}

/// Path parameters. One that doesn't parse (`/api/agents/abc`) is a 404,
/// since no such resource can exist.
pub struct Path<T>(pub T);

impl<S, T> FromRequestParts<S> for Path<T>
where
    S: Send + Sync,
    T: DeserializeOwned + Send,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum::extract::Path::<T>::from_request_parts(parts, state)
            .await
            .map(|axum::extract::Path(value)| Self(value))
            .map_err(|_| ApiError::NotFound)
    }
}

/// Query parameters. One that is malformed or of the wrong type
/// (`?limit=many`) is a 400 whose message says which. A parameter can be
/// repeated into a `Vec` (`?genre=Rock&genre=Pop`), as OpenAPI's default
/// for arrays in a query (`style: form`, `explode: true`) sends it.
pub struct Query<T>(pub T);

impl<S, T> FromRequestParts<S> for Query<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiError> {
        axum_extra::extract::Query::<T>::from_request_parts(parts, state)
            .await
            .map(|axum_extra::extract::Query(value)| Self(value))
            .map_err(|rejection| ApiError::BadRequest(rejection.body_text()))
    }
}

/// For a body field that tells "left out" from `null`: with
/// `#[serde(default, deserialize_with = "given")]` on an
/// `Option<Option<T>>`, a field left out is `None`, and one that is in the
/// body is `Some`, holding `None` for `null`.
pub fn given<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}
