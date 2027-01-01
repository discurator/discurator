//! What a library lacks of the one it takes over from (#1177): Holding by
//! Holding, for an Administrator to look at before the Mirror takes over, and
//! before the old library is forgotten.
//!
//! - **While it follows,** that is the comparison with its source
//!   ([`super::load`]), whatever its source's Holdings are busy with.
//! - **Once it has taken over,** nothing pairs the two libraries' Holdings any
//!   longer, and the new one has edits of its own. A file of the old one is
//!   lacked when no Holding of the new one has the same audio (or, for one
//!   that isn't a track, the same bytes). A track the new one has with other
//!   audio is told apart as `outdated`: it may be a better Rip, but it isn't
//!   the same. Covers don't count: the server has them.
//! - **A file a verify didn't find,** or found with other audio, isn't had.
//! - **Rips staged in the old library** were never in its Mirrors, so they are
//!   lacked too.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::{IntoParams, ToSchema};

use super::compare::{Difference, FileChange, Subject};
use crate::{AppState, artist_credits::ArtistCredit, error::ApiError, releases, text::Text};

/// How the library stands to a Holding of the one it takes over from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LackingKind {
    /// It has nothing of it.
    Missing,
    /// Some of its files aren't there.
    Incomplete,
    /// All of its files are there, but some are other versions: older ones
    /// while the library follows, or a track with other audio once it has
    /// taken over.
    Outdated,
    /// A Rip staged in the other library, which was never finished into a
    /// Holding, so no Mirror has it.
    StagedRip,
    /// It has every file, some of them at older paths. Nothing is lacking.
    Renamed,
    /// The other way round: the source has it no longer, and it stays here.
    Kept,
}

impl LackingKind {
    /// Whether it is to be acknowledged.
    fn lacks(self) -> bool {
        !matches!(self, Self::Renamed | Self::Kept)
    }
}

/// Which of what a library lacks to list.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct LackingParams {
    /// The library it took over from (`taken_over_by`). May be left out for a
    /// library that follows, which is compared with its source, and for one
    /// that took over from one library only.
    pub source_media_library_id: Option<i64>,
    /// Only these.
    #[param(inline)]
    pub kind: Option<LackingKind>,
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// A Holding of which a library lacks something, or keeps more than its
/// source has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LackingHolding {
    pub kind: LackingKind,
    /// The other library's Holding; `null` for `kept` and `staged_rip`.
    pub source_holding_id: Option<i64>,
    /// The library's own; `null` when it has none, and once it has taken
    /// over.
    pub holding_id: Option<i64>,
    /// For `staged_rip`.
    pub rip_id: Option<i64>,
    pub release_id: i64,
    /// The Release's title, in the forms the User is shown.
    pub title: Text,
    /// `null` when the Release was deleted.
    pub artist_credit: Option<ArtistCredit>,
    /// Relative to its library's root: the other one's, or for `kept` this
    /// one's.
    pub folder: String,
    /// Its number among the Holdings in that folder; `null` for
    /// `staged_rip`.
    pub number: Option<u32>,
    /// Files the library hasn't got.
    #[schema(example = 12)]
    pub missing_files: i64,
    /// Files it has another version of.
    #[schema(example = 0)]
    pub outdated_files: i64,
    /// The size of both, in the other library.
    #[schema(example = 412090368_i64)]
    pub bytes: i64,
}

/// A page of what a library lacks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct LackingPage {
    /// What it was compared with.
    pub source_media_library_id: i64,
    /// How many Holdings (and staged Rips) it lacks something of: 0 when it
    /// has everything. Send it back as `lacking_holdings`.
    #[schema(example = 3)]
    pub holdings: i64,
    /// The files it lacks, or has another version of.
    #[schema(example = 34)]
    pub files: i64,
    /// Their size in the other library.
    #[schema(example = 1288490188_i64)]
    pub bytes: i64,
    /// How many it has that its source has no longer, which stay.
    #[schema(example = 1)]
    pub kept: i64,
    /// By folder.
    pub lacking: Vec<LackingHolding>,
    /// How many there are of the `kind` asked for, on every page.
    pub total: i64,
}

/// What is to be told about one Holding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Lack {
    pub kind: LackingKind,
    of: Of,
    missing: i64,
    outdated: i64,
    bytes: i64,
}

/// Which one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Of {
    /// The other library's, and the library's own of it.
    Source(i64, Option<i64>),
    /// The library's own.
    Own(i64),
    /// One forgotten already, whose files are still there.
    Removed(i64),
    Rip(i64),
}

/// How many are lacked, with their files and bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Lacked {
    pub holdings: i64,
    pub files: i64,
    pub bytes: i64,
}

impl Lacked {
    pub fn of(lacks: &[Lack]) -> Self {
        let mut all = Self::default();
        for lack in lacks.iter().filter(|lack| lack.kind.lacks()) {
            all.holdings += 1;
            all.files += lack.missing + lack.outdated;
            all.bytes += lack.bytes;
        }
        all
    }

    /// `Unprocessable` when something is lacked and `given` doesn't say so,
    /// `Conflict` when it is more than was `given`.
    pub fn acknowledged(&self, given: Option<i64>) -> Result<(), ApiError> {
        let holdings = self.holdings;
        match given {
            None if holdings > 0 => Err(ApiError::Unprocessable(format!(
                "the Media library lacks something of {holdings} Holdings: confirm how many to go \
                 ahead"
            ))),
            Some(given) if holdings > given => Err(ApiError::Conflict(format!(
                "the Media library lacks something of {holdings} Holdings now, not {given}: look \
                 at them again"
            ))),
            _ => Ok(()),
        }
    }
}

/// What the library `library_id` lacks of its source `source_id`.
pub(super) async fn while_following(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
) -> Result<Vec<Lack>, ApiError> {
    let differences = super::load(db, library_id, source_id).await?;
    let mut lacks: Vec<Lack> = differences.iter().map(of_difference).collect();
    lacks.extend(
        sqlx::query_scalar!(
            "SELECT id FROM holdings WHERE media_library_id = $1 AND removal = 'keep'
               AND NOT EXISTS (SELECT 1 FROM holdings s
                               WHERE s.id = holdings.source_holding_id
                                 AND s.media_library_id = $2)",
            library_id,
            source_id
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|id| kept(Of::Own(id))),
    );
    lacks.extend(
        sqlx::query_scalar!(
            "SELECT r.id FROM removed_holdings r
             WHERE r.media_library_id = $1 AND r.removal = 'keep'
               AND EXISTS (SELECT 1 FROM removed_holding_files f
                           WHERE f.removed_holding_id = r.id AND f.trashed_file_id IS NULL)",
            library_id
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|id| kept(Of::Removed(id))),
    );
    lacks.extend(unmatched(db, library_id, source_id, true).await?);
    Ok(lacks)
}

fn kept(of: Of) -> Lack {
    Lack {
        kind: LackingKind::Kept,
        of,
        missing: 0,
        outdated: 0,
        bytes: 0,
    }
}

fn of_difference(difference: &Difference) -> Lack {
    let (source, own) = match difference.subject {
        Subject::New { source } => (source, None),
        Subject::Followed { source, own } => (source, Some(own)),
        Subject::Unwanted { own } => return kept(Of::Own(own)),
        Subject::Removed { removed } => return kept(Of::Removed(removed)),
    };
    let (mut missing, mut outdated, mut bytes) = (0, 0, 0);
    for change in &difference.files {
        match change {
            FileChange::Missing { source } => {
                missing += 1;
                bytes += source.size as i64;
            }
            FileChange::Outdated { source, .. } => {
                outdated += 1;
                bytes += source.size as i64;
            }
            FileChange::Elsewhere { .. } | FileChange::Unwanted { .. } => {}
        }
    }
    let kind = match own {
        None => LackingKind::Missing,
        Some(_) if missing > 0 => LackingKind::Incomplete,
        Some(_) if outdated > 0 => LackingKind::Outdated,
        Some(_) => LackingKind::Renamed,
    };
    Lack {
        kind,
        of: Of::Source(source, own),
        missing,
        outdated,
        bytes,
    }
}

/// What the library `library_id` lacks of the library `source_id`, which it
/// took over from.
pub(super) async fn after(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
) -> Result<Vec<Lack>, ApiError> {
    unmatched(db, library_id, source_id, false).await
}

/// The Holdings and staged Rips (`staged`: only those) of the library
/// `source_id` with files whose audio no Holding of `library_id` has.
async fn unmatched(
    db: &mut PgConnection,
    library_id: i64,
    source_id: i64,
    staged: bool,
) -> Result<Vec<Lack>, ApiError> {
    let rows = sqlx::query!(
        r#"WITH ours AS (
               SELECT track_id,
                      -- What a verify found there, if that is something else.
                      CASE WHEN found_sha256 IS NULL THEN coalesce(audio_sha256, sha256)
                           ELSE coalesce(found_audio_sha256, found_sha256) END AS audio
               FROM library_files
               WHERE media_library_id = $1 AND holding_id IS NOT NULL
                 AND verification IS DISTINCT FROM 'missing'
           ), had AS (SELECT DISTINCT audio FROM ours),
           tracks AS (SELECT DISTINCT track_id FROM ours WHERE track_id IS NOT NULL),
           theirs AS (
               SELECT f.holding_id, CASE WHEN f.holding_id IS NULL THEN f.rip_id END AS rip_id,
                      f.size, f.kind = 'track' AS is_track, h.audio IS NOT NULL AS had,
                      f.kind = 'track' AND h.audio IS NULL AND t.track_id IS NOT NULL AS other
               FROM library_files f
               LEFT JOIN had h ON h.audio = coalesce(f.audio_sha256, f.sha256)
               LEFT JOIN tracks t ON t.track_id = f.track_id
               WHERE f.media_library_id = $2 AND f.kind <> 'cover'
                 AND (f.holding_id IS NULL OR NOT $3)
           )
           SELECT holding_id, rip_id,
                  count(*) FILTER (WHERE is_track AND (had OR other)) AS "tracks_there!",
                  count(*) FILTER (WHERE NOT had AND NOT other) AS "missing!",
                  count(*) FILTER (WHERE other) AS "outdated!",
                  coalesce(sum(size) FILTER (WHERE NOT had), 0)::bigint AS "bytes!"
           FROM theirs GROUP BY holding_id, rip_id
           HAVING count(*) FILTER (WHERE NOT had) > 0"#,
        library_id,
        source_id,
        staged,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let (kind, of) = match (row.holding_id, row.rip_id) {
                (Some(id), _) => {
                    let kind = if row.missing == 0 {
                        LackingKind::Outdated
                    } else if row.tracks_there > 0 {
                        LackingKind::Incomplete
                    } else {
                        LackingKind::Missing
                    };
                    (kind, Of::Source(id, None))
                }
                (None, Some(rip_id)) => (LackingKind::StagedRip, Of::Rip(rip_id)),
                (None, None) => return None,
            };
            Some(Lack {
                kind,
                of,
                missing: row.missing,
                outdated: row.outdated,
                bytes: row.bytes,
            })
        })
        .collect())
}

/// The library that `library_id` follows, or took over from, and whether it
/// follows it. `given`: that one alone. `NotFound` without the library;
/// `Conflict` when it has nothing to be compared with; `BadRequest` for one of
/// several that isn't named.
async fn source_of(
    db: &mut PgConnection,
    library_id: i64,
    given: Option<i64>,
) -> Result<(i64, bool), ApiError> {
    let rows = sqlx::query!(
        r#"SELECT source_media_library_id AS "id!", true AS "follows!"
           FROM following_libraries WHERE media_library_id = $1
           UNION ALL
           SELECT id, false FROM media_libraries WHERE taken_over_by = $1
           ORDER BY 2 DESC, 1"#,
        library_id
    )
    .fetch_all(&mut *db)
    .await?;
    if rows.is_empty() {
        return Err(match super::follows_none(db, library_id).await? {
            ApiError::Conflict(why) => {
                ApiError::Conflict(format!("{why}, and took over from none"))
            }
            other => other,
        });
    }
    let found = match given {
        Some(given) => rows.iter().find(|row| row.id == given).ok_or_else(|| {
            ApiError::Conflict(format!(
                "the Media library neither follows Media library {given} nor took over from it"
            ))
        })?,
        None if rows.len() > 1 && !rows[0].follows => {
            return Err(ApiError::BadRequest(
                "the Media library took over from more than one: say which".to_owned(),
            ));
        }
        None => &rows[0],
    };
    Ok((found.id, found.follows))
}

/// Where one is, and what of.
struct Place {
    release_id: i64,
    release_title: Option<String>,
    folder: String,
    number: Option<i32>,
}

/// A page of what the library `library_id` lacks of the one it follows or
/// took over from; an error as [`source_of`] says.
pub async fn list(
    state: &AppState,
    library_id: i64,
    params: &LackingParams,
) -> Result<LackingPage, ApiError> {
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    let mut tx = state.db.begin().await?;
    // One moment of both libraries, as for `check`.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    let (source_id, follows) =
        source_of(&mut tx, library_id, params.source_media_library_id).await?;
    let lacks = if follows {
        while_following(&mut tx, library_id, source_id).await?
    } else {
        after(&mut tx, library_id, source_id).await?
    };
    let all = Lacked::of(&lacks);
    let kept = lacks
        .iter()
        .filter(|lack| lack.kind == LackingKind::Kept)
        .count() as i64;
    let mut places = places(&mut tx, &lacks).await?;
    let mut found: Vec<(Lack, Place)> = lacks
        .into_iter()
        .filter(|lack| params.kind.is_none_or(|kind| kind == lack.kind))
        .filter_map(|lack| Some((lack, places.remove(&lack.of)?)))
        .collect();
    found.sort_by_cached_key(|(lack, place)| (place.folder.to_lowercase(), lack.of));
    let total = found.len() as i64;
    let page: Vec<(Lack, Place)> = found
        .into_iter()
        .skip(params.offset.unwrap_or(0).max(0) as usize)
        .take(limit as usize)
        .collect();
    let ids: Vec<i64> = page.iter().map(|(_, place)| place.release_id).collect();
    let summaries = releases::summaries(&mut tx, &ids).await?;
    tx.commit().await?;
    let lacking = page
        .into_iter()
        .map(|(lack, place)| {
            let release = summaries.get(&place.release_id);
            let (source_holding_id, holding_id, rip_id) = match lack.of {
                Of::Source(source, own) => (Some(source), own, None),
                Of::Own(own) => (None, Some(own), None),
                Of::Removed(_) => (None, None, None),
                Of::Rip(rip) => (None, None, Some(rip)),
            };
            Ok(LackingHolding {
                kind: lack.kind,
                source_holding_id,
                holding_id,
                rip_id,
                release_id: place.release_id,
                title: match release {
                    Some(release) => release.title.clone(),
                    None => Text::original_only(place.release_title.unwrap_or_default())
                        .map_err(anyhow::Error::from)?,
                },
                artist_credit: release.map(|release| release.artist_credit.clone()),
                folder: place.folder,
                number: place.number.map(|number| number as u32),
                missing_files: lack.missing,
                outdated_files: lack.outdated,
                bytes: lack.bytes,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    Ok(LackingPage {
        source_media_library_id: source_id,
        holdings: all.holdings,
        files: all.files,
        bytes: all.bytes,
        kept,
        lacking,
        total,
    })
}

/// Where each of `lacks` is.
async fn places(db: &mut PgConnection, lacks: &[Lack]) -> sqlx::Result<HashMap<Of, Place>> {
    let (mut holdings, mut removed, mut rips) = (HashMap::new(), HashMap::new(), HashMap::new());
    for lack in lacks {
        match lack.of {
            Of::Source(id, _) | Of::Own(id) => holdings.insert(id, lack.of),
            Of::Removed(id) => removed.insert(id, lack.of),
            Of::Rip(id) => rips.insert(id, lack.of),
        };
    }
    let mut places = HashMap::new();
    let ids: Vec<i64> = holdings.keys().copied().collect();
    for row in sqlx::query!(
        "SELECT id, release_id, folder, number FROM holdings WHERE id = ANY($1)",
        &ids
    )
    .fetch_all(&mut *db)
    .await?
    {
        let place = Place {
            release_id: row.release_id,
            release_title: None,
            folder: row.folder,
            number: Some(row.number),
        };
        places.insert(holdings[&row.id], place);
    }
    let ids: Vec<i64> = removed.keys().copied().collect();
    for row in sqlx::query!(
        "SELECT id, release_id, release_title, folder, number FROM removed_holdings
         WHERE id = ANY($1)",
        &ids
    )
    .fetch_all(&mut *db)
    .await?
    {
        let place = Place {
            release_id: row.release_id,
            release_title: Some(row.release_title),
            folder: row.folder,
            number: Some(row.number),
        };
        places.insert(removed[&row.id], place);
    }
    let ids: Vec<i64> = rips.keys().copied().collect();
    for row in sqlx::query!(
        r#"SELECT r.id, m.release_id,
                  (SELECT regexp_replace(min(f.path), '/[^/]*$', '') FROM library_files f
                   WHERE f.rip_id = r.id AND f.holding_id IS NULL) AS "folder!"
           FROM rips r JOIN media m ON m.id = r.medium_id WHERE r.id = ANY($1)"#,
        &ids
    )
    .fetch_all(&mut *db)
    .await?
    {
        let place = Place {
            release_id: row.release_id,
            release_title: None,
            folder: row.folder,
            number: None,
        };
        places.insert(rips[&row.id], place);
    }
    Ok(places)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_lacked_is_to_be_acknowledged() {
        let lack = |kind| Lack {
            kind,
            of: Of::Own(1),
            missing: 2,
            outdated: 1,
            bytes: 10,
        };
        let nothing = Lacked::of(&[lack(LackingKind::Kept), lack(LackingKind::Renamed)]);
        assert_eq!(nothing, Lacked::default());
        assert!(nothing.acknowledged(None).is_ok());
        let some = Lacked::of(&[
            lack(LackingKind::Missing),
            lack(LackingKind::StagedRip),
            lack(LackingKind::Kept),
        ]);
        assert_eq!((some.holdings, some.files, some.bytes), (2, 6, 20));
        assert!(matches!(
            some.acknowledged(None),
            Err(ApiError::Unprocessable(_))
        ));
        assert!(matches!(
            some.acknowledged(Some(1)),
            Err(ApiError::Conflict(_))
        ));
        assert!(some.acknowledged(Some(2)).is_ok());
        assert!(some.acknowledged(Some(3)).is_ok());
    }
}
