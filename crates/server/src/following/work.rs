//! Keeping Mirrors in step (#441): which of a Mirror's Holdings is brought
//! in step next, the job that does it, and what became of the job. What a
//! job does to the files is [`super::mirror`]'s.
//!
//! - **One job per Holding, one at a time.** At most one job per following
//!   library is queued, and the next is planned when it ends ([`next`]), so
//!   other jobs of the Agent get their turn. What is left is a list in
//!   memory ([`super::Checks`]), made by a comparison ([`fill`]); each
//!   Holding is compared again on its own when its turn comes, so the list
//!   may be old, and one job costs the same however big the library is.
//! - **When.** Something that changed in the source is looked at a moment
//!   later ([`Pace::settle`]), so several quick edits make one round;
//!   `following_libraries.look_at` says when, and [`super::start_checking`]
//!   looks.
//! - **The Holding's row** is made, or gets the source's folder and number,
//!   with the job; its files' rows follow what the Agent did, as for any job
//!   (`holdings::files`), so a job stopped anywhere leaves rows that say
//!   what is there, and the next one does the rest.
//! - **A path another Holding still has:** that one goes first. When all
//!   that is left waits for each other (two albums that swapped folders),
//!   one is moved out of the way whole ([`super::mirror::park`]). One that
//!   couldn't be is a failure of each of its files, and isn't moved for that
//!   again before they are due; the next that is in the way is tried instead.
//! - **On another Agent** ([`crate::transfers::follow`]) a Holding takes two
//!   steps: a job for what only moves or goes, then a Transfer for what it
//!   lacks. That counts as the library's job: nothing else is planned for it
//!   until the Transfer has ended.
//! - **Nothing waits for an Agent that is offline:** what it would do is
//!   planned when it is back, against the libraries as they are then.
//! - **What fails** is kept per file (`following_failures`), and doesn't
//!   stop the rest: the Agent stops a job at the first file it couldn't do,
//!   the next job leaves that one out, and it is tried again by itself after
//!   a while, last. A folder that can't be made is a failure of each file
//!   that was to go in it. A library whose jobs do nothing at all for three
//!   albums in a row (a full disk) rests, longer each time: the files of one,
//!   however many, count once ([`fails_already`]).

use std::collections::{HashMap, HashSet, VecDeque};

use chrono::{DateTime, Local, Utc};
use discurator_protocol::{FEATURE_MIRRORS, Operation, OperationOutcome};
use sqlx::{PgConnection, types::Json};

use super::{
    compare::{Difference, FileChange, Subject},
    dry_run, hold,
    hours::{self, CopyingHours},
    mirror::{self, Place, Plan},
    pause,
    problems::FAILURES,
    repairs, speed,
};
use crate::{
    AppState,
    bulk::left_behind::RENAMING_FOLDER,
    error::ApiError,
    events::LiveEvent,
    holdings::{lock_library, nudge, pending_job},
    jobs::{self, Change, JobKind, JobState, NewJob},
    media_libraries::{self, MediaLibrary},
    transfers,
};

/// Whether `kind` is one of a Mirror's own jobs.
pub(crate) fn is_own_job(kind: JobKind) -> bool {
    matches!(kind, JobKind::MirrorHolding | JobKind::MirrorRemoval)
}

/// What failed at a path, and when it is tried again.
struct Failure {
    sha256: String,
    next_try_at: DateTime<Utc>,
    /// An Administrator asked for the next try now ([`super::try_again`]).
    try_now: bool,
    /// It couldn't be moved out of another Holding's way ([`park`]).
    in_the_way: bool,
}

/// The path and hash a failure of `change` is kept by.
fn key(change: &FileChange) -> (&str, &str) {
    match change {
        FileChange::Missing { source }
        | FileChange::Outdated { source, .. }
        | FileChange::Elsewhere { source, .. } => (&source.path, &source.sha256),
        FileChange::Unwanted { own } => (&own.path, &own.sha256),
    }
}

async fn failures(
    db: &mut PgConnection,
    library_id: i64,
) -> sqlx::Result<HashMap<String, Failure>> {
    let rows = sqlx::query!(
        "SELECT path, sha256, next_try_at, try_now, in_the_way FROM following_failures
         WHERE media_library_id = $1",
        library_id
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let failure = Failure {
                sha256: row.sha256,
                next_try_at: row.next_try_at,
                try_now: row.try_now,
                in_the_way: row.in_the_way,
            };
            (row.path, failure)
        })
        .collect())
}

/// How a change stands with what failed before.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// It hasn't failed.
    New,
    /// It has, and may be tried again.
    Due,
    /// It has, and waits.
    Waiting,
}

fn standing(
    failures: &HashMap<String, Failure>,
    change: &FileChange,
    now: DateTime<Utc>,
) -> Standing {
    let (path, sha256) = key(change);
    match failures.get(path) {
        Some(failure) if failure.sha256 == sha256 => {
            if failure.next_try_at > now && !failure.try_now {
                Standing::Waiting
            } else {
                Standing::Due
            }
        }
        _ => Standing::New,
    }
}

/// The library `library_id` has just been compared with its source, and
/// lacks `differences`: that is its list now, and the first job of it is
/// planned, if none is under way. Removals come first, since they make room;
/// then what is there and isn't as it should be; then what is missing.
/// Holdings with nothing to do now but wait are left out, and looked at
/// again once the first of them is due.
pub(super) async fn fill(
    state: &AppState,
    library_id: i64,
    differences: &[Difference],
) -> Result<(), ApiError> {
    let list = state.following.list(library_id);
    let mut list = list.lock().await;
    let now = Utc::now();
    let mut conn = state.db.acquire().await?;
    let failures = failures(&mut conn, library_id).await?;
    if !failures.is_empty() {
        // What is in step by now, or wanted no longer, hasn't failed.
        let left: HashSet<(&str, &str)> = differences
            .iter()
            .flat_map(|difference| difference.files.iter().map(key))
            .collect();
        let gone: Vec<String> = failures
            .iter()
            .filter(|(path, failure)| !left.contains(&(path.as_str(), failure.sha256.as_str())))
            .map(|(path, _)| path.clone())
            .collect();
        sqlx::query!(
            "DELETE FROM following_failures WHERE media_library_id = $1 AND path = ANY($2)",
            library_id,
            &gone
        )
        .execute(&mut *conn)
        .await?;
    }
    drop(conn);
    let mut found: Vec<(bool, u8, Subject)> = differences
        .iter()
        .filter(|difference| !difference.busy)
        .filter_map(|difference| {
            let how: Vec<Standing> = difference
                .files
                .iter()
                .map(|change| standing(&failures, change, now))
                .collect();
            let again = !how.is_empty() && !how.contains(&Standing::New);
            if again && !how.contains(&Standing::Due) {
                return None;
            }
            let rank = match difference.subject {
                Subject::Removed { .. } => 0,
                Subject::Unwanted { .. } => 1,
                Subject::Followed { .. } => 2,
                Subject::New { .. } => 3,
            };
            Some((again, rank, difference.subject))
        })
        .collect();
    found.sort_by_key(|(again, rank, _)| (*again, *rank));
    *list = found.into_iter().map(|(_, _, subject)| subject).collect();
    if plan_next(state, library_id, &mut list, true).await? == Next::Nothing {
        // Nothing to do now: look again when something may be.
        let opens = hours::wait(state, library_id).await?;
        sqlx::query!(
            "UPDATE following_libraries f
             SET look_at = least(
                 f.look_at,
                 (SELECT min(w.next_try_at) FROM following_failures w
                  WHERE w.media_library_id = f.media_library_id AND w.next_try_at > now()),
                 CASE WHEN f.rests_until > now() THEN f.rests_until END,
                 now() + $2::double precision * interval '1 second')
             WHERE f.media_library_id = $1",
            library_id,
            opens.map(|wait| wait.as_seconds_f64()),
        )
        .execute(&state.db)
        .await?;
    }
    Ok(())
}

/// A job of the library `library_id` has ended: plan the next on its list.
pub(super) async fn next(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let list = state.following.list(library_id);
    let mut list = list.lock().await;
    plan_next(state, library_id, &mut list, false).await?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    /// A job is queued.
    Planned,
    /// A job is under way, or its library can't have one now.
    Held,
    /// Nothing on the list was left to do.
    Nothing,
}

/// The two libraries a job is between, locked `FOR SHARE`.
struct Libraries {
    own: MediaLibrary,
    source: MediaLibrary,
    /// Whether files can be got from the source now: it is on the same Agent,
    /// or its own is connected and the library may copy at this hour.
    reachable: bool,
}

impl Libraries {
    /// Whether files come from another Agent, by a Transfer.
    fn apart(&self) -> bool {
        self.own.agent_id != self.source.agent_id
    }
}

/// What became of one Holding's turn.
enum Turn {
    /// This job was queued, about this Release's Holding.
    Planned(Change, Option<i64>),
    /// This Transfer was started, about this Release's Holding.
    Sending(i64, i64),
    /// Only its row was to be changed, which is done: this Release's Holding.
    Renamed(i64),
    /// Nothing was to be done, or it can't be done now.
    Nothing,
    /// Its paths are another Holding's of the library: this one's.
    Blocked(i64),
}

/// Plan the job of the first Holding on `list` that there is something to
/// do about, taking those before it off. `whole` says that the list is
/// everything that is to be done, so what is blocked waits for nothing else
/// on it.
async fn plan_next(
    state: &AppState,
    library_id: i64,
    list: &mut VecDeque<Subject>,
    whole: bool,
) -> Result<Next, ApiError> {
    if dry_run::go_on(state, library_id).await? {
        // Nothing before it has ended.
        list.clear();
        return Ok(Next::Held);
    }
    repairs::verify_refused(state, library_id).await?;
    let (mut tx, paused) = loop {
        // Again after a pause begins or ends: it holds what is being sent.
        hold::look(state, library_id).await?;
        let mut tx = state.db.begin().await?;
        lock_library(&mut tx, library_id).await?;
        let looked = pause::look(&mut tx, library_id).await?;
        if !looked.changed {
            break (tx, looked.paused);
        }
        tx.commit().await?;
        pause::told(state, library_id).await?;
    };
    let Some(row) = sqlx::query!(
        r#"SELECT f.source_media_library_id, l.agent_id, s.agent_id AS source_agent_id,
                  $2 = ANY (a.features) AS "able!", f.copy_from, f.copy_to,
                  t.id AS "sending?", t.held AS "held?",
                  coalesce(f.rests_until > now(), false) AS "resting!",
                  EXISTS (SELECT 1 FROM jobs j
                          WHERE j.media_library_id = f.media_library_id
                            AND j.kind IN ('mirror_holding', 'mirror_removal')
                            AND j.state IN ('planned', 'queued', 'running')) AS "pending!"
           FROM following_libraries f
           JOIN media_libraries l ON l.id = f.media_library_id
           JOIN media_libraries s ON s.id = f.source_media_library_id
           JOIN agents a ON a.id = l.agent_id
           LEFT JOIN LATERAL (
               SELECT t.id, t.held FROM transfers t
               WHERE t.target_media_library_id = f.media_library_id AND t.kind = 'follow'
                 AND t.state = 'copying' ORDER BY t.id LIMIT 1) t ON true
           WHERE f.media_library_id = $1 AND f.kind = 'mirror'"#,
        library_id,
        FEATURE_MIRRORS,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Next::Held);
    };
    if let Some(transfer_id) = row.sending {
        // One that is held only drops what its source has no longer.
        carry_on(state, transfer_id);
    }
    if paused {
        drop(tx);
        list.clear();
        pause::stop(state, library_id).await?;
        return Ok(Next::Held);
    }
    // One that is held leaves the library to what sends no files.
    let held = row.held == Some(true);
    if row.sending.is_some() && !held {
        return Ok(Next::Held);
    }
    let online = |agent_id| state.connections.is_online(agent_id);
    if !row.able
        || row.resting
        || row.pending
        || !online(row.agent_id)
        || unsettled(&mut tx, library_id).await?
    {
        // The end of a rest is waited for by whoever finds nothing to do.
        return Ok(if row.resting && !row.pending {
            Next::Nothing
        } else {
            Next::Held
        });
    }
    let own = media_libraries::get_locked(&mut tx, library_id).await?;
    let source = media_libraries::get_locked(&mut tx, row.source_media_library_id).await?;
    let (Some(own), Some(source)) = (own, source) else {
        return Ok(Next::Held);
    };
    if !own.root_allowed || !source.root_allowed {
        return Ok(Next::Held);
    }
    let open = !held
        && CopyingHours::of(row.copy_from, row.copy_to)
            .is_none_or(|hours| hours.open(&Local, state.following.now()));
    let reachable = own.agent_id == source.agent_id
        || (open && online(row.source_agent_id) && state.transfer_spool.available());
    let libraries = Libraries {
        own,
        source,
        reachable,
    };
    let failures = failures(&mut tx, library_id).await?;
    let mut blockers = Vec::new();
    let mut planned = None;
    let mut renamed = Vec::new();
    while let Some(subject) = list.pop_front() {
        match turn(&mut tx, &libraries, subject, &failures).await? {
            Turn::Planned(change, release_id) => {
                planned = Some((change, release_id));
                if libraries.apart()
                    && matches!(subject, Subject::New { .. } | Subject::Followed { .. })
                {
                    // What it lacks is sent right after.
                    list.push_front(subject);
                }
                break;
            }
            Turn::Sending(transfer_id, release_id) => {
                tx.commit().await?;
                renamed.push(release_id);
                told(state, library_id, renamed);
                carry_on(state, transfer_id);
                return Ok(Next::Planned);
            }
            Turn::Renamed(release_id) => renamed.push(release_id),
            Turn::Blocked(by) => {
                if !blockers.contains(&by) {
                    blockers.push(by);
                }
            }
            Turn::Nothing => {}
        }
    }
    if planned.is_none() && whole {
        for blocker in blockers {
            if let Turn::Planned(change, release_id) =
                park(&mut tx, &libraries, blocker, &failures).await?
            {
                planned = Some((change, release_id));
                break;
            }
        }
    }
    tx.commit().await?;
    if planned.is_none() && !renamed.is_empty() {
        // No job ends after these, so nothing else would see that they are
        // in step.
        super::ask(state, library_id, false);
    }
    told(state, library_id, renamed);
    let Some((change, release_id)) = planned else {
        return Ok(Next::Nothing);
    };
    state.events.publish(change.event());
    if let Some(release_id) = release_id {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id,
            media_library_id: library_id,
        });
    }
    nudge(state, change.agent_id);
    Ok(Next::Planned)
}

/// Whether what one of the library's jobs that stopped part way did isn't
/// known: until its Agent says, or a check of its disk has ended.
pub(crate) async fn unsettled(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM jobs j
               WHERE j.media_library_id = $1
                 AND j.kind IN ('mirror_holding', 'mirror_removal') AND j.cut_off
                 AND NOT EXISTS (
                     SELECT 1 FROM cut_off_checks c JOIN jobs k ON k.id = c.check_job_id
                     WHERE c.job_id = j.id AND k.state IN ('failed', 'cancelled')
                       AND NOT k.cut_off)) AS "unsettled!""#,
        library_id
    )
    .fetch_one(tx)
    .await
}

/// Carry the Transfer `transfer_id` on, in the background.
fn carry_on(state: &AppState, transfer_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = transfers::advance(&state, transfer_id).await {
            tracing::error!(
                transfer = transfer_id,
                error = &error as &dyn std::error::Error,
                "couldn't carry a Mirror's Transfer on"
            );
        }
    });
}

/// Bring one Holding in step, as it stands now.
async fn turn(
    tx: &mut PgConnection,
    libraries: &Libraries,
    subject: Subject,
    failures: &HashMap<String, Failure>,
) -> Result<Turn, ApiError> {
    let library_id = libraries.own.id;
    let source_id = match subject {
        Subject::New { source } | Subject::Followed { source, .. } => source,
        Subject::Unwanted { own } => {
            let unwanted = sqlx::query_scalar!(
                r#"SELECT NOT EXISTS (SELECT 1 FROM holdings s
                                      WHERE s.id = h.source_holding_id AND s.media_library_id = $3)
                       AS "unwanted!"
                   FROM holdings h WHERE h.id = $1 AND h.media_library_id = $2
                     AND h.removal IS DISTINCT FROM 'keep'"#,
                own,
                library_id,
                libraries.source.id,
            )
            .fetch_optional(&mut *tx)
            .await?;
            if unwanted != Some(true) || in_use(tx, own).await? {
                return Ok(Turn::Nothing);
            }
            return match super::forget(tx, own).await? {
                Some(removed) => remove(tx, libraries, removed, failures).await,
                None => Ok(Turn::Nothing),
            };
        }
        Subject::Removed { removed } => return remove(tx, libraries, removed, failures).await,
    };
    let differences = super::load_of(tx, library_id, libraries.source.id, &[source_id]).await?;
    let Some(difference) = differences.into_iter().find(|it| {
        matches!(it.subject, Subject::New { source } | Subject::Followed { source, .. }
                             if source == source_id)
    }) else {
        return Ok(Turn::Nothing);
    };
    let own = match difference.subject {
        Subject::Followed { own, .. } => Some(own),
        _ => None,
    };
    if difference.busy {
        return Ok(Turn::Nothing);
    }
    if let Some(own) = own
        && in_use(tx, own).await?
    {
        return Ok(Turn::Nothing);
    }
    let only_renamed = difference.files.is_empty();
    let stood_in_the_way = difference.files.iter().map(key).any(|(path, sha256)| {
        failures
            .get(path)
            .is_some_and(|failure| failure.in_the_way && failure.sha256 == sha256)
    });
    let changes = to_do(difference.files, failures);
    if changes.is_empty() && !only_renamed {
        return Ok(Turn::Nothing);
    }
    // What only its source has, which a job of its own can't get.
    let mut sent = Vec::new();
    if libraries.apart() {
        for change in &changes {
            match change {
                FileChange::Missing { source } => sent.push((source, None)),
                FileChange::Outdated { source, own } if source.path == own.path => {
                    sent.push((source, Some(own)));
                }
                _ => {}
            }
        }
        if !sent.is_empty() && sent.len() == changes.len() && !libraries.reachable {
            return Ok(Turn::Nothing);
        }
    }
    let source = sqlx::query!(
        r#"SELECT h.release_id, h.number, h.folder,
                  ARRAY(SELECT f.path FROM library_files f WHERE f.holding_id = h.id) AS "paths!"
           FROM holdings h WHERE h.id = $1"#,
        source_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let targets: Vec<String> = changes
        .iter()
        .filter(|change| !matches!(change, FileChange::Unwanted { .. }))
        .map(|change| key(change).0.to_owned())
        .collect();
    if let Some(blocker) = sqlx::query!(
        r#"SELECT h.id, h.folder, h.removal IS NOT DISTINCT FROM 'keep' AS "kept!" FROM (
               SELECT holding_id AS id FROM library_files
               WHERE media_library_id = $1 AND path = ANY($2)
               UNION ALL
               SELECT id FROM holdings
               WHERE media_library_id = $1 AND lower(folder) = lower($3)
           ) o JOIN holdings h ON h.id = o.id
           WHERE h.id IS DISTINCT FROM $4
           ORDER BY h.removal IS NOT DISTINCT FROM 'keep' DESC, h.id LIMIT 1"#,
        library_id,
        &targets,
        source.folder,
        own,
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        if !blocker.kept {
            return Ok(Turn::Blocked(blocker.id));
        }
        // It doesn't go before an Administrator says so, who is told by the
        // files that keep failing.
        let message = format!(
            "\"{}\" is in the way: it is kept, though the source has it no longer",
            blocker.folder
        );
        for (path, sha256) in changes.iter().map(key) {
            let failed = Failed {
                path,
                sha256,
                holding_id: own,
                message: &message,
                tries: 1,
                in_the_way: false,
                refused: false,
            };
            set_aside(tx, library_id, failed).await?;
        }
        return Ok(Turn::Nothing);
    }
    let own = match own {
        Some(own) => {
            sqlx::query!(
                "UPDATE holdings SET release_id = $2, number = $3, folder = $4, updated_at = now()
                 WHERE id = $1",
                own,
                source.release_id,
                source.number,
                source.folder,
            )
            .execute(&mut *tx)
            .await?;
            own
        }
        None => {
            sqlx::query_scalar!(
                "INSERT INTO holdings (release_id, media_library_id, number, folder,
                                       source_holding_id)
                 VALUES ($1, $2, $3, $4, $5) RETURNING id",
                source.release_id,
                library_id,
                source.number,
                source.folder,
                source_id,
            )
            .fetch_one(&mut *tx)
            .await?
        }
    };
    // What failed before the Holding had any file is this one's.
    sqlx::query!(
        "UPDATE following_failures SET holding_id = $3
         WHERE media_library_id = $1 AND path = ANY($2) AND holding_id IS DISTINCT FROM $3",
        library_id,
        &source.paths,
        own,
    )
    .execute(&mut *tx)
    .await?;
    let mut shared = shared_folders(tx, library_id, &changes, Some(own)).await?;
    shared.extend(
        source
            .paths
            .iter()
            .flat_map(|path| crate::bulk::left_behind::ancestors(path).map(str::to_owned)),
    );
    let batch = batch();
    let place = place(libraries, own, &batch);
    let mut plan = mirror::plan(place, &changes, |folder| shared.contains(folder)).map_err(odd)?;
    if stood_in_the_way && !plan.operations.is_empty() {
        mirror::tidy(place, &mut plan);
    }
    let change = queue(tx, libraries, JobKind::MirrorHolding, plan).await?;
    match change {
        Some(change) => {
            about(tx, change.job_id, source.release_id, own).await?;
            Ok(Turn::Planned(change, Some(source.release_id)))
        }
        None if !sent.is_empty() => {
            let transfer_id =
                transfers::follow::start(tx, &libraries.source, &libraries.own, own, &sent).await?;
            Ok(Turn::Sending(transfer_id, source.release_id))
        }
        None => Ok(Turn::Renamed(source.release_id)),
    }
}

/// The library's Holdings of the Releases `releases` changed: tell browsers.
fn told(state: &AppState, library_id: i64, mut releases: Vec<i64>) {
    releases.sort_unstable();
    releases.dedup();
    for release_id in releases {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id,
            media_library_id: library_id,
        });
    }
}

/// Move the files still there of the Removed Holding `removed` to the trash.
async fn remove(
    tx: &mut PgConnection,
    libraries: &Libraries,
    removed: i64,
    failures: &HashMap<String, Failure>,
) -> Result<Turn, ApiError> {
    let library_id = libraries.own.id;
    let there = super::still_there(tx, library_id, Some(removed)).await?;
    let changes = there
        .into_iter()
        .flat_map(|removed| removed.files)
        .map(|own| FileChange::Unwanted { own })
        .collect();
    let changes = to_do(changes, failures);
    if changes.is_empty() {
        return Ok(Turn::Nothing);
    }
    let shared = shared_folders(tx, library_id, &changes, None).await?;
    let batch = batch();
    let place = place(libraries, removed, &batch);
    let plan = mirror::plan(place, &changes, |folder| shared.contains(folder)).map_err(odd)?;
    Ok(
        match queue(tx, libraries, JobKind::MirrorRemoval, plan).await? {
            Some(change) => Turn::Planned(change, None),
            None => Turn::Nothing,
        },
    )
}

/// Move the library's Holding `own` out of the way of another that waits for
/// its paths, while it waits for another's in its turn. Nothing when it
/// couldn't be lately.
async fn park(
    tx: &mut PgConnection,
    libraries: &Libraries,
    own: i64,
    failures: &HashMap<String, Failure>,
) -> Result<Turn, ApiError> {
    if in_use(tx, own).await? {
        return Ok(Turn::Nothing);
    }
    let of = sqlx::query_scalar!("SELECT source_holding_id FROM holdings WHERE id = $1", own)
        .fetch_optional(&mut *tx)
        .await?
        .flatten();
    let differences = match of {
        Some(of) => super::load_of(tx, libraries.own.id, libraries.source.id, &[of]).await?,
        None => Vec::new(),
    };
    let (mut wanted, mut unwanted) = (HashMap::new(), HashSet::new());
    let now = Utc::now();
    for change in differences.iter().flat_map(|it| &it.files) {
        let (path, _) = key(change);
        if standing(failures, change, now) == Standing::Waiting && failures[path].in_the_way {
            return Ok(Turn::Nothing);
        }
        match change {
            FileChange::Outdated { source, own } | FileChange::Elsewhere { source, own } => {
                wanted.insert(own.id, source.clone());
            }
            FileChange::Unwanted { own } => {
                unwanted.insert(own.id);
            }
            FileChange::Missing { .. } => {}
        }
    }
    let mut files = super::files_of(tx, &[own], false)
        .await?
        .remove(&own)
        .unwrap_or_default();
    // Those where they are to be are in nobody's way.
    if !wanted.is_empty() || !unwanted.is_empty() {
        files.retain(|file| wanted.contains_key(&file.id) || unwanted.contains(&file.id));
    }
    let changes: Vec<FileChange> = files
        .iter()
        .map(|own| FileChange::Unwanted { own: own.clone() })
        .collect();
    let shared = shared_folders(tx, libraries.own.id, &changes, Some(own)).await?;
    let batch = batch();
    let place = place(libraries, own, &batch);
    let (plan, folder) =
        mirror::park(place, &files, &wanted, |folder| shared.contains(folder)).map_err(odd)?;
    let release_id = sqlx::query_scalar!(
        "UPDATE holdings SET folder = $2, updated_at = now() WHERE id = $1 RETURNING release_id",
        own,
        folder,
    )
    .fetch_one(&mut *tx)
    .await?;
    match queue(tx, libraries, JobKind::MirrorHolding, plan).await? {
        Some(change) => {
            about(tx, change.job_id, release_id, own).await?;
            Ok(Turn::Planned(change, Some(release_id)))
        }
        None => Ok(Turn::Nothing),
    }
}

/// The changes a job takes on: those that haven't failed yet, at most
/// [`mirror::FILES_MAX`]; or, when all have, those that may be tried again.
/// Never both, since the Agent stops at the first that fails.
fn to_do(changes: Vec<FileChange>, failures: &HashMap<String, Failure>) -> Vec<FileChange> {
    let now = Utc::now();
    let any_new = changes
        .iter()
        .any(|change| standing(failures, change, now) == Standing::New);
    let wanted = if any_new {
        Standing::New
    } else {
        Standing::Due
    };
    changes
        .into_iter()
        .filter(|change| standing(failures, change, now) == wanted)
        .take(mirror::FILES_MAX)
        .collect()
}

/// Whether something else is at work on the Holding `own` of a following
/// library: a verify, or a Transfer copying it to another library.
async fn in_use(tx: &mut PgConnection, own: i64) -> sqlx::Result<bool> {
    if pending_job(tx, own).await?.is_some() {
        return Ok(true);
    }
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM transfers
                          WHERE holding_id = $1 AND state IN ('copying', 'removing')) AS "in_use!""#,
        own
    )
    .fetch_one(tx)
    .await
}

/// The folders files leave with `changes` that hold another Holding's
/// folder than `own`: those aren't left empty.
async fn shared_folders(
    tx: &mut PgConnection,
    library_id: i64,
    changes: &[FileChange],
    own: Option<i64>,
) -> sqlx::Result<HashSet<String>> {
    let left: Vec<String> = mirror::folders_left(changes).into_iter().collect();
    let shared = sqlx::query_scalar!(
        r#"SELECT a.folder AS "folder!" FROM unnest($2::text[]) a (folder)
           WHERE EXISTS (SELECT 1 FROM holdings h
                         WHERE h.media_library_id = $1 AND h.id IS DISTINCT FROM $3
                           AND lower(h.folder) = lower(a.folder))
              OR EXISTS (SELECT 1 FROM holdings h
                         WHERE h.media_library_id = $1 AND h.id IS DISTINCT FROM $3
                           AND lower(h.folder) COLLATE "C" >= lower(a.folder) || '/'
                           AND lower(h.folder) COLLATE "C" < lower(a.folder) || '0')"#,
        library_id,
        &left,
        own,
    )
    .fetch_all(tx)
    .await?;
    Ok(shared.into_iter().collect())
}

/// The folder in the trash a plan's files go to, named by when it was made
/// (`media_libraries::trash` reads its age from that).
pub(crate) fn batch() -> String {
    Utc::now().format("%Y-%m-%dT%H-%M-%SZ").to_string()
}

fn place<'a>(libraries: &'a Libraries, holding_id: i64, batch: &'a str) -> Place<'a> {
    Place {
        root: &libraries.own.root_path,
        source_root: (!libraries.apart()).then_some(&libraries.source.root_path),
        holding_id,
        batch,
    }
}

fn odd(why: String) -> ApiError {
    ApiError::Internal(anyhow::anyhow!("a Mirror's plan: {why}"))
}

/// Queue the job that carries `plan` out, with what each operation is for.
/// `None` when there is nothing in it.
async fn queue(
    tx: &mut PgConnection,
    libraries: &Libraries,
    kind: JobKind,
    plan: Plan,
) -> Result<Option<Change>, ApiError> {
    if plan.operations.is_empty() {
        return Ok(None);
    }
    let copies = plan.about.iter().any(|about| about.copies.is_some());
    let change = jobs::create_with(
        tx,
        NewJob {
            kind,
            agent_id: libraries.own.agent_id,
            media_library_id: libraries.own.id,
            root_path: libraries.own.root_path.clone(),
            operations: plan.operations,
            created_by: None,
        },
        copies.then_some(&libraries.source),
        true,
    )
    .await?;
    own_job(tx, change.job_id, libraries.own.id).await?;
    let (mut operations, mut paths, mut hashes, mut copies) = (vec![], vec![], vec![], vec![]);
    for about in plan.about {
        operations.push(about.operation as i32);
        paths.push(about.path);
        hashes.push(about.sha256);
        copies.push(about.copies);
    }
    sqlx::query!(
        "INSERT INTO following_job_files (job_id, operation, path, sha256, kind, track_id, rip_id,
                                          embedded_cover, tags_sha256)
         SELECT $1, o.operation, o.path, o.sha256, f.kind, f.track_id, f.rip_id, f.embedded_cover,
                f.tags_sha256
         FROM unnest($2::integer[], $3::text[], $4::text[], $5::bigint[])
              o (operation, path, sha256, copies)
         LEFT JOIN library_files f ON f.id = o.copies",
        change.job_id,
        &operations,
        &paths,
        &hashes,
        &copies as &[Option<i64>],
    )
    .execute(&mut *tx)
    .await?;
    Ok(Some(change))
}

/// The job `job_id` is one of the following library `library_id`'s own.
pub(super) async fn own_job(
    tx: &mut PgConnection,
    job_id: i64,
    library_id: i64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO following_jobs (job_id, media_library_id) VALUES ($1, $2)",
        job_id,
        library_id,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// The job `job_id` fetches files into the following library `library_id`'s
/// Holding `own`.
pub(crate) async fn fetches(
    tx: &mut PgConnection,
    job_id: i64,
    library_id: i64,
    own: i64,
) -> sqlx::Result<()> {
    own_job(tx, job_id, library_id).await?;
    let release_id = sqlx::query_scalar!("SELECT release_id FROM holdings WHERE id = $1", own)
        .fetch_one(&mut *tx)
        .await?;
    about(tx, job_id, release_id, own).await
}

/// The job `job_id` is about the Holding `own`, of the Release `release_id`.
async fn about(tx: &mut PgConnection, job_id: i64, release_id: i64, own: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "INSERT INTO holding_jobs (job_id, release_id, holding_id) VALUES ($1, $2, $3)",
        job_id,
        release_id,
        own,
    )
    .execute(tx)
    .await
    .map(drop)
}

/// A Mirror's job `job_id` has ended, or one it was cut off in is settled
/// from its operation `from` on, in `tx`, which holds its library's lock:
/// keep which file it failed at, and forget the failures of those it did.
pub(crate) async fn job_ended(
    tx: &mut PgConnection,
    job_id: i64,
    library_id: i64,
    from: u32,
) -> Result<(), ApiError> {
    let state = sqlx::query_scalar!(
        r#"SELECT state AS "state: JobState" FROM jobs WHERE id = $1"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    // One that is to be sent whole instead (`Operation::sends_whole_instead`)
    // isn't there yet.
    let done = sqlx::query_scalar!(
        "SELECT f.path FROM following_job_files f
         JOIN jobs j ON j.id = f.job_id
         JOIN job_results r ON r.job_id = f.job_id AND r.operation = f.operation
         WHERE f.job_id = $1 AND f.operation >= $2 AND r.outcome ->> 'status' = 'done'
           AND NOT ((j.operations -> r.operation) ? 'metadata_only'
                    AND r.outcome -> 'file' ->> 'sha256' IS DISTINCT FROM f.sha256)",
        job_id,
        from as i32,
    )
    .fetch_all(&mut *tx)
    .await?;
    // One that moved a Holding out of another's way ([`park`]) has put none of
    // its files where they are to be.
    let parks = sqlx::query_scalar!(
        r#"SELECT coalesce(bool_and(
                      j.operations -> f.operation ->> 'op' = 'move'
                      AND starts_with(j.operations -> f.operation ->> 'to',
                                      rtrim(j.root_path, '/') || '/' || $2 || '/')), false)
                      AS "parks!"
           FROM following_job_files f JOIN jobs j ON j.id = f.job_id WHERE f.job_id = $1"#,
        job_id,
        RENAMING_FOLDER,
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM following_failures
         WHERE media_library_id = $1 AND path = ANY($2) AND (in_the_way OR NOT $3)",
        library_id,
        &done,
        parks,
    )
    .execute(&mut *tx)
    .await?;
    super::repairs::moved_right(tx, library_id).await?;
    if !done.is_empty() {
        sqlx::query!(
            "UPDATE following_libraries SET stalled = 0, rests_until = NULL
             WHERE media_library_id = $1",
            library_id
        )
        .execute(&mut *tx)
        .await?;
    }
    // One that fetches is its Transfer's to try again, and to give up on
    // (`transfers::follow`).
    let fetches = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM transfer_jobs WHERE job_id = $1) AS "fetches!""#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if fetches {
        return Ok(());
    }
    if from == 0 {
        copied(tx, job_id, library_id).await?;
    }
    let failed = sqlx::query!(
        r#"SELECT r.operation, r.outcome AS "outcome: Json<OperationOutcome>",
                  j.operations -> r.operation AS "was: Json<Operation>"
           FROM job_results r JOIN jobs j ON j.id = r.job_id
           WHERE r.job_id = $1 AND r.operation >= $2 AND r.outcome ->> 'status' <> 'done'
           ORDER BY r.operation LIMIT 1"#,
        job_id,
        from as i32,
    )
    .fetch_optional(&mut *tx)
    .await?;
    // One a check found not done was cut short with its Agent, which says
    // nothing against the file.
    let cut_short = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM cut_off_checks WHERE job_id = $1 AND operation = $2)
               AS "cut_short!""#,
        job_id,
        from as i32,
    )
    .fetch_one(&mut *tx)
    .await?;
    let failed = failed.filter(|_| !cut_short);
    // One that failed before and does so again says nothing new about the
    // disk, so only the others hold the library up.
    let mut news = true;
    if let Some(failed) = &failed {
        // The file it stopped at. A folder that can't be made is the trouble
        // of every file that goes in it, or else of the one it is made for.
        // A Holding is out of another's way with all of its files or not.
        let files = sqlx::query!(
            r#"SELECT DISTINCT ON (f.path) f.path, f.sha256, f.operation,
                      (SELECT h.id FROM holding_jobs hj JOIN holdings h ON h.id = hj.holding_id
                       WHERE hj.job_id = $1) AS holding_id
               FROM following_job_files f
               JOIN jobs j ON j.id = f.job_id
               CROSS JOIN LATERAL (SELECT j.operations -> $2::integer AS failed) o
               WHERE f.job_id = $1 AND f.operation >= $2
                 AND ($3
                      OR f.operation = (SELECT min(n.operation) FROM following_job_files n
                                     WHERE n.job_id = $1 AND n.operation >= $2)
                      OR (o.failed ->> 'op' = 'mkdir'
                          AND starts_with(rtrim(j.root_path, '/') || '/' || f.path,
                                          (o.failed ->> 'path') || '/')))
               ORDER BY f.path, f.operation"#,
            job_id,
            failed.operation,
            parks,
        )
        .fetch_all(&mut *tx)
        .await?;
        let refused = matches!(failed.outcome.0, OperationOutcome::Refused { .. })
            && failed
                .was
                .as_ref()
                .is_some_and(|was| repairs::changes_known_file(&was.0));
        if let Some(holding_id) = files.first().map(|file| file.holding_id) {
            let paths: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
            let known = fails_already(tx, library_id, holding_id, &paths).await?;
            let mut first = false;
            for file in &files {
                let failed = Failed {
                    path: &file.path,
                    sha256: &file.sha256,
                    holding_id,
                    message: failed.outcome.0.message().unwrap_or("it wasn't done"),
                    tries: 1,
                    in_the_way: parks,
                    refused: refused && file.operation == failed.operation,
                };
                if parks && still_waits(tx, library_id, &failed).await? {
                    continue;
                }
                first |= set_aside(tx, library_id, failed).await? == 1;
            }
            news = first && !known;
        }
    }
    let stalled = done.is_empty() && from == 0 && state == JobState::Failed && news;
    if stalled {
        stall(tx, library_id, 1).await?;
    }
    if state == JobState::Cancelled && from == 0 {
        rest(tx, library_id).await?;
    }
    Ok(())
}

/// Note how fast the job `job_id` copied files to the library `library_id`
/// from its source on the same Agent, if it did.
async fn copied(tx: &mut PgConnection, job_id: i64, library_id: i64) -> sqlx::Result<()> {
    let job = sqlx::query!(
        r#"SELECT coalesce(sum((r.outcome -> 'file' ->> 'size')::bigint), 0)::double precision
                      AS "bytes!",
                  coalesce(extract(epoch FROM max(j.finished_at) - max(j.started_at)), 0)
                      ::double precision AS "seconds!"
           FROM jobs j JOIN job_results r ON r.job_id = j.id
           WHERE j.id = $1 AND r.outcome ->> 'status' = 'done'
             AND j.operations -> r.operation ->> 'op' = 'copy'"#,
        job_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if job.bytes > 0.0 {
        speed::note(&mut *tx, library_id, job.bytes, job.seconds).await?;
    }
    Ok(())
}

/// A file that a following library couldn't get, or get rid of.
pub(crate) struct Failed<'a> {
    pub path: &'a str,
    /// What was to be there, or to go.
    pub sha256: &'a str,
    pub holding_id: Option<i64>,
    pub message: &'a str,
    /// How often it was tried before it is set aside the first time.
    pub tries: i32,
    /// It was to be moved out of another Holding's way ([`park`]).
    pub in_the_way: bool,
    /// The Agent refused it, and that may be since the library's own file
    /// isn't what its row says ([`repairs::verify_refused`]).
    pub refused: bool,
}

/// Whether `failed`, which couldn't be moved out of another Holding's way,
/// waits already since it couldn't get where it is to go. That is no other
/// failure, so only the reason is kept.
async fn still_waits(
    tx: &mut PgConnection,
    library_id: i64,
    failed: &Failed<'_>,
) -> sqlx::Result<bool> {
    let waits = sqlx::query!(
        "UPDATE following_failures SET in_the_way = true, message = $4
         WHERE media_library_id = $1 AND path = $2 AND sha256 = $3
           AND next_try_at > now() AND NOT try_now",
        library_id,
        failed.path,
        failed.sha256,
        failed.message,
    )
    .execute(tx)
    .await?;
    Ok(waits.rows_affected() > 0)
}

/// Whether another file than those at `paths` of the library's Holding
/// `holding_id`, or in a folder of theirs, fails already. Then these say
/// nothing new about the disk, and don't count towards a rest ([`stall`]).
pub(crate) async fn fails_already(
    tx: &mut PgConnection,
    library_id: i64,
    holding_id: Option<i64>,
    paths: &[&str],
) -> sqlx::Result<bool> {
    let folders: Vec<&str> = paths
        .iter()
        .filter_map(|path| path.rsplit_once('/').map(|(folder, _)| folder))
        .collect();
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT 1 FROM following_failures w
               WHERE w.media_library_id = $1 AND w.path <> ALL($3)
                 AND (w.holding_id = $2
                      OR EXISTS (SELECT 1 FROM unnest($4::text[]) d (folder)
                                 WHERE starts_with(w.path, d.folder || '/')))) AS "already!""#,
        library_id,
        holding_id,
        paths as &[&str],
        &folders as &[&str],
    )
    .fetch_one(tx)
    .await
}

/// Leave `failed` out for a while: how often it has failed now. It is tried
/// again by itself after 5 minutes, 20, 80, then every 6 hours, a file tried
/// several times starting that much further on. A try an Administrator asked
/// for ([`super::try_again`]) that fails before its time changes neither. 0 for
/// a library that follows none any longer, which keeps no failures.
pub(crate) async fn set_aside(
    tx: &mut PgConnection,
    library_id: i64,
    failed: Failed<'_>,
) -> sqlx::Result<i32> {
    let failures = sqlx::query_scalar!(
        "INSERT INTO following_failures (media_library_id, path, sha256, holding_id, failures,
                                         message, next_try_at, failing_since, in_the_way,
                                         refused)
         SELECT $1, $2, $3, $4, $5, $6,
                 now() + least(interval '5 minutes' * 4 ^ least($5::integer - 1, 5),
                               interval '6 hours'),
                 CASE WHEN $5 >= $7::integer THEN now() END, $8, $9
         FROM following_libraries l WHERE l.media_library_id = $1
         ON CONFLICT (media_library_id, path) DO UPDATE SET
             (failures, next_try_at, failing_since) = (
                 SELECT s.failures, s.next_try_at,
                        CASE WHEN s.failures >= $7 THEN coalesce(s.since, now()) END
                 FROM (SELECT following_failures.failures AS failures,
                              following_failures.next_try_at AS next_try_at,
                              following_failures.failing_since AS since
                       WHERE following_failures.sha256 = EXCLUDED.sha256
                         AND following_failures.try_now
                         AND following_failures.next_try_at > now()
                       UNION ALL
                       SELECT following_failures.failures + 1,
                              now() + least(
                                  interval '5 minutes' * 4 ^ least(following_failures.failures, 5),
                                  interval '6 hours'),
                              following_failures.failing_since
                       WHERE following_failures.sha256 = EXCLUDED.sha256
                         AND NOT (following_failures.try_now
                                  AND following_failures.next_try_at > now())
                       UNION ALL
                       SELECT EXCLUDED.failures, EXCLUDED.next_try_at, NULL
                       WHERE following_failures.sha256 <> EXCLUDED.sha256) s),
             sha256 = EXCLUDED.sha256, holding_id = EXCLUDED.holding_id,
             message = EXCLUDED.message, failed_at = now(), try_now = false,
             in_the_way = EXCLUDED.in_the_way, refused = EXCLUDED.refused,
             verify_job_id = CASE WHEN following_failures.sha256 = EXCLUDED.sha256
                                  THEN following_failures.verify_job_id END
         RETURNING failures",
        library_id,
        failed.path,
        failed.sha256,
        failed.holding_id,
        failed.tries,
        failed.message,
        FAILURES,
        failed.in_the_way,
        failed.refused,
    )
    .fetch_optional(tx)
    .await?;
    Ok(failures.unwrap_or(0))
}

/// `failed` more tries in a row did nothing for the library: from the third
/// on it rests, longer each time. Whether it rests now.
pub(crate) async fn stall(
    tx: &mut PgConnection,
    library_id: i64,
    failed: i32,
) -> sqlx::Result<bool> {
    let rests = sqlx::query_scalar!(
        r#"UPDATE following_libraries SET
               stalled = stalled + $2,
               rests_until = CASE WHEN $2 > 0 AND stalled + $2 >= 3
                   THEN now() + least(interval '1 minute' * 5 ^ least(stalled + $2 - 3, 3),
                                      interval '1 hour')
                   ELSE rests_until END
           WHERE media_library_id = $1
           RETURNING coalesce(rests_until > now(), false) AS "rests!""#,
        library_id,
        failed,
    )
    .fetch_optional(tx)
    .await?;
    Ok(rests.unwrap_or(false))
}

/// Someone cancelled what the library was at: it goes on in a while.
pub(crate) async fn rest(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE following_libraries SET rests_until = now() + interval '10 minutes'
         WHERE media_library_id = $1",
        library_id
    )
    .execute(tx)
    .await
    .map(drop)
}
