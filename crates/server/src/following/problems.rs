//! What about a following library needs an Administrator (#1172): it is paused
//! by a large removal, it has been behind for more than [`DAYS`] days without
//! once being in step, or files of it keep failing.
//!
//! A row of `following_problems` is one that has started and isn't solved.
//! [`look`] makes and deletes them, after every comparison and whenever a
//! pause begins or ends; making one is what tells Administrators, once
//! ([`LiveEvent::FollowingProblem`]). The numbers shown with it are the
//! rows' own ([`fill_in`]), so they are never old.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    pause::{self, LastAnswer, RemovalAnswer},
    repairs,
};
use crate::{AppState, error::ApiError, events::LiveEvent, media_libraries::MediaLibrary};

/// How long a library may be behind before that is a problem.
const DAYS: i32 = 7;

/// How often a file has failed when that is a problem (as
/// `following_failures.failing_since` is set).
pub(super) const FAILURES: i32 = 3;

/// How many of the files that keep failing are named.
const NAMED: i64 = 50;

/// What about a following library needs an Administrator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "following_problem", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// It is paused, since too many of its Holdings would be removed at
    /// once.
    LargeRemoval,
    /// It has been behind for more than 7 days without once being in step.
    Behind,
    /// Files have failed 3 times or more, and are still tried.
    FailingFiles,
}

/// A file that can't be brought in step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FailingFile {
    /// Relative to the library's root.
    #[schema(example = "Artist/Album/01 - Track.flac")]
    pub path: String,
    /// The following library's Holding it is of; `null` while that has no
    /// files.
    pub holding_id: Option<i64>,
    /// How large it is, in bytes: the source's file, or the library's own
    /// where that is to go. `null` once neither has it any longer.
    #[schema(example = 31457280)]
    pub size: Option<i64>,
    /// Why it failed last.
    #[schema(example = "couldn't write /srv/mirror/Artist/Album/01 - Track.flac: disk full")]
    pub message: String,
    pub failures: i64,
    /// When it is tried again by itself.
    pub next_try_at: DateTime<Utc>,
}

/// Something about a following library that needs an Administrator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Problem {
    pub kind: ProblemKind,
    pub since: DateTime<Utc>,
    /// Of `large_removal`, those that would be removed; of `behind`, those
    /// something is to be done about; of `failing_files`, those that fail.
    #[schema(example = 12)]
    pub files: i64,
    /// Of `failing_files`, the first 50 of them, by path; empty otherwise.
    pub failing: Vec<FailingFile>,
}

/// Keep which problems the library `library_id` has now, and tell
/// Administrators of each that has just started.
pub(super) async fn look(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let changed = sqlx::query!(
        r#"WITH now_has AS (
               SELECT 'large_removal'::following_problem AS kind, paused_at AS since
               FROM following_libraries WHERE media_library_id = $1 AND paused = 'large_removal'
               UNION ALL
               SELECT 'behind', behind_since FROM following_libraries
               WHERE media_library_id = $1 AND behind_since < now() - $2 * interval '1 day'
               UNION ALL
               SELECT 'failing_files', min(failing_since) FROM following_failures
               WHERE media_library_id = $1 HAVING min(failing_since) IS NOT NULL
           ), solved AS (
               DELETE FROM following_problems p
               WHERE p.media_library_id = $1 AND p.kind NOT IN (SELECT kind FROM now_has)
               RETURNING p.kind
           ), started AS (
               INSERT INTO following_problems (media_library_id, kind, since)
               SELECT $1, kind, since FROM now_has
               ON CONFLICT DO NOTHING
               RETURNING kind
           )
           SELECT kind AS "kind!: ProblemKind", true AS "started!" FROM started
           UNION ALL
           SELECT kind, false FROM solved"#,
        library_id,
        f64::from(DAYS),
    )
    .fetch_all(&state.db)
    .await?;
    if changed.is_empty() {
        return Ok(());
    }
    let agent_id = sqlx::query_scalar!(
        "SELECT agent_id FROM media_libraries WHERE id = $1",
        library_id
    )
    .fetch_optional(&state.db)
    .await?;
    if let Some(agent_id) = agent_id {
        state.events.publish(LiveEvent::MediaLibraryChanged {
            media_library_id: library_id,
            agent_id,
        });
    }
    for row in changed {
        tracing::info!(
            library = library_id,
            problem = ?row.kind,
            started = row.started,
            "what a following library needs an Administrator for changed"
        );
        if row.started {
            state.events.publish(LiveEvent::FollowingProblem {
                media_library_id: library_id,
                kind: row.kind,
            });
        }
    }
    Ok(())
}

/// Fill in what those of `libraries` that follow another need an Administrator
/// for, what they would remove or keep, the last answer to a pause, and the
/// latest repairs.
pub(crate) async fn fill_in(
    db: &sqlx::PgPool,
    libraries: &mut [MediaLibrary],
) -> Result<(), ApiError> {
    let ids: Vec<i64> = libraries
        .iter()
        .filter(|library| library.follows.is_some())
        .map(|library| library.id)
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let mut conn = db.acquire().await?;
    let counts = pause::counts(&mut conn, &ids).await?;
    let mut repairs = repairs::latest(&mut conn, &ids).await?;
    let answers: HashMap<i64, LastAnswer> = sqlx::query!(
        r#"SELECT media_library_id, answer AS "answer!: RemovalAnswer", answered_by,
                  answered_at AS "answered_at!"
           FROM following_libraries
           WHERE media_library_id = ANY($1) AND answer IS NOT NULL"#,
        &ids
    )
    .fetch_all(&mut *conn)
    .await?
    .into_iter()
    .map(|row| {
        let answer = LastAnswer {
            removals: row.answer,
            answered_by: row.answered_by,
            answered_at: row.answered_at,
        };
        (row.media_library_id, answer)
    })
    .collect();
    let problems = sqlx::query!(
        r#"SELECT p.media_library_id, p.kind AS "kind: ProblemKind", p.since,
                  CASE WHEN p.kind = 'failing_files' THEN (
                      SELECT count(*) FROM following_failures f
                      WHERE f.media_library_id = p.media_library_id AND f.failing_since IS NOT NULL
                  ) ELSE 0 END AS "failing!"
           FROM following_problems p WHERE p.media_library_id = ANY($1)
           ORDER BY p.media_library_id, p.kind"#,
        &ids
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut failing: HashMap<i64, Vec<FailingFile>> = HashMap::new();
    if problems
        .iter()
        .any(|row| row.kind == ProblemKind::FailingFiles)
    {
        for row in sqlx::query!(
            r#"SELECT f.*, (
                   SELECT t.size FROM library_files t
                   WHERE t.path = f.path AND t.sha256 = f.sha256
                     AND t.media_library_id IN (
                         f.media_library_id,
                         (SELECT source_media_library_id FROM following_libraries
                          WHERE media_library_id = f.media_library_id))
                   LIMIT 1) AS size
             FROM unnest($1::bigint[]) l (id)
             CROSS JOIN LATERAL (
                 SELECT media_library_id, path, sha256, holding_id, message, failures, next_try_at
                 FROM following_failures
                 WHERE media_library_id = l.id AND failing_since IS NOT NULL
                 ORDER BY path LIMIT $2) f"#,
            &ids,
            NAMED,
        )
        .fetch_all(&mut *conn)
        .await?
        {
            failing
                .entry(row.media_library_id)
                .or_default()
                .push(FailingFile {
                    path: row.path,
                    holding_id: row.holding_id,
                    size: row.size,
                    message: row.message,
                    failures: row.failures.into(),
                    next_try_at: row.next_try_at,
                });
        }
    }
    for library in libraries {
        let Some(follows) = &mut library.follows else {
            continue;
        };
        let (removals, kept) = counts.get(&library.id).copied().unwrap_or_default();
        follows.removals = follows.paused.is_some().then_some(removals);
        follows.kept_holdings = kept;
        follows.repairs = repairs.remove(&library.id).unwrap_or_default();
        follows.last_answer = answers.get(&library.id).cloned();
        follows.problems = problems
            .iter()
            .filter(|row| row.media_library_id == library.id)
            .map(|row| Problem {
                kind: row.kind,
                since: row.since,
                files: match row.kind {
                    ProblemKind::LargeRemoval => removals.files,
                    ProblemKind::Behind => follows.behind.files,
                    ProblemKind::FailingFiles => row.failing,
                },
                failing: match row.kind {
                    ProblemKind::FailingFiles => failing.remove(&library.id).unwrap_or_default(),
                    _ => Vec::new(),
                },
            })
            .collect();
    }
    Ok(())
}
