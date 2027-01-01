//! Suggested links for Releases (ADR 0014, #697): the Link search against
//! both fakes, with hand-written documents, then reviewing, linking and
//! undoing what it found.

use crate::support;

use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    AppState,
    auth::{self, Identity, User, session},
    personal_tokens::{self, Scopes},
    router,
    secret_key::SecretKey,
    suggested_links::search,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    fake_discogs::{FakeDiscogs, TOKEN},
    fake_musicbrainz::FakeMusicBrainz,
};

const ARTIST: &str = "Example Artist";
const MB_ARTIST: &str = "6a9a4f3e-0000-4000-8000-00000000a000";

/// MusicBrainz releases, made up.
const MB_A: &str = "6a9a4f3e-0000-4000-8000-00000000000a";
const MB_B: &str = "6a9a4f3e-0000-4000-8000-00000000000b";
const MB_C: &str = "6a9a4f3e-0000-4000-8000-00000000000c";
const MB_D: &str = "6a9a4f3e-0000-4000-8000-00000000000d";
const MB_E: &str = "6a9a4f3e-0000-4000-8000-00000000000e";
const MB_F: &str = "6a9a4f3e-0000-4000-8000-00000000000f";
const MB_G: &str = "6a9a4f3e-0000-4000-8000-000000000010";
const MB_H: &str = "6a9a4f3e-0000-4000-8000-000000000011";

/// A disc ID of Release C's, which MusicBrainz knows on one release.
const DISC_C: &str = "exampleDiscIdCCCCCCCCCCCCCC-";

/// Two Media of two and one Tracks.
const TRACKS: &[&[i64]] = &[&[200_000, 180_000], &[60_000]];

struct Setup {
    musicbrainz: FakeMusicBrainz,
    discogs: FakeDiscogs,
    state: AppState,
    user: User,
    browser: Browser,
    artist_id: i64,
}

/// Both sources faked and a browser signed in, with a Collection linked to
/// the fake Discogs' account unless `discogs` is false.
async fn setup(pool: &PgPool, discogs_account: bool) -> Setup {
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
    let mut browser = Browser::new(router(state.clone()));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    if discogs_account {
        let collection = ok(browser
            .post("/api/collections", Some(json!({"name": "CDs"})))
            .await);
        ok(browser
            .put(
                &format!("/api/collections/{}/discogs", collection["id"]),
                json!({"token": TOKEN}),
            )
            .await);
    }
    let artist = browser
        .post("/api/artists", Some(json!({"name": {"original": ARTIST}})))
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{:?}", artist.body);
    musicbrainz.clear_requests();
    discogs.clear_requests();
    Setup {
        musicbrainz,
        discogs,
        state,
        user,
        browser,
        artist_id: artist.body["id"].as_i64().unwrap(),
    }
}

#[track_caller]
fn ok(response: Response) -> Value {
    assert!(
        response.status.is_success(),
        "{:?} {:?}",
        response.status,
        response.body
    );
    response.body
}

/// A Release of `ARTIST`'s, with `TRACKS` and the fields in `extra`.
async fn release(setup: &mut Setup, title: &str, extra: Value) -> i64 {
    let media: Vec<Value> = TRACKS
        .iter()
        .zip(1..)
        .map(|(lengths, position)| {
            json!({
                "position": position,
                "format": "cd",
                "disc_ids": if position == 1 { extra.get("disc_ids").cloned().unwrap_or(json!([])) } else { json!([]) },
                "tracks": lengths.iter().zip(1..).map(|(length, n)| json!({
                    "position": n, "title": {"original": format!("Track {n}")}, "length_ms": length,
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let mut body = json!({
        "title": {"original": title},
        "artist_credit": {"entries": [{"artist_id": setup.artist_id}]},
        "media": media,
    });
    for (key, value) in extra.as_object().unwrap() {
        if key != "disc_ids" {
            body[key] = value.clone();
        }
    }
    let response = setup.browser.post("/api/releases", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

/// A MusicBrainz release as a whole lookup answers it.
fn mb_release(id: &str, title: &str, barcode: Option<&str>, tracks: &[&[i64]]) -> Value {
    json!({
        "id": id,
        "title": title,
        "status": "Official",
        "country": "JP",
        "date": "2001-02-03",
        "barcode": barcode,
        "artist-credit": [{"name": ARTIST, "joinphrase": "",
                           "artist": {"id": MB_ARTIST, "name": ARTIST, "sort-name": "Artist, Example"}}],
        "label-info": [],
        "media": tracks.iter().zip(1..).map(|(lengths, position)| json!({
            "position": position,
            "format": "CD",
            "track-count": lengths.len(),
            "tracks": lengths.iter().zip(1..).map(|(length, n)| json!({
                "id": format!("6a9a4f3e-0000-4000-8000-{position:04}{n:08}"),
                "position": n, "number": n.to_string(), "title": format!("Track {n}"),
                "length": length,
                "recording": {"id": format!("6a9a4f3e-0000-4000-9000-{position:04}{n:08}"),
                              "title": format!("Track {n}"), "length": length},
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// A Discogs release as a lookup answers it.
fn discogs_release(
    id: i64,
    title: &str,
    barcode: Option<&str>,
    label: Option<(&str, &str)>,
    tracks: &[&[i64]],
) -> Value {
    let tracklist: Vec<Value> = tracks
        .iter()
        .zip(1..)
        .flat_map(|(lengths, medium)| {
            lengths.iter().zip(1..).map(move |(length, n)| {
                json!({
                    "position": format!("{medium}-{n}"),
                    "type_": "track",
                    "title": format!("Track {n}"),
                    "duration": format!("{}:{:02}", length / 60_000, length / 1000 % 60),
                })
            })
        })
        .collect();
    json!({
        "id": id,
        "title": title,
        "artists": [{"id": 1, "name": ARTIST, "anv": "", "join": ""}],
        "labels": label.map(|(name, catno)| vec![json!({"id": 2, "name": name, "catno": catno})])
            .unwrap_or_default(),
        "formats": [{"name": "CD", "qty": tracks.len().to_string(), "descriptions": ["Album"]}],
        "identifiers": barcode.map(|b| vec![json!({"type": "Barcode", "value": b})]).unwrap_or_default(),
        "country": "Japan",
        "released": "2001-02-03",
        "tracklist": tracklist,
    })
}

/// A Discogs search's answer with these results.
fn discogs_results(results: &[(i64, &str)]) -> Value {
    json!({
        "pagination": {"page": 1, "pages": 1, "per_page": 5, "items": results.len(), "urls": {}},
        "results": results.iter().map(|(id, title)| json!({
            "id": id, "title": format!("{ARTIST} - {title}"), "country": "Japan", "year": "2001",
            "format": ["CD", "Album"], "label": [], "catno": "", "barcode": [],
        })).collect::<Vec<_>>(),
    })
}

fn url_relation(discogs_id: i64) -> Value {
    json!({"id": MB_A, "relations": [{
        "type": "discogs", "target-type": "url", "direction": "forward",
        "url": {"id": "6a9a4f3e-0000-4000-8000-0000000000ff",
                "resource": format!("https://www.discogs.com/release/{discogs_id}")},
    }]})
}

fn discogs_page_of(releases: &[&str]) -> Value {
    json!({"id": "6a9a4f3e-0000-4000-8000-0000000000fe", "relations": releases.iter().map(|id| json!({
        "type": "discogs", "target-type": "release", "direction": "backward",
        "release": {"id": id, "title": "A Title"},
    })).collect::<Vec<_>>()})
}

/// Start a search with `body` and wait for it to end; the search then.
async fn run(browser: &mut Browser, body: Value) -> Value {
    let started = browser.post("/api/link-search", Some(body)).await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    finished(browser).await
}

async fn finished(browser: &mut Browser) -> Value {
    for _ in 0..1500 {
        let search = ok(browser.get("/api/link-search").await)["search"].clone();
        if search["state"] != "running" {
            return search;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Link search is still running");
}

async fn links(browser: &mut Browser, query: &str) -> Vec<Value> {
    ok(browser.get(&format!("/api/suggested-links?{query}")).await)["links"]
        .as_array()
        .unwrap()
        .clone()
}

/// The Suggested link of the Release `release_id`, from the list.
async fn link_of(browser: &mut Browser, release_id: i64) -> Value {
    links(browser, "limit=200")
        .await
        .into_iter()
        .find(|link| link["release"]["id"] == release_id)
        .unwrap_or_else(|| panic!("no Suggested link for Release {release_id}"))
}

fn candidate_ids(link: &Value) -> Vec<String> {
    link["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["external_id"].as_str().unwrap().to_owned())
        .collect()
}

/// Releases A, B and C, each with a Strong candidate: A (on MusicBrainz)
/// by its URL relation to Discogs, B (on Discogs) by MusicBrainz's relation
/// to its Discogs page, C (on Discogs) by its disc ID.
async fn strong_world(setup: &mut Setup) -> [i64; 3] {
    let a = release(setup, "Title A", json!({"musicbrainz_id": MB_A})).await;
    setup
        .musicbrainz
        .serve_release_urls(MB_A, url_relation(9001));
    setup.discogs.serve(
        "/releases/9001",
        discogs_release(9001, "Title A", None, None, TRACKS),
    );

    let b = release(setup, "Title B", json!({"discogs_id": 9002})).await;
    setup.musicbrainz.serve_url(
        "https://www.discogs.com/release/9002",
        discogs_page_of(&[MB_B]),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/release/{MB_B}"),
        mb_release(MB_B, "Title B", None, TRACKS),
    );

    let c = release(
        setup,
        "Title C",
        json!({"discogs_id": 9003, "disc_ids": [DISC_C]}),
    )
    .await;
    setup.musicbrainz.serve(
        &format!("/ws/2/discid/{DISC_C}"),
        json!({"id": DISC_C, "releases": [mb_release(MB_C, "Title C", None, &[])]}),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/release/{MB_C}"),
        mb_release(MB_C, "Title C", None, TRACKS),
    );
    [a, b, c]
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn url_relations_both_ways_and_a_disc_id_are_strong(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, c] = strong_world(&mut setup).await;
    // Nothing to find for it.
    release(&mut setup, "Lonely", json!({"musicbrainz_id": MB_G})).await;
    // Linked to both: not taken.
    release(
        &mut setup,
        "Both",
        json!({"musicbrainz_id": MB_H, "discogs_id": 9999}),
    )
    .await;
    support::give_username(&pool, "Kim", "kim").await;

    let search = run(&mut setup.browser, json!({"releases": {}})).await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["total"], 4);
    assert_eq!(search["searched"], 4);
    assert_eq!(search["strong"], 3);
    assert_eq!(search["nothing"], 1);
    assert_eq!(search["failed"], 0);
    assert_eq!(search["started_by"], "Kim");
    assert_eq!(search["started_by_username"], "kim");
    assert!(search["estimated_seconds_left"].is_null());

    let link = link_of(&mut setup.browser, a).await;
    assert_eq!(link["source"], "discogs");
    assert_eq!(candidate_ids(&link), ["9001"]);
    assert_eq!(link["candidates"][0]["strength"], "strong");
    assert_eq!(
        link["candidates"][0]["url"],
        "https://www.discogs.com/release/9001"
    );
    assert_eq!(link["candidates"][0]["title"], "Title A");
    assert_eq!(link["candidates"][0]["medium_count"], 2);
    assert_eq!(link["candidates"][0]["track_count"], 3);
    assert_eq!(
        link["candidates"][0]["track_lengths"],
        json!([[200_000, 180_000], [60_000]])
    );
    assert_eq!(link["preselected"], "9001");
    assert_eq!(link["best"], "strong");
    assert_eq!(
        link["candidates"][0]["track_comparison"],
        json!([["agrees", "agrees"], ["agrees"]])
    );
    let page = ok(setup.browser.get("/api/suggested-links").await);
    assert_eq!(page["total"], 3);
    assert_eq!(page["strong_preselected"], 3);

    let link = link_of(&mut setup.browser, b).await;
    assert_eq!(link["source"], "musicbrainz");
    assert_eq!(candidate_ids(&link), [MB_B]);
    assert_eq!(link["preselected"], MB_B);
    let link = link_of(&mut setup.browser, c).await;
    assert_eq!(candidate_ids(&link), [MB_C]);
    assert_eq!(link["candidates"][0]["strength"], "strong");
    assert!(
        link["candidates"][0]["why"]
            .as_str()
            .unwrap()
            .contains("disc ID"),
        "{link}"
    );

    // Something Strong was found for each, so nothing was searched for.
    let searched: Vec<_> = setup
        .musicbrainz
        .requests()
        .into_iter()
        .filter(|r| r.path == "/ws/2/release")
        .collect();
    assert!(searched.is_empty(), "{searched:?}");
    // Only the Lonely one, which has nothing Strong, was searched for.
    let discogs_searches: Vec<_> = setup
        .discogs
        .requests()
        .into_iter()
        .filter(|r| r.path == "/database/search")
        .map(|r| r.query.get("q").cloned().unwrap_or_default())
        .collect();
    assert_eq!(discogs_searches, [format!("{ARTIST} Lonely")]);
    // A's linked release's Snapshot was fetched and stored, since it had
    // none; B's Discogs release has no document to fetch.
    let snapshots = |id: i64| format!("/api/releases/{id}/snapshots");
    let a_snapshots = ok(setup.browser.get(&snapshots(a)).await);
    assert!(
        a_snapshots["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["source"] == "musicbrainz"),
        "{a_snapshots}"
    );
    let b_snapshots = ok(setup.browser.get(&snapshots(b)).await);
    assert_eq!(b_snapshots["snapshots"].as_array().unwrap().len(), 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn codes_with_tracklists_are_good_and_names_weak(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let d = release(
        &mut setup,
        "Title D",
        json!({"musicbrainz_id": MB_D, "barcode": "4900000000017"}),
    )
    .await;
    setup.discogs.serve_search(
        "barcode",
        "4900000000017",
        discogs_results(&[(9101, "Title D"), (9104, "Title D")]),
    );
    setup.discogs.serve(
        "/releases/9101",
        discogs_release(9101, "Title D", Some("4900000000017"), None, TRACKS),
    );
    // The same barcode, another tracklist.
    setup.discogs.serve(
        "/releases/9104",
        discogs_release(9104, "Title D", Some("4900000000017"), None, &[&[200_000]]),
    );

    let e = release(
        &mut setup,
        "Title E",
        json!({"musicbrainz_id": MB_E, "catalogue_number": "EXR-0001", "label": "Example Records"}),
    )
    .await;
    setup
        .discogs
        .serve_search("catno", "EXR-0001", discogs_results(&[(9102, "Title E")]));
    setup.discogs.serve(
        "/releases/9102",
        discogs_release(
            9102,
            "Title E",
            None,
            Some(("Example Records", "EXR-0001")),
            TRACKS,
        ),
    );

    let f = release(&mut setup, "Title F", json!({"musicbrainz_id": MB_F})).await;
    setup.discogs.serve_search(
        "q",
        &format!("{ARTIST} Title F"),
        discogs_results(&[(9103, "Title F"), (9105, "Another Title")]),
    );
    setup.discogs.serve(
        "/releases/9103",
        discogs_release(9103, "Title F", None, None, TRACKS),
    );
    setup.discogs.serve(
        "/releases/9105",
        discogs_release(9105, "Another Title", None, None, TRACKS),
    );

    let search = run(
        &mut setup.browser,
        json!({"releases": {"ids": [d, e, f]}, "source": "discogs"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(
        (search["good"].as_i64(), search["weak"].as_i64()),
        (Some(2), Some(1))
    );

    let link = link_of(&mut setup.browser, d).await;
    assert_eq!(candidate_ids(&link), ["9101", "9104"]);
    let strengths: Vec<_> = link["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["strength"].as_str().unwrap())
        .collect();
    assert_eq!(strengths, ["good", "weak"]);
    assert!(
        link["candidates"][1]["why"]
            .as_str()
            .unwrap()
            .contains("tracklist")
    );
    assert_eq!(
        link["candidates"][1]["track_comparison"],
        json!([["agrees", "missing"], ["missing"]])
    );
    assert_eq!(link["preselected"], "9101", "the only Good one");

    let link = link_of(&mut setup.browser, e).await;
    assert_eq!(candidate_ids(&link), ["9102"]);
    assert_eq!(link["candidates"][0]["strength"], "good");
    assert_eq!(link["candidates"][0]["catalogue_number"], "EXR-0001");
    assert_eq!(
        link["candidates"][0]["why"],
        "the catalogue number and label agree, and so do the Media, Tracks and lengths"
    );

    let link = link_of(&mut setup.browser, f).await;
    assert_eq!(candidate_ids(&link), ["9103"], "the other title isn't one");
    assert_eq!(link["candidates"][0]["strength"], "weak");
    assert!(link["preselected"].is_null());

    let page = ok(setup.browser.get("/api/suggested-links").await);
    assert_eq!(
        page["counts"],
        json!({"strong": 0, "good": 2, "weak": 1, "no_candidates": 0, "preselected": 2,
               "not_preselected": 1, "linked_elsewhere": 0, "lookup_failed": 0})
    );
    // Filtered by strength.
    let good: Vec<_> = links(&mut setup.browser, "strength=good")
        .await
        .iter()
        .map(|link| link["release"]["id"].as_i64().unwrap())
        .collect();
    assert_eq!(good, [e, d]);
    // Searched by title, ignoring case.
    let found: Vec<_> = links(&mut setup.browser, "q=title%20e")
        .await
        .iter()
        .map(|link| link["release"]["id"].as_i64().unwrap())
        .collect();
    assert_eq!(found, [e]);
    let ids = |links: Vec<Value>| -> Vec<i64> {
        links
            .iter()
            .map(|link| link["release"]["id"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(
        ids(links(&mut setup.browser, "preselected=true").await),
        [e, d]
    );
    assert_eq!(
        ids(links(&mut setup.browser, "preselected=false").await),
        [f]
    );
    let page = ok(setup
        .browser
        .get("/api/suggested-links?preselected=false")
        .await);
    assert_eq!(
        (page["total"].as_i64(), page["strong_preselected"].as_i64()),
        (Some(1), Some(0))
    );
    // Every request went in turn with the token of the User who started it.
    assert!(
        setup
            .discogs
            .requests()
            .iter()
            .all(|r| r.token.as_deref() == Some(TOKEN))
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_candidate_another_release_has_is_marked_and_not_preselected(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let g = release(
        &mut setup,
        "Title G",
        json!({"musicbrainz_id": MB_G, "barcode": "4900000000024"}),
    )
    .await;
    let h = release(
        &mut setup,
        "Title G",
        json!({"musicbrainz_id": MB_H, "discogs_id": 9201}),
    )
    .await;
    setup.discogs.serve_search(
        "barcode",
        "4900000000024",
        discogs_results(&[(9201, "Title G")]),
    );
    setup.discogs.serve(
        "/releases/9201",
        discogs_release(9201, "Title G", Some("4900000000024"), None, TRACKS),
    );
    run(&mut setup.browser, json!({"releases": {}})).await;
    let link = link_of(&mut setup.browser, g).await;
    assert_eq!(link["candidates"][0]["strength"], "good");
    assert_eq!(
        link["candidates"][0]["why"],
        "the barcode agrees, and so do the Media, Tracks and lengths"
    );
    assert_eq!(link["candidates"][0]["linked_to"]["id"], h);
    assert_eq!(link["candidates"][0]["linked_to"]["name"], "Title G");
    assert!(link["candidates"][0]["linked_to"]["has_linked_source"].is_null());
    assert!(link["preselected"].is_null());
    let page = ok(setup
        .browser
        .get("/api/suggested-links?linked_elsewhere=true")
        .await);
    assert_eq!(page["total"], 1);
    assert_eq!(page["counts"]["linked_elsewhere"], 1);
    assert!(
        links(&mut setup.browser, "linked_elsewhere=false")
            .await
            .is_empty()
    );
    // And linking it is refused.
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{}/link", link["id"]),
            Some(json!({"external_id": "9201"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn looking_in_discogs_needs_a_token(pool: PgPool) {
    let mut setup = setup(&pool, false).await;
    let a = release(&mut setup, "Title A", json!({"musicbrainz_id": MB_A})).await;
    let b = release(&mut setup, "Title B", json!({"discogs_id": 9002})).await;
    setup.musicbrainz.serve_url(
        "https://www.discogs.com/release/9002",
        discogs_page_of(&[MB_B]),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/release/{MB_B}"),
        mb_release(MB_B, "Title B", None, TRACKS),
    );
    for body in [
        json!({"releases": {}}),
        json!({"releases": {"ids": [a]}, "source": "discogs"}),
    ] {
        let refused = setup.browser.post("/api/link-search", Some(body)).await;
        assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
        assert!(
            refused.body["message"]
                .as_str()
                .unwrap()
                .contains("Discogs account")
        );
    }
    // Looking in MusicBrainz only needs none.
    let search = run(
        &mut setup.browser,
        json!({"releases": {"filter": {"has_discogs": true}}, "source": "musicbrainz"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["total"], 1);
    assert_eq!(candidate_ids(&link_of(&mut setup.browser, b).await), [MB_B]);
    assert!(setup.discogs.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_busy_source_is_recorded_and_the_search_carries_on(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [_, b, c] = strong_world(&mut setup).await;
    // B's relation lookup meets a busy MusicBrainz, past its retries.
    setup.musicbrainz.busy_for(4, None);
    let search = run(
        &mut setup.browser,
        json!({"releases": {"ids": [b, c]}, "source": "musicbrainz"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["failed"], 1);
    let link = link_of(&mut setup.browser, b).await;
    assert!(
        link["lookup_failed"]
            .as_str()
            .unwrap()
            .contains("MusicBrainz"),
        "{link}"
    );
    let failed: Vec<_> = links(&mut setup.browser, "lookup_failed=true")
        .await
        .iter()
        .map(|link| link["release"]["id"].as_i64().unwrap())
        .collect();
    assert_eq!(failed, [b]);
    let link = link_of(&mut setup.browser, c).await;
    assert!(link["lookup_failed"].is_null());
    assert_eq!(candidate_ids(&link), [MB_C]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cancelled_search_resumes_where_it_stopped(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let mut ids = Vec::new();
    for n in 0..6 {
        let id = release(
            &mut setup,
            &format!("Title {n}"),
            json!({"discogs_id": 9400 + n}),
        )
        .await;
        ids.push(id);
    }
    let started = setup
        .browser
        .post("/api/link-search", Some(json!({"releases": {}})))
        .await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    assert_eq!(started.body["total"], 6);
    let cancelled = ok(setup.browser.post("/api/link-search/cancel", None).await);
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["stopped_by"], "user");
    let searched = cancelled["searched"].as_i64().unwrap();
    assert!(searched < 6, "{cancelled}");
    // Nothing running to cancel now.
    assert_eq!(
        setup
            .browser
            .post("/api/link-search/cancel", None)
            .await
            .status,
        StatusCode::CONFLICT
    );
    // Let the cancelled run notice.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let resumed = setup.browser.post("/api/link-search/resume", None).await;
    assert_eq!(resumed.status, StatusCode::ACCEPTED, "{:?}", resumed.body);
    assert_eq!(resumed.body["stopped_by"], Value::Null);
    let search = finished(&mut setup.browser).await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["searched"], 6);
    // Each Release's Discogs page was asked about once, but for the one in
    // flight when the search was cancelled, if any: what the cancelled run
    // found for it was dropped, and resuming asked again (#737).
    for n in 0..6 {
        let resource = format!("https://www.discogs.com/release/{}", 9400 + n);
        let asked = setup
            .musicbrainz
            .requests()
            .iter()
            .filter(|r| r.query.get("resource") == Some(&resource))
            .count();
        if n == searched {
            assert!((1..=2).contains(&asked), "{resource}: {asked}");
        } else {
            assert_eq!(asked, 1, "{resource}");
        }
    }
    // Nothing stopped to resume now.
    assert_eq!(
        setup
            .browser
            .post("/api/link-search/resume", None)
            .await
            .status,
        StatusCode::CONFLICT
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_interrupted_search_resumes_where_it_stopped(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, c] = strong_world(&mut setup).await;
    // As a server stopped during it would have left it: A searched.
    sqlx::query(
        "INSERT INTO link_searches (state, user_id, search_again, include_dismissed, total, searched)
         VALUES ('running', $1, false, false, 3, 1)",
    )
    .bind(setup.user.id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO link_search_items (position, kind, object_id, done)
         VALUES (1, 'release', $1, true), (2, 'release', $2, false), (3, 'release', $3, false)",
    )
    .bind(a)
    .bind(b)
    .bind(c)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(search::interrupt_running(&pool).await.unwrap(), 1);
    let interrupted = ok(setup.browser.get("/api/link-search").await);
    assert_eq!(interrupted["search"]["state"], "interrupted");

    ok(setup.browser.post("/api/link-search/resume", None).await);
    let search = finished(&mut setup.browser).await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(search["searched"], 3);
    assert_eq!(search["strong"], 2);
    let listed: Vec<_> = links(&mut setup.browser, "")
        .await
        .iter()
        .map(|link| link["release"]["id"].as_i64().unwrap())
        .collect();
    assert!(!listed.contains(&a), "A was searched before: {listed:?}");
    assert!(listed.contains(&b) && listed.contains(&c), "{listed:?}");
    assert!(
        !setup
            .musicbrainz
            .requests()
            .iter()
            .any(|r| r.path == format!("/ws/2/release/{MB_A}")),
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn pending_and_dismissed_ones_are_skipped_unless_asked(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let a = release(&mut setup, "Title A", json!({"musicbrainz_id": MB_A})).await;
    setup
        .musicbrainz
        .serve_release_urls(MB_A, url_relation(9001));
    setup.discogs.serve(
        "/releases/9001",
        discogs_release(9001, "Title A", None, None, TRACKS),
    );
    let all = json!({"releases": {}});
    assert_eq!(run(&mut setup.browser, all.clone()).await["total"], 1);
    // Pending now: skipped, unless searched again.
    assert_eq!(run(&mut setup.browser, all.clone()).await["total"], 0);
    let again = json!({"releases": {}, "search_again": true});
    assert_eq!(run(&mut setup.browser, again.clone()).await["total"], 1);

    let id = link_of(&mut setup.browser, a).await["id"].clone();
    let dismissed = ok(setup
        .browser
        .patch(
            &format!("/api/suggested-links/{id}"),
            json!({"dismissed": true}),
        )
        .await);
    assert_eq!(dismissed["dismissed"], true);
    assert_eq!(dismissed["dismissed_by"]["name"], "Kim");
    assert_eq!(dismissed["dismissed_by"]["username"], Value::Null);
    support::give_username(&pool, "Kim", "kim").await;
    let listed = links(&mut setup.browser, "dismissed=true").await;
    assert_eq!(listed[0]["dismissed_by"]["username"], "kim");
    assert_eq!(dismissed["dismissed_by"]["user_id"], setup.user.id);
    assert!(links(&mut setup.browser, "").await.is_empty());
    assert_eq!(links(&mut setup.browser, "dismissed=true").await.len(), 1);
    assert_eq!(run(&mut setup.browser, again).await["total"], 0);
    let dismissed_too = json!({"releases": {}, "include_dismissed": true});
    assert_eq!(run(&mut setup.browser, dismissed_too).await["total"], 1);
    assert_eq!(
        links(&mut setup.browser, "dismissed=true").await[0]["dismissed"],
        true,
        "it stays dismissed"
    );
    // Un-dismissed, it is listed again.
    let back = ok(setup
        .browser
        .patch(
            &format!("/api/suggested-links/{id}"),
            json!({"dismissed": false}),
        )
        .await);
    assert!(back["dismissed_by"].is_null());
    assert_eq!(links(&mut setup.browser, "").await.len(), 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_preview_says_what_would_be_searched_and_skipped(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, _] = strong_world(&mut setup).await;
    release(
        &mut setup,
        "Both",
        json!({"musicbrainz_id": MB_H, "discogs_id": 9999}),
    )
    .await;
    release(&mut setup, "Neither", json!({})).await;
    let seen = preview(
        &mut setup.browser,
        json!({"releases": {}, "source": "discogs"}),
    )
    .await;
    assert_eq!(seen["to_search"], 1, "{seen}");
    assert_eq!(seen["releases"]["to_search"], 1);
    assert_eq!(seen["artists"]["to_search"], 0, "no Artists were asked for");
    assert_eq!(seen["releases"]["in_discogs"], 1);
    assert_eq!(seen["releases"]["in_musicbrainz"], 0);
    assert_eq!(
        seen["releases"]["skipped"]["other_source"], 2,
        "B and C lack MusicBrainz"
    );
    assert_eq!(seen["releases"]["skipped"]["linked_to_both"], 1);
    assert_eq!(seen["releases"]["skipped"]["linked_to_neither"], 1);
    assert_eq!(seen["discogs_account"], true);
    assert_eq!(seen["running"], false);
    assert!(seen["estimated_seconds"].as_i64().unwrap() >= 1);
    // Nothing was started or asked.
    assert!(ok(setup.browser.get("/api/link-search").await)["search"].is_null());
    assert!(setup.musicbrainz.requests().is_empty());

    run(&mut setup.browser, json!({"releases": {"ids": [a, b]}})).await;
    let seen = preview(&mut setup.browser, json!({"releases": {"ids": [a, b]}})).await;
    assert_eq!(seen["to_search"], 0);
    assert_eq!(seen["releases"]["skipped"]["pending"], 2);
    let seen = preview(
        &mut setup.browser,
        json!({"releases": {"ids": [a, b]}, "search_again": true}),
    )
    .await;
    assert_eq!(
        (
            seen["releases"]["in_discogs"].as_i64(),
            seen["releases"]["in_musicbrainz"].as_i64()
        ),
        (Some(1), Some(1))
    );
    let refused = setup
        .browser
        .post(
            "/api/link-search/preview",
            Some(json!({"releases": {"ids": [a], "filter": {}}})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

async fn preview(browser: &mut Browser, body: Value) -> Value {
    ok(browser.post("/api/link-search/preview", Some(body)).await)
}

/// Pull nothing: the Release's own title stays as it is.
async fn title_of(browser: &mut Browser, id: i64) -> Value {
    ok(browser.get(&format!("/api/releases/{id}")).await)["title"]["original"].clone()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_one_by_hand_and_all_strong_ones_is_undone_as_one(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, c] = strong_world(&mut setup).await;
    let f = release(
        &mut setup,
        "Our Own Title F",
        json!({"musicbrainz_id": MB_F}),
    )
    .await;
    setup.discogs.serve_search(
        "q",
        &format!("{ARTIST} Our Own Title F"),
        discogs_results(&[(9103, "Our Own Title F")]),
    );
    setup.discogs.serve(
        "/releases/9103",
        discogs_release(9103, "Our Own Title F", None, None, TRACKS),
    );
    run(&mut setup.browser, json!({"releases": {}})).await;

    // F by hand, to a release that wasn't a candidate: fetched now.
    let link = link_of(&mut setup.browser, f).await;
    setup.discogs.serve(
        "/releases/9301",
        discogs_release(9301, "Their Title", None, None, TRACKS),
    );
    let stale = setup
        .browser
        .send(
            Request::post(format!("/api/suggested-links/{}/link", link["id"]))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, "\"999\""),
            Body::from(json!({"external_id": "9301"}).to_string()),
        )
        .await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{:?}",
        stale.body
    );
    let done = setup
        .browser
        .send(
            Request::post(format!("/api/suggested-links/{}/link", link["id"]))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, format!("\"{}\"", link["revision"])),
            Body::from(
                json!({"external_id": "https://www.discogs.com/release/9301-Their-Title"})
                    .to_string(),
            ),
        )
        .await;
    let done = ok(done);
    assert_eq!(done["linked"][0]["object_id"], f);
    assert_eq!(done["linked"][0]["external_id"], "9301");
    let released = ok(setup.browser.get(&format!("/api/releases/{f}")).await);
    assert_eq!(released["discogs_id"], 9301);
    assert_eq!(title_of(&mut setup.browser, f).await, "Our Own Title F");
    let snapshots = ok(setup
        .browser
        .get(&format!("/api/releases/{f}/snapshots"))
        .await);
    assert!(
        snapshots["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["source"] == "discogs" && s["external_id"] == "9301"),
        "{snapshots}"
    );

    // Every Strong one, from the documents kept: no requests. (Their
    // Suggested links as they were, for the undo below.)
    let before: Vec<Value> = {
        let mut all = links(&mut setup.browser, "limit=200").await;
        all.sort_by_key(|link| link["release"]["id"].as_i64());
        all
    };
    setup.musicbrainz.clear_requests();
    setup.discogs.clear_requests();
    let done = ok(setup
        .browser
        .post("/api/suggested-links/link-strong", Some(json!({})))
        .await);
    let mut linked: Vec<i64> = done["linked"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["object_id"].as_i64().unwrap())
        .collect();
    linked.sort();
    assert_eq!(linked, [a, b, c], "{done}");
    assert!(setup.musicbrainz.requests().is_empty());
    assert!(setup.discogs.requests().is_empty());
    assert_eq!(
        ok(setup.browser.get(&format!("/api/releases/{a}")).await)["discogs_id"],
        9001
    );
    assert_eq!(
        ok(setup.browser.get(&format!("/api/releases/{b}")).await)["musicbrainz_id"],
        MB_B
    );
    let snapshots = ok(setup
        .browser
        .get(&format!("/api/releases/{c}/snapshots"))
        .await);
    assert!(
        snapshots["snapshots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["external_id"] == MB_C)
    );
    assert_eq!(title_of(&mut setup.browser, a).await, "Title A");
    assert!(links(&mut setup.browser, "").await.is_empty());

    // One Change set, undone as one.
    let change_set = done["change_set_id"].as_i64().unwrap();
    let set = ok(setup
        .browser
        .get(&format!("/api/change-sets/{change_set}"))
        .await);
    assert_eq!(set["change_count"], 3, "{set}");
    assert_eq!(set["run"], "suggested_link", "{set}");
    // A linked another way meanwhile (#753): its undo leaves the link
    // alone, and its Suggested link stays gone.
    sqlx::query("UPDATE releases SET discogs_id = 9500, revision = revision + 1 WHERE id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    ok(setup
        .browser
        .post(&format!("/api/change-sets/{change_set}/undo"), None)
        .await);
    assert_eq!(
        ok(setup.browser.get(&format!("/api/releases/{a}")).await)["discogs_id"],
        9500
    );
    assert!(ok(setup.browser.get(&format!("/api/releases/{b}")).await)["musicbrainz_id"].is_null());
    // The others wait in the queue again, as they were: their candidates,
    // the pick and its strength.
    let mut after = links(&mut setup.browser, "limit=200").await;
    after.sort_by_key(|link| link["release"]["id"].as_i64());
    let ids = |links: &[Value]| -> Vec<i64> {
        links
            .iter()
            .map(|link| link["release"]["id"].as_i64().unwrap())
            .collect()
    };
    assert_eq!(ids(&after), [b, c], "{after:?}");
    for link in &after {
        let was = before
            .iter()
            .find(|was| was["id"] == link["id"])
            .expect("the same Suggested link, by its id");
        assert_eq!(link["candidates"], was["candidates"]);
        assert_eq!(link["best"], was["best"]);
        assert_eq!(link["preselected"], was["preselected"]);
    }
    assert_eq!(
        candidate_ids(&after[0]),
        candidate_ids(&link_of(&mut setup.browser, b).await)
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_linked_by_hand_meanwhile_drops_out(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, ..] = strong_world(&mut setup).await;
    run(&mut setup.browser, json!({"releases": {"ids": [a]}})).await;
    let link = link_of(&mut setup.browser, a).await;
    sqlx::query("UPDATE releases SET discogs_id = 9500, revision = revision + 1 WHERE id = $1")
        .bind(a)
        .execute(&pool)
        .await
        .unwrap();
    assert!(links(&mut setup.browser, "").await.is_empty());
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{}/link", link["id"]),
            Some(json!({})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    let done = ok(setup
        .browser
        .post("/api/suggested-links/link-strong", Some(json!({})))
        .await);
    assert!(done["linked"].as_array().unwrap().is_empty());
    assert!(done["change_set_id"].is_null());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_read_only_token_may_list_but_not_search_or_link(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, ..] = strong_world(&mut setup).await;
    run(&mut setup.browser, json!({"releases": {}})).await;
    let link = link_of(&mut setup.browser, a).await;
    let (_, token) = personal_tokens::create(
        &pool,
        setup.user.id,
        "reader",
        Scopes {
            read_only: true,
            ..Scopes::API
        },
    )
    .await
    .unwrap();
    let token = token.into_string();
    let mut reader = Browser::new(router(setup.state.clone()));
    let listed = reader.get_with_token("/api/suggested-links", &token).await;
    assert_eq!(listed.status, StatusCode::OK, "{:?}", listed.body);
    for (method, uri, body) in [
        (
            "POST",
            "/api/link-search".to_owned(),
            json!({"releases": {}}),
        ),
        (
            "POST",
            format!("/api/suggested-links/{}/link", link["id"]),
            json!({}),
        ),
        (
            "PATCH",
            format!("/api/suggested-links/{}", link["id"]),
            json!({"dismissed": true}),
        ),
        (
            "POST",
            "/api/suggested-links/link-strong".to_owned(),
            json!({}),
        ),
    ] {
        let refused = reader
            .send(
                Request::builder()
                    .method(method)
                    .uri(&uri)
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .header(header::CONTENT_TYPE, "application/json"),
                Body::from(body.to_string()),
            )
            .await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{method} {uri}");
    }
}

// ---- Artists (#698) ---------------------------------------------------------

/// An Artist with `extra` (its links).
async fn artist(setup: &mut Setup, name: &str, extra: Value) -> i64 {
    let mut body = json!({"name": {"original": name}});
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    let response = setup.browser.post("/api/artists", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

/// A Release credited to `artist_id`, linked to both sources, with a
/// Snapshot from each whose credits name `mbid` and `discogs_id`.
async fn release_of_both(
    setup: &mut Setup,
    pool: &PgPool,
    artist_id: i64,
    name: &str,
    (release_mbid, release_discogs): (&str, i64),
    (mbid, discogs_id): (&str, i64),
) -> i64 {
    let response = setup
        .browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": format!("{name}'s Album")},
                "artist_credit": {"entries": [{"artist_id": artist_id}]},
                "musicbrainz_id": release_mbid,
                "discogs_id": release_discogs,
            })),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    let id = response.body["id"].as_i64().unwrap();
    let mut mb = mb_release(release_mbid, "An Album", None, &[]);
    mb["artist-credit"] = json!([{"name": name, "joinphrase": "",
                                  "artist": {"id": mbid, "name": name, "sort-name": name}}]);
    let mut dg = discogs_release(release_discogs, "An Album", None, None, &[]);
    dg["artists"] =
        json!([{"id": discogs_id, "name": format!("{name} (2)"), "anv": "", "join": ""}]);
    discurator_server::snapshots::store(
        pool,
        id,
        &discurator_server::snapshots::ExternalId::MusicBrainz(release_mbid.parse().unwrap()),
        &mb,
    )
    .await
    .unwrap();
    discurator_server::snapshots::store(
        pool,
        id,
        &discurator_server::snapshots::ExternalId::Discogs(release_discogs),
        &dg,
    )
    .await
    .unwrap();
    id
}

async fn artist_link_of(browser: &mut Browser, artist_id: i64) -> Value {
    links(browser, "kind=artist&limit=200")
        .await
        .into_iter()
        .find(|link| link["artist"]["id"] == artist_id)
        .unwrap_or_else(|| panic!("no Suggested link for Artist {artist_id}"))
}

const MB_X: &str = "6a9a4f3e-0000-4000-8000-00000000b001";
const MB_Y: &str = "6a9a4f3e-0000-4000-8000-00000000b002";
const MB_W: &str = "6a9a4f3e-0000-4000-8000-00000000b003";
const MB_W2: &str = "6a9a4f3e-0000-4000-8000-00000000b004";
const MB_V: &str = "6a9a4f3e-0000-4000-8000-00000000b005";
const MB_REL: [&str; 4] = [
    "6a9a4f3e-0000-4000-8000-00000000c001",
    "6a9a4f3e-0000-4000-8000-00000000c002",
    "6a9a4f3e-0000-4000-8000-00000000c003",
    "6a9a4f3e-0000-4000-8000-00000000c004",
];

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_linked_to_both_name_an_artist_strongly_or_weakly(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    // Two Releases agree on X; V's two disagree.
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[0], 9601),
        (MB_X, 501),
    )
    .await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[1], 9602),
        (MB_X, 501),
    )
    .await;
    let v = artist(&mut setup, "Artist V", json!({"musicbrainz_id": MB_V})).await;
    release_of_both(
        &mut setup,
        &pool,
        v,
        "Artist V",
        (MB_REL[2], 9603),
        (MB_V, 701),
    )
    .await;
    release_of_both(
        &mut setup,
        &pool,
        v,
        "Artist V",
        (MB_REL[3], 9604),
        (MB_V, 702),
    )
    .await;
    setup.discogs.serve(
        "/artists/501",
        json!({"id": 501, "name": "Artist X (2)", "realname": "X. Example",
               "namevariations": ["A. X", "X"]}),
    );
    setup.musicbrainz.clear_requests();

    let search = run(
        &mut setup.browser,
        json!({"artists": {"filter": {"has_discogs": false}}, "source": "discogs"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");
    assert_eq!(
        (search["artists"].as_i64(), search["releases"].as_i64()),
        (Some(2), Some(0))
    );
    assert_eq!(search["strong"], 1);
    assert_eq!(search["weak"], 1);

    let link = artist_link_of(&mut setup.browser, x).await;
    assert_eq!(link["kind"], "artist");
    assert_eq!(link["source"], "discogs");
    assert!(link["release"].is_null());
    assert_eq!(candidate_ids(&link), ["501"]);
    let candidate = &link["candidates"][0];
    assert_eq!(candidate["strength"], "strong");
    assert_eq!(candidate["url"], "https://www.discogs.com/artist/501");
    assert_eq!(candidate["title"], "Artist X");
    assert_eq!(candidate["artist"]["aliases"], json!(["A. X", "X"]));
    assert_eq!(candidate["artist"]["disambiguation"], "X. Example");
    let evidence = candidate["artist"]["evidence"].as_array().unwrap();
    assert_eq!(evidence.len(), 2);
    assert!(evidence.iter().all(|e| e["agrees"] == true
        && e["musicbrainz_name"] == "Artist X"
        && e["discogs_name"] == "Artist X"));
    assert_eq!(link["preselected"], "501");

    let link = artist_link_of(&mut setup.browser, v).await;
    let mut ids = candidate_ids(&link);
    ids.sort();
    assert_eq!(ids, ["701", "702"]);
    assert!(
        link["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["strength"] == "weak")
    );
    assert!(link["preselected"].is_null());
    // One of the two names each (#755: "names", and "the other").
    assert_eq!(
        link["candidates"][0]["why"],
        "1 of the 2 Releases linked to both sources names it in both, the other another"
    );
    // Strong from the Snapshots: MusicBrainz wasn't asked about X.
    assert!(
        !setup
            .musicbrainz
            .requests()
            .iter()
            .any(|r| r.path == format!("/ws/2/artist/{MB_X}")),
        "{:?}",
        setup.musicbrainz.requests()
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn url_relations_and_names_find_artists(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    // Y, on Discogs only: MusicBrainz's page for it names one artist.
    let y = artist(&mut setup, "Artist Y", json!({"discogs_id": 601})).await;
    setup.musicbrainz.serve_url(
        "https://www.discogs.com/artist/601",
        json!({"id": "6a9a4f3e-0000-4000-8000-0000000000fd", "relations": [
            {"type": "discogs", "target-type": "artist", "direction": "backward",
             "artist": {"id": MB_Y, "name": "Artist Y"}}]}),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/artist/{MB_Y}"),
        json!({"id": MB_Y, "name": "Artist Y", "sort-name": "Y, Artist",
               "area": {"name": "Japan"}, "life-span": {"begin": "1990"},
               "aliases": [{"name": "ワイ", "locale": "ja", "type": "Artist name"}]}),
    );
    // W, on Discogs only, unknown to MusicBrainz's relations: by name.
    let w = artist(&mut setup, "The Artist W", json!({"discogs_id": 602})).await;
    setup.musicbrainz.serve_artist_search(
        "artist:\"The Artist W\" OR alias:\"The Artist W\" OR sortname:\"The Artist W\"",
        json!({"artists": [
            {"id": MB_W, "name": "Artist W", "sort-name": "W, Artist"},
            {"id": MB_W2, "name": "Someone Else", "sort-name": "Else, Someone"},
        ]}),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/artist/{MB_W}"),
        json!({"id": MB_W, "name": "Artist W", "sort-name": "W, Artist"}),
    );
    let search = run(
        &mut setup.browser,
        json!({"artists": {"ids": [y, w]}, "source": "musicbrainz"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");

    let link = artist_link_of(&mut setup.browser, y).await;
    assert_eq!(candidate_ids(&link), [MB_Y]);
    let candidate = &link["candidates"][0];
    assert_eq!(candidate["strength"], "strong");
    assert_eq!(candidate["artist"]["area"], "Japan");
    assert_eq!(candidate["artist"]["begin"], "1990");
    assert_eq!(candidate["artist"]["aliases"], json!(["ワイ"]));

    let link = artist_link_of(&mut setup.browser, w).await;
    assert_eq!(
        candidate_ids(&link),
        [MB_W],
        "a leading The is ignored, another name isn't"
    );
    assert_eq!(link["candidates"][0]["strength"], "weak");
    assert!(link["preselected"].is_null());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_another_has_is_a_merge_and_linking_says_who_has_it(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[0], 9601),
        (MB_X, 501),
    )
    .await;
    // Another Artist has Discogs 501, and no MusicBrainz link.
    let other = artist(&mut setup, "Artist X (Discogs)", json!({"discogs_id": 501})).await;
    run(
        &mut setup.browser,
        json!({"artists": {"ids": [x]}, "source": "discogs"}),
    )
    .await;
    let link = artist_link_of(&mut setup.browser, x).await;
    let linked_to = &link["candidates"][0]["linked_to"];
    assert_eq!(linked_to["id"], other);
    assert_eq!(linked_to["name"], "Artist X (Discogs)");
    assert_eq!(
        linked_to["has_linked_source"], false,
        "merging keeps both links"
    );
    assert!(link["preselected"].is_null());
    let page = ok(setup.browser.get("/api/suggested-links?kind=artist").await);
    assert_eq!(page["strong_preselected"], 0);
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{}/link", link["id"]),
            Some(json!({"external_id": "501"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    assert_eq!(refused.body["held_by"]["id"], other);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_is_linked_by_hand_or_in_bulk_and_undone(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[0], 9601),
        (MB_X, 501),
    )
    .await;
    let y = artist(&mut setup, "Artist Y", json!({"musicbrainz_id": MB_Y})).await;
    release_of_both(
        &mut setup,
        &pool,
        y,
        "Artist Y",
        (MB_REL[1], 9602),
        (MB_Y, 502),
    )
    .await;
    run(
        &mut setup.browser,
        json!({"artists": {}, "source": "discogs"}),
    )
    .await;

    // Y by hand, to another Discogs artist, with its revision.
    let link = artist_link_of(&mut setup.browser, y).await;
    let done = ok(setup
        .browser
        .send(
            Request::post(format!("/api/suggested-links/{}/link", link["id"]))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::IF_MATCH, format!("\"{}\"", link["revision"])),
            Body::from(json!({"external_id": "https://www.discogs.com/artist/503-Y"}).to_string()),
        )
        .await);
    assert_eq!(done["linked"][0]["kind"], "artist");
    assert_eq!(done["linked"][0]["object_id"], y);
    let artist_y = ok(setup.browser.get(&format!("/api/artists/{y}")).await);
    assert_eq!(artist_y["discogs_id"], 503);
    assert_eq!(artist_y["musicbrainz_id"], MB_Y);
    assert_eq!(artist_y["revision"], link["revision"].as_i64().unwrap() + 1);

    // X with every strong one.
    let done = ok(setup
        .browser
        .post(
            "/api/suggested-links/link-strong",
            Some(json!({"kind": "artist"})),
        )
        .await);
    assert_eq!(done["linked"].as_array().unwrap().len(), 1, "{done}");
    assert_eq!(
        ok(setup.browser.get(&format!("/api/artists/{x}")).await)["discogs_id"],
        501
    );
    let change_set = done["change_set_id"].as_i64().unwrap();
    ok(setup
        .browser
        .post(&format!("/api/change-sets/{change_set}/undo"), None)
        .await);
    assert!(ok(setup.browser.get(&format!("/api/artists/{x}")).await)["discogs_id"].is_null());
    // Its Suggested link is back in the queue (#753).
    let back = artist_link_of(&mut setup.browser, x).await;
    assert!(!back["candidates"].as_array().unwrap().is_empty(), "{back}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn linking_a_release_suggests_its_artists_links(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    // An Artist on MusicBrainz, credited on a Release on MusicBrainz alone,
    // whose Discogs candidate credits Discogs artist 801.
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    let response = setup
        .browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Title A"},
                "artist_credit": {"entries": [{"artist_id": x}]},
                "musicbrainz_id": MB_A,
            })),
        )
        .await;
    let release_id = response.body["id"].as_i64().unwrap();
    let mut mb = mb_release(MB_A, "Title A", None, &[]);
    mb["artist-credit"] = json!([{"name": "Artist X", "joinphrase": "",
                                  "artist": {"id": MB_X, "name": "Artist X", "sort-name": "X"}}]);
    setup
        .musicbrainz
        .serve(&format!("/ws/2/release/{MB_A}"), mb);
    setup
        .musicbrainz
        .serve_release_urls(MB_A, url_relation(9001));
    let mut dg = discogs_release(9001, "Title A", None, None, &[]);
    dg["artists"] = json!([{"id": 801, "name": "Artist X", "anv": "", "join": ""}]);
    setup.discogs.serve("/releases/9001", dg);
    run(
        &mut setup.browser,
        json!({"releases": {"ids": [release_id]}, "source": "discogs"}),
    )
    .await;
    assert!(links(&mut setup.browser, "kind=artist").await.is_empty());

    setup.musicbrainz.clear_requests();
    setup.discogs.clear_requests();
    ok(setup
        .browser
        .post("/api/suggested-links/link-strong", Some(json!({})))
        .await);
    let link = artist_link_of(&mut setup.browser, x).await;
    assert_eq!(candidate_ids(&link), ["801"]);
    assert_eq!(link["candidates"][0]["strength"], "strong");
    assert_eq!(
        link["candidates"][0]["artist"]["evidence"][0]["release_id"],
        release_id
    );
    // From the Snapshots alone, and nothing linked.
    assert!(setup.musicbrainz.requests().is_empty());
    assert!(setup.discogs.requests().is_empty());
    assert!(ok(setup.browser.get(&format!("/api/artists/{x}")).await)["discogs_id"].is_null());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_artist_list_filters_by_discogs(pool: PgPool) {
    let mut setup = setup(&pool, false).await;
    let linked = artist(&mut setup, "On Discogs", json!({"discogs_id": 42})).await;
    let names = |page: &Value| -> Vec<i64> {
        page["artists"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["id"].as_i64().unwrap())
            .collect()
    };
    let on = ok(setup.browser.get("/api/artists?has_discogs=true").await);
    assert_eq!(names(&on), [linked]);
    let off = ok(setup.browser.get("/api/artists?has_discogs=false").await);
    assert_eq!(names(&off), [setup.artist_id]);
    // And a search over Artists previews by it.
    let seen = preview(
        &mut setup.browser,
        json!({"artists": {"filter": {"has_discogs": true}}, "source": "musicbrainz"}),
    )
    .await;
    assert_eq!(seen["artists"]["to_search"], 1, "{seen}");
    assert_eq!(seen["releases"]["to_search"], 0);
    let refused = setup
        .browser
        .post(
            "/api/link-search/preview",
            Some(json!({"source": "musicbrainz"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "neither kind");
}

// ---- The Sheet's search (#708) ----------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_sheet_searches_and_grades_and_keeps_what_it_finds(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let f = release(&mut setup, "Title F", json!({"musicbrainz_id": MB_F})).await;
    setup.discogs.serve_search(
        "q",
        &format!("{ARTIST} Title F"),
        discogs_results(&[(9103, "Title F")]),
    );
    setup.discogs.serve(
        "/releases/9103",
        discogs_release(9103, "Title F", None, None, TRACKS),
    );
    run(&mut setup.browser, json!({"releases": {"ids": [f]}})).await;
    let link = link_of(&mut setup.browser, f).await;
    let id = link["id"].clone();

    // A barcode the Release doesn't have: graded, not dropped.
    setup.discogs.serve_search(
        "barcode",
        "4900000000031",
        discogs_results(&[(9110, "Title F (Reissue)")]),
    );
    setup.discogs.serve(
        "/releases/9110",
        discogs_release(
            9110,
            "Title F (Reissue)",
            Some("4900000000031"),
            None,
            &[&[200_000]],
        ),
    );
    let found = ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"barcode": "4900000000031"})),
        )
        .await);
    assert_eq!(found["candidates"][0]["external_id"], "9110");
    assert_eq!(found["candidates"][0]["strength"], "weak");
    assert_eq!(
        found["candidates"][0]["track_comparison"],
        json!([["agrees", "missing"], ["missing"]])
    );
    assert!(found["suggested_link"].is_null());
    assert_eq!(
        candidate_ids(&link_of(&mut setup.browser, f).await),
        ["9103"],
        "not kept"
    );

    // Free text, kept: it joins the candidates with its document.
    setup
        .discogs
        .serve_search("q", "title f japan", discogs_results(&[(9111, "Title F")]));
    setup.discogs.serve(
        "/releases/9111",
        discogs_release(9111, "Title F", None, None, TRACKS),
    );
    let found = ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"text": "title f japan", "keep": true})),
        )
        .await);
    assert_eq!(found["candidates"][0]["why"], "the artist and title agree");
    let kept = &found["suggested_link"];
    let mut ids = candidate_ids(kept);
    ids.sort();
    assert_eq!(ids, ["9103", "9111"]);
    setup.discogs.clear_requests();
    ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/link"),
            Some(json!({"external_id": "9111"})),
        )
        .await);
    assert!(setup.discogs.requests().is_empty(), "its document was kept");
    assert_eq!(
        ok(setup.browser.get(&format!("/api/releases/{f}")).await)["discogs_id"],
        9111
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_sheet_grades_an_id_before_it_is_linked(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let d = release(
        &mut setup,
        "Title D",
        json!({"musicbrainz_id": MB_D, "barcode": "4900000000017"}),
    )
    .await;
    run(&mut setup.browser, json!({"releases": {"ids": [d]}})).await;
    // Nothing was found; a lookup failing keeps no row either, so make one
    // by hand as a search that found nothing listed would.
    sqlx::query(
        "INSERT INTO suggested_links (kind, release_id, source, lookup_failed)
         VALUES ('release', $1, 'discogs', 'Discogs didn''t answer')",
    )
    .bind(d)
    .execute(&pool)
    .await
    .unwrap();
    let id = link_of(&mut setup.browser, d).await["id"].clone();
    setup.discogs.serve(
        "/releases/9120",
        discogs_release(9120, "Title D", Some("4900000000017"), None, TRACKS),
    );
    let found = ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/candidate"),
            Some(json!({"external_id": "https://www.discogs.com/release/9120-Title-D"})),
        )
        .await);
    let candidate = &found["candidates"][0];
    assert_eq!(candidate["external_id"], "9120");
    assert_eq!(candidate["strength"], "good");
    assert_eq!(
        candidate["track_comparison"],
        json!([["agrees", "agrees"], ["agrees"]])
    );
    let missing = setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/candidate"),
            Some(json!({"external_id": "9999999"})),
        )
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND, "{:?}", missing.body);
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"barcode": "1", "text": "two"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_sheet_searches_discogs_only_with_an_account(pool: PgPool) {
    let mut setup = setup(&pool, false).await;
    let a = release(&mut setup, "Title A", json!({"musicbrainz_id": MB_A})).await;
    sqlx::query(
        "INSERT INTO suggested_links (kind, release_id, source, lookup_failed)
         VALUES ('release', $1, 'discogs', 'Discogs didn''t answer')",
    )
    .bind(a)
    .execute(&pool)
    .await
    .unwrap();
    let id = link_of(&mut setup.browser, a).await["id"].clone();
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"text": "title a"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_sheet_searches_and_grades_artists(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[0], 9601),
        (MB_X, 501),
    )
    .await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[1], 9602),
        (MB_X, 501),
    )
    .await;
    run(
        &mut setup.browser,
        json!({"artists": {"ids": [x]}, "source": "discogs"}),
    )
    .await;
    let id = artist_link_of(&mut setup.browser, x).await["id"].clone();

    // Every result of a name search, the one the Releases name Strong.
    setup.discogs.serve_artist_search(
        "Artist X",
        json!({"pagination": {"page": 1, "pages": 1, "per_page": 5, "items": 2, "urls": {}},
               "results": [{"id": 505, "title": "Artist X (3)"}, {"id": 501, "title": "Artist X (2)"}]}),
    );
    setup
        .discogs
        .serve("/artists/505", json!({"id": 505, "name": "Artist X (3)"}));
    setup
        .discogs
        .serve("/artists/501", json!({"id": 501, "name": "Artist X (2)"}));
    let found = ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"text": "Artist X"})),
        )
        .await);
    let candidates = found["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2, "{found}");
    assert_eq!(candidates[0]["external_id"], "501");
    assert_eq!(candidates[0]["strength"], "strong");
    assert_eq!(
        candidates[0]["artist"]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(candidates[1]["external_id"], "505");
    assert_eq!(candidates[1]["strength"], "weak");
    assert_eq!(
        candidates[1]["why"],
        "its name is one of the Artist's names"
    );

    // An artist given by link.
    let found = ok(setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/candidate"),
            Some(
                json!({"external_id": "https://www.discogs.com/artist/505-Artist-X", "keep": true}),
            ),
        )
        .await);
    assert_eq!(found["candidates"][0]["title"], "Artist X");
    let mut ids = candidate_ids(&found["suggested_link"]);
    ids.sort();
    assert_eq!(ids, ["501", "505"]);
    let refused = setup
        .browser
        .post(
            &format!("/api/suggested-links/{id}/search"),
            Some(json!({"barcode": "4900000000017"})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

// ---- The lists' marks (#709) ------------------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_lists_mark_and_count_what_waits(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, _] = strong_world(&mut setup).await;
    let x = artist(&mut setup, "Artist X", json!({"musicbrainz_id": MB_X})).await;
    release_of_both(
        &mut setup,
        &pool,
        x,
        "Artist X",
        (MB_REL[0], 9601),
        (MB_X, 501),
    )
    .await;
    run(
        &mut setup.browser,
        json!({"releases": {"ids": [a, b]}, "artists": {"ids": [x]}}),
    )
    .await;
    let marks = |page: &Value, of: &str| -> Vec<(i64, Value)> {
        page[of]
            .as_array()
            .unwrap()
            .iter()
            .zip(page["suggested_links"].as_array().unwrap())
            .map(|(item, mark)| (item["id"].as_i64().unwrap(), mark.clone()))
            .collect()
    };
    let page = ok(setup.browser.get("/api/releases?limit=200").await);
    let releases = marks(&page, "releases");
    assert!(releases.contains(&(a, json!("discogs"))), "{releases:?}");
    assert!(
        releases.contains(&(b, json!("musicbrainz"))),
        "{releases:?}"
    );
    assert_eq!(
        releases.iter().filter(|(_, mark)| !mark.is_null()).count(),
        2
    );
    let summary = ok(setup.browser.get("/api/releases/summary").await);
    assert_eq!(summary["suggested_links"], 2);
    let page = ok(setup.browser.get("/api/artists?limit=200").await);
    assert!(marks(&page, "artists").contains(&(x, json!("discogs"))));
    let summary = ok(setup.browser.get("/api/artists/summary").await);
    assert_eq!(summary["suggested_links"], 1);

    // Dismissed, or linked by hand meanwhile, it no longer waits.
    let id = link_of(&mut setup.browser, a).await["id"].clone();
    ok(setup
        .browser
        .patch(
            &format!("/api/suggested-links/{id}"),
            json!({"dismissed": true}),
        )
        .await);
    sqlx::query("UPDATE releases SET musicbrainz_id = $1 WHERE id = $2")
        .bind(MB_H.parse::<uuid::Uuid>().unwrap())
        .bind(b)
        .execute(&pool)
        .await
        .unwrap();
    let summary = ok(setup.browser.get("/api/releases/summary").await);
    assert_eq!(summary["suggested_links"], 0);
    let page = ok(setup.browser.get("/api/releases?limit=200").await);
    assert!(
        marks(&page, "releases")
            .iter()
            .all(|(_, mark)| mark.is_null())
    );
}

// ---- The last finished search (#710) ----------------------------------------

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_search_before_is_kept_beside_the_latest(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let [a, b, _] = strong_world(&mut setup).await;
    assert!(ok(setup.browser.get("/api/link-search").await)["previous"].is_null());
    let first = run(&mut setup.browser, json!({"releases": {"ids": [a]}})).await;
    assert!(ok(setup.browser.get("/api/link-search").await)["previous"].is_null());
    run(&mut setup.browser, json!({"releases": {"ids": [b]}})).await;
    let status = ok(setup.browser.get("/api/link-search").await);
    assert_eq!(status["search"]["total"], 1);
    assert_eq!(status["previous"], first, "as it ended");
    assert_eq!(status["previous"]["state"], "finished");
    assert_eq!(status["previous"]["started_by"], "Kim");
}

// ---- Artist candidates' releases (#715) -------------------------------------

/// Utada Hikaru on MusicBrainz, whose first page of releases is recorded.
const UTADA: &str = "b539e453-c4fe-47e3-8a07-8517eac74429";
/// The first of them.
const UTADA_FIRST: &str = "0124e1ff-ffd3-4ef5-8600-1323a96d6b7c";

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_same_name_artists_are_told_apart_by_their_releases(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    let z = artist(&mut setup, "Utada Hikaru", json!({"discogs_id": 900})).await;
    // One of the recorded releases is here.
    release(&mut setup, "Here", json!({"musicbrainz_id": UTADA_FIRST})).await;
    setup.musicbrainz.serve_artist_search(
        "artist:\"Utada Hikaru\" OR alias:\"Utada Hikaru\" OR sortname:\"Utada Hikaru\"",
        json!({"artists": [
            {"id": UTADA, "name": "Utada Hikaru", "sort-name": "Utada, Hikaru"},
            {"id": MB_W2, "name": "Utada Hikaru", "sort-name": "Utada, Hikaru"},
        ]}),
    );
    setup.musicbrainz.serve(
        &format!("/ws/2/artist/{MB_W2}"),
        json!({"id": MB_W2, "name": "Utada Hikaru", "sort-name": "Utada, Hikaru",
               "disambiguation": "another one"}),
    );
    run(
        &mut setup.browser,
        json!({"artists": {"ids": [z]}, "source": "musicbrainz"}),
    )
    .await;
    let link = artist_link_of(&mut setup.browser, z).await;
    let by_id = |id: &str| {
        link["candidates"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["external_id"] == id)
            .unwrap_or_else(|| panic!("{id} in {link}"))
            .clone()
    };
    let utada = by_id(UTADA);
    assert_eq!(utada["artist"]["releases"], 379);
    assert_eq!(utada["artist"]["releases_browsed"], 100);
    assert_eq!(utada["artist"]["releases_here"], 1);
    let other = by_id(MB_W2);
    assert_eq!(other["artist"]["releases"], 0);
    assert_eq!(other["artist"]["releases_here"], 0);
    let browses = setup
        .musicbrainz
        .requests()
        .iter()
        .filter(|r| r.path == "/ws/2/release" && r.query.contains_key("artist"))
        .count();
    assert_eq!(browses, 2, "one each");

    // One candidate alone needs no telling apart: no browse.
    let y = artist(&mut setup, "Artist Y", json!({"discogs_id": 601})).await;
    setup.musicbrainz.serve_url(
        "https://www.discogs.com/artist/601",
        json!({"id": "6a9a4f3e-0000-4000-8000-0000000000fd", "relations": [
            {"type": "discogs", "target-type": "artist", "direction": "backward",
             "artist": {"id": MB_Y, "name": "Artist Y"}}]}),
    );
    setup.musicbrainz.clear_requests();
    run(
        &mut setup.browser,
        json!({"artists": {"ids": [y]}, "source": "musicbrainz"}),
    )
    .await;
    let link = artist_link_of(&mut setup.browser, y).await;
    assert!(link["candidates"][0]["artist"]["releases"].is_null());
    assert!(
        !setup
            .musicbrainz
            .requests()
            .iter()
            .any(|r| r.query.contains_key("artist"))
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_catalogue_number_of_ours_and_our_snapshots_is_searched_and_graded(pool: PgPool) {
    let mut setup = setup(&pool, true).await;
    // Its second catalogue number is the only one Discogs has (#863).
    let g = release(
        &mut setup,
        "Title G",
        json!({"musicbrainz_id": MB_G, "labels": [
            {"label": "Example Records", "catalogue_number": "EXR-1001"},
            {"label": "Example Records", "catalogue_number": "EXR-1002"},
        ]}),
    )
    .await;
    setup.musicbrainz.serve(
        &format!("/ws/2/release/{MB_G}"),
        mb_release(MB_G, "Title G", None, TRACKS),
    );
    setup
        .discogs
        .serve_search("catno", "EXR-1002", discogs_results(&[(9106, "Title G")]));
    setup.discogs.serve(
        "/releases/9106",
        discogs_release(
            9106,
            "Title G",
            None,
            Some(("Example Records", "EXR-1002")),
            TRACKS,
        ),
    );
    // No Labels of its own, but its MusicBrainz Snapshot has one, never
    // pulled.
    let h = release(&mut setup, "Title H", json!({"musicbrainz_id": MB_H})).await;
    let mut snapshot = mb_release(MB_H, "Title H", None, TRACKS);
    snapshot["label-info"] = json!([{
        "catalog-number": "EXR-2002",
        "label": {"id": "6a9a4f3e-0000-4000-8000-0000000000aa", "name": "Example Records"},
    }]);
    setup
        .musicbrainz
        .serve(&format!("/ws/2/release/{MB_H}"), snapshot);
    setup
        .discogs
        .serve_search("catno", "EXR-2002", discogs_results(&[(9107, "Title H")]));
    setup.discogs.serve(
        "/releases/9107",
        discogs_release(
            9107,
            "Title H",
            None,
            Some(("Example Records", "EXR-2002")),
            TRACKS,
        ),
    );

    let search = run(
        &mut setup.browser,
        json!({"releases": {"ids": [g, h]}, "source": "discogs"}),
    )
    .await;
    assert_eq!(search["state"], "finished", "{search}");
    for (release, candidate) in [(g, "9106"), (h, "9107")] {
        let link = link_of(&mut setup.browser, release).await;
        assert_eq!(candidate_ids(&link), [candidate], "{link}");
        assert_eq!(link["candidates"][0]["strength"], "good", "{link}");
    }
    // Both of G's catalogue numbers were asked for.
    let asked: Vec<String> = setup
        .discogs
        .requests()
        .iter()
        .filter_map(|request| request.query.get("catno").cloned())
        .collect();
    assert!(asked.contains(&"EXR-1001".to_owned()), "{asked:?}");
    assert!(asked.contains(&"EXR-1002".to_owned()), "{asked:?}");
}
