//! Connecting a User's Discogs account through OAuth (#86), against a fake
//! Discogs: the three legs, a bad verifier and a refusal, linking a
//! Collection through the connection, importing and pushing with it,
//! disconnecting, and a server without the app.

use crate::support;

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
};
use discurator_server::{
    AppState,
    auth::{self, Identity, session},
    discogs::Discogs,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{ACCESS_TOKEN, FakeDiscogs, REQUEST_TOKEN, TOKEN, USERNAME, VERIFIER},
};

/// The Wall = ザ・ウォール (JP 2000), two CDs.
const THE_WALL: i64 = 7789130;

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

async fn sign_in(pool: &PgPool, app: &Router, name: &str) -> Browser {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: name.to_lowercase(),
            name: name.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let session = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app.clone());
    browser.cookies.insert(session::COOKIE.to_owned(), session);
    browser
}

/// A server with the fake's Discogs app (or without, `app: false`) and a
/// secret key.
async fn setup(pool: &PgPool, app: bool) -> (FakeDiscogs, AppState, Router) {
    let fake = FakeDiscogs::start().await;
    let settings = if app {
        fake.settings_with_app()
    } else {
        fake.settings()
    };
    let state = support::state_with_discogs(
        pool.clone(),
        Discogs::new(settings),
        Some(SecretKey::generate()),
    );
    let router = discurator_server::router(state.clone());
    (fake, state, router)
}

/// `POST /api/me/discogs/connect`, as a browser on `discurator.test`.
async fn connect(browser: &mut Browser) -> Response {
    browser
        .send(
            Request::post("/api/me/discogs/connect").header("host", "discurator.test"),
            Body::empty(),
        )
        .await
}

/// Where the callback sent the browser.
async fn callback(browser: &mut Browser, query: &str) -> String {
    let response = browser
        .get_raw(&format!("/api/me/discogs/callback?{query}"), &[])
        .await;
    assert_eq!(response.status, StatusCode::SEE_OTHER);
    response.headers["location"].to_str().unwrap().to_owned()
}

/// Connect `browser`'s User to `example-user` through the three legs.
async fn connected(browser: &mut Browser) {
    let started = connect(browser).await;
    assert_status(&started, StatusCode::OK);
    let back = callback(
        browser,
        &format!("oauth_token={REQUEST_TOKEN}&oauth_verifier={VERIFIER}"),
    )
    .await;
    assert_eq!(back, "/settings/discogs?discogs=connected");
}

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_status(&response, StatusCode::CREATED);
    response.body["id"].as_i64().unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_user_connects_their_discogs_account_through_oauth(pool: PgPool) {
    let (fake, _, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let state = kim.get("/api/me/discogs").await;
    assert_status(&state, StatusCode::OK);
    assert_eq!(state.body, json!({"connection": null, "available": true}));

    // The first leg: a request token, and Discogs' page to send the browser to.
    let started = connect(&mut kim).await;
    assert_status(&started, StatusCode::OK);
    assert_eq!(
        started.body["authorize_url"],
        format!("{}/oauth/authorize?oauth_token={REQUEST_TOKEN}", fake.url)
    );
    assert_eq!(
        fake.oauth_callback().as_deref(),
        Some("http://discurator.test/api/me/discogs/callback")
    );
    // The secret is kept sealed, never in the clear.
    let kept: Vec<u8> = sqlx::query_scalar("SELECT secret FROM discogs_oauth_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&kept).contains("test-request-secret"));

    // Discogs sends the browser back with the verifier: the last leg.
    let back = callback(
        &mut kim,
        &format!("oauth_token={REQUEST_TOKEN}&oauth_verifier={VERIFIER}"),
    )
    .await;
    assert_eq!(back, "/settings/discogs?discogs=connected");
    let state = kim.get("/api/me/discogs").await.body;
    assert_eq!(state["connection"]["username"], USERNAME);
    assert_eq!(state["connection"]["collections"], json!([]));
    // The request token is used up.
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM discogs_oauth_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    // The access token and secret are sealed.
    let (token, secret): (Vec<u8>, Vec<u8>) =
        sqlx::query_as("SELECT token, token_secret FROM discogs_connections")
            .fetch_one(&pool)
            .await
            .unwrap();
    for sealed in [&token, &secret] {
        let text = String::from_utf8_lossy(sealed);
        assert!(!text.contains("test-access"), "{text}");
    }
    // Discogs was asked whose it is, signed with the new token.
    let identity = fake
        .requests()
        .into_iter()
        .rfind(|request| request.path == "/oauth/identity")
        .unwrap();
    assert!(identity.oauth);
    assert_eq!(identity.token.as_deref(), Some(ACCESS_TOKEN));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_provider_the_callback_is_on_the_browsers_origin(pool: PgPool) {
    // As behind Vite's dev proxy, which sends the API's own host.
    let (fake, _, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let started = kim
        .send(
            Request::post("/api/me/discogs/connect")
                .header("host", "127.0.0.1:8080")
                .header("origin", "http://localhost:5173"),
            Body::empty(),
        )
        .await;
    assert_status(&started, StatusCode::OK);
    assert_eq!(
        fake.oauth_callback().as_deref(),
        Some("http://localhost:5173/api/me/discogs/callback")
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refusal_or_a_bad_verifier_connects_nothing(pool: PgPool) {
    let (_, _, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;

    // A wrong verifier.
    assert_status(&connect(&mut kim).await, StatusCode::OK);
    let back = callback(
        &mut kim,
        &format!("oauth_token={REQUEST_TOKEN}&oauth_verifier=wrong"),
    )
    .await;
    assert!(
        back.starts_with("/settings/discogs?discogs=failed&message="),
        "{back}"
    );
    assert_eq!(
        kim.get("/api/me/discogs").await.body["connection"],
        Value::Null
    );

    // Someone else's request token: Sam can't finish Kim's.
    assert_status(&connect(&mut kim).await, StatusCode::OK);
    let back = callback(
        &mut sam,
        &format!("oauth_token={REQUEST_TOKEN}&oauth_verifier={VERIFIER}"),
    )
    .await;
    assert!(
        back.starts_with("/settings/discogs?discogs=failed"),
        "{back}"
    );
    assert_eq!(
        sam.get("/api/me/discogs").await.body["connection"],
        Value::Null
    );

    // Kim says no on Discogs.
    let back = callback(&mut kim, &format!("denied={REQUEST_TOKEN}")).await;
    assert_eq!(back, "/settings/discogs?discogs=denied");
    assert_eq!(
        kim.get("/api/me/discogs").await.body["connection"],
        Value::Null
    );
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM discogs_oauth_requests")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_collection_linked_through_the_connection_imports_and_pushes_with_it(pool: PgPool) {
    let (fake, _, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = collection(&mut kim, "Kim's CDs").await;

    // Linking through a connection needs one.
    let refused = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"connection": true}),
        )
        .await;
    assert_status(&refused, StatusCode::CONFLICT);
    let both = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"connection": true, "token": TOKEN}),
        )
        .await;
    assert_status(&both, StatusCode::BAD_REQUEST);

    connected(&mut kim).await;
    support::give_username(&pool, "Kim", "kim").await;
    let linked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"connection": true}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    assert_eq!(linked.body["username"], USERNAME);
    assert_eq!(linked.body["via"], "connection");
    assert_eq!(linked.body["connection_user"]["name"], "Kim");
    assert_eq!(linked.body["connection_user"]["username"], "kim");
    let state = kim.get("/api/me/discogs").await.body;
    assert_eq!(
        state["connection"]["collections"],
        json!([{"id": kims, "name": "Kim's CDs"}])
    );

    // An import reads the account with it.
    fake.set_collection(
        USERNAME,
        vec![json!({
            "id": THE_WALL,
            "instance_id": 101,
            "folder_id": 1,
            "rating": 0,
            "date_added": "2021-03-04T05:06:07-08:00",
            "basic_information": {
                "id": THE_WALL, "title": "Example", "year": 2000, "thumb": "",
                "artists": [{"name": "Example Artist", "anv": "", "join": "", "id": 1}],
                "labels": [], "formats": [{"name": "CD", "qty": "2", "descriptions": []}],
            },
            "notes": [{"field_id": 3, "value": "Old notes."}],
        })],
    );
    let started = kim
        .post(&format!("/api/collections/{kims}/discogs/import"), None)
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    for _ in 0..500 {
        let import = kim
            .get(&format!("/api/collections/{kims}/discogs/import"))
            .await;
        if import.body["state"] != "running" {
            assert_eq!(import.body["state"], "finished", "{:?}", import.body);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let accept = kim
        .post(
            &format!("/api/collections/{kims}/suggested-copies/accept"),
            Some(json!({"suggestions": "all"})),
        )
        .await;
    assert_status(&accept, StatusCode::ACCEPTED);
    let mut copy = Value::Null;
    for _ in 0..500 {
        let run = kim
            .get(&format!("/api/collections/{kims}/suggested-copies/accept"))
            .await;
        if run.body["state"] != "running" {
            let results = kim
                .get(&format!(
                    "/api/collections/{kims}/suggested-copies/accept/results?outcome=accepted"
                ))
                .await;
            let id = results.body["results"][0]["copy_id"].as_i64().unwrap();
            copy = kim.get(&format!("/api/copies/{id}")).await.body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(copy["discogs_instance_id"], 101);

    // Saving the Copy pushes it, signed with the connection.
    let id = copy["id"].as_i64().unwrap();
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            json!({
                "collection_id": kims,
                "notes": "Cracked tray.",
                "discogs_folder_id": copy["discogs_folder_id"],
                "discs": copy["discs"].as_array().unwrap().iter().map(|disc| json!({
                    "medium_id": disc["medium_id"], "media_condition": disc["media_condition"],
                })).collect::<Vec<_>>(),
            }),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    let mut writes = Vec::new();
    for _ in 0..500 {
        writes = fake.writes();
        if !writes.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!writes.is_empty(), "nothing was pushed");
    // Every request the link made went through the connection.
    for request in fake
        .requests()
        .iter()
        .filter(|r| r.path.starts_with("/users/"))
    {
        assert!(request.oauth, "{} wasn't signed with OAuth", request.path);
        assert_eq!(request.token.as_deref(), Some(ACCESS_TOKEN));
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn disconnecting_leaves_its_collections_to_be_linked_again(pool: PgPool) {
    let (_, _, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let kims = collection(&mut kim, "Kim's CDs").await;
    connected(&mut kim).await;
    let linked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"connection": true}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);

    // Sam, who may change Kim's Collection, refreshes it with Kim's
    // connection: the link signs, whoever asks.
    let refreshed = sam
        .post(&format!("/api/collections/{kims}/discogs/refresh"), None)
        .await;
    assert_status(&refreshed, StatusCode::OK);

    let gone = kim.delete("/api/me/discogs").await;
    assert_status(&gone, StatusCode::OK);
    assert_eq!(
        gone.body["collections"],
        json!([{"id": kims, "name": "Kim's CDs"}])
    );
    assert_eq!(
        kim.get("/api/me/discogs").await.body["connection"],
        Value::Null
    );
    let link = kim.get(&format!("/api/collections/{kims}/discogs")).await;
    assert_eq!(link.body["account"]["via"], "connection_gone");
    assert_eq!(link.body["account"]["connection_user"], Value::Null);
    let refused = kim
        .post(&format!("/api/collections/{kims}/discogs/refresh"), None)
        .await;
    assert_status(&refused, StatusCode::CONFLICT);
    let message = refused.body["message"].as_str().unwrap();
    assert!(message.contains("link the Collection again"), "{message}");

    // Linking it again with a token works as ever.
    let relinked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&relinked, StatusCode::OK);
    assert_eq!(relinked.body["via"], "token");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_the_app_only_tokens_link(pool: PgPool) {
    let (_, _, app) = setup(&pool, false).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let state = kim.get("/api/me/discogs").await;
    assert_eq!(state.body, json!({"connection": null, "available": false}));
    let refused = connect(&mut kim).await;
    assert_status(&refused, StatusCode::CONFLICT);
    let message = refused.body["message"].as_str().unwrap();
    assert!(
        message.contains("DISCURATOR_DISCOGS_CONSUMER_KEY"),
        "{message}"
    );
    let kims = collection(&mut kim, "Kim's CDs").await;
    let linked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    assert_eq!(linked.body["via"], "token");
    assert_eq!(linked.body["connection_user"], Value::Null);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn with_pushing_off_a_connection_still_writes_nothing(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let settings = discurator_server::discogs::Settings {
        push: false,
        ..fake.settings_with_app()
    };
    let state = support::state_with_discogs(
        pool.clone(),
        Discogs::new(settings),
        Some(SecretKey::generate()),
    );
    let app = discurator_server::router(state);
    let mut kim = sign_in(&pool, &app, "Kim").await;
    // Connecting writes to no collection, so it works with pushing off.
    connected(&mut kim).await;
    let kims = collection(&mut kim, "Kim's CDs").await;
    let linked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"connection": true}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    let release = kim
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": THE_WALL.to_string()})),
        )
        .await;
    assert_status(&release, StatusCode::CREATED);
    let copy = kim
        .post(
            "/api/copies",
            Some(json!({"release_id": release.body["release"]["id"], "collection_id": kims})),
        )
        .await;
    assert_status(&copy, StatusCode::CREATED);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());
    let now = kim
        .post(
            &format!("/api/copies/{}/discogs-push", copy.body["id"]),
            None,
        )
        .await;
    assert_status(&now, StatusCode::CONFLICT);
    assert!(fake.writes().is_empty());
}

/// Not a test: a fake Discogs with the tests' app for a dev server, on
/// `FAKE_DISCOGS_PORT` (8082 by default), until stopped. It prints the
/// settings to start the server with. Its authorize page says yes at once.
///
/// ```bash
/// FAKE_DISCOGS_PORT=8082 cargo test -p discurator-server --test integration discogs_oauth::fake_discogs_for_a_dev_server -- --ignored --exact --nocapture
/// ```
#[tokio::test]
#[ignore = "runs a fake Discogs for a dev server until stopped"]
async fn fake_discogs_for_a_dev_server() {
    let port = std::env::var("FAKE_DISCOGS_PORT")
        .ok()
        .and_then(|port| port.parse().ok())
        .unwrap_or(8082);
    let fake = FakeDiscogs::start_on(port).await;
    println!("DISCURATOR_DISCOGS_URL={}", fake.url);
    println!(
        "DISCURATOR_DISCOGS_AUTHORIZE_URL={}/oauth/authorize",
        fake.url
    );
    println!(
        "DISCURATOR_DISCOGS_CONSUMER_KEY={}",
        support::fake_discogs::CONSUMER_KEY
    );
    println!(
        "DISCURATOR_DISCOGS_CONSUMER_SECRET={}",
        support::fake_discogs::CONSUMER_SECRET
    );
    println!("and a secret key: DISCURATOR_SECRET_KEY=$(openssl rand -base64 32)");
    std::future::pending::<()>().await;
}
