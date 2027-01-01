//! Bulk jobs (#503, #80): one action on many Holdings of a Media library,
//! with a dry run first.
//!
//! A bulk job goes through four steps:
//!
//! 1. **Surveying.** [`create`] stores one item per Holding, in the order
//!    given, and queues `bulk_survey` jobs: one read-only `survey` of each
//!    Holding's folder, leaving out the files the server knows, at most
//!    [`SURVEY_CHUNK`] folders a job. They touch nothing.
//! 2. **Planned: the dry run.** As each survey job ends ([`after_job`]),
//!    each of its items is planned ([`plan_item`]): the steps of its own
//!    job, what they change, and the files they leave behind
//!    ([`left_behind`]), under the bulk job's [`LeftBehindChoice`]. One
//!    that can't be (up to date, a job on it pending, its folder taken) is
//!    skipped, saying why. Nothing is reserved, and nothing on the disk
//!    has changed. Once every item is planned or skipped, the bulk job is
//!    `planned`, and its items are the preview.
//! 3. **Executing.** [`execute`] makes each planned item into a job of its
//!    own, queued, in order, in the background ([`run`]): one job per
//!    Holding, so a disconnect costs one Holding's work, not the batch's.
//!    Each is checked again as it is made: an item whose Holding changed
//!    since the dry run (another folder, other moves) is refused, saying
//!    why, rather than carried out on a plan that no longer fits. A server
//!    restart carries on where it stopped ([`resume`]).
//! 4. **Executed.** Each job then runs on its own, as any job does; the
//!    bulk job's counts follow them, and each item lists what its job left
//!    behind (`rmdir`s that kept their folders, and why).
//!
//! [`cancel`] cancels what hasn't started: the surveys, the items not yet
//! made into jobs, and their queued jobs. A job already running finishes
//! its Holding.

pub mod left_behind;

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use discurator_protocol::{Operation, OperationOutcome};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use self::left_behind::{Found, LeftBehind, LeftBehindChoice};
use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    following,
    holdings::{self, lock_library, rename},
    jobs::{
        self, JobKind, JobState, NewJob,
        planner::{self, PlanStep},
    },
    listing::Order,
    media_libraries::{self, MediaLibrary},
    stopped::StoppedBy,
    transfers::{self, TransferState},
    work_filters::{About, StartedBy, oldest_first},
};

/// The most Holdings one bulk job may have.
pub const HOLDINGS_MAX: usize = 100_000;

/// The most folders one `bulk_survey` job surveys.
pub const SURVEY_CHUNK: usize = 500;

/// How many of an item's moves a list of items shows; one item shows all.
pub const MOVES_SHOWN: usize = 5;

/// What a bulk job does to each Holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "bulk_job_action", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    /// Move each Holding's files where the library's patterns name them
    /// now (`holding_rename` jobs).
    Rename,
    /// Copy each Holding into the target library, as a second Holding of
    /// its Release there (a Transfer each, `crate::transfers`).
    Copy,
    /// Move each Holding into the target library: the same Holding, its
    /// old files moved to this library's trash once the copies are checked.
    Move,
    /// Write the library's tag rules to each Holding whose tags differ
    /// (`holding_retag` jobs). Files kept as they are are skipped.
    FixTags,
    /// Measure each Holding's loudness and write its ReplayGain
    /// (`holding_loudness` jobs, each followed by a `holding_replay_gain`).
    ReplayGain,
    /// Check each Holding's files against what the server knows
    /// (`holding_verify` jobs).
    Verify,
    /// Put files back in a Mirror's source library, the target here, from the
    /// Mirror (a Transfer each, `crate::following::restore`). Planned with
    /// `POST /api/media-libraries/{id}/restores`.
    Restore,
}

impl BulkAction {
    /// Whether it moves Holdings' folders, and so surveys them first.
    pub fn moves_folders(self) -> bool {
        matches!(self, Self::Rename | Self::Copy | Self::Move)
    }
}

/// Plan, in the background, each item of the bulk job `id` that needs no
/// survey ([`plan_simple`]); then it is `planned`.
pub(crate) fn spawn_planning(state: &AppState, id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = plan_all(&state, id).await {
            tracing::error!(
                bulk_job = id,
                error = &error as &dyn std::error::Error,
                "couldn't plan a bulk job"
            );
        }
    });
}

async fn plan_all(state: &AppState, id: i64) -> Result<(), ApiError> {
    let bulk = sqlx::query!(
        r#"SELECT media_library_id, target_media_library_id, action AS "action: BulkAction"
           FROM bulk_jobs WHERE id = $1"#,
        id
    )
    .fetch_one(&state.db)
    .await?;
    let library = media_libraries::get(&state.db, bulk.media_library_id).await?;
    let source = match (bulk.action, bulk.target_media_library_id) {
        (BulkAction::Restore, Some(id)) => media_libraries::get(&state.db, id).await?,
        _ => None,
    };
    let items = sqlx::query!(
        "SELECT position, holding_id FROM bulk_job_items
         WHERE bulk_job_id = $1 AND state = 'surveying' AND survey_job_id IS NULL
         ORDER BY position",
        id
    )
    .fetch_all(&state.db)
    .await?;
    for (done, item) in items.into_iter().enumerate() {
        let mut undo = None;
        let decided = match (&library, item.holding_id) {
            (None, _) => Err("the Media library is gone".to_owned()),
            (Some(library), _) if bulk.action == BulkAction::Restore => match &source {
                Some(source) => {
                    let at = (id, item.position);
                    match following::restore::plan_item(&state.db, (library, source), at).await {
                        Ok(planned) => planned.map_err(|refused| {
                            undo = refused.undo_change_set_id;
                            refused.why
                        }),
                        Err(error) => Err(format!("it couldn't be planned: {error}")),
                    }
                }
                None => Err("the source Media library is gone".to_owned()),
            },
            (_, None) => Err("the Holding is gone".to_owned()),
            (Some(library), Some(holding_id)) => {
                plan_simple(&state.db, library, bulk.action, holding_id).await
            }
        };
        let (state_now, reason, plan) = match decided {
            Ok(plan) => (ItemState::Planned, None, Some(plan)),
            Err(why) => (ItemState::Skipped, Some(why), None),
        };
        sqlx::query!(
            "UPDATE bulk_job_items SET state = $3, reason = $4, plan = $5, undo_change_set_id = $6
             WHERE bulk_job_id = $1 AND position = $2 AND state = 'surveying'",
            id,
            item.position,
            state_now as ItemState,
            reason,
            plan.map(Json) as Option<Json<ItemPlan>>,
            undo,
        )
        .execute(&state.db)
        .await?;
        if (done + 1).is_multiple_of(200) {
            publish(state, id, bulk.media_library_id);
        }
    }
    let scheduled = sqlx::query_scalar!(
        r#"UPDATE bulk_jobs SET state = 'planned', planned_at = now(), updated_at = now()
           WHERE id = $1 AND state = 'surveying'
             AND NOT EXISTS (SELECT 1 FROM bulk_job_items
                             WHERE bulk_job_id = $1 AND state = 'surveying')
           RETURNING scheduled_for IS NOT NULL AS "scheduled!""#,
        id
    )
    .fetch_optional(&state.db)
    .await?;
    publish(state, id, bulk.media_library_id);
    // A schedule's runs at once (#504).
    if scheduled == Some(true) {
        execute(state, id).await?;
    }
    Ok(())
}

/// Plan one item of a fix tags, ReplayGain or verify bulk job: the files
/// its job would write, measure or check, and those it skips. `Err` with
/// why it is skipped.
async fn plan_simple(
    db: &PgPool,
    library: &MediaLibrary,
    action: BulkAction,
    holding_id: i64,
) -> Result<ItemPlan, String> {
    let planned = async {
        let mut tx = db.begin().await?;
        if let Some(job_id) = pending_job(&mut tx, holding_id).await? {
            return Ok(Err(format!(
                "Job {job_id} on its files hasn't ended: plan it again once it has"
            )));
        }
        let Some(folder) = sqlx::query_scalar!(
            "SELECT folder FROM holdings WHERE id = $1 AND media_library_id = $2",
            holding_id,
            library.id
        )
        .fetch_optional(&mut *tx)
        .await?
        else {
            return Ok(Err("the Holding is gone".to_owned()));
        };
        let kept = || async {
            sqlx::query_scalar!(
                "SELECT path FROM library_files
                 WHERE holding_id = $1 AND kind = 'track' AND audio_format IS NULL ORDER BY path",
                holding_id
            )
            .fetch_all(db)
            .await
        };
        let (files, skipped, why_skipped, none) = match action {
            BulkAction::FixTags => {
                let (written, kept) =
                    holdings::retag::preview(&mut tx, library, holding_id).await?;
                (
                    written,
                    kept,
                    "kept as it is: Discurator can't tag its format yet",
                    "its tags are what the Media library's rules give them already",
                )
            }
            BulkAction::ReplayGain => (
                sqlx::query_scalar!(
                    "SELECT path FROM library_files
                     WHERE holding_id = $1 AND kind = 'track' AND audio_format IS NOT NULL
                     ORDER BY path",
                    holding_id
                )
                .fetch_all(&mut *tx)
                .await?,
                kept().await?,
                "kept as it is: Discurator can't decode its format yet",
                "it has no track files Discurator can measure",
            ),
            BulkAction::Verify => {
                let excluded = discurator_protocol::Excluded::parse(&library.excluded_paths)
                    .map_err(|why| {
                        ApiError::Internal(anyhow::anyhow!("stored Excluded paths: {why}"))
                    })?;
                let (files, skipped): (Vec<String>, Vec<String>) = sqlx::query_scalar!(
                    "SELECT path FROM library_files WHERE holding_id = $1 ORDER BY path",
                    holding_id
                )
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .partition(|path| !excluded.excludes(path));
                (
                    files,
                    skipped,
                    "under the Media library's Excluded paths",
                    "it has no files to verify",
                )
            }
            BulkAction::Rename | BulkAction::Copy | BulkAction::Move | BulkAction::Restore => {
                return Ok(Err("it isn't planned like this".to_owned()));
            }
        };
        tx.rollback().await?;
        if files.is_empty() {
            return Ok(Err(none.to_owned()));
        }
        Ok::<_, ApiError>(Ok(ItemPlan {
            old_folder: folder.clone(),
            new_folder: folder,
            files,
            skipped: skipped
                .into_iter()
                .map(|path| SkippedFile {
                    path,
                    why: why_skipped.to_owned(),
                })
                .collect(),
            ..ItemPlan::default()
        }))
    }
    .await;
    match planned {
        Ok(planned) => planned,
        Err(error) => Err(format!("it couldn't be planned: {error}")),
    }
}

/// A file a job leaves out, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SkippedFile {
    pub path: String,
    pub why: String,
}

/// Where a bulk job is, as stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "bulk_job_state", rename_all = "snake_case")]
enum Stored {
    Surveying,
    Planned,
    Executing,
    Executed,
    Cancelled,
}

/// Where a bulk job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkJobState {
    /// Its Holdings' folders are being surveyed.
    Surveying,
    /// The dry run: every item is planned or skipped, and nothing has
    /// changed. It waits to be executed or discarded (cancelled).
    Planned,
    /// The server is making each planned item into a job.
    Executing,
    /// Every item has its job, and some haven't ended.
    Running,
    /// Every item's job has ended (or it was skipped or refused).
    Finished,
    /// Stopped: nothing more of it starts. `stopped_by` says who did.
    Cancelled,
}

/// Where one item of a bulk job is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "bulk_item_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ItemState {
    /// Its folder is being surveyed.
    Surveying,
    /// Planned: `plan` is what its job will do.
    Planned,
    /// Left out of the dry run, `reason` says why.
    Skipped,
    /// Not made into a job when executed, `reason` says why.
    Refused,
    /// Made into a job, `job_id`, whose `job_state` says how it is going.
    Job,
    /// Made into a Transfer, `transfer_id`, whose `transfer_state` says
    /// how it is going.
    Transfer,
    /// Stopped before it was made into a job.
    Cancelled,
}

/// One Holding's part of a bulk job, as planned: what its job's steps are,
/// and what they do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemPlan {
    pub steps: Vec<PlanStep>,
    /// A rename's distinguishing number for the new folder: the Holding's
    /// own, or the lowest free one when another Holding has that folder.
    #[serde(default)]
    pub number: Option<u32>,
    pub old_folder: String,
    pub new_folder: String,
    pub moves: Vec<PathMove>,
    /// For fix tags, ReplayGain and verify: the files its job writes,
    /// measures or checks.
    #[serde(default)]
    pub files: Vec<String>,
    /// The Holding's files it leaves out, and why: files kept as they are,
    /// or under the library's Excluded paths.
    #[serde(default)]
    pub skipped: Vec<SkippedFile>,
    pub left_behind: Vec<LeftBehind>,
    /// The survey found more than it lists: the rest are left where they
    /// are, unlisted, and their folder stays.
    #[serde(default)]
    pub left_behind_truncated: bool,
    /// For a restore: how much it copies, the hash of each file in `moves`,
    /// and where a file is that goes to the trash for one of them.
    #[serde(default)]
    pub bytes: i64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hashes: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaced: Vec<String>,
}

/// One path a job changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PathMove {
    pub from: String,
    pub to: String,
}

/// A bulk job, with counts of its items.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkJob {
    pub id: i64,
    pub media_library_id: i64,
    pub action: BulkAction,
    /// For a copy or move: where to; for a restore, the source library the
    /// files go back to.
    pub target_media_library_id: Option<i64>,
    pub left_behind: LeftBehindChoice,
    pub state: BulkJobState,
    /// Who stopped it: `null` for one nobody did, and for one stopped before
    /// 1.9.
    pub stopped_by: Option<StoppedBy>,
    pub counts: BulkCounts,
    /// The `bulk_survey` jobs, in order.
    pub survey_job_ids: Vec<i64>,
    pub created_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub planned_at: Option<DateTime<Utc>>,
    pub executed_at: Option<DateTime<Utc>>,
    pub cancelled_at: Option<DateTime<Utc>>,
}

/// How many items of a bulk job are where, and what the planned ones do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct BulkCounts {
    pub holdings: i64,
    pub surveying: i64,
    pub planned: i64,
    pub skipped: i64,
    pub refused: i64,
    /// Stopped with the bulk job: not made into jobs, or their jobs or
    /// Transfers stopped by then.
    pub cancelled: i64,
    /// Made into jobs that haven't started yet.
    pub queued: i64,
    pub running: i64,
    pub succeeded: i64,
    /// Their jobs or Transfers failed, or were stopped by themselves while the
    /// bulk job went on.
    pub failed: i64,
    /// Over every item with a plan: the Holding's own files it moves.
    pub moves: i64,
    /// Over every item with a plan: files in the folders that aren't the
    /// Holdings', left where they are, brought along or trashed.
    pub left: i64,
    pub brought: i64,
    pub trashed: i64,
    /// Items whose survey listed only part of what is there.
    pub left_behind_truncated: i64,
    /// For a restore: the size of the files it copies, over every item with a
    /// plan.
    #[serde(default)]
    pub bytes: i64,
}

/// One item of a bulk job.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkItem {
    /// Its place in the bulk job, from 0: the order it is executed in.
    pub position: i32,
    /// `None` once the Holding is gone.
    pub holding_id: Option<i64>,
    /// For a restore of a Holding the Mirror has forgotten: which, instead of
    /// `holding_id`. `None` once the Mirror has its files back.
    #[serde(default)]
    pub removed_holding_id: Option<i64>,
    /// The Holding's folder when it was added.
    pub folder: String,
    pub state: ItemState,
    /// Why it was skipped or refused.
    pub reason: Option<String>,
    /// For a restore skipped or refused because its Release was deleted: the
    /// Change set to undo first.
    #[serde(default)]
    pub undo_change_set_id: Option<i64>,
    pub job_id: Option<i64>,
    /// Its job's state, once it has one.
    pub job_state: Option<JobState>,
    /// For a copy, move or restore: its Transfer, once it has one.
    pub transfer_id: Option<i64>,
    pub transfer_state: Option<TransferState>,
    /// Who stopped it: its job or Transfer, or the bulk job before it was
    /// made into one.
    #[serde(default)]
    pub stopped_by: Option<StoppedBy>,
    /// What its job does, once planned.
    pub plan: Option<ItemPreview>,
    /// What its job left behind: each folder it kept, because something
    /// is still in it.
    pub kept: Vec<KeptFolder>,
}

/// What an item's job does.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ItemPreview {
    pub old_folder: String,
    pub new_folder: String,
    /// The Holding's own files that move: all of them for one item, the
    /// first few in a list (`move_count` says how many). For a restore, from
    /// the Mirror (maybe its trash) to the source library.
    pub moves: Vec<PathMove>,
    pub move_count: usize,
    /// For fix tags, ReplayGain and verify: the files its job writes,
    /// measures or checks (all for one item, the first few in a list;
    /// `file_count` says how many).
    pub files: Vec<String>,
    pub file_count: usize,
    /// The Holding's files it leaves out, and why.
    pub skipped: Vec<SkippedFile>,
    /// Every file in the folders it leaves that isn't the Holding's, and
    /// what becomes of it.
    pub left_behind: Vec<LeftBehind>,
    pub left_behind_truncated: bool,
    /// For a restore: the size of the files it copies.
    #[serde(default)]
    pub bytes: i64,
    /// For a restore: the files in the source library that go to its trash,
    /// each for the one that is put at its path.
    #[serde(default)]
    pub replaced: Vec<String>,
}

/// A folder a job kept, and what is still in it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct KeptFolder {
    /// Relative to the library's root.
    pub path: String,
    /// The names still in it, as the Agent found them.
    pub remaining: Vec<String>,
    pub note: Option<String>,
}

/// A page of bulk jobs.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkJobPage {
    pub bulk_jobs: Vec<BulkJob>,
    /// How many match, over every page.
    pub total: i64,
}

/// Which bulk jobs to list.
#[derive(Debug, Clone, Default)]
pub struct BulkJobFilter {
    /// About something that contains this ([`About`]), or with a Holding
    /// whose folder did when the bulk job was made.
    pub q: Option<String>,
    pub library_id: Option<i64>,
    /// In, or copying or moving to, a library of this Agent's.
    pub agent_id: Option<i64>,
    /// Started by any of these; empty for anybody.
    pub started_by: Vec<StartedBy>,
    /// Newest first unless it is [`Order::Asc`].
    pub order: Option<Order>,
    /// Only those not ended (`Some(true)`: surveying, planned, executing,
    /// running), or only those ended (`Some(false)`: finished, cancelled).
    pub active: Option<bool>,
    /// Only those that finished with a Holding not done, failed or refused
    /// (`Some(true)`), or only the others (`Some(false)`).
    pub failed: Option<bool>,
    pub limit: i64,
    pub offset: i64,
}

/// A page of a bulk job's items.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct BulkItemPage {
    pub items: Vec<BulkItem>,
    pub total: i64,
}

/// A bulk job to make.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewBulkJob {
    pub action: BulkAction,
    /// The Holdings, all in the library, in the order to execute them: a
    /// selection, or "all that match" from
    /// `GET /api/media-libraries/{id}/holdings/ids`.
    pub holding_ids: Vec<i64>,
    /// What to do with files in a moved folder that aren't the Holding's:
    /// `leave` them (the default), `bring` them along, or `trash` them. A
    /// copy leaves the folder as it is.
    #[serde(default)]
    pub left_behind: LeftBehindChoice,
    /// For `copy` and `move`: the library to copy or move them to.
    #[serde(default)]
    pub target_media_library_id: Option<i64>,
}

/// How to sort a bulk job's items. What an item doesn't have comes last
/// either way, and items alike keep their order in the bulk job.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BulkItemSort {
    /// As the bulk job has them, which is the order it does them in.
    #[default]
    Position,
    /// By folder, ignoring case: the one its plan moves, copies or restores
    /// it to, else the one it was in.
    Folder,
    /// By how many files the job is for: those it moves, copies or restores,
    /// else those it writes, measures or checks.
    Files,
    /// By how many others: files in the folder that aren't the Holding's, for
    /// a rename, a copy or a move, else the Holding's files it leaves out.
    OtherFiles,
    /// By how it goes: being planned, planned, queued, running, done,
    /// skipped, stopped, refused, failed.
    State,
}

impl BulkItemSort {
    /// As [`items`]' query names it.
    fn name(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::Folder => "folder",
            Self::Files => "files",
            Self::OtherFiles => "other_files",
            Self::State => "state",
        }
    }
}

/// Which items to list.
#[derive(Debug, Clone, Default)]
pub struct ItemFilter {
    /// Only those whose folder, as it was or as planned, contains this.
    pub q: Option<String>,
    pub states: Vec<ItemState>,
    /// Only those that leave something behind (as planned, or as their job
    /// found).
    pub left_behind: bool,
    /// Only those whose job or Transfer failed, or was stopped by itself, as
    /// `counts.failed` counts them (#524).
    pub failed: bool,
    pub sort: BulkItemSort,
    pub order: Order,
    pub limit: i64,
    pub offset: i64,
    /// Every move of each item, not the first [`MOVES_SHOWN`].
    pub all_moves: bool,
}

/// Make a bulk job of `input` in the library `library_id`, and queue the
/// surveys of its Holdings' folders. `NotFound` for no such library; 400
/// for no Holdings, too many, or one that isn't the library's; 422 when
/// the library's Agent doesn't allow its root.
pub async fn create(
    state: &AppState,
    library_id: i64,
    input: &NewBulkJob,
    created_by: Option<i64>,
) -> Result<BulkJob, ApiError> {
    create_scheduled(state, library_id, input, created_by, None).await
}

/// [`create`], for a schedule's time `scheduled_for`
/// (`media_libraries::schedule`, #504): it is executed as soon as it is
/// planned, and its jobs are marked `scheduled`.
pub async fn create_scheduled(
    state: &AppState,
    library_id: i64,
    input: &NewBulkJob,
    created_by: Option<i64>,
    scheduled_for: Option<DateTime<Utc>>,
) -> Result<BulkJob, ApiError> {
    let library = media_libraries::get(&state.db, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    // A verify and a copy out only read; anything else is refused.
    if !matches!(
        input.action,
        BulkAction::Verify | BulkAction::Copy | BulkAction::Restore
    ) {
        following::refuse_change(&library)?;
    }
    if !library.root_allowed {
        return Err(ApiError::Unprocessable(format!(
            "the Media library's Agent doesn't allow its root, {}",
            library.root_path
        )));
    }
    if input.action == BulkAction::Restore {
        return Err(ApiError::BadRequest(
            "a restore is planned from its Mirror, not here".to_owned(),
        ));
    }
    let transfers = matches!(input.action, BulkAction::Copy | BulkAction::Move);
    let target = match (input.action, input.target_media_library_id) {
        (_, None) if !transfers => None,
        (_, Some(_)) if !transfers => {
            return Err(ApiError::BadRequest(
                "only a copy or move has a target Media library".to_owned(),
            ));
        }
        (_, None) => {
            return Err(ApiError::BadRequest(
                "a copy or move needs a target Media library".to_owned(),
            ));
        }
        (_, Some(target_id)) if target_id == library.id => {
            return Err(ApiError::BadRequest(
                "the target Media library is the Holdings' own: rename them instead".to_owned(),
            ));
        }
        (_, Some(target_id)) => {
            let target = media_libraries::get(&state.db, target_id)
                .await?
                .ok_or_else(|| {
                    ApiError::BadRequest(format!("there is no Media library {target_id}"))
                })?;
            following::refuse_change(&target)?;
            if !target.root_allowed {
                return Err(ApiError::Unprocessable(format!(
                    "the target Media library's Agent doesn't allow its root, {}",
                    target.root_path
                )));
            }
            if target.agent_id != library.agent_id && !state.transfer_spool.available() {
                return Err(ApiError::Unprocessable(
                    "the Media libraries are on two Agents, and the server has no data directory \
                     to relay files between them through (DISCURATOR_DATA_DIR)"
                        .to_owned(),
                ));
            }
            Some(target.id)
        }
    };
    let mut seen = HashSet::new();
    let ids: Vec<i64> = input
        .holding_ids
        .iter()
        .copied()
        .filter(|id| seen.insert(*id))
        .collect();
    if ids.is_empty() {
        return Err(ApiError::BadRequest(
            "a Bulk job needs at least one Holding".to_owned(),
        ));
    }
    if ids.len() > HOLDINGS_MAX {
        return Err(ApiError::BadRequest(format!(
            "a Bulk job can have at most {HOLDINGS_MAX} Holdings, not {}",
            ids.len()
        )));
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    let holdings = sqlx::query!(
        "SELECT h.id, h.folder,
                coalesce(array_agg(f.path ORDER BY f.path) FILTER (WHERE f.path IS NOT NULL), '{}')
                    AS \"paths!\"
         FROM holdings h LEFT JOIN library_files f ON f.holding_id = h.id
         WHERE h.media_library_id = $1 AND h.id = ANY($2)
         GROUP BY h.id",
        library.id,
        &ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let holdings: HashMap<i64, (String, Vec<String>)> = holdings
        .into_iter()
        .map(|row| (row.id, (row.folder, row.paths)))
        .collect();
    if let Some(missing) = ids.iter().find(|id| !holdings.contains_key(id)) {
        return Err(ApiError::BadRequest(format!(
            "there is no Holding {missing} in the Media library"
        )));
    }
    // Whether it is the library's own verify (`MediaLibrary.last_verify`).
    let bulk_id = sqlx::query_scalar!(
        "INSERT INTO bulk_jobs (media_library_id, action, left_behind, created_by,
                                target_media_library_id, scheduled_for, whole_library)
         VALUES ($1, $2, $3, $4, $5, $6,
                 $8 AND NOT EXISTS (
                     SELECT 1 FROM holdings h
                     WHERE h.media_library_id = $1 AND h.id <> ALL($7)
                       AND EXISTS (SELECT 1 FROM library_files f WHERE f.holding_id = h.id)))
         RETURNING id AS \"id!\"",
        library.id,
        input.action as BulkAction,
        input.left_behind as LeftBehindChoice,
        created_by,
        target,
        scheduled_for,
        &ids,
        input.action == BulkAction::Verify,
    )
    .fetch_one(&mut *tx)
    .await?;
    let mut changes = Vec::new();
    // What changes no folder needs no survey: planned in the background.
    if !input.action.moves_folders() {
        let positions: Vec<i32> = (0..ids.len() as i32).collect();
        let folders: Vec<String> = ids.iter().map(|id| holdings[id].0.clone()).collect();
        sqlx::query!(
            "INSERT INTO bulk_job_items (bulk_job_id, position, holding_id, folder, state)
             SELECT $1, position, holding_id, folder, 'surveying'
             FROM unnest($2::int[], $3::bigint[], $4::text[]) AS item (position, holding_id, folder)",
            bulk_id,
            &positions,
            &ids,
            &folders,
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        spawn_planning(state, bulk_id);
        publish(state, bulk_id, library.id);
        return get(&state.db, bulk_id).await?.ok_or(ApiError::NotFound);
    }
    for (chunk_index, chunk) in ids.chunks(SURVEY_CHUNK).enumerate() {
        let steps: Vec<PlanStep> = chunk
            .iter()
            .map(|id| {
                let (folder, paths) = &holdings[id];
                let folder = survey_folder(folder, paths);
                let below = format!("{folder}/");
                PlanStep::Survey {
                    path: folder.clone(),
                    known: paths
                        .iter()
                        .filter(|path| path.starts_with(&below))
                        .cloned()
                        .collect(),
                }
            })
            .collect();
        let operations = planner::plan_in(&mut tx, &library, &steps).await?;
        let change = jobs::create_in(
            &mut tx,
            NewJob {
                kind: JobKind::BulkSurvey,
                agent_id: library.agent_id,
                media_library_id: library.id,
                root_path: library.root_path.clone(),
                operations,
                created_by,
            },
            true,
        )
        .await?;
        let positions: Vec<i32> = (0..chunk.len())
            .map(|index| (chunk_index * SURVEY_CHUNK + index) as i32)
            .collect();
        let operations: Vec<i32> = (0..chunk.len() as i32).collect();
        let folders: Vec<String> = chunk.iter().map(|id| holdings[id].0.clone()).collect();
        sqlx::query!(
            "INSERT INTO bulk_job_items
                 (bulk_job_id, position, holding_id, folder, state, survey_job_id, survey_operation)
             SELECT $1, position, holding_id, folder, 'surveying', $2, operation
             FROM unnest($3::int[], $4::bigint[], $5::text[], $6::int[])
                 AS item (position, holding_id, folder, operation)",
            bulk_id,
            change.job_id,
            &positions,
            chunk,
            &folders,
            &operations,
        )
        .execute(&mut *tx)
        .await?;
        changes.push(change);
    }
    tx.commit().await?;
    tracing::info!(
        bulk_job = bulk_id,
        library = library.id,
        holdings = ids.len(),
        "planned surveying a bulk job's folders"
    );
    for change in changes {
        state.events.publish(change.event());
    }
    holdings::nudge(state, library.agent_id);
    publish(state, bulk_id, library.id);
    get(&state.db, bulk_id).await?.ok_or(ApiError::NotFound)
}

/// After a job ended: plan the items a survey job surveyed, or tell
/// browsers an item's job changed its bulk job's counts. In the
/// background.
pub fn after_job(state: &AppState, change: jobs::Change) {
    if !change.state.is_finished() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let outcome = if change.kind == JobKind::BulkSurvey {
            surveyed(&state, change.job_id).await
        } else {
            item_job_ended(&state, change.job_id).await
        };
        if let Err(error) = outcome {
            tracing::error!(
                job = change.job_id,
                error = &error as &dyn std::error::Error,
                "couldn't follow up a bulk job's job"
            );
        }
    });
}

async fn item_job_ended(state: &AppState, job_id: i64) -> Result<(), ApiError> {
    if let Some(row) = sqlx::query!(
        "SELECT b.id, b.media_library_id FROM bulk_job_items i
         JOIN bulk_jobs b ON b.id = i.bulk_job_id WHERE i.job_id = $1",
        job_id
    )
    .fetch_optional(&state.db)
    .await?
    {
        publish(state, row.id, row.media_library_id);
        notify_scheduled(state, row.id).await?;
    }
    Ok(())
}

/// The Mirror `library_id` was compared again: what a scheduled verify of it
/// found may have been repaired by now, or can't be.
pub(crate) async fn verify_settled(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let waiting = sqlx::query_scalar!(
        "SELECT b.id FROM bulk_jobs b
         WHERE b.media_library_id = $1 AND b.scheduled_for IS NOT NULL
           AND b.notified_at IS NULL AND b.state IN ('executed', 'cancelled')",
        library_id
    )
    .fetch_all(&state.db)
    .await?;
    for id in waiting {
        notify_scheduled(state, id).await?;
    }
    Ok(())
}

/// Once a scheduled verify (#504) has ended, tell Administrators what it found,
/// if anything, once. A Mirror's first repairs what it can.
async fn notify_scheduled(state: &AppState, id: i64) -> Result<(), ApiError> {
    if following::repairs::unsettled(&mut *state.db.acquire().await?, id).await? {
        return Ok(());
    }
    let Some(ended) = sqlx::query!(
        r#"UPDATE bulk_jobs b SET notified_at = now()
           WHERE b.id = $1 AND b.scheduled_for IS NOT NULL AND b.notified_at IS NULL
             AND b.state IN ('executed', 'cancelled')
             AND NOT EXISTS (SELECT 1 FROM bulk_job_items i JOIN jobs j ON j.id = i.job_id
                             WHERE i.bulk_job_id = b.id
                               AND j.state IN ('planned', 'queued', 'running'))
           RETURNING b.media_library_id, b.scheduled_for AS "scheduled_for!""#,
        id
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(());
    };
    let verify = media_libraries::scheduled_verify(&state.db, id, ended.scheduled_for).await?;
    tracing::info!(
        bulk_job = id,
        library = ended.media_library_id,
        damaged = verify.damaged,
        missing = verify.missing,
        repaired = verify.repaired,
        unrepaired = verify.unrepaired,
        failed = verify.failed,
        "a scheduled verify ended"
    );
    if verify.found_problems() {
        state
            .events
            .publish(LiveEvent::ScheduledVerifyFoundProblems {
                bulk_job_id: id,
                media_library_id: ended.media_library_id,
                damaged: verify.damaged,
                missing: verify.missing,
                unrepaired: verify.unrepaired,
                failed: verify.failed,
            });
    }
    Ok(())
}

/// The survey job `job_id` ended: plan each item it surveyed, and once a
/// bulk job has none left surveying, it is `planned`.
async fn surveyed(state: &AppState, job_id: i64) -> Result<(), ApiError> {
    let Some(bulk) = sqlx::query!(
        r#"SELECT DISTINCT b.id, b.media_library_id, b.left_behind AS "left_behind: LeftBehindChoice",
                  b.action AS "action: BulkAction", b.target_media_library_id
           FROM bulk_job_items i JOIN bulk_jobs b ON b.id = i.bulk_job_id
           WHERE i.survey_job_id = $1"#,
        job_id
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(());
    };
    let library = media_libraries::get(&state.db, bulk.media_library_id).await?;
    let target = match bulk.target_media_library_id {
        Some(target_id) => media_libraries::get(&state.db, target_id).await?,
        None => None,
    };
    let job = sqlx::query!(
        r#"SELECT root_path, error, operations AS "operations: Json<Vec<Operation>>"
           FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&state.db)
    .await?;
    let results: HashMap<i32, OperationOutcome> = sqlx::query!(
        r#"SELECT operation, outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results WHERE job_id = $1"#,
        job_id
    )
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|row| (row.operation, row.outcome.0))
    .collect();
    let items = sqlx::query!(
        "SELECT position, holding_id, survey_operation FROM bulk_job_items
         WHERE bulk_job_id = $1 AND survey_job_id = $2 AND state = 'surveying'
         ORDER BY position",
        bulk.id,
        job_id
    )
    .fetch_all(&state.db)
    .await?;
    let root = job
        .root_path
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let naming = match &library {
        Some(library) => Some(library.naming()?),
        None => None,
    };
    for item in items {
        let outcome = item
            .survey_operation
            .and_then(|operation| results.get(&operation));
        let decided = match (&library, &naming, item.holding_id, outcome) {
            (None, ..) | (_, None, ..) => Err("the Media library is gone".to_owned()),
            (_, _, None, _) => Err("the Holding is gone".to_owned()),
            (Some(library), Some(naming), Some(holding_id), Some(outcome)) => {
                let surveyed = item
                    .survey_operation
                    .and_then(|operation| job.operations.0.get(operation as usize))
                    .and_then(|operation| match operation {
                        Operation::Survey { path, .. } => {
                            path.strip_prefix(&format!("{root}/")).map(str::to_owned)
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                match found_in(outcome, &root) {
                    Ok(found) => match (bulk.action, &target) {
                        (BulkAction::Rename, _) => {
                            plan_item(
                                &state.db,
                                library,
                                naming,
                                bulk.id,
                                holding_id,
                                (&surveyed, &found),
                                bulk.left_behind,
                            )
                            .await
                        }
                        (_, None) => Err("the target Media library is gone".to_owned()),
                        (action, Some(target)) => {
                            plan_transfer(
                                &state.db,
                                library,
                                target,
                                bulk.id,
                                holding_id,
                                (&surveyed, &found),
                                (action, bulk.left_behind),
                            )
                            .await
                        }
                    },
                    Err(why) => Err(why),
                }
            }
            (.., None) => Err(format!(
                "the survey of its folder didn't get there: {}",
                job.error.as_deref().unwrap_or("it stopped before")
            )),
        };
        let (state_now, reason, plan) = match decided {
            Ok(plan) => (ItemState::Planned, None, Some(plan)),
            Err(why) => (ItemState::Skipped, Some(why), None),
        };
        sqlx::query!(
            "UPDATE bulk_job_items SET state = $3, reason = $4, plan = $5
             WHERE bulk_job_id = $1 AND position = $2 AND state = 'surveying'",
            bulk.id,
            item.position,
            state_now as ItemState,
            reason,
            plan.map(Json) as Option<Json<ItemPlan>>,
        )
        .execute(&state.db)
        .await?;
    }
    sqlx::query!(
        "UPDATE bulk_jobs SET state = 'planned', planned_at = now(), updated_at = now()
         WHERE id = $1 AND state = 'surveying'
           AND NOT EXISTS (SELECT 1 FROM bulk_job_items
                           WHERE bulk_job_id = $1 AND state = 'surveying')",
        bulk.id
    )
    .execute(&state.db)
    .await?;
    publish(state, bulk.id, bulk.media_library_id);
    Ok(())
}

/// What a `survey`'s outcome found, relative to `root`, and whether it
/// listed only part. `Err` with why there is nothing to plan with.
fn found_in(outcome: &OperationOutcome, root: &str) -> Result<(Vec<Found>, bool), String> {
    let OperationOutcome::Done {
        surveyed: Some(survey),
        note,
        ..
    } = outcome
    else {
        return Err(format!(
            "the survey of its folder didn't finish: {}",
            outcome.message().unwrap_or("it found nothing")
        ));
    };
    if note.as_deref() == Some("nothing there") {
        return Err(
            "its folder isn't there: scan the Media library to find where it went".to_owned(),
        );
    }
    let prefix = format!("{root}/");
    let found = survey
        .entries
        .iter()
        .filter_map(|entry| {
            Some(Found {
                path: entry.path.strip_prefix(&prefix)?.to_owned(),
                kind: entry.kind,
                hashes: entry.hashes.clone(),
            })
        })
        .collect();
    Ok((found, survey.truncated))
}

/// Plan one item of the bulk job `bulk_id`: the Holding `holding_id`'s
/// job, as things are now, with what its survey `found`. `Err` with why it
/// is skipped.
async fn plan_item(
    db: &PgPool,
    library: &MediaLibrary,
    naming: &crate::media_libraries::naming::Naming,
    bulk_id: i64,
    holding_id: i64,
    (surveyed, (found, truncated)): (&str, &(Vec<Found>, bool)),
    choice: LeftBehindChoice,
) -> Result<ItemPlan, String> {
    let planned = async {
        let mut tx = db.begin().await?;
        if let Some(job_id) = pending_job(&mut tx, holding_id).await? {
            return Ok(Err(format!(
                "Job {job_id} on its files hasn't ended: plan it again once it has"
            )));
        }
        // Its own number first; then, if another Holding has that folder (and
        // isn't one of this bulk job's, which moves away first) or another
        // item of this bulk job goes there, the lowest number free.
        let mut number = None;
        let mut candidates = 1..=NUMBER_MAX;
        let prepared = loop {
            let (prepared, occupant) =
                match rename::prepare_with(&mut tx, library, naming, holding_id, number).await {
                    Ok(prepared) => prepared,
                    Err(
                        ApiError::Conflict(why)
                        | ApiError::Unprocessable(why)
                        | ApiError::BadRequest(why),
                    ) => return Ok(Err(why)),
                    Err(ApiError::NotFound) => return Ok(Err("the Holding is gone".to_owned())),
                    Err(error) => return Err(error),
                };
            let blocked = match &occupant {
                Some(occupant) => !in_bulk(&mut tx, bulk_id, occupant.holding_id).await?,
                None => false,
            };
            let taken = prepared.new_folder != prepared.old_folder
                && sqlx::query_scalar!(
                    r#"SELECT EXISTS (SELECT 1 FROM bulk_job_items
                       WHERE bulk_job_id = $1 AND holding_id <> $2 AND state = 'planned'
                         AND (lower(plan->>'new_folder') = lower($3)
                              OR starts_with(lower($3), lower(plan->>'new_folder') || '/')
                              OR starts_with(lower(plan->>'new_folder'), lower($3) || '/')))
                       AS "taken!""#,
                    bulk_id,
                    holding_id,
                    prepared.new_folder,
                )
                .fetch_one(&mut *tx)
                .await?;
            if !blocked && !taken {
                break prepared;
            }
            let own = prepared.number;
            match candidates.find(|candidate| Some(*candidate) != number && *candidate != own) {
                Some(next) => number = Some(next),
                None => {
                    return Ok(Err(format!(
                        "every folder like {} up to number {NUMBER_MAX} is taken",
                        prepared.new_folder
                    )));
                }
            }
        };
        tx.rollback().await?;
        Ok::<_, ApiError>(Ok(prepared))
    }
    .await;
    let prepared = match planned {
        Ok(Ok(prepared)) => prepared,
        Ok(Err(why)) => return Err(why),
        Err(error) => return Err(format!("it couldn't be planned: {error}")),
    };
    let paths: Vec<String> = prepared
        .moves
        .iter()
        .map(|step| step.from.clone())
        .chain(prepared.staying.iter().cloned())
        .collect();
    let surveying = survey_folder(&prepared.old_folder, &paths);
    if surveying != surveyed {
        return Err(format!(
            "its files moved to {surveying} after {surveyed} was surveyed: plan it again"
        ));
    }
    let staying: Vec<&str> = prepared.staying.iter().map(String::as_str).collect();
    let (steps, left_behind) = left_behind::plan(
        &surveying,
        &prepared.new_folder,
        &prepared.moves,
        &staying,
        found,
        choice,
        &rename::temporary(holding_id),
    );
    Ok(ItemPlan {
        number: Some(prepared.number),
        steps,
        moves: prepared
            .moves
            .iter()
            .map(|step| PathMove {
                from: step.from.clone(),
                to: step.to.clone(),
            })
            .collect(),
        old_folder: prepared.old_folder,
        new_folder: prepared.new_folder,
        left_behind,
        left_behind_truncated: *truncated,
        ..ItemPlan::default()
    })
}

/// Plan one item of a copy or move bulk job `bulk_id`: the Holding
/// `holding_id`'s Transfer into `target`, as things are now, and what a
/// move leaves behind of what its survey `found`. `Err` with why it is
/// skipped.
async fn plan_transfer(
    db: &PgPool,
    library: &MediaLibrary,
    target: &MediaLibrary,
    bulk_id: i64,
    holding_id: i64,
    (surveyed, (found, truncated)): (&str, &(Vec<Found>, bool)),
    (action, choice): (BulkAction, LeftBehindChoice),
) -> Result<ItemPlan, String> {
    let planned = async {
        let mut tx = db.begin().await?;
        if let Some(job_id) = pending_job(&mut tx, holding_id).await? {
            return Ok(Err(format!(
                "Job {job_id} on its files hasn't ended: plan it again once it has"
            )));
        }
        if let Some(transfer_id) = pending_transfer(&mut tx, holding_id).await? {
            return Ok(Err(format!(
                "Transfer {transfer_id} of it hasn't ended: plan it again once it has"
            )));
        }
        let plan = match transfers::plan(&mut tx, library, target, holding_id).await {
            Ok(plan) => plan,
            Err(
                ApiError::Conflict(why) | ApiError::Unprocessable(why) | ApiError::BadRequest(why),
            ) => return Ok(Err(why)),
            Err(ApiError::NotFound) => return Ok(Err("the Holding is gone".to_owned())),
            Err(error) => return Err(error),
        };
        if let Some(position) = sqlx::query_scalar!(
            "SELECT position FROM bulk_job_items
             WHERE bulk_job_id = $1 AND holding_id <> $2 AND state = 'planned'
               AND (lower(plan->>'new_folder') = lower($3)
                    OR starts_with(lower($3), lower(plan->>'new_folder') || '/')
                    OR starts_with(lower(plan->>'new_folder'), lower($3) || '/'))
             LIMIT 1",
            bulk_id,
            holding_id,
            plan.new_folder,
        )
        .fetch_optional(&mut *tx)
        .await?
        {
            return Ok(Err(format!(
                "the Holding at position {position} of this Bulk job goes to {} in the target \
                 Media library as well: copy or move them one at a time",
                plan.new_folder
            )));
        }
        tx.rollback().await?;
        Ok::<_, ApiError>(Ok(plan))
    }
    .await;
    let plan = match planned {
        Ok(Ok(plan)) => plan,
        Ok(Err(why)) => return Err(why),
        Err(error) => return Err(format!("it couldn't be planned: {error}")),
    };
    let paths: Vec<String> = plan.files.iter().map(|file| file.from.clone()).collect();
    let surveying = survey_folder(&plan.old_folder, &paths);
    if surveying != surveyed {
        return Err(format!(
            "its files moved to {surveying} after {surveyed} was surveyed: plan it again"
        ));
    }
    let left_behind = match action {
        BulkAction::Move => transfers::left_behind(&plan, found, choice),
        _ => Vec::new(),
    };
    Ok(ItemPlan {
        moves: plan
            .files
            .iter()
            .map(|file| PathMove {
                from: file.from.clone(),
                to: file.to.clone(),
            })
            .collect(),
        old_folder: plan.old_folder,
        new_folder: plan.new_folder,
        left_behind,
        left_behind_truncated: *truncated && action == BulkAction::Move,
        ..ItemPlan::default()
    })
}

/// The folder to survey for a Holding in `folder` with its files at
/// `paths`: its folder, or, when none of its files is in it (a rename cut
/// off part way, which gave it its new folder before moving them), the
/// deepest folder all its files are in.
pub fn survey_folder(folder: &str, paths: &[String]) -> String {
    let below = format!("{folder}/");
    if paths.is_empty() || paths.iter().any(|path| path.starts_with(&below)) {
        return folder.to_owned();
    }
    let mut common: Vec<&str> = paths[0].split('/').collect();
    common.pop();
    for path in &paths[1..] {
        let levels: Vec<&str> = path.split('/').collect();
        let same = common
            .iter()
            .zip(&levels[..levels.len() - 1])
            .take_while(|(a, b)| a == b)
            .count();
        common.truncate(same);
    }
    if common.is_empty() {
        folder.to_owned()
    } else {
        common.join("/")
    }
}

/// The most distinguishing numbers tried for a rename's folder.
const NUMBER_MAX: u32 = 1000;

/// Whether the Holding `holding_id` is one of the bulk job `bulk_id`'s
/// items still to be made into its job (so it moves away first).
async fn in_bulk(tx: &mut PgConnection, bulk_id: i64, holding_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM bulk_job_items
                          WHERE bulk_job_id = $1 AND holding_id = $2
                            AND state IN ('surveying', 'planned')) AS "in_bulk!""#,
        bulk_id,
        holding_id
    )
    .fetch_one(&mut *tx)
    .await
}

/// The Transfer of the Holding `holding_id` that hasn't ended, if any.
async fn pending_transfer(tx: &mut PgConnection, holding_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM transfers
         WHERE (holding_id = $1 OR target_holding_id = $1) AND state IN ('copying', 'removing')
         ORDER BY id LIMIT 1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await
}

/// The job on the Holding `holding_id`'s files that hasn't ended, if any.
async fn pending_job(tx: &mut PgConnection, holding_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = $1 AND j.state IN ('planned', 'queued', 'running')
         ORDER BY hj.job_id LIMIT 1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await
}

/// Execute the planned bulk job `id`: make each planned item into a job,
/// in the background. 409 unless it is planned.
pub async fn execute(state: &AppState, id: i64) -> Result<BulkJob, ApiError> {
    let library_id = sqlx::query_scalar!(
        r#"UPDATE bulk_jobs SET state = 'executing', executed_at = now(), updated_at = now()
           WHERE id = $1 AND state = 'planned' RETURNING media_library_id"#,
        id
    )
    .fetch_optional(&state.db)
    .await?;
    let Some(library_id) = library_id else {
        return match get(&state.db, id).await? {
            None => Err(ApiError::NotFound),
            Some(bulk) => Err(ApiError::Conflict(format!(
                "the Bulk job is {}, not planned: only a dry run is executed",
                serde_json::to_value(bulk.state)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_owned))
                    .unwrap_or_default()
            ))),
        };
    };
    spawn_run(state, id);
    publish(state, id, library_id);
    get(&state.db, id).await?.ok_or(ApiError::NotFound)
}

fn spawn_run(state: &AppState, id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = run(&state, id).await {
            tracing::error!(
                bulk_job = id,
                error = &error as &dyn std::error::Error,
                "couldn't execute a bulk job"
            );
        }
    });
}

/// Carry on executing the bulk jobs a restart stopped part way.
pub async fn resume(state: &AppState) -> Result<(), ApiError> {
    // Those a restart stopped while planning without a survey.
    for id in sqlx::query_scalar!(
        "SELECT DISTINCT b.id FROM bulk_jobs b JOIN bulk_job_items i ON i.bulk_job_id = b.id
         WHERE b.state = 'surveying' AND i.state = 'surveying' AND i.survey_job_id IS NULL"
    )
    .fetch_all(&state.db)
    .await?
    {
        spawn_planning(state, id);
    }
    let ids = sqlx::query_scalar!("SELECT id FROM bulk_jobs WHERE state = 'executing'")
        .fetch_all(&state.db)
        .await?;
    for id in ids {
        tracing::info!(bulk_job = id, "carrying on executing a bulk job");
        spawn_run(state, id);
    }
    Ok(())
}

/// Make each planned item of the bulk job `id` into a job, in order, until
/// none is left or it is cancelled; then it is `executed`.
async fn run(state: &AppState, id: i64) -> Result<(), ApiError> {
    let bulk = sqlx::query!(
        r#"SELECT media_library_id, created_by, action AS "action: BulkAction",
                  target_media_library_id
           FROM bulk_jobs WHERE id = $1"#,
        id
    )
    .fetch_one(&state.db)
    .await?;
    let Some(library) = media_libraries::get(&state.db, bulk.media_library_id).await? else {
        return Ok(());
    };
    let naming = library.naming()?;
    let target = match bulk.target_media_library_id {
        Some(target_id) => media_libraries::get(&state.db, target_id).await?,
        None => None,
    };
    let mut made = 0usize;
    // In order, in passes: an item whose new folder another item of this
    // bulk job has yet waits for that one to move away, until a pass makes
    // nothing more.
    loop {
        let mut cursor = -1;
        let mut progress = false;
        let mut waiting: Vec<(i32, String)> = Vec::new();
        loop {
            let item = sqlx::query!(
                r#"SELECT i.position, i.holding_id, i.plan AS "plan: Json<ItemPlan>"
                   FROM bulk_job_items i JOIN bulk_jobs b ON b.id = i.bulk_job_id
                   WHERE i.bulk_job_id = $1 AND i.state = 'planned' AND b.state = 'executing'
                     AND i.position > $2
                   ORDER BY i.position LIMIT 1"#,
                id,
                cursor
            )
            .fetch_optional(&state.db)
            .await?;
            let Some(item) = item else { break };
            cursor = item.position;
            let mut undo = None;
            let outcome = match (item.holding_id, item.plan, bulk.action, &target) {
                (_, Some(Json(plan)), BulkAction::Restore, Some(source)) => {
                    following::restore::execute(
                        state,
                        (&library, source),
                        (id, item.position),
                        &plan,
                        bulk.created_by,
                    )
                    .await?
                    .map(Made::Transfer)
                    .map_err(|refused| {
                        undo = refused.undo_change_set_id;
                        Refusal::No(refused.why)
                    })
                }
                (Some(holding_id), Some(Json(plan)), BulkAction::Rename, _) => {
                    execute_item(
                        state,
                        &library,
                        &naming,
                        (id, holding_id),
                        &plan,
                        bulk.created_by,
                    )
                    .await?
                }
                (Some(holding_id), Some(Json(plan)), action, Some(target)) => execute_transfer(
                    state,
                    (&library, target),
                    holding_id,
                    &plan,
                    (action, id),
                    bulk.created_by,
                )
                .await?
                .map(Made::Transfer)
                .map_err(Refusal::No),
                (Some(holding_id), Some(_), action, None) => {
                    simple(state, action, holding_id, bulk.created_by).await?
                }
                _ => Err(Refusal::No("the Holding is gone".to_owned())),
            };
            let (job_id, transfer_id, reason) = match outcome {
                Ok(Made::Job(change)) => {
                    state.events.publish(change.event());
                    (Some(change.job_id), None, None)
                }
                Ok(Made::Transfer(transfer_id)) => (None, Some(transfer_id), None),
                Err(Refusal::Wait(why)) => {
                    waiting.push((item.position, why));
                    continue;
                }
                Err(Refusal::No(why)) => (None, None, Some(why)),
            };
            progress = true;
            let item_state = match (job_id, transfer_id) {
                (Some(_), _) => ItemState::Job,
                (_, Some(_)) => ItemState::Transfer,
                _ => ItemState::Refused,
            };
            sqlx::query!(
                "UPDATE bulk_job_items SET state = $3, job_id = $4, transfer_id = $5, reason = $6,
                                           undo_change_set_id = $7
                 WHERE bulk_job_id = $1 AND position = $2",
                id,
                item.position,
                item_state as ItemState,
                job_id,
                transfer_id,
                reason,
                undo,
            )
            .execute(&state.db)
            .await?;
            if let Some(job_id) = job_id {
                sqlx::query!(
                    "UPDATE jobs SET scheduled = true
                     WHERE id = $1
                       AND EXISTS (SELECT 1 FROM bulk_jobs
                                   WHERE id = $2 AND scheduled_for IS NOT NULL)",
                    job_id,
                    id,
                )
                .execute(&state.db)
                .await?;
            }
            if let Some(transfer_id) = transfer_id {
                // The bulk job may have been stopped as this was made. The
                // lock waits for a [`cancel`] that looked before it was.
                let stopped = sqlx::query_scalar!(
                    r#"SELECT state = 'cancelled' AS "stopped!" FROM bulk_jobs WHERE id = $1
                       FOR SHARE"#,
                    id
                )
                .fetch_one(&state.db)
                .await?;
                if stopped {
                    transfers::cancel_all(state, &[transfer_id]).await?;
                } else {
                    transfers::advance(state, transfer_id).await?;
                }
            }
            made += 1;
            if made.is_multiple_of(50) {
                holdings::nudge(state, library.agent_id);
                publish(state, id, library.id);
            }
        }
        if waiting.is_empty() {
            break;
        }
        if !progress {
            for (position, why) in waiting {
                sqlx::query!(
                    "UPDATE bulk_job_items SET state = 'refused', reason = $3
                     WHERE bulk_job_id = $1 AND position = $2 AND state = 'planned'",
                    id,
                    position,
                    why,
                )
                .execute(&state.db)
                .await?;
            }
            break;
        }
    }
    sqlx::query!(
        "UPDATE bulk_jobs SET state = 'executed', updated_at = now()
         WHERE id = $1 AND state = 'executing'",
        id
    )
    .execute(&state.db)
    .await?;
    holdings::nudge(state, library.agent_id);
    publish(state, id, library.id);
    tracing::info!(bulk_job = id, jobs = made, "executed a bulk job");
    // Every job of it may have ended already, or none been made.
    notify_scheduled(state, id).await?;
    Ok(())
}

/// What an item was made into.
enum Made {
    Job(jobs::Change),
    Transfer(i64),
}

/// Make one planned item of a copy or move into its Transfer, if it is
/// still as planned. `Ok(Err)` with why not.
async fn execute_transfer(
    state: &AppState,
    (library, target): (&MediaLibrary, &MediaLibrary),
    holding_id: i64,
    plan: &ItemPlan,
    (action, bulk_id): (BulkAction, i64),
    created_by: Option<i64>,
) -> Result<Result<i64, String>, ApiError> {
    let mut tx = state.db.begin().await?;
    let (first, second) = if library.id < target.id {
        (library.id, target.id)
    } else {
        (target.id, library.id)
    };
    lock_library(&mut tx, first).await?;
    lock_library(&mut tx, second).await?;
    if let Some(job_id) = pending_job(&mut tx, holding_id).await? {
        return Ok(Err(format!(
            "Job {job_id} on its files hadn't ended: plan it again once it has"
        )));
    }
    if let Some(transfer_id) = pending_transfer(&mut tx, holding_id).await? {
        return Ok(Err(format!(
            "Transfer {transfer_id} of it hadn't ended: plan it again once it has"
        )));
    }
    let now = match transfers::plan(&mut tx, library, target, holding_id).await {
        Ok(now) => now,
        Err(ApiError::Conflict(why) | ApiError::Unprocessable(why) | ApiError::BadRequest(why)) => {
            return Ok(Err(why));
        }
        Err(ApiError::NotFound) => return Ok(Err("the Holding is gone".to_owned())),
        Err(error) => return Err(error),
    };
    let moves: Vec<PathMove> = now
        .files
        .iter()
        .map(|file| PathMove {
            from: file.from.clone(),
            to: file.to.clone(),
        })
        .collect();
    if now.old_folder != plan.old_folder || now.new_folder != plan.new_folder || moves != plan.moves
    {
        return Ok(Err(
            "it changed since the dry run (its folder, or where its files go): plan it again"
                .to_owned(),
        ));
    }
    let (brought, trash) = transfers::chosen(&plan.left_behind);
    let kind = match action {
        BulkAction::Move => transfers::TransferKind::Move,
        _ => transfers::TransferKind::Copy,
    };
    let transfer_id = match transfers::start(
        &mut tx,
        kind,
        library,
        target,
        holding_id,
        &now,
        &brought,
        &trash,
        created_by,
        Some(bulk_id),
        &state.transfer_spool,
    )
    .await
    {
        Ok(id) => id,
        Err(ApiError::Conflict(why) | ApiError::Unprocessable(why)) => return Ok(Err(why)),
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    state.events.publish(LiveEvent::HoldingsChanged {
        release_id: now.release_id,
        media_library_id: target.id,
    });
    Ok(Ok(transfer_id))
}

/// Why an item wasn't made into its job.
enum Refusal {
    /// Another item of the bulk job is in its new folder still: it waits for
    /// that one to move away.
    Wait(String),
    No(String),
}

/// Make a planned item of a fix tags, ReplayGain or verify bulk job into
/// its job, planned now, as the Holding's own button does.
async fn simple(
    state: &AppState,
    action: BulkAction,
    holding_id: i64,
    created_by: Option<i64>,
) -> Result<Result<Made, Refusal>, ApiError> {
    let planned = match action {
        BulkAction::FixTags => match holdings::retag::fix(state, holding_id).await {
            Ok(Some(job_id)) => Ok(job_id),
            Ok(None) => Err(ApiError::Conflict(
                "its tags are what the Media library's rules give them now".to_owned(),
            )),
            Err(error) => Err(error),
        },
        BulkAction::ReplayGain => {
            holdings::replay_gain::measure(state, holding_id, created_by).await
        }
        BulkAction::Verify => holdings::verify::verify(state, holding_id, created_by).await,
        BulkAction::Rename | BulkAction::Copy | BulkAction::Move | BulkAction::Restore => {
            return Ok(Err(Refusal::No(
                "the target Media library is gone".to_owned(),
            )));
        }
    };
    match planned {
        Ok(job_id) => Ok(Ok(Made::Job(jobs::current(&state.db, job_id).await?))),
        Err(ApiError::Conflict(why) | ApiError::Unprocessable(why) | ApiError::BadRequest(why)) => {
            Ok(Err(Refusal::No(why)))
        }
        Err(ApiError::NotFound) => Ok(Err(Refusal::No("the Holding is gone".to_owned()))),
        Err(error) => Err(error),
    }
}

/// Make one planned item of a rename into its job, queued, if it is still
/// as planned.
async fn execute_item(
    state: &AppState,
    library: &MediaLibrary,
    naming: &crate::media_libraries::naming::Naming,
    (bulk_id, holding_id): (i64, i64),
    plan: &ItemPlan,
    created_by: Option<i64>,
) -> Result<Result<Made, Refusal>, ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    if let Some(job_id) = pending_job(&mut tx, holding_id).await? {
        return Ok(Err(Refusal::No(format!(
            "Job {job_id} on its files hadn't ended: plan it again once it has"
        ))));
    }
    let (prepared, occupant) =
        match rename::prepare_with(&mut tx, library, naming, holding_id, plan.number).await {
            Ok(prepared) => prepared,
            Err(
                ApiError::Conflict(why) | ApiError::Unprocessable(why) | ApiError::BadRequest(why),
            ) => {
                return Ok(Err(Refusal::No(why)));
            }
            Err(ApiError::NotFound) => {
                return Ok(Err(Refusal::No("the Holding is gone".to_owned())));
            }
            Err(error) => return Err(error),
        };
    if let Some(occupant) = occupant {
        let why = format!(
            "{} {}, where this one's files would go ({})",
            rename::OCCUPIED,
            occupant.folder,
            prepared.new_folder
        );
        return Ok(Err(
            if in_bulk(&mut tx, bulk_id, occupant.holding_id).await? {
                Refusal::Wait(why)
            } else {
                Refusal::No(why)
            },
        ));
    }
    let moves: Vec<PathMove> = prepared
        .moves
        .iter()
        .map(|step| PathMove {
            from: step.from.clone(),
            to: step.to.clone(),
        })
        .collect();
    if prepared.old_folder != plan.old_folder
        || prepared.new_folder != plan.new_folder
        || moves != plan.moves
    {
        return Ok(Err(Refusal::No(
            "it changed since the dry run (its folder, or where its files go): plan it again"
                .to_owned(),
        )));
    }
    let change = match rename::start(
        &mut tx,
        library,
        holding_id,
        &prepared,
        &plan.steps,
        created_by,
    )
    .await
    {
        Ok(change) => change,
        Err(ApiError::Conflict(why) | ApiError::Unprocessable(why) | ApiError::BadRequest(why)) => {
            return Ok(Err(Refusal::No(why)));
        }
        Err(error) => return Err(error),
    };
    tx.commit().await?;
    state.events.publish(LiveEvent::HoldingsChanged {
        release_id: prepared.release_id,
        media_library_id: library.id,
    });
    Ok(Ok(Made::Job(change)))
}

/// Stop the bulk job `id`, for a User: what hasn't started won't, and a job
/// that runs finishes. Its Transfers under way stop too, each as when it is
/// stopped by itself ([`transfers::cancel`]): one may take days, or wait for
/// an Agent that never comes back. 409 once it is stopped already, or nothing
/// of it is left to stop. A Transfer that failed stays, to be retried.
pub async fn cancel(state: &AppState, id: i64) -> Result<BulkJob, ApiError> {
    let mut tx = state.db.begin().await?;
    let Some(bulk) = sqlx::query!(
        r#"SELECT media_library_id, action AS "action: BulkAction", state AS "state: Stored"
           FROM bulk_jobs WHERE id = $1 FOR UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(ApiError::NotFound);
    };
    let queued: Vec<i64> = sqlx::query_scalar!(
        "SELECT j.id FROM jobs j
         WHERE j.state IN ('planned', 'queued')
           AND (j.id IN (SELECT job_id FROM bulk_job_items WHERE bulk_job_id = $1)
                OR j.id IN (SELECT survey_job_id FROM bulk_job_items WHERE bulk_job_id = $1))",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    // The last first, so that none starts in the room of one stopped before.
    let transfers = sqlx::query_scalar!(
        "SELECT id FROM transfers
         WHERE bulk_job_id = $1 AND state = 'copying' AND NOT switched ORDER BY id DESC",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    // One stopped as the server went down may have Transfers left to stop.
    if bulk.state == Stored::Cancelled && transfers.is_empty() {
        return Err(ApiError::Conflict(
            "the Bulk job is stopped already".to_owned(),
        ));
    }
    if bulk.state == Stored::Executed && queued.is_empty() && transfers.is_empty() {
        return Err(ApiError::Conflict(match bulk.action {
            BulkAction::Copy | BulkAction::Move | BulkAction::Restore => {
                "nothing of the Bulk job is left to stop: each of its Transfers has ended, or has \
                 only the old files left to remove"
                    .to_owned()
            }
            _ => "every Holding's Job of the Bulk job has started: stop a running one on its own"
                .to_owned(),
        }));
    }
    sqlx::query!(
        "UPDATE bulk_jobs SET state = 'cancelled', stopped_by = 'user', cancelled_at = now(),
             updated_at = now()
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE bulk_job_items SET state = 'cancelled'
         WHERE bulk_job_id = $1 AND state IN ('surveying', 'planned')",
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for job_id in queued {
        match jobs::cancel(&state.db, job_id, StoppedBy::User).await {
            Ok(jobs::Cancelling::Cancelled(change)) => {
                state.events.publish(change.event());
                holdings::after_job(state, change);
            }
            // It started meanwhile: it stops after the operation it is in.
            Ok(jobs::Cancelling::Requested(change)) => {
                state.events.publish(change.event());
                let command = discurator_protocol::Command::CancelJob {
                    job_id: discurator_protocol::JobId(job_id),
                };
                if let Err(crate::connections::SendError::NotConnected) =
                    state.connections.send(change.agent_id, command)
                {
                    for change in
                        jobs::interrupt(&state.db, &[job_id], "its Agent was offline").await?
                    {
                        state.events.publish(change.event());
                        holdings::after_job(state, change);
                    }
                }
            }
            // It started or ended meanwhile: it carries on.
            Err(ApiError::Conflict(_)) => {}
            Err(error) => return Err(error),
        }
    }
    transfers::cancel_all(state, &transfers).await?;
    publish(state, id, bulk.media_library_id);
    get(&state.db, id).await?.ok_or(ApiError::NotFound)
}

pub(crate) fn publish(state: &AppState, bulk_job_id: i64, media_library_id: i64) {
    state.events.publish(LiveEvent::BulkJobChanged {
        bulk_job_id,
        media_library_id,
    });
}

/// The bulk job `id`, with its counts.
pub async fn get(db: &PgPool, id: i64) -> Result<Option<BulkJob>, ApiError> {
    let filter = BulkJobFilter {
        limit: 1,
        ..BulkJobFilter::default()
    };
    Ok(load(db, Some(id), &filter).await?.0.pop())
}

/// A library's bulk jobs, newest first: `NotFound` for no such library.
pub async fn list(db: &PgPool, library_id: i64, limit: i64) -> Result<Vec<BulkJob>, ApiError> {
    if media_libraries::get(db, library_id).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    let filter = BulkJobFilter {
        library_id: Some(library_id),
        limit,
        ..BulkJobFilter::default()
    };
    Ok(load(db, None, &filter).await?.0)
}

/// Every library's bulk jobs that `filter` matches, newest first unless it
/// says otherwise (#524, #1233).
pub async fn list_all(db: &PgPool, filter: &BulkJobFilter) -> Result<BulkJobPage, ApiError> {
    let (bulk_jobs, total) = load(db, None, filter).await?;
    Ok(BulkJobPage { bulk_jobs, total })
}

/// The bulk jobs that match, and how many match over every page.
async fn load(
    db: &PgPool,
    id: Option<i64>,
    filter: &BulkJobFilter,
) -> Result<(Vec<BulkJob>, i64), ApiError> {
    let about = About::find(db, filter.q.as_deref()).await?;
    let searching = about.is_some();
    let about = about.unwrap_or_default();
    let rows = sqlx::query!(
        r#"SELECT b.id, b.media_library_id, b.action AS "action: BulkAction",
                  b.target_media_library_id,
                  b.left_behind AS "left_behind: LeftBehindChoice", b.state AS "state: Stored",
                  b.stopped_by AS "stopped_by: StoppedBy",
                  b.created_by, b.created_at, b.planned_at, b.executed_at, b.cancelled_at,
                  count(i.position) AS "holdings!",
                  count(*) FILTER (WHERE i.state = 'surveying') AS "surveying!",
                  count(*) FILTER (WHERE i.state = 'planned') AS "planned!",
                  count(*) FILTER (WHERE i.state = 'skipped') AS "skipped!",
                  count(*) FILTER (WHERE i.state = 'refused') AS "refused!",
                  count(*) FILTER (WHERE i.state = 'cancelled'
                                   OR b.state = 'cancelled'
                                      AND 'cancelled' IN (j.state::text, t.state::text))
                      AS "cancelled!",
                  count(*) FILTER (WHERE j.state IN ('planned', 'queued')) AS "queued!",
                  count(*) FILTER (WHERE j.state = 'running'
                                   OR t.state IN ('copying', 'removing')) AS "running!",
                  count(*) FILTER (WHERE j.state = 'succeeded' OR t.state = 'succeeded')
                      AS "succeeded!",
                  count(*) FILTER (WHERE 'failed' IN (j.state::text, t.state::text)
                                   OR b.state <> 'cancelled'
                                      AND 'cancelled' IN (j.state::text, t.state::text))
                      AS "failed!",
                  coalesce(sum(jsonb_array_length(i.plan->'moves')), 0)::bigint AS "moves!",
                  coalesce(sum((SELECT count(*) FROM jsonb_array_elements(i.plan->'left_behind') e
                                WHERE e->>'fate' = 'left')), 0)::bigint AS "left!",
                  coalesce(sum((SELECT count(*) FROM jsonb_array_elements(i.plan->'left_behind') e
                                WHERE e->>'fate' = 'brought')), 0)::bigint AS "brought!",
                  coalesce(sum((SELECT count(*) FROM jsonb_array_elements(i.plan->'left_behind') e
                                WHERE e->>'fate' = 'trashed')), 0)::bigint AS "trashed!",
                  count(*) FILTER (WHERE (i.plan->>'left_behind_truncated')::boolean)
                      AS "left_behind_truncated!",
                  coalesce(sum((i.plan->>'bytes')::bigint), 0)::bigint AS "bytes!",
                  coalesce(array_agg(DISTINCT i.survey_job_id ORDER BY i.survey_job_id)
                               FILTER (WHERE i.survey_job_id IS NOT NULL), '{}')
                      AS "survey_job_ids!",
                  count(*) OVER () AS "total!"
           FROM bulk_jobs b
           LEFT JOIN bulk_job_items i ON i.bulk_job_id = b.id
           LEFT JOIN jobs j ON j.id = i.job_id
           LEFT JOIN transfers t ON t.id = i.transfer_id
           WHERE ($1::bigint IS NULL OR b.id = $1) AND ($2::bigint IS NULL OR b.media_library_id = $2)
             AND ($7::bigint IS NULL
                  OR EXISTS (SELECT 1 FROM media_libraries l
                             WHERE l.id IN (b.media_library_id, b.target_media_library_id)
                               AND l.agent_id = $7))
             AND (cardinality($8::text[]) = 0
                  OR CASE WHEN b.created_by IS NOT NULL THEN 'user'
                          WHEN b.scheduled_for IS NOT NULL THEN 'schedule'
                          ELSE 'server' END = ANY($8))
             AND (NOT $10::boolean
                  OR b.media_library_id = ANY($11::bigint[])
                  OR b.target_media_library_id = ANY($11)
                  OR b.id IN (SELECT about.bulk_job_id FROM bulk_job_items about
                              WHERE about.holding_id = ANY($12::bigint[])
                                 OR about.removed_holding_id = ANY($13::bigint[])
                                 OR strpos(search_fold(about.folder), (SELECT search_fold($14))) > 0))
           GROUP BY b.id
           HAVING ($4::boolean IS NULL
                   OR $4 = (b.state IN ('surveying', 'planned', 'executing')
                            OR (b.state = 'executed'
                                AND count(*) FILTER (WHERE j.state IN ('planned', 'queued', 'running')
                                                     OR t.state IN ('copying', 'removing')) > 0)))
              AND ($6::boolean IS NULL
                   OR $6 = (b.state = 'executed'
                            AND count(*) FILTER (WHERE j.state IN ('planned', 'queued', 'running')
                                                 OR t.state IN ('copying', 'removing')) = 0
                            AND count(*) FILTER (WHERE i.state = 'refused'
                                                 OR j.state IN ('failed', 'cancelled')
                                                 OR t.state IN ('failed', 'cancelled')) > 0))
           ORDER BY CASE WHEN $9 THEN b.id ELSE -b.id END
           LIMIT $3 OFFSET $5"#,
        id,
        filter.library_id,
        filter.limit,
        filter.active,
        filter.offset,
        filter.failed,
        filter.agent_id,
        &StartedBy::names(&filter.started_by),
        oldest_first(filter.order),
        searching,
        &about.libraries,
        &about.holdings,
        &about.removed_holdings,
        about.q,
    )
    .fetch_all(db)
    .await?;
    let total = rows.first().map_or(0, |row| row.total);
    let jobs = rows
        .into_iter()
        .map(|row| {
            let counts = BulkCounts {
                holdings: row.holdings,
                surveying: row.surveying,
                planned: row.planned,
                skipped: row.skipped,
                refused: row.refused,
                cancelled: row.cancelled,
                queued: row.queued,
                running: row.running,
                succeeded: row.succeeded,
                failed: row.failed,
                moves: row.moves,
                left: row.left,
                brought: row.brought,
                trashed: row.trashed,
                left_behind_truncated: row.left_behind_truncated,
                bytes: row.bytes,
            };
            let state = match row.state {
                Stored::Surveying => BulkJobState::Surveying,
                Stored::Planned => BulkJobState::Planned,
                Stored::Executing => BulkJobState::Executing,
                Stored::Executed if counts.queued + counts.running > 0 => BulkJobState::Running,
                Stored::Executed => BulkJobState::Finished,
                Stored::Cancelled => BulkJobState::Cancelled,
            };
            BulkJob {
                id: row.id,
                media_library_id: row.media_library_id,
                action: row.action,
                target_media_library_id: row.target_media_library_id,
                left_behind: row.left_behind,
                state,
                stopped_by: row.stopped_by,
                counts,
                survey_job_ids: row.survey_job_ids,
                created_by: row.created_by,
                created_at: row.created_at,
                planned_at: row.planned_at,
                executed_at: row.executed_at,
                cancelled_at: row.cancelled_at,
            }
        })
        .collect();
    Ok((jobs, total))
}

/// A page of the bulk job `id`'s items, in the bulk job's order unless
/// `filter` says otherwise: `NotFound` for no such bulk job.
pub async fn items(db: &PgPool, id: i64, filter: &ItemFilter) -> Result<BulkItemPage, ApiError> {
    if get(db, id).await?.is_none() {
        return Err(ApiError::NotFound);
    }
    let states: Vec<ItemState> = filter.states.clone();
    let q = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let rows = sqlx::query!(
        r#"SELECT i.position, i.holding_id, i.removed_holding_id, i.undo_change_set_id, i.folder,
                  i.state AS "state: ItemState", i.reason,
                  i.job_id, j.state AS "job_state?: JobState", i.plan AS "plan: Json<ItemPlan>",
                  i.transfer_id, t.state AS "transfer_state?: TransferState",
                  CASE WHEN i.state = 'cancelled' THEN b.stopped_by
                       WHEN j.state IN ('running', 'cancelled') THEN j.stopped_by
                       WHEN t.state = 'cancelled' THEN t.stopped_by
                  END AS "stopped_by: StoppedBy",
                  count(*) OVER () AS "total!"
           FROM bulk_job_items i LEFT JOIN jobs j ON j.id = i.job_id
           LEFT JOIN transfers t ON t.id = i.transfer_id
           JOIN bulk_jobs b ON b.id = i.bulk_job_id
           CROSS JOIN LATERAL (
               SELECT CASE $8::text
                   WHEN 'files' THEN
                       CASE WHEN b.action IN ('rename', 'copy', 'move', 'restore')
                            THEN jsonb_array_length(i.plan->'moves') ELSE i.files END
                   WHEN 'other_files' THEN
                       CASE WHEN b.action IN ('rename', 'copy', 'move')
                            THEN jsonb_array_length(i.plan->'left_behind')
                            ELSE jsonb_array_length(i.plan->'skipped') END
                   WHEN 'state' THEN
                       CASE WHEN i.state = 'surveying' THEN 0
                            WHEN i.state = 'planned' THEN 1
                            WHEN i.state = 'skipped' THEN 5
                            WHEN i.state = 'cancelled' THEN 6
                            WHEN i.state = 'refused' THEN 7
                            WHEN 'failed' IN (j.state::text, t.state::text) THEN 8
                            WHEN 'cancelled' IN (j.state::text, t.state::text) THEN 6
                            WHEN 'succeeded' IN (j.state::text, t.state::text) THEN 4
                            WHEN j.state IN ('planned', 'queued') THEN 2
                            WHEN j.state = 'running' OR t.state IN ('copying', 'removing') THEN 3
                       END
                   WHEN 'position' THEN i.position
               END AS number,
               CASE WHEN $8 = 'folder' THEN lower(coalesce(i.plan->>'new_folder', i.folder)) END
                   AS folder
           ) key
           WHERE i.bulk_job_id = $1
             AND ($7::text IS NULL
                  OR strpos(search_fold(concat_ws(E'\n', i.folder, i.plan->>'old_folder',
                                                  i.plan->>'new_folder')),
                            (SELECT search_fold($7))) > 0)
             AND (cardinality($2::bulk_item_state[]) = 0 OR i.state = ANY($2))
             AND (NOT $3 OR jsonb_array_length(coalesce(i.plan->'left_behind', '[]')) > 0
                  OR EXISTS (SELECT 1 FROM job_results r
                             WHERE r.job_id = i.job_id AND r.outcome ? 'remaining'))
             AND (NOT $6 OR 'failed' IN (j.state::text, t.state::text)
                  OR b.state <> 'cancelled' AND 'cancelled' IN (j.state::text, t.state::text))
           ORDER BY key.number IS NULL,
                    CASE WHEN $9 THEN -key.number ELSE key.number END,
                    CASE WHEN NOT $9 THEN key.folder END,
                    CASE WHEN $9 THEN key.folder END DESC NULLS LAST,
                    i.position
           LIMIT $4 OFFSET $5"#,
        id,
        &states as &[ItemState],
        filter.left_behind,
        filter.limit,
        filter.offset,
        filter.failed,
        q,
        filter.sort.name(),
        filter.order == Order::Desc,
    )
    .fetch_all(db)
    .await?;
    let total = rows.first().map_or(0, |row| row.total);
    let job_ids: Vec<i64> = rows.iter().filter_map(|row| row.job_id).collect();
    let mut kept = kept_folders(db, &job_ids).await?;
    let all_moves = filter.all_moves;
    let items = rows
        .into_iter()
        .map(|row| BulkItem {
            position: row.position,
            holding_id: row.holding_id,
            removed_holding_id: row.removed_holding_id,
            folder: row.folder,
            state: row.state,
            reason: row.reason,
            undo_change_set_id: row.undo_change_set_id,
            job_id: row.job_id,
            job_state: row.job_state,
            transfer_id: row.transfer_id,
            transfer_state: row.transfer_state,
            stopped_by: row.stopped_by,
            plan: row.plan.map(|Json(plan)| preview(plan, all_moves)),
            kept: row
                .job_id
                .and_then(|job_id| kept.remove(&job_id))
                .unwrap_or_default(),
        })
        .collect();
    Ok(BulkItemPage { items, total })
}

/// The bulk job `id`'s item at `position`, with all its moves.
pub async fn item(db: &PgPool, id: i64, position: i32) -> Result<BulkItem, ApiError> {
    let filter = ItemFilter {
        limit: 1,
        offset: position.into(),
        all_moves: true,
        ..ItemFilter::default()
    };
    items(db, id, &filter)
        .await?
        .items
        .pop()
        .filter(|item| item.position == position)
        .ok_or(ApiError::NotFound)
}

fn preview(plan: ItemPlan, all_moves: bool) -> ItemPreview {
    let move_count = plan.moves.len();
    let mut moves = plan.moves;
    let file_count = plan.files.len();
    let mut files = plan.files;
    if !all_moves {
        moves.truncate(MOVES_SHOWN);
        files.truncate(MOVES_SHOWN);
    }
    ItemPreview {
        old_folder: plan.old_folder,
        new_folder: plan.new_folder,
        moves,
        move_count,
        files,
        file_count,
        skipped: plan.skipped,
        left_behind: plan.left_behind,
        left_behind_truncated: plan.left_behind_truncated,
        bytes: plan.bytes,
        replaced: plan.replaced,
    }
}

/// The folders each of `job_ids` kept, from its `rmdir`s' results.
async fn kept_folders(
    db: &PgPool,
    job_ids: &[i64],
) -> Result<BTreeMap<i64, Vec<KeptFolder>>, ApiError> {
    if job_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query!(
        r#"SELECT r.job_id, j.root_path, j.operations -> r.operation ->> 'path' AS "path",
                  r.outcome AS "outcome: Json<OperationOutcome>"
           FROM job_results r JOIN jobs j ON j.id = r.job_id
           WHERE r.job_id = ANY($1) AND r.outcome ? 'remaining'
           ORDER BY r.job_id, r.operation"#,
        job_ids
    )
    .fetch_all(db)
    .await?;
    let mut kept: BTreeMap<i64, Vec<KeptFolder>> = BTreeMap::new();
    for row in rows {
        let OperationOutcome::Done {
            remaining, note, ..
        } = row.outcome.0
        else {
            continue;
        };
        let path = row.path.unwrap_or_default();
        let prefix = format!(
            "{}/",
            row.root_path.unwrap_or_default().trim_end_matches('/')
        );
        kept.entry(row.job_id).or_default().push(KeptFolder {
            path: path.strip_prefix(&prefix).unwrap_or(&path).to_owned(),
            remaining,
            note,
        });
    }
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::survey_folder;

    #[test]
    fn a_holding_is_surveyed_where_its_files_are() {
        let paths = |paths: &[&str]| {
            paths
                .iter()
                .map(|path| (*path).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            survey_folder(
                "A/Album",
                &paths(&["A/Album/01.flac", "A/Album/CD2/01.flac"])
            ),
            "A/Album"
        );
        // A rename cut off before it moved anything: the files are still
        // in the old folder.
        assert_eq!(
            survey_folder(
                "A/1999 - Album",
                &paths(&["A/Album/01.flac", "A/Album/02.flac"])
            ),
            "A/Album"
        );
        assert_eq!(
            survey_folder("A/New", &paths(&["A/Old/CD1/01.flac", "A/Old/CD2/01.flac"])),
            "A/Old"
        );
        // Nothing in common below the root: the Holding's folder.
        assert_eq!(
            survey_folder("A/New", &paths(&["x.flac", "y/z.flac"])),
            "A/New"
        );
    }
}
