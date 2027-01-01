//! Scans: an Administrator's run over a Media library that reconciles it with
//! the disk and finds new albums as Found albums (ADR 0010, #59; GLOSSARY:
//! Scan, Found album, Excluded path, Extra files).
//!
//! - **Starting** ([`start`]) plans a `library_scan` job of one `scan`
//!   operation of the library's root, with its Excluded paths, queued at
//!   once, so it waits for the library's other jobs and none runs under it.
//!   One Scan of a library runs at a time (409).
//! - **While it runs** the Agent sends the files it finds in batches
//!   ([`record`]), each stored in `scan_files` and published as
//!   `scan_changed` with how many have come.
//! - **When its job ends** ([`job_ended`], in the transaction that ends
//!   it), a Scan whose `scan` was done and whose every file reached the
//!   server (the count it says it sent) is **reconciled** ([`reconcile`]):
//!   files checked where they are and recognised where they moved,
//!   Holdings whose files are all gone forgotten, and the files no Holding
//!   has grouped into Found albums ([`grouping`]). Anything else (the job
//!   failed, was cancelled or cut off, or files went missing on the way)
//!   fails the Scan and changes nothing: a walk that may be incomplete
//!   would make files that are there look gone. Every change is listed in
//!   `scan_changes`.
//! - **Matching** ([`matching`]) then suggests a Release for each Found
//!   album, in the background: Releases already here first, then
//!   MusicBrainz, then Discogs.
//! - **Confirming** ([`confirm`]) makes a Holding of a Found album's files
//!   as they are, with a Copy or none; or it is ignored.
//!
//! Everything here is Administrator-only.

pub mod albums;
pub mod confirm;
pub mod grouping;
pub mod imported;
pub mod logs;
pub mod matching;
pub mod reconcile;
pub mod tags;

use chrono::{DateTime, Utc};
use discurator_protocol::{
    AudioProperties, Excluded, Operation, OperationOutcome, ScanBatch, VorbisComment, scans,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use crate::{
    AppState,
    auth::User,
    error::ApiError,
    events::LiveEvent,
    following::{self, dry_run},
    holdings::{self, FileVerification, LibraryFileKind},
    jobs::{self, JobKind, JobState, NewJob},
    media_libraries,
    stopped::StoppedBy,
};

pub use self::reconcile::ChangeKind;

/// A file a Scan found, as the server keeps it until it is reconciled.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundFile {
    pub path: String,
    pub size: i64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<String>,
    pub tags: Vec<VorbisComment>,
    pub audio: Option<AudioProperties>,
    /// A rip log's, cue sheet's or AccurateRip report's text.
    pub text: Option<String>,
}

/// How a Scan is going, or went.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "scan_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    /// Its job is queued or running: the Agent is walking the tree.
    Running,
    /// It walked the whole tree, and the library was reconciled with it.
    Succeeded,
    /// It stopped before the end, or the server didn't hear every file it
    /// found: nothing was changed. `error` says why.
    Failed,
    /// Its job was stopped: `stopped_by` says who did. Nothing was changed.
    Cancelled,
}

/// What reconciling a Scan changed and found, counted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = ScanResults)]
pub struct ScanSummary {
    /// The files it found, and their size in bytes.
    pub files: i64,
    pub bytes: i64,
    /// Holdings' files found as the server knows them.
    pub intact: i64,
    /// Holdings' files whose content changed.
    pub changed: i64,
    /// Holdings' files found elsewhere by their hash.
    pub moved: i64,
    /// Holdings' files not found, of Holdings it kept.
    pub missing: i64,
    /// Holdings forgotten because their files were all gone.
    pub forgotten: i64,
    /// Found albums new or found with other files, waiting for review.
    pub found_albums: i64,
    /// Found albums found as they were before.
    pub unchanged_albums: i64,
    /// Ignored Found albums found again.
    pub ignored_albums: i64,
    /// Found albums whose files are gone, removed.
    pub gone_albums: i64,
    /// Files no Holding has in a Holding's folder, left as they are.
    pub left_alone: i64,
    /// Files in no album: not audio, and outside every album's folder.
    pub unclaimed: i64,
}

/// A Scan of a Media library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Scan {
    pub id: i64,
    pub media_library_id: i64,
    /// Its `library_scan` job; `null` once that is deleted.
    pub job_id: Option<i64>,
    /// The Administrator who started it.
    pub started_by: Option<i64>,
    /// Where the review proposes new Digital Copies; `null` for none.
    pub collection_id: Option<i64>,
    /// Whether matching asks MusicBrainz and Discogs, or only looks among
    /// the Releases already here.
    pub look_up: bool,
    /// The library's Excluded paths as it started: what it skipped.
    pub excluded_paths: Vec<String>,
    pub state: ScanState,
    /// Who stopped it: `null` for one nobody did, and for one stopped before
    /// 1.9.
    pub stopped_by: Option<StoppedBy>,
    /// Why it failed, for people.
    pub error: Option<String>,
    /// How many files its Agent has sent so far, and their size.
    pub files: i64,
    pub bytes: i64,
    /// What reconciling changed; `null` until it succeeds.
    pub summary: Option<ScanSummary>,
    /// Found albums of its library still waiting to be matched.
    pub unmatched: i64,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// One thing a Scan changed, or found changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ScanChange {
    pub id: i64,
    pub kind: ChangeKind,
    /// The Holding it is about, if any (it may be gone: forgotten).
    pub holding_id: Option<i64>,
    pub release_id: Option<i64>,
    /// The Found album it is about, if any.
    pub found_album_id: Option<i64>,
    /// The file or folder, relative to the root; for a move, where to.
    pub path: Option<String>,
    /// For a move, where from.
    pub from_path: Option<String>,
    /// For people: `Holding 12 (A/B) forgotten: none of its 10 files is
    /// there any more`.
    pub message: String,
}

/// A Scan to start.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartScan {
    /// Where the review proposes new Digital Copies of albums no physical
    /// Copy has. Left out or `null`, none: they are proposed as Holdings
    /// with no Copy.
    #[serde(default)]
    pub collection_id: Option<i64>,
    /// Whether matching asks MusicBrainz and Discogs too, within their rate
    /// limits (a large tree takes hours). Default `true`.
    #[serde(default = "yes")]
    pub look_up: bool,
}

fn yes() -> bool {
    true
}

impl Default for StartScan {
    /// What no body asks for: no Collection, and looking up.
    fn default() -> Self {
        Self {
            collection_id: None,
            look_up: true,
        }
    }
}

struct ScanRow {
    id: i64,
    media_library_id: i64,
    job_id: Option<i64>,
    started_by: Option<i64>,
    collection_id: Option<i64>,
    look_up: bool,
    excluded_paths: Vec<String>,
    state: ScanState,
    stopped_by: Option<StoppedBy>,
    error: Option<String>,
    files: i64,
    bytes: i64,
    summary: Option<Json<ScanSummary>>,
    unmatched: i64,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
}

impl From<ScanRow> for Scan {
    fn from(row: ScanRow) -> Self {
        Self {
            id: row.id,
            media_library_id: row.media_library_id,
            job_id: row.job_id,
            started_by: row.started_by,
            collection_id: row.collection_id,
            look_up: row.look_up,
            excluded_paths: row.excluded_paths,
            state: row.state,
            stopped_by: row.stopped_by,
            error: row.error,
            files: row.files,
            bytes: row.bytes,
            summary: row.summary.map(|summary| summary.0),
            unmatched: row.unmatched,
            created_at: row.created_at,
            finished_at: row.finished_at,
        }
    }
}

/// The Scan `id`. `NotFound` without one.
pub async fn get(db: &PgPool, id: i64) -> Result<Scan, ApiError> {
    let row = sqlx::query_as!(
        ScanRow,
        r#"SELECT s.id, s.media_library_id, s.job_id, s.started_by, s.collection_id, s.look_up,
                  s.excluded_paths, s.state AS "state: ScanState",
                  s.stopped_by AS "stopped_by: StoppedBy", s.error, s.files, s.bytes,
                  s.summary AS "summary: Json<ScanSummary>",
                  (SELECT count(*) FROM found_albums f
                   WHERE f.media_library_id = s.media_library_id AND f.state = 'pending'
                     AND f.matched_at IS NULL) AS "unmatched!",
                  s.created_at, s.finished_at
           FROM scans s WHERE s.id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(row.into())
}

/// The library `library_id`'s Scans, newest first, at most `limit`.
/// `NotFound` without the library.
pub async fn list(db: &PgPool, library_id: i64, limit: i64) -> Result<Vec<Scan>, ApiError> {
    media_libraries::get(db, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rows = sqlx::query_as!(
        ScanRow,
        r#"SELECT s.id, s.media_library_id, s.job_id, s.started_by, s.collection_id, s.look_up,
                  s.excluded_paths, s.state AS "state: ScanState",
                  s.stopped_by AS "stopped_by: StoppedBy", s.error, s.files, s.bytes,
                  s.summary AS "summary: Json<ScanSummary>",
                  (SELECT count(*) FROM found_albums f
                   WHERE f.media_library_id = s.media_library_id AND f.state = 'pending'
                     AND f.matched_at IS NULL) AS "unmatched!",
                  s.created_at, s.finished_at
           FROM scans s WHERE s.media_library_id = $1
           ORDER BY s.id DESC LIMIT $2"#,
        library_id,
        limit
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Scan::from).collect())
}

/// The Scan `scan_id`'s changes after the change `after`, at most `limit`,
/// in order; only those of `kind`, if given. `NotFound` without the Scan.
pub async fn changes(
    db: &PgPool,
    scan_id: i64,
    kind: Option<ChangeKind>,
    after: i64,
    limit: i64,
) -> Result<Vec<ScanChange>, ApiError> {
    sqlx::query_scalar!("SELECT id FROM scans WHERE id = $1", scan_id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    Ok(sqlx::query_as!(
        ScanChange,
        r#"SELECT id, kind AS "kind: ChangeKind", holding_id, release_id, found_album_id, path,
                  from_path, message
           FROM scan_changes
           WHERE scan_id = $1 AND id > $2 AND ($3::scan_change_kind IS NULL OR kind = $3)
           ORDER BY id LIMIT $4"#,
        scan_id,
        after,
        kind as Option<ChangeKind>,
        limit
    )
    .fetch_all(db)
    .await?)
}

/// Start a Scan of the library `library_id`, for `user` (an Administrator); see
/// the module docs. `NotFound` without the library; `BadRequest` for a
/// Collection that doesn't exist; `Conflict` while another Scan of it
/// runs; `Unprocessable` for a library whose root its Agent doesn't allow.
pub async fn start(
    state: &AppState,
    user: &User,
    library_id: i64,
    input: &StartScan,
) -> Result<Scan, ApiError> {
    start_as(state, Some(user.id), library_id, input, None).await
}

/// [`start`], by `started_by` (`None` for nobody), and for a schedule's
/// time `scheduled_for` (`media_libraries::schedule`, #504): its job is
/// marked `scheduled`.
pub async fn start_as(
    state: &AppState,
    started_by: Option<i64>,
    library_id: i64,
    input: &StartScan,
    scheduled_for: Option<DateTime<Utc>>,
) -> Result<Scan, ApiError> {
    let mut tx = state.db.begin().await?;
    let library = media_libraries::get_locked(&mut tx, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    following::refuse_change(&library)?;
    if let Some(collection_id) = input.collection_id
        && sqlx::query_scalar!("SELECT id FROM collections WHERE id = $1", collection_id)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
    {
        return Err(ApiError::BadRequest(format!(
            "there is no Collection with the id {collection_id}"
        )));
    }
    if let Some(running) = sqlx::query_scalar!(
        "SELECT id FROM scans WHERE media_library_id = $1 AND state = 'running'",
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "Scan {running} of this Media library hasn't ended yet"
        )));
    }
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::LibraryScan,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations: vec![Operation::Scan {
                path: library.root_path.clone(),
                excluded: library.excluded_paths.clone(),
                list_only: false,
                after: None,
            }],
            created_by: started_by,
        },
        true,
    )
    .await?;
    if scheduled_for.is_some() {
        sqlx::query!(
            "UPDATE jobs SET scheduled = true WHERE id = $1",
            change.job_id
        )
        .execute(&mut *tx)
        .await?;
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO scans (media_library_id, job_id, started_by, collection_id, look_up,
                            excluded_paths, scheduled_for)
         VALUES ($1, $2, $3, $4, $5, $6, $7) RETURNING id",
        library_id,
        change.job_id,
        started_by,
        input.collection_id,
        input.look_up,
        &library.excluded_paths,
        scheduled_for,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("scans_running") => {
            ApiError::Conflict("another Scan of this Media library has just started".to_owned())
        }
        _ => error.into(),
    })?;
    tx.commit().await?;
    tracing::info!(
        scan = id,
        library = library_id,
        job = change.job_id,
        "started a Scan"
    );
    state.events.publish(change.event());
    state.events.publish(LiveEvent::ScanChanged {
        scan_id: id,
        media_library_id: library_id,
        files: 0,
    });
    holdings::nudge(state, library.agent_id);
    get(&state.db, id).await
}

/// One file of a batch as `scan_files` takes it.
#[derive(Serialize)]
struct FileRow<'a> {
    path: &'a str,
    size: i64,
    sha256: String,
    audio_sha256: Option<String>,
    audio_format: Option<&'static str>,
    modified_at: Option<DateTime<Utc>>,
    tags: &'a [VorbisComment],
    audio: Option<&'a AudioProperties>,
    text: Option<&'a str>,
    writable: Option<bool>,
}

/// Store a batch of files the Agent `agent_id` found, if it is for the
/// running Scan of a job that Agent is running, or for a dry run
/// ([`dry_run`]). A batch that doesn't add
/// up (too many files, a path that isn't one, too many or too long tags)
/// is left out, logged: the Scan then fails, as files went missing.
pub async fn record(state: &AppState, agent_id: i64, batch: &ScanBatch) {
    match record_in(&state.db, agent_id, batch).await {
        Ok(Some(Recorded::DryRun(library_id))) => dry_run::progressed(state, library_id),
        Ok(Some(Recorded::Scan(scan_id, media_library_id, files))) => {
            state.events.publish(LiveEvent::ScanChanged {
                scan_id,
                media_library_id,
                files,
            });
        }
        Ok(None) => tracing::debug!(
            agent = agent_id,
            job = %batch.job_id,
            "ignored a Scan's files: no such Scan is running on this Agent"
        ),
        Err(error) => tracing::warn!(
            agent = agent_id,
            job = %batch.job_id,
            error = &error as &dyn std::error::Error,
            "left out a batch of a Scan's files"
        ),
    }
}

/// Whose files a batch had.
enum Recorded {
    /// The Scan's, of this library, which has found this many by now.
    Scan(i64, i64, i64),
    /// Those of the dry run of this library.
    DryRun(i64),
}

async fn record_in(
    db: &PgPool,
    agent_id: i64,
    batch: &ScanBatch,
) -> Result<Option<Recorded>, ApiError> {
    if batch.files.len() > scans::BATCH_FILES {
        return Err(ApiError::BadRequest(format!(
            "{} files in one batch, more than {}",
            batch.files.len(),
            scans::BATCH_FILES
        )));
    }
    let mut rows = Vec::with_capacity(batch.files.len());
    let mut bytes = 0i64;
    for file in &batch.files {
        check_file(file)?;
        let size = i64::try_from(file.hashes.size)
            .map_err(|_| ApiError::BadRequest(format!("{}: too big", file.path)))?;
        bytes += size;
        rows.push(FileRow {
            path: &file.path,
            size,
            sha256: file.hashes.sha256.to_string(),
            audio_sha256: file
                .hashes
                .audio_sha256
                .filter(|_| file.hashes.format.is_some())
                .map(|sha| sha.to_string()),
            audio_format: file.hashes.format.map(holdings::format_name),
            modified_at: file.modified_ms.and_then(DateTime::from_timestamp_millis),
            tags: &file.tags,
            audio: file.audio.as_ref(),
            text: file.text.as_deref(),
            writable: file.writable,
        });
    }
    let mut tx = db.begin().await?;
    let Some(scan) = sqlx::query!(
        "SELECT s.id, s.media_library_id FROM scans s JOIN jobs j ON j.id = s.job_id
         WHERE s.job_id = $1 AND j.agent_id = $2 AND j.state = 'running' AND s.state = 'running'
         FOR NO KEY UPDATE OF s",
        batch.job_id.0,
        agent_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        // Or a folder's that is to follow another library.
        let rows: Vec<dry_run::FileRow<'_>> = rows
            .into_iter()
            .map(|row| dry_run::FileRow {
                path: row.path,
                size: row.size,
                sha256: row.sha256,
                audio_sha256: row.audio_sha256,
                audio_format: row.audio_format,
                writable: row.writable,
            })
            .collect();
        let library = dry_run::record(&mut tx, agent_id, batch.job_id.0, &rows).await?;
        if library.is_some() {
            holdings::audio_sizes(&mut tx, batch.files.iter().map(|file| &file.hashes)).await?;
            tx.commit().await?;
        }
        return Ok(library.map(Recorded::DryRun));
    };
    if batch.operation != 0 {
        return Ok(None);
    }
    sqlx::query!(
        r#"INSERT INTO scan_files (scan_id, path, size, sha256, audio_sha256, audio_format,
                                   modified_at, tags, audio, text, writable)
           SELECT $1, f.path, f.size, f.sha256, f.audio_sha256, f.audio_format, f.modified_at,
                  coalesce(f.tags, '[]'), f.audio, f.text, f.writable
           FROM jsonb_to_recordset($2) AS f(path text, size bigint, sha256 text,
                                            audio_sha256 text, audio_format text,
                                            modified_at timestamptz, tags jsonb, audio jsonb,
                                            text text, writable boolean)
           ON CONFLICT DO NOTHING"#,
        scan.id,
        Json(&rows) as _,
    )
    .execute(&mut *tx)
    .await?;
    holdings::audio_sizes(&mut tx, batch.files.iter().map(|file| &file.hashes)).await?;
    let files = sqlx::query_scalar!(
        "UPDATE scans SET files = files + $2, bytes = bytes + $3, updated_at = now()
         WHERE id = $1 RETURNING files",
        scan.id,
        rows.len() as i64,
        bytes,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(Recorded::Scan(scan.id, scan.media_library_id, files)))
}

/// Whether `file` is one a Scan can have found: a plain relative path
/// whose levels a Scan doesn't skip, with tags within the limits.
fn check_file(file: &discurator_protocol::ScannedFile) -> Result<(), ApiError> {
    let bad = |why: &str| Err(ApiError::BadRequest(format!("{:?}: {why}", file.path)));
    if file.path.is_empty() || file.path.contains('\0') {
        return bad("not a path");
    }
    for level in file.path.split('/') {
        if level.is_empty() || level == "." || level == ".." {
            return bad("not a plain relative path");
        }
        if scans::skipped(level) {
            return bad("a name Scans skip");
        }
    }
    if file
        .text
        .as_ref()
        .is_some_and(|text| text.len() > 2 * scans::TEXT_MAX_BYTES || text.contains('\0'))
    {
        return bad("a text that can't be a log's");
    }
    if file.tags.len() > scans::TAGS_MAX {
        return bad("too many tags");
    }
    if file.tags.iter().any(|tag| {
        !VorbisComment::valid_name(&tag.name)
            || tag.value.len() > scans::TAG_VALUE_MAX_BYTES
            || tag.value.contains('\0')
    }) {
        return bad("a tag that can't be one");
    }
    Ok(())
}

/// The Scan job `job_id` has ended (in `tx`, which holds it locked, and
/// the library's lock): settle its Scan, reconciling the library with what
/// it found if it found everything. Nothing for a job with no running Scan
/// (one settled already).
pub(crate) async fn job_ended(tx: &mut PgConnection, job_id: i64) -> Result<(), ApiError> {
    let Some(scan) = sqlx::query!(
        r#"SELECT id, media_library_id, files, bytes, excluded_paths
           FROM scans WHERE job_id = $1 AND state = 'running' FOR UPDATE"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let job = sqlx::query!(
        r#"SELECT state AS "state: JobState", error, cut_off,
                  stopped_by AS "stopped_by: StoppedBy" FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let outcome = sqlx::query_scalar!(
        r#"SELECT outcome AS "outcome: Json<OperationOutcome>" FROM job_results
           WHERE job_id = $1 AND operation = 0"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .map(|outcome| outcome.0);
    let (state, error, summary) = match (job.state, outcome) {
        (
            JobState::Succeeded,
            Some(OperationOutcome::Done {
                scanned: Some(sent),
                ..
            }),
        ) if sent.files as i64 == scan.files && sent.bytes as i64 == scan.bytes => {
            let excluded = Excluded::parse(&scan.excluded_paths).map_err(|why| {
                ApiError::Internal(anyhow::anyhow!("stored Excluded paths: {why}"))
            })?;
            let summary =
                reconcile_in(tx, scan.id, scan.media_library_id, job_id, &excluded).await?;
            (ScanState::Succeeded, None, Some(summary))
        }
        (
            JobState::Succeeded,
            Some(OperationOutcome::Done {
                scanned: Some(sent),
                ..
            }),
        ) => (
            ScanState::Failed,
            Some(format!(
                "its Agent found {} files, but {} reached the server: nothing was changed, so \
                 scan again",
                sent.files, scan.files
            )),
            None,
        ),
        (JobState::Succeeded, _) => (
            ScanState::Failed,
            Some("its Agent didn't say what it found: is it older than the server?".to_owned()),
            None,
        ),
        (JobState::Cancelled, _) => (ScanState::Cancelled, None, None),
        _ if job.cut_off => (
            ScanState::Failed,
            Some(
                "its Agent's connection ended while it was scanning: nothing was changed, so \
                 scan again"
                    .to_owned(),
            ),
            None,
        ),
        _ => (
            ScanState::Failed,
            Some(job.error.unwrap_or_else(|| "its Job failed".to_owned())),
            None,
        ),
    };
    sqlx::query!(
        "UPDATE scans SET state = $2, error = $3, summary = $4, stopped_by = $5,
                          finished_at = now(), updated_at = now()
         WHERE id = $1",
        scan.id,
        state as ScanState,
        error,
        summary.map(Json) as _,
        job.stopped_by.filter(|_| state == ScanState::Cancelled) as Option<StoppedBy>,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM scan_files WHERE scan_id = $1", scan.id)
        .execute(&mut *tx)
        .await?;
    tracing::info!(scan = scan.id, job = job_id, ?state, "a Scan ended");
    Ok(())
}

/// Reconcile the library with what the Scan `scan_id` found, and group
/// the rest into Found albums: see the module docs.
async fn reconcile_in(
    tx: &mut PgConnection,
    scan_id: i64,
    library_id: i64,
    job_id: i64,
    excluded: &Excluded,
) -> Result<ScanSummary, ApiError> {
    let known: Vec<reconcile::KnownFile> = sqlx::query!(
        r#"SELECT id, holding_id AS "holding_id!", path, kind AS "kind: LibraryFileKind", sha256,
                  audio_sha256, audio_format
           FROM library_files WHERE media_library_id = $1 AND holding_id IS NOT NULL
           ORDER BY path"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| reconcile::KnownFile {
        id: row.id,
        holding_id: row.holding_id,
        path: row.path,
        kind: row.kind,
        sha256: row.sha256,
        audio_sha256: row.audio_sha256,
        audio_format: row.audio_format,
    })
    .collect();
    let known_holdings: Vec<reconcile::KnownHolding> = sqlx::query!(
        r#"SELECT h.id, h.release_id, h.folder,
                  EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                          WHERE hj.holding_id = h.id
                            AND j.state IN ('planned', 'queued', 'running')) AS "pending!"
           FROM holdings h WHERE h.media_library_id = $1 ORDER BY h.id"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| reconcile::KnownHolding {
        id: row.id,
        release_id: row.release_id,
        folder: row.folder,
        pending: row.pending,
    })
    .collect();
    let found: Vec<FoundFile> = sqlx::query!(
        r#"SELECT path, size, sha256, audio_sha256, audio_format,
                  tags AS "tags: Json<Vec<VorbisComment>>",
                  audio AS "audio: Json<AudioProperties>", text
           FROM scan_files WHERE scan_id = $1 ORDER BY path"#,
        scan_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| FoundFile {
        path: row.path,
        size: row.size,
        sha256: row.sha256,
        audio_sha256: row.audio_sha256,
        audio_format: row.audio_format,
        tags: row.tags.0,
        audio: row.audio.map(|audio| audio.0),
        text: row.text,
    })
    .collect();
    let plan = reconcile::plan(&known, &known_holdings, &found, excluded);
    let mut summary = ScanSummary {
        files: found.len() as i64,
        bytes: found.iter().map(|file| file.size).sum(),
        moved: plan.moved.len() as i64,
        missing: plan.missing.len() as i64,
        forgotten: plan.forgotten.len() as i64,
        left_alone: plan.left_alone as i64,
        ..ScanSummary::default()
    };
    for (_, verification) in &plan.checked {
        match verification {
            FileVerification::Intact => summary.intact += 1,
            _ => summary.changed += 1,
        }
    }
    // Moved first: each to a path no row has.
    for (id, path) in &plan.moved {
        sqlx::query!(
            "UPDATE library_files SET path = $2, updated_at = now() WHERE id = $1",
            id,
            path
        )
        .execute(&mut *tx)
        .await?;
    }
    let (ids, verifications): (Vec<i64>, Vec<FileVerification>) = plan
        .checked
        .iter()
        .copied()
        .chain(
            plan.missing
                .iter()
                .map(|id| (*id, FileVerification::Missing)),
        )
        .unzip();
    // As a verify records them: a file that isn't as Discurator left it
    // may not have the tags it wrote either, so the next retag writes it.
    sqlx::query!(
        r#"UPDATE library_files f
           SET verification = v.verification, verified_at = now(), verified_by = $3,
               found_size = NULL, found_sha256 = NULL, found_audio_sha256 = NULL,
               tags_sha256 = CASE WHEN v.verification = 'intact' THEN f.tags_sha256 END,
               updated_at = now()
           FROM unnest($1::bigint[], $2::file_verification[]) AS v(id, verification)
           WHERE f.id = v.id"#,
        &ids,
        &verifications as &[FileVerification],
        job_id,
    )
    .execute(&mut *tx)
    .await?;
    // And what is there instead of what the server knew: a restore replaces
    // only that (#1178). At the paths the moves above left.
    sqlx::query!(
        "UPDATE library_files f
         SET found_size = s.size, found_sha256 = s.sha256, found_audio_sha256 = s.audio_sha256
         FROM scan_files s
         WHERE s.scan_id = $1 AND f.media_library_id = $2 AND f.path = s.path
           AND f.id = ANY($3) AND f.verification IN ('changed', 'audio_changed')",
        scan_id,
        library_id,
        &ids,
    )
    .execute(&mut *tx)
    .await?;
    // Whether the Agent could change each file, as this Scan found it
    // (#1095), at the paths the moves above left: not known for one it
    // didn't find, nor from an Agent that doesn't say.
    sqlx::query!(
        "UPDATE library_files f SET writable = s.writable
         FROM scan_files s
         WHERE s.scan_id = $1 AND f.media_library_id = $2 AND f.path = s.path
           AND f.writable IS DISTINCT FROM s.writable",
        scan_id,
        library_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE library_files SET writable = NULL WHERE id = ANY($1) AND writable IS NOT NULL",
        &plan.missing,
    )
    .execute(&mut *tx)
    .await?;
    for (id, folder) in &plan.refoldered {
        sqlx::query!(
            "UPDATE holdings SET folder = $2, updated_at = now() WHERE id = $1",
            id,
            folder
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!("DELETE FROM holdings WHERE id = ANY($1)", &plan.forgotten)
        .execute(&mut *tx)
        .await?;
    for change in &plan.changes {
        insert_change(tx, scan_id, change, None).await?;
    }
    let by_path: std::collections::HashMap<&str, &FoundFile> = found
        .iter()
        .map(|file| (file.path.as_str(), file))
        .collect();
    let unknown: Vec<FoundFile> = plan
        .unknown
        .iter()
        .filter_map(|path| by_path.get(path.as_str()).map(|file| (*file).clone()))
        .collect();
    albums::regroup(tx, scan_id, library_id, &unknown, &mut summary).await?;
    Ok(summary)
}

/// Record `change` in the Scan's results.
async fn insert_change(
    tx: &mut PgConnection,
    scan_id: i64,
    change: &reconcile::Change,
    found_album_id: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO scan_changes (scan_id, kind, holding_id, release_id, found_album_id, path,
                                   from_path, message)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        scan_id,
        change.kind as ChangeKind,
        change.holding_id,
        change.release_id,
        found_album_id,
        change.path,
        change.from_path,
        jobs::bounded(&change.message),
    )
    .execute(tx)
    .await
    .map(drop)
}

/// After a Scan's job changed: once it has finished, tell browsers about
/// the Scan and the Holdings it changed, and match its library's new Found
/// albums in the background.
pub fn after_job(state: &AppState, change: jobs::Change) {
    if change.kind != JobKind::LibraryScan || !change.state.is_finished() {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let scan = sqlx::query!(
            "SELECT id, media_library_id, files FROM scans WHERE job_id = $1",
            change.job_id
        )
        .fetch_optional(&state.db)
        .await;
        let Ok(Some(scan)) = scan else { return };
        state.events.publish(LiveEvent::ScanChanged {
            scan_id: scan.id,
            media_library_id: scan.media_library_id,
            files: scan.files,
        });
        // A scheduled one's Found albums are for Administrators' notifications
        // (#504).
        if let Ok(Some(Some(found_albums))) = sqlx::query_scalar!(
            r#"SELECT (summary ->> 'found_albums')::bigint FROM scans
               WHERE id = $1 AND scheduled_for IS NOT NULL AND state = 'succeeded'"#,
            scan.id
        )
        .fetch_optional(&state.db)
        .await
            && found_albums > 0
        {
            state.events.publish(LiveEvent::ScheduledScanFoundAlbums {
                scan_id: scan.id,
                media_library_id: scan.media_library_id,
                found_albums,
            });
        }
        // The Holdings it changed or forgot.
        if let Ok(releases) = sqlx::query_scalar!(
            r#"SELECT DISTINCT release_id AS "release_id!" FROM scan_changes
               WHERE scan_id = $1 AND release_id IS NOT NULL"#,
            scan.id
        )
        .fetch_all(&state.db)
        .await
        {
            for release_id in releases {
                state.events.publish(LiveEvent::HoldingsChanged {
                    release_id,
                    media_library_id: scan.media_library_id,
                });
            }
        }
        if let Ok(albums) = sqlx::query_scalar!(
            r#"SELECT found_album_id AS "id!" FROM scan_changes
               WHERE scan_id = $1 AND found_album_id IS NOT NULL"#,
            scan.id
        )
        .fetch_all(&state.db)
        .await
        {
            for found_album_id in albums {
                state.events.publish(LiveEvent::FoundAlbumChanged {
                    found_album_id,
                    media_library_id: scan.media_library_id,
                });
            }
        }
        matching::spawn(&state, scan.media_library_id);
    });
}
