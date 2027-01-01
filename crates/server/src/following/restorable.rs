//! What can be restored to a source library from its Mirror (#1178), for
//! [`super::restore`] to restore: listed from the rows alone, so the dry run
//! may still find why something can't be.

use std::collections::{HashMap, hash_map::Entry};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};

use super::{
    follows_none,
    restore::{self, Damage, RestoreItem},
};
use crate::{
    AppState,
    artist_credits::ArtistCredit,
    bulk,
    error::ApiError,
    holdings::FileVerification,
    listing::Order,
    media_libraries::trash,
    releases::{self, ReleaseSummary},
    text::Text,
    transfers::TransferState,
};

/// Why something can be restored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestorableKind {
    /// The source has the Holding no longer, and its files are in the Mirror's
    /// trash.
    Removed,
    /// The source has the Holding no longer, and an Administrator said to keep
    /// it in the Mirror.
    Kept,
    /// The source has the Holding no longer, and the paused Mirror waits for
    /// an answer what becomes of its own.
    Waiting,
    /// The source has the Holding, with files a verify or a Scan found damaged
    /// or missing.
    Damaged,
}

impl RestorableKind {
    fn name(self) -> &'static str {
        match self {
            Self::Removed => "removed",
            Self::Kept => "kept",
            Self::Waiting => "waiting",
            Self::Damaged => "damaged",
        }
    }

    fn of(name: &str) -> Self {
        match name {
            "kept" => Self::Kept,
            "waiting" => Self::Waiting,
            "damaged" => Self::Damaged,
            _ => Self::Removed,
        }
    }
}

/// What to list by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum RestorableSort {
    #[default]
    Folder,
    /// When it was removed or found damaged; those it isn't known of last.
    Since,
}

/// Which of what can be restored to list.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct RestorableParams {
    /// The folder, or the Release's title (its Original and Variants)
    /// containing this, ignoring case and accents.
    pub q: Option<String>,
    /// Of this kind; repeat for any of several. All by default.
    #[serde(default)]
    #[param(value_type = Option<Vec<RestorableKind>>)]
    pub kind: Vec<RestorableKind>,
    /// `folder` by default.
    pub sort: Option<RestorableSort>,
    /// `asc` by default.
    pub order: Option<Order>,
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// Which of what can be restored, for its ids.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct RestorableIdParams {
    /// As in the list.
    pub q: Option<String>,
    /// As in the list.
    #[serde(default)]
    #[param(value_type = Option<Vec<RestorableKind>>)]
    pub kind: Vec<RestorableKind>,
}

/// A file of the source's that was found damaged or missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DamagedFile {
    /// Relative to the source library's root.
    pub path: String,
    /// The size it is to have.
    pub size: i64,
    /// `changed`: its audio is the same, or it has none to compare.
    pub found: FileVerification,
    pub found_at: DateTime<Utc>,
    /// It was edited outside Discurator, as far as anyone can tell: it is
    /// restored only when it is picked by name (`files`).
    pub only_by_name: bool,
    /// Why it can't be restored, even by name.
    pub why_not: Option<String>,
}

/// Something of a source library that its Mirror has, and it no longer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Restorable {
    pub kind: RestorableKind,
    /// The Mirror.
    pub media_library_id: i64,
    /// The library its files go back to.
    pub source_media_library_id: i64,
    /// What to restore it by, if the Mirror has forgotten the Holding; else
    /// `null`.
    pub removed_holding_id: Option<i64>,
    /// What to restore it by otherwise: the Mirror's Holding for one the
    /// source has no longer, the source's for one with damaged files.
    pub holding_id: Option<i64>,
    /// Of a deleted Release too, which has it again once that is undone.
    pub release_id: i64,
    /// The Release's title, in the forms the User is shown.
    pub title: Text,
    /// `null` when the Release was deleted.
    pub artist_credit: Option<ArtistCredit>,
    /// Relative to the libraries' roots.
    pub folder: String,
    pub number: u32,
    /// How many files it has; for `damaged`, how many of them are.
    pub files: i64,
    /// The size of those.
    pub bytes: i64,
    /// How many of them the Mirror itself has damaged, which aren't restored.
    pub damaged_in_mirror: i64,
    /// When it was removed, or first found damaged; `null` where it isn't
    /// known.
    pub since: Option<DateTime<Utc>>,
    /// Until when the Mirror's trash has all of it, for one that is there;
    /// `null` when it isn't, or stays until the trash is emptied by hand.
    pub kept_until: Option<DateTime<Utc>>,
    /// For `damaged`: the files. Else empty.
    pub damaged_files: Vec<DamagedFile>,
    /// Why it can't be restored now.
    pub why_not: Option<String>,
    /// When its Release was deleted: the Change set to undo first.
    pub undo_change_set_id: Option<i64>,
    /// The Transfer that is restoring it, or that failed to.
    pub transfer_id: Option<i64>,
    pub transfer_state: Option<TransferState>,
}

/// How many can be restored of each kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestorableCounts {
    pub removed: i64,
    pub kept: i64,
    pub waiting: i64,
    pub damaged: i64,
}

/// A page of what can be restored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestorablePage {
    pub restorable: Vec<Restorable>,
    /// How many match, on every page.
    pub total: i64,
    /// How many match of each kind, whichever were asked for.
    pub counts: RestorableCounts,
}

/// What to restore all that match by, as `POST …/restores` takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct RestorableIds {
    /// By folder; but those being restored already.
    pub items: Vec<RestoreItem>,
}

/// A page of what can be restored from the Mirror `library_id`. `NotFound`
/// without the library, `Conflict` for one that follows none.
pub async fn list(
    state: &AppState,
    library_id: i64,
    params: &RestorableParams,
) -> Result<RestorablePage, ApiError> {
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    let mut conn = state.db.acquire().await?;
    follows(&mut conn, library_id).await?;
    let wanted = Wanted {
        library_ids: &[library_id],
        release_id: None,
        q: params.q.as_deref(),
        kinds: &params.kind,
        sort: params.sort.unwrap_or_default(),
        order: params.order.unwrap_or_default(),
        limit,
        offset: params.offset.unwrap_or(0).max(0),
    };
    let counts = counts(&mut conn, &wanted).await?;
    let restorable = find(&mut conn, &wanted).await?;
    let of = |kind| wanted.kinds.is_empty() || wanted.kinds.contains(&kind);
    let total = [
        (RestorableKind::Removed, counts.removed),
        (RestorableKind::Kept, counts.kept),
        (RestorableKind::Waiting, counts.waiting),
        (RestorableKind::Damaged, counts.damaged),
    ]
    .into_iter()
    .filter(|(kind, _)| of(*kind))
    .map(|(_, count)| count)
    .sum();
    Ok(RestorablePage {
        restorable: described(&mut conn, restorable).await?,
        total,
        counts,
    })
}

/// All that match of what can be restored from the Mirror `library_id`, to
/// restore by.
pub async fn ids(
    state: &AppState,
    library_id: i64,
    params: &RestorableIdParams,
) -> Result<RestorableIds, ApiError> {
    let mut conn = state.db.acquire().await?;
    follows(&mut conn, library_id).await?;
    let wanted = Wanted {
        library_ids: &[library_id],
        release_id: None,
        q: params.q.as_deref(),
        kinds: &params.kind,
        sort: RestorableSort::Folder,
        order: Order::Asc,
        limit: bulk::HOLDINGS_MAX as i64,
        offset: 0,
    };
    let items = find(&mut conn, &wanted)
        .await?
        .into_iter()
        .filter(|found| found.transfer.is_none())
        .map(|found| RestoreItem {
            removed_holding_id: found.removed_holding_id,
            holding_id: found.holding_id,
            files: Vec::new(),
        })
        .collect();
    Ok(RestorableIds { items })
}

/// What only Mirrors have of the Release `release_id`: of each whose source
/// library has no Holding of it any longer. `NotFound` for no such Release.
pub async fn of_release(state: &AppState, release_id: i64) -> Result<Vec<Restorable>, ApiError> {
    let mut conn = state.db.acquire().await?;
    sqlx::query_scalar!("SELECT id FROM releases WHERE id = $1", release_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(ApiError::NotFound)?;
    let library_ids = sqlx::query_scalar!(
        "SELECT f.media_library_id FROM following_libraries f
         WHERE f.kind = 'mirror'
           AND NOT EXISTS (SELECT 1 FROM holdings s
                           WHERE s.media_library_id = f.source_media_library_id
                             AND s.release_id = $1
                             AND NOT EXISTS (SELECT 1 FROM unfinished_restores r
                                             WHERE r.holding_id = s.id))
         ORDER BY f.media_library_id",
        release_id
    )
    .fetch_all(&mut *conn)
    .await?;
    if library_ids.is_empty() {
        return Ok(Vec::new());
    }
    let wanted = Wanted {
        library_ids: &library_ids,
        release_id: Some(release_id),
        q: None,
        kinds: &[
            RestorableKind::Removed,
            RestorableKind::Kept,
            RestorableKind::Waiting,
        ],
        sort: RestorableSort::Folder,
        order: Order::Asc,
        limit: 500,
        offset: 0,
    };
    let found = find(&mut conn, &wanted).await?;
    described(&mut conn, found).await
}

async fn follows(db: &mut PgConnection, library_id: i64) -> Result<(), ApiError> {
    let follows = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM following_libraries WHERE media_library_id = $1)
               AS "follows!""#,
        library_id
    )
    .fetch_one(&mut *db)
    .await?;
    if follows {
        Ok(())
    } else {
        Err(follows_none(db, library_id).await?)
    }
}

/// Which to find, in which order.
struct Wanted<'a> {
    library_ids: &'a [i64],
    release_id: Option<i64>,
    q: Option<&'a str>,
    kinds: &'a [RestorableKind],
    sort: RestorableSort,
    order: Order,
    limit: i64,
    offset: i64,
}

impl Wanted<'_> {
    fn q(&self) -> Option<&str> {
        self.q.map(str::trim).filter(|q| !q.is_empty())
    }

    fn kinds(&self) -> Vec<String> {
        self.kinds
            .iter()
            .map(|kind| kind.name().to_owned())
            .collect()
    }
}

struct Found {
    kind: RestorableKind,
    media_library_id: i64,
    source_media_library_id: i64,
    removed_holding_id: Option<i64>,
    holding_id: Option<i64>,
    release_id: i64,
    release_title: Option<String>,
    folder: String,
    number: i32,
    files: i64,
    bytes: i64,
    damaged_in_mirror: i64,
    since: Option<DateTime<Utc>>,
    /// Some of its files aren't in the trash yet.
    going: bool,
    transfer: Option<(i64, TransferState)>,
}

async fn counts(db: &mut PgConnection, wanted: &Wanted<'_>) -> sqlx::Result<RestorableCounts> {
    let rows = sqlx::query!(
        r#"SELECT r.kind AS "kind!", count(*) AS "count!" FROM restorable r
           WHERE r.media_library_id = ANY($1) AND ($2::bigint IS NULL OR r.release_id = $2)
             AND ($3::text IS NULL
                  OR strpos(search_fold(concat_ws(E'\n', r.folder, r.release_title)),
                            (SELECT search_fold($3))) > 0
                  OR EXISTS (SELECT 1 FROM releases l JOIN texts t ON t.id = l.title_id
                             LEFT JOIN text_variants v ON v.text_id = t.id
                             WHERE l.id = r.release_id
                               AND (strpos(t.original_folded, (SELECT search_fold($3))) > 0
                                    OR strpos(v.value_folded, (SELECT search_fold($3))) > 0)))
           GROUP BY r.kind"#,
        wanted.library_ids,
        wanted.release_id,
        wanted.q(),
    )
    .fetch_all(db)
    .await?;
    let mut counts = RestorableCounts::default();
    for row in rows {
        let count = match RestorableKind::of(&row.kind) {
            RestorableKind::Removed => &mut counts.removed,
            RestorableKind::Kept => &mut counts.kept,
            RestorableKind::Waiting => &mut counts.waiting,
            RestorableKind::Damaged => &mut counts.damaged,
        };
        *count = row.count;
    }
    Ok(counts)
}

async fn find(db: &mut PgConnection, wanted: &Wanted<'_>) -> sqlx::Result<Vec<Found>> {
    let rows = sqlx::query!(
        r#"SELECT r.kind AS "kind!", r.media_library_id AS "media_library_id!",
                  r.source_media_library_id AS "source_media_library_id!",
                  r.removed_holding_id, r.holding_id, r.release_id AS "release_id!",
                  r.release_title, r.folder AS "folder!", r.number AS "number!",
                  r.files AS "files!", r.bytes AS "bytes!",
                  r.damaged_in_mirror AS "damaged_in_mirror!", r.since, r.going AS "going!",
                  r.transfer_id, t.state AS "transfer_state?: TransferState"
           FROM restorable r LEFT JOIN transfers t ON t.id = r.transfer_id
           WHERE r.media_library_id = ANY($1) AND ($2::bigint IS NULL OR r.release_id = $2)
             AND ($3::text IS NULL
                  OR strpos(search_fold(concat_ws(E'\n', r.folder, r.release_title)),
                            (SELECT search_fold($3))) > 0
                  OR EXISTS (SELECT 1 FROM releases l JOIN texts t ON t.id = l.title_id
                             LEFT JOIN text_variants v ON v.text_id = t.id
                             WHERE l.id = r.release_id
                               AND (strpos(t.original_folded, (SELECT search_fold($3))) > 0
                                    OR strpos(v.value_folded, (SELECT search_fold($3))) > 0)))
             AND (cardinality($4::text[]) = 0 OR r.kind = ANY($4))
           ORDER BY CASE WHEN $5 AND NOT $6 THEN r.since END,
                    CASE WHEN $5 AND $6 THEN r.since END DESC NULLS LAST,
                    CASE WHEN NOT $5 AND $6 THEN lower(r.folder) END DESC,
                    lower(r.folder), r.media_library_id, r.removed_holding_id, r.holding_id
           LIMIT $7 OFFSET $8"#,
        wanted.library_ids,
        wanted.release_id,
        wanted.q(),
        &wanted.kinds(),
        wanted.sort == RestorableSort::Since,
        wanted.order == Order::Desc,
        wanted.limit,
        wanted.offset,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Found {
            kind: RestorableKind::of(&row.kind),
            media_library_id: row.media_library_id,
            source_media_library_id: row.source_media_library_id,
            removed_holding_id: row.removed_holding_id,
            holding_id: row.holding_id,
            release_id: row.release_id,
            release_title: row.release_title,
            folder: row.folder,
            number: row.number,
            files: row.files,
            bytes: row.bytes,
            damaged_in_mirror: row.damaged_in_mirror,
            since: row.since,
            going: row.going,
            transfer: row.transfer_id.zip(row.transfer_state),
        })
        .collect())
}

/// `found`, with what is to be told of each.
async fn described(db: &mut PgConnection, found: Vec<Found>) -> Result<Vec<Restorable>, ApiError> {
    let releases: Vec<i64> = found.iter().map(|found| found.release_id).collect();
    let summaries = releases::summaries(db, &releases).await?;
    let gone: Vec<i64> = releases
        .into_iter()
        .filter(|id| !summaries.contains_key(id))
        .collect();
    let deleted = restore::deleted_by(db, &gone).await?;
    let mut until = until(db, &found).await?;
    let mut damaged = damaged(db, &found).await?;
    found
        .into_iter()
        .map(|found| {
            let release: Option<&ReleaseSummary> = summaries.get(&found.release_id);
            let files = found
                .holding_id
                .filter(|_| found.kind == RestorableKind::Damaged)
                .and_then(|id| damaged.remove(&(found.media_library_id, id)))
                .unwrap_or_default();
            let undo = deleted.get(&found.release_id).copied();
            let why_not = if release.is_none() {
                Some(restore::deleted(undo).why)
            } else if let Some((id, state)) = found.transfer {
                Some(match state {
                    TransferState::Failed => {
                        format!("Transfer {id} failed to restore it: retry or stop that")
                    }
                    TransferState::Cancelled => {
                        format!("what the stopped Transfer {id} put back is being removed")
                    }
                    _ => format!("Transfer {id} is restoring it"),
                })
            } else if found.going {
                Some("its files are on their way to the Mirror's trash".to_owned())
            } else if found.kind == RestorableKind::Damaged {
                files
                    .iter()
                    .all(|file| file.why_not.is_some())
                    .then(|| "none of its files can be restored".to_owned())
            } else if found.damaged_in_mirror == found.files {
                Some("the Mirror's own copies aren't as they should be".to_owned())
            } else {
                None
            };
            Ok(Restorable {
                kind: found.kind,
                media_library_id: found.media_library_id,
                source_media_library_id: found.source_media_library_id,
                removed_holding_id: found.removed_holding_id,
                holding_id: found.holding_id,
                release_id: found.release_id,
                title: match release {
                    Some(release) => release.title.clone(),
                    None => Text::original_only(found.release_title.unwrap_or_default())
                        .map_err(anyhow::Error::from)?,
                },
                artist_credit: release.map(|release| release.artist_credit.clone()),
                folder: found.folder,
                number: found.number as u32,
                files: found.files,
                bytes: found.bytes,
                damaged_in_mirror: found.damaged_in_mirror,
                since: found.since,
                kept_until: found.removed_holding_id.and_then(|id| until.remove(&id)),
                damaged_files: files,
                why_not,
                undo_change_set_id: undo,
                transfer_id: found.transfer.map(|(id, _)| id),
                transfer_state: found.transfer.map(|(_, state)| state),
            })
        })
        .collect()
}

/// Until when each Removed Holding of `found` is whole in its library's trash,
/// by its id, where that is emptied by age.
async fn until(
    db: &mut PgConnection,
    found: &[Found],
) -> sqlx::Result<HashMap<i64, DateTime<Utc>>> {
    let ids: Vec<i64> = found
        .iter()
        .filter_map(|found| found.removed_holding_id)
        .collect();
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query!(
        r#"SELECT DISTINCT f.removed_holding_id, t.media_library_id, t.folder,
                  l.trash_retention_days AS "days!"
           FROM removed_holding_files f JOIN trashed_files t ON t.id = f.trashed_file_id
           JOIN media_libraries l ON l.id = t.media_library_id
           WHERE f.removed_holding_id = ANY($1) AND l.trash_retention_days IS NOT NULL"#,
        &ids
    )
    .fetch_all(&mut *db)
    .await?;
    let mut dates: HashMap<i64, HashMap<String, DateTime<Utc>>> = HashMap::new();
    let mut until: HashMap<i64, DateTime<Utc>> = HashMap::new();
    for row in rows {
        let dates = match dates.entry(row.media_library_id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let folders = trash::folders(db, row.media_library_id).await?;
                entry.insert(
                    folders
                        .into_iter()
                        .map(|folder| (folder.path, folder.trashed_at))
                        .collect(),
                )
            }
        };
        let Some(trashed_at) = dates.get(&row.folder) else {
            continue;
        };
        let goes = *trashed_at + chrono::Duration::days(row.days.into());
        until
            .entry(row.removed_holding_id)
            .and_modify(|first| *first = goes.min(*first))
            .or_insert(goes);
    }
    Ok(until)
}

/// The files found damaged or missing of the source's Holdings in `found`, by
/// the Mirror and the Holding.
async fn damaged(
    db: &mut PgConnection,
    found: &[Found],
) -> sqlx::Result<HashMap<(i64, i64), Vec<DamagedFile>>> {
    let (libraries, holdings): (Vec<i64>, Vec<i64>) = found
        .iter()
        .filter(|found| found.kind == RestorableKind::Damaged)
        .filter_map(|found| Some((found.media_library_id, found.holding_id?)))
        .unzip();
    if holdings.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query!(
        r#"SELECT w.library_id AS "library_id!", w.holding_id AS "holding_id!", s.path, s.size,
                  s.verification AS "found!: FileVerification", s.verified_at AS "found_at!",
                  s.found_sha256 IS NOT NULL AS "known!", s.audio_sha256 IS NOT NULL AS "audio!",
                  EXISTS (SELECT 1 FROM holdings o JOIN library_files m ON m.holding_id = o.id
                          WHERE o.source_holding_id = s.holding_id
                            AND o.media_library_id = w.library_id AND m.sha256 = s.sha256
                            AND coalesce(m.verification = 'intact', true)) AS "copied!"
           FROM unnest($1::bigint[], $2::bigint[]) w (library_id, holding_id)
           JOIN library_files s ON s.holding_id = w.holding_id AND s.verification <> 'intact'
           ORDER BY s.path"#,
        &libraries,
        &holdings,
    )
    .fetch_all(db)
    .await?;
    let mut damaged: HashMap<(i64, i64), Vec<DamagedFile>> = HashMap::new();
    for row in rows {
        let why_not = restore::damage(&Damage {
            found: row.found,
            known: row.known,
            audio: row.audio,
            copied: row.copied,
            named: true,
        });
        damaged
            .entry((row.library_id, row.holding_id))
            .or_default()
            .push(DamagedFile {
                path: row.path,
                size: row.size,
                found: row.found,
                found_at: row.found_at,
                only_by_name: restore::edited(row.found),
                why_not: why_not.map(str::to_owned),
            });
    }
    Ok(damaged)
}
