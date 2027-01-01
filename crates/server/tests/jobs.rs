//! Jobs: planning file operations in a Media library, the dry run, and
//! carrying them out on its Agent. Most tests run the real Agent
//! (`discurator_agent::session`) against the real server on a socket, with a
//! temporary directory as the library's root; the rest drive the protocol
//! by hand to reach the cases a real Agent doesn't (dropping a job, a
//! connection ending part way).

use crate::support;

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use axum::http::StatusCode;
use base64::{Engine, engine::general_purpose::STANDARD};
use discurator_agent::{
    drives::DriveSource,
    library_roots::LibraryRoots,
    session::{self, Ended, Target},
};
use discurator_protocol::{
    AgentMessage, Command, DriveReport, Expect, FileContent, JobFinished, JobOutcome, JobProgress,
    Operation, OperationOutcome, ServerMessage, Status, VorbisComment, jobs::PLAN_MAX_BYTES,
};
use discurator_server::{
    agents::{self, NewAgent},
    connections::Heartbeat,
    error::ApiError,
    jobs::{self, Cancelling, JobKind, NewJob, OPERATIONS_MAX},
    stopped::StoppedBy,
};
use serde_json::{Value, json};
use sha2::Digest;
use sqlx::PgPool;
use support::{
    Browser, EventStream,
    agent::{Server, TestAgent},
};
use tokio::{sync::watch, task::JoinHandle};

/// A directory for one test, removed when it ends.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-jobs-{name}-{}-{}",
            std::process::id(),
            rand_suffix()
        ));
        std::fs::create_dir_all(dir.join("music")).unwrap();
        // macOS's temp dir is behind a symlink (/var → /private/var).
        Self(std::fs::canonicalize(&dir).unwrap())
    }

    /// The library's root.
    fn root(&self) -> PathBuf {
        self.0.join("music")
    }

    fn root_str(&self) -> String {
        self.root().to_str().unwrap().to_owned()
    }

    fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.root().join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn read(&self, relative: &str) -> Vec<u8> {
        std::fs::read(self.root().join(relative)).unwrap()
    }

    fn exists(&self, relative: &str) -> bool {
        self.root().join(relative).exists()
    }

    /// Every file and folder under the root, relative to it, sorted.
    fn tree(&self) -> Vec<String> {
        fn walk(dir: &Path, base: &Path, into: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                into.push(
                    path.strip_prefix(base)
                        .unwrap()
                        .to_str()
                        .unwrap()
                        .to_owned(),
                );
                if path.is_dir() && !path.is_symlink() {
                    walk(&path, base, into);
                }
            }
        }
        let mut tree = Vec::new();
        walk(&self.root(), &self.root(), &mut tree);
        tree.sort();
        tree
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn rand_suffix() -> u32 {
    use std::sync::atomic::{AtomicU32, Ordering};
    static NEXT: AtomicU32 = AtomicU32::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

fn sha256(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn base64(bytes: &[u8]) -> Value {
    json!({"base64": STANDARD.encode(bytes)})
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

/// A 1×1 PNG.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// An Agent that can host Media libraries; its id and token.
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

struct NoDrives;

impl DriveSource for NoDrives {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        Ok(Vec::new())
    }
}

/// The real Agent, connected to the server, allowing libraries in `root`.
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
        for _ in 0..250 {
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

/// The hand-driven Agent reports `roots`; waits until they are stored.
async fn allow(server: &Server, agent: &mut TestAgent, agent_id: i64, roots: &[&str]) {
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(roots.iter().map(|root| (*root).to_owned()).collect()),
            ..Status::default()
        }))
        .await;
    let wanted = json!(roots);
    for _ in 0..100 {
        if server.agent_record(agent_id).await["allowed_library_roots"] == wanted {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the server never stored the roots {wanted}");
}

async fn library(browser: &mut Browser, agent_id: i64, root: &str) -> i64 {
    let response = browser
        .post(
            "/api/media-libraries",
            Some(json!({"name": format!("Library {}", rand_suffix()), "agent_id": agent_id, "root_path": root})),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    response.body["id"].as_i64().unwrap()
}

/// Plan `steps`; the planned job.
async fn plan(browser: &mut Browser, library_id: i64, steps: Value) -> Value {
    let response = browser
        .post(
            "/api/jobs",
            Some(json!({"media_library_id": library_id, "steps": steps})),
        )
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    assert_eq!(response.body["state"], "planned");
    response.body
}

async fn execute(browser: &mut Browser, job_id: i64) -> Value {
    let response = browser
        .post(&format!("/api/jobs/{job_id}/execute"), None)
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    // What a list has of it: not its plan, nor its results.
    assert_eq!(response.body["id"], job_id);
    assert!(
        response.body.get("operations").is_none(),
        "{}",
        response.body
    );
    assert!(response.body.get("results").is_none(), "{}", response.body);
    response.body
}

async fn job(browser: &mut Browser, job_id: i64) -> Value {
    let response = browser.get(&format!("/api/jobs/{job_id}")).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    response.body
}

/// The job, once it has finished.
async fn finished(browser: &mut Browser, job_id: i64) -> Value {
    for _ in 0..500 {
        let job = job(browser, job_id).await;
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

/// The job's log, or only the lines after `after`.
async fn log_lines(browser: &mut Browser, job_id: i64, after: Option<i64>) -> Vec<Value> {
    let uri = match after {
        Some(after) => format!("/api/jobs/{job_id}/log?after={after}"),
        None => format!("/api/jobs/{job_id}/log"),
    };
    let response = browser.get(&uri).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    response.body.as_array().unwrap().clone()
}

fn log_messages(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["message"].as_str().unwrap())
        .collect()
}

fn log_levels(lines: &[Value]) -> Vec<&str> {
    lines
        .iter()
        .map(|line| line["level"].as_str().unwrap())
        .collect()
}

/// The `job_changed` events for `job_id`, up to the one that finishes it,
/// skipping every other event.
async fn job_changes(events: &mut EventStream, job_id: i64) -> Vec<Value> {
    let mut changes = Vec::new();
    loop {
        let (_, event) = events.next_event().await;
        if event["type"] != "job_changed" || event["job_id"] != job_id {
            continue;
        }
        let done = matches!(
            event["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        );
        changes.push(event);
        if done {
            return changes;
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_plan_is_previewed_executed_on_the_agent_and_its_results_recorded(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("end-to-end");
    let rip = flac(b"\xff\xf8 the frames");
    scratch.file("Inbox/rip.flac", &rip);
    scratch.file("Inbox/old.log", b"an old log");
    let (agent_id, token) = host(&server, "library-host").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, &scratch.root_str()).await;
    let mut events = server.events().await;

    let planned = plan(
        &mut browser,
        library_id,
        json!([
            {"op": "move", "from": "Inbox/rip.flac", "to": "Utada Hikaru/First Love/01 - Automatic.flac",
             "sha256": sha256(&rip)},
            {"op": "write_tags", "path": "Utada Hikaru/First Love/01 - Automatic.flac",
             "set": [{"name": "TITLE", "value": "Automatic"}, {"name": "ARTIST", "value": "宇多田ヒカル"}]},
            {"op": "embed_cover", "path": "Utada Hikaru/First Love/01 - Automatic.flac",
             "image": base64(PNG), "mime_type": "image/png"},
            {"op": "write_sidecar", "path": "Utada Hikaru/First Love/cover.png", "content": base64(PNG)},
            {"op": "trash", "path": "Inbox/old.log", "sha256": sha256(b"an old log")},
            {"op": "rmdir", "path": "Inbox"},
        ]),
    )
    .await;
    let job_id = planned["id"].as_i64().unwrap();
    let root = scratch.root_str();
    let operations = planned["operations"].as_array().unwrap();
    // The dry run: absolute paths, the folders first, what each expects.
    assert_eq!(
        operations[0],
        json!({"op": "mkdir", "path": format!("{root}/Utada Hikaru/First Love")})
    );
    assert_eq!(
        operations[1],
        json!({
            "op": "move",
            "from": format!("{root}/Inbox/rip.flac"),
            "to": format!("{root}/Utada Hikaru/First Love/01 - Automatic.flac"),
            "expect": {"sha256": sha256(&rip)},
        })
    );
    assert_eq!(operations[2]["expect"], json!({"sha256": sha256(&rip)}));
    assert_eq!(operations[3]["expect"], json!({"written_by": 2}));
    assert_eq!(operations[5]["op"], "mkdir");
    assert!(
        operations[5]["path"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{root}/.discurator-trash/"))
    );
    assert_eq!(planned["total"], 8);
    assert_eq!(planned["done"], 0);
    assert_eq!(planned["agent_id"], agent_id);
    assert_eq!(planned["media_library_id"], library_id);
    // Planning touched nothing, and sent the Agent nothing.
    assert_eq!(scratch.tree(), ["Inbox", "Inbox/old.log", "Inbox/rip.flac"]);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(job(&mut browser, job_id).await["state"], "planned");

    let queued = execute(&mut browser, job_id).await;
    assert_eq!(queued["state"], "queued");
    let changes = job_changes(&mut events, job_id).await;
    let states: Vec<&str> = changes
        .iter()
        .map(|change| change["state"].as_str().unwrap())
        .collect();
    assert_eq!(states.first(), Some(&"planned"));
    assert_eq!(states.last(), Some(&"succeeded"));
    assert!(states.contains(&"queued") && states.contains(&"running"));
    // One for each operation as it ended.
    let progress: Vec<u64> = changes
        .iter()
        .filter(|change| change["state"] == "running")
        .map(|change| change["done"].as_u64().unwrap())
        .collect();
    assert_eq!(progress, (0..=8).collect::<Vec<_>>());
    assert_eq!(changes.last().unwrap()["total"], 8);
    // Each says what kind of job it is and where, for a filtered list.
    for change in &changes {
        assert_eq!(change["kind"], "manual", "{change}");
        assert_eq!(change["agent_id"], agent_id, "{change}");
        assert_eq!(change["media_library_id"], library_id, "{change}");
    }

    let done = job(&mut browser, job_id).await;
    assert_eq!(done["state"], "succeeded", "{done:#}");
    assert_eq!(done["error"], Value::Null);
    // What ran is exactly what the dry run showed.
    assert_eq!(done["operations"], planned["operations"]);
    assert_eq!(done["done"], 8);
    let results = done["results"].as_array().unwrap();
    assert_eq!(results.len(), 8);
    for (index, result) in results.iter().enumerate() {
        assert_eq!(result["operation"], index);
        assert_eq!(result["outcome"]["status"], "done", "{result}");
    }
    // The hashes recorded are the files' on disk.
    let track = scratch.read("Utada Hikaru/First Love/01 - Automatic.flac");
    assert_eq!(results[3]["outcome"]["file"]["sha256"], sha256(&track));
    assert_eq!(results[3]["outcome"]["file"]["size"], track.len());
    assert_eq!(
        results[2]["outcome"]["file"]["audio_sha256"],
        sha256(b"\xff\xf8 the frames")
    );
    assert_eq!(
        results[3]["outcome"]["file"]["audio_sha256"],
        sha256(b"\xff\xf8 the frames")
    );
    assert_eq!(results[4]["outcome"]["file"]["sha256"], sha256(PNG));
    assert!(track.ends_with(b"\xff\xf8 the frames"));
    assert!(done.get("log").is_none(), "the log is fetched on its own");
    let lines = log_lines(&mut browser, job_id, None).await;
    assert_eq!(
        log_messages(&lines),
        [
            "planned 8 operations",
            "queued",
            "handed to the Agent",
            "succeeded"
        ]
    );
    assert_eq!(log_levels(&lines), ["info"; 4]);
    let tree = scratch.tree();
    assert!(!scratch.exists("Inbox"), "{tree:?}");
    assert!(scratch.exists("Utada Hikaru/First Love/cover.png"));
    assert_eq!(
        tree.iter()
            .filter(|path| path.ends_with("/Inbox/old.log"))
            .count(),
        1,
        "{tree:?}"
    );
    assert!(
        !tree.iter().any(|path| path.contains(".dsc-")),
        "a temporary file was left: {tree:?}"
    );
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_for_an_offline_agent_waits_until_it_connects(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("offline");
    let (agent_id, token) = host(&server, "sometimes-on").await;
    // It reported its roots once, then went away.
    let (mut once, _) = server.connect(&token).await;
    allow(&server, &mut once, agent_id, &[&scratch.root_str()]).await;
    drop(once);
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, &scratch.root_str()).await;
    for _ in 0..100 {
        if server.agent_record(agent_id).await["online"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "write_sidecar", "path": "hello.txt", "content": base64(b"hello")}]),
    )
    .await;
    let job_id = planned["id"].as_i64().unwrap();
    assert_eq!(execute(&mut browser, job_id).await["state"], "queued");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(job(&mut browser, job_id).await["state"], "queued");
    assert!(!scratch.exists("hello.txt"));

    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let done = finished(&mut browser, job_id).await;
    assert_eq!(done["state"], "succeeded", "{done:#}");
    assert_eq!(scratch.read("hello.txt"), b"hello");
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_tree_changed_since_the_plan_fails_the_job_untouched(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("changed");
    let outside = scratch.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    scratch.file("a.flac", &flac(b"\xff\xf8a"));
    scratch.file("Album/b.txt", b"b");
    let (agent_id, token) = host(&server, "changing").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, &scratch.root_str()).await;

    // Planned against the file as it was...
    let moved = plan(
        &mut browser,
        library_id,
        json!([
            {"op": "write_sidecar", "path": "first.txt", "content": base64(b"1")},
            {"op": "move", "from": "a.flac", "to": "b.flac", "sha256": sha256(&flac(b"\xff\xf8a"))},
        ]),
    )
    .await;
    // ...which someone has retagged since.
    scratch.file("a.flac", &flac(b"\xff\xf8A"));
    execute(&mut browser, moved["id"].as_i64().unwrap()).await;
    let done = finished(&mut browser, moved["id"].as_i64().unwrap()).await;
    assert_eq!(done["state"], "failed");
    let results = done["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["outcome"]["status"], "done");
    assert_eq!(results[1]["outcome"]["status"], "refused");
    let error = done["error"].as_str().unwrap();
    assert!(error.contains("isn't what the plan expects"), "{error}");
    assert_eq!(done["done"], 1);
    assert_eq!(scratch.read("a.flac"), flac(b"\xff\xf8A"));
    assert!(!scratch.exists("b.flac"));

    // A folder swapped for a link out of the root after planning.
    let linked = plan(
        &mut browser,
        library_id,
        json!([{"op": "write_sidecar", "path": "Album/cover.jpg", "content": base64(b"jpeg")}]),
    )
    .await;
    std::fs::rename(
        scratch.root().join("Album"),
        scratch.root().join("Album.old"),
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, scratch.root().join("Album")).unwrap();
    execute(&mut browser, linked["id"].as_i64().unwrap()).await;
    let done = finished(&mut browser, linked["id"].as_i64().unwrap()).await;
    assert_eq!(done["state"], "failed");
    assert_eq!(done["results"][0]["outcome"]["status"], "refused");
    let error = done["error"].as_str().unwrap();
    assert!(error.contains("isn't under any of the allowed"), "{error}");
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn plans_are_checked_and_refused_where_nothing_may_be_written(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "checked").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music/lossless").await;

    let refused = |steps: Value| json!({"media_library_id": library_id, "steps": steps});
    for (body, status, message) in [
        (
            refused(json!([{"op": "move", "from": "a", "to": "b"}])),
            StatusCode::BAD_REQUEST,
            "step 0: sha256 is needed for a",
        ),
        (
            refused(json!([{"op": "mkdir", "path": "../etc"}])),
            StatusCode::BAD_REQUEST,
            "step 0: ../etc can't have",
        ),
        (
            refused(json!([{"op": "chmod", "path": "a"}])),
            StatusCode::BAD_REQUEST,
            "chmod",
        ),
        (
            refused(json!([])),
            StatusCode::BAD_REQUEST,
            "at least one step",
        ),
        (
            json!({"media_library_id": 999, "steps": [{"op": "mkdir", "path": "a"}]}),
            StatusCode::BAD_REQUEST,
            "no Media library 999",
        ),
    ] {
        let response = browser.post("/api/jobs", Some(body.clone())).await;
        assert_eq!(response.status, status, "{body}: {}", response.body);
        let got = response.body["message"].as_str().unwrap();
        assert!(got.contains(message), "{body}: {got}");
    }
    assert_eq!(
        browser.get("/api/jobs/12345").await.status,
        StatusCode::NOT_FOUND
    );
    let mut stranger = Browser::new(discurator_server::router(server.state.clone()));
    assert_eq!(
        stranger.get("/api/jobs/1").await.status,
        StatusCode::UNAUTHORIZED
    );

    // Planned and queued while the root was allowed...
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "a"}]),
    )
    .await;
    let queued = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "b"}]),
    )
    .await;
    execute(&mut browser, queued["id"].as_i64().unwrap()).await;
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command {
            command: Command::JobAvailable,
            ..
        }
    ));
    // ...then the Agent stops allowing it.
    allow(&server, &mut agent, agent_id, &[]).await;
    let response = browser
        .post(
            "/api/jobs",
            Some(refused(json!([{"op": "mkdir", "path": "c"}]))),
        )
        .await;
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    let response = browser
        .post(&format!("/api/jobs/{}/execute", planned["id"]), None)
        .await;
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    // The queued one fails when it would be handed out.
    agent.send(&AgentMessage::TakeJob).await;
    assert_eq!(agent.receive().await, ServerMessage::NoJob);
    let failed = job(&mut browser, queued["id"].as_i64().unwrap()).await;
    assert_eq!(failed["state"], "failed");
    let error = failed["error"].as_str().unwrap();
    assert!(error.contains("no longer allows"), "{error}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_is_cancelled_before_it_starts_or_between_operations(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "cancelling").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);

    // Planned: cancelled at once, and then it can't be executed.
    let planned = plan(&mut browser, library_id, steps.clone()).await;
    let id = planned["id"].as_i64().unwrap();
    let cancelled = browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
    assert_eq!(cancelled.status, StatusCode::OK);
    assert_eq!(cancelled.body["state"], "cancelled");
    assert_eq!(cancelled.body["stopped_by"], "user");
    assert!(
        cancelled.body.get("operations").is_none(),
        "{}",
        cancelled.body
    );
    for action in ["execute", "cancel"] {
        let response = browser
            .post(&format!("/api/jobs/{id}/{action}"), None)
            .await;
        assert_eq!(response.status, StatusCode::CONFLICT, "{action}");
    }
    let lines = log_lines(&mut browser, id, None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        "stopped by User before it started"
    );

    // Running: the Agent is asked to stop, and stops after an operation.
    let running = plan(&mut browser, library_id, steps).await;
    let id = running["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command {
            command: Command::JobAvailable,
            ..
        }
    ));
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    assert_eq!(handed.job_id.0, id);
    assert_eq!(json!(handed.operations), running["operations"]);
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation: 0,
            outcome: OperationOutcome::done(None),
        }))
        .await;
    // The progress has no answer: wait until it is recorded.
    agent.handled().await;
    let asked = browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
    assert_eq!(asked.status, StatusCode::OK);
    assert_eq!(asked.body["state"], "running");
    assert_eq!(asked.body["cancel_requested"], true);
    assert_eq!(asked.body["stopped_by"], "user");
    assert_eq!(asked.body["done"], 1);
    assert_eq!(asked.body["total"], 2);
    assert!(asked.body.get("operations").is_none(), "{}", asked.body);
    let ServerMessage::Command { command, .. } = agent.receive().await else {
        panic!("expected a command")
    };
    assert_eq!(
        command,
        Command::CancelJob {
            job_id: handed.job_id
        }
    );
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Cancelled,
        }))
        .await;
    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "cancelled");
    assert_eq!(done["stopped_by"], "user");
    assert_eq!(done["done"], 1);
    assert_eq!(done["results"].as_array().unwrap().len(), 1);
    // Being asked to stop and being stopped are warnings.
    let lines = log_lines(&mut browser, id, None).await;
    let levels: Vec<_> = log_messages(&lines)
        .into_iter()
        .zip(log_levels(&lines))
        .skip(3)
        .collect();
    assert_eq!(
        levels,
        [
            ("asked to stop after the operation in progress", "warning"),
            ("stopped by User after 1 of 2 operations", "warning"),
        ]
    );
    let page = browser.get("/api/jobs?state=cancelled").await.body;
    assert_eq!(page["jobs"][0]["stopped_by"], "user", "{page}");
}

/// A job nobody asked to stop, which its Agent ended as it shut down, and
/// those the server stops itself: neither says a User did. One asked to stop
/// that succeeded all the same wasn't stopped.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_the_server_stopped_says_so(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "stopping").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps = json!([{"op": "mkdir", "path": "a"}]);

    let mut ended = async |browser: &mut Browser, ask: bool, outcome: JobOutcome| {
        let id = plan(browser, library_id, steps.clone()).await["id"]
            .as_i64()
            .unwrap();
        execute(browser, id).await;
        agent.receive().await; // job_available
        agent.send(&AgentMessage::TakeJob).await;
        let ServerMessage::Job(handed) = agent.receive().await else {
            panic!("expected a job")
        };
        if ask {
            let asked = browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
            assert_eq!(asked.body["stopped_by"], "user");
            agent.receive().await; // cancel_job
        }
        if outcome == JobOutcome::Succeeded {
            agent
                .send(&AgentMessage::JobProgress(JobProgress {
                    job_id: handed.job_id,
                    operation: 0,
                    outcome: OperationOutcome::done(None),
                }))
                .await;
        }
        agent
            .send(&AgentMessage::JobFinished(JobFinished {
                job_id: handed.job_id,
                outcome,
            }))
            .await;
        finished(browser, id).await
    };
    let by_itself = ended(&mut browser, false, JobOutcome::Cancelled).await;
    assert_eq!(by_itself["state"], "cancelled");
    assert_eq!(by_itself["stopped_by"], "server");
    let lines = log_lines(&mut browser, by_itself["id"].as_i64().unwrap(), None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        "stopped after 0 of 1 operations"
    );
    let in_time = ended(&mut browser, true, JobOutcome::Succeeded).await;
    assert_eq!(in_time["state"], "succeeded");
    assert_eq!(in_time["stopped_by"], Value::Null);

    // Before it starts, as a Mirror does when it pauses; and the first to
    // ask is who stopped it.
    let id = plan(&mut browser, library_id, steps.clone()).await["id"]
        .as_i64()
        .unwrap();
    jobs::cancel(&pool, id, StoppedBy::Server).await.unwrap();
    assert!(jobs::cancel(&pool, id, StoppedBy::User).await.is_err());
    let stopped = job(&mut browser, id).await;
    assert_eq!(stopped["state"], "cancelled");
    assert_eq!(stopped["stopped_by"], "server");

    // One stopped before the server kept who did.
    sqlx::query("UPDATE jobs SET stopped_by = NULL WHERE id = $1")
        .bind(id)
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(job(&mut browser, id).await["stopped_by"], Value::Null);
}

/// An outcome of a `hash` of `content`, and of one that couldn't be read.
fn hashed(content: &[u8]) -> OperationOutcome {
    OperationOutcome::done(Some(discurator_protocol::FileHashes {
        size: content.len() as u64,
        sha256: discurator_protocol::Sha256::from_hex(&sha256(content)).unwrap(),
        audio_sha256: None,
        format: None,
        audio_bytes: None,
    }))
}

fn unreadable() -> OperationOutcome {
    OperationOutcome::Failed {
        message: "couldn't read it: Input/output error (os error 5)".to_owned(),
    }
}

/// A job that only hashes goes on past what can't be read (#1475), so more
/// may be done after it: the retry starts there all the same, not after as
/// many operations as were done.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_that_went_on_is_retried_from_the_first_not_done(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "went on").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps: Vec<Value> = ["a", "b", "c", "d"]
        .iter()
        .map(|path| json!({"op": "hash", "path": path}))
        .collect();
    let handed = hand_out(&mut browser, &mut agent, library_id, json!(steps)).await;
    let id = handed.0;
    for (operation, outcome) in [hashed(b"a"), unreadable(), hashed(b"c"), hashed(b"d")]
        .into_iter()
        .enumerate()
    {
        agent
            .send(&progress(handed, operation as u32, outcome))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed,
            outcome: JobOutcome::Failed {
                message: "1 of 4 files couldn't be checked: couldn't read it".to_owned(),
            },
        }))
        .await;
    let failed = finished(&mut browser, id).await;
    assert_eq!(
        (&failed["state"], &failed["done"]),
        (&json!("failed"), &json!(3))
    );
    let response = browser.post(&format!("/api/jobs/{id}/retry"), None).await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    let retried = job(&mut browser, response.body["id"].as_i64().unwrap()).await;
    let paths: Vec<&str> = retried["operations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|operation| operation["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["/srv/music/b", "/srv/music/c", "/srv/music/d"]);
    let lines = log_lines(&mut browser, id, None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        format!("retried as Job {}, from operation 1", retried["id"])
    );
}

/// The connection ends after a file that couldn't be read: the Agent had
/// gone on, so what it says late is recorded too, up to its last operation
/// (#1475).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_that_went_on_and_was_cut_off_is_told_the_rest(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "went on and off").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps: Vec<Value> = ["a", "b", "c", "d"]
        .iter()
        .map(|path| json!({"op": "hash", "path": path}))
        .collect();
    let handed = hand_out(&mut browser, &mut agent, library_id, json!(steps)).await;
    let id = handed.0;
    agent.send(&progress(handed, 0, unreadable())).await;
    agent.send(&progress(handed, 1, hashed(b"b"))).await;
    agent.handled().await;
    drop(agent);
    let ended = finished(&mut browser, id).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(
        ended["error"],
        "the Agent's connection ended during operation 2 of 4: it may or may not have been \
         carried out"
    );

    let cut_off = async || -> bool {
        sqlx::query_scalar("SELECT cut_off FROM jobs WHERE id = $1")
            .bind(id)
            .fetch_one(&pool)
            .await
            .unwrap()
    };
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    agent.send(&progress(handed, 1, hashed(b"b"))).await;
    agent.send(&progress(handed, 2, unreadable())).await;
    agent.handled().await;
    assert!(cut_off().await, "it may have gone on");
    agent.send(&progress(handed, 3, hashed(b"d"))).await;
    agent.handled().await;
    assert!(!cut_off().await, "that was the last");
    let told = job(&mut browser, id).await;
    assert_eq!(told["state"], "failed");
    assert_eq!(told["done"], 2);
    assert_eq!(told["results"].as_array().unwrap().len(), 4);

    // Cut off once everything is reported, nothing is unknown.
    let handed = hand_out(&mut browser, &mut agent, library_id, json!(steps[..2])).await;
    agent.send(&progress(handed, 0, unreadable())).await;
    agent.send(&progress(handed, 1, hashed(b"b"))).await;
    agent.handled().await;
    drop(agent);
    let ended = finished(&mut browser, handed.0).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(
        ended["error"],
        "the Agent's connection ended after the last operation, with 1 of 2 not done, before it \
         said how the Job ended"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_failed_job_is_retried_from_where_it_stopped(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "retrying").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    // The notes are written, then tagged twice: each write expects the file
    // the one before it left.
    let steps = json!([
        {"op": "mkdir", "path": "A"},
        {"op": "write_sidecar", "path": "A/notes.txt", "content": {"base64": "aGk="}},
        {"op": "write_tags", "path": "A/notes.txt", "set": [{"name": "TITLE", "value": "one"}]},
        {"op": "write_tags", "path": "A/notes.txt", "set": [{"name": "TITLE", "value": "two"}]},
    ]);
    let written = sha256(b"hi");

    // Nothing to retry while it is planned, and nothing once it succeeds.
    let planned = plan(&mut browser, library_id, steps.clone()).await;
    let id = planned["id"].as_i64().unwrap();
    let response = browser.post(&format!("/api/jobs/{id}/retry"), None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);

    // Stopped at the first write of tags.
    let handed = hand_out(&mut browser, &mut agent, library_id, steps).await;
    let id = handed.0;
    agent
        .send(&progress(handed, 0, OperationOutcome::done(None)))
        .await;
    agent
        .send(&progress(
            handed,
            1,
            OperationOutcome::done(Some(discurator_protocol::FileHashes {
                size: 2,
                sha256: discurator_protocol::Sha256::from_hex(&written).unwrap(),
                audio_sha256: None,
                format: None,
                audio_bytes: None,
            })),
        ))
        .await;
    agent
        .send(&progress(
            handed,
            2,
            OperationOutcome::Refused {
                message: "busy".to_owned(),
            },
        ))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed,
            outcome: JobOutcome::Failed {
                message: "operation 2 (write_tags): busy".to_owned(),
            },
        }))
        .await;
    assert_eq!(finished(&mut browser, id).await["state"], "failed");

    // The retry is the rest, from that write on: it expects the notes as
    // operation 1 reported them, and then the file its own first wrote.
    let response = browser.post(&format!("/api/jobs/{id}/retry"), None).await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    let retry = response.body;
    assert_eq!(retry["state"], "queued");
    assert_eq!(retry["kind"], "manual");
    assert_eq!(retry["retry_of"], id);
    assert_eq!(retry["retried_by"], Value::Null);
    assert_eq!(retry["total"], 2);
    assert!(retry.get("operations").is_none(), "{retry}");
    let retry_id = retry["id"].as_i64().unwrap();
    assert_eq!(job(&mut browser, id).await["retried_by"], retry_id);
    let retried = job(&mut browser, retry_id).await;
    assert_eq!(
        retried["operations"],
        json!([
            {"op": "write_tags", "path": "/srv/music/A/notes.txt", "expect": {"sha256": written},
             "set": [{"name": "TITLE", "value": "one"}], "remove": []},
            {"op": "write_tags", "path": "/srv/music/A/notes.txt", "expect": {"written_by": 0},
             "set": [{"name": "TITLE", "value": "two"}], "remove": []},
        ])
    );
    let lines = log_lines(&mut browser, retry_id, None).await;
    assert_eq!(
        log_messages(&lines)[1],
        format!("retries Job {id}, from its operation 2")
    );
    let lines = log_lines(&mut browser, id, None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        format!("retried as Job {retry_id}, from operation 2")
    );
    // Once retried, it is the retry that is retried.
    let response = browser.post(&format!("/api/jobs/{id}/retry"), None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains(&format!("as Job {retry_id}")),
        "{}",
        response.body
    );

    // The Agent is offered it, and carries out only those two.
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command {
            command: Command::JobAvailable,
            ..
        }
    ));
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    assert_eq!(handed.job_id.0, retry_id);
    assert_eq!(json!(handed.operations), retried["operations"]);
    for operation in 0..2 {
        agent
            .send(&progress(
                handed.job_id,
                operation,
                OperationOutcome::done(None),
            ))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    assert_eq!(finished(&mut browser, retry_id).await["state"], "succeeded");
    let response = browser
        .post(&format!("/api/jobs/{retry_id}/retry"), None)
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);

    // One cancelled before it started is retried whole, and can be planned
    // for a dry run first.
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "B"}]),
    )
    .await;
    let id = planned["id"].as_i64().unwrap();
    browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
    let response = browser
        .post(&format!("/api/jobs/{id}/retry?queue=false"), None)
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    assert_eq!(response.body["state"], "planned");
    assert_eq!(response.body["total"], 1);
    let response = browser.post("/api/jobs/999999/retry", None).await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_whose_connection_ends_fails_and_isnt_resumed(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "flaky").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]),
    )
    .await;
    let id = planned["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation: 0,
            outcome: OperationOutcome::done(None),
        }))
        .await;
    drop(agent);

    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "failed");
    let error = done["error"].as_str().unwrap();
    assert!(
        error.contains("the Agent's connection ended during operation 1 of 2"),
        "{error}"
    );
    assert_eq!(done["done"], 1);

    // A new connection doesn't get it again, and what it reports about it
    // is ignored.
    let (mut again, _) = server.connect(&token).await;
    again.send(&AgentMessage::TakeJob).await;
    assert_eq!(again.receive().await, ServerMessage::NoJob);
    again
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    again.send(&AgentMessage::TakeJob).await;
    assert_eq!(again.receive().await, ServerMessage::NoJob);
    assert_eq!(job(&mut browser, id).await["state"], "failed");
}

/// Plan `steps`, execute them, and take the job on `agent`: its id, as
/// handed out.
async fn hand_out(
    browser: &mut Browser,
    agent: &mut TestAgent,
    library_id: i64,
    steps: Value,
) -> discurator_protocol::JobId {
    let planned = plan(browser, library_id, steps).await;
    execute(browser, planned["id"].as_i64().unwrap()).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    handed.job_id
}

fn progress(
    job_id: discurator_protocol::JobId,
    operation: u32,
    outcome: OperationOutcome,
) -> AgentMessage {
    AgentMessage::JobProgress(JobProgress {
        job_id,
        operation,
        outcome,
    })
}

/// Ask for a job and get none: the server has read everything sent before.
async fn no_job(agent: &mut TestAgent) {
    agent.send(&AgentMessage::TakeJob).await;
    loop {
        match agent.receive().await {
            ServerMessage::NoJob => return,
            ServerMessage::Command { .. } => {}
            other => panic!("expected no_job, got {other:?}"),
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn progress_sent_again_after_a_connection_ended_is_recorded_once_and_in_order(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "reconnecting").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let three = json!([
        {"op": "mkdir", "path": "a"},
        {"op": "mkdir", "path": "b"},
        {"op": "mkdir", "path": "c"},
    ]);

    // Cut off during operation 1.
    let handed = hand_out(&mut browser, &mut agent, library_id, three.clone()).await;
    let id = handed.0;
    agent
        .send(&progress(handed, 0, OperationOutcome::done(None)))
        .await;
    drop(agent);
    let ended = finished(&mut browser, id).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(ended["done"], 1);

    // Reconnected, the Agent sends what it did again, all of it before it
    // asks for a job (once it asks, a job still cut off is settled from the
    // disk: #211). What the server heard, and what comes out of order, is
    // ignored; each next operation is recorded once, and the last one done
    // makes it a job that succeeded.
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&progress(handed, 0, OperationOutcome::noted("again")))
        .await;
    agent
        .send(&progress(handed, 2, OperationOutcome::noted("early")))
        .await;
    agent
        .send(&progress(handed, 1, OperationOutcome::done(None)))
        .await;
    agent
        .send(&progress(handed, 1, OperationOutcome::noted("twice")))
        .await;
    agent
        .send(&progress(handed, 2, OperationOutcome::done(None)))
        .await;
    no_job(&mut agent).await;
    let job_now = job(&mut browser, id).await;
    assert_eq!(job_now["state"], "succeeded", "{job_now:#}");
    assert_eq!(job_now["done"], 3);
    assert_eq!(job_now["error"], Value::Null);
    for result in 0..3 {
        assert_eq!(job_now["results"][result]["outcome"]["note"], Value::Null);
    }
    let lines = log_lines(&mut browser, id, None).await;
    let messages = log_messages(&lines);
    assert_eq!(
        messages[messages.len() - 3..],
        [
            "operation 1 was done: reported after the connection ended",
            "operation 2 was done: reported after the connection ended",
            "succeeded: every operation was done, the last reported after the connection ended",
        ],
        "{messages:?}"
    );

    // Every operation heard before the connection ended: it succeeded.
    let handed = hand_out(&mut browser, &mut agent, library_id, three.clone()).await;
    for operation in 0..3 {
        agent
            .send(&progress(handed, operation, OperationOutcome::done(None)))
            .await;
    }
    drop(agent);
    let ended = finished(&mut browser, handed.0).await;
    assert_eq!(ended["state"], "succeeded", "{ended:#}");
    let lines = log_lines(&mut browser, handed.0, None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        "succeeded: every operation was done; the Agent's connection ended before the Agent \
         said how the Job ended"
    );

    // One that wasn't done stopped the job there: nothing is unknown, and
    // nothing more is heard.
    let (mut agent, _) = server.connect(&token).await;
    let handed = hand_out(&mut browser, &mut agent, library_id, three).await;
    agent
        .send(&progress(
            handed,
            0,
            OperationOutcome::Refused {
                message: "something is there".to_owned(),
            },
        ))
        .await;
    drop(agent);
    let ended = finished(&mut browser, handed.0).await;
    assert_eq!(ended["state"], "failed");
    assert_eq!(
        ended["error"],
        "the Agent's connection ended after operation 0 wasn't done, before it said how the Job \
         ended"
    );
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&progress(handed, 1, OperationOutcome::done(None)))
        .await;
    no_job(&mut agent).await;
    assert_eq!(
        job(&mut browser, handed.0).await["results"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

/// `PUT` the library with `changes` over what it has.
async fn change_library(browser: &mut Browser, library_id: i64, changes: Value) {
    let uri = format!("/api/media-libraries/{library_id}");
    let mut library = browser.get(&uri).await.body;
    for (field, value) in changes.as_object().unwrap() {
        library[field] = value.clone();
    }
    let body = json!({
        "name": library["name"],
        "agent_id": library["agent_id"],
        "root_path": library["root_path"],
        "folder_pattern": library["folder_pattern"],
        "medium_pattern": library["medium_pattern"],
        "track_pattern": library["track_pattern"],
        "embed_front_cover": library["embed_front_cover"],
        "write_cover_sidecar": library["write_cover_sidecar"],
    });
    let response = browser.put(&uri, body).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_planned_before_its_library_moved_is_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "moving").await;
    let (other_id, other_token) = host(&server, "elsewhere").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let (mut other, _) = server.connect(&other_token).await;
    allow(&server, &mut other, other_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music/old").await;
    let steps = json!([{"op": "mkdir", "path": "a"}]);

    let planned = plan(&mut browser, library_id, steps.clone()).await;
    assert_eq!(planned["root_path"], "/srv/music/old");
    let queued = plan(&mut browser, library_id, steps.clone()).await;
    execute(&mut browser, queued["id"].as_i64().unwrap()).await;
    agent.receive().await; // job_available
    // The root moves on the same Agent, still under a root it allows.
    change_library(
        &mut browser,
        library_id,
        json!({"root_path": "/srv/music/new"}),
    )
    .await;

    // The planned one can't be executed, and stays planned...
    let response = browser
        .post(&format!("/api/jobs/{}/execute", planned["id"]), None)
        .await;
    assert_eq!(
        response.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        response.body
    );
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains("/srv/music/old") && message.contains("/srv/music/new"),
        "{message}"
    );
    assert_eq!(
        job(&mut browser, planned["id"].as_i64().unwrap()).await["state"],
        "planned"
    );
    // ...and the queued one fails instead of being handed out.
    agent.send(&AgentMessage::TakeJob).await;
    assert_eq!(agent.receive().await, ServerMessage::NoJob);
    let failed = job(&mut browser, queued["id"].as_i64().unwrap()).await;
    assert_eq!(failed["state"], "failed");
    let error = failed["error"].as_str().unwrap();
    assert!(error.contains("root moved"), "{error}");

    // Planned at the new root, it runs there.
    let replanned = plan(&mut browser, library_id, steps.clone()).await;
    assert_eq!(replanned["root_path"], "/srv/music/new");
    execute(&mut browser, replanned["id"].as_i64().unwrap()).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    assert_eq!(handed.job_id.0, replanned["id"].as_i64().unwrap());

    // Execute refuses a library moved to another Agent, as handing out does.
    let stranded = plan(&mut browser, library_id, steps).await;
    change_library(&mut browser, library_id, json!({"agent_id": other_id})).await;
    let response = browser
        .post(&format!("/api/jobs/{}/execute", stranded["id"]), None)
        .await;
    assert_eq!(
        response.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{}",
        response.body
    );
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains("another Agent"), "{message}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cancel_that_couldnt_be_sent_goes_with_the_next_progress(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "backlogged").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}, {"op": "mkdir", "path": "c"}]),
    )
    .await;
    let id = planned["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    let mut events = server.events().await;

    // Asked to stop, but the command never reached the socket (its outbox
    // was full): only the database knows.
    let Cancelling::Requested(change) = jobs::cancel(&server.state.db, id, StoppedBy::User)
        .await
        .unwrap()
    else {
        panic!("expected a running job")
    };
    assert!(change.cancel_requested);
    // The Agent's next progress is answered with the cancel.
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation: 0,
            outcome: OperationOutcome::done(None),
        }))
        .await;
    let ServerMessage::Command { command, .. } = agent.receive().await else {
        panic!("expected a command")
    };
    assert_eq!(
        command,
        Command::CancelJob {
            job_id: handed.job_id
        }
    );
    // The event says it is stopping.
    let changed = loop {
        let (_, event) = events.next_event().await;
        if event["type"] == "job_changed" && event["job_id"] == id {
            break event;
        }
    };
    assert_eq!(changed["cancel_requested"], true);
    assert_eq!(changed["done"], 1);
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Cancelled,
        }))
        .await;
    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "cancelled");
    assert_eq!(done["done"], 1);
}

/// A plan of one `write_sidecar` whose operations come to exactly `size`
/// bytes of JSON in a library at `root`, as steps to post.
fn sidecar_plan(root: &str, size: usize) -> (Value, Vec<Operation>) {
    let operation = |name: &str, bytes: usize| Operation::WriteSidecar {
        path: format!("{root}/{name}"),
        content: FileContent::base64(vec![0; bytes]),
        replaces: None,
    };
    let length = |operations: &[Operation]| serde_json::to_vec(operations).unwrap().len();
    let fixed = length(&[operation("a", 0)]) - 1;
    // Base64 comes in fours; the name makes up the rest.
    let bytes = (size - fixed - 1) / 4 * 3;
    let base = length(&[operation("", bytes)]);
    let name = "a".repeat(size - base);
    let operations = vec![operation(&name, bytes)];
    assert_eq!(length(&operations), size);
    let steps = json!([{"op": "write_sidecar", "path": name, "content": base64(&vec![0; bytes])}]);
    (steps, operations)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_plan_at_the_size_limit_is_accepted_and_one_over_it_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "sized").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;

    // Through the API.
    let (steps, _) = sidecar_plan("/srv/music", PLAN_MAX_BYTES);
    let at_limit = plan(&mut browser, library_id, steps).await;
    assert_eq!(at_limit["total"], 1);
    let (steps, _) = sidecar_plan("/srv/music", PLAN_MAX_BYTES + 1);
    let response = browser
        .post(
            "/api/jobs",
            Some(json!({"media_library_id": library_id, "steps": steps})),
        )
        .await;
    assert_eq!(
        response.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        response.body
    );
    let message = response.body["message"].as_str().unwrap();
    assert!(message.contains("12 MiB"), "{message}");
    // A body far over it is refused before it is read, as JSON too.
    let response = browser
        .post(
            "/api/jobs",
            Some(json!({"media_library_id": library_id, "steps": [
                {"op": "write_sidecar", "path": "big", "content": base64(&vec![0; PLAN_MAX_BYTES + (2 << 20)])},
            ]})),
        )
        .await;
    assert_eq!(
        response.status,
        StatusCode::PAYLOAD_TOO_LARGE,
        "{}",
        response.body
    );
    assert_eq!(response.body["code"], "too_large");

    // And for jobs the server makes itself.
    let new = |operations: Vec<Operation>| NewJob {
        kind: JobKind::Manual,
        agent_id,
        media_library_id: library_id,
        root_path: "/srv/music".to_owned(),
        operations,
        created_by: None,
    };
    let db = &server.state.db;
    let (_, operations) = sidecar_plan("/srv/music", PLAN_MAX_BYTES);
    jobs::create(db, new(operations), true).await.unwrap();
    let (_, operations) = sidecar_plan("/srv/music", PLAN_MAX_BYTES + 1);
    let error = jobs::create(db, new(operations), true).await.unwrap_err();
    assert!(matches!(error, ApiError::TooLarge(_)), "{error:?}");
    // Tag values count, as anything else in the plan does.
    let tags = Operation::WriteTags {
        path: "/srv/music/a.flac".to_owned(),
        expect: Expect::WrittenBy(0),
        set: vec![VorbisComment::new("COMMENT", "x".repeat(PLAN_MAX_BYTES))],
        remove: vec![],
    };
    let error = jobs::create(db, new(vec![tags]), true).await.unwrap_err();
    assert!(matches!(error, ApiError::TooLarge(_)), "{error:?}");
    // So does the number of operations.
    let mkdirs = |count: usize| {
        (0..count)
            .map(|index| Operation::Mkdir {
                path: format!("/srv/music/{index}"),
            })
            .collect::<Vec<_>>()
    };
    jobs::create(db, new(mkdirs(OPERATIONS_MAX)), false)
        .await
        .unwrap();
    let error = jobs::create(db, new(mkdirs(OPERATIONS_MAX + 1)), false)
        .await
        .unwrap_err();
    assert!(matches!(error, ApiError::BadRequest(_)), "{error:?}");
    // And a path outside the root it was planned against.
    let error = jobs::create(
        db,
        new(vec![Operation::Mkdir {
            path: "/srv/musicals/a".to_owned(),
        }]),
        false,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ApiError::BadRequest(_)), "{error:?}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn covers_are_embedded_only_in_a_library_that_embeds_them(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "embedding").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let embed = json!([
        {"op": "embed_cover", "path": "a.flac", "sha256": sha256(b"a"), "image": base64(PNG), "mime_type": "image/png"},
    ]);
    let sidecar = json!([{"op": "write_sidecar", "path": "cover.png", "content": base64(PNG)}]);

    // Queued while it embedded...
    let queued = plan(&mut browser, library_id, embed.clone()).await;
    execute(&mut browser, queued["id"].as_i64().unwrap()).await;
    agent.receive().await; // job_available
    change_library(
        &mut browser,
        library_id,
        json!({"embed_front_cover": false}),
    )
    .await;

    // ...then it doesn't: no new plan embeds, a sidecar is still fine.
    let response = browser
        .post(
            "/api/jobs",
            Some(json!({"media_library_id": library_id, "steps": embed})),
        )
        .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.body
    );
    let message = response.body["message"].as_str().unwrap();
    assert!(
        message.contains("step 0") && message.contains("doesn't embed front covers"),
        "{message}"
    );
    plan(&mut browser, library_id, sidecar).await;
    // Nor a job the server makes itself.
    let error = jobs::create(
        &server.state.db,
        NewJob {
            kind: JobKind::Manual,
            agent_id,
            media_library_id: library_id,
            root_path: "/srv/music".to_owned(),
            operations: vec![Operation::EmbedCover {
                path: "/srv/music/a.flac".to_owned(),
                expect: Expect::WrittenBy(0),
                image: FileContent::base64(PNG),
                mime_type: "image/png".to_owned(),
            }],
            created_by: None,
        },
        true,
    )
    .await
    .unwrap_err();
    assert!(matches!(error, ApiError::Unprocessable(_)), "{error:?}");
    // And the queued one fails instead of being handed out.
    agent.send(&AgentMessage::TakeJob).await;
    assert_eq!(agent.receive().await, ServerMessage::NoJob);
    let failed = job(&mut browser, queued["id"].as_i64().unwrap()).await;
    assert_eq!(failed["state"], "failed");
    let error = failed["error"].as_str().unwrap();
    assert!(error.contains("embeds a front cover"), "{error}");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_that_found_corrupted_audio_is_flagged(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "corrupting").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps = json!([
        {"op": "write_tags", "path": "a.flac", "sha256": sha256(b"a"), "set": [{"name": "TITLE", "value": "A"}]},
    ]);
    let clean = plan(&mut browser, library_id, steps.clone()).await;
    assert_eq!(clean["corrupted"], false);
    let planned = plan(&mut browser, library_id, steps).await;
    let id = planned["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    let mut events = server.events().await;
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation: 0,
            outcome: OperationOutcome::Corrupted {
                message: "rewriting a.flac changed its audio; it was left as it was".to_owned(),
                expected: discurator_protocol::Sha256([1; 32]),
                found: discurator_protocol::Sha256([2; 32]),
            },
        }))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Failed {
                message: "operation 0 (write_tags): rewriting a.flac changed its audio".to_owned(),
            },
        }))
        .await;
    let changes = job_changes(&mut events, id).await;
    assert!(
        changes.iter().all(|change| change["corrupted"] == true),
        "{changes:?}"
    );

    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "failed");
    assert_eq!(done["corrupted"], true);
    // The list finds it, and only it, by the flag.
    let listed = browser.get("/api/jobs?corrupted=true").await;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    assert_eq!(listed.body["total"], 1);
    assert_eq!(listed.body["jobs"][0]["id"], id);
    assert_eq!(listed.body["jobs"][0]["corrupted"], true);
    assert_eq!(listed.body["jobs"][0]["state"], "failed");
    assert!(listed.body["jobs"][0].get("operations").is_none());
    let listed = browser.get("/api/jobs?corrupted=false").await;
    assert_eq!(listed.body["total"], 1);
    assert_eq!(listed.body["jobs"][0]["id"], clean["id"]);
    let listed = browser.get("/api/jobs").await;
    assert_eq!(listed.body["total"], 2);
    // Newest first.
    assert_eq!(listed.body["jobs"][0]["id"], id);
    let listed = browser
        .get(&format!("/api/jobs?agent_id={agent_id}&state=planned"))
        .await;
    assert_eq!(listed.body["total"], 1);
    assert_eq!(listed.body["jobs"][0]["id"], clean["id"]);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn jobs_are_listed_by_agent_kind_and_any_of_several_states(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "listing").await;
    let (other_id, other_token) = host(&server, "listing elsewhere").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let (mut other, _) = server.connect(&other_token).await;
    allow(&server, &mut other, other_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let other_library_id = library(&mut browser, other_id, "/srv/music").await;
    let steps = json!([{"op": "mkdir", "path": "a"}]);
    let id = |job: &Value| job["id"].as_i64().unwrap();

    let planned = plan(&mut browser, library_id, steps.clone()).await;
    let queued = plan(&mut browser, library_id, steps.clone()).await;
    execute(&mut browser, id(&queued)).await;
    let cancelled = plan(&mut browser, library_id, steps.clone()).await;
    let response = browser
        .post(&format!("/api/jobs/{}/cancel", id(&cancelled)), None)
        .await;
    assert_eq!(response.status, StatusCode::OK);
    let elsewhere = plan(&mut browser, other_library_id, steps).await;

    let ids = |page: &Value| -> Vec<i64> {
        page["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["id"].as_i64().unwrap())
            .collect()
    };
    let list = async |browser: &mut Browser, query: &str| {
        let response = browser.get(&format!("/api/jobs?{query}")).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{query}: {}",
            response.body
        );
        response.body
    };
    // Any of several states: the ones not finished.
    let page = list(&mut browser, "state=planned&state=queued").await;
    assert_eq!(page["total"], 3);
    assert_eq!(ids(&page), [id(&elsewhere), id(&queued), id(&planned)]);
    let page = list(&mut browser, "state=cancelled").await;
    assert_eq!(ids(&page), [id(&cancelled)]);
    // With the Agent's.
    let page = list(
        &mut browser,
        &format!("agent_id={agent_id}&state=planned&state=queued"),
    )
    .await;
    assert_eq!(ids(&page), [id(&queued), id(&planned)]);
    // By kind.
    let page = list(&mut browser, "kind=manual").await;
    assert_eq!(page["total"], 4);
    assert_eq!(page["jobs"][0]["kind"], "manual");
    // Paging keeps the total.
    let page = list(&mut browser, "kind=manual&limit=1&offset=1").await;
    assert_eq!(page["total"], 4);
    assert_eq!(ids(&page), [id(&cancelled)]);
    for query in ["kind=bogus", "state=finished", "limit=0"] {
        let response = browser.get(&format!("/api/jobs?{query}")).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{query}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_jobs_log_is_followed_and_bounded(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "verbose").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let count = jobs::LOG_LINES_MAX as usize + 20;
    let steps: Vec<Value> = (0..count)
        .map(|index| json!({"op": "mkdir", "path": format!("d{index}")}))
        .collect();
    let planned = plan(&mut browser, library_id, json!(steps)).await;
    let id = planned["id"].as_i64().unwrap();
    let response = browser.get("/api/jobs/999999/log").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);

    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    // Following it: only the lines since the last one seen.
    let lines = log_lines(&mut browser, id, None).await;
    assert_eq!(
        log_messages(&lines),
        [
            &format!("planned {count} operations") as &str,
            "queued",
            "handed to the Agent"
        ]
    );
    let after = lines[1]["id"].as_i64().unwrap();
    assert_eq!(
        log_messages(&log_lines(&mut browser, id, Some(after)).await),
        ["handed to the Agent"]
    );
    let last = lines[2]["id"].as_i64().unwrap();
    assert!(log_lines(&mut browser, id, Some(last)).await.is_empty());

    // An Agent that goes on refusing every operation, at length.
    let long = "é".repeat(5000);
    for operation in 0..count {
        agent
            .send(&AgentMessage::JobProgress(JobProgress {
                job_id: handed.job_id,
                operation: operation as u32,
                outcome: OperationOutcome::Refused {
                    message: long.clone(),
                },
            }))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Failed {
                message: long.clone(),
            },
        }))
        .await;
    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "failed");
    let error = done["error"].as_str().unwrap();
    assert_eq!(
        error.len(),
        jobs::MESSAGE_MAX_BYTES - 1,
        "cut on a boundary"
    );
    assert!(error.ends_with('…'), "{error}");
    let results = done["results"].as_array().unwrap();
    assert_eq!(results.len(), count);
    for result in results {
        let message = result["outcome"]["message"].as_str().unwrap();
        assert!(message.len() <= jobs::MESSAGE_MAX_BYTES && message.ends_with('…'));
    }
    let lines = log_lines(&mut browser, id, None).await;
    let messages = log_messages(&lines);
    // The lines it keeps, then that the rest were left out, then the end.
    assert_eq!(messages.len(), jobs::LOG_LINES_MAX as usize + 1);
    assert!(
        messages[messages.len() - 2].starts_with("later lines are left out"),
        "{}",
        messages[messages.len() - 2]
    );
    assert!(messages[messages.len() - 1].starts_with("failed: éé"));
    assert!(messages[3].starts_with("operation 0 wasn't done: éé"));
    let levels = log_levels(&lines);
    assert_eq!(levels[..3], ["info"; 3]);
    assert_eq!(levels[3], "error");
    assert_eq!(levels[levels.len() - 2..], ["warning", "error"]);
    for message in messages {
        assert!(
            message.len() <= jobs::MESSAGE_MAX_BYTES,
            "{}",
            message.len()
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_asked_to_stop_whose_connection_ends_is_cancelled(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "vanishing").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]),
    )
    .await;
    let id = planned["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    agent
        .send(&AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation: 0,
            outcome: OperationOutcome::done(None),
        }))
        .await;
    // Asked twice: the command goes out each time, the log says it once.
    for _ in 0..2 {
        let asked = browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
        assert_eq!(asked.status, StatusCode::OK);
        assert_eq!(asked.body["state"], "running");
        assert_eq!(asked.body["cancel_requested"], true);
        let ServerMessage::Command { command, .. } = agent.receive().await else {
            panic!("expected a command")
        };
        assert_eq!(
            command,
            Command::CancelJob {
                job_id: handed.job_id
            }
        );
    }
    // The connection ends before the Agent says it stopped.
    drop(agent);

    let done = finished(&mut browser, id).await;
    assert_eq!(done["state"], "cancelled", "{done:#}");
    assert_eq!(done["error"], Value::Null);
    assert_eq!(done["done"], 1);
    let lines = log_lines(&mut browser, id, None).await;
    let messages = log_messages(&lines);
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.starts_with("asked to stop"))
            .count(),
        1,
        "{messages:?}"
    );
    let last = messages.last().unwrap();
    assert_eq!(
        *last,
        "stopped by User after 1 of 2 operations: the Agent's connection ended during operation 1 \
         of 2: it may or may not have been carried out"
    );
}

/// Mark the job running, as if handed out over a connection whose end was
/// never recorded.
async fn strand(pool: &PgPool, job_id: i64) {
    sqlx::query("UPDATE jobs SET state = 'running', started_at = now() WHERE id = $1")
        .bind(job_id)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_running_job_whose_agent_is_offline_ends_at_once(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "offline").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);
    let first = plan(&mut browser, library_id, steps.clone()).await["id"]
        .as_i64()
        .unwrap();
    let second = plan(&mut browser, library_id, steps).await["id"]
        .as_i64()
        .unwrap();
    drop(agent);
    for _ in 0..250 {
        if server.agent_record(agent_id).await["online"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    strand(&pool, first).await;
    strand(&pool, second).await;
    let mut events = server.events().await;

    // Stopped: nothing is running it, so it is stopped there and then.
    let response = browser
        .post(&format!("/api/jobs/{first}/cancel"), None)
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["state"], "cancelled");
    assert_eq!(response.body["cancel_requested"], true);
    let changes = job_changes(&mut events, first).await;
    assert_eq!(changes.last().unwrap()["state"], "cancelled");
    let lines = log_lines(&mut browser, first, None).await;
    assert_eq!(
        *log_messages(&lines).last().unwrap(),
        "stopped by User after 0 of 2 operations: its Agent was offline during operation 0 of 2: \
         it may or may not have been carried out"
    );

    // Not stopped: it ends when the Agent, back, asks for a job.
    let (mut agent, _) = server.connect(&token).await;
    agent.send(&AgentMessage::TakeJob).await;
    assert_eq!(agent.receive().await, ServerMessage::NoJob);
    let failed = job(&mut browser, second).await;
    assert_eq!(failed["state"], "failed");
    let error = failed["error"].as_str().unwrap();
    assert!(
        error.starts_with("the Agent asked for another Job during operation 0 of 2"),
        "{error}"
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_running_jobs_results_are_followed_without_its_plan(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "followed").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let steps: Vec<Value> = (0..5)
        .map(|index| json!({"op": "mkdir", "path": format!("d{index}")}))
        .collect();
    let id = plan(&mut browser, library_id, json!(steps)).await["id"]
        .as_i64()
        .unwrap();
    let results = async |browser: &mut Browser, query: &str| -> Value {
        let response = browser.get(&format!("/api/jobs/{id}/results{query}")).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{query}: {}",
            response.body
        );
        response.body
    };
    let operations = |body: &Value| -> Vec<u64> {
        body["results"]
            .as_array()
            .unwrap()
            .iter()
            .map(|result| result["operation"].as_u64().unwrap())
            .collect()
    };

    // Planned: the job, without its plan, and nothing carried out yet.
    let body = results(&mut browser, "").await;
    assert_eq!(body["job"]["id"], id);
    assert_eq!(body["job"]["state"], "planned");
    assert_eq!(body["job"]["total"], 5);
    assert!(body["job"].get("operations").is_none(), "{body}");
    assert_eq!(operations(&body), [] as [u64; 0]);

    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    let progress = |operation: u32, outcome: OperationOutcome| {
        AgentMessage::JobProgress(JobProgress {
            job_id: handed.job_id,
            operation,
            outcome,
        })
    };
    let done = OperationOutcome::done(None);
    agent.send(&progress(0, done.clone())).await;
    agent
        .send(&progress(1, OperationOutcome::noted("already a directory")))
        .await;
    let mut body = Value::Null;
    // Up to a minute: CI's database shares a slow disk.
    for _ in 0..6000 {
        body = results(&mut browser, "").await;
        if body["job"]["done"] == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(body["job"]["state"], "running");
    assert_eq!(operations(&body), [0, 1]);
    assert_eq!(body["results"][1]["outcome"]["note"], "already a directory");

    // Following: only the results after the last one seen.
    assert_eq!(operations(&results(&mut browser, "?after=0").await), [1]);
    assert_eq!(
        operations(&results(&mut browser, "?after=1").await),
        [] as [u64; 0]
    );
    // At most `limit` at once; 0 answers only the job.
    assert_eq!(operations(&results(&mut browser, "?limit=1").await), [0]);
    let body = results(&mut browser, "?limit=0").await;
    assert_eq!(operations(&body), [] as [u64; 0]);
    assert_eq!(body["job"]["done"], 2);

    // An operation that wasn't done is a result, but not done.
    agent
        .send(&progress(
            2,
            OperationOutcome::Refused {
                message: "d2 is a file".to_owned(),
            },
        ))
        .await;
    let mut body = Value::Null;
    // Up to a minute: CI's database shares a slow disk.
    for _ in 0..6000 {
        body = results(&mut browser, "?after=1").await;
        if !operations(&body).is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(operations(&body), [2]);
    assert_eq!(body["results"][0]["outcome"]["status"], "refused");
    assert_eq!(body["job"]["done"], 2);

    for query in ["?limit=1001", "?after=-1", "?after=x", "?bogus=1"] {
        let response = browser.get(&format!("/api/jobs/{id}/results{query}")).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{query}");
    }
    let response = browser.get("/api/jobs/999999/results").await;
    assert_eq!(response.status, StatusCode::NOT_FOUND);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_librarys_trash_is_recorded_shown_and_emptied(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("trash");
    scratch.file("a.flac", b"aaaa");
    scratch.file("Sub/b.flac", b"bbbbbb");
    scratch.file("keep.flac", b"keep");
    let (agent_id, token) = host(&server, "library-host").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, &scratch.root_str()).await;
    let trash_uri = format!("/api/media-libraries/{library_id}/trash");
    let empty_uri = format!("{trash_uri}/empty");

    // Nothing in it yet.
    let trash = browser.get(&trash_uri).await;
    assert_eq!(trash.status, StatusCode::OK);
    assert_eq!(
        trash.body,
        json!({"size": 0, "files": 0, "folders": [], "pending_job_ids": []})
    );
    let response = browser.post(&empty_uri, None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);

    // What a job trashes is recorded, by its trash folder.
    let planned = plan(
        &mut browser,
        library_id,
        json!([
            {"op": "trash", "path": "a.flac", "sha256": sha256(b"aaaa")},
            {"op": "trash", "path": "Sub/b.flac", "sha256": sha256(b"bbbbbb")},
        ]),
    )
    .await;
    execute(&mut browser, planned["id"].as_i64().unwrap()).await;
    let first = finished(&mut browser, planned["id"].as_i64().unwrap()).await;
    assert_eq!(first["state"], "succeeded", "{first}");
    let trash = browser.get(&trash_uri).await.body;
    assert_eq!(trash["size"], 10, "{trash}");
    assert_eq!(trash["files"], 2);
    let folder = trash["folders"][0]["path"].as_str().unwrap().to_owned();
    assert!(folder.starts_with(".discurator-trash/20"), "{folder}");
    assert!(scratch.exists(&format!("{folder}/Sub/b.flac")));
    let library = browser
        .get(&format!("/api/media-libraries/{library_id}"))
        .await
        .body;
    assert_eq!(library["trash_size"], 10);
    assert_eq!(library["trash_retention_days"], Value::Null);

    // An old folder: the same files, as if trashed years ago.
    let old = ".discurator-trash/2020-01-01T00-00-00Z";
    std::fs::rename(scratch.root().join(&folder), scratch.root().join(old)).unwrap();
    sqlx::query(
        "UPDATE trashed_files SET folder = $1, path = $1 || substr(path, length(folder) + 1),
                                  trashed_at = '2020-01-01T00:00:00Z'",
    )
    .bind(old)
    .execute(&pool)
    .await
    .unwrap();
    scratch.file(
        ".discurator-trash/2020-01-01T00-00-00Z/by hand.txt",
        b"mine",
    );
    // And a recent one.
    let planned = plan(
        &mut browser,
        library_id,
        json!([{"op": "trash", "path": "keep.flac", "sha256": sha256(b"keep")}]),
    )
    .await;
    execute(&mut browser, planned["id"].as_i64().unwrap()).await;
    finished(&mut browser, planned["id"].as_i64().unwrap()).await;
    let trash = browser.get(&trash_uri).await.body;
    let folders: Vec<&str> = trash["folders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|folder| folder["path"].as_str().unwrap())
        .collect();
    assert_eq!(folders[0], old, "{trash}");
    assert_eq!(folders.len(), 2);
    assert_eq!(trash["folders"][0]["trashed_at"], "2020-01-01T00:00:00Z");
    let recent = folders[1].to_owned();

    // The dry run: planned, removing only the old folder, nothing touched.
    let response = browser
        .post(&empty_uri, Some(json!({"older_than_days": 30})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    let emptying = response.body;
    assert_eq!(emptying["state"], "planned");
    assert_eq!(emptying["size"], 10);
    assert_eq!(emptying["folders"].as_array().unwrap().len(), 1);
    let job_id = emptying["job_id"].as_i64().unwrap();
    let planned = job(&mut browser, job_id).await;
    assert_eq!(planned["kind"], "empty_trash");
    assert_eq!(
        planned["operations"],
        json!([{"op": "remove", "path": format!("{}/{old}", scratch.root_str())}])
    );
    assert!(scratch.exists(old));
    // One at a time.
    let response = browser.post(&empty_uri, None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert_eq!(
        browser.get(&trash_uri).await.body["pending_job_ids"],
        json!([job_id])
    );
    execute(&mut browser, job_id).await;
    let emptied = finished(&mut browser, job_id).await;
    assert_eq!(emptied["state"], "succeeded", "{emptied}");
    // The folder went whole, with the file the server didn't know.
    assert!(!scratch.exists(old));
    assert!(scratch.exists(&recent));
    let trash = browser.get(&trash_uri).await.body;
    assert_eq!(trash["size"], 4, "{trash}");

    // Nothing else is that old.
    let response = browser
        .post(&empty_uri, Some(json!({"older_than_days": 30})))
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    // By age, by itself: a library that keeps its trash a day.
    sqlx::query("UPDATE media_libraries SET trash_retention_days = 1 WHERE id = $1")
        .bind(library_id)
        .execute(&pool)
        .await
        .unwrap();
    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert!(swept.is_empty(), "nothing is a day old yet: {swept:?}");
    // On request, everything, at once.
    let response = browser
        .post(&empty_uri, Some(json!({"execute": true})))
        .await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    assert_eq!(response.body["state"], "queued");
    let emptied = finished(&mut browser, response.body["job_id"].as_i64().unwrap()).await;
    assert_eq!(emptied["state"], "succeeded", "{emptied}");
    // The trash stays, empty; so does the folder a file was trashed from.
    assert_eq!(scratch.tree(), [".discurator-trash", "Sub"]);
    let trash = browser.get(&trash_uri).await.body;
    assert_eq!(trash["size"], 0, "{trash}");
    assert_eq!(
        browser
            .get(&format!("/api/media-libraries/{library_id}"))
            .await
            .body["trash_size"],
        0
    );

    // Nothing outside the trash can be removed, by any plan.
    for path in [
        "keep.flac",
        "Sub",
        ".discurator-trash",
        "Sub/.discurator-trash/x",
    ] {
        let response = browser
            .post(
                "/api/jobs",
                Some(json!({"media_library_id": library_id, "steps": [{"op": "remove", "path": path}]})),
            )
            .await;
        assert_eq!(
            response.status,
            StatusCode::BAD_REQUEST,
            "{path}: {}",
            response.body
        );
    }
    let made = jobs::create(
        &server.state.db,
        NewJob {
            kind: JobKind::Manual,
            agent_id,
            media_library_id: library_id,
            root_path: scratch.root_str(),
            operations: vec![Operation::Remove {
                path: format!("{}/Sub", scratch.root_str()),
            }],
            created_by: None,
        },
        false,
    )
    .await;
    assert!(matches!(made, Err(ApiError::BadRequest(_))), "{made:?}");
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_trash_is_emptied_by_age_by_itself(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("trash-age");
    scratch.file(".discurator-trash/2020-01-01T00-00-00Z/old.flac", b"old");
    let (agent_id, token) = host(&server, "library-host").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, &scratch.root_str()).await;
    // Out of range.
    let response = browser
        .put(
            &format!("/api/media-libraries/{library_id}"),
            json!({"name": "Aged", "agent_id": agent_id, "root_path": scratch.root_str(),
                   "trash_retention_days": 0}),
        )
        .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.body
    );
    let response = browser
        .put(
            &format!("/api/media-libraries/{library_id}"),
            json!({"name": "Aged", "agent_id": agent_id, "root_path": scratch.root_str(),
                   "trash_retention_days": 30}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["trash_retention_days"], 30);
    // A file a job trashed years ago, as recorded before this server knew.
    sqlx::query(
        "INSERT INTO trashed_files (media_library_id, path, folder, size, trashed_at)
         VALUES ($1, '.discurator-trash/2020-01-01T00-00-00Z/old.flac',
                 '.discurator-trash/2020-01-01T00-00-00Z', 3, '2020-01-01T00:00:00Z')",
    )
    .bind(library_id)
    .execute(&pool)
    .await
    .unwrap();

    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert_eq!(swept.len(), 1);
    let job = finished(&mut browser, swept[0]).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert_eq!(job["created_by"], Value::Null);
    assert_eq!(scratch.tree(), [".discurator-trash"]);
    // Once is enough.
    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert!(swept.is_empty());
    agent.stop().await;
}

/// What a job whose end-of-job step panicked (#565) has as its `error`.
fn panicked(job_id: i64) -> String {
    format!(
        "the server failed to settle what it did (it panicked: a fault made on purpose in \
         ending Job {job_id})"
    )
}

/// The job `job_id` ended without its end-of-job step: `failed`, with
/// `error` (which [`panicked`] starts), that as the last line of its log and
/// none saying it ended any other way, and no longer `cut_off`.
async fn failed_without_its_end(browser: &mut Browser, pool: &PgPool, job_id: i64, error: &str) {
    let ended = job(browser, job_id).await;
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert_eq!(ended["error"], error);
    let lines = log_lines(browser, job_id, None).await;
    let messages = log_messages(&lines);
    assert_eq!(messages.last().unwrap(), &format!("failed: {error}"));
    assert_eq!(*log_levels(&lines).last().unwrap(), "error");
    assert!(
        !messages
            .iter()
            .any(|line| line.starts_with("succeeded") || line.starts_with("stopped")),
        "{messages:?}"
    );
    let cut_off: bool = sqlx::query_scalar("SELECT cut_off FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_one(pool)
        .await
        .unwrap();
    assert!(!cut_off);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_whose_end_panics_fails_and_its_agent_stays_connected(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "steady").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let two = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);

    // The Agent's finish: the job fails, and the Agent hears its finish was
    // taken (the next take_job is answered). Sent again, it is ignored.
    let planned = plan(&mut browser, library_id, two.clone()).await;
    let id = planned["id"].as_i64().unwrap();
    discurator_server::faults::panic_when_ending(&pool, id, 1).await;
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    for operation in 0..2 {
        agent
            .send(&progress(
                handed.job_id,
                operation,
                OperationOutcome::done(None),
            ))
            .await;
    }
    let finish = AgentMessage::JobFinished(JobFinished {
        job_id: handed.job_id,
        outcome: JobOutcome::Succeeded,
    });
    agent.send(&finish).await;
    no_job(&mut agent).await;
    failed_without_its_end(&mut browser, &pool, id, &panicked(id)).await;
    agent.send(&finish).await;
    no_job(&mut agent).await;
    assert_eq!(job(&mut browser, id).await["state"], "failed");
    assert!(server.agent_record(agent_id).await["online"] == true);

    // A failure the Agent reported is kept beside it; and a retry whose end
    // panics both times (as the job's, and again as a failed job's) fails
    // the same way.
    let planned = plan(&mut browser, library_id, two).await;
    let id = planned["id"].as_i64().unwrap();
    discurator_server::faults::panic_when_ending(&pool, id, 1).await;
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    agent
        .send(&progress(handed.job_id, 0, OperationOutcome::done(None)))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Failed {
                message: "the disk is full".to_owned(),
            },
        }))
        .await;
    no_job(&mut agent).await;
    failed_without_its_end(
        &mut browser,
        &pool,
        id,
        &format!("{}; before that: the disk is full", panicked(id)),
    )
    .await;
    let response = browser.post(&format!("/api/jobs/{id}/retry"), None).await;
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    let retry = response.body["id"].as_i64().unwrap();
    discurator_server::faults::panic_when_ending(&pool, retry, 2).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected the retry")
    };
    assert_eq!(handed.job_id.0, retry);
    agent
        .send(&progress(handed.job_id, 0, OperationOutcome::done(None)))
        .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    no_job(&mut agent).await;
    failed_without_its_end(&mut browser, &pool, retry, &panicked(retry)).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_whose_end_panics_when_it_is_interrupted_or_cancelled_fails(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "interrupted").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let two = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);

    // Its connection ended: what it was in is unknown, but since the job
    // has ended without its end, nothing reported late is recorded.
    let planned = plan(&mut browser, library_id, two.clone()).await;
    let id = planned["id"].as_i64().unwrap();
    discurator_server::faults::panic_when_ending(&pool, id, 1).await;
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected a job")
    };
    agent
        .send(&progress(handed.job_id, 0, OperationOutcome::done(None)))
        .await;
    drop(agent);
    finished(&mut browser, id).await;
    failed_without_its_end(
        &mut browser,
        &pool,
        id,
        &format!(
            "{}; before that: the Agent's connection ended during operation 1 of 2: it may or \
             may not have been carried out",
            panicked(id)
        ),
    )
    .await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&progress(handed.job_id, 1, OperationOutcome::done(None)))
        .await;
    no_job(&mut agent).await;
    assert_eq!(job(&mut browser, id).await["done"], 1);

    // Still running when its Agent asks for another job.
    let handed = hand_out(&mut browser, &mut agent, library_id, two.clone()).await;
    discurator_server::faults::panic_when_ending(&pool, handed.0, 1).await;
    no_job(&mut agent).await;
    failed_without_its_end(
        &mut browser,
        &pool,
        handed.0,
        &format!(
            "{}; before that: the Agent asked for another Job during operation 0 of 2: it may \
             or may not have been carried out",
            panicked(handed.0)
        ),
    )
    .await;

    // Cancelled while queued.
    let planned = plan(&mut browser, library_id, two).await;
    let id = planned["id"].as_i64().unwrap();
    discurator_server::faults::panic_when_ending(&pool, id, 1).await;
    execute(&mut browser, id).await;
    let response = browser.post(&format!("/api/jobs/{id}/cancel"), None).await;
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    assert_eq!(response.body["state"], "failed");
    failed_without_its_end(&mut browser, &pool, id, &panicked(id)).await;
    no_job(&mut agent).await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_job_whose_end_panics_when_settled_late_or_by_a_check_fails(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "settling").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;

    // Cut off, then its last operation reported late: it would have
    // succeeded.
    let handed = hand_out(
        &mut browser,
        &mut agent,
        library_id,
        json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]),
    )
    .await;
    agent
        .send(&progress(handed, 0, OperationOutcome::done(None)))
        .await;
    drop(agent);
    finished(&mut browser, handed.0).await;
    discurator_server::faults::panic_when_ending(&pool, handed.0, 1).await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&progress(handed, 1, OperationOutcome::done(None)))
        .await;
    no_job(&mut agent).await;
    // It would have succeeded, so the error before it is gone.
    failed_without_its_end(&mut browser, &pool, handed.0, &panicked(handed.0)).await;
    assert_eq!(job(&mut browser, handed.0).await["done"], 2);

    // Cut off by an Agent that stopped, and settled by a check of the disk:
    // first the checked job's end panics, then the check's own.
    let sidecar =
        |name: &str| json!([{"op": "write_sidecar", "path": name, "content": base64(b"x")}]);
    for check_panics in [false, true] {
        let handed = hand_out(
            &mut browser,
            &mut agent,
            library_id,
            sidecar(&format!("{check_panics}.txt")),
        )
        .await;
        drop(agent);
        finished(&mut browser, handed.0).await;
        let (mut again, _) = server.connect(&token).await;
        again.send(&AgentMessage::TakeJob).await;
        let ServerMessage::Job(check) = again.receive().await else {
            panic!("expected the check")
        };
        assert_eq!(check.operations.len(), 1);
        let panicking = if check_panics {
            check.job_id.0
        } else {
            handed.0
        };
        discurator_server::faults::panic_when_ending(&pool, panicking, 1).await;
        again
            .send(&progress(
                check.job_id,
                0,
                OperationOutcome::noted("nothing there"),
            ))
            .await;
        again
            .send(&AgentMessage::JobFinished(JobFinished {
                job_id: check.job_id,
                outcome: JobOutcome::Succeeded,
            }))
            .await;
        // A check that failed isn't planned again.
        no_job(&mut again).await;
        no_job(&mut again).await;
        if check_panics {
            failed_without_its_end(
                &mut browser,
                &pool,
                check.job_id.0,
                &panicked(check.job_id.0),
            )
            .await;
            let cut_off: bool = sqlx::query_scalar("SELECT cut_off FROM jobs WHERE id = $1")
                .bind(handed.0)
                .fetch_one(&pool)
                .await
                .unwrap();
            assert!(cut_off, "the job it checks is still for a retry to settle");
        } else {
            assert_eq!(
                job(&mut browser, check.job_id.0).await["state"],
                "succeeded"
            );
            let error = format!(
                "{}; before that: the Agent's connection ended during operation 0 of 1: it may \
                 or may not have been carried out",
                panicked(handed.0)
            );
            failed_without_its_end(&mut browser, &pool, handed.0, &error).await;
        }
        agent = again;
    }
}

/// Cut off once a file has left a folder, by an Agent that was killed: the
/// check of the disk removes the folder, which no other plan would (#1243).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_check_removes_the_folders_a_job_cut_off_had_emptied(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "emptied").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let handed = hand_out(
        &mut browser,
        &mut agent,
        library_id,
        json!([
            {"op": "mkdir", "path": "new"},
            {"op": "rmdir", "path": "old/CD1"},
            {"op": "write_sidecar", "path": "new/a.txt", "content": base64(b"x")},
            {"op": "rmdir", "path": "old/CD2"},
            {"op": "rmdir", "path": "old"},
        ]),
    )
    .await;
    agent
        .send(&progress(handed, 0, OperationOutcome::done(None)))
        .await;
    drop(agent);
    finished(&mut browser, handed.0).await;

    let rmdir = |path: &str| Operation::Rmdir {
        path: format!("/srv/music/{path}"),
    };
    let (mut agent, _) = server.connect(&token).await;
    let written = discurator_protocol::FileHashes {
        size: 1,
        sha256: discurator_protocol::Sha256(sha2::Sha256::digest(b"x").into()),
        audio_sha256: None,
        format: None,
        audio_bytes: None,
    };
    let checks = [
        (
            vec![
                rmdir("old/CD1"),
                Operation::Hash {
                    path: "/srv/music/new/a.txt".to_owned(),
                },
            ],
            vec![
                OperationOutcome::noted("not there"),
                OperationOutcome::done(Some(written)),
            ],
            ("failed", 3),
        ),
        (
            vec![rmdir("old/CD2"), rmdir("old")],
            vec![
                OperationOutcome::done(None),
                OperationOutcome::kept("not empty, so kept", vec!["mine.txt".to_owned()]),
            ],
            ("succeeded", 5),
        ),
    ];
    for (operations, outcomes, (state, done)) in checks {
        agent.send(&AgentMessage::TakeJob).await;
        let ServerMessage::Job(check) = agent.receive().await else {
            panic!("expected a check")
        };
        assert_eq!(check.operations, operations);
        for (index, outcome) in outcomes.into_iter().enumerate() {
            agent
                .send(&progress(check.job_id, index as u32, outcome))
                .await;
        }
        agent
            .send(&AgentMessage::JobFinished(JobFinished {
                job_id: check.job_id,
                outcome: JobOutcome::Succeeded,
            }))
            .await;
        finished(&mut browser, check.job_id.0).await;
        let job = job(&mut browser, handed.0).await;
        assert_eq!((&job["state"], &job["done"]), (&json!(state), &json!(done)));
    }
    no_job(&mut agent).await;
    let log = browser
        .get(&format!("/api/jobs/{}/log", handed.0))
        .await
        .body;
    let said = |message: &str| {
        log.as_array()
            .unwrap()
            .iter()
            .any(|line| line["message"].as_str().unwrap().contains(message))
    };
    assert!(
        said("operation 1 was done: carried out by a check of the disk after the Agent stopped"),
        "{log}"
    );
    assert!(said("kept old, which still has mine.txt"), "{log}");
}

/// The Agent sends `message`, whose handling panics once (#594): it hears
/// `server_failed` back, and is still on its connection.
async fn panics_once(
    server: &Server,
    pool: &PgPool,
    agent: &mut TestAgent,
    agent_id: i64,
    message: Value,
) {
    let kind = message["type"].as_str().unwrap().to_owned();
    let message: AgentMessage = serde_json::from_value(message).unwrap();
    // A type this server doesn't know is read as `unknown`.
    let kind = if message == AgentMessage::Unknown {
        "unknown".to_owned()
    } else {
        kind
    };
    discurator_server::faults::panic_when_handling(pool, agent_id, &kind, 1).await;
    agent.send(&message).await;
    loop {
        match agent.receive().await {
            ServerMessage::Error(error) => {
                assert_eq!(error.code, discurator_protocol::ErrorCode::ServerFailed);
                assert_eq!(
                    error.message,
                    format!(
                        "the server failed to handle the {kind} message (it panicked: a fault \
                         made on purpose in handling a {kind} message)"
                    )
                );
                break;
            }
            ServerMessage::Command { .. } => {}
            other => panic!("expected an error for {kind}, got {other:?}"),
        }
    }
    agent.handled().await;
    assert_eq!(
        server.agent_record(agent_id).await["online"],
        true,
        "{kind}"
    );
}

/// Hand the Agent a job of two operations, which it carries out and
/// finishes: it succeeds.
async fn a_job_runs(browser: &mut Browser, agent: &mut TestAgent, library_id: i64) {
    let two = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);
    let handed = hand_out(browser, agent, library_id, two).await;
    for operation in 0..2 {
        agent
            .send(&progress(handed, operation, OperationOutcome::done(None)))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    no_job(agent).await;
    assert_eq!(job(browser, handed.0).await["state"], "succeeded");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_panic_handling_an_agents_message_keeps_it_on_its_connection(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "hardy").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let drive = json!({"device": "/dev/sr0"});

    // Each kind of message answered only with an error.
    for message in [
        json!({"type": "status", "drives": [], "allowed_library_roots": ["/srv/music"]}),
        json!({"type": "progress"}),
        json!({"type": "command_result", "command": 7, "outcome": {"status": "failed", "message": "stuck"}}),
        json!({"type": "disc", "drive": drive, "disc": null}),
        json!({"type": "rip_progress", "drive": drive, "disc_id": 7, "track": 2, "pass": "copy",
               "done": 100, "total": 1500, "tracks_done": 1, "tracks_total": 4}),
        json!({"type": "rip_ended", "drive": drive, "disc_id": 7,
               "outcome": {"status": "failed", "message": "the drive went away"}}),
        json!({"type": "hello", "protocol_version": discurator_protocol::PROTOCOL_VERSION,
               "agent_version": "0"}),
        json!({"type": "a_message_from_the_future"}),
    ] {
        panics_once(&server, &pool, &mut agent, agent_id, message).await;
    }
    a_job_runs(&mut browser, &mut agent, library_id).await;

    // Progress left unrecorded: the job goes on, and fails when it
    // finishes, short of an operation. The progress isn't sent again, since
    // the next take_job's answer confirms it; and the next job runs.
    let two = json!([{"op": "mkdir", "path": "a"}, {"op": "mkdir", "path": "b"}]);
    let handed = hand_out(&mut browser, &mut agent, library_id, two.clone()).await;
    agent
        .send(&progress(handed, 0, OperationOutcome::done(None)))
        .await;
    panics_once(
        &server,
        &pool,
        &mut agent,
        agent_id,
        json!({"type": "job_progress", "job_id": handed.0, "operation": 1,
               "outcome": {"status": "done"}}),
    )
    .await;
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    no_job(&mut agent).await;
    let ended = job(&mut browser, handed.0).await;
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert_eq!(ended["done"], 1);
    a_job_runs(&mut browser, &mut agent, library_id).await;

    // A Scan's files left out, likewise.
    panics_once(
        &server,
        &pool,
        &mut agent,
        agent_id,
        json!({"type": "scan_files", "job_id": 999, "operation": 0, "files": []}),
    )
    .await;
    a_job_runs(&mut browser, &mut agent, library_id).await;

    // A job's end left unrecorded: the job fails at once, saying so.
    let handed = hand_out(&mut browser, &mut agent, library_id, two.clone()).await;
    for operation in 0..2 {
        agent
            .send(&progress(handed, operation, OperationOutcome::done(None)))
            .await;
    }
    panics_once(
        &server,
        &pool,
        &mut agent,
        agent_id,
        json!({"type": "job_finished", "job_id": handed.0, "outcome": {"status": "succeeded"}}),
    )
    .await;
    let ended = job(&mut browser, handed.0).await;
    assert_eq!(ended["state"], "failed", "{ended:#}");
    assert_eq!(
        ended["error"],
        "the server failed to record how the Agent said the Job ended (it panicked: a fault \
         made on purpose in handling a job_finished message)"
    );
    no_job(&mut agent).await;
    a_job_runs(&mut browser, &mut agent, library_id).await;

    // Asking for a job: no job, and the next ask has it.
    let planned = plan(&mut browser, library_id, two).await;
    let id = planned["id"].as_i64().unwrap();
    execute(&mut browser, id).await;
    agent.receive().await; // job_available
    discurator_server::faults::panic_when_handling(&pool, agent_id, "take_job", 1).await;
    no_job(&mut agent).await;
    assert_eq!(job(&mut browser, id).await["state"], "queued");
    agent.send(&AgentMessage::TakeJob).await;
    let ServerMessage::Job(handed) = agent.receive().await else {
        panic!("expected the job")
    };
    assert_eq!(handed.job_id.0, id);
    for operation in 0..2 {
        agent
            .send(&progress(
                handed.job_id,
                operation,
                OperationOutcome::done(None),
            ))
            .await;
    }
    agent
        .send(&AgentMessage::JobFinished(JobFinished {
            job_id: handed.job_id,
            outcome: JobOutcome::Succeeded,
        }))
        .await;
    no_job(&mut agent).await;
    assert_eq!(job(&mut browser, id).await["state"], "succeeded");

    // A Rip: refused, so the Agent doesn't send it again.
    let rip = json!({
        "type": "rip", "disc_id": 5, "drive": {"device": "/dev/sr1"}, "read_offset": 6,
        "verification": {"verdict": "suspect", "accuraterip": {"status": "not_found"},
                         "ctdb": {"status": "not_found"}, "tracks": []},
        "log": "log",
    });
    discurator_server::faults::panic_when_handling(&pool, agent_id, "rip", 1).await;
    agent
        .send(&serde_json::from_value::<AgentMessage>(rip).unwrap())
        .await;
    let ServerMessage::RipReceipt(receipt) = agent.receive().await else {
        panic!("expected a receipt")
    };
    assert_eq!(receipt.disc_id, 5);
    assert_eq!(
        receipt.outcome,
        discurator_protocol::RipOutcome::Refused {
            message: "the server failed to record the Rip (it panicked: a fault made on purpose \
                      in handling a rip message); sending it again won't help"
                .to_owned()
        }
    );
    a_job_runs(&mut browser, &mut agent, library_id).await;
    assert_eq!(server.agent_record(agent_id).await["online"], true);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn failed_automatic_jobs_are_listed_until_retried_or_superseded(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent_id, token) = host(&server, "automatic").await;
    let (mut agent, _) = server.connect(&token).await;
    allow(&server, &mut agent, agent_id, &["/srv/music"]).await;
    let mut browser = server.browser();
    let library_id = library(&mut browser, agent_id, "/srv/music").await;
    let user_id: i64 = sqlx::query_scalar("SELECT id FROM users ORDER BY id LIMIT 1")
        .fetch_one(&pool)
        .await
        .unwrap();
    let release_id: i64 = sqlx::query_scalar(
        "WITH t AS (INSERT INTO texts (original) VALUES ('Automatic') RETURNING id),
              c AS (INSERT INTO artist_credits DEFAULT VALUES RETURNING id)
         INSERT INTO releases (title_id, artist_credit_id) SELECT t.id, c.id FROM t, c
         RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    let mut holdings = Vec::new();
    for number in 1..=2 {
        let holding_id: i64 = sqlx::query_scalar(
            "INSERT INTO holdings (release_id, media_library_id, number, folder)
             VALUES ($1, $2, $3, $4) RETURNING id",
        )
        .bind(release_id)
        .bind(library_id)
        .bind(number)
        .bind(format!("Automatic {number}"))
        .fetch_one(&pool)
        .await
        .unwrap();
        holdings.push(holding_id);
    }
    // A finished job, by SQL: who made it, whether a schedule did, what it
    // retried, and the Holding it was for.
    let job = async |kind: &str,
                     state: &str,
                     created_by: Option<i64>,
                     scheduled: bool,
                     retry_of: Option<i64>,
                     holding_id: Option<i64>|
           -> i64 {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO jobs (kind, agent_id, media_library_id, state, operations,
                               operation_count, created_by, finished_at, retry_of, scheduled)
             VALUES ($1::job_kind, $2, $3, $4::job_state, '[]', 0, $5, now(), $6, $7)
             RETURNING id",
        )
        .bind(kind)
        .bind(agent_id)
        .bind(library_id)
        .bind(state)
        .bind(created_by)
        .bind(retry_of)
        .bind(scheduled)
        .fetch_one(&pool)
        .await
        .unwrap();
        if let Some(holding_id) = holding_id {
            sqlx::query(
                "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
            )
            .bind(id)
            .bind(release_id)
            .bind(holding_id)
            .execute(&pool)
            .await
            .unwrap();
        }
        id
    };
    let (first, second) = (Some(holdings[0]), Some(holdings[1]));
    // A success on the first Holding before its failure doesn't supersede it.
    let earlier = job("holding_retag", "succeeded", None, false, None, first).await;
    let still_failed = job("holding_retag", "failed", None, false, None, first).await;
    // A failure on the second Holding, then a success of the same kind.
    let superseded = job("holding_retag", "failed", None, false, None, second).await;
    // A failure of another kind on it, which that success doesn't fix.
    let other_kind = job("holding_cover", "failed", None, false, None, second).await;
    job("holding_retag", "succeeded", None, false, None, second).await;
    // A failure someone retried: the retry is theirs, and failed too.
    let retried = job("settle_cut_off", "failed", None, false, None, None).await;
    let retry = job(
        "settle_cut_off",
        "failed",
        Some(user_id),
        false,
        Some(retried),
        None,
    )
    .await;
    // A User's failure, and a schedule's.
    let users = job("manual", "failed", Some(user_id), false, None, None).await;
    let scheduled = job("library_scan", "failed", None, true, None, None).await;

    let ids = async |browser: &mut Browser, query: &str| -> Vec<i64> {
        let response = browser.get(&format!("/api/jobs?{query}")).await;
        assert_eq!(
            response.status,
            StatusCode::OK,
            "{query}: {}",
            response.body
        );
        let jobs: Vec<i64> = response.body["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|job| job["id"].as_i64().unwrap())
            .collect();
        assert_eq!(response.body["total"], jobs.len(), "{query}");
        jobs
    };
    // The failures that still matter.
    assert_eq!(
        ids(&mut browser, "state=failed&automatic=true&superseded=false").await,
        [other_kind, still_failed]
    );
    assert_eq!(
        ids(&mut browser, "state=failed&automatic=true&superseded=true").await,
        [retried, superseded]
    );
    assert_eq!(
        ids(&mut browser, "state=failed&automatic=true").await,
        [retried, other_kind, superseded, still_failed]
    );
    assert_eq!(
        ids(&mut browser, "state=failed&automatic=false").await,
        [scheduled, users, retry]
    );
    // Without a state, the successes too.
    assert!(
        ids(&mut browser, "automatic=true&superseded=false")
            .await
            .contains(&earlier)
    );
    for query in ["automatic=maybe", "superseded=1x"] {
        let response = browser.get(&format!("/api/jobs?{query}")).await;
        assert_eq!(response.status, StatusCode::BAD_REQUEST, "{query}");
    }
}

/// The trash folder of what was planned long ago ([`long_ago`]).
const LONG_AGO: &str = ".discurator-trash/2020-01-01T00-00-00Z";

/// Trashing `path`, which has `content`: a dry run made in 2020.
async fn long_ago(
    pool: &PgPool,
    browser: &mut Browser,
    library_id: i64,
    (path, content): (&str, &[u8]),
) -> i64 {
    let planned = plan(
        browser,
        library_id,
        json!([{"op": "trash", "path": path, "sha256": sha256(content)}]),
    )
    .await;
    let id = planned["id"].as_i64().unwrap();
    sqlx::query(
        r"UPDATE jobs SET created_at = '2020-01-01T00:00:00Z',
              operations = regexp_replace(operations::text, '\.discurator-trash/[^/\x22]+', $2,
                                          'g')::jsonb
          WHERE id = $1",
    )
    .bind(id)
    .bind(LONG_AGO)
    .execute(pool)
    .await
    .unwrap();
    id
}

/// A library whose trash is kept for 30 days.
async fn kept_a_month(
    pool: &PgPool,
    browser: &mut Browser,
    agent_id: i64,
    scratch: &Scratch,
) -> i64 {
    let id = library(browser, agent_id, &scratch.root_str()).await;
    sqlx::query("UPDATE media_libraries SET trash_retention_days = 30 WHERE id = $1")
        .bind(id)
        .execute(pool)
        .await
        .unwrap();
    id
}

/// Everything in the trash went there `days` days ago.
async fn trashed_days_ago(pool: &PgPool, days: i32) {
    sqlx::query("UPDATE trashed_files SET trashed_at = now() - make_interval(days => $1)")
        .bind(days)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn what_waited_for_its_agent_is_kept_in_the_trash_from_when_it_went_there(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("trash-waited");
    scratch.file("a.flac", b"aaaa");
    let (agent_id, token) = host(&server, "library-host").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = kept_a_month(&pool, &mut browser, agent_id, &scratch).await;
    agent.stop().await;

    // Queued in 2020 for an Agent that is only back now.
    let id = long_ago(&pool, &mut browser, library_id, ("a.flac", b"aaaa")).await;
    execute(&mut browser, id).await;
    let before = chrono::Utc::now();
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let job = finished(&mut browser, id).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    let kept = format!("{LONG_AGO}/a.flac");
    assert!(scratch.exists(&kept));

    // It went there now, as the trash says.
    let uri = format!("/api/media-libraries/{library_id}/trash");
    let trash = browser.get(&uri).await.body;
    assert_eq!(trash["folders"][0]["path"], LONG_AGO, "{trash}");
    let at = trash["folders"][0]["trashed_at"].as_str().unwrap();
    assert!(
        at.parse::<chrono::DateTime<chrono::Utc>>().unwrap() >= before,
        "{trash}"
    );

    // So neither the sweep nor "older than" removes it, up to its last day.
    for days in [0, 29] {
        trashed_days_ago(&pool, days).await;
        assert_eq!(
            discurator_server::media_libraries::trash::sweep(&server.state)
                .await
                .unwrap(),
            Vec::<i64>::new(),
            "after {days} days"
        );
        let response = browser
            .post(
                &format!("{uri}/empty"),
                Some(json!({"older_than_days": 30})),
            )
            .await;
        assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    }
    trashed_days_ago(&pool, 31).await;
    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert_eq!(swept.len(), 1);
    let job = finished(&mut browser, swept[0]).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert!(!scratch.exists(LONG_AGO));
    agent.stop().await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_dry_run_executed_late_is_kept_though_its_folder_was_to_be_emptied(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let scratch = Scratch::new("trash-late");
    scratch.file("a.flac", b"aaaa");
    scratch.file("b.flac", b"bbbbbb");
    let (agent_id, token) = host(&server, "library-host").await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let mut browser = server.browser();
    let library_id = kept_a_month(&pool, &mut browser, agent_id, &scratch).await;

    // Two dry runs of the same second, whose files go to one folder. One was
    // executed at once, and its file is due.
    let first = long_ago(&pool, &mut browser, library_id, ("a.flac", b"aaaa")).await;
    let late = long_ago(&pool, &mut browser, library_id, ("b.flac", b"bbbbbb")).await;
    execute(&mut browser, first).await;
    let job = finished(&mut browser, first).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    trashed_days_ago(&pool, 31).await;

    // The sweep plans to empty it while the Agent is away. Then the other is
    // executed too, and runs first: it was planned first.
    agent.stop().await;
    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert_eq!(swept.len(), 1);
    execute(&mut browser, late).await;
    let agent = RealAgent::start(&server, agent_id, &token, &scratch.root()).await;
    let job = finished(&mut browser, late).await;
    assert_eq!(job["state"], "succeeded", "{job}");

    // The folder is removed whole, so it isn't: not by that job, nor by its
    // retry.
    let emptying = finished(&mut browser, swept[0]).await;
    assert_eq!(emptying["state"], "cancelled", "{emptying}");
    assert_eq!(emptying["stopped_by"], "server");
    let log = log_lines(&mut browser, swept[0], None).await;
    let why = log.last().unwrap()["message"].as_str().unwrap();
    assert!(
        why.starts_with("stopped before it started: files went into"),
        "{why}"
    );
    assert!(why.contains(LONG_AGO), "{why}");
    let response = browser
        .post(&format!("/api/jobs/{}/retry", swept[0]), None)
        .await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    let both = [format!("{LONG_AGO}/a.flac"), format!("{LONG_AGO}/b.flac")];
    assert!(both.iter().all(|path| scratch.exists(path)));
    assert_eq!(
        discurator_server::media_libraries::trash::sweep(&server.state)
            .await
            .unwrap(),
        Vec::<i64>::new()
    );

    // Its own month later, both go.
    trashed_days_ago(&pool, 31).await;
    let swept = discurator_server::media_libraries::trash::sweep(&server.state)
        .await
        .unwrap();
    assert_eq!(swept.len(), 1);
    let job = finished(&mut browser, swept[0]).await;
    assert_eq!(job["state"], "succeeded", "{job}");
    assert!(!scratch.exists(LONG_AGO));
    agent.stop().await;
}
