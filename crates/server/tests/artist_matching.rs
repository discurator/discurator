//! A pull matching an Artist from the other source before making one (#399):
//! MusicBrainz says which artist a Discogs ID is, and which Discogs artist a
//! MusicBrainz artist links to. Both sources are faked.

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

/// The Wall • Experience Edition on Discogs, credited to Pink Floyd only.
const DISCOGS_RELEASE: i64 = 3511043;
/// The Wall on MusicBrainz, credited to Pink Floyd only.
const MUSICBRAINZ_RELEASE: &str = "d4611812-e7cd-42bf-885a-b1cea9fd52bc";
/// Pink Floyd on each.
const DISCOGS_ARTIST: i64 = 45467;
const MUSICBRAINZ_ARTIST: &str = "83d91898-7763-47d7-b03b-b92132375c47";

struct Setup {
    musicbrainz: FakeMusicBrainz,
    _discogs: FakeDiscogs,
    browser: Browser,
}

/// Both sources faked, and a browser signed in with a Collection linked to
/// the fake Discogs' account, which a Discogs import needs.
async fn setup(pool: &PgPool) -> Setup {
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
    let collection = ok(browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await);
    ok(browser
        .put(
            &format!("/api/collections/{}/discogs", collection["id"]),
            json!({"token": TOKEN}),
        )
        .await);
    musicbrainz.clear_requests();
    Setup {
        musicbrainz,
        _discogs: discogs,
        browser,
    }
}

fn ok(response: Response) -> Value {
    assert!(
        response.status.is_success(),
        "{:?} {:?}",
        response.status,
        response.body
    );
    response.body
}

async fn artist(browser: &mut Browser, body: Value) -> Value {
    let response = browser.post("/api/artists", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// Import the source's release; the Release's credited Artist's id.
async fn import(browser: &mut Browser, source: &str, id: &str) -> i64 {
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": source, "external_id": id})),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["release"]["artist_credit"]["entries"][0]["artist"]["id"]
        .as_i64()
        .unwrap()
}

async fn all_artists(browser: &mut Browser) -> Vec<Value> {
    ok(browser.get("/api/artists?limit=200").await)["artists"]
        .as_array()
        .unwrap()
        .clone()
}

/// MusicBrainz's answer for Pink Floyd's Discogs page.
fn discogs_page_of(artists: &[&str]) -> Value {
    json!({
        "id": "6a9a4f3e-0000-4000-8000-000000000001",
        "resource": format!("https://www.discogs.com/artist/{DISCOGS_ARTIST}"),
        "relations": artists.iter().map(|id| json!({
            "type": "discogs",
            "target-type": "artist",
            "direction": "backward",
            "artist": {"id": id, "name": "Pink Floyd"},
        })).collect::<Vec<_>>(),
    })
}

/// MusicBrainz's answer for Pink Floyd with its URL relations.
fn artist_with_discogs(ids: &[i64]) -> Value {
    let mut relations: Vec<Value> = ids
        .iter()
        .map(|id| {
            json!({
                "type": "discogs",
                "target-type": "url",
                "url": {"resource": format!("https://www.discogs.com/artist/{id}"), "id": "6a9a4f3e-0000-4000-8000-000000000002"},
            })
        })
        .collect();
    relations.push(json!({
        "type": "wikidata",
        "target-type": "url",
        "url": {"resource": "https://www.wikidata.org/wiki/Q2306", "id": "6a9a4f3e-0000-4000-8000-000000000003"},
    }));
    json!({"id": MUSICBRAINZ_ARTIST, "name": "Pink Floyd", "relations": relations})
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_discogs_import_finds_the_artist_by_its_musicbrainz_id(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    let existing = artist(
        &mut browser,
        json!({"name": {"original": "Pink Floyd"}, "musicbrainz_id": MUSICBRAINZ_ARTIST}),
    )
    .await;
    // Creating it linked fetches its Snapshot (#867), after the save (#922).
    musicbrainz
        .wait_for(&format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"))
        .await;
    musicbrainz.clear_requests();
    musicbrainz.serve_url(
        &format!("https://www.discogs.com/artist/{DISCOGS_ARTIST}"),
        discogs_page_of(&[MUSICBRAINZ_ARTIST]),
    );

    let credited = import(&mut browser, "discogs", &DISCOGS_RELEASE.to_string()).await;
    assert_eq!(credited, existing["id"]);
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 1, "{artists:?}");
    assert_eq!(artists[0]["discogs_id"], DISCOGS_ARTIST);
    assert_eq!(artists[0]["musicbrainz_id"], MUSICBRAINZ_ARTIST);
    assert_eq!(artists[0]["revision"], 2);

    let asked = musicbrainz.requests();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].path, "/ws/2/url");
    assert_eq!(
        asked[0].query["resource"],
        format!("https://www.discogs.com/artist/{DISCOGS_ARTIST}")
    );
    assert_eq!(asked[0].query["inc"], "artist-rels");

    // Linked now, so another import asks MusicBrainz nothing.
    musicbrainz.clear_requests();
    let release = first_release(&mut browser).await;
    let deleted = browser.delete(&format!("/api/releases/{release}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{:?}", deleted.body);
    import(&mut browser, "discogs", &DISCOGS_RELEASE.to_string()).await;
    assert_eq!(musicbrainz.requests().len(), 0);
}

async fn first_release(browser: &mut Browser) -> i64 {
    ok(browser.get("/api/releases").await)["releases"][0]["id"]
        .as_i64()
        .unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_musicbrainz_import_finds_the_artist_by_its_discogs_id(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    let existing = artist(
        &mut browser,
        json!({"name": {"original": "Pink Floyd"}, "discogs_id": DISCOGS_ARTIST}),
    )
    .await;
    musicbrainz.serve(
        &format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"),
        artist_with_discogs(&[DISCOGS_ARTIST]),
    );

    let credited = import(&mut browser, "musicbrainz", MUSICBRAINZ_RELEASE).await;
    assert_eq!(credited, existing["id"]);
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 1, "{artists:?}");
    assert_eq!(artists[0]["musicbrainz_id"], MUSICBRAINZ_ARTIST);
    assert_eq!(artists[0]["discogs_id"], DISCOGS_ARTIST);
    let lookups: Vec<_> = musicbrainz
        .requests()
        .into_iter()
        .filter(|request| request.path.starts_with("/ws/2/artist/"))
        .collect();
    assert_eq!(lookups.len(), 1);
    assert_eq!(lookups[0].query["inc"], "url-rels");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_new_artist_gets_both_ids(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    musicbrainz.serve(
        &format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"),
        artist_with_discogs(&[DISCOGS_ARTIST]),
    );
    import(&mut browser, "musicbrainz", MUSICBRAINZ_RELEASE).await;
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 1, "{artists:?}");
    assert_eq!(artists[0]["musicbrainz_id"], MUSICBRAINZ_ARTIST);
    assert_eq!(artists[0]["discogs_id"], DISCOGS_ARTIST);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_discogs_relations_are_not_guessed_between(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    let existing = artist(
        &mut browser,
        json!({"name": {"original": "Pink Floyd"}, "discogs_id": DISCOGS_ARTIST}),
    )
    .await;
    musicbrainz.serve(
        &format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"),
        artist_with_discogs(&[DISCOGS_ARTIST, 999001]),
    );
    let credited = import(&mut browser, "musicbrainz", MUSICBRAINZ_RELEASE).await;
    assert_ne!(credited, existing["id"]);
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 2, "{artists:?}");
    let made = artists.iter().find(|a| a["id"] == credited).unwrap();
    assert_eq!(made["musicbrainz_id"], MUSICBRAINZ_ARTIST);
    assert_eq!(made["discogs_id"], Value::Null);
    let untouched = artists.iter().find(|a| a["id"] == existing["id"]).unwrap();
    assert_eq!(*untouched, existing);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_musicbrainz_artists_for_a_discogs_page_are_not_guessed_between(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    let existing = artist(
        &mut browser,
        json!({"name": {"original": "Pink Floyd"}, "musicbrainz_id": MUSICBRAINZ_ARTIST}),
    )
    .await;
    // Creating it linked fetches its Snapshot (#867), after the save (#922).
    musicbrainz
        .wait_for(&format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"))
        .await;
    musicbrainz.clear_requests();
    musicbrainz.serve_url(
        &format!("https://www.discogs.com/artist/{DISCOGS_ARTIST}"),
        discogs_page_of(&[MUSICBRAINZ_ARTIST, "0a1b2c3d-1111-4222-8333-444455556666"]),
    );
    let credited = import(&mut browser, "discogs", &DISCOGS_RELEASE.to_string()).await;
    assert_ne!(credited, existing["id"]);
    assert_eq!(all_artists(&mut browser).await.len(), 2);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_pull_goes_on_when_musicbrainz_is_down(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    let existing = artist(
        &mut browser,
        json!({"name": {"original": "Pink Floyd"}, "musicbrainz_id": MUSICBRAINZ_ARTIST}),
    )
    .await;
    // Creating it linked fetches its Snapshot (#867), after the save (#922).
    musicbrainz
        .wait_for(&format!("/ws/2/artist/{MUSICBRAINZ_ARTIST}"))
        .await;
    musicbrainz.clear_requests();
    musicbrainz.busy_for(100, None);
    let credited = import(&mut browser, "discogs", &DISCOGS_RELEASE.to_string()).await;
    // Made as it was before #399: a second Artist, left to the suggestions.
    assert_ne!(credited, existing["id"]);
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 2);
    let made = artists.iter().find(|a| a["id"] == credited).unwrap();
    assert_eq!(made["discogs_id"], DISCOGS_ARTIST);
    assert_eq!(made["musicbrainz_id"], Value::Null);
    assert!(!musicbrainz.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_musicbrainz_doesnt_know_is_made_as_before(pool: PgPool) {
    let Setup {
        musicbrainz,
        mut browser,
        ..
    } = setup(&pool).await;
    // No URL served: MusicBrainz answers 404 for the Discogs page.
    import(&mut browser, "discogs", &DISCOGS_RELEASE.to_string()).await;
    let artists = all_artists(&mut browser).await;
    assert_eq!(artists.len(), 1);
    assert_eq!(artists[0]["discogs_id"], DISCOGS_ARTIST);
    assert_eq!(artists[0]["musicbrainz_id"], Value::Null);
    assert_eq!(musicbrainz.requests().len(), 1);
}
