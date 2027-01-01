//! Signing in the Mac app (`/api/auth/device/…`, ADR 0013): a code with
//! PKCE, exchanged for a Device token.

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::auth::{self, Auth, Identity, User, codes, session};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};
use tower::ServiceExt;
use url::Url;

const VERIFIER: &str = "a-verifier-only-the-app-knows.with~all_the-allowed-characters-0123";
const REDIRECT: &str = "discurator://signed-in";

async fn kim(pool: &PgPool) -> User {
    auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "Kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap()
}

/// A browser with `user`'s session.
async fn browser(pool: &PgPool, user: &User) -> Browser {
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = anonymous(pool);
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
}

/// A client with no cookies, like the app.
fn anonymous(pool: &PgPool) -> Browser {
    Browser::new(support::app(pool.clone(), Auth::default()))
}

fn sign_in(device: &str, verifier: &str) -> Value {
    json!({
        "code_challenge": codes::challenge_of(verifier),
        "redirect_uri": REDIRECT,
        "device": device,
        "state": "the app's state",
    })
}

/// Allow a sign-in for `device` in `browser`, and return the code the
/// redirect carries.
async fn allow(browser: &mut Browser, device: &str, verifier: &str) -> String {
    let response = browser
        .post("/api/auth/device/allow", Some(sign_in(device, verifier)))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let redirect = Url::parse(response.body["redirect_to"].as_str().unwrap()).unwrap();
    assert_eq!(redirect.scheme(), "discurator");
    let query: Vec<(String, String)> = redirect.query_pairs().into_owned().collect();
    assert_eq!(query[1], ("state".to_owned(), "the app's state".to_owned()));
    assert_eq!(query[0].0, "code");
    assert!(query[0].1.starts_with("dsc_"), "{query:?}");
    query[0].1.clone()
}

async fn exchange(pool: &PgPool, code: &str, verifier: &str) -> Response {
    anonymous(pool)
        .post(
            "/api/auth/device/token",
            Some(json!({"code": code, "code_verifier": verifier})),
        )
        .await
}

fn assert_refused(response: &Response) {
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        response.body
    );
    assert_eq!(response.body["code"], "bad_request");
    assert_eq!(response.body["message"], codes::INVALID_GRANT);
}

/// `method uri` with `Authorization: Bearer <token>` and an optional JSON
/// body.
async fn with_token(
    pool: &PgPool,
    method: &str,
    uri: &str,
    token: &str,
    json: Option<Value>,
) -> Response {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::AUTHORIZATION, format!("Bearer {token}"));
    let mut client = anonymous(pool);
    match json {
        Some(json) => {
            let request = request.header(header::CONTENT_TYPE, "application/json");
            client.send(request, Body::from(json.to_string())).await
        }
        None => client.send(request, Body::empty()).await,
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_start_sends_the_browser_to_the_consent_page(pool: PgPool) {
    let challenge = codes::challenge_of(VERIFIER);
    let mut app = anonymous(&pool);
    let response = app
        .get(&format!(
            "/api/auth/device/start?code_challenge={challenge}&code_challenge_method=S256\
             &redirect_uri=discurator%3A%2F%2Fsigned-in&device=%20Studio%20&state=s%201"
        ))
        .await;
    assert_eq!(
        response.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        response.body
    );
    assert_eq!(
        response.location(),
        format!(
            "/device-sign-in?code_challenge={challenge}\
             &redirect_uri=discurator%3A%2F%2Fsigned-in&device=Studio&state=s+1"
        )
    );

    for query in [
        // Another scheme's redirect.
        format!(
            "code_challenge={challenge}&redirect_uri=https%3A%2F%2Fevil.example%2F&device=Studio"
        ),
        // The plain method.
        format!(
            "code_challenge={challenge}&code_challenge_method=plain&redirect_uri={REDIRECT}\
             &device=Studio"
        ),
        // No device.
        format!("code_challenge={challenge}&redirect_uri={REDIRECT}&device=%20"),
        // Not a challenge.
        format!("code_challenge=short&redirect_uri={REDIRECT}&device=Studio"),
    ] {
        let response = app.get(&format!("/api/auth/device/start?{query}")).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(response.body["code"], "bad_request", "{query}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_device_token_acts_as_its_user_until_revoked(pool: PgPool) {
    let kim = kim(&pool).await;
    let mut browser = browser(&pool, &kim).await;
    let code = allow(&mut browser, "Studio", VERIFIER).await;

    let exchanged = exchange(&pool, &code, VERIFIER).await;
    assert_eq!(
        exchanged.status,
        StatusCode::CREATED,
        "{:?}",
        exchanged.body
    );
    let token = exchanged.body["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("dsd_"), "{token}");
    let device_token = &exchanged.body["device_token"];
    let id = device_token["id"].as_i64().unwrap();
    assert_eq!(device_token["kind"], "device");
    assert_eq!(device_token["name"], "Mac app on Studio");
    assert_eq!(
        (
            &device_token["api"],
            &device_token["mcp"],
            &device_token["read_only"]
        ),
        (&json!(true), &json!(false), &json!(false))
    );

    // It is Kim on the REST API, and opens the event stream.
    let me = with_token(&pool, "GET", "/api/me", &token, None).await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    assert_eq!(me.body["id"], kim.id);
    let events = anonymous(&pool)
        .app
        .oneshot(
            Request::get("/api/events")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(events.status(), StatusCode::OK);
    assert_eq!(events.headers()[header::CONTENT_TYPE], "text/event-stream");
    drop(events);

    // What it changes is "via the Mac app", named as its token.
    let location = with_token(
        &pool,
        "POST",
        "/api/locations",
        &token,
        Some(json!({"name": "Shelf"})),
    )
    .await;
    assert_eq!(location.status, StatusCode::CREATED, "{:?}", location.body);
    let sets = browser.get("/api/change-sets").await;
    assert_eq!(sets.status, StatusCode::OK, "{:?}", sets.body);
    let set = &sets.body["change_sets"][0];
    assert_eq!(set["via"], "device", "{set:?}");
    assert_eq!(set["token"]["name"], "Mac app on Studio", "{set:?}");

    // It is listed with Kim's tokens, as a Device token.
    let personal = browser
        .post("/api/me/tokens", Some(json!({"name": "Mac app on Studio"})))
        .await;
    assert_eq!(personal.status, StatusCode::CREATED, "{:?}", personal.body);
    let tokens = browser.get("/api/me/tokens").await;
    let kinds: Vec<(&str, &str)> = tokens
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|token| {
            (
                token["kind"].as_str().unwrap(),
                token["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("personal", "Mac app on Studio"),
            ("device", "Mac app on Studio")
        ]
    );

    // It can't make tokens, nor allow another sign-in.
    let made = with_token(
        &pool,
        "POST",
        "/api/me/tokens",
        &token,
        Some(json!({"name": "wider"})),
    )
    .await;
    assert_eq!(made.status, StatusCode::FORBIDDEN, "{:?}", made.body);
    let allowed = with_token(
        &pool,
        "POST",
        "/api/auth/device/allow",
        &token,
        Some(sign_in("Elsewhere", VERIFIER)),
    )
    .await;
    assert_eq!(allowed.status, StatusCode::FORBIDDEN, "{:?}", allowed.body);

    // Signing out revokes it with the token itself, which ends it at once.
    let revoked = with_token(
        &pool,
        "DELETE",
        &format!("/api/me/tokens/{id}"),
        &token,
        None,
    )
    .await;
    assert_eq!(revoked.status, StatusCode::NO_CONTENT, "{:?}", revoked.body);
    let me = with_token(&pool, "GET", "/api/me", &token, None).await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED, "{:?}", me.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_code_works_once_in_time_with_its_verifier(pool: PgPool) {
    let kim = kim(&pool).await;
    let mut browser = browser(&pool, &kim).await;

    // Reused.
    let code = allow(&mut browser, "Studio", VERIFIER).await;
    assert_eq!(
        exchange(&pool, &code, VERIFIER).await.status,
        StatusCode::CREATED
    );
    assert_refused(&exchange(&pool, &code, VERIFIER).await);

    // A wrong verifier spends the code too.
    let code = allow(&mut browser, "Studio", VERIFIER).await;
    let other = VERIFIER.replace('a', "b");
    assert_refused(&exchange(&pool, &code, &other).await);
    assert_refused(&exchange(&pool, &code, VERIFIER).await);

    // Expired.
    let code = allow(&mut browser, "Studio", VERIFIER).await;
    sqlx::query("UPDATE authorization_codes SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_refused(&exchange(&pool, &code, VERIFIER).await);

    // Unknown, and not a code at all.
    let unknown = codes::CODE.generate().token.into_string();
    assert_refused(&exchange(&pool, &unknown, VERIFIER).await);
    assert_refused(&exchange(&pool, "nonsense", VERIFIER).await);

    // Nothing is left behind: spent codes are deleted, expired ones at the
    // next issue.
    allow(&mut browser, "Studio", VERIFIER).await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM authorization_codes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn allowing_takes_a_signed_in_browser(pool: PgPool) {
    let response = anonymous(&pool)
        .post("/api/auth/device/allow", Some(sign_in("Studio", VERIFIER)))
        .await;
    assert_eq!(
        response.status,
        StatusCode::UNAUTHORIZED,
        "{:?}",
        response.body
    );

    let kim = kim(&pool).await;
    let mut browser = browser(&pool, &kim).await;
    let mut bad = sign_in("Studio", VERIFIER);
    bad["redirect_uri"] = json!("https://evil.example/");
    let response = browser.post("/api/auth/device/allow", Some(bad)).await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        response.body
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn signing_in_again_replaces_the_macs_token(pool: PgPool) {
    let kim = kim(&pool).await;
    let mut browser = browser(&pool, &kim).await;
    let mut tokens = Vec::new();
    for device in ["Studio", "studio", "Tower"] {
        let code = allow(&mut browser, device, VERIFIER).await;
        let exchanged = exchange(&pool, &code, VERIFIER).await;
        assert_eq!(
            exchanged.status,
            StatusCode::CREATED,
            "{:?}",
            exchanged.body
        );
        tokens.push(exchanged.body["token"].as_str().unwrap().to_owned());
    }
    let mut statuses = Vec::new();
    for token in &tokens {
        statuses.push(
            with_token(&pool, "GET", "/api/me", token, None)
                .await
                .status,
        );
    }
    assert_eq!(
        statuses,
        [StatusCode::UNAUTHORIZED, StatusCode::OK, StatusCode::OK]
    );
    let listed = browser.get("/api/me/tokens").await;
    let names: Vec<&str> = listed
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|token| token["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Mac app on studio", "Mac app on Tower"]);
}
