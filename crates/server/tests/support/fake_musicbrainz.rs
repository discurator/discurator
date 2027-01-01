//! A fake MusicBrainz web service serving the responses recorded in
//! `tests/fixtures/musicbrainz/` (`record.sh` there records them), so the
//! tests never reach the real one.
//!
//! It answers like MusicBrainz for what was recorded:
//!
//! - `/ws/2/release/<id>`: `release-<id>.json`; with `inc=url-rels` alone,
//!   `release-<id>-url-rels.json` (#696).
//! - `/ws/2/release?artist=<id>` (a browse): `browse-releases-<id>.json`,
//!   or none (#715).
//! - `/ws/2/url?resource=https://www.discogs.com/release/<id>`:
//!   `url-discogs-release-<id>.json`.
//! - `/ws/2/artist/<id>`: `artist-<id>.json`.
//! - `/ws/2/discid/<id>`: `discid-<id>.json`; for an unknown one,
//!   `discid-toc.json` when there is a `toc`, else a 404.
//! - `/ws/2/release?query=barcode:"<b>"` (or `catno:"<c>"`):
//!   `search-barcode-<b>.json` (`search-catno-<c>.json`); anything else
//!   matches nothing.
//!
//! Anything else is a 404, URL lookups (`/ws/2/url?resource=…`) included
//! unless a test serves one (`serve_url`). It records every request, can be
//! made busy (503) for a number of requests, and can serve another document
//! for a path.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use discurator_server::musicbrainz::{MusicBrainz, Settings};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::net::TcpListener;

/// One request the fake received.
#[derive(Debug, Clone)]
pub struct Request {
    pub path: String,
    /// Decoded: `+` is a space again.
    pub query: HashMap<String, String>,
    pub user_agent: String,
    pub at: std::time::Instant,
}

#[derive(Default)]
struct Shared {
    requests: Vec<Request>,
    /// How many more requests to answer 503, and the `Retry-After` to send.
    busy: usize,
    retry_after: Option<String>,
    /// The `X-RateLimit-Zone` to send with them.
    zone: Option<String>,
    /// Documents to serve instead of the fixtures, by path.
    overrides: HashMap<String, Value>,
}

#[derive(Clone)]
pub struct FakeMusicBrainz {
    /// The web service's root, as the client's `base_url`.
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

pub const CONTACT: &str = "https://example.invalid/";

impl FakeMusicBrainz {
    pub async fn start() -> Self {
        Self::start_on(0).await
    }

    /// On `port`, 0 for any: a fixed one for a dev server to use.
    pub async fn start_on(port: u16) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(answer).with_state(shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url: format!("http://{address}/ws/2"),
            shared,
        }
    }

    /// A client for it, with waits short enough for tests.
    pub fn client(&self) -> MusicBrainz {
        MusicBrainz::new(Settings {
            interval: Duration::from_millis(20),
            retry_delay: Duration::from_millis(20),
            overload_delay: Duration::from_millis(20),
            ..Settings::new(&self.url, Some(CONTACT))
        })
    }

    pub fn requests(&self) -> Vec<Request> {
        self.shared.lock().unwrap().requests.clone()
    }

    /// Wait until a request for `path` has come, at most five seconds: one
    /// the server makes after answering, as an Artist's Snapshot is fetched
    /// after its save (#922).
    pub async fn wait_for(&self, path: &str) {
        for _ in 0..500 {
            if self.requests().iter().any(|request| request.path == path) {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("no request for {path} came");
    }

    /// Forget the requests received so far.
    pub fn clear_requests(&self) {
        self.shared.lock().unwrap().requests.clear();
    }

    /// The paths requested so far, in order.
    pub fn paths(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|request| request.path)
            .collect()
    }

    /// Answer the next `count` requests 503, as MusicBrainz does when it is
    /// busy, with a `Retry-After` if given.
    pub fn busy_for(&self, count: usize, retry_after: Option<&str>) {
        let mut shared = self.shared.lock().unwrap();
        shared.busy = count;
        shared.retry_after = retry_after.map(str::to_owned);
        shared.zone = None;
    }

    /// Answer the next `count` requests as MusicBrainz does when it is
    /// overloaded as a whole: 503, in the `global` zone.
    pub fn overloaded_for(&self, count: usize, retry_after: Option<&str>) {
        self.busy_for(count, retry_after);
        self.shared.lock().unwrap().zone = Some("global".to_owned());
    }

    /// Serve `document` for a URL lookup of `resource`
    /// (`/ws/2/url?resource=<resource>`); a URL it isn't given is a 404, as
    /// MusicBrainz answers for a URL it doesn't know.
    pub fn serve_url(&self, resource: &str, document: Value) {
        self.serve(&format!("/ws/2/url?resource={resource}"), document);
    }

    /// Serve `document` for a lookup of release `mbid`'s URL relations
    /// (`inc=url-rels`, #696), apart from its whole lookup at the same path.
    pub fn serve_release_urls(&self, mbid: &str, document: Value) {
        self.serve(&format!("/ws/2/release/{mbid}?inc=url-rels"), document);
    }

    /// Serve `document` for a lookup of artist `mbid`'s URL relations
    /// (`inc=url-rels`), apart from its lookup with aliases (#698).
    pub fn serve_artist_urls(&self, mbid: &str, document: Value) {
        self.serve(&format!("/ws/2/artist/{mbid}?inc=url-rels"), document);
    }

    /// Serve `document` for an artist search with this `query` (#698).
    pub fn serve_artist_search(&self, query: &str, document: Value) {
        self.serve(&format!("/ws/2/artist?query={query}"), document);
    }

    /// Serve `document` for a release search with this `query` (#697).
    pub fn serve_search(&self, query: &str, document: Value) {
        self.serve(&format!("/ws/2/release?query={query}"), document);
    }

    /// Serve `document` for `path` (such as `/ws/2/release/<id>`) instead.
    pub fn serve(&self, path: &str, document: Value) {
        self.shared
            .lock()
            .unwrap()
            .overrides
            .insert(path.to_owned(), document);
    }
}

pub fn fixture(name: &str) -> Value {
    let path = fixtures().join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("no fixture {}", path.display()));
    serde_json::from_slice(&bytes).unwrap()
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/musicbrainz")
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(fixture("discid-not-found.json")),
    )
        .into_response()
}

async fn answer(
    State(shared): State<Arc<Mutex<Shared>>>,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let path = uri.path().to_owned();
    let document = {
        let mut shared = shared.lock().unwrap();
        shared.requests.push(Request {
            path: path.clone(),
            query: query.clone(),
            user_agent: headers
                .get(header::USER_AGENT)
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap_or_default(),
            at: std::time::Instant::now(),
        });
        if shared.busy > 0 {
            shared.busy -= 1;
            let mut response =
                (StatusCode::SERVICE_UNAVAILABLE, Json(fixture("busy.json"))).into_response();
            if let Some(retry_after) = &shared.retry_after {
                response
                    .headers_mut()
                    .insert(header::RETRY_AFTER, retry_after.parse().unwrap());
            }
            if let Some(zone) = &shared.zone {
                response
                    .headers_mut()
                    .insert("x-ratelimit-zone", zone.parse().unwrap());
            }
            return response;
        }
        let key = match query.get("resource") {
            Some(resource) if path == "/ws/2/url" => format!("{path}?resource={resource}"),
            _ if url_rels(&path, &query) => format!("{path}?inc=url-rels"),
            _ if path == "/ws/2/release" && query.contains_key("artist") => {
                format!("{path}?artist={}", query["artist"])
            }
            _ if path == "/ws/2/release" || path == "/ws/2/artist" => {
                format!(
                    "{path}?query={}",
                    query.get("query").cloned().unwrap_or_default()
                )
            }
            _ => path.clone(),
        };
        // A search served by its query, or every search by its path.
        shared
            .overrides
            .get(&key)
            .or_else(|| shared.overrides.get(&path))
            .cloned()
    };
    if let Some(document) = document {
        return Json(document).into_response();
    }
    assert_eq!(query.get("fmt").map(String::as_str), Some("json"));
    let file = |name: String| {
        let path = fixtures().join(&name);
        path.is_file().then(|| Json(fixture(&name)).into_response())
    };
    if let Some(id) = path.strip_prefix("/ws/2/release/") {
        if url_rels(&path, &query) {
            return file(format!("release-{id}-url-rels.json")).unwrap_or_else(not_found);
        }
        return file(format!("release-{id}.json")).unwrap_or_else(not_found);
    }
    if path == "/ws/2/url"
        && let Some(id) = query
            .get("resource")
            .and_then(|resource| resource.strip_prefix("https://www.discogs.com/release/"))
    {
        return file(format!("url-discogs-release-{id}.json")).unwrap_or_else(not_found);
    }
    if let Some(id) = path.strip_prefix("/ws/2/artist/") {
        return file(format!("artist-{id}.json")).unwrap_or_else(not_found);
    }
    if let Some(id) = path.strip_prefix("/ws/2/discid/") {
        return file(format!("discid-{id}.json"))
            .or_else(|| {
                query
                    .contains_key("toc")
                    .then(|| file("discid-toc.json".to_owned()))?
            })
            .unwrap_or_else(not_found);
    }
    if path == "/ws/2/release"
        && let Some(artist) = query.get("artist")
    {
        return file(format!("browse-releases-{artist}.json")).unwrap_or_else(|| {
            Json(json!({"release-count": 0, "release-offset": 0, "releases": []})).into_response()
        });
    }
    if path == "/ws/2/release" {
        let search = query.get("query").map(String::as_str).unwrap_or_default();
        let recorded = [("barcode:", "barcode"), ("catno:", "catno")]
            .iter()
            .find_map(|(field, name)| {
                let value = search.strip_prefix(field)?.trim_matches('"');
                file(format!("search-{name}-{value}.json"))
            });
        return recorded.unwrap_or_else(|| {
            Json(json!({"created": "2026-11-10T20:00:00.000Z", "count": 0, "offset": 0, "releases": []}))
                .into_response()
        });
    }
    not_found()
}

/// Whether it is a lookup of a release's or an artist's URL relations
/// alone (#696, #698).
fn url_rels(path: &str, query: &HashMap<String, String>) -> bool {
    (path.starts_with("/ws/2/release/") || path.starts_with("/ws/2/artist/"))
        && query.get("inc").map(String::as_str) == Some("url-rels")
}
