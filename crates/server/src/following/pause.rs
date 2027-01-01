//! Waiting for an Administrator before a large removal (#1172, ADR 0021): an
//! unmounted disk looks empty to a Scan, which then forgets every Holding,
//! and what follows the library would remove them all after it.
//!
//! - **When** ([`look`]): more than [`FEW`] of a following library's
//!   Holdings, and more than one in [`PART`], would be removed. Those of the
//!   last 24 hours count with those waiting, so a slow run of them is caught
//!   too, but not those from before an Administrator's last answer. It is
//!   looked at from the rows, with the library's lock held, before anything is
//!   planned ([`super::work`]).
//! - **What counts** is the view `following_removals`: the Holdings its
//!   source has no longer, and those already forgotten whose files are still
//!   at their places (their Release was deleted, or the job that removes
//!   them hasn't).
//! - **While it is paused** nothing is brought, renamed or removed, and what
//!   was under way is stopped ([`stop`]). A Transfer to it is held, to carry
//!   on from where it was ([`super::hold`]).
//! - **An Administrator answers** ([`resume`]), for exactly what waits then.
//!   The answer is on each Holding (`removal`): one kept stays, and counts as
//!   in step; one to remove goes without being counted again.
//! - **What the source has again** ([`take_back`]) is matched by its audio
//!   and not copied again: the disk was mounted and scanned, which made new
//!   Holdings of the same files. When that leaves nothing waiting, the pause
//!   ends by itself; while some still waits it doesn't, however few, since
//!   they may be on their way back.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};

use super::{ask, follows_none, problems, restore};
use crate::{
    AppState, artist_credits::ArtistCredit, error::ApiError, events::LiveEvent,
    holdings::lock_library, releases, stopped::StoppedBy, text::Text, transfers,
};

/// As many Holdings may always go.
const FEW: i64 = 10;

/// One Holding in this many may always go: 5%.
const PART: i64 = 20;

/// Whether `removed` of `all` a library's Holdings are too many to go
/// without an Administrator.
fn too_many(removed: i64, all: i64) -> bool {
    removed > FEW && removed * PART > all
}

/// What an Administrator says about Holdings the source has no longer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "removal_answer", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum RemovalAnswer {
    /// They go to the trash.
    Remove,
    /// They stay in the library.
    Keep,
}

/// Holdings that would be removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct Removals {
    /// Send this back when removing them.
    #[schema(example = 312)]
    pub holdings: i64,
    #[schema(example = 4120)]
    pub files: i64,
    /// The size of their files.
    #[schema(example = 128849018880_i64)]
    pub bytes: i64,
}

/// What an Administrator answered to a pause.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LastAnswer {
    pub removals: RemovalAnswer,
    /// The Administrator; `null` if they are no longer a User.
    pub answered_by: Option<i64>,
    pub answered_at: DateTime<Utc>,
}

/// An Administrator's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Resume {
    pub removals: RemovalAnswer,
    /// How many Holdings the Administrator was shown
    /// (`follows.removals.holdings`, or `total` of the list). Needed to remove
    /// them: if more would go by now, none does.
    #[schema(minimum = 0, example = 312)]
    pub holdings: Option<i64>,
}

/// What [`look`] found.
pub(super) struct Looked {
    pub paused: bool,
    /// It wasn't before, or was: tell browsers ([`told`]) once `tx` is
    /// committed.
    pub changed: bool,
}

/// Pause the library `library_id` if too many of its Holdings would go, or
/// end its pause if none waits any longer. In `tx`, which holds its lock.
pub(super) async fn look(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<Looked> {
    let Some(row) = sqlx::query!(
        r#"SELECT f.paused IS NOT NULL AS "paused!",
                  r.waiting AS "waiting!", r.forgotten AS "forgotten!",
                  (SELECT count(*) FROM removed_holdings g
                   WHERE g.media_library_id = $1 AND g.removal IS NULL
                     AND g.removed_at > greatest(now() - interval '24 hours', f.answered_at)
                     AND NOT EXISTS (SELECT 1 FROM removed_holding_files l
                                     WHERE l.removed_holding_id = g.id
                                       AND l.trashed_file_id IS NULL)) AS "gone!",
                  (SELECT count(*) FROM holdings h WHERE h.media_library_id = $1) AS "holdings!"
           FROM following_libraries f
           CROSS JOIN (SELECT count(*) AS waiting,
                              count(*) FILTER (WHERE holding_id IS NULL) AS forgotten
                       FROM following_removals
                       WHERE media_library_id = $1 AND removal IS NULL) r
           WHERE f.media_library_id = $1"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Looked {
            paused: false,
            changed: false,
        });
    };
    let pauses = if row.paused {
        row.waiting > 0
    } else {
        let all = row.holdings + row.forgotten + row.gone;
        row.waiting > 0 && too_many(row.waiting + row.gone, all)
    };
    if pauses != row.paused {
        tracing::warn!(
            library = library_id,
            paused = pauses,
            waiting = row.waiting,
            gone = row.gone,
            holdings = row.holdings,
            "a following library's removals wait for an Administrator, or no longer do"
        );
        sqlx::query!(
            "UPDATE following_libraries SET
                 paused = CASE WHEN $2 THEN 'large_removal'::following_pause END,
                 paused_at = CASE WHEN $2 THEN now() END,
                 rests_until = NULL
             WHERE media_library_id = $1",
            library_id,
            pauses,
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(Looked {
        paused: pauses,
        changed: pauses != row.paused,
    })
}

/// The library `library_id` was paused, or is no longer: tell browsers, and
/// Administrators what they are to do.
pub(super) async fn told(state: &AppState, library_id: i64) -> Result<(), ApiError> {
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
    problems::look(state, library_id).await
}

/// Stop what the paused library `library_id` has queued or under way. (A
/// Transfer to it is held: [`super::hold`].)
pub(super) async fn stop(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let jobs = sqlx::query_scalar!(
        "SELECT id FROM jobs
         WHERE media_library_id = $1 AND kind IN ('mirror_holding', 'mirror_removal')
           AND state IN ('planned', 'queued', 'running') AND NOT cancel_requested
         ORDER BY id",
        library_id
    )
    .fetch_all(&state.db)
    .await?;
    for job_id in jobs {
        transfers::stop(state, job_id, StoppedBy::Server).await?;
    }
    Ok(())
}

/// The Holdings of the library `library_id` that its source has again, as
/// they were or as new ones of the same files, are of those from now on:
/// nothing of them is to go, or to be copied again.
pub(super) async fn take_back(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let mut back = sqlx::query_scalar!(
        "UPDATE holdings h SET removal = NULL
         FROM following_libraries f, holdings s
         WHERE h.media_library_id = $1 AND h.removal IS NOT NULL
           AND f.media_library_id = $1 AND s.id = h.source_holding_id
           AND s.media_library_id = f.source_media_library_id
         RETURNING h.release_id",
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    back.extend(restore::given_back(&mut tx, library_id).await?);
    let orphans: Vec<i64> = sqlx::query_scalar!(
        r#"SELECT holding_id AS "holding_id!" FROM following_removals
           WHERE media_library_id = $1 AND holding_id IS NOT NULL"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    if !orphans.is_empty() {
        for (own, source) in same(&mut tx, library_id, &orphans).await? {
            back.push(
                sqlx::query_scalar!(
                    "UPDATE holdings SET source_holding_id = $2, removal = NULL, updated_at = now()
                     WHERE id = $1 RETURNING release_id",
                    own,
                    source,
                )
                .fetch_one(&mut *tx)
                .await?,
            );
        }
    }
    tx.commit().await?;
    back.sort_unstable();
    back.dedup();
    for release_id in back {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id,
            media_library_id: library_id,
        });
    }
    Ok(())
}

/// Which of the Holdings `orphans`, which their source has no longer, is the
/// same music as which of the source's that the library hasn't got: at least
/// half of its tracks' audio is there. The surest first: of the same
/// Release, then with the most in common.
async fn same(
    tx: &mut PgConnection,
    library_id: i64,
    orphans: &[i64],
) -> sqlx::Result<Vec<(i64, i64)>> {
    let pairs = sqlx::query!(
        r#"WITH own AS (
               SELECT DISTINCT h.id, h.release_id, coalesce(l.audio_sha256, l.sha256) AS audio
               FROM holdings h JOIN library_files l ON l.holding_id = h.id
               WHERE h.id = ANY($2) AND l.kind = 'track'
           ), theirs AS (
               SELECT DISTINCT s.id, s.release_id, coalesce(l.audio_sha256, l.sha256) AS audio
               FROM following_libraries f
               JOIN holdings s ON s.media_library_id = f.source_media_library_id
               JOIN library_files l ON l.holding_id = s.id
               WHERE f.media_library_id = $1 AND l.kind = 'track'
                 AND NOT EXISTS (SELECT 1 FROM unfinished_restores r WHERE r.holding_id = s.id)
                 AND NOT EXISTS (SELECT 1 FROM holdings h
                                 WHERE h.source_holding_id = s.id AND h.media_library_id = $1)
           )
           SELECT o.id AS "own!", t.id AS "source!"
           FROM own o JOIN theirs t ON t.audio = o.audio
           GROUP BY o.id, o.release_id, t.id, t.release_id
           HAVING count(*) * 2 >= (SELECT count(*) FROM own a WHERE a.id = o.id)
           ORDER BY o.release_id = t.release_id DESC, count(*) DESC, o.id, t.id"#,
        library_id,
        orphans,
    )
    .fetch_all(tx)
    .await?;
    let (mut own, mut source) = (HashSet::new(), HashSet::new());
    Ok(pairs
        .into_iter()
        .filter(|pair| {
            let free = !own.contains(&pair.own) && !source.contains(&pair.source);
            free && own.insert(pair.own) && source.insert(pair.source)
        })
        .map(|pair| (pair.own, pair.source))
        .collect())
}

/// The Administrator `user_id` answers what is to become of the Holdings the
/// paused library `library_id` would remove, and it carries on. One that isn't
/// paused can be told to remove those it keeps, but not one that is being
/// restored to the source ([`restore`]). `NotFound` without the
/// library; `Conflict` when it follows none, has nothing to answer for, or
/// would remove more than the Administrator was shown.
pub async fn resume(
    state: &AppState,
    library_id: i64,
    user_id: i64,
    answer: &Resume,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    lock_library(&mut tx, library_id).await?;
    let paused = sqlx::query_scalar!(
        r#"SELECT paused IS NOT NULL AS "paused!" FROM following_libraries
           WHERE media_library_id = $1 FOR UPDATE"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let Some(paused) = paused else {
        return Err(follows_none(&mut tx, library_id).await?);
    };
    // What the answer is about: what waits for one, or what was kept. Not one
    // being restored, or whose restore can be retried: that reads its files.
    let was = (!paused).then_some(RemovalAnswer::Keep);
    let (restoring, about): (Vec<_>, Vec<_>) = sqlx::query!(
        r#"SELECT r.holding_id, r.removed_holding_id,
                  EXISTS (SELECT 1 FROM transfers t
                          WHERE t.holding_id = r.holding_id AND t.kind = 'restore'
                            AND t.state IN ('copying', 'failed')) AS "restoring!"
           FROM following_removals r
           WHERE r.media_library_id = $1 AND r.removal IS NOT DISTINCT FROM $2"#,
        library_id,
        was as Option<RemovalAnswer>,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .partition(|row| row.restoring);
    if !paused && (answer.removals == RemovalAnswer::Keep || about.is_empty()) {
        let why = if about.is_empty() && !restoring.is_empty() {
            "the Media library isn't paused, and all it keeps is being restored to its source: \
             stop those Transfers first to remove it"
        } else {
            "the Media library isn't paused, and keeps nothing its source has no longer"
        };
        return Err(ApiError::Conflict(why.to_owned()));
    }
    let count = about.len() as i64;
    if answer.removals == RemovalAnswer::Remove {
        let Some(shown) = answer.holdings else {
            return Err(ApiError::Unprocessable(
                "say how many Holdings are to go".to_owned(),
            ));
        };
        if count > shown {
            return Err(ApiError::Conflict(format!(
                "{count} Holdings would be removed now, not {shown}: look at them again"
            )));
        }
    }
    let holdings: Vec<i64> = about.iter().filter_map(|row| row.holding_id).collect();
    let forgotten: Vec<i64> = about
        .iter()
        .filter_map(|row| row.removed_holding_id)
        .collect();
    sqlx::query!(
        "UPDATE holdings SET removal = $2, updated_at = now() WHERE id = ANY($1)",
        &holdings,
        answer.removals as RemovalAnswer,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE removed_holdings SET removal = $2 WHERE id = ANY($1)",
        &forgotten,
        answer.removals as RemovalAnswer,
    )
    .execute(&mut *tx)
    .await?;
    if paused {
        sqlx::query!(
            "UPDATE following_libraries SET paused = NULL, paused_at = NULL, rests_until = NULL,
                 answer = $2, answered_by = $3, answered_at = now()
             WHERE media_library_id = $1",
            library_id,
            answer.removals as RemovalAnswer,
            user_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        library = library_id,
        user = user_id,
        answer = ?answer.removals,
        paused,
        holdings = count,
        "an Administrator answered what becomes of Holdings the source has no longer"
    );
    told(state, library_id).await?;
    ask(state, library_id, true);
    Ok(())
}

/// Which of what a following library's source has no longer to list.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct RemovalParams {
    /// Those an Administrator keeps (`true`), or those that go or wait for an
    /// answer (`false`); both by default.
    pub kept: Option<bool>,
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// A Holding a following library has, and its source no longer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Removal {
    /// `null` for one that is forgotten already, with its files still there:
    /// its Release was deleted, or its removal is under way.
    pub holding_id: Option<i64>,
    pub release_id: i64,
    /// The Release's title, in the forms the User is shown.
    pub title: Text,
    /// `null` when the Release was deleted.
    pub artist_credit: Option<ArtistCredit>,
    /// Relative to the library's root.
    pub folder: String,
    pub number: u32,
    pub files: i64,
    /// The size of its files.
    pub bytes: i64,
    /// An Administrator's answer; `null` while there is none: it goes by
    /// itself, or waits while the library is paused.
    pub answer: Option<RemovalAnswer>,
}

/// A page of what a following library's source has no longer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RemovalPage {
    /// By folder.
    pub removals: Vec<Removal>,
    /// How many there are, on every page.
    pub total: i64,
}

/// What the library `library_id` has and its source no longer, by folder.
/// `NotFound` without the library, `Conflict` for one that follows none.
pub async fn list(
    state: &AppState,
    library_id: i64,
    params: &RemovalParams,
) -> Result<RemovalPage, ApiError> {
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    let mut conn = state.db.acquire().await?;
    let follows = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM following_libraries WHERE media_library_id = $1)
               AS "follows!""#,
        library_id
    )
    .fetch_one(&mut *conn)
    .await?;
    if !follows {
        return Err(follows_none(&mut conn, library_id).await?);
    }
    let total = sqlx::query_scalar!(
        r#"SELECT count(*) AS "total!" FROM following_removals
           WHERE media_library_id = $1
             AND ($2::boolean IS NULL OR (removal IS NOT DISTINCT FROM 'keep') = $2)"#,
        library_id,
        params.kept,
    )
    .fetch_one(&mut *conn)
    .await?;
    let rows = sqlx::query!(
        r#"SELECT r.holding_id, r.release_id AS "release_id!", r.folder AS "folder!",
                  r.number AS "number!", r.removal AS "removal: RemovalAnswer",
                  g.release_title AS "release_title?",
                  l.files AS "files!", l.bytes AS "bytes!"
           FROM following_removals r
           LEFT JOIN removed_holdings g ON g.id = r.removed_holding_id
           CROSS JOIN LATERAL (
               SELECT count(*) AS files, coalesce(sum(size), 0)::bigint AS bytes FROM (
                   SELECT size FROM library_files WHERE holding_id = r.holding_id
                   UNION ALL
                   SELECT size FROM removed_holding_files
                   WHERE removed_holding_id = r.removed_holding_id AND trashed_file_id IS NULL
               ) f) l
           WHERE r.media_library_id = $1
             AND ($2::boolean IS NULL OR (r.removal IS NOT DISTINCT FROM 'keep') = $2)
           ORDER BY lower(r.folder), r.holding_id, r.removed_holding_id
           LIMIT $3 OFFSET $4"#,
        library_id,
        params.kept,
        limit,
        params.offset.unwrap_or(0).max(0),
    )
    .fetch_all(&mut *conn)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
    let summaries = releases::summaries(&mut conn, &ids).await?;
    let removals = rows
        .into_iter()
        .map(|row| {
            let release = summaries.get(&row.release_id);
            Ok(Removal {
                holding_id: row.holding_id,
                release_id: row.release_id,
                title: match release {
                    Some(release) => release.title.clone(),
                    None => Text::original_only(row.release_title.unwrap_or_default())
                        .map_err(anyhow::Error::from)?,
                },
                artist_credit: release.map(|release| release.artist_credit.clone()),
                folder: row.folder,
                number: row.number as u32,
                files: row.files,
                bytes: row.bytes,
                answer: row.removal,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(RemovalPage { removals, total })
}

/// What waits for an answer in each of the libraries `ids`, and how many
/// Holdings each keeps.
pub(super) async fn counts(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, (Removals, i64)>> {
    let rows = sqlx::query!(
        r#"SELECT r.media_library_id AS "media_library_id!",
                  count(*) FILTER (WHERE r.removal IS NULL) AS "waiting!",
                  count(*) FILTER (WHERE r.removal = 'keep') AS "kept!",
                  coalesce(sum(l.files) FILTER (WHERE r.removal IS NULL), 0)::bigint AS "files!",
                  coalesce(sum(l.bytes) FILTER (WHERE r.removal IS NULL), 0)::bigint AS "bytes!"
           FROM following_removals r
           CROSS JOIN LATERAL (
               SELECT count(*) AS files, coalesce(sum(size), 0)::bigint AS bytes FROM (
                   SELECT size FROM library_files WHERE holding_id = r.holding_id
                   UNION ALL
                   SELECT size FROM removed_holding_files
                   WHERE removed_holding_id = r.removed_holding_id AND trashed_file_id IS NULL
               ) f) l
           WHERE r.media_library_id = ANY($1)
           GROUP BY r.media_library_id"#,
        ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let removals = Removals {
                holdings: row.waiting,
                files: row.files,
                bytes: row.bytes,
            };
            (row.media_library_id, (removals, row.kept))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::too_many;

    #[test]
    fn ten_or_five_percent_alone_are_not_too_many() {
        assert!(!too_many(10, 10));
        assert!(too_many(11, 11));
        assert!(too_many(11, 219));
        assert!(!too_many(11, 220));
        assert!(!too_many(50, 1000));
        assert!(too_many(51, 1000));
    }
}
