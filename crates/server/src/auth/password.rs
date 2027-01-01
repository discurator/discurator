//! Users' passwords (ADR 0023): what one may be, and hashing and checking
//! them.
//!
//! - **Rules.** [`NewPassword::check`]: at least [`MIN_CHARS`] characters,
//!   at most [`MAX_CHARS`], and nothing else. Unicode is normalised (NFC), so
//!   a password typed on another keyboard is the same one.
//! - **Hashing** is Argon2id with [`params`], kept as a PHC string, which
//!   holds the parameters and the salt. A hash made with others still
//!   checks, and [`is_outdated`] says to make it again.
//! - **[`Turn`]s.** Each hash takes [`MEMORY_KIB`] of memory, so only
//!   [`AT_ONCE`] are made or checked at a time, and the rest wait. One who
//!   waits longer than [`TURN_TIMEOUT`] is told to try again.
//! - **Temporary passwords** ([`temporary`]) are made by the server, with 80
//!   random bits in letters and digits that aren't mistaken for one another
//!   ([`easy_to_type`]).

use std::{fmt, sync::Arc, time::Duration};

use anyhow::{Context, anyhow};
use argon2::{
    Algorithm, Argon2, Params, Version,
    password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash},
};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use unicode_normalization::UnicodeNormalization;

use crate::{error::ApiError, token::Plaintext};

/// The fewest characters a password has.
pub const MIN_CHARS: usize = 12;

/// The most. Long enough for any passphrase or password manager.
pub const MAX_CHARS: usize = 256;

/// How long a Temporary password works.
pub const TEMPORARY_LIFETIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// The memory each hash takes, in KiB, and how many times it goes over it:
/// OWASP's recommendation for Argon2id with one lane.
pub const MEMORY_KIB: u32 = 19 * 1024;
const PASSES: u32 = 2;
const LANES: u32 = 1;

/// How many passwords are hashed or checked at once, in the whole process.
pub const AT_ONCE: usize = 4;

/// How long a request waits for its [`Turn`].
const TURN_TIMEOUT: Duration = Duration::from_secs(10);

/// A User's new password, checked against the rules.
#[derive(Clone, PartialEq, Eq)]
pub struct NewPassword(String);

impl NewPassword {
    /// `input`, normalised, if it may be a password; `BadRequest` saying why
    /// not otherwise.
    pub fn check(input: &str) -> Result<Self, ApiError> {
        let password = normalised(input);
        let chars = password.chars().count();
        if chars < MIN_CHARS {
            return Err(ApiError::BadRequest(format!(
                "a password has at least {MIN_CHARS} characters"
            )));
        }
        if chars > MAX_CHARS {
            return Err(ApiError::BadRequest(format!(
                "a password has at most {MAX_CHARS} characters"
            )));
        }
        Ok(Self(password))
    }

    /// Whether `typed` is the same password.
    pub fn is(&self, typed: &str) -> bool {
        self.0 == normalised(typed)
    }
}

impl fmt::Debug for NewPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewPassword([redacted])")
    }
}

fn normalised(password: &str) -> String {
    password.nfc().collect()
}

/// A turn at hashing: at most [`AT_ONCE`] are out at a time.
pub struct Turn {
    /// Given back when it is dropped.
    _permit: OwnedSemaphorePermit,
}

impl Turn {
    /// Wait for one. `Busy` when none comes in time.
    pub async fn take() -> Result<Self, ApiError> {
        static TURNS: std::sync::LazyLock<Arc<Semaphore>> =
            std::sync::LazyLock::new(|| Arc::new(Semaphore::new(AT_ONCE)));
        match tokio::time::timeout(TURN_TIMEOUT, TURNS.clone().acquire_owned()).await {
            Ok(permit) => Ok(Self {
                _permit: permit.expect("never closed"),
            }),
            Err(_) => Err(ApiError::Busy {
                message: "too many Users are signing in at once: try again in a moment",
                source: anyhow!("no turn at checking a password within {TURN_TIMEOUT:?}"),
            }),
        }
    }

    /// Whether `typed` is the password `hash` was made from. Without a
    /// `hash`, as when there is no such User, it takes as long and says no.
    pub async fn verify(self, typed: &str, hash: Option<&str>) -> anyhow::Result<(Self, bool)> {
        let typed = normalised(typed);
        let hash = hash.map(str::to_owned);
        self.blocking(move || match hash {
            Some(hash) => verify(&typed, &hash),
            None => {
                verify(&typed, nobodys())?;
                Ok(false)
            }
        })
        .await
    }

    /// The hash to keep for `password`.
    pub async fn hash(self, password: &NewPassword) -> anyhow::Result<(Self, String)> {
        let password = password.0.clone();
        self.blocking(move || hash(&password)).await
    }

    /// `typed`, which was just verified against an outdated hash, hashed
    /// again.
    pub async fn rehash(self, typed: &str) -> anyhow::Result<(Self, String)> {
        let password = normalised(typed);
        self.blocking(move || hash(&password)).await
    }

    /// Run `work` off the async threads. The turn goes with it: a request
    /// dropped meanwhile doesn't let another in before the memory is free.
    async fn blocking<T: Send + 'static>(
        self,
        work: impl FnOnce() -> anyhow::Result<T> + Send + 'static,
    ) -> anyhow::Result<(Self, T)> {
        tokio::task::spawn_blocking(move || work().map(|done| (self, done)))
            .await
            .context("hashing a password")?
    }
}

fn argon2() -> Argon2<'static> {
    let params =
        Params::new(MEMORY_KIB, PASSES, LANES, None).expect("the parameters are within bounds");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

fn hash(password: &str) -> anyhow::Result<String> {
    argon2()
        .hash_password(password.as_bytes())
        .map(|hash| hash.to_string())
        .map_err(|error| anyhow!("hashing a password: {error}"))
}

fn verify(password: &str, hash: &str) -> anyhow::Result<bool> {
    use argon2::password_hash::Error;
    let parsed =
        PasswordHash::new(hash).map_err(|error| anyhow!("reading a password's hash: {error}"))?;
    match argon2().verify_password(password.as_bytes(), &parsed) {
        Ok(()) => Ok(true),
        Err(Error::PasswordInvalid) => Ok(false),
        Err(error) => Err(anyhow!("checking a password: {error}")),
    }
}

/// A hash of nothing anyone knows, to check a password against when there is
/// no User's to check it against.
fn nobodys() -> &'static str {
    static HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    HASH.get_or_init(|| hash(&crate::token::random()).expect("hashing a random string works"))
}

/// Make the hash that stands in for a missing User's now, so that the first
/// sign-in doesn't take longer for making it.
pub fn warm_up() {
    nobodys();
}

/// Whether `hash` was made with other parameters than a new one would be.
pub fn is_outdated(hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return true;
    };
    let current = Params::try_from(&parsed).is_ok_and(|params| {
        (params.m_cost(), params.t_cost(), params.p_cost()) == (MEMORY_KIB, PASSES, LANES)
    });
    !(current
        && parsed.algorithm == Algorithm::Argon2id.ident()
        && parsed.version == Some(Version::V0x13.into()))
}

/// A new Temporary password, to show once, and the hash to keep.
pub async fn temporary() -> Result<(Plaintext, String), ApiError> {
    let password = easy_to_type();
    let checked = NewPassword(password.clone());
    let (_, hash) = Turn::take().await?.hash(&checked).await?;
    Ok((Plaintext::new(password), hash))
}

/// A secret to be read and typed once, a Temporary password or the Setup
/// code: four groups of four, such as `k7m2-x9pq-4rtz-8hwn`, with 80 random
/// bits.
pub fn easy_to_type() -> String {
    // Crockford's base 32, in lower case: no i, l, o or u.
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
    let mut password = String::with_capacity(19);
    for (i, byte) in bytes.iter().enumerate() {
        if i > 0 && i % 4 == 0 {
            password.push('-');
        }
        password.push(char::from(ALPHABET[usize::from(byte % 32)]));
    }
    password
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_has_a_length_and_no_other_rules() {
        assert!(NewPassword::check("aaaaaaaaaaa").is_err());
        assert!(NewPassword::check("aaaaaaaaaaaa").is_ok());
        // Characters, not bytes.
        assert!(NewPassword::check(&"ä".repeat(11)).is_err());
        assert!(NewPassword::check(&"ä".repeat(MAX_CHARS)).is_ok());
        assert!(NewPassword::check(&"a".repeat(MAX_CHARS + 1)).is_err());
        // Spaces count, at the ends too.
        assert!(NewPassword::check("  a passw  d").is_ok());
        let password = NewPassword::check("correct horse").unwrap();
        assert!(!format!("{password:?}").contains("horse"));
    }

    #[tokio::test]
    async fn a_hash_checks_its_password_only() {
        let password = NewPassword::check("p\u{e4}\u{e4}syp\u{e4}\u{e4}syp\u{e4}\u{e4}").unwrap();
        let (turn, hash) = Turn::take().await.unwrap().hash(&password).await.unwrap();
        assert!(
            hash.starts_with("$argon2id$v=19$m=19456,t=2,p=1$"),
            "{hash}"
        );
        assert!(!is_outdated(&hash));
        // The same letters, composed differently.
        let decomposed = "pa\u{308}a\u{308}sypa\u{308}a\u{308}sypa\u{308}a\u{308}";
        let (turn, right) = turn.verify(decomposed, Some(&hash)).await.unwrap();
        assert!(right);
        let (turn, right) = turn.verify("something else", Some(&hash)).await.unwrap();
        assert!(!right);
        let (_, right) = turn.verify("anything", None).await.unwrap();
        assert!(!right);
    }

    #[test]
    fn other_parameters_are_outdated() {
        let salt_and_hash = "c29tZXNhbHRzb21lc2FsdA$MmI5ZTQ1YzFhMGYzNGQ1NjE3ODkwYWJjZGVmMDEyMzQ";
        for (hash, outdated) in [
            ("$argon2id$v=19$m=19456,t=2,p=1$", false),
            ("$argon2id$v=19$m=4096,t=2,p=1$", true),
            ("$argon2id$v=19$m=19456,t=1,p=1$", true),
            ("$argon2i$v=19$m=19456,t=2,p=1$", true),
        ] {
            assert_eq!(
                is_outdated(&format!("{hash}{salt_and_hash}")),
                outdated,
                "{hash}"
            );
        }
        assert!(is_outdated("nonsense"));
    }

    #[test]
    fn temporary_passwords_are_random_and_long_enough() {
        let one = easy_to_type();
        assert_eq!(one.len(), 19);
        assert!(NewPassword::check(&one).is_ok());
        assert_ne!(one, easy_to_type());
    }
}
