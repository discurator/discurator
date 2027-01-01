//! What fetches that didn't finish left on an Agent's disk (#1284).
//!
//! A file on its way to a library goes to `.dsc-transfer-<id>.part` beside
//! its destination first, and a fetch cut off part way leaves that there for
//! the next to carry on from. `transfer_parts` has a row for each file that
//! may have left one, from when a job is given it until it is in place.
//!
//! - **It is kept** while its Transfer goes on: one that waits for an Agent,
//!   for a Mirror's hours or for room, and one that failed, which can be
//!   retried.
//! - **It is removed** once nothing would carry on from it: its Transfer was
//!   stopped for good, or a Mirror's dropped the file or ended, since its next
//!   one starts with new ids. A `transfer_clear_parts` job does that
//!   ([`clear`]), and removes the folders that leaves empty.
//! - **Nothing else is.** The Agent removes the file with that Transfer
//!   file's own name and no other (`Operation::DiscardPart`), and keeps a
//!   folder with anything in it.
//! - **When.** Nothing is planned for an Agent that is offline, or too old to
//!   know the operation. It is asked again when an Agent connects.
//!
//! The rows refer to no Transfer file, whose own row can be gone.

use std::collections::BTreeSet;

use discurator_protocol::{FEATURE_DISCARD_PARTS, Operation, OperationOutcome};
use sqlx::{PgConnection, types::Json};

use super::CHUNK;
use crate::{
    AppState,
    error::ApiError,
    holdings::{lock_library, nudge},
    jobs::{self, JobKind, JobState, NewJob},
    media_libraries,
};

/// How often the Agent may fail to remove one before it is left alone.
const TRIES: i32 = 3;

/// The job `job_id` is to fetch the Transfer files `ids` into the library
/// `library_id`: each may leave a part.
pub(super) async fn expected(
    tx: &mut PgConnection,
    library_id: i64,
    ids: &[i64],
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO transfer_parts (transfer_file_id, media_library_id, to_path)
         SELECT f.id, $1, f.to_path FROM transfer_files f WHERE f.id = ANY($2)
         ON CONFLICT DO NOTHING",
        library_id,
        ids,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The Transfer file `file_id` is in place: what it was fetched to is gone.
pub(super) async fn placed(tx: &mut PgConnection, file_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM transfer_parts WHERE transfer_file_id = $1",
        file_id
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Remove what fetches left in the library `library_id` that nothing carries
/// on from any more, unless a job is at it already.
pub(super) async fn clear(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    // Most libraries never have any.
    let any = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM transfer_parts WHERE media_library_id = $1) AS "any!""#,
        library_id
    )
    .fetch_one(&state.db)
    .await?;
    if !any {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let Some(library) = media_libraries::get_locked(&mut tx, library_id).await? else {
        return Ok(());
    };
    if !library.root_allowed
        || !state.connections.is_online(library.agent_id)
        || !crate::agents::has_feature(&mut *tx, library.agent_id, FEATURE_DISCARD_PARTS).await?
    {
        return Ok(());
    }
    let parts = sqlx::query!(
        "SELECT p.transfer_file_id, p.to_path FROM transfer_parts p
         WHERE p.media_library_id = $1 AND p.failures < $2
           AND NOT EXISTS (
               SELECT 1 FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
               WHERE f.id = p.transfer_file_id AND f.state <> 'placed'
                 AND (t.state = 'copying' OR t.state = 'failed' AND t.kind <> 'follow'))
           AND NOT EXISTS (
               SELECT 1 FROM jobs j
               WHERE j.media_library_id = $1 AND j.kind = 'transfer_clear_parts'
                 AND j.state IN ('planned', 'queued', 'running'))
         ORDER BY p.failures, p.transfer_file_id LIMIT $3",
        library_id,
        TRIES,
        CHUNK as i64,
    )
    .fetch_all(&mut *tx)
    .await?;
    if parts.is_empty() {
        return Ok(());
    }
    let root = library.root_path.trim_end_matches('/');
    let mut operations: Vec<Operation> = parts
        .iter()
        .map(|part| Operation::DiscardPart {
            transfer_file: part.transfer_file_id,
            to: format!("{root}/{}", part.to_path),
        })
        .collect();
    let folders = folders(parts.iter().map(|part| part.to_path.as_str()));
    operations.extend(folders.into_iter().map(|folder| Operation::Rmdir {
        path: format!("{root}/{folder}"),
    }));
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::TransferClearParts,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by: None,
        },
        true,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        library = library_id,
        job = change.job_id,
        files = parts.len(),
        "removing what fetches that didn't finish left"
    );
    state.events.publish(change.event());
    nudge(state, change.agent_id);
    Ok(())
}

/// [`clear`], for a caller that goes on without it: it is logged when it can't
/// be planned, and tried again when the Agent next connects.
pub(super) async fn clear_or_log(state: &AppState, library_id: i64) {
    if let Err(error) = clear(state, library_id).await {
        tracing::error!(
            library = library_id,
            error = &error as &dyn std::error::Error,
            "couldn't plan removing what fetches left"
        );
    }
}

/// The folders the files at `paths` are in, and those above, each before the
/// one it is in. Not the server's own at the top (a Rip's staging folder),
/// which others may be about to use.
fn folders<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let mut folders = BTreeSet::new();
    for path in paths {
        let mut at = path;
        while let Some((folder, _)) = at.rsplit_once('/') {
            if folder.starts_with('.') && !folder.contains('/') || !folders.insert(folder) {
                break;
            }
            at = folder;
        }
    }
    // A folder sorts before what is in it.
    folders.into_iter().rev().collect()
}

/// The `transfer_clear_parts` job `job_id` has ended, or told late from its
/// operation `from` on, in `tx`: what it removed is forgotten.
pub(crate) async fn job_ended(
    tx: &mut PgConnection,
    job_id: i64,
    from: u32,
) -> Result<(), ApiError> {
    let operations = sqlx::query_scalar!(
        r#"SELECT operations AS "operations: Json<Vec<Operation>>" FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let results = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1 AND operation >= $2 ORDER BY operation"#,
        job_id,
        from as i32
    )
    .fetch_all(&mut *tx)
    .await?;
    for result in results {
        let Some(Operation::DiscardPart { transfer_file, .. }) =
            operations.0.get(result.operation as usize)
        else {
            continue;
        };
        if result.outcome.0.is_done() {
            placed(tx, *transfer_file).await?;
        } else {
            sqlx::query!(
                "UPDATE transfer_parts SET failures = failures + 1 WHERE transfer_file_id = $1",
                transfer_file
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    Ok(())
}

/// After a `transfer_clear_parts` job ended: go on, if there were more than one job
/// takes. One that didn't succeed is left for the next time.
pub(super) fn after_job(state: &AppState, change: jobs::Change) {
    let (JobKind::TransferClearParts, JobState::Succeeded, Some(library_id)) =
        (change.kind, change.state, change.media_library_id)
    else {
        return;
    };
    let state = state.clone();
    tokio::spawn(async move { clear_or_log(&state, library_id).await });
}

/// The Agent `agent_id` is connected, and has said which roots it allows: what
/// fetches left in its libraries goes. In the background.
pub(crate) fn agent_connected(state: &AppState, agent_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        let libraries = sqlx::query_scalar!(
            "SELECT DISTINCT p.media_library_id FROM transfer_parts p
             JOIN media_libraries l ON l.id = p.media_library_id WHERE l.agent_id = $1",
            agent_id
        )
        .fetch_all(&state.db)
        .await;
        match libraries {
            Ok(libraries) => {
                for library_id in libraries {
                    clear_or_log(&state, library_id).await;
                }
            }
            Err(error) => {
                tracing::error!(agent = agent_id, %error, "couldn't look for what fetches left")
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folders_go_from_the_deepest_up() {
        let paths = ["A/One/1.flac", "A/One/Scans/a.png", "B/2.flac", "3.flac"];
        assert_eq!(
            folders(paths.into_iter()),
            ["B", "A/One/Scans", "A/One", "A"]
        );
        assert_eq!(
            folders([".discurator-staging/7/1.flac"].into_iter()),
            [".discurator-staging/7"]
        );
    }
}
