//! Rewriting a Holding's tags when what they are made from changes: its
//! Release (titles, Variants, Media and Tracks, Artist credits), an Artist
//! it credits, or its library's tag Variant preferences.
//!
//! [`retag`] plans one `holding_retag` job, queued at once: a `tag_track`
//! of each track file of the Holding whose tags would change, with the tags
//! the Release gives it now (`jobs::tags`), against the hashes its row has.
//! A file is left out when the digest of those tags is the one its row
//! records (`tags_sha256`, set when a write of them is done), and no job is
//! planned when every file is (#254): saving a Release's notes, or a pull
//! that changes nothing, rewrites nothing. A file without a digest (tagged
//! before it was kept, or found changed by a check) is written. The Agent
//! checks that rewriting leaves each file's audio as it was, and the files'
//! rows get their new hashes and digests as the job ends (`files::apply`).
//! Other comments (ReplayGain, someone's own) are kept. Files kept as they
//! are (formats the Agent doesn't tag, #500) are left out.
//!
//! A Holding with a job on its files still to end isn't planned for then:
//! its files may not be where the rows say by the time it would run. It is
//! marked `tags_stale` instead, and planned once its last job has ended
//! ([`super::after_job`]), so edits made while its Agent is offline, or
//! while a Rip is being finished into it, catch up then. A job queued for an
//! offline Agent waits for it; one planned before a later edit is followed
//! by another with that edit, once it has run.
//!
//! The front cover is the cover jobs' ([`super::covers`]), re-embedded
//! when the Release's front image changes.

use discurator_protocol::Operation;

use super::{lock_library, pending_job, verify::queued};
use crate::{
    AppState,
    error::ApiError,
    following,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanStep},
        tags,
    },
    media_libraries,
};

/// Plan rewriting the tags of the Holding `holding_id`'s track files, or
/// mark it to be planned once its pending job has ended. The job's id, if
/// one was planned: none for a Holding without track files, or one gone.
pub async fn retag(state: &AppState, holding_id: i64) -> Result<Option<i64>, ApiError> {
    let Some(holding) = sqlx::query!(
        "SELECT release_id, media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(None);
    };
    let Some(library) = media_libraries::get(&state.db, holding.media_library_id).await? else {
        return Ok(None);
    };
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    if let Some(pending) = pending_job(&mut tx, holding_id).await? {
        sqlx::query!(
            "UPDATE holdings SET tags_stale = true WHERE id = $1",
            holding_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        tracing::info!(
            holding = holding_id,
            job = pending,
            "the Holding's tags are rewritten once its pending job has ended"
        );
        return Ok(None);
    }
    sqlx::query!(
        "UPDATE holdings SET tags_stale = false WHERE id = $1",
        holding_id
    )
    .execute(&mut *tx)
    .await?;
    let (operations, _) = writes(&mut tx, &library, holding_id).await?;
    if operations.is_empty() {
        tx.commit().await?;
        tracing::debug!(
            holding = holding_id,
            "the Holding's tags are what the Release gives them already"
        );
        return Ok(None);
    }
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::HoldingRetag,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by: None,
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
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        "planned rewriting a Holding's tags"
    );
    queued(state, change, holding.release_id);
    Ok(Some(change.job_id))
}

/// Fix the Holding `holding_id`'s tags, as `POST /api/holdings/{id}/fix-tags`
/// does: 409 while a job on its files hasn't ended. The job, or `None` when
/// nothing differs.
pub async fn fix(state: &AppState, holding_id: i64) -> Result<Option<i64>, ApiError> {
    let mut tx = state.db.begin().await?;
    if pending_job(&mut tx, holding_id).await?.is_some() {
        return Err(ApiError::Conflict(
            "a Job on the Holding's files hasn't ended yet: fix its tags once it has".to_owned(),
        ));
    }
    following::refuse_change_of_holding(&mut tx, holding_id).await?;
    tx.rollback().await?;
    retag(state, holding_id).await
}

/// What fixing the Holding `holding_id`'s tags would write, in `tx`: the
/// paths of its track files whose tags differ, and those kept as they are
/// (formats the Agent can't tag), which it skips.
pub async fn preview(
    tx: &mut sqlx::PgConnection,
    library: &media_libraries::MediaLibrary,
    holding_id: i64,
) -> Result<(Vec<String>, Vec<String>), ApiError> {
    let (_, written) = writes(tx, library, holding_id).await?;
    let kept = sqlx::query_scalar!(
        "SELECT path FROM library_files
         WHERE holding_id = $1 AND kind = 'track' AND audio_format IS NULL ORDER BY path",
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    Ok((written, kept))
}

/// The `write_tags` that bring the Holding `holding_id`'s track files to
/// what the library's rules give them, leaving out those that have it
/// already, and their paths.
async fn writes(
    tx: &mut sqlx::PgConnection,
    library: &media_libraries::MediaLibrary,
    holding_id: i64,
) -> Result<(Vec<Operation>, Vec<String>), ApiError> {
    let files = sqlx::query!(
        r#"SELECT path, sha256, tags_sha256, track_id AS "track_id!" FROM library_files
           WHERE holding_id = $1 AND kind = 'track' AND track_id IS NOT NULL
             AND audio_format IS NOT NULL
           ORDER BY path"#,
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut steps = Vec::with_capacity(files.len());
    for file in &files {
        steps.push(PlanStep::TagTrack {
            path: file.path.clone(),
            sha256: Some(super::sha(&file.sha256)?),
            track_id: file.track_id,
        });
    }
    // Each step is one `write_tags` of a file already there, so they stand
    // on their own: those that would write what the file has are left out.
    let planned = planner::plan_in(tx, library, &steps).await?;
    let mut operations = Vec::with_capacity(planned.len());
    let mut paths = Vec::new();
    for (operation, file) in planned.into_iter().zip(&files) {
        let Operation::WriteTags { set, remove, .. } = &operation else {
            return Err(ApiError::Internal(anyhow::anyhow!(
                "a tag_track planned as {operation:?}"
            )));
        };
        let unchanged = matches!(
            (tags::written(set, remove), &file.tags_sha256),
            (tags::Written::All(digest), Some(known)) if digest.to_string() == *known
        );
        if !unchanged {
            operations.push(operation);
            paths.push(file.path.clone());
        }
    }
    Ok((operations, paths))
}

/// Which Holdings to retag, in the background ([`retag`] each): the ones
/// whose tags something just changed.
#[derive(Debug, Clone, Copy)]
pub enum Changed {
    /// The Release: titles, Variants, Media, Tracks, Artist credits.
    Release(i64),
    /// An Artist, credited on Releases or their Tracks.
    Artist(i64),
    /// A Media library's tag Variant preferences.
    Library(i64),
}

/// Retag every Holding `changed` names, in the background, logging what
/// fails.
pub fn changed(state: &AppState, changed: Changed) {
    let state = state.clone();
    tokio::spawn(async move {
        let holdings = match holdings_of(&state, changed).await {
            Ok(holdings) => holdings,
            Err(error) => {
                tracing::error!(
                    ?changed,
                    error = &error as &dyn std::error::Error,
                    "couldn't find the Holdings whose tags to rewrite"
                );
                return;
            }
        };
        for holding in holdings {
            if let Err(error) = retag(&state, holding).await {
                tracing::error!(
                    holding,
                    error = &error as &dyn std::error::Error,
                    "couldn't plan rewriting a Holding's tags"
                );
            }
        }
    });
}

/// Those in ordinary libraries: a following library's files change with its
/// source's.
async fn holdings_of(state: &AppState, changed: Changed) -> sqlx::Result<Vec<i64>> {
    match changed {
        Changed::Release(release_id) => {
            sqlx::query_scalar!(
                "SELECT id AS \"id!\" FROM ordinary_holdings WHERE release_id = $1 ORDER BY id",
                release_id
            )
            .fetch_all(&state.db)
            .await
        }
        Changed::Library(library_id) => {
            sqlx::query_scalar!(
                "SELECT id AS \"id!\" FROM ordinary_holdings WHERE media_library_id = $1
                 ORDER BY id",
                library_id
            )
            .fetch_all(&state.db)
            .await
        }
        Changed::Artist(artist_id) => {
            sqlx::query_scalar!(
                r#"SELECT h.id AS "id!" FROM ordinary_holdings h
                   WHERE h.release_id IN (
                       SELECT r.id FROM releases r
                       JOIN artist_credit_entries n ON n.credit_id = r.artist_credit_id
                       WHERE n.artist_id = $1
                       UNION
                       SELECT m.release_id FROM media m
                       JOIN tracks t ON t.medium_id = m.id
                       JOIN artist_credit_entries n ON n.credit_id = t.artist_credit_id
                       WHERE n.artist_id = $1)
                   ORDER BY h.id"#,
                artist_id
            )
            .fetch_all(&state.db)
            .await
        }
    }
}
