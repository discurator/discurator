//! Revisions: how a `PUT` that replaces a whole object refuses to put back
//! what its editor saw over someone else's change (#200, #256).
//!
//! Releases, Copies, Artists, Locations, Collections and Media libraries
//! each have a `revision` that starts at 1 and goes up with every change to
//! what their `PUT` body holds. Their `GET`, `POST` and `PUT` answer with
//! `ETag: "<revision>"`. A `PUT` with `If-Match` names the revisions it may
//! start from ([`Expected`]); the replace checks them under the object's
//! row lock ([`Expected::check`]), so of two saves that started from the
//! same revision, one gets 412 `precondition_failed`. Without `If-Match` (or
//! with `*`) the object is replaced whatever it is now, so scripts keep
//! working.

use axum::http::{HeaderMap, HeaderValue, header};

use crate::error::ApiError;

/// Which revisions of an object a replace may start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Expected<'a> {
    /// Whatever it is now.
    Any,
    /// One of these (an `If-Match` naming none of them fails).
    OneOf(&'a [i64]),
}

impl<'a> Expected<'a> {
    /// What [`if_match`] allows.
    pub fn from(allowed: &'a Option<Vec<i64>>) -> Self {
        match allowed {
            Some(revisions) => Self::OneOf(revisions),
            None => Self::Any,
        }
    }

    /// `PreconditionFailed` unless `current`, the revision of the `what`
    /// being replaced (locked by the caller), is one this allows.
    pub fn check(self, what: &str, current: i64) -> Result<(), ApiError> {
        match self {
            Self::OneOf(revisions) if !revisions.contains(&current) => {
                Err(ApiError::PreconditionFailed(format!(
                    "The {what} has changed since then: it is at revision {current} now."
                )))
            }
            _ => Ok(()),
        }
    }
}

/// The `ETag` header of a response holding an object at `revision`.
pub type WithETag = [(header::HeaderName, HeaderValue); 1];

pub fn etag(revision: i64) -> WithETag {
    let tag = HeaderValue::from_str(&format!("\"{revision}\""))
        .expect("a quoted number is a valid header value");
    [(header::ETAG, tag)]
}

/// The revisions `If-Match` allows, or `None` without one (or with `*`):
/// each `"<revision>"` it lists. A weak or foreign tag never matches.
/// `BadRequest` for a header that isn't a list of entity tags.
pub fn if_match(headers: &HeaderMap) -> Result<Option<Vec<i64>>, ApiError> {
    let bad = || ApiError::BadRequest("If-Match must be * or entity tags such as \"3\"".into());
    let mut revisions = Vec::new();
    let mut any = false;
    for value in headers.get_all(header::IF_MATCH) {
        for tag in value.to_str().map_err(|_| bad())?.split(',') {
            let tag = tag.trim();
            if tag == "*" {
                any = true;
                continue;
            }
            let (weak, quoted) = match tag.strip_prefix("W/") {
                Some(rest) => (true, rest),
                None => (false, tag),
            };
            let opaque = quoted
                .strip_prefix('"')
                .and_then(|rest| rest.strip_suffix('"'))
                .filter(|opaque| !opaque.contains('"'))
                .ok_or_else(bad)?;
            if !weak && let Ok(revision) = opaque.parse() {
                revisions.push(revision);
            }
        }
    }
    let given = headers.contains_key(header::IF_MATCH);
    Ok((given && !any).then_some(revisions))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(values: &[&str]) -> Result<Option<Vec<i64>>, ApiError> {
        let mut headers = HeaderMap::new();
        for value in values {
            headers.append(header::IF_MATCH, HeaderValue::from_str(value).unwrap());
        }
        if_match(&headers)
    }

    #[test]
    fn if_match_lists_the_revisions_it_allows() {
        assert_eq!(allowed(&[]).unwrap(), None);
        assert_eq!(allowed(&["*"]).unwrap(), None);
        assert_eq!(allowed(&["\"3\""]).unwrap(), Some(vec![3]));
        assert_eq!(
            allowed(&["\"3\", \"5\"", "\"7\""]).unwrap(),
            Some(vec![3, 5, 7])
        );
        // Weak and foreign tags are well-formed but never match.
        assert_eq!(allowed(&["W/\"3\""]).unwrap(), Some(vec![]));
        assert_eq!(allowed(&["\"abc\""]).unwrap(), Some(vec![]));
    }

    #[test]
    fn if_match_that_isnt_entity_tags_is_a_bad_request() {
        for value in ["3", "\"3", "W/3", "\"3\"\"", ""] {
            assert!(
                matches!(allowed(&[value]), Err(ApiError::BadRequest(_))),
                "{value:?}"
            );
        }
    }
}
