//! A Rip into a Media library on another Agent (#57): the ripping Agent
//! stages it in its spool, a Transfer relays its files through the
//! server's spool to the library's staging folder, where they are finished
//! into a Holding as any Rip's are, and the Agent's spool is cleared.

use crate::{
    mirrors::{self, Mirror, PACE},
    support,
};

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::{
    databases::{Databases, Endpoints},
    disc::fake::FakeDisc,
    discs::FakeDiscs,
    drives::DriveSource,
    library_roots::LibraryRoots,
    ripping::{self, Ripper},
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

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-rip-transfer-{name}-{}-{}",
            std::process::id(),
            getrandom::u64().unwrap()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(std::fs::canonicalize(&dir).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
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

fn next() -> u64 {
    getrandom::u64().unwrap() % 1_000_000
}

struct NoDrives;

impl DriveSource for NoDrives {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok(Vec::new())
    }
}

struct RealAgent {
    stop: watch::Sender<bool>,
    task: JoinHandle<Ended>,
}

impl RealAgent {
    /// The real Agent hosting a library at `root`, with no Drives.
    async fn hosting(server: &Server, agent_id: i64, token: &str, root: &Path) -> Self {
        let target = Target::new(&format!("http://{}", server.address), token.to_owned()).unwrap();
        let allowed = LibraryRoots::new([root.to_path_buf()]).unwrap();
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            session::run(
                &target,
                &NoDrives,
                &allowed,
                &mut unconfirmed,
                &mut stopping,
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

struct Catalogue {
    release_id: i64,
    discs: [i64; 2],
}

async fn catalogue(browser: &mut Browser, title: &str) -> Catalogue {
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
                    "title": {"original": title},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "date": "2004",
                    "media": [
                        {"position": 1, "tracks": [
                            {"position": 1, "title": {"original": "Morning"}},
                            {"position": 2, "title": {"original": "Noon"}},
                        ]},
                        {"position": 2, "tracks": [
                            {"position": 1, "title": {"original": "Dusk"}},
                        ]},
                    ],
                })),
            )
            .await,
        StatusCode::CREATED,
    );
    let collection = status(
        browser
            .post(
                "/api/collections",
                Some(json!({"name": format!("Shelf {}", next())})),
            )
            .await,
        StatusCode::CREATED,
    );
    let copy = status(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": id(&collection), "release_id": id(&release)})),
            )
            .await,
        StatusCode::CREATED,
    );
    Catalogue {
        release_id: id(&release),
        discs: [id(&copy["discs"][0]), id(&copy["discs"][1])],
    }
}

/// Two Drives, for the ripping Agent.
struct TwoDrives;

impl DriveSource for TwoDrives {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok([("/dev/sr0", "A1"), ("/dev/sr1", "B2")]
            .into_iter()
            .map(|(device, serial)| DriveReport {
                device: device.to_owned(),
                vendor: "TEST".to_owned(),
                model: "Drive".to_owned(),
                serial: Some(serial.to_owned()),
                port: None,
            })
            .collect())
    }
}

/// A made-up disc in `dir`: noise, a track of each of `tracks` sectors, as
/// a WAV and a cue sheet.
fn fake_disc(dir: &Path, seed: u32, tracks: &[u32]) -> FakeDisc {
    std::fs::create_dir_all(dir).unwrap();
    let sectors: u32 = tracks.iter().sum();
    let mut state = seed | 1;
    let pcm: Vec<u8> = (0..sectors as usize * 588)
        .flat_map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()
        })
        .collect();
    let mut wav = b"RIFF".to_vec();
    wav.extend((36 + pcm.len() as u32).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(44_100u32.to_le_bytes());
    wav.extend(176_400u32.to_le_bytes());
    wav.extend(4u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((pcm.len() as u32).to_le_bytes());
    wav.extend(&pcm);
    std::fs::write(dir.join("disc.wav"), wav).unwrap();
    let mut cue = "FILE \"disc.wav\" WAVE\n".to_owned();
    let mut start = 0;
    for (index, length) in tracks.iter().enumerate() {
        cue += &format!(
            "  TRACK {:02} AUDIO\n    INDEX 01 {:02}:{:02}:{:02}\n",
            index + 1,
            start / 75 / 60,
            start / 75 % 60,
            start % 75
        );
        start += length;
    }
    std::fs::write(dir.join("disc.cue"), cue).unwrap();
    FakeDisc {
        cue: dir.join("disc.cue"),
        device: None,
        read_offset: 0,
        errors: Vec::new(),
        jitter: Vec::new(),
        speed: None,
    }
}

/// AccurateRip and CTDB, neither of which has any disc.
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

impl RealAgent {
    /// The real Agent with its Rip sessions, in [`TwoDrives`] with the discs
    /// `discs` has, allowing `roots`.
    async fn ripping(
        server: &Server,
        agent_id: i64,
        token: &str,
        roots: &[PathBuf],
        discs: FakeDiscs,
        spool: PathBuf,
    ) -> Self {
        let target = Target::new(&format!("http://{}", server.address), token.to_owned()).unwrap();
        let allowed = LibraryRoots::new(roots.to_vec()).unwrap();
        let ripper = Ripper::spawn(ripping::Settings {
            drives: Arc::new(TwoDrives),
            discs: Arc::new(discs),
            library_roots: allowed.clone(),
            spool,
            databases: Databases::new(empty_databases().await).unwrap(),
            poll: Duration::from_millis(50),
        });
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            loop {
                let ended = session::run_with(
                    &target,
                    &TwoDrives,
                    &allowed,
                    &mut unconfirmed,
                    &mut stopping,
                    Some(&ripper),
                )
                .await;
                if !matches!(ended, Ended::Lost { .. }) {
                    return ended;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        for _ in 0..1500 {
            let drives = server
                .browser()
                .get(&format!("/api/agents/{agent_id}/drives"))
                .await;
            let present = drives.body.as_array().map_or(0, |drives| {
                drives
                    .iter()
                    .filter(|drive| drive["present"] == true)
                    .count()
            });
            if server.agent_record(agent_id).await["online"] == true && present == 2 {
                return Self { stop, task };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the ripping Agent never connected and reported its two Drives");
    }
}

impl RipWorld {
    /// The current Rip sessions, once there are `count` with their disc in.
    async fn sessions(&mut self, count: usize) -> Vec<Value> {
        for _ in 0..1500 {
            let sessions = self.get("/api/rip-sessions").await;
            let sessions: Vec<Value> = sessions.as_array().unwrap().clone();
            if sessions
                .iter()
                .filter(|session| session["in_drive"] == true)
                .count()
                == count
            {
                return sessions;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never {count} sessions");
    }

    /// The session `id` once `ready` says it is.
    async fn session_when(&mut self, id: i64, ready: impl Fn(&Value) -> bool) -> Value {
        let mut session = Value::Null;
        for _ in 0..3000 {
            session = self.get(&format!("/api/rip-sessions/{id}")).await;
            if ready(&session) {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("session {id} never got there: {session}");
    }
}

struct RipWorld {
    server: Server,
    browser: Browser,
    catalogue: Catalogue,
    /// The library on the Agent `nas`, and its root.
    library: i64,
    nas_root: PathBuf,
    nas: RealAgent,
    ripper: RealAgent,
    /// The ripping Agent's.
    spool: PathBuf,
    scratch: Scratch,
}

/// A server with a Transfer spool of `spool_bytes`, a library on one Agent,
/// and another with a disc in each of its two Drives.
async fn ripping(pool: &PgPool, name: &str, spool_bytes: u64) -> RipWorld {
    let scratch = Scratch::new(name);
    let data = scratch.0.join("data");
    let server =
        Server::start_configured(pool, Heartbeat::default(), Default::default(), |state| {
            state.transfer_spool =
                discurator_server::transfers::Spool::open(Some(&data), spool_bytes).unwrap();
        })
        .await;
    let mut browser = server.browser();
    let catalogue = catalogue(&mut browser, "Field Recordings").await;
    let make = |name: &str, can_rip: bool| NewAgent {
        name: name.to_owned(),
        can_rip,
        can_host_media_libraries: !can_rip,
    };
    let (ripper_agent, ripper_token) = agents::create(&server.state.db, make("desk", true))
        .await
        .unwrap();
    let (nas_agent, nas_token) = agents::create(&server.state.db, make("nas", false))
        .await
        .unwrap();
    let nas_root = scratch.0.join("nas");
    std::fs::create_dir_all(&nas_root).unwrap();
    let nas = RealAgent::hosting(&server, nas_agent.id, &nas_token.into_string(), &nas_root).await;
    let library = id(&status(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "NAS", "agent_id": nas_agent.id,
                            "root_path": nas_root.to_str().unwrap()})),
            )
            .await,
        StatusCode::CREATED,
    ));
    let discs = FakeDiscs::default();
    discs.insert("/dev/sr0", fake_disc(&scratch.0.join("cd1"), 1, &[40, 30]));
    discs.insert("/dev/sr1", fake_disc(&scratch.0.join("cd2"), 2, &[75]));
    let spool = scratch.0.join("spool");
    let ripper = RealAgent::ripping(
        &server,
        ripper_agent.id,
        &ripper_token.into_string(),
        &[],
        discs,
        spool.clone(),
    )
    .await;
    RipWorld {
        server,
        browser,
        catalogue,
        library,
        nas_root,
        nas,
        ripper,
        spool,
        scratch,
    }
}

impl RipWorld {
    async fn get(&mut self, uri: &str) -> Value {
        status(self.browser.get(uri).await, StatusCode::OK)
    }

    /// Rip the disc in `device` as the Copy's Disc `index`, into the library
    /// on the other Agent: the session once it is ripped.
    async fn rip(&mut self, device: &str, index: usize) -> Value {
        let sessions = self.sessions(2).await;
        let mut found = None;
        for session in sessions {
            let drive = self
                .get(&format!("/api/drives/{}", session["drive_id"]))
                .await;
            if drive["device"] == device {
                found = Some(session);
            }
        }
        let session = found.unwrap();
        status(
            self.browser
                .patch(
                    &format!("/api/drives/{}", session["drive_id"]),
                    json!({"offset_override": 0}),
                )
                .await,
            StatusCode::OK,
        );
        let input = json!({"disc_id": self.catalogue.discs[index],
                           "media_library_id": self.library});
        let started = status(
            self.browser
                .post(
                    &format!("/api/rip-sessions/{}/start", id(&session)),
                    Some(input),
                )
                .await,
            StatusCode::ACCEPTED,
        );
        assert_eq!(started["state"], "ripping");
        let done = self
            .session_when(id(&session), |session| session["state"] != "ripping")
            .await;
        assert_eq!(done["state"], "ripped", "{done}");
        done
    }

    /// The Release's Holding, once it has `files` files and no job.
    async fn finished(&mut self, files: usize) -> Value {
        let mut holdings = Value::Null;
        for _ in 0..3000 {
            holdings = self
                .get(&format!(
                    "/api/releases/{}/holdings",
                    self.catalogue.release_id
                ))
                .await;
            if let Some(one) = holdings.as_array().and_then(|holdings| holdings.first())
                && one["files"]
                    .as_array()
                    .is_some_and(|there| there.len() == files)
                && one["pending_job_ids"] == json!([])
            {
                return one.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("never {files} files: {holdings}");
    }
}

/// While a Mirror's first copy has all of the spool it may, waiting for an
/// Agent that fetches nothing, a Rip is delivered and finished as ever; and
/// once that Agent is offline, what the Mirror has there gives way.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_rip_gets_through_while_a_mirrors_first_copy_runs(pool: PgPool) {
    // Tracks are about 95 and 70 kB on the first disc, and 175 on the second.
    // The Mirror's half has room for one of the first's, and what that leaves
    // for either of them, but not for the second's.
    let mut world = ripping(&pool, "past-mirror", 240_000).await;
    let state = world.server.state.clone();
    world.rip("/dev/sr0", 0).await;
    world.finished(2).await;

    let (away, token) = agents::create(
        &pool,
        NewAgent {
            name: "away".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let token = token.into_string();
    let root = world.scratch.0.join("away");
    std::fs::create_dir_all(&root).unwrap();
    // The real one tells its root, and one that does nothing takes its place.
    RealAgent::hosting(&world.server, away.id, &token, &root)
        .await
        .stop()
        .await;
    let mut idle = world.server.open(Some(&token)).await.unwrap();
    let hello = discurator_protocol::Hello::new("0.0.0-test")
        .with_features(&[discurator_protocol::FEATURE_MIRRORS]);
    idle.send(&discurator_protocol::AgentMessage::Hello(hello))
        .await;
    let doing_nothing = tokio::spawn(async move {
        loop {
            idle.receive().await;
        }
    });
    let source = (world.library, world.nas_root.clone());
    let mirror = Mirror::new(&mut world.browser, away.id, root.clone(), source).await;
    // An Agent that does nothing doesn't look at the folder first either.
    sqlx::query("UPDATE following_dry_runs SET state = 'started'")
        .execute(&pool)
        .await
        .unwrap();
    discurator_server::following::start_checking(state.clone(), PACE);
    let held = || async {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
             WHERE t.kind = 'follow' AND t.state = 'copying' AND f.state IN ('sent', 'fetching')",
        )
        .fetch_one(&pool)
        .await
        .unwrap()
    };
    for _ in 0..1500 {
        if held().await == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(held().await, 1, "one of its two files has its half");

    world.rip("/dev/sr0", 0).await;
    let mut delivered = Value::Null;
    for _ in 0..1500 {
        delivered = world.get("/api/transfers?state=succeeded").await;
        if delivered["total"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(delivered["total"], 2, "the Rip didn't get there");
    assert_eq!(held().await, 1, "the Mirror's file waits all the while");

    // Its Agent goes, and the next Rip needs what the Mirror has.
    doing_nothing.abort();
    let _ = doing_nothing.await;
    for _ in 0..1500 {
        if !state.connections.is_online(away.id) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    world.rip("/dev/sr1", 1).await;
    world.finished(3).await;
    assert_eq!(held().await, 0, "the Mirror's file didn't give way");

    let away = RealAgent::hosting(&world.server, away.id, &token, &root).await;
    mirror.settled(&state, 0).await;
    assert_eq!(mirrors::files(&root).len(), 3);
    away.stop().await;
    world.ripper.stop().await;
    world.nas.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_rip_into_another_agent_s_library_is_delivered_and_finished_there(pool: PgPool) {
    let mut world = ripping(&pool, "delivered", 1 << 30).await;
    let (library, nas_root) = (world.library, world.nas_root.clone());
    let spool = world.spool.clone();
    let done = world.rip("/dev/sr0", 0).await;

    // Delivered through the spool, and finished into a Holding there.
    let holding = world.finished(2).await;
    assert_eq!(holding["media_library_id"], library, "{holding}");
    let files: BTreeSet<String> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_owned())
        .collect();
    let folder = "The Example Ensemble/2004 - Field Recordings/CD1";
    assert_eq!(
        files,
        BTreeSet::from([
            format!("{folder}/01 - Morning.flac"),
            format!("{folder}/02 - Noon.flac"),
        ])
    );
    for path in &files {
        assert!(nas_root.join(path).is_file(), "{path} isn't on the NAS");
    }
    let transfers = world.get("/api/transfers").await;
    let transfer = &transfers["transfers"][0];
    assert_eq!(transfer["kind"], "rip", "{transfers}");
    assert_eq!(transfer["state"], "succeeded");
    assert_eq!(transfer["relayed"], true);
    assert_eq!(transfer["rip_id"], done["rip_id"]);
    // The ripping Agent's spool is cleared once the files are there.
    for _ in 0..3000 {
        if std::fs::read_dir(&spool).map_or(true, |mut entries| entries.next().is_none()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        std::fs::read_dir(&spool).map_or(true, |mut entries| entries.next().is_none()),
        "the spool still has the Rip"
    );
    world.ripper.stop().await;
    world.nas.stop().await;
}

/// Whether a delivered Rip is finished is the server's Verdict's to say, not
/// the one in its Agent's report: an Agent older than the server's rule can
/// call a Rip Accurate that is Suspect (#1357).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_delivered_rip_the_server_calls_suspect_waits_for_review(pool: PgPool) {
    let mut world = ripping(&pool, "delivered-suspect", 1 << 30).await;
    // The Agent reports it Secure, and the server records it as Suspect.
    sqlx::raw_sql(
        "CREATE FUNCTION judge() RETURNS trigger LANGUAGE plpgsql AS
             $$ BEGIN NEW.verdict := 'suspect'; RETURN NEW; END $$;
         CREATE TRIGGER judge BEFORE INSERT ON rips FOR EACH ROW EXECUTE FUNCTION judge();",
    )
    .execute(&pool)
    .await
    .unwrap();
    let done = world.rip("/dev/sr0", 0).await;
    let rip = format!("/api/rips/{}", done["rip_id"]);

    let mut staged = Value::Null;
    for _ in 0..3000 {
        staged = world.get(&rip).await["staged"].clone();
        if !staged.is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(staged["media_library_id"], world.library, "{staged}");
    // Finishing would have been planned as soon as it was staged. The last
    // of the delivery is clearing the spool, so by then it would show.
    for _ in 0..3000 {
        if std::fs::read_dir(&world.spool).map_or(true, |mut entries| entries.next().is_none()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let staged = world.get(&rip).await["staged"].clone();
    assert_eq!(staged["job_id"], Value::Null, "{staged}");
    assert_eq!(staged["tracks"], 2, "{staged}");
    let holdings = format!("/api/releases/{}/holdings", world.catalogue.release_id);
    assert_eq!(world.get(&holdings).await, json!([]));
    world.ripper.stop().await;
    world.nas.stop().await;
}
