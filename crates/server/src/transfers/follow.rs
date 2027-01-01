//! Sending a Mirror on another Agent what it lacks (#1171, ADR 0021): a
//! Transfer of the kind [`TransferKind::Follow`], which `following::work`
//! starts for one Holding at a time.
//!
//! - **Its files go to the source's own paths**, into a Holding the Mirror
//!   has, and one can take the place of an older version there: the new one
//!   is fetched and checked beside it first, and the Agent puts the old one
//!   in the trash if the plan says so (`Operation::Download`'s `replaces`).
//! - **Fetching is a job of the Mirror's own** (`mirror_holding`), so its
//!   files' rows are recorded as a local Mirror's are
//!   (`holdings::files::apply`), and one cut off is settled the same way.
//!   Sending is a `transfer_upload` of the source library.
//! - **Never in the way** of the others ([`room`]): at most half of the
//!   spool, nothing new while another Transfer waits for room, and what it
//!   has there gives way while an Agent of its is offline.
//! - **Its library's lock comes before its row's**, everywhere: whatever
//!   removes a Holding holds the first when it clears the second's
//!   reference to it.
//! - **Outside its library's hours it is held** ([`crate::following::hold`],
//!   #1175), and while that is paused, or rests since a job was stopped by
//!   hand (#1287): nothing is sent or fetched, and what the spool has of it
//!   stays, but gives way to others too.
//! - **An edit of a track's tags or cover** goes without its audio (#1173,
//!   [`compare::metadata_only`]): `transfer_files.size` is then what is sent,
//!   and `whole_size` the file's. When an Agent says it can't be done that
//!   way, the whole file is sent ([`whole_instead`]), which is no failure.
//! - **What the source has no longer** isn't sent ([`carry_on`] drops it),
//!   so an edit meanwhile costs at most the file under way. Nor is one whose
//!   place in the Mirror isn't as it was when it was planned, which can
//!   happen while it is held: both are compared again after. A file that
//!   fails [`FAILURES_MAX`] times is set aside, and the rest goes on.

use discurator_protocol::{Expect, FileHashes, Operation, Replaced, jobs::TRASH_FOLDER};
use sqlx::PgConnection;

use super::{
    CHUNK, FAILURES_MAX, FileState, TransferKind, busy, folders, give_back, hand, parts, sha,
};
use crate::{
    error::ApiError,
    following::{
        compare::{self, File},
        mirror,
        work::{self, Failed},
    },
    jobs::{self, JobKind, LogLevel, NewJob},
    media_libraries::MediaLibrary,
};

/// Start sending `files` of the source's, each with the older version it
/// takes the place of, to the Mirror's Holding `own`, in `tx`, which holds
/// the Mirror's lock. [`super::advance`] it once `tx` is committed.
pub(crate) async fn start(
    tx: &mut PgConnection,
    source: &MediaLibrary,
    target: &MediaLibrary,
    own: i64,
    files: &[(&File, Option<&File>)],
) -> Result<i64, ApiError> {
    // `holding_id` stays empty: the source's Holding isn't held up by this.
    let id = sqlx::query_scalar!(
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, target_holding_id)
         VALUES ($1, true, $2, $3, $4, $5) RETURNING id",
        TransferKind::Follow as TransferKind,
        source.agent_id,
        source.id,
        target.id,
        own,
    )
    .fetch_one(&mut *tx)
    .await?;
    let ids: Vec<i64> = files.iter().map(|(file, _)| file.id).collect();
    let metadata: Vec<Option<i64>> = files
        .iter()
        .map(|(file, old)| Some(compare::metadata_only((*old)?, file)? as i64))
        .collect();
    let replaces: Vec<Option<String>> = files
        .iter()
        .map(|(_, old)| old.map(|old| old.sha256.clone()))
        .collect();
    let keeps: Vec<bool> = files
        .iter()
        .map(|(file, old)| old.is_some_and(|old| mirror::kept(file, old)))
        .collect();
    sqlx::query!(
        "INSERT INTO transfer_files
             (transfer_id, position, from_path, to_path, kind, track_id, rip_id, size, sha256,
              audio_sha256, audio_format, embedded_cover, tags_sha256, replaces_sha256,
              keeps_replaced, whole_size)
         SELECT $1, w.position::integer - 1, $2 || '/' || f.path, f.path, f.kind, f.track_id,
                f.rip_id, coalesce(w.metadata, f.size), f.sha256, f.audio_sha256, f.audio_format,
                f.embedded_cover, f.tags_sha256, w.replaces, w.keeps,
                CASE WHEN w.metadata IS NOT NULL THEN f.size END
         FROM unnest($3::bigint[], $4::text[], $5::boolean[], $6::bigint[])
              WITH ORDINALITY w (id, replaces, keeps, metadata, position)
         JOIN library_files f ON f.id = w.id",
        id,
        source.root_path.trim_end_matches('/'),
        &ids,
        &replaces as &[Option<String>],
        &keeps,
        &metadata as &[Option<i64>],
    )
    .execute(&mut *tx)
    .await?;
    Ok(id)
}

/// The Transfer file `file_id`, of which the job `job_id` was to send or fetch
/// only what isn't audio, has to go whole: it waits to be sent as if nothing
/// of it had been, under another id, so that nothing in the spool is taken
/// for part of it. `there` is the file at its destination, if that isn't the
/// one the server knew: that is the one it takes the place of, and it goes to
/// the trash, as after a verify found it.
pub(super) async fn whole_instead(
    tx: &mut PgConnection,
    job_id: i64,
    file_id: i64,
    there: Option<&FileHashes>,
    why: &str,
) -> Result<(), ApiError> {
    let path = sqlx::query_scalar!(
        "UPDATE transfer_files
         SET id = DEFAULT, size = whole_size, whole_size = NULL, state = 'pending', job_id = NULL,
             replaces_sha256 = coalesce($3, replaces_sha256),
             keeps_replaced = keeps_replaced OR $3::text IS NOT NULL
         WHERE id = $1 AND job_id = $2 AND whole_size IS NOT NULL
         RETURNING to_path",
        file_id,
        job_id,
        there.map(|there| there.sha256.to_string()),
    )
    .fetch_optional(&mut *tx)
    .await?;
    // `None`: it was taken back meanwhile, and is planned again anyway.
    let Some(path) = path else { return Ok(()) };
    let message = jobs::bounded(&format!("the whole of {path} is sent: {why}"));
    jobs::log(tx, job_id, LogLevel::Info, &message).await
}

/// How a Transfer stands after [`carry_on`].
#[derive(Default)]
pub(super) struct Carried {
    /// Whether it goes on: its files are to be sent and fetched.
    pub going: bool,
    /// But not now: its library is paused, or rests since one of its jobs was
    /// stopped by hand.
    pub waits: bool,
    /// Files to take out of the spool, once `tx` is committed: their rows
    /// are gone, or say they aren't there.
    pub dropped: Vec<i64>,
    /// Jobs that had some of them, to cancel then.
    pub jobs: Vec<i64>,
}

/// Look at the Transfer `id`, which `tx` holds locked, before planning its
/// next jobs: drop what its source has no longer, set aside what keeps
/// failing, and end it when nothing is left, when its Holding is gone, or
/// when its library follows the source no longer or is to rest, since nothing
/// gets there.
pub(super) async fn carry_on(
    tx: &mut PgConnection,
    id: i64,
    source_id: i64,
    target: &MediaLibrary,
    own: Option<i64>,
) -> Result<Carried, ApiError> {
    let dropped = sqlx::query_scalar!(
        "DELETE FROM transfer_files f
         WHERE f.transfer_id = $1 AND f.state IN ('pending', 'sent')
           AND (NOT EXISTS (SELECT 1 FROM library_files s
                            WHERE s.media_library_id = $2 AND s.path = f.to_path
                              AND s.sha256 = f.sha256)
                OR f.replaces_sha256 IS DISTINCT FROM (
                    SELECT coalesce(o.found_sha256, o.sha256) FROM library_files o
                    WHERE o.media_library_id = $3 AND o.path = f.to_path
                      AND o.verification IS DISTINCT FROM 'missing'))
         RETURNING f.id",
        id,
        source_id,
        target.id,
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut carried = Carried {
        dropped,
        ..Carried::default()
    };
    let failed = sqlx::query!(
        "DELETE FROM transfer_files
         WHERE transfer_id = $1 AND state IN ('pending', 'sent') AND failures >= $2
         RETURNING id, to_path, sha256, failures, message, refused",
        id,
        FAILURES_MAX,
    )
    .fetch_all(&mut *tx)
    .await?;
    // However many of its files fail, they are one Holding's.
    let paths: Vec<&str> = failed.iter().map(|file| file.to_path.as_str()).collect();
    let known = work::fails_already(tx, target.id, own, &paths).await?;
    let mut first = false;
    for file in &failed {
        let failures = work::set_aside(
            tx,
            target.id,
            Failed {
                in_the_way: false,
                refused: file.refused,
                path: &file.to_path,
                sha256: &file.sha256,
                holding_id: own,
                message: file.message.as_deref().unwrap_or("it didn't get there"),
                tries: FAILURES_MAX,
            },
        )
        .await?;
        first |= failures == FAILURES_MAX;
        carried.dropped.push(file.id);
    }
    let failing = first && !known;
    let rests = work::stall(tx, target.id, i32::from(failing)).await?;
    let left = sqlx::query_scalar!(
        r#"SELECT count(*) AS "left!" FROM transfer_files
           WHERE transfer_id = $1 AND state <> 'placed'"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    // `None`: it follows that source no longer.
    let paused = sqlx::query_scalar!(
        r#"SELECT paused IS NOT NULL AS "paused!" FROM following_libraries
           WHERE media_library_id = $1 AND source_media_library_id = $2"#,
        target.id,
        source_id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let ended = if own.is_none() {
        Some(("cancelled", Some("its Holding is gone")))
    } else if left == 0 {
        Some(("succeeded", None))
    } else if paused.is_none() {
        Some((
            "cancelled",
            Some("its Media library follows the source no longer"),
        ))
    } else if rests && failing {
        Some((
            "failed",
            Some("nothing gets there: it is tried again later"),
        ))
    } else {
        None
    };
    let Some((state, why)) = ended else {
        carried.going = true;
        carried.waits = rests || paused == Some(true);
        return Ok(carried);
    };
    let back = give_back(tx, id).await?;
    carried.dropped.extend(back.files);
    carried.jobs = back.jobs;
    sqlx::query!(
        "UPDATE transfers SET state = $2::text::transfer_state, error = $3, finished_at = now(),
             stopped_by = CASE WHEN $2::text = 'cancelled' THEN 'server'::stopped_by END,
             updated_at = now() WHERE id = $1",
        id,
        state,
        why,
    )
    .execute(&mut *tx)
    .await?;
    // A Holding made for this that got no file is no Holding.
    sqlx::query!(
        "DELETE FROM holdings h
         WHERE h.id = $1
           AND NOT EXISTS (SELECT 1 FROM library_files f WHERE f.holding_id = h.id)
           AND NOT EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                           WHERE hj.holding_id = h.id
                             AND (j.cut_off OR j.state IN ('planned', 'queued', 'running')))",
        own
    )
    .execute(&mut *tx)
    .await?;
    Ok(carried)
}

/// Plan fetching what the spool has whole of the Transfer `id` to its
/// Holding `own`, unless a job is at it, or one was cut off and what it did
/// isn't known yet.
pub(super) async fn fetch(
    tx: &mut PgConnection,
    id: i64,
    target: &MediaLibrary,
    own: i64,
    changes: &mut Vec<jobs::Change>,
) -> Result<(), ApiError> {
    if busy(tx, id, FileState::Fetching).await? || work::unsettled(tx, target.id).await? {
        return Ok(());
    }
    // Where what is replaced is kept: once, since a fetch carried out again
    // must find it there.
    sqlx::query!(
        "UPDATE transfer_files SET kept_path = $2 || '/' || to_path
         WHERE transfer_id = $1 AND state = 'sent' AND keeps_replaced AND kept_path IS NULL",
        id,
        format!("{TRASH_FOLDER}/{}", work::batch()),
    )
    .execute(&mut *tx)
    .await?;
    let files = sqlx::query!(
        "SELECT id, to_path, sha256, replaces_sha256, kept_path, whole_size FROM transfer_files
         WHERE transfer_id = $1 AND state = 'sent' ORDER BY position LIMIT $2",
        id,
        CHUNK as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    if files.is_empty() {
        return Ok(());
    }
    let root = target.root_path.trim_end_matches('/');
    let needed: Vec<&str> = files
        .iter()
        .flat_map(|file| std::iter::once(file.to_path.as_str()).chain(file.kept_path.as_deref()))
        .collect();
    let mut operations: Vec<Operation> = folders(&needed)
        .into_iter()
        .map(|folder| Operation::Mkdir {
            path: format!("{root}/{folder}"),
        })
        .collect();
    let first = operations.len();
    for file in &files {
        let replaces = match &file.replaces_sha256 {
            Some(old) => Some(Replaced {
                expect: Expect::Sha256(sha(old)?),
                keep: file.kept_path.as_ref().map(|path| format!("{root}/{path}")),
            }),
            None => None,
        };
        operations.push(Operation::Download {
            transfer_file: file.id,
            to: format!("{root}/{}", file.to_path),
            sha256: sha(&file.sha256)?,
            replaces,
            metadata_only: file.whole_size.is_some(),
        });
    }
    let change = jobs::create_in(
        tx,
        NewJob {
            kind: JobKind::MirrorHolding,
            agent_id: target.agent_id,
            media_library_id: target.id,
            root_path: target.root_path.clone(),
            operations,
            created_by: None,
        },
        true,
    )
    .await?;
    work::fetches(tx, change.job_id, target.id, own).await?;
    let ids: Vec<i64> = files.iter().map(|file| file.id).collect();
    sqlx::query!(
        "INSERT INTO following_job_files (job_id, operation, path, sha256, kind, track_id, rip_id,
                                          embedded_cover, tags_sha256)
         SELECT $1, $2 + w.position::integer - 1, f.to_path, f.sha256, f.kind, f.track_id,
                f.rip_id, f.embedded_cover, f.tags_sha256
         FROM unnest($3::bigint[]) WITH ORDINALITY w (id, position)
         JOIN transfer_files f ON f.id = w.id",
        change.job_id,
        first as i32,
        &ids,
    )
    .execute(&mut *tx)
    .await?;
    hand(tx, id, change.job_id, &ids, FileState::Fetching).await?;
    parts::expected(tx, target.id, &ids).await?;
    changes.push(change);
    Ok(())
}

/// How much of the spool files of a Transfer of this kind may take now.
pub(super) struct Room {
    pub bytes: u64,
    /// Whether one bigger than that may go, on its own.
    pub alone: bool,
}

/// The room there is for it, where Transfers under way take `used` of the
/// spool's `max`: at most half of it for all of this kind together, and none
/// while another kind waits for room, which would else find what is freed
/// taken again.
pub(super) async fn room(
    tx: &mut PgConnection,
    max: u64,
    used: u64,
    online: &[i64],
) -> sqlx::Result<Option<Room>> {
    let row = sqlx::query!(
        r#"SELECT coalesce((SELECT sum(f.size) FROM transfer_files f
                            JOIN transfers t ON t.id = f.transfer_id
                            WHERE t.kind = 'follow' AND t.state = 'copying' AND NOT t.held
                              AND f.state IN ('sending', 'sent', 'fetching')), 0)::bigint
                      AS "followed!",
                  EXISTS (SELECT 1 FROM transfers t
                          WHERE t.relayed AND t.kind <> 'follow' AND t.state = 'copying'
                            AND t.source_agent_id = ANY($1)
                            AND EXISTS (SELECT 1 FROM transfer_files f
                                        WHERE f.transfer_id = t.id AND f.state = 'pending')
                            AND NOT EXISTS (SELECT 1 FROM transfer_files f
                                            WHERE f.transfer_id = t.id AND f.state = 'sending'))
                      AS "others_wait!""#,
        online,
    )
    .fetch_one(&mut *tx)
    .await?;
    if row.others_wait {
        return Ok(None);
    }
    let followed = row.followed as u64;
    let free = max.saturating_sub(used);
    Ok(Some(Room {
        bytes: free.min((max / 2).saturating_sub(followed)),
        alone: followed == 0,
    }))
}
