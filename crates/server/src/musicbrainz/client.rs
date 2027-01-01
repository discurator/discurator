//! The HTTP side: requests to MusicBrainz's web service (`/ws/2`), one per
//! second, retried while it is busy.

use std::{sync::Arc, time::Duration};

use reqwest::{StatusCode, header::RETRY_AFTER};
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

use super::model::{Artist, ArtistSearchResults, DiscIdResults, Release, SearchResults};
use crate::{
    VERSION, capped,
    error::ApiError,
    limiter::{Lane, RateLimiter},
};

/// MusicBrainz's web service.
pub const DEFAULT_BASE_URL: &str = "https://musicbrainz.org/ws/2";

/// What a release lookup asks for: everything a Release can be filled
/// from. `release-rels` brings the pseudo-releases (transliterations and
/// translations) and `aliases` the Artists' names in other scripts, both
/// for Variants. `tests/fixtures/musicbrainz/record.sh` asks for the same.
pub const RELEASE_INC: &[&str] = &[
    "labels",
    "recordings",
    "media",
    "discids",
    "artist-credits",
    "tags",
    "genres",
    "aliases",
    "release-rels",
    "release-groups",
    // Each recording's ISRCs (#861). Asking for them changed every
    // release's document once, on its next fetch.
    "isrcs",
];

/// The most of an answer the client reads: 32 MiB. The largest lookups,
/// box sets of a hundred CDs with every recording and alias, are a few
/// MiB; the cap keeps a broken or hostile mirror from filling the memory.
pub const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;

/// What a disc-ID lookup asks for about each release: enough for a
/// summary to pick from.
pub const DISC_ID_INC: &[&str] = &["artist-credits", "labels", "release-groups"];

/// What an artist lookup asks for: its names in other locales, for the
/// Variants offered for an Artist's name.
pub const ARTIST_INC: &[&str] = &["aliases"];

/// What an artist lookup for its Discogs pages asks for (#399).
pub const ARTIST_URLS_INC: &[&str] = &["url-rels"];

/// What a URL lookup for the artists a Discogs page is asks for (#399).
pub const URL_ARTISTS_INC: &[&str] = &["artist-rels"];

/// What a release lookup for its Discogs pages asks for (#696). Not part of
/// [`RELEASE_INC`]: adding it there would change every snapshot's document.
pub const RELEASE_URLS_INC: &[&str] = &["url-rels"];

/// What a URL lookup for the releases a Discogs page is asks for (#696).
pub const URL_RELEASES_INC: &[&str] = &["release-rels"];

/// How the client behaves. [`Settings::new`] has MusicBrainz's rules;
/// tests shorten the waits.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The web service's root, such as [`DEFAULT_BASE_URL`].
    pub base_url: String,
    /// Sent with every request. MusicBrainz asks for
    /// `application/version ( contact )` ([`user_agent`]).
    pub user_agent: String,
    /// The least time between two requests' starts: 1 second, MusicBrainz's
    /// limit.
    pub interval: Duration,
    /// How many times to retry a request MusicBrainz answers 503 (or 429).
    pub retries: u32,
    /// The wait before the first retry, doubling for each one after, or
    /// the answer's `Retry-After` when that is longer.
    pub retry_delay: Duration,
    /// How many times to retry a request a person waits for when
    /// MusicBrainz as a whole is overloaded ([`Refusal::Overloaded`]).
    pub overload_retries: u32,
    /// The wait before each of those retries, or the answer's
    /// `Retry-After` when that is longer.
    pub overload_delay: Duration,
    /// The longest `Retry-After` worth waiting for; a longer one fails the
    /// request instead of holding everyone up.
    pub max_retry_after: Duration,
    /// How long one request may take.
    pub timeout: Duration,
    /// The most of an answer to read ([`MAX_RESPONSE_BYTES`]); a longer
    /// one is [`Error::TooLarge`].
    pub max_response_bytes: u64,
}

impl Settings {
    pub fn new(base_url: impl Into<String>, contact: Option<&str>) -> Self {
        Self {
            base_url: base_url.into(),
            user_agent: user_agent(contact),
            interval: Duration::from_secs(1),
            retries: 3,
            retry_delay: Duration::from_secs(2),
            // About as long in all as the 2, 4 and 8 seconds above.
            overload_retries: 10,
            overload_delay: Duration::from_secs(1),
            max_retry_after: Duration::from_secs(30),
            timeout: Duration::from_secs(20),
            max_response_bytes: MAX_RESPONSE_BYTES,
        }
    }
}

/// `Discurator/<version> ( <contact> )`, the User-Agent MusicBrainz asks
/// for, or without the contact when there is none.
pub fn user_agent(contact: Option<&str>) -> String {
    match contact.map(str::trim) {
        Some(contact) if !contact.is_empty() => format!("Discurator/{VERSION} ( {contact} )"),
        _ => format!("Discurator/{VERSION}"),
    }
}

/// Whose limit a 503 (or 429) is about, by its `X-RateLimit-Zone`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusal {
    /// `global`: MusicBrainz as a whole gets more requests than it can
    /// answer, and refuses some of everyone's. It isn't about this server's
    /// rate, and the next request may well be answered.
    Overloaded,
    /// Anything else, or no zone: taken to be about this server, whose
    /// every request is refused until it slows down.
    Throttled,
}

impl Refusal {
    fn of(zone: Option<&str>) -> Self {
        match zone {
            Some("global") => Self::Overloaded,
            _ => Self::Throttled,
        }
    }
}

/// Why a request to MusicBrainz failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// It has no such release or disc ID (404).
    #[error("MusicBrainz has no such entity")]
    NotFound,
    /// It refused the request as malformed (400), such as a search query
    /// it can't parse. The message is MusicBrainz's.
    #[error("MusicBrainz refused the request: {0}")]
    Refused(String),
    /// Still 503 (or 429) after the retries, or told to wait too long.
    #[error("MusicBrainz is busy")]
    Busy,
    #[error("couldn't reach MusicBrainz")]
    Unreachable(#[source] reqwest::Error),
    #[error("MusicBrainz answered {0}")]
    Status(StatusCode),
    #[error("MusicBrainz's answer didn't parse")]
    Malformed(#[source] serde_json::Error),
    #[error("MusicBrainz's answer was over the size limit of {limit} bytes")]
    TooLarge { limit: u64 },
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let message = match &error {
            Error::NotFound => return ApiError::NotFound,
            Error::Refused(message) => return ApiError::BadRequest(message.clone()),
            Error::Busy => "MusicBrainz is busy: try again in a minute",
            Error::Unreachable(_) => "MusicBrainz couldn't be reached",
            Error::TooLarge { .. } => "MusicBrainz's answer was too large",
            Error::Status(_) | Error::Malformed(_) => "MusicBrainz failed",
        };
        ApiError::Upstream {
            message,
            source: error.into(),
        }
    }
}

/// A fetched entity: MusicBrainz's JSON as it came, for a snapshot, and
/// parsed.
#[derive(Debug, Clone)]
pub struct Fetched<T> {
    pub raw: Value,
    pub parsed: T,
}

/// What to search releases for. The parts given must all match.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Free text, in MusicBrainz's search syntax (Lucene): `初恋`, or
    /// `release:"The Wall" AND country:JP`.
    pub text: Option<String>,
    pub barcode: Option<String>,
    pub catalogue_number: Option<String>,
}

impl SearchQuery {
    /// The query MusicBrainz is sent, or `None` when nothing is asked for.
    pub fn lucene(&self) -> Option<String> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut parts = Vec::new();
        if let Some(text) = given(&self.text) {
            parts.push(format!("({text})"));
        }
        if let Some(barcode) = given(&self.barcode) {
            parts.push(format!("barcode:{}", quoted(&barcode)));
        }
        if let Some(number) = given(&self.catalogue_number) {
            parts.push(format!("catno:{}", quoted(&number)));
        }
        match parts.len() {
            0 => None,
            // A lone free-text query goes as it is, so MusicBrainz scores
            // it the same as on its own site.
            1 if given(&self.text).is_some() => given(&self.text),
            _ => Some(parts.join(" AND ")),
        }
    }
}

/// `value` as a Lucene phrase, matched as it is.
fn quoted(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// A client for MusicBrainz's web service. Cloning it is cheap, and every
/// clone shares one [`RateLimiter`]: there is one in `AppState`, which
/// every caller uses, so the whole process keeps to MusicBrainz's limit.
/// It has no `Default`, since every [`new`](Self::new) one has a limiter of
/// its own: only the server's startup and tests make one.
///
/// A client asks in the interactive lane; [`background`](Self::background)
/// is the same client asking in the background lane (#695), for runs that
/// take hours, such as Scan matching, so people's lookups go first.
#[derive(Debug, Clone)]
pub struct MusicBrainz {
    inner: Arc<Inner>,
    lane: Lane,
}

#[derive(Debug)]
struct Inner {
    http: reqwest::Client,
    settings: Settings,
    limiter: RateLimiter,
}

impl MusicBrainz {
    pub fn new(settings: Settings) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent.clone())
            .timeout(settings.timeout)
            .build()
            .expect("the HTTP client's settings are valid");
        Self {
            inner: Arc::new(Inner {
                http,
                limiter: RateLimiter::new(settings.interval),
                settings,
            }),
            lane: Lane::Interactive,
        }
    }

    /// This client, asking in the background lane: it shares the limiter,
    /// and takes a turn only when no interactive request wants it.
    pub fn background(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            lane: Lane::Background,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    /// Search releases, `limit` at a time (MusicBrainz allows 1 to 100)
    /// from `offset`, best match first.
    pub async fn search_releases(
        &self,
        query: &str,
        limit: u32,
        offset: u32,
    ) -> Result<SearchResults, Error> {
        let value = self
            .get(
                "release",
                &[
                    ("query", query.to_owned()),
                    ("limit", limit.to_string()),
                    ("offset", offset.to_string()),
                ],
            )
            .await?;
        parse(value)
    }

    /// One release, with everything [`RELEASE_INC`] brings.
    pub async fn release(&self, id: Uuid) -> Result<Fetched<Release>, Error> {
        let raw = self
            .get(&format!("release/{id}"), &[("inc", RELEASE_INC.join(" "))])
            .await?;
        let parsed = parse(raw.clone())?;
        Ok(Fetched { raw, parsed })
    }

    /// [`Self::release`] with its URL relations too (`url-rels`), in the
    /// same request, for what the release links to
    /// ([`Release::discogs_release_ids`]): for comparing, never for a
    /// Snapshot, whose document [`RELEASE_INC`] alone makes (#1102).
    pub async fn release_with_links(&self, id: Uuid) -> Result<Release, Error> {
        let inc = RELEASE_INC.iter().chain(RELEASE_URLS_INC).copied();
        let value = self
            .get(
                &format!("release/{id}"),
                &[("inc", inc.collect::<Vec<_>>().join(" "))],
            )
            .await?;
        parse(value)
    }

    /// One artist, with its aliases ([`ARTIST_INC`]). MusicBrainz answers
    /// for an artist merged into another with that one, whose `id` differs.
    pub async fn artist(&self, id: Uuid) -> Result<Artist, Error> {
        Ok(self.artist_document(id).await?.1)
    }

    /// The artist `id`, as MusicBrainz sent it and parsed: what an Artist's
    /// Snapshot keeps (#867).
    pub async fn artist_document(&self, id: Uuid) -> Result<(Value, Artist), Error> {
        let value = self
            .get(&format!("artist/{id}"), &[("inc", ARTIST_INC.join(" "))])
            .await?;
        let parsed = parse(value.clone())?;
        Ok((value, parsed))
    }

    /// Search artists by `name`, as their name, an alias or their sort name
    /// (`artist:` alone matches only the name, which may be in another
    /// script), `limit` of them (1 to 100), best match first (#698).
    pub async fn search_artists(&self, name: &str, limit: u32) -> Result<Vec<Artist>, Error> {
        let phrase = quoted(name);
        let value = self
            .get(
                "artist",
                &[
                    (
                        "query",
                        format!("artist:{phrase} OR alias:{phrase} OR sortname:{phrase}"),
                    ),
                    ("limit", limit.to_string()),
                ],
            )
            .await?;
        let results: ArtistSearchResults = parse(value)?;
        Ok(results.artists)
    }

    /// The releases of the artist `id` (those credited to it), browsed:
    /// how many it has in all, and the IDs of the first `limit` (1 to 100)
    /// (#715).
    pub async fn artist_releases(&self, id: Uuid, limit: u32) -> Result<(i64, Vec<Uuid>), Error> {
        let value = self
            .get(
                "release",
                &[("artist", id.to_string()), ("limit", limit.to_string())],
            )
            .await?;
        #[derive(serde::Deserialize)]
        struct Browsed {
            #[serde(rename = "release-count", default)]
            count: i64,
            #[serde(default)]
            releases: Vec<RelatedRelease>,
        }
        let browsed: Browsed = parse(value)?;
        Ok((
            browsed.count,
            browsed
                .releases
                .into_iter()
                .map(|release| release.id)
                .collect(),
        ))
    }

    /// The Discogs artists MusicBrainz's artist `id` links to: the IDs in
    /// its `discogs` URL relations, each once, in its order. Usually one;
    /// none or several leave the caller to decide.
    pub async fn artist_discogs_ids(&self, id: Uuid) -> Result<Vec<i64>, Error> {
        let value = self
            .get(
                &format!("artist/{id}"),
                &[("inc", ARTIST_URLS_INC.join(" "))],
            )
            .await?;
        let urls: Related = parse(value)?;
        let mut ids = Vec::new();
        for relation in urls.relations {
            let Some(url) = relation.url.filter(|_| relation.kind == "discogs") else {
                continue;
            };
            if let Some(id) = discogs_artist_id(&url.resource)
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// The MusicBrainz artists whose Discogs page is the Discogs artist
    /// `discogs_id` (`url?resource=https://www.discogs.com/artist/<id>`),
    /// each once. A page MusicBrainz doesn't know has none.
    pub async fn discogs_artist_musicbrainz_ids(
        &self,
        discogs_id: i64,
    ) -> Result<Vec<Uuid>, Error> {
        let value = match self
            .get(
                "url",
                &[
                    (
                        "resource",
                        format!("https://www.discogs.com/artist/{discogs_id}"),
                    ),
                    ("inc", URL_ARTISTS_INC.join(" ")),
                ],
            )
            .await
        {
            Ok(value) => value,
            Err(Error::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let page: Related = parse(value)?;
        let mut ids = Vec::new();
        for relation in page.relations {
            if relation.target_type.as_deref() != Some("artist") {
                continue;
            }
            if let Some(artist) = relation.artist
                && !ids.contains(&artist.id)
            {
                ids.push(artist.id);
            }
        }
        Ok(ids)
    }

    /// The Discogs releases MusicBrainz's release `id` links to: the
    /// release numbers in its `discogs` URL relations, each once, in its
    /// order (#696). A master (`/master/<id>`) isn't a release and is left
    /// out. Usually one; none or several leave the caller to decide.
    pub async fn release_discogs_ids(&self, id: Uuid) -> Result<Vec<i64>, Error> {
        let value = self
            .get(
                &format!("release/{id}"),
                &[("inc", RELEASE_URLS_INC.join(" "))],
            )
            .await?;
        let urls: Related = parse(value)?;
        let mut ids = Vec::new();
        for relation in urls.relations {
            let Some(url) = relation.url.filter(|_| relation.kind == "discogs") else {
                continue;
            };
            if let Some(id) = discogs_release_id(&url.resource)
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    /// The MusicBrainz releases whose Discogs page is the Discogs release
    /// `discogs_id` (`url?resource=https://www.discogs.com/release/<id>`),
    /// each once (#696). Discogs links nothing back, so both directions ask
    /// MusicBrainz. A page MusicBrainz doesn't know has none.
    pub async fn discogs_release_musicbrainz_ids(
        &self,
        discogs_id: i64,
    ) -> Result<Vec<Uuid>, Error> {
        let value = match self
            .get(
                "url",
                &[
                    (
                        "resource",
                        format!("https://www.discogs.com/release/{discogs_id}"),
                    ),
                    ("inc", URL_RELEASES_INC.join(" ")),
                ],
            )
            .await
        {
            Ok(value) => value,
            Err(Error::NotFound) => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let page: Related = parse(value)?;
        let mut ids = Vec::new();
        for relation in page.relations {
            if relation.target_type.as_deref() != Some("release") {
                continue;
            }
            if let Some(release) = relation.release
                && !ids.contains(&release.id)
            {
                ids.push(release.id);
            }
        }
        Ok(ids)
    }

    /// The releases with a medium of this disc ID. With `toc` (MusicBrainz's
    /// `first last lead-out offset…`, space-separated), an unknown disc ID
    /// falls back to releases with a similar table of contents. Disc IDs
    /// MusicBrainz doesn't know, and that match nothing, are
    /// [`Error::NotFound`]. CD stubs (unreviewed submissions) are left out.
    pub async fn disc_id(&self, disc_id: &str, toc: Option<&str>) -> Result<DiscIdResults, Error> {
        self.disc_id_inc(disc_id, toc, DISC_ID_INC).await
    }

    /// [`Self::disc_id`] with each release's URL relations too, in the same
    /// request: what each links to on Discogs
    /// ([`Release::discogs_release_ids`], #1102).
    pub async fn disc_id_with_links(
        &self,
        disc_id: &str,
        toc: Option<&str>,
    ) -> Result<DiscIdResults, Error> {
        let inc: Vec<&str> = DISC_ID_INC
            .iter()
            .chain(RELEASE_URLS_INC)
            .copied()
            .collect();
        self.disc_id_inc(disc_id, toc, &inc).await
    }

    async fn disc_id_inc(
        &self,
        disc_id: &str,
        toc: Option<&str>,
        inc: &[&str],
    ) -> Result<DiscIdResults, Error> {
        let mut query = vec![("inc", inc.join(" ")), ("cdstubs", "no".to_owned())];
        if let Some(toc) = toc {
            query.push(("toc", toc.to_owned()));
        }
        let value = self.get(&format!("discid/{disc_id}"), &query).await?;
        parse(value)
    }

    /// `GET <base>/<path>?fmt=json&<query>`, in turn with every other
    /// request, retried on 503 and 429. Values in `query` are form-encoded,
    /// so the spaces in `inc` and `toc` go as the `+`s MusicBrainz shows.
    ///
    /// A refusal about this server's rate holds off every caller. One
    /// because MusicBrainz is overloaded ([`Refusal`]) delays only the
    /// request refused, so a background run's never delays a person's
    /// lookup, and a person's is retried sooner and more often. The limiter
    /// still spaces every try.
    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value, Error> {
        let Inner {
            http,
            settings,
            limiter,
        } = &*self.inner;
        let url = format!("{}/{path}", settings.base_url.trim_end_matches('/'));
        let (mut retries, mut overload_retries) = (0, 0);
        loop {
            limiter.wait(self.lane).await;
            let response = http
                .get(&url)
                .header(reqwest::header::ACCEPT, "application/json")
                .query(&[("fmt", "json")])
                .query(query)
                .send()
                .await
                .map_err(Error::Unreachable)?;
            let status = response.status();
            if matches!(
                status,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::TOO_MANY_REQUESTS
            ) {
                let zone = header(response.headers(), "x-ratelimit-zone");
                let refusal = Refusal::of(zone);
                let (tried, most, backoff) = match (refusal, self.lane) {
                    (Refusal::Overloaded, Lane::Interactive) => (
                        &mut overload_retries,
                        settings.overload_retries,
                        settings.overload_delay,
                    ),
                    _ => {
                        let backoff = settings.retry_delay * 2u32.saturating_pow(retries);
                        (&mut retries, settings.retries, backoff)
                    }
                };
                // Whichever is longer: MusicBrainz sends `Retry-After: 0`
                // when it is merely busy.
                let delay =
                    retry_after(response.headers()).map_or(backoff, |after| after.max(backoff));
                if *tried >= most || delay > settings.max_retry_after {
                    tracing::warn!(path, %status, zone, retries = *tried, "MusicBrainz stayed busy");
                    return Err(Error::Busy);
                }
                tracing::info!(path, %status, zone, ?delay, "MusicBrainz is busy, retrying");
                *tried += 1;
                match refusal {
                    Refusal::Overloaded => tokio::time::sleep(delay).await,
                    Refusal::Throttled => limiter.hold_off(Instant::now() + delay),
                }
                continue;
            }
            let body = capped::read(response, settings.max_response_bytes)
                .await
                .map_err(|error| match error {
                    capped::Error::TooLarge { limit } => Error::TooLarge { limit },
                    capped::Error::Unreachable(error) => Error::Unreachable(error),
                })?;
            return match status {
                status if status.is_success() => {
                    serde_json::from_slice(&body).map_err(Error::Malformed)
                }
                StatusCode::NOT_FOUND => Err(Error::NotFound),
                StatusCode::BAD_REQUEST => Err(Error::Refused(error_message(&body))),
                status => Err(Error::Status(status)),
            };
        }
    }
}

/// An entity's relations, as much of them as the artist, release and URL
/// lookups need.
#[derive(Debug, serde::Deserialize)]
struct Related {
    #[serde(default)]
    relations: Vec<Relation>,
}

#[derive(Debug, serde::Deserialize)]
struct Relation {
    /// Such as `discogs`.
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(rename = "target-type", default)]
    target_type: Option<String>,
    #[serde(default)]
    url: Option<RelatedUrl>,
    #[serde(default)]
    artist: Option<RelatedArtist>,
    #[serde(default)]
    release: Option<RelatedRelease>,
}

#[derive(Debug, serde::Deserialize)]
struct RelatedUrl {
    resource: String,
}

#[derive(Debug, serde::Deserialize)]
struct RelatedArtist {
    id: Uuid,
}

#[derive(Debug, serde::Deserialize)]
struct RelatedRelease {
    id: Uuid,
}

/// The Discogs artist a Discogs URL is, such as
/// `https://www.discogs.com/artist/45467-Pink-Floyd`.
pub fn discogs_artist_id(url: &str) -> Option<i64> {
    discogs_page_id(url, "artist")
}

/// The Discogs release a Discogs URL is, such as
/// `https://www.discogs.com/release/7789130-Pink-Floyd-The-Wall`, in any
/// form MusicBrainz stores: `http` or `https`, with or without `www.`, with
/// or without the slug. A master (`/master/<id>`) is none.
pub fn discogs_release_id(url: &str) -> Option<i64> {
    discogs_page_id(url, "release")
}

/// The number in a Discogs URL `…discogs.com/<kind>/<number>…`, on
/// `discogs.com` itself or a subdomain of it.
fn discogs_page_id(url: &str, kind: &str) -> Option<i64> {
    let (before, rest) = url.split_once(&format!("discogs.com/{kind}/"))?;
    let host = before
        .strip_prefix("https://")
        .or_else(|| before.strip_prefix("http://"))
        .unwrap_or(before);
    if !(host.is_empty() || host.ends_with('.')) || host.contains('/') {
        return None;
    }
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|id| *id > 0)
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(Error::Malformed)
}

/// `Retry-After` in seconds, the form MusicBrainz sends. An HTTP date is
/// ignored, and the retry waits its own delay.
fn retry_after(headers: &reqwest::header::HeaderMap) -> Option<Duration> {
    let seconds = header(headers, RETRY_AFTER.as_str())?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

/// The header `name` as text, trimmed.
fn header<'a>(headers: &'a reqwest::header::HeaderMap, name: &str) -> Option<&'a str> {
    Some(headers.get(name)?.to_str().ok()?.trim())
}

/// The `error` MusicBrainz's error bodies carry, or a stand-in.
fn error_message(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("error")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "it gave no reason".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_agent_carries_the_contact() {
        assert_eq!(
            user_agent(Some("https://example.invalid/")),
            format!("Discurator/{VERSION} ( https://example.invalid/ )")
        );
        assert_eq!(user_agent(Some("  ")), format!("Discurator/{VERSION}"));
        assert_eq!(user_agent(None), format!("Discurator/{VERSION}"));
    }

    #[test]
    fn discogs_artist_urls_give_their_id() {
        assert_eq!(
            discogs_artist_id("https://www.discogs.com/artist/45467"),
            Some(45467)
        );
        assert_eq!(
            discogs_artist_id("https://www.discogs.com/artist/45467-Pink-Floyd"),
            Some(45467)
        );
        assert_eq!(discogs_artist_id("http://discogs.com/artist/7?x"), Some(7));
        for url in [
            "https://www.discogs.com/label/45467",
            "https://www.discogs.com/artist/",
            "https://www.discogs.com/artist/0",
            "https://example.test/",
        ] {
            assert_eq!(discogs_artist_id(url), None, "{url}");
        }
    }

    #[test]
    fn discogs_release_urls_give_their_id() {
        for url in [
            "https://www.discogs.com/release/7789130",
            "https://www.discogs.com/release/7789130-Pink-Floyd-The-Wall",
            "http://www.discogs.com/release/7789130",
            "https://discogs.com/release/7789130/",
            "http://discogs.com/release/7789130?ev=rr",
        ] {
            assert_eq!(discogs_release_id(url), Some(7789130), "{url}");
        }
        for url in [
            "https://www.discogs.com/master/2295",
            "https://www.discogs.com/master/2295-Pink-Floyd-The-Wall",
            "https://www.discogs.com/artist/45467",
            "https://www.discogs.com/release/",
            "https://www.discogs.com/release/0",
            "https://www.discogs.com/release/Pink-Floyd",
            "https://notdiscogs.com/release/7789130",
            "https://example.test/www.discogs.com/release/7789130",
            "https://example.test/",
        ] {
            assert_eq!(discogs_release_id(url), None, "{url}");
        }
    }

    #[test]
    fn search_queries_combine_their_parts() {
        let text = |text: &str| SearchQuery {
            text: Some(text.to_owned()),
            ..Default::default()
        };
        assert_eq!(text("  初恋 ").lucene().as_deref(), Some("初恋"));
        assert_eq!(text(" ").lucene(), None);
        assert_eq!(SearchQuery::default().lucene(), None);
        let barcode = SearchQuery {
            barcode: Some("5099902894423".to_owned()),
            ..Default::default()
        };
        assert_eq!(
            barcode.lucene().as_deref(),
            Some(r#"barcode:"5099902894423""#)
        );
        let all = SearchQuery {
            text: Some("wall OR floyd".to_owned()),
            barcode: Some("5099902894423".to_owned()),
            catalogue_number: Some(r#"PFR "11"\"#.to_owned()),
        };
        assert_eq!(
            all.lucene().as_deref(),
            Some(r#"(wall OR floyd) AND barcode:"5099902894423" AND catno:"PFR \"11\"\\""#)
        );
    }
}
