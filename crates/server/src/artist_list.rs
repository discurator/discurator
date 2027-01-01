//! Browse › Artists (#263): the Artist list's filters, each Artist's counts
//! in a scope, and the list's summary.
//!
//! `GET /api/artists` without these parameters lists every Artist, as the
//! Artist pickers want. With `credited`, it lists only Artists a Release
//! credits: on its own Artist credit (`release`), or there or on a Track
//! (`any`); with `collection_id`, only on Releases with a Copy in those
//! Collections. `credited=none` lists the Artists nothing credits, in any
//! scope, so they can be found and deleted. Every page carries each Artist's counts in the scope: the
//! Collections `collection_id` names, or every Collection the User may see.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, Postgres, QueryBuilder};
use utoipa::ToSchema;

use crate::{
    artists::{self, ArtistPage, Page},
    auth::User,
    collections,
    error::ApiError,
    listing::{self, Order},
};

/// Where a Release credits the Artists listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Credited {
    /// On its own Artist credit.
    Release,
    /// On its own Artist credit or on a Track's.
    Any,
    /// Neither: Artists that no Release or Track credits (#397), such as
    /// what a pull made and a discarded edit no longer names. They are in
    /// no Collection, so `collection_id` doesn't narrow them, and their
    /// counts are all 0.
    #[serde(rename = "none")]
    Nothing,
}

/// How the Artist list is sorted. Every sort ends with the sort name and
/// the id, so pages never overlap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ArtistSort {
    /// The default: best matches first when searching (whatever `order`
    /// says), else as `sort_name`.
    #[default]
    Relevance,
    /// By the name as the User is shown it (their display preferences'
    /// pick, else the Original), ignoring case.
    Name,
    /// By sort name, ignoring case.
    SortName,
    /// By how many Releases credit it on their own Artist credit, in the
    /// scope (`counts.releases`).
    Releases,
    /// By how many Releases only a Track's credit names it on
    /// (`counts.appears_on`). Since 1.10, as those below.
    AppearsOn,
    /// By how many Copies there are of its Releases (`counts.copies`).
    Copies,
    /// By the share of those Copies that are Accurate or Secure
    /// (`counts.ripped` of `counts.copies`), Artists without Copies last.
    Ripped,
}

/// The Artist list's order, with what the name sort needs.
#[derive(Debug, Clone, Default)]
pub struct Sorting {
    pub sort: ArtistSort,
    pub order: Order,
    /// The Variant tags the User's display preferences pick a name's form
    /// from, best first (`listing::title_tags`); empty for the Original.
    pub name_tags: Vec<String>,
}

/// An Artist's Releases and Copies in the list's scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistCounts {
    /// Releases whose own Artist credit names it.
    pub releases: i64,
    /// Releases where only a Track's credit names it (Appears on).
    pub appears_on: i64,
    /// Copies of `releases`.
    pub copies: i64,
    /// Of `copies`, those whose rip state is Accurate or Secure.
    pub ripped: i64,
}

/// How many Artists the list has, for its summary line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct ArtistListSummary {
    pub artists: i64,
    /// Of `artists`, those not linked to MusicBrainz (`has_musicbrainz=false`).
    pub without_musicbrainz: i64,
    /// Of `artists`, those with a Suggested link waiting (#709).
    #[schema(required = false)]
    pub suggested_links: i64,
}

/// The list's filters, checked.
pub struct Filter {
    pub credited: Option<Credited>,
    /// The Collections asked for that the User may see, when any are.
    pub collections: Option<Vec<i64>>,
    pub has_musicbrainz: Option<bool>,
    pub has_discogs: Option<bool>,
    /// Where Copies count: `collections`, or every one the User may see.
    pub scope: Vec<i64>,
}

impl Filter {
    /// `credited` defaults to `release` when `collection_id` is given.
    pub async fn new(
        db: &mut PgConnection,
        user: &User,
        credited: Option<Credited>,
        asked: Vec<i64>,
        has_musicbrainz: Option<bool>,
        has_discogs: Option<bool>,
    ) -> Result<Self, ApiError> {
        if asked.len() > listing::VALUES_MAX {
            return Err(ApiError::BadRequest(format!(
                "collection_id is given more than {} times",
                listing::VALUES_MAX
            )));
        }
        let visible = collections::visible(db, user).await?;
        let collections = (!asked.is_empty()).then(|| {
            visible
                .iter()
                .copied()
                .filter(|id| asked.contains(id))
                .collect()
        });
        let scope = collections.clone().unwrap_or(visible);
        let credited = credited.or(collections.as_ref().map(|_| Credited::Release));
        Ok(Self {
            credited,
            collections,
            has_musicbrainz,
            has_discogs,
            scope,
        })
    }

    fn filters(&self) -> bool {
        self.credited.is_some() || self.has_musicbrainz.is_some() || self.has_discogs.is_some()
    }

    /// `AND …` conditions on the Artist `a`.
    fn push(&self, sql: &mut QueryBuilder<Postgres>) {
        if self.credited == Some(Credited::Nothing) {
            sql.push(
                " AND NOT EXISTS (SELECT 1 FROM artist_credit_entries e WHERE e.artist_id = a.id)",
            );
        } else if let Some(credited) = self.credited {
            sql.push(
                " AND (EXISTS (SELECT 1 FROM artist_credit_entries e \
                 JOIN releases r ON r.artist_credit_id = e.credit_id WHERE e.artist_id = a.id",
            );
            self.push_scope(sql);
            sql.push(")");
            if credited == Credited::Any {
                sql.push(
                    " OR EXISTS (SELECT 1 FROM artist_credit_entries e \
                     JOIN tracks tr ON tr.artist_credit_id = e.credit_id \
                     JOIN media m ON m.id = tr.medium_id JOIN releases r ON r.id = m.release_id \
                     WHERE e.artist_id = a.id",
                );
                self.push_scope(sql);
                sql.push(")");
            }
            sql.push(")");
        }
        match self.has_musicbrainz {
            Some(true) => {
                sql.push(" AND a.musicbrainz_id IS NOT NULL");
            }
            Some(false) => {
                sql.push(" AND a.musicbrainz_id IS NULL");
            }
            None => {}
        }
        match self.has_discogs {
            Some(true) => {
                sql.push(" AND a.discogs_id IS NOT NULL");
            }
            Some(false) => {
                sql.push(" AND a.discogs_id IS NULL");
            }
            None => {}
        }
    }

    /// `AND` the Release `r` has a Copy in the Collections asked for.
    fn push_scope(&self, sql: &mut QueryBuilder<Postgres>) {
        if let Some(collections) = &self.collections {
            sql.push(
                " AND EXISTS (SELECT 1 FROM copies c WHERE c.release_id = r.id \
                 AND c.collection_id = ANY (",
            )
            .push_bind(collections.clone())
            .push("))");
        }
    }
}

/// A page of the Artists `filter` keeps, searched with `q` when it is
/// given and sorted as `sorting` says, each with its counts.
pub async fn list(
    db: &sqlx::PgPool,
    q: Option<&str>,
    filter: &Filter,
    sorting: &Sorting,
    page: Page,
) -> Result<ArtistPage, ApiError> {
    let mut found = if !filter.filters() && sorting.sort == ArtistSort::Relevance {
        // As the pickers have it.
        match q {
            Some(q) => artists::search(db, q, page).await?,
            None => artists::list(db, page).await?,
        }
    } else {
        let mut conn = db.acquire().await?;
        let search = match q {
            Some(q) => listing::Search::new(&mut conn, Some(q)).await?,
            None => None,
        };
        let (ids, total) = filtered(&mut conn, search.as_ref(), filter, sorting, page).await?;
        let mut artists = artists::get_many(&mut conn, &ids).await?;
        ArtistPage {
            artists: ids.iter().filter_map(|id| artists.remove(id)).collect(),
            total,
            counts: Vec::new(),
            suggested_links: Vec::new(),
        }
    };
    let ids: Vec<i64> = found.artists.iter().map(|artist| artist.id).collect();
    let mut conn = db.acquire().await?;
    let mut counts = counts(&mut conn, &ids, filter).await?;
    found.counts = ids
        .iter()
        .map(|id| counts.remove(id).unwrap_or_default())
        .collect();
    let waiting = crate::suggested_links::waiting(
        &mut conn,
        crate::suggested_links::SuggestedLinkKind::Artist,
        &ids,
    )
    .await?;
    found.suggested_links = ids.iter().map(|id| waiting.get(id).copied()).collect();
    Ok(found)
}

/// Which Artists to take, as the Artist list's filters choose them: what
/// "all that match" takes (a Link search, #698).
#[derive(Debug, Default, Clone, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(as = ArtistListFilter)]
pub struct ArtistFilterInput {
    /// As the list's `q`.
    pub q: Option<String>,
    pub credited: Option<Credited>,
    #[serde(default)]
    pub collection_id: Vec<i64>,
    pub has_musicbrainz: Option<bool>,
    pub has_discogs: Option<bool>,
}

/// The ids of every Artist `input` keeps, by sort name. `BadRequest` for
/// a parameter out of range.
pub async fn ids(
    db: &sqlx::PgPool,
    user: &User,
    input: &ArtistFilterInput,
) -> Result<Vec<i64>, ApiError> {
    let mut conn = db.acquire().await?;
    let filter = Filter::new(
        &mut conn,
        user,
        input.credited,
        input.collection_id.clone(),
        input.has_musicbrainz,
        input.has_discogs,
    )
    .await?;
    let search = match input.q.as_deref() {
        Some(q) => listing::Search::new(&mut conn, Some(q)).await?,
        None => None,
    };
    let sorting = Sorting {
        sort: ArtistSort::SortName,
        order: Default::default(),
        name_tags: Vec::new(),
    };
    let every = Page {
        limit: i64::MAX,
        offset: 0,
    };
    Ok(
        filtered(&mut conn, search.as_ref(), &filter, &sorting, every)
            .await?
            .0,
    )
}

/// The ids of a page of the Artists `filter` keeps, sorted as `sorting`
/// says, and how many it keeps.
async fn filtered(
    db: &mut PgConnection,
    search: Option<&listing::Search>,
    filter: &Filter,
    sorting: &Sorting,
    page: Page,
) -> Result<(Vec<i64>, i64), ApiError> {
    let build = |part: &str, sort: ArtistSort| {
        let mut sql = QueryBuilder::<Postgres>::new("");
        if let Some(search) = search {
            sql.push(
                "WITH forms (artist_id, form) AS (\
                 SELECT a.id, t.original_folded FROM artists a JOIN texts t ON t.id = a.name_id \
                 UNION ALL SELECT a.id, v.value_folded FROM artists a \
                 JOIN text_variants v ON v.text_id = a.name_id \
                 UNION ALL SELECT a.id, a.sort_name_folded FROM artists a\
                 ), matched AS (SELECT artist_id, max(CASE WHEN form LIKE ",
            )
            .push_bind(search.contains.clone())
            .push(" THEN 1 ELSE word_similarity(")
            .push_bind(search.folded.clone())
            .push(", form) END) AS score FROM forms WHERE form LIKE ")
            .push_bind(search.contains.clone())
            .push(" OR ")
            .push_bind(search.folded.clone())
            .push(" <% form GROUP BY artist_id) ");
        }
        sql.push(part);
        if search.is_some() {
            sql.push(" FROM matched m JOIN artists a ON a.id = m.artist_id");
        } else {
            sql.push(" FROM artists a");
        }
        push_counted(&mut sql, filter, sort);
        sql.push(" WHERE true");
        filter.push(&mut sql);
        sql
    };
    let mut ids = build("SELECT a.id", sorting.sort);
    push_order(&mut ids, search.is_some(), filter, sorting);
    ids.push(" LIMIT ")
        .push_bind(page.limit)
        .push(" OFFSET ")
        .push_bind(page.offset);
    let ids = ids.build_query_scalar::<i64>().fetch_all(&mut *db).await?;
    let total = build("SELECT count(*)", ArtistSort::default())
        .build_query_scalar::<i64>()
        .fetch_one(&mut *db)
        .await?;
    Ok((ids, total))
}

/// `ORDER BY` for the Artist `a`, as `sorting` says. When searching, the
/// query has the matches `m`.
fn push_order(
    sql: &mut QueryBuilder<Postgres>,
    searching: bool,
    filter: &Filter,
    sorting: &Sorting,
) {
    let order = sorting.order.sql();
    sql.push(" ORDER BY ");
    match sorting.sort {
        ArtistSort::Relevance if searching => {
            sql.push("m.score DESC, ");
        }
        ArtistSort::Relevance | ArtistSort::SortName => {
            sql.push("lower(a.sort_name)")
                .push(order)
                .push(", a.id")
                .push(order);
            return;
        }
        ArtistSort::Name => {
            // The form the User is shown: the Variant whose tag ranks first,
            // else the Original, as `listing::Listing::push_title_key` does
            // for titles.
            if sorting.name_tags.is_empty() {
                sql.push("(SELECT lower(t.original) FROM texts t WHERE t.id = a.name_id)");
            } else {
                sql.push(
                    "lower(coalesce((SELECT v.value FROM text_variants v \
                     WHERE v.text_id = a.name_id AND v.tag = ANY (",
                )
                .push_bind(sorting.name_tags.clone())
                .push("::text[]) ORDER BY array_position(")
                .push_bind(sorting.name_tags.clone())
                .push(
                    "::text[], v.tag) LIMIT 1), \
                     (SELECT t.original FROM texts t WHERE t.id = a.name_id)))",
                );
            }
            sql.push(order).push(", ");
        }
        ArtistSort::Releases => {
            // As `counts` counts them.
            sql.push(
                "(SELECT count(DISTINCT r.id) FROM artist_credit_entries e \
                 JOIN releases r ON r.artist_credit_id = e.credit_id WHERE e.artist_id = a.id",
            );
            filter.push_scope(sql);
            sql.push(")").push(order).push(", ");
        }
        ArtistSort::AppearsOn => {
            sql.push("coalesce(k.appears_on, 0)").push(order).push(", ");
        }
        ArtistSort::Copies => {
            sql.push("coalesce(k.copies, 0)").push(order).push(", ");
        }
        ArtistSort::Ripped => {
            // No row, and so none, for an Artist without Copies.
            sql.push("k.ripped::float8 / k.copies")
                .push(order)
                .push(" NULLS LAST, ");
        }
    }
    sql.push("lower(a.sort_name), a.id");
}

/// The join that gives [`push_order`] what `sort` needs of every Artist, as
/// `k`, counted as [`counts`] counts it: at once for all, which is quicker
/// than for each on its own.
fn push_counted(sql: &mut QueryBuilder<Postgres>, filter: &Filter, sort: ArtistSort) {
    match sort {
        ArtistSort::AppearsOn => {
            sql.push(
                " LEFT JOIN (SELECT x.artist_id, count(*) AS appears_on FROM (\
                     SELECT DISTINCT e.artist_id, m.release_id FROM artist_credit_entries e \
                     JOIN tracks tr ON tr.artist_credit_id = e.credit_id \
                     JOIN media m ON m.id = tr.medium_id) x \
                 JOIN releases r ON r.id = x.release_id \
                 WHERE NOT EXISTS (SELECT 1 FROM artist_credit_entries o \
                     WHERE o.credit_id = r.artist_credit_id AND o.artist_id = x.artist_id)",
            );
            filter.push_scope(sql);
            sql.push(" GROUP BY x.artist_id) k ON k.artist_id = a.id");
        }
        ArtistSort::Copies | ArtistSort::Ripped => {
            sql.push(
                " LEFT JOIN (SELECT o.artist_id, count(*) AS copies, \
                 count(*) FILTER (WHERE s.ripped) AS ripped FROM (\
                     SELECT DISTINCT e.artist_id, r.id AS release_id FROM artist_credit_entries e \
                     JOIN releases r ON r.artist_credit_id = e.credit_id) o \
                 JOIN copies c ON c.release_id = o.release_id \
                 LEFT JOIN (\
                     SELECT d.copy_id, bool_and(EXISTS (SELECT 1 FROM rips x \
                         WHERE x.disc_id = d.id AND x.verdict IN ('accurate', 'secure'))) AS ripped \
                     FROM discs d JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd' \
                     WHERE NOT d.missing GROUP BY d.copy_id) s ON s.copy_id = c.id \
                 WHERE c.collection_id = ANY (",
            )
            .push_bind(filter.scope.clone())
            .push(") GROUP BY o.artist_id) k ON k.artist_id = a.id");
        }
        _ => {}
    }
}

/// Each of the Artists `ids`' counts in `filter`'s scope.
async fn counts(
    db: &mut PgConnection,
    ids: &[i64],
    filter: &Filter,
) -> sqlx::Result<HashMap<i64, ArtistCounts>> {
    let scoped = filter.collections.is_some();
    let rows = sqlx::query!(
        r#"
        WITH own AS (
            SELECT DISTINCT e.artist_id, r.id AS release_id
            FROM artist_credit_entries e JOIN releases r ON r.artist_credit_id = e.credit_id
            WHERE e.artist_id = ANY ($1)
        ), tracked AS (
            SELECT DISTINCT e.artist_id, m.release_id
            FROM artist_credit_entries e JOIN tracks tr ON tr.artist_credit_id = e.credit_id
            JOIN media m ON m.id = tr.medium_id
            WHERE e.artist_id = ANY ($1)
        ), in_scope AS (
            SELECT DISTINCT c.release_id FROM copies c WHERE c.collection_id = ANY ($2)
        )
        SELECT a.id AS "id!",
               (SELECT count(*) FROM own o WHERE o.artist_id = a.id
                AND (NOT $3 OR o.release_id IN (SELECT release_id FROM in_scope))) AS "releases!",
               (SELECT count(*) FROM tracked t WHERE t.artist_id = a.id
                AND NOT EXISTS (SELECT 1 FROM own o
                                WHERE o.artist_id = a.id AND o.release_id = t.release_id)
                AND (NOT $3 OR t.release_id IN (SELECT release_id FROM in_scope))) AS "appears_on!",
               (SELECT count(*) FROM own o JOIN copies c ON c.release_id = o.release_id
                WHERE o.artist_id = a.id AND c.collection_id = ANY ($2)) AS "copies!",
               (SELECT count(*) FROM own o JOIN copies c ON c.release_id = o.release_id
                WHERE o.artist_id = a.id AND c.collection_id = ANY ($2)
                  AND EXISTS (SELECT 1 FROM discs d
                              JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                              WHERE d.copy_id = c.id AND NOT d.missing)
                  AND NOT EXISTS (
                      SELECT 1 FROM discs d
                      JOIN media dm ON dm.id = d.medium_id AND dm.format = 'cd'
                      WHERE d.copy_id = c.id AND NOT d.missing AND NOT EXISTS (
                          SELECT 1 FROM rips x WHERE x.disc_id = d.id
                          AND x.verdict IN ('accurate', 'secure')))) AS "ripped!"
        FROM artists a WHERE a.id = ANY ($1)
        "#,
        ids,
        &filter.scope,
        scoped,
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                ArtistCounts {
                    releases: row.releases,
                    appears_on: row.appears_on,
                    copies: row.copies,
                    ripped: row.ripped,
                },
            )
        })
        .collect())
}

/// How many Artists `filter` keeps (with `has_musicbrainz` left out), and
/// how many of those aren't linked to MusicBrainz.
pub async fn summary(db: &mut PgConnection, filter: &Filter) -> sqlx::Result<ArtistListSummary> {
    let mut sql = QueryBuilder::<Postgres>::new(
        "SELECT count(*), count(*) FILTER (WHERE a.musicbrainz_id IS NULL), \
         count(*) FILTER (WHERE EXISTS (SELECT 1 FROM suggested_links s \
             WHERE s.artist_id = a.id AND NOT s.dismissed \
             AND CASE s.source WHEN 'musicbrainz' THEN a.musicbrainz_id IS NULL \
                               ELSE a.discogs_id IS NULL END)) \
         FROM artists a WHERE true",
    );
    filter.push(&mut sql);
    let (artists, without_musicbrainz, suggested_links) = sql
        .build_query_as::<(i64, i64, i64)>()
        .fetch_one(db)
        .await?;
    Ok(ArtistListSummary {
        artists,
        without_musicbrainz,
        suggested_links,
    })
}
