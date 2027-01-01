//! Release images from Apple Music (#436): albums found by a Release's
//! barcode and by its artist and title, in a storefront, picked and
//! imported, against a fake of Apple's iTunes Search API and image server
//! made here. Its albums and artwork are made up.

use crate::support;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::{Query, State},
    http::{StatusCode, Uri, header},
    response::{IntoResponse, Response as AxumResponse},
};
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    images::{
        apple_music::{self, AppleMusic},
        store::Store,
    },
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, fake_images::jpeg};
use tokio::net::TcpListener;

/// A barcode (a UPC-A with the right check digit) the fake has two albums
/// for.
const BARCODE: &str = "720642462928";

#[derive(Default)]
struct Fake {
    /// Each request's path and query.
    requests: Vec<String>,
    /// Answer 403 to the API, as Apple does when limiting requests.
    busy: bool,
    /// Serve the largest artwork as more than the test's size limit.
    huge: bool,
}

#[derive(Clone)]
struct FakeState {
    fake: Arc<Mutex<Fake>>,
    url: String,
}

/// The stores the fake has.
const STORES: [&str; 3] = ["us", "jp", "fi"];

fn album(url: &str, id: u64, title: &str, artist: &str) -> Value {
    json!({
        "wrapperType": "collection", "collectionType": "Album", "collectionId": id,
        "collectionName": title, "artistName": artist, "trackCount": 10,
        "releaseDate": "1994-05-10T07:00:00Z", "country": "USA",
        "artworkUrl100": format!("{url}/art/{id}/100x100bb.jpg"),
    })
}

fn albums(url: &str) -> HashMap<u64, Value> {
    HashMap::from([
        (100, album(url, 100, "Harbour Lights", "Smoke Artist")),
        (
            101,
            album(url, 101, "Harbour Lights (Deluxe)", "Smoke Artist"),
        ),
        (
            300,
            album(url, 300, "Harbour Lights (Live)", "Smoke Artist"),
        ),
    ])
}

fn answer(results: Vec<Value>) -> AxumResponse {
    axum::Json(json!({"resultCount": results.len(), "results": results})).into_response()
}

async fn respond(
    State(state): State<FakeState>,
    uri: Uri,
    Query(query): Query<HashMap<String, String>>,
) -> AxumResponse {
    let mut fake = state.fake.lock().unwrap();
    fake.requests.push(uri.to_string());
    let path = uri.path();
    if let Some(rest) = path.strip_prefix("/art/") {
        let (id, size) = rest.split_once('/').unwrap();
        if fake.huge && size == apple_music::LARGE {
            return vec![0u8; 200_000].into_response();
        }
        return (
            [(header::CONTENT_TYPE, "image/jpeg")],
            jpeg(&format!("{id}/{size}"), 64, 64),
        )
            .into_response();
    }
    if fake.busy {
        return StatusCode::FORBIDDEN.into_response();
    }
    let store = query.get("country").map(String::as_str).unwrap_or("us");
    if !STORES.contains(&store) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let albums = albums(&state.url);
    match path {
        "/lookup" if query.contains_key("upc") => answer(if query["upc"] == BARCODE {
            vec![albums[&100].clone(), albums[&101].clone()]
        } else {
            Vec::new()
        }),
        "/lookup" if query.contains_key("id") => {
            let mut results: Vec<Value> = query["id"]
                .split(',')
                .filter_map(|id| albums.get(&id.parse().ok()?).cloned())
                .collect();
            // Lookups can answer songs too; they aren't albums.
            results.push(json!({"wrapperType": "track", "trackId": 9}));
            answer(results)
        }
        "/search"
            if query
                .get("term")
                .is_some_and(|term| term.contains("Harbour")) =>
        {
            // The barcode's first album again, and one more.
            answer(vec![albums[&100].clone(), albums[&300].clone()])
        }
        "/search" => answer(Vec::new()),
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn fake() -> (String, Arc<Mutex<Fake>>) {
    let fake = Arc::new(Mutex::new(Fake::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(respond).with_state(FakeState {
        fake: fake.clone(),
        url: url.clone(),
    });
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, fake)
}

struct Setup {
    browser: Browser,
    fake: Arc<Mutex<Fake>>,
    _data: Data,
}

/// A data directory, removed when dropped.
struct Data(std::path::PathBuf);

impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn setup(pool: &PgPool, max_bytes: u64) -> Setup {
    let (url, fake) = fake().await;
    let mut name = [0u8; 8];
    getrandom::fill(&mut name).unwrap();
    let name: String = name.iter().map(|b| format!("{b:02x}")).collect();
    let data = Data(std::env::temp_dir().join(format!("discurator-apple-{name}")));
    std::fs::create_dir_all(&data.0).unwrap();
    let mut state: AppState = support::state(pool.clone());
    state.auth = Arc::new(Auth::default());
    state.images = Store::open(Some(&data.0), max_bytes).unwrap();
    state.apple_music = AppleMusic::new(apple_music::Settings {
        interval: Duration::ZERO,
        ..apple_music::Settings::new(&url, "Discurator/test", "us")
    });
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
    Setup {
        browser,
        fake,
        _data: data,
    }
}

/// A Release by Smoke Artist titled `title`, with `barcode` and `country`.
async fn release(
    browser: &mut Browser,
    title: &str,
    barcode: Option<&str>,
    country: Option<&str>,
) -> i64 {
    let artist = browser
        .post(
            "/api/artists",
            Some(json!({"name": {"original": "Smoke Artist"}})),
        )
        .await;
    assert_eq!(artist.status, StatusCode::CREATED, "{:?}", artist.body);
    let response = browser
        .post(
            "/api/releases",
            Some(json!({
                "title": {"original": title},
                "artist_credit": {"entries": [{"artist_id": artist.body["id"]}]},
                "barcode": barcode,
                "country": country,
                "media": [{"position": 1, "tracks": [{"position": 1, "title": {"original": "One"}}]}],
            })),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{:?}", response.body);
    response.body["id"].as_i64().unwrap()
}

fn requests(fake: &Arc<Mutex<Fake>>) -> Vec<String> {
    std::mem::take(&mut fake.lock().unwrap().requests)
}

fn assert_ok(response: &Response) {
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn albums_are_found_by_barcode_then_by_name(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 1 << 20).await;
    // Worldwide: no store, so the default one.
    let id = release(&mut browser, "Harbour Lights", Some(BARCODE), Some("XW")).await;
    let list = browser
        .get(&format!("/api/releases/{id}/image-sources/apple_music"))
        .await;
    assert_ok(&list);
    assert_eq!(list.body["source"], "apple_music");
    assert_eq!(list.body["storefront"], "us");
    let images = list.body["images"].as_array().unwrap();
    let ids: Vec<&str> = images
        .iter()
        .map(|image| image["source_id"].as_str().unwrap())
        .collect();
    // The barcode's, then the search's that aren't among them.
    assert_eq!(ids, ["100", "101", "300"]);
    let found: Vec<&str> = images
        .iter()
        .map(|image| image["album"]["found_by"].as_str().unwrap())
        .collect();
    assert_eq!(found, ["barcode", "barcode", "search"]);
    let first = &images[0];
    assert_eq!(first["kind"], "front");
    assert_eq!(
        first["album"],
        json!({"title": "Harbour Lights", "artist": "Smoke Artist", "year": 1994,
               "track_count": 10, "storefront": "us", "found_by": "barcode"})
    );
    assert!(
        first["thumbnail_url"]
            .as_str()
            .unwrap()
            .ends_with("/art/100/300x300bb.jpg")
    );
    assert!(
        first["image_url"]
            .as_str()
            .unwrap()
            .ends_with("/art/100/10000x10000-100.jpg")
    );
    assert_eq!(first["image_id"], Value::Null);
    let asked = requests(&fake);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].starts_with("/lookup?upc=720642462928&entity=album&country=us"));
    assert!(asked[1].starts_with("/search?term=Smoke+Artist+Harbour+Lights&entity=album"));
    assert!(asked[1].ends_with("country=us"), "{asked:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_storefront_is_the_release_s_country_s_or_the_one_asked(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 1 << 20).await;
    let japanese = release(&mut browser, "Harbour Lights", None, Some("JP")).await;
    let list = browser
        .get(&format!(
            "/api/releases/{japanese}/image-sources/apple_music"
        ))
        .await;
    assert_ok(&list);
    assert_eq!(list.body["storefront"], "jp");
    assert_eq!(list.body["images"][0]["album"]["storefront"], "jp");
    // No barcode, so only a search.
    let asked = requests(&fake);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].ends_with("country=jp"));

    // Asked for another one.
    let list = browser
        .get(&format!(
            "/api/releases/{japanese}/image-sources/apple_music?storefront=FI"
        ))
        .await;
    assert_eq!(list.body["storefront"], "fi");
    let list = browser
        .get(&format!(
            "/api/releases/{japanese}/image-sources/apple_music?storefront=japan"
        ))
        .await;
    assert_eq!(list.status, StatusCode::BAD_REQUEST, "{:?}", list.body);
    requests(&fake);

    // A country Apple has no store for: asked, refused, then the default.
    let elsewhere = release(&mut browser, "Harbour Lights", None, Some("DE")).await;
    let list = browser
        .get(&format!(
            "/api/releases/{elsewhere}/image-sources/apple_music"
        ))
        .await;
    assert_ok(&list);
    assert_eq!(list.body["storefront"], "us");
    let asked = requests(&fake);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked[0].ends_with("country=de") && asked[1].ends_with("country=us"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_barcode_that_isn_t_one_isn_t_looked_up(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 1 << 20).await;
    let id = release(&mut browser, "Nothing Like It", Some("0000000000000"), None).await;
    let list = browser
        .get(&format!("/api/releases/{id}/image-sources/apple_music"))
        .await;
    assert_ok(&list);
    assert_eq!(list.body["images"], json!([]));
    let asked = requests(&fake);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].starts_with("/search?"));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_picked_album_s_artwork_is_imported_at_its_largest(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 1 << 20).await;
    let id = release(&mut browser, "Harbour Lights", Some(BARCODE), None).await;
    let uri = format!("/api/releases/{id}/image-sources/apple_music");

    // Never "all": the candidates are different albums.
    let all = browser.post(&uri, Some(json!({"images": "all"}))).await;
    assert_eq!(all.status, StatusCode::BAD_REQUEST, "{:?}", all.body);
    let unknown = browser
        .post(&uri, Some(json!({"images": ["999"], "storefront": "us"})))
        .await;
    assert_eq!(
        unknown.status,
        StatusCode::BAD_REQUEST,
        "{:?}",
        unknown.body
    );
    requests(&fake);

    let imported = browser
        .post(
            &uri,
            Some(json!({"images": ["300", "101"], "storefront": "us"})),
        )
        .await;
    assert_ok(&imported);
    let added = imported.body["added"].as_array().unwrap();
    assert_eq!(added.len(), 2, "{:?}", imported.body);
    // The first picked is the Release's front, as it had none.
    assert_eq!(added[0]["kind"], "front");
    assert_eq!(added[1]["kind"], "other");
    assert_eq!(added[0]["source"], "apple_music");
    assert_eq!(added[0]["source_id"], "300");
    assert!(
        added[0]["source_url"]
            .as_str()
            .unwrap()
            .ends_with("/art/300/10000x10000-100.jpg")
    );
    // Looked up again by id, then the artwork.
    let asked = requests(&fake);
    assert!(
        asked[0].starts_with("/lookup?id=300%2C101&country=us"),
        "{asked:?}"
    );
    assert_eq!(asked.len(), 3, "{asked:?}");

    // Listed again, they say so; imported again, they're skipped.
    let list = browser.get(&uri).await;
    let image_ids: Vec<&Value> = list.body["images"]
        .as_array()
        .unwrap()
        .iter()
        .map(|image| &image["image_id"])
        .collect();
    assert_eq!(image_ids[0], &Value::Null);
    assert!(
        image_ids[1].is_i64() && image_ids[2].is_i64(),
        "{image_ids:?}"
    );
    let again = browser.post(&uri, Some(json!({"images": ["300"]}))).await;
    assert_ok(&again);
    assert_eq!(again.body["added"], json!([]));
    assert_eq!(again.body["skipped"][0]["reason"], "already_there");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn artwork_over_the_size_limit_comes_at_the_default_quality(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 100_000).await;
    fake.lock().unwrap().huge = true;
    let id = release(&mut browser, "Harbour Lights", None, None).await;
    let imported = browser
        .post(
            &format!("/api/releases/{id}/image-sources/apple_music"),
            Some(json!({"images": ["300"]})),
        )
        .await;
    assert_ok(&imported);
    assert!(
        imported.body["added"][0]["source_url"]
            .as_str()
            .unwrap()
            .ends_with("/art/300/10000x10000bb.jpg"),
        "{:?}",
        imported.body
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn apple_limiting_requests_says_so(pool: PgPool) {
    let Setup {
        mut browser, fake, ..
    } = setup(&pool, 1 << 20).await;
    let id = release(&mut browser, "Harbour Lights", Some(BARCODE), None).await;
    fake.lock().unwrap().busy = true;
    let list = browser
        .get(&format!("/api/releases/{id}/image-sources/apple_music"))
        .await;
    assert_eq!(
        list.status,
        StatusCode::SERVICE_UNAVAILABLE,
        "{:?}",
        list.body
    );
    assert_eq!(list.body["code"], "busy");
    assert_eq!(
        list.body["message"],
        "Apple Music is limiting requests: try again in a minute"
    );
}
