//! Putting files back in a source library from its Mirror (#1178, ADR 0021):
//! a Transfer of the kind [`TransferKind::Restore`], which
//! `following::restore` starts for one item of a bulk job.
//!
//! - **Its files are checked at every step**: read in the Mirror as the hash
//!   the server knows, checked beside their place in the source, and put there
//!   only where nothing is, or where the very file is that a verify or a Scan
//!   found, which goes to the source's trash (`replaces`, as a Mirror's own
//!   jobs do). Anything else there is refused by the Agent, and the Transfer
//!   fails.
//! - **Before each job** the rows of the files it replaces have to be as they
//!   were when it was planned ([`changed`]): a rename, a retag or another
//!   repair meanwhile ends it.
//! - **Cancelling** removes the Holding it made, never one it repaired.

use discurator_protocol::{Expect, FileHashes, Operation, Replaced, jobs::TRASH_FOLDER};
use sqlx::PgConnection;

use super::{TransferKind, sha};
use crate::{
    error::ApiError,
    following::{restore::Plan, work},
    holdings::{self, LibraryFileKind},
    media_libraries::MediaLibrary,
};

/// Start putting back what `plan` says from the Mirror `library` into
/// `source`, in `tx`, which holds both libraries' locks: into the Holding
/// that is there, or one made for it. The Transfer's id and the Holding's;
/// [`super::advance`] it once `tx` is committed.
pub(crate) async fn start(
    tx: &mut PgConnection,
    library: &MediaLibrary,
    source: &MediaLibrary,
    plan: &Plan,
    created_by: Option<i64>,
    bulk_job_id: i64,
) -> Result<(i64, i64), ApiError> {
    let holding_id = match plan.into {
        Some(holding_id) => holding_id,
        None => {
            sqlx::query_scalar!(
                "INSERT INTO holdings (release_id, media_library_id, number, folder)
                 VALUES ($1, $2, $3, $4) RETURNING id",
                plan.release_id,
                source.id,
                plan.number,
                plan.new_folder,
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    let id = sqlx::query_scalar!(
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, holding_id, target_holding_id, repairs,
                                created_by, bulk_job_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
        TransferKind::Restore as TransferKind,
        library.agent_id != source.agent_id,
        library.agent_id,
        library.id,
        source.id,
        plan.own,
        holding_id,
        plan.into.is_some(),
        created_by,
        bulk_job_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    let root = library.root_path.trim_end_matches('/');
    for (position, file) in plan.files.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO transfer_files
                 (transfer_id, position, from_path, to_path, kind, track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256, replaces_sha256,
                  keeps_replaced, trashed_file_id)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
            id,
            position as i32,
            format!("{root}/{}", file.from),
            file.to,
            file.kind as LibraryFileKind,
            file.track_id,
            file.rip_id,
            file.size,
            file.sha256,
            file.audio_sha256,
            file.audio_format,
            file.embedded_cover,
            file.tags_sha256,
            file.replaces,
            file.replaces.is_some(),
            file.trashed_file_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    tracing::info!(
        transfer = id,
        library = library.id,
        source = source.id,
        holding = holding_id,
        files = plan.files.len(),
        repairs = plan.into.is_some(),
        "started restoring files from a Mirror"
    );
    Ok((id, holding_id))
}

/// Why the Transfer `id` mustn't go on: its Holding in the library
/// `library_id` is gone or moving, or a file it is still to put there has
/// another row by now than when it was planned. In `tx`, which has the
/// library's lock, as whatever plans a job there does.
pub(super) async fn changed(
    tx: &mut PgConnection,
    id: i64,
    library_id: i64,
) -> sqlx::Result<Option<String>> {
    let transfer = sqlx::query!(
        "SELECT t.repairs, t.target_holding_id,
                (SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                 WHERE hj.holding_id = t.target_holding_id
                   AND j.kind IN ('holding_rename', 'remove_holding', 'finish_rip')
                   AND j.state IN ('planned', 'queued', 'running')
                 ORDER BY hj.job_id LIMIT 1) AS job_id
         FROM transfers t WHERE t.id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let Some(holding_id) = transfer.target_holding_id else {
        return Ok(Some("its Holding is gone".to_owned()));
    };
    if let Some(job_id) = transfer.job_id {
        return Ok(Some(format!(
            "Job {job_id} is on the Holding's files: retry once that has ended"
        )));
    }
    let path = if transfer.repairs {
        sqlx::query_scalar!(
            "SELECT f.to_path FROM transfer_files f
             LEFT JOIN library_files l ON l.media_library_id = $2 AND l.path = f.to_path
                                      AND l.holding_id = $3
             WHERE f.transfer_id = $1 AND f.state <> 'placed'
               AND NOT (l.sha256 = f.sha256
                        AND CASE WHEN f.replaces_sha256 IS NULL THEN l.verification = 'missing'
                                 ELSE l.found_sha256 = f.replaces_sha256 END) IS TRUE
             ORDER BY f.position LIMIT 1",
            id,
            library_id,
            holding_id,
        )
        .fetch_optional(&mut *tx)
        .await?
    } else {
        // Nothing the server knows is where they go, and those that are
        // there haven't been moved.
        sqlx::query_scalar!(
            "SELECT f.to_path FROM transfer_files f
             LEFT JOIN library_files l ON l.media_library_id = $2 AND l.path = f.to_path
             WHERE f.transfer_id = $1 AND (f.state = 'placed') <> (l.id IS NOT NULL)
             ORDER BY f.position LIMIT 1",
            id,
            library_id,
        )
        .fetch_optional(&mut *tx)
        .await?
    };
    Ok(path.map(|path| {
        format!("{path} isn't as it was when the restore was planned: stop it, and plan it again")
    }))
}

/// Settle where in the library's trash the files are kept that those of the
/// Transfer `id` take the place of: once, since a job carried out again must
/// find them there.
pub(super) async fn keep(tx: &mut PgConnection, id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE transfer_files SET kept_path = $2 || '/' || to_path
         WHERE transfer_id = $1 AND keeps_replaced AND kept_path IS NULL",
        id,
        format!("{TRASH_FOLDER}/{}", work::batch()),
    )
    .execute(tx)
    .await
    .map(drop)
}

/// What a file may take the place of, under `root`: nothing, or the version
/// `sha256`, which is kept at `kept`.
pub(super) fn replaces(
    root: &str,
    sha256: Option<&str>,
    kept: Option<&str>,
) -> Result<Option<Replaced>, ApiError> {
    let Some(sha256) = sha256 else {
        return Ok(None);
    };
    Ok(Some(Replaced {
        expect: Expect::Sha256(sha(sha256)?),
        keep: kept.map(|path| format!("{root}/{path}")),
    }))
}

/// The job `job_id` that puts files into the Transfer `id`'s Holding is about
/// that Holding, so nothing else begins on it meanwhile.
pub(super) async fn about(tx: &mut PgConnection, id: i64, job_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id)
         SELECT $2, h.release_id, h.id
         FROM transfers t JOIN holdings h ON h.id = t.target_holding_id WHERE t.id = $1",
        id,
        job_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The job `job_id` put the Transfer file `file_id` in place, in the library
/// `library_id`: a row of `holding_id`, as the Mirror's was, and what was there
/// is in the library's trash.
pub(super) async fn placed(
    tx: &mut PgConnection,
    job_id: i64,
    file_id: i64,
    library_id: i64,
    holding_id: i64,
    operation: &Operation,
    file: Option<&FileHashes>,
) -> Result<(), ApiError> {
    let (Operation::PlaceCopy { replaces, .. } | Operation::Download { replaces, .. }) = operation
    else {
        return Ok(());
    };
    if replaces
        .as_ref()
        .is_some_and(|replaced| replaced.keep.is_some())
    {
        let kept = sqlx::query!(
            r#"SELECT f.kept_path AS "kept_path!", coalesce(l.found_size, l.size, 0) AS "size!"
               FROM transfer_files f
               LEFT JOIN library_files l ON l.media_library_id = $2 AND l.path = f.to_path
               WHERE f.id = $1 AND f.kept_path IS NOT NULL"#,
            file_id,
            library_id,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(kept) = kept {
            holdings::files::trashed(tx, library_id, &kept.kept_path, kept.size, job_id).await?;
        }
    }
    sqlx::query!(
        "INSERT INTO library_files
             (media_library_id, path, holding_id, kind, track_id, rip_id, size, sha256,
              audio_sha256, audio_format, embedded_cover, tags_sha256)
         SELECT $2, f.to_path, $3, f.kind, t.id, r.id, coalesce($4, f.size), f.sha256,
                f.audio_sha256, f.audio_format, f.embedded_cover, f.tags_sha256
         FROM transfer_files f
         -- Either may have been deleted since.
         LEFT JOIN tracks t ON t.id = f.track_id LEFT JOIN rips r ON r.id = f.rip_id
         WHERE f.id = $1
         ON CONFLICT (media_library_id, path) DO UPDATE SET
             size = EXCLUDED.size, sha256 = EXCLUDED.sha256, audio_sha256 = EXCLUDED.audio_sha256,
             audio_format = EXCLUDED.audio_format, embedded_cover = EXCLUDED.embedded_cover,
             tags_sha256 = EXCLUDED.tags_sha256, writable = NULL, verification = NULL,
             verified_at = NULL, verified_by = NULL, found_size = NULL, found_sha256 = NULL,
             found_audio_sha256 = NULL, updated_at = now()
         WHERE library_files.holding_id = EXCLUDED.holding_id",
        file_id,
        library_id,
        holding_id,
        file.map(|file| file.size as i64),
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}
