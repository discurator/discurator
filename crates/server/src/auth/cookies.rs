//! Whether a response's cookies are `Secure` (ADR 0023).
//!
//! They are, always, unless `DISCURATOR_ALLOW_PLAIN_HTTP` is on and the
//! request came over plain HTTP: browsers drop `Secure` cookies there,
//! anywhere but on a loopback address. Every cookie the server sets or
//! deletes takes a [`CookieSecurity`], which only [`Auth::cookie_security`]
//! makes, so none can be sent without asking.

use axum::http::{HeaderMap, header::ORIGIN};

use super::Auth;

/// Whether this response's cookies are `Secure`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CookieSecurity {
    secure: bool,
}

impl CookieSecurity {
    /// The cookies' `Secure` attribute.
    pub fn secure(self) -> bool {
        self.secure
    }
}

impl Auth {
    /// How to send the cookies that answer a request with these headers.
    pub fn cookie_security(&self, headers: &HeaderMap) -> CookieSecurity {
        let redirect_is_https = self
            .oidc
            .as_ref()
            .is_some_and(|provider| provider.origin().starts_with("https:"));
        CookieSecurity {
            secure: !(self.allow_plain_http && came_over_plain_http(headers, redirect_is_https)),
        }
    }
}

/// The scheme the browser used, as the proxies passed it on: the first of
/// `X-Forwarded-Proto`'s, which has the others' behind it.
pub fn forwarded_proto(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get("x-forwarded-proto")?.to_str().ok()?;
    Some(value.split(',').next().unwrap_or(value).trim())
}

/// Whether the browser sent this request over plain HTTP. A proxy says so in
/// `X-Forwarded-Proto`. Without one, the page that sent it does (`Origin`,
/// which browsers put on every POST), and then the OIDC redirect URL, so
/// that a proxy that serves HTTPS but doesn't pass the scheme on still gets
/// Secure cookies. With none of them it is plain HTTP, the only thing the
/// server itself speaks.
fn came_over_plain_http(headers: &HeaderMap, redirect_is_https: bool) -> bool {
    if headers.contains_key("x-forwarded-proto") {
        return forwarded_proto(headers).is_some_and(|proto| proto.eq_ignore_ascii_case("http"));
    }
    let origin = headers.get(ORIGIN).and_then(|value| value.to_str().ok());
    match origin.and_then(|origin| origin.split_once("://")) {
        Some((scheme, _)) => scheme.eq_ignore_ascii_case("http"),
        None => !redirect_is_https,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()))
            .collect()
    }

    #[test]
    fn the_request_says_how_the_browser_came() {
        for (pairs, redirect_is_https, plain) in [
            (&[][..], false, true),
            (&[], true, false),
            (&[("x-forwarded-proto", "http")], true, true),
            (&[("x-forwarded-proto", "HTTP, https")], false, true),
            (&[("x-forwarded-proto", "https")], false, false),
            (&[("x-forwarded-proto", "https, http")], false, false),
            // Something else than HTTP isn't taken for it.
            (&[("x-forwarded-proto", "")], false, false),
            (&[("origin", "http://nas:8080")], true, true),
            (&[("origin", "https://cd.example")], false, false),
            (&[("origin", "null")], false, true),
            (&[("origin", "null")], true, false),
            // The proxy knows better than the page.
            (
                &[
                    ("x-forwarded-proto", "https"),
                    ("origin", "http://nas:8080"),
                ],
                false,
                false,
            ),
        ] {
            assert_eq!(
                came_over_plain_http(&headers(pairs), redirect_is_https),
                plain,
                "{pairs:?}, {redirect_is_https}"
            );
        }
    }

    #[test]
    fn only_the_setting_allows_cookies_that_are_not_secure() {
        let plain = headers(&[("x-forwarded-proto", "http")]);
        let https = headers(&[("x-forwarded-proto", "https")]);
        let off = Auth::default();
        assert!(off.cookie_security(&plain).secure());
        assert!(off.cookie_security(&HeaderMap::new()).secure());
        let on = Auth {
            allow_plain_http: true,
            ..Auth::default()
        };
        assert!(!on.cookie_security(&plain).secure());
        assert!(!on.cookie_security(&HeaderMap::new()).secure());
        assert!(on.cookie_security(&https).secure());
    }
}
