//! Releases, with their Media and Tracks (`/api/releases`).

use crate::support;

use axum::http::{StatusCode, header};
use discurator_server::auth::{self, Auth, Identity, session};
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

fn assert_bad_request(response: &Response, needle: &str) {
    assert_error(response, StatusCode::BAD_REQUEST, "bad_request");
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains(needle), "{message:?} lacks {needle:?}");
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

/// The number of rows in `table`, one of a fixed few.
async fn count(pool: &PgPool, table: &'static str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Two Artists, Utada Hikaru and Shiina Ringo, by id.
async fn artists(browser: &mut Browser) -> (i64, i64) {
    let mut ids = Vec::new();
    for body in [
        json!({"name": {"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]}}),
        json!({"name": {"original": "椎名林檎", "variants": [{"tag": "ja-Latn", "value": "Shiina Ringo"}]}}),
    ] {
        let response = browser.post("/api/artists", Some(body)).await;
        assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
        ids.push(id(&response.body));
    }
    (ids[0], ids[1])
}

async fn create(browser: &mut Browser, body: Value) -> Value {
    let response = browser.post("/api/releases", Some(body)).await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// The smallest valid Release.
fn minimal(title: &str, artist_id: i64) -> Value {
    json!({
        "title": {"original": title},
        "artist_credit": {"entries": [{"artist_id": artist_id}]},
    })
}

/// A two-disc Release: a Japanese title with a romanisation, a Bonus Disc,
/// and one Track credited to both Artists.
fn hatsukoi(utada: i64, shiina: i64) -> Value {
    json!({
        "title": {
            "original": "初恋",
            "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}, {"tag": "en", "value": "First Love"}],
        },
        "artist_credit": {"entries": [{"artist_id": utada}]},
        "date": "2018-06-27",
        "label": "Epic Records Japan",
        "catalogue_number": "ESCL-5045",
        "barcode": "4547366356663",
        "country": "jp",
        "genre": "J-Pop",
        "notes": "First press.\nWith obi.",
        "musicbrainz_id": "8a2e5d3c-0d6a-4b8e-9f43-1c2d3e4f5a6b",
        "discogs_id": 12187231,
        "media": [
            {
                "position": 2,
                "title": {"original": "ボーナスディスク", "variants": [{"tag": "en", "value": "Bonus Disc"}]},
                "tracks": [
                    {"position": 1, "number": "B1", "title": {"original": "初恋 (Live)"}},
                ],
            },
            {
                "position": 1,
                "disc_ids": ["lwHl8fGzJyLXQR33ug60E8jhf4k-"],
                "tracks": [
                    {
                        "position": 2,
                        "title": {"original": "あなた", "variants": [{"tag": "ja-Latn", "value": "Anata"}]},
                        "length_ms": 0,
                    },
                    {"position": 1, "title": {"original": "Play A Love Song"}, "length_ms": 259_000},
                    {
                        "position": 3,
                        "title": {"original": "誓い", "variants": [{"tag": "ja-Latn", "value": "Chikai"}]},
                        "artist_credit": {"entries": [
                            {"artist_id": utada, "join_phrase": " feat. "},
                            {"artist_id": shiina, "credited_name": {"original": "林檎"}},
                        ]},
                    },
                ],
            },
        ],
    })
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_two_disc_release_is_created_read_and_replaced(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut browser).await;

    let release = create(&mut browser, hatsukoi(utada, shiina)).await;
    // Variants come back sorted by tag.
    assert_eq!(
        release["title"],
        json!({
            "original": "初恋",
            "variants": [{"tag": "en", "value": "First Love"}, {"tag": "ja-Latn", "value": "Hatsukoi"}],
            // The signed-in User has no display preferences: the Original.
            "display": {"value": "初恋", "tag": null},
        })
    );
    assert_eq!(release["artist_credit"]["original"], "宇多田ヒカル");
    assert_eq!(release["artist_credit"]["display"], "宇多田ヒカル");
    assert_eq!(release["date"], "2018-06-27");
    assert_eq!(release["country"], "JP");
    assert_eq!(release["notes"], "First press.\nWith obi.");
    assert_eq!(release["discogs_id"], 12187231);
    // Media and Tracks come back in position order, whatever the input's.
    let media = release["media"].as_array().unwrap();
    assert_eq!(media.len(), 2);
    assert_eq!(media[0]["position"], 1);
    assert_eq!(media[0]["title"], Value::Null);
    assert_eq!(
        media[0]["disc_ids"],
        json!(["lwHl8fGzJyLXQR33ug60E8jhf4k-"])
    );
    assert_eq!(media[1]["title"]["variants"][0]["value"], "Bonus Disc");
    assert_eq!(media[1]["disc_ids"], json!([]));
    let tracks = media[0]["tracks"].as_array().unwrap();
    let titles: Vec<&str> = tracks
        .iter()
        .map(|track| track["title"]["original"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Play A Love Song", "あなた", "誓い"]);
    // The number defaults to the position; one as printed is kept.
    assert_eq!(tracks[0]["number"], "1");
    assert_eq!(media[1]["tracks"][0]["number"], "B1");
    assert_eq!(tracks[0]["length_ms"], 259_000);
    assert_eq!(tracks[1]["length_ms"], 0);
    assert_eq!(tracks[2]["length_ms"], Value::Null);
    // Track-level credits are filled in; the others fall back to the
    // Release's.
    assert_eq!(tracks[0]["artist_credit"], Value::Null);
    assert_eq!(
        tracks[2]["artist_credit"]["original"],
        "宇多田ヒカル feat. 林檎"
    );
    assert_eq!(
        tracks[2]["artist_credit"]["entries"][1]["artist"]["name"]["variants"][0]["value"],
        "Shiina Ringo"
    );

    let url = format!("/api/releases/{}", id(&release));
    assert_eq!(browser.get(&url).await.body, release);

    // Replace: swap the Media's positions, keep "Play A Love Song" with a
    // new title Variant and its own credit, move "誓い" to the other Medium
    // without its credit, drop "あなた", and add a Track and a Medium.
    let first = &media[0];
    let bonus = &media[1];
    let edit = json!({
        "title": {"original": "初恋", "variants": [{"tag": "ja-Latn", "value": "Hatsukoi"}]},
        "artist_credit": {"entries": [{"artist_id": utada, "join_phrase": " & "}, {"artist_id": shiina}]},
        "date": "2018",
        "discogs_id": 12187231,
        "media": [
            {
                "id": id(bonus),
                "position": 1,
                "tracks": [
                    {"id": id(&bonus["tracks"][0]), "position": 2, "number": "B1", "title": {"original": "初恋 (Live)"}},
                    {"id": id(&tracks[2]), "position": 1, "title": {"original": "誓い"}},
                ],
            },
            {
                "id": id(first),
                "position": 2,
                "disc_ids": ["lwHl8fGzJyLXQR33ug60E8jhf4k-"],
                "tracks": [
                    {
                        "id": id(&tracks[0]),
                        "position": 1,
                        "title": {"original": "Play A Love Song", "variants": [{"tag": "ja-Kana", "value": "プレイ・ア・ラヴ・ソング"}]},
                        "artist_credit": {"entries": [{"artist_id": utada}]},
                        "length_ms": 259_500,
                    },
                    {"position": 2, "title": {"original": "Too Proud"}},
                ],
            },
            {"position": 3, "title": {"original": "DVD"}},
        ],
    });
    let replaced = browser.put(&url, edit).await;
    assert_eq!(replaced.status, StatusCode::OK, "{:?}", replaced.body);
    let replaced = replaced.body;
    assert_eq!(replaced["created_at"], release["created_at"]);
    assert_eq!(
        replaced["artist_credit"]["original"],
        "宇多田ヒカル & 椎名林檎"
    );
    assert_eq!(replaced["title"]["variants"].as_array().unwrap().len(), 1);
    assert_eq!(replaced["date"], "2018");
    // What the edit left out is cleared.
    for field in [
        "label",
        "catalogue_number",
        "barcode",
        "country",
        "genre",
        "notes",
        "musicbrainz_id",
    ] {
        assert_eq!(replaced[field], Value::Null, "{field}");
    }
    let media = replaced["media"].as_array().unwrap();
    assert_eq!(media.len(), 3);
    // Kept Media and Tracks keep their ids.
    assert_eq!(id(&media[0]), id(bonus));
    assert_eq!(media[0]["title"], Value::Null);
    assert_eq!(id(&media[0]["tracks"][0]), id(&tracks[2]));
    assert_eq!(media[0]["tracks"][0]["artist_credit"], Value::Null);
    assert_eq!(media[0]["tracks"][0]["title"]["variants"], json!([]));
    assert_eq!(id(&media[0]["tracks"][1]), id(&bonus["tracks"][0]));
    assert_eq!(id(&media[1]), id(first));
    assert_eq!(id(&media[1]["tracks"][0]), id(&tracks[0]));
    assert_eq!(
        media[1]["tracks"][0]["title"]["variants"][0]["value"],
        "プレイ・ア・ラヴ・ソング"
    );
    assert_eq!(
        media[1]["tracks"][0]["artist_credit"]["original"],
        "宇多田ヒカル"
    );
    assert_eq!(media[1]["tracks"][0]["length_ms"], 259_500);
    assert_eq!(media[1]["tracks"][1]["title"]["original"], "Too Proud");
    assert_eq!(media[2]["title"]["original"], "DVD");
    assert_eq!(media[2]["tracks"], json!([]));
    assert_eq!(browser.get(&url).await.body, replaced);

    // The list shows it with its counts.
    let list = browser.get("/api/releases").await;
    assert_eq!(list.body["total"], 1);
    let summary = &list.body["releases"][0];
    assert_eq!(summary["title"], replaced["title"]);
    assert_eq!(summary["medium_count"], 3);
    assert_eq!(summary["track_count"], 4);
    assert!(summary.get("media").is_none() && summary.get("notes").is_none());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn edits_and_deletes_clean_up_texts_and_credits(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut browser).await;
    // The Artists' names.
    assert_eq!(count(&pool, "texts").await, 2);

    let release = create(&mut browser, hatsukoi(utada, shiina)).await;
    // Release title, Bonus Disc title, four Track titles, and the credited
    // name 林檎.
    assert_eq!(count(&pool, "texts").await, 2 + 7);
    // The Release's credit and one Track's.
    assert_eq!(count(&pool, "artist_credits").await, 2);

    // Keep only the first Medium and its first Track.
    let url = format!("/api/releases/{}", id(&release));
    let first = &release["media"][0];
    let kept = browser
        .put(
            &url,
            json!({
                "title": {"original": "初恋"},
                "artist_credit": {"entries": [{"artist_id": utada}]},
                "media": [{
                    "id": id(first),
                    "position": 1,
                    "tracks": [{"id": id(&first["tracks"][0]), "position": 1, "title": {"original": "Play A Love Song"}}],
                }],
            }),
        )
        .await;
    assert_eq!(kept.status, StatusCode::OK, "{:?}", kept.body);
    assert_eq!(count(&pool, "media").await, 1);
    assert_eq!(count(&pool, "tracks").await, 1);
    // The Release's and one Track's title are left, beside the Artists'.
    assert_eq!(count(&pool, "texts").await, 2 + 2);
    assert_eq!(count(&pool, "text_variants").await, 2);
    assert_eq!(count(&pool, "artist_credits").await, 1);

    // Giving a Medium a title, then taking it away again.
    let mut body = json!({
        "title": {"original": "初恋"},
        "artist_credit": {"entries": [{"artist_id": utada}]},
        "media": [{"id": id(first), "position": 1, "title": {"original": "Disc 1"}}],
    });
    let titled = browser.put(&url, body.clone()).await;
    assert_eq!(titled.body["media"][0]["title"]["original"], "Disc 1");
    assert_eq!(count(&pool, "texts").await, 2 + 2);
    body["media"][0]["title"] = Value::Null;
    let untitled = browser.put(&url, body).await;
    assert_eq!(untitled.body["media"][0]["title"], Value::Null);
    assert_eq!(count(&pool, "texts").await, 2 + 1);

    let deleted = browser.delete(&url).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT);
    assert_error(&browser.get(&url).await, StatusCode::NOT_FOUND, "not_found");
    assert_error(
        &browser.delete(&url).await,
        StatusCode::NOT_FOUND,
        "not_found",
    );
    for table in ["media", "tracks", "artist_credits", "artist_credit_entries"] {
        assert_eq!(count(&pool, table).await, 0, "{table}");
    }
    assert_eq!(count(&pool, "texts").await, 2);
    // Its Artists can go now that nothing credits them.
    let artist = browser.delete(&format!("/api/artists/{shiina}")).await;
    assert_eq!(artist.status, StatusCode::NO_CONTENT);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_without_links_or_media_is_valid(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let release = create(&mut browser, minimal("Untitled", utada)).await;
    for field in [
        "date",
        "label",
        "catalogue_number",
        "barcode",
        "country",
        "genre",
        "notes",
        "musicbrainz_id",
        "discogs_id",
    ] {
        assert_eq!(release[field], Value::Null, "{field}");
    }
    assert_eq!(release["media"], json!([]));
    // Blank strings are none.
    let mut blank = minimal("Untitled", utada);
    blank["label"] = json!("  ");
    blank["country"] = json!("");
    let release = create(&mut browser, blank).await;
    assert_eq!(release["label"], Value::Null);
    assert_eq!(release["country"], Value::Null);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn external_ids_belong_to_one_release(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut browser).await;
    create(&mut browser, hatsukoi(utada, shiina)).await;
    let other = create(&mut browser, minimal("Other", utada)).await;

    let mut same_musicbrainz = minimal("Copy", utada);
    same_musicbrainz["musicbrainz_id"] = json!("8a2e5d3c-0d6a-4b8e-9f43-1c2d3e4f5a6b");
    let taken = browser.post("/api/releases", Some(same_musicbrainz)).await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    assert!(
        taken.body["message"]
            .as_str()
            .unwrap()
            .contains("MusicBrainz release ID 8a2e5d3c-0d6a-4b8e-9f43-1c2d3e4f5a6b")
    );

    let mut same_discogs = minimal("Other", utada);
    same_discogs["discogs_id"] = json!(12187231);
    let url = format!("/api/releases/{}", id(&other));
    let taken = browser.put(&url, same_discogs.clone()).await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    assert!(
        taken.body["message"]
            .as_str()
            .unwrap()
            .contains("Discogs release ID 12187231")
    );
    let taken = browser.post("/api/releases", Some(same_discogs)).await;
    assert_error(&taken, StatusCode::CONFLICT, "conflict");
    // The refused edit changed nothing; the refused creates left nothing
    // behind.
    assert_eq!(browser.get(&url).await.body, other);
    assert_eq!(count(&pool, "releases").await, 2);
    assert_eq!(count(&pool, "artist_credits").await, 3);

    // A Release keeps its own IDs when edited.
    let mut own = hatsukoi(utada, shiina);
    own["media"] = json!([]);
    let first = browser.get("/api/releases?sort=created_at").await;
    let first_url = format!("/api/releases/{}", id(&first.body["releases"][0]));
    assert_eq!(browser.put(&first_url, own).await.status, StatusCode::OK);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn invalid_input_is_refused(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut browser).await;
    let with = |field: &str, value: Value| {
        let mut body = minimal("A", utada);
        body[field] = value;
        body
    };
    let track = |position: i64| json!({"position": position, "title": {"original": "T"}});
    let cases = [
        (with("date", json!("1999-02-30")), "no day 30"),
        (with("date", json!("1999-13")), "no month 13"),
        (with("date", json!("99")), "is not a date"),
        (with("date", json!("1999/03/10")), "is not a date"),
        (with("discogs_id", json!(0)), "positive integer"),
        (with("musicbrainz_id", json!("no")), "musicbrainz_id"),
        (with("country", json!("Japan")), "ISO 3166-1"),
        (with("label", json!("x".repeat(201))), "longer than 200"),
        (with("barcode", json!("1\n2")), "control characters"),
        (
            with("media", json!([{"position": 1}, {"position": 1}])),
            "two Media at position 1",
        ),
        (
            with("media", json!([{"position": 1}, {"position": 3}])),
            "positioned 1 to 2",
        ),
        (with("media", json!([{"position": 0}])), "positioned 1 to 1"),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [track(1), track(1)]}]),
            ),
            "Medium 1 has two Tracks at position 1",
        ),
        (
            with("media", json!([{"position": 1, "tracks": [track(2)]}])),
            "Medium 1's Tracks are positioned 1 to 1",
        ),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [{"position": 1, "title": {"original": "T"}, "length_ms": -1}]}]),
            ),
            "Medium 1, Track 1: the length",
        ),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [{"position": 1, "title": {"original": "T"}, "number": "x".repeat(21)}]}]),
            ),
            "Medium 1, Track 1: the number",
        ),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [{"position": 1, "title": {"original": "T"}, "artist_credit": {"entries": [{"artist_id": 999}]}}]}]),
            ),
            "Medium 1, Track 1: there is no Artist 999",
        ),
        (
            with("media", json!([{"position": 1, "disc_ids": ["abc"]}])),
            "not a MusicBrainz disc ID",
        ),
        (
            with("media", json!([{"id": 1, "position": 1}])),
            "a new Release's Media have none",
        ),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [{"id": 1, "position": 1, "title": {"original": "T"}}]}]),
            ),
            "a new Release's Tracks have none",
        ),
        (
            with(
                "media",
                json!([{"position": 1, "tracks": [{"position": 1}]}]),
            ),
            "title",
        ),
        (
            with("artist_credit", json!({"entries": []})),
            "at least one Artist",
        ),
        (
            with("artist_credit", json!({"entries": [{"artist_id": 999}]})),
            "no Artist 999",
        ),
        (with("format", json!("CD")), "format"),
    ];
    for (body, needle) in cases {
        let response = browser.post("/api/releases", Some(body.clone())).await;
        assert_bad_request(&response, needle);
    }
    assert_eq!(count(&pool, "releases").await, 0);
    assert_eq!(count(&pool, "texts").await, 2);

    // Ids on replace must be this Release's own.
    let mine = create(&mut browser, hatsukoi(utada, shiina)).await;
    let theirs = create(
        &mut browser,
        json!({
            "title": {"original": "B"},
            "artist_credit": {"entries": [{"artist_id": shiina}]},
            "media": [{"position": 1, "tracks": [track(1)]}],
        }),
    )
    .await;
    let url = format!("/api/releases/{}", id(&mine));
    let foreign_medium = with(
        "media",
        json!([{"id": id(&theirs["media"][0]), "position": 1}]),
    );
    assert_bad_request(
        &browser.put(&url, foreign_medium).await,
        "has no Medium with the id",
    );
    let foreign_track = with(
        "media",
        json!([{"position": 1, "tracks": [{"id": id(&theirs["media"][0]["tracks"][0]), "position": 1, "title": {"original": "T"}}]}]),
    );
    assert_bad_request(
        &browser.put(&url, foreign_track).await,
        "has no Track with the id",
    );
    let medium = id(&mine["media"][0]);
    let twice = with(
        "media",
        json!([{"id": medium, "position": 1}, {"id": medium, "position": 2}]),
    );
    assert_bad_request(&browser.put(&url, twice).await, "two Media have the id");
    // Nothing changed.
    assert_eq!(browser.get(&url).await.body, mine);

    let missing = browser.put("/api/releases/999", minimal("A", utada)).await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
}

/// The titles' Originals of a page of Releases, in order.
async fn titles(browser: &mut Browser, query: &str) -> Vec<String> {
    let response = browser.get(&format!("/api/releases?{query}")).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|release| release["title"]["original"].as_str().unwrap().to_owned())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_are_searched_and_sorted(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut browser).await;
    create(&mut browser, hatsukoi(utada, shiina)).await;
    for (title, date) in [
        ("無罪モラトリアム", json!("1999-02-24")),
        ("Fantôme", json!("2016-09")),
        ("加爾基 精液 栗ノ花", Value::Null),
    ] {
        let mut body = minimal(title, shiina);
        body["date"] = date;
        if title == "無罪モラトリアム" {
            body["title"]["variants"] = json!([{"tag": "ja-Latn", "value": "Muzai Moratorium"}]);
        }
        create(&mut browser, body).await;
    }

    // A ja-Latn Variant, in part and in any case.
    assert_eq!(titles(&mut browser, "q=hatsukoi").await, ["初恋"]);
    assert_eq!(
        titles(&mut browser, "q=MORATOR").await,
        ["無罪モラトリアム"]
    );
    // An English Variant, and the Original.
    assert_eq!(titles(&mut browser, "q=first%20love").await, ["初恋"]);
    assert_eq!(titles(&mut browser, "q=%E5%88%9D%E6%81%8B").await, ["初恋"]);
    // Slightly misspelt.
    assert_eq!(
        titles(&mut browser, "q=moratorim").await,
        ["無罪モラトリアム"]
    );
    assert!(titles(&mut browser, "q=%25").await.is_empty());
    let page = browser.get("/api/releases?q=hatsukoi").await;
    assert_eq!(page.body["total"], 1);

    // By title (the Original, ignoring case) by default.
    assert_eq!(
        titles(&mut browser, "").await,
        ["Fantôme", "初恋", "加爾基 精液 栗ノ花", "無罪モラトリアム"]
    );
    assert_eq!(
        titles(&mut browser, "sort=title&order=desc").await,
        ["無罪モラトリアム", "加爾基 精液 栗ノ花", "初恋", "Fantôme"]
    );
    // By date, unknown last either way; a month sorts within its year.
    assert_eq!(
        titles(&mut browser, "sort=date").await,
        ["無罪モラトリアム", "Fantôme", "初恋", "加爾基 精液 栗ノ花"]
    );
    assert_eq!(
        titles(&mut browser, "sort=date&order=desc").await,
        ["初恋", "Fantôme", "無罪モラトリアム", "加爾基 精液 栗ノ花"]
    );
    assert_eq!(
        titles(&mut browser, "sort=created_at&order=desc&limit=2").await,
        ["加爾基 精液 栗ノ花", "Fantôme"]
    );
    let second = browser
        .get("/api/releases?sort=created_at&limit=2&offset=2")
        .await;
    assert_eq!(second.body["total"], 4);
    assert_eq!(second.body["releases"].as_array().unwrap().len(), 2);

    for query in [
        "sort=location",
        "order=up",
        "limit=0",
        "offset=-1",
        "colour=red",
    ] {
        assert_error(
            &browser.get(&format!("/api/releases?{query}")).await,
            StatusCode::BAD_REQUEST,
            "bad_request",
        );
    }
    assert_error(
        &browser
            .get(&format!("/api/releases?q={}", "x".repeat(201)))
            .await,
        StatusCode::BAD_REQUEST,
        "bad_request",
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_need_a_signed_in_user(pool: PgPool) {
    let mut signed_in = signed_in(&pool).await;
    let (utada, _) = artists(&mut signed_in).await;
    let release = create(&mut signed_in, minimal("A", utada)).await;
    let url = format!("/api/releases/{}", id(&release));

    let mut browser = Browser::new(support::app(pool.clone(), Auth::default()));
    for response in [
        browser.get("/api/releases").await,
        browser
            .post("/api/releases", Some(minimal("B", utada)))
            .await,
        browser.get(&url).await,
        browser.put(&url, minimal("C", utada)).await,
        browser.delete(&url).await,
    ] {
        assert_error(&response, StatusCode::UNAUTHORIZED, "unauthenticated");
    }
    assert_eq!(signed_in.get(&url).await.body, release);
}

/// `PUT uri` with `If-Match: if_match`.
async fn put_if_match(browser: &mut Browser, uri: &str, if_match: &str, json: Value) -> Response {
    let request = axum::http::Request::put(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match);
    browser
        .send(request, axum::body::Body::from(json.to_string()))
        .await
}

fn etag(response: &Response) -> &str {
    response.headers[header::ETAG].to_str().unwrap()
}

fn title(release: &Value) -> &str {
    release["title"]["original"].as_str().unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_save_from_an_older_revision_is_refused(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let created = browser
        .post("/api/releases", Some(minimal("A", utada)))
        .await;
    assert_eq!(created.status, StatusCode::CREATED);
    assert_eq!(
        (etag(&created), &created.body["revision"]),
        ("\"1\"", &json!(1))
    );
    let url = format!("/api/releases/{}", id(&created.body));
    assert_eq!(etag(&browser.get(&url).await), "\"1\"");

    let saved = put_if_match(&mut browser, &url, "\"1\"", minimal("B", utada)).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(
        (etag(&saved), &saved.body["revision"]),
        ("\"2\"", &json!(2))
    );

    // A second save that also started from revision 1 would put back "A"'s
    // other fields over "B": it is refused, and changes nothing.
    let stale = put_if_match(&mut browser, &url, "\"1\"", minimal("C", utada)).await;
    assert_error(
        &stale,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
    let now = browser.get(&url).await;
    assert_eq!((title(&now.body), etag(&now)), ("B", "\"2\""));

    // A weak tag never matches; a list matches if any of it does; `*` and no
    // If-Match at all replace whatever is there.
    let weak = put_if_match(&mut browser, &url, "W/\"2\"", minimal("C", utada)).await;
    assert_error(
        &weak,
        StatusCode::PRECONDITION_FAILED,
        "precondition_failed",
    );
    let listed = put_if_match(&mut browser, &url, "\"1\", \"2\"", minimal("C", utada)).await;
    assert_eq!((listed.status, etag(&listed)), (StatusCode::OK, "\"3\""));
    let any = put_if_match(&mut browser, &url, "*", minimal("D", utada)).await;
    assert_eq!((any.status, etag(&any)), (StatusCode::OK, "\"4\""));
    let unconditional = browser.put(&url, minimal("E", utada)).await;
    assert_eq!(
        (unconditional.status, etag(&unconditional)),
        (StatusCode::OK, "\"5\"")
    );

    let malformed = put_if_match(&mut browser, &url, "5", minimal("F", utada)).await;
    assert_bad_request(&malformed, "If-Match");
    let gone = put_if_match(
        &mut browser,
        "/api/releases/999999",
        "\"1\"",
        minimal("F", utada),
    )
    .await;
    assert_error(&gone, StatusCode::NOT_FOUND, "not_found");
    assert_eq!(title(&browser.get(&url).await.body), "E");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_saves_from_one_revision_cannot_both_succeed(pool: PgPool) {
    let mut first = signed_in(&pool).await;
    let mut second = signed_in(&pool).await;
    let (utada, shiina) = artists(&mut first).await;
    let release = create(&mut first, minimal("A", utada)).await;
    let url = format!("/api/releases/{}", id(&release));

    let (one, other) = tokio::join!(
        put_if_match(&mut first, &url, "\"1\"", minimal("By Utada", utada)),
        put_if_match(&mut second, &url, "\"1\"", minimal("By Shiina", shiina)),
    );
    let mut statuses = [one.status, other.status];
    statuses.sort();
    assert_eq!(
        statuses,
        [StatusCode::OK, StatusCode::PRECONDITION_FAILED],
        "{:?} {:?}",
        one.body,
        other.body
    );
    let winner = if one.status == StatusCode::OK {
        one
    } else {
        other
    };
    let now = first.get(&url).await;
    assert_eq!(
        (title(&now.body), etag(&now)),
        (title(&winner.body), "\"2\"")
    );
}

/// Each Medium has a Format (#497): a CD unless said, kept by a `PUT` that
/// leaves it out, changed by one that gives it, and a filter of both lists.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn each_medium_has_a_format(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Vinyl with a bonus CD", utada);
    body["media"] = json!([
        {"position": 1, "format": "vinyl", "tracks": [{"position": 1, "title": {"original": "A1"}}]},
        {"position": 2, "tracks": [{"position": 1, "title": {"original": "Bonus"}}]},
    ]);
    let release = create(&mut browser, body).await;
    let formats = |release: &Value| -> Vec<String> {
        release["media"]
            .as_array()
            .unwrap()
            .iter()
            .map(|medium| medium["format"].as_str().unwrap().to_owned())
            .collect()
    };
    assert_eq!(formats(&release), ["vinyl", "cd"]);
    create(&mut browser, minimal("No Media", utada)).await;
    let mut cd = minimal("Just a CD", utada);
    cd["media"] = json!([{"position": 1, "tracks": []}]);
    create(&mut browser, cd).await;

    // Left out, a Medium keeps its own; a new one is a CD.
    let uri = format!("/api/releases/{}", id(&release));
    let mut edit = release.clone();
    for medium in edit["media"].as_array_mut().unwrap() {
        medium.as_object_mut().unwrap().remove("format");
    }
    let mut input = json!({
        "title": edit["title"],
        "artist_credit": {"entries": [{"artist_id": utada}]},
        "media": edit["media"].as_array().unwrap().iter().map(|medium| json!({
            "id": medium["id"],
            "position": medium["position"],
            "tracks": medium["tracks"].as_array().unwrap().iter().map(|track| json!({
                "id": track["id"], "position": track["position"], "title": track["title"],
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    });
    input["media"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position": 3, "tracks": []}));
    let replaced = browser.put(&uri, input.clone()).await;
    assert_eq!(replaced.status, StatusCode::OK, "{}", replaced.body);
    assert_eq!(formats(&replaced.body), ["vinyl", "cd", "cd"]);
    input["media"][1]["format"] = json!("blu_ray");
    input["media"][2]["id"] = replaced.body["media"][2]["id"].clone();
    let replaced = browser.put(&uri, input.clone()).await;
    assert_eq!(formats(&replaced.body), ["vinyl", "blu_ray", "cd"]);
    input["media"][1]["format"] = json!("minidisc");
    assert_eq!(
        browser.put(&uri, input).await.status,
        StatusCode::BAD_REQUEST
    );

    for (query, expected) in [
        ("format=vinyl", vec!["Vinyl with a bonus CD"]),
        ("format=cd", vec!["Just a CD", "Vinyl with a bonus CD"]),
        ("format=dvd&format=blu_ray", vec!["Vinyl with a bonus CD"]),
        ("format=cassette", vec![]),
    ] {
        assert_eq!(titles(&mut browser, query).await, expected, "{query}");
    }
    let response = browser.get("/api/releases?format=minidisc").await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.body
    );
}

/// A Release type (#499): unknown unless said, kept as given, and a filter.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_has_a_type(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let unknown = create(&mut browser, minimal("Unknown", utada)).await;
    assert_eq!(unknown["release_type"], Value::Null);
    let mut body = minimal("Live at Budokan", utada);
    body["release_type"] = json!("live");
    let live = create(&mut browser, body).await;
    assert_eq!(live["release_type"], "live");
    let mut body = minimal("Hits", utada);
    body["release_type"] = json!("compilation");
    create(&mut browser, body).await;
    for (query, expected) in [
        ("release_type=live", vec!["Live at Budokan"]),
        (
            "release_type=live&release_type=compilation",
            vec!["Hits", "Live at Budokan"],
        ),
        ("release_type=single", vec![]),
    ] {
        assert_eq!(titles(&mut browser, query).await, expected, "{query}");
    }
    let mut body = minimal("Live at Budokan", utada);
    body["release_type"] = json!("bootleg");
    let response = browser
        .put(&format!("/api/releases/{}", id(&live)), body)
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
}

/// The Releases list's filters and sorts for Packaging, release status,
/// Comes with and the Original date (#878).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn releases_filter_by_packaging_status_and_parts_and_sort_by_them(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    for (title, packaging, status, parts, original) in [
        (
            "Digipak",
            json!("digipak"),
            json!("official"),
            json!(["obi"]),
            json!("1999"),
        ),
        (
            "Jewel",
            json!("jewel_case"),
            json!("promotion"),
            json!([]),
            json!("1998-03"),
        ),
        (
            "In a box",
            json!("box"),
            json!(null),
            json!(["obi", "slipcase"]),
            json!(null),
        ),
        (
            "Unset",
            json!(null),
            json!("official"),
            json!([]),
            json!("2001"),
        ),
    ] {
        let mut body = minimal(title, utada);
        body["packaging"] = packaging;
        body["status"] = status;
        body["comes_with"] = parts;
        body["original_date"] = original;
        create(&mut browser, body).await;
    }
    for (query, expected) in [
        ("packaging=digipak", vec!["Digipak"]),
        (
            "packaging=digipak&packaging=box",
            vec!["Digipak", "In a box"],
        ),
        ("packaging_unset=true", vec!["Unset"]),
        (
            "packaging=jewel_case&packaging_unset=true",
            vec!["Jewel", "Unset"],
        ),
        ("status=official", vec!["Digipak", "Unset"]),
        ("status=promotion&status=bootleg", vec!["Jewel"]),
        ("comes_with=obi", vec!["Digipak", "In a box"]),
        ("comes_with=slipcase", vec!["In a box"]),
        ("comes_with_nothing=true", vec!["Jewel", "Unset"]),
        (
            "comes_with=slipcase&comes_with_nothing=true",
            vec!["In a box", "Jewel", "Unset"],
        ),
        ("status_unset=true", vec!["In a box"]),
        (
            "status=promotion&status_unset=true",
            vec!["In a box", "Jewel"],
        ),
        // Every filter holds.
        ("status=official&comes_with=obi", vec!["Digipak"]),
        // By Original date, unknown last, either way.
        (
            "sort=original_date",
            vec!["Jewel", "Digipak", "Unset", "In a box"],
        ),
        (
            "sort=original_date&order=desc",
            vec!["Unset", "Digipak", "Jewel", "In a box"],
        ),
        // By Packaging's name, unset last.
        (
            "sort=packaging",
            vec!["In a box", "Digipak", "Jewel", "Unset"],
        ),
    ] {
        assert_eq!(titles(&mut browser, query).await, expected, "{query}");
    }
    // The summary counts each choice.
    let summary = browser.get("/api/releases/summary").await.body;
    let count = |list: &str, key: &str, value: Value| {
        summary[list]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry[key] == value)
            .map(|entry| entry["count"].as_i64().unwrap())
    };
    assert_eq!(count("packagings", "packaging", json!("digipak")), Some(1));
    assert_eq!(count("packagings", "packaging", Value::Null), Some(1));
    assert_eq!(count("statuses", "status", json!("official")), Some(2));
    assert_eq!(count("statuses", "status", Value::Null), Some(1));
    assert_eq!(count("comes_with", "part", json!("obi")), Some(2));
    assert_eq!(count("comes_with", "part", json!("slipcase")), Some(1));
    assert_eq!(count("comes_with", "part", Value::Null), Some(2));
    // The Copies list has the same filters.
    let response = browser
        .get("/api/copies?packaging=digipak&status=official")
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    for bad in [
        "packaging=tin",
        "status=unknown",
        "comes_with=booklet",
        "sort=label",
    ] {
        let response = browser.get(&format!("/api/releases?{bad}")).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_keeps_every_label_and_catalogue_number(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Box", utada);
    body["labels"] = json!([
        {"label": " EMI ", "catalogue_number": "TOCT-1"},
        {"catalogue_number": "TOCT-2"},
        {"label": "", "catalogue_number": "  "},
        {"label": "Toshiba EMI"},
    ]);
    let made = create(&mut browser, body).await;
    let three = json!([
        {"label": "EMI", "catalogue_number": "TOCT-1"},
        {"label": null, "catalogue_number": "TOCT-2"},
        {"label": "Toshiba EMI", "catalogue_number": null},
    ]);
    // An entry blank on both sides is left out; the first is the main label.
    assert_eq!(made["labels"], three);
    assert_eq!(made["label"], "EMI");
    assert_eq!(made["catalogue_number"], "TOCT-1");
    let url = format!("/api/releases/{}", id(&made));
    assert_eq!(browser.get(&url).await.body["labels"], three);
    let summary = browser.get("/api/releases").await.body["releases"][0].clone();
    assert_eq!(summary["labels"], three);
    assert_eq!(summary["catalogue_number"], "TOCT-1");

    // A client from before 1.6 sends only the main label: it changes the
    // first entry, and the rest stay.
    let mut old_style = minimal("Box", utada);
    old_style["label"] = json!("EMI Music Japan");
    old_style["catalogue_number"] = json!("TOCT-1");
    let saved = browser.put(&url, old_style.clone()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(saved.body["labels"][0]["label"], "EMI Music Japan");
    assert_eq!(saved.body["labels"][1], three[1]);
    assert_eq!(saved.body["labels"].as_array().unwrap().len(), 3);
    // Clearing both removes the first entry, and the next is the main label.
    old_style["label"] = Value::Null;
    old_style["catalogue_number"] = Value::Null;
    let saved = browser.put(&url, old_style).await;
    assert_eq!(saved.body["labels"], json!([three[1], three[2]]));
    assert_eq!(saved.body["label"], Value::Null);
    assert_eq!(saved.body["catalogue_number"], "TOCT-2");

    // `labels` wins over the old fields.
    let mut both = minimal("Box", utada);
    both["label"] = json!("Ignored");
    both["labels"] = json!([{"label": "Sony", "catalogue_number": "SRCL-1"}]);
    let saved = browser.put(&url, both).await;
    assert_eq!(
        saved.body["labels"],
        json!([{"label": "Sony", "catalogue_number": "SRCL-1"}])
    );
    // An empty list is none.
    let mut none = minimal("Box", utada);
    none["labels"] = json!([]);
    let saved = browser.put(&url, none).await;
    assert_eq!(saved.body["labels"], json!([]));
    assert_eq!(saved.body["label"], Value::Null);

    // Each side is checked like the old fields.
    let mut long = minimal("Box", utada);
    long["labels"] = json!([{"label": "A"}, {"catalogue_number": "x".repeat(201)}]);
    assert_bad_request(
        &browser.put(&url, long).await,
        "Label 2: the catalogue number",
    );
    let mut odd = minimal("Box", utada);
    odd["labels"] = json!([{"label": "A", "colour": "red"}]);
    assert_eq!(browser.put(&url, odd).await.status, StatusCode::BAD_REQUEST);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_list_finds_any_label_and_catalogue_number(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Two discs", utada);
    body["labels"] = json!([
        {"label": "EASTWORLD", "catalogue_number": "TOCT-27027"},
        {"label": "Toshiba EMI", "catalogue_number": "TOCT-27028"},
    ]);
    create(&mut browser, body).await;
    let mut body = minimal("Other", utada);
    body["labels"] = json!([{"label": "Sony", "catalogue_number": "SRCL-5000"}]);
    create(&mut browser, body).await;
    for (query, expected) in [
        ("catalogue_number=toct%2027028", vec!["Two discs"]),
        ("catalogue_number=TOCT-27027", vec!["Two discs"]),
        ("label=toshiba%20emi", vec!["Two discs"]),
        ("label=EASTWORLD", vec!["Two discs"]),
        ("label=sony", vec!["Other"]),
        ("q=27028", vec!["Two discs"]),
        ("q=srcl5000", vec!["Other"]),
    ] {
        assert_eq!(titles(&mut browser, query).await, expected, "{query}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_to_the_label_from_before_lists_is_undone_onto_the_first_entry(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Box", utada);
    body["labels"] = json!([
        {"label": "EMI", "catalogue_number": "TOCT-1"},
        {"label": "EMI", "catalogue_number": "TOCT-2"},
    ]);
    let made = create(&mut browser, body).await;
    let release_id = id(&made);
    // A save from before 1.6 that changed the label from Toshiba EMI to EMI
    // and set the catalogue number, as its Change has it.
    let set: i64 = sqlx::query_scalar(
        "INSERT INTO change_sets (key, user_name, via) VALUES (gen_random_uuid(), 'Kim', 'web') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO changes (change_set_id, object, object_id, action, revision, label, fields) \
         VALUES ($1, 'release', $2, 'changed', 1, 'Box', $3)",
    )
    .bind(set)
    .bind(release_id)
    .bind(json!({
        "label": {"old": "Toshiba EMI", "new": "EMI"},
        "catalogue_number": {"old": null, "new": "TOCT-1"},
    }))
    .execute(&pool)
    .await
    .unwrap();

    let preview = browser.get(&format!("/api/change-sets/{set}/undo")).await;
    assert_eq!(preview.status, StatusCode::OK, "{:?}", preview.body);
    assert_eq!(preview.body["possible"], true, "{:?}", preview.body);
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_eq!(undone.status, StatusCode::OK, "{:?}", undone.body);
    let after = browser
        .get(&format!("/api/releases/{release_id}"))
        .await
        .body;
    assert_eq!(
        after["labels"],
        json!([
            {"label": "Toshiba EMI", "catalogue_number": null},
            {"label": "EMI", "catalogue_number": "TOCT-2"},
        ])
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_keeps_every_genre(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Prog", utada);
    body["genres"] = json!([" Rock ", "Prog Rock", "", "rock", "Art Rock"]);
    let made = create(&mut browser, body).await;
    // Blank ones go, and one given again (ignoring case) is kept once.
    assert_eq!(made["genres"], json!(["Rock", "Prog Rock", "Art Rock"]));
    assert_eq!(made["genre"], "Rock");
    let url = format!("/api/releases/{}", id(&made));

    // A client from before 1.6 sends only `genre`: it is the first, and
    // the rest stay.
    let mut old_style = minimal("Prog", utada);
    old_style["genre"] = json!("Progressive");
    let saved = browser.put(&url, old_style.clone()).await;
    assert_eq!(saved.status, StatusCode::OK, "{:?}", saved.body);
    assert_eq!(
        saved.body["genres"],
        json!(["Progressive", "Prog Rock", "Art Rock"])
    );
    old_style["genre"] = Value::Null;
    let saved = browser.put(&url, old_style).await;
    assert_eq!(saved.body["genres"], json!(["Prog Rock", "Art Rock"]));
    assert_eq!(saved.body["genre"], "Prog Rock");
    // `genres` wins over `genre`.
    let mut both = minimal("Prog", utada);
    both["genre"] = json!("Ignored");
    both["genres"] = json!(["Jazz"]);
    assert_eq!(
        browser.put(&url, both).await.body["genres"],
        json!(["Jazz"])
    );

    // The filter and the Genre choices take any of them.
    let mut other = minimal("Fusion", utada);
    other["genres"] = json!(["Rock", "Jazz"]);
    create(&mut browser, other).await;
    assert_eq!(titles(&mut browser, "genre=JAZZ").await, ["Fusion", "Prog"]);
    assert_eq!(titles(&mut browser, "genre=rock").await, ["Fusion"]);
    let summary = browser.get("/api/releases/summary").await;
    assert_eq!(summary.status, StatusCode::OK, "{:?}", summary.body);
    assert_eq!(
        summary.body["genres"],
        json!([{"genre": "Jazz", "count": 2}, {"genre": "Rock", "count": 1}])
    );

    let mut long = minimal("Prog", utada);
    long["genres"] = json!(["Rock", "x".repeat(201)]);
    assert_bad_request(&browser.put(&url, long).await, "Genre 2: the Genre");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_change_to_the_genre_from_before_lists_is_undone_onto_the_first(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut body = minimal("Prog", utada);
    body["genres"] = json!(["Rock", "Prog Rock"]);
    let made = create(&mut browser, body).await;
    let release_id = id(&made);
    let set: i64 = sqlx::query_scalar(
        "INSERT INTO change_sets (key, user_name, via) VALUES (gen_random_uuid(), 'Kim', 'web') \
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO changes (change_set_id, object, object_id, action, revision, label, fields) \
         VALUES ($1, 'release', $2, 'changed', 1, 'Prog', $3)",
    )
    .bind(set)
    .bind(release_id)
    .bind(json!({"genre": {"old": "Pop", "new": "Rock"}}))
    .execute(&pool)
    .await
    .unwrap();
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_eq!(undone.status, StatusCode::OK, "{:?}", undone.body);
    let after = browser
        .get(&format!("/api/releases/{release_id}"))
        .await
        .body;
    assert_eq!(after["genres"], json!(["Pop", "Prog Rock"]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn several_releases_are_deleted_at_once_but_those_with_copies_or_files(pool: PgPool) {
    let mut browser = signed_in(&pool).await;
    let (utada, _) = artists(&mut browser).await;
    let mut ids = Vec::new();
    for title in ["Free", "Copied", "Unseen", "Filed", "Mirrored", "Also free"] {
        ids.push(id(&create(&mut browser, minimal(title, utada)).await));
    }
    let [free, copied, unseen, filed, mirrored, also_free] = ids[..] else {
        unreachable!()
    };
    // A Copy of Kim's, and one of Sam's in a Collection Kim can't see.
    let mine = browser
        .post("/api/collections", Some(json!({"name": "Mine"})))
        .await;
    let made = browser
        .post(
            "/api/copies",
            Some(json!({"collection_id": id(&mine.body), "release_id": copied})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    sqlx::query(
        "WITH sam AS (INSERT INTO users (issuer, subject, name)
                      VALUES ('i', 'sam', 'Sam') RETURNING id),
              theirs AS (INSERT INTO collections (owner_id, name, household_access)
                       SELECT id, 'Theirs', 'hidden' FROM sam RETURNING id)
         INSERT INTO copies (collection_id, release_id) SELECT id, $1 FROM theirs",
    )
    .bind(unseen)
    .execute(&pool)
    .await
    .unwrap();
    // Files in an ordinary library, and in one that follows it.
    sqlx::raw_sql(
        "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash)
         VALUES ('nas', false, true, decode('00', 'hex'));
         INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern, medium_pattern,
                                      track_pattern)
         SELECT name, (SELECT id FROM agents), '/srv/' || name, '{album}', 'CD{disc}', '{title}'
         FROM (VALUES ('shelf'), ('mirror')) v (name);
         INSERT INTO following_libraries (media_library_id, kind, source_media_library_id)
         SELECT m.id, 'mirror', s.id FROM media_libraries m, media_libraries s
         WHERE m.name = 'mirror' AND s.name = 'shelf';",
    )
    .execute(&pool)
    .await
    .unwrap();
    for (release, library) in [(filed, "shelf"), (mirrored, "mirror")] {
        sqlx::query(
            "INSERT INTO holdings (release_id, media_library_id, number, folder)
             SELECT $1, id, 1, 'a' FROM media_libraries WHERE name = $2",
        )
        .bind(release)
        .bind(library)
        .execute(&pool)
        .await
        .unwrap();
    }

    let mut picked = ids.clone();
    picked.extend([free, 999_999]);
    let asked = browser
        .post(
            "/api/releases/delete",
            Some(json!({"release_ids": picked, "dry_run": true})),
        )
        .await;
    assert_eq!(asked.status, StatusCode::OK, "{:?}", asked.body);
    assert_eq!(asked.body["deleted"], json!([free, also_free]));
    assert_eq!(count(&pool, "releases").await, 6);
    let done = browser
        .post("/api/releases/delete", Some(json!({"release_ids": picked})))
        .await;
    assert_eq!(done.status, StatusCode::OK, "{:?}", done.body);
    assert_eq!(done.body, asked.body);
    let kept: Vec<(&str, &str, &str)> = done.body["kept"]
        .as_array()
        .unwrap()
        .iter()
        .map(|kept| {
            (
                kept["release"]["title"]["original"].as_str().unwrap(),
                kept["reason"].as_str().unwrap(),
                kept["message"].as_str().unwrap(),
            )
        })
        .collect();
    let files = "the Release has files in Media libraries (Holdings)";
    assert_eq!(
        kept,
        [
            (
                "Copied",
                "has_copies",
                "the Release has 1 Copy; delete it first"
            ),
            // How many there are is their Collection's to tell.
            (
                "Unseen",
                "has_copies",
                "the Release has Copies in Collections you can't see; they must be deleted first"
            ),
            ("Filed", "has_files", files),
            // Deleting it alone would have the Mirror's file deleted.
            ("Mirrored", "has_files", files),
        ]
    );
    assert_eq!(count(&pool, "releases").await, 4);
    assert_eq!(count(&pool, "holdings").await, 2);
    assert_eq!(count(&pool, "removed_holdings").await, 0);

    // One undo brings both back, with their ids.
    let set: i64 = sqlx::query_scalar("SELECT max(id) FROM change_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_eq!(undone.status, StatusCode::OK, "{:?}", undone.body);
    for (release, title) in [(free, "Free"), (also_free, "Also free")] {
        let back = browser.get(&format!("/api/releases/{release}")).await;
        assert_eq!(back.body["title"]["original"], title, "{:?}", back.body);
    }

    for ids in [json!([]), json!((1..=1001).collect::<Vec<i64>>())] {
        let refused = browser
            .post("/api/releases/delete", Some(json!({"release_ids": ids})))
            .await;
        assert_bad_request(&refused, "give 1 to 1000 Releases");
    }
}
