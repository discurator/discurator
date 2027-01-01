//! Linking Collections to Discogs accounts (`/api/collections/{id}/discogs`),
//! the folders and fields kept of them, and asking Discogs with each
//! Collection's token, against a fake Discogs (`tests/fixtures/discogs/`).

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use chrono::{DateTime, Utc};
use discurator_server::{
    auth::{self, Identity, session},
    discogs::Settings,
    router,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream, Response,
    clock::{settle, until},
    fake_discogs::{
        CONTACT, FakeDiscogs, OTHER_TOKEN, OTHER_USER_ID, OTHER_USERNAME, TOKEN, USER_ID, USERNAME,
    },
    logs::captured_logs,
};

/// The Wall = ザ・ウォール (JP 2000).
const THE_WALL: i64 = 7789130;

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

/// A browser on `app`, signed in as a new User called `name`.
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

/// A fake Discogs and the app asking it, with a secret key.
async fn setup(pool: &PgPool) -> (FakeDiscogs, Router) {
    let fake = FakeDiscogs::start().await;
    let app = support::app_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    (fake, app)
}

async fn create_collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

async fn link(browser: &mut Browser, collection: i64, token: &str) -> Response {
    browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": token}),
        )
        .await
}

/// The folders' ids and names.
fn folders(list: &Value) -> Vec<(i64, String)> {
    list["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| {
            (
                folder["id"].as_i64().unwrap(),
                folder["name"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

/// The field with `role`.
fn field<'a>(list: &'a Value, role: &str) -> &'a Value {
    list["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["role"] == role)
        .unwrap_or_else(|| panic!("no {role} field in {list}"))
}

/// A dropdown's options' grades, by option.
fn grades(field: &Value) -> Vec<(String, Value)> {
    field["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| {
            (
                option["value"].as_str().unwrap().to_owned(),
                option["grade"].clone(),
            )
        })
        .collect()
}

/// How many rows `table` has.
async fn count(pool: &PgPool, table: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

fn at(value: &Value) -> DateTime<Utc> {
    value.as_str().unwrap().parse().unwrap()
}

/// Two Collections, each linked to its own Discogs account: the issue's
/// done-when.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_collections_link_to_two_accounts(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let kims = create_collection(&mut kim, "Kim's CDs").await;
    let sams = create_collection(&mut sam, "Sam's CDs").await;

    let unlinked = kim.get(&format!("/api/collections/{kims}/discogs")).await;
    assert_ok(&unlinked);
    assert_eq!(unlinked.body, json!({"account": null, "secret_key": true}));

    let linked = link(&mut kim, kims, TOKEN).await;
    assert_ok(&linked);
    assert_eq!(linked.body["username"], USERNAME);
    assert_eq!(linked.body["discogs_user_id"], USER_ID);
    assert!(linked.body["verified_at"].is_string());
    assert_eq!(linked.body["refreshed_at"], linked.body["verified_at"]);
    // Who the token is, then the account's folders and fields.
    let paths: Vec<String> = fake.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        [
            "/oauth/identity".to_owned(),
            format!("/users/{USERNAME}/collection/folders"),
            format!("/users/{USERNAME}/collection/fields"),
        ]
    );

    let linked = link(&mut sam, sams, OTHER_TOKEN).await;
    assert_ok(&linked);
    assert_eq!(linked.body["username"], OTHER_USERNAME);
    assert_eq!(linked.body["discogs_user_id"], OTHER_USER_ID);

    let link = kim.get(&format!("/api/collections/{kims}/discogs")).await;
    assert_eq!(link.body["account"]["username"], USERNAME);
    let link = kim.get(&format!("/api/collections/{sams}/discogs")).await;
    assert_eq!(link.body["account"]["username"], OTHER_USERNAME);

    // "Linked as <username>" on the Collections themselves.
    let list = kim.get("/api/collections").await;
    let usernames: Vec<(&str, &Value)> = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap(), &c["discogs_username"]))
        .collect();
    assert_eq!(
        usernames,
        [
            ("Kim's CDs", &json!(USERNAME)),
            ("Sam's CDs", &json!(OTHER_USERNAME))
        ]
    );

    // Each has its own account's folders and fields.
    let kims_folders = kim
        .get(&format!("/api/collections/{kims}/discogs/folders"))
        .await;
    assert_ok(&kims_folders);
    assert_eq!(
        folders(&kims_folders.body),
        [
            (0, "All".to_owned()),
            (2000001, "Folder 1".to_owned()),
            (2000002, "Folder 2".to_owned()),
            (1, "Uncategorized".to_owned()),
            (2000003, "Folder 3".to_owned()),
        ]
    );
    assert_eq!(kims_folders.body["folders"][0]["count"], 428);
    let sams_folders = kim
        .get(&format!("/api/collections/{sams}/discogs/folders"))
        .await;
    assert_eq!(
        folders(&sams_folders.body),
        [(0, "All".to_owned()), (1, "Uncategorized".to_owned())]
    );

    // The recorded account's fields: its Sleeve Condition has its own
    // options, which aren't grades, and it added a Sleeve Type.
    let kims_fields = kim
        .get(&format!("/api/collections/{kims}/discogs/fields"))
        .await;
    assert_ok(&kims_fields);
    let media = field(&kims_fields.body, "media_condition");
    assert_eq!(media["id"], 1);
    assert_eq!(media["kind"], "dropdown");
    assert_eq!(
        grades(media),
        [
            ("Mint (M)".to_owned(), json!("M")),
            ("Near Mint (NM or M-)".to_owned(), json!("NM")),
            ("Very Good Plus (VG+)".to_owned(), json!("VG+")),
            ("Very Good (VG)".to_owned(), json!("VG")),
            ("Good Plus (G+)".to_owned(), json!("G+")),
            ("Good (G)".to_owned(), json!("G")),
            ("Fair (F)".to_owned(), json!("F")),
            ("Poor (P)".to_owned(), json!("P")),
        ]
    );
    let sleeve = field(&kims_fields.body, "sleeve_condition");
    assert_eq!(sleeve["id"], 2);
    assert!(grades(sleeve).iter().all(|(_, grade)| grade.is_null()));
    let sleeve_type = field(&kims_fields.body, "sleeve_type");
    assert_eq!(sleeve_type["id"], 4);
    assert_eq!(sleeve_type["options"][3]["value"], "CD: Digipak");
    let notes = field(&kims_fields.body, "notes");
    assert_eq!(
        (&notes["id"], &notes["kind"]),
        (&json!(3), &json!("textarea"))
    );
    assert_eq!(notes["options"], json!([]));

    // Discogs' default fields: grades, Generic and No Cover; no Sleeve Type.
    let sams_fields = kim
        .get(&format!("/api/collections/{sams}/discogs/fields"))
        .await;
    let sleeve = field(&sams_fields.body, "sleeve_condition");
    let grades = grades(sleeve);
    assert_eq!(grades[8], ("Generic".to_owned(), json!("Generic")));
    assert_eq!(grades[9], ("Not Graded".to_owned(), Value::Null));
    assert_eq!(grades[10], ("No Cover".to_owned(), json!("No Cover")));
    assert_eq!(sams_fields.body["fields"].as_array().unwrap().len(), 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_account_links_to_only_one_collection(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let first = create_collection(&mut kim, "CDs").await;
    let second = create_collection(&mut kim, "Vinyl").await;
    assert_ok(&link(&mut kim, first, TOKEN).await);

    let refused = link(&mut kim, second, TOKEN).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    let message = refused.body["message"].as_str().unwrap();
    assert!(message.contains(USERNAME), "{message}");
    assert!(message.contains("\"CDs\""), "{message}");
    // Refused once Discogs said whose it is, before anything else.
    assert_eq!(fake.requests().len(), 3 + 1);
    let link_status = kim.get(&format!("/api/collections/{second}/discogs")).await;
    assert_eq!(link_status.body["account"], Value::Null);

    // Linking the same Collection again is fine, and so is giving it
    // another account, which frees the first.
    assert_ok(&link(&mut kim, first, TOKEN).await);
    let relinked = link(&mut kim, first, OTHER_TOKEN).await;
    assert_ok(&relinked);
    assert_eq!(relinked.body["username"], OTHER_USERNAME);
    let folders = kim
        .get(&format!("/api/collections/{first}/discogs/folders"))
        .await;
    assert_eq!(folders.body["folders"].as_array().unwrap().len(), 2);
    assert_ok(&link(&mut kim, second, TOKEN).await);

    // Unlinking frees an account too.
    let unlinked = kim
        .delete(&format!("/api/collections/{second}/discogs"))
        .await;
    assert_eq!(unlinked.status, StatusCode::NO_CONTENT);
    assert_ok(&link(&mut kim, first, TOKEN).await);

    // The database refuses it as well.
    let duplicate = sqlx::query(
        "INSERT INTO discogs_accounts (collection_id, discogs_user_id, username, token, \
         verified_at) VALUES ($1, $2, 'x', '\\x00', now())",
    )
    .bind(second)
    .bind(USER_ID)
    .execute(&pool)
    .await;
    let error = duplicate.unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().constraint(),
        Some("discogs_accounts_account")
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_discogs_refuses_isnt_linked(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;

    let refused = link(&mut kim, collection, "not-a-real-token").await;
    assert_error(&refused, StatusCode::UNPROCESSABLE_ENTITY, "unprocessable");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("Discogs refused the token")
    );
    assert_eq!(fake.requests().len(), 1);

    for (token, why) in [("", "empty"), ("   ", "empty"), ("two words", "isn't")] {
        let refused = link(&mut kim, collection, token).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
        assert!(refused.body["message"].as_str().unwrap().contains(why));
    }
    let extra = kim
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": TOKEN, "username": "someone"}),
        )
        .await;
    assert_error(&extra, StatusCode::BAD_REQUEST, "bad_request");
    assert_eq!(fake.requests().len(), 1);

    let status = kim
        .get(&format!("/api/collections/{collection}/discogs"))
        .await;
    assert_eq!(status.body["account"], Value::Null);
    let missing = link(&mut kim, 999_999, TOKEN).await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_secret_key_nothing_is_linked(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let app = support::app_with_discogs(pool.clone(), fake.client(), None);
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    let status = kim
        .get(&format!("/api/collections/{collection}/discogs"))
        .await;
    assert_eq!(status.body, json!({"account": null, "secret_key": false}));
    let refused = link(&mut kim, collection, TOKEN).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("DISCURATOR_SECRET_KEY")
    );
    assert!(fake.requests().is_empty());
    assert_eq!(count(&pool, "discogs_accounts").await, 0);
}

/// The token goes in once and never comes out: not in a response, a log
/// line (at every level, the HTTP clients' included), or the database.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_token_never_shows(pool: PgPool) {
    const SECRET: &str = "s3cretDiscogsT0kenThatMustNeverShow";
    let captured = captured_logs();

    let (fake, app) = setup(&pool).await;
    fake.add_account(SECRET, 1000003, "secret-user");
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;

    let mut responses = vec![link(&mut kim, collection, SECRET).await];
    let base = format!("/api/collections/{collection}/discogs");
    for path in [
        base.clone(),
        format!("{base}/folders"),
        format!("{base}/fields"),
        format!("/api/collections/{collection}"),
        "/api/collections".to_owned(),
        format!("/api/discogs/releases/{THE_WALL}"),
        "/api/discogs/releases?barcode=4988006782730".to_owned(),
    ] {
        responses.push(kim.get(&path).await);
    }
    responses.push(kim.post(&format!("{base}/refresh"), None).await);
    // A refused token, and a link refused for another reason.
    let second = create_collection(&mut kim, "Vinyl").await;
    responses.push(link(&mut kim, second, SECRET).await);
    fake.revoke(SECRET);
    responses.push(kim.post(&format!("{base}/refresh"), None).await);
    responses.push(link(&mut kim, collection, SECRET).await);

    for response in &responses {
        assert!(response.status.as_u16() < 500, "{:?}", response.body);
        assert!(
            !response.body.to_string().contains(SECRET),
            "{:?}",
            response.body
        );
        for value in response.headers.values() {
            assert!(!String::from_utf8_lossy(value.as_bytes()).contains(SECRET));
        }
    }
    // Discogs got it, every time, in the header.
    // Linking, the lookup, the search, refreshing, the refused link (who
    // it is), and the two after revoking it.
    assert_eq!(fake.requests_with(SECRET).len(), 3 + 1 + 1 + 3 + 1 + 1 + 1);

    let logged = captured.text();
    assert!(logged.contains("linked a Collection to Discogs"));
    assert!(!logged.contains(SECRET));

    let sealed: Vec<u8> =
        sqlx::query_scalar("SELECT token FROM discogs_accounts WHERE collection_id = $1")
            .bind(collection)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(!sealed.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
}

/// The token is sealed with the server's key for its Collection: another
/// key, or the sealed token moved to another Collection, fails cleanly.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_token_opens_only_with_its_key_and_collection(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let first = create_collection(&mut kim, "CDs").await;
    let second = create_collection(&mut kim, "Vinyl").await;
    assert_ok(&link(&mut kim, first, TOKEN).await);
    assert_ok(&link(&mut kim, second, OTHER_TOKEN).await);
    let search = format!("/api/discogs/releases/{THE_WALL}?collection_id={first}");
    assert_ok(&kim.get(&search).await);

    // The server restarted with another key.
    let other_key =
        support::app_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let mut elsewhere = sign_in(&pool, &other_key, "Sam").await;
    fake.clear_requests();
    let refused = elsewhere.get(&search).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("doesn't open with the server's secret key")
    );
    let refresh = elsewhere
        .post(&format!("/api/collections/{first}/discogs/refresh"), None)
        .await;
    assert_error(&refresh, StatusCode::CONFLICT, "conflict");
    assert!(fake.requests().is_empty());
    // What it knows without the token still shows; linking again mends it.
    let status = elsewhere
        .get(&format!("/api/collections/{first}/discogs"))
        .await;
    assert_eq!(status.body["account"]["username"], USERNAME);
    assert_ok(&link(&mut elsewhere, first, TOKEN).await);
    assert_ok(&elsewhere.get(&search).await);

    // The first Collection's sealed token copied to the second's row.
    sqlx::query(
        "UPDATE discogs_accounts SET token = (SELECT token FROM discogs_accounts \
         WHERE collection_id = $1) WHERE collection_id = $2",
    )
    .bind(first)
    .bind(second)
    .execute(&pool)
    .await
    .unwrap();
    let swapped = elsewhere
        .get(&format!(
            "/api/discogs/releases/{THE_WALL}?collection_id={second}"
        ))
        .await;
    assert_error(&swapped, StatusCode::CONFLICT, "conflict");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn folders_and_fields_are_kept_and_refreshed(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    assert_ok(&link(&mut kim, collection, TOKEN).await);
    let base = format!("/api/collections/{collection}/discogs");

    // Discogs changes; what is kept is a day fresh, so it is served.
    let renamed = json!({"folders": [
        {"id": 0, "name": "All", "count": 3},
        {"id": 1, "name": "Uncategorized", "count": 1},
        {"id": 2000001, "name": "Folder 1, renamed", "count": 2},
    ]});
    fake.serve(&format!("/users/{USERNAME}/collection/folders"), renamed);
    fake.clear_requests();
    let kept = kim.get(&format!("{base}/folders")).await;
    assert_eq!(kept.body["folders"].as_array().unwrap().len(), 5);
    assert!(kim.get(&format!("{base}/fields")).await.status.is_success());
    assert!(fake.requests().is_empty());

    // Refreshing on demand asks again: the token, folders and fields.
    let before = kim.get(&base).await.body["account"].clone();
    let refreshed = kim.post(&format!("{base}/refresh"), None).await;
    assert_ok(&refreshed);
    assert_eq!(fake.requests().len(), 3);
    assert!(at(&refreshed.body["refreshed_at"]) > at(&before["refreshed_at"]));
    assert!(at(&refreshed.body["verified_at"]) > at(&before["verified_at"]));
    assert_eq!(refreshed.body["linked_at"], before["linked_at"]);
    let folders_now = kim.get(&format!("{base}/folders")).await;
    assert_eq!(
        folders(&folders_now.body),
        [
            (0, "All".to_owned()),
            (1, "Uncategorized".to_owned()),
            (2000001, "Folder 1, renamed".to_owned()),
        ]
    );
    assert_eq!(
        folders_now.body["refreshed_at"],
        refreshed.body["refreshed_at"]
    );

    // A day later, reading them refreshes them first.
    let age = |days: i32| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                "UPDATE discogs_accounts SET refreshed_at = now() - make_interval(days => $1) \
                 WHERE collection_id = $2",
            )
            .bind(days)
            .bind(collection)
            .execute(&pool)
            .await
            .unwrap();
        }
    };
    age(2).await;
    fake.serve(
        &format!("/users/{USERNAME}/collection/folders"),
        json!({"folders": [{"id": 0, "name": "All", "count": 0}]}),
    );
    fake.clear_requests();
    let stale = kim.get(&format!("{base}/fields")).await;
    assert_ok(&stale);
    assert_eq!(fake.requests().len(), 3);
    let folders_now = kim.get(&format!("{base}/folders")).await;
    assert_eq!(folders(&folders_now.body), [(0, "All".to_owned())]);
    assert_eq!(fake.requests().len(), 3);

    // When Discogs refuses the token, refreshing says so, and reading
    // serves what is kept.
    fake.revoke(TOKEN);
    let refused = kim.post(&format!("{base}/refresh"), None).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("no longer accepts the token")
    );
    age(2).await;
    let served = kim.get(&format!("{base}/folders")).await;
    assert_ok(&served);
    assert_eq!(folders(&served.body), [(0, "All".to_owned())]);
    let aged = kim.get(&base).await.body["account"]["refreshed_at"].clone();
    assert_eq!(served.body["refreshed_at"], aged);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unlinking_forgets_the_account(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    assert_ok(&link(&mut kim, collection, TOKEN).await);
    let base = format!("/api/collections/{collection}/discogs");

    let unlinked = kim.delete(&base).await;
    assert_eq!(unlinked.status, StatusCode::NO_CONTENT);
    assert_eq!(kim.get(&base).await.body["account"], Value::Null);
    let shown = kim.get(&format!("/api/collections/{collection}")).await;
    assert_eq!(shown.body["discogs_username"], Value::Null);
    for path in [format!("{base}/folders"), format!("{base}/fields")] {
        assert_error(&kim.get(&path).await, StatusCode::CONFLICT, "conflict");
    }
    assert_error(
        &kim.post(&format!("{base}/refresh"), None).await,
        StatusCode::CONFLICT,
        "conflict",
    );
    assert_eq!(count(&pool, "discogs_folders").await, 0);
    assert_eq!(count(&pool, "discogs_fields").await, 0);
    // Again: nothing to do.
    assert_eq!(kim.delete(&base).await.status, StatusCode::NO_CONTENT);
    assert_error(
        &kim.delete("/api/collections/999999/discogs").await,
        StatusCode::NOT_FOUND,
        "not_found",
    );

    // A Collection's link goes with it.
    assert_ok(&link(&mut kim, collection, TOKEN).await);
    let deleted = kim.delete(&format!("/api/collections/{collection}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_eq!(count(&pool, "discogs_accounts").await, 0);
    drop(fake);
}

/// A refresh still asking Discogs about the old account when the
/// Collection is linked to another one is dropped: the new account's
/// details, folders and fields stay with the new token.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refresh_racing_a_relink_is_dropped(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    assert_ok(&link(&mut kim, collection, TOKEN).await);
    let base = format!("/api/collections/{collection}/discogs");

    // The refresh has asked who the token is and for the folders, and
    // waits for the fields.
    let pause = fake.pause(&format!("/users/{USERNAME}/collection/fields"));
    let mut refreshing = Browser::new(app.clone());
    refreshing.cookies = kim.cookies.clone();
    let path = format!("{base}/refresh");
    let refresh = tokio::spawn(async move { refreshing.post(&path, None).await });
    pause.reached().await;

    // Meanwhile the Collection is linked to another account.
    let relinked = link(&mut kim, collection, OTHER_TOKEN).await;
    assert_ok(&relinked);
    assert_eq!(relinked.body["username"], OTHER_USERNAME);
    pause.resume();
    let refreshed = refresh.await.unwrap();
    assert_error(&refreshed, StatusCode::CONFLICT, "conflict");

    let account = kim.get(&base).await.body["account"].clone();
    assert_eq!(account["username"], OTHER_USERNAME);
    assert_eq!(account["discogs_user_id"], OTHER_USER_ID);
    let folders_now = kim.get(&format!("{base}/folders")).await;
    assert_ok(&folders_now);
    assert_eq!(
        folders(&folders_now.body),
        [(0, "All".to_owned()), (1, "Uncategorized".to_owned())]
    );
    let fields_now = kim.get(&format!("{base}/fields")).await;
    assert!(
        fields_now.body["fields"]
            .as_array()
            .unwrap()
            .iter()
            .all(|field| field["role"] != "sleeve_type"),
        "{}",
        fields_now.body
    );

    // And the token kept is the new one.
    fake.clear_requests();
    assert_ok(&kim.post(&format!("{base}/refresh"), None).await);
    assert_eq!(fake.requests_with(OTHER_TOKEN).len(), 3);
    assert!(fake.requests_with(TOKEN).is_empty());
    let account = kim.get(&base).await.body["account"].clone();
    assert_eq!(account["username"], OTHER_USERNAME);
}

/// Searches and lookups use the Collection they name, or else the User's
/// own linked Collection, or else any linked one; and each token keeps its
/// own pace.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn discogs_is_asked_with_the_right_collections_token(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let interval = Duration::from_millis(300);
    let client = discurator_server::discogs::Discogs::new(Settings {
        interval,
        window: Duration::from_secs(1),
        retry_delay: Duration::from_millis(20),
        ..Settings::new(&fake.url, Some(CONTACT))
    });
    let app = support::app_with_discogs(pool.clone(), client, Some(SecretKey::generate()));
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let mut lee = sign_in(&pool, &app, "Lee").await;
    let kims = create_collection(&mut kim, "Kim's CDs").await;
    let sams = create_collection(&mut sam, "Sam's CDs").await;
    let unlinked = create_collection(&mut sam, "Sam's tapes").await;
    assert_ok(&link(&mut kim, kims, TOKEN).await);
    assert_ok(&link(&mut sam, sams, OTHER_TOKEN).await);

    let lookup = format!("/api/discogs/releases/{THE_WALL}");
    let search = "/api/discogs/releases?barcode=4988006782730";
    let cases = [
        // Their own.
        (0, lookup.clone(), TOKEN),
        (1, lookup.clone(), OTHER_TOKEN),
        (1, search.to_owned(), OTHER_TOKEN),
        // The one named.
        (0, format!("{lookup}?collection_id={sams}"), OTHER_TOKEN),
        (0, format!("{search}&collection_id={sams}"), OTHER_TOKEN),
        (1, format!("{search}&collection_id={kims}"), TOKEN),
        // Lee has none: the first linked.
        (2, lookup.clone(), TOKEN),
    ];
    let browsers = [&mut kim, &mut sam, &mut lee];
    for (who, path, token) in cases {
        fake.clear_requests();
        let response = browsers[who].get(&path).await;
        assert_ok(&response);
        let tokens: Vec<_> = fake.requests().into_iter().map(|r| r.token).collect();
        assert_eq!(tokens, [Some(token.to_owned())], "{path}");
    }
    let missing = kim.get(&format!("{lookup}?collection_id=999999")).await;
    assert_error(&missing, StatusCode::BAD_REQUEST, "bad_request");
    let not_linked = kim.get(&format!("{search}&collection_id={unlinked}")).await;
    assert_error(&not_linked, StatusCode::CONFLICT, "conflict");

    // Three lookups with each Collection's token at once, on tokio's paused
    // clock held still (see `support::clock`): each token's first goes out
    // at once, so the two don't wait for each other, and the others wait for
    // their turns. (`tests/discogs.rs` checks the turns themselves, where
    // nothing else takes real time.)
    fake.clear_requests();
    tokio::time::pause();
    // Past the turns the lookups above left.
    tokio::time::advance(interval).await;
    let began = tokio::time::Instant::now();
    let tasks: Vec<_> = [kims, sams, kims, sams, kims, sams]
        .into_iter()
        .map(|collection| {
            let mut browser = Browser::new(app.clone());
            browser.cookies = kim.cookies.clone();
            let path = format!("{lookup}?collection_id={collection}");
            tokio::spawn(async move { browser.get(&path).await.status })
        })
        .collect();
    let arrivals = |token| -> Vec<_> { fake.requests_with(token).iter().map(|r| r.at).collect() };
    until("a lookup with each token", || {
        !arrivals(TOKEN).is_empty() && !arrivals(OTHER_TOKEN).is_empty()
    })
    .await;
    settle(Duration::from_millis(200)).await;
    assert_eq!(arrivals(TOKEN), [began]);
    assert_eq!(arrivals(OTHER_TOKEN), [began]);
    tokio::time::resume();
    for task in tasks {
        assert_eq!(task.await.unwrap(), StatusCode::OK);
    }
    assert_eq!(arrivals(TOKEN).len(), 3);
    assert_eq!(arrivals(OTHER_TOKEN).len(), 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_publishes_collection_changed(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let state =
        support::state_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let app = router(state);
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    let cookie = format!("{}={}", session::COOKIE, kim.cookies[session::COOKIE]);
    let mut events = EventStream::open(&app, &cookie, None).await;
    events.next().await;

    assert_ok(&link(&mut kim, collection, TOKEN).await);
    assert_ok(
        &kim.post(
            &format!("/api/collections/{collection}/discogs/refresh"),
            None,
        )
        .await,
    );
    let unlinked = kim
        .delete(&format!("/api/collections/{collection}/discogs"))
        .await;
    assert_eq!(unlinked.status, StatusCode::NO_CONTENT);
    for _ in 0..3 {
        let (_, data) = events.next_event().await;
        assert_eq!(
            data,
            json!({"type": "collection_changed", "collection_id": collection})
        );
    }
    assert!(events.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn nobody_signed_in_is_refused(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let collection = create_collection(&mut kim, "CDs").await;
    assert_ok(&link(&mut kim, collection, TOKEN).await);
    fake.clear_requests();

    let mut anonymous = Browser::new(app.clone());
    let base = format!("/api/collections/{collection}/discogs");
    let responses = [
        anonymous.get(&base).await,
        anonymous.put(&base, json!({"token": OTHER_TOKEN})).await,
        anonymous.delete(&base).await,
        anonymous.post(&format!("{base}/refresh"), None).await,
        anonymous.get(&format!("{base}/folders")).await,
        anonymous.get(&format!("{base}/fields")).await,
        anonymous
            .get(&format!(
                "/api/discogs/releases/{THE_WALL}?collection_id={collection}"
            ))
            .await,
    ];
    for response in &responses {
        assert_error(response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert!(fake.requests().is_empty());
    let status = kim.get(&base).await;
    assert_eq!(status.body["account"]["username"], USERNAME);
}
