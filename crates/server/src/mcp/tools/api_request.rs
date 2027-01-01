//! `api_request`: any REST call, for testing and for what the task tools
//! don't cover. Listed only to a token with both the API and MCP scopes,
//! while an Administrator allows it (`mcp_raw_api`).

use axum::http::Method;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Effect, Tool, schema};
use crate::mcp::{Call, ToolError, call::arguments};

#[derive(Deserialize, rmcp::schemars::JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(deny_unknown_fields)]
struct Arguments {
    /// The HTTP method: GET, POST, PUT, PATCH or DELETE.
    method: String,
    /// The path, starting `/api/` (`/api/releases/3`). Not `/api/mcp`,
    /// `/api/auth/…`, `/api/me/tokens…`, `/api/events` or `/api/agent/…`.
    path: String,
    /// The query parameters, as an object; an array repeats its parameter.
    #[serde(default)]
    query: Option<Map<String, Value>>,
    /// The JSON body.
    #[serde(default)]
    body: Option<Value>,
    /// The revision to make the request on (`If-Match`), from an earlier
    /// answer's `etag`.
    #[serde(default)]
    if_match: Option<String>,
}

pub const TOOL: Tool = Tool {
    name: "api_request",
    title: "REST API request",
    description: "Make any request to Discurator's REST API as the signed-in User, for testing \
        and for what the other tools don't cover. The API is described at /openapi.json. Answers \
        the status, the ETag (the revision, for a later if_match) and the JSON body. A Read-only \
        token can only read.",
    schema: schema::<Arguments>,
    effect: Effect::Any,
    admin: false,
    raw_api: true,
    routes: &[],
    run: |call, arguments| Box::pin(run(call, arguments)),
};

/// The paths it refuses, and why: the MCP server itself, signing in, the
/// User's tokens, the live event stream, and the Agents' own routes.
const REFUSED: [(&str, &str); 5] = [
    ("/api/mcp", "the MCP server itself"),
    ("/api/auth/", "signing in and out"),
    ("/api/me/tokens", "API tokens"),
    ("/api/events", "the live event stream"),
    ("/api/agent/", "the Agents' own routes"),
];

/// Why `path` is refused, if it is.
fn refused(path: &str) -> Option<&'static str> {
    if !path.starts_with("/api/") {
        return Some("a path outside /api/");
    }
    if path
        .split('/')
        .any(|segment| segment == ".." || segment == ".")
    {
        return Some("a path with . or .. in it");
    }
    REFUSED.iter().find_map(|(prefix, what)| {
        let exact = prefix.trim_end_matches('/');
        (path == exact || path.starts_with(&format!("{exact}/"))).then_some(*what)
    })
}

async fn run(call: Call, given: Value) -> Result<Value, ToolError> {
    let Arguments {
        method,
        path,
        query,
        body,
        if_match,
    } = arguments(given)?;
    let method = match method.to_ascii_uppercase().as_str() {
        "GET" => Method::GET,
        "POST" => Method::POST,
        "PUT" => Method::PUT,
        "PATCH" => Method::PATCH,
        "DELETE" => Method::DELETE,
        other => {
            return Err(ToolError::bad_request(format!(
                "{other} isn't one of GET, POST, PUT, PATCH and DELETE"
            )));
        }
    };
    if path.contains('?') || path.contains('#') {
        return Err(ToolError::bad_request(
            "give the query as `query`, not in the path",
        ));
    }
    if let Some(what) = refused(&path) {
        return Err(ToolError::forbidden(format!(
            "api_request doesn't reach {what} ({path})"
        )));
    }
    let query = query.map(Value::Object);
    let answer = call
        .request(
            method,
            &path,
            query.as_ref(),
            body.as_ref(),
            if_match.as_deref(),
        )
        .await?;
    Ok(json!({
        "status": answer.status.as_u16(),
        "etag": answer.etag,
        "body": answer.body,
    }))
}

#[cfg(test)]
mod tests {
    use super::refused;

    #[test]
    fn it_refuses_what_isnt_the_rest_apis() {
        for path in [
            "/api/mcp",
            "/api/auth/logout",
            "/api/me/tokens",
            "/api/me/tokens/3",
            "/api/events",
            "/api/events/dev-ping",
            "/api/agent/ws",
            "/healthz",
            "/api/releases/../mcp",
        ] {
            assert!(refused(path).is_some(), "{path}");
        }
        for path in ["/api/releases/3", "/api/me", "/api/agents", "/api/mcpx"] {
            assert_eq!(refused(path), None, "{path}");
        }
    }
}
