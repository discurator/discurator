//! `GET /api/events`: live updates over server-sent events, and reconnecting
//! with `Last-Event-ID`.

use crate::support;

use std::{sync::Arc, time::Duration};

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_server::{
    AppState,
    auth::{self, Auth, Identity, session},
    events::{Bus, LiveEvent},
    router,
};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::EventStream as Stream;
use tower::ServiceExt;

/// The app with `bus`, and a session cookie for a signed-in User.
async fn app(pool: &PgPool, bus: &Bus) -> (Router, String) {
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
    let app = router(AppState {
        db: pool.clone(),
        auth: Arc::new(Auth {
            dev_sign_in: true,
            ..Auth::default()
        }),
        events: bus.clone(),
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
    });
    (app, format!("{}={token}", session::COOKIE))
}

fn ping(message: &str) -> LiveEvent {
    LiveEvent::Ping {
        message: message.to_owned(),
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_published_event_reaches_a_connected_client(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut stream = Stream::open(&app, &cookie, None).await;

    // A fresh connection starts with the current id and no data.
    let start = stream.next().await;
    assert!(start.data.is_none());
    assert!(start.id.is_some());

    let id = bus.publish(ping("hello"));
    let (received_id, data) = stream.next_event().await;
    assert_eq!(received_id, id);
    assert_eq!(data, json!({"type": "ping", "message": "hello"}));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn every_connected_client_gets_each_event(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut first = Stream::open(&app, &cookie, None).await;
    let mut second = Stream::open(&app, &cookie, None).await;
    first.next().await;
    second.next().await;

    bus.publish(ping("both"));
    assert_eq!(first.next_event().await.1["message"], "both");
    assert_eq!(second.next_event().await.1["message"], "both");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_stream_needs_a_signed_in_user(pool: PgPool) {
    let bus = Bus::default();
    let (app, _) = app(&pool, &bus).await;
    for cookie in [None, Some(format!("{}=not-a-session", session::COOKIE))] {
        let mut request = Request::get("/api/events");
        if let Some(cookie) = &cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED, "{cookie:?}");
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["code"], "unauthenticated");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn reconnecting_replays_the_missed_events(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut stream = Stream::open(&app, &cookie, None).await;
    stream.next().await;
    bus.publish(ping("seen"));
    let (last_seen, _) = stream.next_event().await;
    drop(stream);

    let missed = [bus.publish(ping("missed 1")), bus.publish(ping("missed 2"))];
    let mut stream = Stream::open(&app, &cookie, Some(&last_seen)).await;
    // From where it left off, then what it missed.
    assert_eq!(stream.next().await.id, Some(last_seen));
    for (id, message) in missed.iter().zip(["missed 1", "missed 2"]) {
        let (received_id, data) = stream.next_event().await;
        assert_eq!(&received_id, id);
        assert_eq!(data["message"], message);
    }

    // Then the live ones, with nothing in between.
    let live = bus.publish(ping("live"));
    let (received_id, data) = stream.next_event().await;
    assert_eq!(received_id, live);
    assert_eq!(data["message"], "live");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn reconnecting_before_any_event_resumes_from_the_starting_id(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut stream = Stream::open(&app, &cookie, None).await;
    let start = stream.next().await.id.unwrap();
    drop(stream);

    bus.publish(ping("missed"));
    let mut stream = Stream::open(&app, &cookie, Some(&start)).await;
    assert!(stream.next().await.data.is_none());
    assert_eq!(stream.next_event().await.1["message"], "missed");
    assert!(stream.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stream_resumed_from_me_gets_what_was_published_since(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    bus.publish(ping("before"));
    let response = app
        .clone()
        .oneshot(
            Request::get("/api/me")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let me: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(me["name"], "Kim");
    let position = me["event_id"].as_str().unwrap().to_owned();

    // Published while the client fetched its page, before it connected.
    let missed = bus.publish(ping("while fetching"));
    let mut stream = Stream::open(&app, &cookie, Some(&position)).await;
    // It starts from the position, then gets what it would have missed.
    let start = stream.next().await;
    assert_eq!(
        (start.id.as_deref(), start.data),
        (Some(position.as_str()), None)
    );
    let (id, data) = stream.next_event().await;
    assert_eq!(
        (id, data["message"].clone()),
        (missed, json!("while fetching"))
    );
    assert!(stream.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unknown_id_gets_resync(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let head = bus.publish(ping("before"));
    // As after a restart: an id from another process's bus.
    let from_before_a_restart = Bus::default().publish(ping("gone"));
    for id in ["nonsense", from_before_a_restart.as_str()] {
        let mut stream = Stream::open(&app, &cookie, Some(id)).await;
        let (received_id, data) = stream.next_event().await;
        assert_eq!(data, json!({"type": "resync"}), "{id}");
        // The resync's id is the newest, so the next reconnect resumes there.
        assert_eq!(received_id, head);
        assert!(stream.is_quiet().await);
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_id_older_than_the_replay_buffer_gets_resync(pool: PgPool) {
    let bus = Bus::new(2);
    let (app, cookie) = app(&pool, &bus).await;
    let too_old = bus.publish(ping("1"));
    bus.publish(ping("2"));
    bus.publish(ping("3"));
    let head = bus.publish(ping("4"));

    let mut stream = Stream::open(&app, &cookie, Some(&too_old)).await;
    let (received_id, data) = stream.next_event().await;
    assert_eq!(data["type"], "resync");
    assert_eq!(received_id, head);
    assert!(stream.is_quiet().await);

    let live = bus.publish(ping("5"));
    assert_eq!(stream.next_event().await.0, live);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn closing_the_bus_ends_open_streams(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut stream = Stream::open(&app, &cookie, None).await;
    stream.next().await;
    bus.close();
    let end = tokio::time::timeout(Duration::from_secs(5), stream.body.next())
        .await
        .unwrap();
    assert!(end.is_none());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_dev_ping_publishes_a_test_event(pool: PgPool) {
    let bus = Bus::default();
    let (app, cookie) = app(&pool, &bus).await;
    let mut stream = Stream::open(&app, &cookie, None).await;
    stream.next().await;

    let response = app
        .clone()
        .oneshot(
            Request::post("/api/events/dev-ping")
                .header(header::COOKIE, &cookie)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"message": "by hand"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let body = response.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&body).unwrap();

    let (id, data) = stream.next_event().await;
    assert_eq!(body["id"], id);
    assert_eq!(data, json!({"type": "ping", "message": "by hand"}));

    // An empty body pings with the default message, with a JSON
    // Content-Type or none.
    for content_type in [None, Some("application/json")] {
        let mut request = Request::post("/api/events/dev-ping").header(header::COOKIE, &cookie);
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let response = app
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let (_, data) = stream.next_event().await;
        assert_eq!(data, json!({"type": "ping", "message": "ping from Kim"}));
    }

    // Without the dev sign-in, it isn't there.
    let off = support::app(pool.clone(), Auth::default());
    let response = off
        .oneshot(
            Request::post("/api/events/dev-ping")
                .header(header::COOKIE, &cookie)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
}
