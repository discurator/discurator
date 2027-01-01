//! The planner: turning what should happen in a Media library into the
//! exact operations its Agent carries out (ADR 0006).
//!
//! A plan is built from [`PlanStep`]s, each a file operation with its paths
//! relative to the library's root. The planner
//!
//! - refuses a library whose root its Agent doesn't allow
//!   (`root_allowed == false`): nothing may be written there;
//! - checks every path: relative, without `.` or `..` levels or empty
//!   ones, and outside the library's trash folder ([`TRASH_FOLDER`]), which
//!   only `trash` steps reach, and `remove` steps, which reach nothing
//!   else: a `remove` names something inside the trash (not the trash
//!   itself), and is the one step that deletes;
//! - joins each to the root, so the operations name absolute paths;
//! - follows what the plan does to the tree, so that it can say what each
//!   operation must find there ([`Expect`]): a file the plan doesn't write
//!   itself must come with the SHA-256 the server last saw it with, a file
//!   it does write is expected as the operation that wrote it left it
//!   ([`Expect::WrittenBy`]), and a path that the plan has already put
//!   something at can't be written to as if it were free;
//! - adds a `mkdir` before the first file it puts in a folder it hasn't
//!   made, since the Agent never makes folders on its own;
//! - turns `tag_track` steps into `write_tags` with the catalogue's values
//!   ([`super::tags`]);
//! - refuses `embed_cover` in a library that doesn't embed front covers
//!   (`embed_front_cover` off): such a library gets its cover as a sidecar
//!   only.
//!
//! How big a plan may be is checked where every job is made,
//! [`super::create`]: the size of its operations, not of the steps, since a
//! `tag_track` step brings its values from the catalogue.
//!
//! The plan is stored as the job, and what the Agent is sent is the stored
//! plan: a dry run is the job before it is executed, so it is exactly what
//! would run.

use std::collections::HashMap;

use chrono::Utc;
use discurator_protocol::{
    AudioFormat, Expect, FileContent, FileToRead, Operation, Sha256, VorbisComment,
};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use sqlx::{PgConnection, PgPool, Postgres, pool::PoolConnection};
use utoipa::ToSchema;

use crate::{error::ApiError, media_libraries::MediaLibrary, releases};

pub use discurator_protocol::jobs::TRASH_FOLDER;

/// One file operation to plan, its paths relative to the library's root.
/// `sha256` is the content of the file the step reads, as the server last
/// saw it: needed unless an earlier step of the same plan put the file
/// there, and then left out.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanStep {
    /// Make a folder, and any missing above it.
    Mkdir {
        #[schema(example = "Utada Hikaru/1999 - First Love")]
        path: String,
    },
    /// Move a file to where nothing is.
    Move {
        from: String,
        to: String,
        #[serde(default)]
        sha256: Option<Sha256>,
    },
    /// Rewrite a FLAC file's Vorbis comments: those named in `set` or
    /// `remove` are replaced by `set`, the rest kept.
    WriteTags {
        path: String,
        #[serde(default)]
        sha256: Option<Sha256>,
        #[serde(default)]
        set: Vec<VorbisComment>,
        #[serde(default)]
        remove: Vec<String>,
    },
    /// Write a Track's tags from the catalogue, in the forms the library's
    /// tag Variant preferences pick.
    TagTrack {
        path: String,
        #[serde(default)]
        sha256: Option<Sha256>,
        track_id: i64,
    },
    /// Embed a front cover in a FLAC file.
    EmbedCover {
        path: String,
        #[serde(default)]
        sha256: Option<Sha256>,
        image: FileContent,
        /// `image/jpeg` or `image/png`.
        mime_type: String,
    },
    /// Write a file that isn't audio (a cover, a cue sheet, a log). With
    /// `sha256`, it replaces the file there; without, nothing may be there
    /// (unless an earlier step put it there).
    WriteSidecar {
        path: String,
        content: FileContent,
        #[serde(default)]
        sha256: Option<Sha256>,
    },
    /// Move a file into the library's trash.
    Trash {
        path: String,
        #[serde(default)]
        sha256: Option<Sha256>,
    },
    /// Remove a folder if it is empty.
    Rmdir { path: String },
    /// Say what is at a path, touching nothing: its hashes, or that no file
    /// is there.
    Hash { path: String },
    /// List everything under a folder, touching nothing, but the files
    /// `known` (paths relative to the root, as `path` is): what a move of
    /// the folder would leave behind.
    Survey {
        path: String,
        #[serde(default)]
        known: Vec<String>,
    },
    /// Measure the loudness of FLAC files that are one album, for
    /// ReplayGain, touching nothing.
    MeasureLoudness { files: Vec<PlanFile> },
    /// Delete what is at `path` in the library's trash
    /// (`.discurator-trash/<…>`, not the trash itself), with everything in
    /// it. The one step that deletes, and only there.
    Remove { path: String },
}

/// A file a step reads, and its content as the server last saw it (left
/// out if an earlier step put it there).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PlanFile {
    pub path: String,
    #[serde(default)]
    pub sha256: Option<Sha256>,
}

/// What the plan has done to a path, as far as it knows.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Known {
    /// A file, as this says.
    File(Expect),
    /// A folder.
    Folder,
    /// Nothing: the plan moved or trashed what was there.
    Nothing,
}

/// A plan being built for one library.
struct Planner<'a> {
    library: &'a MediaLibrary,
    operations: Vec<Operation>,
    /// By path relative to the root. A path missing is one the plan hasn't
    /// touched, which the Agent checks for itself.
    known: HashMap<String, Known>,
    /// This plan's folder in the trash, relative to the root.
    trash: String,
    releases: HashMap<i64, releases::Release>,
    /// Whether the library's Agent writes the tags lofty has no key for in
    /// MP3 and M4A (#917), asked once, when a step first needs it.
    picard_extras: Option<bool>,
}

/// Where the planner reads the catalogue from (`tag_track` steps), taken
/// only when a step needs it: a connection from a pool, or the connection of
/// a transaction the caller holds, so it never needs a second one meanwhile.
enum Catalogue<'a> {
    Pool(&'a PgPool, Option<PoolConnection<Postgres>>),
    Connection(&'a mut PgConnection),
}

impl Catalogue<'_> {
    async fn connection(&mut self) -> sqlx::Result<&mut PgConnection> {
        match self {
            Self::Pool(pool, connection) => {
                if connection.is_none() {
                    *connection = Some(pool.acquire().await?);
                }
                Ok(&mut **connection.as_mut().expect("acquired"))
            }
            Self::Connection(connection) => Ok(connection),
        }
    }
}

/// The operations `steps` come to in `library`, in order. A 400 for a step
/// that can't be planned (saying which), a 422 for a library whose root its
/// Agent doesn't allow.
pub async fn plan(
    db: &PgPool,
    library: &MediaLibrary,
    steps: &[PlanStep],
) -> Result<Vec<Operation>, ApiError> {
    plan_from(Catalogue::Pool(db, None), library, steps).await
}

/// [`plan`], reading the catalogue in the transaction the caller holds.
pub async fn plan_in(
    tx: &mut PgConnection,
    library: &MediaLibrary,
    steps: &[PlanStep],
) -> Result<Vec<Operation>, ApiError> {
    plan_from(Catalogue::Connection(tx), library, steps).await
}

async fn plan_from(
    mut db: Catalogue<'_>,
    library: &MediaLibrary,
    steps: &[PlanStep],
) -> Result<Vec<Operation>, ApiError> {
    if !library.root_allowed {
        return Err(ApiError::Unprocessable(format!(
            "the Agent doesn't allow Media libraries in {}, so nothing can be written there",
            library.root_path
        )));
    }
    if steps.is_empty() {
        return Err(ApiError::BadRequest(
            "a plan needs at least one step".to_owned(),
        ));
    }
    // Each step is at least one operation; refused before any is planned.
    if steps.len() > super::OPERATIONS_MAX {
        return Err(ApiError::BadRequest(format!(
            "a plan can have at most {} operations, so at most as many steps",
            super::OPERATIONS_MAX
        )));
    }
    let mut planner = Planner {
        library,
        operations: Vec::with_capacity(steps.len()),
        known: HashMap::new(),
        trash: format!("{TRASH_FOLDER}/{}", Utc::now().format("%Y-%m-%dT%H-%M-%SZ")),
        releases: HashMap::new(),
        picard_extras: None,
    };
    for (index, step) in steps.iter().enumerate() {
        planner
            .step(&mut db, step)
            .await
            .map_err(|error| match error {
                Refusal::PlanStep(why) => ApiError::BadRequest(format!("step {index}: {why}")),
                Refusal::Api(error) => error,
            })?;
    }
    Ok(planner.operations)
}

/// Why a step can't be planned.
enum Refusal {
    /// Something about the step, for a 400.
    PlanStep(String),
    /// Anything else.
    Api(ApiError),
}

impl From<String> for Refusal {
    fn from(why: String) -> Self {
        Self::PlanStep(why)
    }
}

impl From<sqlx::Error> for Refusal {
    fn from(error: sqlx::Error) -> Self {
        Self::Api(error.into())
    }
}

impl Planner<'_> {
    async fn step(&mut self, db: &mut Catalogue<'_>, step: &PlanStep) -> Result<(), Refusal> {
        match step {
            PlanStep::Mkdir { path } => {
                let path = relative(path)?;
                if let Some(Known::File(_)) = self.known.get(&path) {
                    return Err(format!("the plan has put a file at {path} by then").into());
                }
                self.folder(&path);
            }
            PlanStep::Move { from, to, sha256 } => {
                let (from, to) = (relative(from)?, relative(to)?);
                if from == to {
                    return Err(format!("{from} can't be moved to itself").into());
                }
                let expect = self.file(&from, *sha256)?;
                self.free(&to)?;
                self.folder_of(&to)?;
                self.operations.push(Operation::Move {
                    from: self.absolute(&from),
                    to: self.absolute(&to),
                    expect: expect.clone(),
                });
                self.known.insert(from, Known::Nothing);
                self.known.insert(to, Known::File(expect));
            }
            PlanStep::WriteTags {
                path,
                sha256,
                set,
                remove,
            } => {
                let path = relative(path)?;
                self.write_tags(path, *sha256, set.clone(), remove.clone())?;
            }
            PlanStep::TagTrack {
                path,
                sha256,
                track_id,
            } => {
                let path = relative(path)?;
                let tags = self.track_tags(db, *track_id).await?;
                let format = self.format_of(db, &path).await?;
                let extras = self.picard_extras(db).await?;
                let (set, remove) = super::tags::for_format(tags, format, extras);
                self.write_tags(path, *sha256, set, remove)?;
            }
            PlanStep::EmbedCover {
                path,
                sha256,
                image,
                mime_type,
            } => {
                let path = relative(path)?;
                if !self.library.embed_front_cover {
                    return Err(format!(
                        "the Media library doesn't embed front covers, so {path} can't have one: \
                         write the cover as a sidecar instead"
                    )
                    .into());
                }
                if !matches!(mime_type.as_str(), "image/jpeg" | "image/png") {
                    return Err(
                        format!("a cover is image/jpeg or image/png, not {mime_type}").into(),
                    );
                }
                if image.bytes().is_empty() {
                    return Err("the image is empty".to_owned().into());
                }
                let expect = self.file(&path, *sha256)?;
                self.wrote(
                    path.clone(),
                    Operation::EmbedCover {
                        path: self.absolute(&path),
                        expect,
                        image: image.clone(),
                        mime_type: mime_type.clone(),
                    },
                );
            }
            PlanStep::WriteSidecar {
                path,
                content,
                sha256,
            } => {
                let path = relative(path)?;
                let replaces = match (self.known.get(&path), sha256) {
                    (Some(Known::File(expect)), None) => Some(expect.clone()),
                    (Some(Known::File(_)), Some(_)) | (None, Some(_)) => {
                        Some(self.file(&path, *sha256)?)
                    }
                    (Some(Known::Folder), _) => {
                        return Err(format!("{path} is a folder by then").into());
                    }
                    (Some(Known::Nothing), Some(_)) => {
                        return Err(format!(
                            "the plan has moved {path} away by then, so it has no SHA-256"
                        )
                        .into());
                    }
                    (Some(Known::Nothing) | None, None) => None,
                };
                self.folder_of(&path)?;
                self.operations.push(Operation::WriteSidecar {
                    path: self.absolute(&path),
                    content: content.clone(),
                    replaces,
                });
                let written = Sha256(sha2::Sha256::digest(content.bytes()).into());
                self.known
                    .insert(path, Known::File(Expect::Sha256(written)));
            }
            PlanStep::Trash { path, sha256 } => {
                let path = relative(path)?;
                let expect = self.file(&path, *sha256)?;
                let to = format!("{}/{path}", self.trash);
                self.free(&to)?;
                self.folder_of(&to)?;
                self.operations.push(Operation::Trash {
                    path: self.absolute(&path),
                    to: self.absolute(&to),
                    expect: expect.clone(),
                });
                self.known.insert(path, Known::Nothing);
                self.known.insert(to, Known::File(expect));
            }
            PlanStep::Rmdir { path } => {
                let path = relative(path)?;
                if let Some(Known::File(_)) = self.known.get(&path) {
                    return Err(format!("{path} is a file by then").into());
                }
                self.operations.push(Operation::Rmdir {
                    path: self.absolute(&path),
                });
                // Kept if it isn't empty, so it may or may not be there.
                self.known.remove(&path);
            }
            PlanStep::Hash { path } => {
                let path = relative(path)?;
                self.operations.push(Operation::Hash {
                    path: self.absolute(&path),
                });
            }
            PlanStep::Survey { path, known } => {
                let path = relative(path)?;
                let known = known
                    .iter()
                    .map(|known| relative(known).map(|known| self.absolute(&known)))
                    .collect::<Result<_, _>>()?;
                self.operations.push(Operation::Survey {
                    path: self.absolute(&path),
                    known,
                });
            }
            PlanStep::MeasureLoudness { files } => {
                if files.is_empty() {
                    return Err("there are no files to measure".to_owned().into());
                }
                let mut read = Vec::with_capacity(files.len());
                for file in files {
                    let path = relative(&file.path)?;
                    let expect = self.file(&path, file.sha256)?;
                    read.push(FileToRead {
                        path: self.absolute(&path),
                        expect,
                    });
                }
                self.operations
                    .push(Operation::MeasureLoudness { files: read });
            }
            PlanStep::Remove { path } => {
                let path = in_trash(path)?;
                self.operations.push(Operation::Remove {
                    path: self.absolute(&path),
                });
                let below = format!("{path}/");
                for (known, what) in &mut self.known {
                    if *known == path || known.starts_with(&below) {
                        *what = Known::Nothing;
                    }
                }
                self.known.insert(path, Known::Nothing);
            }
        }
        Ok(())
    }

    fn write_tags(
        &mut self,
        path: String,
        sha256: Option<Sha256>,
        set: Vec<VorbisComment>,
        remove: Vec<String>,
    ) -> Result<(), Refusal> {
        if let Some(bad) = set
            .iter()
            .map(|comment| comment.name.as_str())
            .chain(remove.iter().map(String::as_str))
            .find(|name| !VorbisComment::valid_name(name))
        {
            return Err(format!(
                "{bad:?} can't be a Vorbis comment's name: it is printable ASCII without `=`"
            )
            .into());
        }
        let expect = self.file(&path, sha256)?;
        self.wrote(
            path.clone(),
            Operation::WriteTags {
                path: self.absolute(&path),
                expect,
                set,
                remove,
            },
        );
        Ok(())
    }

    /// The format of the file at `path`, as the Agent last reported it, or
    /// else as its extension says.
    /// Whether the library's Agent has [`super::tags::FEATURE_PICARD_EXTRA_TAGS`].
    async fn picard_extras(&mut self, db: &mut Catalogue<'_>) -> Result<bool, Refusal> {
        if let Some(known) = self.picard_extras {
            return Ok(known);
        }
        let db = db.connection().await?;
        let has = crate::agents::has_feature(
            &mut *db,
            self.library.agent_id,
            super::tags::FEATURE_PICARD_EXTRA_TAGS,
        )
        .await?;
        self.picard_extras = Some(has);
        Ok(has)
    }

    async fn format_of(
        &mut self,
        db: &mut Catalogue<'_>,
        path: &str,
    ) -> Result<Option<AudioFormat>, Refusal> {
        let db = db.connection().await?;
        let reported = sqlx::query_scalar!(
            "SELECT audio_format FROM library_files WHERE media_library_id = $1 AND path = $2",
            self.library.id,
            path
        )
        .fetch_optional(&mut *db)
        .await?
        .flatten();
        Ok(reported
            .as_deref()
            .and_then(crate::holdings::format_of)
            .or_else(|| super::tags::format_of_path(path)))
    }

    /// The comments for the Track `track_id`, in the library's forms.
    async fn track_tags(
        &mut self,
        db: &mut Catalogue<'_>,
        track_id: i64,
    ) -> Result<(Vec<VorbisComment>, Vec<String>), Refusal> {
        let db = db.connection().await?;
        let release_id = sqlx::query_scalar!(
            "SELECT m.release_id FROM tracks t JOIN media m ON m.id = t.medium_id WHERE t.id = $1",
            track_id
        )
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| format!("there is no Track {track_id}"))?;
        let release = match self.releases.entry(release_id) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => entry.insert(
                releases::load(db, release_id)
                    .await?
                    .ok_or_else(|| format!("there is no Track {track_id}"))?,
            ),
        };
        let release = &*release;
        let (medium, track) = release
            .media
            .iter()
            .find_map(|medium| {
                medium
                    .tracks
                    .iter()
                    .find(|track| track.id == track_id)
                    .map(|track| (medium, track))
            })
            .ok_or_else(|| format!("there is no Track {track_id}"))?;
        Ok(super::tags::for_track(
            release,
            medium,
            track,
            &self.library.tag_variants,
        ))
    }

    /// An operation that rewrites the file at `path` in place.
    fn wrote(&mut self, path: String, operation: Operation) {
        let index = self.operations.len() as u32;
        self.operations.push(operation);
        self.known
            .insert(path, Known::File(Expect::WrittenBy(index)));
    }

    /// What the file at `path` must be when a step reads it: as the plan
    /// left it, or else what `sha256` says.
    fn file(&self, path: &str, sha256: Option<Sha256>) -> Result<Expect, String> {
        match (self.known.get(path), sha256) {
            (Some(Known::File(expect)), None) => Ok(expect.clone()),
            (Some(Known::File(expect @ Expect::Sha256(known))), Some(given)) => {
                if *known == given {
                    Ok(expect.clone())
                } else {
                    Err(format!(
                        "the plan has put a file with SHA-256 {known} at {path} by then, not {given}"
                    ))
                }
            }
            (Some(Known::File(Expect::WrittenBy(index))), Some(_)) => Err(format!(
                "operation {index} of the plan rewrites {path}, so its SHA-256 isn't known yet: \
                 leave it out"
            )),
            (Some(Known::Folder), _) => Err(format!("{path} is a folder by then")),
            (Some(Known::Nothing), _) => Err(format!("the plan has moved {path} away by then")),
            (None, Some(given)) => Ok(Expect::Sha256(given)),
            (None, None) => Err(format!(
                "sha256 is needed for {path}: the file the server last saw there"
            )),
        }
    }

    /// `path` must be free, as far as the plan knows.
    fn free(&self, path: &str) -> Result<(), String> {
        match self.known.get(path) {
            Some(Known::File(_)) => Err(format!("the plan has put a file at {path} by then")),
            Some(Known::Folder) => Err(format!("{path} is a folder by then")),
            Some(Known::Nothing) | None => Ok(()),
        }
    }

    /// Make sure the folder `path` goes in is there: a `mkdir` for it unless
    /// the plan already made it. The root is always there.
    fn folder_of(&mut self, path: &str) -> Result<(), String> {
        let Some((folder, _)) = path.rsplit_once('/') else {
            return Ok(());
        };
        match self.known.get(folder) {
            Some(Known::Folder) => Ok(()),
            Some(Known::File(_)) => Err(format!("the plan has put a file at {folder} by then")),
            Some(Known::Nothing) | None => {
                self.folder(folder);
                Ok(())
            }
        }
    }

    /// A `mkdir` for `path`, which makes every folder above it too.
    fn folder(&mut self, path: &str) {
        self.operations.push(Operation::Mkdir {
            path: self.absolute(path),
        });
        let mut level = path;
        loop {
            self.known.insert(level.to_owned(), Known::Folder);
            match level.rsplit_once('/') {
                Some((parent, _)) => level = parent,
                None => break,
            }
        }
    }

    /// `path` (relative, checked) under the library's root.
    fn absolute(&self, path: &str) -> String {
        let root = self.library.root_path.trim_end_matches('/');
        format!("{root}/{path}")
    }
}

/// `path` if it is a path relative to the root: levels separated by `/`,
/// none empty, `.` or `..`, and not in the trash.
fn relative(path: &str) -> Result<String, String> {
    let path = plain(path)?;
    if path.split('/').next() == Some(TRASH_FOLDER) {
        return Err(format!(
            "{path} is in the Media library's trash, which only trash and remove steps reach"
        ));
    }
    Ok(path)
}

/// `path` if it is a path relative to the root inside the library's trash,
/// below the trash itself: what a `remove` step may name.
fn in_trash(path: &str) -> Result<String, String> {
    let path = plain(path)?;
    match path.split_once('/') {
        Some((TRASH_FOLDER, _)) => Ok(path),
        _ if path == TRASH_FOLDER => Err(format!(
            "{path} is the trash itself: remove what is inside it"
        )),
        _ => Err(format!(
            "{path} isn't in the Media library's trash ({TRASH_FOLDER}/…), the only place a remove \
             step reaches"
        )),
    }
}

/// `path` if it is a path relative to the root: levels separated by `/`,
/// none empty, `.` or `..`.
fn plain(path: &str) -> Result<String, String> {
    if path.is_empty() {
        return Err("a path can't be empty".to_owned());
    }
    if path.starts_with('/') {
        return Err(format!(
            "{path} is relative to the Media library's root, so it can't start with /"
        ));
    }
    for level in path.split('/') {
        match level {
            "" => {
                return Err(format!(
                    "{path} has an empty level (`//` or a trailing `/`)"
                ));
            }
            "." | ".." => return Err(format!("{path} can't have `.` or `..` levels")),
            _ if level.contains('\0') => return Err(format!("{path:?} has a NUL in it")),
            _ => {}
        }
    }
    Ok(path.to_owned())
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::text::Preferences;

    fn library(root_allowed: bool) -> MediaLibrary {
        MediaLibrary {
            root_allowed,
            ..embedding(true)
        }
    }

    fn embedding(embed_front_cover: bool) -> MediaLibrary {
        MediaLibrary {
            id: 1,
            name: "Lossless".to_owned(),
            agent_id: 2,
            root_path: "/srv/music".to_owned(),
            root_allowed: true,
            folder_pattern: String::new(),
            medium_pattern: String::new(),
            track_pattern: String::new(),
            path_variants: Preferences::default(),
            tag_variants: Preferences::default(),
            embed_front_cover,
            write_cover_sidecar: true,
            holding_count: 0,
            holdings_size: 0,
            unwritable_holding_count: 0,
            last_scan: None,
            trash_retention_days: None,
            trash_size: 0,
            excluded_paths: Vec::new(),
            scan_schedule: None,
            verify_schedule: None,
            scheduled_scan: None,
            scheduled_verify: None,
            last_verify: None,
            follows: None,
            follow_dry_run: None,
            followed_by: Vec::new(),
            taken_over_by: None,
            not_followed: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 1,
        }
    }

    /// The plan, built without a database: none of these steps reads one.
    async fn planned(steps: Vec<PlanStep>) -> Result<Vec<Operation>, ApiError> {
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        plan(&db, &library(true), &steps).await
    }

    fn refusal(result: Result<Vec<Operation>, ApiError>) -> String {
        match result {
            Err(ApiError::BadRequest(why)) => why,
            other => panic!("expected a 400, got {other:?}"),
        }
    }

    fn hash(byte: u8) -> Sha256 {
        Sha256([byte; 32])
    }

    fn content(bytes: &[u8]) -> FileContent {
        FileContent::base64(bytes)
    }

    #[tokio::test]
    async fn steps_become_operations_on_absolute_paths_with_what_they_expect() {
        let operations = planned(vec![
            PlanStep::Move {
                from: "Inbox/a.flac".to_owned(),
                to: "Utada Hikaru/First Love/01.flac".to_owned(),
                sha256: Some(hash(1)),
            },
            PlanStep::WriteTags {
                path: "Utada Hikaru/First Love/01.flac".to_owned(),
                sha256: None,
                set: vec![VorbisComment::new("TITLE", "Automatic")],
                remove: vec!["GENRE".to_owned()],
            },
            PlanStep::EmbedCover {
                path: "Utada Hikaru/First Love/01.flac".to_owned(),
                sha256: None,
                image: content(b"png"),
                mime_type: "image/png".to_owned(),
            },
            PlanStep::WriteSidecar {
                path: "Utada Hikaru/First Love/cover.png".to_owned(),
                content: content(b"png"),
                sha256: None,
            },
            PlanStep::WriteSidecar {
                path: "Utada Hikaru/First Love/cover.png".to_owned(),
                content: content(b"better png"),
                sha256: None,
            },
            PlanStep::Trash {
                path: "Inbox/old.flac".to_owned(),
                sha256: Some(hash(2)),
            },
            PlanStep::Rmdir {
                path: "Inbox".to_owned(),
            },
        ])
        .await
        .unwrap();
        let png = Sha256(sha2::Sha256::digest(b"png").into());
        let Operation::Trash { to: trashed, .. } = &operations[7] else {
            panic!("{operations:#?}")
        };
        let trash = trashed.strip_suffix("/Inbox/old.flac").unwrap().to_owned();
        assert!(
            trash.starts_with("/srv/music/.discurator-trash/20"),
            "{trash}"
        );
        assert_eq!(
            operations,
            [
                // The folder first, made by the planner.
                Operation::Mkdir {
                    path: "/srv/music/Utada Hikaru/First Love".to_owned()
                },
                Operation::Move {
                    from: "/srv/music/Inbox/a.flac".to_owned(),
                    to: "/srv/music/Utada Hikaru/First Love/01.flac".to_owned(),
                    expect: Expect::Sha256(hash(1)),
                },
                // The file the move put there, with the hash it had.
                Operation::WriteTags {
                    path: "/srv/music/Utada Hikaru/First Love/01.flac".to_owned(),
                    expect: Expect::Sha256(hash(1)),
                    set: vec![VorbisComment::new("TITLE", "Automatic")],
                    remove: vec!["GENRE".to_owned()],
                },
                // As the tag write left it, whatever that turns out to be.
                Operation::EmbedCover {
                    path: "/srv/music/Utada Hikaru/First Love/01.flac".to_owned(),
                    expect: Expect::WrittenBy(2),
                    image: content(b"png"),
                    mime_type: "image/png".to_owned(),
                },
                // A new file: nothing may be there.
                Operation::WriteSidecar {
                    path: "/srv/music/Utada Hikaru/First Love/cover.png".to_owned(),
                    content: content(b"png"),
                    replaces: None,
                },
                // Replacing the one the plan wrote, whose hash it knows.
                Operation::WriteSidecar {
                    path: "/srv/music/Utada Hikaru/First Love/cover.png".to_owned(),
                    content: content(b"better png"),
                    replaces: Some(Expect::Sha256(png)),
                },
                Operation::Mkdir {
                    path: format!("{trash}/Inbox")
                },
                Operation::Trash {
                    path: "/srv/music/Inbox/old.flac".to_owned(),
                    to: format!("{trash}/Inbox/old.flac"),
                    expect: Expect::Sha256(hash(2)),
                },
                Operation::Rmdir {
                    path: "/srv/music/Inbox".to_owned()
                },
            ]
        );
    }

    #[tokio::test]
    async fn a_folder_is_made_once_and_the_root_never() {
        let operations = planned(vec![
            PlanStep::Mkdir {
                path: "A/B".to_owned(),
            },
            PlanStep::WriteSidecar {
                path: "A/one.txt".to_owned(),
                content: content(b"1"),
                sha256: None,
            },
            PlanStep::WriteSidecar {
                path: "A/B/two.txt".to_owned(),
                content: content(b"2"),
                sha256: None,
            },
            PlanStep::WriteSidecar {
                path: "three.txt".to_owned(),
                content: content(b"3"),
                sha256: None,
            },
        ])
        .await
        .unwrap();
        let mkdirs: Vec<&str> = operations
            .iter()
            .filter_map(|operation| match operation {
                Operation::Mkdir { path } => Some(path.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(mkdirs, ["/srv/music/A/B"]);
        assert_eq!(operations.len(), 4);
    }

    #[tokio::test]
    async fn steps_that_contradict_the_plan_or_the_rules_are_refused() {
        let write = |path: &str| PlanStep::WriteSidecar {
            path: path.to_owned(),
            content: content(b"x"),
            sha256: None,
        };
        let cases: Vec<(Vec<PlanStep>, &str)> = vec![
            (vec![], "at least one step"),
            (
                vec![PlanStep::Move {
                    from: "a".to_owned(),
                    to: "b".to_owned(),
                    sha256: None,
                }],
                "step 0: sha256 is needed for a",
            ),
            (
                vec![
                    write("a"),
                    PlanStep::Move {
                        from: "a".to_owned(),
                        to: "b".to_owned(),
                        sha256: Some(hash(9)),
                    },
                ],
                "step 1: the plan has put a file with SHA-256",
            ),
            (
                vec![
                    write("a"),
                    PlanStep::WriteTags {
                        path: "a".to_owned(),
                        sha256: None,
                        set: vec![],
                        remove: vec![],
                    },
                    PlanStep::Trash {
                        path: "a".to_owned(),
                        sha256: Some(hash(1)),
                    },
                ],
                "step 2: operation 1 of the plan rewrites a",
            ),
            (
                vec![
                    PlanStep::Trash {
                        path: "a".to_owned(),
                        sha256: Some(hash(1)),
                    },
                    PlanStep::Trash {
                        path: "a".to_owned(),
                        sha256: None,
                    },
                ],
                "step 1: the plan has moved a away",
            ),
            (
                vec![
                    write("a"),
                    PlanStep::Move {
                        from: "b".to_owned(),
                        to: "a".to_owned(),
                        sha256: Some(hash(1)),
                    },
                ],
                "step 1: the plan has put a file at a",
            ),
            (
                vec![write("a"), write("a/b")],
                "step 1: the plan has put a file at a",
            ),
            (
                vec![
                    PlanStep::Mkdir {
                        path: "a".to_owned(),
                    },
                    write("a"),
                ],
                "step 1: a is a folder",
            ),
            (
                vec![write("/etc/passwd")],
                "step 0: /etc/passwd is relative",
            ),
            (vec![write("a/../../etc")], "can't have `.` or `..` levels"),
            (vec![write("a//b")], "an empty level"),
            (vec![write("a/")], "an empty level"),
            (vec![write("")], "can't be empty"),
            (
                vec![write(".discurator-trash/x")],
                "in the Media library's trash",
            ),
            (
                vec![PlanStep::WriteTags {
                    path: "a".to_owned(),
                    sha256: Some(hash(1)),
                    set: vec![VorbisComment::new("A=B", "x")],
                    remove: vec![],
                }],
                "\"A=B\" can't be a Vorbis comment's name",
            ),
            (
                vec![PlanStep::EmbedCover {
                    path: "a".to_owned(),
                    sha256: Some(hash(1)),
                    image: content(b"gif"),
                    mime_type: "image/gif".to_owned(),
                }],
                "image/jpeg or image/png",
            ),
        ];
        for (steps, expected) in cases {
            let why = refusal(planned(steps.clone()).await);
            assert!(why.contains(expected), "{steps:?}: {why}");
        }
    }

    #[tokio::test]
    async fn remove_reaches_into_the_trash_and_nowhere_else() {
        let remove = |path: &str| PlanStep::Remove {
            path: path.to_owned(),
        };
        let operations = planned(vec![
            remove(".discurator-trash/2026-11-11T10-20-30Z"),
            remove(".discurator-trash/by hand/old.flac"),
        ])
        .await
        .unwrap();
        assert_eq!(
            operations,
            [
                Operation::Remove {
                    path: "/srv/music/.discurator-trash/2026-11-11T10-20-30Z".to_owned()
                },
                Operation::Remove {
                    path: "/srv/music/.discurator-trash/by hand/old.flac".to_owned()
                },
            ]
        );
        for (path, expected) in [
            (".discurator-trash", "the trash itself"),
            ("Utada Hikaru", "isn't in the Media library's trash"),
            (
                "Utada Hikaru/.discurator-trash/x",
                "isn't in the Media library's trash",
            ),
            (
                ".discurator-trash-old/x",
                "isn't in the Media library's trash",
            ),
            (".Discurator-Trash/x", "isn't in the Media library's trash"),
            (".discurator-trash/../a", "`.` or `..`"),
            (".discurator-trash/./a", "`.` or `..`"),
            (".discurator-trash//a", "an empty level"),
            ("/srv/music/.discurator-trash/a", "can't start with /"),
            ("", "can't be empty"),
        ] {
            let why = refusal(planned(vec![remove(path)]).await);
            assert!(why.contains(expected), "{path:?}: {why}");
        }
        // What was removed is gone, as far as the plan knows: a file the
        // plan trashed there can't be moved after.
        let why = refusal(
            planned(vec![
                PlanStep::Trash {
                    path: "a.flac".to_owned(),
                    sha256: Some(hash(1)),
                },
                remove(".discurator-trash"),
            ])
            .await,
        );
        assert!(why.starts_with("step 1: "), "{why}");
    }

    #[tokio::test]
    async fn a_cover_is_embedded_only_where_the_library_embeds_them() {
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        let steps = [
            PlanStep::WriteSidecar {
                path: "cover.png".to_owned(),
                content: content(b"png"),
                sha256: None,
            },
            PlanStep::EmbedCover {
                path: "a.flac".to_owned(),
                sha256: Some(hash(1)),
                image: content(b"png"),
                mime_type: "image/png".to_owned(),
            },
        ];
        assert_eq!(plan(&db, &embedding(true), &steps).await.unwrap().len(), 2);
        let why = refusal(plan(&db, &embedding(false), &steps).await);
        assert!(why.starts_with("step 1: ") && why.contains(""), "{why}");
        // The sidecar alone is fine.
        assert_eq!(
            plan(&db, &embedding(false), &steps[..1])
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn checks_read_files_as_the_plan_knows_them_and_change_nothing() {
        let operations = planned(vec![
            PlanStep::Hash {
                path: "A/gone.flac".to_owned(),
            },
            PlanStep::WriteTags {
                path: "A/01.flac".to_owned(),
                sha256: Some(hash(1)),
                set: Vec::new(),
                remove: Vec::new(),
            },
            PlanStep::MeasureLoudness {
                files: vec![
                    PlanFile {
                        path: "A/01.flac".to_owned(),
                        sha256: None,
                    },
                    PlanFile {
                        path: "A/02.flac".to_owned(),
                        sha256: Some(hash(2)),
                    },
                ],
            },
            // Measuring wrote nothing: the file is still operation 1's.
            PlanStep::Hash {
                path: "A/01.flac".to_owned(),
            },
            PlanStep::WriteTags {
                path: "A/01.flac".to_owned(),
                sha256: None,
                set: Vec::new(),
                remove: Vec::new(),
            },
        ])
        .await
        .unwrap();
        assert_eq!(
            operations[0],
            Operation::Hash {
                path: "/srv/music/A/gone.flac".to_owned()
            }
        );
        assert_eq!(
            operations[2],
            Operation::MeasureLoudness {
                files: vec![
                    FileToRead {
                        path: "/srv/music/A/01.flac".to_owned(),
                        expect: Expect::WrittenBy(1),
                    },
                    FileToRead {
                        path: "/srv/music/A/02.flac".to_owned(),
                        expect: Expect::Sha256(hash(2)),
                    },
                ],
            }
        );
        assert!(matches!(
            &operations[4],
            Operation::WriteTags {
                expect: Expect::WrittenBy(1),
                ..
            }
        ));
        let why = refusal(
            planned(vec![PlanStep::MeasureLoudness {
                files: vec![PlanFile {
                    path: "A/01.flac".to_owned(),
                    sha256: None,
                }],
            }])
            .await,
        );
        assert!(why.contains("sha256 is needed"), "{why}");
        let why = refusal(planned(vec![PlanStep::MeasureLoudness { files: vec![] }]).await);
        assert!(why.contains("no files"), "{why}");
    }

    #[tokio::test]
    async fn nothing_is_planned_where_the_root_isnt_allowed() {
        let db = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://unused")
            .unwrap();
        let result = plan(
            &db,
            &library(false),
            &[PlanStep::Mkdir {
                path: "a".to_owned(),
            }],
        )
        .await;
        assert!(
            matches!(result, Err(ApiError::Unprocessable(_))),
            "{result:?}"
        );
    }

    #[test]
    fn steps_read_as_the_api_documents_them() {
        let step: PlanStep = serde_json::from_value(serde_json::json!({
            "op": "write_sidecar",
            "path": "a/cover.jpg",
            "content": {"base64": "aGk="},
        }))
        .unwrap();
        assert_eq!(
            step,
            PlanStep::WriteSidecar {
                path: "a/cover.jpg".to_owned(),
                content: content(b"hi"),
                sha256: None,
            }
        );
        assert!(
            serde_json::from_value::<PlanStep>(
                serde_json::json!({"op": "rmdir", "path": "a", "x": 1})
            )
            .is_err()
        );
    }
}
