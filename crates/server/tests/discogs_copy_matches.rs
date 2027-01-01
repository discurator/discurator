//! Suggested Copies that are Copies already (#371): an item of the Discogs
//! collection that is one of the Collection's Copies without an item is
//! suggested as `matched_copy`, by Discogs release, barcode, catalogue
//! number or (unsure) name, and accepting it links the Copy instead of
//! making a Release and a Copy. Against a fake Discogs; the collections and
//! the Copies are invented, the releases are the recorded fixtures.

use crate::support;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use discurator_server::{
    auth::{self, Identity, session},
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, TOKEN, USERNAME},
};

/// The Wall = ザ・ウォール (JP 2000), barcode 4988006782730.
const THE_WALL: i64 = 7789130;
/// Rage #2, various artists, Rage RAGECD0002.
const RAGE: i64 = 1516285;
/// The Wall • Experience Edition, Pink Floyd.
const EXPERIENCE: i64 = 3511043;
/// No such release: the fake answers 404.
const MISSING: i64 = 999_999_999;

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

async fn setup(pool: &PgPool) -> (FakeDiscogs, Router, Browser) {
    let fake = FakeDiscogs::start().await;
    let app = support::app_with_discogs(pool.clone(), fake.client(), Some(SecretKey::generate()));
    let browser = sign_in(pool, &app, "Kim").await;
    (fake, app, browser)
}

async fn created(response: Response) -> i64 {
    assert_status(&response, StatusCode::CREATED);
    response.body["id"].as_i64().unwrap()
}

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    created(
        browser
            .post("/api/collections", Some(json!({"name": name})))
            .await,
    )
    .await
}

/// Link the Collection `id` to `example-user`. Copies are added before,
/// so adding them pushes nothing.
async fn link(browser: &mut Browser, id: i64) {
    let linked = browser
        .put(
            &format!("/api/collections/{id}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
}

async fn artist(browser: &mut Browser, name: &str) -> i64 {
    created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": name}, "sort_name": name})),
            )
            .await,
    )
    .await
}

/// A Release written by hand, titled and credited as the User writes them.
async fn release(browser: &mut Browser, title: &str, artist: i64, extra: Value) -> i64 {
    let mut body = json!({
        "title": {"original": title},
        "artist_credit": {"entries": [{"artist_id": artist}]},
        "media": [{"position": 1, "tracks": []}],
    });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    created(browser.post("/api/releases", Some(body)).await).await
}

async fn copy(browser: &mut Browser, collection: i64, release: i64, extra: Value) -> i64 {
    let mut body = json!({"collection_id": collection, "release_id": release});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    created(browser.post("/api/copies", Some(body)).await).await
}

/// A collection item as Discogs lists one.
fn item(instance_id: i64, release: i64, title: &str, artist: &str, label: (&str, &str)) -> Value {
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
            "artists": [{"name": artist, "anv": "", "join": "", "id": 1}],
            "labels": [{"name": label.0, "catno": label.1, "id": 2}],
            "formats": [{"name": "CD", "qty": "1", "descriptions": ["Album"]}],
        },
        "notes": [],
    })
}

async fn import_all(browser: &mut Browser, collection: i64) -> Value {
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
        assert_status(&import, StatusCode::OK);
        if import.body["state"] != "running" {
            assert_eq!(import.body["state"], "finished", "{}", import.body);
            return import.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the import is still running");
}

async fn suggestions(browser: &mut Browser, collection: i64, query: &str) -> Value {
    let list = browser
        .get(&format!(
            "/api/collections/{collection}/suggested-copies{query}"
        ))
        .await;
    assert_status(&list, StatusCode::OK);
    list.body
}

fn by_instance(list: &Value, instance_id: i64) -> Value {
    list["suggested_copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|suggestion| suggestion["discogs_instance_id"] == instance_id)
        .cloned()
        .unwrap_or_else(|| panic!("no suggestion of item {instance_id} in {list}"))
}

/// The ids and evidence of a suggestion's candidates.
fn candidates(suggestion: &Value) -> Vec<(i64, Value)> {
    suggestion["copy_candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| {
            (
                candidate["copy"]["id"].as_i64().unwrap(),
                candidate["evidence"].clone(),
            )
        })
        .collect()
}

/// Accept, wait for the run, and answer the run and its results.
async fn accept(browser: &mut Browser, collection: i64, body: Value) -> (Value, Vec<Value>) {
    let started = browser
        .post(
            &format!("/api/collections/{collection}/suggested-copies/accept"),
            Some(body),
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    for _ in 0..500 {
        let run = browser
            .get(&format!(
                "/api/collections/{collection}/suggested-copies/accept"
            ))
            .await;
        assert_status(&run, StatusCode::OK);
        if run.body["state"] != "running" {
            let results = browser
                .get(&format!(
                    "/api/collections/{collection}/suggested-copies/accept/results?limit=500"
                ))
                .await;
            assert_status(&results, StatusCode::OK);
            return (
                run.body,
                results.body["results"].as_array().unwrap().clone(),
            );
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("accepting is still running");
}

async fn get_copy(browser: &mut Browser, id: i64) -> Value {
    let response = browser.get(&format!("/api/copies/{id}")).await;
    assert_status(&response, StatusCode::OK);
    response.body
}

async fn count(pool: &PgPool, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
}

async fn copies_in(pool: &PgPool, collection: i64) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM copies WHERE collection_id = $1")
        .bind(collection)
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_without_items_are_matched_and_linked_not_duplicated(pool: PgPool) {
    let (fake, _app, mut kim) = setup(&pool).await;
    let cds = collection(&mut kim, "Kim's CDs").await;
    let floyd = artist(&mut kim, "Pink Floyd").await;
    let various = artist(&mut kim, "Various Artists").await;
    let floyd_accented = artist(&mut kim, "Pínk Flöyd").await;
    // The barcode, written with spaces; the title the User's own.
    let by_barcode = release(
        &mut kim,
        "Wall, The",
        floyd,
        json!({"barcode": "4 988006 782730"}),
    )
    .await;
    // The catalogue number, written otherwise, and the label shorter, as
    // the Release's second Label (#863).
    let by_catno = release(
        &mut kim,
        "Rage #2",
        various,
        json!({"labels": [
            {"label": "Rage", "catalogue_number": "RAGE-CD-0001"},
            {"label": "Rage", "catalogue_number": "RAGE-CD-0002"},
        ]}),
    )
    .await;
    // Only the name, in another case, punctuation and accents.
    let by_name = release(
        &mut kim,
        "the wall – experience édition",
        floyd_accented,
        json!({}),
    )
    .await;
    let wall = copy(&mut kim, cds, by_barcode, json!({"notes": "Mine."})).await;
    let rage = copy(&mut kim, cds, by_catno, json!({})).await;
    let experience = copy(&mut kim, cds, by_name, json!({})).await;
    link(&mut kim, cds).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(
                101,
                THE_WALL,
                "The Wall",
                "Pink Floyd",
                ("EMI", "TOCP-65562•63"),
            ),
            item(102, RAGE, "Rage #2", "Various", ("Rage (3)", "RAGECD0002")),
            item(
                103,
                EXPERIENCE,
                "The Wall • Experience Edition",
                "Pink Floyd",
                ("EMI", "TOCP-71173~75"),
            ),
            item(104, MISSING, "Gone", "Nobody", ("None", "")),
        ],
    );

    let done = import_all(&mut kim, cds).await;
    assert_eq!(
        done["suggestions"],
        json!({
            "pending": 4, "matched": 0, "matched_copy": 2, "new_release": 1, "waiting": 0,
            "failed": 1, "needs_review": 2, "dismissed": 0,
        }),
        "{done}"
    );
    let list = suggestions(&mut kim, cds, "").await;
    let barcode = by_instance(&list, 101);
    assert_eq!(barcode["status"], "matched_copy");
    assert_eq!(barcode["copy_id"], wall);
    assert_eq!(barcode["copy_choice"], "auto");
    assert_eq!(barcode["needs_review"], false);
    assert_eq!(candidates(&barcode), [(wall, json!(["barcode"]))]);
    // The Copy as the User wrote it, to say which it is.
    assert_eq!(
        barcode["copy_candidates"][0]["copy"]["release"]["title"]["original"],
        "Wall, The"
    );
    let catno = by_instance(&list, 102);
    assert_eq!(catno["status"], "matched_copy");
    assert_eq!(catno["copy_id"], rage);
    assert_eq!(
        candidates(&catno),
        [(rage, json!(["catalogue_number", "name"]))]
    );
    let name = by_instance(&list, 103);
    assert_eq!(name["status"], "new_release");
    assert_eq!(name["copy_id"], Value::Null);
    assert_eq!(name["needs_review"], true);
    assert_eq!(candidates(&name), [(experience, json!(["name"]))]);
    let missing = by_instance(&list, 104);
    assert_eq!(missing["copy_candidates"], json!([]));
    let matched = suggestions(&mut kim, cds, "?status=matched_copy").await;
    assert_eq!(matched["total"], 2);

    // Accepting every sure one links them: no Release or Copy is made.
    let releases_before = count(&pool, "SELECT count(*) FROM releases").await;
    let (run, results) = accept(
        &mut kim,
        cds,
        json!({"suggestions": "all", "needs_review": false}),
    )
    .await;
    assert_eq!(run["state"], "finished", "{run}");
    assert_eq!(run["accepted"], 2, "{results:?}");
    assert_eq!(run["copies_linked"], 2);
    assert_eq!(run["releases_created"], 0);
    assert!(results.iter().all(|result| result["copy_linked"] == true));
    assert_eq!(
        count(&pool, "SELECT count(*) FROM releases").await,
        releases_before
    );
    assert_eq!(count(&pool, "SELECT count(*) FROM copies").await, 3);
    let linked = get_copy(&mut kim, wall).await;
    assert_eq!(linked["discogs_instance_id"], 101);
    assert_eq!(linked["notes"], "Mine.");
    assert_eq!(linked["release"]["title"]["original"], "Wall, The");
    assert_eq!(linked["release"]["discogs_id"], THE_WALL);
    let linked = get_copy(&mut kim, rage).await;
    assert_eq!(linked["discogs_instance_id"], 102);
    // The item has no notes and the Copy has: a conflict, not an overwrite.
    let conflicts = kim
        .get(&format!("/api/collections/{cds}/discogs/conflicts"))
        .await;
    assert_status(&conflicts, StatusCode::OK);
    let fields: Vec<(i64, String)> = conflicts.body["conflicts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["copy_id"].as_i64().unwrap(),
                c["field"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert!(fields.contains(&(wall, "notes".to_owned())), "{fields:?}");

    // The name-only match is skipped until a person picks.
    let (run, results) = accept(&mut kim, cds, json!({"suggestions": [name["id"]]})).await;
    assert_eq!(run["skipped"], 1);
    assert_eq!(
        results[0]["reason"],
        "it may be one of the Collection's Copies: pick the Copy it is, or New Copy"
    );
    let picked = kim
        .patch(
            &format!("/api/collections/{cds}/suggested-copies"),
            json!({"suggestions": [name["id"]], "copy_id": experience}),
        )
        .await;
    assert_status(&picked, StatusCode::OK);
    let list = suggestions(&mut kim, cds, "").await;
    let name = by_instance(&list, 103);
    assert_eq!(name["status"], "matched_copy");
    assert_eq!(name["copy_choice"], "copy");
    assert_eq!(name["copy_id"], experience);
    let (run, _) = accept(&mut kim, cds, json!({"suggestions": [name["id"]]})).await;
    assert_eq!(run["copies_linked"], 1, "{run}");
    let linked = get_copy(&mut kim, experience).await;
    assert_eq!(linked["discogs_instance_id"], 103);
    assert_eq!(
        linked["release"]["title"]["original"],
        "the wall – experience édition"
    );
    assert_eq!(linked["release"]["discogs_id"], EXPERIENCE);
    assert_eq!(count(&pool, "SELECT count(*) FROM copies").await, 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_linked_to_the_item_matches_its_copy(pool: PgPool) {
    let (fake, _app, mut kim) = setup(&pool).await;
    let cds = collection(&mut kim, "Kim's CDs").await;
    let floyd = artist(&mut kim, "Pink Floyd").await;
    // Its title and credit aren't the item's: the link is what counts.
    let wall = release(
        &mut kim,
        "Another Title",
        floyd,
        json!({"discogs_id": THE_WALL}),
    )
    .await;
    let first = copy(&mut kim, cds, wall, json!({})).await;
    link(&mut kim, cds).await;
    fake.set_collection(
        USERNAME,
        vec![item(
            101,
            THE_WALL,
            "The Wall",
            "Pink Floyd",
            ("EMI", "TOCP-65562•63"),
        )],
    );
    let done = import_all(&mut kim, cds).await;
    assert_eq!(done["suggestions"]["matched_copy"], 1, "{done}");
    assert_eq!(done["suggestions"]["matched"], 0);
    let list = suggestions(&mut kim, cds, "").await;
    let suggestion = by_instance(&list, 101);
    assert_eq!(suggestion["copy_id"], first);
    assert_eq!(candidates(&suggestion), [(first, json!(["release_id"]))]);
    let (run, _) = accept(&mut kim, cds, json!({"suggestions": "all"})).await;
    assert_eq!(run["copies_linked"], 1, "{run}");
    assert_eq!(get_copy(&mut kim, first).await["discogs_instance_id"], 101);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn ambiguous_matches_need_a_look_and_new_copy_makes_one(pool: PgPool) {
    let (fake, _app, mut kim) = setup(&pool).await;
    let cds = collection(&mut kim, "Kim's CDs").await;
    let elsewhere = collection(&mut kim, "Elsewhere").await;
    let floyd = artist(&mut kim, "Pink Floyd").await;
    let wall = release(
        &mut kim,
        "The Wall",
        floyd,
        json!({"barcode": "4988006782730"}),
    )
    .await;
    let a = copy(&mut kim, cds, wall, json!({})).await;
    let b = copy(&mut kim, cds, wall, json!({})).await;
    let not_here = copy(&mut kim, elsewhere, wall, json!({})).await;
    link(&mut kim, cds).await;
    fake.set_collection(
        USERNAME,
        vec![
            item(
                101,
                THE_WALL,
                "The Wall",
                "Pink Floyd",
                ("EMI", "TOCP-65562•63"),
            ),
            item(102, RAGE, "Rage #2", "Various", ("Rage", "RAGECD0002")),
        ],
    );
    let done = import_all(&mut kim, cds).await;
    assert_eq!(done["suggestions"]["matched_copy"], 0, "{done}");
    let list = suggestions(&mut kim, cds, "?needs_review=true").await;
    assert_eq!(list["total"], 1, "{list}");
    let wall_item = by_instance(&list, 101);
    let mut ids: Vec<i64> = candidates(&wall_item)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [a, b]);
    let id = wall_item["id"].clone();
    let path = format!("/api/collections/{cds}/suggested-copies");

    // Accepting everything leaves it alone.
    let (run, _) = accept(&mut kim, cds, json!({"suggestions": "all"})).await;
    assert_eq!(run["accepted"], 1, "{run}");
    assert_eq!(run["skipped"], 1);

    // Picks that can't be.
    let refused = kim
        .patch(&path, json!({"suggestions": [id], "copy_id": not_here}))
        .await;
    assert_status(&refused, StatusCode::BAD_REQUEST);
    let refused = kim
        .patch(&path, json!({"suggestions": "all", "copy_id": a}))
        .await;
    assert_status(&refused, StatusCode::BAD_REQUEST);
    let refused = kim
        .patch(
            &path,
            json!({"suggestions": [id], "copy_id": a, "new_copy": true}),
        )
        .await;
    assert_status(&refused, StatusCode::BAD_REQUEST);

    // New Copy: it is a Copy of its own, as without a match.
    let chosen = kim
        .patch(&path, json!({"suggestions": [id], "new_copy": true}))
        .await;
    assert_status(&chosen, StatusCode::OK);
    let list = suggestions(&mut kim, cds, "").await;
    let wall_item = by_instance(&list, 101);
    assert_eq!(wall_item["copy_choice"], "new_copy");
    assert_eq!(wall_item["needs_review"], false);
    assert_eq!(wall_item["status"], "new_release");
    assert_eq!(candidates(&wall_item).len(), 2);
    let (run, results) = accept(&mut kim, cds, json!({"suggestions": [id]})).await;
    assert_eq!(run["accepted"], 1, "{run}");
    assert_eq!(results[0]["copy_linked"], false);
    assert_eq!(copies_in(&pool, cds).await, 4);
    assert_eq!(
        get_copy(&mut kim, a).await["discogs_instance_id"],
        Value::Null
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn one_copy_is_one_suggestions_pick(pool: PgPool) {
    let (fake, _app, mut kim) = setup(&pool).await;
    let cds = collection(&mut kim, "Kim's CDs").await;
    let floyd = artist(&mut kim, "Pink Floyd").await;
    let wall = release(&mut kim, "The Wall", floyd, json!({})).await;
    let only = copy(&mut kim, cds, wall, json!({})).await;
    link(&mut kim, cds).await;
    // Two items of one release, one Copy that may be either.
    fake.set_collection(
        USERNAME,
        vec![
            item(101, THE_WALL, "The Wall", "Pink Floyd", ("EMI", "X")),
            item(102, THE_WALL, "The Wall", "Pink Floyd", ("EMI", "X")),
        ],
    );
    import_all(&mut kim, cds).await;
    let list = suggestions(&mut kim, cds, "").await;
    let first = by_instance(&list, 101);
    let second = by_instance(&list, 102);
    assert_eq!(first["needs_review"], true);
    assert_eq!(second["needs_review"], true);
    let path = format!("/api/collections/{cds}/suggested-copies");
    let picked = kim
        .patch(
            &path,
            json!({"suggestions": [first["id"]], "copy_id": only}),
        )
        .await;
    assert_status(&picked, StatusCode::OK);
    let taken = kim
        .patch(
            &path,
            json!({"suggestions": [second["id"]], "copy_id": only}),
        )
        .await;
    assert_status(&taken, StatusCode::CONFLICT);
    // The other no longer has it as a candidate: it is a Copy of its own.
    let list = suggestions(&mut kim, cds, "").await;
    let second = by_instance(&list, 102);
    assert_eq!(second["copy_candidates"], json!([]));
    assert_eq!(second["needs_review"], false);
    // Forgetting the pick puts both back to unsure.
    let forgot = kim
        .patch(
            &path,
            json!({"suggestions": [first["id"]], "copy_id": null}),
        )
        .await;
    assert_status(&forgot, StatusCode::OK);
    let list = suggestions(&mut kim, cds, "?needs_review=true").await;
    assert_eq!(list["total"], 2);
    // Deleting the Copy forgets it too.
    kim.patch(
        &path,
        json!({"suggestions": [first["id"]], "copy_id": only}),
    )
    .await;
    let deleted = kim.delete(&format!("/api/copies/{only}")).await;
    assert_status(&deleted, StatusCode::NO_CONTENT);
    let list = suggestions(&mut kim, cds, "").await;
    let first = by_instance(&list, 101);
    assert_eq!(first["copy_choice"], "auto");
    assert_eq!(first["copy_id"], Value::Null);
    assert_eq!(first["needs_review"], false);
}

/// A Digital Copy is never a Discogs item (#498): the import doesn't
/// suggest one, and one can't be picked by hand.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_digital_copy_is_never_matched(pool: PgPool) {
    let (fake, _app, mut kim) = setup(&pool).await;
    let cds = collection(&mut kim, "Kim's music").await;
    let floyd = artist(&mut kim, "Pink Floyd").await;
    let wall = release(&mut kim, "The Wall", floyd, json!({"discogs_id": THE_WALL})).await;
    let digital = copy(&mut kim, cds, wall, json!({"kind": "digital"})).await;
    link(&mut kim, cds).await;
    fake.set_collection(
        USERNAME,
        vec![item(
            101,
            THE_WALL,
            "The Wall",
            "Pink Floyd",
            ("EMI", "TOCP-65562•63"),
        )],
    );
    let done = import_all(&mut kim, cds).await;
    assert_eq!(done["suggestions"]["matched_copy"], 0, "{done}");
    let list = suggestions(&mut kim, cds, "").await;
    let suggestion = by_instance(&list, 101);
    assert_eq!(suggestion["copy_id"], Value::Null);
    assert_eq!(candidates(&suggestion), Vec::<(i64, Value)>::new());
    let picked = kim
        .patch(
            &format!("/api/collections/{cds}/suggested-copies"),
            json!({"suggestions": [suggestion["id"]], "copy_id": digital}),
        )
        .await;
    assert_status(&picked, StatusCode::BAD_REQUEST);
    assert!(
        picked.body["message"].as_str().unwrap().contains("Digital"),
        "{}",
        picked.body
    );
}
