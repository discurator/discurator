//! Fetching the drive offset list from the web app (#431): an Administrator's
//! `POST /api/drive-offsets/fetch` asks a fake AccurateRip, writes the list
//! into the data directory, and looks every Drive's offset up again,
//! overrides kept. A bad answer (too big, too few drives, an error, nobody
//! there) changes nothing. The fake's page is made up here, in the real
//! page's shape: never a copy of it, which can't be committed.

use crate::support;

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{Router, extract::State, http::StatusCode, response::IntoResponse, routing::get};
use discurator_protocol::{AgentMessage, DriveReport, Status};
use discurator_server::{
    auth::{self, Identity, session},
    connections::Heartbeat,
    drive_offsets::{DriveOffsets, FILE_NAME, OffsetList, page::AccurateRip},
    router,
};
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{Browser, agent::Server};
use tokio::net::TcpListener;

/// What the fake AccurateRip answers.
#[derive(Clone, Copy)]
enum Answer {
    /// The list: the test's drives and a thousand more.
    List,
    /// A page with only the test's drives.
    TooFew,
    /// A page over 16 MB.
    TooBig,
    /// A 503.
    Failing,
}

/// A row of the page's table.
fn row(drive: &str, offset: &str, submissions: u32, agree: &str) -> String {
    format!(
        "<tr>\n <td><font face=\"Arial\" size=\"2\">{drive}</font></td>\n \
         <td><font size=\"2\">{offset}</font></td>\n \
         <td><font size=\"2\">{submissions}</font></td>\n \
         <td><font size=\"2\">{agree}</font></td>\n</tr>\n"
    )
}

/// A page in the shape of AccurateRip's, with made-up drives: the two the
/// test's Agent has (LG's under the list's name for HL-DT-ST), and `more`.
fn page(more: usize) -> String {
    let mut page = String::from(
        "<html><body><table>\n<tr>\n <td><font><b>CD Drive</b></font></td>\n \
         <td><font><b>Correction Offset</b></font></td>\n \
         <td><font><b>Submitted By</b></font></td>\n \
         <td><font><b>Percentage Agree</b></font></td>\n</tr>\n",
    );
    page.push_str(&row("LG Electronics - BD-RE BH16NS40", "+6", 2617, "100%"));
    page.push_str(&row(
        "ACME&nbsp;&nbsp; - DVD-RW   DRW-206",
        "+667",
        1065,
        "98%",
    ));
    for n in 0..more {
        page.push_str(&row(
            &format!("MADEUP   - DRIVE {n:04}"),
            &format!("{:+}", n as i32 % 700 - 350),
            n as u32 + 1,
            "100%",
        ));
    }
    page.push_str("</table></body></html>\n");
    page
}

/// A fake AccurateRip on a loopback address; its URL, and the switch for
/// its answer.
async fn fake_accuraterip() -> (String, Arc<Mutex<Answer>>) {
    let answer = Arc::new(Mutex::new(Answer::List));
    let app = Router::new()
        .route(
            "/driveoffsets.htm",
            get(|State(answer): State<Arc<Mutex<Answer>>>| async move {
                let answer = *answer.lock().unwrap();
                match answer {
                    Answer::List => page(1000).into_response(),
                    Answer::TooFew => page(10).into_response(),
                    Answer::TooBig => vec![b' '; 16 * 1024 * 1024 + 1].into_response(),
                    Answer::Failing => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                }
            }),
        )
        .with_state(answer.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, app).into_future());
    (format!("http://{address}/driveoffsets.htm"), answer)
}

/// A data directory of its own, removed afterwards.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "discurator-drive-offsets-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn list(&self) -> PathBuf {
        self.0.join(FILE_NAME)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A server keeping its list in `data`, fetching it from `url`.
async fn start(pool: &PgPool, data: &Path, url: &str) -> Server {
    let offsets =
        DriveOffsets::open(None, Some(data), AccurateRip::new(url, "Discurator/test")).unwrap();
    Server::start_configured(pool, Heartbeat::default(), OffsetList::default(), |state| {
        state.drive_offsets = offsets;
    })
    .await
}

fn lg() -> DriveReport {
    DriveReport {
        device: "/dev/sr0".to_owned(),
        vendor: "HL-DT-ST".to_owned(),
        model: "BD-RE BH16NS40".to_owned(),
        serial: Some("K9OF4AB1234".to_owned()),
        port: None,
    }
}

fn acme() -> DriveReport {
    DriveReport {
        device: "/dev/sr1".to_owned(),
        vendor: "ACME".to_owned(),
        model: "DVD-RW   DRW-206".to_owned(),
        serial: Some("A1".to_owned()),
        port: None,
    }
}

async fn drives(server: &Server, agent_id: i64) -> Vec<Value> {
    let response = server
        .browser()
        .get(&format!("/api/agents/{agent_id}/drives"))
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body.as_array().unwrap().clone()
}

async fn status(server: &Server) -> Value {
    let response = server.browser().get("/api/drive-offsets").await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    response.body
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_fetch_fills_in_unknown_offsets_and_keeps_overrides(pool: PgPool) {
    let (url, _) = fake_accuraterip().await;
    let scratch = Scratch::new("fills");
    let server = start(&pool, &scratch.0, &url).await;
    assert_eq!(
        status(&server).await,
        json!({"list": null, "kept": "data_directory"})
    );

    // Two Drives, both unknown without a list; one overridden by hand.
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg(), acme()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    let before = drives(&server, agent_id).await;
    assert!(before.iter().all(|d| d["offset_source"] == "unknown"));
    let acme_id = before[1]["id"].as_i64().unwrap();
    let response = server
        .browser()
        .patch(
            &format!("/api/drives/{acme_id}"),
            json!({"offset_override": 30}),
        )
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);

    let mut events = server.events().await;
    let response = server
        .browser()
        .post("/api/drive-offsets/fetch", None)
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let list = &response.body["list"];
    assert_eq!(list["drives"], 1002);
    assert_eq!(list["source"], url);
    assert!(list["fetched_at"].is_string(), "{list}");
    assert_eq!(response.body["kept"], "data_directory");
    // Only what the list is, never what it says.
    assert_eq!(
        response.body.as_object().unwrap().len(),
        2,
        "{}",
        response.body
    );
    assert_eq!(status(&server).await, response.body);

    // Both Drives' looked-up offsets changed, at once.
    let mut changed = Vec::new();
    for _ in 0..2 {
        let (_, event) = events.next_event().await;
        assert_eq!(event["type"], "drive_changed", "{event}");
        assert_eq!(event["agent_id"], agent_id);
        changed.push(event["drive_id"].as_i64().unwrap());
    }
    changed.sort();
    let mut ids: Vec<i64> = before.iter().map(|d| d["id"].as_i64().unwrap()).collect();
    ids.sort();
    assert_eq!(changed, ids);
    let after = drives(&server, agent_id).await;
    assert_eq!(after[0]["offset"], 6);
    assert_eq!(after[0]["offset_source"], "looked_up");
    // The override stays, and still wins.
    assert_eq!(after[1]["offset"], 30);
    assert_eq!(after[1]["offset_source"], "overridden");
    assert_eq!(after[1]["looked_up_offset"], 667);

    // It's in the data directory, with where and when it came from, and a
    // restart uses it.
    let written = std::fs::read_to_string(scratch.list()).unwrap();
    assert!(
        written.starts_with(&format!("# AccurateRip drive offsets from {url}, ")),
        "{written:.200}"
    );
    assert!(written.contains("LG Electronics\tBD-RE BH16NS40\t+6\t2617\t100\n"));
    let reopened = DriveOffsets::open(
        None,
        Some(&scratch.0),
        AccurateRip::new(&url, "Discurator/test"),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(reopened.status()).unwrap(),
        response.body
    );
    // Its Agent's next report agrees.
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg(), acme()]),
            ..Status::default()
        }))
        .await;
    agent.handled().await;
    assert_eq!(drives(&server, agent_id).await[0]["offset"], 6);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_bad_answer_changes_nothing(pool: PgPool) {
    let (url, answer) = fake_accuraterip().await;
    let scratch = Scratch::new("bad");
    let server = start(&pool, &scratch.0, &url).await;
    let response = server
        .browser()
        .post("/api/drive-offsets/fetch", None)
        .await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let good = status(&server).await;
    let file = std::fs::read(scratch.list()).unwrap();

    for (bad, code, status_code) in [
        (Answer::TooFew, "upstream", StatusCode::BAD_GATEWAY),
        (Answer::TooBig, "too_large", StatusCode::PAYLOAD_TOO_LARGE),
        (Answer::Failing, "upstream", StatusCode::BAD_GATEWAY),
    ] {
        *answer.lock().unwrap() = bad;
        let response = server
            .browser()
            .post("/api/drive-offsets/fetch", None)
            .await;
        assert_eq!(response.status, status_code, "{:?}", response.body);
        assert_eq!(response.body["code"], code);
        assert_eq!(status(&server).await, good);
        assert_eq!(std::fs::read(scratch.list()).unwrap(), file);
    }
    assert!(
        server
            .browser()
            .post("/api/drive-offsets/fetch", None)
            .await
            .body["message"]
            .as_str()
            .unwrap()
            .contains("AccurateRip answered with an error")
    );

    // Nobody there: likewise.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nowhere = format!("http://{}/driveoffsets.htm", closed.local_addr().unwrap());
    drop(closed);
    let unreachable = start(&pool, &scratch.0, &nowhere).await;
    assert_eq!(status(&unreachable).await, good);
    let response = unreachable
        .browser()
        .post("/api/drive-offsets/fetch", None)
        .await;
    assert_eq!(
        response.status,
        StatusCode::BAD_GATEWAY,
        "{:?}",
        response.body
    );
    assert_eq!(response.body["message"], "AccurateRip couldn't be reached");
    assert_eq!(std::fs::read(scratch.list()).unwrap(), file);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_an_admin_fetches_and_only_into_the_data_directory(pool: PgPool) {
    let (url, _) = fake_accuraterip().await;
    let scratch = Scratch::new("who");
    let server = start(&pool, &scratch.0, &url).await;

    // Someone who isn't an Administrator sees the state, but can't fetch.
    let user = auth::sign_in(
        &pool,
        &Identity {
            issuer: "https://idp.example.test".to_owned(),
            subject: "lee".to_owned(),
            name: "Lee".to_owned(),
            email: None,
        },
    )
    .await
    .unwrap();
    let token = session::create(&pool, user.id, support::SESSION_LIFETIME)
        .await
        .unwrap();
    let mut lee = Browser::new(router(server.state.clone()));
    lee.cookies.insert(session::COOKIE.to_owned(), token);
    assert_eq!(lee.get("/api/drive-offsets").await.status, StatusCode::OK);
    let response = lee.post("/api/drive-offsets/fetch", None).await;
    assert_eq!(
        response.status,
        StatusCode::FORBIDDEN,
        "{:?}",
        response.body
    );
    assert!(!scratch.list().exists());

    // A list the configuration names is the Administrator's own: left alone.
    let configured = scratch.0.join("mine.tsv");
    std::fs::write(&configured, "ACME\tCD-R 52X\t+48\t120\t100\n").unwrap();
    let offsets = DriveOffsets::open(
        Some(&configured),
        Some(&scratch.0),
        AccurateRip::new(&url, "Discurator/test"),
    )
    .unwrap();
    let mine = Server::start_configured(
        &pool,
        Heartbeat::default(),
        OffsetList::default(),
        |state| {
            state.drive_offsets = offsets;
        },
    )
    .await;
    let state = status(&mine).await;
    assert_eq!(state["kept"], "configured");
    assert_eq!(state["list"]["drives"], 1);
    assert_eq!(state["list"]["source"], Value::Null);
    let response = mine.browser().post("/api/drive-offsets/fetch", None).await;
    assert_eq!(
        response.status,
        StatusCode::UNPROCESSABLE_ENTITY,
        "{:?}",
        response.body
    );
    assert_eq!(
        std::fs::read_to_string(&configured).unwrap(),
        "ACME\tCD-R 52X\t+48\t120\t100\n"
    );
    assert!(!scratch.list().exists());

    // Without a data directory there is nowhere to keep it.
    let homeless = Server::start(&pool, Heartbeat::default()).await;
    assert_eq!(
        status(&homeless).await,
        json!({"list": null, "kept": "nowhere"})
    );
    let response = homeless
        .browser()
        .post("/api/drive-offsets/fetch", None)
        .await;
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
}
