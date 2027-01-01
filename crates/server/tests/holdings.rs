//! Holdings: Rips staged in a Media library on the ripping Agent's machine
//! are finished into Holdings (new, replace, alongside) by jobs the real
//! Agent carries out, in a temporary directory; or discarded. After each,
//! the files the server records are the files on disk, hash for hash,
//! however far the job got.

use crate::support;

use std::{
    collections::BTreeSet,
    io::Cursor,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::http::StatusCode;
use discurator_agent::{
    databases::{Databases, Endpoints},
    disc::{
        Cancel, Capabilities, Codes, DiscReader, ReadError, ReadRequest, Sectors, Toc,
        fake::{ErrorKind, ErrorRule, FakeDisc},
    },
    discs::{DiscSource, DriveStatus, FakeDiscs},
    drives::DriveSource,
    library_roots::LibraryRoots,
    ripping::{self, Ripper},
    session::{self, Ended, Target},
};
use discurator_protocol::{
    AgentMessage, DriveReport, DriveTarget, FileHashes, JobId, JobProgress, Lookup, Operation,
    OperationOutcome, RipOutcome, RipReport, RipVerification, ServerMessage, Sha256, StagedExtra,
    StagedFiles, StagedTrack, Status, TrackChecksums, TrackMatch, TrackVerification, Verdict,
    rips::STAGING_FOLDER,
};
use discurator_server::{
    AppState,
    agents::{self, NewAgent},
    connections::Heartbeat,
    drive_offsets::OffsetList,
    holdings::finish,
    images::store::Store,
    jobs, rips,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::PgPool;
use support::{
    Browser, Part, Response,
    agent::{Server, TestAgent},
};
use tokio::{net::TcpListener, sync::watch, task::JoinHandle};
use tokio_tungstenite::tungstenite::{
    Message,
    client::IntoClientRequest,
    handshake::server::{Request, Response as Upgrade},
    http::header::AUTHORIZATION,
};

const SR0: &str = "/dev/sr0";

// The waits below are bounds, not delays: each returns as soon as what it
// waits for happens. They are a minute, because CI runs these on a disk and
// CPUs it shares with other heavy jobs.

/// A directory for one test, removed when it ends: libraries' roots under
/// it, and the server's data directory.
pub(crate) struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-holdings-{name}-{}-{}",
            std::process::id(),
            next()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        // macOS's temp dir is behind a symlink (/var → /private/var).
        Self(std::fs::canonicalize(&dir).unwrap())
    }

    pub(crate) fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn next() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(crate) fn sha256(bytes: &[u8]) -> Sha256 {
    Sha256(sha2::Sha256::digest(bytes).into())
}

/// A FLAC file: `fLaC`, a STREAMINFO block, and `audio` as its frames.
fn flac(audio: &[u8]) -> Vec<u8> {
    let mut bytes = b"fLaC".to_vec();
    let mut streaminfo = Vec::new();
    streaminfo.extend(4096u16.to_be_bytes());
    streaminfo.extend(4096u16.to_be_bytes());
    streaminfo.extend([0; 6]);
    let packed: u64 = (44_100u64 << 44) | (1 << 41) | (15 << 36) | 44_100;
    streaminfo.extend(packed.to_be_bytes());
    streaminfo.extend([0; 16]);
    bytes.push(0x80);
    bytes.extend(&(streaminfo.len() as u32).to_be_bytes()[1..]);
    bytes.extend(streaminfo);
    bytes.extend(audio);
    bytes
}

/// A small PNG of one shade.
pub(crate) fn png(shade: u8) -> Vec<u8> {
    let image = image::RgbImage::from_pixel(8, 8, image::Rgb([shade, 0, 0]));
    let mut bytes = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn lg() -> DriveReport {
    DriveReport {
        device: SR0.to_owned(),
        vendor: "HL-DT-ST".to_owned(),
        model: "BD-RE BH16NS40".to_owned(),
        serial: Some("K9OF4AB1234".to_owned()),
        port: None,
    }
}

struct OneDrive;

impl DriveSource for OneDrive {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok(vec![lg()])
    }
}

/// The real Agent, connected, with one Drive and allowing `roots`. It
/// reconnects when a connection is lost, as the agent's own loop does
/// (without the backoff), keeping what the server may not have heard.
pub(crate) struct RealAgent {
    pub(crate) stop: watch::Sender<bool>,
    pub(crate) task: JoinHandle<Ended>,
}

impl RealAgent {
    async fn start(server: &Server, agent_id: i64, token: &str, roots: &[PathBuf]) -> Self {
        Self::start_at(server, server.address, agent_id, token, roots).await
    }

    /// Connecting to `address`: the server's, or a [`Proxy`]'s in front of
    /// it.
    pub(crate) async fn start_at(
        server: &Server,
        address: SocketAddr,
        agent_id: i64,
        token: &str,
        roots: &[PathBuf],
    ) -> Self {
        let target = Target::new(&format!("http://{address}"), token.to_owned()).unwrap();
        let allowed = LibraryRoots::new(roots.to_vec()).unwrap();
        let (stop, mut stopping) = watch::channel(false);
        let task = tokio::spawn(async move {
            let mut unconfirmed = session::Unconfirmed::default();
            loop {
                let ended = session::run(
                    &target,
                    &OneDrive,
                    &allowed,
                    &mut unconfirmed,
                    &mut stopping,
                )
                .await;
                if !matches!(ended, Ended::Lost { .. }) {
                    return ended;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        let wanted: Vec<&str> = roots.iter().map(|root| root.to_str().unwrap()).collect();
        for _ in 0..1500 {
            let agent = server.agent_record(agent_id).await;
            let drives = server
                .browser()
                .get(&format!("/api/agents/{agent_id}/drives"))
                .await;
            if agent["online"] == true
                && agent["allowed_library_roots"] == json!(wanted)
                && drives
                    .body
                    .as_array()
                    .is_some_and(|drives| !drives.is_empty())
            {
                return Self { stop, task };
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the Agent never connected and reported its roots and Drive");
    }

    /// None at all, in the place of one that is away.
    pub(crate) fn none() -> Self {
        Self {
            stop: watch::channel(false).0,
            task: tokio::spawn(async { Ended::Shutdown }),
        }
    }

    pub(crate) async fn stop(self) {
        self.stop.send_replace(true);
        assert_eq!(self.task.await.unwrap(), Ended::Shutdown);
    }

    /// [`stop`](Self::stop) it where it is, to put another in its place.
    async fn halt(&mut self) {
        self.stop.send_replace(true);
        assert_eq!((&mut self.task).await.unwrap(), Ended::Shutdown);
    }
}

/// Between the real Agent and the server, passing every message on. Once
/// [`armed`](Self::arm), it cuts the next connection that hands out a job
/// with a `move` or a `place_copy`, as a network failing would: the Agent's
/// progress for the first of those never reaches the server, and both sides of the connection
/// are dropped without a close. Connections after that wait until it is
/// [`reopen`](Self::reopen)ed, then pass everything.
pub(crate) struct Proxy {
    pub(crate) address: SocketAddr,
    armed: Arc<AtomicBool>,
    /// How many connections it has cut.
    cut: watch::Receiver<u32>,
    /// How many of those [`has_cut`](Self::has_cut) has seen.
    seen: u32,
    open: Arc<watch::Sender<bool>>,
    /// Whether a connection has waited since the last cut.
    waiting: Arc<watch::Sender<bool>>,
}

impl Proxy {
    async fn start(server: SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let armed = Arc::new(AtomicBool::new(false));
        let (cuts, cut) = watch::channel(0);
        let cuts = Arc::new(cuts);
        let open = Arc::new(watch::channel(true).0);
        let waiting = Arc::new(watch::channel(false).0);
        tokio::spawn({
            let armed = armed.clone();
            let open = open.clone();
            let waiting = waiting.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    tokio::spawn(Self::relay(
                        stream,
                        server,
                        armed.clone(),
                        cuts.clone(),
                        open.clone(),
                        waiting.clone(),
                    ));
                }
            }
        });
        Self {
            address,
            armed,
            cut,
            seen: 0,
            open,
            waiting,
        }
    }

    /// Let the connections waiting since the cut through.
    pub(crate) fn reopen(&self) {
        self.open.send_replace(true);
    }

    pub(crate) fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    /// Once it has cut a connection since this last returned.
    pub(crate) async fn has_cut(&mut self) {
        let seen = self.seen;
        self.seen = *self.cut.wait_for(|cut| *cut > seen).await.unwrap();
    }

    /// Once the Agent it [cut off](Self::has_cut) is done with the files: it
    /// connects again only when the job it was in has stopped, which it goes
    /// on with for a moment after the cut (#1256).
    pub(crate) async fn has_agent_waiting(&self) {
        let mut waiting = self.waiting.subscribe();
        waiting.wait_for(|waiting| *waiting).await.unwrap();
    }

    async fn relay(
        stream: tokio::net::TcpStream,
        server: SocketAddr,
        armed: Arc<AtomicBool>,
        cuts: Arc<watch::Sender<u32>>,
        open: Arc<watch::Sender<bool>>,
        waiting: Arc<watch::Sender<bool>>,
    ) {
        if !*open.borrow() {
            waiting.send_replace(true);
        }
        if open.subscribe().wait_for(|open| *open).await.is_err() {
            return;
        }
        let mut authorization = None;
        let Ok(agent) =
            tokio_tungstenite::accept_hdr_async(stream, |request: &Request, upgrade: Upgrade| {
                authorization = request.headers().get(AUTHORIZATION).cloned();
                Ok(upgrade)
            })
            .await
        else {
            return;
        };
        let mut request = format!("ws://{server}{}", discurator_protocol::PATH)
            .into_client_request()
            .unwrap();
        if let Some(authorization) = authorization {
            request.headers_mut().insert(AUTHORIZATION, authorization);
        }
        let Ok((upstream, _)) = tokio_tungstenite::connect_async(request).await else {
            return;
        };
        let (mut to_agent, mut from_agent) = agent.split();
        let (mut to_server, mut from_server) = upstream.split();
        // The operation whose progress is the cut, once a job has a move.
        let mut cut_at: Option<(JobId, u32)> = None;
        loop {
            tokio::select! {
                message = from_server.next() => {
                    let Some(Ok(message)) = message else { return };
                    if let Message::Text(text) = &message
                        && armed.load(Ordering::SeqCst)
                        && let Ok(ServerMessage::Job(job)) = serde_json::from_str(text)
                        && let Some(first) = job
                            .operations
                            .iter()
                            .position(|operation| {
                                matches!(
                                    operation,
                                    Operation::Move { .. } | Operation::PlaceCopy { .. }
                                )
                            })
                    {
                        cut_at = Some((job.job_id, first as u32));
                    }
                    if to_agent.send(message).await.is_err() {
                        return;
                    }
                }
                message = from_agent.next() => {
                    let Some(Ok(message)) = message else { return };
                    if let Message::Text(text) = &message
                        && let Ok(AgentMessage::JobProgress(progress)) = serde_json::from_str(text)
                        && cut_at == Some((progress.job_id, progress.operation))
                    {
                        armed.store(false, Ordering::SeqCst);
                        waiting.send_replace(false);
                        open.send_replace(false);
                        cuts.send_modify(|cut| *cut += 1);
                        // Dropping every half closes both sockets.
                        return;
                    }
                    if to_server.send(message).await.is_err() {
                        return;
                    }
                }
            }
        }
    }
}

fn id(value: &Value) -> i64 {
    value["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("no id in {value}"))
}

fn status(response: Response, status: StatusCode) -> Value {
    assert_eq!(response.status, status, "{}", response.body);
    response.body
}

/// A Release with two Media (two Tracks, then one), and a Copy of it.
pub(crate) struct Catalogue {
    pub(crate) release_id: i64,
    pub(crate) discs: [i64; 2],
    tracks: [Vec<i64>; 2],
}

pub(crate) async fn catalogue(browser: &mut Browser, title: &str) -> Catalogue {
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
    let tracks = |medium: usize| -> Vec<i64> {
        release["media"][medium]["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(id)
            .collect()
    };
    Catalogue {
        release_id: id(&release),
        discs: [id(&copy["discs"][0]), id(&copy["discs"][1])],
        tracks: [tracks(0), tracks(1)],
    }
}

/// A household with an Agent hosting libraries and ripping, connected as
/// the real Agent, with a library at each of `roots`.
pub(crate) struct World {
    pub(crate) server: Server,
    pub(crate) browser: Browser,
    pub(crate) agent_id: i64,
    pub(crate) token: String,
    pub(crate) agent: RealAgent,
    /// Between the Agent and the server, if it connects through one.
    pub(crate) proxy: Option<Proxy>,
    pub(crate) libraries: Vec<(i64, PathBuf)>,
    /// Removed when the test ends.
    pub(crate) scratch: Scratch,
    _turn: tokio::sync::SemaphorePermit<'static>,
}

async fn world(pool: &PgPool, name: &str, roots: &[&str]) -> World {
    world_with(pool, name, roots, false).await
}

/// [`world`], with the Agent connecting through a [`Proxy`] if `proxied`.
pub(crate) async fn world_with(pool: &PgPool, name: &str, roots: &[&str], proxied: bool) -> World {
    world_spooling(pool, name, roots, proxied, 1 << 30).await
}

/// [`world_with`], with a Transfer spool of `spool_bytes`.
pub(crate) async fn world_spooling(
    pool: &PgPool,
    name: &str,
    roots: &[&str],
    proxied: bool,
    spool_bytes: u64,
) -> World {
    let turn = support::turn().await;
    let scratch = Scratch::new(name);
    let data = scratch.path("data");
    let server = Server::start_configured(
        pool,
        Heartbeat::default(),
        OffsetList::default(),
        |state: &mut AppState| {
            state.images = Store::open(Some(&data), 1 << 20).unwrap();
            state.transfer_spool =
                discurator_server::transfers::Spool::open(Some(&data), spool_bytes).unwrap();
        },
    )
    .await;
    let mut browser = server.browser();
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: "shelf".to_owned(),
            can_rip: true,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let roots: Vec<PathBuf> = roots
        .iter()
        .map(|root| {
            let path = scratch.path(root);
            std::fs::create_dir_all(&path).unwrap();
            path
        })
        .collect();
    let token = token.into_string();
    let proxy = if proxied {
        Some(Proxy::start(server.address).await)
    } else {
        None
    };
    let address = proxy
        .as_ref()
        .map_or(server.address, |proxy: &Proxy| proxy.address);
    let real = RealAgent::start_at(&server, address, agent.id, &token, &roots).await;
    let mut libraries = Vec::new();
    for root in roots {
        let library = status(
            browser
                .post(
                    "/api/media-libraries",
                    Some(json!({
                        "name": format!("Library {}", next()),
                        "agent_id": agent.id,
                        "root_path": root.to_str().unwrap(),
                    })),
                )
                .await,
            StatusCode::CREATED,
        );
        libraries.push((id(&library), root));
    }
    World {
        server,
        browser,
        agent_id: agent.id,
        token,
        agent: real,
        proxy,
        libraries,
        scratch,
        _turn: turn,
    }
}

fn track(number: u8, matched: bool, clean: bool) -> TrackVerification {
    TrackVerification {
        number,
        verdict: Verdict::Suspect,
        checksums: TrackChecksums {
            accuraterip_v1: 0x284f_c705,
            accuraterip_v2: 0xdc77_f9ab,
            ctdb: 0x1234_5678,
        },
        clean,
        accuraterip: if matched {
            TrackMatch::Matched {
                confidence: 7,
                offset: 0,
            }
        } else {
            TrackMatch::Absent
        },
        ctdb: TrackMatch::Absent,
    }
}

/// Stage the tracks `audio` (numbered from 1) of `disc` in the library
/// `library` (at `root`), as a Rip that comes to `verdict` would be: its
/// report.
pub(crate) fn staged(
    disc: i64,
    library: &(i64, PathBuf),
    audio: &[&[u8]],
    verdict: Verdict,
) -> RipReport {
    let files: Vec<(Vec<u8>, Sha256)> = audio
        .iter()
        .map(|audio| (flac(audio), sha256(audio)))
        .collect();
    staged_files(disc, library, &files, verdict)
}

/// [`staged`], with whole FLAC files and their audio hashes.
fn staged_files(
    disc: i64,
    (library, root): &(i64, PathBuf),
    files: &[(Vec<u8>, Sha256)],
    verdict: Verdict,
) -> RipReport {
    let name = format!("rip-{}", next());
    let folder = root.join(STAGING_FOLDER).join(&name);
    std::fs::create_dir_all(&folder).unwrap();
    let mut tracks = Vec::new();
    for (i, (bytes, audio)) in files.iter().enumerate() {
        let file = format!("{:02}.flac", i + 1);
        std::fs::write(folder.join(&file), bytes).unwrap();
        tracks.push(StagedTrack {
            number: i as u8 + 1,
            file,
            hashes: FileHashes {
                size: bytes.len() as u64,
                sha256: sha256(bytes),
                audio_sha256: Some(*audio),
                format: None,
                audio_bytes: None,
            },
        });
    }
    // The cue sheet and log an Agent stages beside the tracks.
    let extras = ["rip.cue", "rip.log"]
        .into_iter()
        .map(|file| {
            let bytes = format!("{file} of {name}\n").into_bytes();
            std::fs::write(folder.join(file), &bytes).unwrap();
            StagedExtra {
                file: file.to_owned(),
                hashes: FileHashes {
                    size: bytes.len() as u64,
                    sha256: sha256(&bytes),
                    audio_sha256: None,
                    format: None,
                    audio_bytes: None,
                },
            }
        })
        .collect();
    let matched = verdict == Verdict::Accurate;
    let verification = RipVerification::new(
        if matched {
            Lookup::Found
        } else {
            Lookup::NotFound
        },
        Lookup::NotFound,
        (1..=files.len() as u8)
            .map(|number| track(number, matched, verdict != Verdict::Suspect))
            .collect(),
    );
    assert_eq!(verification.verdict, verdict);
    RipReport {
        disc_id: disc,
        drive: DriveTarget::new(SR0),
        read_offset: 6,
        verification,
        log: "Discurator rip log\n".to_owned(),
        staged: Some(StagedFiles {
            media_library_id: *library,
            folder: folder.to_str().unwrap().to_owned(),
            tracks,
            extras,
        }),
        spooled: None,
        read_rates: Vec::new(),
    }
}

impl World {
    /// Record `report` as the Agent's socket does, finishing it if it can
    /// finish by itself: the Rip's id.
    pub(crate) async fn rip(&self, report: &RipReport) -> i64 {
        self.ripped(report).await.0
    }

    /// [`rip`](Self::rip) a Rip that finishes by itself: its id, and the
    /// job that finishes it. The job is the one planned, not read back from
    /// the Rip, whose `staged.job_id` is gone once the Agent has ended the
    /// job, which a small job can be by then on a loaded machine (#339).
    async fn rip_finishing(&self, report: &RipReport) -> (i64, i64) {
        let (rip, finishing) = self.ripped(report).await;
        (
            rip,
            finishing.expect("the Rip didn't finish by itself").job_id,
        )
    }

    async fn ripped(&self, report: &RipReport) -> (i64, Option<finish::Finishing>) {
        let recorded = rips::record(&self.server.state.db, self.agent_id, report)
            .await
            .unwrap();
        let finishing =
            finish::finish_staged(&self.server.state, recorded.rip_id, recorded.verdict).await;
        (recorded.rip_id, finishing)
    }

    /// Stop the Agent, so the jobs planned until [`reconnect`](Self::reconnect)
    /// wait, queued. What the server says of a job that hasn't ended (a
    /// Rip's `staged.job_id`) can then be read before the Agent ends it,
    /// which a small job can on a loaded machine (#315).
    async fn disconnect(&mut self) {
        self.agent.halt().await;
    }

    /// Start the Agent again after [`disconnect`](Self::disconnect), with
    /// every library's root.
    async fn reconnect(&mut self) {
        let roots: Vec<PathBuf> = self
            .libraries
            .iter()
            .map(|(_, root)| root.clone())
            .collect();
        self.agent = RealAgent::start(&self.server, self.agent_id, &self.token, &roots).await;
    }

    pub(crate) async fn get(&mut self, uri: &str) -> Value {
        status(self.browser.get(uri).await, StatusCode::OK)
    }

    /// The job, once it has finished.
    pub(crate) async fn finished(&mut self, job_id: i64) -> Value {
        for _ in 0..6000 {
            let job = self.get(&format!("/api/jobs/{job_id}")).await;
            if matches!(
                job["state"].as_str(),
                Some("succeeded" | "failed" | "cancelled")
            ) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("job {job_id} never finished");
    }

    /// Wait until no job of the Agent's is planned, queued or running, and
    /// the follow-ups of the ended ones (covers) have been planned too.
    pub(crate) async fn settle(&mut self) {
        let mut quiet = 0;
        for _ in 0..6000 {
            let page = self
                .get(&format!("/api/jobs?agent_id={}&limit=200", self.agent_id))
                .await;
            let busy = page["jobs"].as_array().unwrap().iter().any(|job| {
                matches!(
                    job["state"].as_str(),
                    Some("planned" | "queued" | "running")
                )
            });
            quiet = if busy { 0 } else { quiet + 1 };
            if quiet == 10 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the Agent's jobs never settled");
    }

    /// The Release's first Holding, once `wanted` holds for it and no job
    /// is pending on it: for what follow-up jobs (covers) write.
    async fn holding_when(&mut self, release_id: i64, wanted: impl Fn(&Value) -> bool) -> Value {
        let mut last = Value::Null;
        for _ in 0..3000 {
            if let Some(holding) = self.holdings(release_id).await.into_iter().next() {
                if wanted(&holding) && holding["pending_job_ids"] == json!([]) {
                    return holding;
                }
                last = holding;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the Holding never got there: {last}");
    }

    async fn rip_json(&mut self, rip_id: i64) -> Value {
        self.get(&format!("/api/rips/{rip_id}")).await
    }

    /// Save the Release `release_id` as it is, but with the Track titled
    /// `from` titled `to`, and with `notes`.
    pub(crate) async fn retitle(
        &mut self,
        release_id: i64,
        from: &str,
        to: &str,
        notes: Option<&str>,
    ) {
        let release = self.get(&format!("/api/releases/{release_id}")).await;
        let media: Vec<Value> = release["media"]
            .as_array()
            .unwrap()
            .iter()
            .map(|medium| {
                json!({
                    "id": medium["id"],
                    "position": medium["position"],
                    "tracks": medium["tracks"].as_array().unwrap().iter().map(|track| json!({
                        "id": track["id"],
                        "position": track["position"],
                        "title": {"original": if track["title"]["original"] == from {
                            to
                        } else {
                            track["title"]["original"].as_str().unwrap()
                        }},
                    })).collect::<Vec<_>>(),
                })
            })
            .collect();
        let response = self
            .browser
            .put(
                &format!("/api/releases/{release_id}"),
                json!({
                    "title": {"original": release["title"]["original"]},
                    "artist_credit": {"entries": [
                        {"artist_id": release["artist_credit"]["entries"][0]["artist"]["id"]}]},
                    "date": release["date"],
                    "notes": notes,
                    "media": media,
                }),
            )
            .await;
        status(response, StatusCode::OK);
    }

    /// The Agent's `holding_retag` jobs, newest first, with their plans.
    async fn retags(&mut self) -> Vec<Value> {
        let page = self
            .get(&format!(
                "/api/jobs?agent_id={}&kind=holding_retag&limit=200",
                self.agent_id
            ))
            .await;
        let mut jobs = Vec::new();
        for job in page["jobs"].as_array().unwrap() {
            jobs.push(self.get(&format!("/api/jobs/{}", job["id"])).await);
        }
        jobs
    }

    pub(crate) async fn holdings(&mut self, release_id: i64) -> Vec<Value> {
        self.get(&format!("/api/releases/{release_id}/holdings"))
            .await
            .as_array()
            .unwrap()
            .clone()
    }

    pub(crate) async fn finish(&mut self, rip_id: i64, how: Value) -> Response {
        self.browser
            .post(&format!("/api/rips/{rip_id}/finish"), Some(how))
            .await
    }

    /// Every file under `root`, relative to it, sorted, with the trash
    /// apart.
    pub(crate) fn tree(root: &Path) -> (Vec<String>, Vec<String>) {
        fn walk(dir: &Path, base: &Path, into: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, base, into);
                } else {
                    into.push(
                        path.strip_prefix(base)
                            .unwrap()
                            .to_str()
                            .unwrap()
                            .to_owned(),
                    );
                }
            }
        }
        let mut files = Vec::new();
        walk(root, root, &mut files);
        files.sort();
        files
            .into_iter()
            .partition(|file| !file.starts_with(".discurator-trash/"))
    }

    /// The database says what each library's disk has: every file a
    /// Holding of `releases` or a staged Rip of `rips` has is there with
    /// its hashes, and every file outside the trash is one of them. The
    /// files outside the trash.
    async fn consistent(&mut self, releases: &[i64], rips: &[i64]) -> Vec<Vec<String>> {
        let mut holdings = Vec::new();
        for &release_id in releases {
            holdings.extend(self.holdings(release_id).await);
        }
        let mut trees = Vec::new();
        for (library_id, root) in self.libraries.clone() {
            let mut known = BTreeSet::new();
            for holding in holdings
                .iter()
                .filter(|holding| holding["media_library_id"] == library_id)
            {
                for file in holding["files"].as_array().unwrap() {
                    let path = file["path"].as_str().unwrap();
                    let bytes = std::fs::read(root.join(path))
                        .unwrap_or_else(|_| panic!("{path} is recorded, and not on disk"));
                    assert_eq!(file["sha256"], sha256(&bytes).to_string(), "{path}");
                    assert_eq!(file["size"], bytes.len(), "{path}");
                    known.insert(path.to_owned());
                }
            }
            for &rip_id in rips {
                // The extras (cue sheet, log) not trashed yet, even once
                // its tracks are all in a Holding: a finish cut off before
                // its trashes leaves them in the staging folder, and the
                // Rip still lists them, for a retry to trash (#340).
                let extras = sqlx::query!(
                    r#"SELECT e->>'path' AS "path!", e->>'sha256' AS "sha256!"
                       FROM rips r, jsonb_array_elements(r.staged_extras) e
                       WHERE r.id = $1
                         AND EXISTS (SELECT 1 FROM library_files f
                                     WHERE f.rip_id = r.id AND f.media_library_id = $2)"#,
                    rip_id,
                    library_id
                )
                .fetch_all(&self.server.state.db)
                .await
                .unwrap();
                for extra in extras {
                    let bytes = std::fs::read(root.join(&extra.path))
                        .unwrap_or_else(|_| panic!("{} is recorded, and not on disk", extra.path));
                    assert_eq!(extra.sha256, sha256(&bytes).to_string(), "{}", extra.path);
                    known.insert(extra.path);
                }
                let rip = self.rip_json(rip_id).await;
                if rip["staged"]["media_library_id"] != library_id {
                    continue;
                }
                let folder = rip["staged"]["folder"].as_str().unwrap();
                for entry in std::fs::read_dir(root.join(folder)).unwrap() {
                    let name = entry.unwrap().file_name();
                    known.insert(format!("{folder}/{}", name.to_str().unwrap()));
                }
                let staged = sqlx::query!(
                    "SELECT path, sha256 FROM library_files
                     WHERE rip_id = $1 AND holding_id IS NULL",
                    rip_id
                )
                .fetch_all(&self.server.state.db)
                .await
                .unwrap();
                assert_eq!(
                    staged.len() as u64,
                    rip["staged"]["tracks"].as_u64().unwrap()
                );
                for file in staged {
                    let bytes = std::fs::read(root.join(&file.path)).unwrap();
                    assert_eq!(file.sha256, sha256(&bytes).to_string(), "{}", file.path);
                }
            }
            let (files, _) = Self::tree(&root);
            assert_eq!(
                files.iter().cloned().collect::<BTreeSet<_>>(),
                known,
                "the files in {} aren't the ones recorded",
                root.display()
            );
            trees.push(files);
        }
        trees
    }
}

/// The values of the Vorbis comment `name` in the FLAC file at `path`.
/// The FLAC files of a trash listing, without the staged cue sheets and
/// logs that finishing and discarding trash too.
fn flacs(trash: Vec<String>) -> Vec<String> {
    trash
        .into_iter()
        .filter(|file| file.ends_with(".flac"))
        .collect()
}

fn comments(path: &Path, name: &str) -> Vec<String> {
    let bytes = std::fs::read(path).unwrap();
    assert!(bytes.starts_with(b"fLaC"));
    let u32le = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap()) as usize;
    let mut at = 4;
    let mut values = Vec::new();
    loop {
        let (last, kind) = (bytes[at] & 0x80 != 0, bytes[at] & 0x7f);
        let length = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
        let block = at + 4;
        if kind == 4 {
            let mut p = block + 4 + u32le(block);
            let count = u32le(p);
            p += 4;
            for _ in 0..count {
                let size = u32le(p);
                let comment = std::str::from_utf8(&bytes[p + 4..p + 4 + size]).unwrap();
                if let Some((key, value)) = comment.split_once('=')
                    && key.eq_ignore_ascii_case(name)
                {
                    values.push(value.to_owned());
                }
                p += 4 + size;
            }
        }
        at = block + length;
        if last {
            return values;
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn accurate_rips_finish_by_themselves_into_one_new_holding(pool: PgPool) {
    let mut world = world(&pool, "new", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let mut events = world.server.events().await;

    // With the Agent away, the job finishing the Rip waits, so the Rip
    // still says which it is when it is read.
    world.disconnect().await;
    let first = world
        .rip(&staged(
            catalogue.discs[0],
            &library,
            &[b"\xff\xf8morning", b"\xff\xf8noon"],
            Verdict::Accurate,
        ))
        .await;
    // Planned at once: the Rip says which job is finishing it.
    let rip = world.rip_json(first).await;
    let job_id = rip["staged"]["job_id"]
        .as_i64()
        .expect("a job finishing it");
    assert_eq!(rip["staged"]["media_library_id"], library.0);
    assert_eq!(rip["staged"]["tracks"], 2);
    world.reconnect().await;
    let job = world.finished(job_id).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "finish_rip");
    world.settle().await;
    let mut seen = BTreeSet::new();
    while !(seen.contains("holdings_changed") && seen.contains("rip_changed")) {
        let (_, event) = events.next_event().await;
        seen.insert(event["type"].as_str().unwrap().to_owned());
    }

    let second = world
        .rip(&staged(
            catalogue.discs[1],
            &library,
            &[b"\xff\xf8dusk"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;

    // Both Discs in one Holding, named by the library's default patterns.
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings.len(), 1, "{holdings:?}");
    let holding = &holdings[0];
    assert_eq!(
        holding["folder"],
        "The Example Ensemble/2004 - Field Recordings"
    );
    assert_eq!(holding["number"], 1);
    assert_eq!(holding["newer_rip_id"], Value::Null);
    let files: Vec<(&str, i64, i64)> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["track_id"].as_i64().unwrap(),
                file["rip_id"].as_i64().unwrap(),
            )
        })
        .collect();
    let folder = "The Example Ensemble/2004 - Field Recordings";
    assert_eq!(
        files,
        [
            (
                &*format!("{folder}/CD1/01 - Morning.flac"),
                catalogue.tracks[0][0],
                first
            ),
            (
                &*format!("{folder}/CD1/02 - Noon.flac"),
                catalogue.tracks[0][1],
                first
            ),
            (
                &*format!("{folder}/CD2/01 - Dusk.flac"),
                catalogue.tracks[1][0],
                second
            ),
        ]
    );
    // Tagged from the Release, with the audio as ripped.
    let root = &library.1;
    let noon = root.join(format!("{folder}/CD1/02 - Noon.flac"));
    assert_eq!(comments(&noon, "TITLE"), ["Noon"]);
    assert_eq!(comments(&noon, "ALBUM"), ["Field Recordings"]);
    assert_eq!(comments(&noon, "TRACKNUMBER"), ["2"]);
    assert_eq!(comments(&noon, "DISCNUMBER"), ["1"]);
    assert!(std::fs::read(&noon).unwrap().ends_with(b"\xff\xf8noon"));
    assert_eq!(
        holding["files"][1]["audio_sha256"],
        sha256(b"\xff\xf8noon").to_string()
    );

    // The staging folders are gone, and the Rips aren't staged any more.
    let trees = world
        .consistent(&[catalogue.release_id], &[first, second])
        .await;
    assert!(
        trees[0]
            .iter()
            .all(|file| !file.starts_with(STAGING_FOLDER)),
        "{trees:?}"
    );
    assert_eq!(world.rip_json(first).await["staged"], Value::Null);
    assert_eq!(world.rip_json(second).await["staged"], Value::Null);
    assert!(
        std::fs::read_dir(root.join(STAGING_FOLDER))
            .unwrap()
            .next()
            .is_none()
    );
    // Their cue sheets and logs went to the trash.
    let mut trashed = Vec::new();
    let mut folders = vec![root.join(".discurator-trash")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                trashed.push(path.file_name().unwrap().to_str().unwrap().to_owned());
            }
        }
    }
    trashed.sort();
    assert_eq!(trashed, ["rip.cue", "rip.cue", "rip.log", "rip.log"]);
    // Finishing it again: nothing staged.
    let response = world.finish(first, json!({"outcome": "new"})).await;
    status(response, StatusCode::CONFLICT);
    // The library counts it, and can't be forgotten while it holds it.
    let shown = world
        .get(&format!("/api/media-libraries/{}", library.0))
        .await;
    assert_eq!(shown["holding_count"], 1, "{shown}");
    let listed = world.get("/api/media-libraries").await;
    assert_eq!(listed[0]["holding_count"], 1, "{listed}");
    let response = world
        .browser
        .delete(&format!("/api/media-libraries/{}", library.0))
        .await;
    status(response, StatusCode::CONFLICT);

    // Files are retagged only when their tags change (#254). The finish
    // recorded what it tagged them with, so saving notes plans nothing, and
    // retitling a Track rewrites that Track's file only.
    let holding_id = holding["id"].as_i64().unwrap();
    let digests = || async {
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT tags_sha256 FROM library_files WHERE holding_id = $1 ORDER BY path",
        )
        .bind(holding_id)
        .fetch_all(&pool)
        .await
        .unwrap()
    };
    let tagged = digests().await;
    assert!(tagged.iter().all(Option::is_some), "{tagged:?}");
    let shas = |holding: &Value| -> Vec<Value> {
        holding["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["sha256"].clone())
            .collect()
    };
    let before = shas(holding);
    world
        .retitle(catalogue.release_id, "Noon", "Noon", Some("Notes"))
        .await;
    world
        .retitle(catalogue.release_id, "Noon", "Midday", Some("Notes"))
        .await;
    let holding = world
        .holding_when(catalogue.release_id, |holding| {
            shas(holding)[1] != before[1]
        })
        .await;
    world.settle().await;
    assert_eq!(comments(&noon, "TITLE"), ["Midday"]);
    let after = shas(&holding);
    assert_eq!((&after[0], &after[2]), (&before[0], &before[2]));
    let retags = world.retags().await;
    assert_eq!(retags.len(), 1, "{retags:?}");
    assert_eq!(retags[0]["operations"].as_array().unwrap().len(), 1);
    let now = digests().await;
    assert_eq!((&now[0], &now[2]), (&tagged[0], &tagged[2]));
    assert_ne!(now[1], tagged[1]);

    // A file without a record (tagged before they were kept) is written by
    // the next retag, and only it.
    sqlx::query("UPDATE library_files SET tags_sha256 = NULL WHERE holding_id = $1 AND path = $2")
        .bind(holding_id)
        .bind(format!("{folder}/CD2/01 - Dusk.flac"))
        .execute(&pool)
        .await
        .unwrap();
    world
        .retitle(catalogue.release_id, "Midday", "Midday", Some("More notes"))
        .await;
    let holding = world
        .holding_when(catalogue.release_id, |holding| {
            shas(holding)[2] != before[2]
        })
        .await;
    world.settle().await;
    assert_eq!(shas(&holding)[..2], after[..2]);
    let retags = world.retags().await;
    assert_eq!(retags.len(), 2, "{retags:?}");
    assert_eq!(retags[0]["operations"].as_array().unwrap().len(), 1);
    let recorded = digests().await;
    assert_eq!(recorded[2], tagged[2]);
    world
        .consistent(&[catalogue.release_id], &[first, second])
        .await;

    // A file a check finds changed outside Discurator loses its record.
    let morning = root.join(format!("{folder}/CD1/01 - Morning.flac"));
    let original = std::fs::read(&morning).unwrap();
    let mut bytes = original.clone();
    let at = bytes
        .windows(13)
        .position(|window| window == b"TITLE=Morning")
        .unwrap();
    bytes[at + 7] = b'0';
    std::fs::write(&morning, bytes).unwrap();
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/verify"), None)
        .await;
    let verifying = status(response, StatusCode::ACCEPTED);
    let job = world.finished(verifying["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let checked = digests().await;
    assert_eq!(checked[0], None);
    assert_eq!(checked[1..], recorded[1..]);

    // Its tags differ now (the file has no record), and fixing them
    // rewrites that file (#499): put back as the server knows it, as the
    // plan expects.
    std::fs::write(&morning, &original).unwrap();
    let tags_differ = |holding: &Value| holding["tags_differ"].as_bool().unwrap();
    assert!(tags_differ(&world.holdings(catalogue.release_id).await[0]));
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
        .await;
    let fixing = status(response, StatusCode::ACCEPTED);
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    assert_eq!(comments(&morning, "TITLE"), ["Morning"]);
    assert!(!tags_differ(&world.holdings(catalogue.release_id).await[0]));
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
        .await;
    status(response, StatusCode::CONFLICT);

    // A field the files never had, as after an upgrade that writes more: the
    // tags differ, nothing rewrites them by itself, and fixing them writes
    // it into every file.
    sqlx::query("UPDATE releases SET release_type = 'album' WHERE id = $1")
        .bind(catalogue.release_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(tags_differ(&world.holdings(catalogue.release_id).await[0]));
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
        .await;
    let fixing = status(response, StatusCode::ACCEPTED);
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["operations"].as_array().unwrap().len(), 3, "{job}");
    world.settle().await;
    assert_eq!(comments(&morning, "RELEASETYPE"), ["album"]);
    assert_eq!(comments(&noon, "RELEASETYPE"), ["album"]);
    assert!(!tags_differ(&world.holdings(catalogue.release_id).await[0]));

    // Two Labels, genres, ISRCs, a release status and an Original date
    // (#870): the tags differ, and fixing them writes every one, a comment
    // each.
    sqlx::query(
        "INSERT INTO release_labels (release_id, position, label, catalogue_number) \
         VALUES ($1, 1, 'Example Records', 'EX-001'), ($1, 2, 'Other Label', 'OT-002')",
    )
    .bind(catalogue.release_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "UPDATE releases SET genres = '{Ambient,Field Recording}', status = 'official', \
         original_date = '1999-03' WHERE id = $1",
    )
    .bind(catalogue.release_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE tracks SET isrcs = '{XXA000400001,XXA000400002}' WHERE id = $1")
        .bind(catalogue.tracks[0][0])
        .execute(&pool)
        .await
        .unwrap();
    assert!(tags_differ(&world.holdings(catalogue.release_id).await[0]));
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
        .await;
    let fixing = status(response, StatusCode::ACCEPTED);
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    assert_eq!(
        comments(&morning, "LABEL"),
        ["Example Records", "Other Label"]
    );
    assert_eq!(comments(&morning, "CATALOGNUMBER"), ["EX-001", "OT-002"]);
    assert_eq!(comments(&morning, "GENRE"), ["Ambient", "Field Recording"]);
    assert_eq!(comments(&morning, "ISRC"), ["XXA000400001", "XXA000400002"]);
    assert_eq!(comments(&noon, "ISRC"), Vec::<String>::new());
    assert_eq!(comments(&morning, "RELEASESTATUS"), ["official"]);
    assert_eq!(comments(&morning, "ORIGINALDATE"), ["1999-03"]);
    assert_eq!(comments(&morning, "ORIGINALYEAR"), ["1999"]);
    assert!(!tags_differ(&world.holdings(catalogue.release_id).await[0]));
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn replacing_trashes_the_old_files_and_marks_other_libraries(pool: PgPool) {
    let mut world = world(&pool, "replace", &["lossless", "mirror"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let (here, there) = (world.libraries[0].clone(), world.libraries[1].clone());
    let disc = catalogue.discs[0];
    let old_audio: [&[u8]; 2] = [b"\xff\xf8old morning", b"\xff\xf8old noon"];
    let new_audio: [&[u8]; 2] = [b"\xff\xf8new morning", b"\xff\xf8new noon"];

    let old = world
        .rip(&staged(disc, &here, &old_audio, Verdict::Accurate))
        .await;
    world.settle().await;
    let mirrored = world
        .rip(&staged(disc, &there, &old_audio, Verdict::Accurate))
        .await;
    world.settle().await;
    let holdings = world.holdings(catalogue.release_id).await;
    let holding_here = id(&holdings[0]);
    let holding_there = id(&holdings[1]);
    assert_eq!(holdings[0]["media_library_id"], here.0);

    // The Disc's Medium is in the Holding already: an Accurate Rip of it
    // waits for a User, staged.
    let new = world
        .rip(&staged(disc, &here, &new_audio, Verdict::Accurate))
        .await;
    let rip = world.rip_json(new).await;
    assert_eq!(rip["staged"]["job_id"], Value::Null, "{rip}");
    assert_eq!(rip["staged"]["tracks"], 2);
    let response = world.finish(new, json!({"outcome": "new"})).await;
    let error = status(response, StatusCode::CONFLICT);
    assert!(
        error["message"].as_str().unwrap().contains("replace"),
        "{error}"
    );
    // A Holding that isn't the Release's in this library can't be replaced.
    let response = world
        .finish(
            new,
            json!({"outcome": "replace", "holding_id": holding_there}),
        )
        .await;
    status(response, StatusCode::NOT_FOUND);

    let response = world
        .finish(
            new,
            json!({"outcome": "replace", "holding_id": holding_here}),
        )
        .await;
    let finishing = status(response, StatusCode::ACCEPTED);
    assert_eq!(finishing["holding_id"], holding_here);
    assert_eq!(finishing["outcome"], "replace");
    // One finish at a time.
    let response = world.finish(new, json!({"outcome": "alongside"})).await;
    status(response, StatusCode::CONFLICT);
    let job = world.finished(finishing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;

    // The new files are where the old ones were; the old ones are in the
    // trash, as they were.
    let folder = "The Example Ensemble/2004 - Field Recordings";
    let morning = format!("{folder}/CD1/01 - Morning.flac");
    assert!(
        std::fs::read(here.1.join(&morning))
            .unwrap()
            .ends_with(new_audio[0])
    );
    let (_, trash) = World::tree(&here.1);
    let trash = flacs(trash);
    assert_eq!(trash.len(), 2, "{trash:?}");
    assert!(
        trash.iter().any(|file| file.ends_with(&morning)),
        "{trash:?}"
    );
    let trashed = trash.iter().find(|file| file.ends_with(&morning)).unwrap();
    assert!(
        std::fs::read(here.1.join(trashed))
            .unwrap()
            .ends_with(old_audio[0])
    );

    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings.len(), 2);
    let (mine, theirs) = (&holdings[0], &holdings[1]);
    assert!(
        mine["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["rip_id"] == new),
        "{mine}"
    );
    assert_eq!(mine["newer_rip_id"], Value::Null);
    // The other library's Holding has the Medium from the older Rip.
    assert_eq!(theirs["newer_rip_id"], new);
    assert!(
        theirs["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|file| file["rip_id"] == mirrored)
    );
    // The old Rip stays in history.
    world.rip_json(old).await;
    world
        .consistent(&[catalogue.release_id], &[old, mirrored, new])
        .await;

    // Replacing it there too clears the mark.
    let again = world
        .rip(&staged(disc, &there, &new_audio, Verdict::Secure))
        .await;
    let response = world
        .finish(
            again,
            json!({"outcome": "replace", "holding_id": holding_there}),
        )
        .await;
    status(response, StatusCode::ACCEPTED);
    world.settle().await;
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings[1]["newer_rip_id"], Value::Null);
    // and marks this library's, whose files are now from an older Rip.
    assert_eq!(holdings[0]["newer_rip_id"], again);
    world.consistent(&[catalogue.release_id], &[again]).await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn alongside_is_another_holding_told_apart_by_its_number(pool: PgPool) {
    let mut world = world(&pool, "alongside", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let disc = catalogue.discs[1];

    let first = world
        .rip(&staged(disc, &library, &[b"\xff\xf8a"], Verdict::Accurate))
        .await;
    world.settle().await;
    let second = world
        .rip(&staged(disc, &library, &[b"\xff\xf8b"], Verdict::Secure))
        .await;
    let response = world.finish(second, json!({"outcome": "alongside"})).await;
    let finishing = status(response, StatusCode::ACCEPTED);
    assert_eq!(finishing["outcome"], "alongside");
    world.settle().await;

    let holdings = world.holdings(catalogue.release_id).await;
    let folders: Vec<(&str, u64)> = holdings
        .iter()
        .map(|holding| {
            (
                holding["folder"].as_str().unwrap(),
                holding["number"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        folders,
        [
            ("The Example Ensemble/2004 - Field Recordings", 1),
            ("The Example Ensemble/2004 - Field Recordings [2]", 2),
        ]
    );
    assert_eq!(id(&holdings[1]), finishing["holding_id"].as_i64().unwrap());
    assert_eq!(
        holdings[1]["files"][0]["path"],
        "The Example Ensemble/2004 - Field Recordings [2]/CD2/01 - Dusk.flac"
    );
    // Neither marks the other: alongside isn't a replacement.
    assert!(
        holdings
            .iter()
            .all(|holding| holding["newer_rip_id"].is_null())
    );

    // Another Release that renders to the same folder gets the next free
    // number in the library.
    let other = catalogue_again(&mut world.browser).await;
    let third = world
        .rip(&staged(
            other.discs[1],
            &library,
            &[b"\xff\xf8c"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    let holdings = world.holdings(other.release_id).await;
    assert_eq!(
        holdings[0]["folder"],
        "The Example Ensemble/2004 - Field Recordings [3]"
    );
    assert_eq!(holdings[0]["number"], 3);
    world
        .consistent(
            &[catalogue.release_id, other.release_id],
            &[first, second, third],
        )
        .await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn removing_a_holding_trashes_its_files_and_forgets_it(pool: PgPool) {
    let mut world = world(&pool, "remove", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let morning: &[u8] = b"\xff\xf8morning";
    let first = world
        .rip(&staged(
            catalogue.discs[0],
            &library,
            &[morning, b"\xff\xf8noon"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    let second = world
        .rip(&staged(
            catalogue.discs[1],
            &library,
            &[b"\xff\xf8dusk"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    // Another Release whose folder is beside it, under the same artist's.
    let other = catalogue_again(&mut world.browser).await;
    let third = world
        .rip(&staged(
            other.discs[1],
            &library,
            &[b"\xff\xf8other"],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    let holding = world.holdings(catalogue.release_id).await.remove(0);
    let holding_id = id(&holding);
    assert_eq!(holding["files"].as_array().unwrap().len(), 3, "{holding}");
    let folder = "The Example Ensemble/2004 - Field Recordings";
    assert_eq!(holding["folder"], folder);

    // A job for the Holding that hasn't ended: refused until it has.
    let planned = status(
        world
            .browser
            .post(
                "/api/jobs",
                Some(
                    json!({"media_library_id": library.0, "steps": [{"op": "mkdir", "path": "x"}]}),
                ),
            )
            .await,
        StatusCode::CREATED,
    );
    sqlx::query("INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)")
        .bind(id(&planned))
        .bind(catalogue.release_id)
        .bind(holding_id)
        .execute(&pool)
        .await
        .unwrap();
    let uri = format!("/api/holdings/{holding_id}");
    let error = status(world.browser.delete(&uri).await, StatusCode::CONFLICT);
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains(&format!("Job {}", id(&planned))),
        "{error}"
    );
    status(
        world
            .browser
            .post(&format!("/api/jobs/{}/cancel", id(&planned)), None)
            .await,
        StatusCode::OK,
    );

    // With the Agent away, the removal waits, queued.
    let agent = std::mem::replace(
        &mut world.agent,
        RealAgent {
            stop: watch::channel(false).0,
            task: tokio::spawn(async { Ended::Shutdown }),
        },
    );
    agent.stop().await;
    let removing = status(world.browser.delete(&uri).await, StatusCode::ACCEPTED);
    let job_id = removing["job_id"].as_i64().unwrap();
    let pending = world.get(&uri).await;
    assert_eq!(pending["pending_job_ids"], json!([job_id]), "{pending}");
    status(world.browser.delete(&uri).await, StatusCode::CONFLICT);
    // A Holding being removed can't take a Rip's files.
    let suspect = world
        .rip(&staged(
            catalogue.discs[0],
            &library,
            &[b"\xff\xf8again", b"\xff\xf8again"],
            Verdict::Suspect,
        ))
        .await;
    let response = world
        .finish(
            suspect,
            json!({"outcome": "replace", "holding_id": holding_id}),
        )
        .await;
    let error = status(response, StatusCode::CONFLICT);
    assert!(
        error["message"].as_str().unwrap().contains("being removed"),
        "{error}"
    );

    world.agent = RealAgent::start(
        &world.server,
        world.agent_id,
        &world.token.clone(),
        std::slice::from_ref(&library.1),
    )
    .await;
    let job = world.finished(job_id).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "remove_holding");
    // Three trashes (and the planner's folders in the trash for them), then
    // the folders deepest first: each Medium's, the Holding's, the artist's
    // (kept: the other Release is in it).
    let operations: Vec<(&str, String)> = job["operations"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|operation| operation["op"] != "mkdir")
        .map(|operation| {
            let path = operation["path"].as_str().unwrap();
            let relative = path
                .strip_prefix(library.1.to_str().unwrap())
                .unwrap()
                .trim_start_matches('/');
            (operation["op"].as_str().unwrap(), relative.to_owned())
        })
        .collect();
    assert_eq!(
        operations,
        [
            ("trash", format!("{folder}/CD1/01 - Morning.flac")),
            ("trash", format!("{folder}/CD1/02 - Noon.flac")),
            ("rmdir", format!("{folder}/CD1")),
            ("trash", format!("{folder}/CD2/01 - Dusk.flac")),
            ("rmdir", format!("{folder}/CD2")),
            ("rmdir", folder.to_owned()),
            ("rmdir", "The Example Ensemble".to_owned()),
        ]
    );
    world.settle().await;
    status(world.browser.get(&uri).await, StatusCode::NOT_FOUND);
    assert_eq!(
        world.holdings(catalogue.release_id).await,
        Vec::<Value>::new()
    );
    assert!(!library.1.join(folder).exists());
    // Its files are in the trash, as they were.
    let (_, trash) = World::tree(&library.1);
    let trash = flacs(trash);
    assert_eq!(trash.len(), 3, "{trash:?}");
    for file in holding["files"].as_array().unwrap() {
        let path = file["path"].as_str().unwrap();
        let trashed = trash
            .iter()
            .find(|trashed| trashed.ends_with(&format!("/{path}")))
            .unwrap_or_else(|| panic!("{path} isn't in the trash: {trash:?}"));
        let bytes = std::fs::read(library.1.join(trashed)).unwrap();
        assert_eq!(file["sha256"], sha256(&bytes).to_string());
    }
    let trees = world
        .consistent(
            &[catalogue.release_id, other.release_id],
            &[first, second, third, suspect],
        )
        .await;
    assert!(
        trees[0]
            .iter()
            .all(|file| !file.starts_with(&format!("{folder}/"))),
        "{trees:?}"
    );

    // A file the server doesn't know keeps its folder; the Holding goes.
    let theirs = world.holdings(other.release_id).await.remove(0);
    let their_folder = library.1.join(theirs["folder"].as_str().unwrap());
    std::fs::write(their_folder.join("notes.txt"), b"mine").unwrap();
    let removing = status(
        world
            .browser
            .delete(&format!("/api/holdings/{}", id(&theirs)))
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(removing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    assert_eq!(world.holdings(other.release_id).await, Vec::<Value>::new());
    let left: Vec<String> = std::fs::read_dir(&their_folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(left, ["notes.txt"]);
    let (_, trash) = World::tree(&library.1);
    assert_eq!(flacs(trash).len(), 4);
    world.agent.stop().await;
}

/// A Release with one Medium of `tracks` Tracks, and a Copy of it: its
/// Disc's id and the Release's.
async fn long_catalogue(browser: &mut Browser, tracks: usize) -> (i64, i64) {
    let artist = status(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "The Long Ensemble"}})),
            )
            .await,
        StatusCode::CREATED,
    );
    let tracks: Vec<Value> = (1..=tracks)
        .map(|position| json!({"position": position, "title": {"original": format!("Part {position}")}}))
        .collect();
    let release = status(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Long Form"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [{"position": 1, "tracks": tracks}],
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
    (id(&copy["discs"][0]), id(&release))
}

/// A second pressing: another Release with the same artist, title and year.
async fn catalogue_again(browser: &mut Browser) -> Catalogue {
    catalogue(browser, "Field Recordings").await
}

/// The library `library_id` starts following another, made for it.
async fn follow(pool: &PgPool, library_id: i64) {
    let source: i64 = sqlx::query_scalar(
        "INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern, medium_pattern,
                                      track_pattern)
         SELECT 'Followed', agent_id, '/nowhere', folder_pattern, medium_pattern, track_pattern
         FROM media_libraries WHERE id = $1 RETURNING id",
    )
    .bind(library_id)
    .fetch_one(pool)
    .await
    .unwrap();
    let mut tx = pool.begin().await.unwrap();
    discurator_server::following::start(
        &mut tx,
        library_id,
        &serde_json::from_value(json!({"kind": "mirror", "source_media_library_id": source}))
            .unwrap(),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_suspect_rip_waits_and_can_be_discarded(pool: PgPool) {
    let mut world = world(&pool, "discard", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();

    let rip = world
        .rip(&staged(
            catalogue.discs[1],
            &library,
            &[b"\xff\xf8?"],
            Verdict::Suspect,
        ))
        .await;
    world.settle().await;
    let json = world.rip_json(rip).await;
    assert_eq!(json["staged"]["job_id"], Value::Null);
    assert!(world.holdings(catalogue.release_id).await.is_empty());
    let folder = json["staged"]["folder"].as_str().unwrap().to_owned();
    assert!(folder.starts_with(".discurator-staging/rip-"), "{folder}");

    // A Rip with staged files can't be deleted.
    let response = world.browser.delete(&format!("/api/rips/{rip}")).await;
    status(response, StatusCode::CONFLICT);

    // Nor can its library, which says where to finish it.
    let path = format!("/api/media-libraries/{}", library.0);
    let deletion = world.get(&format!("{path}/deletion")).await;
    assert_eq!(
        deletion,
        json!({"holdings": 0, "in_the_way": [{
            "kind": "staged_rip", "count": 1, "id": rip, "release_id": catalogue.release_id,
        }]})
    );
    let refused = world.browser.delete(&path).await;
    let refused = status(refused, StatusCode::CONFLICT);
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("is staged in it"), "{message}");

    // Nor finished once its library follows another.
    follow(&pool, library.0).await;
    let refused = world.finish(rip, json!({"outcome": "new"})).await;
    let refused = status(refused, StatusCode::CONFLICT);
    assert!(
        refused["message"].as_str().unwrap().contains("a Mirror of"),
        "{refused}"
    );
    sqlx::query("DELETE FROM following_libraries")
        .execute(&pool)
        .await
        .unwrap();

    let response = world
        .browser
        .post(&format!("/api/rips/{rip}/discard"), None)
        .await;
    let discarding = status(response, StatusCode::ACCEPTED);
    let job = world.finished(discarding["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "discard_rip");
    world.settle().await;
    assert_eq!(world.rip_json(rip).await["staged"], Value::Null);
    let (files, trash) = World::tree(&library.1);
    assert!(files.is_empty(), "{files:?}");
    let trash = flacs(trash);
    assert_eq!(trash.len(), 1);
    assert!(
        trash[0].ends_with(&format!("{folder}/01.flac")),
        "{trash:?}"
    );
    assert!(!library.1.join(&folder).exists());

    let response = world.browser.delete(&format!("/api/rips/{rip}")).await;
    status(response, StatusCode::NO_CONTENT);
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_finish_that_stops_part_way_leaves_the_rows_as_the_disk_is(pool: PgPool) {
    let mut world = world(&pool, "partway", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let root = library.1.clone();
    let folder = "The Example Ensemble/2004 - Field Recordings/CD1";

    // Something no one told the server about is where track 2 would go.
    std::fs::create_dir_all(root.join(folder)).unwrap();
    std::fs::write(root.join(format!("{folder}/02 - Noon.flac")), b"someone's").unwrap();
    let report = staged(
        catalogue.discs[0],
        &library,
        &[b"\xff\xf8morning", b"\xff\xf8noon"],
        Verdict::Accurate,
    );
    let (rip, job_id) = world.rip_finishing(&report).await;
    let job = world.finished(job_id).await;
    assert_eq!(job["state"], "failed", "{job}");
    world.settle().await;

    // Track 1 is in the Holding, tagged; track 2 is still staged, tagged.
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings.len(), 1);
    assert_eq!(holdings[0]["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        holdings[0]["files"][0]["path"],
        format!("{folder}/01 - Morning.flac")
    );
    assert_eq!(world.rip_json(rip).await["staged"]["tracks"], 1);
    std::fs::remove_file(root.join(format!("{folder}/02 - Noon.flac"))).unwrap();
    world.consistent(&[catalogue.release_id], &[rip]).await;

    // Retrying the job carries on into the same Holding, from the move that
    // was refused. Planned first, it holds off finishing the Rip again.
    let response = world
        .browser
        .post(&format!("/api/jobs/{job_id}/retry?queue=false"), None)
        .await;
    let retry = status(response, StatusCode::CREATED);
    assert_eq!(retry["state"], "planned", "{retry}");
    assert_eq!(retry["kind"], "finish_rip");
    assert_eq!(retry["retry_of"], job_id);
    assert_eq!(
        retry["total"].as_u64().unwrap(),
        job["total"].as_u64().unwrap() - job["done"].as_u64().unwrap()
    );
    let retry_id = retry["id"].as_i64().unwrap();
    let response = world.finish(rip, json!({"outcome": "new"})).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings[0]["pending_job_ids"], json!([retry_id]));
    let response = world
        .browser
        .post(&format!("/api/jobs/{retry_id}/execute"), None)
        .await;
    status(response, StatusCode::OK);
    let done = world.finished(retry_id).await;
    assert_eq!(done["state"], "succeeded", "{done}");
    assert_eq!(
        world.get(&format!("/api/jobs/{job_id}")).await["retried_by"],
        retry_id
    );
    world.settle().await;
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings[0]["files"].as_array().unwrap().len(), 2);
    assert_eq!(world.rip_json(rip).await["staged"], Value::Null);
    world.consistent(&[catalogue.release_id], &[rip]).await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_finish_cut_off_after_a_move_is_settled_when_the_agent_reconnects(pool: PgPool) {
    let mut world = world_with(&pool, "cut-off", &["music"], true).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let root = library.1.clone();
    let folder = "The Example Ensemble/2004 - Field Recordings/CD1";
    let mut events = world.server.events().await;

    // Track 2 can't go in, so the job stops at its move whenever the Agent
    // notices the connection is gone.
    std::fs::create_dir_all(root.join(folder)).unwrap();
    std::fs::write(root.join(format!("{folder}/02 - Noon.flac")), b"someone's").unwrap();
    let mut proxy = world.proxy.take().unwrap();
    proxy.arm();
    let report = staged(
        catalogue.discs[0],
        &library,
        &[b"\xff\xf8morning", b"\xff\xf8noon"],
        Verdict::Accurate,
    );
    let (rip, job_id) = world.rip_finishing(&report).await;
    let plan = world.get(&format!("/api/jobs/{job_id}")).await;
    let first_move = plan["operations"]
        .as_array()
        .unwrap()
        .iter()
        .position(|operation| operation["op"] == "move")
        .unwrap();

    // The connection drops with track 1's move done on disk, unheard.
    proxy.has_cut().await;
    let job = world.finished(job_id).await;
    assert!(
        job["error"]
            .as_str()
            .unwrap()
            .contains(&format!("during operation {first_move} of")),
        "{job}"
    );
    assert!(root.join(format!("{folder}/01 - Morning.flac")).exists());

    // The Agent reconnects and reports it; the server records it once, and
    // the move's file is in the Holding.
    proxy.reopen();
    let mut seen_job = false;
    let mut seen_holdings = false;
    while !(seen_job && seen_holdings) {
        let (_, event) = tokio::time::timeout(Duration::from_secs(60), events.next_event())
            .await
            .expect("the late result was never published");
        seen_job |= event["type"] == "job_changed"
            && event["job_id"] == job_id
            && event["done"] == first_move + 1;
        seen_holdings |= event["type"] == "holdings_changed"
            && event["release_id"] == catalogue.release_id
            && seen_job;
    }
    let job = world.get(&format!("/api/jobs/{job_id}")).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["done"], first_move + 1, "{job}");
    let log = world.get(&format!("/api/jobs/{job_id}/log")).await;
    assert!(
        log.as_array().unwrap().iter().any(|line| line["message"]
            == format!("operation {first_move} was done: reported after the connection ended")),
        "{log}"
    );
    world.settle().await;
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings.len(), 1);
    assert_eq!(
        holdings[0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [format!("{folder}/01 - Morning.flac")]
    );
    assert_eq!(world.rip_json(rip).await["staged"]["tracks"], 1);

    // Hearing it again changes nothing.
    let progress = JobProgress {
        job_id: JobId(job_id),
        operation: first_move as u32,
        outcome: serde_json::from_value::<OperationOutcome>(
            job["results"][first_move]["outcome"].clone(),
        )
        .unwrap(),
    };
    assert_eq!(
        jobs::record(&world.server.state.db, world.agent_id, &progress)
            .await
            .unwrap(),
        None
    );
    assert_eq!(world.holdings(catalogue.release_id).await, holdings);

    // So the rows are the disk, and the Rip can be finished.
    std::fs::remove_file(root.join(format!("{folder}/02 - Noon.flac"))).unwrap();
    world.consistent(&[catalogue.release_id], &[rip]).await;
    let response = world.finish(rip, json!({"outcome": "new"})).await;
    let finishing = status(response, StatusCode::ACCEPTED);
    assert_eq!(finishing["holding_id"], holdings[0]["id"]);
    let job = world.finished(finishing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    assert_eq!(world.rip_json(rip).await["staged"], Value::Null);
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings[0]["files"].as_array().unwrap().len(), 2);
    world.consistent(&[catalogue.release_id], &[rip]).await;

    // An Agent that stops itself (killed: what it hadn't confirmed was only
    // in its memory) says nothing late. Started again, it asks for a job,
    // and the disk is checked for what the operation it was in did (#211).
    proxy.arm();
    let report = staged(
        catalogue.discs[1],
        &library,
        &[b"\xff\xf8dusk"],
        Verdict::Accurate,
    );
    let (second, job_id) = world.rip_finishing(&report).await;
    proxy.has_cut().await;
    let killed = std::mem::replace(
        &mut world.agent,
        RealAgent {
            stop: watch::channel(false).0,
            task: tokio::spawn(async { Ended::Shutdown }),
        },
    );
    killed.task.abort();
    assert!(killed.task.await.unwrap_err().is_cancelled());
    let job = world.finished(job_id).await;
    assert_eq!(job["state"], "failed", "{job}");
    let dusk = "The Example Ensemble/2004 - Field Recordings/CD2/01 - Dusk.flac";
    assert!(root.join(dusk).exists(), "the move happened, unheard");
    proxy.reopen();
    world.agent = RealAgent::start_at(
        &world.server,
        proxy.address,
        world.agent_id,
        &world.token.clone(),
        std::slice::from_ref(&root),
    )
    .await;
    let mut cut_off = true;
    for _ in 0..3000 {
        cut_off = sqlx::query_scalar("SELECT cut_off FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
        if !cut_off {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!cut_off, "the job was never settled");
    world.settle().await;
    let job = world.get(&format!("/api/jobs/{job_id}")).await;
    let moving = job["operations"]
        .as_array()
        .unwrap()
        .iter()
        .position(|operation| operation["op"] == "move")
        .unwrap();
    // How far the Agent got after the move before it was killed (trashing
    // the cue sheet and log) is found too, and the check removes the staging
    // folder, so nothing is left of the job (#1243).
    assert_eq!(job["state"], "succeeded", "{job}");
    let log = world.get(&format!("/api/jobs/{job_id}/log")).await;
    assert!(
        log.as_array().unwrap().iter().any(|line| line["message"]
            == format!(
                "operation {moving} was done: found by a check of the disk after the Agent \
                 stopped"
            )),
        "{log}"
    );
    let checks = world
        .get(&format!(
            "/api/jobs?agent_id={}&kind=settle_cut_off",
            world.agent_id
        ))
        .await;
    assert!(checks["total"].as_u64().unwrap() >= 1, "{checks}");
    assert!(
        checks["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|check| check["state"] == "succeeded"),
        "{checks}"
    );
    // The file is in the Holding, the Rip isn't staged any more, and the
    // rows are the disk, without anyone editing them.
    assert_eq!(world.rip_json(second).await["staged"], Value::Null);
    let holdings = world.holdings(catalogue.release_id).await;
    assert!(
        holdings[0]["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|file| file["path"] == dusk),
        "{holdings:?}"
    );
    world
        .consistent(&[catalogue.release_id], &[rip, second])
        .await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_finish_refused_before_anything_moved_forgets_its_new_holding(pool: PgPool) {
    let mut world = world(&pool, "refused", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let report = staged(
        catalogue.discs[0],
        &library,
        &[b"\xff\xf8morning", b"\xff\xf8noon"],
        Verdict::Secure,
    );
    // Track 2 changes after the Agent reported it.
    let folder = PathBuf::from(&report.staged.as_ref().unwrap().folder);
    let original = std::fs::read(folder.join("02.flac")).unwrap();
    std::fs::write(folder.join("02.flac"), flac(b"\xff\xf8changed")).unwrap();
    let (rip, job_id) = world.rip_finishing(&report).await;
    let job = world.finished(job_id).await;
    assert_eq!(job["state"], "failed", "{job}");
    assert_eq!(job["results"][1]["outcome"]["status"], "refused", "{job}");
    world.settle().await;

    // Nothing reached the library; the Holding made for it is forgotten,
    // and track 1's staged row has the hashes of its tagged file.
    assert!(world.holdings(catalogue.release_id).await.is_empty());
    // So the job can't be retried: finishing the Rip again plans anew.
    let response = world
        .browser
        .post(&format!("/api/jobs/{job_id}/retry"), None)
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("Holding"),
        "{}",
        response.body
    );
    std::fs::write(folder.join("02.flac"), &original).unwrap();
    world.consistent(&[catalogue.release_id], &[rip]).await;

    let response = world.finish(rip, json!({"outcome": "new"})).await;
    let finishing = status(response, StatusCode::ACCEPTED);
    let job = world.finished(finishing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    let holdings = world.holdings(catalogue.release_id).await;
    assert_eq!(holdings[0]["files"].as_array().unwrap().len(), 2);
    world.consistent(&[catalogue.release_id], &[rip]).await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_shutting_down_part_way_says_how_far_it_got(pool: PgPool) {
    const TRACKS: usize = 24;
    let mut world = world(&pool, "shutdown", &["music"]).await;
    let catalogue = long_catalogue(&mut world.browser, TRACKS).await;
    let library = world.libraries[0].clone();
    let mut events = world.server.events().await;
    // Enough tracks, each big enough that rewriting it takes a while, that
    // the Agent is still at it when it is told to stop.
    let audio: Vec<Vec<u8>> = (0..TRACKS)
        .map(|i| {
            let mut audio = vec![0xff, 0xf8, i as u8];
            audio.resize(1 << 20, 0xa5);
            audio
        })
        .collect();
    let audio: Vec<&[u8]> = audio.iter().map(Vec::as_slice).collect();
    let (rip, job_id) = world
        .rip_finishing(&staged(catalogue.0, &library, &audio, Verdict::Accurate))
        .await;
    // Shut the Agent down once it is into the job.
    loop {
        let (_, event) = events.next_event().await;
        if event["type"] == "job_changed" && event["job_id"] == job_id && event["done"] == 1 {
            break;
        }
    }
    let agent = std::mem::replace(
        &mut world.agent,
        RealAgent {
            stop: watch::channel(false).0,
            task: tokio::spawn(async { Ended::Shutdown }),
        },
    );
    agent.stop().await;
    let job = world.finished(job_id).await;
    // It stopped between operations and said so: not interrupted, and every
    // operation it did is recorded.
    assert_eq!(job["state"], "cancelled", "{job}");
    assert_eq!(job["stopped_by"], "server", "{job}");
    assert!(
        job["done"].as_u64().unwrap() < job["total"].as_u64().unwrap(),
        "{job}"
    );
    world.settle().await;
    world.consistent(&[catalogue.1], &[rip]).await;

    world.agent = RealAgent::start(
        &world.server,
        world.agent_id,
        &world.token.clone(),
        std::slice::from_ref(&library.1),
    )
    .await;
    let response = world.finish(rip, json!({"outcome": "new"})).await;
    let finishing = status(response, StatusCode::ACCEPTED);
    let job = world.finished(finishing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    assert_eq!(world.rip_json(rip).await["staged"], Value::Null);
    world.consistent(&[catalogue.1], &[rip]).await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_front_cover_is_written_beside_and_into_the_files_and_replaced(pool: PgPool) {
    let mut world = world(&pool, "cover", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();
    let red = png(200);
    let response = world
        .browser
        .upload(
            &format!("/api/releases/{}/images", catalogue.release_id),
            &[
                Part::Text("kind", "front"),
                Part::File("file", "front.png", "image/png", &red),
            ],
        )
        .await;
    let image = status(response, StatusCode::CREATED);

    let rip = world
        .rip(&staged(
            catalogue.discs[1],
            &library,
            &[b"\xff\xf8dusk"],
            Verdict::Accurate,
        ))
        .await;
    // The cover follows the finish in a job of its own, planned once the
    // finish has succeeded: wait for what it writes, not for a quiet queue.
    let front = image["sha256"].clone();
    let holding = world
        .holding_when(catalogue.release_id, |holding| {
            holding["files"][0]["embedded_cover"] == front
                && holding["files"].as_array().unwrap().len() == 2
        })
        .await;
    let folder = "The Example Ensemble/2004 - Field Recordings";
    let files = holding["files"].as_array().unwrap();
    assert_eq!(files.len(), 2, "{holding}");
    assert_eq!(files[0]["path"], format!("{folder}/CD2/01 - Dusk.flac"));
    assert_eq!(files[0]["embedded_cover"], image["sha256"]);
    assert_eq!(files[1]["path"], format!("{folder}/cover.png"));
    assert_eq!(files[1]["kind"], "cover");
    assert_eq!(
        std::fs::read(library.1.join(format!("{folder}/cover.png"))).unwrap(),
        red
    );
    let dusk = std::fs::read(library.1.join(format!("{folder}/CD2/01 - Dusk.flac"))).unwrap();
    assert!(dusk.windows(red.len()).any(|window| window == red));
    assert!(dusk.ends_with(b"\xff\xf8dusk"));
    world.consistent(&[catalogue.release_id], &[rip]).await;

    // Replacing the front re-embeds it and rewrites the sidecar.
    let blue = png(20);
    let response = world
        .browser
        .upload(
            &format!("/api/releases/{}/images", catalogue.release_id),
            &[
                Part::Text("kind", "front"),
                Part::File("file", "front.png", "image/png", &blue),
            ],
        )
        .await;
    let replaced = status(response, StatusCode::CREATED);
    let front = replaced["sha256"].clone();
    let holding = world
        .holding_when(catalogue.release_id, |holding| {
            holding["files"][0]["embedded_cover"] == front && holding["files"][1]["sha256"] == front
        })
        .await;
    world.settle().await;
    assert_eq!(holding["files"][0]["embedded_cover"], replaced["sha256"]);
    assert_eq!(
        std::fs::read(library.1.join(format!("{folder}/cover.png"))).unwrap(),
        blue
    );
    let dusk = std::fs::read(library.1.join(format!("{folder}/CD2/01 - Dusk.flac"))).unwrap();
    assert!(dusk.windows(blue.len()).any(|window| window == blue));
    assert!(!dusk.windows(red.len()).any(|window| window == red));
    world.consistent(&[catalogue.release_id], &[rip]).await;
    assert_eq!(holding["paths_out_of_date"], false, "{holding}");

    // Retitling the Release and a Track rewrites the files' tags, and
    // leaves them where they are: their paths are out of date now.
    let before = holding["files"][0]["sha256"].clone();
    let release = world
        .get(&format!("/api/releases/{}", catalogue.release_id))
        .await;
    let media: Vec<Value> = release["media"]
        .as_array()
        .unwrap()
        .iter()
        .map(|medium| {
            json!({
                "id": medium["id"],
                "position": medium["position"],
                "tracks": medium["tracks"].as_array().unwrap().iter().map(|track| json!({
                    "id": track["id"],
                    "position": track["position"],
                    "title": {"original": if track["title"]["original"] == "Dusk" {
                        "Evening"
                    } else {
                        track["title"]["original"].as_str().unwrap()
                    }},
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let response = world
        .browser
        .put(
            &format!("/api/releases/{}", catalogue.release_id),
            json!({
                "title": {"original": "Field Notes"},
                "artist_credit": {"entries": [
                    {"artist_id": release["artist_credit"]["entries"][0]["artist"]["id"]}]},
                "date": "2004",
                "media": media,
            }),
        )
        .await;
    status(response, StatusCode::OK);
    let holding = world
        .holding_when(catalogue.release_id, |holding| {
            holding["files"][0]["sha256"] != before
        })
        .await;
    world.settle().await;
    let dusk_path = library.1.join(format!("{folder}/CD2/01 - Dusk.flac"));
    assert_eq!(comments(&dusk_path, "ALBUM"), ["Field Notes"]);
    assert_eq!(comments(&dusk_path, "TITLE"), ["Evening"]);
    let dusk = std::fs::read(&dusk_path).unwrap();
    assert!(dusk.ends_with(b"\xff\xf8dusk"), "the audio is as it was");
    assert!(dusk.windows(blue.len()).any(|window| window == blue));
    assert_eq!(holding["paths_out_of_date"], true, "{holding}");
    assert_eq!(holding["folder"], folder);
    world.consistent(&[catalogue.release_id], &[rip]).await;

    // Renaming moves them, the cover with them, and leaves no old folder.
    let holding_id = holding["id"].as_i64().unwrap();
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/rename"), None)
        .await;
    let renaming = status(response, StatusCode::ACCEPTED);
    let job = world.finished(renaming["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "holding_rename");
    world.settle().await;
    let renamed = "The Example Ensemble/2004 - Field Notes";
    let holding = world.holdings(catalogue.release_id).await.remove(0);
    assert_eq!(holding["folder"], renamed);
    assert_eq!(holding["paths_out_of_date"], false, "{holding}");
    assert_eq!(
        holding["files"][0]["path"],
        format!("{renamed}/CD2/01 - Evening.flac")
    );
    assert_eq!(holding["files"][1]["path"], format!("{renamed}/cover.png"));
    assert!(!library.1.join(folder).exists());
    world.consistent(&[catalogue.release_id], &[rip]).await;
    let response = world
        .browser
        .post(&format!("/api/holdings/{holding_id}/rename"), None)
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);

    // Changes while the Agent is away wait for it. Renaming the Artist
    // queues a rewrite; retitling the Release then finds that one pending,
    // so it marks the Holding to be rewritten once it has run. Both are in
    // the file once the Agent is back.
    let agent = std::mem::replace(
        &mut world.agent,
        RealAgent {
            stop: watch::channel(false).0,
            task: tokio::spawn(async { Ended::Shutdown }),
        },
    );
    agent.stop().await;
    let artist_id = release["artist_credit"]["entries"][0]["artist"]["id"].clone();
    let response = world
        .browser
        .put(
            &format!("/api/artists/{artist_id}"),
            json!({"name": {"original": "The Sample Ensemble"}}),
        )
        .await;
    status(response, StatusCode::OK);
    let mut queued = Value::Null;
    for _ in 0..500 {
        queued = world.holdings(catalogue.release_id).await.remove(0);
        if queued["pending_job_ids"] != json!([]) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        queued["pending_job_ids"].as_array().unwrap().len(),
        1,
        "{queued}"
    );
    let response = world
        .browser
        .put(
            &format!("/api/releases/{}", catalogue.release_id),
            json!({
                "title": {"original": "Field Notes II"},
                "artist_credit": {"entries": [{"artist_id": artist_id}]},
                "date": "2004",
                "media": media,
            }),
        )
        .await;
    status(response, StatusCode::OK);
    world.agent = RealAgent::start(
        &world.server,
        world.agent_id,
        &world.token.clone(),
        std::slice::from_ref(&library.1),
    )
    .await;
    let evening = library.1.join(format!("{renamed}/CD2/01 - Evening.flac"));
    let holding = world
        .holding_when(catalogue.release_id, |_| {
            comments(&evening, "ALBUM") == ["Field Notes II"]
        })
        .await;
    world.settle().await;
    assert_eq!(comments(&evening, "ARTIST"), ["The Sample Ensemble"]);
    assert_eq!(comments(&evening, "ALBUMARTIST"), ["The Sample Ensemble"]);
    assert!(std::fs::read(&evening).unwrap().ends_with(b"\xff\xf8dusk"));
    assert_eq!(holding["paths_out_of_date"], true, "{holding}");
    world.consistent(&[catalogue.release_id], &[rip]).await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_rip_report_over_the_socket_is_staged_and_finished(pool: PgPool) {
    // The hand-driven Agent reports the Rip; the real one, connecting after
    // it, carries out the finish that was queued meanwhile.
    let _turn = support::turn().await;
    let scratch = Scratch::new("socket");
    let root = scratch.path("music");
    std::fs::create_dir_all(&root).unwrap();
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent, token) = agents::create(
        &server.state.db,
        NewAgent {
            name: "shelf".to_owned(),
            can_rip: true,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let token = token.into_string();
    let (mut socket, _) = server.connect(&token).await;
    socket
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec![root.to_str().unwrap().to_owned()]),
        }))
        .await;
    let mut library = None;
    for _ in 0..1000 {
        let response = browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent.id, "root_path": root.to_str().unwrap()})),
            )
            .await;
        if response.status == StatusCode::CREATED {
            library = Some(id(&response.body));
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let library = (library.expect("the library"), root.clone());
    let catalogue = catalogue(&mut browser, "Field Recordings").await;

    // Another Agent's library is refused.
    let mut report = staged(
        catalogue.discs[1],
        &library,
        &[b"\xff\xf8dusk"],
        Verdict::Accurate,
    );
    let mut elsewhere = report.clone();
    elsewhere.staged.as_mut().unwrap().media_library_id = library.0 + 1000;
    socket.send(&AgentMessage::Rip(elsewhere)).await;
    match receipt(&mut socket).await {
        RipOutcome::Refused { message } => {
            assert!(message.contains("isn't one of this Agent's"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    // So is a folder outside the staging folder.
    let mut outside = report.clone();
    outside.staged.as_mut().unwrap().folder = root.to_str().unwrap().to_owned();
    socket.send(&AgentMessage::Rip(outside)).await;
    assert!(matches!(
        receipt(&mut socket).await,
        RipOutcome::Refused { .. }
    ));
    // And an extra named like a track, or a FLAC file.
    for name in ["01.flac", "hidden.FLAC", "../rip.log"] {
        let mut extra = report.clone();
        extra.staged.as_mut().unwrap().extras[0].file = name.to_owned();
        socket.send(&AgentMessage::Rip(extra)).await;
        match receipt(&mut socket).await {
            RipOutcome::Refused { message } => {
                assert!(message.contains("other than a FLAC file's"), "{message}")
            }
            other => panic!("{name}: {other:?}"),
        }
    }

    socket.send(&AgentMessage::Rip(report.clone())).await;
    let RipOutcome::Recorded { rip_id } = receipt(&mut socket).await else {
        panic!("not recorded");
    };
    // The same files can't be staged twice.
    report.disc_id = catalogue.discs[1];
    socket.send(&AgentMessage::Rip(report)).await;
    assert!(matches!(
        receipt(&mut socket).await,
        RipOutcome::Refused { .. }
    ));
    drop(socket);

    let real = RealAgent::start(&server, agent.id, &token, std::slice::from_ref(&root)).await;
    for _ in 0..6000 {
        let rip = status(
            browser.get(&format!("/api/rips/{rip_id}")).await,
            StatusCode::OK,
        );
        if rip["staged"].is_null() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let holdings = status(
        browser
            .get(&format!("/api/releases/{}/holdings", catalogue.release_id))
            .await,
        StatusCode::OK,
    );
    assert_eq!(
        holdings[0]["files"][0]["path"],
        "The Example Ensemble/2004 - Field Recordings/CD2/01 - Dusk.flac"
    );
    assert!(
        root.join("The Example Ensemble/2004 - Field Recordings/CD2/01 - Dusk.flac")
            .exists()
    );
    real.stop().await;
}

/// The receipt for the next Rip report, skipping the nudges to take jobs.
async fn receipt(socket: &mut TestAgent) -> RipOutcome {
    loop {
        match socket.receive().await {
            ServerMessage::RipReceipt(receipt) => return receipt.outcome,
            ServerMessage::Command { .. } => {}
            other => panic!("expected a rip receipt, got {other:?}"),
        }
    }
}

/// A real FLAC file of `seconds` of a 1 kHz sine at `dbfs` in both
/// channels, and its audio hash.
fn tone(dbfs: f64, seconds: f64) -> (Vec<u8>, Sha256) {
    use discurator_agent::testing::{sine, verbatim_flac};
    let sine = sine(44_100, 1_000.0, dbfs, seconds);
    let bytes = verbatim_flac(44_100, &[sine.clone(), sine]);
    // fLaC and one STREAMINFO block: 4 + 4 + 34 bytes before the frames.
    let audio = sha256(&bytes[42..]);
    (bytes, audio)
}

/// A gain as written (`-4.00 dB`), in dB.
fn decibels(value: &str) -> f64 {
    value.strip_suffix(" dB").unwrap().parse().unwrap()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn replay_gain_is_measured_and_written_and_verify_finds_what_changed(pool: PgPool) {
    let mut world = world(&pool, "gain", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Tones").await;
    let library = world.libraries[0].clone();
    world
        .rip(&staged_files(
            catalogue.discs[0],
            &library,
            &[tone(-20.0, 2.0), tone(-30.0, 2.0)],
            Verdict::Accurate,
        ))
        .await;
    world
        .rip(&staged_files(
            catalogue.discs[1],
            &library,
            &[tone(-14.0, 2.0)],
            Verdict::Accurate,
        ))
        .await;
    world.settle().await;
    let holding = world.holdings(catalogue.release_id).await.remove(0);
    let holding_id = id(&holding);
    let audio_before: Vec<Value> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["audio_sha256"].clone())
        .collect();

    // ReplayGain: measured in one job, written in the next.
    let measuring = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/replay-gain"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(id_of(&measuring)).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "holding_loudness");
    let loudness = &job["results"][0]["outcome"]["loudness"];
    assert_eq!(loudness["tracks"].as_array().unwrap().len(), 3, "{job}");
    // The writing job is planned in the background once the measuring one
    // has ended, so a quiet queue alone doesn't mean it has been: wait for it.
    for _ in 0..3000 {
        let page = world
            .get(&format!(
                "/api/jobs?agent_id={}&kind=holding_replay_gain",
                world.agent_id
            ))
            .await;
        if page["total"] != 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    world.settle().await;
    let page = world
        .get(&format!(
            "/api/jobs?agent_id={}&kind=holding_replay_gain",
            world.agent_id
        ))
        .await;
    assert_eq!(page["total"], 1, "{page}");
    assert_eq!(page["jobs"][0]["state"], "succeeded", "{page}");

    let root = &library.1;
    let folder = "The Example Ensemble/2004 - Tones";
    let paths = [
        format!("{folder}/CD1/01 - Morning.flac"),
        format!("{folder}/CD1/02 - Noon.flac"),
        format!("{folder}/CD2/01 - Dusk.flac"),
    ];
    let gain = |path: &str, name: &str| decibels(&comments(&root.join(path), name)[0]);
    // -18 LUFS less each tone's loudness, give or take the measuring.
    for (path, expected) in paths.iter().zip([2.0, 12.0, -4.0]) {
        let track = gain(path, "REPLAYGAIN_TRACK_GAIN");
        assert!((track - expected).abs() < 0.1, "{path}: {track}");
    }
    let album = gain(&paths[0], "REPLAYGAIN_ALBUM_GAIN");
    for path in &paths {
        assert_eq!(gain(path, "REPLAYGAIN_ALBUM_GAIN"), album);
        assert_eq!(comments(&root.join(path), "REPLAYGAIN_TRACK_PEAK").len(), 1);
    }
    assert!((-4.0..2.0).contains(&album), "{album}");
    let peak: f64 = comments(&root.join(&paths[2]), "REPLAYGAIN_ALBUM_PEAK")[0]
        .parse()
        .unwrap();
    assert!((peak - 10f64.powf(-14.0 / 20.0)).abs() < 1e-3, "{peak}");
    // Only tags changed: the rows have the new files, with the same audio,
    // and the other tags are as finishing wrote them.
    world.consistent(&[catalogue.release_id], &[]).await;
    let holding = world.get(&format!("/api/holdings/{holding_id}")).await;
    let audio_after: Vec<Value> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["audio_sha256"].clone())
        .collect();
    assert_eq!(audio_after, audio_before);
    let shas: Vec<Value> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["sha256"].clone())
        .collect();
    assert_eq!(comments(&root.join(&paths[1]), "TITLE"), ["Noon"]);

    // Verified as it is: every file intact.
    let verifying = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/verify"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(id_of(&verifying)).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["kind"], "holding_verify");
    let holding = world.get(&format!("/api/holdings/{holding_id}")).await;
    for file in holding["files"].as_array().unwrap() {
        assert_eq!(file["verified"]["verification"], "intact", "{file}");
        assert_eq!(file["verified"]["job_id"], job["id"], "{file}");
    }

    // Changed outside Discurator: a tag edited in place, audio damaged, a
    // file gone.
    let morning = root.join(&paths[0]);
    let mut bytes = std::fs::read(&morning).unwrap();
    let at = bytes
        .windows(13)
        .position(|window| window == b"TITLE=Morning")
        .unwrap();
    bytes[at + 12] = b'G';
    std::fs::write(&morning, &bytes).unwrap();
    let noon = root.join(&paths[1]);
    let mut bytes = std::fs::read(&noon).unwrap();
    *bytes.last_mut().unwrap() ^= 0xff;
    std::fs::write(&noon, &bytes).unwrap();
    std::fs::remove_file(root.join(&paths[2])).unwrap();

    // While a job on the Holding's files is to come, nothing else is
    // planned for it.
    world.agent.stop().await;
    let verifying = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/verify"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    for what in ["verify", "replay-gain"] {
        status(
            world
                .browser
                .post(&format!("/api/holdings/{holding_id}/{what}"), None)
                .await,
            StatusCode::CONFLICT,
        );
    }
    world.agent = RealAgent::start(
        &world.server,
        world.agent_id,
        &world.token,
        std::slice::from_ref(root),
    )
    .await;
    let job = world.finished(id_of(&verifying)).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let holding = world.get(&format!("/api/holdings/{holding_id}")).await;
    let found: Vec<(&str, &str)> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["verified"]["verification"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        found,
        [
            (&*paths[0], "changed"),
            (&*paths[1], "audio_changed"),
            (&*paths[2], "missing"),
        ]
    );
    // The rows keep the hashes they had: the check reports, it doesn't
    // choose.
    for (file, sha) in holding["files"].as_array().unwrap().iter().zip(&shas) {
        assert_eq!(&file["sha256"], sha, "{file}");
    }
    let log = world.get(&format!("/api/jobs/{}/log", job["id"])).await;
    let lines: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect();
    assert!(
        lines.contains(&&*format!("{}: missing", paths[2])),
        "{lines:?}"
    );
    // What isn't as it was is a warning; the job itself succeeded.
    let levels: Vec<(&str, &str)> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            (
                line["message"].as_str().unwrap(),
                line["level"].as_str().unwrap(),
            )
        })
        .collect();
    for (message, level) in &levels {
        let expected = if message.starts_with("verified") || message.contains(": ") {
            "warning"
        } else {
            "info"
        };
        assert_eq!(*level, expected, "{message}");
    }
    assert!(
        lines.iter().any(|line| line.starts_with(
            "verified 3 files: 0 intact, 1 changed outside Discurator, 1 with other audio, \
             1 missing"
        )),
        "{lines:?}"
    );

    // ReplayGain measured against a changed file is refused, and writes
    // nothing.
    let measuring = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/replay-gain"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(id_of(&measuring)).await;
    assert_eq!(job["state"], "failed", "{job}");
    world.settle().await;
    let page = world
        .get(&format!(
            "/api/jobs?agent_id={}&kind=holding_replay_gain",
            world.agent_id
        ))
        .await;
    assert_eq!(page["total"], 1, "{page}");
    world.agent.stop().await;
}

fn id_of(job: &Value) -> i64 {
    job["job_id"].as_i64().unwrap()
}

// --- Rip sessions (#53) ---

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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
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
        discs: impl DiscSource + 'static,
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

/// Fake discs whose readers wait before sector `at` for as long as someone
/// has `held` locked, so that a test can look at a Rip there, however slow
/// the machine is.
struct HeldDiscs {
    discs: FakeDiscs,
    at: i32,
    held: Arc<tokio::sync::Mutex<()>>,
}

impl DiscSource for HeldDiscs {
    fn status(&self, device: &str) -> Result<DriveStatus, String> {
        self.discs.status(device)
    }

    fn open(&self, device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
        Ok(Box::new(HeldReader {
            reader: self.discs.open(device)?,
            at: self.at,
            held: self.held.clone(),
        }))
    }

    fn eject(&self, device: &str) -> Result<(), String> {
        self.discs.eject(device)
    }

    fn load(&self, device: &str) -> Result<(), String> {
        self.discs.load(device)
    }
}

struct HeldReader {
    reader: Box<dyn DiscReader>,
    at: i32,
    held: Arc<tokio::sync::Mutex<()>>,
}

impl DiscReader for HeldReader {
    fn capabilities(&self) -> Capabilities {
        self.reader.capabilities()
    }

    fn toc(&mut self) -> Result<Toc, ReadError> {
        self.reader.toc()
    }

    fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError> {
        self.reader.codes(toc)
    }

    fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
        if request.sectors().end > self.at {
            drop(self.held.blocking_lock());
        }
        self.reader.read(request, cancel)
    }
}

impl World {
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

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn two_drives_rip_a_release_s_two_discs_at_once_into_one_holding(pool: PgPool) {
    let mut world = world(&pool, "sessions", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let library = world.libraries[0].clone();

    // The same Agent again, now ripping, with the Release's CDs in its two
    // Drives.
    let discs = FakeDiscs::default();
    let scratch = library.1.parent().unwrap().to_owned();
    discs.insert("/dev/sr0", fake_disc(&scratch.join("cd1"), 1, &[40, 30]));
    discs.insert("/dev/sr1", fake_disc(&scratch.join("cd2"), 2, &[35]));
    world.agent.halt().await;
    world.agent = RealAgent::ripping(
        &world.server,
        world.agent_id,
        &world.token,
        std::slice::from_ref(&library.1),
        discs.clone(),
        scratch.join("spool"),
    )
    .await;

    let sessions = world.sessions(2).await;
    let session = |device: &str| -> Value {
        sessions
            .iter()
            .find(|session| {
                session["in_drive"] == true
                    && session["tracks"].as_array().unwrap().len()
                        == if device == "/dev/sr0" { 2 } else { 1 }
            })
            .unwrap()
            .clone()
    };
    let (first, second) = (session("/dev/sr0"), session("/dev/sr1"));
    assert_eq!(first["state"], "inserted");
    // Nothing knows these discs yet.
    assert_eq!(first["candidates"], json!([]));

    // Without a read offset, nothing rips.
    let start = |disc_id: i64| json!({"disc_id": disc_id, "media_library_id": library.0});
    let refused = world
        .browser
        .post(
            &format!("/api/rip-sessions/{}/start", id(&first)),
            Some(start(catalogue.discs[0])),
        )
        .await;
    status(refused, StatusCode::CONFLICT);
    for session in [&first, &second] {
        let uri = format!("/api/drives/{}", session["drive_id"]);
        status(
            world
                .browser
                .patch(&uri, json!({"offset_override": 0}))
                .await,
            StatusCode::OK,
        );
    }

    // Nor into a library that follows another.
    follow(&pool, library.0).await;
    let refused = status(
        world
            .browser
            .post(
                &format!("/api/rip-sessions/{}/start", id(&first)),
                Some(start(catalogue.discs[0])),
            )
            .await,
        StatusCode::CONFLICT,
    );
    assert!(
        refused["message"].as_str().unwrap().contains("a Mirror of"),
        "{refused}"
    );
    sqlx::query("DELETE FROM following_libraries")
        .execute(&pool)
        .await
        .unwrap();

    // Both at once.
    for (session, disc) in [(&first, catalogue.discs[0]), (&second, catalogue.discs[1])] {
        let started = status(
            world
                .browser
                .post(
                    &format!("/api/rip-sessions/{}/start", id(session)),
                    Some(start(disc)),
                )
                .await,
            StatusCode::ACCEPTED,
        );
        assert_eq!(started["state"], "ripping");
        assert_eq!(started["disc_id"], disc);
    }
    let mut ripped = Vec::new();
    for session in [&first, &second] {
        let done = world
            .session_when(id(session), |session| session["state"] != "ripping")
            .await;
        assert_eq!(done["state"], "ripped", "{done}");
        assert_eq!(done["verdict"], "secure", "{done}");
        ripped.push(done);
    }
    // The Secure Rips finish by themselves into one Holding of the Release.
    let mut holding = Value::Null;
    for _ in 0..3000 {
        let holdings = world.holdings(catalogue.release_id).await;
        if let [one] = holdings.as_slice()
            && one["files"]
                .as_array()
                .is_some_and(|files| files.len() == 3)
        {
            holding = one.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_ne!(
        holding,
        Value::Null,
        "the Holding never had all three files"
    );
    let folder = "The Example Ensemble/2004 - Field Recordings";
    let files: BTreeSet<String> = holding["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        files,
        BTreeSet::from([
            format!("{folder}/CD1/01 - Morning.flac"),
            format!("{folder}/CD1/02 - Noon.flac"),
            format!("{folder}/CD2/01 - Dusk.flac"),
        ])
    );
    // Each Rip has the Agent's log, and its Medium the disc's ID now.
    let log = world
        .browser
        .get_raw(&format!("/api/rips/{}/log", ripped[0]["rip_id"]), &[])
        .await;
    let log = String::from_utf8(log.body.to_vec()).unwrap();
    assert!(log.starts_with("Discurator rip log\n"), "{log}");
    let again = world
        .get(&format!("/api/rip-sessions/{}", id(&first)))
        .await;
    assert_eq!(again["candidates"][0]["disc_id"], catalogue.discs[0]);
    assert_eq!(again["candidates"][0]["holdings"], 1);
    assert_eq!(again["last_media_library_id"], library.0);

    // A ripped session isn't cancelled; ejecting takes the disc out.
    status(
        world
            .browser
            .post(&format!("/api/rip-sessions/{}/cancel", id(&first)), None)
            .await,
        StatusCode::CONFLICT,
    );
    status(
        world
            .browser
            .post(&format!("/api/drives/{}/eject", first["drive_id"]), None)
            .await,
        StatusCode::ACCEPTED,
    );
    world
        .session_when(id(&first), |session| session["in_drive"] == false)
        .await;
    assert!(discs.ejected("/dev/sr0"));
    world.agent.stop().await;
}

/// Holdings in other formats (#500): an MP3 Holding follows catalogue
/// edits as a FLAC one does, and an APE file in it is kept as it is:
/// renamed and verified, never retagged.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn mp3_files_follow_the_catalogue_and_ape_files_are_kept_as_they_are(pool: PgPool) {
    let mut world = world(&pool, "holdings-formats", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Field Recordings").await;
    let (library_id, root) = world.libraries[0].clone();
    // Files tagged elsewhere, in a folder of their own, as a Scan finds them.
    let folder = "Imported/Field Recordings";
    let files = [
        (
            "01 Morning.mp3",
            catalogue.tracks[0][0],
            discurator_agent::testing::silent_mp3(40),
        ),
        (
            "02 Noon.mp3",
            catalogue.tracks[0][1],
            discurator_agent::testing::silent_mp3(30),
        ),
        (
            "03 Dusk.ape",
            catalogue.tracks[1][0],
            b"MAC \x96\x0f not really APE".to_vec(),
        ),
    ];
    std::fs::create_dir_all(root.join(folder)).unwrap();
    let holding_id: i64 = sqlx::query_scalar(
        "INSERT INTO holdings (release_id, media_library_id, number, folder)
         VALUES ($1, $2, 1, $3) RETURNING id",
    )
    .bind(catalogue.release_id)
    .bind(library_id)
    .bind(folder)
    .fetch_one(&pool)
    .await
    .unwrap();
    for (name, track_id, bytes) in &files {
        let path = root.join(folder).join(name);
        std::fs::write(&path, bytes).unwrap();
        let hashes = discurator_agent::files::hash(&path).unwrap();
        sqlx::query(
            "INSERT INTO library_files (media_library_id, path, holding_id, kind, track_id, size,
                                        sha256, audio_sha256, audio_format)
             VALUES ($1, $2, $3, 'track', $4, $5, $6, $7, $8)",
        )
        .bind(library_id)
        .bind(format!("{folder}/{name}"))
        .bind(holding_id)
        .bind(track_id)
        .bind(hashes.size as i64)
        .bind(hashes.sha256.to_string())
        .bind(hashes.audio_sha256.map(|sha| sha.to_string()))
        .bind(hashes.format.map(|_| "mp3"))
        .execute(&pool)
        .await
        .unwrap();
    }
    let holding = world.holdings(catalogue.release_id).await.remove(0);
    let by_path = |holding: &Value, name: &str| -> Value {
        holding["files"]
            .as_array()
            .unwrap()
            .iter()
            .find(|file| file["path"].as_str().unwrap().ends_with(name))
            .unwrap_or_else(|| panic!("no {name} in {holding}"))
            .clone()
    };
    let mp3 = by_path(&holding, "01 Morning.mp3");
    assert_eq!(mp3["audio_format"], "mp3");
    assert_eq!(mp3["audio_hash"], "mpeg_frames");
    assert_eq!(mp3["kept_as_is"], Value::Null);
    let ape = by_path(&holding, "03 Dusk.ape");
    assert_eq!(ape["audio_format"], Value::Null);
    assert_eq!(ape["audio_hash"], "whole_file");
    assert!(
        ape["kept_as_is"]
            .as_str()
            .unwrap()
            .starts_with("Monkey's Audio (APE)"),
        "{ape}"
    );
    // Tagged elsewhere: the tags differ, and so do the paths.
    assert_eq!(holding["tags_differ"], true);
    assert_eq!(holding["paths_out_of_date"], true);

    // Fixing the tags writes the MP3s' only.
    let fixing = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let paths: Vec<&str> = job["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|operation| operation["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths.len(), 2, "{paths:?}");
    assert!(paths.iter().all(|path| path.ends_with(".mp3")), "{paths:?}");
    world.settle().await;
    let tagged = world.holdings(catalogue.release_id).await.remove(0);
    assert_eq!(tagged["tags_differ"], false, "{tagged}");
    assert_eq!(
        by_path(&tagged, "01 Morning.mp3")["audio_sha256"],
        mp3["audio_sha256"]
    );
    assert_eq!(by_path(&tagged, "03 Dusk.ape")["sha256"], ape["sha256"]);
    let read = |name: &str| {
        use lofty::{file::TaggedFileExt, prelude::Accessor, probe::Probe};
        let file = Probe::open(root.join(folder).join(name))
            .unwrap()
            .read()
            .unwrap();
        let tag = file.primary_tag().unwrap();
        (tag.title().map(|t| t.into_owned()), tag.track())
    };
    assert_eq!(
        read("01 Morning.mp3"),
        (Some("Morning".to_owned()), Some(1))
    );

    // An MP3 gets two Labels and the Original date (#870). For an Agent from
    // before #917, which says no features, it leaves out the release status
    // and the original year, which that Agent can't write in ID3.
    sqlx::query("UPDATE agents SET features = '{}'")
        .execute(&pool)
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO release_labels (release_id, position, label, catalogue_number) \
         VALUES ($1, 1, 'Example Records', 'EX-001'), ($1, 2, 'Other Label', 'OT-002')",
    )
    .bind(catalogue.release_id)
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query("UPDATE releases SET status = 'official', original_date = '1999-03' WHERE id = $1")
        .bind(catalogue.release_id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        world.holdings(catalogue.release_id).await[0]["tags_differ"],
        true
    );
    let fixing = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    for operation in job["operations"].as_array().unwrap() {
        let names: Vec<&str> = operation["set"]
            .as_array()
            .unwrap()
            .iter()
            .map(|comment| comment["name"].as_str().unwrap())
            .collect();
        assert!(!names.contains(&"RELEASESTATUS"), "{names:?}");
        assert!(names.contains(&"ORIGINALDATE"), "{names:?}");
    }
    world.settle().await;
    {
        use lofty::{file::TaggedFileExt, probe::Probe, tag::ItemKey};
        let file = Probe::open(root.join(folder).join("01 Morning.mp3"))
            .unwrap()
            .read()
            .unwrap();
        let tag = file.primary_tag().unwrap();
        let labels: Vec<&str> = tag
            .get_strings(ItemKey::Publisher)
            .flat_map(|value| value.split('\0'))
            .collect();
        assert_eq!(labels, ["Example Records", "Other Label"]);
        assert_eq!(
            tag.get_string(ItemKey::OriginalReleaseDate),
            Some("1999-03")
        );
    }
    assert_eq!(
        world.holdings(catalogue.release_id).await[0]["tags_differ"],
        false
    );

    // This Agent writes them as Picard does (#917): the Holding's tags
    // differ until Fix tags, which writes them.
    sqlx::query("UPDATE agents SET features = '{picard_extra_tags}'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        world.holdings(catalogue.release_id).await[0]["tags_differ"],
        true
    );
    let fixing = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/fix-tags"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(fixing["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    for operation in job["operations"].as_array().unwrap() {
        let names: Vec<&str> = operation["set"]
            .as_array()
            .unwrap()
            .iter()
            .map(|comment| comment["name"].as_str().unwrap())
            .collect();
        assert!(names.contains(&"RELEASESTATUS"), "{names:?}");
        assert!(names.contains(&"ORIGINALYEAR"), "{names:?}");
    }
    world.settle().await;
    {
        use lofty::{config::ParseOptions, file::AudioFile, mpeg::MpegFile};
        let mut opened = std::fs::File::open(root.join(folder).join("01 Morning.mp3")).unwrap();
        let mp3 = MpegFile::read_from(&mut opened, ParseOptions::new()).unwrap();
        let id3 = mp3.id3v2().unwrap();
        assert_eq!(
            id3.get_user_text("MusicBrainz Album Status"),
            Some("official")
        );
        assert_eq!(id3.get_user_text("originalyear"), Some("1999"));
    }
    assert_eq!(
        world.holdings(catalogue.release_id).await[0]["tags_differ"],
        false
    );

    // A catalogue edit retags the MP3 it changes: its hash is another than
    // right before, after the two Fix tags above.
    let fixed = world.holdings(catalogue.release_id).await.remove(0);
    world
        .retitle(catalogue.release_id, "Noon", "Midday", None)
        .await;
    world
        .holding_when(catalogue.release_id, |holding| {
            by_path(holding, "02 Noon.mp3")["sha256"] != by_path(&fixed, "02 Noon.mp3")["sha256"]
        })
        .await;
    world.settle().await;
    assert_eq!(read("02 Noon.mp3").0.as_deref(), Some("Midday"));

    // Renaming keeps each file's format.
    let renaming = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/rename"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(renaming["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    world.settle().await;
    let renamed = world.holdings(catalogue.release_id).await.remove(0);
    let mut paths: Vec<String> = renamed["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap().to_owned())
        .collect();
    paths.sort();
    let new = "The Example Ensemble/2004 - Field Recordings";
    assert_eq!(
        paths,
        [
            format!("{new}/CD1/01 - Morning.mp3"),
            format!("{new}/CD1/02 - Midday.mp3"),
            format!("{new}/CD2/01 - Dusk.ape"),
        ]
    );
    assert!(root.join(new).join("CD2/01 - Dusk.ape").is_file());
    assert_eq!(renamed["paths_out_of_date"], false);

    // Verifying checks every file, whatever its format.
    let verifying = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/verify"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(verifying["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let verified = world.holdings(catalogue.release_id).await.remove(0);
    for file in verified["files"].as_array().unwrap() {
        assert_eq!(file["verified"]["verification"], "intact", "{file}");
    }

    // ReplayGain measures and tags the MP3s; the APE file gets none.
    let measuring = status(
        world
            .browser
            .post(&format!("/api/holdings/{holding_id}/replay-gain"), None)
            .await,
        StatusCode::ACCEPTED,
    );
    let job = world.finished(measuring["job_id"].as_i64().unwrap()).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(
        job["operations"][0]["files"].as_array().unwrap().len(),
        2,
        "{job}"
    );
    world.settle().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_running_rip_s_log_and_read_errors_are_followed_as_it_rips(pool: PgPool) {
    let mut world = world(&pool, "running-log", &["music"]).await;
    let catalogue = catalogue(&mut world.browser, "Night Bus").await;
    let library = world.libraries[0].clone();

    // A disc with a sector that no read gets (a read error) and one the
    // first read misses (read again), both on track 1. The Drive stops
    // before track 2, so that the Rip is followed there: two short tracks
    // are otherwise done before a busy machine has asked (#1291).
    let discs = FakeDiscs::default();
    let scratch = library.1.parent().unwrap().to_owned();
    let mut disc = fake_disc(&scratch.join("cd1"), 3, &[40, 30]);
    disc.errors = vec![
        ErrorRule {
            start: 10,
            count: 1,
            times: None,
            kind: ErrorKind::Unreadable,
        },
        ErrorRule {
            start: 25,
            count: 1,
            times: Some(1),
            kind: ErrorKind::Unreadable,
        },
    ];
    discs.insert("/dev/sr0", disc);
    let held = Arc::new(tokio::sync::Mutex::new(()));
    let before_track_2 = held.clone().lock_owned().await;
    world.agent.halt().await;
    world.agent = RealAgent::ripping(
        &world.server,
        world.agent_id,
        &world.token,
        std::slice::from_ref(&library.1),
        HeldDiscs {
            discs,
            at: 40,
            held,
        },
        scratch.join("spool"),
    )
    .await;
    let sessions = world.sessions(1).await;
    let session = sessions
        .iter()
        .find(|session| session["in_drive"] == true)
        .unwrap()
        .clone();
    let session_id = id(&session);
    let log_uri = |offset: u64| format!("/api/rip-sessions/{session_id}/log?offset={offset}");

    // Before it rips: nothing, and it says so.
    let before = world.get(&log_uri(0)).await;
    assert_eq!(before["available"], false, "{before}");
    assert_eq!(before["log"], "");
    assert_eq!(before["length"], 0);
    status(
        world
            .browser
            .patch(
                &format!("/api/drives/{}", session["drive_id"]),
                json!({"offset_override": 0}),
            )
            .await,
        StatusCode::OK,
    );
    let started = status(
        world
            .browser
            .post(
                &format!("/api/rip-sessions/{session_id}/start"),
                Some(json!({"disc_id": catalogue.discs[0], "media_library_id": library.0})),
            )
            .await,
        StatusCode::ACCEPTED,
    );
    assert!(started["started_by_name"].is_string(), "{started}");
    support::give_username(&pool, started["started_by_name"].as_str().unwrap(), "kim").await;
    let named = world
        .browser
        .get(&format!("/api/rip-sessions/{session_id}"))
        .await;
    assert_eq!(named.body["started_by_username"], "kim");

    // Mid-Rip, once track 1 is done: its part of the log, and its counts.
    let mid = world
        .session_when(session_id, |session| {
            session["state"] == "ripping" && session["progress"]["tracks_done"].as_u64() >= Some(1)
        })
        .await;
    assert!(mid["progress"]["read_errors"].as_u64() >= Some(1), "{mid}");
    assert!(
        mid["progress"]["reread_sectors"].as_u64() > Some(0),
        "{mid}"
    );
    let so_far = world.get(&log_uri(0)).await;
    assert_eq!(so_far["available"], true, "{so_far}");
    assert_eq!(so_far["ripping"], true);
    let text = so_far["log"].as_str().unwrap();
    assert!(text.starts_with("Discurator rip log\n"), "{text}");
    assert!(text.contains("track 01: 01.flac, MD5 "), "{text}");
    assert!(text.contains("Unreadable"), "{text}");
    assert!(!text.contains("verdict:"), "{text}");
    let length = so_far["length"].as_u64().unwrap();
    assert_eq!(length, text.len() as u64);

    // Track 2 is read. Once it's done: from where it was, only what is new;
    // the log of record has the matches and the Verdict too.
    drop(before_track_2);
    let done = world
        .session_when(session_id, |session| session["state"] != "ripping")
        .await;
    assert_eq!(done["state"], "ripped", "{done}");
    let rest = world.get(&log_uri(length)).await;
    assert_eq!(rest["ripping"], false);
    assert_eq!(rest["offset"], length);
    let more = rest["log"].as_str().unwrap();
    assert!(
        more.starts_with("track 02: 02.flac"),
        "after {text:?} came {more:?}"
    );
    assert_eq!(rest["length"].as_u64().unwrap(), length + more.len() as u64);
    let record = world
        .browser
        .get_raw(&format!("/api/rips/{}/log", done["rip_id"]), &[])
        .await;
    assert_eq!(record.status, StatusCode::OK);
    let record = String::from_utf8(record.body.to_vec()).unwrap();
    assert!(record.contains("verdict: suspect"), "{record}");
    assert!(record.contains("AccurateRip: "), "{record}");
    let past = world
        .browser
        .get(&log_uri(rest["length"].as_u64().unwrap() + 1))
        .await;
    assert_eq!(past.status, StatusCode::BAD_REQUEST);
    world.agent.halt().await;
}
