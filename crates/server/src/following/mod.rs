//! Following libraries: Media libraries the server keeps in step with
//! another one, their source library (ADR 0021, #1170; GLOSSARY: Following
//! library, Source library, Mirror, Transcoded library, Removed Holding).
//!
//! - **What follows what** is a row of `following_libraries` per following
//!   library: its kind and its source, fixed when it starts ([`start`]), and
//!   how it stands. Only a Mirror that takes over changes that
//!   ([`taking_over`], #1177): its own row goes, and others' name it instead. The source is always an ordinary library, so there are
//!   no chains.
//! - **Nothing else changes a following library's files.** [`refuses`] is the
//!   one rule: only the kinds of job it names run there. Every job goes
//!   through it when it is made, executed and handed out (`crate::jobs`), so a new kind
//!   is refused until it is let in here, and the server's own jobs are held
//!   to it as well. What makes no job at once, or would do half its work
//!   before it did, asks [`refuse_change`] first. Both name the source
//!   library to change instead.
//! - **Its Holdings are the source's again,** so they don't count as more
//!   files of their Releases: whatever asks what a Release has, or changes
//!   files because a Release changed, reads the view `ordinary_holdings`.
//! - **What it lacks** is worked out by [`compare::compare`] from the rows
//!   of both libraries, in a fixed number of queries ([`load`]), and kept on
//!   its row ([`check`]), so showing a library costs nothing. [`changed`]
//!   asks again, in the background, after anything that can change the
//!   answer; an hourly sweep ([`start_checking`]) catches what was missed.
//! - **Bringing a Mirror in step** is [`work`]'s: one job per Holding, each
//!   planned by [`mirror`] when the one before it has ended. One on another
//!   Agent than its source is sent what it lacks
//!   ([`crate::transfers::follow`], #1171), no faster than its highest speed
//!   ([`speed`]) and only in its hours ([`hours`], #1175). What is on its way
//!   when it is to stop is kept, to carry on from ([`hold`]).
//! - **A large removal waits for an Administrator** ([`pause`], #1172), who
//!   also sees what else needs one ([`problems`]) and can have it tried again
//!   now ([`try_again`]).
//! - **A folder that has files already** ([`dry_run`], #1176) is read
//!   first, and an Administrator confirms what would become of them.
//! - **Removed Holdings.** A Holding a following library no longer has is
//!   kept as a `removed_holdings` row with its files ([`forget`]), until
//!   those are gone from the disk and the trash.

pub mod adopt;
pub mod compare;
pub mod dry_run;
pub(crate) mod hold;
pub mod hours;
pub mod lacking;
pub mod mirror;
pub mod pause;
pub mod problems;
pub mod repairs;
pub mod restorable;
pub mod restore;
pub(crate) mod speed;
pub mod standing;
pub mod taking_over;
pub mod work;

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use chrono::{DateTime, Local, Utc};
use discurator_protocol::FEATURE_METADATA_ONLY;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use self::{
    compare::{Difference, OwnHolding, Removed, Side, SourceHolding, Subject},
    hours::{CopyingHours, Estimate},
    pause::{LastAnswer, Removals},
    problems::Problem,
    repairs::Repair,
};
use crate::{
    AppState,
    error::ApiError,
    events::LiveEvent,
    holdings::{LibraryFileKind, lock_library},
    jobs::{Change, JobKind},
    media_libraries::MediaLibrary,
};

/// How often every following library is compared again, in case a change was
/// missed.
const SWEEP: Duration = Duration::from_secs(60 * 60);

/// How soon following libraries are brought in step.
#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How often to look whether any has work due.
    pub look: Duration,
    /// How long after a change of its source a library is looked at, so that
    /// several quick edits make one round.
    pub settle: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            look: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }
    }
}

/// How a library follows its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "following_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FollowingKind {
    /// A Mirror: byte-identical copies at the source's own paths.
    Mirror,
    /// A Transcoded library: lossy files converted from the source's
    /// lossless ones. Can't be made yet.
    Transcoded,
}

impl FollowingKind {
    /// As people read it, with its article.
    fn name(self) -> &'static str {
        match self {
            Self::Mirror => "a Mirror",
            Self::Transcoded => "a Transcoded library",
        }
    }
}

/// How a following library stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FollowingState {
    /// It has everything its source has, and nothing else.
    InStep,
    /// It lacks what `behind` counts.
    Behind,
    /// It waits for an Administrator, and nothing is brought or removed
    /// meanwhile.
    Paused,
}

/// Why a following library is paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "following_pause", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FollowingPause {
    /// Too many of its Holdings would be removed at once: an Administrator says
    /// whether they go or stay.
    LargeRemoval,
}

/// What keeps a following library from being brought in step, though it
/// isn't paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HeldBack {
    /// Its Agent is older than Mirrors: upgrade it.
    AgentOutdated,
    /// It lacks files, and is outside the hours it may copy in: it goes on
    /// at `copying_starts_at`.
    OutsideHours,
    /// Its folder is being looked at before anything is brought, or has files
    /// that an Administrator says what is to become of: see `follow_dry_run`
    /// and `GET …/follow-dry-run`.
    DryRun,
}

/// What a following library lacks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Behind {
    /// Holdings that aren't as the source's: missing, with files missing,
    /// outdated or at other paths, or no longer the source's.
    #[schema(example = 3)]
    pub holdings: i64,
    /// Their files that something is to be done about.
    #[schema(example = 41)]
    pub files: i64,
    /// How much is to be brought from the source, in bytes: the size of the
    /// files missing or outdated, but without the audio of those whose tags
    /// or cover alone changed, where that isn't sent.
    #[schema(example = 1288490188_i64)]
    pub bytes: i64,
}

impl Behind {
    pub fn of(differences: &[Difference]) -> Self {
        Self {
            holdings: differences.len() as i64,
            files: differences.iter().map(|it| it.files.len() as i64).sum(),
            bytes: differences
                .iter()
                .flat_map(|it| &it.files)
                .map(|file| file.bytes() as i64)
                .sum(),
        }
    }
}

/// What a Media library follows, and how it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Follows {
    pub kind: FollowingKind,
    /// Its source library. This and the kind never change.
    pub source_media_library_id: i64,
    pub state: FollowingState,
    /// What it lacks; all 0 while it is in step.
    pub behind: Behind,
    /// Since when it has been behind without once being in step; `null`
    /// while it is in step.
    pub behind_since: Option<DateTime<Utc>>,
    /// When it was last seen in step; `null` before the first time.
    pub in_step_at: Option<DateTime<Utc>>,
    /// Since when it has been in step without once being behind; `null`
    /// while it isn't in step.
    pub in_step_since: Option<DateTime<Utc>>,
    /// Why it is paused; `null` while it isn't.
    pub paused: Option<FollowingPause>,
    pub paused_at: Option<DateTime<Utc>>,
    /// While it is paused, what would be removed (`GET …/removals`).
    pub removals: Option<Removals>,
    /// How many Holdings it keeps though the source has them no longer.
    #[schema(example = 0)]
    pub kept_holdings: i64,
    /// What an Administrator answered when it was paused last; `null` if it
    /// never was.
    pub last_answer: Option<LastAnswer>,
    /// What needs an Administrator; empty for nothing.
    pub problems: Vec<Problem>,
    /// The latest files, 20 at most, that a verify found weren't as they
    /// should be and that were copied again from the source; the last first.
    /// Repairs that keep coming back mean a failing disk.
    pub repairs: Vec<Repair>,
    /// What keeps it from being brought in step; `null` for nothing.
    pub held_back: Option<HeldBack>,
    /// The highest speed its files are copied at, in Mbit/s; `null` for no
    /// limit. Not used while it is on its source's Agent.
    #[schema(example = 20)]
    pub max_mbit_per_second: Option<u32>,
    /// The hours its files are copied in; `null` for any time. Not used
    /// while it is on its source's Agent.
    pub copying_hours: Option<CopyingHours>,
    /// Outside those hours, when copying may start again; `null` within
    /// them.
    pub copying_starts_at: Option<DateTime<Utc>>,
    /// How long what it lacks takes to copy; `null` while nothing is to be
    /// copied, while it is paused, and until a speed has been seen.
    pub estimate: Option<Estimate>,
    /// It is on its source's Agent, so it isn't an offsite copy: whatever
    /// happens to that machine happens to both.
    pub same_agent: bool,
    /// The source's name, for saying what to change instead.
    #[serde(skip)]
    pub(crate) source_name: String,
}

/// What a Media library is to follow, and how.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FollowsInput {
    /// `mirror`: `transcoded` can't be made yet.
    pub kind: FollowingKind,
    /// An ordinary Media library: one that follows no other.
    pub source_media_library_id: i64,
    /// The highest speed files are copied to a Mirror on another Agent at, 2
    /// to 10,000 Mbit/s, on each of the two ways: from the source's Agent to
    /// the server, and from there to the Mirror's. `null` for no limit; left
    /// out, as it is (none for a new one). Transfers someone starts aren't
    /// limited.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<u32>, minimum = 2, maximum = 10000, example = 20)]
    pub max_mbit_per_second: Option<Option<u32>>,
    /// The hours files are copied to a Mirror on another Agent in. Outside
    /// them none are, and what is under way stops, to carry on from there;
    /// renames and removals go on. `null` for any time; left out, as it is
    /// (any time for a new one).
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<CopyingHours>)]
    pub copying_hours: Option<Option<CopyingHours>>,
}

impl FollowsInput {
    /// Whether both say to follow the same library in the same way.
    pub(crate) fn same(&self, kind: FollowingKind, source_id: i64) -> bool {
        self.kind == kind && self.source_media_library_id == source_id
    }

    /// Whether it asks for a limit, which only copying to another Agent has.
    fn limits(&self) -> bool {
        self.max_mbit_per_second.flatten().is_some() || self.copying_hours.flatten().is_some()
    }
}

/// A `follows` as a query reads it, from a left join.
pub(crate) struct FollowsRow {
    pub kind: Option<FollowingKind>,
    pub source_media_library_id: Option<i64>,
    pub source_name: Option<String>,
    pub paused: Option<FollowingPause>,
    pub paused_at: Option<DateTime<Utc>>,
    pub behind_holdings: Option<i64>,
    pub behind_files: Option<i64>,
    pub behind_bytes: Option<i64>,
    pub behind_since: Option<DateTime<Utc>>,
    pub in_step_at: Option<DateTime<Utc>>,
    pub in_step_since: Option<DateTime<Utc>>,
    pub same_agent: Option<bool>,
    /// Whether its Agent has [`discurator_protocol::FEATURE_MIRRORS`].
    pub able: Option<bool>,
    /// Whether it has a dry run that hasn't ended ([`dry_run`]).
    pub dry_run: bool,
    pub max_mbit_per_second: Option<i32>,
    pub copy_from: Option<i16>,
    pub copy_to: Option<i16>,
    pub copied_bytes: Option<f64>,
    pub copied_seconds: Option<f64>,
}

impl FollowsRow {
    pub fn follows(self) -> Option<Follows> {
        let behind = Behind {
            holdings: self.behind_holdings?,
            files: self.behind_files?,
            bytes: self.behind_bytes?,
        };
        let same_agent = self.same_agent?;
        let now = Utc::now();
        let max_mbit_per_second = self.max_mbit_per_second.map(|max| max as u32);
        let copying_hours = CopyingHours::of(self.copy_from, self.copy_to);
        // What counts of the two.
        let max = max_mbit_per_second.filter(|_| !same_agent);
        let hours = copying_hours.filter(|_| !same_agent);
        let copying_starts_at = hours.and_then(|hours| hours.opens_at(&Local, now));
        let held_back = if self.able != Some(true) {
            Some(HeldBack::AgentOutdated)
        } else if self.dry_run {
            Some(HeldBack::DryRun)
        } else if copying_starts_at.is_some() && behind.bytes > 0 {
            Some(HeldBack::OutsideHours)
        } else {
            None
        };
        let seen = (self.copied_bytes?, self.copied_seconds?);
        let estimate = match self.paused {
            // How much of it is there already isn't known yet.
            _ if self.dry_run => None,
            Some(_) => None,
            None => hours::estimate(behind.bytes, seen, max, hours, &Local, now),
        };
        let state = state_of(self.paused, &behind);
        Some(Follows {
            kind: self.kind?,
            source_media_library_id: self.source_media_library_id?,
            state,
            behind,
            behind_since: self.behind_since,
            in_step_at: self.in_step_at,
            in_step_since: self
                .in_step_since
                .filter(|_| state == FollowingState::InStep),
            paused: self.paused,
            paused_at: self.paused_at,
            // These are filled in after ([`problems::fill_in`]).
            removals: None,
            kept_holdings: 0,
            last_answer: None,
            problems: Vec::new(),
            repairs: Vec::new(),
            held_back,
            max_mbit_per_second,
            copying_hours,
            copying_starts_at,
            estimate,
            same_agent,
            source_name: self.source_name?,
        })
    }
}

fn state_of(paused: Option<FollowingPause>, behind: &Behind) -> FollowingState {
    match paused {
        Some(_) => FollowingState::Paused,
        None if behind.holdings > 0 => FollowingState::Behind,
        None => FollowingState::InStep,
    }
}

fn why(name: &str, kind: FollowingKind, source: &str) -> String {
    format!(
        "\"{name}\" is {} of \"{source}\", and the server alone changes its files: change \
         \"{source}\" instead",
        kind.name()
    )
}

/// Why a job of `kind` can't be in `library`, if it can't: it follows
/// another, and the job isn't one of those that leave a following library's
/// files as its source has them. A kind not named here is refused. Or it is
/// one of those of a following library, and this one is none any longer
/// ([`taking_over`]).
pub(crate) fn refuses(library: &MediaLibrary, kind: JobKind) -> Option<String> {
    let Some(follows) = &library.follows else {
        return work::is_own_job(kind).then(|| {
            format!(
                "\"{}\" follows no other Media library any longer",
                library.name
            )
        });
    };
    let allowed = matches!(
        kind,
        // Its own.
        JobKind::MirrorHolding
            | JobKind::MirrorRemoval
            // Only read files.
            | JobKind::FollowDryRun
            | JobKind::HoldingVerify
            // Only lists folders, before a copy out of it: a bulk job that
            // changes files is refused before it gets there.
            | JobKind::BulkSurvey
            | JobKind::SettleCutOff
            // Copying out of it to a library on another Agent. (On one
            // Agent the job is the other library's.)
            | JobKind::TransferUpload
            // Removes only what a fetch of the Agent's left.
            | JobKind::TransferClearParts
            // Removes only what is in the trash.
            | JobKind::EmptyTrash
    );
    (!allowed).then(|| why(&library.name, follows.kind, &follows.source_name))
}

/// A 409 naming the source library, if `library` follows one: for what
/// changes its files without making a job at once ([`refuses`] has the
/// jobs).
pub(crate) fn refuse_change(library: &MediaLibrary) -> Result<(), ApiError> {
    match &library.follows {
        Some(follows) => Err(ApiError::Conflict(why(
            &library.name,
            follows.kind,
            &follows.source_name,
        ))),
        None => Ok(()),
    }
}

/// [`refuse_change`], for the library `library_id`, if there is one.
pub(crate) async fn refuse_change_of(
    db: &mut PgConnection,
    library_id: i64,
) -> Result<(), ApiError> {
    let follows = sqlx::query!(
        r#"SELECT f.kind AS "kind: FollowingKind", l.name, s.name AS source
           FROM following_libraries f
           JOIN media_libraries l ON l.id = f.media_library_id
           JOIN media_libraries s ON s.id = f.source_media_library_id
           WHERE f.media_library_id = $1"#,
        library_id
    )
    .fetch_optional(db)
    .await?;
    match follows {
        Some(row) => Err(ApiError::Conflict(why(&row.name, row.kind, &row.source))),
        None => Ok(()),
    }
}

/// [`refuse_change`], for the library the Holding `holding_id` is in, if
/// there is such a Holding.
pub(crate) async fn refuse_change_of_holding(
    db: &mut PgConnection,
    holding_id: i64,
) -> Result<(), ApiError> {
    let library_id = sqlx::query_scalar!(
        "SELECT media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&mut *db)
    .await?;
    match library_id {
        Some(library_id) => refuse_change_of(db, library_id).await,
        None => Ok(()),
    }
}

/// The names of the libraries that follow `library_id`, in order.
pub(crate) async fn followers(db: &mut PgConnection, library_id: i64) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        "SELECT l.name FROM following_libraries f
         JOIN media_libraries l ON l.id = f.media_library_id
         WHERE f.source_media_library_id = $1 ORDER BY lower(l.name), l.id",
        library_id
    )
    .fetch_all(db)
    .await
}

/// `names`, quoted, for a message.
pub(crate) fn quoted(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("\"{name}\""))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `Unprocessable` when a library on the Agent `agent_id` can't be sent what
/// `input`'s source has: that is on another, and this server relays nothing.
pub async fn check_reach(
    state: &AppState,
    agent_id: i64,
    input: &FollowsInput,
) -> Result<(), ApiError> {
    let apart = sqlx::query_scalar!(
        r#"SELECT agent_id <> $2 AS "apart!" FROM media_libraries WHERE id = $1"#,
        input.source_media_library_id,
        agent_id
    )
    .fetch_optional(&state.db)
    .await?;
    if apart == Some(true) && !state.transfer_spool.available() {
        return Err(ApiError::Unprocessable(
            "the Media libraries are on two Agents, and the server has no data directory to relay \
             files between them through (DISCURATOR_DATA_DIR)"
                .to_owned(),
        ));
    }
    Ok(())
}

/// The library `library_id`, in `tx`, which has made it or has it locked
/// `FOR UPDATE`, starts following `input`'s source; an error as for
/// [`check_source`] and [`limit`].
pub async fn start(
    tx: &mut PgConnection,
    library_id: i64,
    input: &FollowsInput,
) -> Result<(), ApiError> {
    begin(tx, library_id, input).await?;
    measure(tx, library_id).await
}

/// [`start`], without saying yet what the library lacks ([`measure`]).
async fn begin(
    tx: &mut PgConnection,
    library_id: i64,
    input: &FollowsInput,
) -> Result<(), ApiError> {
    check_source(tx, library_id, input).await?;
    sqlx::query!(
        "INSERT INTO following_libraries (media_library_id, kind, source_media_library_id)
         VALUES ($1, $2, $3)",
        library_id,
        input.kind as FollowingKind,
        input.source_media_library_id,
    )
    .execute(&mut *tx)
    .await?;
    limit(tx, library_id, input).await
}

/// Keep what the following library `library_id` lacks as its rows are now.
async fn measure(tx: &mut PgConnection, library_id: i64) -> Result<(), ApiError> {
    let source_id = sqlx::query_scalar!(
        "SELECT source_media_library_id FROM following_libraries WHERE media_library_id = $1",
        library_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let differences = load(tx, library_id, source_id).await?;
    save(tx, library_id, &Behind::of(&differences)).await?;
    Ok(())
}

/// Whether the library `library_id` may follow `input`'s source:
/// `Unprocessable` for a kind that can't be made yet, or a source that isn't
/// there or follows another itself; `Conflict` while others follow this one.
/// The source is locked `FOR SHARE`, so it can't start following meanwhile.
async fn check_source(
    tx: &mut PgConnection,
    library_id: i64,
    input: &FollowsInput,
) -> Result<(), ApiError> {
    if input.kind == FollowingKind::Transcoded {
        return Err(ApiError::Unprocessable(
            "Transcoded libraries can't be made yet, only Mirrors".to_owned(),
        ));
    }
    let source_id = input.source_media_library_id;
    let following = followers(tx, library_id).await?;
    if !following.is_empty() {
        return Err(ApiError::Conflict(format!(
            "the Media library can't follow another while {} it",
            follow(&following)
        )));
    }
    let source = sqlx::query!(
        "SELECT name FROM media_libraries WHERE id = $1 FOR SHARE",
        source_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(source) = source.filter(|_| source_id != library_id) else {
        return Err(ApiError::Unprocessable(format!(
            "there is no other Media library {source_id} to follow"
        )));
    };
    let chained = sqlx::query_scalar!(
        "SELECT s.name FROM following_libraries f
         JOIN media_libraries s ON s.id = f.source_media_library_id
         WHERE f.media_library_id = $1",
        source_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(first) = chained {
        return Err(ApiError::Unprocessable(format!(
            "\"{}\" follows \"{first}\" itself: follow \"{first}\" instead",
            source.name
        )));
    }
    Ok(())
}

/// Keep how fast and when files may be copied to the library `library_id`,
/// as far as `input` says, in `tx`, which has the library locked and has
/// given it its Agent. `BadRequest` for a speed or hours that aren't,
/// `Unprocessable` for either on the source's own Agent.
pub async fn limit(
    tx: &mut PgConnection,
    library_id: i64,
    input: &FollowsInput,
) -> Result<(), ApiError> {
    if let Some(max) = input.max_mbit_per_second.flatten()
        && !(speed::LEAST..=10_000).contains(&max)
    {
        return Err(ApiError::BadRequest(format!(
            "the highest speed is {} to 10000 Mbit/s, not {max}",
            speed::LEAST
        )));
    }
    let hours = input.copying_hours.flatten();
    if let Some(hours) = hours {
        hours.check()?;
    }
    if input.limits() {
        let together = sqlx::query_scalar!(
            r#"SELECT l.agent_id = s.agent_id AS "together!"
               FROM media_libraries l JOIN media_libraries s ON s.id = $2 WHERE l.id = $1"#,
            library_id,
            input.source_media_library_id,
        )
        .fetch_one(&mut *tx)
        .await?;
        if together {
            return Err(ApiError::Unprocessable(
                "a highest speed and copying hours are for a Media library on another Agent than \
                 its source's: on one Agent nothing goes over a line"
                    .to_owned(),
            ));
        }
    }
    sqlx::query!(
        "UPDATE following_libraries SET
             max_mbit_per_second = CASE WHEN $2 THEN $3 ELSE max_mbit_per_second END,
             copy_from = CASE WHEN $4 THEN $5 ELSE copy_from END,
             copy_to = CASE WHEN $4 THEN $6 ELSE copy_to END
         WHERE media_library_id = $1",
        library_id,
        input.max_mbit_per_second.is_some(),
        input.max_mbit_per_second.flatten().map(|max| max as i32),
        input.copying_hours.is_some(),
        hours.map(|hours| i16::from(hours.from)),
        hours.map(|hours| i16::from(hours.to)),
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// `"A" follows`, or `"A", "B" follow`.
pub(crate) fn follow(names: &[String]) -> String {
    format!(
        "{} follow{}",
        quoted(names),
        if names.len() == 1 { "s" } else { "" }
    )
}

/// What the following library `library_id` lacks of its source `source_id`,
/// worked out from their rows. Six queries, however many Holdings there
/// are: which Holdings may differ, and then only those Holdings' rows and
/// files, so libraries in step read no files into memory. For an answer
/// about one moment, `db` is a repeatable-read transaction ([`check`]).
pub async fn load(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
) -> Result<Vec<Difference>, ApiError> {
    let differing = differing(db, library_id, source_id).await?;
    load_holdings(db, library_id, source_id, &differing, true).await
}

/// [`load`], for the source Holdings `of` alone.
pub(crate) async fn load_of(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
    of: &[i64],
) -> Result<Vec<Difference>, ApiError> {
    load_holdings(db, library_id, source_id, of, false).await
}

/// The source Holdings that may differ: those with no Holding in the
/// library, or one named otherwise, or a file on either side without its
/// equal on the other. What the difference is, `compare` says.
async fn differing(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"WITH pairs AS (
               SELECT s.id AS source_id, f.id AS own_id,
                      (s.folder, s.number, s.release_id)
                          IS DISTINCT FROM (f.folder, f.number, f.release_id) AS otherwise
               FROM holdings s
               LEFT JOIN holdings f ON f.source_holding_id = s.id AND f.media_library_id = $1
               WHERE s.media_library_id = $2
           ), theirs AS (
               SELECT p.source_id, f.path, f.sha256
               FROM pairs p JOIN library_files f ON f.holding_id = p.source_id
               WHERE p.own_id IS NOT NULL
           ), ours AS (
               -- What a verify found there, if that is something else.
               SELECT p.source_id, f.path,
                      CASE WHEN f.verification = 'missing' THEN 'missing'
                           ELSE coalesce(f.found_sha256, f.sha256) END
               FROM pairs p JOIN library_files f ON f.holding_id = p.own_id
           )
           SELECT source_id AS "source_id!" FROM pairs WHERE otherwise
           UNION
           SELECT source_id FROM (SELECT * FROM theirs EXCEPT SELECT * FROM ours) missing
           UNION
           SELECT source_id FROM (SELECT * FROM ours EXCEPT SELECT * FROM theirs) extra"#,
        library_id,
        source_id,
    )
    .fetch_all(&mut *db)
    .await
}

/// The differences of the source Holdings `differing`; with `gone`, also
/// what the library has that its source hasn't.
async fn load_holdings(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
    differing: &[i64],
    gone: bool,
) -> Result<Vec<Difference>, ApiError> {
    let holdings = sqlx::query!(
        r#"SELECT h.id, h.media_library_id, h.release_id, h.number, h.folder, h.source_holding_id,
                  h.removal IS NOT DISTINCT FROM 'keep' AS "kept!",
                  (h.media_library_id = $2
                   AND (EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                                WHERE hj.holding_id = h.id AND j.kind <> 'holding_verify'
                                  AND j.state IN ('planned', 'queued', 'running'))
                        OR EXISTS (SELECT 1 FROM transfers t
                                   WHERE (t.holding_id = h.id OR t.target_holding_id = h.id
                                          OR t.old_holding_id = h.id)
                                     AND t.state IN ('copying', 'removing'))
                        OR EXISTS (SELECT 1 FROM unfinished_restores r
                                   WHERE r.holding_id = h.id))) AS "busy!"
           FROM holdings h
           LEFT JOIN holdings s ON s.id = h.source_holding_id AND s.media_library_id = $2
           WHERE h.id = ANY($3)
              OR (h.media_library_id = $1 AND (s.id = ANY($3) OR ($4 AND s.id IS NULL)))
           ORDER BY h.id"#,
        library_id,
        source_id,
        differing,
        gone,
    )
    .fetch_all(&mut *db)
    .await?;
    let ids: Vec<i64> = holdings.iter().map(|row| row.id).collect();
    let able = leaves_audio_out(db, library_id, source_id).await?;
    let mut files = files_of(db, &ids, able).await?;
    let (mut source, mut own) = (Vec::new(), Vec::new());
    for row in holdings {
        let holding = Side {
            files: files.remove(&row.id).unwrap_or_default(),
            id: row.id,
            release_id: row.release_id,
            number: row.number,
            folder: row.folder,
        };
        if row.media_library_id == source_id {
            source.push(SourceHolding {
                holding,
                busy: row.busy,
            });
        } else {
            own.push(OwnHolding {
                holding,
                source_holding_id: row.source_holding_id,
                kept: row.kept,
            });
        }
    }
    let removed = if gone {
        still_there(db, library_id, None).await?
    } else {
        Vec::new()
    };
    let mut differences = compare::compare(&source, &own, &removed);
    if !gone {
        // One whose source Holding was deleted between the two reads.
        differences.retain(|it| !matches!(it.subject, Subject::Unwanted { .. }));
    }
    restore::from_trash(db, library_id, &mut differences).await?;
    Ok(differences)
}

/// Whether an edit of a file's tags or cover goes from the source to the
/// library without the audio (#1173): between two Agents that both can. On one
/// Agent files are copied whole.
async fn leaves_audio_out(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM media_libraries l JOIN agents a ON a.id = l.agent_id
               JOIN media_libraries s ON s.id = $2 JOIN agents b ON b.id = s.agent_id
               WHERE l.id = $1 AND a.id <> b.id
                 AND $3 = ANY (a.features) AND $3 = ANY (b.features)) AS "able!""#,
        library_id,
        source_id,
        FEATURE_METADATA_ONLY,
    )
    .fetch_one(db)
    .await
}

/// The files of the Holdings `ids`. Those of a following library are as the
/// last verify found them: one that is something else than its row says is
/// that, and one that isn't there isn't among them. `leaves_audio_out` as
/// [`leaves_audio_out`] says.
async fn files_of(
    db: &mut PgConnection,
    ids: &[i64],
    leaves_audio_out: bool,
) -> sqlx::Result<HashMap<i64, Vec<compare::File>>> {
    let rows = sqlx::query!(
        r#"SELECT f.id AS "id!", f.holding_id AS "holding_id!", f.path AS "path!",
                  f.kind AS "kind!: LibraryFileKind",
                  CASE WHEN d.damaged THEN coalesce(f.found_size, f.size) ELSE f.size END AS "size!",
                  CASE WHEN d.damaged THEN f.found_sha256 ELSE f.sha256 END AS "sha256!",
                  CASE WHEN d.damaged THEN f.found_audio_sha256 ELSE f.audio_sha256 END
                      AS audio_sha256,
                  a.bytes AS "audio_bytes?", d.damaged AS "damaged!",
                  EXISTS (SELECT 1 FROM following_foreign_files o
                          WHERE o.library_file_id = f.id AND o.sha256 = f.sha256) AS "foreign!"
           FROM library_files f
           LEFT JOIN following_libraries l ON l.media_library_id = f.media_library_id
           CROSS JOIN LATERAL (SELECT l.media_library_id IS NOT NULL
                                      AND f.found_sha256 IS NOT NULL AS damaged) d
           LEFT JOIN audio_sizes a ON $2 AND f.audio_format IN ('flac', 'mp3')
                AND a.audio_sha256 = CASE WHEN d.damaged THEN f.found_audio_sha256
                                          ELSE f.audio_sha256 END
           WHERE f.holding_id = ANY($1)
             AND (l.media_library_id IS NULL OR f.verification IS DISTINCT FROM 'missing')"#,
        ids,
        leaves_audio_out,
    )
    .fetch_all(db)
    .await?;
    let mut files: HashMap<i64, Vec<compare::File>> = HashMap::new();
    for row in rows {
        files
            .entry(row.holding_id)
            .or_default()
            .push(compare::File {
                id: row.id,
                path: row.path,
                kind: row.kind,
                size: row.size as u64,
                sha256: row.sha256,
                audio_sha256: row.audio_sha256,
                audio_bytes: row.audio_bytes.map(|bytes| bytes as u64),
                damaged: row.damaged,
                foreign: row.foreign,
            });
    }
    Ok(files)
}

/// The library's Removed Holdings with files still at their places, that
/// aren't kept there; only the one `of`, if given.
async fn still_there(
    db: &mut PgConnection,
    library_id: i64,
    of: Option<i64>,
) -> sqlx::Result<Vec<Removed>> {
    let rows = sqlx::query!(
        r#"SELECT f.id, f.removed_holding_id, f.path, f.kind AS "kind: LibraryFileKind", f.size,
                  f.sha256, f.audio_sha256
           FROM removed_holdings r JOIN removed_holding_files f ON f.removed_holding_id = r.id
           WHERE r.media_library_id = $1 AND f.trashed_file_id IS NULL
             AND r.removal IS DISTINCT FROM 'keep'
             AND ($2::bigint IS NULL OR r.id = $2)
           ORDER BY f.removed_holding_id"#,
        library_id,
        of,
    )
    .fetch_all(db)
    .await?;
    let mut removed: Vec<Removed> = Vec::new();
    for row in rows {
        let file = compare::File {
            id: row.id,
            path: row.path,
            kind: row.kind,
            size: row.size as u64,
            sha256: row.sha256,
            audio_sha256: row.audio_sha256,
            audio_bytes: None,
            damaged: false,
            foreign: false,
        };
        match removed.last_mut() {
            Some(last) if last.id == row.removed_holding_id => last.files.push(file),
            _ => removed.push(Removed {
                id: row.removed_holding_id,
                files: vec![file],
            }),
        }
    }
    Ok(removed)
}

/// Keep that the library `library_id` lacks `behind`. Its state before and
/// now; `None` when it follows none (any longer).
async fn save(
    db: &mut PgConnection,
    library_id: i64,
    behind: &Behind,
) -> sqlx::Result<Option<(FollowingState, FollowingState)>> {
    let row = sqlx::query!(
        r#"WITH before AS (
               SELECT media_library_id, behind_holdings
               FROM following_libraries WHERE media_library_id = $1 FOR UPDATE
           )
           UPDATE following_libraries f SET
               behind_holdings = $2::bigint, behind_files = $3, behind_bytes = $4,
               behind_since = CASE WHEN $2::bigint > 0 THEN coalesce(f.behind_since, now()) END,
               in_step_at = CASE WHEN $2::bigint = 0 THEN now() ELSE f.in_step_at END,
               in_step_since = CASE WHEN $2::bigint = 0 THEN coalesce(f.in_step_since, now()) END
           FROM before b WHERE f.media_library_id = b.media_library_id
           RETURNING b.behind_holdings AS "holdings_before!",
                     f.paused AS "paused: FollowingPause""#,
        library_id,
        behind.holdings,
        behind.files,
        behind.bytes,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| {
        let before = Behind {
            holdings: row.holdings_before,
            ..Behind::default()
        };
        (state_of(row.paused, &before), state_of(row.paused, behind))
    }))
}

/// Compare the library `library_id` with its source again, keep the answer,
/// and tell browsers if its state changed. Nothing for a library that
/// follows none.
pub async fn check(state: &AppState, library_id: i64) -> Result<Vec<Difference>, ApiError> {
    describe(state, library_id).await?;
    pause::take_back(state, library_id).await?;
    repairs::forget_missing(state, library_id).await?;
    let mut tx = state.db.begin().await?;
    // One moment of both libraries: a job ending between two of the reads
    // would show as a difference that never was.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let Some(follows) = sqlx::query!(
        "SELECT f.source_media_library_id, l.agent_id
         FROM following_libraries f JOIN media_libraries l ON l.id = f.media_library_id
         WHERE f.media_library_id = $1",
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Vec::new());
    };
    let differences = load(&mut tx, library_id, follows.source_media_library_id).await?;
    tx.commit().await?;
    let behind = Behind::of(&differences);
    let states = save(&mut *state.db.acquire().await?, library_id, &behind).await?;
    if let Some((before, now)) = states
        && before != now
    {
        tracing::info!(
            library = library_id,
            state = ?now,
            holdings = behind.holdings,
            files = behind.files,
            bytes = behind.bytes,
            "a following library's state changed"
        );
        state.events.publish(LiveEvent::MediaLibraryChanged {
            media_library_id: library_id,
            agent_id: follows.agent_id,
        });
    }
    problems::look(state, library_id).await?;
    crate::bulk::verify_settled(state, library_id).await?;
    Ok(differences)
}

/// Bring the library `library_id` in step now, instead of when its next
/// round is due: what failed is tried again, and a rest ends. That is all it
/// changes: a file that fails again is tried by itself when it was to be
/// anyway, and a paused library stays paused. `NotFound` without the
/// library, `Conflict` for one that follows none.
pub async fn try_again(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    // A rest that begins again is as long as the last.
    let found = sqlx::query_scalar!(
        "UPDATE following_libraries
         SET stalled = CASE WHEN rests_until > now() THEN greatest(stalled - 1, 0) ELSE stalled END,
             rests_until = NULL
         WHERE media_library_id = $1 RETURNING media_library_id",
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if found.is_none() {
        return Err(follows_none(&mut tx, library_id).await?);
    }
    sqlx::query!(
        "UPDATE following_failures w
         SET try_now = true,
             -- A verify made for it that didn't get through is made again.
             verify_job_id = (SELECT j.id FROM jobs j
                              WHERE j.id = w.verify_job_id
                                AND j.state IN ('planned', 'queued', 'running'))
         WHERE w.media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    ask(state, library_id, true);
    Ok(())
}

/// Why what only a following library has can't be asked of `library_id`:
/// there is no such library, or it follows none.
async fn follows_none(db: &mut PgConnection, library_id: i64) -> sqlx::Result<ApiError> {
    let name = sqlx::query_scalar!("SELECT name FROM media_libraries WHERE id = $1", library_id)
        .fetch_optional(db)
        .await?;
    Ok(match name {
        Some(name) => ApiError::Conflict(format!("\"{name}\" follows no other Media library")),
        None => ApiError::NotFound,
    })
}

/// Give the library `library_id`'s files what the server knows of the
/// source's they are copies of, without a job: a Rip made for files that
/// were there already ([`crate::scans::imported`]) changes no file.
async fn describe(state: &AppState, library_id: i64) -> sqlx::Result<()> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    describe_in(&mut tx, library_id).await?;
    tx.commit().await
}

/// [`describe`], in `tx`, which has the library's lock.
async fn describe_in(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE library_files m SET
             kind = s.kind, track_id = s.track_id, rip_id = s.rip_id,
             embedded_cover = s.embedded_cover,
             -- A verify that finds the source's file changed forgets which tags
             -- it has; the copy has them still.
             tags_sha256 = coalesce(s.tags_sha256, m.tags_sha256), updated_at = now()
         FROM holdings h JOIN library_files s ON s.holding_id = h.source_holding_id
         WHERE h.media_library_id = $1 AND m.holding_id = h.id
           AND s.path = m.path AND s.sha256 = m.sha256
           AND (s.kind, s.track_id, s.rip_id, s.embedded_cover,
                coalesce(s.tags_sha256, m.tags_sha256))
               IS DISTINCT FROM (m.kind, m.track_id, m.rip_id, m.embedded_cover, m.tags_sha256)",
        library_id
    )
    .execute(tx)
    .await
    .map(drop)
}

/// What is to be done of a library, in order ([`work`]).
type List = Arc<tokio::sync::Mutex<VecDeque<Subject>>>;

/// The checks and rounds of work under way.
#[derive(Clone, Default)]
pub struct Checks {
    /// Each following library being checked, and what was asked since its
    /// check began: many changes at once make few of them.
    running: Arc<Mutex<HashMap<i64, Asked>>>,
    lists: Arc<Mutex<HashMap<i64, List>>>,
    /// `None` until [`start_checking`]: nothing is brought in step before.
    pace: Arc<Mutex<Option<Pace>>>,
    pub(crate) speed: speed::Speed,
    /// What the time is for [`hours`], instead of what it is.
    time: Arc<Mutex<Option<DateTime<Utc>>>>,
}

/// What was asked of a library while it was being checked.
#[derive(Clone, Copy, Default)]
struct Asked {
    /// To check it once more.
    again: bool,
    /// To bring it in step after that.
    work: bool,
}

impl Checks {
    /// Whether the caller is to check the library now: not when a check of
    /// it is under way, which is then made again. `work`: and to bring it in
    /// step.
    fn ask(&self, library_id: i64, work: bool) -> bool {
        let mut running = self.running.lock().expect("not poisoned");
        match running.get_mut(&library_id) {
            Some(asked) => {
                asked.again = true;
                asked.work |= work;
                false
            }
            None => {
                running.insert(library_id, Asked { again: true, work });
                true
            }
        }
    }

    /// Whether the caller, who checks the library, is to do so (again), and
    /// to bring it in step after: `None` when nothing was asked since.
    fn next(&self, library_id: i64) -> Option<bool> {
        let mut running = self.running.lock().expect("not poisoned");
        match running.get_mut(&library_id) {
            Some(asked) if asked.again => Some(std::mem::take(asked).work),
            _ => {
                running.remove(&library_id);
                None
            }
        }
    }

    /// The library's list of what is to be done.
    fn list(&self, library_id: i64) -> List {
        let mut lists = self.lists.lock().expect("not poisoned");
        lists.entry(library_id).or_default().clone()
    }

    fn pace(&self) -> Option<Pace> {
        *self.pace.lock().expect("not poisoned")
    }

    /// The time copying hours go by.
    pub(crate) fn now(&self) -> DateTime<Utc> {
        let time = *self.time.lock().expect("not poisoned");
        time.unwrap_or_else(Utc::now)
    }

    /// Have copying hours go by `time` instead of the clock: for tests.
    pub fn set_time(&self, time: DateTime<Utc>) {
        *self.time.lock().expect("not poisoned") = Some(time);
    }
}

/// Something about the library `library_id` changed, which it or those that
/// follow it may be behind by: compare them again, in the background, and
/// bring those that follow it in step a moment later ([`Pace::settle`]).
/// Cheap for a library that neither follows nor is followed.
pub fn changed(state: &AppState, library_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        let settle = state.following.pace().unwrap_or_default().settle;
        let found = sqlx::query!(
            r#"WITH later AS (
                   UPDATE following_libraries
                   SET look_at = least(look_at, now() + $2 * interval '1 millisecond')
                   WHERE source_media_library_id = $1
                   RETURNING media_library_id)
               SELECT media_library_id AS "media_library_id!", false AS "itself!" FROM later
               UNION ALL
               SELECT media_library_id, true FROM following_libraries
               WHERE media_library_id = $1"#,
            library_id,
            settle.as_millis() as f64,
        )
        .fetch_all(&state.db)
        .await;
        match found {
            Ok(found) => {
                for row in found {
                    ask(&state, row.media_library_id, row.itself);
                }
            }
            Err(error) => couldnt_find(&error),
        }
    });
}

/// A job ended: compare what it may have changed again ([`changed`]). After
/// one of a Mirror's own, the next is planned at once.
pub fn after_job(state: &AppState, change: Change) {
    let Some(library_id) = change.media_library_id else {
        return;
    };
    if change.kind == JobKind::FollowDryRun {
        dry_run::after_job(state, library_id, change.agent_id);
    } else if work::is_own_job(change.kind) && state.following.pace().is_some() {
        sent(state, library_id);
    } else {
        changed(state, library_id);
    }
}

/// What was sent to the library `library_id` has ended, or is to be held or
/// to go on: go on with it.
pub(crate) fn sent(state: &AppState, library_id: i64) {
    if state.following.pace().is_some() {
        let state = state.clone();
        tokio::spawn(async move {
            if let Err(error) = work::next(&state, library_id).await {
                couldnt_work(library_id, &error);
            }
            changed(&state, library_id);
        });
    }
}

/// The Agent `agent_id` connected: look at what follows its libraries, and
/// its own that follow others.
pub fn agent_connected(state: &AppState, agent_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        let libraries = sqlx::query_scalar!(
            "SELECT f.media_library_id FROM following_libraries f
             JOIN media_libraries l
               ON l.id IN (f.media_library_id, f.source_media_library_id)
             WHERE l.agent_id = $1 GROUP BY f.media_library_id",
            agent_id
        )
        .fetch_all(&state.db)
        .await;
        ask_all(&state, libraries);
        dry_run::go_on_all(&state).await;
    });
}

/// Bring the following libraries in step from now on, at `pace`: all of them
/// are looked at now and every hour, and each when it has work due.
pub fn start_checking(state: AppState, pace: Pace) {
    *state.following.pace.lock().expect("not poisoned") = Some(pace);
    let hourly = state.clone();
    tokio::spawn(async move {
        loop {
            dry_run::go_on_all(&hourly).await;
            let libraries = sqlx::query_scalar!("SELECT media_library_id FROM following_libraries")
                .fetch_all(&hourly.db)
                .await;
            ask_all(&hourly, libraries);
            tokio::time::sleep(SWEEP).await;
        }
    });
    tokio::spawn(async move {
        loop {
            let due = sqlx::query_scalar!(
                "UPDATE following_libraries SET look_at = NULL WHERE look_at <= now()
                 RETURNING media_library_id"
            )
            .fetch_all(&state.db)
            .await;
            ask_all(&state, due);
            match hold::due(&state).await {
                Ok(due) => {
                    for library_id in due {
                        sent(&state, library_id);
                    }
                }
                Err(error) => couldnt_find(&error),
            }
            tokio::time::sleep(pace.look).await;
        }
    });
}

fn ask_all(state: &AppState, libraries: sqlx::Result<Vec<i64>>) {
    match libraries {
        Ok(libraries) => {
            for library_id in libraries {
                ask(state, library_id, true);
            }
        }
        Err(error) => couldnt_find(&error),
    }
}

/// Check the library in the background, and with `work` bring it in step.
fn ask(state: &AppState, library_id: i64, work: bool) {
    if state.following.ask(library_id, work) {
        tokio::spawn(check_while_asked(state.clone(), library_id));
    }
}

fn couldnt_find(error: &sqlx::Error) {
    tracing::error!(
        error = error as &dyn std::error::Error,
        "couldn't find which following libraries to compare"
    );
}

fn couldnt_work(library_id: i64, error: &ApiError) {
    tracing::error!(
        library = library_id,
        error = error as &dyn std::error::Error,
        "couldn't plan bringing a following library in step"
    );
}

/// Check the library until nothing has been asked since the last check
/// began. Between two it waits four times as long as one took, so a bulk job
/// over a big library, ending job after job, never keeps the database busy
/// with it.
async fn check_while_asked(state: AppState, library_id: i64) {
    while let Some(work) = state.following.next(library_id) {
        let began = tokio::time::Instant::now();
        match check(&state, library_id).await {
            Ok(differences) => {
                if work
                    && state.following.pace().is_some()
                    && let Err(error) = work::fill(&state, library_id, &differences).await
                {
                    couldnt_work(library_id, &error);
                }
            }
            Err(error) => tracing::error!(
                library = library_id,
                error = &error as &dyn std::error::Error,
                "couldn't compare a following library with its source"
            ),
        }
        tokio::time::sleep(began.elapsed() * 4).await;
    }
}

/// A Holding's follower: a library that follows the Holding's, and how the
/// Holding stands there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingFollower {
    pub media_library_id: i64,
    pub kind: FollowingKind,
    /// The Holding of these files there; `null` until it has one.
    pub holding_id: Option<i64>,
    /// Whether the files there are as this Holding's are.
    pub in_step: bool,
    /// How many files something is to be done about there: missing,
    /// outdated, at another path, or no longer this Holding's. 0 while it is
    /// in step.
    #[schema(example = 2)]
    pub files_behind: i64,
}

/// The followers of each of `holdings` (its id and library), by library.
/// None for a Holding whose library nothing follows, which costs one query.
pub(crate) async fn followers_of(
    db: &mut PgConnection,
    holdings: &[(i64, i64)],
) -> Result<HashMap<i64, Vec<HoldingFollower>>, ApiError> {
    let library_ids: Vec<i64> = holdings.iter().map(|(_, library)| *library).collect();
    let libraries = sqlx::query!(
        r#"SELECT media_library_id, source_media_library_id, kind AS "kind: FollowingKind"
           FROM following_libraries WHERE source_media_library_id = ANY($1)
           ORDER BY media_library_id"#,
        &library_ids
    )
    .fetch_all(&mut *db)
    .await?;
    if libraries.is_empty() {
        return Ok(HashMap::new());
    }
    let ids: Vec<i64> = holdings.iter().map(|(id, _)| *id).collect();
    let rows = sqlx::query!(
        "SELECT id, media_library_id, release_id, number, folder, source_holding_id
         FROM holdings WHERE id = ANY($1) OR source_holding_id = ANY($1)",
        &ids
    )
    .fetch_all(&mut *db)
    .await?;
    let all: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let mut files = files_of(db, &all, false).await?;
    let mut sides = HashMap::new();
    let mut theirs = HashMap::new();
    for row in rows {
        let side = Side {
            files: files.remove(&row.id).unwrap_or_default(),
            id: row.id,
            release_id: row.release_id,
            number: row.number,
            folder: row.folder,
        };
        if let Some(source) = row.source_holding_id {
            theirs.insert((row.media_library_id, source), side);
        } else {
            sides.insert(row.id, side);
        }
    }
    let mut followers = HashMap::new();
    for (id, library_id) in holdings {
        let Some(side) = sides.get(id) else { continue };
        let source = [SourceHolding {
            holding: side.clone(),
            busy: false,
        }];
        let of = libraries
            .iter()
            .filter(|library| library.source_media_library_id == *library_id)
            .map(|library| {
                let own = theirs.remove(&(library.media_library_id, *id));
                let holding_id = own.as_ref().map(|own| own.id);
                let own: Vec<OwnHolding> = own
                    .into_iter()
                    .map(|holding| OwnHolding {
                        holding,
                        source_holding_id: Some(*id),
                        kept: false,
                    })
                    .collect();
                let differences = compare::compare(&source, &own, &[]);
                HoldingFollower {
                    media_library_id: library.media_library_id,
                    kind: library.kind,
                    holding_id,
                    in_step: differences.is_empty(),
                    files_behind: Behind::of(&differences).files,
                }
            })
            .collect();
        followers.insert(*id, of);
    }
    Ok(followers)
}

/// The Release `release_id` is about to be deleted, in `tx`: its Holdings in
/// following libraries become Removed Holdings, whose files go when their
/// Agents can. Those in ordinary libraries stay, and keep the Release from
/// being deleted. The libraries whose Holdings these were.
///
/// Called before the Release's row is locked: a job that ends holds its
/// library's lock while it adds rows that reference the Release.
pub(crate) async fn forget_release(
    tx: &mut PgConnection,
    release_id: i64,
) -> sqlx::Result<Vec<i64>> {
    let libraries = sqlx::query_scalar!(
        "SELECT DISTINCT h.media_library_id
         FROM holdings h JOIN following_libraries f ON f.media_library_id = h.media_library_id
         WHERE h.release_id = $1 ORDER BY h.media_library_id",
        release_id
    )
    .fetch_all(&mut *tx)
    .await?;
    for library_id in &libraries {
        lock_library(tx, *library_id).await?;
    }
    let holdings = sqlx::query_scalar!(
        "SELECT id FROM holdings WHERE release_id = $1 AND media_library_id = ANY($2)
         ORDER BY id",
        release_id,
        &libraries
    )
    .fetch_all(&mut *tx)
    .await?;
    for holding_id in holdings {
        forget(tx, holding_id).await?;
    }
    Ok(libraries)
}

/// The Holding `holding_id` of a following library becomes a Removed
/// Holding, its files still where they are; `None` for one with no files,
/// which leaves nothing. In `tx`, which has its library's lock.
pub(crate) async fn forget(tx: &mut PgConnection, holding_id: i64) -> sqlx::Result<Option<i64>> {
    let removed = sqlx::query_scalar!(
        "INSERT INTO removed_holdings (media_library_id, release_id, release_title, folder, number,
                                       removal)
         SELECT h.media_library_id, h.release_id, t.original, h.folder, h.number, h.removal
         FROM holdings h JOIN releases r ON r.id = h.release_id JOIN texts t ON t.id = r.title_id
         WHERE h.id = $1
         RETURNING id",
        holding_id
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO removed_holding_files (removed_holding_id, path, kind, track_id, rip_id, size,
                                            sha256, audio_sha256, audio_format, embedded_cover,
                                            tags_sha256, damaged)
         -- As they are on the disk, as far as a verify found out.
         SELECT $2, path, kind, track_id, rip_id, coalesce(found_size, size),
                coalesce(found_sha256, sha256),
                CASE WHEN found_sha256 IS NULL THEN audio_sha256 ELSE found_audio_sha256 END,
                audio_format, embedded_cover, tags_sha256,
                coalesce(verification <> 'intact', false)
         FROM library_files
         WHERE holding_id = $1 AND verification IS DISTINCT FROM 'missing'",
        holding_id,
        removed
    )
    .execute(&mut *tx)
    .await?;
    // What a job under way still brings is the Removed Holding's.
    let under_way = sqlx::query!(
        "UPDATE following_jobs f SET removed_holding_id = $2
         FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = $1 AND f.job_id = hj.job_id
           AND (j.cut_off OR j.state IN ('planned', 'queued', 'running'))",
        holding_id,
        removed
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query!("DELETE FROM holdings WHERE id = $1", holding_id)
        .execute(&mut *tx)
        .await?;
    if under_way == 0 && forget_empty(tx, Some(removed)).await? > 0 {
        return Ok(None);
    }
    Ok(Some(removed))
}

/// Drop the Removed Holdings with no files left, on the disk or in the
/// trash; only the one `of`, if given. How many.
pub(crate) async fn forget_empty(tx: &mut PgConnection, of: Option<i64>) -> sqlx::Result<u64> {
    let gone = sqlx::query!(
        "DELETE FROM removed_holdings r
         WHERE ($1::bigint IS NULL OR r.id = $1)
           AND NOT EXISTS (SELECT 1 FROM removed_holding_files f WHERE f.removed_holding_id = r.id)
           AND NOT EXISTS (SELECT 1 FROM following_jobs w JOIN jobs j ON j.id = w.job_id
                           WHERE w.removed_holding_id = r.id
                             AND (j.cut_off OR j.state IN ('planned', 'queued', 'running')))",
        of
    )
    .execute(tx)
    .await?;
    Ok(gone.rows_affected())
}
