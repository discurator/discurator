//! Following a library with a folder that has files already (#1176): the dry
//! run says what would become of them, nothing changes before an Administrator
//! confirms it, and only what is missing is copied after. For a Mirror made
//! in such a folder, and for an ordinary library that starts to follow. With
//! real Agents, on one machine and on two.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::fixtures::library;
use discurator_protocol::{
    AgentMessage, FEATURE_MIRRORS, FileHashes, Hello, Job, JobFinished, JobOutcome, JobProgress,
    Operation, OperationOutcome, ScanBatch, ScanSummary, ScannedFile, Sha256,
};
use discurator_server::following;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{self, World, bulk_in, id, status},
    large_removals::{confirm as confirm_found, get, scan},
    mirrors::{Mirror, PACE, files, settings, trash},
    mirrors_apart::Far,
    support::{Browser, agent::TestAgent},
};

/// A library of `albums` albums, and the folder for its Mirror.
async fn world(pool: &PgPool, name: &str, albums: usize) -> (World, PathBuf) {
    let world = bulk_jobs::world(pool, name, albums).await;
    following::start_checking(world.server.state.clone(), PACE);
    let other = world.scratch.0.join("other");
    (world, other)
}

fn copy_all(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let to = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_all(&entry.path(), &to);
        } else {
            std::fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn put(root: &Path, path: &str, content: &str) {
    let at = root.join(path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, content).unwrap();
}

fn uri(library_id: i64) -> String {
    format!("/api/media-libraries/{library_id}/follow-dry-run")
}

/// The library's dry run, once it is in `state`.
async fn dry_run(browser: &mut Browser, library_id: i64, state: &str) -> Value {
    let mut last = Value::Null;
    for _ in 0..1500 {
        last = status(browser.get(&uri(library_id)).await, StatusCode::OK);
        if last["state"] == state {
            return last;
        }
        assert_ne!(last["state"], "failed", "{last}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the dry run never got to {state}: {last}");
}

/// Confirm the dry run `shown`.
async fn confirm(browser: &mut Browser, shown: &Value) {
    let uri = format!(
        "{}/confirm",
        uri(shown["media_library_id"].as_i64().unwrap())
    );
    let confirmed = status(
        browser
            .post(&uri, Some(json!({"revision": shown["revision"]})))
            .await,
        StatusCode::ACCEPTED,
    );
    assert!(
        ["confirming", "started"].contains(&confirmed["state"].as_str().unwrap()),
        "{confirmed}"
    );
}

/// What would become of each file, as `kind path [< from]`, by path.
async fn told(browser: &mut Browser, library_id: i64) -> Vec<String> {
    let page = status(
        browser
            .get(&format!("{}/files?limit=500", uri(library_id)))
            .await,
        StatusCode::OK,
    );
    let files = page["files"].as_array().unwrap();
    assert_eq!(page["total"], files.len(), "{page}");
    files
        .iter()
        .map(|file| {
            let mut told = format!(
                "{} {}",
                file["kind"].as_str().unwrap(),
                file["path"].as_str().unwrap()
            );
            if let Some(from) = file["from_path"].as_str() {
                told.push_str(&format!(" < {from}"));
            }
            told
        })
        .collect()
}

/// How many files the jobs in the library copied, on one Agent.
async fn copied(world: &World, library_id: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM jobs j, jsonb_array_elements(j.operations) o
         WHERE j.media_library_id = $1 AND o->>'op' = 'place_copy'",
    )
    .bind(library_id)
    .fetch_one(&world.server.state.db)
    .await
    .unwrap()
}

fn album(index: usize) -> String {
    library::many_folder(index)
}

/// The files but those `left` alone, by path.
fn without(mut files: BTreeMap<String, (String, u64)>, left: &[&str]) -> BTreeMap<String, String> {
    for path in left {
        assert!(files.remove(*path).is_some(), "{path} is gone");
    }
    files
        .into_iter()
        .map(|(path, (hash, _))| (path, hash))
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_complete_copy_is_taken_over_with_nothing_copied(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-complete", 6).await;
    copy_all(&world.root, &other);
    let before = files(&other);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, other.clone(), source).await;

    let shown = dry_run(&mut world.browser, mirror.id, "waiting").await;
    let bytes: u64 = before
        .keys()
        .map(|path| std::fs::metadata(other.join(path)).unwrap().len())
        .sum();
    let all = json!({"files": before.len(), "bytes": bytes});
    let none = json!({"files": 0, "bytes": 0});
    assert_eq!(shown["read"], all, "{shown}");
    assert_eq!(shown["total"], all, "{shown}");
    assert_eq!(shown["new_library"], true);
    assert_eq!(
        shown["summary"],
        json!({"kept": all, "moved": none, "copied": none, "replaced": none,
               "left_alone": none, "removed_holdings": 0, "removed": none, "trashed": none,
               "unread_files": 0})
    );
    let library = get(&mut world, &format!("/api/media-libraries/{}", mirror.id)).await;
    assert_eq!(library["follow_dry_run"], "waiting");
    assert_eq!(library["follows"]["held_back"], "dry_run", "{library}");
    assert_eq!(library["holding_count"], 0);

    // It stays so however often it is looked at, and isn't moved meanwhile.
    let try_again = format!("/api/media-libraries/{}/try-again", mirror.id);
    status(
        world.browser.post(&try_again, None).await,
        StatusCode::ACCEPTED,
    );
    let mut moved = settings(&library);
    moved["root_path"] = json!(world.scratch.0.join("other/deeper").to_str().unwrap());
    let library_uri = format!("/api/media-libraries/{}", mirror.id);
    status(
        world.browser.put(&library_uri, moved).await,
        StatusCode::CONFLICT,
    );
    // One page after the other, and one kind.
    let page = get(
        &mut world,
        &format!("{}/files?kind=kept&limit=5&offset=10", uri(mirror.id)),
    )
    .await;
    assert_eq!(page["total"], before.len());
    assert_eq!(page["files"].as_array().unwrap().len(), 2, "{page}");
    let page = get(&mut world, &format!("{}/files?kind=copied", uri(mirror.id))).await;
    assert_eq!(page, json!({"files": [], "total": 0}));
    // Not another answer than the one shown.
    let other_answer = json!({"revision": shown["revision"].as_i64().unwrap() + 1});
    let confirm_uri = format!("{}/confirm", uri(mirror.id));
    status(
        world.browser.post(&confirm_uri, Some(other_answer)).await,
        StatusCode::CONFLICT,
    );
    assert_eq!(files(&other), before);
    assert_eq!(
        dry_run(&mut world.browser, mirror.id, "waiting").await["revision"],
        shown["revision"]
    );

    confirm(&mut world.browser, &shown).await;
    dry_run(&mut world.browser, mirror.id, "started").await;
    mirror.in_step(&world.server.state).await;
    // The very same files, inode for inode.
    assert_eq!(files(&other), before);
    assert_eq!(copied(&world, mirror.id).await, 0);
    let library = get(&mut world, &library_uri).await;
    assert_eq!(library["follow_dry_run"], Value::Null);
    assert_eq!(library["holding_count"], 6);
    // There is nothing to confirm or to cancel any longer.
    status(
        world
            .browser
            .post(&confirm_uri, Some(json!({"revision": shown["revision"]})))
            .await,
        StatusCode::CONFLICT,
    );
    status(
        world.browser.delete(&uri(mirror.id)).await,
        StatusCode::CONFLICT,
    );
}

/// Make of `root`, a copy of the library's 7 albums, one that isn't.
fn disorder(root: &Path) {
    let at = |path: &str| root.join(path);
    // Album 1 is elsewhere; album 2 missing.
    std::fs::rename(at(&album(1)), at("Renamed")).unwrap();
    std::fs::remove_dir_all(at(&album(2))).unwrap();
    // In album 3 a track is something else; album 4 has other tags, and lies
    // elsewhere too.
    put(
        root,
        &format!("{}/01 - Track 1.flac", album(3)),
        "not music",
    );
    std::fs::remove_dir_all(at(&album(4))).unwrap();
    library::album(root, "Retagged", ("Album 00004", "Someone", "1901"), 2, 4);
    // In album 5 the right track is under another name, and another file
    // under its name.
    let right = at(&format!("{}/02 - Track 2.flac", album(5)));
    std::fs::rename(&right, at(&format!("{}/second.flac", album(5)))).unwrap();
    std::fs::write(&right, "in the way").unwrap();
    // What the source knows nothing of.
    put(root, "notes.txt", "mine");
    put(root, &format!("{}/scan.png", album(0)), "a page");
    library::album(root, "Mine/Demo", ("Demo", "Me", "2001"), 1, 50);
    library::album(
        root,
        &format!("{} twice", album(6)),
        ("Album 00006", "Artist 0001", "1976"),
        2,
        6,
    );
}

const LEFT: [&str; 5] = [
    "Artist 0000/Album 00000/scan.png",
    "Artist 0001/Album 00006 twice/01 - Track 1.flac",
    "Artist 0001/Album 00006 twice/02 - Track 2.flac",
    "Mine/Demo/01 - Track 1.flac",
    "notes.txt",
];

fn disordered() -> Vec<String> {
    let track =
        |index: usize, track: usize| format!("{}/{track:02} - Track {track}.flac", album(index));
    let mut told = vec![
        format!("kept {}", track(0, 1)),
        format!("kept {}", track(0, 2)),
        format!("left_alone {}", LEFT[0]),
        format!("moved {} < Renamed/01 - Track 1.flac", track(1, 1)),
        format!("moved {} < Renamed/02 - Track 2.flac", track(1, 2)),
        format!("copied {}", track(2, 1)),
        format!("copied {}", track(2, 2)),
        format!("replaced {}", track(3, 1)),
        format!("kept {}", track(3, 2)),
        format!("replaced {} < Retagged/01 - Track 1.flac", track(4, 1)),
        format!("replaced {} < Retagged/02 - Track 2.flac", track(4, 2)),
        format!("kept {}", track(5, 1)),
        format!("replaced {}", track(5, 2)),
        format!("moved {} < {}/second.flac", track(5, 2), album(5)),
        format!("kept {}", track(6, 1)),
        format!("kept {}", track(6, 2)),
    ];
    told.extend(LEFT[1..].iter().map(|path| format!("left_alone {path}")));
    told.sort_by_key(|line| line.split_once(' ').unwrap().1.to_owned());
    told
}

/// The disordered files that go to the trash.
fn trashed() -> Vec<String> {
    vec![
        format!("{}/01 - Track 1.flac", album(3)),
        format!("{}/01 - Track 1.flac", album(4)),
        format!("{}/02 - Track 2.flac", album(4)),
        format!("{}/02 - Track 2.flac", album(5)),
    ]
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_is_there_is_sorted_out_and_only_the_rest_copied(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-partial", 7).await;
    copy_all(&world.root, &other);
    disorder(&other);
    let before = files(&other);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, other.clone(), source).await;
    let shown = dry_run(&mut world.browser, mirror.id, "waiting").await;
    let mut lines = told(&mut world.browser, mirror.id).await;
    lines.sort_by_key(|line| line.split_once(' ').unwrap().1.to_owned());
    assert_eq!(lines, disordered());
    let summary = &shown["summary"];
    for (kind, count) in [
        ("kept", 6),
        ("moved", 3),
        ("copied", 2),
        ("replaced", 4),
        ("left_alone", 5),
        ("removed", 0),
        ("trashed", 4),
    ] {
        assert_eq!(summary[kind]["files"], count, "{kind}: {summary}");
    }
    assert_eq!(
        files(&other),
        before,
        "nothing changes before it is confirmed"
    );
    // Several kinds, and only those with some text in either path.
    for (query, count) in [
        ("kind=copied&kind=replaced", 6),
        ("q=RETAGGED", 2),
        ("q=r%C3%A9tagged/01", 1),
        ("q=retagged&kind=copied", 0),
        ("q=retagged&kind=copied&kind=replaced&limit=1", 2),
        ("q=%25", 0),
        ("q=%20", 20),
    ] {
        let page = get(&mut world, &format!("{}/files?{query}", uri(mirror.id))).await;
        assert_eq!(page["total"], count, "{query}: {page}");
    }

    confirm(&mut world.browser, &shown).await;
    dry_run(&mut world.browser, mirror.id, "started").await;
    mirror.settled(&world.server.state, 0).await;
    let after = files(&other);
    assert_eq!(
        without(after.clone(), &LEFT),
        without(files(&world.root), &[])
    );
    for path in LEFT {
        assert_eq!(after[path], before[path], "{path} was touched");
    }
    assert_eq!(trash(&other), trashed());
    // Two missing, one replaced, two with other tags.
    assert_eq!(copied(&world, mirror.id).await, 5);
    let moved = format!("{}/01 - Track 1.flac", album(1));
    assert_eq!(after[&moved], before["Renamed/01 - Track 1.flac"]);
    assert!(!other.join("Renamed").exists());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn cancelling_changes_nothing(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-cancel", 3).await;
    copy_all(&world.root, &other);
    std::fs::rename(other.join(album(0)), other.join("Renamed")).unwrap();
    let before = files(&other);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, other.clone(), source).await;
    dry_run(&mut world.browser, mirror.id, "waiting").await;
    status(
        world.browser.delete(&uri(mirror.id)).await,
        StatusCode::NO_CONTENT,
    );
    let library = format!("/api/media-libraries/{}", mirror.id);
    status(world.browser.get(&library).await, StatusCode::NOT_FOUND);
    assert_eq!(files(&other), before);

    // An ordinary one is still there, as it was.
    let own = world.library("Shelf", world.agent_id, &other).await;
    let library = format!("/api/media-libraries/{own}");
    let was = get(&mut world, &library).await;
    let follow = json!({"kind": "mirror", "source_media_library_id": world.library_id});
    status(
        world.browser.post(&uri(own), Some(follow.clone())).await,
        StatusCode::CREATED,
    );
    dry_run(&mut world.browser, own, "waiting").await;
    let now = get(&mut world, &library).await;
    assert_eq!(now["follow_dry_run"], "waiting");
    assert_eq!(now["follows"], Value::Null);
    status(
        world.browser.delete(&uri(own)).await,
        StatusCode::NO_CONTENT,
    );
    let mut now = get(&mut world, &library).await;
    assert_eq!(now["follow_dry_run"], Value::Null);
    // Its last Scan and the like aside.
    now["trash_size"] = was["trash_size"].clone();
    assert_eq!(now, was);
    status(world.browser.get(&uri(own)).await, StatusCode::NOT_FOUND);
    assert_eq!(files(&other), before);
}

/// A Scan of the library `library_id`, and all it finds confirmed.
async fn take_in(world: &mut World, library_id: i64) {
    let source = std::mem::replace(&mut world.library_id, library_id);
    scan(world).await;
    confirm_found(world).await;
    world.library_id = source;
}

async fn no_jobs(world: &World) {
    for _ in 0..1500 {
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE state IN ('planned', 'queued', 'running'))",
        )
        .fetch_one(&world.server.state.db)
        .await
        .unwrap();
        if !busy {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the jobs never end");
}

/// Refused with 409 for a reason that says `why`.
async fn refused(world: &mut World, library_id: i64, follow: &Value, why: &str) {
    let refused = status(
        world
            .browser
            .post(&uri(library_id), Some(follow.clone()))
            .await,
        StatusCode::CONFLICT,
    );
    let message = refused["message"]
        .as_str()
        .unwrap_or_else(|| panic!("{refused}"));
    assert!(message.contains(why), "{message:?} doesn't say {why:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_ordinary_library_starts_to_follow(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-ordinary", 7).await;
    copy_all(&world.root, &other);
    disorder(&other);
    // 12 the source hasn't got: more than may go without being asked about.
    for index in 0..12 {
        library::album(
            &other,
            &format!("Only/{index}"),
            (&format!("Only {index}"), "One", "2002"),
            1,
            20 + index,
        );
    }
    let own = world.library("Shelf", world.agent_id, &other).await;
    take_in(&mut world, own).await;
    no_jobs(&world).await;
    let library = format!("/api/media-libraries/{own}");
    let was = get(&mut world, &library).await;
    // Disordered, 9 albums: 0, 1, 3, 4, 5, 6 and its double, and the demo;
    // album 3 and 5 with the track that is left.
    assert_eq!(was["holding_count"], 8 + 12, "{was}");
    let before = files(&other);
    let follow = json!({"kind": "mirror", "source_media_library_id": world.library_id});

    // Not while something is under way in it.
    let collection = status(
        world
            .browser
            .post("/api/collections", Some(json!({"name": "Ours"})))
            .await,
        StatusCode::CREATED,
    );
    sqlx::query("UPDATE collections SET default_media_library_id = $1 WHERE id = $2")
        .bind(own)
        .bind(collection["id"].as_i64().unwrap())
        .execute(&pool)
        .await
        .unwrap();
    refused(&mut world, own, &follow, "default Media library").await;
    sqlx::query("UPDATE collections SET default_media_library_id = NULL")
        .execute(&pool)
        .await
        .unwrap();
    let job = status(
        world
            .browser
            .post(
                "/api/jobs",
                Some(json!({"media_library_id": own,
                            "steps": [{"op": "mkdir", "path": "New"}]})),
            )
            .await,
        StatusCode::CREATED,
    );
    refused(&mut world, own, &follow, &format!("Job {}", id(&job))).await;
    let cancel = format!("/api/jobs/{}/cancel", id(&job));
    world.browser.post(&cancel, None).await;
    // Nor a library that others follow, nor without saying what.
    let source_id = world.library_id;
    status(
        world.browser.post(&uri(own), None).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    let itself = json!({"kind": "mirror", "source_media_library_id": own});
    status(
        world.browser.post(&uri(own), Some(itself)).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );

    let started = status(
        world.browser.post(&uri(own), Some(follow.clone())).await,
        StatusCode::CREATED,
    );
    assert_eq!(started["new_library"], false);
    let shown = dry_run(&mut world.browser, own, "waiting").await;
    let summary = &shown["summary"];
    // The double of album 6 and the demo go too, being Holdings.
    assert_eq!(summary["removed_holdings"], 14, "{summary}");
    assert_eq!(summary["removed"]["files"], 15, "{summary}");
    assert_eq!(summary["left_alone"]["files"], 2, "{summary}");
    assert_eq!(summary["kept"]["files"], 6, "{summary}");
    let gone = get(&mut world, &format!("{}/holdings?limit=3", uri(own))).await;
    assert_eq!(gone["total"], 14);
    assert_eq!(gone["removals"].as_array().unwrap().len(), 3);
    assert_eq!(gone["removals"][2]["folder"], "Only/0", "{gone}");
    assert_eq!(gone["removals"][2]["files"], 1);

    // It is an ordinary one still, and what is under way there now keeps it
    // from starting.
    let job = status(
        world
            .browser
            .post(
                "/api/jobs",
                Some(json!({"media_library_id": own,
                            "steps": [{"op": "mkdir", "path": "New"}]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let confirm_uri = format!("{}/confirm", uri(own));
    status(
        world
            .browser
            .post(&confirm_uri, Some(json!({"revision": shown["revision"]})))
            .await,
        StatusCode::CONFLICT,
    );
    let cancel = format!("/api/jobs/{}/cancel", id(&job));
    world.browser.post(&cancel, None).await;
    assert_eq!(files(&other), before);

    confirm(&mut world.browser, &shown).await;
    dry_run(&mut world.browser, own, "started").await;
    let mirror = Mirror {
        id: own,
        root: other.clone(),
        source: (source_id, world.root.clone()),
    };
    mirror.settled(&world.server.state, 0).await;
    let left = [LEFT[0], LEFT[4]];
    let after = files(&other);
    assert_eq!(
        without(after.clone(), &left),
        without(files(&world.root), &[])
    );
    for path in left {
        assert_eq!(after[path], before[path], "{path} was touched");
    }
    let now = get(&mut world, &library).await;
    assert_eq!(now["follows"]["state"], "in_step", "{now}");
    assert_eq!(now["follows"]["paused"], Value::Null);
    assert_eq!(now["holding_count"], 7);
    assert_eq!(now["trash_retention_days"], 30);
    assert_eq!(now["verify_schedule"]["every"], "monthly", "{now}");
    // Its own naming is kept, and its source's is what it goes by.
    let kept: String =
        sqlx::query_scalar("SELECT folder_pattern FROM media_libraries WHERE id = $1")
            .bind(own)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(kept, was["folder_pattern"].as_str().unwrap());
    let mut expected = trashed();
    expected.extend((0..12).map(|index| format!("Only/{index}/01 - Track 1.flac")));
    expected.extend(LEFT[1..4].iter().map(|path| (*path).to_owned()));
    expected.sort();
    assert_eq!(trash(&other), expected);
    let removed: i64 = sqlx::query_scalar("SELECT count(*) FROM removed_holdings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(removed, 14);
    assert_eq!(copied(&world, own).await, 5);
    // The change is the Administrator's who confirmed it.
    let (user, fields): (Option<i64>, Value) = sqlx::query_as(
        "SELECT s.user_id, c.fields FROM changes c JOIN change_sets s ON s.id = c.change_set_id
         WHERE c.object = 'media_library' AND c.object_id = $1 ORDER BY c.id DESC LIMIT 1",
    )
    .bind(own)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(user.is_some());
    assert!(fields.to_string().contains("mirror"), "{fields}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_changed_since_is_worked_out_again(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-changed", 4).await;
    copy_all(&world.root, &other);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, other.clone(), source).await;
    let first = dry_run(&mut world.browser, mirror.id, "waiting").await;
    // A file changed in the folder.
    put(
        &other,
        &format!("{}/01 - Track 1.flac", album(0)),
        "changed",
    );
    confirm(&mut world.browser, &first).await;
    let mut second = Value::Null;
    for _ in 0..1500 {
        second = dry_run(&mut world.browser, mirror.id, "waiting").await;
        if second["revision"] != first["revision"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(second["changed"], "folder", "{second}");
    assert_eq!(second["confirmed_by"], Value::Null);
    assert_eq!(second["summary"]["replaced"]["files"], 1, "{second}");
    assert_eq!(second["summary"]["kept"]["files"], 7);

    // The source renames an album.
    let bulk = world.bulk(&[world.holding(1)], "leave").await;
    bulk_in(&mut world.browser, id(&bulk), &["planned"]).await;
    let execute = format!("/api/bulk-jobs/{}/execute", id(&bulk));
    status(
        world.browser.post(&execute, None).await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, id(&bulk), &["finished"]).await;
    let before = files(&other);
    confirm(&mut world.browser, &second).await;
    let mut third = Value::Null;
    for _ in 0..1500 {
        third = dry_run(&mut world.browser, mirror.id, "waiting").await;
        if third["revision"] != second["revision"] {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(third["changed"], "source", "{third}");
    assert_eq!(third["summary"]["moved"]["files"], 2, "{third}");
    assert_eq!(files(&other), before);

    confirm(&mut world.browser, &third).await;
    mirror.in_step(&world.server.state).await;
    assert_eq!(trash(&other), [format!("{}/01 - Track 1.flac", album(0))]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn on_another_agent_nothing_that_is_there_is_sent(pool: PgPool) {
    let (mut world, _) = world(&pool, "follow-apart", 7).await;
    let away = world.scratch.0.join("away");
    let mut far = Far::new(&world.server, away.clone()).await;
    copy_all(&world.root, &away);
    disorder(&away);
    let before = files(&away);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, far.agent_id, away.clone(), source).await;
    let shown = dry_run(&mut world.browser, mirror.id, "waiting").await;
    let summary = &shown["summary"];
    let (copied, replaced) = (&summary["copied"], &summary["replaced"]);
    assert_eq!(
        (&copied["files"], &replaced["files"]),
        (&json!(2), &json!(4))
    );
    // What is sent for the two that differ only in tags is less than they.
    let page = get(
        &mut world,
        &format!("{}/files?kind=replaced", uri(mirror.id)),
    )
    .await;
    let retagged: Vec<&Value> = page["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| !file["from_path"].is_null())
        .collect();
    assert_eq!(retagged.len(), 2);
    for file in &retagged {
        assert!(file["bytes"].as_i64() < file["size"].as_i64(), "{file}");
    }
    confirm(&mut world.browser, &shown).await;
    dry_run(&mut world.browser, mirror.id, "started").await;
    mirror.settled(&world.server.state, 0).await;
    let after = files(&away);
    assert_eq!(
        without(after.clone(), &LEFT),
        without(files(&world.root), &[])
    );
    for path in LEFT {
        assert_eq!(after[path], before[path], "{path} was touched");
    }
    assert_eq!(trash(&away), trashed());
    let sent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
         WHERE t.kind = 'follow'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sent, 5);
    far.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_read_that_is_cut_off_goes_on_where_it_was(pool: PgPool) {
    let (mut world, _) = world(&pool, "follow-cut", 2).await;
    let away = world.scratch.0.join("away");
    let mut far = Far::new(&world.server, away.clone()).await;
    // Several batches.
    copy_all(&world.root, &away);
    for index in 0..1500 {
        put(
            &away,
            &format!("Mine/{:02}/{index:04}.txt", index % 40),
            &format!("{index}"),
        );
    }
    let source = (world.library_id, world.root.clone());
    far.line.break_after(200_000);
    let mirror = Mirror::new(&mut world.browser, far.agent_id, away.clone(), source).await;
    far.line.has_broken().await;
    // How far it got is told meanwhile.
    let mut part = Value::Null;
    for _ in 0..500 {
        part = get(&mut world, &uri(mirror.id)).await;
        if part["job_id"].is_null() || part["read"]["files"].as_i64() > Some(0) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(part["state"], "reading", "{part}");
    assert_eq!(part["total"]["files"], 1504, "{part}");
    let read = part["read"]["files"].as_i64().unwrap();
    assert!(0 < read && read < 1504, "{part}");
    // The Agent stops, and is started again.
    far.stop().await;
    far.line.mend();
    far.start(&world.server).await;
    let shown = dry_run(&mut world.browser, mirror.id, "waiting").await;
    assert_eq!(shown["read"], shown["total"]);
    assert_eq!(shown["summary"]["left_alone"]["files"], 1500);
    assert_eq!(shown["summary"]["kept"]["files"], 4);
    // It read none of them twice: the last job read only the rest.
    let (jobs, rest): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM jobs WHERE kind = 'follow_dry_run'),
                (SELECT (r.outcome #>> '{scanned,files}')::bigint
                 FROM jobs j JOIN job_results r ON r.job_id = j.id
                 WHERE j.kind = 'follow_dry_run' ORDER BY j.id DESC LIMIT 1)",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(jobs >= 3, "{jobs}");
    assert!(rest <= 1504 - read, "{rest} of 1504 after {read}");
    confirm(&mut world.browser, &shown).await;
    dry_run(&mut world.browser, mirror.id, "started").await;
    mirror.settled(&world.server.state, 0).await;
    assert_eq!(files(&away).len(), 1504);
    far.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_failed_read_says_why_and_is_started_again(pool: PgPool) {
    let (mut world, other) = world(&pool, "follow-failed", 2).await;
    copy_all(&world.root, &other);
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, other.clone(), source).await;
    dry_run(&mut world.browser, mirror.id, "waiting").await;
    // Its job is cancelled by hand. (The Agent is away, so it has time to be.)
    let agent = world.agent.take().unwrap();
    agent.stop().await;
    let again = status(
        world.browser.post(&uri(mirror.id), None).await,
        StatusCode::CREATED,
    );
    assert_eq!(again["state"], "reading", "{again}");
    assert_eq!(again["revision"], Value::Null);
    let cancel = format!("/api/jobs/{}/cancel", again["job_id"]);
    status(world.browser.post(&cancel, None).await, StatusCode::OK);
    let failed = get(&mut world, &uri(mirror.id)).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    assert_eq!(failed["error"], "its Job was stopped");
    // A library that isn't the one it was made to follow.
    let other_source = json!({"kind": "mirror", "source_media_library_id": mirror.id});
    status(
        world
            .browser
            .post(&uri(mirror.id), Some(other_source))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    status(
        world.browser.post(&uri(mirror.id), None).await,
        StatusCode::CREATED,
    );
    // The library is deleted while its folder is to be read.
    status(
        world
            .browser
            .delete(&format!("/api/media-libraries/{}", mirror.id))
            .await,
        StatusCode::NO_CONTENT,
    );
    no_jobs(&world).await;
    assert_eq!(files(&other).len(), 4);
}

async fn end(agent: &mut TestAgent, job: &Job, outcome: OperationOutcome, ended: JobOutcome) {
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: job.job_id,
            operation: 0,
            outcome,
        }))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: job.job_id,
            outcome: ended,
        }))
        .await;
}

/// An Agent that is stopped while it reads (upgraded, say) ends its job
/// itself, as cancelled: the read isn't over, and goes on when it is back.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn stopping_the_agent_doesnt_end_the_read(pool: PgPool) {
    let (mut world, _) = world(&pool, "follow-stopped", 1).await;
    let away = world.scratch.0.join("away");
    let mut far = Far::new(&world.server, away.clone()).await;
    // It told the server its root; this one takes its place.
    far.stop().await;
    let mut agent = world.server.open(Some(&far.token)).await.unwrap();
    let hello = Hello::new("0.0.0-test").with_features(&[FEATURE_MIRRORS]);
    agent.send(&AgentMessage::Hello(hello)).await;
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, far.agent_id, away, source).await;

    let sha = |of: &str| Sha256::from_hex(&of.repeat(32)).unwrap();
    let listing = agent.take_job().await;
    let there = ScanSummary {
        files: 2,
        bytes: 20,
        listing: Some(sha("ab")),
    };
    end(
        &mut agent,
        &listing,
        OperationOutcome::scanned(there),
        JobOutcome::Succeeded,
    )
    .await;
    let read = agent.take_job().await;
    let after = |job: &Job| match &job.operations[..] {
        [
            Operation::Scan {
                list_only: false,
                after,
                ..
            },
        ] => after.clone(),
        other => panic!("not a read: {other:?}"),
    };
    assert_eq!(after(&read), None);
    let batch = |job: &Job, path: &str, of: &str| {
        AgentMessage::ScanFiles(ScanBatch {
            job_id: job.job_id,
            operation: 0,
            files: vec![ScannedFile {
                path: path.to_owned(),
                hashes: FileHashes {
                    size: 10,
                    sha256: sha(of),
                    audio_sha256: None,
                    format: None,
                    audio_bytes: None,
                },
                modified_ms: None,
                tags: Vec::new(),
                audio: None,
                text: None,
                writable: None,
            }],
        })
    };
    agent.send(&batch(&read, "a.txt", "01")).await;
    let stopped = OperationOutcome::Failed {
        message: "stopped after 1 files: the Scan didn't finish".to_owned(),
    };
    end(&mut agent, &read, stopped, JobOutcome::Cancelled).await;

    // The server's word of the job is there before the Agent asks (#1313).
    tokio::time::sleep(Duration::from_millis(200)).await;
    let rest = agent.take_job().await;
    assert_eq!(after(&rest).as_deref(), Some("a.txt"));
    let run = get(&mut world, &uri(mirror.id)).await;
    assert_eq!(run["state"], "reading", "{run}");
    assert_eq!(run["read"], json!({"files": 1, "bytes": 10}));
    agent.send(&batch(&rest, "b.txt", "02")).await;
    let done = ScanSummary {
        files: 1,
        bytes: 10,
        listing: None,
    };
    end(
        &mut agent,
        &rest,
        OperationOutcome::scanned(done),
        JobOutcome::Succeeded,
    )
    .await;
    let shown = dry_run(&mut world.browser, mirror.id, "waiting").await;
    assert_eq!(shown["summary"]["left_alone"]["files"], 2, "{shown}");
    assert_eq!(shown["read"], shown["total"]);
}
