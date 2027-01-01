//! A Media library's trash, and emptying it.
//!
//! Nothing Discurator replaces or removes is deleted straight away: `trash`
//! moves it into the library's trash, `<root>/.discurator-trash/`, under a
//! folder named by when the job was planned
//! (`.discurator-trash/2026-11-11T10-20-30Z/<path>`). Jobs planned in the
//! same second, as a Bulk job's are, share one. The server records every
//! file a job moved there (`trashed_files`, kept by `holdings::files::apply`
//! as jobs end), so it knows each trash folder's size and age without asking
//! the Agent.
//!
//! **A folder is as old as the last file that went there**, not as its name
//! (#1288): a job can wait for its Agent, and a dry run to be executed, for
//! longer than the trash is kept.
//!
//! **Emptying** ([`empty`]) plans an `empty_trash` job of `remove`
//! operations, one per trash folder: every folder, or those older than a
//! number of days. `remove` is the one operation that deletes, and it works
//! only inside the trash: the planner refuses it anywhere else, so does
//! `jobs::create` for any job however it was made, and so does the Agent,
//! which also refuses to reach anything through a symbolic link or on
//! another filesystem. A folder is removed whole, with anything in it the
//! server didn't record (put there by hand, or by a job whose outcome never
//! reached the server). The job is planned, the dry run, unless asked to
//! run at once: executing it (`POST /api/jobs/{id}/execute`) runs exactly
//! what it lists.
//!
//! **By age.** A library with `trash_retention_days` has its older trash
//! folders emptied by itself: [`start_sweeping`] looks every hour, and
//! queues the job for each such library that has any.
//!
//! **What went there since** (#1288): an emptying can wait for its Agent too,
//! behind older jobs that put files in a folder it removes whole. So it isn't
//! handed out, nor retried, once one of its folders has a file that went
//! there after it was planned ([`refilled`]): the server stops it, and the
//! next look leaves that folder alone.
//!
//! **What a restore needs stays** (#1178): a trash folder with files that are
//! being put back in the library a Mirror follows, or that a failed restore
//! may be retried for, isn't emptied, by hand or by age (`held_trash`).
//!
//! The trash is the library's, and what the server knows of it goes with
//! the library when it is deleted. A trash folder of a job still running
//! isn't known until that job ends, so it isn't removed before.

use std::{collections::HashSet, time::Duration};

use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{
    AppState,
    error::ApiError,
    holdings::{lock_library, nudge},
    jobs::{
        self, JobKind, JobState, NewJob,
        planner::{self, PlanStep, TRASH_FOLDER},
    },
    media_libraries,
};

/// The most days `trash_retention_days` can be: ten years.
pub const RETENTION_DAYS_MAX: u32 = 3650;

/// How often the libraries with `trash_retention_days` are looked at.
const SWEEP_EVERY: Duration = Duration::from_secs(60 * 60);

/// How a trash folder is named: when the job that made it was planned.
const FOLDER_FORMAT: &str = "%Y-%m-%dT%H-%M-%SZ";

/// What a library's trash holds, as far as the server knows.
#[derive(Debug, Serialize, ToSchema)]
pub struct Trash {
    /// In bytes.
    #[schema(example = 52428800)]
    pub size: i64,
    /// How many files.
    pub files: i64,
    /// Its folders, oldest first.
    pub folders: Vec<TrashFolder>,
    /// Jobs emptying it that haven't ended, oldest first.
    pub pending_job_ids: Vec<i64>,
}

/// One folder of a library's trash: what one job moved there, or several
/// planned in the same second.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TrashFolder {
    /// Relative to the library's root.
    #[schema(example = ".discurator-trash/2026-11-11T10-20-30Z")]
    pub path: String,
    /// When the last of its files went to the trash. The folder is named by
    /// when the job that moved them was planned, which can be long before.
    pub trashed_at: DateTime<Utc>,
    /// In bytes.
    pub size: i64,
    /// How many files.
    pub files: i64,
}

/// Which of a library's trash folders to remove.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"older_than_days": 30}))]
pub struct EmptyTrash {
    /// Only folders whose files all went to the trash more than this many
    /// days ago. Left out or `null`, every folder.
    #[serde(default)]
    pub older_than_days: Option<u32>,
    /// `true` to queue the job at once. Default `false`: the job is
    /// planned, a dry run, to look at and execute
    /// (`POST /api/jobs/{id}/execute`) or cancel.
    #[serde(default)]
    pub execute: bool,
}

/// The job emptying a library's trash, and what it removes.
#[derive(Debug, Serialize, ToSchema)]
pub struct Emptying {
    pub job_id: i64,
    /// `planned` (a dry run) or `queued`.
    pub state: JobState,
    /// The folders it removes, oldest first.
    pub folders: Vec<TrashFolder>,
    /// What they hold, in bytes.
    pub size: i64,
    /// How many files.
    pub files: i64,
}

/// The library `library_id`'s trash. `NotFound` without the library.
pub async fn get(db: &PgPool, library_id: i64) -> Result<Trash, ApiError> {
    let mut conn = db.acquire().await?;
    sqlx::query_scalar!("SELECT id FROM media_libraries WHERE id = $1", library_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(ApiError::NotFound)?;
    let folders = folders(&mut conn, library_id).await?;
    let pending_job_ids = pending(&mut conn, library_id).await?;
    Ok(Trash {
        size: folders.iter().map(|folder| folder.size).sum(),
        files: folders.iter().map(|folder| folder.files).sum(),
        folders,
        pending_job_ids,
    })
}

/// The library's trash folders the server knows, oldest first.
pub(crate) async fn folders(
    db: &mut sqlx::PgConnection,
    library_id: i64,
) -> sqlx::Result<Vec<TrashFolder>> {
    let rows = sqlx::query!(
        r#"SELECT t.folder, sum(t.size)::bigint AS "size!", count(*) AS "files!",
                  max(t.trashed_at) AS "last!"
           FROM trashed_files t
           WHERE t.media_library_id = $1
           GROUP BY t.folder"#,
        library_id
    )
    .fetch_all(db)
    .await?;
    let mut folders: Vec<TrashFolder> = rows
        .into_iter()
        .map(|row| TrashFolder {
            // Never before its name says, should the clocks have differed.
            trashed_at: planned_at(&row.folder).map_or(row.last, |at| at.max(row.last)),
            path: row.folder,
            size: row.size,
            files: row.files,
        })
        .collect();
    folders.sort_by(|a, b| (a.trashed_at, &a.path).cmp(&(b.trashed_at, &b.path)));
    Ok(folders)
}

/// When the job that made the trash folder `path` was planned, from its
/// name.
fn planned_at(path: &str) -> Option<DateTime<Utc>> {
    let name = path.strip_prefix(TRASH_FOLDER)?.strip_prefix('/')?;
    NaiveDateTime::parse_from_str(name, FOLDER_FORMAT)
        .ok()
        .map(|at| at.and_utc())
}

/// The library's `empty_trash` jobs that haven't ended, oldest first.
async fn pending(db: &mut sqlx::PgConnection, library_id: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM jobs
         WHERE media_library_id = $1 AND kind = 'empty_trash'
           AND state IN ('planned', 'queued', 'running')
         ORDER BY id",
        library_id
    )
    .fetch_all(db)
    .await
}

/// Why the job `job_id`, which empties trash folders, mustn't run any more:
/// a file went into one of them after it was planned, and would be deleted
/// with the rest.
pub(crate) async fn refilled(
    db: &mut sqlx::PgConnection,
    job_id: i64,
) -> sqlx::Result<Option<String>> {
    let folder = sqlx::query_scalar!(
        "SELECT t.folder
         FROM jobs j CROSS JOIN LATERAL jsonb_array_elements(j.operations) o
         JOIN trashed_files t ON t.media_library_id = j.media_library_id
              AND rtrim(j.root_path, '/') || '/' || t.folder = o ->> 'path'
         WHERE j.id = $1 AND t.trashed_at > j.created_at
         ORDER BY t.folder LIMIT 1",
        job_id
    )
    .fetch_optional(db)
    .await?;
    Ok(folder.map(|folder| {
        format!(
            "files went into {folder} after it was planned, so it would delete more than it \
             lists: empty the trash again"
        )
    }))
}

/// The library's trash folders with files a restore needs.
async fn held(db: &mut sqlx::PgConnection, library_id: i64) -> sqlx::Result<HashSet<String>> {
    let folders = sqlx::query_scalar!(
        "SELECT DISTINCT t.folder FROM held_trash h JOIN trashed_files t ON t.id = h.trashed_file_id
         WHERE t.media_library_id = $1",
        library_id
    )
    .fetch_all(db)
    .await?;
    Ok(folders.into_iter().collect())
}

/// Plan the job that removes the library `library_id`'s trash folders that
/// `input` names, but those with files a restore needs, queued if it says
/// so. `NotFound` without the library; `Conflict` when another job emptying it hasn't ended, or no folder is
/// that old (or the trash is empty, as far as the server knows);
/// `Unprocessable` when the library's Agent doesn't allow its root.
pub async fn empty(
    state: &AppState,
    library_id: i64,
    input: &EmptyTrash,
    created_by: Option<i64>,
) -> Result<Emptying, ApiError> {
    if input
        .older_than_days
        .is_some_and(|days| days > RETENTION_DAYS_MAX)
    {
        return Err(ApiError::BadRequest(format!(
            "the age to empty the trash by is at most {RETENTION_DAYS_MAX} days"
        )));
    }
    let mut tx = state.db.begin().await?;
    // Jobs ending record what they trashed under this lock.
    lock_library(&mut tx, library_id).await?;
    let library = media_libraries::get_locked(&mut tx, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if let Some(job_id) = pending(&mut tx, library_id).await?.first() {
        return Err(ApiError::Conflict(format!(
            "Job {job_id} emptying the Media library's trash hasn't ended yet: execute or stop it \
             first"
        )));
    }
    let cut_off = input
        .older_than_days
        .map(|days| Utc::now() - chrono::Duration::days(i64::from(days)));
    let held = held(&mut tx, library_id).await?;
    let (held, folders): (Vec<TrashFolder>, Vec<TrashFolder>) = folders(&mut tx, library_id)
        .await?
        .into_iter()
        .filter(|folder| cut_off.is_none_or(|cut_off| folder.trashed_at < cut_off))
        .partition(|folder| held.contains(&folder.path));
    if folders.is_empty() && !held.is_empty() {
        return Err(ApiError::Conflict(
            "what would be emptied of the Media library's trash is being restored, or its restore \
             failed: retry or stop that first"
                .to_owned(),
        ));
    }
    if folders.is_empty() {
        return Err(ApiError::Conflict(match input.older_than_days {
            Some(days) => format!("nothing in the Media library's trash is older than {days} days"),
            None => "the Media library's trash is empty, as far as the server knows".to_owned(),
        }));
    }
    let steps: Vec<PlanStep> = folders
        .iter()
        .map(|folder| PlanStep::Remove {
            path: folder.path.clone(),
        })
        .collect();
    let operations = planner::plan_in(&mut tx, &library, &steps).await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::EmptyTrash,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by,
        },
        input.execute,
    )
    .await?;
    tx.commit().await?;
    let size = folders.iter().map(|folder| folder.size).sum();
    let files = folders.iter().map(|folder| folder.files).sum();
    tracing::info!(
        library = library_id,
        job = change.job_id,
        folders = folders.len(),
        bytes = size,
        queued = input.execute,
        "planned emptying a library's trash"
    );
    state.events.publish(change.event());
    if input.execute {
        nudge(state, change.agent_id);
    }
    Ok(Emptying {
        job_id: change.job_id,
        state: change.state,
        folders,
        size,
        files,
    })
}

/// Queue the jobs that empty the trash folders older than their library's
/// `trash_retention_days`, for every library that has such folders: the
/// jobs' ids. A library that has none, has a job emptying it already, or
/// can't be written to now is passed over.
pub async fn sweep(state: &AppState) -> Result<Vec<i64>, ApiError> {
    let libraries = sqlx::query!(
        r#"SELECT id, trash_retention_days AS "days!" FROM media_libraries
           WHERE trash_retention_days IS NOT NULL ORDER BY id"#
    )
    .fetch_all(&state.db)
    .await?;
    let mut planned = Vec::new();
    for library in libraries {
        let input = EmptyTrash {
            older_than_days: Some(library.days as u32),
            execute: true,
        };
        match empty(state, library.id, &input, None).await {
            Ok(emptying) => planned.push(emptying.job_id),
            Err(ApiError::Conflict(why) | ApiError::Unprocessable(why)) => {
                tracing::debug!(library = library.id, why, "the trash isn't emptied now");
            }
            Err(ApiError::NotFound) => {}
            Err(error) => tracing::error!(
                library = library.id,
                error = &error as &dyn std::error::Error,
                "couldn't plan emptying a library's trash"
            ),
        }
    }
    Ok(planned)
}

/// Empty the libraries' old trash folders now and every hour, in the
/// background, for as long as the server runs.
pub fn start_sweeping(state: AppState) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(SWEEP_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            if let Err(error) = sweep(&state).await {
                tracing::error!(
                    error = &error as &dyn std::error::Error,
                    "couldn't look for old trash to empty"
                );
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_dated_by_its_name() {
        assert_eq!(
            planned_at(".discurator-trash/2026-11-11T10-20-30Z"),
            Some("2026-11-11T10:20:30Z".parse().unwrap())
        );
        assert_eq!(planned_at(".discurator-trash/by hand"), None);
        assert_eq!(planned_at("elsewhere/2026-11-11T10-20-30Z"), None);
    }
}
