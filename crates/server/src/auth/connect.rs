//! Putting an identity at the provider on a User who signs in with a
//! password, and taking it off (#1332, ADR 0023). A server that starts with
//! passwords and adds OIDC later would otherwise give everyone a second,
//! empty User at their first sign-in through it.
//!
//! Being signed in while proving who one is at the provider is what shows
//! that both are the same person's. So connecting starts with a request only
//! a page of ours can make (a `POST` with JSON), which records the session,
//! and it is finished only by that session, in that browser (the sign-in's
//! `state` cookie), while the session lasts. Otherwise a link could connect
//! whoever is signed in at the provider to whoever follows it. The provider
//! is told to ask for a login (`prompt=login`), even of someone it knows: on a
//! shared computer that may be someone else. An email
//! address is never compared: whoever sets one at the provider could take
//! over someone else's User.
//!
//! Connecting starts no session and ends none.

use sqlx::PgPool;

use super::{Groups, Identity, oidc};
use crate::{
    error::ApiError,
    managed_users::{self, Ways},
    token::Hash,
    user_groups,
};

/// What connecting or disconnecting changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changed {
    pub user_id: i64,
    /// The User groups they joined or left by it.
    pub user_groups: Vec<i64>,
    /// Whether it made them an Administrator, or no longer one.
    pub admin: bool,
}

/// How connecting went, for the page the browser is sent back to: one word,
/// which the page has its own text for. A message in the URL would let a
/// link put any text on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Connected,
    /// The User said no at the provider.
    Denied,
    /// The identity is another User's.
    AnotherUser,
    /// They aren't in the group the server requires.
    NotAllowed,
    /// The session that started it isn't this browser's any more.
    SessionEnded,
    /// Anything else. The server's log has more.
    Failed,
}

impl Outcome {
    pub fn of(error: &ApiError) -> Self {
        match error {
            ApiError::Conflict(why) if why == ANOTHER_USERS => Self::AnotherUser,
            ApiError::Forbidden(why) if why == oidc::NOT_IN_GROUP => Self::NotAllowed,
            ApiError::BadRequest(why) if why == ANOTHER_SESSION => Self::SessionEnded,
            _ => Self::Failed,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Self::Connected => "connected",
            Self::Denied => "denied",
            Self::AnotherUser => "another_user",
            Self::NotAllowed => "not_allowed",
            Self::SessionEnded => "session_ended",
            Self::Failed => "failed",
        }
    }

    /// `path`, a path on this server, with the outcome in its query.
    pub fn back_to(self, path: &str) -> String {
        let (path, fragment) = match path.split_once('#') {
            Some((path, fragment)) => (path, format!("#{fragment}")),
            None => (path, String::new()),
        };
        let and = if path.contains('?') { '&' } else { '?' };
        format!("{path}{and}identity_provider={}{fragment}", self.word())
    }
}

/// Put `identity` on the User whose session `session` is, with what `groups`
/// makes of them, as a sign-in through the provider would.
///
/// `Conflict` if they have an identity already, or another User has this
/// one, and `BadRequest` if the session has ended.
pub async fn connect(
    db: &PgPool,
    session: &Hash,
    identity: &Identity,
    groups: &Groups,
) -> Result<Changed, ApiError> {
    let mut tx = db.begin().await?;
    let before = sqlx::query!(
        r#"SELECT u.id, u.issuer IS NOT NULL AS "connected!", u.is_admin
           FROM sessions s JOIN users u ON u.id = s.user_id
           WHERE s.token_hash = $1 AND s.expires_at > now() AND u.disabled_at IS NULL
           FOR NO KEY UPDATE OF u"#,
        session.as_bytes(),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError::BadRequest(ANOTHER_SESSION.to_owned()))?;
    if before.connected {
        return Err(ApiError::Conflict(CONNECTED.to_owned()));
    }
    let after = sqlx::query!(
        r#"
        UPDATE users SET issuer = $2, subject = $3, name = $4, email = $5,
                         admin_from_group = $6, provider_groups = $7
        WHERE id = $1
        RETURNING is_admin
        "#,
        before.id,
        identity.issuer,
        identity.subject,
        identity.name,
        identity.email,
        groups.admin,
        &groups.names,
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("users_issuer_subject_key") => {
            tracing::warn!(
                user = before.id,
                "connecting the identity provider was refused: the identity is another User's"
            );
            ApiError::Conflict(ANOTHER_USERS.to_owned())
        }
        _ => error.into(),
    })?;
    let user_groups = user_groups::joined_or_left(&mut *tx, &[], &groups.names).await?;
    tx.commit().await?;
    Ok(Changed {
        user_id: before.id,
        user_groups,
        admin: after.is_admin != before.is_admin,
    })
}

/// Whether User `id` has an identity at a provider.
pub async fn is_connected(db: &PgPool, id: i64) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM users WHERE id = $1 AND issuer IS NOT NULL) AS "is!""#,
        id
    )
    .fetch_one(db)
    .await
}

/// What someone is told who already has an identity at the provider.
pub const CONNECTED: &str =
    "you are connected to an identity provider already: disconnect it first";

/// Why an identity that another User has can't be connected.
const ANOTHER_USERS: &str =
    "another User on this server already signs in with that identity: nothing was changed";

/// What someone is told whose browser isn't signed in as it was when they
/// started connecting.
pub const ANOTHER_SESSION: &str = "you are no longer signed in as when you started connecting the identity provider: sign in \
     and start again";

/// Take the identity off User `id`, who then signs in with their password
/// only. Their name and email address stay as they are, and theirs to
/// change; what the provider's groups made of them goes.
///
/// `Conflict` if they couldn't sign in afterwards, or would leave the server
/// without an Administrator who can.
pub async fn disconnect(db: &PgPool, ways: &Ways, id: i64) -> Result<Changed, ApiError> {
    let refused = |why: &str| Err(ApiError::Conflict(why.to_owned()));
    let mut tx = db.begin().await?;
    managed_users::lock_admins(&mut tx).await?;
    let before = sqlx::query!(
        r#"SELECT issuer IS NOT NULL AS "connected!", password_hash IS NOT NULL AS "password!",
                  password_expires_at IS NOT NULL AS "temporary!", is_admin,
                  admin_from_command_line, provider_groups
           FROM users WHERE id = $1 FOR NO KEY UPDATE"#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if !before.connected {
        return refused("you aren't connected to an identity provider");
    }
    if !before.password {
        return refused(
            "you have no password, so you couldn't sign in any more: ask an Administrator for one first",
        );
    }
    if before.temporary {
        return refused(
            "your password is a Temporary one, which stops working: choose your own first",
        );
    }
    if !ways.passwords {
        return refused(
            "signing in with a password is off on this server, so you couldn't any more",
        );
    }
    if !before.admin_from_command_line && managed_users::is_last_admin(&mut tx, ways, id).await? {
        return refused(
            "you are the last Administrator who can sign in, and only the identity provider's admin \
             group makes you one: make yourself or someone else an Administrator here first",
        );
    }
    let after = sqlx::query!(
        "UPDATE users SET issuer = NULL, subject = NULL, admin_from_group = false,
                          provider_groups = '{}'
         WHERE id = $1
         RETURNING is_admin",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    let user_groups = user_groups::joined_or_left(&mut *tx, &before.provider_groups, &[]).await?;
    tx.commit().await?;
    Ok(Changed {
        user_id: id,
        user_groups,
        admin: after.is_admin != before.is_admin,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outcome_joins_the_paths_own_query() {
        let back = |path| Outcome::AnotherUser.back_to(path);
        assert_eq!(back("/a"), "/a?identity_provider=another_user");
        assert_eq!(back("/a?b=c"), "/a?b=c&identity_provider=another_user");
        assert_eq!(back("/a#d?e"), "/a?identity_provider=another_user#d?e");
    }
}
