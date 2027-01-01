//! A job's end, settled in spite of the server's own bugs (#565).
//!
//! However a job ends (the Agent's finish, its connection's end, a late
//! result, a check of the disk, a cancel), the transaction that ends it
//! runs its kind's end-of-job step, [`crate::holdings::job_ended`]: what it
//! did to the files, and what it was for (a Scan reconciled, a Holding
//! settled, a Transfer moved on). That runs in the Agent's WebSocket task,
//! and every way the job can end runs it again, so a step that panics or
//! fails would leave the job running and its Agent unable to stay
//! connected, as reconciling a Scan did in #563.
//!
//! So the step runs in a savepoint of its own, with a panic caught
//! ([`ended`]). When it panics, or fails other than by the database's
//! passing trouble ([`passing`]), it is rolled back, logged as an error with
//! the job and its kind, and the job ends without it: `failed`, its `error`
//! naming what failed, and no longer `cut_off`, since nothing more about it
//! will be recorded. The step then runs once more, as a failed job's, which
//! settles what a failed job of its kind does: a Scan is failed with nothing
//! it found applied, and the files its done operations touched follow. If
//! that fails too it is rolled back as well, and only logged.
//!
//! A passing error (a lost connection, a deadlock) rolls back the whole
//! end as before, and the next way the job ends tries again.

use std::{any::Any, panic::AssertUnwindSafe};

use futures_util::FutureExt;
use sqlx::{Connection, PgConnection};

use super::{JobKind, LogLevel, bounded, log_end};
use crate::error::ApiError;

/// How a job's end-of-job step went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub(super) enum Ended {
    /// It ran: the job ends as its caller ends it.
    Settled,
    /// It panicked or failed, so the job is `failed` without it, with the
    /// line saying so in its log: its caller ends it no other way.
    Failed,
}

/// Run the job `id`'s end-of-job step ([`crate::holdings::job_ended`] with
/// `cut_off` and `from`), in `tx`, which holds it locked in the state it
/// ends in; or, when the step panics or fails, end the job `failed` without
/// it (the module docs).
pub(super) async fn ended(
    tx: &mut PgConnection,
    id: i64,
    cut_off: bool,
    from: u32,
) -> Result<Ended, ApiError> {
    let Err(what) = step(tx, id, cut_off, from).await? else {
        return Ok(Ended::Settled);
    };
    let job = sqlx::query!(
        r#"SELECT kind AS "kind: JobKind", error FROM jobs WHERE id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    tracing::error!(
        job = id,
        kind = ?job.kind,
        what,
        "the server failed to settle how a job ended: the job fails without it"
    );
    let mut why = match job.kind {
        JobKind::LibraryScan => {
            format!("the server failed to reconcile what it found ({what}): scan again")
        }
        JobKind::FollowDryRun => {
            format!("the server failed to work out what following would do ({what})")
        }
        _ => format!("the server failed to settle what it did ({what})"),
    };
    if let Some(error) = job.error {
        why.push_str(&format!("; before that: {error}"));
    }
    let why = bounded(&why);
    sqlx::query!(
        "UPDATE jobs SET state = 'failed', error = $2, cut_off = false,
                         finished_at = coalesce(finished_at, now()), updated_at = now()
         WHERE id = $1",
        id,
        why
    )
    .execute(&mut *tx)
    .await?;
    log_end(tx, id, LogLevel::Error, &format!("failed: {why}")).await?;
    if let Err(what) = step(tx, id, false, from).await? {
        tracing::error!(
            job = id,
            kind = ?job.kind,
            what,
            "the server failed to settle a job's end as a failed job's too"
        );
    }
    Ok(Ended::Failed)
}

/// The job's end-of-job step, in a savepoint: `Ok(Err(what))` when it
/// panicked or failed, saying how, and was rolled back.
async fn step(
    tx: &mut PgConnection,
    id: i64,
    cut_off: bool,
    from: u32,
) -> Result<Result<(), String>, ApiError> {
    let mut savepoint = tx.begin().await?;
    let run = AssertUnwindSafe(async {
        #[cfg(feature = "faults")]
        crate::faults::strike(&mut savepoint, id).await;
        crate::holdings::job_ended(&mut savepoint, id, cut_off, from).await
    })
    .catch_unwind()
    .await;
    let what = match run {
        Ok(Ok(())) => {
            savepoint.commit().await?;
            return Ok(Ok(()));
        }
        Ok(Err(error)) if passing(&error) => return Err(error),
        Ok(Err(error)) => format!("it failed: {error}"),
        Err(panic) => format!("it panicked: {}", panic_message(panic.as_ref())),
    };
    // A query the panic left unread is drained first.
    savepoint.rollback().await?;
    Ok(Err(what))
}

/// Whether `error` is the database's passing trouble rather than the step's
/// own: the connection or pool, a deadlock or serialization failure, the
/// server short of resources or shutting down. Ending the job again later
/// may well work.
fn passing(error: &ApiError) -> bool {
    let ApiError::Internal(error) = error else {
        return false;
    };
    match error.downcast_ref::<sqlx::Error>() {
        Some(
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed
            | sqlx::Error::WorkerCrashed,
        ) => true,
        Some(sqlx::Error::Database(error)) => error.code().is_some_and(|code| {
            ["08", "40", "53", "57"]
                .iter()
                .any(|class| code.starts_with(class))
        }),
        _ => false,
    }
}

/// What a caught panic said.
pub(crate) fn panic_message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("without a message")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panics_message_is_read_whether_static_or_formatted() {
        let caught = std::panic::catch_unwind(|| panic!("plain")).unwrap_err();
        assert_eq!(panic_message(caught.as_ref()), "plain");
        let index = 41;
        let caught =
            std::panic::catch_unwind(|| panic!("end byte index {index} is not a char boundary"))
                .unwrap_err();
        assert_eq!(
            panic_message(caught.as_ref()),
            "end byte index 41 is not a char boundary"
        );
        let caught = std::panic::catch_unwind(|| std::panic::panic_any(7)).unwrap_err();
        assert_eq!(panic_message(caught.as_ref()), "without a message");
    }

    #[test]
    fn only_the_databases_passing_trouble_is_passing() {
        assert!(passing(&sqlx::Error::PoolTimedOut.into()));
        assert!(passing(
            &sqlx::Error::Io(std::io::Error::other("reset")).into()
        ));
        assert!(!passing(&sqlx::Error::RowNotFound.into()));
        assert!(!passing(&ApiError::Conflict("no".to_owned())));
        assert!(!passing(&ApiError::Internal(anyhow::anyhow!("a bug"))));
    }
}
