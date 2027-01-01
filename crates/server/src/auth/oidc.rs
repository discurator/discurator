//! Sign-in through an OIDC provider: the authorization code flow with PKCE,
//! against an issuer found by discovery (ADR 0005).
//!
//! A sign-in has two halves. [`Provider::begin`] records the PKCE verifier
//! and nonce under a fresh `state` and returns the provider URL to send the
//! browser to; the browser keeps the `state` in a short-lived cookie. When
//! the provider sends the browser back, [`Provider::take`] claims that record
//! (once) and [`Provider::complete`] exchanges the code, verifies the ID
//! token and checks the group claim: for the group that may sign in, and for
//! the admin group, when one is set.

use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use axum_extra::extract::cookie::{Cookie, SameSite};
use openidconnect::{
    AccessToken, AdditionalClaims, AuthenticationFlow, AuthorizationCode, ClaimsVerificationError,
    ClientId, ClientSecret, CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet,
    EndpointSet, IssuerUrl, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier,
    RedirectUrl, Scope, StandardErrorResponse, StandardTokenResponse, SubjectIdentifier,
    TokenResponse as _, UserInfoClaims,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey,
        CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreProviderMetadata,
        CoreResponseType, CoreRevocableToken, CoreRevocationErrorResponse,
        CoreTokenIntrospectionResponse, CoreTokenType,
    },
    reqwest,
    url::Url,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;

use super::{Groups, Identity, cookies::CookieSecurity};
use crate::{config::Config, error::ApiError, token::Hash};

/// The cookie that ties a sign-in in progress to the browser that started it.
pub const COOKIE: &str = "discurator_sign_in";
/// Only the callback reads [`COOKIE`].
const COOKIE_PATH: &str = "/api/auth/callback";
/// How long someone has at the provider before the sign-in must restart.
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How long a discovery document (and its signing keys) is trusted before it
/// is fetched again. An ID token signed with an unknown key also refetches it.
const REDISCOVER_AFTER: Duration = Duration::from_secs(60 * 60);

/// The OIDC settings from [`Config`], checked.
#[derive(Debug, Clone)]
pub struct Settings {
    pub issuer: IssuerUrl,
    pub client_id: ClientId,
    pub client_secret: ClientSecret,
    pub redirect_url: RedirectUrl,
    pub groups_claim: String,
    pub required_group: String,
    /// The group that makes its members Administrators, if any.
    pub admin_group: Option<String>,
    /// What the sign-in page calls the provider, if it has a name.
    pub display_name: Option<String>,
}

impl Settings {
    /// `None` when no OIDC setting is present at all; an error when only some
    /// are. [`Config::load`] has taken the empty ones out.
    pub fn from_config(config: &Config) -> anyhow::Result<Option<Self>> {
        let present = [
            ("DISCURATOR_OIDC_ISSUER", config.oidc_issuer.is_some()),
            ("DISCURATOR_OIDC_CLIENT_ID", config.oidc_client_id.is_some()),
            (
                "DISCURATOR_OIDC_CLIENT_SECRET (or the file DISCURATOR_OIDC_CLIENT_SECRET_FILE names)",
                config.oidc_client_secret.is_some(),
            ),
            (
                "DISCURATOR_OIDC_REDIRECT_URL",
                config.oidc_redirect_url.is_some(),
            ),
            (
                "DISCURATOR_OIDC_REQUIRED_GROUP",
                config.oidc_required_group.is_some(),
            ),
        ];
        if !config.has_oidc() {
            return Ok(None);
        }
        let missing: Vec<_> = present
            .iter()
            .filter(|(_, set)| !set)
            .map(|(name, _)| *name)
            .collect();
        if !missing.is_empty() {
            bail!(
                "OIDC sign-in is half configured: {} not set",
                missing.join(", ")
            );
        }
        let (Some(issuer), Some(client_id), Some(secret), Some(redirect_url), Some(group)) = (
            &config.oidc_issuer,
            &config.oidc_client_id,
            &config.oidc_client_secret,
            &config.oidc_redirect_url,
            &config.oidc_required_group,
        ) else {
            unreachable!("checked above");
        };
        let settings = Self {
            issuer: IssuerUrl::new(issuer.clone()).context("DISCURATOR_OIDC_ISSUER")?,
            client_id: ClientId::new(client_id.clone()),
            client_secret: ClientSecret::new(secret.expose().to_owned()),
            redirect_url: RedirectUrl::new(redirect_url.clone())
                .context("DISCURATOR_OIDC_REDIRECT_URL")?,
            groups_claim: config.oidc_groups_claim.clone(),
            required_group: group.clone(),
            admin_group: config
                .oidc_admin_group
                .as_ref()
                .map(|group| group.trim().to_owned()),
            display_name: config
                .oidc_display_name
                .as_ref()
                .map(|name| name.trim().to_owned()),
        };
        if !config.allow_plain_http
            && let Some(host) = plain_http_host(settings.redirect_url.url())
        {
            tracing::warn!(
                redirect_url = %settings.redirect_url.url(),
                "DISCURATOR_OIDC_REDIRECT_URL is plain HTTP on {host}, which isn't a loopback \
                 address: browsers drop the sign-in's Secure cookies there, so signing in will \
                 fail with \"this sign-in wasn't started in this browser\". Signing in needs \
                 HTTPS: serve the server through a reverse proxy that has it, and give the \
                 https:// redirect URL. On a trusted home network without HTTPS, \
                 DISCURATOR_ALLOW_PLAIN_HTTP=true allows it"
            );
        }
        Ok(Some(settings))
    }

    /// Whether the browser comes back to the callback over plain HTTP,
    /// somewhere it drops the sign-in's Secure cookie: `http` from a reverse
    /// proxy ([`super::cookies::forwarded_proto`]) says so, and otherwise
    /// the redirect URL does. Never on a loopback address, where browsers
    /// keep Secure cookies over plain HTTP.
    pub fn drops_secure_cookies(&self, forwarded_proto: Option<&str>) -> bool {
        let url = self.redirect_url.url();
        let plain_http = match forwarded_proto {
            Some(proto) => proto.eq_ignore_ascii_case("http"),
            None => url.scheme() == "http",
        };
        plain_http && !url.host().is_some_and(is_loopback)
    }
}

/// The host of `url` when it is plain HTTP and not a loopback address, where
/// a browser drops Secure cookies.
fn plain_http_host(url: &Url) -> Option<String> {
    let host = url.host()?;
    (url.scheme() == "http" && !is_loopback(host.clone())).then(|| host.to_string())
}

/// Whether browsers count `host` as this machine (a secure context, even
/// over plain HTTP): `localhost` and its subdomains, `127.0.0.0/8` and
/// `::1`.
fn is_loopback(host: openidconnect::url::Host<&str>) -> bool {
    use openidconnect::url::Host;
    match host {
        Host::Domain(name) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            name == "localhost" || name.ends_with(".localhost")
        }
        Host::Ipv4(address) => address.is_loopback(),
        Host::Ipv6(address) => address.is_loopback(),
    }
}

/// The claims beyond the standard ones, by name, so the group claim can be
/// configured.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ExtraClaims(pub serde_json::Map<String, Value>);

impl AdditionalClaims for ExtraClaims {}

type IdTokenFields = openidconnect::IdTokenFields<
    ExtraClaims,
    EmptyExtraTokenFields,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJwsSigningAlgorithm,
>;
type TokenResponse = StandardTokenResponse<IdTokenFields, CoreTokenType>;
type Client = openidconnect::Client<
    ExtraClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    TokenResponse,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

/// The configured provider, with its discovery document once fetched.
pub struct Provider {
    settings: Settings,
    http: reqwest::Client,
    discovered: tokio::sync::Mutex<Option<(Instant, CoreProviderMetadata)>>,
}

/// What someone is told who isn't in the required group.
pub const NOT_IN_GROUP: &str = "you aren't in the group that may use Discurator";

/// A sign-in the provider has sent the browser back from, claimed by
/// [`Provider::take`].
pub struct PendingSignIn {
    nonce: String,
    pkce_verifier: String,
    /// The local path to send the browser to once signed in.
    pub return_to: String,
    /// The hash of the session that is connecting this identity to its User
    /// ([`super::connect`]), rather than signing in.
    pub connecting_session: Option<Vec<u8>>,
}

impl Provider {
    /// Where browsers reach this server, from the redirect URL: its scheme,
    /// host and port, as `https://discurator.example`. Other callbacks
    /// (Discogs', #86) are built on it.
    pub fn origin(&self) -> String {
        self.settings
            .redirect_url
            .url()
            .origin()
            .ascii_serialization()
    }

    pub fn new(settings: Settings) -> anyhow::Result<Self> {
        let http = reqwest::Client::builder()
            // Following redirects from the provider would let it point the
            // server at arbitrary URLs.
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .build()
            .context("building the HTTP client for the OIDC provider")?;
        Ok(Self {
            settings,
            http,
            discovered: tokio::sync::Mutex::new(None),
        })
    }

    /// Whether the browser comes back to the callback where it drops the
    /// sign-in's cookie: [`Settings::drops_secure_cookies`].
    pub fn drops_secure_cookies(&self, forwarded_proto: Option<&str>) -> bool {
        self.settings.drops_secure_cookies(forwarded_proto)
    }

    /// The group that makes its members Administrators, when one is set.
    pub fn admin_group(&self) -> Option<&str> {
        self.settings.admin_group.as_deref()
    }

    /// The issuer whose identities can sign in.
    pub fn issuer(&self) -> &str {
        self.settings.issuer.as_str()
    }

    /// What the sign-in page calls the provider, when it has been given a
    /// name.
    pub fn display_name(&self) -> Option<&str> {
        self.settings.display_name.as_deref()
    }

    /// Start a sign-in that returns to `return_to`, a local path, or with
    /// `connecting`, that session's connecting of its User. Gives the
    /// provider URL to redirect the browser to, and the `state` for
    /// [`cookie`].
    pub async fn begin(
        &self,
        db: &PgPool,
        return_to: &str,
        connecting: Option<&Hash>,
    ) -> Result<(Url, String), ApiError> {
        let client = self.client(false).await?;
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let mut request = client
            .authorize_url(
                AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .add_scope(Scope::new("profile".to_owned()))
            .add_scope(Scope::new("email".to_owned()))
            .set_pkce_challenge(challenge);
        if connecting.is_some() {
            // Someone else may still be signed in at the provider in this
            // browser, and would silently get a way in as this User. Every
            // provider has to support this one (OIDC Core 15.1).
            request = request.add_prompt(CoreAuthPrompt::Login);
        }
        let (url, state, nonce) = request.url();

        sqlx::query!("DELETE FROM oidc_sign_ins WHERE expires_at < now()")
            .execute(db)
            .await?;
        sqlx::query!(
            r#"
            INSERT INTO oidc_sign_ins
                (state, nonce, pkce_verifier, return_to, expires_at, connecting_session)
            VALUES ($1, $2, $3, $4, now() + make_interval(secs => $5), $6)
            "#,
            state.secret(),
            nonce.secret(),
            verifier.secret(),
            return_to,
            SIGN_IN_TIMEOUT.as_secs_f64(),
            connecting.map(Hash::as_bytes),
        )
        .execute(db)
        .await?;
        Ok((url, state.into_secret()))
    }

    /// Claim the sign-in started with `state`. Each can be claimed once, and
    /// only before it times out.
    pub async fn take(&self, db: &PgPool, state: &str) -> Result<PendingSignIn, ApiError> {
        sqlx::query_as!(
            PendingSignIn,
            r#"
            DELETE FROM oidc_sign_ins
            WHERE state = $1 AND expires_at > now()
            RETURNING nonce, pkce_verifier, return_to, connecting_session
            "#,
            state,
        )
        .fetch_optional(db)
        .await?
        .ok_or_else(|| {
            ApiError::BadRequest(
                "this sign-in has expired or was already used; sign in again".into(),
            )
        })
    }

    /// Exchange the provider's `code` for an ID token, verify it, and check
    /// that the person is in the required group. Also gives what the group
    /// claim says about them; nobody is in the admin group when none is set.
    pub async fn complete(
        &self,
        pending: &PendingSignIn,
        code: String,
    ) -> Result<(Identity, Groups), ApiError> {
        let client = self.client(false).await?;
        let response = client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|error| upstream("the identity provider has no token endpoint", error))?
            .set_pkce_verifier(PkceCodeVerifier::new(pending.pkce_verifier.clone()))
            .request_async(&self.http)
            .await
            .map_err(|error| upstream("the identity provider didn't accept the sign-in", error))?;
        let id_token = response.id_token().ok_or_else(|| ApiError::Upstream {
            message: "the identity provider sent no ID token",
            source: anyhow::anyhow!("token response without id_token"),
        })?;

        let nonce = Nonce::new(pending.nonce.clone());
        let verified = id_token
            .claims(&client.id_token_verifier(), &nonce)
            .cloned();
        let (client, claims) = match verified {
            Ok(claims) => (client, claims),
            // The provider may have rotated its keys since discovery.
            Err(ClaimsVerificationError::SignatureVerification(_)) => {
                let client = self.client(true).await?;
                let claims = id_token
                    .claims(&client.id_token_verifier(), &nonce)
                    .map_err(|error| upstream("the ID token didn't verify", error))?
                    .clone();
                (client, claims)
            }
            Err(error) => return Err(upstream("the ID token didn't verify", error)),
        };

        let groups = match claims
            .additional_claims()
            .0
            .get(&self.settings.groups_claim)
        {
            Some(value) => groups(value),
            None => {
                self.userinfo_groups(&client, response.access_token(), claims.subject())
                    .await?
            }
        };
        if !groups.contains(&self.settings.required_group) {
            tracing::info!(
                subject = claims.subject().as_str(),
                "sign-in refused: not in the required group"
            );
            return Err(ApiError::Forbidden(NOT_IN_GROUP.to_owned()));
        }

        let admin = self
            .settings
            .admin_group
            .as_ref()
            .is_some_and(|group| groups.contains(group));

        let email = claims.email().map(|email| email.to_string());
        let name = claims
            .name()
            .and_then(|name| name.get(None))
            .map(|name| name.to_string())
            .or_else(|| claims.preferred_username().map(|name| name.to_string()))
            .or_else(|| email.clone())
            .unwrap_or_else(|| claims.subject().to_string());
        let identity = Identity {
            issuer: claims.issuer().to_string(),
            subject: claims.subject().to_string(),
            name,
            email,
        };
        let groups = Groups {
            names: distinct(groups),
            admin,
        };
        Ok((identity, groups))
    }

    /// The groups claim from the userinfo endpoint, for providers that leave
    /// it out of the ID token. No endpoint means no groups.
    async fn userinfo_groups(
        &self,
        client: &Client,
        access_token: &AccessToken,
        subject: &SubjectIdentifier,
    ) -> Result<Vec<String>, ApiError> {
        let Ok(request) = client.user_info(access_token.clone(), Some(subject.clone())) else {
            return Ok(Vec::new());
        };
        let claims: UserInfoClaims<ExtraClaims, CoreGenderClaim> = request
            .request_async(&self.http)
            .await
            .map_err(|error| upstream("the identity provider's userinfo request failed", error))?;
        Ok(claims
            .additional_claims()
            .0
            .get(&self.settings.groups_claim)
            .map(groups)
            .unwrap_or_default())
    }

    /// A client from the discovery document, fetched again when it is old or
    /// `refresh` is set.
    async fn client(&self, refresh: bool) -> Result<Client, ApiError> {
        let mut discovered = self.discovered.lock().await;
        let metadata = match &*discovered {
            Some((at, metadata)) if !refresh && at.elapsed() < REDISCOVER_AFTER => metadata.clone(),
            _ => {
                let metadata =
                    CoreProviderMetadata::discover_async(self.settings.issuer.clone(), &self.http)
                        .await
                        .map_err(|error| upstream("couldn't reach the identity provider", error))?;
                *discovered = Some((Instant::now(), metadata.clone()));
                metadata
            }
        };
        Ok(Client::from_provider_metadata(
            metadata,
            self.settings.client_id.clone(),
            Some(self.settings.client_secret.clone()),
        )
        .set_redirect_uri(self.settings.redirect_url.clone()))
    }
}

/// The cookie holding the `state` of the sign-in this browser started.
pub fn cookie(state: String, security: CookieSecurity) -> Cookie<'static> {
    Cookie::build((COOKIE, state))
        .path(COOKIE_PATH)
        .http_only(true)
        .secure(security.secure())
        // Lax, because the provider's redirect back is a cross-site
        // navigation, which a Strict cookie wouldn't be sent with.
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(SIGN_IN_TIMEOUT.as_secs() as i64))
        .build()
}

/// What a response adds to the jar to delete [`cookie`].
pub fn removal(security: CookieSecurity) -> Cookie<'static> {
    Cookie::build(COOKIE)
        .path(COOKIE_PATH)
        .http_only(true)
        .secure(security.secure())
        .same_site(SameSite::Lax)
        .build()
}

/// A User's groups as they are kept: each name once, in order, without the
/// empty ones and those PostgreSQL can't hold, which no User group can name.
fn distinct(mut groups: Vec<String>) -> Vec<String> {
    groups.retain(|group| !group.is_empty() && !group.contains('\0'));
    groups.sort();
    groups.dedup();
    groups
}

/// A groups claim: a list of names, or (from some providers) a single one.
fn groups(value: &Value) -> Vec<String> {
    match value {
        Value::String(group) => vec![group.clone()],
        Value::Array(groups) => groups
            .iter()
            .filter_map(|group| group.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn upstream(
    message: &'static str,
    error: impl std::error::Error + Send + Sync + 'static,
) -> ApiError {
    ApiError::Upstream {
        message,
        source: error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn settings(redirect_url: &str) -> Settings {
        Settings {
            issuer: IssuerUrl::new("https://auth.example/".to_owned()).unwrap(),
            client_id: ClientId::new("discurator".to_owned()),
            client_secret: ClientSecret::new("unused".to_owned()),
            redirect_url: RedirectUrl::new(redirect_url.to_owned()).unwrap(),
            groups_claim: "groups".to_owned(),
            required_group: "discurator-users".to_owned(),
            admin_group: None,
            display_name: None,
        }
    }

    #[test]
    fn plain_http_is_only_a_problem_off_loopback() {
        let host = |url: &str| plain_http_host(&Url::parse(url).unwrap());
        assert_eq!(
            host("http://192.0.2.7:8080/api/auth/callback").as_deref(),
            Some("192.0.2.7")
        );
        assert_eq!(
            host("http://discurator.lan/api/auth/callback").as_deref(),
            Some("discurator.lan")
        );
        assert_eq!(
            host("http://[2001:db8::1]/").as_deref(),
            Some("[2001:db8::1]")
        );
        for fine in [
            "https://discurator.example/api/auth/callback",
            "http://localhost:8080/api/auth/callback",
            "http://LOCALHOST/",
            "http://discurator.localhost/",
            "http://127.0.0.1:8080/",
            "http://127.1.2.3/",
            "http://[::1]:8080/",
        ] {
            assert_eq!(host(fine), None, "{fine}");
        }
    }

    #[test]
    fn the_forwarded_scheme_says_how_the_browser_came() {
        let https = settings("https://discurator.example/api/auth/callback");
        assert!(!https.drops_secure_cookies(None));
        assert!(!https.drops_secure_cookies(Some("https")));
        assert!(https.drops_secure_cookies(Some("http")));
        assert!(https.drops_secure_cookies(Some("HTTP")));

        let http = settings("http://192.0.2.7:8080/api/auth/callback");
        assert!(http.drops_secure_cookies(None));
        assert!(http.drops_secure_cookies(Some("http")));
        assert!(!http.drops_secure_cookies(Some("https")));

        let local = settings("http://127.0.0.1:8080/api/auth/callback");
        assert!(!local.drops_secure_cookies(None));
        assert!(!local.drops_secure_cookies(Some("http")));
    }

    #[test]
    fn the_names_kept_are_distinct_and_fit_the_database() {
        let names = ["b", "a", "b", "A", "", "n\0ul"].map(str::to_owned);
        assert_eq!(distinct(names.to_vec()), ["A", "a", "b"]);
    }

    #[test]
    fn a_groups_claim_is_a_list_or_one_name() {
        assert_eq!(groups(&json!(["a", "b", 3])), ["a", "b"]);
        assert_eq!(groups(&json!("a")), ["a"]);
        assert!(groups(&json!({"a": true})).is_empty());
    }
}
