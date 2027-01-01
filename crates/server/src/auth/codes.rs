//! Authorization codes with PKCE (RFC 7636): how a native app signs in
//! through the server's own sign-in page (ADR 0013).
//!
//! The app opens the server's start route in a system sign-in sheet with a
//! [`Request`]: a challenge (the SHA-256 of a verifier only it knows), its
//! redirect and its device's name. The User signs in as usual and allows
//! it, and the server [`issue`]s a one-time code to the redirect. The app
//! then sends the code with its verifier, and [`redeem`] gives back the
//! [`Grant`]: whose it is and what for. What to issue for a grant (a Device
//! token for the Mac app) is the caller's, so MCP's OAuth sign-in (#466)
//! can use the same codes for its own kind of token.
//!
//! - A code is `dsc_` and 43 base64url characters ([`crate::token`]), kept
//!   only as its hash, for [`LIFETIME`].
//! - It works once: [`redeem`] deletes it, whatever the outcome, so a wrong
//!   verifier spends it too. A wrong verifier, an expired, reused or unknown
//!   code all fail alike ([`INVALID_GRANT`]), so a caller learns nothing
//!   about which.
//! - The redirect is checked against its client's schemes ([`Client`]), and
//!   only the scheme, since a native app owns its whole scheme.

use std::time::Duration;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use url::Url;
use utoipa::ToSchema;

use crate::{
    error::ApiError,
    personal_tokens,
    token::{Kind, Plaintext},
};

/// Authorization codes: `dsc_` and 43 base64url characters.
pub const CODE: Kind = Kind::new("dsc_");

/// How long a code works after it is issued.
pub const LIFETIME: Duration = Duration::from_secs(120);

/// What every failed exchange is told, whatever the reason.
pub const INVALID_GRANT: &str =
    "the code is unknown, expired or already used, or the verifier doesn't match it: sign in again";

/// What a code is for: who may start a sign-in, and where its code goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "authorization_client", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum Client {
    /// The Mac app, for a Device token.
    MacApp,
}

impl Client {
    /// The redirect schemes its codes may go to.
    pub fn schemes(self) -> &'static [&'static str] {
        match self {
            Self::MacApp => &["discurator"],
        }
    }
}

/// A sign-in to issue a code for, as the app started it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub client: Client,
    /// The device's name, normalised ([`personal_tokens::normalise_device`]).
    pub device: String,
    /// The S256 challenge: base64url, without padding, of the verifier's
    /// SHA-256.
    pub code_challenge: String,
    /// Where the code goes.
    pub redirect_uri: Url,
}

impl Request {
    /// Check what the app sent: `BadRequest` saying what is wrong.
    pub fn check(
        client: Client,
        device: &str,
        code_challenge: &str,
        code_challenge_method: Option<&str>,
        redirect_uri: &str,
    ) -> Result<Self, ApiError> {
        if code_challenge_method.unwrap_or("S256") != "S256" {
            return Err(ApiError::BadRequest(
                "code_challenge_method must be S256".to_owned(),
            ));
        }
        let well_formed = code_challenge.len() == 43
            && code_challenge
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !well_formed {
            return Err(ApiError::BadRequest(
                "code_challenge must be the base64url SHA-256 of the verifier, without padding"
                    .to_owned(),
            ));
        }
        let redirect_uri = Url::parse(redirect_uri)
            .ok()
            .filter(|url| client.schemes().contains(&url.scheme()))
            .ok_or_else(|| {
                ApiError::BadRequest(format!(
                    "redirect_uri must be a {} URL",
                    client
                        .schemes()
                        .iter()
                        .map(|scheme| format!("{scheme}:"))
                        .collect::<Vec<_>>()
                        .join(" or ")
                ))
            })?;
        Ok(Self {
            client,
            device: personal_tokens::normalise_device(device)?,
            code_challenge: code_challenge.to_owned(),
            redirect_uri,
        })
    }
}

/// What a redeemed code was issued for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    pub user_id: i64,
    pub client: Client,
    pub device: String,
}

/// Issue a code for User `user_id`, who allowed `request`, and return where
/// to send the browser: the request's redirect with `code`, and `state`
/// when the app sent one. Codes that have expired are cleared out first.
pub async fn issue(
    db: &PgPool,
    user_id: i64,
    request: &Request,
    state: Option<&str>,
) -> Result<Url, ApiError> {
    let issued = CODE.generate();
    let mut tx = db.begin().await?;
    sqlx::query!("DELETE FROM authorization_codes WHERE expires_at < now()")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r#"
        INSERT INTO authorization_codes
            (code_hash, user_id, client, device, code_challenge, redirect_uri, expires_at)
        VALUES ($1, $2, $3, $4, $5, $6, now() + make_interval(secs => $7))
        "#,
        issued.hash.as_bytes(),
        user_id,
        request.client as Client,
        request.device,
        request.code_challenge,
        request.redirect_uri.as_str(),
        LIFETIME.as_secs_f64(),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(redirect(&request.redirect_uri, &issued.token, state))
}

/// `redirect_uri` with `code` and `state` added to its query.
fn redirect(redirect_uri: &Url, code: &Plaintext, state: Option<&str>) -> Url {
    let mut url = redirect_uri.clone();
    {
        let mut query = url.query_pairs_mut();
        query.append_pair("code", code.expose());
        if let Some(state) = state {
            query.append_pair("state", state);
        }
    }
    url
}

/// The grant `code` was issued for, when `code_verifier` is the verifier of
/// its challenge and it hasn't expired. The code is spent either way.
/// `BadRequest` ([`INVALID_GRANT`]) for anything else.
pub async fn redeem(db: &PgPool, code: &str, code_verifier: &str) -> Result<Grant, ApiError> {
    let invalid = || ApiError::BadRequest(INVALID_GRANT.to_owned());
    let hash = CODE.hash(code).ok_or_else(invalid)?;
    let row = sqlx::query!(
        r#"
        DELETE FROM authorization_codes WHERE code_hash = $1
        RETURNING user_id, client AS "client: Client", device, code_challenge,
                  expires_at > now() AS "current!"
        "#,
        hash.as_bytes(),
    )
    .fetch_optional(db)
    .await?
    .ok_or_else(invalid)?;
    if !row.current || !verifies(code_verifier, &row.code_challenge) {
        return Err(invalid());
    }
    Ok(Grant {
        user_id: row.user_id,
        client: row.client,
        device: row.device,
    })
}

/// Whether `verifier` is a well-formed PKCE verifier (43 to 128 of
/// `A-Z a-z 0-9 - . _ ~`) whose S256 challenge is `challenge`.
pub fn verifies(verifier: &str, challenge: &str) -> bool {
    let well_formed = (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'));
    well_formed && challenge_of(verifier) == challenge
}

/// The S256 challenge of `verifier`.
pub fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rfcs_example_verifies() {
        // RFC 7636, Appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        assert_eq!(challenge_of(verifier), challenge);
        assert!(verifies(verifier, challenge));
        assert!(!verifies(&verifier.replace('d', "e"), challenge));
        // Too short, though its challenge matches.
        assert!(!verifies("short", &challenge_of("short")));
    }

    #[test]
    fn a_request_is_checked() {
        let challenge = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";
        let request = Request::check(
            Client::MacApp,
            " Studio ",
            challenge,
            None,
            "discurator://signed-in",
        )
        .unwrap();
        assert_eq!(request.device, "Studio");
        assert_eq!(request.redirect_uri.as_str(), "discurator://signed-in");
        for (device, challenge, method, redirect) in [
            ("Studio", challenge, Some("plain"), "discurator://signed-in"),
            ("Studio", "abc", None, "discurator://signed-in"),
            ("Studio", challenge, None, "https://evil.example/"),
            ("Studio", challenge, None, "not a url"),
            ("", challenge, None, "discurator://signed-in"),
        ] {
            assert!(
                matches!(
                    Request::check(Client::MacApp, device, challenge, method, redirect),
                    Err(ApiError::BadRequest(_))
                ),
                "{device:?} {challenge:?} {method:?} {redirect:?}"
            );
        }
    }

    #[test]
    fn the_redirect_carries_the_code_and_state() {
        let code = CODE.generate().token;
        let url = redirect(
            &Url::parse("discurator://signed-in?from=sheet").unwrap(),
            &code,
            Some("a b"),
        );
        assert_eq!(
            url.as_str(),
            format!(
                "discurator://signed-in?from=sheet&code={}&state=a+b",
                code.expose()
            )
        );
    }
}
