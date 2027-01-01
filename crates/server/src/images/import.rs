//! Importing a Release's images from its sources: the Cover Art Archive,
//! for its MusicBrainz release, and its Discogs release.
//!
//! Each source's images are first listed as [`SourceImage`]s, with the kind
//! (and Medium) each would become and whether the Release has it already;
//! then the chosen ones, or all of them, are downloaded and added in the
//! source's order ([`import`]). An image the Release has (by the source's
//! id, or by its bytes) is skipped; one that fails to download or decode is
//! reported, and the rest go on.
//!
//! **The Cover Art Archive.** Types map as `cover_art_archive::kind` says.
//! A disc (`Medium`) goes to the Release's only Medium, or to the one its
//! comment names ("Disc 2"), else to the Release. The image is downloaded
//! as uploaded, or, when that is over the size limit, as the archive's
//! largest thumbnail (1200 pixels).
//!
//! **Discogs.** The `primary` image is the front, every `secondary` one
//! `other`: Discogs says nothing more. Its id is the file its URL names
//! (`R-7789130-1713590211-6918.jpeg`), since the URLs themselves are signed
//! and may change.
//!
//! **Apple Music** (`apple_music`, #436). The candidates are albums, not one
//! release's images: those with the Release's barcode, then those Apple finds
//! by its artist and title, in a storefront (`apple_music::storefront`), each
//! with its details (`album`) for the User to tell them apart. Each is a
//! front; the User picks, and an import of `"all"` is refused. An import
//! looks the picked albums up again by id, in the storefront they were
//! listed from, and downloads each one's artwork at its largest
//! (`apple_music::LARGE`, or `FALLBACK` when that is over the size limit).
//!
//! **The front.** A source's front becomes the Release's front when it has
//! none, or when the import says `set_front` (and the old one becomes
//! `other`); otherwise it comes in as `other`. Of several Apple Music
//! albums, only the first so becomes the front.

use std::collections::HashMap;

use base64::Engine;
use serde::{Deserialize, Deserializer, Serialize, de};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    Changed, Download, DownloadError, Image, ImageKind, ImageSource, NewImage, add,
    apple_music::{self, FoundBy},
    cover_art_archive,
};
use crate::{AppState, auth::User, discogs, error::ApiError, releases};

/// One image a source has for the Release, before it is imported.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SourceImage {
    /// The source's id for it, to choose it by.
    #[schema(example = "34513403509")]
    pub source_id: String,
    /// What it would become. A front the Release won't take (it has one,
    /// and the import doesn't say `set_front`) comes in as `other`.
    pub kind: ImageKind,
    /// The Medium it would belong to, if any.
    pub medium_id: Option<i64>,
    /// The source's types for it, as the source names them (the Cover Art
    /// Archive's `Front`, `Obi`, …; Discogs' `primary` or `secondary`).
    pub types: Vec<String>,
    pub comment: Option<String>,
    /// The source's own thumbnail, to show before importing.
    pub thumbnail_url: Option<String>,
    /// The image itself, at the source.
    pub image_url: String,
    /// In pixels, when the source says.
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// The Release's image of it, when it has been imported.
    pub image_id: Option<i64>,
    /// For Apple Music, the album it is the artwork of; `null` otherwise.
    pub album: Option<SourceAlbum>,
}

/// An album on Apple Music whose artwork a candidate is, for the User to
/// tell it from the others.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SourceAlbum {
    pub title: String,
    pub artist: String,
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    /// The storefront it was found in, such as `jp`.
    #[schema(example = "jp")]
    pub storefront: String,
    pub found_by: FoundBy,
}

/// The images a source has for a Release.
#[derive(Debug, Serialize, ToSchema)]
pub struct SourceImageList {
    pub source: ImageSource,
    pub images: Vec<SourceImage>,
    /// For Apple Music, the storefront asked (the Release's country's, the
    /// one asked for, or the default); `null` for the other sources.
    pub storefront: Option<String>,
}

/// Which of a source's images to import.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportImages {
    /// `"all"`, or the `source_id`s of those to import.
    pub images: Selection,
    /// Make the source's front the Release's even when it has one (which
    /// becomes `other`). Left out, the source's front is the Release's only
    /// when it has none.
    #[serde(default)]
    pub set_front: bool,
    /// For Apple Music, the storefront the albums were listed from (their
    /// `album.storefront`). Left out, the Release's country's, else the
    /// default.
    #[serde(default)]
    pub storefront: Option<String>,
}

/// `"all"`, or the source ids of the images to import.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
#[schema(as = ImageSelection)]
pub enum Selection {
    All(AllImages),
    Some(Vec<String>),
}

/// `"all"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = ImageSelectionAll)]
pub enum AllImages {
    All,
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(all) if all == "all" => Ok(Self::All(AllImages::All)),
            serde_json::Value::Array(_) => serde_json::from_value(value)
                .map(Self::Some)
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom(
                "images is \"all\" or a list of the source's ids, such as [\"34513403509\"]",
            )),
        }
    }
}

/// Why an image wasn't imported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SkipReason {
    /// The Release has it already, from this source or with the same bytes.
    AlreadyThere,
    /// It couldn't be downloaded, or isn't an image that can be kept (over
    /// the size limit, not a JPEG, PNG, WebP or GIF, or broken).
    Failed,
}

/// An image that wasn't imported, and why.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SkippedImage {
    pub source_id: String,
    pub reason: SkipReason,
    pub message: String,
}

/// What an import did.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImportResult {
    /// The images added, in the order they were.
    pub added: Vec<Image>,
    pub skipped: Vec<SkippedImage>,
}

/// An image to fetch: where, and what it becomes.
struct Candidate {
    listed: SourceImage,
    /// Tried when the image is over the size limit.
    fallback_url: Option<String>,
}

/// The Release's images of `source`, by the source's id.
async fn imported(
    db: &PgPool,
    release_id: i64,
    source: ImageSource,
) -> sqlx::Result<HashMap<String, i64>> {
    let rows = sqlx::query!(
        r#"SELECT id, source_id AS "source_id!" FROM release_images
           WHERE release_id = $1 AND source = $2 AND source_id IS NOT NULL"#,
        release_id,
        source as ImageSource,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.source_id, row.id))
        .collect())
}

/// The Release's Media ids by position. `NotFound` without the Release.
async fn media(db: &PgPool, release_id: i64) -> Result<HashMap<i16, i64>, ApiError> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM releases WHERE id = $1) AS "exists!""#,
        release_id
    )
    .fetch_one(db)
    .await?;
    if !exists {
        return Err(ApiError::NotFound);
    }
    let rows = sqlx::query!(
        "SELECT id, position FROM media WHERE release_id = $1",
        release_id
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.position, row.id)).collect())
}

// --- The Cover Art Archive ---

async fn cover_art_archive_candidates(
    state: &AppState,
    release_id: i64,
) -> Result<Vec<Candidate>, ApiError> {
    let media = media(&state.db, release_id).await?;
    let mbid: Option<Uuid> = sqlx::query_scalar!(
        "SELECT musicbrainz_id FROM releases WHERE id = $1",
        release_id
    )
    .fetch_one(&state.db)
    .await?;
    let Some(mbid) = mbid else {
        return Err(ApiError::Conflict(
            "the Release isn't linked to a MusicBrainz release".to_owned(),
        ));
    };
    let listing = state.cover_art_archive.release(mbid).await?;
    let imported = imported(&state.db, release_id, ImageSource::CoverArtArchive).await?;
    Ok(listing
        .images
        .iter()
        .map(|image| {
            let kind = cover_art_archive::kind(image);
            let comment = image.comment();
            let medium_id = match kind {
                ImageKind::Cd if media.len() == 1 => media.values().next().copied(),
                ImageKind::Cd => comment
                    .as_deref()
                    .and_then(cover_art_archive::medium_in_comment)
                    .and_then(|position| media.get(&position).copied()),
                _ => None,
            };
            Candidate {
                listed: SourceImage {
                    source_id: image.id.clone(),
                    kind,
                    medium_id,
                    types: image.types.clone(),
                    comment,
                    thumbnail_url: image.small_thumbnail(),
                    image_url: cover_art_archive::secure(&image.image),
                    width: None,
                    height: None,
                    image_id: imported.get(&image.id).copied(),
                    album: None,
                },
                fallback_url: image.largest_thumbnail(),
            }
        })
        .collect())
}

// --- Discogs ---

/// The file a Discogs image URL names: the last segments of
/// `https://i.discogs.com/<signature>/rs:fit/…/w:600/<base64 of the file's
/// address>.jpeg` are `s3://discogs-database-images/R-7789130-…-6918.jpeg`
/// in base64, split into segments. `None` for a URL that isn't so.
pub fn discogs_file(url: &str) -> Option<String> {
    let path = url.split_once("://")?.1.split_once('/')?.1;
    let segments: Vec<&str> = path.split('/').collect();
    // The processing options are the segments with a `:` in them; the
    // address comes after the last.
    let last_option = segments.iter().rposition(|s| s.contains(':'))?;
    let encoded: String = segments[last_option + 1..].concat();
    let encoded = encoded
        .rsplit_once('.')
        .map_or(encoded.as_str(), |(e, _)| e);
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded.trim_end_matches('='))
        .ok()?;
    let address = String::from_utf8(decoded).ok()?;
    let file = address.strip_prefix("s3://")?.rsplit('/').next()?;
    (!file.is_empty()).then(|| file.to_owned())
}

async fn discogs_candidates(
    state: &AppState,
    user: &User,
    release_id: i64,
) -> Result<(discogs::Token, Vec<Candidate>), ApiError> {
    media(&state.db, release_id).await?;
    let token = discogs::accounts::token_for(state, user, None).await?;
    let fetched = discogs::refresh(&state.db, &state.discogs, &token, release_id).await?;
    let imported = imported(&state.db, release_id, ImageSource::Discogs).await?;
    let candidates = fetched
        .parsed
        .images
        .iter()
        .filter(|image| !image.uri.trim().is_empty())
        .map(|image| {
            let uri = image.uri.trim().to_owned();
            let source_id = discogs_file(&uri).unwrap_or_else(|| uri.clone());
            let kind = if image.kind == "primary" {
                ImageKind::Front
            } else {
                ImageKind::Other
            };
            let positive = |n: u32| (n > 0).then_some(n as i32);
            Candidate {
                listed: SourceImage {
                    image_id: imported.get(&source_id).copied(),
                    source_id,
                    kind,
                    medium_id: None,
                    types: vec![image.kind.clone()],
                    comment: None,
                    thumbnail_url: (!image.uri150.is_empty()).then(|| image.uri150.clone()),
                    image_url: uri,
                    width: positive(image.width),
                    height: positive(image.height),
                    album: None,
                },
                fallback_url: None,
            }
        })
        .collect();
    Ok((token, candidates))
}

// --- Apple Music ---

/// The storefront to ask for the Release: `asked`, which must be a
/// country's code, else the Release's country's, else the default.
fn storefront(
    state: &AppState,
    asked: Option<&str>,
    country: Option<&str>,
) -> Result<String, ApiError> {
    match asked {
        Some(asked) => apple_music::storefront(Some(asked)).ok_or_else(|| {
            ApiError::BadRequest(format!(
                "{asked:?} isn't a storefront: give a country's two-letter code, such as jp"
            ))
        }),
        None => Ok(state.apple_music.storefront(country)),
    }
}

/// The candidate for an album, `found_by` when listing (`None` when an
/// import looks it up again by id).
fn apple_music_candidate(
    album: &apple_music::Album,
    storefront: &str,
    found_by: Option<FoundBy>,
    imported: &HashMap<String, i64>,
) -> Candidate {
    let source_id = album.id.to_string();
    Candidate {
        listed: SourceImage {
            image_id: imported.get(&source_id).copied(),
            source_id,
            kind: ImageKind::Front,
            medium_id: None,
            types: Vec::new(),
            comment: None,
            thumbnail_url: Some(album.artwork(apple_music::THUMBNAIL)),
            image_url: album.artwork(apple_music::LARGE),
            width: None,
            height: None,
            album: found_by.map(|found_by| SourceAlbum {
                title: album.title.clone(),
                artist: album.artist.clone(),
                year: album.year,
                track_count: album.track_count,
                storefront: storefront.to_owned(),
                found_by,
            }),
        },
        fallback_url: Some(album.artwork(apple_music::FALLBACK)),
    }
}

/// The albums Apple has with the Release's barcode, then those it finds by
/// its artist and title; and the storefront asked.
async fn apple_music_candidates(
    state: &AppState,
    release_id: i64,
    asked: Option<&str>,
) -> Result<(Vec<Candidate>, String), ApiError> {
    let release = releases::get(&state.db, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let mut store = storefront(state, asked, release.country.as_deref())?;
    let mut found: Vec<(apple_music::Album, FoundBy)> = Vec::new();
    if let Some(barcode) = apple_music::barcode(release.barcode.as_deref()) {
        let (albums, asked) = state.apple_music.by_barcode(&barcode, &store).await?;
        store = asked;
        found.extend(albums.into_iter().map(|album| (album, FoundBy::Barcode)));
    }
    let term = apple_music::term(&release.artist_credit.original, release.title.original());
    if !term.is_empty() {
        let (albums, asked) = state.apple_music.search(&term, &store).await?;
        store = asked;
        for album in albums {
            if !found.iter().any(|(other, _)| other.id == album.id) {
                found.push((album, FoundBy::Search));
            }
        }
    }
    let imported = imported(&state.db, release_id, ImageSource::AppleMusic).await?;
    let candidates = found
        .iter()
        .map(|(album, found_by)| apple_music_candidate(album, &store, Some(*found_by), &imported))
        .collect();
    Ok((candidates, store))
}

/// The albums `ids` again, by id, to import.
async fn apple_music_picked(
    state: &AppState,
    release_id: i64,
    request: &ImportImages,
) -> Result<Vec<Candidate>, ApiError> {
    let Selection::Some(ids) = &request.images else {
        return Err(ApiError::BadRequest(
            "Apple Music's candidates are different albums: pick the ones to import".to_owned(),
        ));
    };
    let release = releases::get(&state.db, release_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let store = storefront(
        state,
        request.storefront.as_deref(),
        release.country.as_deref(),
    )?;
    let numbers: Vec<u64> = ids.iter().filter_map(|id| id.parse().ok()).collect();
    let albums = if numbers.is_empty() {
        Vec::new()
    } else {
        state.apple_music.by_ids(&numbers, &store).await?
    };
    let imported = imported(&state.db, release_id, ImageSource::AppleMusic).await?;
    // In the order picked; one Apple doesn't have is the caller's error.
    Ok(ids
        .iter()
        .filter_map(|id| albums.iter().find(|album| album.id.to_string() == *id))
        .map(|album| apple_music_candidate(album, &store, None, &imported))
        .collect())
}

// --- Listing and importing ---

/// The images `source` has for the Release. `NotFound` without the
/// Release; `Conflict` when it isn't linked to the source (or, for Discogs,
/// no Collection is); `BadRequest` for `upload`.
pub async fn list(
    state: &AppState,
    user: &User,
    release_id: i64,
    source: ImageSource,
    storefront: Option<&str>,
) -> Result<SourceImageList, ApiError> {
    let mut asked = None;
    let candidates = match source {
        ImageSource::CoverArtArchive => cover_art_archive_candidates(state, release_id).await?,
        ImageSource::Discogs => discogs_candidates(state, user, release_id).await?.1,
        ImageSource::AppleMusic => {
            let (candidates, store) = apple_music_candidates(state, release_id, storefront).await?;
            asked = Some(store);
            candidates
        }
        ImageSource::Upload => return Err(not_a_source()),
    };
    Ok(SourceImageList {
        source,
        images: candidates.into_iter().map(|c| c.listed).collect(),
        storefront: asked,
    })
}

fn not_a_source() -> ApiError {
    ApiError::BadRequest("uploads aren't imported: upload them instead".to_owned())
}

/// Import the chosen images of `source` into the Release, each in its own
/// transaction. Returns what was added and what was skipped, and publishes
/// as each change does ([`super::changed`], once at the end).
pub async fn import(
    state: &AppState,
    user: &User,
    release_id: i64,
    source: ImageSource,
    request: &ImportImages,
) -> Result<ImportResult, ApiError> {
    enum Fetcher {
        Archive,
        Discogs(discogs::Token),
        AppleMusic,
    }
    let (fetcher, candidates) = match source {
        ImageSource::CoverArtArchive => (
            Fetcher::Archive,
            cover_art_archive_candidates(state, release_id).await?,
        ),
        ImageSource::Discogs => {
            let (token, candidates) = discogs_candidates(state, user, release_id).await?;
            (Fetcher::Discogs(token), candidates)
        }
        ImageSource::AppleMusic => (
            Fetcher::AppleMusic,
            apple_music_picked(state, release_id, request).await?,
        ),
        ImageSource::Upload => return Err(not_a_source()),
    };
    let chosen: Vec<Candidate> = match &request.images {
        Selection::All(_) => candidates,
        Selection::Some(ids) => {
            let unknown: Vec<&String> = ids
                .iter()
                .filter(|id| !candidates.iter().any(|c| &c.listed.source_id == *id))
                .collect();
            if !unknown.is_empty() {
                return Err(ApiError::BadRequest(format!(
                    "the source has no image {}",
                    unknown
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )));
            }
            candidates
                .into_iter()
                .filter(|c| ids.contains(&c.listed.source_id))
                .collect()
        }
    };

    let mut conn = state.db.acquire().await?;
    let mut takes_front = request.set_front || super::front(&mut conn, release_id).await?.is_none();
    drop(conn);
    let mut result = ImportResult {
        added: Vec::new(),
        skipped: Vec::new(),
    };
    let mut front = None;
    let skip = |result: &mut ImportResult, candidate: &Candidate, reason, message: String| {
        result.skipped.push(SkippedImage {
            source_id: candidate.listed.source_id.clone(),
            reason,
            message,
        });
    };
    for candidate in &chosen {
        if let Some(id) = candidate.listed.image_id {
            skip(
                &mut result,
                candidate,
                SkipReason::AlreadyThere,
                format!("the Release has it already (image {id})"),
            );
            continue;
        }
        let max = state.images.max_bytes();
        let url = &candidate.listed.image_url;
        let downloaded = match &fetcher {
            Fetcher::Archive => match state.cover_art_archive.download(url, max).await {
                Err(DownloadError::TooLarge { .. }) if candidate.fallback_url.is_some() => {
                    let fallback = candidate.fallback_url.as_deref().unwrap_or_default();
                    state.cover_art_archive.download(fallback, max).await
                }
                result => result,
            },
            Fetcher::Discogs(token) => state.discogs.download_image(token, url, max).await,
            Fetcher::AppleMusic => match state.apple_music.download(url, max).await {
                Err(DownloadError::TooLarge { .. }) if candidate.fallback_url.is_some() => {
                    let fallback = candidate.fallback_url.as_deref().unwrap_or_default();
                    state.apple_music.download(fallback, max).await
                }
                result => result,
            },
        };
        let Download { bytes, url } = match downloaded {
            Ok(download) => download,
            Err(error) => {
                tracing::warn!(release = release_id, url, error = %error, "couldn't download an image");
                skip(
                    &mut result,
                    candidate,
                    SkipReason::Failed,
                    error.to_string(),
                );
                continue;
            }
        };
        let prepared = match state.images.prepare(bytes).await {
            Ok(prepared) => prepared,
            Err(
                error @ (ApiError::BadRequest(_)
                | ApiError::TooLarge(_)
                | ApiError::UnsupportedMediaType(_)),
            ) => {
                skip(
                    &mut result,
                    candidate,
                    SkipReason::Failed,
                    error.to_string(),
                );
                continue;
            }
            Err(error) => return Err(error),
        };
        let kind = match candidate.listed.kind {
            ImageKind::Front if takes_front => {
                takes_front = false;
                ImageKind::Front
            }
            ImageKind::Front => ImageKind::Other,
            kind => kind,
        };
        let new = NewImage {
            kind,
            medium_id: candidate.listed.medium_id,
            comment: candidate.listed.comment.clone(),
            source,
            source_id: Some(candidate.listed.source_id.clone()),
            source_url: Some(url),
        };
        match add(&state.db, &state.images, release_id, &new, &prepared).await {
            Ok(Changed {
                value,
                front: changed,
            }) => {
                if changed.is_some() {
                    front = changed;
                }
                result.added.push(value);
            }
            Err(ApiError::Conflict(message)) => {
                skip(&mut result, candidate, SkipReason::AlreadyThere, message);
            }
            Err(error) => {
                if !result.added.is_empty() {
                    super::changed(state, release_id, front);
                }
                return Err(error);
            }
        }
    }
    if !result.added.is_empty() {
        super::changed(state, release_id, front);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discogs_urls_name_their_file() {
        assert_eq!(
            discogs_file(
                "https://i.discogs.com/FhdY5CbZPcvWTmIu-DFjMHKPNImDNUHXK05PGYCQolM/rs:fit/g:sm/\
                 q:90/h:519/w:600/czM6Ly9kaXNjb2dz/LWRhdGFiYXNlLWlt/YWdlcy9SLTc3ODkx/\
                 MzAtMTcxMzU5MDIx/MS02OTE4LmpwZWc.jpeg"
            )
            .as_deref(),
            Some("R-7789130-1713590211-6918.jpeg")
        );
        assert_eq!(discogs_file("https://example.invalid/a/b.jpeg"), None);
        assert_eq!(discogs_file("not a url"), None);
    }

    #[test]
    fn selections_are_all_or_ids() {
        let parse = |json: &str| serde_json::from_str::<ImportImages>(json);
        assert_eq!(
            parse(r#"{"images": "all"}"#).unwrap().images,
            Selection::All(AllImages::All)
        );
        let some = parse(r#"{"images": ["1", "2"], "set_front": true}"#).unwrap();
        assert_eq!(
            some.images,
            Selection::Some(vec!["1".to_owned(), "2".to_owned()])
        );
        assert!(some.set_front);
        assert!(parse(r#"{"images": "some"}"#).is_err());
        assert!(parse(r#"{"images": [1]}"#).is_err());
    }
}
