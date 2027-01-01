//! Importing a Collection from its Discogs account as suggested Copies
//! (`/api/collections/{id}/discogs/import`), and accepting, changing and
//! dismissing them (`/api/collections/{id}/suggested-copies`), against a
//! fake Discogs. The collections are invented; the releases are the
//! recorded fixtures (`tests/fixtures/discogs/`).

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use discurator_server::{
    auth::{self, Identity, session},
    discogs::import,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream, Response,
    fake_discogs::{FakeDiscogs, OTHER_TOKEN, OTHER_USERNAME, TOKEN, USERNAME},
};

/// The Wall = ザ・ウォール (JP 2000), two CDs.
const THE_WALL: i64 = 7789130;
/// Rage #2, one CD.
const RAGE: i64 = 1516285;
/// No such release: the fake answers 404.
const MISSING: i64 = 999_999_999;

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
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
    let fake = FakeDiscogs::start().await;
    let app = support::app_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    (fake, app)
}

/// A Collection called `name`, linked with `token`.
async fn linked_collection(browser: &mut Browser, name: &str, token: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    let id = response.body["id"].as_i64().unwrap();
    let linked = browser
        .put(
            &format!("/api/collections/{id}/discogs"),
            json!({"token": token}),
        )
        .await;
    assert_ok(&linked);
    id
}

async fn location(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/locations", Some(json!({"name": name})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

/// A collection item as Discogs lists one, with invented values.
fn item(instance_id: i64, release: i64, title: &str, notes: Value) -> Value {
    json!({
        "id": release,
        "instance_id": instance_id,
        "folder_id": 1,
        "rating": 0,
        "date_added": "2021-03-04T05:06:07-08:00",
        "basic_information": {
            "id": release,
            "title": title,
            "year": 2000,
            "thumb": "https://i.discogs.example/thumb.jpeg",
            "artists": [{"name": "Example Artist (2)", "anv": "", "join": "", "id": 1}],
            "labels": [{"name": "Example Label", "catno": "EX-1", "id": 2}],
            "formats": [{"name": "CD", "qty": "2", "descriptions": ["Album"]}],
        },
        "notes": notes,
    })
}

/// `example-user`'s fields: Media Condition 1 with grades, Sleeve
/// Condition 2 with the account's own options, Notes 3, Sleeve Type 4.
fn graded(media: &str, sleeve: &str, sleeve_type: &str, notes: &str) -> Value {
    json!([
        {"field_id": 1, "value": media},
        {"field_id": 2, "value": sleeve},
        {"field_id": 4, "value": sleeve_type},
        {"field_id": 3, "value": notes},
    ])
}

async fn start(browser: &mut Browser, collection: i64, body: Option<Value>) -> Response {
    browser
        .post(
            &format!("/api/collections/{collection}/discogs/import"),
            body,
        )
        .await
}

/// The import once it has stopped running.
async fn finished(browser: &mut Browser, collection: i64) -> Value {
    for _ in 0..500 {
        let import = browser
            .get(&format!("/api/collections/{collection}/discogs/import"))
            .await;
        assert_ok(&import);
        if import.body["state"] != "running" {
            return import.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the import is still running");
}

async fn import_all(browser: &mut Browser, collection: i64) -> Value {
    let started = start(browser, collection, None).await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    finished(browser, collection).await
}

async fn suggestions(browser: &mut Browser, collection: i64, query: &str) -> Value {
    let list = browser
        .get(&format!(
            "/api/collections/{collection}/suggested-copies{query}"
        ))
        .await;
    assert_ok(&list);
    list.body
}

/// The suggestions, by their Discogs instance id.
fn by_instance(list: &Value, instance_id: i64) -> &Value {
    list["suggested_copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|suggestion| suggestion["discogs_instance_id"] == instance_id)
        .unwrap_or_else(|| panic!("no suggestion of item {instance_id} in {list}"))
}

/// Start accepting suggested Copies and wait for the run to stop. A start
/// that is refused is answered as it is; otherwise the answer is `200` with
/// the run (`run`) and its results, split into `accepted` and `skipped`.
async fn accept(browser: &mut Browser, collection: i64, body: Value) -> Response {
    let since = support::newest_change_set(browser).await;
    let started = browser
        .post(
            &format!("/api/collections/{collection}/suggested-copies/accept"),
            Some(body),
        )
        .await;
    if started.status != StatusCode::ACCEPTED {
        return started;
    }
    let run = accepted(browser, collection).await;
    let results = browser
        .get(&format!(
            "/api/collections/{collection}/suggested-copies/accept/results?limit=500"
        ))
        .await;
    assert_ok(&results);
    let results = results.body["results"].as_array().unwrap();
    let with = |outcome: &str| -> Vec<Value> {
        results
            .iter()
            .filter(|result| result["outcome"] == outcome)
            .cloned()
            .collect()
    };
    // A run is one Change set in the history (#540), as runs of other
    // Collections going on at once are.
    let sets = support::change_sets_since(browser, since).await;
    if !with("accepted").is_empty() {
        assert!(!sets.is_empty());
    }
    for set in &sets {
        assert_eq!(set["run"], "suggested_copies", "{set}");
    }
    Response {
        status: StatusCode::OK,
        headers: started.headers,
        body: json!({"run": run, "accepted": with("accepted"), "skipped": with("skipped")}),
    }
}

/// The Collection's accepting of suggested Copies once it has stopped.
async fn accepted(browser: &mut Browser, collection: i64) -> Value {
    for _ in 0..500 {
        let run = browser
            .get(&format!(
                "/api/collections/{collection}/suggested-copies/accept"
            ))
            .await;
        assert_ok(&run);
        if run.body["state"] != "running" {
            return run.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("accepting is still running");
}

/// The paths `token` asked Discogs for.
fn paths(fake: &FakeDiscogs, token: &str) -> Vec<String> {
    fake.requests_with(token)
        .into_iter()
        .map(|request| request.path)
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_item_becomes_a_suggested_copy(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf").await;
    fake.set_collection(
        USERNAME,
        vec![
            item(
                101,
                THE_WALL,
                "The Wall",
                graded(
                    "Very Good Plus (VG+)",
                    "Needs Cleaning",
                    "CD: Double Jewel Case",
                    "Obi kept.",
                ),
            ),
            // A second copy of the same release.
            item(
                102,
                THE_WALL,
                "The Wall",
                json!([{"field_id": 1, "value": "Near Mint (NM or M-)"}]),
            ),
            item(103, RAGE, "Rage #2", json!([])),
            item(104, MISSING, "Gone From Discogs", json!([])),
        ],
    );
    fake.clear_requests();

    let started = start(&mut kim, kims, Some(json!({"location_id": shelf}))).await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    assert_eq!(started.body["state"], "running");
    let done = finished(&mut kim, kims).await;
    assert_eq!(done["state"], "finished", "{done}");
    assert_eq!(done["items_total"], 4);
    assert_eq!(done["items_listed"], 4);
    assert_eq!(done["releases_total"], 3);
    assert_eq!(done["releases_fetched"], 3);
    assert_eq!(
        done["suggestions"],
        json!({
            "pending": 4, "matched": 0, "matched_copy": 0, "new_release": 3, "waiting": 0, "failed": 1,
            "needs_review": 2, "dismissed": 0,
        })
    );
    // One page, then each release once, though two items are of one.
    let mut asked = paths(&fake, TOKEN);
    asked.sort();
    assert_eq!(
        asked,
        [
            format!("/releases/{RAGE}"),
            format!("/releases/{THE_WALL}"),
            format!("/releases/{MISSING}"),
            format!("/users/{USERNAME}/collection/folders/0/releases"),
        ]
    );

    let list = suggestions(&mut kim, kims, "").await;
    assert_eq!(list["total"], 4);
    let first = by_instance(&list, 101);
    assert_eq!(first["status"], "new_release");
    assert_eq!(first["release"], Value::Null);
    assert_eq!(first["media_condition"], "VG+");
    // The account's own Sleeve Condition options name no grade.
    assert_eq!(first["sleeve_condition"], Value::Null);
    assert_eq!(first["sleeve_type"], "CD: Double Jewel Case");
    assert_eq!(first["notes"], "Obi kept.");
    assert_eq!(first["discogs_folder_id"], 1);
    assert_eq!(first["discogs_folder_name"], "Uncategorized");
    assert_eq!(first["location_id"], shelf);
    assert_eq!(first["needs_review"], true);
    assert_eq!(
        first["problems"],
        json!([{
            "field": "Sleeve Condition",
            "value": "Needs Cleaning",
            "message": "names no grade on the Discogs scale, so the sleeve is left not graded: \
                        map the option to a grade for the Collection's Discogs account, then run \
                        the import again",
        }])
    );
    assert_eq!(first["discogs_release"]["title"], "The Wall");
    assert_eq!(first["discogs_release"]["artist"], "Example Artist");
    assert_eq!(first["date_added"], "2021-03-04T13:06:07Z");
    let second = by_instance(&list, 102);
    assert_eq!(second["media_condition"], "NM");
    assert_eq!(second["needs_review"], false);
    let missing = by_instance(&list, 104);
    assert_eq!(missing["status"], "failed");
    assert_eq!(missing["release_error"], "Discogs has no such release");
    assert_eq!(missing["needs_review"], true);

    let review = suggestions(&mut kim, kims, "?needs_review=true").await;
    assert_eq!(review["total"], 2);
    let failed = suggestions(&mut kim, kims, "?status=failed").await;
    assert_eq!(failed["total"], 1);

    // Accept every one: the two copies share one new Release.
    let accepted = accept(&mut kim, kims, json!({"suggestions": "all"})).await;
    assert_ok(&accepted);
    let done: Vec<(i64, bool)> = accepted.body["accepted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| {
            (
                a["release_id"].as_i64().unwrap(),
                a["release_created"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(done.len(), 3, "{:?}", accepted.body);
    assert_eq!(
        done.iter().filter(|(_, created)| *created).count(),
        2,
        "one Release each for The Wall and Rage #2"
    );
    let skipped = accepted.body["skipped"].as_array().unwrap();
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0]["suggested_copy_id"], missing["id"]);
    assert!(
        skipped[0]["reason"]
            .as_str()
            .unwrap()
            .contains("couldn't be fetched")
    );

    let the_wall = kim.get("/api/releases?has_discogs=true&q=wall").await;
    assert_eq!(the_wall.body["total"], 1, "{:?}", the_wall.body);
    let release = the_wall.body["releases"][0]["id"].as_i64().unwrap();
    let copies = kim.get(&format!("/api/releases/{release}/copies")).await;
    assert_ok(&copies);
    let copies = copies.body.as_array().unwrap();
    assert_eq!(copies.len(), 2);
    let copy = copies
        .iter()
        .find(|copy| copy["discogs_instance_id"] == 101)
        .unwrap();
    assert_eq!(copy["collection_id"], kims);
    assert_eq!(copy["location_id"], shelf);
    assert_eq!(copy["sleeve_condition"], Value::Null);
    assert_eq!(copy["sleeve_type"], "CD: Double Jewel Case");
    assert_eq!(copy["notes"], "Obi kept.");
    assert_eq!(copy["discogs_folder_id"], 1);
    // Discogs grades the item's media as a whole: both Discs have it.
    assert_eq!(copy["media_condition"], "VG+");
    let discs = copy["discs"].as_array().unwrap();
    assert_eq!(discs.len(), 2);
    assert!(discs.iter().all(|disc| disc["media_condition"] == "VG+"));

    // Only the one that failed is left.
    let left = suggestions(&mut kim, kims, "").await;
    assert_eq!(left["total"], 1);
    let import = finished(&mut kim, kims).await;
    assert_eq!(import["suggestions"]["pending"], 1);
}

/// The issue's done-when: an item of a release another Collection has a
/// Copy of becomes a Copy of the same Release.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_another_collection_has_is_shared(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    fake.set_collection(USERNAME, vec![item(201, THE_WALL, "The Wall", json!([]))]);
    fake.set_collection(
        OTHER_USERNAME,
        vec![
            item(
                301,
                THE_WALL,
                "The Wall",
                // Discogs' default fields: Sleeve Condition grades.
                json!([
                    {"field_id": 1, "value": "Good Plus (G+)"},
                    {"field_id": 2, "value": "Generic"},
                ]),
            ),
            item(302, RAGE, "Rage #2", json!([])),
        ],
    );

    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");
    let accepted = accept(&mut kim, kims, json!({"suggestions": "all"})).await;
    assert_ok(&accepted);
    let release = accepted.body["accepted"][0]["release_id"].as_i64().unwrap();
    assert_eq!(accepted.body["accepted"][0]["release_created"], true);

    fake.clear_requests();
    let done = import_all(&mut sam, sams).await;
    assert_eq!(done["state"], "finished");
    // Only the release no Release is linked to is fetched.
    assert_eq!(done["releases_total"], 1);
    let asked = paths(&fake, OTHER_TOKEN);
    assert!(asked.contains(&format!("/releases/{RAGE}")), "{asked:?}");
    assert!(
        !asked.contains(&format!("/releases/{THE_WALL}")),
        "{asked:?}"
    );

    let list = suggestions(&mut sam, sams, "?status=matched").await;
    assert_eq!(list["total"], 1);
    let matched = by_instance(&list, 301);
    assert_eq!(matched["release"]["id"], release);
    assert_eq!(matched["sleeve_condition"], "Generic");
    assert_eq!(matched["media_condition"], "G+");

    let accepted = accept(
        &mut sam,
        sams,
        json!({"suggestions": [matched["id"].as_i64().unwrap()]}),
    )
    .await;
    assert_ok(&accepted);
    assert_eq!(accepted.body["accepted"][0]["release_id"], release);
    assert_eq!(accepted.body["accepted"][0]["release_created"], false);

    let copies = kim.get(&format!("/api/releases/{release}/copies")).await;
    let collections: Vec<&Value> = copies
        .body
        .as_array()
        .unwrap()
        .iter()
        .map(|copy| &copy["collection_id"])
        .collect();
    assert_eq!(collections, [&json!(kims), &json!(sams)]);
    let releases: i64 = sqlx::query_scalar("SELECT count(*) FROM releases")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(releases, 1, "Rage #2 isn't accepted yet");
}

/// Two Collections accepting Copies of a release no Release is linked to,
/// at once: one creates the Release, and the other's Copy is of it too.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn accepting_at_once_creates_one_release(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let mut sam = sign_in(&pool, &app, "Sam").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let sams = linked_collection(&mut sam, "Sam's CDs", OTHER_TOKEN).await;
    fake.set_collection(USERNAME, vec![item(901, THE_WALL, "The Wall", json!([]))]);
    fake.set_collection(
        OTHER_USERNAME,
        vec![item(902, THE_WALL, "The Wall", json!([]))],
    );
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");
    assert_eq!(import_all(&mut sam, sams).await["state"], "finished");

    let (kims_accept, sams_accept) = tokio::join!(
        accept(&mut kim, kims, json!({"suggestions": "all"})),
        accept(&mut sam, sams, json!({"suggestions": "all"})),
    );
    assert_ok(&kims_accept);
    assert_ok(&sams_accept);
    let release = |response: &Response| response.body["accepted"][0]["release_id"].clone();
    assert_eq!(release(&kims_accept), release(&sams_accept));
    let created = [&kims_accept, &sams_accept]
        .iter()
        .filter(|response| response.body["accepted"][0]["release_created"] == true)
        .count();
    assert_eq!(created, 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn mapping_options_fills_in_what_was_left_empty(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(
                501,
                THE_WALL,
                "The Wall",
                graded("Mint (M)", "Needs Cleaning", "CD: Digipak", ""),
            ),
            item(
                502,
                RAGE,
                "Rage #2",
                graded("Good (G)", "Damaged", "CD: Digipak", ""),
            ),
            item(
                503,
                RAGE,
                "Rage #2",
                graded("Good (G)", "Missing", "CD: Digipak", ""),
            ),
        ],
    );

    // Without a mapping, nothing is guessed.
    let done = import_all(&mut kim, kims).await;
    assert_eq!(done["suggestions"]["needs_review"], 3);
    let list = suggestions(&mut kim, kims, "").await;
    for instance in [501, 502, 503] {
        let suggestion = by_instance(&list, instance);
        assert_eq!(suggestion["sleeve_condition"], Value::Null);
        assert_eq!(suggestion["problems"][0]["field"], "Sleeve Condition");
    }
    let dismiss = kim
        .patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": [by_instance(&list, 503)["id"]], "dismissed": true}),
        )
        .await;
    assert_ok(&dismiss);

    // Mapped, the next run fills them in, dismissed or not; an option left
    // unmapped stays a problem.
    let mapped = kim
        .put(
            &format!("/api/collections/{kims}/discogs/condition-mapping"),
            json!({"options": [
                {"field_id": 2, "value": "Needs Cleaning", "grade": "VG"},
                {"field_id": 2, "value": "Damaged", "grade": "G"},
            ]}),
        )
        .await;
    assert_ok(&mapped);
    let done = import_all(&mut kim, kims).await;
    assert_eq!(done["state"], "finished", "{done}");
    assert_eq!(done["suggestions"]["needs_review"], 0);
    let list = suggestions(&mut kim, kims, "?dismissed=false").await;
    let wall = by_instance(&list, 501);
    assert_eq!(
        (&wall["media_condition"], &wall["sleeve_condition"]),
        (&json!("M"), &json!("VG"))
    );
    assert_eq!(wall["problems"], json!([]));
    assert_eq!(wall["needs_review"], false);
    assert_eq!(by_instance(&list, 502)["sleeve_condition"], "G");
    let dismissed = suggestions(&mut kim, kims, "?dismissed=true").await;
    let missing = by_instance(&dismissed, 503);
    assert_eq!(missing["sleeve_condition"], Value::Null);
    assert_eq!(missing["problems"][0]["value"], "Missing");

    // Accepted, the Copy has them.
    let accepted = accept(&mut kim, kims, json!({"suggestions": [wall["id"]]})).await;
    assert_ok(&accepted);
    let copy_id = accepted.body["accepted"][0]["copy_id"].as_i64().unwrap();
    let copy = kim.get(&format!("/api/copies/{copy_id}")).await;
    assert_ok(&copy);
    assert_eq!(copy.body["sleeve_condition"], "VG");
    assert_eq!(copy.body["media_condition"], "M");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn running_again_carries_on(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let shelf = location(&mut kim, "Shelf").await;
    let box_a = location(&mut kim, "Box A").await;
    fake.set_collection(
        USERNAME,
        vec![
            item(401, THE_WALL, "The Wall", json!([])),
            item(402, RAGE, "Rage #2", json!([])),
            item(403, RAGE, "Rage #2", json!([])),
            item(404, MISSING, "Gone From Discogs", json!([])),
        ],
    );
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");
    let list = suggestions(&mut kim, kims, "").await;
    let id = |instance: i64| by_instance(&list, instance)["id"].as_i64().unwrap();

    // The whole batch to the shelf, then one to a box; one dismissed.
    let changed = kim
        .patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": "all", "location_id": shelf}),
        )
        .await;
    assert_ok(&changed);
    assert_eq!(changed.body["changed"], 4);
    let changed = kim
        .patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": [id(402)], "location_id": box_a}),
        )
        .await;
    assert_ok(&changed);
    let dismissed = kim
        .patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": [id(403)], "dismissed": true}),
        )
        .await;
    assert_ok(&dismissed);
    let accepted = accept(&mut kim, kims, json!({"suggestions": [id(401)]})).await;
    assert_ok(&accepted);

    // On Discogs, meanwhile: 402 regraded, 404 removed, 405 added.
    fake.set_collection(
        USERNAME,
        vec![
            item(401, THE_WALL, "The Wall", json!([])),
            item(
                402,
                RAGE,
                "Rage #2",
                json!([{"field_id": 1, "value": "Mint (M)"}]),
            ),
            item(403, RAGE, "Rage #2", json!([])),
            item(405, THE_WALL, "The Wall", json!([])),
        ],
    );
    fake.clear_requests();
    let done = import_all(&mut kim, kims).await;
    assert_eq!(done["state"], "finished", "{done}");
    assert_eq!(done["items_listed"], 4);
    // Rage #2 was fetched already, and The Wall is a Release now.
    assert_eq!(done["releases_total"], 0);
    assert_eq!(
        paths(&fake, TOKEN),
        [format!("/users/{USERNAME}/collection/folders/0/releases")]
    );
    assert_eq!(done["suggestions"]["pending"], 2);
    assert_eq!(done["suggestions"]["dismissed"], 1);

    let list = suggestions(&mut kim, kims, "").await;
    let instances: Vec<i64> = list["suggested_copies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["discogs_instance_id"].as_i64().unwrap())
        .collect();
    assert_eq!(instances.len(), 2);
    assert!(instances.contains(&402) && instances.contains(&405));
    let regraded = by_instance(&list, 402);
    assert_eq!(regraded["media_condition"], "M");
    assert_eq!(regraded["location_id"], box_a, "kept through the run");
    let added = by_instance(&list, 405);
    assert_eq!(added["status"], "matched");
    assert_eq!(added["location_id"], Value::Null);
    let dismissed = suggestions(&mut kim, kims, "?dismissed=true").await;
    assert_eq!(dismissed["total"], 1);
    assert_eq!(dismissed["suggested_copies"][0]["discogs_instance_id"], 403);

    // A dismissed one can still be accepted by name.
    let accepted = accept(
        &mut kim,
        kims,
        json!({"suggestions": [dismissed["suggested_copies"][0]["id"]]}),
    )
    .await;
    assert_ok(&accepted);
    assert_eq!(accepted.body["accepted"][0]["release_created"], true);
}

/// A few hundred items are a few pages, and a 429 is waited out.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn hundreds_of_items_import_in_pages(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    let releases = [THE_WALL, RAGE];
    fake.set_collection(
        USERNAME,
        (1..=250)
            .map(|n| {
                item(
                    1000 + n,
                    releases[n as usize % 2],
                    &format!("Item {n}"),
                    json!([]),
                )
            })
            .collect(),
    );
    fake.clear_requests();
    fake.limited_for(1);
    let done = import_all(&mut kim, kims).await;
    assert_eq!(done["state"], "finished", "{done}");
    assert_eq!(done["items_total"], 250);
    assert_eq!(done["items_listed"], 250);
    assert_eq!(done["suggestions"]["new_release"], 250);
    let pages: Vec<String> = fake
        .requests_with(TOKEN)
        .into_iter()
        .filter(|request| request.path.ends_with("/releases") && request.path.starts_with("/users"))
        .map(|request| {
            assert_eq!(request.query["per_page"], "100");
            request.query["page"].clone()
        })
        .collect();
    // The first was limited, and asked again.
    assert_eq!(pages, ["1", "1", "2", "3"]);

    let page = suggestions(&mut kim, kims, "?limit=500").await;
    assert_eq!(page["suggested_copies"].as_array().unwrap().len(), 250);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_import_runs_once_at_a_time(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(USERNAME, vec![item(501, RAGE, "Rage #2", json!([]))]);

    let pause = fake.pause(&format!("/users/{USERNAME}/collection/folders/0/releases"));
    let started = start(&mut kim, kims, None).await;
    assert_eq!(started.status, StatusCode::ACCEPTED);
    pause.reached().await;
    let again = start(&mut kim, kims, None).await;
    assert_error(&again, StatusCode::CONFLICT, "conflict");
    pause.resume();
    assert_eq!(finished(&mut kim, kims).await["state"], "finished");
    // Once it is done, it can run again.
    let again = start(&mut kim, kims, None).await;
    assert_eq!(again.status, StatusCode::ACCEPTED);
    assert_eq!(finished(&mut kim, kims).await["state"], "finished");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_an_import_needs(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let unlinked = kim
        .post("/api/collections", Some(json!({"name": "Unlinked"})))
        .await
        .body["id"]
        .as_i64()
        .unwrap();
    let import = kim
        .get(&format!("/api/collections/{unlinked}/discogs/import"))
        .await;
    assert_ok(&import);
    assert_eq!(import.body["state"], "not_started");
    assert_error(
        &start(&mut kim, unlinked, None).await,
        StatusCode::CONFLICT,
        "conflict",
    );
    assert_error(
        &start(&mut kim, 999_999, None).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    assert_error(
        &start(&mut kim, kims, Some(json!({"location_id": 999_999}))).await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
    assert_error(
        &kim.patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": [12345], "dismissed": true}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
    assert_error(
        &kim.patch(
            &format!("/api/collections/{kims}/suggested-copies"),
            json!({"suggestions": "all"}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
    assert_error(
        &accept(&mut kim, kims, json!({"suggestions": [12345]})).await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
    assert_error(
        &accept(
            &mut kim,
            kims,
            json!({"suggestions": [1], "status": "matched"}),
        )
        .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );

    // Discogs refusing the token stops the run, saying so.
    fake.set_collection(USERNAME, vec![item(601, RAGE, "Rage #2", json!([]))]);
    fake.revoke(TOKEN);
    let done = import_all(&mut kim, kims).await;
    assert_eq!(done["state"], "failed", "{done}");
    assert!(
        done["error"]
            .as_str()
            .unwrap()
            .contains("no longer accepts"),
        "{done}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_another_account_drops_the_suggestions(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(USERNAME, vec![item(701, RAGE, "Rage #2", json!([]))]);
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");

    // The same account again keeps them.
    let relinked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_ok(&relinked);
    assert_eq!(suggestions(&mut kim, kims, "").await["total"], 1);

    let relinked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"token": OTHER_TOKEN}),
        )
        .await;
    assert_ok(&relinked);
    assert_eq!(suggestions(&mut kim, kims, "").await["total"], 0);
    let import = finished(&mut kim, kims).await;
    assert_eq!(import["state"], "not_started");

    let unlinked = kim
        .delete(&format!("/api/collections/{kims}/discogs"))
        .await;
    assert_eq!(
        unlinked.status,
        StatusCode::NO_CONTENT,
        "{:?}",
        unlinked.body
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn imports_the_server_left_running_are_interrupted(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    sqlx::query(
        "INSERT INTO discogs_imports (collection_id, discogs_user_id, state) \
         SELECT collection_id, discogs_user_id, 'running' FROM discogs_accounts",
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(import::interrupt_running(&pool).await.unwrap(), 1);
    let import = finished(&mut kim, kims).await;
    assert_eq!(import["state"], "interrupted");
    assert!(import["error"].as_str().unwrap().contains("run it again"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn progress_is_published(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(USERNAME, vec![item(801, RAGE, "Rage #2", json!([]))]);
    let cookie = format!("{}={}", session::COOKIE, kim.cookies[session::COOKIE]);
    let mut events = EventStream::open(&app, &cookie, None).await;
    events.next().await;
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");
    let mut states = Vec::new();
    loop {
        let (_, data) = events.next_event().await;
        if data["type"] != "discogs_import_changed" {
            continue;
        }
        assert_eq!(data["collection_id"], kims);
        states.push((
            data["state"].as_str().unwrap().to_owned(),
            data["releases_fetched"].as_i64().unwrap(),
        ));
        if data["state"] == "finished" {
            break;
        }
    }
    assert_eq!(states.first().unwrap().0, "running");
    assert_eq!(states.last().unwrap(), &("finished".to_owned(), 1));

    let suggestion = suggestions(&mut kim, kims, "").await["suggested_copies"][0]["id"].clone();
    assert_ok(&accept(&mut kim, kims, json!({"suggestions": [suggestion]})).await);
    let mut seen = Vec::new();
    loop {
        let (_, data) = events.next_event().await;
        let kind = data["type"].as_str().unwrap().to_owned();
        let last = kind == "suggested_copies_changed";
        seen.push(kind);
        if last {
            break;
        }
    }
    assert!(seen.contains(&"release_changed".to_owned()), "{seen:?}");
    assert!(seen.contains(&"copy_changed".to_owned()), "{seen:?}");
}

/// Accepting runs in the background, a batch at a time, publishing its
/// progress, and keeps what became of each suggestion to page through.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn accepting_runs_in_the_background(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    // More than a batch: thirty copies of one release, and one of a release
    // Discogs doesn't have, which is skipped.
    let mut items: Vec<Value> = (0..30)
        .map(|n| item(1001 + n, RAGE, "Rage #2", json!([])))
        .collect();
    items.push(item(1100, MISSING, "Missing", json!([])));
    fake.set_collection(USERNAME, items);
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");

    let run = kim
        .get(&format!("/api/collections/{kims}/suggested-copies/accept"))
        .await;
    assert_ok(&run);
    assert_eq!(run.body["state"], "not_started");
    assert_eq!(run.body["total"], 0);

    let cookie = format!("{}={}", session::COOKIE, kim.cookies[session::COOKIE]);
    let mut events = EventStream::open(&app, &cookie, None).await;
    events.next().await;
    let started = kim
        .post(
            &format!("/api/collections/{kims}/suggested-copies/accept"),
            Some(json!({"suggestions": "all"})),
        )
        .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    assert_eq!(started.body["total"], 31, "{:?}", started.body);
    assert!(started.body["started_at"].is_string());

    let run = accepted(&mut kim, kims).await;
    assert_eq!(run["state"], "finished", "{run}");
    assert_eq!(run["total"], 31);
    assert_eq!(run["accepted"], 30);
    assert_eq!(run["skipped"], 1);
    assert_eq!(run["releases_created"], 1);
    assert!(run["finished_at"].is_string());
    assert_eq!(run["error"], Value::Null);

    // Its progress, batch by batch, and the suggestions after each.
    let mut progress = Vec::new();
    let mut changed = 0;
    loop {
        let (_, data) = events.next_event().await;
        match data["type"].as_str().unwrap() {
            "suggested_copies_changed" => changed += 1,
            "suggested_copies_accept_changed" => {
                assert_eq!(data["collection_id"], kims);
                assert_eq!(data["total"], 31);
                let state = data["state"].as_str().unwrap().to_owned();
                let done = data["accepted"].as_i64().unwrap() + data["skipped"].as_i64().unwrap();
                progress.push((state, done));
                if data["state"] != "running" {
                    break;
                }
            }
            _ => {}
        }
    }
    assert_eq!(progress.first().unwrap(), &("running".to_owned(), 0));
    assert!(
        progress.contains(&("running".to_owned(), 25)),
        "{progress:?}"
    );
    assert_eq!(progress.last().unwrap(), &("finished".to_owned(), 31));
    assert_eq!(changed, 2, "one per batch");

    // The results, in pages, by outcome.
    let page = kim
        .get(&format!(
            "/api/collections/{kims}/suggested-copies/accept/results?limit=10&offset=25"
        ))
        .await;
    assert_ok(&page);
    assert_eq!(page.body["total"], 31);
    assert_eq!(page.body["results"].as_array().unwrap().len(), 6);
    let skipped = kim
        .get(&format!(
            "/api/collections/{kims}/suggested-copies/accept/results?outcome=skipped"
        ))
        .await;
    assert_ok(&skipped);
    assert_eq!(skipped.body["total"], 1);
    let skip = &skipped.body["results"][0];
    assert_eq!(skip["outcome"], "skipped");
    assert_eq!(skip["copy_id"], Value::Null);
    assert!(
        skip["reason"]
            .as_str()
            .unwrap()
            .contains("couldn't be fetched"),
        "{skip}"
    );
    let first = kim
        .get(&format!(
            "/api/collections/{kims}/suggested-copies/accept/results?outcome=accepted&limit=1"
        ))
        .await;
    let first = &first.body["results"][0];
    assert_eq!(first["release_created"], true);
    let copy = kim.get(&format!("/api/copies/{}", first["copy_id"])).await;
    assert_ok(&copy);
    assert_eq!(copy.body["release"]["id"], first["release_id"]);
    for query in ["limit=0", "limit=501", "offset=-1", "outcome=lost"] {
        let refused = kim
            .get(&format!(
                "/api/collections/{kims}/suggested-copies/accept/results?{query}"
            ))
            .await;
        assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{query}");
    }

    // Starting again after a finished run starts afresh.
    let again = accept(&mut kim, kims, json!({"suggestions": "all"})).await;
    assert_ok(&again);
    assert_eq!(again.body["run"]["total"], 1, "{:?}", again.body);
    assert_eq!(again.body["skipped"].as_array().unwrap().len(), 1);
}

/// One run at a time; one the server stopped during is interrupted, and
/// starting it again carries it on, a list still naming those it accepted.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_interrupted_accept_carries_on(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let kims = linked_collection(&mut kim, "Kim's CDs", TOKEN).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(1201, RAGE, "Rage #2", json!([])),
            item(1202, RAGE, "Rage #2", json!([])),
        ],
    );
    assert_eq!(import_all(&mut kim, kims).await["state"], "finished");
    let list = suggestions(&mut kim, kims, "").await;
    let first = by_instance(&list, 1201)["id"].as_i64().unwrap();
    let second = by_instance(&list, 1202)["id"].as_i64().unwrap();

    // A run the server was doing: the first accepted, the second not yet.
    let accepted_one = accept(&mut kim, kims, json!({"suggestions": [first]})).await;
    assert_ok(&accepted_one);
    sqlx::query!(
        "UPDATE suggested_copy_accepts SET state = 'running', finished_at = NULL WHERE collection_id = $1",
        kims,
    )
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query!(
        r#"
        INSERT INTO suggested_copy_accept_items (collection_id, suggested_copy_id, position)
        VALUES ($1, $2, 2)
        "#,
        kims,
        second,
    )
    .execute(&pool)
    .await
    .unwrap();
    assert_error(
        &accept(&mut kim, kims, json!({"suggestions": "all"})).await,
        StatusCode::CONFLICT,
        "conflict",
    );

    assert_eq!(
        discurator_server::suggested_copies::interrupt_running(&pool)
            .await
            .unwrap(),
        1
    );
    let run = accepted(&mut kim, kims).await;
    assert_eq!(run["state"], "interrupted");
    assert!(run["error"].as_str().unwrap().contains("carry on"), "{run}");
    assert_eq!(run["accepted"], 1);
    assert_eq!(run["total"], 2);

    // The same list again: the first is a Copy already, and isn't refused.
    let carried = accept(&mut kim, kims, json!({"suggestions": [first, second]})).await;
    assert_ok(&carried);
    assert_eq!(
        carried.body["run"]["state"], "finished",
        "{:?}",
        carried.body
    );
    assert_eq!(carried.body["run"]["total"], 2);
    assert_eq!(carried.body["run"]["accepted"], 2);
    let ids: Vec<&Value> = carried.body["accepted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|accepted| &accepted["suggested_copy_id"])
        .collect();
    assert_eq!(ids, [&json!(first), &json!(second)]);

    // A finished run isn't carried on: the list names what isn't there.
    assert_error(
        &accept(&mut kim, kims, json!({"suggestions": [first]})).await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );

    // Linking another account drops the run with the suggestions.
    let relinked = kim
        .put(
            &format!("/api/collections/{kims}/discogs"),
            json!({"token": OTHER_TOKEN}),
        )
        .await;
    assert_ok(&relinked);
    let run = accepted(&mut kim, kims).await;
    assert_eq!(run["state"], "not_started", "{run}");
    assert_eq!(run["total"], 0);
}
