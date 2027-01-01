//! Deleting a Media library that has Holdings (#1300): what the server
//! forgets with it, and what has to end first. No file is touched: what the
//! library's folder has stays there, its trash included.
//!
//! An Administrator is told how many Holdings go ([`Deletion`]), and says that
//! number back as `forget_holdings`: a deletion without it is refused, as it
//! always was, and so is one of more Holdings than were told of.
//!
//! What is in the way ([`Obstacle`]) is what would be lost for good, or would
//! go on writing in the folder of a library nobody knows: a Rip that isn't in
//! a Holding yet, work under way, and what follows the library. A library
//! that follows another goes with its Holdings unasked, whose files its
//! source has, and stops its own work (`following`).

use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::error::ApiError;

/// What deleting a Media library does, before it is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Deletion {
    /// How many Holdings the server forgets with it; their files stay on
    /// the disk. Send it back as `forget_holdings`.
    #[schema(example = 1204)]
    pub holdings: i64,
    /// What has to end, or be decided, first: while there is any, the
    /// deletion is refused.
    pub in_the_way: Vec<Obstacle>,
}

/// Something that keeps a Media library from being deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Obstacle {
    pub kind: ObstacleKind,
    /// How many there are.
    #[schema(example = 1)]
    pub count: i64,
    /// The first one's id: a library's, a Rip session's, a Rip's, a
    /// Transfer's (an unsent Rip's too), a Scan's, a Bulk job's or a Job's.
    #[schema(example = 12)]
    pub id: i64,
    /// For a Rip: its Release, where it is finished or discarded.
    pub release_id: Option<i64>,
}

/// What keeps a Media library from being deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ObstacleKind {
    /// Another library follows it: delete that one first, or have it take
    /// over.
    Follower,
    /// Another library took over from it, and says what it lacks of it
    /// before this one is forgotten (`POST …/forget`). Only while it has
    /// Holdings.
    TakenOver,
    /// A disc is being ripped into it.
    RipSession,
    /// A Rip is staged in it, to be finished or discarded.
    StagedRip,
    /// A Rip for it is on another Agent still, whose Transfer failed: retry
    /// it, or stop it.
    UnsentRip,
    /// A Scan of it hasn't ended.
    Scan,
    /// A Transfer into it or out of it hasn't ended.
    Transfer,
    /// A Bulk job of it, or into it, hasn't ended.
    BulkJob,
    /// A Job on its files is queued or running.
    Job,
}

/// What deleting the library `id` does now. `NotFound` if there is none.
pub async fn get(db: &PgPool, id: i64) -> Result<Deletion, ApiError> {
    let mut tx = db.begin().await?;
    let library = sqlx::query!(
        r#"SELECT EXISTS (SELECT 1 FROM following_libraries WHERE media_library_id = $1)
                      AS "follows!"
           FROM media_libraries WHERE id = $1"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if library.follows {
        return Ok(Deletion {
            holdings: count(&mut tx, id).await?,
            in_the_way: Vec::new(),
        });
    }
    of(&mut tx, id).await
}

/// How many Holdings the library `id` has.
async fn count(tx: &mut PgConnection, id: i64) -> sqlx::Result<i64> {
    sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM holdings WHERE media_library_id = $1"#,
        id
    )
    .fetch_one(tx)
    .await
}

/// One kind of what may be in the way, as [`of`] reads it.
struct Row {
    kind: String,
    count: i64,
    /// `None` when there is none.
    id: Option<i64>,
    release_id: Option<i64>,
}

/// What deleting the library `id`, which follows none, does.
async fn of(tx: &mut PgConnection, id: i64) -> Result<Deletion, ApiError> {
    let holdings = count(tx, id).await?;
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT 'follower' AS "kind!", count(*) AS "count!", min(media_library_id) AS id,
               NULL::bigint AS release_id
        FROM following_libraries WHERE source_media_library_id = $1
        UNION ALL
        SELECT 'taken_over', count(*), min(taken_over_by), NULL
        FROM media_libraries WHERE id = $1 AND taken_over_by IS NOT NULL
        UNION ALL
        SELECT 'rip_session', count(*), min(id), NULL
        FROM rip_sessions WHERE media_library_id = $1 AND state = 'ripping'
        UNION ALL
        SELECT 'staged_rip', count(DISTINCT f.rip_id), min(f.rip_id),
               (array_agg(m.release_id ORDER BY f.rip_id))[1]
        FROM library_files f JOIN rips r ON r.id = f.rip_id JOIN media m ON m.id = r.medium_id
        WHERE f.media_library_id = $1 AND f.holding_id IS NULL
        UNION ALL
        SELECT 'unsent_rip', count(*), min(t.id), (array_agg(m.release_id ORDER BY t.id))[1]
        FROM transfers t JOIN rips r ON r.id = t.rip_id JOIN media m ON m.id = r.medium_id
        WHERE t.target_media_library_id = $1 AND t.kind = 'rip' AND t.state = 'failed'
        UNION ALL
        SELECT 'scan', count(*), min(id), NULL
        FROM scans WHERE media_library_id = $1 AND state = 'running'
        UNION ALL
        SELECT 'transfer', count(*), min(id), NULL
        FROM transfers
        WHERE $1 IN (source_media_library_id, target_media_library_id)
          AND state IN ('copying', 'removing')
        UNION ALL
        SELECT 'bulk_job', count(*), min(id), NULL
        FROM bulk_jobs
        WHERE $1 IN (media_library_id, target_media_library_id)
          AND state IN ('surveying', 'planned', 'executing')
        UNION ALL
        -- Those above have Jobs of their own, which aren't told of twice. One
        -- reading the folder for a dry run ends with the library.
        SELECT 'job', count(*), min(j.id), NULL
        FROM jobs j
        WHERE $1 IN (j.media_library_id, j.source_media_library_id)
          AND j.state IN ('queued', 'running')
          AND j.kind NOT IN ('library_scan', 'follow_dry_run')
          AND NOT EXISTS (SELECT 1 FROM transfer_jobs x JOIN transfers t ON t.id = x.transfer_id
                          WHERE x.job_id = j.id AND t.state IN ('copying', 'removing'))
          AND NOT EXISTS (SELECT 1 FROM bulk_job_items i JOIN bulk_jobs b ON b.id = i.bulk_job_id
                          WHERE j.id IN (i.job_id, i.survey_job_id)
                            AND b.state IN ('surveying', 'planned', 'executing'))
        "#,
        id,
    )
    .fetch_all(&mut *tx)
    .await?;
    let obstacle = |row: Row| {
        let kind = match row.kind.as_str() {
            "follower" => ObstacleKind::Follower,
            // Without Holdings it lacks nothing of them.
            "taken_over" if holdings == 0 => return None,
            "taken_over" => ObstacleKind::TakenOver,
            "rip_session" => ObstacleKind::RipSession,
            "staged_rip" => ObstacleKind::StagedRip,
            "unsent_rip" => ObstacleKind::UnsentRip,
            "scan" => ObstacleKind::Scan,
            "transfer" => ObstacleKind::Transfer,
            "bulk_job" => ObstacleKind::BulkJob,
            _ => ObstacleKind::Job,
        };
        Some(Obstacle {
            kind,
            count: row.count,
            id: row.id?,
            release_id: row.release_id,
        })
    };
    let mut in_the_way: Vec<Obstacle> = rows.into_iter().filter_map(obstacle).collect();
    in_the_way.sort_by_key(|obstacle| obstacle.kind);
    Ok(Deletion {
        holdings,
        in_the_way,
    })
}

/// `Conflict` when the library `id`, which follows none, can't be deleted: for
/// what is in the way, or while it has Holdings that `forget_holdings` doesn't
/// count. Nothing new gets in the way before `tx` ends: it has the library's
/// lock and its row.
pub(super) async fn check(
    tx: &mut PgConnection,
    id: i64,
    forget_holdings: Option<i64>,
) -> Result<(), ApiError> {
    let Deletion {
        holdings,
        in_the_way,
    } = of(tx, id).await?;
    let has = format!(
        "the Media library has {holdings} Holding{}",
        if holdings == 1 { "" } else { "s" }
    );
    let why = match (in_the_way.first(), forget_holdings) {
        (Some(obstacle), _) => format!("the Media library can't be deleted now: {}", why(obstacle)),
        (None, None) if holdings > 0 => {
            format!("{has}, whose files the server would forget: confirm how many to go ahead")
        }
        (None, Some(told)) if holdings > told => {
            format!("{has} by now, not {told}: look at it again")
        }
        _ => return Ok(()),
    };
    Err(ApiError::Conflict(why))
}

/// What is in the way, for people.
fn why(obstacle: &Obstacle) -> String {
    let id = obstacle.id;
    match obstacle.kind {
        ObstacleKind::Follower => format!("Media library {id} follows it"),
        ObstacleKind::TakenOver => format!(
            "Media library {id} took over from it: forget it instead, which says what that one \
             lacks"
        ),
        ObstacleKind::RipSession => format!("a disc is being ripped into it (Rip session {id})"),
        ObstacleKind::StagedRip => {
            format!("Rip {id} is staged in it: finish or discard it first")
        }
        ObstacleKind::UnsentRip => {
            format!("a Rip for it wasn't sent: retry or stop Transfer {id} first")
        }
        ObstacleKind::Scan => format!("Scan {id} of it hasn't ended: stop it, or wait for it"),
        ObstacleKind::Transfer => {
            format!("Transfer {id} into it or out of it hasn't ended: stop it, or wait for it")
        }
        ObstacleKind::BulkJob => {
            format!("Bulk job {id} hasn't ended: stop it, or wait for it")
        }
        ObstacleKind::Job => format!("Job {id} hasn't ended: stop it, or wait for it"),
    }
}
