//! A Mirror's highest speed and copying hours (#1175), between two real
//! Agents: both legs keep to the speed; and hours across midnight open and
//! close, on a clock the test sets, with a file under way on either leg
//! carrying on where it was.

use std::time::Duration;

use axum::http::StatusCode;
use chrono::{Local, TimeZone, Utc};
use discurator_protocol::Verdict;
use discurator_server::AppState;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{id, status},
    holdings::{World, catalogue, staged},
    mirrors::{self, Mirror, files},
    mirrors_apart::{
        Line, apart, arrived, follows, long, more_than, near, near_away, nothing_left, spooled,
    },
};

/// Save the Mirror with `limits` in its `follows`.
pub(crate) async fn limit(world: &mut World, mirror: &Mirror, limits: Value) -> Value {
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let mut body = mirrors::settings(&world.get(&uri).await);
    body["follows"] = json!({"kind": "mirror", "source_media_library_id": mirror.source.0});
    for (key, value) in limits.as_object().unwrap() {
        body["follows"][key] = value.clone();
    }
    status(world.browser.put(&uri, body).await, StatusCode::OK)
}

/// It is `hour` o'clock on some day, for the Mirror's hours.
fn at(state: &AppState, hour: u32) {
    let time = Local.with_ymd_and_hms(2027, 1, 12, hour, 0, 0).unwrap();
    state.following.set_time(time.with_timezone(&Utc));
}

/// Wait until `sql` counts `wanted`.
pub(crate) async fn counts(pool: &PgPool, sql: &'static str, wanted: i64) {
    let mut found = 0;
    for _ in 0..1500 {
        found = sqlx::query_scalar(sql).fetch_one(pool).await.unwrap();
        if found == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{found}, not {wanted}: {sql}");
}

pub(crate) const HELD: &str =
    "SELECT count(*) FROM transfers t WHERE t.held AND t.state = 'copying'
     AND NOT EXISTS (SELECT 1 FROM transfer_files f WHERE f.transfer_id = t.id
                     AND f.job_id IS NOT NULL)";

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn both_legs_keep_to_the_highest_speed(pool: PgPool) {
    const SIZE: usize = 5_000_000;
    let (mut world, mirror, mut far) = apart(&pool, "limits-speed", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let made = limit(&mut world, &mirror, json!({"max_mbit_per_second": 10})).await;
    assert_eq!(made["follows"]["max_mbit_per_second"], 10, "{made}");
    assert_eq!(made["follows"]["estimate"], Value::Null, "{made}");

    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio = long(SIZE, 1);
    world
        .rip(&staged(
            album.discs[0],
            &source,
            &[&audio],
            Verdict::Accurate,
        ))
        .await;
    // Once some of it has arrived, how long the rest takes is known.
    let mut estimate = Value::Null;
    for _ in 0..1500 {
        estimate = follows(&mut world, &mirror).await["estimate"].take();
        if !estimate.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let speed = estimate["bytes_per_second"].as_i64().unwrap();
    assert!((1..=1_250_000).contains(&speed), "{estimate}");
    assert!(estimate["seconds"].as_i64().unwrap() >= 4, "{estimate}");
    mirror.in_step(&state).await;

    // 5 MB at 10 Mbit/s are 4 seconds.
    let took: Vec<(String, f64)> = sqlx::query_as(
        "SELECT kind::text, extract(epoch FROM finished_at - started_at)::double precision
         FROM jobs WHERE kind IN ('transfer_upload', 'mirror_holding') ORDER BY kind",
    )
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(took.len(), 2, "{took:?}");
    for (kind, seconds) in &took {
        assert!((3.8..8.0).contains(seconds), "{kind}: {took:?}");
    }

    // Lifted while a file is on its way, which would take 20 seconds on
    // either leg.
    limit(&mut world, &mirror, json!({"max_mbit_per_second": 2})).await;
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    let audio = long(SIZE, 2);
    let began = tokio::time::Instant::now();
    world
        .rip(&staged(
            second.discs[0],
            &source,
            &[&audio],
            Verdict::Accurate,
        ))
        .await;
    counts(
        &pool,
        "SELECT count(*) FROM transfer_files WHERE state = 'sending'",
        1,
    )
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    counts(
        &pool,
        "SELECT count(*) FROM transfer_files WHERE state = 'sending'",
        1,
    )
    .await;
    let made = limit(&mut world, &mirror, json!({"max_mbit_per_second": null})).await;
    assert_eq!(made["follows"]["max_mbit_per_second"], Value::Null);
    mirror.in_step(&state).await;
    assert!(began.elapsed() < Duration::from_secs(35));
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn hours_across_midnight_open_and_close(pool: PgPool) {
    const SIZE: i64 = 6_000_000;
    let (mut world, mirror, mut far) = apart(&pool, "limits-hours", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let line = Line::new(world.server.address).await;
    near_away(&mut world).await;
    near(&mut world, Some(&line)).await;
    let first = catalogue(&mut world.browser, "Field Recordings").await;
    let short: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(first.discs[0], &source, &short, Verdict::Accurate))
        .await;
    world.settle().await;
    mirror.in_step(&state).await;

    // At noon nothing is sent, and a rename gets there all the same.
    at(&state, 12);
    let hours = json!({"from": 22, "to": 6});
    let made = limit(
        &mut world,
        &mirror,
        json!({"max_mbit_per_second": 10, "copying_hours": hours}),
    )
    .await;
    assert_eq!(made["follows"]["copying_hours"], hours, "{made}");
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    let audio = long(SIZE as usize, 1);
    world
        .rip(&staged(
            second.discs[0],
            &source,
            &[&audio],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    mirrors::rename_all(&mut world, source.0, "{album}/{album_artist}").await;
    world.settle().await;
    mirror.settled(&state, 1).await;
    let there = files(&mirror.root);
    assert_eq!(there.len(), 2);
    assert!(
        there.keys().all(|path| files(&source.1).contains_key(path)),
        "{there:?}"
    );
    assert_eq!(follows(&mut world, &mirror).await["state"], "behind");

    // At eleven in the evening it goes; and stops at six, in the middle of
    // the file on its way to the server. The server writes what it has of a
    // piece only when that ends, so how far it is shows on the line, which
    // is slower than the Mirror's limit to be what the server waits for.
    let sent = line.passed();
    line.slow(1_000_000);
    at(&state, 23);
    mirror.try_again(&state).await;
    more_than(sent + SIZE / 6, || line.passed()).await;
    at(&state, 6);
    counts(&pool, HELD, 1).await;
    line.slow(0);
    let has = spooled(&world);
    assert!(has > SIZE / 10 && has < SIZE, "{has}");
    let (left, sent) = (SIZE - has, line.passed());

    // It is held, and what the source has no longer goes meanwhile.
    let listed = mirror.list(&mut world.browser, "waits_for=hours").await;
    assert_eq!(listed.len(), 1, "{listed:?}");
    let gone = id(&world.holdings(first.release_id).await[0]);
    status(
        world.browser.delete(&format!("/api/holdings/{gone}")).await,
        StatusCode::ACCEPTED,
    );
    for round in 0.. {
        if mirrors::trash(&mirror.root).len() == 2 {
            break;
        }
        assert!(round < 1500, "nothing was removed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    counts(&pool, HELD, 1).await;

    // The next evening it carries on, until it is stopped on its way to the
    // Mirror's Agent.
    at(&state, 22);
    more_than(SIZE / 4, || arrived(&mirror.root)).await;
    at(&state, 7);
    counts(&pool, HELD, 1).await;
    let has = arrived(&mirror.root);
    assert!(has > SIZE / 4 && has < SIZE, "{has}");
    // Only the rest was sent, and only the rest of it is fetched.
    let again = line.passed() - sent;
    assert!(
        again >= left && again < left + SIZE / 20,
        "{again} of {left}"
    );
    let (left, fetched) = (SIZE - has, far.line.passed());
    let shown = world.get("/api/transfers?kind=follow&state=copying").await;
    let uri = format!("/api/transfers/{}", id(&shown["transfers"][0]));
    let shown = world.get(&uri).await;
    let waits = shown["waiting_for"].as_str().unwrap();
    assert!(waits.contains("hours"), "{shown}");
    assert_eq!(shown["waiting_on"], "hours", "{shown}");

    at(&state, 5);
    mirror.in_step(&state).await;
    nothing_left(&world, &mirror);
    let again = far.line.passed() - fetched;
    assert!(
        again >= left && again < left + SIZE / 20,
        "{again} of {left}"
    );
    // Stopping counts against nothing.
    let (failures, rests): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM following_failures),
                (SELECT count(*) FROM following_libraries WHERE stalled > 0 OR rests_until > now())",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((failures, rests), (0, 0));
    let failed: Vec<(String, Option<String>)> =
        sqlx::query_as("SELECT kind::text, error FROM jobs WHERE state = 'failed'")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(failed, []);
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn they_are_settings_of_the_library_and_undone_as_such(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "limits-settings", 1 << 20).await;
    mirror.in_step(&world.server.state).await;
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let hour = i64::from(chrono::Timelike::hour(&Local::now()));
    // Hours it is outside of for the next while.
    let hours = json!({"from": (hour + 3) % 24, "to": (hour + 5) % 24});
    let both = json!({"max_mbit_per_second": 20, "copying_hours": hours});
    let set = limit(&mut world, &mirror, both).await;
    assert_eq!(set["follows"]["max_mbit_per_second"], 20);
    assert_eq!(set["follows"]["copying_hours"], hours);
    let starts: chrono::DateTime<Utc> = set["follows"]["copying_starts_at"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let away = (starts - Utc::now()).num_minutes();
    assert!((60..=240).contains(&away), "{set}");
    // It lacks nothing, so nothing is held back.
    assert_eq!(set["follows"]["held_back"], Value::Null);

    // Left out they stay; with `follows` left out too.
    let same = limit(&mut world, &mirror, json!({})).await;
    assert_eq!(same["follows"]["copying_hours"], hours);
    let mut body = mirrors::settings(&same);
    body["name"] = json!("Elsewhere");
    let same = status(world.browser.put(&uri, body).await, StatusCode::OK);
    assert_eq!(same["follows"]["max_mbit_per_second"], 20);

    // What isn't a speed or hours.
    for wrong in [
        json!({"max_mbit_per_second": 1}),
        json!({"max_mbit_per_second": 10_001}),
        json!({"copying_hours": {"from": 5, "to": 5}}),
        json!({"copying_hours": {"from": 5, "to": 24}}),
    ] {
        let mut body = mirrors::settings(&same);
        body["follows"] = json!({"kind": "mirror", "source_media_library_id": mirror.source.0});
        for (key, value) in wrong.as_object().unwrap() {
            body["follows"][key] = value.clone();
        }
        status(world.browser.put(&uri, body).await, StatusCode::BAD_REQUEST);
    }

    // Turned off, and that undone from the history.
    let off = json!({"max_mbit_per_second": null, "copying_hours": null});
    let off = limit(&mut world, &mirror, off).await;
    assert_eq!(off["follows"]["max_mbit_per_second"], Value::Null);
    assert_eq!(off["follows"]["copying_hours"], Value::Null);
    assert_eq!(off["follows"]["copying_starts_at"], Value::Null);
    let set = sqlx::query_scalar::<_, i64>("SELECT max(id) FROM change_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    status(
        world
            .browser
            .post(&format!("/api/change-sets/{set}/undo"), None)
            .await,
        StatusCode::OK,
    );
    let back = follows(&mut world, &mirror).await;
    assert_eq!(back["max_mbit_per_second"], 20, "{back}");
    assert_eq!(back["copying_hours"], hours, "{back}");
    assert_eq!(back["source_media_library_id"], mirror.source.0);
    far.stop().await;
    world.agent.stop().await;
}
