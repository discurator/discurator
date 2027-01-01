//! Stopping by hand while a file is on its way between two real Agents
//! (#1287): a Transfer's Job, a Transfer and a Mirror that is paused each
//! end it where it is, on either leg, and what goes on later carries on from
//! there.

use std::time::Duration;

use axum::http::StatusCode;
use discurator_protocol::Verdict;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{bulk_in, id, status},
    copying_limits::{HELD, counts, limit},
    holdings::{World, catalogue, staged, world_spooling},
    mirrors::{files, hold, paths, trash},
    mirrors_apart::{
        Far, Line, apart, arrived, follows, long, more_than, near, near_away, nothing_left, spooled,
    },
};

/// A file stopped has to end long before it would have by itself.
const SOON: Duration = Duration::from_secs(4);

/// The running job of `kind`.
async fn running(pool: &PgPool, kind: &str) -> i64 {
    sqlx::query_scalar("SELECT id FROM jobs WHERE kind::text = $1 AND state = 'running'")
        .bind(kind)
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Wait until the job `id` has ended, long before its file would have: how.
async fn ended(pool: &PgPool, id: i64) -> (String, Option<String>, Option<String>) {
    let began = tokio::time::Instant::now();
    loop {
        let (kind, job): (String, (String, Option<String>, Option<String>)) = sqlx::query_as(
            "SELECT kind::text, state::text, stopped_by::text, error FROM jobs WHERE id = $1",
        )
        .bind(id)
        .fetch_one(pool)
        .await
        .map(
            |(kind, state, by, error): (String, String, Option<String>, Option<String>)| {
                (kind, (state, by, error))
            },
        )
        .unwrap();
        if job.0 != "running" {
            return job;
        }
        assert!(
            began.elapsed() < SOON,
            "job {id}, {kind}, goes on with its file"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Stop the running job of `kind` as an Administrator does, and see it end in
/// the middle of its file.
async fn stop_job(world: &mut World, pool: &PgPool, kind: &str) {
    let job = running(pool, kind).await;
    let uri = format!("/api/jobs/{job}/cancel");
    status(world.browser.post(&uri, None).await, StatusCode::OK);
    let by_user = ("cancelled".to_owned(), Some("user".to_owned()), None);
    assert_eq!(ended(pool, job).await, by_user);
}

/// Start copying the only Holding of `album` to the library `target`: its
/// Transfer's id.
async fn copy(world: &mut World, release_id: i64, target: i64) -> i64 {
    let holding = id(&world.holdings(release_id).await[0]);
    let uri = format!("/api/media-libraries/{}/bulk-jobs", world.libraries[0].0);
    let body = json!({"action": "copy", "holding_ids": [holding],
                      "target_media_library_id": target, "left_behind": "leave"});
    let made = world.browser.post(&uri, Some(body)).await;
    let bulk = id(&status(made, StatusCode::CREATED));
    bulk_in(&mut world.browser, bulk, &["planned"]).await;
    let uri = format!("/api/bulk-jobs/{bulk}/execute");
    status(world.browser.post(&uri, None).await, StatusCode::ACCEPTED);
    bulk_in(&mut world.browser, bulk, &["running", "finished"]).await;
    let items = world.get(&format!("/api/bulk-jobs/{bulk}/items")).await;
    items["items"][0]["transfer_id"].as_i64().unwrap()
}

async fn no_failures(pool: &PgPool) {
    let failed: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT kind::text, error FROM jobs WHERE state = 'failed'
         UNION ALL SELECT 'file', message FROM transfer_files WHERE failures > 0
         UNION ALL SELECT 'set aside', message FROM following_failures",
    )
    .fetch_all(pool)
    .await
    .unwrap();
    assert_eq!(failed, []);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_stops_in_the_middle_of_a_file(pool: PgPool) {
    // Six seconds of it: a stop is seen within one. Both the server and the
    // Agents hash all of it more than once, which a build for tests is slow
    // at, so it isn't bigger than that takes (#1400).
    const SIZE: i64 = 6_000_000;
    const SLOW: i64 = 1_000_000;
    // How much of it goes before it is stopped.
    const SOME: i64 = SIZE / 12;
    let mut world = world_spooling(&pool, "stop-copy", &["music"], false, 64 << 20).await;
    let source = world.libraries[0].clone();
    let line = Line::new(world.server.address).await;
    near_away(&mut world).await;
    near(&mut world, Some(&line)).await;
    let root = world.scratch.path("away");
    let mut far = Far::new(&world.server, root.clone()).await;
    let body = json!({"name": "Away", "agent_id": far.agent_id, "root_path": root});
    let made = world.browser.post("/api/media-libraries", Some(body)).await;
    let away = id(&status(made, StatusCode::CREATED));
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio = long(SIZE as usize, 1);
    let report = staged(album.discs[0], &source, &[&audio], Verdict::Accurate);
    world.rip(&report).await;
    world.settle().await;

    // Its Job stopped on the way to the server, and on the way from there:
    // the Transfer goes on with another, from there.
    line.slow(SLOW);
    far.line.slow(SLOW);
    let transfer = copy(&mut world, album.release_id, away).await;
    more_than(SOME, || line.passed()).await;
    stop_job(&mut world, &pool, "transfer_upload").await;
    let has = spooled(&world);
    assert!(has > 0 && has < SIZE, "{has}");
    line.slow(0);
    more_than(SOME, || arrived(&root)).await;
    assert!(line.passed() < SIZE + SIZE / 10, "{}", line.passed());
    stop_job(&mut world, &pool, "transfer_download").await;
    let has = arrived(&root);
    assert!(has > SOME && has < SIZE, "{has}");
    more_than(has, || arrived(&root)).await;
    no_failures(&pool).await;

    // The Transfer itself: nothing of it stays, or was ever in place.
    let job = running(&pool, "transfer_download").await;
    let uri = format!("/api/transfers/{transfer}/cancel");
    status(world.browser.post(&uri, None).await, StatusCode::OK);
    let (state, by, error) = ended(&pool, job).await;
    assert_eq!((state.as_str(), by.as_deref()), ("cancelled", Some("user")));
    assert_eq!(error, None);
    world.settle().await;
    more_than(0, || i64::from(paths(&root).is_empty())).await;
    assert_eq!(trash(&root), Vec::<String>::new());
    assert_eq!(spooled(&world), 0);
    assert!(far.line.passed() < SIZE, "{}", far.line.passed());

    // Stopped on its way to the server.
    let sent = line.passed();
    line.slow(SLOW);
    let transfer = copy(&mut world, album.release_id, away).await;
    more_than(sent + SOME, || line.passed()).await;
    let job = running(&pool, "transfer_upload").await;
    let uri = format!("/api/transfers/{transfer}/cancel");
    status(world.browser.post(&uri, None).await, StatusCode::OK);
    let (state, by, _) = ended(&pool, job).await;
    assert_eq!((state.as_str(), by.as_deref()), ("cancelled", Some("user")));
    assert_eq!(spooled(&world), 0);

    // And one left alone gets there.
    line.slow(0);
    far.line.slow(0);
    copy(&mut world, album.release_id, away).await;
    more_than(0, || {
        paths(&root)
            .iter()
            .filter(|it| !it.contains(".dsc-"))
            .count() as i64
    })
    .await;
    world.settle().await;
    assert_eq!(paths(&root).len(), 1);
    no_failures(&pool).await;
    far.stop().await;
    world.agent.stop().await;
}

/// Holdings the Mirror's source hasn't got, too many to go without an
/// Administrator.
async fn too_many_gone(pool: &PgPool, mirror: i64, release_id: i64) {
    sqlx::query(
        "WITH made AS (
             INSERT INTO holdings (release_id, media_library_id, number, folder)
             SELECT $2, $1, 1, 'Gone ' || n FROM generate_series(1, 11) n RETURNING id, folder)
         INSERT INTO library_files (media_library_id, path, holding_id, kind, size, sha256)
         SELECT $1, folder || '/cover.jpg', id, 'cover', 1, repeat('0', 64) FROM made",
    )
    .bind(mirror)
    .bind(release_id)
    .execute(pool)
    .await
    .unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mirror_stopped_or_paused_carries_on_where_it_was(pool: PgPool) {
    const SIZE: i64 = 6_000_000;
    let (mut world, mirror, mut far) = apart(&pool, "stop-mirror", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let line = Line::new(world.server.address).await;
    near_away(&mut world).await;
    near(&mut world, Some(&line)).await;
    // 6 MB at 10 Mbit/s are nearly five seconds.
    limit(&mut world, &mirror, json!({"max_mbit_per_second": 10})).await;
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio = long(SIZE as usize, 1);
    let report = staged(album.discs[0], &source, &[&audio], Verdict::Accurate);
    world.rip(&report).await;

    // Its Job stopped by hand on the way to the server: it rests, and keeps
    // what has come.
    more_than(SIZE / 6, || line.passed()).await;
    stop_job(&mut world, &pool, "transfer_upload").await;
    counts(&pool, HELD, 1).await;
    let has = spooled(&world);
    assert!(has > SIZE / 10 && has < SIZE, "{has}");
    let shown = world.get("/api/transfers?kind=follow&state=copying").await;
    let shown = shown["transfers"][0].clone();
    assert_eq!(shown["waiting_on"], "retry", "{shown}");
    assert!(
        shown["waiting_for"].as_str().unwrap().contains("stopped"),
        "{shown}"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(spooled(&world), has);
    let (left, sent) = (SIZE - has, line.passed());

    // It goes on when its rest ends, from there; and is paused on the way to
    // the Mirror's Agent.
    hold(&pool, &mirror, false).await;
    more_than(SIZE / 4, || arrived(&mirror.root)).await;
    let again = line.passed() - sent;
    assert!(
        again >= left && again < left + SIZE / 20,
        "{again} of {left}"
    );
    let job = running(&pool, "mirror_holding").await;
    too_many_gone(&pool, mirror.id, album.release_id).await;
    hold(&pool, &mirror, false).await;
    counts(&pool, HELD, 1).await;
    let by_server = ("cancelled".to_owned(), Some("server".to_owned()), None);
    assert_eq!(ended(&pool, job).await, by_server);
    let has = arrived(&mirror.root);
    assert!(has > SIZE / 4 && has < SIZE, "{has}");
    assert_eq!(follows(&mut world, &mirror).await["state"], "paused");
    let shown = world.get("/api/transfers?kind=follow&state=copying").await;
    let shown = shown["transfers"][0].clone();
    assert_eq!(shown["waiting_on"], "admin", "{shown}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(arrived(&mirror.root), has);
    let (left, fetched) = (SIZE - has, far.line.passed());

    let uri = format!("/api/media-libraries/{}/resume", mirror.id);
    let body: Value = json!({"removals": "keep"});
    status(world.browser.post(&uri, Some(body)).await, StatusCode::OK);
    for round in 0.. {
        if mirror.is_in_step(&state, 0).await {
            break;
        }
        assert!(round < 1500, "it never went on");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let path = files(&source.1).into_keys().next().unwrap();
    assert_eq!(files(&mirror.root)[&path].0, files(&source.1)[&path].0);
    let again = far.line.passed() - fetched;
    assert!(
        again >= left && again < left + SIZE / 20,
        "{again} of {left}"
    );
    nothing_left(&world, &mirror);
    no_failures(&pool).await;
    // One Transfer brought it, stops and all.
    counts(&pool, "SELECT count(*) FROM transfers", 1).await;
    far.stop().await;
    world.agent.stop().await;
}
