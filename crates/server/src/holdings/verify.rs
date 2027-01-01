//! Verifying a Holding: checking its files on the disk against what the
//! server knows of them.
//!
//! [`verify`] plans one `holding_verify` job, queued at once: a `hash` of
//! every file the server knows in the Holding, its tracks and its cover
//! sidecar. A `hash` touches nothing and isn't refused for a missing file,
//! so the job goes through every one. Nor does it stop at a file that can't be
//! read (#1475): that one's row stays as it was, and the job fails at its end,
//! saying which it was, with what it found of the others recorded like any
//! other's. As the job ends, each finding is
//! recorded on the file's row (`files::apply`): `intact`, `changed` (the
//! audio is the same, so its tags or pictures were edited outside
//! Discurator), `audio_changed` or `missing`, with when and by which job.
//! The row keeps its hashes: a check reports, it doesn't guess which is
//! right, so a changed file stays one that the jobs planned against it
//! refuse. Each file that isn't intact gets a line in the job's log, and
//! [`summarise`] adds the counts.
//!
//! The files are named as the rows have them when it is planned, so it
//! isn't planned while another job that changes the Holding's files is
//! still to end (409): their paths may not be those by the time it runs.
//! Files the server doesn't know (one put there by hand) aren't looked for;
//! finding those is a scan's work (#59).

use super::{lock_library, nudge};
use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanStep},
    },
    media_libraries,
};

/// Plan and queue the job that checks the Holding `holding_id`'s files on
/// the disk, but those under the library's Excluded paths. Its id.
/// `NotFound` for no such Holding; 409 when it has no files (outside the
/// Excluded paths), or a job that changes them hasn't ended; 422 when its library's
/// Agent doesn't allow the root.
pub async fn verify(
    state: &AppState,
    holding_id: i64,
    created_by: Option<i64>,
) -> Result<i64, ApiError> {
    let (holding, library) = holding_and_library(state, holding_id).await?;
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    let change = plan(
        &mut tx,
        &library,
        (holding_id, holding.release_id),
        created_by,
        false,
    )
    .await?;
    tx.commit().await?;
    queued(state, change, holding.release_id);
    Ok(change.job_id)
}

/// The job of [`verify`], planned in `tx`, which holds the lock of its
/// `library`: [`queued`] is for once that is committed. With `unsuspected`,
/// only of the files that no verify has found otherwise than their rows say.
pub(crate) async fn plan(
    tx: &mut sqlx::PgConnection,
    library: &media_libraries::MediaLibrary,
    (holding_id, release_id): (i64, i64),
    created_by: Option<i64>,
    unsuspected: bool,
) -> Result<jobs::Change, ApiError> {
    refuse_while_pending(tx, holding_id).await?;
    let paths = sqlx::query_scalar!(
        "SELECT path FROM library_files
         WHERE holding_id = $1 AND NOT ($2 AND coalesce(verification <> 'intact', false))
         ORDER BY path",
        holding_id,
        unsuspected,
    )
    .fetch_all(&mut *tx)
    .await?;
    // The library's Excluded paths are skipped, as Scans skip them.
    let excluded = discurator_protocol::Excluded::parse(&library.excluded_paths)
        .map_err(|why| ApiError::Internal(anyhow::anyhow!("stored Excluded paths: {why}")))?;
    let paths: Vec<String> = paths
        .into_iter()
        .filter(|path| !excluded.excludes(path))
        .collect();
    if paths.is_empty() {
        return Err(ApiError::Conflict(
            "the Holding has no files to verify outside the Media library's Excluded \
             paths"
                .to_owned(),
        ));
    }
    let steps: Vec<PlanStep> = paths
        .into_iter()
        .map(|path| PlanStep::Hash { path })
        .collect();
    let operations = planner::plan_in(tx, library, &steps).await?;
    let change = jobs::create_in(
        tx,
        NewJob {
            kind: JobKind::HoldingVerify,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        change.job_id,
        release_id,
        holding_id,
    )
    .execute(&mut *tx)
    .await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        "planned verifying a Holding"
    );
    Ok(change)
}

/// What the verify job `job_id` found, once it has ended: its counts, and
/// their line in its log. Those of operations reported late (`again`) only
/// add to its counts.
pub(super) async fn summarise(
    tx: &mut sqlx::PgConnection,
    job_id: i64,
    again: bool,
) -> Result<(), ApiError> {
    let found = sqlx::query!(
        r#"SELECT count(*) AS "checked!",
                  count(*) FILTER (WHERE verification = 'intact') AS "intact!",
                  count(*) FILTER (WHERE verification = 'changed') AS "changed!",
                  count(*) FILTER (WHERE verification = 'audio_changed') AS "audio_changed!",
                  count(*) FILTER (WHERE verification = 'missing') AS "missing!"
           FROM library_files WHERE verified_by = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    // Files of it repaired since then no longer count as found by it.
    sqlx::query!(
        "UPDATE holding_jobs SET verified_files = greatest(verified_files, $2),
                                 intact_files = greatest(intact_files, $3)
         WHERE job_id = $1",
        job_id,
        found.checked as i32,
        found.intact as i32,
    )
    .execute(&mut *tx)
    .await?;
    if found.checked == 0 || again {
        return Ok(());
    }
    let unread = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM job_results
           WHERE job_id = $1 AND outcome->>'status' <> 'done'"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let and_unread = if unread == 0 {
        String::new()
    } else {
        format!("; {unread} couldn't be checked")
    };
    let level = if found.intact == found.checked && unread == 0 {
        jobs::LogLevel::Info
    } else {
        jobs::LogLevel::Warning
    };
    jobs::log(
        tx,
        job_id,
        level,
        &format!(
            "verified {} files: {} intact, {} changed outside Discurator, {} with other audio, \
             {} missing{and_unread}",
            found.checked, found.intact, found.changed, found.audio_changed, found.missing
        ),
    )
    .await
}

/// What a job planned for a Holding needs: the Holding and its library.
pub(super) struct HoldingRef {
    pub release_id: i64,
}

pub(super) async fn holding_and_library(
    state: &AppState,
    holding_id: i64,
) -> Result<(HoldingRef, media_libraries::MediaLibrary), ApiError> {
    let holding = sqlx::query!(
        "SELECT release_id, media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let library = media_libraries::get(&state.db, holding.media_library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok((
        HoldingRef {
            release_id: holding.release_id,
        },
        library,
    ))
}

/// A 409 while a job that changes the Holding `holding_id`'s files hasn't
/// ended. In a transaction holding the library's lock.
pub(super) async fn refuse_while_pending(
    tx: &mut sqlx::PgConnection,
    holding_id: i64,
) -> Result<(), ApiError> {
    if let Some(job_id) = sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = $1 AND j.state IN ('planned', 'queued', 'running')
         ORDER BY hj.job_id LIMIT 1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "Job {job_id} on the Holding's files hasn't ended yet: try again once it has"
        )));
    }
    Ok(())
}

/// Tell browsers about the job just queued for a Holding of the Release
/// `release_id`, and nudge its Agent.
pub(crate) fn queued(state: &AppState, change: jobs::Change, release_id: i64) {
    state.events.publish(change.event());
    if let Some(media_library_id) = change.media_library_id {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id,
            media_library_id,
        });
    }
    nudge(state, change.agent_id);
}
