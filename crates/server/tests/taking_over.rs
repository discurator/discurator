//! A Mirror takes over from its source library (#1177, ADR 0021), whose Agent
//! is gone: what it lacks is listed exactly and has to be acknowledged, no
//! file is touched, what the source's Holdings carried comes along, a Rip is
//! finished into it, the source's other Mirror and the old source follow it
//! with only the differences copied, and a source that never comes back is
//! forgotten. With real Agents.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::fixtures::library;
use discurator_protocol::Verdict;
use discurator_server::{following, holdings::finish, rips};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{bulk_in, id, status},
    holdings::{self, World, catalogue, staged},
    mirrors::{Mirror, PACE, files, front, hold, rename_all, trash},
    mirrors_apart::{Far, long, near, near_away},
};

/// The library `music` on one Agent, with three albums a Scan found, and two
/// Mirrors of it on another: `first` and `second`.
struct Libraries {
    world: World,
    far: Far,
    first: Mirror,
    second: Mirror,
    collection_id: i64,
}

fn library(library_id: i64) -> String {
    format!("/api/media-libraries/{library_id}")
}

async fn libraries(pool: &PgPool, name: &str) -> Libraries {
    let mut world = holdings::world_with(pool, name, &["music"], false).await;
    let source = world.libraries[0].clone();
    library::many(&source.1, 3, 2);
    let collection = status(
        world
            .browser
            .post(
                "/api/collections",
                Some(json!({"name": "Ours", "default_media_library_id": source.0})),
            )
            .await,
        StatusCode::CREATED,
    );
    let collection_id = id(&collection);
    let copy = json!({"kind": "new_digital_copy", "collection_id": collection_id});
    take_in(&mut world, source.0, &copy).await;
    world.settle().await;
    let far = Far::new(&world.server, world.scratch.path("away")).await;
    following::start_checking(world.server.state.clone(), PACE);
    let first = mirror(&mut world, &far, "first", source.clone()).await;
    let second = mirror(&mut world, &far, "second", source).await;
    Libraries {
        world,
        far,
        first,
        second,
        collection_id,
    }
}

async fn mirror(world: &mut World, far: &Far, name: &str, source: (i64, PathBuf)) -> Mirror {
    let root = world.scratch.path("away").join(name);
    let made = status(
        world
            .browser
            .post(
                "/api/media-libraries",
                Some(json!({
                    "name": name, "agent_id": far.agent_id, "root_path": root.to_str().unwrap(),
                    "follows": {"kind": "mirror", "source_media_library_id": source.0},
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    Mirror {
        id: id(&made),
        root,
        source,
    }
}

/// Scan the library, and confirm all it finds as new Releases, each with a
/// Copy as `copy` says.
async fn take_in(world: &mut World, library_id: i64, copy: &Value) {
    let uri = library(library_id);
    let scan = status(
        world
            .browser
            .post(&format!("{uri}/scans"), Some(json!({"look_up": false})))
            .await,
        StatusCode::CREATED,
    );
    for _ in 0..1500 {
        let scan = world.get(&format!("/api/scans/{}", id(&scan))).await;
        if scan["state"] != "running" && scan["unmatched"] == 0 {
            assert_eq!(scan["state"], "succeeded", "{scan}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let found = world
        .get(&format!("{uri}/found-albums?limit=500&state=pending"))
        .await;
    let found = found["found_albums"].as_array().unwrap();
    let ids: Vec<i64> = found.iter().map(id).collect();
    if ids.is_empty() {
        return;
    }
    for (what, body) in [
        (
            "choose",
            json!({"ids": ids, "release": {"from": "tags"}, "copy": copy}),
        ),
        ("confirm", json!({"ids": ids})),
    ] {
        let uri = format!("{uri}/found-albums/{what}");
        status(world.browser.post(&uri, Some(body)).await, StatusCode::OK);
    }
}

async fn stop_following(
    world: &mut World,
    library_id: i64,
    body: Value,
    expected: StatusCode,
) -> Value {
    let uri = format!("{}/stop-following", library(library_id));
    status(world.browser.post(&uri, Some(body)).await, expected)
}

async fn forget(world: &mut World, library_id: i64, body: Value, expected: StatusCode) -> String {
    let uri = format!("{}/forget", library(library_id));
    let answer = status(world.browser.post(&uri, Some(body)).await, expected);
    answer["message"].as_str().unwrap_or_default().to_owned()
}

/// What the library lacks: each as `kind folder missing+outdated`, and the
/// whole page.
async fn lacking(world: &mut World, library_id: i64, query: &str) -> (Vec<String>, Value) {
    let page = world
        .get(&format!("{}/lacking?{query}", library(library_id)))
        .await;
    let told = page["lacking"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| {
            format!(
                "{} {} {}+{}",
                it["kind"].as_str().unwrap(),
                it["title"]["original"].as_str().unwrap(),
                it["missing_files"],
                it["outdated_files"]
            )
        })
        .collect();
    (told, page)
}

/// What each of the library's Holdings is, by folder: all that is about the
/// album and its files, and nothing about which library it is in.
async fn albums(world: &mut World, library_id: i64) -> BTreeMap<String, Value> {
    let page = world
        .get(&format!("{}/holdings?limit=500", library(library_id)))
        .await;
    let mut albums = BTreeMap::new();
    for item in page["holdings"].as_array().unwrap() {
        let mut item = item.clone();
        let whole = world.get(&format!("/api/holdings/{}", id(&item))).await;
        let fields = item.as_object_mut().unwrap();
        for other in ["id", "created_at", "following", "pending_job_ids"] {
            fields.remove(other);
        }
        fields.insert("rip_checks".to_owned(), whole["rip_checks"].clone());
        fields.insert("newer_rip_id".to_owned(), whole["newer_rip_id"].clone());
        albums.insert(item["folder"].as_str().unwrap().to_owned(), item);
    }
    albums
}

/// How many files were brought to the library: copied on its Agent, or sent
/// from another.
async fn brought(world: &World, library_id: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT count(*) FROM following_jobs w JOIN following_job_files f ON f.job_id = w.job_id
         JOIN job_results r ON r.job_id = f.job_id AND r.operation = f.operation
         WHERE w.media_library_id = $1 AND f.kind IS NOT NULL
           AND r.outcome ->> 'status' = 'done'",
    )
    .bind(library_id)
    .fetch_one(&world.server.state.db)
    .await
    .unwrap()
}

/// A Rip of two tracks no other has, for `library`, which is on the Agent
/// `agent_id`.
async fn rip_at(
    world: &mut World,
    agent_id: i64,
    title: &str,
    library: &(i64, PathBuf),
    seed: u8,
) -> i64 {
    let album = catalogue(&mut world.browser, title).await;
    let audio = [long(50, seed), long(60, seed + 1)];
    let audio: Vec<&[u8]> = audio.iter().map(Vec::as_slice).collect();
    let report = staged(album.discs[0], library, &audio, Verdict::Accurate);
    let state = &world.server.state;
    let recorded = rips::record(&state.db, agent_id, &report).await.unwrap();
    finish::finish_staged(state, recorded.rip_id, recorded.verdict)
        .await
        .expect("it finishes by itself");
    album.release_id
}

/// [`rip_at`] the source's Agent.
async fn rip(world: &mut World, title: &str, library: &(i64, PathBuf), seed: u8) -> i64 {
    rip_at(world, world.agent_id, title, library, seed).await
}

/// The day the source is lost, all in step: nothing is copied or moved, and
/// everything is as it was. The other Mirror, a Rip, and then the old source,
/// whose machine came back.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mirror_takes_over_and_the_others_follow_it(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over").await;
    let (first, second) = (&it.first, &it.second);
    let world = &mut it.world;
    let state = world.server.state.clone();
    let source = first.source.clone();
    let ripped = rip(world, "Field Recordings", &source, 1).await;
    world.settle().await;
    front(world, ripped, &holdings::png(1)).await;
    world.settle().await;
    first.in_step(&state).await;
    second.in_step(&state).await;
    let was = albums(world, source.0).await;
    assert_eq!(was.len(), 4);
    let known = was
        .values()
        .filter(|album| {
            !album["copy"].is_null() && !album["rip_checks"].as_array().unwrap().is_empty()
        })
        .count();
    assert_eq!(known, 3, "{was:?}");
    // It is asked while the source is there too: what a Mirror lacks is
    // nothing, and it can't be forgotten.
    let (told, page) = lacking(world, first.id, "").await;
    assert_eq!(told, Vec::<String>::new());
    assert_eq!(page["holdings"], 0);
    assert_eq!(page["source_media_library_id"], source.0);
    let why = forget(world, source.0, json!({}), StatusCode::CONFLICT).await;
    assert!(why.contains("no Media library took over"), "{why}");
    let uri = format!("{}/lacking", library(source.0));
    status(world.browser.get(&uri).await, StatusCode::CONFLICT);
    stop_following(world, source.0, json!({}), StatusCode::CONFLICT).await;
    stop_following(world, 999, json!({}), StatusCode::NOT_FOUND).await;

    near_away(world).await;
    let before = (files(&first.root), files(&second.root));
    let had = (
        brought(world, first.id).await,
        brought(world, second.id).await,
    );
    for (body, why) in [
        (
            json!({"followers": [first.id]}),
            "other Following libraries",
        ),
        (json!({"followers": [999]}), "isn't one"),
        (json!({"collections": [999]}), "default Media library"),
    ] {
        let refused = stop_following(world, first.id, body, StatusCode::UNPROCESSABLE_ENTITY).await;
        let message = refused["message"].as_str().unwrap();
        assert!(message.contains(why), "{message}");
    }
    let revision = world.get(&library(first.id)).await["revision"]
        .as_i64()
        .unwrap();
    let made = stop_following(
        world,
        first.id,
        json!({"followers": [second.id], "collections": [it.collection_id]}),
        StatusCode::OK,
    )
    .await;
    assert_eq!(made["follows"], Value::Null, "{made}");
    assert_eq!(made["followed_by"], json!([second.id]));
    assert_eq!(made["taken_over_by"], Value::Null);
    assert_eq!(made["holding_count"], 4);
    assert_eq!(made["revision"], revision + 1);
    let old = world.get(&library(source.0)).await;
    assert_eq!(old["taken_over_by"], first.id, "{old}");
    assert_eq!(old["followed_by"], json!([]));
    assert_eq!(old["holding_count"], 4);
    let collection = world
        .get(&format!("/api/collections/{}", it.collection_id))
        .await;
    assert_eq!(collection["default_media_library_id"], first.id);
    // The other one is in step with it as it is.
    let now = Mirror {
        id: second.id,
        root: second.root.clone(),
        source: (first.id, first.root.clone()),
    };
    now.in_step(&state).await;
    assert_eq!((files(&first.root), files(&second.root)), before);
    assert_eq!(trash(&first.root), Vec::<String>::new());
    assert_eq!(
        (
            brought(world, first.id).await,
            brought(world, second.id).await
        ),
        had
    );
    // All that was known of the source's Holdings is known of its own, and
    // nothing is out of date that wasn't.
    assert_eq!(albums(world, first.id).await, was);
    let mine: Vec<Value> = world
        .holdings(ripped)
        .await
        .into_iter()
        .filter(|holding| holding["media_library_id"] == first.id)
        .collect();
    assert_eq!(mine.len(), 1);
    // Both say what became of what they follow.
    let changes = world
        .get(&format!("/api/history/media_library/{}", first.id))
        .await;
    assert!(changes.to_string().contains("follows"), "{changes}");

    // It takes a Rip as any library does, and its Mirror gets it.
    let mine = (first.id, first.root.clone());
    let new = rip_at(world, it.far.agent_id, "Studio Recordings", &mine, 10).await;
    now.in_step(&state).await;
    let holding = &world.holdings(new).await[0];
    assert_eq!(holding["media_library_id"], first.id, "{holding}");
    let count = holding["files"].as_array().unwrap().len() as i64;
    assert!(count >= 2, "{holding}");
    // And a new name.
    rename_all(world, first.id, "{album}/{album_artist}").await;
    now.in_step(&state).await;
    assert_eq!(brought(world, second.id).await, had.1 + count);

    // The machine of the old one comes back: it follows, with only the new
    // album copied.
    near(world, None).await;
    let uri = format!("{}/follow-dry-run", library(source.0));
    let follow = json!({"kind": "mirror", "source_media_library_id": first.id});
    status(
        world.browser.post(&uri, Some(follow)).await,
        StatusCode::CREATED,
    );
    let mut shown = Value::Null;
    for _ in 0..1500 {
        shown = world.get(&uri).await;
        if shown["state"] == "waiting" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(shown["summary"]["copied"]["files"], count, "{shown}");
    assert_eq!(shown["summary"]["removed_holdings"], 0, "{shown}");
    status(
        world
            .browser
            .post(
                &format!("{uri}/confirm"),
                Some(json!({"revision": shown["revision"]})),
            )
            .await,
        StatusCode::ACCEPTED,
    );
    let back = Mirror {
        id: source.0,
        root: source.1.clone(),
        source: mine,
    };
    back.in_step(&state).await;
    assert_eq!(brought(world, source.0).await, count);
    let old = world.get(&library(source.0)).await;
    assert_eq!(old["taken_over_by"], Value::Null, "{old}");
    let first = world.get(&library(first.id)).await;
    assert_eq!(first["followed_by"], json!([source.0, second.id]));
    it.far.stop().await;
    near_away(world).await;
}

/// The source is lost while the Mirror is behind: exactly what it lacks is
/// listed, and has to be acknowledged, before it takes over and before the old
/// library is forgotten.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn taking_over_while_behind_says_what_is_missing(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over-behind").await;
    let first = &it.first;
    let world = &mut it.world;
    let state = world.server.state.clone();
    let source = first.source.clone();
    let mut releases = Vec::new();
    for (at, title) in ["Gone", "Retagged", "Grown", "Whole"].iter().enumerate() {
        releases.push(rip(world, title, &source, 10 * at as u8).await);
        world.settle().await;
    }
    first.in_step(&state).await;
    // The other one isn't needed here.
    status(
        world.browser.delete(&library(it.second.id)).await,
        StatusCode::NO_CONTENT,
    );

    // What the Mirror never hears of.
    hold(&pool, first, true).await;
    let gone = id(&world.holdings(releases[0]).await[0]);
    status(
        world.browser.delete(&format!("/api/holdings/{gone}")).await,
        StatusCode::ACCEPTED,
    );
    world.retitle(releases[1], "Noon", "Midday", None).await;
    world.settle().await;
    front(world, releases[2], &holdings::png(3)).await;
    world.settle().await;
    let new = rip(world, "New", &source, 100).await;
    world.settle().await;
    // One that waits in the source for somebody to look at it.
    let suspect = catalogue(&mut world.browser, "Suspect").await;
    let audio = long(70, 200);
    let staged_rip = world
        .rip(&staged(
            suspect.discs[0],
            &source,
            &[&audio],
            Verdict::Suspect,
        ))
        .await;
    near_away(world).await;

    let (told, page) = lacking(world, first.id, "").await;
    let told: BTreeSet<&str> = told.iter().map(String::as_str).collect();
    let count = |files: &Value| files.as_array().unwrap().len();
    let new_files = count(&world.holdings(new).await[0]["files"]);
    // The cover went into its tracks and beside them.
    let wanted = [
        format!("missing New {new_files}+0"),
        "kept Gone 0+0".to_owned(),
        "outdated Retagged 0+1".to_owned(),
        "incomplete Grown 1+2".to_owned(),
        "staged_rip Suspect 1+0".to_owned(),
    ];
    assert_eq!(told, wanted.iter().map(String::as_str).collect());
    assert_eq!(page["holdings"], 4, "{page}");
    assert_eq!(page["kept"], 1);
    assert_eq!(page["total"], 5);
    assert_eq!(page["files"], new_files + 5);
    let bytes: i64 = page["lacking"]
        .as_array()
        .unwrap()
        .iter()
        .map(|it| it["bytes"].as_i64().unwrap())
        .sum();
    assert_eq!(page["bytes"], bytes);
    // Paged, and by kind.
    let mut paged = Vec::new();
    for offset in 0..5 {
        let (one, page) = lacking(world, first.id, &format!("limit=1&offset={offset}")).await;
        assert_eq!((one.len(), &page["total"]), (1, &json!(5)));
        paged.extend(one);
    }
    assert_eq!(
        paged.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        told
    );
    let (staged, page) = lacking(world, first.id, "kind=staged_rip").await;
    assert_eq!((staged.len(), &page["holdings"]), (1, &json!(4)));
    assert_eq!(page["lacking"][0]["rip_id"], staged_rip, "{page}");

    let before = files(&first.root);
    let refused =
        stop_following(world, first.id, json!({}), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(refused["message"].as_str().unwrap().contains("4 Holdings"));
    let fewer = json!({"lacking_holdings": 3});
    stop_following(world, first.id, fewer, StatusCode::CONFLICT).await;
    assert_ne!(
        world.get(&library(first.id)).await["follows"],
        Value::Null,
        "nothing has changed"
    );
    let shown = json!({"lacking_holdings": 4});
    let made = stop_following(world, first.id, shown.clone(), StatusCode::OK).await;
    // What the source had removed stays: 3 albums, and 4 Rips.
    assert_eq!(made["holding_count"], 7, "{made}");
    assert_eq!(files(&first.root), before);
    let kept = &world.holdings(releases[0]).await[0];
    assert_eq!(kept["media_library_id"], first.id, "{kept}");

    // By their audio, tags and covers are nothing to lose.
    let (told, page) = lacking(world, first.id, "").await;
    let told: BTreeSet<&str> = told.iter().map(String::as_str).collect();
    assert_eq!(
        told,
        BTreeSet::from([wanted[0].as_str(), "staged_rip Suspect 1+0"])
    );
    assert_eq!(page["source_media_library_id"], source.0);
    // Another Rip of the same tracks isn't the same.
    let album = world.holdings(releases[3]).await;
    let mine = album
        .iter()
        .find(|holding| holding["media_library_id"] == first.id)
        .unwrap();
    let track = &mine["files"][0]["path"];
    sqlx::query(
        "UPDATE library_files SET audio_sha256 = repeat('ab', 32)
         WHERE media_library_id = $1 AND path = $2",
    )
    .bind(first.id)
    .bind(track.as_str().unwrap())
    .execute(&pool)
    .await
    .unwrap();
    let (told, _) = lacking(world, first.id, "kind=outdated").await;
    assert_eq!(told, ["outdated Whole 0+1"]);

    // An edit made meanwhile waits for the Agent that never comes.
    world.retitle(releases[2], "Noon", "Midday", None).await;
    let agent_id = world.agent_id;
    let waiting = "SELECT count(*) FROM jobs WHERE agent_id = $1 AND state = 'queued'";
    let queued = async || -> i64 {
        sqlx::query_scalar(waiting)
            .bind(agent_id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    for _ in 0..500 {
        if queued().await > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(queued().await > 0);
    let theirs = files(&source.1);
    let why = forget(world, source.0, json!({}), StatusCode::UNPROCESSABLE_ENTITY).await;
    assert!(why.contains("3 Holdings"), "{why}");
    let fewer = json!({"lacking_holdings": 2});
    forget(world, source.0, fewer, StatusCode::CONFLICT).await;
    assert_eq!(world.get(&library(source.0)).await["holding_count"], 7);
    let shown = json!({"lacking_holdings": 3});
    forget(world, source.0, shown, StatusCode::NO_CONTENT).await;
    status(
        world.browser.get(&library(source.0)).await,
        StatusCode::NOT_FOUND,
    );
    assert_eq!(files(&source.1), theirs, "no file is touched");
    let uri = format!("/api/history/media_library/{}", source.0);
    let gone = world.get(&uri).await;
    assert_eq!(
        gone["change_sets"][0]["changes"][0]["action"], "deleted",
        "{gone}"
    );
    assert_eq!(queued().await, 0);
    // A Release only the lost library had has no Holding; its Rip is history.
    assert_eq!(world.holdings(new).await, Vec::<Value>::new());
    let rip = world.get(&format!("/api/rips/{staged_rip}")).await;
    assert_eq!(rip["staged"], Value::Null, "{rip}");
    let left: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM library_files WHERE media_library_id = $1)
              + (SELECT count(*) FROM rips WHERE staged_extras <> '[]')",
    )
    .bind(source.0)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let made = world.get(&library(first.id)).await;
    assert_eq!(made["holding_count"], 7);
    it.far.stop().await;
}

/// The new library lacks an album that the source's other Mirror has: that
/// one would put the only copy left in its trash, so it doesn't move with it.
/// It is copied from there first, and then that one follows too.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_follower_with_the_only_copy_keeps_it(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over-only").await;
    let (first, second) = (&it.first, &it.second);
    let world = &mut it.world;
    let state = world.server.state.clone();
    let source = first.source.clone();
    first.in_step(&state).await;
    second.in_step(&state).await;
    hold(&pool, first, true).await;
    let only = rip(world, "Only there", &source, 1).await;
    world.settle().await;
    second.in_step(&state).await;
    near_away(world).await;

    let body = json!({"lacking_holdings": 1, "followers": [second.id]});
    let refused = stop_following(world, first.id, body, StatusCode::CONFLICT).await;
    let message = refused["message"].as_str().unwrap();
    assert!(
        message.contains("\"second\" has files of 1 Holdings"),
        "{message}"
    );
    assert_ne!(world.get(&library(first.id)).await["follows"], Value::Null);

    let body = json!({"lacking_holdings": 1});
    stop_following(world, first.id, body, StatusCode::OK).await;
    let theirs = world.get(&library(second.id)).await;
    assert_eq!(
        theirs["follows"]["source_media_library_id"], source.0,
        "{theirs}"
    );
    let why = forget(world, source.0, json!({}), StatusCode::CONFLICT).await;
    assert!(why.contains("\"second\" follows"), "{why}");
    let copy = world
        .holdings(only)
        .await
        .into_iter()
        .find(|holding| holding["media_library_id"] == second.id);
    // A Release's own list leaves out what is only a Mirror's.
    assert_eq!(copy, None);
    let theirs = world
        .get(&format!("{}/holdings?limit=500", library(second.id)))
        .await;
    let holding = theirs["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|holding| holding["release_id"] == only)
        .map(id)
        .unwrap();
    let copy = status(
        world
            .browser
            .post(
                &format!("{}/bulk-jobs", library(second.id)),
                Some(json!({"action": "copy", "holding_ids": [holding],
                            "target_media_library_id": first.id})),
            )
            .await,
        StatusCode::CREATED,
    );
    bulk_in(&mut world.browser, id(&copy), &["planned"]).await;
    let execute = format!("/api/bulk-jobs/{}/execute", id(&copy));
    status(
        world.browser.post(&execute, None).await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, id(&copy), &["finished"]).await;
    for _ in 0..1500 {
        if !world.holdings(only).await.is_empty() && lacking(world, first.id, "").await.0.is_empty()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(lacking(world, first.id, "").await.1["holdings"], 0);
    // The other takes over nothing: it has it all, and follows the new one.
    stop_following(world, second.id, json!({}), StatusCode::OK).await;
    let old = world.get(&library(source.0)).await;
    assert_eq!(old["taken_over_by"], first.id, "the first to take over");
    forget(world, source.0, json!({}), StatusCode::NO_CONTENT).await;
    it.far.stop().await;
}

/// While files are on their way to it: they stop, nothing is left in the
/// spool, and nothing more is planned for it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_was_under_way_ends(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over-under-way").await;
    let first = &it.first;
    let world = &mut it.world;
    let state = world.server.state.clone();
    let source = first.source.clone();
    first.in_step(&state).await;
    status(
        world.browser.delete(&library(it.second.id)).await,
        StatusCode::NO_CONTENT,
    );
    // The line to its Agent breaks in the middle of a file.
    hold(&pool, first, true).await;
    let album = catalogue(&mut world.browser, "Long").await;
    let audio = long(4 << 20, 1);
    world
        .rip(&staged(
            album.discs[0],
            &source,
            &[&audio],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    it.far.line.break_after(1 << 20);
    hold(&pool, first, false).await;
    it.far.line.has_broken().await;
    let page = lacking(world, first.id, "").await.1;
    assert_eq!(page["holdings"], 1, "{page}");
    let body = json!({"lacking_holdings": 1});
    stop_following(world, first.id, body, StatusCode::OK).await;
    let (sending, reason): (i64, Option<String>) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE state = 'copying'), max(error) FROM transfers
         WHERE target_media_library_id = $1",
    )
    .bind(first.id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(sending, 0);
    assert_eq!(
        reason.as_deref(),
        Some("its Media library follows the source no longer")
    );
    it.far.line.mend();
    let mut left = Vec::new();
    for _ in 0..1500 {
        left = sqlx::query_as::<_, (i64, String, String, bool)>(
            "SELECT id, kind::text, state::text, cut_off FROM jobs
             WHERE cut_off OR state IN ('planned', 'queued', 'running')",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        if left.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(left, []);
    // Nothing is left of it but what was fetched of the file, which no Scan
    // takes for one.
    let spool = world.scratch.path("data").join("transfers");
    assert_eq!(std::fs::read_dir(spool).unwrap().count(), 0);
    take_in(world, first.id, &json!({"kind": "holding_only"})).await;
    let made = world.get(&library(first.id)).await;
    assert_eq!(made["holding_count"], 3, "{made}");
    // It has no jobs of a Mirror's any longer.
    let was: i64 = sqlx::query_scalar("SELECT max(id) FROM jobs")
        .fetch_one(&pool)
        .await
        .unwrap();
    following::changed(&state, first.id);
    following::changed(&state, source.0);
    tokio::time::sleep(Duration::from_millis(500)).await;
    let now: i64 = sqlx::query_scalar("SELECT max(id) FROM jobs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(now, was);
    it.far.stop().await;
    near_away(world).await;
}

/// A Mirror with settings of its own, from before it followed, keeps them if
/// asked to.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn its_own_settings_stay_when_asked(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over-settings").await;
    let world = &mut it.world;
    let state = world.server.state.clone();
    it.first.in_step(&state).await;
    it.second.in_step(&state).await;
    for mirror in [&it.first, &it.second] {
        sqlx::query(
            "UPDATE media_libraries SET folder_pattern = '{album}', embed_front_cover = false
             WHERE id = $1",
        )
        .bind(mirror.id)
        .execute(&pool)
        .await
        .unwrap();
    }
    let source = world.get(&library(it.first.source.0)).await;
    let keep = json!({"keep_own_settings": true});
    let kept = stop_following(world, it.first.id, keep, StatusCode::OK).await;
    assert_eq!(kept["folder_pattern"], "{album}", "{kept}");
    assert_eq!(kept["embed_front_cover"], false);
    let taken = stop_following(world, it.second.id, json!({}), StatusCode::OK).await;
    for field in ["folder_pattern", "embed_front_cover", "tag_variants"] {
        assert_eq!(taken[field], source[field], "{field}");
    }
    it.far.stop().await;
    near_away(world).await;
}

/// An album was being put back in the source when that was lost: it is only in
/// the Mirror's trash, which no comparison can say, so the restore is to be
/// cancelled first. One that was planned and not begun does nothing later.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_restore_to_the_source_is_cancelled_first(pool: PgPool) {
    let mut it = libraries(&pool, "takes-over-restore").await;
    let first = &it.first;
    let world = &mut it.world;
    let state = world.server.state.clone();
    let source = first.source.clone();
    status(
        world.browser.delete(&library(it.second.id)).await,
        StatusCode::NO_CONTENT,
    );
    for (at, title) in ["One", "Two"].into_iter().enumerate() {
        let release_id = rip(world, title, &source, 10 * at as u8).await;
        world.settle().await;
        first.in_step(&state).await;
        let holding = id(&world.holdings(release_id).await[0]);
        status(
            world
                .browser
                .delete(&format!("/api/holdings/{holding}"))
                .await,
            StatusCode::ACCEPTED,
        );
        world.settle().await;
        first.in_step(&state).await;
    }
    near_away(world).await;
    let uri = library(first.id);
    let page = world.get(&format!("{uri}/restorable")).await;
    let removed: Vec<i64> = page["restorable"]
        .as_array()
        .unwrap()
        .iter()
        .map(|one| one["removed_holding_id"].as_i64().unwrap())
        .collect();
    assert_eq!(removed.len(), 2, "{page}");
    let mut plans = Vec::new();
    for removed in removed {
        let items = json!({"items": [{"removed_holding_id": removed}]});
        let made = world
            .browser
            .post(&format!("{uri}/restores"), Some(items))
            .await;
        assert!(made.status.is_success(), "{}", made.body);
        let plan = id(&made.body);
        let planned = bulk_in(&mut world.browser, plan, &["planned"]).await;
        assert_eq!(planned["counts"]["planned"], 1, "{planned}");
        plans.push(plan);
    }
    let execute = |plan: i64| format!("/api/bulk-jobs/{plan}/execute");
    status(
        world.browser.post(&execute(plans[0]), None).await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, plans[0], &["running"]).await;
    let refused = stop_following(world, first.id, json!({}), StatusCode::CONFLICT).await;
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("being restored"), "{message}");

    // Its Bulk job stops it, though the source's Agent never comes back.
    let stopped = status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{}/cancel", plans[0]), None)
            .await,
        StatusCode::OK,
    );
    assert_eq!(stopped["counts"]["cancelled"], 1, "{stopped}");
    let before = files(&first.root);
    let made = stop_following(world, first.id, json!({}), StatusCode::OK).await;
    assert_eq!(made["holding_count"], 3, "{made}");

    status(
        world.browser.post(&execute(plans[1]), None).await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, plans[1], &["finished"]).await;
    let items = world
        .get(&format!("/api/bulk-jobs/{}/items", plans[1]))
        .await;
    let item = &items["items"][0];
    assert_eq!(item["transfer_id"], Value::Null, "{item}");
    let reason = item["reason"].as_str().unwrap();
    assert!(reason.contains("no longer"), "{reason}");
    let old = world.get(&library(source.0)).await;
    assert!(old["holding_count"].as_i64().unwrap() <= 4, "{old}");
    assert_eq!(files(&first.root), before);
    let page = lacking(world, first.id, "").await.1;
    let body = json!({"lacking_holdings": page["holdings"]});
    forget(world, source.0, body, StatusCode::NO_CONTENT).await;
    assert_eq!(files(&first.root), before);
    it.far.stop().await;
}
