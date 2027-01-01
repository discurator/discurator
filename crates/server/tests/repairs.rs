//! Mirrors repair themselves (#1174, ADR 0021): the real Agent changes,
//! damages and loses files of a Mirror; a verify finds them, they are copied
//! again from the source with what was there kept in the trash, and the next
//! verify finds nothing. With the source's own file damaged too, nothing is
//! copied, and Administrators are told.

use std::{collections::BTreeMap, path::Path, time::Duration};

use axum::http::StatusCode;
use chrono::{DateTime, Datelike, Months, Utc};
use discurator_server::media_libraries::schedule;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{RealAgent, World, bulk_in, status},
    large_removals::{a_while, follows, get, kinds, mirrored, told},
    mirrors::{Mirror, files, settings, trash},
    support::{self, EventStream},
};

/// Change the tags of the FLAC file at `path`, and nothing of its audio.
pub(crate) fn retag(path: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let at = bytes
        .windows(6)
        .position(|name| name.eq_ignore_ascii_case(b"TITLE="))
        .unwrap();
    bytes[at + 6] = if bytes[at + 6] == b'X' { b'Y' } else { b'X' };
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// Damage the end of the file at `path`, as a failing disk may.
pub(crate) fn damage(path: &Path) -> Vec<u8> {
    let mut bytes = std::fs::read(path).unwrap();
    let from = bytes.len() - 8;
    bytes[from..].iter_mut().for_each(|byte| *byte ^= 0x55);
    std::fs::write(path, &bytes).unwrap();
    bytes
}

/// What is in the trash under `root`: the bytes of each file, by the path it
/// was at.
pub(crate) fn binned(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let (_, trash) = crate::holdings::World::tree(root);
    trash
        .into_iter()
        .map(|path| {
            let was = path.splitn(3, '/').nth(2).unwrap().to_owned();
            (was, std::fs::read(root.join(&path)).unwrap())
        })
        .collect()
}

/// Verify every Holding of the Mirror, and wait for what was found.
async fn verify(world: &mut World, mirror: &Mirror) {
    let page = get(
        world,
        &format!("/api/media-libraries/{}/holdings?limit=100", mirror.id),
    )
    .await;
    for holding in page["holdings"].as_array().unwrap() {
        let uri = format!("/api/holdings/{}/verify", holding["id"]);
        let response = world.browser.post(&uri, None).await;
        status(response, StatusCode::ACCEPTED);
    }
    a_while(world).await;
}

/// How many of the Mirror's files are as the last verify of each says.
async fn found(pool: &PgPool, mirror: &Mirror) -> BTreeMap<String, i64> {
    sqlx::query_as::<_, (String, i64)>(
        "SELECT coalesce(verification::text, 'new'), count(*) FROM library_files
         WHERE media_library_id = $1 GROUP BY 1",
    )
    .bind(mirror.id)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .collect()
}

/// The Mirror's latest repairs: what was found, by path.
fn repairs(follows: &Value) -> BTreeMap<&str, &str> {
    follows["repairs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (it["path"].as_str().unwrap(), it["found"].as_str().unwrap()))
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_a_verify_finds_is_copied_again_and_the_next_finds_nothing(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs", 3).await;
    let state = world.server.state.clone();
    let before = files(&mirror.root);
    let source = files(&world.root);
    let paths: Vec<String> = before.keys().cloned().collect();
    assert_eq!(paths.len(), 6);

    let retagged = retag(&mirror.root.join(&paths[0]));
    let damaged = damage(&mirror.root.join(&paths[1]));
    std::fs::remove_file(mirror.root.join(&paths[2])).unwrap();
    // Nobody has looked yet.
    a_while(&world).await;
    let follow = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(follow["state"], "in_step");
    assert_eq!(follow["repairs"], json!([]));

    verify(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&world.root), source, "the source isn't touched");
    assert_eq!(
        binned(&mirror.root),
        BTreeMap::from([(paths[0].clone(), retagged), (paths[1].clone(), damaged)])
    );
    let after = files(&mirror.root);
    for path in &paths[3..] {
        assert_eq!(after[path], before[path], "{path} wasn't copied again");
    }
    let follow = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(
        repairs(&follow),
        BTreeMap::from([
            (paths[0].as_str(), "changed"),
            (paths[1].as_str(), "audio_changed"),
            (paths[2].as_str(), "missing"),
        ])
    );
    assert_eq!(found(&pool, &mirror).await["new"], 3);

    // The next verify finds nothing, and repairs nothing.
    verify(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), after);
    assert_eq!(
        found(&pool, &mirror).await,
        BTreeMap::from([("intact".to_owned(), 6)])
    );
    let again = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(again["repairs"], follow["repairs"]);
    world.agent.take().unwrap().stop().await;
}

/// What a verify found is also right when the source changes before it is
/// repaired: files that have moved, and those of a Holding that has gone.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_source_that_changes_before_the_repair_is_followed(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs-moved", 3).await;
    let state = world.server.state.clone();
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    crate::mirrors::hold(&pool, &mirror, true).await;
    // Of the first Holding, one missing and one damaged; the same of the
    // third, which goes.
    std::fs::remove_file(mirror.root.join(&paths[0])).unwrap();
    let damaged = damage(&mirror.root.join(&paths[1]));
    std::fs::remove_file(mirror.root.join(&paths[4])).unwrap();
    let removed = damage(&mirror.root.join(&paths[5]));
    // Two whose names were swapped on the disk only have to move.
    let swapped = files(&mirror.root);
    let (one, two) = (mirror.root.join(&paths[2]), mirror.root.join(&paths[3]));
    let aside = mirror.root.join("aside");
    std::fs::rename(&one, &aside).unwrap();
    std::fs::rename(&two, &one).unwrap();
    std::fs::rename(&aside, &two).unwrap();
    verify(&mut world, &mirror).await;
    assert_eq!(
        found(&pool, &mirror).await,
        BTreeMap::from([("audio_changed".to_owned(), 4), ("missing".to_owned(), 2)])
    );

    let of = async |path: &str| -> (i64, i64) {
        sqlx::query_as(
            "SELECT h.id, h.release_id FROM library_files f JOIN holdings h ON h.id = f.holding_id
             WHERE f.media_library_id = $1 AND f.path = $2",
        )
        .bind(world.library_id)
        .bind(path)
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    let (renamed, gone) = (of(&paths[0]).await, of(&paths[4]).await);
    sqlx::query("UPDATE texts SET original = 'Another name' WHERE id = (SELECT title_id FROM releases WHERE id = $1)")
        .bind(renamed.1)
        .execute(&pool)
        .await
        .unwrap();
    let response = world
        .browser
        .post(&format!("/api/holdings/{}/rename", renamed.0), None)
        .await;
    status(response, StatusCode::ACCEPTED);
    let response = world
        .browser
        .delete(&format!("/api/holdings/{}", gone.0))
        .await;
    status(response, StatusCode::ACCEPTED);
    a_while(&world).await;
    assert!(!world.root.join(&paths[0]).exists(), "it was renamed");

    crate::mirrors::hold(&pool, &mirror, false).await;
    mirror.in_step(&state).await;
    let (there, binned) = (files(&mirror.root), binned(&mirror.root));
    assert_eq!(there.len(), 4);
    assert_eq!(binned.len(), 2, "{:?}", binned.keys());
    assert_eq!(binned[&paths[5]], removed);
    assert!(binned.values().any(|bytes| *bytes == damaged));
    let inodes = |paths: &[String], of: &BTreeMap<String, (String, u64)>| -> Vec<u64> {
        paths.iter().map(|path| of[path].1).collect()
    };
    assert_eq!(
        inodes(&paths[2..4], &there),
        inodes(&paths[2..4], &swapped),
        "they were only moved back"
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM library_files WHERE media_library_id = $1
           AND (verification IS NOT NULL OR found_sha256 IS NOT NULL)",
    )
    .bind(mirror.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0, "nothing is said to be wrong any longer");
    verify(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), there);
    world.agent.take().unwrap().stop().await;
}

/// The first of the month, `months` from now, a moment after 03:00.
fn due(months: u32) -> DateTime<Utc> {
    let first = Utc::now().date_naive().with_day(1).unwrap();
    first
        .checked_add_months(Months::new(months))
        .unwrap()
        .and_hms_opt(3, 0, 5)
        .unwrap()
        .and_utc()
}

/// The next `scheduled_verify_found_problems`, if one comes within so many
/// seconds of whatever came before it.
async fn alarm(events: &mut EventStream, seconds: f64) -> Option<Value> {
    let wait = Duration::from_secs_f64(seconds);
    while let Ok(event) = tokio::time::timeout(wait, events.next()).await {
        let Some(data) = event.data else { continue };
        if data["type"] == "scheduled_verify_found_problems" {
            return Some(data);
        }
    }
    None
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_scheduled_verify_tells_admins_only_what_it_couldnt_repair(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs-monthly", 3).await;
    let state = world.server.state.clone();
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let library = get(&mut world, &uri).await;
    let monthly = &library["verify_schedule"];
    assert_eq!(
        (&monthly["every"], &monthly["day"], &monthly["hour"]),
        (&json!("monthly"), &json!(1), &json!(3))
    );
    assert!(monthly["set_by"].is_i64(), "{monthly}");
    let source = format!("/api/media-libraries/{}", world.library_id);
    let ordinary = get(&mut world, &source).await;
    assert_eq!(ordinary["verify_schedule"], Value::Null);

    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    let mut events = world.server.events().await;
    let zone = Utc;
    let run = async |months: u32| -> i64 {
        let started = schedule::run_due(&state, &zone, due(months)).await.unwrap();
        assert_eq!(started.verifies.len(), 1, "{started:?}");
        started.verifies[0]
    };
    let told_of = async |bulk: i64| -> bool {
        sqlx::query_scalar("SELECT notified_at IS NOT NULL FROM bulk_jobs WHERE id = $1")
            .bind(bulk)
            .fetch_one(&pool)
            .await
            .unwrap()
    };

    // All of it can be repaired: nobody is told.
    retag(&mirror.root.join(&paths[0]));
    damage(&mirror.root.join(&paths[2]));
    std::fs::remove_file(mirror.root.join(&paths[4])).unwrap();
    let bulk = run(1).await;
    for round in 0.. {
        if told_of(bulk).await {
            break;
        }
        assert!(round < 1500, "the verify was never done with");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    mirror.in_step(&state).await;
    let now = get(&mut world, &uri).await["scheduled_verify"].clone();
    assert_eq!(now["bulk_job_id"], bulk);
    assert_eq!(now["repaired"], 3, "{now}");
    for none in ["damaged", "missing", "unrepaired", "failed"] {
        assert_eq!(now[none], 0, "{none}: {now}");
    }
    assert_eq!(alarm(&mut events, 0.5).await, None);

    // The source's own file is damaged as well, and another of the Mirror's.
    let good = std::fs::read(world.root.join(&paths[1])).unwrap();
    let theirs = damage(&world.root.join(&paths[1]));
    let ours = retag(&mirror.root.join(&paths[1]));
    damage(&mirror.root.join(&paths[3]));
    let in_trash = trash(&mirror.root).len();
    let bulk = run(2).await;
    for round in 0.. {
        // Between two jobs it looks as if nothing were under way, so not
        // before the one has failed.
        let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM following_failures")
            .fetch_one(&pool)
            .await
            .unwrap();
        if failed == 1 && mirror.is_in_step(&state, 1).await {
            break;
        }
        assert!(round < 1500, "the rest is never repaired");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!told_of(bulk).await, "it is still being tried");
    let now = get(&mut world, &uri).await["scheduled_verify"].clone();
    assert_eq!(now["repairing"], true, "{now}");
    for times in [2, 3] {
        mirror.try_again(&state).await;
        for round in 0.. {
            let failed: i32 = sqlx::query_scalar("SELECT failures FROM following_failures")
                .fetch_one(&pool)
                .await
                .unwrap();
            if failed == times {
                break;
            }
            assert!(round < 1500, "it never failed {times} times");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let alarmed = alarm(&mut events, 30.0)
        .await
        .expect("Administrators are told");
    assert_eq!(alarmed["bulk_job_id"], bulk);
    assert_eq!(alarmed["unrepaired"], 1, "{alarmed}");
    assert_eq!(std::fs::read(world.root.join(&paths[1])).unwrap(), theirs);
    assert_eq!(std::fs::read(mirror.root.join(&paths[1])).unwrap(), ours);
    assert_eq!(trash(&mirror.root).len(), in_trash + 1);
    let library = get(&mut world, &uri).await;
    let now = &library["scheduled_verify"];
    assert_eq!(now["repairing"], false, "{now}");
    assert_eq!(
        (&now["repaired"], &now["unrepaired"]),
        (&json!(1), &json!(1))
    );
    let follow = &library["follows"];
    assert_eq!(kinds(follow), ["failing_files"]);
    let why = follow["problems"][0]["failing"][0]["message"]
        .as_str()
        .unwrap();
    assert!(why.contains(world.root.to_str().unwrap()), "{why}");

    // The source's is put right, and so is the Mirror's.
    std::fs::write(world.root.join(&paths[1]), good).unwrap();
    let again = format!("{uri}/try-again");
    status(world.browser.post(&again, None).await, StatusCode::ACCEPTED);
    let follow = follows(&mut world, &mirror, |it| kinds(it).is_empty()).await;
    assert_eq!(follow["repairs"][0]["path"], paths[1]);
    mirror.in_step(&state).await;
    assert_eq!(told(&mut events).await, Vec::<String>::new());

    // Asked for none, a Mirror has no schedule; and saving one leaves
    // out what isn't said.
    let library = get(&mut world, &uri).await;
    let mut edit = settings(&library);
    let kept = status(world.browser.put(&uri, edit.clone()).await, StatusCode::OK);
    assert_eq!(kept["verify_schedule"]["every"], "monthly");
    edit["verify_schedule"] = Value::Null;
    status(world.browser.put(&uri, edit).await, StatusCode::OK);
    assert_eq!(get(&mut world, &uri).await["verify_schedule"], Value::Null);
    status(world.browser.delete(&uri).await, StatusCode::NO_CONTENT);
    let none = status(
        world
            .browser
            .post(
                "/api/media-libraries",
                Some(json!({
                    "name": "Third", "agent_id": world.agent_id,
                    "root_path": world.scratch.0.join("other"), "verify_schedule": null,
                    "follows": {"kind": "mirror", "source_media_library_id": world.library_id},
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(none["verify_schedule"], Value::Null);
    world.agent.take().unwrap().stop().await;
}

/// A verify goes on past a file that the disk can't read: what it finds
/// after it is repaired, though its job fails, and Administrators are told (#1475).
/// Moved away by hand, the file is missing, so it is copied again.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_comes_after_an_unreadable_file_is_repaired(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs-unreadable", 3).await;
    let state = world.server.state.clone();
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let before = files(&mirror.root);
    let paths: Vec<String> = before.keys().cloned().collect();
    let lost = mirror.root.join(&paths[0]);
    let mut events = world.server.events().await;

    // Two files of one album: the first can't be read, the second is damaged.
    let bad = discurator_agent::faults::unreadable(&lost);
    let damaged = damage(&mirror.root.join(&paths[1]));
    let started = schedule::run_due(&state, &Utc, due(1)).await.unwrap();
    assert_eq!(started.verifies.len(), 1, "{started:?}");
    let alarmed = alarm(&mut events, 30.0)
        .await
        .expect("Administrators are told");
    assert_eq!(alarmed["bulk_job_id"], started.verifies[0]);
    for (what, count) in [
        ("failed", 1),
        ("damaged", 0),
        ("missing", 0),
        ("unrepaired", 0),
    ] {
        assert_eq!(alarmed[what], count, "{what}: {alarmed}");
    }
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root)[&paths[1]].0, before[&paths[1]].0);
    assert_eq!(
        binned(&mirror.root),
        BTreeMap::from([(paths[1].clone(), damaged)])
    );
    let library = get(&mut world, &uri).await;
    let now = &library["scheduled_verify"];
    assert_eq!(
        (&now["repaired"], &now["failed"], &now["repairing"]),
        (&json!(1), &json!(1), &json!(false)),
        "{now}"
    );
    // The one that wasn't read counts as neither right nor wrong.
    assert_eq!(counts(&library["last_verify"]), [5, 6, 4, 1]);
    let row = async || -> (Option<String>, Option<i64>) {
        sqlx::query_as(
            "SELECT verification::text, verified_by FROM library_files
             WHERE media_library_id = $1 AND path = $2",
        )
        .bind(mirror.id)
        .bind(&paths[0])
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    assert_eq!(row().await, (None, None), "its row is as it was");
    let (failed, error): (i64, String) = sqlx::query_as(
        "SELECT id, error FROM jobs WHERE kind = 'holding_verify' AND state = 'failed'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(
        error,
        format!(
            "1 of 2 files couldn't be checked: couldn't read {}: Input/output error (os error 5)",
            lost.display()
        )
    );
    let log = get(&mut world, &format!("/api/jobs/{failed}/log")).await;
    let lines: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    for wanted in [
        format!("{}: its audio isn't what it was", paths[1]),
        "verified 1 files: 0 intact, 0 changed outside Discurator, 1 with other audio, 0 missing; \
         1 couldn't be checked"
            .to_owned(),
        format!("failed: {error}"),
    ] {
        assert!(lines.contains(&wanted.as_str()), "{wanted}: {lines:#?}");
    }

    // The way around: moved out of the library by hand, it is missing.
    std::fs::rename(&lost, world.scratch.0.join("lost.flac")).unwrap();
    verify(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    // The same contents: the inodes are each side's own.
    let contents = |root| {
        files(root)
            .into_iter()
            .map(|(path, (hash, _))| (path, hash))
    };
    assert!(contents(&mirror.root).eq(contents(&world.root)));
    let follow = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(
        repairs(&follow),
        BTreeMap::from([
            (paths[0].as_str(), "missing"),
            (paths[1].as_str(), "audio_changed"),
        ])
    );
    verify(&mut world, &mirror).await;
    assert_eq!(
        found(&pool, &mirror).await,
        BTreeMap::from([("intact".to_owned(), 6)])
    );
    drop(bad);
    world.agent.take().unwrap().stop().await;
}

/// A change of the source's rows alone, with no file to move, makes no job
/// that would have the Mirror looked at again: it is in step at once anyway.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_holding_of_another_release_now_is_in_step_at_once(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs-rows", 2).await;
    a_while(&world).await;
    sqlx::query(
        "UPDATE holdings SET release_id = (SELECT max(release_id) FROM holdings), number = number + 1
         WHERE media_library_id = $1",
    )
    .bind(world.library_id)
    .execute(&pool)
    .await
    .unwrap();
    discurator_server::following::changed(&world.server.state, world.library_id);
    for round in 0.. {
        let odd: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM holdings h JOIN holdings s ON s.id = h.source_holding_id
             WHERE h.release_id <> s.release_id OR h.number <> s.number",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if odd == 0 {
            break;
        }
        assert!(round < 1500, "{odd} Holdings aren't as the source's");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    follows(&mut world, &mirror, |it| it["state"] == "in_step").await;
    world.agent.take().unwrap().stop().await;
}

/// The library's `last_verify`, once it is as `wanted` says.
async fn last_verify(world: &mut World, library_id: i64, wanted: impl Fn(&Value) -> bool) -> Value {
    let uri = format!("/api/media-libraries/{library_id}");
    for _ in 0..1500 {
        let last = get(world, &uri).await["last_verify"].clone();
        if wanted(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never so: {}", get(world, &uri).await["last_verify"]);
}

/// Start a bulk verify of `holdings` by hand: its id.
async fn verify_all(world: &mut World, library_id: i64, holdings: &[i64]) -> i64 {
    let bulk = status(
        world
            .browser
            .post(
                &format!("/api/media-libraries/{library_id}/bulk-jobs"),
                Some(json!({"action": "verify", "holding_ids": holdings})),
            )
            .await,
        StatusCode::CREATED,
    );
    let bulk_id = bulk["id"].as_i64().unwrap();
    bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    // Only planned, it isn't one yet.
    let execute = format!("/api/bulk-jobs/{bulk_id}/execute");
    status(
        world.browser.post(&execute, None).await,
        StatusCode::ACCEPTED,
    );
    bulk_id
}

fn counts(verify: &Value) -> [i64; 4] {
    ["files", "files_total", "intact", "repaired"].map(|of| verify[of].as_i64().unwrap())
}

/// A library's last verify is the latest of every Holding, scheduled or by
/// hand, and keeps its counts whatever is verified after it (#1215).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_last_verify_says_how_many_files_were_right(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "last-verify", 3).await;
    let state = world.server.state.clone();
    let uri = format!("/api/media-libraries/{}", mirror.id);
    assert_eq!(get(&mut world, &uri).await["last_verify"], Value::Null);
    let holdings: Vec<i64> =
        sqlx::query_scalar("SELECT id FROM holdings WHERE media_library_id = $1 ORDER BY id")
            .bind(mirror.id)
            .fetch_all(&pool)
            .await
            .unwrap();
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    assert_eq!((holdings.len(), paths.len()), (3, 6));

    // A few Holdings aren't the library.
    let few = verify_all(&mut world, mirror.id, &holdings[..2]).await;
    bulk_in(&mut world.browser, few, &["finished"]).await;
    assert_eq!(get(&mut world, &uri).await["last_verify"], Value::Null);

    // A scheduled one, which finds two files to repair.
    damage(&mirror.root.join(&paths[0]));
    std::fs::remove_file(mirror.root.join(&paths[3])).unwrap();
    let started = schedule::run_due(&state, &Utc, due(1)).await.unwrap();
    assert_eq!(started.verifies.len(), 1, "{started:?}");
    let scheduled = last_verify(&mut world, mirror.id, |it| {
        it["ended_at"].is_string() && it["repaired"] == 2
    })
    .await;
    assert_eq!(counts(&scheduled), [6, 6, 4, 2]);
    assert!(scheduled["started_at"].is_string(), "{scheduled}");
    mirror.in_step(&state).await;
    // Nor does one Holding verified again change what it found.
    verify(&mut world, &mirror).await;
    assert_eq!(get(&mut world, &uri).await["last_verify"], scheduled);
    let few = verify_all(&mut world, mirror.id, &holdings[1..]).await;
    bulk_in(&mut world.browser, few, &["finished"]).await;
    assert_eq!(get(&mut world, &uri).await["last_verify"], scheduled);
    // The source has had none.
    let source = format!("/api/media-libraries/{}", world.library_id);
    assert_eq!(get(&mut world, &source).await["last_verify"], Value::Null);

    // One started by hand is the last from then on: under way, since its
    // Agent is stopped.
    world.agent.take().unwrap().stop().await;
    let by_hand = verify_all(&mut world, mirror.id, &holdings).await;
    let running = last_verify(&mut world, mirror.id, |it| {
        it["started_at"] != scheduled["started_at"] && it["files_total"] == 6
    })
    .await;
    assert_eq!(running["ended_at"], Value::Null, "{running}");
    assert_eq!(counts(&running), [0, 6, 0, 0]);
    // One of its jobs is cancelled, so its two files aren't checked.
    let mut jobs: Vec<i64>;
    let mut round = 0;
    loop {
        jobs = sqlx::query_scalar(
            "SELECT job_id FROM bulk_job_items
             WHERE bulk_job_id = $1 AND job_id IS NOT NULL ORDER BY position",
        )
        .bind(by_hand)
        .fetch_all(&pool)
        .await
        .unwrap();
        if jobs.len() == 3 {
            break;
        }
        round += 1;
        assert!(round < 1500, "its jobs were never made: {jobs:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cancel = format!("/api/jobs/{}/cancel", jobs[2]);
    world.browser.post(&cancel, None).await;
    let running = get(&mut world, &uri).await["last_verify"].clone();
    assert_eq!(running["ended_at"], Value::Null, "{running}");
    world.agent = Some(
        RealAgent::allowing(
            &world.server,
            world.agent_id,
            &world.token,
            &[&world.root, &mirror.root],
        )
        .await,
    );
    let ended = last_verify(&mut world, mirror.id, |it| it["ended_at"].is_string()).await;
    assert_eq!(counts(&ended), [4, 6, 4, 0]);
    let libraries = get(&mut world, "/api/media-libraries").await;
    let listed = libraries.as_array().unwrap();
    let listed = listed.iter().find(|it| it["id"] == mirror.id).unwrap();
    assert_eq!(listed["last_verify"], ended, "the list says the same");
    world.agent.take().unwrap().stop().await;

    // Part way, with one of its jobs still to run: what is done counts.
    sqlx::query("UPDATE jobs SET state = 'queued', finished_at = NULL WHERE id = $1")
        .bind(jobs[2])
        .execute(&pool)
        .await
        .unwrap();
    // Someone who isn't an Administrator sees it as well.
    let mut reader = world.server.browser();
    let sign_in = Some(json!({"subject": "reader", "is_admin": false}));
    status(
        reader.post("/api/auth/dev-login", sign_in).await,
        StatusCode::OK,
    );
    assert_eq!(reader.get("/api/me").await.body["is_admin"], false);
    let seen = status(reader.get(&uri).await, StatusCode::OK)["last_verify"].clone();
    assert_eq!(seen["ended_at"], Value::Null, "{seen}");
    assert_eq!(counts(&seen), [4, 6, 4, 0]);
}

/// A repair names its Release, for as long as its Holding is there (#1215).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_repair_names_its_release(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "repairs-named", 2).await;
    let state = world.server.state.clone();
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    damage(&mirror.root.join(&paths[0]));
    verify(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    let follow = follows(&mut world, &mirror, |it| it["repairs"][0].is_object()).await;
    let repair = &follow["repairs"][0];
    let release_id: i64 = sqlx::query_scalar("SELECT release_id FROM holdings WHERE id = $1")
        .bind(repair["holding_id"].as_i64().unwrap())
        .fetch_one(&pool)
        .await
        .unwrap();
    let release = get(&mut world, &format!("/api/releases/{release_id}")).await;
    assert_eq!(repair["title"], release["title"], "{repair}");
    assert_eq!(repair["artist_credit"], release["artist_credit"]);
    assert!(repair["artist_credit"].is_object(), "{repair}");

    // The source's Holding goes, and the Mirror's with it.
    let source: i64 = sqlx::query_scalar(
        "SELECT id FROM holdings WHERE release_id = $1 AND media_library_id = $2",
    )
    .bind(release_id)
    .bind(world.library_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    status(
        world
            .browser
            .delete(&format!("/api/holdings/{source}"))
            .await,
        StatusCode::ACCEPTED,
    );
    let follow = follows(&mut world, &mirror, |it| {
        it["repairs"][0]["holding_id"].is_null()
    })
    .await;
    let repair = &follow["repairs"][0];
    assert_eq!(repair["path"], paths[0]);
    assert_eq!(
        (&repair["title"], &repair["artist_credit"]),
        (&Value::Null, &Value::Null)
    );
    world.agent.take().unwrap().stop().await;
}
