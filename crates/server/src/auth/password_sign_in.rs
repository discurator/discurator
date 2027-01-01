//! Signing in with a username and password, and changing one's own password
//! (ADR 0023).
//!
//! **Every refusal is the same.** A wrong password, a username nobody has, a
//! User without a password, a Temporary password that has expired and a User
//! who is disabled all get
//! [`ApiError::WrongPassword`], after a password was hashed either way, so
//! neither the answer nor the time it takes tells whether there is such a
//! User. The log says which it was, and never holds a username nobody has:
//! people type their password there.
//!
//! **A session is only started for the password that was checked.** Checking
//! takes a while, and the password may be changed meanwhile, which ends the
//! User's sessions. So the session is made in the transaction that finds
//! `password_set_at` unchanged, holding the User's row: either it is made
//! first, and ended with the others, or not at all. The same goes for
//! two-factor, which may be turned on or off meanwhile, and for its code,
//! which only one of two sign-ins at once can use.
//!
//! **Two-factor** ([`two_factor`]) comes after a right password: without a
//! code the answer is [`ApiError::TwoFactorCodeNeeded`], and a wrong one is
//! refused like a wrong password. When signing in, the password alone doesn't
//! clear the count of wrong tries. Otherwise someone who knows it could send
//! it without a code after every few guesses at one, and never have to wait.

use chrono::{DateTime, Utc};
use sqlx::{PgConnection, PgPool};

use super::{
    Auth, User, UserRow,
    address::ClientAddress,
    guesses::{Guess, Guesses},
    password::{self, NewPassword, Turn},
    session,
    setup::Setup,
    totp, two_factor, username,
};
use crate::{error::ApiError, secret_key::SecretKey};

/// How many wrong passwords for a username are free of a wait.
pub const FREE_TRIES: u32 = 5;
/// How many from an address are: several people may share one.
pub const FREE_TRIES_FROM_ADDRESS: u32 = 20;

/// Password sign-in, where it is on.
#[derive(Debug)]
pub struct Passwords {
    /// The wrong tries for each username, whether or not anyone has it.
    by_username: Guesses,
    /// The wrong tries from each address, whatever the username.
    by_address: Guesses,
    /// Making the first User, while there are none.
    pub setup: Setup,
}

impl Default for Passwords {
    fn default() -> Self {
        password::warm_up();
        Self {
            by_username: Guesses::new(FREE_TRIES),
            by_address: Guesses::new(FREE_TRIES_FROM_ADDRESS),
            setup: Setup::default(),
        }
    }
}

/// A User's password as it was when it was checked.
struct Checked {
    user_id: i64,
    hash: String,
    set_at: DateTime<Utc>,
    temporary: bool,
    /// Their sealed two-factor secret, if they have it on.
    two_factor_secret: Option<Vec<u8>>,
    /// The step whose code they gave, to be used up when a session starts.
    two_factor_step: Option<i64>,
}

/// A try that counts as wrong until it's said not to be, by username and,
/// where that is known, by address.
#[must_use]
pub(super) struct Tries<'a> {
    username: Guess<'a>,
    address: Option<Guess<'a>>,
}

impl Tries<'_> {
    /// All of it was right.
    fn right(self) {
        self.username.right();
        // Not cleared: whoever guesses may have a User of their own.
        if let Some(address) = self.address {
            address.not_wrong();
        }
    }

    /// Nothing was wrong, but it doesn't make up for what was before.
    pub(super) fn not_wrong(self) {
        self.username.not_wrong();
        if let Some(address) = self.address {
            address.not_wrong();
        }
    }
}

/// What comes after a right password.
enum Then<'a> {
    /// Nothing: they are signed in, and only prove that it is them.
    Nothing,
    /// The code, if they have two-factor on.
    Code {
        key: Option<&'a SecretKey>,
        typed: Option<&'a str>,
    },
}

impl Passwords {
    /// Begin a try for the username `name`, or say how long it has to wait.
    pub(super) fn begin(&self, name: &str, from: ClientAddress) -> Result<Tries<'_>, ApiError> {
        let address = from
            .key()
            .map(|key| self.by_address.begin(&key))
            .transpose()
            .map_err(ApiError::TooManyTries)?;
        match self.by_username.begin(&username::canonical(name)) {
            Ok(username) => Ok(Tries { username, address }),
            Err(wait) => {
                // It isn't looked at, so it isn't a wrong one.
                if let Some(address) = address {
                    address.not_wrong();
                }
                Err(ApiError::TooManyTries(wait))
            }
        }
    }

    /// Check that `typed` is the password of `user`, who is signed in, and
    /// return when it was set.
    pub(super) async fn check_own(
        &self,
        db: &PgPool,
        from: ClientAddress,
        user: &User,
        typed: &str,
    ) -> Result<DateTime<Utc>, ApiError> {
        let name = user.username.as_deref().ok_or(ApiError::WrongPassword)?;
        let (checked, _) = self.check(db, from, name, typed, Then::Nothing).await?;
        if checked.user_id != user.id {
            // Someone else has the username since this request signed in.
            return Err(ApiError::WrongPassword);
        }
        Ok(checked.set_at)
    }

    /// Check that `typed` is the password of the User called `name`, counting
    /// it against the username, and the address where that is known,
    /// when it isn't. Also returns the [`Turn`], for
    /// a hash that follows.
    async fn check(
        &self,
        db: &PgPool,
        from: ClientAddress,
        name: &str,
        typed: &str,
        then: Then<'_>,
    ) -> Result<(Checked, Turn), ApiError> {
        let name = username::canonical(name);
        // Before waiting for a turn, so that tries that must wait anyway
        // don't hold up the others.
        let address = from.key();
        let waits = [
            self.by_username.wait(&name),
            address.as_deref().and_then(|key| self.by_address.wait(key)),
        ];
        if let Some(wait) = waits.into_iter().flatten().max() {
            return Err(ApiError::TooManyTries(wait));
        }
        let turn = Turn::take().await?;
        let tries = self.begin(&name, from)?;
        // What can't be a username is nobody's.
        let found = if username::is_well_formed(&name) {
            sqlx::query!(
                r#"
                SELECT id, password_hash AS "hash!", password_set_at AS "set_at!",
                       password_expires_at IS NOT NULL AS "temporary!",
                       coalesce(password_expires_at <= now(), false) AS "expired!",
                       disabled_at IS NOT NULL AS "disabled!",
                       two_factor_secret, two_factor_last_step
                FROM users WHERE lower(username) = $1
                "#,
                name,
            )
            .fetch_optional(db)
            .await?
        } else {
            None
        };
        let (turn, right) = turn
            .verify(typed, found.as_ref().map(|user| user.hash.as_str()))
            .await?;
        match found {
            Some(user) if right && !user.expired && !user.disabled => {
                let step = match (then, &user.two_factor_secret) {
                    (Then::Nothing, _) | (Then::Code { .. }, None) => None,
                    (Then::Code { key, typed }, Some(sealed)) => {
                        let secret = match two_factor::open(key, user.id, sealed) {
                            Ok(secret) => secret,
                            Err(error) => {
                                tries.not_wrong();
                                return Err(error);
                            }
                        };
                        let Some(typed) = typed else {
                            tries.not_wrong();
                            tracing::info!(
                                user = user.id,
                                address = %from,
                                "a right password, which a two-factor code has to follow"
                            );
                            return Err(ApiError::TwoFactorCodeNeeded);
                        };
                        let now = Utc::now().timestamp();
                        let last = user.two_factor_last_step;
                        let Some(step) = totp::matching_step(&secret, typed, now, last) else {
                            tracing::warn!(
                                user = user.id,
                                address = %from,
                                "a wrong two-factor code after the right password"
                            );
                            return Err(ApiError::WrongPassword);
                        };
                        Some(step)
                    }
                };
                tries.right();
                Ok((
                    Checked {
                        user_id: user.id,
                        hash: user.hash,
                        set_at: user.set_at,
                        temporary: user.temporary,
                        two_factor_secret: user.two_factor_secret,
                        two_factor_step: step,
                    },
                    turn,
                ))
            }
            Some(user) => {
                tracing::warn!(
                    user = user.id,
                    address = %from,
                    "{}",
                    match (right, user.disabled) {
                        (false, _) => "a wrong password",
                        (true, true) => "a password was refused: this User is disabled",
                        (true, false) =>
                            "a password was refused: this Temporary password has expired",
                    }
                );
                Err(ApiError::WrongPassword)
            }
            None => {
                tracing::warn!(
                    address = %from,
                    "a password was refused: nobody has the username that was typed"
                );
                Err(ApiError::WrongPassword)
            }
        }
    }
}

/// What someone signs in with.
#[derive(Clone, Copy)]
pub struct Credentials<'a> {
    pub username: &'a str,
    pub password: &'a str,
    /// The code from their authenticator app, if they have two-factor on.
    pub code: Option<&'a str>,
    /// What to have in place of a Temporary password.
    pub new_password: Option<&'a str>,
}

/// Sign the User with a username in with their password, and start a session:
/// returns them and the token for its cookie. With a Temporary password it
/// takes `new_password` too, which becomes their own and ends any other
/// session they have; without one it is `NewPasswordNeeded`, which leaves the
/// code unused. With two-factor on it takes a code first, checked with `key`;
/// without one it is `TwoFactorCodeNeeded`.
pub async fn sign_in(
    db: &PgPool,
    auth: &Auth,
    key: Option<&SecretKey>,
    from: ClientAddress,
    credentials: Credentials<'_>,
) -> Result<(User, String), ApiError> {
    let passwords = auth.passwords.as_ref().ok_or(ApiError::NotFound)?;
    let typed = credentials.password;
    let new_password = credentials
        .new_password
        .map(|new| different(typed, new))
        .transpose()?;
    let then = Then::Code {
        key,
        typed: credentials.code,
    };
    let (checked, turn) = passwords
        .check(db, from, credentials.username, typed, then)
        .await?;
    // What to keep in place of the hash there is: the new password's, or the
    // same one's with today's parameters.
    let (new_hash, rehashed) = match (&new_password, checked.temporary) {
        (Some(new), true) => (Some(turn.hash(new).await?.1), None),
        (None, true) => return Err(ApiError::NewPasswordNeeded),
        (Some(_), false) => {
            return Err(ApiError::BadRequest(
                "a new password is only for signing in with a Temporary password: change a \
                 password of your own once signed in"
                    .to_owned(),
            ));
        }
        (None, false) if password::is_outdated(&checked.hash) => {
            (None, Some(turn.rehash(typed).await?.1))
        }
        (None, false) => {
            drop(turn);
            (None, None)
        }
    };

    session::clear_expired(db).await?;
    let mut tx = db.begin().await?;
    if let Some(hash) = &new_hash {
        replace(&mut tx, &checked, hash, None).await?;
    }
    let row = sqlx::query_as!(
        UserRow,
        r#"
        UPDATE users SET last_sign_in_at = now(), password_hash = coalesce($3, password_hash),
                         two_factor_last_step = coalesce($5, two_factor_last_step)
        WHERE id = $1 AND ($2::timestamptz IS NULL OR password_set_at = $2)
          AND disabled_at IS NULL
          AND two_factor_secret IS NOT DISTINCT FROM $4
          AND ($5::bigint IS NULL OR two_factor_last_step < $5)
        RETURNING id, name, username, email, display_variants, list_views, accent, theme,
                  time_display, user_names, time_zone, format_locale, time_locale, page_size,
                  is_admin
        "#,
        checked.user_id,
        // `replace` has checked it, and changed it.
        new_hash.is_none().then_some(checked.set_at),
        rehashed,
        checked.two_factor_secret,
        checked.two_factor_step,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::WrongPassword)?;
    let token = session::create_in(&mut tx, row.id, auth.session_lifetime).await?;
    tx.commit().await?;
    tracing::info!(user = row.id, address = %from, "signed in with a password");
    if new_hash.is_some() {
        tracing::info!(
            user = row.id,
            "chose a password in place of a Temporary one"
        );
    }
    Ok((User::from(row), token))
}

/// Change `user`'s own password from `current` to `new`. Ends their sessions
/// but the one `session` is the cookie of. Their tokens stay.
pub async fn change(
    db: &PgPool,
    auth: &Auth,
    from: ClientAddress,
    user: &User,
    session: &str,
    current: &str,
    new: &str,
) -> Result<(), ApiError> {
    let passwords = auth.passwords.as_ref().ok_or(ApiError::NotFound)?;
    let new = different(current, new)?;
    let name = user.username.as_deref().ok_or_else(|| {
        ApiError::Conflict(
            "you have no password to change: an Administrator can give you one".to_owned(),
        )
    })?;
    let (checked, turn) = passwords
        .check(db, from, name, current, Then::Nothing)
        .await?;
    if checked.user_id != user.id {
        // Someone else has the username since this request signed in.
        return Err(ApiError::WrongPassword);
    }
    let (_, hash) = turn.hash(&new).await?;
    let mut tx = db.begin().await?;
    replace(&mut tx, &checked, &hash, Some(session)).await?;
    tx.commit().await?;
    tracing::info!(user = user.id, address = %from, "changed their password");
    Ok(())
}

/// `new`, if it may be a password and isn't the `current` one again.
fn different(current: &str, new: &str) -> Result<NewPassword, ApiError> {
    let new = NewPassword::check(new)?;
    if new.is(current) {
        return Err(ApiError::BadRequest(
            "the new password is the same as the old one".to_owned(),
        ));
    }
    Ok(new)
}

/// Put `hash` in place of the `checked` password, if it is still the User's,
/// and end their sessions but `keep`'s.
async fn replace(
    tx: &mut PgConnection,
    checked: &Checked,
    hash: &str,
    keep: Option<&str>,
) -> Result<(), ApiError> {
    sqlx::query!(
        r#"
        UPDATE users SET password_hash = $3, password_set_at = clock_timestamp(),
                         password_expires_at = NULL
        WHERE id = $1 AND password_set_at = $2
        RETURNING id
        "#,
        checked.user_id,
        checked.set_at,
        hash,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::WrongPassword)?;
    session::end_all(tx, checked.user_id, keep).await?;
    Ok(())
}
