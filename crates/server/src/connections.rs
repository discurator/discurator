//! The Agents connected over the Agent WebSocket (`GET /api/agent/ws`), and
//! sending them [`Command`]s.
//!
//! The registry in `AppState` (`state.connections`) holds at most one
//! connection per Agent. A newer connection from the same Agent replaces the
//! older one, which is closed with [`close::REPLACED`]: the newest is the
//! one most likely to be alive. Other server code sends a command with
//! [`Connections::send`], which is answered later by a
//! [`CommandResult`](discurator_protocol::CommandResult) on the socket, or
//! with [`Connections::ask`], which waits for that answer: for a command a
//! User is waiting on, such as opening a tray (#437).
//!
//! The registry is in memory: after a restart every Agent is offline until
//! it reconnects, which it does by itself.
//!
//! Telling a connection to close (replaced or revoked) never waits in line
//! behind its commands and can't be lost to a full outbox: it is a
//! [`CloseSignal`] of its own, which the socket task heeds first.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use discurator_protocol::{Command, CommandId, Outcome, close};
use tokio::sync::{mpsc, oneshot, watch};

/// How many commands can wait for one Agent's socket before
/// [`Connections::send`] refuses more.
const OUTBOX_CAPACITY: usize = 64;

/// How a connection checks that its Agent is still there.
#[derive(Clone, Copy, Debug)]
pub struct Heartbeat {
    /// How often the server pings.
    pub interval: Duration,
    /// How long the server waits without hearing anything before it gives
    /// the connection up.
    pub timeout: Duration,
}

impl Default for Heartbeat {
    fn default() -> Self {
        Self::every(Duration::from_secs(20))
    }
}

impl Heartbeat {
    /// Ping every `interval` and give up after three silent ones, as the
    /// protocol tells Agents to.
    pub fn every(interval: Duration) -> Self {
        Self {
            interval,
            timeout: interval * 3,
        }
    }
}

/// A command for a connection's socket task to send.
#[derive(Debug, PartialEq)]
pub struct Outbound {
    pub id: CommandId,
    pub command: Command,
}

/// Why a connection is to close: the close code and reason to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closing {
    pub code: u16,
    pub reason: &'static str,
}

/// The reason sent with [`close::REVOKED`].
pub const REVOKED_REASON: &str = "the Agent's token was revoked";

/// Why [`Connections::send`] couldn't send a command.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SendError {
    #[error("the Agent isn't connected")]
    NotConnected,
    /// Its socket isn't taking commands as fast as they are sent.
    #[error("the Agent has too many commands waiting")]
    Backlogged,
}

/// Why [`Connections::ask`] has no answer.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AskError {
    #[error(transparent)]
    Send(#[from] SendError),
    /// It didn't answer in time: it may have gone, or be busy.
    #[error("the Agent didn't answer in time")]
    TimedOut,
}

/// The connected Agents. Cheap to clone: every clone is the same registry.
#[derive(Clone, Default)]
pub struct Connections {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    heartbeat: Heartbeat,
    /// By Agent id.
    connected: Mutex<HashMap<i64, Entry>>,
    next_connection: AtomicU64,
    next_command: AtomicU64,
    /// Becomes true on shutdown, which closes every connection.
    closed: watch::Sender<bool>,
    /// How many socket tasks are running, so shutdown can wait for them.
    sessions: watch::Sender<usize>,
    /// The commands someone [`ask`](Connections::ask)ed and is waiting on.
    waiting: Mutex<HashMap<CommandId, oneshot::Sender<Outcome>>>,
}

struct Entry {
    connection: u64,
    outbox: mpsc::Sender<Outbound>,
    /// Set once, by whatever closes the connection first.
    closing: watch::Sender<Option<Closing>>,
}

impl Entry {
    fn close(&self, code: u16, reason: &'static str) {
        self.closing.send_if_modified(|closing| {
            let first = closing.is_none();
            if first {
                *closing = Some(Closing { code, reason });
            }
            first
        });
    }
}

/// A connection just registered with [`Connections::connect`]: what its
/// socket task needs.
pub struct Connection {
    pub registration: Registration,
    /// The commands to send.
    pub outbox: mpsc::Receiver<Outbound>,
    /// When to close instead.
    pub closing: CloseSignal,
}

/// Resolves when the connection is to close. Check it before the outbox.
pub struct CloseSignal(watch::Receiver<Option<Closing>>);

impl CloseSignal {
    /// Wait until the connection is told to close; why. Never resolves if
    /// the registry forgets it without a word (only its own
    /// [`Registration`] does that).
    pub async fn closed(&mut self) -> Closing {
        if let Ok(closing) = self.0.wait_for(Option::is_some).await
            && let Some(closing) = *closing
        {
            return closing;
        }
        std::future::pending().await
    }
}

/// One registered connection. [`end`](Self::end) it when the socket ends;
/// dropping it (a panicking socket task does) ends it too, so the Agent
/// never stays online for a connection that is gone.
pub struct Registration {
    pub agent_id: i64,
    connection: u64,
    /// Whether it replaced an older connection of the same Agent, which
    /// then won't report the Agent offline itself.
    pub replaced: bool,
    inner: Arc<Inner>,
    ended: bool,
}

impl Registration {
    /// Forget the connection, whose socket has ended. `true` if it was the
    /// Agent's current one, so the Agent is now offline; `false` if a newer
    /// connection had already replaced it.
    pub fn end(mut self) -> bool {
        self.ended = true;
        self.inner.forget(self.agent_id, self.connection)
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if !self.ended {
            self.inner.forget(self.agent_id, self.connection);
        }
    }
}

/// Forgets an [`ask`](Connections::ask)ed command's waiter when dropped.
struct Forget<'a> {
    inner: &'a Inner,
    id: CommandId,
}

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        self.inner
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// Held by a socket task for as long as it runs; see
/// [`Connections::wait_closed`].
pub struct Session {
    inner: Arc<Inner>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.inner.sessions.send_modify(|count| *count -= 1);
    }
}

impl Connections {
    /// A registry whose connections use `heartbeat`. `Default` pings every
    /// 20 seconds.
    pub fn new(heartbeat: Heartbeat) -> Self {
        Self {
            inner: Arc::new(Inner {
                heartbeat,
                ..Inner::default()
            }),
        }
    }

    pub fn heartbeat(&self) -> Heartbeat {
        self.inner.heartbeat
    }

    /// Whether the Agent `agent_id` is connected.
    pub fn is_online(&self, agent_id: i64) -> bool {
        self.inner.lock().contains_key(&agent_id)
    }

    /// The ids of the Agents that are connected.
    pub fn online(&self) -> Vec<i64> {
        self.inner.lock().keys().copied().collect()
    }

    /// Send the Agent `agent_id` a command, if it is connected. Returns the
    /// id its result will carry. The command is only queued for the socket:
    /// a connection that drops before sending it loses it.
    pub fn send(&self, agent_id: i64, command: Command) -> Result<CommandId, SendError> {
        self.send_as(agent_id, self.command_id(), command)
    }

    /// [`send`](Self::send) the command as `id`, from
    /// [`command_id`](Self::command_id): for a sender that must record the
    /// id before the Agent can answer, since an Agent answers at once.
    pub fn send_as(
        &self,
        agent_id: i64,
        id: CommandId,
        command: Command,
    ) -> Result<CommandId, SendError> {
        let connected = self.inner.lock();
        let entry = connected.get(&agent_id).ok_or(SendError::NotConnected)?;
        entry
            .outbox
            .try_send(Outbound { id, command })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => SendError::Backlogged,
                mpsc::error::TrySendError::Closed(_) => SendError::NotConnected,
            })?;
        Ok(id)
    }

    /// Send the Agent `agent_id` a command and wait up to `timeout` for its
    /// result. The waiter is there before the command is sent, since an
    /// Agent answers at once.
    pub async fn ask(
        &self,
        agent_id: i64,
        command: Command,
        timeout: Duration,
    ) -> Result<Outcome, AskError> {
        let id = self.command_id();
        let (answer, answered) = oneshot::channel();
        self.waiting().insert(id, answer);
        // Gone however this ends: answered, timed out, or not sent.
        let forget = Forget {
            inner: &self.inner,
            id,
        };
        self.send_as(agent_id, id, command)?;
        let outcome = tokio::time::timeout(timeout, answered).await;
        drop(forget);
        match outcome {
            Ok(Ok(outcome)) => Ok(outcome),
            Ok(Err(_)) | Err(_) => Err(AskError::TimedOut),
        }
    }

    /// The result of the command `id` came: hand it to whoever
    /// [`ask`](Self::ask)ed, if anyone is waiting.
    pub fn answered(&self, id: CommandId, outcome: &Outcome) {
        if let Some(answer) = self.waiting().remove(&id) {
            let _ = answer.send(outcome.clone());
        }
    }

    fn waiting(&self) -> std::sync::MutexGuard<'_, HashMap<CommandId, oneshot::Sender<Outcome>>> {
        self.inner
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A new command id, for a command a socket task sends itself, outside
    /// the outbox (a cancel sent again in the answer to a `job_progress`).
    pub fn command_id(&self) -> CommandId {
        CommandId(self.inner.next_command.fetch_add(1, Ordering::Relaxed) + 1)
    }

    /// Register a new connection for the Agent `agent_id`, replacing (and
    /// closing) any it already has.
    ///
    /// A [`revoke`](Self::revoke) only reaches connections registered
    /// before it, so a socket task authenticated before registering must
    /// check its Agent again after this.
    pub fn connect(&self, agent_id: i64) -> Connection {
        let (outbox, receiver) = mpsc::channel(OUTBOX_CAPACITY);
        let (closing, close_signal) = watch::channel(None);
        let connection = self.inner.next_connection.fetch_add(1, Ordering::Relaxed);
        let replaced = self.inner.lock().insert(
            agent_id,
            Entry {
                connection,
                outbox,
                closing,
            },
        );
        if let Some(old) = &replaced {
            old.close(close::REPLACED, "replaced by a newer connection");
        }
        Connection {
            registration: Registration {
                agent_id,
                connection,
                replaced: replaced.is_some(),
                inner: self.inner.clone(),
                ended: false,
            },
            outbox: receiver,
            closing: CloseSignal(close_signal),
        }
    }

    /// Close the Agent's connection, if it has one, because it may no longer
    /// connect (disabled, deleted or given a new token). Its socket task
    /// closes with [`close::REVOKED`] ahead of any commands still waiting,
    /// and reports it offline.
    pub fn revoke(&self, agent_id: i64) {
        if let Some(entry) = self.inner.lock().get(&agent_id) {
            entry.close(close::REVOKED, REVOKED_REASON);
        }
    }

    /// Start a socket task: it holds the returned guard until it ends.
    pub fn session(&self) -> Session {
        self.inner.sessions.send_modify(|count| *count += 1);
        Session {
            inner: self.inner.clone(),
        }
    }

    /// Becomes true when the server shuts down: socket tasks then close with
    /// [`close::GOING_AWAY`] and end.
    pub fn closing(&self) -> watch::Receiver<bool> {
        self.inner.closed.subscribe()
    }

    /// Close every connection, now and from now on: on shutdown.
    pub fn close(&self) {
        self.inner.closed.send_replace(true);
    }

    /// Wait, at most `timeout`, until every socket task has ended (after
    /// [`close`](Self::close)), so they get to send their close frames.
    pub async fn wait_closed(&self, timeout: Duration) {
        let mut sessions = self.inner.sessions.subscribe();
        let _ = tokio::time::timeout(timeout, sessions.wait_for(|count| *count == 0)).await;
    }
}

impl Inner {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<i64, Entry>> {
        self.connected
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Remove the connection if it is still the Agent's current one; whether
    /// it was.
    fn forget(&self, agent_id: i64, connection: u64) -> bool {
        let mut connected = self.lock();
        match connected.get(&agent_id) {
            Some(entry) if entry.connection == connection => {
                connected.remove(&agent_id);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commands_reach_the_connected_agent_with_fresh_ids() {
        let connections = Connections::default();
        assert_eq!(
            connections.send(1, Command::Eject { drive: None }),
            Err(SendError::NotConnected)
        );
        let Connection {
            registration: _registration,
            mut outbox,
            ..
        } = connections.connect(1);
        assert!(connections.is_online(1));
        assert!(!connections.is_online(2));
        let first = connections.send(1, Command::Eject { drive: None }).unwrap();
        let second = connections.send(1, Command::Load { drive: None }).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            outbox.recv().await,
            Some(Outbound {
                id: first,
                command: Command::Eject { drive: None }
            })
        );
        assert_eq!(
            outbox.recv().await,
            Some(Outbound {
                id: second,
                command: Command::Load { drive: None }
            })
        );
    }

    #[tokio::test]
    async fn an_asked_command_waits_for_its_answer() {
        let connections = Connections::default();
        let wait = Duration::from_secs(5);
        assert_eq!(
            connections
                .ask(1, Command::Eject { drive: None }, wait)
                .await,
            Err(AskError::Send(SendError::NotConnected))
        );
        let mut connection = connections.connect(1);
        // The Agent refuses: the refusal is the answer.
        let asking = connections.ask(1, Command::Eject { drive: None }, wait);
        let answering = async {
            let sent = connection.outbox.recv().await.unwrap();
            // Another command's result isn't this one's.
            connections.answered(CommandId(sent.id.0 + 100), &Outcome::Succeeded);
            connections.answered(
                sent.id,
                &Outcome::Failed {
                    message: "/dev/sr0: Device or resource busy".to_owned(),
                },
            );
        };
        let (outcome, ()) = tokio::join!(asking, answering);
        assert_eq!(
            outcome,
            Ok(Outcome::Failed {
                message: "/dev/sr0: Device or resource busy".to_owned()
            })
        );
        // No answer: it gives up, and forgets the waiter.
        let outcome = connections
            .ask(1, Command::Load { drive: None }, Duration::from_millis(50))
            .await;
        assert_eq!(outcome, Err(AskError::TimedOut));
        assert!(connections.waiting().is_empty());
    }

    #[tokio::test]
    async fn the_newest_connection_wins() {
        let connections = Connections::default();
        let mut old = connections.connect(1);
        assert!(!old.registration.replaced);
        let mut new = connections.connect(1);
        assert!(new.registration.replaced);
        assert_eq!(
            old.closing.closed().await,
            Closing {
                code: close::REPLACED,
                reason: "replaced by a newer connection"
            }
        );
        let id = connections.send(1, Command::JobAvailable).unwrap();
        assert_eq!(
            new.outbox.recv().await,
            Some(Outbound {
                id,
                command: Command::JobAvailable
            })
        );
        // The old socket ending doesn't take the Agent offline.
        assert!(!old.registration.end());
        assert!(connections.is_online(1));
        assert!(new.registration.end());
        assert!(!connections.is_online(1));
    }

    #[tokio::test]
    async fn revoking_closes_the_connection() {
        let connections = Connections::default();
        // Nothing to close yet, and nothing kept for later: the socket task
        // checks its Agent again once registered.
        connections.revoke(1);
        let mut connection = connections.connect(1);
        connections.revoke(1);
        assert_eq!(connection.closing.closed().await.code, close::REVOKED);
    }

    #[tokio::test]
    async fn a_revoke_isnt_lost_to_a_full_outbox() {
        let connections = Connections::default();
        let mut connection = connections.connect(1);
        for _ in 0..OUTBOX_CAPACITY {
            connections.send(1, Command::Eject { drive: None }).unwrap();
        }
        assert_eq!(
            connections.send(1, Command::Eject { drive: None }),
            Err(SendError::Backlogged)
        );
        connections.revoke(1);
        // And the first reason to close is the one that counts.
        connections.connect(1);
        assert_eq!(connection.closing.closed().await.code, close::REVOKED);
    }

    #[tokio::test]
    async fn a_connection_whose_task_panics_goes_offline() {
        let connections = Connections::default();
        let connection = connections.connect(1);
        let task = tokio::spawn(async move {
            let _connection = connection;
            panic!("the socket task failed");
        });
        assert!(task.await.unwrap_err().is_panic());
        assert!(!connections.is_online(1));
    }

    #[tokio::test]
    async fn shutdown_waits_for_sessions() {
        let connections = Connections::default();
        let session = connections.session();
        let mut closing = connections.closing();
        let task = tokio::spawn(async move {
            closing.wait_for(|closed| *closed).await.unwrap();
            drop(session);
        });
        connections.close();
        connections.wait_closed(Duration::from_secs(5)).await;
        assert_eq!(*connections.inner.sessions.borrow(), 0);
        task.await.unwrap();
    }
}
