//! Merging one Artist into another (`POST /api/artists/{id}/merge`, #398).

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::auth::{self, Auth, Identity, session};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

async fn signed_in(pool: &PgPool) -> Browser {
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
    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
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

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

const MBID: &str = "0a1b2c3d-1111-4222-8333-444455556666";
const OTHER_MBID: &str = "0a1b2c3d-1111-4222-8333-777788889999";

/// The Artist to keep: linked to MusicBrainz only.
async fn harbor(browser: &mut Browser) -> Value {
    ok(browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Moonlit Harbor"}, "musicbrainz_id": MBID})),
        )
        .await)
}

/// Its duplicate from a Discogs import: spelt otherwise, linked to Discogs
/// only, with a Variant.
async fn harbour(browser: &mut Browser) -> Value {
    ok(browser
        .post(
            "/api/artists",
            Some(json!({
                "name": {"original": "Moonlit Harbour", "variants": [{"tag": "ja-Kana", "value": "ムーンリット・ハーバー"}]},
                "discogs_id": 7777001,
            })),
        )
        .await)
}

async fn release(browser: &mut Browser, title: &str, credit: Value, media: Value) -> Value {
    ok(browser
        .post(
            "/api/releases",
            Some(json!({"title": {"original": title}, "artist_credit": credit, "media": media})),
        )
        .await)
}

fn entries(credit: &Value) -> Vec<(i64, Option<String>)> {
    credit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["artist"]["id"].as_i64().unwrap(),
                entry["credited_name"]["original"]
                    .as_str()
                    .map(str::to_owned),
            )
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn credits_move_and_read_as_before(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let kept = harbor(&mut browser).await;
    let merged = harbour(&mut browser).await;
    let (kept_id, merged_id) = (id(&kept), id(&merged));

    // Its own Release, one crediting both, and a Track crediting it under a
    // name of its own on a third.
    let own = release(
        &mut browser,
        "Paper Lanterns",
        json!({"entries": [{"artist_id": merged_id}]}),
        json!([]),
    )
    .await;
    let both = release(
        &mut browser,
        "Tidal Lights",
        json!({"entries": [{"artist_id": kept_id, "join_phrase": " & "}, {"artist_id": merged_id}]}),
        json!([]),
    )
    .await;
    let guest = release(
        &mut browser,
        "Driftwood",
        json!({"entries": [{"artist_id": kept_id}]}),
        json!([{"position": 1, "tracks": [
            {"position": 1, "title": {"original": "Shore"}},
            {"position": 2, "title": {"original": "Guest"}, "artist_credit": {"entries": [
                {"artist_id": merged_id, "credited_name": {"original": "M. Harbour"}},
            ]}},
        ]}]),
    )
    .await;

    let merge = ok(browser
        .post(
            &format!("/api/artists/{merged_id}/merge"),
            Some(json!({"into": kept_id, "revision": merged["revision"], "into_revision": kept["revision"]})),
        )
        .await);
    assert_eq!(merge["releases"], 2);
    assert_eq!(merge["tracks"], 1);
    assert_eq!(merge["credited_names"], 2);
    assert_eq!(merge["musicbrainz_id"], "kept");
    assert_eq!(merge["discogs_id"], "moved");
    assert_eq!(
        merge["variants_added"],
        json!([{"tag": "ja-Kana", "value": "ムーンリット・ハーバー"}])
    );
    assert_eq!(merge["merged"]["id"], merged_id);

    // The kept Artist has both links and the Variant, its own name and one
    // revision more; the merged one is gone.
    let artist = ok(browser.get(&format!("/api/artists/{kept_id}")).await);
    assert_eq!(merge["artist"], artist);
    assert_eq!(artist["musicbrainz_id"], MBID);
    assert_eq!(artist["discogs_id"], 7777001);
    assert_eq!(artist["name"]["original"], "Moonlit Harbor");
    assert_eq!(artist["name"]["variants"][0]["tag"], "ja-Kana");
    assert_eq!(artist["revision"], kept["revision"].as_i64().unwrap() + 1);
    assert_error(
        &browser.get(&format!("/api/artists/{merged_id}")).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );

    // Every credit names the kept Artist and reads as it did; the two
    // entries of one credit stay two; a credited name of its own stays.
    let own_after = ok(browser.get(&format!("/api/releases/{}", id(&own))).await);
    assert_eq!(
        entries(&own_after["artist_credit"]),
        [(kept_id, Some("Moonlit Harbour".to_owned()))]
    );
    assert_eq!(own_after["artist_credit"]["original"], "Moonlit Harbour");
    assert_eq!(own_after["revision"], own["revision"].as_i64().unwrap() + 1);
    let both_after = ok(browser.get(&format!("/api/releases/{}", id(&both))).await);
    assert_eq!(
        entries(&both_after["artist_credit"]),
        [
            (kept_id, None),
            (kept_id, Some("Moonlit Harbour".to_owned()))
        ]
    );
    assert_eq!(
        both_after["artist_credit"]["original"],
        "Moonlit Harbor & Moonlit Harbour"
    );
    let guest_after = ok(browser.get(&format!("/api/releases/{}", id(&guest))).await);
    let track = &guest_after["media"][0]["tracks"][1]["artist_credit"];
    assert_eq!(entries(track), [(kept_id, Some("M. Harbour".to_owned()))]);
    assert_eq!(
        guest_after["revision"],
        guest["revision"].as_i64().unwrap() + 1
    );

    // A stale editor of a changed Release is refused rather than putting the
    // merged Artist back.
    let body = json!({"title": {"original": "Paper Lanterns"}, "artist_credit": {"entries": [{"artist_id": merged_id}]}});
    let request = Request::put(format!("/api/releases/{}", id(&own)))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, format!("\"{}\"", own["revision"]));
    let stale = browser.send(request, Body::from(body.to_string())).await;
    assert_error(
        &stale,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn same_originals_need_no_credited_names(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let kept = harbor(&mut browser).await;
    let merged = ok(browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Moonlit Harbor"}, "discogs_id": 7777001})),
        )
        .await);
    let own = release(
        &mut browser,
        "Paper Lanterns",
        json!({"entries": [{"artist_id": id(&merged)}]}),
        json!([]),
    )
    .await;
    let merge = ok(browser
        .post(
            &format!("/api/artists/{}/merge", id(&merged)),
            Some(json!({"into": id(&kept)})),
        )
        .await);
    assert_eq!(merge["credited_names"], 0);
    let after = ok(browser.get(&format!("/api/releases/{}", id(&own))).await);
    assert_eq!(entries(&after["artist_credit"]), [(id(&kept), None)]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_dry_run_changes_nothing(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let kept = harbor(&mut browser).await;
    let merged = harbour(&mut browser).await;
    let own = release(
        &mut browser,
        "Paper Lanterns",
        json!({"entries": [{"artist_id": id(&merged)}]}),
        json!([]),
    )
    .await;

    let dry = ok(browser
        .post(
            &format!("/api/artists/{}/merge", id(&merged)),
            Some(json!({"into": id(&kept), "dry_run": true})),
        )
        .await);
    assert_eq!(dry["releases"], 1);
    assert_eq!(dry["discogs_id"], "moved");
    assert_eq!(dry["artist"]["discogs_id"], 7777001);

    assert_eq!(
        ok(browser.get(&format!("/api/artists/{}", id(&kept))).await),
        kept
    );
    assert_eq!(
        ok(browser.get(&format!("/api/artists/{}", id(&merged))).await),
        merged
    );
    let after = ok(browser.get(&format!("/api/releases/{}", id(&own))).await);
    assert_eq!(after, own);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_clash_needs_a_choice(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let kept = harbor(&mut browser).await;
    let merged = ok(browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Moonlit Harbour"}, "musicbrainz_id": OTHER_MBID, "discogs_id": 7777001})),
        )
        .await);
    let url = format!("/api/artists/{}/merge", id(&merged));

    let dry = ok(browser
        .post(&url, Some(json!({"into": id(&kept), "dry_run": true})))
        .await);
    assert_eq!(dry["musicbrainz_id"], "clash");
    assert_eq!(dry["discogs_id"], "moved");

    let refused = browser.post(&url, Some(json!({"into": id(&kept)}))).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    assert!(
        refused.body["message"]
            .as_str()
            .unwrap()
            .contains("MusicBrainz artist ID"),
        "{:?}",
        refused.body
    );
    assert_eq!(
        ok(browser.get(&format!("/api/artists/{}", id(&merged))).await),
        merged
    );

    let merge = ok(browser
        .post(
            &url,
            Some(json!({"into": id(&kept), "musicbrainz_id": "merged"})),
        )
        .await);
    assert_eq!(merge["artist"]["musicbrainz_id"], OTHER_MBID);
    assert_eq!(merge["artist"]["discogs_id"], 7777001);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn revisions_and_bad_merges_are_refused(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let kept = harbor(&mut browser).await;
    let merged = harbour(&mut browser).await;
    let url = format!("/api/artists/{}/merge", id(&merged));

    for body in [
        json!({"into": id(&kept), "revision": 99}),
        json!({"into": id(&kept), "into_revision": 99}),
    ] {
        let response = browser.post(&url, Some(body)).await;
        assert_error(
            &response,
            StatusCode::PRECONDITION_FAILED,
            "precondition_failed",
        );
    }
    let itself = browser.post(&url, Some(json!({"into": id(&merged)}))).await;
    assert_error(&itself, StatusCode::BAD_REQUEST, "bad_request");
    let missing = browser.post(&url, Some(json!({"into": 999999}))).await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
    let missing = browser
        .post(
            "/api/artists/999999/merge",
            Some(json!({"into": id(&kept)})),
        )
        .await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
    // Nothing changed.
    assert_eq!(
        ok(browser.get(&format!("/api/artists/{}", id(&kept))).await),
        kept
    );
    assert_eq!(
        ok(browser.get(&format!("/api/artists/{}", id(&merged))).await),
        merged
    );
}
