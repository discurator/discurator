//! User groups (#1334, ADR 0023): Users an Administrator has put together, so
//! that a Grant on a Collection can name them all at once.
//!
//! A group gives access to Collections and nothing else. What it gives is
//! worked out with the rest of a Collection's sharing (`access_to_collection`
//! and [`crate::access`]), so a member added or taken out gains or loses it
//! with their next request, and in open event streams once the bus's
//! [`crate::access::Directory`] is reloaded, which `routes::user_groups` does.
//!
//! Members come from two places, kept apart so that neither undoes the other
//! (#1335): an Administrator adds them by hand (`user_group_members`), or the
//! group names one of the identity provider's (`user_groups.provider_group`),
//! and everyone whose last sign-in through it had that one is in it
//! (`users.provider_groups`). The view `user_group_memberships` has both, and
//! is what decides access. The provider counts only while the server runs
//! with it ([`set_provider`]).
//!
//! Every User sees the groups and who is in them; only an Administrator at a
//! browser changes them ([`crate::auth::AdminSession`]). What the provider
//! calls its groups is for Administrators alone.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgExecutor, PgPool};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{auth::User, collections::UserSummary, error::ApiError, extract::given, history};

/// The longest User group name, in characters.
pub const NAME_MAX_CHARS: usize = 200;

/// The longest name of a provider's group, in characters. Some providers
/// send a whole LDAP path.
pub const PROVIDER_GROUP_MAX_CHARS: usize = 1000;

/// Users an Administrator has put together, to share Collections with at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserGroup {
    pub id: i64,
    #[schema(example = "Family")]
    pub name: String,
    /// Who is in it, by name.
    pub members: Vec<UserGroupMember>,
    /// The Collections it has a grant on, by name: those the signed-in User
    /// may see, which for an Administrator is all of them. Deleting the group
    /// takes these grants away.
    pub collections: Vec<UserGroupCollection>,
    /// The identity provider's group whose members are in this one too, if
    /// one is named. Only Administrators are told: it is `null` to everyone
    /// else.
    #[schema(example = "household")]
    pub provider_group: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// A User in a User group.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserGroupMember {
    /// The User's id.
    pub id: i64,
    #[schema(example = "Kim Example")]
    pub name: String,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    #[schema(example = "kim")]
    pub username: Option<String>,
    /// Whether an Administrator added them. Taking them out undoes only this.
    pub by_hand: bool,
    /// Whether they are in it through the identity provider's group, as of
    /// their last sign-in. Someone can be both.
    pub from_provider: bool,
}

/// One of the identity provider's groups, as sign-ins have named it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ProviderGroup {
    #[schema(example = "household")]
    pub name: String,
    /// Whose last sign-in had it, by name: who would be in a User group that
    /// names it.
    pub users: Vec<UserSummary>,
}

/// A Collection a User group has a grant on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserGroupCollection {
    pub id: i64,
    #[schema(example = "CDs")]
    pub name: String,
    pub owner: UserSummary,
}

/// A User group, as other things show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserGroupSummary {
    pub id: i64,
    #[schema(example = "Family")]
    pub name: String,
}

/// A User group to make.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"name": "Family", "provider_group": "household"}))]
pub struct NewUserGroup {
    /// Trimmed; 1 to 200 characters. Unique, ignoring case.
    pub name: String,
    /// The identity provider's group whose members are to be in this one,
    /// as in a change to one. Left out or `null` for none.
    #[serde(default)]
    pub provider_group: Option<String>,
}

/// What to change about a User group. A field left out stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"name": "Family", "provider_group": "household"}))]
pub struct UserGroupUpdate {
    /// As for a new one.
    #[serde(default)]
    pub name: Option<String>,
    /// The identity provider's group whose members are to be in this one
    /// too, spelled as the provider does, in the same case: everyone whose
    /// last sign-in had it is in at once, and from then on each sign-in
    /// says. `null` for none, which leaves those added by hand.
    #[serde(default, deserialize_with = "given")]
    #[schema(value_type = Option<String>)]
    pub provider_group: Option<Option<String>>,
}

fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "the User group's name is empty".to_owned(),
        ));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the User group's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the User group's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// `name` as the provider's group claim has it: it is compared with that as it
/// is, so nothing of it is changed.
fn check_provider_group(name: &str) -> Result<(), ApiError> {
    if name.trim().is_empty() {
        return Err(ApiError::BadRequest(
            "the provider's group has no name; leave it out for none".to_owned(),
        ));
    }
    if name.chars().count() > PROVIDER_GROUP_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the provider's group's name is longer than {PROVIDER_GROUP_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the provider's group's name has control characters".to_owned(),
        ));
    }
    Ok(())
}

/// `Conflict` when `error` is another User group having `name`.
fn name_taken(error: sqlx::Error, name: &str) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("user_groups_name") => {
            ApiError::Conflict(format!("there is already a User group called {name:?}"))
        }
        _ => error.into(),
    }
}

/// The User groups, or only the one `only` names, by name, each with the
/// Collections `user` may see that it has a grant on.
async fn load(
    db: &mut PgConnection,
    user: &User,
    only: Option<i64>,
) -> sqlx::Result<Vec<UserGroup>> {
    let groups = sqlx::query!(
        "SELECT id, name, provider_group, created_at FROM user_groups
         WHERE $1::bigint IS NULL OR id = $1
         ORDER BY lower(name), id",
        only,
    )
    .fetch_all(&mut *db)
    .await?;
    let mut members: HashMap<i64, Vec<UserGroupMember>> = HashMap::new();
    for row in sqlx::query!(
        r#"SELECT m.user_group_id AS "user_group_id!", u.id, u.name, u.username,
                  bool_or(NOT m.from_provider) AS "by_hand!",
                  bool_or(m.from_provider) AS "from_provider!"
           FROM user_group_memberships m JOIN users u ON u.id = m.user_id
           WHERE $1::bigint IS NULL OR m.user_group_id = $1
           GROUP BY m.user_group_id, u.id
           ORDER BY lower(u.name), u.id"#,
        only,
    )
    .fetch_all(&mut *db)
    .await?
    {
        members
            .entry(row.user_group_id)
            .or_default()
            .push(UserGroupMember {
                id: row.id,
                name: row.name,
                username: row.username,
                by_hand: row.by_hand,
                from_provider: row.from_provider,
            });
    }
    let mut collections: HashMap<i64, Vec<UserGroupCollection>> = HashMap::new();
    for row in sqlx::query!(
        "SELECT g.user_group_id, c.id, c.name, c.owner_id, u.name AS owner_name,
                u.username AS owner_username
         FROM collection_user_group_grants g
         JOIN collections c ON c.id = g.collection_id
         JOIN users u ON u.id = c.owner_id
         WHERE ($1::bigint IS NULL OR g.user_group_id = $1)
           AND access_to_collection(c.id, $2, $3) >= 'view'
         ORDER BY lower(c.name), lower(u.name), c.id",
        only,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *db)
    .await?
    {
        collections
            .entry(row.user_group_id)
            .or_default()
            .push(UserGroupCollection {
                id: row.id,
                name: row.name,
                owner: UserSummary {
                    id: row.owner_id,
                    name: row.owner_name,
                    username: row.owner_username,
                },
            });
    }
    Ok(groups
        .into_iter()
        .map(|row| UserGroup {
            id: row.id,
            name: row.name,
            members: members.remove(&row.id).unwrap_or_default(),
            collections: collections.remove(&row.id).unwrap_or_default(),
            provider_group: row.provider_group.filter(|_| user.is_admin),
            created_at: row.created_at,
        })
        .collect())
}

/// Every User group, by name, as `user` sees it.
pub async fn list(db: &PgPool, user: &User) -> sqlx::Result<Vec<UserGroup>> {
    let mut conn = db.acquire().await?;
    load(&mut conn, user, None).await
}

/// The User group `id`, as `user` sees it. `NotFound` if there is none.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<UserGroup, ApiError> {
    let mut conn = db.acquire().await?;
    load(&mut conn, user, Some(id))
        .await?
        .pop()
        .ok_or(ApiError::NotFound)
}

/// Make a User group with nobody in it. `BadRequest` for a bad name,
/// `Conflict` for one another has.
pub async fn create(db: &PgPool, user: &User, input: &NewUserGroup) -> Result<UserGroup, ApiError> {
    let name = normalise_name(&input.name)?;
    if let Some(provider_group) = &input.provider_group {
        check_provider_group(provider_group)?;
    }
    let id = sqlx::query_scalar!(
        "INSERT INTO user_groups (name, provider_group) VALUES ($1, $2) RETURNING id",
        name,
        input.provider_group,
    )
    .fetch_one(db)
    .await
    .map_err(|error| name_taken(error, &name))?;
    get(db, user, id).await
}

/// Change the User group `id`, all of it or nothing. `NotFound` if there is
/// none, otherwise errors as for [`create`].
pub async fn update(
    db: &PgPool,
    user: &User,
    id: i64,
    input: &UserGroupUpdate,
) -> Result<UserGroup, ApiError> {
    let name = input.name.as_deref().map(normalise_name).transpose()?;
    if let Some(Some(provider_group)) = &input.provider_group {
        check_provider_group(provider_group)?;
    }
    if name.is_some() || input.provider_group.is_some() {
        sqlx::query!(
            "UPDATE user_groups
             SET name = coalesce($2, name),
                 provider_group = CASE WHEN $3 THEN $4 ELSE provider_group END
             WHERE id = $1",
            id,
            name,
            input.provider_group.is_some(),
            input
                .provider_group
                .as_ref()
                .and_then(|given| given.as_deref()),
        )
        .execute(db)
        .await
        .map_err(|error| name_taken(error, name.as_deref().unwrap_or_default()))?;
    }
    get(db, user, id).await
}

/// Remember which identity provider the server runs with, by its issuer:
/// `None` without one, when nobody is in a User group through it. For when
/// the server starts.
pub async fn set_provider(db: &PgPool, issuer: Option<&str>) -> sqlx::Result<()> {
    sqlx::query!("UPDATE identity_provider SET issuer = $1", issuer)
        .execute(db)
        .await?;
    Ok(())
}

/// The provider's groups that Users' last sign-ins had, by name: none
/// without a provider.
pub async fn provider_groups(db: &PgPool) -> sqlx::Result<Vec<ProviderGroup>> {
    let mut groups: Vec<ProviderGroup> = Vec::new();
    for row in sqlx::query!(
        r#"SELECT claimed.name AS "group!", u.id, u.name, u.username
           FROM identity_provider p
           JOIN users u ON u.issuer = p.issuer
           CROSS JOIN LATERAL unnest(u.provider_groups) AS claimed (name)
           ORDER BY lower(claimed.name), claimed.name COLLATE "C", lower(u.name), u.id"#
    )
    .fetch_all(db)
    .await?
    {
        let user = UserSummary {
            id: row.id,
            name: row.name,
            username: row.username,
        };
        match groups.last_mut() {
            Some(group) if group.name == row.group => group.users.push(user),
            _ => groups.push(ProviderGroup {
                name: row.group,
                users: vec![user],
            }),
        }
    }
    Ok(groups)
}

/// The User groups that name one of `before` or of `now` but not of both:
/// those someone joined or left whose provider's groups were the first and
/// are now the second.
pub async fn joined_or_left(
    db: impl PgExecutor<'_>,
    before: &[String],
    now: &[String],
) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM user_groups
         WHERE provider_group IS NOT NULL
           AND (provider_group = ANY ($1)) <> (provider_group = ANY ($2))
         ORDER BY id",
        before,
        now,
    )
    .fetch_all(db)
    .await
}

/// Put the User `member` in the User group `id` by hand: whether they
/// weren't already. `NotFound` if there is no such group or User.
pub async fn add_member(db: &PgPool, id: i64, member: i64) -> Result<bool, ApiError> {
    let added = sqlx::query!(
        "INSERT INTO user_group_members (user_group_id, user_id) VALUES ($1, $2)
         ON CONFLICT DO NOTHING",
        id,
        member,
    )
    .execute(db)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.is_foreign_key_violation() => ApiError::NotFound,
        _ => error.into(),
    })?;
    Ok(added.rows_affected() > 0)
}

/// Take the User `member` out of the User group `id`: whether they had been
/// added by hand. Someone who is in it through the provider still is.
/// `NotFound` if there is no such group.
pub async fn remove_member(db: &PgPool, id: i64, member: i64) -> Result<bool, ApiError> {
    let removed = sqlx::query!(
        "DELETE FROM user_group_members WHERE user_group_id = $1 AND user_id = $2",
        id,
        member,
    )
    .execute(db)
    .await?;
    if removed.rows_affected() > 0 {
        return Ok(true);
    }
    let there = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM user_groups WHERE id = $1) AS "there!""#,
        id
    )
    .fetch_one(db)
    .await?;
    if there {
        Ok(false)
    } else {
        Err(ApiError::NotFound)
    }
}

/// Delete the User group `id` and its grants. Each Collection it had one on
/// gets a new revision, whose Change says so. `NotFound` if there is no such
/// group.
pub async fn delete(db: &PgPool, id: i64) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    // The group before the Collections, as `collections::replace_sharing`
    // locks them. Nobody can grant it anything from here on.
    sqlx::query!("SELECT id FROM user_groups WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    let collections = sqlx::query_scalar!(
        "SELECT id FROM collections
         WHERE id IN (SELECT collection_id FROM collection_user_group_grants
                      WHERE user_group_id = $1)
         ORDER BY id FOR NO KEY UPDATE",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &collections).await?;
    sqlx::query!(
        "WITH gone AS (
             DELETE FROM collection_user_group_grants WHERE user_group_id = $1
             RETURNING collection_id
         )
         UPDATE collections SET updated_at = now(), revision = revision + 1
         WHERE id IN (SELECT collection_id FROM gone)",
        id
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM user_groups WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}
