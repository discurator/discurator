//! Helpers shared by the HTTP tests.

#![allow(dead_code)] // A few fakes' helpers no test uses at the moment.

pub mod agent;
pub mod clock;
pub mod fake_discogs;
pub mod fake_images;
pub mod fake_musicbrainz;
pub mod fake_oidc;
pub mod logs;
pub mod mcp;

use std::{collections::HashMap, sync::Arc, time::Duration};

use axum::{
    Router,
    body::{Body, BodyDataStream},
    http::{HeaderMap, Request, StatusCode, header},
};
use axum_extra::extract::cookie::Cookie;
use discurator_server::{
    AppState,
    auth::Auth,
    discogs,
    discogs::Discogs,
    images::apple_music::{self, AppleMusic},
    images::cover_art_archive,
    images::cover_art_archive::CoverArtArchive,
    musicbrainz,
    musicbrainz::MusicBrainz,
    router,
    secret_key::SecretKey,
};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use tower::ServiceExt;

/// Where the clients a test doesn't use point: the discard port, where
/// nothing listens, so a test can't reach the real service by forgetting
/// to set up a fake.
const NOWHERE: &str = "http://127.0.0.1:9";

/// How long a test's sessions last: longer than any test runs, however
/// slow the machine, so none is signed out partway (#312). A session's
/// lifetime is fixed when it is made; requests don't extend it.
pub const SESSION_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

/// How many of the heaviest tests (a server, the real Agent and its jobs:
/// `holdings.rs`, `scans.rs`, `bulk_jobs.rs`) run at once under `cargo test`.
/// sqlx's test pools share 20 connections between every test of the binary,
/// up to 5 each, and a test waiting for its turn holds the one its pool
/// opened. One semaphore for all three files, now that they are one binary
/// (#570), keeps them to the 2 at a time each file had alone. nextest runs
/// each test in a process of its own, where it costs nothing.
static TURNS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

/// Wait for one of the heaviest tests' turns ([`TURNS`]); hold the permit
/// until the test ends.
pub async fn turn() -> tokio::sync::SemaphorePermit<'static> {
    TURNS.acquire().await.expect("never closed")
}

/// A MusicBrainz client that reaches nothing. The clients have no
/// `Default`: each one has a rate limiter of its own, and the server keeps
/// to a service's limit by having only one (`docs/agents/rewrite/musicbrainz.md`), so
/// only tests may make more.
pub fn no_musicbrainz() -> MusicBrainz {
    // Pulls ask it about new Artists (#399), so it waits as little as the
    // fake does rather than a second a request.
    MusicBrainz::new(musicbrainz::Settings {
        interval: Duration::from_millis(1),
        retry_delay: Duration::from_millis(1),
        ..musicbrainz::Settings::new(NOWHERE, None)
    })
}

/// A Discogs client that reaches nothing (see [`no_musicbrainz`]).
pub fn no_discogs() -> Discogs {
    Discogs::new(discogs::Settings::new(NOWHERE, None))
}

/// A Cover Art Archive client that reaches nothing (see
/// [`no_musicbrainz`]).
pub fn no_cover_art_archive() -> CoverArtArchive {
    CoverArtArchive::new(cover_art_archive::Settings::new(NOWHERE, "Discurator/test"))
}

/// An Apple Music client that reaches nothing (see [`no_musicbrainz`]).
pub fn no_apple_music() -> AppleMusic {
    AppleMusic::new(apple_music::Settings::new(NOWHERE, "Discurator/test", "us"))
}

pub fn app(db: PgPool, auth: Auth) -> Router {
    router(AppState {
        db,
        auth: Arc::new(auth),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: no_musicbrainz(),
        discogs: no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: no_cover_art_archive(),
        apple_music: no_apple_music(),
        following: Default::default(),
    })
}

/// The app, asking `musicbrainz` (a fake's client) for MusicBrainz data.
pub fn app_with_musicbrainz(db: PgPool, musicbrainz: MusicBrainz) -> Router {
    router(AppState {
        db,
        auth: Arc::new(Auth::default()),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz,
        discogs: no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: no_cover_art_archive(),
        apple_music: no_apple_music(),
        following: Default::default(),
    })
}

/// The app, asking `discogs` (a fake's client) for Discogs data, sealing
/// Collections' Discogs tokens with `secret_key`.
pub fn app_with_discogs(db: PgPool, discogs: Discogs, secret_key: Option<SecretKey>) -> Router {
    router(state_with_discogs(db, discogs, secret_key))
}

/// [`app_with_discogs`]'s state, to publish on its bus or build the router
/// from.
pub fn state_with_discogs(db: PgPool, discogs: Discogs, secret_key: Option<SecretKey>) -> AppState {
    AppState {
        db,
        auth: Arc::new(Auth::default()),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: no_musicbrainz(),
        discogs,
        secret_key,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: no_cover_art_archive(),
        apple_music: no_apple_music(),
        following: Default::default(),
    }
}

/// A state with every default: no providers, no secret key, no data
/// directory. Change its fields, then build the router with
/// `router(state)`.
pub fn state(db: PgPool) -> AppState {
    AppState {
        db,
        auth: Arc::new(Auth::default()),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: no_musicbrainz(),
        discogs: no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: no_cover_art_archive(),
        apple_music: no_apple_music(),
        following: Default::default(),
    }
}

/// A response whose body is kept as it came.
pub struct RawResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: axum::body::Bytes,
}

impl RawResponse {
    /// The body as JSON.
    pub fn json(&self) -> Value {
        serde_json::from_slice(&self.body)
            .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&self.body)))
    }
}

/// One part of a `multipart/form-data` body.
pub enum Part<'a> {
    Text(&'a str, &'a str),
    /// The field's name, the file's name, its `Content-Type`, and its bytes.
    File(&'a str, &'a str, &'a str, &'a [u8]),
}

/// `parts` as a `multipart/form-data` body, and its `Content-Type`.
pub fn multipart(parts: &[Part]) -> (String, Vec<u8>) {
    let boundary = "discurator-test-boundary-7d0f2c";
    let mut body = Vec::new();
    for part in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match part {
            Part::Text(name, value) => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                        .as_bytes(),
                );
            }
            Part::File(name, file_name, content_type, bytes) => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{file_name}\"\r\n\
                         Content-Type: {content_type}\r\n\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(bytes);
                body.extend_from_slice(b"\r\n");
            }
        }
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

pub struct Response {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Value,
}

impl Response {
    pub fn location(&self) -> &str {
        self.headers[header::LOCATION].to_str().unwrap()
    }

    /// The `Set-Cookie` for `name`, parsed.
    pub fn set_cookie(&self, name: &str) -> Option<Cookie<'static>> {
        self.headers
            .get_all(header::SET_COOKIE)
            .iter()
            .map(|value| Cookie::parse(value.to_str().unwrap().to_owned()).unwrap())
            .find(|cookie| cookie.name() == name)
    }
}

/// Sends requests to the app and keeps the cookies it sets, like a browser
/// (but without paths or expiry beyond deletion).
pub struct Browser {
    /// The app it asks, to make another browser asking it.
    pub app: Router,
    pub cookies: HashMap<String, String>,
    /// Set by a test of `DISCURATOR_ALLOW_PLAIN_HTTP`. Without it, a cookie
    /// that isn't `Secure` fails the test, whichever route sent it.
    pub allows_plain_http: bool,
}

impl Browser {
    pub fn new(app: Router) -> Self {
        Self {
            app,
            cookies: HashMap::new(),
            allows_plain_http: false,
        }
    }

    pub async fn get(&mut self, uri: &str) -> Response {
        self.send(Request::get(uri), Body::empty()).await
    }

    pub async fn post(&mut self, uri: &str, json: Option<Value>) -> Response {
        match json {
            Some(json) => {
                let request = Request::post(uri).header(header::CONTENT_TYPE, "application/json");
                self.send(request, Body::from(json.to_string())).await
            }
            None => self.send(Request::post(uri), Body::empty()).await,
        }
    }

    pub async fn patch(&mut self, uri: &str, json: Value) -> Response {
        let request = Request::patch(uri).header(header::CONTENT_TYPE, "application/json");
        self.send(request, Body::from(json.to_string())).await
    }

    pub async fn put(&mut self, uri: &str, json: Value) -> Response {
        let request = Request::put(uri).header(header::CONTENT_TYPE, "application/json");
        self.send(request, Body::from(json.to_string())).await
    }

    pub async fn delete(&mut self, uri: &str) -> Response {
        self.send(Request::delete(uri), Body::empty()).await
    }

    /// `GET uri` with `Authorization: Bearer <token>`, as an Agent or a
    /// script sends it.
    pub async fn get_with_token(&mut self, uri: &str, token: &str) -> Response {
        let request = Request::get(uri).header(header::AUTHORIZATION, format!("Bearer {token}"));
        self.send(request, Body::empty()).await
    }

    /// `POST uri` with a `multipart/form-data` body of `parts`.
    pub async fn upload(&mut self, uri: &str, parts: &[Part<'_>]) -> Response {
        let (content_type, body) = multipart(parts);
        let request = Request::post(uri).header(header::CONTENT_TYPE, content_type);
        self.send(request, Body::from(body)).await
    }

    /// Every cookie is `Secure`, unless the test allows plain HTTP.
    fn check_cookies(&self, headers: &HeaderMap) {
        for cookie in headers.get_all(header::SET_COOKIE) {
            let cookie = cookie.to_str().unwrap();
            assert!(
                self.allows_plain_http || cookie.split("; ").any(|part| part == "Secure"),
                "a cookie without Secure: {cookie}"
            );
        }
    }

    /// `GET uri`, with these headers, keeping the body as it came.
    pub async fn get_raw(&mut self, uri: &str, headers: &[(&str, &str)]) -> RawResponse {
        let mut request = Request::get(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        self.send_raw(request, Body::empty()).await
    }

    /// [`send`](Self::send), keeping the body as it came.
    pub async fn send_raw(
        &mut self,
        mut request: axum::http::request::Builder,
        body: Body,
    ) -> RawResponse {
        if !self.cookies.is_empty() {
            let cookies: Vec<_> = self
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header(header::COOKIE, cookies.join("; "));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        self.check_cookies(&headers);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        RawResponse {
            status,
            headers,
            body,
        }
    }

    pub async fn send(
        &mut self,
        mut request: axum::http::request::Builder,
        body: Body,
    ) -> Response {
        if !self.cookies.is_empty() {
            let cookies: Vec<_> = self
                .cookies
                .iter()
                .map(|(name, value)| format!("{name}={value}"))
                .collect();
            request = request.header(header::COOKIE, cookies.join("; "));
        }
        let response = self
            .app
            .clone()
            .oneshot(request.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let headers = response.headers().clone();
        self.check_cookies(&headers);
        for value in headers.get_all(header::SET_COOKIE) {
            let cookie = Cookie::parse(value.to_str().unwrap().to_owned()).unwrap();
            let deleted = cookie.max_age().is_some_and(|age| age.is_zero());
            if deleted {
                self.cookies.remove(cookie.name());
            } else {
                self.cookies
                    .insert(cookie.name().to_owned(), cookie.value().to_owned());
            }
        }
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| panic!("not JSON: {}", String::from_utf8_lossy(&bytes)))
        };
        Response {
            status,
            headers,
            body,
        }
    }
}

/// One server-sent event as a client sees it.
#[derive(Debug)]
pub struct Received {
    pub id: Option<String>,
    pub data: Option<Value>,
}

/// An open event stream (`GET /api/events`), read event by event.
pub struct EventStream {
    pub body: BodyDataStream,
    buffer: String,
}

impl EventStream {
    pub async fn open(app: &Router, cookie: &str, last_event_id: Option<&str>) -> Self {
        Self::open_with(app, ("cookie", cookie), last_event_id).await
    }

    /// [`open`](Self::open), signed in by `header`, its name and value.
    pub async fn open_with(
        app: &Router,
        header: (&str, &str),
        last_event_id: Option<&str>,
    ) -> Self {
        let mut request = Request::get("/api/events").header(header.0, header.1);
        if let Some(id) = last_event_id {
            request = request.header("last-event-id", id);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/event-stream"
        );
        Self {
            body: response.into_body().into_data_stream(),
            buffer: String::new(),
        }
    }

    /// The next event, skipping keep-alive comments.
    pub async fn next(&mut self) -> Received {
        loop {
            if let Some(end) = self.buffer.find("\n\n") {
                let block: String = self.buffer.drain(..end + 2).collect();
                let mut received = Received {
                    id: None,
                    data: None,
                };
                for line in block.lines() {
                    if let Some(id) = line.strip_prefix("id: ") {
                        received.id = Some(id.to_owned());
                    } else if let Some(data) = line.strip_prefix("data: ") {
                        received.data = Some(serde_json::from_str(data).unwrap());
                    }
                }
                if received.id.is_some() || received.data.is_some() {
                    return received;
                }
                continue;
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), self.body.next())
                .await
                .expect("no event within 5 seconds")
                .expect("the stream ended")
                .unwrap();
            self.buffer.push_str(std::str::from_utf8(&chunk).unwrap());
        }
    }

    /// The next event, which must have data; returns its id and data.
    pub async fn next_event(&mut self) -> (String, Value) {
        let received = self.next().await;
        (
            received.id.expect("every event has an id"),
            received.data.expect("an event with data"),
        )
    }

    /// Wait until the server ends the stream, whatever it sends before.
    pub async fn ended(&mut self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while self.body.next().await.is_some() {}
        })
        .await
        .expect("the stream ends within 5 seconds");
    }

    /// Whether nothing more arrives within a short wait.
    pub async fn is_quiet(&mut self) -> bool {
        self.buffer.is_empty()
            && tokio::time::timeout(Duration::from_millis(100), self.body.next())
                .await
                .is_err()
    }
}

/// The newest Change set's id that `browser`'s User may see, or 0 (#540).
pub async fn newest_change_set(browser: &mut Browser) -> i64 {
    let feed = browser.get("/api/change-sets?limit=1").await;
    assert_eq!(feed.status, StatusCode::OK, "{:?}", feed.body);
    feed.body["change_sets"][0]["id"].as_i64().unwrap_or(0)
}

/// The Change sets after `since` that `browser`'s User may see, newest
/// first.
pub async fn change_sets_since(browser: &mut Browser, since: i64) -> Vec<Value> {
    let feed = browser.get("/api/change-sets?limit=200").await;
    assert_eq!(feed.status, StatusCode::OK, "{:?}", feed.body);
    feed.body["change_sets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|set| set["id"].as_i64().unwrap() > since)
        .cloned()
        .collect()
}

/// Gives the User `name` a username, and the password that comes with one.
/// Nobody signs in with it: the hash is no hash.
pub async fn give_username(db: &PgPool, name: &str, username: &str) {
    let given = sqlx::query(
        "UPDATE users SET username = $2, password_hash = 'none', password_set_at = now()
         WHERE name = $1",
    )
    .bind(name)
    .bind(username)
    .execute(db)
    .await
    .unwrap();
    assert_eq!(given.rows_affected(), 1);
}
