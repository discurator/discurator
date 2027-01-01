//! The open live update streams (`GET /api/events`), and ending them when
//! whoever opened one may no longer have it (#1329).
//!
//! A request is authenticated once, when it arrives, and a stream then stays
//! open for days. So each stream is kept here with whose it is and what it
//! was opened with ([`Key`]), and is ended in two ways:
//!
//! - **At once,** by what takes the right away: disabling or deleting the
//!   User, changing whether they are an Administrator (a stream knows that from
//!   when it opened), and a new password, which ends sessions. They call
//!   [`Streams::end`] once their change is committed.
//! - **Within [`RECHECK`],** by asking the database whether the key still
//!   works ([`key_works`]). That covers the rest: signing out, a session that
//!   expires, a revoked token, and the command line, which works on the
//!   database beside the server.
//!
//! A stream is added here before its key is checked once more, so a change
//! made while it was being opened either finds it here or is seen by that
//! check. A client whose stream ends connects again, as after any other
//! interruption, and is refused if it may not.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use sqlx::PgPool;
use tokio::sync::oneshot;

use crate::token::Hash;

/// How often an open stream's key is checked again.
pub const RECHECK: Duration = Duration::from_secs(60);

/// What a stream was opened with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Key {
    /// A session, by its token's hash.
    Session(Hash),
    /// A personal API token or a Device token, by its id.
    Token(i64),
}

#[derive(Debug)]
struct Open {
    user_id: i64,
    key: Key,
    /// Dropped to end the stream.
    _end: oneshot::Sender<()>,
}

#[derive(Debug, Default)]
struct Registry {
    next: u64,
    open: HashMap<u64, Open>,
}

/// The open streams. Clones share them.
#[derive(Debug, Clone)]
pub struct Streams {
    registry: Arc<Mutex<Registry>>,
    recheck: Duration,
}

impl Default for Streams {
    fn default() -> Self {
        Self::rechecking_every(RECHECK)
    }
}

impl Streams {
    /// Streams whose keys are checked `recheck` apart.
    pub fn rechecking_every(recheck: Duration) -> Self {
        Self {
            registry: Arc::default(),
            recheck,
        }
    }

    pub fn recheck(&self) -> Duration {
        self.recheck
    }

    /// Keep a stream until the [`Stream`] is dropped.
    pub fn open(&self, user_id: i64, key: Key) -> Stream {
        let (end, ended) = oneshot::channel();
        let mut registry = self.lock();
        let id = registry.next;
        registry.next += 1;
        registry.open.insert(
            id,
            Open {
                user_id,
                key,
                _end: end,
            },
        );
        Stream {
            streams: self.clone(),
            id,
            ended,
        }
    }

    /// End every stream of the User `user_id`.
    pub fn end(&self, user_id: i64) {
        self.lock().open.retain(|_, open| open.user_id != user_id);
    }

    /// End those streams of the User `user_id` that sessions opened, but not
    /// the session `keep`'s: when their password changes.
    pub fn end_sessions(&self, user_id: i64, keep: Option<&Hash>) {
        self.lock().open.retain(|_, open| match &open.key {
            Key::Session(session) => open.user_id != user_id || Some(session) == keep,
            Key::Token(_) => true,
        });
    }

    fn lock(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// An open stream's place in [`Streams`].
#[derive(Debug)]
pub struct Stream {
    streams: Streams,
    id: u64,
    ended: oneshot::Receiver<()>,
}

impl Stream {
    /// Wait until the stream is to end.
    pub async fn ended(&mut self) {
        // Only ever dropped, never sent to.
        let _ = (&mut self.ended).await;
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.streams.lock().open.remove(&self.id);
    }
}

/// Whether `key` still lets the User `user_id` in, as someone who `is_admin`
/// or not.
pub async fn key_works(
    db: &PgPool,
    user_id: i64,
    is_admin: bool,
    key: &Key,
) -> Result<bool, sqlx::Error> {
    let (session, token) = match key {
        Key::Session(hash) => (Some(hash.as_bytes()), None),
        Key::Token(id) => (None, Some(*id)),
    };
    sqlx::query_scalar!(
        r#"
        SELECT EXISTS (
            SELECT FROM users u
            WHERE u.id = $1 AND u.is_admin = $2 AND u.disabled_at IS NULL
              AND (EXISTS (SELECT FROM sessions s
                           WHERE s.user_id = u.id AND s.token_hash = $3 AND s.expires_at > now())
                   OR EXISTS (SELECT FROM personal_tokens t
                              WHERE t.user_id = u.id AND t.id = $4))
        ) AS "works!"
        "#,
        user_id,
        is_admin,
        session as Option<&[u8]>,
        token,
    )
    .fetch_one(db)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_ended(stream: &mut Stream) -> bool {
        stream.ended.try_recv() == Err(oneshot::error::TryRecvError::Closed)
    }

    #[test]
    fn only_the_streams_meant_end() {
        let streams = Streams::default();
        let session = |name: &str| Key::Session(crate::token::hash(name));
        let mut kims = streams.open(1, session("one"));
        let mut kims_other = streams.open(1, session("two"));
        let mut kims_token = streams.open(1, Key::Token(7));
        let mut sams = streams.open(2, session("three"));

        streams.end_sessions(1, Some(&crate::token::hash("one")));
        assert!(!is_ended(&mut kims));
        assert!(is_ended(&mut kims_other));
        assert!(!is_ended(&mut kims_token));

        streams.end(1);
        assert!(is_ended(&mut kims));
        assert!(is_ended(&mut kims_token));
        assert!(!is_ended(&mut sams));
    }

    #[test]
    fn a_closed_stream_is_forgotten() {
        let streams = Streams::default();
        let stream = streams.open(1, Key::Token(7));
        assert_eq!(streams.lock().open.len(), 1);
        drop(stream);
        assert!(streams.lock().open.is_empty());
    }
}
