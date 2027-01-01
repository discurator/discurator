//! Retrying a job that failed or was cancelled: a new job of the same kind,
//! in the same library, with the rest of its plan, from its first operation
//! that wasn't done (`retry_of` links the two). A job isn't resumed, since
//! the operation it was in may or may not have happened, but planning the
//! rest again is safe: every operation checks what it expects first, and
//! one that finds the disk otherwise is refused with nothing touched. A job
//! that went on past that operation (a verify, #1475) has done some of the
//! rest, which are read again.
//!
//! The rest is the same operations but for expectations of a file an
//! earlier operation left (`{"written_by": i}`): one before the restart
//! point becomes the `sha256` that operation reported, and one after it is
//! renumbered. A job's end is settled as the one it retries would have been
//! ([`crate::holdings::retried`] carries over what it was for).

use discurator_protocol::{Expect, Operation, OperationOutcome, Sha256};
use sqlx::{PgPool, types::Json};

use super::{Change, JobKind, JobState, LogLevel, NewJob, create_in, lock, log, name};
use crate::error::ApiError;

/// A retry just made, and what it is for, for telling browsers.
pub struct Retried {
    pub change: Change,
    /// From the job it retries: the Release and Rip whose files it changes,
    /// if it is one of a Holding's jobs.
    pub release_id: Option<i64>,
    pub rip_id: Option<i64>,
}

/// Retry the job `id` from its first operation that wasn't done, `queued`
/// at once with `queue`, otherwise `planned`. `online` says whether an Agent
/// is connected.
///
/// `Conflict` for a job that isn't failed or cancelled, was retried already
/// (retry the retry), stopped where writing would have changed a file's
/// audio (it would stop there again), had every operation done, lost its
/// library, would empty a trash folder that got files since, or expects a file an earlier operation left without saying
/// what it left; also for one cut off in the middle of an operation whose
/// Agent is offline, because the Agent says whether that operation happened
/// when it reconnects. `Unprocessable` for one whose library has moved
/// since, as for executing ([`super::refusal`]).
pub async fn retry(
    db: &PgPool,
    id: i64,
    created_by: Option<i64>,
    queue: bool,
    online: impl Fn(i64) -> bool,
) -> Result<Retried, ApiError> {
    let mut tx = db.begin().await?;
    let job = lock(&mut tx, id).await?;
    if !matches!(job.state, JobState::Failed | JobState::Cancelled) {
        return Err(ApiError::Conflict(format!(
            "only a failed or stopped Job can be retried, and Job {id} is {}",
            name(job.state)
        )));
    }
    let row = sqlx::query!(
        r#"SELECT root_path, cut_off, operations AS "operations: Json<Vec<Operation>>",
                  (SELECT r.id FROM jobs r WHERE r.retry_of = j.id) AS retried_by
           FROM jobs j WHERE id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(retry) = row.retried_by {
        return Err(ApiError::Conflict(format!(
            "Job {id} was retried already, as Job {retry}: retry that one"
        )));
    }
    if job.kind == JobKind::LibraryScan {
        return Err(ApiError::Conflict(format!(
            "Job {id} is a Scan's: start a new Scan of the Media library instead"
        )));
    }
    if job.kind == JobKind::FollowDryRun {
        return Err(ApiError::Conflict(format!(
            "Job {id} is a dry run's: start a new dry run of the Media library instead"
        )));
    }
    if job.kind == JobKind::HoldingRipCheck {
        return Err(ApiError::Conflict(format!(
            "Job {id} checks a Holding's files for its Imported Rips: check the Holding again \
             instead"
        )));
    }
    if crate::following::work::is_own_job(job.kind) {
        return Err(ApiError::Conflict(format!(
            "Job {id} is a Mirror's, which the server brings in step again by itself"
        )));
    }
    if job.kind == JobKind::EmptyTrash
        && let Some(library_id) = job.media_library_id
    {
        // Jobs ending record what they trashed under this lock.
        crate::holdings::lock_library(&mut tx, library_id).await?;
        if let Some(why) = crate::media_libraries::trash::refilled(&mut tx, id).await? {
            return Err(ApiError::Conflict(format!(
                "Job {id} can't be retried: {why}"
            )));
        }
    }
    // As many as are done, unless the job went on past one that wasn't.
    let from = sqlx::query_scalar!(
        "SELECT min(operation) FROM job_results
         WHERE job_id = $1 AND outcome->>'status' <> 'done'",
        id
    )
    .fetch_one(&mut *tx)
    .await?
    .map_or(job.done, |first| first as u32);
    if job.corrupted {
        return Err(ApiError::Conflict(format!(
            "operation {from} found that writing would change a file's audio, and a retry \
             would stop there again"
        )));
    }
    if from >= job.total {
        return Err(ApiError::Conflict(format!(
            "every operation of Job {id} was done: there is nothing left to retry"
        )));
    }
    let (Some(media_library_id), Some(root_path)) = (job.media_library_id, row.root_path) else {
        return Err(ApiError::Conflict(format!(
            "Job {id}'s Media library is gone: plan the Job again"
        )));
    };
    if row.cut_off && !online(job.agent_id) {
        return Err(ApiError::Conflict(format!(
            "the Agent's connection ended during operation {from}: when it reconnects, it says \
             whether that was carried out, or the disk is checked. Retry once it is online"
        )));
    }
    if let Some(check) = sqlx::query_scalar!(
        "SELECT k.id FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
         WHERE c.job_id = $1 AND k.state IN ('planned', 'queued', 'running')",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "Job {check} is checking the disk for what operation {from} did: retry once it has \
             ended"
        )));
    }
    let left = sqlx::query!(
        r#"SELECT outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1 AND operation < $2 ORDER BY operation"#,
        id,
        from as i32
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|result| match result.outcome.0 {
        OperationOutcome::Done {
            file: Some(file), ..
        } => Some(file.sha256),
        _ => None,
    })
    .collect::<Vec<_>>();
    let operations = rest(&row.operations.0, &left, from).map_err(ApiError::Conflict)?;
    // The Agent is online and still hasn't said: it can't any more. From
    // here the retry is what carries the job on, so nothing it might report
    // late changes the rows under it.
    if row.cut_off {
        sqlx::query!(
            "UPDATE jobs SET cut_off = false, updated_at = now() WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
    }
    let change = create_in(
        &mut tx,
        NewJob {
            kind: job.kind,
            agent_id: job.agent_id,
            media_library_id,
            root_path,
            operations,
            created_by,
        },
        queue,
    )
    .await?;
    let retry_id = change.job_id;
    sqlx::query!("UPDATE jobs SET retry_of = $2 WHERE id = $1", retry_id, id)
        .execute(&mut *tx)
        .await?;
    let link = crate::holdings::retried(&mut tx, id, retry_id).await?;
    log(
        &mut tx,
        retry_id,
        LogLevel::Info,
        &format!("retries Job {id}, from its operation {from}"),
    )
    .await?;
    log(
        &mut tx,
        id,
        LogLevel::Info,
        &format!("retried as Job {retry_id}, from operation {from}"),
    )
    .await?;
    tx.commit().await?;
    Ok(Retried {
        change,
        release_id: link.map(|link| link.release_id),
        rip_id: link.and_then(|link| link.rip_id),
    })
}

/// The operations of `operations` from `from` on, as a plan of their own:
/// an expectation of the file an earlier operation left becomes, before
/// `from`, the `sha256` that operation reported (`left`, by operation), and
/// is renumbered after it. An error says which operation expects a file
/// whose hashes weren't reported.
pub fn rest(
    operations: &[Operation],
    left: &[Option<Sha256>],
    from: u32,
) -> Result<Vec<Operation>, String> {
    let mut rest = operations[from as usize..].to_vec();
    for (index, operation) in rest.iter_mut().enumerate() {
        for expect in expects(operation) {
            let Expect::WrittenBy(by) = *expect else {
                continue;
            };
            *expect = if by >= from {
                Expect::WrittenBy(by - from)
            } else {
                match left.get(by as usize) {
                    Some(Some(sha256)) => Expect::Sha256(*sha256),
                    _ => {
                        return Err(format!(
                            "operation {} expects the file operation {by} left, and operation {by} \
                             didn't say what it left: plan the Job again",
                            from as usize + index
                        ));
                    }
                }
            };
        }
    }
    Ok(rest)
}

/// Every precondition `operation` has on a file.
fn expects(operation: &mut Operation) -> Vec<&mut Expect> {
    match operation {
        Operation::Move { expect, .. }
        | Operation::Copy { expect, .. }
        | Operation::PlaceCopy { expect, .. }
        | Operation::Upload { expect, .. }
        | Operation::WriteTags { expect, .. }
        | Operation::EmbedCover { expect, .. }
        | Operation::Trash { expect, .. } => vec![expect],
        Operation::WriteSidecar { replaces, .. } => replaces.iter_mut().collect(),
        Operation::MeasureLoudness { files } | Operation::CheckRip { files, .. } => {
            files.iter_mut().map(|file| &mut file.expect).collect()
        }
        Operation::Mkdir { .. }
        | Operation::Rmdir { .. }
        | Operation::Hash { .. }
        | Operation::Survey { .. }
        | Operation::Download { .. }
        | Operation::ClearSpool { .. }
        | Operation::DiscardPart { .. }
        | Operation::Remove { .. }
        | Operation::Scan { .. }
        | Operation::Unknown => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use discurator_protocol::{FileContent, FileToRead};

    use super::*;

    fn sha(byte: u8) -> Sha256 {
        Sha256([byte; 32])
    }

    fn write(path: &str, expect: Expect) -> Operation {
        Operation::WriteTags {
            path: path.to_owned(),
            expect,
            set: Vec::new(),
            remove: Vec::new(),
        }
    }

    #[test]
    fn the_rest_expects_what_earlier_operations_reported_and_is_renumbered() {
        let operations = vec![
            Operation::Mkdir {
                path: "/m/A".to_owned(),
            },
            Operation::Move {
                from: "/m/x.flac".to_owned(),
                to: "/m/A/01.flac".to_owned(),
                expect: Expect::Sha256(sha(1)),
            },
            // Where the job stopped.
            write("/m/A/01.flac", Expect::WrittenBy(1)),
            write("/m/A/01.flac", Expect::WrittenBy(2)),
            Operation::WriteSidecar {
                path: "/m/A/cover.jpg".to_owned(),
                content: FileContent::base64(Vec::new()),
                replaces: Some(Expect::WrittenBy(1)),
            },
            Operation::MeasureLoudness {
                files: vec![FileToRead {
                    path: "/m/A/01.flac".to_owned(),
                    expect: Expect::WrittenBy(3),
                }],
            },
        ];
        let rest = rest(&operations, &[None, Some(sha(2))], 2).unwrap();
        assert_eq!(
            rest,
            [
                write("/m/A/01.flac", Expect::Sha256(sha(2))),
                write("/m/A/01.flac", Expect::WrittenBy(0)),
                Operation::WriteSidecar {
                    path: "/m/A/cover.jpg".to_owned(),
                    content: FileContent::base64(Vec::new()),
                    replaces: Some(Expect::Sha256(sha(2))),
                },
                Operation::MeasureLoudness {
                    files: vec![FileToRead {
                        path: "/m/A/01.flac".to_owned(),
                        expect: Expect::WrittenBy(1),
                    }],
                },
            ]
        );
    }

    #[test]
    fn a_file_left_without_its_hashes_refuses_the_rest() {
        let operations = vec![
            Operation::Mkdir {
                path: "/m/A".to_owned(),
            },
            write("/m/A/01.flac", Expect::WrittenBy(0)),
        ];
        let error = rest(&operations, &[None], 1).unwrap_err();
        assert!(
            error.starts_with("operation 1 expects the file operation 0 left"),
            "{error}"
        );
    }
}
