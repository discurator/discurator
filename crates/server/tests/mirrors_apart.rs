//! A Mirror on another Agent than its source (#1171, ADR 0021): two real
//! Agents and the server's spool between them. It is the same after
//! everything a local one is ([`mirrors::everything`]), with a spool too
//! small for an album; each Agent goes away in turn, and the line breaks half
//! way through a file; a file that never matches is set aside; and it takes
//! no more of the spool than it may, so others get through.

use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    },
    time::Duration,
};

use axum::http::StatusCode;
use discurator_protocol::Verdict;
use discurator_server::{
    AppState,
    agents::{self, NewAgent},
    following,
    media_libraries::trash,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpSocket, tcp},
    sync::watch,
};

use crate::support::agent::Server;
use crate::{
    bulk_jobs::{id, status},
    holdings::{self, RealAgent, World, catalogue, png, staged},
    mirrors::{self, Mirror, PACE, files, front, hold, paths, rests},
};

/// A line to the server that breaks once it is told to, after so many more
/// bytes in either direction: every connection through it ends without a
/// close, and no other gets through until it is mended.
pub(crate) struct Line {
    address: SocketAddr,
    /// How many bytes until it breaks; 0 for never.
    left: Arc<AtomicI64>,
    broken: watch::Sender<bool>,
    /// How many bytes went through it, both ways.
    passed: Arc<AtomicI64>,
    /// How many bytes a second go through each way; 0 for as many as can.
    rate: Arc<AtomicI64>,
}

impl Line {
    pub(crate) async fn new(server: SocketAddr) -> Self {
        // It holds little itself, so what went through it is what the other
        // end took.
        let socket = || {
            let socket = TcpSocket::new_v4().unwrap();
            socket.set_send_buffer_size(64 << 10).unwrap();
            socket.set_recv_buffer_size(64 << 10).unwrap();
            socket
        };
        let near = socket();
        near.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = near.listen(64).unwrap();
        let line = Self {
            address: listener.local_addr().unwrap(),
            left: Arc::default(),
            broken: watch::channel(false).0,
            passed: Arc::default(),
            rate: Arc::default(),
        };
        let (left, broken) = (line.left.clone(), line.broken.clone());
        let (passed, rate) = (line.passed.clone(), line.rate.clone());
        tokio::spawn(async move {
            while let Ok((near, _)) = listener.accept().await {
                if *broken.borrow() {
                    continue;
                }
                let (left, broken) = (left.clone(), broken.clone());
                let (passed, rate) = (passed.clone(), rate.clone());
                tokio::spawn(async move {
                    let Ok(far) = socket().connect(server).await else {
                        return;
                    };
                    let mut breaks = broken.subscribe();
                    let (from_near, to_near) = near.into_split();
                    let (from_far, to_far) = far.into_split();
                    tokio::select! {
                        () = async {
                            tokio::join!(
                                pass(from_near, to_far, &left, &broken, (&passed, &rate)),
                                pass(from_far, to_near, &left, &broken, (&passed, &rate)),
                            );
                        } => {}
                        _ = breaks.wait_for(|broken| *broken) => {}
                    }
                });
            }
        });
        line
    }

    pub(crate) fn passed(&self) -> i64 {
        self.passed.load(Ordering::SeqCst)
    }

    /// Let `rate` bytes a second through each way, or as many as can with 0.
    pub(crate) fn slow(&self, rate: i64) {
        self.rate.store(rate, Ordering::SeqCst);
    }

    /// Break after `bytes` more.
    pub(crate) fn break_after(&self, bytes: i64) {
        self.left.store(bytes, Ordering::SeqCst);
    }

    pub(crate) async fn has_broken(&self) {
        let mut broken = self.broken.subscribe();
        tokio::time::timeout(Duration::from_secs(60), broken.wait_for(|broken| *broken))
            .await
            .expect("the line never broke")
            .unwrap();
    }

    pub(crate) fn mend(&self) {
        self.broken.send_replace(false);
    }
}

async fn pass(
    mut from: tcp::OwnedReadHalf,
    mut to: tcp::OwnedWriteHalf,
    left: &AtomicI64,
    broken: &watch::Sender<bool>,
    (passed, rate): (&AtomicI64, &AtomicI64),
) {
    let mut buffer = vec![0; 16 * 1024];
    while let Ok(read @ 1..) = from.read(&mut buffer).await {
        if to.write_all(&buffer[..read]).await.is_err() {
            return;
        }
        let read = read as i64;
        passed.fetch_add(read, Ordering::SeqCst);
        let before = left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                (left > 0).then(|| (left - read).max(0))
            })
            .unwrap_or(0);
        if before > 0 && before <= read {
            broken.send_replace(true);
            return;
        }
        let rate = rate.load(Ordering::SeqCst);
        if rate > 0 {
            tokio::time::sleep(Duration::from_secs_f64(read as f64 / rate as f64)).await;
        }
    }
}

/// The Mirror's Agent.
pub(crate) struct Far {
    pub(crate) agent_id: i64,
    pub(crate) token: String,
    root: PathBuf,
    pub(crate) line: Line,
    pub(crate) agent: Option<RealAgent>,
}

impl Far {
    /// One allowed `root`, connected over a line of its own.
    pub(crate) async fn new(server: &Server, root: PathBuf) -> Self {
        std::fs::create_dir_all(&root).unwrap();
        let (agent, token) = agents::create(
            &server.state.db,
            NewAgent {
                name: "away".to_owned(),
                can_rip: false,
                can_host_media_libraries: true,
            },
        )
        .await
        .unwrap();
        let mut far = Self {
            agent_id: agent.id,
            token: token.into_string(),
            root,
            line: Line::new(server.address).await,
            agent: None,
        };
        far.start(server).await;
        far
    }

    pub(crate) async fn start(&mut self, server: &Server) {
        let agent = RealAgent::start_at(
            server,
            self.line.address,
            self.agent_id,
            &self.token,
            std::slice::from_ref(&self.root),
        )
        .await;
        self.agent = Some(agent);
    }

    pub(crate) async fn stop(&mut self) {
        self.agent.take().unwrap().stop().await;
    }
}

/// A world with the library `music`, a Mirror of it on an Agent of its own,
/// and a spool of `spool_bytes`.
pub(crate) async fn apart(pool: &PgPool, name: &str, spool_bytes: u64) -> (World, Mirror, Far) {
    let mut world = holdings::world_spooling(pool, name, &["music"], false, spool_bytes).await;
    let state = world.server.state.clone();
    let root = world.scratch.path("away");
    let far = Far::new(&world.server, root.clone()).await;
    following::start_checking(state, PACE);
    let source = world.libraries[0].clone();
    let mirror = Mirror::new(&mut world.browser, far.agent_id, root, source).await;
    (world, mirror, far)
}

/// The near Agent, started again at the server or through `line`.
pub(crate) async fn near(world: &mut World, line: Option<&Line>) {
    let roots = [world.libraries[0].1.clone()];
    let address = line.map_or(world.server.address, |line| line.address);
    let agent = RealAgent::start_at(
        &world.server,
        address,
        world.agent_id,
        &world.token.clone(),
        &roots,
    )
    .await;
    world.agent = agent;
}

/// Stop the near Agent; `world.agent` is nothing until [`near`].
pub(crate) async fn near_away(world: &mut World) {
    std::mem::replace(&mut world.agent, RealAgent::none())
        .stop()
        .await;
}

/// How the Mirror stands, by its own status.
pub(crate) async fn follows(world: &mut World, mirror: &Mirror) -> Value {
    world
        .get(&format!("/api/media-libraries/{}", mirror.id))
        .await["follows"]
        .clone()
}

async fn transfers_like(state: &AppState, what: &str) -> i64 {
    sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) FROM transfers WHERE kind = 'follow' AND {what}"
    )))
    .fetch_one(&state.db)
    .await
    .unwrap()
}

/// Nothing half fetched, and nothing left in the spool.
pub(crate) fn nothing_left(world: &World, mirror: &Mirror) {
    let (there, _) = World::tree(&mirror.root);
    let odd: Vec<&String> = there.iter().filter(|path| path.contains(".dsc-")).collect();
    assert_eq!(odd, Vec::<&String>::new());
    let spool = world.scratch.path("data").join("transfers");
    assert_eq!(std::fs::read_dir(spool).unwrap().count(), 0);
}

/// `size` bytes of audio that is no other's.
pub(crate) fn long(size: usize, seed: u8) -> Vec<u8> {
    let mut audio = b"\xff\xf8".to_vec();
    audio.extend((0..size).map(|at| (at as u8).wrapping_mul(31).wrapping_add(seed)));
    audio
}

/// How much has arrived of what is on its way to the library at `root`: by
/// its size, since this is asked every few milliseconds.
pub(crate) fn arrived(root: &Path) -> i64 {
    paths(root)
        .iter()
        .find(|path| path.contains(".dsc-"))
        // Put in its place meanwhile, it isn't on its way.
        .and_then(|path| root.join(path).metadata().ok())
        .map_or(0, |file| file.len() as i64)
}

/// How much the spool has.
pub(crate) fn spooled(world: &World) -> i64 {
    std::fs::read_dir(world.scratch.path("data").join("transfers"))
        .unwrap()
        .filter_map(|entry| entry.unwrap().metadata().ok())
        .map(|file| file.len() as i64)
        .sum()
}

/// Wait until `what` is more than `least`.
pub(crate) async fn more_than(least: i64, what: impl Fn() -> i64) {
    for _ in 0..3000 {
        if what() > least {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("{}, not more than {least}", what());
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_mirror_on_another_agent_is_the_same_after_everything(pool: PgPool) {
    // Less than an album's files, whose covers alone are bigger than half.
    const SPOOL: i64 = 700;
    let (mut world, mirror, mut far) = apart(&pool, "apart-all", SPOOL as u64).await;
    let (done, mut stopped) = watch::channel(false);
    let watching = tokio::spawn({
        let pool = pool.clone();
        async move {
            let mut most = 0;
            while !*stopped.borrow_and_update() {
                let (files, bytes): (i64, i64) = sqlx::query_as(
                    "SELECT count(*), coalesce(sum(f.size), 0)::bigint
                     FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
                     WHERE t.kind = 'follow' AND f.state IN ('sending', 'sent', 'fetching')",
                )
                .fetch_one(&pool)
                .await
                .unwrap();
                assert!(files < 2 || bytes <= SPOOL / 2, "{files} files, {bytes}");
                most = most.max(files);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            most
        }
    });
    mirrors::everything(&mut world, &mirror).await;
    done.send_replace(true);
    assert!(watching.await.unwrap() > 0);
    nothing_left(&world, &mirror);

    // They are nobody's to list, unless asked for, or to stop.
    let listed = world.get("/api/transfers").await;
    assert_eq!(listed["total"], 0, "{listed}");
    let asked = world.get("/api/transfers?kind=follow&limit=1").await;
    assert!(asked["total"].as_i64().unwrap() > 4, "{asked}");
    let one = &asked["transfers"][0];
    assert_eq!(one["kind"], "follow");
    assert_eq!(one["target_media_library_id"], mirror.id);
    for what in ["retry", "cancel"] {
        let refused = status(
            world
                .browser
                .post(&format!("/api/transfers/{}/{what}", one["id"]), None)
                .await,
            StatusCode::CONFLICT,
        );
        let why = refused["message"].as_str().unwrap();
        assert!(why.contains("by itself"), "{refused}");
    }
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn it_waits_for_an_agent_that_is_away_and_carries_on(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "apart-away", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world.settle().await;
    mirror.in_step(&state).await;

    // The Mirror's is away while files are added and renamed, and an album
    // goes.
    far.stop().await;
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    world
        .rip(&staged(second.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world.settle().await;
    mirrors::rename_all(&mut world, source.0, "{album}/{album_artist}").await;
    world.settle().await;
    let mut now = Value::Null;
    for _ in 0..500 {
        now = follows(&mut world, &mirror).await;
        if now["behind"]["holdings"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(now["state"], "behind", "{now}");
    assert_eq!(now["behind"]["holdings"], 2, "{now}");
    // Nothing is planned for it to find when it is back.
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE state IN ('planned', 'queued', 'running')",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(waiting, 0);
    assert_eq!(transfers_like(&state, "state = 'copying'").await, 0);
    let listed = mirror.list(&mut world.browser, "waits_for=agent").await;
    assert_eq!(listed.len(), 1);
    far.start(&world.server).await;
    mirror.in_step(&state).await;

    // The source's is away when there is something to send: what needs none
    // of its files is done all the same.
    hold(&pool, &mirror, true).await;
    let third = catalogue(&mut world.browser, "Live Recordings").await;
    let evening: [&[u8]; 2] = [b"\xff\xf8evening", b"\xff\xf8night"];
    world
        .rip(&staged(
            third.discs[0],
            &source,
            &evening,
            Verdict::Accurate,
        ))
        .await;
    let gone = id(&world.holdings(album.release_id).await[0]);
    status(
        world.browser.delete(&format!("/api/holdings/{gone}")).await,
        StatusCode::ACCEPTED,
    );
    world.settle().await;
    near_away(&mut world).await;
    hold(&pool, &mirror, false).await;
    for _ in 0..500 {
        if mirrors::trash(&mirror.root).len() == 2 && mirror.is_in_step(&state, 1).await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    mirror.settled(&state, 1).await;
    assert_eq!(mirrors::trash(&mirror.root).len(), 2);
    assert_eq!(follows(&mut world, &mirror).await["behind"]["holdings"], 1);
    near(&mut world, None).await;
    mirror.in_step(&state).await;
    nothing_left(&world, &mirror);

    // What went to the trash is as old as when it went there, however long
    // its job had waited.
    let folder: String =
        sqlx::query_scalar("SELECT DISTINCT folder FROM trashed_files WHERE media_library_id = $1")
            .bind(mirror.id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let old = ".discurator-trash/2020-01-01T00-00-00Z";
    std::fs::rename(mirror.root.join(&folder), mirror.root.join(old)).unwrap();
    sqlx::query(
        "UPDATE trashed_files SET folder = $1, path = $1 || substr(path, length(folder) + 1)",
    )
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    assert_eq!(trash::sweep(&state).await.unwrap(), Vec::<i64>::new());
    sqlx::query("UPDATE trashed_files SET trashed_at = now() - interval '31 days'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(trash::sweep(&state).await.unwrap().len(), 1);
    mirror.in_step(&state).await;
    assert_eq!(mirrors::trash(&mirror.root), Vec::<String>::new());
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_line_that_breaks_in_the_middle_of_a_file_costs_nothing_but_time(pool: PgPool) {
    const SIZE: usize = 3 << 20;
    let (mut world, mirror, mut far) = apart(&pool, "apart-cut", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let line = Line::new(world.server.address).await;
    near_away(&mut world).await;
    near(&mut world, Some(&line)).await;
    let album = catalogue(&mut world.browser, "Field Recordings").await;

    // Sending, then fetching, first with new files and then with ones that
    // take the place of others; and once each with the far Agent killed.
    let mut expected = 0;
    for (round, (sending, kill)) in [(true, false), (false, false), (true, false), (false, true)]
        .into_iter()
        .enumerate()
    {
        let seed = round as u8;
        let (one, two) = (long(SIZE, seed), long(SIZE, seed + 100));
        hold(&pool, &mirror, true).await;
        let disc = album.discs[round % 2];
        let tracks: Vec<&[u8]> = if round % 2 == 0 {
            vec![&one, &two]
        } else {
            vec![&one]
        };
        let rip = world
            .rip(&staged(disc, &source, &tracks, Verdict::Accurate))
            .await;
        world.settle().await;
        if round >= 2 {
            let holding = id(&world.holdings(album.release_id).await[0]);
            let response = world
                .finish(rip, json!({"outcome": "replace", "holding_id": holding}))
                .await;
            status(response, StatusCode::ACCEPTED);
            world.settle().await;
            expected += tracks.len();
        }
        let broken = if sending { &line } else { &far.line };
        broken.break_after(SIZE as i64 / 2);
        hold(&pool, &mirror, false).await;
        broken.has_broken().await;
        // Nothing half way is ever where a file goes.
        let wanted = files(&source.1);
        for (path, (hash, _)) in files(&mirror.root) {
            let before = !wanted.get(&path).is_some_and(|(it, _)| *it == hash);
            assert!(
                !before || round >= 2 || path.contains(".dsc-"),
                "{path} in round {round}"
            );
        }
        if kill {
            far.agent.take().unwrap().task.abort();
            far.line.mend();
            far.start(&world.server).await;
        } else {
            broken.mend();
        }
        mirror.in_step(&state).await;
        nothing_left(&world, &mirror);
        assert_eq!(mirrors::trash(&mirror.root).len(), expected, "{round}");
    }
    // What was cut is no fault of the files.
    let failed: i64 = sqlx::query_scalar("SELECT count(*) FROM following_failures")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(failed, 0);
    far.stop().await;
    world.agent.stop().await;
}

/// The spool loses all it has while the Mirror's Agent is cut off half way
/// through fetching it (#1279): it is sent again, with nobody asking.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_the_spool_loses_is_sent_again(pool: PgPool) {
    const SIZE: usize = 3 << 20;
    let (mut world, mirror, mut far) = apart(&pool, "apart-lost", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let (one, two) = (long(SIZE, 1), long(SIZE, 2));
    far.line.break_after(SIZE as i64 / 2);
    world
        .rip(&staged(
            album.discs[0],
            &source,
            &[&one, &two],
            Verdict::Accurate,
        ))
        .await;
    far.line.has_broken().await;
    world.settle().await;
    let spool = world.scratch.path("data").join("transfers");
    let mut lost = 0;
    for entry in std::fs::read_dir(spool).unwrap() {
        std::fs::remove_file(entry.unwrap().path()).unwrap();
        lost += 1;
    }
    assert!(lost > 0);
    far.line.mend();
    mirror.in_step(&state).await;
    let hashes = |root: &Path| -> Vec<(String, String)> {
        files(root)
            .into_iter()
            .map(|(path, (hash, _))| (path, hash))
            .collect()
    };
    assert_eq!(hashes(&mirror.root), hashes(&source.1));
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

/// Wait until the one file that fails has done so `times` times.
async fn has_failed(pool: &PgPool, times: i32) {
    let mut failures = Vec::new();
    for _ in 0..1500 {
        failures = sqlx::query_scalar::<_, i32>("SELECT failures FROM following_failures")
            .fetch_all(pool)
            .await
            .unwrap();
        if failures == [times] {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("it failed {failures:?} times, not {times}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_file_that_never_matches_is_set_aside_and_the_rest_goes_on(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "apart-refused", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    hold(&pool, &mirror, true).await;
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    world.settle().await;
    // Changed by something else since the server knew it.
    let path = files(&source.1).into_keys().next().unwrap();
    let was = std::fs::read(source.1.join(&path)).unwrap();
    std::fs::write(source.1.join(&path), b"changed").unwrap();
    hold(&pool, &mirror, false).await;
    has_failed(&pool, 3).await;
    mirror.settled(&state, 1).await;
    let there: BTreeMap<String, _> = files(&mirror.root);
    assert_eq!(there.len(), 1);
    assert!(!there.contains_key(&path));
    let (failures, tries): (i32, i64) = sqlx::query_as(
        "SELECT f.failures, (SELECT count(*) FROM jobs
                             WHERE kind = 'transfer_upload' AND state = 'failed')
         FROM following_failures f",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!((failures, tries), (3, 3));
    let listed = mirror.list(&mut world.browser, "waits_for=retry").await;
    assert_eq!(listed.len(), 1);
    let why = listed[0]["following"]["error"].as_str().unwrap();
    assert!(why.contains(&path), "{why}");
    // Those jobs are no one's to look at.
    let failed = world.get("/api/jobs?state=failed&superseded=false").await;
    assert_eq!(failed["total"], 0, "{failed}");

    // It is tried again by itself, once more to fail, and then to get there.
    mirror.try_again(&state).await;
    has_failed(&pool, 4).await;
    mirror.settled(&state, 1).await;
    std::fs::write(source.1.join(&path), was).unwrap();
    mirror.try_again(&state).await;
    mirror.in_step(&state).await;
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

/// A folder that can't be made is the trouble of every file that goes in it:
/// they are set aside with why, and the rest goes on (#1258).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_folder_that_cant_be_made_sets_its_files_aside(pool: PgPool) {
    folder_in_the_way(&pool, "apart-folder", true).await;
}

/// Its tracks alone, which go in a folder of that folder: that is all their
/// job asks for, and they say the same is in the way (#1410).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_folder_in_one_that_cant_be_made_says_what_is_in_the_way(pool: PgPool) {
    folder_in_the_way(&pool, "apart-inside", false).await;
}

/// A file is where the folder of an album goes, which has a cover or not.
async fn folder_in_the_way(pool: &PgPool, name: &str, cover: bool) {
    let (mut world, mirror, mut far) = apart(pool, name, 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    let first = catalogue(&mut world.browser, "Field Recordings").await;
    let second = catalogue(&mut world.browser, "Studio Recordings").await;
    hold(pool, &mirror, true).await;
    world
        .rip(&staged(first.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    if cover {
        front(&mut world, first.release_id, &png(200)).await;
    }
    world.settle().await;
    let blocked: Vec<String> = files(&source.1).into_keys().collect();
    assert_eq!(blocked.len(), 2 + usize::from(cover));
    assert!(blocked[0].contains("/CD1/"), "{blocked:?}");
    let other: [&[u8]; 2] = [b"\xff\xf8dusk", b"\xff\xf8night"];
    world
        .rip(&staged(second.discs[0], &source, &other, Verdict::Accurate))
        .await;
    world.settle().await;
    // Something else has the name of the first one's folder.
    let in_the_way = &mirror
        .root
        .join("The Example Ensemble/2004 - Field Recordings");
    std::fs::create_dir_all(in_the_way.parent().unwrap()).unwrap();
    std::fs::write(in_the_way, b"not ours").unwrap();
    hold(pool, &mirror, false).await;

    let mut round = 0;
    let failing = loop {
        let follow = follows(&mut world, &mirror).await;
        if follow["problems"][0]["files"] == blocked.len() {
            break follow["problems"][0]["failing"].clone();
        }
        round += 1;
        assert!(round < 1500, "{follow}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    for (file, path) in failing.as_array().unwrap().iter().zip(&blocked) {
        assert_eq!(
            (&file["path"], &file["failures"]),
            (&json!(path), &json!(3))
        );
        let why = file["message"].as_str().unwrap();
        let said = format!("{} is there, and isn't a directory", in_the_way.display());
        assert_eq!(why, said);
    }
    // One album's files, however many, are no trouble of the whole Mirror's.
    let (stalled, resting) = rests(&state, &mirror).await;
    assert!(stalled <= 1 && !resting, "{stalled}");
    mirror.settled(&state, 1).await;
    let there = files(&mirror.root);
    assert_eq!(
        there.len(),
        3,
        "the other's, and what is in the way: {there:?}"
    );
    assert_eq!(std::fs::read(in_the_way).unwrap(), b"not ours");
    let tries: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM jobs WHERE kind = 'mirror_holding' AND state = 'failed'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    // Three for each file, which one job may try together or not: the second
    // may have come later.
    assert!((3..=9).contains(&tries), "{tries}");

    std::fs::remove_file(in_the_way).unwrap();
    mirror.try_again(&state).await;
    mirror.in_step(&state).await;
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_retitled_album_whose_folder_cant_be_made_says_why(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "apart-retitled", 1 << 20).await;
    mirrors::retitled_into_a_folder_that_cant_be_made(&mut world, &mirror).await;
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_pause_holds_what_is_being_sent_and_it_goes_on_after(pool: PgPool) {
    const SIZE: usize = 3 << 20;
    let (mut world, mirror, mut far) = apart(&pool, "apart-paused", 64 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let (one, two) = (long(SIZE, 1), long(SIZE, 2));
    // The far Agent's line breaks in the middle of the first file, so that
    // the Transfer waits half done.
    far.line.break_after(SIZE as i64 / 2);
    world
        .rip(&staged(
            album.discs[0],
            &source,
            &[&one, &two],
            Verdict::Accurate,
        ))
        .await;
    far.line.has_broken().await;
    // Holdings the source hasn't got: too many to go.
    sqlx::query(
        "WITH made AS (
             INSERT INTO holdings (release_id, media_library_id, number, folder)
             SELECT $2, $1, 1, 'Gone ' || n FROM generate_series(1, 11) n RETURNING id, folder)
         INSERT INTO library_files (media_library_id, path, holding_id, kind, size, sha256)
         SELECT $1, folder || '/cover.jpg', id, 'cover', 1, repeat('0', 64) FROM made",
    )
    .bind(mirror.id)
    .bind(album.release_id)
    .execute(&pool)
    .await
    .unwrap();
    following::check(&state, mirror.id).await.unwrap();
    hold(&pool, &mirror, false).await;
    far.line.mend();
    for round in 0.. {
        let follow = follows(&mut world, &mirror).await;
        if follow["state"] == "paused" && transfers_like(&state, "held").await == 1 {
            assert_eq!(follow["removals"]["holdings"], 11, "{follow}");
            break;
        }
        assert!(round < 1500, "{follow}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The Mirror stopped its jobs, not a User.
    let by_user: i64 = sqlx::query_scalar("SELECT count(*) FROM jobs WHERE stopped_by = 'user'")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(by_user, 0);
    for round in 0.. {
        let jobs: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM jobs WHERE state IN ('planned', 'queued', 'running')",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        if jobs == 0 {
            break;
        }
        assert!(round < 1500, "{jobs} jobs go on");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Nothing starts again either.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        transfers_like(&state, "state = 'copying' AND held").await,
        1
    );
    let there = files(&mirror.root);
    assert_eq!(there.len(), 1, "{there:?}");
    assert!(there.keys().all(|path| path.contains(".dsc-")), "{there:?}");

    let uri = format!("/api/media-libraries/{}/resume", mirror.id);
    let body = json!({"removals": "keep"});
    status(world.browser.post(&uri, Some(body)).await, StatusCode::OK);
    for round in 0.. {
        if mirror.is_in_step(&state, 0).await {
            break;
        }
        assert!(round < 1500, "it never went on");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let there = files(&mirror.root);
    for (path, (hash, _)) in files(&source.1) {
        assert_eq!(there.get(&path).map(|(it, _)| it), Some(&hash), "{path}");
    }
    far.stop().await;
    world.agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_a_verify_finds_is_sent_again(pool: PgPool) {
    let (mut world, mirror, mut far) = apart(&pool, "apart-repairs", 1 << 20).await;
    let state = world.server.state.clone();
    let source = mirror.source.clone();
    let album = catalogue(&mut world.browser, "Field Recordings").await;
    let audio: [&[u8]; 2] = [b"\xff\xf8morning", b"\xff\xf8noon"];
    world
        .rip(&staged(album.discs[0], &source, &audio, Verdict::Accurate))
        .await;
    mirror.in_step(&state).await;
    let paths: Vec<String> = files(&mirror.root).into_keys().collect();
    assert_eq!(paths.len(), 2);
    let holding = id(&mirror.list(&mut world.browser, "").await[0]);
    let verify = format!("/api/holdings/{holding}/verify");

    // One is damaged and one is gone: both are sent again, and what was
    // there is in the trash.
    std::fs::write(mirror.root.join(&paths[0]), b"\xff\xf8damaged").unwrap();
    std::fs::remove_file(mirror.root.join(&paths[1])).unwrap();
    status(
        world.browser.post(&verify, None).await,
        StatusCode::ACCEPTED,
    );
    mirror.in_step(&state).await;
    assert_eq!(mirrors::trash(&mirror.root), [paths[0].clone()]);
    let follow = follows(&mut world, &mirror).await;
    assert_eq!(follow["repairs"].as_array().unwrap().len(), 2, "{follow}");

    // With the source's own damaged too, neither side's file is touched.
    let was = std::fs::read(source.1.join(&paths[0])).unwrap();
    std::fs::write(source.1.join(&paths[0]), b"\xff\xf8theirs").unwrap();
    std::fs::write(mirror.root.join(&paths[0]), b"\xff\xf8ours").unwrap();
    status(
        world.browser.post(&verify, None).await,
        StatusCode::ACCEPTED,
    );
    has_failed(&pool, 3).await;
    for round in 0.. {
        let follow = follows(&mut world, &mirror).await;
        if follow["problems"][0]["kind"] == "failing_files" {
            assert_eq!(follow["problems"][0]["failing"][0]["path"], paths[0]);
            break;
        }
        assert!(round < 1500, "{follow}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let read = |root: &PathBuf| std::fs::read(root.join(&paths[0])).unwrap();
    assert_eq!(read(&source.1), b"\xff\xf8theirs");
    assert_eq!(read(&mirror.root), b"\xff\xf8ours");
    std::fs::write(source.1.join(&paths[0]), was).unwrap();
    mirror.try_again(&state).await;
    mirror.in_step(&state).await;
    assert_eq!(mirrors::trash(&mirror.root).len(), 2);
    nothing_left(&world, &mirror);
    far.stop().await;
    world.agent.stop().await;
}
