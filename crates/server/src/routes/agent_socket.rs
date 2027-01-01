//! `GET /api/agent/ws`: the Agent WebSocket, which every Agent keeps open to
//! the server. The messages are the `discurator-protocol` crate's, whose docs
//! describe the conversation; `crate::connections` keeps track of who is
//! connected.
//!
//! Debug builds also have `POST /api/agents/{id}/dev-command`, which sends a
//! connected Agent a command, for trying the socket out by hand. Like the dev
//! sign-in, it answers only with `DISCURATOR_DEV_SIGN_IN` set and isn't in
//! the OpenAPI document.

use std::{
    collections::BTreeSet, error::Error as _, future::Future, panic::AssertUnwindSafe,
    time::Duration,
};

use crate::openapi::routes;
use axum::{
    body::Bytes,
    extract::{
        State,
        ws::{
            CloseFrame, Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection,
        },
    },
    http::HeaderMap,
    response::Response,
};
use discurator_protocol::{
    AgentMessage, Command, DriveReport, ErrorCode, ErrorMessage, Hello, HelloError, JobFinished,
    JobProgress, MAX_MESSAGE_BYTES, Outcome, PROTOCOL_VERSION, RipOutcome, RipReceipt, RipReport,
    ServerMessage, Welcome, close, encode, read_hello,
};
use futures_util::FutureExt;
use tokio::{sync::mpsc, sync::watch, time::Instant};
use utoipa_axum::router::OpenApiRouter;

use crate::{
    AppState, VERSION,
    agents::{self, Agent, AuthenticatedAgent},
    connections::{CloseSignal, Connection, Heartbeat, Outbound, REVOKED_REASON, Registration},
    drives,
    error::{ApiError, ErrorBody},
    events::LiveEvent,
    holdings, jobs, media_libraries, rip_sessions,
    rips::{self, RecordError},
    token::{self, Hash},
};

pub fn router() -> OpenApiRouter<AppState> {
    let router = OpenApiRouter::new().routes(routes!(agent_socket));
    // Not compiled into release builds at all, whatever the configuration.
    #[cfg(debug_assertions)]
    let router = router.route(
        "/api/agents/{id}/dev-command",
        axum::routing::post(dev::command),
    );
    router
}

/// How long the server waits for an Agent's hello.
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// How long the server waits for the Agent to answer its close frame.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// The Agent WebSocket
///
/// Upgrades to the WebSocket an Agent keeps open to the server, which sends
/// it commands over it and hears back its status, progress and results.
/// The messages are JSON text frames, described by the `discurator-protocol`
/// crate rather than this document. The Agent's first message is a `hello`
/// with its protocol version; a version the server doesn't speak gets an
/// `error` message and close code 4000. A message longer than 16 MiB gets
/// close code 1009.
///
/// While the socket is open the Agent is `online`. A newer connection from
/// the same Agent replaces an older one, which is closed with code 4002.
#[utoipa::path(
    get,
    path = "/api/agent/ws",
    tag = "agents",
    security(("agent_token" = [])),
    responses(
        (status = SWITCHING_PROTOCOLS, description = "The WebSocket is open."),
        (status = BAD_REQUEST, description = "Not a WebSocket upgrade request.", body = ErrorBody),
        (
            status = UNAUTHORIZED,
            description = "No token, or one that isn't any Agent's current token.",
            body = ErrorBody,
        ),
        (status = FORBIDDEN, description = "The Agent is disabled.", body = ErrorBody),
    ),
)]
async fn agent_socket(
    AuthenticatedAgent(agent): AuthenticatedAgent,
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    let upgrade = upgrade.map_err(|rejection| ApiError::BadRequest(rejection.body_text()))?;
    // What it authenticated with, to check again once it is registered.
    let token = token::bearer(&headers)
        .and_then(|presented| agents::TOKEN.hash(presented))
        .ok_or(ApiError::InvalidToken)?;
    Ok(upgrade
        .max_message_size(MAX_MESSAGE_BYTES)
        .max_frame_size(MAX_MESSAGE_BYTES)
        .on_upgrade(move |socket| run(state, agent, token, socket)))
}

/// One connection, from the hello to the close.
async fn run(state: AppState, agent: Agent, token: Hash, socket: WebSocket) {
    let _session = state.connections.session();
    let mut socket = Socket {
        socket,
        agent_id: agent.id,
        // Until the Agent has said hello, there is no heartbeat to go by.
        send_timeout: HELLO_TIMEOUT,
    };
    let shutdown = shutting_down(state.connections.closing());
    tokio::pin!(shutdown);

    let hello = tokio::select! {
        hello = handshake(&mut socket, &agent) => hello,
        () = &mut shutdown => {
            socket.close(close::GOING_AWAY, "the server is shutting down").await;
            return;
        }
    };
    let Some(hello) = hello else { return };

    let heartbeat = state.connections.heartbeat();
    socket.send_timeout = heartbeat.timeout;
    let Connection {
        registration,
        mut outbox,
        mut closing,
    } = state.connections.connect(agent.id);
    let mut presence = Presence {
        state: state.clone(),
        agent: agent.clone(),
        registration: Some(registration),
        announced: false,
        running: BTreeSet::new(),
    };
    // The token was checked before the upgrade, and a revoke since then
    // found no connection to close. One from now on finds this one, so
    // checking once more closes the gap.
    let ending = match agents::still_authorised(&state.db, agent.id, &token).await {
        Ok(true) => {
            tracing::info!(
                agent = agent.id,
                name = agent.name,
                agent_version = hello.agent_version,
                "Agent connected"
            );
            // Its version, for Settings › Agents and Drives (#493), kept
            // before `agent_online`, which has pages refetch the Agent: the
            // version only changes on a connect, so that event carries it.
            // Not keeping it is no reason to refuse the Agent.
            if let Err(error) =
                agents::record_version(&state.db, agent.id, &hello.agent_version).await
            {
                tracing::error!(
                    agent = agent.id,
                    error = &error as &dyn std::error::Error,
                    "couldn't keep the Agent's version"
                );
            }
            // What it can do (#917), for planning its jobs.
            if let Err(error) = agents::record_features(&state.db, agent.id, &hello.features).await
            {
                tracing::error!(
                    agent = agent.id,
                    error = &error as &dyn std::error::Error,
                    "couldn't keep the Agent's features"
                );
            }
            presence.announce();
            let welcome = ServerMessage::Welcome(Welcome {
                protocol_version: PROTOCOL_VERSION,
                server_version: VERSION.to_owned(),
                agent_id: agent.id,
                agent_name: agent.name.clone(),
                heartbeat_secs: heartbeat.interval.as_secs().max(1),
            });
            match socket.send_message(&welcome).await {
                Ok(()) => {
                    let mut conversation = Conversation {
                        outbox: &mut outbox,
                        closing: &mut closing,
                        heartbeat,
                        shutdown: &mut shutdown,
                    };
                    converse(
                        &mut socket,
                        &state,
                        &agent,
                        &mut conversation,
                        &mut presence.running,
                    )
                    .await
                }
                Err(ending) => ending,
            }
        }
        Ok(false) => {
            tracing::info!(
                agent = agent.id,
                name = agent.name,
                "refused an Agent revoked while it said hello"
            );
            Ending::Close(close::REVOKED, REVOKED_REASON)
        }
        Err(error) => {
            tracing::error!(
                agent = agent.id,
                error = &error as &dyn std::error::Error,
                "couldn't check the Agent's token again"
            );
            Ending::Close(close::INTERNAL_ERROR, "the server couldn't check the token")
        }
    };
    let why = match ending {
        Ending::Close(code, reason) => {
            socket.close(code, reason).await;
            reason
        }
        Ending::Closed => "the Agent closed it",
        Ending::Dropped => "the connection dropped",
    };
    presence.end(why).await;
}

/// A registered connection, until its end is recorded: by
/// [`end`](Self::end) when the conversation is over, or when it is dropped
/// without that (the socket task panicked, or was dropped itself), so the
/// Agent never stays online and its jobs running for a connection that is
/// gone.
struct Presence {
    state: AppState,
    agent: Agent,
    /// `None` once ended.
    registration: Option<Registration>,
    /// Whether browsers were told the Agent is online.
    announced: bool,
    /// The jobs handed out over this connection that haven't finished.
    running: BTreeSet<i64>,
}

/// What is left to do for a connection that ended, once it is out of the
/// registry.
struct Gone {
    state: AppState,
    agent: Agent,
    running: BTreeSet<i64>,
    /// Whether the Agent went offline with it, and browsers knew it online.
    offline: bool,
    /// Whether a newer connection had already replaced it.
    replaced: bool,
}

impl Presence {
    fn announce(&mut self) {
        self.announced = true;
        self.state.events.publish(LiveEvent::AgentOnline {
            agent_id: self.agent.id,
        });
    }

    async fn end(mut self, why: &str) {
        if let Some(gone) = self.forget() {
            gone.finish(why).await;
        }
    }

    /// Take the connection out of the registry, which can't wait: the Agent
    /// is offline from here on, unless a newer connection replaced it.
    fn forget(&mut self) -> Option<Gone> {
        let registration = self.registration.take()?;
        // A connection that replaced an announced one stands for it.
        let announced = self.announced || registration.replaced;
        let current = registration.end();
        Some(Gone {
            state: self.state.clone(),
            agent: self.agent.clone(),
            running: std::mem::take(&mut self.running),
            offline: current && announced,
            replaced: !current,
        })
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        let Some(gone) = self.forget() else { return };
        tracing::error!(
            agent = self.agent.id,
            name = self.agent.name,
            "the Agent's connection ended without closing"
        );
        // The rest needs the database; a runtime shutting down has none.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(gone.finish("the server's side of it failed"));
        }
    }
}

impl Gone {
    async fn finish(self, why: &str) {
        let Self {
            state,
            agent,
            running,
            offline,
            replaced,
        } = self;
        // The Agent stops a job when its connection ends: whatever it did
        // after can't be reported.
        interrupt_jobs(&state, &agent, &running).await;
        if replaced {
            tracing::info!(
                agent = agent.id,
                name = agent.name,
                why,
                "Agent connection replaced"
            );
            return;
        }
        if let Err(error) = agents::touch(&state.db, agent.id).await {
            tracing::error!(
                agent = agent.id,
                error = &error as &dyn std::error::Error,
                "couldn't record when the Agent was last seen"
            );
        }
        if offline {
            state
                .events
                .publish(LiveEvent::AgentOffline { agent_id: agent.id });
        }
        tracing::info!(
            agent = agent.id,
            name = agent.name,
            why,
            "Agent disconnected"
        );
    }
}

/// How a conversation ended.
enum Ending {
    /// The server ends it, with this close code and reason.
    Close(u16, &'static str),
    /// The Agent closed it.
    Closed,
    /// The socket failed.
    Dropped,
}

/// Wait for the Agent's hello and check it. `None` when it is refused (the
/// Agent has been told why) or the socket ended first.
async fn handshake(socket: &mut Socket, agent: &Agent) -> Option<Hello> {
    let first = match tokio::time::timeout(HELLO_TIMEOUT, socket.first_message()).await {
        Ok(First::Text(text)) => read_hello(&text),
        Ok(First::Binary) => Err(HelloError::NotHello("messages are text frames".to_owned())),
        Ok(First::TooBig) => {
            tracing::warn!(
                agent = agent.id,
                name = agent.name,
                "refused an Agent whose first message was too big"
            );
            socket.close(close::MESSAGE_TOO_BIG, TOO_BIG).await;
            return None;
        }
        Ok(First::Ended) => return None,
        Err(_) => Err(HelloError::NotHello(format!(
            "none arrived within {} seconds",
            HELLO_TIMEOUT.as_secs()
        ))),
    };
    let error = match first {
        Ok(hello) => return Some(hello),
        Err(error) => error,
    };
    let (code, close_code, reason) = match error {
        HelloError::ProtocolMismatch { agent: version } => {
            tracing::warn!(
                agent = agent.id,
                name = agent.name,
                agent_protocol = version,
                server_protocol = PROTOCOL_VERSION,
                "refused an Agent that speaks another protocol version"
            );
            (
                ErrorCode::ProtocolMismatch,
                close::PROTOCOL_MISMATCH,
                "protocol version mismatch",
            )
        }
        HelloError::NotHello(ref why) => {
            tracing::warn!(
                agent = agent.id,
                name = agent.name,
                why,
                "refused an Agent without a hello"
            );
            (
                ErrorCode::HelloExpected,
                close::HELLO_EXPECTED,
                "hello expected",
            )
        }
    };
    let message = ServerMessage::Error(ErrorMessage {
        code,
        message: error.to_string(),
    });
    if socket.send_message(&message).await.is_ok() {
        socket.close(close_code, reason).await;
    }
    None
}

/// The reason sent with [`close::MESSAGE_TOO_BIG`].
const TOO_BIG: &str = "message too big";

/// What a conversation listens to besides the socket.
struct Conversation<'a, S> {
    outbox: &'a mut mpsc::Receiver<Outbound>,
    closing: &'a mut CloseSignal,
    heartbeat: Heartbeat,
    shutdown: &'a mut S,
}

/// The connection after the handshake: commands out, the Agent's messages
/// in, and the heartbeat, until one side ends it.
async fn converse(
    socket: &mut Socket,
    state: &AppState,
    agent: &Agent,
    conversation: &mut Conversation<'_, impl Future<Output = ()> + Unpin>,
    running: &mut BTreeSet<i64>,
) -> Ending {
    let heartbeat = conversation.heartbeat;
    let mut ticks =
        tokio::time::interval_at(Instant::now() + heartbeat.interval, heartbeat.interval);
    let mut heard = Instant::now();
    loop {
        tokio::select! {
            biased;
            () = &mut *conversation.shutdown => return Ending::Close(close::GOING_AWAY, "the server is shutting down"),
            // Ahead of the outbox, so a close never waits behind commands.
            closing = conversation.closing.closed() => return Ending::Close(closing.code, closing.reason),
            outbound = conversation.outbox.recv() => match outbound {
                Some(Outbound { id, command }) => {
                    tracing::info!(agent = agent.id, command_id = %id, ?command, "sending a command");
                    if let Err(ending) = socket.send_message(&ServerMessage::Command { id, command }).await {
                        return ending;
                    }
                }
                // Only the registration's own end drops the sender.
                None => return Ending::Dropped,
            },
            frame = socket.socket.recv() => {
                heard = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        if let Some(reply) = receive(state, agent, running, text.as_str()).await
                            && let Err(ending) = socket.send_message(&reply).await
                        {
                            return ending;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {
                        tracing::warn!(agent = agent.id, "the Agent sent a binary frame");
                        if let Err(ending) = socket.send_message(&bad_message("messages are text frames")).await {
                            return ending;
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        tracing::debug!(agent = agent.id, ?frame, "the Agent closed the connection");
                        socket.drain().await;
                        return Ending::Closed;
                    }
                    Some(Err(error)) if too_big(&error) => {
                        tracing::warn!(agent = agent.id, name = agent.name, %error, "the Agent sent a message that is too big");
                        return Ending::Close(close::MESSAGE_TOO_BIG, TOO_BIG);
                    }
                    Some(Err(error)) => {
                        tracing::debug!(agent = agent.id, %error, "the Agent's connection failed");
                        return Ending::Dropped;
                    }
                    None => return Ending::Dropped,
                }
            }
            _ = ticks.tick() => {
                if heard.elapsed() >= heartbeat.timeout {
                    tracing::warn!(
                        agent = agent.id,
                        name = agent.name,
                        silent_secs = heard.elapsed().as_secs(),
                        "the Agent stopped answering"
                    );
                    return Ending::Close(close::HEARTBEAT_TIMEOUT, "no heartbeat");
                }
                if !socket.send(Message::Ping(Bytes::new())).await {
                    return Ending::Dropped;
                }
            }
        }
    }
}

/// Handle a message from the Agent; returns what to answer, if anything.
/// `running` is the jobs handed out over this connection and not finished.
///
/// A panic while handling it ends only that message's handling (#594):
/// logged as an error, with the Agent and the message's kind, and answered
/// ([`panicked`]), so the Agent stays on its connection. Otherwise the
/// task would die, the connection would be reset, and a message the Agent
/// sends again after reconnecting would do the same again each time.
async fn receive(
    state: &AppState,
    agent: &Agent,
    running: &mut BTreeSet<i64>,
    text: &str,
) -> Option<ServerMessage> {
    let message = match serde_json::from_str::<AgentMessage>(text) {
        Ok(message) => message,
        Err(error) => {
            tracing::warn!(agent = agent.id, %error, "the Agent sent a malformed message");
            return Some(bad_message(&format!("not a message: {error}")));
        }
    };
    let kind = kind(&message);
    let handled = AssertUnwindSafe(async {
        #[cfg(feature = "faults")]
        crate::faults::strike_message(&state.db, agent.id, kind).await;
        handle(state, agent, running, &message).await
    })
    .catch_unwind()
    .await;
    match handled {
        Ok(reply) => reply,
        Err(panic) => {
            let what = jobs::end::panic_message(panic.as_ref()).to_owned();
            panicked(state, agent, running, &message, kind, &what).await
        }
    }
}

/// The `type` of `message`, for logs.
fn kind(message: &AgentMessage) -> &'static str {
    match message {
        AgentMessage::Hello(_) => "hello",
        AgentMessage::Status(_) => "status",
        AgentMessage::Progress => "progress",
        AgentMessage::CommandResult(_) => "command_result",
        AgentMessage::TakeJob => "take_job",
        AgentMessage::JobProgress(_) => "job_progress",
        AgentMessage::JobFinished(_) => "job_finished",
        AgentMessage::Rip(_) => "rip",
        AgentMessage::Disc(_) => "disc",
        AgentMessage::RipProgress(_) => "rip_progress",
        AgentMessage::RipEnded(_) => "rip_ended",
        AgentMessage::RipLog(_) => "rip_log",
        AgentMessage::DriveFeatures(_) => "drive_features",
        AgentMessage::ScanFiles(_) => "scan_files",
        AgentMessage::Unknown => "unknown",
    }
}

/// Handling the Agent's `message` (of the kind `kind`) panicked, saying
/// `what`: log it, settle what must be, and answer it. Nothing is left for
/// the Agent to send again, since the connection stays up:
///
/// - `take_job` is answered `no_job`, which also confirms the progress the
///   Agent sent before it, so it stops sending that again. It asks again
///   after its next `job_available` or reconnect.
/// - `rip` is answered `refused`, so the Agent doesn't send it every 30
///   seconds: its staged files stay where they are.
/// - `job_finished` fails the job, saying the server couldn't record its
///   end, since the Agent won't say again how it ended and the job would
///   otherwise stay running until the Agent asks for another.
/// - Anything else is answered with a `server_failed` error, which the Agent
///   logs. What it was about is lost, as when the handler fails: progress
///   left unrecorded fails its job when it finishes (fewer operations done
///   than it has), and a Scan's files left out fail the Scan.
async fn panicked(
    state: &AppState,
    agent: &Agent,
    running: &mut BTreeSet<i64>,
    message: &AgentMessage,
    kind: &'static str,
    what: &str,
) -> Option<ServerMessage> {
    tracing::error!(
        agent = agent.id,
        name = agent.name,
        kind,
        panic = what,
        "handling the Agent's message panicked; its connection stays up"
    );
    match message {
        AgentMessage::TakeJob => Some(ServerMessage::NoJob),
        AgentMessage::Rip(report) => Some(ServerMessage::RipReceipt(RipReceipt {
            disc_id: report.disc_id,
            drive: report.drive.clone(),
            outcome: RipOutcome::Refused {
                message: format!(
                    "the server failed to record the Rip (it panicked: {what}); sending it \
                     again won't help"
                ),
            },
        })),
        AgentMessage::JobFinished(finished) => {
            running.remove(&finished.job_id.0);
            let why = format!(
                "the server failed to record how the Agent said the Job ended (it panicked: {what})"
            );
            let failed = AssertUnwindSafe(jobs::fail_running(
                &state.db,
                agent.id,
                finished.job_id.0,
                &why,
            ))
            .catch_unwind()
            .await;
            match failed {
                Ok(Ok(Some(change))) => publish_jobs(state, vec![change]),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => tracing::error!(
                    agent = agent.id,
                    job = %finished.job_id,
                    error = &error as &dyn std::error::Error,
                    "couldn't fail a job whose end the server failed to record"
                ),
                Err(panic) => tracing::error!(
                    agent = agent.id,
                    job = %finished.job_id,
                    panic = jobs::end::panic_message(panic.as_ref()),
                    "failing a job whose end the server failed to record panicked too"
                ),
            }
            Some(server_failed(kind, what))
        }
        _ => Some(server_failed(kind, what)),
    }
}

/// The answer to a message of the kind `kind` whose handling panicked,
/// saying `what`.
fn server_failed(kind: &str, what: &str) -> ServerMessage {
    ServerMessage::Error(ErrorMessage {
        code: ErrorCode::ServerFailed,
        message: format!("the server failed to handle the {kind} message (it panicked: {what})"),
    })
}

/// [`receive`]'s handling of each kind of `message`.
async fn handle(
    state: &AppState,
    agent: &Agent,
    running: &mut BTreeSet<i64>,
    message: &AgentMessage,
) -> Option<ServerMessage> {
    match message {
        AgentMessage::Hello(_) => {
            tracing::warn!(agent = agent.id, "the Agent said hello again");
            Some(bad_message("only the first message is a hello"))
        }
        AgentMessage::Status(status) => {
            tracing::debug!(agent = agent.id, ?status, "Agent status");
            if let Some(reported) = &status.drives {
                report_drives(state, agent, reported).await;
            }
            if let Some(allowed) = &status.allowed_library_roots {
                report_library_roots(state, agent, allowed).await;
            }
            None
        }
        AgentMessage::Progress => {
            tracing::debug!(agent = agent.id, "Agent progress");
            None
        }
        AgentMessage::CommandResult(result) => {
            tracing::info!(
                agent = agent.id,
                command_id = %result.command,
                outcome = ?result.outcome,
                "command result"
            );
            state.connections.answered(result.command, &result.outcome);
            let refused = match &result.outcome {
                Outcome::Failed { message } => Some(message.clone()),
                Outcome::Unsupported => Some("The Agent can't rip: it may be too old.".to_owned()),
                Outcome::Succeeded | Outcome::Unknown => None,
            };
            if let Some(message) = refused {
                let changed = rip_sessions::start_refused(
                    &state.db,
                    agent.id,
                    result.command.0 as i64,
                    &message,
                )
                .await;
                publish_session(
                    state,
                    agent,
                    changed.map(|changed| changed.into_iter().collect()),
                );
            }
            None
        }
        AgentMessage::Disc(report) => {
            let changed = rip_sessions::disc_reported(&state.db, agent.id, report).await;
            publish_session(state, agent, changed);
            // Its tray, for the buttons an empty Drive offers (#438).
            match drives::tray_reported(&state.db, agent.id, &report.drive.device, report.tray)
                .await
            {
                Ok(Some(drive_id)) => {
                    state.events.publish(LiveEvent::DriveChanged {
                        drive_id,
                        agent_id: agent.id,
                    });
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(agent = agent.id, %error, "couldn't store a Drive's tray");
                }
            }
            None
        }
        AgentMessage::RipProgress(progress) => {
            let changed = rip_sessions::progress(&state.db, agent.id, progress).await;
            publish_session(
                state,
                agent,
                changed.map(|changed| changed.into_iter().collect()),
            );
            None
        }
        AgentMessage::RipEnded(ended) => {
            tracing::info!(agent = agent.id, disc = ended.disc_id, outcome = ?ended.outcome, "a Rip ended");
            let changed = rip_sessions::ended(&state.db, agent.id, ended).await;
            publish_session(
                state,
                agent,
                changed.map(|changed| changed.into_iter().collect()),
            );
            None
        }
        AgentMessage::RipLog(reported) => {
            let changed = rip_sessions::log_reported(&state.db, agent.id, reported).await;
            publish_session(
                state,
                agent,
                changed.map(|changed| changed.into_iter().collect()),
            );
            None
        }
        AgentMessage::DriveFeatures(features) => {
            match drives::features_reported(&state.db, agent.id, features).await {
                Ok(Some(drive_id)) => {
                    tracing::info!(
                        agent = agent.id,
                        drive = drive_id,
                        "stored a Drive's features"
                    );
                    state.events.publish(LiveEvent::DriveChanged {
                        drive_id,
                        agent_id: agent.id,
                    });
                }
                Ok(None) => tracing::warn!(
                    agent = agent.id,
                    device = features.drive.device,
                    "features for a Drive the Agent hasn't reported"
                ),
                Err(error) => {
                    tracing::warn!(agent = agent.id, %error, "couldn't store a Drive's features");
                }
            }
            None
        }
        AgentMessage::TakeJob => Some(take_job(state, agent, running).await),
        AgentMessage::JobProgress(progress) => job_progress(state, agent, progress).await,
        AgentMessage::JobFinished(finished) => {
            running.remove(&finished.job_id.0);
            job_finished(state, agent, finished).await;
            None
        }
        AgentMessage::Rip(report) => Some(record_rip(state, agent, report).await),
        AgentMessage::ScanFiles(batch) => {
            crate::scans::record(state, agent.id, batch).await;
            None
        }
        AgentMessage::Unknown => {
            tracing::debug!(
                agent = agent.id,
                "ignored a message of a type this server doesn't know"
            );
            None
        }
    }
}

/// Store the Rip the Agent reported, tell browsers, and answer the Agent
/// whether it is stored.
async fn record_rip(state: &AppState, agent: &Agent, report: &RipReport) -> ServerMessage {
    let outcome = match rips::record(&state.db, agent.id, report).await {
        Ok(recorded) => {
            tracing::info!(
                agent = agent.id,
                disc = report.disc_id,
                rip = recorded.rip_id,
                verdict = ?recorded.verdict,
                "recorded a Rip"
            );
            state.events.publish(LiveEvent::RipRecorded {
                rip_id: recorded.rip_id,
                disc_id: recorded.disc_id,
                copy_id: recorded.copy_id,
                collection_id: recorded.collection_id,
                release_id: recorded.release_id,
                verdict: recorded.verdict,
            });
            // The session that ripped it, and how its User wants it finished.
            let finish = match rip_sessions::ripped(
                &state.db,
                agent.id,
                &report.drive,
                report.disc_id,
                recorded.rip_id,
            )
            .await
            {
                Ok(Some((changed, finish))) => {
                    state.events.publish(changed.event());
                    finish
                }
                Ok(None) => holdings::finish::FinishInput::New {},
                Err(error) => {
                    tracing::error!(
                        agent = agent.id,
                        error = &error as &dyn std::error::Error,
                        "couldn't mark the Rip's session ripped"
                    );
                    holdings::finish::FinishInput::New {}
                }
            };
            if let Some(transfer_id) = recorded.transfer_id {
                let state = state.clone();
                tokio::spawn(async move {
                    if let Err(error) = crate::transfers::advance(&state, transfer_id).await {
                        tracing::error!(
                            transfer = transfer_id,
                            error = &error as &dyn std::error::Error,
                            "couldn't start delivering a Rip"
                        );
                    }
                });
            }
            if recorded.staged {
                let state = state.clone();
                tokio::spawn(async move {
                    holdings::finish::finish_staged_as(
                        &state,
                        recorded.rip_id,
                        recorded.verdict,
                        finish,
                    )
                    .await;
                });
            }
            RipOutcome::Recorded {
                rip_id: recorded.rip_id,
            }
        }
        Err(RecordError::Refused(message)) => {
            tracing::warn!(
                agent = agent.id,
                disc = report.disc_id,
                message,
                "refused a Rip report"
            );
            RipOutcome::Refused { message }
        }
        Err(RecordError::Database(error)) => {
            tracing::error!(
                agent = agent.id,
                disc = report.disc_id,
                error = &error as &dyn std::error::Error,
                "couldn't store a Rip"
            );
            RipOutcome::Failed {
                message: "the server couldn't store the Rip; send it again later".to_owned(),
            }
        }
    };
    ServerMessage::RipReceipt(RipReceipt {
        disc_id: report.disc_id,
        drive: report.drive.clone(),
        outcome,
    })
}

/// Tell browsers of the Rip sessions that changed; log a failure.
fn publish_session(
    state: &AppState,
    agent: &Agent,
    changed: sqlx::Result<Vec<rip_sessions::Changed>>,
) {
    match changed {
        Ok(changed) => {
            for changed in changed {
                state.events.publish(changed.event());
            }
        }
        Err(error) => tracing::error!(
            agent = agent.id,
            error = &error as &dyn std::error::Error,
            "couldn't update a Rip session"
        ),
    }
}

/// Store the Drives the Agent reported, and tell browsers.
async fn report_drives(state: &AppState, agent: &Agent, reported: &[DriveReport]) {
    match drives::report(&state.db, &state.drive_offsets.list(), agent.id, reported).await {
        Ok(changed) => {
            tracing::info!(
                agent = agent.id,
                drives = reported.len(),
                "the Agent reported its Drives"
            );
            for drive_id in changed {
                state.events.publish(LiveEvent::DriveChanged {
                    drive_id,
                    agent_id: agent.id,
                });
            }
        }
        // The Agent reports again when it reconnects; nothing to tell it.
        Err(error) => tracing::error!(
            agent = agent.id,
            error = &error as &dyn std::error::Error,
            "couldn't store the Drives the Agent reported"
        ),
    }
}

/// Store the roots the Agent allows Media libraries under, and tell
/// browsers when they changed, and about the libraries that changed with
/// them.
async fn report_library_roots(state: &AppState, agent: &Agent, allowed: &[String]) {
    match media_libraries::report_roots(&state.db, agent.id, allowed).await {
        Ok(None) => {}
        Ok(Some(changed)) => {
            tracing::info!(
                agent = agent.id,
                roots = ?allowed,
                "the Agent reported where it allows Media libraries"
            );
            state
                .events
                .publish(LiveEvent::AgentChanged { agent_id: agent.id });
            for media_library_id in changed {
                state.events.publish(LiveEvent::MediaLibraryChanged {
                    media_library_id,
                    agent_id: agent.id,
                });
            }
        }
        Err(error) => tracing::error!(
            agent = agent.id,
            error = &error as &dyn std::error::Error,
            "couldn't store the library roots the Agent reported"
        ),
    }
    // Reported once each time it connects.
    crate::following::agent_connected(state, agent.id);
    crate::transfers::parts::agent_connected(state, agent.id);
}

/// Hand the Agent its next queued job, or say there is none.
async fn take_job(state: &AppState, agent: &Agent, running: &mut BTreeSet<i64>) -> ServerMessage {
    match jobs::take(&state.db, agent.id).await {
        Ok(taken) => {
            // An idle Agent isn't running the ones it was given before, on
            // this connection or another: `take` ended them.
            running.clear();
            publish_jobs(state, taken.failed);
            match taken.job {
                Some((job, change)) => {
                    tracing::info!(
                        agent = agent.id,
                        job = %job.job_id,
                        operations = job.operations.len(),
                        "handing the Agent a job"
                    );
                    running.insert(job.job_id.0);
                    state.events.publish(change.event());
                    ServerMessage::Job(job)
                }
                None => ServerMessage::NoJob,
            }
        }
        // The Agent asks again after its next job_available or reconnect.
        Err(error) => {
            tracing::error!(
                agent = agent.id,
                error = &error as &dyn std::error::Error,
                "couldn't find the Agent a job"
            );
            ServerMessage::NoJob
        }
    }
}

/// Record how an operation of the Agent's job ended. If the job has been
/// asked to stop, the answer is the `cancel_job` again: the one sent when it
/// was asked may not have reached the socket (an outbox that was full), and
/// this one goes straight out on it. An Agent that has it already just
/// stops after the operation it is in, as it was going to.
///
/// It may be progress the Agent sends again after a connection ended, for
/// a job that ended with it: recorded if the server hadn't heard it (and
/// then browsers are told what it changed of Holdings and Rips), ignored
/// if it had.
async fn job_progress(
    state: &AppState,
    agent: &Agent,
    progress: &JobProgress,
) -> Option<ServerMessage> {
    match jobs::record(&state.db, agent.id, progress).await {
        Ok(Some(change)) if change.state.is_finished() => {
            tracing::info!(
                agent = agent.id,
                job = change.job_id,
                operation = progress.operation,
                state = ?change.state,
                "recorded an operation reported after its job's connection ended"
            );
            state.events.publish(change.event());
            holdings::after_job(state, change);
        }
        Ok(Some(change)) => {
            state.events.publish(change.event());
            if change.cancel_requested {
                tracing::info!(
                    agent = agent.id,
                    job = change.job_id,
                    "asking the Agent to stop the job again"
                );
                return Some(ServerMessage::Command {
                    id: state.connections.command_id(),
                    command: Command::CancelJob {
                        job_id: progress.job_id,
                    },
                });
            }
        }
        // Sent again after a reconnect, it is usually heard already.
        Ok(None) => tracing::debug!(
            agent = agent.id,
            job = %progress.job_id,
            operation = progress.operation,
            "progress for a job the Agent isn't running, or heard already"
        ),
        Err(error) => tracing::error!(
            agent = agent.id,
            job = %progress.job_id,
            error = &error as &dyn std::error::Error,
            "couldn't record a job's progress"
        ),
    }
    None
}

/// Record how the Agent's job ended.
async fn job_finished(state: &AppState, agent: &Agent, finished: &JobFinished) {
    match jobs::finish(&state.db, agent.id, finished).await {
        Ok(Some(change)) => {
            tracing::info!(
                agent = agent.id,
                job = %finished.job_id,
                state = ?change.state,
                "a job finished"
            );
            state.events.publish(change.event());
            holdings::after_job(state, change);
        }
        Ok(None) => tracing::warn!(
            agent = agent.id,
            job = %finished.job_id,
            "the end of a job the Agent isn't running"
        ),
        Err(error) => tracing::error!(
            agent = agent.id,
            job = %finished.job_id,
            error = &error as &dyn std::error::Error,
            "couldn't record how a job ended"
        ),
    }
}

/// Fail the jobs a connection that ended was running.
async fn interrupt_jobs(state: &AppState, agent: &Agent, running: &BTreeSet<i64>) {
    if running.is_empty() {
        return;
    }
    let ids: Vec<i64> = running.iter().copied().collect();
    match jobs::interrupt(&state.db, &ids, "the Agent's connection ended").await {
        Ok(changes) => {
            for change in &changes {
                tracing::warn!(
                    agent = agent.id,
                    job = change.job_id,
                    "the Agent's connection ended during a job"
                );
            }
            publish_jobs(state, changes);
        }
        Err(error) => tracing::error!(
            agent = agent.id,
            error = &error as &dyn std::error::Error,
            "couldn't fail the jobs of a connection that ended"
        ),
    }
}

fn publish_jobs(state: &AppState, changes: Vec<jobs::Change>) {
    for change in changes {
        state.events.publish(change.event());
        holdings::after_job(state, change);
    }
}

fn bad_message(message: &str) -> ServerMessage {
    ServerMessage::Error(ErrorMessage {
        code: ErrorCode::BadMessage,
        message: message.to_owned(),
    })
}

/// Resolves once the server starts shutting down.
async fn shutting_down(mut closing: watch::Receiver<bool>) {
    let _ = closing.wait_for(|closed| *closed).await;
}

/// Whether a receive failed on a message longer than
/// [`MAX_MESSAGE_BYTES`].
fn too_big(error: &axum::Error) -> bool {
    matches!(
        error
            .source()
            .and_then(|source| source.downcast_ref::<tungstenite::Error>()),
        Some(tungstenite::Error::Capacity(
            tungstenite::error::CapacityError::MessageTooLong { .. }
        ))
    )
}

/// The first message of a connection.
enum First {
    Text(String),
    Binary,
    /// Longer than [`MAX_MESSAGE_BYTES`].
    TooBig,
    /// The socket ended first.
    Ended,
}

/// The socket, with sends that give up on an Agent that stopped reading.
struct Socket {
    socket: WebSocket,
    agent_id: i64,
    send_timeout: Duration,
}

impl Socket {
    /// Send `message`. If it can't be, how the connection ends:
    /// [`Ending::Dropped`] if the socket failed or is stuck, or a close with
    /// [`close::INTERNAL_ERROR`] if the message can't be encoded, which
    /// fails whatever job it was handing out.
    async fn send_message(&mut self, message: &ServerMessage) -> Result<(), Ending> {
        let text = match encode(message) {
            Ok(text) => text,
            Err(error) => {
                tracing::error!(
                    agent = self.agent_id,
                    error = &error as &dyn std::error::Error,
                    "couldn't encode a message for the Agent"
                );
                return Err(Ending::Close(
                    close::INTERNAL_ERROR,
                    "the server couldn't encode a message",
                ));
            }
        };
        if self.send(Message::Text(text.into())).await {
            Ok(())
        } else {
            Err(Ending::Dropped)
        }
    }

    async fn send(&mut self, message: Message) -> bool {
        matches!(
            tokio::time::timeout(self.send_timeout, self.socket.send(message)).await,
            Ok(Ok(()))
        )
    }

    /// The first message, skipping pings.
    async fn first_message(&mut self) -> First {
        loop {
            match self.socket.recv().await {
                Some(Ok(Message::Text(text))) => return First::Text(text.as_str().to_owned()),
                Some(Ok(Message::Binary(_))) => return First::Binary,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                Some(Err(error)) if too_big(&error) => return First::TooBig,
                Some(Ok(Message::Close(_)) | Err(_)) | None => return First::Ended,
            }
        }
    }

    /// Close with `code` and `reason`, and give the Agent a moment to answer.
    async fn close(&mut self, code: u16, reason: &'static str) {
        let frame = CloseFrame {
            code,
            reason: reason.into(),
        };
        if self.send(Message::Close(Some(frame))).await {
            self.drain().await;
        }
    }

    /// Read until the socket ends (after a close), for a moment at most, so
    /// the close handshake completes.
    async fn drain(&mut self) {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
            while let Some(Ok(_)) = self.socket.recv().await {}
        })
        .await;
    }
}

/// The test-command trigger for local development. It exists only in debug
/// builds, and even there only answers with `DISCURATOR_DEV_SIGN_IN` set.
#[cfg(debug_assertions)]
mod dev {
    use axum::{Json, extract::State};
    use discurator_protocol::Command;
    use serde::Serialize;

    use crate::{
        AppState,
        auth::User,
        connections::SendError,
        error::ApiError,
        extract::{self, Path},
    };

    #[derive(Serialize)]
    pub(super) struct Sent {
        command_id: u64,
    }

    /// Send the Agent `id` the command in the body (`{"type": "eject"}`), or
    /// `job_available` for an empty body.
    pub(super) async fn command(
        user: User,
        State(state): State<AppState>,
        Path(id): Path<i64>,
        body: Option<extract::Json<Command>>,
    ) -> Result<Json<Sent>, ApiError> {
        if !state.auth.dev_sign_in {
            return Err(ApiError::NotFound);
        }
        let command = body.map_or(Command::JobAvailable, |extract::Json(command)| command);
        let sent = state
            .connections
            .send(id, command)
            .map_err(|error| match error {
                SendError::NotConnected | SendError::Backlogged => {
                    ApiError::Conflict(error.to_string())
                }
            })?;
        tracing::info!(agent = id, user = user.id, command_id = %sent, "sent a dev command");
        Ok(Json(Sent { command_id: sent.0 }))
    }
}
