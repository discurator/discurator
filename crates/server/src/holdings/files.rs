//! Keeping `library_files` in step with what jobs did.
//!
//! When a job ends, however it ends, [`apply`] goes through the operations
//! the Agent reported done, in order, and changes the rows of the files
//! they touched: a move changes a file's path (and puts a staged file in
//! the job's Holding), a trash forgets the file and records it in the
//! library's trash (`trashed_files`), a remove forgets what was in the trash
//! there, a tag or cover write takes the hashes the Agent read back (and a tag write that set every
//! catalogue field records their digest, `tags_sha256`, for retags to
//! compare with: `jobs::tags::written`), and a sidecar written for a Holding is
//! added to it. A Mirror's copy (`place_copy`) becomes a file of its Holding
//! as the source's row had it when the job was planned, and one it replaced
//! is recorded in the trash if it was kept. An operation that wasn't done
//! touched nothing, so the rows of its files stay as they were. What this can't know at once is the
//! operation a job was in when its connection ended, and those whose
//! progress was on its way: the file such an operation touched keeps its
//! row as before. The Agent reports them when it reconnects, and each is
//! applied then, on its own (`from`). One the Agent never reports (it
//! stopped itself meanwhile) stays unknown, until a check of the disk finds
//! out (#211).
//!
//! A `hash` changes no hashes: it records on the file's row what was found
//! there against what the row says ([`FileVerification`]), and logs what
//! isn't intact. The row keeps its hashes, since a check can't tell which
//! is right: beside them it keeps what was found, from which a Mirror's file
//! is got again (`following::repairs`).
//!
//! This applies to every job, the API's manual ones too, so moving or
//! retagging a known file by hand keeps its row right. A path outside the
//! files the server knows is left alone.

use discurator_protocol::{AudioFormat, FileHashes, Operation, OperationOutcome};
use sha2::Digest;
use sqlx::{PgConnection, types::Json};

use super::FileVerification;
use crate::{
    error::ApiError,
    following,
    jobs::{self, tags},
};

/// What the Agent did, as far as it reported, in the job `job_id`'s
/// library, from its operation `from` on: applied to the rows of the files
/// it touched. `holding_id` is the Holding the job puts files in, if it is
/// about one. Each operation is applied once only: applying a move again
/// would forget the file it moved.
pub(super) async fn apply(
    tx: &mut PgConnection,
    job_id: i64,
    holding_id: Option<i64>,
    from: u32,
) -> Result<(), ApiError> {
    let job = sqlx::query!(
        r#"SELECT media_library_id, root_path,
                  operations AS "operations: Json<Vec<Operation>>"
           FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let (Some(library_id), Some(root)) = (job.media_library_id, job.root_path) else {
        // Its library is gone, and with it every row this could change.
        return Ok(());
    };
    let results = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1 AND operation >= $2 ORDER BY operation"#,
        job_id,
        from as i32
    )
    .fetch_all(&mut *tx)
    .await?;
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let relative = |path: &str| path.strip_prefix(&prefix).map(str::to_owned);
    audio_sizes(
        tx,
        results.iter().filter_map(|result| match &result.outcome.0 {
            OperationOutcome::Done { file, .. } => file.as_ref(),
            _ => None,
        }),
    )
    .await?;
    for result in results {
        let OperationOutcome::Done {
            file, remaining, ..
        } = result.outcome.0
        else {
            continue;
        };
        let Some(operation) = job.operations.0.get(result.operation as usize) else {
            continue;
        };
        match operation {
            Operation::Move { from, to, .. } => {
                let (Some(from), Some(to)) = (relative(from), relative(to)) else {
                    continue;
                };
                if following::restore::taken_back(
                    tx,
                    library_id,
                    (&from, &to),
                    file.as_ref(),
                    holding_id,
                )
                .await?
                {
                    continue;
                }
                moved(tx, library_id, &from, &to, file.as_ref(), holding_id).await?;
                // One of a Holding forgotten while the job ran.
                sqlx::query!(
                    "UPDATE removed_holding_files f SET path = $3 FROM removed_holdings r
                     WHERE r.media_library_id = $1 AND f.removed_holding_id = r.id
                       AND f.path = $2 AND f.trashed_file_id IS NULL",
                    library_id,
                    from,
                    to,
                )
                .execute(&mut *tx)
                .await?;
            }
            Operation::Trash { path, to, .. } => {
                let Some(path) = relative(path) else { continue };
                sqlx::query!(
                    "DELETE FROM library_files WHERE media_library_id = $1 AND path = $2",
                    library_id,
                    path
                )
                .execute(&mut *tx)
                .await?;
                // A staged extra of the Rip this job finishes or discards
                // is gone: a later finish mustn't trash it again.
                sqlx::query!(
                    "UPDATE rips r SET staged_extras = coalesce(
                         (SELECT jsonb_agg(e) FROM jsonb_array_elements(r.staged_extras) e
                          WHERE e->>'path' <> $2),
                         '[]')
                     FROM holding_jobs hj
                     WHERE hj.job_id = $1 AND hj.rip_id = r.id AND r.staged_extras <> '[]'",
                    job_id,
                    path
                )
                .execute(&mut *tx)
                .await?;
                if let (Some(to), Some(file)) = (relative(to), file.as_ref()) {
                    let id = trashed(tx, library_id, &to, file.size as i64, job_id).await?;
                    // A Removed Holding's file is in the trash now, until
                    // that is emptied of it.
                    sqlx::query!(
                        "UPDATE removed_holding_files f SET trashed_file_id = $3
                         FROM removed_holdings r
                         WHERE r.media_library_id = $1 AND f.removed_holding_id = r.id
                           AND f.path = $2 AND f.trashed_file_id IS NULL",
                        library_id,
                        path,
                        id,
                    )
                    .execute(&mut *tx)
                    .await?;
                }
            }
            Operation::WriteTags {
                path, set, remove, ..
            } => {
                let (Some(path), Some(file)) = (relative(path), file) else {
                    continue;
                };
                let tags = tags::written(set, remove);
                rewritten(tx, library_id, &path, &file, None, tags).await?;
            }
            Operation::EmbedCover { path, image, .. } => {
                let (Some(path), Some(file)) = (relative(path), file) else {
                    continue;
                };
                let cover = hex(&sha2::Sha256::digest(image.bytes()));
                let tags = tags::Written::None;
                rewritten(tx, library_id, &path, &file, Some(&cover), tags).await?;
            }
            Operation::WriteSidecar { path, .. } => {
                let (Some(path), Some(file)) = (relative(path), file) else {
                    continue;
                };
                written(tx, library_id, &path, &file, holding_id).await?;
            }
            // Nothing was put there: the whole file is fetched next. What
            // is there instead of what the server knew is as if a verify had
            // found it.
            Operation::Download {
                to,
                sha256,
                metadata_only: true,
                ..
            } if file.as_ref().is_none_or(|file| file.sha256 != *sha256) => {
                let (Some(to), Some(file)) = (relative(to), file) else {
                    continue;
                };
                checked(tx, job_id, library_id, &to, Some(&file)).await?;
            }
            // Only a Mirror's: another Transfer records its own.
            Operation::PlaceCopy { to, replaces, .. }
            | Operation::Download { to, replaces, .. } => {
                let (Some(to), Some(file)) = (relative(to), file) else {
                    continue;
                };
                let keep = replaces
                    .as_ref()
                    .and_then(|replaced| replaced.keep.as_deref());
                let placed = Placed {
                    job_id,
                    operation: result.operation,
                    library_id,
                    holding_id,
                };
                placed
                    .record(tx, &to, &file, keep.and_then(relative).as_deref())
                    .await?;
            }
            Operation::Hash { path } => {
                let Some(path) = relative(path) else { continue };
                checked(tx, job_id, library_id, &path, file.as_ref()).await?;
            }
            Operation::Remove { path } => {
                let Some(path) = relative(path) else { continue };
                sqlx::query!(
                    "DELETE FROM trashed_files
                     WHERE media_library_id = $1 AND (path = $2 OR starts_with(path, $2 || '/'))",
                    library_id,
                    path
                )
                .execute(&mut *tx)
                .await?;
                crate::following::forget_empty(tx, None).await?;
            }
            // A folder kept for what is still in it: say what, so nothing a
            // job leaves behind goes unlisted (#503).
            Operation::Rmdir { path } if !remaining.is_empty() => {
                let shown = relative(path).unwrap_or_else(|| path.clone());
                jobs::log(
                    tx,
                    job_id,
                    jobs::LogLevel::Info,
                    &format!("kept {shown}, which still has {}", remaining.join(", ")),
                )
                .await?;
            }
            Operation::Mkdir { .. }
            | Operation::Rmdir { .. }
            | Operation::Survey { .. }
            | Operation::Copy { .. }
            | Operation::Upload { .. }
            | Operation::ClearSpool { .. }
            | Operation::DiscardPart { .. }
            | Operation::MeasureLoudness { .. }
            | Operation::Scan { .. }
            | Operation::CheckRip { .. }
            | Operation::Unknown => {}
        }
    }
    Ok(())
}

/// Keep how long the audio of `files` is (`audio_sizes`), as far as an Agent
/// said: what of a file isn't audio is worked out from it.
pub(crate) async fn audio_sizes<'a>(
    tx: &mut PgConnection,
    files: impl Iterator<Item = &'a FileHashes>,
) -> sqlx::Result<()> {
    let (hashes, sizes): (Vec<String>, Vec<i64>) = files
        .filter_map(|file| Some((file.audio_sha256?.to_string(), file.audio_bytes? as i64)))
        .unzip();
    if hashes.is_empty() {
        return Ok(());
    }
    // In one order everywhere, so that two that keep the same ones at once
    // wait for each other in turn.
    sqlx::query!(
        "INSERT INTO audio_sizes (audio_sha256, bytes)
         SELECT DISTINCT ON (a.sha256) a.sha256, a.bytes
         FROM unnest($1::text[], $2::bigint[]) a (sha256, bytes)
         ORDER BY a.sha256 ON CONFLICT DO NOTHING",
        &hashes,
        &sizes,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The job `job_id` moved a file of `size` bytes into the trash at `to`
/// (relative): record it in its trash folder, `.discurator-trash/<batch>`.
/// Its `trashed_files` row; `None` when `to` isn't in the trash.
///
/// By the clock, not by when `tx` began: an emptying planned while `tx`
/// waited for the library's lock didn't see the file, which must count as
/// later than it (`trash::refilled`).
pub(crate) async fn trashed(
    tx: &mut PgConnection,
    library_id: i64,
    to: &str,
    size: i64,
    job_id: i64,
) -> sqlx::Result<Option<i64>> {
    let mut levels = to.splitn(3, '/');
    let (Some(trash), Some(batch), Some(_)) = (levels.next(), levels.next(), levels.next()) else {
        return Ok(None);
    };
    if trash != discurator_protocol::jobs::TRASH_FOLDER {
        return Ok(None);
    }
    sqlx::query_scalar!(
        "INSERT INTO trashed_files (media_library_id, path, folder, size, job_id, trashed_at)
         VALUES ($1, $2, $3, $4, $5, clock_timestamp())
         ON CONFLICT (media_library_id, path)
         DO UPDATE SET folder = $3, size = $4, job_id = $5, trashed_at = clock_timestamp()
         RETURNING id",
        library_id,
        to,
        format!("{trash}/{batch}"),
        size,
        job_id,
    )
    .fetch_one(&mut *tx)
    .await
    .map(Some)
}

/// A Mirror's copy that a job put in place.
struct Placed {
    job_id: i64,
    operation: i32,
    library_id: i64,
    /// `None` once the Holding was forgotten.
    holding_id: Option<i64>,
}

impl Placed {
    /// Record the copy `file` at `to`, as the source's row was when the job
    /// was planned, and the file it replaced, kept in the trash at `keep`.
    async fn record(
        &self,
        tx: &mut PgConnection,
        to: &str,
        file: &FileHashes,
        keep: Option<&str>,
    ) -> sqlx::Result<()> {
        // What was there, whichever kind of Holding has it.
        let replaced = sqlx::query_scalar!(
            r#"SELECT coalesce(found_size, size) AS "size!" FROM library_files
               WHERE media_library_id = $1 AND path = $2
               UNION ALL
               SELECT f.size FROM removed_holding_files f
               JOIN removed_holdings r ON r.id = f.removed_holding_id
               WHERE r.media_library_id = $1 AND f.path = $2 AND f.trashed_file_id IS NULL
               LIMIT 1"#,
            self.library_id,
            to,
        )
        .fetch_optional(&mut *tx)
        .await?;
        if let Some(keep) = keep {
            trashed(
                tx,
                self.library_id,
                keep,
                replaced.unwrap_or(0),
                self.job_id,
            )
            .await?;
        }
        crate::following::repairs::repaired(tx, self.library_id, to, self.job_id).await?;
        let (size, sha256) = (file.size as i64, file.sha256.to_string());
        let audio_sha256 = file.audio_sha256.map(|sha| sha.to_string());
        let format = file.format.map(format_name);
        let Some(holding_id) = self.holding_id else {
            // Its Holding was forgotten meanwhile: the file goes with it.
            sqlx::query!(
                "DELETE FROM removed_holding_files f USING removed_holdings r
                 WHERE r.media_library_id = $1 AND f.removed_holding_id = r.id AND f.path = $2
                   AND f.trashed_file_id IS NULL",
                self.library_id,
                to,
            )
            .execute(&mut *tx)
            .await?;
            sqlx::query!(
                "INSERT INTO removed_holding_files
                     (removed_holding_id, path, kind, track_id, rip_id, size, sha256, audio_sha256,
                      audio_format, embedded_cover, tags_sha256)
                 SELECT j.removed_holding_id, $3, f.kind, f.track_id, f.rip_id, $4, $5, $6, $7,
                        f.embedded_cover, f.tags_sha256
                 FROM following_jobs j JOIN following_job_files f ON f.job_id = j.job_id
                 WHERE j.job_id = $1 AND f.operation = $2 AND f.kind IS NOT NULL
                   AND j.removed_holding_id IS NOT NULL",
                self.job_id,
                self.operation,
                to,
                size,
                sha256,
                audio_sha256,
                format,
            )
            .execute(&mut *tx)
            .await?;
            return Ok(());
        };
        sqlx::query!(
            "INSERT INTO library_files
                 (media_library_id, path, holding_id, kind, track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256)
             SELECT $3, $4, $5, f.kind, t.id, r.id, $6, $7, $8, $9, f.embedded_cover, f.tags_sha256
             FROM following_job_files f
             -- Either may have been deleted since.
             LEFT JOIN tracks t ON t.id = f.track_id
             LEFT JOIN rips r ON r.id = f.rip_id
             WHERE f.job_id = $1 AND f.operation = $2 AND f.kind IS NOT NULL
             ON CONFLICT (media_library_id, path) DO UPDATE SET
                 holding_id = EXCLUDED.holding_id, kind = EXCLUDED.kind,
                 track_id = EXCLUDED.track_id, rip_id = EXCLUDED.rip_id, size = EXCLUDED.size,
                 sha256 = EXCLUDED.sha256, audio_sha256 = EXCLUDED.audio_sha256,
                 audio_format = EXCLUDED.audio_format, embedded_cover = EXCLUDED.embedded_cover,
                 tags_sha256 = EXCLUDED.tags_sha256, writable = NULL, verification = NULL,
                 verified_at = NULL, verified_by = NULL, found_size = NULL, found_sha256 = NULL,
                 found_audio_sha256 = NULL, updated_at = now()",
            self.job_id,
            self.operation,
            self.library_id,
            to,
            holding_id,
            size,
            sha256,
            audio_sha256,
            format,
        )
        .execute(&mut *tx)
        .await?;
        Ok(())
    }
}

/// The file at `from` is at `to` now. A staged file goes into `holding_id`,
/// and so does one the server didn't know, which a job of the Holding
/// brought along from its old folder (#503): one of its Extra files.
async fn moved(
    tx: &mut PgConnection,
    library_id: i64,
    from: &str,
    to: &str,
    file: Option<&FileHashes>,
    holding_id: Option<i64>,
) -> sqlx::Result<()> {
    // The Agent found nothing at `to`, so a row there is stale.
    sqlx::query!(
        "DELETE FROM library_files WHERE media_library_id = $1 AND path = $2",
        library_id,
        to
    )
    .execute(&mut *tx)
    .await?;
    let updated = sqlx::query!(
        r#"UPDATE library_files SET
               path = $3,
               holding_id = COALESCE(holding_id, $4),
               size = COALESCE($5, size),
               sha256 = COALESCE($6, sha256),
               audio_sha256 = CASE WHEN $5::bigint IS NULL THEN audio_sha256 ELSE $7 END,
               audio_format = CASE WHEN $5::bigint IS NULL THEN audio_format
                                   ELSE coalesce($8, CASE WHEN $7::text IS NULL THEN NULL
                                                          ELSE audio_format END) END,
               -- One left as it was for an edit has been put back, or the
               -- Agent wouldn't have moved it.
               (verification, verified_at, verified_by) = (
                   SELECT o.verification, o.verified_at, o.verified_by FROM library_files o
                   WHERE o.id = library_files.id
                     AND NOT (o.verification = 'changed' AND o.found_sha256 IS NULL
                              AND coalesce(o.sha256 = $6, false))),
               updated_at = now()
           WHERE media_library_id = $1 AND path = $2"#,
        library_id,
        from,
        to,
        holding_id,
        file.map(|file| file.size as i64),
        file.map(|file| file.sha256.to_string()),
        file.and_then(|file| file.audio_sha256.map(|sha| sha.to_string())),
        file.and_then(|file| file.format).map(format_name),
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if let (0, Some(holding_id), Some(file)) = (updated, holding_id, file) {
        sqlx::query!(
            "INSERT INTO library_files
                 (media_library_id, path, holding_id, kind, size, sha256, audio_sha256, audio_format)
             VALUES ($1, $2, $3, 'extra', $4, $5, $6, $7)",
            library_id,
            to,
            holding_id,
            file.size as i64,
            file.sha256.to_string(),
            file.audio_sha256.map(|sha| sha.to_string()),
            file.format.map(format_name),
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// How `library_files.audio_format` names a format.
pub fn format_name(format: AudioFormat) -> &'static str {
    match format {
        AudioFormat::Flac => "flac",
        AudioFormat::Mp3 => "mp3",
        AudioFormat::Mp4 => "mp4",
        AudioFormat::OggVorbis => "ogg_vorbis",
        AudioFormat::Opus => "opus",
    }
}

/// The format `library_files.audio_format` names.
pub fn format_of(name: &str) -> Option<AudioFormat> {
    [
        AudioFormat::Flac,
        AudioFormat::Mp3,
        AudioFormat::Mp4,
        AudioFormat::OggVorbis,
        AudioFormat::Opus,
    ]
    .into_iter()
    .find(|format| format_name(*format) == name)
}

/// The file at `path` was rewritten in place, with `cover` embedded if it
/// says so, and its catalogue tags as `tags` says.
async fn rewritten(
    tx: &mut PgConnection,
    library_id: i64,
    path: &str,
    file: &FileHashes,
    cover: Option<&str>,
    tags: tags::Written,
) -> sqlx::Result<()> {
    let (keep_tags, tags) = match tags {
        tags::Written::All(digest) => (false, Some(digest.to_string())),
        tags::Written::None => (true, None),
        tags::Written::Some => (false, None),
    };
    sqlx::query!(
        r#"UPDATE library_files SET
               size = $3, sha256 = $4, audio_sha256 = $5,
               audio_format = coalesce($9, CASE WHEN $5::text IS NULL THEN NULL ELSE audio_format END),
               embedded_cover = COALESCE($6, embedded_cover),
               tags_sha256 = CASE WHEN $7 THEN tags_sha256 ELSE $8 END,
               updated_at = now()
           WHERE media_library_id = $1 AND path = $2"#,
        library_id,
        path,
        file.size as i64,
        file.sha256.to_string(),
        file.audio_sha256.map(|sha| sha.to_string()),
        cover,
        keep_tags,
        tags,
        file.format.map(format_name),
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// A sidecar was written at `path`: a Holding's cover, when the job is
/// about a Holding.
async fn written(
    tx: &mut PgConnection,
    library_id: i64,
    path: &str,
    file: &FileHashes,
    holding_id: Option<i64>,
) -> sqlx::Result<()> {
    match holding_id {
        Some(holding_id) => {
            sqlx::query!(
                r#"INSERT INTO library_files
                       (media_library_id, path, holding_id, kind, size, sha256)
                   VALUES ($1, $2, $3, 'cover', $4, $5)
                   ON CONFLICT (media_library_id, path) DO UPDATE SET
                       size = EXCLUDED.size, sha256 = EXCLUDED.sha256, audio_sha256 = NULL,
                       audio_format = NULL, tags_sha256 = NULL, updated_at = now()"#,
                library_id,
                path,
                holding_id,
                file.size as i64,
                file.sha256.to_string(),
            )
            .execute(&mut *tx)
            .await?;
        }
        None => rewritten(tx, library_id, path, file, None, tags::Written::Some).await?,
    }
    Ok(())
}

/// The job `job_id` found `found` at `path` (`None`: no file): recorded on
/// the row of the file the server knows there, if it knows one.
async fn checked(
    tx: &mut PgConnection,
    job_id: i64,
    library_id: i64,
    path: &str,
    found: Option<&FileHashes>,
) -> Result<(), ApiError> {
    let Some(known) = sqlx::query!(
        r#"SELECT sha256, audio_sha256,
                  EXISTS (SELECT 1 FROM following_jobs w JOIN jobs j ON j.id = w.job_id
                          WHERE w.job_id = $3 AND j.kind = 'holding_verify') AS "own_check!"
           FROM library_files WHERE media_library_id = $1 AND path = $2"#,
        library_id,
        path,
        job_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let verification = verification(&known.sha256, known.audio_sha256.as_deref(), found);
    // A Mirror's own check, since a file was refused, leaves what may be
    // somebody's edit as it is ([`following::repairs`]).
    let spared = known.own_check && verification == FileVerification::Changed;
    let differs = found.filter(|_| {
        !spared
            && matches!(
                verification,
                FileVerification::Changed | FileVerification::AudioChanged
            )
    });
    // A file that isn't as Discurator left it may not have the tags it
    // wrote either: the next retag writes it.
    sqlx::query!(
        "UPDATE library_files
         SET verification = $3, verified_at = now(), verified_by = $4,
             found_size = $5, found_sha256 = $6, found_audio_sha256 = $7,
             tags_sha256 = CASE WHEN $3::file_verification = 'intact' THEN tags_sha256 END, updated_at = now()
         WHERE media_library_id = $1 AND path = $2",
        library_id,
        path,
        verification as FileVerification,
        job_id,
        differs.map(|file| file.size as i64),
        differs.map(|file| file.sha256.to_string()),
        differs.and_then(|file| file.audio_sha256.map(|sha| sha.to_string())),
    )
    .execute(&mut *tx)
    .await?;
    let finding = match verification {
        FileVerification::Intact => return Ok(()),
        FileVerification::Changed if spared => {
            "changed outside Discurator (its audio is the same), so it is left as it is"
        }
        FileVerification::Changed => "changed outside Discurator (its audio is the same)",
        FileVerification::AudioChanged => "its audio isn't what it was",
        FileVerification::Missing => "missing",
    };
    if !spared {
        crate::following::repairs::found(tx, library_id, path, job_id).await?;
    }
    jobs::log(
        tx,
        job_id,
        jobs::LogLevel::Warning,
        &format!("{path}: {finding}"),
    )
    .await
}

/// What a check found, `found` (`None`: no file), against a row's hashes.
pub(super) fn verification(
    sha256: &str,
    audio_sha256: Option<&str>,
    found: Option<&FileHashes>,
) -> FileVerification {
    let Some(found) = found else {
        return FileVerification::Missing;
    };
    if found.sha256.to_string() == sha256 {
        return FileVerification::Intact;
    }
    match audio_sha256 {
        None => FileVerification::Changed,
        Some(audio) if found.audio_sha256.map(|sha| sha.to_string()).as_deref() == Some(audio) => {
            FileVerification::Changed
        }
        Some(_) => FileVerification::AudioChanged,
    }
}

/// Lowercase hex, as `library_files` keeps hashes.
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
