//! Scans (#59): the real Agent walks a synthetic library tree in a
//! temporary directory (`discurator_agent::fixtures::library`: every format,
//! per-disc folders, loose files, Extra files, an Excluded path), the
//! server groups and matches what it found, Found albums are confirmed into
//! Holdings without a file on the disk changing, and a rescan after the
//! tree changed recognises a moved album and forgets a deleted one. A
//! hand-driven Agent shows that a Scan the server didn't hear every file of
//! changes nothing.

use crate::support;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::{
    databases::{Databases, Endpoints},
    discs::FakeDiscs,
    drives::DriveSource,
    fixtures::library::{self, Ids},
    library_roots::LibraryRoots,
    ripping::{self, Ripper},
    session::{self, Ended, Target},
};
use discurator_protocol::{
    AgentMessage, DriveReport, FileHashes, JobFinished, JobOutcome, JobProgress, OperationOutcome,
    ScanBatch, ScanSummary, ScannedFile, ServerMessage, Sha256, Status,
};
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, Response, agent::Server};
use tokio::{sync::watch, task::JoinHandle};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-scans-{name}-{}-{}",
            std::process::id(),
            rand_suffix()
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

fn rand_suffix() -> u64 {
    getrandom::u64().unwrap()
}

fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

fn id(value: &Value) -> i64 {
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
struct RealAgent {
    stop: watch::Sender<bool>,
    task: JoinHandle<Ended>,
}

impl RealAgent {
    async fn start(server: &Server, agent_id: i64, token: &str, root: &Path) -> Self {
        let target = Target::new(&format!("http://{}", server.address), token.to_owned()).unwrap();
        let roots = LibraryRoots::new([root.to_path_buf()]).unwrap();
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            session::run(&target, &NoDrives, &roots, &mut unconfirmed, &mut stopping).await
        });
        let wanted = json!([root.to_str().unwrap()]);
        for _ in 0..1500 {
            let agent = server.agent_record(agent_id).await;
            if agent["online"] == true && agent["allowed_library_roots"] == wanted {
                return Self { stop, task };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the Agent never connected and reported its roots");
    }

    /// The real Agent with its Rip sessions, so that its jobs look discs up
    /// in AccurateRip and CTDB: here a fake that has no disc at all.
    async fn with_lookups(
        server: &Server,
        agent_id: i64,
        token: &str,
        root: &Path,
        spool: PathBuf,
    ) -> Self {
        let target = Target::new(&format!("http://{}", server.address), token.to_owned()).unwrap();
        let roots = LibraryRoots::new([root.to_path_buf()]).unwrap();
        let ripper = Ripper::spawn(ripping::Settings {
            drives: std::sync::Arc::new(NoDrives),
            discs: std::sync::Arc::new(FakeDiscs::default()),
            library_roots: roots.clone(),
            spool,
            databases: Databases::new(empty_databases().await).unwrap(),
            poll: Duration::from_millis(50),
        });
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            session::run_with(
                &target,
                &NoDrives,
                &roots,
                &mut unconfirmed,
                &mut stopping,
                Some(&ripper),
            )
            .await
        });
        let wanted = json!([root.to_str().unwrap()]);
        for _ in 0..1500 {
            let agent = server.agent_record(agent_id).await;
            if agent["online"] == true && agent["allowed_library_roots"] == wanted {
                return Self { stop, task };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the Agent never connected and reported its roots");
    }

    async fn stop(self) {
        self.stop.send_replace(true);
        assert_eq!(self.task.await.unwrap(), Ended::Shutdown);
    }
}

/// AccurateRip and CTDB that have no disc at all.
async fn empty_databases() -> Endpoints {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let app = axum::Router::new().fallback(|| async { StatusCode::NOT_FOUND });
        axum::serve(listener, app).await.unwrap();
    });
    Endpoints {
        accuraterip: format!("http://{address}/"),
        ctdb: format!("http://{address}/"),
        connect_timeout: Duration::from_secs(2),
        timeout: Duration::from_secs(5),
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

async fn host(server: &Server, name: &str) -> (i64, String) {
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: name.to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    (agent.id, token.into_string())
}

/// Wait for the Scan `scan_id` to end, and for its library's Found albums
/// to be matched; the Scan.
async fn scanned(browser: &mut Browser, scan_id: i64) -> Value {
    for _ in 0..3000 {
        let scan = status(
            browser.get(&format!("/api/scans/{scan_id}")).await,
            StatusCode::OK,
        );
        if scan["state"] != "running" && scan["unmatched"] == 0 {
            return scan;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("Scan {scan_id} never ended");
}

/// Every file under `root`, by path, and its SHA-256.
fn tree(root: &Path) -> BTreeMap<String, Sha256> {
    fn walk(root: &Path, dir: &Path, into: &mut BTreeMap<String, Sha256>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                walk(root, &entry.path(), into);
            } else {
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                into.insert(
                    relative,
                    discurator_agent::files::hash(&entry.path()).unwrap().sha256,
                );
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(root, root, &mut files);
    files
}

/// The library's Found albums, by folder.
async fn albums(browser: &mut Browser, library_id: i64) -> BTreeMap<String, Value> {
    let page = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/found-albums?limit=500"
            ))
            .await,
        StatusCode::OK,
    );
    page["found_albums"]
        .as_array()
        .unwrap()
        .iter()
        .map(|album| (album["folder"].as_str().unwrap().to_owned(), album.clone()))
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_scan_finds_albums_that_are_confirmed_as_they_are_and_a_rescan_reconciles(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("tree");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();

    // A Release already here, with a physical Copy: what First Light's
    // MusicBrainz album ID matches.
    let mbid = "6f1c2e3d-4b5a-4c6d-8e7f-000000000001";
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "The Example Ensemble"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "First Light"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "date": "2004",
                    "musicbrainz_id": mbid,
                    "media": [{"position": 1, "tracks": [
                        {"position": 1, "title": {"original": "Morning"}},
                        {"position": 2, "title": {"original": "Noon"}},
                    ]}],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let shelf = status(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    let copy = status(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&shelf), "release_id": id(&release)})),
            )
            .await,
        StatusCode::CREATED,
    );
    let digital = status(
        browser
            .post("/api/collections", Some(json!({"name": "Digital music"})))
            .await,
        StatusCode::CREATED,
    );

    library::build(
        &root,
        &Ids {
            musicbrainz_album: Some(mbid.to_owned()),
        },
    );
    let before = tree(&root);
    let (agent_id, token) = host(&server, "nas").await;
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({
                    "name": "Lossless",
                    "agent_id": agent_id,
                    "root_path": root.to_str().unwrap(),
                    "excluded_paths": ["/Audiobooks/", "Audiobooks"],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(library["excluded_paths"], json!(["Audiobooks"]));
    let library_id = id(&library);

    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/scans"),
                Some(json!({"collection_id": id(&digital), "look_up": false})),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(scan["state"], "running");
    assert_eq!(scan["excluded_paths"], json!(["Audiobooks"]));
    // One at a time.
    status(
        browser
            .post(&format!("/api/media-libraries/{library_id}/scans"), None)
            .await,
        StatusCode::CONFLICT,
    );
    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["state"], "succeeded", "{scan}");
    let summary = &scan["summary"];
    // 24 files, less the 3 every Scan skips and the excluded audiobook.
    assert_eq!(summary["files"], 20, "{summary}");
    assert_eq!(summary["found_albums"], 7, "{summary}");
    assert_eq!(summary["forgotten"], 0);

    let found = albums(&mut browser, library_id).await;
    assert_eq!(
        found.keys().collect::<Vec<_>>(),
        [
            "Example Ensemble",
            "Example Ensemble/2004 - First Light",
            "Example Ensemble/Quiet Hours",
            "Example Ensemble/Second Wind",
            "Kept As Is/Old Tape",
            "Split Set (Disc 1)",
            "Various Artists/Night Drive",
        ]
    );
    let first = &found["Example Ensemble/2004 - First Light"];
    assert_eq!(first["own_folder"], true);
    assert_eq!(first["track_count"], 2);
    assert_eq!(first["formats"], json!(["flac"]));
    assert_eq!(first["suggestions"][0]["release_id"], id(&release));
    assert_eq!(first["suggestions"][0]["strength"], "strong");
    assert_eq!(first["suggestions"][0]["matched_by"], "musicbrainz_id");
    assert_eq!(first["proposal"]["strong"], true);
    assert_eq!(
        first["proposal"]["copy"],
        json!({"kind": "files_of_copy", "copy_id": id(&copy)})
    );
    let second = &found["Example Ensemble/Second Wind"];
    assert_eq!(
        (second["track_count"].clone(), second["disc_count"].clone()),
        (json!(3), json!(2))
    );
    assert_eq!(second["formats"], json!(["mp3"]));
    assert_eq!(
        second["suggestions"],
        json!([]),
        "nothing here has its barcode"
    );
    assert_eq!(
        second["proposal"]["copy"],
        json!({"kind": "new_digital_copy", "collection_id": id(&digital)})
    );
    let loose = &found["Example Ensemble"];
    assert_eq!(loose["own_folder"], false);
    assert_eq!(loose["title"], "Single Song");
    assert_eq!(loose["formats"], json!(["ogg_vorbis"]));
    let night = &found["Various Artists/Night Drive"];
    assert_eq!(night["formats"], json!(["mp4", "opus"]));
    assert_eq!(night["album_artist"], "Various Artists");
    let kept = &found["Kept As Is/Old Tape"];
    assert_eq!(kept["formats"], json!(["ape", "wv"]));
    let split = &found["Split Set (Disc 1)"];
    assert_eq!(split["own_folder"], false, "two sibling folders, joined");
    assert_eq!(
        (split["track_count"].clone(), split["disc_count"].clone()),
        (json!(2), json!(2))
    );

    // First Light's detail: its tracks, cover and Extra files.
    let detail = status(
        browser
            .get(&format!("/api/found-albums/{}", id(first)))
            .await,
        StatusCode::OK,
    );
    let kinds: Vec<(&str, &str)> = detail["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"]
                    .as_str()
                    .unwrap()
                    .rsplit_once("Light/")
                    .unwrap()
                    .1,
                file["kind"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        kinds,
        [
            ("01 Morning.flac", "track"),
            ("02 Noon.flac", "track"),
            ("First Light.cue", "extra"),
            ("First Light.log", "extra"),
            ("Scans/booklet.png", "extra"),
            ("cover.jpg", "cover"),
        ]
    );
    let morning = &detail["files"][0];
    assert!(morning["duration_ms"].as_i64().unwrap() >= 300, "{morning}");
    assert_eq!(morning["lossless"], true);
    assert!(
        morning["tags"]
            .as_array()
            .unwrap()
            .contains(&json!({"name": "MUSICBRAINZ_ALBUMID", "value": mbid}))
    );

    // The strong match, confirmed with the others as strong (none): the
    // files of the physical Copy.
    let confirmed = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/confirm"),
                Some(json!({"strong": true})),
            )
            .await,
        StatusCode::OK,
    );
    assert_eq!(
        confirmed["confirmed"].as_array().unwrap().len(),
        1,
        "{confirmed}"
    );
    let first_holding = &confirmed["confirmed"][0];
    assert_eq!(first_holding["release_id"], id(&release));
    assert_eq!(first_holding["copy_id"], id(&copy));
    assert_eq!(first_holding["copy_created"], false);
    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", first_holding["holding_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(holding["folder"], "Example Ensemble/2004 - First Light");
    assert_eq!(holding["tags_differ"], true, "tagged elsewhere");
    assert_eq!(
        holding["paths_out_of_date"], true,
        "not named as the library names it"
    );
    let track_ids: Vec<&Value> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["kind"] == "track")
        .map(|file| &file["track_id"])
        .collect();
    assert_eq!(
        track_ids,
        [
            &release["media"][0]["tracks"][0]["id"],
            &release["media"][0]["tracks"][1]["id"]
        ]
    );
    let extras = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|file| file["kind"] == "extra")
        .count();
    assert_eq!(extras, 3);

    // Second Wind: made from its tags, a new Digital Copy as proposed.
    let second_wind = status(
        browser
            .post(
                &format!("/api/found-albums/{}/confirm", id(second)),
                Some(json!({"release": {"from": "tags"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(second_wind["release_created"], true);
    assert_eq!(second_wind["copy_created"], true);
    let made = status(
        browser
            .get(&format!("/api/releases/{}", second_wind["release_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(made["title"]["original"], "Second Wind");
    assert_eq!(made["barcode"], "0000000000017");
    assert_eq!(made["date"], "2006-05-01");
    assert_eq!(made["media"].as_array().unwrap().len(), 2);
    assert_eq!(made["media"][0]["tracks"][1]["title"]["original"], "Drift");
    assert_eq!(
        made["artist_credit"]["entries"][0]["artist"]["id"],
        id(&artist),
        "the Artist of that name"
    );
    let digital_copy = status(
        browser
            .get(&format!("/api/copies/{}", second_wind["copy_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(digital_copy["kind"], "digital");
    assert_eq!(digital_copy["collection_id"], id(&digital));

    // The loose file: a Holding with no Copy, in the folder the library
    // would name it.
    let single = status(
        browser
            .post(
                &format!("/api/found-albums/{}/confirm", id(loose)),
                Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(single["copy_id"], Value::Null);
    let single_holding = status(
        browser
            .get(&format!("/api/holdings/{}", single["holding_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(single_holding["folder"], "The Example Ensemble/Single Song");
    assert_eq!(single_holding["paths_out_of_date"], true);
    assert_eq!(
        single_holding["files"][0]["path"], "Example Ensemble/Single Song.ogg",
        "the file stays where it is"
    );
    // The split set, joined: one Release of two Media.
    let split_holding = status(
        browser
            .post(
                &format!("/api/found-albums/{}/confirm", id(split)),
                Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let split_release = status(
        browser
            .get(&format!("/api/releases/{}", split_holding["release_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(split_release["media"].as_array().unwrap().len(), 2);
    // An album can't be confirmed twice, and one with no suggestion needs
    // a Release chosen.
    status(
        browser
            .post(&format!("/api/found-albums/{}/confirm", id(second)), None)
            .await,
        StatusCode::CONFLICT,
    );
    status(
        browser
            .post(&format!("/api/found-albums/{}/confirm", id(night)), None)
            .await,
        StatusCode::CONFLICT,
    );
    status(
        browser
            .post(&format!("/api/found-albums/{}/ignore", id(kept)), None)
            .await,
        StatusCode::OK,
    );

    // Nothing on the disk changed.
    assert_eq!(tree(&root), before);

    // The tree changes: First Light moved, Second Wind deleted, a track of
    // Night Drive removed.
    library::rearrange(&root);
    let rescan = status(
        browser
            .post(&format!("/api/media-libraries/{library_id}/scans"), None)
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(rescan["look_up"], true, "no body: the defaults");
    let rescan = scanned(&mut browser, id(&rescan)).await;
    assert_eq!(rescan["state"], "succeeded", "{rescan}");
    let summary = &rescan["summary"];
    assert_eq!(summary["forgotten"], 1, "{summary}");
    assert_eq!(summary["moved"], 6, "{summary}");
    assert_eq!(
        summary["found_albums"], 1,
        "Night Drive, found again: {summary}"
    );
    assert_eq!(summary["ignored_albums"], 1, "{summary}");

    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", first_holding["holding_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(holding["folder"], "Moved/First Light");
    // The cover and the booklet scan are one image: each keeps its name.
    let kind_at = |path: &str| {
        holding["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"] == path)
            .map(|file| file["kind"].clone())
    };
    assert_eq!(kind_at("Moved/First Light/cover.jpg"), Some(json!("cover")));
    assert_eq!(
        kind_at("Moved/First Light/Scans/booklet.png"),
        Some(json!("extra"))
    );
    assert!(
        holding["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["path"]
                .as_str()
                .unwrap()
                .starts_with("Moved/First Light/")
                && file["verified"]["verification"] == "intact"),
        "{holding}"
    );
    status(
        browser
            .get(&format!("/api/holdings/{}", second_wind["holding_id"]))
            .await,
        StatusCode::NOT_FOUND,
    );
    let forgotten = status(
        browser
            .get(&format!(
                "/api/scans/{}/changes?kind=forgotten",
                id(&rescan)
            ))
            .await,
        StatusCode::OK,
    );
    assert_eq!(forgotten.as_array().unwrap().len(), 1);
    let message = forgotten[0]["message"].as_str().unwrap();
    assert!(
        message.contains("Example Ensemble/Second Wind") && message.contains("forgotten"),
        "{message}"
    );
    assert_eq!(forgotten[0]["release_id"], second_wind["release_id"]);

    let found = albums(&mut browser, library_id).await;
    assert_eq!(found["Kept As Is/Old Tape"]["state"], "ignored");
    let night = &found["Various Artists/Night Drive"];
    assert_eq!(night["state"], "pending");
    assert_eq!(night["track_count"], 1);
    assert!(!found.contains_key("Example Ensemble/Second Wind"));
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_scan_the_server_didnt_hear_every_file_of_changes_nothing(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, token) = host(&server, "lossy").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Lossy", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
        StatusCode::CREATED,
    );
    // An Excluded path that isn't one.
    let mut bad = library.clone();
    for field in [
        "id",
        "root_allowed",
        "holding_count",
        "holdings_size",
        "unwritable_holding_count",
        "last_scan",
        "trash_size",
        "created_at",
        "updated_at",
        "revision",
    ] {
        bad.as_object_mut().unwrap().remove(field);
    }
    bad["excluded_paths"] = json!(["a/../b"]);
    status(
        browser
            .put(&format!("/api/media-libraries/{}", id(&library)), bad)
            .await,
        StatusCode::BAD_REQUEST,
    );
    // A Holding whose files the Scan won't hear of.
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Someone"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Kept"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let holding_id: i64 = sqlx::query_scalar(
        "INSERT INTO holdings (release_id, media_library_id, number, folder)
         VALUES ($1, $2, 1, 'Someone/Kept') RETURNING id",
    )
    .bind(id(&release))
    .bind(id(&library))
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO library_files (media_library_id, path, holding_id, kind, size, sha256)
         VALUES ($1, 'Someone/Kept/01.flac', $2, 'track', 1, $3)",
    )
    .bind(id(&library))
    .bind(holding_id)
    .bind("ab".repeat(32))
    .execute(&pool)
    .await
    .unwrap();

    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{}/scans", id(&library)),
                None,
            )
            .await,
        StatusCode::CREATED,
    );
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command { .. }
    ));
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(job) = agent.receive().await else {
        panic!("expected the Scan's job");
    };
    let sha = Sha256::from_hex(&"cd".repeat(32)).unwrap();
    agent
        .send(&AgentMessage::ScanFiles(ScanBatch {
            job_id: job.job_id,
            operation: 0,
            files: vec![ScannedFile {
                path: "Other/01.flac".to_owned(),
                hashes: FileHashes {
                    size: 10,
                    sha256: sha,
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
        }))
        .await;
    // A batch the server refuses: a path a Scan never reports.
    agent
        .send(&AgentMessage::ScanFiles(ScanBatch {
            job_id: job.job_id,
            operation: 0,
            files: vec![ScannedFile {
                path: "Other/../Someone/Kept/01.flac".to_owned(),
                hashes: FileHashes {
                    size: 1,
                    sha256: Sha256::from_hex(&"ab".repeat(32)).unwrap(),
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
        }))
        .await;
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: job.job_id,
            operation: 0,
            outcome: OperationOutcome::scanned(ScanSummary {
                files: 2,
                bytes: 11,
                listing: None,
            }),
        }))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: job.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    agent.handled().await;
    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["state"], "failed");
    assert_eq!(scan["files"], 1);
    let error = scan["error"].as_str().unwrap();
    assert!(
        error.contains("2 files, but 1 reached the server"),
        "{error}"
    );
    assert_eq!(scan["summary"], Value::Null);
    // The Holding is as it was, and nothing was found.
    status(
        browser.get(&format!("/api/holdings/{holding_id}")).await,
        StatusCode::OK,
    );
    assert!(albums(&mut browser, id(&library)).await.is_empty());
    // Its job's a Scan's: not retried, scanned again.
    status(
        browser
            .post(&format!("/api/jobs/{}/retry", scan["job_id"]), None)
            .await,
        StatusCode::CONFLICT,
    );
}

/// Imported Rips (#501): confirmed albums get a Verdict of our own. A rip
/// log's disc ID matches the Release with a Medium of it; its files, as
/// ripped, make Secure Imported Rips on the Copy's Disc (neither database
/// has the disc); a tampered log's file is Suspect; an album without a log
/// is checked against the TOC its lengths make; lossy ones get none.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn confirmed_albums_get_imported_rips_with_a_verdict_of_our_own(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("imported");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    library::build(&root, &Ids::default());
    let before = tree(&root);

    // First Light's disc: two tracks of 30 sectors.
    let (disc_id, _) = discurator_server::scans::logs::disc_id(&discurator_protocol::DiscToc {
        tracks: vec![
            discurator_protocol::TocEntry {
                number: 1,
                start: 0,
                data: false,
            },
            discurator_protocol::TocEntry {
                number: 2,
                start: 30,
                data: false,
            },
        ],
        lead_out: 60,
    })
    .unwrap();
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "The Example Ensemble"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "First Light"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [{"position": 1, "disc_ids": [disc_id], "tracks": [
                        {"position": 1, "title": {"original": "Morning"}},
                        {"position": 2, "title": {"original": "Noon"}},
                    ]}],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let shelf = status(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    let copy = status(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&shelf), "release_id": id(&release)})),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(copy["rip_state"], "not_ripped");

    let (agent_id, token) = host(&server, "nas").await;
    let agent =
        RealAgent::with_lookups(&server, agent_id, &token, &root, scratch.0.join("spool")).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Lossless", "agent_id": agent_id,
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
    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["state"], "succeeded", "{scan}");
    let found = albums(&mut browser, library_id).await;

    // The log, read, and its disc ID the strongest match.
    let first = &found["Example Ensemble/2004 - First Light"];
    let logs = first["logs"].as_array().unwrap();
    assert_eq!(logs.len(), 1, "{first}");
    assert_eq!(logs[0]["disc_id"], disc_id);
    assert_eq!(logs[0]["log"]["engine"], "eac");
    assert_eq!(logs[0]["log"]["tracks"].as_array().unwrap().len(), 2);
    assert_eq!(first["suggestions"][0]["matched_by"], "disc_id");
    assert_eq!(first["suggestions"][0]["strength"], "strong");
    assert_eq!(first["suggestions"][0]["release_id"], id(&release));

    let confirmed = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/confirm"),
                Some(json!({"strong": true})),
            )
            .await,
        StatusCode::OK,
    );
    let first_holding = &confirmed["confirmed"][0];
    assert_eq!(first_holding["copy_id"], id(&copy));
    let job = ended(&mut browser, &first_holding["check_job_id"]).await;
    assert_eq!(job["kind"], "holding_rip_check");
    assert_eq!(job["state"], "succeeded", "{job}");
    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", first_holding["holding_id"]))
            .await,
        StatusCode::OK,
    );
    let checks = holding["rip_checks"].as_array().unwrap();
    assert_eq!(checks.len(), 1, "{holding}");
    assert_eq!(checks[0]["verdict"], "secure", "{holding}");
    assert_eq!(checks[0]["files_as_ripped"], true);
    let rip_id = checks[0]["rip_id"].clone();
    assert!(
        holding["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["kind"] == "track")
            .all(|file| file["rip_id"] == rip_id),
        "{holding}"
    );
    let rip = status(
        browser.get(&format!("/api/rips/{rip_id}")).await,
        StatusCode::OK,
    );
    assert_eq!(rip["origin"], "imported");
    assert_eq!(rip["disc_id"], copy["discs"][0]["id"], "somebody's own CD");
    assert_eq!(rip["medium_id"], release["media"][0]["id"]);
    assert!(
        rip["engine"]
            .as_str()
            .unwrap()
            .starts_with("Exact Audio Copy V1.6")
    );
    assert_eq!(rip["drive_vendor"], "EXAMPLE DVD-RW DV-1000");
    assert_eq!(rip["read_offset"], 6);
    assert_eq!(rip["verification"]["accuraterip"]["status"], "not_found");
    assert_eq!(rip["files_as_ripped"]["all_match"], true);
    assert_eq!(rip["files_as_ripped"]["tracks"][0]["result"], "matches");
    // The Copy's rip state counts it.
    let copy_now = status(
        browser.get(&format!("/api/copies/{}", id(&copy))).await,
        StatusCode::OK,
    );
    assert_eq!(copy_now["rip_state"], "secure");

    // Logs stored by an older parser that stopped at track 1 (#579): a
    // check again reads them anew from their text, so it goes by the whole
    // TOC, and the album's logs are what the parser reads now.
    sqlx::query(
        "UPDATE found_albums
         SET logs = jsonb_set(jsonb_set(logs, '{0,log,toc,tracks}',
                                        jsonb_build_array(logs->0->'log'->'toc'->'tracks'->0)),
                              '{0,log,tracks}', jsonb_build_array(logs->0->'log'->'tracks'->0))
         WHERE id = $1",
    )
    .bind(id(first))
    .execute(&pool)
    .await
    .unwrap();
    let again = status(
        browser
            .post(
                &format!("/api/holdings/{}/check-rips", first_holding["holding_id"]),
                None,
            )
            .await,
        StatusCode::ACCEPTED,
    );
    let job = ended(&mut browser, &again["job_id"]).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", first_holding["holding_id"]))
            .await,
        StatusCode::OK,
    );
    let checks = holding["rip_checks"].as_array().unwrap();
    assert_eq!(checks[0]["verdict"], "secure", "{holding}");
    assert_ne!(checks[0]["rip_id"], rip_id, "another Rip");
    let rip = status(
        browser
            .get(&format!("/api/rips/{}", checks[0]["rip_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(rip["files_as_ripped"]["all_match"], true, "{rip}");
    assert_eq!(rip["log_claim"]["tracks"].as_array().unwrap().len(), 2);
    let stored: Value = sqlx::query_scalar("SELECT logs FROM found_albums WHERE id = $1")
        .bind(id(first))
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(stored, first["logs"], "read again and stored");

    // The split set: a Rip of each Medium alone, the tampered one Suspect.
    let split = status(
        browser
            .post(
                &format!(
                    "/api/found-albums/{}/confirm",
                    id(&found["Split Set (Disc 1)"])
                ),
                Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    ended(&mut browser, &split["check_job_id"]).await;
    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", split["holding_id"]))
            .await,
        StatusCode::OK,
    );
    let mut checks: Vec<Value> = holding["rip_checks"].as_array().unwrap().clone();
    assert_eq!(checks.len(), 2, "{holding}");
    let made = status(
        browser
            .get(&format!("/api/releases/{}", split["release_id"]))
            .await,
        StatusCode::OK,
    );
    let medium = |position: usize| made["media"][position]["id"].clone();
    checks.sort_by_key(|check| (check["medium_id"] != medium(0)) as u8);
    assert_eq!(checks[0]["verdict"], "secure", "{checks:?}");
    assert_eq!(checks[0]["files_as_ripped"], true);
    assert_eq!(
        checks[1]["verdict"], "suspect",
        "the tampered log: {checks:?}"
    );
    assert_eq!(checks[1]["files_as_ripped"], false);
    let tampered = status(
        browser
            .get(&format!("/api/rips/{}", checks[1]["rip_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(tampered["disc_id"], Value::Null, "a Medium alone");
    assert_eq!(
        tampered["files_as_ripped"]["tracks"][0]["result"],
        "differs"
    );
    assert!(tampered["files_as_ripped"]["why"].as_str().is_some());
    assert_eq!(tampered["log_claim"]["engine"], "xld");

    // No log: the TOC its lengths make, and nothing clean.
    let quiet = status(
        browser
            .post(
                &format!(
                    "/api/found-albums/{}/confirm",
                    id(&found["Example Ensemble/Quiet Hours"])
                ),
                Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    ended(&mut browser, &quiet["check_job_id"]).await;
    let holding = status(
        browser
            .get(&format!("/api/holdings/{}", quiet["holding_id"]))
            .await,
        StatusCode::OK,
    );
    let checks = holding["rip_checks"].as_array().unwrap();
    assert_eq!(checks[0]["verdict"], "suspect", "{holding}");
    let quiet_rip = status(
        browser
            .get(&format!("/api/rips/{}", checks[0]["rip_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(
        quiet_rip["files_as_ripped"]["tracks"][0]["result"],
        "not_in_log"
    );
    assert_eq!(quiet_rip["engine"], Value::Null);
    assert_eq!(
        quiet_rip["verification"]["tracks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Lossy files get none.
    let lossy = status(
        browser
            .post(
                &format!(
                    "/api/found-albums/{}/confirm",
                    id(&found["Example Ensemble/Second Wind"])
                ),
                Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    assert_eq!(lossy["check_job_id"], Value::Null);
    status(
        browser
            .post(
                &format!("/api/holdings/{}/check-rips", lossy["holding_id"]),
                None,
            )
            .await,
        StatusCode::CONFLICT,
    );
    // Checking again makes another Rip.
    let again = status(
        browser
            .post(
                &format!("/api/holdings/{}/check-rips", quiet["holding_id"]),
                None,
            )
            .await,
        StatusCode::ACCEPTED,
    );
    ended(&mut browser, &again["job_id"]).await;

    // Nothing on the disk changed.
    assert_eq!(tree(&root), before);
    agent.stop().await;
}

/// Checks that `page`, all of a library's Holdings sorted by `sort`
/// (`verdict` or `file_state`, #1232), is in that order: what has no value
/// last whatever the `order`, and what is the same by folder. Gives the
/// values, `None` for none.
pub(crate) fn holdings_in_order(page: &Value, sort: &str, order: &str) -> Vec<Option<u8>> {
    let value = |holding: &Value| -> Option<u8> {
        if sort == "verdict" {
            return match holding["verdict"].as_str()? {
                "suspect" => Some(1),
                "secure" => Some(2),
                "accurate" => Some(3),
                other => panic!("{other} is no Verdict"),
            };
        }
        let to_do = [
            holding["unwritable_files"].as_i64().unwrap() > 0,
            holding["tags_differ"].as_bool().unwrap(),
            holding["paths_out_of_date"].as_bool().unwrap(),
            !holding["pending_job_ids"].as_array().unwrap().is_empty(),
        ]
        .into_iter()
        .fold(0, |all, each| all * 2 + u8::from(each));
        (to_do > 0).then_some(to_do)
    };
    let holdings = page["holdings"].as_array().unwrap();
    assert_eq!(page["total"], holdings.len(), "all of them on one page");
    let key = |holding: &Value| {
        let known = value(holding);
        let not_verified = holding["not_verified"].as_bool().unwrap();
        (
            known.is_none(),
            known.map(|value| match order {
                "asc" => i16::from(value),
                _ => -i16::from(value),
            }),
            sort == "verdict" && !not_verified,
            holding["folder"].as_str().unwrap().to_lowercase(),
        )
    };
    let keys: Vec<_> = holdings.iter().map(key).collect();
    let mut sorted = keys.clone();
    sorted.sort();
    assert_eq!(keys, sorted, "{sort} {order}");
    holdings.iter().map(value).collect()
}

/// A library's Holdings as one list (#517): every format, with and without
/// Copies and Rips, and a pending job; each filter, a sort, and the ids for
/// "all that match".
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_librarys_holdings_are_listed_filtered_and_sorted(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("holdings-list");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    library::build(&root, &Ids::default());
    let (disc_id, _) = discurator_server::scans::logs::disc_id(&discurator_protocol::DiscToc {
        tracks: vec![
            discurator_protocol::TocEntry {
                number: 1,
                start: 0,
                data: false,
            },
            discurator_protocol::TocEntry {
                number: 2,
                start: 30,
                data: false,
            },
        ],
        lead_out: 60,
    })
    .unwrap();
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "The Example Ensemble"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "First Light"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "date": "2004",
                    "media": [{"position": 1, "disc_ids": [disc_id], "tracks": [
                        {"position": 1, "title": {"original": "Morning"}},
                        {"position": 2, "title": {"original": "Noon"}},
                    ]}],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let shelf = status(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    let digital = status(
        browser
            .post("/api/collections", Some(json!({"name": "Digital"})))
            .await,
        StatusCode::CREATED,
    );
    let copy = status(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&shelf), "release_id": id(&release)})),
            )
            .await,
        StatusCode::CREATED,
    );
    let (agent_id, token) = host(&server, "nas").await;
    let agent =
        RealAgent::with_lookups(&server, agent_id, &token, &root, scratch.0.join("spool")).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Lossless", "agent_id": agent_id,
                            "root_path": root.to_str().unwrap(), "excluded_paths": ["Audiobooks"]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&library);
    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/scans"),
                Some(json!({"look_up": false, "collection_id": id(&digital)})),
            )
            .await,
        StatusCode::CREATED,
    );
    scanned(&mut browser, id(&scan)).await;
    let found = albums(&mut browser, library_id).await;
    let mut confirmed = BTreeMap::new();
    for (folder, body) in [
        ("Example Ensemble/2004 - First Light", json!({})),
        (
            "Example Ensemble/Second Wind",
            json!({"release": {"from": "tags"}}),
        ),
        (
            "Example Ensemble",
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
        ),
        (
            "Example Ensemble/Quiet Hours",
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
        ),
        (
            "Various Artists/Night Drive",
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
        ),
        (
            "Kept As Is/Old Tape",
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
        ),
        (
            "Split Set (Disc 1)",
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
        ),
    ] {
        let done = status(
            browser
                .post(
                    &format!("/api/found-albums/{}/confirm", id(&found[folder])),
                    Some(body),
                )
                .await,
            StatusCode::CREATED,
        );
        if !done["check_job_id"].is_null() {
            ended(&mut browser, &done["check_job_id"]).await;
        }
        confirmed.insert(folder, done);
    }
    let holding = |folder: &str| confirmed[folder]["holding_id"].clone();
    // A job waiting for the Agent, which has gone.
    agent.stop().await;
    let verifying = status(
        browser
            .post(
                &format!("/api/holdings/{}/verify", holding("Kept As Is/Old Tape")),
                None,
            )
            .await,
        StatusCode::ACCEPTED,
    );

    let list = |query: &str| {
        let uri = format!("/api/media-libraries/{library_id}/holdings?{query}");
        let mut browser = server.browser();
        async move { status(browser.get(&uri).await, StatusCode::OK) }
    };
    let folders = |page: &Value| -> Vec<String> {
        page["holdings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["folder"].as_str().unwrap().to_owned())
            .collect()
    };
    let all = list("").await;
    assert_eq!(all["total"], 7, "{all}");
    // The library says how big its Holdings are, and when it was scanned.
    let library = status(
        browser
            .get(&format!("/api/media-libraries/{library_id}"))
            .await,
        StatusCode::OK,
    );
    let size: i64 = all["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["size"].as_i64().unwrap())
        .sum();
    assert!(size > 0);
    assert_eq!(library["holdings_size"], size, "{library}");
    assert_eq!(library["last_scan"]["id"], id(&scan), "{library}");
    assert_eq!(library["last_scan"]["state"], "succeeded");
    assert!(library["last_scan"]["files"].as_i64().unwrap() > 0);
    assert!(library["last_scan"]["finished_at"].is_string());
    let summary = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings/summary"
            ))
            .await,
        StatusCode::OK,
    );
    let total = |query: &str| {
        let uri = format!("/api/media-libraries/{library_id}/holdings?limit=1&{query}");
        let mut browser = server.browser();
        async move { status(browser.get(&uri).await, StatusCode::OK)["total"].clone() }
    };
    assert_eq!(summary["holdings"], 7, "{summary}");
    assert_eq!(summary["size"], size);
    for (field, query) in [
        ("tags_differ", "tags_differ=true"),
        ("paths_out_of_date", "paths_out_of_date=true"),
        ("suspect", "verdict=suspect"),
        ("unripped", "unripped=true"),
        ("not_verified", "not_verified=true"),
        ("holding_only", "holding_only=true"),
    ] {
        assert_eq!(summary[field], total(query).await, "{field}: {summary}");
    }
    let by_id = |page: &Value, holding_id: &Value| -> Value {
        page["holdings"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| &h["id"] == holding_id)
            .unwrap_or_else(|| panic!("no {holding_id} in {page}"))
            .clone()
    };
    let first = by_id(&all, &holding("Example Ensemble/2004 - First Light"));
    assert_eq!(first["title"]["original"], "First Light");
    assert_eq!(first["formats"], json!([{"format": "flac", "files": 2}]));
    assert_eq!(first["extra_files"], 3);
    assert_eq!(first["lossless"], true);
    assert_eq!(first["verdict"], "secure");
    assert_eq!(first["tags_differ"], true);
    assert_eq!(first["paths_out_of_date"], true);
    assert_eq!(first["holding_only"], false);
    assert_eq!(first["copy"]["copy_id"], id(&copy));
    assert_eq!(first["copy"]["kind"], "physical");
    assert_eq!(first["copy"]["collection_name"], "Shelf");
    let night = by_id(&all, &holding("Various Artists/Night Drive"));
    assert_eq!(night["formats"].as_array().unwrap().len(), 2);
    assert_eq!(night["lossless"], false, "Opus is lossy");
    assert_eq!(night["verdict"], Value::Null);
    let old = by_id(&all, &holding("Kept As Is/Old Tape"));
    assert_eq!(
        old["formats"],
        json!([{"format": "kept_as_is", "files": 2}])
    );
    assert_eq!(old["lossless"], true, "APE and WavPack");
    assert_eq!(old["pending_job_ids"], json!([verifying["job_id"]]));
    let split = by_id(&all, &holding("Split Set (Disc 1)"));
    assert_eq!(
        split["verdict"], "suspect",
        "its worst Medium's: the tampered one"
    );

    // Filters.
    assert_eq!(list("format=mp3").await["total"], 1);
    assert_eq!(list("format=kept_as_is").await["total"], 1);
    assert_eq!(list("kept_as_is=true").await["total"], 1);
    assert_eq!(list("format=opus&format=ogg_vorbis").await["total"], 2);
    assert_eq!(list("lossless=true").await["total"], 4);
    assert_eq!(list("lossless=false").await["total"], 3);
    assert_eq!(list("holding_only=true").await["total"], 5);
    let second = list(&format!("collection_id={}", id(&digital))).await;
    assert_eq!(folders(&second), ["Example Ensemble/Second Wind"]);
    assert_eq!(second["holdings"][0]["copy"]["kind"], "digital");
    assert_eq!(list("verdict=secure").await["total"], 1);
    assert_eq!(list("verdict=suspect").await["total"], 2);
    assert_eq!(list("verdict=secure&verdict=suspect").await["total"], 3);
    assert_eq!(list("unripped=true").await["total"], 4);
    // Every Holding was tagged elsewhere, but files kept as they are never
    // count: Old Tape's don't differ.
    assert_eq!(list("tags_differ=true").await["total"], 6);
    assert_eq!(
        folders(&list("tags_differ=false").await),
        ["Kept As Is/Old Tape"]
    );
    assert_eq!(list("paths_out_of_date=false").await["total"], 0);
    assert_eq!(list("q=quiet").await["total"], 1);
    status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings?format=wma"
            ))
            .await,
        StatusCode::BAD_REQUEST,
    );
    status(
        browser.get("/api/media-libraries/999999/holdings").await,
        StatusCode::NOT_FOUND,
    );

    // Sorting and paging.
    let by_size = list("sort=size&order=desc").await;
    let sizes: Vec<i64> = by_size["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["size"].as_i64().unwrap())
        .collect();
    assert!(sizes.windows(2).all(|w| w[0] >= w[1]), "{sizes:?}");
    let by_folder = folders(&all);
    let mut sorted = by_folder.clone();
    sorted.sort_by_key(|f| f.to_lowercase());
    assert_eq!(by_folder, sorted);
    let page = list("limit=2&offset=2").await;
    assert_eq!(folders(&page), by_folder[2..4]);
    assert_eq!(page["total"], 7);
    let years = list("sort=year&order=desc").await;
    assert_eq!(
        years["holdings"][0]["date"], "2006-05-01",
        "Second Wind first"
    );
    assert_eq!(
        years["holdings"][6]["date"],
        Value::Null,
        "unknown dates last"
    );

    for order in ["asc", "desc"] {
        let page = list(&format!("sort=verdict&order={order}")).await;
        let mut verdicts = vec![Some(1), Some(1), Some(2)];
        if order == "desc" {
            verdicts.reverse();
        }
        verdicts.resize(7, None);
        assert_eq!(holdings_in_order(&page, "verdict", order), verdicts);
        // Old Tape alone has a job, and no tags that differ.
        let page = list(&format!("sort=file_state&order={order}")).await;
        let states = holdings_in_order(&page, "file_state", order);
        let old_tape = folders(&page)
            .iter()
            .position(|folder| folder == "Kept As Is/Old Tape");
        assert_eq!(old_tape, Some(if order == "asc" { 0 } else { 6 }));
        assert!(states.contains(&Some(0b0011)), "{states:?}");
    }

    // All that match.
    let ids = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings/ids?lossless=true"
            ))
            .await,
        StatusCode::OK,
    );
    assert_eq!(ids["total"], 4);
    let listed: Vec<Value> = list("lossless=true").await["holdings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["id"].clone())
        .collect();
    assert_eq!(ids["ids"].as_array().unwrap(), &listed);
}

/// Both of a library's lists ignore accents and case in `q`, as every other
/// list does (#1220), whichever of the fields they look in has them.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_librarys_filters_ignore_accents(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, _) = host(&server, "nas").await;
    let library_id: i64 = sqlx::query_scalar(
        "INSERT INTO media_libraries
             (name, agent_id, root_path, folder_pattern, medium_pattern, track_pattern)
         VALUES ('Lossless', $1, '/music', '{album_artist}/{album}', 'CD{disc}', '{track:02} - {title}')
         RETURNING id",
    )
    .bind(agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    // Each Holding has "Björk" in one field only, or in none.
    for (folder, title, variant, artist) in [
        ("by-artist", "One", None, "Björk"),
        ("by-title", "Björk Live", None, "Someone"),
        ("by-variant", "ビョーク", Some("Björk"), "Someone"),
        ("Björk/by-folder", "Two", None, "Someone"),
        // As macOS writes it: an o and a combining diaeresis.
        ("Bjo\u{308}rk/decomposed", "Three", None, "Someone"),
        ("100%_plain", "Bjurk", None, "Someone"),
    ] {
        let artist = status(
            browser
                .post("/api/artists", Some(json!({"name": {"original": artist}})))
                .await,
            StatusCode::CREATED,
        );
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
            "INSERT INTO holdings (release_id, media_library_id, number, folder)
             VALUES ($1, $2, 1, $3)",
        )
        .bind(id(&release))
        .bind(library_id)
        .bind(folder)
        .execute(&pool)
        .await
        .unwrap();
    }
    for (folder, title, artist) in [
        ("by-artist", Some("One"), Some("Björk")),
        ("by-title", Some("Björk Live"), None),
        ("Björk/by-folder", None, None),
        ("Bjo\u{308}rk/decomposed", None, None),
        ("100%_plain", Some("Bjurk"), Some("Someone")),
    ] {
        sqlx::query(
            "INSERT INTO found_albums (media_library_id, folder, title, album_artist)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(library_id)
        .bind(folder)
        .bind(title)
        .bind(artist)
        .execute(&pool)
        .await
        .unwrap();
    }

    for (q, holdings, albums) in [
        ("bjork", 5, 4),
        ("BJORK", 5, 4),
        ("Bj%C3%B6rk", 5, 4),
        ("bjo%CC%88rk", 5, 4),
        ("%20bjork%20", 5, 4),
        ("bjork%20live", 1, 1),
        ("bjurk", 1, 1),
        // Not wildcards.
        ("0%25_p", 1, 1),
        ("b%25k", 0, 0),
        ("bj_rk", 0, 0),
        ("", 6, 5),
    ] {
        for (list, total) in [("holdings", holdings), ("found-albums", albums)] {
            let uri = format!("/api/media-libraries/{library_id}/{list}?q={q}");
            let page = status(browser.get(&uri).await, StatusCode::OK);
            assert_eq!(page["total"], total, "{uri}: {page}");
        }
        // "All that match" is the same Holdings.
        let uri = format!("/api/media-libraries/{library_id}/holdings/ids?q={q}");
        let ids = status(browser.get(&uri).await, StatusCode::OK);
        assert_eq!(ids["total"], holdings, "{uri}: {ids}");
    }
    let uri = format!("/api/media-libraries/{library_id}/found-albums?q=bjork");
    let page = status(browser.get(&uri).await, StatusCode::OK);
    assert!(
        page["found_albums"]
            .as_array()
            .unwrap()
            .iter()
            .all(|album| album["folder"] != "100%_plain"),
        "{page}"
    );
}

/// A source that doesn't answer while an album is matched is said on the
/// album (`lookup_failed`, #79), and matching it again clears it (the tests'
/// MusicBrainz is nowhere). Choosing for several albums keeps what each has
/// chosen of what it leaves out.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn found_albums_say_a_source_didnt_answer_and_keep_their_own_choices(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("lookup-failed");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    library::build(&root, &Ids::default());
    let (agent_id, token) = host(&server, "nas").await;
    let _agent =
        RealAgent::with_lookups(&server, agent_id, &token, &root, scratch.0.join("spool")).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Lossless", "agent_id": agent_id,
                            "root_path": root.to_str().unwrap()})),
            )
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&library);
    let scan = status(
        browser
            .post(&format!("/api/media-libraries/{library_id}/scans"), None)
            .await,
        StatusCode::CREATED,
    );
    scanned(&mut browser, id(&scan)).await;
    let quiet = |found: &BTreeMap<String, Value>| found["Example Ensemble/Quiet Hours"].clone();
    let mut tries = 0;
    let album = loop {
        tries += 1;
        assert!(tries < 300, "Quiet Hours is never matched");
        let album = quiet(&albums(&mut browser, library_id).await);
        if album["matched"] == true {
            break album;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert!(album["lookup_failed"].is_string(), "{album}");
    // Matched with look-up off it asks nobody, so nothing failed.
    let album_id = id(&album);
    sqlx::query!(
        "UPDATE scans SET look_up = false WHERE media_library_id = $1",
        library_id
    )
    .execute(&pool)
    .await
    .unwrap();
    status(
        browser
            .post(&format!("/api/found-albums/{album_id}/match"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let mut tries = 0;
    let album = loop {
        tries += 1;
        assert!(tries < 300, "Quiet Hours is never matched again");
        let album = quiet(&albums(&mut browser, library_id).await);
        if album["matched"] == true {
            break album;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    };
    assert_eq!(album["lookup_failed"], Value::Null, "{album}");

    // One album made from its tags; then both set to Holdings only together.
    let found = albums(&mut browser, library_id).await;
    let other = id(&found["Example Ensemble/Second Wind"]);
    status(
        browser
            .put(
                &format!("/api/found-albums/{album_id}/choice"),
                json!({"release": {"from": "tags"}}),
            )
            .await,
        StatusCode::OK,
    );
    let chosen = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/choose"),
                Some(json!({"ids": [album_id, other], "copy": {"kind": "holding_only"}})),
            )
            .await,
        StatusCode::OK,
    );
    let by_id = |id: i64| {
        chosen
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        by_id(album_id)["release_choice"],
        json!({"from": "tags"}),
        "kept"
    );
    assert_eq!(
        by_id(album_id)["copy_choice"],
        json!({"kind": "holding_only"})
    );
    assert_eq!(by_id(other)["release_choice"], Value::Null);
    assert_eq!(by_id(other)["copy_choice"], json!({"kind": "holding_only"}));
    // `null` goes back to the suggestion, and the Copy stays.
    let chosen = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/choose"),
                Some(json!({"ids": [album_id], "release": null})),
            )
            .await,
        StatusCode::OK,
    );
    assert_eq!(chosen[0]["release_choice"], Value::Null, "{chosen}");
    assert_eq!(chosen[0]["copy_choice"], json!({"kind": "holding_only"}));
}

/// Matching again some or all of a library's Found albums in one request
/// (#1093) finds a Release added since they were matched: only for those
/// waiting for review, each keeping what an Administrator chose for it, and
/// only when an Administrator asks.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_albums_that_wait_are_matched_again_together(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("match-again");
    let root = scratch.0.join("music");
    library::many(&root.join("one"), 5, 2);
    std::fs::create_dir_all(root.join("two")).unwrap();
    let (agent_id, token) = host(&server, "nas").await;
    let agent =
        RealAgent::with_lookups(&server, agent_id, &token, &root, scratch.0.join("spool")).await;
    let mut libraries = Vec::new();
    for name in ["one", "two"] {
        let library = status(
            browser
                .post(
                    "/api/media-libraries",
                    Some(json!({"name": name, "agent_id": agent_id,
                                "root_path": root.join(name).to_str().unwrap()})),
                )
                .await,
            StatusCode::CREATED,
        );
        libraries.push(id(&library));
    }
    let (library_id, other_library) = (libraries[0], libraries[1]);
    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/scans"),
                Some(json!({"look_up": false})),
            )
            .await,
        StatusCode::CREATED,
    );
    let scan_id = id(&scan);
    scanned(&mut browser, scan_id).await;
    let before = albums(&mut browser, library_id).await;
    assert_eq!(before.len(), 5);
    assert!(
        before
            .values()
            .all(|album| album["matched"] == true && album["suggestions"] == json!([])),
        "{before:?}"
    );
    let folder = library::many_folder;
    let album = |n: usize| id(&before[&folder(n)]);

    // The first is waiting with choices made for it, the next two without;
    // the fourth is confirmed and the last ignored.
    status(
        browser
            .put(
                &format!("/api/found-albums/{}/choice", album(0)),
                json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}}),
            )
            .await,
        StatusCode::OK,
    );
    let confirmed = status(
        browser
            .post(
                &format!("/api/found-albums/{}/confirm", album(3)),
                Some(json!({"release": {"from": "tags"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    ended(&mut browser, &confirmed["check_job_id"]).await;
    status(
        browser
            .post(&format!("/api/found-albums/{}/ignore", album(4)), None)
            .await,
        StatusCode::OK,
    );
    // Each album's Release is here now, so matching again finds it.
    let mut releases = Vec::new();
    for n in 0..5 {
        let artist = status(
            browser
                .post(
                    "/api/artists",
                    Some(json!({"name": {"original": format!("Artist {:04}", n / 4)}})),
                )
                .await,
            StatusCode::CREATED,
        );
        let release = status(
            browser
                .post(
                    "/api/releases",
                    Some(json!({
                        "title": {"original": format!("Album {n:05}")},
                        "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                        "media": [{"position": 1, "tracks": [
                            {"position": 1, "title": {"original": "Track 1"}},
                            {"position": 2, "title": {"original": "Track 2"}},
                        ]}],
                    })),
                )
                .await,
            StatusCode::CREATED,
        );
        releases.push(id(&release));
    }
    let before = albums(&mut browser, library_id).await;
    let again = format!("/api/media-libraries/{library_id}/found-albums/match");
    let suggested = |found: &BTreeMap<String, Value>, n: usize| {
        found[&folder(n)]["suggestions"][0]["release_id"].clone()
    };

    // Refused, with nothing changed: a User who isn't an Administrator, a
    // library that isn't there, an album that isn't or is another library's,
    // and a body that isn't understood (which mustn't mean all of them).
    let mut alex = server.browser();
    let alex_is = status(
        alex.post(
            "/api/auth/dev-login",
            Some(json!({"subject": "alex", "is_admin": false})),
        )
        .await,
        StatusCode::OK,
    );
    assert_eq!(alex_is["is_admin"], false);
    status(alex.post(&again, None).await, StatusCode::FORBIDDEN);
    for (url, body, refusal) in [
        (
            "/api/media-libraries/999999/found-albums/match".to_owned(),
            None,
            StatusCode::NOT_FOUND,
        ),
        (
            again.clone(),
            Some(json!({"ids": [album(1), 999_999]})),
            StatusCode::NOT_FOUND,
        ),
        (
            format!("/api/media-libraries/{other_library}/found-albums/match"),
            Some(json!({"ids": [album(1)]})),
            StatusCode::NOT_FOUND,
        ),
        (
            again.clone(),
            Some(json!({"id": [album(1)]})),
            StatusCode::BAD_REQUEST,
        ),
    ] {
        status(browser.post(&url, body).await, refusal);
    }
    // No ids is none of them, and the other library has none.
    for (url, body) in [
        (again.clone(), Some(json!({"ids": []}))),
        (
            format!("/api/media-libraries/{other_library}/found-albums/match"),
            None,
        ),
    ] {
        let none = status(browser.post(&url, body).await, StatusCode::ACCEPTED);
        assert_eq!(none, json!({"count": 0}));
    }
    assert_eq!(albums(&mut browser, library_id).await, before);

    // Some: the one that waits, named twice, and not those that don't wait.
    let some = status(
        browser
            .post(
                &again,
                Some(json!({"ids": [album(1), album(1), album(3), album(4)]})),
            )
            .await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(some, json!({"count": 1}));
    scanned(&mut browser, scan_id).await;
    let found = albums(&mut browser, library_id).await;
    assert_eq!(suggested(&found, 1), releases[1], "{found:?}");
    for n in [0, 2, 3, 4] {
        assert_eq!(found[&folder(n)], before[&folder(n)], "left alone");
    }

    // All of them: each that waits, saying so as it is matched.
    let mut events = server.events().await;
    let all = status(browser.post(&again, None).await, StatusCode::ACCEPTED);
    assert_eq!(all, json!({"count": 3}));
    let event = event_of(&mut events, "found_album_changed").await;
    assert_eq!(event["media_library_id"], library_id, "{event}");
    scanned(&mut browser, scan_id).await;
    let found = albums(&mut browser, library_id).await;
    for n in 0..3 {
        assert_eq!(found[&folder(n)]["matched"], true);
        assert_eq!(suggested(&found, n), releases[n], "{found:?}");
    }
    let first = &found[&folder(0)];
    assert_eq!(first["release_choice"], json!({"from": "tags"}), "kept");
    assert_eq!(first["copy_choice"], json!({"kind": "holding_only"}));
    assert_eq!(first["proposal"]["release"], json!({"from": "tags"}));
    for n in [3, 4] {
        assert_eq!(found[&folder(n)], before[&folder(n)], "left alone");
    }
    // `null` is all of them too.
    let all = status(
        browser.post(&again, Some(json!({"ids": null}))).await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(all, json!({"count": 3}));
    scanned(&mut browser, scan_id).await;
    agent.stop().await;
}

/// Confirming goes by indexes rather than reading every Holding and file of
/// the library (#537), and makes what it made before: Holdings (their
/// folders, own or the patterns', numbered side by side), their files and
/// Tracks, Copies (a physical one's files, new Digital ones, none), Imported
/// Rips, both flags, and the Scan's changes, confirmed one at a time, by
/// ids and as strong matches. A folder another Holding's is inside is
/// refused either way, and the disk is unchanged.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn confirming_one_at_a_time_and_in_bulk_makes_what_it_did(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("at-scale");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    // `Artist 0000/Album 00000` to `Artist 0001/Album 00005`, from tags one
    // at a time.
    library::many(&root, 6, 2);
    // Strong matches: Releases here by their MusicBrainz IDs.
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Strong Artist"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let mut strong = Vec::new();
    for n in 1..=4 {
        let mbid = format!("6f1c2e3d-4b5a-4c6d-8e7f-00000000010{n}");
        let release = status(
            browser
                .post(
                    "/api/releases",
                    Some(json!({
                        "title": {"original": format!("Strong {n}")},
                        "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                        "date": "1999",
                        "musicbrainz_id": mbid,
                        "media": [{"position": 1, "tracks": [
                            {"position": 1, "title": {"original": "Track 1"}},
                            {"position": 2, "title": {"original": "Track 2"}},
                        ]}],
                    })),
                )
                .await,
            StatusCode::CREATED,
        );
        library::album_with(
            &root,
            // Where the patterns put it: its paths are up to date.
            &format!("Strong Artist/1999 - Strong {n}"),
            (&format!("Strong {n}"), "Strong Artist", "1999"),
            &[("MUSICBRAINZ_ALBUMID", &mbid)],
            2,
            100 + n,
        );
        strong.push(id(&release));
    }
    // Loose tracks beside an album, twice with the same tags: the
    // patterns' folder, then the same with a number.
    for (n, folder) in ["Mixed", "Mixed 2"].iter().enumerate() {
        library::album(&root, folder, ("Twin", "Twin Artist", "2001"), 2, 200 + n);
        library::album(
            &root,
            &format!("{folder}/Inner {n}"),
            (&format!("Inner {n}"), "Inner Artist", "2002"),
            2,
            210 + n,
        );
    }
    // An album with its own folder, around the Twins' Holdings once they
    // are confirmed.
    library::album(
        &root,
        "Twin Artist",
        ("Around", "Twin Artist", "2003"),
        2,
        300,
    );
    let before = tree(&root);

    let shelf = status(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
        StatusCode::CREATED,
    );
    let copy = status(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&shelf), "release_id": strong[0]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let digital = status(
        browser
            .post("/api/collections", Some(json!({"name": "Digital"})))
            .await,
        StatusCode::CREATED,
    );
    let (agent_id, token) = host(&server, "nas").await;
    let agent =
        RealAgent::with_lookups(&server, agent_id, &token, &root, scratch.0.join("spool")).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id,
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
                Some(json!({"look_up": false, "collection_id": id(&digital)})),
            )
            .await,
        StatusCode::CREATED,
    );
    let scan_id = id(&scan);
    let scan = scanned(&mut browser, scan_id).await;
    assert_eq!(scan["state"], "succeeded", "{scan}");
    let found = albums(&mut browser, library_id).await;
    let folders: Vec<&str> = found.keys().map(String::as_str).collect();
    assert_eq!(
        folders,
        [
            "Artist 0000/Album 00000",
            "Artist 0000/Album 00001",
            "Artist 0000/Album 00002",
            "Artist 0000/Album 00003",
            "Artist 0001/Album 00004",
            "Artist 0001/Album 00005",
            "Mixed",
            "Mixed 2",
            "Mixed 2/Inner 1",
            "Mixed/Inner 0",
            "Strong Artist/1999 - Strong 1",
            "Strong Artist/1999 - Strong 2",
            "Strong Artist/1999 - Strong 3",
            "Strong Artist/1999 - Strong 4",
            "Twin Artist",
        ]
    );
    let album = |folder: &str| id(&found[folder]);
    let mut checks = Vec::new();

    // One at a time.
    for n in 0..6 {
        let folder = library::many_folder(n);
        let body = if n == 5 {
            json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})
        } else {
            json!({"release": {"from": "tags"}})
        };
        let done = status(
            browser
                .post(
                    &format!("/api/found-albums/{}/confirm", album(&folder)),
                    Some(body),
                )
                .await,
            StatusCode::CREATED,
        );
        checks.push(done["check_job_id"].clone());
    }
    for (folder, copy) in [
        ("Mixed", json!({"kind": "holding_only"})),
        (
            "Mixed 2",
            json!({"kind": "new_digital_copy", "collection_id": id(&digital)}),
        ),
    ] {
        let done = status(
            browser
                .post(
                    &format!("/api/found-albums/{}/confirm", album(folder)),
                    Some(json!({"release": {"from": "tags"}, "copy": copy})),
                )
                .await,
            StatusCode::CREATED,
        );
        checks.push(done["check_job_id"].clone());
    }
    let refused = status(
        browser
            .post(
                &format!("/api/found-albums/{}/confirm", album("Twin Artist")),
                Some(json!({"release": {"from": "tags"}})),
            )
            .await,
        StatusCode::CONFLICT,
    );
    assert!(
        refused
            .to_string()
            .contains("Twin Artist/2001 - Twin, is inside or around Twin Artist"),
        "{refused}"
    );

    // By ids, and the strong matches.
    let ids = [
        album("Mixed/Inner 0"),
        album("Mixed 2/Inner 1"),
        album("Twin Artist"),
    ];
    status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/choose"),
                Some(json!({"ids": ids, "release": {"from": "tags"}})),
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
    assert_eq!(
        confirmed["confirmed"].as_array().unwrap().len(),
        2,
        "{confirmed}"
    );
    assert_eq!(
        confirmed["skipped"].as_array().unwrap().len(),
        1,
        "{confirmed}"
    );
    assert_eq!(
        confirmed["skipped"][0]["found_album_id"],
        album("Twin Artist")
    );
    let since = support::newest_change_set(&mut browser).await;
    let confirmed_strong = status(
        browser
            .post(
                &format!("/api/media-libraries/{library_id}/found-albums/confirm"),
                Some(json!({"strong": true})),
            )
            .await,
        StatusCode::OK,
    );
    // Confirming them all is one Change set, a system run (#540).
    let sets = support::change_sets_since(&mut browser, since).await;
    assert_eq!(sets.len(), 1, "{sets:?}");
    assert_eq!(sets[0]["run"], "confirm");
    let made: Vec<i64> = confirmed_strong["confirmed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|done| done["release_id"].as_i64().unwrap())
        .collect();
    assert_eq!(made, strong, "{confirmed_strong}");
    assert_eq!(confirmed_strong["confirmed"][0]["copy_id"], id(&copy));
    assert_eq!(confirmed_strong["skipped"], json!([]));
    for done in confirmed["confirmed"]
        .as_array()
        .unwrap()
        .iter()
        .chain(confirmed_strong["confirmed"].as_array().unwrap())
    {
        checks.push(done["check_job_id"].clone());
    }
    for job in &checks {
        assert!(!job.is_null(), "{checks:?}");
        let job = ended(&mut browser, job).await;
        assert_eq!(job["state"], "succeeded", "{job}");
    }

    // What each Holding is.
    let list = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings?limit=500"
            ))
            .await,
        StatusCode::OK,
    );
    let mut holdings = Vec::new();
    for item in list["holdings"].as_array().unwrap() {
        let holding = status(
            browser.get(&format!("/api/holdings/{}", item["id"])).await,
            StatusCode::OK,
        );
        assert_eq!(
            item["tags_differ"], holding["tags_differ"],
            "{item} {holding}"
        );
        assert_eq!(
            item["paths_out_of_date"], holding["paths_out_of_date"],
            "{item}"
        );
        let files = holding["files"].as_array().unwrap();
        let tracks = files.iter().filter(|file| file["kind"] == "track");
        assert!(
            tracks.clone().all(|file| file["track_id"].is_number()),
            "{holding}"
        );
        let checks = holding["rip_checks"].as_array().unwrap();
        assert_eq!(checks.len(), 1, "{holding}");
        let copy = match &item["copy"] {
            Value::Null => "none".to_owned(),
            copy => format!(
                "{} in {}",
                copy["kind"].as_str().unwrap(),
                copy["collection_name"]
            ),
        };
        holdings.push(format!(
            "{} #{} {}: {} tracks, {}; tags differ {}, paths out of date {}; {}",
            item["folder"].as_str().unwrap(),
            item["number"],
            item["title"]["original"].as_str().unwrap(),
            tracks.count(),
            copy,
            item["tags_differ"],
            item["paths_out_of_date"],
            checks[0]["note"].as_str().unwrap_or("a Rip"),
        ));
    }
    let not_verified = "not verified: track 1 isn't whole CD sectors (2205 samples), so its TOC \
                        can't be worked out from the tracks' lengths";
    let expected: Vec<String> = [
        (
            "Artist 0000/Album 00000 #1 Album 00000",
            "digital in \"Digital\"",
            true,
        ),
        (
            "Artist 0000/Album 00001 #1 Album 00001",
            "digital in \"Digital\"",
            true,
        ),
        (
            "Artist 0000/Album 00002 #1 Album 00002",
            "digital in \"Digital\"",
            true,
        ),
        (
            "Artist 0000/Album 00003 #1 Album 00003",
            "digital in \"Digital\"",
            true,
        ),
        (
            "Artist 0001/Album 00004 #1 Album 00004",
            "digital in \"Digital\"",
            true,
        ),
        ("Artist 0001/Album 00005 #1 Album 00005", "none", true),
        ("Mixed 2/Inner 1 #1 Inner 1", "digital in \"Digital\"", true),
        ("Mixed/Inner 0 #1 Inner 0", "digital in \"Digital\"", true),
        (
            "Strong Artist/1999 - Strong 1 #1 Strong 1",
            "physical in \"Shelf\"",
            false,
        ),
        (
            "Strong Artist/1999 - Strong 2 #1 Strong 2",
            "digital in \"Digital\"",
            false,
        ),
        (
            "Strong Artist/1999 - Strong 3 #1 Strong 3",
            "digital in \"Digital\"",
            false,
        ),
        (
            "Strong Artist/1999 - Strong 4 #1 Strong 4",
            "digital in \"Digital\"",
            false,
        ),
        ("Twin Artist/2001 - Twin #1 Twin", "none", true),
        (
            "Twin Artist/2001 - Twin [2] #2 Twin",
            "digital in \"Digital\"",
            true,
        ),
    ]
    .iter()
    .map(|(holding, copy, out_of_date)| {
        format!(
            "{holding}: 2 tracks, {copy}; tags differ true, paths out of date {out_of_date}; \
             {not_verified}"
        )
    })
    .collect();
    assert_eq!(holdings, expected, "{holdings:#?}");
    let mut summary = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings/summary"
            ))
            .await,
        StatusCode::OK,
    );
    assert!(summary["size"].as_i64().unwrap() > 0, "{summary}");
    summary.as_object_mut().unwrap().remove("size");
    assert_eq!(
        summary,
        json!({"holdings": 14, "tags_differ": 14, "paths_out_of_date": 10, "suspect": 0,
               "unripped": 14, "not_verified": 14, "holding_only": 2,
               "unwritable": 0}),
        "{summary}"
    );

    // The Copies: the physical one's files, and new Digital ones.
    let copies = status(
        browser
            .get(&format!(
                "/api/copies?collection_id={}&limit=100",
                id(&digital)
            ))
            .await,
        StatusCode::OK,
    );
    let mut titles: Vec<&str> = copies["copies"]
        .as_array()
        .unwrap()
        .iter()
        .inspect(|copy| assert_eq!(copy["kind"], "digital", "{copy}"))
        .map(|copy| copy["release"]["title"]["original"].as_str().unwrap())
        .collect();
    titles.sort();
    assert_eq!(
        titles,
        [
            "Album 00000",
            "Album 00001",
            "Album 00002",
            "Album 00003",
            "Album 00004",
            "Inner 0",
            "Inner 1",
            "Strong 2",
            "Strong 3",
            "Strong 4",
            "Twin",
        ]
    );
    let on_shelf = status(
        browser
            .get(&format!("/api/copies?collection_id={}", id(&shelf)))
            .await,
        StatusCode::OK,
    );
    assert_eq!(on_shelf["total"], 1, "{on_shelf}");

    // The Scan's changes: each album found, and nothing else.
    let changes = status(
        browser
            .get(&format!("/api/scans/{scan_id}/changes?limit=500"))
            .await,
        StatusCode::OK,
    );
    let changes = changes.as_array().unwrap();
    assert_eq!(changes.len(), found.len(), "{changes:?}");
    assert!(
        changes.iter().all(|change| change["kind"] == "found"),
        "{changes:?}"
    );
    let left = albums(&mut browser, library_id).await;
    assert!(
        left.iter()
            .all(|(folder, album)| (album["state"] == "pending") == (folder == "Twin Artist")),
        "{left:?}"
    );

    assert_eq!(tree(&root), before);
    agent.stop().await;
}

/// A Scan whose reconcile panics (#565) fails, with nothing it found
/// applied, and its Agent stays connected: the panic doesn't take the
/// connection down, nor come back each time the job could end.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_scan_whose_reconcile_panics_fails_and_changes_nothing(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, token) = host(&server, "panicky").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Panicky", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
        StatusCode::CREATED,
    );
    let scan = status(
        browser
            .post(
                &format!("/api/media-libraries/{}/scans", id(&library)),
                None,
            )
            .await,
        StatusCode::CREATED,
    );
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command { .. }
    ));
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(job) = agent.receive().await else {
        panic!("expected the Scan's job");
    };
    discurator_server::faults::panic_when_ending(&pool, job.job_id.0, 1).await;
    agent
        .send(&AgentMessage::ScanFiles(ScanBatch {
            job_id: job.job_id,
            operation: 0,
            files: vec![ScannedFile {
                path: "Someone/Album/01.flac".to_owned(),
                hashes: FileHashes {
                    size: 10,
                    sha256: Sha256::from_hex(&"cd".repeat(32)).unwrap(),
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
        }))
        .await;
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: job.job_id,
            operation: 0,
            outcome: OperationOutcome::scanned(ScanSummary {
                files: 1,
                bytes: 10,
                listing: None,
            }),
        }))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: job.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    agent.send(&AgentMessage::TakeJob).await;
    assert_eq!(agent.receive().await, ServerMessage::NoJob);

    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["state"], "failed");
    let error = format!(
        "the server failed to reconcile what it found (it panicked: a fault made on purpose in \
         ending Job {}): scan again",
        job.job_id
    );
    assert_eq!(scan["error"], error);
    assert_eq!(scan["summary"], Value::Null);
    let ended = ended(&mut browser, &scan["job_id"]).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(ended["error"], error);
    assert!(albums(&mut browser, id(&library)).await.is_empty());
    assert!(server.agent_record(agent_id).await["online"] == true);
}

/// The next event of the type `kind` on `events`, skipping others.
async fn event_of(events: &mut support::EventStream, kind: &str) -> Value {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (name, data) = events.next_event().await;
            if name == kind || data["type"] == kind {
                return data;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {kind} event"))
}

/// The library `library_id`'s scheduled verifies' bulk jobs, oldest first.
async fn scheduled_verifies(pool: &PgPool, library_id: i64) -> Vec<(i64, String)> {
    sqlx::query_as::<_, (i64, chrono::DateTime<chrono::Utc>)>(
        "SELECT id, scheduled_for FROM bulk_jobs
         WHERE media_library_id = $1 AND scheduled_for IS NOT NULL ORDER BY id",
    )
    .bind(library_id)
    .fetch_all(pool)
    .await
    .unwrap()
    .into_iter()
    .map(|(id, at)| (id, at.to_rfc3339()))
    .collect()
}

/// Wait for the library's scheduled verify to have ended; the library.
async fn verified(browser: &mut Browser, library_id: i64, bulk_job_id: i64) -> Value {
    for _ in 0..3000 {
        let library = status(
            browser
                .get(&format!("/api/media-libraries/{library_id}"))
                .await,
            StatusCode::OK,
        );
        let verify = &library["scheduled_verify"];
        if verify["bulk_job_id"] == bulk_job_id && verify["ended"] == true {
            return library;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the scheduled verify {bulk_job_id} never ended");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_library_scans_daily_and_verifies_weekly_on_its_schedule(pool: PgPool) {
    use chrono::{DateTime, Datelike, Duration as Span, Timelike, Utc};
    use discurator_server::media_libraries::schedule;

    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let mut events = server.events().await;
    let scratch = Scratch::new("schedules");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    library::many(&root, 3, 2);
    let (agent_id, token) = host(&server, "nas").await;
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    let digital = status(
        browser
            .post("/api/collections", Some(json!({"name": "Digital music"})))
            .await,
        StatusCode::CREATED,
    );
    let mut library = json!({
        "name": "Lossless",
        "agent_id": agent_id,
        "root_path": root.to_str().unwrap(),
        "scan_schedule": {"every": "weekly", "hour": 3},
    });
    // Checked: a weekly schedule needs its day, an hour is 0 to 23, and the
    // Collection must exist.
    status(
        browser
            .post("/api/media-libraries", Some(library.clone()))
            .await,
        StatusCode::BAD_REQUEST,
    );
    library["scan_schedule"] = json!({"every": "daily", "hour": 24});
    status(
        browser
            .post("/api/media-libraries", Some(library.clone()))
            .await,
        StatusCode::BAD_REQUEST,
    );
    library["scan_schedule"] = json!({"every": "daily", "collection_id": 999_999});
    status(
        browser
            .post("/api/media-libraries", Some(library.clone()))
            .await,
        StatusCode::BAD_REQUEST,
    );
    library["scan_schedule"] = json!({"every": "daily", "collection_id": id(&digital)});
    library["verify_schedule"] = json!({"every": "weekly", "weekday": "sunday"});
    let made = status(
        browser
            .post("/api/media-libraries", Some(library.clone()))
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&made);
    let me = status(browser.get("/api/me").await, StatusCode::OK);
    let scan_schedule = &made["scan_schedule"];
    assert_eq!(scan_schedule["every"], "daily");
    assert_eq!(scan_schedule["hour"], 3, "03:00 by default");
    assert_eq!(scan_schedule["collection_id"], id(&digital));
    assert_eq!(scan_schedule["set_by"], me["id"]);
    assert!(scan_schedule["next_at"].is_string(), "{scan_schedule}");
    assert_eq!(made["verify_schedule"]["weekday"], "sunday");
    assert_eq!(made["scheduled_scan"], Value::Null);
    let set_at: DateTime<Utc> = scan_schedule["set_at"].as_str().unwrap().parse().unwrap();

    // A PUT that leaves the schedules out keeps them; the history has them.
    let mut edit = library.clone();
    edit["name"] = json!("Lossless FLAC");
    edit.as_object_mut().unwrap().remove("scan_schedule");
    edit.as_object_mut().unwrap().remove("verify_schedule");
    let edited = status(
        browser
            .put(&format!("/api/media-libraries/{library_id}"), edit)
            .await,
        StatusCode::OK,
    );
    assert_eq!(edited["scan_schedule"], made["scan_schedule"]);
    let history = status(
        browser
            .get(&format!("/api/history/media_library/{library_id}"))
            .await,
        StatusCode::OK,
    );
    assert!(history.to_string().contains("scan_schedule"), "{history}");

    // UTC is the server's time zone here. The first 03:00 after it was set,
    // and the first Sunday's.
    let zone = Utc;
    let mut day = set_at.date_naive();
    let first = loop {
        let at = day.and_hms_opt(3, 0, 0).unwrap().and_utc();
        if at >= set_at {
            break at;
        }
        day = day.succ_opt().unwrap();
    };
    let mut sunday = first;
    while sunday.weekday() != chrono::Weekday::Sun {
        sunday += Span::days(1);
    }
    assert_eq!(first.hour(), 3);

    // Not before its hour; at it, a Scan as its setter, into its Collection.
    let state = &server.state;
    let started = schedule::run_due(state, &zone, first - Span::minutes(1))
        .await
        .unwrap();
    assert_eq!(started, schedule::Started::default());
    let started = schedule::run_due(state, &zone, first + Span::seconds(5))
        .await
        .unwrap();
    assert_eq!(started.scans.len(), 1, "{started:?}");
    assert!(started.verifies.is_empty() || first == sunday);
    let scan_id = started.scans[0];
    // Once for that time, however often it looks, and after a restart.
    assert_eq!(
        schedule::run_due(state, &zone, first + Span::seconds(30))
            .await
            .unwrap()
            .scans,
        Vec::<i64>::new()
    );
    let scan = scanned(&mut browser, scan_id).await;
    assert_eq!(scan["state"], "succeeded", "{scan}");
    assert_eq!(scan["collection_id"], id(&digital));
    assert_eq!(scan["started_by"], me["id"]);
    assert_eq!(scan["summary"]["found_albums"], 3);
    let job = status(
        browser.get(&format!("/api/jobs/{}", scan["job_id"])).await,
        StatusCode::OK,
    );
    assert_eq!(job["scheduled"], true);
    assert_eq!(job["created_by"], me["id"]);
    // Administrators are told what it found, and the library says so.
    let found = event_of(&mut events, "scheduled_scan_found_albums").await;
    assert_eq!(found["scan_id"], scan_id);
    assert_eq!(found["found_albums"], 3);
    let now = status(
        browser
            .get(&format!("/api/media-libraries/{library_id}"))
            .await,
        StatusCode::OK,
    );
    assert_eq!(now["scheduled_scan"]["scan_id"], scan_id);
    assert_eq!(now["scheduled_scan"]["found_albums"], 3);
    assert_eq!(now["scheduled_scan"]["waiting"], 3);
    assert_eq!(
        schedule::run_due(state, &zone, first + Span::hours(1))
            .await
            .unwrap(),
        schedule::Started::default()
    );

    // The albums become Holdings, for the verify.
    let ids: Vec<i64> = albums(&mut browser, library_id)
        .await
        .values()
        .map(id)
        .collect();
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
    assert_eq!(
        confirmed["confirmed"].as_array().unwrap().len(),
        3,
        "{confirmed}"
    );
    // Wait for the confirmed albums' rip checks.
    for _ in 0..500 {
        let pending: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE state IN ('planned', 'queued', 'running')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if pending == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Sunday: the verify of every Holding, executed as planned, finding
    // nothing; and that day's Scan.
    let sunday = sunday + Span::days(if sunday == first { 7 } else { 0 });
    let started = schedule::run_due(state, &zone, sunday + Span::seconds(5))
        .await
        .unwrap();
    assert_eq!(started.verifies.len(), 1, "{started:?}");
    assert_eq!(started.scans.len(), 1, "{started:?}");
    let bulk_id = started.verifies[0];
    let now = verified(&mut browser, library_id, bulk_id).await;
    let verify = &now["scheduled_verify"];
    assert_eq!(
        (&verify["damaged"], &verify["missing"], &verify["failed"]),
        (&json!(0), &json!(0), &json!(0)),
        "{verify}"
    );
    let bulk = status(
        browser.get(&format!("/api/bulk-jobs/{bulk_id}")).await,
        StatusCode::OK,
    );
    assert_eq!(bulk["action"], "verify");
    assert_eq!(bulk["counts"]["holdings"], 3);
    assert_eq!(bulk["counts"]["succeeded"], 3, "{bulk}");
    let item = status(
        browser
            .get(&format!("/api/bulk-jobs/{bulk_id}/items?limit=1"))
            .await,
        StatusCode::OK,
    );
    let job = status(
        browser
            .get(&format!("/api/jobs/{}", item["items"][0]["job_id"]))
            .await,
        StatusCode::OK,
    );
    assert_eq!(job["scheduled"], true);
    scanned(&mut browser, started.scans[0]).await;

    // A file goes missing, and the Agent is offline through the next two
    // Sundays: the first's verify waits, the second makes none of its own,
    // and when the Agent is back the one that waited runs and is told of.
    let missing = std::fs::read_dir(root.join(library::many_folder(0)))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "flac"))
        .unwrap();
    std::fs::remove_file(&missing).unwrap();
    agent.stop().await;
    let next = sunday + Span::days(7);
    let started = schedule::run_due(state, &zone, next + Span::seconds(5))
        .await
        .unwrap();
    assert_eq!(started.verifies.len(), 1, "{started:?}");
    let waiting = started.verifies[0];
    for later in [
        next + Span::days(3),
        next + Span::days(7) + Span::seconds(5),
    ] {
        assert!(
            schedule::run_due(state, &zone, later)
                .await
                .unwrap()
                .verifies
                .is_empty()
        );
    }
    assert_eq!(scheduled_verifies(&pool, library_id).await.len(), 2);
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    let now = verified(&mut browser, library_id, waiting).await;
    assert_eq!(now["scheduled_verify"]["missing"], 1, "{now}");
    let problems = event_of(&mut events, "scheduled_verify_found_problems").await;
    assert_eq!(problems["bulk_job_id"], waiting);
    assert_eq!(problems["missing"], 1);
    // It ran after the second Sunday it waited through, so that one is
    // covered too: nothing more until the Sunday after. (The test's times
    // are made up, so its jobs are dated as if the Agent came back then.)
    let back = next + Span::days(7) + Span::hours(2);
    sqlx::query(
        "UPDATE jobs SET finished_at = $2
         WHERE id IN (SELECT job_id FROM bulk_job_items WHERE bulk_job_id = $1)",
    )
    .bind(waiting)
    .bind(back - Span::hours(1))
    .execute(&pool)
    .await
    .unwrap();
    assert!(
        schedule::run_due(state, &zone, back)
            .await
            .unwrap()
            .verifies
            .is_empty()
    );
    assert_eq!(scheduled_verifies(&pool, library_id).await.len(), 2);
    // The Sunday after is due again.
    assert_eq!(
        schedule::run_due(state, &zone, next + Span::days(14) + Span::seconds(5))
            .await
            .unwrap()
            .verifies
            .len(),
        1
    );

    // Cleared, nothing more is due.
    let mut cleared = library.clone();
    cleared["scan_schedule"] = Value::Null;
    cleared["verify_schedule"] = Value::Null;
    let cleared = status(
        browser
            .put(&format!("/api/media-libraries/{library_id}"), cleared)
            .await,
        StatusCode::OK,
    );
    assert_eq!(cleared["scan_schedule"], Value::Null);
    assert_eq!(
        schedule::run_due(state, &zone, next + Span::days(30))
            .await
            .unwrap(),
        schedule::Started::default()
    );
    agent.stop().await;
}

/// Folders made read-only for a test, given back their permissions when it
/// ends, so that its scratch directory can be removed even if it fails.
#[cfg(unix)]
struct ReadOnly(Vec<PathBuf>);

#[cfg(unix)]
impl ReadOnly {
    fn set(&mut self, folder: PathBuf, read_only: bool) {
        use std::os::unix::fs::PermissionsExt;
        let mode = if read_only { 0o555 } else { 0o755 };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        self.0.push(folder);
    }
}

#[cfg(unix)]
impl Drop for ReadOnly {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        for folder in &self.0 {
            let _ = std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755));
        }
    }
}

/// Files the Agent can't write (#1095): a Scan says of each file whether
/// the Agent could rewrite, move and trash it, which is whether it may
/// change its folder's entries. A disc folder and an album's folder made
/// read-only are found so, while a read-only file in a writable folder
/// isn't (a rewrite renames a new copy over it); confirming carries it to
/// the Holdings' files, the library counts them and the Holdings list
/// filters by them, and a folder put right is found so by the next Scan.
/// Root may write any folder, so as root (CI's containers) every file is
/// writable and only that is checked.
#[cfg(unix)]
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn files_the_agent_cant_write_are_found_by_each_scan(pool: PgPool) {
    use std::os::unix::fs::PermissionsExt;
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("unwritable");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    library::build(&root, &Ids::default());
    let mut read_only = ReadOnly(Vec::new());
    let disc_two = root.join("Example Ensemble/Second Wind/CD2");
    let old_tape = root.join("Kept As Is/Old Tape");
    read_only.set(disc_two.clone(), true);
    read_only.set(old_tape.clone(), true);
    std::fs::set_permissions(
        root.join("Example Ensemble/Quiet Hours/01 Dawn.flac"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    // Whether the permissions hold for this user: not for root.
    let probe = disc_two.join(".probe");
    let enforced = std::fs::File::create(&probe).is_err();
    let _ = std::fs::remove_file(&probe);

    let (agent_id, token) = host(&server, "nas").await;
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Lossless", "agent_id": agent_id,
                            "root_path": root.to_str().unwrap(), "excluded_paths": ["Audiobooks"]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&library);
    let scan = async |browser: &mut Browser| {
        let uri = format!("/api/media-libraries/{library_id}/scans");
        let scan = status(
            browser.post(&uri, Some(json!({"look_up": false}))).await,
            StatusCode::CREATED,
        );
        let scan = scanned(browser, id(&scan)).await;
        assert_eq!(scan["state"], "succeeded", "{scan}");
    };
    scan(&mut browser).await;
    let found = albums(&mut browser, library_id).await;
    let writable_of = |files: &Value| -> BTreeMap<String, Value> {
        files
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                (
                    file["path"].as_str().unwrap().to_owned(),
                    file["writable"].clone(),
                )
            })
            .collect()
    };
    let unless_root = |writable: bool| json!(writable || !enforced);
    let second_wind = status(
        browser
            .get(&format!(
                "/api/found-albums/{}",
                id(&found["Example Ensemble/Second Wind"])
            ))
            .await,
        StatusCode::OK,
    );
    let files = writable_of(&second_wind["files"]);
    assert!(files.keys().any(|path| path.contains("/CD1/")), "{files:?}");
    for (path, writable) in &files {
        assert_eq!(*writable, unless_root(!path.contains("/CD2/")), "{path}");
    }

    // Confirmed: the Holdings' files say so too.
    let mut holdings = BTreeMap::new();
    for folder in [
        "Example Ensemble/Second Wind",
        "Kept As Is/Old Tape",
        "Example Ensemble/Quiet Hours",
    ] {
        let done = status(
            browser
                .post(
                    &format!("/api/found-albums/{}/confirm", id(&found[folder])),
                    Some(json!({"release": {"from": "tags"}, "copy": {"kind": "holding_only"}})),
                )
                .await,
            StatusCode::CREATED,
        );
        if !done["check_job_id"].is_null() {
            ended(&mut browser, &done["check_job_id"]).await;
        }
        holdings.insert(folder, done["holding_id"].as_i64().unwrap());
    }
    let holding_files = async |browser: &mut Browser, folder: &str| {
        let holding = status(
            browser
                .get(&format!("/api/holdings/{}", holdings[folder]))
                .await,
            StatusCode::OK,
        );
        writable_of(&holding["files"])
    };
    for (path, writable) in holding_files(&mut browser, "Example Ensemble/Second Wind").await {
        assert_eq!(writable, unless_root(!path.contains("/CD2/")), "{path}");
    }
    for (path, writable) in holding_files(&mut browser, "Kept As Is/Old Tape").await {
        assert_eq!(writable, unless_root(false), "{path}");
    }
    // A read-only file in a folder the Agent may write: a rewrite replaces it.
    for (path, writable) in holding_files(&mut browser, "Example Ensemble/Quiet Hours").await {
        assert_eq!(writable, json!(true), "{path}");
    }
    let counted = async |browser: &mut Browser| {
        let library = status(
            browser
                .get(&format!("/api/media-libraries/{library_id}"))
                .await,
            StatusCode::OK,
        );
        let listed = status(
            browser
                .get(&format!(
                    "/api/media-libraries/{library_id}/holdings?unwritable=true"
                ))
                .await,
            StatusCode::OK,
        );
        let summary = status(
            browser
                .get(&format!(
                    "/api/media-libraries/{library_id}/holdings/summary"
                ))
                .await,
            StatusCode::OK,
        );
        let mut ids: Vec<i64> = listed["holdings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|holding| {
                assert!(holding["unwritable_files"].as_i64().unwrap() > 0);
                id(holding)
            })
            .collect();
        ids.sort();
        assert_eq!(summary["unwritable"], library["unwritable_holding_count"]);
        assert_eq!(listed["total"], library["unwritable_holding_count"]);
        ids
    };
    let mut both = vec![
        holdings["Example Ensemble/Second Wind"],
        holdings["Kept As Is/Old Tape"],
    ];
    both.sort();
    let expected = |ids: Vec<i64>| if enforced { ids } else { Vec::new() };
    assert_eq!(counted(&mut browser).await, expected(both));
    let listed = status(
        browser
            .get(&format!(
                "/api/media-libraries/{library_id}/holdings?unwritable=false"
            ))
            .await,
        StatusCode::OK,
    );
    assert_eq!(listed["total"], if enforced { 1 } else { 3 });

    // The album's folder put right: the next Scan finds it so.
    read_only.set(old_tape, false);
    scan(&mut browser).await;
    for (path, writable) in holding_files(&mut browser, "Kept As Is/Old Tape").await {
        assert_eq!(writable, json!(true), "{path}");
    }
    assert_eq!(
        counted(&mut browser).await,
        expected(vec![holdings["Example Ensemble/Second Wind"]])
    );
    agent.stop().await;
}

/// An Agent that doesn't say whether it could change a file (before 1.7):
/// a Scan by it leaves it not known, replacing what an earlier Scan found.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_scan_by_an_agent_that_doesnt_say_leaves_writable_not_known(pool: PgPool) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, token) = host(&server, "older").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Older", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
        StatusCode::CREATED,
    );
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Someone"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Kept"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    // A Holding whose file an earlier Scan found the Agent couldn't write.
    let holding_id: i64 = sqlx::query_scalar(
        "INSERT INTO holdings (release_id, media_library_id, number, folder)
         VALUES ($1, $2, 1, 'Someone/Kept') RETURNING id",
    )
    .bind(id(&release))
    .bind(id(&library))
    .fetch_one(&pool)
    .await
    .unwrap();
    let kept = Sha256::from_hex(&"ab".repeat(32)).unwrap();
    sqlx::query(
        "INSERT INTO library_files (media_library_id, path, holding_id, kind, size, sha256,
                                    writable)
         VALUES ($1, 'Someone/Kept/01.flac', $2, 'track', 1, $3, false)",
    )
    .bind(id(&library))
    .bind(holding_id)
    .bind(kept.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let library_uri = format!("/api/media-libraries/{}", id(&library));
    let library = status(browser.get(&library_uri).await, StatusCode::OK);
    assert_eq!(library["unwritable_holding_count"], 1);

    let scan = status(
        browser.post(&format!("{library_uri}/scans"), None).await,
        StatusCode::CREATED,
    );
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command { .. }
    ));
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(job) = agent.receive().await else {
        panic!("expected the Scan's job");
    };
    let file = |path: &str, sha256: Sha256| ScannedFile {
        path: path.to_owned(),
        hashes: FileHashes {
            size: 1,
            sha256,
            audio_sha256: None,
            format: None,
            audio_bytes: None,
        },
        modified_ms: None,
        tags: Vec::new(),
        audio: None,
        text: None,
        writable: None,
    };
    agent
        .send(&AgentMessage::ScanFiles(ScanBatch {
            job_id: job.job_id,
            operation: 0,
            files: vec![
                file("Someone/Kept/01.flac", kept),
                file(
                    "Other/Album/01.flac",
                    Sha256::from_hex(&"cd".repeat(32)).unwrap(),
                ),
            ],
        }))
        .await;
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: job.job_id,
            operation: 0,
            outcome: OperationOutcome::scanned(ScanSummary {
                files: 2,
                bytes: 2,
                listing: None,
            }),
        }))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: job.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    agent.handled().await;
    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["state"], "succeeded", "{scan}");

    let holding = status(
        browser.get(&format!("/api/holdings/{holding_id}")).await,
        StatusCode::OK,
    );
    assert_eq!(holding["files"][0]["writable"], Value::Null, "{holding}");
    let library = status(browser.get(&library_uri).await, StatusCode::OK);
    assert_eq!(library["unwritable_holding_count"], 0);
    let found = albums(&mut browser, id(&library)).await;
    let album = status(
        browser
            .get(&format!("/api/found-albums/{}", id(&found["Other/Album"])))
            .await,
        StatusCode::OK,
    );
    assert_eq!(album["files"][0]["writable"], Value::Null, "{album}");
}

/// A Scan says who stopped it: a User, or the server's side by itself, as
/// when its Agent shut down.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_stopped_scan_says_who_stopped_it(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, token) = host(&server, "stopped").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    let library = status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Stopped", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
        StatusCode::CREATED,
    );
    let scans = format!("/api/media-libraries/{}/scans", id(&library));

    let mut stopped = async |browser: &mut Browser, ask: bool| {
        let scan = status(browser.post(&scans, None).await, StatusCode::CREATED);
        assert_eq!(scan["stopped_by"], Value::Null, "{scan}");
        agent.receive().await; // job_available
        if ask {
            let uri = format!("/api/jobs/{}/cancel", scan["job_id"]);
            status(browser.post(&uri, None).await, StatusCode::OK);
        } else {
            agent.send(&AgentMessage::TakeJob).await;
            let ServerMessage::Job(job) = agent.receive().await else {
                panic!("expected the Scan's job");
            };
            agent
                .send(&AgentMessage::JobFinished(JobFinished {
                    job_id: job.job_id,
                    outcome: JobOutcome::Cancelled,
                }))
                .await;
        }
        let scan = scanned(browser, id(&scan)).await;
        assert_eq!(scan["state"], "cancelled", "{scan}");
        scan["stopped_by"].clone()
    };
    assert_eq!(stopped(&mut browser, true).await, "user");
    assert_eq!(stopped(&mut browser, false).await, "server");
}

/// Every kind in the way of deleting the library `library_id`, with its count.
async fn in_the_way(browser: &mut Browser, library_id: i64) -> Vec<(String, i64)> {
    let deletion = status(
        browser
            .get(&format!("/api/media-libraries/{library_id}/deletion"))
            .await,
        StatusCode::OK,
    );
    let obstacles = deletion["in_the_way"].as_array().unwrap();
    obstacles
        .iter()
        .map(|it| {
            assert!(it["id"].as_i64().is_some_and(|id| id > 0), "{it}");
            let kind = it["kind"].as_str().unwrap().to_owned();
            (kind, it["count"].as_i64().unwrap())
        })
        .collect()
}

/// Deleting a library with Holdings (#1300), as the web app does it: what goes
/// is told first and said back, no file changes, its trash and unknown files
/// included, and the same folder can be scanned again, by a new library or by
/// the one that undoing the deletion brings back.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_a_library_with_holdings_touches_no_file_and_a_scan_finds_them_again(
    pool: PgPool,
) {
    let _turn = support::turn().await;
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let scratch = Scratch::new("deletion");
    let root = scratch.0.join("music");
    std::fs::create_dir_all(&root).unwrap();
    // Three albums, of which one goes to the trash, and a file nobody knows.
    library::many(&root, 3, 2);
    std::fs::write(root.join("notes.txt"), "mine").unwrap();
    let (agent_id, token) = host(&server, "nas").await;
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    let made = |name: &str| json!({"name": name, "agent_id": agent_id, "root_path": root.to_str().unwrap()});
    let library = status(
        browser
            .post("/api/media-libraries", Some(made("Lossless")))
            .await,
        StatusCode::CREATED,
    );
    let library_id = id(&library);
    let path = format!("/api/media-libraries/{library_id}");
    let digital = status(
        browser
            .post(
                "/api/collections",
                Some(json!({"name": "Digital", "default_media_library_id": library_id})),
            )
            .await,
        StatusCode::CREATED,
    );
    let to_digital = json!({"collection_id": id(&digital), "look_up": false});
    // Until a Scan has ended the library stays, though it has no Holdings yet.
    // Its Agent is away until the delete is answered, so it can't have.
    agent.stop().await;
    let scan = status(
        browser
            .post(&format!("{path}/scans"), Some(to_digital.clone()))
            .await,
        StatusCode::CREATED,
    );
    status(browser.delete(&path).await, StatusCode::CONFLICT);
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    scanned(&mut browser, id(&scan)).await;
    let found: Vec<i64> = albums(&mut browser, library_id)
        .await
        .values()
        .map(id)
        .collect();
    assert_eq!(found.len(), 3);
    for album in found {
        status(
            browser
                .post(
                    &format!("/api/found-albums/{album}/confirm"),
                    Some(json!({"release": {"from": "tags"}})),
                )
                .await,
            StatusCode::CREATED,
        );
    }
    let quiet = |mut browser: Browser| {
        let path = path.clone();
        async move {
            for _ in 0..1500 {
                let state = "state=queued&state=running";
                let jobs = browser
                    .get(&format!("/api/jobs?media_library_id={library_id}&{state}"))
                    .await;
                if status(jobs, StatusCode::OK)["total"] == 0 {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("the Jobs of {path} never ended");
        }
    };
    quiet(server.browser()).await;
    let holdings = status(
        browser.get(&format!("{path}/holdings")).await,
        StatusCode::OK,
    );
    let first = &holdings["holdings"][0];
    let removing = status(
        browser
            .delete(&format!("/api/holdings/{}", id(first)))
            .await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        ended(&mut browser, &removing["job_id"]).await["state"],
        "succeeded"
    );
    // Its trash is there, and emptying it is planned, and nothing more.
    let emptying = status(
        browser
            .post(&format!("{path}/trash/empty"), Some(json!({})))
            .await,
        StatusCode::CREATED,
    );
    let before = tree(&root);
    assert_eq!(before.len(), 3 * 2 + 1, "{before:?}");
    assert!(
        before
            .keys()
            .any(|file| file.starts_with(".discurator-trash/")),
        "{before:?}"
    );

    // How many go is told, and has to be said.
    let deletion = status(
        browser.get(&format!("{path}/deletion")).await,
        StatusCode::OK,
    );
    assert_eq!(deletion, json!({"holdings": 2, "in_the_way": []}));
    let refused = status(browser.delete(&path).await, StatusCode::CONFLICT);
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("has 2 Holdings"), "{message}");
    let refused = status(
        browser.delete(&format!("{path}?forget_holdings=1")).await,
        StatusCode::CONFLICT,
    );
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("2 Holdings by now, not 1"), "{message}");

    // Work that waits for the Agent is in the way, whatever is said.
    agent.stop().await;
    let scan = status(
        browser
            .post(&format!("{path}/scans"), Some(to_digital.clone()))
            .await,
        StatusCode::CREATED,
    );
    let holding = &holdings["holdings"][1];
    let verify = status(
        browser
            .post(
                &format!("{path}/bulk-jobs"),
                Some(json!({"action": "verify", "holding_ids": [id(holding)]})),
            )
            .await,
        StatusCode::CREATED,
    );
    let checking = status(
        browser
            .post(&format!("/api/holdings/{}/verify", id(holding)), None)
            .await,
        StatusCode::ACCEPTED,
    );
    assert_eq!(
        in_the_way(&mut browser, library_id).await,
        [
            ("scan".to_owned(), 1),
            ("bulk_job".to_owned(), 1),
            ("job".to_owned(), 1)
        ]
    );
    let refused = status(
        browser.delete(&format!("{path}?forget_holdings=2")).await,
        StatusCode::CONFLICT,
    );
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("Scan"), "{message}");
    for stop in [
        format!("/api/jobs/{}/cancel", scan["job_id"]),
        format!("/api/bulk-jobs/{}/cancel", id(&verify)),
        format!("/api/jobs/{}/cancel", checking["job_id"]),
    ] {
        let stopped = browser.post(&stop, None).await;
        assert!(stopped.status.is_success(), "{stop}: {}", stopped.body);
    }
    // What only the database is told of here: a disc being ripped into it, a
    // library that follows it, and one that took over from it.
    sqlx::query(
        "WITH d AS (INSERT INTO drives (agent_id, identity, device, vendor, model)
                    VALUES ($1, 'px', '/dev/sr0', 'PLEXTOR', 'PX-716A') RETURNING id)
         INSERT INTO rip_sessions (drive_id, state, musicbrainz_id, toc, tracks, media_library_id)
         SELECT id, 'ripping', 'lwHl8fGzJyLXQR33ug60E8jhf4k-', '1 1 200000 150', '{1}', $2 FROM d",
    )
    .bind(agent_id)
    .bind(library_id)
    .execute(&pool)
    .await
    .unwrap();
    let other: i64 = sqlx::query_scalar(
        "INSERT INTO media_libraries
             (name, agent_id, root_path, folder_pattern, medium_pattern, track_pattern)
         VALUES ('Other', $1, '/elsewhere', '{album}', '', '{track}') RETURNING id",
    )
    .bind(agent_id)
    .fetch_one(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO following_libraries (media_library_id, source_media_library_id, kind)
         VALUES ($1, $2, 'mirror')",
    )
    .bind(other)
    .bind(library_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE media_libraries SET taken_over_by = $1 WHERE id = $2")
        .bind(other)
        .bind(library_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        in_the_way(&mut browser, library_id).await,
        [
            ("follower".to_owned(), 1),
            ("taken_over".to_owned(), 1),
            ("rip_session".to_owned(), 1)
        ]
    );
    status(
        browser.delete(&format!("{path}?forget_holdings=2")).await,
        StatusCode::CONFLICT,
    );
    for undo in [
        "DELETE FROM following_libraries",
        "UPDATE media_libraries SET taken_over_by = NULL",
        "DELETE FROM rip_sessions",
    ] {
        sqlx::query(undo).execute(&pool).await.unwrap();
    }
    assert_eq!(in_the_way(&mut browser, library_id).await, []);
    let agent = RealAgent::start(&server, agent_id, &token, &root).await;
    assert_eq!(tree(&root), before, "nothing refused did anything");

    // Deleted: the library and its Holdings are gone, and nothing else is.
    let counts = || async {
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM releases), (SELECT count(*) FROM copies),
                    (SELECT count(*) FROM rips), (SELECT count(*) FROM holdings)",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        counts
    };
    let (releases, copies, rips, holding_count) = counts().await;
    assert_eq!((releases, copies, holding_count), (3, 3, 2));
    status(
        browser.delete(&format!("{path}?forget_holdings=2")).await,
        StatusCode::NO_CONTENT,
    );
    status(browser.get(&path).await, StatusCode::NOT_FOUND);
    status(
        browser.get(&format!("{path}/deletion")).await,
        StatusCode::NOT_FOUND,
    );
    assert_eq!(counts().await, (releases, copies, rips, 0));
    let planned = ended(&mut browser, &emptying["job_id"]).await;
    assert_eq!(planned["state"], "cancelled", "{planned}");
    assert_eq!(planned["stopped_by"], "server", "{planned}");
    let had = status(
        browser
            .get(&format!("/api/collections/{}", id(&digital)))
            .await,
        StatusCode::OK,
    );
    assert_eq!(had["default_media_library_id"], Value::Null);

    // Undone, the library is back with its settings, and none of its Holdings.
    let set: i64 = sqlx::query_scalar("SELECT max(id) FROM change_sets")
        .fetch_one(&pool)
        .await
        .unwrap();
    status(
        browser
            .post(&format!("/api/change-sets/{set}/undo"), None)
            .await,
        StatusCode::OK,
    );
    let back = status(browser.get(&path).await, StatusCode::OK);
    assert_eq!(back["name"], "Lossless");
    assert_eq!(back["holding_count"], 0);
    // Its trash is on the disk, and the server knows nothing of it.
    assert_eq!(back["trash_size"], 0);
    // A Scan finds the albums again, for an Administrator to confirm. Each fits
    // the Release it was of, and a new Digital Copy is proposed beside the old.
    let scan = status(
        browser
            .post(&format!("{path}/scans"), Some(to_digital))
            .await,
        StatusCode::CREATED,
    );
    let scan = scanned(&mut browser, id(&scan)).await;
    assert_eq!(scan["summary"]["found_albums"], 2, "{scan}");
    for album in albums(&mut browser, library_id).await.values() {
        assert_eq!(album["state"], "pending");
        assert!(album["suggestions"][0]["release_id"].is_i64(), "{album}");
        assert_eq!(album["proposal"]["copy"]["kind"], "new_digital_copy");
    }
    assert_eq!(tree(&root), before);
    agent.stop().await;
}
