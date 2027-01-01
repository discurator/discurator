//! The Fill-in pull (#869): chosen empty fields of many Releases or Artists
//! filled from their Snapshots, in the background, as one Change set.

use crate::support;

use axum::http::StatusCode;
use discurator_server::{
    auth::{self, Identity, session},
    router,
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, TOKEN},
    fake_musicbrainz::FakeMusicBrainz,
};

const THE_WALL: &str = "d4611812-e7cd-42bf-885a-b1cea9fd52bc";
const THE_WALL_DISCOGS: i64 = 7789130;
const SINGLE_COLLECTION: &str = "1d231286-61e1-45b4-8d83-a83638088cb4";
/// A Discogs release no MusicBrainz release here is.
const DISCOGS_ONLY: &str = "1516285";
const UTADA: &str = "b539e453-c4fe-47e3-8a07-8517eac74429";

#[track_caller]
fn ok(response: &Response) -> Value {
    assert!(
        response.status.is_success(),
        "{} {:?}",
        response.status,
        response.body
    );
    response.body.clone()
}

/// The PUT body that stores `release` as it is.
fn input(release: &Value) -> Value {
    let credit = |credit: &Value| {
        json!({"entries": credit["entries"].as_array().unwrap().iter().map(|entry| json!({
            "artist_id": entry["artist"]["id"],
            "credited_name": entry["credited_name"],
            "join_phrase": entry["join_phrase"],
        })).collect::<Vec<_>>()})
    };
    let mut input = release.clone();
    let object = input.as_object_mut().unwrap();
    for derived in [
        "id",
        "front_image",
        "created_at",
        "updated_at",
        "revision",
        "label",
        "catalogue_number",
        "genre",
    ] {
        object.remove(derived);
    }
    object.insert(
        "artist_credit".to_owned(),
        credit(&release["artist_credit"]),
    );
    for medium in object["media"].as_array_mut().unwrap() {
        for track in medium["tracks"].as_array_mut().unwrap() {
            if !track["artist_credit"].is_null() {
                track["artist_credit"] = credit(&track["artist_credit"]);
            }
        }
    }
    input
}

/// A browser of a User with a Collection linked to the fake Discogs, on an
/// app asking both fakes.
async fn setup(pool: &PgPool) -> (FakeMusicBrainz, FakeDiscogs, Browser) {
    let musicbrainz = FakeMusicBrainz::start().await;
    let discogs = FakeDiscogs::start().await;
    let mut state =
        support::state_with_discogs(pool.clone(), discogs.client(), Some(SecretKey::generate()));
    state.musicbrainz = musicbrainz.client();
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "kim".to_owned(),
            name: "Kim".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(router(state));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    let collection = ok(&browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await);
    ok(&browser
        .put(
            &format!("/api/collections/{}/discogs", collection["id"]),
            json!({"token": TOKEN}),
        )
        .await);
    (musicbrainz, discogs, browser)
}

async fn import(browser: &mut Browser, mbid: &str) -> Value {
    import_from(browser, "musicbrainz", mbid).await
}

async fn import_from(browser: &mut Browser, source: &str, id: &str) -> Value {
    let made = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": source, "external_id": id})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    made.body["release"].clone()
}

/// The run, once it has stopped.
async fn finished(browser: &mut Browser) -> Value {
    for _ in 0..500 {
        let run = ok(&browser.get("/api/fill-in-pull").await)["pull"].clone();
        if run["state"] != "running" {
            return run;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the Fill-in pull didn't stop");
}

fn filled(run: &Value, field: &str) -> i64 {
    run["field_results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|result| result["field"] == field)
        .unwrap_or_else(|| panic!("no {field}"))["filled"]
        .as_i64()
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_fill_in_pull_fills_empty_fields_combines_labels_and_is_undone_as_one(pool: PgPool) {
    let (_musicbrainz, _discogs, mut browser) = setup(&pool).await;

    // The Wall, linked to Discogs too: its Packaging and Labels cleared, a
    // Label of its own, and a country typed in.
    let wall = import(&mut browser, THE_WALL).await;
    let wall_id = wall["id"].as_i64().unwrap();
    let wall_url = format!("/api/releases/{wall_id}");
    let mut body = input(&wall);
    body["discogs_id"] = json!(THE_WALL_DISCOGS);
    body["packaging"] = Value::Null;
    body["labels"] = json!([{"label": "Mine", "catalogue_number": "MINE-1"}]);
    body["country"] = json!("JP");
    ok(&browser.put(&wall_url, body).await);
    // Its Discogs Snapshot, kept by comparing.
    ok(&browser.get(&format!("{wall_url}/pull")).await);

    // Single Collection without its Labels; a Release from Discogs as it
    // came, linked to Discogs only; and a Release linked nowhere.
    let single = import(&mut browser, SINGLE_COLLECTION).await;
    let single_id = single["id"].as_i64().unwrap();
    let mut body = input(&single);
    body["labels"] = json!([]);
    ok(&browser
        .put(&format!("/api/releases/{single_id}"), body)
        .await);
    let discogs_only = import_from(&mut browser, "discogs", DISCOGS_ONLY).await;
    let discogs_only_id = discogs_only["id"].as_i64().unwrap();
    let artist = wall["artist_credit"]["entries"][0]["artist"]["id"].clone();
    let mine = ok(&browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Made by hand"},
                "artist_credit": {"entries": [{"artist_id": artist}]},
                "media": [{"position": 1, "tracks": [
                    {"position": 1, "title": {"original": "One"}},
                ]}],
            })),
        )
        .await);
    let mine_id = mine["id"].as_i64().unwrap();

    let chosen = json!({
        "releases": {"ids": [wall_id, single_id, discogs_only_id, mine_id]},
        "release_fields": {"packaging": "musicbrainz", "labels": "combine", "country": "musicbrainz"},
    });

    // None has run: the answer says so in an object, not a bare `null`
    // (#934).
    assert_eq!(
        ok(&browser.get("/api/fill-in-pull").await),
        json!({"pull": null})
    );

    // What it would do.
    let preview = ok(&browser
        .post("/api/fill-in-pull/preview", Some(chosen.clone()))
        .await);
    assert_eq!(preview["releases"], 4);
    assert_eq!(preview["running"], Value::Null);
    let field = |name: &str| {
        preview["fields"]
            .as_array()
            .unwrap()
            .iter()
            .find(|field| field["field"] == name)
            .unwrap()
            .clone()
    };
    let packaging = field("packaging");
    assert_eq!(packaging["source"], "musicbrainz");
    // The Discogs one and the one made by hand aren't linked to
    // MusicBrainz.
    assert_eq!(packaging["to_fill"], 2, "{packaging}");
    assert_eq!(packaging["not_linked"], 2);
    let labels = field("labels");
    assert_eq!(labels["source"], "combine");
    assert_eq!(labels["to_fill"], 3, "{labels}");
    assert_eq!(labels["not_linked"], 1);
    let country = field("country");
    assert_eq!(country["has_value"], 2, "{country}");

    // Not a field it can fill.
    let refused = browser
        .post(
            "/api/fill-in-pull",
            Some(
                json!({"releases": {"ids": [wall_id]}, "release_fields": {"title": "musicbrainz"}}),
            ),
        )
        .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );

    let started = browser
        .post("/api/fill-in-pull", Some(chosen.clone()))
        .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    assert_eq!(started.body["total"], 4);
    let run = finished(&mut browser).await;
    assert_eq!(run["state"], "finished", "{run}");
    assert_eq!(run["done"], 4);
    assert_eq!(run["filled"], 2, "{run}");
    assert_eq!(run["unchanged"], 1, "{run}");
    assert_eq!(run["skipped"], 1, "{run}");
    assert_eq!(run["failed"], 0, "{run}");
    assert_eq!(filled(&run, "packaging"), 1);
    assert_eq!(filled(&run, "labels"), 2);
    assert_eq!(filled(&run, "country"), 0);
    // Why the others weren't, field by field (#946).
    let result = |field: &str| {
        run["field_results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|result| result["field"] == field)
            .unwrap_or_else(|| panic!("no {field}"))
            .clone()
    };
    let packaging = result("packaging");
    // The Discogs one and the one made by hand aren't linked to
    // MusicBrainz; Single Collection had one, or MusicBrainz none.
    assert_eq!(packaging["not_linked"], 2, "{packaging}");
    assert_eq!(
        packaging["had_value"].as_i64().unwrap() + packaging["source_empty"].as_i64().unwrap(),
        1,
        "{packaging}"
    );
    assert_eq!(packaging["no_snapshot"], 0, "{packaging}");
    assert_eq!(packaging["entries"], 0, "{packaging}");
    let country = result("country");
    assert_eq!(country["had_value"], 2, "{country}");
    assert_eq!(country["not_linked"], 2, "{country}");
    // Two gained entries; the Discogs one has all of Discogs' already.
    let labels = result("labels");
    assert_eq!(labels["filled"], 2, "{labels}");
    assert!(labels["entries"].as_i64().unwrap() >= 2, "{labels}");
    assert_eq!(labels["had_value"], 1, "{labels}");
    assert_eq!(labels["not_linked"], 1, "{labels}");
    let skipped = &run["items"][0];
    assert_eq!(skipped["id"], mine_id);
    assert_eq!(skipped["outcome"], "skipped");
    assert!(
        skipped["reason"].as_str().unwrap().contains("not linked"),
        "{skipped}"
    );
    // Named, as the lists name it.
    assert_eq!(
        skipped["label"]["title"]["display"]["value"],
        "Made by hand"
    );
    assert_eq!(
        skipped["label"]["artist_credit"]["display"],
        wall["artist_credit"]["display"]
    );

    // The empty Packaging is filled; the country typed in is left alone;
    // the Labels are the Release's own, then MusicBrainz's, then Discogs'.
    let after = ok(&browser.get(&wall_url).await);
    assert_eq!(after["packaging"], "jewel_case");
    assert_eq!(after["country"], "JP");
    assert_eq!(
        after["labels"][0],
        json!({"label": "Mine", "catalogue_number": "MINE-1"})
    );
    assert_eq!(after["labels"][1]["label"], "CBS");
    let single_after = ok(&browser.get(&format!("/api/releases/{single_id}")).await);
    assert_eq!(single_after["labels"][0]["label"], "EASTWORLD");

    // One Change set, undone as one.
    let set = run["change_set_id"].as_i64().unwrap();
    let history = ok(&browser
        .get(&format!("/api/history/release/{wall_id}"))
        .await);
    assert_eq!(history["change_sets"][0]["id"], set);
    assert_eq!(history["change_sets"][0]["run"], "fill_in");
    let history = ok(&browser
        .get(&format!("/api/history/release/{single_id}"))
        .await);
    assert_eq!(history["change_sets"][0]["id"], set);
    ok(&browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await);
    let undone = ok(&browser.get(&wall_url).await);
    assert_eq!(undone["packaging"], Value::Null);
    assert_eq!(
        undone["labels"],
        json!([{"label": "Mine", "catalogue_number": "MINE-1"}])
    );
    let single_undone = ok(&browser.get(&format!("/api/releases/{single_id}")).await);
    assert_eq!(single_undone["labels"], json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_fill_in_fetches_again_refuses_a_second_and_carries_on(pool: PgPool) {
    let (musicbrainz, _discogs, mut browser) = setup(&pool).await;
    support::give_username(&pool, "Kim", "kim").await;
    let single = import(&mut browser, SINGLE_COLLECTION).await;
    let artist = &single["artist_credit"]["entries"][0]["artist"];
    assert_eq!(artist["musicbrainz_id"], UTADA);
    let artist_id = artist["id"].as_i64().unwrap();
    let chosen = |fetch_again: bool| {
        json!({
            "artists": {"ids": [artist_id]},
            "artist_fields": {"artist_type": "musicbrainz", "area": "musicbrainz"},
            "fetch_again": fetch_again,
        })
    };

    // Made by the import, it has no Snapshot kept: skipped, and nothing is
    // fetched.
    let preview = ok(&browser
        .post("/api/fill-in-pull/preview", Some(chosen(false)))
        .await);
    assert_eq!(preview["fields"][0]["no_snapshot"], 1, "{preview}");
    musicbrainz.clear_requests();
    ok(&browser.post("/api/fill-in-pull", Some(chosen(false))).await);
    let run = finished(&mut browser).await;
    assert_eq!(run["skipped"], 1, "{run}");
    assert!(
        run["items"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("no Snapshot"),
        "{run}"
    );
    assert!(musicbrainz.requests().is_empty());
    assert_eq!(run["change_set_id"], Value::Null);
    // Each field says so (#946), and the item is named.
    assert_eq!(run["field_results"][0]["field"], "artist_type");
    assert_eq!(run["field_results"][0]["no_snapshot"], 1, "{run}");
    assert_eq!(run["field_results"][0]["filled"], 0, "{run}");
    assert_eq!(
        run["items"][0]["label"]["title"]["original"],
        artist["name"]["original"]
    );
    assert_eq!(run["items"][0]["label"]["artist_credit"], Value::Null);

    // Fetched again first, it is filled.
    ok(&browser.post("/api/fill-in-pull", Some(chosen(true))).await);
    let run = finished(&mut browser).await;
    assert_eq!(run["filled"], 1, "{run}");
    assert_eq!(filled(&run, "artist_type"), 1);
    let after = ok(&browser.get(&format!("/api/artists/{artist_id}")).await);
    assert_eq!(after["artist_type"], "person");
    assert!(after["area"].is_string(), "{after}");
    let set = run["change_set_id"].as_i64().unwrap();

    // While one runs, another is refused, saying whose.
    sqlx::query("UPDATE fill_in_pulls SET state = 'running'")
        .execute(&pool)
        .await
        .unwrap();
    let refused = browser.post("/api/fill-in-pull", Some(chosen(true))).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert!(
        refused.body["message"].as_str().unwrap().contains("Kim"),
        "{:?}",
        refused.body
    );
    let preview = ok(&browser
        .post("/api/fill-in-pull/preview", Some(chosen(true)))
        .await);
    assert_eq!(preview["running"]["started_by"], "Kim");
    assert_eq!(preview["running"]["started_by_username"], "kim");

    // A User stops it.
    let stopped = ok(&browser.post("/api/fill-in-pull/cancel", None).await);
    assert_eq!(stopped["state"], "cancelled", "{stopped}");
    assert_eq!(stopped["stopped_by"], "user", "{stopped}");

    // Stopped by the server before its last object: carried on, it adds to
    // the same Change set.
    sqlx::query("UPDATE fill_in_pulls SET state = 'interrupted'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query("UPDATE fill_in_pull_items SET outcome = NULL, filled = '{}'")
        .execute(&pool)
        .await
        .unwrap();
    let mut body = ok(&browser.get(&format!("/api/artists/{artist_id}")).await);
    body["area"] = Value::Null;
    body.as_object_mut().unwrap().retain(|key, _| {
        ["name", "sort_name", "musicbrainz_id", "discogs_id", "area"].contains(&key.as_str())
    });
    ok(&browser
        .put(&format!("/api/artists/{artist_id}"), body)
        .await);
    let resumed = browser.post("/api/fill-in-pull/resume", None).await;
    assert_eq!(resumed.status, StatusCode::ACCEPTED, "{:?}", resumed.body);
    assert_eq!(resumed.body["stopped_by"], Value::Null);
    let run = finished(&mut browser).await;
    assert_eq!(run["state"], "finished", "{run}");
    assert_eq!(run["filled"], 1, "{run}");
    assert_eq!(run["change_set_id"], set);
    assert!(ok(&browser.get(&format!("/api/artists/{artist_id}")).await)["area"].is_string());
    // Nothing left to carry on.
    let refused = browser.post("/api/fill-in-pull/resume", None).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
}
