//! Settling a job cut off by an Agent that stopped (#211): a crash, a
//! SIGKILL, the OOM killer, a power cut. Its progress the server hadn't
//! heard was only in its memory, so the job stays `cut_off`, and the file
//! the operation it was in touched keeps its row as before. For a finish,
//! that can leave a file moved into a Holding that the server thinks is
//! still staged, which no plan can get past.
//!
//! - **When.** An Agent sends what it hadn't confirmed before it asks for a
//!   job ([`super::late`]), so a job still cut off when it asks will hear
//!   nothing more. [`plan_checks`] runs then, in [`super::take`].
//! - **The check** is a `settle_cut_off` job of `hash` operations, handed
//!   out before any other: of the paths of the operation the job was in,
//!   its first without a result ([`probes`]). `cut_off_checks` says which.
//!   An operation that changes no file the server keeps (`mkdir`, `rmdir`,
//!   `hash`, `measure_loudness`) has nothing to check, so the check looks
//!   at the first after it that has ([`to_check`]): the Agent carries them
//!   out in order, so if that one was done, so were they. If it wasn't, or
//!   none is left, they may or may not have been, and nothing more is
//!   recorded: a retry carries them out again.
//! - **The folders it emptied** ([`clearing`]): when the first operations
//!   without a result are `rmdir`s, the one before them was carried out, so
//!   the check carries them out itself before it looks at anything, and what
//!   it did is their outcome. Otherwise the folders could stay for good:
//!   with its files in place, the Holding has nothing left to plan (#1243).
//!   Not for a Mirror's own jobs: it plans its folders again.
//! - **What it found** ([`finding`]), once the check succeeded, is recorded
//!   as that operation's outcome, as if the Agent had reported it late
//!   ([`super::settle_operation`]):
//!   - a move or trash whose file is at `to` and not at `from` was done;
//!     one whose file is still at `from` wasn't;
//!   - a write in place with the old hashes wasn't done; one with new
//!     hashes and the same audio was (a sidecar: its content's hash);
//!   - a `remove` whose path is gone was done;
//!   - a Mirror's copy that is in place was done; with the file it replaces
//!     still there it wasn't, but that one may be in the trash already, which
//!     is recorded so that it is emptied in its time;
//!   - anything else is a file changed outside Discurator. It is logged,
//!     not guessed at: the rows stay as they were, and the job isn't cut
//!     off any more.
//!
//!   The files' rows follow ([`crate::holdings::job_ended`]). A done
//!   operation that wasn't the last leaves the job cut off, since the Agent
//!   may have gone on: the next `take_job` checks the one after it.
//! - **A check that doesn't succeed** (the Agent stopped again) is planned
//!   again when the Agent next asks. One the Agent refused or failed isn't:
//!   the job stays cut off, for someone to retry ([`super::retry`], which
//!   waits while a check is pending).

use discurator_protocol::{Expect, FileHashes, Operation, OperationOutcome, Replaced, Sha256};
use sha2::Digest;
use sqlx::{PgConnection, PgPool, types::Json};

use super::{Change, JobKind, JobState, LogLevel, NewJob, create_in, end::Ended, lock, log};
use crate::error::ApiError;

/// How a check's findings are logged.
const HOW: &str = "found by a check of the disk after the Agent stopped";

/// How what a check did itself is logged.
const CLEARED: &str = "carried out by a check of the disk after the Agent stopped";

/// The paths a check of `operation` hashes, in order. None for an
/// operation that changes no file the server keeps.
pub fn probes(operation: &Operation) -> Vec<&str> {
    match operation {
        Operation::Move { from, to, .. } => vec![from, to],
        Operation::Trash { path, to, .. } => vec![path, to],
        Operation::WriteTags { path, .. }
        | Operation::EmbedCover { path, .. }
        | Operation::WriteSidecar { path, .. }
        | Operation::Remove { path } => vec![path],
        Operation::PlaceCopy { to, replaces, .. } => std::iter::once(to.as_str())
            .chain(replaces.as_ref().and_then(|replaced| replaced.keep.as_deref()))
            .collect(),
        Operation::Download { to, replaces, .. } => std::iter::once(to.as_str())
            .chain(replaces.as_ref().and_then(|replaced| replaced.keep.as_deref()))
            .collect(),
        Operation::Mkdir { .. }
        | Operation::Rmdir { .. }
        | Operation::Hash { .. }
        | Operation::Survey { .. }
        // A Transfer's: it plans them again, and each finds what an earlier
        // one did (`transfers`).
        | Operation::Copy { .. }
        | Operation::Upload { .. }
        | Operation::ClearSpool { .. }
        | Operation::DiscardPart { .. }
        | Operation::MeasureLoudness { .. }
        | Operation::Scan { .. }
        | Operation::CheckRip { .. }
        | Operation::Unknown => Vec::new(),
    }
}

/// The operation a check of a job cut off in `operations[from]` looks at,
/// and its index: the first from there on with [`probes`]. Those before it
/// change no file the server keeps, and the Agent carries operations out in
/// order, so they were done if it was. None when no operation left has any.
/// A fetch is looked at only when it is a Mirror's (`kind`), which may have
/// replaced a file: another Transfer plans its own again, which finds what an
/// earlier one did (`transfers`).
pub fn to_check(operations: &[Operation], from: u32, kind: JobKind) -> Option<(u32, &Operation)> {
    let own = crate::following::work::is_own_job(kind);
    operations
        .iter()
        .enumerate()
        .skip(from as usize)
        .find(|(_, operation)| {
            !probes(operation).is_empty()
                && (own || !matches!(operation, Operation::Download { .. }))
        })
        .map(|(index, operation)| (index as u32, operation))
}

/// The `rmdir`s a check of a job cut off in `operations[from]` carries out:
/// those from there on, up to the first operation that isn't one. The Agent
/// was at them, since the operation before was done.
pub fn clearing(operations: &[Operation], from: u32, kind: JobKind) -> &[Operation] {
    let left = &operations[(from as usize).min(operations.len())..];
    if from == 0 || crate::following::work::is_own_job(kind) {
        return &[];
    }
    &left[..rmdirs(left)]
}

/// How many `rmdir`s `operations` begins with.
fn rmdirs(operations: &[Operation]) -> usize {
    operations
        .iter()
        .take_while(|operation| matches!(operation, Operation::Rmdir { .. }))
        .count()
}

/// The file an operation expects to find, as far as the server knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Expected {
    pub sha256: Sha256,
    /// Its audio, for a FLAC file whose audio hash is known.
    pub audio_sha256: Option<Sha256>,
}

/// What a check found an operation did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// It was carried out, leaving this file (none for a `remove`).
    Done(Option<FileHashes>),
    /// It wasn't: what it would have changed is as it was. Why, for the
    /// log.
    NotDone(String),
    /// Neither: something changed outside Discurator. What, for the log.
    Changed(String),
}

/// What `found` at the [`probes`] of `operation` (`None`: no file there)
/// says it did, given the file it expected (`None`: not known).
pub fn finding(
    operation: &Operation,
    expected: Option<Expected>,
    found: &[Option<FileHashes>],
) -> Finding {
    let is = |file: &Option<FileHashes>, expected: Option<Expected>| match (file, expected) {
        (Some(file), Some(expected)) => file.sha256 == expected.sha256,
        _ => false,
    };
    match (operation, found) {
        (Operation::Move { from, to, .. }, [at_from, at_to])
        | (Operation::Trash { path: from, to, .. }, [at_from, at_to]) => {
            if is(at_from, expected) {
                Finding::NotDone(format!("{from} is still there, as it was"))
            } else if at_from.is_none() && is(at_to, expected) {
                Finding::Done(at_to.clone())
            } else {
                Finding::Changed(format!(
                    "neither {from} nor {to} is the file it moves, as the server knows it"
                ))
            }
        }
        (Operation::WriteTags { path, .. } | Operation::EmbedCover { path, .. }, [at_path]) => {
            match (at_path, expected) {
                (Some(file), Some(expected)) if file.sha256 == expected.sha256 => {
                    Finding::NotDone(format!("{path} is as it was"))
                }
                (
                    Some(file),
                    Some(Expected {
                        audio_sha256: Some(audio),
                        ..
                    }),
                ) if file.audio_sha256 == Some(audio) => Finding::Done(Some(file.clone())),
                (Some(_), _) => Finding::Changed(format!(
                    "{path} is neither as it was nor the same audio rewritten"
                )),
                (None, _) => Finding::Changed(format!("{path} is missing")),
            }
        }
        (
            Operation::WriteSidecar {
                path,
                content,
                replaces,
            },
            [at_path],
        ) => {
            let written = Sha256(sha2::Sha256::digest(content.bytes()).into());
            match (at_path, replaces) {
                (Some(file), _) if file.sha256 == written => Finding::Done(Some(file.clone())),
                (None, None) => Finding::NotDone(format!("nothing is at {path} yet")),
                (Some(_), Some(_)) if is(at_path, expected) => {
                    Finding::NotDone(format!("{path} is as it was"))
                }
                _ => Finding::Changed(format!(
                    "{path} is neither what it replaces nor what it writes"
                )),
            }
        }
        (
            Operation::PlaceCopy {
                to,
                expect: Expect::Sha256(copied),
                replaces,
                ..
            },
            [at_to, ..],
        )
        | (
            Operation::Download {
                to,
                sha256: copied,
                replaces,
                ..
            },
            [at_to, ..],
        ) => match at_to {
            Some(file) if file.sha256 == *copied => Finding::Done(Some(file.clone())),
            None => Finding::NotDone(format!("nothing is at {to}")),
            Some(file)
                if replaces
                    .as_ref()
                    .is_some_and(|replaced| replaced.expect == Expect::Sha256(file.sha256)) =>
            {
                Finding::NotDone(format!("{to} is as it was"))
            }
            Some(_) => Finding::Changed(format!(
                "{to} is neither what it replaces nor what it copies"
            )),
        },
        (Operation::Remove { path }, [at_path]) => match at_path {
            None => Finding::Done(None),
            Some(_) => Finding::NotDone(format!("{path} is still there")),
        },
        _ => Finding::Changed("the check doesn't answer for this operation".to_owned()),
    }
}

/// What `operation` expects: the `Expect` it carries.
fn expectation(operation: &Operation) -> Option<&Expect> {
    match operation {
        Operation::Move { expect, .. }
        | Operation::Trash { expect, .. }
        | Operation::WriteTags { expect, .. }
        | Operation::EmbedCover { expect, .. } => Some(expect),
        Operation::WriteSidecar { replaces, .. } => replaces.as_ref(),
        _ => None,
    }
}

/// Plan a check of each of the Agent `agent_id`'s jobs that are cut off,
/// queued for [`super::take`] to hand out first. Those whose operation
/// needs none are settled here, and returned, to be published.
pub(super) async fn plan_checks(db: &PgPool, agent_id: i64) -> Result<Vec<Change>, ApiError> {
    let candidates = sqlx::query_scalar!(
        r#"SELECT j.id FROM jobs j
           WHERE j.agent_id = $1 AND j.cut_off AND j.kind <> 'settle_cut_off'
             AND NOT EXISTS (
                 SELECT 1 FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
                 WHERE c.job_id = j.id
                   AND (k.state IN ('planned', 'queued', 'running')
                        OR (k.state IN ('failed', 'cancelled') AND NOT k.cut_off)))
           ORDER BY j.id"#,
        agent_id
    )
    .fetch_all(db)
    .await?;
    let mut settled = Vec::new();
    for job_id in candidates {
        let mut tx = db.begin().await?;
        let job = lock(&mut tx, job_id).await?;
        // Looked at again with the job locked: another connection of the
        // Agent may have planned its check meanwhile.
        let row = sqlx::query!(
            r#"SELECT j.cut_off, j.media_library_id, j.root_path,
                      j.operations AS "operations: Json<Vec<Operation>>",
                      (SELECT count(*) FROM job_results r WHERE r.job_id = j.id) AS "reported!",
                      l.agent_id = j.agent_id AND l.root_path = j.root_path AS "same_library",
                      EXISTS (SELECT 1 FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
                              WHERE c.job_id = j.id
                                AND k.state IN ('planned', 'queued', 'running')) AS "pending!"
               FROM jobs j LEFT JOIN media_libraries l ON l.id = j.media_library_id
               WHERE j.id = $1"#,
            job_id
        )
        .fetch_one(&mut *tx)
        .await?;
        let (true, false, Some(true), Some(library_id), Some(root_path)) = (
            row.cut_off,
            row.pending,
            row.same_library,
            row.media_library_id,
            row.root_path,
        ) else {
            // Its library has moved, or it is being checked: nothing to do.
            continue;
        };
        let operation = row.reported as u32;
        let clearing = clearing(&row.operations.0, operation, job.kind);
        let checked = to_check(&row.operations.0, operation, job.kind);
        if clearing.is_empty() && checked.is_none() {
            sqlx::query!(
                "UPDATE jobs SET cut_off = false, updated_at = now() WHERE id = $1",
                job_id
            )
            .execute(&mut *tx)
            .await?;
            log(
                &mut tx,
                job_id,
                LogLevel::Info,
                &format!(
                    "operations from {operation} on may or may not have been carried out, but \
                     change no file the server keeps, so there is nothing to check: a retry \
                     carries them out again"
                ),
            )
            .await?;
            tx.commit().await?;
            settled.push(job);
            continue;
        }
        let looking = checked
            .iter()
            .flat_map(|(_, checked)| probes(checked))
            .map(|path| Operation::Hash {
                path: path.to_owned(),
            });
        let operations = clearing.iter().cloned().chain(looking).collect();
        let check = match create_in(
            &mut tx,
            NewJob {
                kind: JobKind::SettleCutOff,
                agent_id,
                media_library_id: library_id,
                root_path,
                operations,
                created_by: None,
            },
            true,
        )
        .await
        {
            Ok(check) => check,
            Err(error) => {
                tracing::warn!(
                    job = job_id,
                    error = &error as &dyn std::error::Error,
                    "couldn't plan checking the disk for a job cut off"
                );
                continue;
            }
        };
        sqlx::query!(
            "INSERT INTO cut_off_checks (check_job_id, job_id, operation) VALUES ($1, $2, $3)",
            check.job_id,
            job_id,
            operation as i32
        )
        .execute(&mut *tx)
        .await?;
        log(
            &mut tx,
            job_id,
            LogLevel::Info,
            &format!(
                "the Agent stopped without saying what operation {operation} did: Job {} checks \
                 the disk",
                check.job_id
            ),
        )
        .await?;
        log(
            &mut tx,
            check.job_id,
            LogLevel::Info,
            &format!("checks what operation {operation} of Job {job_id} did"),
        )
        .await?;
        tx.commit().await?;
        tracing::info!(
            job = job_id,
            check = check.job_id,
            operation,
            "planned checking the disk for a job cut off by an Agent that stopped"
        );
    }
    Ok(settled)
}

/// The job a `settle_cut_off` job checks, if `check_id` is one.
pub async fn checked(db: &PgPool, check_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT job_id FROM cut_off_checks WHERE check_job_id = $1",
        check_id
    )
    .fetch_optional(db)
    .await
}

/// The check `check_id` (a `settle_cut_off` job) has ended, in `tx`, which
/// holds it locked: if it succeeded, settle the operation of the job it
/// checks by what it found. Nothing, if that job has been settled another
/// way since (a retry).
pub(crate) async fn settle(tx: &mut PgConnection, check_id: i64) -> Result<(), ApiError> {
    let Some(check) = sqlx::query!(
        r#"SELECT c.job_id, c.operation, k.state AS "state: JobState",
                  k.operations AS "operations: Json<Vec<Operation>>"
           FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
           WHERE c.check_job_id = $1"#,
        check_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    if check.state != JobState::Succeeded {
        return Ok(());
    }
    let mut outcomes: Vec<OperationOutcome> = sqlx::query_scalar!(
        r#"SELECT outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1 ORDER BY operation"#,
        check_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|outcome| outcome.0)
    .collect();
    // By what the check was made of: one of an older server has none.
    let looked = outcomes.split_off(rmdirs(&check.operations.0).min(outcomes.len()));
    let cleared = outcomes;
    let found: Vec<Option<FileHashes>> = looked
        .into_iter()
        .map(|outcome| match outcome {
            OperationOutcome::Done { file, .. } => file,
            _ => None,
        })
        .collect();
    let mut job = lock(tx, check.job_id).await?;
    let row = sqlx::query!(
        r#"SELECT j.cut_off, j.media_library_id, j.root_path,
                  j.operations AS "operations: Json<Vec<Operation>>",
                  (SELECT count(*) FROM job_results r WHERE r.job_id = j.id) AS "reported!"
           FROM jobs j WHERE j.id = $1"#,
        check.job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut operation = check.operation as u32;
    if !row.cut_off || row.reported != i64::from(operation) {
        log(
            tx,
            check_id,
            LogLevel::Info,
            &format!("Job {} was settled another way meanwhile", check.job_id),
        )
        .await?;
        return Ok(());
    }
    for outcome in &cleared {
        // A job whose end failed instead is failed, and settled.
        if super::settle_operation(tx, &job, operation, outcome, CLEARED).await? == Ended::Failed {
            return Ok(());
        }
        operation += 1;
        job = lock(tx, check.job_id).await?;
    }
    let Some((index, checked)) = to_check(&row.operations.0, operation, job.kind) else {
        return Ok(());
    };
    let expected = match expectation(checked) {
        Some(expect) => {
            expected(
                tx,
                check.job_id,
                row.media_library_id,
                row.root_path.as_deref(),
                checked,
                expect,
            )
            .await?
        }
        None => None,
    };
    // A Mirror's copy keeps the file it replaces in the trash first, and may
    // have stopped right after that.
    if let Operation::PlaceCopy {
        replaces: Some(Replaced {
            keep: Some(keep), ..
        }),
        ..
    }
    | Operation::Download {
        replaces: Some(Replaced {
            keep: Some(keep), ..
        }),
        ..
    } = checked
        && let [at_to, Some(kept)] = &found[..]
        && let (Some(library_id), Some(root)) = (row.media_library_id, &row.root_path)
        && at_to
            .as_ref()
            .is_some_and(|at_to| at_to.sha256 == kept.sha256)
        && let Some(keep) = keep.strip_prefix(&format!("{}/", root.trim_end_matches('/')))
    {
        crate::holdings::lock_library(tx, library_id).await?;
        let size = kept.size as i64;
        crate::holdings::files::trashed(tx, library_id, keep, size, check.job_id).await?;
    }
    match finding(checked, expected, &found) {
        Finding::Done(file) => {
            // Those before it, which change no file the server keeps, were
            // done before it was.
            // A job whose end failed instead is failed, and settled.
            for before in operation..index {
                let job = lock(tx, check.job_id).await?;
                let outcome = OperationOutcome::noted(format!("operation {index} after it was"));
                if super::settle_operation(tx, &job, before, &outcome, HOW).await? == Ended::Failed
                {
                    return Ok(());
                }
            }
            let job = lock(tx, check.job_id).await?;
            let outcome = OperationOutcome::done(file);
            let _ = super::settle_operation(tx, &job, index, &outcome, HOW).await?;
        }
        Finding::NotDone(why) if index == operation => {
            let outcome = OperationOutcome::Failed { message: why };
            let _ = super::settle_operation(tx, &job, operation, &outcome, HOW).await?;
        }
        Finding::NotDone(why) => {
            // Those before it may or may not have been carried out; they
            // change no file the server keeps, and a retry carries them out
            // again.
            no_longer_cut_off(tx, check.job_id).await?;
            let line = format!(
                "operations {operation} to {} may or may not have been carried out, and change \
                 no file the server keeps; operation {index} wasn't done: {why} ({HOW}). A retry \
                 carries them out again",
                index - 1
            );
            log(tx, check.job_id, LogLevel::Info, &line).await?;
        }
        Finding::Changed(what) => {
            no_longer_cut_off(tx, check.job_id).await?;
            let line = format!(
                "operation {index} can't be settled: {what}, so something changed it outside \
                 Discurator. The server doesn't guess: the files' rows are as they were (Job \
                 {check_id} checked)"
            );
            log(tx, check.job_id, LogLevel::Warning, &line).await?;
            log(tx, check_id, LogLevel::Warning, &line).await?;
        }
    }
    Ok(())
}

/// Nothing more is unknown about the job `job_id`.
async fn no_longer_cut_off(tx: &mut PgConnection, job_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE jobs SET cut_off = false, updated_at = now() WHERE id = $1",
        job_id
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// What the file `operation` (of the job `job_id`) reads is, as far as the
/// server knows: the hashes `expect` gives, or that an earlier operation
/// reported, with the audio hash from the same.
async fn expected(
    tx: &mut PgConnection,
    job_id: i64,
    library_id: Option<i64>,
    root: Option<&str>,
    operation: &Operation,
    expect: &Expect,
) -> Result<Option<Expected>, ApiError> {
    match *expect {
        Expect::WrittenBy(by) => {
            let outcome = sqlx::query_scalar!(
                r#"SELECT outcome AS "outcome: Json<OperationOutcome>"
                   FROM job_results WHERE job_id = $1 AND operation = $2"#,
                job_id,
                by as i32
            )
            .fetch_optional(&mut *tx)
            .await?;
            Ok(match outcome.map(|outcome| outcome.0) {
                Some(OperationOutcome::Done {
                    file: Some(file), ..
                }) => Some(Expected {
                    sha256: file.sha256,
                    audio_sha256: file.audio_sha256,
                }),
                _ => None,
            })
        }
        Expect::Sha256(sha256) => {
            // The row of the file it reads has the audio hash: it changed
            // nothing yet, as far as the server knows.
            let path = probes(operation).first().copied();
            let relative = root
                .map(|root| format!("{}/", root.trim_end_matches('/')))
                .and_then(|prefix| Some(path?.strip_prefix(&prefix)?.to_owned()));
            let audio = match (library_id, relative) {
                (Some(library_id), Some(path)) => sqlx::query_scalar!(
                    "SELECT audio_sha256 FROM library_files
                     WHERE media_library_id = $1 AND path = $2 AND sha256 = $3",
                    library_id,
                    path,
                    sha256.to_string()
                )
                .fetch_optional(&mut *tx)
                .await?
                .flatten()
                .and_then(|audio| Sha256::from_hex(&audio)),
                _ => None,
            };
            Ok(Some(Expected {
                sha256,
                audio_sha256: audio,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use discurator_protocol::FileContent;

    use super::*;

    fn sha(byte: u8) -> Sha256 {
        Sha256([byte; 32])
    }

    fn file(sha256: u8, audio: Option<u8>) -> Option<FileHashes> {
        Some(FileHashes {
            size: 10,
            sha256: sha(sha256),
            audio_sha256: audio.map(sha),
            format: None,
            audio_bytes: None,
        })
    }

    fn expected(sha256: u8, audio: Option<u8>) -> Option<Expected> {
        Some(Expected {
            sha256: sha(sha256),
            audio_sha256: audio.map(sha),
        })
    }

    fn not_done(finding: Finding) -> bool {
        matches!(finding, Finding::NotDone(_))
    }

    fn changed(finding: Finding) -> bool {
        matches!(finding, Finding::Changed(_))
    }

    #[test]
    fn a_move_was_done_when_its_file_is_at_to_and_not_at_from() {
        let moving = Operation::Move {
            from: "/m/a".to_owned(),
            to: "/m/b".to_owned(),
            expect: Expect::Sha256(sha(1)),
        };
        assert_eq!(probes(&moving), ["/m/a", "/m/b"]);
        let at = expected(1, None);
        assert_eq!(
            finding(&moving, at, &[None, file(1, None)]),
            Finding::Done(file(1, None))
        );
        assert!(not_done(finding(&moving, at, &[file(1, None), None])));
        // Refused for something in the way: still not done.
        assert!(not_done(finding(
            &moving,
            at,
            &[file(1, None), file(2, None)]
        )));
        assert!(changed(finding(&moving, at, &[None, None])));
        assert!(changed(finding(&moving, at, &[None, file(2, None)])));
        assert!(changed(finding(&moving, None, &[None, file(1, None)])));
        let trashing = Operation::Trash {
            path: "/m/a".to_owned(),
            to: "/m/.discurator-trash/1/a".to_owned(),
            expect: Expect::WrittenBy(0),
        };
        assert_eq!(
            finding(&trashing, at, &[None, file(1, None)]),
            Finding::Done(file(1, None))
        );
    }

    #[test]
    fn a_write_in_place_was_done_when_its_file_has_new_hashes_and_the_same_audio() {
        let tagging = Operation::WriteTags {
            path: "/m/a.flac".to_owned(),
            expect: Expect::Sha256(sha(1)),
            set: Vec::new(),
            remove: Vec::new(),
        };
        assert_eq!(probes(&tagging), ["/m/a.flac"]);
        let at = expected(1, Some(9));
        assert!(not_done(finding(&tagging, at, &[file(1, Some(9))])));
        assert_eq!(
            finding(&tagging, at, &[file(2, Some(9))]),
            Finding::Done(file(2, Some(9)))
        );
        assert!(changed(finding(&tagging, at, &[file(2, Some(8))])));
        assert!(changed(finding(&tagging, at, &[None])));
        // Without the audio hash, new hashes can't be told from an edit.
        assert!(changed(finding(
            &tagging,
            expected(1, None),
            &[file(2, Some(9))]
        )));
    }

    #[test]
    fn a_sidecar_was_written_when_its_path_has_its_content() {
        let content = FileContent::base64(b"cover".to_vec());
        let written = Sha256(sha2::Sha256::digest(b"cover").into());
        let new = Operation::WriteSidecar {
            path: "/m/cover.png".to_owned(),
            content: content.clone(),
            replaces: None,
        };
        let done = Some(FileHashes {
            size: 5,
            sha256: written,
            audio_sha256: None,
            format: None,
            audio_bytes: None,
        });
        assert_eq!(
            finding(&new, None, std::slice::from_ref(&done)),
            Finding::Done(done.clone())
        );
        assert!(not_done(finding(&new, None, &[None])));
        assert!(changed(finding(&new, None, &[file(2, None)])));
        let replacing = Operation::WriteSidecar {
            path: "/m/cover.png".to_owned(),
            content,
            replaces: Some(Expect::Sha256(sha(1))),
        };
        assert!(not_done(finding(
            &replacing,
            expected(1, None),
            &[file(1, None)]
        )));
        assert!(changed(finding(&replacing, expected(1, None), &[None])));
    }

    #[test]
    fn a_remove_was_done_when_its_path_is_gone_and_folders_need_no_check() {
        let removing = Operation::Remove {
            path: "/m/.discurator-trash/1".to_owned(),
        };
        assert_eq!(finding(&removing, None, &[None]), Finding::Done(None));
        assert!(not_done(finding(&removing, None, &[file(1, None)])));
        let mkdir = Operation::Mkdir {
            path: "/m/b".to_owned(),
        };
        let rmdir = Operation::Rmdir {
            path: "/m/a".to_owned(),
        };
        assert!(probes(&mkdir).is_empty());
        assert!(probes(&rmdir).is_empty());
        // A check of one of them looks at the first after it with a file.
        let operations = [mkdir, removing.clone(), rmdir];
        assert_eq!(
            to_check(&operations, 0, JobKind::Manual),
            Some((1, &removing))
        );
        assert_eq!(
            to_check(&operations, 1, JobKind::Manual),
            Some((1, &removing))
        );
        assert_eq!(to_check(&operations, 2, JobKind::Manual), None);
    }

    #[test]
    fn a_check_removes_only_the_folders_right_after_what_was_done() {
        let rmdir = |path: &str| Operation::Rmdir {
            path: path.to_owned(),
        };
        let removing = Operation::Remove {
            path: "/m/.discurator-trash/1".to_owned(),
        };
        let operations = [
            removing.clone(),
            rmdir("/m/a/b"),
            rmdir("/m/a"),
            removing,
            rmdir("/m/c"),
        ];
        let kind = JobKind::HoldingRename;
        assert_eq!(clearing(&operations, 1, kind), &operations[1..3]);
        assert_eq!(clearing(&operations, 2, kind), &operations[2..3]);
        assert_eq!(clearing(&operations, 4, kind), &operations[4..]);
        for from in [0, 3, 5, 9] {
            assert!(clearing(&operations, from, kind).is_empty(), "{from}");
        }
        // Nothing was done before the first, and a Mirror plans its own.
        assert!(clearing(&operations[1..], 0, kind).is_empty());
        assert!(clearing(&operations, 1, JobKind::MirrorHolding).is_empty());
    }
}
