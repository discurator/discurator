//! Restoring a source library's files from its Mirror (#1178, ADR 0021),
//! with real Agents on one machine and on two: an album removed by mistake
//! comes back, beside whatever has its folder by now; a damaged file is
//! replaced and verifies clean; a deleted Release is refused, and works once
//! that is undone; one cut off carries on. The Mirror copies nothing for it.
//! And what isn't what the server expects is never written over.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

use axum::http::StatusCode;
use chrono::TimeZone;
use discurator_agent::fixtures::library;
use discurator_protocol::Verdict;
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
    media_libraries::trash::{self, EmptyTrash},
};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{self, RealAgent, World, bulk_in, id, status},
    holdings::{self, catalogue, staged},
    large_removals::{a_while, confirm, follows, mirrored, scan, shift},
    mirrors::{self, Mirror, files, trash as binned},
    mirrors_apart::{self, apart, long, near, near_away},
    repairs::{damage, retag},
    support::{self, Browser, agent::Server},
};

async fn get(browser: &mut Browser, uri: &str) -> Value {
    status(browser.get(uri).await, StatusCode::OK)
}

/// What can be restored from the Mirror, with `query`.
async fn restorable(browser: &mut Browser, mirror: &Mirror, query: &str) -> Value {
    let uri = format!("/api/media-libraries/{}/restorable?{query}", mirror.id);
    get(browser, &uri).await
}

/// Wait until so many can be, with nothing in the way.
async fn can_restore(browser: &mut Browser, mirror: &Mirror, count: usize) -> Vec<Value> {
    let mut page = Value::Null;
    for _ in 0..1500 {
        page = restorable(browser, mirror, "").await;
        let all = page["restorable"].as_array().unwrap();
        if all.len() == count && all.iter().all(|it| it["why_not"].is_null()) {
            return all.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("never {count} to restore: {page}");
}

fn by_id(one: &Value) -> Value {
    match one["removed_holding_id"].as_i64() {
        Some(id) => json!({"removed_holding_id": id}),
        None => json!({"holding_id": one["holding_id"]}),
    }
}

/// The dry run of restoring `items`.
async fn planned(browser: &mut Browser, mirror: &Mirror, items: Value) -> Value {
    let uri = format!("/api/media-libraries/{}/restores", mirror.id);
    let bulk = status(
        browser.post(&uri, Some(json!({"items": items}))).await,
        StatusCode::CREATED,
    );
    assert_eq!(bulk["action"], "restore");
    assert_eq!(bulk["media_library_id"], mirror.id);
    assert_eq!(bulk["target_media_library_id"], mirror.source.0);
    bulk_in(browser, id(&bulk), &["planned"]).await
}

async fn items(browser: &mut Browser, bulk: &Value) -> Vec<Value> {
    let uri = format!("/api/bulk-jobs/{}/items?limit=100", id(bulk));
    get(browser, &uri).await["items"]
        .as_array()
        .unwrap()
        .clone()
}

async fn execute(browser: &mut Browser, bulk: &Value) {
    let uri = format!("/api/bulk-jobs/{}/execute", id(bulk));
    let response = browser.post(&uri, None).await;
    assert!(response.status.is_success(), "{}", response.body);
}

/// Carry the dry run `bulk` out; the bulk job once it has ended.
async fn carried_out(browser: &mut Browser, bulk: &Value) -> Value {
    execute(browser, bulk).await;
    bulk_in(browser, id(bulk), &["finished"]).await
}

/// Restore `items`, all of which work.
async fn restore(browser: &mut Browser, mirror: &Mirror, wanted: Value) -> Vec<Value> {
    let count = wanted.as_array().unwrap().len() as i64;
    let bulk = planned(browser, mirror, wanted).await;
    let plan = items(browser, &bulk).await;
    assert_eq!(bulk["counts"]["planned"], count, "{plan:?}");
    let done = carried_out(browser, &bulk).await;
    let ended = items(browser, &bulk).await;
    let transfers = get(browser, "/api/transfers?kind=restore").await;
    assert_eq!(done["counts"]["succeeded"], count, "{ended:?} {transfers}");
    ended
}

fn hashes(root: &Path) -> BTreeMap<String, String> {
    files(root)
        .into_iter()
        .map(|(path, (hash, _))| (path, hash))
        .collect()
}

async fn remove(browser: &mut Browser, holding_id: i64) {
    let uri = format!("/api/holdings/{holding_id}");
    let response = browser.delete(&uri).await;
    assert!(response.status.is_success(), "{}", response.body);
}

async fn verify(world: &mut World, holding_id: i64) {
    let uri = format!("/api/holdings/{holding_id}/verify");
    status(world.browser.post(&uri, None).await, StatusCode::ACCEPTED);
    a_while(world).await;
}

/// How the files of the source are, as last verified, by path.
async fn found(pool: &PgPool, library_id: i64) -> BTreeMap<String, Option<String>> {
    sqlx::query_as("SELECT path, verification::text FROM library_files WHERE media_library_id = $1")
        .bind(library_id)
        .fetch_all(pool)
        .await
        .unwrap()
        .into_iter()
        .collect()
}

/// Which Track and Rip each file of a library is of.
async fn is_of(pool: &PgPool, library_id: i64) -> BTreeMap<String, (Option<i64>, Option<i64>)> {
    sqlx::query_as::<_, (String, Option<i64>, Option<i64>)>(
        "SELECT path, track_id, rip_id FROM library_files WHERE media_library_id = $1",
    )
    .bind(library_id)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|(path, track, rip)| (path, (track, rip)))
    .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_album_removed_by_mistake_comes_back(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-removed", 3).await;
    let state = world.server.state.clone();
    let b = &mut world.browser;
    assert_eq!(restorable(b, &mirror, "").await["total"], 0);
    let (source, own) = (hashes(&world.root), files(&mirror.root));
    let tracks = is_of(&pool, world.library_id).await;
    let (folder, holding_id) = world.holdings.pop_first().unwrap();
    let holding = get(b, &format!("/api/holdings/{holding_id}")).await;
    let release = holding["release_id"].as_i64().unwrap();
    let of_release = format!("/api/releases/{release}/restorable");
    assert_eq!(get(b, &of_release).await, json!([]));

    remove(b, holding_id).await;
    let one = can_restore(b, &mirror, 1).await.remove(0);
    assert_eq!(one["kind"], "removed");
    assert_eq!(one["release_id"], release);
    assert_eq!(one["folder"], folder);
    assert_eq!(one["files"], 2);
    assert_eq!(one["source_media_library_id"], world.library_id);
    assert!(one["title"]["original"].is_string() && one["artist_credit"].is_object());
    let days = |field: &str| -> chrono::DateTime<chrono::Utc> {
        one[field].as_str().unwrap().parse().unwrap()
    };
    let kept = days("kept_until") - days("since");
    assert!((29..=30).contains(&kept.num_days()), "{one}");
    assert_eq!(get(b, &of_release).await, json!([one]));
    let title = one["title"]["original"].as_str().unwrap();
    for (query, total) in [
        (format!("q={}", urlencoding(title)), 1),
        (format!("q={}&kind=removed", urlencoding(&folder)), 1),
        ("q=nothing+like+it".to_owned(), 0),
        ("kind=damaged&kind=kept".to_owned(), 0),
        ("sort=since&order=desc".to_owned(), 1),
    ] {
        let page = restorable(b, &mirror, &query).await;
        assert_eq!(page["total"], total, "{query}: {page}");
        assert_eq!(page["restorable"].as_array().unwrap().len(), total);
    }
    let ids = format!("/api/media-libraries/{}/restorable/ids", mirror.id);
    assert_eq!(
        get(b, &ids).await,
        json!({"items": [
            {"removed_holding_id": one["removed_holding_id"], "holding_id": null, "files": []}
        ]})
    );

    // The dry run changes nothing.
    let without = hashes(&world.root);
    let all = get(b, &ids).await["items"].clone();
    let bulk = planned(b, &mirror, all).await;
    let item = items(b, &bulk).await.remove(0);
    assert_eq!(item["removed_holding_id"], one["removed_holding_id"]);
    assert_eq!(item["plan"]["new_folder"], folder);
    assert_eq!(item["plan"]["bytes"], one["bytes"]);
    assert_eq!(item["plan"]["replaced"], json!([]));
    assert_eq!(bulk["counts"]["bytes"], one["bytes"]);
    assert_eq!(bulk["counts"]["moves"], 2);
    assert_eq!(hashes(&world.root), without);

    let done = carried_out(b, &bulk).await;
    assert_eq!(done["counts"]["succeeded"], 1, "{done}");
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), source);
    assert_eq!(is_of(&pool, world.library_id).await, tracks);
    // The very files the Mirror had: none was copied again.
    assert_eq!(files(&mirror.root), own);
    assert_eq!(binned(&mirror.root), Vec::<String>::new());
    let b = &mut world.browser;
    assert_eq!(restorable(b, &mirror, "").await["total"], 0);
    assert_eq!(get(b, &of_release).await, json!([]));
    let holdings = get(b, &format!("/api/releases/{release}/holdings")).await;
    assert_eq!(holdings.as_array().unwrap().len(), 1, "{holdings}");
    assert_eq!(holdings[0]["folder"], folder);
    world.agent.take().unwrap().stop().await;
}

fn urlencoding(text: &str) -> String {
    text.bytes().map(|byte| format!("%{byte:02X}")).collect()
}

/// The list and its ids ignore accents and case in `q`, as every other list
/// does (#1275), whichever of the fields they look in has them.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_filter_ignores_accents(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent, _) = agents::create(
        &pool,
        NewAgent {
            name: "nas".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let mut libraries = Vec::new();
    for (name, root) in [("Lossless", "/music"), ("Mirror", "/mirror")] {
        let library_id: i64 = sqlx::query_scalar(
            "INSERT INTO media_libraries
                 (name, agent_id, root_path, folder_pattern, medium_pattern, track_pattern)
             VALUES ($1, $2, $3, '{album_artist}/{album}', 'CD{disc}', '{track:02} - {title}')
             RETURNING id",
        )
        .bind(name)
        .bind(agent.id)
        .bind(root)
        .fetch_one(&pool)
        .await
        .unwrap();
        libraries.push(library_id);
    }
    let (source_id, mirror_id) = (libraries[0], libraries[1]);
    sqlx::query(
        "INSERT INTO following_libraries (media_library_id, kind, source_media_library_id)
         VALUES ($1, 'mirror', $2)",
    )
    .bind(mirror_id)
    .bind(source_id)
    .execute(&pool)
    .await
    .unwrap();
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Someone"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    // Each has "Björk" in one field only, or in none: the title now, the one
    // it had when it was removed, a Variant, or the folder.
    for (folder, title, title_then, variant) in [
        ("by-title", "Björk Live", "One", None),
        ("by-title-then", "Two", "Björk Live", None),
        ("by-variant", "ビョーク", "ビョーク", Some("Björk")),
        ("Björk/by-folder", "Three", "Three", None),
        // As macOS writes it: an o and a combining diaeresis.
        ("Bjo\u{308}rk/decomposed", "Four", "Four", None),
        ("100%_plain", "Bjurk", "Bjurk", None),
    ] {
        let variants: Vec<Value> = variant
            .iter()
            .map(|value| json!({"tag": "ja-Latn", "value": value}))
            .collect();
        let release = status(
            browser
                .post(
                    "/api/releases",
                    Some(json!({
                        "title": {"original": title, "variants": variants},
                        "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    })),
                )
                .await,
            StatusCode::CREATED,
        );
        sqlx::query(
            "WITH removed AS (
                 INSERT INTO removed_holdings
                     (media_library_id, release_id, release_title, folder, number)
                 VALUES ($1, $2, $3, $4, 1) RETURNING id
             )
             INSERT INTO removed_holding_files (removed_holding_id, path, kind, size, sha256)
             SELECT id, $4 || '/01.flac', 'track', 1, repeat('0', 64) FROM removed",
        )
        .bind(mirror_id)
        .bind(id(&release))
        .bind(title_then)
        .bind(folder)
        .execute(&pool)
        .await
        .unwrap();
    }

    for (q, total) in [
        ("bjork", 5),
        ("BJORK", 5),
        ("Björk", 5),
        ("bjo\u{308}rk", 5),
        (" bjork ", 5),
        ("bjork live", 2),
        ("bjurk", 1),
        // Not wildcards.
        ("0%_p", 1),
        ("b%k", 0),
        ("bj_rk", 0),
        ("", 6),
    ] {
        let uri = format!("/api/media-libraries/{mirror_id}/restorable");
        let q = urlencoding(q);
        let page = get(&mut browser, &format!("{uri}?q={q}")).await;
        assert_eq!(page["total"], total, "{q}: {page}");
        assert_eq!(page["restorable"].as_array().unwrap().len(), total, "{q}");
        // "All that match" is the same ones.
        let ids = get(&mut browser, &format!("{uri}/ids?q={q}")).await;
        assert_eq!(ids["items"].as_array().unwrap().len(), total, "{q}: {ids}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn one_whose_folder_was_taken_comes_back_beside_it(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-beside", 3).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let (folder, holding_id) = world.holdings.pop_first().unwrap();
    let (other, second) = world.holdings.pop_first().unwrap();
    remove(&mut world.browser, holding_id).await;
    can_restore(&mut world.browser, &mirror, 1).await;
    // A second later, so each is in a trash folder of its own.
    tokio::time::sleep(Duration::from_secs(1)).await;
    remove(&mut world.browser, second).await;
    let mut both = can_restore(&mut world.browser, &mirror, 2).await;
    both.sort_by_key(|it| it["folder"] != folder.as_str());

    // Another album is there now, and a file nobody told the server of where
    // the second one's was.
    library::album(
        &world.root,
        &folder,
        ("Another", "Somebody Else", "1999"),
        2,
        777,
    );
    scan(&mut world).await;
    confirm(&mut world).await;
    mirror.settled(&state, 0).await;
    let with = hashes(&world.root);
    let theirs: Vec<&String> = source
        .keys()
        .filter(|path| path.starts_with(&format!("{other}/")))
        .collect();
    std::fs::create_dir_all(world.root.join(&other)).unwrap();
    let stranger = world.root.join(theirs[1]);
    std::fs::write(&stranger, b"somebody's own").unwrap();

    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&both[0]), by_id(&both[1])])).await;
    let plan = items(b, &bulk).await;
    let beside = format!("{folder} [2]");
    assert_eq!(plan[0]["plan"]["new_folder"], beside, "{plan:?}");
    assert_eq!(plan[1]["plan"]["new_folder"], other);
    execute(b, &bulk).await;
    let done = bulk_in(b, id(&bulk), &["finished"]).await;
    assert_eq!(done["counts"]["succeeded"], 1);
    assert_eq!(done["counts"]["failed"], 1);
    let failed = &items(b, &bulk).await[1];
    let transfer = format!("/api/transfers/{}", failed["transfer_id"]);

    // The stranger's file was never written over.
    assert_eq!(std::fs::read(&stranger).unwrap(), b"somebody's own");
    let why = get(b, "/api/transfers?kind=restore&state=failed").await;
    let error = why["transfers"][0]["error"].as_str().unwrap().to_owned();
    assert!(error.contains(theirs[1].as_str()), "{error}");
    let left = restorable(b, &mirror, "").await;
    assert_eq!(left["total"], 1, "{left}");
    assert_eq!(left["restorable"][0]["transfer_state"], "failed");
    // The Mirror takes the first one's files back out of its trash folder.
    let bin = format!("/api/media-libraries/{}/trash", mirror.id);
    let mut trash = Value::Null;
    for _ in 0..1500 {
        trash = get(b, &bin).await;
        if trash["folders"].as_array().unwrap().len() == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(trash["files"], theirs.len(), "{trash}");
    // It isn't restored twice, and its trash isn't emptied, until that ends.
    let again = planned(b, &mirror, json!([by_id(&both[1])])).await;
    let reason = items(b, &again).await[0]["reason"].clone();
    assert!(reason.as_str().unwrap().contains("retry"), "{reason}");
    let empty = format!("/api/media-libraries/{}/trash/empty", mirror.id);
    status(b.post(&empty, None).await, StatusCode::CONFLICT);
    let retried = b.post(&format!("{transfer}/retry"), None).await;
    assert!(retried.status.is_success(), "{}", retried.body);
    for _ in 0..1500 {
        let failed = get(b, "/api/transfers?kind=restore&state=failed").await;
        if failed["total"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let cancelled = b.post(&format!("{transfer}/cancel"), None).await;
    assert!(cancelled.status.is_success(), "{}", cancelled.body);
    a_while(&world).await;
    assert_eq!(std::fs::read(&stranger).unwrap(), b"somebody's own");
    std::fs::remove_file(&stranger).unwrap();

    mirror.in_step(&state).await;
    let now = hashes(&world.root);
    let mut wanted = with;
    for (path, hash) in &source {
        if let Some(rest) = path.strip_prefix(&format!("{folder}/")) {
            wanted.insert(format!("{beside}/{rest}"), hash.clone());
        }
    }
    assert_eq!(now, wanted);
    // Out of the way, the second comes back too.
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    restore(&mut world.browser, &mirror, json!([by_id(&one)])).await;
    mirror.in_step(&state).await;
    let now = hashes(&world.root);
    for path in theirs {
        assert_eq!(now[path], source[path]);
    }
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn damaged_and_missing_files_are_replaced_and_verify_clean(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-damaged", 3).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let own = files(&mirror.root);
    let paths: Vec<String> = source.keys().cloned().collect();
    let ids: Vec<i64> = world.holdings.values().copied().collect();
    let edited = retag(&world.root.join(&paths[0]));
    let damaged = damage(&world.root.join(&paths[1]));
    std::fs::remove_file(world.root.join(&paths[2])).unwrap();
    damage(&world.root.join(&paths[4]));
    for id in &ids {
        verify(&mut world, *id).await;
    }
    mirror.settled(&state, 0).await;
    assert_eq!(files(&mirror.root), own, "the Mirror keeps the good ones");

    let b = &mut world.browser;
    let all = can_restore(b, &mirror, 3).await;
    assert!(all.iter().all(|it| it["kind"] == "damaged"));
    let first = &all[0];
    assert_eq!(first["holding_id"], ids[0]);
    assert_eq!(first["files"], 2);
    let told: Vec<(&str, &str, bool)> = first["damaged_files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["found"].as_str().unwrap(),
                file["only_by_name"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        told,
        [
            (paths[0].as_str(), "changed", true),
            (paths[1].as_str(), "audio_changed", false)
        ]
    );

    // The third was damaged some more since: that isn't what was found, so
    // it stays as it is.
    let more = {
        let at = world.root.join(&paths[4]);
        let mut bytes = std::fs::read(&at).unwrap();
        bytes.extend(b"more");
        std::fs::write(&at, &bytes).unwrap();
        bytes
    };
    let bulk = planned(b, &mirror, all.iter().map(by_id).collect()).await;
    let plan = items(b, &bulk).await;
    assert_eq!(plan[0]["plan"]["replaced"], json!([paths[1]]));
    assert_eq!(plan[0]["plan"]["move_count"], 1);
    let skipped = &plan[0]["plan"]["skipped"][0];
    assert_eq!(skipped["path"], paths[0]);
    assert!(skipped["why"].as_str().unwrap().contains("by name"));
    assert_eq!(plan[1]["plan"]["replaced"], json!([]));
    let done = carried_out(b, &bulk).await;
    assert_eq!(done["counts"]["succeeded"], 2, "{done}");
    assert_eq!(done["counts"]["failed"], 1);
    assert_eq!(std::fs::read(world.root.join(&paths[4])).unwrap(), more);
    let failed = &items(b, &bulk).await[2]["transfer_id"];
    let cancelled = b
        .post(&format!("/api/transfers/{failed}/cancel"), None)
        .await;
    assert!(cancelled.status.is_success(), "{}", cancelled.body);
    a_while(&world).await;
    // Cancelling a repair takes nothing away.
    assert_eq!(std::fs::read(world.root.join(&paths[4])).unwrap(), more);
    assert!(world.root.join(&paths[5]).exists());
    assert_eq!(binned(&world.root), [paths[1].clone()]);
    assert_eq!(std::fs::read(world.root.join(&paths[0])).unwrap(), edited);

    // By name, the edited one too; and the third, once verified again.
    verify(&mut world, ids[2]).await;
    restore(
        &mut world.browser,
        &mirror,
        json!([{"holding_id": ids[0], "files": [paths[0]]}, {"holding_id": ids[2]}]),
    )
    .await;
    assert_eq!(hashes(&world.root), source);
    let mut kept = binned(&world.root);
    kept.sort();
    assert_eq!(kept, [paths[0].clone(), paths[1].clone(), paths[4].clone()]);
    let (_, bin) = holdings::World::tree(&world.root);
    let bad = bin.iter().find(|it| it.ends_with(&paths[1])).unwrap();
    assert_eq!(std::fs::read(world.root.join(bad)).unwrap(), damaged);
    for id in &ids {
        verify(&mut world, *id).await;
    }
    let found = found(&pool, world.library_id).await;
    assert!(
        found.values().all(|it| it.as_deref() == Some("intact")),
        "{found:?}"
    );
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), own);
    assert_eq!(
        restorable(&mut world.browser, &mirror, "").await["total"],
        0
    );
    let nothing = planned(&mut world.browser, &mirror, json!([{"holding_id": ids[0]}])).await;
    assert_eq!(nothing["counts"]["skipped"], 1);
    world.agent.take().unwrap().stop().await;
}

/// A file of the library itself that the disk can't read: a verify goes on
/// past it, and once it is moved away by hand and the album is verified
/// again, it is missing, so it can be restored from the Mirror (#1475).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unreadable_file_moved_away_is_restored(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-unreadable", 1).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let own = files(&mirror.root);
    let paths: Vec<String> = source.keys().cloned().collect();
    let holding: i64 = *world.holdings.values().next().unwrap();
    let lost = world.root.join(&paths[0]);
    let bad = discurator_agent::faults::unreadable(&lost);
    damage(&world.root.join(&paths[1]));

    // Only what comes after it is known to be wrong.
    verify(&mut world, holding).await;
    let named = |all: &[Value]| -> Vec<(String, String)> {
        all[0]["damaged_files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                let of = |name: &str| file[name].as_str().unwrap().to_owned();
                (of("path"), of("found"))
            })
            .collect()
    };
    let all = can_restore(&mut world.browser, &mirror, 1).await;
    assert_eq!(
        named(&all),
        [(paths[1].clone(), "audio_changed".to_owned())]
    );

    std::fs::rename(&lost, world.scratch.0.join("lost.flac")).unwrap();
    verify(&mut world, holding).await;
    let all = can_restore(&mut world.browser, &mirror, 1).await;
    assert_eq!(
        named(&all),
        [
            (paths[0].clone(), "missing".to_owned()),
            (paths[1].clone(), "audio_changed".to_owned())
        ]
    );
    restore(
        &mut world.browser,
        &mirror,
        json!([{"holding_id": holding}]),
    )
    .await;
    assert_eq!(hashes(&world.root), source);
    verify(&mut world, holding).await;
    let found = found(&pool, world.library_id).await;
    assert!(
        found.values().all(|it| it.as_deref() == Some("intact")),
        "{found:?}"
    );
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), own);
    drop(bad);
    world.agent.take().unwrap().stop().await;
}

/// A Scan finds damage as a verify does, and what the Mirror itself has
/// damaged goes nowhere.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_a_scan_finds_is_replaced_but_not_by_a_damaged_copy(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-scan", 2).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let paths: Vec<String> = source.keys().cloned().collect();
    let ids: Vec<i64> = world.holdings.values().copied().collect();
    let damaged = damage(&world.root.join(&paths[0]));
    std::fs::remove_file(world.root.join(&paths[1])).unwrap();
    damage(&world.root.join(&paths[2]));
    scan(&mut world).await;
    mirror.settled(&state, 0).await;

    // The Mirror's copy of the last is damaged too.
    let page = get(
        &mut world.browser,
        &format!("/api/media-libraries/{}/holdings?limit=10", mirror.id),
    )
    .await;
    let own: BTreeMap<String, i64> = page["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| (it["folder"].as_str().unwrap().to_owned(), id(it)))
        .collect();
    damage(&mirror.root.join(&paths[2]));
    verify(&mut world, *own.last_key_value().unwrap().1).await;
    let b = &mut world.browser;
    let page = restorable(b, &mirror, "kind=damaged").await;
    let second = &page["restorable"][1];
    assert!(second["why_not"].is_string(), "{page}");
    assert!(second["damaged_files"][0]["why_not"].is_string());
    let bulk = planned(
        b,
        &mirror,
        json!([{"holding_id": ids[0]}, {"holding_id": ids[1]}]),
    )
    .await;
    assert_eq!(bulk["counts"]["planned"], 1);
    assert_eq!(bulk["counts"]["skipped"], 1);
    let done = carried_out(b, &bulk).await;
    assert_eq!(done["counts"]["succeeded"], 1, "{done}");
    let now = hashes(&world.root);
    assert_eq!(now[&paths[0]], source[&paths[0]]);
    assert_eq!(now[&paths[1]], source[&paths[1]]);
    assert_ne!(now[&paths[2]], source[&paths[2]]);
    assert_eq!(binned(&world.root), [paths[0].clone()]);
    let (_, bin) = holdings::World::tree(&world.root);
    assert_eq!(std::fs::read(world.root.join(&bin[0])).unwrap(), damaged);
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_deleted_release_is_refused_until_that_is_undone(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-deleted", 2).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let own = files(&mirror.root);
    let tracks = is_of(&pool, world.library_id).await;
    let holding_id = *world.holdings.first_key_value().unwrap().1;
    let b = &mut world.browser;
    let holding = get(b, &format!("/api/holdings/{holding_id}")).await;
    let release = holding["release_id"].as_i64().unwrap();
    remove(b, holding_id).await;
    let one = can_restore(b, &mirror, 1).await.remove(0);
    a_while(&world).await;
    let b = &mut world.browser;
    // Planned before the Release goes, and executed after.
    let early = planned(b, &mirror, json!([by_id(&one)])).await;
    status(
        b.delete(&format!("/api/releases/{release}")).await,
        StatusCode::NO_CONTENT,
    );
    let refused = carried_out(b, &early).await;
    assert_eq!(refused["counts"]["refused"], 1, "{refused}");

    let page = restorable(b, &mirror, "").await;
    let gone = &page["restorable"][0];
    assert_eq!(gone["title"]["original"], one["title"]["original"]);
    assert_eq!(gone["artist_credit"], Value::Null);
    let undo = gone["undo_change_set_id"].as_i64().unwrap();
    let why = gone["why_not"].as_str().unwrap();
    assert!(why.contains(&undo.to_string()), "{why}");
    let bulk = planned(b, &mirror, json!([by_id(&one)])).await;
    let item = items(b, &bulk).await.remove(0);
    assert_eq!(item["state"], "skipped");
    assert_eq!(item["undo_change_set_id"], undo);
    assert_eq!(items(b, &early).await[0]["undo_change_set_id"], undo);
    assert!(
        !hashes(&world.root)
            .keys()
            .any(|path| { path.starts_with(&format!("{}/", one["folder"].as_str().unwrap())) })
    );

    let undone = b.post(&format!("/api/change-sets/{undo}/undo"), None).await;
    assert!(undone.status.is_success(), "{}", undone.body);
    restore(b, &mirror, json!([by_id(&one)])).await;
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), source);
    assert_eq!(files(&mirror.root), own);
    assert_eq!(is_of(&pool, world.library_id).await, tracks);
    let holdings = get(
        &mut world.browser,
        &format!("/api/releases/{release}/holdings"),
    )
    .await;
    assert_eq!(holdings.as_array().unwrap().len(), 1);
    world.agent.take().unwrap().stop().await;
}

/// The source's disk is empty: everything comes back from the paused Mirror,
/// which then has nothing to ask. Two were kept before.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn after_a_large_removal_there_is_nothing_to_answer(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-large", 12).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let own = files(&mirror.root);
    let aside = world.scratch.0.join("aside");
    shift(&world.root, &aside);
    scan(&mut world).await;
    follows(&mut world, &mirror, |it| it["state"] == "paused").await;
    let b = &mut world.browser;
    let page = restorable(b, &mirror, "").await;
    assert_eq!(page["counts"]["waiting"], 12, "{page}");
    // One first: the others wait still.
    let ids = format!("/api/media-libraries/{}/restorable/ids", mirror.id);
    let all = get(b, &ids).await["items"].as_array().unwrap().clone();
    assert_eq!(all.len(), 12);
    restore(b, &mirror, json!([all[0]])).await;
    // It isn't kept any longer either, once it is the source's again.
    follows(&mut world, &mirror, |it| {
        it["state"] == "paused" && it["removals"]["holdings"] == 11 && it["kept_holdings"] == 0
    })
    .await;
    assert_eq!(files(&mirror.root), own);

    // The rest are kept, and come back from there.
    let b = &mut world.browser;
    let resume = format!("/api/media-libraries/{}/resume", mirror.id);
    status(
        b.post(&resume, Some(json!({"removals": "keep"}))).await,
        StatusCode::OK,
    );
    let page = restorable(b, &mirror, "").await;
    assert_eq!(page["counts"]["kept"], 11, "{page}");
    let rest = get(b, &ids).await["items"].clone();
    restore(b, &mirror, rest).await;
    let follow = follows(&mut world, &mirror, |it| {
        it["state"] == "in_step" && it["kept_holdings"] == 0
    })
    .await;
    assert_eq!(follow["removals"], Value::Null);
    assert_eq!(follow["problems"], json!([]));
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), source);
    assert_eq!(files(&mirror.root), own);
    assert_eq!(binned(&mirror.root), Vec::<String>::new());
    world.agent.take().unwrap().stop().await;
}

/// A Mirror of 12 albums that the source has lost, all kept there: its
/// library, the Mirror, and what can be restored.
async fn all_kept(pool: &PgPool, name: &str) -> (World, Mirror, Vec<Value>) {
    let (mut world, mirror) = mirrored(pool, name, 12).await;
    let aside = world.scratch.0.join("aside");
    shift(&world.root, &aside);
    scan(&mut world).await;
    follows(&mut world, &mirror, |it| it["state"] == "paused").await;
    answer(&mut world.browser, &mirror, json!({"removals": "keep"})).await;
    let all = can_restore(&mut world.browser, &mirror, 12).await;
    (world, mirror, all)
}

/// Answer what becomes of what the source has no longer.
async fn answer(browser: &mut Browser, mirror: &Mirror, body: Value) -> Value {
    let uri = format!("/api/media-libraries/{}/resume", mirror.id);
    status(browser.post(&uri, Some(body)).await, StatusCode::OK)
}

/// Those of `files` in the folder `folder`.
fn within<T: Clone>(files: &BTreeMap<String, T>, folder: &str) -> BTreeMap<String, T> {
    let inside = format!("{folder}/");
    files
        .iter()
        .filter(|(path, _)| path.starts_with(&inside))
        .map(|(path, file)| (path.clone(), file.clone()))
        .collect()
}

/// Told to remove what it keeps while one of those is being restored, or was
/// a moment ago, the Mirror keeps its files of that one (#1249).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn removing_what_is_kept_leaves_what_is_being_restored(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror, all) = all_kept(&pool, "restore-remove").await;
    let state = world.server.state.clone();
    let own = files(&mirror.root);
    // The last to go.
    let last = all.iter().max_by_key(|it| it["holding_id"].as_i64());
    let last = last.unwrap();
    let folder = last["folder"].as_str().unwrap();
    let stays = within(&own, folder);
    assert!(!stays.is_empty());

    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(last)])).await;
    execute(b, &bulk).await;
    let started = "SELECT EXISTS (SELECT 1 FROM transfers WHERE kind = 'restore')";
    let mut there = false;
    for _ in 0..10_000 {
        there = sqlx::query_scalar(started).fetch_one(&pool).await.unwrap();
        if there {
            break;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    assert!(there, "the restore never started");
    // The Administrator saw 12 kept a moment ago.
    answer(b, &mirror, json!({"removals": "remove", "holdings": 12})).await;
    let done = bulk_in(b, id(&bulk), &["finished"]).await;
    assert_eq!(done["counts"]["succeeded"], 1, "{done}");
    mirror.in_step(&state).await;
    a_while(&world).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), stays);
    assert_eq!(hashes(&world.root), hashes(&mirror.root));
    let gone: Vec<String> = own
        .keys()
        .filter(|path| !stays.contains_key(*path))
        .cloned()
        .collect();
    assert_eq!(binned(&mirror.root), gone);
    world.agent.take().unwrap().stop().await;
}

/// The same for one whose restore failed: its files are what a retry copies.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn removing_what_is_kept_leaves_what_a_retry_restores(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror, all) = all_kept(&pool, "restore-remove-failed").await;
    let state = world.server.state.clone();
    let own = files(&mirror.root);
    let folder = all[0]["folder"].as_str().unwrap();
    let stays = within(&own, folder);
    // A file nobody told the server of is in its way.
    let stranger = world.root.join(stays.keys().next().unwrap());
    std::fs::create_dir_all(stranger.parent().unwrap()).unwrap();
    std::fs::write(&stranger, b"somebody's own").unwrap();
    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&all[0])])).await;
    let done = carried_out(b, &bulk).await;
    assert_eq!(done["counts"]["failed"], 1, "{done}");

    answer(b, &mirror, json!({"removals": "remove", "holdings": 12})).await;
    // It is all that is there of what the source has no longer.
    let removals = format!("/api/media-libraries/{}/removals", mirror.id);
    for _ in 0..1500 {
        if get(b, &removals).await["total"] == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    a_while(&world).await;
    assert_eq!(files(&mirror.root), stays);
    // Nothing else is left to remove.
    let b = &mut world.browser;
    let uri = format!("/api/media-libraries/{}/resume", mirror.id);
    let again = Some(json!({"removals": "remove", "holdings": 1}));
    let refused = status(b.post(&uri, again).await, StatusCode::CONFLICT);
    let why = refused["message"].as_str().unwrap();
    assert!(why.contains("restored"), "{why}");

    std::fs::remove_file(&stranger).unwrap();
    let transfer = items(b, &bulk).await[0]["transfer_id"].clone();
    let retry = format!("/api/transfers/{transfer}/retry");
    let retried = b.post(&retry, None).await;
    assert!(retried.status.is_success(), "{}", retried.body);
    follows(&mut world, &mirror, |it| it["kept_holdings"] == 0).await;
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), hashes(&mirror.root));
    assert_eq!(files(&mirror.root), stays);
    world.agent.take().unwrap().stop().await;
}

/// The Agent is back, for the Mirror and its source.
async fn back(world: &mut World, mirror: &Mirror) {
    let roots = [world.root.as_path(), mirror.root.as_path()];
    let agent = RealAgent::allowing(&world.server, world.agent_id, &world.token, &roots).await;
    world.agent = Some(agent);
}

/// While the Agent is away nothing is dropped from the trash, and what is
/// cancelled can be restored again; then it carries on.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_restore_waits_for_its_agent_and_can_be_cancelled(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "restore-waits", 2).await;
    let state = world.server.state.clone();
    let source = hashes(&world.root);
    let own = files(&mirror.root);
    let ids: Vec<i64> = world.holdings.values().copied().collect();
    remove(&mut world.browser, ids[0]).await;
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    a_while(&world).await;
    world.agent.take().unwrap().stop().await;

    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&one)])).await;
    execute(b, &bulk).await;
    bulk_in(b, id(&bulk), &["running"]).await;
    let all = EmptyTrash {
        older_than_days: None,
        execute: true,
    };
    let held = trash::empty(&state, mirror.id, &all, None).await;
    assert!(
        matches!(&held, Err(discurator_server::error::ApiError::Conflict(why)) if why.contains("restored")),
        "{held:?}"
    );
    back(&mut world, &mirror).await;
    let done = bulk_in(&mut world.browser, id(&bulk), &["finished"]).await;
    assert_eq!(done["counts"]["succeeded"], 1, "{done}");
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), source);
    assert_eq!(files(&mirror.root), own);

    // Cancelled while the Agent is away: what was made of it goes once that
    // is back, and then it can be restored again.
    let restored = get(
        &mut world.browser,
        &format!("/api/releases/{}/holdings", one["release_id"]),
    )
    .await;
    remove(&mut world.browser, id(&restored[0])).await;
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    a_while(&world).await;
    world.agent.take().unwrap().stop().await;
    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&one)])).await;
    execute(b, &bulk).await;
    bulk_in(b, id(&bulk), &["running"]).await;
    let transfer = items(b, &bulk).await[0]["transfer_id"].clone();
    let cancelled = b
        .post(&format!("/api/transfers/{transfer}/cancel"), None)
        .await;
    assert!(cancelled.status.is_success(), "{}", cancelled.body);
    let page = restorable(b, &mirror, "").await;
    let why = page["restorable"][0]["why_not"].as_str().unwrap();
    assert!(why.contains("being removed"), "{page}");
    back(&mut world, &mirror).await;
    let again = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    assert_eq!(by_id(&again), by_id(&one));
    restore(&mut world.browser, &mirror, json!([by_id(&one)])).await;
    mirror.in_step(&state).await;
    assert_eq!(hashes(&world.root), source);
    assert_eq!(files(&mirror.root), own);

    // What was trashed by a job planned when nothing restores it goes.
    remove(&mut world.browser, ids[1]).await;
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    a_while(&world).await;
    let dry = EmptyTrash::default();
    let emptying = trash::empty(&state, mirror.id, &dry, None).await.unwrap();
    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&one)])).await;
    let reason = items(b, &bulk).await[0]["reason"].clone();
    assert!(
        reason
            .as_str()
            .unwrap()
            .contains(&format!("Job {}", emptying.job_id)),
        "{reason}"
    );
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_isnt_a_restore_is_refused(pool: PgPool) {
    let mut world = bulk_jobs::world(&pool, "restore-refused", 1).await;
    let mirror = Mirror::new(
        &mut world.browser,
        world.agent_id,
        world.scratch.0.join("other"),
        (world.library_id, world.root.clone()),
    )
    .await;
    let holding = *world.holdings.first_key_value().unwrap().1;
    let b = &mut world.browser;
    let of = |library: i64| format!("/api/media-libraries/{library}/restores");
    let one = json!({"holding_id": holding});
    let bad = [
        json!({"items": []}),
        json!({"items": [{}]}),
        json!({"items": [{"holding_id": 1, "removed_holding_id": 1}]}),
        json!({"items": [{"removed_holding_id": 1, "files": ["a"]}]}),
        json!({"items": [one, one]}),
        json!({"items": [{"holding_id": 999_999}]}),
        json!({"items": [{"removed_holding_id": 999_999}]}),
    ];
    for body in bad {
        let response = b.post(&of(mirror.id), Some(body.clone())).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{body}");
    }
    let items = json!({"items": [one]});
    let follows_none = b.post(&of(world.library_id), Some(items.clone())).await;
    assert_eq!(follows_none.status, StatusCode::CONFLICT);
    let none = b.post(&of(999_999), Some(items)).await;
    assert_eq!(none.status, StatusCode::NOT_FOUND);
    let uri = format!("/api/media-libraries/{}/restorable", world.library_id);
    assert_eq!(b.get(&uri).await.status, StatusCode::CONFLICT);
    let uri = "/api/releases/999999/restorable";
    assert_eq!(b.get(uri).await.status, StatusCode::NOT_FOUND);
    // Not by the other bulk jobs' door.
    let body = json!({"action": "restore", "holding_ids": [holding]});
    let uri = format!("/api/media-libraries/{}/bulk-jobs", world.library_id);
    let refused = status(b.post(&uri, Some(body)).await, StatusCode::BAD_REQUEST);
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("from its Mirror")
    );
    world.agent.take().unwrap().stop().await;
}

/// Between two Agents: the line breaks half way through a file, and each
/// Agent goes away in turn.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn from_another_agent_it_comes_back_though_it_is_cut_off(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror, mut far) = apart(&pool, "restore-apart", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio = [long(300_000, 3), long(200_000, 5)];
    let audio: Vec<&[u8]> = audio.iter().map(Vec::as_slice).collect();
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world.settle().await;
    mirror.in_step(&state).await;
    let before = hashes(&source.1);
    let own = files(&mirror.root);
    let ids = is_of(&pool, source.0).await;
    let holding_id = id(&world.holdings(album.release_id).await[0]);

    remove(&mut world.browser, holding_id).await;
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    world.settle().await;
    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!([by_id(&one)])).await;
    far.line.break_after(100_000);
    execute(b, &bulk).await;
    far.line.has_broken().await;
    let page = restorable(b, &mirror, "").await;
    assert_eq!(page["restorable"][0]["transfer_state"], "copying", "{page}");
    // The near one goes away too, and then both come back.
    near_away(&mut world).await;
    far.line.mend();
    tokio::time::sleep(Duration::from_millis(300)).await;
    near(&mut world, None).await;
    let done = bulk_in(&mut world.browser, id(&bulk), &["finished"]).await;
    assert_eq!(done["counts"]["succeeded"], 1, "{done}");
    world.settle().await;
    mirror.in_step(&state).await;
    assert_eq!(hashes(&source.1), before);
    assert_eq!(is_of(&pool, source.0).await, ids);
    // Nothing went the other way: these are the files it had.
    assert_eq!(files(&mirror.root), own);
    mirrors_apart::nothing_left(&world, &mirror);

    // And a damaged file, whose bad version is kept: at the Mirror's highest
    // speed (300 kB at 2 Mbit/s are more than a second), and outside its
    // hours.
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let mut limited = mirrors::settings(&world.get(&uri).await);
    limited["follows"] = json!({
        "kind": "mirror", "source_media_library_id": source.0,
        "max_mbit_per_second": 2, "copying_hours": {"from": 22, "to": 6},
    });
    status(world.browser.put(&uri, limited).await, StatusCode::OK);
    let noon = chrono::Local
        .with_ymd_and_hms(2027, 1, 12, 12, 0, 0)
        .unwrap();
    state.following.set_time(noon.with_timezone(&chrono::Utc));
    let path = before.keys().find(|path| path.ends_with(".flac")).unwrap();
    let bad = damage(&source.1.join(path));
    let holding_id = id(&world.holdings(album.release_id).await[0]);
    let verify = format!("/api/holdings/{holding_id}/verify");
    status(
        world.browser.post(&verify, None).await,
        StatusCode::ACCEPTED,
    );
    world.settle().await;
    let one = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    assert_eq!(one["holding_id"], holding_id);
    let began = tokio::time::Instant::now();
    restore(&mut world.browser, &mirror, json!([by_id(&one)])).await;
    let took = began.elapsed();
    let least = std::fs::metadata(source.1.join(path)).unwrap().len() as f64 / 250_000.0;
    assert!(took.as_secs_f64() > least / 2.0, "{took:?} of {least} s");
    assert_eq!(hashes(&source.1), before);
    let (_, bin) = holdings::World::tree(&source.1);
    let kept: BTreeSet<Vec<u8>> = bin
        .iter()
        .map(|path| std::fs::read(source.1.join(path)).unwrap())
        .collect();
    assert!(kept.contains(&bad));
    status(
        world.browser.post(&verify, None).await,
        StatusCode::ACCEPTED,
    );
    world.settle().await;
    let found = found(&pool, source.0).await;
    assert!(
        found.values().all(|it| it.as_deref() == Some("intact")),
        "{found:?}"
    );
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), own);
    mirrors_apart::nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

/// Of two albums being restored one is there again when the Mirror's Agent
/// loses its line, and the Bulk job is stopped: that one stays, and nothing
/// is left of the other, which can be restored later.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn stopping_a_restore_part_way_keeps_what_is_back(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror, mut far) = apart(&pool, "restore-stopped", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let mut lost = Vec::new();
    for (title, size, seed) in [("One", 20_000, 3), ("Two", 400_000, 5)] {
        let album = catalogue(&mut world.browser, title).await;
        let audio = long(size, seed);
        world
            .rip(&staged(
                album.discs[0],
                &source,
                &[&audio],
                Verdict::Accurate,
            ))
            .await;
        world.settle().await;
        lost.push(id(&world.holdings(album.release_id).await[0]));
    }
    mirror.in_step(&state).await;
    let before = hashes(&source.1);
    let own = files(&mirror.root);
    let mut wanted = Vec::new();
    for (at, holding_id) in lost.into_iter().enumerate() {
        remove(&mut world.browser, holding_id).await;
        let all = can_restore(&mut world.browser, &mirror, at + 1).await;
        let new = all.iter().map(by_id).find(|one| !wanted.contains(one));
        wanted.push(new.unwrap());
        world.settle().await;
    }
    mirror.in_step(&state).await;

    let b = &mut world.browser;
    let bulk = planned(b, &mirror, json!(wanted)).await;
    // Past the first album, and part way through the second's audio.
    far.line.break_after(250_000);
    execute(b, &bulk).await;
    far.line.has_broken().await;
    for _ in 0..500 {
        if items(b, &bulk).await[0]["transfer_state"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let part_way = items(b, &bulk).await;
    assert_eq!(part_way[0]["transfer_state"], "succeeded", "{part_way:?}");
    assert_eq!(part_way[1]["transfer_state"], "copying", "{part_way:?}");

    let uri = format!("/api/bulk-jobs/{}/cancel", id(&bulk));
    let stopped = status(b.post(&uri, None).await, StatusCode::OK);
    assert_eq!(stopped["state"], "cancelled", "{stopped}");
    assert_eq!(stopped["stopped_by"], "user", "{stopped}");
    let counts = &stopped["counts"];
    assert_eq!(counts["succeeded"], 1, "{stopped}");
    assert_eq!(counts["cancelled"], 1, "{stopped}");
    assert_eq!(counts["failed"], 0, "{stopped}");
    let ended = items(b, &bulk).await;
    assert_eq!(ended[1]["transfer_state"], "cancelled", "{ended:?}");
    assert_eq!(ended[1]["stopped_by"], "user", "{ended:?}");
    status(b.post(&uri, None).await, StatusCode::CONFLICT);

    far.line.mend();
    world.settle().await;
    mirror.in_step(&state).await;
    let back = hashes(&source.1);
    assert!(!back.is_empty() && back.len() < before.len(), "{back:?}");
    assert!(back.iter().all(|(path, hash)| before[path] == *hash));
    mirrors_apart::nothing_left(&world, &mirror);
    let again = can_restore(&mut world.browser, &mirror, 1).await.remove(0);
    assert_eq!(by_id(&again), wanted[1]);
    restore(&mut world.browser, &mirror, json!([wanted[1]])).await;
    world.settle().await;
    mirror.in_step(&state).await;
    assert_eq!(hashes(&source.1), before);
    assert_eq!(files(&mirror.root), own);
    mirrors_apart::nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}
