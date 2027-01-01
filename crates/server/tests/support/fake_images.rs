//! Fakes for where images are downloaded from: the Cover Art Archive,
//! serving the listings recorded in `tests/fixtures/cover-art-archive/`
//! (`record.sh` there records them), and a plain image host standing in
//! for Discogs' (`i.discogs.com`). Neither serves real cover art: every
//! image is a small JPEG made from its path, so each path has its own
//! bytes.
//!
//! The fake archive answers like the real one:
//!
//! - `/release/<mbid>` redirects (307) to
//!   `/download/mbid-<mbid>/index.json`, which is the recorded
//!   `release-<mbid>.json`, its `http://coverartarchive.org` URLs pointing
//!   at the fake; or a 404 with `not-found.html`.
//! - `/release/<mbid>/<file>` redirects to
//!   `/download/mbid-<mbid>/mbid-<mbid>-<file>`, the image.
//!
//! Both record every request, and can serve a path as something else
//! (`serve`): bytes that aren't an image, or a body of a given size.

use std::{
    collections::HashMap,
    io::Cursor,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Router,
    extract::State,
    http::{HeaderMap, StatusCode, Uri, header},
    response::{IntoResponse, Redirect, Response},
};
use discurator_server::images::cover_art_archive::{CoverArtArchive, Settings};
use image::{DynamicImage, ImageFormat, RgbImage};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;

/// One request a fake received.
#[derive(Debug, Clone)]
pub struct Request {
    pub path: String,
    pub user_agent: String,
    pub authorization: Option<String>,
}

#[derive(Default)]
struct Shared {
    requests: Vec<Request>,
    /// Bodies to serve instead, by path.
    overrides: HashMap<String, Vec<u8>>,
    /// How many more requests to answer 503.
    busy: usize,
}

/// A small JPEG, `width` × `height`, its colour and noise made from
/// `seed`, so different seeds give different bytes.
pub fn jpeg(seed: &str, width: u32, height: u32) -> Vec<u8> {
    let hash = Sha256::digest(seed.as_bytes());
    let image = RgbImage::from_fn(width, height, |x, y| {
        let i = ((x * 7 + y * 13) % 32) as usize;
        image::Rgb([
            hash[0] ^ hash[i],
            hash[1],
            hash[2].wrapping_add((x + y) as u8),
        ])
    });
    let mut out = Vec::new();
    DynamicImage::ImageRgb8(image)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Jpeg)
        .unwrap();
    out
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cover-art-archive")
}

async fn start(answer: fn(&str, &Shared, &str) -> Response) -> (String, Arc<Mutex<Shared>>) {
    let shared = Arc::new(Mutex::new(Shared::default()));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = (shared.clone(), url.clone(), answer);
    let app = Router::new().fallback(respond).with_state(state);
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, shared)
}

type FakeState = (
    Arc<Mutex<Shared>>,
    String,
    fn(&str, &Shared, &str) -> Response,
);

async fn respond(
    State((shared, url, answer)): State<FakeState>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let path = uri.path().to_owned();
    let mut shared = shared.lock().unwrap();
    let text = |name| {
        headers
            .get(name)
            .and_then(|value: &axum::http::HeaderValue| value.to_str().ok())
            .map(str::to_owned)
    };
    shared.requests.push(Request {
        path: path.clone(),
        user_agent: text(header::USER_AGENT).unwrap_or_default(),
        authorization: text(header::AUTHORIZATION),
    });
    if shared.busy > 0 {
        shared.busy -= 1;
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    if let Some(body) = shared.overrides.get(&path) {
        return body.clone().into_response();
    }
    answer(&path, &shared, &url)
}

fn image_response(bytes: Vec<u8>) -> Response {
    ([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response()
}

/// The fake Cover Art Archive.
#[derive(Clone)]
pub struct FakeCoverArtArchive {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

impl FakeCoverArtArchive {
    pub async fn start() -> Self {
        let (url, shared) = start(archive).await;
        Self { url, shared }
    }

    /// A client for it, with waits short enough for tests.
    pub fn client(&self) -> CoverArtArchive {
        CoverArtArchive::new(Settings {
            interval: Duration::from_millis(10),
            retry_delay: Duration::from_millis(10),
            ..Settings::new(&self.url, "Discurator/test ( https://example.invalid/ )")
        })
    }

    pub fn requests(&self) -> Vec<Request> {
        self.shared.lock().unwrap().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.shared.lock().unwrap().requests.clear();
    }

    /// Serve `body` at `path` (after the redirect: `/download/…`) instead.
    pub fn serve(&self, path: &str, body: Vec<u8>) {
        self.shared
            .lock()
            .unwrap()
            .overrides
            .insert(path.to_owned(), body);
    }

    /// The path an image's file of the release is served at, after the
    /// redirect: `file` as the listing names it (`34513403509.jpg`,
    /// `34513403509-1200.jpg`).
    pub fn file_path(mbid: &str, file: &str) -> String {
        format!("/download/mbid-{mbid}/mbid-{mbid}-{file}")
    }

    /// The bytes the fake serves for an image's file.
    pub fn file(mbid: &str, file: &str) -> Vec<u8> {
        jpeg(&Self::file_path(mbid, file), 48, 64)
    }

    /// Answer the next `count` requests 503.
    pub fn busy_for(&self, count: usize) {
        self.shared.lock().unwrap().busy = count;
    }
}

fn archive(path: &str, _shared: &Shared, url: &str) -> Response {
    if let Some(rest) = path.strip_prefix("/release/") {
        return match rest.split_once('/') {
            None => Redirect::temporary(&format!("/download/mbid-{rest}/index.json")),
            Some((mbid, file)) => Redirect::temporary(&FakeCoverArtArchive::file_path(mbid, file)),
        }
        .into_response();
    }
    let Some(rest) = path.strip_prefix("/download/mbid-") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (mbid, file) = rest.split_once('/').unwrap_or((rest, ""));
    if file == "index.json" {
        let listing = fixtures().join(format!("release-{mbid}.json"));
        return match std::fs::read_to_string(listing) {
            Ok(json) => (
                [(header::CONTENT_TYPE, "application/json")],
                json.replace("http://coverartarchive.org", url),
            )
                .into_response(),
            Err(_) => (
                StatusCode::NOT_FOUND,
                [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
                std::fs::read(fixtures().join("not-found.html")).unwrap(),
            )
                .into_response(),
        };
    }
    image_response(jpeg(path, 48, 64))
}

/// A plain image host: every path is a JPEG of its own.
#[derive(Clone)]
pub struct FakeImageHost {
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

impl FakeImageHost {
    pub async fn start() -> Self {
        let (url, shared) = start(|path, _, _| image_response(jpeg(path, 64, 64))).await;
        Self { url, shared }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.shared.lock().unwrap().requests.clone()
    }

    /// The bytes it serves at `path`.
    pub fn file(path: &str) -> Vec<u8> {
        jpeg(path, 64, 64)
    }

    /// Serve `body` at `path` instead.
    pub fn serve(&self, path: &str, body: Vec<u8>) {
        self.shared
            .lock()
            .unwrap()
            .overrides
            .insert(path.to_owned(), body);
    }
}
