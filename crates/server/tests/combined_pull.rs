//! A Pull from both sources at once (#862): each field from the Release,
//! MusicBrainz or Discogs, and lists combined.

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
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

/// The Wall on MusicBrainz (a UK CD on CBS) and on Discogs (a Japanese one
/// on EMI): different editions, linked to one Release for the test.
const THE_WALL_MB: &str = "d4611812-e7cd-42bf-885a-b1cea9fd52bc";
const THE_WALL_DISCOGS: i64 = 7789130;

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

/// POST `json` to `uri` with `If-Match: if_match`.
async fn post_if_match(browser: &mut Browser, uri: &str, if_match: &str, json: Value) -> Response {
    let request = Request::post(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match);
    browser.send(request, Body::from(json.to_string())).await
}

fn field<'a>(diff: &'a Value, name: &str) -> &'a Value {
    diff["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["field"] == name)
        .unwrap_or_else(|| panic!("no {name}"))
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_pulls_some_fields_from_each_source_and_combines_lists(pool: PgPool) {
    let (_musicbrainz, _discogs, mut browser) = setup(&pool).await;
    let made = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": THE_WALL_MB})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let release = made.body["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let url = format!("/api/releases/{id}");
    let pull = format!("/api/releases/{id}/pull");

    // Linked to MusicBrainz only: Discogs is absent.
    let diff = ok(&browser.get(&pull).await);
    assert!(diff["musicbrainz"].is_object());
    assert_eq!(diff["discogs"], Value::Null);
    assert_eq!(field(&diff, "title")["discogs"], Value::Null);
    let refused = browser
        .post(&pull, Some(json!({"picks": {"title": "discogs"}})))
        .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );

    // Linked to Discogs too, with a label of its own.
    let mut body = input(&release);
    body["discogs_id"] = json!(THE_WALL_DISCOGS);
    body["labels"] = json!([{"label": "Mine", "catalogue_number": "MINE-1"}]);
    ok(&browser.put(&url, body).await);

    let diff = ok(&browser.get(&pull).await);
    assert!(diff["musicbrainz"].is_object() && diff["discogs"].is_object());
    assert_eq!(
        diff["discogs"]["upstream"]["title"]["original"],
        "The Wall = ザ・ウォール"
    );
    let title = field(&diff, "title");
    assert_eq!(title["musicbrainz"]["comparison"], "same");
    assert_eq!(title["discogs"]["comparison"], "differs");
    assert_eq!(title["combinable"], false);
    assert_eq!(field(&diff, "labels")["combinable"], true);
    // MusicBrainz has no ISRCs here; Discogs none at all.
    assert_eq!(field(&diff, "isrcs")["discogs"]["comparison"], "missing");
    assert_eq!(
        field(&diff, "packaging")["discogs"]["comparison"],
        "missing"
    );

    // Combine only for lists.
    let refused = browser
        .post(&pull, Some(json!({"picks": {"title": "combine"}})))
        .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        refused.body
    );

    // Combine's result, before pulling: the Release's own, then
    // MusicBrainz's, then Discogs', each saying where from, and the
    // duplicates left out.
    let labels = &field(&diff, "labels")["combined"];
    let origins: Vec<(&str, &str)> = labels["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            (
                entry["origin"].as_str().unwrap(),
                entry["label"]["catalogue_number"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        origins,
        [
            ("release", "MINE-1"),
            ("musicbrainz", "CDCBS 88485"),
            ("discogs", "TOCP-65562•63"),
            ("discogs", "TOCP-65562•3"),
        ]
    );
    let genres = &field(&diff, "genres")["combined"];
    for left in genres["left_out"].as_array().unwrap() {
        let kept = &genres["entries"][left["duplicate_of"].as_u64().unwrap() as usize];
        assert_eq!(
            kept["genre"].as_str().unwrap().to_lowercase(),
            left["genre"].as_str().unwrap().to_lowercase()
        );
    }
    assert_eq!(field(&diff, "title")["combined"], Value::Null);

    // Refused when the Release changed since the comparison.
    let revision = diff["revision"].as_i64().unwrap();
    let picks = json!({"picks": {
        "title": "discogs",
        "packaging": "musicbrainz",
        "labels": "combine",
        "genres": "combine",
    }});
    let stale = post_if_match(
        &mut browser,
        &pull,
        &format!("\"{}\"", revision - 1),
        picks.clone(),
    )
    .await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{:?}",
        stale.body
    );
    assert_eq!(
        ok(&browser.get(&url).await)["title"]["original"],
        "The Wall"
    );

    let pulled = post_if_match(&mut browser, &pull, &format!("\"{revision}\""), picks).await;
    let pulled = ok(&pulled);
    assert!(pulled["revision"].as_i64().unwrap() > revision);
    assert_eq!(field(&pulled, "title")["discogs"]["comparison"], "same");
    let after = ok(&browser.get(&url).await);
    assert_eq!(after["title"]["original"], "The Wall = ザ・ウォール");
    assert_eq!(after["packaging"], "jewel_case");
    // The Release's own first, then MusicBrainz's, then Discogs'.
    assert_eq!(
        after["labels"],
        json!([
            {"label": "Mine", "catalogue_number": "MINE-1"},
            {"label": "CBS", "catalogue_number": "CDCBS 88485"},
            {"label": "EMI", "catalogue_number": "TOCP-65562•63"},
            {"label": "EMI", "catalogue_number": "TOCP-65562•3"},
        ])
    );
    let genres: Vec<String> = after["genres"]
        .as_array()
        .unwrap()
        .iter()
        .map(|genre| genre.as_str().unwrap().to_lowercase())
        .collect();
    let mut unique = genres.clone();
    unique.dedup();
    assert_eq!(genres, unique, "each once");
    assert!(
        genres.contains(&"progressive rock".to_owned()),
        "{genres:?}"
    );
    assert!(genres.contains(&"classic rock".to_owned()), "{genres:?}");
    // Its date, not picked, is its own.
    assert_eq!(after["date"], release["date"]);

    // One Change set, undone as one.
    let history = ok(&browser.get(&format!("/api/history/release/{id}")).await);
    let set = history["change_sets"][0]["id"].as_i64().unwrap();
    ok(&browser
        .post(&format!("/api/change-sets/{set}/undo"), None)
        .await);
    let undone = ok(&browser.get(&url).await);
    assert_eq!(undone["title"]["original"], "The Wall");
    assert_eq!(
        undone["labels"],
        json!([{"label": "Mine", "catalogue_number": "MINE-1"}])
    );
}

/// A source that doesn't answer (#943): the comparison goes on with the
/// other and says why, a Pull picks from the one that answered, and trying
/// again fetches only the one that failed.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_source_that_does_not_answer_leaves_the_other_to_pull_from(pool: PgPool) {
    let (musicbrainz, discogs, mut browser) = setup(&pool).await;
    let made = browser
        .post(
            "/api/releases/import",
            Some(json!({"source": "musicbrainz", "external_id": THE_WALL_MB})),
        )
        .await;
    assert_eq!(made.status, StatusCode::CREATED, "{:?}", made.body);
    let release = made.body["release"].clone();
    let id = release["id"].as_i64().unwrap();
    let pull = format!("/api/releases/{id}/pull");
    // Linked to Discogs too, never fetched there, and with a label of its
    // own, so MusicBrainz's Labels differ.
    let mut body = input(&release);
    body["discogs_id"] = json!(THE_WALL_DISCOGS);
    body["labels"] = json!([{"label": "Mine", "catalogue_number": "MINE-1"}]);
    ok(&browser.put(&format!("/api/releases/{id}"), body).await);

    // Discogs keeps limiting requests: MusicBrainz's side is there,
    // Discogs' is listed as failed, with why.
    discogs.limited_for(1000);
    let diff = ok(&browser.get(&pull).await);
    assert!(diff["musicbrainz"].is_object());
    assert_eq!(diff["discogs"], Value::Null);
    assert_eq!(
        diff["failed"],
        json!([{
            "source": "discogs",
            "reason": "Discogs is limiting requests: try again in a minute",
        }])
    );
    assert_eq!(
        field(&diff, "labels")["musicbrainz"]["comparison"],
        "differs"
    );
    assert_eq!(field(&diff, "labels")["discogs"], Value::Null);
    let combined: Vec<&Value> = field(&diff, "labels")["combined"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| &entry["origin"])
        .collect();
    assert!(
        combined.iter().all(|origin| *origin != "discogs"),
        "{combined:?}"
    );

    // A pick from Discogs fails as Discogs did; picks from MusicBrainz, and
    // Combine of what answered, are pulled.
    let refused = post_if_match(
        &mut browser,
        &pull,
        &format!("\"{}\"", diff["revision"]),
        json!({"picks": {"title": "discogs"}}),
    )
    .await;
    assert_eq!(
        refused.status,
        StatusCode::BAD_GATEWAY,
        "{:?}",
        refused.body
    );
    assert_eq!(
        refused.body["message"],
        "Discogs is limiting requests: try again in a minute"
    );
    let pulled = post_if_match(
        &mut browser,
        &pull,
        &format!("\"{}\"", diff["revision"]),
        json!({"picks": {"labels": "combine"}}),
    )
    .await;
    let pulled = ok(&pulled);
    assert_eq!(pulled["failed"][0]["source"], "discogs");
    let labels = ok(&browser.get(&format!("/api/releases/{id}")).await)["labels"].clone();
    assert_eq!(labels[0]["label"], "Mine");
    assert!(labels.as_array().unwrap().len() > 1, "{labels:?}");

    // Trying again: Discogs is fetched, and MusicBrainz isn't asked again.
    discogs.limited_for(0);
    musicbrainz.clear_requests();
    ok(&browser
        .post(
            &format!("/api/releases/{id}/snapshots"),
            Some(json!({"source": "discogs"})),
        )
        .await);
    let diff = ok(&browser.get(&pull).await);
    assert!(diff["musicbrainz"].is_object() && diff["discogs"].is_object());
    assert_eq!(diff["failed"], json!([]));
    assert_eq!(musicbrainz.paths(), Vec::<String>::new());

    // When no source answers, the comparison fails as the first did: a
    // Release linked to both, with no Snapshot of either.
    let artist = &release["artist_credit"]["entries"][0]["artist"]["id"];
    let other = ok(&browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Something Else"},
                "artist_credit": {"entries": [{"artist_id": artist}]},
                "media": [],
                "musicbrainz_id": "0b2d7a52-8c43-4f0e-9d4a-3a0a8f9f6c11",
                "discogs_id": 1234567,
            })),
        )
        .await);
    let pull = format!("/api/releases/{}/pull", other["id"]);
    musicbrainz.busy_for(100, None);
    discogs.limited_for(1000);
    let failed = browser.get(&pull).await;
    assert_eq!(failed.status, StatusCode::BAD_GATEWAY, "{:?}", failed.body);
    assert_eq!(
        failed.body["message"],
        "MusicBrainz is busy: try again in a minute"
    );
}
