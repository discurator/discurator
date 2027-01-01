//! Restoring a source library's files from its Mirror (#1178, ADR 0021): the
//! only way files ever go back, and only when an Administrator asks.
//!
//! - **What** ([`super::restorable`] lists it): a Holding the source has no
//!   longer, whose files are in the Mirror's trash or were kept at their
//!   places; or the files of one it has that a verify or a Scan found damaged
//!   or missing.
//! - **How**: a bulk job ([`create`]) from the Mirror to its source, with the
//!   dry run and the page every bulk job has. Each item is planned
//!   ([`plan_item`]) from the rows, and made into a Transfer when executed
//!   ([`execute`]), planned anew and refused if anything came out otherwise.
//!   [`crate::transfers::restore`] carries it out, checking each file by its
//!   hash.
//! - **Where**: a Holding that is gone gets its old folder back if that is
//!   free, else the next number's free there ([`place`]), and its files' Tracks
//!   and Rips. A damaged file goes to its own place.
//! - **What isn't restored.** Nothing whose Release was deleted: undoing that
//!   makes the Release again with its id, which a Removed Holding still names.
//!   Nothing the server isn't sure of: a file the Mirror itself has damaged,
//!   or one of the source's that the server doesn't know the content of. One
//!   edited outside Discurator, whose audio is the same, only by name.
//! - **The Mirror's own copy stays** where it is until the restore is done, and
//!   its trash isn't emptied of it (`media_libraries::trash`). Then it is in
//!   step again without copying anything: what it kept is the source's
//!   new Holding's from the moment the Transfer succeeds ([`given_back`]), and
//!   what is in its trash is moved out of there ([`from_trash`]).

use std::collections::{HashMap, HashSet};

use discurator_protocol::{FEATURE_MIRRORS, FileHashes, jobs::TRASH_FOLDER};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use super::{
    compare::{Difference, File, FileChange, Subject},
    follows_none, forget_empty,
};
use crate::{
    AppState,
    bulk::{self, BulkAction, BulkJob, ItemPlan, PathMove, SkippedFile},
    error::ApiError,
    events::LiveEvent,
    holdings::{self, FileVerification, LibraryFileKind, lock_library},
    media_libraries::{self, MediaLibrary, sanitise},
    releases, transfers,
};

/// The most numbers tried for a folder that is taken.
const NUMBER_MAX: u32 = 1000;

/// One thing to restore: exactly one of the two ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreItem {
    /// A Holding the Mirror had, and has forgotten: a restorable's
    /// `removed_holding_id`.
    #[serde(default)]
    pub removed_holding_id: Option<i64>,
    /// A Holding the Mirror keeps though the source has it no longer, or one
    /// of the source's with damaged or missing files: a restorable's
    /// `holding_id`.
    #[serde(default)]
    pub holding_id: Option<i64>,
    /// Of a Holding with damaged or missing files, only these, by path. A
    /// file edited outside Discurator (its audio is the same) is restored
    /// only when it is here. Left out or empty: every damaged or missing file
    /// but those.
    #[serde(default)]
    pub files: Vec<String>,
}

/// What to restore, in order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreInput {
    pub items: Vec<RestoreItem>,
}

/// Why something isn't restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refused {
    pub why: String,
    /// The Change set that deleted its Release, to undo first.
    pub undo_change_set_id: Option<i64>,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self {
            why,
            undo_change_set_id: None,
        }
    }
}

impl From<&str> for Refused {
    fn from(why: &str) -> Self {
        why.to_owned().into()
    }
}

/// One file to put back, with what the source's row of it will say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Restored {
    /// Relative to the Mirror's root: maybe in its trash.
    pub from: String,
    /// Relative to the source's.
    pub to: String,
    pub kind: LibraryFileKind,
    pub track_id: Option<i64>,
    pub rip_id: Option<i64>,
    pub size: i64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<String>,
    pub embedded_cover: Option<String>,
    pub tags_sha256: Option<String>,
    /// What was found at `to` instead, which goes to the source's trash.
    pub replaces: Option<String>,
    /// Its row, while it is in the Mirror's trash.
    pub trashed_file_id: Option<i64>,
}

/// What restoring one item does, as things are now.
#[derive(Debug, Clone)]
pub(crate) struct Plan {
    pub release_id: i64,
    /// The Mirror's folder for it, and the source's.
    pub old_folder: String,
    pub new_folder: String,
    pub number: i32,
    pub files: Vec<Restored>,
    pub skipped: Vec<SkippedFile>,
    /// The source's Holding whose files are repaired; `None` when one is made.
    pub into: Option<i64>,
    /// The Mirror's Holding the files are of; `None` for a Removed Holding.
    pub own: Option<i64>,
    pub removed: Option<Removed>,
}

/// The Removed Holding a plan is of.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Removed {
    pub id: i64,
    /// Its files are at their places still, so it becomes a Holding of the
    /// Mirror's again first, as one that is kept.
    pub in_place: bool,
}

impl Plan {
    fn item_plan(self) -> ItemPlan {
        ItemPlan {
            number: Some(self.number as u32),
            old_folder: self.old_folder,
            new_folder: self.new_folder,
            bytes: self.files.iter().map(|file| file.size).sum(),
            hashes: self.files.iter().map(|file| file.sha256.clone()).collect(),
            replaced: self
                .files
                .iter()
                .filter(|file| file.replaces.is_some())
                .map(|file| file.to.clone())
                .collect(),
            moves: self
                .files
                .into_iter()
                .map(|file| PathMove {
                    from: file.from,
                    to: file.to,
                })
                .collect(),
            skipped: self.skipped,
            ..ItemPlan::default()
        }
    }

    /// Whether it does what `shown` says: puts the same files at the same
    /// places. (Where the Mirror has them may have changed: from its trash or
    /// not, they are the same.)
    fn is(&self, shown: &ItemPlan) -> bool {
        let now = self.clone().item_plan();
        let to = |plan: &ItemPlan| -> Vec<String> {
            plan.moves.iter().map(|step| step.to.clone()).collect()
        };
        now.new_folder == shown.new_folder
            && to(&now) == to(shown)
            && now.hashes == shown.hashes
            && now.replaced == shown.replaced
    }
}

/// Plan restoring `input` from the Mirror `library_id`, as a bulk job of its
/// own: a dry run, which `bulk::execute` carries out. `NotFound` without the
/// library; `Conflict` for one that follows none; 400 for nothing to restore,
/// too much, or what isn't the Mirror's; 422 when either library's Agent
/// can't.
pub async fn create(
    state: &AppState,
    library_id: i64,
    input: &RestoreInput,
    created_by: i64,
) -> Result<BulkJob, ApiError> {
    let library = media_libraries::get(&state.db, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let Some(follows) = &library.follows else {
        return Err(follows_none(&mut *state.db.acquire().await?, library_id).await?);
    };
    if follows.kind != super::FollowingKind::Mirror {
        return Err(ApiError::Conflict(format!(
            "\"{}\" isn't a Mirror: its files aren't its source's",
            library.name
        )));
    }
    let source = media_libraries::get(&state.db, follows.source_media_library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if input.items.is_empty() {
        return Err(ApiError::BadRequest(
            "a restore needs at least one item".to_owned(),
        ));
    }
    if input.items.len() > bulk::HOLDINGS_MAX {
        return Err(ApiError::BadRequest(format!(
            "a restore can have at most {} items, not {}",
            bulk::HOLDINGS_MAX,
            input.items.len()
        )));
    }
    let mut seen = HashSet::new();
    let (mut removed, mut held) = (Vec::new(), Vec::new());
    for item in &input.items {
        let id = match (item.removed_holding_id, item.holding_id) {
            (Some(id), None) if item.files.is_empty() => {
                removed.push(id);
                (true, id)
            }
            (Some(_), None) => {
                return Err(ApiError::BadRequest(
                    "a Holding the source has no longer is restored whole: don't pick files of it"
                        .to_owned(),
                ));
            }
            (None, Some(id)) => {
                held.push(id);
                (false, id)
            }
            _ => {
                return Err(ApiError::BadRequest(
                    "each item is either a Removed Holding or a Holding".to_owned(),
                ));
            }
        };
        if !seen.insert(id) {
            return Err(ApiError::BadRequest(format!(
                "{} {} is there twice",
                if id.0 { "Removed Holding" } else { "Holding" },
                id.1
            )));
        }
    }
    let mut tx = state.db.begin().await?;
    if let Err(why) = able(state, &mut tx, &library, &source).await? {
        return Err(ApiError::Unprocessable(why));
    }
    let folders: HashMap<(bool, i64), String> = sqlx::query!(
        r#"SELECT true AS "removed!", id AS "id!", folder AS "folder!" FROM removed_holdings
           WHERE media_library_id = $1 AND id = ANY($3)
           UNION ALL
           SELECT false, id, folder FROM holdings
           WHERE media_library_id IN ($1, $2) AND id = ANY($4)"#,
        library.id,
        source.id,
        &removed,
        &held,
    )
    .fetch_all(&mut *tx)
    .await?
    .into_iter()
    .map(|row| ((row.removed, row.id), row.folder))
    .collect();
    let bulk_id = sqlx::query_scalar!(
        "INSERT INTO bulk_jobs (media_library_id, action, created_by, target_media_library_id)
         VALUES ($1, $2, $3, $4) RETURNING id",
        library.id,
        BulkAction::Restore as BulkAction,
        created_by,
        source.id,
    )
    .fetch_one(&mut *tx)
    .await?;
    for (position, item) in input.items.iter().enumerate() {
        let folder = match (item.removed_holding_id, item.holding_id) {
            (Some(id), _) => folders.get(&(true, id)).ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "\"{}\" has nothing of a Removed Holding {id}",
                    library.name
                ))
            })?,
            (_, id) => {
                let id = id.unwrap_or_default();
                folders.get(&(false, id)).ok_or_else(|| {
                    ApiError::BadRequest(format!(
                        "there is no Holding {id} in \"{}\" or \"{}\"",
                        library.name, source.name
                    ))
                })?
            }
        };
        sqlx::query!(
            "INSERT INTO bulk_job_items (bulk_job_id, position, holding_id, removed_holding_id,
                                         restore_files, folder, state)
             VALUES ($1, $2, $3, $4, $5, $6, 'surveying')",
            bulk_id,
            position as i32,
            item.holding_id,
            item.removed_holding_id,
            (!item.files.is_empty()).then_some(item.files.as_slice()),
            folder,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    tracing::info!(
        bulk_job = bulk_id,
        library = library.id,
        source = source.id,
        items = input.items.len(),
        user = created_by,
        "planning a restore from a Mirror"
    );
    bulk::spawn_planning(state, bulk_id);
    bulk::publish(state, bulk_id, library.id);
    bulk::get(&state.db, bulk_id)
        .await?
        .ok_or(ApiError::NotFound)
}

/// Whether files can go from the Mirror `library` to `source` at all, or why
/// not.
async fn able(
    state: &AppState,
    db: &mut PgConnection,
    library: &MediaLibrary,
    source: &MediaLibrary,
) -> sqlx::Result<Result<(), String>> {
    // It may have taken over since it was planned ([`super::taking_over`]).
    if library
        .follows
        .as_ref()
        .is_none_or(|follows| follows.source_media_library_id != source.id)
    {
        return Ok(Err(format!(
            "\"{}\" follows \"{}\" no longer",
            library.name, source.name
        )));
    }
    for library in [library, source] {
        if !library.root_allowed {
            return Ok(Err(format!(
                "\"{}\"'s Agent doesn't allow its root, {}",
                library.name, library.root_path
            )));
        }
    }
    if library.agent_id != source.agent_id && !state.transfer_spool.available() {
        return Ok(Err(
            "the Media libraries are on two Agents, and the server has no data directory to relay \
             files between them through (DISCURATOR_DATA_DIR)"
                .to_owned(),
        ));
    }
    let outdated = sqlx::query_scalar!(
        "SELECT name FROM agents WHERE id = $1 AND NOT $2 = ANY (features)",
        source.agent_id,
        FEATURE_MIRRORS,
    )
    .fetch_optional(db)
    .await?;
    Ok(match outdated {
        Some(name) => Err(format!(
            "the Agent \"{name}\" of \"{}\" is too old to put files back safely: upgrade it",
            source.name
        )),
        None => Ok(()),
    })
}

/// Which item of a restore, as its row says.
struct Asked {
    bulk_id: i64,
    position: i32,
    removed_holding_id: Option<i64>,
    holding_id: Option<i64>,
    files: Option<Vec<String>>,
}

async fn asked(db: &mut PgConnection, bulk_id: i64, position: i32) -> sqlx::Result<Asked> {
    let row = sqlx::query!(
        "SELECT removed_holding_id, holding_id, restore_files FROM bulk_job_items
         WHERE bulk_job_id = $1 AND position = $2",
        bulk_id,
        position,
    )
    .fetch_one(db)
    .await?;
    Ok(Asked {
        bulk_id,
        position,
        removed_holding_id: row.removed_holding_id,
        holding_id: row.holding_id,
        files: row.restore_files,
    })
}

/// Plan the item at `position` of the restore `bulk_id`, from the Mirror
/// `library` to `source`: the dry run, which changes nothing.
pub(crate) async fn plan_item(
    db: &PgPool,
    (library, source): (&MediaLibrary, &MediaLibrary),
    (bulk_id, position): (i64, i32),
) -> Result<Result<ItemPlan, Refused>, ApiError> {
    let mut tx = db.begin().await?;
    let asked = asked(&mut tx, bulk_id, position).await?;
    let planned = plan(&mut tx, library, source, &asked).await?;
    Ok(planned.map(Plan::item_plan))
}

/// Carry out the item at `position` of the restore `bulk_id`, if it still is
/// what its dry run, `shown`, says: the Transfer it is made into. What it
/// takes from the Mirror is kept from then on, whatever becomes of it.
pub(crate) async fn execute(
    state: &AppState,
    (library, source): (&MediaLibrary, &MediaLibrary),
    (bulk_id, position): (i64, i32),
    shown: &ItemPlan,
    created_by: Option<i64>,
) -> Result<Result<i64, Refused>, ApiError> {
    let mut tx = state.db.begin().await?;
    for id in [library.id.min(source.id), library.id.max(source.id)] {
        lock_library(&mut tx, id).await?;
    }
    // One restored a moment ago is the source's again.
    given_back(&mut tx, library.id).await?;
    let mut now = Vec::new();
    for id in [library.id, source.id] {
        let Some(library) = media_libraries::get_locked(&mut tx, id).await? else {
            return Ok(Err("one of the two Media libraries is gone".into()));
        };
        now.push(library);
    }
    let (library, source) = (&now[0], &now[1]);
    if let Err(why) = able(state, &mut tx, library, source).await? {
        return Ok(Err(why.into()));
    }
    let asked = asked(&mut tx, bulk_id, position).await?;
    let mut plan = match plan(&mut tx, library, source, &asked).await? {
        Ok(plan) => plan,
        Err(refused) => return Ok(Err(refused)),
    };
    if !plan.is(shown) {
        return Ok(Err(
            "it changed since the dry run (its files, or where they go): plan it again".into(),
        ));
    }
    if let Some(removed) = plan.removed.filter(|removed| removed.in_place) {
        plan.own = Some(remember(&mut tx, removed.id).await?);
        plan.removed = None;
    }
    let (transfer_id, holding_id) =
        match transfers::restore::start(&mut tx, library, source, &plan, created_by, bulk_id).await
        {
            Ok(started) => started,
            Err(ApiError::Conflict(why) | ApiError::Unprocessable(why)) => {
                return Ok(Err(why.into()));
            }
            Err(error) => return Err(error),
        };
    if let Some(removed) = plan.removed {
        sqlx::query!(
            "UPDATE removed_holdings SET restored_holding_id = $2 WHERE id = $1",
            removed.id,
            holding_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    if let (Some(own), None) = (plan.own, plan.into) {
        // It doesn't go while it is all there is, and nobody has to answer
        // for it any longer.
        sqlx::query!(
            "UPDATE holdings SET removal = 'keep', updated_at = now()
             WHERE id = $1 AND removal IS DISTINCT FROM 'keep'",
            own
        )
        .execute(&mut *tx)
        .await?;
    }
    // Together with the Transfer, so that a restart between the two doesn't
    // find one that isn't the item's.
    sqlx::query!(
        "UPDATE bulk_job_items SET state = 'transfer', transfer_id = $3
         WHERE bulk_job_id = $1 AND position = $2",
        bulk_id,
        position,
        transfer_id,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    for library_id in [library.id, source.id] {
        state.events.publish(LiveEvent::HoldingsChanged {
            release_id: plan.release_id,
            media_library_id: library_id,
        });
    }
    Ok(Ok(transfer_id))
}

async fn plan(
    tx: &mut PgConnection,
    library: &MediaLibrary,
    source: &MediaLibrary,
    asked: &Asked,
) -> Result<Result<Plan, Refused>, ApiError> {
    if let Some(removed) = asked.removed_holding_id {
        return plan_removed(tx, library, source, asked, removed).await;
    }
    let Some(holding_id) = asked.holding_id else {
        return Ok(Err(
            "it is gone: its files aren't in the Mirror any longer".into()
        ));
    };
    let of = sqlx::query_scalar!(
        "SELECT media_library_id FROM holdings WHERE id = $1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    if of == Some(source.id) {
        plan_damaged(tx, library, holding_id, asked.files.as_deref()).await
    } else if of == Some(library.id) {
        plan_kept(tx, source, asked, holding_id).await
    } else {
        Ok(Err("the Holding is gone".into()))
    }
}

/// Whether the Release `release_id` is there; if not, why nothing of it is
/// restored, and what to undo.
async fn release_there(
    tx: &mut PgConnection,
    release_id: i64,
) -> sqlx::Result<Result<(), Refused>> {
    let there = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM releases WHERE id = $1) AS "there!""#,
        release_id
    )
    .fetch_one(&mut *tx)
    .await?;
    if there {
        return Ok(Ok(()));
    }
    let undo = deleted_by(tx, &[release_id]).await?.remove(&release_id);
    Ok(Err(deleted(undo)))
}

/// Why nothing of a deleted Release is restored, given the Change set that
/// deleted it.
pub(super) fn deleted(undo_change_set_id: Option<i64>) -> Refused {
    Refused {
        why: match undo_change_set_id {
            Some(id) => format!("its Release was deleted: undo that first (Change set {id})"),
            None => "its Release was deleted, and the edit history doesn't say when".to_owned(),
        },
        undo_change_set_id,
    }
}

/// The Change set that deleted each of the Releases `ids`, that are gone.
pub(super) async fn deleted_by(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, i64>> {
    let rows = sqlx::query!(
        r#"SELECT DISTINCT ON (c.object_id) c.object_id, c.change_set_id FROM changes c
           WHERE c.object = 'release' AND c.action = 'deleted' AND c.object_id = ANY($1)
             AND NOT EXISTS (SELECT 1 FROM releases r WHERE r.id = c.object_id)
           ORDER BY c.object_id, c.id DESC"#,
        ids
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.object_id, row.change_set_id))
        .collect())
}

/// The restore that hasn't ended, or failed and wasn't cancelled, that puts
/// files in the Holding `target` or takes them from the Mirror's `own`: why
/// there can't be another.
async fn under_way(
    tx: &mut PgConnection,
    target: Option<i64>,
    own: Option<i64>,
) -> sqlx::Result<Option<String>> {
    let found = sqlx::query!(
        r#"SELECT id, state = 'failed' AS "failed!" FROM transfers
           WHERE kind = 'restore' AND state IN ('copying', 'failed')
             AND (target_holding_id = $1 OR holding_id = $2)
           ORDER BY id LIMIT 1"#,
        target,
        own,
    )
    .fetch_optional(tx)
    .await?;
    Ok(found.map(|row| {
        if row.failed {
            format!(
                "Transfer {} was restoring it and failed: retry that, or stop it first",
                row.id
            )
        } else {
            format!("Transfer {} is restoring it already", row.id)
        }
    }))
}

/// A Holding the Mirror has forgotten: from its trash, or from where its
/// files still are.
async fn plan_removed(
    tx: &mut PgConnection,
    library: &MediaLibrary,
    source: &MediaLibrary,
    asked: &Asked,
    id: i64,
) -> Result<Result<Plan, Refused>, ApiError> {
    let Some(removed) = sqlx::query!(
        "SELECT release_id, folder, number, restored_holding_id FROM removed_holdings
         WHERE id = $1 AND media_library_id = $2",
        id,
        library.id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Err(
            "it is gone: its files aren't in the Mirror's trash any longer".into(),
        ));
    };
    if let Some(restored) = removed.restored_holding_id {
        if let Some(why) = under_way(tx, Some(restored), None).await? {
            return Ok(Err(why.into()));
        }
        let cancelled = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM transfers
                              WHERE kind = 'restore' AND target_holding_id = $1
                                AND state = 'cancelled') AS "cancelled!""#,
            restored
        )
        .fetch_one(&mut *tx)
        .await?;
        return Ok(Err(if cancelled {
            format!(
                "what a stopped restore of it put back, Holding {restored}, is being removed: \
                 try again once that is gone"
            )
            .into()
        } else {
            "it is restored already".into()
        }));
    }
    if let Err(refused) = release_there(tx, removed.release_id).await? {
        return Ok(Err(refused));
    }
    let rows = sqlx::query!(
        r#"SELECT f.path, t.path AS "trashed?", t.folder AS "trash_folder?", f.trashed_file_id,
                  f.kind AS "kind: LibraryFileKind",
                  (SELECT id FROM tracks WHERE id = f.track_id) AS track_id,
                  (SELECT id FROM rips WHERE id = f.rip_id) AS rip_id,
                  f.size, f.sha256, f.audio_sha256, f.audio_format, f.embedded_cover,
                  f.tags_sha256, f.damaged
           FROM removed_holding_files f LEFT JOIN trashed_files t ON t.id = f.trashed_file_id
           WHERE f.removed_holding_id = $1 ORDER BY f.path"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let in_place = rows.iter().filter(|row| row.trashed.is_none()).count();
    if in_place > 0 {
        let paths: Vec<String> = rows.iter().map(|row| row.path.clone()).collect();
        let going = in_place < rows.len()
            || sqlx::query_scalar!(
                r#"SELECT EXISTS (
                       SELECT 1 FROM following_job_files f JOIN jobs j ON j.id = f.job_id
                       WHERE j.media_library_id = $1 AND f.path = ANY($2)
                         AND (j.cut_off OR j.state IN ('planned', 'queued', 'running')))
                       AS "going!""#,
                library.id,
                &paths,
            )
            .fetch_one(&mut *tx)
            .await?;
        if going {
            return Ok(Err(
                "its files are on their way to the Mirror's trash: try again once they are there"
                    .into(),
            ));
        }
        // It becomes a Holding there again.
        let taken = holdings::occupant(tx, library.id, &removed.folder, None)
            .await?
            .is_some()
            || sqlx::query_scalar!(
                r#"SELECT EXISTS (SELECT 1 FROM library_files
                                  WHERE media_library_id = $1 AND path = ANY($2)) AS "taken!""#,
                library.id,
                &paths,
            )
            .fetch_one(&mut *tx)
            .await?;
        if taken {
            return Ok(Err(format!(
                "\"{}\" has another Holding in {} now",
                library.name, removed.folder
            )
            .into()));
        }
    }
    let folders: Vec<String> = rows
        .iter()
        .filter_map(|row| row.trash_folder.as_ref())
        .map(|folder| format!("{}/{folder}", library.root_path.trim_end_matches('/')))
        .collect();
    if let Some(job_id) = sqlx::query_scalar!(
        "SELECT j.id FROM jobs j
         WHERE j.media_library_id = $1 AND j.kind = 'empty_trash'
           AND j.state IN ('planned', 'queued', 'running')
           AND EXISTS (SELECT 1 FROM jsonb_array_elements(j.operations) o
                       WHERE o ->> 'path' = ANY($2))
         ORDER BY j.id LIMIT 1",
        library.id,
        &folders,
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Ok(Err(format!(
            "Job {job_id} removes it from the Mirror's trash: stop that first"
        )
        .into()));
    }
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for row in rows {
        if row.damaged {
            skipped.push(SkippedFile {
                path: row.path,
                why: OWN_DAMAGED.to_owned(),
            });
            continue;
        }
        files.push(Restored {
            from: row.trashed.unwrap_or_else(|| row.path.clone()),
            to: row.path,
            kind: row.kind,
            track_id: row.track_id,
            rip_id: row.rip_id,
            size: row.size,
            sha256: row.sha256,
            audio_sha256: row.audio_sha256,
            audio_format: row.audio_format,
            embedded_cover: row.embedded_cover,
            tags_sha256: row.tags_sha256,
            replaces: None,
            trashed_file_id: row.trashed_file_id,
        });
    }
    let plan = Plan {
        release_id: removed.release_id,
        new_folder: removed.folder.clone(),
        old_folder: removed.folder,
        number: removed.number,
        files,
        skipped,
        into: None,
        own: None,
        removed: Some(Removed {
            id,
            in_place: in_place > 0,
        }),
    };
    place(tx, source, asked, plan).await
}

/// Why a file isn't restored that a verify of the Mirror found otherwise than
/// recorded.
const OWN_DAMAGED: &str = "the Mirror's own copy isn't as it should be";

/// A Holding the Mirror still has, and its source no longer: from its place.
async fn plan_kept(
    tx: &mut PgConnection,
    source: &MediaLibrary,
    asked: &Asked,
    own: i64,
) -> Result<Result<Plan, Refused>, ApiError> {
    if asked.files.is_some() {
        return Ok(Err(
            "a Holding the source has no longer is restored whole, not by file".into(),
        ));
    }
    let holding = sqlx::query!(
        r#"SELECT h.release_id, h.folder, h.number, s.id AS "source_id?"
           FROM holdings h
           LEFT JOIN holdings s ON s.id = h.source_holding_id AND s.media_library_id = $2
           WHERE h.id = $1"#,
        own,
        source.id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(why) = under_way(tx, None, Some(own)).await? {
        return Ok(Err(why.into()));
    }
    if let Some(source_id) = holding.source_id {
        return Ok(Err(format!(
            "\"{}\" has it, as Holding {source_id}: restore the damaged files of that one",
            source.name
        )
        .into()));
    }
    if let Some(why) = at_work(tx, own).await? {
        return Ok(Err(why.into()));
    }
    let rows = sqlx::query!(
        r#"SELECT path, kind AS "kind: LibraryFileKind", track_id, rip_id, size, sha256,
                  audio_sha256, audio_format, embedded_cover, tags_sha256,
                  coalesce(verification <> 'intact', false) AS "damaged!"
           FROM library_files WHERE holding_id = $1 ORDER BY path"#,
        own
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for row in rows {
        if row.damaged {
            skipped.push(SkippedFile {
                path: row.path,
                why: OWN_DAMAGED.to_owned(),
            });
            continue;
        }
        files.push(Restored {
            from: row.path.clone(),
            to: row.path,
            kind: row.kind,
            track_id: row.track_id,
            rip_id: row.rip_id,
            size: row.size,
            sha256: row.sha256,
            audio_sha256: row.audio_sha256,
            audio_format: row.audio_format,
            embedded_cover: row.embedded_cover,
            tags_sha256: row.tags_sha256,
            replaces: None,
            trashed_file_id: None,
        });
    }
    let plan = Plan {
        release_id: holding.release_id,
        new_folder: holding.folder.clone(),
        old_folder: holding.folder,
        number: holding.number,
        files,
        skipped,
        into: None,
        own: Some(own),
        removed: None,
    };
    place(tx, source, asked, plan).await
}

/// The job on the Holding `holding_id`'s files that hasn't ended, but one that
/// only reads them.
async fn at_work(tx: &mut PgConnection, holding_id: i64) -> sqlx::Result<Option<String>> {
    let job_id = sqlx::query_scalar!(
        "SELECT hj.job_id FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
         WHERE hj.holding_id = $1 AND j.kind <> 'holding_verify'
           AND (j.cut_off OR j.state IN ('planned', 'queued', 'running'))
         ORDER BY hj.job_id LIMIT 1",
        holding_id
    )
    .fetch_optional(tx)
    .await?;
    Ok(job_id
        .map(|job_id| format!("Job {job_id} on its files hasn't ended: plan it again once it has")))
}

/// The files of the source's Holding `holding_id` that were found damaged or
/// missing, from the Mirror `library`'s copies: all but those edited outside
/// Discurator, or only the ones `named`.
async fn plan_damaged(
    tx: &mut PgConnection,
    library: &MediaLibrary,
    holding_id: i64,
    named: Option<&[String]>,
) -> Result<Result<Plan, Refused>, ApiError> {
    let holding = sqlx::query!(
        "SELECT h.release_id, h.folder, h.number,
                (SELECT m.id FROM holdings m
                 WHERE m.source_holding_id = h.id AND m.media_library_id = $2) AS own
         FROM holdings h WHERE h.id = $1",
        holding_id,
        library.id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if let Some(why) = under_way(tx, Some(holding_id), None).await? {
        return Ok(Err(why.into()));
    }
    if let Some(job_id) = holdings::pending_job(tx, holding_id).await? {
        return Ok(Err(format!(
            "Job {job_id} on its files hasn't ended: plan it again once it has"
        )
        .into()));
    }
    if let Some(transfer_id) = sqlx::query_scalar!(
        "SELECT id FROM transfers
         WHERE (holding_id = $1 OR target_holding_id = $1 OR old_holding_id = $1)
           AND state IN ('copying', 'removing') ORDER BY id LIMIT 1",
        holding_id
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Ok(Err(format!(
            "Transfer {transfer_id} of it hasn't ended: plan it again once it has"
        )
        .into()));
    }
    let Some(own) = holding.own else {
        return Ok(Err(format!("\"{}\" hasn't got it", library.name).into()));
    };
    if let Some(why) = at_work(tx, own).await? {
        return Ok(Err(why.into()));
    }
    let rows = sqlx::query!(
        r#"SELECT s.path, s.kind AS "kind: LibraryFileKind", s.track_id, s.rip_id, s.size,
                  s.sha256, s.audio_sha256, s.audio_format, s.embedded_cover,
                  coalesce(m.tags_sha256, s.tags_sha256) AS tags_sha256, s.found_sha256,
                  s.verification AS "verification!: FileVerification", m.path AS "from?"
           FROM library_files s
           LEFT JOIN LATERAL (
               SELECT path, tags_sha256 FROM library_files m
               WHERE m.holding_id = $2 AND m.sha256 = s.sha256
                 AND coalesce(m.verification = 'intact', true)
               ORDER BY m.path = s.path DESC, m.path LIMIT 1) m ON true
           WHERE s.holding_id = $1 AND s.verification <> 'intact' ORDER BY s.path"#,
        holding_id,
        own,
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    for path in named.unwrap_or_default() {
        if !rows.iter().any(|row| row.path == *path) {
            skipped.push(SkippedFile {
                path: path.clone(),
                why: "it isn't one of its files found damaged or missing".to_owned(),
            });
        }
    }
    for row in rows {
        if named.is_some_and(|named| !named.contains(&row.path)) {
            continue;
        }
        let why = damage(&Damage {
            found: row.verification,
            known: row.found_sha256.is_some(),
            audio: row.audio_sha256.is_some(),
            copied: row.from.is_some(),
            named: named.is_some(),
        });
        match (why, row.from) {
            (None, Some(from)) => files.push(Restored {
                from,
                to: row.path,
                kind: row.kind,
                track_id: row.track_id,
                rip_id: row.rip_id,
                size: row.size,
                sha256: row.sha256,
                audio_sha256: row.audio_sha256,
                audio_format: row.audio_format,
                embedded_cover: row.embedded_cover,
                tags_sha256: row.tags_sha256,
                replaces: row.found_sha256,
                trashed_file_id: None,
            }),
            (why, _) => skipped.push(SkippedFile {
                path: row.path,
                why: why.unwrap_or(NOT_COPIED).to_owned(),
            }),
        }
    }
    let plan = Plan {
        release_id: holding.release_id,
        old_folder: holding.folder.clone(),
        new_folder: holding.folder,
        number: holding.number,
        files,
        skipped,
        into: Some(holding_id),
        own: Some(own),
        removed: None,
    };
    Ok(some(plan))
}

/// How a file of the source's was found, for [`damage`].
pub(super) struct Damage {
    pub found: FileVerification,
    /// Whether the server knows the hash of what was found.
    pub known: bool,
    /// Whether it has audio with a hash of its own.
    pub audio: bool,
    /// Whether the Mirror has it as it was.
    pub copied: bool,
    /// Whether it was picked by name.
    pub named: bool,
}

const NOT_COPIED: &str = "the Mirror hasn't got it as it was";

/// Whether a file was edited rather than damaged, as far as anyone can tell:
/// it is there, with the same audio or none to compare. Restored only by name.
pub(super) fn edited(found: FileVerification) -> bool {
    found == FileVerification::Changed
}

/// Why a file found as `of` says isn't restored; `None` when it is.
pub(super) fn damage(of: &Damage) -> Option<&'static str> {
    if !of.copied {
        Some(NOT_COPIED)
    } else if of.found != FileVerification::Missing && !of.known {
        Some("what is there now isn't known: verify the Holding first")
    } else if edited(of.found) && !of.named {
        Some(if of.audio {
            "it was edited outside Discurator (its audio is the same): pick it by name to \
             replace it"
        } else {
            "it was changed outside Discurator: pick it by name to replace it"
        })
    } else {
        None
    }
}

/// `plan`, unless it does nothing.
fn some(plan: Plan) -> Result<Plan, Refused> {
    if !plan.files.is_empty() {
        return Ok(plan);
    }
    Err(match plan.skipped.as_slice() {
        [] => "none of its files is damaged or missing".to_owned(),
        [one] => format!("{}: {}", one.path, one.why),
        [one, rest @ ..] => format!(
            "none of its files can be restored. {}: {}{}",
            one.path,
            one.why,
            if rest.iter().all(|other| other.why == one.why) {
                format!(" (and {} more)", rest.len())
            } else {
                format!("; {} more for other reasons", rest.len())
            }
        ),
    }
    .into())
}

/// Give `plan`, of a Holding that is gone from `source`, its place there: its
/// old folder if no Holding or other file has that, else the lowest number's
/// that is free.
async fn place(
    tx: &mut PgConnection,
    source: &MediaLibrary,
    asked: &Asked,
    plan: Plan,
) -> Result<Result<Plan, Refused>, ApiError> {
    let mut plan = match some(plan) {
        Ok(plan) => plan,
        Err(refused) => return Ok(Err(refused)),
    };
    let to: Vec<String> = plan.files.iter().map(|file| file.to.clone()).collect();
    if free(tx, source.id, asked, &plan.old_folder, &to).await? {
        return Ok(Ok(plan));
    }
    let below = format!("{}/", plan.old_folder);
    let Some(inside) = to
        .iter()
        .map(|path| path.strip_prefix(&below).map(str::to_owned))
        .collect::<Option<Vec<String>>>()
    else {
        return Ok(Err(format!(
            "{} is taken in \"{}\" by now, and not all of its files were in that folder: move \
             what is there first",
            plan.old_folder, source.name
        )
        .into()));
    };
    let Some(release) = releases::load(tx, plan.release_id).await? else {
        return Ok(Err(deleted(None)));
    };
    // By the library's pattern if that is what named the old one, else as
    // the old one with a number.
    let naming = source.naming()?;
    let named = |number: u32| {
        naming
            .render(
                &release,
                &source.path_variants,
                std::num::NonZeroU32::new(number),
            )
            .folder
    };
    let by_pattern = named(plan.number as u32) == plan.old_folder;
    let base = plan
        .old_folder
        .strip_suffix(&format!(" [{}]", plan.number))
        .unwrap_or(&plan.old_folder)
        .to_owned();
    for number in 1..=NUMBER_MAX {
        let folder = if by_pattern {
            named(number)
        } else if number == 1 {
            base.clone()
        } else {
            numbered(&base, number)
        };
        let to: Vec<String> = inside
            .iter()
            .map(|path| format!("{folder}/{path}"))
            .collect();
        if folder != plan.old_folder && free(tx, source.id, asked, &folder, &to).await? {
            for (file, to) in plan.files.iter_mut().zip(to) {
                file.to = to;
            }
            plan.new_folder = folder;
            plan.number = number as i32;
            return Ok(Ok(plan));
        }
    }
    Ok(Err(format!(
        "every folder like {} up to number {NUMBER_MAX} is taken in \"{}\"",
        plan.old_folder, source.name
    )
    .into()))
}

/// The folder `base` with ` [number]` after its last level, which is cut only
/// if it would be too long for a name.
fn numbered(base: &str, number: u32) -> String {
    let suffix = format!(" [{number}]");
    let (above, last) = match base.rsplit_once('/') {
        Some((above, last)) => (format!("{above}/"), last),
        None => (String::new(), base),
    };
    if last.len() + suffix.len() <= sanitise::MAX_COMPONENT_BYTES {
        format!("{above}{last}{suffix}")
    } else {
        format!(
            "{above}{}",
            sanitise::component_with_suffix(last, &suffix, "")
        )
    }
}

/// Whether a Holding can have `folder` in the library `library_id`, with files
/// at `paths`: no other has it, or one in or around it, nor does an item of the
/// same restore that is still to come.
async fn free(
    tx: &mut PgConnection,
    library_id: i64,
    asked: &Asked,
    folder: &str,
    paths: &[String],
) -> sqlx::Result<bool> {
    if holdings::occupant(tx, library_id, folder, None)
        .await?
        .is_some()
    {
        return Ok(false);
    }
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM library_files
                          WHERE media_library_id = $1 AND path = ANY($2))
               OR EXISTS (SELECT 1 FROM bulk_job_items
                          WHERE bulk_job_id = $3 AND position <> $4 AND state = 'planned'
                            AND (lower(plan->>'new_folder') = lower($5)
                                 OR starts_with(lower($5), lower(plan->>'new_folder') || '/')
                                 OR starts_with(lower(plan->>'new_folder'), lower($5) || '/')))
               AS "taken!""#,
        library_id,
        paths,
        asked.bulk_id,
        asked.position,
        folder,
    )
    .fetch_one(tx)
    .await?;
    Ok(!taken)
}

/// The Removed Holding `id`, whose files are all at their places still, is a
/// Holding of its library again, which an Administrator keeps. In `tx`, which
/// has the library's lock.
async fn remember(tx: &mut PgConnection, id: i64) -> sqlx::Result<i64> {
    let holding_id = sqlx::query_scalar!(
        "INSERT INTO holdings (release_id, media_library_id, number, folder, removal)
         SELECT release_id, media_library_id, number, folder, 'keep'
         FROM removed_holdings WHERE id = $1 RETURNING id",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO library_files (media_library_id, path, holding_id, kind, track_id, rip_id,
                                    size, sha256, audio_sha256, audio_format, embedded_cover,
                                    tags_sha256)
         SELECT r.media_library_id, f.path, $2, f.kind, t.id, p.id, f.size, f.sha256,
                f.audio_sha256, f.audio_format, f.embedded_cover, f.tags_sha256
         FROM removed_holdings r JOIN removed_holding_files f ON f.removed_holding_id = r.id
         LEFT JOIN tracks t ON t.id = f.track_id LEFT JOIN rips p ON p.id = f.rip_id
         WHERE r.id = $1",
        id,
        holding_id,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM removed_holdings WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    Ok(holding_id)
}

/// The Holdings of the library `library_id` that were restored from it are
/// those of the source's made then: their Releases. In `tx`, which has the
/// library's lock.
pub(crate) async fn given_back(tx: &mut PgConnection, library_id: i64) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        "UPDATE holdings h SET source_holding_id = t.target_holding_id, removal = NULL,
                               updated_at = now()
         FROM transfers t, following_libraries f, holdings s
         WHERE h.media_library_id = $1 AND f.media_library_id = $1
           AND t.holding_id = h.id AND t.kind = 'restore' AND t.state = 'succeeded'
           AND NOT t.repairs AND s.id = t.target_holding_id
           AND s.media_library_id = f.source_media_library_id
           AND NOT EXISTS (SELECT 1 FROM holdings o WHERE o.id = h.source_holding_id
                                                      AND o.media_library_id = s.media_library_id)
           AND NOT EXISTS (SELECT 1 FROM holdings o
                           WHERE o.source_holding_id = s.id AND o.media_library_id = $1)
           AND NOT EXISTS (SELECT 1 FROM transfers later
                           WHERE later.holding_id = h.id AND later.kind = 'restore'
                             AND later.state = 'succeeded' AND NOT later.repairs
                             AND later.id > t.id)
         RETURNING h.release_id",
        library_id
    )
    .fetch_all(tx)
    .await
}

/// Have the files missing in `differences` of Holdings that were restored from
/// the library `library_id`'s trash be moved out of there, instead of copied:
/// the very files, by their hash. Not one that failed before: that is copied.
pub(super) async fn from_trash(
    db: &mut PgConnection,
    library_id: i64,
    differences: &mut [Difference],
) -> sqlx::Result<()> {
    let source_of = |difference: &Difference| match difference.subject {
        Subject::New { source } | Subject::Followed { source, .. } => Some(source),
        _ => None,
    };
    let lacking: Vec<i64> = differences
        .iter()
        .filter(|difference| {
            difference
                .files
                .iter()
                .any(|change| matches!(change, FileChange::Missing { .. }))
        })
        .filter_map(source_of)
        .collect();
    if lacking.is_empty() {
        return Ok(());
    }
    let rows = sqlx::query!(
        r#"SELECT r.restored_holding_id AS "source_id!", f.id, t.path,
                  f.kind AS "kind: LibraryFileKind", f.size, f.sha256, f.audio_sha256
           FROM removed_holdings r
           JOIN removed_holding_files f ON f.removed_holding_id = r.id
           JOIN trashed_files t ON t.id = f.trashed_file_id
           WHERE r.media_library_id = $1 AND r.restored_holding_id = ANY($2)
             AND NOT EXISTS (SELECT 1 FROM following_failures w
                             WHERE w.media_library_id = $1 AND w.sha256 = f.sha256)
           ORDER BY f.id"#,
        library_id,
        &lacking,
    )
    .fetch_all(db)
    .await?;
    let mut there: HashMap<(i64, String), Vec<File>> = HashMap::new();
    for row in rows {
        there
            .entry((row.source_id, row.sha256.clone()))
            .or_default()
            .push(File {
                id: row.id,
                path: row.path,
                kind: row.kind,
                size: row.size as u64,
                sha256: row.sha256,
                audio_sha256: row.audio_sha256,
                audio_bytes: None,
                damaged: false,
                // It is the source's, by its hash.
                foreign: false,
            });
    }
    for difference in differences {
        let Some(source_id) = source_of(difference) else {
            continue;
        };
        for change in &mut difference.files {
            let FileChange::Missing { source } = change else {
                continue;
            };
            if let Some(own) = there
                .get_mut(&(source_id, source.sha256.clone()))
                .and_then(Vec::pop)
            {
                *change = FileChange::Elsewhere {
                    source: source.clone(),
                    own,
                };
            }
        }
    }
    Ok(())
}

/// A job of the library `library_id` moved the file at `from` to `to`: if that
/// was one of a Removed Holding's in the trash, it is the Holding
/// `holding_id`'s now, as it was the other's, and out of the trash. Whether it
/// was one.
pub(crate) async fn taken_back(
    tx: &mut PgConnection,
    library_id: i64,
    (from, to): (&str, &str),
    file: Option<&FileHashes>,
    holding_id: Option<i64>,
) -> sqlx::Result<bool> {
    if !from.starts_with(&format!("{TRASH_FOLDER}/")) {
        return Ok(false);
    }
    let Some(was) = sqlx::query!(
        "SELECT f.id, f.removed_holding_id, f.trashed_file_id
         FROM removed_holding_files f JOIN trashed_files t ON t.id = f.trashed_file_id
         WHERE t.media_library_id = $1 AND t.path = $2 LIMIT 1",
        library_id,
        from,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(false);
    };
    // The Agent found nothing at `to`, so a row there is stale.
    sqlx::query!(
        "DELETE FROM library_files WHERE media_library_id = $1 AND path = $2",
        library_id,
        to
    )
    .execute(&mut *tx)
    .await?;
    match holding_id {
        Some(holding_id) => {
            sqlx::query!(
                "INSERT INTO library_files
                     (media_library_id, path, holding_id, kind, track_id, rip_id, size, sha256,
                      audio_sha256, audio_format, embedded_cover, tags_sha256)
                 SELECT $2, $3, $4, f.kind, t.id, r.id, coalesce($5, f.size),
                        coalesce($6, f.sha256), f.audio_sha256, f.audio_format, f.embedded_cover,
                        f.tags_sha256
                 FROM removed_holding_files f
                 LEFT JOIN tracks t ON t.id = f.track_id LEFT JOIN rips r ON r.id = f.rip_id
                 WHERE f.id = $1",
                was.id,
                library_id,
                to,
                holding_id,
                file.map(|file| file.size as i64),
                file.map(|file| file.sha256.to_string()),
            )
            .execute(&mut *tx)
            .await?;
        }
        // Forgotten while the job ran: it is still there, and goes again.
        None => {
            sqlx::query!(
                "UPDATE removed_holding_files SET path = $2, trashed_file_id = NULL WHERE id = $1",
                was.id,
                to,
            )
            .execute(&mut *tx)
            .await?;
        }
    }
    sqlx::query!(
        "DELETE FROM trashed_files WHERE id = $1",
        was.trashed_file_id
    )
    .execute(&mut *tx)
    .await?;
    forget_empty(tx, Some(was.removed_holding_id)).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_gets_its_number_after_its_last_level() {
        assert_eq!(numbered("A/1999 - B", 2), "A/1999 - B [2]");
        assert_eq!(numbered("B", 12), "B [12]");
        let long = numbered(&format!("A/{}", "x".repeat(255)), 3);
        assert_eq!(long.len(), "A/".len() + sanitise::MAX_COMPONENT_BYTES);
        assert!(long.ends_with("x [3]"));
    }

    #[test]
    fn only_what_is_known_is_restored() {
        let of = |found, known, copied, named| {
            damage(&Damage {
                found,
                known,
                audio: true,
                copied,
                named,
            })
            .is_none()
        };
        use FileVerification::{AudioChanged, Changed, Missing};
        assert!(of(Missing, false, true, false));
        assert!(of(AudioChanged, true, true, false));
        assert!(!of(AudioChanged, false, true, true), "its hash isn't known");
        assert!(!of(Changed, true, true, false), "edited");
        assert!(of(Changed, true, true, true), "picked by name");
        assert!(!of(Missing, false, false, true), "no copy");
    }
}
