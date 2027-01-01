//! Discogs (`/api/discogs`), creating Releases from it
//! (`/api/releases/import`) and pulling its fields
//! (`/api/releases/{id}/pull/discogs`), against a fake Discogs serving
//! recorded responses (`tests/fixtures/discogs/`).

use crate::support;

use std::time::Duration;

use axum::http::StatusCode;
use discurator_server::{
    VERSION,
    auth::{self, Identity, session},
    discogs::{self, Discogs, SearchQuery, Settings, Token},
    secret_key::SecretKey,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, Response,
    clock::{advance_past, assert_turns, settle, until},
    fake_discogs::{CONTACT, FakeDiscogs, TOKEN, fixture, token},
};

/// The Wall = ザ・ウォール (JP 2000): two CDs, 1-1 to 2-13, credited to
/// "Pink Floyd = ピンク・フロイド".
const THE_WALL: i64 = 7789130;
/// The Wall • Experience Edition (JP 2012): three CDs, the third with
/// headings.
const EXPERIENCE: i64 = 3511043;
/// Rage #2: a compilation by Various, every track its artist's own.
const RAGE: i64 = 1516285;
/// Pink Floyd's Discogs ID.
const PINK_FLOYD: i64 = 45467;

/// A fake Discogs, and a browser signed in to an app that asks it, with a
/// Collection of the User's linked to [`TOKEN`]'s account. The fake has
/// forgotten the requests linking made.
async fn setup(pool: &PgPool) -> (FakeDiscogs, Browser) {
    let fake = FakeDiscogs::start().await;
    let mut browser = signed_in(pool, fake.client(), Some(SecretKey::generate())).await;
    let collection = browser
        .post("/api/collections", Some(json!({"name": "CDs"})))
        .await;
    assert_eq!(
        collection.status,
        StatusCode::CREATED,
        "{:?}",
        collection.body
    );
    let linked = browser
        .put(
            &format!("/api/collections/{}/discogs", collection.body["id"]),
            json!({"token": TOKEN}),
        )
        .await;
    assert_ok(&linked);
    fake.clear_requests();
    (fake, browser)
}

async fn signed_in(pool: &PgPool, discogs: Discogs, secret_key: Option<SecretKey>) -> Browser {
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
    let session = session::create(pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut browser = Browser::new(support::app_with_discogs(pool.clone(), discogs, secret_key));
    browser.cookies.insert(session::COOKIE.to_owned(), session);
    browser
}

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

fn assert_error(response: &Response, status: StatusCode, code: &str) {
    assert_eq!(response.status, status, "{:?}", response.body);
    assert_eq!(response.body["code"], code, "{:?}", response.body);
}

/// Create a Release from the Discogs release `id`; returns the response's
/// body (`{release, warnings}`).
async fn import(browser: &mut Browser, id: i64) -> Value {
    let response = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": id.to_string()})),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body
}

/// Each Medium's Track numbers.
fn numbers(release: &Value) -> Vec<Vec<String>> {
    release["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| {
            medium["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|track| track["number"].as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

/// Every Track's title, in order.
fn titles(release: &Value) -> Vec<String> {
    release["media"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|medium| medium["tracks"].as_array().unwrap())
        .map(|track| track["title"]["original"].as_str().unwrap().to_owned())
        .collect()
}

/// The `PUT` body that stores `release` as it is: what an edit starts from.
fn input(release: &Value) -> Value {
    let credit = |credit: &Value| {
        json!({"entries": credit["entries"].as_array().unwrap().iter().map(|entry| json!({
            "artist_id": entry["artist"]["id"],
            "credited_name": entry["credited_name"],
            "join_phrase": entry["join_phrase"],
        })).collect::<Vec<_>>()})
    };
    json!({
        "title": release["title"],
        "artist_credit": credit(&release["artist_credit"]),
        "date": release["date"],
        "label": release["label"],
        "catalogue_number": release["catalogue_number"],
        "barcode": release["barcode"],
        "country": release["country"],
        "genre": release["genre"],
        "release_type": release["release_type"],
        "notes": release["notes"],
        "musicbrainz_id": release["musicbrainz_id"],
        "discogs_id": release["discogs_id"],
        "media": release["media"].as_array().unwrap().iter().map(|medium| json!({
            "id": medium["id"],
            "position": medium["position"],
            "title": medium["title"],
            "disc_ids": medium["disc_ids"],
            "tracks": medium["tracks"].as_array().unwrap().iter().map(|track| json!({
                "id": track["id"],
                "position": track["position"],
                "number": track["number"],
                "title": track["title"],
                "artist_credit": if track["artist_credit"].is_null() {
                    Value::Null
                } else {
                    credit(&track["artist_credit"])
                },
                "length_ms": track["length_ms"],
            })).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })
}

/// The diff's entry for `field`.
fn field<'a>(diff: &'a Value, field: &str) -> &'a Value {
    diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["field"] == field)
        .unwrap_or_else(|| panic!("no {field} in {diff:?}"))
}

/// The fields the diff says differ.
fn differing(diff: &Value) -> Vec<&str> {
    diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["differs"] == true)
        .map(|entry| entry["field"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_is_looked_up_with_the_token(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let response = browser
        .get(&format!("/api/discogs/releases/{THE_WALL}"))
        .await;
    assert_ok(&response);
    let release = &response.body;
    assert_eq!(release["id"], THE_WALL);
    assert_eq!(release["title"], "The Wall = ザ・ウォール");
    assert_eq!(release["artist"], "Pink Floyd = ピンク・フロイド");
    assert_eq!(
        release["artist_credit"],
        json!([
            {"artist_id": PINK_FLOYD, "name": "Pink Floyd", "credited_name": null, "join_phrase": " = "},
            {"artist_id": PINK_FLOYD, "name": "Pink Floyd", "credited_name": "ピンク・フロイド", "join_phrase": ""},
        ])
    );
    assert_eq!(release["country"], "Japan");
    assert_eq!(release["country_code"], "JP");
    assert_eq!(release["date"], "2000-06-28");
    assert_eq!(release["labels"][0]["name"], "EMI");
    assert_eq!(release["labels"][0]["catalogue_number"], "TOCP-65562•63");
    assert_eq!(release["formats"][0]["quantity"], 2);
    assert_eq!(release["tracklist"].as_array().unwrap().len(), 26);
    assert_eq!(release["tracklist"][0]["position"], "1-1");
    assert_eq!(release["tracklist"][0]["length_ms"], 199_000);
    assert_eq!(release["release_id"], Value::Null);

    let requests = fake.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, format!("/releases/{THE_WALL}"));
    assert_eq!(requests[0].token.as_deref(), Some(TOKEN));
    assert_eq!(
        requests[0].user_agent,
        format!("Discurator/{VERSION} +{CONTACT}")
    );

    let missing = browser.get("/api/discogs/releases/999999999").await;
    assert_error(&missing, StatusCode::NOT_FOUND, "not_found");
    let malformed = browser.get("/api/discogs/releases/nope").await;
    assert_error(&malformed, StatusCode::NOT_FOUND, "not_found");
}

#[tokio::test]
async fn an_answer_over_the_size_limit_is_refused() {
    let fake = FakeDiscogs::start().await;
    // The Wall is 37 KB, the token's identity a few bytes.
    let discogs = Discogs::new(Settings {
        max_response_bytes: 16 * 1024,
        ..fake.client().settings().clone()
    });
    let error = discogs.release(&token(), THE_WALL).await.unwrap_err();
    assert!(
        matches!(error, discogs::Error::TooLarge { limit: 16384 }),
        "{error:?}"
    );
    assert_eq!(fake.requests().len(), 1, "it isn't retried");
    discogs.identity(&token()).await.unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_linked_collection_discogs_isnt_set_up(pool: PgPool) {
    let fake = FakeDiscogs::start().await;
    let mut browser = signed_in(&pool, fake.client(), Some(SecretKey::generate())).await;
    let lookup = browser
        .get(&format!("/api/discogs/releases/{THE_WALL}"))
        .await;
    assert_error(&lookup, StatusCode::CONFLICT, "conflict");
    assert!(
        lookup.body["message"]
            .as_str()
            .unwrap()
            .contains("no Collection is linked to a Discogs account")
    );
    let import = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": THE_WALL.to_string()})),
        )
        .await;
    assert_error(&import, StatusCode::CONFLICT, "conflict");
    let search = browser.get("/api/discogs/releases?q=wall").await;
    assert_error(&search, StatusCode::CONFLICT, "conflict");
    assert!(fake.requests().is_empty());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_with_disc_numbers_becomes_media(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let created = import(&mut browser, THE_WALL).await;
    assert_eq!(created["warnings"], json!([]));
    let release = &created["release"];
    assert_eq!(release["discogs_id"], THE_WALL);
    assert_eq!(
        release["title"],
        json!({
            "original": "The Wall = ザ・ウォール",
            "variants": [],
            "display": {"value": "The Wall = ザ・ウォール", "tag": null},
        })
    );
    assert_eq!(release["date"], "2000-06-28");
    assert_eq!(release["label"], "EMI");
    assert_eq!(release["catalogue_number"], "TOCP-65562•63");
    assert_eq!(release["barcode"], "4988006782730");
    assert_eq!(release["country"], "JP");
    assert_eq!(release["genre"], "Rock");
    assert_eq!(release["notes"], Value::Null);

    // 1-1 to 1-13 and 2-1 to 2-13: two Media, numbered as printed on each.
    let expected: Vec<String> = (1..=13).map(|n| n.to_string()).collect();
    assert_eq!(numbers(release), [expected.clone(), expected]);
    let first = &release["media"][0]["tracks"][0];
    assert_eq!(
        first["title"]["original"],
        "In The Flesh? = イン・ザ・フレッシュ?"
    );
    assert_eq!(first["length_ms"], 199_000);
    assert_eq!(first["artist_credit"], Value::Null);
    assert_eq!(
        release["media"][1]["tracks"][12]["title"]["original"],
        "Outside The Wall = アウトサイド・ザ・ウォール"
    );

    // One Artist, credited twice: once as itself, then as ピンク・フロイド.
    let credit = &release["artist_credit"];
    assert_eq!(credit["original"], "Pink Floyd = ピンク・フロイド");
    let entries = credit["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["artist"]["id"], entries[1]["artist"]["id"]);
    assert_eq!(entries[0]["artist"]["discogs_id"], PINK_FLOYD);
    assert_eq!(entries[0]["artist"]["name"]["original"], "Pink Floyd");
    assert_eq!(entries[0]["credited_name"], Value::Null);
    assert_eq!(entries[0]["join_phrase"], " = ");
    assert_eq!(entries[1]["credited_name"]["original"], "ピンク・フロイド");
    assert_eq!(entries[1]["join_phrase"], "");
    let artists = browser.get("/api/artists").await;
    assert_eq!(artists.body["total"], 1);

    // What was fetched is its first snapshot, and every field was pulled
    // from it.
    let id = release["id"].as_i64().unwrap();
    let snapshots = browser.get(&format!("/api/releases/{id}/snapshots")).await;
    assert_ok(&snapshots);
    let snapshots = snapshots.body["snapshots"].as_array().unwrap().clone();
    assert_eq!(snapshots.len(), 2, "the release and its master");
    let of_release = snapshots
        .iter()
        .find(|snapshot| snapshot["external_id"].as_str() == Some(&*THE_WALL.to_string()))
        .unwrap();
    assert_eq!(of_release["source"], "discogs");
    let snapshot = browser
        .get(&format!(
            "/api/releases/{id}/snapshots/{}",
            of_release["id"]
        ))
        .await;
    // As fetched, without the market data (#856).
    let mut kept = fixture("release-7789130.json");
    discurator_server::discogs::client::without_market_data(&mut kept);
    assert_eq!(snapshot.body["payload"], kept);
    assert!(kept.get("num_for_sale").is_none());
    assert!(kept["community"].get("have").is_none());
    assert_eq!(kept["community"]["status"], "Accepted");

    // A lookup now says which Release it is.
    let lookup = browser
        .get(&format!("/api/discogs/releases/{THE_WALL}"))
        .await;
    assert_eq!(lookup.body["release_id"], id);

    // Importing it again is a conflict, before asking Discogs.
    let again = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": THE_WALL.to_string()})),
        )
        .await;
    assert_error(&again, StatusCode::CONFLICT, "conflict");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_linked_by_hand_is_a_conflict_too(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Pink Floyd"}})),
        )
        .await;
    let release = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "The Wall"},
                "artist_credit": {"entries": [{"artist_id": artist.body["id"]}]},
                "discogs_id": THE_WALL,
            })),
        )
        .await;
    assert_eq!(release.status, StatusCode::CREATED, "{:?}", release.body);
    let again = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": THE_WALL.to_string()})),
        )
        .await;
    assert_error(&again, StatusCode::CONFLICT, "conflict");
    assert!(fake.requests().is_empty());

    for (body, status) in [
        (
            json!({"source": "discogs", "external_id": "x"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"source": "discogs", "external_id": "-1"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"source": "musicbrainz", "external_id": "7789130"}),
            StatusCode::BAD_REQUEST,
        ),
        (
            json!({"source": "discogs", "external_id": "999999999"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let response = browser
            .post("/api/releases/import", Some(body.clone()))
            .await;
        assert_eq!(response.status, status, "{body}: {:?}", response.body);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn headings_are_left_out(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, EXPERIENCE).await["release"].clone();
    let counts: Vec<usize> = numbers(&release).iter().map(Vec::len).collect();
    assert_eq!(counts, [13, 13, 27]);
    let titles = titles(&release);
    for heading in [
        "Work In Progress",
        "Programme 1 (Band Demos)",
        "Programme 2 (Band Demos)",
    ] {
        assert!(!titles.iter().any(|title| title == heading), "{heading}");
    }
    assert_eq!(
        release["media"][2]["tracks"][0]["title"]["original"],
        "Prelude (Vera Lynn) - Roger Waters Original Demo"
    );
    assert_eq!(release["media"][2]["tracks"][13]["number"], "14");
    assert_eq!(
        release["title"]["original"],
        "The Wall • Experience Edition"
    );
    // The first barcode, without its spaces.
    assert_eq!(release["barcode"], "4988006892149");
    assert_eq!(release["catalogue_number"], "TOCP-71173~75");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_are_found_or_created_from_their_discogs_ids(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    // An Artist already linked to Pink Floyd's Discogs ID is the one
    // credited, under its own name.
    let existing = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "ピンク・フロイド", "variants": [{"tag": "en", "value": "Pink Floyd"}]}, "discogs_id": PINK_FLOYD})),
        )
        .await;
    assert_eq!(existing.status, StatusCode::CREATED);
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let entries = release["artist_credit"]["entries"].as_array().unwrap();
    assert_eq!(entries[0]["artist"]["id"], existing.body["id"]);
    assert_eq!(entries[1]["artist"]["id"], existing.body["id"]);
    // Credited as its own name: no credited name.
    assert_eq!(entries[1]["credited_name"], Value::Null);
    assert_eq!(
        release["artist_credit"]["original"],
        "ピンク・フロイド = ピンク・フロイド"
    );
    assert_eq!(browser.get("/api/artists").await.body["total"], 1);

    // A compilation: credited to Various, with each Track its artist's.
    let rage = import(&mut browser, RAGE).await["release"].clone();
    assert_eq!(rage["artist_credit"]["original"], "Various");
    assert_eq!(rage["country"], "FR");
    let tracks = rage["media"][0]["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 15);
    assert!(tracks.iter().all(|track| !track["artist_credit"].is_null()));
    // "Spor (2)" is Spor.
    let spor = &tracks[4]["artist_credit"]["entries"][0];
    assert_eq!(spor["artist"]["name"]["original"], "Spor");
    assert_eq!(
        spor["artist"]["discogs_id"],
        fixture("release-1516285.json")["tracklist"][4]["artists"][0]["id"]
    );
    // Credited without its "The".
    let union = &tracks[7]["artist_credit"]["entries"][0];
    assert_eq!(union["artist"]["name"]["original"], "The Union Underground");
    assert_eq!(union["credited_name"]["original"], "Union Underground");
    assert_eq!(tracks[7]["artist_credit"]["original"], "Union Underground");
    // Pink Floyd, Various and the fifteen Track artists.
    assert_eq!(browser.get("/api/artists").await.body["total"], 17);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_barcode_search_finds_the_release(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let created = import(&mut browser, THE_WALL).await;
    let response = browser
        .get("/api/discogs/releases?barcode=4%20988006-782730")
        .await;
    assert_ok(&response);
    let search = fake.requests().pop().unwrap();
    assert_eq!(search.path, "/database/search");
    assert_eq!(search.query["barcode"], "4988006782730");
    assert_eq!(search.query["type"], "release");
    assert_eq!(search.query["per_page"], "25");
    assert_eq!(search.query["page"], "1");
    let releases = response.body["releases"].as_array().unwrap();
    assert!(!releases.is_empty());
    assert!(response.body["total"].as_i64().unwrap() >= releases.len() as i64);
    let found = releases
        .iter()
        .find(|release| release["id"] == THE_WALL)
        .expect("The Wall is found by its barcode");
    assert_eq!(found["release_id"], created["release"]["id"]);
    assert_eq!(found["country"], "Japan");
    assert!(
        found["barcodes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "4988006782730")
    );

    // A catalogue number, the second page.
    let response = browser
        .get("/api/discogs/releases?catalogue_number=TOCP-65562&limit=10&offset=10")
        .await;
    assert_ok(&response);
    let search = fake.requests().pop().unwrap();
    assert_eq!(search.query["catno"], "TOCP-65562");
    assert_eq!(search.query["per_page"], "10");
    assert_eq!(search.query["page"], "2");

    for bad in [
        "/api/discogs/releases",
        "/api/discogs/releases?q=%20",
        "/api/discogs/releases?q=wall&limit=0",
        "/api/discogs/releases?q=wall&limit=101",
        "/api/discogs/releases?q=wall&limit=10&offset=5",
    ] {
        let response = browser.get(bad).await;
        assert_error(&response, StatusCode::BAD_REQUEST, "bad_request");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn rate_limited_requests_are_retried(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    fake.limited_for(2);
    let response = browser
        .get(&format!("/api/discogs/releases/{THE_WALL}"))
        .await;
    assert_ok(&response);
    let requests = fake.requests();
    assert_eq!(requests.len(), 3);
    // Backing off 20 then 40 ms.
    assert!(requests[2].at - requests[0].at >= Duration::from_millis(60));

    // Still limited after three retries: Discogs is limiting requests.
    fake.limited_for(10);
    let response = browser
        .get(&format!("/api/discogs/releases/{THE_WALL}"))
        .await;
    assert_error(&response, StatusCode::BAD_GATEWAY, "upstream");
    assert_eq!(fake.requests().len(), 3 + 4);
}

/// Each token's requests are spaced out, but two tokens don't wait for each
/// other; and as Discogs' remaining count falls, a token's requests slow
/// down. On tokio's paused clock, held still while requests are in flight,
/// so each reaches the fake at its turn (see `support::clock`).
#[tokio::test(start_paused = true)]
async fn each_token_has_its_own_limit() {
    use tokio::time::Instant;

    let fake = FakeDiscogs::start().await;
    let interval = Duration::from_millis(200);
    let client = Discogs::new(Settings {
        interval,
        window: Duration::from_secs(1),
        retry_delay: Duration::from_millis(20),
        ..Settings::new(&fake.url, Some(CONTACT))
    });
    let release = |token: &'static str| {
        let client = client.clone();
        tokio::spawn(async move {
            let token = Token::new(token).unwrap();
            client.release(&token, THE_WALL).await.unwrap();
        })
    };
    let arrivals = |token: &str| -> Vec<Instant> {
        fake.requests_with(token)
            .iter()
            .map(|request| request.at)
            .collect()
    };

    // Three each at once: one of each token's every interval, so neither
    // waits for the other.
    let began = Instant::now();
    let tasks: Vec<_> = ["one", "two"]
        .into_iter()
        .flat_map(|token| std::iter::repeat_n(token, 3))
        .map(release)
        .collect();
    let turns: Vec<_> = (0..3).map(|turn| began + turn * interval).collect();
    for (turn, &due) in turns.iter().enumerate() {
        if turn > 0 {
            advance_past(due).await;
        }
        until(&format!("turn {turn}"), || {
            ["one", "two"]
                .iter()
                .all(|token| arrivals(token).len() > turn)
        })
        .await;
    }
    until("the responses", || {
        tasks.iter().all(|task| task.is_finished())
    })
    .await;
    for task in tasks {
        task.await.unwrap();
    }
    assert_turns(&arrivals("one"), &turns);
    assert_turns(&arrivals("two"), &turns);

    // Two left in the (one-second) minute: the token's next request waits
    // half of it, and another token's doesn't.
    fake.remaining(2);
    let first = release("three");
    until("the first request", || first.is_finished()).await;
    first.await.unwrap();
    let [first_at] = arrivals("three")[..] else {
        panic!("{:?}", arrivals("three"));
    };
    fake.remaining(59);
    let second = release("three");
    let other = release("four");
    until("the other token", || other.is_finished()).await;
    other.await.unwrap();
    assert_eq!(arrivals("four"), [first_at]);
    // Past the token's interval, but not the half minute.
    advance_past(first_at + interval).await;
    settle(Duration::from_millis(100)).await;
    assert_eq!(arrivals("three").len(), 1);
    let half = first_at + Duration::from_millis(500);
    advance_past(half).await;
    until("the second request", || second.is_finished()).await;
    second.await.unwrap();
    assert_turns(&arrivals("three"), &[first_at, half]);
}

/// A token's background requests give way to its interactive ones: one
/// arriving while three wait goes at the next turn (#695). Another token's
/// background requests don't wait for either. On the paused clock, held
/// still while requests are in flight (see `support::clock`).
#[tokio::test(start_paused = true)]
async fn background_requests_give_way_to_interactive_ones() {
    use tokio::time::Instant;

    let fake = FakeDiscogs::start().await;
    let interval = Duration::from_millis(200);
    let client = Discogs::new(Settings {
        interval,
        window: Duration::from_secs(1),
        retry_delay: Duration::from_millis(20),
        ..Settings::new(&fake.url, Some(CONTACT))
    });
    let release = |client: &Discogs, token: &'static str, id: i64| {
        let client = client.clone();
        tokio::spawn(async move {
            let token = Token::new(token).unwrap();
            client.release(&token, id).await.unwrap();
        })
    };
    let requests = |token: &str| -> Vec<(String, Instant)> {
        fake.requests_with(token)
            .into_iter()
            .map(|request| (request.path, request.at))
            .collect()
    };

    let began = Instant::now();
    let background = client.background();
    let mut tasks: Vec<_> = (0..4)
        .map(|_| release(&background, "one", THE_WALL))
        .collect();
    tasks.push(release(&background, "two", THE_WALL));
    until("the first turn", || {
        requests("one").len() == 1 && requests("two").len() == 1
    })
    .await;
    // Midway to the next turn, a person asks.
    tasks.push(release(&client, "one", EXPERIENCE));
    let turns: Vec<_> = (0..5).map(|turn| began + turn * interval).collect();
    for (turn, &due) in turns.iter().enumerate().skip(1) {
        advance_past(due).await;
        until(&format!("turn {turn}"), || requests("one").len() > turn).await;
    }
    until("the responses", || {
        tasks.iter().all(|task| task.is_finished())
    })
    .await;
    for task in tasks {
        task.await.unwrap();
    }
    let one = requests("one");
    let paths: Vec<&str> = one.iter().map(|(path, _)| path.as_str()).collect();
    let wall = format!("/releases/{THE_WALL}");
    let experience = format!("/releases/{EXPERIENCE}");
    assert_eq!(paths, [&wall, &experience, &wall, &wall, &wall]);
    let arrivals: Vec<Instant> = one.iter().map(|&(_, at)| at).collect();
    assert_turns(&arrivals, &turns);
    assert_eq!(requests("two").len(), 1);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_field_is_pulled_on_its_own(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();

    // Fresh from Discogs: nothing differs, and every field was pulled from
    // the newest snapshot.
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(differing(&diff), Vec::<&str>::new());
    assert_eq!(diff["source"], "discogs");
    assert_eq!(diff["external_id"], THE_WALL.to_string());
    assert_eq!(diff["snapshot"]["latest"], true);
    let snapshot_id = diff["snapshot"]["id"].clone();
    for entry in diff["fields"].as_array().unwrap() {
        assert_eq!(entry["pulled"]["snapshot_id"], snapshot_id, "{entry}");
        assert_eq!(entry["pulled"]["source"], "discogs", "{entry}");
        assert_eq!(entry["changed_upstream"], false, "{entry}");
    }
    assert_eq!(diff["fields"].as_array().unwrap().len(), 20);
    assert_eq!(diff["upstream"]["tracklist"].as_array().unwrap().len(), 2);
    assert_eq!(diff["current"], diff["upstream"]);

    // Edit the title (adding a Variant), the label and a Track's title.
    let mut edit = input(&release);
    edit["title"] =
        json!({"original": "The Wall", "variants": [{"tag": "ja-Latn", "value": "Za Wōru"}]});
    edit["label"] = json!("Toshiba EMI");
    edit["media"][0]["tracks"][1]["title"] = json!({"original": "The Thin Ice"});
    let edited = browser.put(&format!("/api/releases/{id}"), edit).await;
    assert_ok(&edited);
    let track_ids = |release: &Value| -> Vec<Value> {
        release["media"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|medium| medium["tracks"].as_array().unwrap())
            .map(|track| track["id"].clone())
            .collect()
    };
    let ids_before = track_ids(&edited.body);
    let medium_ids: Vec<Value> = edited.body["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| medium["id"].clone())
        .collect();

    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_eq!(differing(&diff), ["title", "label", "labels", "tracklist"]);
    assert_eq!(diff["current"]["title"]["original"], "The Wall");
    assert_eq!(
        diff["upstream"]["title"]["original"],
        "The Wall = ザ・ウォール"
    );
    assert_eq!(diff["current"]["label"], "Toshiba EMI");
    assert_eq!(diff["upstream"]["label"], "EMI");
    // A local edit doesn't change where the field was pulled from.
    assert_eq!(field(&diff, "title")["pulled"]["snapshot_id"], snapshot_id);
    assert_eq!(field(&diff, "title")["changed_upstream"], false);

    // Pull the title back, and only the title: its Variant stays.
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["title"], "snapshot_id": snapshot_id})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), ["label", "labels", "tracklist"]);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(
        after["title"],
        json!({
            "original": "The Wall = ザ・ウォール",
            "variants": [{"tag": "ja-Latn", "value": "Za Wōru"}],
            "display": {"value": "The Wall = ザ・ウォール", "tag": null},
        })
    );
    assert_eq!(after["label"], "Toshiba EMI");

    // Pull the tracklist: every Medium and Track keeps its id.
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["tracklist"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), ["label", "labels"]);
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(track_ids(&after), ids_before);
    let medium_ids_after: Vec<Value> = after["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| medium["id"].clone())
        .collect();
    assert_eq!(medium_ids_after, medium_ids);
    assert_eq!(
        after["media"][0]["tracks"][1]["title"]["original"],
        "The Thin Ice = ザ・シン・アイス"
    );

    // "all" pulls the rest.
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": "all"})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    assert_eq!(
        browser.get(&format!("/api/releases/{id}")).await.body["label"],
        "EMI"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refetch_whose_market_data_changed_keeps_one_snapshot(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let of_release = |snapshots: &Value| {
        snapshots
            .as_array()
            .unwrap()
            .iter()
            .find(|snapshot| snapshot["external_id"].as_str() == Some(&*THE_WALL.to_string()))
            .unwrap()
            .clone()
    };
    let before = of_release(
        &browser
            .get(&format!("/api/releases/{id}/snapshots"))
            .await
            .body["snapshots"],
    );

    // Someone else lists a copy for sale, and two more members have it.
    let mut market_moved = fixture("release-7789130.json");
    market_moved["num_for_sale"] = json!(41);
    market_moved["lowest_price"] = json!(3.5);
    market_moved["community"]["have"] = json!(9999);
    market_moved["community"]["want"] = json!(1234);
    market_moved["community"]["rating"] = json!({"count": 77, "average": 4.1});
    fake.serve(&format!("/releases/{THE_WALL}"), market_moved);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    assert_ok(&refreshed);
    let snapshots = refreshed.body["snapshots"].as_array().unwrap();
    assert_eq!(
        snapshots.len(),
        2,
        "the release and its master: {snapshots:?}"
    );
    let after = of_release(&refreshed.body["snapshots"]);
    assert_eq!(after["id"], before["id"]);
    assert_eq!(after["fetched_at"], before["fetched_at"]);
    assert_ne!(after["checked_at"], before["checked_at"]);

    // Nothing changed upstream.
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    for field in diff.body["fields"].as_array().unwrap() {
        assert_ne!(field["changed_upstream"], true, "{field}");
    }

    // The entry itself changing is a new version.
    let mut edited = fixture("release-7789130.json");
    edited["date_changed"] = json!("2030-01-01T00:00:00-08:00");
    fake.serve(&format!("/releases/{THE_WALL}"), edited);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    // Two of the release, and its master's one.
    assert_eq!(refreshed.body["snapshots"].as_array().unwrap().len(), 3);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_migration_takes_the_market_data_out_of_kept_documents(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    // As a document was kept before #856.
    let raw = fixture("release-7789130.json");
    sqlx::query("UPDATE source_snapshots SET payload = $1 WHERE release_id = $2")
        .bind(&raw)
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    let unrelated = json!({"community": ["not", "an", "object"], "lowest_price": 1});
    sqlx::query(
        "INSERT INTO source_snapshots (release_id, source, external_id, payload) \
         VALUES ($1, 'discogs', '1', $2)",
    )
    .bind(id)
    .bind(&unrelated)
    .execute(&pool)
    .await
    .unwrap();

    let mut tx = pool.begin().await.unwrap();
    sqlx::raw_sql(include_str!(
        "../migrations/20261127165516_discogs_snapshots_without_market_data.sql"
    ))
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut kept = raw.clone();
    discurator_server::discogs::client::without_market_data(&mut kept);
    assert_ne!(kept, raw);
    let payloads: Vec<(String, Value)> = sqlx::query_as(
        "SELECT external_id, payload FROM source_snapshots WHERE release_id = $1 \
         ORDER BY external_id",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        payloads[0],
        (
            "1".to_owned(),
            json!({"community": ["not", "an", "object"]})
        )
    );
    assert_eq!(payloads[1], (THE_WALL.to_string(), kept));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_diff_shows_what_changed_upstream(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let first = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await
        .body;
    let first_snapshot = first["snapshot"]["id"].clone();

    // Discogs corrects the genre and the first track's length.
    let mut changed = fixture("release-7789130.json");
    changed["genres"] = json!(["Prog"]);
    changed["tracklist"][0]["duration"] = json!("3:20");
    fake.serve(&format!("/releases/{THE_WALL}"), changed);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    assert_ok(&refreshed);
    assert_eq!(refreshed.body["snapshots"].as_array().unwrap().len(), 3);

    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    let diff = diff.body;
    assert_ne!(diff["snapshot"]["id"], first_snapshot);
    assert_eq!(diff["snapshot"]["latest"], true);
    assert_eq!(differing(&diff), ["genre", "genres", "tracklist"]);
    assert_eq!(field(&diff, "genre")["changed_upstream"], true);
    assert_eq!(field(&diff, "tracklist")["changed_upstream"], true);
    assert_eq!(field(&diff, "title")["changed_upstream"], false);
    assert_eq!(diff["upstream"]["genre"], "Prog");
    assert_eq!(
        diff["upstream"]["tracklist"][0]["tracks"][0]["length_ms"],
        200_000
    );

    // The older snapshot can still be compared with, and pulled from.
    let old = browser
        .get(&format!(
            "/api/releases/{id}/pull/discogs?snapshot_id={first_snapshot}"
        ))
        .await;
    assert_ok(&old);
    assert_eq!(old.body["snapshot"]["latest"], false);
    assert_eq!(differing(&old.body), Vec::<&str>::new());

    // Pulling the genre from the newest one records it.
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["genre"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(field(&pulled.body, "genre")["changed_upstream"], false);
    assert_eq!(
        field(&pulled.body, "genre")["pulled"]["snapshot_id"],
        diff["snapshot"]["id"]
    );
    assert_eq!(field(&pulled.body, "tracklist")["changed_upstream"], true);
}

/// An import naming the release with leading zeros keeps its snapshot
/// under the release's own number, so the diff finds it and later
/// snapshots continue its history.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_import_keeps_the_canonical_release_number(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let imported = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "discogs", "external_id": " 007789130"})),
        )
        .await;
    assert_eq!(imported.status, StatusCode::CREATED, "{:?}", imported.body);
    let id = imported.body["release"]["id"].as_i64().unwrap();
    assert_eq!(imported.body["release"]["discogs_id"], THE_WALL);
    let snapshots = browser
        .get(&format!("/api/releases/{id}/snapshots"))
        .await
        .body["snapshots"]
        .clone();
    let external_ids: Vec<&str> = snapshots
        .as_array()
        .unwrap()
        .iter()
        .map(|snapshot| snapshot["external_id"].as_str().unwrap())
        .collect();
    assert_eq!(external_ids, ["master/11329", "7789130"]);

    // The diff reads the imported snapshot, without fetching another.
    fake.clear_requests();
    let first = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&first);
    assert!(fake.requests().is_empty(), "{:?}", fake.requests());
    assert_eq!(first.body["snapshot"]["id"], snapshots[1]["id"]);
    for entry in first.body["fields"].as_array().unwrap() {
        assert_eq!(entry["changed_upstream"], false, "{entry}");
    }

    // A change upstream continues the same history.
    let mut changed = fixture("release-7789130.json");
    changed["genres"] = json!(["Prog"]);
    fake.serve(&format!("/releases/{THE_WALL}"), changed);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    assert_ok(&refreshed);
    let snapshots: Vec<&Value> = refreshed.body["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|snapshot| snapshot["external_id"] != "master/11329")
        .collect();
    assert_eq!(snapshots.len(), 2);
    assert!(
        snapshots
            .iter()
            .all(|snapshot| snapshot["external_id"] == "7789130")
    );
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await
        .body;
    assert_eq!(field(&diff, "genre")["changed_upstream"], true);
    assert_eq!(field(&diff, "title")["changed_upstream"], false);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn pulling_refuses_what_it_cant_do(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Pink Floyd"}})),
        )
        .await;
    let unlinked = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "The Wall"},
                "artist_credit": {"entries": [{"artist_id": artist.body["id"]}]},
            })),
        )
        .await;
    let unlinked = unlinked.body["id"].as_i64().unwrap();
    let response = browser
        .get(&format!("/api/releases/{unlinked}/pull/discogs"))
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    let response = browser.get("/api/releases/999999/pull/discogs").await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");
    let response = browser
        .get(&format!("/api/releases/{unlinked}/pull/elsewhere"))
        .await;
    assert_error(&response, StatusCode::NOT_FOUND, "not_found");

    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}/pull/discogs");
    for body in [
        json!({"fields": []}),
        json!({"fields": "everything"}),
        json!({"fields": ["colour"]}),
        json!({"fields": "all", "snapshot_id": 999999}),
        json!({}),
    ] {
        let response = browser.post(&url, Some(body.clone())).await;
        assert!(
            matches!(
                response.status,
                StatusCode::BAD_REQUEST | StatusCode::CONFLICT
            ),
            "{body}: {:?}",
            response.body
        );
    }
    // A snapshot of another Release isn't this one's: as for one deleted
    // since a diff showed it (#725), compare again.
    let other = import(&mut browser, EXPERIENCE).await["release"].clone();
    let other_diff = browser
        .get(&format!("/api/releases/{}/pull/discogs", other["id"]))
        .await;
    let snapshot = &other_diff.body["snapshot"]["id"];
    let response = browser.get(&format!("{url}?snapshot_id={snapshot}")).await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    assert_eq!(
        response.body["message"],
        format!("the Release has no Snapshot {snapshot}: it may have been deleted. Compare again")
    );

    // It isn't linked to MusicBrainz.
    let response = browser
        .post(
            &format!("/api/releases/{id}/pull/musicbrainz"),
            Some(json!({"fields": "all"})),
        )
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_tracklist_pull_wont_lose_a_copied_medium(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let collection = browser
        .post("/api/collections", Some(json!({"name": "Shelf"})))
        .await;
    assert_eq!(
        collection.status,
        StatusCode::CREATED,
        "{:?}",
        collection.body
    );
    let copy = browser
        .post(
            "/api/copies",
            Some(json!({"release_id": id, "collection_id": collection.body["id"]})),
        )
        .await;
    assert_eq!(copy.status, StatusCode::CREATED, "{:?}", copy.body);

    // Discogs now has only the first disc.
    let mut one_disc = fixture("release-7789130.json");
    let tracklist: Vec<Value> = one_disc["tracklist"].as_array().unwrap()[..13].to_vec();
    one_disc["tracklist"] = json!(tracklist);
    fake.serve(&format!("/releases/{THE_WALL}"), one_disc);
    browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    let response = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["tracklist"]})),
        )
        .await;
    assert_error(&response, StatusCode::CONFLICT, "conflict");
    // Nothing changed, the pull record included.
    let after = browser.get(&format!("/api/releases/{id}")).await.body;
    assert_eq!(after["media"].as_array().unwrap().len(), 2);
}

/// Against the real Discogs: `DISCOGS_TOKEN=… cargo test -p discurator-server
/// --test integration discogs::the_real_discogs_answers -- --ignored --exact`.
#[tokio::test]
#[ignore = "reaches api.discogs.com"]
async fn the_real_discogs_answers() {
    let token = Token::new(&std::env::var("DISCOGS_TOKEN").expect("DISCOGS_TOKEN is set")).unwrap();
    let client = Discogs::new(Settings::new(
        discurator_server::discogs::client::DEFAULT_BASE_URL,
        Some(CONTACT),
    ));
    let release = client.release(&token, THE_WALL).await.unwrap();
    assert_eq!(release.parsed.id, THE_WALL);
    let identity = client.identity(&token).await.unwrap();
    let fields = client.fields(&token, &identity.username).await.unwrap();
    assert!(fields.fields.iter().any(|field| field.id == 1));
    let folders = client.folders(&token, &identity.username).await.unwrap();
    assert!(folders.folders.iter().any(|folder| folder.id == 0));
    let found = client
        .search_releases(
            &token,
            &SearchQuery {
                barcode: Some("4988006782730".to_owned()),
                ..Default::default()
            },
            5,
            1,
        )
        .await
        .unwrap();
    assert!(found.results.iter().any(|result| result.id == THE_WALL));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_label_and_catalogue_number_is_pulled(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let both = json!([
        {"label": "EMI", "catalogue_number": "TOCP-65562•63"},
        {"label": "EMI", "catalogue_number": "TOCP-65562•3"},
    ]);
    assert_eq!(release["labels"], both);
    // Its genres, then its styles (#858).
    assert_eq!(
        release["genres"],
        json!(["Rock", "Classic Rock", "Prog Rock"])
    );
    assert_eq!(release["genre"], "Rock");
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}");

    // Edited to one entry of its own, after the main label.
    let mut body = input(&release);
    body["labels"] = json!([
        {"label": "EMI", "catalogue_number": "TOCP-65562•63"},
        {"label": "Mine", "catalogue_number": "X-1"},
    ]);
    assert_ok(&browser.put(&url, body).await);
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    assert_eq!(differing(&diff.body), ["labels"]);
    assert_eq!(diff.body["upstream"]["labels"], both);
    assert_eq!(diff.body["upstream"]["catalogue_number"], "TOCP-65562•63");

    // The main label's catalogue number alone keeps the rest.
    let mut body = input(&browser.get(&url).await.body);
    body["labels"] = json!([
        {"label": "EMI", "catalogue_number": "TOCP-0"},
        {"label": "Mine", "catalogue_number": "X-1"},
    ]);
    assert_ok(&browser.put(&url, body).await);
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["catalogue_number"]})),
        )
        .await;
    assert_ok(&pulled);
    let after = browser.get(&url).await.body;
    assert_eq!(
        after["labels"],
        json!([
            {"label": "EMI", "catalogue_number": "TOCP-65562•63"},
            {"label": "Mine", "catalogue_number": "X-1"},
        ])
    );

    // The list replaces the whole list, and is undone as one.
    let pulled = browser
        .post(
            &format!("/api/releases/{id}/pull/discogs"),
            Some(json!({"fields": ["labels"]})),
        )
        .await;
    assert_ok(&pulled);
    assert_eq!(differing(&pulled.body), Vec::<&str>::new());
    assert_eq!(browser.get(&url).await.body["labels"], both);
    assert_eq!(field(&pulled.body, "labels")["pulled"]["source"], "discogs");
    let history = browser.get(&format!("/api/history/release/{id}")).await;
    assert_ok(&history);
    let set = history.body["change_sets"][0]["id"].as_i64().unwrap();
    let undone = browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await;
    assert_ok(&undone);
    assert_eq!(
        browser.get(&url).await.body["labels"][1],
        json!({"label": "Mine", "catalogue_number": "X-1"})
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn packaging_what_comes_with_it_and_the_status_are_read_from_discogs_words(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    for (id, packaging, comes_with, status) in [
        // "Slipcase, Gatefold Cardboard Sleeve", and an OBI strip in the notes.
        (
            EXPERIENCE,
            json!("gatefold_cover"),
            json!(["obi", "slipcase"]),
            "official",
        ),
        // "Issued in a cardboard sleeve.", a Promo.
        (RAGE, json!("cardboard_sleeve"), json!([]), "promotion"),
        // An obi strip in the notes, and no word for its packaging.
        (THE_WALL, Value::Null, json!(["obi"]), "official"),
    ] {
        let release = import(&mut browser, id).await["release"].clone();
        assert_eq!(release["packaging"], packaging, "{id}");
        assert_eq!(release["comes_with"], comes_with, "{id}");
        assert_eq!(release["status"], status, "{id}");
        // Its master's year (#860): both The Walls share one.
        let original = if id == RAGE {
            Value::Null
        } else {
            json!("1979")
        };
        assert_eq!(release["original_date"], original, "{id}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_s_master_is_a_related_snapshot_and_its_year_the_original_date(pool: PgPool) {
    let (fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    // Its master's year.
    assert_eq!(release["original_date"], "1979");
    assert!(
        fake.requests()
            .iter()
            .any(|request| request.path == "/masters/11329"),
        "the master is fetched with the release"
    );
    let id = release["id"].as_i64().unwrap();
    let snapshots = browser
        .get(&format!("/api/releases/{id}/snapshots"))
        .await
        .body["snapshots"]
        .as_array()
        .unwrap()
        .clone();
    let master = snapshots
        .iter()
        .find(|snapshot| snapshot["external_id"] == "master/11329")
        .unwrap_or_else(|| panic!("{snapshots:?}"));
    assert_eq!(master["source"], "discogs");
    // Kept without its market data, as its releases are.
    let kept = browser
        .get(&format!("/api/releases/{id}/snapshots/{}", master["id"]))
        .await;
    assert!(kept.body["payload"].get("num_for_sale").is_none());
    assert_eq!(kept.body["payload"]["year"], 1979);

    // The diff reads it as a related snapshot, and the Original date was
    // pulled from it, so it stays while it is.
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_ok(&diff);
    assert_eq!(diff.body["related_snapshots"][0]["id"], master["id"]);
    assert_eq!(diff.body["upstream"]["original_date"], "1979");
    assert_eq!(
        field(&diff.body, "original_date")["pulled"]["related_snapshot_ids"],
        json!([master["id"]])
    );
    let deleted = browser
        .delete(&format!("/api/releases/{id}/snapshots/{}", master["id"]))
        .await;
    assert_eq!(deleted.status, StatusCode::CONFLICT, "{:?}", deleted.body);

    // Refreshing fetches it again, and a changed year is changed upstream.
    let mut later = fixture("master-11329.json");
    later["year"] = json!(1980);
    fake.serve("/masters/11329", later);
    let refreshed = browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await;
    assert_ok(&refreshed);
    let diff = browser
        .get(&format!("/api/releases/{id}/pull/discogs"))
        .await;
    assert_eq!(differing(&diff.body), ["original_date"]);
    assert_eq!(field(&diff.body, "original_date")["changed_upstream"], true);

    // A release without a master has none.
    let rage = import(&mut browser, RAGE).await;
    assert_eq!(rage["release"]["original_date"], Value::Null);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disc_s_pressing_details_are_shown_beside_the_discogs_identifiers(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    // Not the linked Collection: a push to Discogs would make a Change set
    // of its own after the saves below, whenever it runs.
    let collection = browser
        .post("/api/collections", Some(json!({"name": "Shelf"})))
        .await
        .body["id"]
        .clone();
    let media: Vec<i64> = release["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| medium["id"].as_i64().unwrap())
        .collect();
    // CD1 read off as Discogs' first variant has it, with other spacing and
    // case, and both rings on lines of their own.
    let made = browser
        .post(
            "/api/copies",
            Some(json!({
                "collection_id": collection,
                "release_id": id,
                "discs": [{
                    "medium_id": media[0],
                    "media_condition": "NM",
                    "matrix": "emi uden 8312442 @ 2 2a2\nIFPI 28U5",
                    "mastering_sid": "IFPI L047",
                    "mould_sid": "ifpi 28u5",
                }],
            })),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let copy = made.body["id"].as_i64().unwrap();
    assert_eq!(made.body["discs"][0]["mould_sid"], "ifpi 28u5");
    assert_eq!(made.body["discs"][1]["matrix"], Value::Null);

    let pressings = browser
        .get(&format!("/api/releases/{id}/pressings?copy_id={copy}"))
        .await;
    assert_ok(&pressings);
    let identifiers = pressings.body["identifiers"].as_array().unwrap();
    let kinds: Vec<&str> = identifiers
        .iter()
        .map(|identifier| identifier["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds.len(), 10, "{kinds:?}");
    assert_eq!(
        identifiers[0],
        json!({"kind": "matrix", "value": "EMI UDEN 8312442 @2 2A2", "description": "Variant 1, CD1"})
    );
    let agrees: Vec<&str> = pressings.body["discs"][0]["agrees"]
        .as_array()
        .unwrap()
        .iter()
        .map(|index| {
            identifiers[index.as_u64().unwrap() as usize]["description"]
                .as_str()
                .unwrap()
        })
        .collect();
    // The matrix and mould code of Variant 1's CD1, and the mastering code
    // both variants share.
    assert_eq!(
        agrees,
        [
            "Variant 1, CD1",
            "Variant 1, CD1 and CD2",
            "Variant 1, CD1",
            "Variant 2, CD1 and CD2"
        ]
    );
    assert_eq!(pressings.body["discs"][1]["agrees"], json!([]));
    // Without a Copy, the identifiers alone.
    let alone = browser.get(&format!("/api/releases/{id}/pressings")).await;
    assert_eq!(alone.body["discs"], json!([]));
    assert_eq!(alone.body["discogs_id"], THE_WALL);

    // A save that leaves them out keeps them, as a client from before 1.6
    // sends it; `null` clears one.
    let url = format!("/api/copies/{copy}");
    let saved = browser
        .put(
            &url,
            json!({"collection_id": collection, "discs": [
                {"medium_id": media[0], "media_condition": "VG+"},
            ]}),
        )
        .await;
    assert_ok(&saved);
    assert_eq!(saved.body["discs"][0]["media_condition"], "VG+");
    assert_eq!(saved.body["discs"][0]["mastering_sid"], "IFPI L047");
    let saved = browser
        .put(
            &url,
            json!({"collection_id": collection, "discs": [
                {"medium_id": media[0], "media_condition": "VG+", "mould_sid": null},
            ]}),
        )
        .await;
    assert_ok(&saved);
    assert_eq!(saved.body["discs"][0]["mould_sid"], Value::Null);
    assert_eq!(saved.body["discs"][0]["mastering_sid"], "IFPI L047");

    // In the history, and undone.
    let history = browser.get(&format!("/api/history/copy/{copy}")).await;
    let set = history.body["change_sets"][0]["id"].as_i64().unwrap();
    assert_ok(
        &browser
            .post(&format!("/api/change-sets/{set}/undo"), None)
            .await,
    );
    assert_eq!(
        browser.get(&url).await.body["discs"][0]["mould_sid"],
        "ifpi 28u5"
    );

    // Another Release's Copy isn't this one's.
    let rage = import(&mut browser, RAGE).await["release"]["id"].clone();
    let other = browser
        .get(&format!("/api/releases/{rage}/pressings?copy_id={copy}"))
        .await;
    assert_eq!(other.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_s_packaging_suggests_a_sleeve_type_and_sets_none(pool: PgPool) {
    let (_fake, mut browser) = setup(&pool).await;
    let linked = browser.get("/api/collections").await.body[0]["id"].clone();
    let plain = browser
        .post("/api/collections", Some(json!({"name": "Not on Discogs"})))
        .await
        .body["id"]
        .clone();
    let release = import(&mut browser, THE_WALL).await["release"].clone();
    let id = release["id"].as_i64().unwrap();
    // The Wall's Discogs entry names no packaging: nothing to suggest.
    let suggested =
        |collection: &Value| format!("/api/releases/{id}/sleeve-type?collection_id={collection}");
    assert_eq!(
        browser.get(&suggested(&linked)).await.body,
        json!({"sleeve_type": null})
    );
    let mut body = input(&release);
    body["packaging"] = json!("digipak");
    assert_ok(&browser.put(&format!("/api/releases/{id}"), body).await);
    // The linked account's own option, and elsewhere the packaging's name.
    assert_eq!(
        browser.get(&suggested(&linked)).await.body,
        json!({"sleeve_type": "CD: Digipak"})
    );
    assert_eq!(
        browser.get(&suggested(&plain)).await.body,
        json!({"sleeve_type": "Digipak"})
    );
    assert_eq!(
        browser
            .get(&format!("/api/releases/{id}/sleeve-type"))
            .await
            .body,
        json!({"sleeve_type": "Digipak"})
    );

    // A Copy made without one has none, and is offered it; one with its
    // own keeps it, and is offered nothing.
    let bare = browser
        .post(
            "/api/copies",
            Some(json!({"collection_id": linked, "release_id": id})),
        )
        .await;
    assert_eq!(bare.status, StatusCode::CREATED, "{:?}", bare.body);
    assert_eq!(bare.body["sleeve_type"], Value::Null);
    assert_eq!(bare.body["suggested_sleeve_type"], "CD: Digipak");
    let own = browser
        .post(
            "/api/copies",
            Some(json!({"collection_id": plain, "release_id": id, "sleeve_type": "Jewel case"})),
        )
        .await;
    assert_eq!(own.body["sleeve_type"], "Jewel case");
    assert_eq!(own.body["suggested_sleeve_type"], Value::Null);
}
