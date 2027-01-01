//! A Mirror takes over from its source library (#1177, ADR 0021): the source
//! is lost, and the Mirror becomes the library, with nothing copied and no
//! file touched.
//!
//! - **Taking over** ([`stop_following`]) needs only the server's rows, so it
//!   works while the source's Agent is gone. Its Holdings are ordinary ones
//!   from then on, which the view `ordinary_holdings` and
//!   [`super::refuses`] say by themselves once its `following_libraries` row
//!   is gone.
//! - **What it lacks** ([`super::lacking`]) is to be acknowledged first.
//! - **What the source's Holdings carried comes along** ([`carry`]) where it
//!   is about the album and not the disk: the Copy each was confirmed as, its
//!   Imported Rips and their checks, a newer Rip known elsewhere, and tags
//!   that are to be rewritten. The library's files have their Rips already
//!   ([`super::describe`]).
//! - **Its patterns, tag and cover settings** become the source's, by which
//!   its files are named and tagged, unless the Administrator keeps its own.
//! - **The source's other followers** can move to it ([`move_follower`]): each
//!   of their Holdings is then of the new source's. One that has files the new
//!   source lacks isn't moved: it would put them in its trash, and it may have
//!   the only copy.
//! - **The old source** says which library took over (`taken_over_by`). It can
//!   follow that one ([`super::dry_run`]), or be forgotten ([`forget`]) with
//!   its Holdings, when its machine is gone for good.
//! - **What was under way** for the Mirror ends: a job queued is stopped, and
//!   refused if its Agent takes it first; one running stops after the file it
//!   is at, and its rows say what it did; a Transfer ends when it is carried
//!   on. One that is moving a Holding to the trash is waited for (409), and a
//!   restore is to be stopped first (409).
//!
//! Locks: each library's own ([`lock_library`]), by id, then the Collections,
//! the libraries' rows, and what follows what.

use serde::Deserialize;
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::{
    FollowingKind, ask, dry_run, follows_none,
    lacking::{self, Lacked},
    measure, pause, quoted,
};
use crate::{
    AppState, auth::User, error::ApiError, events::LiveEvent, history, holdings::lock_library,
    media_libraries, stopped::StoppedBy, transfers,
};

/// How a Mirror takes over from its source.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"lacking_holdings": 3, "followers": [4], "collections": [1]}))]
pub struct StopFollowing {
    /// How many Holdings the Administrator was shown that the library lacks
    /// something of (`holdings` of `GET …/lacking`). Needed when it lacks any;
    /// if it lacks more by now, nothing happens.
    #[serde(default)]
    #[schema(minimum = 0, example = 3)]
    pub lacking_holdings: Option<i64>,
    /// Keep the naming patterns, and the tag and cover settings, the library
    /// had before it followed. By default they become its source's, by which
    /// its files are named and tagged.
    #[serde(default)]
    pub keep_own_settings: bool,
    /// Other libraries that follow the source, by id, which follow this one
    /// from now on. The others keep following the source.
    #[serde(default)]
    pub followers: Vec<i64>,
    /// Collections whose default library is the source, by id, which get this
    /// one instead.
    #[serde(default)]
    pub collections: Vec<i64>,
}

/// An Administrator's word that a library may be forgotten.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct Forget {
    /// How many Holdings the Administrator was shown that the library that took
    /// over lacks something of (`holdings` of its `GET …/lacking`). Needed when
    /// it lacks any; if it lacks more by now, nothing is forgotten.
    #[serde(default)]
    #[schema(minimum = 0, example = 3)]
    pub lacking_holdings: Option<i64>,
}

/// The Mirror `library_id` follows its source no longer, and takes its place.
/// `NotFound` without the library. `Conflict` for one that follows none, or
/// isn't a Mirror, or waits for its dry run, or is moving files to its trash,
/// or lacks more than the Administrator was shown, or when a follower can't
/// move to it. `Unprocessable` when what it lacks isn't acknowledged, or for a
/// follower or a Collection that isn't the source's.
pub async fn stop_following(
    state: &AppState,
    user: &User,
    library_id: i64,
    input: &StopFollowing,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let source_id = source_of(&mut tx, library_id).await?;
    let (mut followers, mut collections) = (input.followers.clone(), input.collections.clone());
    for ids in [&mut followers, &mut collections] {
        ids.sort_unstable();
        ids.dedup();
    }
    if followers.contains(&library_id) || followers.contains(&source_id) {
        return Err(ApiError::Unprocessable(
            "only the source's other Following libraries can go with it".to_owned(),
        ));
    }
    let mut libraries = followers.clone();
    libraries.extend([library_id, source_id]);
    libraries.sort_unstable();
    for id in &libraries {
        lock_library(&mut tx, *id).await?;
    }
    let theirs = sqlx::query_scalar!(
        "SELECT id FROM collections WHERE id = ANY($1) AND default_media_library_id = $2
         ORDER BY id FOR UPDATE",
        &collections,
        source_id,
    )
    .fetch_all(&mut *tx)
    .await?;
    if theirs != collections {
        return Err(ApiError::Unprocessable(
            "only Collections whose default Media library is the source can go with it".to_owned(),
        ));
    }
    let known = sqlx::query!(
        "SELECT id, name, agent_id FROM media_libraries WHERE id = ANY($1)
         ORDER BY id FOR UPDATE",
        &libraries
    )
    .fetch_all(&mut *tx)
    .await?;
    let name = |id: i64| {
        known
            .iter()
            .find(|library| library.id == id)
            .map_or("", |library| library.name.as_str())
    };
    // It may have changed before the locks were had.
    if source_of(&mut tx, library_id).await? != source_id {
        return Err(ApiError::Conflict(
            "the Media library follows another one by now: look at it again".to_owned(),
        ));
    }
    in_the_way(&mut tx, library_id).await?;
    super::describe_in(&mut tx, library_id).await?;
    let lacks = lacking::while_following(&mut tx, library_id, source_id).await?;
    let lacked = Lacked::of(&lacks);
    lacked.acknowledged(input.lacking_holdings)?;
    for follower in &followers {
        check_follower(&mut tx, (*follower, name(*follower)), library_id, source_id).await?;
    }

    let changed: Vec<i64> = libraries
        .iter()
        .copied()
        .filter(|id| *id != source_id)
        .collect();
    let mut tracker = history::Tracker::of(&mut tx, history::Kind::MediaLibrary, &changed).await?;
    tracker
        .before(&mut tx, history::Kind::Collection, &collections)
        .await?;
    carry(&mut tx, library_id, source_id).await?;
    for follower in &followers {
        move_follower(&mut tx, *follower, library_id).await?;
    }
    end(&mut tx, library_id, source_id).await?;
    media_libraries::took_over(&mut tx, library_id, source_id, !input.keep_own_settings).await?;
    sqlx::query!(
        "UPDATE media_libraries SET updated_at = now(), revision = revision + 1
         WHERE id = ANY($1)",
        &followers
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE collections
         SET default_media_library_id = $2, updated_at = now(), revision = revision + 1
         WHERE id = ANY($1)",
        &collections,
        library_id,
    )
    .execute(&mut *tx)
    .await?;
    for follower in &followers {
        measure(&mut tx, *follower).await?;
    }
    tracker.record(&mut tx).await?;
    // What was being sent to any of them.
    let sending = sqlx::query_scalar!(
        "SELECT id FROM transfers
         WHERE kind = 'follow' AND state = 'copying' AND target_media_library_id = ANY($1)
         ORDER BY id",
        &changed
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        library = library_id,
        source = source_id,
        user = user.id,
        ?followers,
        ?collections,
        lacking = lacked.holdings,
        "a Mirror took over from its source library"
    );
    for library in &known {
        state.events.publish(LiveEvent::MediaLibraryChanged {
            media_library_id: library.id,
            agent_id: library.agent_id,
        });
    }
    for collection_id in collections {
        state
            .events
            .publish(LiveEvent::CollectionChanged { collection_id });
    }
    // It is done, whatever becomes of these: each also ends when its Agent
    // asks for it, or it is looked at again.
    if let Err(error) = pause::stop(state, library_id).await {
        couldnt_stop(library_id, &error);
    }
    for id in sending {
        if let Err(error) = transfers::advance(state, id).await {
            couldnt_stop(library_id, &error);
        }
    }
    for follower in followers {
        ask(state, follower, true);
    }
    Ok(())
}

fn couldnt_stop(library_id: i64, error: &ApiError) {
    tracing::error!(
        library = library_id,
        error = error as &dyn std::error::Error,
        "couldn't stop what was under way for a library that followed another"
    );
}

/// The library that `library_id` follows; an error as [`stop_following`]
/// says.
async fn source_of(tx: &mut PgConnection, library_id: i64) -> Result<i64, ApiError> {
    let follows = sqlx::query!(
        r#"SELECT source_media_library_id, kind AS "kind: FollowingKind"
           FROM following_libraries WHERE media_library_id = $1"#,
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    match follows {
        None => Err(follows_none(tx, library_id).await?),
        Some(it) if it.kind != FollowingKind::Mirror => Err(ApiError::Conflict(
            "only a Mirror can take over: the files of a Transcoded library aren't its source's"
                .to_owned(),
        )),
        Some(it) => Ok(it.source_media_library_id),
    }
}

/// `Conflict` while the library `library_id` can't take over.
async fn in_the_way(tx: &mut PgConnection, library_id: i64) -> Result<(), ApiError> {
    if dry_run::unfinished(tx, library_id).await? {
        return Err(ApiError::Conflict(
            "what is to become of the files in the Media library's folder isn't confirmed yet: do \
             that first, so that they are its own"
                .to_owned(),
        ));
    }
    let removing = sqlx::query_scalar!(
        "SELECT id FROM jobs
         WHERE media_library_id = $1 AND kind = 'mirror_removal' AND state = 'running'
         ORDER BY id LIMIT 1",
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(job_id) = removing {
        return Err(ApiError::Conflict(format!(
            "Job {job_id} is moving a Holding the source has no longer to the Media library's \
             trash: try again once it has ended"
        )));
    }
    // What a restore was to put in the source counts as nobody's until it is
    // done ([`super::restore`]), so the list of what is lacking couldn't have
    // it. A failed one can be retried, so it hasn't ended.
    let restores = sqlx::query!(
        r#"SELECT min(id) AS "first?", count(*) AS "count!" FROM transfers
           WHERE source_media_library_id = $1 AND kind = 'restore'
             AND state IN ('copying', 'failed')"#,
        library_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(id) = restores.first {
        return Err(ApiError::Conflict(format!(
            "what is being restored from the Media library to its source hasn't ended ({} left, \
             the first Transfer {id}): stop it, or let it finish",
            restores.count,
        )));
    }
    Ok(())
}

/// Whether the library `follower` (its id and name) can follow `library_id`
/// instead of `source_id`, before anything has changed: `Unprocessable` when
/// it doesn't follow `source_id`, `Conflict` while it waits for its dry run,
/// or when it has what `library_id` lacks.
async fn check_follower(
    tx: &mut PgConnection,
    (follower, name): (i64, &str),
    library_id: i64,
    source_id: i64,
) -> Result<(), ApiError> {
    let follows = sqlx::query_scalar!(
        "SELECT source_media_library_id FROM following_libraries WHERE media_library_id = $1",
        follower
    )
    .fetch_optional(&mut *tx)
    .await?;
    if follows != Some(source_id) {
        return Err(ApiError::Unprocessable(format!(
            "only the source's other Following libraries can go with it, and Media library \
             {follower} isn't one"
        )));
    }
    if dry_run::unfinished(tx, follower).await? {
        return Err(ApiError::Conflict(format!(
            "what is to become of the files in the folder of \"{name}\" isn't confirmed yet: do \
             that first, or leave it out"
        )));
    }
    // What it would put in its trash though it is as the source has it: the
    // Holdings the new source hasn't got at all, and those with a file that
    // one hasn't got. What it has older versions of only is replaced, as
    // ever.
    let only = sqlx::query_scalar!(
        r#"WITH pairs AS (
               SELECT f.id AS own_id, s.id AS source_id, n.id AS new_id
               FROM holdings f
               JOIN holdings s ON s.id = f.source_holding_id AND s.media_library_id = $3
               LEFT JOIN holdings n ON n.source_holding_id = s.id AND n.media_library_id = $2
               WHERE f.media_library_id = $1
           ), files AS (
               SELECT holding_id,
                      CASE WHEN found_sha256 IS NULL THEN coalesce(audio_sha256, sha256)
                           ELSE coalesce(found_audio_sha256, found_sha256) END AS audio
               FROM library_files
               WHERE media_library_id IN ($1, $2) AND holding_id IS NOT NULL
                 AND verification IS DISTINCT FROM 'missing'
           )
           SELECT count(*) AS "only!" FROM (
               SELECT p.own_id FROM pairs p JOIN files f ON f.holding_id = p.own_id
               WHERE p.new_id IS NULL
               UNION
               SELECT own_id FROM (
                   SELECT p.own_id, f.audio FROM pairs p JOIN files f ON f.holding_id = p.own_id
                   INTERSECT
                   SELECT p.own_id, coalesce(s.audio_sha256, s.sha256)
                   FROM pairs p JOIN library_files s ON s.holding_id = p.source_id
                   WHERE s.kind <> 'cover'
                   EXCEPT
                   SELECT p.own_id, f.audio FROM pairs p JOIN files f ON f.holding_id = p.new_id
               ) it
           ) kept_here"#,
        follower,
        library_id,
        source_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if only > 0 {
        return Err(ApiError::Conflict(format!(
            "{} has files of {only} Holdings that this Media library lacks, and would put them in \
             its trash: leave it out, copy them from it once this library has taken over, and have \
             it follow this one then",
            quoted(&[name.to_owned()])
        )));
    }
    Ok(())
}

/// Give the Holdings of `library_id` what those of its source they are of
/// carry that is about the album.
async fn carry(tx: &mut PgConnection, library_id: i64, source_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE holdings n
         SET newer_rip_id = s.newer_rip_id, tags_stale = s.tags_stale, updated_at = now()
         FROM holdings s
         WHERE n.media_library_id = $1 AND s.id = n.source_holding_id
           AND s.media_library_id = $2
           AND (n.newer_rip_id, n.tags_stale) IS DISTINCT FROM (s.newer_rip_id, s.tags_stale)",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    // An Imported Rip is of the files it was made from: where those are here
    // too, it is of these.
    sqlx::query!(
        "UPDATE rips r SET holding_id = n.id
         FROM holdings n JOIN holdings s ON s.id = n.source_holding_id
         WHERE n.media_library_id = $1 AND s.media_library_id = $2 AND r.holding_id = s.id
           AND EXISTS (SELECT 1 FROM library_files f
                       WHERE f.holding_id = n.id AND f.rip_id = r.id)",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    // The checks that have ended: one that hasn't is of the source's files.
    sqlx::query!(
        "UPDATE rip_checks c SET holding_id = n.id
         FROM holdings n JOIN holdings s ON s.id = n.source_holding_id
         WHERE n.media_library_id = $1 AND s.media_library_id = $2 AND c.holding_id = s.id
           AND (c.rip_id IS NOT NULL OR c.note IS NOT NULL)
           AND EXISTS (SELECT 1 FROM library_files f JOIN tracks t ON t.id = f.track_id
                       WHERE f.holding_id = n.id AND t.medium_id = c.medium_id
                         AND f.rip_id IS NOT DISTINCT FROM coalesce(c.rip_id, f.rip_id))",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    // The Found albums they were confirmed as: which Copy each is of, and
    // what its files' tags and logs said. Copied, since the source's go with
    // it. The library's own at those places are from before it followed.
    sqlx::query!(
        "DELETE FROM found_albums o USING found_albums a, holdings n
         WHERE a.media_library_id = $2 AND a.state = 'confirmed'
           AND n.media_library_id = $1 AND n.source_holding_id = a.holding_id
           AND o.media_library_id = $1
           AND (o.holding_id = n.id
                OR (lower(o.folder), o.album_key) = (lower(a.folder), a.album_key))",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "WITH made AS (
             INSERT INTO found_albums
                 (media_library_id, folder, album_key, own_folder, state, title, album_artist,
                  track_count, disc_count, duration_ms, size, formats, files_digest, suggestions,
                  matched_at, release_choice, copy_choice, holding_id, copy_id, confirmed_by,
                  confirmed_at, logs, created_at)
             SELECT $1, a.folder, a.album_key, a.own_folder, a.state, a.title, a.album_artist,
                    a.track_count, a.disc_count, a.duration_ms, a.size, a.formats,
                    a.files_digest, a.suggestions, a.matched_at, a.release_choice, a.copy_choice,
                    n.id, a.copy_id, a.confirmed_by, a.confirmed_at, a.logs, a.created_at
             FROM found_albums a JOIN holdings n ON n.source_holding_id = a.holding_id
             WHERE a.media_library_id = $2 AND a.state = 'confirmed' AND n.media_library_id = $1
             RETURNING id, folder, album_key
         )
         INSERT INTO found_album_files
             (found_album_id, path, kind, size, sha256, audio_sha256, audio_format, tags, audio,
              disc, track, text)
         SELECT m.id, f.path, f.kind, f.size, f.sha256, f.audio_sha256, f.audio_format, f.tags,
                f.audio, f.disc, f.track, f.text
         FROM made m
         JOIN found_albums a ON a.media_library_id = $2 AND lower(a.folder) = lower(m.folder)
                            AND a.album_key = m.album_key
         JOIN found_album_files f ON f.found_album_id = a.id",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The library `follower` follows `library_id` from now on, and each of its
/// Holdings is of the one there that is of the same source Holding. Called
/// while `library_id`'s still say so ([`check_follower`]).
async fn move_follower(tx: &mut PgConnection, follower: i64, library_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE holdings f
         SET source_holding_id = (SELECT n.id FROM holdings n
                                  WHERE n.media_library_id = $2
                                    AND n.source_holding_id = f.source_holding_id),
             updated_at = now()
         WHERE f.media_library_id = $1 AND f.source_holding_id IS NOT NULL",
        follower,
        library_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE following_libraries
         SET source_media_library_id = $2, look_at = now(), stalled = 0, rests_until = NULL
         WHERE media_library_id = $1",
        follower,
        library_id,
    )
    .execute(&mut *tx)
    .await?;
    // What it couldn't get from the old one it may from the new.
    sqlx::query!(
        "UPDATE following_failures SET try_now = true WHERE media_library_id = $1",
        follower
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// The library `library_id` follows `source_id` no longer: nothing it kept
/// for that is left.
async fn end(tx: &mut PgConnection, library_id: i64, source_id: i64) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE holdings SET source_holding_id = NULL, removal = NULL, updated_at = now()
         WHERE media_library_id = $1
           AND (source_holding_id IS NOT NULL OR removal IS NOT NULL)",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM following_failures WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM following_foreign_files o USING library_files f
         WHERE f.id = o.library_file_id AND f.media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "DELETE FROM following_dry_runs WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    // Files of Holdings forgotten that weren't moved to the trash yet: they
    // stay, for a Scan to find.
    sqlx::query!(
        "DELETE FROM removed_holding_files f USING removed_holdings r
         WHERE r.id = f.removed_holding_id AND r.media_library_id = $1
           AND f.trashed_file_id IS NULL",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    super::forget_empty(tx, None).await?;
    sqlx::query!(
        "DELETE FROM following_libraries WHERE media_library_id = $1",
        library_id
    )
    .execute(&mut *tx)
    .await?;
    // The first to take over stays the one, if another stops following
    // later.
    sqlx::query!(
        "UPDATE media_libraries SET taken_over_by = coalesce(taken_over_by, $1) WHERE id = $2",
        library_id,
        source_id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Forget the library `library_id`, which another took over from, with its
/// Holdings and staged Rips; its files stay where they are. `NotFound`
/// without the library; `Conflict` when none took over from it, others follow
/// it, something is under way in it, or the one that took over lacks more
/// than the Administrator was shown; `Unprocessable` when what that one lacks
/// isn't acknowledged.
pub async fn forget(
    state: &AppState,
    user: &User,
    library_id: i64,
    input: &Forget,
) -> Result<(), ApiError> {
    let mut tx = state.db.begin().await?;
    let new_id = taken_over_by(&mut tx, library_id).await?;
    let mut libraries = [library_id, new_id];
    libraries.sort_unstable();
    for id in libraries {
        lock_library(&mut tx, id).await?;
    }
    if taken_over_by(&mut tx, library_id).await? != new_id {
        return Err(ApiError::Conflict(
            "another Media library took over by now: look at it again".to_owned(),
        ));
    }
    let followers = super::followers(&mut tx, library_id).await?;
    if !followers.is_empty() {
        return Err(ApiError::Conflict(format!(
            "{} the Media library: have what follows it follow the one that took over, or delete \
             it, first",
            super::follow(&followers)
        )));
    }
    if let Some(why) = under_way(&mut tx, library_id).await? {
        return Err(ApiError::Conflict(format!(
            "the Media library can't be forgotten now: {why}"
        )));
    }
    let lacks = lacking::after(&mut tx, new_id, library_id).await?;
    let lacked = Lacked::of(&lacks);
    lacked.acknowledged(input.lacking_holdings)?;
    // Its Agent may never ask for these.
    let jobs = sqlx::query_scalar!(
        "SELECT id FROM jobs
         WHERE $1 IN (media_library_id, source_media_library_id)
           AND state IN ('planned', 'queued')
         ORDER BY id",
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let deleted = media_libraries::forget_in(&mut tx, library_id, new_id).await?;
    tx.commit().await?;
    tracing::info!(
        library = library_id,
        taken_over_by = new_id,
        user = user.id,
        lacking = lacked.holdings,
        "forgot a Media library that another took over from"
    );
    state.events.publish(LiveEvent::MediaLibraryDeleted {
        media_library_id: library_id,
        agent_id: deleted.agent_id,
    });
    for collection_id in deleted.collections {
        state
            .events
            .publish(LiveEvent::CollectionChanged { collection_id });
    }
    for job_id in jobs {
        if let Err(error) = transfers::stop(state, job_id, StoppedBy::Server).await {
            couldnt_stop(library_id, &error);
        }
    }
    Ok(())
}

/// The library that took over from `library_id`; an error as [`forget`] says.
async fn taken_over_by(tx: &mut PgConnection, library_id: i64) -> Result<i64, ApiError> {
    let library = sqlx::query!(
        "SELECT name, taken_over_by FROM media_libraries WHERE id = $1",
        library_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    library.taken_over_by.ok_or_else(|| {
        ApiError::Conflict(format!(
            "no Media library took over from \"{}\", so the server would forget files that no \
             other has: only one that a Mirror took over from can be forgotten",
            library.name
        ))
    })
}

/// What is under way in the library `library_id` that has to end, or be
/// stopped, before it can be forgotten, for people.
async fn under_way(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<Option<String>> {
    let row = sqlx::query!(
        r#"SELECT (SELECT t.id FROM transfers t
                   WHERE $1 IN (t.source_media_library_id, t.target_media_library_id)
                     AND t.state IN ('copying', 'removing') ORDER BY t.id LIMIT 1) AS transfer,
                  (SELECT b.id FROM bulk_jobs b
                   WHERE $1 IN (b.media_library_id, b.target_media_library_id)
                     AND b.state IN ('surveying', 'planned', 'executing')
                   ORDER BY b.id LIMIT 1) AS bulk_job,
                  (SELECT s.id FROM rip_sessions s
                   WHERE s.media_library_id = $1 AND s.state = 'ripping' LIMIT 1) AS rip_session,
                  (SELECT j.id FROM jobs j
                   WHERE $1 IN (j.media_library_id, j.source_media_library_id)
                     AND j.state = 'running' ORDER BY j.id LIMIT 1) AS job"#,
        library_id,
    )
    .fetch_one(tx)
    .await?;
    Ok(if let Some(id) = row.transfer {
        Some(format!(
            "Transfer {id} into it or out of it hasn't ended: stop it, or wait for it"
        ))
    } else if let Some(id) = row.bulk_job {
        Some(format!(
            "Bulk job {id} hasn't ended: stop it, or wait for it"
        ))
    } else if let Some(id) = row.rip_session {
        Some(format!("a disc is being ripped into it (Rip session {id})"))
    } else {
        row.job.map(|id| format!("Job {id} is running"))
    })
}
