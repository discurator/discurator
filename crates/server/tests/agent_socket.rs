//! The Agent WebSocket (`GET /api/agent/ws`): a test Agent connects over a
//! real socket, says hello, shows as online over REST and SSE, receives
//! commands through the connection registry, and goes offline.

use crate::support;

use std::time::Duration;

use axum::{
    body::Body,
    http::{Request, StatusCode, header},
};
use discurator_protocol::{
    AgentMessage, Command, CommandId, CommandResult, DriveReport, ErrorCode, Hello,
    MAX_MESSAGE_BYTES, Outcome, PROTOCOL_VERSION, ServerMessage, Status, Welcome, close,
};
use discurator_server::{
    agents::{self, AgentChanges, NewAgent},
    connections::{Heartbeat, SendError},
};
use futures_util::StreamExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use support::agent::{Server, refusal};
use tokio_tungstenite::tungstenite::Message;

fn online(agent_id: i64) -> Value {
    json!({"type": "agent_online", "agent_id": agent_id})
}

fn offline(agent_id: i64) -> Value {
    json!({"type": "agent_offline", "agent_id": agent_id})
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_connects_shows_online_receives_a_command_and_goes_offline(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;
    assert_eq!(server.agent_record(id).await["online"], false);
    let mut events = server.events().await;

    let (mut agent, welcome) = server.connect(&token).await;
    assert_eq!(
        welcome,
        Welcome {
            protocol_version: PROTOCOL_VERSION,
            server_version: discurator_server::VERSION.to_owned(),
            agent_id: id,
            agent_name: "kitchen-mac".to_owned(),
            heartbeat_secs: 20,
        }
    );
    assert_eq!(events.next_event().await.1, online(id));
    let record = server.agent_record(id).await;
    assert_eq!(record["online"], true);
    assert!(record["last_seen_at"].is_string());
    let list = server.browser().get("/api/agents").await;
    assert_eq!(list.body[0]["online"], true);
    let own = server
        .browser()
        .get_with_token("/api/agent/self", &token)
        .await;
    assert_eq!(own.body["online"], true);

    let sent = server
        .state
        .connections
        .send(id, Command::Eject { drive: None })
        .unwrap();
    assert_eq!(
        agent.receive().await,
        ServerMessage::Command {
            id: sent,
            command: Command::Eject { drive: None },
        }
    );
    agent
        .send(&AgentMessage::CommandResult(CommandResult {
            command: sent,
            outcome: Outcome::Succeeded,
        }))
        .await;
    agent.send(&AgentMessage::Status(Status::default())).await;

    // A malformed message is answered, and the connection stays.
    agent.send_text("not json").await;
    match agent.receive().await {
        ServerMessage::Error(error) => assert_eq!(error.code, ErrorCode::BadMessage),
        other => panic!("expected an error, got {other:?}"),
    }
    // So is a type the server doesn't know, silently.
    agent.send_text(r#"{"type": "from_the_future"}"#).await;
    let next = server
        .state
        .connections
        .send(id, Command::JobAvailable)
        .unwrap();
    assert_ne!(next, sent);
    assert_eq!(
        agent.receive().await,
        ServerMessage::Command {
            id: next,
            command: Command::JobAvailable,
        }
    );

    let seen = |record: &Value| {
        chrono::DateTime::parse_from_rfc3339(record["last_seen_at"].as_str().unwrap()).unwrap()
    };
    let before = seen(&record);
    agent.socket.close(None).await.unwrap();
    assert_eq!(events.next_event().await.1, offline(id));
    let record = server.agent_record(id).await;
    assert_eq!(record["online"], false);
    assert!(seen(&record) > before);
    assert_eq!(
        server
            .state
            .connections
            .send(id, Command::Load { drive: None }),
        Err(discurator_server::connections::SendError::NotConnected)
    );
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn missing_bad_and_disabled_tokens_are_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;

    for presented in [None, Some("dsa_nonsense"), Some("not-even-a-token")] {
        let (status, body) = refusal(server.open(presented).await.err().unwrap());
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{presented:?}");
        assert_eq!(body["code"], "unauthenticated");
    }

    agents::update(
        &pool,
        id,
        AgentChanges {
            enabled: Some(false),
            ..AgentChanges::default()
        },
    )
    .await
    .unwrap();
    let (status, body) = refusal(server.open(Some(&token)).await.err().unwrap());
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "forbidden");
    assert!(!server.state.connections.is_online(id));

    // A good token on a request that isn't an upgrade.
    let (_, enabled_token) = server.register("attic-nas").await;
    let response = server
        .browser()
        .get_with_token("/api/agent/ws", &enabled_token)
        .await;
    assert_eq!(response.status, StatusCode::BAD_REQUEST);
    assert_eq!(response.body["code"], "bad_request");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_protocol_version_mismatch_gets_a_clear_error(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;
    let mut events = server.events().await;
    let mut agent = server.open(Some(&token)).await.unwrap();
    let other = PROTOCOL_VERSION + 1;
    agent
        .send_text(
            &json!({"type": "hello", "protocol_version": other, "agent_version": "9.0.0"})
                .to_string(),
        )
        .await;

    match agent.receive().await {
        ServerMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::ProtocolMismatch);
            assert!(
                error.message.contains(&format!("protocol version {other}"))
                    && error
                        .message
                        .contains(&format!("version {PROTOCOL_VERSION}")),
                "{}",
                error.message
            );
        }
        other => panic!("expected an error, got {other:?}"),
    }
    let frame = agent.closed().await;
    assert_eq!(u16::from(frame.code), close::PROTOCOL_MISMATCH);
    assert_eq!(frame.reason, "protocol version mismatch");
    assert!(!server.state.connections.is_online(id));
    assert!(events.is_quiet().await);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_first_message_must_be_a_hello(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (_, token) = server.register("kitchen-mac").await;
    let mut agent = server.open(Some(&token)).await.unwrap();
    agent.send(&AgentMessage::Status(Status::default())).await;
    match agent.receive().await {
        ServerMessage::Error(error) => assert_eq!(error.code, ErrorCode::HelloExpected),
        other => panic!("expected an error, got {other:?}"),
    }
    assert_eq!(u16::from(agent.closed().await.code), close::HELLO_EXPECTED);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_second_connection_replaces_the_first(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;
    let mut events = server.events().await;

    let (mut first, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));
    let (mut second, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));

    let frame = first.closed().await;
    assert_eq!(u16::from(frame.code), close::REPLACED);
    // The old connection ending doesn't take the Agent offline.
    assert!(events.is_quiet().await);
    assert_eq!(server.agent_record(id).await["online"], true);

    let sent = server
        .state
        .connections
        .send(id, Command::JobAvailable)
        .unwrap();
    assert_eq!(
        second.receive().await,
        ServerMessage::Command {
            id: sent,
            command: Command::JobAvailable,
        }
    );
    second.socket.close(None).await.unwrap();
    assert_eq!(events.next_event().await.1, offline(id));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_that_stops_answering_goes_offline(pool: PgPool) {
    // A short timeout: a loaded machine can only make the drop come later,
    // and the test waits for it.
    let heartbeat = Heartbeat::every(Duration::from_millis(100));
    let server = Server::start(&pool, heartbeat).await;
    let (quiet_id, quiet_token) = server.register("quiet").await;
    let mut events = server.events().await;

    // One that stops reading doesn't answer the pings.
    let (mut quiet, welcome) = server.connect(&quiet_token).await;
    assert_eq!(welcome.heartbeat_secs, 1, "rounded up to a whole second");
    assert_eq!(events.next_event().await.1, online(quiet_id));
    assert_eq!(events.next_event().await.1, offline(quiet_id));
    assert!(!server.state.connections.is_online(quiet_id));
    // The server sent a close (4004) after the pings this Agent never read.
    // Reading them now answers the pings, which can reset the connection the
    // server already dropped and lose the close (Linux does), so the close is
    // checked only if it arrives.
    loop {
        match tokio::time::timeout(Duration::from_secs(5), quiet.socket.next()).await {
            Ok(Some(Ok(Message::Close(Some(frame))))) => {
                assert_eq!(u16::from(frame.code), close::HEARTBEAT_TIMEOUT);
                break;
            }
            Ok(Some(Ok(Message::Ping(_)))) => {}
            Ok(None | Some(Err(_))) => break,
            other => panic!("expected the end of the connection, got {other:?}"),
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_that_keeps_reading_stays_online(pool: PgPool) {
    // Frequent pings and a timeout far longer than a loaded machine stalls
    // the reading task for (#304). Pongs are what keep it online: it stays
    // online after pings that span more than the timeout.
    let heartbeat = Heartbeat {
        interval: Duration::from_millis(50),
        timeout: Duration::from_secs(2),
    };
    let server = Server::start(&pool, heartbeat).await;
    let (lively_id, lively_token) = server.register("lively").await;
    let mut events = server.events().await;

    // tungstenite answers pings while the socket is read, so an Agent that
    // keeps reading stays online however long it says nothing itself.
    let (mut lively, _) = server.connect(&lively_token).await;
    assert_eq!(events.next_event().await.1, online(lively_id));
    let spanning =
        (heartbeat.timeout.as_millis() / heartbeat.interval.as_millis()) as usize * 3 / 2;
    let (pinged, mut pings) = tokio::sync::watch::channel(0);
    let reading = tokio::spawn(async move {
        while let Some(Ok(frame)) = lively.socket.next().await {
            if frame.is_ping() {
                pinged.send_modify(|n| *n += 1);
            }
        }
    });

    pings.wait_for(|&n| n >= spanning).await.unwrap();
    assert!(server.state.connections.is_online(lively_id));
    server.state.connections.revoke(lively_id);
    assert_eq!(events.next_event().await.1, offline(lively_id));
    reading.await.unwrap();
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn disabling_deleting_or_regenerating_closes_the_connection(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let mut events = server.events().await;
    for (name, request) in [
        ("disabled", "disable"),
        ("deleted", "delete"),
        ("regenerated", "regenerate"),
    ] {
        let (id, token) = server.register(name).await;
        let (mut agent, _) = server.connect(&token).await;
        assert_eq!(events.next_event().await.1, online(id));
        let uri = format!("/api/agents/{id}");
        let response = match request {
            "disable" => browser.patch(&uri, json!({"enabled": false})).await,
            "delete" => browser.delete(&uri).await,
            _ => browser.post(&format!("{uri}/token"), None).await,
        };
        assert!(response.status.is_success(), "{name}: {:?}", response.body);
        if request == "disable" {
            assert_eq!(response.body["online"], false);
        }
        let frame = agent.closed().await;
        assert_eq!(u16::from(frame.code), close::REVOKED, "{name}");
        // Browsers hear of the change and of the connection ending, in
        // whichever order the two happen.
        let mut heard = vec![events.next_event().await.1, events.next_event().await.1];
        heard.sort_by_key(|event| event["type"].as_str().unwrap().to_owned());
        assert_eq!(
            heard,
            [
                json!({"type": "agent_changed", "agent_id": id}),
                offline(id)
            ],
            "{name}"
        );
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn browsers_hear_when_an_agent_is_registered_changed_or_reports_other_roots(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let mut events = server.events().await;
    let changed = |id: i64| json!({"type": "agent_changed", "agent_id": id});

    let registered = browser
        .post(
            "/api/agents",
            Some(json!({"name": "nas", "can_host_media_libraries": true})),
        )
        .await;
    let id = registered.body["agent"]["id"].as_i64().unwrap();
    let token = registered.body["token"].as_str().unwrap().to_owned();
    assert_eq!(events.next_event().await.1, changed(id));
    browser
        .patch(&format!("/api/agents/{id}"), json!({"name": "vault"}))
        .await;
    assert_eq!(events.next_event().await.1, changed(id));

    let (mut agent, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));
    let roots = |roots: &[&str]| {
        AgentMessage::Status(Status {
            allowed_library_roots: Some(roots.iter().map(|root| (*root).to_owned()).collect()),
            ..Status::default()
        })
    };
    agent.send(&roots(&["/srv/music"])).await;
    assert_eq!(events.next_event().await.1, changed(id));
    // The same roots again change nothing: the next event is the Drives'.
    agent.send(&roots(&["/srv/music"])).await;
    agent
        .send(&AgentMessage::Status(Status {
            drives: Some(vec![DriveReport {
                device: "/dev/sr0".to_owned(),
                vendor: "EXAMPLE".to_owned(),
                model: "DRIVE".to_owned(),
                serial: None,
                port: None,
            }]),
            ..Status::default()
        }))
        .await;
    assert_eq!(events.next_event().await.1["type"], "drive_changed");
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn shutting_down_closes_every_connection(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (_, token) = server.register("kitchen-mac").await;
    let (mut agent, _) = server.connect(&token).await;
    server.state.connections.close();
    assert_eq!(u16::from(agent.closed().await.code), close::GOING_AWAY);
    server
        .state
        .connections
        .wait_closed(Duration::from_secs(5))
        .await;
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn the_dev_trigger_sends_a_command(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;
    let mut browser = server.browser();
    let uri = format!("/api/agents/{id}/dev-command");
    let response = browser.post(&uri, Some(json!({"type": "eject"}))).await;
    assert_eq!(response.status, StatusCode::CONFLICT, "not connected yet");

    let (mut agent, _) = server.connect(&token).await;
    let response = browser.post(&uri, Some(json!({"type": "eject"}))).await;
    assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
    let sent = CommandId(response.body["command_id"].as_u64().unwrap());
    assert_eq!(
        agent.receive().await,
        ServerMessage::Command {
            id: sent,
            command: Command::Eject { drive: None },
        }
    );

    // An empty body sends `job_available`, with a JSON Content-Type or none.
    for content_type in [None, Some("application/json")] {
        let mut request = Request::post(&uri);
        if let Some(content_type) = content_type {
            request = request.header(header::CONTENT_TYPE, content_type);
        }
        let response = browser.send(request, Body::empty()).await;
        assert_eq!(response.status, StatusCode::OK, "{:?}", response.body);
        let sent = CommandId(response.body["command_id"].as_u64().unwrap());
        assert_eq!(
            agent.receive().await,
            ServerMessage::Command {
                id: sent,
                command: Command::JobAvailable,
            }
        );
    }
}

/// Each way of revoking an Agent: the request a browser makes for it.
const REVOCATIONS: [&str; 3] = ["disable", "delete", "regenerate"];

async fn revoke(browser: &mut support::Browser, id: i64, how: &str) {
    let uri = format!("/api/agents/{id}");
    let response = match how {
        "disable" => browser.patch(&uri, json!({"enabled": false})).await,
        "delete" => browser.delete(&uri).await,
        _ => browser.post(&format!("{uri}/token"), None).await,
    };
    assert!(response.status.is_success(), "{how}: {:?}", response.body);
}

/// The close the server sends next, skipping commands and pings; and how
/// many commands came before it.
async fn closed_after_commands(agent: &mut support::agent::TestAgent) -> (u16, usize) {
    let mut commands = 0;
    loop {
        match agent.frame().await {
            Message::Close(Some(frame)) => return (u16::from(frame.code), commands),
            Message::Text(text) => match serde_json::from_str(&text).unwrap() {
                ServerMessage::Command { .. } => commands += 1,
                other => panic!("expected a command or a close, got {other:?}"),
            },
            Message::Ping(_) | Message::Pong(_) => {}
            other => panic!("expected a close, got {other:?}"),
        }
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_revoke_during_the_hello_closes_the_connection_once_it_registers(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let mut browser = server.browser();
    let mut events = server.events().await;
    for how in REVOCATIONS {
        let (id, token) = server.register(&format!("slow-{how}")).await;
        // Authenticated, upgraded, and revoked before the hello registers
        // the connection.
        let mut agent = server.open(Some(&token)).await.unwrap();
        revoke(&mut browser, id, how).await;
        assert_eq!(
            events.next_event().await.1,
            json!({"type": "agent_changed", "agent_id": id}),
            "{how}"
        );
        agent
            .send(&AgentMessage::Hello(Hello::new("0.0.0-test")))
            .await;
        let frame = agent.closed().await;
        assert_eq!(u16::from(frame.code), close::REVOKED, "{how}");
        // Out of the registry once the close handshake is over.
        drop(agent);
        let mut waited = 0;
        while server.state.connections.is_online(id) {
            assert!(waited < 100, "{how}: still registered");
            tokio::time::sleep(Duration::from_millis(20)).await;
            waited += 1;
        }
        // It was never online, so nobody hears of it going offline.
        assert!(events.is_quiet().await, "{how}");
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_revoke_with_a_full_outbox_still_closes_the_connection(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("swamped").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));

    // Without an await, the socket task can't take any off the outbox.
    let mut sent = 0;
    loop {
        match server.state.connections.send(id, Command::JobAvailable) {
            Ok(_) => sent += 1,
            Err(SendError::Backlogged) => break,
            Err(other) => panic!("expected a backlog, got {other}"),
        }
    }
    server.state.connections.revoke(id);

    let (code, commands) = closed_after_commands(&mut agent).await;
    assert_eq!(code, close::REVOKED);
    // The close goes ahead of the commands still waiting.
    assert!(commands < sent, "{commands} of {sent} commands went first");
    assert_eq!(events.next_event().await.1, offline(id));
    assert!(!server.state.connections.is_online(id));
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_unencodable_message_ends_the_connection_cleanly(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (agent, token) = agents::create(
        &pool,
        NewAgent {
            name: "from-the-past".to_owned(),
            can_rip: false,
            can_host_media_libraries: true,
        },
    )
    .await
    .unwrap();
    let id = agent.id;
    let token = token.into_string();
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));
    agent
        .send(&AgentMessage::Status(Status {
            allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
            ..Status::default()
        }))
        .await;
    let mut browser = server.browser();
    let mut library = None;
    for _ in 0..100 {
        let response = browser
            .post(
                "/api/media-libraries",
                Some(json!({"name": "Music", "agent_id": id, "root_path": "/srv/music"})),
            )
            .await;
        if response.status == StatusCode::CREATED {
            library = response.body["id"].as_i64();
            break;
        }
        // Until the server has stored the roots.
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let library = library.expect("the library was never created");
    let planned = browser
        .post(
            "/api/jobs",
            Some(json!({"media_library_id": library, "steps": [{"op": "mkdir", "path": "a"}]})),
        )
        .await;
    assert_eq!(planned.status, StatusCode::CREATED, "{}", planned.body);
    let job_id = planned.body["id"].as_i64().unwrap();
    let executed = browser
        .post(&format!("/api/jobs/{job_id}/execute"), None)
        .await;
    assert_eq!(executed.status, StatusCode::OK, "{}", executed.body);
    // As a newer server version could have stored it: an operation this
    // one reads as `Unknown`, which it can't write back out.
    sqlx::query(r#"UPDATE jobs SET operations = '[{"op": "from_the_future"}]' WHERE id = $1"#)
        .bind(job_id)
        .execute(&pool)
        .await
        .unwrap();
    assert!(matches!(
        agent.receive().await,
        ServerMessage::Command {
            command: Command::JobAvailable,
            ..
        }
    ));
    agent.send(&AgentMessage::TakeJob).await;

    let frame = agent.closed().await;
    assert_eq!(u16::from(frame.code), close::INTERNAL_ERROR);
    let mut offline_seen = false;
    let mut failed_seen = false;
    while !(offline_seen && failed_seen) {
        let (_, event) = events.next_event().await;
        offline_seen |= event == offline(id);
        failed_seen |= event["type"] == "job_changed" && event["state"] == "failed";
    }
    assert!(!server.state.connections.is_online(id));
    // (From the database: the API can't show that operation either.)
    let (state, error): (String, String) =
        sqlx::query_as("SELECT state::text, error FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(state, "failed");
    assert!(error.contains("the Agent's connection ended"), "{error}");

    // The next connection works, and isn't handed the job again.
    let (mut again, _) = server.connect(&token).await;
    again.send(&AgentMessage::TakeJob).await;
    assert_eq!(again.receive().await, ServerMessage::NoJob);
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_oversized_message_is_refused(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("chatty").await;
    let mut events = server.events().await;
    let (mut agent, _) = server.connect(&token).await;
    assert_eq!(events.next_event().await.1, online(id));

    // At the limit is read (and isn't a message).
    agent.send_text(&"x".repeat(MAX_MESSAGE_BYTES)).await;
    match agent.receive().await {
        ServerMessage::Error(error) => assert_eq!(error.code, ErrorCode::BadMessage),
        other => panic!("expected an error, got {other:?}"),
    }
    // Over it isn't. (In two frames, so the server has read all of it and
    // the close isn't lost to a reset.)
    agent.send_in_two_frames(MAX_MESSAGE_BYTES + 1).await;
    assert_eq!(u16::from(agent.closed().await.code), close::MESSAGE_TOO_BIG);
    assert_eq!(events.next_event().await.1, offline(id));

    // Nor in place of the hello.
    let mut agent = server.open(Some(&token)).await.unwrap();
    agent.send_in_two_frames(MAX_MESSAGE_BYTES + 1).await;
    assert_eq!(u16::from(agent.closed().await.code), close::MESSAGE_TOO_BIG);
    assert!(events.is_quiet().await);
}

/// Connect with `token`, saying hello as `version`.
async fn connect_as(server: &Server, token: &str, version: &str) -> support::agent::TestAgent {
    let mut agent = server.open(Some(token)).await.unwrap();
    agent.send(&AgentMessage::Hello(Hello::new(version))).await;
    match agent.receive().await {
        ServerMessage::Welcome(_) => agent,
        other => panic!("expected a welcome, got {other:?}"),
    }
}

#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn an_agent_s_version_is_kept_from_its_hello(pool: PgPool) {
    let server = Server::start(&pool, Heartbeat::default()).await;
    let (id, token) = server.register("kitchen-mac").await;
    // Never connected: none.
    assert_eq!(server.agent_record(id).await["agent_version"], Value::Null);

    let mut events = server.events().await;
    let mut agent = connect_as(&server, &token, " 1.2.0 ").await;
    // Kept by the time the page hears it's online, and refetches it.
    assert_eq!(events.next_event().await.1, online(id));
    assert_eq!(server.agent_record(id).await["agent_version"], "1.2.0");
    let list = server.browser().get("/api/agents").await;
    assert_eq!(list.body[0]["agent_version"], "1.2.0");
    let own = server
        .browser()
        .get_with_token("/api/agent/self", &token)
        .await;
    assert_eq!(own.body["agent_version"], "1.2.0");
    agent.socket.close(None).await.unwrap();
    assert_eq!(events.next_event().await.1, offline(id));
    // Offline, it keeps the version it last said.
    assert_eq!(server.agent_record(id).await["agent_version"], "1.2.0");

    // Upgraded, it says another: a development build's.
    let mut agent = connect_as(&server, &token, "1.3.0-dev.866+g14ea0d2").await;
    assert_eq!(events.next_event().await.1, online(id));
    assert_eq!(
        server.agent_record(id).await["agent_version"],
        "1.3.0-dev.866+g14ea0d2"
    );
    agent.socket.close(None).await.unwrap();
    assert_eq!(events.next_event().await.1, offline(id));

    // A long one is cut, and a blank one is none.
    let long = "9".repeat(300);
    let mut agent = connect_as(&server, &token, &long).await;
    assert_eq!(events.next_event().await.1, online(id));
    assert_eq!(
        server.agent_record(id).await["agent_version"],
        "9".repeat(agents::VERSION_MAX_CHARS)
    );
    agent.socket.close(None).await.unwrap();
    assert_eq!(events.next_event().await.1, offline(id));
    let _agent = connect_as(&server, &token, "  ").await;
    assert_eq!(events.next_event().await.1, online(id));
    assert_eq!(server.agent_record(id).await["agent_version"], Value::Null);
}
