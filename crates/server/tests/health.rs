use crate::support;

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use std::{net::SocketAddr, time::Duration};

use discurator_server::{AppState, healthcheck, router};
use http_body_util::BodyExt;
use serde_json::Value;
use sqlx::PgPool;
use tokio::net::TcpListener;
use tower::ServiceExt;

fn state(pool: PgPool) -> AppState {
    AppState {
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
    }
}

async fn get(pool: PgPool, path: &str) -> (StatusCode, Value) {
    let response = router(state(pool))
        .oneshot(Request::get(path).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, serde_json::from_slice(&body).unwrap())
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn healthz_is_ok_when_the_database_answers(pool: PgPool) {
    let (status, body) = get(pool, "/healthz").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
    assert_eq!(body["database"], "ok");
    assert_eq!(body["version"], discurator_server::VERSION);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn healthz_is_unavailable_without_the_database(pool: PgPool) {
    pool.close().await;
    let (status, body) = get(pool, "/healthz").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["database"], "unavailable");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn unknown_paths_get_a_json_404(pool: PgPool) {
    let (status, body) = get(pool, "/no/such/thing").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "not_found");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn migrations_enable_trigram_search(pool: PgPool) {
    let installed: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm')")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(installed);
}

/// The server on a port of its own, as `serve` runs it.
async fn listening(pool: PgPool) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router(state(pool))).await });
    address
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_health_check_passes_while_the_server_is_healthy(pool: PgPool) {
    let address = listening(pool).await;
    let answer = healthcheck::check(address, Duration::from_secs(5))
        .await
        .unwrap();
    let health: Value = serde_json::from_str(&answer).unwrap();
    assert_eq!(health["status"], "ok");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_health_check_asks_every_address_at_the_loopback_one(pool: PgPool) {
    let address = listening(pool).await;
    let every = SocketAddr::from(([0, 0, 0, 0], address.port()));
    healthcheck::check(every, Duration::from_secs(5))
        .await
        .unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_health_check_fails_without_the_database(pool: PgPool) {
    let address = listening(pool.clone()).await;
    pool.close().await;
    let error = healthcheck::check(address, Duration::from_secs(5))
        .await
        .unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("503"), "{error}");
    assert!(error.contains(r#""database":"unavailable""#), "{error}");
}

#[tokio::test]
async fn the_health_check_fails_without_a_server() {
    // A port nothing listens on: bound, then let go.
    let address = TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap();
    let error = healthcheck::check(address, Duration::from_secs(5))
        .await
        .unwrap_err();
    let error = format!("{error:#}");
    assert!(error.contains("couldn't reach the server"), "{error}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_version_and_capabilities_answer_without_signing_in(pool: PgPool) {
    let (status, body) = get(pool, "/api/version").await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["version"], discurator_server::VERSION);
    assert_eq!(body["api_version"], env!("CARGO_PKG_VERSION"));
    let capabilities: Vec<&str> = body["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(capabilities, discurator_server::capabilities::names());
    assert!(capabilities.contains(&"running_rip_log"));
}
