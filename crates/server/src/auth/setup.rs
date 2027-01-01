//! Making the first User of a new server (ADR 0023).
//!
//! Whoever reaches a new server first mustn't own it, so making its first
//! User, an Administrator, takes a **Setup code**: a server that has password
//! sign-in on and no Users makes one at each start and writes it to its log
//! ([`Setup::open`]), which only someone who runs the server reads. It is
//! kept in memory, as a hash.
//!
//! **It works once, and only while there are no Users.** [`first_admin`]
//! holds the `users` table against every other writer while it looks and
//! inserts, so of two requests at once, or a request beside a first sign-in
//! through the identity provider, one makes a User and the other finds that
//! there is one. From then on this process has no code any more, even if
//! every User were deleted: the next start makes a new one.
//!
//! A wrong code waits as a wrong password does ([`Guesses`]). There is one
//! count for everyone, since there is one code to guess.

use std::sync::Mutex;

use sqlx::PgPool;

use super::{
    Auth, User, UserRow,
    address::ClientAddress,
    guesses::Guesses,
    password::{self, NewPassword, Turn},
    password_sign_in::FREE_TRIES,
    session,
};
use crate::{
    error::ApiError,
    token::{self, Hash, Plaintext},
    users::NewUser,
};

/// What the wrong codes are counted under.
const EVERYONE: &str = "setup";

/// The Setup code of a server that needs setting up.
#[derive(Debug)]
pub struct Setup {
    /// The hash of the code, while there is one.
    code: Mutex<Option<Hash>>,
    guesses: Guesses,
}

impl Default for Setup {
    /// None: nothing is set up here until [`Setup::open`].
    fn default() -> Self {
        Self {
            code: Mutex::default(),
            guesses: Guesses::new(FREE_TRIES),
        }
    }
}

impl Setup {
    /// Make a Setup code if there are no Users, and return it to be logged.
    pub async fn open(&self, db: &PgPool) -> Result<Option<Plaintext>, sqlx::Error> {
        if any_users(db).await? {
            return Ok(None);
        }
        let code = password::easy_to_type();
        *self.lock() = Some(hashed(&code));
        Ok(Some(Plaintext::new(code)))
    }

    /// Whether the server waits for its Setup code: it has one, and still no
    /// Users.
    pub async fn is_needed(&self, db: &PgPool) -> Result<bool, sqlx::Error> {
        if self.lock().is_none() {
            return Ok(false);
        }
        if any_users(db).await? {
            self.close();
            return Ok(false);
        }
        Ok(true)
    }

    /// Whether `typed` is the code, or how long to wait before it is looked
    /// at.
    fn check(&self, typed: &str, from: ClientAddress) -> Result<(), ApiError> {
        let guess = self
            .guesses
            .begin(EVERYONE)
            .map_err(ApiError::TooManyTries)?;
        // Hashes are compared, so the time it takes tells nothing about the
        // code.
        if *self.lock() == Some(hashed(typed)) {
            guess.right();
            Ok(())
        } else {
            tracing::warn!(address = %from, "a wrong Setup code");
            Err(ApiError::WrongSetupCode)
        }
    }

    fn close(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<Hash>> {
        self.code
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// The hash of a code, however it was typed: its case, its hyphens and
/// spaces don't matter.
fn hashed(code: &str) -> Hash {
    let code: String = code
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    token::hash(&code)
}

async fn any_users(db: impl sqlx::PgExecutor<'_>) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(r#"SELECT EXISTS (SELECT FROM users) AS "any!""#)
        .fetch_one(db)
        .await
}

fn done() -> ApiError {
    ApiError::Conflict("this server has been set up: sign in".to_owned())
}

/// Make the server's first User, an Administrator with a password of their own,
/// for whoever has its Setup code, and start their session. Returns them and
/// the token for its cookie. `Conflict` once there is any User.
pub async fn first_admin(
    db: &PgPool,
    auth: &Auth,
    from: ClientAddress,
    code: &str,
    new: &NewUser,
    password: &str,
) -> Result<(User, String), ApiError> {
    let setup = &auth.passwords.as_ref().ok_or(ApiError::NotFound)?.setup;
    let password = NewPassword::check(password)?;
    if !setup.is_needed(db).await? {
        return Err(done());
    }
    setup.check(code, from)?;
    let (_, hash) = Turn::take().await?.hash(&password).await?;

    let mut tx = db.begin().await?;
    // Against every writer, but not readers. What it waited for shows in the
    // next statement.
    sqlx::query!("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    if any_users(&mut *tx).await? {
        setup.close();
        return Err(done());
    }
    let row = sqlx::query_as!(
        UserRow,
        r#"
        INSERT INTO users (username, name, email, admin_from_command_line, password_hash,
                           password_set_at, last_sign_in_at)
        VALUES ($1, $2, $3, true, $4, clock_timestamp(), now())
        RETURNING id, name, username, email, display_variants, list_views, accent, theme,
                  time_display, user_names, time_zone, format_locale, time_locale, page_size,
                  is_admin
        "#,
        new.username(),
        new.name(),
        new.email(),
        hash,
    )
    .fetch_one(&mut *tx)
    .await?;
    let token = session::create_in(&mut tx, row.id, auth.session_lifetime).await?;
    tx.commit().await?;
    setup.close();
    tracing::info!(
        user = row.id,
        address = %from,
        "the server is set up: its first User is made, an Administrator"
    );
    Ok((User::from(row), token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_the_same_however_it_is_typed() {
        let code = password::easy_to_type();
        let bare = code.replace('-', "");
        for typed in [
            code.clone(),
            code.to_uppercase(),
            format!("  {code}\n"),
            bare.clone(),
            bare.replace(char::is_whitespace, " "),
        ] {
            assert!(hashed(&typed) == hashed(&code), "{typed:?}");
        }
        assert!(hashed(&bare[1..]) != hashed(&code));
        assert!(hashed("") != hashed(&code));
    }
}
