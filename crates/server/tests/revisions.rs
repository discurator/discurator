//! Revisions (#256): a save of a Copy, Artist, Location, Collection or
//! Media library that started from an older revision is refused, instead of
//! putting back what its editor saw over someone else's change. Releases
//! have their own tests in `releases.rs`.

use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_protocol::{AgentMessage, Status};
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, agent::Server};

fn etag(response: &Response) -> &str {
    response.headers[header::ETAG].to_str().unwrap()
}

fn id(value: &Value) -> i64 {
    value["id"].as_i64().unwrap()
}

async fn created(browser: &mut Browser, uri: &str, body: Value) -> Value {
    let response = browser.post(uri, Some(body)).await;
    assert_eq!(
        response.status,
        StatusCode::CREATED,
        "{uri}: {:?}",
        response.body
    );
    assert_eq!(etag(&response), "\"1\"", "{uri}");
    assert_eq!(response.body["revision"], 1, "{uri}");
    response.body
}

async fn put_if_match(browser: &mut Browser, uri: &str, if_match: &str, json: &Value) -> Response {
    let request = Request::put(uri)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::IF_MATCH, if_match);
    browser.send(request, Body::from(json.to_string())).await
}

/// `url` is at revision 1. A save from it goes through and moves it to 2;
/// another that also started from 1 (`theirs`) is refused and changes
/// nothing, which `shown` reads back; one without `If-Match` replaces it.
async fn refuses_a_stale_save(
    browser: &mut Browser,
    url: &str,
    mine: Value,
    theirs: Value,
    shown: impl Fn(&Value) -> Value,
) {
    let got = browser.get(url).await;
    assert_eq!((got.status, etag(&got)), (StatusCode::OK, "\"1\""), "{url}");

    let saved = put_if_match(browser, url, "\"1\"", &mine).await;
    assert_eq!(saved.status, StatusCode::OK, "{url}: {:?}", saved.body);
    assert_eq!(
        (etag(&saved), &saved.body["revision"]),
        ("\"2\"", &json!(2)),
        "{url}"
    );

    let stale = put_if_match(browser, url, "\"1\"", &theirs).await;
    assert_eq!(
        stale.status,
        StatusCode::PRECONDITION_FAILED,
        "{url}: {:?}",
        stale.body
    );
    assert_eq!(stale.body["code"], "precondition_failed");
    let now = browser.get(url).await;
    assert_eq!(
        (shown(&now.body), etag(&now)),
        (shown(&saved.body), "\"2\""),
        "{url}"
    );

    let unconditional = browser.put(url, theirs).await;
    assert_eq!(
        (unconditional.status, etag(&unconditional)),
        (StatusCode::OK, "\"3\""),
        "{url}: {:?}",
        unconditional.body
    );
}

async fn release(browser: &mut Browser) -> (i64, i64) {
    let artist = created(
        browser,
        "/api/artists",
        json!({"name": {"original": "Mina Kurosawa"}}),
    )
    .await;
    let release = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": "Yoake no Machi"},
                "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                "media": [{"position": 1, "tracks": [{"position": 1, "title": {"original": "Asa"}}]}],
            })),
        )
        .await;
    assert_eq!(release.status, StatusCode::CREATED, "{:?}", release.body);
    (id(&release.body), id(&release.body["media"][0]))
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_refuse_a_stale_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (release_id, medium_id) = release(&mut browser).await;
    let collection = created(&mut browser, "/api/collections", json!({"name": "CDs"})).await;
    let shelf = created(&mut browser, "/api/locations", json!({"name": "Shelf"})).await;
    let copy = created(
        &mut browser,
        "/api/copies",
        json!({"collection_id": id(&collection), "release_id": release_id}),
    )
    .await;
    let body = |location: Option<i64>, notes: &str| {
        json!({
            "collection_id": id(&collection),
            "location_id": location,
            "notes": notes,
            "discs": [{"medium_id": medium_id, "media_condition": "VG"}],
        })
    };
    // A move to a Location from a list, then a save from a Sheet opened
    // before it, which would put the Copy back where it was.
    refuses_a_stale_save(
        &mut browser,
        &format!("/api/copies/{}", id(&copy)),
        body(Some(id(&shelf)), ""),
        body(None, "Cracked hinge."),
        |copy| json!([copy["location_id"], copy["notes"]]),
    )
    .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artists_refuse_a_stale_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let artist = created(
        &mut browser,
        "/api/artists",
        json!({"name": {"original": "宇多田ヒカル"}}),
    )
    .await;
    let url = format!("/api/artists/{}", id(&artist));
    refuses_a_stale_save(
        &mut browser,
        &url,
        json!({"name": {"original": "宇多田ヒカル"}, "sort_name": "Utada, Hikaru"}),
        json!({"name": {"original": "宇多田ヒカル"}, "discogs_id": 52616}),
        |artist| json!([artist["sort_name"], artist["discogs_id"]]),
    )
    .await;

    // Accepting offered Variants changes the name a PUT holds, so it moves
    // the revision on too.
    let accepted = browser
        .post(
            &format!("{url}/variants"),
            Some(json!({"variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]})),
        )
        .await;
    assert_eq!(accepted.status, StatusCode::OK, "{:?}", accepted.body);
    assert_eq!(accepted.body["revision"], 4);
    assert_eq!(etag(&accepted), "\"4\"");
    let stale = put_if_match(
        &mut browser,
        &url,
        "\"3\"",
        &json!({"name": {"original": "X"}}),
    )
    .await;
    assert_eq!(stale.status, StatusCode::PRECONDITION_FAILED);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn locations_refuse_a_stale_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let room = created(&mut browser, "/api/locations", json!({"name": "Study"})).await;
    let shelf = created(&mut browser, "/api/locations", json!({"name": "Shelf"})).await;
    refuses_a_stale_save(
        &mut browser,
        &format!("/api/locations/{}", id(&shelf)),
        json!({"name": "Shelf", "parent_id": id(&room)}),
        json!({"name": "Top shelf"}),
        |location| json!([location["name"], location["parent_id"]]),
    )
    .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn collections_refuse_a_stale_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let collection = created(&mut browser, "/api/collections", json!({"name": "CDs"})).await;
    refuses_a_stale_save(
        &mut browser,
        &format!("/api/collections/{}", id(&collection)),
        json!({"name": "Compact discs"}),
        json!({"name": "Singles"}),
        |collection| collection["name"].clone(),
    )
    .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn media_libraries_refuse_a_stale_save(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: "nas".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let (mut connected, _) = server.connect(&token.into_string()).await;
    connected
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    for _ in 0..100 {
        if server.agent_record(agent.id).await["allowed_library_roots"] == json!(["/srv/music"]) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let body =
        |name: &str| json!({"name": name, "agent_id": agent.id, "root_path": "/srv/music/flac"});
    let library = created(&mut browser, "/api/media-libraries", body("Main")).await;
    refuses_a_stale_save(
        &mut browser,
        &format!("/api/media-libraries/{}", id(&library)),
        body("Lossless"),
        body("Archive"),
        |library| library["name"].clone(),
    )
    .await;
}
