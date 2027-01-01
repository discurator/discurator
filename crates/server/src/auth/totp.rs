//! The codes of authenticator apps (RFC 6238, TOTP): six digits from a
//! secret and the time, new every 30 seconds.
//!
//! SHA-1, six digits and 30 seconds are what every app supports, and some
//! ignore what a link says of them. Nothing here depends on SHA-1 being free
//! of collisions: it is used as an HMAC.

use ring::hmac;

/// How long a code lasts.
pub const STEP_SECONDS: i64 = 30;
/// How many steps before and after the current one are accepted, for clocks
/// that differ.
const DRIFT: i64 = 1;
/// How many bytes a secret has, as RFC 4226 recommends.
pub const SECRET_LEN: usize = 20;

/// A new secret.
pub fn new_secret() -> [u8; SECRET_LEN] {
    let mut secret = [0; SECRET_LEN];
    getrandom::fill(&mut secret).expect("the operating system's random number generator failed");
    secret
}

/// The step `unix_seconds` is in.
pub fn step_at(unix_seconds: i64) -> i64 {
    unix_seconds.div_euclid(STEP_SECONDS)
}

/// The code of `secret` in `step`, as a number below a million.
fn code(secret: &[u8], step: i64) -> u32 {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let tag = tag.as_ref();
    let at = usize::from(tag[tag.len() - 1] & 0xf);
    let bytes = [tag[at] & 0x7f, tag[at + 1], tag[at + 2], tag[at + 3]];
    u32::from_be_bytes(bytes) % 1_000_000
}

/// The code of `secret` in `step`, as an app shows it.
pub fn shown(secret: &[u8], step: i64) -> String {
    format!("{:06}", code(secret, step))
}

/// The step whose code `typed` is, at `now`, if it is one that may still be
/// used: after `last`, the last one that was.
pub fn matching_step(secret: &[u8], typed: &str, now: i64, last: Option<i64>) -> Option<i64> {
    let typed = parse(typed)?;
    let current = step_at(now);
    // The latest first: if two steps have the same code, it works once.
    (current - DRIFT..=current + DRIFT)
        .rev()
        .filter(|step| last.is_none_or(|last| *step > last))
        .find(|step| code(secret, *step) == typed)
}

/// Six digits, with whatever spaces an app shows between them.
fn parse(typed: &str) -> Option<u32> {
    let digits: String = typed.chars().filter(|c| !c.is_whitespace()).collect();
    (digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

/// `bytes` in base32 (RFC 4648) without padding, as apps take a secret.
pub fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    bytes
        .chunks(5)
        .flat_map(|chunk| {
            let mut group = [0; 8];
            group[3..3 + chunk.len()].copy_from_slice(chunk);
            let group = u64::from_be_bytes(group);
            (0..(chunk.len() * 8).div_ceil(5))
                .map(move |i| char::from(ALPHABET[(group >> (35 - 5 * i)) as usize & 31]))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The secret RFC 6238's examples use.
    const SECRET: &[u8] = b"12345678901234567890";

    /// RFC 6238, appendix B, without the first two of its eight digits.
    #[test]
    fn codes_are_the_standards() {
        for (time, expected) in [
            (59, "287082"),
            (1_111_111_109, "081804"),
            (1_111_111_111, "050471"),
            (1_234_567_890, "005924"),
            (2_000_000_000, "279037"),
            (20_000_000_000, "353130"),
        ] {
            assert_eq!(shown(SECRET, step_at(time)), expected, "at {time}");
        }
    }

    /// RFC 4648, section 10.
    #[test]
    fn base32_is_the_standards() {
        for (bytes, expected) in [
            ("", ""),
            ("f", "MY"),
            ("fo", "MZXQ"),
            ("foo", "MZXW6"),
            ("foob", "MZXW6YQ"),
            ("fooba", "MZXW6YTB"),
            ("foobar", "MZXW6YTBOI"),
        ] {
            assert_eq!(base32(bytes.as_bytes()), expected);
        }
        assert_eq!(base32(SECRET), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
    }

    #[test]
    fn a_clock_may_be_one_step_off_either_way() {
        let now = 1_111_111_111;
        let at = step_at(now);
        for (off, works) in [(-2, false), (-1, true), (0, true), (1, true), (2, false)] {
            let found = matching_step(SECRET, &shown(SECRET, at + off), now, None);
            assert_eq!(found, works.then_some(at + off), "{off} steps off");
        }
    }

    #[test]
    fn a_code_used_and_the_ones_before_it_are_refused() {
        let now = 1_111_111_111;
        let at = step_at(now);
        let with_last = |off: i64, last| {
            matching_step(SECRET, &shown(SECRET, at + off), now, Some(at + last)).is_some()
        };
        assert!(!with_last(0, 0));
        assert!(!with_last(-1, 0));
        assert!(with_last(1, 0));
        assert!(with_last(0, -1));
        assert!(!with_last(1, 1));
    }

    #[test]
    fn only_six_digits_are_a_code() {
        let now = 1_111_111_111;
        assert!(matching_step(SECRET, " 050 471\n", now, None).is_some());
        for typed in [
            "",
            "50471",
            "0050471",
            "05047l",
            "+50471",
            "٠٥٠٤٧١",
            "050-471",
        ] {
            assert_eq!(matching_step(SECRET, typed, now, None), None, "{typed}");
        }
    }
}
