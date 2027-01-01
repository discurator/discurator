//! Discogs folders from Locations (#88): mapping Locations to a linked
//! Collection's Discogs folders, a Copy's folder following its Location on
//! every change, applying the mappings to the Copies already there, and a
//! folder gone from Discogs. Against the fake Discogs, whose `example-user`
//! has Folder 1, 2 and 3 (2000001 to 2000003) besides All and Uncategorized.

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use discurator_server::{
    AppState,
    auth::{self, Identity, session},
    discogs::{Discogs, Settings},
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, OTHER_TOKEN, TOKEN, USERNAME, fixture},
};

/// The Wall = ザ・ウォール (JP 2000), two CDs.
const THE_WALL: i64 = 7789130;
const FOLDER_1: i64 = 2000001;
const FOLDER_2: i64 = 2000002;
const FOLDER_3: i64 = 2000003;

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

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

async fn setup(pool: &PgPool, push: bool) -> (FakeDiscogs, Router) {
    let fake = FakeDiscogs::start().await;
    let state: AppState = support::state_with_discogs(
        pool.clone(),
        Discogs::new(Settings {
            push,
            ..fake.settings()
        }),
        Some(SecretKey::generate()),
    );
    (fake, discurator_server::router(state))
}

async fn created(response: Response) -> Value {
    assert_status(&response, StatusCode::CREATED);
    response.body
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

async fn linked(browser: &mut Browser, name: &str, token: &str) -> i64 {
    let collection = created(
        browser
            .post("/api/collections", Some(json!({"name": name})))
            .await,
    )
    .await;
    let linked = browser
        .put(
            &format!("/api/collections/{}/discogs", id(&collection)),
            json!({"token": token}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    id(&collection)
}

async fn location(browser: &mut Browser, name: &str, parent: Option<i64>) -> i64 {
    id(&created(
        browser
            .post(
                "/api/locations",
                Some(json!({"name": name, "parent_id": parent})),
            )
            .await,
    )
    .await)
}

async fn release(browser: &mut Browser) -> i64 {
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": THE_WALL.to_string()})),
        )
        .await;
    assert_status(&response, StatusCode::CREATED);
    response.body["release"]["id"].as_i64().unwrap()
}

async fn copy(browser: &mut Browser, body: Value) -> Value {
    created(browser.post("/api/copies", Some(body)).await).await
}

/// `PUT` the Copy with `changes` on top of what it is.
async fn changed(browser: &mut Browser, copy: &Value, changes: Value) -> Value {
    let mut input = json!({
        "collection_id": copy["collection_id"],
        "location_id": copy["location_id"],
        "discogs_folder_id": copy["discogs_folder_id"],
        "discs": copy["discs"].as_array().unwrap().iter().map(|disc| json!({
            "medium_id": disc["medium_id"], "media_condition": disc["media_condition"],
        })).collect::<Vec<_>>(),
    });
    for (key, value) in changes.as_object().unwrap() {
        input[key] = value.clone();
    }
    let response = browser
        .put(&format!("/api/copies/{}", id(copy)), input)
        .await;
    assert_status(&response, StatusCode::OK);
    response.body
}

/// The Copy `id` once its pushes have all ended, as an item of its account.
async fn pushed(browser: &mut Browser, id: i64) -> Value {
    let mut copy = Value::Null;
    for _ in 0..500 {
        copy = browser.get(&format!("/api/copies/{id}")).await.body;
        let busy = copy["discogs_pushes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|push| push["state"] == "pending" || push["state"] == "running");
        if !busy && !copy["discogs_instance_id"].is_null() {
            return copy;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never pushed: {copy}");
}

async fn map(browser: &mut Browser, collection: i64, mappings: Value) -> Response {
    browser
        .put(
            &format!("/api/collections/{collection}/discogs/folder-mappings"),
            json!({"mappings": mappings}),
        )
        .await
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copys_folder_follows_the_deepest_mapped_location(pool: PgPool) {
    let (_, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let room = location(&mut kim, "Room", None).await;
    let shelf = location(&mut kim, "Shelf A", Some(room)).await;
    let box1 = location(&mut kim, "Box 1", Some(shelf)).await;
    let other_shelf = location(&mut kim, "Shelf B", Some(room)).await;
    let attic = location(&mut kim, "Attic", None).await;
    let mapped = map(
        &mut kim,
        kims,
        json!([
            {"location_id": room, "folder_id": FOLDER_1},
            {"location_id": shelf, "folder_id": FOLDER_2},
        ]),
    )
    .await;
    assert_status(&mapped, StatusCode::OK);
    assert_eq!(
        mapped.body["mappings"],
        json!([
            {"location_id": room, "location_path": ["Room"], "folder_id": FOLDER_1, "folder_name": "Folder 1"},
            {"location_id": shelf, "location_path": ["Room", "Shelf A"], "folder_id": FOLDER_2, "folder_name": "Folder 2"},
        ])
    );
    let wall = release(&mut kim).await;

    // Made in a Location under Shelf A: Shelf A's, the deepest.
    let made = copy(
        &mut kim,
        json!({"release_id": wall, "collection_id": kims, "location_id": box1}),
    )
    .await;
    assert_eq!(made["discogs_folder_id"], FOLDER_2);
    assert_eq!(
        made["discogs_folder_location"],
        json!({"id": shelf, "name": "Shelf A"})
    );

    // Moved under Room but not Shelf A: Room's.
    let moved = changed(&mut kim, &made, json!({"location_id": other_shelf})).await;
    assert_eq!(moved["discogs_folder_id"], FOLDER_1);
    assert_eq!(moved["discogs_folder_location"]["name"], "Room");

    // Set by hand: it stays while the Location does.
    let by_hand = changed(&mut kim, &moved, json!({"discogs_folder_id": FOLDER_3})).await;
    assert_eq!(by_hand["discogs_folder_id"], FOLDER_3);
    assert_eq!(by_hand["discogs_folder_location"], Value::Null);
    let noted = changed(&mut kim, &by_hand, json!({"notes": "Still by hand."})).await;
    assert_eq!(noted["discogs_folder_id"], FOLDER_3);

    // Somewhere unmapped keeps the folder it has.
    let attic_copy = changed(&mut kim, &noted, json!({"location_id": attic})).await;
    assert_eq!(attic_copy["discogs_folder_id"], FOLDER_3);
    // And back into a mapped Location takes the mapping again.
    let back = changed(&mut kim, &attic_copy, json!({"location_id": box1})).await;
    assert_eq!(back["discogs_folder_id"], FOLDER_2);
    // Each change of folder queued a push.
    assert!(
        back["discogs_pushes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|push| push["kind"] == "update"),
        "{back}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn moving_to_another_collection_applies_its_mappings(pool: PgPool) {
    let (_, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let others = linked(&mut kim, "Other CDs", OTHER_TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    // `other-user` has only All and Uncategorized.
    assert_status(
        &map(
            &mut kim,
            others,
            json!([{"location_id": shelf, "folder_id": 1}]),
        )
        .await,
        StatusCode::OK,
    );
    assert_status(
        &map(
            &mut kim,
            kims,
            json!([{"location_id": shelf, "folder_id": FOLDER_2}]),
        )
        .await,
        StatusCode::OK,
    );
    let wall = release(&mut kim).await;
    let made = copy(
        &mut kim,
        json!({"release_id": wall, "collection_id": kims, "location_id": shelf}),
    )
    .await;
    assert_eq!(made["discogs_folder_id"], FOLDER_2);
    // Its push makes it an item in `example-user`'s collection, and moving
    // an item to another account must be confirmed. Wait for the item, so
    // the move doesn't race the push (#557, #581's CI: a move before it was
    // unconfirmed, one after it a 409).
    let item = pushed(&mut kim, id(&made)).await;
    let input = json!({
        "collection_id": others,
        "location_id": item["location_id"],
        "discogs_folder_id": null,
        "discs": item["discs"].as_array().unwrap().iter().map(|disc| json!({
            "medium_id": disc["medium_id"], "media_condition": disc["media_condition"],
        })).collect::<Vec<_>>(),
    });
    let moved = kim
        .put(
            &format!("/api/copies/{}?discogs_move=true", id(&item)),
            input,
        )
        .await;
    assert_status(&moved, StatusCode::OK);
    assert_eq!(moved.body["discogs_folder_id"], 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn mappings_apply_to_the_copies_already_there_once_asked(pool: PgPool) {
    let (fake, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    let elsewhere = location(&mut kim, "Elsewhere", None).await;
    let wall = release(&mut kim).await;
    let mut ids = Vec::new();
    for location in [shelf, shelf, elsewhere] {
        let made = copy(
            &mut kim,
            json!({"release_id": wall, "collection_id": kims, "location_id": location,
                   "discogs_folder_id": FOLDER_1}),
        )
        .await;
        ids.push(id(&made));
    }
    // Saving a mapping changes no Copy, and says how many applying would.
    let mapped = map(
        &mut kim,
        kims,
        json!([{"location_id": shelf, "folder_id": FOLDER_3}]),
    )
    .await;
    assert_status(&mapped, StatusCode::OK);
    assert_eq!(mapped.body["to_apply"], 2);
    let first = kim.get(&format!("/api/copies/{}", ids[0])).await.body;
    assert_eq!(first["discogs_folder_id"], FOLDER_1);

    // The Copies' own pushes land first, so what is written after this is
    // the mappings' (#557): counted while an add was still landing, the
    // check below passed without them.
    for copy in &ids {
        pushed(&mut kim, *copy).await;
    }
    let before = fake.writes().len();
    let applied = kim
        .post(
            &format!("/api/collections/{kims}/discogs/folder-mappings/apply"),
            None,
        )
        .await;
    assert_status(&applied, StatusCode::OK);
    assert_eq!(applied.body, json!({"copies": 2}));
    for (copy, folder) in ids.iter().zip([FOLDER_3, FOLDER_3, FOLDER_1]) {
        let got = kim.get(&format!("/api/copies/{copy}")).await.body;
        assert_eq!(got["discogs_folder_id"], folder, "{got}");
    }
    let after = kim
        .get(&format!("/api/collections/{kims}/discogs/folder-mappings"))
        .await;
    assert_eq!(after.body["to_apply"], 0);
    // Their pushes went through the queue to Discogs.
    for _ in 0..500 {
        if fake.writes().len() > before {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(fake.writes().len() > before, "nothing was pushed");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_folder_gone_from_discogs_drops_its_mappings_and_says_so(pool: PgPool) {
    let (fake, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    let other = location(&mut kim, "Other", None).await;
    assert_status(
        &map(
            &mut kim,
            kims,
            json!([
                {"location_id": shelf, "folder_id": FOLDER_2},
                {"location_id": other, "folder_id": FOLDER_1},
            ]),
        )
        .await,
        StatusCode::OK,
    );
    // Folder 2 goes on Discogs, and Folder 1 is renamed.
    let mut folders = fixture("collection-folders.json");
    let list = folders["folders"].as_array_mut().unwrap();
    list.retain(|folder| folder["id"] != FOLDER_2);
    for folder in list.iter_mut() {
        if folder["id"] == FOLDER_1 {
            folder["name"] = json!("Renamed");
        }
    }
    fake.serve(&format!("/users/{USERNAME}/collection/folders"), folders);
    let refreshed = kim
        .post(&format!("/api/collections/{kims}/discogs/refresh"), None)
        .await;
    assert_status(&refreshed, StatusCode::OK);
    let now = kim
        .get(&format!("/api/collections/{kims}/discogs/folder-mappings"))
        .await
        .body;
    assert_eq!(
        now["mappings"],
        json!([{"location_id": other, "location_path": ["Other"], "folder_id": FOLDER_1, "folder_name": "Renamed"}])
    );
    let dropped = now["dropped"].as_array().unwrap();
    assert_eq!(dropped.len(), 1);
    assert_eq!(dropped[0]["location_path"], json!(["Shelf"]));
    assert_eq!(dropped[0]["folder_name"], "Folder 2");

    let dismissed = kim
        .delete(&format!(
            "/api/collections/{kims}/discogs/folder-mappings/dropped"
        ))
        .await;
    assert_status(&dismissed, StatusCode::NO_CONTENT);
    let now = kim
        .get(&format!("/api/collections/{kims}/discogs/folder-mappings"))
        .await
        .body;
    assert_eq!(now["dropped"], json!([]));

    // A Location deleted takes its mapping with it.
    let deleted = kim.delete(&format!("/api/locations/{other}")).await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let now = kim
        .get(&format!("/api/collections/{kims}/discogs/folder-mappings"))
        .await
        .body;
    assert_eq!(now["mappings"], json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn mappings_refuse_what_isnt_there(pool: PgPool) {
    let (_, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    for (mappings, needle) in [
        (json!([{"location_id": shelf, "folder_id": 123}]), "folder"),
        (json!([{"location_id": shelf, "folder_id": 0}]), "folder"),
        (
            json!([{"location_id": shelf, "folder_id": FOLDER_1}, {"location_id": shelf, "folder_id": FOLDER_2}]),
            "twice",
        ),
        (
            json!([{"location_id": 999_999, "folder_id": FOLDER_1}]),
            "Location",
        ),
    ] {
        let refused = map(&mut kim, kims, mappings).await;
        assert_status(&refused, StatusCode::BAD_REQUEST);
        let message = refused.body["message"].as_str().unwrap();
        assert!(message.contains(needle), "{message:?} lacks {needle:?}");
    }
    let unlinked = created(
        kim.post("/api/collections", Some(json!({"name": "Unlinked"})))
            .await,
    )
    .await;
    let refused = map(&mut kim, id(&unlinked), json!([])).await;
    assert_status(&refused, StatusCode::CONFLICT);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn with_pushing_off_the_folder_is_set_and_nothing_is_written(pool: PgPool) {
    let (fake, app) = setup(&pool, false).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    assert_status(
        &map(
            &mut kim,
            kims,
            json!([{"location_id": shelf, "folder_id": FOLDER_2}]),
        )
        .await,
        StatusCode::OK,
    );
    let wall = release(&mut kim).await;
    let made = copy(
        &mut kim,
        json!({"release_id": wall, "collection_id": kims, "location_id": shelf}),
    )
    .await;
    assert_eq!(made["discogs_folder_id"], FOLDER_2);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_suggestion_accepted_into_a_mapped_location_takes_its_folder(pool: PgPool) {
    let (fake, app) = setup(&pool, true).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf", None).await;
    assert_status(
        &map(
            &mut kim,
            kims,
            json!([{"location_id": shelf, "folder_id": FOLDER_2}]),
        )
        .await,
        StatusCode::OK,
    );
    // The item is in Uncategorized on Discogs.
    fake.set_collection(
        USERNAME,
        vec![json!({
            "id": THE_WALL, "instance_id": 101, "folder_id": 1, "rating": 0,
            "date_added": "2021-03-04T05:06:07-08:00",
            "basic_information": {
                "id": THE_WALL, "title": "Example", "year": 2000, "thumb": "",
                "artists": [{"name": "Example Artist", "anv": "", "join": "", "id": 1}],
                "labels": [], "formats": [{"name": "CD", "qty": "2", "descriptions": []}],
            },
            "notes": [],
        })],
    );
    let started = kim
        .post(
            &format!("/api/collections/{kims}/discogs/import"),
            Some(json!({"location_id": shelf})),
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    for _ in 0..500 {
        let import = kim
            .get(&format!("/api/collections/{kims}/discogs/import"))
            .await;
        if import.body["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let accept = kim
        .post(
            &format!("/api/collections/{kims}/suggested-copies/accept"),
            Some(json!({"suggestions": "all"})),
        )
        .await;
    assert_status(&accept, StatusCode::ACCEPTED);
    let mut copy = Value::Null;
    for _ in 0..500 {
        let run = kim
            .get(&format!("/api/collections/{kims}/suggested-copies/accept"))
            .await;
        if run.body["state"] != "running" {
            let results = kim
                .get(&format!(
                    "/api/collections/{kims}/suggested-copies/accept/results?outcome=accepted"
                ))
                .await;
            let copy_id = results.body["results"][0]["copy_id"].as_i64().unwrap();
            copy = kim.get(&format!("/api/copies/{copy_id}")).await.body;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(copy["location_id"], shelf);
    assert_eq!(copy["discogs_folder_id"], FOLDER_2);
    // Its push moves the item to that folder.
    for _ in 0..500 {
        if fake
            .collection(USERNAME)
            .iter()
            .any(|item| item["instance_id"] == 101 && item["folder_id"] == FOLDER_2)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the item didn't move: {:?}", fake.collection(USERNAME));
}
