//! Usernames: what a User types with their password.
//!
//! Letters without accents, digits, `.`, `_` and `-`, starting with a letter
//! or a digit, and not only digits. So one never looks like an email address
//! or an id, which the command line also names Users by
//! ([`crate::users::find`]), and two never look alike in different
//! alphabets. They are unique whatever their case, and kept as written.

use crate::error::ApiError;

/// The longest username.
pub const MAX_CHARS: usize = 64;

/// `input`, trimmed, if it can be a username; `BadRequest` saying what one
/// looks like otherwise.
pub fn checked(input: &str) -> Result<String, ApiError> {
    let username = input.trim();
    if is_well_formed(username) {
        Ok(username.to_owned())
    } else {
        Err(ApiError::BadRequest(format!(
            "a username has the letters a to z, digits, \".\", \"_\" and \"-\", starts with a \
             letter or a digit, isn't only digits, and has at most {MAX_CHARS} characters"
        )))
    }
}

/// `typed` as usernames are compared: trimmed and in lower case. Only ASCII
/// letters change, which are the only ones a username has, so whatever finds
/// a User is exactly one string, and guesses at them are counted together.
pub fn canonical(typed: &str) -> String {
    typed.trim().to_ascii_lowercase()
}

pub fn is_well_formed(username: &str) -> bool {
    username.len() <= MAX_CHARS
        && username.starts_with(|c: char| c.is_ascii_alphanumeric())
        && username
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && !username.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_username_is_plain() {
        for good in ["kim", "Kim.Example", "k", "7of9", "a_b-c", &"a".repeat(64)] {
            assert_eq!(checked(good).unwrap(), good);
        }
        assert_eq!(checked(" kim ").unwrap(), "kim");
        for bad in [
            "",
            " ",
            "42",
            ".kim",
            "-kim",
            "kim example",
            "kim@example.test",
            "käm",
            "kim\0",
            "\u{212a}im",
            &"a".repeat(65),
        ] {
            assert!(checked(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn case_doesnt_matter() {
        assert_eq!(canonical(" KIM "), "kim");
        // The Kelvin sign isn't a K.
        assert_ne!(canonical("\u{212a}im"), "kim");
    }
}
