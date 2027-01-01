//! Artists (`/api/artists`) and Artist credits
//! (`/api/artist-credits/preview`, and the store Releases and Tracks use).

use crate::support;

use axum::http::StatusCode;
use discurator_server::{
    artist_credits::{self, ArtistCreditInput},
    auth::{self, Auth, Identity, session},
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response};

/// A browser with a signed-in User's session.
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

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

/// Create an Artist from `body` and return it.
async fn create(browser: &mut Browser, body: Value) -> Value {
    let response = browser.post("/api/artists", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

fn utada() -> Value {
    json!({
        "name": {
            "original": "宇多田ヒカル",
            "variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}],
        },
        "sort_name": "Utada, Hikaru",
        "musicbrainz_id": "6b1e8a2c-9a4a-4b16-8a64-0b2b1a0d6f3e",
        "discogs_id": 52616,
    })
}

fn shiina() -> Value {
    json!({
        "name": {
            "original": "椎名林檎",
            "variants": [
                {"tag": "ja-Latn", "value": "Shiina Ringo"},
                {"tag": "en", "value": "Ringo Sheena"},
            ],
        },
        "sort_name": "Shiina, Ringo",
    })
}

fn id(artist: &Value) -> i64 {
    artist["id"].as_i64().unwrap()
}

/// The sort names of a page's Artists, in order.
fn sort_names(page: &Value) -> Vec<&str> {
    page["artists"]
        .as_array()
        .unwrap()
        .iter()
        .map(|artist| artist["sort_name"].as_str().unwrap())
        .collect()
}

async fn search(browser: &mut Browser, query: &str) -> Vec<String> {
    let response = browser
        .get(&format!("/api/artists?q={}", encode(query)))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    sort_names(&response.body)
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// Percent-encode `value` for a query string.
fn encode(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (byte as char).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_can_be_created_read_replaced_and_deleted(pool: PgPool) {
    let mut browser = signed_in(&pool).await;

    let artist = create(&mut browser, utada()).await;
    let mut name = utada()["name"].clone();
    name["display"] = json!({"value": "宇多田ヒカル", "tag": null});
    assert_eq!(artist["name"], name);
    assert_eq!(artist["sort_name"], "Utada, Hikaru");
    assert_eq!(
        artist["musicbrainz_id"],
        "6b1e8a2c-9a4a-4b16-8a64-0b2b1a0d6f3e"
    );
    assert_eq!(artist["discogs_id"], 52616);
    let url = format!("/api/artists/{}", id(&artist));
    assert_eq!(browser.get(&url).await.body, artist);

    // The sort name defaults to the Original; the IDs are optional.
    let plain = create(&mut browser, json!({"name": {"original": "  Björk "}})).await;
    assert_eq!(
        plain["name"],
        json!({"original": "Björk", "variants": [], "display": {"value": "Björk", "tag": null}})
    );
    assert_eq!(plain["sort_name"], "Björk");
    assert_eq!(plain["musicbrainz_id"], Value::Null);
    assert_eq!(plain["discogs_id"], Value::Null);

    // Replacing changes everything, Variants included, and clears what is
    // left out.
    let replaced = browser
        .put(
            &url,
            json!({
                "name": {
                    "original": "宇多田ヒカル",
                    "variants": [
                        {"tag": "ja-Latn", "value": "Utada Hikaru"},
                        {"tag": "en", "value": "Hikki"},
                    ],
                },
                "sort_name": "Utada Hikaru",
                "discogs_id": 52616,
            }),
        )
        .await;
    assert_eq!(replaced.status, StatusCode::OK, "{:?}", replaced.body);
    assert_eq!(replaced.body["name"]["variants"][0]["value"], "Hikki");
    assert_eq!(replaced.body["sort_name"], "Utada Hikaru");
    assert_eq!(replaced.body["musicbrainz_id"], Value::Null);
    assert_eq!(replaced.body["created_at"], artist["created_at"]);
    assert_eq!(browser.get(&url).await.body, replaced.body);

    let deleted = browser.delete(&url).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_error(&browser.get(&url).await, StatusCode::NOT_FOUND, "not_found");
    assert_error(
        &browser.delete(&url).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    // Its name went with it; Björk's is left.
    let texts: i64 = sqlx::query_scalar("SELECT count(*) FROM texts")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(texts, 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn bad_input_is_refused(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    for body in [
        json!({"name": {"original": " "}}),
        json!({"name": {"original": "東京", "variants": [{"tag": "jp-Latn", "value": "Tokyo"}]}}),
        json!({"name": {"original": "A"}, "sort_name": ""}),
        json!({"name": {"original": "A"}, "discogs_id": 0}),
        json!({"name": {"original": "A"}, "musicbrainz_id": "not-a-uuid"}),
        json!({"name": {"original": "A"}, "aliases": []}),
    ] {
        let response = browser.post("/api/artists", Some(body.clone())).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
    let missing = browser
        .put("/api/artists/999", json!({"name": {"original": "A"}}))
        .await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn external_ids_are_unique(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    create(&mut browser, utada()).await;
    let other = create(&mut browser, shiina()).await;

    let mut same_musicbrainz = shiina();
    same_musicbrainz["musicbrainz_id"] = utada()["musicbrainz_id"].clone();
    let taken = browser
        .post("/api/artists", Some(same_musicbrainz.clone()))
        .await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    assert!(
        taken.body["message"]
            .as_str()
            .unwrap()
            .contains("MusicBrainz artist ID 6b1e8a2c-9a4a-4b16-8a64-0b2b1a0d6f3e"),
        "{:?}",
        taken.body
    );

    let mut same_discogs = shiina();
    same_discogs["discogs_id"] = json!(52616);
    let replaced = browser
        .put(&format!("/api/artists/{}", id(&other)), same_discogs)
        .await;
    assert_error(&replaced, StatusCode::CONFLICT, "conflict");
    assert!(
        replaced.body["message"]
            .as_str()
            .unwrap()
            .contains("Discogs artist ID 52616"),
        "{:?}",
        replaced.body
    );
    // The refused replace changed nothing, the name included.
    let unchanged = browser.get(&format!("/api/artists/{}", id(&other))).await;
    assert_eq!(unchanged.body, other);

    // The conflict names the Artist that has the ID (#397), so a client
    // can link to it.
    for (response, field) in [(&taken, "musicbrainz_id"), (&replaced, "discogs_id")] {
        assert_eq!(
            response.body["held_by"]["id"],
            json!(id(&holder_of(&mut browser, field).await)),
            "{field}"
        );
        assert_eq!(response.body["held_by"]["name"]["original"], "宇多田ヒカル");
    }
    assert!(
        taken.body["message"]
            .as_str()
            .unwrap()
            .starts_with("宇多田ヒカル already has"),
        "{:?}",
        taken.body
    );
    // Another error has no `held_by`.
    let missing = browser.get("/api/artists/999999").await;
    assert!(missing.body.get("held_by").is_none(), "{:?}", missing.body);
    // Its own IDs don't clash with themselves.
    let utada_id = id(&holder_of(&mut browser, "musicbrainz_id").await);
    let same = browser
        .put(&format!("/api/artists/{utada_id}"), utada())
        .await;
    assert_eq!(same.status, StatusCode::OK, "{:?}", same.body);

    // Artists without IDs don't clash with each other.
    create(&mut browser, json!({"name": {"original": "A"}})).await;
    create(&mut browser, json!({"name": {"original": "B"}})).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_are_listed_by_sort_name_in_pages(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    for sort_name in ["beatles, The", "Abba", "Utada, Hikaru", "Cocteau Twins"] {
        create(
            &mut browser,
            json!({"name": {"original": sort_name}, "sort_name": sort_name}),
        )
        .await;
    }

    let all = browser.get("/api/artists").await;
    assert_eq!(all.status, StatusCode::OK);
    assert_eq!(all.body["total"], 4);
    assert_eq!(
        sort_names(&all.body),
        ["Abba", "beatles, The", "Cocteau Twins", "Utada, Hikaru"]
    );
    let second = browser.get("/api/artists?limit=2&offset=2").await;
    assert_eq!(second.body["total"], 4);
    assert_eq!(sort_names(&second.body), ["Cocteau Twins", "Utada, Hikaru"]);
    let past_the_end = browser.get("/api/artists?offset=10").await;
    assert_eq!(past_the_end.body["total"], 4);
    assert_eq!(sort_names(&past_the_end.body), Vec::<&str>::new());

    for query in [
        "limit=0",
        "limit=201",
        "offset=-1",
        "limit=many",
        "colour=red",
    ] {
        assert_error(
            &browser.get(&format!("/api/artists?{query}")).await,
            StatusCode::BAD_REQUEST,
            "bad_request",
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_matches_any_name_form(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    create(&mut browser, utada()).await;
    create(&mut browser, shiina()).await;
    create(
        &mut browser,
        json!({"name": {"original": "The Beatles"}, "sort_name": "Beatles, The"}),
    )
    .await;

    // The Original, whole or in part.
    assert_eq!(
        search(&mut browser, "宇多田ヒカル").await,
        ["Utada, Hikaru"]
    );
    assert_eq!(search(&mut browser, "林檎").await, ["Shiina, Ringo"]);
    // A ja-Latn romanisation, partial and in any case.
    assert_eq!(search(&mut browser, "utada hik").await, ["Utada, Hikaru"]);
    assert_eq!(search(&mut browser, "HIKARU").await, ["Utada, Hikaru"]);
    // An English Variant.
    assert_eq!(search(&mut browser, "sheena").await, ["Shiina, Ringo"]);
    // The sort name.
    assert_eq!(search(&mut browser, "beatles, t").await, ["Beatles, The"]);
    // Slightly misspelt, by word similarity.
    assert_eq!(search(&mut browser, "utada hikru").await, ["Utada, Hikaru"]);
    assert_eq!(search(&mut browser, "ringo").await, ["Shiina, Ringo"]);
    assert!(search(&mut browser, "Radiohead").await.is_empty());
    // Wildcards are taken literally.
    assert!(search(&mut browser, "%").await.is_empty());
    assert!(search(&mut browser, "_").await.is_empty());

    // An empty search lists everyone.
    assert_eq!(search(&mut browser, " ").await.len(), 3);
    // Search results are paged and counted like the list.
    let page = browser.get("/api/artists?q=a&limit=1").await;
    assert_eq!(page.body["total"], 3);
    assert_eq!(page.body["artists"].as_array().unwrap().len(), 1);

    let long = "x".repeat(201);
    assert_error(
        &browser.get(&format!("/api/artists?q={long}")).await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
}

/// The sort names a search lists, and the total it gives.
async fn search_with_total(browser: &mut Browser, query: &str) -> (Vec<String>, i64) {
    let response = browser
        .get(&format!("/api/artists?q={}", encode(query)))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let names = sort_names(&response.body)
        .into_iter()
        .map(str::to_owned)
        .collect();
    (names, response.body["total"].as_i64().unwrap())
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn search_counts_what_it_lists(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    create(&mut browser, utada()).await;
    create(
        &mut browser,
        json!({"name": {"original": "Björk"}, "sort_name": "Björk"}),
    )
    .await;
    create(
        &mut browser,
        json!({"name": {"original": "100% Pure"}, "sort_name": "100% Pure"}),
    )
    .await;

    // The total folds the search as the page does: accents and case.
    for query in ["Björk", "BJORK", "björk"] {
        assert_eq!(
            search_with_total(&mut browser, query).await,
            (vec!["Björk".to_owned()], 1),
            "{query}"
        );
    }
    assert_eq!(
        search_with_total(&mut browser, "UTADA").await,
        (vec!["Utada, Hikaru".to_owned()], 1)
    );
    // A full-width '％' folds to '%', which is still taken literally.
    for query in ["％", "0％"] {
        assert_eq!(
            search_with_total(&mut browser, query).await,
            (vec!["100% Pure".to_owned()], 1),
            "{query}"
        );
    }
    assert_eq!(search_with_total(&mut browser, "＿").await, (vec![], 0));

    // A page past the end still has the total.
    let page = browser.get("/api/artists?q=bjork&offset=5").await;
    assert_eq!(page.body["total"], 1, "{:?}", page.body);
    assert_eq!(page.body["artists"], json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn credits_keep_their_order_and_joining_phrases(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let utada = create(&mut browser, utada()).await;
    let shiina = create(&mut browser, shiina()).await;

    let preview = browser
        .post(
            "/api/artist-credits/preview",
            Some(json!({
                "entries": [
                    {"artist_id": id(&shiina), "join_phrase": " × "},
                    {"artist_id": id(&utada), "credited_name": {"original": "ヒカル"}},
                ],
            })),
        )
        .await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    assert_eq!(preview.body["original"], "椎名林檎 × ヒカル");
    let entries = preview.body["entries"].as_array().unwrap();
    assert_eq!(entries[0]["artist"], shiina);
    assert_eq!(entries[0]["credited_name"], Value::Null);
    assert_eq!(entries[0]["join_phrase"], " × ");
    assert_eq!(entries[1]["artist"], utada);
    assert_eq!(entries[1]["credited_name"]["original"], "ヒカル");
    assert_eq!(entries[1]["join_phrase"], "");

    for body in [
        json!({"entries": []}),
        json!({"entries": [{"artist_id": 999}]}),
        json!({"entries": [{"artist_id": id(&utada), "join_phrase": "\n"}]}),
        json!([{"artist_id": id(&utada)}]),
    ] {
        let response = browser
            .post("/api/artist-credits/preview", Some(body))
            .await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }

    // Stored as a Release or Track will store it, then loaded back.
    let input: ArtistCreditInput = serde_json::from_value(json!({
        "entries": [
            {"artist_id": id(&utada), "join_phrase": " feat. "},
            {"artist_id": id(&shiina), "join_phrase": " & "},
            {"artist_id": id(&utada), "credited_name": {"original": "Hikki"}},
        ],
    }))
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let credit_id = artist_credits::insert(&mut conn, &input).await.unwrap();
    let credit = artist_credits::load(&mut conn, credit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(credit.original, "宇多田ヒカル feat. 椎名林檎 & Hikki");
    let preferences = discurator_server::text::Preferences::parse(&["ja-Latn"]).unwrap();
    assert_eq!(
        credit.resolve(&preferences),
        "Utada Hikaru feat. Shiina Ringo & Hikki"
    );
    // A credit names its Artist as it is now.
    let renamed = browser
        .put(&format!("/api/artists/{}", id(&shiina)), json!({"name": {"original": "椎名林檎", "variants": [{"tag": "ja-Latn", "value": "Shiina Ringō"}]}}))
        .await;
    assert_eq!(renamed.status, StatusCode::OK);
    let credit = artist_credits::load(&mut conn, credit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        credit.resolve(&preferences),
        "Utada Hikaru feat. Shiina Ringō & Hikki"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_credited_artist_cannot_be_deleted(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let utada = create(&mut browser, utada()).await;
    let shiina = create(&mut browser, shiina()).await;
    let input: ArtistCreditInput = serde_json::from_value(json!({
        "entries": [{"artist_id": id(&utada), "join_phrase": " & "}, {"artist_id": id(&shiina)}],
    }))
    .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    let credit_id = artist_credits::insert(&mut conn, &input).await.unwrap();

    let url = format!("/api/artists/{}", id(&utada));
    let refused = browser.delete(&url).await;
    assert_error(&refused, StatusCode::CONFLICT, "conflict");
    assert_eq!(
        refused.body["message"],
        "the Artist is credited in 1 Artist credit; take it out of it first"
    );
    assert_eq!(browser.get(&url).await.body, utada);

    // Once the credit no longer names it, it can go.
    let without: ArtistCreditInput =
        serde_json::from_value(json!({"entries": [{"artist_id": id(&shiina)}]})).unwrap();
    artist_credits::replace(&mut conn, credit_id, &without)
        .await
        .unwrap();
    assert_eq!(browser.delete(&url).await.status, StatusCode::NO_CONTENT);
}

/// The Artist with Utada's `field` (`musicbrainz_id` or `discogs_id`).
async fn holder_of(browser: &mut Browser, field: &str) -> Value {
    let page = browser.get("/api/artists?limit=200").await;
    page.body["artists"]
        .as_array()
        .unwrap()
        .iter()
        .find(|artist| artist[field] == utada()[field])
        .unwrap()
        .clone()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn several_artists_are_deleted_at_once_unless_credited(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let utada = create(&mut browser, utada()).await;
    let shiina = create(&mut browser, shiina()).await;
    let spare = create(&mut browser, json!({"name": {"original": "Spare"}})).await;
    let input: ArtistCreditInput =
        serde_json::from_value(json!({"entries": [{"artist_id": id(&shiina)}]})).unwrap();
    let mut conn = pool.acquire().await.unwrap();
    artist_credits::insert(&mut conn, &input).await.unwrap();

    // A dry run says so beforehand, and changes nothing.
    let asked = json!({"artist_ids": [id(&utada), id(&shiina)], "dry_run": true});
    let response = browser.post("/api/artists/delete", Some(asked)).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    assert_eq!(response.body["deleted"], json!([id(&utada)]));
    assert_eq!(response.body["credited"][0]["id"], shiina["id"]);
    let url = format!("/api/artists/{}", id(&utada));
    assert_eq!(browser.get(&url).await.status, StatusCode::OK);

    // The credited one stays, and is named; an id with no Artist is skipped.
    let response = browser
        .post(
            "/api/artists/delete",
            Some(json!({"artist_ids": [id(&utada), id(&shiina), id(&spare), 999999]})),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let mut deleted: Vec<i64> = serde_json::from_value(response.body["deleted"].clone()).unwrap();
    deleted.sort();
    assert_eq!(deleted, [id(&utada), id(&spare)]);
    assert_eq!(response.body["credited"].as_array().unwrap().len(), 1);
    assert_eq!(response.body["credited"][0]["id"], shiina["id"]);
    assert_eq!(response.body["credited"][0]["name"]["original"], "椎名林檎");
    for gone in [&utada, &spare] {
        let url = format!("/api/artists/{}", id(gone));
        assert_error(&browser.get(&url).await, StatusCode::NOT_FOUND, "not_found");
    }
    assert_eq!(
        browser
            .get(&format!("/api/artists/{}", id(&shiina)))
            .await
            .status,
        StatusCode::OK
    );

    // None, or too many, is a 400.
    for ids in [json!([]), json!((1..=1001).collect::<Vec<i64>>())] {
        let response = browser
            .post("/api/artists/delete", Some(json!({"artist_ids": ids})))
            .await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn signing_in_is_required(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let artist = create(&mut browser, utada()).await;
    let url = format!("/api/artists/{}", id(&artist));

    let mut anonymous = Browser::new(support::app(pool.clone(), Auth::default()));
    for response in [
        anonymous.get("/api/artists").await,
        anonymous.get("/api/artists?q=utada").await,
        anonymous.post("/api/artists", Some(utada())).await,
        anonymous.get(&url).await,
        anonymous.put(&url, utada()).await,
        anonymous.delete(&url).await,
        anonymous
            .post(
                "/api/artist-credits/preview",
                Some(json!({"entries": [{"artist_id": id(&artist)}]})),
            )
            .await,
    ] {
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert_eq!(browser.get(&url).await.body, artist);
}
