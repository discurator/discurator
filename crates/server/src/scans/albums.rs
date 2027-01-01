//! Found albums: what a Scan found that no Holding has, waiting for an
//! Administrator to confirm or ignore (GLOSSARY: Found album).
//!
//! - **Regrouping** ([`regroup`]), as a Scan is reconciled: each album the
//!   files make ([`super::grouping`]) is its Found album of the same folder
//!   (and album key, for loose files) if there is one, else a new one. One
//!   found with other files than before is matched again; an ignored one
//!   stays ignored; one whose Holding was forgotten waits again. Those
//!   whose files are gone are removed, and each is listed in the Scan's
//!   changes.
//! - **The proposal** is worked out on every read: the Release an Administrator
//!   chose, else the best suggestion; and the Copy an Administrator chose, else
//!   the files of a physical Copy the Release has, else a new Digital Copy in
//!   the Scan's Collection, else a Holding with no Copy.

use chrono::{DateTime, Utc};
use discurator_protocol::{AudioProperties, VorbisComment};
use serde::{Deserialize, Serialize};
use sha2::Digest;
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    FoundFile, ScanSummary,
    grouping::{self, Group},
    insert_change,
    reconcile::{Change, ChangeKind},
    tags,
};
use crate::{
    error::ApiError,
    holdings::LibraryFileKind,
    listing::{Order, title_tags},
    releases,
    text::Preferences,
};

/// Where a Found album is in its review.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "found_album_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FoundAlbumState {
    /// Waiting for an Administrator.
    Pending,
    /// Made into a Holding.
    Confirmed,
    /// Skipped, by this Scan and the next, until it is un-ignored.
    Ignored,
}

/// How much a suggestion is to be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Strength {
    /// A guess from names, or a code several releases share.
    Weak,
    /// An ID in the tags of a release not here yet, or a code and the
    /// tracks agreeing; or what would be strong, but for another release
    /// as strong, or a Release here that may be the same album.
    Good,
    /// The disc ID, a MusicBrainz ID matching a Release already here, or
    /// an ID or code with the title, the track count and every track's
    /// length agreeing; never beside another strong one, nor, for a
    /// release only on MusicBrainz or Discogs, beside a Release here: these
    /// can be confirmed together.
    Strong,
}

/// Where a suggested release is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuggestionSource {
    /// A Release already in Discurator.
    Discurator,
    Musicbrainz,
    Discogs,
}

/// What a suggestion went by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum MatchedBy {
    /// The rip log's disc ID (#501).
    DiscId,
    /// `MUSICBRAINZ_ALBUMID` in the tags.
    MusicbrainzId,
    /// A Discogs release ID in the tags.
    DiscogsId,
    Barcode,
    CatalogueNumber,
    /// The album artist, title, track count and durations.
    Names,
}

/// A release matching suggested for a Found album.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Suggestion {
    pub source: SuggestionSource,
    /// A Release already here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_id: Option<i64>,
    /// A MusicBrainz release (or the one the Release is linked to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub musicbrainz_id: Option<Uuid>,
    /// A Discogs release (or the one the Release is linked to).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discogs_id: Option<i64>,
    /// As the source has it; for an ID from the tags that wasn't looked
    /// up, as the tags have it.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    /// Its tracks, where the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track_count: Option<i64>,
    pub matched_by: MatchedBy,
    pub strength: Strength,
    /// Why it matched, for people: `the files' MusicBrainz album ID`.
    pub why: String,
}

/// The Release a Found album is confirmed as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum ReleaseChoice {
    /// A Release already here.
    Release { release_id: i64 },
    /// The Release linked to a MusicBrainz release, created from it if
    /// there is none.
    Musicbrainz { musicbrainz_id: Uuid },
    /// The Release linked to a Discogs release, created from it if there is
    /// none (asked with the Scan's Collection's Discogs token).
    Discogs { discogs_id: i64 },
    /// A new Release made from the files' tags, linked to no source.
    Tags,
}

/// What a Found album's files are, besides a Holding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum CopyChoice {
    /// The files of a physical Copy of the Release: somebody's own CD.
    FilesOfCopy { copy_id: i64 },
    /// A new Digital Copy of the Release in a Collection.
    NewDigitalCopy { collection_id: i64 },
    /// A Holding with no Copy.
    HoldingOnly,
}

/// What confirming a Found album would do now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Proposal {
    /// The Release an Administrator chose, else the best suggestion's; `null`
    /// when there is neither (then it can be made from the tags).
    pub release: Option<ReleaseChoice>,
    pub copy: CopyChoice,
    /// Whether that is a strong match, which "confirm all strong matches"
    /// confirms.
    pub strong: bool,
}

/// A Found album.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FoundAlbum {
    pub id: i64,
    pub media_library_id: i64,
    /// Its folder, relative to the root ("" for the root); for loose files,
    /// the folder they are in.
    pub folder: String,
    /// Whether it has `folder` to itself, so its Holding keeps that folder.
    /// Loose files, and sibling folders joined into one album, get the
    /// folder the library's patterns name, and their paths are out of date.
    pub own_folder: bool,
    pub state: FoundAlbumState,
    /// What the tags say.
    pub title: Option<String>,
    pub album_artist: Option<String>,
    pub track_count: i32,
    pub disc_count: i32,
    pub duration_ms: i64,
    /// Of every file, Extra files too, in bytes.
    pub size: i64,
    /// Its tracks' formats: `flac`, `mp3`, `mp4`, `ogg_vorbis`, `opus`, or
    /// the extension of a format kept as it is (`ape`).
    pub formats: Vec<String>,
    /// The rip logs and AccurateRip reports among its Extra files, read:
    /// what each claims (#501), never trusted on its own.
    pub logs: Vec<FoundLog>,
    /// Whether matching has looked at it yet.
    pub matched: bool,
    /// Why matching couldn't ask every source it meant to, for people (a
    /// source that didn't answer); `null` when each answered. Matching it
    /// again (`POST /api/found-albums/{id}/match`) tries them again.
    pub lookup_failed: Option<String>,
    /// Best first.
    pub suggestions: Vec<Suggestion>,
    pub release_choice: Option<ReleaseChoice>,
    pub copy_choice: Option<CopyChoice>,
    pub proposal: Proposal,
    /// What confirming made.
    pub holding_id: Option<i64>,
    pub copy_id: Option<i64>,
    pub confirmed_at: Option<DateTime<Utc>>,
    /// The latest Scan that found it.
    pub scan_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// One file of a Found album.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FoundAlbumFile {
    /// Relative to the root.
    pub path: String,
    pub kind: LibraryFileKind,
    pub size: i64,
    pub sha256: String,
    pub audio_sha256: Option<String>,
    pub audio_format: Option<String>,
    /// A track's tags, by their Vorbis comment names.
    #[schema(value_type = Vec<Object>)]
    pub tags: Vec<VorbisComment>,
    pub duration_ms: Option<i64>,
    pub sample_rate: Option<i64>,
    pub bits_per_sample: Option<i64>,
    pub channels: Option<i64>,
    pub bitrate_kbps: Option<i64>,
    pub lossless: Option<bool>,
    /// A track's disc and track numbers, from its tags, its folder or its
    /// name.
    pub disc: Option<i32>,
    pub track: Option<i32>,
    /// Whether the Agent could rewrite, move and trash it, as the last Scan
    /// found: whether it may change the entries of the file's folder.
    /// `null` when not known, from an Agent that doesn't say.
    pub writable: Option<bool>,
}

/// A Found album with its files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FoundAlbumDetail {
    #[serde(flatten)]
    pub album: FoundAlbum,
    /// Tracks by disc and number, then the cover and Extra files by path.
    pub files: Vec<FoundAlbumFile>,
}

/// A page of a library's Found albums.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct FoundAlbumPage {
    pub found_albums: Vec<FoundAlbum>,
    pub total: i64,
}

/// How to sort a library's Found albums. What one doesn't have comes last
/// either way, and those alike are by folder.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FoundAlbumSort {
    /// By folder, ignoring case.
    #[default]
    Folder,
    /// By the program that wrote its first rip log, and its version. Those
    /// without a log, or with one by a program that isn't known, come last.
    Log,
    /// By how strong the suggestion its proposal goes by is: `asc` for the
    /// weakest first.
    Strength,
    /// By the title of the Release it is proposed as, ignoring case: the
    /// suggestion's, a chosen Release's in the form the User is shown, or the
    /// tags'.
    Release,
    /// By the Copy it is proposed as: a Copy's files, a new Digital Copy, a
    /// Holding only. One that still needs a Release comes last.
    Copy,
}

impl FoundAlbumSort {
    /// As [`list`]'s query names it.
    fn name(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Log => "log",
            Self::Strength => "strength",
            Self::Release => "release",
            Self::Copy => "copy",
        }
    }
}

/// What to list.
#[derive(Debug, Default, Deserialize, ToSchema, utoipa::IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct FoundAlbumFilter {
    /// Only these; left out, every state.
    #[serde(default)]
    pub state: Option<FoundAlbumState>,
    /// `true`: only those with a suggestion; `false`: only those matching
    /// found nothing for (matched, without suggestions).
    #[serde(default)]
    pub suggested: Option<bool>,
    /// Only those whose best suggestion is this strong.
    #[serde(default)]
    pub strength: Option<Strength>,
    /// Only those whose folder, title or album artist, or whose proposed
    /// Release's title or Artist, contains this, ignoring case and accents:
    /// the suggestion the proposal goes by as its source has it, and a
    /// Release that is here by its Original and Variants too (#1236).
    #[serde(default)]
    pub q: Option<String>,
    /// What to sort by (#1236). `folder` by default.
    #[serde(default)]
    pub sort: Option<FoundAlbumSort>,
    /// `asc` by default.
    #[serde(default)]
    pub order: Option<Order>,
    /// 1 to 500; default 100.
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

pub(crate) struct AlbumRow {
    pub id: i64,
    pub media_library_id: i64,
    pub folder: String,
    pub own_folder: bool,
    pub state: FoundAlbumState,
    pub title: Option<String>,
    pub album_artist: Option<String>,
    pub track_count: i32,
    pub disc_count: i32,
    pub duration_ms: i64,
    pub size: i64,
    pub formats: Vec<String>,
    pub matched_at: Option<DateTime<Utc>>,
    pub lookup_failed: Option<String>,
    pub logs: Json<Vec<FoundLog>>,
    pub suggestions: Option<Json<Vec<Suggestion>>>,
    pub release_choice: Option<Json<ReleaseChoice>>,
    pub copy_choice: Option<Json<CopyChoice>>,
    pub holding_id: Option<i64>,
    pub copy_id: Option<i64>,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub scan_id: Option<i64>,
    pub collection_id: Option<i64>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// The proposal for `row`, as the module docs say.
async fn propose(db: &mut PgConnection, row: &AlbumRow) -> sqlx::Result<Proposal> {
    let suggestions = row.suggestions.as_ref().map(|s| &s.0[..]).unwrap_or(&[]);
    let best = suggestions.first();
    let release = row
        .release_choice
        .as_ref()
        .map(|choice| choice.0.clone())
        .or_else(|| {
            best.map(
                |best| match (best.release_id, best.musicbrainz_id, best.discogs_id) {
                    (Some(release_id), _, _) => ReleaseChoice::Release { release_id },
                    (None, Some(musicbrainz_id), _) => {
                        ReleaseChoice::Musicbrainz { musicbrainz_id }
                    }
                    (None, None, Some(discogs_id)) => ReleaseChoice::Discogs { discogs_id },
                    (None, None, None) => ReleaseChoice::Tags,
                },
            )
        });
    let strong =
        row.release_choice.is_none() && best.is_some_and(|best| best.strength == Strength::Strong);
    let copy = match &row.copy_choice {
        Some(choice) => choice.0.clone(),
        None => {
            let physical = match &release {
                Some(ReleaseChoice::Release { release_id }) => {
                    sqlx::query_scalar!(
                        "SELECT id FROM copies WHERE release_id = $1 AND kind = 'physical'
                     ORDER BY id LIMIT 1",
                        release_id
                    )
                    .fetch_optional(&mut *db)
                    .await?
                }
                _ => None,
            };
            match (physical, row.collection_id) {
                (Some(copy_id), _) => CopyChoice::FilesOfCopy { copy_id },
                (None, Some(collection_id)) => CopyChoice::NewDigitalCopy { collection_id },
                (None, None) => CopyChoice::HoldingOnly,
            }
        }
    };
    Ok(Proposal {
        release,
        copy,
        strong,
    })
}

pub(crate) async fn complete(db: &mut PgConnection, row: AlbumRow) -> sqlx::Result<FoundAlbum> {
    let proposal = propose(db, &row).await?;
    Ok(FoundAlbum {
        id: row.id,
        media_library_id: row.media_library_id,
        folder: row.folder,
        own_folder: row.own_folder,
        state: row.state,
        title: row.title,
        album_artist: row.album_artist,
        track_count: row.track_count,
        disc_count: row.disc_count,
        duration_ms: row.duration_ms,
        size: row.size,
        formats: row.formats,
        logs: row.logs.0,
        matched: row.matched_at.is_some(),
        lookup_failed: row.lookup_failed,
        suggestions: row.suggestions.map(|s| s.0).unwrap_or_default(),
        release_choice: row.release_choice.map(|c| c.0),
        copy_choice: row.copy_choice.map(|c| c.0),
        proposal,
        holding_id: row.holding_id,
        copy_id: row.copy_id,
        confirmed_at: row.confirmed_at,
        scan_id: row.scan_id,
        created_at: row.created_at,
        updated_at: row.updated_at,
    })
}

/// The row of the Found album `id`, with its library's latest Scan's
/// Collection; locked `FOR UPDATE` with `lock`.
pub(crate) async fn row(
    db: &mut PgConnection,
    id: i64,
    lock: bool,
) -> sqlx::Result<Option<AlbumRow>> {
    if lock {
        sqlx::query_scalar!("SELECT id FROM found_albums WHERE id = $1 FOR UPDATE", id)
            .fetch_optional(&mut *db)
            .await?;
    }
    sqlx::query_as!(
        AlbumRow,
        r#"SELECT f.id, f.media_library_id, f.folder, f.own_folder,
                  f.state AS "state: FoundAlbumState", f.title, f.album_artist, f.track_count,
                  f.disc_count, f.duration_ms, f.size, f.formats, f.matched_at, f.lookup_failed,
                  f.logs AS "logs: Json<Vec<FoundLog>>",
                  f.suggestions AS "suggestions: Json<Vec<Suggestion>>",
                  f.release_choice AS "release_choice: Json<ReleaseChoice>",
                  f.copy_choice AS "copy_choice: Json<CopyChoice>",
                  f.holding_id, f.copy_id, f.confirmed_at, f.scan_id,
                  (SELECT s.collection_id FROM scans s WHERE s.id = f.scan_id) AS collection_id,
                  f.created_at, f.updated_at
           FROM found_albums f WHERE f.id = $1"#,
        id
    )
    .fetch_optional(db)
    .await
}

/// The Found album `id`, with its files. `NotFound` without one.
pub async fn get(db: &PgPool, id: i64) -> Result<FoundAlbumDetail, ApiError> {
    let mut conn = db.acquire().await?;
    let row = row(&mut conn, id, false).await?.ok_or(ApiError::NotFound)?;
    let album = complete(&mut conn, row).await?;
    let files = files(&mut conn, id).await?;
    Ok(FoundAlbumDetail { album, files })
}

/// The files of the Found album `id`, tracks first by disc and number.
pub(crate) async fn files(db: &mut PgConnection, id: i64) -> sqlx::Result<Vec<FoundAlbumFile>> {
    let rows = sqlx::query!(
        r#"SELECT path, kind AS "kind: LibraryFileKind", size, sha256, audio_sha256, audio_format,
                  tags AS "tags: Json<Vec<VorbisComment>>",
                  audio AS "audio: Json<AudioProperties>", disc, track, writable
           FROM found_album_files WHERE found_album_id = $1
           ORDER BY kind <> 'track', disc NULLS LAST, track NULLS LAST, path COLLATE "C""#,
        id
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let audio = row.audio.map(|audio| audio.0);
            FoundAlbumFile {
                path: row.path,
                kind: row.kind,
                size: row.size,
                sha256: row.sha256,
                audio_sha256: row.audio_sha256,
                audio_format: row.audio_format,
                tags: row.tags.0,
                duration_ms: audio.as_ref().map(|a| a.duration_ms as i64),
                sample_rate: audio.as_ref().and_then(|a| a.sample_rate).map(i64::from),
                bits_per_sample: audio
                    .as_ref()
                    .and_then(|a| a.bits_per_sample)
                    .map(i64::from),
                channels: audio.as_ref().and_then(|a| a.channels).map(i64::from),
                bitrate_kbps: audio.as_ref().and_then(|a| a.bitrate_kbps).map(i64::from),
                lossless: audio.as_ref().and_then(|a| a.lossless),
                disc: row.disc,
                track: row.track,
                writable: row.writable,
            }
        })
        .collect())
}

/// The library `library_id`'s Found albums `filter` asks for, by folder
/// unless it says otherwise, with titles sorted as `preferences` show them.
/// `NotFound` without the library.
pub async fn list(
    db: &PgPool,
    preferences: &Preferences,
    library_id: i64,
    filter: &FoundAlbumFilter,
) -> Result<FoundAlbumPage, ApiError> {
    let limit = filter.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest("limit is 1 to 500".to_owned()));
    }
    let offset = filter.offset.unwrap_or(0).max(0);
    let mut conn = db.acquire().await?;
    sqlx::query_scalar!("SELECT id FROM media_libraries WHERE id = $1", library_id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or(ApiError::NotFound)?;
    let q = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let strength = filter.strength.map(|s| {
        serde_json::to_value(s)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    });
    let sort = filter.sort.unwrap_or_default();
    let named = match q {
        Some(q) => releases::named(&mut conn, q).await?,
        None => Vec::new(),
    };
    let tags = match sort {
        FoundAlbumSort::Release => title_tags(&mut conn, preferences).await?,
        _ => Vec::new(),
    };
    // `goes_by` is the suggestion the proposal goes by: the best one, or the
    // one of the Release an Administrator chose, if it was suggested.
    // `release_id` is the proposed Release when it is here ([`propose`]).
    let found = sqlx::query!(
        r#"WITH matched AS (
               SELECT id, folder, key.number, key.words FROM found_albums f
               CROSS JOIN LATERAL (
                   SELECT CASE WHEN f.release_choice IS NULL THEN f.suggestions -> 0
                               ELSE (SELECT s FROM jsonb_array_elements(f.suggestions)
                                                WITH ORDINALITY AS o(s, n)
                                     WHERE CASE f.release_choice ->> 'from'
                                               WHEN 'release' THEN
                                                   s -> 'release_id' = f.release_choice -> 'release_id'
                                               WHEN 'musicbrainz' THEN
                                                   s -> 'musicbrainz_id' = f.release_choice -> 'musicbrainz_id'
                                               WHEN 'discogs' THEN
                                                   s -> 'discogs_id' = f.release_choice -> 'discogs_id'
                                           END
                                     ORDER BY n LIMIT 1)
                          END AS goes_by
               ) g
               CROSS JOIN LATERAL (
                   SELECT (CASE WHEN f.release_choice IS NULL THEN g.goes_by
                                ELSE f.release_choice END ->> 'release_id')::bigint AS release_id
               ) p
               CROSS JOIN LATERAL (
                   SELECT CASE $8::text
                              WHEN 'strength' THEN
                                  array_position('{weak,good,strong}', g.goes_by ->> 'strength')
                              WHEN 'copy' THEN
                                  CASE WHEN f.state = 'pending' AND f.release_choice IS NULL
                                            AND g.goes_by IS NULL THEN NULL
                                       ELSE array_position(
                                           '{files_of_copy,new_digital_copy,holding_only}',
                                           coalesce(f.copy_choice ->> 'kind',
                                               CASE WHEN EXISTS (SELECT 1 FROM copies c
                                                                 WHERE c.release_id = p.release_id
                                                                   AND c.kind = 'physical')
                                                        THEN 'files_of_copy'
                                                    WHEN EXISTS (SELECT 1 FROM scans s
                                                                 WHERE s.id = f.scan_id
                                                                   AND s.collection_id IS NOT NULL)
                                                        THEN 'new_digital_copy'
                                                    ELSE 'holding_only' END))
                                  END
                          END AS number,
                          CASE $8
                              WHEN 'log' THEN lower(concat_ws(' ', f.logs -> 0 -> 'log' ->> 'engine',
                                                              f.logs -> 0 -> 'log' ->> 'engine_version'))
                              WHEN 'release' THEN lower(coalesce(
                                  g.goes_by ->> 'title',
                                  (SELECT coalesce(
                                       (SELECT v.value FROM text_variants v
                                        WHERE v.text_id = t.id AND v.tag = ANY($10::text[])
                                        ORDER BY array_position($10, v.tag) LIMIT 1), t.original)
                                   FROM releases r JOIN texts t ON t.id = r.title_id
                                   WHERE r.id = p.release_id),
                                  CASE WHEN f.release_choice ->> 'from' = 'tags' THEN f.title END))
                          END AS words
               ) key
               WHERE media_library_id = $1
                 AND ($2::found_album_state IS NULL OR state = $2)
                 AND ($3::boolean IS NULL
                      OR ($3 AND jsonb_array_length(coalesce(suggestions, '[]')) > 0)
                      OR (NOT $3 AND matched_at IS NOT NULL
                          AND jsonb_array_length(coalesce(suggestions, '[]')) = 0))
                 AND ($4::text IS NULL OR suggestions -> 0 ->> 'strength' = $4)
                 -- Folded together: folding is what costs, and it is by the call.
                 AND ($5::text IS NULL
                      OR p.release_id = ANY($11::bigint[])
                      OR strpos(search_fold(concat_ws(E'\n', folder, title, album_artist,
                                                      g.goes_by ->> 'title', g.goes_by ->> 'artist')),
                                (SELECT search_fold($5))) > 0)
           )
           SELECT ARRAY(SELECT id FROM matched
                        ORDER BY number IS NULL,
                                 CASE WHEN $9 THEN -number ELSE number END,
                                 CASE WHEN NOT $9 THEN nullif(words, '') END,
                                 CASE WHEN $9 THEN nullif(words, '') END DESC NULLS LAST,
                                 CASE WHEN $8 = 'folder' AND $9 THEN lower(folder) END DESC,
                                 lower(folder), id LIMIT $6 OFFSET $7)
                      AS "ids!",
                  (SELECT count(*) FROM matched) AS "total!""#,
        library_id,
        filter.state as Option<FoundAlbumState>,
        filter.suggested,
        strength,
        q,
        limit,
        offset,
        sort.name(),
        filter.order == Some(Order::Desc),
        &tags,
        &named,
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut albums = Vec::with_capacity(found.ids.len());
    for id in found.ids {
        if let Some(row) = row(&mut conn, id, false).await? {
            albums.push(complete(&mut conn, row).await?);
        }
    }
    Ok(FoundAlbumPage {
        found_albums: albums,
        total: found.total,
    })
}

/// Ignore the Found album `id` (`ignore`), or wait for review again.
/// `NotFound` without it; `Conflict` for one confirmed.
pub async fn set_ignored(db: &PgPool, id: i64, ignore: bool) -> Result<FoundAlbum, ApiError> {
    let mut tx = db.begin().await?;
    let row = row(&mut tx, id, true).await?.ok_or(ApiError::NotFound)?;
    if row.state == FoundAlbumState::Confirmed {
        return Err(ApiError::Conflict(format!(
            "Found album {id} was confirmed already, as Holding {}",
            row.holding_id
                .map_or_else(|| "(gone)".to_owned(), |h| h.to_string())
        )));
    }
    let state = if ignore {
        FoundAlbumState::Ignored
    } else {
        FoundAlbumState::Pending
    };
    sqlx::query!(
        "UPDATE found_albums SET state = $2, updated_at = now() WHERE id = $1",
        id,
        state as FoundAlbumState
    )
    .execute(&mut *tx)
    .await?;
    let row = super::albums::row(&mut tx, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    let album = complete(&mut tx, row).await?;
    tx.commit().await?;
    Ok(album)
}

/// What an Administrator chooses for a Found album: each replaces what was
/// chosen before; `null` (or left out) goes back to the suggestion and
/// proposal.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct FoundAlbumChoice {
    #[serde(default)]
    pub release: Option<ReleaseChoice>,
    #[serde(default)]
    pub copy: Option<CopyChoice>,
}

/// Which of each album's own choices [`choose`] leaves as they are.
#[derive(Debug, Clone, Copy, Default)]
pub struct Keep {
    pub release: bool,
    pub copy: bool,
}

/// Choose for the Found albums `ids`: the Release and Copy `choice` says,
/// but those `keep` says to leave as each album has them.
/// `NotFound` if any isn't one of the library's; `Conflict` for one that
/// isn't waiting for review; `BadRequest` for a Release, Copy or
/// Collection that doesn't exist.
pub async fn choose(
    db: &PgPool,
    ids: &[i64],
    choice: &FoundAlbumChoice,
    keep: Keep,
) -> Result<Vec<FoundAlbum>, ApiError> {
    let mut tx = db.begin().await?;
    if let Some(ReleaseChoice::Release { release_id }) = &choice.release {
        sqlx::query_scalar!("SELECT id FROM releases WHERE id = $1", release_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::BadRequest(format!("there is no Release {release_id}")))?;
    }
    match &choice.copy {
        Some(CopyChoice::FilesOfCopy { copy_id }) => {
            sqlx::query_scalar!(
                "SELECT id FROM copies WHERE id = $1 AND kind = 'physical'",
                copy_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::BadRequest(format!("there is no physical Copy {copy_id}")))?;
        }
        Some(CopyChoice::NewDigitalCopy { collection_id }) => {
            sqlx::query_scalar!("SELECT id FROM collections WHERE id = $1", collection_id)
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    ApiError::BadRequest(format!("there is no Collection {collection_id}"))
                })?;
        }
        _ => {}
    }
    let mut albums = Vec::with_capacity(ids.len());
    for &id in ids {
        let row = row(&mut tx, id, true).await?.ok_or(ApiError::NotFound)?;
        if row.state != FoundAlbumState::Pending {
            return Err(ApiError::Conflict(format!(
                "Found album {id} isn't waiting for review"
            )));
        }
        sqlx::query!(
            "UPDATE found_albums
             SET release_choice = CASE WHEN $4 THEN release_choice ELSE $2 END,
                 copy_choice = CASE WHEN $5 THEN copy_choice ELSE $3 END, updated_at = now()
             WHERE id = $1",
            id,
            choice.release.as_ref().map(Json) as _,
            choice.copy.as_ref().map(Json) as _,
            keep.release,
            keep.copy,
        )
        .execute(&mut *tx)
        .await?;
        let row = super::albums::row(&mut tx, id, false)
            .await?
            .ok_or(ApiError::NotFound)?;
        albums.push(complete(&mut tx, row).await?);
    }
    tx.commit().await?;
    Ok(albums)
}

/// A rip log among a Found album's files, read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FoundLog {
    /// Relative to the root.
    pub path: String,
    /// The MusicBrainz disc ID of its TOC, if it has one.
    pub disc_id: Option<String>,
    /// Its TOC as MusicBrainz's `toc` parameter takes it.
    pub musicbrainz_toc: Option<String>,
    /// What it claims.
    pub log: super::logs::RipLog,
}

/// The logs among `group`'s files: each `.log` or `.accurip` with text
/// that reads as one.
fn found_logs(group: &Group) -> Vec<FoundLog> {
    group
        .files
        .iter()
        .filter_map(|member| found_log(&member.file.path, member.file.text.as_deref()?))
        .collect()
}

/// The file at `path` with `text`, read, if it is a log.
fn found_log(path: &str, text: &str) -> Option<FoundLog> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if !(lower.ends_with(".log") || lower.ends_with(".accurip")) {
        return None;
    }
    let log = super::logs::parse(name, text)?;
    let ids = log.disc_id();
    Some(FoundLog {
        path: path.to_owned(),
        disc_id: ids.as_ref().map(|(id, _)| id.clone()),
        musicbrainz_toc: ids.map(|(_, toc)| toc),
        log,
    })
}

/// The Found album `id`'s logs, read again from the text its files keep,
/// and stored as its `logs` if they read otherwise now. What a Scan stored
/// is what the parser of its day made of them, and a Scan doesn't read an
/// album's logs again unless its files changed, so whatever decides by the
/// logs (matching, checking an Imported Rip) reads them here, and a fixed
/// parser (#579) reaches albums found before it.
pub async fn reread_logs(conn: &mut PgConnection, id: i64) -> sqlx::Result<Vec<FoundLog>> {
    let files = sqlx::query!(
        r#"SELECT path, text AS "text!" FROM found_album_files
           WHERE found_album_id = $1 AND text IS NOT NULL ORDER BY path"#,
        id
    )
    .fetch_all(&mut *conn)
    .await?;
    let logs: Vec<FoundLog> = files
        .iter()
        .filter_map(|file| found_log(&file.path, &file.text))
        .collect();
    sqlx::query!(
        "UPDATE found_albums SET logs = $2 WHERE id = $1 AND logs IS DISTINCT FROM $2",
        id,
        Json(&logs) as _
    )
    .execute(&mut *conn)
    .await?;
    Ok(logs)
}

/// A file of a group as `found_album_files` takes it.
#[derive(Serialize)]
struct MemberRow<'a> {
    path: &'a str,
    kind: LibraryFileKind,
    size: i64,
    sha256: &'a str,
    audio_sha256: Option<&'a str>,
    audio_format: Option<&'a str>,
    tags: &'a [VorbisComment],
    audio: Option<&'a AudioProperties>,
    disc: Option<i32>,
    track: Option<i32>,
    text: Option<&'a str>,
}

/// What a group is, for listing: its tags' album and artist, counts and
/// formats, and the digest of its files.
struct Described {
    title: Option<String>,
    album_artist: Option<String>,
    track_count: i32,
    disc_count: i32,
    duration_ms: i64,
    size: i64,
    formats: Vec<String>,
    digest: String,
}

fn describe(group: &Group) -> Described {
    let tracks: Vec<&grouping::Member> = group
        .files
        .iter()
        .filter(|member| member.kind == LibraryFileKind::Track)
        .collect();
    let tags_of = || tracks.iter().map(|member| &member.file.tags[..]);
    let title = tags::most_common(tags_of(), tags::ALBUM).or_else(|| {
        (group.own_folder && !group.folder.is_empty()).then(|| {
            group
                .folder
                .rsplit('/')
                .next()
                .unwrap_or(&group.folder)
                .to_owned()
        })
    });
    let signals = tags::Signals::of(tracks.iter().map(|member| (&member.file.tags[..], None)));
    let album_artist = signals.artist.or_else(|| {
        let artists: std::collections::BTreeSet<String> = tracks
            .iter()
            .filter_map(|member| tags::first(&member.file.tags, tags::ARTIST))
            .map(tags::fold)
            .collect();
        (artists.len() > 1).then(|| "Various Artists".to_owned())
    });
    let mut formats: Vec<String> = tracks
        .iter()
        .filter_map(|member| {
            member
                .file
                .audio_format
                .clone()
                .or_else(|| grouping::extension(&member.file.path))
        })
        .collect();
    formats.sort();
    formats.dedup();
    let discs: std::collections::BTreeSet<i32> = tracks
        .iter()
        .map(|member| member.disc.unwrap_or(1))
        .collect();
    let mut hasher = sha2::Sha256::new();
    let mut paths: Vec<(&str, &str)> = group
        .files
        .iter()
        .map(|member| (member.file.path.as_str(), member.file.sha256.as_str()))
        .collect();
    paths.sort();
    for (path, sha) in paths {
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(sha.as_bytes());
        hasher.update(b"\n");
    }
    Described {
        title,
        album_artist,
        track_count: tracks.len() as i32,
        disc_count: discs.len() as i32,
        duration_ms: tracks
            .iter()
            .filter_map(|member| member.file.audio.as_ref())
            .map(|audio| audio.duration_ms as i64)
            .sum(),
        size: group.files.iter().map(|member| member.file.size).sum(),
        formats,
        digest: hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    }
}

/// Make the Found albums of the library `library_id` what `unknown` (the
/// files the Scan `scan_id` found that no Holding has) groups into; see
/// the module docs. Counts go in `summary`.
pub(super) async fn regroup(
    tx: &mut PgConnection,
    scan_id: i64,
    library_id: i64,
    unknown: &[FoundFile],
    summary: &mut ScanSummary,
) -> Result<(), ApiError> {
    let groups = grouping::group(unknown);
    let grouped: usize = groups.iter().map(|group| group.files.len()).sum();
    summary.unclaimed = (unknown.len() - grouped) as i64;
    let existing = sqlx::query!(
        r#"SELECT id, folder, album_key, state AS "state: FoundAlbumState", files_digest,
                  holding_id
           FROM found_albums WHERE media_library_id = $1 ORDER BY id FOR UPDATE"#,
        library_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut by_place: std::collections::HashMap<(String, String), _> = existing
        .into_iter()
        .map(|row| ((row.folder.to_lowercase(), row.album_key.clone()), row))
        .collect();
    for group in &groups {
        let described = describe(group);
        let place = (group.folder.to_lowercase(), group.album_key.clone());
        let label = if group.folder.is_empty() {
            "the Media library's root".to_owned()
        } else {
            group.folder.clone()
        };
        // Not where it was, but the same files: the same album, whose
        // place changed (loose files that have the folder to themselves
        // now, say). It keeps its state and choices.
        let existing = by_place.remove(&place).or_else(|| {
            let key = by_place
                .iter()
                .find(|(_, row)| row.files_digest == described.digest)
                .map(|(key, _)| key.clone())?;
            by_place.remove(&key)
        });
        if let Some(row) = &existing
            && (row.folder != group.folder || row.album_key != group.album_key)
        {
            sqlx::query!(
                "UPDATE found_albums SET folder = $2, album_key = $3, updated_at = now()
                 WHERE id = $1",
                row.id,
                group.folder,
                group.album_key,
            )
            .execute(&mut *tx)
            .await?;
        }
        let (id, refill, new) = match existing {
            None => {
                let id = sqlx::query_scalar!(
                    "INSERT INTO found_albums (media_library_id, folder, album_key, own_folder,
                                               scan_id)
                     VALUES ($1, $2, $3, $4, $5) RETURNING id",
                    library_id,
                    group.folder,
                    group.album_key,
                    group.own_folder,
                    scan_id,
                )
                .fetch_one(&mut *tx)
                .await?;
                (id, true, true)
            }
            Some(row) => match row.state {
                FoundAlbumState::Ignored => {
                    summary.ignored_albums += 1;
                    (row.id, row.files_digest != described.digest, false)
                }
                FoundAlbumState::Confirmed if row.holding_id.is_some() => {
                    // Its files are its Holding's now: these are others,
                    // in a folder of the same name (loose files, say).
                    // Waiting for review as a new album of their own would
                    // need a place of their own; leave them.
                    summary.unclaimed += group.files.len() as i64;
                    continue;
                }
                FoundAlbumState::Pending if row.files_digest == described.digest => {
                    summary.unchanged_albums += 1;
                    (row.id, false, false)
                }
                _ => (row.id, true, false),
            },
        };
        sqlx::query!(
            "UPDATE found_albums SET scan_id = $2, own_folder = $3, updated_at = now()
             WHERE id = $1",
            id,
            scan_id,
            group.own_folder
        )
        .execute(&mut *tx)
        .await?;
        if !refill {
            continue;
        }
        // Found with other files (or the first time): matched again, and
        // waiting again, unless an Administrator ignored it.
        sqlx::query!(
            "UPDATE found_albums
             SET state = CASE WHEN state = 'ignored' THEN state ELSE 'pending' END,
                 title = $2, album_artist = $3, track_count = $4, disc_count = $5,
                 duration_ms = $6, size = $7, formats = $8, files_digest = $9,
                 suggestions = NULL, matched_at = NULL, lookup_failed = NULL, holding_id = NULL,
                 copy_id = NULL,
                 confirmed_by = NULL, confirmed_at = NULL, updated_at = now()
             WHERE id = $1",
            id,
            described.title,
            described.album_artist,
            described.track_count,
            described.disc_count,
            described.duration_ms,
            described.size,
            &described.formats,
            described.digest,
        )
        .execute(&mut *tx)
        .await?;
        sqlx::query!(
            "DELETE FROM found_album_files WHERE found_album_id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        let rows: Vec<MemberRow> = group
            .files
            .iter()
            .map(|member| MemberRow {
                path: &member.file.path,
                kind: member.kind,
                size: member.file.size,
                sha256: &member.file.sha256,
                audio_sha256: member.file.audio_sha256.as_deref(),
                audio_format: member.file.audio_format.as_deref(),
                tags: &member.file.tags,
                audio: member.file.audio.as_ref(),
                disc: member.disc,
                track: member.track,
                text: member.file.text.as_deref(),
            })
            .collect();
        sqlx::query!(
            r#"INSERT INTO found_album_files (found_album_id, path, kind, size, sha256,
                                              audio_sha256, audio_format, tags, audio, disc, track,
                                              text)
               SELECT $1, f.path, f.kind, f.size, f.sha256, f.audio_sha256, f.audio_format,
                      coalesce(f.tags, '[]'), f.audio, f.disc, f.track, f.text
               FROM jsonb_to_recordset($2) AS f(path text, kind library_file_kind, size bigint,
                                                sha256 text, audio_sha256 text,
                                                audio_format text, tags jsonb, audio jsonb,
                                                disc integer, track integer, text text)"#,
            id,
            Json(&rows) as _,
        )
        .execute(&mut *tx)
        .await?;
        let logs = found_logs(group);
        sqlx::query!(
            "UPDATE found_albums SET logs = $2 WHERE id = $1",
            id,
            Json(&logs) as _
        )
        .execute(&mut *tx)
        .await?;
        summary.found_albums += 1;
        let what = format!(
            "{} track{}{}",
            described.track_count,
            if described.track_count == 1 { "" } else { "s" },
            described
                .title
                .as_deref()
                .map(|title| format!(", {title}"))
                .unwrap_or_default()
        );
        insert_change(
            tx,
            scan_id,
            &Change {
                kind: ChangeKind::Found,
                holding_id: None,
                release_id: None,
                path: Some(group.folder.clone()),
                from_path: None,
                message: if new {
                    format!("Found album in {label}: {what}")
                } else {
                    format!("Found album in {label} found again with other files: {what}")
                },
            },
            Some(id),
        )
        .await?;
    }
    // Those not found any more: their files are gone. One confirmed whose
    // Holding is still there is that Holding's history, and stays.
    for row in by_place.into_values() {
        if row.state == FoundAlbumState::Confirmed && row.holding_id.is_some() {
            continue;
        }
        sqlx::query!("DELETE FROM found_albums WHERE id = $1", row.id)
            .execute(&mut *tx)
            .await?;
        summary.gone_albums += 1;
        insert_change(
            tx,
            scan_id,
            &Change {
                kind: ChangeKind::Gone,
                holding_id: None,
                release_id: None,
                path: Some(row.folder.clone()),
                from_path: None,
                message: format!(
                    "Found album in {} is gone: its files aren't there",
                    row.folder
                ),
            },
            Some(row.id),
        )
        .await?;
    }
    // Whether the Agent could change each file, as this Scan found it
    // (#1095): an album whose files are the same keeps its rows, so this
    // replaces it on them too. A confirmed one's files are its Holding's.
    sqlx::query!(
        "UPDATE found_album_files f SET writable = s.writable
         FROM found_albums a, scan_files s
         WHERE a.id = f.found_album_id AND a.media_library_id = $2 AND a.state <> 'confirmed'
           AND s.scan_id = $1 AND s.path = f.path
           AND f.writable IS DISTINCT FROM s.writable",
        scan_id,
        library_id,
    )
    .execute(&mut *tx)
    .await?;
    Ok(())
}
