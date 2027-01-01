//! Rips: a test Agent reports the Rips it made over the Agent WebSocket,
//! the server stores them with their logs, and each Disc's and Copy's rip
//! state follows from them, in the Copy responses and the Copy list's
//! filter.

use crate::support;

use axum::http::{StatusCode, header};
use discurator_protocol::{
    AgentMessage, C2Features, C2Layout, C2Setting, CacheFeatures, CacheSetting, CdText,
    CdTextFields, Command, CommandResult, DiscReport, DriveFeatures, DriveReport, DriveTarget,
    InsertedDisc, Lookup, Outcome, ReadRate, Reading, RipEndOutcome, RipEnded, RipOutcome, RipPass,
    RipReceipt, RipReport, RipVerification, ServerMessage, StartRip, Status, TrackCdText,
    TrackChecksums, TrackMatch, TrackVerification, Tray, Verdict,
};
use discurator_server::connections::Heartbeat;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::{
    Browser, EventStream, Response,
    agent::{Server, TestAgent},
};

const SR0: &str = "/dev/sr0";

fn lg() -> DriveReport {
    DriveReport {
        device: SR0.to_owned(),
        vendor: "HL-DT-ST".to_owned(),
        model: "BD-RE BH16NS40".to_owned(),
        serial: Some("K9OF4AB1234".to_owned()),
        port: None,
    }
}

fn id(value: &Value) -> i64 {
    value["id"]
        .as_i64()
        .unwrap_or_else(|| panic!("no id in {value}"))
}

fn ok(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::OK, "{}", response.body);
    response.body
}

fn created(response: Response) -> Value {
    assert_eq!(response.status, StatusCode::CREATED, "{}", response.body);
    response.body
}

/// A household with one two-disc Release and a Collection: its id and the
/// Release's.
async fn household(browser: &mut Browser) -> (i64, i64) {
    let artist = created(
        browser
            .post(
                "/api/artists",
                Some(json!({"name": {"original": "Cocteau Twins"}})),
            )
            .await,
    );
    let release = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Treasure"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [
                        {"position": 1, "tracks": [{"position": 1, "title": {"original": "Ivo"}}]},
                        {"position": 2, "tracks": [{"position": 1, "title": {"original": "Lorelei"}}]},
                    ],
                })),
            )
            .await,
    );
    let collection = created(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
    );
    (id(&collection), id(&release))
}

/// A Copy of `release` in `collection`: its id and its two Discs' ids.
async fn copy(browser: &mut Browser, collection: i64, release: i64) -> (i64, [i64; 2]) {
    let copy = created(
        browser
            .post(
                "/api/copies",
                Some(json!({"collection_id": collection, "release_id": release})),
            )
            .await,
    );
    let discs = &copy["discs"];
    (id(&copy), [id(&discs[0]), id(&discs[1])])
}

/// An Agent connected with the LG drive at `/dev/sr0`, once the server has
/// stored its report: its id and the socket.
async fn ripper(server: &Server) -> (i64, TestAgent) {
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            ..Status::default()
        }))
        .await;
    // The server handles one message at a time, so a rip sent after this
    // finds the Drive; wait for the report all the same, for the tests that
    // read the Drive over REST.
    for _ in 0..100 {
        let response = server
            .browser()
            .get(&format!("/api/agents/{agent_id}/drives"))
            .await;
        if response.body.as_array().is_some_and(|d| !d.is_empty()) {
            return (agent_id, agent);
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("the Agent's Drives were never stored");
}

fn track(number: u8, clean: bool, matched: bool) -> TrackVerification {
    TrackVerification {
        number,
        verdict: Verdict::Suspect,
        checksums: TrackChecksums {
            accuraterip_v1: 0x284f_c705,
            accuraterip_v2: 0xdc77_f9ab,
            ctdb: 0xffff_fffe,
        },
        clean,
        accuraterip: if matched {
            TrackMatch::Matched {
                confidence: 12,
                offset: 0,
            }
        } else {
            TrackMatch::Absent
        },
        ctdb: TrackMatch::Absent,
    }
}

/// Evidence that comes to `verdict`.
fn verification(verdict: Verdict) -> RipVerification {
    let (lookup, tracks) = match verdict {
        Verdict::Accurate => (Lookup::Found, vec![track(1, true, true)]),
        Verdict::Secure => (Lookup::NotFound, vec![track(1, true, false)]),
        Verdict::Suspect => (Lookup::NotFound, vec![track(1, false, false)]),
    };
    let verification = RipVerification::new(lookup, Lookup::NotFound, tracks);
    assert_eq!(verification.verdict, verdict);
    verification
}

fn report(disc_id: i64, verdict: Verdict) -> RipReport {
    RipReport {
        disc_id,
        drive: DriveTarget::new(SR0),
        read_offset: 6,
        verification: verification(verdict),
        log: format!("Discurator rip log\nDisc {disc_id}\nVerdict: {verdict:?}\n"),
        staged: None,
        spooled: None,
        read_rates: Vec::new(),
    }
}

/// A stretch of 6 seconds' clean reading from `start` at `times` 1x.
fn rate(pass: RipPass, start: u32, times: f64) -> ReadRate {
    ReadRate {
        pass,
        start,
        sectors: (times * 75.0 * 6.0).round() as u32,
        took_ms: 6000,
    }
}

/// Rip `disc_id` with these read rates; the new Rip's id.
async fn rip_at(agent: &mut TestAgent, disc_id: i64, read_rates: Vec<ReadRate>) -> i64 {
    let report = RipReport {
        read_rates,
        ..report(disc_id, Verdict::Secure)
    };
    match send(agent, &report).await {
        RipOutcome::Recorded { rip_id } => rip_id,
        other => panic!("expected the Rip to be recorded, got {other:?}"),
    }
}

/// Send `report` and read the server's receipt for it.
async fn send(agent: &mut TestAgent, report: &RipReport) -> RipOutcome {
    agent.send(&AgentMessage::Rip(report.clone())).await;
    receipt(agent, report.disc_id, &report.drive).await
}

/// The server's receipt for the report of `disc_id` in `drive`.
async fn receipt(agent: &mut TestAgent, disc_id: i64, drive: &DriveTarget) -> RipOutcome {
    match agent.receive().await {
        ServerMessage::RipReceipt(RipReceipt {
            disc_id: answered,
            drive: answered_drive,
            outcome,
        }) => {
            assert_eq!(answered, disc_id);
            assert_eq!(&answered_drive, drive);
            outcome
        }
        other => panic!("expected a rip receipt, got {other:?}"),
    }
}

/// Rip `disc_id` to `verdict`; the new Rip's id.
async fn rip(agent: &mut TestAgent, disc_id: i64, verdict: Verdict) -> i64 {
    match send(agent, &report(disc_id, verdict)).await {
        RipOutcome::Recorded { rip_id } => rip_id,
        other => panic!("expected the Rip to be recorded, got {other:?}"),
    }
}

/// The message of a refused report.
async fn refused(agent: &mut TestAgent, report: &RipReport) -> String {
    match send(agent, report).await {
        RipOutcome::Refused { message } => message,
        other => panic!("expected the report to be refused, got {other:?}"),
    }
}

/// The Copy's rip state and its Discs', in order.
async fn states(browser: &mut Browser, copy: i64) -> (String, Vec<String>) {
    let copy = ok(browser.get(&format!("/api/copies/{copy}")).await);
    let discs = copy["discs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|disc| disc["rip_state"].as_str().unwrap().to_owned())
        .collect();
    (copy["rip_state"].as_str().unwrap().to_owned(), discs)
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agents_rip_report_is_stored_with_its_log(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, second]) = copy(&mut browser, collection, release).await;
    let (agent_id, mut agent) = ripper(&server).await;
    let drives = ok(browser.get(&format!("/api/agents/{agent_id}/drives")).await);
    let drive_id = id(&drives[0]);
    let mut events: EventStream = server.events().await;

    let sent = report(first, Verdict::Secure);
    let rip_id = match send(&mut agent, &sent).await {
        RipOutcome::Recorded { rip_id } => rip_id,
        other => panic!("expected the Rip to be recorded, got {other:?}"),
    };

    let (_, event) = events.next_event().await;
    assert_eq!(
        event,
        json!({
            "type": "rip_recorded",
            "rip_id": rip_id,
            "disc_id": first,
            "copy_id": copy_id,
            "collection_id": collection,
            "release_id": release,
            "verdict": "secure",
        })
    );

    let stored = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(stored["id"], rip_id);
    assert_eq!(stored["disc_id"], first);
    assert_eq!(stored["copy_id"], copy_id);
    assert_eq!(stored["drive_id"], drive_id);
    assert_eq!(stored["drive_vendor"], "HL-DT-ST");
    assert_eq!(stored["drive_model"], "BD-RE BH16NS40");
    assert_eq!(stored["read_offset"], 6);
    assert_eq!(stored["verdict"], "secure");
    assert_eq!(
        stored["verification"],
        serde_json::to_value(&sent.verification).unwrap()
    );
    // CRCs are u32: one above i32::MAX comes back as it went.
    assert_eq!(
        stored["verification"]["tracks"][0]["checksums"]["ctdb"],
        0xffff_fffe_u32
    );
    assert!(stored["ripped_at"].is_string(), "{stored}");
    assert!(stored.get("log").is_none(), "the log has its own route");

    let listed = ok(browser.get(&format!("/api/copies/{copy_id}/rips")).await);
    assert_eq!(listed, json!([stored]));

    let log = browser
        .get_raw(&format!("/api/rips/{rip_id}/log"), &[])
        .await;
    assert_eq!(log.status, StatusCode::OK);
    assert_eq!(
        log.headers[header::CONTENT_TYPE],
        "text/plain; charset=utf-8"
    );
    assert_eq!(std::str::from_utf8(&log.body).unwrap(), sent.log);

    let (copy_state, disc_states) = states(&mut browser, copy_id).await;
    assert_eq!(disc_states, ["secure", "not_ripped"]);
    assert_eq!(copy_state, "not_ripped");
    let _ = second;

    assert_eq!(
        browser.get("/api/rips/999999").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browser.get("/api/rips/999999/log").await.status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        browser.get("/api/copies/999999/rips").await.status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disc_takes_its_best_rip(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    assert_eq!(states(&mut browser, copy_id).await.1[0], "not_ripped");
    let suspect = rip(&mut agent, first, Verdict::Suspect).await;
    assert_eq!(states(&mut browser, copy_id).await.1[0], "suspect");
    let secure = rip(&mut agent, first, Verdict::Secure).await;
    assert_eq!(states(&mut browser, copy_id).await.1[0], "secure");
    // A worse Rip later doesn't make it worse.
    rip(&mut agent, first, Verdict::Suspect).await;
    assert_eq!(states(&mut browser, copy_id).await.1[0], "secure");
    let accurate = rip(&mut agent, first, Verdict::Accurate).await;
    assert_eq!(states(&mut browser, copy_id).await.1[0], "accurate");

    // Every Rip is kept, the Disc's in Media order and newest first.
    let listed = ok(browser.get(&format!("/api/copies/{copy_id}/rips")).await);
    let ids: Vec<i64> = listed.as_array().unwrap().iter().map(id).collect();
    assert_eq!(ids.len(), 4);
    assert_eq!(ids[0], accurate);
    assert!(ids.contains(&suspect) && ids.contains(&secure));

    // Deleting the best one falls back to the next best.
    assert_eq!(
        browser
            .delete(&format!("/api/rips/{accurate}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(states(&mut browser, copy_id).await.1[0], "secure");
    assert_eq!(
        browser
            .delete(&format!("/api/rips/{accurate}"))
            .await
            .status,
        StatusCode::NOT_FOUND
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_copy_takes_its_worst_disc(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, second]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    let state = |states: (String, Vec<String>)| states.0;
    assert_eq!(state(states(&mut browser, copy_id).await), "not_ripped");
    // A Disc still to rip holds the Copy back, however good the rest.
    rip(&mut agent, first, Verdict::Accurate).await;
    assert_eq!(state(states(&mut browser, copy_id).await), "not_ripped");
    rip(&mut agent, second, Verdict::Suspect).await;
    assert_eq!(state(states(&mut browser, copy_id).await), "suspect");
    rip(&mut agent, second, Verdict::Secure).await;
    assert_eq!(state(states(&mut browser, copy_id).await), "secure");
    rip(&mut agent, second, Verdict::Accurate).await;
    assert_eq!(
        states(&mut browser, copy_id).await,
        (
            "accurate".to_owned(),
            vec!["accurate".to_owned(), "accurate".to_owned()]
        )
    );
    // The list's Copies carry it too.
    let page = ok(browser.get("/api/copies").await);
    assert_eq!(page["copies"][0]["rip_state"], "accurate");
    assert_eq!(page["copies"][0]["discs"][1]["rip_state"], "accurate");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn copies_are_filtered_by_rip_state(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, mut agent) = ripper(&server).await;

    let (unripped, _) = copy(&mut browser, collection, release).await;
    let (accurate, [a1, a2]) = copy(&mut browser, collection, release).await;
    rip(&mut agent, a1, Verdict::Accurate).await;
    rip(&mut agent, a2, Verdict::Accurate).await;
    let (secure, [s1, s2]) = copy(&mut browser, collection, release).await;
    rip(&mut agent, s1, Verdict::Accurate).await;
    rip(&mut agent, s2, Verdict::Secure).await;
    rip(&mut agent, s2, Verdict::Suspect).await;
    let (suspect, [u1, u2]) = copy(&mut browser, collection, release).await;
    rip(&mut agent, u1, Verdict::Suspect).await;
    rip(&mut agent, u2, Verdict::Accurate).await;
    let (half, [h1, _]) = copy(&mut browser, collection, release).await;
    rip(&mut agent, h1, Verdict::Accurate).await;

    for (query, expected) in [
        ("", vec![unripped, accurate, secure, suspect, half]),
        ("rip_state=accurate", vec![accurate]),
        ("rip_state=secure", vec![secure]),
        ("rip_state=suspect", vec![suspect]),
        ("rip_state=not_ripped", vec![unripped, half]),
        (
            "rip_state=accurate&rip_state=secure",
            vec![accurate, secure],
        ),
        (
            "rip_state=suspect&rip_state=not_ripped",
            vec![unripped, suspect, half],
        ),
        (
            &format!("rip_state=accurate&collection_id={collection}") as &str,
            vec![accurate],
        ),
    ] {
        let page = ok(browser.get(&format!("/api/copies?{query}")).await);
        let ids: Vec<i64> = page["copies"].as_array().unwrap().iter().map(id).collect();
        assert_eq!(ids, expected, "{query}");
        assert_eq!(page["total"], expected.len(), "{query}");
    }

    // The summary counts each state as the filter does.
    let summary = ok(browser
        .get(&format!("/api/copies/summary?collection_id={collection}"))
        .await);
    assert_eq!(
        summary["rip_states"],
        json!({"accurate": 1, "secure": 1, "suspect": 1, "not_ripped": 2})
    );

    let response = browser.get("/api/copies?rip_state=ripped").await;
    assert_eq!(
        response.status,
        StatusCode::BAD_REQUEST,
        "{}",
        response.body
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_ripped_copy_is_deleted_only_after_its_rips(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, second]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;
    let one = rip(&mut agent, first, Verdict::Accurate).await;
    let two = rip(&mut agent, second, Verdict::Suspect).await;

    let response = browser.delete(&format!("/api/copies/{copy_id}")).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert_eq!(response.body["code"], "conflict");
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("2 Rips"),
        "{}",
        response.body
    );

    let mut events = server.events().await;
    assert_eq!(
        browser.delete(&format!("/api/rips/{one}")).await.status,
        StatusCode::NO_CONTENT
    );
    let (_, event) = events.next_event().await;
    assert_eq!(
        event,
        json!({
            "type": "rip_deleted",
            "rip_id": one,
            "disc_id": first,
            "copy_id": copy_id,
            "collection_id": collection,
            "release_id": release,
        })
    );
    assert_eq!(
        browser
            .delete(&format!("/api/copies/{copy_id}"))
            .await
            .status,
        StatusCode::CONFLICT
    );
    assert_eq!(
        browser.delete(&format!("/api/rips/{two}")).await.status,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        browser
            .delete(&format!("/api/copies/{copy_id}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn deleting_the_agent_keeps_its_rips(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (agent_id, mut agent) = ripper(&server).await;
    let rip_id = rip(&mut agent, first, Verdict::Accurate).await;

    assert_eq!(
        browser
            .delete(&format!("/api/agents/{agent_id}"))
            .await
            .status,
        StatusCode::NO_CONTENT
    );
    let stored = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(stored["drive_id"], Value::Null);
    // What the Drive was stays with the Rip.
    assert_eq!(stored["drive_vendor"], "HL-DT-ST");
    assert_eq!(stored["drive_model"], "BD-RE BH16NS40");
    assert_eq!(states(&mut browser, copy_id).await.1[0], "accurate");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn reports_the_server_cant_store_are_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    let message = refused(&mut agent, &report(999_999, Verdict::Secure)).await;
    assert!(message.contains("no Disc"), "{message}");

    let mut elsewhere = report(first, Verdict::Secure);
    elsewhere.drive = DriveTarget::new("/dev/sr9");
    let message = refused(&mut agent, &elsewhere).await;
    assert!(message.contains("/dev/sr9"), "{message}");

    let mut long = report(first, Verdict::Secure);
    long.log = "x".repeat(discurator_protocol::rips::LOG_MAX_BYTES + 1);
    let message = refused(&mut agent, &long).await;
    assert!(message.contains("log"), "{message}");

    let mut nul = report(first, Verdict::Secure);
    nul.log = "a\0b".to_owned();
    let message = refused(&mut agent, &nul).await;
    assert!(message.contains("NUL"), "{message}");

    let mut offset = report(first, Verdict::Secure);
    offset.read_offset = 20_000;
    let message = refused(&mut agent, &offset).await;
    assert!(message.contains("offset"), "{message}");

    let mut tracks = report(first, Verdict::Secure);
    tracks.verification.tracks = vec![track(2, true, false), track(2, true, false)];
    let message = refused(&mut agent, &tracks).await;
    assert!(message.contains("track"), "{message}");
    tracks.verification.tracks = vec![track(0, true, false)];
    let message = refused(&mut agent, &tracks).await;
    assert!(message.contains("track"), "{message}");

    // A status this server doesn't know can't be stored as it was meant.
    let mut wire = serde_json::to_value(AgentMessage::Rip(report(first, Verdict::Secure))).unwrap();
    wire["verification"]["tracks"][0]["ctdb"] = json!({"status": "repaired"});
    agent.send_text(&wire.to_string()).await;
    match receipt(&mut agent, first, &DriveTarget::new(SR0)).await {
        RipOutcome::Refused { message } => assert!(message.contains("upgrade"), "{message}"),
        other => panic!("expected the report to be refused, got {other:?}"),
    }

    // A Drive the Agent no longer has can't have made it.
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(Vec::new()),
            ..Status::default()
        }))
        .await;
    let message = refused(&mut agent, &report(first, Verdict::Secure)).await;
    assert!(message.contains(SR0), "{message}");

    let listed = ok(browser.get(&format!("/api/copies/{copy_id}/rips")).await);
    assert_eq!(listed, json!([]));
    assert_eq!(states(&mut browser, copy_id).await.1[0], "not_ripped");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn read_rates_that_can_t_be_kept_are_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    for bad in [
        ReadRate {
            took_ms: 0,
            ..rate(RipPass::Test, 0, 7.0)
        },
        ReadRate {
            sectors: 0,
            ..rate(RipPass::Test, 0, 7.0)
        },
        ReadRate {
            start: u32::MAX,
            ..rate(RipPass::Copy, 0, 7.0)
        },
    ] {
        let report = RipReport {
            read_rates: vec![rate(RipPass::Test, 0, 7.0), bad],
            ..report(first, Verdict::Secure)
        };
        let message = refused(&mut agent, &report).await;
        assert!(message.contains("read rate"), "{message}");
    }
    let mut many = report(first, Verdict::Secure);
    many.read_rates = vec![rate(RipPass::Test, 0, 7.0); discurator_protocol::READ_RATES_MAX + 1];
    let message = refused(&mut agent, &many).await;
    assert!(message.contains("read rates"), "{message}");
    // A pass from a newer Agent.
    let mut wire = serde_json::to_value(AgentMessage::Rip(RipReport {
        read_rates: vec![rate(RipPass::Test, 0, 7.0)],
        ..report(first, Verdict::Secure)
    }))
    .unwrap();
    wire["read_rates"][0]["pass"] = json!("rescue");
    agent.send_text(&wire.to_string()).await;
    match receipt(&mut agent, first, &DriveTarget::new(SR0)).await {
        RipOutcome::Refused { message } => assert!(message.contains("upgrade"), "{message}"),
        other => panic!("expected the report to be refused, got {other:?}"),
    }
    let listed = ok(browser.get(&format!("/api/copies/{copy_id}/rips")).await);
    assert_eq!(listed, json!([]));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_drive_s_rips_make_its_usual_read_rates(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [first, second]) = copy(&mut browser, collection, release).await;
    let (agent_id, mut agent) = ripper(&server).await;
    let drives = ok(browser.get(&format!("/api/agents/{agent_id}/drives")).await);
    let uri = format!("/api/drives/{}/read-rates", id(&drives[0]));

    // Two Rips: the first band of the disc at 7x (and once at 7.4x), the
    // fifth (from 90,000 sectors) only in the first one. A Rip without
    // rates (an older Agent) isn't history.
    let one = rip_at(
        &mut agent,
        first,
        vec![
            rate(RipPass::Test, 1200, 7.0),
            rate(RipPass::Test, 90_000, 14.0),
            rate(RipPass::Copy, 1200, 7.4),
        ],
    )
    .await;
    rip(&mut agent, second, Verdict::Secure).await;
    rip_at(&mut agent, second, vec![rate(RipPass::Copy, 20_000, 7.0)]).await;
    let rates = ok(browser.get(&uri).await);
    assert_eq!(rates["rips"], 2, "{rates}");
    assert_eq!(rates["min_rips"], 3);
    let bands = rates["bands"].as_array().unwrap();
    assert_eq!(bands.len(), 2, "{rates}");
    assert_eq!(bands[0]["start_sector"], 0);
    assert_eq!(bands[0]["end_sector"], 22_500);
    assert_eq!(bands[0]["rips"], 2);
    assert_eq!(bands[0]["stretches"], 3);
    assert_eq!(bands[0]["usual"], false, "two Rips aren't enough");
    assert!(
        (bands[0]["times"].as_f64().unwrap() - 7.0).abs() < 0.01,
        "{rates}"
    );
    assert_eq!(bands[1]["start_sector"], 90_000);
    assert_eq!(bands[1]["end_sector"], 112_500);
    assert_eq!(bands[1]["rips"], 1);

    // A third Rip, slow there: the median is still the usual 7x.
    rip_at(&mut agent, first, vec![rate(RipPass::Test, 3000, 3.5)]).await;
    let rates = ok(browser.get(&uri).await);
    assert_eq!(rates["rips"], 3, "{rates}");
    let band = &rates["bands"][0];
    assert_eq!(band["rips"], 3);
    assert_eq!(band["stretches"], 4);
    assert_eq!(band["usual"], true);
    assert!(
        (band["times"].as_f64().unwrap() - 7.0).abs() < 0.01,
        "{rates}"
    );
    assert_eq!(rates["bands"][1]["usual"], false);

    // The rates go with their Rip.
    let deleted = browser.delete(&format!("/api/rips/{one}")).await;
    assert_eq!(deleted.status, StatusCode::NO_CONTENT, "{}", deleted.body);
    let rates = ok(browser.get(&uri).await);
    assert_eq!(rates["rips"], 2, "{rates}");
    assert_eq!(rates["bands"].as_array().unwrap().len(), 1, "{rates}");
    assert_eq!(rates["bands"][0]["usual"], false);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_rip_session_reads_the_drive_as_its_settings_and_history_say(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [disc_id, other]) = copy(&mut browser, collection, release).await;
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                toc: "1+1+55370+150".to_owned(),
                tracks: vec![1],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: None,
            }),
            tray: None,
        }))
        .await;
    let mut session = Value::Null;
    for _ in 0..200 {
        let sessions = ok(browser.get("/api/rip-sessions").await);
        if let Some(found) = sessions.as_array().and_then(|sessions| sessions.first()) {
            session = found.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let session_id = id(&session);
    let drive_uri = format!("/api/drives/{}", session["drive_id"]);
    ok(browser
        .patch(&drive_uri, json!({"offset_override": 6}))
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );
    let start = format!("/api/rip-sessions/{session_id}/start");
    let input = json!({"disc_id": disc_id, "media_library_id": id(&library)});

    // Start the Rip, refuse it at once, and say how the server asked for it
    // to be read.
    let started = async |agent: &mut TestAgent, browser: &mut Browser| -> Option<Reading> {
        let (response, reading) = tokio::join!(browser.post(&start, Some(input.clone())), async {
            let (command_id, reading) = loop {
                if let ServerMessage::Command {
                    id,
                    command: Command::StartRip(StartRip { reading, .. }),
                } = agent.receive().await
                {
                    break (id, reading);
                }
            };
            agent
                .send(&AgentMessage::CommandResult(CommandResult {
                    command: command_id,
                    outcome: Outcome::Failed {
                        message: "not now".to_owned(),
                    },
                }))
                .await;
            reading
        });
        assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
        for _ in 0..200 {
            let now = ok(browser
                .get(&format!("/api/rip-sessions/{session_id}"))
                .await);
            if now["state"] != "ripping" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        reading
    };

    // A new Drive: the defaults, and no usual rates.
    assert_eq!(
        started(&mut agent, &mut browser).await,
        Some(Reading {
            speed: "max".to_owned(),
            slow_below_percent: Some(70),
            slow_below_times: Some(4.0),
            usual: Vec::new(),
            cache: Some(CacheSetting::Detect),
            c2: Some(C2Setting::Detect),
            ..Default::default()
        })
    );

    // Three Rips read the first band at 6x, 7x and 8x, and two the second:
    // the first band has a usual rate, 7x, and the second none yet.
    for (times, also) in [(6.0, true), (7.0, true), (8.0, false)] {
        let mut rates = vec![rate(RipPass::Test, 1000, times)];
        if also {
            rates.push(rate(RipPass::Copy, 30_000, 9.0));
        }
        rip_at(&mut agent, other, rates).await;
    }
    ok(browser
        .patch(
            &drive_uri,
            json!({"read_speed": "48", "slow_below_percent": 50, "slow_below_times": null}),
        )
        .await);
    let reading = started(&mut agent, &mut browser)
        .await
        .expect("the server sends the reading");
    assert_eq!(reading.speed, "48");
    assert_eq!(reading.slow_below_percent, Some(50));
    assert_eq!(reading.slow_below_times, None);
    let [usual] = reading.usual[..] else {
        panic!("expected one usual rate, got {:?}", reading.usual);
    };
    assert_eq!((usual.start, usual.end), (0, 22_500));
    assert!((usual.times - 7.0).abs() < 0.01, "{usual:?}");
}

/// What the native engine detected about a Drive (#815): kept and shown
/// with it, overridden by hand, sent with every Rip, and detected again on
/// request, which is refused without a disc or while it rips.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_drive_s_features_are_kept_overridden_sent_and_detected_again(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [disc_id, _]) = copy(&mut browser, collection, release).await;
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    let disc = || {
        AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                toc: "1+1+55370+150".to_owned(),
                tracks: vec![1],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: None,
            }),
            tray: None,
        })
    };
    agent.send(&disc()).await;
    agent.handled().await;
    let sessions = ok(browser.get("/api/rip-sessions").await);
    let session_id = id(&sessions[0]);
    let drive_uri = format!("/api/drives/{}", sessions[0]["drive_id"]);
    ok(browser
        .patch(&drive_uri, json!({"offset_override": 6}))
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );

    // Nothing detected yet: the defaults.
    let drive = ok(browser.get(&drive_uri).await);
    assert_eq!(drive["features"], Value::Null);
    assert_eq!(drive["cache"], json!({"mode": "detect"}));
    assert_eq!(drive["c2"], "detect");

    // The Agent sends what it detected: kept, with when.
    let features = DriveFeatures {
        drive: DriveTarget::new(SR0),
        engine: "native".to_owned(),
        engine_version: "1.6.0".to_owned(),
        vendor: "HL-DT-ST".to_owned(),
        model: "BD-RE BH16NS40".to_owned(),
        firmware: "1.02".to_owned(),
        serial: Some("K9OF4AB1234".to_owned()),
        accurate_stream: Some(true),
        c2: Some(C2Features {
            supported: true,
            layout: Some(C2Layout::SubchannelFirst),
        }),
        cache: Some(CacheFeatures {
            caches: true,
            kib: 4096,
            fua_empties: false,
            sure: true,
        }),
        overread: None,
    };
    agent
        .send(&AgentMessage::DriveFeatures(features.clone()))
        .await;
    agent.handled().await;
    let drive = ok(browser.get(&drive_uri).await);
    let shown = &drive["features"];
    assert_eq!(shown["engine"], "native");
    assert_eq!(shown["firmware"], "1.02");
    assert_eq!(shown["accurate_stream"], true);
    assert_eq!(
        shown["c2"],
        json!({"supported": true, "layout": "subchannel_first"})
    );
    assert_eq!(shown["cache"]["kib"], 4096);
    assert!(shown["detected_at"].is_string(), "{drive}");

    // The overrides, checked.
    for wrong in [
        json!({"cache": {"mode": "size"}}),
        json!({"cache": {"mode": "size", "kib": 0}}),
        json!({"cache": {"mode": "none", "kib": 5}}),
        json!({"cache": null}),
        json!({"c2": null}),
        json!({"c2": "sometimes"}),
    ] {
        let response = browser.patch(&drive_uri, wrong.clone()).await;
        assert!(
            response.status.is_client_error(),
            "{wrong}: {}",
            response.body
        );
    }
    let drive = ok(browser
        .patch(
            &drive_uri,
            json!({"cache": {"mode": "size", "kib": 2048}, "c2": "off"}),
        )
        .await);
    assert_eq!(drive["cache"], json!({"mode": "size", "kib": 2048}));
    assert_eq!(drive["c2"], "off");

    // Both go with the Rip, with what was detected.
    let start = format!("/api/rip-sessions/{session_id}/start");
    let input = json!({"disc_id": disc_id, "media_library_id": id(&library)});
    let (response, (command_id, reading)) =
        tokio::join!(browser.post(&start, Some(input)), async {
            loop {
                if let ServerMessage::Command {
                    id,
                    command: Command::StartRip(StartRip { reading, .. }),
                } = agent.receive().await
                {
                    break (id, reading);
                }
            }
        });
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
    let reading = reading.unwrap();
    assert_eq!(reading.features, Some(Box::new(features)));
    assert_eq!(reading.cache, Some(CacheSetting::Size { kib: 2048 }));
    assert_eq!(reading.c2, Some(C2Setting::Off));

    // Detect again is refused while the Drive rips...
    let detect = format!("{drive_uri}/detect");
    let response = browser.post(&detect, None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert_eq!(response.body["message"], "the Drive is ripping");
    agent
        .send(&AgentMessage::CommandResult(CommandResult {
            command: command_id,
            outcome: Outcome::Failed {
                message: "not now".to_owned(),
            },
        }))
        .await;
    agent.handled().await;

    // ...then sent, and the Agent's refusal is the answer's message.
    let answer = async |agent: &mut TestAgent, outcome: Outcome| -> Command {
        loop {
            if let ServerMessage::Command { id, command } = agent.receive().await
                && matches!(command, Command::DetectDrive { .. })
            {
                agent
                    .send(&AgentMessage::CommandResult(CommandResult {
                        command: id,
                        outcome,
                    }))
                    .await;
                return command;
            }
        }
    };
    let refusal = Outcome::Failed {
        message: "the drive isn't ready".to_owned(),
    };
    let (response, command) =
        tokio::join!(browser.post(&detect, None), answer(&mut agent, refusal));
    assert_eq!(
        command,
        Command::DetectDrive {
            drive: DriveTarget::new(SR0)
        }
    );
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert_eq!(response.body["message"], "the drive isn't ready");
    let (response, _) = tokio::join!(
        browser.post(&detect, None),
        answer(&mut agent, Outcome::Succeeded)
    );
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);

    // Without a disc, there is nothing to detect with.
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: None,
            tray: None,
        }))
        .await;
    agent.handled().await;
    let response = browser.post(&detect, None).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("no disc"),
        "{}",
        response.body
    );
}

/// A disc's CD-TEXT (#820): kept with its session while it is in, shown
/// in the API, and kept with the Rip made of it.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_disc_s_cd_text_is_kept_with_its_session_and_its_rip(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [disc_id, _]) = copy(&mut browser, collection, release).await;
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    let cd_text = CdText {
        album: CdTextFields {
            title: Some("A Made-up Album".to_owned()),
            performer: Some("Nobody In Particular".to_owned()),
            ..CdTextFields::default()
        },
        tracks: vec![TrackCdText {
            track: 1,
            fields: CdTextFields {
                title: Some("Tone 1".to_owned()),
                ..CdTextFields::default()
            },
        }],
    };
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                toc: "1+1+55370+150".to_owned(),
                tracks: vec![1],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: Some(cd_text.clone()),
            }),
            tray: None,
        }))
        .await;
    agent.handled().await;
    let sessions = ok(browser.get("/api/rip-sessions").await);
    let session = &sessions[0];
    assert_eq!(
        session["cd_text"],
        json!({
            "album": {"title": "A Made-up Album", "performer": "Nobody In Particular"},
            "tracks": [{"track": 1, "title": "Tone 1"}],
        })
    );

    // Ripped, the Rip keeps it.
    let drive_uri = format!("/api/drives/{}", session["drive_id"]);
    ok(browser
        .patch(&drive_uri, json!({"offset_override": 6}))
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );
    let start = format!("/api/rip-sessions/{}/start", id(session));
    let input = json!({"disc_id": disc_id, "media_library_id": id(&library)});
    let (response, ()) = tokio::join!(browser.post(&start, Some(input)), async {
        loop {
            if let ServerMessage::Command {
                id,
                command: Command::StartRip(_),
            } = agent.receive().await
            {
                agent
                    .send(&AgentMessage::CommandResult(CommandResult {
                        command: id,
                        outcome: Outcome::Succeeded,
                    }))
                    .await;
                break;
            }
        }
    });
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);
    agent.handled().await;
    let rip_id = rip(&mut agent, disc_id, Verdict::Secure).await;
    let rip = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(rip["cd_text"], session["cd_text"]);
    // A Rip with no session behind it has none.
    let other = self::rip(&mut agent, disc_id, Verdict::Secure).await;
    assert_eq!(
        ok(browser.get(&format!("/api/rips/{other}")).await)["cd_text"],
        Value::Null
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_server_gives_a_rip_the_verdict_its_evidence_comes_to(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    // Evidence of a Suspect Rip, claimed Accurate.
    let mut claimed = report(first, Verdict::Suspect);
    claimed.verification.verdict = Verdict::Accurate;
    let rip_id = match send(&mut agent, &claimed).await {
        RipOutcome::Recorded { rip_id } => rip_id,
        other => panic!("expected the Rip to be recorded, got {other:?}"),
    };
    let stored = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(stored["verdict"], "suspect");
    assert_eq!(stored["verification"]["verdict"], "suspect");
    assert_eq!(states(&mut browser, copy_id).await.1[0], "suspect");
}

/// How a database answers for a track: matched by so many rips, or not.
fn matched(confidence: u32) -> TrackMatch {
    TrackMatch::Matched {
        confidence,
        offset: 0,
    }
}

/// #1357: twelve tracks, of which only the eleventh is bad. Its passes
/// differed, AccurateRip has it with other checksums, and one rip in CTDB
/// matches.
fn one_doubtful_track() -> RipVerification {
    let tracks = (1..=12)
        .map(|number| TrackVerification {
            accuraterip: matched(400),
            ctdb: matched(2100),
            ..track(number, true, true)
        })
        .map(|track| match track.number {
            11 => TrackVerification {
                clean: false,
                accuraterip: TrackMatch::Mismatched,
                ctdb: matched(1),
                ..track
            },
            _ => track,
        })
        .collect();
    RipVerification::new(Lookup::Found, Lookup::Found, tracks)
}

/// Each track's Verdict in the API's `rip`.
fn track_verdicts(rip: &Value) -> Vec<&str> {
    rip["verification"]["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|track| track["verdict"].as_str().unwrap())
        .collect()
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_track_one_rip_confirms_against_all_else_makes_its_rip_suspect(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (copy_id, [first, _]) = copy(&mut browser, collection, release).await;
    let (_, mut agent) = ripper(&server).await;

    // An Agent older than the rule calls it Accurate, and says nothing of
    // each track.
    let mut older = serde_json::to_value(AgentMessage::Rip(RipReport {
        verification: one_doubtful_track(),
        ..report(first, Verdict::Suspect)
    }))
    .unwrap();
    older["verification"]["verdict"] = json!("accurate");
    for track in older["verification"]["tracks"].as_array_mut().unwrap() {
        track.as_object_mut().unwrap().remove("verdict").unwrap();
    }
    let older = serde_json::from_value(older).unwrap();
    agent.send(&older).await;
    let RipOutcome::Recorded { rip_id } = receipt(&mut agent, first, &DriveTarget::new(SR0)).await
    else {
        panic!("the Rip wasn't recorded");
    };

    let mut verdicts = ["accurate"; 12];
    verdicts[10] = "suspect";
    let rip = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(rip["verdict"], "suspect");
    assert_eq!(rip["verification"]["verdict"], "suspect");
    assert_eq!(track_verdicts(&rip), verdicts);
    assert_eq!(states(&mut browser, copy_id).await.1[0], "suspect");

    // Evidence stored before tracks had a Verdict of their own has one all
    // the same when it is read.
    sqlx::query(
        "UPDATE rips SET verification = jsonb_set(verification, '{tracks}',
             (SELECT jsonb_agg(track - 'verdict') FROM jsonb_array_elements(verification -> 'tracks') track))",
    )
    .execute(&pool)
    .await
    .unwrap();
    let rip = ok(browser.get(&format!("/api/rips/{rip_id}")).await);
    assert_eq!(track_verdicts(&rip), verdicts);
}

/// The migration that judged the recorded Rips again (#1357) changes what
/// `Verdict::of` now says otherwise, and nothing else.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn recorded_rips_are_judged_again_by_the_rule(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [disc, _]) = copy(&mut browser, collection, release).await;

    let answers = [
        TrackMatch::Absent,
        TrackMatch::Mismatched,
        matched(0),
        matched(1),
        matched(2),
        matched(3),
        matched(400),
    ];
    let mut evidence = vec![one_doubtful_track()];
    for clean in [true, false] {
        for accuraterip in &answers {
            for ctdb in &answers {
                // Beside a track in neither database, so that the Rip is
                // Secure at best, and alone.
                let one = TrackVerification {
                    accuraterip: accuraterip.clone(),
                    ctdb: ctdb.clone(),
                    ..track(1, clean, false)
                };
                let found = || (Lookup::Found, Lookup::Found);
                let (ar, ct) = found();
                evidence.push(RipVerification::new(ar, ct, vec![one.clone()]));
                let (ar, ct) = found();
                evidence.push(RipVerification::new(
                    ar,
                    ct,
                    vec![one, track(2, true, false)],
                ));
            }
        }
    }
    // As the rule was: a match in either database was enough.
    let before = |verification: &RipVerification| {
        verification
            .tracks
            .iter()
            .map(|track| match (&track.accuraterip, &track.ctdb) {
                (TrackMatch::Matched { .. }, _) | (_, TrackMatch::Matched { .. }) => {
                    Verdict::Accurate
                }
                _ => track.verdict,
            })
            .max()
            .unwrap()
    };
    let mut expected = Vec::new();
    for origin in ["ripped", "imported", "migrated"] {
        for judged in &evidence {
            let was = before(judged);
            let mut stored = serde_json::to_value(judged).unwrap();
            stored["verdict"] = json!(was);
            for track in stored["tracks"].as_array_mut().unwrap() {
                track.as_object_mut().unwrap().remove("verdict");
            }
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO rips (disc_id, medium_id, origin, drive_vendor, drive_model,
                                   read_offset, verdict, verification, log)
                 SELECT id, medium_id, $2::rip_origin, 'HL-DT-ST', 'BH16NS40', 6, $3::verdict, $4, ''
                 FROM discs WHERE id = $1
                 RETURNING id",
            )
            .bind(disc)
            .bind(origin)
            .bind(stored["verdict"].as_str().unwrap())
            .bind(&stored)
            .fetch_one(&pool)
            .await
            .unwrap();
            let is = if origin == "migrated" {
                was
            } else {
                judged.verdict
            };
            stored["verdict"] = json!(is);
            expected.push((id, stored["verdict"].as_str().unwrap().to_owned(), stored));
        }
    }

    let migration = discurator_server::db::MIGRATOR
        .iter()
        .find(|migration| migration.description == "judge rips again")
        .unwrap();
    let changed = sqlx::query(migration.sql.clone())
        .execute(&pool)
        .await
        .unwrap()
        .rows_affected();
    // The case above, and 0, 1 or 2 rips in either database against the
    // other, alone and beside another track; ripped and imported.
    assert_eq!(changed, 2 * (1 + 3 * 2 * 2));
    let stored: Vec<(i64, String, Value)> =
        sqlx::query_as("SELECT id, verdict::text, verification FROM rips ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
    assert_eq!(stored, expected);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn rips_need_a_signed_in_user(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut anonymous = Browser::new(discurator_server::router(server.state.clone()));
    for uri in ["/api/rips/1", "/api/rips/1/log", "/api/copies/1/rips"] {
        assert_eq!(
            anonymous.get(uri).await.status,
            StatusCode::UNAUTHORIZED,
            "{uri}"
        );
    }
    assert_eq!(
        anonymous.delete("/api/rips/1").await.status,
        StatusCode::UNAUTHORIZED
    );
}

/// What the test Agent answers a `start_rip` with, at once.
#[derive(Clone, Copy, Debug)]
enum Answer {
    /// The command failed: a busy Drive, say.
    Refused,
    /// The Rip ended before it began: a staging root it can't write, say.
    Ended,
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_that_refuses_a_rip_at_once_ends_the_session(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (collection, release) = household(&mut browser).await;
    let (_, [disc_id, _]) = copy(&mut browser, collection, release).await;
    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                toc: "1+1+55370+150".to_owned(),
                tracks: vec![1],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: None,
            }),
            tray: None,
        }))
        .await;
    let mut session = Value::Null;
    for _ in 0..200 {
        let sessions = ok(browser.get("/api/rip-sessions").await);
        if let Some(found) = sessions.as_array().and_then(|sessions| sessions.first()) {
            session = found.clone();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let session_id = id(&session);
    ok(browser
        .patch(
            &format!("/api/drives/{}", session["drive_id"]),
            json!({"offset_override": 6}),
        )
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );
    let start = format!("/api/rip-sessions/{session_id}/start");
    let input = json!({"disc_id": disc_id, "media_library_id": id(&library)});

    for answer in [Answer::Refused, Answer::Ended, Answer::Refused] {
        // The Agent answers as soon as the command arrives, while the
        // server may still be in the request that sent it.
        let (started, ()) = tokio::join!(browser.post(&start, Some(input.clone())), async {
            let (command_id, drive) = loop {
                if let ServerMessage::Command {
                    id,
                    command: Command::StartRip(start),
                } = agent.receive().await
                {
                    break (id, start.drive);
                }
            };
            let message = format!("{answer:?} at once");
            agent
                .send(&match answer {
                    Answer::Refused => AgentMessage::CommandResult(CommandResult {
                        command: command_id,
                        outcome: Outcome::Failed { message },
                    }),
                    Answer::Ended => AgentMessage::RipEnded(RipEnded {
                        drive,
                        disc_id,
                        outcome: RipEndOutcome::Failed { message },
                    }),
                })
                .await;
        });
        assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.body);
        let mut now = Value::Null;
        for _ in 0..200 {
            now = ok(browser
                .get(&format!("/api/rip-sessions/{session_id}"))
                .await);
            if now["state"] != "ripping" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(now["state"], "failed", "{answer:?}: {now}");
        assert_eq!(now["message"], format!("{answer:?} at once"), "{now}");
    }

    // Stopped by a User, and by the Agent on its own as it shuts down.
    for (asked, by) in [(true, "user"), (false, "server")] {
        let started = browser.post(&start, Some(input.clone())).await;
        assert_eq!(started.status, StatusCode::ACCEPTED, "{}", started.body);
        assert_eq!(started.body["stopped_by"], Value::Null, "{}", started.body);
        let drive = loop {
            if let ServerMessage::Command {
                command: Command::StartRip(start),
                ..
            } = agent.receive().await
            {
                break start.drive;
            }
        };
        if asked {
            let stop = browser
                .post(&format!("/api/rip-sessions/{session_id}/cancel"), None)
                .await;
            assert!(stop.status.is_success(), "{}", stop.body);
            while !matches!(
                agent.receive().await,
                ServerMessage::Command {
                    command: Command::CancelRip { .. },
                    ..
                }
            ) {}
            let asked = ok(browser
                .get(&format!("/api/rip-sessions/{session_id}"))
                .await);
            assert_eq!(asked["state"], "ripping", "{asked}");
            assert_eq!(asked["stopped_by"], "user", "{asked}");
        }
        agent
            .send(&AgentMessage::RipEnded(RipEnded {
                drive,
                disc_id,
                outcome: RipEndOutcome::Cancelled,
            }))
            .await;
        agent.handled().await;
        let now = ok(browser
            .get(&format!("/api/rip-sessions/{session_id}"))
            .await);
        assert_eq!(now["state"], "cancelled", "{now}");
        assert_eq!(now["stopped_by"], by, "{now}");
    }

    // An Agent that can't be told leaves the session as it was.
    drop(agent);
    for _ in 0..200 {
        if server.agent_record(agent_id).await["online"] == false {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let before = ok(browser
        .get(&format!("/api/rip-sessions/{session_id}"))
        .await);
    let refused = browser.post(&start, Some(input)).await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    let after = ok(browser
        .get(&format!("/api/rip-sessions/{session_id}"))
        .await);
    assert_eq!(after, before);
}

/// The tray: the API waits for the Agent's answer, so a refusal reaches the
/// User with the Agent's message (#437).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_refused_eject_answers_with_the_agent_s_message(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, mut agent) = ripper(&server).await;
    let drives = ok(browser.get(&format!("/api/agents/{agent_id}/drives")).await);
    let eject = format!("/api/drives/{}/eject", drives[0]["id"]);
    let load = format!("/api/drives/{}/load", drives[0]["id"]);

    // Answer the next tray command with `outcome`, and say which it was.
    let answer = async |agent: &mut TestAgent, outcome: Outcome| -> Command {
        loop {
            if let ServerMessage::Command { id, command } = agent.receive().await
                && matches!(command, Command::Eject { .. } | Command::Load { .. })
            {
                agent
                    .send(&AgentMessage::CommandResult(CommandResult {
                        command: id,
                        outcome,
                    }))
                    .await;
                return command;
            }
        }
    };

    let refusal = Outcome::Failed {
        message: "/dev/sr0: Device or resource busy (os error 16)".to_owned(),
    };
    let (response, command) = tokio::join!(browser.post(&eject, None), answer(&mut agent, refusal));
    assert_eq!(
        command,
        Command::Eject {
            drive: Some(DriveTarget::new(SR0))
        }
    );
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert_eq!(response.body["code"], "conflict");
    assert_eq!(
        response.body["message"],
        "/dev/sr0: Device or resource busy (os error 16)"
    );

    let (response, _) = tokio::join!(
        browser.post(&eject, None),
        answer(&mut agent, Outcome::Succeeded)
    );
    assert_eq!(response.status, StatusCode::ACCEPTED, "{}", response.body);

    // An Agent too old to move trays says so.
    let (response, _) = tokio::join!(
        browser.post(&load, None),
        answer(&mut agent, Outcome::Unsupported)
    );
    assert_eq!(response.status, StatusCode::CONFLICT, "{}", response.body);
    assert!(
        response.body["message"]
            .as_str()
            .unwrap()
            .contains("too old"),
        "{}",
        response.body
    );
}

/// A Drive's tray, as the Agent's disc reports say (#438): kept on the
/// Drive, with an event when it changes, and unknown from an Agent too old
/// to say.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_drive_s_tray_follows_the_agent_s_reports(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let (agent_id, mut agent) = ripper(&server).await;
    let drives = ok(browser.get(&format!("/api/agents/{agent_id}/drives")).await);
    let drive_id = id(&drives[0]);
    let drive_uri = format!("/api/drives/{drive_id}");
    // Not said yet: unknown.
    assert_eq!(drives[0]["tray"], "unknown");
    let mut events: EventStream = server.events().await;

    let empty = |tray| {
        AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: None,
            tray,
        })
    };
    for (tray, expected) in [
        (Some(Tray::Closed), "closed"),
        (Some(Tray::Open), "open"),
        (Some(Tray::Unknown), "unknown"),
        (Some(Tray::Open), "open"),
        // An Agent from before #438 says nothing of it.
        (None, "unknown"),
    ] {
        agent.send(&empty(tray)).await;
        agent.handled().await;
        assert_eq!(ok(browser.get(&drive_uri).await)["tray"], expected);
        let (_, event) = events.next_event().await;
        assert_eq!(event["type"], "drive_changed", "{event}");
        assert_eq!(event["drive_id"], drive_id);
    }
    // The same again changes nothing, so nothing is published.
    agent.send(&empty(None)).await;
    agent.handled().await;
    assert!(events.is_quiet().await);
}

/// A CD with a DVD (#497): only the CD Disc counts for the Copy's rip state,
/// only it is a candidate for its disc ID, and starting a Rip of the DVD
/// Disc is refused.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn only_cd_discs_are_ripped(pool: PgPool) {
    const DISC_ID: &str = "nljDXdC8B_pDwbdY1vZJvdrAZI4-";
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let artist = created(
        browser
            .post("/api/artists", Some(json!({"name": {"original": "Mono"}})))
            .await,
    );
    let release = created(
        browser
            .post(
                "/api/releases",
                Some(json!({
                    "title": {"original": "Live"},
                    "artist_credit": {"entries": [{"artist_id": id(&artist)}]},
                    "media": [
                        {"position": 1, "disc_ids": [DISC_ID],
                         "tracks": [{"position": 1, "title": {"original": "Ashes"}}]},
                        {"position": 2, "format": "dvd", "disc_ids": [DISC_ID],
                         "tracks": [{"position": 1, "title": {"original": "Ashes (video)"}}]},
                    ],
                })),
            )
            .await,
    );
    assert_eq!(release["media"][0]["format"], "cd");
    assert_eq!(release["media"][1]["format"], "dvd");
    let collection = created(
        browser
            .post("/api/collections", Some(json!({"name": "Shelf"})))
            .await,
    );
    let (copy_id, [cd, dvd]) = copy(&mut browser, id(&collection), id(&release)).await;
    let copy = ok(browser.get(&format!("/api/copies/{copy_id}")).await);
    assert_eq!(copy["discs"][0]["format"], "cd");
    assert_eq!(copy["discs"][1]["format"], "dvd");

    let (agent_id, token) = server.register("ripper").await;
    let (mut agent, _) = server.connect(&token).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![lg()]),
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
        }))
        .await;
    // The CD alone makes the Copy ripped: a DVD can't be.
    assert_eq!(states(&mut browser, copy_id).await.0, "not_ripped");
    rip(&mut agent, cd, Verdict::Accurate).await;
    assert_eq!(
        states(&mut browser, copy_id).await,
        (
            "accurate".to_owned(),
            vec!["accurate".to_owned(), "not_ripped".to_owned()]
        )
    );
    let page = ok(browser.get("/api/copies?rip_state=accurate").await);
    assert_eq!(page["total"], 1, "{page}");
    let summary = ok(browser
        .get(&format!(
            "/api/copies/summary?collection_id={}",
            id(&collection)
        ))
        .await);
    assert_eq!(summary["rip_states"]["accurate"], 1, "{summary}");
    let releases = ok(browser.get("/api/releases").await);
    assert_eq!(releases["copies"][0]["rip_state"], "accurate", "{releases}");
    let ripped = ok(browser.get("/api/releases?has_ripped_copy=true").await);
    assert_eq!(ripped["total"], 1, "{ripped}");
    let summary = ok(browser.get("/api/releases/summary").await);
    assert_eq!(summary["without_ripped_copy"], 0, "{summary}");
    let artists = ok(browser.get("/api/artists?credited=release").await);
    assert_eq!(artists["counts"][0]["ripped"], 1, "{artists}");

    // The disc in the Drive has both Media's disc ID; only the CD's Disc is
    // a candidate.
    agent
        .send(&AgentMessage::Disc(DiscReport {
            drive: DriveTarget::new(SR0),
            disc: Some(InsertedDisc {
                musicbrainz_id: DISC_ID.to_owned(),
                toc: "1+1+55370+150".to_owned(),
                tracks: vec![1],
                htoa_sectors: None,
                mcn: None,
                isrcs: Vec::new(),
                cd_text: None,
            }),
            tray: None,
        }))
        .await;
    agent.handled().await;
    let sessions = ok(browser.get("/api/rip-sessions").await);
    let session = &sessions[0];
    let candidates: Vec<i64> = session["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|candidate| candidate["disc_id"].as_i64().unwrap())
        .collect();
    assert_eq!(candidates, [cd]);
    ok(browser
        .patch(
            &format!("/api/drives/{}", session["drive_id"]),
            json!({"offset_override": 6}),
        )
        .await);
    ok(browser
        .patch(
            &format!("/api/agents/{agent_id}"),
            json!({"can_host_media_libraries": true}),
        )
        .await);
    let library = created(
        browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": agent_id, "root_path": "/srv/music"})),
            )
            .await,
    );
    let refused = browser
        .post(
            &format!("/api/rip-sessions/{}/start", id(session)),
            Some(json!({"disc_id": dvd, "media_library_id": id(&library)})),
        )
        .await;
    assert_eq!(refused.status, StatusCode::CONFLICT, "{}", refused.body);
    assert_eq!(
        refused.body["message"],
        format!("Disc {dvd} is DVD: only CD Discs can be ripped")
    );
}
