//! Who may do what with a Collection and the Copies in it (#83).
//!
//! Each Collection has a **household level** (`collections.household_access`),
//! what every signed-in User may do with it, and **grants** that give more
//! to named Users (`collection_grants`) or to User groups
//! (`collection_user_group_grants`, [`crate::user_groups`]): a User gets the
//! highest of the household level, their own grant and those of the User
//! groups they are in. The Collection's owner and Administrators may always do
//! everything, and only they change its household level, its grants or its
//! owner ([`Action::Share`]).
//!
//! The database decides it, with `access_to_collection(collection, user,
//! is_admin)`, so every check reads an [`Access`] alongside the row it is
//! about and hands it to [`require`]. Lists that span Collections bind
//! `collections::visible` (the Collections the User may see) in SQL, so
//! paging stays in SQL. Live events can't ask the database for every
//! stream, so the event bus keeps each Collection's [`Sharing`] in a
//! [`Directory`], which answers the same as the SQL function.
//!
//! A Collection someone may not see is a 404 to them, as if it didn't
//! exist, so its existence doesn't leak. One they may see but not change is
//! a 403 on writes.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, RwLock},
};

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;

use crate::{auth::User, error::ApiError};

/// What a User may do with a Collection, least first.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    Serialize,
    Deserialize,
    ToSchema,
    sqlx::Type,
)]
#[sqlx(type_name = "collection_access", rename_all = "lowercase")]
#[serde(rename_all = "lowercase")]
#[schema(as = CollectionAccess)]
pub enum Access {
    /// Not seen at all: the Collection, its Copies and their counts.
    Hidden,
    /// Seen, with its Copies, but not changed.
    View,
    /// Seen and changed, and Copies added to it or taken out.
    Edit,
}

/// What a User wants to do with a Collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// See it and its Copies.
    View,
    /// Change, delete or move it or its Copies, or add Copies to it.
    Edit,
    /// Change who may see or change it, or who owns it: its owner and
    /// Administrators only.
    Share,
}

/// Whether someone with `access` may do `action` (not [`Action::Share`],
/// which takes [`may_share`]).
pub fn permits(access: Access, action: Action) -> bool {
    match action {
        Action::View => access >= Access::View,
        Action::Edit => access >= Access::Edit,
        Action::Share => false,
    }
}

/// `NotFound` unless `access` lets its User see the Collection, and
/// `Forbidden` unless it [`permits`] `action`.
pub fn require(access: Access, action: Action) -> Result<(), ApiError> {
    if !permits(access, Action::View) {
        return Err(ApiError::NotFound);
    }
    if permits(access, action) {
        Ok(())
    } else {
        Err(ApiError::Forbidden(
            match action {
                Action::View | Action::Edit => "you may see this Collection, but not change it",
                Action::Share => {
                    "only the Collection's owner or an Administrator may change who may see it"
                }
            }
            .to_owned(),
        ))
    }
}

/// Whether `user` may change who may see the Collection `owner_id` owns,
/// or give it away: its owner and Administrators.
pub fn may_share(user: &User, owner_id: i64) -> bool {
    user.is_admin || user.id == owner_id
}

/// Who may see or change one Collection, as `access_to_collection` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sharing {
    pub owner_id: i64,
    pub household: Access,
    /// By User.
    pub grants: HashMap<i64, Access>,
    /// Those of User groups, with who is in each.
    pub user_groups: Vec<GroupGrant>,
}

/// A User group's grant on a Collection, and who is in the group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupGrant {
    pub user_group_id: i64,
    pub access: Access,
    /// Shared between the Collections it is granted.
    pub members: Arc<HashSet<i64>>,
}

impl Sharing {
    /// What the User `user_id` may do with it, as `access_to_collection`
    /// answers.
    pub fn access(&self, user_id: i64, is_admin: bool) -> Access {
        if is_admin || user_id == self.owner_id {
            return Access::Edit;
        }
        let own = self.grants.get(&user_id).copied();
        let groups = self
            .user_groups
            .iter()
            .filter(|grant| grant.members.contains(&user_id))
            .map(|grant| grant.access);
        own.into_iter().chain(groups).fold(self.household, Ord::max)
    }
}

/// Every Collection's [`Sharing`], kept in memory for the event bus, which
/// must decide for every stream without asking the database. Whatever
/// changes a Collection's sharing, or makes or deletes one, or changes who
/// is in a User group (a sign-in through the identity provider too) or
/// deletes one, reloads it.
#[derive(Debug, Clone, Default)]
pub struct Directory {
    collections: Arc<RwLock<HashMap<i64, Arc<Sharing>>>>,
    /// Held while reading the database and keeping what it said, so that of
    /// two reloads at once the one that read first can't have the last word
    /// and give someone back what was just taken from them.
    reloading: Arc<tokio::sync::Mutex<()>>,
}

impl Directory {
    /// The Collection `id`'s sharing, if it is known.
    pub fn get(&self, id: i64) -> Option<Arc<Sharing>> {
        self.read().get(&id).cloned()
    }

    /// Read every Collection's sharing afresh.
    pub async fn reload(&self, db: &PgPool) -> sqlx::Result<()> {
        let _reloading = self.reloading.lock().await;
        // The three reads see the database as it is at one moment.
        let mut tx = db.begin().await?;
        sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .execute(&mut *tx)
            .await?;
        let mut members: HashMap<i64, HashSet<i64>> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT user_group_id AS "user_group_id!", user_id AS "user_id!"
               FROM user_group_memberships"#
        )
        .fetch_all(&mut *tx)
        .await?
        {
            members
                .entry(row.user_group_id)
                .or_default()
                .insert(row.user_id);
        }
        let members: HashMap<i64, Arc<HashSet<i64>>> = members
            .into_iter()
            .map(|(id, members)| (id, Arc::new(members)))
            .collect();
        let mut user_groups: HashMap<i64, Vec<GroupGrant>> = HashMap::new();
        for row in sqlx::query!(
            r#"SELECT collection_id, user_group_id, access AS "access: Access"
               FROM collection_user_group_grants ORDER BY collection_id, user_group_id"#
        )
        .fetch_all(&mut *tx)
        .await?
        {
            user_groups
                .entry(row.collection_id)
                .or_default()
                .push(GroupGrant {
                    user_group_id: row.user_group_id,
                    access: row.access,
                    members: members.get(&row.user_group_id).cloned().unwrap_or_default(),
                });
        }
        let rows = sqlx::query!(
            r#"
            SELECT c.id, c.owner_id, c.household_access AS "household: Access",
                   coalesce(array_agg(g.user_id) FILTER (WHERE g.user_id IS NOT NULL), '{}') AS "users!",
                   coalesce(array_agg(g.access) FILTER (WHERE g.user_id IS NOT NULL), '{}')
                       AS "grants!: Vec<Access>"
            FROM collections c LEFT JOIN collection_grants g ON g.collection_id = c.id
            GROUP BY c.id
            "#
        )
        .fetch_all(&mut *tx)
        .await?;
        tx.commit().await?;
        let collections = rows
            .into_iter()
            .map(|row| {
                let sharing = Sharing {
                    owner_id: row.owner_id,
                    household: row.household,
                    grants: row.users.into_iter().zip(row.grants).collect(),
                    user_groups: user_groups.remove(&row.id).unwrap_or_default(),
                };
                (row.id, Arc::new(sharing))
            })
            .collect();
        *self
            .collections
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = collections;
        Ok(())
    }

    /// [`reload`](Self::reload), logging a failure rather than failing:
    /// for after a change that has already been made.
    pub async fn refresh(&self, db: &PgPool) {
        if let Err(error) = self.reload(db).await {
            tracing::error!(%error, "couldn't reload who may see each Collection, for live events");
        }
    }

    /// Every Collection a User group has a grant on, as it is known: for
    /// telling who could see it before a change of who is in a group.
    pub fn of_user_groups(&self) -> HashMap<i64, Arc<Sharing>> {
        self.read()
            .iter()
            .filter(|(_, sharing)| !sharing.user_groups.is_empty())
            .map(|(collection, sharing)| (*collection, sharing.clone()))
            .collect()
    }

    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<i64, Arc<Sharing>>> {
        self.collections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharing(household: Access, grants: &[(i64, Access)]) -> Sharing {
        Sharing {
            owner_id: 1,
            household,
            grants: grants.iter().copied().collect(),
            user_groups: Vec::new(),
        }
    }

    fn group(id: i64, access: Access, members: &[i64]) -> GroupGrant {
        GroupGrant {
            user_group_id: id,
            access,
            members: Arc::new(members.iter().copied().collect()),
        }
    }

    #[test]
    fn the_owner_and_admins_may_do_everything() {
        let hidden = sharing(Access::Hidden, &[]);
        assert_eq!(hidden.access(1, false), Access::Edit);
        assert_eq!(hidden.access(2, true), Access::Edit);
        assert_eq!(hidden.access(2, false), Access::Hidden);
    }

    #[test]
    fn a_grant_only_adds_to_the_household_level() {
        let shared = sharing(Access::View, &[(2, Access::Edit), (3, Access::View)]);
        assert_eq!(shared.access(2, false), Access::Edit);
        assert_eq!(shared.access(3, false), Access::View);
        assert_eq!(shared.access(4, false), Access::View);
        let open = sharing(Access::Edit, &[(3, Access::View)]);
        assert_eq!(open.access(3, false), Access::Edit);
    }

    #[test]
    fn the_highest_of_the_household_an_own_grant_and_the_user_groups_counts() {
        let mut shared = sharing(Access::Hidden, &[(2, Access::View), (3, Access::Edit)]);
        shared.user_groups = vec![
            group(1, Access::View, &[3, 4, 5]),
            group(2, Access::Edit, &[2, 5]),
        ];
        // A group adds to an own grant, and takes nothing from one.
        assert_eq!(shared.access(2, false), Access::Edit);
        assert_eq!(shared.access(3, false), Access::Edit);
        assert_eq!(shared.access(4, false), Access::View);
        // In both groups.
        assert_eq!(shared.access(5, false), Access::Edit);
        assert_eq!(shared.access(6, false), Access::Hidden);
        // Nor from the household level.
        shared.household = Access::Edit;
        assert_eq!(shared.access(4, false), Access::Edit);
    }

    #[test]
    fn hidden_is_not_found_and_view_is_forbidden_to_change() {
        assert!(matches!(
            require(Access::Hidden, Action::View),
            Err(ApiError::NotFound)
        ));
        assert!(matches!(
            require(Access::Hidden, Action::Edit),
            Err(ApiError::NotFound)
        ));
        assert!(require(Access::View, Action::View).is_ok());
        assert!(matches!(
            require(Access::View, Action::Edit),
            Err(ApiError::Forbidden(_))
        ));
        assert!(require(Access::Edit, Action::Edit).is_ok());
    }
}
