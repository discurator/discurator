//! An Administrator managing Users (#1329, ADR 0023): adding, changing,
//! disabling and deleting them, what each does to the sessions, tokens and
//! event streams they have, and the last Administrator, who can't be taken away
//! here.

use crate::access::{Household, assert_status, created, household, id, sees, share, shared};
use crate::auth::{GROUP, auth_with, sign_in as sign_in_at};
use crate::copies::lined_up;
use crate::support::{
    self, Browser, EventStream, Response, change_sets_since,
    fake_oidc::{FakeProvider, Person},
    logs::captured_logs,
    newest_change_set,
};
use crate::user_groups::group;

use std::{sync::Arc, time::Duration};

use axum::{Router, http::StatusCode};
use discurator_server::{
    AppState,
    admin::{self, Command, TokensCommand, UsersCommand},
    auth::{self, Auth, Identity, codes, password_sign_in::Passwords, session},
    event_streams::Streams,
    events::Bus,
    router, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;

const OWN: &str = "a password of my own";
const VERIFIER: &str = "a-verifier-only-the-app-knows.with~all_the-allowed-characters-0123";

fn app_with(pool: &PgPool, bus: &Bus, auth: Auth) -> Router {
    router(AppState {
        auth: Arc::new(auth),
        events: bus.clone(),
        ..support::state(pool.clone())
    })
}

/// With password sign-in, and no provider.
fn app(pool: &PgPool, bus: &Bus) -> Router {
    let auth = Auth {
        passwords: Some(Passwords::default()),
        ..Auth::default()
    };
    app_with(pool, bus, auth)
}

async fn sign_in(browser: &mut Browser, username: &str, password: &str) -> Response {
    let body = json!({"username": username, "password": password});
    browser.post("/api/auth/password", Some(body)).await
}

/// Add a User on the command line who has chosen [`OWN`], and return their
/// id and a browser they are signed in with.
async fn signed_up(pool: &PgPool, app: &Router, username: &str, admin: bool) -> (i64, Browser) {
    let new = users::NewUser::check(username, username, None).unwrap();
    let (id, temporary) = users::add(pool, &new, admin).await.unwrap();
    let browser = choose(app, username, temporary.expose()).await;
    (id, browser)
}

/// Sign in with a Temporary password, choosing [`OWN`].
async fn choose(app: &Router, username: &str, temporary: &str) -> Browser {
    let mut browser = Browser::new(app.clone());
    let body = json!({"username": username, "password": temporary, "new_password": OWN});
    let response = browser.post("/api/auth/password", Some(body)).await;
    assert_status(&response, StatusCode::OK);
    browser
}

fn cookie(browser: &Browser) -> String {
    format!("{}={}", session::COOKIE, browser.cookies[session::COOKIE])
}

/// An open stream of whoever `browser` is signed in as, past its start.
async fn stream(app: &Router, browser: &Browser) -> EventStream {
    let mut stream = EventStream::open(app, &cookie(browser), None).await;
    stream.next().await;
    stream
}

async fn change(admin: &mut Browser, id: i64, change: Value) -> Response {
    admin.patch(&format!("/api/users/{id}"), change).await
}

async fn changed(admin: &mut Browser, id: i64, to: Value) -> Value {
    let response = change(admin, id, to).await;
    assert_status(&response, StatusCode::OK);
    response.body
}

async fn token(browser: &mut Browser) -> String {
    let body = json!({"name": "script", "mcp": true});
    let made = created(browser.post("/api/me/tokens", Some(body)).await).await;
    made["token"].as_str().unwrap().to_owned()
}

async fn command(pool: &PgPool, command: UsersCommand) -> anyhow::Result<String> {
    let mut out = Vec::new();
    admin::execute(pool, Command::Users(command), &mut out).await?;
    Ok(String::from_utf8(out).unwrap())
}

fn assert_conflict(response: &Response, says: &str) {
    assert_status(response, StatusCode::CONFLICT);
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(says), "{message}");
}

const LAST: &str = "the last Administrator who can sign in";

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_adds_someone_who_signs_in_with_what_they_were_given(pool: PgPool) {
    let logs = captured_logs();
    let app = app(&pool, &Bus::default());
    let (alex, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let mut stream = stream(&app, &admin).await;

    let body = json!({"username": " Kim ", "name": "Kim Example", "email": "kim@example.test"});
    let given = created(admin.post("/api/users", Some(body.clone())).await).await;
    let kim = id(&given["user"]);
    let mut expected = json!({
        "id": kim,
        "name": "Kim Example",
        "username": "Kim",
        "email": "kim@example.test",
        "password": {"temporary": true, "expires_at": given["user"]["password"]["expires_at"]},
        "identity_provider": false,
        "two_factor": false,
        "is_admin": false,
        "promoted": false,
        "admin_from_group": false,
        "disabled_at": null,
        "created_at": given["user"]["created_at"],
        "last_sign_in_at": null,
        "collections": [],
    });
    assert_eq!(given["user"], expected);
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "user_changed", "user_id": kim})
    );

    let temporary = given["temporary_password"].as_str().unwrap();
    let mut browser = choose(&app, "kim", temporary).await;
    created(
        browser
            .post("/api/collections", Some(json!({"name": "Kim's CDs"})))
            .await,
    )
    .await;

    // Both ways of reading them say what has changed.
    let read = admin.get(&format!("/api/users/{kim}")).await.body;
    expected["password"] = json!({"temporary": false, "expires_at": null});
    expected["last_sign_in_at"] = read["last_sign_in_at"].clone();
    expected["collections"] = read["collections"].clone();
    assert_eq!(read, expected);
    assert!(read["last_sign_in_at"].is_string());
    assert_eq!(read["collections"][0]["name"], "Kim's CDs");
    let all = admin.get("/api/users/managed").await.body;
    assert_eq!(crate::access::ids(&all), [alex, kim]);
    assert_eq!(all[1], read);

    // The username is taken, whatever its case; and what can't be one isn't
    // made into one.
    let again = admin.post("/api/users", Some(body)).await;
    assert_conflict(&again, "username");
    for wrong in [
        json!({"username": "kim example", "name": "Kim"}),
        json!({"username": "sam", "name": " "}),
        json!({"username": "sam", "name": "Sam", "is_admin": true}),
    ] {
        let refused = admin.post("/api/users", Some(wrong)).await;
        assert!(refused.status.is_client_error(), "{:?}", refused.body);
    }
    assert_eq!(users::everyone(&pool).await.unwrap().len(), 2);
    let missing = admin.get("/api/users/999").await;
    assert_status(&missing, StatusCode::NOT_FOUND);

    let logged = logs.text();
    assert!(
        logged.contains(&format!("added a User user={kim} by={alex}")),
        "{logged}"
    );
    assert!(!logged.contains(temporary), "the password is in the log");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_reset_ends_the_sessions_and_the_old_password(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (alex, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, mut browser) = signed_up(&pool, &app, "kim", false).await;
    let mut open = stream(&app, &browser).await;
    let token = token(&mut browser).await;

    let uri = format!("/api/users/{kim}/password");
    let given = admin.post(&uri, Some(json!({}))).await;
    assert_status(&given, StatusCode::OK);
    assert_eq!(given.body["user"]["password"]["temporary"], true);
    open.ended().await;
    assert_status(&browser.get("/api/me").await, StatusCode::UNAUTHORIZED);
    let old = sign_in(&mut browser, "kim", OWN).await;
    assert_status(&old, StatusCode::FORBIDDEN);
    choose(
        &app,
        "kim",
        given.body["temporary_password"].as_str().unwrap(),
    )
    .await;
    // Their tokens are theirs to revoke.
    let mut script = Browser::new(app.clone());
    let me = script.get_with_token("/api/me", &token).await;
    assert_status(&me, StatusCode::OK);

    // Their username stays; and nobody resets their own, which would sign
    // them out before they had seen it.
    let other = admin.post(&uri, Some(json!({"username": "kimmy"}))).await;
    assert_conflict(&other, "already have the username \"kim\"");
    let own = admin
        .post(&format!("/api/users/{alex}/password"), Some(json!({})))
        .await;
    assert_conflict(&own, "your own password");
    assert_status(&admin.get("/api/me").await, StatusCode::OK);
}

/// Someone who came from the provider, given a password too.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_provider_user_can_be_given_a_password_but_not_a_name(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let auth = Auth {
        passwords: Some(Passwords::default()),
        ..auth_with(&provider)
    };
    let app = app_with(&pool, &Bus::default(), auth);
    let (_, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let mut browser = Browser::new(app.clone());
    let sam = Person::new("sam", &[GROUP]);
    let done = sign_in_at(&mut browser, &provider, &sam, "/").await;
    assert_status(&done, StatusCode::SEE_OTHER);
    let sam_id = id(&browser.get("/api/me").await.body);
    let read = admin.get(&format!("/api/users/{sam_id}")).await.body;
    assert_eq!(read["identity_provider"], true);
    assert_eq!(read["password"], Value::Null);

    let uri = format!("/api/users/{sam_id}/password");
    let without = admin.post(&uri, Some(json!({}))).await;
    assert_status(&without, StatusCode::BAD_REQUEST);
    let taken = admin.post(&uri, Some(json!({"username": "ALEX"}))).await;
    assert_conflict(&taken, "username");
    let given = admin.post(&uri, Some(json!({"username": "sam"}))).await;
    assert_status(&given, StatusCode::OK);
    // They had no password to lose, so they stay signed in.
    assert_status(&browser.get("/api/me").await, StatusCode::OK);
    let temporary = given.body["temporary_password"].as_str().unwrap();
    let mut other = choose(&app, "sam", temporary).await;
    assert_eq!(id(&other.get("/api/me").await.body), sam_id);

    // What the provider decides can't be changed here, by either of them.
    for to in [json!({"name": "Samuel"}), json!({"email": null})] {
        let refused = change(&mut admin, sam_id, to.clone()).await;
        assert_conflict(&refused, "come from the identity provider");
        assert_conflict(
            &other.patch("/api/me", to).await,
            "come from the identity provider",
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn names_and_addresses_change_by_an_admin_or_the_user(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (_, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, mut browser) = signed_up(&pool, &app, "kim", false).await;
    let to = json!({"name": " Kim Example ", "email": "kim@example.test"});
    let user = changed(&mut admin, kim, to).await;
    assert_eq!(user["name"], "Kim Example");
    assert_eq!(user["email"], "kim@example.test");
    // What is left out stays, and null is none.
    let user = changed(&mut admin, kim, json!({})).await;
    assert_eq!(user["email"], "kim@example.test");
    let user = changed(&mut admin, kim, json!({"email": null})).await;
    assert_eq!(user["email"], Value::Null);
    assert_eq!(user["name"], "Kim Example");

    let own = browser
        .patch("/api/me", json!({"name": "Kim", "email": "k@example.test"}))
        .await;
    assert_status(&own, StatusCode::OK);
    let me = browser.get("/api/me").await.body;
    assert_eq!(
        (&me["name"], &me["email"]),
        (&json!("Kim"), &json!("k@example.test"))
    );
    for wrong in [
        json!({"name": ""}),
        json!({"email": "not an address"}),
        json!({"is_admin": true}),
        json!({"username": "kimmy"}),
    ] {
        let refused = browser.patch("/api/me", wrong).await;
        assert!(refused.status.is_client_error(), "{:?}", refused.body);
    }
    assert_eq!(browser.get("/api/me").await.body["is_admin"], false);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn becoming_an_admin_and_no_longer_one_count_at_once(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (_, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, mut browser) = signed_up(&pool, &app, "kim", false).await;
    for is_admin in [true, false] {
        let mut open = stream(&app, &browser).await;
        let user = changed(&mut admin, kim, json!({"is_admin": is_admin})).await;
        assert_eq!(
            (&user["is_admin"], &user["promoted"]),
            (&json!(is_admin), &json!(is_admin))
        );
        // The stream knew them as what they were.
        open.ended().await;
        let all = browser.get("/api/users/managed").await;
        let expected = if is_admin {
            StatusCode::OK
        } else {
            StatusCode::FORBIDDEN
        };
        assert_status(&all, expected);
    }
    // Saying so again changes nothing, and ends nothing.
    let mut open = stream(&app, &browser).await;
    changed(&mut admin, kim, json!({"is_admin": false})).await;
    assert_eq!(open.next_event().await.1["type"], "user_changed");
    assert!(open.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_providers_admins_cant_be_demoted_here(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (_, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, _) = signed_up(&pool, &app, "kim", false).await;
    sqlx::query("UPDATE users SET admin_from_group = true WHERE id = $1")
        .bind(kim)
        .execute(&pool)
        .await
        .unwrap();
    let refused = change(&mut admin, kim, json!({"is_admin": false, "name": "K"})).await;
    assert_conflict(&refused, "admin group makes them an Administrator");
    let read = admin.get(&format!("/api/users/{kim}")).await.body;
    assert_eq!(read["name"], "kim", "none of the change is made");
    // Promoting them too is a second reason.
    let user = changed(&mut admin, kim, json!({"is_admin": true})).await;
    assert_eq!(
        (&user["promoted"], &user["admin_from_group"]),
        (&json!(true), &json!(true))
    );
}

/// Everything a User can come in with, before, during and after.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disabled_user_is_out_everywhere_until_they_are_enabled(pool: PgPool) {
    let logs = captured_logs();
    let app = app(&pool, &Bus::default());
    let (alex, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, mut browser) = signed_up(&pool, &app, "kim", true).await;
    created(
        browser
            .post("/api/collections", Some(json!({"name": "Kim's CDs"})))
            .await,
    )
    .await;
    let token = token(&mut browser).await;
    let mut open = stream(&app, &browser).await;
    let mut others = stream(&app, &admin).await;
    let mut script = Browser::new(app.clone());
    let allow = json!({
        "code_challenge": codes::challenge_of(VERIFIER),
        "redirect_uri": "discurator://signed-in",
        "device": "Studio",
    });
    let allowed = browser.post("/api/auth/device/allow", Some(allow)).await;
    assert_status(&allowed, StatusCode::OK);
    let redirect = url::Url::parse(allowed.body["redirect_to"].as_str().unwrap()).unwrap();
    let code = redirect.query_pairs().next().unwrap().1.into_owned();
    let exchange = json!({"code": code, "code_verifier": VERIFIER});
    let mcp = || {
        axum::http::Request::post("/api/mcp")
            .header("host", "discurator.example.test")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
    };
    users_mcp_on(&pool).await;
    let ping = || axum::body::Body::from(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#);
    let answered = script.send(mcp(), ping()).await;
    assert_status(&answered, StatusCode::OK);

    let user = changed(&mut admin, kim, json!({"disabled": true})).await;
    let disabled_at = user["disabled_at"].clone();
    assert!(disabled_at.is_string());
    assert_eq!(user["collections"][0]["name"], "Kim's CDs");
    open.ended().await;
    let refused = browser.get("/api/me").await;
    assert_status(&refused, StatusCode::UNAUTHORIZED);
    let refused = script.get_with_token("/api/me", &token).await;
    assert_status(&refused, StatusCode::UNAUTHORIZED);
    let refused = script.send(mcp(), ping()).await;
    assert_status(&refused, StatusCode::UNAUTHORIZED);
    let refused = script
        .post("/api/auth/device/token", Some(exchange.clone()))
        .await;
    assert_status(&refused, StatusCode::BAD_REQUEST);
    // The same answer as a wrong password, or one for nobody.
    let right = sign_in(&mut script, "kim", OWN).await;
    let nobody = sign_in(&mut script, "nobody", OWN).await;
    assert_status(&right, StatusCode::FORBIDDEN);
    assert_eq!(right.body, nobody.body);
    assert!(!script.cookies.contains_key(session::COOKIE));
    // Nor is a disabled Administrator someone to ask.
    let admins = admin.get("/api/admins").await.body;
    assert_eq!(crate::access::ids(&admins), [alex]);
    // Everyone else goes on.
    assert_eq!(others.next_event().await.1["type"], "user_changed");
    assert!(others.is_quiet().await);

    // Disabling again keeps when it was.
    let user = changed(&mut admin, kim, json!({"disabled": true})).await;
    assert_eq!(user["disabled_at"], disabled_at);

    let user = changed(&mut admin, kim, json!({"disabled": false})).await;
    assert_eq!(user["disabled_at"], Value::Null);
    // The old session and code stay gone; the token and the password work.
    assert_status(&browser.get("/api/me").await, StatusCode::UNAUTHORIZED);
    let refused = script.post("/api/auth/device/token", Some(exchange)).await;
    assert_status(&refused, StatusCode::BAD_REQUEST);
    let me = script.get_with_token("/api/me", &token).await;
    assert_status(&me, StatusCode::OK);
    assert_status(&sign_in(&mut browser, "kim", OWN).await, StatusCode::OK);
    assert_status(&browser.get("/api/me").await, StatusCode::OK);

    let logged = logs.text();
    assert!(
        logged.contains(&format!("changed a User user={kim} by={alex}")),
        "{logged}"
    );
    assert!(logged.contains("this User is disabled"), "{logged}");
}

async fn users_mcp_on(pool: &PgPool) {
    let mut settings = discurator_server::settings::get(pool).await.unwrap();
    settings.mcp_enabled = true;
    discurator_server::settings::put(pool, settings)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_provider_doesnt_let_a_disabled_user_in(pool: PgPool) {
    let provider = FakeProvider::start().await;
    let app = app_with(&pool, &Bus::default(), auth_with(&provider));
    let sam = Person::new("sam", &[GROUP]);
    let mut browser = Browser::new(app.clone());
    sign_in_at(&mut browser, &provider, &sam, "/").await;
    let sam_id = id(&browser.get("/api/me").await.body);
    let disable = UsersCommand::Disable {
        user: sam_id.to_string(),
    };
    command(&pool, disable).await.unwrap();

    let mut again = Browser::new(app.clone());
    let refused = sign_in_at(&mut again, &provider, &sam, "/").await;
    assert_status(&refused, StatusCode::FORBIDDEN);
    assert_eq!(refused.body["message"], auth::DISABLED);
    assert!(!again.cookies.contains_key(session::COOKIE));
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM sessions")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    // Nor are they made anew.
    assert_eq!(users::everyone(&pool).await.unwrap().len(), 1);

    let enable = UsersCommand::Enable {
        user: "sam".to_owned(),
    };
    assert!(command(&pool, enable).await.is_err(), "Sam has no username");
    let enable = UsersCommand::Enable {
        user: sam_id.to_string(),
    };
    command(&pool, enable).await.unwrap();
    let done = sign_in_at(&mut again, &provider, &sam, "/").await;
    assert_status(&done, StatusCode::SEE_OTHER);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_last_admin_stays_but_the_command_line_can_take_them_away(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (alex, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, _) = signed_up(&pool, &app, "kim", false).await;
    // Administrators who can't sign in with what is on don't count: one from a
    // provider that isn't set, one disabled, and one whose Temporary
    // password has expired.
    let identity = Identity {
        issuer: "https://idp.example.test".to_owned(),
        subject: "sam".to_owned(),
        name: "Sam".to_owned(),
        email: None,
    };
    let sam = auth::sign_in(&pool, &identity).await.unwrap().id;
    users::set_admin(&pool, sam, true).await.unwrap();
    let (robin, _) = signed_up(&pool, &app, "robin", true).await;
    changed(&mut admin, robin, json!({"disabled": true})).await;
    let new = users::NewUser::check("jo", "Jo", None).unwrap();
    let (jo, _) = users::add(&pool, &new, true).await.unwrap();
    sqlx::query("UPDATE users SET password_expires_at = now() WHERE id = $1")
        .bind(jo)
        .execute(&pool)
        .await
        .unwrap();

    let uri = format!("/api/users/{alex}");
    for _ in 0..2 {
        assert_conflict(
            &change(&mut admin, alex, json!({"disabled": true})).await,
            LAST,
        );
        assert_conflict(
            &change(&mut admin, alex, json!({"is_admin": false})).await,
            LAST,
        );
        assert_conflict(&admin.delete(&uri).await, LAST);
        // The others can be, as they aren't the last.
        changed(&mut admin, robin, json!({"is_admin": false})).await;
        changed(&mut admin, sam, json!({"is_admin": false})).await;
    }
    changed(&mut admin, alex, json!({"name": "Alex"})).await;

    // With another who can sign in, it may be oneself.
    changed(&mut admin, kim, json!({"is_admin": true})).await;
    changed(&mut admin, alex, json!({"is_admin": false})).await;
    assert_status(
        &admin.get("/api/users/managed").await,
        StatusCode::FORBIDDEN,
    );

    // The command line is the way back in, so nothing holds it.
    let disable = UsersCommand::Disable {
        user: "kim".to_owned(),
    };
    let printed = command(&pool, disable).await.unwrap();
    assert!(printed.contains("is disabled"), "{printed}");
}

/// Two Administrators, each taking the other's away at the same moment,
/// whichever way: one of them stays.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_requests_at_once_leave_an_admin(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (alex, mut admin) = signed_up(&pool, &app, "alex", true).await;
    let (kim, _) = signed_up(&pool, &app, "kim", true).await;
    let uri = |id: i64| format!("/api/users/{id}");
    for (first, second) in [
        (json!({"disabled": true}), json!({"disabled": true})),
        (json!({"is_admin": false}), json!({"disabled": true})),
        (json!({"disabled": true}), json!({"is_admin": false})),
        (json!({"is_admin": false}), Value::Null),
    ] {
        for id in [alex, kim] {
            users::set_admin(&pool, id, true).await.unwrap();
        }
        assert_status(&sign_in(&mut admin, "alex", OWN).await, StatusCode::OK);
        let mut kims = Browser::new(app.clone());
        assert_status(&sign_in(&mut kims, "kim", OWN).await, StatusCode::OK);
        let mut alexs = Browser::new(app.clone());
        alexs.cookies = admin.cookies.clone();
        // The first waits for Kim's row, and the second for the first.
        let gate = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE";
        let (to_kim, to_alex) = (uri(kim), uri(alex));
        let (one, two) = lined_up(
            &pool,
            (gate, kim),
            async move { alexs.patch(&to_kim, first).await },
            async move {
                match second {
                    Value::Null => kims.delete(&to_alex).await,
                    second => kims.patch(&to_alex, second).await,
                }
            },
        )
        .await;
        assert_status(&one, StatusCode::OK);
        assert_conflict(&two, LAST);
        changed(&mut admin, kim, json!({"disabled": false})).await;
    }
}

/// The household, with an Administrator who signs in with a password.
async fn house(pool: &PgPool, bus: &Bus) -> (Household, i64, Browser) {
    bus.sharing().reload(pool).await.unwrap();
    let house = household(pool, bus).await;
    let (robin, admin) = signed_up(pool, &app(pool, bus), "robin", true).await;
    (house, robin, admin)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_deleted_user_leaves_their_name_in_the_history_and_no_access(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, robin, mut admin) = house(&pool, &bus).await;
    let app = app(&pool, &bus);
    let (kim, sam, collection) = (house.kim.id, house.sam.id, house.ids.collection);
    let family = group(&mut admin, "Family", &[sam]).await;
    let hidden = json!({
        "household_access": "hidden",
        "grants": [{"user_id": sam, "access": "edit"}],
    });
    shared(&mut house.kim.browser, collection, hidden).await;
    assert!(sees(&mut house.sam.browser, house.ids).await);
    let edited = crate::access::edits(&mut house.sam.browser, house.ids).await;
    assert_eq!(edited, StatusCode::OK);
    let mut open = stream(&app, &house.sam.browser).await;
    let mut alexs = stream(&app, &house.alex.browser).await;
    let mut kims = stream(&app, &house.kim.browser).await;

    // Kim owns something, and it is named.
    let refused = admin.delete(&format!("/api/users/{kim}")).await;
    assert_conflict(
        &refused,
        "they own \"Kim's CDs\": give it another owner first",
    );

    let since = newest_change_set(&mut house.kim.browser).await;
    let gone = admin.delete(&format!("/api/users/{sam}")).await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    open.ended().await;
    assert_status(
        &house.sam.browser.get("/api/me").await,
        StatusCode::UNAUTHORIZED,
    );
    let again = admin.delete(&format!("/api/users/{sam}")).await;
    assert_status(&again, StatusCode::NOT_FOUND);

    // Kim hears of all three, and Alex, who can't see the Collection, not
    // of that.
    let deleted = json!({"type": "user_deleted", "user_id": sam});
    let left = json!({"type": "user_group_changed", "user_group_id": family});
    for stream in [&mut kims, &mut alexs] {
        assert_eq!(stream.next_event().await.1, deleted);
        assert_eq!(stream.next_event().await.1, left);
    }
    assert_eq!(
        kims.next_event().await.1,
        json!({"type": "collection_changed", "collection_id": collection})
    );
    assert!(alexs.is_quiet().await);

    // The grant going is a change of the Collection's, by who deleted them.
    let sets = change_sets_since(&mut house.kim.browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0]["user"]["id"], robin);
    let uri = format!("/api/collections/{collection}/sharing");
    let sharing = house.kim.browser.get(&uri).await.body;
    assert_eq!(sharing["grants"], json!([]));
    // And what they did still says who.
    let feed = house.kim.browser.get("/api/change-sets?limit=200").await;
    assert!(feed.body.to_string().contains("\"Sam\""), "{:?}", feed.body);
}

/// An Administrator who deletes themself, and has a Grant: the Change set is by
/// someone who is gone when it's done.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_can_delete_themself(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, robin, mut admin) = house(&pool, &bus).await;
    signed_up(&pool, &app(&pool, &bus), "jo", true).await;
    let grant = json!({
        "household_access": "hidden",
        "grants": [{"user_id": robin, "access": "view"}],
    });
    shared(&mut house.kim.browser, house.ids.collection, grant).await;
    let since = newest_change_set(&mut house.kim.browser).await;
    let gone = admin.delete(&format!("/api/users/{robin}")).await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    let sets = change_sets_since(&mut house.kim.browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert!(sets[0].to_string().contains("\"robin\""), "{:?}", sets[0]);
}

/// Sharing with someone while they are deleted, in either order.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_grant_made_while_they_are_deleted_doesnt_stay_behind(pool: PgPool) {
    let bus = Bus::default();
    let (house, _, admin) = house(&pool, &bus).await;
    let (sam, alex, collection) = (house.sam.id, house.alex.id, house.ids.collection);
    let gate = "SELECT 1 FROM users WHERE id = $1 FOR UPDATE";
    let mut kims = house.kim.browser;
    let app = app(&pool, &bus);
    let share_with = |who: i64| json!({"household_access": "hidden", "grants": [{"user_id": who, "access": "view"}]});
    let copy_of = |browser: &Browser| {
        let mut copy = Browser::new(app.clone());
        copy.cookies = browser.cookies.clone();
        copy
    };

    // The grant first: the delete finds it, and takes it along.
    let (mut one, mut two) = (copy_of(&kims), copy_of(&admin));
    let with = share_with(sam);
    let (granted, gone) = lined_up(
        &pool,
        (gate, sam),
        async move { share(&mut one, collection, with).await },
        async move { two.delete(&format!("/api/users/{sam}")).await },
    )
    .await;
    assert_status(&granted, StatusCode::OK);
    assert_status(&gone, StatusCode::NO_CONTENT);
    let uri = format!("/api/collections/{collection}/sharing");
    assert_eq!(kims.get(&uri).await.body["grants"], json!([]));

    // The delete first: there is nobody to share with.
    let (mut one, mut two) = (copy_of(&admin), copy_of(&kims));
    let with = share_with(alex);
    let (gone, granted) = lined_up(
        &pool,
        (gate, alex),
        async move { one.delete(&format!("/api/users/{alex}")).await },
        async move { share(&mut two, collection, with).await },
    )
    .await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    assert_status(&granted, StatusCode::BAD_REQUEST);
}

/// A stream finds out on its own when what it was opened with stops
/// working, for what doesn't tell it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_open_stream_notices_what_the_command_line_did(pool: PgPool) {
    let bus = Bus::with_streams(256, Streams::rechecking_every(Duration::from_millis(50)));
    let app = app(&pool, &bus);
    let (kim, mut browser) = signed_up(&pool, &app, "kim", false).await;
    let who = || kim.to_string();

    // Nothing has happened, so it stays open through several checks.
    let mut open = stream(&app, &browser).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(open.is_quiet().await);

    // Signing out.
    let mut other = Browser::new(app.clone());
    assert_status(&sign_in(&mut other, "kim", OWN).await, StatusCode::OK);
    let mut others = stream(&app, &other).await;
    let out = other.post("/api/auth/logout", None).await;
    assert!(out.status.is_success(), "{:?}", out.body);
    others.ended().await;
    assert!(open.is_quiet().await);

    // Becoming an Administrator.
    command(&pool, UsersCommand::Promote { user: who() })
        .await
        .unwrap();
    open.ended().await;

    // A revoked token.
    let token = token(&mut browser).await;
    let mut tokens = stream_with_token(&app, &token).await;
    let revoke = TokensCommand::Revoke {
        id: None,
        user: Some(who()),
    };
    admin::execute(&pool, Command::Tokens(revoke), &mut Vec::new())
        .await
        .unwrap();
    tokens.ended().await;

    // Disabled, and deleted.
    let mut open = stream(&app, &browser).await;
    command(&pool, UsersCommand::Disable { user: who() })
        .await
        .unwrap();
    open.ended().await;
    command(&pool, UsersCommand::Enable { user: who() })
        .await
        .unwrap();
    assert_status(&sign_in(&mut browser, "kim", OWN).await, StatusCode::OK);
    let mut open = stream(&app, &browser).await;
    command(&pool, UsersCommand::Delete { user: who() })
        .await
        .unwrap();
    open.ended().await;
}

async fn stream_with_token(app: &Router, token: &str) -> EventStream {
    let mut stream =
        EventStream::open_with(app, ("authorization", &format!("Bearer {token}")), None).await;
    stream.next().await;
    stream
}

/// Changing one's own password ends the other sessions' streams, and keeps
/// this one's.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_new_password_ends_only_the_other_sessions_streams(pool: PgPool) {
    let app = app(&pool, &Bus::default());
    let (_, mut browser) = signed_up(&pool, &app, "kim", false).await;
    let mut other = Browser::new(app.clone());
    assert_status(&sign_in(&mut other, "kim", OWN).await, StatusCode::OK);
    let mut kept = stream(&app, &browser).await;
    let mut ended = stream(&app, &other).await;
    let to = json!({"current_password": OWN, "new_password": "another of my own"});
    let done = browser.put("/api/me/password", to).await;
    assert_status(&done, StatusCode::NO_CONTENT);
    ended.ended().await;
    assert!(kept.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_command_line_disables_enables_and_deletes(pool: PgPool) {
    let bus = Bus::default();
    let (mut house, _, _) = house(&pool, &bus).await;
    let kim = house.kim.id;
    let sam = house.sam.id;
    let grant = json!({
        "household_access": "hidden",
        "grants": [{"user_id": sam, "access": "view"}],
    });
    shared(&mut house.kim.browser, house.ids.collection, grant).await;
    let user = || "robin".to_owned();

    let printed = command(&pool, UsersCommand::Disable { user: user() }).await;
    assert!(printed.unwrap().contains("robin (#4) is disabled"));
    let printed = command(&pool, UsersCommand::Disable { user: user() }).await;
    assert!(printed.unwrap().contains("was already disabled"));
    let listed = command(&pool, UsersCommand::List).await.unwrap();
    let line = listed.lines().find(|line| line.contains("robin")).unwrap();
    assert_eq!(line.matches("UTC").count(), 2, "{listed}");
    let reset = UsersCommand::ResetPassword {
        user: user(),
        username: None,
    };
    let printed = command(&pool, reset).await.unwrap();
    assert!(printed.contains("They are disabled"), "{printed}");
    let printed = command(&pool, UsersCommand::Enable { user: user() }).await;
    assert!(printed.unwrap().contains("is enabled again"));
    let printed = command(&pool, UsersCommand::Enable { user: user() }).await;
    assert!(printed.unwrap().contains("wasn't disabled"));

    let owner = UsersCommand::Delete {
        user: kim.to_string(),
    };
    let refused = command(&pool, owner).await.unwrap_err().to_string();
    assert!(refused.contains("Kim's CDs"), "{refused}");
    // With a grant, whose going the history has as the system's.
    let since = newest_change_set(&mut house.kim.browser).await;
    let delete = UsersCommand::Delete {
        user: sam.to_string(),
    };
    let printed = command(&pool, delete).await.unwrap();
    assert!(printed.contains("Deleted Sam"), "{printed}");
    let sets = change_sets_since(&mut house.kim.browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0]["via"], "system");
    // The last Administrator too.
    let printed = command(&pool, UsersCommand::Delete { user: user() }).await;
    assert!(printed.unwrap().contains("Deleted robin"));
}
