//! Who is making a request.
//!
//! People sign in through an OIDC provider ([`oidc`], ADR 0005), with a
//! username and password ([`password_sign_in`], ADR 0023), or either, as the
//! server is set up. Both leave a server-side session behind a cookie
//! ([`session`]). Their scripts send a
//! personal API token instead ([`crate::personal_tokens`]), as
//! `Authorization: Bearer dsp_…`, and the Mac app its Device token (`dsd_…`,
//! which it gets by signing in through [`codes`]). Every handler that needs
//! to know who is asking takes a [`User`], which any of them gives; a
//! request with none gets 401 before the handler runs. The few that need a
//! person at a browser take a [`SessionUser`], or an [`AdminSession`] when
//! they must be an Administrator too. A token's Token scopes (ADR
//! 0008) are checked here too, so every route is held to them alike: one
//! without the API scope is refused on every route, and a Read-only one on
//! everything but reading ([`READING_POSTS`]).
//!
//! Administrators (`is_admin`) come from two places, kept apart so neither
//! undoes the other: the server's command line
//! (`discurator-server users promote`), the way back in when nobody else can
//! make one, and, when `DISCURATOR_OIDC_ADMIN_GROUP` is set, the provider's
//! group claim at each sign-in ([`sign_in_through_provider`]). A User is an
//! Administrator if either says so.
//!
//! Access is household-wide for now: any signed-in User sees everything and
//! edits the catalogue, and may rip. Managing Agents, Drives and Media
//! libraries, and starting jobs and file operations by hand, takes an
//! [`Admin`]. Handlers still take the `User` explicitly, so per-Collection
//! permissions can be checked against it later without reshaping the API.
//!
//! Agents don't sign in: they send a bearer token ([`crate::token`]) and
//! handlers acting for one take a [`crate::agents::AuthenticatedAgent`].

pub mod address;
pub mod codes;
pub mod connect;
pub mod cookies;
pub mod guesses;
pub mod oidc;
pub mod password;
pub mod password_sign_in;
pub mod session;
pub mod setup;
pub mod totp;
pub mod two_factor;
pub mod username;

use std::time::Duration;

use address::TrustedProxies;
use anyhow::{Context, bail};
use axum::{
    extract::{FromRequestParts, MatchedPath},
    http::{Method, request::Parts},
};
use axum_extra::extract::CookieJar;
use serde::Serialize;
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{
    AppState,
    config::Config,
    error::ApiError,
    event_streams::Key,
    history, personal_tokens, text, token, user_groups,
    users::{self, UserPreferences},
};

/// The issuer recorded for Users made by the dev sign-in, so they can never
/// collide with a provider's.
pub const DEV_ISSUER: &str = "urn:discurator:dev-sign-in";

/// How people sign in, and how long they stay signed in.
pub struct Auth {
    /// The OIDC provider, when one is configured.
    pub oidc: Option<oidc::Provider>,
    /// Signing in with a username and password, when it is on.
    pub passwords: Option<password_sign_in::Passwords>,
    /// Whether `POST /api/auth/dev-login` is on. Only debug builds have that
    /// route at all, so this does nothing in a release build.
    pub dev_sign_in: bool,
    pub session_lifetime: Duration,
    /// Whether a request over plain HTTP gets cookies that aren't `Secure`
    /// (`DISCURATOR_ALLOW_PLAIN_HTTP`, [`cookies`]).
    pub allow_plain_http: bool,
    /// The reverse proxies that say where a request came from. `None`: wrong
    /// passwords aren't counted by address.
    pub trusted_proxies: Option<TrustedProxies>,
}

impl Auth {
    /// The group whose members sign-in makes Administrators, when one is set.
    pub fn admin_group(&self) -> Option<&str> {
        self.oidc.as_ref()?.admin_group()
    }
}

impl Default for Auth {
    /// Nobody can sign in. For tests that only need sessions they make
    /// themselves.
    fn default() -> Self {
        Self {
            oidc: None,
            passwords: None,
            dev_sign_in: false,
            session_lifetime: Duration::from_secs(30 * 24 * 60 * 60),
            allow_plain_http: false,
            trusted_proxies: None,
        }
    }
}

impl Auth {
    /// Check the sign-in settings and set up the provider client. No request
    /// goes to the provider yet: its discovery document is fetched on the
    /// first sign-in, so a provider outage doesn't stop the server starting.
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        if config.dev_sign_in && !cfg!(debug_assertions) {
            bail!("DISCURATOR_DEV_SIGN_IN is set, but release builds have no dev sign-in");
        }
        let oidc = oidc::Settings::from_config(config)?
            .map(oidc::Provider::new)
            .transpose()?;
        let passwords_on = config.has_passwords();
        if oidc.is_none() && !passwords_on && !config.dev_sign_in {
            bail!(
                "nobody could sign in: DISCURATOR_PASSWORD_SIGN_IN is false, and there is no \
                 identity provider. Turn password sign-in on, or set DISCURATOR_OIDC_ISSUER and \
                 the other DISCURATOR_OIDC_* settings"
            );
        }
        if config.session_lifetime_days == 0 {
            bail!("DISCURATOR_SESSION_LIFETIME_DAYS must be at least 1");
        }
        let trusted_proxies = config
            .trusted_proxies
            .as_deref()
            .map(TrustedProxies::parse)
            .transpose()
            .context("DISCURATOR_TRUSTED_PROXIES")?;
        Ok(Self {
            oidc,
            passwords: passwords_on.then(Default::default),
            dev_sign_in: config.dev_sign_in,
            session_lifetime: Duration::from_secs(
                u64::from(config.session_lifetime_days) * 24 * 60 * 60,
            ),
            allow_plain_http: config.allow_plain_http,
            trusted_proxies,
        })
    }
}

/// Someone who signs in to Discurator and owns Collections. Taking a `User`
/// as a handler argument makes the handler require a signed-in one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct User {
    pub id: i64,
    /// From the identity provider's `name` claim (or `preferred_username`),
    /// updated at every sign-in through it. Someone who has only a password
    /// has the name they were given.
    #[schema(example = "Kim Example")]
    pub name: String,
    /// What they sign in with, together with their password. Null for
    /// someone who has no password and only signs in through the identity
    /// provider.
    #[schema(example = "kim")]
    pub username: Option<String>,
    /// From the provider's `email` claim, when it sends one, or as they were
    /// given it.
    pub email: Option<String>,
    /// What they have chosen for themselves, changed with
    /// `PATCH /api/me/preferences`.
    pub preferences: UserPreferences,
    /// Whether they are an Administrator: the server's command line made them
    /// one (`discurator-server users promote`), or the provider's admin group
    /// (`DISCURATOR_OIDC_ADMIN_GROUP`) held them when they last signed in.
    /// Only an Administrator may manage Agents, Drives and Media libraries, or
    /// start jobs and file operations by hand (see [`Admin`]).
    pub is_admin: bool,
}

/// A `users` row as the queries read it.
pub(crate) struct UserRow {
    pub id: i64,
    pub name: String,
    pub username: Option<String>,
    pub email: Option<String>,
    pub display_variants: Vec<String>,
    pub list_views: serde_json::Value,
    pub accent: String,
    pub theme: Option<String>,
    pub time_display: Option<String>,
    pub user_names: Option<String>,
    pub time_zone: Option<String>,
    pub format_locale: Option<String>,
    pub time_locale: Option<String>,
    pub page_size: Option<i64>,
    pub is_admin: bool,
}

impl From<UserRow> for User {
    fn from(row: UserRow) -> Self {
        Self {
            preferences: users::stored(
                row.id,
                &row.display_variants,
                row.list_views,
                &row.accent,
                users::StoredChoices {
                    theme: row.theme,
                    time_display: row.time_display,
                    user_names: row.user_names,
                    time_zone: row.time_zone,
                    format_locale: row.format_locale,
                    time_locale: row.time_locale,
                    page_size: row.page_size,
                },
            ),
            id: row.id,
            name: row.name,
            username: row.username,
            email: row.email,
            is_admin: row.is_admin,
        }
    }
}

/// How a request showed who it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credential {
    /// A session cookie, from signing in.
    Session,
    /// A personal API token, or the Mac app's Device token
    /// ([`personal_tokens::TokenKind`]).
    PersonalToken(personal_tokens::Authenticated),
}

/// A request the server makes to its own REST routes for a User: the MCP
/// server's tools (ADR 0007, `crate::mcp`). It goes in the request's
/// extensions, which only the server's own code can set, never a client, and
/// stands in for the token the MCP client signed in with. That token's
/// Read-only scope still holds; its API scope doesn't matter, since the
/// request didn't come through the REST API.
#[derive(Debug, Clone)]
pub struct Delegated {
    pub user: User,
    pub token: personal_tokens::Authenticated,
}

/// The POSTs a Read-only token may send, as their routes are written: the
/// ones that only read. Every other POST, and every PUT, PATCH and DELETE,
/// changes something. `tests/personal_tokens.rs` goes through the OpenAPI
/// document's POSTs, so a new one has to be put here or on its list of
/// changing ones.
pub const READING_POSTS: [&str; 5] = [
    "/api/artist-credits/preview",
    "/api/fill-in-pull/preview",
    "/api/link-search/preview",
    "/api/texts/preview",
    "/api/media-libraries/preview",
];

/// What a token without the API scope is told on a REST route.
pub const NOT_FOR_API: &str = "this API token is for the MCP server only, not the REST API: make \
                               one with the API scope";

/// What a Read-only token is told when it tries to change something.
pub const READ_ONLY: &str = "this API token is Read-only: it can't change anything";

/// Whether a request only reads: GET, HEAD, or a POST in [`READING_POSTS`].
fn only_reads(parts: &Parts) -> bool {
    if parts.method == Method::GET || parts.method == Method::HEAD {
        return true;
    }
    let route = parts
        .extensions
        .get::<MatchedPath>()
        .map_or_else(|| parts.uri.path(), MatchedPath::as_str);
    parts.method == Method::POST && READING_POSTS.contains(&route)
}

/// `Forbidden` when a token's scopes don't allow this REST request: one
/// without the API scope ([`NOT_FOR_API`]), or a Read-only one that would
/// change something ([`READ_ONLY`]).
fn check_scopes(parts: &Parts, scopes: personal_tokens::Scopes) -> Result<(), ApiError> {
    if !scopes.api {
        return Err(ApiError::Forbidden(NOT_FOR_API.to_owned()));
    }
    if scopes.read_only && !only_reads(parts) {
        return Err(ApiError::Forbidden(READ_ONLY.to_owned()));
    }
    Ok(())
}

/// The User a request is for, and how it said so. A request with
/// `Authorization: Bearer` is taken at its word: the token must be a current
/// personal API token (else 401 `InvalidToken`) whose scopes allow the
/// request (else 403 `Forbidden`), and a session cookie beside it is
/// ignored. Otherwise the session cookie must be valid (else 401
/// `Unauthenticated`).
async fn authenticate(parts: &Parts, state: &AppState) -> Result<(User, Credential), ApiError> {
    if let Some(delegated) = parts.extensions.get::<Delegated>() {
        if delegated.token.scopes.read_only && !only_reads(parts) {
            return Err(ApiError::Forbidden(READ_ONLY.to_owned()));
        }
        text::display::set(&delegated.user.preferences.display_variants);
        let credential = Credential::PersonalToken(delegated.token.clone());
        history::signed_in(&delegated.user, &credential);
        return Ok((delegated.user.clone(), credential));
    }
    let (user, credential) = match token::bearer(&parts.headers) {
        Some(presented) => {
            let (user, token) = personal_tokens::authenticate(&state.db, presented).await?;
            check_scopes(parts, token.scopes)?;
            (user, Credential::PersonalToken(token))
        }
        None => {
            let jar = CookieJar::from_headers(&parts.headers);
            let cookie = jar.get(session::COOKIE).ok_or(ApiError::Unauthenticated)?;
            let user = session::user(&state.db, cookie.value())
                .await?
                .ok_or(ApiError::Unauthenticated)?;
            (user, Credential::Session)
        }
    };
    // Every Text in the response is shown as this User prefers.
    text::display::set(&user.preferences.display_variants);
    // And what it changes is theirs.
    history::signed_in(&user, &credential);
    Ok((user, credential))
}

impl FromRequestParts<AppState> for User {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        authenticate(parts, state).await.map(|(user, _)| user)
    }
}

/// A signed-in [`User`], and what they were let in with, for a response that
/// stays open and has to know when that stops working (`event_streams`).
#[derive(Debug, Clone)]
pub struct Caller {
    pub user: User,
    pub key: Key,
}

impl FromRequestParts<AppState> for Caller {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (user, credential) = authenticate(parts, state).await?;
        let key = match credential {
            Credential::Session => Key::Session(
                CookieJar::from_headers(&parts.headers)
                    .get(session::COOKIE)
                    .map(|cookie| token::hash(cookie.value()))
                    .ok_or(ApiError::Unauthenticated)?,
            ),
            Credential::PersonalToken(token) => Key::Token(token.id),
        };
        Ok(Self { user, key })
    }
}

/// A signed-in User at a browser: like [`User`], but a personal API token or
/// a Device token is refused (403). For what a token mustn't do, such as making more tokens.
#[derive(Debug, Clone)]
pub struct SessionUser(pub User);

impl FromRequestParts<AppState> for SessionUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (user, credential) = authenticate(parts, state).await?;
        require_session(&credential)?;
        Ok(Self(user))
    }
}

/// `Forbidden` for a request that came with a token, not a session.
fn require_session(credential: &Credential) -> Result<(), ApiError> {
    match credential {
        Credential::Session => Ok(()),
        Credential::PersonalToken(token) => Err(ApiError::Forbidden(match token.kind {
            personal_tokens::TokenKind::Personal => {
                "an API token can't do this: sign in to the web app".to_owned()
            }
            personal_tokens::TokenKind::Device => {
                "a Device token can't do this: sign in to the web app".to_owned()
            }
        })),
    }
}

/// What a User who isn't an Administrator is told when they try what only an
/// Administrator may do.
pub const ADMIN_ONLY: &str = "only an Administrator can do that";

/// A signed-in User who is an Administrator: like [`User`], but anyone else is
/// refused (403 `Forbidden`, [`ADMIN_ONLY`]). For managing Agents, Drives
/// and Media libraries, and for starting jobs and file operations by hand.
/// `tests/admins.rs` lists the routes that take one.
#[derive(Debug, Clone)]
pub struct Admin(pub User);

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (user, _) = authenticate(parts, state).await?;
        if user.is_admin {
            Ok(Self(user))
        } else {
            Err(ApiError::Forbidden(ADMIN_ONLY.to_owned()))
        }
    }
}

/// An Administrator at a browser: an [`Admin`] who is a [`SessionUser`] too, so
/// an Administrator's personal API token or Device token is refused (403). For
/// what decides who may sign in or see what (ADR 0023), which a leaked token
/// mustn't be able to change. `tests/admins.rs` lists the routes that take
/// one.
#[derive(Debug, Clone)]
pub struct AdminSession(pub User);

impl FromRequestParts<AppState> for AdminSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let (user, credential) = authenticate(parts, state).await?;
        if !user.is_admin {
            return Err(ApiError::Forbidden(ADMIN_ONLY.to_owned()));
        }
        require_session(&credential)?;
        Ok(Self(user))
    }
}

/// Someone the provider (or the dev sign-in) vouched for.
#[derive(Debug, Clone)]
pub struct Identity {
    pub issuer: String,
    pub subject: String,
    pub name: String,
    pub email: Option<String>,
}

/// What the provider's group claim said about someone.
#[derive(Debug, Clone, Default)]
pub struct Groups {
    /// Every name in it, each once.
    pub names: Vec<String>,
    /// Whether one is the group that makes its members Administrators.
    pub admin: bool,
}

/// What someone is told who proves who they are at the provider, but is
/// disabled here.
pub const DISABLED: &str =
    "an Administrator has disabled your User on this server: ask one to enable it";

/// The User for `identity`, created on their first sign-in. Name and email
/// are refreshed from the claims every time, so changes at the provider show
/// up at the next sign-in. What the provider's groups made of them stays as
/// it was: for the dev sign-in, and for tests.
pub async fn sign_in(db: &PgPool, identity: &Identity) -> Result<User, ApiError> {
    let (user, _) = upsert(db, identity, None).await?;
    Ok(user)
}

/// [`sign_in`] through the provider, which also records what its groups make
/// of them until they sign in again:
///
/// - whether its admin group holds them (`admin_from_group`): that makes
///   them an Administrator from now on, and its absence takes back what an
///   earlier sign-in gave. It never touches the command line's promotion.
/// - the names of all of them (`provider_groups`), which put them in the
///   User groups that name one ([`user_groups`]).
///
/// Also gives the User groups they joined or left by it, for the event bus.
/// `Forbidden` ([`DISABLED`]) for someone an Administrator has disabled.
pub async fn sign_in_through_provider(
    db: &PgPool,
    identity: &Identity,
    groups: &Groups,
) -> Result<(User, Vec<i64>), ApiError> {
    upsert(db, identity, Some(groups)).await
}

async fn upsert(
    db: &PgPool,
    identity: &Identity,
    groups: Option<&Groups>,
) -> Result<(User, Vec<i64>), ApiError> {
    let mut tx = db.begin().await?;
    // Locked, so that of two sign-ins at once each sees what the other made.
    let before = sqlx::query!(
        r#"SELECT id, admin_from_group, provider_groups, disabled_at IS NOT NULL AS "disabled!"
         FROM users WHERE issuer = $1 AND subject = $2 FOR NO KEY UPDATE"#,
        identity.issuer,
        identity.subject,
    )
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(disabled) = before.as_ref().filter(|before| before.disabled) {
        tracing::warn!(
            user = disabled.id,
            "a sign-in was refused: this User is disabled"
        );
        return Err(ApiError::Forbidden(DISABLED.to_owned()));
    }
    let row = sqlx::query!(
        r#"
        INSERT INTO users (issuer, subject, name, email, admin_from_group, provider_groups,
                           last_sign_in_at)
        VALUES ($1, $2, $3, $4, coalesce($5, false), coalesce($6::text[], '{}'), now())
        ON CONFLICT (issuer, subject) DO UPDATE
            SET name = excluded.name, email = excluded.email, last_sign_in_at = now(),
                admin_from_group = coalesce($5, users.admin_from_group),
                provider_groups = coalesce($6::text[], users.provider_groups)
        RETURNING id, name, username, email, display_variants, list_views, accent, theme, time_display, user_names,
                  time_zone, format_locale, time_locale, page_size, is_admin, admin_from_group,
                  provider_groups
        "#,
        identity.issuer,
        identity.subject,
        identity.name,
        identity.email,
        groups.map(|groups| groups.admin),
        groups.map(|groups| &groups.names[..]) as Option<&[String]>,
    )
    .fetch_one(&mut *tx)
    .await?;
    let (was, had) = before.map_or((false, Vec::new()), |before| {
        (before.admin_from_group, before.provider_groups)
    });
    let user_groups = user_groups::joined_or_left(&mut *tx, &had, &row.provider_groups).await?;
    tx.commit().await?;
    if row.admin_from_group != was {
        if row.admin_from_group {
            tracing::info!(
                user = row.id,
                "the provider's admin group made a User an Administrator"
            );
        } else {
            tracing::info!(
                user = row.id,
                still_admin = row.is_admin,
                "a User left the provider's admin group, which no longer makes them an Administrator"
            );
        }
    }
    let user = User::from(UserRow {
        id: row.id,
        name: row.name,
        username: row.username,
        email: row.email,
        display_variants: row.display_variants,
        list_views: row.list_views,
        accent: row.accent,
        theme: row.theme,
        time_display: row.time_display,
        user_names: row.user_names,
        time_zone: row.time_zone,
        format_locale: row.format_locale,
        time_locale: row.time_locale,
        page_size: row.page_size,
        is_admin: row.is_admin,
    });
    Ok((user, user_groups))
}

#[cfg(test)]
// figment's `Jail` closures return its (large) error type by value.
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;
    use figment::Jail;

    fn from_env(jail: &mut Jail, vars: &[(&str, &str)]) -> anyhow::Result<Auth> {
        jail.set_env("DISCURATOR_DATABASE_URL", "postgres://localhost/db");
        for (name, value) in vars {
            jail.set_env(name, value);
        }
        Auth::from_config(&Config::load(None).map_err(|e| anyhow::anyhow!("{e}"))?)
    }

    const OIDC: [(&str, &str); 5] = [
        (
            "DISCURATOR_OIDC_ISSUER",
            "https://auth.example/application/o/discurator/",
        ),
        ("DISCURATOR_OIDC_CLIENT_ID", "discurator"),
        ("DISCURATOR_OIDC_CLIENT_SECRET", "secret"),
        (
            "DISCURATOR_OIDC_REDIRECT_URL",
            "https://cd.example/api/auth/callback",
        ),
        ("DISCURATOR_OIDC_REQUIRED_GROUP", "discurator-users"),
    ];

    #[test]
    fn oidc_needs_every_setting() {
        Jail::expect_with(|jail| {
            let auth = from_env(jail, &OIDC).unwrap();
            assert!(auth.oidc.is_some());
            assert_eq!(auth.session_lifetime, Duration::from_secs(30 * 86_400));
            Ok(())
        });
        Jail::expect_with(|jail| {
            let error = from_env(jail, &OIDC[..3]).err().unwrap().to_string();
            assert!(error.contains("DISCURATOR_OIDC_REDIRECT_URL"), "{error}");
            assert!(error.contains("DISCURATOR_OIDC_REQUIRED_GROUP"), "{error}");
            assert!(!error.contains("DISCURATOR_OIDC_ISSUER"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn the_admin_group_is_optional() {
        Jail::expect_with(|jail| {
            assert_eq!(from_env(jail, &OIDC).unwrap().admin_group(), None);
            jail.set_env("DISCURATOR_OIDC_ADMIN_GROUP", "discurator-admins");
            let auth = from_env(jail, &OIDC).unwrap();
            assert_eq!(auth.admin_group(), Some("discurator-admins"));
            // compose passes an unset variable on as an empty one.
            jail.set_env("DISCURATOR_OIDC_ADMIN_GROUP", " ");
            assert_eq!(from_env(jail, &OIDC).unwrap().admin_group(), None);
            Ok(())
        });
    }

    #[test]
    fn some_way_to_sign_in_is_required() {
        Jail::expect_with(|jail| {
            let error = from_env(jail, &[("DISCURATOR_PASSWORD_SIGN_IN", "false")])
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("nobody could sign in"), "{error}");
            Ok(())
        });
    }

    #[test]
    fn passwords_are_on_without_oidc_and_off_with_it() {
        Jail::expect_with(|jail| {
            let auth = from_env(jail, &[]).unwrap();
            assert!(auth.passwords.is_some() && auth.oidc.is_none());
            let auth = from_env(jail, &OIDC).unwrap();
            assert!(auth.passwords.is_none() && auth.oidc.is_some());
            let auth = from_env(jail, &[("DISCURATOR_PASSWORD_SIGN_IN", "true")]).unwrap();
            assert!(auth.passwords.is_some() && auth.oidc.is_some());
            Ok(())
        });
        // An empty client secret beside the rest is a mistake, not no OIDC.
        Jail::expect_with(|jail| {
            let mut vars = OIDC;
            vars[2].1 = "";
            let error = from_env(jail, &vars).err().unwrap().to_string();
            assert!(error.contains("half configured"), "{error}");
            assert!(error.contains("CLIENT_SECRET"), "{error}");
            Ok(())
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn debug_builds_can_turn_on_the_dev_sign_in() {
        Jail::expect_with(|jail| {
            let auth = from_env(jail, &[("DISCURATOR_DEV_SIGN_IN", "true")]).unwrap();
            assert!(auth.dev_sign_in);
            assert!(auth.oidc.is_none());
            Ok(())
        });
    }

    #[cfg(not(debug_assertions))]
    #[test]
    fn release_builds_refuse_the_dev_sign_in() {
        Jail::expect_with(|jail| {
            let error = from_env(jail, &[("DISCURATOR_DEV_SIGN_IN", "true")])
                .err()
                .unwrap()
                .to_string();
            assert!(error.contains("release builds"), "{error}");
            Ok(())
        });
    }
}
