//! Copying and moving Holdings between Media libraries (#57, ADR 0006).
//!
//! A **Transfer** puts byte-identical copies of a Holding's files at the
//! target library's rendered paths, checked by hash, into a Holding there:
//!
//! - **On one Agent** (both libraries on it), `transfer_copy` jobs copy the
//!   files, as hard links where both are on one filesystem.
//! - **Between Agents** the files are **relayed** through the server's
//!   [`Spool`], at most [`Spool::max_bytes`] at once: `transfer_upload`
//!   jobs on the source Agent send them (each carrying on from what the
//!   server has, so a file cut off part way isn't sent again from the
//!   start), and `transfer_download` jobs on the target Agent fetch them
//!   (carrying on from what is beside the destination), each checked by
//!   its SHA-256 at both ends. A job waiting for an offline Agent waits,
//!   and the Transfer with it.
//!
//! [`advance`] plans the next job whenever one ends: the files not placed
//! yet, so a Transfer cut off by a disconnect or a restart carries on
//! file by file, and an operation done before its outcome was lost is
//! found done when it is carried out again. A file an Agent refuses or
//! fails [`FAILURES_MAX`] times fails the Transfer, which can be retried. A
//! folder that can't be made counts for each file that was to go in it.
//!
//! **Room in the spool** (#1169) is what the unfinished Transfers' files in
//! it, or promised to it, leave. A cancelled Transfer gives its room back at
//! once ([`cancel`]). A failed one keeps what it sent, so that a retry
//! carries on, until another needs the room ([`make_room`]); its retry then
//! sends it again. A Transfer that finds no room is carried on by whichever
//! one frees some ([`wake`]), the oldest first. Only rows say what counts:
//! a file is removed from the spool once its row is committed as one that
//! isn't there ([`forget`]).
//!
//! A Transfer that **follows** ([`follow`]) sends a Mirror on another Agent
//! what it lacks, into a Holding it has. The server starts and ends those by
//! itself.
//!
//! A **copy** ends there, as a second Holding of the Release. A **move**
//! then switches: in one transaction the Holding takes the copy's library,
//! folder and files, and the copy the Holding's old ones ([`switch`]),
//! which a `remove_holding` job then moves to the source library's trash,
//! with the files the dry run chose to trash, removing each folder that
//! leaves empty. Nothing is rewritten in transit: where the target
//! library's tag settings differ, the Holding there shows "tags differ".

pub(crate) mod follow;
pub(crate) mod parts;
pub(crate) mod restore;
pub mod spool;

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use discurator_protocol::{Expect, Operation, OperationOutcome, Sha256};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

pub use self::spool::Spool;
use crate::{
    AppState,
    bulk::left_behind::{self, Fate, Found, LeftBehind, LeftBehindChoice, OwnMove},
    error::ApiError,
    events::LiveEvent,
    following::{
        hold::{self, HeldFor},
        speed::{Leg, Line, Mirror},
    },
    holdings::{self, LibraryFileKind, lock_library},
    jobs::{
        self, JobKind, JobState, NewJob,
        planner::{self, PlanStep},
    },
    listing::Order,
    media_libraries::{self, MediaLibrary},
    releases,
    stopped::StoppedBy,
    work_filters::{About, StartedBy, oldest_first},
};

/// A left behind file brought along, with its SHA-256.
pub type Brought = (LeftBehind, String);

/// A left behind file a move trashes: its path and SHA-256.
pub type Trashed = (String, String);

/// How often an Agent may refuse or fail one file before the Transfer
/// fails.
pub const FAILURES_MAX: i32 = 3;

/// The most files one job of a Transfer copies, sends or fetches.
pub const CHUNK: usize = 500;

/// Why one that follows is neither retried nor cancelled by hand.
const OWN: &str = "this Transfer is a Mirror's, which the server brings in step by itself";

/// The advisory lock on the spool's room, held from counting what is taken
/// until what is chosen is counted too. Taken after a Transfer's row and its
/// libraries', and nothing that holds it waits for another Transfer's row
/// ([`make_room`] skips those that are locked).
const SPOOL_LOCK: i64 = 7_331_169;

/// What a Transfer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "transfer_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TransferKind {
    /// A second Holding of the Release, in the target library.
    Copy,
    /// The same Holding, in the target library; the old files go to the
    /// source library's trash.
    Move,
    /// A Rip staged in a ripping Agent's spool, for a library elsewhere.
    Rip,
    /// What a Mirror on another Agent lacks of one Holding. The server makes
    /// these by itself, so a list has them only when asked for by kind, and
    /// they can't be retried or cancelled.
    Follow,
    /// Files put back in a library from its Mirror, the source library here:
    /// a Holding the target library had no longer, or files of one that were
    /// damaged or missing. Cancelling it removes a Holding it made.
    Restore,
}

/// Where a Transfer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "transfer_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TransferState {
    /// Its files are being copied, sent or fetched.
    Copying,
    /// A move's old files are going to the source library's trash.
    Removing,
    Succeeded,
    /// `error` says why; it can be retried.
    Failed,
    /// Stopped: `stopped_by` says who did.
    Cancelled,
}

/// What a Transfer that isn't moving waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitingOn {
    /// An Agent that's offline.
    Agent,
    /// Room for its files on the server, which others' take up.
    Space,
    /// The hours the target library may copy in.
    Hours,
    /// An Administrator: the target library is a Mirror that is paused.
    Admin,
    /// The next try: one of its Jobs was stopped by hand, and the target
    /// library, a Mirror, goes on in a while.
    Retry,
}

/// Where one of a Transfer's files is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "transfer_file_state", rename_all = "snake_case")]
enum FileState {
    Pending,
    Sending,
    Sent,
    Fetching,
    Placed,
}

/// A Transfer, with how far it has got.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Transfer {
    pub id: i64,
    pub kind: TransferKind,
    /// Between two Agents, through the server's spool.
    pub relayed: bool,
    pub state: TransferState,
    /// Who stopped it: `null` for one nobody did, and for one stopped before
    /// 1.9.
    pub stopped_by: Option<StoppedBy>,
    /// Why it failed, or why the server stopped it.
    pub error: Option<String>,
    pub source_agent_id: i64,
    pub target_agent_id: i64,
    /// `None` for a Rip, from its Agent's spool.
    pub source_media_library_id: Option<i64>,
    pub target_media_library_id: i64,
    /// The Holding copied or moved.
    pub holding_id: Option<i64>,
    /// The Holding its files go into: for a copy a new one, for a move the
    /// same one once it has switched.
    pub target_holding_id: Option<i64>,
    pub rip_id: Option<i64>,
    pub bulk_job_id: Option<i64>,
    /// Whether a move's Holding is in the target library now.
    pub switched: bool,
    /// What it is waiting for, for people: an Agent that's offline, the
    /// spool to have room.
    pub waiting_for: Option<String>,
    /// What kind of thing that is.
    pub waiting_on: Option<WaitingOn>,
    pub files: i64,
    pub bytes: i64,
    /// Placed at the destination, checked.
    pub placed: i64,
    pub placed_bytes: i64,
    /// In the server's spool, or on their way there.
    pub spooled: i64,
    pub created_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// Why it is to wait, while it is.
    #[serde(skip)]
    pub(crate) held: Option<HeldFor>,
}

/// A page of Transfers.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TransferPage {
    pub transfers: Vec<Transfer>,
    pub total: i64,
}

/// Which Transfers to list.
#[derive(Debug, Clone, Default)]
pub struct TransferFilter {
    /// Of these kinds; empty for all but [`TransferKind::Follow`].
    pub kinds: Vec<TransferKind>,
    pub states: Vec<TransferState>,
    /// About something that contains this ([`About`]).
    pub q: Option<String>,
    /// From or to a library of this Agent's.
    pub agent_id: Option<i64>,
    /// From or to this library.
    pub media_library_id: Option<i64>,
    pub holding_id: Option<i64>,
    /// Started by any of these; empty for anybody.
    pub started_by: Vec<StartedBy>,
    /// Newest first unless it is [`Order::Asc`].
    pub order: Option<Order>,
    pub limit: i64,
    pub offset: i64,
}

/// One of the Holding's files and where it goes, relative to each root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedFile {
    pub from: String,
    pub to: String,
    pub kind: LibraryFileKind,
    pub track_id: Option<i64>,
    pub rip_id: Option<i64>,
    pub size: i64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<String>,
    pub embedded_cover: Option<String>,
    pub tags_sha256: Option<String>,
}

/// Copying or moving one Holding, as things are now.
#[derive(Debug, Clone)]
pub struct Plan {
    pub release_id: i64,
    pub old_folder: String,
    pub number: u32,
    pub new_folder: String,
    pub files: Vec<PlannedFile>,
}

/// Work out copying the Holding `holding_id` of `source` into `target`, in
/// `tx`, which holds both libraries' locks: the folder the target's
/// patterns name for its Release with the lowest number free there, and
/// each file's path in it. 404 for no such Holding; 422 when two of its
/// files would go to one path.
pub async fn plan(
    tx: &mut PgConnection,
    source: &MediaLibrary,
    target: &MediaLibrary,
    holding_id: i64,
) -> Result<Plan, ApiError> {
    let holding = sqlx::query!(
        "SELECT release_id, folder FROM holdings WHERE id = $1 AND media_library_id = $2",
        holding_id,
        source.id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let release = releases::load(tx, holding.release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let naming = target.naming()?;
    let (number, layout) = holdings::finish::free_folder(tx, target, &naming, &release).await?;
    let rows = sqlx::query!(
        r#"SELECT path, kind AS "kind: LibraryFileKind", track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256
           FROM library_files WHERE holding_id = $1 ORDER BY path"#,
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(ApiError::Conflict("the Holding has no files".to_owned()));
    }
    let below = format!("{}/", holding.folder);
    let mut taken = HashSet::new();
    let mut files = Vec::with_capacity(rows.len());
    for row in rows {
        let rendered = match (row.kind, row.track_id) {
            (LibraryFileKind::Track, Some(track_id)) => layout
                .files
                .iter()
                .find(|file| file.track_id == track_id)
                .map(|file| holdings::rename::with_own_extension(&file.path, &row.path)),
            _ => None,
        };
        let to = rendered.unwrap_or_else(|| match row.path.strip_prefix(&below) {
            Some(rest) => format!("{}/{rest}", layout.folder),
            None => format!(
                "{}/{}",
                layout.folder,
                row.path.rsplit('/').next().unwrap_or(&row.path)
            ),
        });
        if !taken.insert(to.to_lowercase()) {
            return Err(ApiError::Unprocessable(format!(
                "two of the Holding's files would go to {to} in the target Media library (ignoring \
                 case): change its patterns, or the Tracks' titles"
            )));
        }
        files.push(PlannedFile {
            from: row.path,
            to,
            kind: row.kind,
            track_id: row.track_id,
            rip_id: row.rip_id,
            size: row.size,
            sha256: row.sha256,
            audio_sha256: row.audio_sha256,
            audio_format: row.audio_format,
            embedded_cover: row.embedded_cover,
            tags_sha256: row.tags_sha256,
        });
    }
    Ok(Plan {
        release_id: holding.release_id,
        old_folder: holding.folder,
        number,
        new_folder: layout.folder,
        files,
    })
}

/// What a move of `plan` leaves behind of what the survey `found` in the
/// old folder, under `choice`: brought along files go to the same place
/// under the new folder in the target library.
pub fn left_behind(plan: &Plan, found: &[Found], choice: LeftBehindChoice) -> Vec<LeftBehind> {
    // The target's paths, marked so that they never meet the source's.
    const THERE: &str = "\u{0}/";
    let moves: Vec<OwnMove> = plan
        .files
        .iter()
        .map(|file| OwnMove {
            from: file.from.clone(),
            to: format!("{THERE}{}", file.to),
            sha256: Sha256::from_hex(&file.sha256).unwrap_or(Sha256([0; 32])),
        })
        .collect();
    let (_, mut listed) = left_behind::plan(
        &plan.old_folder,
        &format!("{THERE}{}", plan.new_folder),
        &moves,
        &[],
        found,
        choice,
        "",
    );
    for entry in &mut listed {
        if let Some(to) = &entry.to {
            entry.to = to.strip_prefix(THERE).map(str::to_owned);
        }
        if let Some(why) = &entry.why {
            entry.why = Some(why.replace(THERE, ""));
        }
    }
    listed
}

/// Start a Transfer of `plan` from `source` into `target`, in `tx`, which
/// holds both libraries' locks: the Holding the files go into (reserving
/// its folder), and every file, the Holding's own and those `brought`
/// along (left behind files chosen to come, with the survey's hashes).
/// `trash` are the left behind files a move trashes. Its id; [`advance`]
/// it once `tx` is committed.
#[allow(clippy::too_many_arguments)]
pub async fn start(
    tx: &mut PgConnection,
    kind: TransferKind,
    source: &MediaLibrary,
    target: &MediaLibrary,
    holding_id: i64,
    plan: &Plan,
    brought: &[Brought],
    trash: &[Trashed],
    created_by: Option<i64>,
    bulk_job_id: Option<i64>,
    spool: &Spool,
) -> Result<i64, ApiError> {
    let relayed = source.agent_id != target.agent_id;
    if relayed && !spool.available() {
        return Err(ApiError::Unprocessable(
            "the Media libraries are on two Agents, and the server has no data directory to relay \
             files between them through (DISCURATOR_DATA_DIR)"
                .to_owned(),
        ));
    }
    let target_holding_id = sqlx::query_scalar!(
        "INSERT INTO holdings (release_id, media_library_id, number, folder)
         VALUES ($1, $2, $3, $4) RETURNING id",
        plan.release_id,
        target.id,
        plan.number as i32,
        plan.new_folder,
    )
    .fetch_one(&mut *tx)
    .await?;
    let trash: Vec<serde_json::Value> = trash
        .iter()
        .map(|(path, sha256)| serde_json::json!({"path": path, "sha256": sha256}))
        .collect();
    let id = sqlx::query_scalar!(
        "INSERT INTO transfers (kind, relayed, source_agent_id, source_media_library_id,
                                target_media_library_id, holding_id, target_holding_id, trash,
                                created_by, bulk_job_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING id",
        kind as TransferKind,
        relayed,
        source.agent_id,
        source.id,
        target.id,
        holding_id,
        target_holding_id,
        serde_json::Value::Array(trash),
        created_by,
        bulk_job_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    let root = source.root_path.trim_end_matches('/');
    let mut files: Vec<PlannedFile> = plan.files.clone();
    for (entry, sha256) in brought {
        let Some(to) = &entry.to else { continue };
        files.push(PlannedFile {
            from: entry.path.clone(),
            to: to.clone(),
            kind: LibraryFileKind::Extra,
            track_id: None,
            rip_id: None,
            size: entry.size.unwrap_or(0) as i64,
            sha256: sha256.clone(),
            audio_sha256: None,
            audio_format: None,
            embedded_cover: None,
            tags_sha256: None,
        });
    }
    for (position, file) in files.iter().enumerate() {
        sqlx::query!(
            "INSERT INTO transfer_files
                 (transfer_id, position, from_path, to_path, kind, track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)",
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
        )
        .execute(&mut *tx)
        .await?;
    }
    tracing::info!(
        transfer = id,
        ?kind,
        relayed,
        holding = holding_id,
        target = target.id,
        files = files.len(),
        "started a Transfer"
    );
    Ok(id)
}

/// Start delivering the Rip `rip_id`, which the Agent `agent_id` staged in
/// its spool as `spooled` says, to the library it is for, in `tx` (the
/// report's): its files go to the library's staging folder, where they are
/// staged and finished as any Rip's once they are all there.
pub async fn start_rip(
    tx: &mut PgConnection,
    agent_id: i64,
    rip_id: i64,
    report: &discurator_protocol::RipReport,
    spooled: &discurator_protocol::SpooledRip,
) -> Result<i64, crate::rips::RecordError> {
    use crate::rips::RecordError;
    let target = sqlx::query!(
        "SELECT agent_id FROM media_libraries WHERE id = $1 FOR KEY SHARE",
        spooled.media_library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    match target {
        None => {
            return Err(RecordError::Refused(format!(
                "there is no Media library {} for the spooled Rip",
                spooled.media_library_id
            )));
        }
        Some(target) if target.agent_id == agent_id => {
            return Err(RecordError::Refused(
                "the spooled Rip's Media library is this Agent's own: stage it there".to_owned(),
            ));
        }
        Some(_) => {}
    }
    let named = |file: &str| holdings::finish::plain_name(file) && !file.starts_with(".dsc-");
    if !holdings::finish::plain_name(&spooled.name)
        || spooled.tracks.is_empty()
        || !spooled.tracks.iter().all(|track| named(&track.file))
        || !spooled.extras.iter().all(|extra| named(&extra.file))
    {
        return Err(RecordError::Refused(
            "the spooled Rip's folder or files aren't plain names of their own".to_owned(),
        ));
    }
    let report_json = serde_json::to_value(report)
        .map_err(|error| RecordError::Refused(format!("the report can't be kept: {error}")))?;
    let id = sqlx::query_scalar!(
        "INSERT INTO transfers (kind, relayed, source_agent_id, target_media_library_id, rip_id,
                                spool_name, report)
         VALUES ('rip', true, $1, $2, $3, $4, $5) RETURNING id",
        agent_id,
        spooled.media_library_id,
        rip_id,
        spooled.name,
        report_json,
    )
    .fetch_one(&mut *tx)
    .await?;
    let folder = spooled.folder.trim_end_matches('/');
    let files = spooled
        .tracks
        .iter()
        .map(|track| (&track.file, &track.hashes, LibraryFileKind::Track))
        .chain(
            spooled
                .extras
                .iter()
                .map(|extra| (&extra.file, &extra.hashes, LibraryFileKind::Extra)),
        );
    for (position, (file, hashes, kind)) in files.enumerate() {
        sqlx::query!(
            "INSERT INTO transfer_files
                 (transfer_id, position, from_path, to_path, kind, rip_id, size, sha256,
                  audio_sha256, audio_format)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            id,
            position as i32,
            format!("{folder}/{file}"),
            format!(
                "{}/{}/{file}",
                discurator_protocol::rips::STAGING_FOLDER,
                spooled.name
            ),
            kind as LibraryFileKind,
            rip_id,
            hashes.size as i64,
            hashes.sha256.to_string(),
            hashes.audio_sha256.map(|sha| sha.to_string()),
            hashes.format.map(holdings::format_name),
        )
        .execute(&mut *tx)
        .await?;
    }
    tracing::info!(
        transfer = id,
        rip = rip_id,
        "started delivering a spooled Rip"
    );
    Ok(id)
}

/// The Transfer a job is of, if it is one's.
async fn of_job(db: &PgPool, job_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT transfer_id FROM transfer_jobs WHERE job_id = $1",
        job_id
    )
    .fetch_optional(db)
    .await
}

/// After a job ended: carry its Transfer on. In the background.
pub fn after_job(state: &AppState, change: jobs::Change) {
    if !change.state.is_finished() {
        return;
    }
    parts::after_job(state, change);
    let state = state.clone();
    tokio::spawn(async move {
        let outcome = async {
            if let Some(id) = of_job(&state.db, change.job_id).await? {
                advance(&state, id).await?;
            }
            Ok::<_, ApiError>(())
        }
        .await;
        if let Err(error) = outcome {
            tracing::error!(
                job = change.job_id,
                error = &error as &dyn std::error::Error,
                "couldn't carry a Transfer on"
            );
        }
    });
}

/// Whether `kind` is one of a Transfer's own jobs.
pub fn is_transfer_job(kind: JobKind) -> bool {
    matches!(
        kind,
        JobKind::TransferCopy
            | JobKind::TransferUpload
            | JobKind::TransferDownload
            | JobKind::TransferClearSpool
    )
}

/// The Transfer job `job_id` has ended, or reported late from its operation
/// `from` on (in `tx`, which holds it locked): each file it placed becomes
/// a row of the Holding it went into, and each file it had but didn't get
/// to waits for the next job.
pub async fn job_ended(tx: &mut PgConnection, job_id: i64, from: u32) -> Result<(), ApiError> {
    let job = sqlx::query!(
        r#"SELECT j.state AS "state: JobState", j.kind AS "kind: JobKind", j.root_path,
                  j.operations AS "operations: Json<Vec<Operation>>", tj.transfer_id
           FROM jobs j JOIN transfer_jobs tj ON tj.job_id = j.id WHERE j.id = $1"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(job) = job else { return Ok(()) };
    lock_followed(tx, job.transfer_id).await?;
    let transfer = sqlx::query!(
        r#"SELECT kind AS "kind: TransferKind", relayed, held, target_media_library_id,
                  target_holding_id
           FROM transfers WHERE id = $1 FOR UPDATE"#,
        job.transfer_id
    )
    .fetch_one(&mut *tx)
    .await?;
    lock_library(tx, transfer.target_media_library_id).await?;
    let following = transfer.kind == TransferKind::Follow;
    if following && !transfer.held && job.state == JobState::Cancelled && from == 0 {
        // By hand, that is: one whose files were taken back has none.
        let had_files = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM transfer_files WHERE job_id = $1) AS "had_files!""#,
            job_id
        )
        .fetch_one(&mut *tx)
        .await?;
        if had_files {
            crate::following::work::rest(tx, transfer.target_media_library_id).await?;
        }
    }
    let results = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1 AND operation >= $2 ORDER BY operation"#,
        job_id,
        from as i32
    )
    .fetch_all(&mut *tx)
    .await?;
    let files = sqlx::query!(
        "SELECT id, to_path FROM transfer_files WHERE transfer_id = $1",
        job.transfer_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let root = format!(
        "{}/",
        job.root_path.unwrap_or_default().trim_end_matches('/')
    );
    let by_target: HashMap<String, i64> = files
        .iter()
        .map(|file| (format!("{root}{}", file.to_path), file.id))
        .collect();
    for result in results {
        let Some(operation) = job.operations.0.get(result.operation as usize) else {
            continue;
        };
        if let Operation::Mkdir { path } = operation {
            // The trouble of every file it was to put in there, or to move
            // to the trash there: else nothing would count the tries.
            if !matches!(result.outcome.0, OperationOutcome::Done { .. }) && !transfer.held {
                sqlx::query!(
                    "UPDATE transfer_files SET failures = failures + 1, message = $2
                     WHERE job_id = $1 AND (starts_with($4 || to_path, $3)
                                            OR starts_with($4 || kept_path, $3))",
                    job_id,
                    result.outcome.0.message().map(jobs::bounded),
                    format!("{path}/"),
                    root,
                )
                .execute(&mut *tx)
                .await?;
            }
            continue;
        }
        let file_id = match operation {
            Operation::Copy { to, .. } | Operation::PlaceCopy { to, .. } => {
                by_target.get(to).copied()
            }
            Operation::Download { transfer_file, .. } | Operation::Upload { transfer_file, .. } => {
                Some(*transfer_file)
            }
            _ => None,
        };
        let Some(file_id) = file_id else { continue };
        if let Some(why) = operation.sends_whole_instead(&result.outcome.0) {
            let there = match &result.outcome.0 {
                OperationOutcome::Done { file, .. } => file.as_ref(),
                _ => None,
            };
            follow::whole_instead(tx, job_id, file_id, there, why).await?;
            continue;
        }
        match (&result.outcome.0, operation) {
            // The spool having all of it made it `sent` ([`receive`]), which
            // the Agent's word alone doesn't: the Transfer may have been
            // cancelled, or have given way, since.
            (OperationOutcome::Done { .. }, Operation::Upload { .. }) => {}
            // `holdings::files` has made the row, as for the Mirror's other
            // jobs. The source may have dropped the file from the Transfer
            // meanwhile.
            (OperationOutcome::Done { .. }, _) if following => {
                sqlx::query!(
                    "UPDATE transfer_files SET state = 'placed', job_id = NULL WHERE id = $1",
                    file_id
                )
                .execute(&mut *tx)
                .await?;
                parts::placed(tx, file_id).await?;
            }
            (OperationOutcome::Done { file, .. }, _) => {
                let new = placed(
                    tx,
                    file_id,
                    transfer.kind,
                    transfer.target_media_library_id,
                    transfer.target_holding_id,
                    file.as_ref().map(|file| file.sha256.to_string()),
                )
                .await?;
                if let (true, TransferKind::Restore, Some(holding_id)) =
                    (new, transfer.kind, transfer.target_holding_id)
                {
                    restore::placed(
                        tx,
                        job_id,
                        file_id,
                        transfer.target_media_library_id,
                        holding_id,
                        operation,
                        file.as_ref(),
                    )
                    .await?;
                }
            }
            // It was to stop, which says nothing against it.
            _ if transfer.held => {}
            (
                OperationOutcome::Failed { .. },
                Operation::Upload { .. } | Operation::Download { .. },
            ) if job.state == JobState::Cancelled => {}
            (outcome, operation) => {
                let refused = matches!(outcome, OperationOutcome::Refused { .. })
                    && crate::following::repairs::changes_known_file(operation);
                sqlx::query!(
                    // A job whose files were taken back fails at them for that.
                    "UPDATE transfer_files SET failures = failures + 1, message = $2, refused = $5
                     WHERE id = $1 AND (job_id = $3 OR NOT $4)",
                    file_id,
                    outcome.message().map(jobs::bounded),
                    job_id,
                    following || transfer.kind == TransferKind::Restore,
                    refused,
                )
                .execute(&mut *tx)
                .await?;
            }
        }
    }
    if job.state.is_finished() {
        // What it had and didn't get to waits for the next job.
        sqlx::query!(
            "UPDATE transfer_files SET job_id = NULL,
                 state = CASE WHEN state = 'sending' THEN 'pending'::transfer_file_state
                              WHEN state = 'fetching' AND $2 THEN 'sent'::transfer_file_state
                              WHEN state = 'fetching' THEN 'pending'::transfer_file_state
                              ELSE state END
             WHERE job_id = $1",
            job_id,
            transfer.relayed,
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// The file `file_id` is at its destination, as `sha256` says: a row of
/// the Holding it went into. Whether it wasn't known to be there before.
async fn placed(
    tx: &mut PgConnection,
    file_id: i64,
    kind: TransferKind,
    library_id: i64,
    holding_id: Option<i64>,
    sha256: Option<String>,
) -> Result<bool, ApiError> {
    let file = sqlx::query!(
        r#"SELECT to_path, kind AS "kind: LibraryFileKind", track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256,
                  state AS "state: FileState"
           FROM transfer_files WHERE id = $1"#,
        file_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if file.state == FileState::Placed {
        return Ok(false);
    }
    if sha256
        .as_deref()
        .is_some_and(|sha256| sha256 != file.sha256)
    {
        sqlx::query!(
            "UPDATE transfer_files SET failures = failures + 1,
                 message = 'what arrived isn''t the file sent' WHERE id = $1",
            file_id
        )
        .execute(&mut *tx)
        .await?;
        return Ok(false);
    }
    sqlx::query!(
        "UPDATE transfer_files SET state = 'placed', job_id = NULL WHERE id = $1",
        file_id
    )
    .execute(&mut *tx)
    .await?;
    parts::placed(tx, file_id).await?;
    // A Rip's files become staged files of the target library once all are
    // there (`advance`), and a restore's are recorded by [`restore::placed`].
    let (TransferKind::Copy | TransferKind::Move, Some(holding_id)) = (kind, holding_id) else {
        return Ok(true);
    };
    sqlx::query!(
        "INSERT INTO library_files
             (media_library_id, path, holding_id, kind, track_id, rip_id, size, sha256,
              audio_sha256, audio_format, embedded_cover, tags_sha256)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
         ON CONFLICT (media_library_id, path) DO NOTHING",
        library_id,
        file.to_path,
        holding_id,
        file.kind as LibraryFileKind,
        file.track_id,
        file.rip_id,
        file.size,
        file.sha256,
        file.audio_sha256,
        file.audio_format,
        file.embedded_cover,
        file.tags_sha256,
    )
    .execute(&mut *tx)
    .await?;
    Ok(true)
}

/// Lock the library the Transfer `id` goes to, if it is one that follows or a
/// restore, before its row ([`follow`]).
async fn lock_followed(tx: &mut PgConnection, id: i64) -> sqlx::Result<()> {
    let library = sqlx::query_scalar!(
        "SELECT target_media_library_id FROM transfers WHERE id = $1 AND kind IN ('follow', 'restore')",
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    match library {
        Some(library_id) => lock_library(tx, library_id).await,
        None => Ok(()),
    }
}

/// Lock both libraries of the Transfer `id` if it is a restore, before its row:
/// when it succeeds, the Mirror's Holding is tied to the source's ([`copied`]).
async fn lock_restoring(tx: &mut PgConnection, id: i64) -> sqlx::Result<()> {
    let libraries = sqlx::query_scalar!(
        r#"SELECT l.id AS "id!" FROM transfers t
           JOIN media_libraries l ON l.id IN (t.source_media_library_id, t.target_media_library_id)
           WHERE t.id = $1 AND t.kind = 'restore' ORDER BY l.id"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    for library_id in libraries {
        lock_library(tx, library_id).await?;
    }
    Ok(())
}

/// Carry the Transfer `id` on ([`carry_on`]), and then those that wait for
/// the room in the spool it may have freed ([`wake`]).
pub async fn advance(state: &AppState, id: i64) -> Result<(), ApiError> {
    if carry_on(state, id).await? {
        wake(state).await?;
    }
    Ok(())
}

/// Carry on each Transfer that waits for room in the spool and now fits,
/// the oldest first, and those that follow last: those between two Agents
/// with files to send and none being sent. One that can't be is logged, and
/// the next has its turn.
async fn wake(state: &AppState) -> Result<(), ApiError> {
    let online = state.connections.online();
    let mut after = 0;
    while let Some(id) = sqlx::query_scalar!(
        "SELECT t.id FROM transfers t
         CROSS JOIN LATERAL (SELECT f.size FROM transfer_files f
                             WHERE f.transfer_id = t.id AND f.state = 'pending'
                             ORDER BY f.position LIMIT 1) next
         CROSS JOIN (SELECT coalesce(sum(f.size), 0)::bigint AS used FROM transfer_files f
                     JOIN transfers t ON t.id = f.transfer_id
                     JOIN media_libraries l ON l.id = t.target_media_library_id
                     WHERE t.relayed AND t.state = 'copying'
                       AND f.state IN ('sending', 'sent', 'fetching')
                       AND NOT (t.kind = 'follow' AND (t.held OR NOT (
                           t.source_agent_id = ANY($3) AND l.agent_id = ANY($3))))) spool
         WHERE t.id > $1 AND t.relayed AND t.state = 'copying' AND t.kind <> 'follow'
           AND (spool.used = 0 OR next.size <= $2 - spool.used)
           AND NOT EXISTS (SELECT 1 FROM transfer_files f
                           WHERE f.transfer_id = t.id AND f.state = 'sending')
         ORDER BY t.id LIMIT 1",
        after,
        i64::try_from(state.transfer_spool.max_bytes).unwrap_or(i64::MAX),
        &online,
    )
    .fetch_optional(&state.db)
    .await?
    {
        after = id;
        if let Err(error) = carry_on(state, id).await {
            tracing::error!(
                transfer = id,
                error = &error as &dyn std::error::Error,
                "couldn't carry on a Transfer that waited for room in the spool"
            );
        }
    }
    // Those that follow take what the others leave, by rules of their own
    // ([`follow::room`]): at most one per following library.
    for id in sqlx::query_scalar!(
        "SELECT t.id FROM transfers t JOIN media_libraries l ON l.id = t.target_media_library_id
         WHERE t.kind = 'follow' AND t.state = 'copying' AND NOT t.held
           AND t.source_agent_id = ANY($1) AND l.agent_id = ANY($1)
           AND EXISTS (SELECT 1 FROM transfer_files f
                       WHERE f.transfer_id = t.id AND f.state = 'pending')
           AND NOT EXISTS (SELECT 1 FROM transfer_files f
                           WHERE f.transfer_id = t.id AND f.state = 'sending')
         ORDER BY t.id",
        &online,
    )
    .fetch_all(&state.db)
    .await?
    {
        if let Err(error) = carry_on(state, id).await {
            tracing::error!(
                transfer = id,
                error = &error as &dyn std::error::Error,
                "couldn't carry on a Transfer that waited for room in the spool"
            );
        }
    }
    Ok(())
}

/// Carry the Transfer `id` on: plan the jobs its files need next, and once
/// they are all placed, finish a copy, or switch a move and remove its old
/// files. A cancelled one's Holding is removed, once no job puts files in
/// it. Whether it goes through the spool, and so may have freed room there.
async fn carry_on(state: &AppState, id: i64) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    lock_restoring(&mut tx, id).await?;
    lock_followed(&mut tx, id).await?;
    let Some(transfer) = sqlx::query!(
        r#"SELECT kind AS "kind: TransferKind", relayed, held, state AS "state: TransferState",
                  source_agent_id, source_media_library_id, target_media_library_id,
                  holding_id, target_holding_id, old_holding_id, switched, repairs
           FROM transfers WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let source = match transfer.source_media_library_id {
        Some(source_id) => match media_libraries::get_in(&mut tx, source_id).await? {
            Some(source) => Some(source),
            None => return Ok(false),
        },
        None => None,
    };
    let Some(target) = media_libraries::get_in(&mut tx, transfer.target_media_library_id).await?
    else {
        return Ok(false);
    };
    let mut changes = Vec::new();
    let mut delivered = None;
    // What other Transfers had in the spool, whose room this one took.
    let mut gave_way = Room::default();
    let following = transfer.kind == TransferKind::Follow;
    let mut carried = follow::Carried::default();
    if transfer.relayed && transfer.state == TransferState::Copying {
        send_again(state, &mut tx, id).await?;
    }
    match transfer.state {
        TransferState::Copying if following => {
            let Some(source) = &source else {
                return Ok(false);
            };
            carried = follow::carry_on(&mut tx, id, source.id, &target, transfer.target_holding_id)
                .await?;
            let goes = carried.going && !carried.waits && !transfer.held;
            if let (true, Some(own)) = (goes, transfer.target_holding_id) {
                // Nothing waits in the spool, or for an Agent, that can't
                // go on.
                let online = |agent_id| state.connections.is_online(agent_id);
                if online(target.agent_id) {
                    follow::fetch(&mut tx, id, &target, own, &mut changes).await?;
                    if online(source.agent_id) {
                        send(
                            state,
                            &mut tx,
                            id,
                            (Some(source), source.agent_id),
                            true,
                            &mut changes,
                            &mut gave_way,
                        )
                        .await?;
                    }
                }
            }
        }
        TransferState::Copying => {
            if let Some(file) = sqlx::query!(
                "SELECT to_path, message FROM transfer_files
                 WHERE transfer_id = $1 AND failures >= $2 ORDER BY position LIMIT 1",
                id,
                FAILURES_MAX
            )
            .fetch_optional(&mut *tx)
            .await?
            {
                fail(
                    &mut tx,
                    id,
                    &format!(
                        "{} didn't get there: {}",
                        file.to_path,
                        file.message.as_deref().unwrap_or("it failed")
                    ),
                )
                .await?;
            } else {
                let left = sqlx::query_scalar!(
                    r#"SELECT count(*) AS "left!" FROM transfer_files
                       WHERE transfer_id = $1 AND state <> 'placed'"#,
                    id
                )
                .fetch_one(&mut *tx)
                .await?;
                let why_not = if transfer.kind == TransferKind::Restore && left > 0 {
                    restore::keep(&mut tx, id).await?;
                    restore::changed(&mut tx, id, target.id).await?
                } else {
                    None
                };
                match (left, &source) {
                    (0, _) if transfer.kind == TransferKind::Rip => {
                        delivered =
                            deliver(&mut tx, id, transfer.source_agent_id, &target, &mut changes)
                                .await?;
                    }
                    (0, Some(source)) => {
                        copied(state, &mut tx, id, source, &target, &mut changes).await?;
                    }
                    _ if let Some(why) = why_not => fail(&mut tx, id, &why).await?,
                    (_, _) if transfer.relayed => {
                        relay(
                            state,
                            &mut tx,
                            id,
                            (source.as_ref(), transfer.source_agent_id),
                            &target,
                            &mut changes,
                            &mut gave_way,
                        )
                        .await?;
                    }
                    (_, Some(source)) => {
                        let restores = transfer.kind == TransferKind::Restore;
                        copy(&mut tx, id, source, &target, restores, &mut changes).await?;
                    }
                    (_, None) => {}
                }
            }
        }
        TransferState::Removing => {
            let removal = sqlx::query!(
                r#"SELECT j.state AS "state: JobState", j.error
                   FROM transfer_jobs tj JOIN jobs j ON j.id = tj.job_id
                   WHERE tj.transfer_id = $1 AND j.kind = 'remove_holding'
                   ORDER BY j.id DESC LIMIT 1"#,
                id
            )
            .fetch_optional(&mut *tx)
            .await?;
            let old_files =
                match transfer.old_holding_id {
                    Some(old) => sqlx::query_scalar!(
                        r#"SELECT count(*) AS "files!" FROM library_files WHERE holding_id = $1"#,
                        old
                    )
                    .fetch_one(&mut *tx)
                    .await?,
                    None => 0,
                };
            match removal {
                Some(removal) if !removal.state.is_finished() => {}
                Some(_) | None if old_files == 0 => {
                    sqlx::query!(
                        "UPDATE transfers SET state = 'succeeded', finished_at = now(),
                             updated_at = now() WHERE id = $1",
                        id
                    )
                    .execute(&mut *tx)
                    .await?;
                }
                Some(removal) => {
                    fail(
                        &mut tx,
                        id,
                        &format!(
                            "the old files weren't all moved to the trash: {}",
                            removal.error.as_deref().unwrap_or("retry to carry on")
                        ),
                    )
                    .await?;
                }
                None => match &source {
                    Some(source) => {
                        if let Err(error) = remove_old(&mut tx, id, source, &mut changes).await {
                            fail(&mut tx, id, &error.to_string()).await?;
                        }
                    }
                    None => fail(&mut tx, id, "the source Media library is gone").await?,
                },
            }
        }
        TransferState::Succeeded | TransferState::Failed | TransferState::Cancelled => {}
    }
    tx.commit().await?;
    for file in &carried.dropped {
        state.transfer_spool.remove(*file);
    }
    if transfer.relayed {
        forget_placed(state, id).await?;
    }
    if following {
        forget_unknown(state).await?;
    }
    if !gave_way.files.is_empty() {
        forget(state, &gave_way.files).await?;
        for failed in gave_way_of(&state.db, &gave_way.files).await? {
            publish(state, failed).await?;
        }
    }
    if transfer.relayed {
        // Before what was placed is removed, so that its folders are empty.
        parts::clear_or_log(state, target.id).await;
    }
    if transfer.state == TransferState::Cancelled
        && !following
        && !transfer.repairs
        && let Some(holding_id) = transfer.target_holding_id
    {
        remove_cancelled(state, id, holding_id).await?;
    }
    // A Rip delivered is finished as its session's User chose.
    if let Some((rip_id, verdict)) = delivered {
        let finish = sqlx::query_scalar!(
            "SELECT finish FROM rip_sessions WHERE rip_id = $1 ORDER BY id DESC LIMIT 1",
            rip_id
        )
        .fetch_optional(&state.db)
        .await?
        .flatten()
        .and_then(|finish| serde_json::from_value(finish).ok())
        .unwrap_or(holdings::finish::FinishInput::New {});
        holdings::finish::finish_staged_as(state, rip_id, verdict, finish).await;
        if let Some(release_id) = sqlx::query_scalar!(
            "SELECT d.release_id FROM rips r JOIN discs d ON d.id = r.disc_id WHERE r.id = $1",
            rip_id
        )
        .fetch_optional(&state.db)
        .await?
        {
            state.events.publish(LiveEvent::HoldingsChanged {
                release_id,
                media_library_id: target.id,
            });
        }
        holdings::rip_changed(state, rip_id).await?;
    }
    for change in changes {
        state.events.publish(change.event());
        holdings::nudge(state, change.agent_id);
    }
    for job_id in carried.jobs.into_iter().chain(gave_way.jobs) {
        // Its files were taken back.
        if let Err(error) = stop(state, job_id, StoppedBy::Server).await {
            tracing::error!(
                job = job_id,
                error = &error as &dyn std::error::Error,
                "couldn't stop a job whose files gave way"
            );
        }
    }
    if following {
        if carried.waits && !transfer.held {
            hold::look(state, target.id).await?;
        }
        if transfer.state == TransferState::Copying && !carried.going {
            crate::following::sent(state, target.id);
        }
    } else {
        publish(state, id).await?;
    }
    Ok(transfer.relayed)
}

/// Forget from the spool the files of the Transfer `id` that are placed.
async fn forget_placed(state: &AppState, id: i64) -> sqlx::Result<()> {
    for file in sqlx::query_scalar!(
        "SELECT id FROM transfer_files WHERE transfer_id = $1 AND state = 'placed'",
        id
    )
    .fetch_all(&state.db)
    .await?
    {
        state.transfer_spool.remove(file);
    }
    Ok(())
}

/// Forget from the spool what no Transfer's file has the id of: one whose
/// audio was left out, and that is sent whole instead
/// ([`follow::whole_instead`]).
async fn forget_unknown(state: &AppState) -> Result<(), ApiError> {
    let there = spooled(state).await?;
    if there.is_empty() {
        return Ok(());
    }
    // Read after the folder: a file gets there only once it has its row.
    let unknown = sqlx::query_scalar!(
        r#"SELECT there.id AS "id!" FROM unnest($1::bigint[]) there (id)
           WHERE NOT EXISTS (SELECT 1 FROM transfer_files f WHERE f.id = there.id)"#,
        &there
    )
    .fetch_all(&state.db)
    .await?;
    for file in unknown {
        state.transfer_spool.remove(file);
    }
    Ok(())
}

/// The Transfer files the spool has something of.
async fn spooled(state: &AppState) -> Result<Vec<i64>, ApiError> {
    let spool = state.transfer_spool.clone();
    tokio::task::spawn_blocking(move || spool.files())
        .await
        .map_err(|error| ApiError::Internal(error.into()))?
        .map_err(|error| ApiError::Internal(error.into()))
}

/// Forget from the spool those of the Transfer files `files` that aren't
/// in it as far as their rows say. Each row is locked meanwhile, so a piece
/// that arrives for one sent again ([`receive`]) comes before or after.
async fn forget(state: &AppState, files: &[i64]) -> sqlx::Result<()> {
    let mut tx = state.db.begin().await?;
    let gone = sqlx::query_scalar!(
        "SELECT id FROM transfer_files
         WHERE id = ANY($1) AND state IN ('pending', 'placed') ORDER BY id FOR UPDATE",
        files
    )
    .fetch_all(&mut *tx)
    .await?;
    for file in gone {
        state.transfer_spool.remove(file);
    }
    tx.commit().await
}

/// The Transfers the files `files` are of, for those who list them: not a
/// Mirror's.
async fn gave_way_of(db: &PgPool, files: &[i64]) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT DISTINCT f.transfer_id FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
         WHERE f.id = ANY($1) AND t.kind <> 'follow' ORDER BY f.transfer_id",
        files
    )
    .fetch_all(db)
    .await
}

/// Remove what the cancelled Transfer `id` placed, as a Holding removed is,
/// once none of its jobs can put another file there: this is asked again as
/// each of them ends, and as the removal does, for a file the Agent
/// reported late. A removal that didn't succeed isn't tried again: the
/// Holding is there to be removed by hand.
async fn remove_cancelled(state: &AppState, id: i64, holding_id: i64) -> Result<(), ApiError> {
    let jobs = sqlx::query!(
        r#"SELECT coalesce(bool_or(j.state IN ('planned', 'queued', 'running')), false)
                      AS "pending!",
                  coalesce(bool_or(j.kind = 'remove_holding'
                                   AND j.state IN ('failed', 'cancelled')), false)
                      AS "removal_failed!"
           FROM transfer_jobs tj JOIN jobs j ON j.id = tj.job_id WHERE tj.transfer_id = $1"#,
        id
    )
    .fetch_one(&state.db)
    .await?;
    if jobs.pending || jobs.removal_failed {
        return Ok(());
    }
    match holdings::remove::remove_for(state, holding_id, None, Some(id)).await {
        Ok(_) => Ok(()),
        // Gone, or a job of its own is on it already.
        Err(ApiError::Conflict(_) | ApiError::NotFound) => Ok(()),
        Err(error) => Err(error),
    }
}

async fn publish(state: &AppState, id: i64) -> sqlx::Result<()> {
    if let Some(row) = sqlx::query!(
        "SELECT t.source_media_library_id, t.target_media_library_id, t.bulk_job_id,
                b.media_library_id AS \"bulk_library_id?\"
         FROM transfers t LEFT JOIN bulk_jobs b ON b.id = t.bulk_job_id WHERE t.id = $1",
        id
    )
    .fetch_optional(&state.db)
    .await?
    {
        state.events.publish(LiveEvent::TransferChanged {
            transfer_id: id,
            source_media_library_id: row.source_media_library_id,
            target_media_library_id: row.target_media_library_id,
        });
        // A move ends with its Holding in another library.
        for library_id in [
            row.source_media_library_id,
            Some(row.target_media_library_id),
        ]
        .into_iter()
        .flatten()
        {
            crate::following::changed(state, library_id);
        }
        if let (Some(bulk_job_id), Some(media_library_id)) = (row.bulk_job_id, row.bulk_library_id)
        {
            state.events.publish(LiveEvent::BulkJobChanged {
                bulk_job_id,
                media_library_id,
            });
        }
    }
    Ok(())
}

async fn fail(tx: &mut PgConnection, id: i64, why: &str) -> sqlx::Result<()> {
    tracing::warn!(transfer = id, why, "a Transfer failed");
    sqlx::query!(
        "UPDATE transfers SET state = 'failed', error = $2, finished_at = now(), updated_at = now()
         WHERE id = $1",
        id,
        jobs::bounded(why)
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Each folder `paths` (relative) need made, shallowest first.
fn folders(paths: &[&str]) -> Vec<String> {
    let mut folders: BTreeSet<&str> = BTreeSet::new();
    for path in paths {
        if let Some((folder, _)) = path.rsplit_once('/') {
            folders.insert(folder);
        }
    }
    folders.into_iter().map(str::to_owned).collect()
}

/// Plan the next `transfer_copy` job of the Transfer `id`, between two
/// libraries on one Agent, if none is pending. What `restores` puts files back
/// by copies of their own, which take the place of what they may.
async fn copy(
    tx: &mut PgConnection,
    id: i64,
    source: &MediaLibrary,
    target: &MediaLibrary,
    restores: bool,
    changes: &mut Vec<jobs::Change>,
) -> Result<(), ApiError> {
    if busy(tx, id, FileState::Fetching).await? {
        return Ok(());
    }
    let files = sqlx::query!(
        "SELECT id, from_path, to_path, sha256, replaces_sha256, kept_path FROM transfer_files
         WHERE transfer_id = $1 AND state = 'pending' ORDER BY position LIMIT $2",
        id,
        CHUNK as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    if files.is_empty() {
        return Ok(());
    }
    let root = target.root_path.trim_end_matches('/');
    let to: Vec<&str> = files
        .iter()
        .flat_map(|file| std::iter::once(file.to_path.as_str()).chain(file.kept_path.as_deref()))
        .collect();
    let mut operations: Vec<Operation> = folders(&to)
        .into_iter()
        .map(|folder| Operation::Mkdir {
            path: format!("{root}/{folder}"),
        })
        .collect();
    for file in &files {
        let (from, to) = (file.from_path.clone(), format!("{root}/{}", file.to_path));
        let expect = Expect::Sha256(sha(&file.sha256)?);
        let (old, kept) = (file.replaces_sha256.as_deref(), file.kept_path.as_deref());
        operations.push(if restores {
            Operation::PlaceCopy {
                from,
                to,
                expect,
                replaces: restore::replaces(root, old, kept)?,
            }
        } else {
            Operation::Copy { from, to, expect }
        });
    }
    let change = jobs::create_with(
        tx,
        NewJob {
            kind: JobKind::TransferCopy,
            agent_id: target.agent_id,
            media_library_id: target.id,
            root_path: target.root_path.clone(),
            operations,
            created_by: None,
        },
        Some(source),
        true,
    )
    .await?;
    if restores {
        restore::about(tx, id, change.job_id).await?;
    }
    let ids: Vec<i64> = files.iter().map(|file| file.id).collect();
    hand(tx, id, change.job_id, &ids, FileState::Fetching).await?;
    changes.push(change);
    Ok(())
}

/// What the Transfer `id` sent and the spool doesn't have whole any more is
/// to be sent again: a database restored without its data directory, or a
/// file removed by hand (#1279). One a job is fetching waits until that ends.
async fn send_again(state: &AppState, tx: &mut PgConnection, id: i64) -> sqlx::Result<()> {
    let sent = sqlx::query!(
        "SELECT id, size FROM transfer_files WHERE transfer_id = $1 AND state = 'sent'",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let lost: Vec<i64> = sent
        .into_iter()
        .filter(|file| state.transfer_spool.received(file.id) < file.size as u64)
        .map(|file| file.id)
        .collect();
    if lost.is_empty() {
        return Ok(());
    }
    tracing::warn!(
        transfer = id,
        files = lost.len(),
        "the spool lost files of a Transfer: they are sent again"
    );
    for file in &lost {
        // Part of one is no start for the next: nothing says it is the same.
        state.transfer_spool.remove(*file);
    }
    sqlx::query!(
        "UPDATE transfer_files SET state = 'pending' WHERE id = ANY($1)",
        &lost
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Plan the next jobs of the relayed Transfer `id`: fetching what the spool
/// has, and sending what fits in it. `gave_way` gets the files of failed
/// Transfers whose room it took, to [`forget`] once `tx` is committed.
async fn relay(
    state: &AppState,
    tx: &mut PgConnection,
    id: i64,
    (source, source_agent_id): (Option<&MediaLibrary>, i64),
    target: &MediaLibrary,
    changes: &mut Vec<jobs::Change>,
    gave_way: &mut Room,
) -> Result<(), ApiError> {
    if !busy(tx, id, FileState::Fetching).await? {
        let files = sqlx::query!(
            "SELECT f.id, f.to_path, f.sha256, f.replaces_sha256, f.kept_path,
                    t.kind = 'restore' AS \"restores!\"
             FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
             WHERE f.transfer_id = $1 AND f.state = 'sent' ORDER BY f.position LIMIT $2",
            id,
            CHUNK as i64
        )
        .fetch_all(&mut *tx)
        .await?;
        if !files.is_empty() {
            let root = target.root_path.trim_end_matches('/');
            let to: Vec<&str> = files
                .iter()
                .flat_map(|file| {
                    std::iter::once(file.to_path.as_str()).chain(file.kept_path.as_deref())
                })
                .collect();
            let mut operations: Vec<Operation> = folders(&to)
                .into_iter()
                .map(|folder| Operation::Mkdir {
                    path: format!("{root}/{folder}"),
                })
                .collect();
            for file in &files {
                operations.push(Operation::Download {
                    transfer_file: file.id,
                    to: format!("{root}/{}", file.to_path),
                    sha256: sha(&file.sha256)?,
                    replaces: restore::replaces(
                        root,
                        file.replaces_sha256.as_deref(),
                        file.kept_path.as_deref(),
                    )?,
                    metadata_only: false,
                });
            }
            let change = jobs::create_in(
                tx,
                NewJob {
                    kind: JobKind::TransferDownload,
                    agent_id: target.agent_id,
                    media_library_id: target.id,
                    root_path: target.root_path.clone(),
                    operations,
                    created_by: None,
                },
                true,
            )
            .await?;
            if files.iter().any(|file| file.restores) {
                restore::about(tx, id, change.job_id).await?;
            }
            let ids: Vec<i64> = files.iter().map(|file| file.id).collect();
            hand(tx, id, change.job_id, &ids, FileState::Fetching).await?;
            parts::expected(tx, target.id, &ids).await?;
            changes.push(change);
        }
    }
    send(
        state,
        tx,
        id,
        (source, source_agent_id),
        false,
        changes,
        gave_way,
    )
    .await
}

/// Plan sending the files of the relayed Transfer `id` that fit in the
/// spool, if none is being sent. `following` says that it is one of
/// [`follow`]'s, which leaves room for the others.
async fn send(
    state: &AppState,
    tx: &mut PgConnection,
    id: i64,
    (source, source_agent_id): (Option<&MediaLibrary>, i64),
    following: bool,
    changes: &mut Vec<jobs::Change>,
    gave_way: &mut Room,
) -> Result<(), ApiError> {
    if busy(tx, id, FileState::Sending).await? {
        return Ok(());
    }
    sqlx::query!("SELECT pg_advisory_xact_lock($1)", SPOOL_LOCK)
        .execute(&mut *tx)
        .await?;
    let online = state.connections.online();
    // What the spool holds or is promised, over every Transfer under way,
    // and what those left in it that give way to this one.
    let spool = sqlx::query!(
        r#"SELECT coalesce(sum(f.size) FILTER (WHERE NOT t.idle), 0)::bigint AS "used!",
                  coalesce(sum(f.size) FILTER (WHERE t.idle), 0)::bigint AS "idle!"
           FROM transfer_files f
           JOIN (SELECT t.id, t.state = 'failed' OR (t.kind = 'follow' AND (t.held OR NOT (
                            t.source_agent_id = ANY($1) AND l.agent_id = ANY($1)))) AS idle
                 FROM transfers t JOIN media_libraries l ON l.id = t.target_media_library_id
                 WHERE t.relayed AND t.state IN ('copying', 'failed')) t ON t.id = f.transfer_id
           WHERE f.state IN ('sending', 'sent', 'fetching')"#,
        &online,
    )
    .fetch_one(&mut *tx)
    .await?;
    let (used, idle) = (spool.used as u64, spool.idle as u64);
    let pending = sqlx::query!(
        "SELECT id, from_path, sha256, size, whole_size FROM transfer_files
         WHERE transfer_id = $1 AND state = 'pending' ORDER BY position LIMIT $2",
        id,
        CHUNK as i64
    )
    .fetch_all(&mut *tx)
    .await?;
    let max = state.transfer_spool.max_bytes;
    let free = max.saturating_sub(used);
    let mut room = free;
    let mut alone = true;
    if following {
        let Some(own) = follow::room(tx, max, used, &online).await? else {
            return Ok(());
        };
        room = own.bytes;
        alone = own.alone;
    }
    let mut chosen = Vec::new();
    for file in &pending {
        let size = file.size as u64;
        // A file bigger than the spool goes through on its own, and so does
        // one of a Mirror's bigger than its half.
        let goes_alone = alone && chosen.is_empty() && (used == 0 || (following && size <= free));
        if size <= room || goes_alone {
            room = room.saturating_sub(size);
            chosen.push(file);
        } else {
            break;
        }
    }
    if chosen.is_empty() {
        return Ok(());
    }
    let wanted: u64 = chosen.iter().map(|file| file.size as u64).sum();
    let over = (used + idle + wanted).saturating_sub(max);
    if over > 0 && idle > 0 {
        let gone = make_room(tx, id, over.min(idle), &online).await?;
        if gone.bytes < over.min(idle) {
            // One of those is being retried, cancelled or carried on right
            // now, which carries this one on when it's done.
            gave_way.add(gone);
            return Ok(());
        }
        gave_way.add(gone);
    }
    let operations = chosen
        .iter()
        .map(|file| {
            Ok(Operation::Upload {
                path: file.from_path.clone(),
                expect: Expect::Sha256(sha(&file.sha256)?),
                transfer_file: file.id,
                metadata_only: file.whole_size.is_some(),
            })
        })
        .collect::<Result<Vec<_>, ApiError>>()?;
    let change = match source {
        Some(source) => {
            jobs::create_in(
                tx,
                NewJob {
                    kind: JobKind::TransferUpload,
                    agent_id: source.agent_id,
                    media_library_id: source.id,
                    root_path: source.root_path.clone(),
                    operations,
                    created_by: None,
                },
                true,
            )
            .await?
        }
        // A Rip, from the Agent's spool.
        None => {
            jobs::create_for_agent_in(tx, JobKind::TransferUpload, source_agent_id, operations)
                .await?
        }
    };
    let ids: Vec<i64> = chosen.iter().map(|file| file.id).collect();
    hand(tx, id, change.job_id, &ids, FileState::Sending).await?;
    changes.push(change);
    Ok(())
}

/// What [`make_room`] took from other Transfers.
#[derive(Default)]
struct Room {
    files: Vec<i64>,
    bytes: u64,
    /// The jobs under way that had some of them, to [`stop`].
    jobs: Vec<i64>,
}

impl Room {
    fn add(&mut self, more: Room) {
        self.files.extend(more.files);
        self.bytes += more.bytes;
        self.jobs.extend(more.jobs);
    }
}

/// Take at least `bytes` of the spool from failed Transfers, the one that
/// failed first going first and wholly: their retry sends the files again.
/// Those that follow and wait for an Agent that isn't in `online`, or are
/// held, give way before them, but for the Transfer `id` itself. Less when some are locked,
/// since one of those may be going again.
async fn make_room(
    tx: &mut PgConnection,
    id: i64,
    bytes: u64,
    online: &[i64],
) -> sqlx::Result<Room> {
    let mut room = Room::default();
    let failed = sqlx::query_scalar!(
        "SELECT t.id FROM transfers t JOIN media_libraries l ON l.id = t.target_media_library_id
         WHERE t.relayed AND t.id <> $1
           AND (t.state = 'failed' OR (t.kind = 'follow' AND t.state = 'copying' AND (
                    t.held OR NOT (t.source_agent_id = ANY($2) AND l.agent_id = ANY($2)))))
           AND EXISTS (SELECT 1 FROM transfer_files f WHERE f.transfer_id = t.id
                       AND f.state IN ('sending', 'sent', 'fetching'))
         ORDER BY t.finished_at NULLS FIRST, t.id FOR UPDATE OF t SKIP LOCKED",
        id,
        online,
    )
    .fetch_all(&mut *tx)
    .await?;
    for id in failed {
        if room.bytes >= bytes {
            break;
        }
        let files = give_back(tx, id).await?;
        tracing::info!(
            transfer = id,
            bytes = files.bytes,
            "a Transfer's files in the spool give way to another's"
        );
        room.add(files);
    }
    Ok(room)
}

/// The Transfer `id`, which `tx` holds locked, gives its room in the spool
/// back: its files that aren't placed wait to be sent as if none had been.
/// A job that is sending or fetching one now loses it: [`receive`] takes no
/// more of it, and the server doesn't hand it out. They are all in the
/// answer, to [`forget`] once `tx` is committed, since the spool can have
/// part of one that isn't counted.
async fn give_back(tx: &mut PgConnection, id: i64) -> sqlx::Result<Room> {
    let files = sqlx::query!(
        r#"WITH held AS (
               SELECT id, state IN ('sending', 'sent', 'fetching') AS counted, job_id
               FROM transfer_files WHERE transfer_id = $1 AND state <> 'placed'
               ORDER BY id FOR UPDATE)
           UPDATE transfer_files f SET state = 'pending', job_id = NULL
           FROM held WHERE f.id = held.id
           RETURNING f.id, f.size, held.counted AS "counted!", held.job_id"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let jobs: BTreeSet<i64> = files.iter().filter_map(|file| file.job_id).collect();
    Ok(Room {
        jobs: jobs.into_iter().collect(),
        bytes: files
            .iter()
            .filter(|file| file.counted)
            .map(|file| file.size as u64)
            .sum(),
        files: files.into_iter().map(|file| file.id).collect(),
    })
}

/// Every file of the Rip Transfer `id` is in the target library's staging
/// folder: they become the Rip's staged files there, as if staged there
/// (`finish::stage`, which checks them as it checks any), and a job clears
/// the Rip from its Agent's spool. The Rip and its verdict, to finish it
/// once `tx` is committed; `None` if the staging was refused (then the
/// Transfer fails).
async fn deliver(
    tx: &mut PgConnection,
    id: i64,
    source_agent_id: i64,
    target: &MediaLibrary,
    changes: &mut Vec<jobs::Change>,
) -> Result<Option<(i64, discurator_protocol::Verdict)>, ApiError> {
    let row = sqlx::query!(
        r#"SELECT t.rip_id, t.spool_name, t.report, r.medium_id,
                  r.verdict AS "verdict?: crate::rips::DbVerdict"
           FROM transfers t LEFT JOIN rips r ON r.id = t.rip_id WHERE t.id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    // The verdict is the Rip's, as the server judged it: the report has the
    // Agent's, by the rule the Agent knows (#1357).
    let (Some(rip_id), Some(medium_id), Some(verdict), Some(name), Some(report)) = (
        row.rip_id,
        row.medium_id,
        row.verdict,
        row.spool_name,
        row.report,
    ) else {
        fail(tx, id, "the Rip is gone").await?;
        return Ok(None);
    };
    let mut report: discurator_protocol::RipReport = serde_json::from_value(report)
        .map_err(|error| ApiError::Internal(anyhow::anyhow!("a stored Rip report: {error}")))?;
    let Some(spooled) = report.spooled.take() else {
        fail(tx, id, "the Rip's report has no spooled files").await?;
        return Ok(None);
    };
    report.staged = Some(discurator_protocol::StagedFiles {
        media_library_id: target.id,
        folder: format!(
            "{}/{}/{name}",
            target.root_path.trim_end_matches('/'),
            discurator_protocol::rips::STAGING_FOLDER
        ),
        tracks: spooled.tracks.clone(),
        extras: spooled.extras.clone(),
    });
    match holdings::finish::stage(tx, target.agent_id, rip_id, medium_id, &report).await {
        Ok(()) => {}
        Err(crate::rips::RecordError::Refused(why)) => {
            fail(
                tx,
                id,
                &format!("the delivered files couldn't be staged: {why}"),
            )
            .await?;
            return Ok(None);
        }
        Err(crate::rips::RecordError::Database(error)) => return Err(error.into()),
    }
    let files = spooled
        .tracks
        .iter()
        .map(|track| (&track.file, track.hashes.sha256))
        .chain(
            spooled
                .extras
                .iter()
                .map(|extra| (&extra.file, extra.hashes.sha256)),
        )
        .map(|(file, sha256)| discurator_protocol::SpooledFile {
            file: file.clone(),
            sha256,
        })
        .collect();
    let change = jobs::create_for_agent_in(
        tx,
        JobKind::TransferClearSpool,
        source_agent_id,
        vec![Operation::ClearSpool { name, files }],
    )
    .await?;
    sqlx::query!(
        "INSERT INTO transfer_jobs (job_id, transfer_id) VALUES ($1, $2)",
        change.job_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    changes.push(change);
    sqlx::query!(
        "UPDATE transfers SET state = 'succeeded', finished_at = now(), updated_at = now()
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some((rip_id, verdict.into())))
}

/// Whether a job of the Transfer `id` has files in `state` still.
async fn busy(tx: &mut PgConnection, id: i64, state: FileState) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM transfer_files
                          WHERE transfer_id = $1 AND state = $2) AS "busy!""#,
        id,
        state as FileState
    )
    .fetch_one(&mut *tx)
    .await
}

/// The job `job_id` of the Transfer `id` has the files `ids`, now `state`.
async fn hand(
    tx: &mut PgConnection,
    id: i64,
    job_id: i64,
    ids: &[i64],
    state: FileState,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO transfer_jobs (job_id, transfer_id) VALUES ($1, $2)",
        job_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE transfer_files SET state = $3, job_id = $2 WHERE id = ANY($1)",
        ids,
        job_id,
        state as FileState
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

fn sha(hex: &str) -> Result<Sha256, ApiError> {
    Sha256::from_hex(hex)
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("a stored SHA-256 isn't one: {hex}")))
}

/// Every file of the Transfer `id` is placed: a copy has succeeded; a move
/// switches and removes its old files.
async fn copied(
    state: &AppState,
    tx: &mut PgConnection,
    id: i64,
    source: &MediaLibrary,
    target: &MediaLibrary,
    changes: &mut Vec<jobs::Change>,
) -> Result<(), ApiError> {
    let transfer = sqlx::query!(
        r#"SELECT kind AS "kind: TransferKind", holding_id, target_holding_id, switched
           FROM transfers WHERE id = $1"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    match transfer.kind {
        TransferKind::Copy | TransferKind::Rip | TransferKind::Follow | TransferKind::Restore => {
            sqlx::query!(
                "UPDATE transfers SET state = 'succeeded', finished_at = now(), updated_at = now()
                 WHERE id = $1",
                id
            )
            .execute(&mut *tx)
            .await?;
            if let Some(release_id) = release_of(tx, transfer.target_holding_id).await? {
                state.events.publish(LiveEvent::HoldingsChanged {
                    release_id,
                    media_library_id: target.id,
                });
            }
            if transfer.kind == TransferKind::Restore {
                // At once: until then the Mirror's is one its source has no
                // longer, and nothing keeps its files from being removed.
                for release_id in crate::following::restore::given_back(tx, source.id).await? {
                    state.events.publish(LiveEvent::HoldingsChanged {
                        release_id,
                        media_library_id: source.id,
                    });
                }
            }
        }
        TransferKind::Move => {
            let (Some(holding_id), Some(copy_id)) =
                (transfer.holding_id, transfer.target_holding_id)
            else {
                return fail(tx, id, "the Holding, or its copy, is gone")
                    .await
                    .map_err(Into::into);
            };
            if !transfer.switched {
                if let Err(why) = switch(tx, id, holding_id, copy_id, source, target).await? {
                    return fail(tx, id, &why).await.map_err(Into::into);
                }
                if let Some(release_id) = release_of(tx, Some(holding_id)).await? {
                    for library in [source.id, target.id] {
                        state.events.publish(LiveEvent::HoldingsChanged {
                            release_id,
                            media_library_id: library,
                        });
                    }
                }
            }
            if let Err(error) = remove_old(tx, id, source, changes).await {
                return fail(tx, id, &error.to_string()).await.map_err(Into::into);
            }
        }
    }
    Ok(())
}

async fn release_of(tx: &mut PgConnection, holding_id: Option<i64>) -> sqlx::Result<Option<i64>> {
    let Some(holding_id) = holding_id else {
        return Ok(None);
    };
    sqlx::query_scalar!("SELECT release_id FROM holdings WHERE id = $1", holding_id)
        .fetch_optional(&mut *tx)
        .await
}

/// Switch a move's Holding `holding_id` into the target library: it takes
/// its copy `copy_id`'s library, number, folder and files, and the copy its
/// old ones, in one transaction. `Ok(Err)` with why not: a job on either
/// is pending, or the Holding's files changed while they were copied.
async fn switch(
    tx: &mut PgConnection,
    id: i64,
    holding_id: i64,
    copy_id: i64,
    source: &MediaLibrary,
    target: &MediaLibrary,
) -> Result<Result<(), String>, ApiError> {
    let (first, second) = if source.id < target.id {
        (source.id, target.id)
    } else {
        (target.id, source.id)
    };
    lock_library(tx, first).await?;
    lock_library(tx, second).await?;
    if let Some(job_id) = sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = ANY($1) AND j.state IN ('planned', 'queued', 'running')
         LIMIT 1",
        &[holding_id, copy_id]
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Ok(Err(format!(
            "Job {job_id} on the Holding's files hasn't ended: retry once it has"
        )));
    }
    // The Holding's files must be the ones copied, as they were copied.
    let root = format!("{}/", source.root_path.trim_end_matches('/'));
    let copied: HashSet<(String, String)> = sqlx::query!(
        "SELECT from_path, sha256 FROM transfer_files WHERE transfer_id = $1 AND kind <> 'extra'",
        id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|file| {
        (
            file.from_path
                .strip_prefix(&root)
                .unwrap_or(&file.from_path)
                .to_owned(),
            file.sha256,
        )
    })
    .collect();
    let now: HashSet<(String, String)> = sqlx::query!(
        "SELECT path, sha256 FROM library_files WHERE holding_id = $1 AND kind <> 'extra'",
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|file| (file.path, file.sha256))
    .collect();
    if copied != now {
        return Ok(Err(
            "the Holding's files changed while they were copied: copy or move it again".to_owned(),
        ));
    }
    let holding = sqlx::query!(
        "SELECT number, folder FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let copy = sqlx::query!("SELECT number, folder FROM holdings WHERE id = $1", copy_id)
        .fetch_one(&mut *tx)
        .await?;
    sqlx::query!("SET CONSTRAINTS library_files_holding DEFERRED")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE holdings SET folder = '.discurator-moving/' || id WHERE id = $1",
        holding_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE holdings SET media_library_id = $2, number = $3, folder = $4, updated_at = now()
         WHERE id = $1",
        copy_id,
        source.id,
        holding.number,
        holding.folder,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE holdings SET media_library_id = $2, number = $3, folder = $4, updated_at = now()
         WHERE id = $1",
        holding_id,
        target.id,
        copy.number,
        copy.folder,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE library_files
         SET holding_id = CASE WHEN holding_id = $1 THEN $2 ELSE $1 END, updated_at = now()
         WHERE holding_id IN ($1, $2)",
        holding_id,
        copy_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("SET CONSTRAINTS library_files_holding IMMEDIATE")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE transfers SET switched = true, target_holding_id = $2, old_holding_id = $3,
             updated_at = now() WHERE id = $1",
        id,
        holding_id,
        copy_id,
    )
    .execute(&mut *tx)
    .await?;
    tracing::info!(
        transfer = id,
        holding = holding_id,
        library = target.id,
        "a moved Holding switched libraries"
    );
    Ok(Ok(()))
}

/// Plan moving a move's old files to the source library's trash: the
/// Holding that took them, and the left behind files the dry run chose to
/// trash, then each folder they leave, deepest first, kept if anything is
/// still in it. The Holding is forgotten once it has no files.
async fn remove_old(
    tx: &mut PgConnection,
    id: i64,
    source: &MediaLibrary,
    changes: &mut Vec<jobs::Change>,
) -> Result<(), ApiError> {
    let transfer = sqlx::query!(
        "SELECT old_holding_id, trash FROM transfers WHERE id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let Some(old) = transfer.old_holding_id else {
        return Ok(());
    };
    lock_library(tx, source.id).await?;
    let release_id = sqlx::query_scalar!("SELECT release_id FROM holdings WHERE id = $1", old)
        .fetch_optional(&mut *tx)
        .await?;
    let files = sqlx::query!(
        "SELECT path, sha256 FROM library_files WHERE holding_id = $1 ORDER BY path",
        old
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut trashed: Vec<(String, String)> = files
        .into_iter()
        .map(|file| (file.path, file.sha256))
        .collect();
    if let Some(trash) = transfer.trash.as_array() {
        for file in trash {
            if let (Some(path), Some(sha256)) = (file["path"].as_str(), file["sha256"].as_str()) {
                trashed.push((path.to_owned(), sha256.to_owned()));
            }
        }
    }
    let (Some(release_id), false) = (release_id, trashed.is_empty()) else {
        sqlx::query!(
            "UPDATE transfers SET state = 'succeeded', finished_at = now(), updated_at = now()
             WHERE id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        return Ok(());
    };
    let mut steps: Vec<PlanStep> = Vec::with_capacity(trashed.len() + 4);
    let mut emptied = BTreeSet::new();
    for (path, sha256) in &trashed {
        steps.push(PlanStep::Trash {
            path: path.clone(),
            sha256: Some(sha(sha256)?),
        });
        emptied.extend(left_behind::ancestors(path).map(str::to_owned));
    }
    let steps = left_behind::clearing(steps, emptied.iter().map(String::as_str));
    let operations = planner::plan_in(tx, source, &steps).await?;
    let change = jobs::create_in(
        tx,
        NewJob {
            kind: JobKind::RemoveHolding,
            agent_id: source.agent_id,
            media_library_id: source.id,
            root_path: source.root_path.clone(),
            operations,
            created_by: None,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        change.job_id,
        release_id,
        old
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO transfer_jobs (job_id, transfer_id) VALUES ($1, $2)",
        change.job_id,
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE transfers SET state = 'removing', updated_at = now() WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    changes.push(change);
    Ok(())
}

/// Clear the spool of what no Transfer needs, which a restart (or a version
/// before 1.9) left there: files whose Transfer was cancelled or is gone,
/// or that are placed.
async fn tidy(state: &AppState) -> Result<(), ApiError> {
    sqlx::query!(
        "UPDATE transfer_files f SET state = 'pending', job_id = NULL
         FROM transfers t
         WHERE t.id = f.transfer_id AND t.state = 'cancelled'
           AND f.state IN ('sending', 'sent', 'fetching')"
    )
    .execute(&state.db)
    .await?;
    let there = spooled(state).await?;
    if there.is_empty() {
        return Ok(());
    }
    let needed: HashSet<i64> = sqlx::query_scalar!(
        "SELECT f.id FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
         WHERE f.id = ANY($1) AND f.state <> 'placed' AND t.state IN ('copying', 'failed')",
        &there
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .collect();
    let mut removed = 0;
    for file in there {
        if !needed.contains(&file) {
            state.transfer_spool.remove(file);
            removed += 1;
        }
    }
    if removed > 0 {
        tracing::info!(removed, "removed files no Transfer needs from the spool");
    }
    Ok(())
}

/// At startup: clear the spool of what no Transfer needs ([`tidy`]), and
/// carry on the Transfers a restart left unfinished, those whose jobs ended
/// while the server was down.
pub async fn resume(state: &AppState) -> Result<(), ApiError> {
    tidy(state).await?;
    let ids = sqlx::query_scalar!(
        "SELECT id FROM transfers WHERE state IN ('copying', 'removing') ORDER BY id"
    )
    .fetch_all(&state.db)
    .await?;
    for id in ids {
        carry_on(state, id).await?;
    }
    wake(state).await
}

/// Retry the failed Transfer `id`: its files' failures are forgotten, and
/// it carries on from where it stopped. 409 unless it failed.
pub async fn retry(state: &AppState, id: i64) -> Result<Transfer, ApiError> {
    let mut tx = state.db.begin().await?;
    let row = sqlx::query!(
        r#"SELECT kind AS "kind: TransferKind", state AS "state: TransferState", switched
           FROM transfers WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if row.kind == TransferKind::Follow {
        return Err(ApiError::Conflict(OWN.to_owned()));
    }
    if row.state != TransferState::Failed {
        return Err(ApiError::Conflict(
            "only a failed Transfer is retried".to_owned(),
        ));
    }
    sqlx::query!(
        "UPDATE transfer_files SET failures = 0, message = NULL WHERE transfer_id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    // A move whose removal failed plans it again.
    sqlx::query!(
        "DELETE FROM transfer_jobs tj USING jobs j
         WHERE tj.job_id = j.id AND tj.transfer_id = $1 AND j.kind = 'remove_holding'
           AND j.state IN ('failed', 'cancelled', 'succeeded')",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE transfers SET error = NULL, finished_at = NULL, updated_at = now(),
             state = CASE WHEN switched THEN 'removing'::transfer_state
                          ELSE 'copying'::transfer_state END
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    advance(state, id).await?;
    get(&state.db, id).await?.ok_or(ApiError::NotFound)
}

/// Stop the Transfer `id`, for a User: its jobs that haven't started won't, one that
/// is running stops, in the middle of a file between two Agents, the room it had in the spool is given back, and a copy
/// that hasn't switched forgets what it placed (moving it to the target
/// library's trash). 409 once it has ended, or after a move switched (its
/// Holding is in the target library by then: let it finish).
pub async fn cancel(state: &AppState, id: i64) -> Result<Transfer, ApiError> {
    end(state, id).await?;
    wake(state).await?;
    get(&state.db, id).await?.ok_or(ApiError::NotFound)
}

/// Stop the Transfers `ids`, for a User, as [`cancel`] does one. One that
/// ended, or whose move switched, meanwhile is left as it is.
pub(crate) async fn cancel_all(state: &AppState, ids: &[i64]) -> Result<(), ApiError> {
    for id in ids {
        match end(state, *id).await {
            Ok(()) | Err(ApiError::Conflict(_) | ApiError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    // Once, when none of them can take the room the others gave back.
    wake(state).await
}

/// [`cancel`], without telling the Transfers that wait for room.
async fn end(state: &AppState, id: i64) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let row = sqlx::query!(
        r#"SELECT kind AS "kind: TransferKind", state AS "state: TransferState", switched,
                  target_media_library_id, target_holding_id, repairs
           FROM transfers WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if row.kind == TransferKind::Follow {
        return Err(ApiError::Conflict(OWN.to_owned()));
    }
    if !matches!(row.state, TransferState::Copying | TransferState::Failed) || row.switched {
        return Err(ApiError::Conflict(
            "the Transfer has ended, or its Holding has switched Media libraries \
             already"
                .to_owned(),
        ));
    }
    sqlx::query!(
        "UPDATE transfers SET state = 'cancelled', stopped_by = 'user', finished_at = now(),
             updated_at = now()
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    let given_back = give_back(&mut tx, id).await?;
    let pending: Vec<i64> = sqlx::query_scalar!(
        "SELECT j.id FROM transfer_jobs tj JOIN jobs j ON j.id = tj.job_id
         WHERE tj.transfer_id = $1 AND j.state IN ('planned', 'queued', 'running')",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    forget(state, &given_back.files).await?;
    for job_id in pending {
        stop(state, job_id, StoppedBy::User).await?;
    }
    parts::clear_or_log(state, row.target_media_library_id).await;
    // What a copy placed goes, as a Holding removed does, once no job of the
    // Transfer is putting files there. Files that were put back in a Holding
    // that is there stay.
    if let Some(copy_id) = row.target_holding_id
        && !row.repairs
    {
        remove_cancelled(state, id, copy_id).await?;
    }
    publish(state, id).await?;
    Ok(())
}

/// Stop the job `job_id`, for `by`, or if it is running have its Agent stop
/// it.
/// Nothing for one that has ended.
pub(crate) async fn stop(state: &AppState, job_id: i64, by: StoppedBy) -> Result<(), ApiError> {
    let change = match jobs::cancel(&state.db, job_id, by).await {
        Ok(jobs::Cancelling::Cancelled(change)) => {
            state.events.publish(change.event());
            holdings::after_job(state, change);
            return Ok(());
        }
        Ok(jobs::Cancelling::Requested(change)) => change,
        Err(ApiError::Conflict(_)) => return Ok(()),
        Err(error) => return Err(error),
    };
    state.events.publish(change.event());
    let command = discurator_protocol::Command::CancelJob {
        job_id: discurator_protocol::JobId(job_id),
    };
    // A full outbox: it is asked again in the answer to its next progress.
    if let Err(crate::connections::SendError::NotConnected) =
        state.connections.send(change.agent_id, command)
    {
        for change in jobs::interrupt(&state.db, &[job_id], "its Agent was offline").await? {
            state.events.publish(change.event());
            holdings::after_job(state, change);
        }
    }
    Ok(())
}

/// The Transfer `id`.
pub async fn get(db: &PgPool, id: i64) -> Result<Option<Transfer>, ApiError> {
    let filter = TransferFilter {
        limit: 1,
        ..TransferFilter::default()
    };
    Ok(load(db, Some(id), &filter).await?.transfers.pop())
}

/// A page of Transfers, newest first.
pub async fn list(state: &AppState, filter: &TransferFilter) -> Result<TransferPage, ApiError> {
    let mut page = load(&state.db, None, filter).await?;
    for transfer in &mut page.transfers {
        say_waiting(state, transfer);
    }
    Ok(page)
}

/// Say what a Transfer that isn't moving is waiting for.
pub fn say_waiting(state: &AppState, transfer: &mut Transfer) {
    let waiting = waiting(state, transfer);
    transfer.waiting_on = waiting.map(|(on, _)| on);
    transfer.waiting_for = waiting.map(|(_, what)| what.to_owned());
}

fn waiting(state: &AppState, transfer: &Transfer) -> Option<(WaitingOn, &'static str)> {
    if !matches!(
        transfer.state,
        TransferState::Copying | TransferState::Removing
    ) {
        return None;
    }
    if let Some(held) = transfer.held {
        return Some(match held {
            HeldFor::Hours => (
                WaitingOn::Hours,
                "the hours the target Media library may copy in",
            ),
            HeldFor::Admin => (
                WaitingOn::Admin,
                "an Administrator, as the target Media library is paused",
            ),
            HeldFor::Rest => (
                WaitingOn::Retry,
                "its next try, ten minutes after its Job was stopped",
            ),
        });
    }
    let offline = |agent_id| !state.connections.is_online(agent_id);
    if offline(transfer.source_agent_id) {
        return Some((
            WaitingOn::Agent,
            "the source Media library's Agent, which is offline",
        ));
    }
    if offline(transfer.target_agent_id) {
        return Some((
            WaitingOn::Agent,
            "the target Media library's Agent, which is offline",
        ));
    }
    // It has files to send and none on its way: there was no room for one
    // ([`send`]), and it is carried on when there is ([`wake`]).
    if transfer.relayed
        && transfer.state == TransferState::Copying
        && transfer.spooled == 0
        && transfer.placed < transfer.files
    {
        return Some((WaitingOn::Space, "space on the server"));
    }
    None
}

async fn load(
    db: &PgPool,
    id: Option<i64>,
    filter: &TransferFilter,
) -> Result<TransferPage, ApiError> {
    let about = About::find(db, filter.q.as_deref()).await?;
    let searching = about.is_some();
    let about = about.unwrap_or_default();
    let rows = sqlx::query!(
        r#"SELECT t.id, t.kind AS "kind: TransferKind", t.relayed,
                  t.state AS "state: TransferState",
                  t.stopped_by AS "stopped_by: StoppedBy", t.error, t.source_agent_id,
                  l.agent_id AS target_agent_id, t.source_media_library_id,
                  t.target_media_library_id, t.holding_id, t.target_holding_id, t.rip_id,
                  t.bulk_job_id, t.switched, t.created_by, t.created_at, t.finished_at, t.held,
                  coalesce(w.paused IS NOT NULL, false) AS "paused!",
                  coalesce(w.rests_until > now(), false) AS "rests!",
                  (SELECT count(*) FROM transfer_files f WHERE f.transfer_id = t.id) AS "files!",
                  (SELECT coalesce(sum(size), 0) FROM transfer_files f WHERE f.transfer_id = t.id)::bigint AS "bytes!",
                  (SELECT count(*) FROM transfer_files f WHERE f.transfer_id = t.id AND f.state = 'placed') AS "placed!",
                  (SELECT coalesce(sum(size), 0) FROM transfer_files f
                   WHERE f.transfer_id = t.id AND f.state = 'placed')::bigint AS "placed_bytes!",
                  (SELECT count(*) FROM transfer_files f WHERE f.transfer_id = t.id
                   AND f.state IN ('sending', 'sent', 'fetching')) AS "spooled!",
                  count(*) OVER () AS "total!"
           FROM transfers t JOIN media_libraries l ON l.id = t.target_media_library_id
           LEFT JOIN following_libraries w ON w.media_library_id = l.id
           WHERE ($1::bigint IS NULL OR t.id = $1)
             AND (cardinality($2::transfer_state[]) = 0 OR t.state = ANY($2))
             AND ($3::bigint IS NULL OR t.source_media_library_id = $3
                  OR t.target_media_library_id = $3)
             AND ($4::bigint IS NULL OR t.holding_id = $4 OR t.target_holding_id = $4)
             AND (t.kind = ANY($7) OR (cardinality($7::transfer_kind[]) = 0
                                       AND (t.kind <> 'follow' OR $1 IS NOT NULL)))
             AND ($8::bigint IS NULL OR t.source_agent_id = $8 OR l.agent_id = $8)
             -- No schedule makes one.
             AND (cardinality($9::text[]) = 0
                  OR CASE WHEN t.created_by IS NOT NULL THEN 'user' ELSE 'server' END = ANY($9))
             AND (NOT $11::boolean
                  OR t.source_media_library_id = ANY($12::bigint[])
                  OR t.target_media_library_id = ANY($12)
                  OR t.holding_id = ANY($13::bigint[]) OR t.target_holding_id = ANY($13)
                  OR t.rip_id IN (SELECT p.id FROM rips p JOIN media m ON m.id = p.medium_id
                                  WHERE m.release_id = ANY($14::bigint[])))
           ORDER BY CASE WHEN $10 THEN t.id ELSE -t.id END
           LIMIT $5 OFFSET $6"#,
        id,
        &filter.states as &[TransferState],
        filter.media_library_id,
        filter.holding_id,
        filter.limit,
        filter.offset,
        &filter.kinds as &[TransferKind],
        filter.agent_id,
        &StartedBy::names(&filter.started_by),
        oldest_first(filter.order),
        searching,
        &about.libraries,
        &about.holdings,
        &about.releases,
    )
    .fetch_all(db)
    .await?;
    let total = rows.first().map_or(0, |row| row.total);
    let transfers = rows
        .into_iter()
        .map(|row| Transfer {
            id: row.id,
            kind: row.kind,
            relayed: row.relayed,
            state: row.state,
            stopped_by: row.stopped_by,
            error: row.error,
            source_agent_id: row.source_agent_id,
            target_agent_id: row.target_agent_id,
            source_media_library_id: row.source_media_library_id,
            target_media_library_id: row.target_media_library_id,
            holding_id: row.holding_id,
            target_holding_id: row.target_holding_id,
            rip_id: row.rip_id,
            bulk_job_id: row.bulk_job_id,
            switched: row.switched,
            waiting_for: None,
            waiting_on: None,
            files: row.files,
            bytes: row.bytes,
            placed: row.placed,
            placed_bytes: row.placed_bytes,
            spooled: row.spooled,
            created_by: row.created_by,
            created_at: row.created_at,
            finished_at: row.finished_at,
            held: row.held.then(|| HeldFor::of(row.paused, row.rests)),
        })
        .collect();
    Ok(TransferPage { transfers, total })
}

/// What the Agent `agent_id` may do with a Transfer's file.
pub enum Access {
    /// It is the source's: it sends.
    Send,
    /// It is the target's: it fetches.
    Fetch,
}

/// The Transfer file `file`'s state, for the Agent `agent_id`. 404 for
/// no such file, or one that isn't this Agent's to send or fetch.
pub async fn file_state(
    state: &AppState,
    agent_id: i64,
    file: i64,
) -> Result<(discurator_protocol::TransferFileState, Access), ApiError> {
    file_state_in(state, &mut *state.db.acquire().await?, agent_id, file).await
}

/// [`file_state`], with the connection `db`.
async fn file_state_in(
    state: &AppState,
    db: &mut PgConnection,
    agent_id: i64,
    file: i64,
) -> Result<(discurator_protocol::TransferFileState, Access), ApiError> {
    let row = sqlx::query!(
        r#"SELECT f.size, f.state AS "state: FileState", t.source_agent_id,
                  l.agent_id AS target_agent_id, t.relayed
           FROM transfer_files f JOIN transfers t ON t.id = f.transfer_id
           JOIN media_libraries l ON l.id = t.target_media_library_id
           WHERE f.id = $1"#,
        file
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let access = if !row.relayed {
        return Err(ApiError::NotFound);
    } else if row.source_agent_id == agent_id {
        Access::Send
    } else if row.target_agent_id == agent_id {
        Access::Fetch
    } else {
        return Err(ApiError::NotFound);
    };
    let complete = matches!(
        row.state,
        FileState::Sent | FileState::Fetching | FileState::Placed
    );
    let size = row.size as u64;
    let received = if complete {
        size
    } else {
        state.transfer_spool.received(file)
    };
    Ok((
        discurator_protocol::TransferFileState {
            size,
            received,
            complete,
        },
        access,
    ))
}

/// The Transfer file `file` for the Agent `agent_id` to send or fetch now, as
/// [`file_state`] says, and how it goes: `None` for one that no job has, and
/// so doesn't go. `Conflict` for one that is held, or whose job is to stop.
pub(crate) async fn line(
    state: &AppState,
    agent_id: i64,
    file: i64,
) -> Result<(discurator_protocol::TransferFileState, Access, Option<Line>), ApiError> {
    let mut db = state.db.acquire().await?;
    let (now, access) = file_state_in(state, &mut db, agent_id, file).await?;
    if now.complete && matches!(access, Access::Send) {
        return Ok((now, access, None));
    }
    let row = sqlx::query!(
        r#"SELECT t.id, j.id AS "job_id?", coalesce(j.cancel_requested, false) AS "stops!",
                  t.kind = 'follow' AS "follow!", f.media_library_id AS "mirror?",
                  f.max_mbit_per_second AS "max_mbit_per_second?"
           FROM transfer_files x JOIN transfers t ON t.id = x.transfer_id
           LEFT JOIN jobs j ON j.id = x.job_id
           LEFT JOIN following_libraries f
             ON f.media_library_id = CASE t.kind WHEN 'follow' THEN t.target_media_library_id
                                                 WHEN 'restore' THEN t.source_media_library_id END
           WHERE x.id = $1"#,
        file
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or(ApiError::NotFound)?;
    if let Some(held) = hold::of(&mut db, row.id).await? {
        return Err(ApiError::Conflict(held.why().to_owned()));
    }
    if row.stops {
        return Err(ApiError::Conflict(STOPPED.to_owned()));
    }
    let mirror = row.mirror.map(|library_id| {
        let max = row.max_mbit_per_second.map(|max| max as u32);
        state.following.speed.set(library_id, max);
        Mirror {
            library_id,
            seen: row.follow,
        }
    });
    let leg = match access {
        Access::Send => Leg::Sending,
        Access::Fetch => Leg::Fetching,
    };
    let line = row
        .job_id
        .map(|job_id| Line::new(state, file, job_id, leg, mirror));
    Ok((now, access, line))
}

/// Why the job `job_id`, whose Agent says it failed, was stopped instead: its
/// Transfer is held, or the server ended the file it was at, since it was to
/// stop (`asked`) or the file was taken back. `None` for one that failed.
pub(crate) async fn stopped(
    db: &mut PgConnection,
    job_id: i64,
    asked: bool,
) -> sqlx::Result<Option<&'static str>> {
    let transfer_id = sqlx::query_scalar!(
        r#"SELECT t.id FROM transfer_jobs tj JOIN transfers t ON t.id = tj.transfer_id
           WHERE tj.job_id = $1 AND t.relayed"#,
        job_id
    )
    .fetch_optional(&mut *db)
    .await?;
    let Some(transfer_id) = transfer_id else {
        return Ok(None);
    };
    if let Some(held) = hold::of(db, transfer_id).await? {
        return Ok(Some(held.why()));
    }
    let ended = sqlx::query_scalar!(
        r#"SELECT $2 OR NOT EXISTS (
                      SELECT 1 FROM transfer_files f
                      WHERE f.job_id = $1 AND f.id = (o.operation ->> 'transfer_file')::bigint)
                  AS "ended!"
           FROM (SELECT r.outcome, j.operations -> r.operation AS operation
                 FROM job_results r JOIN jobs j ON j.id = r.job_id
                 WHERE r.job_id = $1 ORDER BY r.operation DESC LIMIT 1) o
           WHERE o.outcome ->> 'status' = 'failed'
             AND o.operation ->> 'op' IN ('upload', 'download')"#,
        job_id,
        asked,
    )
    .fetch_optional(db)
    .await?;
    Ok((ended == Some(true)).then_some(STOPPED))
}

/// Why a file doesn't go on whose job is to stop, or has it no longer.
pub(crate) const STOPPED: &str = "it was stopped in the middle of a file";

/// A piece of the Transfer file `file` from the source Agent `agent_id`,
/// from `offset` on. `Err(Conflict)` carries no state; `Ok(Err(state))` is
/// an offset that isn't what the server has, answered with what it has.
pub async fn receive(
    state: &AppState,
    agent_id: i64,
    file: i64,
    offset: u64,
    bytes: &[u8],
) -> Result<
    Result<discurator_protocol::TransferFileState, discurator_protocol::TransferFileState>,
    ApiError,
> {
    let mut tx = state.db.begin().await?;
    let row = sqlx::query!(
        r#"SELECT f.size, f.sha256, f.whole_size, f.state AS "state: FileState", f.transfer_id
           FROM transfer_files f WHERE f.id = $1 FOR UPDATE"#,
        file
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let (now, access) = file_state_in(state, &mut tx, agent_id, file).await?;
    if !matches!(access, Access::Send) {
        return Err(ApiError::NotFound);
    }
    if now.complete {
        return Ok(Ok(now));
    }
    if row.state != FileState::Sending {
        return Err(ApiError::Conflict(
            "the Transfer isn't sending this file now".to_owned(),
        ));
    }
    if offset != now.received {
        return Ok(Err(now));
    }
    if now.received + bytes.len() as u64 > now.size {
        return Err(ApiError::BadRequest(format!(
            "the file is {} bytes, not more",
            now.size
        )));
    }
    let spool = state.transfer_spool.clone();
    let piece = bytes.to_vec();
    tokio::task::spawn_blocking(move || spool.append(file, &piece))
        .await
        .map_err(|error| ApiError::Internal(error.into()))?
        .map_err(|error| ApiError::Internal(error.into()))?;
    let received = now.received + bytes.len() as u64;
    let mut complete = false;
    if received == now.size {
        let spool = state.transfer_spool.clone();
        let sha256 = tokio::task::spawn_blocking(move || spool.sha256(file))
            .await
            .map_err(|error| ApiError::Internal(error.into()))?
            .map_err(|error| ApiError::Internal(error.into()))?;
        // What of a file isn't audio has no hash to go by: the receiving
        // Agent checks what it makes of it.
        if row.whole_size.is_none() && sha256 != row.sha256 {
            state.transfer_spool.remove(file);
            return Err(ApiError::Unprocessable(
                "what came isn't the file the Transfer expects (another SHA-256): send it again"
                    .to_owned(),
            ));
        }
        sqlx::query!(
            "UPDATE transfer_files SET state = 'sent' WHERE id = $1",
            file
        )
        .execute(&mut *tx)
        .await?;
        complete = true;
    }
    tx.commit().await?;
    if complete {
        // The target can fetch it now.
        let state = state.clone();
        let transfer_id = row.transfer_id;
        tokio::spawn(async move {
            if let Err(error) = advance(&state, transfer_id).await {
                tracing::error!(
                    transfer = transfer_id,
                    error = &error as &dyn std::error::Error,
                    "couldn't carry a Transfer on"
                );
            }
        });
    }
    Ok(Ok(discurator_protocol::TransferFileState {
        size: now.size,
        received,
        complete,
    }))
}

/// A move's choice of what to do with files left behind, as [`start`]
/// takes it: those brought along, and those trashed (which include the
/// originals of those brought along).
pub fn chosen(listed: &[LeftBehind]) -> (Vec<Brought>, Vec<Trashed>) {
    let mut brought = Vec::new();
    let mut trash = Vec::new();
    for entry in listed {
        let Some(sha256) = &entry.sha256 else {
            continue;
        };
        match entry.fate {
            // Brought along is copied, and the original trashed with the
            // Holding's old files once the copy is checked.
            Fate::Brought => {
                brought.push((entry.clone(), sha256.clone()));
                trash.push((entry.path.clone(), sha256.clone()));
            }
            Fate::Trashed => trash.push((entry.path.clone(), sha256.clone())),
            Fate::Left => {}
        }
    }
    (brought, trash)
}
