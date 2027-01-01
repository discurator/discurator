//! Locations (`/api/locations`): the tree Copies are kept in, shared by
//! every Collection.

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

fn assert_message(response: &Response, status: StatusCode, code: &str, needle: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(needle), "{message:?} lacks {needle:?}");
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

fn ok(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body
}

async fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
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

/// Move the Location `id` under `parent`, keeping its name.
async fn move_location(
    browser: &mut Browser,
    id: i64,
    name: &str,
    parent: Option<i64>,
) -> Response {
    browser
        .put(
            &format!("/api/locations/{id}"),
            json!({"name": name, "parent_id": parent}),
        )
        .await
}

/// A one-disc Release titled `title`, by a new Artist.
async fn release(browser: &mut Browser, title: &str) -> i64 {
    let artist = created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Cornelius"}})),
            )
            .await,
    )
    .await;
    id(&created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": title},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [{"position": 1, "tracks": [{"position": 1, "title": {"original": "Star Fruits Surf Rider"}}]}],
                })),
            )
            .await,
    )
    .await)
}

async fn collection(browser: &mut Browser, body: Value) -> i64 {
    id(&created(browser.post("/api/collections", Some(body)).await).await)
}

async fn copy(
    browser: &mut Browser,
    collection: i64,
    release: i64,
    location: Option<i64>,
) -> Value {
    created(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": collection, "release_id": release, "location_id": location})),
            )
            .await,
    )
    .await
}

/// The `path` of every Location in the tree, in the order listed.
async fn paths(browser: &mut Browser) -> Vec<Value> {
    ok(browser.get("/api/locations").await)
        .as_array()
        .unwrap()
        .iter()
        .map(|location| location["path"].clone())
        .collect()
}

/// The ids of the Copies in the Location `id` and under it, and the total.
async fn copies_in(browser: &mut Browser, id: i64) -> (Vec<i64>, i64) {
    let page = ok(browser.get(&format!("/api/copies?location_id={id}")).await);
    let ids = page["copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|copy| copy["id"].as_i64().unwrap())
        .collect();
    (ids, page["total"].as_i64().unwrap())
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_three_level_tree_lists_in_outline_order_with_paths(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;

    let living_room = created(
        browser
            .post(
                "/api/locations",
                Some(json!({"name": "  Living room ", "notes": " By the window.\nLeft side. "})),
            )
            .await,
    )
    .await;
    assert_eq!(living_room["name"], "Living room");
    assert_eq!(living_room["notes"], "By the window.\nLeft side.");
    assert_eq!(living_room["parent_id"], Value::Null);
    assert_eq!(living_room["path"], json!(["Living room"]));
    let living_room = id(&living_room);
    let shelf = location(&mut browser, "Shelf 3", Some(living_room)).await;
    let box_a = created(
        browser
            .post(
                "/api/locations",
                Some(json!({"name": "Box A", "parent_id": shelf})),
            )
            .await,
    )
    .await;
    assert_eq!(box_a["parent_id"], shelf);
    assert_eq!(box_a["path"], json!(["Living room", "Shelf 3", "Box A"]));
    assert_eq!(box_a["copy_count"], 0);
    assert_eq!(box_a["total_copy_count"], 0);
    assert_eq!(
        ok(browser.get(&format!("/api/locations/{}", id(&box_a))).await),
        box_a
    );

    // Siblings by name ignoring case, each right after its parent.
    let attic = location(&mut browser, "attic", None).await;
    location(&mut browser, "Box B", Some(attic)).await;
    location(&mut browser, "Shelf 1", Some(living_room)).await;
    assert_eq!(
        paths(&mut browser).await,
        [
            json!(["attic"]),
            json!(["attic", "Box B"]),
            json!(["Living room"]),
            json!(["Living room", "Shelf 1"]),
            json!(["Living room", "Shelf 3"]),
            json!(["Living room", "Shelf 3", "Box A"]),
        ]
    );

    // Notes are cleared by a replace that leaves them out.
    let renamed = ok(browser
        .put(
            &format!("/api/locations/{living_room}"),
            json!({"name": "Lounge"}),
        )
        .await);
    assert_eq!(renamed["notes"], Value::Null);
    assert_eq!(
        ok(browser.get(&format!("/api/locations/{}", id(&box_a))).await)["path"],
        json!(["Lounge", "Shelf 3", "Box A"])
    );

    assert_message(
        &browser
            .post(
                "/api/locations",
                Some(json!({"name": "Box", "parent_id": 999_999})),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "no Location with the id 999999",
    );
    assert_message(
        &browser
            .post("/api/locations", Some(json!({"name": " "})))
            .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "empty",
    );
    assert_eq!(
        browser.get("/api/locations/999999").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browser
            .put("/api/locations/999999", json!({"name": "Nowhere"}))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_from_two_collections_share_a_location_listed_from_its_ancestors(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let (sam, _, _) = sign_in(&pool, &bus, "sam", "Sam").await;
    let mine = collection(&mut browser, json!({"name": "CDs"})).await;
    let theirs = collection(&mut browser, json!({"name": "CDs", "owner_id": sam})).await;
    let fantasma = release(&mut browser, "Fantasma").await;
    let point = release(&mut browser, "Point").await;

    let living_room = location(&mut browser, "Living room", None).await;
    let shelf = location(&mut browser, "Shelf 3", Some(living_room)).await;
    let box_a = location(&mut browser, "Box A", Some(shelf)).await;
    let bedroom = location(&mut browser, "Bedroom", None).await;

    let a = copy(&mut browser, mine, point, Some(box_a)).await;
    assert_eq!(a["location_id"], box_a);
    let b = copy(&mut browser, theirs, fantasma, Some(box_a)).await;
    let c = copy(&mut browser, mine, fantasma, Some(shelf)).await;
    let elsewhere = copy(&mut browser, theirs, point, Some(bedroom)).await;
    let nowhere = copy(&mut browser, mine, point, None).await;
    assert_eq!(nowhere["location_id"], Value::Null);

    // Both Collections' Copies in Box A, by title then when they were added;
    // from Shelf 3 and the Living room, Box A's too.
    assert_eq!(
        copies_in(&mut browser, box_a).await,
        (vec![id(&b), id(&a)], 2)
    );
    assert_eq!(
        copies_in(&mut browser, shelf).await,
        (vec![id(&b), id(&c), id(&a)], 3)
    );
    assert_eq!(
        copies_in(&mut browser, living_room).await,
        (vec![id(&b), id(&c), id(&a)], 3)
    );
    assert_eq!(
        copies_in(&mut browser, bedroom).await,
        (vec![id(&elsewhere)], 1)
    );
    let page = ok(browser
        .get(&format!(
            "/api/copies?location_id={living_room}&limit=2&offset=1"
        ))
        .await);
    assert_eq!(page["total"], 3);
    assert_eq!(page["copies"][0]["id"], id(&c));
    assert_eq!(page["copies"][1]["id"], id(&a));
    assert_eq!(page["copies"].as_array().unwrap().len(), 2);
    assert_eq!(
        browser
            .get(&format!("/api/copies?location_id={box_a}&limit=0"))
            .await
            .status,
        StatusCode::BAD_REQUEST
    );
    // One that doesn't exist holds nothing.
    assert_eq!(copies_in(&mut browser, 999_999).await, (vec![], 0));

    // Counts: its own, and with everything under it.
    let tree = ok(browser.get("/api/locations").await);
    let counts: Vec<(Value, i64, i64)> = tree
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["name"].clone(),
                l["copy_count"].as_i64().unwrap(),
                l["total_copy_count"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        counts,
        [
            (json!("Bedroom"), 1, 1),
            (json!("Living room"), 0, 3),
            (json!("Shelf 3"), 1, 3),
            (json!("Box A"), 2, 2),
        ]
    );
    let shelf_alone = ok(browser.get(&format!("/api/locations/{shelf}")).await);
    assert_eq!(shelf_alone["copy_count"], 1);
    assert_eq!(shelf_alone["total_copy_count"], 3);

    // And by Collection: each one with Copies in it or under it, its own
    // and with everything under it.
    let by_collection = |l: &Value| -> Vec<(i64, i64, i64)> {
        l["collections"]
            .as_array()
            .unwrap_or_else(|| panic!("no collections in {l}"))
            .iter()
            .map(|c| {
                (
                    c["collection_id"].as_i64().unwrap(),
                    c["copy_count"].as_i64().unwrap(),
                    c["total_copy_count"].as_i64().unwrap(),
                )
            })
            .collect()
    };
    let in_tree = |id: i64| {
        tree.as_array()
            .unwrap()
            .iter()
            .find(|l| l["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(by_collection(&in_tree(bedroom)), [(theirs, 1, 1)]);
    assert_eq!(
        by_collection(&in_tree(living_room)),
        [(mine, 0, 2), (theirs, 0, 1)]
    );
    assert_eq!(
        by_collection(&in_tree(shelf)),
        [(mine, 1, 2), (theirs, 0, 1)]
    );
    assert_eq!(
        by_collection(&in_tree(box_a)),
        [(mine, 1, 1), (theirs, 1, 1)]
    );
    assert_eq!(by_collection(&shelf_alone), by_collection(&in_tree(shelf)));
    let empty = location(&mut browser, "Empty", None).await;
    let empty = ok(browser.get(&format!("/api/locations/{empty}")).await);
    assert_eq!(empty["collections"], json!([]));

    // A replace moves a Copy to another Location, and one that leaves
    // `location_id` out takes it out of any.
    let copy_url = format!("/api/copies/{}", id(&a));
    let moved = ok(browser
        .put(
            &copy_url,
            json!({"collection_id": mine, "location_id": bedroom}),
        )
        .await);
    assert_eq!(moved["location_id"], bedroom);
    assert_eq!(copies_in(&mut browser, box_a).await, (vec![id(&b)], 1));
    let taken_out = ok(browser.put(&copy_url, json!({"collection_id": mine})).await);
    assert_eq!(taken_out["location_id"], Value::Null);
    assert_eq!(
        copies_in(&mut browser, bedroom).await,
        (vec![id(&elsewhere)], 1)
    );
    assert_message(
        &browser
            .put(
                &copy_url,
                json!({"collection_id": mine, "location_id": 999_999}),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "no Location with the id 999999",
    );
    assert_message(
        &browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": mine, "release_id": point, "location_id": 999_999})),
            )
            .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
        "no Location with the id 999999",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_move_takes_the_subtree_with_it(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let point = release(&mut browser, "Point").await;
    let living_room = location(&mut browser, "Living room", None).await;
    let shelf = location(&mut browser, "Shelf 3", Some(living_room)).await;
    let box_a = location(&mut browser, "Box A", Some(shelf)).await;
    let bedroom = location(&mut browser, "Bedroom", None).await;
    let a = copy(&mut browser, cds, point, Some(box_a)).await;

    let moved = ok(move_location(&mut browser, shelf, "Shelf 3", Some(bedroom)).await);
    assert_eq!(moved["parent_id"], bedroom);
    assert_eq!(moved["path"], json!(["Bedroom", "Shelf 3"]));
    assert_eq!(
        paths(&mut browser).await,
        [
            json!(["Bedroom"]),
            json!(["Bedroom", "Shelf 3"]),
            json!(["Bedroom", "Shelf 3", "Box A"]),
            json!(["Living room"]),
        ]
    );
    assert_eq!(copies_in(&mut browser, bedroom).await, (vec![id(&a)], 1));
    assert_eq!(copies_in(&mut browser, living_room).await, (vec![], 0));

    // To the top, by leaving `parent_id` out.
    let top = ok(browser
        .put(&format!("/api/locations/{box_a}"), json!({"name": "Box A"}))
        .await);
    assert_eq!(top["parent_id"], Value::Null);
    assert_eq!(top["path"], json!(["Box A"]));
    assert_eq!(copies_in(&mut browser, bedroom).await, (vec![], 0));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_location_cannot_move_inside_itself(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let living_room = location(&mut browser, "Living room", None).await;
    let shelf = location(&mut browser, "Shelf 3", Some(living_room)).await;
    let box_a = location(&mut browser, "Box A", Some(shelf)).await;
    let before = paths(&mut browser).await;

    for (moved, name, parent) in [
        (living_room, "Living room", box_a),
        (living_room, "Living room", shelf),
        (shelf, "Shelf 3", box_a),
        (box_a, "Box A", box_a),
    ] {
        assert_message(
            &move_location(&mut browser, moved, name, Some(parent)).await,
            StatusCode::CONFLICT,
            "conflict",
            "inside itself or one of its sub-Locations",
        );
    }
    assert_eq!(paths(&mut browser).await, before);
    // Staying where it is isn't a move.
    ok(move_location(&mut browser, box_a, "Box A", Some(shelf)).await);
}

/// Two moves that are each fine but make a cycle together: A under D while
/// B goes under E, where D is under B and E under A. They lock no row the
/// other needs, so only the tree's advisory lock keeps the second from
/// passing.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn concurrent_moves_cannot_make_a_cycle_together(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let a = location(&mut browser, "A", None).await;
    let e = location(&mut browser, "E", Some(a)).await;
    let b = location(&mut browser, "B", None).await;
    let d = location(&mut browser, "D", Some(b)).await;

    let reparent = "UPDATE locations SET parent_id = $2 WHERE id = $1";
    let mut first = pool.begin().await.unwrap();
    sqlx::query(reparent)
        .bind(a)
        .bind(d)
        .execute(&mut *first)
        .await
        .unwrap();
    let second = tokio::spawn({
        let pool = pool.clone();
        async move {
            let mut second = pool.begin().await.unwrap();
            sqlx::query(reparent)
                .bind(b)
                .bind(e)
                .execute(&mut *second)
                .await?;
            second.commit().await
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!second.is_finished(), "the second move didn't wait");
    first.commit().await.unwrap();
    match second.await.unwrap() {
        Err(sqlx::Error::Database(error)) => {
            assert_eq!(error.constraint(), Some("locations_no_cycle"))
        }
        other => panic!("the second move wasn't refused: {other:?}"),
    }
    assert_eq!(
        paths(&mut browser).await,
        [
            json!(["B"]),
            json!(["B", "D"]),
            json!(["B", "D", "A"]),
            json!(["B", "D", "A", "E"]),
        ]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_empty_location_can_be_deleted(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let point = release(&mut browser, "Point").await;
    let shelf = location(&mut browser, "Shelf 3", None).await;
    let box_a = location(&mut browser, "Box A", Some(shelf)).await;
    let box_b = location(&mut browser, "Box B", Some(shelf)).await;
    let a = copy(&mut browser, cds, point, Some(shelf)).await;
    let b = copy(&mut browser, cds, point, Some(box_a)).await;

    assert_message(
        &browser.delete(&format!("/api/locations/{shelf}")).await,
        StatusCode::CONFLICT,
        "conflict",
        "holds 2 sub-Locations and 1 Copy",
    );
    assert_message(
        &browser.delete(&format!("/api/locations/{box_a}")).await,
        StatusCode::CONFLICT,
        "conflict",
        "holds 1 Copy;",
    );
    let deleted = browser.delete(&format!("/api/locations/{box_b}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{:?}", deleted.body);
    assert_eq!(
        browser
            .delete(&format!("/api/locations/{box_b}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );

    // Emptied: its Copies moved out and its sub-Location deleted.
    browser.delete(&format!("/api/copies/{}", id(&b))).await;
    ok(browser
        .put(
            &format!("/api/copies/{}", id(&a)),
            json!({"collection_id": cds}),
        )
        .await);
    assert_eq!(
        browser
            .delete(&format!("/api/locations/{box_a}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        browser
            .delete(&format!("/api/locations/{shelf}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(ok(browser.get("/api/locations").await), json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn siblings_have_different_names_ignoring_case(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let shelf_1 = location(&mut browser, "Shelf 1", None).await;
    let shelf_2 = location(&mut browser, "Shelf 2", None).await;
    let box_a = location(&mut browser, "Box A", Some(shelf_1)).await;
    // The same name under another parent is another Location.
    let other_box_a = location(&mut browser, "Box A", Some(shelf_2)).await;

    assert_message(
        &browser
            .post(
                "/api/locations",
                Some(json!({"name": "box a", "parent_id": shelf_1})),
            )
            .await,
        StatusCode::CONFLICT,
        "conflict",
        "already holds a Location called \"box a\"",
    );
    assert_message(
        &browser
            .post("/api/locations", Some(json!({"name": "SHELF 1"})))
            .await,
        StatusCode::CONFLICT,
        "conflict",
        "at the top",
    );
    // Renaming into a sibling's name, and moving next to a namesake.
    let box_b = location(&mut browser, "Box B", Some(shelf_1)).await;
    assert_eq!(
        move_location(&mut browser, box_b, "BOX A", Some(shelf_1))
            .await
            .status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        move_location(&mut browser, other_box_a, "Box A", Some(shelf_1))
            .await
            .status,
        StatusCode::CONFLICT
    );
    // Changing only its own name's case is fine.
    let renamed = ok(move_location(&mut browser, box_a, "box A", Some(shelf_1)).await);
    assert_eq!(renamed["name"], "box A");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn changes_are_published_as_live_events(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut browser, cookie) = sign_in(&pool, &bus, "kim", "Kim").await;
    let cds = collection(&mut browser, json!({"name": "CDs"})).await;
    let point = release(&mut browser, "Point").await;
    let mut stream = EventStream::open(&app(&pool, &bus), &cookie, None).await;
    assert!(stream.next().await.data.is_none());

    let shelf = location(&mut browser, "Shelf", None).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_changed", "location_id": shelf})
    );
    let box_a = location(&mut browser, "Box A", Some(shelf)).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_changed", "location_id": box_a})
    );
    let a = copy(&mut browser, cds, point, Some(box_a)).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({
            "type": "copy_changed", "copy_id": id(&a), "collection_id": cds,
            "location_id": box_a, "release_id": point,
        })
    );
    // A move is one event, for the Location that moved.
    ok(move_location(&mut browser, shelf, "Shelf", None).await);
    let other = location(&mut browser, "Other", None).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_changed", "location_id": shelf})
    );
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_changed", "location_id": other})
    );
    ok(move_location(&mut browser, shelf, "Shelf", Some(other)).await);
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_changed", "location_id": shelf})
    );
    browser.delete(&format!("/api/copies/{}", id(&a))).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({
            "type": "copy_deleted", "copy_id": id(&a), "collection_id": cds,
            "location_id": box_a, "release_id": point,
        })
    );
    // A refused delete publishes nothing.
    browser.delete(&format!("/api/locations/{shelf}")).await;
    browser.delete(&format!("/api/locations/{box_a}")).await;
    assert_eq!(
        stream.next_event().await.1,
        json!({"type": "location_deleted", "location_id": box_a})
    );
    assert!(stream.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn locations_need_a_signed_in_user(pool: PgPool) {
    let bus = Bus::default();
    let (_, mut signed_in, _) = sign_in(&pool, &bus, "kim", "Kim").await;
    let shelf = location(&mut signed_in, "Shelf", None).await;
    let url = format!("/api/locations/{shelf}");

    let mut browser = Browser::new(app(&pool, &bus));
    for response in [
        browser.get("/api/locations").await,
        browser
            .post("/api/locations", Some(json!({"name": "Mine"})))
            .await,
        browser.get(&url).await,
        browser.put(&url, json!({"name": "Mine"})).await,
        browser.delete(&url).await,
        browser.get("/api/copies").await,
    ] {
        assert_eq!(
            response.status,
            StatusCode::UNAUTHORIZED,
            "{:?}",
            response.body
        );
        assert_eq!(response.body["code"], "unauthenticated");
    }
    assert_eq!(ok(signed_in.get(&url).await)["name"], "Shelf");
    assert_eq!(paths(&mut signed_in).await, [json!(["Shelf"])]);
}
