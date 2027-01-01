//! Bearer tokens: generated once, shown once, stored only as a hash.
//!
//! Anything that authenticates with `Authorization: Bearer <token>` (Agents
//! now, Users' personal API tokens next) uses this module for the mechanics
//! and keeps only its own table and [`Kind`]:
//!
//! - [`Kind::generate`] makes a new token, `<prefix><43 base64url chars>`
//!   (32 bytes from the operating system's CSPRNG). Return
//!   [`Issued::token`] to the client in that one response and store only
//!   [`Issued::hash`].
//! - [`Kind::hash`] turns a presented token back into the hash to look up,
//!   or `None` when it isn't that kind's, so a wrong kind of token never
//!   reaches the database.
//! - [`bearer`] reads the token from a request's headers.
//!
//! The prefix makes tokens easy to recognise in logs, config files and
//! secret scanners, and tells the kinds apart at a glance. Each kind has its
//! own: `dsa_` for Agents. A fast hash (SHA-256) is enough, because the
//! token is 256 random bits rather than something a person chose, so there
//! is nothing to guess; look the hash up with an equality match on a
//! `UNIQUE` column.

use std::fmt;

use axum::http::{HeaderMap, header::AUTHORIZATION};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use sha2::{Digest, Sha256};

/// How many characters a token has after its prefix: 32 bytes, base64url
/// without padding.
pub const RANDOM_LEN: usize = 43;

/// One kind of token, told apart by its prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    prefix: &'static str,
}

impl Kind {
    /// A kind whose tokens start with `prefix`, such as `"dsa_"`. Prefixes
    /// end in `_` and must not be a prefix of another kind's.
    pub const fn new(prefix: &'static str) -> Self {
        Self { prefix }
    }

    pub const fn prefix(self) -> &'static str {
        self.prefix
    }

    /// A new token of this kind and the hash to store for it.
    pub fn generate(self) -> Issued {
        let token = format!("{}{}", self.prefix, random());
        let hash = hash(&token);
        Issued {
            token: Plaintext(token),
            hash,
        }
    }

    /// The hash to look `presented` up by, or `None` when it can't be one of
    /// this kind's tokens.
    pub fn hash(self, presented: &str) -> Option<Hash> {
        let random = presented.strip_prefix(self.prefix)?;
        let well_formed = random.len() == RANDOM_LEN
            && random
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        well_formed.then(|| hash(presented))
    }
}

/// A freshly generated token.
#[derive(Debug)]
pub struct Issued {
    /// The token itself, for the client. It is never stored, so this is the
    /// only time anyone sees it.
    pub token: Plaintext,
    /// What to store.
    pub hash: Hash,
}

/// A token in plain text. `Debug` hides it, so it can't leak through a log
/// line by accident; [`Plaintext::expose`] gives the value for the response.
pub struct Plaintext(String);

impl Plaintext {
    /// A secret made elsewhere that is shown once like a token, such as a
    /// Temporary password.
    pub(crate) fn new(secret: String) -> Self {
        Self(secret)
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Debug for Plaintext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Plaintext([redacted])")
    }
}

/// The SHA-256 of a token: what the database holds (`bytea`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hash([u8; 32]);

impl Hash {
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

/// The token in `Authorization: Bearer <token>`, if the request has one.
/// The scheme is case-insensitive (RFC 9110).
pub fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

/// 32 bytes from the operating system's CSPRNG, base64url-encoded: the
/// random part of every token, and the whole of a session cookie's.
pub(crate) fn random() -> String {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The SHA-256 of `token`, whatever its kind.
pub(crate) fn hash(token: &str) -> Hash {
    Hash(Sha256::digest(token.as_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const TEST: Kind = Kind::new("dst_");
    const OTHER: Kind = Kind::new("dso_");

    #[test]
    fn a_generated_token_has_the_prefix_and_hashes_back_to_its_hash() {
        let issued = TEST.generate();
        let token = issued.token.expose();
        assert!(token.starts_with("dst_"), "{token}");
        assert_eq!(token.len(), 4 + RANDOM_LEN);
        assert_eq!(TEST.hash(token), Some(issued.hash));
    }

    #[test]
    fn tokens_are_random() {
        assert_ne!(
            TEST.generate().token.into_string(),
            TEST.generate().token.into_string()
        );
    }

    #[test]
    fn another_kinds_token_or_garbage_has_no_hash() {
        let token = TEST.generate().token.into_string();
        assert_eq!(OTHER.hash(&token), None);
        assert_eq!(TEST.hash("dst_"), None);
        assert_eq!(TEST.hash(&token[..token.len() - 1]), None);
        assert_eq!(TEST.hash(&format!("{token}x")), None);
        assert_eq!(TEST.hash(&format!("dst_{}", "!".repeat(RANDOM_LEN))), None);
    }

    #[test]
    fn debug_hides_the_token() {
        let issued = TEST.generate();
        let printed = format!("{issued:?}");
        assert!(!printed.contains(issued.token.expose()), "{printed}");
    }

    #[test]
    fn bearer_reads_the_authorization_header() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        for (value, expected) in [
            ("Bearer dst_abc", Some("dst_abc")),
            ("bearer dst_abc", Some("dst_abc")),
            ("Basic dXNlcjpwYXNz", None),
            ("Bearer ", None),
            ("Bearer", None),
        ] {
            headers.insert(AUTHORIZATION, HeaderValue::from_static(value));
            assert_eq!(bearer(&headers), expected, "{value}");
        }
    }
}
