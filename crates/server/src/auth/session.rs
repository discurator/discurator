//! Server-side sessions. The browser holds a random token in an HttpOnly
//! cookie; the database holds only its SHA-256, the User and the expiry.
//! The token has no prefix, unlike [`crate::token`]'s bearer tokens, because
//! it never leaves the cookie.

use std::time::Duration;

use axum_extra::extract::cookie::{Cookie, SameSite};
use sqlx::{PgConnection, PgPool};

use super::{User, UserRow, cookies::CookieSecurity};
use crate::token::{hash, random};

/// The session cookie's name.
pub const COOKIE: &str = "discurator_session";

/// Start a session for `user_id` and return the token for its cookie.
/// Expired sessions are cleared out on the way.
pub async fn create(db: &PgPool, user_id: i64, lifetime: Duration) -> Result<String, sqlx::Error> {
    clear_expired(db).await?;
    create_in(&mut *db.acquire().await?, user_id, lifetime).await
}

/// Delete the sessions that have expired. Never in a transaction that has
/// touched other sessions: two of those could each wait for the other's.
pub async fn clear_expired(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query!("DELETE FROM sessions WHERE expires_at < now()")
        .execute(db)
        .await?;
    Ok(())
}

/// [`create`], in a transaction, without clearing the expired ones.
pub async fn create_in(
    db: &mut PgConnection,
    user_id: i64,
    lifetime: Duration,
) -> Result<String, sqlx::Error> {
    let token = random();
    let hash = hash(&token);
    sqlx::query!(
        r#"
        INSERT INTO sessions (token_hash, user_id, expires_at)
        VALUES ($1, $2, now() + make_interval(secs => $3))
        "#,
        hash.as_bytes(),
        user_id,
        lifetime.as_secs_f64(),
    )
    .execute(db)
    .await?;
    Ok(token)
}

/// The User whose unexpired session `token` belongs to, unless they are
/// disabled.
pub async fn user(db: &PgPool, token: &str) -> Result<Option<User>, sqlx::Error> {
    let hash = hash(token);
    sqlx::query_as!(
        UserRow,
        r#"
        SELECT users.id, users.name, users.username, users.email, users.display_variants,
               users.list_views, users.accent, users.theme, users.time_display, users.user_names,
               users.time_zone, users.format_locale, users.time_locale, users.page_size,
               users.is_admin
        FROM sessions JOIN users ON users.id = sessions.user_id
        WHERE sessions.token_hash = $1 AND sessions.expires_at > now()
          AND users.disabled_at IS NULL
        "#,
        hash.as_bytes(),
    )
    .fetch_optional(db)
    .await
    .map(|row| row.map(User::from))
}

/// End the session `token` belongs to, if it still exists.
pub async fn delete(db: &PgPool, token: &str) -> Result<(), sqlx::Error> {
    let hash = hash(token);
    sqlx::query!(
        "DELETE FROM sessions WHERE token_hash = $1",
        hash.as_bytes()
    )
    .execute(db)
    .await?;
    Ok(())
}

/// End every session of User `user_id` but the one `keep` is the token of,
/// when their password changes. The Mac app's sign-ins they allowed that
/// haven't been finished ([`super::codes`]) end too: one allowed from a
/// session that shouldn't have been could otherwise still turn into a token.
pub async fn end_all(
    db: &mut PgConnection,
    user_id: i64,
    keep: Option<&str>,
) -> Result<(), sqlx::Error> {
    let keep = keep.map(hash);
    sqlx::query!(
        "DELETE FROM sessions WHERE user_id = $1 AND ($2::bytea IS NULL OR token_hash <> $2)",
        user_id,
        keep.as_ref().map(crate::token::Hash::as_bytes),
    )
    .execute(&mut *db)
    .await?;
    sqlx::query!(
        "DELETE FROM authorization_codes WHERE user_id = $1",
        user_id
    )
    .execute(db)
    .await?;
    Ok(())
}

/// The cookie that carries `token`. Lax rather than Strict so the browser
/// still sends it on the first page after the provider redirects back.
pub fn cookie(token: String, lifetime: Duration, security: CookieSecurity) -> Cookie<'static> {
    let max_age = i64::try_from(lifetime.as_secs()).unwrap_or(i64::MAX);
    Cookie::build((COOKIE, token))
        .path("/")
        .http_only(true)
        .secure(security.secure())
        .same_site(SameSite::Lax)
        .max_age(time::Duration::seconds(max_age))
        .build()
}

/// What a response adds to the jar to delete the session cookie. The path
/// must match [`cookie`]'s.
pub fn removal(security: CookieSecurity) -> Cookie<'static> {
    Cookie::build(COOKIE)
        .path("/")
        .http_only(true)
        .secure(security.secure())
        .same_site(SameSite::Lax)
        .build()
}
