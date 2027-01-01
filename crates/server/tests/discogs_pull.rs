//! Pulling Collections from their Discogs accounts (`discogs/sync.rs`):
//! changes made on Discogs reaching Copies, conflicts where both sides
//! changed, and resolving them, against a fake Discogs whose collections
//! are invented. Releases are the recorded fixtures.

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use discurator_server::{
    AppState,
    auth::{self, Identity, session},
    discogs::sync,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, TOKEN, USERNAME},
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

async fn setup(pool: &PgPool) -> (FakeDiscogs, AppState, Router) {
    let fake = FakeDiscogs::start().await;
    let state =
        support::state_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let app = discurator_server::router(state.clone());
    (fake, state, app)
}

async fn linked_collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_status(&response, StatusCode::CREATED);
    let id = response.body["id"].as_i64().unwrap();
    let linked = browser
        .put(
            &format!("/api/collections/{id}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    id
}

/// A collection item as Discogs lists one, with invented values:
/// `example-user`'s Media Condition is field 1, its own Sleeve Condition
/// options field 2, Notes 3 and Sleeve Type 4.
fn item(instance_id: i64, release: i64, folder: i64, media: &str, notes: &str) -> Value {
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
            "formats": [{"name": "CD", "qty": "1", "descriptions": []}],
        },
        "notes": [
            {"field_id": 1, "value": media},
            {"field_id": 2, "value": "OK"},
            {"field_id": 4, "value": "CD: Digipak"},
            {"field_id": 3, "value": notes},
        ],
    })
}

/// The import, once it isn't running.
async fn finished(browser: &mut Browser, collection: i64) -> Value {
    for _ in 0..500 {
        let import = browser
            .get(&format!("/api/collections/{collection}/discogs/import"))
            .await;
        assert_status(&import, StatusCode::OK);
        if import.body["state"] != "running" {
            return import.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the import is still running");
}

/// Pull the Collection, answering the import once it has run.
async fn pull(browser: &mut Browser, collection: i64) -> Value {
    let since = support::newest_change_set(browser).await;
    let started = browser
        .post(&format!("/api/collections/{collection}/discogs/pull"), None)
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    let import = finished(browser, collection).await;
    assert_eq!(import["state"], "finished", "{import}");
    // What it changed is one Change set, a Discogs pull (#540).
    let sets = support::change_sets_since(browser, since).await;
    for set in &sets {
        assert_eq!(set["run"], "discogs_pull", "{set}");
    }
    import
}

/// Import the collection and accept every suggestion, answering the
/// Copies' ids by instance id.
async fn imported(browser: &mut Browser, collection: i64) -> Vec<(i64, i64)> {
    let started = browser
        .post(
            &format!("/api/collections/{collection}/discogs/import"),
            None,
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    finished(browser, collection).await;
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
    let copies = browser
        .get(&format!("/api/copies?collection_id={collection}"))
        .await;
    assert_status(&copies, StatusCode::OK);
    let mut copies: Vec<_> = copies.body["copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|copy| {
            (
                copy["discogs_instance_id"].as_i64().unwrap(),
                copy["id"].as_i64().unwrap(),
            )
        })
        .collect();
    copies.sort();
    copies
}

async fn copy(browser: &mut Browser, id: i64) -> Value {
    let response = browser.get(&format!("/api/copies/{id}")).await;
    assert_status(&response, StatusCode::OK);
    response.body
}

/// The Copy once nothing of it is waiting to be pushed.
async fn pushed(browser: &mut Browser, id: i64) -> Value {
    for _ in 0..500 {
        let copy = copy(browser, id).await;
        let busy = copy["discogs_pushes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|push| push["state"] == "pending" || push["state"] == "running");
        if !busy {
            return copy;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Copy is still being pushed");
}

/// The `PUT` body that keeps `copy` as it is, with `changes`.
fn edited(copy: &Value, changes: Value) -> Value {
    let mut input = json!({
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
    });
    for (key, value) in changes.as_object().unwrap() {
        input[key] = value.clone();
    }
    input
}

fn field(item: &Value, field_id: i64) -> Option<String> {
    item["notes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["field_id"] == field_id)
        .map(|note| note["value"].as_str().unwrap().to_owned())
}

fn item_of(fake: &FakeDiscogs, instance: i64) -> Option<Value> {
    fake.collection(USERNAME)
        .into_iter()
        .find(|item| item["instance_id"] == instance)
}

/// Change the item `instance` on "Discogs".
fn edit_item(fake: &FakeDiscogs, instance: i64, edit: impl FnOnce(&mut Value)) {
    let mut items = fake.collection(USERNAME);
    let item = items
        .iter_mut()
        .find(|item| item["instance_id"] == instance)
        .unwrap();
    edit(item);
    fake.set_collection(USERNAME, items);
}

fn set_field(item: &mut Value, field_id: i64, value: &str) {
    for note in item["notes"].as_array_mut().unwrap() {
        if note["field_id"] == field_id {
            note["value"] = json!(value);
        }
    }
}

async fn conflicts(browser: &mut Browser, collection: i64) -> Vec<Value> {
    let response = browser
        .get(&format!("/api/collections/{collection}/discogs/conflicts"))
        .await;
    assert_status(&response, StatusCode::OK);
    let conflicts = response.body["conflicts"].as_array().unwrap().clone();
    assert_eq!(response.body["total"], conflicts.len());
    conflicts
}

async fn resolve(browser: &mut Browser, collection: i64, decisions: Value) -> Value {
    let response = browser
        .post(
            &format!("/api/collections/{collection}/discogs/conflicts/resolve"),
            Some(json!({"decisions": decisions})),
        )
        .await;
    assert_status(&response, StatusCode::OK);
    response.body
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_made_on_discogs_reaches_the_copy(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let copies = imported(&mut kim, kims).await;
    let id = copies[0].1;
    // The first pull finds the two in step.
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 0);
    assert_eq!(import["conflicts_found"], 0);
    assert_eq!(import["conflicts"], 0);

    edit_item(&fake, 101, |item| {
        item["folder_id"] = json!(2000001);
        set_field(item, 1, "Near Mint (NM or M-)");
        // An option of the account's own, not mapped: not compared.
        set_field(item, 2, "Needs Cleaning");
        set_field(item, 4, "CD: Book");
        set_field(item, 3, "Signed.");
    });
    fake.clear_requests();
    let before = copy(&mut kim, id).await["revision"].as_i64().unwrap();
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 1, "{import}");
    assert_eq!(import["conflicts"], 0, "{import}");
    let copy = copy(&mut kim, id).await;
    // A Sheet opened before the pull can't save over what it brought.
    assert_eq!(copy["revision"], before + 1);
    assert_eq!(copy["discogs_folder_id"], 2000001);
    assert_eq!(copy["media_condition"], "NM");
    assert!(
        copy["discs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|disc| disc["media_condition"] == "NM"),
        "{copy}"
    );
    assert_eq!(copy["sleeve_condition"], Value::Null);
    assert_eq!(copy["sleeve_type"], "CD: Book");
    assert_eq!(copy["notes"], "Signed.");
    // Nothing goes back to Discogs for it.
    assert!(copy["discogs_pushes"].as_array().unwrap().is_empty());
    assert!(fake.writes().is_empty(), "{:?}", fake.writes());

    // Pulling again changes nothing.
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_on_both_sides_is_a_conflict(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let id = imported(&mut kim, kims).await[0].1;
    pull(&mut kim, kims).await;

    // Saved here, and the push can't reach Discogs yet.
    fake.fail_writes(1, StatusCode::INTERNAL_SERVER_ERROR);
    let before = copy(&mut kim, id).await;
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            edited(
                &before,
                json!({"notes": "Mine.", "sleeve_type": "CD: Standard Jewel Case"}),
            ),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    let mut push = Value::Null;
    for _ in 0..500 {
        let copy = copy(&mut kim, id).await;
        push = copy["discogs_pushes"][0].clone();
        if push["state"] == "pending" && push["attempts"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(push["attempts"], 1, "{push}");
    // ...and changed on Discogs too.
    edit_item(&fake, 101, |item| {
        set_field(item, 3, "Theirs.");
        set_field(item, 4, "CD: Book");
    });

    let import = pull(&mut kim, kims).await;
    assert_eq!(import["conflicts_found"], 2, "{import}");
    assert_eq!(import["conflicts"], 2, "{import}");
    assert_eq!(import["copies_updated"], 0, "{import}");
    let found = conflicts(&mut kim, kims).await;
    assert_eq!(found.len(), 2, "{found:?}");
    let notes = found.iter().find(|c| c["field"] == "notes").unwrap();
    assert_eq!(notes["copy_id"], id);
    assert_eq!(notes["local"], "Mine.");
    assert_eq!(notes["discogs"], "Theirs.");
    assert_eq!(notes["instance_id"], 101);
    assert!(notes["synced_at"].is_string(), "{notes}");
    assert_eq!(notes["release"]["discogs_id"], THE_WALL);
    let sleeve_type = found.iter().find(|c| c["field"] == "sleeve_type").unwrap();
    assert_eq!(sleeve_type["local"], "CD: Standard Jewel Case");
    assert_eq!(sleeve_type["discogs"], "CD: Book");
    // Neither side is written over: the Copy keeps its values...
    let copy_now = copy(&mut kim, id).await;
    assert_eq!(copy_now["notes"], "Mine.");

    // ...and the push, run again, leaves the fields in conflict alone.
    let retried = kim
        .post(&format!("/api/discogs-pushes/{}/retry", push["id"]), None)
        .await;
    assert_status(&retried, StatusCode::ACCEPTED);
    let copy_now = pushed(&mut kim, id).await;
    let update = &copy_now["discogs_pushes"][0];
    assert_eq!(update["state"], "done", "{update}");
    let problems: Vec<_> = update["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem["field"].as_str().unwrap().to_owned())
        .collect();
    assert!(problems.contains(&"Notes".to_owned()), "{problems:?}");
    assert!(problems.contains(&"Sleeve Type".to_owned()), "{problems:?}");
    let on_discogs = item_of(&fake, 101).unwrap();
    assert_eq!(field(&on_discogs, 3).as_deref(), Some("Theirs."));
    assert_eq!(field(&on_discogs, 4).as_deref(), Some("CD: Book"));

    // Taking Discogs' notes and keeping Discurator's Sleeve Type.
    let resolved = resolve(
        &mut kim,
        kims,
        json!([
            {"conflict_id": notes["id"], "keep": "discogs"},
            {"conflict_id": sleeve_type["id"], "keep": "discurator"},
            {"conflict_id": 999999, "keep": "discogs"},
        ]),
    )
    .await;
    assert_eq!(
        resolved["resolved"].as_array().unwrap().len(),
        2,
        "{resolved}"
    );
    assert_eq!(resolved["refused"][0]["conflict_id"], 999999, "{resolved}");
    assert!(conflicts(&mut kim, kims).await.is_empty());
    let copy_now = pushed(&mut kim, id).await;
    assert_eq!(copy_now["notes"], "Theirs.");
    assert_eq!(copy_now["sleeve_type"], "CD: Standard Jewel Case");
    let on_discogs = item_of(&fake, 101).unwrap();
    assert_eq!(field(&on_discogs, 3).as_deref(), Some("Theirs."));
    assert_eq!(
        field(&on_discogs, 4).as_deref(),
        Some("CD: Standard Jewel Case")
    );

    // In step again.
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["conflicts"], 0, "{import}");
    assert_eq!(import["copies_updated"], 0, "{import}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_push_leaves_what_only_discogs_changed(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let id = imported(&mut kim, kims).await[0].1;
    pull(&mut kim, kims).await;

    // Discogs' notes change, and before any pull, a save here changes the
    // Sleeve Type: the push sends that, and takes Discogs' notes.
    edit_item(&fake, 101, |item| set_field(item, 3, "Theirs."));
    let before = copy(&mut kim, id).await;
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            edited(&before, json!({"sleeve_type": "CD: Book"})),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    let after = pushed(&mut kim, id).await;
    assert_eq!(after["discogs_pushes"][0]["state"], "done");
    assert_eq!(after["notes"], "Theirs.");
    let on_discogs = item_of(&fake, 101).unwrap();
    assert_eq!(field(&on_discogs, 3).as_deref(), Some("Theirs."));
    assert_eq!(field(&on_discogs, 4).as_deref(), Some("CD: Book"));
    assert!(conflicts(&mut kim, kims).await.is_empty());
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 0, "{import}");
    assert_eq!(import["conflicts"], 0, "{import}");
}

/// Accepting a suggestion records the Copy and its item as in step, so a
/// change on either side before the first pull is a push, a pull or a
/// conflict, never written over (#999).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_accepted_from_discogs_is_in_step_with_its_item(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let id = imported(&mut kim, kims).await[0].1;

    // Before any pull, Discogs changes the notes and the Media Condition...
    edit_item(&fake, 101, |item| {
        set_field(item, 3, "Theirs.");
        set_field(item, 1, "Near Mint (NM or M-)");
    });
    // ...and a save here changes the media condition and the Sleeve Type.
    let before = copy(&mut kim, id).await;
    let discs: Vec<_> = before["discs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|disc| json!({"medium_id": disc["medium_id"], "media_condition": "G"}))
        .collect();
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            edited(&before, json!({"discs": discs, "sleeve_type": "CD: Book"})),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    let after = pushed(&mut kim, id).await;
    // The push sends what only Discurator changed, takes what only Discogs
    // changed, and leaves what both changed for the User.
    assert_eq!(after["notes"], "Theirs.", "{after}");
    assert_eq!(after["media_condition"], "G");
    let on_discogs = item_of(&fake, 101).unwrap();
    assert_eq!(field(&on_discogs, 4).as_deref(), Some("CD: Book"));
    assert_eq!(field(&on_discogs, 3).as_deref(), Some("Theirs."));
    assert_eq!(
        field(&on_discogs, 1).as_deref(),
        Some("Near Mint (NM or M-)")
    );
    let found = conflicts(&mut kim, kims).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0]["field"], "media_condition");
    assert_eq!(found[0]["local"], "G");
    assert_eq!(found[0]["discogs"], "NM");
}

/// A change made only on Discogs after accepting reaches the Copy on the
/// first pull, rather than being a conflict (#999).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_on_discogs_after_accepting_reaches_the_copy(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let id = imported(&mut kim, kims).await[0].1;
    edit_item(&fake, 101, |item| set_field(item, 1, "Mint (M)"));
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 1, "{import}");
    assert_eq!(import["conflicts"], 0, "{import}");
    assert_eq!(copy(&mut kim, id).await["media_condition"], "M");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn values_never_seen_in_step_are_a_conflict(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let id = imported(&mut kim, kims).await[0].1;
    // A Copy accepted before accepting recorded the two in step (#999) has
    // no bases until a pull or a push finds the two agree.
    sqlx::query("DELETE FROM discogs_sync_bases WHERE copy_id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    // Changed on Discogs before Discurator ever saw the two agree.
    edit_item(&fake, 101, |item| set_field(item, 1, "Mint (M)"));
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["conflicts_found"], 1, "{import}");
    let found = conflicts(&mut kim, kims).await;
    assert_eq!(found[0]["field"], "media_condition");
    assert_eq!(found[0]["local"], "VG");
    assert_eq!(found[0]["discogs"], "M");
    assert_eq!(found[0]["synced_at"], Value::Null);
    assert_eq!(copy(&mut kim, id).await["media_condition"], "VG");
    // A second pull finds it again, not anew.
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["conflicts_found"], 0, "{import}");
    assert_eq!(import["conflicts"], 1, "{import}");
    // Made the same here, it ends by itself.
    let before = copy(&mut kim, id).await;
    let discs: Vec<_> = before["discs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|disc| json!({"medium_id": disc["medium_id"], "media_condition": "M"}))
        .collect();
    let saved = kim
        .put(
            &format!("/api/copies/{id}"),
            edited(&before, json!({"discs": discs})),
        )
        .await;
    assert_status(&saved, StatusCode::OK);
    pushed(&mut kim, id).await;
    assert!(conflicts(&mut kim, kims).await.is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_item_gone_from_discogs_is_a_conflict(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![
            item(101, THE_WALL, 1, "Very Good (VG)", "Old notes."),
            item(102, RAGE, 1, "Very Good (VG)", "Old notes."),
        ],
    );
    let copies = imported(&mut kim, kims).await;
    let (wall, rage) = (copies[0].1, copies[1].1);
    pull(&mut kim, kims).await;

    // Both gone, and another added.
    fake.set_collection(USERNAME, vec![item(103, RAGE, 1, "Very Good (VG)", "")]);
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["conflicts_found"], 2, "{import}");
    let found = conflicts(&mut kim, kims).await;
    assert!(found.iter().all(|c| c["field"] == "item"), "{found:?}");
    let of = |copy: i64| found.iter().find(|c| c["copy_id"] == copy).unwrap()["id"].clone();
    // Nothing is deleted or added meanwhile.
    copy(&mut kim, wall).await;
    assert!(fake.writes().is_empty());

    // The Wall goes back to Discogs; Rage #2 goes.
    let resolved = resolve(
        &mut kim,
        kims,
        json!([
            {"conflict_id": of(wall), "keep": "discurator"},
            {"conflict_id": of(rage), "keep": "discogs"},
        ]),
    )
    .await;
    assert_eq!(
        resolved["resolved"].as_array().unwrap().len(),
        2,
        "{resolved}"
    );
    let missing = kim.get(&format!("/api/copies/{rage}")).await;
    assert_status(&missing, StatusCode::NOT_FOUND);
    let wall_now = pushed(&mut kim, wall).await;
    let instance = wall_now["discogs_instance_id"].as_i64().unwrap();
    assert_ne!(instance, 101);
    assert!(item_of(&fake, instance).is_some());
    assert!(conflicts(&mut kim, kims).await.is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn imported_collections_are_pulled_on_a_schedule(pool: PgPool) {
    let (fake, state, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    let other = linked_collection_of_other(&mut kim).await;
    // Pulling needs the first import.
    let refused = kim
        .post(&format!("/api/collections/{kims}/discogs/pull"), None)
        .await;
    assert_status(&refused, StatusCode::CONFLICT);

    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    imported(&mut kim, kims).await;
    let first = finished(&mut kim, kims).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(101, THE_WALL, 1, "Very Good (VG)", "Old notes."),
            item(102, RAGE, 1, "Good (G)", "New here."),
        ],
    );
    // Not due yet.
    sync::pull_due(&state, Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        finished(&mut kim, kims).await["started_at"],
        first["started_at"]
    );
    // Due: the new item is suggested. The Collection never imported isn't
    // pulled.
    sync::pull_due(&state, Duration::ZERO).await.unwrap();
    let import = finished(&mut kim, kims).await;
    assert_eq!(import["state"], "finished", "{import}");
    assert_eq!(import["items_suggested"], 1, "{import}");
    assert_eq!(import["suggestions"]["pending"], 1, "{import}");
    let untouched = finished(&mut kim, other).await;
    assert_eq!(untouched["state"], "not_started");
}

/// A Collection linked to the other account, never imported.
async fn linked_collection_of_other(browser: &mut Browser) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": "Other"})))
        .await;
    assert_status(&response, StatusCode::CREATED);
    let id = response.body["id"].as_i64().unwrap();
    let linked = browser
        .put(
            &format!("/api/collections/{id}/discogs"),
            json!({"token": support::fake_discogs::OTHER_TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
    id
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_missing_disc_is_neither_pushed_nor_pulled(pool: PgPool) {
    let (fake, _, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs").await;
    fake.set_collection(
        USERNAME,
        vec![item(101, THE_WALL, 1, "Very Good (VG)", "Old notes.")],
    );
    let copies = imported(&mut kim, kims).await;
    let id = copies[0].1;
    pull(&mut kim, kims).await;

    // Disc 2 is lost and Disc 1 is Near Mint: Discogs is sent Disc 1's.
    let before = copy(&mut kim, id).await;
    let discs = before["discs"].as_array().unwrap().clone();
    assert_eq!(discs.len(), 2);
    let mut body = edited(&before, json!({}));
    body["discs"] = json!([
        {"medium_id": discs[0]["medium_id"], "media_condition": "NM"},
        {"medium_id": discs[1]["medium_id"], "missing": true},
    ]);
    let saved = kim.put(&format!("/api/copies/{id}"), body).await;
    assert_status(&saved, StatusCode::OK);
    assert_eq!(saved.body["media_condition"], "NM");
    pushed(&mut kim, id).await;
    let item = item_of(&fake, 101).unwrap();
    assert_eq!(field(&item, 1).as_deref(), Some("Near Mint (NM or M-)"));

    // A Media Condition from Discogs grades the Disc it has, and leaves the
    // missing one as it is.
    edit_item(&fake, 101, |item| set_field(item, 1, "Very Good (VG)"));
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 1, "{import}");
    let after = copy(&mut kim, id).await;
    assert_eq!(after["media_condition"], "VG", "{after}");
    assert_eq!(after["discs"][0]["media_condition"], "VG");
    assert_eq!(after["discs"][1]["media_condition"], Value::Null);
    assert_eq!(after["discs"][1]["missing"], true);
    // And the two are in step again.
    let import = pull(&mut kim, kims).await;
    assert_eq!(import["copies_updated"], 0, "{import}");
}
