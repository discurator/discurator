//! Media libraries: trees of audio files, each under one root directory on
//! one Agent's machine. The server keeps what a library is and how it names
//! things; the Agent does the file work (ADR 0006).
//!
//! - **Where.** A library is on an Agent that can host Media libraries, under
//!   a root that the Agent's own configuration allows
//!   (`allowed_library_roots`), which it reports in its `status`
//!   ([`report_roots`]). The server refuses a root outside those, and roots
//!   on one Agent that overlap: one being the other or inside it, because a
//!   library inside another would have its files taken for the outer one's.
//!   [`roots`] has the rules. The Agent checks every root again itself.
//! - **When an Agent stops allowing a root**, its libraries there are kept,
//!   with `root_allowed: false`, and nothing is written to them until it
//!   allows it again or the library moves: the files are still there, and
//!   the allowlist may only have been edited by mistake. An Agent can't stop
//!   hosting libraries, or be deleted, while it has any.
//! - **Naming.** [`naming`] renders the paths, with [`sanitise`] making every
//!   name safe on Windows, macOS, Linux and exFAT. Names in paths and in tags
//!   each take the form of a library's own Variant preference list, so a
//!   library can have `ja-Latn` paths and Original-script tags.
//! - **Default for Rips.** Each Collection can name a default library for
//!   Rips of its Discs (`collections.default_media_library_id`), cleared when
//!   the library is deleted.
//! - **Trash.** Files a job replaces or removes go to the library's trash,
//!   never straight away; [`trash`] says what is there and empties it, by
//!   age (`trash_retention_days`) or on request.

pub mod deletion;
pub mod naming;
pub mod roots;
pub mod sanitise;
pub mod schedule;
pub mod trash;

use std::{collections::HashMap, num::NonZeroU32};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use self::{
    naming::{Layout, Naming},
    schedule::{ScanSchedule, VerifySchedule},
};
use crate::{
    error::ApiError,
    following::{
        self, FollowingKind, FollowingPause, Follows, FollowsInput, FollowsRow,
        dry_run::FollowDryRunState,
    },
    history, releases,
    revision::Expected,
    scans::ScanState,
    stopped::StoppedBy,
    text::Preferences,
};

/// The longest name a library can have, in characters.
pub const NAME_MAX_CHARS: usize = 100;

/// A tree of audio files under one root on one Agent's machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct MediaLibrary {
    pub id: i64,
    /// Unique, ignoring case.
    #[schema(example = "Lossless")]
    pub name: String,
    /// The Agent whose machine it is on.
    pub agent_id: i64,
    /// Where it is on the Agent's machine: an absolute path.
    #[schema(example = "/srv/music/lossless")]
    pub root_path: String,
    /// Whether the roots the Agent last reported allowing still include
    /// this one. While it is `false` the Agent won't write to the library;
    /// the library is kept, waiting for the Agent's configuration to allow
    /// it again or for the library to move.
    pub root_allowed: bool,
    /// Names each Release's folder under the root; `/` separates levels. A
    /// Mirror's files are at its source's paths, so this and the other
    /// settings of paths, tags and covers are the source's there.
    #[schema(example = "{album_artist}/<{year} - >{album}")]
    pub folder_pattern: String,
    /// Names a subfolder for each Medium of a Release that has more than
    /// one. Empty: they share the Release's folder.
    #[schema(example = "CD{disc}")]
    pub medium_pattern: String,
    /// Names each Track's file, without the extension.
    #[schema(example = "{track:02} - {title}")]
    pub track_pattern: String,
    /// Which form of each name goes into paths.
    pub path_variants: Preferences,
    /// Which form of each name goes into tags.
    pub tag_variants: Preferences,
    /// Whether the front cover is embedded in each file.
    pub embed_front_cover: bool,
    /// Whether the front cover is written beside each Holding's files, as
    /// `cover.jpg` (or `.png`, …).
    pub write_cover_sidecar: bool,
    /// How many Holdings it has: the Releases whose files it holds, each
    /// copy of one counted on its own.
    #[schema(example = 214)]
    pub holding_count: i64,
    /// The size of every Holding's files, in bytes: what the server knows
    /// is there, staged Rips and the trash left out.
    #[schema(example = 7516192768_i64)]
    pub holdings_size: i64,
    /// How many of its Holdings have files the Agent can't write, as the
    /// last Scan found: their folders' permissions keep it from retagging,
    /// renaming or removing them. The Holdings list filters by it
    /// (`unwritable`).
    pub unwritable_holding_count: i64,
    /// Its latest Scan, running or ended; `null` before the first.
    pub last_scan: Option<LastScan>,
    /// Trash folders older than this many days, counted from when the last
    /// of their files went there, are removed by themselves; `null` for
    /// never, only on request.
    #[schema(example = 30)]
    pub trash_retention_days: Option<u32>,
    /// What its trash holds, in bytes, as far as the server knows: the
    /// files jobs moved there, until they are removed.
    #[schema(example = 52428800)]
    pub trash_size: i64,
    /// The parts of its tree Scans and verify skip: globs relative to the
    /// root (`*` within a level, `?` one character, `**` any number of
    /// levels), each excluding what it matches and everything inside it.
    #[schema(example = json!(["Audiobooks", "_Incoming"]))]
    pub excluded_paths: Vec<String>,
    /// When it is scanned by itself (#504); `null` for never.
    pub scan_schedule: Option<ScanSchedule>,
    /// When every Holding of it is verified by itself (#504); `null` for
    /// never.
    pub verify_schedule: Option<VerifySchedule>,
    /// Its latest scheduled Scan, and the Found albums of the library
    /// waiting for review; `null` before the first.
    pub scheduled_scan: Option<ScheduledScan>,
    /// Its latest scheduled verify, and what it found; `null` before the
    /// first.
    pub scheduled_verify: Option<ScheduledVerify>,
    /// Its latest verify of every Holding, scheduled or started by hand, in
    /// files; `null` before the first. One of a few Holdings doesn't count.
    pub last_verify: Option<LastVerify>,
    /// The library it follows and how it stands, for a Mirror or a
    /// Transcoded library: nothing but the server changes its files, and its
    /// Holdings don't count as more files of their Releases. `null` for an
    /// ordinary library.
    pub follows: Option<Follows>,
    /// How the dry run stands that says what following another library would
    /// do to the files this one has (`GET …/follow-dry-run`): for an ordinary
    /// library that is to follow, and for one made to follow in a folder that
    /// isn't empty. `null` without one, and once the library has started.
    pub follow_dry_run: Option<FollowDryRunState>,
    /// The libraries that follow it, by id. It can't be deleted while there
    /// are any.
    pub followed_by: Vec<i64>,
    /// The library that followed this one and took over from it
    /// (`POST …/stop-following`): this one can follow that one now, or be
    /// forgotten (`POST …/forget`). `null` when none did, and once this one
    /// follows another.
    #[schema(example = 2)]
    pub taken_over_by: Option<i64>,
    /// For a Mirror, how many Found albums of its source library wait for
    /// review or are ignored: their files aren't mirrored. `null` for any
    /// other library.
    #[schema(example = 2)]
    pub not_followed: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
}

/// A library's latest Scan, in brief: every User sees when it was scanned,
/// while the Scan itself is an Administrator's (`GET /api/scans/{id}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LastScan {
    pub id: i64,
    pub state: ScanState,
    /// Who stopped it, as on the Scan.
    pub stopped_by: Option<StoppedBy>,
    /// How many files its Agent has sent so far.
    pub files: i64,
    pub created_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

/// A library's latest verify of every Holding, in brief: every User sees how
/// it went, while its jobs are an Administrator's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LastVerify {
    pub started_at: DateTime<Utc>,
    /// When the last of its jobs ended; `null` while it is running.
    pub ended_at: Option<DateTime<Utc>>,
    /// The files checked so far, counted as each Holding is done with.
    #[schema(example = 9551)]
    pub files: i64,
    /// The files it was to check. It ends with fewer checked when it was
    /// cancelled, or when a Holding couldn't be verified.
    #[schema(example = 38204)]
    pub files_total: i64,
    /// Of those checked, the files that were as they should be.
    #[schema(example = 9550)]
    pub intact: i64,
    /// Of a Mirror, those that weren't, and have been copied again from its
    /// source since; 0 for other libraries.
    #[schema(example = 1)]
    pub repaired: i64,
}

/// A library's latest scheduled Scan (#504).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ScheduledScan {
    pub scan_id: i64,
    /// The time it was scheduled for.
    pub scheduled_for: DateTime<Utc>,
    pub state: ScanState,
    /// The Found albums it found new, or found with other files, waiting
    /// for review; `null` until it ends.
    pub found_albums: Option<i64>,
    /// The library's Found albums waiting for review now, from any Scan.
    pub waiting: i64,
}

/// A library's latest scheduled verify (#504): a bulk verify of every
/// Holding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ScheduledVerify {
    pub bulk_job_id: i64,
    /// The time it was scheduled for.
    pub scheduled_for: DateTime<Utc>,
    /// Whether every job of it has ended.
    pub ended: bool,
    /// The Holdings it verified whose files' audio isn't what it was. Of a
    /// Mirror, only those that haven't been repaired.
    pub damaged: i64,
    /// The Holdings it verified with files missing. Of a Mirror, only those
    /// that haven't been repaired.
    pub missing: i64,
    /// Of a Mirror, the files that weren't as they should be, and have been
    /// copied again from its source; 0 for other libraries.
    #[schema(example = 0)]
    pub repaired: i64,
    /// Of a Mirror, the files that weren't as they should be, and haven't
    /// been copied again (yet); 0 for other libraries.
    #[schema(example = 0)]
    pub unrepaired: i64,
    /// Of a Mirror, whether what it found is still being copied again:
    /// once it isn't, what is left needs an Administrator.
    pub repairing: bool,
    /// Its jobs that failed or were cancelled.
    pub failed: i64,
}

impl ScheduledVerify {
    /// Whether it found anything to look at.
    pub fn found_problems(&self) -> bool {
        self.damaged + self.missing + self.unrepaired + self.failed > 0
    }
}

impl MediaLibrary {
    /// Its naming patterns, checked when they were saved (by the rules
    /// then: see [`Naming::load`]).
    pub fn naming(&self) -> Result<Naming, ApiError> {
        Naming::load(
            &self.folder_pattern,
            &self.medium_pattern,
            &self.track_pattern,
        )
        .map_err(|error| ApiError::Internal(anyhow::anyhow!("a stored pattern: {error}")))
    }
}

pub(crate) fn default_folder_pattern() -> String {
    naming::DEFAULT_FOLDER_PATTERN.to_owned()
}

pub(crate) fn default_medium_pattern() -> String {
    naming::DEFAULT_MEDIUM_PATTERN.to_owned()
}

pub(crate) fn default_track_pattern() -> String {
    naming::DEFAULT_TRACK_PATTERN.to_owned()
}

fn yes() -> bool {
    true
}

/// How long a Mirror's trash is kept unless it says otherwise.
const MIRROR_RETENTION_DAYS: i32 = 30;

/// A Media library to create, or everything about one to replace. A field
/// left out takes its default.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "name": "Lossless",
    "agent_id": 1,
    "root_path": "/srv/music/lossless",
    "path_variants": ["ja-Latn", "*-Latn"],
    "tag_variants": [],
}))]
pub struct MediaLibraryInput {
    /// Trimmed; 1 to 100 characters, unique ignoring case.
    pub name: String,
    /// An Agent that can host Media libraries.
    pub agent_id: i64,
    /// An absolute path on the Agent's machine, under one of the roots it
    /// allows, and neither inside nor around another library's root on the
    /// same Agent. Trailing and repeated `/` are removed; `..` is refused.
    pub root_path: String,
    /// Default `{album_artist}/<{year} - >{album}`. For a Mirror, this and
    /// the other settings of paths, tags and covers are ignored: they are
    /// its source's.
    #[serde(default = "default_folder_pattern")]
    pub folder_pattern: String,
    /// Default `CD{disc}`; empty for none.
    #[serde(default = "default_medium_pattern")]
    pub medium_pattern: String,
    /// Default `{track:02} - {title}`.
    #[serde(default = "default_track_pattern")]
    pub track_pattern: String,
    /// Default `[]`: the Originals.
    #[serde(default)]
    pub path_variants: Preferences,
    /// Default `[]`: the Originals.
    #[serde(default)]
    pub tag_variants: Preferences,
    /// Default `true`.
    #[serde(default = "yes")]
    pub embed_front_cover: bool,
    /// Default `true`.
    #[serde(default = "yes")]
    pub write_cover_sidecar: bool,
    /// 1 to 3,650: trash folders older than this many days are removed by
    /// themselves; `null` for never, only on request. Left out, `null`, but
    /// for a Mirror 30: what its source removes always goes in the end, so
    /// `null` is refused there (422).
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<u32>)]
    pub trash_retention_days: Option<Option<u32>>,
    /// Globs relative to the root that Scans and verify skip, such as
    /// `Audiobooks/` or `**/_Incoming`: at most 100, a leading or trailing
    /// `/` dropped. Default `[]`.
    #[serde(default)]
    pub excluded_paths: Vec<String>,
    /// When it is scanned by itself; `null` for never. Left out: on create,
    /// never; on replace, it stays as it is. Only an Administrator's.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<ScanSchedule>)]
    pub scan_schedule: Option<Option<ScanSchedule>>,
    /// When every Holding of it is verified by itself; `null` for never.
    /// Left out: on create, never, but a Mirror monthly, on the 1st at 03:00;
    /// on replace, it stays as it is.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<VerifySchedule>)]
    pub verify_schedule: Option<Option<VerifySchedule>>,
    /// Make it follow another library, its source: the server then keeps it
    /// in step with that one, and alone changes its files. On create only,
    /// and fixed from then on: on replace it is left out, or is what the
    /// library has already. Default `null`: an ordinary library.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<FollowsInput>)]
    pub follows: Option<Option<FollowsInput>>,
}

struct Row {
    id: i64,
    name: String,
    agent_id: i64,
    root_path: String,
    folder_pattern: String,
    medium_pattern: String,
    track_pattern: String,
    path_variants: Vec<String>,
    tag_variants: Vec<String>,
    embed_front_cover: bool,
    write_cover_sidecar: bool,
    holding_count: i64,
    holdings_size: i64,
    unwritable_holding_count: i64,
    last_scan_id: Option<i64>,
    last_scan_state: Option<ScanState>,
    last_scan_stopped_by: Option<StoppedBy>,
    last_scan_files: Option<i64>,
    last_scan_created_at: Option<DateTime<Utc>>,
    last_scan_finished_at: Option<DateTime<Utc>>,
    trash_retention_days: Option<i32>,
    trash_size: i64,
    excluded_paths: Vec<String>,
    scan_schedule: Option<serde_json::Value>,
    scan_schedule_set_by: Option<i64>,
    scan_schedule_set_at: Option<DateTime<Utc>>,
    verify_schedule: Option<serde_json::Value>,
    verify_schedule_set_by: Option<i64>,
    verify_schedule_set_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
    /// The Agent's.
    allowed_library_roots: Option<Vec<String>>,
    follows_kind: Option<FollowingKind>,
    follows_source_id: Option<i64>,
    follows_source_name: Option<String>,
    paused: Option<FollowingPause>,
    paused_at: Option<DateTime<Utc>>,
    behind_holdings: Option<i64>,
    behind_files: Option<i64>,
    behind_bytes: Option<i64>,
    behind_since: Option<DateTime<Utc>>,
    in_step_at: Option<DateTime<Utc>>,
    in_step_since: Option<DateTime<Utc>>,
    same_agent: Option<bool>,
    able: Option<bool>,
    max_mbit_per_second: Option<i32>,
    copy_from: Option<i16>,
    copy_to: Option<i16>,
    copied_bytes: Option<f64>,
    copied_seconds: Option<f64>,
    dry_run: Option<FollowDryRunState>,
    followed_by: Vec<i64>,
    taken_over_by: Option<i64>,
    not_followed: Option<i64>,
}

impl TryFrom<Row> for MediaLibrary {
    type Error = ApiError;

    fn try_from(row: Row) -> Result<Self, ApiError> {
        let preferences = |entries: &[String]| {
            Preferences::parse(entries).map_err(|error| {
                ApiError::Internal(anyhow::anyhow!("a stored preference list: {error}"))
            })
        };
        let root_allowed = row
            .allowed_library_roots
            .as_deref()
            .is_some_and(|allowed| roots::allowing(&row.root_path, allowed).is_some());
        let (scan_schedule, verify_schedule) = schedule::shown(
            row.scan_schedule,
            (row.scan_schedule_set_by, row.scan_schedule_set_at),
            row.verify_schedule,
            (row.verify_schedule_set_by, row.verify_schedule_set_at),
        )?;
        Ok(Self {
            id: row.id,
            name: row.name,
            agent_id: row.agent_id,
            root_allowed,
            folder_pattern: row.folder_pattern,
            medium_pattern: row.medium_pattern,
            track_pattern: row.track_pattern,
            path_variants: preferences(&row.path_variants)?,
            tag_variants: preferences(&row.tag_variants)?,
            root_path: row.root_path,
            embed_front_cover: row.embed_front_cover,
            write_cover_sidecar: row.write_cover_sidecar,
            holding_count: row.holding_count,
            holdings_size: row.holdings_size,
            unwritable_holding_count: row.unwritable_holding_count,
            last_scan: match (
                row.last_scan_id,
                row.last_scan_state,
                row.last_scan_created_at,
            ) {
                (Some(id), Some(state), Some(created_at)) => Some(LastScan {
                    id,
                    state,
                    stopped_by: row.last_scan_stopped_by,
                    files: row.last_scan_files.unwrap_or(0),
                    created_at,
                    finished_at: row.last_scan_finished_at,
                }),
                _ => None,
            },
            trash_retention_days: row.trash_retention_days.map(|days| days as u32),
            trash_size: row.trash_size,
            excluded_paths: row.excluded_paths,
            scan_schedule,
            verify_schedule,
            scheduled_scan: None,
            scheduled_verify: None,
            last_verify: None,
            follows: FollowsRow {
                kind: row.follows_kind,
                source_media_library_id: row.follows_source_id,
                source_name: row.follows_source_name,
                paused: row.paused,
                paused_at: row.paused_at,
                behind_holdings: row.behind_holdings,
                behind_files: row.behind_files,
                behind_bytes: row.behind_bytes,
                behind_since: row.behind_since,
                in_step_at: row.in_step_at,
                in_step_since: row.in_step_since,
                same_agent: row.same_agent,
                able: row.able,
                max_mbit_per_second: row.max_mbit_per_second,
                copy_from: row.copy_from,
                copy_to: row.copy_to,
                copied_bytes: row.copied_bytes,
                copied_seconds: row.copied_seconds,
                dry_run: row.dry_run.is_some(),
            }
            .follows(),
            follow_dry_run: row.dry_run,
            followed_by: row.followed_by,
            taken_over_by: row.taken_over_by,
            not_followed: row.not_followed,
            created_at: row.created_at,
            updated_at: row.updated_at,
            revision: row.revision,
        })
    }
}

fn libraries(rows: Vec<Row>) -> Result<Vec<MediaLibrary>, ApiError> {
    rows.into_iter().map(MediaLibrary::try_from).collect()
}

/// Every library, by name; only the Agent `agent_id`'s, if given.
pub async fn list(db: &PgPool, agent_id: Option<i64>) -> Result<Vec<MediaLibrary>, ApiError> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT l.id, l.name, l.agent_id, l.root_path,
               -- A Mirror's are its source's.
               coalesce(ms.folder_pattern, l.folder_pattern) AS "folder_pattern!",
               coalesce(ms.medium_pattern, l.medium_pattern) AS "medium_pattern!",
               coalesce(ms.track_pattern, l.track_pattern) AS "track_pattern!",
               coalesce(ms.path_variants, l.path_variants) AS "path_variants!",
               coalesce(ms.tag_variants, l.tag_variants) AS "tag_variants!",
               coalesce(ms.embed_front_cover, l.embed_front_cover) AS "embed_front_cover!",
               coalesce(ms.write_cover_sidecar, l.write_cover_sidecar) AS "write_cover_sidecar!",
               l.excluded_paths, l.created_at, l.updated_at, l.revision, l.taken_over_by,
               l.scan_schedule, l.scan_schedule_set_by, l.scan_schedule_set_at,
               l.verify_schedule, l.verify_schedule_set_by, l.verify_schedule_set_at,
               a.allowed_library_roots,
               fl.kind AS "follows_kind?: FollowingKind",
               fl.source_media_library_id AS "follows_source_id?",
               fs.name AS "follows_source_name?", fl.paused AS "paused?: FollowingPause",
               fl.paused_at AS "paused_at?", fl.behind_holdings AS "behind_holdings?",
               fl.behind_files AS "behind_files?", fl.behind_bytes AS "behind_bytes?",
               fl.behind_since AS "behind_since?", fl.in_step_at AS "in_step_at?",
               fl.in_step_since AS "in_step_since?",
               fs.agent_id = l.agent_id AS "same_agent?", 'mirrors' = ANY (a.features) AS able,
               fl.max_mbit_per_second, fl.copy_from, fl.copy_to,
               fd.state AS "dry_run?: FollowDryRunState",
               fl.copied_bytes AS "copied_bytes?", fl.copied_seconds AS "copied_seconds?",
               ARRAY(SELECT o.media_library_id FROM following_libraries o
                     WHERE o.source_media_library_id = l.id
                     ORDER BY o.media_library_id) AS "followed_by!",
               CASE WHEN fl.kind = 'mirror' THEN coalesce(n.count, 0) END AS "not_followed?",
               coalesce(h.count, 0) AS "holding_count!",
               coalesce(f.size, 0)::bigint AS "holdings_size!",
               coalesce(u.count, 0) AS "unwritable_holding_count!",
               s.id AS "last_scan_id?", s.state AS "last_scan_state?: ScanState",
               s.stopped_by AS "last_scan_stopped_by?: StoppedBy",
               s.files AS "last_scan_files?", s.created_at AS "last_scan_created_at?",
               s.finished_at AS "last_scan_finished_at?",
               l.trash_retention_days,
               coalesce(t.size, 0)::bigint AS "trash_size!"
        FROM media_libraries l JOIN agents a ON a.id = l.agent_id
        -- Each summed once for every library, not in a subquery per library:
        -- PostgreSQL rarely analyses a table this small, guesses hundreds
        -- of libraries, and prices a sum each high enough to compile the
        -- query (JIT), 100 ms at 20,000 Holdings (#537).
        LEFT JOIN (SELECT media_library_id, count(*) AS count FROM holdings
                   GROUP BY media_library_id) h ON h.media_library_id = l.id
        LEFT JOIN (SELECT media_library_id, sum(size) AS size FROM library_files
                   WHERE holding_id IS NOT NULL GROUP BY media_library_id) f
               ON f.media_library_id = l.id
        LEFT JOIN (SELECT media_library_id, count(DISTINCT holding_id) AS count
                   FROM library_files WHERE writable = false AND holding_id IS NOT NULL
                   GROUP BY media_library_id) u ON u.media_library_id = l.id
        LEFT JOIN (SELECT media_library_id, sum(size) AS size FROM trashed_files
                   GROUP BY media_library_id) t ON t.media_library_id = l.id
        LEFT JOIN following_libraries fl ON fl.media_library_id = l.id
        LEFT JOIN media_libraries fs ON fs.id = fl.source_media_library_id
        LEFT JOIN media_libraries ms ON ms.id = fs.id AND fl.kind = 'mirror'
        LEFT JOIN following_dry_runs fd ON fd.media_library_id = l.id AND fd.state <> 'started'
        LEFT JOIN (SELECT media_library_id, count(*) AS count FROM found_albums
                   WHERE state IN ('pending', 'ignored')
                   GROUP BY media_library_id) n
               ON n.media_library_id = fl.source_media_library_id
        LEFT JOIN LATERAL (
            SELECT id, state, stopped_by, files, created_at, finished_at FROM scans
            WHERE media_library_id = l.id ORDER BY id DESC LIMIT 1
        ) s ON true
        WHERE $1::bigint IS NULL OR l.agent_id = $1
        ORDER BY lower(l.name), l.id
        "#,
        agent_id,
    )
    .fetch_all(db)
    .await?;
    let mut libraries = libraries(rows)?;
    with_runs(db, &mut libraries).await?;
    following::problems::fill_in(db, &mut libraries).await?;
    Ok(libraries)
}

/// Fill in each library's latest scheduled Scan and verify (#504).
async fn with_runs(db: &PgPool, libraries: &mut [MediaLibrary]) -> Result<(), ApiError> {
    let ids: Vec<i64> = libraries.iter().map(|library| library.id).collect();
    let scans = sqlx::query!(
        r#"SELECT DISTINCT ON (s.media_library_id)
                  s.media_library_id, s.id, s.scheduled_for AS "scheduled_for!",
                  s.state AS "state: ScanState",
                  (s.summary ->> 'found_albums')::bigint AS found_albums,
                  (SELECT count(*) FROM found_albums f
                   WHERE f.media_library_id = s.media_library_id AND f.state = 'pending')
                      AS "waiting!"
           FROM scans s
           WHERE s.media_library_id = ANY($1) AND s.scheduled_for IS NOT NULL
           ORDER BY s.media_library_id, s.scheduled_for DESC, s.id DESC"#,
        &ids
    )
    .fetch_all(db)
    .await?;
    let verifies = sqlx::query!(
        r#"SELECT DISTINCT ON (b.media_library_id)
                  b.media_library_id, b.id, b.scheduled_for AS "scheduled_for!"
           FROM bulk_jobs b
           WHERE b.media_library_id = ANY($1) AND b.scheduled_for IS NOT NULL
           ORDER BY b.media_library_id, b.scheduled_for DESC, b.id DESC"#,
        &ids
    )
    .fetch_all(db)
    .await?;
    let mut last_verifies = last_verifies(db, &ids).await?;
    for library in libraries.iter_mut() {
        library.last_verify = last_verifies.remove(&library.id);
        library.scheduled_scan = scans
            .iter()
            .find(|scan| scan.media_library_id == library.id)
            .map(|scan| ScheduledScan {
                scan_id: scan.id,
                scheduled_for: scan.scheduled_for,
                state: scan.state,
                found_albums: scan.found_albums,
                waiting: scan.waiting,
            });
        if let Some(verify) = verifies
            .iter()
            .find(|verify| verify.media_library_id == library.id)
        {
            library.scheduled_verify =
                Some(scheduled_verify(db, verify.id, verify.scheduled_for).await?);
        }
    }
    Ok(())
}

/// The latest verify of every Holding of each of the libraries `ids`, for
/// those that had one: from when it was executed.
async fn last_verifies(db: &PgPool, ids: &[i64]) -> sqlx::Result<HashMap<i64, LastVerify>> {
    let rows = sqlx::query!(
        r#"SELECT b.media_library_id, b.executed_at AS "started_at!",
                  CASE WHEN b.state IN ('executed', 'cancelled') AND i.running = 0
                       THEN coalesce(i.finished_at, b.cancelled_at, b.executed_at) END AS ended_at,
                  i.files AS "files!", i.files_total AS "files_total!", i.intact AS "intact!",
                  (SELECT count(*) FROM bulk_job_items r
                   JOIN following_repairs f ON f.found_by = r.job_id
                   WHERE r.bulk_job_id = b.id) AS "repaired!"
           FROM unnest($1::bigint[]) l (id)
           CROSS JOIN LATERAL (
               SELECT * FROM bulk_jobs
               WHERE media_library_id = l.id AND whole_library AND executed_at IS NOT NULL
               ORDER BY executed_at DESC LIMIT 1) b
           CROSS JOIN LATERAL (
               SELECT coalesce(sum(i.files), 0) AS files_total,
                      coalesce(sum(hj.verified_files), 0) AS files,
                      coalesce(sum(hj.intact_files), 0) AS intact,
                      count(*) FILTER (WHERE j.state IN ('planned', 'queued', 'running'))
                          AS running,
                      max(j.finished_at) AS finished_at
               FROM bulk_job_items i
               LEFT JOIN jobs j ON j.id = i.job_id
               LEFT JOIN holding_jobs hj ON hj.job_id = i.job_id
               WHERE i.bulk_job_id = b.id) i"#,
        ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let verify = LastVerify {
                started_at: row.started_at,
                ended_at: row.ended_at,
                files: row.files,
                files_total: row.files_total,
                intact: row.intact,
                repaired: row.repaired,
            };
            (row.media_library_id, verify)
        })
        .collect())
}

/// How the scheduled verify `bulk_job_id`, for `scheduled_for`, went.
pub async fn scheduled_verify(
    db: &PgPool,
    bulk_job_id: i64,
    scheduled_for: DateTime<Utc>,
) -> Result<ScheduledVerify, ApiError> {
    let row = sqlx::query!(
        r#"SELECT
               (b.state IN ('executed', 'cancelled')
                AND NOT EXISTS (SELECT 1 FROM bulk_job_items i JOIN jobs j ON j.id = i.job_id
                                WHERE i.bulk_job_id = b.id
                                  AND j.state IN ('planned', 'queued', 'running')))
                   AS "ended!",
               (SELECT count(DISTINCT f.holding_id) FROM bulk_job_items i
                JOIN library_files f ON f.verified_by = i.job_id
                WHERE i.bulk_job_id = b.id AND f.verification = 'audio_changed') AS "damaged!",
               (SELECT count(DISTINCT f.holding_id) FROM bulk_job_items i
                JOIN library_files f ON f.verified_by = i.job_id
                WHERE i.bulk_job_id = b.id AND f.verification = 'missing') AS "missing!",
               (SELECT count(*) FROM bulk_job_items i
                JOIN following_repairs r ON r.found_by = i.job_id
                WHERE i.bulk_job_id = b.id) AS "repaired!",
               (SELECT count(*) FROM bulk_job_items i
                JOIN library_files f ON f.verified_by = i.job_id
                JOIN following_libraries l ON l.media_library_id = f.media_library_id
                WHERE i.bulk_job_id = b.id AND f.verification <> 'intact') AS "unrepaired!",
               (SELECT count(*) FROM bulk_job_items i JOIN jobs j ON j.id = i.job_id
                WHERE i.bulk_job_id = b.id AND j.state IN ('failed', 'cancelled')) AS "failed!"
           FROM bulk_jobs b WHERE b.id = $1"#,
        bulk_job_id
    )
    .fetch_one(db)
    .await?;
    Ok(ScheduledVerify {
        bulk_job_id,
        scheduled_for,
        ended: row.ended,
        damaged: row.damaged,
        missing: row.missing,
        repaired: row.repaired,
        unrepaired: row.unrepaired,
        repairing: following::repairs::unsettled(&mut *db.acquire().await?, bulk_job_id).await?,
        failed: row.failed,
    })
}

/// What [`load`] works out besides the library's own row.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sums {
    /// `holding_count`, `holdings_size`, `unwritable_holding_count` and
    /// `trash_size`, for people.
    With,
    /// Those left 0: each reads every Holding or file of the library,
    /// which planning a job or confirming a Found album would otherwise pay
    /// for every time (#537).
    Without,
}

async fn load(
    db: &mut PgConnection,
    id: i64,
    sums: Sums,
) -> Result<Option<MediaLibrary>, ApiError> {
    let row = sqlx::query_as!(
        Row,
        r#"
        SELECT l.id, l.name, l.agent_id, l.root_path,
               -- A Mirror's are its source's.
               coalesce(ms.folder_pattern, l.folder_pattern) AS "folder_pattern!",
               coalesce(ms.medium_pattern, l.medium_pattern) AS "medium_pattern!",
               coalesce(ms.track_pattern, l.track_pattern) AS "track_pattern!",
               coalesce(ms.path_variants, l.path_variants) AS "path_variants!",
               coalesce(ms.tag_variants, l.tag_variants) AS "tag_variants!",
               coalesce(ms.embed_front_cover, l.embed_front_cover) AS "embed_front_cover!",
               coalesce(ms.write_cover_sidecar, l.write_cover_sidecar) AS "write_cover_sidecar!",
               l.excluded_paths, l.created_at, l.updated_at, l.revision, l.taken_over_by,
               l.scan_schedule, l.scan_schedule_set_by, l.scan_schedule_set_at,
               l.verify_schedule, l.verify_schedule_set_by, l.verify_schedule_set_at,
               a.allowed_library_roots,
               fl.kind AS "follows_kind?: FollowingKind",
               fl.source_media_library_id AS "follows_source_id?",
               fs.name AS "follows_source_name?", fl.paused AS "paused?: FollowingPause",
               fl.paused_at AS "paused_at?", fl.behind_holdings AS "behind_holdings?",
               fl.behind_files AS "behind_files?", fl.behind_bytes AS "behind_bytes?",
               fl.behind_since AS "behind_since?", fl.in_step_at AS "in_step_at?",
               fl.in_step_since AS "in_step_since?",
               fs.agent_id = l.agent_id AS "same_agent?", 'mirrors' = ANY (a.features) AS able,
               fl.max_mbit_per_second, fl.copy_from, fl.copy_to,
               fd.state AS "dry_run?: FollowDryRunState",
               fl.copied_bytes AS "copied_bytes?", fl.copied_seconds AS "copied_seconds?",
               ARRAY(SELECT o.media_library_id FROM following_libraries o
                     WHERE o.source_media_library_id = l.id
                     ORDER BY o.media_library_id) AS "followed_by!",
               CASE WHEN $2 AND fl.kind = 'mirror' THEN (
                   SELECT count(*) FROM found_albums n
                   WHERE n.media_library_id = fl.source_media_library_id
                     AND n.state IN ('pending', 'ignored')) END AS "not_followed?",
               CASE WHEN $2 THEN (SELECT count(*) FROM holdings h WHERE h.media_library_id = l.id)
                    ELSE 0 END AS "holding_count!",
               CASE WHEN $2 THEN (SELECT coalesce(sum(f.size), 0) FROM library_files f
                                  WHERE f.media_library_id = l.id AND f.holding_id IS NOT NULL)
                    ELSE 0 END::bigint AS "holdings_size!",
               CASE WHEN $2 THEN (SELECT count(DISTINCT f.holding_id) FROM library_files f
                                  WHERE f.media_library_id = l.id AND f.writable = false
                                    AND f.holding_id IS NOT NULL)
                    ELSE 0 END AS "unwritable_holding_count!",
               s.id AS "last_scan_id?", s.state AS "last_scan_state?: ScanState",
               s.stopped_by AS "last_scan_stopped_by?: StoppedBy",
               s.files AS "last_scan_files?", s.created_at AS "last_scan_created_at?",
               s.finished_at AS "last_scan_finished_at?",
               l.trash_retention_days,
               CASE WHEN $2 THEN (SELECT coalesce(sum(t.size), 0) FROM trashed_files t
                                  WHERE t.media_library_id = l.id)
                    ELSE 0 END::bigint AS "trash_size!"
        FROM media_libraries l JOIN agents a ON a.id = l.agent_id
        LEFT JOIN following_libraries fl ON fl.media_library_id = l.id
        LEFT JOIN media_libraries fs ON fs.id = fl.source_media_library_id
        LEFT JOIN media_libraries ms ON ms.id = fs.id AND fl.kind = 'mirror'
        LEFT JOIN following_dry_runs fd ON fd.media_library_id = l.id AND fd.state <> 'started'
        LEFT JOIN LATERAL (
            SELECT id, state, stopped_by, files, created_at, finished_at FROM scans
            WHERE media_library_id = l.id ORDER BY id DESC LIMIT 1
        ) s ON true
        WHERE l.id = $1
        "#,
        id,
        sums == Sums::With,
    )
    .fetch_optional(db)
    .await?;
    row.map(MediaLibrary::try_from).transpose()
}

/// The library `id`, if there is one.
pub async fn get(db: &PgPool, id: i64) -> Result<Option<MediaLibrary>, ApiError> {
    let library = load(&mut *db.acquire().await?, id, Sums::With).await?;
    let Some(library) = library else {
        return Ok(None);
    };
    let mut libraries = [library];
    with_runs(db, &mut libraries).await?;
    following::problems::fill_in(db, &mut libraries).await?;
    let [library] = libraries;
    Ok(Some(library))
}

/// The library `id`, if there is one, read in the transaction `tx`, as
/// [`get_locked`] does but without locking it. For whoever holds locks
/// already: another connection may be one that those who wait for them have.
pub(crate) async fn get_in(
    tx: &mut PgConnection,
    id: i64,
) -> Result<Option<MediaLibrary>, ApiError> {
    load(tx, id, Sums::Without).await
}

/// The library `id`, if there is one, locked `FOR SHARE` until the
/// transaction `tx` ends: [`replace`] (which locks it `FOR UPDATE`) waits
/// meanwhile, so it can't move while a job is checked against it. For
/// checking against, not for showing: its `holding_count`,
/// `holdings_size`, `unwritable_holding_count` and `trash_size` are 0
/// ([`Sums::Without`]).
pub async fn get_locked(tx: &mut PgConnection, id: i64) -> Result<Option<MediaLibrary>, ApiError> {
    let found = sqlx::query_scalar!("SELECT id FROM media_libraries WHERE id = $1 FOR SHARE", id)
        .fetch_optional(&mut *tx)
        .await?;
    match found {
        Some(_) => load(tx, id, Sums::Without).await,
        None => Ok(None),
    }
}

/// The Agent the library `id` is on.
pub(crate) async fn agent_of(db: &PgPool, id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!("SELECT agent_id FROM media_libraries WHERE id = $1", id)
        .fetch_optional(db)
        .await
}

/// A library's name, normalised to NFC and trimmed. `BadRequest` when
/// nothing is left, it is too long, or it holds control characters.
fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "the Media library's name is empty".to_owned(),
        ));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the Media library's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the Media library's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// `input`, checked as far as it can be without the database: its name,
/// root and patterns normalised.
struct Checked<'a> {
    input: &'a MediaLibraryInput,
    name: String,
    root_path: String,
    excluded_paths: Vec<String>,
}

fn check(input: &MediaLibraryInput) -> Result<Checked<'_>, ApiError> {
    let name = normalise_name(&input.name)?;
    let root_path = roots::normalise(&input.root_path)
        .map_err(|why| ApiError::BadRequest(format!("the root path: {why}")))?;
    Naming::parse(
        &input.folder_pattern,
        &input.medium_pattern,
        &input.track_pattern,
    )
    .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    if input
        .trash_retention_days
        .flatten()
        .is_some_and(|days| !(1..=trash::RETENTION_DAYS_MAX).contains(&days))
    {
        return Err(ApiError::BadRequest(format!(
            "the trash keeps files for 1 to {} days, or until it is emptied by hand",
            trash::RETENTION_DAYS_MAX
        )));
    }
    let mut excluded_paths = Vec::with_capacity(input.excluded_paths.len());
    for pattern in &input.excluded_paths {
        let pattern =
            discurator_protocol::Excluded::normalise(pattern).map_err(ApiError::BadRequest)?;
        if !excluded_paths.contains(&pattern) {
            excluded_paths.push(pattern);
        }
    }
    discurator_protocol::Excluded::parse(&excluded_paths).map_err(ApiError::BadRequest)?;
    Ok(Checked {
        input,
        name,
        root_path,
        excluded_paths,
    })
}

/// The days a trash folder is kept that `input` gives a library: a Mirror
/// (`mirror`) must have some, 30 unless it says, and others keep them for
/// ever unless it does.
fn retention(input: &MediaLibraryInput, mirror: bool) -> Result<Option<i32>, ApiError> {
    match input.trash_retention_days {
        Some(None) if mirror => Err(ApiError::Unprocessable(
            "a Mirror's trash is emptied by itself: say after how many days".to_owned(),
        )),
        None if mirror => Ok(Some(MIRROR_RETENTION_DAYS)),
        days => Ok(days.flatten().map(|days| days as i32)),
    }
}

/// Check that `root_path` may be a library on the Agent `agent_id`, holding
/// the Agent's row locked until the transaction ends so another library
/// can't take an overlapping root meanwhile. `except` is the library being
/// replaced, if any; with `placed`, it stays where it is, and only the
/// overlap is checked again.
async fn check_place(
    tx: &mut PgConnection,
    agent_id: i64,
    root_path: &str,
    except: Option<i64>,
    placed: bool,
) -> Result<(), ApiError> {
    let Some(agent) = sqlx::query!(
        r#"
        SELECT name, can_host_media_libraries, allowed_library_roots
        FROM agents WHERE id = $1 FOR UPDATE
        "#,
        agent_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Err(ApiError::BadRequest(format!(
            "there is no Agent {agent_id}"
        )));
    };
    if !placed {
        if !agent.can_host_media_libraries {
            return Err(ApiError::Unprocessable(format!(
                "the Agent \"{}\" can't host Media libraries",
                agent.name
            )));
        }
        let Some(allowed) = agent.allowed_library_roots else {
            return Err(ApiError::Unprocessable(format!(
                "the Agent \"{}\" hasn't said where it allows Media libraries: connect it, \
                 with allowed_library_roots in its configuration",
                agent.name
            )));
        };
        if roots::allowing(root_path, &allowed).is_none() {
            return Err(ApiError::Unprocessable(if allowed.is_empty() {
                format!(
                    "the Agent \"{}\" doesn't allow Media libraries anywhere: give it \
                     allowed_library_roots in its configuration",
                    agent.name
                )
            } else {
                format!(
                    "the Agent \"{}\" doesn't allow Media libraries in {root_path}, only under {}",
                    agent.name,
                    allowed.join(", ")
                )
            }));
        }
    }
    let others = sqlx::query!(
        r#"
        SELECT name, root_path FROM media_libraries
        WHERE agent_id = $1 AND id IS DISTINCT FROM $2
        ORDER BY root_path
        "#,
        agent_id,
        except,
    )
    .fetch_all(&mut *tx)
    .await?;
    if let Some(other) = others
        .iter()
        .find(|other| roots::overlap(root_path, &other.root_path))
    {
        return Err(ApiError::Conflict(format!(
            "the Media library \"{}\" is in {} on that Agent, which overlaps {root_path}",
            other.name, other.root_path
        )));
    }
    Ok(())
}

/// Create a library. `BadRequest` for a bad name, root path or pattern, or
/// an Agent that doesn't exist; `Unprocessable` for an Agent that can't host
/// libraries or doesn't allow the root; `Conflict` for a name that is taken
/// or a root that overlaps another library's. With `follows`, it starts
/// following that library ([`following::start`]).
pub async fn create(
    db: &PgPool,
    input: &MediaLibraryInput,
    user_id: Option<i64>,
) -> Result<MediaLibrary, ApiError> {
    let checked = check(input)?;
    let follows = input.follows.flatten();
    let mirror = follows.is_some_and(|follows| follows.kind == FollowingKind::Mirror);
    let retention = retention(input, mirror)?;
    // A Mirror is proven intact, unless someone asks otherwise.
    let verify_schedule = match &input.verify_schedule {
        None if mirror => Some(Some(VerifySchedule::monthly())),
        given => given.clone(),
    };
    let mut tx = db.begin().await?;
    check_place(&mut tx, input.agent_id, &checked.root_path, None, false).await?;
    schedule::check(
        &mut tx,
        input.scan_schedule.as_ref(),
        verify_schedule.as_ref(),
    )
    .await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO media_libraries (id, name, agent_id, root_path, folder_pattern,
                                     medium_pattern, track_pattern, path_variants, tag_variants,
                                     embed_front_cover, write_cover_sidecar,
                                     trash_retention_days, excluded_paths)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($13, nextval(pg_get_serial_sequence('media_libraries', 'id'))),
                $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)
        RETURNING id
        "#,
        checked.name,
        input.agent_id,
        checked.root_path,
        input.folder_pattern,
        input.medium_pattern,
        input.track_pattern,
        &entries(&input.path_variants),
        &entries(&input.tag_variants),
        input.embed_front_cover,
        input.write_cover_sidecar,
        retention,
        &checked.excluded_paths,
        history::restore::id(history::Kind::MediaLibrary),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| refused(error, &checked))?;
    if let Some(follows) = &follows {
        following::start(&mut tx, id, follows).await?;
        if mirror {
            // Unused while it follows, whatever the request says.
            settings_of(&mut tx, id, follows.source_media_library_id).await?;
        }
        refuse_scan_schedule(&mut tx, id, input).await?;
        // Its folder may have files already.
        following::dry_run::made(&mut tx, id, follows, user_id).await?;
    }
    schedule::save(
        &mut tx,
        id,
        input.scan_schedule.as_ref(),
        verify_schedule.as_ref(),
        user_id,
    )
    .await?;
    history::Tracker::of_created(history::Kind::MediaLibrary, &[id])
        .record(&mut tx)
        .await?;
    let library = load(&mut tx, id, Sums::With)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(library)
}

/// Replace the library `id`: rename it, change its naming, or move it to
/// another root or Agent, which is checked as for [`create`]. Moving it
/// moves no files: it says where the files are now. Jobs planned before
/// the move name the old root, so they are refused when they would be
/// executed or handed out (`crate::jobs`); planning them again plans them
/// at the new root. Holdings (#56) will say what moving means for the files
/// they record. `NotFound` if there is no such library, `PreconditionFailed`
/// when `expected` doesn't hold; otherwise errors as for [`create`].
pub async fn replace(
    db: &PgPool,
    id: i64,
    input: &MediaLibraryInput,
    expected: Expected<'_>,
    user_id: Option<i64>,
) -> Result<MediaLibrary, ApiError> {
    let checked = check(input)?;
    let mut tx = db.begin().await?;
    let current = sqlx::query!(
        "SELECT agent_id, root_path, revision FROM media_libraries WHERE id = $1 FOR UPDATE",
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    expected.check("Media library", current.revision)?;
    let history = history::Tracker::of(&mut tx, history::Kind::MediaLibrary, &[id]).await?;
    let follows = sqlx::query!(
        r#"SELECT kind AS "kind: FollowingKind", source_media_library_id
           FROM following_libraries WHERE media_library_id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let as_it_is = match (input.follows, &follows) {
        (None, _) | (Some(None), None) => true,
        (Some(Some(wanted)), Some(it)) => wanted.same(it.kind, it.source_media_library_id),
        _ => false,
    };
    if !as_it_is {
        return Err(ApiError::Unprocessable(
            "what a Media library follows is fixed when it is made".to_owned(),
        ));
    }
    let mirror = follows.is_some_and(|follows| follows.kind == FollowingKind::Mirror);
    let retention = retention(input, mirror)?;
    refuse_scan_schedule(&mut tx, id, input).await?;
    // A library staying where it is may be edited even when its Agent has
    // stopped allowing its root, so it can be renamed while it waits.
    let placed = current.agent_id == input.agent_id && current.root_path == checked.root_path;
    if !placed && following::dry_run::unfinished(&mut tx, id).await? {
        return Err(ApiError::Conflict(
            "what following another Media library would do to the files in its folder is being \
             worked out, or waits to be confirmed: stop or discard that before moving the Media \
             library"
                .to_owned(),
        ));
    }
    check_place(
        &mut tx,
        input.agent_id,
        &checked.root_path,
        Some(id),
        placed,
    )
    .await?;
    schedule::check(
        &mut tx,
        input.scan_schedule.as_ref(),
        input.verify_schedule.as_ref(),
    )
    .await?;
    sqlx::query!(
        r#"
        UPDATE media_libraries SET
            name = $2, agent_id = $3, root_path = $4,
            -- A Mirror's are its source's: what the request says of them is
            -- left alone ($14).
            folder_pattern = CASE WHEN $14 THEN folder_pattern ELSE $5 END,
            medium_pattern = CASE WHEN $14 THEN medium_pattern ELSE $6 END,
            track_pattern = CASE WHEN $14 THEN track_pattern ELSE $7 END,
            path_variants = CASE WHEN $14 THEN path_variants ELSE $8 END,
            tag_variants = CASE WHEN $14 THEN tag_variants ELSE $9 END,
            embed_front_cover = CASE WHEN $14 THEN embed_front_cover ELSE $10 END,
            write_cover_sidecar = CASE WHEN $14 THEN write_cover_sidecar ELSE $11 END,
            trash_retention_days = $12, excluded_paths = $13,
            updated_at = now(),
            revision = revision + 1
        WHERE id = $1
        "#,
        id,
        checked.name,
        input.agent_id,
        checked.root_path,
        input.folder_pattern,
        input.medium_pattern,
        input.track_pattern,
        &entries(&input.path_variants),
        &entries(&input.tag_variants),
        input.embed_front_cover,
        input.write_cover_sidecar,
        retention,
        &checked.excluded_paths,
        mirror,
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| refused(error, &checked))?;
    schedule::save(
        &mut tx,
        id,
        input.scan_schedule.as_ref(),
        input.verify_schedule.as_ref(),
        user_id,
    )
    .await?;
    if let Some(follows) = &input.follows.flatten() {
        following::limit(&mut tx, id, follows).await?;
    }
    history.record(&mut tx).await?;
    let library = load(&mut tx, id, Sums::With)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(library)
}

/// The library `id`, in `tx`, which has it locked, follows another from now
/// on: a Scan schedule goes, and a trash that is emptied by itself, and a
/// verify every month, are a Mirror's unless it has others.
pub(crate) async fn now_follows(tx: &mut PgConnection, id: i64) -> Result<(), ApiError> {
    sqlx::query!(
        "UPDATE media_libraries
         SET trash_retention_days = coalesce(trash_retention_days, $2),
             scan_schedule = NULL, scan_schedule_set_by = NULL, scan_schedule_set_at = NULL,
             taken_over_by = NULL,
             verify_schedule_set_at = CASE WHEN verify_schedule IS NULL THEN now()
                                           ELSE verify_schedule_set_at END,
             verify_schedule = coalesce(verify_schedule, $3),
             updated_at = now(), revision = revision + 1
         WHERE id = $1",
        id,
        MIRROR_RETENTION_DAYS,
        VerifySchedule::monthly().stored(),
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// The library `id` took over from its source `source_id`, in `tx`, which has
/// both locked: it is saved, with the source's patterns, tag and cover
/// settings if they are its own from now on (`settings`).
pub(crate) async fn took_over(
    tx: &mut PgConnection,
    id: i64,
    source_id: i64,
    settings: bool,
) -> Result<(), ApiError> {
    if settings {
        settings_of(tx, id, source_id).await?;
    }
    sqlx::query!(
        "UPDATE media_libraries SET updated_at = now(), revision = revision + 1 WHERE id = $1",
        id
    )
    .execute(tx)
    .await?;
    Ok(())
}

/// Give the library `id` the patterns, tag and cover settings of `source_id`.
async fn settings_of(tx: &mut PgConnection, id: i64, source_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE media_libraries l SET
             folder_pattern = s.folder_pattern, medium_pattern = s.medium_pattern,
             track_pattern = s.track_pattern, path_variants = s.path_variants,
             tag_variants = s.tag_variants, embed_front_cover = s.embed_front_cover,
             write_cover_sidecar = s.write_cover_sidecar
         FROM media_libraries s WHERE l.id = $1 AND s.id = $2",
        id,
        source_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// `Conflict` for a Scan schedule given to the library `id` when it follows
/// another: its files are the server's own work, so there is nothing to
/// find.
async fn refuse_scan_schedule(
    tx: &mut PgConnection,
    id: i64,
    input: &MediaLibraryInput,
) -> Result<(), ApiError> {
    match input.scan_schedule {
        Some(Some(_)) => following::refuse_change_of(tx, id).await,
        _ => Ok(()),
    }
}

/// What deleting a library changed besides.
pub struct Deleted {
    pub agent_id: i64,
    /// The Collections it was the default library of, which have none now.
    pub collections: Vec<i64>,
    /// Jobs planned in it that nobody had started, which never can now, for
    /// the caller to stop.
    pub planned: Vec<i64>,
}

/// Delete the library `id`; the files in its folder stay where they are.
/// `NotFound` if there is none, `Conflict` while others follow it, or
/// something is under way in it, or it has more Holdings than
/// `forget_holdings` says ([`deletion`]). One that follows another goes with
/// its Holdings unasked, whose files its source has.
pub async fn delete(
    db: &PgPool,
    id: i64,
    forget_holdings: Option<i64>,
) -> Result<Deleted, ApiError> {
    let mut tx = db.begin().await?;
    // Before the library's row, as the jobs that end in it take them.
    crate::holdings::lock_library(&mut tx, id).await?;
    let follows = sqlx::query_scalar!(
        "SELECT source_media_library_id FROM following_libraries WHERE media_library_id = $1",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .is_some();
    let holdings = if follows {
        Holdings::Go
    } else {
        Holdings::Told(forget_holdings)
    };
    let deleted = delete_in(&mut tx, id, holdings).await?;
    tx.commit().await?;
    Ok(deleted)
}

/// Forget the library `id`, which `new_id` took over from, with its Holdings
/// and the Rips staged in it, in `tx`, which has both libraries' locks. An
/// error as for [`delete`].
pub(crate) async fn forget_in(
    tx: &mut PgConnection,
    id: i64,
    new_id: i64,
) -> Result<Deleted, ApiError> {
    // A later finish mustn't look for these.
    sqlx::query!(
        "UPDATE rips r SET staged_extras = '[]'
         WHERE r.staged_extras <> '[]'
           AND EXISTS (SELECT 1 FROM library_files f
                       WHERE f.rip_id = r.id AND f.media_library_id = $1
                         AND f.holding_id IS NULL)",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM library_files WHERE media_library_id = $1 AND holding_id IS NULL",
        id
    )
    .execute(&mut *tx)
    .await?;
    // One that this library itself took over from.
    sqlx::query!(
        "UPDATE media_libraries SET taken_over_by = $2 WHERE taken_over_by = $1 AND id <> $2",
        id,
        new_id,
    )
    .execute(&mut *tx)
    .await?;
    delete_in(tx, id, Holdings::Go).await
}

/// Whether a library's Holdings go with it.
enum Holdings {
    /// Whatever it has: whoever asks knows what they are.
    Go,
    /// If it has no more than this, and nothing is in the way
    /// ([`deletion::check`]).
    Told(Option<i64>),
}

/// Delete the library `id`, in `tx`, which has its lock.
async fn delete_in(
    tx: &mut PgConnection,
    id: i64,
    holdings: Holdings,
) -> Result<Deleted, ApiError> {
    let collections = sqlx::query_scalar!(
        r#"
        SELECT id FROM collections WHERE default_media_library_id = $1
        ORDER BY id FOR UPDATE
        "#,
        id,
    )
    .fetch_all(&mut *tx)
    .await?;
    sqlx::query!(
        "SELECT id FROM media_libraries WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?;
    // The Collections it is the default of lose it.
    let mut history = history::Tracker::of(&mut *tx, history::Kind::MediaLibrary, &[id]).await?;
    history
        .before(&mut *tx, history::Kind::Collection, &collections)
        .await?;
    let followers = following::followers(&mut *tx, id).await?;
    if !followers.is_empty() {
        return Err(ApiError::Conflict(format!(
            "{} the Media library: delete what follows it first",
            following::follow(&followers)
        )));
    }
    let mut planned = Vec::new();
    if let Holdings::Told(forget_holdings) = holdings {
        deletion::check(&mut *tx, id, forget_holdings).await?;
        planned = sqlx::query_scalar!(
            "SELECT id FROM jobs
             WHERE $1 IN (media_library_id, source_media_library_id) AND state = 'planned'
             ORDER BY id",
            id
        )
        .fetch_all(&mut *tx)
        .await?;
    }
    // With their files' rows; the files stay on the disk.
    sqlx::query!("DELETE FROM holdings WHERE media_library_id = $1", id)
        .execute(&mut *tx)
        .await?;
    let agent_id = sqlx::query_scalar!(
        "DELETE FROM media_libraries WHERE id = $1 RETURNING agent_id",
        id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| match error {
        sqlx::Error::Database(error)
            if matches!(
                error.constraint(),
                Some(
                    crate::holdings::HOLDINGS_MEDIA_LIBRARY_FKEY
                        | crate::holdings::LIBRARY_FILES_MEDIA_LIBRARY_FKEY
                )
            ) =>
        {
            ApiError::Conflict(
                "the Media library has Holdings or staged Rips, whose files the server would \
                 forget"
                    .to_owned(),
            )
        }
        error => error.into(),
    })?
    .ok_or(ApiError::NotFound)?;
    history.record(tx).await?;
    Ok(Deleted {
        agent_id,
        collections,
        planned,
    })
}

/// Store the roots the Agent `agent_id` reported allowing libraries under.
/// Returns `None` when they are the ones it had already, else the ids of
/// its libraries whose `root_allowed` changed with them.
pub async fn report_roots(
    db: &PgPool,
    agent_id: i64,
    allowed: &[String],
) -> Result<Option<Vec<i64>>, sqlx::Error> {
    let mut tx = db.begin().await?;
    let Some(before) = sqlx::query_scalar!(
        "SELECT allowed_library_roots FROM agents WHERE id = $1 FOR UPDATE",
        agent_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    if before.as_deref() == Some(allowed) {
        return Ok(None);
    }
    sqlx::query!(
        "UPDATE agents SET allowed_library_roots = $2 WHERE id = $1",
        agent_id,
        allowed,
    )
    .execute(&mut *tx)
    .await?;
    let libraries = sqlx::query!(
        "SELECT id, name, root_path FROM media_libraries WHERE agent_id = $1 ORDER BY id",
        agent_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let was_allowed = |root: &str| {
        before
            .as_deref()
            .is_some_and(|before| roots::allowing(root, before).is_some())
    };
    let mut changed = Vec::new();
    for library in libraries {
        let allowed_now = roots::allowing(&library.root_path, allowed).is_some();
        if allowed_now != was_allowed(&library.root_path) {
            if allowed_now {
                tracing::info!(
                    agent = agent_id,
                    library = library.id,
                    root = library.root_path,
                    "the Agent allows the Media library's root again"
                );
            } else {
                tracing::warn!(
                    agent = agent_id,
                    library = library.id,
                    name = library.name,
                    root = library.root_path,
                    "the Agent no longer allows the Media library's root; it is kept, but \
                     nothing will be written to it"
                );
            }
            changed.push(library.id);
        }
    }
    Ok(Some(changed))
}

/// How many libraries the Agent `agent_id` has.
pub async fn count_on_agent(db: &mut PgConnection, agent_id: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM media_libraries WHERE agent_id = $1"#,
        agent_id,
    )
    .fetch_one(db)
    .await
}

fn entries(preferences: &Preferences) -> Vec<String> {
    preferences
        .entries()
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// The error for a refused insert or update: `Conflict` for a name or root
/// that is taken, `BadRequest` for an Agent that doesn't exist.
fn refused(error: sqlx::Error, checked: &Checked) -> ApiError {
    let constraint = match &error {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    };
    match constraint {
        Some("media_libraries_name") => ApiError::Conflict(format!(
            "a Media library named \"{}\" already exists",
            checked.name
        )),
        Some("media_libraries_root") => ApiError::Conflict(format!(
            "another Media library on that Agent is in {}",
            checked.root_path
        )),
        Some("media_libraries_agent_id_fkey") => {
            ApiError::BadRequest(format!("there is no Agent {}", checked.input.agent_id))
        }
        _ => error.into(),
    }
}

/// Naming settings to preview, saved in a library or not.
pub struct PreviewSettings<'a> {
    pub naming: &'a Naming,
    pub path_variants: &'a Preferences,
    pub tag_variants: &'a Preferences,
    pub holding: Option<NonZeroU32>,
}

/// What a library would make of a Release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Preview {
    /// The Release's folder, relative to the library's root.
    #[schema(example = "Utada Hikaru/1999 - First Love")]
    pub folder: String,
    /// One per Track, in Medium and then Track order.
    pub files: Vec<PreviewFile>,
    /// Paths more than one Track would get, ignoring case. Empty, normally.
    pub collisions: Vec<String>,
}

/// What a library would make of one Track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PreviewFile {
    pub medium_id: i64,
    pub track_id: i64,
    /// Relative to the library's root, with the Release's folder, in the
    /// forms the path Variant preferences pick.
    #[schema(example = "Utada Hikaru/1999 - First Love/01 - Automatic.flac")]
    pub path: String,
    /// The names in its tags, in the forms the tag Variant preferences
    /// pick.
    pub tags: TagNames,
}

/// The names that go into a Track's tags. `jobs::tags` maps them, and the
/// rest of the catalogue's fields, to Vorbis comments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct TagNames {
    #[schema(example = "First Love")]
    pub album: String,
    #[schema(example = "宇多田ヒカル")]
    pub album_artist: String,
    #[schema(example = "Automatic")]
    pub title: String,
    /// The Track's Artist credit, or else the Release's.
    #[schema(example = "宇多田ヒカル")]
    pub artist: String,
    /// The Medium's own title, if it has one.
    pub disc_subtitle: Option<String>,
}

/// What `settings` would make of the Release `release_id`. `NotFound` if
/// there is no such Release.
pub async fn preview(
    db: &PgPool,
    release_id: i64,
    settings: PreviewSettings<'_>,
) -> Result<Preview, ApiError> {
    let release = releases::load(&mut *db.acquire().await?, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let Layout {
        folder,
        files,
        collisions,
    } = settings
        .naming
        .render(&release, settings.path_variants, settings.holding);
    let tags = settings.tag_variants;
    let mut tracks = release
        .media
        .iter()
        .flat_map(|medium| medium.tracks.iter().map(move |track| (medium, track)));
    let files = files
        .into_iter()
        .map(|file| {
            let (medium, track) = tracks.next().expect("a file per Track");
            PreviewFile {
                medium_id: file.medium_id,
                track_id: file.track_id,
                path: file.path,
                tags: TagNames {
                    album: release.title.resolve(tags).value().to_owned(),
                    album_artist: release.artist_credit.resolve(tags),
                    title: track.title.resolve(tags).value().to_owned(),
                    artist: track
                        .artist_credit
                        .as_ref()
                        .unwrap_or(&release.artist_credit)
                        .resolve(tags),
                    disc_subtitle: medium
                        .title
                        .as_ref()
                        .map(|title| title.resolve(tags).value().to_owned()),
                },
            }
        })
        .collect();
    Ok(Preview {
        folder,
        files,
        collisions,
    })
}
