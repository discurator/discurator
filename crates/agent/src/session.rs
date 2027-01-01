//! One connection to the server: connect with the token, say hello, report
//! the Drives, then answer commands (and report the Drives again when they
//! change) and carry out jobs until it ends.
//!
//! A job runs on a thread of its own ([`crate::executor`]), so the socket
//! goes on answering the heartbeat while it hashes and writes files; its
//! progress comes back over a channel. One runs at a time. When the
//! connection ends, the job stops after the operation it is in, since the
//! server can't hear the rest: the connection waits for that before it
//! returns, so the next one can't start a second job beside it.
//!
//! What the job did may not have reached the server: the operation it was
//! in when the connection ended, and progress sent that was still on its
//! way. So the Agent keeps every `job_progress` the server hasn't confirmed
//! hearing ([`Unconfirmed`], in memory, across connections), and sends them
//! again first thing on the next connection. The server's answer to a
//! `take_job` confirms them: it reads one connection's messages in order,
//! so it has heard everything sent before the `take_job` it answers.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use discurator_protocol::{
    AgentMessage, Command, CommandId, CommandResult, DriveReport, ErrorCode, Hello, Job,
    JobFinished, JobId, JobOutcome, JobProgress, Outcome, ServerMessage, Status, Welcome, close,
};
use futures_util::{SinkExt, StreamExt};
use tokio::{
    sync::{mpsc, watch},
    time::Instant,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        self, Message,
        client::IntoClientRequest,
        error::CapacityError,
        http::{HeaderValue, StatusCode, header::AUTHORIZATION},
        protocol::{CloseFrame, WebSocketConfig, frame::coding::CloseCode},
    },
};

/// How long connecting, the hello and the server's welcome may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(20);

/// How long to wait for the server to answer a close.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);

/// How often to look for Drives coming and going.
const DRIVE_POLL: Duration = Duration::from_secs(5);

use crate::{
    databases::Databases, drives::DriveSource, executor, library_roots::LibraryRoots, relay::Relay,
    ripping::Ripper, threads::Threads,
};

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Where to connect, and with what.
pub struct Target {
    /// The Agent WebSocket's `ws://` or `wss://` URL.
    pub url: String,
    pub token: String,
}

impl Target {
    /// The target for the server at `server` (`http(s)://host[:port]`, or
    /// `ws(s)://`), which may have a path prefix.
    pub fn new(server: &str, token: String) -> anyhow::Result<Self> {
        let server = server.trim().trim_end_matches('/');
        let base = if let Some(rest) = server.strip_prefix("http://") {
            format!("ws://{rest}")
        } else if let Some(rest) = server.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if server.starts_with("ws://") || server.starts_with("wss://") {
            server.to_owned()
        } else {
            anyhow::bail!("the server URL must start with http://, https://, ws:// or wss://");
        };
        Ok(Self {
            url: format!("{base}{}", discurator_protocol::PATH),
            token,
        })
    }
}

/// How a connection ended, and so how soon to try again.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// It ended or never got going, in a way that may be gone by the next
    /// attempt. `connected` is how long it was up after the welcome, if it
    /// got that far.
    Lost {
        why: String,
        connected: Option<Duration>,
    },
    /// The server refused the Agent in a way that retrying soon won't fix.
    Refused { why: String },
    /// The Agent is shutting down.
    Shutdown,
}

/// The progress of the Agent's last job the server hasn't confirmed
/// hearing: the operations it carried out (or refused) whose
/// `job_progress` may have been lost with a connection. Kept from one
/// connection to the next, and sent again after the next welcome, before
/// the `take_job`; the server ignores what it has heard already, and
/// records the rest of a job that its connection's end cut off. The answer
/// to that `take_job` confirms them all.
///
/// It is in memory only: if the Agent itself stops, what the server never
/// heard stays unknown to it.
#[derive(Debug, Default)]
pub struct Unconfirmed {
    progress: Vec<JobProgress>,
}

impl Unconfirmed {
    /// Whether there is nothing the server hasn't confirmed.
    pub fn is_empty(&self) -> bool {
        self.progress.is_empty()
    }

    /// `progress` is about to be sent.
    fn sending(&mut self, progress: &JobProgress) {
        self.progress.push(progress.clone());
    }

    /// The server answered a `take_job`: it has heard everything before it.
    fn confirmed(&mut self) {
        self.progress.clear();
    }

    /// What to send again on a new connection.
    fn again(&self) -> impl Iterator<Item = AgentMessage> + '_ {
        self.progress.iter().cloned().map(AgentMessage::JobProgress)
    }
}

/// Connect, and run the connection until it ends or `shutdown` becomes true.
/// `unconfirmed` is what the previous connections left that the server may
/// not have heard; pass the same one to every connection. Without Rip
/// sessions: commands to rip, eject or load are answered unsupported.
pub async fn run(
    target: &Target,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    unconfirmed: &mut Unconfirmed,
    shutdown: &mut watch::Receiver<bool>,
) -> Ended {
    run_with(target, drives, library_roots, unconfirmed, shutdown, None).await
}

/// [`run`], with the Rip sessions of `ripper` (the same one for every
/// connection): it hears what is in the Drives and how Rips go, and gets
/// the server's commands to rip, cancel, eject and load, and its receipts.
pub async fn run_with(
    target: &Target,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    unconfirmed: &mut Unconfirmed,
    shutdown: &mut watch::Receiver<bool>,
    ripper: Option<&Ripper>,
) -> Ended {
    run_with_threads(
        target,
        drives,
        library_roots,
        unconfirmed,
        shutdown,
        ripper,
        Threads::default(),
    )
    .await
}

/// [`run_with`], reading `threads` files at once in a Scan (`scan_threads`).
pub async fn run_with_threads(
    target: &Target,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    unconfirmed: &mut Unconfirmed,
    shutdown: &mut watch::Receiver<bool>,
    ripper: Option<&Ripper>,
    threads: Threads,
) -> Ended {
    let handshake = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(target));
    let (mut socket, welcome) = tokio::select! {
        handshake = handshake => match handshake {
            Ok(Ok(connected)) => connected,
            Ok(Err(ended)) => return ended,
            Err(_) => return lost("the server didn't answer in time", None),
        },
        () = stopped(shutdown) => return Ended::Shutdown,
    };
    tracing::info!(
        agent_id = welcome.agent_id,
        agent_name = welcome.agent_name,
        server_version = welcome.server_version,
        "connected"
    );
    crate::notify::status(&format!(
        "Connected to {} as {}",
        target.url, welcome.agent_name
    ));
    let connected = Instant::now();
    match converse(
        &mut socket,
        &welcome,
        drives,
        library_roots,
        Jobs::new(unconfirmed, Relay::new(target).ok(), threads),
        shutdown,
        ripper,
    )
    .await
    {
        Ended::Lost { why, .. } => lost(why, Some(connected.elapsed())),
        other => other,
    }
}

/// Connect, say hello and wait for the welcome.
async fn handshake(target: &Target) -> Result<(Socket, Welcome), Ended> {
    let mut request =
        target
            .url
            .as_str()
            .into_client_request()
            .map_err(|error| Ended::Refused {
                why: format!("bad server URL: {error}"),
            })?;
    let authorization =
        HeaderValue::from_str(&format!("Bearer {}", target.token)).map_err(|_| Ended::Refused {
            why: "the token has characters a header can't hold".to_owned(),
        })?;
    request.headers_mut().insert(AUTHORIZATION, authorization);

    // A longer message from the server is refused (`failed`).
    let limits = WebSocketConfig::default()
        .max_message_size(Some(discurator_protocol::MAX_MESSAGE_BYTES))
        .max_frame_size(Some(discurator_protocol::MAX_MESSAGE_BYTES));
    let mut socket = match connect_async_with_config(request, Some(limits), false).await {
        Ok((socket, _)) => socket,
        Err(tungstenite::Error::Http(response)) => return Err(refused_upgrade(response.status())),
        Err(error) => return Err(lost(format!("couldn't connect: {error}"), None)),
    };
    let hello = AgentMessage::Hello(Hello::new(crate::VERSION).with_features(crate::FEATURES));
    send(&mut socket, &hello)
        .await
        .map_err(|error| lost(error, None))?;
    let welcome = welcome(&mut socket).await?;
    Ok((socket, welcome))
}

/// Wait for the welcome; whatever else ends the connection first is how it
/// ended.
async fn welcome(socket: &mut Socket) -> Result<Welcome, Ended> {
    // The error the server sent before closing, which says more than the
    // close's reason.
    let mut error = None;
    loop {
        let message = match socket.next().await {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Close(frame))) => return Err(closed(frame.as_ref(), error)),
            Some(Ok(_)) => continue,
            Some(Err(failure)) => return Err(failed(socket, failure).await),
            None => return Err(lost("the server ended the connection", None)),
        };
        match serde_json::from_str::<ServerMessage>(&message) {
            Ok(ServerMessage::Welcome(welcome)) => return Ok(welcome),
            Ok(ServerMessage::Error(message)) => {
                if message.code == ErrorCode::ProtocolMismatch {
                    tracing::error!(message = message.message, "protocol version mismatch");
                } else {
                    tracing::warn!(code = ?message.code, message = message.message, "the server reported an error");
                }
                error = Some(message.message);
            }
            Ok(other) => tracing::warn!(?other, "unexpected message before the welcome"),
            Err(failure) => tracing::warn!(%failure, "the server sent a malformed message"),
        }
    }
}

/// After the welcome: send again what the server hasn't confirmed hearing,
/// report where Media libraries are allowed and the Drives, and answer
/// commands and carry out jobs, until the connection ends. A job still
/// running then is stopped, and waited for, and what it did kept for the
/// next connection.
async fn converse(
    socket: &mut Socket,
    welcome: &Welcome,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    mut jobs: Jobs<'_>,
    shutdown: &mut watch::Receiver<bool>,
    ripper: Option<&Ripper>,
) -> Ended {
    let ended = talk(
        socket,
        welcome,
        drives,
        library_roots,
        shutdown,
        &mut jobs,
        ripper,
    )
    .await;
    jobs.stop().await;
    if let Some(ripper) = ripper {
        ripper.disconnected();
    }
    ended
}

async fn talk(
    socket: &mut Socket,
    welcome: &Welcome,
    drives: &dyn DriveSource,
    library_roots: &LibraryRoots,
    shutdown: &mut watch::Receiver<bool>,
    jobs: &mut Jobs<'_>,
    ripper: Option<&Ripper>,
) -> Ended {
    // Before anything else, and before the take_job that confirms them.
    let again: Vec<AgentMessage> = jobs.unconfirmed.again().collect();
    if !again.is_empty() {
        tracing::info!(
            messages = again.len(),
            "sending again the job's progress the server may not have heard"
        );
    }
    for message in &again {
        if let Err(error) = send(socket, message).await {
            return lost(error, None);
        }
    }
    // The roots come from the configuration, so once per connection does.
    if let Err(error) = send(socket, &AgentMessage::Status(roots_status(library_roots))).await {
        return lost(error, None);
    }
    // Anything queued while the Agent was away.
    if let Some(ask) = jobs.ask()
        && let Err(error) = send(socket, &ask).await
    {
        return lost(error, None);
    }
    // What the Rip sessions say. The sender stays here too, so without a
    // ripper nothing ever comes.
    let (rips_outbox, mut rips) = tokio::sync::mpsc::unbounded_channel();
    if let Some(ripper) = ripper {
        ripper.connected(rips_outbox.clone());
    }
    // What the server was last told, so it hears again only of a change.
    let mut reported = None;
    let mut poll = tokio::time::interval(DRIVE_POLL);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // The server pings every heartbeat; three silent ones mean it is gone.
    // Only what the server sends counts, not the Drive polls.
    let silence = Duration::from_secs(welcome.heartbeat_secs.max(1) * 3);
    let mut heard = Instant::now();
    loop {
        let frame = tokio::select! {
            // The first tick is at once: the Drives go with the first status.
            _ = poll.tick() => {
                if let Some(status) = drive_status(drives, &mut reported)
                    && let Err(error) = send(socket, &AgentMessage::Status(status)).await
                {
                    return lost(error, None);
                }
                continue;
            }
            Some(message) = rips.recv() => {
                // The server must know a Drive before it hears of its disc,
                // and the Rip sessions may have seen it first.
                if matches!(message, AgentMessage::Disc(_))
                    && let Some(status) = drive_status(drives, &mut reported)
                    && let Err(error) = send(socket, &AgentMessage::Status(status)).await
                {
                    return lost(error, None);
                }
                if let Err(error) = send(socket, &message).await {
                    return lost(error, None);
                }
                continue;
            }
            message = jobs.next_message() => {
                for message in jobs.relay(message) {
                    if let Err(error) = send(socket, &message).await {
                        return lost(error, None);
                    }
                }
                continue;
            }
            () = stopped(shutdown) => {
                // The connection is still up, so the job can say how far it
                // got before it goes: otherwise the server can't know what
                // the operation in progress did, nor what the last ones
                // whose progress was still on its way did.
                jobs.wind_down(socket).await;
                close_with(socket, close::NORMAL, "the Agent is shutting down").await;
                return Ended::Shutdown;
            }
            frame = tokio::time::timeout_at(heard + silence, socket.next()) => frame.map_err(|_| ()),
        };
        heard = Instant::now();
        let text = match frame {
            Err(_) => {
                return lost(
                    format!(
                        "heard nothing from the server for {} seconds",
                        silence.as_secs()
                    ),
                    None,
                );
            }
            Ok(None) => return lost("the server ended the connection", None),
            Ok(Some(Err(error))) => return failed(socket, error).await,
            Ok(Some(Ok(Message::Close(frame)))) => return closed(frame.as_ref(), None),
            // tungstenite answers pings by itself.
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_)))) => continue,
            Ok(Some(Ok(Message::Binary(_)))) => {
                tracing::warn!("the server sent a binary frame");
                continue;
            }
            Ok(Some(Ok(Message::Text(text)))) => text,
        };
        let replies = match serde_json::from_str::<ServerMessage>(&text) {
            Ok(ServerMessage::Command {
                id,
                command: Command::JobAvailable,
            }) => {
                tracing::info!(command_id = %id, "a job is available");
                let mut replies = vec![result(id, Outcome::Succeeded)];
                replies.extend(jobs.ask());
                replies
            }
            Ok(ServerMessage::Command {
                id,
                command: Command::CancelJob { job_id },
            }) => vec![result(id, jobs.cancel(job_id))],
            Ok(ServerMessage::Command { id, command }) => match (ripper, command) {
                (Some(ripper), Command::StartRip(start)) => {
                    vec![result(id, ripper.start(start).await)]
                }
                (Some(ripper), Command::CancelRip { drive }) => {
                    vec![result(id, ripper.cancel(drive).await)]
                }
                (Some(ripper), Command::Eject { drive: Some(drive) }) => {
                    vec![result(id, ripper.eject(drive).await)]
                }
                (Some(ripper), Command::Load { drive: Some(drive) }) => {
                    vec![result(id, ripper.load(drive).await)]
                }
                (Some(ripper), Command::DetectDrive { drive }) => {
                    vec![result(id, ripper.detect(drive).await)]
                }
                (_, command) => vec![execute(id, command)],
            },
            Ok(ServerMessage::Job(job)) => jobs.start(
                job,
                library_roots,
                ripper.map(Ripper::databases),
                ripper.map(Ripper::spool),
            ),
            Ok(ServerMessage::NoJob) => {
                jobs.answered();
                Vec::new()
            }
            Ok(ServerMessage::Error(message)) => {
                tracing::warn!(code = ?message.code, message = message.message, "the server reported an error");
                Vec::new()
            }
            Ok(ServerMessage::RipReceipt(receipt)) => {
                tracing::debug!(disc = receipt.disc_id, outcome = ?receipt.outcome, "a Rip's receipt");
                if let Some(ripper) = ripper {
                    ripper.receipt(receipt);
                }
                Vec::new()
            }
            Ok(ServerMessage::Welcome(_)) => {
                tracing::warn!("a second welcome");
                Vec::new()
            }
            Ok(ServerMessage::Unknown) => {
                tracing::debug!("ignored a message of a type this Agent doesn't know");
                Vec::new()
            }
            Err(error) => {
                tracing::warn!(%error, "the server sent a malformed message");
                jobs.unreadable(&text, &error)
            }
        };
        for reply in replies {
            if let Err(error) = send(socket, &reply).await {
                return lost(error, None);
            }
        }
    }
}

/// The jobs of one connection: the one running, if any.
struct Jobs<'a> {
    running: Option<Running>,
    /// A `take_job` is waiting for its answer.
    asking: bool,
    /// Progress the server hasn't confirmed hearing, on this connection or
    /// an earlier one.
    unconfirmed: &'a mut Unconfirmed,
    /// The server's Transfer spool, for `upload` and `download`.
    relay: Option<Relay>,
    /// How many files a Scan reads at once.
    threads: Threads,
}

/// A job running on its own thread.
struct Running {
    job_id: JobId,
    cancel: Arc<AtomicBool>,
    /// Its progress, and at the end how it finished.
    messages: mpsc::UnboundedReceiver<AgentMessage>,
    thread: tokio::task::JoinHandle<()>,
}

impl<'a> Jobs<'a> {
    fn new(unconfirmed: &'a mut Unconfirmed, relay: Option<Relay>, threads: Threads) -> Self {
        Self {
            running: None,
            asking: false,
            unconfirmed,
            relay,
            threads,
        }
    }

    /// The server answered the `take_job`, so it has heard everything sent
    /// before it.
    fn answered(&mut self) {
        self.asking = false;
        self.unconfirmed.confirmed();
    }

    /// A `take_job`, if the Agent is idle and hasn't already asked.
    fn ask(&mut self) -> Option<AgentMessage> {
        if self.running.is_some() || self.asking {
            return None;
        }
        self.asking = true;
        Some(AgentMessage::TakeJob)
    }

    /// Start carrying `job` out; what to tell the server.
    fn start(
        &mut self,
        job: Job,
        roots: &LibraryRoots,
        databases: Option<&Databases>,
        spool: Option<&std::path::Path>,
    ) -> Vec<AgentMessage> {
        self.answered();
        if let Some(running) = &self.running {
            tracing::warn!(job = %job.job_id, running = %running.job_id, "a job while another is running");
            return vec![finished(
                job.job_id,
                JobOutcome::Failed {
                    message: format!("the Agent is already running job {}", running.job_id),
                },
            )];
        }
        tracing::info!(job = %job.job_id, operations = job.operations.len(), "starting a job");
        let (sender, messages) = mpsc::unbounded_channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let job_id = job.job_id;
        let thread = tokio::task::spawn_blocking({
            let roots = roots.clone();
            let cancel = cancel.clone();
            let databases = databases.cloned();
            let relay = self.relay.clone();
            let spool = spool.map(std::path::Path::to_path_buf);
            let threads = self.threads;
            move || {
                let context = executor::Context {
                    roots: &roots,
                    databases: databases.as_ref(),
                    relay: relay.as_ref(),
                    spool: spool.as_deref(),
                    threads,
                };
                let outcome = executor::run_in(&context, &job, &cancel, |message| {
                    let _ = sender.send(message);
                });
                tracing::info!(job = %job.job_id, ?outcome, "finished a job");
                let _ = sender.send(finished(job.job_id, outcome));
            }
        });
        self.running = Some(Running {
            job_id,
            cancel,
            messages,
            thread,
        });
        Vec::new()
    }

    /// The running job's next message; `None` when its thread ended without
    /// finishing (it panicked). Never resolves while no job is running.
    async fn next_message(&mut self) -> Option<AgentMessage> {
        match &mut self.running {
            Some(running) => running.messages.recv().await,
            None => std::future::pending().await,
        }
    }

    /// What to send for a message from the running job: it, and once the
    /// job has finished, a `take_job` for the next.
    fn relay(&mut self, message: Option<AgentMessage>) -> Vec<AgentMessage> {
        let message = match message {
            Some(AgentMessage::JobProgress(progress)) => {
                self.unconfirmed.sending(&progress);
                return vec![AgentMessage::JobProgress(progress)];
            }
            // A scan's files aren't kept to send again: a scan the server
            // didn't hear all of is run again.
            Some(message @ AgentMessage::ScanFiles(_)) => return vec![message],
            Some(message) => message,
            None => {
                let job_id = self.running.as_ref().expect("a job is running").job_id;
                tracing::error!(job = %job_id, "the job's thread failed");
                finished(
                    job_id,
                    JobOutcome::Failed {
                        message: "the Agent failed while carrying out the job".to_owned(),
                    },
                )
            }
        };
        self.running = None;
        let mut messages = vec![message];
        messages.extend(self.ask());
        messages
    }

    /// Cancel the job `job_id`, if it is the one running.
    fn cancel(&mut self, job_id: JobId) -> Outcome {
        match &self.running {
            Some(running) if running.job_id == job_id => {
                tracing::info!(job = %job_id, "cancelling the job after the operation in progress");
                running.cancel.store(true, Ordering::Release);
                Outcome::Succeeded
            }
            _ => Outcome::Failed {
                message: format!("the Agent isn't running job {job_id}"),
            },
        }
    }

    /// A message the Agent couldn't read: if it was a job, refuse it, so
    /// the server doesn't wait for one that never runs.
    fn unreadable(&mut self, text: &str, error: &serde_json::Error) -> Vec<AgentMessage> {
        #[derive(serde::Deserialize)]
        struct Probe {
            #[serde(rename = "type")]
            kind: String,
            job_id: JobId,
        }
        match serde_json::from_str::<Probe>(text) {
            Ok(probe) if probe.kind == "job" => {
                self.answered();
                let mut replies = vec![finished(
                    probe.job_id,
                    JobOutcome::Failed {
                        message: format!(
                            "the Agent can't read the job (is it older than the server?): {error}"
                        ),
                    },
                )];
                replies.extend(self.ask());
                replies
            }
            _ => Vec::new(),
        }
    }

    /// Shutting down while connected: stop the running job, if there is
    /// one, after the operation it is in, and send the server its progress
    /// and how it finished, as long as the connection lasts.
    async fn wind_down(&mut self, socket: &mut Socket) {
        let Some(mut running) = self.running.take() else {
            return;
        };
        tracing::info!(
            job = %running.job_id,
            "shutting down: stopping the job after the operation in progress"
        );
        running.cancel.store(true, Ordering::Release);
        while let Some(message) = running.messages.recv().await {
            let last = matches!(message, AgentMessage::JobFinished(_));
            if let AgentMessage::JobProgress(progress) = &message {
                self.unconfirmed.sending(progress);
            }
            if let Err(error) = send(socket, &message).await {
                tracing::warn!(job = %running.job_id, %error, "couldn't report the job's end");
                break;
            }
            if last {
                break;
            }
        }
        let _ = running.thread.await;
    }

    /// Stop the running job, if there is one, and wait for the operation it
    /// is in to end. Its progress the server couldn't be sent is kept for
    /// the next connection.
    async fn stop(&mut self) {
        if let Some(mut running) = self.running.take() {
            tracing::warn!(
                job = %running.job_id,
                "the connection ended: stopping the job after the operation in progress"
            );
            running.cancel.store(true, Ordering::Release);
            let _ = running.thread.await;
            let mut kept = 0;
            while let Ok(message) = running.messages.try_recv() {
                if let AgentMessage::JobProgress(progress) = message {
                    self.unconfirmed.sending(&progress);
                    kept += 1;
                }
            }
            tracing::info!(
                job = %running.job_id,
                unsent = kept,
                unconfirmed = self.unconfirmed.progress.len(),
                "keeping the job's progress for the next connection"
            );
        }
    }
}

/// Resolves once the Agent is shutting down. (`wait_for`'s guard isn't
/// `Send`, so it is dropped here rather than held by a `select!`.)
async fn stopped(shutdown: &mut watch::Receiver<bool>) {
    let _ = shutdown.wait_for(|stopping| *stopping).await;
}

fn finished(job_id: JobId, outcome: JobOutcome) -> AgentMessage {
    AgentMessage::JobFinished(JobFinished { job_id, outcome })
}

fn result(id: CommandId, outcome: Outcome) -> AgentMessage {
    AgentMessage::CommandResult(CommandResult {
        command: id,
        outcome,
    })
}

/// A status reporting the Drives, if they aren't what the server was last
/// told (`reported`, which this updates). Failing to find them is logged and
/// reports nothing, so a passing failure doesn't make every Drive absent.
fn drive_status(
    drives: &dyn DriveSource,
    reported: &mut Option<Vec<DriveReport>>,
) -> Option<Status> {
    let found = match drives.drives() {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(error = format!("{error:#}"), "couldn't look for Drives");
            return None;
        }
    };
    if reported.as_ref() == Some(&found) {
        return None;
    }
    tracing::info!(
        drives = ?found.iter().map(|drive| &drive.device).collect::<Vec<_>>(),
        "reporting the Drives"
    );
    *reported = Some(found.clone());
    Some(Status {
        drives: Some(found),
        ..Status::default()
    })
}

/// A status reporting where Media libraries are allowed.
fn roots_status(library_roots: &LibraryRoots) -> Status {
    Status {
        allowed_library_roots: Some(library_roots.reported()),
        ..Status::default()
    }
}

/// Answer a command neither the jobs nor the Rip sessions take: without a
/// ripper, the ripping and tray commands are unsupported.
fn execute(id: CommandId, command: Command) -> AgentMessage {
    tracing::info!(command_id = %id, ?command, "received a command");
    let outcome = match command {
        Command::Eject { drive: None } | Command::Load { drive: None } => Outcome::Failed {
            message: "the command doesn't say which Drive".to_owned(),
        },
        _ => Outcome::Unsupported,
    };
    AgentMessage::CommandResult(CommandResult {
        command: id,
        outcome,
    })
}

async fn send(socket: &mut Socket, message: &AgentMessage) -> Result<(), String> {
    let text = discurator_protocol::encode(message).map_err(|error| error.to_string())?;
    socket
        .send(Message::text(text))
        .await
        .map_err(|error| error.to_string())
}

/// Close the connection with `code`, and give the server a moment to answer.
async fn close_with(socket: &mut Socket, code: u16, reason: &str) {
    let frame = CloseFrame {
        code: CloseCode::from(code),
        reason: reason.into(),
    };
    let _ = socket.close(Some(frame)).await;
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
        while let Some(Ok(_)) = socket.next().await {}
    })
    .await;
}

/// How a connection whose read failed ended. A message longer than the
/// protocol allows is refused with [`close::MESSAGE_TOO_BIG`].
async fn failed(socket: &mut Socket, error: tungstenite::Error) -> Ended {
    if let tungstenite::Error::Capacity(CapacityError::MessageTooLong { size, max_size }) = error {
        tracing::warn!(size, max_size, "the server sent a message that is too big");
        close_with(socket, close::MESSAGE_TOO_BIG, "message too big").await;
    }
    lost(error, None)
}

fn lost(why: impl std::fmt::Display, connected: Option<Duration>) -> Ended {
    Ended::Lost {
        why: why.to_string(),
        connected,
    }
}

/// How a connection the server closed ended. `error` is the message the
/// server sent before closing, if any.
fn closed(frame: Option<&CloseFrame>, error: Option<String>) -> Ended {
    let Some(frame) = frame else {
        return lost("the server closed the connection", None);
    };
    let code = u16::from(frame.code);
    let why = error.unwrap_or_else(|| frame.reason.to_string());
    match code {
        close::PROTOCOL_MISMATCH => Ended::Refused {
            why: format!("protocol version mismatch: {why}"),
        },
        close::REVOKED => Ended::Refused {
            why: "the Agent was disabled or deleted, or its token regenerated".to_owned(),
        },
        close::REPLACED => Ended::Refused {
            why: "another connection with this Agent's token replaced this one: is another \
                  agent running with the same token?"
                .to_owned(),
        },
        close::HELLO_EXPECTED => Ended::Refused {
            why: format!("the server refused the hello: {why}"),
        },
        _ => lost(
            format!("the server closed the connection ({code}: {why})"),
            None,
        ),
    }
}

/// How an upgrade request the server answered with an HTTP error ended.
fn refused_upgrade(status: StatusCode) -> Ended {
    match status {
        StatusCode::UNAUTHORIZED => Ended::Refused {
            why: "the server doesn't accept this token: check it, or regenerate it".to_owned(),
        },
        StatusCode::FORBIDDEN => Ended::Refused {
            why: "the server refused the Agent: it is disabled".to_owned(),
        },
        // A proxy that isn't up yet, a server restarting: try again.
        status => lost(format!("the server answered {status}"), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_socket_url_comes_from_the_server_url() {
        let url = |server| Target::new(server, String::new()).unwrap().url;
        assert_eq!(
            url("http://127.0.0.1:8080"),
            "ws://127.0.0.1:8080/api/agent/ws"
        );
        assert_eq!(
            url("https://cds.example.org/"),
            "wss://cds.example.org/api/agent/ws"
        );
        assert_eq!(
            url("https://example.org/discurator"),
            "wss://example.org/discurator/api/agent/ws"
        );
        assert_eq!(
            url("ws://localhost:8080"),
            "ws://localhost:8080/api/agent/ws"
        );
        assert!(Target::new("example.org", String::new()).is_err());
        assert!(Target::new("ftp://example.org", String::new()).is_err());
    }

    fn frame(code: u16, reason: &str) -> CloseFrame {
        CloseFrame {
            code: CloseCode::from(code),
            reason: reason.into(),
        }
    }

    #[test]
    fn closes_that_retrying_wont_fix_are_refusals() {
        for code in [
            close::PROTOCOL_MISMATCH,
            close::HELLO_EXPECTED,
            close::REPLACED,
            close::REVOKED,
        ] {
            assert!(
                matches!(closed(Some(&frame(code, "x")), None), Ended::Refused { .. }),
                "{code}"
            );
        }
        for code in [
            close::NORMAL,
            close::GOING_AWAY,
            close::HEARTBEAT_TIMEOUT,
            1011,
        ] {
            assert!(
                matches!(closed(Some(&frame(code, "x")), None), Ended::Lost { .. }),
                "{code}"
            );
        }
        assert!(matches!(closed(None, None), Ended::Lost { .. }));
    }

    #[test]
    fn a_mismatch_reports_what_the_server_said() {
        let ended = closed(
            Some(&frame(
                close::PROTOCOL_MISMATCH,
                "protocol version mismatch",
            )),
            Some("the Agent speaks protocol version 2 and the server version 1".to_owned()),
        );
        assert_eq!(
            ended,
            Ended::Refused {
                why: "protocol version mismatch: the Agent speaks protocol version 2 and the \
                      server version 1"
                    .to_owned()
            }
        );
    }

    #[test]
    fn auth_failures_are_refusals_and_other_statuses_are_retried() {
        assert!(matches!(
            refused_upgrade(StatusCode::UNAUTHORIZED),
            Ended::Refused { .. }
        ));
        assert!(matches!(
            refused_upgrade(StatusCode::FORBIDDEN),
            Ended::Refused { .. }
        ));
        assert!(matches!(
            refused_upgrade(StatusCode::BAD_GATEWAY),
            Ended::Lost { .. }
        ));
    }

    #[test]
    fn every_command_is_logged_and_answered() {
        let drive = Some(discurator_protocol::DriveTarget::new("/dev/sr0"));
        assert_eq!(
            execute(CommandId(3), Command::Eject { drive }),
            AgentMessage::CommandResult(CommandResult {
                command: CommandId(3),
                outcome: Outcome::Unsupported,
            })
        );
        assert!(matches!(
            execute(CommandId(4), Command::Load { drive: None }),
            AgentMessage::CommandResult(CommandResult {
                outcome: Outcome::Failed { .. },
                ..
            })
        ));
    }

    struct Drives(std::sync::Mutex<anyhow::Result<Vec<DriveReport>>>);

    impl DriveSource for Drives {
        fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
            match &*self.0.lock().unwrap() {
                Ok(drives) => Ok(drives.clone()),
                Err(error) => Err(anyhow::anyhow!("{error}")),
            }
        }
    }

    #[test]
    fn the_roots_are_reported_as_configured() {
        let roots = LibraryRoots::new([std::path::PathBuf::from("/srv/music/")]).unwrap();
        assert_eq!(
            roots_status(&roots),
            Status {
                allowed_library_roots: Some(vec!["/srv/music".to_owned()]),
                ..Status::default()
            }
        );
        // None allowed is reported too, as none.
        assert_eq!(
            roots_status(&LibraryRoots::default()).allowed_library_roots,
            Some(Vec::new())
        );
    }

    #[tokio::test]
    async fn an_oversized_message_from_the_server_is_refused() {
        use tungstenite::protocol::frame::{
            Frame,
            coding::{Data, OpCode},
        };

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket.next().await.unwrap().unwrap(); // the hello
            let welcome = ServerMessage::Welcome(Welcome {
                protocol_version: discurator_protocol::PROTOCOL_VERSION,
                server_version: "0.0.0-test".to_owned(),
                agent_id: 1,
                agent_name: "test".to_owned(),
                heartbeat_secs: 20,
            });
            socket
                .send(Message::text(serde_json::to_string(&welcome).unwrap()))
                .await
                .unwrap();
            // In two frames, each short enough, so the Agent reads all of it.
            let bytes = discurator_protocol::MAX_MESSAGE_BYTES + 1;
            let first = bytes / 2;
            for (part, opcode, last) in [
                (first, Data::Text, false),
                (bytes - first, Data::Continue, true),
            ] {
                let frame = Frame::message("x".repeat(part), OpCode::Data(opcode), last);
                socket.send(Message::Frame(frame)).await.unwrap();
            }
            // What the Agent sends next, skipping its status and take_job.
            loop {
                match tokio::time::timeout(Duration::from_secs(5), socket.next()).await {
                    Ok(Some(Ok(Message::Close(frame)))) => return frame.map(|f| u16::from(f.code)),
                    Ok(Some(Ok(_))) => {}
                    other => panic!("expected a close, got {other:?}"),
                }
            }
        });

        let target = Target::new(&format!("http://{address}"), "dsa_test".to_owned()).unwrap();
        let drives = Drives(std::sync::Mutex::new(Ok(Vec::new())));
        let (_stop, mut stopping) = watch::channel(false);
        let ended = run(
            &target,
            &drives,
            &LibraryRoots::default(),
            &mut Unconfirmed::default(),
            &mut stopping,
        )
        .await;
        assert!(matches!(ended, Ended::Lost { .. }), "{ended:?}");
        assert_eq!(server.await.unwrap(), Some(close::MESSAGE_TOO_BIG));
    }

    /// A server for [`progress_is_sent_again_until_a_take_job_is_answered`]:
    /// accepts the next connection and welcomes it.
    async fn welcomed(listener: &tokio::net::TcpListener) -> Socket {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(MaybeTlsStream::Plain(stream))
            .await
            .unwrap();
        socket.next().await.unwrap().unwrap(); // the hello
        let welcome = ServerMessage::Welcome(Welcome {
            protocol_version: discurator_protocol::PROTOCOL_VERSION,
            server_version: "0.0.0-test".to_owned(),
            agent_id: 1,
            agent_name: "test".to_owned(),
            heartbeat_secs: 20,
        });
        socket
            .send(Message::text(serde_json::to_string(&welcome).unwrap()))
            .await
            .unwrap();
        socket
    }

    /// The job progress the Agent sends before its `take_job`, by operation.
    async fn before_take_job(socket: &mut Socket) -> Vec<u32> {
        let mut operations = Vec::new();
        loop {
            let message = tokio::time::timeout(Duration::from_secs(10), socket.next())
                .await
                .expect("the Agent said nothing")
                .unwrap()
                .unwrap();
            let Message::Text(text) = message else {
                continue;
            };
            match serde_json::from_str::<AgentMessage>(&text).unwrap() {
                AgentMessage::TakeJob => return operations,
                AgentMessage::JobProgress(progress) => operations.push(progress.operation),
                _ => {}
            }
        }
    }

    async fn send_server(socket: &mut Socket, message: &ServerMessage) {
        socket
            .send(Message::text(serde_json::to_string(message).unwrap()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn progress_is_sent_again_until_a_take_job_is_answered() {
        let root =
            std::env::temp_dir().join(format!("discurator-session-again-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(&root).unwrap();
        let roots = LibraryRoots::new([root.clone()]).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let path = root.join("a").to_str().unwrap().to_owned();
        let server = tokio::spawn(async move {
            // 1. A job, whose progress is heard, but then the connection
            //    drops: the server can't say whether it heard it.
            let mut socket = welcomed(&listener).await;
            assert_eq!(before_take_job(&mut socket).await, Vec::<u32>::new());
            let job = Job {
                job_id: JobId(7),
                operations: vec![discurator_protocol::Operation::Mkdir { path }],
            };
            send_server(&mut socket, &ServerMessage::Job(job)).await;
            loop {
                let Some(Ok(Message::Text(text))) = socket.next().await else {
                    panic!("the connection ended")
                };
                if let Ok(AgentMessage::JobProgress(_)) = serde_json::from_str(&text) {
                    break;
                }
            }
            drop(socket);
            // 2. It comes again before the take_job, which isn't answered.
            let mut socket = welcomed(&listener).await;
            assert_eq!(before_take_job(&mut socket).await, [0]);
            drop(socket);
            // 3. So it comes again, and this time the take_job is answered.
            let mut socket = welcomed(&listener).await;
            assert_eq!(before_take_job(&mut socket).await, [0]);
            send_server(&mut socket, &ServerMessage::NoJob).await;
            send_server(
                &mut socket,
                &ServerMessage::Command {
                    id: CommandId(1),
                    command: Command::JobAvailable,
                },
            )
            .await;
            // Asked for a job again: it had the answer.
            assert_eq!(before_take_job(&mut socket).await, Vec::<u32>::new());
            drop(socket);
            // 4. Nothing is unconfirmed any more.
            let mut socket = welcomed(&listener).await;
            assert_eq!(before_take_job(&mut socket).await, Vec::<u32>::new());
        });

        let target = Target::new(&format!("http://{address}"), "dsa_test".to_owned()).unwrap();
        let drives = Drives(std::sync::Mutex::new(Ok(Vec::new())));
        let (_stop, mut stopping) = watch::channel(false);
        let mut unconfirmed = Unconfirmed::default();
        for connection in 1..=4 {
            let ended = run(&target, &drives, &roots, &mut unconfirmed, &mut stopping).await;
            assert!(
                matches!(ended, Ended::Lost { .. }),
                "{connection}: {ended:?}"
            );
            assert_eq!(
                unconfirmed.is_empty(),
                connection >= 3,
                "after {connection}"
            );
        }
        server.await.unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn drives_are_reported_when_they_change() {
        let sr0 = DriveReport {
            device: "/dev/sr0".to_owned(),
            vendor: "ACME".to_owned(),
            model: "CD-ROM".to_owned(),
            serial: None,
            port: None,
        };
        let source = Drives(std::sync::Mutex::new(Ok(Vec::new())));
        let mut reported = None;
        // None is something to report too.
        assert_eq!(
            drive_status(&source, &mut reported),
            Some(Status {
                drives: Some(Vec::new()),
                ..Status::default()
            })
        );
        assert_eq!(drive_status(&source, &mut reported), None);
        *source.0.lock().unwrap() = Ok(vec![sr0.clone()]);
        assert_eq!(
            drive_status(&source, &mut reported),
            Some(Status {
                drives: Some(vec![sr0.clone()]),
                ..Status::default()
            })
        );
        // A failure reports nothing, rather than no Drives.
        *source.0.lock().unwrap() = Err(anyhow::anyhow!("sysfs is gone"));
        assert_eq!(drive_status(&source, &mut reported), None);
        *source.0.lock().unwrap() = Ok(vec![sr0]);
        assert_eq!(drive_status(&source, &mut reported), None);
    }
}
