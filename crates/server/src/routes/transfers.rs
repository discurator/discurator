//! Transfers (#57): copying and moving Holdings between Media libraries,
//! on one Agent or relayed between Agents (`transfers`). Listing and
//! managing them is Administrator-only; starting one is a bulk job's `copy` or
//! `move` (`routes::bulk_jobs`). The Agents' side of the relay, with their
//! tokens, is `/api/agent/transfer-files/{id}`.

use axum::{
    Json,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use discurator_protocol::{TransferFileState, jobs::TRANSFER_PIECE_BYTES};
use futures_util::StreamExt;
use serde::Deserialize;
use utoipa::{IntoParams, ToSchema};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState,
    agents::AuthenticatedAgent,
    auth::Admin,
    error::{ApiError, ErrorBody},
    extract::{Path, Query},
    following::speed::Line,
    listing::Order,
    openapi::routes,
    transfers::{
        self, Access, Transfer, TransferFilter, TransferKind, TransferPage, TransferState,
    },
    work_filters::StartedBy,
};

pub fn router() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(list_transfers))
        .routes(routes!(get_transfer))
        .routes(routes!(retry_transfer))
        .routes(routes!(cancel_transfer))
        .routes(routes!(get_agent_transfer_file))
        .routes(routes!(fetch_agent_transfer_file, send_agent_transfer_file))
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct TransferQuery {
    /// Only Transfers of these kinds; repeat for several. Left out, all but
    /// `follow`: what the server sends to Mirrors by itself.
    #[serde(default)]
    #[param(inline)]
    kind: Vec<TransferKind>,
    /// Only Transfers in these states; repeat for several.
    #[serde(default)]
    #[param(inline)]
    state: Vec<TransferState>,
    /// Only those whose Holding's folder, Release's title (its Original or a
    /// Variant) or either Media library's name contains this, ignoring case
    /// and accents (#1233).
    q: Option<String>,
    /// Only those from or to a library of this Agent's (#1233).
    agent_id: Option<i64>,
    /// Only those from or to this library.
    media_library_id: Option<i64>,
    /// Only those of this Holding (copied or moved, or the copy).
    holding_id: Option<i64>,
    /// Only those started by any of these; repeat for several. No schedule
    /// starts one (#1233).
    #[serde(default)]
    #[param(inline)]
    started_by: Vec<StartedBy>,
    /// `desc`, the default, for the newest first, `asc` for the oldest
    /// (#1233).
    #[param(inline)]
    order: Option<Order>,
    /// 1 to 200; default 50.
    limit: Option<i64>,
    #[serde(default)]
    offset: i64,
}

/// List Transfers
///
/// Newest first unless `order` says otherwise, each with how far it has got (files and bytes placed, in
/// the spool) and, while it waits, what for (an offline Agent).
#[utoipa::path(
    get,
    path = "/api/transfers",
    tag = "transfers",
    security(("session" = []), ("personal_token" = [])),
    params(TransferQuery),
    responses(
        (status = OK, description = "A page of Transfers.", body = TransferPage),
        (status = BAD_REQUEST, description = "The query is malformed.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
    ),
)]
async fn list_transfers(
    _admin: Admin,
    State(state): State<AppState>,
    Query(query): Query<TransferQuery>,
) -> Result<Json<TransferPage>, ApiError> {
    let limit = query.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) || query.offset < 0 {
        return Err(ApiError::BadRequest(
            "limit is 1 to 200, and offset 0 or more".to_owned(),
        ));
    }
    let filter = TransferFilter {
        kinds: query.kind,
        states: query.state,
        q: query.q,
        agent_id: query.agent_id,
        media_library_id: query.media_library_id,
        holding_id: query.holding_id,
        started_by: query.started_by,
        order: query.order,
        limit,
        offset: query.offset,
    };
    Ok(Json(transfers::list(&state, &filter).await?))
}

/// Get a Transfer
#[utoipa::path(
    get,
    path = "/api/transfers/{id}",
    tag = "transfers",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Transfer's id.")),
    responses(
        (status = OK, description = "The Transfer.", body = Transfer),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Transfer.", body = ErrorBody),
    ),
)]
async fn get_transfer(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Transfer>, ApiError> {
    let mut transfer = transfers::get(&state.db, id)
        .await?
        .ok_or(ApiError::NotFound)?;
    transfers::say_waiting(&state, &mut transfer);
    Ok(Json(transfer))
}

/// Retry a failed Transfer
///
/// Forgets its files' failures and carries on from where it stopped: the
/// files not placed yet, or a move's old files not yet in the trash.
#[utoipa::path(
    post,
    path = "/api/transfers/{id}/retry",
    tag = "transfers",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Transfer's id.")),
    responses(
        (status = OK, description = "The Transfer, going again.", body = Transfer),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Transfer.", body = ErrorBody),
        (status = CONFLICT, description = "It hasn't failed.", body = ErrorBody),
    ),
)]
async fn retry_transfer(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Transfer>, ApiError> {
    Ok(Json(transfers::retry(&state, id).await?))
}

/// Stop a Transfer
///
/// Its jobs that haven't started won't, one that is running stops (after the
/// file it is on, or in the middle of one that goes from Agent to Agent, of
/// which nothing stays), and what it placed goes to the target library's trash, as
/// a Holding removed does. Not once a move's Holding has switched to the
/// target library.
#[utoipa::path(
    post,
    path = "/api/transfers/{id}/cancel",
    tag = "transfers",
    security(("session" = []), ("personal_token" = [])),
    params(("id" = i64, Path, description = "The Transfer's id.")),
    responses(
        (status = OK, description = "The Transfer, stopped.", body = Transfer),
        (status = UNAUTHORIZED, description = "Nobody is signed in.", body = ErrorBody),
        (status = FORBIDDEN, description = "The User isn't an Administrator.", body = ErrorBody),
        (status = NOT_FOUND, description = "There is no such Transfer.", body = ErrorBody),
        (status = CONFLICT, description = "It has ended, or a move has switched.", body = ErrorBody),
    ),
)]
async fn cancel_transfer(
    _admin: Admin,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Transfer>, ApiError> {
    Ok(Json(transfers::cancel(&state, id).await?))
}

/// How much of a Transfer's file the server has
///
/// For the source and target Agents of a relayed Transfer, with their
/// tokens: the size of what is sent, how many bytes from its start the spool
/// has, and whether it has it all (its hash checked). That is the whole file,
/// or for a Mirror's what of it isn't audio, which has no hash to check.
#[utoipa::path(
    get,
    path = "/api/agent/transfer-files/{id}",
    tag = "transfers",
    security(("agent_token" = [])),
    params(("id" = i64, Path, description = "The Transfer file's id.")),
    responses(
        (status = OK, description = "What the server has of it.", body = TransferFileStateBody),
        (status = UNAUTHORIZED, description = "No token, or one that isn't any Agent's.", body = ErrorBody),
        (status = FORBIDDEN, description = "The Agent is disabled.", body = ErrorBody),
        (status = NOT_FOUND, description = "No such file for this Agent.", body = ErrorBody),
    ),
)]
async fn get_agent_transfer_file(
    AuthenticatedAgent(agent): AuthenticatedAgent,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<TransferFileStateBody>, ApiError> {
    let (now, _) = transfers::file_state(&state, agent.id, id).await?;
    Ok(Json(now.into()))
}

/// What the server has of a Transfer's file.
#[derive(Debug, Clone, serde::Serialize, Deserialize, ToSchema)]
#[schema(as = TransferFileState)]
struct TransferFileStateBody {
    size: u64,
    received: u64,
    complete: bool,
}

impl From<TransferFileState> for TransferFileStateBody {
    fn from(state: TransferFileState) -> Self {
        Self {
            size: state.size,
            received: state.received,
            complete: state.complete,
        }
    }
}

#[derive(Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
struct PieceQuery {
    /// Where the bytes start in the file: what the server has.
    offset: u64,
}

/// Send a piece of a Transfer's file
///
/// For the source Agent: the bytes from `offset` on, at most 8 MiB. One
/// that doesn't start where the server's copy ends is a 409 with what it
/// has, to carry on from. Once it has the whole file, its hash is checked:
/// a 422 if it isn't the file (the spool forgets it, to be sent again).
#[utoipa::path(
    put,
    path = "/api/agent/transfer-files/{id}/content",
    tag = "transfers",
    security(("agent_token" = [])),
    params(("id" = i64, Path, description = "The Transfer file's id."), PieceQuery),
    request_body(content = Vec<u8>, content_type = "application/octet-stream"),
    responses(
        (status = OK, description = "What the server has now.", body = TransferFileStateBody),
        (status = BAD_REQUEST, description = "More than the file's size.", body = ErrorBody),
        (status = UNAUTHORIZED, description = "No token, or one that isn't any Agent's.", body = ErrorBody),
        (status = FORBIDDEN, description = "The Agent is disabled.", body = ErrorBody),
        (status = NOT_FOUND, description = "No such file for this Agent to send.", body = ErrorBody),
        (status = CONFLICT, description = "Another offset than the server's, answered with what it has; or the file isn't being sent now.", body = TransferFileStateBody),
        (status = UNPROCESSABLE_ENTITY, description = "The whole file isn't the one expected.", body = ErrorBody),
    ),
)]
async fn send_agent_transfer_file(
    AuthenticatedAgent(agent): AuthenticatedAgent,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(query): Query<PieceQuery>,
    body: Body,
) -> Result<Response, ApiError> {
    let (_, _, mut line) = transfers::line(&state, agent.id, id).await?;
    let mut body = body.into_data_stream();
    let mut piece = Vec::new();
    let mut ended = false;
    while let Some(part) = body.next().await {
        let part =
            part.map_err(|error| ApiError::BadRequest(format!("the piece didn't come: {error}")))?;
        if piece.len() + part.len() > TRANSFER_PIECE_BYTES {
            return Err(ApiError::BadRequest(format!(
                "a piece is at most {TRANSFER_PIECE_BYTES} bytes"
            )));
        }
        piece.extend_from_slice(&part);
        if let Some(line) = &mut line
            && line.passed(part.len()).await.is_err()
        {
            // What came of it is kept, to carry on from.
            ended = true;
            break;
        }
    }
    let received = transfers::receive(&state, agent.id, id, query.offset, &piece).await?;
    if ended && !received.as_ref().is_ok_and(|now| now.complete) {
        return Err(ApiError::Conflict(transfers::STOPPED.to_owned()));
    }
    Ok(match received {
        Ok(now) => Json(TransferFileStateBody::from(now)).into_response(),
        Err(now) => (StatusCode::CONFLICT, Json(TransferFileStateBody::from(now))).into_response(),
    })
}

/// Fetch a Transfer's file
///
/// For the target Agent, once the server has it all: its bytes, from where
/// `Range: bytes=<n>-` says (206), or all of it.
#[utoipa::path(
    get,
    path = "/api/agent/transfer-files/{id}/content",
    tag = "transfers",
    security(("agent_token" = [])),
    params(("id" = i64, Path, description = "The Transfer file's id.")),
    responses(
        (status = OK, description = "The whole file.", content_type = "application/octet-stream", body = Vec<u8>),
        (status = PARTIAL_CONTENT, description = "The file from the range's start.", content_type = "application/octet-stream", body = Vec<u8>),
        (status = UNAUTHORIZED, description = "No token, or one that isn't any Agent's.", body = ErrorBody),
        (status = FORBIDDEN, description = "The Agent is disabled.", body = ErrorBody),
        (status = NOT_FOUND, description = "No such file for this Agent to fetch.", body = ErrorBody),
        (status = CONFLICT, description = "The server doesn't have all of it yet.", body = ErrorBody),
    ),
)]
async fn fetch_agent_transfer_file(
    AuthenticatedAgent(agent): AuthenticatedAgent,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let (now, access, line) = transfers::line(&state, agent.id, id).await?;
    if !matches!(access, Access::Fetch) {
        return Err(ApiError::NotFound);
    }
    if !now.complete {
        return Err(ApiError::Conflict(
            "the server doesn't have all of the file yet".to_owned(),
        ));
    }
    let start = headers
        .get(header::RANGE)
        .and_then(|range| range.to_str().ok())
        .and_then(|range| range.strip_prefix("bytes="))
        .and_then(|range| range.strip_suffix('-'))
        .and_then(|start| start.parse::<u64>().ok());
    let from = start.unwrap_or(0).min(now.size);
    let path = state.transfer_spool.path(id).ok_or(ApiError::NotFound)?;
    let file = std::fs::File::open(&path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => {
            ApiError::Conflict("the spool doesn't have the file: it is sent again".to_owned())
        }
        _ => ApiError::Internal(error.into()),
    })?;
    // A megabyte at a time, or less on a slow line, read off the runtime; an
    // error ends it.
    let stream = futures_util::stream::unfold(Some((file, from, line)), |next| async move {
        let (mut file, at, mut line) = next?;
        let part = line.as_ref().map_or(1 << 20, Line::part);
        let read = tokio::task::spawn_blocking(move || {
            use std::io::{Read, Seek, SeekFrom};
            let mut buffer = vec![0; part];
            file.seek(SeekFrom::Start(at))?;
            let read = file.read(&mut buffer)?;
            buffer.truncate(read);
            Ok::<_, std::io::Error>((file, buffer))
        })
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        match read {
            Ok((_, buffer)) if buffer.is_empty() => None,
            Ok((file, buffer)) => {
                if let Some(line) = &mut line
                    && line.passed(buffer.len()).await.is_err()
                {
                    return Some((Err(std::io::Error::other(transfers::STOPPED)), None));
                }
                let next = at + buffer.len() as u64;
                Some((Ok(Bytes::from(buffer)), Some((file, next, line))))
            }
            Err(error) => Some((Err(error), None)),
        }
    });
    let status = if start.is_some() {
        StatusCode::PARTIAL_CONTENT
    } else {
        StatusCode::OK
    };
    Ok((
        status,
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (header::CONTENT_LENGTH, (now.size - from).to_string()),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}
