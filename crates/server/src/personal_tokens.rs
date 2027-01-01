//! Personal API tokens: how a User's scripts and other programs that aren't
//! a browser act as them (ADR 0005). They send it as `Authorization: Bearer
//! dsp_…`, and [`crate::auth::User`]'s extractor takes it in place of a
//! session.
//!
//! A User makes a token with a name saying what it is for, sees it once, in
//! that response, and revokes it when it is no longer needed; the server
//! keeps only its hash ([`crate::token`]). Revoking deletes the row.
//!
//! - **Token scopes** (ADR 0008, [`Scopes`]). A token is for the REST API,
//!   the MCP server (`/api/mcp`) or both, and may be Read-only. They are
//!   chosen when it is made and never change: a wider token is a new one.
//!   [`crate::auth`]'s extractor checks them, so the REST API and MCP can't
//!   differ. Within its scopes a token can do whatever its User can, as
//!   their session would (`access.rs`). It can't make more tokens (that
//!   needs a session), so a leaked one can't widen itself or leave behind a
//!   replacement that outlives its revocation.
//! - **No expiry.** A token works until it is revoked, or its User is
//!   deleted. `last_used_at` (kept to the minute, so a busy script doesn't
//!   write on every request) shows which ones nothing uses any more.
//! - **Device tokens** ([`TokenKind::Device`], ADR 0013). The Mac app gets
//!   one by signing in ([`crate::auth::codes`]), not by a User making it:
//!   `dsd_…`, named "Mac app on <device>", for the REST API only. One per
//!   Mac: signing in again on the same device replaces its token. It is
//!   listed, authenticated and revoked with the personal API tokens, in the
//!   same table, and its Change sets are `via` `device`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    auth::{User, UserRow},
    error::ApiError,
    token::{Kind, Plaintext},
};

/// Personal API tokens: `dsp_` and 43 base64url characters.
pub const TOKEN: Kind = Kind::new("dsp_");

/// Device tokens: `dsd_` and 43 base64url characters.
pub const DEVICE_TOKEN: Kind = Kind::new("dsd_");

/// The longest name a device can give itself, in characters.
pub const DEVICE_MAX_CHARS: usize = 80;

/// Which kind of token a User's token is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "token_kind", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
pub enum TokenKind {
    /// A personal API token, which the User made for a script or another
    /// program.
    Personal,
    /// A Device token, which the Mac app got when the User signed in to it.
    Device,
}

/// The longest name a token can have, in characters.
pub const NAME_MAX_CHARS: usize = 100;

/// A personal API token, without the token itself, which only its creation
/// shows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PersonalToken {
    pub id: i64,
    /// Whether it is a personal API token or a native app's Device token.
    pub kind: TokenKind,
    /// What it is for, with the device's name for a Device token. Unique among
    /// its User's tokens of its kind, ignoring case.
    #[schema(example = "backup script")]
    pub name: String,
    /// When it was made.
    pub created_at: DateTime<Utc>,
    /// The last time it authenticated a request, to the minute, if it ever
    /// has.
    pub last_used_at: Option<DateTime<Utc>>,
    /// Whether it may be used for the REST API.
    pub api: bool,
    /// Whether it may be used for the MCP server (`/api/mcp`).
    pub mcp: bool,
    /// Whether it may only read: any method but GET and HEAD is refused,
    /// except the few POSTs that only read.
    pub read_only: bool,
}

impl PersonalToken {
    /// Its Token scopes.
    pub fn scopes(&self) -> Scopes {
        Scopes {
            api: self.api,
            mcp: self.mcp,
            read_only: self.read_only,
        }
    }
}

/// A token's Token scopes (ADR 0008): what it may be used for, fixed when it
/// is made. It has API, MCP or both, never neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scopes {
    /// The REST API.
    pub api: bool,
    /// The MCP server.
    pub mcp: bool,
    /// Only reading, through either.
    pub read_only: bool,
}

impl Scopes {
    /// The REST API only, with nothing narrowed: what every token was before
    /// scopes, and what one is made with unless asked otherwise.
    pub const API: Self = Self {
        api: true,
        mcp: false,
        read_only: false,
    };

    /// `BadRequest` for neither API nor MCP, which no token may have.
    pub fn check(self) -> Result<Self, ApiError> {
        if self.api || self.mcp {
            Ok(self)
        } else {
            Err(ApiError::BadRequest(
                "a token needs at least one of the API and MCP scopes".to_owned(),
            ))
        }
    }

    /// The scopes as `tokens list` shows them: `API, MCP, Read-only`.
    pub fn describe(self) -> String {
        [
            (self.api, "API"),
            (self.mcp, "MCP"),
            (self.read_only, "Read-only"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// A token that authenticated a request: its id, kind, name and scopes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Authenticated {
    pub id: i64,
    pub kind: TokenKind,
    pub name: String,
    pub scopes: Scopes,
}

/// A token with the User it belongs to, for the admin command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owned {
    pub token: PersonalToken,
    pub user_id: i64,
    pub user_name: String,
}

/// A token's name, normalised to NFC and trimmed: `BadRequest` when nothing
/// is left, it is too long, or it holds control characters.
pub fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest("the token's name is empty".to_owned()));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the token's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the token's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// Make User `user_id` a token named `name` with `scopes`, and return it
/// with the token itself: the only time that is available. `BadRequest` for
/// a bad name or neither API nor MCP, `Conflict` for a name they already
/// have.
pub async fn create(
    db: &PgPool,
    user_id: i64,
    name: &str,
    scopes: Scopes,
) -> Result<(PersonalToken, Plaintext), ApiError> {
    let name = normalise_name(name)?;
    let scopes = scopes.check()?;
    let issued = TOKEN.generate();
    let token = sqlx::query_as!(
        PersonalToken,
        r#"
        INSERT INTO personal_tokens (user_id, name, token_hash, api, mcp, read_only)
        VALUES ($1, $2, $3, $4, $5, $6)
        RETURNING id, kind AS "kind: TokenKind", name, created_at, last_used_at, api, mcp, read_only
        "#,
        user_id,
        name,
        issued.hash.as_bytes(),
        scopes.api,
        scopes.mcp,
        scopes.read_only,
    )
    .fetch_one(db)
    .await
    .map_err(|error| name_taken(error, &name))?;
    Ok((token, issued.token))
}

/// User `user_id`'s tokens, by name.
pub async fn list(db: &PgPool, user_id: i64) -> Result<Vec<PersonalToken>, sqlx::Error> {
    sqlx::query_as!(
        PersonalToken,
        r#"
        SELECT id, kind AS "kind: TokenKind", name, created_at, last_used_at, api, mcp,
               read_only
        FROM personal_tokens
        WHERE user_id = $1
        ORDER BY kind, lower(name), id
        "#,
        user_id,
    )
    .fetch_all(db)
    .await
}

/// Revoke User `user_id`'s token `id`. `false` when they have no such token.
pub async fn revoke(db: &PgPool, user_id: i64, id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!(
        "DELETE FROM personal_tokens WHERE id = $1 AND user_id = $2",
        id,
        user_id,
    )
    .execute(db)
    .await?;
    Ok(result.rows_affected() > 0)
}

/// Every User's tokens, or only User `user_id`'s, by User and name.
pub async fn list_all(db: &PgPool, user_id: Option<i64>) -> Result<Vec<Owned>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT personal_tokens.id, personal_tokens.kind AS "kind: TokenKind",
               personal_tokens.name, personal_tokens.created_at,
               personal_tokens.last_used_at, personal_tokens.api, personal_tokens.mcp,
               personal_tokens.read_only, users.id AS user_id, users.name AS user_name
        FROM personal_tokens JOIN users ON users.id = personal_tokens.user_id
        WHERE $1::bigint IS NULL OR users.id = $1
        ORDER BY users.id, personal_tokens.kind, lower(personal_tokens.name), personal_tokens.id
        "#,
        user_id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Owned {
            token: PersonalToken {
                id: row.id,
                kind: row.kind,
                name: row.name,
                created_at: row.created_at,
                last_used_at: row.last_used_at,
                api: row.api,
                mcp: row.mcp,
                read_only: row.read_only,
            },
            user_id: row.user_id,
            user_name: row.user_name,
        })
        .collect())
}

/// Revoke the token `id`, whoever's it is, and return it. `None` when there
/// is no such token.
pub async fn revoke_any(db: &PgPool, id: i64) -> Result<Option<Owned>, sqlx::Error> {
    let row = sqlx::query!(
        r#"
        WITH revoked AS (
            DELETE FROM personal_tokens WHERE id = $1
            RETURNING id, user_id, kind, name, created_at, last_used_at, api, mcp, read_only
        )
        SELECT revoked.id AS "id!", revoked.kind AS "kind!: TokenKind", revoked.name AS "name!",
               revoked.created_at AS "created_at!", revoked.last_used_at,
               revoked.api AS "api!", revoked.mcp AS "mcp!", revoked.read_only AS "read_only!",
               users.id AS user_id, users.name AS user_name
        FROM revoked JOIN users ON users.id = revoked.user_id
        "#,
        id,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| Owned {
        token: PersonalToken {
            id: row.id,
            kind: row.kind,
            name: row.name,
            created_at: row.created_at,
            last_used_at: row.last_used_at,
            api: row.api,
            mcp: row.mcp,
            read_only: row.read_only,
        },
        user_id: row.user_id,
        user_name: row.user_name,
    }))
}

/// Revoke every token User `user_id` has, and say how many there were.
pub async fn revoke_all(db: &PgPool, user_id: i64) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!("DELETE FROM personal_tokens WHERE user_id = $1", user_id)
        .execute(db)
        .await?;
    Ok(result.rows_affected())
}

/// A device's name as it gave it, normalised to NFC and trimmed:
/// `BadRequest` when nothing is left, it is too long, or it holds control
/// characters.
pub fn normalise_device(device: &str) -> Result<String, ApiError> {
    let device: String = device.nfc().collect();
    let device = device.trim();
    if device.is_empty() {
        return Err(ApiError::BadRequest(
            "the device's name is empty".to_owned(),
        ));
    }
    if device.chars().count() > DEVICE_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the device's name is longer than {DEVICE_MAX_CHARS} characters"
        )));
    }
    if device.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the device's name has control characters".to_owned(),
        ));
    }
    Ok(device.to_owned())
}

/// What a Mac's Device token is called: "Mac app on Studio".
pub fn device_token_name(device: &str) -> String {
    format!("Mac app on {device}")
}

/// Issue User `user_id` a Device token for the Mac app on `device`, and
/// return it with the token itself: the only time that is available. A
/// Device token the User already has for that device is revoked, so there
/// is one per Mac however often it signs in. `BadRequest` for a bad name.
pub async fn create_device(
    db: &PgPool,
    user_id: i64,
    device: &str,
) -> Result<(PersonalToken, Plaintext), ApiError> {
    let name = device_token_name(&normalise_device(device)?);
    let issued = DEVICE_TOKEN.generate();
    let mut tx = db.begin().await?;
    let replaced = sqlx::query_scalar!(
        r#"
        DELETE FROM personal_tokens
        WHERE user_id = $1 AND kind = 'device' AND lower(name) = lower($2)
        RETURNING id
        "#,
        user_id,
        name,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let token = sqlx::query_as!(
        PersonalToken,
        r#"
        INSERT INTO personal_tokens (user_id, kind, name, token_hash, api, mcp, read_only)
        VALUES ($1, 'device', $2, $3, true, false, false)
        RETURNING id, kind AS "kind: TokenKind", name, created_at, last_used_at, api, mcp, read_only
        "#,
        user_id,
        name,
        issued.hash.as_bytes(),
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    if let Some(replaced) = replaced {
        tracing::info!(
            user = user_id,
            personal_token = replaced,
            "a device signed in again, which revoked its old Device token"
        );
    }
    Ok((token, issued.token))
}

/// The User `presented` is a token of, and the token's id and scopes.
/// Records its use when the last one recorded is over a minute old.
/// `InvalidToken` when it is no current personal API token or Device token.
/// Its scopes aren't checked here: that is the caller's ([`crate::auth`]).
pub async fn authenticate(db: &PgPool, presented: &str) -> Result<(User, Authenticated), ApiError> {
    let hash = TOKEN
        .hash(presented)
        .or_else(|| DEVICE_TOKEN.hash(presented))
        .ok_or(ApiError::InvalidToken)?;
    // The UPDATE runs whether or not the SELECT reads it, and sees the row
    // as it was before.
    let row = sqlx::query!(
        r#"
        WITH found AS (
            SELECT id, user_id, kind, name, last_used_at, api, mcp, read_only
            FROM personal_tokens
            WHERE token_hash = $1
              -- A disabled User's are refused, and work again once they are enabled.
              AND EXISTS (SELECT FROM users WHERE id = user_id AND disabled_at IS NULL)
        ), used AS (
            UPDATE personal_tokens SET last_used_at = now()
            FROM found
            WHERE personal_tokens.id = found.id
              AND (found.last_used_at IS NULL
                   OR found.last_used_at < now() - interval '1 minute')
        )
        SELECT found.id AS "token_id!", found.kind AS "kind!: TokenKind",
               found.name AS "token_name!", found.api AS "api!", found.mcp AS "mcp!",
               found.read_only AS "read_only!", users.id, users.name, users.username, users.email,
               users.display_variants, users.list_views, users.accent, users.theme,
               users.time_display, users.user_names, users.time_zone, users.format_locale,
               users.time_locale,
               users.page_size, users.is_admin
        FROM found JOIN users ON users.id = found.user_id
        "#,
        hash.as_bytes(),
    )
    .fetch_optional(db)
    .await?
    .ok_or(ApiError::InvalidToken)?;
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
    Ok((
        user,
        Authenticated {
            id: row.token_id,
            kind: row.kind,
            name: row.token_name,
            scopes: Scopes {
                api: row.api,
                mcp: row.mcp,
                read_only: row.read_only,
            },
        },
    ))
}

/// `Conflict` for a violation of the unique name index, otherwise the error
/// as it is.
fn name_taken(error: sqlx::Error, name: &str) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("personal_tokens_name") => {
            ApiError::Conflict(format!("you already have a token named \"{name}\""))
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalised_and_checked() {
        assert_eq!(
            normalise_name("  backup script \n").unwrap(),
            "backup script"
        );
        assert_eq!(normalise_name("cafe\u{301}").unwrap(), "caf\u{e9}");
        for bad in ["", "   ", "a\u{7}b", &"x".repeat(NAME_MAX_CHARS + 1)] {
            assert!(
                matches!(normalise_name(bad), Err(ApiError::BadRequest(_))),
                "{bad:?}"
            );
        }
        assert!(normalise_name(&"é".repeat(NAME_MAX_CHARS)).is_ok());
    }

    #[test]
    fn the_prefix_is_not_an_agent_tokens() {
        let token = TOKEN.generate().token.into_string();
        assert!(token.starts_with("dsp_"));
        assert_eq!(crate::agents::TOKEN.hash(&token), None);
        assert_eq!(DEVICE_TOKEN.hash(&token), None);
        let device = DEVICE_TOKEN.generate().token.into_string();
        assert!(device.starts_with("dsd_"));
        assert_eq!(TOKEN.hash(&device), None);
        let agent = crate::agents::TOKEN.generate().token.into_string();
        assert_eq!(TOKEN.hash(&agent), None);
    }
}
