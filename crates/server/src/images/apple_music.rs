//! Apple Music: album artwork found through Apple's iTunes Search API
//! (#436), as <https://bendodson.com/projects/apple-music-artwork-finder/>
//! and beets' `fetchart` find it. The User picks the album; nothing is
//! taken unasked, in bulk, or in the background.
//!
//! # What Apple's API does (checked 2026-11-18)
//!
//! - **Albums by barcode:** `GET /lookup?upc=<barcode>&entity=album&country=<cc>`.
//!   It finds an album's editions on the store rather than the pressing:
//!   the barcode of a 1994 CD answered its 2024 remaster and its deluxe
//!   edition, so a hit still needs the User's eye. A barcode that isn't one
//!   (`0000000000000`) answers two dozen unrelated albums, so only
//!   plausible barcodes ([`barcode`]) are looked up.
//! - **Albums by name:** `GET /search?term=<artist title>&entity=album&country=<cc>`.
//! - **Albums by id:** `GET /lookup?id=<id>,<id>&country=<cc>`, which an
//!   import asks, so it takes exactly the albums the User picked.
//! - **Storefronts:** `country` is a store's two-letter code; results differ
//!   by store (a Japanese release is often only in `jp`). A code without a
//!   store (MusicBrainz's `XW`, `XE`) answers 400. The Release's country is
//!   asked first, else, and after a 400, the configured default
//!   (`apple_music_country`, `us`). The User can ask another store.
//! - **Artwork:** each album's `artworkUrl100` ends in `100x100bb.jpg`;
//!   another `<w>x<h>` asks the image server for that size, up to
//!   `10000x10000` (more is a 400), never larger than the original (one
//!   asked at 10000 came at its own 3000 × 3000). `bb` is the default
//!   JPEG quality (0.9 MB there), `-100` the highest (4.1 MB); `.png` and
//!   `.webp` work too. The originals' own paths answer 403. So an import
//!   takes [`LARGE`], or [`FALLBACK`] when that is over the size limit.
//! - **Rate limit:** "approximately 20 calls per minute". The client keeps a
//!   [`RateLimiter`] of its own, one call every three seconds for the whole
//!   process, and asks only when a User opens the dialog or imports.
//!   A refusal (403, 429, 503) is [`Error::Busy`].
//!
//! # Apple's terms
//!
//! The Search API's page (<https://performance-partners.apple.com/search-api>)
//! calls album art "Promo Content", to be used "only to promote store
//! content": "placed only on pages that promote the content", "proximate to
//! a "Download on iTunes" … badge", and "not used for independent
//! entertainment value apart from its promotional purpose". Keeping it as a
//! Release's image isn't that use. The household that runs this server
//! chose to do it for its own library, as the finder above does for anyone
//! (#436): so the artwork is fetched only when a User asks, one album at a
//! time, and never redistributed. Nothing here serves it beyond the
//! server's own Users, as every Release image is served.

use std::{sync::Arc, time::Duration};

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{Download, DownloadError, read_capped};
use crate::{
    error::ApiError,
    limiter::{Lane, RateLimiter},
};

/// Apple's Search API.
pub const DEFAULT_BASE_URL: &str = "https://itunes.apple.com";

/// The storefront asked when the Release's country has none.
pub const DEFAULT_COUNTRY: &str = "us";

/// The artwork an import takes: the largest the original has, at the
/// highest JPEG quality.
pub const LARGE: &str = "10000x10000-100.jpg";

/// Taken instead when [`LARGE`] is over the size limit: the default quality.
pub const FALLBACK: &str = "10000x10000bb.jpg";

/// What the dialog shows of each album.
pub const THUMBNAIL: &str = "300x300bb.jpg";

/// The most albums a search answers with.
const SEARCH_LIMIT: u32 = 25;

/// The most of an answer the client reads.
const MAX_ANSWER_BYTES: u64 = 4 * 1024 * 1024;

/// How the client behaves. [`Settings::new`] is polite; tests shorten the
/// interval.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The API's root, such as [`DEFAULT_BASE_URL`].
    pub base_url: String,
    pub user_agent: String,
    /// The storefront asked when the Release's country has none.
    pub country: String,
    /// The least time between two calls' starts.
    pub interval: Duration,
    /// How long one request may take, artwork downloads included.
    pub timeout: Duration,
}

impl Settings {
    pub fn new(
        base_url: impl Into<String>,
        user_agent: impl Into<String>,
        country: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            user_agent: user_agent.into(),
            country: country.into().to_ascii_lowercase(),
            interval: Duration::from_secs(3),
            timeout: Duration::from_secs(60),
        }
    }
}

/// Why asking Apple failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("Apple Music is limiting requests")]
    Busy,
    #[error("couldn't reach Apple Music")]
    Unreachable(#[source] reqwest::Error),
    #[error("Apple Music answered {0}")]
    Status(StatusCode),
    #[error("Apple Music's answer didn't parse")]
    Malformed(#[source] serde_json::Error),
    #[error("Apple Music's answer was too large")]
    TooLarge,
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        match error {
            Error::Busy => ApiError::Busy {
                message: "Apple Music is limiting requests: try again in a minute",
                source: error.into(),
            },
            Error::Unreachable(ref failure) if failure.is_timeout() => ApiError::TimedOut {
                message: "Apple Music didn't answer in time",
                source: error.into(),
            },
            Error::Unreachable(_) => ApiError::Upstream {
                message: "Apple Music couldn't be reached",
                source: error.into(),
            },
            Error::Status(_) | Error::Malformed(_) | Error::TooLarge => ApiError::Upstream {
                message: "Apple Music failed",
                source: error.into(),
            },
        }
    }
}

/// How an album was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum FoundBy {
    /// By the Release's barcode.
    Barcode,
    /// By the Release's artist and title.
    Search,
}

/// An album on Apple Music.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Album {
    /// Apple's `collectionId`.
    pub id: u64,
    pub title: String,
    pub artist: String,
    /// `releaseDate`'s year.
    pub year: Option<i32>,
    pub track_count: Option<u32>,
    /// The `100x100bb.jpg` artwork, which the other sizes are made from.
    pub artwork_100: String,
}

impl Album {
    /// The artwork at `size` ([`LARGE`], [`FALLBACK`], [`THUMBNAIL`]).
    pub fn artwork(&self, size: &str) -> String {
        match self.artwork_100.rsplit_once('/') {
            Some((base, _)) => format!("{base}/{size}"),
            None => self.artwork_100.clone(),
        }
    }
}

/// One result of the API, of which only albums (`wrapperType`
/// `collection`) are kept.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Result_ {
    wrapper_type: Option<String>,
    collection_id: Option<u64>,
    collection_name: Option<String>,
    artist_name: Option<String>,
    release_date: Option<String>,
    track_count: Option<u32>,
    artwork_url100: Option<String>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    results: Vec<Result_>,
}

/// A client for Apple's Search API and its image server. Cloning it is
/// cheap, and every clone shares one [`RateLimiter`].
#[derive(Debug, Clone)]
pub struct AppleMusic {
    inner: Arc<Inner>,
}

#[derive(Debug)]
struct Inner {
    http: reqwest::Client,
    settings: Settings,
    limiter: RateLimiter,
}

impl AppleMusic {
    pub fn new(settings: Settings) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent.clone())
            .timeout(settings.timeout)
            .redirect(reqwest::redirect::Policy::limited(3))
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

    /// The storefront to ask for a Release from `country`: its own, when it
    /// is a country's code, else the default.
    pub fn storefront(&self, country: Option<&str>) -> String {
        storefront(country).unwrap_or_else(|| self.inner.settings.country.clone())
    }

    /// The albums with `barcode` in `storefront`; and the storefront asked,
    /// the default when `storefront` has no store.
    pub async fn by_barcode(
        &self,
        barcode: &str,
        storefront: &str,
    ) -> Result<(Vec<Album>, String), Error> {
        self.albums(&[("upc", barcode), ("entity", "album")], storefront)
            .await
    }

    /// The albums Apple finds for `term` in `storefront` (and the storefront
    /// asked).
    pub async fn search(
        &self,
        term: &str,
        storefront: &str,
    ) -> Result<(Vec<Album>, String), Error> {
        let limit = SEARCH_LIMIT.to_string();
        self.albums(
            &[
                ("term", term),
                ("entity", "album"),
                ("media", "music"),
                ("limit", &limit),
            ],
            storefront,
        )
        .await
    }

    /// The albums `ids` in `storefront`, those it has.
    pub async fn by_ids(&self, ids: &[u64], storefront: &str) -> Result<Vec<Album>, Error> {
        let ids = ids.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
        Ok(self.albums(&[("id", &ids)], storefront).await?.0)
    }

    /// Ask `/lookup` (with `upc` or `id`) or `/search` (with `term`), in
    /// `storefront`, and again in the default one when that has no store.
    async fn albums(
        &self,
        query: &[(&str, &str)],
        storefront: &str,
    ) -> Result<(Vec<Album>, String), Error> {
        let path = if query.iter().any(|(key, _)| *key == "term") {
            "search"
        } else {
            "lookup"
        };
        let default = self.inner.settings.country.as_str();
        match self.ask(path, query, storefront).await {
            Err(Error::Status(StatusCode::BAD_REQUEST)) if storefront != default => {
                tracing::info!(
                    storefront,
                    default,
                    "Apple Music has no such store; asking the default"
                );
                Ok((self.ask(path, query, default).await?, default.to_owned()))
            }
            result => Ok((result?, storefront.to_owned())),
        }
    }

    async fn ask(
        &self,
        path: &str,
        query: &[(&str, &str)],
        storefront: &str,
    ) -> Result<Vec<Album>, Error> {
        let Inner {
            http,
            settings,
            limiter,
        } = &*self.inner;
        limiter.wait(Lane::Interactive).await;
        let url = format!("{}/{path}", settings.base_url.trim_end_matches('/'));
        let response = http
            .get(&url)
            .query(query)
            .query(&[("country", storefront)])
            .send()
            .await
            .map_err(Error::Unreachable)?;
        let status = response.status();
        if matches!(
            status,
            StatusCode::FORBIDDEN | StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
        ) {
            tracing::warn!(url, %status, "Apple Music refused: limiting requests");
            return Err(Error::Busy);
        }
        if !status.is_success() {
            return Err(Error::Status(status));
        }
        let body = crate::capped::read(response, MAX_ANSWER_BYTES)
            .await
            .map_err(|error| match error {
                crate::capped::Error::TooLarge { .. } => Error::TooLarge,
                crate::capped::Error::Unreachable(error) => Error::Unreachable(error),
            })?;
        let answer: Answer = serde_json::from_slice(&body).map_err(Error::Malformed)?;
        Ok(answer
            .results
            .into_iter()
            .filter_map(|result| self.album(result))
            .collect())
    }

    /// An album from a result, if it is one with artwork on Apple's image
    /// server (or, in tests, the fake's).
    fn album(&self, result: Result_) -> Option<Album> {
        if result.wrapper_type.as_deref() != Some("collection") {
            return None;
        }
        let artwork_100 = result.artwork_url100?;
        if !self.artwork_host(&artwork_100) {
            return None;
        }
        Some(Album {
            id: result.collection_id?,
            title: result.collection_name.unwrap_or_default(),
            artist: result.artist_name.unwrap_or_default(),
            year: result
                .release_date
                .as_deref()
                .and_then(|date| date.get(..4)?.parse().ok()),
            track_count: result.track_count,
            artwork_100,
        })
    }

    /// Whether `url` is on Apple's image server, over HTTPS, or on the API's
    /// own host (a test's fake).
    fn artwork_host(&self, url: &str) -> bool {
        let Ok(url) = url::Url::parse(url) else {
            return false;
        };
        let apple = url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|host| host.ends_with(".mzstatic.com"));
        let own = url::Url::parse(&self.inner.settings.base_url)
            .is_ok_and(|base| base.host_str() == url.host_str() && base.port() == url.port());
        apple || own
    }

    /// Download the artwork at `url`, at most `max_bytes` of it.
    pub async fn download(&self, url: &str, max_bytes: u64) -> Result<Download, DownloadError> {
        let response = self
            .inner
            .http
            .get(url)
            .send()
            .await
            .map_err(DownloadError::Unreachable)?;
        let status = response.status();
        if !status.is_success() {
            return Err(DownloadError::Status(status));
        }
        read_capped(response, url, max_bytes).await
    }
}

/// The storefront of a Release from `country`: its two-letter code in
/// lower case, unless it is none, or one of MusicBrainz's that isn't a
/// country (`XW`, `XE`, and the other `X…`).
pub fn storefront(country: Option<&str>) -> Option<String> {
    let country = country?.trim();
    (country.len() == 2
        && country.bytes().all(|b| b.is_ascii_alphabetic())
        && !country.eq_ignore_ascii_case("xx")
        && !country.to_ascii_lowercase().starts_with('x'))
    .then(|| country.to_ascii_lowercase())
}

/// The barcode to look up, from a Release's: its digits, when they make a
/// UPC-A or EAN-13 whose check digit is right. Apple answers anything else
/// with unrelated albums.
pub fn barcode(barcode: Option<&str>) -> Option<String> {
    let digits: String = barcode?.chars().filter(char::is_ascii_digit).collect();
    if !matches!(digits.len(), 12 | 13) || digits.bytes().all(|b| b == b'0') {
        return None;
    }
    // From the right, the check digit, then weights 3, 1, 3, …
    let values: Vec<u32> = digits.bytes().rev().map(|b| u32::from(b - b'0')).collect();
    let sum: u32 = values[1..]
        .iter()
        .enumerate()
        .map(|(i, value)| value * if i % 2 == 0 { 3 } else { 1 })
        .sum();
    ((10 - sum % 10) % 10 == values[0]).then_some(digits)
}

/// The text to search Apple for a Release by: its artist credit and title,
/// as printed.
pub fn term(artist: &str, title: &str) -> String {
    format!("{} {}", artist.trim(), title.trim())
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plausible_barcodes_are_looked_up() {
        // Apple's own example, a UPC-A, and an EAN-13.
        assert_eq!(
            barcode(Some("720642462928")).as_deref(),
            Some("720642462928")
        );
        assert_eq!(
            barcode(Some("4 988005 529213")).as_deref(),
            Some("4988005529213")
        );
        assert_eq!(barcode(Some("0000000000000")), None);
        assert_eq!(barcode(Some("720642462929")), None, "wrong check digit");
        assert_eq!(barcode(Some("12345")), None);
        assert_eq!(barcode(None), None);
    }

    #[test]
    fn a_release_s_country_is_its_storefront_when_it_has_one() {
        assert_eq!(storefront(Some("JP")).as_deref(), Some("jp"));
        assert_eq!(storefront(Some(" fi ")).as_deref(), Some("fi"));
        for none in ["XW", "XE", "xu", "", "GBR", "1A"] {
            assert_eq!(storefront(Some(none)), None, "{none}");
        }
        assert_eq!(storefront(None), None);
    }

    #[test]
    fn artwork_comes_in_any_size() {
        let album = Album {
            id: 1,
            title: "T".into(),
            artist: "A".into(),
            year: None,
            track_count: None,
            artwork_100: "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/a/b.jpg/100x100bb.jpg"
                .into(),
        };
        assert_eq!(
            album.artwork(LARGE),
            "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/a/b.jpg/10000x10000-100.jpg"
        );
        assert_eq!(
            album.artwork(THUMBNAIL),
            "https://is1-ssl.mzstatic.com/image/thumb/Music/v4/a/b.jpg/300x300bb.jpg"
        );
    }

    #[test]
    fn only_albums_with_apple_s_artwork_are_kept() {
        let client = AppleMusic::new(Settings::new("http://127.0.0.1:4567", "t", "us"));
        let result = |wrapper: &str, artwork: &str| Result_ {
            wrapper_type: Some(wrapper.into()),
            collection_id: Some(7),
            collection_name: Some("T".into()),
            artist_name: Some("A".into()),
            release_date: Some("1994-05-10T07:00:00Z".into()),
            track_count: Some(10),
            artwork_url100: Some(artwork.into()),
        };
        let album = client
            .album(result(
                "collection",
                "https://is3-ssl.mzstatic.com/image/thumb/x.jpg/100x100bb.jpg",
            ))
            .unwrap();
        assert_eq!(album.year, Some(1994));
        assert!(
            client
                .album(result(
                    "collection",
                    "http://127.0.0.1:4567/art/100x100bb.jpg"
                ))
                .is_some()
        );
        assert!(
            client
                .album(result(
                    "track",
                    "https://is3-ssl.mzstatic.com/x/100x100bb.jpg"
                ))
                .is_none()
        );
        for elsewhere in [
            "http://is3-ssl.mzstatic.com/x/100x100bb.jpg",
            "https://example.com/x/100x100bb.jpg",
            "https://evil-mzstatic.com/x/100x100bb.jpg",
        ] {
            assert!(
                client.album(result("collection", elsewhere)).is_none(),
                "{elsewhere}"
            );
        }
    }
}
