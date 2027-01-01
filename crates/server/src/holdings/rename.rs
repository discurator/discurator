//! A Holding's paths, against where its library's patterns name its files
//! now.
//!
//! Files aren't moved when what names them changes (the Release's titles,
//! its Artists, the library's patterns or path Variant preferences): the
//! Holding's `paths_out_of_date` says so instead ([`wanted`], worked out
//! whenever a Holding is read), and [`rename`] moves them on request. It
//! plans one `holding_rename` job, queued at once: a `move` of every file
//! whose path is another now (a track to the path the patterns give its
//! Track, the cover sidecar and anything else to the same place under the
//! new folder), and an `rmdir` of each folder that leaves, which is kept if
//! anything is still in it (and says what: anything left behind,
//! `bulk::left_behind`). The Holding takes its new folder as the job is
//! planned, which reserves it, as finishing a Rip into a new Holding does;
//! files' rows follow the moves as the job ends (`files::apply`), so one
//! that stops part way leaves the rest out of date, to rename again.

use std::num::NonZeroU32;

use super::{LibraryFileKind, lock_library, verify::queued};
use crate::{
    AppState,
    bulk::left_behind::{self, LeftBehindChoice, OwnMove},
    error::ApiError,
    following,
    jobs::{
        self, JobKind, NewJob,
        planner::{self, PlanStep},
    },
    media_libraries::{MediaLibrary, naming::Naming},
    releases::{self, Release},
};

/// A file of a Holding, as its row has it.
pub(super) struct Placed<'a> {
    pub path: &'a str,
    pub kind: LibraryFileKind,
    pub track_id: Option<i64>,
}

/// Where a Holding's files go now.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Wanted {
    /// The folder the patterns name now.
    pub folder: String,
    /// Each file whose path is another now: its index in the files, and
    /// where it goes.
    pub moves: Vec<(usize, String)>,
}

impl Wanted {
    pub fn out_of_date(&self, folder: &str) -> bool {
        self.folder != folder || !self.moves.is_empty()
    }
}

/// Where the files of a Holding numbered `number` with the folder `folder`
/// go now: a track to the path `naming` gives its Track (with the
/// extension it has), anything else in
/// the folder to the same place under the new one. A Track the Release no
/// longer has keeps its file's path. `Err` with a path two Tracks are both
/// named, ignoring case.
pub(super) fn wanted(
    naming: &Naming,
    library: &MediaLibrary,
    release: &Release,
    number: u32,
    folder: &str,
    files: &[Placed],
) -> Result<Wanted, String> {
    let layout = naming.render(release, &library.path_variants, NonZeroU32::new(number));
    let below = format!("{folder}/");
    let mut moves = Vec::new();
    for (index, file) in files.iter().enumerate() {
        let target = match (file.kind, file.track_id) {
            (LibraryFileKind::Track, Some(track_id)) => {
                match layout
                    .files
                    .iter()
                    .find(|rendered| rendered.track_id == track_id)
                {
                    Some(rendered) => {
                        if layout.collisions.contains(&rendered.path) {
                            return Err(rendered.path.clone());
                        }
                        with_own_extension(&rendered.path, file.path)
                    }
                    None => continue,
                }
            }
            _ => match file.path.strip_prefix(&below) {
                Some(rest) => format!("{}/{rest}", layout.folder),
                None => continue,
            },
        };
        if target != file.path {
            moves.push((index, target));
        }
    }
    Ok(Wanted {
        folder: layout.folder,
        moves,
    })
}

/// `rendered` (the patterns' path for a Track, named `.flac`) with the
/// extension `path` has: a Holding's files keep their format, so an MP3
/// stays `.mp3` (#500).
pub(crate) fn with_own_extension(rendered: &str, path: &str) -> String {
    let stem = rendered
        .strip_suffix(&format!(".{}", crate::media_libraries::naming::EXTENSION))
        .unwrap_or(rendered);
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((before, extension)) if !before.is_empty() && !extension.is_empty() => {
            format!("{stem}.{extension}")
        }
        _ => stem.to_owned(),
    }
}

/// What renaming a Holding does: where its folder goes, and its own files'
/// moves.
#[derive(Debug, Clone)]
pub(crate) struct Prepared {
    pub release_id: i64,
    /// The distinguishing number its folder is rendered with.
    pub number: u32,
    /// Its folder now.
    pub old_folder: String,
    /// The folder the patterns name now.
    pub new_folder: String,
    /// Each of its files whose path is another now.
    pub moves: Vec<OwnMove>,
    /// Its files that stay where they are.
    pub staying: Vec<String>,
}

/// How the 409 for a new folder another Holding has starts.
pub(crate) const OCCUPIED: &str = "another Holding in the Media library is in";

/// Work out renaming the Holding `holding_id` in `library`, in `tx`, which
/// holds the library's lock: its row is locked until `tx` ends. Its folder
/// is rendered with `number`, or the number it has. `NotFound` for no such
/// Holding; 409 when its paths are up to date, or another Holding in the
/// library has the new folder (or one inside or around it: [`OCCUPIED`]);
/// 422 when the patterns name two of its Tracks alike.
pub(crate) async fn prepare(
    tx: &mut sqlx::PgConnection,
    library: &MediaLibrary,
    naming: &Naming,
    holding_id: i64,
    number: Option<u32>,
) -> Result<Prepared, ApiError> {
    let (prepared, occupant) = prepare_with(tx, library, naming, holding_id, number).await?;
    match occupant {
        Some(Occupant { folder, .. }) => Err(ApiError::Conflict(format!(
            "{OCCUPIED} {folder}, where this one's files would go ({}): rename that one \
             first, or change what names them",
            prepared.new_folder
        ))),
        None => Ok(prepared),
    }
}

/// Another Holding in the folder a rename's files would go to, or one
/// inside or around it.
#[derive(Debug, Clone)]
pub(crate) struct Occupant {
    pub holding_id: i64,
    pub folder: String,
}

/// [`prepare`], with the Holding in the new folder, if any, rather than a
/// 409 for it.
pub(crate) async fn prepare_with(
    tx: &mut sqlx::PgConnection,
    library: &MediaLibrary,
    naming: &Naming,
    holding_id: i64,
    number: Option<u32>,
) -> Result<(Prepared, Option<Occupant>), ApiError> {
    let holding = sqlx::query!(
        "SELECT release_id, number, folder FROM holdings
         WHERE id = $1 AND media_library_id = $2 FOR NO KEY UPDATE",
        holding_id,
        library.id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let release = releases::load(tx, holding.release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rows = sqlx::query!(
        r#"SELECT path, kind AS "kind: LibraryFileKind", track_id, sha256
           FROM library_files WHERE holding_id = $1 ORDER BY path"#,
        holding_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let files: Vec<Placed> = rows
        .iter()
        .map(|row| Placed {
            path: &row.path,
            kind: row.kind,
            track_id: row.track_id,
        })
        .collect();
    let number = number.unwrap_or(holding.number as u32);
    let wanted =
        wanted(naming, library, &release, number, &holding.folder, &files).map_err(|path| {
            ApiError::Unprocessable(format!(
                "the Media library's patterns name another Track {path} as well (ignoring case): \
                 change them, or the Tracks' titles"
            ))
        })?;
    if !wanted.out_of_date(&holding.folder) && number == holding.number as u32 {
        return Err(ApiError::Conflict(
            "the Holding's paths are as the Media library's patterns name them already".to_owned(),
        ));
    }
    let occupant = if wanted.folder == holding.folder {
        None
    } else {
        super::occupant(tx, library.id, &wanted.folder, Some(holding_id))
            .await?
            .map(|(holding_id, folder)| Occupant { holding_id, folder })
    };
    let mut moving = vec![false; rows.len()];
    let mut moves = Vec::with_capacity(wanted.moves.len());
    for (index, to) in &wanted.moves {
        let row = &rows[*index];
        moving[*index] = true;
        moves.push(OwnMove {
            from: row.path.clone(),
            to: to.clone(),
            sha256: super::sha(&row.sha256)?,
        });
    }
    let staying = rows
        .iter()
        .zip(&moving)
        .filter(|(_, moving)| !**moving)
        .map(|(row, _)| row.path.clone())
        .collect();
    Ok((
        Prepared {
            release_id: holding.release_id,
            number,
            old_folder: holding.folder,
            new_folder: wanted.folder,
            moves,
            staying,
        },
        occupant,
    ))
}

/// The steps that rename the Holding `holding_id` as `prepared` says,
/// leaving anything else in its folder where it is.
pub(crate) fn steps(holding_id: i64, prepared: &Prepared) -> Vec<PlanStep> {
    let staying: Vec<&str> = prepared.staying.iter().map(String::as_str).collect();
    let (steps, _) = left_behind::plan(
        &prepared.old_folder,
        &prepared.new_folder,
        &prepared.moves,
        &staying,
        &[],
        LeftBehindChoice::Leave,
        &temporary(holding_id),
    );
    steps
}

/// Where a rename of the Holding `holding_id` puts files whose paths
/// change only in case on their way, so that a filesystem that ignores
/// case renames them too (`left_behind::plan`).
pub(crate) fn temporary(holding_id: i64) -> String {
    format!("{}/{holding_id}", left_behind::RENAMING_FOLDER)
}

/// Plan the `holding_rename` job of `steps` for the Holding `holding_id`
/// as `prepared` says, queued, in `tx`, and give the Holding its new
/// folder, which reserves it. 409 when the planner refuses the steps.
pub(crate) async fn start(
    tx: &mut sqlx::PgConnection,
    library: &MediaLibrary,
    holding_id: i64,
    prepared: &Prepared,
    steps: &[PlanStep],
    created_by: Option<i64>,
) -> Result<jobs::Change, ApiError> {
    let operations = planner::plan_in(tx, library, steps)
        .await
        .map_err(|error| match error {
            ApiError::BadRequest(why) => ApiError::Conflict(format!(
                "the files can't be moved where the patterns name them: {why}"
            )),
            error => error,
        })?;
    sqlx::query!(
        "UPDATE holdings SET folder = $2, number = $3, updated_at = now() WHERE id = $1",
        holding_id,
        prepared.new_folder,
        prepared.number as i32,
    )
    .execute(&mut *tx)
    .await?;
    let change = jobs::create_in(
        tx,
        NewJob {
            kind: JobKind::HoldingRename,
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
        "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        change.job_id,
        prepared.release_id,
        holding_id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(change)
}

/// Plan and queue moving the Holding `holding_id`'s files where the
/// library's patterns name them now, leaving anything else in its folder
/// where it is (a bulk job chooses otherwise, after a survey: `bulk`). Its
/// id. `NotFound` for no such Holding; 409 when its paths are up to date,
/// a job on its files hasn't ended, or another Holding in the library has
/// the new folder (or one inside or around it); 422 when the patterns name
/// two of its Tracks alike, or the library's Agent doesn't allow its root.
pub async fn rename(
    state: &AppState,
    holding_id: i64,
    created_by: Option<i64>,
) -> Result<i64, ApiError> {
    let (_, library) = super::verify::holding_and_library(state, holding_id).await?;
    following::refuse_change(&library)?;
    let naming = library.naming()?;
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library.id).await?;
    super::verify::refuse_while_pending(&mut tx, holding_id).await?;
    let prepared = prepare(&mut tx, &library, &naming, holding_id, None).await?;
    let change = start(
        &mut tx,
        &library,
        holding_id,
        &prepared,
        &steps(holding_id, &prepared),
        created_by,
    )
    .await?;
    tx.commit().await?;
    tracing::info!(
        holding = holding_id,
        job = change.job_id,
        folder = prepared.new_folder,
        "planned renaming a Holding's files"
    );
    queued(state, change, prepared.release_id);
    Ok(change.job_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_keeps_its_own_extension() {
        let rendered = "A/1999 - B/01 - C.flac";
        assert_eq!(
            with_own_extension(rendered, "x/old name.mp3"),
            "A/1999 - B/01 - C.mp3"
        );
        assert_eq!(
            with_own_extension(rendered, "x/01.m4a"),
            "A/1999 - B/01 - C.m4a"
        );
        assert_eq!(with_own_extension(rendered, "x/01.flac"), rendered);
        assert_eq!(
            with_own_extension(rendered, "x/no extension"),
            "A/1999 - B/01 - C"
        );
        assert_eq!(
            with_own_extension(rendered, "x/.hidden"),
            "A/1999 - B/01 - C"
        );
    }
}
