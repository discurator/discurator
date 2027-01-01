//! The Agent registry: the programs on the ripping and library machines that
//! do the disc and file work on the server's behalf (ADR 0006).
//!
//! A User registers an Agent and gets its token once, in that response (or
//! when regenerating it). The Agent sends it as `Authorization: Bearer
//! <token>`; a handler that acts for an Agent takes an [`AuthenticatedAgent`],
//! which answers 401 for a missing, unknown or regenerated token and 403 for
//! a disabled Agent's, and records when the Agent was last seen.

use axum::{extract::FromRequestParts, http::request::Parts};
use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::PgPool;
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    AppState,
    error::ApiError,
    media_libraries,
    token::{self, Kind, Plaintext},
};

/// Agent tokens: `dsa_` and 43 base64url characters.
pub const TOKEN: Kind = Kind::new("dsa_");

/// The longest name an Agent can have, in characters.
pub const NAME_MAX_CHARS: usize = 100;

/// A program on a ripping or library machine that does the disc and file
/// work on the server's behalf.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Agent {
    pub id: i64,
    /// Unique, ignoring case.
    #[schema(example = "kitchen-pc")]
    pub name: String,
    /// Whether it has Drives to rip with.
    pub can_rip: bool,
    /// Whether Media libraries can live on its machine.
    pub can_host_media_libraries: bool,
    /// A disabled Agent's token is refused until it is enabled again.
    pub enabled: bool,
    /// When it was registered.
    pub created_at: DateTime<Utc>,
    /// When its current token was generated.
    pub token_created_at: DateTime<Utc>,
    /// The last time it authenticated with its token or its connection
    /// ended, if it ever has.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Whether it is connected to the server now, over the Agent WebSocket.
    pub online: bool,
    /// The version it said it runs in its latest hello: `1.2.0`, or a
    /// development build's `1.3.0-dev.866+g14ea0d2`. `null` until it has
    /// connected to a server that keeps it (1.3).
    #[schema(example = "1.2.0")]
    pub agent_version: Option<String>,
    /// The roots it allows Media libraries under, as it last reported them
    /// (`allowed_library_roots` in its configuration). `null` until it has
    /// said.
    #[schema(example = json!(["/srv/music"]))]
    pub allowed_library_roots: Option<Vec<String>>,
}

/// An Agent as the database has it, without what only the running server
/// knows.
struct Record {
    id: i64,
    name: String,
    can_rip: bool,
    can_host_media_libraries: bool,
    enabled: bool,
    created_at: DateTime<Utc>,
    token_created_at: DateTime<Utc>,
    last_seen_at: Option<DateTime<Utc>>,
    agent_version: Option<String>,
    allowed_library_roots: Option<Vec<String>>,
}

impl From<Record> for Agent {
    /// Offline: the caller asks the connection registry
    /// (`state.connections`) whether it is online.
    fn from(record: Record) -> Self {
        Self {
            id: record.id,
            name: record.name,
            can_rip: record.can_rip,
            can_host_media_libraries: record.can_host_media_libraries,
            enabled: record.enabled,
            created_at: record.created_at,
            token_created_at: record.token_created_at,
            last_seen_at: record.last_seen_at,
            online: false,
            agent_version: record.agent_version,
            allowed_library_roots: record.allowed_library_roots,
        }
    }
}

/// An Agent to register.
pub struct NewAgent {
    pub name: String,
    pub can_rip: bool,
    pub can_host_media_libraries: bool,
}

/// What to change about an Agent; `None` leaves a field as it is.
#[derive(Default)]
pub struct AgentChanges {
    pub name: Option<String>,
    pub can_rip: Option<bool>,
    pub can_host_media_libraries: Option<bool>,
    pub enabled: Option<bool>,
}

/// An Agent's name, normalised to NFC and trimmed: `BadRequest` when nothing
/// is left, it is too long, or it holds control characters.
pub fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest("the Agent's name is empty".to_owned()));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the Agent's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the Agent's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// Every Agent, by name.
pub async fn list(db: &PgPool) -> Result<Vec<Agent>, sqlx::Error> {
    sqlx::query_as!(
        Record,
        r#"
        SELECT id, name, can_rip, can_host_media_libraries, enabled,
               created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        FROM agents
        ORDER BY lower(name), id
        "#,
    )
    .fetch_all(db)
    .await
    .map(|records| records.into_iter().map(Agent::from).collect())
}

pub async fn get(db: &PgPool, id: i64) -> Result<Option<Agent>, sqlx::Error> {
    sqlx::query_as!(
        Record,
        r#"
        SELECT id, name, can_rip, can_host_media_libraries, enabled,
               created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        FROM agents
        WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(db)
    .await
    .map(|record| record.map(Agent::from))
}

/// Register an Agent, enabled, and generate its token: the only time the
/// token is available. `Conflict` when the name is taken.
pub async fn create(db: &PgPool, new: NewAgent) -> Result<(Agent, Plaintext), ApiError> {
    let name = normalise_name(&new.name)?;
    let issued = TOKEN.generate();
    let agent = sqlx::query_as!(
        Record,
        r#"
        INSERT INTO agents (name, can_rip, can_host_media_libraries, token_hash)
        VALUES ($1, $2, $3, $4)
        RETURNING id, name, can_rip, can_host_media_libraries, enabled,
                  created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        "#,
        name,
        new.can_rip,
        new.can_host_media_libraries,
        issued.hash.as_bytes(),
    )
    .fetch_one(db)
    .await
    .map_err(|error| name_taken(error, &name))?;
    Ok((agent.into(), issued.token))
}

/// Apply `changes` to the Agent `id`, if it exists. `Conflict` when the new
/// name is taken, or when it would stop hosting Media libraries while it
/// has some.
pub async fn update(
    db: &PgPool,
    id: i64,
    changes: AgentChanges,
) -> Result<Option<Agent>, ApiError> {
    let name = changes.name.as_deref().map(normalise_name).transpose()?;
    let mut tx = db.begin().await?;
    let Some(agent) = sqlx::query_as!(
        Record,
        r#"
        UPDATE agents SET
            name = coalesce($2, name),
            can_rip = coalesce($3, can_rip),
            can_host_media_libraries = coalesce($4, can_host_media_libraries),
            enabled = coalesce($5, enabled)
        WHERE id = $1
        RETURNING id, name, can_rip, can_host_media_libraries, enabled,
                  created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        "#,
        id,
        name,
        changes.can_rip,
        changes.can_host_media_libraries,
        changes.enabled,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| name_taken(error, name.as_deref().unwrap_or_default()))?
    else {
        return Ok(None);
    };
    // The row is locked now, so no Media library can be added meanwhile.
    if !agent.can_host_media_libraries {
        let libraries = media_libraries::count_on_agent(&mut tx, id).await?;
        if libraries > 0 {
            return Err(ApiError::Conflict(format!(
                "the Agent has {libraries} Media librar{}; delete or move {} first",
                if libraries == 1 { "y" } else { "ies" },
                if libraries == 1 { "it" } else { "them" },
            )));
        }
    }
    tx.commit().await?;
    Ok(Some(agent.into()))
}

/// Delete the Agent `id`; its token stops working with it. `NotFound` if
/// there is no such Agent, `Conflict` while it has Media libraries.
pub async fn delete(db: &PgPool, id: i64) -> Result<(), ApiError> {
    match sqlx::query!("DELETE FROM agents WHERE id = $1", id)
        .execute(db)
        .await
    {
        Ok(result) if result.rows_affected() == 0 => Err(ApiError::NotFound),
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(error))
            if error.constraint() == Some("media_libraries_agent_id_fkey") =>
        {
            let libraries = media_libraries::count_on_agent(&mut *db.acquire().await?, id).await?;
            Err(ApiError::Conflict(format!(
                "the Agent has {libraries} Media librar{}; delete or move {} first",
                if libraries == 1 { "y" } else { "ies" },
                if libraries == 1 { "it" } else { "them" },
            )))
        }
        Err(error) => Err(error.into()),
    }
}

/// Give the Agent `id` a new token, which replaces (and so invalidates) the
/// old one, and return it: the only time it is available.
pub async fn regenerate_token(
    db: &PgPool,
    id: i64,
) -> Result<Option<(Agent, Plaintext)>, sqlx::Error> {
    let issued = TOKEN.generate();
    let agent = sqlx::query_as!(
        Record,
        r#"
        UPDATE agents SET token_hash = $2, token_created_at = now()
        WHERE id = $1
        RETURNING id, name, can_rip, can_host_media_libraries, enabled,
                  created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        "#,
        id,
        issued.hash.as_bytes(),
    )
    .fetch_optional(db)
    .await?;
    Ok(agent.map(|agent| (agent.into(), issued.token)))
}

/// The longest version kept, in characters; longer ones are cut.
pub const VERSION_MAX_CHARS: usize = 100;

/// Keep the version the Agent `id` said it runs in its hello: trimmed, at
/// most [`VERSION_MAX_CHARS`], none when blank. Whether it changed.
pub async fn record_version(db: &PgPool, id: i64, version: &str) -> Result<bool, sqlx::Error> {
    let version: String = version.trim().chars().take(VERSION_MAX_CHARS).collect();
    let version = (!version.is_empty()).then_some(version);
    let changed = sqlx::query_scalar!(
        r#"
        UPDATE agents SET agent_version = $2
        WHERE id = $1 AND agent_version IS DISTINCT FROM $2
        RETURNING id
        "#,
        id,
        version,
    )
    .fetch_optional(db)
    .await?;
    Ok(changed.is_some())
}

/// The most [`discurator_protocol::Hello::features`] kept of an Agent, and
/// the longest name.
const FEATURES_MAX: usize = 32;
const FEATURE_MAX_CHARS: usize = 64;

/// Keep the features the Agent `id` said it has in its hello (#917), each
/// once, at most [`FEATURES_MAX`], replacing what it said before.
pub async fn record_features(db: &PgPool, id: i64, features: &[String]) -> sqlx::Result<()> {
    let mut kept: Vec<String> = features
        .iter()
        .map(|feature| feature.trim())
        .filter(|feature| !feature.is_empty() && feature.chars().count() <= FEATURE_MAX_CHARS)
        .map(str::to_owned)
        .collect();
    kept.sort();
    kept.dedup();
    kept.truncate(FEATURES_MAX);
    sqlx::query!(
        "UPDATE agents SET features = $2 WHERE id = $1 AND features IS DISTINCT FROM $2",
        id,
        &kept,
    )
    .execute(db)
    .await?;
    Ok(())
}

/// Whether the Agent `id` said in its last hello that it has `feature`.
pub async fn has_feature(
    db: impl sqlx::PgExecutor<'_>,
    id: i64,
    feature: &str,
) -> sqlx::Result<bool> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM agents WHERE id = $1 AND $2 = ANY (features)) AS "has!""#,
        id,
        feature,
    )
    .fetch_one(db)
    .await
}

/// Record that the Agent `id` was just seen: when its connection ends.
pub async fn touch(db: &PgPool, id: i64) -> Result<(), sqlx::Error> {
    sqlx::query!("UPDATE agents SET last_seen_at = now() WHERE id = $1", id)
        .execute(db)
        .await?;
    Ok(())
}

/// The Agent `presented` is the token of, with its last-seen time updated.
/// `InvalidToken` when it is no current Agent token, and `Forbidden` when
/// the Agent is disabled (its last-seen time stays as it was).
pub async fn authenticate(db: &PgPool, presented: &str) -> Result<Agent, ApiError> {
    let hash = TOKEN.hash(presented).ok_or(ApiError::InvalidToken)?;
    let agent = sqlx::query_as!(
        Record,
        r#"
        UPDATE agents
        SET last_seen_at = CASE WHEN enabled THEN now() ELSE last_seen_at END
        WHERE token_hash = $1
        RETURNING id, name, can_rip, can_host_media_libraries, enabled,
                  created_at, token_created_at, last_seen_at, agent_version, allowed_library_roots
        "#,
        hash.as_bytes(),
    )
    .fetch_optional(db)
    .await?
    .map(Agent::from)
    .ok_or(ApiError::InvalidToken)?;
    if !agent.enabled {
        return Err(ApiError::Forbidden(format!(
            "the Agent \"{}\" is disabled",
            agent.name
        )));
    }
    Ok(agent)
}

/// Whether `token` is still the Agent `id`'s current token and the Agent is
/// enabled: `false` once it has been disabled, deleted or given a new token.
/// The Agent WebSocket checks this again once its connection is registered,
/// since a revoke before then has no connection to close.
pub async fn still_authorised(
    db: &PgPool,
    id: i64,
    token: &token::Hash,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar!(
        r#"SELECT EXISTS (
               SELECT FROM agents WHERE id = $1 AND token_hash = $2 AND enabled
           ) AS "authorised!""#,
        id,
        token.as_bytes(),
    )
    .fetch_one(db)
    .await
}

/// The Agent a request comes from, authenticated by its bearer token. Taking
/// one as a handler argument makes the handler require it.
#[derive(Debug, Clone)]
pub struct AuthenticatedAgent(pub Agent);

impl FromRequestParts<AppState> for AuthenticatedAgent {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let presented = token::bearer(&parts.headers).ok_or(ApiError::InvalidToken)?;
        authenticate(&state.db, presented).await.map(Self)
    }
}

/// `Conflict` for a violation of the unique name index, otherwise the error
/// as it is.
fn name_taken(error: sqlx::Error, name: &str) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("agents_name") => {
            ApiError::Conflict(format!("an Agent named \"{name}\" already exists"))
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_normalised_and_checked() {
        assert_eq!(normalise_name("  kitchen-mac \n").unwrap(), "kitchen-mac");
        // "é" as e + combining acute becomes the single code point.
        assert_eq!(normalise_name("cafe\u{301}").unwrap(), "caf\u{e9}");
        for bad in ["", "   ", "a\u{7}b", &"x".repeat(NAME_MAX_CHARS + 1)] {
            assert!(
                matches!(normalise_name(bad), Err(ApiError::BadRequest(_))),
                "{bad:?}"
            );
        }
        assert!(normalise_name(&"é".repeat(NAME_MAX_CHARS)).is_ok());
    }

    #[test]
    fn agent_tokens_have_their_prefix() {
        assert!(TOKEN.generate().token.expose().starts_with("dsa_"));
    }
}
