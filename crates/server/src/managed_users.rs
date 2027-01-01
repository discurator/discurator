//! Users as an Administrator manages them (#1329, ADR 0023): adding, changing,
//! disabling and deleting them, and giving them passwords. The API's side is
//! `routes::managed_users`, and the command line (`admin.rs`) uses the same
//! functions.
//!
//! **The last Administrator.** From the API, an Administrator who can sign in
//! with what is turned on ([`Ways`]) can't be disabled, deleted or demoted when
//! no other can: the server would have nobody to manage it. Everything that
//! could take one away holds [`lock_admins`] while it counts and changes, so
//! two requests at once can't each leave the other's. The command line is
//! exempt (it passes no [`Ways`]), since it is the way back in.
//!
//! **Disabling** keeps the User and everything they own. What stops is in
//! the queries that let someone in: `session::user`,
//! `personal_tokens::authenticate`, the password check and `auth::sign_in`
//! each refuse a User with `disabled_at` set. Their sessions are deleted, so
//! that enabling them again doesn't bring one back, and the tokens are kept.
//! Who changes a User ends their open streams (`event_streams`).
//!
//! **Locks.** [`lock_admins`] first, then the Collections, then the User.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{
    auth::{Auth, session},
    error::ApiError,
    history,
    users::{self, checked_email, checked_name},
};

/// A User, as an Administrator manages them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ManagedUser {
    pub id: i64,
    #[schema(example = "Kim Example")]
    pub name: String,
    /// What they sign in with, together with their password. Null for
    /// someone who has no password.
    #[schema(example = "kim")]
    pub username: Option<String>,
    pub email: Option<String>,
    /// Their password, when they have one. They can sign in with it while
    /// the server has password sign-in on.
    pub password: Option<PasswordState>,
    /// Whether they have an identity at the identity provider, which then
    /// decides their name and email address.
    pub identity_provider: bool,
    /// Whether signing in with their password takes a code from their
    /// authenticator app too.
    pub two_factor: bool,
    /// Whether they are an Administrator, by either of the two below.
    pub is_admin: bool,
    /// An Administrator or the command line made them an Administrator.
    pub promoted: bool,
    /// The identity provider's admin group held them when they last signed
    /// in, which makes them an Administrator. Only the provider can undo it.
    pub admin_from_group: bool,
    /// When they were disabled, if they are: they can't sign in, and their
    /// tokens are refused.
    pub disabled_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
    /// Null for someone who was added and hasn't signed in yet.
    pub last_sign_in_at: Option<DateTime<Utc>>,
    /// The Collections they own, by name. They can't be deleted while they
    /// own one.
    pub collections: Vec<OwnedCollection>,
}

/// The state of a User's password. Never anything of the password itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct PasswordState {
    /// Whether it is a Temporary password, which only works to choose their
    /// own.
    pub temporary: bool,
    /// When a Temporary password stops working. In the past, they need
    /// another.
    pub expires_at: Option<DateTime<Utc>>,
}

/// A Collection a User owns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct OwnedCollection {
    pub id: i64,
    pub name: String,
}

/// Changes to a User. A field left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct UserUpdate {
    /// Their name. Not for someone with an identity at the provider, whose
    /// name comes from there.
    #[schema(nullable = false, example = "Kim Example")]
    pub name: Option<String>,
    /// Their email address, or null for none. Not for someone with an
    /// identity at the provider either.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub email: Option<Option<String>>,
    /// Make them an Administrator, or no longer one. Not to be undone here for
    /// one the provider's admin group made.
    #[schema(nullable = false)]
    pub is_admin: Option<bool>,
    /// Disable them, or enable them again. Disabling ends their sessions and
    /// refuses their tokens, and keeps everything they own.
    #[schema(nullable = false)]
    pub disabled: Option<bool>,
}

/// `Some(None)` for `null`, so that it can be told from a field left out.
pub(crate) fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// The ways to sign in that are turned on, for knowing which Administrators
/// can.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ways {
    pub passwords: bool,
    /// The identity provider's issuer.
    pub issuer: Option<String>,
}

impl Ways {
    pub fn of(auth: &Auth) -> Self {
        Self {
            passwords: auth.passwords.is_some(),
            issuer: auth.oidc.as_ref().map(|oidc| oidc.issuer().to_owned()),
        }
    }
}

struct Row {
    id: i64,
    name: String,
    username: Option<String>,
    email: Option<String>,
    has_password: bool,
    password_expires_at: Option<DateTime<Utc>>,
    identity_provider: bool,
    two_factor: bool,
    is_admin: bool,
    promoted: bool,
    admin_from_group: bool,
    disabled_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    last_sign_in_at: Option<DateTime<Utc>>,
    collections: sqlx::types::Json<Vec<OwnedCollection>>,
}

impl From<Row> for ManagedUser {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            name: row.name,
            username: row.username,
            email: row.email,
            password: row.has_password.then_some(PasswordState {
                temporary: row.password_expires_at.is_some(),
                expires_at: row.password_expires_at,
            }),
            identity_provider: row.identity_provider,
            two_factor: row.two_factor,
            is_admin: row.is_admin,
            promoted: row.promoted,
            admin_from_group: row.admin_from_group,
            disabled_at: row.disabled_at,
            created_at: row.created_at,
            last_sign_in_at: row.last_sign_in_at,
            collections: row.collections.0,
        }
    }
}

/// Every User, by name, or only `id`.
async fn read(db: impl sqlx::PgExecutor<'_>, id: Option<i64>) -> sqlx::Result<Vec<ManagedUser>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT u.id, u.name, u.username, u.email, u.password_hash IS NOT NULL AS "has_password!",
               u.password_expires_at, u.issuer IS NOT NULL AS "identity_provider!",
               u.two_factor_secret IS NOT NULL AS "two_factor!",
               u.is_admin, u.admin_from_command_line AS promoted, u.admin_from_group,
               u.disabled_at, u.created_at, u.last_sign_in_at,
               coalesce(
                   (SELECT jsonb_agg(jsonb_build_object('id', c.id, 'name', c.name)
                                     ORDER BY lower(c.name), c.id)
                    FROM collections c WHERE c.owner_id = u.id),
                   '[]'
               ) AS "collections!: sqlx::types::Json<Vec<OwnedCollection>>"
        FROM users u
        WHERE $1::bigint IS NULL OR u.id = $1
        ORDER BY lower(u.name), u.id
        "#,
        id,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(ManagedUser::from).collect())
}

/// Every User, by name.
pub async fn list(db: &PgPool) -> Result<Vec<ManagedUser>, ApiError> {
    Ok(read(db, None).await?)
}

/// The User `id`.
pub async fn get(db: impl sqlx::PgExecutor<'_>, id: i64) -> Result<ManagedUser, ApiError> {
    read(db, Some(id)).await?.pop().ok_or(ApiError::NotFound)
}

/// Hold off every other change that could take an Administrator away, until the
/// transaction ends.
pub async fn lock_admins(tx: &mut PgConnection) -> sqlx::Result<()> {
    sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended('users:admins', 0))")
        .execute(tx)
        .await?;
    Ok(())
}

/// Whether User `id` is the only Administrator who can sign in with `ways`.
/// Under [`lock_admins`], before what would take them away.
pub async fn is_last_admin(tx: &mut PgConnection, ways: &Ways, id: i64) -> sqlx::Result<bool> {
    let admins = users::admins_who_can_sign_in(tx, ways.passwords, ways.issuer.as_deref()).await?;
    Ok(admins == [id])
}

/// `Conflict` if [`is_last_admin`].
async fn refuse_last_admin(tx: &mut PgConnection, ways: &Ways, id: i64) -> Result<(), ApiError> {
    if is_last_admin(tx, ways, id).await? {
        return Err(ApiError::Conflict(
            "they are the last Administrator who can sign in: make someone else an Administrator first".to_owned(),
        ));
    }
    Ok(())
}

/// What [`update`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Updated {
    pub user: ManagedUser,
    /// Whether what their open streams go by changed: they are disabled, or
    /// an Administrator no longer or from now on.
    pub ends_streams: bool,
}

/// Change User `id` as `update` says. With `ways`, `Conflict` for what would
/// take away the last Administrator who can sign in.
pub async fn update(
    db: &PgPool,
    ways: Option<&Ways>,
    id: i64,
    update: &UserUpdate,
) -> Result<Updated, ApiError> {
    let name = update.name.as_deref().map(checked_name).transpose()?;
    let email = match &update.email {
        None => None,
        Some(None) => Some(None),
        Some(Some(email)) => Some(checked_email(email)?),
    };
    let mut tx = db.begin().await?;
    lock_admins(&mut tx).await?;
    let before = sqlx::query!(
        r#"SELECT issuer IS NOT NULL AS "identity_provider!", is_admin, admin_from_group,
                  disabled_at IS NOT NULL AS "disabled!"
           FROM users WHERE id = $1 FOR NO KEY UPDATE"#,
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    if before.identity_provider && (name.is_some() || email.is_some()) {
        return Err(ApiError::Conflict(FROM_THE_PROVIDER.to_owned()));
    }
    if update.is_admin == Some(false) && before.admin_from_group {
        return Err(ApiError::Conflict(
            "the identity provider's admin group makes them an Administrator: take them out of it there, \
             and they stop being one at their next sign-in"
                .to_owned(),
        ));
    }
    if let Some(ways) = ways
        && (update.disabled == Some(true) || update.is_admin == Some(false))
    {
        refuse_last_admin(&mut tx, ways, id).await?;
    }
    let after = sqlx::query!(
        r#"
        UPDATE users
        SET name = coalesce($2, name),
            email = CASE WHEN $3 THEN $4 ELSE email END,
            admin_from_command_line = coalesce($5, admin_from_command_line),
            disabled_at = CASE WHEN $6 THEN coalesce(disabled_at, now())
                               WHEN NOT $6 THEN NULL
                               ELSE disabled_at END
        WHERE id = $1
        RETURNING is_admin
        "#,
        id,
        name,
        email.is_some(),
        email.flatten(),
        update.is_admin,
        update.disabled,
    )
    .fetch_one(&mut *tx)
    .await?;
    let disabled = update.disabled.unwrap_or(before.disabled);
    if disabled != before.disabled {
        // Enabling clears away what a sign-in at the moment they were
        // disabled may have left, too.
        session::end_all(&mut tx, id, None).await?;
    }
    let user = get(&mut *tx, id).await?;
    tx.commit().await?;
    Ok(Updated {
        user,
        ends_streams: disabled != before.disabled || after.is_admin != before.is_admin,
    })
}

/// What someone whose name comes from the provider is told when it is to be
/// changed here.
pub const FROM_THE_PROVIDER: &str = "the name and email address come from the identity provider: change them there, and they \
     follow at the next sign-in";

/// What deleting a User changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deleted {
    pub name: String,
    /// The Collections they had a Grant on.
    pub collections: Vec<i64>,
    /// The User groups they were in.
    pub user_groups: Vec<i64>,
}

/// Delete User `id`, with their sessions, tokens, Grants and memberships.
/// `Conflict` while they own a Collection, naming each, and with `ways`, for
/// the last Administrator who can sign in. The edit history keeps their name.
pub async fn delete(db: &PgPool, ways: Option<&Ways>, id: i64) -> Result<Deleted, ApiError> {
    loop {
        if let Some(deleted) = try_delete(db, ways, id).await? {
            return Ok(deleted);
        }
    }
}

/// [`delete`], or `None` when they were given a Grant meanwhile.
async fn try_delete(
    db: &PgPool,
    ways: Option<&Ways>,
    id: i64,
) -> Result<Option<Deleted>, ApiError> {
    let mut tx = db.begin().await?;
    lock_admins(&mut tx).await?;
    // The Collections before the User, as sharing one locks them.
    let collections = sqlx::query_scalar!(
        "SELECT id FROM collections
         WHERE id IN (SELECT collection_id FROM collection_grants WHERE user_id = $1)
         ORDER BY id FOR NO KEY UPDATE",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let name = sqlx::query_scalar!("SELECT name FROM users WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    // From here on nobody can give them a Grant or a Collection. A Grant
    // from just before needs its Collection locked first.
    let missed = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM collection_grants
                          WHERE user_id = $1 AND collection_id <> ALL ($2)) AS "missed!""#,
        id,
        &collections,
    )
    .fetch_one(&mut *tx)
    .await?;
    if missed {
        return Ok(None);
    }
    let owned = sqlx::query_scalar!(
        "SELECT name FROM collections WHERE owner_id = $1 ORDER BY lower(name), id",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    if !owned.is_empty() {
        let names: Vec<String> = owned.iter().map(|name| format!("\"{name}\"")).collect();
        return Err(ApiError::Conflict(format!(
            "they own {}: give {} another owner first",
            names.join(", "),
            if owned.len() == 1 { "it" } else { "them" },
        )));
    }
    if let Some(ways) = ways {
        refuse_last_admin(&mut tx, ways, id).await?;
    }
    let user_groups = sqlx::query_scalar!(
        r#"SELECT DISTINCT user_group_id AS "id!" FROM user_group_memberships
           WHERE user_id = $1 ORDER BY 1"#,
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &collections).await?;
    sqlx::query!("DELETE FROM collection_grants WHERE user_id = $1", id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        "UPDATE collections SET updated_at = now(), revision = revision + 1
         WHERE id = ANY ($1)",
        &collections
    )
    .execute(&mut *tx)
    .await?;
    // Before the User goes: someone may be deleting themself, and the Change
    // set refers to them until then.
    history.record(&mut tx).await?;
    // The rest goes, or forgets them, by its foreign key.
    sqlx::query!("DELETE FROM users WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Some(Deleted {
        name,
        collections,
        user_groups,
    }))
}
