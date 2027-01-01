//! Holdings: the files of one Release in one Media library, and how a Rip's
//! files become one.
//!
//! - **What the server knows.** Every file the server knows in a library is
//!   a row of `library_files`: a Holding's (its Release's tracks, each
//!   knowing its Track and the Rip it came from, and the cover sidecar), or
//!   a Rip's tracks staged for finishing. The rows say what the Agent last
//!   reported: jobs change them when they end, by what their operations did
//!   ([`files`]), however far they got.
//! - **A Holding** has a folder, relative to the library's root, that its
//!   files are named under (with any Medium subfolders inside it), and the
//!   distinguishing number the folder was rendered with: 1 for the first
//!   Holding in a folder, 2 and up for the next ones (`naming.rs`). No two
//!   Holdings of a library share a folder ignoring case, or have one inside
//!   the other's. A library can hold several Holdings of one Release.
//! - **Staging.** A Rip into a library on the ripping Agent's own machine
//!   is staged in `<root>/.discurator-staging/<name>`, and the Agent's report
//!   says which files are there ([`finish::stage`]).
//! - **Finishing** a staged Rip ([`finish`]) plans one job: tag the staged
//!   files from the Release, trash the files they replace, move them to
//!   where the library's patterns name them, and remove the staging folder.
//!   It goes one of three ways: a **new** Holding (or into the Release's
//!   Holding that doesn't have the Disc's Medium yet), **replacing** a
//!   Holding's files of the Medium, or **alongside**, as another Holding.
//!   An Accurate or Secure Rip is finished at once if it can only go one
//!   way (new); anything else waits for a User. Replacing marks the
//!   Release's Holdings in other libraries that have the Medium as having a
//!   newer Rip.
//! - **Covers** ([`covers`]) follow in jobs of their own once a Rip is
//!   finished, and whenever the Release's front cover changes: the sidecar
//!   (`cover.jpg`) if the library writes one, and the cover embedded in
//!   every file that doesn't have this one yet if it embeds them.
//! - **Verifying** ([`verify`]) hashes every file of a Holding on the disk
//!   and records on each row whether it is as the server knows it, changed,
//!   or missing.
//! - **ReplayGain** ([`replay_gain`]) is measured by the Agent in one job
//!   and written as tags in another, which the server plans from the
//!   measurements.
//! - **Removing** a Holding ([`remove`]) moves its files to the library's
//!   trash and removes the folders that leaves empty; once that job has
//!   left it with no files, the Holding is forgotten.
//! - **Retagging** ([`retag`]) rewrites a Holding's tags whenever its
//!   Release, an Artist it credits, or its library's tag Variant
//!   preferences change; one with a job still to end catches up after it.
//! - **Renaming** ([`rename`]): when what names its files changes, a
//!   Holding's `paths_out_of_date` says so, and the files move on request.
//!
//! Rips into a library on another Agent are staged in the ripping Agent's
//! spool and come in through a transfer (#57), which will hand the files to
//! [`finish`] as staged files in the target library.
//!
//! **Locks.** Choosing a Holding and its folder, and settling a job that
//! changes the files, each hold the library's advisory lock
//! ([`lock_library`]), taken before any row lock, so two finishes can't
//! pick one folder, and a Holding a job left empty isn't removed while
//! another job is being planned into it.

pub mod covers;
pub(crate) mod files;
pub(crate) use files::audio_sizes;
pub use files::{format_name, format_of};
pub mod finish;
pub mod list;
pub mod remove;
pub mod rename;
pub mod replay_gain;
pub mod retag;
pub mod verify;

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use discurator_protocol::{AudioFormat, Sha256};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    jobs::{self, JobKind, JobState},
    media_libraries, releases,
};

/// The namespace of the advisory locks on libraries' Holdings.
const HOLDINGS_LOCK: i32 = 7_331_056;

/// The foreign keys that keep a library with files, or a Release with
/// Holdings, from being deleted.
pub(crate) const HOLDINGS_MEDIA_LIBRARY_FKEY: &str = "holdings_media_library";
pub(crate) const LIBRARY_FILES_MEDIA_LIBRARY_FKEY: &str = "library_files_media_library";
pub(crate) const HOLDINGS_RELEASE_FKEY: &str = "holdings_release";

/// Take the advisory lock on the library `library_id`'s Holdings until the
/// transaction ends.
pub(crate) async fn lock_library(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "SELECT pg_advisory_xact_lock($1, $2)",
        HOLDINGS_LOCK,
        library_id as i32
    )
    .execute(tx)
    .await
    .map(drop)
}

/// A Holding in the library `library_id`, other than `except`, whose
/// folder is `folder`, or inside or around it, ignoring case: the one with
/// the lowest id, and its folder. No Holding's folder may be another's.
///
/// Each of the three is an index lookup (#537): the same folder and the
/// folders around it (its ancestors, worked out here) by
/// `holdings_folder`, and those inside it as a range of
/// `holdings_folder_prefix`, the folder in bytewise order, where every
/// folder starting `<folder>/` sorts from `<folder>/` to just before
/// `<folder>0` ('0' follows '/'). Matching with `starts_with` instead reads
/// every Holding in the library.
pub(crate) async fn occupant(
    tx: &mut PgConnection,
    library_id: i64,
    folder: &str,
    except: Option<i64>,
) -> sqlx::Result<Option<(i64, String)>> {
    let around: Vec<&str> = folder
        .match_indices('/')
        .map(|(at, _)| &folder[..at])
        .filter(|ancestor| !ancestor.is_empty())
        .collect();
    let row = sqlx::query!(
        r#"SELECT o.id AS "id!", o.folder AS "folder!" FROM (
               SELECT id, folder FROM holdings
               WHERE media_library_id = $1 AND lower(folder) = lower($2)
               UNION ALL
               SELECT id, folder FROM holdings
               WHERE media_library_id = $1
                 AND lower(folder) = ANY (ARRAY(SELECT lower(a) FROM unnest($3::text[]) a))
               UNION ALL
               SELECT id, folder FROM holdings
               WHERE media_library_id = $1
                 AND lower(folder) COLLATE "C" >= lower($2) || '/'
                 AND lower(folder) COLLATE "C" < lower($2) || '0'
           ) o
           WHERE $4::bigint IS NULL OR o.id <> $4
           ORDER BY o.id LIMIT 1"#,
        library_id,
        folder,
        &around as &[&str],
        except,
    )
    .fetch_optional(&mut *tx)
    .await?;
    Ok(row.map(|row| (row.id, row.folder)))
}

/// What a file the server knows is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "library_file_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum LibraryFileKind {
    /// A Track's audio, FLAC.
    Track,
    /// The front cover, as a sidecar beside the tracks.
    Cover,
    /// One of its Extra files: a log, a cue sheet, a playlist, notes, a
    /// scan of the booklet. Tracked and moved with it, never edited.
    Extra,
}

/// What the last check of a file on the disk found, against the hashes the
/// server has for it. The server keeps its hashes either way: a check
/// reports, it doesn't guess which is right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "file_verification", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FileVerification {
    /// As the server knows it.
    Intact,
    /// Another file with the same audio: its tags or pictures were changed
    /// outside Discurator. For a file that isn't FLAC, any change.
    Changed,
    /// A FLAC file whose audio isn't what it was, or that isn't FLAC any
    /// more.
    AudioChanged,
    /// Nothing there, or something that isn't a file.
    Missing,
}

/// The last check of a file on the disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Verified {
    pub verification: FileVerification,
    pub at: DateTime<Utc>,
    /// The job that checked it; `null` if that job is gone.
    pub job_id: Option<i64>,
}

/// The files of one Release in one Media library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Holding {
    pub id: i64,
    pub release_id: i64,
    pub media_library_id: i64,
    /// The distinguishing number its folder was named with: 1 for the
    /// first Holding in its folder, 2 and up for the others.
    pub number: u32,
    /// The folder its files are named under, relative to the library's
    /// root.
    #[schema(example = "Utada Hikaru/1999 - First Love")]
    pub folder: String,
    /// A Rip of one of its Media was finished as a replacement in another
    /// library since its own files of that Medium were: this Holding's are
    /// from an older Rip. `null` when none is known.
    pub newer_rip_id: Option<i64>,
    /// Its files, by path.
    pub files: Vec<HoldingFile>,
    /// Jobs not finished yet that change its files, oldest first.
    pub pending_job_ids: Vec<i64>,
    /// The library's patterns name its folder or files otherwise now: the
    /// Release's titles or Artists, the patterns, or the library's path
    /// Variant preferences changed since they were named. Renaming moves
    /// them (`POST /api/holdings/{id}/rename`).
    pub paths_out_of_date: bool,
    /// Some track file's tags aren't what the Release gives them now: the
    /// catalogue's fields changed since they were written (a new release
    /// of Discurator writes more, #499), or the file was tagged elsewhere.
    /// Fixing them rewrites those files (`POST /api/holdings/{id}/fix-tags`).
    pub tags_differ: bool,
    /// How checking each Medium's files for an Imported Rip went (#501):
    /// the latest check of each, for a Holding a Scan found. Empty for one
    /// never checked.
    pub rip_checks: Vec<crate::scans::imported::HoldingRipCheck>,
    /// The libraries that follow its library (its Mirrors), and how it
    /// stands in each. Empty when nothing follows it.
    pub followers: Vec<crate::following::HoldingFollower>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One file of a Holding, as its Agent last reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingFile {
    pub id: i64,
    /// Relative to the library's root.
    #[schema(example = "Utada Hikaru/1999 - First Love/01 - Automatic.flac")]
    pub path: String,
    pub kind: LibraryFileKind,
    /// The Track a track file is of; `null` for a cover, or once an edit
    /// of the Release dropped the Track.
    pub track_id: Option<i64>,
    /// The Rip it came from; `null` when not known.
    pub rip_id: Option<i64>,
    /// In bytes.
    pub size: u64,
    pub sha256: Sha256,
    /// Of its encoded audio only, without its tags and pictures: what
    /// `audio_hash` says it covers.
    pub audio_sha256: Option<Sha256>,
    /// Its audio format, as its Agent found it: one Discurator tags,
    /// measures and hashes the audio of. `null` for anything else.
    pub audio_format: Option<AudioFormat>,
    /// What its `audio_sha256` is of: `flac_frames`, `mpeg_frames` (an
    /// MP3's frames, without its tags), `mp4_mdat` (an MP4's `mdat` boxes) or
    /// `ogg_packets` (an Ogg stream's audio packets); or `whole_file` when
    /// it has none, and only `sha256` says what it is.
    #[schema(example = "flac_frames")]
    pub audio_hash: String,
    /// For a track file kept as it is (a format Discurator doesn't tag yet,
    /// such as APE or WavPack), why: it is tracked, hashed whole, renamed
    /// and verified, but never retagged, and gets no cover or ReplayGain.
    /// `null` for any other file.
    #[schema(
        example = "Monkey's Audio (APE) files are kept as they are: Discurator can't tag them yet"
    )]
    pub kept_as_is: Option<String>,
    /// The image embedded as its front cover by Discurator, by its SHA-256
    /// (the Release image's `sha256`).
    pub embedded_cover: Option<String>,
    /// What the last check on the disk found; `null` until one is made
    /// (`POST /api/holdings/{id}/verify`).
    pub verified: Option<Verified>,
    /// Whether the Agent could rewrite, move and trash it, as the last Scan
    /// found: whether it may change the entries of the file's folder. A
    /// `false` file fails a retag, a rename or a removal until the folder's
    /// permissions are put right. `null` when not known: no Scan has found
    /// it, or its Agent doesn't say.
    pub writable: Option<bool>,
}

#[derive(Clone)]
pub(crate) struct HoldingRow {
    id: i64,
    release_id: i64,
    media_library_id: i64,
    number: i32,
    folder: String,
    newer_rip_id: Option<i64>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

/// Why the track file at `path` is kept as it is: its format, by its
/// extension, isn't one Discurator tags (ADR 0010). Decoding APE and
/// WavPack, to tag them, is #508.
pub fn kept_as_is(path: &str) -> String {
    let extension = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default();
    let format = match extension.as_str() {
        "ape" => "Monkey's Audio (APE) files are",
        "wv" => "WavPack files are",
        "wma" => "WMA files are",
        "dsf" | "dff" => "DSD files are",
        "wav" => "WAV files are",
        "aif" | "aiff" => "AIFF files are",
        "mpc" => "Musepack files are",
        "tta" => "TTA files are",
        _ => "Files in this format are",
    };
    format!("{format} kept as they are: Discurator can't tag them yet")
}

/// A Sha256 the database holds, which its check keeps well-formed.
fn sha(hex: &str) -> Result<Sha256, ApiError> {
    Sha256::from_hex(hex)
        .ok_or_else(|| ApiError::Internal(anyhow::anyhow!("a stored SHA-256 {hex:?}")))
}

/// The oldest job for the Holding `holding_id` that hasn't ended, if any.
pub(crate) async fn pending_job(
    tx: &mut PgConnection,
    holding_id: i64,
) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = $1 AND j.state IN ('planned', 'queued', 'running')
         ORDER BY hj.job_id LIMIT 1",
        holding_id
    )
    .fetch_optional(tx)
    .await
}

/// A file of a Holding, as much of its row as working out its flags needs.
pub(crate) struct FlagFile<'a> {
    pub path: &'a str,
    pub kind: LibraryFileKind,
    pub track_id: Option<i64>,
    pub tags_sha256: Option<&'a str>,
    /// Its audio format, which Discurator tags: a file without one isn't.
    pub audio_format: Option<AudioFormat>,
}

/// A Holding's `paths_out_of_date` and `tags_differ`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Flags {
    pub paths_out_of_date: bool,
    pub tags_differ: bool,
}

/// What working out Holdings' [`Flags`] reads besides their own rows: their
/// Releases (with Media, Tracks, titles and Artists) and their libraries
/// (with patterns), in a fixed number of queries however many Holdings
/// there are (#525). Every read of a Holding works its flags out here, one
/// or a whole library at once, so the list and `GET /api/holdings/{id}`
/// agree.
pub(crate) struct FlagSources {
    releases: HashMap<i64, releases::Release>,
    /// Each library, its naming, and whether its Agent writes the tags
    /// lofty has no key for in MP3 and M4A (#917).
    libraries: HashMap<
        i64,
        (
            media_libraries::MediaLibrary,
            media_libraries::naming::Naming,
            bool,
        ),
    >,
}

impl FlagSources {
    /// The Releases and libraries of `rows`.
    pub async fn load(db: &PgPool, rows: &[HoldingRow]) -> Result<Self, ApiError> {
        let mut release_ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
        release_ids.sort_unstable();
        release_ids.dedup();
        let mut library_ids: Vec<i64> = rows.iter().map(|row| row.media_library_id).collect();
        library_ids.sort_unstable();
        library_ids.dedup();
        let releases = {
            let mut conn = db.acquire().await?;
            releases::load_many(&mut conn, &release_ids)
                .await?
                .into_iter()
                .map(|release| (release.id, release))
                .collect()
        };
        let mut libraries = HashMap::new();
        for id in library_ids {
            if let Some(library) = media_libraries::get(db, id).await? {
                let naming = library.naming()?;
                // A following library's tags were written by its source's
                // Agent.
                let tagger = match &library.follows {
                    Some(follows) => media_libraries::agent_of(db, follows.source_media_library_id)
                        .await?
                        .unwrap_or(library.agent_id),
                    None => library.agent_id,
                };
                let extras =
                    crate::agents::has_feature(db, tagger, jobs::tags::FEATURE_PICARD_EXTRA_TAGS)
                        .await?;
                libraries.insert(id, (library, naming, extras));
            }
        }
        Ok(Self {
            releases,
            libraries,
        })
    }

    /// The flags of the Holding `row`, one of those loaded for, whose own
    /// files are `files` (in any order): both `false` if its Release or
    /// library has gone.
    pub fn flags(&self, row: &HoldingRow, files: &[FlagFile]) -> Flags {
        let (Some(release), Some((library, naming, extras))) = (
            self.releases.get(&row.release_id),
            self.libraries.get(&row.media_library_id),
        ) else {
            return Flags::default();
        };
        let placed: Vec<rename::Placed> = files
            .iter()
            .map(|file| rename::Placed {
                path: file.path,
                kind: file.kind,
                track_id: file.track_id,
            })
            .collect();
        let paths_out_of_date = match rename::wanted(
            naming,
            library,
            release,
            row.number as u32,
            &row.folder,
            &placed,
        ) {
            Ok(wanted) => wanted.out_of_date(&row.folder),
            // Two Tracks named alike: not where they can be named.
            Err(_) => true,
        };
        // What a retag would write, against what each track file's row says
        // was written (`retag`'s own test).
        let tags_differ = files
            .iter()
            .filter(|file| file.kind == LibraryFileKind::Track && file.audio_format.is_some())
            .filter_map(|file| Some((file, file.track_id?)))
            .any(|(file, track_id)| {
                let Some((medium, track)) = release.media.iter().find_map(|medium| {
                    medium
                        .tracks
                        .iter()
                        .find(|track| track.id == track_id)
                        .map(|track| (medium, track))
                }) else {
                    return false;
                };
                let (set, remove) = jobs::tags::for_format(
                    jobs::tags::for_track(release, medium, track, &library.tag_variants),
                    file.audio_format,
                    *extras,
                );
                !matches!(
                    (jobs::tags::written(&set, &remove), file.tags_sha256),
                    (jobs::tags::Written::All(digest), Some(known)) if digest.to_string() == known
                )
            });
        Flags {
            paths_out_of_date,
            tags_differ,
        }
    }
}

/// The Holdings `rows` are, with their files and pending jobs.
async fn complete(db: &PgPool, rows: Vec<HoldingRow>) -> Result<Vec<Holding>, ApiError> {
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let files = sqlx::query!(
        r#"SELECT id, holding_id AS "holding_id!", path, kind AS "kind: LibraryFileKind",
                  track_id, rip_id, size, sha256, audio_sha256, embedded_cover, tags_sha256,
                  audio_format,
                  verification AS "verification: FileVerification", verified_at, verified_by,
                  writable
           FROM library_files WHERE holding_id = ANY($1)
           ORDER BY path"#,
        &ids
    )
    .fetch_all(db)
    .await?;
    let jobs = sqlx::query!(
        r#"SELECT hj.holding_id AS "holding_id!", hj.job_id
           FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
           WHERE hj.holding_id = ANY($1) AND j.state IN ('planned', 'queued', 'running')
           ORDER BY hj.job_id"#,
        &ids
    )
    .fetch_all(db)
    .await?;
    let checks = {
        let mut conn = db.acquire().await?;
        crate::scans::imported::of_holdings(&mut conn, &ids).await?
    };
    let mut followers = {
        let mut conn = db.acquire().await?;
        let holdings: Vec<(i64, i64)> = rows
            .iter()
            .map(|row| (row.id, row.media_library_id))
            .collect();
        crate::following::followers_of(&mut conn, &holdings).await?
    };
    let sources = FlagSources::load(db, &rows).await?;
    let mut files_of: HashMap<i64, Vec<_>> = HashMap::with_capacity(rows.len());
    for file in &files {
        files_of.entry(file.holding_id).or_default().push(file);
    }
    let mut jobs_of: HashMap<i64, Vec<i64>> = HashMap::new();
    for job in &jobs {
        jobs_of.entry(job.holding_id).or_default().push(job.job_id);
    }
    let mut checks_of: HashMap<i64, Vec<_>> = HashMap::new();
    for (holding_id, check) in checks {
        checks_of.entry(holding_id).or_default().push(check);
    }
    let mut holdings = Vec::with_capacity(rows.len());
    for row in rows {
        let own = files_of.remove(&row.id).unwrap_or_default();
        let flag_files: Vec<FlagFile> = own
            .iter()
            .map(|file| FlagFile {
                path: &file.path,
                kind: file.kind,
                track_id: file.track_id,
                tags_sha256: file.tags_sha256.as_deref(),
                audio_format: file.audio_format.as_deref().and_then(files::format_of),
            })
            .collect();
        let Flags {
            paths_out_of_date,
            tags_differ,
        } = sources.flags(&row, &flag_files);
        let mut holding_files = Vec::with_capacity(own.len());
        for file in own {
            holding_files.push(HoldingFile {
                id: file.id,
                path: file.path.clone(),
                kind: file.kind,
                track_id: file.track_id,
                rip_id: file.rip_id,
                size: file.size as u64,
                sha256: sha(&file.sha256)?,
                audio_sha256: file.audio_sha256.as_deref().map(sha).transpose()?,
                audio_format: file.audio_format.as_deref().and_then(files::format_of),
                audio_hash: match (
                    file.audio_sha256.is_some(),
                    file.audio_format.as_deref().and_then(files::format_of),
                ) {
                    (true, Some(format)) => format.audio_hash().to_owned(),
                    _ => "whole_file".to_owned(),
                },
                kept_as_is: (file.kind == LibraryFileKind::Track && file.audio_format.is_none())
                    .then(|| kept_as_is(&file.path)),
                embedded_cover: file.embedded_cover.clone(),
                verified: match (file.verification, file.verified_at) {
                    (Some(verification), Some(at)) => Some(Verified {
                        verification,
                        at,
                        job_id: file.verified_by,
                    }),
                    _ => None,
                },
                writable: file.writable,
            });
        }
        holdings.push(Holding {
            id: row.id,
            release_id: row.release_id,
            media_library_id: row.media_library_id,
            number: row.number as u32,
            folder: row.folder,
            newer_rip_id: row.newer_rip_id,
            files: holding_files,
            pending_job_ids: jobs_of.remove(&row.id).unwrap_or_default(),
            paths_out_of_date,
            tags_differ,
            rip_checks: checks_of.remove(&row.id).unwrap_or_default(),
            followers: followers.remove(&row.id).unwrap_or_default(),
            created_at: row.created_at,
            updated_at: row.updated_at,
        });
    }
    Ok(holdings)
}

/// The Release `release_id`'s Holdings, by library and number; those of
/// following libraries are their source's `followers`. `NotFound` if there
/// is no such Release.
pub async fn list_of_release(db: &PgPool, release_id: i64) -> Result<Vec<Holding>, ApiError> {
    sqlx::query_scalar!("SELECT id FROM releases WHERE id = $1", release_id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let rows = sqlx::query_as!(
        HoldingRow,
        "SELECT id, release_id, media_library_id, number, folder, newer_rip_id, created_at,
                updated_at
         FROM holdings
         WHERE id IN (SELECT o.id FROM ordinary_holdings o WHERE o.release_id = $1)
         ORDER BY media_library_id, number, id",
        release_id
    )
    .fetch_all(db)
    .await?;
    complete(db, rows).await
}

/// The Holding `id`. `NotFound` if there is none.
pub async fn get(db: &PgPool, id: i64) -> Result<Holding, ApiError> {
    let row = sqlx::query_as!(
        HoldingRow,
        "SELECT id, release_id, media_library_id, number, folder, newer_rip_id, created_at,
                updated_at
         FROM holdings WHERE id = $1",
        id
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    Ok(complete(db, vec![row]).await?.remove(0))
}

/// The job `job_id` has ended (it is in a finished state, in `tx`, which
/// holds it locked): record what it did to the files, and settle what it
/// was about. A Holding left with no files and no other job coming is
/// forgotten, unless the job was cut off in an operation that may have put
/// a file in it. A replacement that succeeded marks the Release's Holdings in
/// other libraries that have the Medium as having a newer Rip, and clears
/// that mark from the Holding it went into.
///
/// `from` is the first operation not applied yet: 0 when the job has just
/// ended; an operation of a job cut off, reported late, is settled from
/// itself on (`jobs::record`), so nothing is applied twice.
pub async fn job_ended(
    tx: &mut PgConnection,
    job_id: i64,
    cut_off: bool,
    from: u32,
) -> Result<(), ApiError> {
    let job = sqlx::query!(
        r#"SELECT media_library_id, state AS "state: JobState", kind AS "kind: JobKind"
           FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    // A check of a job cut off changes no rows of its own (its `hash`es
    // aren't a verify): what it found settles the job it checks, whose own
    // ending applies that to the files. That job is locked before the
    // library, as a retry of it does.
    if job.kind == JobKind::SettleCutOff {
        return Box::pin(jobs::settle::settle(tx, job_id)).await;
    }
    if crate::transfers::is_transfer_job(job.kind) {
        return crate::transfers::job_ended(tx, job_id, from).await;
    }
    if job.kind == JobKind::TransferClearParts {
        return crate::transfers::parts::job_ended(tx, job_id, from).await;
    }
    let Some(library_id) = job.media_library_id else {
        return Ok(());
    };
    let mirrors = crate::following::work::is_own_job(job.kind);
    lock_library(tx, library_id).await?;
    let link = sqlx::query!(
        r#"SELECT holding_id, rip_id, release_id,
                  outcome AS "outcome: finish::FinishOutcome"
           FROM holding_jobs WHERE job_id = $1"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    files::apply(
        tx,
        job_id,
        link.as_ref().and_then(|link| link.holding_id),
        from,
    )
    .await?;
    if mirrors {
        crate::following::work::job_ended(tx, job_id, library_id, from).await?;
        // One that fetched for a Transfer.
        crate::transfers::job_ended(tx, job_id, from).await?;
    }
    if job.kind == JobKind::HoldingVerify {
        verify::summarise(tx, job_id, from > 0).await?;
    }
    if job.kind == JobKind::LibraryScan {
        return crate::scans::job_ended(tx, job_id).await;
    }
    if job.kind == JobKind::FollowDryRun {
        return crate::following::dry_run::job_ended(tx, job_id).await;
    }
    if job.kind == JobKind::HoldingRipCheck {
        return crate::scans::imported::job_ended(tx, job_id).await;
    }
    let Some(link) = link else { return Ok(()) };
    let Some(holding_id) = link.holding_id else {
        return Ok(());
    };
    if let (Some(finish::FinishOutcome::Replace), JobState::Succeeded, Some(rip_id)) =
        (link.outcome, job.state, link.rip_id)
    {
        let medium_id = sqlx::query_scalar!(
            "SELECT d.medium_id FROM rips r JOIN discs d ON d.id = r.disc_id WHERE r.id = $1",
            rip_id
        )
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE holdings h SET newer_rip_id = $1, updated_at = now()
             WHERE h.release_id = $2 AND h.media_library_id <> $3
               AND h.id IN (SELECT o.id FROM ordinary_holdings o WHERE o.release_id = $2)
               AND EXISTS (SELECT 1 FROM library_files f JOIN tracks t ON t.id = f.track_id
                           WHERE f.holding_id = h.id AND t.medium_id = $4)",
            rip_id,
            link.release_id,
            library_id,
            medium_id,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE holdings SET newer_rip_id = NULL, updated_at = now()
             WHERE id = $1 AND newer_rip_id IN (
                 SELECT r.id FROM rips r JOIN discs d ON d.id = r.disc_id WHERE d.medium_id = $2)",
            holding_id,
            medium_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    // A job cut off in the middle of an operation (its connection ended)
    // may have put a file in the Holding's folder without saying so: keep
    // the Holding, and with it the folder, so no other takes it.
    if !cut_off {
        sqlx::query!(
            "DELETE FROM holdings h
         WHERE h.id = $1
           AND NOT EXISTS (SELECT 1 FROM library_files f WHERE f.holding_id = h.id)
           AND NOT EXISTS (SELECT 1 FROM transfers t
                           WHERE t.target_holding_id = h.id
                             AND (t.kind = 'follow' AND t.state = 'copying'
                                  OR t.kind = 'restore' AND t.state IN ('copying', 'failed')))
           AND NOT EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                           WHERE hj.holding_id = h.id
                             AND j.state IN ('planned', 'queued', 'running'))",
            holding_id
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!(
        "UPDATE holdings SET updated_at = now() WHERE id = $1",
        holding_id
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// What a Holding's job retried was for.
#[derive(Debug, Clone, Copy)]
pub struct RetriedFor {
    pub release_id: i64,
    pub rip_id: Option<i64>,
}

/// The job `retry_id` retries `job_id` ([`jobs::retry`]): if `job_id` was one
/// of a Holding's (or a Rip's) jobs, the retry is for the same, so its end
/// is settled as that one's would have been. `Conflict` if the Holding is
/// gone (discarding a Rip has none), or another of its jobs, or of its
/// Rip's, hasn't ended.
pub(crate) async fn retried(
    tx: &mut PgConnection,
    job_id: i64,
    retry_id: i64,
) -> Result<Option<RetriedFor>, ApiError> {
    let Some(link) = sqlx::query!(
        r#"SELECT hj.release_id, hj.holding_id, hj.rip_id,
                  hj.outcome AS "outcome: finish::FinishOutcome", j.kind AS "kind: JobKind"
           FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id WHERE hj.job_id = $1"#,
        job_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    if link.holding_id.is_none() && link.kind != JobKind::DiscardRip {
        return Err(ApiError::Conflict(format!(
            "the Holding Job {job_id} was for is gone"
        )));
    }
    if let Some(pending) = sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE (hj.holding_id = $1 OR hj.rip_id = $2)
           AND j.state IN ('planned', 'queued', 'running')
         ORDER BY hj.job_id LIMIT 1",
        link.holding_id,
        link.rip_id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "Job {pending} on the same files hasn't ended yet: retry once it has"
        )));
    }
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id, rip_id, outcome)
         VALUES ($1, $2, $3, $4, $5)",
        retry_id,
        link.release_id,
        link.holding_id,
        link.rip_id,
        link.outcome as Option<finish::FinishOutcome>,
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some(RetriedFor {
        release_id: link.release_id,
        rip_id: link.rip_id,
    }))
}

/// After a job changed: once it has finished, tell browsers what it changed
/// of Holdings, Rips and its library's trash, and write the cover of a Holding a Rip was just
/// finished into. In the background, so the caller (an Agent's socket)
/// isn't held up.
pub fn after_job(state: &AppState, change: jobs::Change) {
    if !change.state.is_finished() {
        return;
    }
    crate::scans::after_job(state, change);
    crate::scans::imported::after_job(state, change);
    crate::bulk::after_job(state, change);
    crate::transfers::after_job(state, change);
    crate::following::after_job(state, change);
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = settled(&state, change).await {
            tracing::error!(
                job = change.job_id,
                error = &error as &dyn std::error::Error,
                "couldn't follow up on a finished job"
            );
        }
    });
}

async fn settled(state: &AppState, change: jobs::Change) -> Result<(), ApiError> {
    // Any job may have moved files into the library's trash, or out of it,
    // which changes the library's `trash_size`.
    if let Some(media_library_id) = change.media_library_id {
        state.events.publish(LiveEvent::MediaLibraryChanged {
            media_library_id,
            agent_id: change.agent_id,
        });
    }
    // A check settles the job it checks: tell browsers about that one, and
    // follow it up as a job just ended (its Holding and Rip).
    if change.kind == JobKind::SettleCutOff {
        if let Some(checked) = jobs::settle::checked(&state.db, change.job_id).await? {
            let checked = jobs::current(&state.db, checked).await?;
            state.events.publish(checked.event());
            Box::pin(settled(state, checked)).await?;
        }
        return Ok(());
    }
    let Some(link) = sqlx::query!(
        r#"SELECT hj.holding_id, hj.rip_id, hj.release_id, j.media_library_id,
                  j.kind AS "kind: JobKind",
                  EXISTS (SELECT 1 FROM holdings h WHERE h.id = hj.holding_id) AS "holding_exists!",
                  EXISTS (SELECT 1 FROM holdings h WHERE h.id = hj.holding_id AND h.tags_stale)
                      AS "tags_stale!"
           FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id WHERE hj.job_id = $1"#,
        change.job_id
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(());
    };
    if let Some(media_library_id) = link.media_library_id {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id: link.release_id,
            media_library_id,
        });
    }
    if let Some(rip_id) = link.rip_id {
        rip_changed(state, rip_id).await?;
    }
    // Measured loudness becomes ReplayGain tags, in a job of their own.
    if let (JobKind::HoldingLoudness, JobState::Succeeded, Some(holding_id), true) = (
        link.kind,
        change.state,
        link.holding_id,
        link.holding_exists,
    ) {
        replay_gain::write(state, change.job_id, holding_id).await?;
    }
    // A finished Rip's files get the cover; so do files that came in while
    // a cover job was running, once it has succeeded.
    if let (
        JobKind::FinishRip | JobKind::HoldingCover,
        JobState::Succeeded,
        Some(holding_id),
        true,
    ) = (
        link.kind,
        change.state,
        link.holding_id,
        link.holding_exists,
    ) {
        covers::refresh(state, holding_id).await?;
    }
    // Tags the Release changed while this job was to end are rewritten
    // now, unless another job (the cover's, just planned) is still to come:
    // then after that one.
    if let (Some(holding_id), true, true) = (link.holding_id, link.holding_exists, link.tags_stale)
    {
        retag::retag(state, holding_id).await?;
    }
    Ok(())
}

/// Tell browsers the Rip `rip_id`'s staged files changed.
pub(crate) async fn rip_changed(state: &AppState, rip_id: i64) -> sqlx::Result<()> {
    if let Some(rip) = sqlx::query!(
        r#"SELECT d.id AS disc_id, d.copy_id, d.release_id, c.collection_id
           FROM rips r JOIN discs d ON d.id = r.disc_id JOIN copies c ON c.id = d.copy_id
           WHERE r.id = $1"#,
        rip_id
    )
    .fetch_optional(&state.db)
    .await?
    {
        state.events.publish(LiveEvent::RipChanged {
            rip_id,
            disc_id: rip.disc_id,
            copy_id: rip.copy_id,
            collection_id: rip.collection_id,
            release_id: rip.release_id,
        });
    }
    Ok(())
}

/// Nudge the Agent `agent_id` to take the job just queued for it. One that
/// is offline asks for its jobs when it reconnects.
pub(crate) fn nudge(state: &AppState, agent_id: i64) {
    use crate::connections::SendError;
    match state
        .connections
        .send(agent_id, discurator_protocol::Command::JobAvailable)
    {
        Ok(_) | Err(SendError::NotConnected) => {}
        Err(SendError::Backlogged) => {
            tracing::warn!(agent = agent_id, "couldn't nudge the Agent")
        }
    }
}

#[cfg(test)]
mod tests {
    use sqlx::PgPool;

    /// `occupant` finds what matching every Holding with `starts_with` did,
    /// before it went by the indexes (#537): case, folders that only start
    /// alike (`Album 1`, `Album 10`, `Album 1-2`, `Album 1.5`), the
    /// characters either side of '/' in byte order, non-ASCII letters,
    /// another library, and leaving one Holding out.
    #[sqlx::test(migrator = "crate::db::MIGRATOR")]
    async fn occupant_finds_what_matching_every_holding_did(pool: PgPool) {
        let folders = [
            "Artist/Album 1",
            "Artist/Album 10",
            "Artist/Album 1-2",
            "Artist/Album 1.5",
            "Artist/Album 1/CD1",
            "artist/ALBUM 2",
            "Other",
            "Ünïcode/Äb",
            "deep/a/b/c",
            "Artist0",
            "Artist-",
        ];
        sqlx::raw_sql(
            "INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash)
             VALUES ('host', false, true, decode('00', 'hex'));
             INSERT INTO media_libraries (name, agent_id, root_path, folder_pattern,
                                          medium_pattern, track_pattern)
             VALUES ('One', 1, '/srv/one', '{album}', 'CD{disc}', '{track:02} - {title}'),
                    ('Two', 1, '/srv/two', '{album}', 'CD{disc}', '{track:02} - {title}');
             INSERT INTO texts (original) VALUES ('Someone'), ('Title');
             INSERT INTO artists (name_id, sort_name) VALUES (1, 'Someone');
             INSERT INTO artist_credits DEFAULT VALUES;
             INSERT INTO artist_credit_entries (credit_id, position, artist_id) VALUES (1, 0, 1);
             INSERT INTO releases (title_id, artist_credit_id) VALUES (2, 1);",
        )
        .execute(&pool)
        .await
        .unwrap();
        for (number, folder) in folders.iter().enumerate() {
            sqlx::query(
                "INSERT INTO holdings (release_id, media_library_id, number, folder)
                 VALUES (1, 1, $1, $2)",
            )
            .bind(number as i32 + 1)
            .bind(folder)
            .execute(&pool)
            .await
            .unwrap();
        }
        // A folder of another library is never in the way.
        sqlx::query(
            "INSERT INTO holdings (release_id, media_library_id, number, folder)
             VALUES (1, 2, 1, 'Lone/Folder')",
        )
        .execute(&pool)
        .await
        .unwrap();
        let candidates = [
            "Artist/Album 1",
            "ARTIST/album 1",
            "Artist/Album 1/CD2",
            "Artist/Album 1/CD1/Extra",
            "Artist",
            "artist",
            "Artist/Album",
            "Artist/Album 3",
            "Artist/Album 10",
            "Artist/Album 1-",
            "Other/Inside",
            "Othe",
            "Others",
            "ünïcode",
            "ÜNÏCODE/äB",
            "Ünïcode/Äbc",
            "deep",
            "deep/a",
            "deep/a/b/c/d",
            "deep/a/b/d",
            "Lone",
            "Lone/Folder",
            "Artist0/x",
            "Artist-/x",
            "new",
        ];
        let mut conn = pool.acquire().await.unwrap();
        let mut found = 0;
        for candidate in candidates {
            for except in [None, Some(1_i64), Some(5)] {
                let before: Option<(i64, String)> = sqlx::query_as(
                    "SELECT id, folder FROM holdings
                     WHERE media_library_id = 1 AND ($3::bigint IS NULL OR id <> $3)
                       AND (lower(folder) = lower($2)
                            OR starts_with(lower($2), lower(folder) || '/')
                            OR starts_with(lower(folder), lower($2) || '/'))
                     ORDER BY id LIMIT 1",
                )
                .bind(1_i64)
                .bind(candidate)
                .bind(except)
                .fetch_optional(&mut *conn)
                .await
                .unwrap();
                let now = super::occupant(&mut conn, 1, candidate, except)
                    .await
                    .unwrap();
                assert_eq!(now, before, "{candidate} except {except:?}");
                found += usize::from(now.is_some());
            }
        }
        // Not everything is free, nor everything taken.
        assert!(found > 30 && found < 70, "{found}");
    }
}
