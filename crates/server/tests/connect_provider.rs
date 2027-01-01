//! A User with a password connecting their identity at the provider, and
//! disconnecting it (#1332, ADR 0023), against the fake provider.

use crate::access::{assert_status, id};
use crate::auth::{ADMINS, GROUP, auth_with_admin_group, sign_in as sign_in_at};
use crate::support::{
    self, Browser, EventStream, Response,
    fake_oidc::{FakeProvider, Person},
};
use crate::user_groups::group;

use std::sync::Arc;

use axum::{Router, http::StatusCode};
use discurator_server::{
    AppState,
    auth::{Auth, password_sign_in::Passwords, session},
    events::Bus,
    router, user_groups, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;

const OWN: &str = "a password of my own";
const CONNECT: &str = "/api/me/identity-provider";

/// A server with both ways in, where the provider's [`ADMINS`] are
/// Administrators.
struct Server {
    pool: PgPool,
    provider: FakeProvider,
    app: Router,
}

impl Server {
    async fn new(pool: PgPool) -> Self {
        let provider = FakeProvider::start().await;
        user_groups::set_provider(&pool, Some(&provider.issuer))
            .await
            .unwrap();
        let app = app(
            &pool,
            Auth {
                passwords: Some(Passwords::default()),
                ..auth_with_admin_group(&provider, Some(ADMINS))
            },
        );
        Self {
            pool,
            provider,
            app,
        }
    }

    fn browser(&self) -> Browser {
        Browser::new(self.app.clone())
    }

    /// Someone who has signed in with a password, and their id.
    async fn signed_up(&self, username: &str, admin: bool) -> (i64, Browser) {
        let new = users::NewUser::check(username, username, None).unwrap();
        let (id, temporary) = users::add(&self.pool, &new, admin).await.unwrap();
        let mut browser = self.browser();
        let body =
            json!({"username": username, "password": temporary.expose(), "new_password": OWN});
        let response = browser.post("/api/auth/password", Some(body)).await;
        assert_status(&response, StatusCode::OK);
        (id, browser)
    }

    /// Start connecting in `browser`, and prove to be `person` at the
    /// provider: the callback's URL.
    async fn started(&self, browser: &mut Browser, person: &Person) -> String {
        let started = browser
            .post(CONNECT, Some(json!({"return_to": "/settings"})))
            .await;
        assert_status(&started, StatusCode::OK);
        let to = started.body["redirect_to"].as_str().unwrap();
        // Whoever is still signed in there has to say so again.
        assert!(to.contains("prompt=login"), "{to}");
        self.provider.approve(to, person)
    }

    async fn connect(&self, browser: &mut Browser, person: &Person) -> Response {
        let callback = self.started(browser, person).await;
        browser.get(&callback).await
    }

    async fn stream(&self, browser: &Browser) -> EventStream {
        let cookie = format!("{}={}", session::COOKIE, browser.cookies[session::COOKIE]);
        let mut stream = EventStream::open(&self.app, &cookie, None).await;
        stream.next().await;
        stream
    }

    async fn users(&self) -> i64 {
        sqlx::query_scalar("SELECT count(*) FROM users")
            .fetch_one(&self.pool)
            .await
            .unwrap()
    }
}

fn app(pool: &PgPool, auth: Auth) -> Router {
    router(AppState {
        auth: Arc::new(auth),
        events: Bus::default(),
        ..support::state(pool.clone())
    })
}

async fn with_password(browser: &mut Browser, username: &str) -> Response {
    let body = json!({"username": username, "password": OWN});
    browser.post("/api/auth/password", Some(body)).await
}

async fn me(browser: &mut Browser) -> Value {
    let me = browser.get("/api/me").await;
    assert_status(&me, StatusCode::OK);
    me.body
}

fn assert_refused(response: &Response, status: StatusCode, says: &str) {
    assert_status(response, status);
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(says), "{message}");
}

/// The browser is sent back to the page it came from, which hears how it went.
fn assert_back(response: &Response, outcome: &str) {
    assert_status(response, StatusCode::SEE_OTHER);
    assert_eq!(
        response.location(),
        format!("/settings?identity_provider={outcome}")
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn connected_both_ways_in_are_the_same_user(pool: PgPool) {
    let server = Server::new(pool).await;
    let (kim, mut browser) = server.signed_up("kim", false).await;
    let mine = json!({"name": "Kim's CDs"});
    let made = browser.post("/api/collections", Some(mine)).await;
    assert_status(&made, StatusCode::CREATED);
    assert_eq!(me(&mut browser).await["identity_provider"], false);
    let mut stream = server.stream(&browser).await;
    let session = browser.cookies[session::COOKIE].clone();

    let person = Person::new("kim-at-work", &[GROUP]);
    let done = server.connect(&mut browser, &person).await;
    assert_back(&done, "connected");
    // The session is the one it was, and the claims say who they are.
    assert_eq!(browser.cookies[session::COOKIE], session);
    let now = me(&mut browser).await;
    assert_eq!(id(&now), kim);
    assert_eq!(now["identity_provider"], true);
    assert_eq!(now["name"], "kim-at-work Example");
    assert_eq!(now["username"], "kim");
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "user_changed", "user_id": kim})
    );
    assert!(stream.is_quiet().await);

    let mut provider = server.browser();
    let login = provider.get("/api/auth/login").await;
    assert!(!login.location().contains("prompt"), "only connecting asks");
    let done = sign_in_at(&mut provider, &server.provider, &person, "/").await;
    assert_status(&done, StatusCode::SEE_OTHER);
    assert_eq!(id(&me(&mut provider).await), kim);
    let mut password = server.browser();
    assert_status(&with_password(&mut password, "kim").await, StatusCode::OK);
    assert_eq!(id(&me(&mut password).await), kim);
    assert_eq!(server.users().await, 1);

    // Once is enough.
    let again = browser.post(CONNECT, Some(json!({}))).await;
    assert_refused(
        &again,
        StatusCode::CONFLICT,
        "connected to an identity provider already",
    );
}

/// What the provider's groups give and take: Administrator, and User groups.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_providers_groups_count_from_then_on(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, mut admin) = server.signed_up("alex", true).await;
    let (kim, mut browser) = server.signed_up("kim", false).await;
    let family = group(&mut admin, "Family", &[]).await;
    let uri = format!("/api/user-groups/{family}");
    let named = admin
        .patch(&uri, json!({"provider_group": "household"}))
        .await;
    assert_status(&named, StatusCode::OK);
    let mut open = server.stream(&browser).await;
    let mut alexs = server.stream(&admin).await;

    let person = Person::new("kim", &[GROUP, ADMINS, "household"]);
    let done = server.connect(&mut browser, &person).await;
    assert_status(&done, StatusCode::SEE_OTHER);
    // They are an Administrator now, which their stream didn't know.
    open.ended().await;
    assert_eq!(me(&mut browser).await["is_admin"], true);
    assert_eq!(id(&admin.get(&uri).await.body["members"][0]), kim);
    assert_eq!(alexs.next_event().await.1["type"], "user_changed");
    let joined = json!({"type": "user_group_changed", "user_group_id": family});
    assert_eq!(alexs.next_event().await.1, joined);

    let mut open = server.stream(&browser).await;
    let done = browser.delete(CONNECT).await;
    assert_status(&done, StatusCode::NO_CONTENT);
    open.ended().await;
    let now = me(&mut browser).await;
    assert_eq!(
        (&now["is_admin"], &now["identity_provider"]),
        (&json!(false), &json!(false))
    );
    assert_eq!(admin.get(&uri).await.body["members"], json!([]));
    assert_eq!(alexs.next_event().await.1["type"], "user_changed");
    assert_eq!(alexs.next_event().await.1, joined);
    // The name stays, and is theirs again.
    assert_eq!(now["name"], "kim Example");
    let own = browser.patch("/api/me", json!({"name": "Kim"})).await;
    assert_status(&own, StatusCode::OK);
    // Without it, the provider makes them someone new.
    let mut provider = server.browser();
    sign_in_at(&mut provider, &server.provider, &person, "/").await;
    assert_ne!(id(&me(&mut provider).await), kim);
    // Whose identity it then is.
    let taken = server.connect(&mut browser, &person).await;
    assert_back(&taken, "another_user");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_identity_or_an_address_of_someone_else_is_left_alone(pool: PgPool) {
    let server = Server::new(pool).await;
    let sam = Person::new("sam", &[GROUP]);
    let mut sams = server.browser();
    sign_in_at(&mut sams, &server.provider, &sam, "/").await;
    let before = me(&mut sams).await;
    let (kim, mut browser) = server.signed_up("kim", false).await;
    let refused = server.connect(&mut browser, &sam).await;
    assert_back(&refused, "another_user");
    let mut now = me(&mut sams).await;
    now["event_id"] = before["event_id"].clone();
    assert_eq!(now, before);
    let kims = me(&mut browser).await;
    assert_eq!((id(&kims), &kims["name"]), (kim, &json!("kim")));
    assert_eq!(kims["identity_provider"], false);

    // Someone new at the provider with Kim's address is someone new here.
    let address = Person::new("mallory", &[GROUP]);
    let email = json!({"email": "mallory@example.test"});
    assert_status(&browser.patch("/api/me", email).await, StatusCode::OK);
    let mut mallory = server.browser();
    sign_in_at(&mut mallory, &server.provider, &address, "/").await;
    let theirs = me(&mut mallory).await;
    assert_eq!(theirs["email"], "mallory@example.test");
    assert_ne!(id(&theirs), kim);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_required_group_counts_as_at_any_sign_in(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, mut browser) = server.signed_up("kim", false).await;
    let outside = Person::new("kim", &["others"]);
    let refused = server.connect(&mut browser, &outside).await;
    assert_back(&refused, "not_allowed");
    assert_eq!(me(&mut browser).await["identity_provider"], false);
    assert_eq!(server.users().await, 1);
}

/// The provider sent the browser back with an error rather than a code.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_the_provider_ends_comes_back_too(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, mut browser) = server.signed_up("kim", false).await;
    let person = Person::new("kim", &[GROUP]);
    for (error, outcome) in [("access_denied", "denied"), ("server_error", "failed")] {
        let callback = server.started(&mut browser, &person).await;
        let (path, query) = callback.split_once('?').unwrap();
        let state = query
            .split('&')
            .find(|pair| pair.starts_with("state="))
            .unwrap();
        let back = browser.get(&format!("{path}?error={error}&{state}")).await;
        assert_back(&back, outcome);
    }
    assert_eq!(me(&mut browser).await["identity_provider"], false);
}

/// Only the browser and the session that started it finish it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn nobody_else_finishes_it(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, mut kim) = server.signed_up("kim", false).await;
    let (_, mut sam) = server.signed_up("sam", false).await;
    let person = Person::new("kim", &[GROUP]);

    // Sent to someone else, it connects neither, signed in or not.
    let callback = server.started(&mut kim, &person).await;
    let elsewhere = "wasn't started in this browser";
    assert_refused(
        &sam.get(&callback).await,
        StatusCode::BAD_REQUEST,
        elsewhere,
    );
    let mut nobody = server.browser();
    assert_refused(
        &nobody.get(&callback).await,
        StatusCode::BAD_REQUEST,
        elsewhere,
    );

    // Someone else signs in in the same browser meanwhile.
    let kims = kim.cookies.clone();
    let callback = server.started(&mut kim, &person).await;
    assert_status(&with_password(&mut kim, "sam").await, StatusCode::OK);
    let refused = kim.get(&callback).await;
    assert_back(&refused, "session_ended");
    assert_eq!(me(&mut kim).await["identity_provider"], false);

    // Signed out, or without the session's cookie.
    kim.cookies = kims.clone();
    let callback = server.started(&mut kim, &person).await;
    let cookie = kim.cookies.remove(session::COOKIE).unwrap();
    let refused = kim.get(&callback).await;
    assert_back(&refused, "session_ended");
    assert!(
        !kim.cookies.contains_key(session::COOKIE),
        "it signs nobody in"
    );
    kim.cookies.insert(session::COOKIE.to_owned(), cookie);
    let callback = server.started(&mut kim, &person).await;
    kim.post("/api/auth/logout", None).await;
    let refused = kim.get(&callback).await;
    assert_refused(
        &refused,
        StatusCode::BAD_REQUEST,
        "expired or was already used",
    );
    assert!(!kim.cookies.contains_key(session::COOKIE));

    // Nothing came of any of it. A plain sign-in in progress is still that.
    let connected: i64 = sqlx::query_scalar("SELECT count(*) FROM users WHERE issuer IS NOT NULL")
        .fetch_one(&server.pool)
        .await
        .unwrap();
    assert_eq!(connected, 0);
    assert_status(&with_password(&mut kim, "kim").await, StatusCode::OK);
    let done = sign_in_at(&mut kim, &server.provider, &person, "/").await;
    assert_status(&done, StatusCode::SEE_OTHER);
    assert_eq!(server.users().await, 3);
}

/// The session ends, or the User gets an identity, while the browser is at
/// the provider.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_changed_meanwhile_counts(pool: PgPool) {
    let server = Server::new(pool).await;
    let (kim, mut browser) = server.signed_up("kim", false).await;
    let first = Person::new("first", &[GROUP]);
    let second = Person::new("second", &[GROUP]);
    // Two tabs, each with its own sign-in cookie.
    let mut other = server.browser();
    other.cookies = browser.cookies.clone();
    let one = server.started(&mut browser, &first).await;
    let two = server.started(&mut other, &second).await;
    assert_status(&browser.get(&one).await, StatusCode::SEE_OTHER);
    let refused = other.get(&two).await;
    assert_back(&refused, "failed");
    assert_eq!(me(&mut browser).await["name"], "first Example");

    assert_status(&browser.delete(CONNECT).await, StatusCode::NO_CONTENT);
    let callback = server.started(&mut browser, &second).await;
    sqlx::query("UPDATE users SET disabled_at = now() WHERE id = $1")
        .bind(kim)
        .execute(&server.pool)
        .await
        .unwrap();
    let refused = browser.get(&callback).await;
    assert_back(&refused, "session_ended");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn disconnecting_needs_a_password_that_works(pool: PgPool) {
    let server = Server::new(pool.clone()).await;
    let (_, mut admin) = server.signed_up("alex", true).await;
    let refused = admin.delete(CONNECT).await;
    assert_refused(&refused, StatusCode::CONFLICT, "aren't connected");

    let sam = Person::new("sam", &[GROUP]);
    let mut browser = server.browser();
    sign_in_at(&mut browser, &server.provider, &sam, "/").await;
    let refused = browser.delete(CONNECT).await;
    assert_refused(&refused, StatusCode::CONFLICT, "you have no password");
    let uri = format!("/api/users/{}/password", id(&me(&mut browser).await));
    let given = admin.post(&uri, Some(json!({"username": "sam"}))).await;
    let refused = browser.delete(CONNECT).await;
    assert_refused(&refused, StatusCode::CONFLICT, "a Temporary one");
    let to = json!({"current_password": given.body["temporary_password"], "new_password": OWN});
    let chosen = browser.put("/api/me/password", to).await;
    assert_status(&chosen, StatusCode::NO_CONTENT);

    // With passwords off it would be the end of their ways in.
    let without = Auth {
        passwords: None,
        ..auth_with_admin_group(&server.provider, None)
    };
    let mut there = Browser::new(app(&pool, without));
    there.cookies = browser.cookies.clone();
    let refused = there.delete(CONNECT).await;
    assert_refused(&refused, StatusCode::CONFLICT, "is off on this server");
    // Without the provider it can be, which is how to stop using one.
    let only = Auth {
        passwords: Some(Passwords::default()),
        ..Auth::default()
    };
    let mut there = Browser::new(app(&pool, only));
    there.cookies = browser.cookies.clone();
    assert_status(&there.delete(CONNECT).await, StatusCode::NO_CONTENT);
    assert_status(&with_password(&mut there, "sam").await, StatusCode::OK);
    let missing = there.post(CONNECT, Some(json!({}))).await;
    assert_status(&missing, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_last_admin_by_the_group_stays_connected(pool: PgPool) {
    let server = Server::new(pool).await;
    let (kim, mut browser) = server.signed_up("kim", false).await;
    let person = Person::new("kim", &[GROUP, ADMINS]);
    let done = server.connect(&mut browser, &person).await;
    assert_status(&done, StatusCode::SEE_OTHER);
    let refused = browser.delete(CONNECT).await;
    assert_refused(
        &refused,
        StatusCode::CONFLICT,
        "the last Administrator who can sign in",
    );
    // Made one here too, they stay one without it.
    let uri = format!("/api/users/{kim}");
    let promoted = browser.patch(&uri, json!({"is_admin": true})).await;
    assert_status(&promoted, StatusCode::OK);
    assert_status(&browser.delete(CONNECT).await, StatusCode::NO_CONTENT);
    assert_eq!(me(&mut browser).await["is_admin"], true);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_cant_and_the_way_back_stays_here(pool: PgPool) {
    let server = Server::new(pool).await;
    let (_, mut browser) = server.signed_up("kim", false).await;
    let away = json!({"return_to": "https://evil.example"});
    let refused = browser.post(CONNECT, Some(away)).await;
    assert_refused(&refused, StatusCode::BAD_REQUEST, "a path on this server");
    let made = browser
        .post("/api/me/tokens", Some(json!({"name": "script"})))
        .await;
    let bearer = format!("Bearer {}", made.body["token"].as_str().unwrap());
    let mut script = server.browser();
    for method in ["POST", "DELETE"] {
        let request = axum::http::Request::builder()
            .method(method)
            .uri(CONNECT)
            .header("authorization", &bearer)
            .header("content-type", "application/json");
        let refused = script.send(request, "{}".into()).await;
        assert_refused(&refused, StatusCode::FORBIDDEN, "sign in to the web app");
    }
}
