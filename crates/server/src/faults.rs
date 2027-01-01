//! Faults the integration tests make on purpose, in a build with the
//! `faults` feature only, which the server's tests turn on and no build
//! that is shipped has.
//!
//! - [`panic_when_ending`] makes a job's end-of-job step panic, as a bug in
//!   its kind's would, so the tests can drive every way a job ends into it
//!   (#565).
//! - [`panic_when_handling`] makes the handling of one kind of an Agent's
//!   messages panic, as a bug in its handler would, so the tests can show
//!   the Agent stays on its connection (#594).
//!
//! Tests share one process, each with a database of its own whose ids
//! start at 1, so a fault names the database too.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use sqlx::PgConnection;

/// What a fault is about: a job's end, or a kind of message from an Agent.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Target {
    Ending(i64),
    Handling { agent_id: i64, kind: &'static str },
}

/// The faults to come: how many more times each panics, by database and
/// what it is about.
static PANICS: Mutex<Option<HashMap<(String, Target), u32>>> = Mutex::new(None);

/// Make the end-of-job step of the job `job_id`, in the database `db` is
/// connected to, panic the next `times` times it runs.
pub async fn panic_when_ending(db: &sqlx::PgPool, job_id: i64, times: u32) {
    arm(db, Target::Ending(job_id), times).await;
}

/// Make handling the Agent `agent_id`'s messages of the kind `kind` (their
/// `type`, such as `job_progress`), in the database `db` is connected to,
/// panic the next `times` times.
pub async fn panic_when_handling(db: &sqlx::PgPool, agent_id: i64, kind: &str, times: u32) {
    let kind = KINDS
        .iter()
        .copied()
        .find(|known| *known == kind)
        .unwrap_or_else(|| panic!("no message is of the kind {kind}"));
    arm(db, Target::Handling { agent_id, kind }, times).await;
}

/// The kinds of message [`panic_when_handling`] knows.
const KINDS: &[&str] = &[
    "hello",
    "status",
    "progress",
    "command_result",
    "take_job",
    "job_progress",
    "job_finished",
    "rip",
    "disc",
    "rip_progress",
    "rip_ended",
    "rip_log",
    "scan_files",
    "unknown",
];

async fn arm(db: &sqlx::PgPool, target: Target, times: u32) {
    let database = database(&mut db.acquire().await.unwrap()).await;
    PANICS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .insert((database, target), times);
}

/// Panic if the job `job_id`'s end-of-job step is to.
pub(crate) async fn strike(tx: &mut PgConnection, job_id: i64) {
    if due(tx, Target::Ending(job_id)).await {
        panic!("a fault made on purpose in ending Job {job_id}");
    }
}

/// Panic if handling the Agent `agent_id`'s message of the kind `kind` is
/// to.
pub(crate) async fn strike_message(db: &sqlx::PgPool, agent_id: i64, kind: &'static str) {
    let Ok(mut connection) = db.acquire().await else {
        return;
    };
    if due(&mut connection, Target::Handling { agent_id, kind }).await {
        drop(connection);
        panic!("a fault made on purpose in handling a {kind} message");
    }
}

/// Whether `target`'s fault is due, counting it off if it is.
async fn due(connection: &mut PgConnection, target: Target) -> bool {
    let database = database(connection).await;
    let mut panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
    match panics.get_or_insert_default().get_mut(&(database, target)) {
        Some(times) if *times > 0 => {
            *times -= 1;
            true
        }
        _ => false,
    }
}

/// The name of the database `connection` is to. Not a checked query, so
/// `.sqlx/` needn't be prepared with the feature on.
async fn database(connection: &mut PgConnection) -> String {
    sqlx::query_scalar::<_, String>("SELECT current_database()::text")
        .fetch_one(connection)
        .await
        .unwrap()
}
