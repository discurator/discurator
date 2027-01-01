//! Driving the MCP server (`/api/mcp`) the way an MCP client does: the
//! server on a Unix socket of its own, and `rmcp`'s client over it, signed
//! in with a personal API token.

use std::{path::PathBuf, sync::atomic::AtomicU64};

use axum::Router;
use axum::{
    body::Body,
    http::{Request, header},
};
use discurator_server::{
    AppState,
    auth::{self, Identity, User},
    personal_tokens::{self, Scopes},
    router,
    settings::{self, ServerSettings},
    users,
};
use rmcp::{
    RoleClient, ServiceExt,
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
    transport::{
        StreamableHttpClientTransport, UnixSocketHttpClient,
        streamable_http_client::StreamableHttpClientTransportConfig,
    },
};
use serde_json::{Map, Value, json};
use tokio::net::UnixListener;

use super::{Browser, Response};

/// The URL the client asks: its host is what the server takes for its own
/// origin, without a provider.
pub const URL: &str = "http://localhost/api/mcp";

/// The server, listening on a Unix socket, and its state.
pub struct Server {
    pub state: AppState,
    socket: PathBuf,
    /// The one it answers with, which is slow to make (`super::agent`).
    router: Router,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.socket);
    }
}

static SOCKETS: AtomicU64 = AtomicU64::new(0);

impl Server {
    /// Serve `state`'s router on a socket of its own, with the MCP server
    /// on unless `mcp_enabled` is false.
    pub async fn start(state: AppState) -> Self {
        let n = SOCKETS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Short: a socket's path has a length limit (104 bytes on macOS).
        let socket = std::env::temp_dir().join(format!("dmcp-{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket).unwrap();
        let router = router(state.clone());
        tokio::spawn(axum::serve(listener, router.clone()).into_future());
        set(
            &state,
            ServerSettings {
                mcp_enabled: true,
                mcp_raw_api: false,
            },
        )
        .await;
        Self {
            state,
            socket,
            router,
        }
    }

    /// An MCP client signed in with `token`. Panics if the server refuses.
    pub async fn client(&self, token: &str) -> Client {
        self.try_client(token)
            .await
            .expect("the MCP server refused")
    }

    /// An MCP client signed in with `token`, or why it couldn't initialize.
    pub async fn try_client(&self, token: &str) -> Result<Client, String> {
        let http = UnixSocketHttpClient::new(self.socket.to_str().unwrap(), URL);
        let config = StreamableHttpClientTransportConfig::with_uri(URL).auth_header(token);
        let transport = StreamableHttpClientTransport::with_client(http, config);
        ().serve(transport)
            .await
            .map(|service| Client { service })
            .map_err(|error| error.to_string())
    }

    /// A raw HTTP client for the same app, for what `rmcp`'s client can't
    /// send (cookies, `Origin`) and statuses it doesn't show.
    pub fn browser(&self) -> Browser {
        Browser::new(self.router.clone())
    }
}

/// Set the server's settings.
pub async fn set(state: &AppState, settings: ServerSettings) {
    settings::put(&state.db, settings).await.unwrap();
}

/// A User signed in once, made an Administrator if `admin`.
pub async fn user(state: &AppState, subject: &str, admin: bool) -> User {
    let user = auth::sign_in(
        &state.db,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: format!("User {subject}"),
            email: None,
        },
    )
    .await
    .unwrap();
    if admin {
        users::set_admin(&state.db, user.id, true).await.unwrap();
    }
    // Signed in again, so the User says so.
    auth::sign_in(
        &state.db,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: format!("User {subject}"),
            email: None,
        },
    )
    .await
    .unwrap()
}

/// A token of `user`'s with `scopes`.
pub async fn token(state: &AppState, user: &User, name: &str, scopes: Scopes) -> String {
    personal_tokens::create(&state.db, user.id, name, scopes)
        .await
        .unwrap()
        .1
        .into_string()
}

/// MCP and API, not Read-only.
pub const BOTH: Scopes = Scopes {
    api: true,
    mcp: true,
    read_only: false,
};

/// MCP only.
pub const MCP: Scopes = Scopes {
    api: false,
    mcp: true,
    read_only: false,
};

/// An `initialize` POSTed by hand, with `headers`.
pub async fn initialize(browser: &mut Browser, headers: &[(&str, &str)]) -> Response {
    let mut request = Request::post("/api/mcp")
        .header(header::HOST, "localhost")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/json, text/event-stream");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "test", "version": "1"},
        },
    });
    browser.send(request, Body::from(body.to_string())).await
}

/// A signed-in MCP client.
pub struct Client {
    pub service: RunningService<RoleClient, ()>,
}

impl Client {
    /// The names of the tools it is offered, in order.
    pub async fn tool_names(&self) -> Vec<String> {
        self.service
            .list_all_tools()
            .await
            .unwrap()
            .into_iter()
            .map(|tool| tool.name.into_owned())
            .collect()
    }

    /// Call `tool` with `arguments` (an object), and the result as it came.
    pub async fn call_raw(&self, tool: &str, arguments: Value) -> CallToolResult {
        let arguments: Map<String, Value> = match arguments {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => panic!("arguments must be an object, not {other}"),
        };
        self.service
            .call_tool(CallToolRequestParams::new(tool.to_owned()).with_arguments(arguments))
            .await
            .unwrap()
    }

    /// Call `tool`, expecting it to succeed, and its structured content.
    pub async fn call(&self, tool: &str, arguments: Value) -> Value {
        let result = self.call_raw(tool, arguments).await;
        assert_ne!(result.is_error, Some(true), "{tool}: {result:?}");
        result.structured_content.expect("structured content")
    }

    /// Call `tool`, expecting a tool error, and its `{code, message, …}`.
    pub async fn call_error(&self, tool: &str, arguments: Value) -> Value {
        let result = self.call_raw(tool, arguments).await;
        assert_eq!(result.is_error, Some(true), "{tool}: {result:?}");
        result.structured_content.expect("structured content")
    }
}
