//! Bulk jobs (#503, #80): the real Agent surveys a synthetic library's
//! folders (`discurator_agent::fixtures::library::many`, small FLAC albums
//! made from tones), the server plans a rename of each Holding as a dry
//! run listing what it would leave behind, and executing it moves the
//! Holdings, doing what was chosen with the files that aren't theirs:
//! leaving them where they are, bringing them along, or trashing them. A
//! folder goes only once it is empty, and every file left is listed.

use crate::support;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::{
    drives::DriveSource,
    fixtures::library,
    library_roots::LibraryRoots,
    session::{self, Ended, Target},
};
use discurator_protocol::DriveReport;
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, agent::Server};
use tokio::{sync::watch, task::JoinHandle};

pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-bulk-{name}-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // macOS's temp dir is behind a symlink (/var → /private/var).
        Self(std::fs::canonicalize(&dir).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

pub(crate) fn id(value: &Value) -> i64 {
    value["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("no id in {value}"))
}

struct NoDrives;

impl DriveSource for NoDrives {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok(Vec::new())
    }
}

/// The real Agent, allowing libraries in `root`.
pub(crate) struct RealAgent {
    stop: watch::Sender<bool>,
    task: JoinHandle<Ended>,
}

impl RealAgent {
    pub(crate) async fn start(server: &Server, agent_id: i64, token: &str, root: &Path) -> Self {
        Self::allowing(server, agent_id, token, &[root]).await
    }

    /// The real Agent, allowing libraries in each of `roots`.
    pub(crate) async fn allowing(
        server: &Server,
        agent_id: i64,
        token: &str,
        roots: &[&Path],
    ) -> Self {
        let target = Target::new(&format!("http://{}", server.address), token.to_owned()).unwrap();
        let allowed: Vec<PathBuf> = roots.iter().map(|root| root.to_path_buf()).collect();
        let wanted = json!(
            allowed
                .iter()
                .map(|root| root.to_str().unwrap())
                .collect::<Vec<_>>()
        );
        let roots = LibraryRoots::new(allowed).unwrap();
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            session::run(&target, &NoDrives, &roots, &mut unconfirmed, &mut stopping).await
        });
        for _ in 0..1500 {
            let agent = server.agent_record(agent_id).await;
            if agent["online"] == true && agent["allowed_library_roots"] == wanted {
                return Self { stop, task };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the Agent never connected and reported its roots");
    }

    pub(crate) async fn stop(self) {
        self.stop.send_replace(true);
        assert_eq!(self.task.await.unwrap(), Ended::Shutdown);
    }
}

/// Wait for the job `job_id` to end; the job.
async fn ended(browser: &mut Browser, job_id: &Value) -> Value {
    for _ in 0..3000 {
        let job = status(
            browser.get(&format!("/api/jobs/{job_id}")).await,
            StatusCode::OK,
        );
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

/// Wait for the bulk job `bulk_id` to be in one of `states`; the bulk job.
pub(crate) async fn bulk_in(browser: &mut Browser, bulk_id: i64, states: &[&str]) -> Value {
    for _ in 0..6000 {
        let bulk = status(
            browser.get(&format!("/api/bulk-jobs/{bulk_id}")).await,
            StatusCode::OK,
        );
        if states.contains(&bulk["state"].as_str().unwrap()) {
            return bulk;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("bulk job {bulk_id} never got to {states:?}");
}

/// Every file and link under `root` but the library's trash, by path.
pub(crate) fn tree(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let relative = entry
                .path()
                .strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            if relative.starts_with(".discurator-trash") {
                continue;
            }
            if entry.file_type().unwrap().is_dir() {
                walk(root, &entry.path(), into);
            } else {
                into.push(relative);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, root, &mut files);
    files.sort();
    files
}

/// A library of `albums` albums from `library::many` on a real Agent,
/// scanned and confirmed as they are: Holdings whose folders lack the year
/// the library's patterns put in them.
pub(crate) struct World {
    pub(crate) server: Server,
    pub(crate) browser: Browser,
    pub(crate) scratch: Scratch,
    pub(crate) root: PathBuf,
    pub(crate) agent_id: i64,
    pub(crate) token: String,
    pub(crate) agent: Option<RealAgent>,
    pub(crate) library_id: i64,
    /// By folder as found.
    pub(crate) holdings: BTreeMap<String, i64>,
}

pub(crate) async fn world(pool: &PgPool, name: &str, albums: usize) -> World {
    world_with(pool, name, albums, &[]).await
}

/// An album of [`world_with`]'s own: its folder, and its album, artist and
/// year tags.
pub(crate) type Extra<'a> = (&'a str, (&'a str, &'a str, &'a str));

/// [`world`], with `extra` albums beside `library::many`'s.
pub(crate) async fn world_with(
    pool: &PgPool,
    name: &str,
    albums: usize,
    extra: &[Extra<'_>],
) -> World {
    // One file at a time.
    world_spooling(pool, name, albums, extra, 1).await
}

/// [`world_with`], with a Transfer spool of `spool_bytes`.
pub(crate) async fn world_spooling(
    pool: &PgPool,
    name: &str,
    albums: usize,
    extra: &[Extra<'_>],
    spool_bytes: u64,
) -> World {
    let scratch = Scratch::new(name);
    let spool = scratch.0.join("data");
    let server =
        Server::start_configured(pool, Heartbeat::default(), Default::default(), |state| {
            state.transfer_spool =
                discurator_server::transfers::Spool::open(Some(&spool), spool_bytes).unwrap();
        })
        .await;
    let mut browser = server.browser();
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(scratch.0.join("other")).unwrap();
    library::many(&root, albums, 2);
    for (seed, (folder, tags)) in extra.iter().enumerate() {
        library::album(&root, folder, *tags, 2, 10_000 + seed);
    }
    let albums = albums + extra.len();
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: "nas".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let token = token.into_string();
    let other = scratch.0.join("other");
    let real = RealAgent::allowing(&server, agent.id, &token, &[&root, &other]).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent.id,
                            "root_path": root.to_str().unwrap()})),
            )
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&library);
    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/scans"),
                Some(json!({"look_up": false})),
            )
            .await,
        StatusCode::CREATED,
    );
    for _ in 0..3000 {
        let scan = status(
            browser.get(&format!("/api/scans/{}", id(&scan))).await,
            StatusCode::OK,
        );
        if scan["state"] != "running" && scan["unmatched"] == 0 {
            assert_eq!(scan["state"], "succeeded", "{scan}");
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let page = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/found-albums?limit=500"
            ))
            .await,
        StatusCode::OK,
    );
    let found: Vec<Value> = page["found_albums"].as_array().unwrap().clone();
    assert_eq!(found.len(), albums, "{page}");
    let ids: Vec<i64> = found.iter().map(id).collect();
    status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/choose"),
                Some(json!({"ids": ids, "release": {"from": "tags"},
                            "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::OK,
    );
    let confirmed = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/confirm"),
                Some(json!({"ids": ids})),
            )
            .await,
        StatusCode::OK,
    );
    let mut holdings = BTreeMap::new();
    for done in confirmed["confirmed"].as_array().unwrap() {
        if !done["check_job_id"].is_null() {
            ended(&mut browser, &done["check_job_id"]).await;
        }
        let holding = status(
            browser
                .get(&format!("/api/holdings/{}", done["holding_id"]))
                .await,
            StatusCode::OK,
        );
        assert_eq!(holding["paths_out_of_date"], true, "{holding}");
        holdings.insert(
            holding["folder"].as_str().unwrap().to_owned(),
            holding["id"].as_i64().unwrap(),
        );
    }
    assert_eq!(holdings.len(), albums, "{confirmed}");
    World {
        server,
        browser,
        scratch,
        root,
        agent_id: agent.id,
        token,
        agent: Some(real),
        library_id,
        holdings,
    }
}

impl World {
    pub(crate) fn holding(&self, index: usize) -> i64 {
        self.holdings[&library::many_folder(index)]
    }

    fn put(&self, relative: &str, content: &[u8]) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    /// A second library, `name`, on the Agent `agent_id` at `root`, whose
    /// folders put the year after the album.
    pub(crate) async fn library(&mut self, name: &str, agent_id: i64, root: &Path) -> i64 {
        id(&status(
            self.browser
                .post(
                    "/api/media-libraries",
                    Some(json!({"name": name, "agent_id": agent_id,
                                "root_path": root.to_str().unwrap(),
                                "folder_pattern": "{album_artist}/{album} <({year})>",
                                "write_cover_sidecar": false, "embed_front_cover": false})),
                )
                .await,
            StatusCode::CREATED,
        ))
    }

    /// Copy or move `holdings` to `target`, dry run and all; the bulk job
    /// once it has made its Transfers.
    pub(crate) async fn transfer(
        &mut self,
        action: &str,
        holdings: &[i64],
        target: i64,
        left_behind: &str,
    ) -> Value {
        let bulk = status(
            self.browser
                .post(
                    &format!("/api/media-libraries/{}/bulk-jobs", self.library_id),
                    Some(json!({"action": action, "holding_ids": holdings,
                                "target_media_library_id": target,
                                "left_behind": left_behind})),
                )
                .await,
            StatusCode::CREATED,
        );
        let bulk_id = id(&bulk);
        let planned = bulk_in(&mut self.browser, bulk_id, &["planned"]).await;
        assert_eq!(planned["counts"]["planned"], holdings.len(), "{planned}");
        status(
            self.browser
                .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
                .await,
            StatusCode::ACCEPTED,
        );
        bulk_in(&mut self.browser, bulk_id, &["running", "finished"]).await
    }

    /// Wait for the Transfer `transfer_id` to end; it.
    pub(crate) async fn transferred(&mut self, transfer_id: &Value) -> Value {
        for _ in 0..3000 {
            let transfer = status(
                self.browser
                    .get(&format!("/api/transfers/{transfer_id}"))
                    .await,
                StatusCode::OK,
            );
            if !matches!(transfer["state"].as_str(), Some("copying" | "removing")) {
                return transfer;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("Transfer {transfer_id} never ended");
    }

    pub(crate) async fn holding_now(&mut self, holding_id: i64) -> Value {
        status(
            self.browser
                .get(&format!("/api/holdings/{holding_id}"))
                .await,
            StatusCode::OK,
        )
    }

    pub(crate) async fn bulk(&mut self, holdings: &[i64], left_behind: &str) -> Value {
        status(
            self.browser
                .post(
                    &format!("/api/media-libraries/{}/bulk-jobs", self.library_id),
                    Some(json!({"action": "rename", "holding_ids": holdings,
                                "left_behind": left_behind})),
                )
                .await,
            StatusCode::CREATED,
        )
    }

    pub(crate) async fn items(&mut self, bulk_id: i64) -> Vec<Value> {
        let page = status(
            self.browser
                .get(&format!("/api/bulk-jobs/{bulk_id}/items?limit=500"))
                .await,
            StatusCode::OK,
        );
        page["items"].as_array().unwrap().clone()
    }

    /// Wait until every item's job has ended; the bulk job.
    pub(crate) async fn finished(&mut self, bulk_id: i64) -> Value {
        bulk_in(&mut self.browser, bulk_id, &["finished"]).await
    }

    /// Every Holding's rows, as the disk should have them.
    async fn rows(&self) -> Vec<String> {
        let mut paths: Vec<String> = sqlx::query_scalar(
            "SELECT path FROM library_files WHERE media_library_id = $1 ORDER BY path",
        )
        .bind(self.library_id)
        .fetch_all(&self.server.state.db)
        .await
        .unwrap();
        paths.sort();
        paths
    }
}

/// The folder `library::many` album `index` is renamed to.
fn renamed(index: usize) -> String {
    let folder = library::many_folder(index);
    let (artist, album) = folder.split_once('/').unwrap();
    format!("{artist}/{} - {album}", 1970 + index % 50)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_rename_lists_what_it_leaves_behind_and_does_what_was_chosen(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "choices", 6).await;
    // Files that came after the Scan, and a link: none are the Holdings'.
    let (zero, one, two, four) = (
        library::many_folder(0),
        library::many_folder(1),
        library::many_folder(2),
        library::many_folder(4),
    );
    world.put(&format!("{zero}/.DS_Store"), b"finder");
    world.put(&format!("{zero}/notes.txt"), b"notes");
    world.put(&format!("{one}/notes.txt"), b"more notes");
    world.put(&format!("{one}/Scans/back.jpg"), b"jpeg");
    std::os::unix::fs::symlink("notes.txt", world.root.join(format!("{one}/link"))).unwrap();
    world.put(&format!("{two}/.DS_Store"), b"finder too");
    world.put(&format!("{two}/Artwork/front.png"), b"png");
    world.put(&format!("{four}/stray.cue"), b"cue");

    // Leave (the default): albums 0 and 3, the second with nothing else.
    let before = tree(&world.root);
    let leave = world
        .bulk(&[world.holding(0), world.holding(3)], "leave")
        .await;
    assert_eq!(leave["left_behind"], "leave");
    let bulk_id = id(&leave);
    let planned = bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    assert_eq!(planned["counts"]["planned"], 2, "{planned}");
    assert_eq!(planned["counts"]["moves"], 4);
    assert_eq!(planned["counts"]["left"], 2);
    assert_eq!(planned["counts"]["brought"], 0);
    assert_eq!(tree(&world.root), before, "a dry run touches nothing");
    let items = world.items(bulk_id).await;
    let plan = &items[0]["plan"];
    assert_eq!(plan["old_folder"], zero);
    assert_eq!(plan["new_folder"], renamed(0));
    assert_eq!(plan["move_count"], 2);
    let left: Vec<(&str, &str)> = plan["left_behind"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["fate"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        left,
        [
            (format!("{zero}/.DS_Store").as_str(), "left"),
            (format!("{zero}/notes.txt").as_str(), "left"),
        ]
    );
    assert_eq!(items[1]["plan"]["left_behind"], json!([]));
    let one_item = status(
        world
            .browser
            .get(&format!("/api/bulk-jobs/{bulk_id}/items/0"))
            .await,
        StatusCode::OK,
    );
    assert_eq!(one_item["plan"]["moves"].as_array().unwrap().len(), 2);

    let executing = status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    assert!(
        matches!(
            executing["state"].as_str(),
            Some("executing" | "running" | "finished")
        ),
        "{executing}"
    );
    let finished = world.finished(bulk_id).await;
    assert_eq!(finished["counts"]["succeeded"], 2, "{finished}");
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::CONFLICT,
    );
    let items = world.items(bulk_id).await;
    // Album 0's old folder stays, holding only what wasn't its, and says so.
    assert_eq!(
        items[0]["kept"],
        json!([{"path": zero, "remaining": [".DS_Store", "notes.txt"],
                "note": "not empty, so kept"}])
    );
    assert_eq!(items[1]["kept"], json!([]));
    let files = tree(&world.root);
    assert!(files.contains(&format!("{zero}/.DS_Store")));
    assert!(files.contains(&format!("{}/01 - Track 1.flac", renamed(0))));
    assert!(
        !world.root.join(library::many_folder(3)).exists(),
        "album 3's folder is empty, so it went"
    );
    let log = status(
        world
            .browser
            .get(&format!("/api/jobs/{}/log", items[0]["job_id"]))
            .await,
        StatusCode::OK,
    );
    assert!(
        log.as_array()
            .unwrap()
            .iter()
            .any(|line| line["message"]
                == format!("kept {zero}, which still has .DS_Store, notes.txt")),
        "{log}"
    );

    // Bring them along: album 1, whose link stays where it is.
    let bring = world.bulk(&[world.holding(1)], "bring").await;
    let bulk_id = id(&bring);
    let planned = bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    assert_eq!(planned["counts"]["brought"], 2, "{planned}");
    assert_eq!(planned["counts"]["left"], 1);
    let items = world.items(bulk_id).await;
    let link = items[0]["plan"]["left_behind"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["kind"] == "link")
        .unwrap()
        .clone();
    assert_eq!(link["fate"], "left");
    assert_eq!(link["why"], "it isn't a file");
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    world.finished(bulk_id).await;
    let holding = status(
        world
            .browser
            .get(&format!("/api/holdings/{}", world.holding(1)))
            .await,
        StatusCode::OK,
    );
    assert_eq!(holding["folder"], renamed(1));
    let mut extras: Vec<&str> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["kind"] == "extra")
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    extras.sort();
    assert_eq!(
        extras,
        [
            format!("{}/Scans/back.jpg", renamed(1)).as_str(),
            format!("{}/notes.txt", renamed(1)).as_str(),
        ],
        "brought along as its Extra files"
    );
    assert_eq!(tree(&world.root.join(&one)), ["link"]);
    let items = world.items(bulk_id).await;
    assert_eq!(items[0]["kept"][0]["remaining"], json!(["link"]));

    // Trash them: album 2, whose folder then goes; album 4 is left alone.
    let trash = world.bulk(&[world.holding(2)], "trash").await;
    let bulk_id = id(&trash);
    let planned = bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    assert_eq!(planned["counts"]["trashed"], 2, "{planned}");
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    world.finished(bulk_id).await;
    assert!(!world.root.join(&two).exists(), "emptied, so removed");
    let trash = status(
        world
            .browser
            .get(&format!("/api/media-libraries/{}/trash", world.library_id))
            .await,
        StatusCode::OK,
    );
    assert_eq!(trash["files"], 2, "{trash}");
    assert!(world.root.join(format!("{four}/stray.cue")).exists());

    // The rows are the disk: every Holding's file is where it is said to be.
    let files = tree(&world.root);
    for path in world.rows().await {
        assert!(files.contains(&path), "{path} isn't on the disk: {files:?}");
    }
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_bulk_job_waits_for_its_agent_and_refuses_what_changed_since_its_dry_run(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "offline", 4).await;
    let all: Vec<i64> = (0..4).map(|index| world.holding(index)).collect();

    // Surveys wait for the Agent, and carry on when it's back.
    world.agent.take().unwrap().stop().await;
    let bulk = world.bulk(&all, "leave").await;
    let bulk_id = id(&bulk);
    assert_eq!(bulk["state"], "surveying");
    assert_eq!(bulk["counts"]["surveying"], 4);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let still = status(
        world
            .browser
            .get(&format!("/api/bulk-jobs/{bulk_id}"))
            .await,
        StatusCode::OK,
    );
    assert_eq!(still["state"], "surveying");
    world.agent =
        Some(RealAgent::start(&world.server, world.agent_id, &world.token, &world.root).await);
    bulk_in(&mut world.browser, bulk_id, &["planned"]).await;

    // Album 2's Release has another year since, so its files would go
    // elsewhere now: refused at execution, not carried out on a plan that
    // no longer fits.
    sqlx::query(
        "UPDATE releases SET date = '2001'
         WHERE id = (SELECT release_id FROM holdings WHERE id = $1)",
    )
    .bind(world.holding(2))
    .execute(&world.server.state.db)
    .await
    .unwrap();

    // Executing with the Agent offline queues the jobs; they run when it's
    // back.
    world.agent.take().unwrap().stop().await;
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let running = bulk_in(&mut world.browser, bulk_id, &["running"]).await;
    assert_eq!(running["counts"]["queued"], 3, "{running}");
    assert_eq!(running["counts"]["refused"], 1);
    let items = world.items(bulk_id).await;
    assert_eq!(items[2]["state"], "refused");
    assert!(
        items[2]["reason"]
            .as_str()
            .unwrap()
            .contains("changed since the dry run"),
        "{}",
        items[2]
    );
    world.agent =
        Some(RealAgent::start(&world.server, world.agent_id, &world.token, &world.root).await);
    let finished = world.finished(bulk_id).await;
    assert_eq!(finished["counts"]["succeeded"], 3, "{finished}");
    // One was refused, so it is under Failed, and not under Finished (#1222).
    for (query, total) in [
        ("failed=true", 1),
        ("active=false&failed=true", 1),
        ("active=false&failed=false", 0),
        ("active=true&failed=true", 0),
    ] {
        let page = status(
            world.browser.get(&format!("/api/bulk-jobs?{query}")).await,
            StatusCode::OK,
        );
        assert_eq!(page["total"], total, "{query}: {page}");
    }
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/cancel"), None)
            .await,
        StatusCode::CONFLICT,
    );

    // Planned again, album 2 goes where its new year names it.
    let again = world.bulk(&[world.holding(2)], "leave").await;
    let planned = bulk_in(&mut world.browser, id(&again), &["planned"]).await;
    assert_eq!(planned["counts"]["planned"], 1, "{planned}");
    let items = world.items(id(&again)).await;
    assert_eq!(
        items[0]["plan"]["new_folder"],
        format!("{}/2001 - Album 00002", "Artist 0000")
    );

    // A dry run cancelled is never executed; and one already up to date
    // is skipped, saying why.
    let up_to_date = world.bulk(&[world.holding(0)], "leave").await;
    let planned = bulk_in(&mut world.browser, id(&up_to_date), &["planned"]).await;
    assert_eq!(planned["counts"]["skipped"], 1, "{planned}");
    let items = world.items(id(&up_to_date)).await;
    assert!(
        items[0]["reason"]
            .as_str()
            .unwrap()
            .contains("as the Media library's patterns name them already"),
        "{}",
        items[0]
    );
    let cancelled = status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{}/cancel", id(&again)), None)
            .await,
        StatusCode::OK,
    );
    assert_eq!(cancelled["state"], "cancelled");
    assert_eq!(cancelled["stopped_by"], "user");
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{}/execute", id(&again)), None)
            .await,
        StatusCode::CONFLICT,
    );
    world.agent.take().unwrap().stop().await;
    let _ = &world.scratch;
}

/// Every file under `root` but the trash, by path, and its SHA-256 and
/// inode.
pub(crate) fn hashed(root: &Path) -> BTreeMap<String, (String, u64)> {
    use std::os::unix::fs::MetadataExt;
    tree(root)
        .into_iter()
        .map(|path| {
            let full = root.join(&path);
            let sha = discurator_agent::files::hash(&full)
                .unwrap()
                .sha256
                .to_string();
            let inode = std::fs::metadata(&full).unwrap().ino();
            (path, (sha, inode))
        })
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn holdings_are_copied_and_moved_between_two_libraries_on_one_agent(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "local", 3).await;
    let other_root = world.scratch.0.join("other");
    let target = world.library("Other", world.agent_id, &other_root).await;
    let (one, two) = (library::many_folder(1), library::many_folder(2));
    world.put(&format!("{one}/notes.txt"), b"notes");
    world.put(&format!("{one}/.DS_Store"), b"finder");
    world.put(&format!("{two}/notes.txt"), b"more notes");
    let source_before = hashed(&world.root);

    // A copy: a second Holding of the Release, at the target's paths, byte
    // for byte (hard links, on one filesystem); the source as it was.
    let bulk = world
        .transfer("copy", &[world.holding(0)], target, "leave")
        .await;
    let items = world.items(id(&bulk)).await;
    assert_eq!(items[0]["state"], "transfer", "{}", items[0]);
    let transfer = world.transferred(&items[0]["transfer_id"]).await;
    assert_eq!(transfer["state"], "succeeded", "{transfer}");
    assert_eq!(transfer["kind"], "copy");
    assert_eq!(transfer["relayed"], false);
    assert_eq!(transfer["placed"], 2);
    let copy = world
        .holding_now(transfer["target_holding_id"].as_i64().unwrap())
        .await;
    assert_eq!(copy["media_library_id"], target);
    assert_eq!(copy["folder"], "Artist 0000/Album 00000 (1970)");
    let copied = hashed(&other_root);
    let zero = library::many_folder(0);
    for track in [1, 2] {
        let name = format!("{track:02} - Track {track}.flac");
        assert_eq!(
            copied[&format!("Artist 0000/Album 00000 (1970)/{name}")],
            source_before[&format!("{zero}/{name}")],
            "the same file"
        );
    }
    assert_eq!(hashed(&world.root), source_before, "the source as it was");
    let source = world.holding_now(world.holding(0)).await;
    assert_eq!(source["media_library_id"], world.library_id);

    // A move, trashing what isn't the Holding's: the same Holding, in the
    // target library; its old folder gone, its files in the source's trash.
    let bulk = world
        .transfer("move", &[world.holding(1)], target, "trash")
        .await;
    let items = world.items(id(&bulk)).await;
    let left: Vec<&str> = items[0]["plan"]["left_behind"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["fate"].as_str().unwrap())
        .collect();
    assert_eq!(left, ["trashed", "trashed"]);
    let transfer = world.transferred(&items[0]["transfer_id"]).await;
    assert_eq!(transfer["state"], "succeeded", "{transfer}");
    assert_eq!(transfer["switched"], true);
    let moved = world.holding_now(world.holding(1)).await;
    assert_eq!(moved["media_library_id"], target, "{moved}");
    assert_eq!(moved["folder"], "Artist 0000/Album 00001 (1971)");
    assert!(!world.root.join(&one).exists(), "emptied, so removed");
    let trash = status(
        world
            .browser
            .get(&format!("/api/media-libraries/{}/trash", world.library_id))
            .await,
        StatusCode::OK,
    );
    assert_eq!(trash["files"], 4, "two tracks and two strays: {trash}");

    // A move bringing what isn't the Holding's along, as its Extra files.
    let bulk = world
        .transfer("move", &[world.holding(2)], target, "bring")
        .await;
    let items = world.items(id(&bulk)).await;
    let transfer = world.transferred(&items[0]["transfer_id"]).await;
    assert_eq!(transfer["state"], "succeeded", "{transfer}");
    let moved = world.holding_now(world.holding(2)).await;
    let extras: Vec<&str> = moved["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["kind"] == "extra")
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(extras, ["Artist 0000/Album 00002 (1972)/notes.txt"]);
    assert!(!world.root.join(&two).exists());
    assert!(
        other_root
            .join("Artist 0000/Album 00002 (1972)/notes.txt")
            .exists()
    );

    // Jobs › Bulk jobs (#524): every library's, newest first, by page, by
    // library and by whether they've ended. All three have ended.
    let list = |query: &str| format!("/api/bulk-jobs{query}");
    let all = status(world.browser.get(&list("")).await, StatusCode::OK);
    assert_eq!(all["total"], 3, "{all}");
    let ids: Vec<i64> = all["bulk_jobs"]
        .as_array()
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert!(
        ids.windows(2).all(|pair| pair[0] > pair[1]),
        "newest first: {ids:?}"
    );
    assert_eq!(all["bulk_jobs"][0]["action"], "move");
    assert_eq!(all["bulk_jobs"][0]["state"], "finished");
    let ended = status(
        world.browser.get(&list("?active=false")).await,
        StatusCode::OK,
    );
    assert_eq!(ended["total"], 3);
    let failed = status(
        world.browser.get(&list("?failed=true")).await,
        StatusCode::OK,
    );
    assert_eq!(failed["total"], 0, "{failed}");
    let active = status(
        world.browser.get(&list("?active=true")).await,
        StatusCode::OK,
    );
    assert_eq!(active["total"], 0, "{active}");
    assert_eq!(active["bulk_jobs"], json!([]));
    let page = status(
        world
            .browser
            .get(&list(&format!(
                "?media_library_id={}&limit=1&offset=1",
                world.library_id
            )))
            .await,
        StatusCode::OK,
    );
    assert_eq!(page["total"], 3, "the total over every page: {page}");
    assert_eq!(id(&page["bulk_jobs"][0]), ids[1]);
    let theirs = status(
        world
            .browser
            .get(&list(&format!("?media_library_id={target}")))
            .await,
        StatusCode::OK,
    );
    assert_eq!(theirs["total"], 0, "a bulk job is its source library's");
    status(
        world.browser.get(&list("?limit=0")).await,
        StatusCode::BAD_REQUEST,
    );

    // Nothing is left half done: every row is a file on its disk.
    for (library, root) in [(world.library_id, &world.root), (target, &other_root)] {
        let rows: Vec<String> =
            sqlx::query_scalar("SELECT path FROM library_files WHERE media_library_id = $1")
                .bind(library)
                .fetch_all(&world.server.state.db)
                .await
                .unwrap();
        let files = tree(root);
        for path in rows {
            assert!(files.contains(&path), "{path} isn't in {}", root.display());
        }
    }
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_move_between_two_agents_is_relayed_and_carries_on_after_they_go_offline(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "relayed", 2).await;
    let far_root = world.scratch.0.join("far");
    std::fs::create_dir_all(&far_root).unwrap();
    let (far_id, far_token) = agents::create(
        &world.server.state.db,
        NewAgent {
            name: "far".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let far_token = far_token.into_string();
    let far = RealAgent::start(&world.server, far_id.id, &far_token, &far_root).await;
    let target = world.library("Far", far_id.id, &far_root).await;
    let source_before = hashed(&world.root);

    // The target's Agent goes offline: one file waits in the spool (it
    // holds one at a time here), and the Transfer says what it waits for.
    far.stop().await;
    let bulk = world
        .transfer("move", &[world.holding(0)], target, "leave")
        .await;
    let items = world.items(id(&bulk)).await;
    let transfer_id = items[0]["transfer_id"].clone();
    let mut waiting = Value::Null;
    for _ in 0..3000 {
        waiting = status(
            world
                .browser
                .get(&format!("/api/transfers/{transfer_id}"))
                .await,
            StatusCode::OK,
        );
        if waiting["spooled"] == 1 && waiting["placed"] == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(waiting["relayed"], true, "{waiting}");
    assert_eq!(waiting["spooled"], 1, "{waiting}");
    assert_eq!(
        waiting["waiting_for"],
        "the target Media library's Agent, which is offline"
    );
    assert_eq!(waiting["waiting_on"], "agent", "{waiting}");
    // Half of the first file got there before a disconnect: the fetch
    // carries on from it.
    let files: Vec<(i64, String, String)> = sqlx::query_as(
        "SELECT id, from_path, to_path FROM transfer_files WHERE transfer_id = $1
         ORDER BY position",
    )
    .bind(transfer_id.as_i64().unwrap())
    .fetch_all(&world.server.state.db)
    .await
    .unwrap();
    let (first, from, to) = &files[0];
    let bytes = std::fs::read(from).unwrap();
    let destination = far_root.join(to);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(
        destination
            .parent()
            .unwrap()
            .join(format!(".dsc-transfer-{first}.part")),
        &bytes[..bytes.len() / 2],
    )
    .unwrap();
    let far = RealAgent::start(&world.server, far_id.id, &far_token, &far_root).await;
    let transfer = world.transferred(&transfer_id).await;
    assert_eq!(transfer["state"], "succeeded", "{transfer}");
    let moved = world.holding_now(world.holding(0)).await;
    assert_eq!(moved["media_library_id"], target);
    let zero = library::many_folder(0);
    let arrived = hashed(&far_root);
    for track in [1, 2] {
        let name = format!("{track:02} - Track {track}.flac");
        assert_eq!(
            arrived[&format!("Artist 0000/Album 00000 (1970)/{name}")].0,
            source_before[&format!("{zero}/{name}")].0,
        );
    }
    assert!(
        !world.root.join(&zero).exists(),
        "the old files are in the trash"
    );

    // The source's Agent goes offline once it is planned, after sending
    // part of a file: it carries on from what the server has.
    let one = library::many_folder(1);
    let bulk = status(
        world
            .browser
            .post(
                &format!("/api/media-libraries/{}/bulk-jobs", world.library_id),
                Some(json!({"action": "move", "holding_ids": [world.holding(1)],
                            "target_media_library_id": target})),
            )
            .await,
        StatusCode::CREATED,
    );
    let bulk_id = id(&bulk);
    bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    world.agent.take().unwrap().stop().await;
    status(
        world
            .browser
            .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    bulk_in(&mut world.browser, bulk_id, &["running"]).await;
    let items = world.items(bulk_id).await;
    let transfer_id = items[0]["transfer_id"].clone();
    let (first, from): (i64, String) = sqlx::query_as(
        "SELECT id, from_path FROM transfer_files WHERE transfer_id = $1 AND state = 'sending'
         ORDER BY position LIMIT 1",
    )
    .bind(transfer_id.as_i64().unwrap())
    .fetch_one(&world.server.state.db)
    .await
    .unwrap();
    let bytes = std::fs::read(&from).unwrap();
    let relay = discurator_agent::relay::Relay::new(
        &Target::new(
            &format!("http://{}", world.server.address),
            world.token.clone(),
        )
        .unwrap(),
    )
    .unwrap();
    let half = relay.put(first, 0, bytes[..100].to_vec()).await.unwrap();
    assert_eq!(half.received, 100);
    assert!(!half.complete);
    // Another offset than the server's is answered with what it has.
    let again = relay.put(first, 0, bytes[..10].to_vec()).await.unwrap();
    assert_eq!(again.received, 100);
    let other = world.scratch.0.join("other");
    world.agent = Some(
        RealAgent::allowing(
            &world.server,
            world.agent_id,
            &world.token,
            &[&world.root, &other],
        )
        .await,
    );
    let transfer = world.transferred(&transfer_id).await;
    assert_eq!(transfer["state"], "succeeded", "{transfer}");
    let moved = world.holding_now(world.holding(1)).await;
    assert_eq!(moved["media_library_id"], target);
    assert!(!world.root.join(&one).exists());
    assert_eq!(
        hashed(&far_root)["Artist 0000/Album 00001 (1971)/01 - Track 1.flac"].0,
        source_before[&format!("{one}/01 - Track 1.flac")].0
    );
    world.agent.take().unwrap().stop().await;
    far.stop().await;
}

/// Every folder under `root`, by its name on the disk (which is the case
/// it was made with, even where the filesystem ignores case).
fn folders(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, into: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                into.push(
                    entry
                        .path()
                        .strip_prefix(root)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned(),
                );
                walk(root, &entry.path(), into);
            }
        }
    }
    let mut folders = Vec::new();
    walk(root, root, &mut folders);
    folders.sort();
    folders
}

impl World {
    /// Every Holding of the library, by id.
    async fn all(&mut self) -> Vec<Value> {
        let page = status(
            self.browser
                .get(&format!(
                    "/api/media-libraries/{}/holdings?limit=500",
                    self.library_id
                ))
                .await,
            StatusCode::OK,
        );
        page["holdings"].as_array().unwrap().clone()
    }

    pub(crate) async fn ids(&mut self, query: &str) -> Vec<i64> {
        let ids = status(
            self.browser
                .get(&format!(
                    "/api/media-libraries/{}/holdings/ids?{query}",
                    self.library_id
                ))
                .await,
            StatusCode::OK,
        );
        ids["ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_i64().unwrap())
            .collect()
    }

    async fn of(&mut self, action: &str, holdings: &[i64]) -> Value {
        status(
            self.browser
                .post(
                    &format!("/api/media-libraries/{}/bulk-jobs", self.library_id),
                    Some(json!({"action": action, "holding_ids": holdings})),
                )
                .await,
            StatusCode::CREATED,
        )
    }

    pub(crate) async fn execute(&mut self, bulk_id: i64) {
        status(
            self.browser
                .post(&format!("/api/bulk-jobs/{bulk_id}/execute"), None)
                .await,
            StatusCode::ACCEPTED,
        );
    }
}

/// Two albums of an Artist whose folder changes only in case (#1362): each is
/// renamed in a job of its own, with the other one's files in that folder.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_artist_s_folder_with_two_albums_changes_case(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world_with(
        &pool,
        "artist-case",
        0,
        &[
            ("artist 8888/1998 - Loud", ("Loud", "Artist 8888", "1998")),
            ("artist 8888/1999 - quiet", ("Quiet", "Artist 8888", "1999")),
        ],
    )
    .await;
    let all = world.ids("paths_out_of_date=true").await;
    assert_eq!(all.len(), 2);
    let rename = world.bulk(&all, "trash").await;
    bulk_in(&mut world.browser, id(&rename), &["planned"]).await;
    world.execute(id(&rename)).await;
    let finished = world.finished(id(&rename)).await;
    assert_eq!(finished["counts"]["succeeded"], 2, "{finished}");
    let on_disk: Vec<String> = folders(&world.root)
        .into_iter()
        .filter(|folder| !folder.starts_with(".discurator-trash"))
        .collect();
    assert_eq!(
        on_disk,
        [
            "Artist 8888",
            "Artist 8888/1998 - Loud",
            "Artist 8888/1999 - Quiet"
        ]
    );
    let files = tree(&world.root);
    for path in world.rows().await {
        assert!(files.contains(&path), "{path} isn't on the disk");
    }
    world.agent.take().unwrap().stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_library_wide_rename_numbers_side_by_side_renames_case_and_carries_on(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world_with(
        &pool,
        "library-wide",
        12,
        &[
            // Two that render one folder, and one whose folder changes
            // only in case.
            ("Artist 0000/Same A", ("Same", "Artist 0000", "1990")),
            ("Artist 0000/Same B", ("Same", "Artist 0000", "1990")),
            ("artist 9999/1999 - quiet", ("Quiet", "Artist 9999", "1999")),
        ],
    )
    .await;
    // Every Holding's paths are out of date: the library names folders
    // `<Album Artist>/<Year> - <Album>/`, and the tree has
    // `<Album Artist>/<Album>/`. Files that aren't theirs in two folders.
    let all = world.ids("paths_out_of_date=true").await;
    assert_eq!(all.len(), 15);
    world.put(&format!("{}/.DS_Store", library::many_folder(0)), b"finder");
    world.put("Artist 0000/Same A/notes.txt", b"notes");
    let rename = world.bulk(&all, "trash").await;
    let bulk_id = id(&rename);
    let planned = bulk_in(&mut world.browser, bulk_id, &["planned"]).await;
    assert_eq!(planned["counts"]["planned"], 15, "{planned}");
    assert_eq!(planned["counts"]["trashed"], 2);
    let items = world.items(bulk_id).await;
    let new_folders: BTreeMap<String, String> = items
        .iter()
        .map(|item| {
            (
                item["folder"].as_str().unwrap().to_owned(),
                item["plan"]["new_folder"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(new_folders["Artist 0000/Same A"], "Artist 0000/1990 - Same");
    assert_eq!(
        new_folders["Artist 0000/Same B"], "Artist 0000/1990 - Same [2]",
        "side by side"
    );
    assert_eq!(
        new_folders["artist 9999/1999 - quiet"],
        "Artist 9999/1999 - Quiet"
    );

    // Executed with the Agent offline, then cut off part way: what is done
    // is done, and the rest carries on when it is back.
    world.agent.take().unwrap().stop().await;
    world.execute(bulk_id).await;
    let running = bulk_in(&mut world.browser, bulk_id, &["running"]).await;
    assert_eq!(running["counts"]["queued"], 15, "{running}");
    let other = world.scratch.0.join("other");
    let agent = RealAgent::allowing(
        &world.server,
        world.agent_id,
        &world.token,
        &[&world.root, &other],
    )
    .await;
    for _ in 0..3000 {
        let now = status(
            world
                .browser
                .get(&format!("/api/bulk-jobs/{bulk_id}"))
                .await,
            StatusCode::OK,
        );
        if now["counts"]["succeeded"].as_i64().unwrap() >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    agent.stop().await;
    world.agent = Some(
        RealAgent::allowing(
            &world.server,
            world.agent_id,
            &world.token,
            &[&world.root, &other],
        )
        .await,
    );
    let finished = world.finished(bulk_id).await;
    let ended = finished["counts"]["succeeded"].as_i64().unwrap()
        + finished["counts"]["failed"].as_i64().unwrap();
    assert_eq!(ended, 15, "{finished}");
    // The items that failed are those `counts.failed` counts (#524).
    let failed = status(
        world
            .browser
            .get(&format!("/api/bulk-jobs/{bulk_id}/items?failed=true"))
            .await,
        StatusCode::OK,
    );
    assert_eq!(failed["total"], finished["counts"]["failed"], "{failed}");
    // A job the stop cut off failed part way: renaming what is still out
    // of date carries on from there.
    let left = world.ids("paths_out_of_date=true").await;
    if !left.is_empty() {
        let again = world.bulk(&left, "trash").await;
        bulk_in(&mut world.browser, id(&again), &["planned"]).await;
        world.execute(id(&again)).await;
        let again = world.finished(id(&again)).await;
        assert_eq!(again["counts"]["failed"], 0, "{again}");
    }
    let left = world.ids("paths_out_of_date=true").await;
    if let Some(stuck) = left.first() {
        let holding = world.holding_now(*stuck).await;
        let bulks = status(
            world
                .browser
                .get(&format!(
                    "/api/media-libraries/{}/bulk-jobs",
                    world.library_id
                ))
                .await,
            StatusCode::OK,
        );
        let mut reasons = Vec::new();
        for bulk in bulks.as_array().unwrap() {
            for item in world.items(id(bulk)).await {
                if item["holding_id"] == *stuck {
                    reasons.push(item.clone());
                }
            }
        }
        panic!("{stuck} is still out of date: {holding}\n{reasons:#?}");
    }

    // Every folder emptied is gone; the case is the new one on the disk.
    let on_disk = folders(&world.root);
    let expected: BTreeSet<String> = world
        .all()
        .await
        .iter()
        .flat_map(|holding| {
            let folder = holding["folder"].as_str().unwrap().to_owned();
            let artist = folder.split('/').next().unwrap().to_owned();
            [artist, folder]
        })
        .collect();
    let found: BTreeSet<String> = on_disk
        .into_iter()
        .filter(|folder| !folder.starts_with(".discurator-trash"))
        .collect();
    assert_eq!(found, expected, "no folder left over, none in the old case");
    assert!(world.root.join("Artist 0000/1990 - Same [2]").is_dir());
    let quiet: Vec<String> = std::fs::read_dir(&world.root)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.eq_ignore_ascii_case("artist 9999"))
        .collect();
    assert_eq!(quiet, ["Artist 9999"]);
    let files = tree(&world.root);
    for path in world.rows().await {
        assert!(files.contains(&path), "{path} isn't on the disk");
    }

    // A restart while the jobs were being made carries on.
    let verify = world.of("verify", &all).await;
    let verify_id = id(&verify);
    let planned = bulk_in(&mut world.browser, verify_id, &["planned"]).await;
    assert_eq!(planned["counts"]["planned"], 15, "{planned}");
    sqlx::query("UPDATE bulk_jobs SET state = 'executing' WHERE id = $1")
        .bind(verify_id)
        .execute(&world.server.state.db)
        .await
        .unwrap();
    discurator_server::bulk::resume(&world.server.state)
        .await
        .unwrap();
    let verified = world.finished(verify_id).await;
    assert_eq!(verified["counts"]["succeeded"], 15, "{verified}");

    // Fixing tags writes the library's rules into every file whose tags
    // differ, and ReplayGain measures them.
    let fix = world.of("fix_tags", &all).await;
    let planned = bulk_in(&mut world.browser, id(&fix), &["planned"]).await;
    assert_eq!(planned["counts"]["planned"], 15, "{planned}");
    let items = world.items(id(&fix)).await;
    assert_eq!(items[0]["plan"]["file_count"], 2, "{}", items[0]);
    world.execute(id(&fix)).await;
    let fixed = world.finished(id(&fix)).await;
    assert_eq!(fixed["counts"]["succeeded"], 15, "{fixed}");
    assert!(
        world
            .all()
            .await
            .iter()
            .all(|holding| holding["tags_differ"] == false)
    );
    let again = world.of("fix_tags", &all).await;
    let planned = bulk_in(&mut world.browser, id(&again), &["planned"]).await;
    assert_eq!(
        planned["counts"]["skipped"], 15,
        "nothing differs: {planned}"
    );
    let gain = world.of("replay_gain", &all).await;
    bulk_in(&mut world.browser, id(&gain), &["planned"]).await;
    world.execute(id(&gain)).await;
    let measured = world.finished(id(&gain)).await;
    assert_eq!(measured["counts"]["succeeded"], 15, "{measured}");
    world.agent.take().unwrap().stop().await;
}

/// A Holding's `(tags_differ, paths_out_of_date)`.
fn flags(holding: &Value) -> (bool, bool) {
    (
        holding["tags_differ"].as_bool().unwrap(),
        holding["paths_out_of_date"].as_bool().unwrap(),
    )
}

/// Working out tags differ and paths out of date for a whole library at
/// once (#525), as the list, its filters, the summary and "all that match"
/// do, gives what reading each Holding on its own gives: `GET
/// /api/holdings/{id}`, which loads its one Release, as every read did
/// before. The library is varied every way the flags go: tags fixed, paths
/// renamed, both and neither; a Track retitled and one dropped from a
/// Release since; an Artist several Releases credit renamed, with a
/// MusicBrainz ID; and a second library, named otherwise, holding copies of
/// the same Releases.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_whole_librarys_flags_are_what_each_holding_says_on_its_own(pool: PgPool) {
    let _turn = support::turn().await;
    let mut world = world(&pool, "flags", 24).await;
    let other = world.scratch.0.join("other");
    let second = world.library("Year last", world.agent_id, &other).await;
    let copied = world
        .transfer(
            "copy",
            &[world.holding(0), world.holding(5), world.holding(13)],
            second,
            "leave",
        )
        .await;
    world.finished(id(&copied)).await;
    // Tags fixed on 0–7, paths renamed on 4–11: both on 4–7.
    for (index, action) in (0..8)
        .map(|index| (index, "fix-tags"))
        .chain((4..12).map(|index| (index, "rename")))
    {
        let job = status(
            world
                .browser
                .post(
                    &format!("/api/holdings/{}/{action}", world.holding(index)),
                    None,
                )
                .await,
            StatusCode::ACCEPTED,
        );
        let job = ended(&mut world.browser, &job["job_id"]).await;
        assert_eq!(job["state"], "succeeded", "{action} {index}: {job}");
    }
    // Nothing runs from here on: the retags the edits below plan wait.
    world.agent.take().unwrap().stop().await;
    let release_of = |holding: &Value| holding["release_id"].as_i64().unwrap();
    // Album 5's second Track retitled, album 6's dropped.
    for (index, keep_second) in [(5, true), (6, false)] {
        let holding = world.holding_now(world.holding(index)).await;
        let release_id = release_of(&holding);
        let release = status(
            world
                .browser
                .get(&format!("/api/releases/{release_id}"))
                .await,
            StatusCode::OK,
        );
        let medium = &release["media"][0];
        let tracks: Vec<Value> = medium["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|track| keep_second || track["position"] == 1)
            .map(|track| {
                let title = track["title"]["original"].as_str().unwrap();
                json!({"id": track["id"], "position": track["position"],
                "title": {"original": if track["position"] == 2 {
                    format!("{title} (Reprise)")
                } else {
                    title.to_owned()
                }}})
            })
            .collect();
        status(
            world
                .browser
                .put(
                    &format!("/api/releases/{release_id}"),
                    json!({
                        "title": release["title"],
                        "artist_credit": {"entries": [
                            {"artist_id": release["artist_credit"]["entries"][0]["artist"]["id"]}]},
                        "date": release["date"],
                        "media": [{"id": medium["id"], "position": 1, "tracks": tracks}],
                    }),
                )
                .await,
            StatusCode::OK,
        );
    }
    // Albums 8–11's Artist, renamed and given a MusicBrainz ID.
    let release_id = release_of(&world.holding_now(world.holding(9)).await);
    let release = status(
        world
            .browser
            .get(&format!("/api/releases/{release_id}"))
            .await,
        StatusCode::OK,
    );
    let artist_id = &release["artist_credit"]["entries"][0]["artist"]["id"];
    status(
        world
            .browser
            .put(
                &format!("/api/artists/{artist_id}"),
                json!({"name": {"original": "Artist Two"},
                       "musicbrainz_id": "4f9bd1a2-5c33-4c51-9d6f-1b0f6e0c2a11"}),
            )
            .await,
        StatusCode::OK,
    );

    let mut seen = BTreeSet::new();
    for library_id in [world.library_id, second] {
        let page = status(
            world
                .browser
                .get(&format!(
                    "/api/media-libraries/{library_id}/holdings?limit=500"
                ))
                .await,
            StatusCode::OK,
        );
        let mut each = BTreeMap::new();
        for listed in page["holdings"].as_array().unwrap() {
            let holding_id = listed["id"].as_i64().unwrap();
            let own = world.holding_now(holding_id).await;
            assert_eq!(flags(listed), flags(&own), "Holding {holding_id}: {own}");
            each.insert(holding_id, flags(&own));
            if library_id == world.library_id {
                seen.insert(flags(&own));
            }
        }
        assert_eq!(each.len() as i64, page["total"].as_i64().unwrap());
        // One page of 10, as the list completes a page alone.
        let first = status(
            world
                .browser
                .get(&format!(
                    "/api/media-libraries/{library_id}/holdings?limit=10&offset=3"
                ))
                .await,
            StatusCode::OK,
        );
        for listed in first["holdings"].as_array().unwrap() {
            assert_eq!(flags(listed), each[&listed["id"].as_i64().unwrap()]);
        }
        let summary = status(
            world
                .browser
                .get(&format!(
                    "/api/media-libraries/{library_id}/holdings/summary"
                ))
                .await,
            StatusCode::OK,
        );
        let count = |test: fn(&(bool, bool)) -> bool| each.values().filter(|f| test(f)).count();
        assert_eq!(summary["tags_differ"], count(|f| f.0), "{summary}");
        assert_eq!(summary["paths_out_of_date"], count(|f| f.1), "{summary}");
        for tags in [None, Some(true), Some(false)] {
            for paths in [None, Some(true), Some(false)] {
                let mut query = Vec::new();
                if let Some(tags) = tags {
                    query.push(format!("tags_differ={tags}"));
                }
                if let Some(paths) = paths {
                    query.push(format!("paths_out_of_date={paths}"));
                }
                let query = query.join("&");
                let mut wanted: Vec<i64> = each
                    .iter()
                    .filter(|(_, f)| {
                        tags.is_none_or(|tags| f.0 == tags)
                            && paths.is_none_or(|paths| f.1 == paths)
                    })
                    .map(|(id, _)| *id)
                    .collect();
                wanted.sort_unstable();
                let ids = status(
                    world
                        .browser
                        .get(&format!(
                            "/api/media-libraries/{library_id}/holdings/ids?{query}"
                        ))
                        .await,
                    StatusCode::OK,
                );
                let mut matched: Vec<i64> = ids["ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|id| id.as_i64().unwrap())
                    .collect();
                matched.sort_unstable();
                assert_eq!(matched, wanted, "ids?{query}");
                let listed = status(
                    world
                        .browser
                        .get(&format!(
                            "/api/media-libraries/{library_id}/holdings?limit=500&{query}"
                        ))
                        .await,
                    StatusCode::OK,
                );
                assert_eq!(listed["total"], wanted.len(), "holdings?{query}");
            }
        }
    }
    assert_eq!(
        seen.len(),
        4,
        "every way the flags go is in the library: {seen:?}"
    );

    // Sorted by what is to be done to their files (#1232): some in every
    // way, with files the Agent can't write in one that has nothing else,
    // and the ones with nothing at all last both ways.
    let uri = format!("/api/media-libraries/{}/holdings", world.library_id);
    let fine = format!("{uri}?tags_differ=false&paths_out_of_date=false&limit=500");
    let fine = status(world.browser.get(&fine).await, StatusCode::OK);
    let fine: Vec<i64> = fine["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|holding| holding["id"].as_i64().unwrap())
        .collect();
    assert!(fine.len() > 1, "{fine:?}");
    sqlx::query("UPDATE library_files SET writable = false WHERE holding_id = $1")
        .bind(fine[0])
        .execute(&pool)
        .await
        .unwrap();
    for order in ["asc", "desc"] {
        let page = format!("{uri}?sort=file_state&order={order}&limit=500");
        let page = status(world.browser.get(&page).await, StatusCode::OK);
        let states = crate::scans::holdings_in_order(&page, "file_state", order);
        // Whether or not a job waits as well, the last digit.
        let kinds: BTreeSet<_> = states.iter().map(|state| state.map(|it| it >> 1)).collect();
        for kind in [None, Some(0b001), Some(0b010), Some(0b011), Some(0b100)] {
            assert!(kinds.contains(&kind), "{kind:?} in {states:?}");
        }
        assert_eq!(*states.last().unwrap(), None, "nothing to do comes last");
        // "All that match" is in the same order.
        let ids = format!("{uri}/ids?sort=file_state&order={order}");
        let ids = status(world.browser.get(&ids).await, StatusCode::OK);
        let listed: Vec<&Value> = page["holdings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|holding| &holding["id"])
            .collect();
        assert_eq!(
            ids["ids"].as_array().unwrap().iter().collect::<Vec<_>>(),
            listed
        );
    }
}
