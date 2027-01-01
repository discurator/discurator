//! A fake Discogs API serving the responses recorded in
//! `tests/fixtures/discogs/` (`record.sh` there records them), so the tests
//! never reach the real one.
//!
//! It answers like Discogs for what was recorded:
//!
//! - `/releases/<id>`: `release-<id>.json`, or a 404 with
//!   `release-not-found.json`; `/masters/<id>` likewise, `master-<id>.json`.
//! - `/database/search?barcode=<b>` (or `catno=<c>`):
//!   `search-barcode-<b>.json` (`search-catno-<c>.json`); anything else
//!   matches nothing.
//! - `/oauth/identity`: the token's account, or a 401 with
//!   `identity-refused.json` for a token it doesn't know. [`TOKEN`] is
//!   `example-user`'s (`identity.json`), [`OTHER_TOKEN`] `other-user`'s.
//! - `/users/<username>/collection/folders` and `…/fields`, for the token's
//!   own account only (403 otherwise): `example-user`'s are
//!   `collection-folders.json` and `collection-fields.json`, recorded;
//!   `other-user` has only "All" and "Uncategorized", and Discogs' default
//!   fields (`collection-fields-default.json`).
//! - `/users/<username>/collection/folders/0/releases?per_page=&page=`, for
//!   the token's own account only: the items [`FakeDiscogs::set_collection`]
//!   gave it, paged as Discogs pages them (none until then).
//!
//! - Collection writes, for the token's own account, on the items above:
//!   `GET /users/<u>/collection/releases/<release>` (the items of a
//!   release), `POST …/collection/folders/<f>/releases/<release>` (adds an
//!   item, answering its new `instance_id`), `POST …/instances/<i>` with
//!   `{"folder_id"}` (moves it), `POST …/instances/<i>/fields/<field>` with
//!   `value` (sets it; a dropdown's must be one of its options) and
//!   `DELETE …/instances/<i>`. An item is addressed in the folder it is in,
//!   as Discogs addresses it: another folder is a 404.
//!
//! OAuth (#86), for the app [`CONSUMER_KEY`] with the PLAINTEXT signature:
//! `/oauth/request_token` answers [`REQUEST_TOKEN`] (and keeps the callback,
//! [`FakeDiscogs::oauth_callback`]); `/oauth/access_token` answers
//! [`ACCESS_TOKEN`], `example-user`'s, for that request token and
//! [`VERIFIER`], and a 401 otherwise. A request signed with an access token
//! and its secret counts as that token's. `/oauth/authorize?oauth_token=…`
//! stands in for Discogs' page: it sends the browser straight back to the
//! callback with the verifier, as if the User had said yes, for a dev
//! server pointed at the fake.
//!
//! A request without `Authorization: Discogs token=…` or a signed OAuth
//! header is a 401. It records
//! every request, can be made to answer 429 for a number of requests, sends
//! `X-Discogs-Ratelimit-Remaining` (59 unless told otherwise), can serve
//! another document for a path, and can hold the requests for a path until
//! told to answer them ([`FakeDiscogs::pause`]).

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use discurator_server::discogs::{Discogs, Settings, Token};
use serde_json::{Value, json};
use tokio::{
    net::TcpListener,
    sync::{Notify, Semaphore},
};

/// One request the fake received.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub user_agent: String,
    /// The token it carried, from `Authorization: Discogs token=…`, or the
    /// OAuth access token it was signed with.
    pub token: Option<String>,
    /// Whether it was signed with OAuth rather than a personal token.
    pub oauth: bool,
    /// Its JSON body, if it had one.
    pub body: Option<Value>,
    /// When it arrived, on tokio's clock, so that a test on a paused clock
    /// reads it in the same time as its own.
    pub at: tokio::time::Instant,
}

struct Shared {
    requests: Vec<Request>,
    /// How many more requests to answer 429.
    limited: usize,
    /// What `X-Discogs-Ratelimit-Remaining` says.
    remaining: u32,
    /// Documents to serve instead of the fixtures, by path.
    overrides: HashMap<String, Value>,
    /// The accounts tokens belong to: id and username, by token.
    accounts: HashMap<String, (i64, String)>,
    /// Paths whose requests wait to be answered.
    paused: HashMap<String, Arc<Gate>>,
    /// Each account's collection items, by username, oldest first.
    collections: HashMap<String, Vec<Value>>,
    /// How many more writes (anything but a `GET`) to answer with a status.
    failing_writes: Option<(usize, StatusCode)>,
    /// The instance id the next item added gets.
    next_instance: i64,
    /// The callback the last request token was asked with.
    oauth_callback: Option<String>,
}

/// Where the requests for a paused path wait.
struct Gate {
    /// Told when one arrives.
    reached: Notify,
    /// Closed to let them through.
    open: Semaphore,
}

/// The requests for a path, held until [`Pause::resume`] (or the pause is
/// dropped).
pub struct Pause {
    gate: Arc<Gate>,
}

impl Pause {
    /// Wait until a request for the path has arrived and is held.
    pub async fn reached(&self) {
        tokio::time::timeout(Duration::from_secs(10), self.gate.reached.notified())
            .await
            .expect("no request reached the paused path");
    }

    /// Answer the held requests, and those that come after.
    pub fn resume(self) {}
}

impl Drop for Pause {
    fn drop(&mut self) {
        self.gate.open.close();
    }
}

#[derive(Clone)]
pub struct FakeDiscogs {
    /// The API's root, as the client's `base_url`.
    pub url: String,
    shared: Arc<Mutex<Shared>>,
}

pub const CONTACT: &str = "https://example.invalid/";

/// The token the tests ask with.
pub const TOKEN: &str = "test-token";

pub fn token() -> Token {
    Token::new(TOKEN).unwrap()
}

/// [`TOKEN`]'s account, as `identity.json` has it.
pub const USERNAME: &str = "example-user";
pub const USER_ID: i64 = 1000001;

/// The OAuth app the tests' server has.
pub const CONSUMER_KEY: &str = "test-consumer-key";
pub const CONSUMER_SECRET: &str = "test-consumer-secret";
/// The request token `/oauth/request_token` answers, and its secret.
pub const REQUEST_TOKEN: &str = "test-request-token";
pub const REQUEST_SECRET: &str = "test-request-secret";
/// The verifier Discogs sends the callback for [`REQUEST_TOKEN`].
pub const VERIFIER: &str = "test-verifier";
/// The access token `/oauth/access_token` answers, `example-user`'s.
pub const ACCESS_TOKEN: &str = "test-access-token";
pub const ACCESS_SECRET: &str = "test-access-secret";

/// The tests' Discogs app.
pub fn consumer() -> discurator_server::discogs::Consumer {
    discurator_server::discogs::Consumer {
        key: CONSUMER_KEY.to_owned(),
        secret: discurator_server::config::Secret::new(CONSUMER_SECRET),
    }
}

/// Another account's token.
pub const OTHER_TOKEN: &str = "other-token";
pub const OTHER_USERNAME: &str = "other-user";
pub const OTHER_USER_ID: i64 = 1000002;

impl FakeDiscogs {
    pub async fn start() -> Self {
        Self::start_on(0).await
    }

    /// [`start`](Self::start) on `port` (0 for any).
    pub async fn start_on(port: u16) -> Self {
        let shared = Arc::new(Mutex::new(Shared {
            requests: Vec::new(),
            limited: 0,
            remaining: 59,
            overrides: HashMap::new(),
            accounts: HashMap::from([
                (TOKEN.to_owned(), (USER_ID, USERNAME.to_owned())),
                (
                    OTHER_TOKEN.to_owned(),
                    (OTHER_USER_ID, OTHER_USERNAME.to_owned()),
                ),
                (ACCESS_TOKEN.to_owned(), (USER_ID, USERNAME.to_owned())),
            ]),
            paused: HashMap::new(),
            collections: HashMap::new(),
            failing_writes: None,
            next_instance: 800_000_001,
            oauth_callback: None,
        }));
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = Router::new().fallback(answer).with_state(shared.clone());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            url: format!("http://{address}"),
            shared,
        }
    }

    /// A client for it, with waits short enough for tests: requests 20 ms
    /// apart, a one-second "minute".
    pub fn client(&self) -> Discogs {
        Discogs::new(self.settings())
    }

    /// The settings [`client`](Self::client) uses, to change some first.
    pub fn settings(&self) -> Settings {
        Settings {
            interval: Duration::from_millis(20),
            window: Duration::from_secs(1),
            retry_delay: Duration::from_millis(20),
            ..Settings::new(&self.url, Some(CONTACT))
        }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.shared.lock().unwrap().requests.clone()
    }

    /// The settings with the tests' Discogs app, and its authorize page on
    /// the fake (which nothing serves: a test goes to the callback itself).
    pub fn settings_with_app(&self) -> Settings {
        Settings {
            consumer: Some(consumer()),
            authorize_url: format!("{}/oauth/authorize", self.url),
            ..self.settings()
        }
    }

    /// The callback the last request token was asked with.
    pub fn oauth_callback(&self) -> Option<String> {
        self.shared.lock().unwrap().oauth_callback.clone()
    }

    /// Answer the next `count` requests 429, as Discogs does past its
    /// limit.
    pub fn limited_for(&self, count: usize) {
        self.shared.lock().unwrap().limited = count;
    }

    /// Say this many requests remain this minute.
    pub fn remaining(&self, remaining: u32) {
        self.shared.lock().unwrap().remaining = remaining;
    }

    /// Refuse `token` from now on, as Discogs does one its owner revoked.
    pub fn revoke(&self, token: &str) {
        self.shared.lock().unwrap().accounts.remove(token);
    }

    /// Accept `token` as the account `id`, `username`, which has only "All"
    /// and "Uncategorized", and Discogs' default fields.
    pub fn add_account(&self, token: &str, id: i64, username: &str) {
        self.shared
            .lock()
            .unwrap()
            .accounts
            .insert(token.to_owned(), (id, username.to_owned()));
    }

    /// Forget the requests received so far.
    pub fn clear_requests(&self) {
        self.shared.lock().unwrap().requests.clear();
    }

    /// The requests made with `token`.
    pub fn requests_with(&self, token: &str) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|request| request.token.as_deref() == Some(token))
            .collect()
    }

    /// Hold the requests for `path` (such as `/oauth/identity`) until the
    /// pause is resumed, as a slow Discogs would.
    pub fn pause(&self, path: &str) -> Pause {
        let gate = Arc::new(Gate {
            reached: Notify::new(),
            open: Semaphore::new(0),
        });
        self.shared
            .lock()
            .unwrap()
            .paused
            .insert(path.to_owned(), gate.clone());
        Pause { gate }
    }

    /// Give `username`'s collection these items (each as Discogs lists
    /// one: `id`, `instance_id`, `folder_id`, `basic_information`,
    /// `notes`, …), oldest first.
    pub fn set_collection(&self, username: &str, items: Vec<Value>) {
        self.shared
            .lock()
            .unwrap()
            .collections
            .insert(username.to_owned(), items);
    }

    /// `username`'s collection items now, oldest first.
    pub fn collection(&self, username: &str) -> Vec<Value> {
        self.shared
            .lock()
            .unwrap()
            .collections
            .get(username)
            .cloned()
            .unwrap_or_default()
    }

    /// Answer the next `count` writes (anything but a `GET`) with `status`,
    /// doing nothing.
    pub fn fail_writes(&self, count: usize, status: StatusCode) {
        self.shared.lock().unwrap().failing_writes = Some((count, status));
    }

    /// The writes received (anything but a `GET`).
    pub fn writes(&self) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|request| request.method != "GET")
            .collect()
    }

    /// Serve `document` for `path` (such as `/releases/<id>`) instead.
    pub fn serve(&self, path: &str, document: Value) {
        self.shared
            .lock()
            .unwrap()
            .overrides
            .insert(path.to_owned(), document);
    }

    /// Serve `document` for an artist search (`type=artist`) for `name`
    /// (#698).
    pub fn serve_artist_search(&self, name: &str, document: Value) {
        self.serve(&format!("/database/search?artist={name}"), document);
    }

    /// Serve `document` for a release search by `field` (`barcode`, `catno`
    /// or `q`) of `value`, instead of the recorded ones (#697).
    pub fn serve_search(&self, field: &str, value: &str, document: Value) {
        self.serve(&format!("/database/search?{field}={value}"), document);
    }
}

pub fn fixture(name: &str) -> Value {
    let path = fixtures().join(name);
    let bytes = std::fs::read(&path).unwrap_or_else(|_| panic!("no fixture {}", path.display()));
    serde_json::from_slice(&bytes).unwrap()
}

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/discogs")
}

async fn answer(
    State(shared): State<Arc<Mutex<Shared>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Response {
    let body: Option<Value> = serde_json::from_slice(&body).ok();
    let path = uri.path().to_owned();
    if path == "/oauth/authorize" {
        let callback = shared.lock().unwrap().oauth_callback.clone();
        let token = query.get("oauth_token").cloned().unwrap_or_default();
        return match callback {
            Some(callback) => (
                StatusCode::FOUND,
                [(
                    header::LOCATION,
                    format!("{callback}?oauth_token={token}&oauth_verifier={VERIFIER}"),
                )],
            )
                .into_response(),
            None => (StatusCode::NOT_FOUND, "No request token was asked for.").into_response(),
        };
    }
    let authorization = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let oauth = authorization.strip_prefix("OAuth ").map(oauth_params);
    if let Some(params) = &oauth
        && let Some(response) = oauth_leg(&shared, &path, params)
    {
        return response;
    }
    let token = match &oauth {
        // Signed with an access token and its secret.
        Some(params) => params
            .get("oauth_token")
            .filter(|token| {
                params.get("oauth_consumer_key").map(String::as_str) == Some(CONSUMER_KEY)
                    && *token == ACCESS_TOKEN
                    && params.get("oauth_signature").map(String::as_str)
                        == Some(&format!("{CONSUMER_SECRET}&{ACCESS_SECRET}") as &str)
            })
            .cloned(),
        None => authorization
            .strip_prefix("Discogs token=")
            .map(str::to_owned),
    };
    let (document, remaining, account, gate, collections) = {
        let mut shared = shared.lock().unwrap();
        shared.requests.push(Request {
            method: method.to_string(),
            path: path.clone(),
            query: query.clone(),
            user_agent: headers
                .get(header::USER_AGENT)
                .map(|value| value.to_str().unwrap().to_owned())
                .unwrap_or_default(),
            token: token.clone(),
            oauth: oauth.is_some(),
            body: body.clone(),
            at: tokio::time::Instant::now(),
        });
        if method != Method::GET
            && let Some((count, status)) = shared.failing_writes
            && count > 0
        {
            shared.failing_writes = Some((count - 1, status));
            return with_remaining(
                (status, Json(json!({"message": "Something went wrong."}))),
                shared.remaining,
            );
        }
        let remaining = shared.remaining;
        if shared.limited > 0 {
            shared.limited -= 1;
            return with_remaining(
                (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(fixture("rate-limited.json")),
                ),
                0,
            );
        }
        let account = token
            .as_ref()
            .and_then(|token| shared.accounts.get(token).cloned());
        let gate = shared.paused.get(&path).cloned();
        (
            shared.overrides.get(&path).cloned(),
            remaining,
            account,
            gate,
            shared.collections.clone(),
        )
    };
    if let Some(gate) = gate {
        gate.reached.notify_one();
        // Closed when resumed.
        let _ = gate.open.acquire().await;
    }
    if token.is_none() {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"message": "You must authenticate to access this resource."})),
        )
            .into_response();
    }
    if let Some(document) = document {
        return with_remaining(Json(document), remaining);
    }
    let file = |name: String| {
        let path = fixtures().join(&name);
        path.is_file().then(|| fixture(&name))
    };
    let document = path
        .strip_prefix("/releases/")
        .map(|id| format!("release-{id}.json"))
        .or_else(|| {
            path.strip_prefix("/masters/")
                .map(|id| format!("master-{id}.json"))
        });
    if let Some(name) = document {
        return match file(name) {
            Some(document) => with_remaining(Json(document), remaining),
            None => with_remaining(
                (
                    StatusCode::NOT_FOUND,
                    Json(fixture("release-not-found.json")),
                ),
                remaining,
            ),
        };
    }
    if path == "/oauth/identity" {
        return match account {
            Some((USER_ID, _)) => with_remaining(Json(fixture("identity.json")), remaining),
            Some((id, username)) => with_remaining(
                Json(json!({
                    "id": id,
                    "username": username,
                    "resource_url": format!("https://api.discogs.com/users/{username}"),
                    "consumer_name": "Example App",
                })),
                remaining,
            ),
            None => (
                StatusCode::UNAUTHORIZED,
                Json(fixture("identity-refused.json")),
            )
                .into_response(),
        };
    }
    if let Some(rest) = path.strip_prefix("/users/") {
        let (username, what) = rest.split_once('/').unwrap_or((rest, ""));
        if account.as_ref().map(|(_, own)| own.as_str()) != Some(username) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({"message": "You don't have permission to access this resource."})),
            )
                .into_response();
        }
        if method != Method::GET || what.starts_with("collection/releases/") {
            return write(
                &shared,
                &method,
                username,
                what,
                &query,
                body.as_ref(),
                remaining,
            );
        }
        let document = match (username, what) {
            (USERNAME, "collection/folders") => fixture("collection-folders.json"),
            (USERNAME, "collection/fields") => fixture("collection-fields.json"),
            (_, "collection/folders") => json!({"folders": [
                {"id": 0, "name": "All", "count": 2},
                {"id": 1, "name": "Uncategorized", "count": 2},
            ]}),
            (_, "collection/fields") => fixture("collection-fields-default.json"),
            (_, "collection/folders/0/releases") => {
                let items = collections.get(username).cloned().unwrap_or_default();
                let number = |name: &str, default: usize| {
                    query
                        .get(name)
                        .map_or(default, |value| value.parse().unwrap())
                };
                assert_eq!(query.get("sort").map(String::as_str), Some("added"));
                let per_page = number("per_page", 50).clamp(1, 100);
                let page = number("page", 1).max(1);
                let pages = items.len().div_ceil(per_page);
                let releases: Vec<Value> = items
                    .iter()
                    .skip((page - 1) * per_page)
                    .take(per_page)
                    .cloned()
                    .collect();
                json!({
                    "pagination": {
                        "page": page,
                        "pages": pages,
                        "per_page": per_page,
                        "items": items.len(),
                        "urls": {},
                    },
                    "releases": releases,
                })
            }
            _ => json!({"message": "The requested resource was not found."}),
        };
        return with_remaining(Json(document), remaining);
    }
    if path == "/database/search" {
        if query.get("type").map(String::as_str) == Some("artist") {
            let served = query.get("q").and_then(|q| {
                let shared = shared.lock().unwrap();
                shared
                    .overrides
                    .get(&format!("/database/search?artist={q}"))
                    .cloned()
            });
            let document = served.unwrap_or_else(|| {
                json!({
                    "pagination": {"page": 1, "pages": 0, "per_page": 5, "items": 0, "urls": {}},
                    "results": [],
                })
            });
            return with_remaining(Json(document), remaining);
        }
        assert_eq!(query.get("type").map(String::as_str), Some("release"));
        let served = {
            let shared = shared.lock().unwrap();
            ["barcode", "catno", "q"].iter().find_map(|field| {
                let value = query.get(*field)?;
                shared
                    .overrides
                    .get(&format!("/database/search?{field}={value}"))
                    .cloned()
            })
        };
        if let Some(document) = served {
            return with_remaining(Json(document), remaining);
        }
        let recorded = ["barcode", "catno"].iter().find_map(|field| {
            let value = query.get(*field)?;
            file(format!("search-{field}-{value}.json"))
        });
        let document = recorded.unwrap_or_else(|| {
            json!({
                "pagination": {"page": 1, "pages": 0, "per_page": 25, "items": 0, "urls": {}},
                "results": [],
            })
        });
        return with_remaining(Json(document), remaining);
    }
    with_remaining(
        (
            StatusCode::NOT_FOUND,
            Json(json!({"message": "The requested resource was not found."})),
        ),
        remaining,
    )
}

/// The fields `username`'s account has, as served.
fn fields_of(shared: &Shared, username: &str) -> Value {
    let path = format!("/users/{username}/collection/fields");
    shared.overrides.get(&path).cloned().unwrap_or_else(|| {
        fixture(if username == USERNAME {
            "collection-fields.json"
        } else {
            "collection-fields-default.json"
        })
    })
}

/// A collection request of `username`'s, `what` being the path after the
/// username.
fn write(
    shared: &Arc<Mutex<Shared>>,
    method: &Method,
    username: &str,
    what: &str,
    query: &HashMap<String, String>,
    body: Option<&Value>,
    remaining: u32,
) -> Response {
    let mut guard = shared.lock().unwrap();
    let shared: &mut Shared = &mut guard;
    let not_found = || {
        with_remaining(
            (
                StatusCode::NOT_FOUND,
                Json(json!({"message": "The requested resource was not found."})),
            ),
            remaining,
        )
    };
    let parts: Vec<&str> = what.split('/').collect();
    let number = |part: &str| part.parse::<i64>().ok();
    let fields = fields_of(shared, username);
    let next_instance = shared.next_instance;
    let items = shared.collections.entry(username.to_owned()).or_default();
    let position = |items: &Vec<Value>, folder: i64, release: i64, instance: i64| {
        items.iter().position(|item| {
            item["instance_id"].as_i64() == Some(instance)
                && item["id"].as_i64() == Some(release)
                && item["folder_id"].as_i64() == Some(folder)
        })
    };
    match (method.as_str(), parts.as_slice()) {
        ("GET", ["collection", "releases", release]) => {
            let Some(release) = number(release) else {
                return not_found();
            };
            let releases: Vec<Value> = items
                .iter()
                .filter(|item| item["id"].as_i64() == Some(release))
                .cloned()
                .collect();
            with_remaining(
                Json(json!({
                    "pagination": {"page": 1, "pages": 1, "per_page": 100,
                                   "items": releases.len(), "urls": {}},
                    "releases": releases,
                })),
                remaining,
            )
        }
        ("POST", ["collection", "folders", folder, "releases", release]) => {
            let (Some(folder), Some(release)) = (number(folder), number(release)) else {
                return not_found();
            };
            if folder == 0 {
                return with_remaining(
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        Json(json!({"message": "Cannot add to the All folder."})),
                    ),
                    remaining,
                );
            }
            let instance = next_instance;
            items.push(json!({
                "id": release,
                "instance_id": instance,
                "folder_id": folder,
                "rating": 0,
                "date_added": chrono::Utc::now().to_rfc3339(),
                "basic_information": {"id": release},
                "notes": [],
            }));
            shared.next_instance += 1;
            with_remaining(
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "instance_id": instance,
                        "resource_url": format!(
                            "https://api.discogs.com/users/{username}/collection/folders/\
                             {folder}/release/{release}/instance/{instance}"
                        ),
                    })),
                ),
                remaining,
            )
        }
        (
            method,
            [
                "collection",
                "folders",
                folder,
                "releases",
                release,
                "instances",
                instance,
                rest @ ..,
            ],
        ) => {
            let (Some(folder), Some(release), Some(instance)) =
                (number(folder), number(release), number(instance))
            else {
                return not_found();
            };
            let Some(at) = position(items, folder, release, instance) else {
                return not_found();
            };
            match (method, rest) {
                ("DELETE", []) => {
                    items.remove(at);
                }
                ("POST", []) => {
                    if let Some(to) = body.and_then(|body| body["folder_id"].as_i64()) {
                        items[at]["folder_id"] = json!(to);
                    }
                }
                ("POST", ["fields", field]) => {
                    let Some(field) = number(field) else {
                        return not_found();
                    };
                    let value = query
                        .get("value")
                        .cloned()
                        .or_else(|| body.and_then(|body| body["value"].as_str().map(str::to_owned)))
                        .unwrap_or_default();
                    let Some(definition) = fields["fields"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|definition| definition["id"].as_i64() == Some(field))
                    else {
                        return not_found();
                    };
                    if let Some(options) = definition["options"].as_array()
                        && !value.is_empty()
                        && !options.iter().any(|option| option.as_str() == Some(&value))
                    {
                        return with_remaining(
                            (
                                StatusCode::UNPROCESSABLE_ENTITY,
                                Json(json!({"message": "Invalid value for this field."})),
                            ),
                            remaining,
                        );
                    }
                    let notes = items[at]["notes"].as_array_mut().unwrap();
                    notes.retain(|note| note["field_id"].as_i64() != Some(field));
                    if !value.is_empty() {
                        notes.push(json!({"field_id": field, "value": value}));
                    }
                }
                _ => return not_found(),
            }
            with_remaining(StatusCode::NO_CONTENT, remaining)
        }
        _ => not_found(),
    }
}

fn with_remaining(response: impl IntoResponse, remaining: u32) -> Response {
    let mut response = response.into_response();
    let headers = response.headers_mut();
    headers.insert("x-discogs-ratelimit", "60".parse().unwrap());
    headers.insert(
        "x-discogs-ratelimit-remaining",
        remaining.to_string().parse().unwrap(),
    );
    headers.insert(
        "x-discogs-ratelimit-used",
        (60u32.saturating_sub(remaining))
            .to_string()
            .parse()
            .unwrap(),
    );
    response
}

/// An OAuth header's parameters, percent-decoded.
fn oauth_params(header: &str) -> HashMap<String, String> {
    header
        .split(',')
        .filter_map(|part| {
            let (name, value) = part.trim().split_once('=')?;
            let value = value.trim_matches('"');
            let decoded = url::form_urlencoded::parse(format!("v={value}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())?;
            Some((name.to_owned(), decoded))
        })
        .collect()
}

/// OAuth's token requests, answered form-encoded as Discogs answers them;
/// `None` for any other path.
fn oauth_leg(
    shared: &Arc<Mutex<Shared>>,
    path: &str,
    params: &HashMap<String, String>,
) -> Option<Response> {
    let param = |name: &str| params.get(name).map(String::as_str);
    let form = |body: &str| {
        (
            [(header::CONTENT_TYPE, "application/x-www-form-urlencoded")],
            body.to_owned(),
        )
            .into_response()
    };
    let refused = || (StatusCode::UNAUTHORIZED, "Invalid consumer.").into_response();
    if param("oauth_consumer_key") != Some(CONSUMER_KEY)
        || param("oauth_signature_method") != Some("PLAINTEXT")
    {
        return matches!(path, "/oauth/request_token" | "/oauth/access_token").then(refused);
    }
    match path {
        "/oauth/request_token" => {
            if param("oauth_signature") != Some(&format!("{CONSUMER_SECRET}&") as &str) {
                return Some(refused());
            }
            shared.lock().unwrap().oauth_callback = param("oauth_callback").map(str::to_owned);
            Some(form(&format!(
                "oauth_token={REQUEST_TOKEN}&oauth_token_secret={REQUEST_SECRET}&oauth_callback_confirmed=true"
            )))
        }
        "/oauth/access_token" => {
            let signed = param("oauth_signature")
                == Some(&format!("{CONSUMER_SECRET}&{REQUEST_SECRET}") as &str);
            if !signed
                || param("oauth_token") != Some(REQUEST_TOKEN)
                || param("oauth_verifier") != Some(VERIFIER)
            {
                return Some((StatusCode::UNAUTHORIZED, "Invalid verifier.").into_response());
            }
            Some(form(&format!(
                "oauth_token={ACCESS_TOKEN}&oauth_token_secret={ACCESS_SECRET}"
            )))
        }
        _ => None,
    }
}
