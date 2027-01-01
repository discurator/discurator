//! Users: what each one has chosen for themselves, and the admin command
//! line's view of them ([`accounts`], [`find`], [`add`], [`reset_password`],
//! [`set_admin`]).
//!
//! What a User chooses is which form of every name and title they are shown
//! (`users.display_variants`), how they like each list: its page size
//! and the table columns they hide (`users.list_views`, [`ListViews`]), the
//! web app's accent colour (`users.accent`, [`Accent`]), and how it looks and
//! reads: its theme, how it names Users, times, time zone, locales and rows per
//! page, each of which may be unset ([`StoredChoices`]).
//!
//! The list is a [`Preferences`] like a Media library's, checked against
//! the tag registry when it is set, and stored as its entries' canonical
//! strings. It decides `display` on every Text and Artist credit in their
//! responses ([`crate::text::display`]), and how their Release and Copy lists sort
//! by title (`listing`). Empty shows the Original.

use chrono::{DateTime, Utc};
use language_tags::LanguageTag;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;

use crate::{
    auth::{
        password::{self, TEMPORARY_LIFETIME},
        session, username,
    },
    error::ApiError,
    listing::Order,
    managed_users,
    text::{Preference, Preferences},
    token::Plaintext,
};

/// The most entries a display preference list may have. Real lists have a
/// handful; the cap only keeps a list from being absurd.
pub const DISPLAY_VARIANTS_MAX: usize = 20;

/// The most columns one list's table may hide.
pub const HIDDEN_COLUMNS_MAX: usize = 50;

/// The longest column, sort or filter name.
const NAME_MAX: usize = 64;

/// The web app's accent colour (#434). Each one is a set of colour tokens
/// for both themes in the web app's stylesheet; the server only keeps the
/// choice, so it follows the User from device to device.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    /// Safety orange, the default.
    #[default]
    Orange,
    Teal,
    Violet,
}

impl Accent {
    /// The accent as `users.accent` stores it.
    fn as_str(self) -> &'static str {
        match self {
            Accent::Orange => "orange",
            Accent::Teal => "teal",
            Accent::Violet => "violet",
        }
    }

    /// A stored accent; one this version doesn't know is orange.
    fn from_stored(user_id: i64, stored: &str) -> Self {
        match stored {
            "orange" => Accent::Orange,
            "teal" => Accent::Teal,
            "violet" => Accent::Violet,
            unknown => {
                tracing::warn!(user_id, accent = unknown, "ignoring a stored accent");
                Accent::Orange
            }
        }
    }
}

/// The web app's theme (#1154).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Light,
    Dark,
    /// Whichever the device is set to.
    System,
}

impl Theme {
    /// The theme as `users.theme` stores it.
    fn as_str(self) -> &'static str {
        match self {
            Theme::Light => "light",
            Theme::Dark => "dark",
            Theme::System => "system",
        }
    }

    fn parse(stored: &str) -> Option<Self> {
        [Theme::Light, Theme::Dark, Theme::System]
            .into_iter()
            .find(|theme| theme.as_str() == stored)
    }
}

/// How the web app writes a time that can read either way (#1154).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimeDisplay {
    /// How long ago: "3 days ago".
    Relative,
    /// The date and time.
    Absolute,
}

impl TimeDisplay {
    /// The choice as `users.time_display` stores it.
    fn as_str(self) -> &'static str {
        match self {
            TimeDisplay::Relative => "relative",
            TimeDisplay::Absolute => "absolute",
        }
    }

    fn parse(stored: &str) -> Option<Self> {
        [TimeDisplay::Relative, TimeDisplay::Absolute]
            .into_iter()
            .find(|display| display.as_str() == stored)
    }
}

/// How the web app names Users (#1427). One who has no username is named by
/// their full name whichever it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum UserNames {
    /// "Kim Example".
    FullName,
    /// "kim".
    Username,
    /// "Kim Example (kim)".
    Both,
}

impl UserNames {
    /// The choice as `users.user_names` stores it.
    fn as_str(self) -> &'static str {
        match self {
            UserNames::FullName => "full_name",
            UserNames::Username => "username",
            UserNames::Both => "both",
        }
    }

    fn parse(stored: &str) -> Option<Self> {
        [UserNames::FullName, UserNames::Username, UserNames::Both]
            .into_iter()
            .find(|names| names.as_str() == stored)
    }
}

/// The longest time zone name or locale.
const TAG_MAX: usize = 64;

/// The rows per page a User may choose.
const PAGE_SIZES: std::ops::RangeInclusive<i64> = 1..=200;

/// Whether `name` has the form of an IANA time zone name, such as
/// `Europe/Helsinki`, `Etc/GMT+3` or `UTC`. Not whether there is such a zone:
/// a browser's list may be newer than any the server has.
fn is_time_zone(name: &str) -> bool {
    name.len() <= TAG_MAX
        && name.split('/').all(|part| {
            part.starts_with(|c: char| c.is_ascii_alphabetic())
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'-'))
        })
}

/// `input` as a locale a browser formats with, its case made canonical:
/// a well-formed BCP 47 tag that starts with a language (`en-GB`,
/// `fi-u-hc-h23`). The tags browsers refuse are refused here too: those
/// grandfathered or wholly private, an extended language (`zh-yue`, which is
/// `yue`), and a variant or an extension given twice. A language or region
/// nobody has registered passes, and formats as the browser's default.
fn locale(input: &str) -> Option<String> {
    let tag = LanguageTag::parse(input).ok()?;
    let language = tag.primary_language();
    let mut variants: Vec<&str> = tag.variant_subtags().collect();
    let mut extensions: Vec<char> = tag.extension_subtags().map(|(key, _)| key).collect();
    let (all_variants, all_extensions) = (variants.len(), extensions.len());
    variants.sort_unstable();
    variants.dedup();
    extensions.sort_unstable();
    extensions.dedup();
    let formats = input.len() <= TAG_MAX
        && matches!(language.len(), 2 | 3 | 5..=8)
        && language.bytes().all(|b| b.is_ascii_alphabetic())
        && tag.extended_language().is_none()
        && variants.len() == all_variants
        && extensions.len() == all_extensions;
    formats.then(|| tag.into_string())
}

/// How a list shows its items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ListLayout {
    Table,
    Covers,
}

/// A list's filters as the User last set them, in the client's own terms.
/// The server checks only their size: the client reads them back through
/// its own checks, dropping a filter it no longer knows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListFilters {
    /// The version of the shape of `values`: a client that writes another
    /// shape ignores them.
    #[schema(minimum = 1)]
    pub version: u32,
    /// Each filter's value, by its name (lower case letters, digits and
    /// `_`): at most 50 filters, and 8 KiB in all.
    #[schema(value_type = Object)]
    pub values: serde_json::Map<String, serde_json::Value>,
}

/// The most filters one list may remember.
pub const FILTERS_MAX: usize = 50;

/// The most bytes one list's filters may take, as JSON.
pub const FILTERS_BYTES_MAX: usize = 8 * 1024;

/// How a User likes one list.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListView {
    /// Items per page, in its table and its cover view alike: 1 to 200.
    /// Left out, the list's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 1, maximum = 200, nullable = false)]
    pub page_size: Option<i64>,
    /// The columns its table hides, by the client's column ids (lower case
    /// letters, digits and `_`), at most 50. Left out, the list's own; empty,
    /// none: every column shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub hidden_columns: Option<Vec<String>>,
    /// What it sorts by, by the list's own sort name (lower case letters,
    /// digits and `_`). Left out, the list's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub sort: Option<String>,
    /// Which way it sorts. Left out, the sort's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub order: Option<Order>,
    /// A table or covers, for a list that has both. Left out, the table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub view: Option<ListLayout>,
    /// Its filters, the search left out. Left out, none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub filters: Option<ListFilters>,
}

/// Whether `id` is a client's name for a column, a sort or a filter.
fn is_name(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= NAME_MAX
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl ListView {
    /// `BadRequest` naming what is wrong; the columns deduplicated.
    fn check(&mut self, list: &str) -> Result<(), ApiError> {
        if let Some(size) = self.page_size
            && !PAGE_SIZES.contains(&size)
        {
            return Err(ApiError::BadRequest(format!(
                "list_views.{list}.page_size must be 1 to 200"
            )));
        }
        if let Some(columns) = self.hidden_columns.take() {
            let mut seen = Vec::new();
            for column in columns {
                if !is_name(&column) {
                    return Err(ApiError::BadRequest(format!(
                        "list_views.{list}.hidden_columns has {column:?}, which isn't a column id"
                    )));
                }
                if !seen.contains(&column) {
                    seen.push(column);
                }
            }
            if seen.len() > HIDDEN_COLUMNS_MAX {
                return Err(ApiError::BadRequest(format!(
                    "list_views.{list}.hidden_columns has more than {HIDDEN_COLUMNS_MAX} columns"
                )));
            }
            self.hidden_columns = Some(seen);
        }
        if let Some(sort) = &self.sort
            && !is_name(sort)
        {
            return Err(ApiError::BadRequest(format!(
                "list_views.{list}.sort is {sort:?}, which isn't a sort name"
            )));
        }
        if let Some(filters) = &self.filters {
            if filters.version == 0 {
                return Err(ApiError::BadRequest(format!(
                    "list_views.{list}.filters.version must be 1 or more"
                )));
            }
            if let Some(name) = filters.values.keys().find(|name| !is_name(name)) {
                return Err(ApiError::BadRequest(format!(
                    "list_views.{list}.filters has {name:?}, which isn't a filter name"
                )));
            }
            if filters.values.len() > FILTERS_MAX {
                return Err(ApiError::BadRequest(format!(
                    "list_views.{list}.filters has more than {FILTERS_MAX} filters"
                )));
            }
            let bytes = serde_json::to_vec(&filters.values).map_or(usize::MAX, |json| json.len());
            if bytes > FILTERS_BYTES_MAX {
                return Err(ApiError::BadRequest(format!(
                    "list_views.{list}.filters take more than {FILTERS_BYTES_MAX} bytes"
                )));
            }
        }
        Ok(())
    }

    /// The fields `update` gives, changed: `null` clears one.
    fn apply(&mut self, update: ListViewUpdate) {
        if let Some(page_size) = update.page_size {
            self.page_size = page_size;
        }
        if let Some(hidden) = update.hidden_columns {
            self.hidden_columns = hidden;
        }
        if let Some(sort) = update.sort {
            self.sort = sort;
        }
        if let Some(order) = update.order {
            self.order = order;
        }
        if let Some(view) = update.view {
            self.view = view;
        }
        if let Some(filters) = update.filters {
            self.filters = filters;
        }
    }

    /// A stored view, keeping each field that still reads and dropping the
    /// rest, so one stale field doesn't lose the others.
    fn from_stored(user_id: i64, list: &str, value: serde_json::Value) -> Self {
        let serde_json::Value::Object(fields) = value else {
            tracing::warn!(
                user_id,
                list,
                "ignoring a stored list view that isn't an object"
            );
            return Self::default();
        };
        let mut kept = serde_json::Map::new();
        for (name, value) in fields {
            let one =
                serde_json::Value::Object([(name.clone(), value.clone())].into_iter().collect());
            match serde_json::from_value::<Self>(one) {
                Ok(_) => {
                    kept.insert(name, value);
                }
                Err(error) => {
                    tracing::warn!(user_id, list, field = name, %error, "ignoring a stored list view field");
                }
            }
        }
        serde_json::from_value(serde_json::Value::Object(kept)).unwrap_or_default()
    }
}

/// `Some(None)` for `null`, so a field given as `null` can be told from one
/// left out.
fn nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Changes to how a User likes one list. A field left out stays as it is;
/// `null` puts it back as the list has it.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListViewUpdate {
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<i64>, minimum = 1, maximum = 200)]
    pub page_size: Option<Option<i64>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<Vec<String>>)]
    pub hidden_columns: Option<Option<Vec<String>>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub sort: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<Order>)]
    pub order: Option<Option<Order>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListLayout>)]
    pub view: Option<Option<ListLayout>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListFilters>)]
    pub filters: Option<Option<ListFilters>>,
}

/// How a User likes each list. A list left out is as it comes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListViews {
    /// Browse › Copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub copies: Option<ListView>,
    /// Browse › Releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub releases: Option<ListView>,
    /// Browse › Artists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub artists: Option<ListView>,
    /// A Location's Copies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub locations: Option<ListView>,
    /// Jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub jobs: Option<ListView>,
    /// Jobs › Bulk jobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub bulk_jobs: Option<ListView>,
    /// Jobs › Transfers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub transfers: Option<ListView>,
    /// A Media library's Holdings, the same for every library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub holdings: Option<ListView>,
    /// Settings › Users.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub users: Option<ListView>,
    /// Settings › User groups.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub user_groups: Option<ListView>,
    /// Recent Changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub recent_changes: Option<ListView>,
    /// A Collection's Suggested Copies, the same for every Collection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub suggested_copies: Option<ListView>,
    /// Suggested links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub suggested_links: Option<ListView>,
    /// A Media library's Found albums, the same for every library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub found_albums: Option<ListView>,
}

/// Changes to how a User likes each list: a list left out stays as it is,
/// and `null` puts it back as it comes.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ListViewsUpdate {
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub copies: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub releases: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub artists: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub locations: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub jobs: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub bulk_jobs: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub transfers: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub holdings: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub users: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub user_groups: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub recent_changes: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub suggested_copies: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub suggested_links: Option<Option<ListViewUpdate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ListViewUpdate>)]
    pub found_albums: Option<Option<ListViewUpdate>>,
}

impl ListViews {
    fn lists(&mut self) -> [(&'static str, &mut Option<ListView>); 14] {
        [
            ("copies", &mut self.copies),
            ("releases", &mut self.releases),
            ("artists", &mut self.artists),
            ("locations", &mut self.locations),
            ("jobs", &mut self.jobs),
            ("bulk_jobs", &mut self.bulk_jobs),
            ("transfers", &mut self.transfers),
            ("holdings", &mut self.holdings),
            ("users", &mut self.users),
            ("user_groups", &mut self.user_groups),
            ("recent_changes", &mut self.recent_changes),
            ("suggested_copies", &mut self.suggested_copies),
            ("suggested_links", &mut self.suggested_links),
            ("found_albums", &mut self.found_albums),
        ]
    }

    /// `update` applied, each changed list checked.
    fn apply(&mut self, update: ListViewsUpdate) -> Result<(), ApiError> {
        let ListViewsUpdate {
            copies,
            releases,
            artists,
            locations,
            jobs,
            bulk_jobs,
            transfers,
            holdings,
            users,
            user_groups,
            recent_changes,
            suggested_copies,
            suggested_links,
            found_albums,
        } = update;
        for ((list, view), change) in self.lists().into_iter().zip([
            copies,
            releases,
            artists,
            locations,
            jobs,
            bulk_jobs,
            transfers,
            holdings,
            users,
            user_groups,
            recent_changes,
            suggested_copies,
            suggested_links,
            found_albums,
        ]) {
            match change {
                None => {}
                Some(None) => *view = None,
                Some(Some(change)) => {
                    let mut changed = view.clone().unwrap_or_default();
                    changed.apply(change);
                    changed.check(list)?;
                    *view = Some(changed);
                }
            }
        }
        Ok(())
    }

    /// The stored views, each list and field that still reads kept.
    fn from_stored(user_id: i64, value: serde_json::Value) -> Self {
        let serde_json::Value::Object(lists) = value else {
            tracing::warn!(user_id, "ignoring stored list views that aren't an object");
            return Self::default();
        };
        let mut views = Self::default();
        for (list, view) in views.lists() {
            if let Some(value) = lists.get(list) {
                *view = Some(ListView::from_stored(user_id, list, value.clone()));
            }
        }
        if let Some(unknown) = lists.keys().find(|list| {
            ![
                "copies",
                "releases",
                "artists",
                "locations",
                "jobs",
                "bulk_jobs",
                "transfers",
                "holdings",
                "users",
                "user_groups",
                "recent_changes",
                "suggested_copies",
                "suggested_links",
                "found_albums",
            ]
            .contains(&list.as_str())
        }) {
            tracing::warn!(
                user_id,
                list = unknown,
                "ignoring a stored list view of no list"
            );
        }
        views
    }
}

/// What a User has chosen for themselves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct UserPreferences {
    /// Which form of every name and title this User is shown, and which
    /// their lists sort titles by: the Variant matching the earliest entry
    /// that any of the Text's Variants match, else the Original. Entries
    /// are language tags, ranges such as `*-Latn` (any language in Latin
    /// script), or `original`, which stops the search. Empty, the Original.
    #[schema(example = json!(["ja-Latn", "*-Latn"]))]
    pub display_variants: Preferences,
    /// How they like each list: its page size, its table's hidden columns,
    /// its sort, its view and its filters.
    pub list_views: ListViews,
    /// The web app's accent colour.
    pub accent: Accent,
    /// The web app's theme. Left out, they haven't chosen: the web app's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub theme: Option<Theme>,
    /// How the web app writes times. Left out, they haven't chosen: the web
    /// app's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub time_display: Option<TimeDisplay>,
    /// How the web app names Users: by full name, username or both. Left
    /// out, they haven't chosen: the web app's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false)]
    pub user_names: Option<UserNames>,
    /// The time zone times are shown in, an IANA name. Left out, they
    /// haven't chosen: the browser's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "Europe/Helsinki")]
    pub time_zone: Option<String>,
    /// The locale numbers and dates are written in, a BCP 47 language tag.
    /// Left out, they haven't chosen: the browser's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "en-GB")]
    pub format_locale: Option<String>,
    /// The locale times of day are written in, a BCP 47 language tag. Left
    /// out, they haven't chosen: the browser's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(nullable = false, example = "fi")]
    pub time_locale: Option<String>,
    /// Rows per page, 1 to 200, in a list whose own `page_size` isn't set
    /// (`list_views`). Left out, they haven't chosen: the list's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(minimum = 1, maximum = 200, nullable = false)]
    pub page_size: Option<i64>,
}

/// Changes to a User's preferences. A field left out stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"display_variants": ["ja-Latn", "original"]}))]
pub struct UserPreferencesUpdate {
    /// The new display preference list, in order; at most 20 entries, each
    /// a valid language tag or range, none twice, nothing after `original`.
    /// `[]` shows the Original.
    #[serde(default)]
    #[schema(nullable = false)]
    pub display_variants: Option<Preferences>,
    /// Lists whose view changes, field by field: a field given replaces
    /// that field, `null` puts a field or a whole list back as it comes,
    /// and the rest stays.
    #[serde(default)]
    #[schema(nullable = false)]
    pub list_views: Option<ListViewsUpdate>,
    /// The new accent colour.
    #[serde(default)]
    #[schema(nullable = false)]
    pub accent: Option<Accent>,
    /// The new theme; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<Theme>)]
    pub theme: Option<Option<Theme>>,
    /// How times are written from now on; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<TimeDisplay>)]
    pub time_display: Option<Option<TimeDisplay>>,
    /// How Users are named from now on; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<UserNames>)]
    pub user_names: Option<Option<UserNames>>,
    /// The new time zone, an IANA name such as `Europe/Helsinki`; `null`
    /// clears it. Only its form is checked, not whether there is such a zone.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>, max_length = 64)]
    pub time_zone: Option<Option<String>>,
    /// The new locale for numbers and dates, a well-formed BCP 47 language
    /// tag such as `en-GB`; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>, max_length = 64)]
    pub format_locale: Option<Option<String>>,
    /// The new locale for times of day, a well-formed BCP 47 language tag;
    /// `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>, max_length = 64)]
    pub time_locale: Option<Option<String>>,
    /// The new rows per page; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<i64>, minimum = 1, maximum = 200)]
    pub page_size: Option<Option<i64>>,
}

/// The preferences that may be unset, as their `users` columns store them.
#[derive(Debug, Clone, Default)]
pub(crate) struct StoredChoices {
    pub theme: Option<String>,
    pub time_display: Option<String>,
    pub user_names: Option<String>,
    pub time_zone: Option<String>,
    pub format_locale: Option<String>,
    pub time_locale: Option<String>,
    pub page_size: Option<i64>,
}

impl StoredChoices {
    /// The choices `update` gives, changed: `null` clears one. `BadRequest`
    /// naming the field of one that isn't well formed. A stored value this
    /// version doesn't know stays, unless `update` replaces it.
    fn apply(&mut self, update: &UserPreferencesUpdate) -> Result<(), ApiError> {
        if let Some(theme) = update.theme {
            self.theme = theme.map(|theme| theme.as_str().to_owned());
        }
        if let Some(display) = update.time_display {
            self.time_display = display.map(|display| display.as_str().to_owned());
        }
        if let Some(names) = update.user_names {
            self.user_names = names.map(|names| names.as_str().to_owned());
        }
        if let Some(zone) = &update.time_zone {
            if let Some(zone) = zone
                && !is_time_zone(zone)
            {
                return Err(ApiError::BadRequest(format!(
                    "time_zone is {zone:?}, which isn't an IANA time zone name such as Europe/Helsinki"
                )));
            }
            self.time_zone.clone_from(zone);
        }
        for (field, change, stored) in [
            (
                "format_locale",
                &update.format_locale,
                &mut self.format_locale,
            ),
            ("time_locale", &update.time_locale, &mut self.time_locale),
        ] {
            match change {
                None => {}
                Some(None) => *stored = None,
                Some(Some(input)) => {
                    *stored = Some(locale(input).ok_or_else(|| {
                        ApiError::BadRequest(format!(
                            "{field} is {input:?}, which isn't a language tag such as en-GB"
                        ))
                    })?);
                }
            }
        }
        if let Some(size) = update.page_size {
            if size.is_some_and(|size| !PAGE_SIZES.contains(&size)) {
                return Err(ApiError::BadRequest(
                    "page_size must be 1 to 200".to_owned(),
                ));
            }
            self.page_size = size;
        }
        Ok(())
    }
}

/// A stored choice as `read` understands it; one it doesn't is unset.
fn choice<S: std::fmt::Debug, T>(
    user_id: i64,
    field: &str,
    stored: Option<S>,
    read: impl FnOnce(&S) -> Option<T>,
) -> Option<T> {
    let stored = stored?;
    let known = read(&stored);
    if known.is_none() {
        tracing::warn!(user_id, field, ?stored, "ignoring a stored preference");
    }
    known
}

/// A User's stored preferences as they see them. Display preference entries
/// that the tag registry no longer accepts (after an upgrade of it), and
/// list views that no longer read, are left out with a warning rather than
/// locking the User out of every request; an accent no longer offered is
/// orange, and one of the `choices` this version doesn't know is unset.
pub(crate) fn stored(
    user_id: i64,
    entries: &[String],
    list_views: serde_json::Value,
    accent: &str,
    choices: StoredChoices,
) -> UserPreferences {
    let mut kept: Vec<Preference> = Vec::new();
    for entry in entries {
        match Preference::parse(entry) {
            Ok(preference) if !kept.contains(&preference) => {
                let original = preference == Preference::Original;
                kept.push(preference);
                if original {
                    break;
                }
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(user_id, %error, "ignoring a stored display preference");
            }
        }
    }
    let list_views = ListViews::from_stored(user_id, list_views);
    UserPreferences {
        display_variants: Preferences::new(kept).expect("unique, and nothing after `original`"),
        list_views,
        accent: Accent::from_stored(user_id, accent),
        theme: choice(user_id, "theme", choices.theme, |s| Theme::parse(s)),
        time_display: choice(user_id, "time_display", choices.time_display, |s| {
            TimeDisplay::parse(s)
        }),
        user_names: choice(user_id, "user_names", choices.user_names, |s| {
            UserNames::parse(s)
        }),
        time_zone: choice(user_id, "time_zone", choices.time_zone, |s| {
            is_time_zone(s).then(|| s.clone())
        }),
        format_locale: choice(user_id, "format_locale", choices.format_locale, |s| {
            locale(s)
        }),
        time_locale: choice(user_id, "time_locale", choices.time_locale, |s| locale(s)),
        page_size: choice(user_id, "page_size", choices.page_size, |size| {
            PAGE_SIZES.contains(size).then_some(*size)
        }),
    }
}

/// Apply `update` to User `user_id`'s preferences and return them.
/// `BadRequest` for a list that is too long, a list view out of range, or a
/// time zone, locale or page size that isn't one. They change field by field,
/// under the User's row lock, so two saves of different fields (from two
/// tabs, say) both stick.
pub async fn update(
    db: &PgPool,
    user_id: i64,
    update: UserPreferencesUpdate,
) -> Result<UserPreferences, ApiError> {
    let display_variants = update.display_variants.as_ref().map(entries);
    if let Some(entries) = &display_variants
        && entries.len() > DISPLAY_VARIANTS_MAX
    {
        return Err(ApiError::BadRequest(format!(
            "a display preference list has at most {DISPLAY_VARIANTS_MAX} entries"
        )));
    }
    let mut tx = db.begin().await?;
    let row = sqlx::query!(
        "SELECT list_views, theme, time_display, user_names, time_zone, format_locale, \
         time_locale, page_size FROM users WHERE id = $1 FOR UPDATE",
        user_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let mut choices = StoredChoices {
        theme: row.theme,
        time_display: row.time_display,
        user_names: row.user_names,
        time_zone: row.time_zone,
        format_locale: row.format_locale,
        time_locale: row.time_locale,
        page_size: row.page_size,
    };
    choices.apply(&update)?;
    let list_views = match update.list_views {
        Some(change) => {
            let mut views = ListViews::from_stored(user_id, row.list_views);
            views.apply(change)?;
            Some(serde_json::to_value(&views).map_err(|e| ApiError::Internal(e.into()))?)
        }
        None => None,
    };
    let row = sqlx::query!(
        "UPDATE users SET display_variants = coalesce($2, display_variants), \
         list_views = coalesce($3, list_views), accent = coalesce($4, accent), \
         theme = $5, time_display = $6, time_zone = $7, format_locale = $8, time_locale = $9, \
         page_size = $10, user_names = $11 \
         WHERE id = $1 RETURNING display_variants, list_views, accent",
        user_id,
        display_variants.as_deref(),
        list_views,
        update.accent.map(Accent::as_str),
        choices.theme.as_deref(),
        choices.time_display.as_deref(),
        choices.time_zone.as_deref(),
        choices.format_locale.as_deref(),
        choices.time_locale.as_deref(),
        choices.page_size,
        choices.user_names.as_deref(),
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    tx.commit().await?;
    Ok(stored(
        user_id,
        &row.display_variants,
        row.list_views,
        &row.accent,
        choices,
    ))
}

/// A User as an Administrator sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub username: Option<String>,
    pub email: Option<String>,
    /// They have an identity at the provider.
    pub identity_provider: bool,
    /// When their password stops working, if it is a Temporary one.
    pub password_expires_at: Option<DateTime<Utc>>,
    /// Their password takes a code from an authenticator app too.
    pub two_factor: bool,
    /// The command line made them an Administrator (`users promote`).
    pub admin_from_command_line: bool,
    /// The provider's admin group held them when they last signed in.
    pub admin_from_group: bool,
    pub created_at: DateTime<Utc>,
    /// `None` until someone who was added has signed in.
    pub last_sign_in_at: Option<DateTime<Utc>>,
    /// When they were disabled, if they are.
    pub disabled_at: Option<DateTime<Utc>>,
}

impl Account {
    /// Whether they are an Administrator: either source says so.
    pub fn is_admin(&self) -> bool {
        self.admin_from_command_line || self.admin_from_group
    }
}

/// Every User, by id.
pub async fn accounts(db: &PgPool) -> Result<Vec<Account>, sqlx::Error> {
    sqlx::query_as!(
        Account,
        r#"
        SELECT id, name, username, email, issuer IS NOT NULL AS "identity_provider!",
               password_expires_at, two_factor_secret IS NOT NULL AS "two_factor!",
               admin_from_command_line, admin_from_group, created_at,
               last_sign_in_at, disabled_at
        FROM users ORDER BY id
        "#
    )
    .fetch_all(db)
    .await
}

/// Why [`find`] found nobody.
#[derive(Debug, thiserror::Error)]
pub enum FindError {
    #[error("there is no User {0}")]
    NotFound(String),
    #[error(
        "{count} Users have the username or email address {who} (ids {ids}): name one by its id",
        count = .ids.len(),
        ids = .ids.iter().map(ToString::to_string).collect::<Vec<_>>().join(", "),
    )]
    Ambiguous { who: String, ids: Vec<i64> },
    #[error(transparent)]
    Database(#[from] sqlx::Error),
}

/// The User `who` names: their id, or else their username or email address,
/// ignoring case. A username is never only digits, so it can't be taken for
/// an id. Two Users can share an email address, so one that names several is
/// an error.
pub async fn find(db: &PgPool, who: &str) -> Result<Account, FindError> {
    let who = who.trim();
    let id = who.parse::<i64>().ok();
    let mut found = sqlx::query_as!(
        Account,
        r#"
        SELECT id, name, username, email, issuer IS NOT NULL AS "identity_provider!",
               password_expires_at, two_factor_secret IS NOT NULL AS "two_factor!",
               admin_from_command_line, admin_from_group, created_at,
               last_sign_in_at, disabled_at
        FROM users
        WHERE CASE WHEN $1::bigint IS NOT NULL THEN id = $1
                   ELSE lower(username) = lower($2) OR lower(email) = lower($2) END
        ORDER BY id
        "#,
        id,
        who,
    )
    .fetch_all(db)
    .await?;
    match found.len() {
        0 => Err(FindError::NotFound(who.to_owned())),
        1 => Ok(found.remove(0)),
        _ => Err(FindError::Ambiguous {
            who: who.to_owned(),
            ids: found.iter().map(|account| account.id).collect(),
        }),
    }
}

/// The longest name a User is given.
pub const NAME_MAX_CHARS: usize = 200;

/// Someone to add, who will sign in with a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewUser {
    username: String,
    name: String,
    email: Option<String>,
}

impl NewUser {
    /// Check what they were given: `BadRequest` saying what is wrong.
    pub fn check(username: &str, name: &str, email: Option<&str>) -> Result<Self, ApiError> {
        Ok(Self {
            username: username::checked(username)?,
            name: checked_name(name)?,
            email: email.map(checked_email).transpose()?.flatten(),
        })
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }
}

/// `name`, trimmed, if a User can be called it.
pub fn checked_name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > NAME_MAX_CHARS || name.contains(char::is_control) {
        return Err(ApiError::BadRequest(format!(
            "a User's name has 1 to {NAME_MAX_CHARS} characters, on one line"
        )));
    }
    Ok(name.to_owned())
}

/// `email`, trimmed, if it looks like an email address; `None` for an empty
/// one. The server sends no email, so nothing checks that it works.
pub fn checked_email(email: &str) -> Result<Option<String>, ApiError> {
    let email = email.trim();
    if email.is_empty() {
        return Ok(None);
    }
    let looks_right = email.len() <= 254
        && !email.contains(|c: char| c.is_control() || c.is_whitespace())
        && email
            .split_once('@')
            .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty());
    if looks_right {
        Ok(Some(email.to_owned()))
    } else {
        Err(ApiError::BadRequest(
            "that isn't an email address".to_owned(),
        ))
    }
}

/// `Conflict` when `error` is that another User has the username.
fn username_taken(error: sqlx::Error, username: &str) -> ApiError {
    match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("users_username") => {
            ApiError::Conflict(format!(
                "another User already has the username \"{username}\""
            ))
        }
        _ => error.into(),
    }
}

/// Add a User, made an Administrator if `is_admin`. Returns their id and the
/// Temporary password they sign in with first.
pub async fn add(db: &PgPool, new: &NewUser, is_admin: bool) -> Result<(i64, Plaintext), ApiError> {
    let (temporary, hash) = password::temporary().await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO users (username, name, email, admin_from_command_line, password_hash,
                           password_set_at, password_expires_at)
        VALUES ($1, $2, $3, $4, $5, clock_timestamp(), now() + make_interval(secs => $6))
        RETURNING id
        "#,
        new.username,
        new.name,
        new.email,
        is_admin,
        hash,
        TEMPORARY_LIFETIME.as_secs_f64(),
    )
    .fetch_one(db)
    .await
    .map_err(|error| username_taken(error, &new.username))?;
    Ok((id, temporary))
}

/// Give User `id` a new Temporary password in place of the one they have,
/// which ends their sessions but not their tokens. Someone who only signs in
/// through the identity provider has no username yet, so they are given
/// `username` with it, and stay signed in. Returns their username and the
/// Temporary password.
pub async fn reset_password(
    db: &PgPool,
    id: i64,
    username: Option<&str>,
) -> Result<(String, Plaintext), ApiError> {
    let given = username.map(username::checked).transpose()?;
    let (temporary, hash) = password::temporary().await?;
    let mut tx = db.begin().await?;
    let had = sqlx::query_scalar!(
        "SELECT username FROM users WHERE id = $1 FOR NO KEY UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let username = match (&had, given) {
        (Some(had), Some(given)) if !had.eq_ignore_ascii_case(&given) => {
            return Err(ApiError::Conflict(format!(
                "they already have the username \"{had}\""
            )));
        }
        (Some(had), _) => had.clone(),
        (None, Some(given)) => given,
        (None, None) => {
            return Err(ApiError::BadRequest(
                "they have no username yet: give one with the password".to_owned(),
            ));
        }
    };
    sqlx::query!(
        r#"
        UPDATE users SET username = $2, password_hash = $3, password_set_at = clock_timestamp(),
                         password_expires_at = now() + make_interval(secs => $4)
        WHERE id = $1
        "#,
        id,
        username,
        hash,
        TEMPORARY_LIFETIME.as_secs_f64(),
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| username_taken(error, &username))?;
    if had.is_some() {
        session::end_all(&mut tx, id, None).await?;
    }
    tx.commit().await?;
    Ok((username, temporary))
}

/// The Administrators who can sign in with what is turned on, by id: those who
/// aren't disabled and have a password, when `passwords`, that isn't a
/// Temporary one that has expired, or an identity at the provider whose issuer
/// is `issuer`.
pub async fn admins_who_can_sign_in(
    db: &mut PgConnection,
    passwords: bool,
    issuer: Option<&str>,
) -> Result<Vec<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"
        SELECT id FROM users
        WHERE is_admin AND disabled_at IS NULL
          AND (issuer = $2
               OR ($1 AND password_hash IS NOT NULL
                   AND (password_expires_at IS NULL OR password_expires_at > now())))
        ORDER BY id
        "#,
        passwords,
        issuer,
    )
    .fetch_all(db)
    .await
}

/// Where a User's Administrator comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdminSources {
    /// The command line (`users promote`).
    pub command_line: bool,
    /// The provider's admin group, at their last sign-in.
    pub group: bool,
}

/// Make User `id` an Administrator from the command line, or not. The provider's
/// admin group is left as it is: a User it holds stays an Administrator.
/// Returns both sources as they were before, or `None` if there is no such
/// User.
pub async fn set_admin(
    db: &PgPool,
    id: i64,
    is_admin: bool,
) -> Result<Option<AdminSources>, sqlx::Error> {
    let mut tx = db.begin().await?;
    // So that a request that counts the Administrators meanwhile counts this.
    managed_users::lock_admins(&mut tx).await?;
    let before = sqlx::query_as!(
        AdminSources,
        r#"
        UPDATE users SET admin_from_command_line = $2
        FROM (
            SELECT id, admin_from_command_line, admin_from_group
            FROM users WHERE id = $1 FOR NO KEY UPDATE
        ) AS before
        WHERE users.id = before.id
        RETURNING before.admin_from_command_line AS command_line,
                  before.admin_from_group AS "group"
        "#,
        id,
        is_admin,
    )
    .fetch_optional(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(before)
}

/// Forget every Administrator the provider's admin group made, for when no
/// admin group is set: then only the command line makes Administrators. Returns
/// how many Users the group had made one.
pub async fn forget_admins_from_group(db: &PgPool) -> Result<u64, sqlx::Error> {
    let done = sqlx::query!("UPDATE users SET admin_from_group = false WHERE admin_from_group")
        .execute(db)
        .await?;
    Ok(done.rows_affected())
}

/// An Administrator, as every User may see them: who to ask about what only an
/// Administrator may do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Admin {
    pub id: i64,
    #[schema(example = "Alex Example")]
    pub name: String,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password.
    #[schema(example = "alex")]
    pub username: Option<String>,
}

/// Every Administrator who isn't disabled, by name.
pub async fn admins(db: &PgPool) -> Result<Vec<Admin>, sqlx::Error> {
    sqlx::query_as!(
        Admin,
        "SELECT id, name, username FROM users WHERE is_admin AND disabled_at IS NULL \
         ORDER BY lower(name), id"
    )
    .fetch_all(db)
    .await
}

/// Every User, by name, as other Users may see them: to grant one access
/// to a Collection (#83). A User exists once they have signed in through the
/// identity provider, or have been added.
pub async fn everyone(db: &PgPool) -> Result<Vec<crate::collections::UserSummary>, sqlx::Error> {
    sqlx::query_as!(
        crate::collections::UserSummary,
        "SELECT id, name, username FROM users ORDER BY lower(name), id"
    )
    .fetch_all(db)
    .await
}

fn entries(preferences: &Preferences) -> Vec<String> {
    preferences
        .entries()
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|&entry| entry.to_owned()).collect()
    }

    #[test]
    fn stored_lists_skip_what_no_longer_parses() {
        let preferences = stored(
            1,
            &strings(&["ja-Latn", "*-Latin", "*-Latn"]),
            serde_json::json!({}),
            "orange",
            StoredChoices::default(),
        );
        assert_eq!(
            preferences.display_variants,
            Preferences::parse(&["ja-Latn", "*-Latn"]).unwrap()
        );
        // Canonicalising may make two entries one, and nothing follows
        // `original`.
        let preferences = stored(
            1,
            &strings(&["en", "en-Latn", "original", "ja"]),
            serde_json::json!({}),
            "orange",
            StoredChoices::default(),
        );
        assert_eq!(
            preferences.display_variants,
            Preferences::parse(&["en", "original"]).unwrap()
        );
    }

    #[test]
    fn preferences_serialise_as_their_entries() {
        let preferences = UserPreferences {
            display_variants: Preferences::parse(&["JA-latn", "*-Latn"]).unwrap(),
            list_views: ListViews::default(),
            accent: Accent::Teal,
            ..UserPreferences::default()
        };
        assert_eq!(
            serde_json::to_value(&preferences).unwrap(),
            serde_json::json!({
                "display_variants": ["ja-Latn", "*-Latn"],
                "list_views": {},
                "accent": "teal",
            })
        );
    }

    #[test]
    fn stored_accents_no_longer_offered_are_orange() {
        assert_eq!(
            stored(
                1,
                &[],
                serde_json::json!({}),
                "violet",
                StoredChoices::default()
            )
            .accent,
            Accent::Violet
        );
        assert_eq!(
            stored(
                1,
                &[],
                serde_json::json!({}),
                "lime",
                StoredChoices::default()
            )
            .accent,
            Accent::Orange
        );
        for accent in [Accent::Orange, Accent::Teal, Accent::Violet] {
            assert_eq!(Accent::from_stored(1, accent.as_str()), accent);
            assert_eq!(
                serde_json::to_value(accent).unwrap(),
                serde_json::json!(accent.as_str())
            );
        }
    }

    #[test]
    fn time_zones_have_the_form_of_an_iana_name() {
        for good in [
            "UTC",
            "Europe/Helsinki",
            "America/Argentina/Buenos_Aires",
            "America/Port-au-Prince",
            "Etc/GMT+3",
            "EST5EDT",
        ] {
            assert!(is_time_zone(good), "{good}");
        }
        for bad in [
            "",
            "/",
            "Europe/",
            "/Helsinki",
            "+02:00",
            "Europe//Helsinki",
        ] {
            assert!(!is_time_zone(bad), "{bad}");
        }
        assert!(!is_time_zone(&"a".repeat(TAG_MAX + 1)));
    }

    #[test]
    fn locales_are_the_tags_browsers_format_with() {
        for (input, canonical) in [
            ("en", "en"),
            ("EN-gb", "en-GB"),
            ("zh-hant-tw", "zh-Hant-TW"),
            ("yue", "yue"),
            ("es-419", "es-419"),
            ("fi-u-hc-h23", "fi-u-hc-h23"),
        ] {
            assert_eq!(locale(input).as_deref(), Some(canonical), "{input}");
        }
        for bad in [
            "",
            "e",
            "en_GB",
            "en-",
            "english please",
            "i-klingon",
            "x-mine",
            "zh-yue",
            "sl-rozaj-rozaj",
            "en-u-hc-h23-u-ca-gregory",
        ] {
            assert_eq!(locale(bad), None, "{bad}");
        }
    }

    #[test]
    fn stored_list_views_that_no_longer_read_are_dropped() {
        let views = serde_json::json!({"copies": {
            "page_size": 100,
            "hidden_columns": ["sleeve"],
            "sort": "artist",
            "order": "desc",
            "view": "covers",
            "filters": {"version": 1, "values": {"genre": ["Jazz"]}},
        }});
        let preferences = stored(1, &[], views.clone(), "orange", StoredChoices::default());
        assert_eq!(
            serde_json::to_value(&preferences.list_views).unwrap(),
            views
        );
        // Field by field: a stale field doesn't lose the others, and an
        // unknown list or field is left out.
        let preferences = stored(
            1,
            &[],
            serde_json::json!({
                "copies": {"page_size": "lots", "hidden_columns": ["sleeve"], "view": "grid", "colour": 1},
                "browse": {"page_size": 50},
                "jobs": 7,
            }),
            "orange",
            StoredChoices::default(),
        );
        assert_eq!(
            serde_json::to_value(&preferences.list_views).unwrap(),
            serde_json::json!({"copies": {"hidden_columns": ["sleeve"]}, "jobs": {}})
        );
        let preferences = stored(
            1,
            &[],
            serde_json::json!([]),
            "orange",
            StoredChoices::default(),
        );
        assert_eq!(preferences.list_views, ListViews::default());
    }

    #[test]
    fn list_views_are_checked() {
        let mut view = ListView {
            page_size: Some(100),
            hidden_columns: Some(strings(&["sleeve", "rip", "sleeve"])),
            sort: Some("media_condition".into()),
            ..ListView::default()
        };
        view.check("copies").unwrap();
        assert_eq!(view.hidden_columns, Some(strings(&["sleeve", "rip"])));
        let filters = |values: serde_json::Value| {
            Some(ListFilters {
                version: 1,
                values: serde_json::from_value(values).unwrap(),
            })
        };
        for view in [
            ListView {
                page_size: Some(0),
                ..ListView::default()
            },
            ListView {
                page_size: Some(201),
                ..ListView::default()
            },
            ListView {
                hidden_columns: Some(strings(&["Sleeve"])),
                ..ListView::default()
            },
            ListView {
                hidden_columns: Some(strings(&[""])),
                ..ListView::default()
            },
            ListView {
                hidden_columns: Some((0..=HIDDEN_COLUMNS_MAX).map(|i| format!("c{i}")).collect()),
                ..ListView::default()
            },
            ListView {
                sort: Some("Title".into()),
                ..ListView::default()
            },
            ListView {
                filters: Some(ListFilters {
                    version: 0,
                    values: serde_json::Map::new(),
                }),
                ..ListView::default()
            },
            ListView {
                filters: filters(serde_json::json!({"Genre": ["Jazz"]})),
                ..ListView::default()
            },
            ListView {
                filters: filters(serde_json::Value::Object(
                    (0..=FILTERS_MAX)
                        .map(|i| (format!("f{i}"), true.into()))
                        .collect(),
                )),
                ..ListView::default()
            },
            ListView {
                filters: filters(serde_json::json!({"genre": ["x".repeat(FILTERS_BYTES_MAX)]})),
                ..ListView::default()
            },
        ] {
            let mut view = view;
            assert!(view.check("copies").is_err(), "{view:?}");
        }
    }

    #[test]
    fn list_views_change_field_by_field() {
        let mut views = ListViews::default();
        let change =
            |json: serde_json::Value| -> ListViewsUpdate { serde_json::from_value(json).unwrap() };
        views
            .apply(change(
                serde_json::json!({"copies": {"page_size": 100, "hidden_columns": ["year"]}}),
            ))
            .unwrap();
        // A field left out stays; one given replaces it.
        views
            .apply(change(
                serde_json::json!({"copies": {"sort": "artist", "order": "desc"}}),
            ))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&views).unwrap(),
            serde_json::json!({"copies": {"page_size": 100, "hidden_columns": ["year"], "sort": "artist", "order": "desc"}})
        );
        // An empty list of hidden columns is kept: every column shows, rather
        // than the list's own (#1140).
        views
            .apply(change(
                serde_json::json!({"copies": {"hidden_columns": []}}),
            ))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&views).unwrap(),
            serde_json::json!({"copies": {"page_size": 100, "hidden_columns": [], "sort": "artist", "order": "desc"}})
        );
        // `null` clears a field, or a whole list.
        views
            .apply(change(serde_json::json!({"copies": {"page_size": null, "hidden_columns": null}, "jobs": {"page_size": 25}})))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&views).unwrap(),
            serde_json::json!({"copies": {"sort": "artist", "order": "desc"}, "jobs": {"page_size": 25}})
        );
        views
            .apply(change(serde_json::json!({"copies": null})))
            .unwrap();
        assert_eq!(
            serde_json::to_value(&views).unwrap(),
            serde_json::json!({"jobs": {"page_size": 25}})
        );
        // A refused change leaves them as they were.
        assert!(
            views
                .apply(change(serde_json::json!({"jobs": {"page_size": 0}})))
                .is_err()
        );
        assert_eq!(views.jobs.as_ref().unwrap().page_size, Some(25));
    }
}
