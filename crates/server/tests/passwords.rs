//! Signing in with a username and password (ADR 0023): the same answer for
//! every refusal, Temporary passwords, changing one's own, and slowing down
//! guesses.

use crate::support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    AppState,
    admin::{self, Command, UsersCommand},
    auth::{
        self, Auth, Identity,
        address::{ClientAddress, TrustedProxies},
        password_sign_in::{self, Credentials, Passwords},
        session,
    },
    router, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, logs::captured_logs};

const OWN: &str = "a password of my own";
const WRONG: &str = "not the right one";

/// A server with password sign-in on. Requests of one app share its count
/// of wrong tries.
fn app(pool: &PgPool) -> Router {
    router(AppState {
        auth: Arc::new(auth_with_passwords()),
        ..support::state(pool.clone())
    })
}

fn auth_with_passwords() -> Auth {
    Auth {
        passwords: Some(Passwords::default()),
        ..Auth::default()
    }
}

/// Add a User on the command line, and return their Temporary password.
async fn add(pool: &PgPool, username: &str, admin: bool) -> String {
    let printed = users_command(
        pool,
        UsersCommand::Add {
            username: username.to_owned(),
            name: None,
            email: None,
            admin,
        },
    )
    .await
    .unwrap();
    temporary(&printed)
}

async fn users_command(pool: &PgPool, command: UsersCommand) -> anyhow::Result<String> {
    let mut out = Vec::new();
    admin::execute(pool, Command::Users(command), &mut out).await?;
    Ok(String::from_utf8(out).unwrap())
}

/// The Temporary password a command printed.
fn temporary(printed: &str) -> String {
    let (_, rest) = printed.split_once("Password: ").expect(printed);
    rest.lines().next().unwrap().to_owned()
}

/// Add a User who has chosen [`OWN`], and return a browser they are signed
/// in with.
async fn signed_up(pool: &PgPool, app: &Router, username: &str) -> Browser {
    let temporary = add(pool, username, false).await;
    let mut browser = Browser::new(app.clone());
    let response = sign_in_choosing(&mut browser, username, &temporary, OWN).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    browser
}

async fn sign_in(browser: &mut Browser, username: &str, password: &str) -> Response {
    let body = json!({"username": username, "password": password});
    browser.post("/api/auth/password", Some(body)).await
}

async fn sign_in_choosing(
    browser: &mut Browser,
    username: &str,
    password: &str,
    new: &str,
) -> Response {
    let body = json!({"username": username, "password": password, "new_password": new});
    browser.post("/api/auth/password", Some(body)).await
}

async fn change(browser: &mut Browser, current: &str, new: &str) -> Response {
    let body = json!({"current_password": current, "new_password": new});
    browser.put("/api/me/password", body).await
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
    assert!(response.headers.get(header::SET_COOKIE).is_none());
}

async fn sessions(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Someone from the provider, without a password.
async fn from_the_provider(pool: &PgPool, name: &str) -> i64 {
    let identity = Identity {
        issuer: "https://idp.example.test".to_owned(),
        subject: name.to_owned(),
        name: name.to_owned(),
        email: Some(format!("{name}@example.test")),
    };
    auth::sign_in(pool, &identity).await.unwrap().id
}

/// From `users add` to the API, an API token and the Mac app.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn someone_added_chooses_a_password_and_can_use_everything(pool: PgPool) {
    let app = app(&pool);
    let temporary = add(&pool, "Kim", true).await;
    let mut browser = Browser::new(app.clone());

    // The Temporary password alone starts no session.
    let needed = sign_in(&mut browser, "kim", &temporary).await;
    assert_error(&needed, StatusCode::FORBIDDEN, "new_password_needed");
    assert_eq!(sessions(&pool).await, 0);
    // Nor with one that is too short, or itself again.
    for bad in ["too short", temporary.as_str()] {
        let refused = sign_in_choosing(&mut browser, "kim", &temporary, bad).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    }

    let signed_in = sign_in_choosing(&mut browser, " KIM ", &temporary, OWN).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{:?}", signed_in.body);
    assert_eq!(signed_in.body["username"], "Kim");
    let cookie = signed_in.set_cookie(session::COOKIE).unwrap();
    assert_eq!(cookie.http_only(), Some(true));
    assert_eq!(cookie.secure(), Some(true));
    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["name"], "Kim");
    assert_eq!(me.body["username"], "Kim");
    assert_eq!(me.body["is_admin"], true);

    // The Temporary one is gone, and theirs works.
    let mut other = Browser::new(app.clone());
    let gone = sign_in(&mut other, "kim", &temporary).await;
    assert_error(&gone, StatusCode::FORBIDDEN, "wrong_password");
    let again = sign_in(&mut other, "kim", OWN).await;
    assert_eq!(again.status, StatusCode::OK, "{:?}", again.body);
    // `new_password` isn't a way round the current one when changing it.
    let refused = sign_in_choosing(&mut other, "kim", OWN, "another password").await;
    assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");

    let token = browser
        .post("/api/me/tokens", Some(json!({"name": "script"})))
        .await;
    assert_eq!(token.status, StatusCode::CREATED);
    let mut script = Browser::new(app.clone());
    let me = script
        .get_with_token("/api/me", token.body["token"].as_str().unwrap())
        .await;
    assert_eq!(me.body["username"], "Kim");

    let verifier = "a-verifier-only-the-app-knows-0123456789-0123456789";
    let allowed = browser
        .post(
            "/api/auth/device/allow",
            Some(json!({
                "code_challenge": auth::codes::challenge_of(verifier),
                "redirect_uri": "discurator://signed-in",
                "device": "Studio",
            })),
        )
        .await;
    let redirect = url::Url::parse(allowed.body["redirect_to"].as_str().unwrap()).unwrap();
    let code = redirect.query_pairs().next().unwrap().1.into_owned();
    let device = script
        .post(
            "/api/auth/device/token",
            Some(json!({"code": code, "code_verifier": verifier})),
        )
        .await;
    assert_eq!(device.status, StatusCode::CREATED, "{:?}", device.body);
}

/// Everything about a refusal is the same, whatever the reason.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_refusal_is_the_same(pool: PgPool) {
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    from_the_provider(&pool, "alex").await;
    let expired = add(&pool, "sam", false).await;
    sqlx::query("UPDATE users SET password_expires_at = now() WHERE username = 'sam'")
        .execute(&pool)
        .await
        .unwrap();
    let mut browser = Browser::new(app);
    let mut answers = Vec::new();
    for (username, password) in [
        ("kim", WRONG),
        ("nobody", WRONG),
        ("nobody\0", WRONG),
        ("", ""),
        ("alex", WRONG),
        ("alex@example.test", WRONG),
        ("sam", WRONG),
        ("sam", &expired),
    ] {
        let response = sign_in(&mut browser, username, password).await;
        assert_error(&response, StatusCode::FORBIDDEN, "wrong_password");
        let headers: Vec<_> = response
            .headers
            .iter()
            .map(|(n, v)| (n.clone(), v.clone()))
            .collect();
        answers.push((response.status, headers, response.body));
    }
    // An expired one can't be swapped for one's own either.
    let response = sign_in_choosing(&mut browser, "sam", &expired, OWN).await;
    assert_error(&response, StatusCode::FORBIDDEN, "wrong_password");
    assert!(
        answers.iter().all(|answer| *answer == answers[0]),
        "{answers:#?}"
    );
}

/// A refusal takes as long for a username nobody has as for a wrong
/// password, since a password is hashed for both.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refusal_takes_as_long_when_there_is_no_such_user(pool: PgPool) {
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    from_the_provider(&pool, "alex").await;
    let fastest = |username: &'static str| {
        let app = app.clone();
        async move {
            let mut browser = Browser::new(app);
            let mut fastest = Duration::MAX;
            for _ in 0..4 {
                let began = Instant::now();
                sign_in(&mut browser, username, WRONG).await;
                fastest = fastest.min(began.elapsed());
            }
            fastest
        }
    };
    let wrong = fastest("kim").await;
    // Without the hash it would take a hundredth of the time. Half leaves
    // room for a busy machine.
    for nobody in ["nobody", "alex", "not a username"] {
        let took = fastest(nobody).await;
        assert!(
            took > wrong / 2,
            "{nobody}: {took:?}, a wrong one: {wrong:?}"
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn after_five_wrong_tries_a_username_waits(pool: PgPool) {
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    signed_up(&pool, &app, "alex").await;
    let mut browser = Browser::new(app);
    let mut waits = Vec::new();
    for username in ["kim", "nobody"] {
        for typed in [
            username,
            &username.to_uppercase(),
            username,
            username,
            username,
        ] {
            let wrong = sign_in(&mut browser, typed, WRONG).await;
            assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
        }
        // Even the right one isn't looked at.
        let wait = sign_in(&mut browser, username, OWN).await;
        assert_error(&wait, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
        assert_eq!(wait.headers[header::RETRY_AFTER], "5");
        waits.push(wait.body);
    }
    assert_eq!(waits[0], waits[1]);
    // Nobody else waits.
    assert_eq!(
        sign_in(&mut browser, "alex", OWN).await.status,
        StatusCode::OK
    );
}

/// Tries sent at once count as they begin, so they get no more.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn wrong_tries_at_once_wait_too(pool: PgPool) {
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    let tries = (0..20).map(|_| {
        let mut browser = Browser::new(app.clone());
        async move { sign_in(&mut browser, "kim", WRONG).await.status }
    });
    let answers = futures_util::future::join_all(tries).await;
    let looked_at = answers
        .iter()
        .filter(|status| **status == StatusCode::FORBIDDEN);
    assert_eq!(looked_at.count(), 5, "{answers:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn changing_a_password_ends_the_other_sessions_only(pool: PgPool) {
    let app = app(&pool);
    let mut kim = signed_up(&pool, &app, "kim").await;
    let mut elsewhere = Browser::new(app.clone());
    sign_in(&mut elsewhere, "kim", OWN).await;
    let mut alex = signed_up(&pool, &app, "alex").await;
    let token = kim
        .post("/api/me/tokens", Some(json!({"name": "script"})))
        .await
        .body["token"]
        .as_str()
        .unwrap()
        .to_owned();
    // Allowed elsewhere, and not finished yet.
    let verifier = "a-verifier-only-the-app-knows-0123456789-0123456789";
    let allowed = elsewhere
        .post(
            "/api/auth/device/allow",
            Some(json!({
                "code_challenge": auth::codes::challenge_of(verifier),
                "redirect_uri": "discurator://signed-in",
                "device": "Studio",
            })),
        )
        .await;
    let redirect = url::Url::parse(allowed.body["redirect_to"].as_str().unwrap()).unwrap();
    let code = redirect.query_pairs().next().unwrap().1.into_owned();

    let new = "another password of my own";
    let wrong = change(&mut kim, WRONG, new).await;
    assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    for bad in ["too short", OWN] {
        let refused = change(&mut kim, OWN, bad).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    }
    assert_eq!(elsewhere.get("/api/me").await.status, StatusCode::OK);
    let mut script = Browser::new(app.clone());
    let refused = script
        .send(
            Request::put("/api/me/password")
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json"),
            Body::from(json!({"current_password": OWN, "new_password": new}).to_string()),
        )
        .await;
    assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");

    let changed = change(&mut kim, OWN, new).await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{:?}", changed.body);
    assert_eq!(kim.get("/api/me").await.status, StatusCode::OK);
    assert_eq!(
        elsewhere.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(alex.get("/api/me").await.status, StatusCode::OK);
    let tokens = script.get_with_token("/api/me", &token).await;
    assert_eq!(tokens.status, StatusCode::OK);
    let device = script
        .post(
            "/api/auth/device/token",
            Some(json!({"code": code, "code_verifier": verifier})),
        )
        .await;
    assert_error(&device, StatusCode::BAD_REQUEST, "bad_request");

    let old = sign_in(&mut elsewhere, "kim", OWN).await;
    assert_error(&old, StatusCode::FORBIDDEN, "wrong_password");
    assert_eq!(
        sign_in(&mut elsewhere, "kim", new).await.status,
        StatusCode::OK
    );
}

/// A session can't be used to guess the password either.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn wrong_tries_at_changing_it_count_too(pool: PgPool) {
    let app = app(&pool);
    let mut kim = signed_up(&pool, &app, "kim").await;
    for _ in 0..5 {
        let wrong = change(&mut kim, WRONG, "another password of my own").await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
    let wait = change(&mut kim, OWN, "another password of my own").await;
    assert_error(&wait, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
    let wait = sign_in(&mut Browser::new(app), "kim", OWN).await;
    assert_error(&wait, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
}

/// A sign-in that checked the old password while it was being changed starts
/// no session. The User's row is held, so that the sign-in has checked the
/// password and waits for the row when the change is made.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_sign_in_that_races_a_change_starts_no_session(pool: PgPool) {
    let app = app(&pool);
    let kim = signed_up(&pool, &app, "kim").await;
    drop(kim);
    let mut tx = pool.begin().await.unwrap();
    sqlx::query(
        "UPDATE users SET password_hash = 'changed', password_set_at = clock_timestamp() \
         WHERE username = 'kim'",
    )
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query("DELETE FROM sessions")
        .execute(&mut *tx)
        .await
        .unwrap();
    let mut browser = Browser::new(app);
    let racing = tokio::spawn(async move { sign_in(&mut browser, "kim", OWN).await });
    // Until it waits for the row.
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if waiting > 0 {
            break;
        }
        tokio::task::yield_now().await;
    }
    tx.commit().await.unwrap();
    let refused = racing.await.unwrap();
    assert_error(&refused, StatusCode::FORBIDDEN, "wrong_password");
    assert_eq!(sessions(&pool).await, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_reset_password_ends_every_session(pool: PgPool) {
    let app = app(&pool);
    let mut kim = signed_up(&pool, &app, "kim").await;
    let printed = users_command(
        &pool,
        UsersCommand::ResetPassword {
            user: "KIM".to_owned(),
            username: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kim.get("/api/me").await.status, StatusCode::UNAUTHORIZED);
    let old = sign_in(&mut kim, "kim", OWN).await;
    assert_error(&old, StatusCode::FORBIDDEN, "wrong_password");
    let new = "another password of my own";
    let chosen = sign_in_choosing(&mut kim, "kim", &temporary(&printed), new).await;
    assert_eq!(chosen.status, StatusCode::OK, "{:?}", chosen.body);
}

/// The way in when the provider is down.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn someone_from_the_provider_can_be_given_a_password(pool: PgPool) {
    let app = app(&pool);
    let id = from_the_provider(&pool, "alex").await;
    add(&pool, "kim", false).await;
    let token = session::create(&pool, id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut alex = Browser::new(app.clone());
    alex.cookies.insert(session::COOKIE.to_owned(), token);
    assert_eq!(alex.get("/api/me").await.body["username"], Value::Null);
    let nothing = change(&mut alex, WRONG, OWN).await;
    assert_error(&nothing, StatusCode::CONFLICT, "conflict");

    let reset = |username: Option<&str>| {
        users_command(
            &pool,
            UsersCommand::ResetPassword {
                user: "alex@example.test".to_owned(),
                username: username.map(str::to_owned),
            },
        )
    };
    let error = reset(None).await.unwrap_err().to_string();
    assert!(error.contains("--username"), "{error}");
    let error = reset(Some("Kim")).await.unwrap_err().to_string();
    assert!(error.contains("already has the username"), "{error}");
    let temporary = temporary(&reset(Some("alex")).await.unwrap());
    // They had no password, so nothing about their sessions changes.
    assert_eq!(alex.get("/api/me").await.status, StatusCode::OK);

    let mut other = Browser::new(app);
    let signed_in = sign_in_choosing(&mut other, "alex", &temporary, OWN).await;
    assert_eq!(signed_in.body["id"], id, "{:?}", signed_in.body);
    // And the provider still finds the same User.
    assert_eq!(from_the_provider(&pool, "alex").await, id);
    let error = reset(Some("other")).await.unwrap_err().to_string();
    assert!(error.contains("already have the username"), "{error}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_lists_how_each_can_sign_in(pool: PgPool) {
    let app = app(&pool);
    from_the_provider(&pool, "alex").await;
    signed_up(&pool, &app, "kim").await;
    add(&pool, "sam", true).await;
    let listed = users_command(&pool, UsersCommand::List).await.unwrap();
    let lines: Vec<&str> = listed.lines().collect();
    assert!(
        lines[0].contains("USERNAME") && lines[0].contains("SIGN-IN"),
        "{listed}"
    );
    assert!(lines[1].contains("identity provider"), "{listed}");
    assert!(lines[2].contains("  password  "), "{listed}");
    assert!(lines[3].contains("Temporary password"), "{listed}");
    assert!(lines[3].contains("command line"), "{listed}");
    assert!(lines[3].ends_with("never"), "{listed}");

    for (username, name, email) in [
        ("sam", None, None),
        ("SAM", None, None),
        ("42", None, None),
        ("s@m", None, None),
        ("new", Some(" "), None),
        ("new", None, Some("not an address")),
    ] {
        let add = UsersCommand::Add {
            username: username.to_owned(),
            name: name.map(str::to_owned),
            email: email.map(str::to_owned),
            admin: false,
        };
        assert!(
            users_command(&pool, add).await.is_err(),
            "{username} {name:?} {email:?}"
        );
    }
}

/// Only the right parameters' hashes stay as they are.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_outdated_hash_is_replaced_at_sign_in(pool: PgPool) {
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    let hash = || async {
        sqlx::query_scalar::<_, String>("SELECT password_hash FROM users")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let current = hash().await;
    let mut browser = Browser::new(app.clone());
    sign_in(&mut browser, "kim", OWN).await;
    assert_eq!(hash().await, current);

    // The same password with less memory, as an older version might have.
    let outdated = {
        use argon2::{Algorithm, Argon2, Params, PasswordHasher, Version};
        let params = Params::new(1024, 1, 1, None).unwrap();
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password(OWN.as_bytes())
            .unwrap()
            .to_string()
    };
    sqlx::query("UPDATE users SET password_hash = $1")
        .bind(&outdated)
        .execute(&pool)
        .await
        .unwrap();
    let mut kept = Browser::new(app.clone());
    assert_eq!(sign_in(&mut kept, "kim", OWN).await.status, StatusCode::OK);
    let replaced = hash().await;
    assert_ne!(replaced, outdated);
    assert!(replaced.contains("m=19456"), "{replaced}");
    // It is the same password, so nobody is signed out.
    assert_eq!(browser.get("/api/me").await.status, StatusCode::OK);
    assert_eq!(sign_in(&mut kept, "kim", OWN).await.status, StatusCode::OK);
}

/// What anyone sees before signing in, and a server that has passwords off.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_server_without_password_sign_in_refuses_it(pool: PgPool) {
    let mut on = Browser::new(app(&pool));
    assert_eq!(
        on.get("/api/auth/options").await.body,
        json!({"password": true, "identity_provider": null, "plain_http": false, "setup_needed": false})
    );
    let mut kim = signed_up(&pool, &on.app, "kim").await;

    kim.app = support::app(pool.clone(), Auth::default());
    let mut off = Browser::new(kim.app.clone());
    assert_eq!(
        off.get("/api/auth/options").await.body,
        json!({"password": false, "identity_provider": null, "plain_http": false, "setup_needed": false})
    );
    let refused = sign_in(&mut off, "kim", OWN).await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");
    let refused = change(&mut kim, OWN, "another password of my own").await;
    assert_error(&refused, StatusCode::NOT_FOUND, "not_found");
}

/// The setting for plain HTTP covers this cookie as it does the others.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_cookie_is_secure_unless_plain_http_is_allowed(pool: PgPool) {
    signed_up(&pool, &app(&pool), "kim").await;
    for (allow_plain_http, secure) in [(false, true), (true, false)] {
        let mut browser = Browser::new(router(AppState {
            auth: Arc::new(Auth {
                allow_plain_http,
                ..auth_with_passwords()
            }),
            ..support::state(pool.clone())
        }));
        browser.allows_plain_http = allow_plain_http;
        let response = sign_in(&mut browser, "kim", OWN).await;
        assert_eq!(response.status, StatusCode::OK);
        let cookie = response.set_cookie(session::COOKIE).unwrap();
        assert_eq!(cookie.secure().unwrap_or(false), secure);
    }
}

/// The log says where a wrong try came from and whose it was, but never what
/// was typed: not a password, nor a username nobody has.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_log_never_holds_what_was_typed(pool: PgPool) {
    let logs = captured_logs();
    let app = app(&pool);
    let temporary = add(&pool, "kim", false).await;
    let mut browser = Browser::new(app);
    sign_in_choosing(&mut browser, "kim", &temporary, OWN).await;
    let typed = [
        WRONG,
        "typed-in-the-wrong-box",
        "another password of my own",
    ];
    for (username, password) in [("kim", typed[0]), (typed[1], typed[0])] {
        let request = Request::post("/api/auth/password")
            .header(header::CONTENT_TYPE, "application/json")
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [192, 0, 2, 7],
                4711,
            ))));
        let body = json!({"username": username, "password": password}).to_string();
        let wrong = browser.send(request, Body::from(body)).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
    change(&mut browser, OWN, typed[2]).await;
    let logged = logs.text();
    assert!(logged.contains("a wrong password user="), "{logged}");
    assert!(logged.contains("nobody has the username"), "{logged}");
    assert_eq!(logged.matches("address=192.0.2.7").count(), 2, "{logged}");
    for secret in typed.iter().chain([&OWN, &temporary.as_str()]) {
        assert!(!logged.contains(secret), "{secret} is in the log");
    }
    assert!(!logged.contains("$argon2id$"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn admins_count_only_when_they_can_sign_in(pool: PgPool) {
    let count = |passwords: bool, issuer: Option<&'static str>| {
        let pool = pool.clone();
        async move {
            let mut db = pool.acquire().await.unwrap();
            users::admins_who_can_sign_in(&mut db, passwords, issuer)
                .await
                .unwrap()
                .len()
        }
    };
    let issuer = Some("https://idp.example.test");
    assert_eq!(count(true, issuer).await, 0);
    let alex = from_the_provider(&pool, "alex").await;
    users::set_admin(&pool, alex, true).await.unwrap();
    assert_eq!(count(true, None).await, 0);
    assert_eq!(count(false, Some("https://other.example.test")).await, 0);
    assert_eq!(count(false, issuer).await, 1);
    add(&pool, "kim", true).await;
    add(&pool, "sam", false).await;
    assert_eq!(count(true, issuer).await, 2);
    assert_eq!(count(true, None).await, 1);
    sqlx::query("UPDATE users SET password_expires_at = now() WHERE username = 'kim'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(count(true, None).await, 0);
}

/// A dropped request keeps its turn until its hash is done, and the turns
/// run out into a 503 rather than more memory. Here only that many at once
/// all get an answer.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn many_sign_ins_at_once_take_turns(pool: PgPool) {
    let auth = auth_with_passwords();
    let tries = (0..30).map(|n| {
        let (pool, auth) = (&pool, &auth);
        async move {
            password_sign_in::sign_in(
                pool,
                auth,
                None,
                ClientAddress::UNKNOWN,
                Credentials {
                    username: &format!("nobody-{n}"),
                    password: WRONG,
                    code: None,
                    new_password: None,
                },
            )
            .await
            .unwrap_err()
            .to_string()
        }
    });
    let answers = futures_util::future::join_all(tries).await;
    assert!(
        answers.iter().all(|a| a == "wrong username or password"),
        "{answers:?}"
    );
}

/// A server behind the reverse proxies 172.18.0.0/16 and 10.0.0.5.
fn behind_proxies(pool: &PgPool) -> Router {
    router(AppState {
        auth: Arc::new(Auth {
            trusted_proxies: Some(TrustedProxies::parse("172.18.0.0/16, 10.0.0.5").unwrap()),
            ..auth_with_passwords()
        }),
        ..support::state(pool.clone())
    })
}

/// Try a password over a connection from `peer`, with `X-Forwarded-For` if
/// there is one.
async fn sign_in_from(
    browser: &mut Browser,
    (peer, forwarded): (&str, Option<&str>),
    username: &str,
    password: &str,
) -> Response {
    let mut request = Request::post("/api/auth/password")
        .header(header::CONTENT_TYPE, "application/json")
        .extension(ConnectInfo(std::net::SocketAddr::new(
            peer.parse().unwrap(),
            4711,
        )));
    if let Some(forwarded) = forwarded {
        request = request.header("x-forwarded-for", forwarded);
    }
    let body = json!({"username": username, "password": password}).to_string();
    browser.send(request, Body::from(body)).await
}

/// Twenty wrong tries from `from`, each for another username and, with
/// `{n}` in the header, with another made-up address before the real one.
async fn twenty_wrong(browser: &mut Browser, from: (&str, Option<&str>), names: &str) {
    for n in 0..20 {
        let forwarded = from.1.map(|value| value.replace("{n}", &n.to_string()));
        let from = (from.0, forwarded.as_deref());
        let wrong = sign_in_from(browser, from, &format!("{names}-{n}"), WRONG).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn one_address_trying_many_usernames_has_to_wait(pool: PgPool) {
    let logs = captured_logs();
    let app = behind_proxies(&pool);
    let mut kim = signed_up(&pool, &app, "kim").await;
    let mut browser = Browser::new(app.clone());
    // Through two proxies, making up another address each time. No other test
    // has the real one: the log is the whole test binary's (`captured_logs`).
    let guesser = ("172.18.0.1", Some("198.51.100.{n}, 203.0.113.20, 10.0.0.5"));
    twenty_wrong(&mut browser, guesser, "nobody").await;
    let logged = logs.text();
    assert_eq!(
        logged.matches("address=203.0.113.20").count(),
        20,
        "{logged}"
    );
    assert!(!logged.contains("198.51.100"), "{logged}");

    // Now every username waits from there, one that is right too.
    let from = ("10.0.0.5", Some("203.0.113.20"));
    for (username, password) in [("kim", OWN), ("nobody-else", WRONG)] {
        let waits = sign_in_from(&mut browser, from, username, password).await;
        assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
        assert!(waits.headers.contains_key(header::RETRY_AFTER));
    }
    // Everyone else signs in as before, the proxy's own neighbour included.
    for from in [
        ("172.18.0.1", Some("203.0.113.8")),
        ("203.0.113.9", Some("203.0.113.20")),
        ("172.18.0.1", None),
    ] {
        let mut other = Browser::new(app.clone());
        let right = sign_in_from(&mut other, from, "kim", OWN).await;
        assert_eq!(right.status, StatusCode::OK, "{from:?} {:?}", right.body);
    }
    let changed = change(&mut kim, OWN, "another of my own").await;
    assert_eq!(changed.status, StatusCode::NO_CONTENT, "{:?}", changed.body);
}

/// Someone with a User of their own can't clear their address's count with
/// it, and people who share an address don't use up its tries by signing in.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_right_password_neither_clears_nor_adds_to_an_addresss_count(pool: PgPool) {
    let app = behind_proxies(&pool);
    signed_up(&pool, &app, "kim").await;
    let mut browser = Browser::new(app.clone());
    let home = ("172.18.0.1", Some("203.0.113.7"));
    for n in 0..20 {
        for _ in 0..2 {
            let right = sign_in_from(&mut browser, home, "kim", OWN).await;
            assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
        }
        let wrong = sign_in_from(&mut browser, home, &format!("nobody-{n}"), WRONG).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
    let waits = sign_in_from(&mut browser, home, "kim", OWN).await;
    assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
}

/// A username that has to wait takes none of the address's tries.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn waiting_for_a_username_isnt_a_wrong_try_from_the_address(pool: PgPool) {
    let app = behind_proxies(&pool);
    signed_up(&pool, &app, "kim").await;
    let mut browser = Browser::new(app.clone());
    let home = ("172.18.0.1", Some("203.0.113.7"));
    for _ in 0..5 {
        let wrong = sign_in_from(&mut browser, home, "sam", WRONG).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
    for _ in 0..30 {
        let waits = sign_in_from(&mut browser, home, "sam", WRONG).await;
        assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
    }
    let right = sign_in_from(&mut browser, home, "kim", OWN).await;
    assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
}

/// Without the setting, the header is nobody's word, and addresses aren't
/// counted: they may all be one proxy's.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_trusted_proxies_only_usernames_count(pool: PgPool) {
    let logs = captured_logs();
    let app = app(&pool);
    signed_up(&pool, &app, "kim").await;
    let mut browser = Browser::new(app.clone());
    // Neither is another test's: the log is the whole test binary's
    // (`captured_logs`).
    let from = ("172.18.0.30", Some("203.0.113.30"));
    twenty_wrong(&mut browser, from, "nobody").await;
    twenty_wrong(&mut browser, from, "nobody-else").await;
    let right = sign_in_from(&mut browser, from, "kim", OWN).await;
    assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
    let logged = logs.text();
    assert!(!logged.contains("203.0.113.30"), "{logged}");
    // Each of them, and the sign-in.
    assert_eq!(
        logged.matches("address=172.18.0.30").count(),
        41,
        "{logged}"
    );
}
