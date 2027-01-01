//! What only an Administrator may do (#193): manage Agents, Drives and Media
//! libraries, and start jobs and file operations by hand. Everyone else
//! signed in still sees all of it, edits the catalogue and rips.

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    auth::{self, ADMIN_ONLY, Auth, Identity, session},
    openapi_json, personal_tokens, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

/// Every route that takes an Administrator, as its OpenAPI document names it.
const ADMIN_ROUTES: [(&str, &str); 61] = [
    ("post", "/api/agents"),
    ("patch", "/api/agents/{id}"),
    ("delete", "/api/agents/{id}"),
    ("post", "/api/agents/{id}/token"),
    ("patch", "/api/drives/{id}"),
    ("post", "/api/drive-offsets/fetch"),
    ("post", "/api/drives/{id}/detect"),
    ("post", "/api/media-libraries"),
    ("put", "/api/media-libraries/{id}"),
    ("delete", "/api/media-libraries/{id}"),
    ("get", "/api/media-libraries/{id}/deletion"),
    ("post", "/api/media-libraries/{id}/trash/empty"),
    ("post", "/api/media-libraries/{id}/resume"),
    ("post", "/api/media-libraries/{id}/try-again"),
    ("get", "/api/media-libraries/{id}/follow-dry-run"),
    ("post", "/api/media-libraries/{id}/follow-dry-run"),
    ("delete", "/api/media-libraries/{id}/follow-dry-run"),
    ("post", "/api/media-libraries/{id}/follow-dry-run/confirm"),
    ("get", "/api/media-libraries/{id}/follow-dry-run/files"),
    ("get", "/api/media-libraries/{id}/follow-dry-run/holdings"),
    ("post", "/api/media-libraries/{id}/restores"),
    ("post", "/api/media-libraries/{id}/stop-following"),
    ("post", "/api/media-libraries/{id}/forget"),
    ("post", "/api/jobs"),
    ("post", "/api/jobs/{id}/execute"),
    ("post", "/api/jobs/{id}/cancel"),
    ("post", "/api/jobs/{id}/retry"),
    ("delete", "/api/holdings/{id}"),
    ("post", "/api/holdings/{id}/fix-tags"),
    ("post", "/api/holdings/{id}/rename"),
    ("post", "/api/holdings/{id}/verify"),
    ("post", "/api/holdings/{id}/replay-gain"),
    ("put", "/api/settings"),
    ("get", "/api/media-libraries/{id}/scans"),
    ("post", "/api/media-libraries/{id}/scans"),
    ("get", "/api/scans/{id}"),
    ("get", "/api/scans/{id}/changes"),
    ("get", "/api/media-libraries/{id}/bulk-jobs"),
    ("post", "/api/media-libraries/{id}/bulk-jobs"),
    ("get", "/api/bulk-jobs"),
    ("get", "/api/bulk-jobs/{id}"),
    ("get", "/api/bulk-jobs/{id}/items"),
    ("get", "/api/bulk-jobs/{id}/items/{position}"),
    ("post", "/api/bulk-jobs/{id}/execute"),
    ("post", "/api/bulk-jobs/{id}/cancel"),
    ("get", "/api/transfers"),
    ("get", "/api/transfers/{id}"),
    ("post", "/api/transfers/{id}/retry"),
    ("post", "/api/transfers/{id}/cancel"),
    ("get", "/api/media-libraries/{id}/found-albums"),
    ("post", "/api/media-libraries/{id}/found-albums/confirm"),
    ("post", "/api/media-libraries/{id}/found-albums/choose"),
    ("post", "/api/media-libraries/{id}/found-albums/match"),
    ("get", "/api/found-albums/{id}"),
    ("put", "/api/found-albums/{id}/choice"),
    ("post", "/api/found-albums/{id}/confirm"),
    ("post", "/api/found-albums/{id}/ignore"),
    ("post", "/api/found-albums/{id}/unignore"),
    ("post", "/api/found-albums/{id}/match"),
    ("post", "/api/holdings/{id}/check-rips"),
    ("get", "/api/identity-provider/groups"),
];

/// Every route that takes an Administrator at a browser (`auth::AdminSession`,
/// ADR 0023): what decides who sees what, which no token may change.
const ADMIN_SESSION_ROUTES: [(&str, &str); 12] = [
    ("post", "/api/user-groups"),
    ("patch", "/api/user-groups/{id}"),
    ("delete", "/api/user-groups/{id}"),
    ("put", "/api/user-groups/{id}/members/{user_id}"),
    ("delete", "/api/user-groups/{id}/members/{user_id}"),
    ("get", "/api/users/managed"),
    ("post", "/api/users"),
    ("get", "/api/users/{id}"),
    ("patch", "/api/users/{id}"),
    ("post", "/api/users/{id}/password"),
    ("delete", "/api/users/{id}/two-factor"),
    // Last: `only_an_admin_gets_past_the_admin_routes` does it to Kim.
    ("delete", "/api/users/{id}"),
];

/// What every route in [`ADMIN_ROUTES`] and [`ADMIN_SESSION_ROUTES`] says
/// about its 403.
const NOT_AN_ADMIN: &str = "The User isn't an Administrator.";

/// A browser signed in as `subject`, made an Administrator if `admin`.
async fn signed_in(pool: &PgPool, subject: &str, admin: bool) -> Browser {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: subject.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    if admin {
        users::set_admin(pool, user.id, true).await.unwrap();
    }
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

/// `method path` with `{id}` and `{user_id}` as 1 and an empty JSON object
/// as the body.
async fn send(browser: &mut Browser, method: &str, path: &str) -> Response {
    let uri = path.replace("{id}", "1").replace("{user_id}", "1");
    let request = Request::builder()
        .method(method.to_uppercase().as_str())
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/json");
    browser.send(request, Body::from("{}")).await
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_admin_gets_past_the_admin_routes(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim", false).await;
    let mut alex = signed_in(&pool, "alex", true).await;
    let mut nobody = Browser::new(support::app(pool.clone(), Auth::default()));
    for (method, path) in ADMIN_ROUTES.into_iter().chain(ADMIN_SESSION_ROUTES) {
        let refused = send(&mut kim, method, path).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {path}");
        assert_eq!(refused.body["code"], "forbidden", "{method} {path}");
        assert_eq!(refused.body["message"], ADMIN_ONLY, "{method} {path}");

        let admitted = send(&mut alex, method, path).await;
        assert_ne!(
            admitted.status,
            StatusCode::FORBIDDEN,
            "{method} {path}: {:?}",
            admitted.body
        );

        let anonymous = send(&mut nobody, method, path).await;
        assert_eq!(
            anonymous.status,
            StatusCode::UNAUTHORIZED,
            "{method} {path}"
        );
    }
}

/// Not even an Administrator's token gets past the routes that take a browser:
/// not a personal API token, nor the Mac app's Device token.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admins_token_is_refused_where_a_browser_is_needed(pool: PgPool) {
    let mut alex = signed_in(&pool, "alex", true).await;
    let made = alex
        .post(
            "/api/me/tokens",
            Some(json!({"name": "script", "mcp": true})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let personal = made.body["token"].as_str().unwrap().to_owned();
    let user_id = alex.get("/api/me").await.body["id"].as_i64().unwrap();
    let (_, device) = personal_tokens::create_device(&pool, user_id, "Alex's Mac")
        .await
        .unwrap();
    let mut nobody = Browser::new(support::app(pool.clone(), Auth::default()));
    for token in [personal, device.into_string()] {
        for (method, path) in ADMIN_SESSION_ROUTES {
            let request = Request::builder()
                .method(method.to_uppercase().as_str())
                .uri(path.replace("{id}", "1").replace("{user_id}", "1"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json");
            let refused = nobody.send(request, Body::from("{}")).await;
            assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {path}");
            let message = refused.body["message"].as_str().unwrap();
            assert!(message.contains("sign in to the web app"), "{message}");
        }
    }
}

/// Seeing, cataloguing and ripping need no Administrator.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn everyone_else_still_sees_catalogues_and_rips(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim", false).await;
    for (method, path) in [
        ("get", "/api/agents"),
        ("get", "/api/agents/{id}/drives"),
        ("get", "/api/media-libraries"),
        ("get", "/api/media-libraries/{id}/trash"),
        ("post", "/api/media-libraries/preview"),
        ("get", "/api/jobs"),
        ("get", "/api/jobs/{id}/log"),
        ("get", "/api/holdings/{id}"),
        ("put", "/api/releases/{id}"),
        ("post", "/api/rips/{id}/finish"),
        ("post", "/api/rips/{id}/discard"),
        ("delete", "/api/rips/{id}"),
    ] {
        let response = send(&mut kim, method, path).await;
        assert_ne!(
            response.status,
            StatusCode::FORBIDDEN,
            "{method} {path}: {:?}",
            response.body
        );
    }
}

/// The document says which routes need an Administrator, and says it the same
/// way for each, so a client (and this list) can't drift from the server.
#[test]
fn the_admin_routes_document_their_403() {
    let spec: Value = serde_json::from_str(&openapi_json()).unwrap();
    let mut documented = Vec::new();
    for (path, item) in spec["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let forbidden = &operation["responses"]["403"]["description"];
            if forbidden.as_str().is_some_and(|d| d.contains(NOT_AN_ADMIN)) {
                documented.push((method.clone(), path.clone()));
            }
        }
    }
    documented.sort();
    for (method, path) in ADMIN_SESSION_ROUTES {
        assert_eq!(
            spec["paths"][path][method]["security"],
            json!([{"session": []}]),
            "{method} {path} takes no token"
        );
    }
    let mut expected: Vec<_> = ADMIN_ROUTES
        .iter()
        .chain(&ADMIN_SESSION_ROUTES)
        .map(|(method, path)| (method.to_string(), path.to_string()))
        .collect();
    expected.sort();
    assert_eq!(documented, expected);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn everyone_can_see_who_the_admins_are(pool: PgPool) {
    let mut kim = signed_in(&pool, "kim", false).await;
    signed_in(&pool, "sam", true).await;
    signed_in(&pool, "alex", true).await;

    let admins = kim.get("/api/admins").await;
    assert_eq!(admins.status, StatusCode::OK, "{:?}", admins.body);
    let names: Vec<&str> = admins
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|admin| admin["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["alex", "sam"]);
    assert_eq!(
        admins.body[0].as_object().unwrap().len(),
        3,
        "id, name and username only"
    );

    let mut nobody = Browser::new(support::app(pool.clone(), Auth::default()));
    assert_eq!(
        nobody.get("/api/admins").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// The dev sign-in can make an Administrator, so local work and the smoke test
/// reach the Administrator's screens.
#[cfg(debug_assertions)]
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_dev_sign_in_can_make_an_admin(pool: PgPool) {
    let app = || {
        support::app(
            pool.clone(),
            Auth {
                dev_sign_in: true,
                ..Auth::default()
            },
        )
    };
    let mut browser = Browser::new(app());
    let login = |body: Value| async move {
        let mut browser = Browser::new(app());
        let response = browser.post("/api/auth/dev-login", Some(body)).await;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
        response.body["is_admin"].clone()
    };
    assert_eq!(login(json!({"subject": "alex"})).await, false);
    assert_eq!(
        login(json!({"subject": "alex", "is_admin": true})).await,
        true
    );
    // Left out, it stays as it was.
    assert_eq!(login(json!({"subject": "alex"})).await, true);
    assert_eq!(
        login(json!({"subject": "alex", "is_admin": false})).await,
        false
    );

    let response = browser
        .post(
            "/api/auth/dev-login",
            Some(json!({"subject": "alex", "is_admin": true})),
        )
        .await;
    assert_eq!(response.body["is_admin"], true);
    assert_eq!(browser.get("/api/me").await.body["is_admin"], true);
}
