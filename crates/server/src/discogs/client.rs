//! The HTTP side: requests to Discogs' API, authenticated with a personal
//! access token or a User's OAuth credentials, and spaced out per token.
//!
//! # OAuth
//!
//! With the deployment's Discogs app ([`Consumer`]), a User connects their
//! account through OAuth 1.0a's three legs (#86): [`Discogs::request_token`]
//! with the callback, Discogs' authorize page ([`Discogs::authorize_url`]),
//! then [`Discogs::access_token`] with the verifier Discogs hands the
//! callback. Requests are then signed with the access token and its secret
//! (a [`Token`] made with [`Token::oauth`]). They use the PLAINTEXT
//! signature, which Discogs accepts over HTTPS: the signature is the
//! consumer secret and the token secret, percent-encoded and joined with
//! `&`, so there is nothing to compute that a crate would do better than
//! [`oauth_header`] here, and no clock skew or body hashing to get wrong as
//! with HMAC-SHA1.
//!
//! Discogs allows 60 requests a minute per token (25 without one), counted
//! over a moving minute, and answers more with 429. Every response says
//! how many are left (`X-Discogs-Ratelimit-Remaining`). So each token has
//! its own [`RateLimiter`]: requests start at least [`Settings::interval`]
//! apart, and further apart as the remaining count falls, sharing what is
//! left of the minute evenly ([`spacing`]). A 429 is retried with backoff.
//! Two tokens never wait for each other.

use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::{
    Method, StatusCode,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER},
};
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use super::model::{
    Added, ArtistPage, CollectionItem, CollectionPage, Fields, Folders, Identity, Master, Release,
    SearchResults,
};
use crate::{
    VERSION, capped,
    config::Secret,
    error::ApiError,
    limiter::{Lane, RateLimiter},
};

/// Discogs' API.
pub const DEFAULT_BASE_URL: &str = "https://api.discogs.com";

/// Where Discogs asks a User to authorize an app.
pub const DEFAULT_AUTHORIZE_URL: &str = "https://www.discogs.com/oauth/authorize";

/// The most of an answer the client reads: 16 MiB. A release of a hundred
/// CDs is well under a MiB; the cap keeps a broken answer from filling the
/// memory.
pub const MAX_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;

/// The longest field value also sent in the query string, in bytes.
const FIELD_QUERY_MAX_BYTES: usize = 2000;

/// Where a collection item is: the folder it is in now, its release and its
/// instance id, which every request about it names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemAddress {
    pub folder_id: i64,
    pub release_id: i64,
    pub instance_id: i64,
}

/// The header Discogs counts the requests left in the current minute in.
pub const RATELIMIT_REMAINING: &str = "x-discogs-ratelimit-remaining";

/// How the client behaves. [`Settings::new`] has Discogs' rules; tests
/// shorten the waits.
#[derive(Debug, Clone)]
pub struct Settings {
    /// The API's root, such as [`DEFAULT_BASE_URL`].
    pub base_url: String,
    /// Sent with every request. Discogs asks for one that names the
    /// application and how to reach whoever runs it ([`user_agent`]).
    pub user_agent: String,
    /// The least time between two requests' starts with one token: 1
    /// second, Discogs' 60 a minute.
    pub interval: Duration,
    /// The moving window Discogs counts requests in: a minute.
    pub window: Duration,
    /// How many times to retry a request Discogs answers 429 (or 503).
    pub retries: u32,
    /// The wait before the first retry, doubling for each one after, or
    /// the answer's `Retry-After` when that is longer.
    pub retry_delay: Duration,
    /// The longest `Retry-After` worth waiting for; a longer one fails the
    /// request instead of holding everyone up.
    pub max_retry_after: Duration,
    /// How long one request may take.
    pub timeout: Duration,
    /// The most of an answer to read ([`MAX_RESPONSE_BYTES`]); a longer
    /// one is [`Error::TooLarge`]. Images have their own limit.
    pub max_response_bytes: u64,
    /// Whether anything may be written to Discogs (the `discogs_push`
    /// setting). Off, every request but a `GET` is [`Error::PushesOff`]
    /// before it is sent, so nothing this server does can change a Discogs
    /// collection.
    pub push: bool,
    /// The deployment's Discogs app, for OAuth; `None` without one, when
    /// only personal access tokens work.
    pub consumer: Option<Consumer>,
    /// Discogs' authorize page ([`DEFAULT_AUTHORIZE_URL`]).
    pub authorize_url: String,
}

/// A Discogs app's consumer key and secret (the `discogs_consumer_key` and
/// `discogs_consumer_secret` settings). `Debug` hides the secret.
#[derive(Clone)]
pub struct Consumer {
    pub key: String,
    pub secret: Secret,
}

impl fmt::Debug for Consumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Consumer")
            .field("key", &self.key)
            .field("secret", &self.secret)
            .finish()
    }
}

impl Settings {
    pub fn new(base_url: impl Into<String>, contact: Option<&str>) -> Self {
        Self {
            base_url: base_url.into(),
            user_agent: user_agent(contact),
            interval: Duration::from_secs(1),
            window: Duration::from_secs(60),
            retries: 3,
            retry_delay: Duration::from_secs(2),
            max_retry_after: Duration::from_secs(30),
            timeout: Duration::from_secs(20),
            max_response_bytes: MAX_RESPONSE_BYTES,
            push: true,
            consumer: None,
            authorize_url: DEFAULT_AUTHORIZE_URL.to_owned(),
        }
    }
}

/// `Discurator/<version> +<contact>`, the form Discogs' examples use, or
/// without the contact when there is none.
pub fn user_agent(contact: Option<&str>) -> String {
    match contact.map(str::trim) {
        Some(contact) if !contact.is_empty() => format!("Discurator/{VERSION} +{contact}"),
        _ => format!("Discurator/{VERSION}"),
    }
}

/// What Discurator asks Discogs with: a personal access token, or a User's
/// OAuth access token and secret with the deployment's app (#86). Callers
/// don't need to know which. `Debug` hides it, and it is only sent in the
/// `Authorization` header, marked sensitive.
#[derive(Clone)]
pub struct Token(Credential);

#[derive(Clone)]
enum Credential {
    Personal(Secret),
    OAuth {
        consumer: Consumer,
        token: Secret,
        secret: Secret,
    },
}

impl Token {
    /// A personal access token, trimmed; `None` when blank.
    pub fn new(value: &str) -> Option<Self> {
        let value = value.trim();
        (!value.is_empty()).then(|| Self(Credential::Personal(Secret::new(value))))
    }

    /// An OAuth access token and its secret, for `consumer`'s app.
    pub fn oauth(consumer: &Consumer, token: &str, secret: &str) -> Self {
        Self(Credential::OAuth {
            consumer: consumer.clone(),
            token: Secret::new(token),
            secret: Secret::new(secret),
        })
    }

    /// Whether it is a User's OAuth connection rather than a personal
    /// access token.
    pub fn is_oauth(&self) -> bool {
        matches!(self.0, Credential::OAuth { .. })
    }

    /// What the token's rate limiter is kept under: a SHA-256, so the map
    /// of limiters holds no tokens. Discogs counts an OAuth app's requests
    /// per access token.
    fn key(&self) -> [u8; 32] {
        match &self.0 {
            Credential::Personal(token) => Sha256::digest(token.expose().as_bytes()).into(),
            Credential::OAuth { token, .. } => {
                Sha256::digest(format!("oauth {}", token.expose()).as_bytes()).into()
            }
        }
    }

    fn header(&self) -> HeaderValue {
        let text = match &self.0 {
            Credential::Personal(token) => format!("Discogs token={}", token.expose()),
            Credential::OAuth {
                consumer,
                token,
                secret,
            } => oauth_header(
                consumer,
                Some(secret.expose()),
                &[("oauth_token", token.expose())],
            ),
        };
        let mut value = HeaderValue::from_str(&text)
            // A token from the configuration with a control character in it.
            .unwrap_or_else(|_| HeaderValue::from_static("Discogs token=invalid"));
        value.set_sensitive(true);
        value
    }
}

impl From<Secret> for Token {
    fn from(secret: Secret) -> Self {
        Self(Credential::Personal(secret))
    }
}

/// RFC 5849's percent-encoding: everything but `A-Z a-z 0-9 - . _ ~`, as
/// `%XX` in upper case.
fn percent_encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// An OAuth 1.0a `Authorization` header with the PLAINTEXT signature: the
/// consumer secret and the token secret (empty before there is a token),
/// each percent-encoded, joined with `&`. `extra` adds `oauth_token`,
/// `oauth_callback` or `oauth_verifier`.
pub fn oauth_header(
    consumer: &Consumer,
    token_secret: Option<&str>,
    extra: &[(&str, &str)],
) -> String {
    let mut nonce = [0u8; 16];
    getrandom::fill(&mut nonce).expect("the operating system's random number generator failed");
    let nonce: String = nonce.iter().map(|byte| format!("{byte:02x}")).collect();
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
        .to_string();
    let signature = format!(
        "{}&{}",
        percent_encode(consumer.secret.expose()),
        percent_encode(token_secret.unwrap_or_default())
    );
    let mut params: Vec<(&str, &str)> = vec![
        ("oauth_consumer_key", &consumer.key),
        ("oauth_nonce", &nonce),
        ("oauth_signature", &signature),
        ("oauth_signature_method", "PLAINTEXT"),
        ("oauth_timestamp", &timestamp),
        ("oauth_version", "1.0"),
    ];
    params.extend_from_slice(extra);
    let fields: Vec<String> = params
        .iter()
        .map(|(name, value)| format!("{name}=\"{}\"", percent_encode(value)))
        .collect();
    format!("OAuth {}", fields.join(", "))
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token([redacted])")
    }
}

/// An OAuth token and its secret: a request token, between asking Discogs
/// and its callback, or an access token. `Debug` hides both.
#[derive(Clone)]
pub struct RequestToken {
    pub token: String,
    pub secret: Secret,
}

impl fmt::Debug for RequestToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RequestToken([redacted])")
    }
}

/// Why a request to Discogs failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// It has no such release (404).
    #[error("Discogs has no such release")]
    NotFound,
    /// It refused the request as malformed (400 or 422). The message is
    /// Discogs'.
    #[error("Discogs refused the request: {0}")]
    Refused(String),
    /// It refused the token (401 or 403).
    #[error("Discogs refused the token")]
    Unauthorized,
    /// Still 429 (or 503) after the retries, or told to wait too long.
    #[error("Discogs is limiting requests")]
    Busy,
    #[error("couldn't reach Discogs")]
    Unreachable(#[source] reqwest::Error),
    #[error("Discogs answered {0}")]
    Status(StatusCode),
    #[error("Discogs' answer didn't parse")]
    Malformed(#[source] serde_json::Error),
    #[error("Discogs' answer was over the size limit of {limit} bytes")]
    TooLarge { limit: u64 },
    /// A write, on a server whose pushes to Discogs are off
    /// ([`Settings::push`]). Nothing was sent.
    #[error("{PUSHES_OFF}")]
    PushesOff,
    /// An OAuth token request's answer lacked a token or its secret.
    #[error("Discogs' answer to an OAuth request lacked its token")]
    MissingOAuth,
}

/// Why nothing is written to Discogs on a server with `discogs_push` off.
pub const PUSHES_OFF: &str = "pushing to Discogs is off on this server \
                              (DISCURATOR_DISCOGS_PUSH=false): nothing is written to Discogs";

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        let message = match &error {
            Error::NotFound => return ApiError::NotFound,
            Error::Refused(message) => return ApiError::BadRequest(message.clone()),
            Error::PushesOff => return ApiError::Conflict(PUSHES_OFF.to_owned()),
            Error::Unauthorized => "Discogs refused the token",
            Error::Busy => "Discogs is limiting requests: try again in a minute",
            Error::Unreachable(_) => "Discogs couldn't be reached",
            Error::TooLarge { .. } => "Discogs' answer was too large",
            Error::Status(_) | Error::Malformed(_) | Error::MissingOAuth => "Discogs failed",
        };
        ApiError::Upstream {
            message,
            source: error.into(),
        }
    }
}

/// A fetched release: Discogs' JSON as it came, for a snapshot, and parsed.
#[derive(Debug, Clone)]
pub struct Fetched<T> {
    pub raw: Value,
    pub parsed: T,
}

/// The keys of a release document that are Discogs' marketplace and
/// community counts (#856): how many are for sale and the lowest price, and
/// how many members have or want it and how they rate it. They change on
/// nearly every fetch without the release itself changing (that is
/// `date_changed`, which stays), so a Snapshot kept with them would be a new
/// version each time, and "Changed upstream" would mean nothing. Nothing
/// Discurator does reads them.
pub const MARKET_KEYS: [&str; 2] = ["num_for_sale", "lowest_price"];

/// The keys of a release document's `community` that are counts, as
/// [`MARKET_KEYS`]. Its `status` and `data_quality` stay.
pub const COMMUNITY_MARKET_KEYS: [&str; 3] = ["have", "want", "rating"];

/// `release` without Discogs' market data ([`MARKET_KEYS`],
/// [`COMMUNITY_MARKET_KEYS`]), as every release document is kept and
/// compared. The migration `…_discogs_snapshots_without_market_data.sql`
/// did the same to the documents kept before.
pub fn without_market_data(release: &mut Value) {
    let Some(object) = release.as_object_mut() else {
        return;
    };
    for key in MARKET_KEYS {
        object.remove(key);
    }
    if let Some(community) = object.get_mut("community").and_then(Value::as_object_mut) {
        for key in COMMUNITY_MARKET_KEYS {
            community.remove(key);
        }
    }
}

/// What to search releases for. The parts given must all match.
#[derive(Debug, Clone, Default)]
pub struct SearchQuery {
    /// Free text, matched against everything Discogs knows about a release.
    pub text: Option<String>,
    pub barcode: Option<String>,
    pub catalogue_number: Option<String>,
}

impl SearchQuery {
    /// The query parameters Discogs is sent, or `None` when nothing is
    /// asked for.
    pub fn parameters(&self) -> Option<Vec<(&'static str, String)>> {
        let given = |value: &Option<String>| {
            value
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let mut parameters = Vec::new();
        if let Some(text) = given(&self.text) {
            parameters.push(("q", text));
        }
        // Discogs compares barcodes without their spaces and dashes, and
        // finds nothing for one written with them.
        if let Some(barcode) = given(&self.barcode) {
            let barcode: String = barcode
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect();
            if !barcode.is_empty() {
                parameters.push(("barcode", barcode));
            }
        }
        if let Some(number) = given(&self.catalogue_number) {
            parameters.push(("catno", number));
        }
        (!parameters.is_empty()).then_some(parameters)
    }
}

/// A client for Discogs' API. Cloning it is cheap, and every clone shares
/// the per-token limiters: there is one in `AppState`, which every caller
/// uses, so each token keeps to Discogs' limit across the whole process.
/// It has no `Default`, since every [`new`](Self::new) one has limiters of
/// its own: only the server's startup and tests make one.
///
/// A client asks in the interactive lane; [`background`](Self::background)
/// is the same client asking in the background lane of each token's
/// limiter (#695), for runs that take hours, such as Scan matching.
#[derive(Debug, Clone)]
pub struct Discogs {
    inner: Arc<Inner>,
    lane: Lane,
}

#[derive(Debug)]
struct Inner {
    http: reqwest::Client,
    settings: Settings,
    /// One per token, by [`Token::key`], while it is in use or still has
    /// to hold requests back ([`Discogs::limiter`] prunes the rest).
    limiters: Mutex<HashMap<[u8; 32], Arc<RateLimiter>>>,
}

impl Discogs {
    pub fn new(settings: Settings) -> Self {
        let http = reqwest::Client::builder()
            .user_agent(settings.user_agent.clone())
            .timeout(settings.timeout)
            .build()
            .expect("the HTTP client's settings are valid");
        Self {
            inner: Arc::new(Inner {
                http,
                settings,
                limiters: Mutex::default(),
            }),
            lane: Lane::Interactive,
        }
    }

    /// This client, asking in the background lane: it shares the per-token
    /// limiters, and takes a token's turn only when no interactive request
    /// with that token wants it.
    pub fn background(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            lane: Lane::Background,
        }
    }

    pub fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    /// Whether this server writes to Discogs ([`Settings::push`]).
    pub fn pushes(&self) -> bool {
        self.inner.settings.push
    }

    /// Search releases, `per_page` at a time (Discogs allows 1 to 100),
    /// page `page` (from 1), best match first.
    pub async fn search_releases(
        &self,
        token: &Token,
        query: &SearchQuery,
        per_page: u32,
        page: u32,
    ) -> Result<SearchResults, Error> {
        let mut parameters = query.parameters().unwrap_or_default();
        parameters.extend([
            ("type", "release".to_owned()),
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
        ]);
        let value = self.get(token, "database/search", &parameters).await?;
        parse(value)
    }

    /// One release, whole.
    pub async fn release(&self, token: &Token, id: i64) -> Result<Fetched<Release>, Error> {
        let mut raw = self.get(token, &format!("releases/{id}"), &[]).await?;
        without_market_data(&mut raw);
        let parsed = parse(raw.clone())?;
        Ok(Fetched { raw, parsed })
    }

    /// One master, whole (#860), without its market data.
    pub async fn master(&self, token: &Token, id: i64) -> Result<Fetched<Master>, Error> {
        let mut raw = self.get(token, &format!("masters/{id}"), &[]).await?;
        without_market_data(&mut raw);
        let parsed = parse(raw.clone())?;
        Ok(Fetched { raw, parsed })
    }

    /// Search artists by `name`, `per_page` of them (1 to 100), best match
    /// first (#698). Each result's `title` is the artist's name.
    pub async fn search_artists(
        &self,
        token: &Token,
        name: &str,
        per_page: u32,
    ) -> Result<SearchResults, Error> {
        let parameters = [
            ("q", name.to_owned()),
            ("type", "artist".to_owned()),
            ("per_page", per_page.to_string()),
            ("page", "1".to_owned()),
        ];
        parse(self.get(token, "database/search", &parameters).await?)
    }

    /// The releases of the artist `id`, the first page of `per_page` (1 to
    /// 100): how many there are in all, and the release IDs on it, a
    /// master's being its main release's (#715).
    pub async fn artist_releases(
        &self,
        token: &Token,
        id: i64,
        per_page: u32,
    ) -> Result<(i64, Vec<i64>), Error> {
        let value = self
            .get(
                token,
                &format!("artists/{id}/releases"),
                &[("per_page", per_page.to_string()), ("page", "1".to_owned())],
            )
            .await?;
        let page: super::model::ArtistReleases = parse(value)?;
        let ids = page
            .releases
            .iter()
            .filter_map(|release| match release.kind.as_str() {
                "master" => release.main_release,
                _ => Some(release.id),
            })
            .collect();
        Ok((
            page.pagination
                .and_then(|pagination| pagination.items)
                .unwrap_or(page.releases.len() as i64),
            ids,
        ))
    }

    /// One artist (#698).
    pub async fn artist(&self, token: &Token, id: i64) -> Result<ArtistPage, Error> {
        Ok(self.artist_document(token, id).await?.parsed)
    }

    /// The artist `id`, as Discogs sent it and parsed: what an Artist's
    /// Snapshot keeps (#867).
    pub async fn artist_document(
        &self,
        token: &Token,
        id: i64,
    ) -> Result<Fetched<ArtistPage>, Error> {
        let raw = self.get(token, &format!("artists/{id}"), &[]).await?;
        let parsed = parse(raw.clone())?;
        Ok(Fetched { raw, parsed })
    }

    /// Whose token it is: the account's id and username. `Unauthorized`
    /// when Discogs refuses it.
    pub async fn identity(&self, token: &Token) -> Result<Identity, Error> {
        parse(self.get(token, "oauth/identity", &[]).await?)
    }

    /// Discogs' page where a User lets this server's app use their account,
    /// for the request token `request_token`.
    pub fn authorize_url(&self, request_token: &str) -> String {
        format!(
            "{}?oauth_token={}",
            self.inner.settings.authorize_url,
            percent_encode(request_token)
        )
    }

    /// OAuth's first leg: a request token for `consumer`'s app, which
    /// Discogs sends the User back to `callback` with.
    pub async fn request_token(
        &self,
        consumer: &Consumer,
        callback: &str,
    ) -> Result<RequestToken, Error> {
        let header = oauth_header(consumer, None, &[("oauth_callback", callback)]);
        let mut answer = self
            .oauth_call(Method::GET, "oauth/request_token", &header)
            .await?;
        Ok(RequestToken {
            token: answer.remove("oauth_token").ok_or(Error::MissingOAuth)?,
            secret: Secret::new(
                answer
                    .remove("oauth_token_secret")
                    .ok_or(Error::MissingOAuth)?,
            ),
        })
    }

    /// OAuth's last leg: the access token and its secret for the request
    /// token `request` (and its secret), given the `verifier` Discogs sent
    /// the callback. `Unauthorized` when Discogs refuses them (a wrong
    /// verifier, or a request token used or expired).
    pub async fn access_token(
        &self,
        consumer: &Consumer,
        request: &RequestToken,
        verifier: &str,
    ) -> Result<RequestToken, Error> {
        let header = oauth_header(
            consumer,
            Some(request.secret.expose()),
            &[
                ("oauth_token", &request.token),
                ("oauth_verifier", verifier),
            ],
        );
        let mut answer = self
            .oauth_call(Method::POST, "oauth/access_token", &header)
            .await?;
        Ok(RequestToken {
            token: answer.remove("oauth_token").ok_or(Error::MissingOAuth)?,
            secret: Secret::new(
                answer
                    .remove("oauth_token_secret")
                    .ok_or(Error::MissingOAuth)?,
            ),
        })
    }

    /// One of OAuth's token requests: their answers are form-encoded. Not
    /// through [`request`](Self::request): connecting an account writes
    /// nothing to anyone's collection, so it works with pushing off too.
    async fn oauth_call(
        &self,
        method: Method,
        path: &str,
        header: &str,
    ) -> Result<HashMap<String, String>, Error> {
        let Inner { http, settings, .. } = &*self.inner;
        let url = format!("{}/{path}", settings.base_url.trim_end_matches('/'));
        let mut authorization = HeaderValue::from_str(header).map_err(|_| Error::MissingOAuth)?;
        authorization.set_sensitive(true);
        let response = http
            .request(method, &url)
            .header(AUTHORIZATION, authorization)
            .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
            .send()
            .await
            .map_err(Error::Unreachable)?;
        let status = response.status();
        let body = capped::read(response, settings.max_response_bytes)
            .await
            .map_err(|error| match error {
                capped::Error::TooLarge { limit } => Error::TooLarge { limit },
                capped::Error::Unreachable(error) => Error::Unreachable(error),
            })?;
        match status {
            status if status.is_success() => Ok(url::form_urlencoded::parse(&body)
                .map(|(name, value)| (name.into_owned(), value.into_owned()))
                .collect()),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::Unauthorized),
            StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE => Err(Error::Busy),
            status => Err(Error::Status(status)),
        }
    }

    /// The folders of `username`'s collection, "All" (0) and
    /// "Uncategorized" (1) among them, in Discogs' order.
    pub async fn folders(&self, token: &Token, username: &str) -> Result<Folders, Error> {
        let path = format!("users/{}/collection/folders", path_segment(username));
        parse(self.get(token, &path, &[]).await?)
    }

    /// The fields of `username`'s collection: Media Condition, Sleeve
    /// Condition, Notes, and any the account added.
    pub async fn fields(&self, token: &Token, username: &str) -> Result<Fields, Error> {
        let path = format!("users/{}/collection/fields", path_segment(username));
        parse(self.get(token, &path, &[]).await?)
    }

    /// Page `page` (from 1) of the items in `username`'s collection folder
    /// `folder_id` (0 is "All"), `per_page` at a time (Discogs allows 1 to
    /// 100), oldest first, so an item added meanwhile goes on the last
    /// page instead of moving the others.
    pub async fn collection_items(
        &self,
        token: &Token,
        username: &str,
        folder_id: i64,
        per_page: u32,
        page: u32,
    ) -> Result<CollectionPage, Error> {
        let path = format!(
            "users/{}/collection/folders/{folder_id}/releases",
            path_segment(username)
        );
        let parameters = [
            ("sort", "added".to_owned()),
            ("sort_order", "asc".to_owned()),
            ("per_page", per_page.to_string()),
            ("page", page.to_string()),
        ];
        parse(self.get(token, &path, &parameters).await?)
    }

    /// The items of the Discogs release `release_id` in `username`'s
    /// collection, in any folder: one per copy the account has of it.
    pub async fn release_items(
        &self,
        token: &Token,
        username: &str,
        release_id: i64,
    ) -> Result<Vec<CollectionItem>, Error> {
        let path = format!(
            "users/{}/collection/releases/{release_id}",
            path_segment(username)
        );
        let parameters = [("per_page", "100".to_owned())];
        let page: CollectionPage = parse(self.get(token, &path, &parameters).await?)?;
        Ok(page.releases)
    }

    /// Add the Discogs release `release_id` to `username`'s collection, in
    /// the folder `folder_id`: a new item, whose instance id is the answer.
    pub async fn add_item(
        &self,
        token: &Token,
        username: &str,
        folder_id: i64,
        release_id: i64,
    ) -> Result<i64, Error> {
        let path = format!(
            "users/{}/collection/folders/{folder_id}/releases/{release_id}",
            path_segment(username)
        );
        let answer = self.request(Method::POST, token, &path, &[], None).await?;
        let added: Added = parse(answer)?;
        added.instance_id.ok_or_else(|| {
            Error::Malformed(serde::de::Error::custom("the answer has no instance_id"))
        })
    }

    /// The path of an item, in the folder it is in now.
    fn item_path(username: &str, item: &ItemAddress) -> String {
        format!(
            "users/{}/collection/folders/{}/releases/{}/instances/{}",
            path_segment(username),
            item.folder_id,
            item.release_id,
            item.instance_id
        )
    }

    /// Move an item to the folder `to`.
    pub async fn move_item(
        &self,
        token: &Token,
        username: &str,
        item: &ItemAddress,
        to: i64,
    ) -> Result<(), Error> {
        let body = serde_json::json!({ "folder_id": to });
        let path = Self::item_path(username, item);
        self.request(Method::POST, token, &path, &[], Some(&body))
            .await?;
        Ok(())
    }

    /// Set an item's field `field_id` to `value` (an option's text, for a
    /// dropdown; empty clears it). Discogs documents `value` as a query
    /// parameter; it is sent in the body too, and only there when it is
    /// long, since a URL has a limit of its own.
    pub async fn set_field(
        &self,
        token: &Token,
        username: &str,
        item: &ItemAddress,
        field_id: i64,
        value: &str,
    ) -> Result<(), Error> {
        let path = format!("{}/fields/{field_id}", Self::item_path(username, item));
        let body = serde_json::json!({ "value": value });
        let query = if value.len() <= FIELD_QUERY_MAX_BYTES {
            vec![("value", value.to_owned())]
        } else {
            Vec::new()
        };
        self.request(Method::POST, token, &path, &query, Some(&body))
            .await?;
        Ok(())
    }

    /// Remove an item from the collection.
    pub async fn remove_item(
        &self,
        token: &Token,
        username: &str,
        item: &ItemAddress,
    ) -> Result<(), Error> {
        let path = Self::item_path(username, item);
        self.request(Method::DELETE, token, &path, &[], None)
            .await?;
        Ok(())
    }

    /// Download one of a release's images (its `uri`), at most `max_bytes`
    /// of it, in turn with `token`'s other requests. Image URLs are signed
    /// and served by Discogs' image host, so the token isn't sent with it;
    /// it only says whose turn it is. A 429 is retried like the API's.
    pub async fn download_image(
        &self,
        token: &Token,
        url: &str,
        max_bytes: u64,
    ) -> Result<crate::images::Download, crate::images::DownloadError> {
        use crate::images::{DownloadError, read_capped};
        let Inner { http, settings, .. } = &*self.inner;
        let limiter = self.limiter(token);
        let mut retries = 0;
        loop {
            limiter.wait(self.lane).await;
            let response = http
                .get(url)
                .send()
                .await
                .map_err(DownloadError::Unreachable)?;
            let status = response.status();
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ) {
                let backoff = settings.retry_delay * 2u32.saturating_pow(retries);
                let delay =
                    retry_after(response.headers()).map_or(backoff, |after| after.max(backoff));
                if retries >= settings.retries || delay > settings.max_retry_after {
                    return Err(DownloadError::Busy);
                }
                limiter.hold_off(Instant::now() + delay);
                retries += 1;
                continue;
            }
            if !status.is_success() {
                return Err(DownloadError::Status(status));
            }
            return read_capped(response, url, max_bytes).await;
        }
    }

    /// The limiter for `token`'s requests, made on first use.
    ///
    /// Making one first drops the others that nothing needs any more, so
    /// the map doesn't keep every token ever relinked: those no request
    /// holds and whose turn has come ([`RateLimiter::is_idle`]). A new
    /// limiter for such a token would let its next request start exactly
    /// when the old one would have, so dropping it never lets a token go
    /// faster. One that is holding requests back (spacing them out as the
    /// minute runs low, or after a 429) stays until it is done.
    fn limiter(&self, token: &Token) -> Arc<RateLimiter> {
        let key = token.key();
        let mut limiters = self.inner.limiters.lock().expect("never poisoned");
        if let Some(limiter) = limiters.get(&key) {
            return limiter.clone();
        }
        limiters.retain(|_, limiter| Arc::strong_count(limiter) > 1 || !limiter.is_idle());
        limiters
            .entry(key)
            .or_insert_with(|| Arc::new(RateLimiter::new(self.inner.settings.interval)))
            .clone()
    }

    /// `GET <base>/<path>?<query>` with `token`, in turn with the token's
    /// other requests, retried on 429 and 503.
    async fn get(
        &self,
        token: &Token,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Value, Error> {
        self.request(Method::GET, token, path, query, None).await
    }

    /// A request to `<base>/<path>?<query>` with `token`, and `body` as
    /// JSON, in turn with the token's other requests, retried on 429 and
    /// 503 (which Discogs answers before doing anything). An answer with no
    /// body (a 204) is `null`.
    async fn request(
        &self,
        method: Method,
        token: &Token,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value, Error> {
        let Inner { http, settings, .. } = &*self.inner;
        if method != Method::GET && !settings.push {
            tracing::warn!(%method, path, "refused a write to Discogs: pushing is off");
            return Err(Error::PushesOff);
        }
        let limiter = self.limiter(token);
        let url = format!("{}/{path}", settings.base_url.trim_end_matches('/'));
        let mut retries = 0;
        loop {
            limiter.wait(self.lane).await;
            let mut request = http
                .request(method.clone(), &url)
                .header(ACCEPT, "application/vnd.discogs.v2.discogs+json")
                .header(AUTHORIZATION, token.header())
                .query(query);
            if let Some(body) = body {
                request = request
                    .header(CONTENT_TYPE, "application/json")
                    .body(body.to_string());
            }
            let response = request.send().await.map_err(Error::Unreachable)?;
            let status = response.status();
            if let Some(remaining) = remaining(response.headers()) {
                let wait = spacing(settings, remaining);
                if wait > settings.interval {
                    tracing::debug!(path, remaining, ?wait, "slowing down for Discogs");
                    limiter.hold_off(Instant::now() + wait);
                }
            }
            if matches!(
                status,
                StatusCode::TOO_MANY_REQUESTS | StatusCode::SERVICE_UNAVAILABLE
            ) {
                let backoff = settings.retry_delay * 2u32.saturating_pow(retries);
                let delay =
                    retry_after(response.headers()).map_or(backoff, |after| after.max(backoff));
                if retries >= settings.retries || delay > settings.max_retry_after {
                    tracing::warn!(path, %status, retries, "Discogs kept limiting requests");
                    return Err(Error::Busy);
                }
                tracing::info!(path, %status, ?delay, "Discogs is limiting requests, retrying");
                limiter.hold_off(Instant::now() + delay);
                retries += 1;
                continue;
            }
            let body = capped::read(response, settings.max_response_bytes)
                .await
                .map_err(|error| match error {
                    capped::Error::TooLarge { limit } => Error::TooLarge { limit },
                    capped::Error::Unreachable(error) => Error::Unreachable(error),
                })?;
            return match status {
                status if status.is_success() && body.iter().all(u8::is_ascii_whitespace) => {
                    Ok(Value::Null)
                }
                status if status.is_success() => {
                    serde_json::from_slice(&body).map_err(Error::Malformed)
                }
                StatusCode::NOT_FOUND => Err(Error::NotFound),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::Unauthorized),
                StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
                    Err(Error::Refused(error_message(&body)))
                }
                status => Err(Error::Status(status)),
            };
        }
    }
}

/// How long to leave before the token's next request when Discogs says
/// `remaining` are left this minute: what is left of the minute shared
/// evenly among them (a whole minute when none are), but never less than
/// the interval. With plenty left that is the interval; as they run out,
/// requests slow down instead of meeting a 429.
pub fn spacing(settings: &Settings, remaining: u32) -> Duration {
    (settings.window / remaining.max(1)).max(settings.interval)
}

fn remaining(headers: &HeaderMap) -> Option<u32> {
    headers
        .get(RATELIMIT_REMAINING)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// `value` percent-encoded for one path segment: Discogs usernames are
/// letters, digits, `.`, `-` and `_`, but whatever Discogs sends stays in
/// its segment.
fn path_segment(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

fn parse<T: DeserializeOwned>(value: Value) -> Result<T, Error> {
    serde_json::from_value(value).map_err(Error::Malformed)
}

/// `Retry-After` in seconds. An HTTP date is ignored, and the retry waits
/// its own delay.
fn retry_after(headers: &HeaderMap) -> Option<Duration> {
    let seconds = headers
        .get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

/// The `message` Discogs' error bodies carry, or a stand-in.
fn error_message(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|value| value.get("message")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| "it gave no reason".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn market_data_is_taken_out_and_the_rest_kept() {
        let mut release = serde_json::json!({
            "id": 1,
            "num_for_sale": 12,
            "lowest_price": 4.99,
            "date_changed": "2024-01-01T00:00:00-08:00",
            "community": {
                "have": 100, "want": 20, "rating": {"count": 3, "average": 4.5},
                "status": "Accepted", "data_quality": "Correct",
            },
        });
        without_market_data(&mut release);
        assert_eq!(
            release,
            serde_json::json!({
                "id": 1,
                "date_changed": "2024-01-01T00:00:00-08:00",
                "community": {"status": "Accepted", "data_quality": "Correct"},
            })
        );
        // Anything else is left as it is.
        let mut odd = serde_json::json!({"community": [1, 2], "lowest_price": 1});
        without_market_data(&mut odd);
        assert_eq!(odd, serde_json::json!({"community": [1, 2]}));
        let mut not_an_object = serde_json::json!([1]);
        without_market_data(&mut not_an_object);
        assert_eq!(not_an_object, serde_json::json!([1]));
    }

    fn consumer() -> Consumer {
        Consumer {
            key: "key".to_owned(),
            secret: Secret::new("s3cr&t"),
        }
    }

    /// The header's parameters, percent-decoded.
    fn params(header: &str) -> HashMap<String, String> {
        header
            .strip_prefix("OAuth ")
            .expect("an OAuth header")
            .split(", ")
            .map(|part| {
                let (name, value) = part.split_once('=').unwrap();
                let value = value.trim_matches('"');
                let decoded = url::form_urlencoded::parse(format!("v={value}").as_bytes())
                    .next()
                    .unwrap()
                    .1
                    .into_owned();
                (name.to_owned(), decoded)
            })
            .collect()
    }

    #[test]
    fn percent_encoding_is_rfc_5849s() {
        assert_eq!(percent_encode("a-Z_0.9~"), "a-Z_0.9~");
        assert_eq!(percent_encode("a b&c=d/é"), "a%20b%26c%3Dd%2F%C3%A9");
    }

    #[test]
    fn an_oauth_header_is_signed_plaintext() {
        let header = oauth_header(&consumer(), Some("t&s"), &[("oauth_token", "tok")]);
        let params = params(&header);
        assert_eq!(params["oauth_consumer_key"], "key");
        assert_eq!(params["oauth_signature_method"], "PLAINTEXT");
        // Each secret percent-encoded, then joined with `&`.
        assert_eq!(params["oauth_signature"], "s3cr%26t&t%26s");
        assert_eq!(params["oauth_token"], "tok");
        assert_eq!(params["oauth_version"], "1.0");
        assert_eq!(params["oauth_nonce"].len(), 32);
        assert!(params["oauth_timestamp"].parse::<u64>().unwrap() > 1_700_000_000);
        // A fresh nonce each time.
        let again = oauth_header(&consumer(), Some("t&s"), &[("oauth_token", "tok")]);
        assert_ne!(params["oauth_nonce"], self::params(&again)["oauth_nonce"]);
        // Before there is a token, the token secret is empty.
        let first = oauth_header(
            &consumer(),
            None,
            &[("oauth_callback", "https://x.test/cb?a=1")],
        );
        assert_eq!(self::params(&first)["oauth_signature"], "s3cr%26t&");
        assert_eq!(
            self::params(&first)["oauth_callback"],
            "https://x.test/cb?a=1"
        );
    }

    #[test]
    fn a_token_says_which_it_is_and_hides_itself() {
        let personal = Token::new(" abc ").unwrap();
        assert!(!personal.is_oauth());
        assert_eq!(personal.header().to_str().unwrap(), "Discogs token=abc");
        let oauth = Token::oauth(&consumer(), "tok", "sec");
        assert!(oauth.is_oauth());
        assert!(oauth.header().is_sensitive());
        assert!(oauth.header().to_str().unwrap().starts_with("OAuth "));
        assert_ne!(
            personal.key(),
            Token::oauth(&consumer(), "abc", "sec").key()
        );
        assert_eq!(format!("{oauth:?}"), "Token([redacted])");
        assert!(!format!("{:?}", consumer()).contains("s3cr"));
    }

    #[test]
    fn the_user_agent_carries_the_contact() {
        assert_eq!(
            user_agent(Some("https://example.invalid/")),
            format!("Discurator/{VERSION} +https://example.invalid/")
        );
        assert_eq!(user_agent(Some("  ")), format!("Discurator/{VERSION}"));
        assert_eq!(user_agent(None), format!("Discurator/{VERSION}"));
    }

    #[test]
    fn tokens_stay_out_of_debug_output() {
        let token = Token::new(" abcdef ").unwrap();
        assert_eq!(format!("{token:?}"), "Token([redacted])");
        assert!(token.header().is_sensitive());
        assert_eq!(token.header(), "Discogs token=abcdef");
        assert!(Token::new("  ").is_none());
    }

    #[test]
    fn search_queries_become_parameters() {
        assert!(SearchQuery::default().parameters().is_none());
        let blank = SearchQuery {
            text: Some(" ".to_owned()),
            barcode: Some(" - ".to_owned()),
            ..Default::default()
        };
        assert!(blank.parameters().is_none());
        let all = SearchQuery {
            text: Some(" the wall ".to_owned()),
            barcode: Some("4 988006-782730".to_owned()),
            catalogue_number: Some("TOCP-65562".to_owned()),
        };
        assert_eq!(
            all.parameters().unwrap(),
            vec![
                ("q", "the wall".to_owned()),
                ("barcode", "4988006782730".to_owned()),
                ("catno", "TOCP-65562".to_owned()),
            ]
        );
    }

    #[test]
    fn usernames_stay_in_their_path_segment() {
        assert_eq!(path_segment("example-user_1.x"), "example-user_1.x");
        assert_eq!(path_segment("a/b c?"), "a%2Fb%20c%3F");
    }

    fn limiters(discogs: &Discogs) -> usize {
        discogs.inner.limiters.lock().unwrap().len()
    }

    /// Relinking leaves the old token's limiter behind; the next new token
    /// drops it once nothing needs it.
    #[tokio::test(start_paused = true)]
    async fn limiters_nothing_needs_are_dropped() {
        let discogs = Discogs::new(Settings::new(DEFAULT_BASE_URL, None));
        let tokens: Vec<_> = (0..5)
            .map(|n| Token::new(&format!("token-{n}")).unwrap())
            .collect();
        for token in &tokens {
            discogs.limiter(token).wait(Lane::Interactive).await;
            // Past the interval: the token's turn has come again.
            tokio::time::advance(Duration::from_secs(2)).await;
        }
        assert_eq!(limiters(&discogs), 1);
        // The same token keeps its limiter.
        let kept = discogs.limiter(&tokens[4]);
        assert!(Arc::ptr_eq(&kept, &discogs.limiter(&tokens[4])));
    }

    #[tokio::test(start_paused = true)]
    async fn limiters_in_use_or_holding_back_are_kept() {
        let discogs = Discogs::new(Settings::new(DEFAULT_BASE_URL, None));
        let token = |name: &str| Token::new(name).unwrap();

        // A request holds it.
        let held = discogs.limiter(&token("held"));
        tokio::time::advance(Duration::from_secs(2)).await;
        // Its next turn is still to come: the interval after this request.
        discogs
            .limiter(&token("waiting"))
            .wait(Lane::Interactive)
            .await;
        // Held off for longer, as after a 429.
        let limited = discogs.limiter(&token("limited"));
        limited.hold_off(Instant::now() + Duration::from_secs(30));
        drop(limited);

        discogs.limiter(&token("new"));
        assert_eq!(limiters(&discogs), 4);
        drop(held);

        // A second on, only the 429's hold-off is left.
        tokio::time::advance(Duration::from_secs(1)).await;
        discogs.limiter(&token("newer"));
        assert_eq!(limiters(&discogs), 2, "limited and newer");

        // A request for the limited token still waits out its hold-off.
        let began = Instant::now();
        discogs
            .limiter(&token("limited"))
            .wait(Lane::Interactive)
            .await;
        assert!(Instant::now() - began >= Duration::from_secs(28));
    }

    #[test]
    fn requests_slow_down_as_the_minute_runs_out() {
        let settings = Settings::new(DEFAULT_BASE_URL, None);
        let second = Duration::from_secs(1);
        assert_eq!(spacing(&settings, 60), second);
        assert_eq!(spacing(&settings, 100), second);
        assert_eq!(spacing(&settings, 30), 2 * second);
        assert_eq!(spacing(&settings, 6), 10 * second);
        assert_eq!(spacing(&settings, 1), 60 * second);
        assert_eq!(spacing(&settings, 0), 60 * second);
    }
}
