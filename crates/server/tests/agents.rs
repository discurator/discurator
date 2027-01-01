//! The Agent registry (`/api/agents`) and Agent tokens (`/api/agent/self`).

use crate::support;

use axum::http::{StatusCode, header};
use discurator_server::auth::{self, Auth, Identity, session};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

/// A browser with a signed-in User's session.
async fn signed_in(pool: &PgPool) -> Browser {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "Kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    // Administrator, so the Administrator-only routes are reached too.
    discurator_server::users::set_admin(pool, user.id, true)
        .await
        .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

/// Something with no session, like an Agent.
fn anonymous(pool: &PgPool) -> Browser {
    Browser::new(support::app(pool.clone(), Auth::default()))
}

/// Register an Agent named `name` that can rip, and return the response's
/// body: `{agent, token}`.
async fn register(browser: &mut Browser, name: &str) -> Value {
    let response = browser
        .post("/api/agents", Some(json!({"name": name, "can_rip": true})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

fn token(body: &Value) -> &str {
    body["token"].as_str().unwrap()
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn agents_can_be_registered_listed_changed_and_deleted(pool: PgPool) {
    let mut browser = signed_in(&pool).await;

    let created = register(&mut browser, "  kitchen-mac ").await;
    let agent = &created["agent"];
    let id = agent["id"].as_i64().unwrap();
    assert_eq!(agent["name"], "kitchen-mac");
    assert_eq!(agent["can_rip"], true);
    assert_eq!(agent["can_host_media_libraries"], false);
    assert_eq!(agent["enabled"], true);
    assert_eq!(agent["last_seen_at"], Value::Null);
    let library = browser
        .post(
            "/api/agents",
            Some(json!({"name": "attic-nas", "can_host_media_libraries": true})),
        )
        .await;
    assert_eq!(library.status, StatusCode::CREATED);

    let list = browser.get("/api/agents").await;
    assert_eq!(list.status, StatusCode::OK);
    let names: Vec<_> = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|a| &a["name"])
        .collect();
    assert_eq!(names, ["attic-nas", "kitchen-mac"]);
    assert!(list.body[1].get("token").is_none());

    let changed = browser
        .patch(
            &format!("/api/agents/{id}"),
            json!({"name": "study-mac", "can_host_media_libraries": true}),
        )
        .await;
    assert_eq!(changed.status, StatusCode::OK, "{:?}", changed.body);
    assert_eq!(changed.body["name"], "study-mac");
    assert_eq!(changed.body["can_rip"], true);
    assert_eq!(changed.body["can_host_media_libraries"], true);
    assert_eq!(
        browser.get(&format!("/api/agents/{id}")).await.body,
        changed.body
    );

    let deleted = browser.delete(&format!("/api/agents/{id}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_error(
        &browser.get(&format!("/api/agents/{id}")).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    assert_error(
        &browser.delete(&format!("/api/agents/{id}")).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    assert_eq!(
        browser
            .get("/api/agents")
            .await
            .body
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // A deleted Agent's token stops working with it.
    let refused = anonymous(&pool)
        .get_with_token("/api/agent/self", token(&created))
        .await;
    assert_error(&refused, StatusCode::UNAUTHORIZED, "unauthenticated");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn names_are_unique_ignoring_case_and_must_not_be_empty(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    register(&mut browser, "kitchen-mac").await;
    let other = register(&mut browser, "attic-nas").await;

    let taken = browser
        .post("/api/agents", Some(json!({"name": "Kitchen-Mac"})))
        .await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    let renamed = browser
        .patch(
            &format!("/api/agents/{}", other["agent"]["id"]),
            json!({"name": "KITCHEN-MAC"}),
        )
        .await;
    assert_error(&renamed, StatusCode::CONFLICT, "conflict");

    let empty = browser
        .post("/api/agents", Some(json!({"name": "  "})))
        .await;
    assert_error(&empty, StatusCode::BAD_REQUEST, "bad_request");
    let unknown_field = browser
        .post("/api/agents", Some(json!({"name": "x", "can_fly": true})))
        .await;
    assert_error(&unknown_field, StatusCode::BAD_REQUEST, "bad_request");
    let not_json = browser.post("/api/agents", None).await;
    assert_error(&not_json, StatusCode::BAD_REQUEST, "bad_request");
    assert_error(
        &browser.get("/api/agents/abc").await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_token_is_shown_only_once_and_stored_hashed(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let created = register(&mut browser, "kitchen-mac").await;
    let token = token(&created);
    assert!(token.starts_with("dsa_"), "{token}");
    assert_eq!(token.len(), 4 + 43);

    let id = created["agent"]["id"].as_i64().unwrap();
    for response in [
        browser.get("/api/agents").await,
        browser.get(&format!("/api/agents/{id}")).await,
        browser
            .patch(&format!("/api/agents/{id}"), json!({"can_rip": false}))
            .await,
    ] {
        assert!(
            !response.body.to_string().contains(token),
            "{:?}",
            response.body
        );
    }
    let stored: Vec<u8> = sqlx::query_scalar("SELECT token_hash FROM agents")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored.len(), 32);
    assert!(!stored.windows(token.len()).any(|w| w == token.as_bytes()));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_token_authenticates_the_agent(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let created = register(&mut browser, "kitchen-mac").await;

    let mut agent = anonymous(&pool);
    let me = agent
        .get_with_token("/api/agent/self", token(&created))
        .await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["id"], created["agent"]["id"]);
    assert_eq!(me.body["name"], "kitchen-mac");
    assert!(me.body["last_seen_at"].is_string());
    // Last seen is recorded.
    let listed = browser.get(&format!("/api/agents/{}", me.body["id"])).await;
    assert_eq!(listed.body["last_seen_at"], me.body["last_seen_at"]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn requests_without_a_valid_token_are_refused(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let created = register(&mut browser, "kitchen-mac").await;
    let mut agent = anonymous(&pool);

    let none = agent.get("/api/agent/self").await;
    assert_error(&none, StatusCode::UNAUTHORIZED, "unauthenticated");
    assert_eq!(none.headers[header::WWW_AUTHENTICATE], "Bearer");
    let mut wrong = token(&created).to_owned();
    wrong.replace_range(10..11, if &wrong[10..11] == "A" { "B" } else { "A" });
    for bad in [wrong.as_str(), "dsa_short", "not-a-token"] {
        let refused = agent.get_with_token("/api/agent/self", bad).await;
        assert_error(&refused, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    // A User's session doesn't make anyone an Agent.
    assert_error(
        &browser.get("/api/agent/self").await,
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_regenerated_token_invalidates_the_old_one(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let created = register(&mut browser, "kitchen-mac").await;
    let id = created["agent"]["id"].as_i64().unwrap();
    let old = token(&created);

    let regenerated = browser.post(&format!("/api/agents/{id}/token"), None).await;
    assert_eq!(regenerated.status, StatusCode::OK, "{:?}", regenerated.body);
    let new = token(&regenerated.body);
    assert_ne!(new, old);
    assert_eq!(regenerated.body["agent"]["id"], id);

    let mut agent = anonymous(&pool);
    let refused = agent.get_with_token("/api/agent/self", old).await;
    assert_error(&refused, StatusCode::UNAUTHORIZED, "unauthenticated");
    let accepted = agent.get_with_token("/api/agent/self", new).await;
    assert_eq!(accepted.status, StatusCode::OK);

    let missing = browser.post("/api/agents/999999/token", None).await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disabled_agents_token_is_refused_until_it_is_enabled(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let created = register(&mut browser, "kitchen-mac").await;
    let id = created["agent"]["id"].as_i64().unwrap();
    let mut agent = anonymous(&pool);

    let disabled = browser
        .patch(&format!("/api/agents/{id}"), json!({"enabled": false}))
        .await;
    assert_eq!(disabled.body["enabled"], false);
    let refused = agent
        .get_with_token("/api/agent/self", token(&created))
        .await;
    assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");
    // A refused request isn't a sighting.
    let shown = browser.get(&format!("/api/agents/{id}")).await;
    assert_eq!(shown.body["last_seen_at"], Value::Null);

    browser
        .patch(&format!("/api/agents/{id}"), json!({"enabled": true}))
        .await;
    let accepted = agent
        .get_with_token("/api/agent/self", token(&created))
        .await;
    assert_eq!(accepted.status, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn managing_agents_needs_a_signed_in_user(pool: PgPool) {
    let mut user = signed_in(&pool).await;
    let created = register(&mut user, "kitchen-mac").await;
    let id = created["agent"]["id"].as_i64().unwrap();
    let token = token(&created);

    let mut anonymous = anonymous(&pool);
    let responses = [
        anonymous.get("/api/agents").await,
        anonymous
            .post("/api/agents", Some(json!({"name": "x"})))
            .await,
        anonymous.get(&format!("/api/agents/{id}")).await,
        anonymous
            .patch(&format!("/api/agents/{id}"), json!({"enabled": false}))
            .await,
        anonymous.delete(&format!("/api/agents/{id}")).await,
        anonymous
            .post(&format!("/api/agents/{id}/token"), None)
            .await,
        // An Agent's token doesn't sign anyone in either.
        anonymous.get_with_token("/api/agents", token).await,
    ];
    for response in responses {
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    // Nothing changed.
    let agent = user.get(&format!("/api/agents/{id}")).await;
    assert_eq!(agent.body["enabled"], true);
    assert_eq!(
        user.get("/api/agents").await.body.as_array().unwrap().len(),
        1
    );
}
