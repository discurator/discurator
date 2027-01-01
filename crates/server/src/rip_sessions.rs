//! Rip sessions (GLOSSARY): the ripping of one Disc in one Drive, from
//! inserting it to the finished files. The Agent's side is the protocol's
//! `sessions` module; this is the server's.
//!
//! - **A disc goes in.** The Agent's `disc` report makes the Drive's session:
//!   its TOC, MusicBrainz disc ID and codes ([`disc_reported`]). A Drive has
//!   one session whose disc is in it (`removed_at` unset); the same disc
//!   reported again (after a reconnect) keeps it. The **candidates** are
//!   the Discs whose Medium has that disc ID, with their Copy, Collection
//!   and Release, so a User can pick one; with none, the User finds the
//!   Release (MusicBrainz, Discogs), adds a Copy, and picks its Disc.
//! - **A User starts the Rip** ([`start`]): the Disc, the Media library
//!   (suggested: the Disc's Collection's default, else the Drive's last),
//!   and how to finish it (new, replace or alongside). A library on another
//!   Agent gets it through a Transfer: it is staged in the ripping Agent's
//!   spool, and delivered to the library's staging folder (#57,
//!   `transfers`), then finished as any. The Drive must know its read
//!   offset. The Medium learns the disc ID, so the next disc like it
//!   matches. The server sends `start_rip`, staging in
//!   `<root>/.discurator-staging/rip-<session>-<n>`.
//! - **While it rips**, the Agent's progress is kept with the session
//!   ([`progress`]) and every change is a `rip_session_changed` event.
//! - **It ends** with the Rip's report, recorded as usual (`rips::record`),
//!   which makes the session `ripped` and finishes the staged files as the
//!   User chose, if the Verdict is Accurate or Secure (`holdings::finish`);
//!   a Suspect Rip waits for a User. Or it ends `cancelled` or `failed`
//!   ([`ended`]), also when the Agent refuses to start it or, having
//!   restarted, reports the disc as not ripping.
//! - The disc staying in, a finished session can be started again: a
//!   re-rip.

use std::time::Duration;

use chrono::{DateTime, Utc};
use discurator_protocol::{
    Command, DiscReport, DriveTarget, Outcome, RipEndOutcome, RipEnded, RipLog, RipPass,
    RipProgress, Staging, StartRip, Verdict, rips::LOG_MAX_BYTES,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;

use crate::{
    AppState,
    access::{self, Access, Action},
    auth::User,
    connections::{AskError, SendError},
    drives,
    error::ApiError,
    events::LiveEvent,
    following,
    formats::Format,
    history,
    holdings::finish::FinishInput,
    media_libraries,
    rips::DbVerdict,
    stopped::StoppedBy,
};

/// Where a Rip session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "rip_session_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum RipSessionState {
    /// The disc is in, waiting for a User to start a Rip.
    Inserted,
    Ripping,
    /// The Rip is recorded: `rip_id`.
    Ripped,
    /// Stopped: `stopped_by` says who did.
    Cancelled,
    /// The Rip didn't make it: `message` says why.
    Failed,
}

/// How a session's Rip goes into a Holding, once it is Accurate or Secure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionFinish {
    /// Into a new Holding, or the Release's Holding in the library that
    /// doesn't have the Disc's Medium yet.
    #[default]
    New,
    /// Into this Holding, replacing its files of the Rip's Tracks.
    Replace { holding_id: i64 },
    /// Into a new Holding beside the Release's others.
    Alongside,
}

impl SessionFinish {
    fn input(self) -> FinishInput {
        match self {
            Self::New => FinishInput::New {},
            Self::Replace { holding_id } => FinishInput::Replace { holding_id },
            Self::Alongside => FinishInput::Alongside {},
        }
    }
}

/// A track's ISRC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SessionIsrc {
    pub track: u8,
    #[schema(example = "JPTO09900101")]
    pub isrc: String,
}

/// How far a session's Rip has got, as the Agent last said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SessionProgress {
    /// The track being read: 0 for a hidden track one.
    pub track: u8,
    /// `test`, `copy` or `reread`.
    #[schema(example = "copy")]
    pub pass: String,
    /// Sectors of this pass of this track done, and in all.
    pub done: u32,
    pub total: u32,
    /// Tracks finished, and to rip in all.
    pub tracks_done: u32,
    pub tracks_total: u32,
    /// Read errors so far in the tracks finished (#762): the stretches of
    /// audio no two clean reads agreed on. Left out by an Agent too old to
    /// count them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_errors: Option<u32>,
    /// Sectors read again so far in the tracks finished. Left out by an
    /// Agent too old to count them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reread_sectors: Option<u32>,
}

/// A Disc the session's disc may be: its Medium has the disc's
/// MusicBrainz disc ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Candidate {
    pub disc_id: i64,
    pub copy_id: i64,
    pub collection_id: i64,
    pub collection_name: String,
    pub release_id: i64,
    /// The Release's title, as printed.
    pub release_title: String,
    /// The Medium's position in the Release: 1, 2, …
    pub medium_position: i16,
    /// The Collection's default library for Rips, if it has one.
    pub default_media_library_id: Option<i64>,
    /// How many Holdings the Release has: a re-rip if any.
    pub holdings: i64,
}

/// A Rip session.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RipSession {
    pub id: i64,
    pub drive_id: i64,
    /// The Drive's Agent.
    pub agent_id: i64,
    pub state: RipSessionState,
    /// Who stopped its Rip, or asked it to stop while it still rips: `null`
    /// for one nobody did, and for one stopped before 1.9.
    pub stopped_by: Option<StoppedBy>,
    /// Whether the disc is still in the Drive.
    pub in_drive: bool,
    /// The disc's MusicBrainz disc ID.
    #[schema(example = "nljDXdC8B_pDwbdY1vZJvdrAZI4-")]
    pub musicbrainz_id: String,
    /// Its TOC as MusicBrainz takes it (`GET /api/musicbrainz/discids/{id}?toc=`).
    #[schema(example = "1+4+55370+150+11563+25174+45863")]
    pub toc: String,
    /// Its audio tracks' numbers.
    pub tracks: Vec<i16>,
    /// Audio before track 1, in sectors, if there is any.
    pub htoa_sectors: Option<i32>,
    /// Its Media Catalog Number, if it has one.
    pub mcn: Option<String>,
    pub isrcs: Vec<SessionIsrc>,
    /// Its CD-TEXT (#820), if it has any and its Agent reads it: the
    /// album's and each track's title, performer, songwriter and composer.
    /// It never fills in a Release by itself; the ripping flow seeds a
    /// search with it.
    pub cd_text: Option<discurator_protocol::CdText>,
    /// The Discs it may be.
    pub candidates: Vec<Candidate>,
    /// The library the Drive last ripped into.
    pub last_media_library_id: Option<i64>,
    /// What the Rip was started with.
    pub disc_id: Option<i64>,
    pub media_library_id: Option<i64>,
    pub finish: Option<SessionFinish>,
    /// While ripping.
    pub progress: Option<SessionProgress>,
    /// The Rip, once recorded, and its Verdict.
    pub rip_id: Option<i64>,
    pub verdict: Option<Verdict>,
    /// Why it failed.
    pub message: Option<String>,
    /// Who started its Rip, and their name (#762); `null` before one is
    /// started, or once the User is gone.
    pub started_by: Option<i64>,
    pub started_by_name: Option<String>,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    pub started_by_username: Option<String>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// How to start a session's Rip.
#[derive(Debug, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct StartInput {
    /// The Disc the disc is.
    pub disc_id: i64,
    /// Where the Rip goes: a library on the Drive's Agent.
    pub media_library_id: i64,
    /// How it is finished into a Holding. `{"outcome": "new"}` when left out.
    #[serde(default)]
    pub finish: SessionFinish,
    /// The audio tracks to rip; every one when left out or empty.
    #[serde(default)]
    pub tracks: Vec<u8>,
    /// The MusicBrainz release the disc is, to link the Disc's Release to
    /// (#432): the link alone, as saving the Release's links does, with no
    /// field pulled or changed. A Release linked to no MusicBrainz release
    /// gets it, one linked to it already stays so, and one linked to
    /// another keeps that link unless `relink`. Another Release linked to
    /// it is a 409.
    #[serde(default)]
    pub musicbrainz_id: Option<uuid::Uuid>,
    /// With `musicbrainz_id`: replace the Release's link to another
    /// MusicBrainz release with it.
    #[serde(default)]
    pub relink: bool,
}

/// A change to tell browsers about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Changed {
    pub session_id: i64,
    pub drive_id: i64,
}

impl Changed {
    pub fn event(self) -> LiveEvent {
        LiveEvent::RipSessionChanged {
            session_id: self.session_id,
            drive_id: self.drive_id,
        }
    }
}

// --- What the Agent reports ---

/// The Drive `device` of the Agent `agent_id`, if it is present.
async fn drive_of(db: &mut PgConnection, agent_id: i64, device: &str) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM drives WHERE agent_id = $1 AND device = $2 AND present
         ORDER BY last_seen_at DESC LIMIT 1",
        agent_id,
        device
    )
    .fetch_optional(db)
    .await
}

/// How many Rip sessions [`end_every`] ended, and how many of them were
/// ripping.
pub struct EndedEvery {
    pub ended: u64,
    pub ripping: u64,
}

/// End every Rip session whose disc is in, as its disc coming out would,
/// failing those ripping with `message`: for a copy of another server's
/// database (`adopt-copy`), whose Drives are that server's Agents'.
pub async fn end_every(tx: &mut PgConnection, message: &str) -> sqlx::Result<EndedEvery> {
    let ended = sqlx::query!(
        r#"
        WITH ended AS (
            UPDATE rip_sessions SET removed_at = coalesce(removed_at, now()), updated_at = now(),
                state = CASE WHEN state = 'ripping' THEN 'failed' ELSE state END,
                message = CASE WHEN state = 'ripping' THEN $1 ELSE message END,
                progress = NULL
            WHERE removed_at IS NULL OR state = 'ripping'
            RETURNING old.state = 'ripping' AS was_ripping
        )
        SELECT count(*) AS "ended!", count(*) FILTER (WHERE was_ripping) AS "ripping!" FROM ended
        "#,
        message,
    )
    .fetch_one(tx)
    .await?;
    Ok(EndedEvery {
        ended: ended.ended as u64,
        ripping: ended.ripping as u64,
    })
}

/// The Agent `agent_id` says what is in one of its Drives: the sessions that
/// changed. A report for a Drive also says it isn't ripping, so a session
/// still `ripping` there failed (the Agent restarted).
pub async fn disc_reported(
    db: &PgPool,
    agent_id: i64,
    report: &DiscReport,
) -> sqlx::Result<Vec<Changed>> {
    let mut tx = db.begin().await?;
    let Some(drive_id) = drive_of(&mut tx, agent_id, &report.drive.device).await? else {
        tracing::warn!(
            agent = agent_id,
            device = report.drive.device,
            "a disc report for a Drive the Agent hasn't reported"
        );
        return Ok(Vec::new());
    };
    let current = sqlx::query!(
        r#"SELECT id, state AS "state: RipSessionState", musicbrainz_id, toc
           FROM rip_sessions WHERE drive_id = $1 AND removed_at IS NULL FOR UPDATE"#,
        drive_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let mut changed = Vec::new();
    let same = match (&current, &report.disc) {
        (Some(current), Some(disc)) => {
            current.musicbrainz_id == disc.musicbrainz_id && current.toc == disc.toc
        }
        _ => false,
    };
    if let Some(current) = &current {
        let ripping = current.state == RipSessionState::Ripping;
        if same {
            if ripping {
                sqlx::query!(
                    "UPDATE rip_sessions SET state = 'failed', progress = NULL, updated_at = now(),
                         message = 'The Agent stopped ripping it: it may have restarted.'
                     WHERE id = $1",
                    current.id
                )
                .execute(&mut *tx)
                .await?;
                changed.push(Changed {
                    session_id: current.id,
                    drive_id,
                });
            }
        } else {
            sqlx::query!(
                "UPDATE rip_sessions SET removed_at = now(), updated_at = now(),
                     state = CASE WHEN state = 'ripping' THEN 'failed' ELSE state END,
                     message = CASE WHEN state = 'ripping'
                         THEN 'The disc came out, or the Agent stopped ripping it.'
                         ELSE message END,
                     progress = NULL
                 WHERE id = $1",
                current.id
            )
            .execute(&mut *tx)
            .await?;
            changed.push(Changed {
                session_id: current.id,
                drive_id,
            });
        }
    }
    if let Some(disc) = &report.disc
        && !same
    {
        let tracks: Vec<i16> = disc.tracks.iter().map(|&track| i16::from(track)).collect();
        let isrcs: Vec<SessionIsrc> = disc
            .isrcs
            .iter()
            .map(|isrc| SessionIsrc {
                track: isrc.track,
                isrc: isrc.isrc.clone(),
            })
            .collect();
        let id = sqlx::query_scalar!(
            "INSERT INTO rip_sessions
                 (drive_id, musicbrainz_id, toc, tracks, htoa_sectors, mcn, isrcs, cd_text)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
             RETURNING id",
            drive_id,
            disc.musicbrainz_id,
            disc.toc,
            &tracks,
            disc.htoa_sectors.map(|sectors| sectors as i32),
            disc.mcn,
            Json(&isrcs) as _,
            disc.cd_text.as_ref().map(Json) as _
        )
        .fetch_one(&mut *tx)
        .await?;
        changed.push(Changed {
            session_id: id,
            drive_id,
        });
    }
    tx.commit().await?;
    Ok(changed)
}

/// The ripping session of the Agent's Drive `drive` for the Disc
/// `disc_id`, if there is one.
async fn ripping(
    db: &mut PgConnection,
    agent_id: i64,
    drive: &DriveTarget,
    disc_id: i64,
) -> sqlx::Result<Option<(i64, i64)>> {
    Ok(sqlx::query!(
        "SELECT s.id, s.drive_id FROM rip_sessions s JOIN drives d ON d.id = s.drive_id
         WHERE d.agent_id = $1 AND d.device = $2 AND s.state = 'ripping' AND s.disc_id = $3",
        agent_id,
        drive.device,
        disc_id
    )
    .fetch_optional(db)
    .await?
    .map(|row| (row.id, row.drive_id)))
}

/// The Agent's progress on a Rip.
pub async fn progress(
    db: &PgPool,
    agent_id: i64,
    progress: &RipProgress,
) -> sqlx::Result<Option<Changed>> {
    let mut conn = db.acquire().await?;
    let Some((session_id, drive_id)) =
        ripping(&mut conn, agent_id, &progress.drive, progress.disc_id).await?
    else {
        return Ok(None);
    };
    let kept = SessionProgress {
        track: progress.track,
        pass: match progress.pass {
            RipPass::Test => "test",
            RipPass::Copy => "copy",
            RipPass::Reread => "reread",
            RipPass::Unknown => "unknown",
        }
        .to_owned(),
        done: progress.done,
        total: progress.total,
        tracks_done: progress.tracks_done,
        tracks_total: progress.tracks_total,
        read_errors: progress.read_errors,
        reread_sectors: progress.reread_sectors,
    };
    sqlx::query!(
        "UPDATE rip_sessions SET progress = $2, updated_at = now() WHERE id = $1",
        session_id,
        Json(&kept) as _
    )
    .execute(&mut *conn)
    .await?;
    Ok(Some(Changed {
        session_id,
        drive_id,
    }))
}

/// A Rip ended without a report.
pub async fn ended(db: &PgPool, agent_id: i64, ended: &RipEnded) -> sqlx::Result<Option<Changed>> {
    let mut conn = db.acquire().await?;
    let Some((session_id, drive_id)) =
        ripping(&mut conn, agent_id, &ended.drive, ended.disc_id).await?
    else {
        return Ok(None);
    };
    let (state, message) = match &ended.outcome {
        RipEndOutcome::Cancelled => (RipSessionState::Cancelled, None),
        RipEndOutcome::Failed { message } => (RipSessionState::Failed, Some(message.clone())),
        RipEndOutcome::Unknown => (
            RipSessionState::Failed,
            Some("The Rip ended, for a reason this server doesn't know.".to_owned()),
        ),
    };
    sqlx::query!(
        "UPDATE rip_sessions SET state = $2, message = $3, progress = NULL, updated_at = now(),
             stopped_by = CASE WHEN $2 = 'cancelled'::rip_session_state
                               THEN coalesce(stopped_by, 'server') END
         WHERE id = $1",
        session_id,
        state as _,
        message
    )
    .execute(&mut *conn)
    .await?;
    Ok(Some(Changed {
        session_id,
        drive_id,
    }))
}

/// The Rip the Agent ripped in a session is recorded: the session, and
/// how to finish the Rip, if a session ripped it.
pub async fn ripped(
    db: &PgPool,
    agent_id: i64,
    drive: &DriveTarget,
    disc_id: i64,
    rip_id: i64,
) -> sqlx::Result<Option<(Changed, FinishInput)>> {
    let mut conn = db.acquire().await?;
    let Some((session_id, drive_id)) = ripping(&mut conn, agent_id, drive, disc_id).await? else {
        return Ok(None);
    };
    let finish = sqlx::query_scalar!(
        r#"UPDATE rip_sessions SET state = 'ripped', rip_id = $2, progress = NULL,
               message = NULL, updated_at = now()
           WHERE id = $1
           RETURNING finish AS "finish: Json<SessionFinish>""#,
        session_id,
        rip_id
    )
    .fetch_one(&mut *conn)
    .await?;
    Ok(Some((
        Changed {
            session_id,
            drive_id,
        },
        finish.map_or(FinishInput::New {}, |finish| finish.0.input()),
    )))
}

/// The Agent answered the command that was to start a session's Rip with a
/// failure: the session failed.
pub async fn start_refused(
    db: &PgPool,
    agent_id: i64,
    command_id: i64,
    message: &str,
) -> sqlx::Result<Option<Changed>> {
    Ok(sqlx::query!(
        "UPDATE rip_sessions s SET state = 'failed', message = $3, updated_at = now()
         FROM drives d
         WHERE d.id = s.drive_id AND d.agent_id = $1 AND s.command_id = $2
             AND s.state = 'ripping'
         RETURNING s.id, s.drive_id",
        agent_id,
        command_id,
        message
    )
    .fetch_optional(db)
    .await?
    .map(|row| Changed {
        session_id: row.id,
        drive_id: row.drive_id,
    }))
}

// --- What Users see and do ---

/// The sessions whose disc is in a Drive, or that are ripping, by Drive,
/// as `user` sees them.
pub async fn current(db: &PgPool, user: &User) -> Result<Vec<RipSession>, ApiError> {
    let ids = sqlx::query_scalar!(
        "SELECT id FROM rip_sessions WHERE removed_at IS NULL OR state = 'ripping'
         ORDER BY drive_id, id"
    )
    .fetch_all(db)
    .await?;
    let mut sessions = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(session) = get(db, user, id).await? {
            sessions.push(session);
        }
    }
    Ok(sessions)
}

/// One session, with the candidates `user` may see: the Discs of Copies in
/// Collections hidden from them aren't offered.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<Option<RipSession>, ApiError> {
    let Some(row) = sqlx::query!(
        r#"SELECT s.id, s.drive_id, d.agent_id, s.state AS "state: RipSessionState",
                  CASE WHEN s.state IN ('ripping', 'cancelled') THEN s.stopped_by END
                      AS "stopped_by: StoppedBy",
                  s.removed_at IS NULL AS "in_drive!", s.musicbrainz_id, s.toc, s.tracks,
                  s.htoa_sectors, s.mcn, s.isrcs AS "isrcs: Json<Vec<SessionIsrc>>",
                  s.cd_text AS "cd_text: Json<discurator_protocol::CdText>",
                  d.last_media_library_id, s.disc_id, s.media_library_id,
                  s.finish AS "finish: Json<SessionFinish>",
                  s.progress AS "progress: Json<SessionProgress>",
                  s.rip_id, r.verdict AS "verdict?: DbVerdict", s.message,
                  s.started_by, u.name AS "started_by_name?",
                  u.username AS started_by_username,
                  s.inserted_at, s.updated_at
           FROM rip_sessions s
           JOIN drives d ON d.id = s.drive_id
           LEFT JOIN rips r ON r.id = s.rip_id
           LEFT JOIN users u ON u.id = s.started_by
           WHERE s.id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let candidates = sqlx::query_as!(
        Candidate,
        r#"SELECT d.id AS disc_id, d.copy_id, c.collection_id, k.name AS collection_name,
                  d.release_id, t.original AS release_title, m.position AS medium_position,
                  k.default_media_library_id,
                  (SELECT count(*) FROM ordinary_holdings h WHERE h.release_id = d.release_id)
                      AS "holdings!"
           FROM medium_disc_ids x
           JOIN media m ON m.id = x.medium_id
           JOIN discs d ON d.medium_id = m.id
           JOIN copies c ON c.id = d.copy_id
           JOIN collections k ON k.id = c.collection_id
           JOIN releases r ON r.id = d.release_id
           JOIN texts t ON t.id = r.title_id
           WHERE x.disc_id = $1 AND m.format = 'cd'
             AND access_to_collection(k.id, $2, $3) >= 'view'
           ORDER BY k.name, t.original, d.copy_id, m.position"#,
        row.musicbrainz_id,
        user.id,
        user.is_admin,
    )
    .fetch_all(db)
    .await?;
    Ok(Some(RipSession {
        id: row.id,
        drive_id: row.drive_id,
        agent_id: row.agent_id,
        state: row.state,
        stopped_by: row.stopped_by,
        in_drive: row.in_drive,
        musicbrainz_id: row.musicbrainz_id,
        toc: row.toc,
        tracks: row.tracks,
        htoa_sectors: row.htoa_sectors,
        mcn: row.mcn,
        isrcs: row.isrcs.0,
        cd_text: row.cd_text.map(|text| text.0),
        candidates,
        last_media_library_id: row.last_media_library_id,
        disc_id: row.disc_id,
        media_library_id: row.media_library_id,
        finish: row.finish.map(|finish| finish.0),
        progress: row.progress.map(|progress| progress.0),
        rip_id: row.rip_id,
        verdict: row.verdict.map(Verdict::from),
        message: row.message,
        started_by: row.started_by,
        started_by_name: row.started_by_name,
        started_by_username: row.started_by_username,
        inserted_at: row.inserted_at,
        updated_at: row.updated_at,
    }))
}

/// A running Rip's log so far (#762), from byte `offset` on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SessionLog {
    /// Whether the Agent sends its log while it rips: `false` for an older
    /// Agent, or before the first line, and then `log` is empty.
    pub available: bool,
    /// The log from `offset` on.
    pub log: String,
    /// Where `log` starts, in bytes of the whole log's UTF-8.
    pub offset: usize,
    /// The whole log's length, in bytes: the `offset` to ask for next.
    pub length: usize,
    /// Whether the session is still ripping, so more may come. Once its Rip
    /// is recorded, `GET /api/rips/{id}/log` is the log of record.
    pub ripping: bool,
}

/// The session `id`'s running log so far, from `offset` on, if there is
/// such a session. `BadRequest` for an offset past its end or inside a
/// character.
pub async fn log(db: &PgPool, id: i64, offset: usize) -> Result<Option<SessionLog>, ApiError> {
    let Some(row) = sqlx::query!(
        r#"SELECT log, state = 'ripping' AS "ripping!" FROM rip_sessions WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?
    else {
        return Ok(None);
    };
    let available = row.log.is_some();
    let whole = row.log.unwrap_or_default();
    let Some(rest) = whole.get(offset..) else {
        return Err(ApiError::BadRequest(format!(
            "offset {offset} isn't in the log, which is {} bytes",
            whole.len()
        )));
    };
    Ok(Some(SessionLog {
        available,
        log: rest.to_owned(),
        offset,
        length: whole.len(),
        ripping: row.ripping,
    }))
}

/// Keep the log so far the Agent `agent_id` sent for the Rip it is running
/// in the Drive (#762). `None` when no such session is ripping.
pub async fn log_reported(
    db: &PgPool,
    agent_id: i64,
    reported: &RipLog,
) -> sqlx::Result<Option<Changed>> {
    let mut conn = db.acquire().await?;
    let Some((session_id, drive_id)) =
        ripping(&mut conn, agent_id, &reported.drive, reported.disc_id).await?
    else {
        return Ok(None);
    };
    // One longer than a Rip's log may be isn't kept (the last one is).
    if reported.log.len() > LOG_MAX_BYTES {
        tracing::warn!(
            agent = agent_id,
            session = session_id,
            bytes = reported.log.len(),
            "left out a running Rip's log longer than a log may be"
        );
        return Ok(None);
    }
    sqlx::query!(
        "UPDATE rip_sessions SET log = $2, updated_at = now() WHERE id = $1",
        session_id,
        reported.log,
    )
    .execute(&mut *conn)
    .await?;
    Ok(Some(Changed {
        session_id,
        drive_id,
    }))
}

fn offline(error: SendError) -> ApiError {
    ApiError::Conflict(format!("the Drive's Agent can't be told: {error}"))
}

/// Start the Rip of the session `id` as `input` says, for `user`.
pub async fn start(
    state: &AppState,
    user: &User,
    id: i64,
    input: StartInput,
) -> Result<RipSession, ApiError> {
    history::set_run(history::Run::Rip);
    let mut tx = state.db.begin().await?;
    let session = sqlx::query!(
        r#"SELECT s.state AS "state: RipSessionState", s.removed_at IS NULL AS "in_drive!",
                  s.musicbrainz_id, s.tracks, d.id AS drive_id, d.agent_id, d.device, d.present,
                  COALESCE(d.offset_override, d.looked_up_offset) AS "offset",
                  to_jsonb(s) AS "previous!", d.last_media_library_id
           FROM rip_sessions s JOIN drives d ON d.id = s.drive_id
           WHERE s.id = $1 FOR UPDATE OF s"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !session.in_drive || !session.present {
        return Err(ApiError::Conflict(
            "the disc isn't in the Drive any more".to_owned(),
        ));
    }
    if session.state == RipSessionState::Ripping {
        return Err(ApiError::Conflict("it is ripping already".to_owned()));
    }
    let Some(read_offset) = session.offset else {
        return Err(ApiError::Conflict(
            "the Drive's read offset isn't known: set it first".to_owned(),
        ));
    };
    if let Some(&track) = input
        .tracks
        .iter()
        .find(|&&track| !session.tracks.contains(&i16::from(track)))
    {
        return Err(ApiError::BadRequest(format!(
            "track {track} isn't an audio track on the disc"
        )));
    }
    let disc = sqlx::query!(
        r#"SELECT d.medium_id, c.release_id, m.format AS "format: Format",
                  access_to_collection(k.id, $2, $3) AS "access!: Access"
           FROM discs d
           JOIN media m ON m.id = d.medium_id
           JOIN copies c ON c.id = d.copy_id JOIN collections k ON k.id = c.collection_id
           WHERE d.id = $1"#,
        input.disc_id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?
    .filter(|disc| access::permits(disc.access, Action::View))
    .ok_or_else(|| ApiError::Unprocessable(format!("there is no Disc {}", input.disc_id)))?;
    access::require(disc.access, Action::Edit)?;
    if !disc.format.rippable() {
        return Err(ApiError::Conflict(format!(
            "Disc {} is {}: only CD Discs can be ripped",
            input.disc_id,
            disc.format.name()
        )));
    }
    // The Release's MusicBrainz link before, when this links it.
    let relinked = match input.musicbrainz_id {
        Some(musicbrainz_id) => {
            link(&mut tx, disc.release_id, musicbrainz_id, input.relink).await?
        }
        None => None,
    };
    let library = media_libraries::get(&state.db, input.media_library_id)
        .await?
        .ok_or_else(|| {
            ApiError::Unprocessable(format!(
                "there is no Media library {}",
                input.media_library_id
            ))
        })?;
    following::refuse_change(&library)?;
    // A library on another Agent gets the Rip through a Transfer, from the
    // ripping Agent's spool (#57).
    let elsewhere = library.agent_id != session.agent_id;
    if elsewhere && !state.transfer_spool.available() {
        return Err(ApiError::Unprocessable(
            "the Media library is on another Agent, and the server has no data directory to \
             relay the Rip's files through (DISCURATOR_DATA_DIR)"
                .to_owned(),
        ));
    }
    if !library.root_allowed {
        return Err(ApiError::Unprocessable(format!(
            "the Agent doesn't allow Media libraries in {} now",
            library.root_path
        )));
    }
    let drive = drives::get(&state.db, session.drive_id)
        .await?
        .ok_or_else(|| ApiError::Conflict("the Drive isn't there any more".to_owned()))?;
    let reading = drives::reading(&mut tx, &drive).await?;
    let name = format!("rip-{id}-{}", Utc::now().timestamp_millis());
    let command = Command::StartRip(StartRip {
        drive: DriveTarget::new(&session.device),
        disc_id: input.disc_id,
        read_offset,
        musicbrainz_id: session.musicbrainz_id.clone(),
        staging: if elsewhere {
            Staging::Spool {
                name,
                media_library_id: Some(library.id),
            }
        } else {
            Staging::Library {
                media_library_id: library.id,
                root: library.root_path.clone(),
                name,
            }
        },
        tracks: input.tracks.clone(),
        reading: Some(reading),
    });
    // The session is ripping, under the command's id, before the Agent is
    // told: an Agent refuses at once (a busy Drive, a staging root it
    // doesn't allow), and its answer finds the session only once this is
    // committed (#305).
    let command_id = state.connections.command_id();
    sqlx::query!(
        "UPDATE rip_sessions SET state = 'ripping', disc_id = $2, media_library_id = $3,
             finish = $4, command_id = $5, started_by = $6, progress = NULL, rip_id = NULL,
             message = NULL, log = NULL, stopped_by = NULL, updated_at = now()
         WHERE id = $1",
        id,
        input.disc_id,
        library.id,
        Json(&input.finish) as _,
        command_id.0 as i64,
        user.id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE drives SET last_media_library_id = $2 WHERE id = $1",
        session.drive_id,
        library.id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Err(error) = state
        .connections
        .send_as(session.agent_id, command_id, command)
    {
        // Nothing was sent, so nothing can have answered: the session and
        // the Drive are as they were.
        let mut tx = state.db.begin().await?;
        sqlx::query!(
            "UPDATE rip_sessions s SET state = p.state, disc_id = p.disc_id,
                 media_library_id = p.media_library_id, finish = p.finish,
                 command_id = p.command_id, started_by = p.started_by, progress = p.progress,
                 rip_id = p.rip_id, message = p.message, log = p.log,
                 stopped_by = p.stopped_by, updated_at = p.updated_at
             FROM jsonb_populate_record(NULL::rip_sessions, $2) p
             WHERE s.id = $1 AND s.command_id = $3 AND s.state = 'ripping'",
            id,
            session.previous,
            command_id.0 as i64
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "UPDATE drives SET last_media_library_id = $2 WHERE id = $1",
            session.drive_id,
            session.last_media_library_id
        )
        .execute(&mut *tx)
        .await?;
        if let Some(previous) = relinked {
            sqlx::query!(
                "SELECT id FROM releases WHERE id = $1 FOR UPDATE",
                disc.release_id
            )
            .fetch_optional(&mut *tx)
            .await?;
            let history =
                history::Tracker::of(&mut tx, history::Kind::Release, &[disc.release_id]).await?;
            sqlx::query!(
                "UPDATE releases SET musicbrainz_id = $2, updated_at = now(),
                     revision = revision + 1
                 WHERE id = $1 AND musicbrainz_id = $3",
                disc.release_id,
                previous,
                input.musicbrainz_id,
            )
            .execute(&mut *tx)
            .await?;
            history.record(&mut tx).await?;
        }
        tx.commit().await?;
        return Err(offline(error));
    }
    // The next disc like this one matches the Disc.
    let mut tx = state.db.begin().await?;
    sqlx::query!(
        "SELECT id FROM releases WHERE id = $1 FOR UPDATE",
        disc.release_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Release, &[disc.release_id]).await?;
    sqlx::query!(
        "INSERT INTO medium_disc_ids (medium_id, disc_id) VALUES ($1, $2) ON CONFLICT DO NOTHING",
        disc.medium_id,
        session.musicbrainz_id
    )
    .execute(&mut *tx)
    .await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        session = id,
        disc = input.disc_id,
        library = library.id,
        user = user.id,
        linked = relinked.is_some(),
        "started a Rip"
    );
    if relinked.is_some() {
        state.events.publish(LiveEvent::ReleaseChanged {
            release_id: disc.release_id,
        });
    }
    state.events.publish(
        Changed {
            session_id: id,
            drive_id: session.drive_id,
        }
        .event(),
    );
    get(&state.db, user, id).await?.ok_or(ApiError::NotFound)
}

/// Link the Release `release_id` to the MusicBrainz release
/// `musicbrainz_id` and nothing else, unless it is linked to another and
/// not `relink`: its link before when it changed (`Some(None)` for none).
/// `Conflict` when another Release is linked to the release.
async fn link(
    tx: &mut PgConnection,
    release_id: i64,
    musicbrainz_id: uuid::Uuid,
    relink: bool,
) -> Result<Option<Option<uuid::Uuid>>, ApiError> {
    let before = sqlx::query_scalar!(
        "SELECT musicbrainz_id FROM releases WHERE id = $1 FOR UPDATE",
        release_id
    )
    .fetch_one(&mut *tx)
    .await?;
    match before {
        Some(linked) if linked == musicbrainz_id => return Ok(None),
        Some(_) if !relink => return Ok(None),
        _ => {}
    }
    let history = history::Tracker::of(tx, history::Kind::Release, &[release_id]).await?;
    sqlx::query!(
        "UPDATE releases SET musicbrainz_id = $2, updated_at = now(), revision = revision + 1
         WHERE id = $1",
        release_id,
        musicbrainz_id,
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("releases_musicbrainz_id") => {
            ApiError::Conflict(format!(
                "another Release is linked to the MusicBrainz release {musicbrainz_id}"
            ))
        }
        _ => error.into(),
    })?;
    history.record(tx).await?;
    Ok(Some(before))
}

/// How long a tray command waits for the Agent's answer: a USB drive can
/// take a few seconds to spin down and open.
const TRAY_TIMEOUT: Duration = Duration::from_secs(30);

/// Ask the Agent to stop the session's Rip. It ends `cancelled` when the
/// Agent says so.
pub async fn cancel(state: &AppState, id: i64) -> Result<(), ApiError> {
    let session = sqlx::query!(
        r#"SELECT s.state AS "state: RipSessionState", s.drive_id, d.agent_id, d.device
           FROM rip_sessions s JOIN drives d ON d.id = s.drive_id WHERE s.id = $1"#,
        id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    if session.state != RipSessionState::Ripping {
        return Err(ApiError::Conflict("it isn't ripping".to_owned()));
    }
    // Before the Agent is told: it may say the Rip ended at once.
    let asked = sqlx::query_scalar!(
        "UPDATE rip_sessions SET stopped_by = 'user', updated_at = now()
         WHERE id = $1 AND state = 'ripping' AND stopped_by IS NULL RETURNING id",
        id
    )
    .fetch_optional(&state.db)
    .await?
    .is_some();
    let sent = state.connections.send(
        session.agent_id,
        Command::CancelRip {
            drive: DriveTarget::new(&session.device),
        },
    );
    if let Err(error) = sent {
        // It wasn't asked, and rips on as far as the server knows.
        if asked {
            sqlx::query!(
                "UPDATE rip_sessions SET stopped_by = NULL WHERE id = $1 AND state = 'ripping'",
                id
            )
            .execute(&state.db)
            .await?;
        }
        return Err(offline(error));
    }
    state.events.publish(
        Changed {
            session_id: id,
            drive_id: session.drive_id,
        }
        .event(),
    );
    Ok(())
}

/// How long Detect again waits for the Agent: detecting reads the disc for
/// some seconds, and longer on a slow drive.
const DETECT_TIMEOUT: Duration = Duration::from_secs(120);

/// Have a Drive's Agent detect its features again (#815): refused when the
/// Drive is absent, has no disc, or rips.
pub async fn detect(state: &AppState, drive_id: i64) -> Result<(), ApiError> {
    let drive = sqlx::query!(
        r#"
        SELECT d.agent_id, d.device, d.present,
               EXISTS (SELECT FROM rip_sessions s
                       WHERE s.drive_id = d.id AND s.removed_at IS NULL) AS "disc!",
               EXISTS (SELECT FROM rip_sessions s
                       WHERE s.drive_id = d.id AND s.state = 'ripping') AS "ripping!"
        FROM drives d WHERE d.id = $1
        "#,
        drive_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !drive.present {
        return Err(ApiError::Conflict(
            "the Drive isn't in its Agent's latest report".to_owned(),
        ));
    }
    if drive.ripping {
        return Err(ApiError::Conflict("the Drive is ripping".to_owned()));
    }
    if !drive.disc {
        return Err(ApiError::Conflict(
            "the Drive has no disc: detecting reads one".to_owned(),
        ));
    }
    let outcome = state
        .connections
        .ask(
            drive.agent_id,
            Command::DetectDrive {
                drive: DriveTarget::new(&drive.device),
            },
            DETECT_TIMEOUT,
        )
        .await
        .map_err(|error| match error {
            AskError::Send(error) => offline(error),
            AskError::TimedOut => ApiError::TimedOut {
                message: "the Drive's Agent didn't answer in time",
                source: error.into(),
            },
        })?;
    match outcome {
        Outcome::Succeeded | Outcome::Unknown => Ok(()),
        Outcome::Failed { message } => Err(ApiError::Conflict(message)),
        Outcome::Unsupported => Err(ApiError::Conflict(
            "the Agent can't detect the Drive's features: it may be too old".to_owned(),
        )),
    }
}

/// Open (`eject`) or close a Drive's tray.
pub async fn tray(state: &AppState, drive_id: i64, eject: bool) -> Result<(), ApiError> {
    let drive = sqlx::query!(
        "SELECT agent_id, device, present FROM drives WHERE id = $1",
        drive_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !drive.present {
        return Err(ApiError::Conflict(
            "the Drive isn't in its Agent's latest report".to_owned(),
        ));
    }
    let target = Some(DriveTarget::new(&drive.device));
    let command = if eject {
        Command::Eject { drive: target }
    } else {
        Command::Load { drive: target }
    };
    // The User waits for the tray, so wait for the Agent's answer, and say
    // why when it refuses (#437).
    let outcome = state
        .connections
        .ask(drive.agent_id, command, TRAY_TIMEOUT)
        .await
        .map_err(|error| match error {
            AskError::Send(error) => offline(error),
            AskError::TimedOut => ApiError::TimedOut {
                message: "the Drive's Agent didn't answer in time",
                source: error.into(),
            },
        })?;
    match outcome {
        Outcome::Succeeded | Outcome::Unknown => Ok(()),
        Outcome::Failed { message } => Err(ApiError::Conflict(message)),
        Outcome::Unsupported => Err(ApiError::Conflict(
            "the Agent can't move the tray: it may be too old".to_owned(),
        )),
    }
}
