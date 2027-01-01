//! Staging a Rip's files, and finishing or discarding them.
//!
//! An Agent's report of a Rip into a library on its own machine says which
//! files it staged ([`stage`]). Finishing them ([`finish`]) is one job,
//! queued at once:
//!
//! 1. `write_tags` on each staged file, from the Release in the library's
//!    tag forms, still in the staging folder, so nothing reaches the
//!    library half done;
//! 2. `trash` for each file being replaced (the Holding's files of the
//!    same Tracks);
//! 3. `move` each staged file to where the library's patterns name it in
//!    the Holding's folder (the planner adds the `mkdir`s);
//! 4. `rmdir` the staging folder, and any folder a replaced file was in,
//!    which stay if anything else is in them.
//!
//! Which Holding it goes into:
//!
//! - **new**: the Release's Holding in the library that has some of this
//!   Rip's files already (a finish that stopped part way), else the one that
//!   doesn't have the Disc's Medium yet (the first by number), so the Media
//!   of a set finished one by one share one Holding; or a new Holding if the
//!   Release has none there. A 409 if every one already has the Medium: then it is
//!   replace or alongside, the User's choice.
//! - **replace**: into the Holding named, its files of the Rip's Tracks
//!   moved to the library's trash. The old Rip stays in history. Once the
//!   job succeeds, the Release's Holdings in other libraries that have the
//!   Medium are marked as having a newer Rip ([`super::job_ended`]).
//! - **alongside**: a new Holding beside the others, its folder told apart
//!   by its number.
//!
//! A new Holding's folder is rendered with the lowest number whose folder
//! no Holding in the library has, or is inside or around, ignoring case;
//! the Holding is made when the job is planned, which reserves the folder.
//! Files for an existing Holding go into its own folder, even if its
//! Release now renders to another (its paths are out of date, #58).
//!
//! An Accurate or Secure Rip is finished as **new** when its report comes
//! in, if it can be ([`finish_staged`]); anything else waits for a User
//! (`POST /api/rips/{id}/finish`), or is discarded (`…/discard`), which
//! trashes the staged files.

use std::{
    collections::{BTreeSet, HashSet},
    num::NonZeroU32,
};

use discurator_protocol::{RipReport, Sha256, Verdict, rips::STAGING_FOLDER};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};
use utoipa::ToSchema;

use super::{lock_library, nudge, rip_changed};
use crate::{
    AppState,
    bulk::left_behind,
    error::ApiError,
    events::LiveEvent,
    following,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanStep},
    },
    media_libraries, releases,
    rips::RecordError,
};

/// How a staged Rip goes into a Holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "finish_outcome", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FinishOutcome {
    /// Into a new Holding, or the Release's Holding that doesn't have the
    /// Disc's Medium yet.
    New,
    /// Into an existing Holding, its files of the same Tracks moved to the
    /// library's trash.
    Replace,
    /// Into a new Holding beside the Release's others.
    Alongside,
}

/// How to finish a staged Rip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum FinishInput {
    /// Into a new Holding, or into the Release's Holding in the library
    /// that doesn't have the Disc's Medium yet. A 409 when every Holding of
    /// it there has the Medium already.
    // Braces, so that `deny_unknown_fields` refuses a stray `holding_id`:
    // serde ignores it for a unit variant.
    New {},
    /// Into this Holding of the Release in the library, replacing its files
    /// of the Rip's Tracks.
    Replace { holding_id: i64 },
    /// Into a new Holding beside the Release's others.
    Alongside {},
}

/// A finish planned and queued.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Finishing {
    /// The job that does it.
    pub job_id: i64,
    /// The Holding the files go into.
    pub holding_id: i64,
    pub outcome: FinishOutcome,
}

/// Where a Rip's staged files are, while they are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Staged {
    /// The library they are staged in.
    pub media_library_id: i64,
    /// Their folder, relative to the library's root.
    #[schema(example = ".discurator-staging/rip-12")]
    pub folder: String,
    /// How many tracks.
    pub tracks: u32,
    /// The job finishing or discarding them, while it hasn't ended.
    pub job_id: Option<i64>,
}

// --- Staging ---

/// Record the files the Agent `agent_id` staged for the Rip `rip_id` of a
/// Disc of `medium_id`, in `tx`, which records the Rip. `Refused` for
/// staged files that don't add up: another Agent's library, a folder
/// outside its staging folder, tracks other than the Rip's, names that
/// aren't plain `.flac` file names, no audio hash, or files the library
/// already has rows for. The extras (cue sheet, log) go in the Rip's
/// `staged_extras`, to be trashed with the folder: names of their own that
/// aren't FLAC.
pub(crate) async fn stage(
    tx: &mut PgConnection,
    agent_id: i64,
    rip_id: i64,
    medium_id: i64,
    report: &RipReport,
) -> Result<(), RecordError> {
    let Some(staged) = &report.staged else {
        return Ok(());
    };
    let refuse = |message: String| Err(RecordError::Refused(message));
    let library = sqlx::query!(
        "SELECT agent_id, root_path FROM media_libraries WHERE id = $1 FOR KEY SHARE",
        staged.media_library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(library) = library.filter(|library| library.agent_id == agent_id) else {
        return refuse(format!(
            "the Rip is staged in Media library {}, which isn't one of this Agent's",
            staged.media_library_id
        ));
    };
    let staging = format!(
        "{}/{STAGING_FOLDER}/",
        library.root_path.trim_end_matches('/')
    );
    let folder = match staged.folder.strip_prefix(&staging) {
        Some(name) if plain_name(name) => format!("{STAGING_FOLDER}/{name}"),
        _ => {
            return refuse(format!(
                "the staged files' folder {} isn't a folder of its own in {staging}",
                staged.folder
            ));
        }
    };
    let numbers: Vec<u8> = staged.tracks.iter().map(|track| track.number).collect();
    let ripped: Vec<u8> = report
        .verification
        .tracks
        .iter()
        .map(|track| track.number)
        .collect();
    if staged.tracks.is_empty() || numbers != ripped {
        return refuse(format!(
            "the staged tracks ({numbers:?}) aren't the tracks ripped ({ripped:?})"
        ));
    }
    let mut names = HashSet::new();
    for track in &staged.tracks {
        if !plain_name(&track.file)
            || !track.file.to_lowercase().ends_with(".flac")
            || track.file.starts_with(".dsc-")
            || !names.insert(track.file.to_lowercase())
        {
            return refuse(format!(
                "track {}'s staged file {:?} isn't a FLAC file's name of its own in the folder",
                track.number, track.file
            ));
        }
        if track.hashes.audio_sha256.is_none() {
            return refuse(format!(
                "track {}'s staged file has no audio hash: it isn't FLAC",
                track.number
            ));
        }
    }
    let mut extras = Vec::with_capacity(staged.extras.len());
    for extra in &staged.extras {
        if !plain_name(&extra.file)
            || extra.file.to_lowercase().ends_with(".flac")
            || extra.file.starts_with(".dsc-")
            || !names.insert(extra.file.to_lowercase())
        {
            return refuse(format!(
                "the staged file {:?} isn't a name of its own in the folder, other than a FLAC \
                 file's",
                extra.file
            ));
        }
        extras.push(Extra {
            path: format!("{folder}/{}", extra.file),
            sha256: extra.hashes.sha256,
        });
    }
    if !extras.is_empty() {
        sqlx::query!(
            "UPDATE rips SET staged_extras = $2 WHERE id = $1",
            rip_id,
            Json(&extras) as _
        )
        .execute(&mut *tx)
        .await?;
    }
    let tracks = sqlx::query!(
        "SELECT id, position FROM tracks WHERE medium_id = $1",
        medium_id
    )
    .fetch_all(&mut *tx)
    .await?;
    for track in &staged.tracks {
        let track_id = tracks
            .iter()
            .find(|row| row.position == i16::from(track.number))
            .map(|row| row.id);
        let inserted = sqlx::query!(
            "INSERT INTO library_files
                 (media_library_id, path, kind, track_id, rip_id, size, sha256, audio_sha256,
                  audio_format)
             VALUES ($1, $2, 'track', $3, $4, $5, $6, $7, 'flac')",
            staged.media_library_id,
            format!("{folder}/{}", track.file),
            track_id,
            rip_id,
            track.hashes.size as i64,
            track.hashes.sha256.to_string(),
            track.hashes.audio_sha256.map(|sha| sha.to_string()),
        )
        .execute(&mut *tx)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error))
                if error.constraint() == Some("library_files_path") =>
            {
                return refuse(format!(
                    "{folder}/{} is a file the server already has in the Media library",
                    track.file
                ));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// A staged file that isn't a track, in a Rip's `staged_extras`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Extra {
    /// Relative to the library's root.
    path: String,
    sha256: Sha256,
}

/// One level of a path: not empty, `.` or `..`, without `/` or NUL.
pub(crate) fn plain_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

/// Where the Rip `rip_id`'s files are staged, if they are.
pub async fn staged(db: &mut PgConnection, rip_ids: &[i64]) -> sqlx::Result<Vec<(i64, Staged)>> {
    let rows = sqlx::query!(
        r#"SELECT f.rip_id AS "rip_id!", f.media_library_id, min(f.path) AS "path!",
                  count(*) AS "tracks!",
                  (SELECT max(hj.job_id) FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                   WHERE hj.rip_id = f.rip_id
                     AND j.state IN ('planned', 'queued', 'running')) AS job_id
           FROM library_files f
           WHERE f.rip_id = ANY($1) AND f.holding_id IS NULL
           GROUP BY f.rip_id, f.media_library_id"#,
        rip_ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let folder = row
                .path
                .rsplit_once('/')
                .map_or(row.path.as_str(), |(folder, _)| folder)
                .to_owned();
            (
                row.rip_id,
                Staged {
                    media_library_id: row.media_library_id,
                    folder,
                    tracks: row.tracks as u32,
                    job_id: row.job_id,
                },
            )
        })
        .collect())
}

// --- Finishing ---

/// A staged Rip, locked for planning.
struct StagedRip {
    release_id: i64,
    medium_id: i64,
    library: media_libraries::MediaLibrary,
    files: Vec<StagedFile>,
    /// The cue sheet and log beside them.
    extras: Vec<Extra>,
}

impl StagedRip {
    /// Trash the extras, then remove the staging folder: the last steps of
    /// finishing or discarding.
    fn clear_staging(&self, steps: &mut Vec<PlanStep>) {
        for extra in &self.extras {
            steps.push(PlanStep::Trash {
                path: extra.path.clone(),
                sha256: Some(extra.sha256),
            });
        }
        steps.push(PlanStep::Rmdir {
            path: parent(&self.files[0].path).to_owned(),
        });
    }
}

struct StagedFile {
    path: String,
    track_id: Option<i64>,
    sha256: Sha256,
}

/// Lock the Rip `rip_id` and its staged files in `tx` (with its library's
/// advisory lock first). `NotFound` without the Rip, `Conflict` if it has
/// no staged files or a job is finishing or discarding them already.
async fn lock_staged(tx: &mut PgConnection, rip_id: i64) -> Result<StagedRip, ApiError> {
    let not_staged = || {
        ApiError::Conflict(format!(
            "Rip {rip_id} has no staged files: they were finished or discarded already, or it \
             was never staged"
        ))
    };
    // A staged file stays in its library, so this needs no lock.
    let library_id = sqlx::query_scalar!(
        "SELECT media_library_id FROM library_files
         WHERE rip_id = $1 AND holding_id IS NULL LIMIT 1",
        rip_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(library_id) = library_id else {
        let exists = sqlx::query_scalar!("SELECT id FROM rips WHERE id = $1", rip_id)
            .fetch_optional(&mut *tx)
            .await?;
        return Err(match exists {
            Some(_) => not_staged(),
            None => ApiError::NotFound,
        });
    };
    lock_library(tx, library_id).await?;
    let rip = sqlx::query!(
        r#"SELECT d.release_id, d.medium_id, r.staged_extras AS "staged_extras: Json<Vec<Extra>>"
         FROM rips r JOIN discs d ON d.id = r.disc_id
         WHERE r.id = $1 FOR NO KEY UPDATE OF r"#,
        rip_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if let Some(job_id) = sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.rip_id = $1 AND j.state IN ('planned', 'queued', 'running')
         LIMIT 1",
        rip_id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "Job {job_id} is finishing or discarding Rip {rip_id}'s staged files already"
        )));
    }
    let rows = sqlx::query!(
        "SELECT path, track_id, sha256 FROM library_files
         WHERE rip_id = $1 AND holding_id IS NULL AND media_library_id = $2
         ORDER BY path FOR NO KEY UPDATE",
        rip_id,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.is_empty() {
        return Err(not_staged());
    }
    let mut files = Vec::with_capacity(rows.len());
    for row in rows {
        files.push(StagedFile {
            path: row.path,
            track_id: row.track_id,
            sha256: super::sha(&row.sha256)?,
        });
    }
    let library = media_libraries::get_locked(tx, library_id)
        .await?
        .ok_or_else(not_staged)?;
    if !library.root_allowed {
        return Err(ApiError::Unprocessable(format!(
            "the Agent doesn't allow Media libraries in {} now, so nothing can be written there",
            library.root_path
        )));
    }
    Ok(StagedRip {
        release_id: rip.release_id,
        medium_id: rip.medium_id,
        library,
        files,
        extras: rip.staged_extras.0,
    })
}

/// One of the Release's Holdings in the library.
struct Existing {
    id: i64,
    number: i32,
    folder: String,
    /// It has files of the Disc's Medium.
    has_medium: bool,
    /// It has files of this Rip: a finish that stopped part way.
    has_rip: bool,
    /// A job removing it hasn't ended yet.
    removing: bool,
}

/// Plan and queue the job that finishes the Rip `rip_id`'s staged files as
/// `input` says. `NotFound` without the Rip or a Holding named;
/// `Conflict` when it has no staged files, a job is on them already, a new
/// one would go where the Release has the Medium already, a job is putting
/// files of the Medium into that Holding already, or a file is in the way;
/// `Unprocessable` when a staged file isn't of a Track of the Disc's Medium
/// (the Release's tracklist doesn't match the disc), the library can't be
/// written to, or its patterns name two of the Tracks the same.
pub async fn finish(
    state: &AppState,
    rip_id: i64,
    input: FinishInput,
    created_by: Option<i64>,
) -> Result<Finishing, ApiError> {
    let db = &state.db;
    let mut tx = db.begin().await?;
    let staged = lock_staged(&mut tx, rip_id).await?;
    let library = &staged.library;
    following::refuse_change(library)?;
    let release = releases::load(&mut tx, staged.release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let medium = release
        .media
        .iter()
        .find(|medium| medium.id == staged.medium_id)
        .ok_or(ApiError::NotFound)?;
    let medium_tracks: HashSet<i64> = medium.tracks.iter().map(|track| track.id).collect();
    let mut tracks = Vec::with_capacity(staged.files.len());
    for file in &staged.files {
        match file.track_id {
            Some(track_id) if medium_tracks.contains(&track_id) => tracks.push(track_id),
            _ => {
                return Err(ApiError::Unprocessable(format!(
                    "the staged file {} isn't of a Track of the Disc's Medium: the Release's \
                     tracklist doesn't match the disc ripped",
                    file.path
                )));
            }
        }
    }

    let holdings = sqlx::query_as!(
        Existing,
        r#"SELECT h.id, h.number, h.folder,
                  EXISTS (SELECT 1 FROM library_files f JOIN tracks t ON t.id = f.track_id
                          WHERE f.holding_id = h.id AND t.medium_id = $3) AS "has_medium!",
                  EXISTS (SELECT 1 FROM library_files f
                          WHERE f.holding_id = h.id AND f.rip_id = $4) AS "has_rip!",
                  EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                          WHERE hj.holding_id = h.id AND j.kind = 'remove_holding'
                            AND j.state IN ('planned', 'queued', 'running')) AS "removing!"
           FROM holdings h WHERE h.release_id = $1 AND h.media_library_id = $2
           ORDER BY h.number, h.id
           FOR NO KEY UPDATE OF h"#,
        staged.release_id,
        library.id,
        staged.medium_id,
        rip_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    // A Holding being removed is no place for new files: `new` goes past
    // it, and can't replace into it.
    let staying: Vec<&Existing> = holdings
        .iter()
        .filter(|holding| !holding.removing)
        .collect();
    let (existing, outcome) = match input {
        FinishInput::New {} => match staying
            .iter()
            .find(|holding| holding.has_rip)
            .or_else(|| staying.iter().find(|holding| !holding.has_medium))
        {
            Some(holding) => (Some(*holding), FinishOutcome::New),
            None if staying.is_empty() => (None, FinishOutcome::New),
            None => {
                return Err(ApiError::Conflict(format!(
                    "the Release's Holding{} in this Media library {} the Disc's Medium already: \
                     replace one, or finish the Rip alongside",
                    if staying.len() == 1 { "" } else { "s" },
                    if staying.len() == 1 { "has" } else { "have" },
                )));
            }
        },
        FinishInput::Alongside {} => (None, FinishOutcome::Alongside),
        FinishInput::Replace { holding_id } => {
            let holding = holdings
                .iter()
                .find(|holding| holding.id == holding_id)
                .ok_or_else(|| ApiError::NotFound)?;
            if holding.removing {
                return Err(ApiError::Conflict(format!(
                    "Holding {holding_id} is being removed: finish the Rip as new or alongside"
                )));
            }
            (Some(holding), FinishOutcome::Replace)
        }
    };

    let naming = library.naming()?;
    let (holding_id, folder, layout) = match existing {
        Some(holding) => {
            if let Some(job_id) = sqlx::query_scalar!(
                "SELECT hj.job_id FROM holding_jobs hj
                 JOIN jobs j ON j.id = hj.job_id
                 JOIN rips r ON r.id = hj.rip_id
                 JOIN discs d ON d.id = r.disc_id
                 WHERE hj.holding_id = $1 AND d.medium_id = $2
                   AND j.state IN ('planned', 'queued', 'running')
                 LIMIT 1",
                holding.id,
                staged.medium_id
            )
            .fetch_optional(&mut *tx)
            .await?
            {
                return Err(ApiError::Conflict(format!(
                    "Job {job_id} is putting files of the Disc's Medium into Holding {} already",
                    holding.id
                )));
            }
            let layout = naming.render(
                &release,
                &library.path_variants,
                NonZeroU32::new(holding.number as u32),
            );
            (holding.id, holding.folder.clone(), layout)
        }
        None => {
            let (number, layout) = free_folder(&mut tx, library, &naming, &release).await?;
            let id = sqlx::query_scalar!(
                "INSERT INTO holdings (release_id, media_library_id, number, folder)
                 VALUES ($1, $2, $3, $4) RETURNING id",
                staged.release_id,
                library.id,
                number as i32,
                layout.folder,
            )
            .fetch_one(&mut *tx)
            .await?;
            (id, layout.folder.clone(), layout)
        }
    };

    // Where each staged file goes: the layout's path, under the Holding's
    // own folder.
    let mut targets = Vec::with_capacity(tracks.len());
    for (file, track_id) in staged.files.iter().zip(&tracks) {
        let rendered = layout
            .files
            .iter()
            .find(|rendered| rendered.track_id == *track_id)
            .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("no path for Track {track_id}")))?;
        if layout.collisions.contains(&rendered.path) {
            return Err(ApiError::Unprocessable(format!(
                "the Media library's patterns name another Track {} as well (ignoring case): \
                 change them, or the Tracks' titles",
                rendered.path
            )));
        }
        let below = rendered
            .path
            .strip_prefix(&layout.folder)
            .unwrap_or(&rendered.path);
        targets.push((file, format!("{folder}{below}")));
    }

    // What they replace: the Holding's files of the same Tracks.
    let replaced = if outcome == FinishOutcome::Replace {
        sqlx::query!(
            "SELECT path, sha256 FROM library_files
             WHERE holding_id = $1 AND kind = 'track' AND track_id = ANY($2)
             ORDER BY path FOR NO KEY UPDATE",
            holding_id,
            &tracks
        )
        .fetch_all(&mut *tx)
        .await?
    } else {
        Vec::new()
    };
    let replaced_paths: HashSet<String> = replaced
        .iter()
        .map(|file| file.path.to_lowercase())
        .collect();
    let wanted: Vec<String> = targets.iter().map(|(_, path)| path.clone()).collect();
    if let Some(taken) = sqlx::query_scalar!(
        "SELECT path FROM library_files
         WHERE media_library_id = $1 AND lower(path) = ANY(SELECT lower(p) FROM unnest($2::text[]) p)
         ORDER BY path",
        library.id,
        &wanted
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .find(|path| !replaced_paths.contains(&path.to_lowercase()))
    {
        return Err(ApiError::Conflict(format!(
            "{taken} is another file the Media library has, where a file of the Rip would go"
        )));
    }

    let mut steps = Vec::new();
    for (file, track_id) in staged.files.iter().zip(&tracks) {
        steps.push(PlanStep::TagTrack {
            path: file.path.clone(),
            sha256: Some(file.sha256),
            track_id: *track_id,
        });
    }
    for file in &replaced {
        steps.push(PlanStep::Trash {
            path: file.path.clone(),
            sha256: Some(super::sha(&file.sha256)?),
        });
    }
    for (file, target) in &targets {
        steps.push(PlanStep::Move {
            from: file.path.clone(),
            to: target.clone(),
            sha256: None,
        });
    }
    staged.clear_staging(&mut steps);
    let target_folders: HashSet<&str> = targets
        .iter()
        .flat_map(|(_, path)| left_behind::ancestors(path))
        .collect();
    let emptied: BTreeSet<&str> = replaced
        .iter()
        .map(|file| parent(&file.path))
        .filter(|folder| !target_folders.contains(folder))
        .collect();
    let steps = left_behind::clearing(steps, emptied);

    let operations = planner::plan_in(&mut tx, library, &steps).await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::FinishRip,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id, rip_id, outcome)
         VALUES ($1, $2, $3, $4, $5)",
        change.job_id,
        staged.release_id,
        holding_id,
        rip_id,
        outcome as FinishOutcome,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        rip = rip_id,
        job = change.job_id,
        holding = holding_id,
        ?outcome,
        "planned finishing a staged Rip"
    );
    queued(state, change, staged.release_id, library.id, rip_id).await?;
    Ok(Finishing {
        job_id: change.job_id,
        holding_id,
        outcome,
    })
}

/// A job just queued for a Rip's staged files: tell browsers, and the
/// Agent.
async fn queued(
    state: &AppState,
    change: jobs::Change,
    release_id: i64,
    media_library_id: i64,
    rip_id: i64,
) -> Result<(), ApiError> {
    state.events.publish(change.event());
    state.events.publish(LiveEvent::HoldingsChanged {
        release_id,
        media_library_id,
    });
    rip_changed(state, rip_id).await?;
    nudge(state, change.agent_id);
    Ok(())
}

/// The folder `path` is in ("" for one in the root).
pub(super) fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// The most Holdings of one folder a library numbers before giving up.
const NUMBER_MAX: u32 = 1000;

/// The lowest distinguishing number whose folder for `release` no Holding
/// in `library` has, or is inside or around (ignoring case), and the
/// layout with it. Called with the library's advisory lock held.
pub(crate) async fn free_folder(
    tx: &mut PgConnection,
    library: &media_libraries::MediaLibrary,
    naming: &media_libraries::naming::Naming,
    release: &releases::Release,
) -> Result<(u32, media_libraries::naming::Layout), ApiError> {
    for number in 1..=NUMBER_MAX {
        let layout = naming.render(release, &library.path_variants, NonZeroU32::new(number));
        if super::occupant(tx, library.id, &layout.folder, None)
            .await?
            .is_none()
        {
            return Ok((number, layout));
        }
    }
    Err(ApiError::Conflict(format!(
        "the Media library has {NUMBER_MAX} Holdings in folders like this one already"
    )))
}

/// Finish the Rip `rip_id` just recorded, if it can finish by itself: it is
/// Accurate or Secure, staged, and can go only one way (new). Anything else
/// waits for a User; why is logged. The finishing it planned, if it did.
pub async fn finish_staged(state: &AppState, rip_id: i64, verdict: Verdict) -> Option<Finishing> {
    finish_staged_as(state, rip_id, verdict, FinishInput::New {}).await
}

/// [`finish_staged`], as `input` says: how the User who started the Rip
/// session chose to finish it.
pub async fn finish_staged_as(
    state: &AppState,
    rip_id: i64,
    verdict: Verdict,
    input: FinishInput,
) -> Option<Finishing> {
    if !matches!(verdict, Verdict::Accurate | Verdict::Secure) {
        tracing::info!(
            rip = rip_id,
            "a Suspect Rip's staged files wait for a User to finish or discard them"
        );
        return None;
    }
    match finish(state, rip_id, input, None).await {
        Ok(finishing) => return Some(finishing),
        Err(ApiError::Conflict(why) | ApiError::Unprocessable(why)) => tracing::info!(
            rip = rip_id,
            why,
            "a staged Rip waits for a User to finish it"
        ),
        Err(error) => tracing::error!(
            rip = rip_id,
            error = &error as &dyn std::error::Error,
            "couldn't plan finishing a staged Rip; it waits for a User"
        ),
    }
    None
}

// --- Discarding ---

/// Plan and queue the job that moves the Rip `rip_id`'s staged files to the
/// library's trash, and removes their folder. Errors as for [`finish`];
/// the Rip's record stays, and can be deleted once its files are gone.
pub async fn discard(
    state: &AppState,
    rip_id: i64,
    created_by: Option<i64>,
) -> Result<i64, ApiError> {
    let db = &state.db;
    let mut tx = db.begin().await?;
    let staged = lock_staged(&mut tx, rip_id).await?;
    let library = &staged.library;
    let mut steps: Vec<PlanStep> = staged
        .files
        .iter()
        .map(|file| PlanStep::Trash {
            path: file.path.clone(),
            sha256: Some(file.sha256),
        })
        .collect();
    staged.clear_staging(&mut steps);
    let operations = planner::plan_in(&mut tx, library, &steps).await?;
    let change = jobs::create_in(
        &mut tx,
        NewJob {
            kind: JobKind::DiscardRip,
            agent_id: library.agent_id,
            media_library_id: library.id,
            root_path: library.root_path.clone(),
            operations,
            created_by,
        },
        true,
    )
    .await?;
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, rip_id) VALUES ($1, $2, $3)",
        change.job_id,
        staged.release_id,
        rip_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        rip = rip_id,
        job = change.job_id,
        "planned discarding a staged Rip"
    );
    queued(state, change, staged.release_id, library.id, rip_id).await?;
    Ok(change.job_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_folders() {
        assert!(plain_name("01.flac"));
        assert!(!plain_name(""));
        assert!(!plain_name(".."));
        assert!(!plain_name("a/b"));
        assert_eq!(parent("a/b/c.flac"), "a/b");
        assert_eq!(parent("c.flac"), "");
    }

    #[test]
    fn how_to_finish_is_read_from_json() {
        let read = |value: serde_json::Value| serde_json::from_value::<FinishInput>(value);
        assert_eq!(
            read(serde_json::json!({"outcome": "new"})).unwrap(),
            FinishInput::New {}
        );
        assert_eq!(
            read(serde_json::json!({"outcome": "replace", "holding_id": 4})).unwrap(),
            FinishInput::Replace { holding_id: 4 }
        );
        assert!(read(serde_json::json!({"outcome": "replace"})).is_err());
        assert!(read(serde_json::json!({"outcome": "new", "holding_id": 4})).is_err());
    }
}
