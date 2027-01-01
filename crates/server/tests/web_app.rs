//! Serving the built web app next to the API (`DISCURATOR_WEB_ROOT`), against
//! a stand-in build in `fixtures/web/`.

use crate::support;

use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::Body,
    http::{
        HeaderMap, Method, Request, StatusCode,
        header::{
            ACCEPT_ENCODING, CACHE_CONTROL, CONTENT_ENCODING, CONTENT_TYPE, ETAG, IF_NONE_MATCH,
            VARY,
        },
    },
};
use discurator_server::{AppState, router, router_with_web_app};
use http_body_util::BodyExt;
use sqlx::PgPool;
use tower::ServiceExt;

const INDEX: &str = include_str!("fixtures/web/index.html");
const BUNDLE: &str = include_str!("fixtures/web/assets/index-abc123.js");

struct Response {
    status: StatusCode,
    headers: HeaderMap,
    body: String,
}

impl Response {
    fn header(&self, name: impl axum::http::header::AsHeaderName) -> &str {
        self.headers
            .get(name)
            .map_or("", |value| value.to_str().unwrap())
    }

    fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap()
    }
}

fn web_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/web")
}

async fn request(pool: PgPool, method: Method, path: &str) -> Response {
    let request = Request::builder().method(method).uri(path);
    let app = app(pool, &web_root());
    send(&app, request.body(Body::empty()).unwrap()).await
}

fn app(pool: PgPool, web_root: &Path) -> Router {
    let state = AppState {
        db: pool,
        auth: Default::default(),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    };
    router_with_web_app(state, web_root)
}

async fn send(app: &Router, request: Request<Body>) -> Response {
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    Response {
        status,
        headers,
        body: String::from_utf8(body.to_vec()).unwrap(),
    }
}

async fn get(pool: PgPool, path: &str) -> Response {
    request(pool, Method::GET, path).await
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_app_is_at_the_root(pool: PgPool) {
    let response = get(pool, "/").await;
    assert_eq!(response.status, StatusCode::OK);
    assert!(response.header(CONTENT_TYPE).starts_with("text/html"));
    assert_eq!(response.body, INDEX);
    // A new build's page has to reach the browser.
    assert_eq!(response.header(CACHE_CONTROL), "no-cache");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn client_side_routes_get_the_app(pool: PgPool) {
    for path in ["/collections", "/collections/42/releases", "/index.html"] {
        let response = get(pool.clone(), path).await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        assert_eq!(response.body, INDEX, "{path}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn bundles_are_served_and_kept(pool: PgPool) {
    let response = get(pool, "/assets/index-abc123.js").await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.header(CONTENT_TYPE), "text/javascript");
    assert_eq!(response.body, BUNDLE);
    assert_eq!(
        response.header(CACHE_CONTROL),
        "public, max-age=31536000, immutable"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_missing_bundle_is_not_found_rather_than_the_app(pool: PgPool) {
    let response = get(pool, "/assets/index-gone.js").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
    assert_eq!(response.json()["code"], "not_found");
    assert_eq!(response.header(CACHE_CONTROL), "");
}

/// A web root as the image's build leaves it, with a `.br` and a `.gz` beside
/// each file it compresses. The server sends them unread, so each holds its
/// own name here rather than compressed bytes.
struct Compressed {
    root: PathBuf,
    app: Router,
}

impl Compressed {
    fn new(pool: PgPool, name: &str) -> Self {
        let root =
            std::env::temp_dir().join(format!("discurator-web-app-{name}-{}", std::process::id()));
        std::fs::create_dir_all(root.join("assets")).unwrap();
        for file in ["index.html", "assets/index-abc123.js"] {
            std::fs::copy(web_root().join(file), root.join(file)).unwrap();
            for copy in [format!("{file}.br"), format!("{file}.gz")] {
                std::fs::write(root.join(&copy), &copy).unwrap();
            }
        }
        std::fs::write(root.join("assets/font-abc123.woff2"), "a font").unwrap();
        let app = app(pool, &root);
        Self { root, app }
    }

    async fn get(&self, path: &str, accept: Option<&str>) -> Response {
        let mut request = Request::get(path);
        if let Some(accept) = accept {
            request = request.header(ACCEPT_ENCODING, accept);
        }
        send(&self.app, request.body(Body::empty()).unwrap()).await
    }
}

impl Drop for Compressed {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_browser_gets_the_compressed_file_it_accepts(pool: PgPool) {
    let root = Compressed::new(pool, "accepts");
    // The last is a client-side route, which gets index.html.
    for (path, file, plain, content_type, cache_control) in [
        (
            "/assets/index-abc123.js",
            "assets/index-abc123.js",
            BUNDLE,
            "text/javascript",
            "public, max-age=31536000, immutable",
        ),
        ("/", "index.html", INDEX, "text/html", "no-cache"),
        (
            "/collections/42",
            "index.html",
            INDEX,
            "text/html",
            "no-cache",
        ),
    ] {
        for (accept, encoding, body) in [
            (Some("gzip, deflate, br, zstd"), "br", format!("{file}.br")),
            (Some("br"), "br", format!("{file}.br")),
            (Some("gzip, deflate"), "gzip", format!("{file}.gz")),
            (Some("br;q=0, gzip"), "gzip", format!("{file}.gz")),
            (Some("zstd"), "", plain.to_owned()),
            (Some("identity"), "", plain.to_owned()),
            (None, "", plain.to_owned()),
        ] {
            let what = format!("{path} for {accept:?}");
            let response = root.get(path, accept).await;
            assert_eq!(response.status, StatusCode::OK, "{what}");
            assert_eq!(response.body, body, "{what}");
            assert_eq!(response.header(CONTENT_ENCODING), encoding, "{what}");
            assert_eq!(response.header(CONTENT_TYPE), content_type, "{what}");
            assert_eq!(response.header(VARY), "accept-encoding", "{what}");
            assert_eq!(response.header(CACHE_CONTROL), cache_control, "{what}");
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_file_without_a_compressed_one_is_served_as_it_is(pool: PgPool) {
    let root = Compressed::new(pool.clone(), "without");
    let accept = Some("gzip, deflate, br, zstd");
    let font = root.get("/assets/font-abc123.woff2", accept).await;
    assert_eq!(font.status, StatusCode::OK);
    assert_eq!(font.body, "a font");
    assert_eq!(font.header(CONTENT_TYPE), "font/woff2");
    assert_eq!(font.header(CONTENT_ENCODING), "");

    // One of the two is enough.
    std::fs::remove_file(root.root.join("index.html.br")).unwrap();
    let index = root.get("/", accept).await;
    assert_eq!(index.header(CONTENT_ENCODING), "gzip");

    // A build with neither, as in development.
    let plain = app(pool, &web_root());
    for (path, body) in [("/", INDEX), ("/assets/index-abc123.js", BUNDLE)] {
        let request = Request::get(path).header(ACCEPT_ENCODING, "gzip, br");
        let response = send(&plain, request.body(Body::empty()).unwrap()).await;
        assert_eq!(response.status, StatusCode::OK, "{path}");
        assert_eq!(response.body, body, "{path}");
        assert_eq!(response.header(CONTENT_ENCODING), "", "{path}");
    }

    let gone = root.get("/assets/index-gone.js", accept).await;
    assert_eq!(gone.status, StatusCode::NOT_FOUND);
    assert_eq!(gone.json()["code"], "not_found");
}

/// Each form of a file has an `ETag` of its own, so the browser asking about
/// the one it has is told that it hasn't changed, for that form alone.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unchanged_compressed_file_is_not_sent_again(pool: PgPool) {
    let root = Compressed::new(pool, "unchanged");
    let etag = root.get("/", Some("br")).await.header(ETAG).to_owned();
    assert!(!etag.is_empty());
    for (accept, status) in [
        ("br", StatusCode::NOT_MODIFIED),
        ("identity", StatusCode::OK),
    ] {
        let request = Request::get("/")
            .header(ACCEPT_ENCODING, accept)
            .header(IF_NONE_MATCH, &etag)
            .body(Body::empty())
            .unwrap();
        let response = send(&root.app, request).await;
        assert_eq!(response.status, status, "{accept}");
        assert_eq!(response.header(VARY), "accept-encoding", "{accept}");
        assert_eq!(response.header(CACHE_CONTROL), "no-cache", "{accept}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_api_is_not_compressed(pool: PgPool) {
    let root = Compressed::new(pool, "api");
    for path in ["/openapi.json", "/healthz", "/api/me", "/api/version"] {
        let response = root.get(path, Some("gzip, br")).await;
        assert_eq!(response.header(CONTENT_ENCODING), "", "{path}");
        response.json();
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_api_keeps_its_paths(pool: PgPool) {
    let health = get(pool.clone(), "/healthz").await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.json()["status"], "ok");

    let spec = get(pool.clone(), "/openapi.json").await;
    assert_eq!(spec.status, StatusCode::OK);
    assert!(spec.json()["openapi"].is_string());

    let me = get(pool, "/api/me").await;
    assert_eq!(me.status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unknown_api_paths_get_a_json_404(pool: PgPool) {
    for (method, path) in [
        (Method::GET, "/api"),
        (Method::GET, "/api/no/such/thing"),
        (Method::POST, "/api/no/such/thing"),
    ] {
        let response = request(pool.clone(), method, path).await;
        assert_eq!(response.status, StatusCode::NOT_FOUND, "{path}");
        assert_eq!(response.json()["code"], "not_found", "{path}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_method_an_api_path_does_not_take_gets_a_json_405(pool: PgPool) {
    for path in ["/healthz", "/openapi.json", "/api/me"] {
        let response = request(pool.clone(), Method::DELETE, path).await;
        assert_eq!(response.status, StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(response.json()["code"], "method_not_allowed", "{path}");
        assert!(!response.header("allow").is_empty(), "{path}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn without_a_web_root_there_is_no_app(pool: PgPool) {
    let response = router(AppState {
        db: pool,
        auth: Default::default(),
        events: Default::default(),
        connections: Default::default(),
        drive_offsets: Default::default(),
        musicbrainz: support::no_musicbrainz(),
        discogs: support::no_discogs(),
        secret_key: None,
        images: Default::default(),
        transfer_spool: Default::default(),
        cover_art_archive: support::no_cover_art_archive(),
        apple_music: support::no_apple_music(),
        following: Default::default(),
    })
    .oneshot(Request::get("/").body(Body::empty()).unwrap())
    .await
    .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
