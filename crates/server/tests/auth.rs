//! Signing in through OIDC (against the fake provider in `support`), sessions,
//! logging out, and the dev sign-in.

use crate::support;

use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use axum_extra::extract::cookie::{Cookie, SameSite};
use discurator_server::{
    admin::{self, Command, UsersCommand},
    auth::{Auth, oidc::Provider, session},
    users,
};
use serde_json::json;
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_oidc::{FakeProvider, Person},
};

pub(crate) const GROUP: &str = "discurator-users";
pub(crate) const ADMINS: &str = "discurator-admins";

pub(crate) fn auth_with(provider: &FakeProvider) -> Auth {
    auth_with_admin_group(provider, None)
}

/// [`auth_with`], with `DISCURATOR_OIDC_ADMIN_GROUP` set to `admin_group`.
pub(crate) fn auth_with_admin_group(provider: &FakeProvider, admin_group: Option<&str>) -> Auth {
    let mut settings = provider.settings(GROUP);
    settings.admin_group = admin_group.map(str::to_owned);
    Auth {
        oidc: Some(Provider::new(settings).unwrap()),
        session_lifetime: Duration::from_secs(24 * 60 * 60),
        ..Auth::default()
    }
}

async fn browser(pool: &PgPool, provider: &FakeProvider) -> Browser {
    Browser::new(support::app(pool.clone(), auth_with(provider)))
}

/// Run a sign-in from `/api/auth/login` to the callback's response.
pub(crate) async fn sign_in(
    browser: &mut Browser,
    provider: &FakeProvider,
    person: &Person,
    return_to: &str,
) -> Response {
    let login = browser
        .get(&format!("/api/auth/login?return_to={return_to}"))
        .await;
    assert_eq!(login.status, StatusCode::SEE_OTHER, "{:?}", login.body);
    let callback = provider.approve(login.location(), person);
    browser.get(&callback).await
}

async fn user_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM users")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn signing_in_creates_the_user_and_a_session(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;

    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);

    let login = browser.get("/api/auth/login?return_to=/releases").await;
    assert_eq!(login.status, StatusCode::SEE_OTHER);
    let sign_in_cookie = login.set_cookie("discurator_sign_in").unwrap();
    assert_eq!(sign_in_cookie.http_only(), Some(true));
    assert_eq!(sign_in_cookie.secure(), Some(true));
    assert_eq!(sign_in_cookie.path(), Some("/api/auth/callback"));

    let alice = Person::new("alice", &["family", GROUP]);
    let callback = browser
        .get(&provider.approve(login.location(), &alice))
        .await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        callback.body
    );
    assert_eq!(callback.location(), "/releases");
    let session_cookie = callback.set_cookie("discurator_session").unwrap();
    assert_eq!(session_cookie.http_only(), Some(true));
    assert_eq!(session_cookie.secure(), Some(true));
    assert_eq!(session_cookie.same_site(), Some(SameSite::Lax));
    assert_eq!(session_cookie.path(), Some("/"));
    assert!(!browser.cookies.contains_key("discurator_sign_in"));

    let row: (String, String, String, Option<String>) =
        sqlx::query_as("SELECT issuer, subject, name, email FROM users")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(
        row,
        (
            provider.issuer.clone(),
            "alice".to_owned(),
            "alice Example".to_owned(),
            Some("alice@example.test".to_owned())
        )
    );

    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["name"], "alice Example");
    assert_eq!(me.body["email"], "alice@example.test");
    // The groups came in the ID token.
    assert_eq!(provider.hits("userinfo"), 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn signing_in_again_finds_the_same_user(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let mut alice = Person::new("alice", &[GROUP]);
    sign_in(&mut browser, &provider, &alice, "/").await;
    let first = browser.get("/api/me").await.body;

    alice.name = "Alice Renamed".to_owned();
    let mut other_browser = Browser::new(support::app(pool.clone(), auth_with(&provider)));
    sign_in(&mut other_browser, &provider, &alice, "/").await;
    let second = other_browser.get("/api/me").await.body;

    assert_eq!(first["id"], second["id"]);
    assert_eq!(second["name"], "Alice Renamed");
    assert_eq!(user_count(&pool).await, 1);
    // Both sessions are live.
    assert_eq!(browser.get("/api/me").await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn people_outside_the_required_group_are_refused(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let mallory = Person::new("mallory", &["family"]);

    let callback = sign_in(&mut browser, &provider, &mallory, "/").await;
    assert_eq!(callback.status, StatusCode::FORBIDDEN);
    assert_eq!(callback.body["code"], "forbidden");
    assert!(callback.set_cookie("discurator_session").is_none());
    assert_eq!(user_count(&pool).await, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn groups_can_come_from_userinfo(pool: PgPool) {
    let provider = FakeProvider::start().await;
    provider.put_groups_in_userinfo_only();
    let mut browser = browser(&pool, &provider).await;

    let bob = Person::new("bob", &[GROUP]);
    let callback = sign_in(&mut browser, &provider, &bob, "/").await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        callback.body
    );
    assert_eq!(provider.hits("userinfo"), 1);

    let carol = Person::new("carol", &[]);
    let callback = sign_in(&mut browser, &provider, &carol, "/").await;
    assert_eq!(callback.status, StatusCode::FORBIDDEN);
}

/// `person` signs in from a new browser to a server whose admin group is
/// `admin_group`. Returns the browser and whether `/api/me` says Administrator.
async fn signed_in_admin(
    pool: &PgPool,
    provider: &FakeProvider,
    admin_group: Option<&str>,
    person: &Person,
) -> (Browser, bool) {
    let mut browser = Browser::new(support::app(
        pool.clone(),
        auth_with_admin_group(provider, admin_group),
    ));
    let callback = sign_in(&mut browser, provider, person, "/").await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        callback.body
    );
    let is_admin = is_admin(&mut browser).await;
    (browser, is_admin)
}

async fn is_admin(browser: &mut Browser) -> bool {
    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK);
    me.body["is_admin"].as_bool().unwrap()
}

/// Run an admin command, as `discurator-server users …` would.
async fn users_command(pool: &PgPool, command: UsersCommand) -> String {
    let mut out = Vec::new();
    admin::execute(pool, Command::Users(command), &mut out)
        .await
        .unwrap();
    String::from_utf8(out).unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_admin_group_makes_its_members_admins(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let alice = Person::new("alice", &[GROUP, ADMINS]);
    let (mut browser, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alice).await;
    assert!(admin);
    // What only an Administrator may do gets past the check (and fails on the
    // body).
    let response = browser.post("/api/agents", Some(json!({}))).await;
    assert_ne!(
        response.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        response.body
    );
    let admins = browser.get("/api/admins").await.body;
    assert_eq!(admins[0]["name"], "alice Example");

    let bob = Person::new("bob", &[GROUP, "family"]);
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &bob).await;
    assert!(!admin);

    // The admin group doesn't let anyone in who isn't in the required group.
    let mallory = Person::new("mallory", &[ADMINS]);
    let mut browser = Browser::new(support::app(
        pool.clone(),
        auth_with_admin_group(&provider, Some(ADMINS)),
    ));
    let callback = sign_in(&mut browser, &provider, &mallory, "/").await;
    assert_eq!(callback.status, StatusCode::FORBIDDEN);
    assert_eq!(user_count(&pool).await, 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn leaving_the_admin_group_takes_admin_away_at_the_next_sign_in(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut alice = Person::new("alice", &[GROUP, ADMINS]);
    let (mut first, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alice).await;
    assert!(admin);

    // Taken out of the group at the provider: nothing changes until she
    // signs in again.
    alice.groups = vec![GROUP.to_owned()];
    assert!(is_admin(&mut first).await);
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alice).await;
    assert!(!admin);
    // Then she isn't an Administrator in any session.
    assert!(!is_admin(&mut first).await);
    let refused = first.post("/api/agents", Some(json!({}))).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // And put back, she is one again.
    alice.groups.push(ADMINS.to_owned());
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alice).await;
    assert!(admin);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_and_the_admin_group_never_undo_each_other(pool: PgPool) {
    let provider = FakeProvider::start().await;

    // A command-line Administrator stays one through a sign-in without the
    // group.
    let kim = Person::new("kim", &[GROUP]);
    let (mut browser, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &kim).await;
    assert!(!admin);
    let printed = users_command(
        &pool,
        UsersCommand::Promote {
            user: "kim@example.test".to_owned(),
        },
    )
    .await;
    assert!(printed.ends_with("is now an Administrator.\n"), "{printed}");
    assert!(is_admin(&mut browser).await);
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &kim).await;
    assert!(admin);

    // A group Administrator stays one through `users demote`, which says so.
    let mut alex = Person::new("alex", &[GROUP, ADMINS]);
    let (mut browser, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alex).await;
    assert!(admin);
    let demote = || UsersCommand::Demote {
        user: "alex@example.test".to_owned(),
    };
    let printed = users_command(&pool, demote()).await;
    assert!(
        printed.contains("is still an Administrator through the provider's admin group"),
        "{printed}"
    );
    assert!(is_admin(&mut browser).await);

    // Both at once: each keeps them an Administrator without the other.
    let printed = users_command(
        &pool,
        UsersCommand::Promote {
            user: "alex@example.test".to_owned(),
        },
    )
    .await;
    assert!(
        printed.contains("now an Administrator from the command line too"),
        "{printed}"
    );
    let listed = users_command(&pool, UsersCommand::List).await;
    let row = |name: &str| {
        listed
            .lines()
            .find(|line| line.contains(name))
            .unwrap_or_else(|| panic!("{name} in {listed}"))
            .to_owned()
    };
    assert!(listed.lines().next().unwrap().contains("ADMIN"), "{listed}");
    assert!(row("kim Example").contains("  command line  "), "{listed}");
    assert!(
        row("alex Example").contains("  command line, group  "),
        "{listed}"
    );

    alex.groups = vec![GROUP.to_owned()];
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alex).await;
    assert!(admin, "the command line still makes alex an Administrator");
    users_command(&pool, demote()).await;
    let (_, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alex).await;
    assert!(!admin);
    let listed = users_command(&pool, UsersCommand::List).await;
    assert!(
        listed
            .lines()
            .find(|line| line.contains("alex Example"))
            .unwrap()
            .contains("  no  "),
        "{listed}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_an_admin_group_only_the_command_line_makes_admins(pool: PgPool) {
    let provider = FakeProvider::start().await;
    // Being in a group called the same changes nothing when none is set.
    let alice = Person::new("alice", &[GROUP, ADMINS]);
    let (_, admin) = signed_in_admin(&pool, &provider, None, &alice).await;
    assert!(!admin);

    users_command(
        &pool,
        UsersCommand::Promote {
            user: "alice@example.test".to_owned(),
        },
    )
    .await;
    let (_, admin) = signed_in_admin(&pool, &provider, None, &alice).await;
    assert!(admin);
    let from_group: bool = sqlx::query_scalar("SELECT admin_from_group FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(!from_group);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unsetting_the_admin_group_forgets_its_admins(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let alice = Person::new("alice", &[GROUP, ADMINS]);
    let (mut alices, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &alice).await;
    assert!(admin);
    let bob = Person::new("bob", &[GROUP, ADMINS]);
    let (mut bobs, admin) = signed_in_admin(&pool, &provider, Some(ADMINS), &bob).await;
    assert!(admin);
    users_command(
        &pool,
        UsersCommand::Promote {
            user: "bob@example.test".to_owned(),
        },
    )
    .await;

    // What the server does when it starts without one.
    assert_eq!(users::forget_admins_from_group(&pool).await.unwrap(), 2);
    assert!(!is_admin(&mut alices).await);
    assert!(is_admin(&mut bobs).await, "the command line made bob one");
    assert_eq!(users::forget_admins_from_group(&pool).await.unwrap(), 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_callback_needs_the_browser_that_started_the_sign_in(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut victim = browser(&pool, &provider).await;
    let mut attacker = browser(&pool, &provider).await;

    // The attacker starts a sign-in and gets the victim's browser to finish it.
    let login = attacker.get("/api/auth/login").await;
    let callback = provider.approve(login.location(), &Person::new("attacker", &[GROUP]));
    let response = victim.get(&callback).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert!(response.set_cookie("discurator_session").is_none());

    // A state that doesn't match the browser's cookie.
    victim.get("/api/auth/login").await;
    let response = victim.get(&callback).await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(user_count(&pool).await, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_callback_without_its_cookie_over_plain_http_says_so(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut started = browser(&pool, &provider).await;
    let login = started.get("/api/auth/login").await;
    let callback = provider.approve(login.location(), &Person::new("alice", &[GROUP]));
    let hint = "reached over plain HTTP";

    // A browser that dropped the cookie, behind a proxy serving plain HTTP.
    let mut dropped = browser(&pool, &provider).await;
    let response = dropped
        .get_raw(&callback, &[("x-forwarded-proto", "http")])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let message = response.json()["message"].as_str().unwrap().to_owned();
    assert!(
        message.contains("wasn't started in this browser"),
        "{message}"
    );
    assert!(message.contains(hint), "{message}");

    // Over HTTPS (the fake provider's redirect URL is https://), the cookie
    // was missing for another reason.
    for headers in [&[][..], &[("x-forwarded-proto", "https")]] {
        let response = dropped.get_raw(&callback, headers).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST);
        let message = response.json()["message"].as_str().unwrap().to_owned();
        assert!(!message.contains(hint), "{message}");
    }

    // Where plain HTTP is allowed the cookie wasn't Secure, so it was
    // missing for another reason too.
    let auth = Auth {
        allow_plain_http: true,
        ..auth_with(&provider)
    };
    let mut allowed = Browser::new(support::app(pool.clone(), auth));
    allowed.allows_plain_http = true;
    let response = allowed
        .get_raw(&callback, &[("x-forwarded-proto", "http")])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let message = response.json()["message"].as_str().unwrap().to_owned();
    assert!(!message.contains(hint), "{message}");

    // A cookie that doesn't match isn't one the browser dropped.
    started.get("/api/auth/login").await;
    let response = started
        .get_raw(&callback, &[("x-forwarded-proto", "http")])
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    let message = response.json()["message"].as_str().unwrap().to_owned();
    assert!(!message.contains(hint), "{message}");
}

/// Every `Set-Cookie` of a sign-in through the provider, a dev sign-in and
/// signing out of each, sent with `headers`: each cookie's name, whether it
/// deletes the cookie, and whether it is `Secure`.
async fn every_cookie(
    pool: &PgPool,
    allow_plain_http: bool,
    headers: &[(&str, &str)],
) -> Vec<(String, bool, bool)> {
    let provider = FakeProvider::start().await;
    let auth = Auth {
        dev_sign_in: true,
        allow_plain_http,
        ..auth_with(&provider)
    };
    let mut browser = Browser::new(support::app(pool.clone(), auth));
    browser.allows_plain_http = allow_plain_http;
    let mut responses = Vec::new();
    let login = browser.get_raw("/api/auth/login", headers).await;
    let location = login.headers[header::LOCATION].to_str().unwrap().to_owned();
    // `get_raw` keeps no cookies, and the callback needs the sign-in's.
    let started = login.headers[header::SET_COOKIE]
        .to_str()
        .unwrap()
        .to_owned();
    let started = Cookie::parse(started).unwrap();
    browser
        .cookies
        .insert(started.name().to_owned(), started.value().to_owned());
    responses.push(login);
    let callback = provider.approve(&location, &Person::new("alice", &[GROUP]));
    responses.push(browser.get_raw(&callback, headers).await);
    let post = |uri: &str| {
        headers
            .iter()
            .fold(Request::post(uri), |request, (name, value)| {
                request.header(*name, *value)
            })
    };
    for uri in [
        "/api/auth/logout",
        "/api/auth/dev-login",
        "/api/auth/logout",
    ] {
        if uri == "/api/auth/dev-login" && !cfg!(debug_assertions) {
            break;
        }
        // Signing out deletes the cookie only of a browser that sent one.
        browser
            .cookies
            .insert("discurator_session".to_owned(), "any".to_owned());
        responses.push(browser.send_raw(post(uri), Body::empty()).await);
    }
    responses
        .iter()
        .flat_map(|response| {
            assert!(!response.status.is_client_error(), "{}", response.status);
            response.headers.get_all(header::SET_COOKIE)
        })
        .map(|cookie| {
            let cookie = Cookie::parse(cookie.to_str().unwrap().to_owned()).unwrap();
            let secure = cookie.secure() == Some(true);
            (cookie.name().to_owned(), cookie.value().is_empty(), secure)
        })
        .collect()
}

/// How a request can look when the browser came over plain HTTP.
const PLAIN: [&[(&str, &str)]; 2] = [
    &[("x-forwarded-proto", "http")],
    &[
        ("x-forwarded-proto", "http"),
        ("origin", "http://nas.test:8080"),
    ],
];

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_the_setting_every_cookie_is_secure(pool: PgPool) {
    let https: &[(&str, &str)] = &[("x-forwarded-proto", "https")];
    for headers in PLAIN.into_iter().chain([https, &[]]) {
        let cookies = every_cookie(&pool, false, headers).await;
        for (name, deleted) in [
            ("discurator_sign_in", false),
            ("discurator_sign_in", true),
            ("discurator_session", false),
            ("discurator_session", true),
        ] {
            assert!(
                cookies.contains(&(name.to_owned(), deleted, true)),
                "{name}, {deleted}: {cookies:?}"
            );
        }
        assert!(cookies.iter().all(|(.., secure)| *secure), "{cookies:?}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn with_the_setting_only_plain_http_gets_cookies_that_are_not_secure(pool: PgPool) {
    for headers in PLAIN {
        let cookies = every_cookie(&pool, true, headers).await;
        assert!(cookies.len() >= 4, "{cookies:?}");
        assert!(cookies.iter().all(|(.., secure)| !*secure), "{cookies:?}");
    }
    let cookies = every_cookie(&pool, true, &[("x-forwarded-proto", "https")]).await;
    assert!(cookies.len() >= 4, "{cookies:?}");
    assert!(cookies.iter().all(|(.., secure)| *secure), "{cookies:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_sign_in_options_say_whether_plain_http_works(pool: PgPool) {
    for allow_plain_http in [false, true] {
        let auth = Auth {
            allow_plain_http,
            ..Auth::default()
        };
        let mut browser = Browser::new(support::app(pool.clone(), auth));
        let options = browser.get("/api/auth/options").await;
        assert_eq!(options.status, StatusCode::OK);
        assert_eq!(options.body["plain_http"], allow_plain_http);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_sign_in_can_be_finished_only_once(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let login = browser.get("/api/auth/login").await;
    let sign_in_cookie = browser.cookies["discurator_sign_in"].clone();
    let callback = provider.approve(login.location(), &Person::new("alice", &[GROUP]));
    assert_eq!(browser.get(&callback).await.status, StatusCode::SEE_OTHER);

    browser
        .cookies
        .insert("discurator_sign_in".to_owned(), sign_in_cookie);
    let replay = browser.get(&callback).await;
    assert_eq!(replay.status, StatusCode::BAD_REQUEST);
    assert_eq!(replay.body["code"], "bad_request");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refusal_at_the_provider_is_forbidden(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let login = browser.get("/api/auth/login").await;
    let state = login.location().split("state=").nth(1).unwrap();
    let state = state.split('&').next().unwrap();

    let response = browser
        .get(&format!(
            "/api/auth/callback?error=access_denied&state={state}"
        ))
        .await;
    assert_eq!(response.status, StatusCode::FORBIDDEN);
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("access_denied")
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn new_signing_keys_are_picked_up(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let alice = Person::new("alice", &[GROUP]);
    sign_in(&mut browser, &provider, &alice, "/").await;
    assert_eq!(provider.hits("discovery"), 1);

    provider.rotate_key();
    let callback = sign_in(&mut browser, &provider, &alice, "/").await;
    assert_eq!(
        callback.status,
        StatusCode::SEE_OTHER,
        "{:?}",
        callback.body
    );
    assert_eq!(provider.hits("discovery"), 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn return_to_must_be_on_this_server(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    let response = browser
        .get("/api/auth/login?return_to=//evil.example/")
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(provider.hits("discovery"), 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn malformed_sign_in_queries_get_json_errors(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    // `Browser::get` fails the test on a body that isn't JSON.
    for uri in [
        "/api/auth/login?return_to=/a&return_to=/b",
        "/api/auth/callback?state=a&state=b",
        "/api/auth/callback?code=a&code=b",
    ] {
        let response = browser.get(uri).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{uri}");
        assert_eq!(response.body["code"], "bad_request", "{uri}");
        assert!(response.body["message"].is_string(), "{uri}");
    }
    assert_eq!(provider.hits("discovery"), 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unreachable_provider_is_a_bad_gateway(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut settings = provider.settings(GROUP);
    // Nothing listens on port 9 (discard) here.
    settings.issuer =
        openidconnect::IssuerUrl::new("http://127.0.0.1:9/application/o/x/".to_owned()).unwrap();
    let auth = Auth {
        oidc: Some(Provider::new(settings).unwrap()),
        ..Auth::default()
    };
    let mut browser = Browser::new(support::app(pool, auth));
    let response = browser.get("/api/auth/login").await;
    assert_eq!(response.status, StatusCode::BAD_GATEWAY);
    assert_eq!(response.body["code"], "upstream");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn logging_out_ends_the_session(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let mut browser = browser(&pool, &provider).await;
    sign_in(
        &mut browser,
        &provider,
        &Person::new("alice", &[GROUP]),
        "/",
    )
    .await;
    let token = browser.cookies["discurator_session"].clone();

    let logout = browser.post("/api/auth/logout", None).await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
    let removal = logout.set_cookie("discurator_session").unwrap();
    assert_eq!(removal.value(), "");
    assert_eq!(removal.path(), Some("/"));
    assert!(!browser.cookies.contains_key("discurator_session"));

    // The old cookie no longer works either.
    browser
        .cookies
        .insert("discurator_session".to_owned(), token);
    assert_eq!(
        browser.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
    let sessions: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(sessions, 0);

    // Logging out again, or without ever signing in, is fine.
    let logout = Browser::new(support::app(pool, Auth::default()))
        .post("/api/auth/logout", None)
        .await;
    assert_eq!(logout.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn api_calls_without_a_valid_session_get_401(pool: PgPool) {
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    let response = browser.get("/api/me").await;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        response.body,
        json!({ "code": "unauthenticated", "message": "sign in required" })
    );

    browser
        .cookies
        .insert("discurator_session".to_owned(), "made-up".to_owned());
    assert_eq!(
        browser.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );

    // An expired session.
    let user_id: i64 = sqlx::query_scalar(
        "INSERT INTO users (issuer, subject, name) VALUES ('https://idp.test/', 'old', 'Old') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let token = session::create(&pool, user_id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    browser
        .cookies
        .insert("discurator_session".to_owned(), token);
    assert_eq!(browser.get("/api/me").await.status, StatusCode::OK);
    sqlx::query("UPDATE sessions SET expires_at = now() - interval '1 second'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        browser.get("/api/me").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_provider_there_is_no_oidc_sign_in(pool: PgPool) {
    let mut browser = Browser::new(support::app(pool, Auth::default()));
    assert_eq!(
        browser.get("/api/auth/login").await.status,
        StatusCode::NOT_FOUND
    );
}

#[cfg(debug_assertions)]
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_dev_sign_in_is_off_unless_configured(pool: PgPool) {
    let mut browser = Browser::new(support::app(pool, Auth::default()));
    let response = browser.post("/api/auth/dev-login", None).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert!(response.set_cookie("discurator_session").is_none());
}

#[cfg(debug_assertions)]
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_dev_sign_in_signs_anyone_in(pool: PgPool) {
    let auth = Auth {
        dev_sign_in: true,
        ..Auth::default()
    };
    let mut browser = Browser::new(support::app(pool.clone(), auth));
    let response = browser
        .post(
            "/api/auth/dev-login",
            Some(json!({ "subject": "kim", "name": "Kim", "email": "kim@dev.test" })),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(response.body["name"], "Kim");

    let me = browser.get("/api/me").await;
    assert_eq!(me.status, StatusCode::OK);
    assert_eq!(me.body["email"], "kim@dev.test");
    let issuer: String = sqlx::query_scalar("SELECT issuer FROM users")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(issuer, discurator_server::auth::DEV_ISSUER);

    // An empty body signs in as `dev`, with a JSON Content-Type or none.
    let response = browser.post("/api/auth/dev-login", None).await;
    assert_eq!(response.body["name"], "dev");
    let request =
        Request::post("/api/auth/dev-login").header(header::CONTENT_TYPE, "application/json");
    let response = browser.send(request, Body::empty()).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(response.body["name"], "dev");

    // Anything else must be JSON of the right shape; `Browser::send` fails
    // the test on an error body that isn't JSON.
    for (content_type, body) in [
        ("application/json", "{"),
        ("application/json", r#"{"subject": 7}"#),
        ("text/plain", r#"{"subject": "kim"}"#),
    ] {
        let request =
            Request::post("/api/auth/dev-login").header(header::CONTENT_TYPE, content_type);
        let response = browser.send(request, Body::from(body)).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(response.body["code"], "bad_request", "{body}");
    }
}

/// Run with `cargo test --release` to check: the route isn't compiled in, so
/// even a forced-on `dev_sign_in` does nothing.
#[cfg(not(debug_assertions))]
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn release_builds_have_no_dev_sign_in(pool: PgPool) {
    let auth = Auth {
        dev_sign_in: true,
        ..Auth::default()
    };
    let mut browser = Browser::new(support::app(pool, auth));
    let response = browser.post("/api/auth/dev-login", None).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

/// Not a test: a fake provider for trying sign-in against a running server.
/// It signs everyone in as `alice`, in the `discurator-users` group, or in
/// the comma-separated groups `FAKE_OIDC_GROUPS` names.
///
/// ```bash
/// FAKE_OIDC_PORT=8081 cargo test -p discurator-server --test integration auth::serve_a_fake_provider -- --ignored --exact --nocapture
/// ```
///
/// prints the settings to start the server with.
#[tokio::test]
#[ignore = "serves until interrupted"]
async fn serve_a_fake_provider() {
    let port = std::env::var("FAKE_OIDC_PORT").map_or(8081, |port| port.parse().unwrap());
    let groups = std::env::var("FAKE_OIDC_GROUPS").unwrap_or_else(|_| GROUP.to_owned());
    let groups: Vec<&str> = groups.split(',').map(str::trim).collect();
    let provider = FakeProvider::start_on(port).await;
    provider.sign_in_everyone_as(Person::new("alice", &groups));
    println!(
        "DISCURATOR_OIDC_ISSUER={} DISCURATOR_OIDC_CLIENT_ID={} \
         DISCURATOR_OIDC_CLIENT_SECRET={} DISCURATOR_OIDC_REQUIRED_GROUP={GROUP} \
         DISCURATOR_OIDC_REDIRECT_URL=http://127.0.0.1:8080/api/auth/callback",
        provider.issuer,
        support::fake_oidc::CLIENT_ID,
        support::fake_oidc::CLIENT_SECRET,
    );
    tokio::signal::ctrl_c().await.unwrap();
}
