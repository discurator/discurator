//! Rips: the successful extractions of Discs, and the rip state of Discs and
//! Copies that follows from them.
//!
//! An Agent reports each Rip it makes over its WebSocket as a
//! [`RipReport`] ([`record`]): the Disc, the Drive and read offset it
//! ripped with, the [`RipVerification`] (both databases' lookups and every
//! track's checksums and matches) and the rip log. The server checks it,
//! applies [`Verdict::of`] to the evidence itself, and stores it. A Disc can
//! have any number of Rips; none is ever replaced by another.
//!
//! **Rip state.** A Disc's [`RipState`] is its best Rip's Verdict
//! (Accurate, then Secure, then Suspect), or `not_ripped` without one. A
//! Copy's is its worst Disc's, so a Copy is Accurate only when every Disc
//! is, and a Copy with a Disc still to rip is `not_ripped` however good the
//! rest are, as its media condition is ungraded while a Disc is: what still
//! needs doing stands out. A Copy without Discs is `not_ripped`. Whether a
//! Release has files ("has Holdings", #56) is another question, of the
//! Release.
//!
//! **Storage.** The verification is stored whole as JSON, and the log as
//! text, both in the Rip's row: a log is a few kilobytes, so the database
//! keeps it with the Rip in one transaction and one backup, where a file on
//! the data volume would need collecting like images do.
//!
//! **Deleting.** `rips.disc_id` is `ON DELETE RESTRICT`: a Copy with Rips
//! can't be deleted ([`crate::copies::delete`] answers 409) until its Rips
//! are ([`delete`]). `rips.drive_id` is `ON DELETE SET NULL`: deleting an
//! Agent deletes its Drives, and its Rips keep the vendor and model the
//! Drive had.
//!
//! Access goes through [`crate::access`], with the owner of the Copy's
//! Collection.

use chrono::{DateTime, Utc};
use discurator_protocol::{
    READ_RATES_MAX, ReadRate, RipPass, RipReport, RipVerification, Verdict, rips::LOG_MAX_BYTES,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use crate::{
    access::{self, Access, Action},
    auth::User,
    error::ApiError,
    holdings::{self, finish::Staged},
};

/// The most a read offset can be, either way, in samples (as for Drives).
const OFFSET_MAX: i32 = 10_000;

/// Whether a Disc, or a Copy's Discs, have been ripped, and how well.
/// Declared best to worst, so a Copy's is the greatest of its Discs'.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RipState {
    /// Its best Rip is Accurate (a Copy's: every Disc's is).
    Accurate,
    /// Its best Rip is Secure (a Copy's: every Disc has a Rip, the worst
    /// Disc's best is Secure).
    Secure,
    /// Its best Rip is Suspect: it may need ripping again (a Copy's: some
    /// Disc's best is Suspect, and every Disc has a Rip).
    Suspect,
    /// It has no Rip (a Copy's: some Disc has none, or it has no Discs).
    NotRipped,
}

impl RipState {
    /// A Disc's, from its best Rip's Verdict.
    pub fn of_disc(best: Option<Verdict>) -> Self {
        match best {
            Some(Verdict::Accurate) => Self::Accurate,
            Some(Verdict::Secure) => Self::Secure,
            Some(Verdict::Suspect) => Self::Suspect,
            None => Self::NotRipped,
        }
    }

    /// A Copy's, from its Discs': the worst, `NotRipped` without any.
    pub fn of_copy(discs: impl IntoIterator<Item = Self>) -> Self {
        discs.into_iter().max().unwrap_or(Self::NotRipped)
    }

    /// As the listing's SQL computes it.
    pub(crate) fn sql(self) -> &'static str {
        match self {
            Self::Accurate => "accurate",
            Self::Secure => "secure",
            Self::Suspect => "suspect",
            Self::NotRipped => "not_ripped",
        }
    }
}

/// How many Copies are in each rip state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct RipStateCounts {
    pub accurate: i64,
    pub secure: i64,
    pub suspect: i64,
    pub not_ripped: i64,
}

/// The `verdict` PostgreSQL enum, which [`Verdict`] can't be (it is the
/// protocol crate's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "verdict", rename_all = "snake_case")]
pub(crate) enum DbVerdict {
    Accurate,
    Secure,
    Suspect,
}

impl From<Verdict> for DbVerdict {
    fn from(verdict: Verdict) -> Self {
        match verdict {
            Verdict::Accurate => Self::Accurate,
            Verdict::Secure => Self::Secure,
            Verdict::Suspect => Self::Suspect,
        }
    }
}

impl From<DbVerdict> for Verdict {
    fn from(verdict: DbVerdict) -> Self {
        match verdict {
            DbVerdict::Accurate => Self::Accurate,
            DbVerdict::Secure => Self::Secure,
            DbVerdict::Suspect => Self::Suspect,
        }
    }
}

/// One successful extraction of a Disc. Its log is
/// `GET /api/rips/{id}/log`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Rip {
    pub id: i64,
    /// The Medium ripped: every Rip's.
    pub medium_id: i64,
    /// The Disc ripped: somebody's own CD. `null` for an Imported Rip of a
    /// Medium alone (a friend's CD, a download with a log, a Holding with
    /// no Copy), which no Copy's rip state counts.
    pub disc_id: Option<i64>,
    /// The Copy the Disc is in; `null` without a Disc.
    pub copy_id: Option<i64>,
    /// Ripped in a Drive, imported from files a Scan found (ADR 0011), or
    /// migrated from Discurator 0.11.
    pub origin: RipOrigin,
    /// The Drive it was ripped in; `null` once that Drive's Agent is
    /// deleted, and for an Imported Rip.
    pub drive_id: Option<i64>,
    /// What the Drive said it was, when it made the Rip; for an Imported
    /// Rip, the drive its log names, if it names one; `null` for a Migrated
    /// Rip.
    #[schema(example = "HL-DT-ST")]
    pub drive_vendor: Option<String>,
    #[schema(example = "BD-RE BH16NS40")]
    pub drive_model: Option<String>,
    /// The read offset it was ripped with, in samples: an Imported Rip's
    /// as its log says, if it says; `null` for a Migrated Rip.
    #[schema(example = 6)]
    pub read_offset: Option<i32>,
    /// The ripper an Imported Rip's log names: `Exact Audio Copy V1.6 …`.
    pub engine: Option<String>,
    /// What an Imported Rip's log claims: its TOC, CRCs and the
    /// AccurateRip results it says it got. Shown beside the Verdict, which
    /// is worked out from the audio and never from this.
    pub log_claim: Option<crate::scans::logs::RipLog>,
    /// An Imported Rip's files against its log's CRCs: whether they hold
    /// what was extracted.
    pub files_as_ripped: Option<crate::scans::imported::FilesAsRipped>,
    /// The Holding an Imported Rip was made from.
    pub holding_id: Option<i64>,
    /// How far it can be trusted, as the server works it out from
    /// `verification` (the same as `verification.verdict`).
    pub verdict: Verdict,
    /// What it was checked against: both databases' lookups, and every
    /// track's checksums, matches and own Verdict, the worst of which is the
    /// Rip's. A Migrated Rip's tracks are placeholders, since 0.11 kept none
    /// of it: zero checksums, no clean passes, and AccurateRip matches with
    /// confidence 0 only where 0.11 said the disc or the track was accurate.
    pub verification: RipVerification,
    /// When the server recorded it.
    pub ripped_at: DateTime<Utc>,
    /// The disc's CD-TEXT, as its session had it when it was ripped
    /// (#820); `null` for a disc without any, an Agent that reads none, and
    /// an Imported or Migrated Rip.
    pub cd_text: Option<discurator_protocol::CdText>,
    /// Where its files are staged, until they are finished into a Holding
    /// or discarded; `null` when none are.
    pub staged: Option<Staged>,
}

/// Where a Rip came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "rip_origin", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum RipOrigin {
    /// Ripped from a disc in a Drive.
    Ripped,
    /// Made from files a Scan found and their ripper's log: an Imported
    /// Rip.
    Imported,
    /// Made by the migration from Discurator 0.11 (#74), which kept only
    /// each disc's verdict: a Migrated Rip. Its log says what 0.11 kept.
    Migrated,
}

struct RipRow {
    id: i64,
    medium_id: i64,
    disc_id: Option<i64>,
    copy_id: Option<i64>,
    origin: RipOrigin,
    drive_id: Option<i64>,
    drive_vendor: Option<String>,
    drive_model: Option<String>,
    read_offset: Option<i32>,
    engine: Option<String>,
    log_claim: Option<Json<crate::scans::logs::RipLog>>,
    files_as_ripped: Option<Json<crate::scans::imported::FilesAsRipped>>,
    holding_id: Option<i64>,
    verdict: DbVerdict,
    verification: Json<RipVerification>,
    ripped_at: DateTime<Utc>,
    cd_text: Option<Json<discurator_protocol::CdText>>,
}

impl From<RipRow> for Rip {
    fn from(row: RipRow) -> Self {
        Self {
            id: row.id,
            medium_id: row.medium_id,
            disc_id: row.disc_id,
            copy_id: row.copy_id,
            origin: row.origin,
            drive_id: row.drive_id,
            drive_vendor: row.drive_vendor,
            drive_model: row.drive_model,
            read_offset: row.read_offset,
            engine: row.engine,
            log_claim: row.log_claim.map(|claim| claim.0),
            files_as_ripped: row.files_as_ripped.map(|check| check.0),
            holding_id: row.holding_id,
            verdict: row.verdict.into(),
            verification: row.verification.0,
            ripped_at: row.ripped_at,
            cd_text: row.cd_text.map(|text| text.0),
            staged: None,
        }
    }
}

/// `rips` with where their files are staged.
async fn with_staged(db: &mut PgConnection, mut rips: Vec<Rip>) -> Result<Vec<Rip>, ApiError> {
    let ids: Vec<i64> = rips.iter().map(|rip| rip.id).collect();
    for (rip_id, staged) in holdings::finish::staged(db, &ids).await? {
        if let Some(rip) = rips.iter_mut().find(|rip| rip.id == rip_id) {
            rip.staged = Some(staged);
        }
    }
    Ok(rips)
}

// --- Recording ---

/// A Rip just stored, for the live event.
#[derive(Debug, Clone, Copy)]
pub struct Recorded {
    pub rip_id: i64,
    pub disc_id: i64,
    pub copy_id: i64,
    pub collection_id: i64,
    pub release_id: i64,
    pub verdict: Verdict,
    /// Its files are staged, to be finished.
    pub staged: bool,
    /// Its files are in its Agent's spool, and this Transfer delivers them
    /// to the library they are for.
    pub transfer_id: Option<i64>,
}

/// Why a report wasn't stored.
#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    /// The report can't be stored as it is; the message says why.
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// The report's own faults, before the database is asked anything; its
/// verification with the server's Verdict, as JSON.
fn check(report: &RipReport) -> Result<(Verdict, serde_json::Value), RecordError> {
    let refuse = |message: String| Err(RecordError::Refused(message));
    if report.log.len() > LOG_MAX_BYTES {
        return refuse(format!(
            "the rip log is {} bytes, more than the {LOG_MAX_BYTES} a log may be",
            report.log.len()
        ));
    }
    if report.log.contains('\0') {
        return refuse("the rip log contains NUL characters".to_owned());
    }
    if report.read_offset.abs() > OFFSET_MAX {
        return refuse(format!(
            "a read offset of {} samples is out of range (±{OFFSET_MAX})",
            report.read_offset
        ));
    }
    let tracks = &report.verification.tracks;
    let mut previous = 0;
    for track in tracks {
        if track.number == 0 || track.number > 99 || track.number <= previous {
            return refuse(format!(
                "track {} is out of order: tracks are numbered 1 to 99, each once, in order",
                track.number
            ));
        }
        previous = track.number;
    }
    if report.read_rates.len() > READ_RATES_MAX {
        return refuse(format!(
            "the report has {} read rates, more than the {READ_RATES_MAX} it may have",
            report.read_rates.len()
        ));
    }
    for rate in &report.read_rates {
        if rate.pass == RipPass::Unknown {
            return refuse(
                "a read rate is of a pass this server doesn't know: upgrade the server".to_owned(),
            );
        }
        let fits = |value: u32| i32::try_from(value).is_ok();
        if rate.sectors == 0
            || rate.took_ms == 0
            || !fits(rate.start)
            || !fits(rate.sectors)
            || !fits(rate.took_ms)
        {
            return refuse(format!(
                "a read rate of {} sectors from {} in {} ms is out of range",
                rate.sectors, rate.start, rate.took_ms
            ));
        }
    }
    let mut stored = report.verification.clone();
    stored.judge();
    // A status from a newer Agent can't be written back, and wouldn't mean
    // anything to this server if it could.
    let json = serde_json::to_value(&stored).map_err(|_| {
        RecordError::Refused(
            "the report has a status this server doesn't know: upgrade the server".to_owned(),
        )
    })?;
    Ok((stored.verdict, json))
}

/// Store the Rip in `report` from the Agent `agent_id`. `Refused` if the
/// Disc doesn't exist, the Agent has no Drive at the report's device now,
/// or the report is malformed.
///
/// The Verdict stored is [`Verdict::of`] the evidence, which is the Agent's
/// own unless it has a bug: a Verdict that disagrees is logged and replaced.
pub async fn record(
    db: &PgPool,
    agent_id: i64,
    report: &RipReport,
) -> Result<Recorded, RecordError> {
    let (verdict, verification) = check(report)?;
    if verdict != report.verification.verdict {
        tracing::warn!(
            agent = agent_id,
            disc = report.disc_id,
            reported = ?report.verification.verdict,
            ?verdict,
            "the Agent's Verdict isn't what its evidence comes to; storing the server's"
        );
    }
    let mut tx = db.begin().await?;
    // `KEY SHARE`, as the foreign key will take: the Disc (and so its Copy)
    // can't be deleted meanwhile, and nothing else waits for it.
    let disc = sqlx::query!(
        r#"
        SELECT d.copy_id, d.release_id, d.medium_id, c.collection_id
        FROM discs d JOIN copies c ON c.id = d.copy_id
        WHERE d.id = $1
        FOR KEY SHARE OF d
        "#,
        report.disc_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        RecordError::Refused(format!("there is no Disc with the id {}", report.disc_id))
    })?;
    let drive = sqlx::query!(
        r#"
        SELECT id, vendor, model FROM drives
        WHERE agent_id = $1 AND device = $2 AND present
        ORDER BY last_seen_at DESC, id
        LIMIT 1
        FOR KEY SHARE
        "#,
        agent_id,
        report.drive.device,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        RecordError::Refused(format!(
            "the Agent has no Drive at {} now",
            report.drive.device
        ))
    })?;
    let rip_id = sqlx::query_scalar!(
        r#"
        INSERT INTO rips (disc_id, drive_id, drive_vendor, drive_model, read_offset, verdict,
                          verification, log, medium_id, cd_text)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9,
                -- The disc's CD-TEXT, from the session ripping it (#820).
                (SELECT s.cd_text FROM rip_sessions s
                 WHERE s.drive_id = $2 AND s.disc_id = $1 AND s.state = 'ripping'
                 ORDER BY s.id DESC LIMIT 1))
        RETURNING id
        "#,
        report.disc_id,
        drive.id,
        drive.vendor,
        drive.model,
        report.read_offset,
        DbVerdict::from(verdict) as DbVerdict,
        verification,
        report.log,
        disc.medium_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    record_read_rates(&mut tx, rip_id, &report.read_rates).await?;
    holdings::finish::stage(&mut tx, agent_id, rip_id, disc.medium_id, report).await?;
    let transfer_id = match &report.spooled {
        Some(spooled) => {
            Some(crate::transfers::start_rip(&mut tx, agent_id, rip_id, report, spooled).await?)
        }
        None => None,
    };
    tx.commit().await?;
    Ok(Recorded {
        rip_id,
        disc_id: report.disc_id,
        copy_id: disc.copy_id,
        collection_id: disc.collection_id,
        release_id: disc.release_id,
        verdict,
        staged: report.staged.is_some(),
        transfer_id,
    })
}

/// Keep the Rip `rip_id`'s read rates, as its Drive's history
/// (`drives::read_rates`). [`check`] has made sure they fit.
async fn record_read_rates(
    db: &mut PgConnection,
    rip_id: i64,
    rates: &[ReadRate],
) -> Result<(), sqlx::Error> {
    if rates.is_empty() {
        return Ok(());
    }
    let passes: Vec<&str> = rates
        .iter()
        .map(|rate| match rate.pass {
            RipPass::Test => "test",
            RipPass::Copy => "copy",
            RipPass::Reread | RipPass::Unknown => "reread",
        })
        .collect();
    let column = |value: fn(&ReadRate) -> u32| -> Vec<i32> {
        rates.iter().map(|rate| value(rate) as i32).collect()
    };
    sqlx::query!(
        r#"
        INSERT INTO rip_read_rates (rip_id, pass, start_sector, sectors, took_ms)
        SELECT $1, * FROM UNNEST($2::text[], $3::int[], $4::int[], $5::int[])
        "#,
        rip_id,
        &passes as &[&str],
        &column(|rate| rate.start),
        &column(|rate| rate.sectors),
        &column(|rate| rate.took_ms),
    )
    .execute(db)
    .await?;
    Ok(())
}

// --- Reading ---

/// `NotFound` unless the Copy `copy_id` exists, `Forbidden` unless `user`
/// may see it.
async fn require_copy(db: &mut PgConnection, user: &User, copy_id: i64) -> Result<(), ApiError> {
    let level = sqlx::query_scalar!(
        r#"SELECT access_to_collection(k.id, $2, $3) AS "access!: Access"
           FROM copies c JOIN collections k ON k.id = c.collection_id
           WHERE c.id = $1"#,
        copy_id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)
}

/// Every Rip of the Copy `copy_id`'s Discs: by Disc, in the Media's order,
/// and each Disc's newest first. `NotFound` if there is no such Copy.
pub async fn list_of_copy(db: &PgPool, user: &User, copy_id: i64) -> Result<Vec<Rip>, ApiError> {
    let mut conn = db.acquire().await?;
    require_copy(&mut conn, user, copy_id).await?;
    let rows = sqlx::query_as!(
        RipRow,
        r#"
        SELECT r.id, r.medium_id, r.disc_id, d.copy_id AS "copy_id?",
               r.origin AS "origin: RipOrigin", r.drive_id, r.drive_vendor, r.drive_model,
               r.read_offset, r.engine,
               r.log_claim AS "log_claim: Json<crate::scans::logs::RipLog>",
               r.files_as_ripped AS "files_as_ripped: Json<crate::scans::imported::FilesAsRipped>",
               r.holding_id, r.verdict AS "verdict: DbVerdict",
               r.verification AS "verification: Json<RipVerification>", r.ripped_at,
               r.cd_text AS "cd_text: Json<discurator_protocol::CdText>"
        FROM rips r JOIN discs d ON d.id = r.disc_id JOIN media m ON m.id = d.medium_id
        WHERE d.copy_id = $1
        ORDER BY m.position, r.id DESC
        "#,
        copy_id,
    )
    .fetch_all(&mut *conn)
    .await?;
    with_staged(&mut conn, rows.into_iter().map(Rip::from).collect()).await
}

/// The Rip `id`. `NotFound` if there is none, `Forbidden` if `user` may not
/// see its Copy.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<Rip, ApiError> {
    let mut conn = db.acquire().await?;
    let row = sqlx::query_as!(
        RipRow,
        r#"
        SELECT r.id, r.medium_id, r.disc_id, d.copy_id AS "copy_id?",
               r.origin AS "origin: RipOrigin", r.drive_id, r.drive_vendor, r.drive_model,
               r.read_offset, r.engine,
               r.log_claim AS "log_claim: Json<crate::scans::logs::RipLog>",
               r.files_as_ripped AS "files_as_ripped: Json<crate::scans::imported::FilesAsRipped>",
               r.holding_id, r.verdict AS "verdict: DbVerdict",
               r.verification AS "verification: Json<RipVerification>", r.ripped_at,
               r.cd_text AS "cd_text: Json<discurator_protocol::CdText>"
        FROM rips r LEFT JOIN discs d ON d.id = r.disc_id
        WHERE r.id = $1
        "#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    // A Rip of a Medium alone is no Collection's: like Holdings, everyone
    // signed in sees it.
    if let Some(copy_id) = row.copy_id {
        require_copy(&mut conn, user, copy_id).await?;
    }
    Ok(with_staged(&mut conn, vec![row.into()]).await?.remove(0))
}

/// The Rip `id`'s log. Errors as for [`get`].
pub async fn log(db: &PgPool, user: &User, id: i64) -> Result<String, ApiError> {
    let mut conn = db.acquire().await?;
    let row = sqlx::query!(
        r#"SELECT r.log, d.copy_id AS "copy_id?" FROM rips r LEFT JOIN discs d ON d.id = r.disc_id
           WHERE r.id = $1"#,
        id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    if let Some(copy_id) = row.copy_id {
        require_copy(&mut conn, user, copy_id).await?;
    }
    Ok(row.log)
}

/// `NotFound` unless the Rip `id` exists, `Forbidden` unless `user` may do
/// `action` to its Copy.
pub async fn require(db: &PgPool, user: &User, id: i64, action: Action) -> Result<(), ApiError> {
    let level = sqlx::query_scalar!(
        r#"SELECT access_to_collection(k.id, $2, $3) AS "access!: Access"
           FROM rips r JOIN discs d ON d.id = r.disc_id
           JOIN copies c ON c.id = d.copy_id JOIN collections k ON k.id = c.collection_id
           WHERE r.id = $1"#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::NotFound)?;
    access::require(level, action)
}

// --- Deleting ---

/// What a deleted Rip was of.
#[derive(Debug, Clone, Copy)]
pub struct Deleted {
    /// Its Disc, that Disc's Copy and the Copy's Collection; `None` for an
    /// Imported Rip of a Medium alone.
    pub disc: Option<(i64, i64, i64)>,
    pub release_id: i64,
}

/// Delete the Rip `id`. `NotFound` if there is none, `Forbidden` if `user`
/// may not edit its Copy (or, for a Rip of a Medium alone, isn't an
/// Administrator).
pub async fn delete(db: &PgPool, user: &User, id: i64) -> Result<Deleted, ApiError> {
    let mut tx = db.begin().await?;
    let row = sqlx::query!(
        r#"
        SELECT r.disc_id, d.copy_id AS "copy_id?", m.release_id,
               c.collection_id AS "collection_id?",
               access_to_collection(k.id, $2, $3) AS "access?: Access"
        FROM rips r
        JOIN media m ON m.id = r.medium_id
        LEFT JOIN discs d ON d.id = r.disc_id
        LEFT JOIN copies c ON c.id = d.copy_id
        LEFT JOIN collections k ON k.id = c.collection_id
        WHERE r.id = $1
        FOR UPDATE OF r
        "#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    match row.access {
        Some(access) => access::require(access, Action::Edit)?,
        None if user.is_admin => {}
        None => return Err(ApiError::Forbidden(crate::auth::ADMIN_ONLY.to_owned())),
    }
    // Staging a file takes the Rip `KEY SHARE`, so none is staged meanwhile.
    let staged = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM library_files WHERE rip_id = $1 AND holding_id IS NULL"#,
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    if staged > 0 {
        return Err(ApiError::Conflict(format!(
            "the Rip has {staged} staged file{}: finish or discard {} first",
            if staged == 1 { "" } else { "s" },
            if staged == 1 { "it" } else { "them" },
        )));
    }
    sqlx::query!("DELETE FROM rips WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Deleted {
        disc: match (row.disc_id, row.copy_id, row.collection_id) {
            (Some(disc_id), Some(copy_id), Some(collection_id)) => {
                Some((disc_id, copy_id, collection_id))
            }
            _ => None,
        },
        release_id: row.release_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disc_takes_its_best_rip_and_a_copy_its_worst_disc() {
        use RipState::*;
        assert_eq!(RipState::of_disc(None), NotRipped);
        assert_eq!(RipState::of_disc(Some(Verdict::Secure)), Secure);
        assert_eq!(RipState::of_copy([]), NotRipped);
        assert_eq!(RipState::of_copy([Accurate, Accurate]), Accurate);
        assert_eq!(RipState::of_copy([Accurate, Secure]), Secure);
        assert_eq!(RipState::of_copy([Secure, Suspect, Accurate]), Suspect);
        assert_eq!(RipState::of_copy([Accurate, NotRipped]), NotRipped);
        assert_eq!(RipState::of_copy([Suspect, NotRipped]), NotRipped);
        for state in [Accurate, Secure, Suspect, NotRipped] {
            assert_eq!(serde_json::to_value(state).unwrap(), state.sql());
        }
    }
}
