//! Collections: the sets of Copies a User owns.
//!
//! A Collection is owned by exactly one User, and a User may own several
//! (their own and, say, one for records they keep for someone else). A
//! User's Collections have different names, ignoring case; two Users may use
//! the same one. Who may see or change a Collection is decided by
//! [`crate::access`]: its household level and grants, its owner and
//! Administrators.
//!
//! A Collection can't be deleted while it holds Copies: move or delete them
//! first. It can be linked to one Discogs account (`discogs::accounts`),
//! which goes with it.
//!
//! A Collection can name a default Media library, where Rips of its Discs go
//! unless the Rip says otherwise; deleting the library clears it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{
    access::{self, Access, Action},
    auth::User,
    error::ApiError,
    history,
    revision::Expected,
    user_groups::UserGroupSummary,
};

/// The longest Collection name, in characters.
pub const NAME_MAX_CHARS: usize = 200;

/// A set of Copies owned by one User.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Collection {
    pub id: i64,
    #[schema(example = "CDs")]
    pub name: String,
    pub owner: UserSummary,
    /// How many Copies it holds.
    pub copy_count: i64,
    /// How many of them are Digital Copies, which have no rip state.
    pub digital_count: i64,
    /// How many of its physical Copies are ripped: each CD Disc it has has
    /// a Rip (its rip state isn't `not_ripped`). With these counts a list
    /// of Collections needs no Copy summary of each (#454).
    pub ripped_count: i64,
    /// The Media library Rips of its Discs go to unless the Rip says
    /// otherwise, if it has one.
    pub default_media_library_id: Option<i64>,
    /// The username of the Discogs account it is linked to, if it is:
    /// "linked as" it. `/api/collections/{id}/discogs` has the rest.
    #[schema(example = "example-user")]
    pub discogs_username: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
    /// What every signed-in User may do with it, unless a grant gives them
    /// more. Only its owner and Administrators change it
    /// (`/api/collections/{id}/sharing`).
    pub household_access: Access,
    /// What the signed-in User may do with it: `view` or `edit`.
    pub access: Access,
    /// Whether the signed-in User may change who may see it, or give it to
    /// another owner: its owner and Administrators.
    pub may_share: bool,
}

/// A User, as other things show them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserSummary {
    pub id: i64,
    #[schema(example = "Kim Example")]
    pub name: String,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    #[schema(example = "kim")]
    pub username: Option<String>,
}

/// A Collection to create, or its new name and owner.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"name": "CDs"}))]
pub struct CollectionInput {
    /// Trimmed; 1 to 200 characters. Unique among the owner's Collections,
    /// ignoring case.
    pub name: String,
    /// The User who owns it. Left out or `null`: on create, the signed-in
    /// User; on replace, whoever owns it now. Only its owner or an
    /// Administrator gives it to another.
    #[serde(default)]
    pub owner_id: Option<i64>,
    /// The Media library Rips of its Discs go to unless the Rip says
    /// otherwise. Left out: on create, none; on replace, it stays as it is.
    /// `null` for none.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<i64>, example = 1)]
    pub default_media_library_id: Option<Option<i64>>,
}

struct Row {
    id: i64,
    name: String,
    owner_id: i64,
    owner_name: String,
    owner_username: Option<String>,
    copy_count: i64,
    digital_count: i64,
    ripped_count: i64,
    default_media_library_id: Option<i64>,
    discogs_username: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
    household_access: Access,
    access: Access,
    may_share: bool,
}

impl From<Row> for Collection {
    fn from(row: Row) -> Self {
        Self {
            id: row.id,
            name: row.name,
            owner: UserSummary {
                id: row.owner_id,
                name: row.owner_name,
                username: row.owner_username,
            },
            copy_count: row.copy_count,
            digital_count: row.digital_count,
            ripped_count: row.ripped_count,
            default_media_library_id: row.default_media_library_id,
            discogs_username: row.discogs_username,
            created_at: row.created_at,
            updated_at: row.updated_at,
            revision: row.revision,
            household_access: row.household_access,
            access: row.access,
            may_share: row.may_share,
        }
    }
}

fn normalise_name(name: &str) -> Result<String, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.is_empty() {
        return Err(ApiError::BadRequest(
            "the Collection's name is empty".to_owned(),
        ));
    }
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the Collection's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the Collection's name has control characters".to_owned(),
        ));
    }
    Ok(name.to_owned())
}

/// The owner of the Collection `id`, if there is one, its row locked until
/// the transaction ends so it can't be deleted meanwhile: for a write whose
/// access was checked already.
pub(crate) async fn owner(db: &mut PgConnection, id: i64, lock: bool) -> sqlx::Result<Option<i64>> {
    debug_assert!(lock, "only to lock the Collection");
    sqlx::query_scalar!(
        "SELECT owner_id FROM collections WHERE id = $1 FOR KEY SHARE",
        id
    )
    .fetch_optional(db)
    .await
}

/// What `user` may do with the Collection `id`, if there is one. With
/// `lock`, its row is locked until the transaction ends, so it can't be
/// deleted meanwhile.
pub(crate) async fn access(
    db: &mut PgConnection,
    user: &User,
    id: i64,
    lock: bool,
) -> sqlx::Result<Option<Access>> {
    if lock {
        sqlx::query_scalar!(
            r#"SELECT access_to_collection(id, $2, $3) AS "access!: Access"
               FROM collections WHERE id = $1 FOR KEY SHARE"#,
            id,
            user.id,
            user.is_admin,
        )
        .fetch_optional(db)
        .await
    } else {
        sqlx::query_scalar!(
            r#"SELECT access_to_collection($1, $2, $3) AS "access: Access""#,
            id,
            user.id,
            user.is_admin,
        )
        .fetch_one(db)
        .await
    }
}

/// The ids of every Collection `user` may see, for lists that span
/// Collections (a Location's Copies) to filter their rows by in SQL.
pub(crate) async fn visible(db: &mut PgConnection, user: &User) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        "SELECT id FROM collections WHERE access_to_collection(id, $1, $2) >= 'view' ORDER BY id",
        user.id,
        user.is_admin,
    )
    .fetch_all(db)
    .await
}

/// The Collection `id`, as `user` sees it, whether or not they may.
async fn load(db: &mut PgConnection, user: &User, id: i64) -> sqlx::Result<Option<Collection>> {
    let row = sqlx::query_as!(
        Row,
        r#"
        SELECT c.id, c.name, c.owner_id, u.name AS owner_name,
               u.username AS owner_username,
               (SELECT count(*) FROM copies WHERE collection_id = c.id) AS "copy_count!",
               (SELECT count(*) FROM copies WHERE collection_id = c.id AND kind = 'digital')
                   AS "digital_count!",
               (SELECT count(*) FROM copies k WHERE k.collection_id = c.id
                AND EXISTS (SELECT 1 FROM discs d
                            JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                            WHERE d.copy_id = k.id AND NOT d.missing)
                AND NOT EXISTS (SELECT 1 FROM discs d
                                JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                                WHERE d.copy_id = k.id AND NOT d.missing
                                AND NOT EXISTS (SELECT 1 FROM rips x WHERE x.disc_id = d.id)))
                   AS "ripped_count!",
               c.default_media_library_id, a.username AS "discogs_username?",
               c.created_at, c.updated_at, c.revision,
               c.household_access AS "household_access: Access",
               access_to_collection(c.id, $1, $2) AS "access!: Access",
               ($2 OR c.owner_id = $1) AS "may_share!"
        FROM collections c JOIN users u ON u.id = c.owner_id
        LEFT JOIN discogs_accounts a ON a.collection_id = c.id
        WHERE c.id = $3
        "#,
        user.id,
        user.is_admin,
        id,
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(Collection::from))
}

/// Every Collection `user` may see, by name, then owner.
pub async fn list(db: &PgPool, user: &User) -> sqlx::Result<Vec<Collection>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT c.id, c.name, c.owner_id, u.name AS owner_name,
               u.username AS owner_username,
               (SELECT count(*) FROM copies WHERE collection_id = c.id) AS "copy_count!",
               (SELECT count(*) FROM copies WHERE collection_id = c.id AND kind = 'digital')
                   AS "digital_count!",
               (SELECT count(*) FROM copies k WHERE k.collection_id = c.id
                AND EXISTS (SELECT 1 FROM discs d
                            JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                            WHERE d.copy_id = k.id AND NOT d.missing)
                AND NOT EXISTS (SELECT 1 FROM discs d
                                JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                                WHERE d.copy_id = k.id AND NOT d.missing
                                AND NOT EXISTS (SELECT 1 FROM rips x WHERE x.disc_id = d.id)))
                   AS "ripped_count!",
               c.default_media_library_id, a.username AS "discogs_username?",
               c.created_at, c.updated_at, c.revision,
               c.household_access AS "household_access: Access",
               access_to_collection(c.id, $1, $2) AS "access!: Access",
               ($2 OR c.owner_id = $1) AS "may_share!"
        FROM collections c JOIN users u ON u.id = c.owner_id
        LEFT JOIN discogs_accounts a ON a.collection_id = c.id
        WHERE access_to_collection(c.id, $1, $2) >= 'view'
        ORDER BY lower(c.name), lower(u.name), c.id
        "#,
        user.id,
        user.is_admin,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(Collection::from).collect())
}

/// The Collection `id`. `NotFound` if there is none, or `user` may not see
/// it.
pub async fn get(db: &PgPool, user: &User, id: i64) -> Result<Collection, ApiError> {
    let mut conn = db.acquire().await?;
    let collection = load(&mut conn, user, id).await?.ok_or(ApiError::NotFound)?;
    access::require(collection.access, Action::View)?;
    Ok(collection)
}

/// Create a Collection, owned by `input.owner_id` or else by `user`.
/// `BadRequest` for a bad name or an owner who doesn't exist, `Conflict`
/// when the owner has a Collection by that name.
pub async fn create(
    db: &PgPool,
    user: &User,
    input: &CollectionInput,
) -> Result<Collection, ApiError> {
    let name = normalise_name(&input.name)?;
    // Anyone may make one for someone else, who then owns it: it starts
    // as the household's to change, as every Collection does.
    let owner_id = input.owner_id.unwrap_or(user.id);
    let mut tx = db.begin().await?;
    refuse_following(&mut tx, input).await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO collections (id, owner_id, name, default_media_library_id)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($4, nextval(pg_get_serial_sequence('collections', 'id'))), $1, $2, $3)
        RETURNING id
        "#,
        owner_id,
        name,
        input.default_media_library_id.flatten(),
        history::restore::id(history::Kind::Collection),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| refused(error, &name, owner_id, input))?;
    history::Tracker::of_created(history::Kind::Collection, &[id])
        .record(&mut tx)
        .await?;
    let collection = load(&mut tx, user, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(collection)
}

/// `Conflict` for a default library that follows another: no Rip goes into
/// it.
async fn refuse_following(tx: &mut PgConnection, input: &CollectionInput) -> Result<(), ApiError> {
    match input.default_media_library_id.flatten() {
        Some(library_id) => crate::following::refuse_change_of(tx, library_id).await,
        None => Ok(()),
    }
}

/// Rename the Collection `id`, or give it to another owner. `NotFound` if
/// there is none or `user` may not see it, `Forbidden` if they may not
/// change it (or, giving it away, aren't its owner or an Administrator),
/// `PreconditionFailed` when `expected` doesn't hold; otherwise errors as
/// for [`create`].
pub async fn replace(
    db: &PgPool,
    user: &User,
    id: i64,
    input: &CollectionInput,
    expected: Expected<'_>,
) -> Result<Collection, ApiError> {
    let name = normalise_name(&input.name)?;
    let mut tx = db.begin().await?;
    let locked = sqlx::query!(
        r#"SELECT owner_id, revision, access_to_collection(id, $2, $3) AS "access!: Access"
           FROM collections WHERE id = $1 FOR UPDATE"#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let current = locked.owner_id;
    access::require(locked.access, Action::Edit)?;
    expected.check("Collection", locked.revision)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    refuse_following(&mut tx, input).await?;
    let owner_id = input.owner_id.unwrap_or(current);
    if owner_id != current && !access::may_share(user, current) {
        return Err(ApiError::Forbidden(
            "only the Collection's owner or an Administrator may give it to someone else"
                .to_owned(),
        ));
    }
    sqlx::query!(
        r#"
        UPDATE collections SET
            name = $2, owner_id = $3,
            default_media_library_id = CASE WHEN $4 THEN $5 ELSE default_media_library_id END,
            updated_at = now(), revision = revision + 1
        WHERE id = $1
        "#,
        id,
        name,
        owner_id,
        input.default_media_library_id.is_some(),
        input.default_media_library_id.flatten(),
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| refused(error, &name, owner_id, input))?;
    history.record(&mut tx).await?;
    let collection = load(&mut tx, user, id)
        .await?
        .ok_or(sqlx::Error::RowNotFound)?;
    tx.commit().await?;
    Ok(collection)
}

/// Delete the Collection `id`. `NotFound` if there is none or `user` may
/// not see it, `Forbidden` if they may not change it, `Conflict` while it
/// holds Copies.
pub async fn delete(db: &PgPool, user: &User, id: i64) -> Result<(), ApiError> {
    let mut tx = db.begin().await?;
    let access = sqlx::query_scalar!(
        r#"SELECT access_to_collection(id, $2, $3) AS "access!: Access"
           FROM collections WHERE id = $1 FOR UPDATE"#,
        id,
        user.id,
        user.is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    access::require(access, Action::Edit)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    match sqlx::query!("DELETE FROM collections WHERE id = $1", id)
        .execute(&mut *tx)
        .await
    {
        Ok(_) => {}
        Err(sqlx::Error::Database(error))
            if error.constraint() == Some("copies_collection_id_fkey") =>
        {
            drop(tx);
            let copies = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM copies WHERE collection_id = $1"#,
                id,
            )
            .fetch_one(db)
            .await?;
            return Err(ApiError::Conflict(format!(
                "the Collection holds {copies} Cop{}; move or delete {} first",
                if copies == 1 { "y" } else { "ies" },
                if copies == 1 { "it" } else { "them" },
            )));
        }
        Err(error) => return Err(error.into()),
    }
    history.record(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}

/// The error for a refused insert or update: `Conflict` for a name the
/// owner already uses, `BadRequest` for an owner or a default Media library
/// that doesn't exist.
fn refused(error: sqlx::Error, name: &str, owner_id: i64, input: &CollectionInput) -> ApiError {
    let constraint = match &error {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    };
    match constraint {
        Some("collections_name") => ApiError::Conflict(format!(
            "the owner already has a Collection called {name:?}"
        )),
        Some("collections_owner_id_fkey") => {
            ApiError::BadRequest(format!("there is no User with the id {owner_id}"))
        }
        Some("collections_default_media_library_id_fkey") => ApiError::BadRequest(format!(
            "there is no Media library {}",
            input.default_media_library_id.flatten().unwrap_or_default()
        )),
        _ => error.into(),
    }
}

/// Who may see or change a Collection besides its owner and Administrators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CollectionSharing {
    /// What every signed-in User may do with it, unless a grant gives them
    /// more.
    pub household_access: Access,
    /// The Users granted more than the household level, by name.
    pub grants: Vec<CollectionGrant>,
    /// The User groups granted more than the household level, by name. A
    /// User gets the highest of the household level, their own grant and
    /// those of the groups they are in.
    pub user_group_grants: Vec<CollectionUserGroupGrant>,
    /// The Collection's `revision`: a change to its sharing is a change to
    /// it.
    #[schema(example = 3)]
    pub revision: i64,
}

/// A User granted `view` or `edit` on a Collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CollectionGrant {
    pub user: UserSummary,
    pub access: Access,
}

/// A User group granted `view` or `edit` on a Collection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct CollectionUserGroupGrant {
    pub user_group: UserGroupSummary,
    pub access: Access,
}

/// A Collection's new sharing, replacing what it had.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"household_access": "view", "grants": [{"user_id": 2, "access": "edit"}]}))]
pub struct CollectionSharingInput {
    pub household_access: Access,
    /// Each User at most once, granted `view` or `edit`. A grant that gives
    /// no more than the household level is kept, and counts once the level
    /// is lowered. Grants to the owner change nothing and are refused.
    #[serde(default)]
    pub grants: Vec<CollectionGrantInput>,
    /// Each User group at most once, granted `view` or `edit`, replacing the
    /// ones there were; `[]` takes every one away. Left out or `null`, the
    /// Collection keeps those it has: a client that doesn't know of User
    /// groups takes nothing from them.
    #[serde(default)]
    pub user_group_grants: Option<Vec<CollectionUserGroupGrantInput>>,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionGrantInput {
    pub user_id: i64,
    pub access: Access,
}

#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CollectionUserGroupGrantInput {
    pub user_group_id: i64,
    pub access: Access,
}

async fn load_sharing(db: &mut PgConnection, id: i64) -> sqlx::Result<CollectionSharing> {
    let collection = sqlx::query!(
        r#"SELECT household_access AS "household_access: Access", revision
           FROM collections WHERE id = $1"#,
        id
    )
    .fetch_one(&mut *db)
    .await?;
    let grants = sqlx::query!(
        r#"
        SELECT u.id, u.name, u.username, g.access AS "access: Access"
        FROM collection_grants g JOIN users u ON u.id = g.user_id
        WHERE g.collection_id = $1
        ORDER BY lower(u.name), u.id
        "#,
        id
    )
    .fetch_all(&mut *db)
    .await?;
    let user_groups = sqlx::query!(
        r#"
        SELECT ug.id, ug.name, g.access AS "access: Access"
        FROM collection_user_group_grants g JOIN user_groups ug ON ug.id = g.user_group_id
        WHERE g.collection_id = $1
        ORDER BY lower(ug.name), ug.id
        "#,
        id
    )
    .fetch_all(&mut *db)
    .await?;
    Ok(CollectionSharing {
        household_access: collection.household_access,
        grants: grants
            .into_iter()
            .map(|row| CollectionGrant {
                user: UserSummary {
                    id: row.id,
                    name: row.name,
                    username: row.username,
                },
                access: row.access,
            })
            .collect(),
        user_group_grants: user_groups
            .into_iter()
            .map(|row| CollectionUserGroupGrant {
                user_group: UserGroupSummary {
                    id: row.id,
                    name: row.name,
                },
                access: row.access,
            })
            .collect(),
        revision: collection.revision,
    })
}

/// The owner and access of the Collection `id` for `user`, `NotFound` if
/// they may not see it and `Forbidden` unless they may share it.
async fn require_share(
    db: &mut PgConnection,
    user: &User,
    id: i64,
    lock: bool,
) -> Result<(), ApiError> {
    let row = if lock {
        sqlx::query!(
            r#"SELECT owner_id, access_to_collection(id, $2, $3) AS "access!: Access"
               FROM collections WHERE id = $1 FOR NO KEY UPDATE"#,
            id,
            user.id,
            user.is_admin,
        )
        .fetch_optional(&mut *db)
        .await?
        .map(|row| (row.owner_id, row.access))
    } else {
        sqlx::query!(
            r#"SELECT owner_id, access_to_collection(id, $2, $3) AS "access!: Access"
               FROM collections WHERE id = $1"#,
            id,
            user.id,
            user.is_admin,
        )
        .fetch_optional(&mut *db)
        .await?
        .map(|row| (row.owner_id, row.access))
    };
    let (owner_id, access) = row.ok_or(ApiError::NotFound)?;
    access::require(access, Action::View)?;
    if access::may_share(user, owner_id) {
        Ok(())
    } else {
        access::require(access, Action::Share)
    }
}

/// Who may see or change the Collection `id`: for its owner and Administrators.
pub async fn sharing(db: &PgPool, user: &User, id: i64) -> Result<CollectionSharing, ApiError> {
    let mut conn = db.acquire().await?;
    require_share(&mut conn, user, id, false).await?;
    Ok(load_sharing(&mut conn, id).await?)
}

/// `BadRequest` for a grant of [`Access::Hidden`], which would give nothing.
fn refuse_hidden(access: Access) -> Result<(), ApiError> {
    if access == Access::Hidden {
        return Err(ApiError::BadRequest(
            "a Grant lets someone see or change the Collection: to hide it, lower its Household \
             level and take the Grant away"
                .to_owned(),
        ));
    }
    Ok(())
}

/// Replace who may see or change the Collection `id`: for its owner and
/// Administrators. The User groups' grants stay as they are unless `input` has
/// them. `BadRequest` for a User or a User group named twice, a grant of
/// `hidden`, one to the owner or one to a User or a User group that doesn't
/// exist; `PreconditionFailed` when `expected` doesn't hold.
pub async fn replace_sharing(
    db: &PgPool,
    user: &User,
    id: i64,
    input: &CollectionSharingInput,
    expected: Expected<'_>,
) -> Result<CollectionSharing, ApiError> {
    let mut seen = std::collections::HashSet::new();
    for grant in &input.grants {
        if !seen.insert(grant.user_id) {
            return Err(ApiError::BadRequest(format!(
                "the User {} is granted twice",
                grant.user_id
            )));
        }
        refuse_hidden(grant.access)?;
    }
    let mut seen = std::collections::HashSet::new();
    for grant in input.user_group_grants.iter().flatten() {
        if !seen.insert(grant.user_group_id) {
            return Err(ApiError::BadRequest(format!(
                "the User group {} is granted twice",
                grant.user_group_id
            )));
        }
        refuse_hidden(grant.access)?;
    }
    let mut tx = db.begin().await?;
    // The User groups before the Collection, as `user_groups::delete` locks
    // them, so neither waits for the other. One that isn't there is refused
    // below, once `user` may share the Collection.
    if let Some(grants) = &input.user_group_grants {
        let user_groups: Vec<i64> = grants.iter().map(|grant| grant.user_group_id).collect();
        sqlx::query!(
            "SELECT id FROM user_groups WHERE id = ANY ($1) ORDER BY id FOR KEY SHARE",
            &user_groups,
        )
        .fetch_all(&mut *tx)
        .await?;
    }
    require_share(&mut tx, user, id, true).await?;
    let current = sqlx::query!(
        "SELECT owner_id, revision FROM collections WHERE id = $1",
        id
    )
    .fetch_one(&mut *tx)
    .await?;
    expected.check("Collection", current.revision)?;
    if input
        .grants
        .iter()
        .any(|grant| grant.user_id == current.owner_id)
    {
        return Err(ApiError::BadRequest(
            "the owner may already do everything with their Collection".to_owned(),
        ));
    }
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    sqlx::query!(
        "UPDATE collections SET household_access = $2, updated_at = now(), revision = revision + 1
         WHERE id = $1",
        id,
        input.household_access as Access,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!("DELETE FROM collection_grants WHERE collection_id = $1", id)
        .execute(&mut *tx)
        .await?;
    let users: Vec<i64> = input.grants.iter().map(|grant| grant.user_id).collect();
    let levels: Vec<Access> = input.grants.iter().map(|grant| grant.access).collect();
    sqlx::query!(
        r#"INSERT INTO collection_grants (collection_id, user_id, access)
           SELECT $1, * FROM unnest($2::bigint[], $3::collection_access[])"#,
        id,
        &users,
        &levels as &[Access],
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("collection_grants_user_id_fkey") => {
            ApiError::BadRequest("a Grant names a User who doesn't exist".to_owned())
        }
        _ => error.into(),
    })?;
    if let Some(grants) = &input.user_group_grants {
        sqlx::query!(
            "DELETE FROM collection_user_group_grants WHERE collection_id = $1",
            id
        )
        .execute(&mut *tx)
        .await?;
        let user_groups: Vec<i64> = grants.iter().map(|grant| grant.user_group_id).collect();
        let levels: Vec<Access> = grants.iter().map(|grant| grant.access).collect();
        sqlx::query!(
            r#"INSERT INTO collection_user_group_grants (collection_id, user_group_id, access)
               SELECT $1, * FROM unnest($2::bigint[], $3::collection_access[])"#,
            id,
            &user_groups,
            &levels as &[Access],
        )
        .execute(&mut *tx)
        .await
        .map_err(|error| match &error {
            sqlx::Error::Database(db)
                if db.constraint() == Some("collection_user_group_grants_user_group_id_fkey") =>
            {
                ApiError::BadRequest("a Grant names a User group that doesn't exist".to_owned())
            }
            _ => error.into(),
        })?;
    }
    history.record(&mut tx).await?;
    let sharing = load_sharing(&mut tx, id).await?;
    tx.commit().await?;
    Ok(sharing)
}
