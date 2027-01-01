//! Following a library with a folder that has files already (#1176): a dry
//! run that says what would become of them, which an Administrator confirms
//! before anything changes. For a Mirror made in such a folder ([`made`]), and
//! for an ordinary library that is to follow another ([`start`]).
//!
//! - **It is one row per library** (`following_dry_runs`), which jobs of the
//!   kind `follow_dry_run` carry on, each settled in [`job_ended`] and the
//!   next queued by [`go_on`]:
//!   1. A listing: how many files there are, and a hash that changes when any
//!      of them does. A new Mirror whose folder has none starts right away.
//!   2. A read of every file, as a Scan's, whose batches come to [`record`].
//!      One that is cut off goes on after the last file that came.
//!   3. Once confirmed, a listing again. Only if nothing in the folder
//!      changed, and the source still comes to the same answer, does the
//!      library start ([`apply`]). Otherwise the folder is read again, or the
//!      new answer waits to be confirmed: `changed` says which.
//! - **What would become of each file** is [`adopt`]'s and
//!   [`compare`](super::compare)'s answer ([`work_out`]), kept in
//!   `following_dry_run_changes` to be looked at. Every answer has a number,
//!   and confirming names it.
//! - **Until then nothing changes.** An ordinary library goes on as it was. A
//!   Mirror made with one follows already, so nothing else changes its files,
//!   but nothing is planned for it while its dry run is there
//!   ([`super::work`]); cancelling deletes it again.
//! - **Starting** gives the library rows for the files taken over, as they
//!   are on the disk. From then on it is a Mirror like any other, which is
//!   behind by the rest. What an Administrator confirmed isn't asked about
//!   again ([`super::pause`]): the Holdings to go are answered for.
//! - **A file that isn't the source's** and is replaced goes to the trash
//!   (`following_foreign_files`, [`super::mirror::kept`]), also when only its
//!   tags or its cover differ.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use discurator_protocol::{FEATURE_MIRRORS, Operation, OperationOutcome, ScanSummary};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, types::Json};
use utoipa::{IntoParams, ToSchema};

use super::{
    FollowingKind, FollowsInput,
    adopt::{self, Adopted, Found, Own},
    compare::{FileChange, Side},
    pause::{Removal, RemovalPage},
};
use crate::{
    AppState,
    artist_credits::ArtistCredit,
    auth::User,
    error::ApiError,
    events::LiveEvent,
    history,
    holdings::{lock_library, nudge},
    jobs::{self, JobKind, JobState, NewJob},
    media_libraries, releases,
    stopped::StoppedBy,
    transfers,
};

/// How often in a row the Agent may be cut off without having read another
/// file, before the dry run fails.
const CUT_OFF_MAX: i32 = 5;

/// How a dry run stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "follow_dry_run_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FollowDryRunState {
    /// The library's Agent is reading the folder, or will when it can.
    Reading,
    /// It says what would become of the files, and waits for an Administrator
    /// to confirm it.
    Waiting,
    /// An Administrator confirmed it, and the folder is looked at once more:
    /// the library starts following if nothing changed.
    Confirming,
    /// The folder couldn't be read: `error` says why. Start it again.
    Failed,
    /// The library follows.
    Started,
}

/// Files, and how big they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FilesAndBytes {
    #[schema(example = 4120)]
    pub files: i64,
    #[schema(example = 128849018880_i64)]
    pub bytes: i64,
}

impl FilesAndBytes {
    fn add(&mut self, bytes: i64) {
        self.files += 1;
        self.bytes += bytes;
    }
}

/// What would become of the folder's files.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = FollowDryRunSummary)]
pub struct Summary {
    /// The source's files, where they should be.
    pub kept: FilesAndBytes,
    /// The source's files, but at other paths: they are moved.
    pub moved: FilesAndBytes,
    /// What the source has and the folder hasn't: copied, `bytes` in all.
    pub copied: FilesAndBytes,
    /// Files that aren't the source's, at a path it needs or with the same
    /// audio as a file of its: they go to the trash, and the source's take
    /// their places. `bytes` is what is brought for that, without the audio
    /// where that is the same and isn't sent.
    pub replaced: FilesAndBytes,
    /// Files the source hasn't got, which are left as they are.
    pub left_alone: FilesAndBytes,
    /// The library's Holdings the source hasn't got: they become Removed
    /// Holdings, with their files in the trash. 0 for a new library.
    #[schema(example = 0)]
    pub removed_holdings: i64,
    /// Those Holdings' files.
    pub removed: FilesAndBytes,
    /// What goes to the trash in all: `removed`, and the files replaced.
    pub trashed: FilesAndBytes,
    /// Files that are there and couldn't be read, so nothing is known of
    /// them: they are left alone, and one in the way of a file of the source
    /// is told of when that fails.
    #[schema(example = 0)]
    pub unread_files: i64,
}

/// What would become of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "follow_dry_run_file", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FollowDryRunFileKind {
    /// It is the source's, and stays.
    Kept,
    /// It is the source's, and moves from `from_path`.
    Moved,
    /// The source's file is copied to where nothing is.
    Copied,
    /// It goes to the trash, and the source's takes its place.
    Replaced,
    /// The source hasn't got it, and it stays as it is.
    LeftAlone,
    /// It is of a Holding the source hasn't got, and goes to the trash.
    Removed,
}

/// A file in a dry run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FollowDryRunFile {
    pub kind: FollowDryRunFileKind,
    /// Relative to the library's root: where it is, or will be.
    #[schema(example = "Utada Hikaru/1999 - First Love/01 - Automatic.flac")]
    pub path: String,
    /// Where it is now, if that is elsewhere.
    pub from_path: Option<String>,
    /// Its size: the source's file's, where that is copied.
    pub size: i64,
    /// How much of it is brought from the source: 0 for one that is there.
    pub bytes: i64,
    /// The size of the file that goes to the trash for it, if one does.
    pub replaces_size: Option<i64>,
    /// The Release it is of, if it is of one the server knows.
    pub release_id: Option<i64>,
}

/// A page of a dry run's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FollowDryRunFilePage {
    /// By path.
    pub files: Vec<FollowDryRunFile>,
    /// How many there are, on every page.
    pub total: i64,
}

/// Which files of a dry run to list.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct FileParams {
    /// Only these; repeat for several. All by default.
    #[serde(default)]
    #[param(inline)]
    pub kind: Vec<FollowDryRunFileKind>,
    /// Only those whose path, or where they are now, has this in it, in any
    /// case and with or without accents.
    #[param(example = "Artist/Album")]
    pub q: Option<String>,
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// A page of something.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct PageParams {
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// What changed since an earlier answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowDryRunChanged {
    /// Something in the folder: it was read again.
    Folder,
    /// Something in the source library, or in the Holdings of this one.
    Source,
}

/// The dry run of a library that is to follow another with a folder that has
/// files already.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FollowDryRun {
    pub media_library_id: i64,
    pub state: FollowDryRunState,
    pub kind: FollowingKind,
    /// The library it is to follow.
    pub source_media_library_id: i64,
    /// The library was made to follow, and is deleted again when this is
    /// cancelled. An ordinary library that is to follow stays as it was.
    pub new_library: bool,
    /// Why it failed; or, while it waits again after it was confirmed, what
    /// kept the library from starting.
    pub error: Option<String>,
    /// The files read so far, and their size.
    pub read: FilesAndBytes,
    /// The files there are to read, and their size; `null` until they are
    /// counted, which comes first.
    pub total: Option<FilesAndBytes>,
    /// Which answer this is: send it back to confirm it. `null` until there
    /// is one.
    #[schema(example = 12)]
    pub revision: Option<i64>,
    /// What would become of the files; `null` until it is worked out.
    pub summary: Option<Summary>,
    /// It was confirmed, but something had changed by then: this is a new
    /// answer, or will be once the folder is read again, to be confirmed
    /// in its turn.
    pub changed: Option<FollowDryRunChanged>,
    /// The job reading the folder, or looking at it.
    pub job_id: Option<i64>,
    pub created_by: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub worked_out_at: Option<DateTime<Utc>>,
    pub confirmed_by: Option<i64>,
    /// When the library started following.
    pub finished_at: Option<DateTime<Utc>>,
}

/// An Administrator's confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmFollowDryRun {
    /// The `revision` the Administrator was shown.
    #[schema(example = 12)]
    pub revision: i64,
}

/// The latest dry run of the library `library_id`. `NotFound` without one.
pub async fn get(db: &sqlx::PgPool, library_id: i64) -> Result<FollowDryRun, ApiError> {
    let row = sqlx::query!(
        r#"SELECT state AS "state: FollowDryRunState", kind AS "kind: FollowingKind",
                  source_media_library_id, new_library, error, files, bytes, total_files,
                  total_bytes, revision, summary AS "summary: Json<Summary>", changed, job_id,
                  created_by, created_at, worked_out_at, confirmed_by, finished_at
           FROM following_dry_runs WHERE media_library_id = $1"#,
        library_id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(FollowDryRun {
        media_library_id: library_id,
        state: row.state,
        kind: row.kind,
        source_media_library_id: row.source_media_library_id,
        new_library: row.new_library,
        error: row.error,
        read: FilesAndBytes {
            files: row.files,
            bytes: row.bytes,
        },
        total: row
            .total_files
            .zip(row.total_bytes)
            .map(|(files, bytes)| FilesAndBytes { files, bytes }),
        revision: row.revision,
        summary: row.summary.map(|summary| summary.0),
        changed: row.changed.map(|changed| match changed.as_str() {
            "folder" => FollowDryRunChanged::Folder,
            _ => FollowDryRunChanged::Source,
        }),
        job_id: row.job_id,
        created_by: row.created_by,
        created_at: row.created_at,
        worked_out_at: row.worked_out_at,
        confirmed_by: row.confirmed_by,
        finished_at: row.finished_at,
    })
}

fn limit(limit: Option<i64>) -> Result<i64, ApiError> {
    let limit = limit.unwrap_or(100);
    if (1..=500).contains(&limit) {
        Ok(limit)
    } else {
        Err(ApiError::BadRequest("limit is 1 to 500".to_owned()))
    }
}

/// What would become of each file. Empty before there is an answer, and after
/// the library has started.
pub async fn files(
    state: &AppState,
    library_id: i64,
    params: &FileParams,
) -> Result<FollowDryRunFilePage, ApiError> {
    let limit = limit(params.limit)?;
    let q = params.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    get(&state.db, library_id).await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "total!" FROM following_dry_run_changes
           WHERE media_library_id = $1
             AND (cardinality($2::follow_dry_run_file[]) = 0 OR kind = ANY($2))
             AND ($3::text IS NULL
                  OR strpos(search_fold(concat_ws(E'\n', path, from_path)),
                            (SELECT search_fold($3))) > 0)"#,
        library_id,
        &params.kind as &[FollowDryRunFileKind],
        q,
    )
    .fetch_one(&state.db)
    .await?;
    let files = sqlx::query_as!(
        FollowDryRunFile,
        r#"SELECT kind AS "kind: FollowDryRunFileKind", path, from_path, size, bytes,
                  replaces_size, release_id
           FROM following_dry_run_changes
           WHERE media_library_id = $1
             AND (cardinality($2::follow_dry_run_file[]) = 0 OR kind = ANY($2))
             AND ($3::text IS NULL
                  OR strpos(search_fold(concat_ws(E'\n', path, from_path)),
                            (SELECT search_fold($3))) > 0)
           ORDER BY position LIMIT $4 OFFSET $5"#,
        library_id,
        &params.kind as &[FollowDryRunFileKind],
        q,
        limit,
        params.offset.unwrap_or(0).max(0),
    )
    .fetch_all(&state.db)
    .await?;
    Ok(FollowDryRunFilePage { files, total })
}

/// The library's Holdings its source hasn't got, by folder: those that would
/// be removed.
pub async fn removals(
    state: &AppState,
    library_id: i64,
    params: &PageParams,
) -> Result<RemovalPage, ApiError> {
    let limit = limit(params.limit)?;
    get(&state.db, library_id).await?;
    let mut conn = state.db.acquire().await?;
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "total!" FROM following_dry_run_removals
           WHERE media_library_id = $1"#,
        library_id
    )
    .fetch_one(&mut *conn)
    .await?;
    let rows = sqlx::query!(
        "SELECT r.holding_id, h.release_id, h.folder, h.number, r.files, r.bytes
         FROM following_dry_run_removals r JOIN holdings h ON h.id = r.holding_id
         WHERE r.media_library_id = $1
         ORDER BY lower(h.folder), h.id LIMIT $2 OFFSET $3",
        library_id,
        limit,
        params.offset.unwrap_or(0).max(0),
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
    let summaries = releases::summaries(&mut conn, &ids).await?;
    let removals = rows
        .into_iter()
        .filter_map(|row| {
            let release = summaries.get(&row.release_id)?;
            let artist_credit: ArtistCredit = release.artist_credit.clone();
            Some(Removal {
                holding_id: Some(row.holding_id),
                release_id: row.release_id,
                title: release.title.clone(),
                artist_credit: Some(artist_credit),
                folder: row.folder,
                number: row.number as u32,
                files: row.files,
                bytes: row.bytes,
                answer: None,
            })
        })
        .collect();
    Ok(RemovalPage { removals, total })
}

/// The library `library_id`, in `tx`, was made to follow `input`'s source:
/// its folder is looked at before anything is copied there.
pub(crate) async fn made(
    tx: &mut PgConnection,
    library_id: i64,
    input: &FollowsInput,
    user_id: Option<i64>,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO following_dry_runs (media_library_id, kind, source_media_library_id,
                                         new_library, created_by)
         VALUES ($1, $2, $3, true, $4)",
        library_id,
        input.kind as FollowingKind,
        input.source_media_library_id,
        user_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Start the library `library_id`'s dry run, for the Administrator `user`, or
/// start it over: for an ordinary library one of following `input`'s source,
/// for a Mirror made with one that one again. `NotFound` without the library;
/// `Conflict` for one that follows already or that something is under way in;
/// `Unprocessable` for a source it can't follow, or an Agent that can't do it.
pub async fn start(
    state: &AppState,
    user: &User,
    library_id: i64,
    input: Option<&FollowsInput>,
) -> Result<FollowDryRun, ApiError> {
    let library = media_libraries::get(&state.db, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if let Some(input) = input {
        super::check_reach(state, library.agent_id, input).await?;
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let library = media_libraries::get_locked(&mut tx, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let before = sqlx::query!(
        r#"SELECT job_id, new_library, state AS "state: FollowDryRunState",
                  follows AS "follows: Json<FollowsInput>"
           FROM following_dry_runs WHERE media_library_id = $1 FOR UPDATE"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let unfinished = before
        .as_ref()
        .filter(|before| before.state != FollowDryRunState::Started);
    if let Some(follows) = &library.follows {
        if unfinished.is_none() {
            return Err(ApiError::Conflict(super::why(
                &library.name,
                follows.kind,
                &follows.source_name,
            )));
        }
        if input.is_some_and(|input| {
            !input.same(follows.kind, follows.source_media_library_id) || input.limits()
        }) {
            return Err(ApiError::Unprocessable(
                "what the Media library is to follow is fixed: start its dry run again as it is, \
                 or discard it and make another library"
                    .to_owned(),
            ));
        }
        sqlx::query!(
            "UPDATE following_dry_runs SET created_by = $2, created_at = now()
             WHERE media_library_id = $1",
            library_id,
            user.id,
        )
        .execute(&mut *tx)
        .await?;
    } else {
        let input = match (input, unfinished.and_then(|it| it.follows.as_ref())) {
            (Some(input), _) => input,
            (None, Some(before)) => &before.0,
            (None, None) => {
                return Err(ApiError::Unprocessable(
                    "say which Media library it is to follow, and how".to_owned(),
                ));
            }
        };
        if !library.root_allowed {
            return Err(ApiError::Unprocessable(format!(
                "the Media library's Agent doesn't allow its root, {}",
                library.root_path
            )));
        }
        let able = sqlx::query_scalar!(
            r#"SELECT $2 = ANY (features) AS "able!" FROM agents WHERE id = $1"#,
            library.agent_id,
            FEATURE_MIRRORS,
        )
        .fetch_one(&mut *tx)
        .await?;
        if !able {
            return Err(ApiError::Unprocessable(
                "the Media library's Agent is older than Mirrors: upgrade it first".to_owned(),
            ));
        }
        super::check_source(&mut tx, library_id, input).await?;
        // Checks them; there is no row to keep them on yet.
        super::limit(&mut tx, library_id, input).await?;
        if let Some(why) = in_the_way(&mut tx, library_id).await? {
            return Err(ApiError::Conflict(why));
        }
        sqlx::query!(
            "DELETE FROM following_dry_runs WHERE media_library_id = $1",
            library_id
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "INSERT INTO following_dry_runs (media_library_id, kind, source_media_library_id,
                                             new_library, follows, created_by)
             VALUES ($1, $2, $3, false, $4, $5)",
            library_id,
            input.kind as FollowingKind,
            input.source_media_library_id,
            Json(input) as _,
            user.id,
        )
        .execute(&mut *tx)
        .await?;
    }
    read_again(&mut tx, library_id, None).await?;
    tx.commit().await?;
    if let Some(job_id) = before.and_then(|before| before.job_id) {
        transfers::stop(state, job_id, StoppedBy::User).await?;
    }
    tracing::info!(
        library = library_id,
        user = user.id,
        "started a dry run of following"
    );
    go_on(state, library_id).await?;
    told(state, library_id, library.agent_id);
    get(&state.db, library_id).await
}

/// What keeps the ordinary library `library_id` from following another now,
/// for people: work under way in it, or that it is a Collection's default
/// library.
async fn in_the_way(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<Option<String>> {
    let row = sqlx::query!(
        r#"SELECT (SELECT c.name FROM collections c WHERE c.default_media_library_id = $1
                   ORDER BY c.id LIMIT 1) AS collection,
                  (SELECT s.id FROM scans s WHERE s.media_library_id = $1 AND s.state = 'running'
                   LIMIT 1) AS scan,
                  (SELECT t.id FROM transfers t
                   WHERE $1 IN (t.source_media_library_id, t.target_media_library_id)
                     AND t.state IN ('copying', 'removing') ORDER BY t.id LIMIT 1) AS transfer,
                  (SELECT s.id FROM rip_sessions s
                   WHERE s.media_library_id = $1 AND s.state = 'ripping' LIMIT 1) AS rip_session,
                  (SELECT f.rip_id FROM library_files f
                   WHERE f.media_library_id = $1 AND f.holding_id IS NULL
                   ORDER BY f.rip_id LIMIT 1) AS staged_rip,
                  (SELECT j.id FROM jobs j
                   WHERE $1 IN (j.media_library_id, j.source_media_library_id)
                     AND j.kind <> 'follow_dry_run'
                     AND (j.state IN ('planned', 'queued', 'running')
                          -- What it did isn't known yet.
                          OR (j.cut_off AND j.kind <> 'library_scan'
                              AND NOT EXISTS (
                                  SELECT 1 FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
                                  WHERE c.job_id = j.id AND k.state IN ('failed', 'cancelled')
                                    AND NOT k.cut_off)))
                   ORDER BY j.id LIMIT 1) AS job"#,
        library_id,
    )
    .fetch_one(tx)
    .await?;
    let why = if let Some(name) = row.collection {
        format!(
            "it is the default Media library of the Collection \"{name}\": give that another one"
        )
    } else if let Some(id) = row.scan {
        format!("Scan {id} of it hasn't ended")
    } else if let Some(id) = row.rip_session {
        format!("a disc is being ripped into it (Rip session {id})")
    } else if let Some(id) = row.staged_rip {
        format!("Rip {id} is staged in it: finish or discard it first")
    } else if let Some(id) = row.transfer {
        format!("Transfer {id} into it or out of it hasn't ended")
    } else if let Some(id) = row.job {
        format!("Job {id} hasn't ended")
    } else {
        return Ok(None);
    };
    Ok(Some(format!(
        "the Media library can't follow another now: {why}"
    )))
}

/// The folder is to be read from the start, in `tx`: again, if `changed` did.
async fn read_again(
    tx: &mut PgConnection,
    library_id: i64,
    changed: Option<&str>,
) -> sqlx::Result<()> {
    forget_files(tx, library_id).await?;
    sqlx::query!(
        "UPDATE following_dry_runs
         SET state = 'reading', error = NULL, job_id = NULL, cut_off = 0, listing = NULL,
             total_files = NULL, total_bytes = NULL, files = 0, bytes = 0, files_before = 0,
             revision = NULL, digest = NULL, summary = NULL, changed = $2, worked_out_at = NULL,
             confirmed_by = NULL
         WHERE media_library_id = $1",
        library_id,
        changed,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// Forget what the dry run found and what it answered in detail.
async fn forget_files(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM following_dry_run_files WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    forget_answer(tx, library_id).await
}

async fn forget_answer(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "DELETE FROM following_dry_run_changes WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM following_dry_run_removals WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await
    .map(drop)
}

/// The Administrator `user` confirms the library `library_id`'s dry run: it
/// starts following once its folder was looked at again. `NotFound` without
/// one; `Conflict` when there is nothing to confirm, or another answer than
/// `revision`, or something is under way in the library.
pub async fn confirm(
    state: &AppState,
    user: &User,
    library_id: i64,
    revision: i64,
) -> Result<FollowDryRun, ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let row = sqlx::query!(
        r#"SELECT d.state AS "state: FollowDryRunState", d.revision, d.new_library, l.agent_id
           FROM following_dry_runs d JOIN media_libraries l ON l.id = d.media_library_id
           WHERE d.media_library_id = $1 FOR UPDATE OF d"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if row.state != FollowDryRunState::Waiting {
        return Err(ApiError::Conflict(
            match row.state {
                FollowDryRunState::Reading => "the folder is still being read",
                FollowDryRunState::Failed => "the folder couldn't be read: start it again",
                FollowDryRunState::Confirming => "it is confirmed already",
                _ => "the Media library follows already",
            }
            .to_owned(),
        ));
    }
    if row.revision != Some(revision) {
        return Err(ApiError::Conflict(
            "it was worked out again since: look at it again".to_owned(),
        ));
    }
    if !row.new_library
        && let Some(why) = in_the_way(&mut tx, library_id).await?
    {
        return Err(ApiError::Conflict(why));
    }
    sqlx::query!(
        "UPDATE following_dry_runs
         SET state = 'confirming', confirmed_by = $2, changed = NULL, error = NULL,
             job_id = NULL, cut_off = 0
         WHERE media_library_id = $1",
        library_id,
        user.id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        library = library_id,
        user = user.id,
        revision,
        "confirmed a dry run of following"
    );
    go_on(state, library_id).await?;
    told(state, library_id, row.agent_id);
    get(&state.db, library_id).await
}

/// Cancel the library `library_id`'s dry run. A library made with it is
/// deleted: what that changed; an ordinary one stays as it was. `NotFound`
/// without one, `Conflict` once the library has started.
pub async fn cancel(
    state: &AppState,
    library_id: i64,
) -> Result<Option<media_libraries::Deleted>, ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let row = sqlx::query!(
        r#"SELECT d.state AS "state: FollowDryRunState", d.new_library, d.job_id, l.agent_id
           FROM following_dry_runs d JOIN media_libraries l ON l.id = d.media_library_id
           WHERE d.media_library_id = $1 FOR UPDATE OF d"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if row.state == FollowDryRunState::Started {
        return Err(ApiError::Conflict(
            "the Media library follows already".to_owned(),
        ));
    }
    let deleted = if row.new_library {
        // Not from under a start: nothing is applied once this is gone.
        sqlx::query!(
            "UPDATE following_dry_runs SET state = 'failed', job_id = NULL
             WHERE media_library_id = $1",
            library_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Some(media_libraries::delete(&state.db, library_id, None).await?)
    } else {
        sqlx::query!(
            "DELETE FROM following_dry_runs WHERE media_library_id = $1",
            library_id
        )
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        told(state, library_id, row.agent_id);
        None
    };
    if let Some(job_id) = row.job_id {
        transfers::stop(state, job_id, StoppedBy::User).await?;
    }
    Ok(deleted)
}

/// The job of the library `library_id`'s dry run, if one is under way.
pub(crate) async fn job(db: &sqlx::PgPool, library_id: i64) -> sqlx::Result<Option<i64>> {
    let job = sqlx::query_scalar!(
        "SELECT job_id FROM following_dry_runs WHERE media_library_id = $1",
        library_id
    )
    .fetch_optional(db)
    .await?;
    Ok(job.flatten())
}

/// Whether the library `library_id` has a dry run that hasn't ended.
pub(crate) async fn unfinished(db: &mut PgConnection, library_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM following_dry_runs
                          WHERE media_library_id = $1 AND state <> 'started') AS "unfinished!""#,
        library_id
    )
    .fetch_one(db)
    .await
}

/// Queue the job that takes the library `library_id`'s dry run further, if
/// it needs one and its Agent can do it. Whether it has one that hasn't
/// ended.
pub(crate) async fn go_on(state: &AppState, library_id: i64) -> Result<bool, ApiError> {
    if !unfinished(&mut *state.db.acquire().await?, library_id).await? {
        return Ok(false);
    }
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let Some(row) = sqlx::query!(
        r#"SELECT d.state AS "state: FollowDryRunState", d.job_id, d.listing, d.files,
                  coalesce(d.confirmed_by, d.created_by) AS user_id,
                  $2 = ANY (a.features) AS "able!",
                  (SELECT f.path FROM following_dry_run_files f WHERE f.media_library_id = $1
                   ORDER BY f.position DESC LIMIT 1) AS after
           FROM following_dry_runs d JOIN media_libraries l ON l.id = d.media_library_id
           JOIN agents a ON a.id = l.agent_id
           WHERE d.media_library_id = $1 AND d.state <> 'started' FOR UPDATE OF d"#,
        library_id,
        FEATURE_MIRRORS,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    let wants = matches!(
        row.state,
        FollowDryRunState::Reading | FollowDryRunState::Confirming
    );
    let library = media_libraries::get_locked(&mut tx, library_id).await?;
    let Some(library) =
        library.filter(|library| wants && row.job_id.is_none() && row.able && library.root_allowed)
    else {
        return Ok(true);
    };
    let list_only = row.listing.is_none() || row.state == FollowDryRunState::Confirming;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::FollowDryRun,
            agent_id: library.agent_id,
            media_library_id: library_id,
            root_path: library.root_path.clone(),
            operations: vec![Operation::Scan {
                path: library.root_path.clone(),
                excluded: library.excluded_paths.clone(),
                list_only,
                after: row.after.filter(|_| !list_only),
            }],
            created_by: row.user_id,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "UPDATE following_dry_runs SET job_id = $2, files_before = files WHERE media_library_id = $1",
        library_id,
        change.job_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    state.events.publish(change.event());
    nudge(state, library.agent_id);
    Ok(true)
}

/// One file of a batch as `following_dry_run_files` takes it.
#[derive(Serialize)]
pub(crate) struct FileRow<'a> {
    pub path: &'a str,
    pub size: i64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<&'static str>,
    pub writable: Option<bool>,
}

/// Store files the Agent `agent_id` found, if they are of a dry run whose job
/// it is running. The library, if so.
pub(crate) async fn record(
    tx: &mut PgConnection,
    agent_id: i64,
    job_id: i64,
    rows: &[FileRow<'_>],
) -> sqlx::Result<Option<i64>> {
    let Some(library_id) = sqlx::query_scalar!(
        "SELECT d.media_library_id FROM following_dry_runs d JOIN jobs j ON j.id = d.job_id
         WHERE d.job_id = $1 AND j.agent_id = $2 AND j.state = 'running' AND d.state = 'reading'
         FOR NO KEY UPDATE OF d",
        job_id,
        agent_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    // In the order they came: the last is the one to go on after.
    sqlx::query!(
        "INSERT INTO following_dry_run_files (media_library_id, path, size, sha256, audio_sha256,
                                              audio_format, writable)
         SELECT $1, f.path, f.size, f.sha256, f.audio_sha256, f.audio_format, f.writable
         FROM ROWS FROM (jsonb_to_recordset($2) AS (path text, size bigint, sha256 text,
                                                    audio_sha256 text, audio_format text,
                                                    writable boolean))
              WITH ORDINALITY AS f (path, size, sha256, audio_sha256, audio_format, writable, n)
         ORDER BY f.n
         ON CONFLICT DO NOTHING",
        library_id,
        Json(rows) as _,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE following_dry_runs SET files = files + $2, bytes = bytes + $3, cut_off = 0
         WHERE media_library_id = $1",
        library_id,
        rows.len() as i64,
        rows.iter().map(|row| row.size).sum::<i64>(),
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some(library_id))
}

/// Tell browsers that the dry run got further.
pub(crate) fn progressed(state: &AppState, library_id: i64) {
    state.events.publish(LiveEvent::FollowDryRunChanged {
        media_library_id: library_id,
    });
}

/// Tell browsers that the dry run, and with it the library, changed.
fn told(state: &AppState, library_id: i64, agent_id: i64) {
    progressed(state, library_id);
    state.events.publish(LiveEvent::MediaLibraryChanged {
        media_library_id: library_id,
        agent_id,
    });
}

/// The job `job_id` of a dry run has ended, in `tx`, which holds it locked and
/// the library's lock: go by what it found. Nothing for one that isn't the
/// dry run's any longer.
pub(crate) async fn job_ended(tx: &mut PgConnection, job_id: i64) -> Result<(), ApiError> {
    let Some(run) = sqlx::query!(
        r#"SELECT media_library_id, state AS "state: FollowDryRunState", new_library, listing,
                  files, files_before, cut_off, digest
           FROM following_dry_runs WHERE job_id = $1 FOR UPDATE"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let library_id = run.media_library_id;
    let job = sqlx::query!(
        r#"SELECT j.state AS "state: JobState", j.error,
                  -- Or its Agent was stopped, and ended it: nobody asked it to.
                  (j.cut_off OR (j.state = 'cancelled' AND j.started_at IS NOT NULL
                                 AND NOT j.cancel_requested)) AS "cut_off!",
                  r.outcome AS "outcome?: Json<OperationOutcome>"
           FROM jobs j LEFT JOIN job_results r ON r.job_id = j.id AND r.operation = 0
           WHERE j.id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE following_dry_runs SET job_id = NULL WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    let found = match (job.state, job.outcome.map(|outcome| outcome.0)) {
        (
            JobState::Succeeded,
            Some(OperationOutcome::Done {
                scanned: Some(found),
                ..
            }),
        ) => *found,
        _ if job.cut_off => {
            // Its Agent goes on once it is back.
            if run.cut_off + 1 >= CUT_OFF_MAX {
                let why = "its Agent stopped again and again without reading another file";
                return failed(tx, library_id, why).await;
            }
            sqlx::query!(
                "UPDATE following_dry_runs SET cut_off = cut_off + 1 WHERE media_library_id = $1",
                library_id
            )
            .execute(&mut *tx)
            .await?;
            return Ok(());
        }
        (JobState::Cancelled, _) => {
            return failed(tx, library_id, "its Job was stopped").await;
        }
        _ => {
            let why = job.error.unwrap_or_else(|| "its Job failed".to_owned());
            return failed(tx, library_id, &why).await;
        }
    };
    let confirming = run.state == FollowDryRunState::Confirming;
    match found {
        ScanSummary {
            files,
            bytes,
            listing: Some(listing),
        } => {
            let listing = listing.to_string();
            if confirming && run.listing.as_deref() == Some(&listing) {
                return confirmed(tx, library_id, job_id, run.digest.as_deref()).await;
            }
            read_again(tx, library_id, confirming.then_some("folder")).await?;
            sqlx::query!(
                "UPDATE following_dry_runs
                 SET listing = $2, total_files = $3, total_bytes = $4 WHERE media_library_id = $1",
                library_id,
                listing,
                files as i64,
                bytes as i64,
            )
            .execute(&mut *tx)
            .await?;
            if files > 0 {
                return Ok(());
            }
            // Nothing to read, and for a new library nothing to ask either.
            let answer = work_out(tx, library_id).await?;
            save(tx, library_id, &answer).await?;
            if run.new_library {
                apply(tx, library_id, job_id, &answer).await?;
            }
            Ok(())
        }
        ScanSummary { files, .. } if run.files_before + files as i64 == run.files => {
            let answer = work_out(tx, library_id).await?;
            save(tx, library_id, &answer).await
        }
        ScanSummary { files, .. } => {
            let why = format!(
                "its Agent read {files} files, but {} reached the server",
                run.files - run.files_before
            );
            failed(tx, library_id, &why).await
        }
    }
}

/// The dry run failed: nothing changed, and an Administrator can start it
/// again.
async fn failed(tx: &mut PgConnection, library_id: i64, why: &str) -> Result<(), ApiError> {
    tracing::warn!(library = library_id, why, "a dry run of following failed");
    sqlx::query!(
        "UPDATE following_dry_runs SET state = 'failed', error = $2 WHERE media_library_id = $1",
        library_id,
        jobs::bounded(why),
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Nothing in the folder changed since the answer that hashes to `digest`,
/// which an Administrator confirmed: start, if it is still the answer.
async fn confirmed(
    tx: &mut PgConnection,
    library_id: i64,
    job_id: i64,
    digest: Option<&str>,
) -> Result<(), ApiError> {
    let answer = work_out(tx, library_id).await?;
    if digest == Some(&answer.digest) {
        return apply(tx, library_id, job_id, &answer).await;
    }
    forget_answer(tx, library_id).await?;
    save(tx, library_id, &answer).await?;
    sqlx::query!(
        "UPDATE following_dry_runs SET changed = 'source', confirmed_by = NULL
         WHERE media_library_id = $1",
        library_id
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// What would become of the folder's files.
struct Answer {
    source: Vec<Side>,
    found: Vec<Found>,
    adopted: Adopted,
    /// For each file taken over, by its index in `found`, the source's file
    /// it is taken for, and whether it is that one byte for byte. Not for one
    /// that is only in the way.
    of: HashMap<usize, (i64, bool)>,
    files: Vec<FollowDryRunFile>,
    summary: Summary,
    digest: String,
}

/// Work out what would become of what was read of the library `library_id`'s
/// folder, from the libraries as they are now.
async fn work_out(tx: &mut PgConnection, library_id: i64) -> Result<Answer, ApiError> {
    let run = sqlx::query!(
        r#"SELECT source_media_library_id, coalesce(total_files, 0) AS "total_files!"
           FROM following_dry_runs WHERE media_library_id = $1"#,
        library_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let source_id = run.source_media_library_id;
    let found: Vec<Found> = sqlx::query!(
        "SELECT path, size, sha256, audio_sha256 FROM following_dry_run_files
         WHERE media_library_id = $1 ORDER BY path",
        library_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| Found {
        path: row.path,
        size: row.size as u64,
        sha256: row.sha256,
        audio_sha256: row.audio_sha256,
    })
    .collect();
    let holdings = sqlx::query!(
        "SELECT id, release_id, number, folder FROM holdings WHERE media_library_id = $1
         ORDER BY id",
        source_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let ids: Vec<i64> = holdings.iter().map(|row| row.id).collect();
    let able = super::leaves_audio_out(tx, library_id, source_id).await?;
    let mut files_of = super::files_of(tx, &ids, able).await?;
    let source: Vec<Side> = holdings
        .into_iter()
        .map(|row| {
            let mut files = files_of.remove(&row.id).unwrap_or_default();
            files.sort_by(|a, b| a.path.cmp(&b.path));
            Side {
                id: row.id,
                release_id: row.release_id,
                number: row.number,
                folder: row.folder,
                files,
            }
        })
        .collect();
    let own: Vec<Own> = sqlx::query!(
        r#"SELECT h.id, h.release_id,
                  ARRAY(SELECT f.path FROM library_files f
                        WHERE f.holding_id = h.id AND f.kind = 'track') AS "tracks!",
                  ARRAY(SELECT f.path FROM library_files f
                        WHERE f.holding_id = h.id AND f.kind <> 'track') AS "others!"
           FROM holdings h WHERE h.media_library_id = $1 ORDER BY h.id"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| Own {
        id: row.id,
        release_id: row.release_id,
        tracks: row.tracks,
        others: row.others,
    })
    .collect();
    let adopted = adopt::adopt(&source, &own, &found);

    let mut summary = Summary {
        removed_holdings: adopted.gone.len() as i64,
        unread_files: (run.total_files - found.len() as i64).max(0),
        ..Summary::default()
    };
    let mut files = Vec::with_capacity(found.len());
    let mut of = HashMap::new();
    for holding in &source {
        let release_id = Some(holding.release_id);
        let mut left: HashSet<usize> = adopted
            .taken
            .get(&holding.id)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        for change in adopted.changes.get(&holding.id).into_iter().flatten() {
            let bytes = change.bytes() as i64;
            let (kind, wanted, own) = match change {
                FileChange::Missing { source } => {
                    summary.copied.add(bytes);
                    (FollowDryRunFileKind::Copied, source, None)
                }
                FileChange::Elsewhere { source, own } => {
                    summary.moved.add(own.size as i64);
                    (FollowDryRunFileKind::Moved, source, Some(own))
                }
                FileChange::Outdated { source, own } => {
                    summary.replaced.add(bytes);
                    (FollowDryRunFileKind::Replaced, source, Some(own))
                }
                // In the way of one that is moved there.
                FileChange::Unwanted { own } => {
                    summary.replaced.add(0);
                    (FollowDryRunFileKind::Replaced, own, Some(own))
                }
            };
            let moved = kind == FollowDryRunFileKind::Moved;
            if let Some(own) = own {
                let index = own.id as usize;
                left.remove(&index);
                if !moved {
                    summary.trashed.add(own.size as i64);
                }
                if !matches!(change, FileChange::Unwanted { .. }) {
                    of.insert(index, (wanted.id, moved));
                }
            }
            files.push(FollowDryRunFile {
                kind,
                path: wanted.path.clone(),
                from_path: own
                    .filter(|own| own.path != wanted.path)
                    .map(|own| own.path.clone()),
                size: wanted.size as i64,
                bytes,
                replaces_size: own.filter(|_| !moved).map(|own| own.size as i64),
                release_id,
            });
        }
        let paths: HashMap<&str, i64> = holding
            .files
            .iter()
            .map(|file| (file.path.as_str(), file.id))
            .collect();
        for index in left {
            let file = &found[index];
            let Some(source) = paths.get(file.path.as_str()) else {
                return Err(ApiError::Internal(anyhow::anyhow!(
                    "{} was taken for nothing",
                    file.path
                )));
            };
            of.insert(index, (*source, true));
            summary.kept.add(file.size as i64);
            files.push(there(FollowDryRunFileKind::Kept, file, release_id));
        }
    }
    let releases: HashMap<i64, i64> = own.iter().map(|own| (own.id, own.release_id)).collect();
    for (holding, indexes) in &adopted.gone {
        for &index in indexes {
            let size = found[index].size as i64;
            summary.removed.add(size);
            summary.trashed.add(size);
            files.push(there(
                FollowDryRunFileKind::Removed,
                &found[index],
                releases.get(holding).copied(),
            ));
        }
    }
    for &index in &adopted.left_alone {
        summary.left_alone.add(found[index].size as i64);
        files.push(there(FollowDryRunFileKind::LeftAlone, &found[index], None));
    }
    // The order is part of the answer's hash.
    files.sort_by(|a, b| {
        (&a.path, &a.from_path, a.kind as u8).cmp(&(&b.path, &b.from_path, b.kind as u8))
    });
    let digest = digest(&source, &adopted, &files);
    Ok(Answer {
        source,
        found,
        adopted,
        of,
        files,
        summary,
        digest,
    })
}

/// A file that is there and is left there, or goes.
fn there(kind: FollowDryRunFileKind, found: &Found, release_id: Option<i64>) -> FollowDryRunFile {
    FollowDryRunFile {
        kind,
        path: found.path.clone(),
        from_path: None,
        size: found.size as i64,
        bytes: 0,
        replaces_size: None,
        release_id,
    }
}

/// A hash over all that an answer says, and what the source's files are.
fn digest(source: &[Side], adopted: &Adopted, files: &[FollowDryRunFile]) -> String {
    let mut hash = Sha256::new();
    let mut add = |part: &str| {
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part);
    };
    for holding in source {
        for file in &holding.files {
            add(&file.path);
            add(&file.sha256);
        }
    }
    for (holding, _) in &adopted.gone {
        add(&holding.to_string());
    }
    for file in files {
        add(&format!("{file:?}"));
    }
    discurator_protocol::Sha256(hash.finalize().into()).to_string()
}

/// Keep `answer`, a new one, for an Administrator to look at and confirm.
async fn save(tx: &mut PgConnection, library_id: i64, answer: &Answer) -> Result<(), ApiError> {
    for (chunk, files) in answer.files.chunks(CHUNK).enumerate() {
        let (mut kinds, mut paths, mut from, mut sizes) = (vec![], vec![], vec![], vec![]);
        let (mut bytes, mut replaces, mut releases) = (vec![], vec![], vec![]);
        for file in files {
            kinds.push(file.kind);
            paths.push(file.path.clone());
            from.push(file.from_path.clone());
            sizes.push(file.size);
            bytes.push(file.bytes);
            replaces.push(file.replaces_size);
            releases.push(file.release_id);
        }
        sqlx::query!(
            "INSERT INTO following_dry_run_changes (media_library_id, position, kind, path,
                                                    from_path, size, bytes, replaces_size,
                                                    release_id)
             SELECT $1, $2 + f.n, f.kind, f.path, f.from_path, f.size, f.bytes, f.replaces_size,
                    f.release_id
             FROM unnest($3::follow_dry_run_file[], $4::text[], $5::text[], $6::bigint[],
                         $7::bigint[], $8::bigint[], $9::bigint[]) WITH ORDINALITY
                  AS f (kind, path, from_path, size, bytes, replaces_size, release_id, n)",
            library_id,
            (chunk * CHUNK) as i64,
            &kinds as &[FollowDryRunFileKind],
            &paths,
            &from as &[Option<String>],
            &sizes,
            &bytes,
            &replaces as &[Option<i64>],
            &releases as &[Option<i64>],
        )
        .execute(&mut *tx)
        .await?;
    }
    let (mut holdings, mut files, mut bytes) = (vec![], vec![], vec![]);
    for (holding, indexes) in &answer.adopted.gone {
        holdings.push(*holding);
        files.push(indexes.len() as i64);
        bytes.push(
            indexes
                .iter()
                .map(|&index| answer.found[index].size as i64)
                .sum::<i64>(),
        );
    }
    sqlx::query!(
        "INSERT INTO following_dry_run_removals (media_library_id, holding_id, files, bytes)
         SELECT $1, * FROM unnest($2::bigint[], $3::bigint[], $4::bigint[])",
        library_id,
        &holdings,
        &files,
        &bytes,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE following_dry_runs
         SET state = 'waiting', revision = nextval('follow_dry_run_revisions'), digest = $2,
             summary = $3, worked_out_at = now()
         WHERE media_library_id = $1",
        library_id,
        answer.digest,
        Json(&answer.summary) as _,
    )
    .execute(&mut *tx)
    .await?;
    tracing::info!(
        library = library_id,
        summary = ?answer.summary,
        "worked out what following would do to a library's folder"
    );
    Ok(())
}

/// How many rows are written at once.
const CHUNK: usize = 10_000;

/// The library `library_id` starts, by `answer`, which was confirmed or has
/// nothing to confirm: it follows from now on, with the files taken over its
/// own. An ordinary library that can't any longer goes back to waiting,
/// saying why.
async fn apply(
    tx: &mut PgConnection,
    library_id: i64,
    job_id: i64,
    answer: &Answer,
) -> Result<(), ApiError> {
    let run = sqlx::query!(
        r#"SELECT d.new_library, d.follows AS "follows: Json<FollowsInput>", d.confirmed_by,
                  u.name AS "confirmed_by_name?"
           FROM following_dry_runs d LEFT JOIN users u ON u.id = d.confirmed_by
           WHERE d.media_library_id = $1"#,
        library_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if run.new_library {
        take_over(tx, library_id, job_id, answer).await?;
    } else {
        let Some(Json(follows)) = run.follows else {
            return Err(ApiError::Internal(anyhow::anyhow!(
                "a dry run without what is to be followed"
            )));
        };
        let why = match in_the_way(tx, library_id).await? {
            Some(why) => Some(why),
            None => match super::check_source(tx, library_id, &follows).await {
                Ok(()) => None,
                Err(ApiError::Conflict(why) | ApiError::Unprocessable(why)) => Some(why),
                Err(error) => return Err(error),
            },
        };
        if let Some(why) = why {
            sqlx::query!(
                "UPDATE following_dry_runs SET state = 'waiting', error = $2, confirmed_by = NULL
                 WHERE media_library_id = $1",
                library_id,
                why,
            )
            .execute(&mut *tx)
            .await?;
            return Ok(());
        }
        // The Administrator's change, whose request is long over.
        let mut author = history::Author::new();
        author.user = run.confirmed_by.zip(run.confirmed_by_name);
        history::scope(author, follow(tx, library_id, job_id, &follows, answer)).await?;
    }
    super::measure(tx, library_id).await?;
    forget_files(tx, library_id).await?;
    sqlx::query!(
        "UPDATE following_dry_runs
         SET state = 'started', error = NULL, changed = NULL, finished_at = now()
         WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    tracing::info!(
        library = library_id,
        summary = ?answer.summary,
        "a library started following with what its folder had"
    );
    Ok(())
}

/// The ordinary library `library_id` follows from now on.
async fn follow(
    tx: &mut PgConnection,
    library_id: i64,
    job_id: i64,
    follows: &FollowsInput,
    answer: &Answer,
) -> Result<(), ApiError> {
    sqlx::query!(
        "SELECT id FROM media_libraries WHERE id = $1 FOR UPDATE",
        library_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let history =
        history::Tracker::of(&mut *tx, history::Kind::MediaLibrary, &[library_id]).await?;
    super::begin(tx, library_id, follows).await?;
    media_libraries::now_follows(tx, library_id).await?;
    take_over(tx, library_id, job_id, answer).await?;
    // Its Scan review: a Mirror has none.
    sqlx::query!(
        "DELETE FROM found_albums WHERE media_library_id = $1 AND state = 'pending'",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    history.record(tx).await?;
    Ok(())
}

/// Give the library rows for the files `answer` takes over, which the job
/// `job_id` found unchanged on its disk: of the Holdings it has, of new ones
/// where it has none, and of those to go.
async fn take_over(
    tx: &mut PgConnection,
    library_id: i64,
    job_id: i64,
    answer: &Answer,
) -> Result<(), ApiError> {
    let Adopted {
        taken, same, gone, ..
    } = &answer.adopted;
    let (own, of): (Vec<i64>, Vec<i64>) = same.iter().map(|(own, of)| (*own, *of)).unzip();
    let going: Vec<i64> = gone.iter().map(|(own, _)| *own).collect();
    sqlx::query!(
        "UPDATE holdings h
         SET source_holding_id = s.id, release_id = s.release_id, removal = NULL,
             newer_rip_id = NULL, tags_stale = false, updated_at = now()
         FROM unnest($1::bigint[], $2::bigint[]) AS o (own, source)
         JOIN holdings s ON s.id = o.source
         WHERE h.id = o.own",
        &own,
        &of,
    )
    .execute(&mut *tx)
    .await?;
    // They were shown and confirmed: nobody is asked again.
    sqlx::query!(
        "UPDATE holdings
         SET source_holding_id = NULL, removal = 'remove', newer_rip_id = NULL,
             tags_stale = false, updated_at = now()
         WHERE id = ANY($1)",
        &going,
    )
    .execute(&mut *tx)
    .await?;

    // The others that files were found of.
    let mut holding_of: HashMap<i64, i64> = same.iter().map(|(own, of)| (*of, *own)).collect();
    let folders: Vec<String> = sqlx::query_scalar!(
        r#"SELECT lower(folder) AS "folder!" FROM holdings WHERE media_library_id = $1"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let folders: HashSet<String> = folders.into_iter().collect();
    let (mut sources, mut places) = (vec![], vec![]);
    for holding in &answer.source {
        if taken.contains_key(&holding.id) && !holding_of.contains_key(&holding.id) {
            sources.push(holding.id);
            // Another has its folder still, and leaves it before this one's
            // files are put in order: it gets it then.
            places.push(if folders.contains(&holding.folder.to_lowercase()) {
                format!(
                    "{}/taken-over-{}",
                    crate::bulk::left_behind::RENAMING_FOLDER,
                    holding.id
                )
            } else {
                holding.folder.clone()
            });
        }
    }
    let made = sqlx::query!(
        r#"INSERT INTO holdings (release_id, media_library_id, number, folder, source_holding_id)
           SELECT s.release_id, $1, s.number, o.folder, s.id
           FROM unnest($2::bigint[], $3::text[]) AS o (source, folder)
           JOIN holdings s ON s.id = o.source
           RETURNING id, source_holding_id AS "source_holding_id!""#,
        library_id,
        &sources,
        &places,
    )
    .fetch_all(&mut *tx)
    .await?;
    holding_of.extend(made.into_iter().map(|row| (row.source_holding_id, row.id)));

    // The files of those to go, as they are on the disk; and no others.
    let staying: Vec<String> = gone
        .iter()
        .flat_map(|(_, files)| files)
        .map(|&index| answer.found[index].path.clone())
        .collect();
    sqlx::query!(
        "DELETE FROM library_files f
         WHERE f.media_library_id = $1
           AND NOT EXISTS (SELECT 1 FROM unnest($2::text[]) AS s (path) WHERE s.path = f.path)",
        library_id,
        &staying,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE library_files f
         SET size = d.size, sha256 = d.sha256, audio_sha256 = d.audio_sha256,
             audio_format = d.audio_format, writable = d.writable,
             tags_sha256 = CASE WHEN f.sha256 = d.sha256 THEN f.tags_sha256 END,
             embedded_cover = CASE WHEN f.sha256 = d.sha256 THEN f.embedded_cover END,
             verification = 'intact', verified_at = now(), verified_by = $2,
             found_size = NULL, found_sha256 = NULL, found_audio_sha256 = NULL, updated_at = now()
         FROM following_dry_run_files d
         WHERE f.media_library_id = $1 AND d.media_library_id = $1 AND d.path = f.path",
        library_id,
        job_id,
    )
    .execute(&mut *tx)
    .await?;

    let (mut paths, mut holdings, mut files, mut foreign) = (vec![], vec![], vec![], vec![]);
    for (source, indexes) in taken {
        let Some(holding) = holding_of.get(source) else {
            // Its source Holding went while this was worked out: the files
            // stay, unknown.
            continue;
        };
        for index in indexes {
            let of = answer.of.get(index);
            let right = of.is_some_and(|(_, right)| *right);
            paths.push(answer.found[*index].path.clone());
            holdings.push(*holding);
            files.push(of.map(|(file, _)| *file));
            if !right {
                foreign.push(answer.found[*index].path.clone());
            }
        }
    }
    for from in (0..paths.len()).step_by(CHUNK) {
        let to = (from + CHUNK).min(paths.len());
        sqlx::query!(
            "INSERT INTO library_files (media_library_id, path, holding_id, kind, track_id, rip_id,
                                        size, sha256, audio_sha256, audio_format, embedded_cover,
                                        tags_sha256, writable, verification, verified_at,
                                        verified_by)
             SELECT $1, d.path, o.holding, coalesce(s.kind, 'extra'), s.track_id, s.rip_id,
                    d.size, d.sha256,
                    d.audio_sha256, d.audio_format,
                    CASE WHEN s.sha256 = d.sha256 THEN s.embedded_cover END,
                    CASE WHEN s.sha256 = d.sha256 THEN s.tags_sha256 END,
                    d.writable, 'intact', now(), $5
             FROM unnest($2::text[], $3::bigint[], $4::bigint[]) AS o (path, holding, file)
             JOIN following_dry_run_files d ON d.media_library_id = $1 AND d.path = o.path
             LEFT JOIN library_files s ON s.id = o.file",
            library_id,
            &paths[from..to],
            &holdings[from..to],
            &files[from..to] as &[Option<i64>],
            job_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        "INSERT INTO following_foreign_files (library_file_id, sha256)
         SELECT f.id, f.sha256 FROM unnest($2::text[]) AS o (path)
         JOIN library_files f ON f.media_library_id = $1 AND f.path = o.path",
        library_id,
        &foreign,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// [`go_on`] with every dry run that waits for a job.
pub(super) async fn go_on_all(state: &AppState) {
    let waiting = sqlx::query_scalar!(
        "SELECT media_library_id FROM following_dry_runs
         WHERE state IN ('reading', 'confirming') AND job_id IS NULL ORDER BY media_library_id"
    )
    .fetch_all(&state.db)
    .await;
    match waiting {
        Ok(waiting) => {
            for library_id in waiting {
                if let Err(error) = go_on(state, library_id).await {
                    couldnt_go_on(library_id, &error);
                }
            }
        }
        Err(error) => super::couldnt_find(&error),
    }
}

fn couldnt_go_on(library_id: i64, error: &ApiError) {
    tracing::error!(
        library = library_id,
        error = error as &dyn std::error::Error,
        "couldn't go on with a dry run of following"
    );
}

/// The library `library_id`'s dry run's job has ended: tell browsers, and go
/// on with the dry run, or with the library if it started.
pub(super) fn after_job(state: &AppState, library_id: i64, agent_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        match go_on(&state, library_id).await {
            Ok(true) => {}
            Ok(false) => super::changed(&state, library_id),
            Err(error) => couldnt_go_on(library_id, &error),
        }
        told(&state, library_id, agent_id);
    });
}
