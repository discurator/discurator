//! Collections (`/api/collections`), and the Copies in them with their Discs
//! (`/api/copies`).

use crate::support;

use std::{sync::Arc, time::Duration};

use axum::http::StatusCode;
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    events::Bus,
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, EventStream, Response};

/// A signed-in User: their id, a browser with their session, and the
/// session cookie, all on an app publishing on `bus`.
async fn sign_in(pool: &PgPool, bus: &Bus, subject: &str, name: &str) -> (i64, Browser, String) {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: name.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(app(pool, bus));
    browser
        .cookies
        .insert(session::COOKIE.to_owned(), token.clone());
    (user.id, browser, format!("{}={token}", session::COOKIE))
}

fn app(pool: &PgPool, bus: &Bus) -> axum::Router {
    router(AppState {
        db: pool.clone(),
        auth: Arc::new(Auth::default()),
        events: bus.clone(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    })
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

fn assert_message(response: &Response, status: StatusCode, code: &str, needle: &str) {
    assert_error(response, status, code);
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(needle), "{message:?} lacks {needle:?}");
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

async fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// A two-disc Release by a new Artist: its id and its Media's ids, in
/// position order.
async fn two_disc_release(browser: &mut Browser) -> (i64, [i64; 2]) {
    let artist = created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "宇多田ヒカル"}})),
            )
            .await,
    )
    .await;
    let release = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [
                        {"position": 1, "tracks": [{"position": 1, "title": {"original": "Play A Love Song"}}]},
                        {"position": 2, "tracks": [{"position": 1, "title": {"original": "初恋 (Live)"}}]},
                    ],
                })),
            )
            .await,
    )
    .await;
    let media = &release["media"];
    (id(&release), [id(&media[0]), id(&media[1])])
}

async fn collection(browser: &mut Browser, body: Value) -> Value {
    created(browser.post("/api/collections", Some(body)).await).await
}

async fn copy(browser: &mut Browser, body: Value) -> Value {
    created(browser.post("/api/copies", Some(body)).await).await
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_of_one_release_sit_in_two_users_collections(pool: PgPool) {
    let bus = Bus::default();
    let (kim, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (sam, _, _) = sign_in(&pool, &bus, "sam", "Sam").await;
    let (release, [_, second]) = two_disc_release(&mut browser).await;

    // Kim's own, and one for Sam, created by Kim: household access.
    let mine = collection(&mut browser, json!({"name": "  CDs "})).await;
    assert_eq!(mine["name"], "CDs");
    assert_eq!(
        mine["owner"],
        json!({"id": kim, "name": "Kim", "username": null})
    );
    assert_eq!(mine["copy_count"], 0);
    let theirs = collection(&mut browser, json!({"name": "CDs", "owner_id": sam})).await;
    assert_eq!(
        theirs["owner"],
        json!({"id": sam, "name": "Sam", "username": null})
    );

    let a = copy(
        &mut browser,
        json!({
            "collection_id": id(&mine),
            "release_id": release,
            "sleeve_condition": "VG+",
            "sleeve_type": " Jewel case ",
            "notes": "Obi.\nFirst press.",
            "discogs_folder_id": 1,
            "discs": [{"medium_id": second, "media_condition": "NM"}],
        }),
    )
    .await;
    assert_eq!(a["collection_id"], id(&mine));
    assert_eq!(a["release"]["id"], release);
    assert_eq!(a["release"]["title"]["original"], "初恋");
    assert_eq!(a["release"]["medium_count"], 2);
    assert_eq!(a["sleeve_condition"], "VG+");
    assert_eq!(a["sleeve_type"], "Jewel case");
    assert_eq!(a["notes"], "Obi.\nFirst press.");
    assert_eq!(a["discogs_folder_id"], 1);
    // Its first Disc isn't graded, so neither is the Copy.
    assert_eq!(a["media_condition"], Value::Null);
    let b = copy(
        &mut browser,
        json!({"collection_id": id(&theirs), "release_id": release, "sleeve_condition": "No Cover"}),
    )
    .await;
    assert_eq!(b["sleeve_condition"], "No Cover");
    assert_eq!(b["media_condition"], Value::Null);
    // A second Copy of the same Release in the same Collection is fine too.
    let c = copy(
        &mut browser,
        json!({"collection_id": id(&mine), "release_id": release}),
    )
    .await;

    let release_copies = browser
        .get(&format!("/api/releases/{release}/copies"))
        .await;
    assert_eq!(release_copies.status, StatusCode::OK);
    assert_eq!(release_copies.body, json!([a, b, c]));

    let page = browser
        .get(&format!("/api/copies?collection_id={}", id(&mine)))
        .await;
    assert_eq!(page.status, StatusCode::OK, "{:?}", page.body);
    assert_eq!(page.body, json!({"copies": [a, c], "total": 2}));
    let page = browser
        .get(&format!(
            "/api/copies?collection_id={}&limit=1&offset=1",
            id(&mine)
        ))
        .await;
    assert_eq!(page.body, json!({"copies": [c], "total": 2}));

    let list = browser.get("/api/collections").await;
    assert_eq!(list.status, StatusCode::OK);
    let counts: Vec<(String, i64)> = list
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|collection| {
            (
                collection["owner"]["name"].as_str().unwrap().to_owned(),
                collection["copy_count"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(counts, [("Kim".to_owned(), 2), ("Sam".to_owned(), 1)]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_gets_a_disc_of_every_medium_and_its_worst_condition(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, [first, second]) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;

    let created = copy(
        &mut browser,
        json!({"collection_id": id(&cds), "release_id": release}),
    )
    .await;
    let discs = created["discs"].as_array().unwrap();
    assert_eq!(discs.len(), 2);
    assert_eq!(
        discs
            .iter()
            .map(|disc| (
                disc["medium_id"].as_i64().unwrap(),
                disc["position"].as_i64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [(first, 1), (second, 2)]
    );
    assert!(discs.iter().all(|disc| disc["media_condition"].is_null()));
    assert_eq!(created["media_condition"], Value::Null);
    let url = format!("/api/copies/{}", id(&created));

    // Grade the Discs: the Copy's condition is the worst of them.
    let graded = browser
        .put(
            &url,
            json!({
                "collection_id": id(&cds),
                "sleeve_condition": "NM",
                "discs": [
                    {"medium_id": first, "media_condition": "NM"},
                    {"medium_id": second, "media_condition": "VG"},
                ],
            }),
        )
        .await;
    assert_eq!(graded.status, StatusCode::OK, "{:?}", graded.body);
    assert_eq!(graded.body["media_condition"], "VG");
    assert_eq!(graded.body["discs"][0]["media_condition"], "NM");
    assert_eq!(graded.body["discs"][1]["media_condition"], "VG");
    // The Discs keep their ids.
    assert_eq!(graded.body["discs"][0]["id"], discs[0]["id"]);
    assert_eq!(browser.get(&url).await.body, graded.body);

    // Left out, a Disc becomes ungraded, and one ungraded Disc makes the
    // Copy not graded, however good the others are.
    let partly = browser
        .put(
            &url,
            json!({
                "collection_id": id(&cds),
                "discs": [{"medium_id": second, "media_condition": "M"}],
            }),
        )
        .await;
    assert_eq!(partly.status, StatusCode::OK, "{:?}", partly.body);
    assert_eq!(partly.body["media_condition"], Value::Null);
    assert_eq!(partly.body["discs"][0]["media_condition"], Value::Null);
    assert_eq!(partly.body["discs"][1]["media_condition"], "M");
    assert_eq!(partly.body["sleeve_condition"], Value::Null);
    assert_eq!(browser.get(&url).await.body, partly.body);

    // Media of another Release, and the same Medium twice, are refused.
    let (_, [other_medium, _]) = two_disc_release(&mut browser).await;
    for (discs, needle) in [
        (
            json!([{"medium_id": other_medium, "media_condition": "M"}]),
            "no Medium with the id",
        ),
        (
            json!([{"medium_id": first}, {"medium_id": first, "media_condition": "G"}]),
            "two Discs",
        ),
    ] {
        let response = browser
            .put(&url, json!({"collection_id": id(&cds), "discs": discs}))
            .await;
        assert_message(&response, StatusCode::BAD_REQUEST, "bad_request", needle);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn conditions_are_discogs_grades(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, [first, second]) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;

    // Every pair of grades: the worse one is the Copy's.
    let scale = ["P", "F", "G", "G+", "VG", "VG+", "NM", "M"];
    let created = copy(
        &mut browser,
        json!({"collection_id": id(&cds), "release_id": release}),
    )
    .await;
    let url = format!("/api/copies/{}", id(&created));
    for (i, worse) in scale.iter().enumerate() {
        for better in &scale[i..] {
            let response = browser
                .put(
                    &url,
                    json!({
                        "collection_id": id(&cds),
                        "sleeve_condition": better,
                        "discs": [
                            {"medium_id": first, "media_condition": better},
                            {"medium_id": second, "media_condition": worse},
                        ],
                    }),
                )
                .await;
            assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
            assert_eq!(
                response.body["media_condition"], *worse,
                "{worse} vs {better}"
            );
        }
    }

    for (field, value) in [
        ("sleeve_condition", json!("vg+")),
        ("sleeve_condition", json!("Very Good Plus (VG+)")),
        (
            "discs",
            json!([{"medium_id": first, "media_condition": "Generic"}]),
        ),
        (
            "discs",
            json!([{"medium_id": first, "media_condition": "M-"}]),
        ),
    ] {
        let response = browser
            .put(&url, json!({"collection_id": id(&cds), field: value}))
            .await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    let generic = browser
        .put(
            &url,
            json!({"collection_id": id(&cds), "sleeve_condition": "Generic"}),
        )
        .await;
    assert_eq!(generic.body["sleeve_condition"], "Generic");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_with_copies_keeps_its_copied_media(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, [first, second]) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let graded = copy(
        &mut browser,
        json!({
            "collection_id": id(&cds),
            "release_id": release,
            "discs": [{"medium_id": first, "media_condition": "VG+"}],
        }),
    )
    .await;
    let release_url = format!("/api/releases/{release}");

    // Deleting the Release is refused while it has Copies.
    let response = browser.delete(&release_url).await;
    assert_message(&response, StatusCode::CONFLICT, "conflict", "1 Copy");

    // So is leaving out a Medium that a Disc copies.
    let current = browser.get(&release_url).await.body;
    let mut edit = json!({
        "title": current["title"],
        "artist_credit": {"entries": [{"artist_id": current["artist_credit"]["entries"][0]["artist"]["id"]}]},
        "media": [
            {"id": first, "position": 1, "tracks": [{"id": current["media"][0]["tracks"][0]["id"], "position": 1, "title": {"original": "Play A Love Song"}}]},
        ],
    });
    let response = browser.put(&release_url, edit.clone()).await;
    assert_message(
        &response,
        StatusCode::CONFLICT,
        "conflict",
        "Medium 2 (in 1 Copy)",
    );
    assert_eq!(browser.get(&release_url).await.body, current);

    // Adding a Medium gives the Copy an ungraded Disc of it, and swapping
    // positions moves the Discs with their Media.
    edit["media"] = json!([
        {"id": second, "position": 1, "tracks": [{"id": current["media"][1]["tracks"][0]["id"], "position": 1, "title": {"original": "初恋 (Live)"}}]},
        {"id": first, "position": 2, "tracks": [{"id": current["media"][0]["tracks"][0]["id"], "position": 1, "title": {"original": "Play A Love Song"}}]},
        {"position": 3, "title": {"original": "DVD"}},
    ]);
    let response = browser.put(&release_url, edit.clone()).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let third = id(&response.body["media"][2]);
    let copy_url = format!("/api/copies/{}", id(&graded));
    let changed = browser.get(&copy_url).await.body;
    let discs: Vec<(i64, i64, Value)> = changed["discs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|disc| {
            (
                disc["medium_id"].as_i64().unwrap(),
                disc["position"].as_i64().unwrap(),
                disc["media_condition"].clone(),
            )
        })
        .collect();
    assert_eq!(
        discs,
        [
            (second, 1, Value::Null),
            (first, 2, json!("VG+")),
            (third, 3, Value::Null),
        ]
    );
    // Two of its Discs aren't graded, so neither is the Copy.
    assert_eq!(changed["media_condition"], Value::Null);
    assert_eq!(changed["release"]["medium_count"], 3);
    // The Disc of the second Medium is the same Disc as before.
    assert_eq!(changed["discs"][1]["id"], graded["discs"][0]["id"]);

    // Once the Copy is gone, the Medium and then the Release can go.
    assert_eq!(
        browser.delete(&copy_url).await.status,
        StatusCode::NO_CONTENT
    );
    assert_error(
        &browser.get(&copy_url).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    edit["media"] = json!([edit["media"][0]]);
    let response = browser.put(&release_url, edit).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(
        browser.delete(&release_url).await.status,
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn collections_are_renamed_moved_between_and_deleted_when_empty(pool: PgPool) {
    let bus = Bus::default();
    let (kim, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (sam, _, _) = sign_in(&pool, &bus, "sam", "Sam").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let attic = collection(&mut browser, json!({"name": "Attic"})).await;
    let cds_url = format!("/api/collections/{}", id(&cds));

    // Names are unique per owner, ignoring case.
    let response = browser
        .post("/api/collections", Some(json!({"name": "cds"})))
        .await;
    assert_message(&response, StatusCode::CONFLICT, "conflict", "\"cds\"");
    let response = browser.put(&cds_url, json!({"name": "ATTIC"})).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    for (body, needle) in [
        (json!({"name": "  "}), "empty"),
        (json!({"name": "x".repeat(201)}), "longer than 200"),
        (json!({"name": "a\u{7}"}), "control"),
        (json!({"name": "Box", "owner_id": 999_999}), "no User"),
    ] {
        let response = browser.post("/api/collections", Some(body)).await;
        assert_message(&response, StatusCode::BAD_REQUEST, "bad_request", needle);
    }

    // Renamed, it keeps its owner; handed over, it has a new one.
    let renamed = browser.put(&cds_url, json!({"name": "Shelf"})).await;
    assert_eq!(renamed.status, StatusCode::OK, "{:?}", renamed.body);
    assert_eq!(renamed.body["name"], "Shelf");
    assert_eq!(renamed.body["owner"]["id"], kim);
    let handed = browser
        .put(&cds_url, json!({"name": "Shelf", "owner_id": sam}))
        .await;
    assert_eq!(handed.body["owner"]["id"], sam);
    assert_eq!(browser.get(&cds_url).await.body, handed.body);

    // A Collection with Copies isn't deleted; moved out, it is empty.
    let a = copy(
        &mut browser,
        json!({"collection_id": id(&cds), "release_id": release}),
    )
    .await;
    let response = browser.delete(&cds_url).await;
    assert_message(&response, StatusCode::CONFLICT, "conflict", "holds 1 Copy");
    let moved = browser
        .put(
            &format!("/api/copies/{}", id(&a)),
            json!({"collection_id": id(&attic)}),
        )
        .await;
    assert_eq!(moved.status, StatusCode::OK, "{:?}", moved.body);
    assert_eq!(moved.body["collection_id"], id(&attic));
    assert_eq!(
        browser.delete(&cds_url).await.status,
        StatusCode::NO_CONTENT
    );
    assert_error(
        &browser.get(&cds_url).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    let page = browser
        .get(&format!("/api/copies?collection_id={}", id(&cds)))
        .await;
    assert_eq!(page.body, json!({"copies": [], "total": 0}));

    // Copies need a Collection and a Release that exist.
    for (body, needle) in [
        (
            json!({"collection_id": id(&cds), "release_id": release}),
            "no Collection",
        ),
        (
            json!({"collection_id": id(&attic), "release_id": 999_999}),
            "no Release",
        ),
        (
            json!({"collection_id": id(&attic), "release_id": release, "discogs_folder_id": 0}),
            "Discogs folder",
        ),
    ] {
        let response = browser.post("/api/copies", Some(body)).await;
        assert_message(&response, StatusCode::BAD_REQUEST, "bad_request", needle);
    }
    let response = browser
        .put(
            &format!("/api/copies/{}", id(&a)),
            json!({"collection_id": id(&cds)}),
        )
        .await;
    assert_message(
        &response,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "no Collection",
    );
    // A Copy's Release can't change.
    let response = browser
        .put(
            &format!("/api/copies/{}", id(&a)),
            json!({"collection_id": id(&attic), "release_id": release}),
        )
        .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    assert_error(
        &browser.get("/api/releases/999999/copies").await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn changes_are_published_as_live_events(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, cookie) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let mut stream = EventStream::open(&app(&pool, &bus), &cookie, None).await;
    assert!(stream.next().await.data.is_none());

    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let collection_id = id(&cds);
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "collection_changed", "collection_id": collection_id})
    );
    let a = copy(
        &mut browser,
        json!({"collection_id": collection_id, "release_id": release}),
    )
    .await;
    let copy_id = id(&a);
    let changed = json!({
        "type": "copy_changed", "copy_id": copy_id, "collection_id": collection_id, "location_id": null,
        "release_id": release,
    });
    assert_eq!(stream.next_event().await.1, changed);
    browser
        .put(
            &format!("/api/copies/{copy_id}"),
            json!({"collection_id": collection_id, "notes": "Hi"}),
        )
        .await;
    assert_eq!(stream.next_event().await.1, changed);
    browser.delete(&format!("/api/copies/{copy_id}")).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({
            "type": "copy_deleted", "copy_id": copy_id, "collection_id": collection_id, "location_id": null,
            "release_id": release,
        })
    );
    browser
        .put(
            &format!("/api/collections/{collection_id}"),
            json!({"name": "Shelf"}),
        )
        .await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "collection_changed", "collection_id": collection_id})
    );
    browser
        .delete(&format!("/api/collections/{collection_id}"))
        .await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "collection_deleted", "collection_id": collection_id})
    );
    assert!(stream.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn collections_and_copies_need_a_signed_in_user(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut signed_in, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut signed_in).await;
    let cds = collection(&mut signed_in, json!({"name": "CDs"})).await;
    let a = copy(
        &mut signed_in,
        json!({"collection_id": id(&cds), "release_id": release}),
    )
    .await;
    let collection_url = format!("/api/collections/{}", id(&cds));
    let copy_url = format!("/api/copies/{}", id(&a));
    let new_copy = json!({"collection_id": id(&cds), "release_id": release});

    let mut browser = Browser::new(app(&pool, &bus));
    for response in [
        browser.get("/api/collections").await,
        browser
            .post("/api/collections", Some(json!({"name": "Mine"})))
            .await,
        browser.get(&collection_url).await,
        browser.put(&collection_url, json!({"name": "Mine"})).await,
        browser.delete(&collection_url).await,
        browser.get("/api/copies").await,
        browser
            .get(&format!("/api/releases/{release}/copies"))
            .await,
        browser.post("/api/copies", Some(new_copy)).await,
        browser.get(&copy_url).await,
        browser
            .put(&copy_url, json!({"collection_id": id(&cds)}))
            .await,
        browser.delete(&copy_url).await,
    ] {
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert_eq!(signed_in.get(&copy_url).await.body, a);
    assert_eq!(signed_in.get(&collection_url).await.body["copy_count"], 1);
}

// --- Lock order ---
//
// Each of these lines two writes up behind a lock a third transaction (the
// gate) holds, so they reach the database in the order that deadlocked
// before Copy writes took their Release first and edits of a Copy took it
// `FOR NO KEY UPDATE`: the first waits behind the gate, the second starts
// once it does, and the gate lets go once the second waits too.

/// Another Browser with `browser`'s session, asking the same app: making
/// one takes a third of a second in a debug build.
fn same_user(browser: &Browser) -> Browser {
    let mut other = Browser::new(browser.app.clone());
    other.cookies = browser.cookies.clone();
    other
}

/// How many of this database's sessions are waiting for a lock.
async fn waiting(pool: &PgPool) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM pg_stat_activity
         WHERE datname = current_database() AND wait_event_type = 'Lock'",
    )
    .fetch_one(pool)
    .await
    .unwrap()
}

pub(crate) async fn until_waiting(pool: &PgPool, sessions: i64) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while waiting(pool).await < sessions {
        assert!(
            tokio::time::Instant::now() < deadline,
            "{sessions} sessions never waited for a lock"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Run `first` and then `second` with the lock `gate` takes (on the row
/// `$1`) held until both wait for a lock, and answer their responses.
pub(crate) async fn lined_up(
    pool: &PgPool,
    gate: (&'static str, i64),
    first: impl Future<Output = Response> + Send + 'static,
    second: impl Future<Output = Response> + Send + 'static,
) -> (Response, Response) {
    let mut held = pool.begin().await.unwrap();
    sqlx::query(gate.0)
        .bind(gate.1)
        .execute(&mut *held)
        .await
        .unwrap();
    let first = tokio::spawn(first);
    until_waiting(pool, 1).await;
    let second = tokio::spawn(second);
    until_waiting(pool, 2).await;
    held.commit().await.unwrap();
    (first.await.unwrap(), second.await.unwrap())
}

/// The `PUT` body that keeps the Release `release` (as `GET` answers it) as
/// it is, without its Tracks, and adds a Medium at the end.
fn adding_a_medium(release: &Value) -> Value {
    let media = release["media"].as_array().unwrap();
    let mut kept: Vec<Value> = media
        .iter()
        .map(|medium| json!({"id": medium["id"], "position": medium["position"]}))
        .collect();
    kept.push(json!({"position": media.len() + 1}));
    json!({
        "title": release["title"],
        "artist_credit": {"entries": [{"artist_id": release["artist_credit"]["entries"][0]["artist"]["id"]}]},
        "media": kept,
    })
}

/// A Copy edit waiting for the Release while an edit of the Release that
/// adds a Medium (so a Disc to the Copy) waits for the Copy.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_edited_while_its_release_gains_a_medium(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = id(&collection(&mut browser, json!({"name": "CDs"})).await);
    let a = id(&copy(
        &mut browser,
        json!({"collection_id": cds, "release_id": release}),
    )
    .await);
    let release_url = format!("/api/releases/{release}");
    let copy_url = format!("/api/copies/{a}");

    for round in 1..=5 {
        let edit = adding_a_medium(&browser.get(&release_url).await.body);
        let (edited_release, edited_copy) = lined_up(
            &pool,
            (
                "SELECT 1 FROM releases WHERE id = $1 FOR NO KEY UPDATE",
                release,
            ),
            {
                let mut browser = same_user(&browser);
                let url = release_url.clone();
                async move { browser.put(&url, edit).await }
            },
            {
                let mut browser = same_user(&browser);
                let url = copy_url.clone();
                let notes = format!("Round {round}");
                async move {
                    browser
                        .put(&url, json!({"collection_id": cds, "notes": notes}))
                        .await
                }
            },
        )
        .await;
        assert_eq!(
            edited_release.status,
            StatusCode::OK,
            "{:?}",
            edited_release.body
        );
        assert_eq!(edited_copy.status, StatusCode::OK, "{:?}", edited_copy.body);
        // The Copy waited for the Release, so it has the new Disc.
        assert_eq!(
            edited_copy.body["discs"].as_array().unwrap().len(),
            2 + round
        );
    }
}

/// The same two edits, not lined up, many times.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_and_their_release_are_edited_at_once(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = id(&collection(&mut browser, json!({"name": "CDs"})).await);
    let a = id(&copy(
        &mut browser,
        json!({"collection_id": cds, "release_id": release}),
    )
    .await);
    let release_url = format!("/api/releases/{release}");
    let copy_url = format!("/api/copies/{a}");

    for round in 1..=50 {
        let edit = adding_a_medium(&browser.get(&release_url).await.body);
        let start = Arc::new(tokio::sync::Barrier::new(2));
        let edited_release = tokio::spawn({
            let mut browser = same_user(&browser);
            let (url, start) = (release_url.clone(), start.clone());
            async move {
                start.wait().await;
                browser.put(&url, edit).await
            }
        });
        let edited_copy = tokio::spawn({
            let mut browser = same_user(&browser);
            let url = copy_url.clone();
            async move {
                start.wait().await;
                browser
                    .put(
                        &url,
                        json!({"collection_id": cds, "notes": format!("Round {round}")}),
                    )
                    .await
            }
        });
        for response in [edited_release.await.unwrap(), edited_copy.await.unwrap()] {
            assert_eq!(
                response.status,
                StatusCode::OK,
                "round {round}: {:?}",
                response.body
            );
        }
    }
    let copy = browser.get(&copy_url).await.body;
    assert_eq!(copy["discs"].as_array().unwrap().len(), 52);
}

/// A Copy edit waiting for its Collection while the Collection's deletion
/// checks for Copies in it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_edited_while_its_collection_is_deleted(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = id(&collection(&mut browser, json!({"name": "CDs"})).await);
    let a = id(&copy(
        &mut browser,
        json!({"collection_id": cds, "release_id": release}),
    )
    .await);

    let (deleted, edited) = lined_up(
        &pool,
        ("SELECT 1 FROM collections WHERE id = $1 FOR UPDATE", cds),
        {
            let mut browser = same_user(&browser);
            async move { browser.delete(&format!("/api/collections/{cds}")).await }
        },
        {
            let mut browser = same_user(&browser);
            async move {
                browser
                    .put(
                        &format!("/api/copies/{a}"),
                        json!({"collection_id": cds, "notes": "Still here."}),
                    )
                    .await
            }
        },
    )
    .await;
    assert_message(&deleted, StatusCode::CONFLICT, "conflict", "1 Copy");
    assert_eq!(edited.status, StatusCode::OK, "{:?}", edited.body);
    assert_eq!(edited.body["notes"], "Still here.");
}

/// A Copy edit waiting for its Release while the Release's deletion checks
/// for Copies of it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_edited_while_its_release_is_deleted(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = id(&collection(&mut browser, json!({"name": "CDs"})).await);
    let a = id(&copy(
        &mut browser,
        json!({"collection_id": cds, "release_id": release}),
    )
    .await);

    let (deleted, edited) = lined_up(
        &pool,
        (
            "SELECT 1 FROM releases WHERE id = $1 FOR NO KEY UPDATE",
            release,
        ),
        {
            let mut browser = same_user(&browser);
            async move { browser.delete(&format!("/api/releases/{release}")).await }
        },
        {
            let mut browser = same_user(&browser);
            async move {
                browser
                    .put(
                        &format!("/api/copies/{a}"),
                        json!({"collection_id": cds, "notes": "Still here."}),
                    )
                    .await
            }
        },
    )
    .await;
    assert_message(&deleted, StatusCode::CONFLICT, "conflict", "1 Copy");
    assert_eq!(edited.status, StatusCode::OK, "{:?}", edited.body);
}

/// A Copy being deleted while an edit of its Release that adds a Medium
/// gives it a Disc: the Disc's foreign key mustn't find the Copy gone.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_deleted_while_its_release_gains_a_medium(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut browser).await;
    let cds = id(&collection(&mut browser, json!({"name": "CDs"})).await);
    let a = id(&copy(
        &mut browser,
        json!({"collection_id": cds, "release_id": release}),
    )
    .await);
    let release_url = format!("/api/releases/{release}");
    let edit = adding_a_medium(&browser.get(&release_url).await.body);

    // The gate holds the Copy's Discs, which deleting it deletes.
    let (deleted, edited) = lined_up(
        &pool,
        ("SELECT 1 FROM discs WHERE copy_id = $1 FOR UPDATE", a),
        {
            let mut browser = same_user(&browser);
            async move { browser.delete(&format!("/api/copies/{a}")).await }
        },
        {
            let mut browser = same_user(&browser);
            async move { browser.put(&release_url, edit).await }
        },
    )
    .await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{:?}", deleted.body);
    assert_eq!(edited.status, StatusCode::OK, "{:?}", edited.body);
    assert_eq!(edited.body["media"].as_array().unwrap().len(), 3);
}

/// Digital Copies (#498): files, with no Discs, sleeve or rip state, kept
/// beside physical ones in one Collection, and never changed into one.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn digital_copies_have_no_discs(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release_id, [first, _]) = two_disc_release(&mut browser).await;
    let shelf = collection(&mut browser, json!({"name": "Music"})).await;
    let physical = copy(
        &mut browser,
        json!({"collection_id": id(&shelf), "release_id": release_id}),
    )
    .await;
    assert_eq!(physical["kind"], "physical");
    assert_eq!(physical["rip_state"], "not_ripped");
    let location = created(
        browser
            .post("/api/locations", Some(json!({"name": "NAS"})))
            .await,
    )
    .await;
    let digital = copy(
        &mut browser,
        json!({"kind": "digital", "collection_id": id(&shelf), "release_id": release_id,
               "location_id": id(&location), "notes": "A download"}),
    )
    .await;
    assert_eq!(digital["kind"], "digital");
    assert_eq!(digital["discs"], json!([]));
    assert_eq!(digital["rip_state"], Value::Null);
    assert_eq!(digital["media_condition"], Value::Null);
    assert_eq!(digital["location_id"], id(&location));

    // No Discs, sleeve or Discogs folder.
    for (field, value) in [
        (
            "discs",
            json!([{"medium_id": first, "media_condition": "NM"}]),
        ),
        ("sleeve_condition", json!("VG")),
        ("sleeve_type", json!("Jewel case")),
        ("discogs_folder_id", json!(3)),
    ] {
        let mut body =
            json!({"kind": "digital", "collection_id": id(&shelf), "release_id": release_id});
        body[field] = value;
        let response = browser.post("/api/copies", Some(body)).await;
        assert_message(
            &response,
            StatusCode::BAD_REQUEST,
            "bad_request",
            "a Digital Copy has no",
        );
    }

    // Its kind never changes; left out, it stays.
    let uri = format!("/api/copies/{}", id(&digital));
    let response = browser
        .put(
            &uri,
            json!({"kind": "physical", "collection_id": id(&shelf)}),
        )
        .await;
    assert_message(&response, StatusCode::CONFLICT, "conflict", "never changes");
    let response = browser
        .put(
            &uri,
            json!({"collection_id": id(&shelf), "notes": "Bought"}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["kind"], "digital");
    let response = browser
        .put(
            &uri,
            json!({"collection_id": id(&shelf), "sleeve_condition": "VG"}),
        )
        .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");

    // A Medium added to the Release gives the physical Copy a Disc, and the
    // Digital one none.
    let release = browser
        .get(&format!("/api/releases/{release_id}"))
        .await
        .body;
    let response = browser
        .put(
            &format!("/api/releases/{release_id}"),
            adding_a_medium(&release),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    let physical_now = browser
        .get(&format!("/api/copies/{}", id(&physical)))
        .await
        .body;
    assert_eq!(physical_now["discs"].as_array().unwrap().len(), 3);
    assert_eq!(browser.get(&uri).await.body["discs"], json!([]));

    // Lists: by kind, and Digital Copies have no rip state or grade to give.
    let ids =
        |page: &Value| -> Vec<i64> { page["copies"].as_array().unwrap().iter().map(id).collect() };
    for (query, expected) in [
        ("kind=digital", vec![id(&digital)]),
        ("kind=physical", vec![id(&physical)]),
        (
            "kind=physical&kind=digital",
            vec![id(&physical), id(&digital)],
        ),
        ("rip_state=not_ripped", vec![id(&physical)]),
        ("media_graded=false", vec![id(&physical)]),
    ] {
        let page = browser
            .get(&format!("/api/copies?{query}&sort=created_at"))
            .await;
        assert_eq!(page.status, StatusCode::OK, "{}", page.body);
        assert_eq!(ids(&page.body), expected, "{query}");
    }
    let summary = browser
        .get(&format!("/api/copies/summary?collection_id={}", id(&shelf)))
        .await
        .body;
    assert_eq!(summary["total"], 2, "{summary}");
    assert_eq!(summary["digital"], 1, "{summary}");
    assert_eq!(summary["not_graded"], 1, "{summary}");
    assert_eq!(summary["rip_states"]["not_ripped"], 1, "{summary}");
    let releases = browser.get("/api/releases").await.body;
    assert_eq!(
        releases["copies"][0],
        json!({"count": 2, "rip_state": "not_ripped"})
    );

    // Deleting it and adding a physical one is how its kind changes.
    assert_eq!(browser.delete(&uri).await.status, StatusCode::NO_CONTENT);
}

/// Rip the Disc `disc` (by id), with the Verdict `verdict`.
async fn rip(pool: &PgPool, disc: i64, verdict: &str) {
    sqlx::query(
        "INSERT INTO rips (disc_id, medium_id, drive_vendor, drive_model, read_offset, \
         verdict, verification, log)
         SELECT id, medium_id, 'TEST', 'W', 6, $2::verdict, '{}', '' FROM discs WHERE id = $1",
    )
    .bind(disc)
    .bind(verdict)
    .execute(pool)
    .await
    .unwrap();
}

/// The ids of the Copies a list answers.
fn listed(page: &Value) -> Vec<i64> {
    page["copies"].as_array().unwrap().iter().map(id).collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_missing_disc_leaves_the_condition_and_rip_state_to_the_others(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, [first, second]) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let made = copy(
        &mut browser,
        json!({"collection_id": id(&cds), "release_id": release}),
    )
    .await;
    let copy_id = id(&made);
    let url = format!("/api/copies/{copy_id}");
    rip(&pool, id(&made["discs"][0]), "secure").await;
    assert_eq!(browser.get(&url).await.body["rip_state"], "not_ripped");

    // A missing Disc can't be graded.
    let refused = browser
        .put(
            &url,
            json!({"collection_id": id(&cds), "discs": [
                {"medium_id": second, "missing": true, "media_condition": "VG"},
            ]}),
        )
        .await;
    assert_message(
        &refused,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "can't be graded",
    );

    // Disc 2 is lost: the Copy is graded and ripped by Disc 1 alone.
    let marked = browser
        .put(
            &url,
            json!({"collection_id": id(&cds), "discs": [
                {"medium_id": first, "media_condition": "VG+"},
                {"medium_id": second, "missing": true},
            ]}),
        )
        .await;
    assert_eq!(marked.status, StatusCode::OK, "{:?}", marked.body);
    let marked = marked.body;
    assert_eq!(marked["discs"][0]["missing"], false);
    assert_eq!(marked["discs"][1]["missing"], true);
    assert_eq!(marked["discs"][1]["media_condition"], Value::Null);
    assert_eq!(marked["media_condition"], "VG+");
    assert_eq!(marked["rip_state"], "secure");

    // The lists, their filters and their counts agree.
    let scope = format!("collection_id={}", id(&cds));
    for query in [
        "media_graded=true",
        "media_condition_min=VG",
        "rip_state=secure",
    ] {
        let page = browser.get(&format!("/api/copies?{scope}&{query}")).await;
        assert_eq!(listed(&page.body), [copy_id], "{query}: {:?}", page.body);
    }
    for query in ["media_graded=false", "rip_state=not_ripped"] {
        let page = browser.get(&format!("/api/copies?{scope}&{query}")).await;
        assert_eq!(listed(&page.body), Vec::<i64>::new(), "{query}");
    }
    let summary = browser
        .get(&format!("/api/copies/summary?{scope}"))
        .await
        .body;
    assert_eq!(summary["not_graded"], 0, "{summary}");
    assert_eq!(summary["rip_states"]["secure"], 1, "{summary}");
    let releases = browser
        .get(&format!("/api/releases?{scope}&has_ripped_copy=true"))
        .await
        .body;
    assert_eq!(releases["total"], 1, "{releases}");
    assert_eq!(releases["copies"][0]["rip_state"], "secure", "{releases}");
    let release_summary = browser
        .get(&format!("/api/releases/summary?{scope}"))
        .await
        .body;
    assert_eq!(
        release_summary["without_ripped_copy"], 0,
        "{release_summary}"
    );
    // The Export says so too.
    let csv = browser.get_raw("/api/export/csv", &[]).await;
    let text = String::from_utf8(csv.body.to_vec()).unwrap();
    let header: Vec<&str> = text.lines().next().unwrap().split(',').collect();
    let column = header
        .iter()
        .position(|name| *name == "disc_missing")
        .unwrap();
    let missing: Vec<&str> = text
        .lines()
        .skip(1)
        .map(|line| line.split(',').nth(column).unwrap())
        .collect();
    assert_eq!(missing, ["false", "true"], "{text}");

    // The history has it, and undoing the edit brings the Disc back.
    let history = browser
        .get(&format!("/api/history/copy/{copy_id}"))
        .await
        .body;
    let set = &history["change_sets"][0];
    let fields = set["changes"][0]["fields"].as_array().unwrap();
    let disc = fields
        .iter()
        .find(|field| field["field"] == format!("disc:{second}"))
        .unwrap_or_else(|| panic!("{set}"));
    assert_eq!(disc["old"], Value::Null);
    assert_eq!(disc["new"], "missing");
    let set_id = set["id"].as_i64().unwrap();
    let undone = browser
        .post(&format!("/api/change-sets/{set_id}/undo"), None)
        .await;
    assert_eq!(undone.status, StatusCode::OK, "{:?}", undone.body);
    let back = browser.get(&url).await.body;
    assert_eq!(back["discs"][1]["missing"], false);
    assert_eq!(back["media_condition"], Value::Null);
    assert_eq!(back["rip_state"], "not_ripped");

    // Every Disc missing: nothing to grade or rip.
    let all = browser
        .put(
            &url,
            json!({"collection_id": id(&cds), "discs": [
                {"medium_id": first, "missing": true},
                {"medium_id": second, "missing": true},
            ]}),
        )
        .await
        .body;
    assert_eq!(all["media_condition"], Value::Null, "{all}");
    assert_eq!(all["rip_state"], "not_ripped", "{all}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_collection_counts_its_digital_and_ripped_copies(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, [_, second]) = two_disc_release(&mut browser).await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let collection_id = id(&cds);
    // One ripped Disc by Disc, one ripped but for a Disc it hasn't got,
    // one not ripped, and one Digital.
    let ripped = copy(
        &mut browser,
        json!({"collection_id": collection_id, "release_id": release}),
    )
    .await;
    for disc in ripped["discs"].as_array().unwrap() {
        rip(&pool, id(disc), "secure").await;
    }
    let short = copy(
        &mut browser,
        json!({"collection_id": collection_id, "release_id": release}),
    )
    .await;
    rip(&pool, id(&short["discs"][0]), "accurate").await;
    let marked = browser
        .put(
            &format!("/api/copies/{}", id(&short)),
            json!({"collection_id": collection_id, "discs": [{"medium_id": second, "missing": true}]}),
        )
        .await;
    assert_eq!(marked.status, StatusCode::OK, "{:?}", marked.body);
    copy(
        &mut browser,
        json!({"collection_id": collection_id, "release_id": release}),
    )
    .await;
    copy(
        &mut browser,
        json!({"collection_id": collection_id, "release_id": release, "kind": "digital"}),
    )
    .await;

    // The list and the Collection say what the Copy summary does.
    let summary = browser
        .get(&format!(
            "/api/copies/summary?collection_id={collection_id}"
        ))
        .await
        .body;
    let ripped_by_summary = summary["total"].as_i64().unwrap()
        - summary["digital"].as_i64().unwrap()
        - summary["rip_states"]["not_ripped"].as_i64().unwrap();
    let list = browser.get("/api/collections").await.body;
    let listed = list
        .as_array()
        .unwrap()
        .iter()
        .find(|c| id(c) == collection_id)
        .unwrap()
        .clone();
    let one = browser
        .get(&format!("/api/collections/{collection_id}"))
        .await
        .body;
    for got in [&listed, &one] {
        assert_eq!(got["copy_count"], 4, "{got}");
        assert_eq!(got["digital_count"], 1, "{got}");
        assert_eq!(got["ripped_count"], 2, "{got}");
        assert_eq!(got["ripped_count"], ripped_by_summary, "{got}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_is_missing_what_its_release_comes_with(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut kim, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (release, _) = two_disc_release(&mut kim).await;
    let release_url = format!("/api/releases/{release}");
    let mut body = kim.get(&release_url).await.body;
    for derived in ["id", "front_image", "created_at", "updated_at", "revision"] {
        body.as_object_mut().unwrap().remove(derived);
    }
    body["artist_credit"] =
        json!({"entries": [{"artist_id": body["artist_credit"]["entries"][0]["artist"]["id"]}]});
    body["comes_with"] = json!(["obi"]);
    let saved = kim.put(&release_url, body.clone()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    let shelf = collection(&mut kim, json!({"name": "Shelf"})).await;

    let made = copy(
        &mut kim,
        json!({"collection_id": id(&shelf), "release_id": release, "missing_parts": ["obi"]}),
    )
    .await;
    assert_eq!(made["missing_parts"], json!(["obi"]));
    let whole = copy(
        &mut kim,
        json!({"collection_id": id(&shelf), "release_id": release}),
    )
    .await;
    assert_eq!(whole["missing_parts"], json!([]));
    // It can't miss what the Release never came with.
    let refused = kim
        .post(
            "/api/copies",
            Some(json!({"collection_id": id(&shelf), "release_id": release,
                        "missing_parts": ["slipcase"]})),
        )
        .await;
    assert_message(
        &refused,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "a slipcase",
    );

    // A save that leaves them out keeps them.
    let url = format!("/api/copies/{}", id(&made));
    let saved = kim
        .put(&url, json!({"collection_id": id(&shelf), "notes": "Mine"}))
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["missing_parts"], json!(["obi"]));

    // The filter.
    let listed = kim.get("/api/copies?missing_part=obi").await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    let ids: Vec<i64> = listed.body["copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert_eq!(ids, [id(&made)]);

    // The Release no longer comes with an obi: it isn't shown, nor found,
    // but kept, and back once the Release lists it again.
    body["comes_with"] = json!([]);
    assert_eq!(
        kim.put(&release_url, body.clone()).await.status,
        StatusCode::OK
    );
    assert_eq!(kim.get(&url).await.body["missing_parts"], json!([]));
    let listed = kim.get("/api/copies?missing_part=obi").await;
    assert_eq!(listed.body["total"], 0);
    let saved = kim
        .put(
            &url,
            json!({"collection_id": id(&shelf), "missing_parts": []}),
        )
        .await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    body["comes_with"] = json!(["obi", "slipcase"]);
    assert_eq!(kim.put(&release_url, body).await.status, StatusCode::OK);
    assert_eq!(kim.get(&url).await.body["missing_parts"], json!(["obi"]));

    // A Digital Copy has none.
    let digital = kim
        .post(
            "/api/copies",
            Some(
                json!({"kind": "digital", "collection_id": id(&shelf), "release_id": release,
                        "missing_parts": ["obi"]}),
            ),
        )
        .await;
    assert_eq!(
        digital.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        digital.body
    );
}

/// The newest Change set's id.
async fn newest_set(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT max(id) FROM change_sets")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn several_copies_are_deleted_at_once_but_those_one_couldnt_delete(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut kim, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (_, mut sam, _) = sign_in(&pool, &bus, "sam", "Sam").await;
    let (release, [first, second]) = two_disc_release(&mut kim).await;
    let mine = id(&collection(&mut kim, json!({"name": "Mine"})).await);
    let mut sams = Vec::new();
    for (name, access) in [("Shown", "view"), ("Hidden", "hidden"), ("Shared", "edit")] {
        let made = id(&collection(&mut sam, json!({"name": name})).await);
        let shared = sam
            .put(
                &format!("/api/collections/{made}/sharing"),
                json!({"household_access": access, "grants": []}),
            )
            .await;
        assert_eq!(shared.status, StatusCode::OK, "{:?}", shared.body);
        let body = json!({"collection_id": made, "release_id": release});
        sams.push(id(&copy(&mut sam, body).await));
    }
    let [shown, hidden, shared] = sams[..] else {
        unreachable!()
    };
    let graded = id(&copy(
        &mut kim,
        json!({"collection_id": mine, "release_id": release, "notes": "Signed",
               "discs": [{"medium_id": first, "media_condition": "VG+"},
                         {"medium_id": second, "missing": true}]}),
    )
    .await);
    let digital = id(&copy(
        &mut kim,
        json!({"collection_id": mine, "release_id": release, "kind": "digital"}),
    )
    .await);
    let ripped = copy(
        &mut kim,
        json!({"collection_id": mine, "release_id": release}),
    )
    .await;
    rip(&pool, id(&ripped["discs"][0]), "accurate").await;
    rip(&pool, id(&ripped["discs"][1]), "secure").await;
    let ripped = id(&ripped);
    let picked = [
        shown, graded, hidden, ripped, graded, digital, shared, 999_999,
    ];

    // Asked first, it says the same and changes nothing.
    let before = newest_set(&pool).await;
    let asked = kim
        .post(
            "/api/copies/delete",
            Some(json!({"copy_ids": picked, "dry_run": true})),
        )
        .await;
    assert_eq!(asked.status, StatusCode::OK, "{:?}", asked.body);
    assert_eq!(asked.body["deleted"], json!([graded, digital, shared]));
    assert_eq!(newest_set(&pool).await, before);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM copies")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(count, 6);

    let done = kim
        .post("/api/copies/delete", Some(json!({"copy_ids": picked})))
        .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body, asked.body);
    // The hidden one isn't mentioned, as if there were none.
    let kept = done.body["kept"].as_array().unwrap();
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert_eq!(kept[0]["id"], shown);
    assert_eq!(kept[0]["reason"], "no_access");
    assert_eq!(kept[0]["release"]["title"]["original"], "初恋");
    assert_eq!(kept[1]["id"], ripped);
    assert_eq!(kept[1]["reason"], "has_rips");
    // Each reason is what deleting it alone answers.
    for copy in kept {
        let alone = kim
            .delete(&format!("/api/copies/{}", copy["id"]))
            .await
            .body;
        assert_eq!(copy["message"], alone["message"]);
    }
    for gone in [graded, digital, shared] {
        let gone = sam.get(&format!("/api/copies/{gone}")).await;
        assert_error(&gone, StatusCode::NOT_FOUND, "not_found");
    }
    for left in [shown, hidden, ripped] {
        let left = sam.get(&format!("/api/copies/{left}")).await;
        assert_eq!(left.status, StatusCode::OK, "{:?}", left.body);
    }

    // One Change set, and one undo brings all three back.
    let set = newest_set(&pool).await;
    let made = kim.get(&format!("/api/change-sets/{set}")).await;
    assert_eq!(made.body["change_count"], 3, "{:?}", made.body);
    let undone = kim
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_eq!(undone.status, StatusCode::OK, "{:?}", undone.body);
    let back = kim.get(&format!("/api/copies/{graded}")).await.body;
    assert_eq!(back["notes"], "Signed");
    assert_eq!(back["discs"][0]["media_condition"], "VG+");
    assert_eq!(back["discs"][1]["missing"], true);
    let back = kim.get(&format!("/api/copies/{digital}")).await.body;
    assert_eq!(back["kind"], "digital");
    let back = sam.get(&format!("/api/copies/{shared}")).await;
    assert_eq!(back.status, StatusCode::OK, "{:?}", back.body);

    // Nothing to delete changes nothing; none, or too many, is a 400.
    let before = newest_set(&pool).await;
    let nothing = kim
        .post("/api/copies/delete", Some(json!({"copy_ids": [hidden]})))
        .await;
    assert_eq!(nothing.body, json!({"deleted": [], "kept": []}));
    assert_eq!(newest_set(&pool).await, before);
    for ids in [json!([]), json!((1..=1001).collect::<Vec<i64>>())] {
        let refused = kim
            .post("/api/copies/delete", Some(json!({"copy_ids": ids})))
            .await;
        assert_message(
            &refused,
            StatusCode::BAD_REQUEST,
            "bad_request",
            "give 1 to 1000 Copies",
        );
    }
}
