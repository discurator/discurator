//! Removing a Holding: a `remove_holding` job that moves each of its files
//! to the library's trash (`trash`, each expecting the hash the server
//! knows), and removes each folder as that leaves it empty (`rmdir`, which
//! keeps a folder that isn't), deepest first: those its files were in, its own
//! folder, and the folders above that up to the root, such as the album
//! artist's. A file the server doesn't know (put there by hand) keeps its
//! folder.
//!
//! The Holding stays while the job is pending, and is forgotten when the
//! job leaves it with no files ([`super::job_ended`]); a job that fails part
//! way leaves the files it didn't trash, and removing again carries on.
//! While it is pending, finishing doesn't pick the Holding for a `new`
//! Rip and can't replace its files, and its cover isn't refreshed.

use std::collections::BTreeSet;

use super::{finish::parent, lock_library, nudge, sha};
use crate::{
    AppState,
    bulk::left_behind,
    error::ApiError,
    events::LiveEvent,
    following,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanStep},
    },
    media_libraries,
};

/// Plan and queue the job that removes the Holding `holding_id`: its job's
/// id. `NotFound` without the Holding; `Conflict` while a job for it is
/// pending; `Unprocessable` when its library's Agent doesn't allow the
/// library's root.
pub async fn remove(
    state: &AppState,
    holding_id: i64,
    created_by: Option<i64>,
) -> Result<i64, ApiError> {
    remove_for(state, holding_id, created_by, None).await
}

/// [`remove`], as a job of the Transfer `transfer_id` when it is what was
/// cancelled. Said in the job's own transaction: a row that refers to the
/// job locks it, and an Agent that asks for one then is told there is none.
pub(crate) async fn remove_for(
    state: &AppState,
    holding_id: i64,
    created_by: Option<i64>,
    transfer_id: Option<i64>,
) -> Result<i64, ApiError> {
    let mut tx = state.db.begin().await?;
    // A Holding stays in its library, so this needs no lock.
    let library_id = sqlx::query_scalar!(
        "SELECT media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    following::refuse_change_of(&mut tx, library_id).await?;
    lock_library(&mut tx, library_id).await?;
    // Forgotten meanwhile, by a job that ended before the lock was ours.
    let holding = sqlx::query!(
        "SELECT release_id, folder FROM holdings WHERE id = $1 FOR NO KEY UPDATE",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if let Some(job_id) = super::pending_job(&mut tx, holding_id).await? {
        return Err(ApiError::Conflict(format!(
            "Job {job_id} for Holding {holding_id} hasn't ended yet: remove the Holding once it has"
        )));
    }
    let files = sqlx::query!(
        "SELECT path, sha256 FROM library_files WHERE holding_id = $1
         ORDER BY path FOR NO KEY UPDATE",
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let library = media_libraries::get_locked(&mut tx, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if !library.root_allowed {
        return Err(ApiError::Unprocessable(format!(
            "the Agent doesn't allow Media libraries in {} now, so nothing can be removed there",
            library.root_path
        )));
    }

    let mut steps = Vec::with_capacity(files.len() + 4);
    for file in &files {
        steps.push(PlanStep::Trash {
            path: file.path.clone(),
            sha256: Some(sha(&file.sha256)?),
        });
    }
    let mut folders = BTreeSet::new();
    for path in files
        .iter()
        .map(|file| parent(&file.path))
        .chain([holding.folder.as_str()])
    {
        let mut folder = path;
        while !folder.is_empty() && folders.insert(folder) {
            folder = parent(folder);
        }
    }
    let steps = left_behind::clearing(steps, folders);

    let operations = planner::plan_in(&mut tx, &library, &steps).await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::RemoveHolding,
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
        holding.release_id,
        holding_id,
    )
    .execute(&mut *tx)
    .await?;
    if let Some(transfer_id) = transfer_id {
        sqlx::query!(
            "INSERT INTO transfer_jobs (job_id, transfer_id) VALUES ($1, $2)",
            change.job_id,
            transfer_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        files = files.len(),
        "planned removing a Holding"
    );
    state.events.publish(change.event());
    state.events.publish(LiveEvent::HoldingsChanged {
        release_id: holding.release_id,
        media_library_id: library.id,
    });
    nudge(state, change.agent_id);
    Ok(change.job_id)
}
