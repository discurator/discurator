//! Image files on the data volume, by content hash.
//!
//! Every image is kept as the bytes it came as, at
//! `<data dir>/images/<aa>/<sha256>`, where `<aa>` is the hash's first two
//! hex digits (so no directory holds more than a few hundred files), and
//! its thumbnails beside it as `<sha256>.<size>.jpg`. Two Release images
//! with the same bytes share one file. Files are written to `images/tmp/`
//! first, synced, then renamed into place, so a file under its hash is
//! always whole; whatever a crash leaves in `tmp/` is cleared at startup
//! ([`Store::open`]). Files no row names are dealt with by `images` itself
//! ([`Store::hashes`] lists what there is): the startup sweep moves them
//! to `images/quarantine/<when>/` ([`Store::quarantine`]) rather than
//! deleting them, puts them back should a row name them again
//! ([`Store::unquarantine`]), and deletes them after a while
//! ([`Store::expire_quarantine`]).
//!
//! The format is sniffed from the first bytes (JPEG, PNG, WebP or GIF),
//! never taken from a name or a `Content-Type`, and the image is decoded
//! whole, within [`decode_limits`], before anything is kept: a file that
//! doesn't decode is refused.

use std::{
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use chrono::{DateTime, NaiveDateTime, Utc};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg};
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::error::ApiError;

/// The thumbnails made of every image: each fits in a square this many
/// pixels wide, keeping its proportions, and is never larger than the
/// image. 256 is the cover view's tile at up to 128 CSS pixels on a
/// double-density screen (and the table view's), 512 the larger tiles
/// and the Release page.
pub const THUMBNAIL_SIZES: [u32; 2] = [256, 512];

/// The JPEG quality thumbnails are written at.
const THUMBNAIL_QUALITY: u8 = 85;

/// The default for `image_max_bytes`: 32 MiB, enough for a 600 dpi scan of
/// a booklet page.
pub const DEFAULT_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// The widest or tallest image accepted, in pixels.
pub const MAX_DIMENSION: u32 = 16_384;

/// How many images are decoded at once. Decoding a large scan takes
/// hundreds of megabytes, so they queue rather than run side by side.
const DECODERS: usize = 2;

/// The formats kept, sniffed from the bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    Gif,
}

impl Format {
    /// The format the bytes start like, if it is one kept.
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
        }
    }

    fn image_format(self) -> ImageFormat {
        match self {
            Self::Jpeg => ImageFormat::Jpeg,
            Self::Png => ImageFormat::Png,
            Self::Webp => ImageFormat::WebP,
            Self::Gif => ImageFormat::Gif,
        }
    }
}

/// An image checked and ready to keep: its bytes, what they are, and its
/// thumbnails, made but not yet written.
pub struct Prepared {
    pub bytes: Vec<u8>,
    /// Lower-case hex.
    pub sha256: String,
    pub format: Format,
    /// As shown, after any EXIF orientation.
    pub width: u32,
    pub height: u32,
    /// JPEG, one per [`THUMBNAIL_SIZES`], in that order.
    pub thumbnails: Vec<Vec<u8>>,
}

/// Why bytes can't be kept as an image.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("the image is {size} bytes, over the limit of {limit}")]
    TooLarge { size: u64, limit: u64 },
    #[error("the file is empty")]
    Empty,
    #[error("the file isn't a JPEG, PNG, WebP or GIF image")]
    UnsupportedFormat,
    #[error("the image is {width}×{height} pixels, over the limit of {MAX_DIMENSION} either way")]
    TooManyPixels { width: u32, height: u32 },
    #[error("the image is too large to decode: {0}")]
    DecodeLimit(String),
    #[error("the {} image doesn't decode: {message}", format.mime_type())]
    Undecodable { format: Format, message: String },
}

impl From<Refused> for ApiError {
    fn from(refused: Refused) -> Self {
        let message = refused.to_string();
        match refused {
            Refused::TooLarge { .. } | Refused::TooManyPixels { .. } | Refused::DecodeLimit(_) => {
                ApiError::TooLarge(message)
            }
            Refused::UnsupportedFormat => ApiError::UnsupportedMediaType(message),
            Refused::Empty | Refused::Undecodable { .. } => ApiError::BadRequest(message),
        }
    }
}

/// The limits images are decoded within.
pub fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    // A 16384 × 16384 RGB image, and a little over: the decoders count
    // their own buffers too.
    limits.max_alloc = Some(1024 * 1024 * 1024);
    limits
}

/// Check `bytes` and make their thumbnails: sniff the format, decode the
/// image whole, and scale it down. CPU-bound, so call it through
/// [`Store::prepare`], which runs it off the async threads.
pub fn prepare(bytes: Vec<u8>, max_bytes: u64) -> Result<Prepared, Refused> {
    let size = bytes.len() as u64;
    if size == 0 {
        return Err(Refused::Empty);
    }
    if size > max_bytes {
        return Err(Refused::TooLarge {
            size,
            limit: max_bytes,
        });
    }
    let format = Format::sniff(&bytes).ok_or(Refused::UnsupportedFormat)?;
    let undecodable = |error: image::ImageError| match error {
        image::ImageError::Limits(error) => Refused::DecodeLimit(error.to_string()),
        error => Refused::Undecodable {
            format,
            message: error.to_string(),
        },
    };
    let mut reader = ImageReader::with_format(Cursor::new(&bytes), format.image_format());
    reader.limits(decode_limits());
    let mut decoder = reader.into_decoder().map_err(undecodable)?;
    let (width, height) = decoder.dimensions();
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(Refused::TooManyPixels { width, height });
    }
    let orientation = decoder.orientation().map_err(undecodable)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(undecodable)?;
    image.apply_orientation(orientation);
    let thumbnails = THUMBNAIL_SIZES
        .iter()
        .map(|&size| thumbnail(&image, size))
        .collect();
    let sha256 = hex(&Sha256::digest(&bytes));
    Ok(Prepared {
        width: image.width(),
        height: image.height(),
        bytes,
        sha256,
        format,
        thumbnails,
    })
}

/// `image` scaled to fit in `size` × `size` (never up), as a JPEG. Any
/// transparency is laid on white, as covers are printed.
fn thumbnail(image: &DynamicImage, size: u32) -> Vec<u8> {
    let scaled = if image.width() > size || image.height() > size {
        image.thumbnail(size, size)
    } else {
        image.clone()
    };
    let rgb = if scaled.color().has_alpha() {
        let rgba = scaled.to_rgba8();
        let mut rgb = image::RgbImage::new(rgba.width(), rgba.height());
        for (out, pixel) in rgb.pixels_mut().zip(rgba.pixels()) {
            let [r, g, b, a] = pixel.0;
            let over_white = |c: u8| {
                let (c, a) = (u32::from(c), u32::from(a));
                ((c * a + 255 * (255 - a) + 127) / 255) as u8
            };
            *out = image::Rgb([over_white(r), over_white(g), over_white(b)]);
        }
        rgb
    } else {
        scaled.to_rgb8()
    };
    let mut out = Vec::new();
    jpeg::JpegEncoder::new_with_quality(&mut out, THUMBNAIL_QUALITY)
        .encode_image(&rgb)
        .expect("encoding a JPEG into memory doesn't fail");
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Whether `value` is a SHA-256 as files are kept under: 64 lower-case hex
/// digits.
pub fn is_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The directory under `images/` that files set aside are moved to, one
/// directory per sweep named by when it ran ([`BATCH_FORMAT`]).
pub const QUARANTINE: &str = "quarantine";

/// How a quarantine batch's directory is named: the UTC time it was set
/// aside, without colons, so the name works on any filesystem.
const BATCH_FORMAT: &str = "%Y-%m-%dT%H-%M-%SZ";

/// An image set aside in quarantine: the batch (the directory under
/// `quarantine/`) and its hash.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Quarantined {
    pub batch: String,
    pub sha256: String,
}

/// Where images are kept: the data directory's `images/`, or nowhere when
/// the server has no data directory, and then images can be listed but
/// none added. Cheap to clone.
#[derive(Clone)]
pub struct Store {
    root: Option<PathBuf>,
    max_bytes: u64,
    decoders: Arc<Semaphore>,
}

impl Default for Store {
    /// No data directory: nothing can be kept.
    fn default() -> Self {
        Self::new(None, DEFAULT_MAX_BYTES)
    }
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("root", &self.root)
            .field("max_bytes", &self.max_bytes)
            .finish()
    }
}

impl Store {
    /// Images kept under `images/` in `data_dir`, which must exist, if
    /// given. Nothing is created until an image is kept.
    pub fn new(data_dir: Option<&Path>, max_bytes: u64) -> Self {
        Self {
            root: data_dir.map(|dir| dir.join("images")),
            max_bytes,
            decoders: Arc::new(Semaphore::new(DECODERS)),
        }
    }

    /// [`new`](Self::new), clearing whatever an interrupted write left in
    /// `images/tmp/`.
    pub fn open(data_dir: Option<&Path>, max_bytes: u64) -> std::io::Result<Self> {
        let store = Self::new(data_dir, max_bytes);
        if let Some(tmp) = store.tmp_dir() {
            match std::fs::remove_dir_all(&tmp) {
                Ok(()) => {
                    tracing::debug!(path = %tmp.display(), "cleared interrupted image writes")
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(store)
    }

    /// The largest image kept, in bytes: uploads and downloads over it are
    /// refused.
    pub fn max_bytes(&self) -> u64 {
        self.max_bytes
    }

    /// Whether images can be kept at all.
    pub fn is_available(&self) -> bool {
        self.root.is_some()
    }

    fn root(&self) -> Result<&Path, ApiError> {
        self.root.as_deref().ok_or_else(|| {
            ApiError::Unprocessable(
                "the server has no data directory (DISCURATOR_DATA_DIR), so it can't keep images"
                    .to_owned(),
            )
        })
    }

    fn tmp_dir(&self) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join("tmp"))
    }

    fn quarantine_dir(&self) -> Option<PathBuf> {
        Some(self.root.as_ref()?.join(QUARANTINE))
    }

    /// The names of the image's files: the image, then its thumbnails.
    fn file_names(sha256: &str) -> impl Iterator<Item = String> + use<> {
        let sha256 = sha256.to_owned();
        std::iter::once(sha256.clone()).chain(
            THUMBNAIL_SIZES
                .iter()
                .map(move |size| format!("{sha256}.{size}.jpg")),
        )
    }

    /// Where the image `sha256` is kept, whether or not it is there.
    pub fn original_path(&self, sha256: &str) -> Option<PathBuf> {
        debug_assert!(is_sha256(sha256));
        Some(self.root.as_ref()?.join(&sha256[..2]).join(sha256))
    }

    /// Where the image's thumbnail of `size` (one of [`THUMBNAIL_SIZES`])
    /// is kept.
    pub fn thumbnail_path(&self, sha256: &str, size: u32) -> Option<PathBuf> {
        debug_assert!(is_sha256(sha256));
        Some(
            self.root
                .as_ref()?
                .join(&sha256[..2])
                .join(format!("{sha256}.{size}.jpg")),
        )
    }

    /// [`prepare`] `bytes` off the async threads, a few at a time.
    pub async fn prepare(&self, bytes: Vec<u8>) -> Result<Prepared, ApiError> {
        self.root()?;
        let _permit = self
            .decoders
            .acquire()
            .await
            .expect("the semaphore is never closed");
        let max_bytes = self.max_bytes;
        tokio::task::spawn_blocking(move || prepare(bytes, max_bytes))
            .await
            .map_err(|error| ApiError::Internal(error.into()))?
            .map_err(ApiError::from)
    }

    /// Write the image and its thumbnails where they are kept, unless
    /// they are all there already. Each file is written whole to `tmp/`,
    /// synced and renamed into place. Call it with the image's hash locked
    /// (`images::lock_file`), so it can't race with deleting the same
    /// file.
    pub async fn write(&self, prepared: &Prepared) -> Result<(), ApiError> {
        let root = self.root()?.to_owned();
        let files: Vec<(PathBuf, Vec<u8>)> = std::iter::once((
            self.original_path(&prepared.sha256).expect("root is set"),
            prepared.bytes.clone(),
        ))
        .chain(
            THUMBNAIL_SIZES
                .iter()
                .zip(&prepared.thumbnails)
                .map(|(&size, bytes)| {
                    (
                        self.thumbnail_path(&prepared.sha256, size)
                            .expect("root is set"),
                        bytes.clone(),
                    )
                }),
        )
        .collect();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            let tmp = root.join("tmp");
            for (path, bytes) in files {
                if path.is_file() {
                    continue;
                }
                std::fs::create_dir_all(path.parent().expect("files are in a directory"))?;
                std::fs::create_dir_all(&tmp)?;
                write_atomically(&tmp, &path, &bytes)?;
            }
            Ok(())
        })
        .await
        .map_err(|error| ApiError::Internal(error.into()))?
        .map_err(|error| ApiError::Internal(anyhow::Error::from(error).context("writing an image")))
    }

    /// Delete the image `sha256` and its thumbnails, whichever are there.
    /// Call it with the hash locked, once nothing uses the file.
    pub async fn remove(&self, sha256: &str) -> std::io::Result<()> {
        let Some(original) = self.original_path(sha256) else {
            return Ok(());
        };
        let paths: Vec<PathBuf> = std::iter::once(original)
            .chain(
                THUMBNAIL_SIZES
                    .iter()
                    .filter_map(|&size| self.thumbnail_path(sha256, size)),
            )
            .collect();
        for path in paths {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    /// Move the image `sha256` and its thumbnails, whichever are there, out
    /// of the way to the quarantine batch of `at`, which is made if need be.
    /// Call it with the hash locked, once no row names the file.
    pub async fn quarantine(&self, sha256: &str, at: DateTime<Utc>) -> std::io::Result<()> {
        let (Some(original), Some(quarantine)) =
            (self.original_path(sha256), self.quarantine_dir())
        else {
            return Ok(());
        };
        let kept_in = original
            .parent()
            .expect("files are in a directory")
            .to_owned();
        let batch = quarantine.join(at.format(BATCH_FORMAT).to_string());
        let names: Vec<String> = Self::file_names(sha256).collect();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            std::fs::create_dir_all(&batch)?;
            for name in names {
                match std::fs::rename(kept_in.join(&name), batch.join(&name)) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            std::fs::File::open(&batch)?.sync_all()?;
            std::fs::File::open(&kept_in)?.sync_all()
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// The images in quarantine, by batch and hash, sorted. A batch whose
    /// name isn't a time, and anything in one that isn't an image's file,
    /// is passed over.
    pub async fn quarantined(&self) -> std::io::Result<Vec<Quarantined>> {
        let Some(quarantine) = self.quarantine_dir() else {
            return Ok(Vec::new());
        };
        tokio::task::spawn_blocking(move || -> std::io::Result<Vec<Quarantined>> {
            let mut found = std::collections::BTreeSet::new();
            for (batch, path) in batches_in(&quarantine)? {
                for file in std::fs::read_dir(&path)? {
                    let file = file?;
                    let name = file.file_name();
                    let Some(sha256) = name.to_str().and_then(hash_of) else {
                        continue;
                    };
                    if file.file_type()?.is_file() {
                        found.insert(Quarantined {
                            batch: batch.clone(),
                            sha256: sha256.to_owned(),
                        });
                    }
                }
            }
            Ok(found.into_iter().collect())
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// Put the quarantined image back where it is kept: move each of its
    /// files back unless one is there already (an add of the same bytes
    /// wrote it again), in which case the copy in quarantine goes. The
    /// batch's directory goes too once it is empty. Call it with the hash
    /// locked, once a row names the file.
    pub async fn unquarantine(&self, quarantined: &Quarantined) -> std::io::Result<()> {
        let (Some(original), Some(quarantine)) = (
            self.original_path(&quarantined.sha256),
            self.quarantine_dir(),
        ) else {
            return Ok(());
        };
        let kept_in = original
            .parent()
            .expect("files are in a directory")
            .to_owned();
        let batch = quarantine.join(&quarantined.batch);
        let names: Vec<String> = Self::file_names(&quarantined.sha256).collect();
        tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            std::fs::create_dir_all(&kept_in)?;
            for name in names {
                let (from, to) = (batch.join(&name), kept_in.join(&name));
                let moved = if to.is_file() {
                    std::fs::remove_file(&from)
                } else {
                    std::fs::rename(&from, &to)
                };
                match moved {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            std::fs::File::open(&kept_in)?.sync_all()?;
            remove_if_empty(&batch)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// Delete the quarantine batches set aside before `before`, whatever
    /// is in them. Returns how many images' files went.
    pub async fn expire_quarantine(&self, before: DateTime<Utc>) -> std::io::Result<usize> {
        let Some(quarantine) = self.quarantine_dir() else {
            return Ok(0);
        };
        tokio::task::spawn_blocking(move || -> std::io::Result<usize> {
            let mut images = 0;
            for (batch, path) in batches_in(&quarantine)? {
                let at = NaiveDateTime::parse_from_str(&batch, BATCH_FORMAT)
                    .expect("batches_in only lists batches named by a time")
                    .and_utc();
                if at >= before {
                    continue;
                }
                let mut hashes = std::collections::BTreeSet::new();
                for file in std::fs::read_dir(&path)? {
                    if let Some(sha256) = file?.file_name().to_str().and_then(hash_of) {
                        hashes.insert(sha256.to_owned());
                    }
                }
                std::fs::remove_dir_all(&path)?;
                images += hashes.len();
            }
            Ok(images)
        })
        .await
        .map_err(std::io::Error::other)?
    }

    /// The hashes of the images there are files of (the image, or any of
    /// its thumbnails), sorted. Anything else under `images/` is passed
    /// over, `quarantine/` included.
    pub async fn hashes(&self) -> std::io::Result<Vec<String>> {
        let Some(root) = self.root.clone() else {
            return Ok(Vec::new());
        };
        tokio::task::spawn_blocking(move || hashes_in(&root))
            .await
            .map_err(std::io::Error::other)?
    }
}

/// [`Store::hashes`] of the store at `root`.
fn hashes_in(root: &Path) -> std::io::Result<Vec<String>> {
    let mut hashes = std::collections::BTreeSet::new();
    let dirs = match std::fs::read_dir(root) {
        Ok(dirs) => dirs,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    for dir in dirs {
        let dir = dir?;
        let Some(prefix) = dir.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if prefix.len() != 2 || !dir.file_type()?.is_dir() {
            continue;
        }
        for file in std::fs::read_dir(dir.path())? {
            let file = file?;
            let name = file.file_name();
            let Some(sha256) = name.to_str().and_then(hash_of) else {
                continue;
            };
            if sha256.starts_with(&prefix) && file.file_type()?.is_file() {
                hashes.insert(sha256.to_owned());
            }
        }
    }
    Ok(hashes.into_iter().collect())
}

/// The image a file is of, by its name: `<sha256>`, or one of its
/// thumbnails, `<sha256>.<size>.jpg`.
fn hash_of(name: &str) -> Option<&str> {
    let sha256 = match name.split_once('.') {
        None => name,
        Some((sha256, size)) => {
            let is_thumbnail = THUMBNAIL_SIZES
                .iter()
                .any(|size_kept| size == format!("{size_kept}.jpg"));
            if !is_thumbnail {
                return None;
            }
            sha256
        }
    };
    is_sha256(sha256).then_some(sha256)
}

/// The batch directories in `quarantine`, by name and path: those named by
/// a time ([`BATCH_FORMAT`]). None when there is no quarantine yet.
fn batches_in(quarantine: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let entries = match std::fs::read_dir(quarantine) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut batches = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if NaiveDateTime::parse_from_str(&name, BATCH_FORMAT).is_ok() && entry.file_type()?.is_dir()
        {
            batches.push((name, entry.path()));
        }
    }
    batches.sort();
    Ok(batches)
}

/// Remove the directory `path` if nothing is left in it.
fn remove_if_empty(path: &Path) -> std::io::Result<()> {
    match std::fs::read_dir(path) {
        Ok(mut entries) => match entries.next() {
            None => std::fs::remove_dir(path),
            Some(_) => Ok(()),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Write `bytes` to a new file in `tmp`, sync it, and rename it to `path`
/// (on the same filesystem), so `path` never holds part of a file.
fn write_atomically(tmp: &Path, path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut name = [0u8; 8];
    getrandom::fill(&mut name).map_err(std::io::Error::other)?;
    let temporary = tmp.join(format!("{}.tmp", hex(&name)));
    let result = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temporary, path)?;
        // The rename itself, so the file survives a crash under its name.
        if let Some(dir) = path.parent() {
            std::fs::File::open(dir)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32, alpha: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let image = if alpha {
            DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
                width,
                height,
                image::Rgba([200, 0, 0, 0]),
            ))
        } else {
            DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
                width,
                height,
                image::Rgb([10, 20, 30]),
            ))
        };
        image
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn formats_are_sniffed_from_the_bytes() {
        assert_eq!(Format::sniff(&[0xFF, 0xD8, 0xFF, 0xE0]), Some(Format::Jpeg));
        assert_eq!(Format::sniff(&png(1, 1, false)), Some(Format::Png));
        assert_eq!(Format::sniff(b"GIF89a...."), Some(Format::Gif));
        assert_eq!(Format::sniff(b"RIFF\0\0\0\0WEBPVP8 "), Some(Format::Webp));
        assert_eq!(Format::sniff(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(Format::sniff(b"<svg xmlns=..."), None);
        assert_eq!(Format::sniff(b"BM"), None);
        assert_eq!(Format::sniff(b""), None);
    }

    #[test]
    fn thumbnails_fit_their_squares_and_never_grow() {
        let prepared = prepare(png(1000, 500, false), DEFAULT_MAX_BYTES).unwrap();
        assert_eq!((prepared.width, prepared.height), (1000, 500));
        assert_eq!(prepared.format, Format::Png);
        let sizes: Vec<(u32, u32)> = prepared
            .thumbnails
            .iter()
            .map(|bytes| {
                assert_eq!(Format::sniff(bytes), Some(Format::Jpeg));
                let image = image::load_from_memory(bytes).unwrap();
                (image.width(), image.height())
            })
            .collect();
        assert_eq!(sizes, [(256, 128), (512, 256)]);

        let small = prepare(png(100, 300, false), DEFAULT_MAX_BYTES).unwrap();
        let first = image::load_from_memory(&small.thumbnails[0]).unwrap();
        assert_eq!((first.width(), first.height()), (85, 256));
        let second = image::load_from_memory(&small.thumbnails[1]).unwrap();
        assert_eq!((second.width(), second.height()), (100, 300));
    }

    #[test]
    fn transparency_is_laid_on_white() {
        let prepared = prepare(png(10, 10, true), DEFAULT_MAX_BYTES).unwrap();
        let thumbnail = image::load_from_memory(&prepared.thumbnails[0])
            .unwrap()
            .to_rgb8();
        let [r, g, b] = thumbnail.get_pixel(5, 5).0;
        assert!(r > 245 && g > 245 && b > 245, "{r} {g} {b}");
    }

    #[test]
    fn what_isnt_a_whole_image_is_refused() {
        assert!(matches!(
            prepare(Vec::new(), DEFAULT_MAX_BYTES),
            Err(Refused::Empty)
        ));
        assert!(matches!(
            prepare(b"hello".to_vec(), DEFAULT_MAX_BYTES),
            Err(Refused::UnsupportedFormat)
        ));
        let mut cut = png(64, 64, false);
        cut.truncate(cut.len() / 2);
        assert!(matches!(
            prepare(cut, DEFAULT_MAX_BYTES),
            Err(Refused::Undecodable { .. })
        ));
        assert!(matches!(
            prepare(png(10, 10, false), 10),
            Err(Refused::TooLarge { limit: 10, .. })
        ));
    }

    #[test]
    fn hashes_name_the_bytes() {
        let bytes = png(2, 2, false);
        let prepared = prepare(bytes.clone(), DEFAULT_MAX_BYTES).unwrap();
        assert!(is_sha256(&prepared.sha256));
        assert_eq!(prepared.sha256, hex(&Sha256::digest(&bytes)));
        assert!(!is_sha256("../etc/passwd"));
        assert!(!is_sha256(&prepared.sha256.to_uppercase()));
    }
}
