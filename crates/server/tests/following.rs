//! Following libraries (#1170, ADR 0021): making one, how far behind its
//! source it says it is, that nothing but the server changes its files, that
//! its Holdings don't count as more files of their Releases, and what
//! deleting a Release, the source or the follower does. No jobs of a
//! follower's own exist yet, so a test puts it in step by copying the
//! source's files and rows itself ([`mirror`]).

use std::{path::PathBuf, time::Duration};

use axum::http::StatusCode;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::bulk_jobs::{World, bulk_in, id, status, tree, world};

/// A Mirror of the world's library, on the same Agent in `other/`: its id
/// and root.
async fn follower(world: &mut World) -> (i64, PathBuf) {
    let root = world.scratch.0.join("other");
    let made = status(
        world
            .browser
            .post("/api/media-libraries", Some(input(world, &root)))
            .await,
        StatusCode::CREATED,
    );
    (id(&made), root)
}

fn input(world: &World, root: &std::path::Path) -> Value {
    json!({"name": "Copy", "agent_id": world.agent_id, "root_path": root.to_str().unwrap(),
           "trash_retention_days": 30,
           "follows": {"kind": "mirror", "source_media_library_id": world.library_id}})
}

/// Bring the follower `library_id` at `root` in step, as its jobs will: the
/// source's files, and rows that say so.
async fn mirror(world: &World, library_id: i64, root: &std::path::Path) {
    for path in tree(&world.root) {
        let to = root.join(&path);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(world.root.join(&path), to).unwrap();
    }
    sqlx::query(
        "WITH made AS (
             INSERT INTO holdings (release_id, media_library_id, number, folder, source_holding_id)
             SELECT release_id, $2, number, folder, id FROM holdings WHERE media_library_id = $1
             RETURNING id, source_holding_id)
         INSERT INTO library_files (media_library_id, path, holding_id, kind, track_id, rip_id,
                                    size, sha256, audio_sha256, audio_format, tags_sha256)
         SELECT $2, f.path, made.id, f.kind, f.track_id, f.rip_id, f.size, f.sha256,
                f.audio_sha256, f.audio_format, f.tags_sha256
         FROM made JOIN library_files f ON f.holding_id = made.source_holding_id",
    )
    .bind(world.library_id)
    .bind(library_id)
    .execute(&world.server.state.db)
    .await
    .unwrap();
    discurator_server::following::check(&world.server.state, library_id)
        .await
        .unwrap();
}

fn time(at: &Value) -> chrono::DateTime<chrono::Utc> {
    at.as_str().unwrap().parse().unwrap()
}

async fn get(world: &mut World, path: &str) -> Value {
    status(world.browser.get(path).await, StatusCode::OK)
}

async fn library(world: &mut World, library_id: i64) -> Value {
    get(world, &format!("/api/media-libraries/{library_id}")).await
}

/// The world's own library.
async fn own_library(world: &mut World) -> Value {
    let library_id = world.library_id;
    library(world, library_id).await
}

/// Wait for the library's `follows` to be as `wanted` says; it.
async fn follows(world: &mut World, library_id: i64, wanted: impl Fn(&Value) -> bool) -> Value {
    let mut last = Value::Null;
    for _ in 0..500 {
        last = library(world, library_id).await["follows"].clone();
        if wanted(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the library's follows never got there: {last}");
}

/// The Holding of `library_id` that is of the source Holding `source`.
async fn of_source(world: &World, library_id: i64, source: i64) -> i64 {
    sqlx::query_scalar(
        "SELECT id FROM holdings WHERE media_library_id = $1 AND source_holding_id = $2",
    )
    .bind(library_id)
    .bind(source)
    .fetch_one(&world.server.state.db)
    .await
    .unwrap()
}

async fn job_done(world: &mut World, job_id: &Value) -> Value {
    for _ in 0..1500 {
        let job = get(world, &format!("/api/jobs/{job_id}")).await;
        if !matches!(
            job["state"].as_str(),
            Some("planned" | "queued" | "running")
        ) {
            return job;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("job {job_id} never ended");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_library_follows_another_and_says_how_far_behind_it_is(pool: PgPool) {
    let mut world = world(&pool, "follows", 3).await;
    let source = own_library(&mut world).await;
    assert_eq!(source["follows"], Value::Null);
    assert_eq!(source["followed_by"], json!([]));
    assert_eq!(source["not_followed"], Value::Null);

    let (copy_id, root) = follower(&mut world).await;
    let copy = library(&mut world, copy_id).await;
    let files: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM library_files WHERE media_library_id = $1 AND holding_id IS NOT NULL",
    )
    .bind(world.library_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    let follow = &copy["follows"];
    assert_eq!(follow["kind"], "mirror");
    assert_eq!(follow["source_media_library_id"], world.library_id);
    assert_eq!(follow["state"], "behind");
    assert_eq!(
        follow["behind"],
        json!({"holdings": 3, "files": files, "bytes": source["holdings_size"]})
    );
    assert!(follow["behind_since"].is_string(), "{follow}");
    assert_eq!(follow["in_step_at"], Value::Null);
    assert_eq!(follow["in_step_since"], Value::Null);
    assert_eq!(follow["paused"], Value::Null);
    assert_eq!(copy["not_followed"], 0);
    // What Scan review has left in the source isn't mirrored.
    sqlx::query(
        "INSERT INTO found_albums (media_library_id, folder, state)
         VALUES ($1, 'A', 'pending'), ($1, 'B', 'ignored'), ($1, 'C', 'confirmed')",
    )
    .bind(world.library_id)
    .execute(&pool)
    .await
    .unwrap();
    let copy = library(&mut world, copy_id).await;
    assert_eq!(copy["not_followed"], 2);
    let source = own_library(&mut world).await;
    assert_eq!(source["followed_by"], json!([copy_id]));
    // The list says the same as each on its own.
    let all = get(&mut world, "/api/media-libraries").await;
    assert_eq!(all, json!([copy, source]));

    // In step once it has the same files, and since then behind by what
    // the source's jobs change.
    mirror(&world, copy_id, &root).await;
    let follow = follows(&mut world, copy_id, |it| it["state"] == "in_step").await;
    assert_eq!(
        follow["behind"],
        json!({"holdings": 0, "files": 0, "bytes": 0})
    );
    assert_eq!(follow["behind_since"], Value::Null);
    assert!(follow["in_step_at"].is_string(), "{follow}");
    // Every later check leaves since when it is.
    let in_step_since = follow["in_step_since"].clone();
    assert!(in_step_since.is_string(), "{follow}");
    discurator_server::following::check(&world.server.state, copy_id)
        .await
        .unwrap();
    let again = library(&mut world, copy_id).await["follows"].clone();
    assert!(time(&again["in_step_at"]) > time(&follow["in_step_at"]));
    assert_eq!(again["in_step_since"], in_step_since);
    let first = world.holding(0);
    let bulk = status(
        world
            .browser
            .post(
                &format!("/api/media-libraries/{}/bulk-jobs", world.library_id),
                Some(json!({"action": "rename", "holding_ids": [first],
                            "left_behind": "bring"})),
            )
            .await,
        StatusCode::CREATED,
    );
    let bulk_id = id(&bulk);
    bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, bulk_id, &["finished"]).await;
    let follow = follows(&mut world, copy_id, |it| it["state"] == "behind").await;
    // Renamed, so its files are to be moved, and nothing brought.
    assert_eq!(follow["behind"]["holdings"], 1, "{follow}");
    assert_eq!(follow["behind"]["bytes"], 0, "{follow}");
    let since = follow["behind_since"].clone();
    assert_eq!(follow["in_step_since"], Value::Null);

    // Another change leaves since when it is behind.
    let second = world.holding(1);
    let job = status(
        world
            .browser
            .delete(&format!("/api/holdings/{second}"))
            .await,
        StatusCode::ACCEPTED,
    );
    job_done(&mut world, &job["job_id"]).await;
    let follow = follows(&mut world, copy_id, |it| it["behind"]["holdings"] == 2).await;
    assert_eq!(follow["behind_since"], since);
    // Its Holding of the one removed is there until its files are gone.
    assert_eq!(library(&mut world, copy_id).await["holding_count"], 3);

    // In step again, it is so anew.
    for table in ["library_files", "holdings"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE media_library_id = $1"
        )))
        .bind(copy_id)
        .execute(&pool)
        .await
        .unwrap();
    }
    mirror(&world, copy_id, &root).await;
    let follow = follows(&mut world, copy_id, |it| it["state"] == "in_step").await;
    assert!(time(&follow["in_step_since"]) > time(&since), "{follow}");
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_ordinary_library_is_followed_and_what_follows_what_is_fixed(pool: PgPool) {
    let mut world = world(&pool, "fixed", 1).await;
    let (copy_id, root) = follower(&mut world).await;
    let other = world.scratch.0.join("music2");
    let mut wanted = input(&world, &other);
    wanted["name"] = json!("Another");
    let post = "/api/media-libraries";

    for (follows, says) in [
        (
            json!({"kind": "mirror", "source_media_library_id": copy_id}),
            "\"Copy\" follows \"Music\" itself: follow \"Music\" instead",
        ),
        (
            json!({"kind": "mirror", "source_media_library_id": 9999}),
            "there is no other Media library 9999 to follow",
        ),
        (
            json!({"kind": "transcoded", "source_media_library_id": world.library_id}),
            "Transcoded libraries can't be made yet, only Mirrors",
        ),
    ] {
        // Within a root of its own that the Agent allows.
        wanted["root_path"] = json!(root.join("sub").to_str().unwrap());
        wanted["follows"] = follows;
        sqlx::query("UPDATE media_libraries SET root_path = $1 WHERE id = $2")
            .bind(root.join("moved").to_str().unwrap())
            .bind(copy_id)
            .execute(&pool)
            .await
            .unwrap();
        let refused = status(
            world.browser.post(post, Some(wanted.clone())).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        );
        assert_eq!(refused["message"], says);
    }

    // On a PUT, left out it stays, the same is fine, and anything else isn't.
    let mut edit = input(&world, &root.join("moved"));
    let put = format!("/api/media-libraries/{copy_id}");
    edit["name"] = json!("Copy 2");
    status(world.browser.put(&put, edit.clone()).await, StatusCode::OK);
    edit.as_object_mut().unwrap().remove("follows");
    edit["name"] = json!("Copy 3");
    let saved = status(world.browser.put(&put, edit.clone()).await, StatusCode::OK);
    assert_eq!(saved["name"], "Copy 3");
    assert_eq!(saved["follows"]["kind"], "mirror");
    for follows in [
        Value::Null,
        json!({"kind": "transcoded", "source_media_library_id": world.library_id}),
        json!({"kind": "mirror", "source_media_library_id": copy_id}),
    ] {
        edit["follows"] = follows;
        status(
            world.browser.put(&put, edit.clone()).await,
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }
    let source = format!("/api/media-libraries/{}", world.library_id);
    let mut edit = json!({"name": "Music", "agent_id": world.agent_id,
                          "root_path": world.root.to_str().unwrap(), "follows": null});
    status(
        world.browser.put(&source, edit.clone()).await,
        StatusCode::OK,
    );
    edit["follows"] = json!({"kind": "mirror", "source_media_library_id": copy_id});
    status(
        world.browser.put(&source, edit).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );

    // An existing library that starts following (#1176) is held to the same,
    // and can't while others follow it.
    let mut tx = pool.begin().await.unwrap();
    let refused = discurator_server::following::start(
        &mut tx,
        world.library_id,
        &serde_json::from_value(json!({"kind": "mirror", "source_media_library_id": copy_id}))
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        refused.to_string(),
        "the Media library can't follow another while \"Copy 3\" follows it"
    );
    drop(tx);

    // Followed, it can't be deleted.
    let refused = status(world.browser.delete(&source).await, StatusCode::CONFLICT);
    assert_eq!(
        refused["message"],
        "\"Copy 3\" follows the Media library: delete what follows it first"
    );
    world.agent.take().unwrap().stop().await;
}

/// Every way of changing a following library's files is a 409 naming the
/// source, and those that leave them alone work.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn nothing_else_changes_a_following_librarys_files(pool: PgPool) {
    let mut world = world(&pool, "refused", 2).await;
    let (copy_id, root) = follower(&mut world).await;
    mirror(&world, copy_id, &root).await;
    let source_holding = world.holding(0);
    let holding = of_source(&world, copy_id, source_holding).await;
    let before = tree(&root);
    let jobs = |pool: PgPool| async move {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM jobs")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let jobs_before = jobs(pool.clone()).await;
    let library = format!("/api/media-libraries/{copy_id}");
    let own = format!("/api/holdings/{holding}");
    let source = world.library_id;
    let bulk = |action: &str, ids: Value, target: Option<i64>| {
        let mut body = json!({"action": action, "holding_ids": ids});
        if let Some(target) = target {
            body["target_media_library_id"] = json!(target);
        }
        body
    };

    let mut asked = vec![
        (
            "POST",
            "/api/jobs".to_owned(),
            Some(json!({"media_library_id": copy_id,
                        "steps": [{"op": "mkdir", "path": "New"}]})),
        ),
        ("POST", format!("{library}/scans"), Some(json!({}))),
        ("POST", format!("{own}/rename"), None),
        ("POST", format!("{own}/fix-tags"), None),
        ("POST", format!("{own}/replay-gain"), None),
        ("POST", format!("{own}/check-rips"), None),
        ("DELETE", own.clone(), None),
        (
            "PUT",
            library.clone(),
            Some(json!({"name": "Copy", "agent_id": world.agent_id,
                        "root_path": root.to_str().unwrap(),
                        "scan_schedule": {"every": "daily"}})),
        ),
        (
            "POST",
            "/api/collections".to_owned(),
            Some(json!({"name": "Mine", "default_media_library_id": copy_id})),
        ),
    ];
    let made = status(
        world
            .browser
            .post("/api/collections", Some(json!({"name": "Ours"})))
            .await,
        StatusCode::CREATED,
    );
    asked.push((
        "PUT",
        format!("/api/collections/{}", id(&made)),
        Some(json!({"name": "Ours", "default_media_library_id": copy_id})),
    ));
    // An album a Scan found there before it followed another.
    let found: i64 = sqlx::query_scalar(
        "INSERT INTO found_albums (media_library_id, folder) VALUES ($1, 'Found') RETURNING id",
    )
    .bind(copy_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    asked.push((
        "POST",
        format!("/api/found-albums/{found}/confirm"),
        Some(json!({})),
    ));
    // Every bulk action the API has, so a new one is refused or let in here
    // on purpose.
    let document: Value =
        serde_json::from_str(include_str!("../openapi.json")).expect("the API's document");
    for action in document["components"]["schemas"]["BulkAction"]["oneOf"]
        .as_array()
        .or(document["components"]["schemas"]["BulkAction"]["enum"].as_array())
        .unwrap()
        .iter()
        .map(|action| match action["enum"][0].as_str() {
            Some(name) => name,
            None => action.as_str().unwrap(),
        })
    {
        // (A restore has a door of its own, `restores.rs`.)
        if !matches!(action, "verify" | "copy" | "restore") {
            let target = (action == "move").then_some(source);
            asked.push((
                "POST",
                format!("{library}/bulk-jobs"),
                Some(bulk(action, json!([holding]), target)),
            ));
        }
    }
    for action in ["copy", "move"] {
        asked.push((
            "POST",
            format!("/api/media-libraries/{source}/bulk-jobs"),
            Some(bulk(action, json!([source_holding]), Some(copy_id))),
        ));
    }
    for (method, path, body) in asked {
        let response = match method {
            "POST" => world.browser.post(&path, body.clone()).await,
            "PUT" => world.browser.put(&path, body.clone().unwrap()).await,
            _ => world.browser.delete(&path).await,
        };
        let what = format!("{method} {path} {body:?}: {}", response.body);
        assert_eq!(response.status, StatusCode::CONFLICT, "{what}");
        assert_eq!(
            response.body["message"],
            "\"Copy\" is a Mirror of \"Music\", and the server alone changes its files: change \
             \"Music\" instead",
            "{what}"
        );
    }
    // Nor does the server by itself, when the Release changes.
    let release_id = world.holding_now(source_holding).await["release_id"].clone();
    let release = format!("/api/releases/{release_id}");
    let mut edited = get(&mut world, &release).await;
    assert_eq!(jobs(pool.clone()).await, jobs_before);
    for gone in ["id", "revision", "created_at", "updated_at"] {
        edited.as_object_mut().unwrap().remove(gone);
    }
    discurator_server::holdings::retag::changed(
        &world.server.state,
        discurator_server::holdings::retag::Changed::Release(release_id.as_i64().unwrap()),
    );
    assert!(
        discurator_server::holdings::covers::refresh(&world.server.state, holding)
            .await
            .unwrap()
            .is_empty()
    );

    // Verifying it, copying out of it and emptying its trash leave it as it
    // is.
    let job = status(
        world.browser.post(&format!("{own}/verify"), None).await,
        StatusCode::ACCEPTED,
    );
    let job = job_done(&mut world, &job["job_id"]).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let verified = world.holding_now(holding).await;
    for file in verified["files"].as_array().unwrap() {
        assert_eq!(file["verified"]["verification"], "intact", "{file}");
    }
    let all = status(
        world
            .browser
            .post(
                &format!("{library}/bulk-jobs"),
                Some(bulk("verify", json!([holding]), None)),
            )
            .await,
        StatusCode::CREATED,
    );
    bulk_in(&mut world.browser, id(&all), &["planned"]).await;
    let refused = status(
        world
            .browser
            .post(&format!("{library}/trash/empty"), Some(json!({})))
            .await,
        StatusCode::CONFLICT,
    );
    assert!(
        !refused["message"].as_str().unwrap().contains("Mirror"),
        "nothing in the trash, not refused: {refused}"
    );
    let scheduled = status(
        world
            .browser
            .put(
                &library,
                json!({"name": "Offsite", "agent_id": world.agent_id,
                       "root_path": root.to_str().unwrap(), "trash_retention_days": 60,
                       "verify_schedule": {"every": "monthly", "day": 1}}),
            )
            .await,
        StatusCode::OK,
    );
    assert_eq!(scheduled["trash_retention_days"], 60);
    assert_eq!(scheduled["verify_schedule"]["every"], "monthly");

    // One job at a time: its retags would come from here.
    let retags: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE media_library_id = $1
           AND kind NOT IN ('holding_verify')",
    )
    .bind(copy_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(retags, 0);
    assert_eq!(tree(&root), before);
    world.agent.take().unwrap().stop().await;
}

/// A job planned before the library followed another isn't handed out, nor
/// executed, once it does.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_from_before_it_followed_is_refused(pool: PgPool) {
    let mut world = world(&pool, "before", 1).await;
    let root = world.scratch.0.join("other");
    let copy_id = world.library("Copy", world.agent_id, &root).await;
    let steps = json!({"media_library_id": copy_id, "steps": [{"op": "mkdir", "path": "New"}]});
    let job = status(
        world.browser.post("/api/jobs", Some(steps)).await,
        StatusCode::CREATED,
    );
    let mut tx = pool.begin().await.unwrap();
    discurator_server::following::start(
        &mut tx,
        copy_id,
        &serde_json::from_value(
            json!({"kind": "mirror", "source_media_library_id": world.library_id}),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let refused = status(
        world
            .browser
            .post(&format!("/api/jobs/{}/execute", id(&job)), None)
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("is a Mirror of \"Music\""),
        "{refused}"
    );
    // Queued already when it started following.
    sqlx::query("UPDATE jobs SET state = 'queued', queued_at = now() WHERE id = $1")
        .bind(id(&job))
        .execute(&pool)
        .await
        .unwrap();
    world.agent.take().unwrap().stop().await;
    let agent = crate::bulk_jobs::RealAgent::allowing(
        &world.server,
        world.agent_id,
        &world.token,
        &[&world.root, &root],
    )
    .await;
    let ended = job_done(&mut world, &json!(id(&job))).await;
    assert_eq!(ended["state"], "failed", "{ended}");
    assert!(!root.join("New").exists());
    agent.stop().await;
}

/// Everything that lists or counts a Release's files says the same with a
/// Mirror as without.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn its_holdings_dont_count_as_more_files_of_their_releases(pool: PgPool) {
    let mut world = world(&pool, "counts", 2).await;
    let holding = world.holding(0);
    let release_id = world.holding_now(holding).await["release_id"]
        .as_i64()
        .unwrap();
    // A Copy of it, for the Copies' libraries and the export.
    let collection = status(
        world
            .browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    status(
        world
            .browser
            .post(
                "/api/copies",
                Some(
                    json!({"release_id": release_id, "collection_id": id(&collection),
                            "kind": "digital"}),
                ),
            )
            .await,
        StatusCode::CREATED,
    );
    let source = world.library_id;
    let paths = [
        format!("/api/releases/{release_id}/holdings"),
        "/api/releases?has_holdings=true".to_owned(),
        "/api/releases?has_holdings=false".to_owned(),
        format!("/api/releases?media_library_id={source}"),
        format!("/api/copies?collection_id={}", id(&collection)),
        format!("/api/media-libraries/{source}/holdings"),
        format!("/api/media-libraries/{source}/holdings/summary"),
        format!("/api/media-libraries/{source}/holdings/ids"),
    ];
    let mut before = Vec::new();
    for path in &paths {
        before.push(get(&mut world, path).await);
    }
    assert_eq!(before[0][0]["followers"], json!([]));
    let files = before[0][0]["files"].as_array().unwrap().len();
    assert!(files > 1, "{}", before[0]);

    let (copy_id, root) = follower(&mut world).await;
    let missing = get(&mut world, &paths[0]).await;
    assert_eq!(
        missing[0]["followers"],
        json!([{"media_library_id": copy_id, "kind": "mirror", "holding_id": null,
                "in_step": false, "files_behind": files}])
    );
    mirror(&world, copy_id, &root).await;
    let own = of_source(&world, copy_id, holding).await;
    for (path, before) in paths.iter().zip(&before) {
        let mut now = get(&mut world, path).await;
        if *path == paths[0] {
            assert_eq!(
                now[0]["followers"],
                json!([{"media_library_id": copy_id, "kind": "mirror", "holding_id": own,
                        "in_step": true, "files_behind": 0}])
            );
            now[0]["followers"] = json!([]);
        }
        assert_eq!(&now, before, "{path}");
    }
    let of_mirror = get(
        &mut world,
        &format!("/api/releases?media_library_id={copy_id}"),
    )
    .await;
    assert_eq!(of_mirror["total"], 0, "{of_mirror}");
    // The library's own list shows them as any library's.
    let listed = get(
        &mut world,
        &format!("/api/media-libraries/{copy_id}/holdings"),
    )
    .await;
    assert_eq!(listed["total"], 2, "{listed}");
    // A file that differs there is seen from the source's Holding.
    sqlx::query("UPDATE library_files SET sha256 = repeat('0', 64) WHERE holding_id = $1")
        .bind(own)
        .execute(&pool)
        .await
        .unwrap();
    let now = world.holding_now(holding).await;
    assert_eq!(now["followers"][0]["in_step"], false, "{now}");
    assert_eq!(now["followers"][0]["files_behind"], files, "{now}");
    // One of them is right again: so many as differ, not the whole Holding.
    sqlx::query(
        "UPDATE library_files f SET sha256 = s.sha256 FROM library_files s
         WHERE f.holding_id = $1 AND s.media_library_id = $2 AND s.path = f.path
           AND f.path = (SELECT min(path) FROM library_files WHERE holding_id = $1)",
    )
    .bind(own)
    .bind(source)
    .execute(&pool)
    .await
    .unwrap();
    let now = world.holding_now(holding).await;
    assert_eq!(now["followers"][0]["files_behind"], files - 1, "{now}");
    world.agent.take().unwrap().stop().await;
}

/// A Release is deleted while only a Mirror still has files of it, its Agent
/// offline: they are kept as a Removed Holding's, and still to go.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_goes_while_only_a_mirror_has_files_of_it(pool: PgPool) {
    let mut world = world(&pool, "release", 2).await;
    let (copy_id, root) = follower(&mut world).await;
    mirror(&world, copy_id, &root).await;
    let holding = world.holding(0);
    let release_id = world.holding_now(holding).await["release_id"]
        .as_i64()
        .unwrap();
    let release = format!("/api/releases/{release_id}");
    // The source's files keep it, and the Mirror's Holding with it.
    status(world.browser.delete(&release).await, StatusCode::CONFLICT);
    let own = of_source(&world, copy_id, holding).await;
    let files = world.holding_now(own).await["files"].clone();

    let job = status(
        world
            .browser
            .delete(&format!("/api/holdings/{holding}"))
            .await,
        StatusCode::ACCEPTED,
    );
    job_done(&mut world, &job["job_id"]).await;
    world.agent.take().unwrap().stop().await;
    status(world.browser.delete(&release).await, StatusCode::NO_CONTENT);
    status(
        world.browser.get(&format!("/api/holdings/{own}")).await,
        StatusCode::NOT_FOUND,
    );
    let kept: (i64, i64, String, i32) = sqlx::query_as(
        "SELECT id, release_id, folder, number FROM removed_holdings WHERE media_library_id = $1",
    )
    .bind(copy_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((kept.1, kept.3), (release_id, 1));
    let still: Vec<(String, String)> = sqlx::query_as(
        "SELECT path, sha256 FROM removed_holding_files
         WHERE removed_holding_id = $1 AND trashed_file_id IS NULL ORDER BY path",
    )
    .bind(kept.0)
    .fetch_all(&pool)
    .await
    .unwrap();
    let was: Vec<(String, String)> = files
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap().to_owned(),
                file["sha256"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(still, was);
    for (path, _) in &still {
        assert!(root.join(path).exists(), "{path}");
    }
    let follow = follows(&mut world, copy_id, |it| {
        it["behind"]["holdings"] == 1 && it["behind"]["bytes"] == 0
    })
    .await;
    assert_eq!(follow["behind"]["files"], still.len(), "{follow}");
}

/// Deleting a follower forgets its Holdings and leaves the files; undo makes
/// neither it nor its following again, nor stops one.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_a_follower_leaves_its_files_and_undo_leaves_following_alone(pool: PgPool) {
    let mut world = world(&pool, "deleted", 1).await;
    let (copy_id, root) = follower(&mut world).await;
    mirror(&world, copy_id, &root).await;
    let path = format!("/api/media-libraries/{copy_id}");
    let sets = |world: &mut World| {
        let browser = world.server.browser();
        async move {
            let mut browser = browser;
            status(
                browser
                    .get(&format!("/api/history/media_library/{copy_id}"))
                    .await,
                StatusCode::OK,
            )
        }
    };
    let made = sets(&mut world).await;
    let made = made["change_sets"][0].clone();
    let preview = get(&mut world, &format!("/api/change-sets/{}/undo", id(&made))).await;
    assert_eq!(preview["possible"], false, "{preview}");
    assert_eq!(preview["objects"][0]["left_out"][0]["field"], "follows");

    let before = tree(&root);
    status(world.browser.delete(&path).await, StatusCode::NO_CONTENT);
    assert_eq!(tree(&root), before);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM holdings WHERE media_library_id = $1")
        .bind(copy_id)
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    let source = own_library(&mut world).await;
    assert_eq!(source["followed_by"], json!([]));

    let deleted = sets(&mut world).await["change_sets"][0].clone();
    let undone = status(
        world
            .browser
            .post(&format!("/api/change-sets/{}/undo", id(&deleted)), None)
            .await,
        StatusCode::OK,
    );
    assert!(undone.is_object(), "{undone}");
    let back = library(&mut world, copy_id).await;
    assert_eq!(back["name"], "Copy");
    assert_eq!(back["follows"], Value::Null, "{back}");
    world.agent.take().unwrap().stop().await;
}
