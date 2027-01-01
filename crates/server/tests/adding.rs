//! Adding Copies: looking a barcode up (`GET /api/barcodes/{barcode}`, and
//! on each source, `…/musicbrainz` and `…/discogs`) and adding a Copy of a
//! match (`POST /api/copies/add`), against a fake MusicBrainz and a fake
//! Discogs serving invented releases.

use crate::support;

use std::time::Duration;

use axum::http::StatusCode;
use discurator_server::{
    AppState,
    auth::{self, Identity, session},
    discogs::Discogs,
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

// --- Invented releases ---
//
// One album, "Yoake no Machi" by Mina Kurosawa, pressed twice with the same
// barcode: a 2018 remaster (MusicBrainz `REMASTER`, Discogs `REMASTER_DG`)
// and a 2008 reissue (`REISSUE`, `REISSUE_DG`). The barcode is a UPC-A,
// which MusicBrainz has as printed and Discogs as its EAN-13.

const UPC: &str = "012345678905";
const EAN: &str = "0012345678905";
const REMASTER: &str = "a1b2c3d4-0000-4000-8000-000000000001";
const REISSUE: &str = "a1b2c3d4-0000-4000-8000-000000000002";
const ARTIST: &str = "a1b2c3d4-0000-4000-8000-0000000000aa";
const LABEL: &str = "a1b2c3d4-0000-4000-8000-0000000000bb";
const REMASTER_DG: i64 = 90000001;
const REISSUE_DG: i64 = 90000002;

fn musicbrainz_release(id: &str, date: &str, catalogue_number: &str, tracks: usize) -> Value {
    let tracks: Vec<Value> = (1..=tracks)
        .map(|n| {
            json!({
                "id": format!("a1b2c3d4-0000-4000-9000-{:012}", n),
                "position": n,
                "number": n.to_string(),
                "title": format!("Track {n}"),
                "length": 200_000 + n,
                "recording": {
                    "id": format!("a1b2c3d4-0000-4000-a000-{:012}", n),
                    "title": format!("Track {n}"),
                    "length": 200_000 + n,
                },
            })
        })
        .collect();
    json!({
        "id": id,
        "title": "Yoake no Machi",
        "status": "Official",
        "date": date,
        "country": "JP",
        "barcode": UPC,
        "score": 100,
        "text-representation": {"language": "jpn", "script": "Latn"},
        "artist-credit": [{
            "name": "Mina Kurosawa",
            "joinphrase": "",
            "artist": {"id": ARTIST, "name": "Mina Kurosawa", "sort-name": "Kurosawa, Mina"},
        }],
        "label-info": [{
            "catalog-number": catalogue_number,
            "label": {"id": LABEL, "name": "Sunfield Records"},
        }],
        "media": [{
            "position": 1,
            "format": "CD",
            "track-count": tracks.len(),
            "tracks": tracks,
            "discs": [],
        }],
        "relations": [],
    })
}

fn musicbrainz_search(releases: &[Value]) -> Value {
    json!({
        "created": "2026-11-11T12:00:00.000Z",
        "count": releases.len(),
        "offset": 0,
        "releases": releases,
    })
}

fn discogs_release(id: i64, year: &str, catalogue_number: &str, tracks: usize) -> Value {
    let tracklist: Vec<Value> = (1..=tracks)
        .map(|n| json!({"position": n.to_string(), "type_": "track", "title": format!("Track {n} (Discogs)"), "duration": "3:20"}))
        .collect();
    json!({
        "id": id,
        "title": "Yoake No Machi",
        "artists": [{"id": 80000001, "name": "Mina Kurosawa", "anv": "", "join": ""}],
        "artists_sort": "Mina Kurosawa",
        "labels": [{"id": 70000001, "name": "Sunfield Records", "catno": catalogue_number}],
        "formats": [{"name": "CD", "qty": "1", "descriptions": ["Album"]}],
        "genres": ["Pop"],
        "styles": [],
        "country": "Japan",
        "released": format!("{year}-00-00"),
        "year": year.parse::<i64>().unwrap(),
        "identifiers": [{"type": "Barcode", "value": "0 012345 678905"}],
        "tracklist": tracklist,
        "notes": "",
        "uri": format!("https://www.discogs.com/release/{id}"),
        "status": "Accepted",
    })
}

fn discogs_result(id: i64, year: &str, catalogue_number: &str) -> Value {
    json!({
        "id": id,
        "type": "release",
        "title": "Mina Kurosawa - Yoake No Machi",
        "country": "Japan",
        "year": year,
        "format": ["CD", "Album"],
        "label": ["Sunfield Records"],
        "catno": catalogue_number,
        "barcode": ["0 012345 678905"],
        "genre": ["Pop"],
        "style": [],
        "thumb": "",
        "uri": format!("/release/{id}"),
        "master_id": 0,
    })
}

fn discogs_search(results: &[Value]) -> Value {
    json!({
        "pagination": {"page": 1, "pages": 1, "per_page": 25, "items": results.len(), "urls": {}},
        "results": results,
    })
}

// --- Setup ---

struct Setup {
    musicbrainz: FakeMusicBrainz,
    discogs: FakeDiscogs,
    browser: Browser,
    /// A Collection linked to [`TOKEN`]'s Discogs account.
    collection: i64,
}

/// Fakes serving both pressings, and a browser signed in to an app asking
/// them, with a Collection linked to Discogs. The fakes have forgotten the
/// requests linking made.
async fn setup(pool: &PgPool) -> Setup {
    setup_with(pool, |_, _| {}).await
}

/// [`setup`], with `change` changing the app's state before the app is
/// built, such as giving it a client that gives up sooner.
async fn setup_with(pool: &PgPool, change: impl FnOnce(&mut AppState, &FakeDiscogs)) -> Setup {
    let musicbrainz = FakeMusicBrainz::start().await;
    let discogs = FakeDiscogs::start().await;
    musicbrainz.serve(
        "/ws/2/release",
        musicbrainz_search(&[
            musicbrainz_release(REMASTER, "2018-03-07", "SFCD-2201", 2),
            musicbrainz_release(REISSUE, "2008-05-01", "SFCD-1150", 3),
        ]),
    );
    musicbrainz.serve(
        &format!("/ws/2/release/{REMASTER}"),
        musicbrainz_release(REMASTER, "2018-03-07", "SFCD-2201", 2),
    );
    musicbrainz.serve(
        &format!("/ws/2/release/{REISSUE}"),
        musicbrainz_release(REISSUE, "2008-05-01", "SFCD-1150", 3),
    );
    discogs.serve(
        "/database/search",
        discogs_search(&[
            discogs_result(REMASTER_DG, "2018", "SFCD-2201"),
            discogs_result(REISSUE_DG, "2008", "SFCD-1150"),
        ]),
    );
    discogs.serve(
        &format!("/releases/{REMASTER_DG}"),
        discogs_release(REMASTER_DG, "2018", "SFCD-2201", 2),
    );
    discogs.serve(
        &format!("/releases/{REISSUE_DG}"),
        discogs_release(REISSUE_DG, "2008", "SFCD-1150", 3),
    );
    let mut state = support::state(pool.clone());
    state.musicbrainz = musicbrainz.client();
    state.discogs = discogs.client();
    state.secret_key = Some(SecretKey::generate());
    change(&mut state, &discogs);
    let mut browser = Browser::new(router(state));
    browser
        .cookies
        .insert(session::COOKIE.to_owned(), sign_in(pool).await);
    let collection = collection(&mut browser, "Sam's CDs").await;
    let linked = browser
        .put(
            &format!("/api/collections/{collection}/discogs"),
            json!({"token": TOKEN}),
        )
        .await;
    assert_eq!(linked.status, StatusCode::OK, "{:?}", linked.body);
    musicbrainz.clear_requests();
    discogs.clear_requests();
    Setup {
        musicbrainz,
        discogs,
        browser,
        collection,
    }
}

async fn sign_in(pool: &PgPool) -> String {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "sam".to_owned(),
            name: "Sam".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap()
}

async fn collection(browser: &mut Browser, name: &str) -> i64 {
    let created = browser
        .post("/api/collections", Some(json!({"name": name})))
        .await;
    assert_eq!(created.status, StatusCode::CREATED, "{:?}", created.body);
    created.body["id"].as_i64().unwrap()
}

/// `GET /api/barcodes/{barcode}`, the Releases with the barcode itself.
async fn look_up(browser: &mut Browser, barcode: &str, collection: i64) -> Value {
    look_up_on(browser, "", barcode, collection).await
}

/// `GET /api/barcodes/{barcode}/{source}` (`source` with its leading `/`,
/// or empty for the Releases with the barcode), which must answer 200.
async fn look_up_on(browser: &mut Browser, source: &str, barcode: &str, collection: i64) -> Value {
    let response = asked(browser, source, barcode, collection).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body
}

async fn asked(browser: &mut Browser, source: &str, barcode: &str, collection: i64) -> Response {
    browser
        .get(&format!(
            "/api/barcodes/{barcode}{source}?collection_id={collection}"
        ))
        .await
}

const MUSICBRAINZ: &str = "/musicbrainz";
const DISCOGS: &str = "/discogs";

async fn add(browser: &mut Browser, body: Value) -> Response {
    browser.post("/api/copies/add", Some(body)).await
}

async fn added(browser: &mut Browser, body: Value) -> Value {
    let response = add(browser, body).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

fn ids(candidates: &Value) -> Vec<Value> {
    candidates["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["id"].clone())
        .collect()
}

async fn release_count(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM releases")
        .fetch_one(pool)
        .await
        .unwrap()
}

// --- Looking up ---

#[sqlx::test]
async fn a_barcode_finds_candidates_from_both_sources(pool: PgPool) {
    let Setup {
        musicbrainz,
        discogs,
        mut browser,
        collection,
    } = setup(&pool).await;

    let barcode = "0%2012345-67890%205";
    let found = look_up(&mut browser, barcode, collection).await;
    assert_eq!(found["barcode"], UPC);
    assert_eq!(found["forms"], json!([UPC, EAN]));
    assert_eq!(found["releases"], json!([]));
    // Discurator's own Releases are looked up without asking either source.
    assert!(musicbrainz.requests().is_empty());
    assert!(discogs.requests().is_empty());

    let found = look_up_on(&mut browser, MUSICBRAINZ, barcode, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER), json!(REISSUE)]);
    assert_eq!(found["truncated"], false);
    assert_eq!(found["candidates"][0]["score"], 100);
    assert_eq!(found["releases"], json!([]));
    assert!(discogs.requests().is_empty());
    // Discogs answers both forms the same: each release once.
    let found = look_up_on(&mut browser, DISCOGS, barcode, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER_DG), json!(REISSUE_DG)]);
    assert_eq!(found["releases"], json!([]));

    // MusicBrainz is asked once, for either form; Discogs once per form,
    // with the Collection's token.
    let asked = musicbrainz.requests();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].query["query"],
        format!("barcode:{UPC} OR barcode:{EAN}")
    );
    let asked = discogs.requests();
    let barcodes: Vec<&str> = asked
        .iter()
        .map(|request| request.query["barcode"].as_str())
        .collect();
    assert_eq!(barcodes, [UPC, EAN]);
    assert!(
        asked
            .iter()
            .all(|request| request.token.as_deref() == Some(TOKEN))
    );
}

#[sqlx::test]
async fn what_isnt_a_barcode_is_refused(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    for source in ["", MUSICBRAINZ, DISCOGS] {
        for bad in ["12AB45678905", "1234", "123456789012345"] {
            let response = asked(&mut browser, source, bad, collection).await;
            assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
        }
        let response = browser.get(&format!("/api/barcodes/{UPC}{source}")).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
        let response = asked(&mut browser, source, UPC, 999).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    assert!(musicbrainz.requests().is_empty());
}

#[sqlx::test]
async fn a_busy_source_holds_up_only_itself(pool: PgPool) {
    let Setup {
        musicbrainz,
        discogs,
        mut browser,
        collection,
    } = setup(&pool).await;

    // MusicBrainz busy past its retries is a 503, and Discogs answers as
    // ever.
    musicbrainz.busy_for(100, None);
    let response = asked(&mut browser, MUSICBRAINZ, UPC, collection).await;
    assert_error(&response, StatusCode::SERVICE_UNAVAILABLE, "busy");
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains("MusicBrainz is busy"), "{message}");
    let found = look_up_on(&mut browser, DISCOGS, UPC, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER_DG), json!(REISSUE_DG)]);

    // Asking MusicBrainz again doesn't ask Discogs.
    musicbrainz.busy_for(0, None);
    discogs.clear_requests();
    let found = look_up_on(&mut browser, MUSICBRAINZ, UPC, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER), json!(REISSUE)]);
    assert!(discogs.requests().is_empty());

    // And the other way round: Discogs limiting requests.
    discogs.limited_for(100);
    musicbrainz.clear_requests();
    let response = asked(&mut browser, DISCOGS, UPC, collection).await;
    assert_error(&response, StatusCode::SERVICE_UNAVAILABLE, "busy");
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains("Discogs is limiting requests"),
        "{message}"
    );
    assert!(musicbrainz.requests().is_empty());
}

#[sqlx::test]
async fn a_source_that_doesnt_answer_in_time_has_timed_out(pool: PgPool) {
    let Setup {
        discogs,
        mut browser,
        collection,
        ..
    } = setup_with(&pool, |state, discogs| {
        state.discogs = Discogs::new(discogs_settings(discogs, Duration::from_millis(300)));
    })
    .await;
    let _held = discogs.pause("/database/search");

    let response = asked(&mut browser, DISCOGS, UPC, collection).await;
    assert_error(&response, StatusCode::GATEWAY_TIMEOUT, "timed_out");
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains("Discogs didn't answer in time"),
        "{message}"
    );
    let found = look_up_on(&mut browser, MUSICBRAINZ, UPC, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER), json!(REISSUE)]);
}

/// The fake's client settings, giving up on a request after `timeout`.
fn discogs_settings(
    discogs: &FakeDiscogs,
    timeout: Duration,
) -> discurator_server::discogs::Settings {
    discurator_server::discogs::Settings {
        timeout,
        ..discogs.settings()
    }
}

#[sqlx::test]
async fn a_source_that_fails_is_told_apart_from_a_busy_one(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    // An answer that isn't a search's.
    musicbrainz.serve("/ws/2/release", json!({"releases": "none"}));

    let response = asked(&mut browser, MUSICBRAINZ, UPC, collection).await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(response.body["message"], "MusicBrainz failed");
    let found = look_up_on(&mut browser, DISCOGS, UPC, collection).await;
    assert_eq!(ids(&found), [json!(REMASTER_DG), json!(REISSUE_DG)]);
}

#[sqlx::test]
async fn discogs_needs_the_collections_own_token(pool: PgPool) {
    let Setup {
        discogs,
        mut browser,
        ..
    } = setup(&pool).await;
    // Another Collection is linked, but not this one.
    let unlinked = collection(&mut browser, "Alex's CDs").await;

    let found = look_up_on(&mut browser, MUSICBRAINZ, UPC, unlinked).await;
    assert_eq!(ids(&found), [json!(REMASTER), json!(REISSUE)]);
    let response = asked(&mut browser, DISCOGS, UPC, unlinked).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains("Alex's CDs isn't linked to a Discogs account"),
        "{message}"
    );
    assert!(discogs.requests().is_empty());

    // Adding from Discogs to it can't be done either; from MusicBrainz can.
    let response = add(
        &mut browser,
        json!({"collection_id": unlinked, "musicbrainz_id": REMASTER, "discogs_id": REMASTER_DG}),
    )
    .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert_eq!(release_count(&pool).await, 0);
    added(
        &mut browser,
        json!({"collection_id": unlinked, "musicbrainz_id": REMASTER}),
    )
    .await;
}

// --- Adding ---

#[sqlx::test]
async fn one_candidate_from_each_source_makes_one_release(pool: PgPool) {
    let Setup {
        mut browser,
        collection,
        ..
    } = setup(&pool).await;

    let body = added(
        &mut browser,
        json!({
            "collection_id": collection,
            "musicbrainz_id": REMASTER,
            "discogs_id": REMASTER_DG,
            "sleeve_condition": "NM",
            "sleeve_type": "Jewel case",
            "discs": [{"position": 1, "media_condition": "VG+"}],
        }),
    )
    .await;
    assert_eq!(body["release_created"], true);
    assert_eq!(body["linked"], json!(["musicbrainz", "discogs"]));
    let copy = &body["copy"];
    assert_eq!(copy["collection_id"], collection);
    assert_eq!(copy["sleeve_condition"], "NM");
    assert_eq!(copy["media_condition"], "VG+");
    assert_eq!(copy["discs"][0]["media_condition"], "VG+");
    let release = &copy["release"];
    assert_eq!(release["musicbrainz_id"], REMASTER);
    assert_eq!(release["discogs_id"], REMASTER_DG);
    // The fields are MusicBrainz's.
    assert_eq!(release["title"]["original"], "Yoake no Machi");
    assert_eq!(release["catalogue_number"], "SFCD-2201");
    assert_eq!(release["track_count"], 2);

    // Both documents are kept; the fields were pulled from MusicBrainz's.
    let release_id = release["id"].as_i64().unwrap();
    let snapshots = browser
        .get(&format!("/api/releases/{release_id}/snapshots"))
        .await;
    let mut sources: Vec<(String, String)> = snapshots.body["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|snapshot| {
            (
                snapshot["source"].as_str().unwrap().to_owned(),
                snapshot["external_id"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    sources.sort();
    assert_eq!(
        sources,
        [
            ("discogs".to_owned(), REMASTER_DG.to_string()),
            ("musicbrainz".to_owned(), REMASTER.to_owned()),
        ]
    );
    let diff = browser
        .get(&format!("/api/releases/{release_id}/pull/musicbrainz"))
        .await;
    assert_eq!(diff.status, StatusCode::OK, "{:?}", diff.body);
    let title = diff.body["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|field| field["field"] == "title")
        .unwrap()
        .clone();
    assert_eq!(title["pulled"]["source"], "musicbrainz", "{title}");
}

#[sqlx::test]
async fn fields_can_come_from_discogs(pool: PgPool) {
    let Setup {
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    let body = added(
        &mut browser,
        json!({
            "collection_id": collection,
            "musicbrainz_id": REMASTER,
            "discogs_id": REMASTER_DG,
            "fields_from": "discogs",
        }),
    )
    .await;
    assert_eq!(body["linked"], json!(["discogs", "musicbrainz"]));
    let release = &body["copy"]["release"];
    assert_eq!(release["title"]["original"], "Yoake No Machi");
    assert_eq!(release["musicbrainz_id"], REMASTER);
    assert_eq!(release["barcode"], EAN);

    let response = add(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REISSUE, "fields_from": "discogs"}),
    )
    .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
}

#[sqlx::test]
async fn an_existing_release_is_reused_and_comes_first(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    let first = added(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REISSUE}),
    )
    .await;
    let release_id = first["copy"]["release"]["id"].clone();
    assert_eq!(first["linked"], json!(["musicbrainz"]));

    // It has the barcode, MusicBrainz's lookup has it as linked to its
    // candidate, and puts that candidate first.
    let found = look_up(&mut browser, UPC, collection).await;
    let releases = found["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["release"]["id"], release_id);
    assert_eq!(releases[0]["matched_by"], json!(["barcode"]));
    let found = look_up_on(&mut browser, MUSICBRAINZ, UPC, collection).await;
    let releases = found["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["release"]["id"], release_id);
    assert_eq!(releases[0]["matched_by"], json!(["musicbrainz"]));
    assert_eq!(releases[0]["copies"].as_array().unwrap().len(), 1);
    assert_eq!(releases[0]["copies"][0]["collection_id"], collection);
    assert_eq!(ids(&found), [json!(REISSUE), json!(REMASTER)]);
    assert_eq!(found["candidates"][0]["release_id"], release_id);
    assert_eq!(found["candidates"][1]["release_id"], Value::Null);
    // Discogs' candidates aren't linked to it yet.
    let found = look_up_on(&mut browser, DISCOGS, UPC, collection).await;
    assert_eq!(found["releases"], json!([]));

    // Picking the same MusicBrainz release, and its Discogs one, adds a
    // second Copy of it and links it to Discogs too, without fetching
    // MusicBrainz again.
    musicbrainz.clear_requests();
    let second = added(
        &mut browser,
        json!({
            "collection_id": collection,
            "musicbrainz_id": REISSUE,
            "discogs_id": REISSUE_DG,
            "discs": [{"position": 1, "media_condition": "G"}],
        }),
    )
    .await;
    assert_eq!(second["release_created"], false);
    assert_eq!(second["linked"], json!(["discogs"]));
    assert_eq!(second["copy"]["release"]["id"], release_id);
    assert_eq!(second["copy"]["release"]["discogs_id"], REISSUE_DG);
    assert!(musicbrainz.requests().is_empty());
    assert_eq!(release_count(&pool).await, 1);

    // Now matched by Discogs too, with two Copies.
    let found = look_up_on(&mut browser, DISCOGS, UPC, collection).await;
    let releases = found["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["release"]["id"], release_id);
    assert_eq!(releases[0]["matched_by"], json!(["discogs"]));
    assert_eq!(releases[0]["copies"].as_array().unwrap().len(), 2);
    assert_eq!(ids(&found), [json!(REISSUE_DG), json!(REMASTER_DG)]);

    // And by its id.
    let third = added(
        &mut browser,
        json!({"collection_id": collection, "release_id": release_id}),
    )
    .await;
    assert_eq!(third["release_created"], false);
    assert_eq!(third["linked"], json!([]));
    assert_eq!(release_count(&pool).await, 1);
}

#[sqlx::test]
async fn a_release_typed_in_with_the_barcode_is_found(pool: PgPool) {
    let Setup {
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Mina Kurosawa", "variants": []}, "sort_name": "Kurosawa, Mina"})),
        )
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{:?}", artist.body);
    let release = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Yoake no Machi", "variants": []},
                "artist_credit": {"entries": [{"artist_id": artist.body["id"]}]},
                "barcode": "0 12345 67890 5",
                "media": [],
            })),
        )
        .await;
    assert_eq!(release.status, StatusCode::CREATED, "{:?}", release.body);

    // Typed without its leading zero.
    let found = look_up(&mut browser, "12345678905", collection).await;
    let releases = found["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0]["release"]["id"], release.body["id"]);
    assert_eq!(releases[0]["matched_by"], json!(["barcode"]));
    assert_eq!(releases[0]["copies"], json!([]));
}

#[sqlx::test]
async fn releases_linked_apart_are_not_joined(pool: PgPool) {
    let Setup {
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    added(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REMASTER}),
    )
    .await;
    added(
        &mut browser,
        json!({"collection_id": collection, "discogs_id": REMASTER_DG}),
    )
    .await;
    assert_eq!(release_count(&pool).await, 2);
    let response = add(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REMASTER, "discogs_id": REMASTER_DG}),
    )
    .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains("different Releases"), "{message}");

    // A Release linked to one Discogs release isn't linked to another.
    let response = add(
        &mut browser,
        json!({"collection_id": collection, "discogs_id": REMASTER_DG, "musicbrainz_id": REISSUE}),
    )
    .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    let response = add(
        &mut browser,
        json!({"collection_id": collection, "discogs_id": REISSUE_DG, "musicbrainz_id": REISSUE}),
    )
    .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains(&format!(
            "is linked to Discogs release {REMASTER_DG}, not {REISSUE_DG}"
        )),
        "{message}"
    );
}

#[sqlx::test]
async fn a_copy_that_cant_be_added_leaves_no_release(pool: PgPool) {
    let Setup {
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    // The remaster has one Medium.
    let response = add(
        &mut browser,
        json!({
            "collection_id": collection,
            "musicbrainz_id": REMASTER,
            "discs": [{"position": 2, "media_condition": "NM"}],
        }),
    )
    .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    assert_eq!(release_count(&pool).await, 0);

    for bad in [
        json!({"collection_id": collection}),
        json!({"collection_id": collection, "musicbrainz_id": REMASTER, "location_id": 999}),
        json!({"collection_id": 999, "musicbrainz_id": REMASTER}),
        json!({"collection_id": collection, "discogs_id": -1}),
        json!({"collection_id": collection, "musicbrainz_id": REMASTER, "discs": [{"position": 0}]}),
        json!({"collection_id": collection, "musicbrainz_id": REMASTER, "discs": [{"position": 1}, {"position": 1}]}),
        json!({"collection_id": collection, "release_id": 999}),
    ] {
        let response = add(&mut browser, bad.clone()).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    let response = add(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": "a1b2c3d4-0000-4000-8000-0000000000ff"}),
    )
    .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(release_count(&pool).await, 0);
}

#[sqlx::test]
async fn two_adds_at_once_make_one_release(pool: PgPool) {
    let Setup {
        discogs,
        browser,
        collection,
        ..
    } = setup(&pool).await;
    // Both requests have checked that no Release is linked when they fetch
    // the release, and wait there.
    let path = format!("/releases/{REISSUE_DG}");
    let pause = discogs.pause(&path);
    let mut first = Browser::new(browser.app.clone());
    first.cookies.clone_from(&browser.cookies);
    let mut second = Browser::new(browser.app.clone());
    second.cookies.clone_from(&browser.cookies);
    let body = json!({"collection_id": collection, "discogs_id": REISSUE_DG});
    let (one, two, ()) = tokio::join!(
        add(&mut first, body.clone()),
        add(&mut second, body.clone()),
        async {
            tokio::time::timeout(Duration::from_secs(10), async {
                while discogs
                    .requests()
                    .iter()
                    .filter(|request| request.path == path)
                    .count()
                    < 2
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("both requests fetch the release");
            pause.resume();
        }
    );
    assert_eq!(one.status, StatusCode::CREATED, "{:?}", one.body);
    assert_eq!(two.status, StatusCode::CREATED, "{:?}", two.body);
    assert_eq!(release_count(&pool).await, 1);
    let created: Vec<&Value> = [&one.body, &two.body]
        .into_iter()
        .map(|body| &body["release_created"])
        .collect();
    assert!(created.contains(&&json!(true)) && created.contains(&&json!(false)));
    assert_eq!(
        one.body["copy"]["release"]["id"],
        two.body["copy"]["release"]["id"]
    );
}

/// Missing parts, set while adding (#945): only parts the Release comes
/// with, a Release made for it checked as made, none for a Digital Copy.
#[sqlx::test]
async fn a_copy_is_added_missing_what_its_release_comes_with(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        collection,
        ..
    } = setup(&pool).await;
    // A Release made from MusicBrainz that says nothing of an obi.
    let response = add(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REMASTER, "missing_parts": ["obi"]}),
    )
    .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    assert_eq!(
        response.body["message"],
        "its Release doesn't come with an obi, so the Copy can't be missing it"
    );
    assert_eq!(release_count(&pool).await, 0);

    // One whose packaging is a slipcase comes with one, as made.
    let mut slipcased = musicbrainz_release(REISSUE, "2008-05-01", "SFCD-1150", 3);
    slipcased["packaging"] = json!("Slipcase");
    musicbrainz.serve(&format!("/ws/2/release/{REISSUE}"), slipcased);
    let made = added(
        &mut browser,
        json!({"collection_id": collection, "musicbrainz_id": REISSUE, "missing_parts": ["slipcase"]}),
    )
    .await;
    assert_eq!(made["release_created"], true);
    assert_eq!(made["copy"]["missing_parts"], json!(["slipcase"]));

    // An existing Release that comes with an obi and a slipcase.
    let release = made["copy"]["release"]["id"].as_i64().unwrap();
    sqlx::query("UPDATE releases SET comes_with = '{obi,slipcase}' WHERE id = $1")
        .bind(release)
        .execute(&pool)
        .await
        .unwrap();
    let copy = added(
        &mut browser,
        json!({"collection_id": collection, "release_id": release, "missing_parts": ["obi", "obi"]}),
    )
    .await;
    assert_eq!(copy["copy"]["missing_parts"], json!(["obi"]));
    let id = copy["copy"]["id"].as_i64().unwrap();
    let read = browser.get(&format!("/api/copies/{id}")).await;
    assert_eq!(read.body["missing_parts"], json!(["obi"]));

    // A Digital Copy has none.
    let response = add(
        &mut browser,
        json!({
            "kind": "digital",
            "collection_id": collection,
            "release_id": release,
            "missing_parts": ["obi"],
        }),
    )
    .await;
    assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    assert_eq!(
        response.body["message"],
        "a Digital Copy has no missing parts"
    );
}
