//! The Cover Art Archive: the images MusicBrainz's releases have, served
//! from `coverartarchive.org` (and, through its redirects, the Internet
//! Archive).
//!
//! `GET /release/<mbid>` lists a release's images, each with its types
//! (`Front`, `Back`, `Booklet`, `Medium`, `Obi`, …), whether it is the
//! release's chosen front, a comment, and the URLs of the image and of
//! thumbnails the archive made (`250`, `500`, `1200`). A release without
//! images is a 404. The archive answers with a redirect to `archive.org`,
//! as it does for each image, and the client follows them.
//!
//! It isn't MusicBrainz's host and doesn't share its limit, so the client
//! keeps its own [`RateLimiter`], politely: one request starts every half
//! second, for the whole process (`AppState.cover_art_archive`). Its
//! listings say `http://coverartarchive.org/…`, which the client asks for
//! over HTTPS.
//!
//! [`kind`] says what each image becomes.

use std::{collections::HashMap, sync::Arc, time::Duration};

use reqwest::{StatusCode, header::RETRY_AFTER};
use serde::{Deserialize, Deserializer};
use tokio::time::Instant;
use uuid::Uuid;

use super::{Download, DownloadError, ImageKind, read_capped};
use crate::{
    error::ApiError,
    limiter::{Lane, RateLimiter},
};

/// The Cover Art Archive.
pub const DEFAULT_BASE_URL: &str = "https://coverartarchive.org";

/// The most of a listing the client reads: 8 MiB, thousands of images'
/// worth. Images have their own limit.
pub const MAX_LISTING_BYTES: u64 = 8 * 1024 * 1024;

/// How the client behaves. [`Settings::new`] is polite; tests shorten the
/// waits.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The archive's root, such as [`DEFAULT_BASE_URL`].
    pub base_url: String,
    /// Sent with every request: MusicBrainz's, since the archive is its
    /// project.
    pub user_agent: String,
    /// The least time between two requests' starts.
    pub interval: Duration,
    /// How many times to retry a 503 (or 429).
    pub retries: u32,
    /// The wait before the first retry, doubling for each one after, or the
    /// answer's `Retry-After` when that is longer.
    pub retry_delay: Duration,
    /// How long one request may take, image downloads included.
    pub timeout: Duration,
    /// The most of a listing to read ([`MAX_LISTING_BYTES`]); a longer one
    /// is [`Error::TooLarge`].
    pub max_listing_bytes: u64,
}

impl Settings {
    /// `user_agent` is the one MusicBrainz is sent
    /// (`musicbrainz::client::user_agent`).
    pub fn new(base_url: impl Into<String>, user_agent: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            user_agent: user_agent.into(),
            interval: Duration::from_millis(500),
            retries: 3,
            retry_delay: Duration::from_secs(2),
            timeout: Duration::from_secs(60),
            max_listing_bytes: MAX_LISTING_BYTES,
        }
    }
}

/// Why asking the archive failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("the Cover Art Archive is busy")]
    Busy,
    #[error("couldn't reach the Cover Art Archive")]
    Unreachable(#[source] reqwest::Error),
    #[error("the Cover Art Archive answered {0}")]
    Status(StatusCode),
    #[error("the Cover Art Archive's answer didn't parse")]
    Malformed(#[source] serde_json::Error),
    #[error("the Cover Art Archive's listing was over the size limit of {limit} bytes")]
    TooLarge { limit: u64 },
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let message = match &error {
            Error::Busy => "the Cover Art Archive is busy: try again in a minute",
            Error::Unreachable(_) => "the Cover Art Archive couldn't be reached",
            Error::Status(_) | Error::Malformed(_) => "the Cover Art Archive failed",
            Error::TooLarge { .. } => "the Cover Art Archive's answer was too large",
        };
        ApiError::Upstream {
            message,
            source: error.into(),
        }
    }
}

/// A release's images, as the archive lists them.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Listing {
    #[serde(default, deserialize_with = "nullable")]
    pub images: Vec<ArchiveImage>,
}

/// One image in a [`Listing`].
#[derive(Debug, Clone, Deserialize)]
pub struct ArchiveImage {
    /// A number, sent as a number or as a string.
    #[serde(deserialize_with = "id")]
    pub id: String,
    #[serde(default, deserialize_with = "nullable")]
    pub types: Vec<String>,
    /// Whether it is the release's front, the one the archive shows.
    #[serde(default)]
    pub front: bool,
    #[serde(default, deserialize_with = "nullable")]
    pub comment: String,
    /// The image as uploaded.
    #[serde(default, deserialize_with = "nullable")]
    pub image: String,
    /// The archive's own thumbnails, by size (`250`, `500`, `1200`, and the
    /// older `small` and `large`).
    #[serde(default, deserialize_with = "nullable")]
    pub thumbnails: HashMap<String, String>,
}

impl ArchiveImage {
    /// The archive's 250-pixel thumbnail, to show before importing.
    pub fn small_thumbnail(&self) -> Option<String> {
        ["250", "small"]
            .iter()
            .find_map(|size| self.thumbnails.get(*size))
            .map(|url| secure(url))
    }

    /// The largest thumbnail the archive made, for an image over the size
    /// limit.
    pub fn largest_thumbnail(&self) -> Option<String> {
        ["1200", "500", "large"]
            .iter()
            .find_map(|size| self.thumbnails.get(*size))
            .map(|url| secure(url))
    }

    /// The comment, if there is one.
    pub fn comment(&self) -> Option<String> {
        let comment = self.comment.trim();
        (!comment.is_empty()).then(|| comment.to_owned())
    }
}

/// What an image of the archive's becomes: the release's chosen front is
/// the front (if the Release takes it: see `images::import`); otherwise the
/// first of its types, in this order, that has a kind of its own: `Obi`,
/// `Spine`, `Back`, `Medium` (a disc, `cd`), `Booklet`, `Tray` (the tray
/// inlay, `inlay`). Anything else (`Liner`, `Sticker`, `Poster`, `Track`,
/// `Watermark`, `Raw/Unedited`, `Matrix/Runout`, `Top`, `Bottom`, `Panel`,
/// `Other`, and `Front` on an image that isn't the chosen one) is `other`.
pub fn kind(image: &ArchiveImage) -> ImageKind {
    if image.front {
        return ImageKind::Front;
    }
    const BY_TYPE: [(&str, ImageKind); 6] = [
        ("obi", ImageKind::Obi),
        ("spine", ImageKind::Spine),
        ("back", ImageKind::Back),
        ("medium", ImageKind::Cd),
        ("booklet", ImageKind::Booklet),
        ("tray", ImageKind::Inlay),
    ];
    BY_TYPE
        .iter()
        .find(|(name, _)| image.types.iter().any(|t| t.eq_ignore_ascii_case(name)))
        .map_or(ImageKind::Other, |(_, kind)| *kind)
}

/// The Medium position a disc image's comment names, as in "Disc 2",
/// "CD2" or "disk #3".
pub fn medium_in_comment(comment: &str) -> Option<i16> {
    let lower = comment.to_lowercase();
    for word in ["disc", "disk", "cd"] {
        let mut from = 0;
        while let Some(found) = lower[from..].find(word) {
            let start = from + found;
            let before = lower[..start].chars().next_back();
            from = start + word.len();
            if before.is_some_and(char::is_alphanumeric) {
                continue;
            }
            let rest = lower[from..].trim_start_matches([' ', '#', '.']);
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(position) = digits.parse::<i16>()
                && position > 0
            {
                return Some(position);
            }
        }
    }
    None
}

/// `http://coverartarchive.org/…` (as listings say) over HTTPS. Anything
/// else stays as it is.
pub fn secure(url: &str) -> String {
    match url.strip_prefix("http://coverartarchive.org/") {
        Some(rest) => format!("https://coverartarchive.org/{rest}"),
        None => url.to_owned(),
    }
}

/// A client for the Cover Art Archive. Cloning it is cheap, and every clone
/// shares one [`RateLimiter`]. It has no `Default`, since every
/// [`new`](Self::new) one has a limiter of its own: only the server's
/// startup and tests make one.
#[derive(Debug, Clone)]
pub struct CoverArtArchive {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    http: reqwest::Client,
    settings: Settings,
    limiter: RateLimiter,
}

impl CoverArtArchive {
    pub fn new(settings: Settings) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent.clone())
            .timeout(settings.timeout)
            // The archive redirects every request to the Internet Archive,
            // which redirects again to the node that has the file.
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .expect("the HTTP client's settings are valid");
        Self {
            inner: Arc::new(Inner {
                http,
                limiter: RateLimiter::new(settings.interval),
                settings,
            }),
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    /// The images of the MusicBrainz release `mbid`, none when the archive
    /// has none.
    pub async fn release(&self, mbid: Uuid) -> Result<Listing, Error> {
        let url = format!(
            "{}/release/{mbid}",
            self.inner.settings.base_url.trim_end_matches('/')
        );
        let response = self.get(&url).await?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(Listing::default());
        }
        if !status.is_success() {
            return Err(Error::Status(status));
        }
        let body = crate::capped::read(response, self.inner.settings.max_listing_bytes)
            .await
            .map_err(|error| match error {
                crate::capped::Error::TooLarge { limit } => Error::TooLarge { limit },
                crate::capped::Error::Unreachable(error) => Error::Unreachable(error),
            })?;
        serde_json::from_slice(&body).map_err(Error::Malformed)
    }

    /// Download the image at `url` (from a [`Listing`]), at most
    /// `max_bytes` of it.
    pub async fn download(&self, url: &str, max_bytes: u64) -> Result<Download, DownloadError> {
        let url = secure(url);
        let response = self.get(&url).await.map_err(|error| match error {
            Error::Unreachable(error) => DownloadError::Unreachable(error),
            Error::Busy => DownloadError::Busy,
            Error::Status(status) => DownloadError::Status(status),
            Error::Malformed(_) | Error::TooLarge { .. } => {
                unreachable!("downloads aren't parsed")
            }
        })?;
        let status = response.status();
        if !status.is_success() {
            return Err(DownloadError::Status(status));
        }
        read_capped(response, &url, max_bytes).await
    }

    /// `GET url` in turn with every other request, retried on 503 and 429.
    async fn get(&self, url: &str) -> Result<reqwest::Response, Error> {
        let Inner {
            http,
            settings,
            limiter,
        } = &*self.inner;
        let mut retries = 0;
        loop {
            limiter.wait(Lane::Interactive).await;
            let response = http.get(url).send().await.map_err(Error::Unreachable)?;
            let status = response.status();
            if !matches!(
                status,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            ) {
                return Ok(response);
            }
            if retries >= settings.retries {
                tracing::warn!(url, %status, retries, "the Cover Art Archive stayed busy");
                return Err(Error::Busy);
            }
            let backoff = settings.retry_delay * 2u32.saturating_pow(retries);
            let delay = response
                .headers()
                .get(RETRY_AFTER)
                .and_then(|value| value.to_str().ok()?.trim().parse().ok())
                .map(Duration::from_secs)
                .map_or(backoff, |after: Duration| {
                    after.max(backoff).min(backoff * 8)
                });
            tracing::info!(url, %status, ?delay, "the Cover Art Archive is busy, retrying");
            limiter.hold_off(Instant::now() + delay);
            retries += 1;
        }
    }
}

fn nullable<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        Number(u64),
        Text(String),
    }
    Ok(match Id::deserialize(deserializer)? {
        Id::Number(number) => number.to_string(),
        Id::Text(text) => text,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn image(types: &[&str], front: bool) -> ArchiveImage {
        serde_json::from_value(json!({
            "id": 1, "types": types, "front": front, "image": "http://coverartarchive.org/x.jpg",
        }))
        .unwrap()
    }

    #[test]
    fn types_map_to_kinds() {
        assert_eq!(kind(&image(&["Front"], true)), ImageKind::Front);
        assert_eq!(kind(&image(&["Front", "Obi"], true)), ImageKind::Front);
        assert_eq!(kind(&image(&["Front"], false)), ImageKind::Other);
        assert_eq!(kind(&image(&["Front", "Obi"], false)), ImageKind::Obi);
        assert_eq!(kind(&image(&["Back", "Spine"], false)), ImageKind::Spine);
        assert_eq!(kind(&image(&["Back"], false)), ImageKind::Back);
        assert_eq!(kind(&image(&["Medium"], false)), ImageKind::Cd);
        assert_eq!(kind(&image(&["Booklet"], false)), ImageKind::Booklet);
        assert_eq!(kind(&image(&["Tray"], false)), ImageKind::Inlay);
        assert_eq!(kind(&image(&["Liner"], false)), ImageKind::Other);
        assert_eq!(kind(&image(&["Sticker"], false)), ImageKind::Other);
        assert_eq!(kind(&image(&[], false)), ImageKind::Other);
    }

    #[test]
    fn ids_come_as_numbers_or_strings() {
        let listing: Listing = serde_json::from_value(json!({"images": [
            {"id": 34513403509_u64, "types": null, "comment": null, "thumbnails": null},
            {"id": "3988127354"},
        ]}))
        .unwrap();
        let ids: Vec<&str> = listing.images.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["34513403509", "3988127354"]);
    }

    #[test]
    fn disc_comments_name_their_medium() {
        assert_eq!(medium_in_comment("Disc 2"), Some(2));
        assert_eq!(medium_in_comment("CD2 label"), Some(2));
        assert_eq!(medium_in_comment("disk #3"), Some(3));
        assert_eq!(medium_in_comment("Bonus disc"), None);
        assert_eq!(medium_in_comment("discography 2"), None);
        assert_eq!(medium_in_comment("ABCD 2"), None);
        assert_eq!(medium_in_comment(""), None);
    }

    #[test]
    fn archive_urls_go_over_https() {
        assert_eq!(
            secure("http://coverartarchive.org/release/x/1.jpg"),
            "https://coverartarchive.org/release/x/1.jpg"
        );
        assert_eq!(
            secure("http://127.0.0.1:1/a.jpg"),
            "http://127.0.0.1:1/a.jpg"
        );
    }
}
