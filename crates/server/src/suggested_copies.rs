//! Suggested Copies: the items of a Collection's Discogs collection that
//! aren't Copies yet, as the Discogs import ([`crate::discogs::import`])
//! keeps them, for a User to accept as Copies, in bulk, or dismiss.
//!
//! A suggested Copy is matched to a Release by its Discogs release: the
//! Release linked to it (`releases.discogs_id`), whichever Collection's
//! Copy, import or lookup linked it. When none is, accepting it creates
//! the Release from the release as the import fetched it, as
//! `POST /api/releases/import` would, to enrich from MusicBrainz later.
//! The match is made when it is read and again when it is accepted, so a
//! Release created meanwhile (by another Collection's import, say) is the
//! one its Copy gets.
//!
//! Accepting makes the Copy, as the Discogs collection item it is (its
//! `discogs_instance_id`), with the suggestion's folder, conditions,
//! sleeve type, notes and Location, and deletes the suggestion, in one
//! transaction. Dismissing keeps it, marked, so running the import again
//! doesn't suggest it again; it can be undismissed.
//!
//! # Copies that are there already
//!
//! An item may be a Copy the Collection has that isn't linked to any item
//! yet (one migrated from 0.11, say). [`matching`] finds those (by Discogs
//! release, barcode, catalogue number or name) whenever suggestions are
//! read or accepted. Accepting a suggestion that matches a Copy
//! (`matched_copy`) **links** that Copy instead of making one: it sets the
//! Copy's `discogs_instance_id`, and its Release's `discogs_id` when that is
//! empty, creating nothing and writing none of the Copy's or the Release's
//! values. The item's values are then reconciled with the Copy's as a pull
//! does ([`sync::reconcile`]), so where they differ they are conflicts to
//! resolve, never written over. A suggestion with candidates but no match
//! (several, or a name alone) needs a look: the User picks the Copy it is
//! or a new Copy (`PATCH` with `copy_id` or `new_copy`), and until then
//! accepting it skips it.
//!
//! # Accepting in the background
//!
//! A Collection may have thousands of suggestions, and accepting one can
//! create its Release, so [`accept`] only starts a run: it claims the
//! Collection's `suggested_copy_accepts` row (one run at a time), lists the
//! suggestions it takes as `suggested_copy_accept_items`, reads and
//! publishes the run as it starts, which is the answer, and only then
//! spawns the run (spawned first, it could move on before the read: #318).
//! The run accepts them [`ACCEPT_BATCH`] at a time and publishes its
//! progress after each batch. Each suggestion's outcome is kept, so the
//! results can be read as it goes and after. An accepted one is recorded in
//! the transaction that makes its Copy. A run that fails, or that the
//! server stopped during ([`interrupt_running`]), is carried on by starting
//! again: what it accepted stays among its results.
//!
//! # Status
//!
//! - `matched`: a Release is linked to its Discogs release.
//! - `new_release`: none is, and the import fetched the release, so
//!   accepting it creates the Release.
//! - `waiting`: none is, and the import hasn't fetched the release yet.
//! - `failed`: none is, and the import couldn't fetch it (`release_error`).
//! - `matched_copy`: it matches a Copy, or the User picked one: accepting
//!   it links that Copy, whatever the Release's status.
//!
//! A suggestion `needs_review` when it doesn't match a Copy and values of
//! the item didn't map (`problems`), it `failed`, or Copies may be it but
//! none is sure.
//!
//! # Locks
//!
//! Accepting locks the Collection, its Discogs link, the Release and the
//! Location, then the suggestion `FOR UPDATE`, in that order: unlinking and
//! deleting the Collection lock the first two before deleting suggestions,
//! and deleting a Location locks it before clearing theirs. So the
//! suggestion is read first without a lock, to find what to lock, and its
//! Location checked again once it is locked.
//!
//! Linking a Copy locks the Collection and the link, then the Release
//! `FOR UPDATE` (its `discogs_id` may be set), the Copy `FOR UPDATE` (its
//! instance id is a key) and then the suggestion. Deleting a Copy locks its
//! Release and then the Copy before clearing the suggestions that picked
//! it (`ON DELETE SET NULL`), and picking a Copy (`PATCH`) locks the Copy
//! `FOR KEY SHARE` before the suggestion, so each takes the Copy first.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, de};
use sqlx::{PgConnection, PgPool, types::Json};
use utoipa::{IntoParams, ToSchema};

use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    collections,
    condition::{Condition, SleeveCondition},
    copies::{self, CopyKind, DiscInput, NewCopy},
    db::escape_like,
    discogs::{
        self, Credit, Format, Label, accounts,
        import::Problem,
        mapping,
        matching::{self, Choice, Evidence},
        model, sync,
    },
    error::ApiError,
    events::LiveEvent,
    formats, history,
    listing::{Order, Search},
    locations, pull,
    releases::ReleaseSummary,
    snapshots::{self, ExternalId},
};

/// The most suggested Copies one request names.
pub const SELECTION_MAX: usize = 10_000;

/// Whether a suggested Copy's Release is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SuggestedCopyStatus)]
pub enum Status {
    /// A Release is linked to its Discogs release: the Copy will be one of
    /// it.
    Matched,
    /// No Release is, and accepting it creates one from the Discogs
    /// release.
    NewRelease,
    /// No Release is, and the import hasn't fetched the Discogs release yet.
    Waiting,
    /// No Release is, and the import couldn't fetch the Discogs release.
    Failed,
    /// It is one of the Collection's Copies that isn't a Discogs item yet:
    /// accepting it links that Copy (`copy_id`), creating nothing.
    MatchedCopy,
}

impl Status {
    fn parse(value: &str) -> Self {
        match value {
            "matched" => Self::Matched,
            "new_release" => Self::NewRelease,
            "waiting" => Self::Waiting,
            "matched_copy" => Self::MatchedCopy,
            _ => Self::Failed,
        }
    }
}

/// The Discogs release a collection item is of, as Discogs listed it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SuggestedCopyDiscogsRelease)]
pub struct ListedRelease {
    /// Its Discogs ID.
    #[schema(example = 7789130)]
    pub id: i64,
    #[schema(example = "The Wall")]
    pub title: String,
    /// The artist credit as printed.
    #[schema(example = "Pink Floyd")]
    pub artist: String,
    pub artist_credit: Vec<Credit>,
    pub year: Option<i64>,
    pub labels: Vec<Label>,
    pub formats: Vec<Format>,
    /// A small cover image, on Discogs' image server.
    pub thumbnail: Option<String>,
}

impl ListedRelease {
    fn new(id: i64, listing: serde_json::Value) -> Self {
        let info: model::BasicInformation = serde_json::from_value(listing).unwrap_or_default();
        let artist_credit = discogs::credits(&info.artists);
        Self {
            id,
            title: info.title.trim().to_owned(),
            artist: discogs::printed(&artist_credit),
            artist_credit,
            year: info.year,
            labels: info
                .labels
                .iter()
                .map(|label| Label {
                    id: label.id,
                    name: mapping::strip_number(&label.name).to_owned(),
                    catalogue_number: discogs::non_empty(&label.catno),
                })
                .collect(),
            formats: info
                .formats
                .iter()
                .map(|format| Format {
                    name: format.name.trim().to_owned(),
                    quantity: format.qty,
                    descriptions: format.descriptions.clone(),
                    text: discogs::non_empty(&format.text),
                })
                .collect(),
            thumbnail: discogs::non_empty(&info.thumb),
        }
    }
}

/// What the User chose for a suggestion that may be one of the
/// Collection's Copies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SuggestedCopyChoice)]
pub enum CopyChoice {
    /// Nothing: the import's match counts.
    Auto,
    /// The Copy `copy_id`.
    Copy,
    /// A new Copy, whatever matches.
    NewCopy,
}

/// A Copy a suggestion may be, and why.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
#[schema(as = SuggestedCopyCandidate)]
pub struct CopyCandidate {
    pub copy: copies::Copy,
    /// Why, strongest first; empty for a Copy the User picked on no
    /// evidence.
    pub evidence: Vec<Evidence>,
}

/// An item of a Collection's Discogs collection that isn't a Copy yet.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct SuggestedCopy {
    pub id: i64,
    pub collection_id: i64,
    /// The Discogs collection item, by Discogs' id for it: the accepted
    /// Copy's `discogs_instance_id`.
    #[schema(example = 123456789)]
    pub discogs_instance_id: i64,
    /// The Discogs release it is a copy of, as Discogs listed it.
    pub discogs_release: ListedRelease,
    pub status: Status,
    /// The Release its Copy will be of, when one is linked to the Discogs
    /// release (`matched`).
    pub release: Option<ReleaseSummary>,
    /// The Copy accepting it links (`matched_copy`): one of the
    /// Collection's Copies that isn't a Discogs item yet.
    pub copy_id: Option<i64>,
    /// What the User chose: `copy` is a pick of `copy_id`, `new_copy` a new
    /// Copy whatever matches.
    pub copy_choice: CopyChoice,
    /// The Collection's Copies that may be this item, best first, with why.
    /// With some but no `copy_id` and no choice, it needs a look.
    pub copy_candidates: Vec<CopyCandidate>,
    /// The Discogs folder it is filed in.
    pub discogs_folder_id: Option<i64>,
    /// The folder's name, as last fetched.
    pub discogs_folder_name: Option<String>,
    /// When it was added to the Discogs collection.
    pub date_added: Option<DateTime<Utc>>,
    /// What the Copy gets: every Disc has it, since Discogs grades an
    /// item's media as a whole. A Copy that is linked keeps its own; where
    /// they differ, it is a conflict.
    pub media_condition: Option<Condition>,
    pub sleeve_condition: Option<SleeveCondition>,
    pub sleeve_type: Option<String>,
    pub notes: Option<String>,
    /// The Location the Copy goes in.
    pub location_id: Option<i64>,
    pub dismissed: bool,
    /// Whether a User should look at it before it is accepted: values
    /// didn't map, its Discogs release couldn't be fetched, or Copies may
    /// be it but none is sure.
    pub needs_review: bool,
    /// The item's values that didn't map; their fields are left empty.
    pub problems: Vec<Problem>,
    /// What of the fetched Discogs release won't map to the new Release,
    /// such as a country without an ISO code.
    pub release_warnings: Vec<String>,
    /// Why the Discogs release couldn't be fetched (`failed`).
    pub release_error: Option<String>,
}

/// A page of suggested Copies, and how many match in all.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedCopyPage {
    pub suggested_copies: Vec<SuggestedCopy>,
    pub total: i64,
    /// The Discogs folders the Collection's suggested Copies are in, by
    /// name, for the `discogs_folder_id` filter. Like `formats`, of every one
    /// that isn't dismissed (or, with `dismissed`, that is), whatever else
    /// the list is narrowed to.
    pub discogs_folders: Vec<SuggestedCopyFolder>,
    /// The Formats they have, for the `format` filter. One of several
    /// Formats counts in each.
    pub formats: Vec<SuggestedCopyFormat>,
}

/// A Discogs folder, and how many suggested Copies are in it.
#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SuggestedCopyFolder {
    pub id: i64,
    /// As last fetched.
    pub name: Option<String>,
    pub count: i64,
}

/// A Format, and how many suggested Copies have it.
#[derive(Debug, PartialEq, Eq, Serialize, ToSchema)]
pub struct SuggestedCopyFormat {
    pub format: formats::Format,
    pub count: i64,
}

/// How to order a list of suggested Copies. Those without a value come last
/// in either order, and those with the same one are by title.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = SuggestedCopySort)]
pub enum Sort {
    /// By the Discogs release's title, ignoring case.
    #[default]
    Title,
    /// By its artist credit as printed, ignoring case.
    Artist,
    /// By its year.
    Year,
    /// By what accepting it makes: `matched_copy`, `matched`, `new_release`,
    /// `waiting`, then `failed`.
    Status,
    /// By the media condition, worst first in ascending order.
    MediaCondition,
    /// By the sleeve condition, worst first in ascending order, then
    /// `Generic` and `No Cover`.
    SleeveCondition,
    /// By the Discogs folder's name, ignoring case.
    DiscogsFolder,
    /// By the Location's path from the top, ignoring case.
    Location,
    /// By when it was added to the Discogs collection.
    DateAdded,
}

/// Which suggested Copies to list.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct ListParams {
    /// Only those with this status.
    pub status: Option<Status>,
    /// Only those that need a look (`true`), or only the others.
    pub needs_review: Option<bool>,
    /// The dismissed ones instead of the others. Default `false`.
    pub dismissed: Option<bool>,
    /// Only those with every word of this in the Discogs release's title,
    /// artists or catalogue numbers, ignoring case and accents. At most 200
    /// characters.
    #[param(example = "floyd wall")]
    pub q: Option<String>,
    /// Those in this Discogs folder. Repeat for any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub discogs_folder_id: Vec<i64>,
    /// Those with a medium of this Format, as Discogs lists them. Repeat for
    /// any of several.
    #[serde(default)]
    #[param(style = Form, explode)]
    pub format: Vec<formats::Format>,
    /// `title` by default.
    pub sort: Option<Sort>,
    /// `asc` by default.
    pub order: Option<Order>,
    /// 1 to 500; default 100.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

// --- Reading ---

/// A suggestion as listing, counting and accepting see it.
#[derive(Debug, Clone)]
pub(crate) struct Brief {
    pub id: i64,
    pub dismissed: bool,
    pub status: Status,
    pub needs_review: bool,
    pub matching: matching::Match,
}

impl Brief {
    fn wanted(&self, status: Option<Status>, needs_review: Option<bool>) -> bool {
        status.is_none_or(|status| self.status == status)
            && needs_review.is_none_or(|needs_review| self.needs_review == needs_review)
    }
}

/// Every one of the Collection `collection_id`'s suggestions that isn't a
/// Copy yet, by the Discogs release's title, with its status and match
/// worked out from the Collection as it is now.
pub(crate) async fn overview(
    db: &mut PgConnection,
    collection_id: i64,
) -> sqlx::Result<Vec<Brief>> {
    let rows = sqlx::query!(
        r#"
        SELECT s.id, s.dismissed,
               CASE WHEN r.id IS NOT NULL THEN 'matched'
                    WHEN s.release_document IS NOT NULL THEN 'new_release'
                    WHEN s.release_error IS NULL THEN 'waiting'
                    ELSE 'failed' END AS "status!",
               s.problems <> '[]' AS "has_problems!"
        FROM suggested_copies s
        LEFT JOIN releases r ON r.discogs_id = s.discogs_release_id
        WHERE s.collection_id = $1
            AND NOT EXISTS (SELECT 1 FROM copies c
                            WHERE c.discogs_instance_id = s.discogs_instance_id)
        ORDER BY lower(s.listing->>'title'), s.id
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?;
    let mut matches = matching::load(db, collection_id).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let matching = matches.remove(&row.id).unwrap_or_default();
            let release_status = Status::parse(&row.status);
            let (status, needs_review) = if matching.link.is_some() {
                (Status::MatchedCopy, false)
            } else {
                (
                    release_status,
                    matching.unsure || row.has_problems || release_status == Status::Failed,
                )
            };
            Brief {
                id: row.id,
                dismissed: row.dismissed,
                status,
                needs_review,
                matching,
            }
        })
        .collect())
}

/// What a list is narrowed to by what Discogs lists of each item.
struct Narrowing<'a> {
    q: Option<&'a str>,
    folder_ids: &'a [i64],
    formats: &'a [formats::Format],
}

impl Narrowing<'_> {
    fn takes(&self, item: &Item) -> bool {
        item.named
            && (self.folder_ids.is_empty()
                || item
                    .folder_id
                    .is_some_and(|id| self.folder_ids.contains(&id)))
            && (self.formats.is_empty()
                || item
                    .formats
                    .iter()
                    .any(|format| self.formats.contains(format)))
    }
}

/// What the list is narrowed and ordered by, of one suggestion. Names are by
/// their place among the Collection's, in the database's order.
struct Item {
    /// Whether it has every word asked for.
    named: bool,
    artist: Option<i64>,
    year: Option<i64>,
    formats: Vec<formats::Format>,
    folder_id: Option<i64>,
    folder_name: Option<String>,
    folder: Option<i64>,
    location: Option<i64>,
    media_condition: Option<i64>,
    sleeve_condition: Option<i64>,
    date_added: Option<i64>,
}

/// The [`Item`] of each of the Collection `collection_id`'s suggestions.
/// `BadRequest` for a `q` that is too long.
async fn items(
    db: &mut PgConnection,
    collection_id: i64,
    q: Option<&str>,
) -> Result<HashMap<i64, Item>, ApiError> {
    let words: Vec<String> = Search::new(&mut *db, q)
        .await?
        .map(|search| {
            search
                .folded
                .split_whitespace()
                .map(|word| format!("%{}%", escape_like(word)))
                .collect()
        })
        .unwrap_or_default();
    let rows = sqlx::query!(
        r#"
        WITH RECURSIVE paths (id, path) AS (
            SELECT id, ARRAY[lower(name)] FROM locations WHERE parent_id IS NULL
            UNION ALL
            SELECT l.id, p.path || lower(l.name)
            FROM locations l JOIN paths p ON l.parent_id = p.id
        )
        SELECT s.id, s.discogs_release_id, s.listing, s.discogs_folder_id,
               f.name AS "folder_name?", s.date_added,
               CASE WHEN f.name IS NOT NULL
                    THEN dense_rank() OVER (ORDER BY lower(f.name)) END AS folder,
               CASE WHEN p.path IS NOT NULL
                    THEN dense_rank() OVER (ORDER BY p.path) END AS location,
               CASE WHEN s.media_condition IS NOT NULL
                    THEN dense_rank() OVER (ORDER BY s.media_condition) END AS media_condition,
               CASE WHEN s.sleeve_condition IS NOT NULL
                    THEN dense_rank() OVER (ORDER BY s.sleeve_condition) END AS sleeve_condition
        FROM suggested_copies s
        LEFT JOIN discogs_folders f
            ON f.collection_id = s.collection_id AND f.id = s.discogs_folder_id
        LEFT JOIN paths p ON p.id = s.location_id
        WHERE s.collection_id = $1
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?;
    let mut ids = Vec::with_capacity(rows.len());
    let mut artists = Vec::with_capacity(rows.len());
    let mut names = Vec::with_capacity(rows.len());
    let mut items = HashMap::with_capacity(rows.len());
    for row in rows {
        let listed = ListedRelease::new(row.discogs_release_id, row.listing);
        let mut name = vec![listed.title.as_str(), listed.artist.as_str()];
        name.extend(
            listed
                .artist_credit
                .iter()
                .map(|credit| credit.name.as_str()),
        );
        name.extend(
            listed
                .labels
                .iter()
                .filter_map(|label| label.catalogue_number.as_deref()),
        );
        ids.push(row.id);
        names.push(name.join("\n"));
        items.insert(
            row.id,
            Item {
                named: true,
                artist: None,
                year: listed.year.filter(|&year| year > 0),
                formats: mapping::listed_formats(
                    listed
                        .formats
                        .iter()
                        .map(|format| (format.name.as_str(), format.descriptions.as_slice())),
                ),
                folder_id: row.discogs_folder_id,
                folder_name: row.folder_name,
                folder: row.folder,
                location: row.location,
                media_condition: row.media_condition,
                sleeve_condition: row.sleeve_condition,
                date_added: row.date_added.map(|at| at.timestamp_micros()),
            },
        );
        artists.push(listed.artist);
    }
    let names = sqlx::query!(
        r#"
        SELECT i.id AS "id!",
               CASE WHEN i.artist <> ''
                    THEN dense_rank() OVER (ORDER BY lower(i.artist)) END AS artist,
               search_fold(i.name) LIKE ALL ($4) AS "named!"
        FROM unnest($1::bigint[], $2::text[], $3::text[]) AS i (id, artist, name)
        "#,
        &ids,
        &artists,
        &names,
        &words,
    )
    .fetch_all(db)
    .await?;
    for name in names {
        if let Some(item) = items.get_mut(&name.id) {
            item.artist = name.artist;
            item.named = name.named;
        }
    }
    Ok(items)
}

/// Orders `briefs`, which are by title.
fn order_by(briefs: &mut [Brief], items: &HashMap<i64, Item>, sort: Sort, order: Order) {
    if sort == Sort::Title {
        if order == Order::Desc {
            briefs.reverse();
        }
        return;
    }
    let key = |brief: &Brief| {
        let item = items.get(&brief.id)?;
        match sort {
            Sort::Title => None,
            Sort::Artist => item.artist,
            Sort::Year => item.year,
            Sort::Status => Some(match brief.status {
                Status::MatchedCopy => 0,
                Status::Matched => 1,
                Status::NewRelease => 2,
                Status::Waiting => 3,
                Status::Failed => 4,
            }),
            Sort::MediaCondition => item.media_condition,
            Sort::SleeveCondition => item.sleeve_condition,
            Sort::DiscogsFolder => item.folder,
            Sort::Location => item.location,
            Sort::DateAdded => item.date_added,
        }
    };
    // The sort is stable, so those with one value stay by title.
    briefs.sort_by(|a, b| match (key(a), key(b)) {
        (Some(a), Some(b)) if order == Order::Desc => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
}

/// The folders and Formats of `briefs`, each with how many have it.
fn choices(
    briefs: &[Brief],
    items: &HashMap<i64, Item>,
) -> (Vec<SuggestedCopyFolder>, Vec<SuggestedCopyFormat>) {
    let listed = || briefs.iter().filter_map(|brief| items.get(&brief.id));
    let mut folders: HashMap<i64, (Option<i64>, SuggestedCopyFolder)> = HashMap::new();
    for item in listed() {
        if let Some(id) = item.folder_id {
            let folder = folders.entry(id).or_insert_with(|| {
                let name = item.folder_name.clone();
                (item.folder, SuggestedCopyFolder { id, name, count: 0 })
            });
            folder.1.count += 1;
        }
    }
    let mut folders: Vec<_> = folders.into_values().collect();
    folders.sort_by_key(|(place, folder)| (place.is_none(), *place, folder.id));
    let formats = formats::Format::ALL
        .into_iter()
        .map(|format| SuggestedCopyFormat {
            format,
            count: listed()
                .filter(|item| item.formats.contains(&format))
                .count() as i64,
        })
        .filter(|format| format.count > 0)
        .collect();
    (
        folders.into_iter().map(|(_, folder)| folder).collect(),
        formats,
    )
}

struct Row {
    id: i64,
    collection_id: i64,
    discogs_instance_id: i64,
    discogs_release_id: i64,
    discogs_folder_id: Option<i64>,
    folder_name: Option<String>,
    date_added: Option<DateTime<Utc>>,
    listing: serde_json::Value,
    media_condition: Option<Condition>,
    sleeve_condition: Option<SleeveCondition>,
    sleeve_type: Option<String>,
    notes: Option<String>,
    problems: Json<Vec<Problem>>,
    release_warnings: Vec<String>,
    release_error: Option<String>,
    location_id: Option<i64>,
    dismissed: bool,
    release_id: Option<i64>,
}

/// `NotFound` when there is no Collection `id`; otherwise whether `user`
/// may do `action` to it.
async fn require(
    db: &mut PgConnection,
    user: &User,
    id: i64,
    action: Action,
    lock: bool,
) -> Result<(), ApiError> {
    let level = collections::access(db, user, id, lock)
        .await?
        .ok_or(ApiError::NotFound)?;
    access::require(level, action)
}

/// A page of the Collection `id`'s suggested Copies, by the Discogs
/// release's title unless `params` say otherwise, with the choices its
/// filters have. `NotFound` when there is no such Collection.
pub async fn list(
    state: &AppState,
    user: &User,
    id: i64,
    params: &ListParams,
) -> Result<SuggestedCopyPage, ApiError> {
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest(
            "limit is between 1 and 500".to_owned(),
        ));
    }
    let offset = params.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let mut tx = state.db.begin().await?;
    // One snapshot, so the page, the matches and the count agree.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    require(&mut tx, user, id, Action::View, false).await?;
    let dismissed = params.dismissed.unwrap_or(false);
    let mut briefs = overview(&mut tx, id).await?;
    briefs.retain(|brief| brief.dismissed == dismissed);
    let items = items(&mut tx, id, params.q.as_deref()).await?;
    let (discogs_folders, formats) = choices(&briefs, &items);
    let narrowing = Narrowing {
        q: params.q.as_deref(),
        folder_ids: &params.discogs_folder_id,
        formats: &params.format,
    };
    briefs.retain(|brief| {
        brief.wanted(params.status, params.needs_review)
            && items
                .get(&brief.id)
                .is_some_and(|item| narrowing.takes(item))
    });
    order_by(
        &mut briefs,
        &items,
        params.sort.unwrap_or_default(),
        params.order.unwrap_or_default(),
    );
    let total = briefs.len() as i64;
    let page: Vec<Brief> = briefs
        .into_iter()
        .skip(usize::try_from(offset).unwrap_or(usize::MAX))
        .take(usize::try_from(limit).unwrap_or(0))
        .collect();
    let ids: Vec<i64> = page.iter().map(|brief| brief.id).collect();
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT s.id, s.collection_id, s.discogs_instance_id, s.discogs_release_id,
               s.discogs_folder_id, f.name AS "folder_name?", s.date_added, s.listing,
               s.media_condition AS "media_condition: Condition",
               s.sleeve_condition AS "sleeve_condition: SleeveCondition",
               s.sleeve_type, s.notes, s.problems AS "problems: Json<Vec<Problem>>",
               s.release_warnings, s.release_error, s.location_id, s.dismissed,
               r.id AS "release_id?"
        FROM suggested_copies s
        LEFT JOIN releases r ON r.discogs_id = s.discogs_release_id
        LEFT JOIN discogs_folders f
            ON f.collection_id = s.collection_id AND f.id = s.discogs_folder_id
        WHERE s.collection_id = $1 AND s.id = ANY ($2)
        "#,
        id,
        &ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let release_ids: Vec<i64> = rows.iter().filter_map(|row| row.release_id).collect();
    let releases = crate::releases::summaries(&mut tx, &release_ids).await?;
    let mut copy_ids: Vec<i64> = page
        .iter()
        .flat_map(|brief| {
            brief
                .matching
                .candidates
                .iter()
                .map(|candidate| candidate.copy_id)
                .chain(brief.matching.link)
        })
        .collect();
    copy_ids.sort_unstable();
    copy_ids.dedup();
    let copies: std::collections::HashMap<i64, copies::Copy> =
        copies::load_many(&mut tx, &copy_ids)
            .await?
            .into_iter()
            .map(|copy| (copy.id, copy))
            .collect();
    tx.commit().await?;
    let mut rows: std::collections::HashMap<i64, Row> =
        rows.into_iter().map(|row| (row.id, row)).collect();
    let suggested_copies = page
        .into_iter()
        .filter_map(|brief| {
            let row = rows.remove(&brief.id)?;
            let mut copy_candidates: Vec<CopyCandidate> = brief
                .matching
                .candidates
                .iter()
                .filter_map(|candidate| {
                    Some(CopyCandidate {
                        copy: copies.get(&candidate.copy_id)?.clone(),
                        evidence: candidate.evidence.clone(),
                    })
                })
                .collect();
            // A pick on no evidence is shown with the rest.
            if let Some(link) = brief.matching.link
                && !copy_candidates
                    .iter()
                    .any(|candidate| candidate.copy.id == link)
                && let Some(copy) = copies.get(&link)
            {
                copy_candidates.insert(
                    0,
                    CopyCandidate {
                        copy: copy.clone(),
                        evidence: Vec::new(),
                    },
                );
            }
            Some(SuggestedCopy {
                id: row.id,
                collection_id: row.collection_id,
                discogs_instance_id: row.discogs_instance_id,
                discogs_release: ListedRelease::new(row.discogs_release_id, row.listing),
                status: brief.status,
                release: row.release_id.and_then(|id| releases.get(&id).cloned()),
                copy_id: brief.matching.link,
                copy_choice: match brief.matching.choice {
                    Choice::Auto => CopyChoice::Auto,
                    Choice::Copy(_) => CopyChoice::Copy,
                    Choice::NewCopy => CopyChoice::NewCopy,
                },
                copy_candidates,
                discogs_folder_id: row.discogs_folder_id,
                discogs_folder_name: row.folder_name,
                date_added: row.date_added,
                media_condition: row.media_condition,
                sleeve_condition: row.sleeve_condition,
                sleeve_type: row.sleeve_type,
                notes: row.notes,
                location_id: row.location_id,
                dismissed: row.dismissed,
                needs_review: brief.needs_review,
                problems: row.problems.0,
                release_warnings: row.release_warnings,
                release_error: row.release_error,
            })
        })
        .collect();
    Ok(SuggestedCopyPage {
        suggested_copies,
        total,
        discogs_folders,
        formats,
    })
}

// --- Choosing some ---

/// Which suggested Copies: `"all"`, or a list of their ids.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(untagged)]
#[schema(as = SuggestedCopySelection)]
pub enum Selection {
    All(AllSuggestions),
    Some(Vec<i64>),
}

/// `"all"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[schema(as = SuggestedCopiesAll)]
pub enum AllSuggestions {
    All,
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::String(all) if all == "all" => Ok(Self::All(AllSuggestions::All)),
            serde_json::Value::Array(_) => serde_json::from_value(value)
                .map(Self::Some)
                .map_err(de::Error::custom),
            _ => Err(de::Error::custom(
                "suggestions is \"all\" or a list of Suggested Copies' ids",
            )),
        }
    }
}

impl Selection {
    /// The ids, each once, or `None` for all.
    fn ids(&self) -> Result<Option<Vec<i64>>, ApiError> {
        match self {
            Self::All(_) => Ok(None),
            Self::Some(ids) if ids.len() > SELECTION_MAX => Err(ApiError::BadRequest(format!(
                "at most {SELECTION_MAX} Suggested Copies at a time"
            ))),
            Self::Some(ids) => {
                let mut seen = HashSet::new();
                Ok(Some(
                    ids.iter().copied().filter(|id| seen.insert(*id)).collect(),
                ))
            }
        }
    }
}

/// `BadRequest` naming the ids of `asked` that aren't among `found`.
fn check_found(asked: Option<&[i64]>, found: &[i64]) -> Result<(), ApiError> {
    let Some(asked) = asked else {
        return Ok(());
    };
    let found: HashSet<i64> = found.iter().copied().collect();
    let missing: Vec<String> = asked
        .iter()
        .filter(|id| !found.contains(id))
        .map(ToString::to_string)
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(ApiError::BadRequest(format!(
        "the Collection has no Suggested Copy {}",
        missing.join(", ")
    )))
}

/// The Collection `id`'s Discogs link, locked `FOR KEY SHARE`, before any
/// suggestion. `Conflict` when it isn't linked.
async fn lock_link(db: &mut PgConnection, id: i64) -> Result<(), ApiError> {
    sqlx::query_scalar!(
        "SELECT collection_id FROM discogs_accounts WHERE collection_id = $1 FOR KEY SHARE",
        id,
    )
    .fetch_optional(db)
    .await?
    .map(drop)
    .ok_or_else(|| {
        ApiError::Conflict("the Collection isn't linked to a Discogs account".to_owned())
    })
}

// --- Changing ---

/// A change to suggested Copies: a field left out stays as it is.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = SuggestedCopyChange, example = json!({"suggestions": "all", "location_id": 3}))]
pub struct Change {
    /// Which: `"all"` is every one of the Collection's, dismissed or not.
    pub suggestions: Selection,
    /// The Location their Copies go in, or `null` for none.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<i64>)]
    pub location_id: Option<Option<i64>>,
    /// Dismiss them, or take them back.
    #[serde(default)]
    pub dismissed: Option<bool>,
    /// The Copy accepting it links, instead of what matched: one of the
    /// Collection's Copies that isn't a Discogs item, for one suggestion at
    /// a time. `null` forgets the pick.
    #[serde(default, deserialize_with = "crate::extract::given")]
    #[schema(value_type = Option<i64>)]
    pub copy_id: Option<Option<i64>>,
    /// Make a new Copy when accepting them, whatever Copies match (`true`),
    /// or go by what matches again (`false`). Either forgets a pick.
    #[serde(default)]
    pub new_copy: Option<bool>,
}

/// How many suggested Copies a change changed.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SuggestedCopiesChanged)]
pub struct Changed {
    pub changed: i64,
}

/// Change the Collection `id`'s suggested Copies `change` names.
/// `NotFound` when there is no such Collection; `BadRequest` for a
/// suggestion, Location or Copy that doesn't exist, a Copy that can't be
/// the item, or nothing to change; `Conflict` when it isn't linked, or the
/// Copy is another suggestion's pick or is being pushed.
pub async fn change(
    state: &AppState,
    user: &User,
    id: i64,
    change: &Change,
) -> Result<Changed, ApiError> {
    if change.location_id.is_none()
        && change.dismissed.is_none()
        && change.copy_id.is_none()
        && change.new_copy.is_none()
    {
        return Err(ApiError::BadRequest("say what to change".to_owned()));
    }
    if change.copy_id.is_some() && change.new_copy.is_some() {
        return Err(ApiError::BadRequest(
            "pick a Copy or make a new one, not both".to_owned(),
        ));
    }
    let ids = change.suggestions.ids()?;
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, id, Action::Edit, true).await?;
    lock_link(&mut tx, id).await?;
    if let Some(Some(location)) = change.location_id {
        locations::require(&mut tx, location).await?;
    }
    if let Some(Some(copy)) = change.copy_id {
        let suggestion = match ids.as_deref() {
            Some(&[suggestion]) => suggestion,
            _ => {
                return Err(ApiError::BadRequest(
                    "a Copy is picked for one Suggested Copy at a time".to_owned(),
                ));
            }
        };
        check_pick(&mut tx, id, suggestion, copy).await?;
    }
    let changed = sqlx::query_scalar!(
        r#"
        UPDATE suggested_copies
        SET location_id = CASE WHEN $3 THEN $4 ELSE location_id END,
            dismissed = coalesce($5, dismissed),
            copy_id = CASE WHEN $6 THEN $7
                           WHEN $8::boolean IS NOT NULL THEN NULL
                           ELSE copy_id END,
            new_copy = CASE WHEN $6 THEN false ELSE coalesce($8, new_copy) END,
            updated_at = now()
        WHERE collection_id = $1 AND ($2::bigint[] IS NULL OR id = ANY ($2))
        RETURNING id
        "#,
        id,
        ids.as_deref(),
        change.location_id.is_some(),
        change.location_id.flatten(),
        change.dismissed,
        change.copy_id.is_some(),
        change.copy_id.flatten(),
        change.new_copy,
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|error| match &error {
        sqlx::Error::Database(db) if db.constraint() == Some("suggested_copies_copy") => {
            ApiError::Conflict(
                "another Suggested Copy is to be linked to that Copy: pick another for it first"
                    .to_owned(),
            )
        }
        _ => error.into(),
    })?;
    check_found(ids.as_deref(), &changed)?;
    tx.commit().await?;
    state
        .events
        .publish(LiveEvent::SuggestedCopiesChanged { collection_id: id });
    Ok(Changed {
        changed: changed.len() as i64,
    })
}

/// Check the Copy `copy` can be the suggestion `suggestion`'s item, and
/// lock it `FOR KEY SHARE` before the suggestion is written (see Locks).
async fn check_pick(
    db: &mut PgConnection,
    collection_id: i64,
    suggestion: i64,
    copy: i64,
) -> Result<(), ApiError> {
    let found = sqlx::query!(
        r#"
        SELECT c.collection_id, c.discogs_instance_id, c.release_id, r.discogs_id,
               c.kind = 'digital' AS "digital!",
               EXISTS (SELECT 1 FROM discogs_pushes p
                       WHERE p.copy_id = c.id AND p.kind = 'update'
                           AND p.state IN ('pending', 'running')) AS "pushing!"
        FROM copies c JOIN releases r ON r.id = c.release_id
        WHERE c.id = $1
        FOR KEY SHARE OF c
        "#,
        copy,
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| ApiError::BadRequest(format!("there is no Copy {copy}")))?;
    if found.collection_id != collection_id {
        return Err(ApiError::BadRequest(format!(
            "Copy {copy} is in another Collection"
        )));
    }
    if found.digital {
        return Err(ApiError::BadRequest(format!(
            "Copy {copy} is a Digital Copy, which is never a Discogs item"
        )));
    }
    if found.discogs_instance_id.is_some() {
        return Err(ApiError::BadRequest(format!(
            "Copy {copy} is a Discogs item already"
        )));
    }
    let item = sqlx::query!(
        r#"
        SELECT s.discogs_release_id, r.id AS "linked_release?"
        FROM suggested_copies s LEFT JOIN releases r ON r.discogs_id = s.discogs_release_id
        WHERE s.id = $1 AND s.collection_id = $2
        "#,
        suggestion,
        collection_id,
    )
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(format!("the Collection has no Suggested Copy {suggestion}"))
    })?;
    match (item.linked_release, found.discogs_id) {
        (Some(release), _) if release != found.release_id => {
            return Err(ApiError::BadRequest(format!(
                "its Discogs release is linked to Release {release}: only that Release's Copies \
                 can be it"
            )));
        }
        (None, Some(other)) if other != item.discogs_release_id => {
            return Err(ApiError::BadRequest(format!(
                "Copy {copy}'s Release is linked to another Discogs release, {other}"
            )));
        }
        _ => {}
    }
    if found.pushing {
        return Err(ApiError::Conflict(format!(
            "Copy {copy} is being pushed to Discogs as an item of its own: pick it once that is \
             done"
        )));
    }
    Ok(())
}

// --- Accepting ---

/// How many suggestions a run accepts between publishing its progress.
pub const ACCEPT_BATCH: i64 = 25;

/// Which suggested Copies to accept as Copies.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = SuggestedCopyAccept, example = json!({"suggestions": "all", "status": "matched"}))]
pub struct Accept {
    /// `"all"` is every one that isn't dismissed (narrowed by the fields
    /// below, as the list is); a list may name dismissed ones too.
    pub suggestions: Selection,
    /// With `"all"`, only those with this status.
    #[serde(default)]
    pub status: Option<Status>,
    /// With `"all"`, only those that need a look, or only the others.
    #[serde(default)]
    pub needs_review: Option<bool>,
    /// With `"all"`, only those the list's `q` finds.
    #[serde(default)]
    pub q: Option<String>,
    /// With `"all"`, only those in one of these Discogs folders; any when
    /// empty.
    #[serde(default)]
    pub discogs_folder_ids: Vec<i64>,
    /// With `"all"`, only those with a medium of one of these Formats; any
    /// when empty.
    #[serde(default)]
    pub formats: Vec<formats::Format>,
}

impl Accept {
    /// What `"all"` is narrowed to by what Discogs lists, if anything.
    fn narrowing(&self) -> Option<Narrowing<'_>> {
        let narrowing = Narrowing {
            q: self.q.as_deref(),
            folder_ids: &self.discogs_folder_ids,
            formats: &self.formats,
        };
        (narrowing.q.is_some() || !narrowing.folder_ids.is_empty() || !narrowing.formats.is_empty())
            .then_some(narrowing)
    }
}

/// Where a Collection's accepting of suggested Copies is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "suggested_copy_accept_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = SuggestedCopiesAcceptState)]
pub enum AcceptState {
    /// Nothing was accepted yet (or the Collection was linked to another
    /// account since).
    NotStarted,
    /// Accepting them.
    Running,
    /// Done: each was accepted or skipped.
    Finished,
    /// Stopped by an error, which `error` says: start it again to carry on.
    Failed,
    /// Stopped by the server stopping: start it again to carry on.
    Interrupted,
}

/// What became of one suggestion a run takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "suggested_copy_accept_outcome", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
#[schema(as = SuggestedCopyAcceptOutcome)]
pub enum Outcome {
    /// Still to do.
    Pending,
    /// It is a Copy now.
    Accepted,
    /// It wasn't accepted, for `reason`; it is still a suggestion, unless
    /// it was gone.
    Skipped,
}

/// A Collection's latest accepting of suggested Copies, which runs in the
/// background.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SuggestedCopiesAcceptRun)]
pub struct AcceptRun {
    pub state: AcceptState,
    /// When the latest run started.
    pub started_at: Option<DateTime<Utc>>,
    /// When it stopped.
    pub finished_at: Option<DateTime<Utc>>,
    /// How many suggestions it takes, those a run it carries on accepted
    /// included.
    pub total: i64,
    pub accepted: i64,
    pub skipped: i64,
    /// How many of the accepted ones had a Release created for them.
    pub releases_created: i64,
    /// How many of the accepted ones linked a Copy that was there rather
    /// than made one.
    pub copies_linked: i64,
    /// Why it failed or was interrupted, for people.
    pub error: Option<String>,
}

/// One suggestion a run takes, and what became of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[schema(as = SuggestedCopyAcceptResult)]
pub struct AcceptItem {
    pub suggested_copy_id: i64,
    pub outcome: Outcome,
    /// An accepted one's Copy; `null` once that is deleted.
    pub copy_id: Option<i64>,
    /// An accepted one's Release; `null` once that is deleted.
    pub release_id: Option<i64>,
    /// Whether the Release was created from the Discogs release for it.
    pub release_created: bool,
    /// Whether it linked a Copy that was there (`copy_id`) rather than made
    /// one.
    pub copy_linked: bool,
    /// Why a skipped one was, for people.
    pub reason: Option<String>,
    /// When it was accepted or skipped.
    pub done_at: Option<DateTime<Utc>>,
}

/// A page of a run's results, in the order it takes them, and how many
/// match in all.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = SuggestedCopyAcceptResults)]
pub struct AcceptItemPage {
    pub results: Vec<AcceptItem>,
    pub total: i64,
}

/// Which of a run's results to list.
#[derive(Debug, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct AcceptItemParams {
    /// Only those with this outcome.
    pub outcome: Option<Outcome>,
    /// 1 to 500; default 100.
    pub limit: Option<i64>,
    pub offset: Option<i64>,
}

/// The run as it stands, without an access check.
async fn load_run(db: &PgPool, collection_id: i64) -> sqlx::Result<AcceptRun> {
    let row = sqlx::query!(
        r#"
        SELECT a.state AS "state: AcceptState", a.started_at, a.finished_at, a.error,
               count(i.suggested_copy_id) AS "total!",
               count(*) FILTER (WHERE i.outcome = 'accepted') AS "accepted!",
               count(*) FILTER (WHERE i.outcome = 'skipped') AS "skipped!",
               count(*) FILTER (WHERE i.outcome = 'accepted' AND i.release_created)
                   AS "releases_created!",
               count(*) FILTER (WHERE i.outcome = 'accepted' AND i.copy_linked)
                   AS "copies_linked!"
        FROM suggested_copy_accepts a
        LEFT JOIN suggested_copy_accept_items i ON i.collection_id = a.collection_id
        WHERE a.collection_id = $1
        GROUP BY a.collection_id
        "#,
        collection_id,
    )
    .fetch_optional(db)
    .await?;
    Ok(match row {
        Some(row) => AcceptRun {
            state: row.state,
            started_at: Some(row.started_at),
            finished_at: row.finished_at,
            total: row.total,
            accepted: row.accepted,
            skipped: row.skipped,
            releases_created: row.releases_created,
            copies_linked: row.copies_linked,
            error: row.error,
        },
        None => AcceptRun {
            state: AcceptState::NotStarted,
            started_at: None,
            finished_at: None,
            total: 0,
            accepted: 0,
            skipped: 0,
            releases_created: 0,
            copies_linked: 0,
            error: None,
        },
    })
}

/// The Collection `id`'s latest accepting of suggested Copies. `NotFound`
/// when there is no such Collection.
pub async fn get_run(state: &AppState, user: &User, id: i64) -> Result<AcceptRun, ApiError> {
    let mut conn = state.db.acquire().await?;
    require(&mut conn, user, id, Action::View, false).await?;
    drop(conn);
    Ok(load_run(&state.db, id).await?)
}

/// A page of what the Collection `id`'s latest run did with each
/// suggestion, in the order it takes them. `NotFound` when there is no
/// such Collection; `BadRequest` for a parameter out of range.
pub async fn results(
    state: &AppState,
    user: &User,
    id: i64,
    params: &AcceptItemParams,
) -> Result<AcceptItemPage, ApiError> {
    let limit = params.limit.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err(ApiError::BadRequest(
            "limit is between 1 and 500".to_owned(),
        ));
    }
    let offset = params.offset.unwrap_or(0);
    if offset < 0 {
        return Err(ApiError::BadRequest("offset can't be negative".to_owned()));
    }
    let mut tx = state.db.begin().await?;
    // One snapshot, so the page and the count agree.
    sqlx::query!("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .execute(&mut *tx)
        .await?;
    require(&mut tx, user, id, Action::View, false).await?;
    let results = sqlx::query_as!(
        AcceptItem,
        r#"
        SELECT suggested_copy_id, outcome AS "outcome: Outcome", copy_id, release_id,
               release_created, copy_linked, reason, done_at
        FROM suggested_copy_accept_items
        WHERE collection_id = $1 AND ($2::suggested_copy_accept_outcome IS NULL OR outcome = $2)
        ORDER BY position
        LIMIT $3 OFFSET $4
        "#,
        id,
        params.outcome as Option<Outcome>,
        limit,
        offset,
    )
    .fetch_all(&mut *tx)
    .await?;
    let total = sqlx::query_scalar!(
        r#"
        SELECT count(*) AS "total!" FROM suggested_copy_accept_items
        WHERE collection_id = $1 AND ($2::suggested_copy_accept_outcome IS NULL OR outcome = $2)
        "#,
        id,
        params.outcome as Option<Outcome>,
    )
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(AcceptItemPage { results, total })
}

async fn publish_run(state: &AppState, collection_id: i64) {
    match load_run(&state.db, collection_id).await {
        Ok(run) => announce_run(state, collection_id, &run),
        Err(error) => tracing::warn!(
            collection = collection_id,
            error = %error,
            "couldn't read the accepting of suggested Copies to publish its progress"
        ),
    }
}

fn announce_run(state: &AppState, collection_id: i64, run: &AcceptRun) {
    state
        .events
        .publish(LiveEvent::SuggestedCopiesAcceptChanged {
            collection_id,
            state: run.state,
            total: run.total,
            accepted: run.accepted,
            skipped: run.skipped,
        });
}

/// Why one suggestion wasn't accepted.
enum Refusal {
    /// It is skipped, and the rest go on.
    Skip(String),
    /// Nothing more can be accepted.
    Stop(ApiError),
    /// The run isn't the Collection's latest any more.
    Overtaken,
}

impl From<ApiError> for Refusal {
    fn from(error: ApiError) -> Self {
        Self::Stop(error)
    }
}

impl From<sqlx::Error> for Refusal {
    fn from(error: sqlx::Error) -> Self {
        Self::Stop(error.into())
    }
}

/// Start accepting the Collection `id`'s suggested Copies `accept` names,
/// in the background: the answer is the run as it starts. Each is accepted
/// in its own transaction, creating the Releases none is linked to yet;
/// those that can't be are skipped, saying why. After a run that failed or
/// was interrupted, this carries it on: what it accepted stays among its
/// results, and a list may still name those. `NotFound` when there is no
/// such Collection; `BadRequest` for a suggestion that isn't the
/// Collection's; `Conflict` when it isn't linked, or a run is going.
pub async fn accept(
    state: &AppState,
    user: &User,
    id: i64,
    accept: &Accept,
) -> Result<AcceptRun, ApiError> {
    let ids = accept.suggestions.ids()?;
    let narrowing = accept.narrowing();
    if ids.is_some()
        && (accept.status.is_some() || accept.needs_review.is_some() || narrowing.is_some())
    {
        return Err(ApiError::BadRequest(
            "pick Suggested Copies one by one, or narrow all of them, not both".to_owned(),
        ));
    }
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, id, Action::Edit, true).await?;
    lock_link(&mut tx, id).await?;
    let previous = sqlx::query_scalar!(
        r#"
        SELECT state AS "state: AcceptState" FROM suggested_copy_accepts
        WHERE collection_id = $1 FOR UPDATE
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?;
    let running = || {
        ApiError::Conflict(
            "the Collection's Suggested Copies are being accepted already".to_owned(),
        )
    };
    if previous == Some(AcceptState::Running) {
        return Err(running());
    }
    // A second start racing this one, with no row yet, waits on the row
    // this inserts, and then finds it running.
    let started_at = sqlx::query_scalar!(
        r#"
        INSERT INTO suggested_copy_accepts (collection_id, state) VALUES ($1, 'running')
        ON CONFLICT (collection_id) DO UPDATE SET
            state = 'running', started_at = now(), finished_at = NULL, error = NULL
        WHERE suggested_copy_accepts.state <> 'running'
        RETURNING started_at
        "#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(running)?;
    let carry_on = matches!(
        previous,
        Some(AcceptState::Failed | AcceptState::Interrupted)
    );
    // Carrying on keeps what was accepted; anything else starts afresh.
    let kept = sqlx::query_scalar!(
        r#"
        WITH dropped AS (
            DELETE FROM suggested_copy_accept_items
            WHERE collection_id = $1 AND NOT ($2 AND outcome = 'accepted')
        )
        SELECT suggested_copy_id FROM suggested_copy_accept_items
        WHERE collection_id = $1 AND $2 AND outcome = 'accepted'
        "#,
        id,
        carry_on,
    )
    .fetch_all(&mut *tx)
    .await?;
    let mut briefs = overview(&mut tx, id).await?;
    if let Some(narrowing) = &narrowing {
        let items = items(&mut tx, id, narrowing.q).await?;
        briefs.retain(|brief| {
            items
                .get(&brief.id)
                .is_some_and(|item| narrowing.takes(item))
        });
    }
    let candidates: Vec<i64> = match ids.as_deref() {
        None => briefs
            .iter()
            .filter(|brief| !brief.dismissed && brief.wanted(accept.status, accept.needs_review))
            .map(|brief| brief.id)
            .collect(),
        Some(ids) => {
            // Those named, in the list's order; one that is a Copy by now is
            // taken too, to be skipped and cleared up.
            let asked: HashSet<i64> = ids.iter().copied().collect();
            let mut named: Vec<i64> = briefs
                .iter()
                .map(|brief| brief.id)
                .filter(|id| asked.contains(id))
                .collect();
            let listed: HashSet<i64> = named.iter().copied().collect();
            named.extend(
                sqlx::query_scalar!(
                    "SELECT id FROM suggested_copies WHERE collection_id = $1 AND id = ANY ($2) \
                     ORDER BY id",
                    id,
                    ids,
                )
                .fetch_all(&mut *tx)
                .await?
                .into_iter()
                .filter(|id| !listed.contains(id)),
            );
            named
        }
    };
    let mut found = candidates.clone();
    found.extend(&kept);
    check_found(ids.as_deref(), &found)?;
    sqlx::query!(
        r#"
        INSERT INTO suggested_copy_accept_items (collection_id, suggested_copy_id, position)
        SELECT $1, t.id, $3 + t.n::integer
        FROM unnest($2::bigint[]) WITH ORDINALITY AS t (id, n)
        ON CONFLICT DO NOTHING
        "#,
        id,
        &candidates,
        i32::try_from(kept.len()).unwrap_or(i32::MAX),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        collection = id,
        user = user.id,
        suggestions = candidates.len(),
        carried_on = kept.len(),
        "started accepting suggested Copies"
    );
    // The run as it starts is read and published before the run is spawned:
    // once it is going, a read can see its progress, or find it finished
    // (#318).
    let started = load_run(&state.db, id).await;
    if let Ok(run) = &started {
        announce_run(state, id, run);
    }
    let task = state.clone();
    let user = user.clone();
    // One Change set, carried on from the request that started it.
    let author = history::current().carried_on(history::Run::SuggestedCopies);
    tokio::spawn(history::scope(author, async move {
        run(task, user, id, started_at).await
    }));
    Ok(started?)
}

/// Mark the accepting the server was doing when it last stopped as
/// interrupted, at startup. Starting it again carries on.
pub async fn interrupt_running(db: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE suggested_copy_accepts
        SET state = 'interrupted', finished_at = now(),
            error = 'the server stopped while it ran: start it again to carry on'
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

/// The run that started at `started_at`, accepting the Collection
/// `collection_id`'s suggestions as `user`, batch by batch; its row says
/// how it ended.
async fn run(state: AppState, user: User, collection_id: i64, started_at: DateTime<Utc>) {
    let accepted = accept_all(&state, &user, collection_id, started_at).await;
    // Copies accepted into a Location mapped to another folder (#88) have
    // pushes to make.
    crate::discogs::push::kick(&state);
    let (ended, error) = match accepted {
        Ok(()) => (AcceptState::Finished, None),
        Err(Refusal::Overtaken) => {
            tracing::info!(
                collection = collection_id,
                "stopped accepting suggested Copies: the Collection was unlinked or linked again"
            );
            return;
        }
        Err(Refusal::Stop(ApiError::Internal(error))) => {
            tracing::error!(
                collection = collection_id,
                error = format!("{error:#}"),
                "accepting suggested Copies failed"
            );
            (
                AcceptState::Failed,
                Some("the server failed: its log says why".to_owned()),
            )
        }
        Err(Refusal::Stop(error)) => (AcceptState::Failed, Some(error.to_string())),
        Err(Refusal::Skip(reason)) => (AcceptState::Failed, Some(reason)),
    };
    let written = sqlx::query!(
        r#"
        UPDATE suggested_copy_accepts SET state = $3, error = $4, finished_at = now()
        WHERE collection_id = $1 AND started_at = $2 AND state = 'running'
        "#,
        collection_id,
        started_at,
        ended as AcceptState,
        error,
    )
    .execute(&state.db)
    .await;
    match written {
        Ok(done) if done.rows_affected() == 0 => return,
        Ok(_) => {}
        Err(error) => {
            tracing::error!(
                collection = collection_id,
                error = %error,
                "couldn't record how accepting suggested Copies ended"
            );
            return;
        }
    }
    if let Ok(run) = load_run(&state.db, collection_id).await {
        tracing::info!(
            collection = collection_id,
            user = user.id,
            state = ?run.state,
            accepted = run.accepted,
            skipped = run.skipped,
            "accepted suggested Copies"
        );
    }
    publish_run(&state, collection_id).await;
}

/// Accept the run's pending suggestions, [`ACCEPT_BATCH`] at a time,
/// publishing after each batch.
async fn accept_all(
    state: &AppState,
    user: &User,
    collection_id: i64,
    started_at: DateTime<Utc>,
) -> Result<(), Refusal> {
    loop {
        let batch = sqlx::query!(
            r#"
            SELECT i.suggested_copy_id, s.discogs_release_id AS "discogs_release_id?"
            FROM suggested_copy_accept_items i
            JOIN suggested_copy_accepts a
                ON a.collection_id = i.collection_id AND a.started_at = $2
                AND a.state = 'running'
            LEFT JOIN suggested_copies s
                ON s.id = i.suggested_copy_id AND s.collection_id = i.collection_id
            WHERE i.collection_id = $1 AND i.outcome = 'pending'
            ORDER BY i.position
            LIMIT $3
            "#,
            collection_id,
            started_at,
            ACCEPT_BATCH,
        )
        .fetch_all(&state.db)
        .await?;
        if batch.is_empty() {
            return Ok(());
        }
        let mut accepted = 0;
        let mut stopped = None;
        for item in batch {
            let outcome = match item.discogs_release_id {
                Some(discogs_id) => {
                    accept_one(
                        state,
                        user,
                        collection_id,
                        item.suggested_copy_id,
                        discogs_id,
                        started_at,
                    )
                    .await
                }
                None => Err(gone()),
            };
            match outcome {
                Ok(()) => accepted += 1,
                Err(Refusal::Skip(reason)) => {
                    skip(
                        state,
                        collection_id,
                        item.suggested_copy_id,
                        started_at,
                        &reason,
                    )
                    .await?;
                }
                Err(stop) => {
                    stopped = Some(stop);
                    break;
                }
            }
        }
        if accepted > 0 {
            state
                .events
                .publish(LiveEvent::SuggestedCopiesChanged { collection_id });
        }
        if let Some(stop) = stopped {
            return Err(stop);
        }
        publish_run(state, collection_id).await;
    }
}

/// Record that the run skipped `suggestion`, for `reason`.
async fn skip(
    state: &AppState,
    collection_id: i64,
    suggestion: i64,
    started_at: DateTime<Utc>,
    reason: &str,
) -> Result<(), Refusal> {
    let written = sqlx::query!(
        r#"
        UPDATE suggested_copy_accept_items i
        SET outcome = 'skipped', reason = $4, done_at = now()
        FROM suggested_copy_accepts a
        WHERE i.collection_id = $1 AND i.suggested_copy_id = $2
            AND a.collection_id = i.collection_id AND a.started_at = $3
            AND a.state = 'running'
        "#,
        collection_id,
        suggestion,
        started_at,
        reason,
    )
    .execute(&state.db)
    .await?;
    if written.rows_affected() == 0 {
        return Err(Refusal::Overtaken);
    }
    Ok(())
}

/// The Release linked to the Discogs release `discogs_id`, if any.
async fn linked_release(state: &AppState, discogs_id: i64) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar!("SELECT id FROM releases WHERE discogs_id = $1", discogs_id)
        .fetch_optional(&state.db)
        .await
}

fn gone() -> Refusal {
    Refusal::Skip(
        "it is gone: accepted meanwhile, or no longer in the Discogs collection".to_owned(),
    )
}

/// The Release the suggestion's Copy is of: the one linked to its Discogs
/// release, or one created from the release as fetched. Whether it was
/// created.
async fn release_for(
    state: &AppState,
    suggestion: i64,
    discogs_id: i64,
) -> Result<(i64, bool), Refusal> {
    if let Some(release) = linked_release(state, discogs_id).await? {
        return Ok((release, false));
    }
    let fetched = sqlx::query!(
        "SELECT release_document, release_error FROM suggested_copies WHERE id = $1",
        suggestion,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(gone)?;
    let Some(document) = fetched.release_document else {
        return Err(Refusal::Skip(match fetched.release_error {
            Some(error) => format!("its Discogs release couldn't be fetched: {error}"),
            None => "its Discogs release hasn't been fetched yet: let the import finish, or run \
                     it again"
                .to_owned(),
        }));
    };
    let parsed: model::Release = serde_json::from_value(document.clone()).map_err(|error| {
        tracing::warn!(discogs_release = discogs_id, error = %error, "a fetched Discogs release doesn't parse");
        Refusal::Skip("its Discogs release, as fetched, doesn't parse".to_owned())
    })?;
    let upstream = mapping::upstream(&parsed, None);
    match pull::create(
        &state.db,
        &state.musicbrainz,
        &ExternalId::Discogs(discogs_id),
        &document,
        &[],
        &upstream,
    )
    .await
    {
        Ok((release, pulled)) => {
            for artist_id in pulled.changed_artists() {
                state.events.publish(LiveEvent::ArtistChanged { artist_id });
            }
            for &artist_id in &pulled.linked_artists {
                crate::holdings::retag::changed(
                    state,
                    crate::holdings::retag::Changed::Artist(artist_id),
                );
            }
            state.events.publish(LiveEvent::ReleaseChanged {
                release_id: release.id,
            });
            tracing::info!(
                release = release.id,
                discogs_release = discogs_id,
                "created a Release from Discogs for a suggested Copy"
            );
            Ok((release.id, true))
        }
        // Created meanwhile, by another suggestion of it or another
        // Collection's.
        Err(ApiError::Conflict(message)) => match linked_release(state, discogs_id).await? {
            Some(release) => Ok((release, false)),
            None => Err(Refusal::Skip(message)),
        },
        Err(ApiError::BadRequest(message)) => Err(Refusal::Skip(format!(
            "its Discogs release doesn't fit a Release: {message}"
        ))),
        Err(error) => Err(Refusal::Stop(error)),
    }
}

/// Accept `suggestion` as a Copy, recording it among the results of the
/// run that started at `started_at` in the same transaction, so a Copy
/// made is never left recorded as pending.
async fn accept_one(
    state: &AppState,
    user: &User,
    collection_id: i64,
    suggestion: i64,
    discogs_id: i64,
    started_at: DateTime<Utc>,
) -> Result<(), Refusal> {
    // What it matches now: a Copy to link, or nothing sure.
    let brief = overview(&mut *state.db.acquire().await?, collection_id)
        .await?
        .into_iter()
        .find(|brief| brief.id == suggestion);
    if let Some(brief) = brief {
        if let Some(copy) = brief.matching.link {
            return link_one(state, user, collection_id, suggestion, copy, started_at).await;
        }
        if brief.matching.unsure {
            return Err(Refusal::Skip(UNSURE.to_owned()));
        }
    }
    let (release_id, release_created) = release_for(state, suggestion, discogs_id).await?;
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, collection_id, Action::Edit, true).await?;
    lock_link(&mut tx, collection_id).await?;
    // Read without a lock, to find what to lock first.
    let location_id = sqlx::query_scalar!(
        "SELECT location_id FROM suggested_copies WHERE id = $1 AND collection_id = $2",
        suggestion,
        collection_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(gone)?;
    sqlx::query_scalar!(
        "SELECT id FROM releases WHERE id = $1 FOR SHARE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Refusal::Skip("its Release was deleted meanwhile".to_owned()))?;
    if let Some(location) = location_id {
        locations::require(&mut tx, location).await?;
    }
    let row = sqlx::query!(
        r#"
        SELECT discogs_instance_id, discogs_release_id, discogs_folder_id, location_id,
               media_condition AS "media_condition: Condition",
               sleeve_condition AS "sleeve_condition: SleeveCondition",
               sleeve_type, notes, problems AS "problems: Json<Vec<Problem>>"
        FROM suggested_copies WHERE id = $1
        FOR UPDATE
        "#,
        suggestion,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(gone)?;
    if row.location_id != location_id || row.discogs_release_id != discogs_id {
        return Err(Refusal::Skip(
            "it was changed meanwhile: accept it again".to_owned(),
        ));
    }
    let taken = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM copies WHERE discogs_instance_id = $1) AS "taken!""#,
        row.discogs_instance_id,
    )
    .fetch_one(&mut *tx)
    .await?;
    if !taken {
        let media = sqlx::query_scalar!(
            "SELECT id FROM media WHERE release_id = $1 ORDER BY position",
            release_id
        )
        .fetch_all(&mut *tx)
        .await?;
        let input = NewCopy {
            kind: CopyKind::Physical,
            collection_id,
            release_id,
            location_id: row.location_id,
            sleeve_condition: row.sleeve_condition,
            sleeve_type: row.sleeve_type.clone(),
            missing_parts: Vec::new(),
            notes: row.notes.clone(),
            discogs_folder_id: row.discogs_folder_id,
            discs: media
                .into_iter()
                .map(|medium_id| DiscInput {
                    medium_id,
                    media_condition: row.media_condition,
                    missing: false,
                    matrix: None,
                    mastering_sid: None,
                    mould_sid: None,
                })
                .collect(),
        };
        match copies::create_in(&mut tx, user, &input, Some(row.discogs_instance_id)).await {
            Ok(copy) => {
                // The Copy has its item's values: the two are in step on
                // every field Discurator could read, so a change on either
                // side from now on is a push, a pull or a conflict (#999).
                let account = sqlx::query_scalar!(
                    "SELECT discogs_user_id FROM discogs_accounts WHERE collection_id = $1",
                    collection_id
                )
                .fetch_one(&mut *tx)
                .await?;
                let fields = accounts::kept_fields(&mut tx, collection_id).await?;
                let values: Vec<_> = sync::suggested_values(
                    row.discogs_folder_id,
                    row.media_condition,
                    row.sleeve_condition,
                    row.sleeve_type.as_deref(),
                    row.notes.as_deref(),
                    &row.problems.0,
                    &fields,
                )
                .into_iter()
                .collect();
                sync::agreed(&mut tx, copy.id, account, row.discogs_instance_id, &values).await?;
                sqlx::query!("DELETE FROM suggested_copies WHERE id = $1", suggestion)
                    .execute(&mut *tx)
                    .await?;
                let recorded = sqlx::query!(
                    r#"
                    UPDATE suggested_copy_accept_items i
                    SET outcome = 'accepted', copy_id = $3, release_id = $4,
                        release_created = $5, done_at = now()
                    FROM suggested_copy_accepts a
                    WHERE i.collection_id = $1 AND i.suggested_copy_id = $2
                        AND a.collection_id = i.collection_id AND a.started_at = $6
                        AND a.state = 'running'
                    "#,
                    collection_id,
                    suggestion,
                    copy.id,
                    release_id,
                    release_created,
                    started_at,
                )
                .execute(&mut *tx)
                .await?;
                if recorded.rows_affected() == 0 {
                    return Err(Refusal::Overtaken);
                }
                tx.commit().await?;
                state.events.publish(LiveEvent::CopyChanged {
                    copy_id: copy.id,
                    collection_id,
                    location_id: copy.location_id,
                    release_id,
                });
                return Ok(());
            }
            Err(ApiError::BadRequest(message)) => return Err(Refusal::Skip(message)),
            Err(ApiError::Internal(error)) if instance_taken(&error) => {}
            Err(error) => return Err(Refusal::Stop(error)),
        }
    }
    // A Copy is the item already: the suggestion is left over.
    drop(tx);
    sqlx::query!("DELETE FROM suggested_copies WHERE id = $1", suggestion)
        .execute(&state.db)
        .await?;
    Err(Refusal::Skip(
        "a Copy is this Discogs item already".to_owned(),
    ))
}

/// Why an unsure suggestion is skipped.
const UNSURE: &str = "it may be one of the Collection's Copies: pick the Copy it is, or New Copy";

/// Accept `suggestion` by linking the Copy `copy_id` to its item (and the
/// Copy's Release to its Discogs release, when that has none), recording
/// it among the run's results in the same transaction; then reconcile the
/// item's values with the Copy's, as a pull does.
async fn link_one(
    state: &AppState,
    user: &User,
    collection_id: i64,
    suggestion: i64,
    copy_id: i64,
    started_at: DateTime<Utc>,
) -> Result<(), Refusal> {
    let changed = || Refusal::Skip("it was changed meanwhile: accept it again".to_owned());
    let mut tx = state.db.begin().await?;
    require(&mut tx, user, collection_id, Action::Edit, true).await?;
    lock_link(&mut tx, collection_id).await?;
    // A Copy's Release never changes: read it to lock it first.
    let release_id = sqlx::query_scalar!("SELECT release_id FROM copies WHERE id = $1", copy_id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| Refusal::Skip("its Copy was deleted meanwhile".to_owned()))?;
    let release_discogs_id = sqlx::query_scalar!(
        "SELECT discogs_id FROM releases WHERE id = $1 FOR UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Refusal::Skip("its Copy was deleted meanwhile".to_owned()))?;
    let copy = sqlx::query!(
        r#"
        SELECT collection_id, location_id, discogs_instance_id,
               EXISTS (SELECT 1 FROM discogs_pushes p
                       WHERE p.copy_id = copies.id AND p.kind = 'update'
                           AND p.state IN ('pending', 'running')) AS "pushing!"
        FROM copies WHERE id = $1
        FOR UPDATE
        "#,
        copy_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| Refusal::Skip("its Copy was deleted meanwhile".to_owned()))?;
    if copy.collection_id != collection_id || copy.discogs_instance_id.is_some() || copy.pushing {
        return Err(changed());
    }
    let mut history = history::Tracker::of(&mut tx, history::Kind::Release, &[release_id]).await?;
    history
        .before(&mut tx, history::Kind::Copy, &[copy_id])
        .await?;
    let item = sqlx::query!(
        r#"
        SELECT discogs_instance_id, discogs_release_id, discogs_folder_id, release_document,
               media_condition AS "media_condition: Condition",
               sleeve_condition AS "sleeve_condition: SleeveCondition",
               sleeve_type, notes, problems AS "problems: Json<Vec<Problem>>"
        FROM suggested_copies WHERE id = $1 AND collection_id = $2
        FOR UPDATE
        "#,
        suggestion,
        collection_id,
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(gone)?;
    // Matched again, under the locks.
    let still = overview(&mut tx, collection_id)
        .await?
        .into_iter()
        .find(|brief| brief.id == suggestion)
        .and_then(|brief| brief.matching.link);
    if still != Some(copy_id) {
        return Err(changed());
    }
    let release_linked = match release_discogs_id {
        Some(linked) if linked == item.discogs_release_id => false,
        Some(_) => return Err(changed()),
        None => {
            sqlx::query!(
                "UPDATE releases SET discogs_id = $2, updated_at = now(), revision = revision + 1 \
                 WHERE id = $1 AND discogs_id IS NULL",
                release_id,
                item.discogs_release_id,
            )
            .execute(&mut *tx)
            .await
            .map_err(|error| match &error {
                sqlx::Error::Database(db) if db.constraint() == Some("releases_discogs_id") => {
                    Refusal::Skip(
                        "another Release was linked to its Discogs release meanwhile".to_owned(),
                    )
                }
                _ => error.into(),
            })?;
            if let Some(document) = &item.release_document {
                snapshots::store(
                    &mut *tx,
                    release_id,
                    &ExternalId::Discogs(item.discogs_release_id),
                    document,
                )
                .await?;
            }
            true
        }
    };
    let linked = sqlx::query!(
        r#"
        UPDATE copies
        SET discogs_instance_id = $2,
            -- A Copy without a folder takes the item's, as a push adding it does.
            discogs_folder_id = coalesce(discogs_folder_id, $3),
            revision = revision + (discogs_folder_id IS NULL AND $3::bigint IS NOT NULL)::int,
            updated_at = now()
        WHERE id = $1 AND discogs_instance_id IS NULL
        "#,
        copy_id,
        item.discogs_instance_id,
        item.discogs_folder_id,
    )
    .execute(&mut *tx)
    .await;
    match linked {
        Ok(_) => {}
        Err(sqlx::Error::Database(db))
            if db.constraint() == Some(copies::COPIES_DISCOGS_INSTANCE) =>
        {
            drop(tx);
            sqlx::query!("DELETE FROM suggested_copies WHERE id = $1", suggestion)
                .execute(&state.db)
                .await?;
            return Err(Refusal::Skip(
                "a Copy is this Discogs item already".to_owned(),
            ));
        }
        Err(error) => return Err(error.into()),
    }
    sqlx::query!("DELETE FROM suggested_copies WHERE id = $1", suggestion)
        .execute(&mut *tx)
        .await?;
    let recorded = sqlx::query!(
        r#"
        UPDATE suggested_copy_accept_items i
        SET outcome = 'accepted', copy_id = $3, release_id = $4, release_created = false,
            copy_linked = true, done_at = now()
        FROM suggested_copy_accepts a
        WHERE i.collection_id = $1 AND i.suggested_copy_id = $2
            AND a.collection_id = i.collection_id AND a.started_at = $5
            AND a.state = 'running'
        "#,
        collection_id,
        suggestion,
        copy_id,
        release_id,
        started_at,
    )
    .execute(&mut *tx)
    .await?;
    if recorded.rows_affected() == 0 {
        return Err(Refusal::Overtaken);
    }
    let account = sqlx::query_scalar!(
        "SELECT discogs_user_id FROM discogs_accounts WHERE collection_id = $1",
        collection_id
    )
    .fetch_one(&mut *tx)
    .await?;
    let fields = accounts::kept_fields(&mut tx, collection_id).await?;
    history.record(&mut tx).await?;
    tx.commit().await?;
    tracing::info!(
        collection = collection_id,
        copy = copy_id,
        release = release_id,
        release_linked,
        "linked a Copy to its Discogs item"
    );
    if release_linked {
        state
            .events
            .publish(LiveEvent::ReleaseChanged { release_id });
    }
    // The item's values against the Copy's: what differs is a conflict.
    let remote = sync::suggested_values(
        item.discogs_folder_id,
        item.media_condition,
        item.sleeve_condition,
        item.sleeve_type.as_deref(),
        item.notes.as_deref(),
        &item.problems.0,
        &fields,
    );
    let mut location_id = copy.location_id;
    match sync::reconcile(
        &state.db,
        collection_id,
        account,
        copy_id,
        item.discogs_instance_id,
        &remote,
        sync::By::Pull {
            push_waiting: false,
        },
    )
    .await
    {
        Ok(Some(reconciled)) => {
            location_id = reconciled.location_id;
            if reconciled.conflicts_changed {
                state
                    .events
                    .publish(LiveEvent::DiscogsConflictsChanged { collection_id });
            }
        }
        Ok(None) => {}
        // The next pull does it.
        Err(error) => tracing::warn!(
            collection = collection_id,
            copy = copy_id,
            error = %error,
            "couldn't reconcile a linked Copy with its Discogs item"
        ),
    }
    state.events.publish(LiveEvent::CopyChanged {
        copy_id,
        collection_id,
        location_id,
        release_id,
    });
    Ok(())
}

/// Whether `error` is the unique index on Copies' Discogs items refusing a
/// second Copy of one.
fn instance_taken(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<sqlx::Error>(),
        Some(sqlx::Error::Database(db)) if db.constraint() == Some(copies::COPIES_DISCOGS_INSTANCE)
    )
}
