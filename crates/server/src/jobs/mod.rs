//! Jobs: plans of file operations in one Media library, queued for its
//! Agent and carried out there (ADR 0006).
//!
//! - **Planning.** [`planner`] turns steps into the protocol's operations.
//!   A new job is `planned`: its operations are the dry run, exactly what
//!   would be sent, and nothing is sent until it is executed.
//! - **The queue.** Executing a `planned` job makes it `queued`, and nudges
//!   its Agent with `job_available` if it is online. Whenever the Agent is
//!   idle it asks with `take_job`, and gets the oldest queued job ([`take`]),
//!   which becomes `running`. An offline Agent asks when it reconnects, so a
//!   job queued for it waits.
//! - **Checked against its library** when it is made, executed and handed
//!   out, by one check: the library must still be there, on the same Agent,
//!   at the root the job was planned against (`root_path`: its operations'
//!   paths are under it), in a root the Agent allows, and embedding front
//!   covers if the job embeds one. The library is locked meanwhile, so it
//!   can't move during the check. A job that fails it can't be executed
//!   (422), and fails instead of being handed out. One that would empty a
//!   trash folder files went into after it was planned is stopped instead
//!   ([`media_libraries::trash`]).
//! - **Limits.** Every job, however it is made, has at most
//!   [`OPERATIONS_MAX`] operations, which come to at most
//!   [`PLAN_MAX_BYTES`] as JSON: the Agent gets them in one WebSocket
//!   message.
//! - **Progress.** The Agent reports each operation's outcome as it ends
//!   ([`record`]), then how the job ended ([`finish`]). Each is stored and
//!   published as `job_changed`. An outcome of `corrupted` (a tag or cover
//!   write would have changed the audio) flags the job `corrupted`. The
//!   Agent stops at the first that isn't done, unless the job only hashes
//!   files: then it goes on to the last, and fails
//!   ([`goes_on`](discurator_protocol::jobs::goes_on), #1475).
//! - **Stopping** (the API's cancelling) a planned or queued job stops it at
//!   once; a running one is asked to stop (`cancel_job`) and stops after the
//!   operation it is in ([`cancel`]), or in the middle of a file that goes
//!   from Agent to Agent, which the server ends (`transfers::stopped`). `stopped_by` says who did, a User or
//!   the server. The command can be lost (an Agent whose socket is
//!   backlogged), so it is sent again in the answer to each `job_progress`
//!   while `cancel_requested` is set. A running job whose Agent isn't
//!   connected is ended there and then ([`interrupt`]): no Agent is running
//!   it any more.
//! - **Interruptions.** A running job whose connection ends, that was
//!   running when the server stopped, or whose Agent asks for another job,
//!   ends ([`interrupt`], [`fail_interrupted`]): `failed`, or `cancelled` if
//!   it had been asked to stop (or `succeeded`, if every operation was
//!   reported done). It isn't resumed: the operation in flight may or may
//!   not have happened, and the server can't tell which, so the job is
//!   `cut_off`. Its results say how far it got, and planning the rest again
//!   is safe, because every operation checks what it expects to find first.
//! - **Late results.** An Agent whose connection ended keeps the progress
//!   the server may not have heard (the operation it was in, and what was
//!   on its way), and sends it again when it reconnects, before it asks for
//!   another job. For a job that was cut off, the next operation's outcome
//!   is recorded then, and applied to the files ([`record`]). What an Agent
//!   that stopped itself never sent stays unknown until it next asks for a
//!   job: then a `hash` of the paths of the operation it was in checks the
//!   disk ([`settle`]).
//! - **The log** is for people: planned, queued, handed out, each
//!   operation that wasn't done, asked to stop, and how it ended. It is
//!   bounded: each line (and `error`, and the messages and notes in
//!   results, which come from the Agent) is cut at [`MESSAGE_MAX_BYTES`],
//!   and a job keeps at most [`LOG_LINES_MAX`] lines, plus the one that
//!   says how it ended, which is always kept.

pub(crate) mod end;
pub mod planner;
pub mod retry;
pub mod settle;
pub mod tags;

use chrono::{DateTime, Utc};
pub use discurator_protocol::jobs::PLAN_MAX_BYTES;
use discurator_protocol::{
    JobFinished, JobId, JobOutcome, JobProgress, Operation, OperationOutcome,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::{IntoParams, ToSchema};

use self::end::Ended;
use crate::{
    error::ApiError,
    events::LiveEvent,
    following,
    listing::Order,
    media_libraries::{self, MediaLibrary},
    stopped::StoppedBy,
    work_filters::{About, StartedBy, oldest_first},
};

/// Where a job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "job_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Made, and shown as a dry run. Nothing is sent until it is executed.
    Planned,
    /// Waiting for its Agent, which may be offline.
    Queued,
    /// Its Agent is carrying it out.
    Running,
    /// Every operation is done.
    Succeeded,
    /// An operation wasn't done (it was refused, failed, or found the audio
    /// changed), or the Agent's connection ended part way, or the job
    /// couldn't start. `error` says which.
    Failed,
    /// Stopped before it started, or between operations. `stopped_by` says
    /// who did.
    Cancelled,
}

impl JobState {
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }

    /// Who stopped a job in this state, as the API says it, of what is
    /// stored: one asked to stop may have succeeded or failed before it did.
    pub fn stopped_by(self, stored: Option<StoppedBy>) -> Option<StoppedBy> {
        stored.filter(|_| matches!(self, Self::Running | Self::Cancelled))
    }
}

/// What a job is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "job_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    /// Operations someone listed through the API.
    Manual,
    /// Finishing a staged Rip into a Holding: tagging and naming its files
    /// and moving them in, with any files they replace moved to the trash.
    FinishRip,
    /// Discarding a staged Rip: moving its files to the trash.
    DiscardRip,
    /// Writing a Holding's front cover: the sidecar, and embedding it in
    /// each file.
    HoldingCover,
    /// Checking a Holding's files on the disk against what the server
    /// knows: missing or changed ones.
    HoldingVerify,
    /// Measuring the loudness of a Holding's tracks, for ReplayGain. Once it
    /// succeeds, a `holding_replay_gain` job writes the gains.
    HoldingLoudness,
    /// Writing the ReplayGain a `holding_loudness` job measured into a
    /// Holding's tracks.
    HoldingReplayGain,
    /// Removing a Holding: moving its files to the trash and removing the
    /// folders they leave empty. The Holding is forgotten once it has no
    /// files left.
    RemoveHolding,
    /// Emptying a Media library's trash: removing its folders, by age or
    /// on request.
    EmptyTrash,
    /// Rewriting a Holding's tags from its Release, after the Release, an
    /// Artist it credits or the library's tag Variant preferences changed.
    HoldingRetag,
    /// Moving a Holding's files where the library's patterns now name them.
    HoldingRename,
    /// Checking the disk for what a job cut off by an Agent that stopped
    /// did in the operation it was in ([`settle`]).
    SettleCutOff,
    /// A Scan of a Media library: walking its tree for what is there
    /// (`crate::scans`).
    LibraryScan,
    /// Checking a confirmed Found album's files against their disc, for
    /// its Imported Rips (`crate::scans::imported`).
    HoldingRipCheck,
    /// Surveying the folders of a bulk job's Holdings for what is in them
    /// that isn't theirs, before planning it (`crate::bulk`).
    BulkSurvey,
    /// Copying a Transfer's files between two libraries on one Agent
    /// (`crate::transfers`).
    TransferCopy,
    /// Sending a Transfer's files to the server's spool.
    TransferUpload,
    /// Fetching a Transfer's files from the server's spool.
    TransferDownload,
    /// Removing a Rip a Transfer delivered from its Agent's spool.
    TransferClearSpool,
    /// Removing what fetches that didn't finish left beside where their
    /// files were to go, once nothing carries on from it.
    TransferClearParts,
    /// Bringing one Holding of a Mirror in step with its source library's:
    /// moving, copying and replacing files (`crate::following`). The server
    /// makes these by itself, and tries what failed again by itself.
    MirrorHolding,
    /// Moving the files of a Holding a Mirror's source library no longer
    /// has to the Mirror's trash.
    MirrorRemoval,
    /// Reading the folder of a library that is to follow another and has
    /// files already, or looking whether anything in it changed since
    /// (`crate::following::dry_run`). Changes nothing.
    FollowDryRun,
}

/// A plan of file operations in one Media library, and how carrying it out
/// went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Job {
    pub id: i64,
    pub kind: JobKind,
    /// The Agent that carries it out.
    pub agent_id: i64,
    /// The library it works in; `null` once the library is deleted.
    pub media_library_id: Option<i64>,
    /// The library's root when the job was planned: every path in
    /// `operations` is under it. If the library's root is another by the
    /// time the job would run, it is refused. `null` only for a job planned
    /// before this was recorded, whose library is gone.
    #[schema(example = "/srv/music")]
    pub root_path: Option<String>,
    pub state: JobState,
    /// It was asked to stop, and stops after the operation it is in.
    pub cancel_requested: bool,
    /// Who stopped it, or asked it to stop while it still runs: `null` for
    /// one nobody did, and for one stopped before 1.9.
    pub stopped_by: Option<StoppedBy>,
    /// An operation found that writing tags or a cover would have changed
    /// a file's audio: that file was left as it was, and the job stopped
    /// there. Its result is `corrupted`, saying which file.
    pub corrupted: bool,
    /// The plan: exactly what the Agent is sent, in order.
    pub operations: Vec<Operation>,
    /// How each operation the Agent carried out ended, in order, up to the
    /// first that wasn't done. A job that only hashes files, as a verify
    /// does, goes on past one that wasn't: then those after it are here too.
    pub results: Vec<OperationResult>,
    /// How many operations are done.
    pub done: u32,
    /// How many operations there are.
    pub total: u32,
    /// Why it failed.
    pub error: Option<String>,
    /// The User who made it, if a User did. For a scheduled job, who set
    /// the schedule.
    pub created_by: Option<i64>,
    /// Made by a Media library's schedule (#504): a scheduled Scan's, or
    /// one of a scheduled verify's.
    pub scheduled: bool,
    /// The job this one retries: it carries out the rest of that one, from
    /// its first operation that wasn't done.
    pub retry_of: Option<i64>,
    /// The job that retries this one, once it is retried.
    pub retried_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub queued_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// How one operation ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct OperationResult {
    /// Its index in `operations`.
    pub operation: u32,
    pub outcome: OperationOutcome,
    pub finished_at: DateTime<Utc>,
}

/// How serious a line of a job's log is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "log_level", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// What happened as it should: planned, handed out, succeeded.
    Info,
    /// Worth a look, though nothing failed: asked to stop, stopped,
    /// lines left out, a file that isn't as the server knows it.
    Warning,
    /// Something wasn't done: an operation, or the job.
    Error,
}

/// One line of a job's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct JobLogEntry {
    /// Increasing within a job (not by one): pass the last one seen as
    /// `after` to get only the lines since.
    pub id: i64,
    pub at: DateTime<Utc>,
    pub level: LogLevel,
    #[schema(example = "handed to the Agent")]
    pub message: String,
}

/// The most lines a job's log keeps, besides the one saying how it ended.
/// The last one kept says that later lines were left out.
pub const LOG_LINES_MAX: i64 = 100;

/// The longest a log line, a job's `error`, or a message or note in its
/// results can be, in bytes: longer ones are cut, ending in `…`.
pub const MESSAGE_MAX_BYTES: usize = 2048;

/// A job that changed, for `job_changed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub job_id: i64,
    pub kind: JobKind,
    pub agent_id: i64,
    pub media_library_id: Option<i64>,
    pub state: JobState,
    pub done: u32,
    pub total: u32,
    pub cancel_requested: bool,
    pub stopped_by: Option<StoppedBy>,
    pub corrupted: bool,
}

impl Change {
    pub fn event(self) -> LiveEvent {
        LiveEvent::JobChanged {
            job_id: self.job_id,
            kind: self.kind,
            agent_id: self.agent_id,
            media_library_id: self.media_library_id,
            state: self.state,
            done: self.done,
            total: self.total,
            cancel_requested: self.cancel_requested,
            stopped_by: self.state.stopped_by(self.stopped_by),
            corrupted: self.corrupted,
        }
    }
}

/// The most operations one job may have.
pub const OPERATIONS_MAX: usize = 10_000;

/// A job to store.
pub struct NewJob {
    pub kind: JobKind,
    pub agent_id: i64,
    pub media_library_id: i64,
    /// The library's root the operations were planned against: every path
    /// in them must be under it.
    pub root_path: String,
    pub operations: Vec<Operation>,
    pub created_by: Option<i64>,
}

/// Store a job, `planned`, or `queued` at once with `queue`. Every job is
/// made here, so this is where the limits are: a 400 for no operations,
/// more than [`OPERATIONS_MAX`], or a path outside `root_path`; a 413 for
/// operations over [`PLAN_MAX_BYTES`] as JSON; a 422 for a library it
/// can't run in as things are (see [`refusal`]); a 409 for one that follows
/// another, whose files only its own jobs change ([`following::refuses`]).
pub async fn create(db: &PgPool, job: NewJob, queue: bool) -> Result<Change, ApiError> {
    let mut tx = db.begin().await?;
    let change = create_in(&mut tx, job, queue).await?;
    tx.commit().await?;
    Ok(change)
}

/// [`create`], in the transaction `tx`, for the server's own jobs that
/// record what they are about with them. It locks the job's library
/// `FOR SHARE` until `tx` ends.
pub async fn create_in(
    tx: &mut PgConnection,
    job: NewJob,
    queue: bool,
) -> Result<Change, ApiError> {
    create_with(tx, job, None, queue).await
}

/// [`create_in`], for a job that also reads from `source`, another library
/// on the same Agent (a Transfer's copy between two libraries): its paths
/// may be under either root, and both libraries are checked, then and when
/// the job is executed or handed out.
pub async fn create_with(
    tx: &mut PgConnection,
    job: NewJob,
    source: Option<&MediaLibrary>,
    queue: bool,
) -> Result<Change, ApiError> {
    let state = if queue {
        JobState::Queued
    } else {
        JobState::Planned
    };
    let roots: Vec<&str> = std::iter::once(job.root_path.as_str())
        .chain(source.map(|source| source.root_path.as_str()))
        .collect();
    check_plan_in(&roots, &job.operations)?;
    let total = job.operations.len() as u32;
    let library = media_libraries::get_locked(tx, job.media_library_id).await?;
    // Nothing else changes a following library's files (ADR 0021).
    if let Some(why) = library
        .as_ref()
        .and_then(|library| following::refuses(library, job.kind))
    {
        return Err(ApiError::Conflict(why));
    }
    let planned = Planned {
        kind: job.kind,
        agent_id: job.agent_id,
        root_path: Some(&job.root_path),
        operations: &job.operations,
    };
    if let Some(why) = refusal(&planned, library.as_ref()) {
        return Err(ApiError::Unprocessable(why));
    }
    if let Some(source) = source {
        let locked = media_libraries::get_locked(tx, source.id).await?;
        let planned = Planned {
            kind: READS,
            agent_id: job.agent_id,
            root_path: Some(&source.root_path),
            operations: &[],
        };
        if let Some(why) = refusal(&planned, locked.as_ref()) {
            return Err(ApiError::Unprocessable(format!(
                "the Media library it copies from: {why}"
            )));
        }
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO jobs (kind, agent_id, media_library_id, root_path, state, operations,
                           operation_count, created_by, queued_at,
                           source_media_library_id, source_root_path)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, CASE WHEN $9 THEN now() END, $10, $11)
         RETURNING id",
        job.kind as JobKind,
        job.agent_id,
        job.media_library_id,
        job.root_path,
        state as JobState,
        Json(&job.operations) as _,
        total as i32,
        job.created_by,
        queue,
        source.map(|source| source.id),
        source.map(|source| source.root_path.clone()),
    )
    .fetch_one(&mut *tx)
    .await?;
    log(
        tx,
        id,
        LogLevel::Info,
        &format!(
            "planned {total} operations{}",
            if queue { ", and queued" } else { "" }
        ),
    )
    .await?;
    Ok(Change {
        job_id: id,
        kind: job.kind,
        agent_id: job.agent_id,
        media_library_id: Some(job.media_library_id),
        state,
        done: 0,
        total,
        cancel_requested: false,
        stopped_by: None,
        corrupted: false,
    })
}

/// Store a job of the Agent `agent_id` that is in no library: sending a
/// Rip from its spool, or clearing it from there (`crate::transfers`),
/// queued, in `tx`. Only those operations, at most [`OPERATIONS_MAX`] and
/// [`PLAN_MAX_BYTES`]; the Agent checks their paths against its spool.
pub async fn create_for_agent_in(
    tx: &mut PgConnection,
    kind: JobKind,
    agent_id: i64,
    operations: Vec<Operation>,
) -> Result<Change, ApiError> {
    if operations.is_empty() || operations.len() > OPERATIONS_MAX {
        return Err(ApiError::BadRequest(format!(
            "a plan has 1 to {OPERATIONS_MAX} operations"
        )));
    }
    if !operations.iter().all(|operation| {
        matches!(
            operation,
            Operation::Upload { .. } | Operation::ClearSpool { .. }
        )
    }) {
        return Err(ApiError::BadRequest(
            "a Job in no Media library only sends from or clears the Agent's spool".to_owned(),
        ));
    }
    let total = operations.len() as u32;
    let id = sqlx::query_scalar!(
        "INSERT INTO jobs (kind, agent_id, state, operations, operation_count, queued_at)
         VALUES ($1, $2, 'queued', $3, $4, now()) RETURNING id",
        kind as JobKind,
        agent_id,
        Json(&operations) as _,
        total as i32,
    )
    .fetch_one(&mut *tx)
    .await?;
    log(
        tx,
        id,
        LogLevel::Info,
        &format!("planned {total} operations, and queued"),
    )
    .await?;
    Ok(Change {
        job_id: id,
        kind,
        agent_id,
        media_library_id: None,
        state: JobState::Queued,
        done: 0,
        total,
        cancel_requested: false,
        stopped_by: None,
        corrupted: false,
    })
}

/// Whether `operations` may be a job in the library at `root`: at least
/// one and at most [`OPERATIONS_MAX`], every path under `root`, and at
/// most [`PLAN_MAX_BYTES`] as JSON (tag values, covers and sidecars all
/// count), so that the `job` message fits in one WebSocket message.
pub fn check_plan(root: &str, operations: &[Operation]) -> Result<(), ApiError> {
    check_plan_in(&[root], operations)
}

/// [`check_plan`], for a plan whose paths may be under any of `roots` (the
/// first is the job's own library's; a `remove` and a `scan` are of it).
fn check_plan_in(roots: &[&str], operations: &[Operation]) -> Result<(), ApiError> {
    let root = roots[0];
    if operations.is_empty() {
        return Err(ApiError::BadRequest(
            "a plan needs at least one operation".to_owned(),
        ));
    }
    if operations.len() > OPERATIONS_MAX {
        return Err(ApiError::BadRequest(format!(
            "a plan can have at most {OPERATIONS_MAX} operations, not {}",
            operations.len()
        )));
    }
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let prefixes: Vec<String> = roots
        .iter()
        .map(|root| format!("{}/", root.trim_end_matches('/')))
        .collect();
    let trash = format!("{prefix}{}/", planner::TRASH_FOLDER);
    for (index, operation) in operations.iter().enumerate() {
        if let Some(path) = paths(operation).into_iter().find(|path| {
            !prefixes
                .iter()
                .any(|prefix| path.starts_with(prefix.as_str()))
        }) {
            return Err(ApiError::BadRequest(format!(
                "operation {index}: {path} isn't in the Media library's root, {root}"
            )));
        }
        if let Operation::Scan { path, .. } = operation
            && path.trim_end_matches('/') != root.trim_end_matches('/')
        {
            return Err(ApiError::BadRequest(format!(
                "operation {index}: a Scan is of the Media library's root, {root}, not {path}"
            )));
        }
        // The one operation that deletes: only below the library's trash,
        // through plain levels (the Agent checks this again).
        if let Operation::Remove { path } = operation {
            let inside = path.strip_prefix(&trash).unwrap_or("");
            if inside.is_empty()
                || inside
                    .split('/')
                    .any(|level| level.is_empty() || level == "." || level == "..")
            {
                return Err(ApiError::BadRequest(format!(
                    "operation {index}: {path} isn't inside the Media library's trash, {trash}…, \
                     the only place anything is removed"
                )));
            }
        }
    }
    let size = serde_json::to_vec(operations)
        .map_err(|error| ApiError::BadRequest(format!("the plan can't be stored: {error}")))?
        .len();
    if size > PLAN_MAX_BYTES {
        return Err(ApiError::TooLarge(format!(
            "the plan comes to {size} bytes, over the {} MiB a Job can be: split it into several \
             Jobs",
            PLAN_MAX_BYTES >> 20
        )));
    }
    Ok(())
}

/// Every path `operation` names.
fn paths(operation: &Operation) -> Vec<&str> {
    match operation {
        Operation::Mkdir { path }
        | Operation::WriteTags { path, .. }
        | Operation::EmbedCover { path, .. }
        | Operation::WriteSidecar { path, .. }
        | Operation::Rmdir { path }
        | Operation::Remove { path }
        | Operation::Hash { path } => vec![path],
        Operation::Survey { path, known } => std::iter::once(path)
            .chain(known)
            .map(String::as_str)
            .collect(),
        Operation::Move { from, to, .. } | Operation::Copy { from, to, .. } => vec![from, to],
        Operation::PlaceCopy {
            from, to, replaces, ..
        } => [from, to]
            .into_iter()
            .chain(
                replaces
                    .as_ref()
                    .and_then(|replaced| replaced.keep.as_ref()),
            )
            .map(String::as_str)
            .collect(),
        Operation::Trash { path, to, .. } => vec![path, to],
        Operation::Upload { path, .. } => vec![path],
        Operation::Download { to, .. } | Operation::DiscardPart { to, .. } => vec![to],
        // In the Agent's spool, which the Agent alone knows the place of.
        Operation::ClearSpool { .. } => Vec::new(),
        Operation::MeasureLoudness { files } | Operation::CheckRip { files, .. } => {
            files.iter().map(|file| file.path.as_str()).collect()
        }
        // The root itself, which `check_plan` checks on its own.
        Operation::Scan { .. } | Operation::Unknown => Vec::new(),
    }
}

/// A job as it was planned, to check against its library as it is now.
struct Planned<'a> {
    kind: JobKind,
    agent_id: i64,
    root_path: Option<&'a str>,
    operations: &'a [Operation],
}

/// What a job is to the library it only copies from: as sending files out of
/// it, which a following library allows too.
const READS: JobKind = JobKind::TransferUpload;

/// Why a job planned as `planned` can't run in `library` (as it is now, or
/// `None` if it was deleted), if it can't. The one check for making,
/// executing and handing out a job.
fn refusal(planned: &Planned, library: Option<&MediaLibrary>) -> Option<String> {
    let Some(library) = library else {
        return Some("its Media library was deleted".to_owned());
    };
    if let Some(why) = following::refuses(library, planned.kind) {
        return Some(why);
    }
    if library.agent_id != planned.agent_id {
        return Some(format!(
            "its Media library moved to another Agent ({}): plan it again",
            library.agent_id
        ));
    }
    if planned.root_path != Some(library.root_path.as_str()) {
        return Some(match planned.root_path {
            Some(root) => format!(
                "its Media library's root moved from {root} to {}: plan it again",
                library.root_path
            ),
            None => format!(
                "it was planned before its root was recorded, so it may not be at the Media \
                 library's root moved to {}: plan it again",
                library.root_path
            ),
        });
    }
    if !library.root_allowed {
        return Some(format!(
            "the Agent no longer allows Media libraries in {}",
            library.root_path
        ));
    }
    if !library.embed_front_cover
        && planned
            .operations
            .iter()
            .any(|operation| matches!(operation, Operation::EmbedCover { .. }))
    {
        return Some(
            "it embeds a front cover, and its Media library doesn't: write the cover as a sidecar \
             instead"
                .to_owned(),
        );
    }
    None
}

/// The job `id`, with its plan and results.
pub async fn get(db: &PgPool, id: i64) -> Result<Option<Job>, ApiError> {
    let Some(row) = sqlx::query!(
        r#"SELECT id, kind AS "kind: JobKind", agent_id, media_library_id, root_path,
                  state AS "state: JobState", cancel_requested,
                  stopped_by AS "stopped_by: StoppedBy", corrupted,
                  operations AS "operations: Json<Vec<Operation>>", operation_count, error,
                  created_by, scheduled, retry_of,
                  (SELECT r.id FROM jobs r WHERE r.retry_of = j.id) AS retried_by,
                  created_at, queued_at, started_at, finished_at
           FROM jobs j WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let results = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>", finished_at
           FROM job_results WHERE job_id = $1 ORDER BY operation"#,
        id
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|result| OperationResult {
        operation: result.operation as u32,
        outcome: result.outcome.0,
        finished_at: result.finished_at,
    })
    .collect::<Vec<_>>();
    Ok(Some(Job {
        id: row.id,
        kind: row.kind,
        agent_id: row.agent_id,
        media_library_id: row.media_library_id,
        root_path: row.root_path,
        state: row.state,
        cancel_requested: row.cancel_requested,
        stopped_by: row.state.stopped_by(row.stopped_by),
        corrupted: row.corrupted,
        operations: row.operations.0,
        done: results
            .iter()
            .filter(|result| result.outcome.is_done())
            .count() as u32,
        results,
        total: row.operation_count as u32,
        error: row.error,
        created_by: row.created_by,
        scheduled: row.scheduled,
        retry_of: row.retry_of,
        retried_by: row.retried_by,
        created_at: row.created_at,
        queued_at: row.queued_at,
        started_at: row.started_at,
        finished_at: row.finished_at,
    }))
}

/// The log of the job `id`, oldest first: every line, or with `after` only
/// those after the line with that id. `None` if there is no such job.
pub async fn log_lines(
    db: &PgPool,
    id: i64,
    after: Option<i64>,
) -> Result<Option<Vec<JobLogEntry>>, ApiError> {
    let mut tx = db.begin().await?;
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM jobs WHERE id = $1) AS "exists!""#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !exists {
        return Ok(None);
    }
    let lines = sqlx::query_as!(
        JobLogEntry,
        r#"SELECT id, at, level AS "level: LogLevel", message FROM job_log
         WHERE job_id = $1 AND ($2::bigint IS NULL OR id > $2)
         ORDER BY id"#,
        id,
        after,
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(lines))
}

/// A job in a list: everything but its plan, results and log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct JobSummary {
    pub id: i64,
    pub kind: JobKind,
    pub agent_id: i64,
    pub media_library_id: Option<i64>,
    pub root_path: Option<String>,
    pub state: JobState,
    pub cancel_requested: bool,
    /// As on [`Job`]: who stopped it, or asked it to stop.
    pub stopped_by: Option<StoppedBy>,
    /// As on [`Job`]: a tag or cover write would have changed a file's
    /// audio.
    pub corrupted: bool,
    pub done: u32,
    pub total: u32,
    pub error: Option<String>,
    pub created_by: Option<i64>,
    /// As on [`Job`]: made by a Media library's schedule.
    pub scheduled: bool,
    /// As on [`Job`]: the job this one retries: it carries out the rest of that one, from
    /// its first operation that wasn't done.
    pub retry_of: Option<i64>,
    /// The job that retries this one, once it is retried.
    pub retried_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub queued_at: Option<DateTime<Utc>>,
    pub started_at: Option<DateTime<Utc>>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// A job without its plan, and how the operations after a given one ended:
/// what a view of a running job fetches on each `job_changed`, since the
/// plan never changes once the job is planned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct JobResults {
    /// Where the job is: everything but its plan, results and log.
    pub job: JobSummary,
    /// How each operation after `after` ended, in order, at most `limit` of
    /// them. Fewer than `limit` means there are no more yet.
    pub results: Vec<OperationResult>,
}

/// The most results [`results`] answers at once.
pub const RESULTS_LIMIT_MAX: u32 = 1000;

/// The job `id` without its plan, and the results of its operations after
/// the operation `after` (all of them without it), at most `limit`, read
/// together: `job.done` counts the results answered and those before.
/// `None` if there is no such job.
pub async fn results(
    db: &PgPool,
    id: i64,
    after: Option<u32>,
    limit: u32,
) -> Result<Option<JobResults>, ApiError> {
    let mut tx = db.begin().await?;
    // One snapshot for both queries, so a result recorded between them is
    // in both or neither.
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let Some(row) = sqlx::query!(
        r#"SELECT id, kind AS "kind: JobKind", agent_id, media_library_id, root_path,
                  state AS "state: JobState", cancel_requested,
                  stopped_by AS "stopped_by: StoppedBy", corrupted, operation_count,
                  (SELECT count(*) FROM job_results r
                   WHERE r.job_id = j.id AND r.outcome->>'status' = 'done') AS "done!",
                  error, created_by, scheduled, retry_of,
                  (SELECT r.id FROM jobs r WHERE r.retry_of = j.id) AS retried_by,
                  created_at, queued_at, started_at, finished_at
           FROM jobs j WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let results = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>", finished_at
           FROM job_results
           WHERE job_id = $1 AND ($2::integer IS NULL OR operation > $2)
           ORDER BY operation
           LIMIT $3"#,
        id,
        after.map(|after| after as i32),
        i64::from(limit),
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|result| OperationResult {
        operation: result.operation as u32,
        outcome: result.outcome.0,
        finished_at: result.finished_at,
    })
    .collect();
    tx.commit().await?;
    Ok(Some(JobResults {
        job: JobSummary {
            id: row.id,
            kind: row.kind,
            agent_id: row.agent_id,
            media_library_id: row.media_library_id,
            root_path: row.root_path,
            state: row.state,
            cancel_requested: row.cancel_requested,
            stopped_by: row.state.stopped_by(row.stopped_by),
            corrupted: row.corrupted,
            done: row.done as u32,
            total: row.operation_count as u32,
            error: row.error,
            created_by: row.created_by,
            scheduled: row.scheduled,
            retry_of: row.retry_of,
            retried_by: row.retried_by,
            created_at: row.created_at,
            queued_at: row.queued_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        },
        results,
    }))
}

/// Which jobs to list. Filters left out match every job.
#[derive(Debug, Clone, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct JobFilter {
    /// Only jobs about something whose folder, title or Media library's name
    /// contains this, ignoring case and accents: the folder of the Holding a
    /// job or its Transfer is on, or a bulk job's survey reads, its Release's
    /// title (the Original or a Variant), and the library a job works in or
    /// copies from (#1233). A Holding that is gone is found by its title, and
    /// by its folder only in a Mirror. The paths in a job's plan aren't
    /// looked in.
    pub q: Option<String>,
    /// Only this Agent's.
    pub agent_id: Option<i64>,
    /// Only this library's.
    pub media_library_id: Option<i64>,
    /// Only jobs of this kind. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["manual"]))]
    pub kind: Vec<JobKind>,
    /// Only jobs in this state. Repeat for any of several: `queued` and
    /// `running` are the jobs not finished yet.
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["queued", "running"]))]
    pub state: Vec<JobState>,
    /// Only jobs that found corrupted audio (`true`), or only those that
    /// didn't (`false`).
    pub corrupted: Option<bool>,
    /// Only the jobs the server made by itself (`true`): those no User made
    /// and no schedule did (`created_by` null and `scheduled` false), such
    /// as retagging a Release's Holdings after it changed. Or only those a
    /// User or a schedule made (`false`).
    pub automatic: Option<bool>,
    /// Only jobs started by any of these: `server` is what `automatic=true`
    /// finds, and `user` with `schedule` what `automatic=false` does. Repeat
    /// for any of several (#1233).
    #[serde(default)]
    #[param(style = Form, explode, example = json!(["user", "schedule"]))]
    pub started_by: Vec<StartedBy>,
    /// Only jobs that have been superseded (`true`): retried, or followed
    /// by a job of the same kind on the same Holding that succeeded, or a
    /// Mirror's, whose work the server does again by itself. Or
    /// only those that haven't (`false`): with `state=failed`, the failures
    /// that still matter.
    pub superseded: Option<bool>,
    /// `desc`, the default, for the newest first, `asc` for the oldest
    /// (#1233).
    pub order: Option<Order>,
    /// How many to answer, 1 to 200; 50 if left out.
    pub limit: Option<i64>,
    /// How many to skip.
    pub offset: Option<i64>,
}

/// A page of jobs, and how many match in all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct JobPage {
    pub jobs: Vec<JobSummary>,
    pub total: i64,
}

/// The jobs `filter` matches, newest first unless it says otherwise. A 400
/// for a `limit` or `offset` out of range.
pub async fn list(db: &PgPool, filter: &JobFilter) -> Result<JobPage, ApiError> {
    let limit = filter.limit.unwrap_or(50);
    if !(1..=200).contains(&limit) {
        return Err(ApiError::BadRequest("limit is from 1 to 200".to_owned()));
    }
    let offset = filter.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let about = About::find(db, filter.q.as_deref()).await?;
    let searching = about.is_some();
    let about = about.unwrap_or_default();
    // The page's ids and the total from one reading, then the page: what is
    // worked out for each row isn't for every job that matches.
    let found = sqlx::query!(
        r#"WITH matched AS (
               SELECT j.id FROM jobs j
               WHERE ($1::bigint IS NULL OR agent_id = $1)
                 AND ($2::bigint IS NULL OR media_library_id = $2)
                 AND (cardinality($3::job_state[]) = 0 OR state = ANY($3))
                 AND ($4::boolean IS NULL OR corrupted = $4)
                 AND (cardinality($7::job_kind[]) = 0 OR kind = ANY($7))
                 AND ($8::boolean IS NULL
                      OR (created_by IS NULL AND NOT scheduled) = $8)
                 AND ($9::boolean IS NULL OR (
                      EXISTS (SELECT 1 FROM jobs r WHERE r.retry_of = j.id)
                      OR j.kind IN ('mirror_holding', 'mirror_removal')
                      OR EXISTS (SELECT 1 FROM transfer_jobs tj JOIN transfers t ON t.id = tj.transfer_id
                                 WHERE tj.job_id = j.id AND t.kind = 'follow')
                      OR EXISTS (SELECT 1 FROM holding_jobs h
                                 JOIN holding_jobs later ON later.holding_id = h.holding_id
                                                        AND later.job_id > h.job_id
                                 JOIN jobs l ON l.id = later.job_id
                                 WHERE h.job_id = j.id AND l.kind = j.kind
                                   AND l.state = 'succeeded')) = $9)
                 AND (cardinality($10::text[]) = 0
                      OR CASE WHEN created_by IS NOT NULL THEN 'user'
                              WHEN scheduled THEN 'schedule'
                              ELSE 'server' END = ANY($10))
                 AND (NOT $12::boolean
                      OR media_library_id = ANY($13::bigint[])
                      OR source_media_library_id = ANY($13)
                      OR j.id IN (
                          SELECT hj.job_id FROM holding_jobs hj
                          WHERE hj.release_id = ANY($14::bigint[]) OR hj.holding_id = ANY($15::bigint[])
                          UNION ALL
                          SELECT tj.job_id FROM transfer_jobs tj JOIN transfers t ON t.id = tj.transfer_id
                          WHERE t.holding_id = ANY($15) OR t.target_holding_id = ANY($15)
                             OR t.rip_id IN (SELECT p.id FROM rips p JOIN media m ON m.id = p.medium_id
                                             WHERE m.release_id = ANY($14))
                          UNION ALL
                          SELECT fj.job_id FROM following_jobs fj
                          WHERE fj.removed_holding_id = ANY($16::bigint[])
                          UNION ALL
                          SELECT i.survey_job_id FROM bulk_job_items i
                          WHERE i.survey_job_id IS NOT NULL AND i.holding_id = ANY($15)))
           )
           SELECT ARRAY(SELECT id FROM matched ORDER BY CASE WHEN $11 THEN id ELSE -id END
                        LIMIT $5 OFFSET $6) AS "ids!",
                  (SELECT count(*) FROM matched) AS "total!""#,
        filter.agent_id,
        filter.media_library_id,
        &filter.state as &[JobState],
        filter.corrupted,
        limit,
        offset,
        &filter.kind as &[JobKind],
        filter.automatic,
        filter.superseded,
        &StartedBy::names(&filter.started_by),
        oldest_first(filter.order),
        searching,
        &about.libraries,
        &about.releases,
        &about.holdings,
        &about.removed_holdings,
    )
    .fetch_one(db)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT id, kind AS "kind: JobKind", agent_id, media_library_id, root_path,
                  state AS "state: JobState", cancel_requested,
                  stopped_by AS "stopped_by: StoppedBy", corrupted, operation_count,
                  (SELECT count(*) FROM job_results r
                   WHERE r.job_id = j.id AND r.outcome->>'status' = 'done') AS "done!",
                  error, created_by, scheduled, retry_of,
                  (SELECT r.id FROM jobs r WHERE r.retry_of = j.id) AS retried_by,
                  created_at, queued_at, started_at, finished_at
           FROM jobs j WHERE id = ANY($1)
           ORDER BY array_position($1, id)"#,
        &found.ids
    )
    .fetch_all(db)
    .await?;
    let jobs = rows
        .into_iter()
        .map(|row| JobSummary {
            id: row.id,
            kind: row.kind,
            agent_id: row.agent_id,
            media_library_id: row.media_library_id,
            root_path: row.root_path,
            state: row.state,
            cancel_requested: row.cancel_requested,
            stopped_by: row.state.stopped_by(row.stopped_by),
            corrupted: row.corrupted,
            done: row.done as u32,
            total: row.operation_count as u32,
            error: row.error,
            created_by: row.created_by,
            scheduled: row.scheduled,
            retry_of: row.retry_of,
            retried_by: row.retried_by,
            created_at: row.created_at,
            queued_at: row.queued_at,
            started_at: row.started_at,
            finished_at: row.finished_at,
        })
        .collect();
    Ok(JobPage {
        jobs,
        total: found.total,
    })
}

/// Queue the planned job `id` for its Agent. `NotFound`, `Conflict` for
/// one that isn't planned, or `Unprocessable` for one that can't run in its
/// library as it is now ([`refusal`]), which stays planned.
pub async fn execute(db: &PgPool, id: i64) -> Result<Change, ApiError> {
    let mut tx = db.begin().await?;
    let job = lock(&mut tx, id).await?;
    if job.state != JobState::Planned {
        return Err(ApiError::Conflict(format!(
            "Job {id} is {} already: only a planned Job can be executed",
            name(job.state)
        )));
    }
    let plan = sqlx::query!(
        r#"SELECT media_library_id, root_path,
                  operations AS "operations: Json<Vec<Operation>>"
           FROM jobs WHERE id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let library = match plan.media_library_id {
        Some(library_id) => media_libraries::get_locked(&mut tx, library_id).await?,
        None => None,
    };
    let planned = Planned {
        kind: job.kind,
        agent_id: job.agent_id,
        root_path: plan.root_path.as_deref(),
        operations: &plan.operations.0,
    };
    if let Some(why) = refusal(&planned, library.as_ref()) {
        return Err(ApiError::Unprocessable(format!(
            "Job {id} can't be executed: {why}"
        )));
    }
    sqlx::query!(
        "UPDATE jobs SET state = 'queued', queued_at = now(), updated_at = now() WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    log(&mut tx, id, LogLevel::Info, "queued").await?;
    tx.commit().await?;
    Ok(Change {
        state: JobState::Queued,
        ..job
    })
}

/// How [`cancel`] went.
pub enum Cancelling {
    /// It hadn't started, and now won't.
    Cancelled(Change),
    /// It is running: its Agent is to be told to stop it.
    Requested(Change),
}

/// Stop the job `id`, for `by`: the first to ask, if it is asked again.
/// `NotFound`, or `Conflict` for a finished one. A
/// running job is only marked: telling its Agent, or ending it if the Agent
/// isn't connected ([`interrupt`]), is the caller's.
pub async fn cancel(db: &PgPool, id: i64, by: StoppedBy) -> Result<Cancelling, ApiError> {
    let mut tx = db.begin().await?;
    let job = lock(&mut tx, id).await?;
    let cancelling = match job.state {
        JobState::Planned | JobState::Queued => Cancelling::Cancelled(Change {
            state: stop_waiting(&mut tx, id, by, None).await?,
            stopped_by: Some(by),
            ..job
        }),
        // Asked again: the command is sent again, and nothing else changes.
        JobState::Running if job.cancel_requested => Cancelling::Requested(job),
        JobState::Running => {
            sqlx::query!(
                "UPDATE jobs SET cancel_requested = true, stopped_by = $2, updated_at = now()
                 WHERE id = $1",
                id,
                by as StoppedBy,
            )
            .execute(&mut *tx)
            .await?;
            log(
                &mut tx,
                id,
                LogLevel::Warning,
                "asked to stop after the operation in progress",
            )
            .await?;
            Cancelling::Requested(Change {
                cancel_requested: true,
                stopped_by: Some(by),
                ..job
            })
        }
        finished => {
            return Err(ApiError::Conflict(format!(
                "Job {id} has finished already ({})",
                name(finished)
            )));
        }
    };
    tx.commit().await?;
    Ok(cancelling)
}

/// Stop the job `id`, which hasn't started, for `by`, with `why` in its log:
/// the state it is in then.
async fn stop_waiting(
    tx: &mut PgConnection,
    id: i64,
    by: StoppedBy,
    why: Option<&str>,
) -> Result<JobState, ApiError> {
    sqlx::query!(
        "UPDATE jobs SET state = 'cancelled', stopped_by = $2, finished_at = now(),
                         updated_at = now()
         WHERE id = $1",
        id,
        by as StoppedBy,
    )
    .execute(&mut *tx)
    .await?;
    if ended(tx, id, false).await? == Ended::Failed {
        return Ok(JobState::Failed);
    }
    let mut line = format!("{} before it started", StoppedBy::words(Some(by)));
    if let Some(why) = why {
        line = format!("{line}: {why}");
    }
    log_end(tx, id, LogLevel::Warning, &line).await?;
    Ok(JobState::Cancelled)
}

/// What [`take`] found for an Agent.
pub struct Taken {
    /// The job to hand it, now running, and that change.
    pub job: Option<(discurator_protocol::Job, Change)>,
    /// Queued jobs that couldn't start, now failed or stopped; and jobs cut
    /// off that were settled without a check ([`settle::plan_checks`]).
    pub failed: Vec<Change>,
}

/// The Agent `agent_id`'s next queued job, which becomes running. Jobs
/// that can't run in their library as it is now ([`refusal`]: deleted,
/// moved, no longer allowed, or not embedding covers) fail on the way, and
/// one that empties a trash folder files went into since is stopped
/// ([`media_libraries::trash::refilled`]): nothing went wrong, so an
/// Administrator needn't hear of it.
///
/// An Agent asks only when it is idle, so a job still running for it isn't
/// running any more (it was handed out over a connection whose end wasn't
/// recorded, or the Agent dropped it): that ends first ([`interrupt`]).
///
/// The Agent has sent what it hadn't confirmed of its jobs by then, so a
/// job still cut off will hear nothing more: the disk is checked for what
/// the operation it was in did ([`settle`]), in a job handed out before
/// any other.
pub async fn take(db: &PgPool, agent_id: i64) -> Result<Taken, ApiError> {
    let stale = sqlx::query_scalar!(
        "SELECT id FROM jobs WHERE agent_id = $1 AND state = 'running' ORDER BY id",
        agent_id
    )
    .fetch_all(db)
    .await?;
    let mut failed = interrupt(db, &stale, "the Agent asked for another Job").await?;
    failed.extend(settle::plan_checks(db, agent_id).await?);
    loop {
        let mut tx = db.begin().await?;
        let Some(next) = sqlx::query!(
            r#"SELECT id, kind AS "kind: JobKind", media_library_id, root_path,
                      source_media_library_id, source_root_path,
                      operations AS "operations: Json<Vec<Operation>>", operation_count
               FROM jobs WHERE agent_id = $1 AND state = 'queued'
               ORDER BY kind = 'settle_cut_off' DESC, id LIMIT 1 FOR UPDATE SKIP LOCKED"#,
            agent_id
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(Taken { job: None, failed });
        };
        let change = Change {
            job_id: next.id,
            kind: next.kind,
            agent_id,
            media_library_id: next.media_library_id,
            state: JobState::Running,
            done: 0,
            total: next.operation_count as u32,
            cancel_requested: false,
            stopped_by: None,
            corrupted: false,
        };
        let library = match next.media_library_id {
            Some(library_id) => media_libraries::get_locked(&mut tx, library_id).await?,
            None => None,
        };
        let planned = Planned {
            kind: next.kind,
            agent_id,
            root_path: next.root_path.as_deref(),
            operations: &next.operations.0,
        };
        // A job in no library (the Agent's spool) has no library to check.
        let spool_only = next.media_library_id.is_none()
            && next.root_path.is_none()
            && matches!(
                next.kind,
                JobKind::TransferUpload | JobKind::TransferClearSpool
            );
        let mut why = if spool_only {
            None
        } else {
            refusal(&planned, library.as_ref())
        };
        if why.is_none()
            && let Some(source_id) = next.source_media_library_id
        {
            let source = media_libraries::get_locked(&mut tx, source_id).await?;
            let planned = Planned {
                kind: READS,
                agent_id,
                root_path: next.source_root_path.as_deref(),
                operations: &[],
            };
            why = refusal(&planned, source.as_ref())
                .map(|why| format!("the Media library it copies from: {why}"));
        }
        if let Some(why) = why {
            fail(&mut tx, next.id, &format!("couldn't start: {why}")).await?;
            tx.commit().await?;
            failed.push(Change {
                state: JobState::Failed,
                ..change
            });
            continue;
        }
        if next.kind == JobKind::EmptyTrash
            && let Some(why) = media_libraries::trash::refilled(&mut tx, next.id).await?
        {
            let by = StoppedBy::Server;
            let state = stop_waiting(&mut tx, next.id, by, Some(&why)).await?;
            tx.commit().await?;
            failed.push(Change {
                state,
                stopped_by: Some(by),
                ..change
            });
            continue;
        }
        sqlx::query!(
            "UPDATE jobs SET state = 'running', started_at = now(), updated_at = now()
             WHERE id = $1",
            next.id
        )
        .execute(&mut *tx)
        .await?;
        log(&mut tx, next.id, LogLevel::Info, "handed to the Agent").await?;
        tx.commit().await?;
        let job = discurator_protocol::Job {
            job_id: JobId(next.id),
            operations: next.operations.0,
        };
        return Ok(Taken {
            job: Some((job, change)),
            failed,
        });
    }
}

/// Store how an operation of a job of the Agent `agent_id`'s ended,
/// flagging the job `corrupted` for a corrupted outcome. Usually the job is
/// running; it may also be one its connection's end cut off ([`interrupt`]),
/// whose last operations the Agent is reporting late ([`late`]). `None` if
/// it is neither, the operation isn't one of its own, or it was reported
/// already, so an outcome sent again is never recorded twice. The change
/// says whether it has been asked to stop, so the cancel can be sent again.
pub async fn record(
    db: &PgPool,
    agent_id: i64,
    progress: &JobProgress,
) -> Result<Option<Change>, ApiError> {
    // An outcome a newer Agent invented can't be stored as itself.
    let outcome = bounded_outcome(&progress.outcome);
    let job_id = progress.job_id.0;
    let operation = progress.operation;
    let mut tx = db.begin().await?;
    // Locked first, so an interruption ending it meanwhile is either
    // before this (and this is a late result) or after (and settles it).
    let job = match lock(&mut tx, job_id).await {
        Ok(job) if job.agent_id == agent_id && operation < job.total => job,
        Ok(_) | Err(ApiError::NotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    if job.state.is_finished() {
        return late(tx, job, operation, &outcome).await;
    }
    if job.state != JobState::Running {
        return Ok(None);
    }
    if !insert_result(&mut tx, job_id, operation, &outcome).await? {
        return Ok(None);
    }
    if let Some(message) = outcome.message() {
        log(
            &mut tx,
            job_id,
            LogLevel::Error,
            &format!("operation {operation} wasn't done: {message}"),
        )
        .await?;
    }
    let change = change(&mut tx, job_id).await?;
    tx.commit().await?;
    Ok(Some(change))
}

/// An operation's outcome the Agent reports after the job ended, because
/// its connection did ([`interrupt`]): the operation it was in then, or one
/// whose progress was on its way. The Agent sends those again when it
/// reconnects, before it asks for another job, so nothing else it did in
/// the library can have come after them. Recorded only for a job that was
/// `cut_off` (it may have done more than was heard), only for the next
/// operation without a result (they come in order), and only while the
/// library is still where the job ran (the same Agent and root), so it
/// can't overwrite what came after. Its files' rows change by that one
/// operation ([`crate::holdings::job_ended`]). A job whose every operation
/// is done by then succeeded; once one wasn't done, the Agent stopped there,
/// and nothing more is to come, unless the job goes on past it ([`goes_on`]).
async fn late(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    job: Change,
    operation: u32,
    outcome: &OperationOutcome,
) -> Result<Option<Change>, ApiError> {
    let job_id = job.job_id;
    let found = sqlx::query!(
        r#"SELECT j.cut_off,
                  (SELECT count(*) FROM job_results r WHERE r.job_id = j.id) AS "reported!",
                  l.agent_id = j.agent_id AND l.root_path = j.root_path AS "same_library"
           FROM jobs j LEFT JOIN media_libraries l ON l.id = j.media_library_id
           WHERE j.id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if !found.cut_off || i64::from(operation) != found.reported {
        return Ok(None);
    }
    if found.same_library != Some(true) {
        tracing::warn!(
            job = job_id,
            operation,
            "ignored an operation reported after its job was cut off: the library has moved"
        );
        return Ok(None);
    }
    // One whose end failed instead is read back as failed.
    let _ = settle_operation(
        &mut tx,
        &job,
        operation,
        outcome,
        "reported after the connection ended",
    )
    .await?;
    let change = change(&mut tx, job_id).await?;
    tx.commit().await?;
    Ok(Some(change))
}

/// Record `outcome` as the outcome of the operation `operation` of `job`
/// (locked), which was cut off in it, as found `how`: the Agent reported it
/// late ([`late`]), or a check of the disk found it ([`settle`]). The job
/// succeeded if that was its last operation and it was done; it stays
/// `cut_off` if there are more after a done one, or after any in a job that
/// goes on past them ([`goes_on`]), since the Agent may have gone on;
/// otherwise nothing more is unknown. Its files' rows change by
/// that one operation; when that fails, the job does instead ([`end`]).
async fn settle_operation(
    tx: &mut PgConnection,
    job: &Change,
    operation: u32,
    outcome: &OperationOutcome,
    how: &str,
) -> Result<Ended, ApiError> {
    let job_id = job.job_id;
    insert_result(tx, job_id, operation, outcome).await?;
    let (level, line) = match outcome.message() {
        Some(message) => (
            LogLevel::Error,
            format!("operation {operation} wasn't done: {message} ({how})"),
        ),
        None => (
            LogLevel::Info,
            format!("operation {operation} was done: {how}"),
        ),
    };
    log(tx, job_id, level, &line).await?;
    let done = outcome.is_done();
    let succeeded = done && job.done + 1 == job.total;
    // Nothing more is unknown after the last, or where the Agent stopped.
    let still_cut_off = operation + 1 < job.total && (done || goes_on(tx, job_id).await?);
    if succeeded {
        sqlx::query!(
            "UPDATE jobs SET state = 'succeeded', error = NULL, cut_off = false,
                             updated_at = now()
             WHERE id = $1",
            job_id
        )
        .execute(&mut *tx)
        .await?;
    } else if !still_cut_off {
        sqlx::query!(
            "UPDATE jobs SET cut_off = false, updated_at = now() WHERE id = $1",
            job_id
        )
        .execute(&mut *tx)
        .await?;
    }
    let ended = Box::pin(end::ended(tx, job_id, still_cut_off, operation)).await?;
    if succeeded && ended == Ended::Settled {
        log_end(
            tx,
            job_id,
            LogLevel::Info,
            &format!("succeeded: every operation was done, the last {how}"),
        )
        .await?;
    }
    Ok(ended)
}

/// Whether the Agent goes on in the job `job_id` past an operation that isn't
/// done ([`discurator_protocol::jobs::goes_on`]). One before 1.10 doesn't,
/// which the server can't tell: what such a job did then counts as unknown
/// until the Agent asks for another, and it changes no file.
async fn goes_on(tx: &mut PgConnection, job_id: i64) -> sqlx::Result<bool> {
    let operations = sqlx::query_scalar!(
        r#"SELECT operations AS "operations: Json<Vec<Operation>>" FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(tx)
    .await?;
    Ok(discurator_protocol::jobs::goes_on(&operations.0))
}

/// Store the outcome of the job `job_id`'s operation `operation` (locked),
/// flagging the job for a corrupted one. `false` if it has one already.
async fn insert_result(
    tx: &mut PgConnection,
    job_id: i64,
    operation: u32,
    outcome: &OperationOutcome,
) -> Result<bool, ApiError> {
    let inserted = sqlx::query!(
        "INSERT INTO job_results (job_id, operation, outcome) VALUES ($1, $2, $3)
         ON CONFLICT DO NOTHING",
        job_id,
        operation as i32,
        Json(outcome) as _,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if inserted == 0 {
        return Ok(false);
    }
    if let OperationOutcome::Corrupted { .. } = outcome {
        sqlx::query!(
            "UPDATE jobs SET corrupted = true, updated_at = now() WHERE id = $1",
            job_id
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(true)
}

/// Store how a job the Agent `agent_id` was running ended. `None` if it
/// isn't running on that Agent.
pub async fn finish(
    db: &PgPool,
    agent_id: i64,
    finished: &JobFinished,
) -> Result<Option<Change>, ApiError> {
    let job_id = finished.job_id.0;
    let mut tx = db.begin().await?;
    let job = match lock(&mut tx, job_id).await {
        Ok(job) if job.agent_id == agent_id && job.state == JobState::Running => job,
        Ok(_) | Err(ApiError::NotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    let (state, error, line) = match &finished.outcome {
        JobOutcome::Succeeded if job.done == job.total => {
            (JobState::Succeeded, None, "succeeded".to_owned())
        }
        JobOutcome::Succeeded => {
            let why = format!(
                "the Agent said it succeeded, but reported {} of {} operations done",
                job.done, job.total
            );
            (JobState::Failed, Some(why.clone()), why)
        }
        JobOutcome::Failed { message } => {
            // Or the server ended the file under way itself.
            let asked = job.cancel_requested;
            match crate::transfers::stopped(&mut tx, job_id, asked).await? {
                Some(why) => (
                    JobState::Cancelled,
                    None,
                    format!(
                        "{} after {} of {} operations: {why}",
                        StoppedBy::words(job.stopped_by),
                        job.done,
                        job.total
                    ),
                ),
                None => {
                    let message = bounded(message);
                    let line = format!("failed: {message}");
                    (JobState::Failed, Some(message), line)
                }
            }
        }
        JobOutcome::Cancelled => (
            JobState::Cancelled,
            None,
            format!(
                "{} after {} of {} operations",
                StoppedBy::words(job.stopped_by),
                job.done,
                job.total
            ),
        ),
        JobOutcome::Unknown => {
            let why = "the Agent ended it in a way this server doesn't know".to_owned();
            (JobState::Failed, Some(why.clone()), why)
        }
    };
    // One nobody asked to stop did so by itself: its Agent shut down, or the
    // server ended the file under way.
    let stopped_by = (state == JobState::Cancelled)
        .then(|| job.stopped_by.unwrap_or(StoppedBy::Server))
        .or(job.stopped_by);
    sqlx::query!(
        "UPDATE jobs SET state = $2, error = $3, stopped_by = $4, finished_at = now(),
                         updated_at = now()
         WHERE id = $1",
        job_id,
        state as JobState,
        error,
        stopped_by as Option<StoppedBy>,
    )
    .execute(&mut *tx)
    .await?;
    let state = match ended(&mut tx, job_id, false).await? {
        Ended::Settled => {
            let level = match state {
                JobState::Failed => LogLevel::Error,
                JobState::Cancelled => LogLevel::Warning,
                _ => LogLevel::Info,
            };
            log_end(&mut tx, job_id, level, &line).await?;
            state
        }
        Ended::Failed => JobState::Failed,
    };
    tx.commit().await?;
    Ok(Some(Change {
        state,
        stopped_by,
        ..job
    }))
}

/// End the Agent `agent_id`'s job `job_id`, if it is still running,
/// `failed` because `why`: the server couldn't record how the Agent said it
/// ended, which the Agent won't send again (#594). Returns it, if it was
/// running.
pub async fn fail_running(
    db: &PgPool,
    agent_id: i64,
    job_id: i64,
    why: &str,
) -> Result<Option<Change>, ApiError> {
    let mut tx = db.begin().await?;
    let job = match lock(&mut tx, job_id).await {
        Ok(job) if job.agent_id == agent_id && job.state == JobState::Running => job,
        Ok(_) | Err(ApiError::NotFound) => return Ok(None),
        Err(error) => return Err(error),
    };
    fail_as(&mut tx, job_id, why, false).await?;
    tx.commit().await?;
    Ok(Some(Change {
        state: JobState::Failed,
        ..job
    }))
}

/// End the jobs `job_ids` that are still running, because `why` (their
/// Agent's connection ended, or it isn't connected): no Agent is running
/// them any more. One whose every operation was reported done succeeded;
/// otherwise one that was asked to stop is `cancelled`, the rest `failed`.
/// Unless an operation was reported not done (the Agent stopped there, but
/// for a job that goes on: [`goes_on`]), the next one may or may not have
/// been carried out, as its log says: the job
/// is `cut_off`, and its Agent may still report it ([`record`]). Returns
/// those it ended.
pub async fn interrupt(db: &PgPool, job_ids: &[i64], why: &str) -> Result<Vec<Change>, ApiError> {
    let mut changes = Vec::new();
    for &job_id in job_ids {
        let mut tx = db.begin().await?;
        let job = match lock(&mut tx, job_id).await {
            Ok(job) if job.state == JobState::Running => job,
            Ok(_) | Err(ApiError::NotFound) => continue,
            Err(error) => return Err(error),
        };
        let reported = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM job_results WHERE job_id = $1"#,
            job_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if job.done == job.total {
            sqlx::query!(
                "UPDATE jobs SET state = 'succeeded', finished_at = now(), updated_at = now()
                 WHERE id = $1",
                job_id
            )
            .execute(&mut *tx)
            .await?;
            let state = match ended(&mut tx, job_id, false).await? {
                Ended::Settled => {
                    log_end(
                        &mut tx,
                        job_id,
                        LogLevel::Info,
                        &format!(
                            "succeeded: every operation was done; {why} before the Agent said \
                             how the Job ended"
                        ),
                    )
                    .await?;
                    JobState::Succeeded
                }
                Ended::Failed => JobState::Failed,
            };
            tx.commit().await?;
            changes.push(Change { state, ..job });
            continue;
        }
        // Results stop at the first operation that wasn't done, unless the
        // job goes on past it: then the Agent stopped there, and nothing is
        // unknown. Nor is it once every operation was reported.
        let went_on = i64::from(job.done) < reported && goes_on(&mut tx, job_id).await?;
        let cut_off =
            reported < i64::from(job.total) && (went_on || i64::from(job.done) == reported);
        let unknown = if cut_off {
            format!(
                "during operation {reported} of {}: it may or may not have been carried out",
                job.total
            )
        } else if went_on {
            format!(
                "after the last operation, with {} of {} not done, before it said how the Job \
                 ended",
                reported - i64::from(job.done),
                job.total
            )
        } else {
            format!(
                "after operation {} wasn't done, before it said how the Job ended",
                reported - 1
            )
        };
        let state = if job.cancel_requested {
            sqlx::query!(
                "UPDATE jobs SET state = 'cancelled', cut_off = $2, finished_at = now(),
                                 updated_at = now()
                 WHERE id = $1",
                job_id,
                cut_off
            )
            .execute(&mut *tx)
            .await?;
            match ended(&mut tx, job_id, cut_off).await? {
                Ended::Settled => {
                    log_end(
                        &mut tx,
                        job_id,
                        LogLevel::Warning,
                        &format!(
                            "{} after {} of {} operations: {why} {unknown}",
                            StoppedBy::words(job.stopped_by),
                            job.done,
                            job.total
                        ),
                    )
                    .await?;
                    JobState::Cancelled
                }
                Ended::Failed => JobState::Failed,
            }
        } else {
            fail_as(&mut tx, job_id, &format!("{why} {unknown}"), cut_off).await?;
            JobState::Failed
        };
        tx.commit().await?;
        changes.push(Change { state, ..job });
    }
    Ok(changes)
}

/// At startup: end every job that was running when the server stopped
/// ([`interrupt`]). The connections it was running over are gone.
pub async fn fail_interrupted(db: &PgPool) -> Result<u64, ApiError> {
    let ids = sqlx::query_scalar!("SELECT id FROM jobs WHERE state = 'running'")
        .fetch_all(db)
        .await?;
    let failed = interrupt(db, &ids, "the server stopped").await?;
    Ok(failed.len() as u64)
}

/// The job `id`, locked until the transaction ends.
async fn lock(tx: &mut PgConnection, id: i64) -> Result<Change, ApiError> {
    let job = sqlx::query!(
        r#"SELECT kind AS "kind: JobKind", agent_id, media_library_id,
                  state AS "state: JobState", operation_count, cancel_requested,
                  stopped_by AS "stopped_by: StoppedBy", corrupted,
                  (SELECT count(*) FROM job_results r
                   WHERE r.job_id = j.id AND r.outcome->>'status' = 'done') AS "done!"
           FROM jobs j WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(Change {
        job_id: id,
        kind: job.kind,
        agent_id: job.agent_id,
        media_library_id: job.media_library_id,
        state: job.state,
        done: job.done as u32,
        total: job.operation_count as u32,
        cancel_requested: job.cancel_requested,
        stopped_by: job.stopped_by,
        corrupted: job.corrupted,
    })
}

async fn change(tx: &mut PgConnection, id: i64) -> Result<Change, ApiError> {
    lock(tx, id).await
}

/// The job `id` as it is now, for telling browsers.
pub async fn current(db: &PgPool, id: i64) -> Result<Change, ApiError> {
    let mut tx = db.begin().await?;
    let change = lock(&mut tx, id).await?;
    tx.commit().await?;
    Ok(change)
}

async fn fail(tx: &mut PgConnection, id: i64, why: &str) -> Result<(), ApiError> {
    fail_as(tx, id, why, false).await
}

/// [`fail`], `cut_off` when its connection ended in the middle of it.
async fn fail_as(tx: &mut PgConnection, id: i64, why: &str, cut_off: bool) -> Result<(), ApiError> {
    let why = bounded(why);
    sqlx::query!(
        "UPDATE jobs SET state = 'failed', error = $2, cut_off = $3, finished_at = now(),
                         updated_at = now()
         WHERE id = $1",
        id,
        why,
        cut_off
    )
    .execute(&mut *tx)
    .await?;
    if ended(tx, id, cut_off).await? == Ended::Settled {
        log_end(tx, id, LogLevel::Error, &format!("failed: {why}")).await?;
    }
    Ok(())
}

/// The job `id` has just ended, in the transaction that ends it: what its
/// operations did to the files the server knows is recorded
/// ([`crate::holdings::job_ended`]), so the database says what the disk
/// has, however far the job got. `cut_off` when it ended because its
/// connection did, so what the operation it was in did isn't known. When
/// that panics or fails, the job is `failed` instead, with the line saying
/// so in its log ([`end`]), and the caller ends it no other way.
async fn ended(tx: &mut PgConnection, id: i64, cut_off: bool) -> Result<Ended, ApiError> {
    end::ended(tx, id, cut_off, 0).await
}

/// Add a line to the job's log, unless it has [`LOG_LINES_MAX`] already;
/// the last one it keeps says the rest were left out, as a warning. The job
/// is locked (or being made), so lines are counted without a race.
pub(crate) async fn log(
    tx: &mut PgConnection,
    id: i64,
    level: LogLevel,
    message: &str,
) -> Result<(), ApiError> {
    sqlx::query!(
        "INSERT INTO job_log (job_id, level, message)
         SELECT $1,
                CASE WHEN lines < $3::bigint - 1 THEN $4::log_level ELSE 'warning' END,
                CASE WHEN lines < $3::bigint - 1 THEN $2
                     ELSE 'later lines are left out: a log keeps ' || $3 || ' lines'
                END
         FROM (SELECT count(*) AS lines FROM job_log WHERE job_id = $1) AS logged
         WHERE lines < $3",
        id,
        bounded(message),
        LOG_LINES_MAX,
        level as LogLevel,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Add the line saying how the job ended, however long its log is.
async fn log_end(
    tx: &mut PgConnection,
    id: i64,
    level: LogLevel,
    message: &str,
) -> Result<(), ApiError> {
    sqlx::query!(
        "INSERT INTO job_log (job_id, level, message) VALUES ($1, $2, $3)",
        id,
        level as LogLevel,
        bounded(message)
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// `text`, cut at [`MESSAGE_MAX_BYTES`] (on a character's boundary, ending
/// in `…`) if it is longer.
pub fn bounded(text: &str) -> String {
    if text.len() <= MESSAGE_MAX_BYTES {
        return text.to_owned();
    }
    let mut end = MESSAGE_MAX_BYTES - '…'.len_utf8();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &text[..end])
}

/// An outcome the Agent reported, as it is stored: its message or note
/// [`bounded`], and one this server doesn't know as a failure.
fn bounded_outcome(outcome: &OperationOutcome) -> OperationOutcome {
    match outcome {
        OperationOutcome::Done {
            file,
            note,
            loudness,
            scanned,
            rip_check,
            surveyed,
            remaining,
        } => OperationOutcome::Done {
            file: file.clone(),
            note: note.as_deref().map(bounded),
            loudness: loudness.clone(),
            scanned: scanned.clone(),
            rip_check: rip_check.clone(),
            surveyed: surveyed.clone().map(|mut survey| {
                if survey.entries.len() > discurator_protocol::jobs::SURVEY_ENTRIES_MAX {
                    survey
                        .entries
                        .truncate(discurator_protocol::jobs::SURVEY_ENTRIES_MAX);
                    survey.truncated = true;
                }
                survey
            }),
            remaining: remaining
                .iter()
                .take(discurator_protocol::jobs::REMAINING_MAX)
                .map(|name| bounded(name))
                .collect(),
        },
        OperationOutcome::Refused { message } => OperationOutcome::Refused {
            message: bounded(message),
        },
        OperationOutcome::Corrupted {
            message,
            expected,
            found,
        } => OperationOutcome::Corrupted {
            message: bounded(message),
            expected: *expected,
            found: *found,
        },
        OperationOutcome::Failed { message } => OperationOutcome::Failed {
            message: bounded(message),
        },
        OperationOutcome::Unknown => OperationOutcome::Failed {
            message: "the Agent reported an outcome this server doesn't know".to_owned(),
        },
    }
}

fn name(state: JobState) -> &'static str {
    match state {
        JobState::Planned => "planned",
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Succeeded => "succeeded",
        JobState::Failed => "failed",
        JobState::Cancelled => "stopped",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remove_is_refused_anywhere_but_inside_the_trash() {
        let remove = |path: &str| {
            check_plan(
                "/srv/music/",
                &[Operation::Remove {
                    path: path.to_owned(),
                }],
            )
        };
        assert!(remove("/srv/music/.discurator-trash/2026-11-11T10-20-30Z").is_ok());
        assert!(remove("/srv/music/.discurator-trash/t/a.flac").is_ok());
        for path in [
            "/srv/music/.discurator-trash",
            "/srv/music/.discurator-trash/",
            "/srv/music/Utada Hikaru",
            "/srv/music/.discurator-trash/../Utada Hikaru",
            "/srv/music/.discurator-trash/t/..",
            "/srv/music/.discurator-trash/./t",
            "/srv/music/.discurator-trash//t",
            "/srv/music/.discurator-trash/t/",
            "/srv/musicals/.discurator-trash/t",
            "/srv/.discurator-trash/t",
        ] {
            assert!(
                matches!(remove(path), Err(ApiError::BadRequest(_))),
                "{path}"
            );
        }
    }
}
