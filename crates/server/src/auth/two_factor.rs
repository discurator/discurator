//! Two-factor: a code from an authenticator app after a password (#1333,
//! ADR 0023). The codes themselves are [`totp`]'s, and signing in with one
//! is [`password_sign_in`](super::password_sign_in)'s.
//!
//! Setting it up is in two parts. [`offer`] makes a secret and shows it,
//! once, to someone who has just given their password. [`turn_on`] takes the
//! first code from it, which shows that their app has the secret, and only
//! then does signing in ask for one. That code is used up by it, like any
//! other.
//!
//! The secrets are sealed with the server's secret key, for their User, so
//! one copied to another User's row doesn't open. Without the key two-factor
//! can't be set up, and someone who has it on can't sign in with their
//! password: it is never skipped. An Administrator or the command line can turn
//! it off for them ([`reset`]).

use chrono::Utc;
use sqlx::PgPool;

use super::{Auth, User, address::ClientAddress, session, totp};
use crate::{error::ApiError, secret_key::SecretKey};

/// How long a secret that was shown can be turned on, in seconds.
const OFFERED_FOR: f64 = 30.0 * 60.0;

/// What someone without a password is told: two-factor comes after one.
const NO_PASSWORD: &str =
    "you have no password, which two-factor is asked for after: the identity provider has its own";

/// What a User's secret is sealed for.
fn place(user_id: i64) -> Vec<u8> {
    format!("user:{user_id}:two-factor").into_bytes()
}

/// User `user_id`'s `sealed` secret. `Conflict` when the server has no key,
/// or another one. Only for someone who has given their password.
pub(super) fn open(
    key: Option<&SecretKey>,
    user_id: i64,
    sealed: &[u8],
) -> Result<Vec<u8>, ApiError> {
    key.and_then(|key| key.open(sealed, &place(user_id)).ok())
        .ok_or_else(|| {
            tracing::error!(
                user = user_id,
                "a User's two-factor secret doesn't open with the server's secret key: they \
                 can't sign in with their password until the key is back, or their two-factor \
                 is reset with `discurator-server users reset-two-factor`"
            );
            ApiError::Conflict(
                "two-factor codes can't be checked, because the server's secret key is missing \
                 or has changed: whoever runs the server can put it back, or reset your \
                 two-factor"
                    .to_owned(),
            )
        })
}

/// A secret for an authenticator app, to be shown once.
pub struct Offered {
    /// In base32, to type in.
    pub secret: String,
    /// The `otpauth://` link with it, for a QR code.
    pub link: String,
}

/// Make a secret for `user`, who proves with their `password` that it is
/// them. It does nothing until [`turn_on`], and replaces one offered before.
pub async fn offer(
    db: &PgPool,
    auth: &Auth,
    key: Option<&SecretKey>,
    from: ClientAddress,
    user: &User,
    password: &str,
) -> Result<Offered, ApiError> {
    let passwords = auth.passwords.as_ref().ok_or(ApiError::NotFound)?;
    let key = key.ok_or_else(|| {
        ApiError::Conflict(
            "two-factor needs the server's secret key, which its secrets are kept sealed with: \
             whoever runs the server must set one"
                .to_owned(),
        )
    })?;
    let name = user
        .username
        .as_deref()
        .ok_or_else(|| ApiError::Conflict(NO_PASSWORD.to_owned()))?;
    let password_set_at = passwords.check_own(db, from, user, password).await?;
    let secret = totp::new_secret();
    sqlx::query!(
        "UPDATE users SET two_factor_offered = $2, two_factor_offered_at = now()
         WHERE id = $1 AND two_factor_secret IS NULL AND password_set_at = $3
         RETURNING id",
        user.id,
        key.seal(&secret, &place(user.id)),
        password_set_at,
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict(
            "two-factor is on already: turn it off first, to set up another app".to_owned(),
        )
    })?;
    let secret = totp::base32(&secret);
    // A username has nothing a link would need escaped.
    let link = format!(
        "otpauth://totp/Discurator:{name}?secret={secret}&issuer=Discurator&algorithm=SHA1\
         &digits=6&period={}",
        totp::STEP_SECONDS
    );
    Ok(Offered { secret, link })
}

/// Turn two-factor on for `user`, whose app shows `code` for the secret they
/// were offered. Ends their sessions but the one `session` is the cookie of,
/// since those began without one. A wrong code counts as a wrong password.
pub async fn turn_on(
    db: &PgPool,
    auth: &Auth,
    key: Option<&SecretKey>,
    from: ClientAddress,
    user: &User,
    session: &str,
    code: &str,
) -> Result<(), ApiError> {
    let passwords = auth.passwords.as_ref().ok_or(ApiError::NotFound)?;
    let name = user
        .username
        .as_deref()
        .ok_or_else(|| ApiError::Conflict(NO_PASSWORD.to_owned()))?;
    let tries = passwords.begin(name, from)?;
    let mut tx = db.begin().await?;
    let row = sqlx::query!(
        r#"SELECT two_factor_secret IS NOT NULL AS "on!", two_factor_offered AS offered,
                  coalesce(two_factor_offered_at > now() - make_interval(secs => $2), false)
                      AS "fresh!"
           FROM users WHERE id = $1 FOR NO KEY UPDATE"#,
        user.id,
        OFFERED_FOR,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::Unauthenticated)?;
    let refused = |why: &str| Err(ApiError::Conflict(why.to_owned()));
    if row.on {
        tries.not_wrong();
        return refused("two-factor is on already");
    }
    let Some(sealed) = row.offered.filter(|_| row.fresh) else {
        tries.not_wrong();
        return refused("there is no secret waiting for its first code: start setting it up again");
    };
    let secret = match open(key, user.id, &sealed) {
        Ok(secret) => secret,
        Err(error) => {
            tries.not_wrong();
            return Err(error);
        }
    };
    let Some(step) = totp::matching_step(&secret, code, Utc::now().timestamp(), None) else {
        tracing::warn!(user = user.id, address = %from, "a wrong first two-factor code");
        return Err(ApiError::WrongTwoFactorCode);
    };
    tries.not_wrong();
    sqlx::query!(
        "UPDATE users SET two_factor_secret = two_factor_offered, two_factor_last_step = $2,
                          two_factor_offered = NULL, two_factor_offered_at = NULL
         WHERE id = $1",
        user.id,
        step,
    )
    .execute(&mut *tx)
    .await?;
    session::end_all(&mut tx, user.id, Some(session)).await?;
    tx.commit().await?;
    tracing::info!(user = user.id, address = %from, "turned two-factor on");
    Ok(())
}

/// Turn two-factor off for `user`, who proves with their `password` that it
/// is them.
pub async fn turn_off(
    db: &PgPool,
    auth: &Auth,
    from: ClientAddress,
    user: &User,
    password: &str,
) -> Result<(), ApiError> {
    let passwords = auth.passwords.as_ref().ok_or(ApiError::NotFound)?;
    if user.username.is_none() {
        return Err(ApiError::Conflict(NO_PASSWORD.to_owned()));
    }
    let password_set_at = passwords.check_own(db, from, user, password).await?;
    sqlx::query!(
        "UPDATE users SET two_factor_secret = NULL, two_factor_last_step = NULL
         WHERE id = $1 AND two_factor_secret IS NOT NULL AND password_set_at = $2
         RETURNING id",
        user.id,
        password_set_at,
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(|| ApiError::Conflict("two-factor isn't on".to_owned()))?;
    tracing::info!(user = user.id, address = %from, "turned two-factor off");
    Ok(())
}

/// Turn two-factor off for User `id`, for one who lost their phone, and
/// forget a secret they were offered. `false` if it wasn't on. Their sessions
/// go on, as each began with a code or before it was on.
pub async fn reset(db: &PgPool, id: i64) -> Result<bool, ApiError> {
    let mut tx = db.begin().await?;
    let on = sqlx::query_scalar!(
        r#"SELECT two_factor_secret IS NOT NULL AS "on!" FROM users WHERE id = $1
           FOR NO KEY UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    sqlx::query!(
        "UPDATE users SET two_factor_secret = NULL, two_factor_last_step = NULL,
                          two_factor_offered = NULL, two_factor_offered_at = NULL
         WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(on)
}

/// Whether User `id` has two-factor on.
pub async fn is_on(db: &PgPool, id: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM users WHERE id = $1 AND two_factor_secret IS NOT NULL)
               AS "is!""#,
        id
    )
    .fetch_one(db)
    .await
}

/// How many Users have two-factor on whose secret `key` doesn't open.
pub async fn unreadable(db: &PgPool, key: Option<&SecretKey>) -> Result<usize, sqlx::Error> {
    let secrets = sqlx::query!(
        r#"SELECT id, two_factor_secret AS "secret!" FROM users
           WHERE two_factor_secret IS NOT NULL"#
    )
    .fetch_all(db)
    .await?;
    let opens = |id, secret: &[u8]| key.is_some_and(|key| key.open(secret, &place(id)).is_ok());
    Ok(secrets
        .iter()
        .filter(|row| !opens(row.id, &row.secret))
        .count())
}
