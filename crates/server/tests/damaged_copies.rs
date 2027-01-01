//! A file that changes in the source while the Mirror's copy of it is damaged
//! and no verify has found that yet (#1286, ADR 0021): the Agent refuses to
//! replace what it doesn't know, so the Mirror verifies the Holding at once.
//! What is damaged is then replaced, and kept in the trash; what somebody
//! edited stays as it is.

use std::{collections::BTreeMap, path::Path, time::Duration};

use axum::http::StatusCode;
use discurator_agent::files::hash;
use discurator_protocol::Verdict;
use sqlx::PgPool;

use crate::{
    bulk_jobs::{id, status},
    holdings::{catalogue, staged},
    large_removals::{a_while, mirrored},
    mirrors::{self, Mirror, files, hold},
    mirrors_apart::{apart, nothing_left},
    repairs::{binned, retag},
    support,
};

/// Change the end of the file at `path`, in its audio.
fn flip(path: &Path, by: u8) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let from = bytes.len() - 2;
    bytes[from..].iter_mut().for_each(|byte| *byte ^= by);
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// Give the source's file at `path` other audio, and have its row say so.
async fn changes(pool: &PgPool, source: &(i64, std::path::PathBuf), path: &str) -> Vec<u8> {
    let bytes = flip(&source.1.join(path), 0xaa);
    let now = hash(&source.1.join(path)).unwrap();
    let changed = sqlx::query(
        "UPDATE library_files SET size = $3, sha256 = $4, audio_sha256 = $5
         WHERE media_library_id = $1 AND path = $2",
    )
    .bind(source.0)
    .bind(path)
    .bind(now.size as i64)
    .bind(now.sha256.to_string())
    .bind(now.audio_sha256.map(|sha256| sha256.to_string()))
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(changed.rows_affected(), 1, "{path}");
    bytes
}

/// How many Jobs verified a Holding of the Mirror.
async fn verifies(pool: &PgPool, mirror: &Mirror) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE media_library_id = $1 AND kind = 'holding_verify'",
    )
    .bind(mirror.id)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// Wait until `times` files have been set aside so often.
async fn set_aside(pool: &PgPool, path: &str, times: i32) {
    for _ in 0..1500 {
        let failures: Option<i32> =
            sqlx::query_scalar("SELECT failures FROM following_failures WHERE path = $1")
                .bind(path)
                .fetch_optional(pool)
                .await
                .unwrap();
        if failures.is_some_and(|failures| failures >= times) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{path} wasn't set aside {times} times");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_damaged_copy_of_a_file_that_changes_is_replaced(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "damaged-copy", 2).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    hold(&pool, &mirror, true).await;
    // One that changes and one that goes, of the same Holding, and one that
    // moves: each damaged here.
    let damaged: Vec<Vec<u8>> = [0, 1, 2]
        .map(|at: usize| flip(&mirror.root.join(&paths[at]), 0x55))
        .into();
    let new = changes(&pool, &source, &paths[0]).await;
    let moved = paths[2].replace(".flac", " again.flac");
    std::fs::rename(source.1.join(&paths[2]), source.1.join(&moved)).unwrap();
    sqlx::query("UPDATE library_files SET path = $3 WHERE media_library_id = $1 AND path = $2")
        .bind(source.0)
        .bind(&paths[2])
        .bind(&moved)
        .execute(&pool)
        .await
        .unwrap();
    std::fs::remove_file(source.1.join(&paths[1])).unwrap();
    sqlx::query("DELETE FROM library_files WHERE media_library_id = $1 AND path = $2")
        .bind(source.0)
        .bind(&paths[1])
        .execute(&pool)
        .await
        .unwrap();
    hold(&pool, &mirror, false).await;
    mirror.in_step(&state).await;
    assert_eq!(std::fs::read(mirror.root.join(&paths[0])).unwrap(), new);
    assert_eq!(
        std::fs::read(mirror.root.join(&moved)).unwrap(),
        std::fs::read(source.1.join(&moved)).unwrap()
    );
    let binned: Vec<Vec<u8>> = binned(&mirror.root).into_values().collect();
    assert_eq!(binned.len(), 3);
    for damaged in damaged {
        assert!(binned.contains(&damaged), "a damaged file is gone");
    }
    assert_eq!(verifies(&pool, &mirror).await, 2, "one of each Holding");
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_edited_copy_of_a_file_that_changes_stays(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "edited-copy", 2).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    hold(&pool, &mirror, true).await;
    // Of the same Holding: the first changes in the source and is edited
    // here, the second is edited here alone.
    let edited = [0, 1].map(|at: usize| retag(&mirror.root.join(&paths[at])));
    let there = |at: usize| std::fs::read(mirror.root.join(&paths[at])).unwrap();
    let new = changes(&pool, &source, &paths[0]).await;
    hold(&pool, &mirror, false).await;
    set_aside(&pool, &paths[0], 1).await;
    a_while(&world).await;
    assert_eq!(verifies(&pool, &mirror).await, 1);
    // Tried again, it is refused again, and not verified each time.
    mirror.try_again(&state).await;
    set_aside(&pool, &paths[0], 2).await;
    a_while(&world).await;
    assert_eq!(verifies(&pool, &mirror).await, 1);
    assert_eq!([there(0), there(1)], edited);
    assert!(binned(&mirror.root).is_empty());

    // Verifying it by hand replaces both, as ever.
    let holding: i64 = sqlx::query_scalar(
        "SELECT holding_id FROM library_files WHERE media_library_id = $1 AND path = $2",
    )
    .bind(mirror.id)
    .bind(&paths[0])
    .fetch_one(&pool)
    .await
    .unwrap();
    let verify = format!("/api/holdings/{holding}/verify");
    status(
        world.browser.post(&verify, None).await,
        StatusCode::ACCEPTED,
    );
    mirror.in_step(&state).await;
    assert_eq!(there(0), new);
    let [first, second] = edited;
    assert_eq!(
        binned(&mirror.root),
        BTreeMap::from([(paths[0].clone(), first), (paths[1].clone(), second)])
    );
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_damaged_copy_is_replaced_from_another_agent(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "damaged-apart", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    mirror.in_step(&state).await;
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    hold(&pool, &mirror, true).await;
    let damaged = flip(&mirror.root.join(&paths[0]), 0x55);
    let new = changes(&pool, &source, &paths[0]).await;
    hold(&pool, &mirror, false).await;
    mirror.in_step(&state).await;
    assert_eq!(std::fs::read(mirror.root.join(&paths[0])).unwrap(), new);
    assert_eq!(mirrors::trash(&mirror.root), [paths[0].clone()]);
    assert!(binned(&mirror.root).into_values().eq([damaged]));
    assert_eq!(verifies(&pool, &mirror).await, 1);
    let holding = id(&mirror.list(&mut world.browser, "").await[0]);
    assert!(holding > 0);
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}
