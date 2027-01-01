//! Each User's Discogs connection through OAuth (#86).
//!
//! With the deployment's Discogs app (the `discogs_consumer_key` and
//! `discogs_consumer_secret` settings) and a secret key, a User connects
//! their Discogs account once, in their Settings, and links Collections to
//! it ([`super::accounts::link`] with `connection`) instead of pasting a
//! personal access token. Tokens still work, and are the only way without
//! the app.
//!
//! # Connecting
//!
//! [`start`] asks Discogs for a request token, with this server's callback
//! (`/api/me/discogs/callback`), keeps its secret sealed for the User in
//! `discogs_oauth_requests`, and answers Discogs' authorize page for the
//! browser to go to. Discogs sends the User back to the callback with the
//! request token and a verifier, or with `denied`. [`finish`] then trades
//! them for the access token and its secret, asks Discogs whose account it
//! is, and keeps the connection: the account, and the token and secret
//! sealed for the User. A request token is the User's own (a callback
//! signed in as someone else finds none) and lasts an hour. Connecting
//! again replaces the connection, and the Collections linked through it use
//! the new one.
//!
//! # Disconnecting
//!
//! [`disconnect`] forgets the connection. The Collections linked through it
//! keep their link but can't use it (`discogs_accounts.connection_user_id`
//! becomes `NULL`), so they ask to be linked again, as a token Discogs no
//! longer accepts does. Nothing changes on Discogs: a User revokes the app
//! there (discogs.com → Settings → Applications).

use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use super::{Consumer, Error, RequestToken, Token};
use crate::{
    AppState, auth::User, config::Secret, error::ApiError, events::LiveEvent, secret_key::SecretKey,
};

/// How long a request token waits for Discogs' callback.
pub const REQUEST_LIFETIME: Duration = Duration::from_secs(60 * 60);

/// A User's connected Discogs account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsConnection)]
pub struct Connection {
    /// The account's Discogs username.
    #[schema(example = "example-user")]
    pub username: String,
    /// Discogs' id for the account.
    #[schema(example = 1234567)]
    pub discogs_user_id: i64,
    pub connected_at: DateTime<Utc>,
    /// When Discogs last accepted it.
    pub verified_at: DateTime<Utc>,
    /// The Collections linked through it, by name: disconnecting leaves
    /// them to be linked again.
    pub collections: Vec<LinkedCollection>,
}

/// A Collection linked through a User's Discogs connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsLinkedCollection)]
pub struct LinkedCollection {
    pub id: i64,
    #[schema(example = "CDs")]
    pub name: String,
}

/// Whether the signed-in User has connected their Discogs account, and
/// whether this server can connect one at all.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscogsConnectionState)]
pub struct ConnectionState {
    /// The connected account, or `null`.
    pub connection: Option<Connection>,
    /// Whether this server has a Discogs app and a secret key, without
    /// which Users link Collections with personal access tokens only.
    pub available: bool,
}

/// Why connecting can't start: no Discogs app, or no secret key.
fn unavailable(state: &AppState) -> Option<ApiError> {
    if state.discogs.settings().consumer.is_none() {
        return Some(ApiError::Conflict(
            "this server has no Discogs app (DISCURATOR_DISCOGS_CONSUMER_KEY and \
             DISCURATOR_DISCOGS_CONSUMER_SECRET): link Collections with a personal access token"
                .to_owned(),
        ));
    }
    if state.secret_key.is_none() {
        return Some(ApiError::Conflict(
            "the server has no secret key (DISCURATOR_SECRET_KEY or DISCURATOR_SECRET_KEY_FILE, \
             or secret.key in the data directory), which Discogs connections are kept sealed with"
                .to_owned(),
        ));
    }
    None
}

fn consumer(state: &AppState) -> Result<(&Consumer, &SecretKey), ApiError> {
    if let Some(error) = unavailable(state) {
        return Err(error);
    }
    Ok((
        state.discogs.settings().consumer.as_ref().expect("checked"),
        state.secret_key.as_ref().expect("checked"),
    ))
}

/// What each sealed value is sealed for, so one copied to another row
/// doesn't open.
fn place(what: &str, user_id: i64) -> Vec<u8> {
    format!("discurator discogs oauth {what}, user {user_id}").into_bytes()
}

/// The signed-in User's connection, and whether connecting is possible.
pub async fn get(state: &AppState, user: &User) -> Result<ConnectionState, ApiError> {
    Ok(ConnectionState {
        connection: load(state, user.id).await?,
        available: unavailable(state).is_none(),
    })
}

async fn load(state: &AppState, user_id: i64) -> sqlx::Result<Option<Connection>> {
    let Some(row) = sqlx::query!(
        "SELECT username, discogs_user_id, connected_at, verified_at
         FROM discogs_connections WHERE user_id = $1",
        user_id,
    )
    .fetch_optional(&state.db)
    .await?
    else {
        return Ok(None);
    };
    let collections = sqlx::query_as!(
        LinkedCollection,
        "SELECT c.id, c.name FROM discogs_accounts a JOIN collections c ON c.id = a.collection_id
         WHERE a.connection_user_id = $1 ORDER BY lower(c.name), c.id",
        user_id,
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Some(Connection {
        username: row.username,
        discogs_user_id: row.discogs_user_id,
        connected_at: row.connected_at,
        verified_at: row.verified_at,
        collections,
    }))
}

/// Start connecting `user`'s Discogs account: a request token for Discogs
/// to send them back to `callback` with. Returns Discogs' authorize page,
/// for the browser to go to. `Conflict` without the app or a secret key;
/// `Upstream` when Discogs refuses the app or can't be reached.
pub async fn start(state: &AppState, user: &User, callback: &str) -> Result<String, ApiError> {
    let (consumer, key) = consumer(state)?;
    let request = match state.discogs.request_token(consumer, callback).await {
        Err(Error::Unauthorized) => {
            return Err(ApiError::Upstream {
                message: "Discogs refused this server's Discogs app: check its consumer key and secret",
                source: Error::Unauthorized.into(),
            });
        }
        result => result?,
    };
    let sealed = key.seal(
        request.secret.expose().as_bytes(),
        &place("request", user.id),
    );
    let mut tx = state.db.begin().await?;
    // The User's earlier attempts, and anyone's that ran out.
    sqlx::query!(
        "DELETE FROM discogs_oauth_requests WHERE user_id = $1 OR created_at < now() - $2::interval",
        user.id,
        sqlx::postgres::types::PgInterval::try_from(REQUEST_LIFETIME).expect("an hour fits"),
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO discogs_oauth_requests (token, user_id, secret) VALUES ($1, $2, $3)",
        request.token,
        user.id,
        sealed,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(user = user.id, "started connecting a Discogs account");
    Ok(state.discogs.authorize_url(&request.token))
}

/// The request token `token`, if it is `user`'s and hasn't run out,
/// forgotten as it is read: each is used once.
async fn take_request(
    state: &AppState,
    key: &SecretKey,
    user: &User,
    token: &str,
) -> Result<RequestToken, ApiError> {
    let row = sqlx::query!(
        "DELETE FROM discogs_oauth_requests
         WHERE token = $1 AND user_id = $2 AND created_at >= now() - $3::interval
         RETURNING secret",
        token,
        user.id,
        sqlx::postgres::types::PgInterval::try_from(REQUEST_LIFETIME).expect("an hour fits"),
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(
            "that answer from Discogs isn't for a connection this User started, or came more \
             than an hour later: connect again"
                .to_owned(),
        )
    })?;
    let secret = key
        .open(&row.secret, &place("request", user.id))
        .ok()
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| {
            ApiError::Conflict(
                "the request token's secret doesn't open with the server's secret key: connect again"
                    .to_owned(),
            )
        })?;
    Ok(RequestToken {
        token: token.to_owned(),
        secret: Secret::new(secret),
    })
}

/// Finish connecting: Discogs sent `user` back with the request token
/// `token` and `verifier`. Trades them for the access token, asks whose
/// account it is, and keeps the connection, replacing any before.
/// `BadRequest` for a request token that isn't theirs or ran out;
/// `Unprocessable` when Discogs refuses the verifier.
pub async fn finish(
    state: &AppState,
    user: &User,
    token: &str,
    verifier: &str,
) -> Result<Connection, ApiError> {
    let (consumer, key) = consumer(state)?;
    let request = take_request(state, key, user, token).await?;
    let access = match state
        .discogs
        .access_token(consumer, &request, verifier)
        .await
    {
        Err(Error::Unauthorized) => {
            return Err(ApiError::Unprocessable(
                "Discogs refused to finish connecting the account: connect again".to_owned(),
            ));
        }
        result => result?,
    };
    let signed = Token::oauth(consumer, &access.token, access.secret.expose());
    let identity = state.discogs.identity(&signed).await?;
    let sealed_token = key.seal(access.token.as_bytes(), &place("token", user.id));
    let sealed_secret = key.seal(access.secret.expose().as_bytes(), &place("secret", user.id));
    sqlx::query!(
        r#"
        INSERT INTO discogs_connections (user_id, discogs_user_id, username, token, token_secret)
        VALUES ($1, $2, $3, $4, $5)
        ON CONFLICT (user_id) DO UPDATE SET
            discogs_user_id = excluded.discogs_user_id, username = excluded.username,
            token = excluded.token, token_secret = excluded.token_secret,
            connected_at = now(), verified_at = now()
        "#,
        user.id,
        identity.id,
        identity.username,
        sealed_token,
        sealed_secret,
    )
    .execute(&state.db)
    .await?;
    tracing::info!(
        user = user.id,
        discogs_user = identity.id,
        "connected a Discogs account"
    );
    let connection = load(state, user.id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    publish_linked(state, &connection);
    Ok(connection)
}

/// Discogs sent `user` back without connecting: they said no. Forgets the
/// request token.
pub async fn denied(state: &AppState, user: &User, token: &str) -> Result<(), ApiError> {
    sqlx::query!(
        "DELETE FROM discogs_oauth_requests WHERE token = $1 AND user_id = $2",
        token,
        user.id,
    )
    .execute(&state.db)
    .await?;
    tracing::info!(
        user = user.id,
        "a Discogs account wasn't connected: the User said no"
    );
    Ok(())
}

/// Forget `user`'s connection. The Collections linked through it are left
/// to be linked again; they are returned, by name. Disconnecting when not
/// connected does nothing.
pub async fn disconnect(state: &AppState, user: &User) -> Result<Vec<LinkedCollection>, ApiError> {
    let Some(connection) = load(state, user.id).await? else {
        return Ok(Vec::new());
    };
    sqlx::query!(
        "DELETE FROM discogs_connections WHERE user_id = $1",
        user.id
    )
    .execute(&state.db)
    .await?;
    tracing::info!(
        user = user.id,
        collections = connection.collections.len(),
        "disconnected a Discogs account"
    );
    publish_linked(state, &connection);
    Ok(connection.collections)
}

/// The Collections linked through a connection changed how they reach
/// Discogs.
fn publish_linked(state: &AppState, connection: &Connection) {
    for collection in &connection.collections {
        state.events.publish(LiveEvent::CollectionChanged {
            collection_id: collection.id,
        });
    }
}

/// The token of the User `user_id`'s connection, to ask Discogs with.
/// `Conflict` when they have none, or it doesn't open.
pub async fn token(state: &AppState, user_id: i64) -> Result<Token, ApiError> {
    let consumer = state.discogs.settings().consumer.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "this server no longer has its Discogs app, which the link was made through: link \
             the Collection again with a personal access token"
                .to_owned(),
        )
    })?;
    let key = state.secret_key.as_ref().ok_or_else(|| {
        ApiError::Conflict(
            "the server has no secret key, which Discogs connections are kept sealed with"
                .to_owned(),
        )
    })?;
    let row = sqlx::query!(
        "SELECT token, token_secret FROM discogs_connections WHERE user_id = $1",
        user_id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::Conflict(
            "the Discogs account it was linked through is no longer connected: connect it in \
             Settings, or link the Collection again"
                .to_owned(),
        )
    })?;
    let open = |sealed: &[u8], what: &str| {
        key.open(sealed, &place(what, user_id))
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
    };
    match (open(&row.token, "token"), open(&row.token_secret, "secret")) {
        (Some(token), Some(secret)) => Ok(Token::oauth(consumer, &token, &secret)),
        _ => {
            tracing::warn!(
                user = user_id,
                "a Discogs connection doesn't open with the secret key"
            );
            Err(ApiError::Conflict(
                "the Discogs connection doesn't open with the server's secret key (was the key \
                 changed?): connect again"
                    .to_owned(),
            ))
        }
    }
}

/// Whether the User `user_id`'s sealed connection opens with `key`, as the
/// server checks at startup.
pub fn opens(key: &SecretKey, user_id: i64, token: &[u8], secret: &[u8]) -> bool {
    key.open(token, &place("token", user_id)).is_ok()
        && key.open(secret, &place("secret", user_id)).is_ok()
}
