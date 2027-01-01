//! Suggested links (ADR 0014, #697, #698): for Releases and Artists linked
//! to one of MusicBrainz and Discogs, the entries a Link search found for
//! them in the other, waiting for a User to link one or dismiss them.
//!
//! - [`search`] is the Link search: one at a time for the household, in
//!   the background, asking the sources in the limiters' background lane.
//! - [`find`] finds and grades one Release's candidates, and
//!   [`find_artist`] one Artist's.
//! - [`link`] links them, one or every preselected Strong one, pulling
//!   nothing.
//! - [`sheet`] searches the source from one, grading what it finds.
//!
//! What is listed is worked out when read: an object linked to the source
//! meanwhile (by hand, say) is no longer listed, and which candidates other
//! objects are linked to (`linked_to`: a duplicate Release, or an Artist
//! to merge) and which one is preselected are as they are now.

pub mod find;
pub mod find_artist;
pub mod link;
pub mod search;
pub mod sheet;

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    artists::{self, Artist},
    error::ApiError,
    listing::{Order, title_tags},
    releases::{self, ReleaseSummary},
    scans::albums::Strength,
    snapshots::{ExternalId, Source},
    text::Preferences,
};

/// The most candidates kept for one Suggested link.
pub const CANDIDATES_MAX: usize = 5;

/// What a Suggested link is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "suggested_link_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum SuggestedLinkKind {
    Release,
    Artist,
}

impl SuggestedLinkKind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Artist => "artist",
        }
    }
}

/// Another object of the kind linked to a candidate already: for a
/// Release most likely a duplicate of it, for an Artist one to merge it
/// into (#398).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SuggestedLinkLinkedTo)]
pub struct LinkedTo {
    /// The Release's or Artist's id.
    pub id: i64,
    /// Its title's or name's Original.
    pub name: String,
    /// For an Artist: whether it has the source this one is linked to
    /// already. When it hasn't, merging this one into it keeps both links.
    pub has_linked_source: Option<bool>,
}

/// What a candidate artist is, beside an Artist (#698).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = SuggestedLinkArtist)]
pub struct ArtistCandidate {
    pub sort_name: Option<String>,
    /// MusicBrainz's disambiguation, or Discogs' real name.
    pub disambiguation: Option<String>,
    /// Its other names: MusicBrainz's aliases, Discogs' name variations.
    pub aliases: Vec<String>,
    /// Where it is from (MusicBrainz).
    pub area: Option<String>,
    /// When it began and ended (MusicBrainz).
    pub begin: Option<String>,
    pub end: Option<String>,
    /// How many releases it has on the source, when they were counted
    /// (#715): only for an Artist with more than one candidate, and in the
    /// Sheet.
    #[serde(default)]
    pub releases: Option<i64>,
    /// Of the first `releases_browsed` of those, how many a Release here is
    /// linked to.
    #[serde(default)]
    pub releases_here: Option<i64>,
    #[serde(default)]
    pub releases_browsed: Option<i64>,
    /// The Releases credited to the Artist and linked to both sources, and
    /// the name each source's credit gives the artist there.
    pub evidence: Vec<ArtistEvidence>,
}

/// One Release linked to both sources that credits the Artist, and what
/// each source's credit names its artist (#698).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(as = SuggestedLinkArtistEvidence)]
pub struct ArtistEvidence {
    pub release_id: i64,
    /// The Release's title's Original.
    pub title: String,
    pub musicbrainz_name: String,
    pub discogs_name: String,
    /// Whether this Release's two credits point at this candidate.
    pub agrees: bool,
}

/// One entry a Link search found in the source, and how much it is to be
/// trusted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[schema(as = SuggestedLinkCandidate)]
pub struct Candidate {
    /// The source's ID: a MusicBrainz release or artist ID, or a Discogs
    /// release or artist number, in its canonical form.
    pub external_id: String,
    /// Its page on the source's site.
    pub url: String,
    /// The release's title, or the artist's name.
    pub title: String,
    /// As the source prints it.
    pub artist_credit: String,
    pub label: Option<String>,
    pub catalogue_number: Option<String>,
    pub barcode: Option<String>,
    pub country: Option<String>,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`.
    pub date: Option<String>,
    /// Its media's formats as the source names them, each once.
    pub formats: Vec<String>,
    pub medium_count: Option<i64>,
    pub track_count: Option<i64>,
    /// Each Medium's Tracks' lengths in milliseconds (`null` for one the
    /// source has none for), when it was fetched whole.
    pub track_lengths: Option<Vec<Vec<Option<i64>>>>,
    pub strength: Strength,
    /// Why, for people.
    pub why: String,
    /// The Release already linked to it, worked out when read. Such a
    /// candidate is never preselected or linked in bulk.
    #[serde(default)]
    pub linked_to: Option<LinkedTo>,
    /// Each of the Release's Tracks against the candidate's, by Medium and
    /// position, worked out when read, when it was fetched whole. A Medium
    /// or Track only one side has is `missing`.
    #[serde(default)]
    pub track_comparison: Option<Vec<Vec<TrackAgreement>>>,
    /// For an Artist's Suggested link: what the artist is.
    #[serde(default)]
    pub artist: Option<ArtistCandidate>,
}

/// How one of a Release's Tracks compares with a candidate's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TrackAgreement {
    /// Both have it, and their lengths are within 5 s (or one has none).
    Agrees,
    /// Their lengths are more than 5 s apart.
    Differs,
    /// Only one side has the Track.
    Missing,
}

/// Each Track of `ours` against `theirs`, by Medium and position; a Medium
/// either side has more of adds Tracks the other is missing.
pub fn compare_tracks(
    ours: &[Vec<Option<i64>>],
    theirs: &[Vec<Option<i64>>],
) -> Vec<Vec<TrackAgreement>> {
    let empty = Vec::new();
    (0..ours.len().max(theirs.len()))
        .map(|medium| {
            let ours = ours.get(medium).unwrap_or(&empty);
            let theirs = theirs.get(medium).unwrap_or(&empty);
            (0..ours.len().max(theirs.len()))
                .map(|track| match (ours.get(track), theirs.get(track)) {
                    (Some(Some(a)), Some(Some(b))) if (a - b).abs() > find::LENGTH_TOLERANCE_MS => {
                        TrackAgreement::Differs
                    }
                    (Some(_), Some(_)) => TrackAgreement::Agrees,
                    _ => TrackAgreement::Missing,
                })
                .collect()
        })
        .collect()
}

/// A Release or Artist missing one source, with what a Link search found
/// for it there.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestedLink {
    pub id: i64,
    pub kind: SuggestedLinkKind,
    /// The source it lacks, which was looked in.
    pub source: Source,
    /// The Release, for `kind` `release`.
    pub release: Option<ReleaseSummary>,
    /// The Artist, for `kind` `artist`.
    pub artist: Option<Artist>,
    /// Its revision now: send it as `If-Match` when linking.
    pub revision: i64,
    /// Best first, at most five.
    pub candidates: Vec<Candidate>,
    /// The best candidate's strength; `null` with none.
    pub best: Option<Strength>,
    /// The candidate to link unless the User picks another: the only
    /// Strong one, or else the only Good one, when nothing else of its
    /// kind is linked to it. "Link all strong matches" links these when Strong.
    pub preselected: Option<String>,
    /// What failed while looking (a source busy or unreachable), for
    /// people: the candidates are what was found before it.
    pub lookup_failed: Option<String>,
    pub dismissed: bool,
    /// Who dismissed it and when, while it is dismissed.
    pub dismissed_by: Option<DismissedBy>,
    pub found_at: DateTime<Utc>,
    pub searched_at: DateTime<Utc>,
}

/// Who dismissed a Suggested link.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = SuggestedLinkDismissedBy)]
pub struct DismissedBy {
    /// `null` once the User is gone.
    pub user_id: Option<i64>,
    /// Their name as it was then.
    pub name: String,
    /// What they sign in with, together with their password. `null` for
    /// someone who has no password, or is gone.
    #[schema(example = "kim")]
    pub username: Option<String>,
    pub at: DateTime<Utc>,
}

/// A page of Suggested links.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedLinkPage {
    /// Newest first unless `sort` says otherwise.
    pub links: Vec<SuggestedLink>,
    /// How many match in all.
    pub total: i64,
    /// Of those, how many have a Strong candidate preselected: what "Link
    /// all strong matches" would link.
    pub strong_preselected: i64,
    /// How many there are of each choice of the narrowing filters
    /// (`strength`, `preselected`, `linked_elsewhere`, `lookup_failed`),
    /// among those `kind`, `source` and `dismissed` take: for the Filters
    /// popover.
    pub counts: SuggestedLinkCounts,
}

/// How many Suggested links there are of each choice of a filter.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct SuggestedLinkCounts {
    pub strong: i64,
    pub good: i64,
    pub weak: i64,
    /// With no candidate (only a source that didn't answer).
    pub no_candidates: i64,
    pub preselected: i64,
    pub not_preselected: i64,
    /// With a candidate another Release or Artist is linked to.
    pub linked_elsewhere: i64,
    /// A source didn't answer while it was looked for.
    pub lookup_failed: i64,
}

/// How to sort Suggested links. What one doesn't have (no candidates, not
/// dismissed) comes last either way, and those alike are newest found first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SuggestedLinkSort {
    /// By when it was found.
    #[default]
    FoundAt,
    /// By the Release's title or the Artist's name in the form the User is
    /// shown, ignoring case.
    Name,
    /// By the source it was looked for in.
    Source,
    /// By how strong the best candidate is: `asc` for the weakest first.
    Strength,
    /// By the best candidate's title or name, ignoring case.
    BestCandidate,
    /// By how many candidates there are.
    Candidates,
    /// By when it was dismissed.
    DismissedAt,
}

impl SuggestedLinkSort {
    /// As [`list`]'s query names it.
    fn name(self) -> &'static str {
        match self {
            Self::FoundAt => "found_at",
            Self::Name => "name",
            Self::Source => "source",
            Self::Strength => "strength",
            Self::BestCandidate => "best_candidate",
            Self::Candidates => "candidates",
            Self::DismissedAt => "dismissed_at",
        }
    }

    /// The order without one asked for: the newest first by time, else
    /// ascending.
    fn order(self) -> Order {
        match self {
            Self::FoundAt | Self::DismissedAt => Order::Desc,
            _ => Order::Asc,
        }
    }
}

/// Which Suggested links to list.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[serde(deny_unknown_fields)]
#[into_params(parameter_in = Query)]
pub struct SuggestedLinkFilter {
    /// Only those whose Release's title or Artist credit, or Artist's name
    /// (the Original or a Variant), or one of whose candidates' titles or
    /// names contains this, ignoring case and accents (#700, #1236).
    pub q: Option<String>,
    /// Only those for Releases, or for Artists.
    pub kind: Option<SuggestedLinkKind>,
    /// Only those looked for in this source.
    pub source: Option<Source>,
    /// Only those whose best candidate is this strong.
    pub strength: Option<Strength>,
    /// `true` for only dismissed ones; `false`, the default, for only
    /// those that aren't.
    pub dismissed: Option<bool>,
    /// `true` for only those with a candidate preselected, `false` for
    /// only those without one.
    pub preselected: Option<bool>,
    /// `true` for only those with a candidate another Release (or Artist)
    /// is linked to, `false` for only those without one.
    pub linked_elsewhere: Option<bool>,
    /// `true` for only those a source didn't answer for while it looked,
    /// `false` for only those it did.
    pub lookup_failed: Option<bool>,
    /// What to sort by (#1236). `found_at` by default.
    pub sort: Option<SuggestedLinkSort>,
    /// `desc` by default for `found_at` and `dismissed_at`, the newest
    /// first, and `asc` for the others.
    pub order: Option<Order>,
    /// How many to return: 1 to 200, 50 by default.
    #[param(minimum = 1, maximum = 200)]
    pub limit: Option<i64>,
    /// How many to skip. 0 by default.
    #[param(minimum = 0)]
    pub offset: Option<i64>,
}

/// The name a strength is kept under in `suggested_links.best`.
pub fn strength_name(strength: Strength) -> &'static str {
    match strength {
        Strength::Weak => "weak",
        Strength::Good => "good",
        Strength::Strong => "strong",
    }
}

fn strength_from_name(name: &str) -> Option<Strength> {
    match name {
        "weak" => Some(Strength::Weak),
        "good" => Some(Strength::Good),
        "strong" => Some(Strength::Strong),
        _ => None,
    }
}

/// The page of the source's site for a release or artist `id`.
pub fn url(kind: SuggestedLinkKind, id: &ExternalId) -> String {
    let kind = kind.name();
    match id {
        ExternalId::MusicBrainz(id) => format!("https://musicbrainz.org/{kind}/{id}"),
        ExternalId::Discogs(id) => format!("https://www.discogs.com/{kind}/{id}"),
    }
}

/// `input` as the ID of a release or artist (`kind`) of `source`'s: an ID
/// as [`ExternalId::parse`] takes it (a UUID, or a positive number), or a
/// link to its page (`https://musicbrainz.org/release/…`,
/// `https://www.discogs.com/artist/…`). `BadRequest` otherwise.
pub fn parse_given(
    kind: SuggestedLinkKind,
    source: Source,
    input: &str,
) -> Result<ExternalId, ApiError> {
    let trimmed = input.trim();
    let what = kind.name();
    if trimmed.contains('/') {
        let id = match (source, kind) {
            (Source::MusicBrainz, _) => trimmed
                .split_once(&format!("musicbrainz.org/{what}/"))
                .and_then(|(_, rest)| {
                    let id: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
                        .collect();
                    Uuid::parse_str(&id).ok()
                })
                .map(ExternalId::MusicBrainz),
            (Source::Discogs, SuggestedLinkKind::Release) => {
                crate::musicbrainz::client::discogs_release_id(trimmed).map(ExternalId::Discogs)
            }
            (Source::Discogs, SuggestedLinkKind::Artist) => {
                crate::musicbrainz::client::discogs_artist_id(trimmed).map(ExternalId::Discogs)
            }
        };
        return id.ok_or_else(|| {
            ApiError::BadRequest(format!(
                "{input:?} isn't a link to a {} {what}",
                source.name()
            ))
        });
    }
    ExternalId::parse(source, trimmed)
        .map_err(|_| ApiError::BadRequest(format!("{input:?} isn't a {} {what} ID", source.name())))
}

/// The candidate to preselect among `candidates` (best first, with
/// `linked_to` worked out): the only Strong one, or with none, the only
/// Good one, unless another object of its kind is linked to it.
pub fn preselected(candidates: &[Candidate]) -> Option<&Candidate> {
    let of = |strength| {
        candidates
            .iter()
            .filter(move |candidate| candidate.strength == strength)
    };
    let strong: Vec<_> = of(Strength::Strong).collect();
    let pick = match strong.as_slice() {
        [only] => Some(*only),
        [] => match of(Strength::Good).collect::<Vec<_>>().as_slice() {
            [only] => Some(*only),
            _ => None,
        },
        _ => None,
    };
    pick.filter(|candidate| candidate.linked_to.is_none())
}

/// A Suggested link's row, before it is put together.
struct Row {
    id: i64,
    kind: SuggestedLinkKind,
    object_id: i64,
    source: Source,
    candidates: serde_json::Value,
    best: Option<String>,
    lookup_failed: Option<String>,
    dismissed: bool,
    dismissed_by_id: Option<i64>,
    dismissed_by_name: Option<String>,
    dismissed_by_username: Option<String>,
    dismissed_at: Option<DateTime<Utc>>,
    found_at: DateTime<Utc>,
    searched_at: DateTime<Utc>,
}

/// A page of the Suggested links `filter` asks for, newest first unless it
/// says otherwise, with names sorted as `preferences` show them. Those whose
/// Release is linked to the source by now are left out. Which are preselected
/// is worked out for every one that matches the rest of the filter, so the
/// total and `strong_preselected` count them all.
pub async fn list(
    db: &PgPool,
    preferences: &Preferences,
    filter: &SuggestedLinkFilter,
) -> Result<SuggestedLinkPage, ApiError> {
    let page = crate::artists::Page::new(filter.limit, filter.offset)?;
    let dismissed = filter.dismissed.unwrap_or(false);
    let sort = filter.sort.unwrap_or_default();
    let q = filter.q.as_deref().map(str::trim).filter(|q| !q.is_empty());
    let mut conn = db.acquire().await?;
    let named = match q {
        Some(q) => releases::named(&mut conn, q).await?,
        None => Vec::new(),
    };
    let tags = match sort {
        SuggestedLinkSort::Name => title_tags(&mut conn, preferences).await?,
        _ => Vec::new(),
    };
    let light = sqlx::query!(
        r#"
        SELECT s.id, s.kind AS "kind: SuggestedLinkKind",
               coalesce(s.release_id, s.artist_id) AS "object_id!", s.source AS "source: Source",
               s.candidates, s.best, s.lookup_failed IS NOT NULL AS "lookup_failed!"
        FROM suggested_links s
        LEFT JOIN releases r ON r.id = s.release_id
        LEFT JOIN artists a ON a.id = s.artist_id
        CROSS JOIN LATERAL (
            SELECT CASE $6::text
                       WHEN 'found_at' THEN extract(epoch FROM s.found_at)
                       WHEN 'dismissed_at' THEN extract(epoch FROM s.dismissed_at)
                       WHEN 'candidates' THEN nullif(jsonb_array_length(s.candidates), 0)
                       WHEN 'strength' THEN array_position('{weak,good,strong}', s.best)
                   END AS number,
                   CASE $6
                       WHEN 'source' THEN s.source::text
                       WHEN 'best_candidate' THEN lower(s.candidates -> 0 ->> 'title')
                       WHEN 'name' THEN (
                           SELECT lower(coalesce(
                               (SELECT v.value FROM text_variants v
                                WHERE v.text_id = t.id AND v.tag = ANY($8::text[])
                                ORDER BY array_position($8, v.tag) LIMIT 1), t.original))
                           FROM texts t WHERE t.id = coalesce(r.title_id, a.name_id))
                   END AS words
        ) key
        WHERE ($1::suggested_link_kind IS NULL OR s.kind = $1)
            AND ($2::metadata_source IS NULL OR s.source = $2)
            AND s.dismissed = $3
            AND CASE s.source WHEN 'musicbrainz' THEN coalesce(r.musicbrainz_id, a.musicbrainz_id) IS NULL
                              ELSE coalesce(r.discogs_id, a.discogs_id) IS NULL END
            AND ($4::text IS NULL
                 OR s.release_id = ANY($5::bigint[])
                 OR EXISTS (SELECT 1 FROM texts t WHERE t.id = a.name_id
                                AND strpos(t.original_folded, search_fold($4)) > 0)
                 OR EXISTS (SELECT 1 FROM text_variants v WHERE v.text_id = a.name_id
                                AND strpos(v.value_folded, search_fold($4)) > 0)
                 -- Folded together: folding is what costs, and it is by the call.
                 OR strpos(search_fold((SELECT string_agg(c ->> 'title', E'\n')
                                        FROM jsonb_array_elements(s.candidates) c)),
                           search_fold($4)) > 0)
        ORDER BY key.number IS NULL,
                 CASE WHEN $7 THEN -key.number ELSE key.number END,
                 CASE WHEN NOT $7 THEN key.words END,
                 CASE WHEN $7 THEN key.words END DESC NULLS LAST,
                 s.found_at DESC, s.id DESC
        "#,
        filter.kind as Option<SuggestedLinkKind>,
        filter.source as Option<Source>,
        dismissed,
        q,
        &named,
        sort.name(),
        filter.order.unwrap_or_else(|| sort.order()) == Order::Desc,
        &tags,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut parsed = Vec::with_capacity(light.len());
    for row in light {
        let candidates: Vec<Candidate> =
            serde_json::from_value(row.candidates).map_err(anyhow::Error::from)?;
        let best = row.best.as_deref().and_then(strength_from_name);
        parsed.push((
            row.id,
            (row.kind, row.object_id),
            row.source,
            candidates,
            best,
            row.lookup_failed,
        ));
    }
    let linked = linked_for(
        &mut conn,
        parsed
            .iter()
            .map(|(_, (kind, _), source, c, ..)| (*kind, *source, c.as_slice())),
    )
    .await?;
    let mut counts = SuggestedLinkCounts::default();
    let mut strong_preselected = 0;
    let mut matching = Vec::new();
    for (id, (kind, object_id), source, mut candidates, best, lookup_failed) in parsed {
        mark_linked(&mut candidates, kind, source, object_id, &linked);
        let pick = preselected(&candidates);
        let elsewhere = candidates.iter().any(|c| c.linked_to.is_some());
        match best {
            Some(Strength::Strong) => counts.strong += 1,
            Some(Strength::Good) => counts.good += 1,
            Some(Strength::Weak) => counts.weak += 1,
            None => counts.no_candidates += 1,
        }
        if pick.is_some() {
            counts.preselected += 1;
        } else {
            counts.not_preselected += 1;
        }
        counts.linked_elsewhere += i64::from(elsewhere);
        counts.lookup_failed += i64::from(lookup_failed);
        let wanted = filter.strength.is_none_or(|wanted| best == Some(wanted))
            && filter
                .preselected
                .is_none_or(|wanted| wanted == pick.is_some())
            && filter
                .linked_elsewhere
                .is_none_or(|wanted| wanted == elsewhere)
            && filter
                .lookup_failed
                .is_none_or(|wanted| wanted == lookup_failed);
        if wanted {
            if pick.is_some_and(|pick| pick.strength == Strength::Strong) {
                strong_preselected += 1;
            }
            matching.push(id);
        }
    }
    let total = matching.len() as i64;
    let ids: Vec<i64> = matching
        .into_iter()
        .skip(usize::try_from(page.offset).unwrap_or(usize::MAX))
        .take(usize::try_from(page.limit).unwrap_or(usize::MAX))
        .collect();
    let mut rows = rows(&mut conn, &ids).await?;
    // In the list's order.
    rows.sort_by_key(|row| ids.iter().position(|id| *id == row.id));
    let links = assemble(&mut conn, rows).await?;
    Ok(SuggestedLinkPage {
        links,
        total,
        strong_preselected,
        counts,
    })
}

/// The Suggested links `ids`, in no order.
async fn rows(db: &mut PgConnection, ids: &[i64]) -> sqlx::Result<Vec<Row>> {
    sqlx::query_as!(
        Row,
        r#"
        SELECT s.id, s.kind AS "kind: SuggestedLinkKind",
               coalesce(s.release_id, s.artist_id) AS "object_id!", s.source AS "source: Source",
               s.candidates, s.best, s.lookup_failed, s.dismissed, s.dismissed_by_id,
               s.dismissed_by_name,
               (SELECT u.username FROM users u WHERE u.id = s.dismissed_by_id)
                   AS dismissed_by_username,
               s.dismissed_at, s.found_at, s.searched_at
        FROM suggested_links s WHERE s.id = ANY($1)
        "#,
        ids,
    )
    .fetch_all(db)
    .await
}

/// One Suggested link, as listed, whether or not its object is linked by
/// now. `NotFound` without it.
pub async fn get(db: &mut PgConnection, id: i64) -> Result<SuggestedLink, ApiError> {
    let rows = rows(&mut *db, &[id]).await?;
    if rows.is_empty() {
        return Err(ApiError::NotFound);
    }
    assemble(db, rows).await?.pop().ok_or(ApiError::NotFound)
}

/// The rows, with their Releases or Artists and what their candidates are
/// linked to.
async fn assemble(db: &mut PgConnection, rows: Vec<Row>) -> Result<Vec<SuggestedLink>, ApiError> {
    let of = |kind| -> Vec<i64> {
        rows.iter()
            .filter(|row| row.kind == kind)
            .map(|row| row.object_id)
            .collect()
    };
    let release_ids = of(SuggestedLinkKind::Release);
    let artist_ids = of(SuggestedLinkKind::Artist);
    let summaries = releases::summaries(&mut *db, &release_ids).await?;
    let artists = artists::get_many(&mut *db, &artist_ids).await?;
    let revisions: HashMap<i64, i64> = sqlx::query!(
        "SELECT id, revision FROM releases WHERE id = ANY($1)",
        &release_ids
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .map(|row| (row.id, row.revision))
    .collect();
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let candidates: Vec<Candidate> =
            serde_json::from_value(row.candidates.clone()).map_err(anyhow::Error::from)?;
        parsed.push((row, candidates));
    }
    let linked = linked_for(
        &mut *db,
        parsed
            .iter()
            .map(|(row, c)| (row.kind, row.source, c.as_slice())),
    )
    .await?;
    let lengths = find::track_lengths(&mut *db, &release_ids).await?;
    let mut links = Vec::with_capacity(parsed.len());
    for (row, mut candidates) in parsed {
        let (release, artist, revision) = match row.kind {
            SuggestedLinkKind::Release => {
                // Kept for the next row: one object may miss both sources.
                let Some(release) = summaries.get(&row.object_id).cloned() else {
                    continue;
                };
                let revision = revisions.get(&row.object_id).copied().unwrap_or_default();
                (Some(release), None, revision)
            }
            SuggestedLinkKind::Artist => {
                let Some(artist) = artists.get(&row.object_id).cloned() else {
                    continue;
                };
                let revision = artist.revision;
                (None, Some(artist), revision)
            }
        };
        mark_linked(
            &mut candidates,
            row.kind,
            row.source,
            row.object_id,
            &linked,
        );
        if row.kind == SuggestedLinkKind::Release {
            // A Release with no Media yet compares as missing every Track.
            let none = Vec::new();
            let ours = lengths.get(&row.object_id).unwrap_or(&none);
            for candidate in &mut candidates {
                candidate.track_comparison = candidate
                    .track_lengths
                    .as_deref()
                    .map(|theirs| compare_tracks(ours, theirs));
            }
        }
        let preselected = preselected(&candidates).map(|candidate| candidate.external_id.clone());
        links.push(SuggestedLink {
            id: row.id,
            kind: row.kind,
            source: row.source,
            revision,
            release,
            artist,
            candidates,
            best: row.best.as_deref().and_then(strength_from_name),
            preselected,
            lookup_failed: row.lookup_failed,
            dismissed: row.dismissed,
            dismissed_by: match (row.dismissed, row.dismissed_by_name, row.dismissed_at) {
                (true, Some(name), Some(at)) => Some(DismissedBy {
                    user_id: row.dismissed_by_id,
                    name,
                    username: row.dismissed_by_username,
                    at,
                }),
                _ => None,
            },
            found_at: row.found_at,
            searched_at: row.searched_at,
        });
    }
    Ok(links)
}

/// The source each of the objects `ids` of `kind` has a Suggested link
/// waiting for: one not dismissed, for a source it still lacks (#709).
pub async fn waiting(
    db: &mut PgConnection,
    kind: SuggestedLinkKind,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Source>> {
    let rows = sqlx::query!(
        r#"
        SELECT coalesce(s.release_id, s.artist_id) AS "id!", s.source AS "source: Source"
        FROM suggested_links s
        LEFT JOIN releases r ON r.id = s.release_id
        LEFT JOIN artists a ON a.id = s.artist_id
        WHERE s.kind = $1 AND coalesce(s.release_id, s.artist_id) = ANY($2) AND NOT s.dismissed
            AND CASE s.source WHEN 'musicbrainz' THEN coalesce(r.musicbrainz_id, a.musicbrainz_id) IS NULL
                              ELSE coalesce(r.discogs_id, a.discogs_id) IS NULL END
        "#,
        kind as SuggestedLinkKind,
        ids,
    )
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row.source)).collect())
}

/// What other objects are linked to, by kind and ID, with which sources
/// each has.
pub type Linked = HashMap<(SuggestedLinkKind, ExternalId), (LinkedTo, [bool; 2])>;

/// The Releases and Artists linked to any of these candidates.
pub async fn linked_for<'a>(
    db: &mut PgConnection,
    candidates: impl Iterator<Item = (SuggestedLinkKind, Source, &'a [Candidate])>,
) -> sqlx::Result<Linked> {
    let mut ids: HashMap<SuggestedLinkKind, (Vec<Uuid>, Vec<i64>)> = HashMap::new();
    for (kind, source, candidates) in candidates {
        let (musicbrainz, discogs) = ids.entry(kind).or_default();
        for candidate in candidates {
            match ExternalId::parse(source, &candidate.external_id) {
                Ok(ExternalId::MusicBrainz(id)) => musicbrainz.push(id),
                Ok(ExternalId::Discogs(id)) => discogs.push(id),
                Err(_) => {}
            }
        }
    }
    let mut linked = Linked::new();
    for (kind, (musicbrainz, discogs)) in ids {
        linked.extend(linked_objects(db, kind, &musicbrainz, &discogs).await?);
    }
    Ok(linked)
}

/// Each candidate's `linked_to`: another object of `kind` than `object_id`
/// linked to it. An Artist's says whether it has the other source too.
pub fn mark_linked(
    candidates: &mut [Candidate],
    kind: SuggestedLinkKind,
    source: Source,
    object_id: i64,
    linked: &Linked,
) {
    for candidate in candidates {
        candidate.linked_to = ExternalId::parse(source, &candidate.external_id)
            .ok()
            .and_then(|id| linked.get(&(kind, id)).cloned())
            .filter(|(other, _)| other.id != object_id)
            .map(|(mut other, [musicbrainz, discogs])| {
                if kind == SuggestedLinkKind::Artist {
                    // The source this one is linked to: the other one.
                    other.has_linked_source = Some(match source {
                        Source::MusicBrainz => discogs,
                        Source::Discogs => musicbrainz,
                    });
                }
                other
            });
    }
}

/// The objects of `kind` linked to any of these IDs.
pub async fn linked_objects(
    db: &mut PgConnection,
    kind: SuggestedLinkKind,
    musicbrainz_ids: &[Uuid],
    discogs_ids: &[i64],
) -> sqlx::Result<Linked> {
    let rows = match kind {
        SuggestedLinkKind::Release => sqlx::query!(
            r#"
                SELECT r.id, r.musicbrainz_id, r.discogs_id, t.original
                FROM releases r JOIN texts t ON t.id = r.title_id
                WHERE r.musicbrainz_id = ANY($1) OR r.discogs_id = ANY($2)
                "#,
            musicbrainz_ids,
            discogs_ids,
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.musicbrainz_id, row.discogs_id, row.original))
        .collect::<Vec<_>>(),
        SuggestedLinkKind::Artist => sqlx::query!(
            r#"
            SELECT a.id, a.musicbrainz_id, a.discogs_id, t.original
            FROM artists a JOIN texts t ON t.id = a.name_id
            WHERE a.musicbrainz_id = ANY($1) OR a.discogs_id = ANY($2)
            "#,
            musicbrainz_ids,
            discogs_ids,
        )
        .fetch_all(&mut *db)
        .await?
        .into_iter()
        .map(|row| (row.id, row.musicbrainz_id, row.discogs_id, row.original))
        .collect(),
    };
    let musicbrainz_ids: std::collections::HashSet<&Uuid> = musicbrainz_ids.iter().collect();
    let discogs_ids: std::collections::HashSet<&i64> = discogs_ids.iter().collect();
    let mut linked = Linked::new();
    for (id, musicbrainz_id, discogs_id, name) in rows {
        let to = LinkedTo {
            id,
            name,
            has_linked_source: None,
        };
        let has = [musicbrainz_id.is_some(), discogs_id.is_some()];
        if let Some(found) = musicbrainz_id.filter(|id| musicbrainz_ids.contains(id)) {
            linked.insert((kind, ExternalId::MusicBrainz(found)), (to.clone(), has));
        }
        if let Some(found) = discogs_id.filter(|id| discogs_ids.contains(id)) {
            linked.insert((kind, ExternalId::Discogs(found)), (to, has));
        }
    }
    Ok(linked)
}

/// Dismiss the Suggested link `id` (no match on that source), or take a
/// dismissal back, and answer it. `NotFound` without it.
pub async fn dismiss(
    db: &PgPool,
    user: &crate::auth::User,
    id: i64,
    dismissed: bool,
) -> Result<SuggestedLink, ApiError> {
    let mut conn = db.acquire().await?;
    sqlx::query!(
        r#"
        UPDATE suggested_links
        SET dismissed = $2,
            dismissed_by_id = CASE WHEN $2 THEN $3::bigint END,
            dismissed_by_name = CASE WHEN $2 THEN $4::text END,
            dismissed_at = CASE WHEN $2 THEN now() END
        WHERE id = $1 RETURNING id
        "#,
        id,
        dismissed,
        user.id,
        user.name,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    get(&mut conn, id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(id: &str, strength: Strength) -> Candidate {
        Candidate {
            external_id: id.to_owned(),
            url: String::new(),
            title: String::new(),
            artist_credit: String::new(),
            label: None,
            catalogue_number: None,
            barcode: None,
            country: None,
            date: None,
            formats: Vec::new(),
            medium_count: None,
            track_count: None,
            track_lengths: None,
            strength,
            why: String::new(),
            linked_to: None,
            track_comparison: None,
            artist: None,
        }
    }

    #[test]
    fn tracks_compare_by_medium_and_position() {
        use TrackAgreement::*;
        let ours = vec![vec![Some(200_000), Some(180_000)], vec![Some(60_000)]];
        assert_eq!(
            compare_tracks(&ours, &[vec![Some(204_000), Some(190_000), Some(5_000)]]),
            [vec![Agrees, Differs, Missing], vec![Missing]]
        );
        assert_eq!(
            compare_tracks(&ours, &[vec![None, Some(180_000)], vec![Some(60_000)]]),
            [vec![Agrees, Agrees], vec![Agrees]]
        );
    }

    #[test]
    fn the_only_strong_or_else_the_only_good_is_preselected() {
        use Strength::*;
        let pick = |candidates: &[Candidate]| {
            preselected(candidates).map(|candidate| candidate.external_id.clone())
        };
        assert_eq!(
            pick(&[candidate("1", Strong), candidate("2", Good)]).as_deref(),
            Some("1")
        );
        assert_eq!(
            pick(&[candidate("1", Strong), candidate("2", Strong)]),
            None
        );
        assert_eq!(
            pick(&[candidate("1", Good), candidate("2", Weak)]).as_deref(),
            Some("1")
        );
        assert_eq!(pick(&[candidate("1", Good), candidate("2", Good)]), None);
        assert_eq!(pick(&[candidate("1", Weak)]), None);
        let mut linked = candidate("1", Strong);
        linked.linked_to = Some(LinkedTo {
            id: 9,
            name: String::new(),
            has_linked_source: None,
        });
        assert_eq!(pick(&[linked, candidate("2", Good)]), None);
    }

    #[test]
    fn ids_and_links_are_taken() {
        let mbid = "d4611812-e7cd-42bf-885a-b1cea9fd52bc";
        for input in [
            mbid.to_owned(),
            format!("https://musicbrainz.org/release/{mbid}"),
            format!("https://musicbrainz.org/release/{mbid}/discids"),
        ] {
            assert_eq!(
                parse_given(SuggestedLinkKind::Release, Source::MusicBrainz, &input).unwrap(),
                ExternalId::MusicBrainz(mbid.parse().unwrap()),
                "{input}"
            );
        }
        for input in [
            "7789130",
            " 7789130 ",
            "https://www.discogs.com/release/7789130-Pink-Floyd-The-Wall",
        ] {
            assert_eq!(
                parse_given(SuggestedLinkKind::Release, Source::Discogs, input).unwrap(),
                ExternalId::Discogs(7789130),
                "{input}"
            );
        }
        for (source, input) in [
            (Source::Discogs, "https://www.discogs.com/master/2295"),
            (Source::Discogs, "seven"),
            (Source::MusicBrainz, "https://musicbrainz.org/artist/{mbid}"),
            (Source::MusicBrainz, "7789130"),
        ] {
            assert!(
                parse_given(SuggestedLinkKind::Release, source, input).is_err(),
                "{input}"
            );
        }
    }
}
