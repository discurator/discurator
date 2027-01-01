//! Two-factor (#1333, ADR 0023): setting it up with an authenticator app,
//! signing in with its codes, turning it off, and an Administrator's reset.

use crate::support;

use std::sync::Arc;

use axum::{
    Router,
    http::{StatusCode, header},
};
use chrono::Utc;
use discurator_server::{
    AppState,
    admin::{self, Command, UsersCommand},
    auth::{Auth, Identity, password_sign_in::Passwords, totp},
    router,
    secret_key::SecretKey,
    users::{self, NewUser},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, logs::captured_logs};

const OWN: &str = "a password of my own";
const WRONG: &str = "not the right one";

fn app(pool: &PgPool, key: Option<&SecretKey>) -> Router {
    router(AppState {
        auth: Arc::new(Auth {
            passwords: Some(Passwords::default()),
            dev_sign_in: true,
            ..Auth::default()
        }),
        secret_key: key.cloned(),
        ..support::state(pool.clone())
    })
}

/// Sign in with what `with` holds besides the username and password.
async fn sign_in_with(
    browser: &mut Browser,
    username: &str,
    password: &str,
    with: Value,
) -> Response {
    let mut body = json!({"username": username, "password": password});
    let more = with.as_object().unwrap().clone();
    body.as_object_mut().unwrap().extend(more);
    browser.post("/api/auth/password", Some(body)).await
}

/// A new User who has chosen [`OWN`], and a browser they are signed in with.
async fn signed_up(pool: &PgPool, app: &Router, username: &str, admin: bool) -> (i64, Browser) {
    let new = NewUser::check(username, username, None).unwrap();
    let (id, temporary) = users::add(pool, &new, admin).await.unwrap();
    let mut browser = Browser::new(app.clone());
    let choosing = json!({"new_password": OWN});
    let response = sign_in_with(&mut browser, username, temporary.expose(), choosing).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    (id, browser)
}

async fn sign_in(browser: &mut Browser, username: &str, code: Option<&str>) -> Response {
    sign_in_with(browser, username, OWN, json!({"code": code})).await
}

/// Someone's authenticator app.
struct App {
    secret: Vec<u8>,
}

impl App {
    /// From the secret as the API shows it.
    fn with(secret: &str) -> Self {
        let mut bits = 0_u64;
        let mut count = 0;
        let mut bytes = Vec::new();
        for c in secret.bytes() {
            let value = match c {
                b'A'..=b'Z' => c - b'A',
                b'2'..=b'7' => c - b'2' + 26,
                _ => panic!("not base32: {secret}"),
            };
            bits = bits << 5 | u64::from(value);
            count += 5;
            if count >= 8 {
                count -= 8;
                bytes.push((bits >> count & 0xff) as u8);
            }
        }
        assert_eq!(bytes.len(), totp::SECRET_LEN);
        Self { secret: bytes }
    }

    /// The code it shows now, or `later` steps from now.
    fn code(&self, later: i64) -> String {
        totp::shown(&self.secret, totp::step_at(Utc::now().timestamp()) + later)
    }

    /// Six digits it doesn't show around now.
    fn wrong(&self) -> String {
        (0..)
            .map(|n| format!("{n:06}"))
            .find(|code| (-3..=3).all(|later| self.code(later) != *code))
            .unwrap()
    }
}

/// Start setting it up.
async fn start(browser: &mut Browser) -> App {
    let shown = browser
        .post("/api/me/two-factor", Some(json!({"password": OWN})))
        .await;
    assert_eq!(shown.status, StatusCode::OK, "{:?}", shown.body);
    App::with(shown.body["secret"].as_str().unwrap())
}

async fn confirm(browser: &mut Browser, code: &str) -> Response {
    browser
        .post("/api/me/two-factor/confirm", Some(json!({"code": code})))
        .await
}

/// Turn it on, and forget which code did, so that a test needn't wait for
/// the next.
async fn turned_on(pool: &PgPool, browser: &mut Browser) -> App {
    let phone = start(browser).await;
    let on = confirm(browser, &phone.code(0)).await;
    assert_eq!(on.status, StatusCode::NO_CONTENT, "{:?}", on.body);
    forget_used(pool).await;
    phone
}

async fn forget_used(pool: &PgPool) {
    sqlx::query("UPDATE users SET two_factor_last_step = 0 WHERE two_factor_secret IS NOT NULL")
        .execute(pool)
        .await
        .unwrap();
}

/// Wait until `count` connections wait for a lock another holds.
async fn blocked(pool: &PgPool, count: i64) {
    loop {
        let waiting: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM pg_stat_activity
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
        .await
        .unwrap();
        if waiting >= count {
            return;
        }
        tokio::task::yield_now().await;
    }
}

async fn me(browser: &mut Browser) -> Value {
    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK, "{:?}", me.body);
    me.body
}

async fn command(pool: &PgPool, command: UsersCommand) -> String {
    let mut out = Vec::new();
    admin::execute(pool, Command::Users(command), &mut out)
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[track_caller]
fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
    assert!(response.headers.get(header::SET_COOKIE).is_none());
}

#[track_caller]
fn assert_conflict(response: &Response, says: &str) {
    assert_error(response, StatusCode::CONFLICT, "conflict");
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(says), "{message}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn setting_it_up_makes_signing_in_take_a_code(pool: PgPool) {
    let key = SecretKey::generate();
    let app = app(&pool, Some(&key));
    let (_, mut kim) = signed_up(&pool, &app, "Kim", false).await;
    let mut elsewhere = Browser::new(app.clone());
    let signed_in = sign_in(&mut elsewhere, "kim", None).await;
    assert_eq!(signed_in.status, StatusCode::OK, "{:?}", signed_in.body);
    let before = me(&mut kim).await;
    assert_eq!(before["two_factor"], false);
    assert_eq!(before["two_factor_available"], true);

    // It takes the password.
    let wrong = json!({"password": WRONG});
    let wrong = kim.post("/api/me/two-factor", Some(wrong)).await;
    assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    let shown = kim
        .post("/api/me/two-factor", Some(json!({"password": OWN})))
        .await;
    let secret = shown.body["secret"].as_str().unwrap();
    assert_eq!(
        shown.body["otpauth_url"],
        format!(
            "otpauth://totp/Discurator:Kim?secret={secret}&issuer=Discurator&algorithm=SHA1\
             &digits=6&period=30"
        )
    );
    let phone = App::with(secret);

    // Nothing has changed until the first code is right.
    assert_eq!(me(&mut kim).await["two_factor"], false);
    let still = sign_in(&mut Browser::new(app.clone()), "kim", None).await;
    assert_eq!(still.status, StatusCode::OK);
    let wrong = confirm(&mut kim, &phone.wrong()).await;
    assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_two_factor_code");
    assert_eq!(me(&mut kim).await["two_factor"], false);
    let first = phone.code(0);
    let on = confirm(&mut kim, &first).await;
    assert_eq!(on.status, StatusCode::NO_CONTENT, "{:?}", on.body);
    assert_eq!(me(&mut kim).await["two_factor"], true);
    // The sessions that began without a code are over.
    assert_eq!(
        elsewhere.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );

    let mut browser = Browser::new(app.clone());
    let needed = sign_in(&mut browser, "kim", None).await;
    assert_error(&needed, StatusCode::FORBIDDEN, "two_factor_code_needed");
    // The one that turned it on is used up.
    let again = sign_in(&mut browser, "kim", Some(&first)).await;
    assert_error(&again, StatusCode::FORBIDDEN, "wrong_password");
    let next = phone.code(1);
    let spaced = format!(" {} {}", &next[..3], &next[3..]);
    let right = sign_in(&mut browser, "kim", Some(&spaced)).await;
    assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
    assert_eq!(me(&mut browser).await["two_factor"], true);
    // And so is that one now, and those before it.
    for used in [&next, &phone.code(0)] {
        let again = sign_in(&mut Browser::new(app.clone()), "kim", Some(used)).await;
        assert_error(&again, StatusCode::FORBIDDEN, "wrong_password");
    }

    // The database has the secret only sealed.
    let sealed: Vec<u8> = sqlx::query_scalar("SELECT two_factor_secret FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!sealed.windows(20).any(|part| part == phone.secret));
}

/// Sent with a code, a wrong password and a wrong code are the same answer,
/// also for someone who doesn't exist or has no two-factor.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn no_answer_tells_a_wrong_code_from_a_wrong_password(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    signed_up(&pool, &app, "sam", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    let (right, wrong) = (phone.code(0), phone.wrong());
    let mut refusals = Vec::new();
    for (username, password, code) in [
        ("kim", OWN, wrong.as_str()),
        ("kim", OWN, "nonsense"),
        ("kim", WRONG, &right),
        ("kim", WRONG, &wrong),
        ("sam", WRONG, &wrong),
        ("nobody", WRONG, &wrong),
    ] {
        let mut browser = Browser::new(app.clone());
        let refused = sign_in_with(&mut browser, username, password, json!({"code": code})).await;
        assert_error(&refused, StatusCode::FORBIDDEN, "wrong_password");
        refusals.push(refused.body);
    }
    assert!(refusals.iter().all(|body| *body == refusals[0]));
    // Without one, only the right password says that a code is needed.
    for (username, password) in [("kim", WRONG), ("sam", WRONG), ("nobody", WRONG)] {
        let mut browser = Browser::new(app.clone());
        let refused = sign_in_with(&mut browser, username, password, json!({})).await;
        assert_eq!(refused.body, refusals[0]);
    }
    // Someone who doesn't have it on isn't asked, whatever they send.
    let sam = sign_in(&mut Browser::new(app.clone()), "sam", Some("123456")).await;
    assert_eq!(sam.status, StatusCode::OK, "{:?}", sam.body);
}

/// Someone who knows the password guesses codes no faster than passwords,
/// and can't clear the count by sending the password alone.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn wrong_codes_wait_like_wrong_passwords(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    let mut guesser = Browser::new(app.clone());
    for _ in 0..5 {
        let wrong = sign_in(&mut guesser, "kim", Some(&phone.wrong())).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
        // The last of these has to wait already.
        let alone = sign_in(&mut guesser, "kim", None).await;
        assert_ne!(alone.status, StatusCode::OK);
    }
    let waits = sign_in(&mut guesser, "kim", Some(&phone.code(0))).await;
    assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
    // Nor by what the session can do: these wait with it.
    let off = json!({"password": OWN});
    let waits = kim.post("/api/me/two-factor/turn-off", Some(off)).await;
    assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn wrong_first_codes_count_too(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = start(&mut kim).await;
    for _ in 0..5 {
        let wrong = confirm(&mut kim, &phone.wrong()).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_two_factor_code");
    }
    let waits = confirm(&mut kim, &phone.code(0)).await;
    assert_error(&waits, StatusCode::TOO_MANY_REQUESTS, "too_many_tries");
}

/// Two sign-ins at once with one code: only one of them gets a session.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn one_code_starts_one_session(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (id, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    let code = phone.code(0);
    // Both check it before either can use it up.
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *held)
        .await
        .unwrap();
    let tries: Vec<_> = (0..2)
        .map(|_| {
            let (mut browser, code) = (Browser::new(app.clone()), code.clone());
            tokio::spawn(async move { sign_in(&mut browser, "kim", Some(&code)).await.status })
        })
        .collect();
    blocked(&pool, 2).await;
    held.commit().await.unwrap();
    let mut answers = Vec::new();
    for each in tries {
        answers.push(each.await.unwrap());
    }
    answers.sort();
    assert_eq!(answers, [StatusCode::OK, StatusCode::FORBIDDEN]);
}

/// A sign-in without a code that began before two-factor was turned on.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_sign_in_that_races_turning_it_on_starts_no_session(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (id, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = start(&mut kim).await;
    let mut held = pool.begin().await.unwrap();
    sqlx::query("SELECT FROM users WHERE id = $1 FOR UPDATE")
        .bind(id)
        .execute(&mut *held)
        .await
        .unwrap();
    let turning_on = tokio::spawn(async move { confirm(&mut kim, &phone.code(0)).await.status });
    blocked(&pool, 1).await;
    let mut late = Browser::new(app.clone());
    let late = tokio::spawn(async move { sign_in(&mut late, "kim", None).await.status });
    blocked(&pool, 2).await;
    held.commit().await.unwrap();
    assert_eq!(turning_on.await.unwrap(), StatusCode::NO_CONTENT);
    assert_eq!(late.await.unwrap(), StatusCode::FORBIDDEN);
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 1);
}

/// The code comes before choosing a password, and is used up only once one
/// is chosen. A new password leaves two-factor on.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn with_a_temporary_password_the_code_comes_first(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut admin) = signed_up(&pool, &app, "admin", true).await;
    let (id, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    let given = admin
        .post(&format!("/api/users/{id}/password"), Some(json!({})))
        .await;
    assert_eq!(given.body["user"]["two_factor"], true);
    let temporary = given.body["temporary_password"].as_str().unwrap();

    let mut browser = Browser::new(app.clone());
    let new = "another of my own";
    let code = phone.code(0);
    for (with, expected) in [
        (json!({}), "two_factor_code_needed"),
        (json!({"new_password": new}), "two_factor_code_needed"),
        (
            json!({"new_password": new, "code": phone.wrong()}),
            "wrong_password",
        ),
        (json!({"code": code}), "new_password_needed"),
    ] {
        let refused = sign_in_with(&mut browser, "kim", temporary, with).await;
        assert_error(&refused, StatusCode::FORBIDDEN, expected);
    }
    let both = json!({"new_password": new, "code": code});
    let right = sign_in_with(&mut browser, "kim", temporary, both).await;
    assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
    let again = json!({"code": code});
    let again = sign_in_with(&mut Browser::new(app), "kim", new, again).await;
    assert_error(&again, StatusCode::FORBIDDEN, "wrong_password");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn turning_it_off_takes_the_password(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let off = |password: &str| Some(json!({"password": password}));
    let not_on = kim.post("/api/me/two-factor/turn-off", off(OWN)).await;
    assert_conflict(&not_on, "isn't on");
    let old = turned_on(&pool, &mut kim).await;
    let again = kim.post("/api/me/two-factor", off(OWN)).await;
    assert_conflict(&again, "on already");
    let wrong = kim.post("/api/me/two-factor/turn-off", off(WRONG)).await;
    assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    assert_eq!(me(&mut kim).await["two_factor"], true);
    let right = kim.post("/api/me/two-factor/turn-off", off(OWN)).await;
    assert_eq!(right.status, StatusCode::NO_CONTENT, "{:?}", right.body);
    assert_eq!(me(&mut kim).await["two_factor"], false);
    let without = sign_in(&mut Browser::new(app.clone()), "kim", None).await;
    assert_eq!(without.status, StatusCode::OK, "{:?}", without.body);

    // On again, it's another secret, and the old app is of no use.
    let new = turned_on(&pool, &mut kim).await;
    assert_ne!(old.secret, new.secret);
    let refused = sign_in(&mut Browser::new(app.clone()), "kim", Some(&old.code(0))).await;
    assert_error(&refused, StatusCode::FORBIDDEN, "wrong_password");
    let right = sign_in(&mut Browser::new(app), "kim", Some(&new.code(0))).await;
    assert_eq!(right.status, StatusCode::OK, "{:?}", right.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_the_latest_secret_offered_can_be_turned_on_and_not_for_long(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let nothing = confirm(&mut kim, "123456").await;
    assert_conflict(&nothing, "start setting it up again");
    let first = start(&mut kim).await;
    let second = start(&mut kim).await;
    let replaced = confirm(&mut kim, &first.code(0)).await;
    assert_error(&replaced, StatusCode::FORBIDDEN, "wrong_two_factor_code");
    sqlx::query("UPDATE users SET two_factor_offered_at = now() - interval '31 minutes'")
        .execute(&pool)
        .await
        .unwrap();
    let late = confirm(&mut kim, &second.code(0)).await;
    assert_conflict(&late, "start setting it up again");
}

/// An Administrator resets it for another User, and the command line for
/// anyone.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn it_can_be_reset_for_someone_who_lost_their_phone(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (admin_id, mut admin) = signed_up(&pool, &app, "admin", true).await;
    let (id, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let url = format!("/api/users/{id}/two-factor");
    assert_conflict(&admin.delete(&url).await, "don't have two-factor on");
    turned_on(&pool, &mut kim).await;
    turned_on(&pool, &mut admin).await;
    assert_eq!(
        admin.get(&format!("/api/users/{id}")).await.body["two_factor"],
        true
    );

    let refused = kim
        .delete(&format!("/api/users/{admin_id}/two-factor"))
        .await;
    assert_error(&refused, StatusCode::FORBIDDEN, "forbidden");
    let own = admin
        .delete(&format!("/api/users/{admin_id}/two-factor"))
        .await;
    assert_conflict(&own, "your own two-factor");
    assert_eq!(
        admin.delete("/api/users/4711/two-factor").await.status,
        StatusCode::NOT_FOUND
    );
    let reset = admin.delete(&url).await;
    assert_eq!(reset.status, StatusCode::NO_CONTENT, "{:?}", reset.body);
    // Their session goes on, and signing in takes only the password.
    assert_eq!(me(&mut kim).await["two_factor"], false);
    let without = sign_in(&mut Browser::new(app.clone()), "kim", None).await;
    assert_eq!(without.status, StatusCode::OK, "{:?}", without.body);

    // The last Administrator's way back in.
    let listed = command(&pool, UsersCommand::List).await;
    assert_eq!(listed.matches("password with two-factor").count(), 1);
    let user = || UsersCommand::ResetTwoFactor {
        user: "admin".to_owned(),
    };
    let printed = command(&pool, user()).await;
    assert!(printed.contains("has two-factor off"), "{printed}");
    let printed = command(&pool, user()).await;
    assert!(printed.contains("didn't have two-factor on"), "{printed}");
    let without = sign_in(&mut Browser::new(app), "admin", None).await;
    assert_eq!(without.status, StatusCode::OK, "{:?}", without.body);
}

/// Without the key it isn't offered, and isn't skipped for someone who has
/// it on.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_the_secret_key_it_isnt_offered_and_never_skipped(pool: PgPool) {
    let with_key = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &with_key, "kim", false).await;
    signed_up(&pool, &with_key, "sam", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    for app in [app(&pool, None), app(&pool, Some(&SecretKey::generate()))] {
        for code in [None, Some(phone.code(0))] {
            let mut browser = Browser::new(app.clone());
            let refused = sign_in(&mut browser, "kim", code.as_deref()).await;
            assert_conflict(&refused, "secret key is missing or has changed");
        }
        // Only the right password is told so.
        let wrong = sign_in_with(&mut Browser::new(app), "kim", WRONG, json!({})).await;
        assert_error(&wrong, StatusCode::FORBIDDEN, "wrong_password");
    }
    let keyless = app(&pool, None);
    let mut sam = Browser::new(keyless);
    assert_eq!(sign_in(&mut sam, "sam", None).await.status, StatusCode::OK);
    assert_eq!(me(&mut sam).await["two_factor_available"], false);
    let refused = sam
        .post("/api/me/two-factor", Some(json!({"password": OWN})))
        .await;
    assert_conflict(&refused, "whoever runs the server must set one");
}

/// A secret opens only for the User it was made for.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_secret_copied_to_someone_else_doesnt_open(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let (sam, _) = signed_up(&pool, &app, "sam", false).await;
    let phone = turned_on(&pool, &mut kim).await;
    sqlx::query(
        "UPDATE users SET two_factor_last_step = 0,
                          two_factor_secret = (SELECT two_factor_secret FROM users
                                               WHERE username = 'kim')
         WHERE id = $1",
    )
    .bind(sam)
    .execute(&pool)
    .await
    .unwrap();
    let refused = sign_in(&mut Browser::new(app), "sam", Some(&phone.code(0))).await;
    assert_conflict(&refused, "secret key");
}

/// The identity provider has its own, so signing in through it asks for
/// none. Someone without a password has nothing for one to come after.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_identity_provider_asks_for_none(pool: PgPool) {
    let app = app(&pool, Some(&SecretKey::generate()));
    let (id, mut kim) = signed_up(&pool, &app, "kim", false).await;
    turned_on(&pool, &mut kim).await;
    let identity = Identity {
        issuer: "https://idp.example.test".to_owned(),
        subject: "kim".to_owned(),
        name: "Kim".to_owned(),
        email: None,
    };
    sqlx::query("UPDATE users SET issuer = $2, subject = $3 WHERE id = $1")
        .bind(id)
        .bind(&identity.issuer)
        .bind(&identity.subject)
        .execute(&pool)
        .await
        .unwrap();
    let user = discurator_server::auth::sign_in(&pool, &identity).await;
    assert_eq!(user.unwrap().id, id);

    let mut other = Browser::new(app);
    let response = other
        .post("/api/auth/dev-login", Some(json!({"name": "Alex"})))
        .await;
    assert!(response.status.is_success(), "{:?}", response.body);
    for (url, body) in [
        ("/api/me/two-factor", json!({"password": OWN})),
        ("/api/me/two-factor/turn-off", json!({"password": OWN})),
        ("/api/me/two-factor/confirm", json!({"code": "123456"})),
    ] {
        assert_conflict(&other.post(url, Some(body)).await, "you have no password");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_log_has_neither_secrets_nor_codes(pool: PgPool) {
    let logs = captured_logs();
    let app = app(&pool, Some(&SecretKey::generate()));
    let (_, mut kim) = signed_up(&pool, &app, "kim", false).await;
    let phone = start(&mut kim).await;
    let (first, wrong, next) = (phone.code(0), phone.wrong(), phone.code(1));
    confirm(&mut kim, &wrong).await;
    confirm(&mut kim, &first).await;
    let mut browser = Browser::new(app);
    for code in [None, Some(wrong.as_str()), Some(&next)] {
        sign_in(&mut browser, "kim", code).await;
    }
    let logged = logs.text();
    for says in [
        "a wrong first two-factor code",
        "turned two-factor on",
        "a right password, which a two-factor code has to follow",
        "a wrong two-factor code after the right password",
        "signed in with a password",
    ] {
        assert!(logged.contains(says), "{says}: {logged}");
    }
    let secret = totp::base32(&phone.secret);
    let ours = logged
        .lines()
        .filter(|line| line.contains("discurator_server"));
    for line in ours {
        for hidden in [secret.as_str(), OWN] {
            assert!(!line.contains(hidden), "{line}");
        }
        for code in [&first, &next] {
            assert!(!line.contains(&format!("\"{code}\"")), "{line}");
        }
    }
    assert!(!logged.contains(&secret));
}
