//! Making a new server's first User with its Setup code (ADR 0023).

use crate::support;

use std::{sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, password_sign_in::Passwords, session},
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, logs::captured_logs};

const PASSWORD: &str = "a password of my own";
const WRONG: &str = "0000-0000-0000-0000";

/// A server with password sign-in on that has just started, and the Setup
/// code it logged, if it made one.
async fn started(pool: &PgPool) -> (Router, Option<String>) {
    let passwords = Passwords::default();
    let code = passwords.setup.open(pool).await.unwrap();
    let app = router(AppState {
        auth: Arc::new(Auth {
            passwords: Some(passwords),
            ..Auth::default()
        }),
        ..support::state(pool.clone())
    });
    (app, code.map(|code| code.expose().to_owned()))
}

async fn set_up(browser: &mut Browser, code: &str, username: &str) -> Response {
    let body = json!({
        "setup_code": code,
        "username": username,
        "name": "Kim Example",
        "password": PASSWORD,
    });
    browser.post("/api/auth/setup", Some(body)).await
}

async fn setup_needed(app: &Router) -> Value {
    let options = Browser::new(app.clone()).get("/api/auth/options").await;
    assert_eq!(options.status, StatusCode::OK);
    options.body["setup_needed"].clone()
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
    assert!(response.set_cookie(session::COOKIE).is_none());
}

async fn users(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_first_user_is_an_admin_and_signed_in(pool: PgPool) {
    let logs = captured_logs();
    let (app, code) = started(&pool).await;
    let code = code.unwrap();
    assert_eq!(setup_needed(&app).await, true);

    let mut browser = Browser::new(app.clone());
    let response = set_up(&mut browser, &code.to_uppercase().replace('-', " "), "Kim").await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    assert_eq!(response.body["username"], "Kim");
    assert_eq!(response.body["name"], "Kim Example");
    assert_eq!(response.body["is_admin"], true);
    let me = browser.get("/api/me").await;
    assert_eq!(me.body["id"], response.body["id"]);
    assert_eq!(setup_needed(&app).await, false);

    // The code is used up, and so is any other.
    for code in [code.as_str(), WRONG] {
        let again = set_up(&mut Browser::new(app.clone()), code, "sam").await;
        assert_error(&again, StatusCode::CONFLICT, "conflict");
    }
    assert_eq!(users(&pool).await, 1);

    // The password is theirs, not a Temporary one.
    let body = json!({"username": "kim", "password": PASSWORD});
    let signed_in = Browser::new(app)
        .post("/api/auth/password", Some(body))
        .await;
    assert_eq!(signed_in.status, StatusCode::OK, "{:?}", signed_in.body);

    let text = logs.text();
    assert!(text.contains("the server is set up"), "{text}");
    assert!(!text.contains(PASSWORD), "{text}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_wrong_code_waits_as_a_wrong_password_does(pool: PgPool) {
    let logs = captured_logs();
    let (app, code) = started(&pool).await;
    let code = code.unwrap();
    let mut browser = Browser::new(app);
    // What can't be a User is said first, and isn't a try.
    let body = json!({"setup_code": code, "username": "kim", "name": "Kim", "password": "short"});
    let short = browser.post("/api/auth/setup", Some(body)).await;
    assert_error(&short, StatusCode::BAD_REQUEST, "bad_request");
    let unnameable = set_up(&mut browser, &code, "not a username").await;
    assert_error(&unnameable, StatusCode::BAD_REQUEST, "bad_request");

    for _ in 0..5 {
        let wrong = set_up(&mut browser, WRONG, "kim").await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_setup_code");
    }
    // Now even the right one isn't looked at.
    let wait = set_up(&mut browser, &code, "kim").await;
    assert_error(&wait, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
    let seconds: u64 = wait.headers["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=5).contains(&seconds), "{seconds}");
    assert_eq!(users(&pool).await, 0);
    tokio::time::sleep(Duration::from_secs(seconds)).await;
    let right = set_up(&mut browser, &code, "kim").await;
    assert_eq!(right.status, StatusCode::CREATED, "{:?}", right.body);

    let text = logs.text();
    assert_eq!(text.matches("a wrong Setup code").count(), 5, "{text}");
    assert!(!text.contains(WRONG) && !text.contains(&code), "{text}");
}

/// Of many requests at once with the right code, one makes a User.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_one_of_many_at_once_is_first(pool: PgPool) {
    let (app, code) = started(&pool).await;
    let code = code.unwrap();
    let tries = (0..5).map(|i| {
        let (mut browser, code) = (Browser::new(app.clone()), code.clone());
        async move { set_up(&mut browser, &code, &format!("kim{i}")).await }
    });
    let responses = futures_util::future::join_all(tries).await;
    let made = responses
        .iter()
        .filter(|response| response.status == StatusCode::CREATED)
        .count();
    assert_eq!(made, 1);
    for response in &responses {
        if response.status != StatusCode::CREATED {
            assert_error(response, StatusCode::CONFLICT, "conflict");
        }
    }
    assert_eq!(users(&pool).await, 1);
}

/// Someone signing in through the provider, or added on the command line, at
/// the same moment is first, though their User isn't committed yet when the
/// code is checked.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_user_made_another_way_meanwhile_is_first(pool: PgPool) {
    let (app, code) = started(&pool).await;
    let mut other = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO users (issuer, subject, name) VALUES ('i', 's', 'Sam')")
        .execute(&mut *other)
        .await
        .unwrap();
    let request =
        tokio::spawn(async move { set_up(&mut Browser::new(app), &code.unwrap(), "kim").await });
    // Until it waits for the other's table.
    loop {
        let waiting: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT FROM pg_locks WHERE NOT granted
             AND relation = 'users'::regclass
             AND database = (SELECT oid FROM pg_database WHERE datname = current_database()))",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting {
            break;
        }
        assert!(!request.is_finished());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    other.commit().await.unwrap();
    assert_error(&request.await.unwrap(), StatusCode::CONFLICT, "conflict");
    assert_eq!(users(&pool).await, 1);
}

/// A server that isn't new makes no code, and takes none.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_server_with_users_has_no_code(pool: PgPool) {
    let (running, code) = started(&pool).await;
    let identity = Identity {
        issuer: "https://idp.example.test".to_owned(),
        subject: "sam".to_owned(),
        name: "Sam".to_owned(),
        email: None,
    };
    auth::sign_in(&pool, &identity).await.unwrap();
    // One that was running when its first User came another way.
    assert_eq!(setup_needed(&running).await, false);
    let late = set_up(&mut Browser::new(running.clone()), &code.unwrap(), "kim").await;
    assert_error(&late, StatusCode::CONFLICT, "conflict");

    // One that starts with Users.
    let (app, code) = started(&pool).await;
    assert!(code.is_none());
    assert_eq!(setup_needed(&app).await, false);
    let refused = set_up(&mut Browser::new(app), WRONG, "kim").await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");

    // Closed for good: not even with the Users gone again does an old code
    // work.
    sqlx::query("DELETE FROM users")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(setup_needed(&running).await, false);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_server_without_password_sign_in_is_not_set_up(pool: PgPool) {
    let app = support::app(pool.clone(), Auth::default());
    assert_eq!(setup_needed(&app).await, false);
    let refused = set_up(&mut Browser::new(app), WRONG, "kim").await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(users(&pool).await, 0);
}
