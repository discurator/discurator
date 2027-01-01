//! The server's secret key, which seals what Discurator must keep but never
//! show: the Discogs personal access tokens Collections are linked with,
//! Users' Discogs connections, and their two-factor secrets.
//!
//! The key is 32 random bytes, written in base64, from the `secret_key`
//! setting (`DISCURATOR_SECRET_KEY`, or the file `DISCURATOR_SECRET_KEY_FILE`
//! names) or else from [`FILE_NAME`] in the data directory. Make one with
//! `openssl rand -base64 32`. Without a key the server still starts, but
//! Collections can't be linked to Discogs, and those already linked can't
//! use their tokens, and nobody can set two-factor up or sign in with it. There is no fallback to storing tokens in the clear.
//!
//! Sealing is ChaCha20-Poly1305 (`ring`), an AEAD, with a random 96-bit
//! nonce for each value and the value's place as associated data (for a
//! token, its Collection), so a sealed value copied into another row
//! doesn't open. A sealed value is [`FORMAT`], the nonce, then the
//! ciphertext and its tag.
//!
//! Losing the key means relinking every Collection and resetting two-factor
//! for those who have it on; a wrong key fails to open what was sealed
//! ([`OpenError`]) and nothing else. Rotating the key
//! (re-sealing every token with a new one) isn't supported yet.

use std::{fmt, path::Path, sync::Arc};

use base64::{
    Engine,
    engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD},
};
use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};

use crate::config::Secret;

/// The key file looked for in the data directory when `secret_key` isn't
/// set.
pub const FILE_NAME: &str = "secret.key";

/// The first byte of every sealed value: how it was sealed. A rotation or a
/// change of cipher would be a new one.
pub const FORMAT: u8 = 1;

/// How many bytes a key has.
pub const KEY_LEN: usize = 32;

/// The server's secret key. Cloning it is cheap; `Debug` hides it.
#[derive(Clone)]
pub struct SecretKey(Arc<LessSafeKey>);

/// Why a key couldn't be read.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("the secret key isn't base64")]
    NotBase64,
    #[error("the secret key is {0} bytes; it must be {KEY_LEN} (`openssl rand -base64 32`)")]
    WrongLength(usize),
    #[error("couldn't read the secret key file {path}")]
    File {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// A sealed value that didn't open: sealed with another key, for another
/// place, damaged, or not sealed by this module at all. Deliberately says no
/// more than that.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the value doesn't open with the server's secret key")]
pub struct OpenError;

impl SecretKey {
    /// A key from its base64 (standard or URL-safe, padded or not),
    /// surrounding whitespace ignored.
    pub fn parse(encoded: &str) -> Result<Self, KeyError> {
        let encoded = encoded.trim();
        let bytes = [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD]
            .iter()
            .find_map(|engine| engine.decode(encoded).ok())
            .ok_or(KeyError::NotBase64)?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, KeyError> {
        if bytes.len() != KEY_LEN {
            return Err(KeyError::WrongLength(bytes.len()));
        }
        let key = UnboundKey::new(&CHACHA20_POLY1305, bytes)
            .map_err(|_| KeyError::WrongLength(bytes.len()))?;
        Ok(Self(Arc::new(LessSafeKey::new(key))))
    }

    /// A new random key, for tests.
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        getrandom::fill(&mut bytes).expect("the operating system's random number generator failed");
        Self::from_bytes(&bytes).expect("the length is right")
    }

    /// The key the configuration gives: `setting` when set, or else the key
    /// file in `data_dir` when there is one. `None` when neither is; an
    /// error when the one given doesn't read.
    pub fn load(
        setting: Option<&Secret>,
        data_dir: Option<&Path>,
    ) -> Result<Option<Self>, KeyError> {
        if let Some(setting) = setting {
            return Self::parse(setting.expose()).map(Some);
        }
        let Some(path) = data_dir.map(|dir| dir.join(FILE_NAME)) else {
            return Ok(None);
        };
        match std::fs::read_to_string(&path) {
            Ok(encoded) => Self::parse(&encoded).map(Some),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(source) => Err(KeyError::File {
                path: path.display().to_string(),
                source,
            }),
        }
    }

    /// `plaintext`, sealed for `place` (which must be given again to open
    /// it).
    pub fn seal(&self, plaintext: &[u8], place: &[u8]) -> Vec<u8> {
        let mut nonce = [0u8; NONCE_LEN];
        getrandom::fill(&mut nonce).expect("the operating system's random number generator failed");
        let mut in_out = plaintext.to_vec();
        self.0
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(place),
                &mut in_out,
            )
            .expect("a value this size always seals");
        let mut sealed = Vec::with_capacity(1 + NONCE_LEN + in_out.len());
        sealed.push(FORMAT);
        sealed.extend_from_slice(&nonce);
        sealed.extend_from_slice(&in_out);
        sealed
    }

    /// What [`seal`](Self::seal) sealed for `place`.
    pub fn open(&self, sealed: &[u8], place: &[u8]) -> Result<Vec<u8>, OpenError> {
        let (&format, rest) = sealed.split_first().ok_or(OpenError)?;
        if format != FORMAT || rest.len() < NONCE_LEN {
            return Err(OpenError);
        }
        let (nonce, ciphertext) = rest.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(nonce).map_err(|_| OpenError)?;
        let mut in_out = ciphertext.to_vec();
        let plaintext = self
            .0
            .open_in_place(nonce, Aad::from(place), &mut in_out)
            .map_err(|_| OpenError)?;
        Ok(plaintext.to_vec())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey([redacted])")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLACE: &[u8] = b"discogs token:1";

    #[test]
    fn a_sealed_value_opens_with_its_key_and_place() {
        let key = SecretKey::generate();
        let sealed = key.seal(b"swordfish", PLACE);
        assert_eq!(sealed[0], FORMAT);
        assert!(!sealed.windows(9).any(|window| window == b"swordfish"));
        assert_eq!(key.open(&sealed, PLACE).unwrap(), b"swordfish");
    }

    #[test]
    fn every_seal_has_its_own_nonce() {
        let key = SecretKey::generate();
        assert_ne!(key.seal(b"swordfish", PLACE), key.seal(b"swordfish", PLACE));
    }

    #[test]
    fn a_wrong_key_or_place_fails_cleanly() {
        let key = SecretKey::generate();
        let sealed = key.seal(b"swordfish", PLACE);
        assert_eq!(SecretKey::generate().open(&sealed, PLACE), Err(OpenError));
        assert_eq!(key.open(&sealed, b"discogs token:2"), Err(OpenError));
    }

    #[test]
    fn damaged_values_fail_cleanly() {
        let key = SecretKey::generate();
        let sealed = key.seal(b"swordfish", PLACE);
        for damaged in [
            Vec::new(),
            vec![FORMAT],
            sealed[..sealed.len() - 1].to_vec(),
            [&[2], &sealed[1..]].concat(),
            {
                let mut flipped = sealed.clone();
                *flipped.last_mut().unwrap() ^= 1;
                flipped
            },
        ] {
            assert_eq!(key.open(&damaged, PLACE), Err(OpenError));
        }
    }

    #[test]
    fn keys_parse_from_base64_of_32_bytes() {
        let bytes = [7u8; KEY_LEN];
        for encoded in [
            STANDARD.encode(bytes),
            URL_SAFE_NO_PAD.encode(bytes),
            format!("  {}\n", STANDARD.encode(bytes)),
        ] {
            let key = SecretKey::parse(&encoded).unwrap();
            let other = SecretKey::from_bytes(&bytes).unwrap();
            assert_eq!(other.open(&key.seal(b"x", PLACE), PLACE).unwrap(), b"x");
        }
        assert!(matches!(
            SecretKey::parse(&STANDARD.encode([7u8; 16])),
            Err(KeyError::WrongLength(16))
        ));
        assert!(matches!(
            SecretKey::parse("not base64!"),
            Err(KeyError::NotBase64)
        ));
    }

    #[test]
    fn the_setting_wins_over_the_file() {
        let dir = std::env::temp_dir().join(format!("discurator-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(SecretKey::load(None, Some(&dir)).unwrap().is_none());
        assert!(SecretKey::load(None, None).unwrap().is_none());

        let from_file = SecretKey::generate();
        let sealed = from_file.seal(b"x", PLACE);
        // The file's key isn't readable back from a `SecretKey`, so write
        // one and compare by what opens.
        let bytes = [9u8; KEY_LEN];
        std::fs::write(dir.join(FILE_NAME), format!("{}\n", STANDARD.encode(bytes))).unwrap();
        let loaded = SecretKey::load(None, Some(&dir)).unwrap().unwrap();
        let expected = SecretKey::from_bytes(&bytes).unwrap();
        assert_eq!(
            expected.open(&loaded.seal(b"y", PLACE), PLACE).unwrap(),
            b"y"
        );
        assert!(loaded.open(&sealed, PLACE).is_err());

        let setting = Secret::new(STANDARD.encode([3u8; KEY_LEN]));
        let loaded = SecretKey::load(Some(&setting), Some(&dir))
            .unwrap()
            .unwrap();
        assert!(expected.open(&loaded.seal(b"z", PLACE), PLACE).is_err());

        std::fs::write(dir.join(FILE_NAME), "short").unwrap();
        assert!(SecretKey::load(None, Some(&dir)).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn debug_hides_the_key() {
        assert_eq!(
            format!("{:?}", SecretKey::generate()),
            "SecretKey([redacted])"
        );
    }
}
