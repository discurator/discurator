//! A Media library's Holdings as one list (#517, for #502's page): paged,
//! filtered and sorted, each row with what the list shows.
//!
//! Every Holding of the library is read with its aggregates in a fixed
//! number of queries (files, formats, Rips, checks, Copies, jobs), filtered
//! and sorted in memory, and the page completed. Only `q` is matched in SQL,
//! folded as every list's search is (`search_fold`). `tags_differ` and
//! `paths_out_of_date` are worked out as `GET /api/holdings/{id}` works
//! them out ([`super::FlagSources`], from the file rows read here): for
//! every Holding only when a filter or the summary asks for them, otherwise
//! for the page's alone (sorting by `file_state` needs them for all too), since loading every Release and rendering its
//! paths is what costs (#525).
//!
//! - **Verdict:** a Holding's is its worst Medium's best Rip's, over the
//!   Rips its track files came from (fresh or Imported); `null` while any
//!   Medium of them has none. `not_verified` is a check that found the
//!   files can't be checked.
//! - **Copy:** the Copy its files are, as confirming its Found album chose
//!   (the files of a physical Copy, or a Digital Copy made for it), or else
//!   the Copy whose Disc a Rip of its files is of; only one the User may
//!   see. `holding_only` is a Holding with none at all.
//! - **Lossless:** FLAC, ALAC (an MP4 the Scan found lossless), and the
//!   lossless formats kept as they are (APE, WavPack, WAV, AIFF, TTA).

use std::{
    cmp::{Ordering, Reverse},
    collections::{BTreeMap, HashMap, HashSet},
};

use chrono::{DateTime, Utc};
use discurator_protocol::Verdict;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{FlagFile, FlagSources, HoldingRow, LibraryFileKind};
use crate::{
    AppState,
    access::Access,
    artist_credits::ArtistCredit,
    auth::User,
    error::ApiError,
    following::standing::{self, HoldingStanding, WaitsFor},
    listing::Order,
    releases::{self, PartialDate},
    rips::DbVerdict,
    text::Text,
};

/// How to sort a library's Holdings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum HoldingSort {
    /// By folder, ignoring case.
    #[default]
    Folder,
    /// By the Release's title (its Original), ignoring case.
    Title,
    /// By the album artist's sort name (the Release's first credited
    /// Artist's), then title.
    AlbumArtist,
    /// By the Release's date, unknown last; then title.
    Year,
    /// By size.
    Size,
    /// By when the Holding was made.
    CreatedAt,
    /// By Verdict, worst first in ascending order (`suspect`, `secure`,
    /// `accurate`). After those, in either order, come the ones a check
    /// found can't be verified, then the others without one; then by
    /// folder. Since 1.10, as `file_state`.
    Verdict,
    /// By what is to be done to its files, as the list says it: files the
    /// Agent can't write (`unwritable_files`), then tags that differ
    /// (`tags_differ`), then paths out of date (`paths_out_of_date`), then
    /// jobs not ended (`pending_job_ids`). In descending order those with
    /// the first of these come first, in ascending order last; the ones with
    /// nothing to do come last in either; then by folder.
    FileState,
}

/// Which of a library's Holdings to list. Every filter given must hold; one
/// given several times holds for any of its values.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct HoldingListParams {
    /// The folder, the Release's title (its Original and Variants) or its
    /// album artist containing this, ignoring case and accents.
    pub q: Option<String>,
    /// `folder` by default.
    pub sort: Option<HoldingSort>,
    /// `asc` by default.
    pub order: Option<Order>,
    /// 1 to 500; 100 by default.
    #[param(minimum = 1, maximum = 500)]
    pub limit: Option<i64>,
    #[param(minimum = 0)]
    pub offset: Option<i64>,
    /// Whose tags differ from the Release's (or don't).
    pub tags_differ: Option<bool>,
    /// Whose paths aren't where the library's patterns name them (or are).
    pub paths_out_of_date: Option<bool>,
    /// Whose Verdict is this; repeat for any of several.
    #[serde(default)]
    #[param(value_type = Option<Vec<Verdict>>)]
    pub verdict: Vec<Verdict>,
    /// `true`: those with no Verdict (no Rip of some Medium); `false`, those
    /// with one.
    pub unripped: Option<bool>,
    /// Those a check found can't be verified (or not).
    pub not_verified: Option<bool>,
    /// With a track file in this format: `flac`, `mp3`, `mp4`, `ogg_vorbis`,
    /// `opus`, or `kept_as_is`. Repeat for any of several.
    #[serde(default)]
    pub format: Vec<String>,
    /// Every track lossless (`true`), or some lossy (`false`).
    pub lossless: Option<bool>,
    /// With a track file kept as it is (or none).
    pub kept_as_is: Option<bool>,
    /// With no Copy (or with one).
    pub holding_only: Option<bool>,
    /// With files the Agent can't write, as the last Scan found (or with
    /// none): their folders' permissions keep it from retagging, renaming
    /// or removing them.
    pub unwritable: Option<bool>,
    /// In a library that follows another: whose files are as the source's
    /// (or aren't). No Holding of an ordinary library is either.
    pub in_step: Option<bool>,
    /// In a library that follows another: those an Administrator keeps though
    /// the source has them no longer (or the others).
    pub kept: Option<bool>,
    /// In a library that follows another: those that wait for this; repeat
    /// for any of several.
    #[serde(default)]
    #[param(value_type = Option<Vec<WaitsFor>>)]
    pub waits_for: Vec<WaitsFor>,
    /// Whose Copy is in this Collection; repeat for any of several.
    #[serde(default)]
    pub collection_id: Vec<i64>,
}

/// How many of a Holding's track files are in one format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FormatCount {
    /// `flac`, `mp3`, `mp4`, `ogg_vorbis`, `opus`, or `kept_as_is`.
    pub format: String,
    pub files: i64,
}

/// The Copy a Holding's files are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingCopy {
    pub copy_id: i64,
    pub kind: crate::copies::CopyKind,
    pub collection_id: i64,
    pub collection_name: String,
}

/// One Holding in a library's list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingListItem {
    pub id: i64,
    pub release_id: i64,
    /// The Release's title and Artist credit, in the forms the User is
    /// shown.
    pub title: Text,
    pub artist_credit: ArtistCredit,
    pub date: Option<PartialDate>,
    /// Relative to the library's root.
    pub folder: String,
    pub number: u32,
    pub track_files: i64,
    pub extra_files: i64,
    /// Of every file, in bytes.
    pub size: i64,
    /// Its track files by format, most first.
    pub formats: Vec<FormatCount>,
    /// Every track file is lossless.
    pub lossless: bool,
    pub tags_differ: bool,
    pub paths_out_of_date: bool,
    /// Its worst Medium's best Rip's; `null` while some Medium has none.
    pub verdict: Option<Verdict>,
    /// A check found some Medium's files can't be verified.
    pub not_verified: bool,
    /// The Copy its files are, if the User may see it.
    pub copy: Option<HoldingCopy>,
    /// It has no Copy at all.
    pub holding_only: bool,
    /// How many of its files the Agent can't write, as the last Scan
    /// found: their folders' permissions keep it from retagging, renaming
    /// or removing them. The Holding's files say which (`writable`).
    pub unwritable_files: i64,
    /// Jobs on its files not ended yet.
    pub pending_job_ids: Vec<i64>,
    /// In a library that follows another, how it stands against the source's
    /// Holding; `null` in an ordinary one.
    pub following: Option<HoldingStanding>,
    pub created_at: DateTime<Utc>,
}

/// A page of a library's Holdings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingPage {
    pub holdings: Vec<HoldingListItem>,
    /// How many match, on every page.
    pub total: i64,
}

/// Every Holding of a library that matches, for "all that match".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingIds {
    /// In the list's order.
    pub ids: Vec<i64>,
    pub total: i64,
}

/// How many of a library's Holdings are in each state the list filters by:
/// the counts beside its title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct HoldingSummary {
    pub holdings: i64,
    /// Of every Holding's files, in bytes.
    pub size: i64,
    pub tags_differ: i64,
    pub paths_out_of_date: i64,
    /// Whose Verdict is Suspect.
    pub suspect: i64,
    /// With no Verdict: some Medium has no Rip.
    pub unripped: i64,
    pub not_verified: i64,
    /// With no Copy at all.
    pub holding_only: i64,
    /// With files the Agent can't write.
    pub unwritable: i64,
}

/// What the list knows of a Holding before its page is completed.
struct Candidate {
    row: HoldingRow,
    title: String,
    artist_sort: String,
    date: Option<String>,
    track_files: i64,
    extra_files: i64,
    size: i64,
    formats: BTreeMap<String, i64>,
    lossless: bool,
    verdict: Option<Verdict>,
    not_verified: bool,
    copy: Option<HoldingCopy>,
    has_copy: bool,
    unwritable_files: i64,
    pending: Vec<i64>,
    following: Option<HoldingStanding>,
    /// Its files, for working out `derived` (in no order: neither flag
    /// depends on it).
    files: Vec<CandidateFile>,
    derived: Option<(bool, bool)>,
}

impl Candidate {
    /// What is to be done to its files, the most pressing first, or `None`
    /// for nothing. Its flags have to be worked out ([`with_derived`]).
    fn to_do(&self) -> Option<[bool; 4]> {
        let (paths, tags) = self.derived.unwrap_or_default();
        let to_do = [
            self.unwritable_files > 0,
            tags,
            paths,
            !self.pending.is_empty(),
        ];
        to_do.contains(&true).then_some(to_do)
    }
}

/// A file of a Holding, as the list reads it.
struct CandidateFile {
    path: String,
    kind: LibraryFileKind,
    track_id: Option<i64>,
    tags_sha256: Option<String>,
    /// Its audio format: a file without one isn't tagged.
    audio_format: Option<discurator_protocol::AudioFormat>,
}

/// The extensions of lossless formats kept as they are.
const LOSSLESS_KEPT: &[&str] = &[
    "ape", "wv", "wav", "aif", "aiff", "aifc", "tta", "dsf", "dff",
];

/// The library `library_id`'s Holdings that `params` asks for, for `user`.
/// `NotFound` without the library; `BadRequest` for a bad limit or format.
pub async fn list(
    state: &AppState,
    user: &User,
    library_id: i64,
    params: &HoldingListParams,
) -> Result<HoldingPage, ApiError> {
    let db = &state.db;
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    let offset = params.offset.unwrap_or(0).max(0) as usize;
    let mut candidates = matching(state, user, library_id, params).await?;
    let total = candidates.len() as i64;
    let page: Vec<Candidate> = candidates
        .drain(..)
        .skip(offset)
        .take(limit as usize)
        .collect();
    let mut conn = db.acquire().await?;
    let release_ids: Vec<i64> = page.iter().map(|c| c.row.release_id).collect();
    let mut summaries = releases::summaries(&mut conn, &release_ids).await?;
    drop(conn);
    let page = with_derived(db, page).await?;
    let mut holdings = Vec::with_capacity(page.len());
    for candidate in page {
        let Some(summary) = summaries
            .get(&candidate.row.release_id)
            .cloned()
            .or_else(|| summaries.remove(&candidate.row.release_id))
        else {
            continue;
        };
        let (paths_out_of_date, tags_differ) = candidate.derived.unwrap_or_default();
        let mut formats: Vec<FormatCount> = candidate
            .formats
            .into_iter()
            .map(|(format, files)| FormatCount { format, files })
            .collect();
        formats.sort_by(|a, b| b.files.cmp(&a.files).then(a.format.cmp(&b.format)));
        holdings.push(HoldingListItem {
            id: candidate.row.id,
            release_id: candidate.row.release_id,
            title: summary.title,
            artist_credit: summary.artist_credit,
            date: summary.date,
            folder: candidate.row.folder,
            number: candidate.row.number as u32,
            track_files: candidate.track_files,
            extra_files: candidate.extra_files,
            size: candidate.size,
            formats,
            lossless: candidate.lossless,
            tags_differ,
            paths_out_of_date,
            verdict: candidate.verdict,
            not_verified: candidate.not_verified,
            copy: candidate.copy,
            holding_only: !candidate.has_copy,
            unwritable_files: candidate.unwritable_files,
            pending_job_ids: candidate.pending,
            following: candidate.following,
            created_at: candidate.row.created_at,
        });
    }
    Ok(HoldingPage { holdings, total })
}

/// The ids of every Holding [`list`] would list, in its order.
pub async fn ids(
    state: &AppState,
    user: &User,
    library_id: i64,
    params: &HoldingListParams,
) -> Result<HoldingIds, ApiError> {
    let candidates = matching(state, user, library_id, params).await?;
    Ok(HoldingIds {
        total: candidates.len() as i64,
        ids: candidates.iter().map(|c| c.row.id).collect(),
    })
}

/// The counts of the library `library_id`'s Holdings, in one pass over them
/// all (`tags_differ` and `paths_out_of_date` are worked out for each).
/// `NotFound` without the library.
pub async fn summary(
    state: &AppState,
    user: &User,
    library_id: i64,
) -> Result<HoldingSummary, ApiError> {
    let db = &state.db;
    let candidates = matching(state, user, library_id, &HoldingListParams::default()).await?;
    let candidates = with_derived(db, candidates).await?;
    let count =
        |test: &dyn Fn(&Candidate) -> bool| candidates.iter().filter(|c| test(c)).count() as i64;
    Ok(HoldingSummary {
        holdings: candidates.len() as i64,
        size: candidates.iter().map(|c| c.size).sum(),
        tags_differ: count(&|c| c.derived.is_some_and(|(_, tags)| tags)),
        paths_out_of_date: count(&|c| c.derived.is_some_and(|(paths, _)| paths)),
        suspect: count(&|c| c.verdict == Some(Verdict::Suspect)),
        unripped: count(&|c| c.verdict.is_none()),
        not_verified: count(&|c| c.not_verified),
        holding_only: count(&|c| !c.has_copy),
        unwritable: count(&|c| c.unwritable_files > 0),
    })
}

/// `candidates` with `tags_differ` and `paths_out_of_date` worked out.
async fn with_derived(
    db: &sqlx::PgPool,
    mut candidates: Vec<Candidate>,
) -> Result<Vec<Candidate>, ApiError> {
    let wanted: Vec<HoldingRow> = candidates
        .iter()
        .filter(|c| c.derived.is_none())
        .map(|c| c.row.clone())
        .collect();
    if wanted.is_empty() {
        return Ok(candidates);
    }
    let sources = FlagSources::load(db, &wanted).await?;
    for candidate in candidates.iter_mut().filter(|c| c.derived.is_none()) {
        let files: Vec<FlagFile> = candidate
            .files
            .iter()
            .map(|file| FlagFile {
                path: &file.path,
                kind: file.kind,
                track_id: file.track_id,
                tags_sha256: file.tags_sha256.as_deref(),
                audio_format: file.audio_format,
            })
            .collect();
        let flags = sources.flags(&candidate.row, &files);
        candidate.derived = Some((flags.paths_out_of_date, flags.tags_differ));
    }
    Ok(candidates)
}

/// Every Holding of the library that matches `params`, sorted.
async fn matching(
    state: &AppState,
    user: &User,
    library_id: i64,
    params: &HoldingListParams,
) -> Result<Vec<Candidate>, ApiError> {
    let db = &state.db;
    for format in &params.format {
        if !matches!(
            format.as_str(),
            "flac" | "mp3" | "mp4" | "ogg_vorbis" | "opus" | "kept_as_is"
        ) {
            return Err(ApiError::BadRequest(format!(
                "format is flac, mp3, mp4, ogg_vorbis, opus or kept_as_is, not {format:?}"
            )));
        }
    }
    sqlx::query_scalar!("SELECT id FROM media_libraries WHERE id = $1", library_id)
        .fetch_optional(db)
        .await?
        .ok_or(ApiError::NotFound)?;
    let q = params.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    // Each Release's album artist and its sort name, and the titles with a
    // Variant `q` finds, grouped once for the library rather than looked up
    // for each Holding.
    let rows = sqlx::query!(
        r#"WITH own AS (
               SELECT h.id, h.release_id, h.media_library_id, h.number, h.folder,
                      h.newer_rip_id, h.created_at, h.updated_at, r.title_id,
                      r.artist_credit_id, r.date
               FROM holdings h JOIN releases r ON r.id = h.release_id
               WHERE h.media_library_id = $1
           ), credited AS (
               SELECT e.credit_id,
                      string_agg(coalesce(ct.original, nt.original) || e.join_phrase, ''
                                 ORDER BY e.position) AS artist,
                      (array_agg(a.sort_name ORDER BY e.position))[1] AS artist_sort
               FROM artist_credit_entries e JOIN artists a ON a.id = e.artist_id
               JOIN texts nt ON nt.id = a.name_id
               LEFT JOIN texts ct ON ct.id = e.credited_name_id
               WHERE e.credit_id IN (SELECT artist_credit_id FROM own)
               GROUP BY e.credit_id
           ), variants AS (
               SELECT v.text_id FROM text_variants v
               WHERE v.text_id IN (SELECT title_id FROM own)
                 AND strpos(v.value_folded, (SELECT search_fold($2))) > 0
           )
           SELECT o.id AS "id!", o.release_id AS "release_id!",
                  o.media_library_id AS "media_library_id!", o.number AS "number!",
                  o.folder AS "folder!", o.newer_rip_id, o.created_at AS "created_at!",
                  o.updated_at AS "updated_at!", t.original AS title, o.date,
                  coalesce(c.artist_sort, '') AS "artist_sort!"
           FROM own o JOIN texts t ON t.id = o.title_id
           LEFT JOIN credited c ON c.credit_id = o.artist_credit_id
           WHERE $2::text IS NULL
              OR strpos(t.original_folded, (SELECT search_fold($2))) > 0
              OR strpos(search_fold(concat_ws(E'\n', o.folder, c.artist)),
                        (SELECT search_fold($2))) > 0
              OR o.title_id IN (SELECT text_id FROM variants)"#,
        library_id,
        q
    )
    .fetch_all(db)
    .await?;
    let files = sqlx::query!(
        r#"SELECT f.holding_id AS "holding_id!", f.kind AS "kind: LibraryFileKind", f.path,
                  f.size, f.audio_format, f.track_id, f.tags_sha256,
                  f.writable IS NOT DISTINCT FROM false AS "unwritable!",
                  -- Only an MP4's says anything (AAC or ALAC).
                  CASE WHEN f.audio_format = 'mp4' THEN
                      (SELECT (a.audio ->> 'lossless')::boolean FROM found_album_files a
                       JOIN found_albums fa ON fa.id = a.found_album_id
                       WHERE fa.holding_id = f.holding_id AND a.path = f.path LIMIT 1)
                  END AS lossless
           FROM library_files f
           WHERE f.media_library_id = $1 AND f.holding_id IS NOT NULL"#,
        library_id
    )
    .fetch_all(db)
    .await?;
    let media = sqlx::query!(
        r#"SELECT f.holding_id AS "holding_id!", t.medium_id,
                  min(r.verdict) AS "best?: DbVerdict"
           FROM library_files f JOIN tracks t ON t.id = f.track_id
           LEFT JOIN rips r ON r.id = f.rip_id
           WHERE f.media_library_id = $1 AND f.holding_id IS NOT NULL AND f.kind = 'track'
           GROUP BY f.holding_id, t.medium_id"#,
        library_id
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let checks = {
        let mut conn = db.acquire().await?;
        crate::scans::imported::of_holdings(&mut conn, &ids).await?
    };
    let online = state.connections.online();
    let mut following = standing::of_library(
        &mut *db.acquire().await?,
        library_id,
        &online,
        state.following.now(),
    )
    .await?;
    let copies = sqlx::query!(
        r#"WITH linked AS (
               SELECT holding_id AS "holding_id", copy_id, 0 AS rank FROM found_albums
               WHERE holding_id = ANY($1) AND copy_id IS NOT NULL
               UNION
               SELECT DISTINCT f.holding_id, d.copy_id, 1 FROM library_files f
               JOIN rips r ON r.id = f.rip_id JOIN discs d ON d.id = r.disc_id
               WHERE f.holding_id = ANY($1)
           )
           SELECT l.holding_id AS "holding_id!", l.copy_id AS "copy_id!",
                  c.kind AS "kind: crate::copies::CopyKind", c.collection_id, k.name,
                  access_to_collection(k.id, $2, $3) AS "access!: Access"
           FROM linked l JOIN copies c ON c.id = l.copy_id
           JOIN collections k ON k.id = c.collection_id
           ORDER BY l.holding_id, l.rank, l.copy_id"#,
        &ids,
        user.id,
        user.is_admin
    )
    .fetch_all(db)
    .await?;
    let pending = sqlx::query!(
        r#"SELECT hj.holding_id AS "holding_id!", hj.job_id
           FROM holding_jobs hj JOIN jobs j ON j.id = hj.job_id
           WHERE hj.holding_id = ANY($1) AND j.state IN ('planned', 'queued', 'running')
           ORDER BY hj.job_id"#,
        &ids
    )
    .fetch_all(db)
    .await?;

    let mut by_id: HashMap<i64, Candidate> = HashMap::with_capacity(rows.len());
    for row in rows {
        by_id.insert(
            row.id,
            Candidate {
                row: HoldingRow {
                    id: row.id,
                    release_id: row.release_id,
                    media_library_id: row.media_library_id,
                    number: row.number,
                    folder: row.folder,
                    newer_rip_id: row.newer_rip_id,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                },
                title: row.title,
                artist_sort: row.artist_sort,
                date: row.date,
                track_files: 0,
                extra_files: 0,
                size: 0,
                formats: BTreeMap::new(),
                lossless: true,
                verdict: None,
                not_verified: false,
                copy: None,
                has_copy: false,
                unwritable_files: 0,
                pending: Vec::new(),
                following: following.remove(&row.id),
                files: Vec::new(),
                derived: None,
            },
        );
    }
    for file in files {
        let Some(c) = by_id.get_mut(&file.holding_id) else {
            continue;
        };
        c.size += file.size;
        c.unwritable_files += i64::from(file.unwritable);
        match file.kind {
            LibraryFileKind::Track => {
                c.track_files += 1;
                let format = file
                    .audio_format
                    .clone()
                    .unwrap_or_else(|| "kept_as_is".to_owned());
                *c.formats.entry(format).or_default() += 1;
                let extension = crate::scans::grouping::extension(&file.path).unwrap_or_default();
                let lossless = match file.audio_format.as_deref() {
                    Some("flac") => true,
                    Some("mp4") => file.lossless == Some(true),
                    Some(_) => false,
                    None => LOSSLESS_KEPT.contains(&extension.as_str()),
                };
                c.lossless &= lossless;
            }
            LibraryFileKind::Extra => c.extra_files += 1,
            LibraryFileKind::Cover => {}
        }
        c.files.push(CandidateFile {
            path: file.path,
            kind: file.kind,
            track_id: file.track_id,
            tags_sha256: file.tags_sha256,
            audio_format: file
                .audio_format
                .as_deref()
                .and_then(super::files::format_of),
        });
    }
    let mut ripped: HashMap<i64, Vec<Option<Verdict>>> = HashMap::new();
    for medium in media {
        ripped
            .entry(medium.holding_id)
            .or_default()
            .push(medium.best.map(Into::into));
    }
    for (holding_id, bests) in ripped {
        if let Some(c) = by_id.get_mut(&holding_id) {
            // Declared best first, so the worst is the greatest.
            c.verdict = bests
                .iter()
                .copied()
                .collect::<Option<Vec<Verdict>>>()
                .and_then(|bests| bests.into_iter().max_by_key(|v| rank(*v)));
        }
    }
    for (holding_id, check) in checks {
        if let Some(c) = by_id.get_mut(&holding_id)
            && check.note.is_some()
            && !check.pending
        {
            c.not_verified = true;
        }
    }
    let mut seen = HashSet::new();
    for copy in copies {
        let Some(c) = by_id.get_mut(&copy.holding_id) else {
            continue;
        };
        c.has_copy = true;
        if copy.access >= Access::View && seen.insert(copy.holding_id) {
            c.copy = Some(HoldingCopy {
                copy_id: copy.copy_id,
                kind: copy.kind,
                collection_id: copy.collection_id,
                collection_name: copy.name,
            });
        }
    }
    for job in pending {
        if let Some(c) = by_id.get_mut(&job.holding_id) {
            c.pending.push(job.job_id);
        }
    }

    let mut candidates: Vec<Candidate> = by_id
        .into_values()
        .filter(|c| {
            (params.verdict.is_empty() || c.verdict.is_some_and(|v| params.verdict.contains(&v)))
                && params
                    .unripped
                    .is_none_or(|unripped| c.verdict.is_none() == unripped)
                && params
                    .not_verified
                    .is_none_or(|wanted| c.not_verified == wanted)
                && (params.format.is_empty()
                    || params.format.iter().any(|f| c.formats.contains_key(f)))
                && params
                    .lossless
                    .is_none_or(|wanted| c.lossless == wanted && c.track_files > 0)
                && params
                    .kept_as_is
                    .is_none_or(|wanted| c.formats.contains_key("kept_as_is") == wanted)
                && params
                    .holding_only
                    .is_none_or(|wanted| !c.has_copy == wanted)
                && params
                    .unwritable
                    .is_none_or(|wanted| (c.unwritable_files > 0) == wanted)
                && params.kept.is_none_or(|wanted| {
                    c.following
                        .as_ref()
                        .is_some_and(|following| following.kept == wanted)
                })
                && params.in_step.is_none_or(|wanted| {
                    c.following
                        .as_ref()
                        .is_some_and(|following| following.in_step == wanted)
                })
                && (params.waits_for.is_empty()
                    || c.following
                        .as_ref()
                        .and_then(|following| following.waits_for)
                        .is_some_and(|waits_for| params.waits_for.contains(&waits_for)))
                && (params.collection_id.is_empty()
                    || c.copy
                        .as_ref()
                        .is_some_and(|copy| params.collection_id.contains(&copy.collection_id)))
        })
        .collect();
    // Worked out for all only when a filter needs them.
    if params.tags_differ.is_some() || params.paths_out_of_date.is_some() {
        candidates = with_derived(db, candidates).await?;
        candidates.retain(|c| {
            let (paths, tags) = c.derived.unwrap_or_default();
            params.tags_differ.is_none_or(|wanted| tags == wanted)
                && params
                    .paths_out_of_date
                    .is_none_or(|wanted| paths == wanted)
        });
    }
    let sort = params.sort.unwrap_or_default();
    if sort == HoldingSort::FileState {
        candidates = with_derived(db, candidates).await?;
    }
    let title = |c: &Candidate| c.title.to_lowercase();
    let folder = |c: &Candidate| c.row.folder.to_lowercase();
    candidates.sort_by(|a, b| {
        let order = params.order.unwrap_or_default();
        let by = match sort {
            HoldingSort::Verdict => {
                // The worst first: `rank` has the best first.
                let of = |c: &Candidate| c.verdict.map(|verdict| Reverse(rank(verdict)));
                return known_first(of(a), of(b), order)
                    .then(b.not_verified.cmp(&a.not_verified))
                    .then_with(|| folder(a).cmp(&folder(b)))
                    .then(a.row.id.cmp(&b.row.id));
            }
            HoldingSort::FileState => {
                return known_first(a.to_do(), b.to_do(), order)
                    .then_with(|| folder(a).cmp(&folder(b)))
                    .then(a.row.id.cmp(&b.row.id));
            }
            HoldingSort::Folder => folder(a).cmp(&folder(b)),
            HoldingSort::Title => title(a).cmp(&title(b)),
            HoldingSort::AlbumArtist => a
                .artist_sort
                .to_lowercase()
                .cmp(&b.artist_sort.to_lowercase())
                .then_with(|| title(a).cmp(&title(b))),
            // Unknown dates last, whatever the order.
            HoldingSort::Year => match (&a.date, &b.date) {
                (Some(x), Some(y)) => x.cmp(y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => Ordering::Equal,
            }
            .then_with(|| title(a).cmp(&title(b))),
            HoldingSort::Size => a.size.cmp(&b.size),
            HoldingSort::CreatedAt => a.row.created_at.cmp(&b.row.created_at),
        };
        let unknown_dates = sort == HoldingSort::Year && a.date.is_some() != b.date.is_some();
        let by = match order {
            Order::Desc if !unknown_dates => by.reverse(),
            _ => by,
        };
        by.then(a.row.id.cmp(&b.row.id))
    });
    Ok(candidates)
}

/// `a` against `b` in `order`, with what has no value last in either.
fn known_first<T: Ord>(a: Option<T>, b: Option<T>, order: Order) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => match order {
            Order::Asc => a.cmp(&b),
            Order::Desc => b.cmp(&a),
        },
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

/// Best first.
fn rank(verdict: Verdict) -> u8 {
    match verdict {
        Verdict::Accurate => 0,
        Verdict::Secure => 1,
        Verdict::Suspect => 2,
    }
}
