//! Pushing Copies to their Collections' Discogs accounts
//! (`discogs/push.rs`): saving, adding, deleting and moving Copies, against
//! a fake Discogs whose collections are invented. Releases are the recorded
//! fixtures.

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use discurator_server::{
    auth::{self, Identity, session},
    discogs::push,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, OTHER_TOKEN, OTHER_USERNAME, TOKEN, USERNAME},
};

/// The Wall = ザ・ウォール (JP 2000), two CDs.
const THE_WALL: i64 = 7789130;
/// Rage #2, one CD.
const RAGE: i64 = 1516285;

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

async fn setup(pool: &PgPool) -> (FakeDiscogs, Router) {
    let (fake, state) = setup_state(pool).await;
    (fake, discurator_server::router(state))
}

async fn setup_state(pool: &PgPool) -> (FakeDiscogs, discurator_server::AppState) {
    let fake = FakeDiscogs::start().await;
    let state =
        support::state_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    (fake, state)
}

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_status(&response, StatusCode::CREATED);
    response.body["id"].as_i64().unwrap()
}

/// A Collection called `name`, linked with `token`.
async fn linked_collection(browser: &mut Browser, name: &str, token: &str) -> i64 {
    let id = collection(browser, name).await;
    let linked = browser
        .put(
            &format!("/api/collections/{id}/discogs"),
            json!({"token": token}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    id
}

/// A Release made from the Discogs release `discogs_id`.
async fn release(browser: &mut Browser, discogs_id: i64) -> Value {
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": discogs_id.to_string()})),
        )
        .await;
    assert_status(&response, StatusCode::CREATED);
    response.body["release"].clone()
}

/// The Release's Media's ids.
fn media(release: &Value) -> Vec<i64> {
    release["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| medium["id"].as_i64().unwrap())
        .collect()
}

async fn add_copy(browser: &mut Browser, body: Value) -> Value {
    let response = browser.post("/api/copies", Some(body)).await;
    assert_status(&response, StatusCode::CREATED);
    response.body
}

/// The Copy once nothing of it is waiting to be pushed.
async fn pushed(browser: &mut Browser, copy: i64) -> Value {
    for _ in 0..500 {
        let response = browser.get(&format!("/api/copies/{copy}")).await;
        assert_status(&response, StatusCode::OK);
        let busy = response.body["discogs_pushes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|push| push["state"] == "pending" || push["state"] == "running");
        if !busy {
            return response.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Copy is still being pushed");
}

/// A Collection's pushes once none is running or due.
async fn settled(browser: &mut Browser, collection: i64) -> Vec<Value> {
    for _ in 0..500 {
        let response = browser
            .get(&format!("/api/collections/{collection}/discogs/pushes"))
            .await;
        assert_status(&response, StatusCode::OK);
        let pushes = response.body["pushes"].as_array().unwrap().clone();
        let busy = pushes.iter().any(|push| {
            push["state"] == "running"
                || (push["state"] == "pending" && !push["waiting"].as_bool().unwrap())
        });
        if !busy {
            return pushes;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Collection's pushes are still running");
}

fn update_of(copy: &Value) -> &Value {
    copy["discogs_pushes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|push| push["kind"] == "update")
        .unwrap_or_else(|| panic!("no update in {copy}"))
}

/// The item `instance` of `username`'s collection.
fn item_of(fake: &FakeDiscogs, username: &str, instance: i64) -> Option<Value> {
    fake.collection(username)
        .into_iter()
        .find(|item| item["instance_id"] == instance)
}

/// An item's value for a field.
fn field(item: &Value, field_id: i64) -> Option<String> {
    item["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["field_id"] == field_id)
        .map(|note| note["value"].as_str().unwrap().to_owned())
}

/// A collection item as Discogs lists one, with invented values.
fn item(instance_id: i64, release: i64, folder: i64, notes: Value) -> Value {
    json!({
        "id": release,
        "instance_id": instance_id,
        "folder_id": folder,
        "rating": 0,
        "date_added": "2021-03-04T05:06:07-08:00",
        "basic_information": {
            "id": release,
            "title": "Example",
            "year": 2000,
            "thumb": "",
            "artists": [{"name": "Example Artist", "anv": "", "join": "", "id": 1}],
            "labels": [],
            "formats": [{"name": "CD", "qty": "2", "descriptions": []}],
        },
        "notes": notes,
    })
}

/// Import `username`'s collection into the Collection and accept every
/// suggestion, answering the Copies by instance id.
async fn imported(browser: &mut Browser, collection: i64) -> Vec<Value> {
    let started = browser
        .post(
            &format!("/api/collections/{collection}/discogs/import"),
            None,
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    for _ in 0..500 {
        let import = browser
            .get(&format!("/api/collections/{collection}/discogs/import"))
            .await;
        if import.body["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let started = browser
        .post(
            &format!("/api/collections/{collection}/suggested-copies/accept"),
            Some(json!({"suggestions": "all"})),
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    for _ in 0..500 {
        let run = browser
            .get(&format!(
                "/api/collections/{collection}/suggested-copies/accept"
            ))
            .await;
        if run.body["state"] != "running" {
            assert_eq!(run.body["state"], "finished", "{:?}", run.body);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let accepted = browser
        .get(&format!(
            "/api/collections/{collection}/suggested-copies/accept/results?outcome=accepted&limit=500"
        ))
        .await;
    assert_status(&accepted, StatusCode::OK);
    let mut copies = Vec::new();
    for accepted in accepted.body["results"].as_array().unwrap() {
        let copy = browser
            .get(&format!("/api/copies/{}", accepted["copy_id"]))
            .await;
        copies.push(copy.body);
    }
    copies
}

/// The `PUT` body that keeps `copy` as it is.
fn as_input(copy: &Value) -> Value {
    json!({
        "collection_id": copy["collection_id"],
        "location_id": copy["location_id"],
        "sleeve_condition": copy["sleeve_condition"],
        "sleeve_type": copy["sleeve_type"],
        "notes": copy["notes"],
        "discogs_folder_id": copy["discogs_folder_id"],
        "discs": copy["discs"].as_array().unwrap().iter().map(|disc| json!({
            "medium_id": disc["medium_id"],
            "media_condition": disc["media_condition"],
        })).collect::<Vec<_>>(),
    })
}

fn with(mut input: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        input[key] = value.clone();
    }
    input
}

fn graded(discs: &Value, grade: &str) -> Value {
    Value::Array(
        discs
            .as_array()
            .unwrap()
            .iter()
            .map(|disc| json!({"medium_id": disc["medium_id"], "media_condition": grade}))
            .collect(),
    )
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn saving_a_copy_pushes_it_to_its_item(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    // `example-user`'s Sleeve Condition options are its own; Media
    // Condition 1 has grades, Notes 3, Sleeve Type 4.
    fake.set_collection(
        USERNAME,
        vec![item(
            101,
            THE_WALL,
            1,
            json!([
                {"field_id": 1, "value": "Very Good (VG)"},
                {"field_id": 2, "value": "OK"},
                {"field_id": 4, "value": "CD: Digipak"},
                {"field_id": 3, "value": "Old notes."},
            ]),
        )],
    );
    let copies = imported(&mut kim, kims).await;
    let copy = &copies[0];
    assert_eq!(copy["discogs_instance_id"], 101);
    // Accepting a suggestion pushes nothing: the item has its values.
    assert!(copy["discogs_pushes"].as_array().unwrap().is_empty());
    assert!(fake.writes().is_empty());

    let id = copy["id"].as_i64().unwrap();
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            with(
                as_input(copy),
                json!({
                    "discs": graded(&copy["discs"], "NM"),
                    "sleeve_condition": "VG+",
                    "sleeve_type": "CD: Book",
                    "notes": "Cracked tray.",
                    "discogs_folder_id": 2000001,
                }),
            ),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    assert_eq!(update_of(&saved.body)["state"], "pending");

    let copy = pushed(&mut kim, id).await;
    let update = update_of(&copy);
    assert_eq!(update["state"], "done", "{update}");
    // No option of the account's means VG+: reported, never guessed.
    let problems = update["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0]["field"], "Sleeve Condition");
    assert!(
        problems[0]["message"].as_str().unwrap().contains("VG+"),
        "{problems:?}"
    );
    // The Collection lists it among those with problems, and only there.
    let ids = |page: Value| -> Vec<Value> {
        page["pushes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["id"].clone())
            .collect()
    };
    let listed = |query: &'static str| {
        format!("/api/collections/{kims}/discogs/pushes?state=done&has_problems={query}")
    };
    let with_problems = kim.get(&listed("true")).await;
    assert_status(&with_problems, StatusCode::OK);
    assert_eq!(with_problems.body["total"], 1);
    assert_eq!(ids(with_problems.body), [update["id"].clone()]);
    let without = kim.get(&listed("false")).await;
    assert_eq!(without.body["total"], 0, "{:?}", without.body);

    let item = item_of(&fake, USERNAME, 101).unwrap();
    assert_eq!(item["folder_id"], 2000001);
    assert_eq!(field(&item, 1).as_deref(), Some("Near Mint (NM or M-)"));
    assert_eq!(field(&item, 2).as_deref(), Some("OK"));
    assert_eq!(field(&item, 4).as_deref(), Some("CD: Book"));
    assert_eq!(field(&item, 3).as_deref(), Some("Cracked tray."));

    // Saving again with nothing changed sets nothing.
    fake.clear_requests();
    let saved = kim.put(&format!("/api/copies/{id}"), as_input(&copy)).await;
    assert_status(&saved, StatusCode::OK);
    pushed(&mut kim, id).await;
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_can_t_be_pushed_is_left_alone(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(
        USERNAME,
        vec![item(
            101,
            THE_WALL,
            1,
            json!([
                {"field_id": 1, "value": "Very Good (VG)"},
                {"field_id": 2, "value": "Needs Cleaning"},
            ]),
        )],
    );
    let copies = imported(&mut kim, kims).await;
    let copy = &copies[0];
    let id = copy["id"].as_i64().unwrap();
    // One Disc not graded, the sleeve's unmapped option, and a Sleeve
    // Type that isn't one of the account's.
    let discs = copy["discs"].as_array().unwrap();
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            with(
                as_input(copy),
                json!({
                    "discs": [
                        {"medium_id": discs[0]["medium_id"], "media_condition": "M"},
                        {"medium_id": discs[1]["medium_id"], "media_condition": null},
                    ],
                    "sleeve_condition": null,
                    "sleeve_type": "Jewel case",
                    "discogs_folder_id": 999,
                }),
            ),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    let copy = pushed(&mut kim, id).await;
    let update = update_of(&copy);
    assert_eq!(update["state"], "done", "{update}");
    let fields: Vec<&str> = update["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem["field"].as_str().unwrap())
        .collect();
    assert_eq!(
        fields,
        ["Folder", "Sleeve Condition", "Sleeve Type"],
        "{update}"
    );

    let item = item_of(&fake, USERNAME, 101).unwrap();
    assert_eq!(item["folder_id"], 1);
    // Not graded while a Disc isn't: Discogs keeps its grade.
    assert_eq!(field(&item, 1).as_deref(), Some("Very Good (VG)"));
    assert_eq!(field(&item, 2).as_deref(), Some("Needs Cleaning"));
    assert_eq!(field(&item, 4), None);

    // Once the option is mapped, pushing again sets it.
    let mapped = kim
        .put(
            &format!("/api/collections/{kims}/discogs/condition-mapping"),
            json!({"options": [{"field_id": 2, "value": "Needs Cleaning", "grade": "G"},
                               {"field_id": 2, "value": "OK", "grade": "VG+"}],
                   "pushed": []}),
        )
        .await;
    assert_status(&mapped, StatusCode::OK);
    let graded = kim
        .put(
            &format!("/api/copies/{id}"),
            with(as_input(&copy), json!({"sleeve_condition": "VG+"})),
        )
        .await;
    assert_status(&graded, StatusCode::OK);
    pushed(&mut kim, id).await;
    let item = item_of(&fake, USERNAME, 101).unwrap();
    assert_eq!(field(&item, 2).as_deref(), Some("OK"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn adding_a_copy_adds_it_to_discogs(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    let copy = add_copy(
        &mut sam,
        json!({
            "collection_id": sams,
            "release_id": rage["id"],
            "sleeve_condition": "VG+",
            "notes": "Signed.",
            "discs": [{"medium_id": media(&rage)[0], "media_condition": "NM"}],
        }),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    let copy = pushed(&mut sam, id).await;
    assert_eq!(update_of(&copy)["state"], "done", "{copy}");
    let instance = copy["discogs_instance_id"].as_i64().expect("an item");
    // "Uncategorized", where Discogs filed it.
    assert_eq!(copy["discogs_folder_id"], 1);

    let item = item_of(&fake, OTHER_USERNAME, instance).unwrap();
    assert_eq!(item["id"], RAGE);
    assert_eq!(item["folder_id"], 1);
    assert_eq!(field(&item, 1).as_deref(), Some("Near Mint (NM or M-)"));
    assert_eq!(field(&item, 2).as_deref(), Some("Very Good Plus (VG+)"));
    assert_eq!(field(&item, 3).as_deref(), Some("Signed."));

    // A Copy of a Release that isn't on Discogs isn't pushed.
    let local = sam
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Home Recordings"},
                "artist_credit": {"entries": [{"artist_id": rage["artist_credit"]["entries"][0]["artist"]["id"]}]},
                "media": [{"position": 1, "tracks": [{"position": 1, "title": {"original": "Demo"}}]}],
            })),
        )
        .await;
    assert_status(&local, StatusCode::CREATED);
    let other = add_copy(
        &mut sam,
        json!({"collection_id": sams, "release_id": local.body["id"]}),
    )
    .await;
    assert!(other["discogs_pushes"].as_array().unwrap().is_empty());
    // Nor one in a Collection that isn't linked.
    let unlinked = collection(&mut sam, "Sam's shelf").await;
    let third = add_copy(
        &mut sam,
        json!({"collection_id": unlinked, "release_id": rage["id"]}),
    )
    .await;
    assert!(third["discogs_pushes"].as_array().unwrap().is_empty());
    // Nor a Digital Copy (#498), added or saved, in the linked Collection.
    let digital = add_copy(
        &mut sam,
        json!({"kind": "digital", "collection_id": sams, "release_id": rage["id"]}),
    )
    .await;
    assert!(digital["discogs_pushes"].as_array().unwrap().is_empty());
    let saved = sam
        .put(
            &format!("/api/copies/{}", digital["id"]),
            json!({"collection_id": sams, "notes": "FLAC from the label's shop"}),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    assert!(saved.body["discogs_pushes"].as_array().unwrap().is_empty());
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_a_copy_can_remove_its_item(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    let mut instances = Vec::new();
    let mut ids = Vec::new();
    for _ in 0..2 {
        let copy = add_copy(
            &mut sam,
            json!({"collection_id": sams, "release_id": rage["id"]}),
        )
        .await;
        let id = copy["id"].as_i64().unwrap();
        let copy = pushed(&mut sam, id).await;
        instances.push(copy["discogs_instance_id"].as_i64().unwrap());
        ids.push(id);
    }
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 2);

    // Without asking, nothing changes on Discogs.
    let kept = sam.delete(&format!("/api/copies/{}", ids[0])).await;
    assert_status(&kept, StatusCode::NO_CONTENT);
    assert!(item_of(&fake, OTHER_USERNAME, instances[0]).is_some());

    let removed = sam
        .delete(&format!("/api/copies/{}?remove_from_discogs=true", ids[1]))
        .await;
    assert_status(&removed, StatusCode::NO_CONTENT);
    let pushes = settled(&mut sam, sams).await;
    let removal = pushes
        .iter()
        .find(|push| push["kind"] == "remove")
        .expect("a removal");
    assert_eq!(removal["state"], "done", "{removal}");
    assert_eq!(removal["reason"], "deleted");
    assert_eq!(removal["copy_id"], Value::Null);
    assert_eq!(removal["instance_id"], instances[1]);
    assert!(item_of(&fake, OTHER_USERNAME, instances[1]).is_none());
    assert!(item_of(&fake, OTHER_USERNAME, instances[0]).is_some());
    // The deleted Copies' updates went with them.
    assert_eq!(pushes.len(), 1, "{pushes:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_several_copies_can_remove_their_items(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let unlinked = linked_collection(&mut sam, "Attic", TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    let mut ids = Vec::new();
    let mut instances = Vec::new();
    for collection in [sams, sams, sams, unlinked] {
        let copy = add_copy(
            &mut sam,
            json!({"collection_id": collection, "release_id": rage["id"]}),
        )
        .await;
        let id = copy["id"].as_i64().unwrap();
        let copy = pushed(&mut sam, id).await;
        ids.push(id);
        instances.push(copy["discogs_instance_id"].as_i64().unwrap());
    }
    let gone = sam
        .delete(&format!("/api/collections/{unlinked}/discogs"))
        .await;
    assert_status(&gone, StatusCode::NO_CONTENT);
    // Still an item, as one is whose account went.
    sqlx::query("UPDATE copies SET discogs_instance_id = $2 WHERE id = $1")
        .bind(ids[3])
        .bind(instances[3])
        .execute(&pool)
        .await
        .unwrap();
    // The third is being pushed.
    sqlx::query("UPDATE discogs_pushes SET state = 'running' WHERE copy_id = $1")
        .bind(ids[2])
        .execute(&pool)
        .await
        .unwrap();
    // One in no Collection of Discogs' goes as without asking.
    let plain = collection(&mut sam, "Shelf").await;
    let copy = add_copy(
        &mut sam,
        json!({"collection_id": plain, "release_id": rage["id"]}),
    )
    .await;
    ids.push(copy["id"].as_i64().unwrap());

    let input = json!({"copy_ids": ids, "remove_from_discogs": true, "dry_run": true});
    let asked = sam.post("/api/copies/delete", Some(input)).await;
    assert_status(&asked, StatusCode::OK);
    let removals: i64 =
        sqlx::query_scalar("SELECT count(*) FROM discogs_pushes WHERE kind = 'remove'")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(removals, 0);
    let input = json!({"copy_ids": ids, "remove_from_discogs": true});
    let done = sam.post("/api/copies/delete", Some(input)).await;
    assert_status(&done, StatusCode::OK);
    assert_eq!(done.body, asked.body);
    assert_eq!(done.body["deleted"], json!([ids[0], ids[1], ids[4]]));
    let kept = &done.body["kept"];
    assert_eq!(kept[0]["id"], ids[2]);
    assert_eq!(kept[0]["reason"], "being_pushed");
    assert_eq!(kept[1]["id"], ids[3]);
    assert_eq!(kept[1]["reason"], "not_linked");

    for _ in 0..500 {
        if item_of(&fake, OTHER_USERNAME, instances[0]).is_none()
            && item_of(&fake, OTHER_USERNAME, instances[1]).is_none()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(item_of(&fake, OTHER_USERNAME, instances[0]).is_none());
    assert!(item_of(&fake, OTHER_USERNAME, instances[1]).is_none());
    assert!(item_of(&fake, OTHER_USERNAME, instances[2]).is_some());

    // Without asking, the items stay, and undoing makes the Copy its item.
    let input = json!({"copy_ids": [ids[3]]});
    let done = sam.post("/api/copies/delete", Some(input)).await;
    assert_eq!(done.body["deleted"], json!([ids[3]]), "{:?}", done.body);
    assert!(item_of(&fake, USERNAME, instances[3]).is_some());
    let set: i64 = sqlx::query_scalar("SELECT max(id) FROM change_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    let undone = sam
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    let back = sam.get(&format!("/api/copies/{}", ids[3])).await;
    assert_eq!(back.body["discogs_instance_id"], instances[3]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn moving_a_copy_moves_its_item(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let sams = linked_collection(&mut kim, "Sam's CDs", OTHER_TOKEN).await;
    fake.set_collection(
        USERNAME,
        vec![item(
            101,
            RAGE,
            2000001,
            json!([{"field_id": 1, "value": "Very Good (VG)"}, {"field_id": 3, "value": "Kim's."}]),
        )],
    );
    let copies = imported(&mut kim, kims).await;
    let copy = &copies[0];
    let id = copy["id"].as_i64().unwrap();

    let moving = with(
        as_input(copy),
        json!({"collection_id": sams, "discogs_folder_id": null}),
    );
    // It changes both accounts, so it has to be confirmed.
    let refused = kim.put(&format!("/api/copies/{id}"), moving.clone()).await;
    assert_status(&refused, StatusCode::CONFLICT);
    let message = refused.body["message"].as_str().unwrap();
    assert!(message.contains(USERNAME), "{message}");
    assert!(message.contains(OTHER_USERNAME), "{message}");
    assert!(fake.writes().is_empty());

    let moved = kim
        .put(&format!("/api/copies/{id}?discogs_move=true"), moving)
        .await;
    assert_status(&moved, StatusCode::OK);
    assert_eq!(moved.body["collection_id"], sams);
    // The old item, until the new one is made.
    assert_eq!(moved.body["discogs_instance_id"], 101);
    let removal = moved.body["discogs_pushes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|push| push["kind"] == "remove")
        .expect("a removal")
        .clone();
    assert_eq!(removal["username"], USERNAME);
    assert_eq!(removal["reason"], "moved");

    let copy = pushed(&mut kim, id).await;
    let instance = copy["discogs_instance_id"].as_i64().unwrap();
    assert_ne!(instance, 101);
    assert!(item_of(&fake, USERNAME, 101).is_none());
    let item = item_of(&fake, OTHER_USERNAME, instance).unwrap();
    assert_eq!(item["id"], RAGE);
    assert_eq!(field(&item, 1).as_deref(), Some("Very Good (VG)"));
    assert_eq!(field(&item, 3).as_deref(), Some("Kim's."));
    // Added to the new account before leaving the old one.
    let writes: Vec<(String, String)> = fake
        .writes()
        .into_iter()
        .map(|request| (request.method, request.path))
        .collect();
    let added = writes
        .iter()
        .position(|(method, path)| {
            method == "POST"
                && path == &format!("/users/{OTHER_USERNAME}/collection/folders/1/releases/{RAGE}")
        })
        .expect("an add");
    let deleted = writes
        .iter()
        .position(|(method, _)| method == "DELETE")
        .expect("a removal");
    assert!(added < deleted, "{writes:?}");
    // Only the update is left on the Copy.
    assert_eq!(copy["discogs_pushes"].as_array().unwrap().len(), 1);

    // Moving it to a Collection with no account removes the item, then
    // forgets it.
    let shelf = collection(&mut kim, "Shelf").await;
    let moved = kim
        .put(
            &format!("/api/copies/{id}?discogs_move=true"),
            with(as_input(&copy), json!({"collection_id": shelf})),
        )
        .await;
    assert_status(&moved, StatusCode::OK);
    let copy = pushed(&mut kim, id).await;
    assert_eq!(copy["discogs_instance_id"], Value::Null);
    assert!(item_of(&fake, OTHER_USERNAME, instance).is_none());
    assert!(
        copy["discogs_pushes"].as_array().unwrap().is_empty(),
        "{copy}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_failed_move_keeps_the_old_item(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let sams = linked_collection(&mut kim, "Sam's CDs", OTHER_TOKEN).await;
    fake.set_collection(USERNAME, vec![item(101, RAGE, 1, json!([]))]);
    let copies = imported(&mut kim, kims).await;
    let copy = &copies[0];
    let id = copy["id"].as_i64().unwrap();

    // Discogs refuses the add.
    fake.fail_writes(1, StatusCode::UNPROCESSABLE_ENTITY);
    let moved = kim
        .put(
            &format!("/api/copies/{id}?discogs_move=true"),
            with(as_input(copy), json!({"collection_id": sams})),
        )
        .await;
    assert_status(&moved, StatusCode::OK);
    let pushes = settled(&mut kim, sams).await;
    let update = &pushes[0];
    assert_eq!(update["state"], "failed", "{update}");
    assert!(
        update["error"].as_str().unwrap().contains("refused"),
        "{update}"
    );
    // The old item stays until the new account has the Copy.
    let copy = kim.get(&format!("/api/copies/{id}")).await.body;
    let removal = copy["discogs_pushes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|push| push["kind"] == "remove")
        .unwrap()
        .clone();
    assert_eq!(removal["state"], "pending");
    assert_eq!(removal["waiting"], true);
    assert!(item_of(&fake, USERNAME, 101).is_some());
    assert!(fake.collection(OTHER_USERNAME).is_empty());
    // Nor can it move again meanwhile.
    let again = kim
        .put(
            &format!("/api/copies/{id}?discogs_move=true"),
            with(as_input(&copy), json!({"collection_id": kims})),
        )
        .await;
    assert_status(&again, StatusCode::CONFLICT);

    let retried = kim
        .post(&format!("/api/discogs-pushes/{}/retry", update["id"]), None)
        .await;
    assert_status(&retried, StatusCode::ACCEPTED);
    let copy = pushed(&mut kim, id).await;
    assert_eq!(update_of(&copy)["state"], "done");
    assert!(item_of(&fake, USERNAME, 101).is_none());
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 1);
    assert_ne!(copy["discogs_instance_id"], 101);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn failures_that_may_pass_are_retried(pool: PgPool) {
    let (fake, state) = setup_state(&pool).await;
    let app = discurator_server::router(state.clone());
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    fake.fail_writes(1, StatusCode::BAD_GATEWAY);
    let copy = add_copy(
        &mut sam,
        json!({"collection_id": sams, "release_id": rage["id"]}),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    // Pending again, for later.
    let mut update = Value::Null;
    for _ in 0..500 {
        let copy = sam.get(&format!("/api/copies/{id}")).await.body;
        update = update_of(&copy).clone();
        if update["error"].is_string() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(update["state"], "pending", "{update}");
    assert_eq!(update["attempts"], 1);
    assert!(update["next_attempt_at"].is_string());

    // Its turn comes.
    sqlx::query("UPDATE discogs_pushes SET next_attempt_at = now()")
        .execute(&pool)
        .await
        .unwrap();
    push::drain(&state).await.unwrap();
    let copy = pushed(&mut sam, id).await;
    let update = update_of(&copy);
    assert_eq!(update["state"], "done", "{update}");
    assert_eq!(update["attempts"], 2);
    assert_eq!(update["error"], Value::Null);
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_add_whose_answer_was_lost_is_found(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    fake.fail_writes(1, StatusCode::BAD_REQUEST);
    let copy = add_copy(
        &mut sam,
        json!({"collection_id": sams, "release_id": rage["id"]}),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    let copy = pushed(&mut sam, id).await;
    assert_eq!(update_of(&copy)["state"], "failed");
    // As if Discogs had made the item but the answer never came: another
    // item of the release, older, is someone else's copy.
    let now = chrono::Utc::now().to_rfc3339();
    let mut made = item(555, RAGE, 1, json!([]));
    made["date_added"] = json!(now);
    fake.set_collection(OTHER_USERNAME, vec![item(444, RAGE, 1, json!([])), made]);
    sqlx::query("UPDATE discogs_pushes SET adding_since = now() WHERE copy_id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    fake.clear_requests();
    let retried = sam
        .post(
            &format!("/api/discogs-pushes/{}/retry", update_of(&copy)["id"]),
            None,
        )
        .await;
    assert_status(&retried, StatusCode::ACCEPTED);
    let copy = pushed(&mut sam, id).await;
    assert_eq!(update_of(&copy)["state"], "done", "{copy}");
    assert_eq!(copy["discogs_instance_id"], 555, "{copy}");
    assert!(
        !fake.writes().iter().any(|request| request.method == "POST"
            && request.path.ends_with(&format!("/releases/{RAGE}"))),
        "added again: {:?}",
        fake.writes()
    );
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_being_pushed_isn_t_deleted(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    let pause = fake.pause(&format!(
        "/users/{OTHER_USERNAME}/collection/folders/1/releases/{RAGE}"
    ));
    let copy = add_copy(
        &mut sam,
        json!({"collection_id": sams, "release_id": rage["id"]}),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    pause.reached().await;
    let refused = sam.delete(&format!("/api/copies/{id}")).await;
    assert_status(&refused, StatusCode::CONFLICT);
    pause.resume();
    let copy = pushed(&mut sam, id).await;
    assert!(copy["discogs_instance_id"].is_i64(), "{copy}");
    let deleted = sam
        .delete(&format!("/api/copies/{id}?remove_from_discogs=true"))
        .await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    settled(&mut sam, sams).await;
    assert!(fake.collection(OTHER_USERNAME).is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn pushes_the_server_left_running_are_taken_up(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = collection(&mut kim, "Kim's CDs").await;
    sqlx::query(
        "INSERT INTO discogs_pushes (kind, collection_id, discogs_user_id, username, instance_id, \
         reason, state) VALUES ('remove', $1, 1, 'someone', 7, 'deleted', 'running')",
    )
    .bind(kims)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(push::interrupt_running(&pool).await.unwrap(), 1);
    let state: String = sqlx::query_scalar("SELECT state::text FROM discogs_pushes")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(state, "pending");
}

/// Serve a fake Discogs for trying pushes against a running server, never
/// the real one. `example-user` (token `test-token`) has two invented
/// items, of The Wall (instance 101) and Rage #2 (102); `other-user`
/// (`other-token`) has none.
///
/// ```bash
/// FAKE_DISCOGS_PORT=8082 cargo test -p discurator-server --test integration discogs_push::serve_a_fake_discogs -- --ignored --exact --nocapture
/// ```
///
/// prints the settings to start the server with.
#[tokio::test]
#[ignore = "serves until interrupted"]
async fn serve_a_fake_discogs() {
    let port = std::env::var("FAKE_DISCOGS_PORT").map_or(8082, |port| port.parse().unwrap());
    let fake = FakeDiscogs::start_on(port).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(
                101,
                THE_WALL,
                1,
                json!([
                    {"field_id": 1, "value": "Very Good (VG)"},
                    {"field_id": 2, "value": "OK"},
                    {"field_id": 4, "value": "CD: Digipak"},
                ]),
            ),
            item(
                102,
                RAGE,
                2000001,
                json!([{"field_id": 1, "value": "Mint (M)"}]),
            ),
        ],
    );
    println!("DISCURATOR_DISCOGS_URL={}", fake.url);
    tokio::signal::ctrl_c().await.unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn with_pushing_off_nothing_is_written_to_discogs(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let discogs = discurator_server::discogs::Discogs::new(discurator_server::discogs::Settings {
        push: false,
        ..fake.settings()
    });
    let state = support::state_with_discogs(pool.clone(), discogs, Some(SecretKey::generate()));
    let app = discurator_server::router(state.clone());
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let me = kim.get("/api/me").await;
    assert_eq!(me.body["discogs_push"], false);
    // Linking, looking up and importing read Discogs as before.
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let release = release(&mut kim, RAGE).await;

    // A save asks for its push, which waits.
    let copy = add_copy(
        &mut kim,
        json!({"collection_id": kims, "release_id": release["id"]}),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    push::drain(&state).await.unwrap();
    let copy = kim.get(&format!("/api/copies/{id}")).await;
    let update = &copy.body["discogs_pushes"][0];
    assert_eq!(update["state"], "pending", "{update}");
    assert_eq!(update["attempts"], 0, "{update}");

    // Pushing now and retrying say why not.
    let now = kim
        .post(&format!("/api/copies/{id}/discogs-push"), None)
        .await;
    assert_status(&now, StatusCode::CONFLICT);
    assert!(
        now.body["message"]
            .as_str()
            .unwrap()
            .contains("DISCURATOR_DISCOGS_PUSH")
    );
    let retried = kim
        .post(&format!("/api/discogs-pushes/{}/retry", update["id"]), None)
        .await;
    assert_status(&retried, StatusCode::CONFLICT);

    // Asking to remove an item waits too.
    sqlx::query!(
        "UPDATE copies SET discogs_instance_id = 101 WHERE id = $1",
        id
    )
    .execute(&pool)
    .await
    .unwrap();
    let deleted = kim
        .delete(&format!("/api/copies/{id}?remove_from_discogs=true"))
        .await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    push::drain(&state).await.unwrap();
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());

    // And the client itself refuses to write, before sending anything.
    fake.clear_requests();
    let refused = state
        .discogs
        .remove_item(
            &support::fake_discogs::token(),
            USERNAME,
            &discurator_server::discogs::ItemAddress {
                folder_id: 1,
                release_id: RAGE,
                instance_id: 101,
            },
        )
        .await;
    assert!(matches!(
        refused,
        Err(discurator_server::discogs::Error::PushesOff)
    ));
    assert!(fake.requests().is_empty());
}

/// The newest Change set's id.
async fn newest_set(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT max(id) FROM change_sets")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_restored_copy_is_pushed_to_its_own_item_or_added_again(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    let rage = release(&mut sam, RAGE).await;
    let copy = add_copy(
        &mut sam,
        json!({"collection_id": sams, "release_id": rage["id"], "notes": "First."}),
    )
    .await;
    let id = copy["id"].as_i64().unwrap();
    let instance = pushed(&mut sam, id).await["discogs_instance_id"]
        .as_i64()
        .unwrap();

    // Deleted, its item stays on Discogs; undone (#542), the Copy is that
    // item again, not added as another. The item has its values still, so
    // nothing needs pushing, as when a Suggested Copy is accepted.
    let deleted = sam.delete(&format!("/api/copies/{id}")).await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let set = newest_set(&pool).await;
    fake.clear_requests();
    let undone = sam
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    let back = pushed(&mut sam, id).await;
    assert_eq!(back["discogs_instance_id"], instance, "{back}");
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 1);
    assert!(
        !fake.writes().iter().any(|request| request.method == "POST"
            && request.path.ends_with(&format!("/releases/{RAGE}"))),
        "added again: {:?}",
        fake.writes()
    );

    // Deleted with its item, undone, it is added again.
    let removed = sam
        .delete(&format!("/api/copies/{id}?remove_from_discogs=true"))
        .await;
    assert_status(&removed, StatusCode::NO_CONTENT);
    let set = newest_set(&pool).await;
    settled(&mut sam, sams).await;
    assert!(fake.collection(OTHER_USERNAME).is_empty());
    let undone = sam
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_status(&undone, StatusCode::OK);
    let back = pushed(&mut sam, id).await;
    let added = back["discogs_instance_id"].as_i64().expect("an item");
    assert_ne!(added, instance);
    assert_eq!(fake.collection(OTHER_USERNAME).len(), 1);
    let item = item_of(&fake, OTHER_USERNAME, added).unwrap();
    assert_eq!(field(&item, 3).as_deref(), Some("First."));
}
