//! Mirrors on their source's Agent (#441, ADR 0021): the real Agent keeps a
//! second folder the same as a library's through everything that changes the
//! library: a first copy, Rips finished, the catalogue edited, a new cover, a
//! new pattern, a new Rip, a removal, and files in the way. After each, the
//! two folders are the same hash for hash, no file is the same data as
//! another, the rows say what is on the disk, and the trash holds what it
//! should and nothing else. An Agent stopped anywhere carries on.

use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use axum::http::StatusCode;
use discurator_protocol::Verdict;
use discurator_server::{AppState, following};
use serde_json::{Value, json};
use sqlx::PgPool;

use crate::{
    bulk_jobs::{self, bulk_in, id, status},
    holdings::{self, RealAgent, World, catalogue, png, sha256, staged},
    repairs::retag,
    support::{self, Browser, Part},
};

/// Soon enough for a test.
pub(crate) const PACE: following::Pace = following::Pace {
    look: Duration::from_millis(50),
    settle: Duration::from_millis(100),
};

/// A Mirror of the library `source`, and where both are.
pub(crate) struct Mirror {
    pub(crate) id: i64,
    pub(crate) root: PathBuf,
    pub(crate) source: (i64, PathBuf),
}

/// The paths of the files outside the trash under `root`.
pub(crate) fn paths(root: &Path) -> Vec<String> {
    let (mut paths, _) = World::tree(root);
    paths.retain(|path| !path.starts_with(".discurator-staging/"));
    paths
}

/// The files outside the trash under `root`, by path: their hashes and
/// inodes. It reads every one whole, which takes long in a build for tests:
/// to look again and again while a big file is on its way, use [`paths`] or
/// `mirrors_apart::arrived`.
pub(crate) fn files(root: &Path) -> BTreeMap<String, (String, u64)> {
    paths(root)
        .into_iter()
        .map(|path| {
            let at = root.join(&path);
            let meta = std::fs::metadata(&at).unwrap();
            assert_eq!(meta.nlink(), 1, "{path} has another name");
            let hash = sha256(&std::fs::read(&at).unwrap()).to_string();
            (path, (hash, meta.ino()))
        })
        .collect()
}

/// The files in the trash under `root`, without the folder each went with.
pub(crate) fn trash(root: &Path) -> Vec<String> {
    let (_, trash) = World::tree(root);
    let mut trash: Vec<String> = trash
        .iter()
        .map(|path| path.splitn(3, '/').nth(2).unwrap().to_owned())
        .collect();
    trash.sort();
    trash
}

fn hashes(files: &BTreeMap<String, (String, u64)>) -> BTreeMap<&str, &str> {
    files
        .iter()
        .map(|(path, (hash, _))| (path.as_str(), hash.as_str()))
        .collect()
}

impl Mirror {
    /// Make one at `root` of `source`, on the Agent `agent_id`.
    pub(crate) async fn new(
        browser: &mut Browser,
        agent_id: i64,
        root: PathBuf,
        source: (i64, PathBuf),
    ) -> Self {
        let made = status(
            browser
                .post(
                    "/api/media-libraries",
                    Some(json!({
                        "name": "Second disk", "agent_id": agent_id,
                        "root_path": root.to_str().unwrap(),
                        "follows": {"kind": "mirror", "source_media_library_id": source.0},
                    })),
                )
                .await,
            StatusCode::CREATED,
        );
        assert_eq!(made["trash_retention_days"], 30, "{made}");
        let from = status(
            browser
                .get(&format!("/api/media-libraries/{}", source.0))
                .await,
            StatusCode::OK,
        );
        assert_eq!(
            made["follows"]["same_agent"],
            from["agent_id"] == agent_id,
            "{made}"
        );
        Self {
            id: id(&made),
            root,
            source,
        }
    }

    /// Whether nothing is left to be done, for now, but what `waiting` (how
    /// many of the source's Holdings) waits for: compared afresh, with no
    /// job of any kind left.
    pub(crate) async fn is_in_step(&self, state: &AppState, waiting: usize) -> bool {
        let busy: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM jobs
                            WHERE cut_off OR state IN ('planned', 'queued', 'running'))
                 OR EXISTS (SELECT 1 FROM transfers WHERE state IN ('copying', 'removing'))
                 OR EXISTS (SELECT 1 FROM following_dry_runs
                            WHERE state IN ('reading', 'confirming'))",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        !busy
            && following::check(state, self.id)
                .await
                .is_ok_and(|differences| differences.len() == waiting)
    }

    /// Wait until it [is in step](Self::is_in_step), and check everything
    /// that is so then.
    pub(crate) async fn in_step(&self, state: &AppState) {
        self.settled(state, 0).await;
        let (ours, theirs) = (files(&self.root), files(&self.source.1));
        assert_eq!(hashes(&ours), hashes(&theirs));
        let inodes: BTreeSet<u64> = ours.values().map(|(_, inode)| *inode).collect();
        for (path, (_, inode)) in &theirs {
            assert!(!inodes.contains(inode), "{path} is the source's own file");
        }
    }

    pub(crate) async fn settled(&self, state: &AppState, waiting: usize) {
        if self.settles_within(90, state, waiting).await {
            self.recorded(state).await;
            return;
        }
        // Told at once: CI ends a test after three minutes (#1269).
        eprintln!("not in step after 90 s: {}", self.told(state).await);
        // One that is only slow gets there, and one that is stuck doesn't.
        let slow = self.settles_within(45, state, waiting).await;
        let how = if slow { "slow" } else { "stuck" };
        panic!("never in step, {how}: {}", self.told(state).await);
    }

    /// Whether it is in step, three times in a row, before `seconds` are over.
    async fn settles_within(&self, seconds: u64, state: &AppState, waiting: usize) -> bool {
        let began = Instant::now();
        let mut quiet = 0;
        while began.elapsed() < Duration::from_secs(seconds) {
            quiet = if self.is_in_step(state, waiting).await {
                quiet + 1
            } else {
                0
            };
            if quiet == 3 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// All there is to know about how the Mirror stands.
    async fn told(&self, state: &AppState) -> String {
        let left = following::check(state, self.id).await;
        let rows: serde_json::Value = sqlx::query_scalar(
            "SELECT jsonb_build_object(
                 'now', now(),
                 'library', (SELECT to_jsonb(f) FROM following_libraries f
                             WHERE f.media_library_id = $1),
                 'failures', (SELECT jsonb_agg(to_jsonb(w)) FROM following_failures w),
                 'transfers', (SELECT jsonb_agg(to_jsonb(t)) FROM transfers t
                               WHERE t.state IN ('copying', 'removing')),
                 'jobs', (SELECT jsonb_agg(to_jsonb(j) ORDER BY j.id) FROM (
                              SELECT j.*, (SELECT jsonb_agg(r.outcome ORDER BY r.operation)
                                           FROM job_results r WHERE r.job_id = j.id) AS results
                              FROM jobs j ORDER BY j.id DESC LIMIT 5) j))",
        )
        .bind(self.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        let agents: Vec<i64> = sqlx::query_scalar("SELECT id FROM agents ORDER BY id")
            .fetch_all(&state.db)
            .await
            .unwrap();
        let online: Vec<i64> = agents
            .into_iter()
            .filter(|id| state.connections.is_online(*id))
            .collect();
        let there: Vec<String> = files(&self.root).into_keys().collect();
        format!("{left:?}\n{rows:#}\nAgents online: {online:?}, on the disk: {there:?}")
    }

    /// The rows say what is on the disk and in the trash, and copies say of
    /// themselves what the source's rows do.
    async fn recorded(&self, state: &AppState) {
        let rows: Vec<(String, String)> =
            sqlx::query_as("SELECT path, sha256 FROM library_files WHERE media_library_id = $1")
                .bind(self.id)
                .fetch_all(&state.db)
                .await
                .unwrap();
        let on_disk = files(&self.root);
        let rows: BTreeMap<&str, &str> = rows
            .iter()
            .map(|(path, hash)| (path.as_str(), hash.as_str()))
            .collect();
        for (path, hash) in &rows {
            assert_eq!(hashes(&on_disk).get(path), Some(hash), "{path}");
        }
        let trashed: Vec<(String, i64)> = sqlx::query_as(
            "SELECT path, size FROM trashed_files WHERE media_library_id = $1 ORDER BY path",
        )
        .bind(self.id)
        .fetch_all(&state.db)
        .await
        .unwrap();
        let (_, mut there) = World::tree(&self.root);
        there.sort();
        let mut recorded: Vec<String> = Vec::new();
        for (path, size) in trashed {
            assert_eq!(
                std::fs::metadata(self.root.join(&path)).unwrap().len(),
                size as u64,
                "{path}"
            );
            recorded.push(path);
        }
        recorded.sort();
        assert_eq!(recorded, there);
        let told_apart: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM library_files m
             JOIN library_files s ON s.media_library_id = $2 AND s.path = m.path
                                 AND s.sha256 = m.sha256
             WHERE m.media_library_id = $1
               AND (m.kind, m.track_id, m.rip_id, m.size, m.audio_sha256, m.audio_format,
                    m.embedded_cover, m.tags_sha256)
                   IS DISTINCT FROM
                   (s.kind, s.track_id, s.rip_id, s.size, s.audio_sha256, s.audio_format,
                    s.embedded_cover, s.tags_sha256)",
        )
        .bind(self.id)
        .bind(self.source.0)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(told_apart, 0, "rows that say otherwise than the source's");
        // The jobs that keep it are the server's own.
        let odd: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs
             WHERE media_library_id = $1 AND created_by IS NOT NULL
               AND kind IN ('mirror_holding', 'mirror_removal')",
        )
        .bind(self.id)
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(odd, 0);
    }

    /// The Mirror's own list of Holdings, with `query`.
    pub(crate) async fn list(&self, browser: &mut Browser, query: &str) -> Vec<Value> {
        let page = status(
            browser
                .get(&format!(
                    "/api/media-libraries/{}/holdings?{query}",
                    self.id
                ))
                .await,
            StatusCode::OK,
        );
        page["holdings"].as_array().unwrap().clone()
    }

    /// Let what failed be tried again now.
    pub(crate) async fn try_again(&self, state: &AppState) {
        for sql in [
            "UPDATE following_failures SET next_try_at = now() WHERE media_library_id = $1",
            "UPDATE following_libraries SET look_at = now(), rests_until = NULL
             WHERE media_library_id = $1",
        ] {
            sqlx::query(sql)
                .bind(self.id)
                .execute(&state.db)
                .await
                .unwrap();
        }
    }
}

/// A world with one library, `music`, and a Mirror of it in `second`.
async fn mirrored(pool: &PgPool, name: &str, proxied: bool) -> (World, Mirror) {
    let mut world = holdings::world_with(pool, name, &["music", "second"], proxied).await;
    // The helper makes a library of each folder.
    let (own, root) = world.libraries.pop().unwrap();
    status(
        world
            .browser
            .delete(&format!("/api/media-libraries/{own}"))
            .await,
        StatusCode::NO_CONTENT,
    );
    following::start_checking(world.server.state.clone(), PACE);
    let source = world.libraries[0].clone();
    let mirror = Mirror::new(&mut world.browser, world.agent_id, root, source).await;
    (world, mirror)
}

pub(crate) async fn front(world: &mut World, release_id: i64, image: &[u8]) {
    let response = world
        .browser
        .upload(
            &format!("/api/releases/{release_id}/images"),
            &[
                Part::Text("kind", "front"),
                Part::File("file", "front.png", "image/png", image),
            ],
        )
        .await;
    status(response, StatusCode::CREATED);
}

/// The body that saves `library` as it is.
pub(crate) fn settings(library: &Value) -> Value {
    let fields = [
        "name",
        "agent_id",
        "root_path",
        "folder_pattern",
        "medium_pattern",
        "track_pattern",
        "path_variants",
        "tag_variants",
        "embed_front_cover",
        "write_cover_sidecar",
        "trash_retention_days",
        "excluded_paths",
    ];
    fields
        .into_iter()
        .map(|field| (field.to_owned(), library[field].clone()))
        .collect::<serde_json::Map<String, Value>>()
        .into()
}

/// Give the library `library_id` a new pattern, and rename all its Holdings
/// by it.
pub(crate) async fn rename_all(world: &mut World, library_id: i64, folder_pattern: &str) {
    let uri = format!("/api/media-libraries/{library_id}");
    let mut library = settings(&world.get(&uri).await);
    library["folder_pattern"] = json!(folder_pattern);
    status(world.browser.put(&uri, library).await, StatusCode::OK);
    let all = world.get(&format!("{uri}/holdings?limit=500")).await;
    let ids: Vec<i64> = all["holdings"].as_array().unwrap().iter().map(id).collect();
    let bulk = status(
        world
            .browser
            .post(
                &format!("{uri}/bulk-jobs"),
                Some(json!({"action": "rename", "holding_ids": ids})),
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
    let done = bulk_in(&mut world.browser, bulk_id, &["finished"]).await;
    assert_eq!(done["counts"]["succeeded"], ids.len(), "{done}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mirror_is_the_same_after_everything_that_changes_its_source(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-all", false).await;
    everything(&mut world, &mirror).await;
    world.agent.stop().await;
}

/// Change the source of `mirror` in every way there is, one after another,
/// and check the Mirror after each.
pub(crate) async fn everything(world: &mut World, mirror: &Mirror) {
    let pool = world.server.state.db.clone();
    let state = world.server.state.clone();
    let (music, _) = mirror.source.clone();
    let source = mirror.source.clone();
    let none: Vec<String> = Vec::new();
    let album = catalogue(&mut world.browser, "Field Recordings").await;

    // A Rip finished, into a new Holding.
    let morning: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    let first = staged(album.discs[0], &source, &morning, Verdict::Accurate);
    world.rip(&first).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root).len(), 2);
    let listed = mirror.list(&mut world.browser, "in_step=true").await;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0]["following"],
        json!({"in_step": true, "kept": false, "waits_for": null, "error": null, "next_try_at": null})
    );
    assert!(
        mirror
            .list(&mut world.browser, "in_step=false")
            .await
            .is_empty()
    );

    // Another Disc of it.
    let dusk = staged(
        album.discs[1],
        &source,
        &[b"\xff\xf8dusk"],
        Verdict::Accurate,
    );
    world.rip(&dusk).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root).len(), 3);

    // A new front cover, and another: beside the files and in them.
    front(world, album.release_id, &png(200)).await;
    world.settle().await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root).len(), 4);
    front(world, album.release_id, &png(20)).await;
    world.settle().await;
    mirror.in_step(&state).await;

    // The catalogue edited, so that a file's tags change.
    world
        .retitle(album.release_id, "Noon", "Midday", None)
        .await;
    let holding = id(&world.holdings(album.release_id).await[0]);
    world.settle().await;
    mirror.in_step(&state).await;
    // Only tags and covers changed until now: nothing is kept of that.
    assert_eq!(trash(&mirror.root), none);

    // The whole library renamed: the Mirror's files move, and none is
    // copied.
    let inodes = |files: BTreeMap<String, (String, u64)>| -> BTreeSet<u64> {
        files.into_values().map(|(_, inode)| inode).collect()
    };
    let before = inodes(files(&mirror.root));
    rename_all(world, music, "{album}/{album_artist}").await;
    mirror.in_step(&state).await;
    assert_eq!(inodes(files(&mirror.root)), before);
    assert!(
        files(&mirror.root)
            .keys()
            .all(|path| path.starts_with("Field Recordings/")),
        "{:?}",
        files(&mirror.root)
    );
    assert!(!mirror.root.join("The Example Ensemble").exists());
    assert_eq!(trash(&mirror.root), none);

    // A new Rip in place of the first.
    let again: [&[u8]; 2] = [b"\xff\xf8new morning", b"\xff\xf8new noon"];
    let rip = world
        .rip(&staged(album.discs[0], &source, &again, Verdict::Accurate))
        .await;
    let response = world
        .finish(rip, json!({"outcome": "replace", "holding_id": holding}))
        .await;
    status(response, StatusCode::ACCEPTED);
    world.settle().await;
    mirror.in_step(&state).await;
    let replaced = trash(&mirror.root);
    assert_eq!(replaced.len(), 2, "{replaced:?}");
    assert!(
        replaced.iter().all(|path| path.ends_with(".flac")),
        "{replaced:?}"
    );

    // A second album, and the first removed: the Mirror's Holding goes, and
    // is remembered with its files, which are in the trash.
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    let report = staged(second.discs[0], &source, &morning, Verdict::Accurate);
    world.rip(&report).await;
    mirror.in_step(&state).await;
    let gone = files(&mirror.root)
        .into_keys()
        .filter(|path| path.starts_with("Field Recordings/"))
        .count();
    assert_eq!(gone, 4);
    status(
        world
            .browser
            .delete(&format!("/api/holdings/{holding}"))
            .await,
        StatusCode::ACCEPTED,
    );
    world.settle().await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root).len(), 2);
    assert!(!mirror.root.join("Field Recordings").exists());
    assert_eq!(trash(&mirror.root).len(), 2 + gone);
    let remembered: Vec<(i64, i64, i64)> = sqlx::query_as(
        "SELECT r.release_id, count(*), count(f.trashed_file_id)
         FROM removed_holdings r JOIN removed_holding_files f ON f.removed_holding_id = r.id
         WHERE r.media_library_id = $1 GROUP BY r.id",
    )
    .bind(mirror.id)
    .fetch_all(&pool)
    .await
    .unwrap();
    assert_eq!(
        remembered,
        [(album.release_id, gone as i64, gone as i64)],
        "one Removed Holding, all in the trash"
    );

    // Emptying the trash forgets it with its files.
    let emptying = status(
        world
            .browser
            .post(
                &format!("/api/media-libraries/{}/trash/empty", mirror.id),
                None,
            )
            .await,
        StatusCode::CREATED,
    );
    status(
        world
            .browser
            .post(&format!("/api/jobs/{}/execute", emptying["job_id"]), None)
            .await,
        StatusCode::OK,
    );
    world.settle().await;
    mirror.in_step(&state).await;
    assert_eq!(trash(&mirror.root), none);
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM removed_holdings")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_file_in_the_way_is_never_overwritten_and_the_rest_goes_on(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-way", false).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    // Its folder was found empty, so it has started.
    mirror.in_step(&state).await;
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let folder = "The Example Ensemble/2004 - Field Recordings/CD1";
    let mine = mirror.root.join(folder).join("01 - Morning.flac");
    std::fs::create_dir_all(mine.parent().unwrap()).unwrap();
    std::fs::write(&mine, b"someone's").unwrap();
    // One in a folder's place, for the other Disc.
    let other = mirror.root.join(folder).with_file_name("CD2");
    std::fs::write(&other, b"not a folder").unwrap();

    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world
        .rip(&staged(
            album.discs[1],
            &source,
            &[b"\xff\xf8dusk"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    let noon = mirror.root.join(folder).join("02 - Noon.flac");
    for _ in 0..1500 {
        if noon.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(noon.exists(), "the rest didn't go on");
    mirror.settled(&state, 1).await;
    assert_eq!(std::fs::read(&mine).unwrap(), b"someone's");
    assert_eq!(std::fs::read(&other).unwrap(), b"not a folder");
    let waiting = mirror
        .list(&mut world.browser, "in_step=false&waits_for=retry")
        .await;
    assert_eq!(waiting.len(), 1);
    let following = &waiting[0]["following"];
    assert!(following["error"].is_string(), "{following}");
    assert!(following["next_try_at"].is_string(), "{following}");
    assert!(
        mirror
            .list(&mut world.browser, "waits_for=turn")
            .await
            .is_empty()
    );
    let library = world
        .get(&format!("/api/media-libraries/{}", mirror.id))
        .await;
    assert_eq!(library["follows"]["behind"]["holdings"], 1, "{library}");
    assert_eq!(library["follows"]["behind"]["files"], 2, "{library}");

    // Tried again while they are still there, they fail again, later apart.
    mirror.try_again(&state).await;
    let mut counts = Vec::new();
    for _ in 0..1500 {
        counts = sqlx::query_as::<_, (i32, bool)>(
            "SELECT failures, next_try_at > failed_at + interval '19 minutes'
             FROM following_failures",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        if counts.iter().all(|(failures, _)| *failures == 2) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(counts, [(2, true), (2, true)]);

    // No one retries its jobs by hand.
    let jobs = world
        .get("/api/jobs?kind=mirror_holding&state=failed&limit=1")
        .await;
    let failed = id(&jobs["jobs"][0]);
    let refused = status(
        world
            .browser
            .post(&format!("/api/jobs/{failed}/retry"), None)
            .await,
        StatusCode::CONFLICT,
    );
    assert!(
        refused["message"].as_str().unwrap().contains("by itself"),
        "{refused}"
    );

    // Once out of the way, they are brought in step by themselves.
    std::fs::remove_file(&mine).unwrap();
    std::fs::remove_file(&other).unwrap();
    mirror.try_again(&state).await;
    mirror.in_step(&state).await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM following_failures")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(left, 0);
    world.agent.stop().await;
}

/// How many jobs in a row did nothing for the Mirror, and whether it rests.
pub(crate) async fn rests(state: &AppState, mirror: &Mirror) -> (i32, bool) {
    sqlx::query_as(
        "SELECT stalled, coalesce(rests_until > now(), false) FROM following_libraries
         WHERE media_library_id = $1",
    )
    .bind(mirror.id)
    .fetch_one(&state.db)
    .await
    .unwrap()
}

/// Wait until `files` files have each failed `times` times.
async fn have_failed(state: &AppState, files: usize, times: i32) {
    let mut failures = Vec::new();
    for _ in 0..1500 {
        failures = sqlx::query_scalar::<_, i32>("SELECT failures FROM following_failures")
            .fetch_all(&state.db)
            .await
            .unwrap();
        if failures == vec![times; files] {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("{failures:?} isn't {files} files, {times} times each");
}

/// An album the Mirror has gets other tags and another folder, which can't be
/// made there (#1272): its files wait where they are, and say why, while
/// another album arrives.
pub(crate) async fn retitled_into_a_folder_that_cant_be_made(world: &mut World, mirror: &Mirror) {
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    mirror.in_step(&state).await;
    let first = catalogue(&mut world.browser, "Field Recordings").await;
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(first.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    front(world, first.release_id, &png(200)).await;
    world.settle().await;
    mirror.in_step(&state).await;
    let before = files(&mirror.root);
    assert_eq!(before.len(), 3);

    hold(&state.db, mirror, true).await;
    for (from, to) in [("Morning", "Dawn"), ("Noon", "Midday")] {
        world.retitle(first.release_id, from, to, None).await;
        world.settle().await;
    }
    rename_all(world, source.0, "{album}/{album_artist}").await;
    let other: [&[u8]; 2] = [b"\xff\xf8dusk", b"\xff\xf8night"];
    world
        .rip(&staged(second.discs[0], &source, &other, Verdict::Accurate))
        .await;
    world.settle().await;
    let wanted: BTreeSet<String> = files(&source.1)
        .into_keys()
        .filter(|path| path.starts_with("Field Recordings/"))
        .collect();
    assert_eq!(wanted.len(), 3);
    let in_the_way = mirror.root.join("Field Recordings");
    std::fs::write(&in_the_way, b"not a folder").unwrap();
    hold(&state.db, mirror, false).await;

    have_failed(&state, 3, 1).await;
    mirror.settled(&state, 1).await;
    assert_eq!(rests(&state, mirror).await, (0, false));
    let there = files(&mirror.root);
    let arrived = |path: &&String| path.starts_with("Studio Recordings/");
    assert_eq!(there.keys().filter(arrived).count(), 2, "{there:?}");
    for (path, file) in &before {
        assert_eq!(there.get(path), Some(file), "{path}");
    }
    let listed = mirror.list(&mut world.browser, "waits_for=retry").await;
    assert_eq!(listed.len(), 1);
    let why = listed[0]["following"]["error"].as_str().unwrap();
    assert!(why.contains("a directory"), "{why}");

    // After three tries it is told of, with why.
    for times in [2, 3] {
        mirror.try_again(&state).await;
        have_failed(&state, 3, times).await;
    }
    mirror.settled(&state, 1).await;
    let failed: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'mirror_holding' AND state = 'failed'",
    )
    .fetch_one(&state.db)
    .await
    .unwrap();
    // One for the cover's folder and one for the tracks', each time.
    assert!((3..=6).contains(&failed), "{failed}");
    let library = world
        .get(&format!("/api/media-libraries/{}", mirror.id))
        .await;
    let problem = &library["follows"]["problems"][0];
    assert_eq!(problem["kind"], "failing_files", "{library}");
    assert_eq!(problem["files"], 3, "{library}");
    for file in problem["failing"].as_array().unwrap() {
        assert!(wanted.contains(file["path"].as_str().unwrap()), "{file}");
        let why = file["message"].as_str().unwrap();
        assert!(why.contains("a directory"), "{why}");
    }

    assert_eq!(std::fs::read(&in_the_way).unwrap(), b"not a folder");
    std::fs::remove_file(&in_the_way).unwrap();
    mirror.try_again(&state).await;
    mirror.in_step(&state).await;
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM following_failures")
        .fetch_one(&state.db)
        .await
        .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_retitled_album_whose_folder_cant_be_made_says_why(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-retitled", false).await;
    retitled_into_a_folder_that_cant_be_made(&mut world, &mirror).await;
    world.agent.stop().await;
}

/// However many files of one album fail, that says no more of the disk than
/// one: only when several albums do does the Mirror rest.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn it_rests_when_several_albums_fail_and_not_for_one(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-rests", false).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    mirror.in_step(&state).await;
    let first = catalogue(&mut world.browser, "Field Recordings").await;
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    let third = catalogue(&mut world.browser, "Night Recordings").await;
    front(&mut world, first.release_id, &png(200)).await;
    let two: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    let one: [&[u8]; 1] = [b"\xff\xf8dusk"];
    let others: [&[u8]; 2] = [b"\xff\xf8dawn", b"\xff\xf8night"];
    let albums: [(i64, &[&[u8]], i32); 3] = [
        (first.discs[0], &two, 1),
        (second.discs[1], &one, 2),
        (third.discs[0], &others, 3),
    ];
    let mut blocked = BTreeSet::new();
    for (disc, audio, stalled) in albums {
        hold(&pool, &mirror, true).await;
        world
            .rip(&staged(disc, &source, audio, Verdict::Accurate))
            .await;
        world.settle().await;
        // Something else has the name of each of its files.
        for path in files(&source.1).into_keys() {
            if blocked.insert(path.clone()) {
                let path = mirror.root.join(path);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"someone's").unwrap();
            }
        }
        hold(&pool, &mirror, false).await;
        for round in 0.. {
            if rests(&state, &mirror).await.0 == stalled {
                break;
            }
            assert!(round < 1500, "{:?}", rests(&state, &mirror).await);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        if stalled < 3 {
            have_failed(&state, blocked.len(), 1).await;
        }
        assert_eq!(rests(&state, &mirror).await, (stalled, stalled == 3));
    }
    assert!(blocked.len() >= 6, "{blocked:?}");
    for path in &blocked {
        assert_eq!(std::fs::read(mirror.root.join(path)).unwrap(), b"someone's");
    }
    world.agent.stop().await;
}

/// Kill the Agent as the process would be, and start another.
async fn killed(world: &mut World, mirror: &Mirror) {
    let dead = std::mem::replace(&mut world.agent, RealAgent::none());
    dead.task.abort();
    assert!(dead.task.await.unwrap_err().is_cancelled());
    let proxy = world.proxy.as_ref().unwrap();
    proxy.reopen();
    world.agent = RealAgent::start_at(
        &world.server,
        proxy.address,
        world.agent_id,
        &world.token.clone(),
        &[mirror.source.1.clone(), mirror.root.clone()],
    )
    .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_stopped_anywhere_carries_on_without_copying_again(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-cut", true).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    let first = staged(album.discs[0], &source, &audio, Verdict::Accurate);

    // What a Mirror's job did last is never heard, once with only the
    // connection gone and once with the Agent. Its first copy is there.
    world.rip(&first).await;
    world.settle().await;
    for (round, kill) in [false, true, false, true].into_iter().enumerate() {
        mirror.in_step(&state).await;
        // The finish of a Rip has moves of its own: arm the cut once only
        // the Mirror's jobs are left.
        let holding = id(&world.holdings(album.release_id).await[0]);
        // Stop the Mirror while its source changes.
        hold(&pool, &mirror, true).await;
        let changed = match round {
            0 => {
                let dusk = staged(
                    album.discs[1],
                    &source,
                    &[b"\xff\xf8dusk"],
                    Verdict::Accurate,
                );
                world.rip(&dusk).await;
                "a copy"
            }
            1 => {
                let new: [&[u8]; 2] = [b"\xff\xf8new morning", b"\xff\xf8new noon"];
                let rip = world
                    .rip(&staged(album.discs[0], &source, &new, Verdict::Accurate))
                    .await;
                let response = world
                    .finish(rip, json!({"outcome": "replace", "holding_id": holding}))
                    .await;
                status(response, StatusCode::ACCEPTED);
                "a replacement"
            }
            2 => {
                rename_all(&mut world, source.0, "{album}/{album_artist}").await;
                "a move"
            }
            _ => {
                rename_all(&mut world, source.0, "{album_artist}/{album}").await;
                "a move, killed"
            }
        };
        world.settle().await;
        world.proxy.as_ref().unwrap().arm();
        hold(&pool, &mirror, false).await;
        let proxy = world.proxy.as_mut().unwrap();
        proxy.has_cut().await;
        proxy.has_agent_waiting().await;
        let there = files(&mirror.root);
        let wanted = files(&source.1);
        let done: Vec<&String> = there
            .iter()
            .filter(|(path, (hash, _))| wanted.get(*path).is_some_and(|(it, _)| it == hash))
            .map(|(path, _)| path)
            .collect();
        assert!(
            !done.is_empty(),
            "{changed}: nothing was done before the cut"
        );
        if kill {
            killed(&mut world, &mirror).await;
        } else {
            world.proxy.as_ref().unwrap().reopen();
        }
        mirror.in_step(&state).await;
        let after = files(&mirror.root);
        for path in done {
            assert_eq!(
                after[path], there[path],
                "{changed}: {path} was copied again"
            );
        }
    }
    // The first Rip's tracks, kept when a new one replaced them.
    let kept = trash(&mirror.root);
    assert_eq!(kept.len(), 2, "{kept:?}");
    // Nothing half written was left.
    let odd: Vec<String> = World::tree(&mirror.root)
        .0
        .into_iter()
        .filter(|path| path.contains("discurator"))
        .collect();
    assert_eq!(odd, Vec::<String>::new());
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_release_deleted_while_its_copy_was_cut_off_leaves_nothing_behind(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirror-gone", true).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    hold(&pool, &mirror, true).await;
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world.settle().await;
    world.proxy.as_ref().unwrap().arm();
    hold(&pool, &mirror, false).await;
    world.proxy.as_mut().unwrap().has_cut().await;
    // The Agent is gone, with a copy done that nobody has heard of. The
    // source's Holding goes meanwhile, and then its Release.
    let holding = id(&world.holdings(album.release_id).await[0]);
    std::fs::remove_dir_all(source.1.join("The Example Ensemble")).unwrap();
    for sql in [
        "DELETE FROM library_files WHERE holding_id = $1",
        "DELETE FROM holdings WHERE id = $1",
    ] {
        sqlx::query(sql).bind(holding).execute(&pool).await.unwrap();
    }
    for sql in ["DELETE FROM rips", "DELETE FROM copies"] {
        sqlx::query(sql).execute(&pool).await.unwrap();
    }
    status(
        world
            .browser
            .delete(&format!("/api/releases/{}", album.release_id))
            .await,
        StatusCode::NO_CONTENT,
    );
    killed(&mut world, &mirror).await;
    mirror.in_step(&state).await;
    assert_eq!(files(&mirror.root), BTreeMap::new());
    let thrown = trash(&mirror.root);
    assert!(!thrown.is_empty(), "the copy that was made is in the trash");
    let (kept, trashed): (i64, i64) =
        sqlx::query_as("SELECT count(*), count(trashed_file_id) FROM removed_holding_files")
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!((kept, trashed), (thrown.len() as i64, thrown.len() as i64));
    world.agent.stop().await;
}

/// Have the Mirror's next round wait, or let it go on: as when it rests.
pub(crate) async fn hold(pool: &PgPool, mirror: &Mirror, held: bool) {
    sqlx::query(
        "UPDATE following_libraries SET
             rests_until = CASE WHEN $2 THEN now() + interval '1 hour' END, look_at = now()
         WHERE media_library_id = $1",
    )
    .bind(mirror.id)
    .bind(held)
    .execute(pool)
    .await
    .unwrap();
}

/// The source's Holdings `folders`, by their ids, go to the folders `to`, one
/// each, and their rows with them.
async fn change_places(
    world: &mut bulk_jobs::World,
    pool: &PgPool,
    folders: &[(i64, String)],
    to: &[String],
) {
    for (holding, folder) in folders {
        std::fs::rename(
            world.root.join(folder),
            world.root.join(format!("aside-{holding}")),
        )
        .unwrap();
    }
    // As a rename leaves none empty, which would keep its old case here.
    for (_, folder) in folders {
        let _ = std::fs::remove_dir(world.root.join(folder).parent().unwrap());
    }
    for ((holding, folder), to) in folders.iter().zip(to) {
        let at = world.root.join(to);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::rename(world.root.join(format!("aside-{holding}")), at).unwrap();
        sqlx::query("UPDATE holdings SET folder = 'aside-' || $1 WHERE id = $1")
            .bind(holding)
            .execute(pool)
            .await
            .unwrap();
        // Out of each other's way first: paths are unique in a library.
        sqlx::query(
            "UPDATE library_files SET path = 'aside-' || $1 || substr(path, length($2) + 1)
             WHERE holding_id = $1",
        )
        .bind(holding)
        .bind(folder)
        .execute(pool)
        .await
        .unwrap();
    }
    for ((holding, _), to) in folders.iter().zip(to) {
        sqlx::query("UPDATE holdings SET folder = $2 WHERE id = $1")
            .bind(holding)
            .bind(to)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE library_files SET path = $2 || substr(path, length('aside-' || $1) + 1)
             WHERE holding_id = $1",
        )
        .bind(holding)
        .bind(to)
        .execute(pool)
        .await
        .unwrap();
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn holdings_that_swap_folders_and_change_case_only_move(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = bulk_jobs::world(&pool, "mirror-swap", 4).await;
    let state = world.server.state.clone();
    following::start_checking(state.clone(), PACE);
    let mirror = Mirror::new(
        &mut world.browser,
        world.agent_id,
        world.scratch.0.join("other"),
        (world.library_id, world.root.clone()),
    )
    .await;
    mirror.in_step(&state).await;
    let before: BTreeSet<u64> = files(&mirror.root).into_values().map(|it| it.1).collect();

    // The source's folders change places in a ring, and one only its case,
    // while the Mirror isn't looking: as after renames made one by one. The
    // Artist's folder keeps its case, being the others' too: a disk that
    // ignores case has it under one name only (#1362).
    hold(&pool, &mirror, true).await;
    let mut folders: Vec<(i64, String)> = world
        .holdings
        .iter()
        .map(|(folder, id)| (*id, folder.clone()))
        .collect();
    folders.sort();
    let to: Vec<String> = vec![
        folders[1].1.clone(),
        folders[2].1.clone(),
        folders[0].1.clone(),
        folders[3].1.replace("Album", "ALBUM"),
    ];
    change_places(&mut world, &pool, &folders, &to).await;
    hold(&pool, &mirror, false).await;
    mirror.in_step(&state).await;
    let after: BTreeSet<u64> = files(&mirror.root).into_values().map(|it| it.1).collect();
    assert_eq!(after, before, "a file was copied that was there");
    assert_eq!(trash(&mirror.root), Vec::<String>::new());
    assert!(!mirror.root.join(".discurator-renaming").exists());
    world.agent.take().unwrap().stop().await;
}

/// Every album of an Artist whose name changes only in case (#1362): each
/// moves in a job of its own, with the others in the Artist's folder, which a
/// disk that ignores case has under one name.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_s_folder_changes_case_with_all_its_albums(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = bulk_jobs::world(&pool, "mirror-case", 3).await;
    let state = world.server.state.clone();
    following::start_checking(state.clone(), PACE);
    let mirror = Mirror::new(
        &mut world.browser,
        world.agent_id,
        world.scratch.0.join("other"),
        (world.library_id, world.root.clone()),
    )
    .await;
    mirror.in_step(&state).await;
    let before: BTreeSet<u64> = files(&mirror.root).into_values().map(|it| it.1).collect();

    hold(&pool, &mirror, true).await;
    let mut folders: Vec<(i64, String)> = world
        .holdings
        .iter()
        .map(|(folder, id)| (*id, folder.clone()))
        .collect();
    folders.sort();
    let to: Vec<String> = folders
        .iter()
        .map(|(_, folder)| folder.replace("Artist", "ARTIST"))
        .collect();
    change_places(&mut world, &pool, &folders, &to).await;
    hold(&pool, &mirror, false).await;
    mirror.in_step(&state).await;
    let after: BTreeSet<u64> = files(&mirror.root).into_values().map(|it| it.1).collect();
    assert_eq!(after, before, "a file was copied that was there");
    world.agent.take().unwrap().stop().await;
}

/// Two albums swap folders, and one of them can't be moved (#1282): whichever
/// it is, and whether that is all of its files or its last. The Mirror says
/// which files and why, tries them again when they are due and not before,
/// and moves the rest meanwhile.
async fn swapped_and_one_cant_be_moved(pool: PgPool, name: &str, stuck: usize) {
    let _turn = support::turn().await;
    let mut world = bulk_jobs::world(&pool, name, 3).await;
    let state = world.server.state.clone();
    following::start_checking(state.clone(), PACE);
    let mirror = Mirror::new(
        &mut world.browser,
        world.agent_id,
        world.scratch.0.join("other"),
        (world.library_id, world.root.clone()),
    )
    .await;
    mirror.in_step(&state).await;
    let inodes =
        |root: &Path| -> BTreeSet<u64> { files(root).into_values().map(|it| it.1).collect() };
    let hashes = |root: &Path| -> BTreeMap<String, String> {
        files(root)
            .into_iter()
            .map(|(path, it)| (path, it.0))
            .collect()
    };
    let before = inodes(&mirror.root);
    let mut folders: Vec<(i64, String)> = world
        .holdings
        .iter()
        .map(|(folder, id)| (*id, folder.clone()))
        .collect();
    folders.sort();
    for (round, whole) in [true, false].into_iter().enumerate() {
        // The Agent moves no file that isn't what the server knows, which
        // stands for one it may not move: these tests may run as root. Only
        // its tags, since a damaged one is repaired (#1286).
        let mut edited: Vec<(PathBuf, Vec<u8>)> = files(&mirror.root)
            .into_keys()
            .filter(|path| path.starts_with(&format!("{}/", folders[stuck].1)))
            .map(|path| mirror.root.join(path))
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        assert!(edited.len() >= 2);
        if !whole {
            edited.drain(..edited.len() - 1);
        }
        hold(&pool, &mirror, true).await;
        let theirs: Vec<Vec<u8>> = edited.iter().map(|(path, _)| retag(path)).collect();
        let (one, two, third) = (&folders[0].1, &folders[1].1, &folders[2].1);
        let moved = format!("{third} again");
        let to = vec![two.clone(), one.clone(), moved.clone()];
        change_places(&mut world, &pool, &folders, &to).await;
        let failed = async || -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM jobs WHERE state = 'failed'")
                .fetch_one(&pool)
                .await
                .unwrap()
        };
        let failed_before = failed().await;
        hold(&pool, &mirror, false).await;
        // Its folder is another's, so the other waits too.
        for _ in 0..1500 {
            if mirror.is_in_step(&state, 2).await {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(mirror.root.join(&moved).exists(), "the rest didn't go on");
        for tries in 1..=3 {
            if tries > 1 {
                mirror.try_again(&state).await;
            }
            let mut quiet = (0, 0);
            for _ in 0..1500 {
                let least: i32 =
                    sqlx::query_scalar("SELECT coalesce(min(failures), 0) FROM following_failures")
                        .fetch_one(&pool)
                        .await
                        .unwrap();
                let jobs = failed().await;
                quiet = if least >= tries && jobs == quiet.1 {
                    (quiet.0 + 1, jobs)
                } else {
                    (0, jobs)
                };
                // Nothing more of it for a second.
                if quiet.0 == 50 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(quiet.0, 50, "round {round}, try {tries}: {quiet:?}");
        }
        let jobs = failed().await - failed_before;
        assert!(
            (3..=15).contains(&jobs),
            "{jobs} failed jobs in round {round}"
        );
        assert!(!rests(&state, &mirror).await.1, "it rests");
        let library = status(
            world
                .browser
                .get(&format!("/api/media-libraries/{}", mirror.id))
                .await,
            StatusCode::OK,
        );
        let problem = &library["follows"]["problems"][0];
        assert_eq!(problem["kind"], "failing_files", "{library}");
        let why = problem["failing"][0]["message"].as_str().unwrap();
        assert!(why.contains("isn't"), "{why}");
        assert_eq!(inodes(&mirror.root), before);
        for ((path, _), theirs) in edited.iter().zip(&theirs) {
            assert_eq!(&std::fs::read(path).unwrap(), theirs);
        }

        for (path, bytes) in &edited {
            std::fs::write(path, bytes).unwrap();
        }
        mirror.try_again(&state).await;
        mirror.in_step(&state).await;
        assert_eq!(hashes(&mirror.root), hashes(&world.root));
        assert_eq!(
            inodes(&mirror.root),
            before,
            "a file was copied that was there"
        );
        assert_eq!(trash(&mirror.root), Vec::<String>::new());
        assert!(!mirror.root.join(".discurator-renaming").exists());
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM following_failures")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
        for ((_, folder), to) in folders.iter_mut().zip(to) {
            *folder = to;
        }
    }
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_swapped_and_the_first_cant_be_moved(pool: PgPool) {
    swapped_and_one_cant_be_moved(pool, "mirror-swap-first", 0).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_swapped_and_the_second_cant_be_moved(pool: PgPool) {
    swapped_and_one_cant_be_moved(pool, "mirror-swap-second", 1).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn its_settings_are_its_sources_and_an_old_agent_holds_it_back(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = bulk_jobs::world(&pool, "mirror-settings", 2).await;
    let state = world.server.state.clone();
    // An Agent from before Mirrors would make a hard link of a `copy`, so it
    // is sent nothing.
    sqlx::query("UPDATE agents SET features = '{}'")
        .execute(&pool)
        .await
        .unwrap();
    following::start_checking(state.clone(), PACE);
    let root = world.scratch.0.join("other");
    let mut body = json!({
        "name": "Second disk", "agent_id": world.agent_id,
        "root_path": root.to_str().unwrap(), "folder_pattern": "{album}",
        "embed_front_cover": false, "trash_retention_days": null,
        "follows": {"kind": "mirror", "source_media_library_id": world.library_id},
    });
    let refused = status(
        world
            .browser
            .post("/api/media-libraries", Some(body.clone()))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("how many days")
    );
    body["trash_retention_days"] = json!(7);
    let made = status(
        world
            .browser
            .post("/api/media-libraries", Some(body.clone()))
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(made["trash_retention_days"], 7);
    assert_eq!(made["folder_pattern"], "{album_artist}/<{year} - >{album}");
    assert_eq!(made["embed_front_cover"], true);
    let uri = format!("/api/media-libraries/{}", id(&made));

    // Its source's settings change with it, and its own don't.
    let own = format!("/api/media-libraries/{}", world.library_id);
    let mut source = settings(&status(world.browser.get(&own).await, StatusCode::OK));
    source["folder_pattern"] = json!("{album} by {album_artist}");
    status(world.browser.put(&own, source).await, StatusCode::OK);
    let mut now = settings(&status(world.browser.get(&uri).await, StatusCode::OK));
    assert_eq!(now["folder_pattern"], "{album} by {album_artist}");
    now["folder_pattern"] = json!("{album}");
    now["trash_retention_days"] = Value::Null;
    status(
        world.browser.put(&uri, now.clone()).await,
        StatusCode::UNPROCESSABLE_ENTITY,
    );
    now.as_object_mut().unwrap().remove("trash_retention_days");
    let put = status(world.browser.put(&uri, now).await, StatusCode::OK);
    assert_eq!(put["folder_pattern"], "{album} by {album_artist}");
    assert_eq!(put["trash_retention_days"], 30);

    // Held back until its Agent is upgraded.
    assert_eq!(put["follows"]["held_back"], "agent_outdated", "{put}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    let jobs = status(
        world.browser.get("/api/jobs?kind=mirror_holding").await,
        StatusCode::OK,
    );
    assert_eq!(jobs["total"], 0, "{jobs}");
    world.agent.take().unwrap().stop().await;
    world.agent = Some(
        bulk_jobs::RealAgent::allowing(
            &world.server,
            world.agent_id,
            &world.token,
            &[&world.root, &root],
        )
        .await,
    );
    let mirror = Mirror {
        id: id(&made),
        root,
        source: (world.library_id, world.root.clone()),
    };
    mirror.in_step(&state).await;
    let now = status(world.browser.get(&uri).await, StatusCode::OK);
    assert_eq!(now["follows"]["held_back"], Value::Null, "{now}");
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn one_on_its_sources_agent_has_no_highest_speed_or_hours(pool: PgPool) {
    let (mut world, mirror) = mirrored(&pool, "mirrors-limits", false).await;
    let uri = format!("/api/media-libraries/{}", mirror.id);
    let library = world.get(&uri).await;
    for (key, value) in [
        ("max_mbit_per_second", json!(20)),
        ("copying_hours", json!({"from": 22, "to": 6})),
    ] {
        for (value, answer) in [
            (value, StatusCode::UNPROCESSABLE_ENTITY),
            (Value::Null, StatusCode::OK),
        ] {
            let mut body = settings(&library);
            body["follows"] =
                json!({"kind": "mirror", "source_media_library_id": mirror.source.0, key: value});
            status(world.browser.put(&uri, body).await, answer);
        }
    }
    world.agent.stop().await;
}
