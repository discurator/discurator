//! The error type API handlers return, and how it becomes a response.

use std::time::Duration;

use axum::{
    Json,
    http::{
        HeaderValue, StatusCode,
        header::{RETRY_AFTER, WWW_AUTHENTICATE},
    },
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

use crate::artists::ArtistRef;

/// Handlers return `Result<_, ApiError>`. Every variant becomes a JSON body
/// `{"code": "...", "message": "..."}` with a matching status code.
#[derive(Debug, thiserror::Error)]
pub enum ApiError {
    /// The request itself is wrong; the message says how.
    #[error("{0}")]
    BadRequest(String),
    /// No signed-in User: no session cookie, or an expired or unknown one.
    #[error("sign in required")]
    Unauthenticated,
    /// A request that must carry a bearer token (`Authorization: Bearer`)
    /// has none, or one that is malformed, unknown or regenerated since.
    #[error("a valid token is required")]
    InvalidToken,
    /// Signed in (or signing in) but not allowed; the message says why.
    #[error("{0}")]
    Forbidden(String),
    /// Signing in, or changing a password, with a wrong one. The same for
    /// every reason a password is refused, so it never tells whether anyone
    /// has the username.
    #[error("wrong username or password")]
    WrongPassword,
    /// The right Temporary password, which only works to choose one's own:
    /// the request didn't bring a new one.
    #[error("this is a Temporary password: choose a password of your own to sign in")]
    NewPasswordNeeded,
    /// The right password of someone with two-factor on, without a code.
    #[error("two-factor is on: send the code from your authenticator app too")]
    TwoFactorCodeNeeded,
    /// Not the code of the secret a signed-in User is setting two-factor up
    /// with. When signing in, a wrong code is a [`WrongPassword`](Self::WrongPassword).
    #[error("wrong code: check that the app's clock is right, and try the next one")]
    WrongTwoFactorCode,
    /// Not the Setup code this server wrote to its log.
    #[error("wrong Setup code: the server's log has the right one")]
    WrongSetupCode,
    /// Too many wrong passwords or Setup codes: how long until the next one is looked at.
    #[error("too many wrong tries: wait {} seconds and try again", seconds(*.0))]
    TooManyTries(Duration),
    /// An Administrator has turned the MCP server off (`mcp_enabled`): a 403 of
    /// its own, so a client can tell it from a token that isn't allowed.
    #[error("an Administrator has turned the MCP server off")]
    McpDisabled,
    #[error("not found")]
    NotFound,
    /// The path exists but doesn't take the request's method. The router
    /// answers it, with `Allow` saying which methods it takes.
    #[error("method not allowed")]
    MethodNotAllowed,
    /// The request clashes with what exists, such as a name that is taken;
    /// the message says how.
    #[error("{0}")]
    Conflict(String),
    /// A MusicBrainz or Discogs artist ID that another Artist has: a
    /// `conflict` that also says which Artist (`held_by`), so the User can
    /// open it.
    #[error("{message}")]
    ArtistLinkTaken { message: String, held_by: ArtistRef },
    /// The request is well-formed but what it asks for can't be done as
    /// things are, such as a Media library outside the roots its Agent
    /// allows; the message says why.
    #[error("{0}")]
    Unprocessable(String),
    /// The request was made on a condition (`If-Match`) that no longer
    /// holds, such as a save of a Release someone has changed since; the
    /// message says how it has changed.
    #[error("{0}")]
    PreconditionFailed(String),
    /// The request, or what it asks the server to fetch, is larger than the
    /// server accepts, such as an image over the size limit; the message
    /// says what the limit is.
    #[error("{0}")]
    TooLarge(String),
    /// The request's content is of a kind the server doesn't take, such as
    /// an image that isn't a JPEG, PNG, WebP or GIF; the message says which
    /// it takes.
    #[error("{0}")]
    UnsupportedMediaType(String),
    /// A service Discurator depends on, such as the OIDC provider, failed or
    /// couldn't be reached. Logged in full, like `Internal`.
    #[error("{message}")]
    Upstream {
        message: &'static str,
        #[source]
        source: anyhow::Error,
    },
    /// A service Discurator depends on is busy or limiting requests, still
    /// after the retries, so asking again later may work. Logged as a
    /// warning.
    #[error("{message}")]
    Busy {
        message: &'static str,
        #[source]
        source: anyhow::Error,
    },
    /// A service Discurator depends on didn't answer in time. Logged as a
    /// warning.
    #[error("{message}")]
    TimedOut {
        message: &'static str,
        #[source]
        source: anyhow::Error,
    },
    /// Anything unexpected. Logged in full; the client only sees that it
    /// happened.
    #[error(transparent)]
    Internal(#[from] anyhow::Error),
}

/// `wait` in whole seconds, rounded up, for `Retry-After`.
fn seconds(wait: Duration) -> u64 {
    wait.as_secs() + u64::from(wait.subsec_nanos() > 0)
}

impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

/// The body of every error response.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = ApiError)]
pub struct ErrorBody {
    /// What went wrong, for programs to match on.
    pub code: ErrorCode,
    /// What went wrong, for people. Not meant to be parsed.
    #[schema(example = "not found")]
    pub message: String,
    /// With a `conflict` over a MusicBrainz or Discogs artist ID: the Artist
    /// that has it. Left out otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub held_by: Option<ArtistRef>,
}

/// The machine-readable half of an error. New codes are added as the API
/// grows, so clients should treat one they don't know like `internal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The request is malformed or makes no sense (400).
    BadRequest,
    /// The request needs a signed-in User, or a valid token, and has none
    /// (401).
    Unauthenticated,
    /// Not allowed, such as signing in without being in the required group,
    /// or a disabled Agent's token (403).
    Forbidden,
    /// The password was refused (403): it is wrong, nobody has the username,
    /// or they can't sign in with one. Which isn't said.
    WrongPassword,
    /// The Temporary password is right, but only works to choose one's own:
    /// send it again with a new password (403).
    NewPasswordNeeded,
    /// The password is right, and the User has two-factor on: send it again
    /// with the `code` from their authenticator app (403).
    TwoFactorCodeNeeded,
    /// The first code from an authenticator app that is being set up is
    /// wrong (403). When signing in, a wrong code is `wrong_password`.
    WrongTwoFactorCode,
    /// The Setup code was refused (403): it isn't the one in the server's log
    /// since its last start.
    WrongSetupCode,
    /// Too many wrong passwords, or Setup codes. `Retry-After` says how many seconds to wait
    /// before the next is looked at (429).
    TooManyTries,
    /// An Administrator has turned the MCP server off; it answers again once it
    /// is on (403).
    McpDisabled,
    /// No such route or resource (404).
    NotFound,
    /// The route doesn't take the request's method; `Allow` says which it
    /// takes (405).
    MethodNotAllowed,
    /// The request clashes with what exists, such as a name already taken
    /// (409).
    Conflict,
    /// Well-formed, but not possible as things are, such as a Media library
    /// outside the roots its Agent allows (422).
    Unprocessable,
    /// The request's `If-Match` no longer holds: what it would change has
    /// changed since the client read it (412).
    PreconditionFailed,
    /// Larger than the server accepts, such as an image over the size limit
    /// (413).
    TooLarge,
    /// Content of a kind the server doesn't take, such as an image that isn't
    /// a JPEG, PNG, WebP or GIF (415).
    UnsupportedMediaType,
    /// A service the server depends on, such as the OIDC provider, failed
    /// (502).
    Upstream,
    /// A service the server depends on, such as MusicBrainz, is busy or
    /// limiting requests: try again later (503). So far only the barcode
    /// lookup's sources answer it; elsewhere that is `upstream`. The server
    /// itself answers it when more passwords are being checked than it takes
    /// at once.
    Busy,
    /// A service the server depends on didn't answer in time (504). So far
    /// only the barcode lookup's sources answer it; elsewhere that is
    /// `upstream`.
    TimedOut,
    /// The server failed unexpectedly (500). Details are only in its log.
    Internal,
}

impl ApiError {
    /// Its status, code and message, logging an `Upstream` or `Internal`
    /// error in full as it goes.
    fn parts(&self) -> (StatusCode, ErrorCode, String) {
        match self {
            Self::BadRequest(_) => (
                StatusCode::BAD_REQUEST,
                ErrorCode::BadRequest,
                self.to_string(),
            ),
            Self::Unauthenticated => (
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                self.to_string(),
            ),
            Self::InvalidToken => (
                StatusCode::UNAUTHORIZED,
                ErrorCode::Unauthenticated,
                self.to_string(),
            ),
            Self::Forbidden(_) => (
                StatusCode::FORBIDDEN,
                ErrorCode::Forbidden,
                self.to_string(),
            ),
            Self::WrongPassword => (
                StatusCode::FORBIDDEN,
                ErrorCode::WrongPassword,
                self.to_string(),
            ),
            Self::NewPasswordNeeded => (
                StatusCode::FORBIDDEN,
                ErrorCode::NewPasswordNeeded,
                self.to_string(),
            ),
            Self::TwoFactorCodeNeeded => (
                StatusCode::FORBIDDEN,
                ErrorCode::TwoFactorCodeNeeded,
                self.to_string(),
            ),
            Self::WrongTwoFactorCode => (
                StatusCode::FORBIDDEN,
                ErrorCode::WrongTwoFactorCode,
                self.to_string(),
            ),
            Self::WrongSetupCode => (
                StatusCode::FORBIDDEN,
                ErrorCode::WrongSetupCode,
                self.to_string(),
            ),
            Self::TooManyTries(_) => (
                StatusCode::TOO_MANY_REQUESTS,
                ErrorCode::TooManyTries,
                self.to_string(),
            ),
            Self::McpDisabled => (
                StatusCode::FORBIDDEN,
                ErrorCode::McpDisabled,
                self.to_string(),
            ),
            Self::NotFound => (StatusCode::NOT_FOUND, ErrorCode::NotFound, self.to_string()),
            Self::MethodNotAllowed => (
                StatusCode::METHOD_NOT_ALLOWED,
                ErrorCode::MethodNotAllowed,
                self.to_string(),
            ),
            Self::Conflict(_) | Self::ArtistLinkTaken { .. } => {
                (StatusCode::CONFLICT, ErrorCode::Conflict, self.to_string())
            }
            Self::PreconditionFailed(_) => (
                StatusCode::PRECONDITION_FAILED,
                ErrorCode::PreconditionFailed,
                self.to_string(),
            ),
            Self::Unprocessable(_) => (
                StatusCode::UNPROCESSABLE_ENTITY,
                ErrorCode::Unprocessable,
                self.to_string(),
            ),
            Self::TooLarge(_) => (
                StatusCode::PAYLOAD_TOO_LARGE,
                ErrorCode::TooLarge,
                self.to_string(),
            ),
            Self::UnsupportedMediaType(_) => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                ErrorCode::UnsupportedMediaType,
                self.to_string(),
            ),
            Self::Upstream { message, source } => {
                tracing::error!(error = format!("{source:#}"), "{message}");
                (
                    StatusCode::BAD_GATEWAY,
                    ErrorCode::Upstream,
                    (*message).to_owned(),
                )
            }
            Self::Busy { message, source } => {
                tracing::warn!(error = format!("{source:#}"), "{message}");
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    ErrorCode::Busy,
                    (*message).to_owned(),
                )
            }
            Self::TimedOut { message, source } => {
                tracing::warn!(error = format!("{source:#}"), "{message}");
                (
                    StatusCode::GATEWAY_TIMEOUT,
                    ErrorCode::TimedOut,
                    (*message).to_owned(),
                )
            }
            Self::Internal(error) => {
                tracing::error!(error = format!("{error:#}"), "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    ErrorCode::Internal,
                    "internal error".to_owned(),
                )
            }
        }
    }

    /// The body it is answered with, for an answer that reports it inside
    /// another, such as one source's failure beside the other's results.
    /// Logged like a response.
    pub fn into_body(self) -> ErrorBody {
        let (_, code, message) = self.parts();
        ErrorBody {
            code,
            message,
            held_by: self.held_by(),
        }
    }

    /// The Artist an `ArtistLinkTaken` names.
    fn held_by(self) -> Option<ArtistRef> {
        match self {
            Self::ArtistLinkTaken { held_by, .. } => Some(held_by),
            _ => None,
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let (status, code, message) = self.parts();
        let header = match &self {
            // RFC 6750: say which scheme would have worked.
            Self::InvalidToken => Some((WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"))),
            Self::TooManyTries(wait) => Some((RETRY_AFTER, HeaderValue::from(seconds(*wait)))),
            _ => None,
        };
        let body = Json(ErrorBody {
            code,
            message,
            held_by: self.held_by(),
        });
        match header {
            Some(header) => (status, [header], body).into_response(),
            None => (status, body).into_response(),
        }
    }
}
