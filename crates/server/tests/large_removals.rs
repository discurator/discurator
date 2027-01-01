//! A Mirror whose source looks empty (#1172, ADR 0021): it pauses before too
//! many of its Holdings go, and an Administrator says whether they do; what the
//! source has again is matched and not copied; a trickle of removals is
//! caught, and few or a small part of them never are. Then what Administrators
//! are told: each problem once when it starts, until it is solved, and trying
//! again now, which changes nothing about the tries made by themselves.

use std::{path::Path, time::Duration};

use axum::http::StatusCode;
use discurator_agent::fixtures::library;
use discurator_server::following;
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{self, World, id, status},
    mirrors::{Mirror, PACE, files, trash},
    support::{self, EventStream},
};

/// A library of `albums` albums, and its Mirror, in step.
pub(crate) async fn mirrored(pool: &PgPool, name: &str, albums: usize) -> (World, Mirror) {
    let mut world = bulk_jobs::world(pool, name, albums).await;
    following::start_checking(world.server.state.clone(), PACE);
    let mirror = Mirror::new(
        &mut world.browser,
        world.agent_id,
        world.scratch.0.join("other"),
        (world.library_id, world.root.clone()),
    )
    .await;
    mirror.in_step(&world.server.state).await;
    (world, mirror)
}

/// Move everything in `from` to `to`, as mounting a disk or losing it does.
pub(crate) fn shift(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        std::fs::rename(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

pub(crate) async fn get(world: &mut World, uri: &str) -> Value {
    status(world.browser.get(uri).await, StatusCode::OK)
}

/// Scan the source.
pub(crate) async fn scan(world: &mut World) {
    let uri = format!("/api/media-libraries/{}/scans", world.library_id);
    let scan = status(
        world
            .browser
            .post(&uri, Some(json!({"look_up": false})))
            .await,
        StatusCode::CREATED,
    );
    for _ in 0..1500 {
        let scan = get(world, &format!("/api/scans/{}", id(&scan))).await;
        if scan["state"] != "running" && scan["unmatched"] == 0 {
            assert_eq!(scan["state"], "succeeded", "{scan}");
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Scan never ended");
}

/// Confirm what the Scan of the source found, as new Releases.
pub(crate) async fn confirm(world: &mut World) {
    let uri = format!("/api/media-libraries/{}/found-albums", world.library_id);
    let page = get(world, &format!("{uri}?limit=500&state=pending")).await;
    let ids: Vec<i64> = page["found_albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    let choice = json!({"ids": ids, "release": {"from": "tags"}, "copy": {"kind": "holding_only"}});
    status(
        world
            .browser
            .post(&format!("{uri}/choose"), Some(choice))
            .await,
        StatusCode::OK,
    );
    status(
        world
            .browser
            .post(&format!("{uri}/confirm"), Some(json!({"ids": ids})))
            .await,
        StatusCode::OK,
    );
}

/// The Mirror's `follows`, once it is as `wanted` says.
pub(crate) async fn follows(
    world: &mut World,
    mirror: &Mirror,
    wanted: impl Fn(&Value) -> bool,
) -> Value {
    let mut last = Value::Null;
    for _ in 0..1500 {
        last = get(world, &format!("/api/media-libraries/{}", mirror.id)).await["follows"].clone();
        if wanted(&last) {
            return last;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the Mirror never got there: {last}");
}

fn paused(follows: &Value) -> bool {
    follows["state"] == "paused"
}

/// The kinds of a Mirror's problems.
pub(crate) fn kinds(follows: &Value) -> Vec<&str> {
    follows["problems"]
        .as_array()
        .unwrap()
        .iter()
        .map(|problem| problem["kind"].as_str().unwrap())
        .collect()
}

async fn answer(world: &mut World, mirror: &Mirror, body: Value, wanted: StatusCode) -> Value {
    let uri = format!("/api/media-libraries/{}/resume", mirror.id);
    status(world.browser.post(&uri, Some(body)).await, wanted)
}

async fn removals(world: &mut World, mirror: &Mirror, query: &str) -> Value {
    get(
        world,
        &format!("/api/media-libraries/{}/removals?{query}", mirror.id),
    )
    .await
}

/// Let whatever is under way end, and a few rounds go by.
pub(crate) async fn a_while(world: &World) {
    for _ in 0..1500 {
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM jobs WHERE state IN ('planned', 'queued', 'running'))",
        )
        .fetch_one(&world.server.state.db)
        .await
        .unwrap();
        if !busy {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// The problems Administrators have been told of so far.
pub(crate) async fn told(events: &mut EventStream) -> Vec<String> {
    let mut told = Vec::new();
    while let Ok(event) = tokio::time::timeout(Duration::from_millis(300), events.next()).await {
        let Some(data) = event.data else { continue };
        if data["type"] == "following_problem" {
            told.push(data["kind"].as_str().unwrap().to_owned());
        }
    }
    told
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_source_that_looks_empty_pauses_its_mirror_until_it_is_back(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "removal-back", 12).await;
    let state = world.server.state.clone();
    let mut events = world.server.events().await;
    let before = files(&mirror.root);
    let size: i64 = sqlx::query_scalar(
        "SELECT sum(size)::bigint FROM library_files WHERE media_library_id = $1",
    )
    .bind(mirror.id)
    .fetch_one(&pool)
    .await
    .unwrap();

    let aside = world.scratch.0.join("aside");
    shift(&world.root, &aside);
    scan(&mut world).await;
    let follow = follows(&mut world, &mirror, paused).await;
    assert_eq!(follow["paused"], "large_removal");
    assert_eq!(
        follow["removals"],
        json!({"holdings": 12, "files": before.len(), "bytes": size})
    );
    assert_eq!(follow["last_answer"], Value::Null);
    a_while(&world).await;
    assert_eq!(files(&mirror.root), before);
    assert_eq!(trash(&mirror.root), Vec::<String>::new());
    let follow = follows(&mut world, &mirror, paused).await;
    assert_eq!(kinds(&follow), ["large_removal"]);
    assert_eq!(follow["problems"][0]["since"], follow["paused_at"]);
    assert_eq!(follow["problems"][0]["files"], before.len());
    assert_eq!(told(&mut events).await, ["large_removal"]);

    // What would go is listed, a page at a time.
    let first = removals(&mut world, &mirror, "limit=5").await;
    assert_eq!(first["total"], 12);
    let second = removals(&mut world, &mirror, "limit=500&offset=5").await;
    let all: Vec<&Value> = [&first, &second]
        .into_iter()
        .flat_map(|page| page["removals"].as_array().unwrap())
        .collect();
    assert_eq!(all.len(), 12);
    let sum = |field: &str| -> i64 { all.iter().map(|it| it[field].as_i64().unwrap()).sum() };
    assert_eq!((sum("files"), sum("bytes")), (before.len() as i64, size));
    assert!(all.iter().all(|it| it["title"]["original"].is_string()
        && it["artist_credit"].is_object()
        && it["answer"].is_null()
        && it["holding_id"].is_number()));
    assert_eq!(removals(&mut world, &mirror, "kept=true").await["total"], 0);
    let listed = mirror.list(&mut world.browser, "waits_for=admin").await;
    assert_eq!(listed.len(), 12);

    // Verify still runs.
    let verify = status(
        world
            .browser
            .post(
                &format!("/api/holdings/{}/verify", all[0]["holding_id"]),
                None,
            )
            .await,
        StatusCode::ACCEPTED,
    );
    let mut verified = Value::Null;
    for _ in 0..1500 {
        verified = get(&mut world, &format!("/api/jobs/{}", verify["job_id"])).await;
        if verified["state"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(verified["state"], "succeeded", "{verified}");

    // The disk is back, a part of it first: nothing goes while some waits.
    let mut folders: Vec<_> = std::fs::read_dir(&aside).unwrap().flatten().collect();
    folders.sort_by_key(|folder| folder.path());
    let last = folders.pop().unwrap();
    for folder in folders {
        std::fs::rename(folder.path(), world.root.join(folder.file_name())).unwrap();
    }
    scan(&mut world).await;
    confirm(&mut world).await;
    let left = follows(&mut world, &mirror, |it| {
        paused(it) && it["removals"]["holdings"].as_i64().unwrap() < 12
    })
    .await["removals"]["holdings"]
        .clone();
    a_while(&world).await;
    assert_eq!(files(&mirror.root), before);
    let follow = follows(&mut world, &mirror, paused).await;
    assert!(follow["removals"]["holdings"].as_i64().unwrap() <= left.as_i64().unwrap());
    std::fs::rename(last.path(), world.root.join(last.file_name())).unwrap();
    scan(&mut world).await;
    confirm(&mut world).await;

    // All of it is matched by its audio, and none copied again.
    let follow = follows(&mut world, &mirror, |it| it["state"] == "in_step").await;
    assert_eq!(kinds(&follow), Vec::<&str>::new());
    assert_eq!(follow["removals"], Value::Null);
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), before);
    assert_eq!(trash(&mirror.root), Vec::<String>::new());
    assert_eq!(told(&mut events).await, Vec::<String>::new());
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_admin_keeps_or_removes_what_waits(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "removal-answer", 12).await;
    let state = world.server.state.clone();
    let me = id(&get(&mut world, "/api/me").await);
    let before = files(&mirror.root);
    // Nothing to answer yet.
    let remove = |holdings: i64| json!({"removals": "remove", "holdings": holdings});
    let keep = json!({"removals": "keep"});
    answer(&mut world, &mirror, remove(12), StatusCode::CONFLICT).await;
    answer(&mut world, &mirror, keep.clone(), StatusCode::CONFLICT).await;

    let aside = world.scratch.0.join("aside");
    shift(&world.root, &aside);
    scan(&mut world).await;
    follows(&mut world, &mirror, paused).await;
    // One of the Releases is deleted meanwhile, which forgets its Holding.
    let page = removals(&mut world, &mirror, "").await;
    let release = &page["removals"][0]["release_id"];
    status(
        world
            .browser
            .delete(&format!("/api/releases/{release}"))
            .await,
        StatusCode::NO_CONTENT,
    );
    a_while(&world).await;
    assert_eq!(files(&mirror.root), before);
    let page = removals(&mut world, &mirror, "").await;
    assert_eq!(page["total"], 12);
    let forgotten = &page["removals"][0];
    assert_eq!(&forgotten["release_id"], release);
    assert_eq!(forgotten["holding_id"], Value::Null);
    assert_eq!(forgotten["artist_credit"], Value::Null);
    assert!(forgotten["title"]["original"].is_string());

    // Kept: they stay, and count as in step.
    let library = answer(&mut world, &mirror, keep.clone(), StatusCode::OK).await;
    let follow = &library["follows"];
    assert_eq!(follow["paused"], Value::Null);
    assert_eq!(follow["kept_holdings"], 12);
    assert_eq!(follow["last_answer"]["removals"], "keep");
    assert_eq!(follow["last_answer"]["answered_by"], me);
    assert_eq!(kinds(follow), Vec::<&str>::new());
    follows(&mut world, &mirror, |it| it["state"] == "in_step").await;
    a_while(&world).await;
    assert_eq!(files(&mirror.root), before);
    let kept = removals(&mut world, &mirror, "kept=true").await;
    assert_eq!(kept["total"], 12);
    assert_eq!(kept["removals"][3]["answer"], "keep");
    assert_eq!(
        removals(&mut world, &mirror, "kept=false").await["total"],
        0
    );
    let listed = mirror.list(&mut world.browser, "kept=true").await;
    assert_eq!(listed.len(), 11);
    assert_eq!(listed[0]["following"]["in_step"], true);
    assert_eq!(listed[0]["following"]["waits_for"], Value::Null);
    answer(&mut world, &mirror, keep, StatusCode::CONFLICT).await;

    // An album at the place of one that is kept waits, and says for what.
    let folder = listed[0]["folder"].as_str().unwrap().to_owned();
    let at = world.root.join(&folder);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    library::album(
        &world.root,
        &folder,
        ("Someone Else", "Another Album", "1999"),
        2,
        9_999,
    );
    scan(&mut world).await;
    confirm(&mut world).await;
    let mut message = None;
    for _ in 0..1500 {
        message = sqlx::query_scalar::<_, String>("SELECT message FROM following_failures LIMIT 1")
            .fetch_optional(&pool)
            .await
            .unwrap();
        if message.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        message.as_deref().unwrap().contains("it is kept"),
        "{message:?}"
    );
    assert_eq!(files(&mirror.root), before);

    // Removed after all: only as many as the Administrator was shown.
    let said = answer(
        &mut world,
        &mirror,
        json!({"removals": "remove"}),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert!(said.to_string().contains("how many Holdings"), "{said}");
    let said = answer(&mut world, &mirror, remove(11), StatusCode::CONFLICT).await;
    assert!(said.to_string().contains("12 Holdings"), "{said}");
    assert_eq!(files(&mirror.root), before);
    let library = answer(&mut world, &mirror, remove(12), StatusCode::OK).await;
    // That was no answer to a pause.
    assert_eq!(library["follows"]["last_answer"]["removals"], "keep");
    // What was in the way is gone, so the album that waited gets there: now
    // when tried again, else in a few minutes.
    follows(&mut world, &mirror, |it| it["kept_holdings"] == 0).await;
    a_while(&world).await;
    let uri = format!("/api/media-libraries/{}/try-again", mirror.id);
    status(world.browser.post(&uri, None).await, StatusCode::ACCEPTED);
    mirror.in_step(&state).await;
    let mut gone: Vec<String> = before.keys().cloned().collect();
    gone.sort();
    assert_eq!(trash(&mirror.root), gone);
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_trickle_of_removals_pauses_it_and_few_or_a_small_part_dont(pool: PgPool) {
    let _turn = support::turn().await;
    let (mut world, mirror) = mirrored(&pool, "removal-trickle", 14).await;
    let state = world.server.state.clone();
    let holdings: Vec<i64> = world.holdings.values().copied().collect();
    let remove = async |world: &mut World, holding: i64| {
        status(
            world
                .browser
                .delete(&format!("/api/holdings/{holding}"))
                .await,
            StatusCode::ACCEPTED,
        );
        a_while(world).await;
    };
    // Ten may go, though they are most of the library.
    for holding in &holdings[..10] {
        status(
            world
                .browser
                .delete(&format!("/api/holdings/{holding}"))
                .await,
            StatusCode::ACCEPTED,
        );
    }
    a_while(&world).await;
    mirror.in_step(&state).await;
    let in_trash = trash(&mirror.root).len();
    assert_eq!(in_trash, 20);

    // One more is eleven in a day.
    let before = files(&mirror.root);
    remove(&mut world, holdings[10]).await;
    let follow = follows(&mut world, &mirror, paused).await;
    assert_eq!(follow["removals"]["holdings"], 1);
    assert_eq!(files(&mirror.root), before);
    let body = json!({"removals": "remove", "holdings": 1});
    let library = answer(&mut world, &mirror, body, StatusCode::OK).await;
    assert_eq!(library["follows"]["last_answer"]["removals"], "remove");
    mirror.in_step(&state).await;
    assert_eq!(trash(&mirror.root).len(), in_trash + 2);

    // Those before the answer count no more.
    remove(&mut world, holdings[11]).await;
    mirror.in_step(&state).await;
    assert_eq!(trash(&mirror.root).len(), in_trash + 4);

    // In a library of 250, eleven are less than 5%.
    sqlx::query("UPDATE following_libraries SET answered_at = now() - interval '2 days'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "WITH filler AS (
             INSERT INTO holdings (release_id, media_library_id, number, folder)
             SELECT (SELECT min(release_id) FROM holdings), $1, 1, 'Filler ' || n
             FROM generate_series(1, 236) n RETURNING *)
         INSERT INTO holdings (release_id, media_library_id, number, folder, source_holding_id)
         SELECT release_id, $2, number, folder, id FROM filler",
    )
    .bind(world.library_id)
    .bind(mirror.id)
    .execute(&pool)
    .await
    .unwrap();
    let gone: i64 = sqlx::query_scalar("SELECT count(*) FROM removed_holdings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(gone, 12);
    remove(&mut world, holdings[12]).await;
    mirror.settled(&state, 0).await;
    assert_eq!(trash(&mirror.root).len(), in_trash + 6);
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn admins_are_told_once_and_can_have_it_tried_again(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = bulk_jobs::world(&pool, "removal-problems", 2).await;
    let state = world.server.state.clone();
    let mut events = world.server.events().await;
    let root = world.scratch.0.join("other");
    let source = (world.library_id, world.root.clone());
    let mirror = Mirror::new(&mut world.browser, world.agent_id, root.clone(), source).await;
    // Its folder was looked at, and empty; and then something else is where a
    // file goes.
    sqlx::query("UPDATE following_dry_runs SET state = 'started'")
        .execute(&pool)
        .await
        .unwrap();
    let path = files(&world.root).into_keys().next().unwrap();
    let at = root.join(&path);
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(&at, b"someone's").unwrap();
    following::start_checking(state.clone(), PACE);
    mirror.settled(&state, 1).await;
    let failures = async || -> (i32, chrono::DateTime<chrono::Utc>) {
        sqlx::query_as("SELECT failures, next_try_at FROM following_failures")
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let has_failed = async |times: i32| {
        for _ in 0..1500 {
            if failures().await.0 == times {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never failed {times} times: {:?}", failures().await);
    };
    has_failed(1).await;
    let follow = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(kinds(&follow), Vec::<&str>::new());

    // Twice more by itself, and it is a problem.
    for times in [2, 3] {
        mirror.try_again(&state).await;
        has_failed(times).await;
    }
    let follow = follows(&mut world, &mirror, |it| !kinds(it).is_empty()).await;
    let problem = &follow["problems"][0];
    assert_eq!(problem["kind"], "failing_files");
    assert_eq!(problem["files"], 1);
    assert_eq!(problem["failing"][0]["path"], path);
    let size = std::fs::metadata(world.root.join(&path)).unwrap().len();
    assert_eq!(problem["failing"][0]["size"], size);
    assert_eq!(problem["failing"][0]["failures"], 3);
    let why = problem["failing"][0]["message"].as_str().unwrap();
    assert!(why.contains("something else"), "{why}");
    assert_eq!(told(&mut events).await, ["failing_files"]);

    // It has been behind for more than a week.
    sqlx::query("UPDATE following_libraries SET behind_since = now() - interval '6 days'")
        .execute(&pool)
        .await
        .unwrap();
    following::check(&state, mirror.id).await.unwrap();
    assert_eq!(told(&mut events).await, Vec::<String>::new());
    sqlx::query("UPDATE following_libraries SET behind_since = now() - interval '8 days'")
        .execute(&pool)
        .await
        .unwrap();
    following::check(&state, mirror.id).await.unwrap();
    let follow = follows(&mut world, &mirror, |it| kinds(it).len() == 2).await;
    assert_eq!(kinds(&follow), ["behind", "failing_files"]);
    assert_eq!(follow["problems"][0]["since"], follow["behind_since"]);
    assert_eq!(told(&mut events).await, ["behind"]);

    // Tried again by hand while the cause is there: it fails again, which
    // changes neither how often it has nor when it is tried by itself.
    let before = failures().await;
    let uri = format!("/api/media-libraries/{}/try-again", mirror.id);
    let failed_at = "SELECT failed_at FROM following_failures";
    let was: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(failed_at)
        .fetch_one(&pool)
        .await
        .unwrap();
    status(world.browser.post(&uri, None).await, StatusCode::ACCEPTED);
    for round in 0.. {
        let now: chrono::DateTime<chrono::Utc> = sqlx::query_scalar(failed_at)
            .fetch_one(&pool)
            .await
            .unwrap();
        if now > was {
            break;
        }
        assert!(round < 1500, "it was never tried again");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    a_while(&world).await;
    assert_eq!(failures().await, before);
    let follow = follows(&mut world, &mirror, |_| true).await;
    assert_eq!(kinds(&follow), ["behind", "failing_files"]);
    assert_eq!(told(&mut events).await, Vec::<String>::new());

    // And once it is gone: both problems end, long before the next try.
    std::fs::remove_file(&at).unwrap();
    status(world.browser.post(&uri, None).await, StatusCode::ACCEPTED);
    mirror.in_step(&state).await;
    let follow = follows(&mut world, &mirror, |it| it["state"] == "in_step").await;
    assert_eq!(kinds(&follow), Vec::<&str>::new());
    assert_eq!(told(&mut events).await, Vec::<String>::new());

    // Only a library that follows another can be asked.
    let own = world.library_id;
    for (library, wanted) in [
        (own, StatusCode::CONFLICT),
        (999_999, StatusCode::NOT_FOUND),
    ] {
        let uri = format!("/api/media-libraries/{library}");
        status(
            world.browser.post(&format!("{uri}/try-again"), None).await,
            wanted,
        );
        status(world.browser.get(&format!("{uri}/removals")).await, wanted);
        let body = json!({"removals": "keep"});
        status(
            world
                .browser
                .post(&format!("{uri}/resume"), Some(body))
                .await,
            wanted,
        );
    }
    world.agent.take().unwrap().stop().await;
}
