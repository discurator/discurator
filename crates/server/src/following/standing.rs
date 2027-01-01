//! How each Holding of a following library stands against its source's, for
//! the library's own list of Holdings ([`crate::holdings::list`]): from the
//! rows in two queries, so the list says what is so now, not what the last
//! round found.

use std::collections::HashMap;

use chrono::{DateTime, Local, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::hours::CopyingHours;

/// What a following library's Holding that isn't in step waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum WaitsFor {
    /// Its turn: one Holding is brought in step at a time.
    Turn,
    /// Its own job, queued or running (`pending_job_ids`), or the Transfer
    /// that sends it files from another Agent.
    Job,
    /// An Agent that is offline: the library's own, or its source's.
    Agent,
    /// The source's Holding, whose files a job or a Transfer is changing.
    Source,
    /// An Administrator, who is to say what becomes of the Holdings the source
    /// has no longer: the library is paused.
    Admin,
    /// The hours its library may copy in (`follows.copying_starts_at`).
    Hours,
    /// The next try of a file that couldn't be brought in step: `error` says
    /// why, and `next_try_at` when.
    Retry,
}

/// How a Holding of a following library stands against its source's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingStanding {
    /// Its files are as the source's, or it is `kept`.
    pub in_step: bool,
    /// The source has it no longer, and an Administrator keeps it here.
    pub kept: bool,
    /// `null` while it is in step.
    pub waits_for: Option<WaitsFor>,
    /// Why the file that failed last couldn't be brought in step; `null`
    /// when none has.
    #[schema(example = "something else is already at /srv/mirror/Album/cover.jpg")]
    pub error: Option<String>,
    /// When the first of its files that failed is tried again.
    pub next_try_at: Option<DateTime<Utc>>,
}

/// How each Holding of the library `library_id` stands, by id. Empty for a
/// library that follows none. `online` has the Agents that are connected, and
/// `now` is the time its copying hours go by.
pub(crate) async fn of_library(
    db: &mut PgConnection,
    library_id: i64,
    online: &[i64],
    now: DateTime<Utc>,
) -> sqlx::Result<HashMap<i64, HoldingStanding>> {
    let Some(library) = sqlx::query!(
        "SELECT f.source_media_library_id, l.agent_id, s.agent_id AS source_agent_id,
                f.copy_from, f.copy_to,
                f.paused IS NOT NULL AS \"paused!\"
         FROM following_libraries f JOIN media_libraries l ON l.id = f.media_library_id
         JOIN media_libraries s ON s.id = f.source_media_library_id
         WHERE f.media_library_id = $1",
        library_id
    )
    .fetch_optional(&mut *db)
    .await?
    else {
        return Ok(HashMap::new());
    };
    let source_id = library.source_media_library_id;
    let offline = [library.agent_id, library.source_agent_id]
        .iter()
        .any(|agent_id| !online.contains(agent_id));
    let closed = library.agent_id != library.source_agent_id
        && CopyingHours::of(library.copy_from, library.copy_to)
            .is_some_and(|hours| !hours.open(&Local, now));
    let differing = super::differing(db, library_id, source_id).await?;
    let rows = sqlx::query!(
        r#"SELECT h.id,
                  s.id IS NOT NULL AND s.id <> ALL ($3) AS "in_step!",
                  s.id IS NULL AND h.removal IS NOT DISTINCT FROM 'keep' AS "kept!",
                  EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                          WHERE hj.holding_id = h.id AND j.kind = 'mirror_holding'
                            AND j.state IN ('planned', 'queued', 'running'))
                  OR EXISTS (SELECT 1 FROM transfers t
                             WHERE t.target_holding_id = h.id AND t.kind = 'follow'
                               AND t.state = 'copying' AND NOT t.held) AS "job!",
                  EXISTS (SELECT 1 FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
                          WHERE hj.holding_id = s.id AND j.kind <> 'holding_verify'
                            AND j.state IN ('planned', 'queued', 'running'))
                  OR EXISTS (SELECT 1 FROM transfers t
                             WHERE (t.holding_id = s.id OR t.target_holding_id = s.id
                                    OR t.old_holding_id = s.id)
                               AND t.state IN ('copying', 'removing')) AS "source!",
                  f.message AS "error?", f.next_try_at AS "next_try_at?"
           FROM holdings h
           LEFT JOIN holdings s ON s.id = h.source_holding_id AND s.media_library_id = $2
           LEFT JOIN (SELECT holding_id, (array_agg(message ORDER BY failed_at DESC))[1] AS message,
                             min(next_try_at) AS next_try_at
                      FROM following_failures WHERE media_library_id = $1
                      GROUP BY holding_id) f ON f.holding_id = h.id
           WHERE h.media_library_id = $1"#,
        library_id,
        source_id,
        &differing,
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let in_step = row.in_step || row.kept;
            let waits_for = if in_step {
                None
            } else if library.paused {
                Some(WaitsFor::Admin)
            } else if offline {
                Some(WaitsFor::Agent)
            } else if row.job {
                Some(WaitsFor::Job)
            } else if row.source {
                Some(WaitsFor::Source)
            } else if row.error.is_some() {
                Some(WaitsFor::Retry)
            } else if closed {
                // One with nothing but a new name has its turn within them
                // too, so soon that it isn't told apart here.
                Some(WaitsFor::Hours)
            } else {
                Some(WaitsFor::Turn)
            };
            let standing = HoldingStanding {
                in_step,
                kept: row.kept,
                waits_for,
                error: row.error.filter(|_| !in_step),
                next_try_at: row.next_try_at.filter(|_| !in_step),
            };
            (row.id, standing)
        })
        .collect())
}
