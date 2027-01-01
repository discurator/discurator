//! A Collection's Discogs import filter (`discogs/filter.rs`,
//! `/api/collections/{id}/discogs/import-filter`, #359): an account whose
//! collection mixes CDs and vinyl, linked to a Collection of CDs, is
//! offered only the CDs, while the Copies it has stay linked. Against a
//! fake Discogs whose collections are invented.

use crate::support;

use std::time::Duration;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    auth::{self, Identity, session},
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, OTHER_TOKEN, TOKEN, USERNAME},
};

/// The Wall = ザ・ウォール (JP 2000), two CDs.
const THE_WALL: i64 = 7789130;
/// Rage #2, one CD.
const RAGE: i64 = 1516285;
/// `example-user`'s "Folder 1" and "Folder 3", from the recorded folders.
const FOLDER_1: i64 = 2000001;
const FOLDER_3: i64 = 2000003;

fn assert_status(response: &Response, status: StatusCode) {
    assert_eq!(response.status, status, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_status(response, status);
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

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    let response = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_status(&response, StatusCode::CREATED);
    response.body["id"].as_i64().unwrap()
}

async fn link(browser: &mut Browser, collection: i64, token: &str) {
    let linked = browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": token}),
        )
        .await;
    assert_status(&linked, StatusCode::OK);
}

/// A collection item as Discogs lists one, of the `formats` given, in
/// `folder`, with its Media Condition (field 1) as `media`.
fn item(instance_id: i64, release: i64, folder: i64, formats: &[&str], media: &str) -> Value {
    json!({
        "id": release,
        "instance_id": instance_id,
        "folder_id": folder,
        "rating": 0,
        "date_added": "2021-03-04T05:06:07-08:00",
        "basic_information": {
            "id": release,
            "title": format!("Item {instance_id}"),
            "year": 2000,
            "thumb": "",
            "artists": [{"name": "Example Artist", "anv": "", "join": "", "id": 1}],
            "labels": [],
            "formats": formats
                .iter()
                .map(|name| json!({"name": name, "qty": "1", "descriptions": []}))
                .collect::<Vec<_>>(),
        },
        "notes": [{"field_id": 1, "value": media}],
    })
}

/// A mixed collection: CDs, vinyl, a box set of CDs, and one of vinyl.
fn mixed() -> Vec<Value> {
    vec![
        item(401, THE_WALL, 1, &["CD"], "Near Mint (NM or M-)"),
        item(402, RAGE, 1, &["Vinyl"], "Very Good Plus (VG+)"),
        item(403, THE_WALL, FOLDER_1, &["Vinyl"], "Very Good Plus (VG+)"),
        item(404, RAGE, FOLDER_3, &["Box Set", "CD"], "Mint (M)"),
        item(405, RAGE, FOLDER_3, &["Box Set", "Vinyl"], "Mint (M)"),
    ]
}

async fn finished(browser: &mut Browser, collection: i64) -> Value {
    for _ in 0..500 {
        let import = browser
            .get(&format!("/api/collections/{collection}/discogs/import"))
            .await;
        assert_status(&import, StatusCode::OK);
        if import.body["state"] != "running" {
            assert_eq!(import.body["state"], "finished", "{:?}", import.body);
            return import.body;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the import is still running");
}

async fn import(browser: &mut Browser, collection: i64) -> Value {
    let started = browser
        .post(
            &format!("/api/collections/{collection}/discogs/import"),
            None,
        )
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    finished(browser, collection).await
}

async fn pull(browser: &mut Browser, collection: i64) -> Value {
    let started = browser
        .post(&format!("/api/collections/{collection}/discogs/pull"), None)
        .await;
    assert_status(&started, StatusCode::ACCEPTED);
    finished(browser, collection).await
}

/// The instance ids of the Collection's suggested Copies, dismissed ones
/// too.
async fn suggested(browser: &mut Browser, collection: i64) -> Vec<i64> {
    let mut ids = Vec::new();
    for dismissed in ["false", "true"] {
        let list = browser
            .get(&format!(
                "/api/collections/{collection}/suggested-copies?dismissed={dismissed}&limit=500"
            ))
            .await;
        assert_status(&list, StatusCode::OK);
        ids.extend(
            list.body["suggested_copies"]
                .as_array()
                .unwrap()
                .iter()
                .map(|suggestion| suggestion["discogs_instance_id"].as_i64().unwrap()),
        );
    }
    ids.sort_unstable();
    ids
}

async fn suggestion_id(browser: &mut Browser, collection: i64, instance: i64) -> i64 {
    let list = browser
        .get(&format!(
            "/api/collections/{collection}/suggested-copies?limit=500"
        ))
        .await;
    list.body["suggested_copies"]
        .as_array()
        .unwrap()
        .iter()
        .find(|suggestion| suggestion["discogs_instance_id"] == instance)
        .unwrap_or_else(|| panic!("no suggestion of {instance}"))["id"]
        .as_i64()
        .unwrap()
}

/// Accept the suggestions `ids` and wait for the run.
async fn accept(browser: &mut Browser, collection: i64, ids: &[i64]) {
    let started = browser
        .post(
            &format!("/api/collections/{collection}/suggested-copies/accept"),
            Some(json!({"suggestions": ids})),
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
            assert_eq!(run.body["accepted"], ids.len(), "{:?}", run.body);
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("accepting is still running");
}

fn filter_url(collection: i64) -> String {
    format!("/api/collections/{collection}/discogs/import-filter")
}

async fn set_filter(browser: &mut Browser, collection: i64, filter: Value) -> Response {
    browser.put(&filter_url(collection), filter).await
}

/// The Collection's Copies, by instance id.
async fn copies(browser: &mut Browser, collection: i64) -> Vec<Value> {
    let response = browser
        .get(&format!("/api/copies?collection_id={collection}"))
        .await;
    assert_status(&response, StatusCode::OK);
    let mut copies = response.body["copies"].as_array().unwrap().clone();
    copies.sort_by_key(|copy| copy["discogs_instance_id"].as_i64());
    copies
}

/// The issue's done-when: with "CD only", the import suggests only the
/// CDs, the Copy of a vinyl item stays linked and keeps syncing, and the
/// summary says how many items were left out.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn cd_only_suggests_only_cds(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let cds = collection(&mut kim, "CDs").await;
    link(&mut kim, cds, TOKEN).await;
    fake.set_collection(USERNAME, mixed());

    // A new link takes everything, as before.
    let kept = kim.get(&filter_url(cds)).await;
    assert_status(&kept, StatusCode::OK);
    assert_eq!(
        kept.body,
        json!({"formats": [], "folder_ids": [], "revision": 1, "withdrawn": 0})
    );
    assert_eq!(kept.headers[header::ETAG], "\"1\"");
    let first = import(&mut kim, cds).await;
    assert_eq!(first["items_skipped"], 0);
    assert_eq!(suggested(&mut kim, cds).await, [401, 402, 403, 404, 405]);

    // One vinyl item becomes a Copy before the filter is set; another is
    // dismissed.
    let vinyl = suggestion_id(&mut kim, cds, 402).await;
    accept(&mut kim, cds, &[vinyl]).await;
    let dismissed = suggestion_id(&mut kim, cds, 405).await;
    let dismissing = kim
        .patch(
            &format!("/api/collections/{cds}/suggested-copies"),
            json!({"suggestions": [dismissed], "dismissed": true}),
        )
        .await;
    assert_status(&dismissing, StatusCode::OK);

    // Saving the filter withdraws the vinyl suggestions now, dismissed
    // ones too.
    let saved = set_filter(&mut kim, cds, json!({"formats": [" cd "]})).await;
    assert_status(&saved, StatusCode::OK);
    assert_eq!(
        saved.body,
        json!({"formats": ["cd"], "folder_ids": [], "revision": 2, "withdrawn": 2})
    );
    assert_eq!(saved.headers[header::ETAG], "\"2\"");
    assert_eq!(suggested(&mut kim, cds).await, [401, 404]);

    // A pull with the filter set reconciles the vinyl Copy all the same:
    // both sides agree, so they are in step from now on.
    let settled = pull(&mut kim, cds).await;
    assert_eq!(settled["items_skipped"], 2, "{settled}");
    assert_eq!(settled["conflicts_found"], 0, "{settled}");
    assert_eq!(suggested(&mut kim, cds).await, [401, 404]);

    // On Discogs: the vinyl Copy's item is regraded, and more vinyl and a
    // CD are added.
    let mut items = mixed();
    items[1]["notes"][0]["value"] = json!("Good Plus (G+)");
    items.push(item(406, THE_WALL, 1, &["Vinyl"], "Mint (M)"));
    items.push(item(407, RAGE, 1, &["CD"], "Mint (M)"));
    items.push(item(408, RAGE, 1, &[], "Mint (M)"));
    fake.set_collection(USERNAME, items);

    let pulled = pull(&mut kim, cds).await;
    // 403, 405, 406, and 408, which names no format; not 402, a Copy.
    assert_eq!(pulled["items_skipped"], 4, "{pulled}");
    assert_eq!(pulled["items_listed"], 8);
    assert_eq!(pulled["items_suggested"], 1);
    assert_eq!(pulled["copies_updated"], 1, "{pulled}");
    assert_eq!(pulled["conflicts_found"], 0, "{pulled}");
    assert_eq!(pulled["suggestions"]["pending"], 3);
    assert_eq!(suggested(&mut kim, cds).await, [401, 404, 407]);

    // The vinyl Copy is untouched by the filter: still linked, and it took
    // Discogs' change.
    let copies = copies(&mut kim, cds).await;
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0]["discogs_instance_id"], 402);
    assert_eq!(copies[0]["media_condition"], "G+");
    let conflicts = kim
        .get(&format!("/api/collections/{cds}/discogs/conflicts"))
        .await;
    assert_status(&conflicts, StatusCode::OK);
    assert_eq!(conflicts.body["total"], 0, "{:?}", conflicts.body);

    // Taking everything again offers the vinyl again (its dismissal is
    // forgotten: it was withdrawn).
    let all = set_filter(&mut kim, cds, json!({})).await;
    assert_eq!(all.body["withdrawn"], 0);
    let again = pull(&mut kim, cds).await;
    assert_eq!(again["items_skipped"], 0);
    assert_eq!(
        suggested(&mut kim, cds).await,
        [401, 403, 404, 405, 406, 407, 408]
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn folders_and_formats_both_filter(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let cds = collection(&mut kim, "CDs").await;
    link(&mut kim, cds, TOKEN).await;
    fake.set_collection(USERNAME, mixed());

    let saved = set_filter(
        &mut kim,
        cds,
        json!({"folder_ids": [FOLDER_3, FOLDER_1, FOLDER_3]}),
    )
    .await;
    assert_status(&saved, StatusCode::OK);
    assert_eq!(saved.body["folder_ids"], json!([FOLDER_1, FOLDER_3]));
    let done = import(&mut kim, cds).await;
    assert_eq!(done["items_skipped"], 2);
    assert_eq!(suggested(&mut kim, cds).await, [403, 404, 405]);

    let both = set_filter(
        &mut kim,
        cds,
        json!({"formats": ["CD"], "folder_ids": [FOLDER_3]}),
    )
    .await;
    assert_eq!(both.body["withdrawn"], 2);
    assert_eq!(suggested(&mut kim, cds).await, [404]);
    let done = import(&mut kim, cds).await;
    assert_eq!(done["items_skipped"], 4);
    assert_eq!(suggested(&mut kim, cds).await, [404]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_a_filter_takes(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let cds = collection(&mut kim, "CDs").await;

    // Not linked.
    assert_error(
        &kim.get(&filter_url(cds)).await,
        StatusCode::CONFLICT,
        "conflict",
    );
    assert_error(
        &set_filter(&mut kim, cds, json!({"formats": ["CD"]})).await,
        StatusCode::CONFLICT,
        "conflict",
    );
    assert_error(
        &kim.get(&filter_url(cds + 1000)).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    link(&mut kim, cds, TOKEN).await;

    for (body, says) in [
        (json!({"formats": [""]}), "empty"),
        (json!({"formats": ["x".repeat(101)]}), "100 characters"),
        (json!({"folder_ids": [0]}), "\"All\""),
        (json!({"folder_ids": [42]}), "folder 42"),
    ] {
        let refused = set_filter(&mut kim, cds, body.clone()).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
        assert!(
            refused.body["message"].as_str().unwrap().contains(says),
            "{body}: {:?}",
            refused.body
        );
    }
    assert_error(
        &set_filter(&mut kim, cds, json!({"format": ["CD"]})).await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );

    let kept = kim.get(&filter_url(cds)).await;
    assert_eq!(kept.body["revision"], 1, "a refused save changes nothing");
}

/// A save that started from an older revision is refused (#256).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stale_save_is_refused(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let cds = collection(&mut kim, "CDs").await;
    link(&mut kim, cds, TOKEN).await;
    let url = filter_url(cds);

    let saved = put_if_match(&mut kim, &url, "\"1\"", json!({"formats": ["CD"]})).await;
    assert_status(&saved, StatusCode::OK);
    assert_eq!(saved.headers[header::ETAG], "\"2\"");
    let stale = put_if_match(&mut kim, &url, "\"1\"", json!({"formats": ["Vinyl"]})).await;
    assert_error(
        &stale,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
    let now = kim.get(&url).await;
    assert_eq!(now.body["formats"], json!(["CD"]));
    assert_eq!(now.headers[header::ETAG], "\"2\"");
    let unconditional = set_filter(&mut kim, cds, json!({"formats": ["Vinyl"]})).await;
    assert_status(&unconditional, StatusCode::OK);
    assert_eq!(unconditional.headers[header::ETAG], "\"3\"");
}

async fn put_if_match(browser: &mut Browser, url: &str, if_match: &str, body: Value) -> Response {
    let request = Request::put(url)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match);
    browser.send(request, Body::from(body.to_string())).await
}

/// Folder ids are the account's, so linking another account empties them;
/// the formats stay.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_another_account_forgets_the_folders(pool: PgPool) {
    let (_fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let cds = collection(&mut kim, "CDs").await;
    link(&mut kim, cds, TOKEN).await;
    let saved = set_filter(
        &mut kim,
        cds,
        json!({"formats": ["CD"], "folder_ids": [FOLDER_1]}),
    )
    .await;
    assert_eq!(saved.body["revision"], 2);

    // The same account again keeps it all.
    link(&mut kim, cds, TOKEN).await;
    let kept = kim.get(&filter_url(cds)).await;
    assert_eq!(
        kept.body,
        json!({"formats": ["CD"], "folder_ids": [FOLDER_1], "revision": 2, "withdrawn": 0})
    );

    link(&mut kim, cds, OTHER_TOKEN).await;
    let kept = kim.get(&filter_url(cds)).await;
    assert_eq!(
        kept.body,
        json!({"formats": ["CD"], "folder_ids": [], "revision": 3, "withdrawn": 0})
    );
}

/// The list can be narrowed by name, folder and Format, and ordered, a page
/// at a time; and accepting all takes only what it is narrowed to (#1235).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn suggestions_are_narrowed_sorted_and_accepted_as_narrowed(pool: PgPool) {
    let (fake, app) = setup(&pool).await;
    let mut kim = sign_in(&pool, &app, "Kim").await;
    let all = collection(&mut kim, "All").await;
    link(&mut kim, all, TOKEN).await;
    let named = |mut item: Value, title: &str, artist: &str, year: i64, code: &str| {
        let info = &mut item["basic_information"];
        info["title"] = json!(title);
        info["artists"][0]["name"] = json!(artist);
        info["year"] = json!(year);
        info["labels"] = json!([{"name": "Label", "catno": code, "id": 2}]);
        item
    };
    let mut late = named(
        item(504, RAGE, FOLDER_3, &["Box Set", "CD", "DVD"], "Mint (M)"),
        "Éclair",
        "Beta (2)",
        0,
        "XY-9",
    );
    late["date_added"] = json!("2022-01-01T00:00:00-08:00");
    fake.set_collection(
        USERNAME,
        vec![
            named(
                item(501, THE_WALL, 1, &["CD"], "Near Mint (NM or M-)"),
                "The Wall",
                "Pink Floyd",
                2000,
                "MHCP-1",
            ),
            named(
                item(502, RAGE, 1, &["Vinyl"], "Very Good Plus (VG+)"),
                "alpha 100%",
                "beta",
                1999,
                "AB-1",
            ),
            named(
                item(503, THE_WALL, FOLDER_1, &["Vinyl"], ""),
                "Animals",
                "Pink Floyd",
                1977,
                "AB-2",
            ),
            late,
        ],
    );
    import(&mut kim, all).await;
    let url = format!("/api/collections/{all}/suggested-copies");
    let shelf = kim
        .post("/api/locations", Some(json!({"name": "Shelf"})))
        .await;
    let alpha = suggestion_id(&mut kim, all, 502).await;
    let placed = kim
        .patch(
            &url,
            json!({
                "suggestions": [alpha],
                "location_id": shelf.body["id"],
            }),
        )
        .await;
    assert_status(&placed, StatusCode::OK);

    for (query, instances) in [
        ("", vec![502, 503, 504, 501]),
        ("q=eclair", vec![504]),
        ("q=FLOYD+wall", vec![501]),
        ("q=floyd", vec![503, 501]),
        ("q=ab-", vec![502, 503]),
        ("q=100%25", vec![502]),
        ("q=%25", vec![502]),
        ("q=(2)", vec![]),
        ("q=box", vec![]),
        ("discogs_folder_id=1", vec![502, 501]),
        (
            "discogs_folder_id=1&discogs_folder_id=2000003",
            vec![502, 504, 501],
        ),
        ("discogs_folder_id=99", vec![]),
        ("format=vinyl", vec![502, 503]),
        ("format=dvd&format=vinyl", vec![502, 503, 504]),
        ("format=other", vec![]),
        ("format=cd&discogs_folder_id=1&q=wall", vec![501]),
        ("sort=title&order=desc", vec![501, 504, 503, 502]),
        ("sort=artist", vec![502, 504, 503, 501]),
        ("sort=artist&order=desc", vec![503, 501, 502, 504]),
        // Without a year, a grade or a Location, last either way.
        ("sort=year", vec![503, 502, 501, 504]),
        ("sort=year&order=desc", vec![501, 502, 503, 504]),
        ("sort=media_condition", vec![502, 501, 504, 503]),
        ("sort=media_condition&order=desc", vec![504, 501, 502, 503]),
        ("sort=location", vec![502, 503, 504, 501]),
        ("sort=location&order=desc", vec![502, 503, 504, 501]),
        ("sort=discogs_folder", vec![503, 504, 502, 501]),
        ("sort=date_added&order=desc", vec![504, 502, 503, 501]),
        ("sort=sleeve_condition", vec![502, 503, 504, 501]),
    ] {
        let page = kim.get(&format!("{url}?{query}")).await;
        assert_status(&page, StatusCode::OK);
        let listed: Vec<i64> = page.body["suggested_copies"]
            .as_array()
            .unwrap()
            .iter()
            .map(|suggestion| suggestion["discogs_instance_id"].as_i64().unwrap())
            .collect();
        assert_eq!(listed, instances, "{query}");
        assert_eq!(page.body["total"], instances.len(), "{query}");
        // The choices are of all of them, whatever the list is narrowed to.
        assert_eq!(
            page.body["discogs_folders"],
            json!([
                {"id": FOLDER_1, "name": "Folder 1", "count": 1},
                {"id": FOLDER_3, "name": "Folder 3", "count": 1},
                {"id": 1, "name": "Uncategorized", "count": 2},
            ]),
            "{query}"
        );
        assert_eq!(
            page.body["formats"],
            json!([
                {"format": "cd", "count": 2},
                {"format": "vinyl", "count": 2},
                {"format": "dvd", "count": 1},
            ]),
            "{query}"
        );
    }
    let page = kim
        .get(&format!("{url}?sort=year&order=desc&limit=2&offset=1"))
        .await;
    assert_eq!(page.body["total"], 4);
    assert_eq!(page.body["suggested_copies"][0]["discogs_instance_id"], 502);
    assert_eq!(page.body["suggested_copies"][1]["discogs_instance_id"], 503);
    let long = "q=".to_owned() + &"a".repeat(201);
    for query in ["sort=price", "format=8-track", "order=up", &long] {
        let refused = kim.get(&format!("{url}?{query}")).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    }

    // Accepting all of what a filter leaves takes those alone.
    let listed = suggestion_id(&mut kim, all, 501).await;
    for body in [
        json!({"suggestions": [listed], "q": "wall"}),
        json!({"suggestions": [listed], "discogs_folder_ids": [1]}),
        json!({"suggestions": [listed], "formats": ["cd"]}),
    ] {
        let refused = kim.post(&format!("{url}/accept"), Some(body)).await;
        assert_error(&refused, StatusCode::BAD_REQUEST, "bad_request");
    }
    for (body, instances) in [
        (json!({"suggestions": "all", "q": "nothing"}), vec![]),
        (
            json!({
                "suggestions": "all", "q": "floyd", "discogs_folder_ids": [1, FOLDER_1],
                "formats": ["vinyl"],
            }),
            vec![503],
        ),
        (
            json!({"suggestions": "all", "discogs_folder_ids": [FOLDER_3]}),
            vec![503, 504],
        ),
    ] {
        let started = kim.post(&format!("{url}/accept"), Some(body)).await;
        assert_status(&started, StatusCode::ACCEPTED);
        for _ in 0..500 {
            let run = kim.get(&format!("{url}/accept")).await;
            if run.body["state"] != "running" {
                assert_eq!(run.body["state"], "finished", "{:?}", run.body);
                assert_eq!(run.body["skipped"], 0, "{:?}", run.body);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let made: Vec<i64> = copies(&mut kim, all)
            .await
            .iter()
            .map(|copy| copy["discogs_instance_id"].as_i64().unwrap())
            .collect();
        assert_eq!(made, instances);
    }
}
