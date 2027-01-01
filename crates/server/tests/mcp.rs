//! The MCP server (`/api/mcp`, #461): signing in and its refusals, which
//! tools a token is offered, `server_info` and `api_request`, driven with
//! `rmcp`'s client as an MCP client would.

use crate::support;

use axum::http::{StatusCode, header};
use discurator_server::{
    auth::{self, Delegated, session},
    mcp::{self, Caller, Effect, Offer, Tool, tools},
    openapi_json,
    personal_tokens::{self, Scopes},
    settings::ServerSettings,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::mcp::{BOTH, MCP, Server, initialize, set, token, user};

/// Whether `client` is offered `tool`.
async fn offers(client: &support::mcp::Client, tool: &str) -> bool {
    client.tool_names().await.iter().any(|name| name == tool)
}

const ON: ServerSettings = ServerSettings {
    mcp_enabled: true,
    mcp_raw_api: false,
};

const RAW: ServerSettings = ServerSettings {
    mcp_enabled: true,
    mcp_raw_api: true,
};

const OFF: ServerSettings = ServerSettings {
    mcp_enabled: false,
    mcp_raw_api: true,
};

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_mcp_token_signs_in_and_is_told_how_the_tools_fit(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "agent", MCP).await)
        .await;
    let info = client.service.peer_info().unwrap();
    assert_eq!(info.server_info.as_ref().unwrap().name, "discurator");
    assert_eq!(
        info.server_info.as_ref().unwrap().version,
        discurator_server::VERSION
    );
    let instructions = info.instructions.as_deref().unwrap();
    for term in [
        "Release",
        "Medium",
        "Copy",
        "Collection",
        "Location",
        "Artist credit",
        "Pull",
        "Snapshot",
    ] {
        assert!(instructions.contains(term), "{term}");
    }
    assert!(info.capabilities.tools.is_some());
    assert!(info.capabilities.resources.is_none());
    assert!(info.capabilities.prompts.is_none());

    // Stateless: no session to keep.
    let mut browser = server.browser();
    let token = token(&server.state, &kim, "raw", MCP).await;
    let answered = initialize(
        &mut browser,
        &[("authorization", &format!("Bearer {token}"))],
    )
    .await;
    assert_eq!(answered.status, StatusCode::OK, "{:?}", answered.body);
    assert!(answered.headers.get("mcp-session-id").is_none());
    assert!(
        answered
            .headers
            .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .is_none(),
        "no CORS"
    );
    assert_eq!(answered.body["result"]["serverInfo"]["name"], "discurator");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_a_current_mcp_token_gets_in(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let mut browser = server.browser();
    let unauthenticated = |response: &support::Response| {
        assert_eq!(
            response.status,
            StatusCode::UNAUTHORIZED,
            "{:?}",
            response.body
        );
        assert_eq!(response.headers[header::WWW_AUTHENTICATE], "Bearer");
    };

    unauthenticated(&initialize(&mut browser, &[]).await);
    unauthenticated(&initialize(&mut browser, &[("authorization", "Bearer dsp_nonsense")]).await);

    // A session counts for nothing.
    let session = session::create(&server.state.db, kim.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let cookie = format!("{}={session}", session::COOKIE);
    unauthenticated(&initialize(&mut browser, &[("cookie", &cookie)]).await);

    // A token for the REST API only.
    let api = token(&server.state, &kim, "script", Scopes::API).await;
    let refused = initialize(&mut browser, &[("authorization", &format!("Bearer {api}"))]).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["code"], "forbidden");
    assert_eq!(refused.body["message"], mcp::NOT_FOR_MCP);
    assert!(server.try_client(&api).await.is_err());

    // A revoked one.
    let gone = token(&server.state, &kim, "gone", MCP).await;
    personal_tokens::revoke_all(&server.state.db, kim.id)
        .await
        .unwrap();
    unauthenticated(
        &initialize(
            &mut browser,
            &[("authorization", &format!("Bearer {gone}"))],
        )
        .await,
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn another_origin_is_refused(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let token = token(&server.state, &kim, "agent", MCP).await;
    let bearer = format!("Bearer {token}");
    let mut browser = server.browser();

    for origin in ["https://evil.example", "http://localhost:5173", "null"] {
        let refused = initialize(
            &mut browser,
            &[("authorization", &bearer), ("origin", origin)],
        )
        .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{origin}");
        assert_eq!(refused.body["message"], mcp::OTHER_ORIGIN, "{origin}");
        assert!(
            refused
                .headers
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }
    // Its own pages may.
    let own = initialize(
        &mut browser,
        &[("authorization", &bearer), ("origin", "http://localhost")],
    )
    .await;
    assert_eq!(own.status, StatusCode::OK, "{:?}", own.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_turns_it_off_and_on(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let token = token(&server.state, &kim, "agent", MCP).await;
    let client = server.client(&token).await;
    assert_eq!(
        client.call("server_info", json!({})).await["version"],
        discurator_server::VERSION
    );

    set(&server.state, OFF).await;
    let mut browser = server.browser();
    let off = initialize(
        &mut browser,
        &[("authorization", &format!("Bearer {token}"))],
    )
    .await;
    assert_eq!(off.status, StatusCode::FORBIDDEN);
    assert_eq!(off.body["code"], "mcp_disabled");
    assert_eq!(
        off.body["message"],
        "an Administrator has turned the MCP server off"
    );
    // At the next request, even for a client that is already in.
    assert!(
        client
            .service
            .list_all_tools()
            .await
            .unwrap_err()
            .to_string()
            .contains("403"),
    );

    // The token keeps its scopes, and works again once it's on.
    set(&server.state, ON).await;
    assert!(offers(&server.client(&token).await, "server_info").await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn api_request_is_for_tokens_with_both_scopes_while_allowed(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let both = server
        .client(&token(&server.state, &kim, "both", BOTH).await)
        .await;
    let mcp_only = server
        .client(&token(&server.state, &kim, "mcp", MCP).await)
        .await;
    let read_only = Scopes {
        read_only: true,
        ..BOTH
    };
    let reader = server
        .client(&token(&server.state, &kim, "reader", read_only).await)
        .await;

    // Not while the Administrator hasn't allowed raw API calls.
    assert!(!offers(&both, "api_request").await);
    let refused = both
        .call_error("api_request", json!({"method": "GET", "path": "/api/me"}))
        .await;
    assert_eq!(refused["code"], "forbidden");

    set(&server.state, RAW).await;
    assert!(offers(&both, "api_request").await);
    // A Read-only token is offered it, and can only read with it.
    assert!(offers(&reader, "api_request").await);
    // Not a token without API.
    assert!(!offers(&mcp_only, "api_request").await);
    let refused = mcp_only
        .call_error("api_request", json!({"method": "GET", "path": "/api/me"}))
        .await;
    assert_eq!(refused["code"], "forbidden");
    assert!(
        refused["message"].as_str().unwrap().contains("both"),
        "{refused}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn api_request_makes_any_rest_call_as_the_user(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    set(&server.state, RAW).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "both", BOTH).await)
        .await;

    let me = client
        .call("api_request", json!({"method": "GET", "path": "/api/me"}))
        .await;
    assert_eq!(me["status"], 200);
    assert_eq!(me["body"]["id"], kim.id);

    // Changes, with the API's checks and answers.
    let made = client
        .call(
            "api_request",
            json!({"method": "POST", "path": "/api/collections", "body": {"name": "Shelf"}}),
        )
        .await;
    assert_eq!(made["status"], 201, "{made}");
    let id = made["body"]["id"].as_i64().unwrap();
    let read = client
        .call(
            "api_request",
            json!({"method": "GET", "path": format!("/api/collections/{id}")}),
        )
        .await;
    assert_eq!(read["body"]["name"], "Shelf");
    let listed = client
        .call(
            "api_request",
            json!({"method": "GET", "path": "/api/copies", "query": {"collection_id": [id], "limit": 5}}),
        )
        .await;
    assert_eq!(listed["status"], 200, "{listed}");
    let not_admin = client
        .call(
            "api_request",
            json!({"method": "PUT", "path": "/api/settings", "body": {"mcp_enabled": false, "mcp_raw_api": false}}),
        )
        .await;
    assert_eq!(not_admin["status"], 403);
    assert_eq!(not_admin["body"]["message"], auth::ADMIN_ONLY);
    let missing = client
        .call(
            "api_request",
            json!({"method": "GET", "path": "/api/nothing-here"}),
        )
        .await;
    assert_eq!(missing["status"], 404);
    assert_eq!(missing["body"]["code"], "not_found");

    // Not what isn't the REST API's to reach.
    for path in [
        "/api/mcp",
        "/api/auth/logout",
        "/api/me/tokens",
        "/api/events",
        "/api/agent/ws",
        "/healthz",
    ] {
        let refused = client
            .call_error("api_request", json!({"method": "GET", "path": path}))
            .await;
        assert_eq!(refused["code"], "forbidden", "{path}");
    }
    let bad = client
        .call_error("api_request", json!({"method": "TRACE", "path": "/api/me"}))
        .await;
    assert_eq!(bad["code"], "bad_request");

    // A Read-only token reads, and is refused a change by the REST API.
    let reader = server
        .client(
            &token(
                &server.state,
                &kim,
                "reader",
                Scopes {
                    read_only: true,
                    ..BOTH
                },
            )
            .await,
        )
        .await;
    let read = reader
        .call(
            "api_request",
            json!({"method": "GET", "path": "/api/collections"}),
        )
        .await;
    assert_eq!(read["status"], 200);
    let refused = reader
        .call(
            "api_request",
            json!({"method": "POST", "path": "/api/collections", "body": {"name": "Another"}}),
        )
        .await;
    assert_eq!(refused["status"], 403);
    assert_eq!(refused["body"]["message"], auth::READ_ONLY);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn server_info_says_what_is_running(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    let kim = user(&server.state, "kim", false).await;
    let reader = Scopes {
        api: false,
        mcp: true,
        read_only: true,
    };
    let client = server
        .client(&token(&server.state, &kim, "reader", reader).await)
        .await;
    // A Read-only token sees it: it only reads.
    assert!(offers(&client, "server_info").await);
    let info = client.call("server_info", json!({})).await;
    assert_eq!(info["version"], discurator_server::VERSION);
    let newest = discurator_server::db::MIGRATOR
        .iter()
        .map(|migration| migration.version)
        .max()
        .unwrap();
    assert_eq!(info["newest_migration"]["version"], newest);
    assert_eq!(info["features"]["oidc_sign_in"], false);
    assert_eq!(info["features"]["data_directory"], false);
    assert_eq!(info["agents_online"], json!([]));
    assert_eq!(info["url"], "http://localhost/");
}

/// Every tool's hints follow from what it does.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn tools_are_listed_with_their_hints(pool: PgPool) {
    let server = Server::start(support::state(pool)).await;
    set(&server.state, RAW).await;
    let kim = user(&server.state, "kim", false).await;
    let client = server
        .client(&token(&server.state, &kim, "both", BOTH).await)
        .await;
    let listed = client.service.list_all_tools().await.unwrap();
    let info = listed
        .iter()
        .find(|tool| tool.name == "server_info")
        .unwrap();
    let hints = info.annotations.as_ref().unwrap();
    assert_eq!(hints.read_only_hint, Some(true));
    assert_eq!(info.input_schema["type"], "object");
    let raw = listed
        .iter()
        .find(|tool| tool.name == "api_request")
        .unwrap();
    let hints = raw.annotations.as_ref().unwrap();
    assert_eq!(hints.read_only_hint, Some(false));
    assert_eq!(hints.destructive_hint, Some(true));
    assert!(raw.input_schema["properties"]["path"].is_object());
}

/// A tool that changes something, and an Administrator's, as the listing rules
/// see them: tested on made-up tools, so the rules hold before any real one
/// needs them.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_listing_hides_changes_from_read_only_tokens_and_admin_tools_from_others(pool: PgPool) {
    let state = support::state(pool);
    let kim = user(&state, "kim", false).await;
    let alex = user(&state, "alex", true).await;
    fn tool(effect: Effect, admin: bool) -> Tool {
        Tool {
            name: "made_up",
            title: "Made up",
            description: "",
            schema: tools::schema::<()>,
            effect,
            admin,
            raw_api: false,
            routes: &[],
            run: |_, _| Box::pin(async { Ok(Value::Null) }),
        }
    }
    let caller = |user: &auth::User, read_only: bool| Caller {
        delegated: Delegated {
            user: user.clone(),
            token: personal_tokens::Authenticated {
                id: 1,
                kind: personal_tokens::TokenKind::Personal,
                name: "agent".to_owned(),
                scopes: Scopes {
                    api: false,
                    mcp: true,
                    read_only,
                },
            },
        },
        origin: "http://localhost".to_owned(),
        settings: ON,
    };
    let change = tool(
        Effect::Changes {
            destructive: false,
            idempotent: true,
        },
        false,
    );
    let admins = tool(Effect::Reads, true);

    assert!(Offer::new(&caller(&kim, false)).check(&change).is_ok());
    let refused = Offer::new(&caller(&kim, true)).check(&change).unwrap_err();
    assert_eq!(refused.message, auth::READ_ONLY);

    assert!(Offer::new(&caller(&alex, true)).check(&admins).is_ok());
    let refused = Offer::new(&caller(&kim, false)).check(&admins).unwrap_err();
    assert_eq!(refused.message, auth::ADMIN_ONLY);
}

/// Every REST route a tool says it uses is in the OpenAPI document, so
/// renaming a route fails here rather than in an agent's hands.
#[test]
fn every_route_a_tool_uses_exists() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    for tool in tools::ALL {
        for (method, path) in tool.routes {
            assert!(
                spec["paths"][path][method].is_object(),
                "{}: {method} {path} isn't in the OpenAPI document",
                tool.name
            );
        }
    }
    let mut names: Vec<_> = tools::ALL.iter().map(|tool| tool.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), tools::ALL.len(), "tool names are unique");
}
