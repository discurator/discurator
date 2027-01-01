//! Imported Rips (ADR 0011, #501): a Verdict of our own for files a Scan
//! found, with their ripper's log as a claim.
//!
//! - **When:** confirming a Found album ([`plan`]) plans one
//!   `holding_rip_check` job, queued at once, of one `check_rip` per
//!   Medium of the Release whose every Track has a lossless file (FLAC, or
//!   ALAC in MP4) in the Holding. Lossy files get no Imported Rip; formats
//!   kept as they are (APE, WavPack) wait for a decoder (#508).
//! - **The TOC** is that of the Medium's log, if the album has one for it
//!   that isn't a range rip: the log in the folder its files are in, else
//!   the one log of a one-disc album, else the log whose disc ID is one of
//!   the Medium's. Otherwise the Agent works it out from the tracks'
//!   lengths, and the files are "not verified" where that can't be right.
//! - **The check** is the Agent's (`crates/agent/src/check.rs`): each file
//!   decoded, its CRC32s, AccurateRip and CTDB checksums worked out with
//!   the code it rips with, and the TOC looked up in both databases. The
//!   lookups are the Agent's, as for a fresh Rip, so there is one
//!   implementation of them; the server can't hear audio anyway.
//! - **When it ends** ([`job_ended`]): each Medium checked becomes an
//!   Imported Rip. Its files are compared with the log's CRCs
//!   ([`FilesAsRipped`]): a match proves the files hold what was extracted.
//!   A track is **clean**, as a fresh Rip's test and copy passes agreeing
//!   would make it, only when the log's test and copy CRCs agree, the file
//!   is the copy, and the log reports no errors for it. The Verdict is
//!   [`Verdict::of`] the Agent's matches with that, the same rule as for
//!   any Rip: Accurate needs the databases, Secure needs a clean log and
//!   files that match it. The log's AccurateRip claims are kept beside it,
//!   and decide nothing.
//! - **Whose:** the Rip goes on the Disc of the Medium in the physical Copy
//!   the album was confirmed as the files of (somebody's own CD), so that
//!   Copy's rip state counts it; otherwise it is a Rip of the Medium alone.
//!   The Holding's files of it get its `rip_id` either way.

use std::collections::BTreeMap;

use discurator_protocol::{
    Expect, FileToRead, Operation, OperationOutcome, RipCheck, Sha256, Verdict,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};
use utoipa::ToSchema;

use super::{albums::FoundLog, logs::RipLog};
use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    following, holdings,
    jobs::{self, JobKind, NewJob},
    media_libraries,
    rips::DbVerdict,
};

/// An Imported Rip's files against its log's CRCs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FilesAsRipped {
    /// Each track, in order.
    pub tracks: Vec<TrackAsRipped>,
    /// Every track's file is what the log says was extracted.
    pub all_match: bool,
    /// Why one may not match without the files being damaged, when one
    /// doesn't: for people.
    pub why: Option<String>,
}

/// One track's file against the log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct TrackAsRipped {
    pub number: u8,
    /// The file's CRC32, eight hex digits as logs have them.
    #[schema(example = "1A2B3C4D")]
    pub file_crc: String,
    /// The log's copy CRC32, if it has one.
    pub log_crc: Option<String>,
    pub result: AsRipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AsRipped {
    /// The file is the copy the log has the CRC of.
    Matches,
    /// It is, by the CRC that leaves out zero samples.
    MatchesSkippingZero,
    /// It isn't what the log says was extracted.
    Differs,
    /// There is no log, or it has no CRC for this track.
    NotInLog,
}

fn hex(crc: u32) -> String {
    format!("{crc:08X}")
}

/// Compare `check`'s files with `log`: each track's result, and whether it
/// is clean (see the module docs).
pub fn compare(log: Option<&RipLog>, check: &RipCheck) -> (FilesAsRipped, Vec<bool>) {
    let mut tracks = Vec::with_capacity(check.tracks.len());
    let mut clean = Vec::with_capacity(check.tracks.len());
    for (index, track) in check.tracks.iter().enumerate() {
        // The log's tracks by number; a log of a disc whose numbering the
        // files don't follow (a split), by place.
        let claimed = log.and_then(|log| log.track(track.number).or_else(|| log.tracks.get(index)));
        let result = match claimed {
            Some(claimed) if claimed.copy_crc == Some(track.crc32) => AsRipped::Matches,
            Some(claimed)
                if claimed.copy_crc == Some(track.crc32_skip_zero)
                    || claimed.copy_crc_skip_zero == Some(track.crc32_skip_zero) =>
            {
                AsRipped::MatchesSkippingZero
            }
            Some(claimed) if claimed.copy_crc.is_some() || claimed.copy_crc_skip_zero.is_some() => {
                AsRipped::Differs
            }
            _ => AsRipped::NotInLog,
        };
        let matched = matches!(result, AsRipped::Matches | AsRipped::MatchesSkippingZero);
        clean.push(
            matched
                && claimed.is_some_and(|claimed| {
                    !claimed.errors
                        && claimed.test_crc.is_some()
                        && claimed.test_crc == claimed.copy_crc
                }),
        );
        tracks.push(TrackAsRipped {
            number: track.number,
            file_crc: hex(track.crc32),
            log_crc: claimed.and_then(|claimed| claimed.copy_crc).map(hex),
            result,
        });
    }
    let all_match = !tracks.is_empty()
        && tracks.iter().all(|track| {
            matches!(
                track.result,
                AsRipped::Matches | AsRipped::MatchesSkippingZero
            )
        });
    let why = tracks
        .iter()
        .any(|track| track.result == AsRipped::Differs)
        .then(|| {
            "a file that doesn't match its log's CRC isn't what was extracted: damaged, \
             re-encoded or edited since; or the log's CRC is of the track with its zero samples \
             left out, its gaps laid out or its tracks split another way, or with a hidden \
             track before track 1"
                .to_owned()
        });
    (
        FilesAsRipped {
            tracks,
            all_match,
            why,
        },
        clean,
    )
}

/// One Medium to check.
struct ToCheck {
    medium_id: i64,
    disc_id: Option<i64>,
    log: Option<FoundLog>,
    log_text: Option<String>,
    file_ids: Vec<i64>,
    files: Vec<FileToRead>,
}

/// Plan the checks of the Holding `holding_id`'s files, just made from the
/// Found album `found_album_id`; see the module docs. Its job, if it
/// planned one.
pub async fn plan(
    state: &AppState,
    holding_id: i64,
    found_album_id: i64,
) -> Result<Option<i64>, ApiError> {
    let mut tx = state.db.begin().await?;
    let Some(holding) = sqlx::query!(
        "SELECT release_id, media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let library = media_libraries::get_locked(&mut tx, holding.media_library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let album = sqlx::query!(
        r#"SELECT f.copy_id,
                  (SELECT c.kind = 'physical' FROM copies c WHERE c.id = f.copy_id) AS physical
           FROM found_albums f WHERE f.id = $1"#,
        found_album_id
    )
    .fetch_one(&mut *tx)
    .await?;
    // As the parser reads them now, not as when they were found (#579).
    let logs = super::albums::reread_logs(&mut tx, found_album_id).await?;
    let files = sqlx::query!(
        r#"SELECT f.id, f.path, f.sha256, f.audio_format, t.medium_id, m.position AS "medium",
                  coalesce((a.audio ->> 'lossless')::boolean, false) AS "lossless!"
           FROM library_files f
           JOIN tracks t ON t.id = f.track_id
           JOIN media m ON m.id = t.medium_id
           LEFT JOIN found_album_files a ON a.found_album_id = $2 AND a.path = f.path
           WHERE f.holding_id = $1 AND f.kind = 'track'
           ORDER BY m.position, t.position"#,
        holding_id,
        found_album_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let track_counts: BTreeMap<i64, i64> = sqlx::query!(
        r#"SELECT t.medium_id, count(*) AS "count!" FROM tracks t JOIN media m ON m.id = t.medium_id
           WHERE m.release_id = $1 GROUP BY t.medium_id"#,
        holding.release_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| (row.medium_id, row.count))
    .collect();
    let mut by_medium: BTreeMap<(i16, i64), Vec<_>> = BTreeMap::new();
    for file in files {
        by_medium
            .entry((file.medium, file.medium_id))
            .or_default()
            .push(file);
    }
    let media_count = by_medium.len();
    let mut checks = Vec::new();
    for ((_, medium_id), files) in by_medium {
        let lossless = files.iter().all(|file| {
            file.lossless && matches!(file.audio_format.as_deref(), Some("flac" | "mp4"))
        });
        if !lossless || track_counts.get(&medium_id) != Some(&(files.len() as i64)) {
            continue;
        }
        let folder = |path: &str| {
            path.rsplit_once('/')
                .map_or("", |(folder, _)| folder)
                .to_owned()
        };
        let tracks_folder = folder(&files[0].path);
        let disc_ids: Vec<String> = sqlx::query_scalar!(
            "SELECT disc_id FROM medium_disc_ids WHERE medium_id = $1",
            medium_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let usable = |log: &&FoundLog| !log.log.range && log.log.toc.is_some();
        let log = logs
            .iter()
            .filter(usable)
            .find(|log| folder(&log.path) == tracks_folder)
            .or_else(|| {
                let with_toc: Vec<&FoundLog> = logs.iter().filter(usable).collect();
                (media_count == 1 && with_toc.len() == 1).then(|| with_toc[0])
            })
            .or_else(|| {
                logs.iter()
                    .filter(usable)
                    .find(|log| log.disc_id.as_ref().is_some_and(|id| disc_ids.contains(id)))
            })
            .cloned();
        let log_text = match &log {
            Some(log) => sqlx::query_scalar!(
                "SELECT text FROM found_album_files WHERE found_album_id = $1 AND path = $2",
                found_album_id,
                log.path
            )
            .fetch_optional(&mut *tx)
            .await?
            .flatten(),
            None => None,
        };
        let disc_id = match (album.copy_id, album.physical) {
            (Some(copy_id), Some(true)) => {
                sqlx::query_scalar!(
                    "SELECT id FROM discs WHERE copy_id = $1 AND medium_id = $2",
                    copy_id,
                    medium_id
                )
                .fetch_optional(&mut *tx)
                .await?
            }
            _ => None,
        };
        let mut read = Vec::with_capacity(files.len());
        for file in &files {
            read.push(FileToRead {
                path: format!("{}/{}", library.root_path.trim_end_matches('/'), file.path),
                expect: Expect::Sha256(Sha256::from_hex(&file.sha256).ok_or_else(|| {
                    ApiError::Internal(anyhow::anyhow!("a stored SHA-256 {}", file.sha256))
                })?),
            });
        }
        checks.push(ToCheck {
            medium_id,
            disc_id,
            log,
            log_text,
            file_ids: files.iter().map(|file| file.id).collect(),
            files: read,
        });
    }
    if checks.is_empty() {
        return Ok(None);
    }
    let operations = checks
        .iter()
        .map(|check| Operation::CheckRip {
            files: check.files.clone(),
            toc: check.log.as_ref().and_then(|log| log.log.toc.clone()),
        })
        .collect();
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::HoldingRipCheck,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by: None,
        },
        true,
    )
    .await?;
    for (operation, check) in checks.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO rip_checks (job_id, operation, holding_id, medium_id, disc_id, log_path,
                                     log, log_claim, file_ids)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
            change.job_id,
            operation as i32,
            holding_id,
            check.medium_id,
            check.disc_id,
            check.log.as_ref().map(|log| log.path.clone()),
            check.log_text,
            check.log.as_ref().map(|log| Json(&log.log)) as _,
            &check.file_ids,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        media = checks.len(),
        "planned checking a Holding's files for Imported Rips"
    );
    state.events.publish(change.event());
    holdings::nudge(state, library.agent_id);
    Ok(Some(change.job_id))
}

/// Check the Holding `holding_id`'s files again, as confirming did.
/// `NotFound` without it; `Conflict` when no Scan found it, or nothing of
/// it can be checked.
pub async fn plan_again(state: &AppState, holding_id: i64) -> Result<i64, ApiError> {
    sqlx::query_scalar!("SELECT id FROM holdings WHERE id = $1", holding_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;
    following::refuse_change_of_holding(&mut *state.db.acquire().await?, holding_id).await?;
    let found_album_id = sqlx::query_scalar!(
        "SELECT id FROM found_albums WHERE holding_id = $1 ORDER BY id DESC LIMIT 1",
        holding_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict(format!(
            "Holding {holding_id} wasn't found by a Scan: its Rips are the ones it was \
             finished from"
        ))
    })?;
    plan(state, holding_id, found_album_id)
        .await?
        .ok_or_else(|| {
            ApiError::Conflict(format!(
                "none of Holding {holding_id}'s Media has lossless files of every Track to check"
            ))
        })
}

/// The check job `job_id` has ended (in `tx`, which holds it locked): each
/// Medium it checked becomes an Imported Rip, and each it couldn't says
/// why. Each is settled once.
pub(crate) async fn job_ended(tx: &mut PgConnection, job_id: i64) -> Result<(), ApiError> {
    let rows = sqlx::query!(
        r#"SELECT operation, holding_id, medium_id, disc_id, log, log_claim AS "log_claim: Json<RipLog>",
                  file_ids
           FROM rip_checks WHERE job_id = $1 AND rip_id IS NULL AND note IS NULL
           ORDER BY operation"#,
        job_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let error = sqlx::query_scalar!("SELECT error FROM jobs WHERE id = $1", job_id)
        .fetch_one(&mut *tx)
        .await?;
    for row in rows {
        let outcome = sqlx::query_scalar!(
            r#"SELECT outcome AS "outcome: Json<OperationOutcome>" FROM job_results
               WHERE job_id = $1 AND operation = $2"#,
            job_id,
            row.operation
        )
        .fetch_optional(&mut *tx)
        .await?
        .map(|outcome| outcome.0);
        let note = match outcome {
            Some(OperationOutcome::Done {
                rip_check: Some(check),
                ..
            }) => {
                let claim = row.log_claim.map(|claim| claim.0);
                let rip_id = record(
                    tx,
                    row.medium_id,
                    row.disc_id,
                    row.holding_id,
                    row.log.as_deref(),
                    claim.as_ref(),
                    &check,
                )
                .await?;
                sqlx::query!(
                    "UPDATE library_files SET rip_id = $2, updated_at = now()
                     WHERE id = ANY($1) AND holding_id = $3",
                    &row.file_ids,
                    rip_id,
                    row.holding_id,
                )
                .execute(&mut *tx)
                .await?;
                sqlx::query!(
                    "UPDATE rip_checks SET rip_id = $3 WHERE job_id = $1 AND operation = $2",
                    job_id,
                    row.operation,
                    rip_id
                )
                .execute(&mut *tx)
                .await?;
                continue;
            }
            Some(OperationOutcome::Done { note, .. }) => {
                note.unwrap_or_else(|| "not verified".to_owned())
            }
            Some(outcome) => format!(
                "the check wasn't done: {}",
                outcome.message().unwrap_or("it failed")
            ),
            None => format!(
                "the check didn't run{}",
                error
                    .as_deref()
                    .map(|error| format!(": {error}"))
                    .unwrap_or_default()
            ),
        };
        sqlx::query!(
            "UPDATE rip_checks SET note = $3 WHERE job_id = $1 AND operation = $2",
            job_id,
            row.operation,
            jobs::bounded(&note)
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Store the Imported Rip of the Medium `medium_id` that `check` is of.
async fn record(
    tx: &mut PgConnection,
    medium_id: i64,
    disc_id: Option<i64>,
    holding_id: Option<i64>,
    log: Option<&str>,
    claim: Option<&RipLog>,
    check: &RipCheck,
) -> Result<i64, ApiError> {
    let (files_as_ripped, clean) = compare(claim, check);
    let mut verification = check.verification.clone();
    for (track, clean) in verification.tracks.iter_mut().zip(&clean) {
        track.clean = *clean;
    }
    verification.judge();
    // The Disc must still be of the Medium (a Release edit could have
    // moved neither, but check).
    let disc_id = match disc_id {
        Some(disc_id) => {
            sqlx::query_scalar!(
                "SELECT id FROM discs WHERE id = $1 AND medium_id = $2 FOR KEY SHARE",
                disc_id,
                medium_id
            )
            .fetch_optional(&mut *tx)
            .await?
        }
        None => None,
    };
    let engine = claim.and_then(|claim| {
        let engine = claim.engine?.name();
        Some(match &claim.engine_version {
            Some(version) => format!("{engine} {version}"),
            None => engine.to_owned(),
        })
    });
    let rip_id = sqlx::query_scalar!(
        r#"INSERT INTO rips (medium_id, disc_id, origin, drive_vendor, read_offset, verdict,
                             verification, log, engine, log_claim, files_as_ripped, holding_id)
           VALUES ($1, $2, 'imported', $3, $4, $5, $6, $7, $8, $9, $10, $11)
           RETURNING id"#,
        medium_id,
        disc_id,
        claim.and_then(|claim| claim.drive.clone()),
        claim.and_then(|claim| claim.read_offset),
        DbVerdict::from(verification.verdict) as DbVerdict,
        Json(&verification) as _,
        log.unwrap_or_default(),
        engine,
        claim.map(Json) as _,
        Json(&files_as_ripped) as _,
        holding_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    tracing::info!(
        rip = rip_id,
        medium = medium_id,
        disc = disc_id,
        verdict = ?verification.verdict,
        files_match = files_as_ripped.all_match,
        "recorded an Imported Rip"
    );
    Ok(rip_id)
}

/// After a check job ended: tell browsers about the Rips it made and the
/// Holding they are of.
pub fn after_job(state: &AppState, change: jobs::Change) {
    if change.kind != JobKind::HoldingRipCheck || !change.state.is_finished() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let Ok(rows) = sqlx::query!(
            r#"SELECT c.rip_id, r.verdict AS "verdict?: DbVerdict", h.release_id AS "release_id?",
                      h.media_library_id AS "media_library_id?", d.id AS "disc_id?",
                      d.copy_id AS "copy_id?", k.collection_id AS "collection_id?"
               FROM rip_checks c
               LEFT JOIN rips r ON r.id = c.rip_id
               LEFT JOIN holdings h ON h.id = c.holding_id
               LEFT JOIN discs d ON d.id = r.disc_id
               LEFT JOIN copies k ON k.id = d.copy_id
               WHERE c.job_id = $1"#,
            change.job_id
        )
        .fetch_all(&state.db)
        .await
        else {
            return;
        };
        for row in &rows {
            if let (
                Some(rip_id),
                Some(verdict),
                Some(disc_id),
                Some(copy_id),
                Some(collection_id),
                Some(release_id),
            ) = (
                row.rip_id,
                row.verdict,
                row.disc_id,
                row.copy_id,
                row.collection_id,
                row.release_id,
            ) {
                state.events.publish(LiveEvent::RipRecorded {
                    rip_id,
                    disc_id,
                    copy_id,
                    collection_id,
                    release_id,
                    verdict: verdict.into(),
                });
            }
        }
        if let Some(row) = rows.first()
            && let (Some(release_id), Some(media_library_id)) =
                (row.release_id, row.media_library_id)
        {
            state.events.publish(LiveEvent::HoldingsChanged {
                release_id,
                media_library_id,
            });
        }
    });
}

/// How checking a Holding's Medium went: the latest check of each.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingRipCheck {
    pub medium_id: i64,
    /// The check's job.
    pub job_id: i64,
    /// Waiting for its job.
    pub pending: bool,
    /// The Imported Rip it made, and its Verdict.
    pub rip_id: Option<i64>,
    pub verdict: Option<Verdict>,
    /// Whether every file is what its log says was extracted; `null`
    /// without a Rip.
    pub files_as_ripped: Option<bool>,
    /// The log it went by, relative to the root.
    pub log_path: Option<String>,
    /// Why there is no Rip: "not verified: …", or the check failed.
    pub note: Option<String>,
}

/// The latest check of each Medium of the Holdings `ids`.
pub async fn of_holdings(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<Vec<(i64, HoldingRipCheck)>> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (c.holding_id, c.medium_id)
                  c.holding_id AS "holding_id!", c.medium_id, c.job_id, c.rip_id, c.log_path,
                  c.note, j.state IN ('planned', 'queued', 'running') AS "pending!",
                  r.verdict AS "verdict?: DbVerdict",
                  (r.files_as_ripped ->> 'all_match')::boolean AS files_as_ripped
           FROM rip_checks c JOIN jobs j ON j.id = c.job_id
           LEFT JOIN rips r ON r.id = c.rip_id
           WHERE c.holding_id = ANY($1)
           ORDER BY c.holding_id, c.medium_id, c.job_id DESC"#,
        ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.holding_id,
                HoldingRipCheck {
                    medium_id: row.medium_id,
                    job_id: row.job_id,
                    pending: row.pending,
                    rip_id: row.rip_id,
                    verdict: row.verdict.map(Into::into),
                    files_as_ripped: row.files_as_ripped,
                    log_path: row.log_path,
                    note: row.note,
                },
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use discurator_protocol::{
        CheckedTrack, DiscToc, Lookup, RipVerification, TrackChecksums, TrackMatch,
        TrackVerification,
    };

    use super::*;
    use crate::scans::logs::LogTrack;

    fn check(crcs: &[u32]) -> RipCheck {
        RipCheck {
            toc: DiscToc {
                tracks: Vec::new(),
                lead_out: 0,
            },
            tracks: crcs
                .iter()
                .enumerate()
                .map(|(index, crc)| CheckedTrack {
                    number: index as u8 + 1,
                    samples: 588,
                    crc32: *crc,
                    crc32_skip_zero: crc ^ 1,
                })
                .collect(),
            verification: RipVerification {
                verdict: Verdict::Suspect,
                accuraterip: Lookup::NotFound,
                ctdb: Lookup::NotFound,
                tracks: crcs
                    .iter()
                    .enumerate()
                    .map(|(index, _)| TrackVerification {
                        number: index as u8 + 1,
                        verdict: Verdict::Suspect,
                        checksums: TrackChecksums {
                            accuraterip_v1: 0,
                            accuraterip_v2: 0,
                            ctdb: 0,
                        },
                        clean: false,
                        accuraterip: TrackMatch::Absent,
                        ctdb: TrackMatch::Absent,
                    })
                    .collect(),
            },
        }
    }

    fn log(tracks: &[(Option<u32>, Option<u32>, bool)]) -> RipLog {
        RipLog {
            tracks: tracks
                .iter()
                .enumerate()
                .map(|(index, (test, copy, errors))| LogTrack {
                    number: index as u8 + 1,
                    test_crc: *test,
                    copy_crc: *copy,
                    errors: *errors,
                    ..LogTrack::default()
                })
                .collect(),
            ..RipLog::default()
        }
    }

    #[test]
    fn files_match_their_log_and_are_clean_only_when_test_and_copy_agree() {
        let check = check(&[1, 2, 3, 4]);
        let claim = log(&[
            (Some(1), Some(1), false),
            (Some(9), Some(2), false),
            (Some(3), Some(3), true),
            (Some(4 ^ 1), Some(4 ^ 1), false),
        ]);
        let (files, clean) = compare(Some(&claim), &check);
        let results: Vec<AsRipped> = files.tracks.iter().map(|t| t.result).collect();
        assert_eq!(
            results,
            [
                AsRipped::Matches,
                AsRipped::Matches,
                AsRipped::Matches,
                AsRipped::MatchesSkippingZero
            ]
        );
        assert!(files.all_match && files.why.is_none());
        assert_eq!(clean, [true, false, false, true], "test ≠ copy, errors");
        assert_eq!(files.tracks[0].file_crc, "00000001");
    }

    #[test]
    fn a_tampered_log_or_none_is_said_so() {
        let check = check(&[1, 2]);
        let (files, clean) = compare(
            Some(&log(&[
                (Some(1), Some(1), false),
                (Some(7), Some(7), false),
            ])),
            &check,
        );
        assert_eq!(files.tracks[1].result, AsRipped::Differs);
        assert!(!files.all_match && files.why.is_some());
        assert_eq!(clean, [true, false]);
        let (files, clean) = compare(None, &check);
        assert!(files.tracks.iter().all(|t| t.result == AsRipped::NotInLog));
        assert!(!files.all_match && files.why.is_none());
        assert_eq!(clean, [false, false]);
    }

    #[test]
    fn the_verdict_follows_the_rule_for_any_rip() {
        // Neither database has the disc: Secure needs every track clean.
        let mut check = check(&[1]);
        let (_, clean) = compare(Some(&log(&[(Some(1), Some(1), false)])), &check);
        let verification = &mut check.verification;
        verification.tracks[0].clean = clean[0];
        verification.judge();
        assert_eq!(verification.verdict, Verdict::Secure);
        verification.tracks[0].clean = false;
        verification.judge();
        assert_eq!(verification.verdict, Verdict::Suspect);
        // A file with no log, or a copy-only one, isn't clean: one matching
        // rip doesn't confirm it against the other database (#1357).
        verification.accuraterip = Lookup::Found;
        verification.ctdb = Lookup::Found;
        verification.tracks[0].accuraterip = TrackMatch::Mismatched;
        verification.tracks[0].ctdb = TrackMatch::Matched {
            confidence: 1,
            offset: 0,
        };
        verification.judge();
        assert_eq!(verification.verdict, Verdict::Suspect);
        verification.tracks[0].clean = true;
        verification.judge();
        assert_eq!(verification.verdict, Verdict::Accurate);
    }
}
