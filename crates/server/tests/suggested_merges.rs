//! Suggested merges (`/api/suggested-merges`, #400): the search, against a
//! fake MusicBrainz, and dismissing and merging pairs.

use crate::support;

use std::time::Duration;

use axum::http::StatusCode;
use discurator_server::{
    auth::{self, Identity, session},
    router, users,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, fake_musicbrainz::FakeMusicBrainz};

async fn browser(pool: &PgPool, fake: &FakeMusicBrainz, subject: &str, admin: bool) -> Browser {
    let user = auth::sign_in(
        pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: subject.to_owned(),
            name: subject.to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    users::set_admin(pool, user.id, admin).await.unwrap();
    let token = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut state = support::state(pool.clone());
    state.musicbrainz = fake.client();
    let mut browser = Browser::new(router(state));
    browser.cookies.insert(session::COOKIE.to_owned(), token);
    browser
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

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

async fn artist(browser: &mut Browser, body: Value) -> i64 {
    id(&ok(browser.post("/api/artists", Some(body)).await))
}

async fn credit(browser: &mut Browser, title: &str, artist: i64) {
    ok(browser
        .post(
            "/api/releases",
            Some(json!({"title": {"original": title}, "artist_credit": {"entries": [{"artist_id": artist}]}})),
        )
        .await);
}

/// Run the search and wait for it to end; the list afterwards.
async fn search(browser: &mut Browser) -> Value {
    let started = browser.post("/api/suggested-merges/search", None).await;
    assert_eq!(started.status, StatusCode::ACCEPTED, "{:?}", started.body);
    for _ in 0..500 {
        let list = ok(browser.get("/api/suggested-merges").await);
        if list["search"]["state"] != "running" {
            assert_eq!(list["search"]["state"], "finished", "{list:?}");
            return list;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the search is still running");
}

/// Each pair as (kind, [ids], keep).
fn pairs(list: &Value) -> Vec<(String, [i64; 2], i64)> {
    list["merges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|merge| {
            (
                merge["kind"].as_str().unwrap().to_owned(),
                [
                    merge["artists"][0]["artist"]["id"].as_i64().unwrap(),
                    merge["artists"][1]["artist"]["id"].as_i64().unwrap(),
                ],
                merge["keep_id"].as_i64().unwrap(),
            )
        })
        .collect()
}

const HARBOR: &str = "0a1b2c3d-1111-4222-8333-444455556666";

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_search_finds_confirmed_and_possible_pairs(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    let mut admin = browser(&pool, &fake, "kim", true).await;
    // Confirmed: MusicBrainz ties the one's ID to the other's.
    let harbor = artist(
        &mut admin,
        json!({"name": {"original": "Moonlit Harbor"}, "musicbrainz_id": HARBOR}),
    )
    .await;
    let harbour = artist(
        &mut admin,
        json!({"name": {"original": "Moonlit Harbour"}, "discogs_id": 7001}),
    )
    .await;
    credit(&mut admin, "Tidal Lights", harbor).await;
    credit(&mut admin, "Paper Lanterns", harbor).await;
    credit(&mut admin, "Driftwood", harbour).await;
    // Possible: the same name but for "The", one with no links.
    let orchard = artist(
        &mut admin,
        json!({"name": {"original": "The Glass Orchard"}}),
    )
    .await;
    let orchard_discogs = artist(
        &mut admin,
        json!({"name": {"original": "Glass Orchard"}, "discogs_id": 7002}),
    )
    .await;
    // Never: both linked to MusicBrainz, differently.
    artist(&mut admin, json!({"name": {"original": "Static Meadow"}, "musicbrainz_id": "0a1b2c3d-1111-4222-8333-000000000001"})).await;
    artist(&mut admin, json!({"name": {"original": "Static Meadow"}, "musicbrainz_id": "0a1b2c3d-1111-4222-8333-000000000002"})).await;
    fake.serve_url(
        "https://www.discogs.com/artist/7001",
        json!({"resource": "https://www.discogs.com/artist/7001", "relations": [
            {"type": "discogs", "target-type": "artist", "artist": {"id": HARBOR, "name": "Moonlit Harbor"}},
        ]}),
    );
    // Those linked to MusicBrainz fetch their Snapshots after their saves
    // (#922): asked before the search, not by it.
    for linked in [
        HARBOR,
        "0a1b2c3d-1111-4222-8333-000000000001",
        "0a1b2c3d-1111-4222-8333-000000000002",
    ] {
        fake.wait_for(&format!("/ws/2/artist/{linked}")).await;
    }
    fake.clear_requests();

    let list = search(&mut admin).await;
    assert_eq!(
        pairs(&list),
        [
            ("confirmed".to_owned(), [harbor, harbour], harbor),
            ("possible".to_owned(), [orchard, orchard_discogs], orchard),
        ]
    );
    let first = &list["merges"][0];
    assert_eq!(first["artists"][0]["releases"], 2);
    assert_eq!(first["artists"][1]["releases"], 1);
    assert_eq!(list["search"]["confirmed"], 1);
    assert_eq!(list["search"]["possible"], 1);
    // The smaller side was asked: the two Artists with only a Discogs ID.
    assert_eq!(list["search"]["to_ask"], 2);
    assert_eq!(list["search"]["asked"], 2);
    let asked: Vec<String> = fake
        .requests()
        .iter()
        .map(|request| request.query["resource"].clone())
        .collect();
    assert_eq!(
        asked,
        [
            "https://www.discogs.com/artist/7001",
            "https://www.discogs.com/artist/7002"
        ]
    );

    // A dismissed pair stays dismissed, whatever later searches find.
    let possible = list["merges"][1]["id"].as_i64().unwrap();
    let dismissed = admin
        .post(&format!("/api/suggested-merges/{possible}/dismiss"), None)
        .await;
    assert_eq!(dismissed.status, StatusCode::NO_CONTENT);
    let list = search(&mut admin).await;
    assert_eq!(pairs(&list).len(), 1);
    assert_eq!(list["dismissed"], 1);

    // A pair whose Artist changes drops out until it's found again.
    ok(admin
        .put(
            &format!("/api/artists/{harbour}"),
            json!({"name": {"original": "Moonlit Harbour (Discogs)"}, "discogs_id": 7001}),
        )
        .await);
    assert_eq!(
        pairs(&ok(admin.get("/api/suggested-merges").await)).len(),
        0
    );
    let list = search(&mut admin).await;
    let confirmed = list["merges"][0]["id"].as_i64().unwrap();

    // Merging it: into the one to keep, which takes the Discogs ID; the
    // pair goes with the merged Artist. One not suggested is skipped.
    let merged = ok(admin
        .post(
            "/api/suggested-merges/merge",
            Some(json!({"merges": [{"id": confirmed}, {"id": 999999}]})),
        )
        .await);
    assert_eq!(merged["merged"], json!([confirmed]));
    assert_eq!(merged["skipped"][0]["id"], 999999);
    let kept = ok(admin.get(&format!("/api/artists/{harbor}")).await);
    assert_eq!(kept["discogs_id"], 7001);
    assert_eq!(
        admin.get(&format!("/api/artists/{harbour}")).await.status,
        StatusCode::NOT_FOUND
    );
    let list = ok(admin.get("/api/suggested-merges").await);
    assert_eq!(pairs(&list).len(), 0);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM suggested_merges")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 1, "only the dismissed pair is left");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn musicbrainz_failing_leaves_the_possible_pairs(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    let mut admin = browser(&pool, &fake, "kim", true).await;
    let harbor = artist(
        &mut admin,
        json!({"name": {"original": "Moonlit Harbor"}, "musicbrainz_id": HARBOR}),
    )
    .await;
    let harbour = artist(
        &mut admin,
        json!({"name": {"original": "Moonlit Harbor"}, "discogs_id": 7001}),
    )
    .await;
    fake.busy_for(100, None);
    let list = search(&mut admin).await;
    assert_eq!(
        pairs(&list),
        [("possible".to_owned(), [harbor, harbour], harbor)]
    );
    assert_eq!(list["search"]["failed"], 1);

    // Kept the other way round, as picked; one not of the pair is refused.
    let pair = list["merges"][0]["id"].as_i64().unwrap();
    let wrong = ok(admin
        .post(
            "/api/suggested-merges/merge",
            Some(json!({"merges": [{"id": pair, "keep_id": 999999}]})),
        )
        .await);
    assert_eq!(wrong["merged"], json!([]));
    let merged = ok(admin
        .post(
            "/api/suggested-merges/merge",
            Some(json!({"merges": [{"id": pair, "keep_id": harbour}]})),
        )
        .await);
    assert_eq!(merged["merged"], json!([pair]));
    let kept = ok(admin.get(&format!("/api/artists/{harbour}")).await);
    assert_eq!(kept["musicbrainz_id"], HARBOR);
    assert_eq!(
        admin.get(&format!("/api/artists/{harbor}")).await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_admin_searches_and_a_list_needs_no_search(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    let mut user = browser(&pool, &fake, "sam", false).await;
    let list = ok(user.get("/api/suggested-merges").await);
    assert_eq!(list, json!({"merges": [], "dismissed": 0, "search": null}));
    let refused = user.post("/api/suggested-merges/search", None).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{:?}", refused.body);
    let missing = user.post("/api/suggested-merges/999/dismiss", None).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let empty = user
        .post("/api/suggested-merges/merge", Some(json!({"merges": []})))
        .await;
    assert_eq!(empty.status, StatusCode::BAD_REQUEST);
}

/// Each listed pair's id.
fn listed(list: &Value) -> Vec<i64> {
    list["merges"].as_array().unwrap().iter().map(id).collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_dismissed_pair_is_listed_and_brought_back(pool: PgPool) {
    let fake = FakeMusicBrainz::start().await;
    let mut admin = browser(&pool, &fake, "kim", true).await;
    let mut user = browser(&pool, &fake, "sam", false).await;
    let mut twins = Vec::new();
    for name in ["Glass Orchard", "Moonlit Harbor", "Static Meadow"] {
        let one = artist(&mut admin, json!({"name": {"original": name}})).await;
        let other = artist(
            &mut admin,
            json!({"name": {"original": format!("The {name}")}}),
        )
        .await;
        twins.push([one, other]);
    }
    let found = listed(&search(&mut admin).await);
    let [orchard, harbor, meadow] = found[..] else {
        panic!("{found:?}")
    };
    let mut dismiss = async |pair: i64| {
        let url = format!("/api/suggested-merges/{pair}/dismiss");
        ok(user.post(&url, None).await)
    };
    dismiss(harbor).await;
    dismiss(orchard).await;
    let rename = |name: &str| json!({"name": {"original": name}});
    // Dismissed before there was a way back, and its Artist changed since.
    sqlx::query(
        "UPDATE suggested_merges SET dismissed_at = now() - interval '1 year' WHERE id = $1",
    )
    .bind(harbor)
    .execute(&pool)
    .await
    .unwrap();
    let url = format!("/api/artists/{}", twins[1][0]);
    ok(admin.put(&url, rename("Moonlit Harbour")).await);

    // The latest first, and neither is among those suggested.
    let list = ok(user.get("/api/suggested-merges?dismissed=true").await);
    assert_eq!(listed(&list), [orchard, harbor]);
    assert_eq!(list["dismissed"], 2);
    let pair = &list["merges"][1];
    assert_eq!(
        pair["artists"][0]["artist"]["name"]["original"],
        "Moonlit Harbour"
    );
    assert!(pair["dismissed_at"].is_string());
    let list = ok(user.get("/api/suggested-merges").await);
    assert_eq!(listed(&list), [meadow]);
    assert_eq!(list["merges"][0]["dismissed_at"], Value::Null);
    // A dismissed one isn't merged until it's back.
    let merge = json!({"merges": [{"id": harbor}]});
    let done = ok(user
        .post("/api/suggested-merges/merge", Some(merge.clone()))
        .await);
    assert_eq!(done["merged"], json!([]));

    // Any User brings one back, once or twice, though its Artist changed.
    for _ in 0..2 {
        let url = format!("/api/suggested-merges/{harbor}/undismiss");
        let back = user.post(&url, None).await;
        assert_eq!(back.status, StatusCode::NO_CONTENT, "{:?}", back.body);
    }
    let list = ok(user.get("/api/suggested-merges").await);
    assert_eq!(listed(&list), [harbor, meadow]);
    assert_eq!(list["dismissed"], 1);
    let done = ok(user.post("/api/suggested-merges/merge", Some(merge)).await);
    assert_eq!(done["merged"], json!([harbor]));

    // Another is found by the next search too, once it's back.
    let url = format!("/api/suggested-merges/{orchard}/undismiss");
    ok(user.post(&url, None).await);
    assert_eq!(
        search(&mut admin).await["merges"].as_array().unwrap().len(),
        2
    );

    // One whose Artists are linked apart now isn't suggested again.
    let list = ok(user.get("/api/suggested-merges").await);
    let last = listed(&list)[1];
    ok(user
        .post(&format!("/api/suggested-merges/{last}/dismiss"), None)
        .await);
    for (artist, discogs) in twins[2].iter().zip([7001, 7002]) {
        let mut input = rename("Static Meadow");
        input["discogs_id"] = json!(discogs);
        ok(admin.put(&format!("/api/artists/{artist}"), input).await);
    }
    let url = format!("/api/suggested-merges/{last}/undismiss");
    let refused = user.post(&url, None).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{:?}", refused.body);
    let list = ok(user.get("/api/suggested-merges?dismissed=true").await);
    assert_eq!(listed(&list), [last]);

    // It goes with either Artist, and then there is nothing to bring back.
    ok(admin.delete(&format!("/api/artists/{}", twins[2][0])).await);
    let list = ok(user.get("/api/suggested-merges?dismissed=true").await);
    assert_eq!(listed(&list), [] as [i64; 0]);
    let missing = user.post(&url, None).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}
