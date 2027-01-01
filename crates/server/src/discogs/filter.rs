//! Which of a Discogs account's collection items its Collection is for
//! (#359): a Collection of CDs linked to an account that holds vinyl too
//! should only be offered the CDs.
//!
//! # The filter
//!
//! Kept on the Collection's link (`discogs_accounts`): a list of formats
//! and a list of folders. An item is the Collection's when any of its
//! formats (`basic_information.formats[].name`, such as `CD`, `Vinyl`,
//! `Box Set`, compared ignoring case and surrounding space) is one of the
//! formats, and it is filed in one of the folders. An empty list is any,
//! so a new link takes every item, as before. A box set of CDs lists
//! `Box Set` and `CD`, so "CD" takes it; an item whose listing names no
//! format at all isn't taken by a list of formats.
//!
//! The import ([`super::import`]) lists the whole collection still (the
//! "All" folder), so that it sees every item that is a Copy and can tell
//! which are gone, and filters what it lists:
//!
//! - **An item outside the filter** isn't suggested, and its suggestion,
//!   if it had one (dismissed or not), is withdrawn: deleted, as the
//!   suggestion of an item gone from Discogs is. Withdrawn rather than
//!   hidden, so nothing that lists, counts or accepts suggestions has to
//!   know about the filter; the cost is that a dismissal is forgotten if
//!   the filter later takes the item again. Each run counts the items it
//!   left out (`items_skipped`).
//! - **An item that is a Copy already** stays linked whatever the filter
//!   says, and is reconciled with its Copy as before: the filter never
//!   unlinks or deletes a Copy, and a Copy's pushes and conflicts don't
//!   look at it. Items outside the filter that aren't Copies are never
//!   pushed to, and can't be in conflict, since only Copies are.
//!
//! Saving a filter ([`set`]) withdraws the suggestions it no longer takes
//! straight away, from what each suggestion kept of its item's listing,
//! so the Collection's suggestions match it before the next run.
//!
//! Folders are Discogs' ids for them, so linking the Collection to another
//! account empties the list of folders (the formats stay). A folder
//! deleted on Discogs stays in the list, taking nothing, rather than
//! being dropped, which would widen the filter to every folder.
//!
//! # Revisions
//!
//! The filter has its own revision (`import_filter_revision`), which
//! [`set`] moves on, as does linking to another account when it empties the
//! folders. Its `ETag` is `"<revision>"`, and a save with `If-Match` is
//! refused when the filter has changed since.
//!
//! # Locks
//!
//! [`set`] locks the Collection `FOR KEY SHARE`, then the link
//! `FOR NO KEY UPDATE`, as the condition mapping does, then deletes
//! suggestions. The import reads the filter with the link `FOR SHARE` in
//! the transaction that writes a page of suggestions, so a save waits for
//! that page to be written, and a page waits for a save and then reads the
//! filter it saved: a page never writes a suggestion the save just
//! withdrew.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    error::ApiError,
    events::LiveEvent,
    history,
    revision::Expected,
};

/// The most formats a filter lists.
const MAX_FORMATS: usize = 50;
/// The longest format name, in characters.
const FORMAT_MAX_CHARS: usize = 100;
/// The folder every item is in, which filters nothing.
const ALL_FOLDER: i64 = 0;

/// Which of the Discogs account's collection items the Collection is for:
/// the import suggests only those. An empty list is any.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = DiscogsImportFilter)]
pub struct ImportFilter {
    /// Discogs format names, such as `CD` or `Vinyl`: an item is taken
    /// when any of its formats is one of them, ignoring case. Empty, or
    /// left out, takes every format.
    #[serde(default)]
    #[schema(example = json!(["CD"]))]
    pub formats: Vec<String>,
    /// Ids of the account's folders (`GET …/discogs/folders`), not 0
    /// ("All"): an item is taken when it is filed in one of them. Empty,
    /// or left out, takes every folder.
    #[serde(default)]
    pub folder_ids: Vec<i64>,
}

/// A Collection's import filter as kept, with its revision: it starts at
/// 1 and goes up with every save. Its `ETag` is `"<revision>"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = DiscogsKeptImportFilter)]
pub struct KeptImportFilter {
    #[serde(flatten)]
    pub filter: ImportFilter,
    pub revision: i64,
    /// How many suggested Copies the save withdrew because the filter
    /// doesn't take their items; 0 when read.
    pub withdrawn: i64,
}

impl ImportFilter {
    /// Whether the filter takes everything.
    pub fn is_empty(&self) -> bool {
        self.formats.is_empty() && self.folder_ids.is_empty()
    }

    /// Whether the filter takes the collection item listed as `listing`
    /// (its `basic_information`), filed in the folder `folder_id`.
    pub fn admits(&self, listing: &serde_json::Value, folder_id: Option<i64>) -> bool {
        let format_ok = self.formats.is_empty()
            || listing
                .get("formats")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|formats| {
                    formats.iter().any(|format| {
                        format
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .is_some_and(|name| self.takes_format(name))
                    })
                });
        let folder_ok = self.folder_ids.is_empty()
            || folder_id.is_some_and(|folder| self.folder_ids.contains(&folder));
        format_ok && folder_ok
    }

    fn takes_format(&self, name: &str) -> bool {
        let name = name.trim();
        self.formats
            .iter()
            .any(|format| same_ignoring_case(format, name))
    }
}

fn same_ignoring_case(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `input` checked against the account's `folders` (their ids), tidied:
/// formats trimmed, each once (the first spelling kept), folders each once
/// and in order. An error for people when it can't be kept.
pub fn validate(input: &ImportFilter, folders: &[i64]) -> Result<ImportFilter, String> {
    let mut formats: Vec<String> = Vec::new();
    for format in &input.formats {
        let format = format.trim();
        if format.is_empty() {
            return Err("a format can't be empty".to_owned());
        }
        if format.chars().count() > FORMAT_MAX_CHARS {
            return Err(format!("a format is at most {FORMAT_MAX_CHARS} characters"));
        }
        if format.chars().any(char::is_control) {
            return Err("a format can't hold control characters".to_owned());
        }
        if !formats.iter().any(|kept| same_ignoring_case(kept, format)) {
            formats.push(format.to_owned());
        }
    }
    if formats.len() > MAX_FORMATS {
        return Err(format!(
            "an Import filter lists at most {MAX_FORMATS} formats"
        ));
    }
    let known: HashSet<i64> = folders.iter().copied().collect();
    let mut folder_ids: Vec<i64> = Vec::new();
    for &folder in &input.folder_ids {
        if folder == ALL_FOLDER {
            return Err(
                "folder 0 is \"All\", which every item is in: leave the folders empty to take \
                 every folder"
                    .to_owned(),
            );
        }
        if !known.contains(&folder) {
            return Err(format!(
                "folder {folder} isn't one of the account's folders as Discurator last fetched \
                 them: refresh the Discogs link and try again"
            ));
        }
        if !folder_ids.contains(&folder) {
            folder_ids.push(folder);
        }
    }
    folder_ids.sort_unstable();
    Ok(ImportFilter {
        formats,
        folder_ids,
    })
}

fn not_linked() -> ApiError {
    ApiError::Conflict("the Collection isn't linked to a Discogs account".to_owned())
}

/// The Collection `id`'s filter and its revision, `None` when it isn't
/// linked. With `lock`, the link is locked `FOR NO KEY UPDATE`.
async fn kept(
    db: &mut PgConnection,
    id: i64,
    lock: bool,
) -> sqlx::Result<Option<(ImportFilter, i64)>> {
    let row = if lock {
        sqlx::query!(
            r#"
            SELECT import_formats, import_folder_ids, import_filter_revision
            FROM discogs_accounts WHERE collection_id = $1 FOR NO KEY UPDATE
            "#,
            id,
        )
        .fetch_optional(db)
        .await?
        .map(|row| {
            (
                row.import_formats,
                row.import_folder_ids,
                row.import_filter_revision,
            )
        })
    } else {
        sqlx::query!(
            r#"
            SELECT import_formats, import_folder_ids, import_filter_revision
            FROM discogs_accounts WHERE collection_id = $1
            "#,
            id,
        )
        .fetch_optional(db)
        .await?
        .map(|row| {
            (
                row.import_formats,
                row.import_folder_ids,
                row.import_filter_revision,
            )
        })
    };
    Ok(row.map(|(formats, folder_ids, revision)| {
        (
            ImportFilter {
                formats,
                folder_ids,
            },
            revision,
        )
    }))
}

/// The Collection `id`'s filter. `NotFound` when there is no such
/// Collection, `Conflict` when it isn't linked.
pub async fn get(state: &AppState, user: &User, id: i64) -> Result<KeptImportFilter, ApiError> {
    let mut conn = state.db.acquire().await?;
    let level = collections::access(&mut conn, user, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::View)?;
    let (filter, revision) = kept(&mut conn, id, false).await?.ok_or_else(not_linked)?;
    Ok(KeptImportFilter {
        filter,
        revision,
        withdrawn: 0,
    })
}

/// Replace the Collection `id`'s filter with `input`, and withdraw the
/// suggested Copies it doesn't take; the answer is the filter as kept now.
/// `NotFound` when there is no such Collection; `BadRequest` when it can't
/// be kept ([`validate`]); `Conflict` when it isn't linked;
/// `PreconditionFailed` when it has changed since a revision `expected`
/// allows.
pub async fn set(
    state: &AppState,
    user: &User,
    id: i64,
    input: &ImportFilter,
    expected: Expected<'_>,
) -> Result<KeptImportFilter, ApiError> {
    let mut tx = state.db.begin().await?;
    let level = collections::access(&mut tx, user, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, Action::Edit)?;
    let (_, revision) = kept(&mut tx, id, true).await?.ok_or_else(not_linked)?;
    expected.check("Import filter", revision)?;
    let history = history::Tracker::of(&mut tx, history::Kind::Collection, &[id]).await?;
    let folders = sqlx::query_scalar!(
        "SELECT id FROM discogs_folders WHERE collection_id = $1",
        id
    )
    .fetch_all(&mut *tx)
    .await?;
    let filter = validate(input, &folders).map_err(ApiError::BadRequest)?;
    let revision = sqlx::query_scalar!(
        r#"
        UPDATE discogs_accounts
        SET import_formats = $2, import_folder_ids = $3,
            import_filter_revision = import_filter_revision + 1
        WHERE collection_id = $1
        RETURNING import_filter_revision
        "#,
        id,
        &filter.formats,
        &filter.folder_ids,
    )
    .fetch_one(&mut *tx)
    .await?;
    let withdrawn = withdraw(&mut tx, id, &filter).await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        formats = filter.formats.len(),
        folders = filter.folder_ids.len(),
        withdrawn,
        revision,
        "set a Collection's Discogs import filter"
    );
    state
        .events
        .publish(LiveEvent::CollectionChanged { collection_id: id });
    if withdrawn > 0 {
        state
            .events
            .publish(LiveEvent::SuggestedCopiesChanged { collection_id: id });
    }
    Ok(KeptImportFilter {
        filter,
        revision,
        withdrawn,
    })
}

/// Delete the Collection `id`'s suggested Copies whose items `filter`
/// doesn't take, by what each kept of its item's listing; how many.
async fn withdraw(db: &mut PgConnection, id: i64, filter: &ImportFilter) -> sqlx::Result<i64> {
    if filter.is_empty() {
        return Ok(0);
    }
    let suggestions = sqlx::query!(
        "SELECT id, listing, discogs_folder_id FROM suggested_copies WHERE collection_id = $1",
        id,
    )
    .fetch_all(&mut *db)
    .await?;
    let outside: Vec<i64> = suggestions
        .into_iter()
        .filter(|suggestion| !filter.admits(&suggestion.listing, suggestion.discogs_folder_id))
        .map(|suggestion| suggestion.id)
        .collect();
    if outside.is_empty() {
        return Ok(0);
    }
    let deleted = sqlx::query!(
        "DELETE FROM suggested_copies WHERE collection_id = $1 AND id = ANY ($2)",
        id,
        &outside,
    )
    .execute(&mut *db)
    .await?
    .rows_affected();
    Ok(i64::try_from(deleted).unwrap_or(i64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn listing(formats: &[&str]) -> serde_json::Value {
        json!({
            "title": "Something",
            "formats": formats
                .iter()
                .map(|name| json!({"name": name, "qty": "1", "descriptions": []}))
                .collect::<Vec<_>>(),
        })
    }

    fn filter(formats: &[&str], folder_ids: &[i64]) -> ImportFilter {
        ImportFilter {
            formats: formats.iter().map(|format| (*format).to_owned()).collect(),
            folder_ids: folder_ids.to_vec(),
        }
    }

    #[test]
    fn an_empty_filter_takes_everything() {
        let all = ImportFilter::default();
        assert!(all.is_empty());
        assert!(all.admits(&listing(&["Vinyl"]), Some(1)));
        assert!(all.admits(&json!({}), None));
    }

    #[test]
    fn formats_match_any_of_an_items_formats_ignoring_case() {
        let cds = filter(&["cd"], &[]);
        assert!(cds.admits(&listing(&["CD"]), Some(1)));
        assert!(cds.admits(&listing(&["Box Set", " CD "]), Some(1)));
        assert!(!cds.admits(&listing(&["Vinyl"]), Some(1)));
        assert!(!cds.admits(&listing(&["CDr"]), Some(1)));
        // No formats listed: not known to be a CD.
        assert!(!cds.admits(&listing(&[]), Some(1)));
        assert!(!cds.admits(&json!({"formats": null}), Some(1)));
        assert!(!cds.admits(&json!({"formats": [{"name": 3}]}), Some(1)));
        let either = filter(&["CD", "SACD"], &[]);
        assert!(either.admits(&listing(&["SACD"]), None));
    }

    #[test]
    fn folders_and_formats_must_both_hold() {
        let cds_in_2 = filter(&["CD"], &[2]);
        assert!(cds_in_2.admits(&listing(&["CD"]), Some(2)));
        assert!(!cds_in_2.admits(&listing(&["CD"]), Some(1)));
        assert!(!cds_in_2.admits(&listing(&["CD"]), None));
        assert!(!cds_in_2.admits(&listing(&["Vinyl"]), Some(2)));
        assert!(filter(&[], &[2, 3]).admits(&listing(&["Vinyl"]), Some(3)));
    }

    #[test]
    fn a_filter_is_tidied_and_checked() {
        let tidied = validate(&filter(&[" CD ", "cd", "Vinyl"], &[3, 2, 3]), &[0, 1, 2, 3]);
        assert_eq!(tidied, Ok(filter(&["CD", "Vinyl"], &[2, 3])));
        assert!(validate(&filter(&[" "], &[]), &[]).is_err());
        assert!(validate(&filter(&[&"x".repeat(101)], &[]), &[]).is_err());
        assert!(validate(&filter(&["C\nD"], &[]), &[]).is_err());
        let many: Vec<String> = (0..51).map(|n| format!("F{n}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(validate(&filter(&many, &[]), &[]).is_err());
        assert!(
            validate(&filter(&[], &[0]), &[0, 1])
                .unwrap_err()
                .contains("All")
        );
        assert!(
            validate(&filter(&[], &[9]), &[0, 1])
                .unwrap_err()
                .contains("folder 9")
        );
    }
}
