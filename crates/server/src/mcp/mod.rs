//! The MCP server (`/api/mcp`, ADR 0007): tools for AI agents and other MCP
//! clients to search, read and change the collection as a User, and to test
//! a dev build.
//!
//! - **Transport.** `rmcp`'s Streamable HTTP server in stateless mode: every
//!   POST is answered on its own, as JSON, with no `Mcp-Session-Id`, no
//!   stream the server opens and no notifications. Tools only.
//! - **Sign-in** ([`gate`], before `rmcp` sees the request). Only
//!   `Authorization: Bearer dsp_…`, a personal API token with the MCP scope
//!   (ADR 0008); a session cookie counts for nothing. No token or a bad one
//!   is 401 `InvalidToken`, a token without MCP 403, a request whose
//!   `Origin` isn't the server's own 403 (and no CORS headers are ever
//!   sent), and while an Administrator has the server off (`mcp_enabled`) 403
//!   `mcp_disabled`.
//! - **Tools** ([`tools`]) make their requests through the server's own REST
//!   routes, in-process ([`Call`]), as the token's User
//!   ([`crate::auth::Delegated`]), so access checks, Administrator-only routes,
//!   revisions, validation and live events are exactly the REST API's.
//! - **Listing** ([`Offer`]) depends on the token: a Read-only one doesn't
//!   see the tools that change anything, only an Administrator's sees the
//!   Administrator tools, and `api_request` is listed only to a token with both
//!   API and MCP while the Administrator allows it (`mcp_raw_api`). A tool
//!   called anyway is refused the same way.
//! - **Logging and history.** Every call is logged at `info` with the User,
//!   the token's id and name, the tool, and each changing request it made;
//!   what it changes is one Change set in the edit history
//!   ([`crate::history`]).
//!
//! `docs/agents/rewrite/mcp.md` says how to write a tool.

pub mod call;
pub mod edit;
pub mod tools;

use std::{sync::Arc, time::Instant};

use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderMap, header, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::{
    ErrorData, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
        PaginatedRequestParams, ServerCapabilities, ServerConfig,
    },
    service::RequestContext,
    transport::streamable_http_server::{
        StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
    },
};
use serde_json::Value;

pub use call::{Answer, Call, ToolError, arguments};
pub use tools::{Effect, Tool};

use crate::{
    AppState,
    auth::{self, Delegated},
    error::ApiError,
    personal_tokens,
    settings::{self, ServerSettings},
    token, web,
};

/// Where the MCP server answers.
pub const PATH: &str = "/api/mcp";

/// What a token without the MCP scope is told.
pub const NOT_FOR_MCP: &str =
    "this API token isn't for the MCP server: make one with the MCP scope";

/// What a request from another origin is told.
pub const OTHER_ORIGIN: &str = "the MCP server doesn't take requests from another origin";

/// What `initialize` tells the client about Discurator and its tools, in
/// the glossary's terms.
pub const INSTRUCTIONS: &str = "\
Discurator keeps a household's CD collection. Its terms:
- A Release is a published edition of an album: Discurator's own record of it, linked to at most \
one MusicBrainz release and one Discogs release. Nobody owns a Release.
- A Medium is one disc, record or tape of a Release as published, with its position, its Format \
(cd, vinyl, cassette, dvd, blu_ray, digital_media or other) and its tracklist. A Track is one \
entry in a Medium's tracklist.
- A Copy is one thing somebody owns of a Release: a copy of exactly one Release, in exactly one \
Collection. A physical Copy has Discs, one per Medium, each of its Medium's Format; only CD Discs \
can be ripped. A Digital Copy (kind digital) is files: a download, a rip of someone else's disc, \
a purchase. It has no Discs, conditions or rip state, and is never sent to Discogs.
- A Collection is a set of Copies owned by one User. Who else may see or change it is the \
Collection's; a tool can do only what the signed-in User may.
- A Location is a physical place Copies are kept in (a room, a shelf), possibly inside another. \
Locations are shared by every Collection.
- An Artist is a performer or group, with its own names and links to MusicBrainz and Discogs. \
An Artist credit is the ordered list of Artists, with joining phrases such as \" feat.\", that a \
Release or Track is credited to.
- A Snapshot is what MusicBrainz or Discogs said about a Release when it was fetched. A Pull \
copies fields from a Snapshot into the Release, and only when asked.
- A Link search is a run over many Releases and Artists that looks, for each one linked to one of \
MusicBrainz and Discogs but not the other, for its entry in the other. What it finds waits as \
Suggested links. One runs at a time, and it links nothing.
- A Suggested link is a Release or Artist missing one source, with the entries a Link search found \
for it there, each strong, good or weak. Linking pulls nothing. An entry another Release or Artist \
is linked to can't be linked: that one is most likely a duplicate. Never link one, or every strong \
one, unless the User asks you to; list them and say what you would link.
- A Media library is a tree of audio files under one root on an Agent's machine (the Agent is \
Discurator's program there, which does the file work). A Holding is the files of one Release in \
one Media library, with its Extra files (logs, cover scans); a Copy's files are a Holding.
- A Scan is an Administrator's run over a Media library that reconciles it with the disk. The albums it \
finds that no Holding has wait as Found albums: each is matched against the Releases here, \
MusicBrainz and Discogs, and its suggestions are strong, good or weak. Its proposal is the Release \
and Copy confirming it would make it. Confirming makes a Holding of its files as they are, and \
may create a Release and a Digital Copy; ignoring sets it aside, and later Scans keep it ignored. \
Never confirm a Found album, or every strong one, unless the User asks you to: show them what \
each would become (its folder, its tags and its proposal, beside the Release), and confirm the \
ones they approve by id.
How the tools fit together: search or list first, to find ids; get one object by its id for the \
whole of it; then change it, giving only the fields to change (with `revision`, a change is saved \
only if nobody has changed the object since). Every object comes with `url`, its \
page in Discurator's web app, to link the User to. Lists give 50 at a time and `next` for the \
following page. Errors carry the API's `code` and `message`.
Every change is kept in the edit history: a Change set is everything one tool call (or request, or \
system run) changed, each Change the fields of one object with their old and new values. \
get_history shows it (mine: true for what you did, to check your work), and undo_change_set puts a \
Change set back after a preview.";

/// The MCP server's routes: [`PATH`] behind [`gate`]. `rest` is the REST
/// API the tools call in-process, with its state.
pub fn router(state: AppState, rest: Router) -> Router<AppState> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_sse_keep_alive(None)
        // The reverse proxy decides which hosts reach the server; `gate`
        // checks `Origin` against the server's own.
        .disable_allowed_hosts()
        .disable_allowed_origins();
    let handler = Handler {
        state: state.clone(),
        rest,
    };
    let service = StreamableHttpService::new(
        move || Ok(handler.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );
    Router::new()
        .route_service(PATH, service)
        .layer(middleware::from_fn_with_state(state, gate))
}

/// Who an MCP request is from, as [`gate`] admitted it: what the tools act
/// as and are offered by.
#[derive(Debug, Clone)]
pub struct Caller {
    /// The User and the token, as the in-process requests carry them.
    pub delegated: Delegated,
    /// Where browsers reach the server, for the `url`s in results.
    pub origin: String,
    /// The server's settings as they were for this request.
    pub settings: ServerSettings,
}

/// Admit an MCP request (see the module docs), or answer it with why not.
async fn gate(State(state): State<AppState>, mut request: Request, next: Next) -> Response {
    let headers = request.headers().clone();
    match admit(&state, &headers).await {
        Ok(caller) => {
            request.extensions_mut().insert(caller);
            next.run(request).await
        }
        Err(error) => error.into_response(),
    }
}

async fn admit(state: &AppState, headers: &HeaderMap) -> Result<Caller, ApiError> {
    let origin = web::origin(state, headers);
    if let Some(theirs) = headers.get(header::ORIGIN)
        && origin.as_deref() != theirs.to_str().ok()
    {
        return Err(ApiError::Forbidden(OTHER_ORIGIN.to_owned()));
    }
    let presented = token::bearer(headers).ok_or(ApiError::InvalidToken)?;
    let (user, token) = personal_tokens::authenticate(&state.db, presented).await?;
    if !token.scopes.mcp {
        return Err(ApiError::Forbidden(NOT_FOR_MCP.to_owned()));
    }
    let settings = settings::get(&state.db).await?;
    if !settings.mcp_enabled {
        return Err(ApiError::McpDisabled);
    }
    Ok(Caller {
        delegated: Delegated { user, token },
        origin: origin.unwrap_or_default(),
        settings,
    })
}

/// What a [`Caller`] is offered.
pub struct Offer<'a>(&'a Caller);

impl<'a> Offer<'a> {
    pub fn new(caller: &'a Caller) -> Self {
        Self(caller)
    }

    /// `Ok` when `tool` is listed to the caller, else why it isn't, as a
    /// call to it is refused.
    pub fn check(&self, tool: &Tool) -> Result<(), ToolError> {
        let caller = self.0;
        let scopes = caller.delegated.token.scopes;
        if tool.raw_api {
            if !(scopes.api && scopes.mcp) {
                return Err(ToolError::forbidden(
                    "api_request is only for a token with both the API and MCP scopes",
                ));
            }
            if !caller.settings.mcp_raw_api {
                return Err(ToolError::forbidden(
                    "an Administrator hasn't allowed raw API calls on the MCP server",
                ));
            }
        }
        if tool.admin && !caller.delegated.user.is_admin {
            return Err(ToolError::forbidden(auth::ADMIN_ONLY));
        }
        if matches!(tool.effect, Effect::Changes { .. }) && scopes.read_only {
            return Err(ToolError::forbidden(auth::READ_ONLY));
        }
        Ok(())
    }

    /// The tools listed to the caller.
    pub fn tools(&self) -> impl Iterator<Item = &'static Tool> + '_ {
        tools::ALL.iter().filter(|tool| self.check(tool).is_ok())
    }
}

#[derive(Clone)]
struct Handler {
    state: AppState,
    rest: Router,
}

/// The caller [`gate`] admitted, from the HTTP request `rmcp` hands on.
fn caller(context: &RequestContext<RoleServer>) -> Result<Caller, ErrorData> {
    context
        .extensions
        .get::<Parts>()
        .and_then(|parts| parts.extensions.get::<Caller>())
        .cloned()
        .ok_or_else(|| ErrorData::internal_error("the request wasn't signed in", None))
}

impl ServerHandler for Handler {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("discurator", crate::VERSION).with_title("Discurator"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        let caller = caller(&context)?;
        Ok(ListToolsResult::with_all_items(
            Offer::new(&caller).tools().map(Tool::describe).collect(),
        ))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let caller = caller(&context)?;
        let Some(tool) = tools::find(&request.name) else {
            return Err(ErrorData::invalid_params(
                format!("there is no tool named {}", request.name),
                None,
            ));
        };
        let user = caller.delegated.user.id;
        let token = caller.delegated.token.id;
        let token_name = caller.delegated.token.name.clone();
        let started = Instant::now();
        let call = Call::new(
            self.state.clone(),
            self.rest.clone(),
            caller.clone(),
            tool.name,
        );
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let outcome = match Offer::new(&caller).check(tool) {
            Ok(()) => (tool.run)(call.clone(), arguments).await,
            Err(refused) => Err(refused),
        };
        let changes = call.changes().join(", ");
        let result = match outcome {
            Ok(value) => {
                tracing::info!(
                    user,
                    personal_token = token,
                    token_name,
                    tool = tool.name,
                    changes,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "MCP tool call"
                );
                CallToolResult::structured(value)
            }
            Err(error) => {
                tracing::info!(
                    user,
                    personal_token = token,
                    token_name,
                    tool = tool.name,
                    changes,
                    error = error.code,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "MCP tool call failed"
                );
                CallToolResult::structured_error(error.into_value())
            }
        };
        Ok(result.into())
    }
}
