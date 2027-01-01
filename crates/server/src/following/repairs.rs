//! What a verify of a Mirror finds not as it should be is got again from the
//! source, by itself (#1174): a Mirror has no edits of its own to keep.
//!
//! - **What was found is on the file's row** (`holdings::files`): how it
//!   differs (`verification`), and what the disk had (`found_sha256`). A
//!   comparison takes a file that differs for an older version of the
//!   source's, and one that is missing for one the Mirror hasn't got
//!   (`files_of`), so a repair is a copy like any other: it replaces only
//!   the very file the verify read, which always goes to the trash
//!   ([`super::mirror::kept`]), and only with one that has the hash recorded
//!   for the source's.
//! - **A file the disk can't read** isn't repaired: its row says nothing of
//!   it. The verify goes on past it and fails, and what it found of the others
//!   is repaired as ever (#1475).
//! - **When the source's own file isn't as recorded,** nothing is copied, and
//!   the file fails as others do, until Administrators are told
//!   ([`super::problems`]). The source is never changed.
//! - **A file that was refused is verified at once** ([`verify_refused`],
//!   #1286): when the Agent finds something else than the file it was to
//!   replace, move or trash, it touches nothing, and only a verify can tell
//!   whether that is damage. So the library verifies the Holding itself, once
//!   for each version of the source's file. Other audio is damage, and is
//!   repaired like any other. The same audio with other tags may be
//!   somebody's edit: that is only noted (`verification`, without a
//!   `found_sha256`), so it stays refused until a verify that somebody asked
//!   for, or the scheduled one, finds it. A file that isn't audio, or in a
//!   format whose audio isn't told apart, counts as edited.
//! - **Each repair is kept** in `following_repairs` ([`repaired`]), which the
//!   library's `follows.repairs` shows the latest of.
//! - **A scheduled verify's Administrators are told** what it found only once
//!   the repairs have ended or keep failing ([`unsettled`]), so only of what
//!   couldn't be repaired.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use discurator_protocol::Operation;
use serde::Serialize;
use sqlx::PgConnection;
use utoipa::ToSchema;

use crate::{
    AppState,
    artist_credits::ArtistCredit,
    error::ApiError,
    holdings::{FileVerification, lock_library, verify},
    media_libraries, releases,
    text::Text,
};

/// How many of a library's repairs are shown with it.
const SHOWN: i64 = 20;

/// A file that a verify found wasn't as it should be, and that was copied
/// again from the source library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Repair {
    /// Relative to the library's root.
    #[schema(example = "Artist/Album/01 - Track.flac")]
    pub path: String,
    /// The library's Holding it is of; `null` once that is gone.
    pub holding_id: Option<i64>,
    /// The title of that Holding's Release; `null` once the Holding is gone.
    pub title: Option<Text>,
    /// That Release's Artist credit; `null` once the Holding is gone.
    pub artist_credit: Option<ArtistCredit>,
    /// What was wrong: never `intact`.
    pub found: FileVerification,
    /// When the verify found it.
    pub found_at: DateTime<Utc>,
    pub repaired_at: DateTime<Utc>,
}

/// The job `job_id` is about to put a file at `path` of the library
/// `library_id`: a repair, if a verify found the one there wasn't as it
/// should be.
pub(crate) async fn repaired(
    tx: &mut PgConnection,
    library_id: i64,
    path: &str,
    job_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO following_repairs (media_library_id, path, holding_id, found, found_at,
                                        found_by, repaired_by)
         SELECT f.media_library_id, f.path, f.holding_id, f.verification, f.verified_at,
                f.verified_by, $3
         FROM library_files f JOIN following_libraries l USING (media_library_id)
         WHERE f.media_library_id = $1 AND f.path = $2
           -- One left as it was is only replaced once it has been put back.
           AND (f.verification = 'missing' OR f.found_sha256 IS NOT NULL)",
        library_id,
        path,
        job_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The verify `job_id` found that the file at `path` isn't as it should be:
/// what failed there before is tried again now, since that may have been why.
/// So is what the verify was made for, which may be to go elsewhere.
pub(crate) async fn found(
    tx: &mut PgConnection,
    library_id: i64,
    path: &str,
    job_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE following_failures SET try_now = true
         WHERE media_library_id = $1 AND (path = $2 OR verify_job_id = $3)",
        library_id,
        path,
        job_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Whether `operation` was to change a file that the library has already, so
/// that a refusal may be for what became of that file since.
pub(crate) fn changes_known_file(operation: &Operation) -> bool {
    match operation {
        Operation::PlaceCopy { replaces, .. } | Operation::Download { replaces, .. } => {
            replaces.is_some()
        }
        Operation::Move { .. } | Operation::Trash { .. } => true,
        _ => false,
    }
}

/// Verify the Holdings of the library `library_id` that have a file which was
/// refused, if that may be since the library's own isn't what its row says and
/// it hasn't been done for what is to come there. Files known to be otherwise
/// are left out: they are repaired already, or can't be. Not while something
/// else is at work on the Holding: whatever ends then asks again.
pub(super) async fn verify_refused(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let any = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM following_failures
                          WHERE media_library_id = $1 AND refused AND verify_job_id IS NULL) AS "any!""#,
        library_id
    )
    .fetch_one(&state.db)
    .await?;
    if !any {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let holdings = sqlx::query!(
        "SELECT h.id, h.release_id FROM holdings h
         JOIN following_libraries l ON l.media_library_id = h.media_library_id
         WHERE h.media_library_id = $1 AND l.paused IS NULL
           AND EXISTS (SELECT 1 FROM following_failures w
                       WHERE w.media_library_id = $1 AND w.holding_id = h.id AND w.refused
                         AND w.verify_job_id IS NULL
                         AND NOT EXISTS (SELECT 1 FROM library_files k
                                         WHERE k.media_library_id = $1 AND k.path = w.path
                                           AND k.verification <> 'intact'))
           AND EXISTS (SELECT 1 FROM library_files f WHERE f.holding_id = h.id)
           AND NOT EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                           WHERE hj.holding_id = h.id
                             AND (j.cut_off OR j.state IN ('planned', 'queued', 'running')))
           AND NOT EXISTS (SELECT 1 FROM transfers t
                           WHERE (t.holding_id = h.id OR t.target_holding_id = h.id)
                             AND t.state IN ('copying', 'removing'))
         ORDER BY h.id",
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let Some(library) = media_libraries::get_locked(&mut tx, library_id).await? else {
        return Ok(());
    };
    if !library.root_allowed {
        return Ok(());
    }
    let mut planned = Vec::new();
    for holding in holdings {
        let change = match verify::plan(
            &mut tx,
            &library,
            (holding.id, holding.release_id),
            None,
            true,
        )
        .await
        {
            Ok(change) => change,
            // Nothing of it is left to look at, or outside the library's
            // Excluded paths.
            Err(ApiError::Conflict(why)) => {
                tracing::debug!(holding = holding.id, why, "a refused file isn't verified");
                continue;
            }
            Err(error) => return Err(error),
        };
        super::work::own_job(&mut tx, change.job_id, library_id).await?;
        sqlx::query!(
            "UPDATE following_failures SET verify_job_id = $3
             WHERE media_library_id = $1 AND holding_id = $2 AND refused AND verify_job_id IS NULL",
            library_id,
            holding.id,
            change.job_id,
        )
        .execute(&mut *tx)
        .await?;
        planned.push((change, holding.release_id));
    }
    tx.commit().await?;
    for (change, release_id) in planned {
        verify::queued(state, change, release_id);
    }
    Ok(())
}

/// Files of the library `library_id` that aren't there, and that the source
/// hasn't got either any longer, or has elsewhere: there is nothing to
/// remove or move, so their rows go.
pub(super) async fn forget_missing(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let any = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM library_files f JOIN following_libraries USING (media_library_id)
                          WHERE f.media_library_id = $1 AND f.verification <> 'intact'
                            AND f.verification = 'missing') AS "any!""#,
        library_id
    )
    .fetch_one(&state.db)
    .await?;
    if !any {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    // Not of a Holding the source has no longer: that goes, or is kept, as a
    // whole.
    sqlx::query!(
        "DELETE FROM library_files f
         USING following_libraries l, holdings h, holdings s
         WHERE f.media_library_id = $1 AND f.verification <> 'intact'
           AND f.verification = 'missing' AND l.media_library_id = f.media_library_id
           AND h.id = f.holding_id AND s.id = h.source_holding_id
           AND s.media_library_id = l.source_media_library_id
           AND NOT EXISTS (SELECT 1 FROM library_files t
                           WHERE t.holding_id = s.id AND t.path = f.path)",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

/// A job of the library `library_id` has ended: a file it moved from where a
/// verify found it to where the source has the same one is as it should be.
pub(super) async fn moved_right(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE library_files f
         SET verification = NULL, verified_at = NULL, verified_by = NULL, found_size = NULL,
             found_sha256 = NULL, found_audio_sha256 = NULL
         FROM following_libraries l
         WHERE f.media_library_id = $1 AND l.media_library_id = $1
           AND f.verification <> 'intact' AND f.sha256 = f.found_sha256
           AND EXISTS (SELECT 1 FROM library_files s
                       WHERE s.media_library_id = l.source_media_library_id AND s.path = f.path
                         AND s.sha256 = f.sha256)",
        library_id
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The latest repairs of each of the libraries `ids`, the last first.
pub(super) async fn latest(
    db: &mut PgConnection,
    ids: &[i64],
) -> Result<HashMap<i64, Vec<Repair>>, ApiError> {
    let rows = sqlx::query!(
        r#"SELECT r.media_library_id, r.path, r.holding_id, h.release_id AS "release_id?",
                  r.found AS "found: FileVerification", r.found_at, r.repaired_at
           FROM unnest($1::bigint[]) l (id)
           CROSS JOIN LATERAL (SELECT * FROM following_repairs
                               WHERE media_library_id = l.id ORDER BY id DESC LIMIT $2) r
           LEFT JOIN holdings h ON h.id = r.holding_id
           ORDER BY r.id DESC"#,
        ids,
        SHOWN,
    )
    .fetch_all(&mut *db)
    .await?;
    let mut release_ids: Vec<i64> = rows.iter().filter_map(|row| row.release_id).collect();
    release_ids.sort_unstable();
    release_ids.dedup();
    let releases = if release_ids.is_empty() {
        HashMap::new()
    } else {
        releases::summaries(db, &release_ids).await?
    };
    let mut repairs: HashMap<i64, Vec<Repair>> = HashMap::new();
    for row in rows {
        let release = row.release_id.and_then(|id| releases.get(&id));
        repairs
            .entry(row.media_library_id)
            .or_default()
            .push(Repair {
                path: row.path,
                holding_id: row.holding_id,
                title: release.map(|release| release.title.clone()),
                artist_credit: release.map(|release| release.artist_credit.clone()),
                found: row.found,
                found_at: row.found_at,
                repaired_at: row.repaired_at,
            });
    }
    Ok(repairs)
}

/// Whether files that the bulk verify `bulk_job_id` found not as they should
/// be are still to be repaired: they haven't been, and don't keep failing.
/// Not for ever: a day after the verify ended, what is left counts as not
/// repaired. Nor while the library is paused, or for what the source has no
/// longer.
pub(crate) async fn unsettled(tx: &mut PgConnection, bulk_job_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM bulk_job_items i
               JOIN jobs j ON j.id = i.job_id
               JOIN library_files f ON f.verified_by = i.job_id
               JOIN following_libraries l ON l.media_library_id = f.media_library_id
               JOIN holdings h ON h.id = f.holding_id
               JOIN holdings s ON s.id = h.source_holding_id
                              AND s.media_library_id = l.source_media_library_id
               WHERE i.bulk_job_id = $1 AND f.verification <> 'intact' AND l.paused IS NULL
                 AND j.finished_at > now() - interval '1 day'
                 AND NOT EXISTS (SELECT 1 FROM following_failures w
                                 WHERE w.media_library_id = f.media_library_id
                                   AND w.path = f.path AND w.failing_since IS NOT NULL
                                   AND w.failed_at > f.verified_at)) AS "unsettled!""#,
        bulk_job_id
    )
    .fetch_one(tx)
    .await
}
