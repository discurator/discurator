//! Artists: the performers and groups Releases and Tracks are credited to.
//!
//! An Artist's name is a [`Text`], so a Japanese Artist keeps its Original
//! and its romanisations side by side. Its sort name is one plain string:
//! it only decides the order of lists, and paging needs one order that holds
//! for every User whatever form of the name they are shown. It defaults to
//! the name's Original.
//!
//! Search matches any name form (the Original, every Variant and the sort
//! name), ignoring case and accents, as a substring or by pg_trgm word
//! similarity, so partial and slightly misspelt input finds the Artist.
//!
//! An Artist can't be deleted while an Artist credit names it
//! ([`crate::artist_credits`]).

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{Acquire, PgExecutor, PgPool, Postgres};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    error::ApiError,
    history, listing,
    releases::PartialDate,
    revision::Expected,
    text::{self, Text, TextId, Variant},
};

/// The longest sort name, in characters.
pub const SORT_NAME_MAX_CHARS: usize = 500;

/// The longest search, in characters.
pub const QUERY_MAX_CHARS: usize = 200;

/// The most Artists one page holds.
pub const PAGE_MAX: i64 = 200;

/// A performer or group that Releases and Tracks are credited to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct Artist {
    pub id: i64,
    pub name: Text,
    /// What lists are ordered by, such as "Beatles, The" or "Utada,
    /// Hikaru".
    #[schema(example = "Utada, Hikaru")]
    pub sort_name: String,
    /// The MusicBrainz artist it is, if known. No two Artists share one.
    pub musicbrainz_id: Option<Uuid>,
    /// The Discogs artist it is, if known. No two Artists share one.
    #[schema(example = 52616)]
    pub discogs_id: Option<i64>,
    /// What kind of artist it is (#867); `null` while unknown.
    pub artist_type: Option<ArtistType>,
    /// Where it is from, as MusicBrainz names it: a city or a country.
    #[schema(example = "New York")]
    pub area: Option<String>,
    /// An ISO 3166-1 alpha-2 code.
    #[schema(example = "JP")]
    pub country: Option<String>,
    /// When it began: a person's birth, a group's forming.
    pub begin_date: Option<PartialDate>,
    /// When it ended: a person's death, a group's breaking up.
    pub end_date: Option<PartialDate>,
    /// What tells it apart from others of its name.
    #[schema(example = "Japanese singer-songwriter")]
    pub disambiguation: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// How many times it has been saved: 1 when created, and one more with
    /// each change. Its `ETag` is this, quoted. Send that back as `If-Match`
    /// when replacing it, and the save is refused (412) if anyone changed it
    /// in between.
    #[schema(example = 3)]
    pub revision: i64,
}

/// Which Artist something is about, such as the one that already has a
/// MusicBrainz or Discogs artist ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistRef {
    pub id: i64,
    pub name: Text,
}

/// An Artist to create, or everything about one to replace.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "name": {"original": "宇多田ヒカル", "variants": [{"tag": "ja-Latn", "value": "Utada Hikaru"}]},
    "sort_name": "Utada, Hikaru",
    "musicbrainz_id": "6b1e8a2c-9a4a-4b16-8a64-0b2b1a0d6f3e",
    "discogs_id": 52616,
}))]
pub struct ArtistInput {
    pub name: Text,
    /// What lists are ordered by; trimmed, at most 500 characters. Left out
    /// or `null`, it is the name's Original.
    #[serde(default)]
    pub sort_name: Option<String>,
    /// The MusicBrainz artist it is. Left out or `null`, none.
    #[serde(default)]
    pub musicbrainz_id: Option<Uuid>,
    /// The Discogs artist it is, a positive integer. Left out or `null`,
    /// none.
    #[serde(default)]
    pub discogs_id: Option<i64>,
    /// Its details (#867). Each left out keeps the Artist's own (none for a
    /// new one), so a client that doesn't know them keeps them; `null`
    /// clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<ArtistType>)]
    pub artist_type: Option<Option<ArtistType>>,
    /// At most 200 characters.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub area: Option<Option<String>>,
    /// An ISO 3166-1 alpha-2 code, in either case.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub country: Option<Option<String>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<PartialDate>)]
    pub begin_date: Option<Option<PartialDate>>,
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<PartialDate>)]
    pub end_date: Option<Option<PartialDate>>,
    /// At most 200 characters.
    #[serde(default, deserialize_with = "nullable")]
    #[schema(value_type = Option<String>)]
    pub disambiguation: Option<Option<String>>,
}

impl ArtistInput {
    /// An Artist of these names and links, with no details.
    pub fn new(
        name: Text,
        sort_name: Option<String>,
        musicbrainz_id: Option<Uuid>,
        discogs_id: Option<i64>,
    ) -> Self {
        Self {
            name,
            sort_name,
            musicbrainz_id,
            discogs_id,
            artist_type: None,
            area: None,
            country: None,
            begin_date: None,
            end_date: None,
            disambiguation: None,
        }
    }
}

/// What kind of artist an Artist is, as MusicBrainz has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "artist_type", rename_all = "snake_case")]
pub enum ArtistType {
    Person,
    Group,
    Orchestra,
    Choir,
    Character,
    Other,
}

impl ArtistType {
    /// A MusicBrainz artist's `type`.
    pub fn from_musicbrainz(kind: &str) -> Option<Self> {
        match kind.trim().to_ascii_lowercase().as_str() {
            "" => None,
            "person" => Some(Self::Person),
            "group" => Some(Self::Group),
            "orchestra" => Some(Self::Orchestra),
            "choir" => Some(Self::Choir),
            "character" => Some(Self::Character),
            _ => Some(Self::Other),
        }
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

/// Which part of a list to return.
#[derive(Debug, Clone, Copy)]
pub struct Page {
    pub limit: i64,
    pub offset: i64,
}

impl Page {
    pub const DEFAULT_LIMIT: i64 = 50;

    /// A page, checked: `BadRequest` unless `limit` is 1 to [`PAGE_MAX`] and
    /// `offset` isn't negative.
    pub fn new(limit: Option<i64>, offset: Option<i64>) -> Result<Self, ApiError> {
        let limit = limit.unwrap_or(Self::DEFAULT_LIMIT);
        let offset = offset.unwrap_or(0);
        if !(1..=PAGE_MAX).contains(&limit) {
            return Err(ApiError::BadRequest(format!(
                "limit must be from 1 to {PAGE_MAX}"
            )));
        }
        if offset < 0 {
            return Err(ApiError::BadRequest(
                "offset must not be negative".to_owned(),
            ));
        }
        Ok(Self { limit, offset })
    }
}

/// A page of Artists, and how many there are in all.
#[derive(Debug, Serialize, ToSchema)]
pub struct ArtistPage {
    pub artists: Vec<Artist>,
    /// How many Artists the whole list (or search) has.
    pub total: i64,
    /// For each Artist in `artists`, in the same order: its Releases and
    /// Copies in the list's scope (#263).
    pub counts: Vec<crate::artist_list::ArtistCounts>,
    /// For each Artist in `artists`, in the same order: the source it has
    /// a Suggested link waiting for, if any (#709).
    #[schema(required = false)]
    pub suggested_links: Vec<Option<crate::snapshots::Source>>,
}

/// The longest area or disambiguation, in characters.
pub const DETAIL_MAX_CHARS: usize = 200;

/// An `artists` row, before its name is loaded.
struct Row {
    id: i64,
    name_id: TextId,
    sort_name: String,
    musicbrainz_id: Option<Uuid>,
    discogs_id: Option<i64>,
    artist_type: Option<ArtistType>,
    area: Option<String>,
    country: Option<String>,
    begin_date: Option<PartialDate>,
    end_date: Option<PartialDate>,
    disambiguation: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    revision: i64,
}

/// The Artists `rows` are, in the same order, with their names loaded in
/// one query.
async fn with_names(db: impl PgExecutor<'_>, rows: Vec<Row>) -> sqlx::Result<Vec<Artist>> {
    let ids: Vec<TextId> = rows.iter().map(|row| row.name_id).collect();
    let mut names = text::store::load_many(db, &ids).await?;
    rows.into_iter()
        .map(|row| {
            let name = names.remove(&row.name_id).ok_or(sqlx::Error::RowNotFound)?;
            Ok(Artist {
                id: row.id,
                name,
                sort_name: row.sort_name,
                musicbrainz_id: row.musicbrainz_id,
                discogs_id: row.discogs_id,
                artist_type: row.artist_type,
                area: row.area,
                country: row.country,
                begin_date: row.begin_date,
                end_date: row.end_date,
                disambiguation: row.disambiguation,
                created_at: row.created_at,
                updated_at: row.updated_at,
                revision: row.revision,
            })
        })
        .collect()
}

/// A page of every Artist, by sort name ignoring case.
pub async fn list(db: &PgPool, page: Page) -> sqlx::Result<ArtistPage> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT id, name_id AS "name_id: TextId", sort_name, musicbrainz_id, discogs_id,
               artist_type AS "artist_type: ArtistType", area, country,
               begin_date AS "begin_date: PartialDate", end_date AS "end_date: PartialDate",
               disambiguation, created_at, updated_at, revision
        FROM artists
        ORDER BY lower(sort_name), id
        LIMIT $1 OFFSET $2
        "#,
        page.limit,
        page.offset,
    )
    .fetch_all(db)
    .await?;
    let total = sqlx::query_scalar!(r#"SELECT count(*) AS "count!" FROM artists"#)
        .fetch_one(db)
        .await?;
    Ok(ArtistPage {
        artists: with_names(db, rows).await?,
        total,
        counts: Vec::new(),
        suggested_links: Vec::new(),
    })
}

/// A page of the Artists with a name form (Original, Variant or sort name)
/// that contains `query` ignoring case, or is similar to it word by word;
/// best matches first, then by sort name. `BadRequest` for a query longer
/// than [`QUERY_MAX_CHARS`]; one that is empty once trimmed lists every
/// Artist.
pub async fn search(db: &PgPool, query: &str, page: Page) -> Result<ArtistPage, ApiError> {
    let mut conn = db.acquire().await?;
    // Folded and escaped as Release and Copy search have it.
    let Some(search) = listing::Search::new(&mut conn, Some(query)).await? else {
        drop(conn);
        return Ok(list(db, page).await?);
    };
    // Each name form is its own branch, so each can use its trigram index,
    // which is over the form as `search_fold` has it, stored beside it. A
    // substring match scores 1, above any merely similar form. The page and
    // the total come from the one `matched`, so they can't disagree.
    let found = sqlx::query!(
        r#"
        WITH forms (artist_id, form) AS (
            SELECT a.id, t.original_folded FROM artists a JOIN texts t ON t.id = a.name_id
            UNION ALL
            SELECT a.id, v.value_folded
            FROM artists a JOIN text_variants v ON v.text_id = a.name_id
            UNION ALL
            SELECT a.id, a.sort_name_folded FROM artists a
        ), matched AS (
            SELECT artist_id,
                   max(CASE WHEN form LIKE $2 THEN 1 ELSE word_similarity($1, form) END) AS score
            FROM forms
            WHERE form LIKE $2 OR $1 <% form
            GROUP BY artist_id
        )
        SELECT ARRAY(
                   SELECT m.artist_id
                   FROM matched m JOIN artists a ON a.id = m.artist_id
                   ORDER BY m.score DESC, lower(a.sort_name), a.id
                   LIMIT $3 OFFSET $4
               ) AS "ids!",
               (SELECT count(*) FROM matched) AS "total!"
        "#,
        search.folded,
        search.contains,
        page.limit,
        page.offset,
    )
    .fetch_one(&mut *conn)
    .await?;
    let mut artists = get_many(&mut conn, &found.ids).await?;
    Ok(ArtistPage {
        artists: found
            .ids
            .iter()
            .filter_map(|id| artists.remove(id))
            .collect(),
        total: found.total,
        counts: Vec::new(),
        suggested_links: Vec::new(),
    })
}

pub async fn get(db: &PgPool, id: i64) -> sqlx::Result<Option<Artist>> {
    let mut conn = db.acquire().await?;
    Ok(get_many(&mut conn, &[id]).await?.remove(&id))
}

/// Several Artists by id, such as everyone in a set of Artist credits. Ids
/// with no Artist are missing from the map.
pub async fn get_many(
    db: &mut sqlx::PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Artist>> {
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT id, name_id AS "name_id: TextId", sort_name, musicbrainz_id, discogs_id,
               artist_type AS "artist_type: ArtistType", area, country,
               begin_date AS "begin_date: PartialDate", end_date AS "end_date: PartialDate",
               disambiguation, created_at, updated_at, revision
        FROM artists
        WHERE id = ANY ($1)
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?;
    let artists = with_names(&mut *db, rows).await?;
    Ok(artists
        .into_iter()
        .map(|artist| (artist.id, artist))
        .collect())
}

/// What an [`ArtistInput`] stores, once checked.
struct Checked {
    sort_name: String,
    musicbrainz_id: Option<Uuid>,
    discogs_id: Option<i64>,
    /// Each `None` when left out (kept); the details as checked.
    area: Option<Option<String>>,
    country: Option<Option<String>>,
    disambiguation: Option<Option<String>>,
}

fn check(input: &ArtistInput) -> Result<Checked, ApiError> {
    let sort_name = match &input.sort_name {
        None => input.name.original().to_owned(),
        Some(sort_name) => text::normalise(sort_name)
            .ok_or_else(|| ApiError::BadRequest("the sort name is empty".to_owned()))?,
    };
    if sort_name.chars().count() > SORT_NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the sort name is longer than {SORT_NAME_MAX_CHARS} characters"
        )));
    }
    if sort_name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the sort name has control characters".to_owned(),
        ));
    }
    if input.discogs_id.is_some_and(|id| id <= 0) {
        return Err(ApiError::BadRequest(
            "a Discogs artist ID is a positive integer".to_owned(),
        ));
    }
    let detail = |value: &Option<Option<String>>, what: &str| {
        value
            .as_ref()
            .map(|value| crate::releases::plain(value.as_deref(), what, DETAIL_MAX_CHARS, false))
            .transpose()
    };
    let country = match &input.country {
        None => None,
        Some(country) => Some(match country.as_deref().and_then(text::normalise) {
            None => None,
            Some(code) => {
                let code = code.to_ascii_uppercase();
                if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) {
                    return Err(ApiError::BadRequest(format!(
                        "the country {code:?} is not an ISO 3166-1 alpha-2 code, such as JP or GB"
                    )));
                }
                Some(code)
            }
        }),
    };
    Ok(Checked {
        sort_name,
        musicbrainz_id: input.musicbrainz_id,
        discogs_id: input.discogs_id,
        area: detail(&input.area, "area")?,
        country,
        disambiguation: detail(&input.disambiguation, "disambiguation")?,
    })
}

/// Create an Artist. `BadRequest` for a bad sort name or Discogs ID, and
/// `Conflict` when another Artist has its MusicBrainz or Discogs ID.
///
/// `db` is a pool, or a connection in a transaction, which this joins with a
/// savepoint.
pub async fn create<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    input: &ArtistInput,
) -> Result<Artist, ApiError> {
    let checked = check(input)?;
    let mut tx = db.begin().await?;
    link_held(&mut tx, None, &checked).await?;
    let name_id = text::store::insert(&mut *tx, &input.name).await?;
    let id = sqlx::query_scalar!(
        r#"
        INSERT INTO artists (id, name_id, sort_name, musicbrainz_id, discogs_id,
                             artist_type, area, country, begin_date, end_date, disambiguation)
        OVERRIDING SYSTEM VALUE
        VALUES (coalesce($5, nextval(pg_get_serial_sequence('artists', 'id'))), $1, $2, $3, $4,
                $6, $7, $8, $9, $10, $11)
        RETURNING id
        "#,
        name_id as TextId,
        checked.sort_name,
        checked.musicbrainz_id,
        checked.discogs_id,
        history::restore::id(history::Kind::Artist),
        input.artist_type.flatten() as Option<ArtistType>,
        checked.area.clone().flatten(),
        checked.country.clone().flatten(),
        input.begin_date.clone().flatten().map(String::from),
        input.end_date.clone().flatten().map(String::from),
        checked.disambiguation.clone().flatten(),
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(|error| external_id_taken(error, &checked))?;
    history::Tracker::of_created(history::Kind::Artist, &[id])
        .record(&mut tx)
        .await?;
    let artist = get_many(&mut tx, &[id]).await?.remove(&id);
    tx.commit().await?;
    artist.ok_or_else(|| sqlx::Error::RowNotFound.into())
}

/// Replace everything about the Artist `id` with `input`, if it exists.
/// Errors as for [`create`], and `PreconditionFailed` when `expected`
/// doesn't hold.
///
/// `db` is a pool, or a connection in a transaction, which this joins with a
/// savepoint.
pub async fn replace<'c>(
    db: impl Acquire<'c, Database = Postgres>,
    id: i64,
    input: &ArtistInput,
    expected: Expected<'_>,
) -> Result<Option<Artist>, ApiError> {
    let checked = check(input)?;
    let mut tx = db.begin().await?;
    let Some(current) = sqlx::query!(
        r#"SELECT name_id AS "name_id: TextId", revision FROM artists WHERE id = $1 FOR UPDATE"#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    expected.check("Artist", current.revision)?;
    link_held(&mut tx, Some(id), &checked).await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Artist, &[id]).await?;
    let name_id = current.name_id;
    text::store::replace(&mut tx, name_id, &input.name).await?;
    sqlx::query!(
        r#"
        UPDATE artists
        SET sort_name = $2, musicbrainz_id = $3, discogs_id = $4,
            artist_type = CASE WHEN $5 THEN $6 ELSE artist_type END,
            area = CASE WHEN $7 THEN $8 ELSE area END,
            country = CASE WHEN $9 THEN $10 ELSE country END,
            begin_date = CASE WHEN $11 THEN $12 ELSE begin_date END,
            end_date = CASE WHEN $13 THEN $14 ELSE end_date END,
            disambiguation = CASE WHEN $15 THEN $16 ELSE disambiguation END,
            updated_at = now(), revision = revision + 1
        WHERE id = $1
        "#,
        id,
        checked.sort_name,
        checked.musicbrainz_id,
        checked.discogs_id,
        input.artist_type.is_some(),
        input.artist_type.flatten() as Option<ArtistType>,
        checked.area.is_some(),
        checked.area.clone().flatten(),
        checked.country.is_some(),
        checked.country.clone().flatten(),
        input.begin_date.is_some(),
        input.begin_date.clone().flatten().map(String::from),
        input.end_date.is_some(),
        input.end_date.clone().flatten().map(String::from),
        checked.disambiguation.is_some(),
        checked.disambiguation.clone().flatten(),
    )
    .execute(&mut *tx)
    .await
    .map_err(|error| external_id_taken(error, &checked))?;
    history.record(&mut tx).await?;
    let artist = get_many(&mut tx, &[id]).await?.remove(&id);
    tx.commit().await?;
    Ok(artist)
}

/// Link the Artist `id` to `link`'s source, which it isn't linked to yet,
/// from the revisions `expected`, inside the caller's transaction: what
/// linking a Suggested link does (#698). Its revision moves on and the
/// history records it. `NotFound` without it; `ArtistLinkTaken` when
/// another Artist has that ID; `Conflict` when it was linked to that
/// source meanwhile; `PreconditionFailed` when `expected` doesn't hold.
/// Returns its revision now.
pub(crate) async fn link_source(
    tx: &mut sqlx::PgConnection,
    id: i64,
    link: crate::pull::ArtistLink,
    expected: Expected<'_>,
) -> Result<i64, ApiError> {
    use crate::pull::ArtistLink;
    let revision = sqlx::query_scalar!("SELECT revision FROM artists WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or(ApiError::NotFound)?;
    expected.check("Artist", revision)?;
    let checked = Checked {
        sort_name: String::new(),
        musicbrainz_id: match link {
            ArtistLink::MusicBrainz(id) => Some(id),
            ArtistLink::Discogs(_) => None,
        },
        discogs_id: match link {
            ArtistLink::Discogs(id) => Some(id),
            ArtistLink::MusicBrainz(_) => None,
        },
        area: None,
        country: None,
        disambiguation: None,
    };
    link_held(&mut *tx, Some(id), &checked).await?;
    let history = history::Tracker::of(&mut *tx, history::Kind::Artist, &[id]).await?;
    let updated = sqlx::query_scalar!(
        r#"
        UPDATE artists
        SET musicbrainz_id = coalesce(musicbrainz_id, $2), discogs_id = coalesce(discogs_id, $3),
            updated_at = now(), revision = revision + 1
        WHERE id = $1 AND (($2::uuid IS NOT NULL AND musicbrainz_id IS NULL)
                           OR ($3::bigint IS NOT NULL AND discogs_id IS NULL))
        RETURNING revision
        "#,
        id,
        checked.musicbrainz_id,
        checked.discogs_id,
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|error| external_id_taken(error, &checked))?;
    let Some(revision) = updated else {
        return Err(ApiError::Conflict(format!(
            "Artist {id} was linked to that source meanwhile"
        )));
    };
    history.record(tx).await?;
    Ok(revision)
}

/// Set `variants` on the name of the Artist `id`, if it exists, each
/// replacing the Variant of its tag, and keep its other Variants and
/// everything else: how a User accepts offered Variants. In one
/// transaction with the Artist locked, so an edit made meanwhile isn't
/// lost.
pub async fn add_variants(
    db: &PgPool,
    id: i64,
    variants: &[Variant],
) -> Result<Option<Artist>, ApiError> {
    let mut tx = db.begin().await?;
    let Some(name_id) = sqlx::query_scalar!(
        r#"SELECT name_id AS "name_id: TextId" FROM artists WHERE id = $1 FOR NO KEY UPDATE"#,
        id,
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(None);
    };
    let history = history::Tracker::of(&mut tx, history::Kind::Artist, &[id]).await?;
    let mut name = text::store::load(&mut *tx, name_id).await?;
    for variant in variants {
        name.set_variant(variant.clone());
    }
    text::store::replace(&mut tx, name_id, &name).await?;
    sqlx::query!(
        "UPDATE artists SET updated_at = now(), revision = revision + 1 WHERE id = $1",
        id
    )
    .execute(&mut *tx)
    .await?;
    history.record(&mut tx).await?;
    let artist = get_many(&mut tx, &[id]).await?.remove(&id);
    tx.commit().await?;
    Ok(artist)
}

/// Delete the Artist `id` and its name. `false` if there was no such
/// Artist; `Conflict` while an Artist credit names it.
pub async fn delete(db: &PgPool, id: i64) -> Result<bool, ApiError> {
    let mut tx = db.begin().await?;
    sqlx::query!("SELECT id FROM artists WHERE id = $1 FOR UPDATE", id)
        .fetch_optional(&mut *tx)
        .await?;
    let history = history::Tracker::of(&mut tx, history::Kind::Artist, &[id]).await?;
    let deleted = sqlx::query!("DELETE FROM artists WHERE id = $1", id)
        .execute(&mut *tx)
        .await;
    if let Ok(result) = &deleted
        && result.rows_affected() > 0
    {
        history.record(&mut tx).await?;
        tx.commit().await?;
    } else {
        drop(tx);
    }
    match deleted {
        Ok(result) => Ok(result.rows_affected() > 0),
        Err(sqlx::Error::Database(error))
            if error.constraint() == Some("artist_credit_entries_artist_id_fkey") =>
        {
            let credits = sqlx::query_scalar!(
                r#"
                SELECT count(DISTINCT credit_id) AS "count!"
                FROM artist_credit_entries WHERE artist_id = $1
                "#,
                id,
            )
            .fetch_one(db)
            .await?;
            Err(ApiError::Conflict(format!(
                "the Artist is credited in {credits} Artist credit{}; take it out of {} first",
                if credits == 1 { "" } else { "s" },
                if credits == 1 { "it" } else { "them" },
            )))
        }
        Err(error) => Err(error.into()),
    }
}

/// What deleting several Artists at once did, or with `dry_run` would do.
#[derive(Debug, Serialize, ToSchema)]
pub struct ArtistsDeleted {
    /// The Artists deleted.
    pub deleted: Vec<i64>,
    /// Those left as they were because an Artist credit names them, by sort
    /// name. Ids with no Artist are in neither list.
    pub credited: Vec<ArtistRef>,
}

/// Delete those of the Artists `ids` that no Artist credit names, with their
/// names, in one transaction, and say which were left because one does. With
/// `dry_run` nothing changes, and the answer is what it would do now.
pub async fn delete_many(
    db: &PgPool,
    ids: &[i64],
    dry_run: bool,
) -> Result<ArtistsDeleted, ApiError> {
    let mut tx = db.begin().await?;
    // Locked first, so a credit being saved meanwhile either names a row
    // that is gone (a 400 for it) or holds its row until it commits, and
    // the check below sees it.
    let ids = sqlx::query_scalar!(
        "SELECT id FROM artists WHERE id = ANY ($1) ORDER BY id FOR UPDATE",
        ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let credited: Vec<i64> = sqlx::query_scalar!(
        r#"
        SELECT DISTINCT artist_id FROM artist_credit_entries WHERE artist_id = ANY ($1)
        "#,
        &ids,
    )
    .fetch_all(&mut *tx)
    .await?;
    let deleted: Vec<i64> = ids
        .iter()
        .copied()
        .filter(|id| !credited.contains(id))
        .collect();
    if !dry_run {
        let history = history::Tracker::of(&mut tx, history::Kind::Artist, &deleted).await?;
        sqlx::query!("DELETE FROM artists WHERE id = ANY ($1)", &deleted)
            .execute(&mut *tx)
            .await?;
        history.record(&mut tx).await?;
    }
    let mut kept = get_many(&mut tx, &credited).await?;
    tx.commit().await?;
    let mut credited: Vec<Artist> = credited.iter().filter_map(|id| kept.remove(id)).collect();
    credited.sort_by(|a, b| {
        (a.sort_name.to_lowercase(), a.id).cmp(&(b.sort_name.to_lowercase(), b.id))
    });
    Ok(ArtistsDeleted {
        deleted,
        credited: credited
            .into_iter()
            .map(|artist| ArtistRef {
                id: artist.id,
                name: artist.name,
            })
            .collect(),
    })
}

/// `ArtistLinkTaken` when an Artist other than `except` has `checked`'s
/// MusicBrainz or Discogs artist ID, naming it. Checked before writing, so
/// the transaction can still read the Artist; [`external_id_taken`] covers
/// one that takes the ID meanwhile.
async fn link_held(
    db: &mut sqlx::PgConnection,
    except: Option<i64>,
    checked: &Checked,
) -> Result<(), ApiError> {
    if checked.musicbrainz_id.is_none() && checked.discogs_id.is_none() {
        return Ok(());
    }
    let held = sqlx::query!(
        r#"
        SELECT id, coalesce(musicbrainz_id = $2, false) AS "musicbrainz!"
        FROM artists
        WHERE (musicbrainz_id = $2 OR discogs_id = $3) AND id IS DISTINCT FROM $1
        ORDER BY 2 DESC, id
        LIMIT 1
        "#,
        except,
        checked.musicbrainz_id,
        checked.discogs_id,
    )
    .fetch_optional(&mut *db)
    .await?;
    let Some(held) = held else {
        return Ok(());
    };
    let Some(artist) = get_many(db, &[held.id]).await?.remove(&held.id) else {
        return Ok(());
    };
    let message = match (held.musicbrainz, checked.musicbrainz_id, checked.discogs_id) {
        (true, Some(id), _) => format!(
            "{} already has the MusicBrainz artist ID {id}",
            artist.name.original()
        ),
        (_, _, Some(id)) => format!(
            "{} already has the Discogs artist ID {id}",
            artist.name.original()
        ),
        _ => return Ok(()),
    };
    Err(ApiError::ArtistLinkTaken {
        message,
        held_by: ArtistRef {
            id: artist.id,
            name: artist.name,
        },
    })
}

/// `Conflict` for a violation of a unique external ID, otherwise the error
/// as it is.
fn external_id_taken(error: sqlx::Error, checked: &Checked) -> ApiError {
    let constraint = match &error {
        sqlx::Error::Database(db) => db.constraint(),
        _ => None,
    };
    match (constraint, checked.musicbrainz_id, checked.discogs_id) {
        (Some("artists_musicbrainz_id"), Some(id), _) => {
            ApiError::Conflict(format!("another Artist has the MusicBrainz artist ID {id}"))
        }
        (Some("artists_discogs_id"), _, Some(id)) => {
            ApiError::Conflict(format!("another Artist has the Discogs artist ID {id}"))
        }
        _ => error.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_checked() {
        let page = Page::new(None, None).unwrap();
        assert_eq!((page.limit, page.offset), (Page::DEFAULT_LIMIT, 0));
        assert!(Page::new(Some(PAGE_MAX), Some(10)).is_ok());
        for (limit, offset) in [
            (Some(0), None),
            (Some(PAGE_MAX + 1), None),
            (None, Some(-1)),
        ] {
            assert!(matches!(
                Page::new(limit, offset),
                Err(ApiError::BadRequest(_))
            ));
        }
    }

    fn input(sort_name: Option<&str>, discogs_id: Option<i64>) -> ArtistInput {
        ArtistInput::new(
            Text::new("宇多田ヒカル", [("ja-Latn", "Utada Hikaru")]).unwrap(),
            sort_name.map(str::to_owned),
            None,
            discogs_id,
        )
    }

    #[test]
    fn the_sort_name_defaults_to_the_original_and_is_checked() {
        assert_eq!(check(&input(None, None)).unwrap().sort_name, "宇多田ヒカル");
        assert_eq!(
            check(&input(Some("  Utada, Hikaru "), None))
                .unwrap()
                .sort_name,
            "Utada, Hikaru"
        );
        let too_long = "x".repeat(SORT_NAME_MAX_CHARS + 1);
        for bad in [" ", "a\u{7}b", too_long.as_str()] {
            assert!(
                matches!(check(&input(Some(bad), None)), Err(ApiError::BadRequest(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn discogs_ids_are_positive() {
        assert!(check(&input(None, Some(1))).is_ok());
        for bad in [0, -5] {
            assert!(matches!(
                check(&input(None, Some(bad))),
                Err(ApiError::BadRequest(_))
            ));
        }
    }
}
