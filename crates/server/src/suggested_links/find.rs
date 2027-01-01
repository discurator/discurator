//! Finding one Release's candidates in the source it lacks, and grading
//! them as Scan matching grades Found albums (ADR 0010, 0014).
//!
//! The evidence is the Release's own values with its linked source's
//! newest Snapshot (fetched and stored only when it has none), compared as
//! the Discogs import compares a Release ([`matching::values`]: folded by
//! `search_code`, barcodes without leading zeros, labels agreeing).
//!
//! - **Strong**: MusicBrainz's `discogs` URL relation between the two
//!   (from the MusicBrainz release, or to the Discogs one), or, looking in
//!   MusicBrainz, the one release a disc ID lookup of one of the Release's
//!   disc IDs answers.
//! - **Good**: found by barcode, or by catalogue number with the label
//!   agreeing, and fetched whole with as many Media and Tracks on each as
//!   the Release, their lengths within [`LENGTH_TOLERANCE_MS`] where both
//!   have them.
//! - **Weak**: found by artist and title (any form) with nothing else
//!   agreeing; a code whose tracklist doesn't agree or wasn't fetched; or a
//!   disc ID several releases share.
//!
//! Searches go barcode, catalogue number, then artist and title, and none
//! once something Strong is found. The best [`FETCHED`] candidates are
//! fetched whole, and their documents kept so linking needs no request.
//! Every request is in the limiters' background lane. A source failing
//! leaves what was found before it, and says so (`lookup_failed`); a
//! Discogs token Discogs refuses is an error, which stops the search.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

use super::{CANDIDATES_MAX, Candidate, SuggestedLinkKind, url};
use crate::{
    AppState,
    discogs::{
        self,
        matching::{self, Evidence, Item, ReleaseFacts},
    },
    error::ApiError,
    musicbrainz::{self, MusicBrainz, client::SearchQuery},
    pull::Upstream,
    scans::albums::Strength,
    snapshots::{self, ExternalId, Source},
};

/// How many of the best candidates are fetched whole.
pub const FETCHED: usize = 3;

/// How far apart two Tracks' lengths may be for them to agree.
pub const LENGTH_TOLERANCE_MS: i64 = 5_000;

/// The most disc IDs of a Release asked about.
const DISC_IDS_MAX: usize = 3;

/// How many results each search asks for.
const SEARCH_LIMIT: u32 = 5;

/// A fetched candidate's documents, as linking keeps them as Snapshots:
/// the release's, and its related ones' (MusicBrainz's pseudo-releases).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub raw: Value,
    #[serde(default)]
    pub related: Vec<(String, Value)>,
}

/// What a search found for one Release.
#[derive(Debug, Default)]
pub struct Found {
    /// Best first, at most [`CANDIDATES_MAX`].
    pub candidates: Vec<Candidate>,
    /// The fetched candidates' documents, by external ID.
    pub documents: HashMap<String, Document>,
    /// What failed, for people.
    pub lookup_failed: Option<String>,
}

/// The clients to ask, in the background lane, and the Discogs token of
/// the User who started the search, if they have one.
#[derive(Clone)]
pub struct Askers {
    pub musicbrainz: MusicBrainz,
    pub discogs: discogs::Discogs,
    pub token: Option<discogs::Token>,
}

impl Askers {
    pub fn background(state: &AppState, token: Option<discogs::Token>) -> Self {
        Self {
            musicbrainz: state.musicbrainz.background(),
            discogs: state.discogs.background(),
            token,
        }
    }
}

impl Askers {
    /// The clients in the interactive lane, for a User waiting on the
    /// answer (the Sheet's search, #708).
    pub fn interactive(state: &AppState, token: Option<discogs::Token>) -> Self {
        Self {
            musicbrainz: state.musicbrainz.clone(),
            discogs: state.discogs.clone(),
            token,
        }
    }
}

/// What it was found by, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum By {
    Relation,
    DiscId,
    SharedDiscId,
    Barcode,
    CatalogueNumber,
    Name,
    /// A User's own search or ID, from a Suggested link's Sheet (#708):
    /// kept whatever agrees.
    Given,
}

/// What a User searches the source for from a Suggested link (#708).
#[derive(Debug, Clone)]
pub enum Query {
    Barcode(String),
    CatalogueNumber(String),
    /// In the source's search syntax, as its own search takes it.
    Text(String),
}

/// A candidate as it was found, before it is graded.
struct Seen {
    id: ExternalId,
    by: By,
    summary: Summary,
    /// Its values, unfolded: barcodes, (label, catalogue number), title,
    /// and the credit by names and by credited names.
    values: Values,
    /// Each Medium's Tracks' lengths, once fetched whole.
    media: Option<Vec<Vec<Option<i64>>>>,
    document: Option<Document>,
}

#[derive(Debug, Clone, Default)]
struct Summary {
    title: String,
    artist_credit: String,
    label: Option<String>,
    catalogue_number: Option<String>,
    barcode: Option<String>,
    country: Option<String>,
    date: Option<String>,
    formats: Vec<String>,
    medium_count: Option<i64>,
    track_count: Option<i64>,
}

#[derive(Debug, Clone, Default)]
struct Values {
    barcodes: Vec<String>,
    labels: Vec<(String, String)>,
    title: String,
    names: String,
    credited: String,
}

/// What the Release itself is, to compare and to search by.
struct Ours {
    musicbrainz_id: Option<Uuid>,
    discogs_id: Option<i64>,
    title: String,
    artist: String,
    barcode: Option<String>,
    /// Every catalogue number of its Labels, then of its linked source's
    /// Snapshot, each once (#863): what the searches by catalogue number
    /// ask for, the first [`CATALOGUE_SEARCHES`] of them.
    catalogue_numbers: Vec<String>,
    disc_ids: Vec<String>,
    media: Vec<Vec<Option<i64>>>,
    facts: ReleaseFacts,
}

/// How many of a Release's catalogue numbers are searched for.
const CATALOGUE_SEARCHES: usize = 3;

/// Look in `source` for the Release `release_id`'s entry there. `NotFound`
/// when the Release is gone. An error from Discogs refusing the token, or
/// from the database, stops the search.
pub async fn release(
    state: &AppState,
    askers: &Askers,
    release_id: i64,
    source: Source,
) -> Result<Found, ApiError> {
    let mut conn = state.db.acquire().await?;
    let mut failed: Option<String> = None;
    let ours = prepare(state, &mut conn, askers, release_id, &mut failed).await?;
    let mut fail = |what: String| {
        failed.get_or_insert(what);
    };

    let mut seen: Vec<Seen> = Vec::new();
    let push = |seen: &mut Vec<Seen>, found: Seen| {
        if let Some(had) = seen.iter_mut().find(|had| had.id == found.id) {
            if found.by < had.by {
                had.by = found.by;
            }
        } else {
            seen.push(found);
        }
    };

    // Strong: the sources link each other.
    match (source, ours.musicbrainz_id, ours.discogs_id) {
        (Source::Discogs, Some(mbid), _) => {
            match askers.musicbrainz.release_discogs_ids(mbid).await {
                Ok(ids) => {
                    for id in ids {
                        push(&mut seen, bare(ExternalId::Discogs(id), By::Relation));
                    }
                }
                Err(musicbrainz::client::Error::NotFound) => {}
                Err(error) => fail(format!(
                    "MusicBrainz didn't answer for its Discogs links: {error}"
                )),
            }
        }
        (Source::MusicBrainz, _, Some(discogs_id)) => {
            match askers
                .musicbrainz
                .discogs_release_musicbrainz_ids(discogs_id)
                .await
            {
                Ok(ids) => {
                    for id in ids {
                        push(&mut seen, bare(ExternalId::MusicBrainz(id), By::Relation));
                    }
                }
                Err(error) => fail(format!(
                    "MusicBrainz didn't answer which releases link its Discogs release: {error}"
                )),
            }
        }
        _ => {}
    }
    // Strong: the one release with one of its disc IDs.
    if source == Source::MusicBrainz && !seen.iter().any(|s| s.by == By::Relation) {
        for disc_id in ours.disc_ids.iter().take(DISC_IDS_MAX) {
            match askers.musicbrainz.disc_id(disc_id, None).await {
                Ok(results) => {
                    let by = if results.releases.len() == 1 {
                        By::DiscId
                    } else {
                        By::SharedDiscId
                    };
                    for release in &results.releases {
                        push(&mut seen, musicbrainz_seen(release, by));
                    }
                }
                Err(musicbrainz::client::Error::NotFound) => {}
                Err(error) => fail(format!("MusicBrainz didn't answer its disc ID: {error}")),
            }
            if seen.iter().any(|s| s.by == By::DiscId) {
                break;
            }
        }
    }

    let strong = |seen: &[Seen]| {
        seen.iter()
            .any(|s| matches!(s.by, By::Relation | By::DiscId))
    };
    if !strong(&seen) {
        let searches = std::iter::once((By::Barcode, ours.barcode.clone()))
            .chain(
                ours.catalogue_numbers
                    .iter()
                    .take(CATALOGUE_SEARCHES)
                    .map(|number| (By::CatalogueNumber, Some(number.clone()))),
            )
            .chain([(
                By::Name,
                (!ours.title.is_empty() && !ours.artist.is_empty()).then(|| ours.title.clone()),
            )]);
        for (by, value) in searches {
            let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
                continue;
            };
            match search(askers, source, by, &value, &ours).await {
                Ok(found) => {
                    for found in found {
                        push(&mut seen, found);
                    }
                }
                Err(Fatal(error)) => return Err(error),
                Err(Failed(what)) => {
                    fail(what);
                    break;
                }
            }
        }
    }

    finish(&mut conn, askers, &ours, seen, failed).await
}

/// The Release as it is compared: its own values, with what its linked
/// source's newest Snapshot says filling in a missing barcode and adding
/// its label and catalogue number pairs (fetched and stored first when it
/// has none).
async fn prepare(
    state: &AppState,
    conn: &mut PgConnection,
    askers: &Askers,
    release_id: i64,
    failed: &mut Option<String>,
) -> Result<Ours, ApiError> {
    let mut ours = ours(&mut *conn, release_id).await?;
    let mut fail = |what: String| {
        failed.get_or_insert(what);
    };
    if let Some(upstream) = linked_upstream(state, askers, release_id, &ours, &mut fail).await? {
        ours.barcode = ours.barcode.or(upstream.barcode);
        // Compared folded, as the Release's own are.
        let mut values = vec![ours.barcode.clone().unwrap_or_default()];
        for entry in &upstream.labels {
            values.push(entry.label.clone().unwrap_or_default());
            values.push(entry.catalogue_number.clone().unwrap_or_default());
        }
        let folded = fold_values(&mut *conn, values).await?;
        let facts = &mut ours.facts;
        if facts.barcode.is_empty() {
            facts.barcode = folded[0].clone();
        }
        // The Snapshot's pairs are the facts' already, unless it was only
        // just fetched; each once.
        for pair in folded[1..].chunks(2) {
            let pair = (pair[0].clone(), pair[1].clone());
            if !facts.labels.contains(&pair) {
                facts.labels.push(pair);
            }
        }
        for number in upstream
            .labels
            .iter()
            .filter_map(|e| e.catalogue_number.clone())
        {
            if !ours.catalogue_numbers.contains(&number) {
                ours.catalogue_numbers.push(number);
            }
        }
    }

    Ok(ours)
}

/// Fetch the best of `seen` whole, grade them all against `ours`, and
/// keep the best.
async fn finish(
    conn: &mut PgConnection,
    askers: &Askers,
    ours: &Ours,
    mut seen: Vec<Seen>,
    mut failed: Option<String>,
) -> Result<Found, ApiError> {
    // Fetch the best few whole.
    seen.sort_by_key(|s| s.by);
    for found in seen.iter_mut().take(FETCHED) {
        match fetch(askers, &found.id).await {
            Ok(Some((summary, values, media, document))) => {
                found.summary = summary;
                found.values = values;
                found.media = Some(media);
                found.document = Some(document);
            }
            // The source no longer has it (merged or deleted): with no
            // values, it grades as nothing and goes.
            Ok(None) => found.by = By::Name,
            Err(Fatal(error)) => return Err(error),
            Err(Failed(what)) => {
                failed.get_or_insert(what);
            }
        }
    }

    let graded = grade(&mut *conn, ours, seen).await?;
    let mut found = Found {
        lookup_failed: failed,
        ..Found::default()
    };
    for (seen, strength, why) in graded.into_iter().take(CANDIDATES_MAX) {
        let external_id = seen.id.to_string();
        if let Some(document) = seen.document {
            found.documents.insert(external_id.clone(), document);
        }
        let summary = seen.summary;
        found.candidates.push(Candidate {
            url: url(SuggestedLinkKind::Release, &seen.id),
            external_id,
            title: summary.title,
            artist_credit: summary.artist_credit,
            label: summary.label,
            catalogue_number: summary.catalogue_number,
            barcode: summary.barcode,
            country: summary.country,
            date: summary.date,
            formats: summary.formats,
            medium_count: summary.medium_count,
            track_count: summary.track_count,
            track_lengths: seen.media,
            strength,
            why,
            linked_to: None,
            track_comparison: None,
            artist: None,
        });
    }
    Ok(found)
}

/// One search of `source` a User asked for from the Release `release_id`'s
/// Suggested link, graded as the Link search grades (#708). Every result
/// is kept, whatever agrees.
pub async fn release_search(
    state: &AppState,
    askers: &Askers,
    release_id: i64,
    source: Source,
    query: &Query,
) -> Result<Found, ApiError> {
    let mut conn = state.db.acquire().await?;
    let mut failed = None;
    let ours = prepare(state, &mut conn, askers, release_id, &mut failed).await?;
    let (by, value) = match query {
        Query::Barcode(value) => (By::Barcode, value),
        Query::CatalogueNumber(value) => (By::CatalogueNumber, value),
        Query::Text(value) => (By::Given, value),
    };
    let mut seen = match search(askers, source, by, value, &ours).await {
        Ok(seen) => seen,
        Err(Fatal(error)) => return Err(error),
        Err(Failed(what)) => {
            return Err(ApiError::Upstream {
                message: "the source didn't answer the search",
                source: anyhow::anyhow!(what),
            });
        }
    };
    // Graded as given, so nothing the User asked for is dropped.
    for found in &mut seen {
        found.by = By::Given;
    }
    finish(&mut conn, askers, &ours, seen, failed).await
}

/// The release `id` a User gave from the Release `release_id`'s Suggested
/// link, fetched and graded (#708). `NotFound` when the source has none.
pub async fn release_given(
    state: &AppState,
    askers: &Askers,
    release_id: i64,
    id: ExternalId,
) -> Result<Found, ApiError> {
    let mut conn = state.db.acquire().await?;
    let mut failed = None;
    let ours = prepare(state, &mut conn, askers, release_id, &mut failed).await?;
    let found = finish(&mut conn, askers, &ours, vec![bare(id, By::Given)], failed).await?;
    if found.candidates.is_empty() || !found.documents.contains_key(&id.to_string()) {
        return Err(match found.lookup_failed {
            Some(what) => ApiError::Upstream {
                message: "the source didn't answer",
                source: anyhow::anyhow!(what),
            },
            None => ApiError::NotFound,
        });
    }
    Ok(found)
}

/// Why a request didn't answer: a refused Discogs token or a database
/// error stops the search; anything else is for people.
enum Trouble {
    Fatal(ApiError),
    Failed(String),
}
use Trouble::{Failed, Fatal};

fn discogs_trouble(what: &str, error: discogs::client::Error) -> Trouble {
    match error {
        discogs::client::Error::Unauthorized => Fatal(error.into()),
        error => Failed(format!("Discogs didn't answer {what}: {error}")),
    }
}

/// What the Release itself has.
async fn ours(conn: &mut PgConnection, release_id: i64) -> Result<Ours, ApiError> {
    let row = sqlx::query!(
        r#"
        SELECT r.musicbrainz_id, r.discogs_id, r.barcode,
               ARRAY(SELECT l.catalogue_number FROM release_labels l
                     WHERE l.release_id = r.id AND l.catalogue_number IS NOT NULL
                     ORDER BY l.position) AS "catalogue_numbers!",
               t.original AS title,
               (SELECT coalesce(string_agg(coalesce(cn.original, n.original) || e.join_phrase, ''
                                           ORDER BY e.position), '')
                FROM artist_credit_entries e
                JOIN artists a ON a.id = e.artist_id
                JOIN texts n ON n.id = a.name_id
                LEFT JOIN texts cn ON cn.id = e.credited_name_id
                WHERE e.credit_id = r.artist_credit_id) AS "artist!",
               ARRAY(SELECT DISTINCT d.disc_id FROM medium_disc_ids d
                     JOIN media m ON m.id = d.medium_id WHERE m.release_id = r.id
                     ORDER BY d.disc_id) AS "disc_ids!",
               ARRAY(SELECT (SELECT coalesce(string_agg(coalesce(k.length_ms::text, ''), ','
                                                        ORDER BY k.position), '')
                             FROM tracks k WHERE k.medium_id = m.id)
                     FROM media m WHERE m.release_id = r.id ORDER BY m.position)
                   AS "media!"
        FROM releases r
        JOIN texts t ON t.id = r.title_id
        WHERE r.id = $1
        "#,
        release_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    let facts = matching::release_facts(&mut *conn, &[release_id])
        .await?
        .remove(&release_id)
        .unwrap_or_default();
    Ok(Ours {
        musicbrainz_id: row.musicbrainz_id,
        discogs_id: row.discogs_id,
        title: row.title,
        artist: row.artist,
        barcode: row.barcode,
        catalogue_numbers: row.catalogue_numbers,
        disc_ids: row.disc_ids,
        media: row
            .media
            .iter()
            .map(|lengths| {
                if lengths.is_empty() {
                    Vec::new()
                } else {
                    lengths
                        .split(',')
                        .map(|length| length.parse().ok())
                        .collect()
                }
            })
            .collect(),
        facts,
    })
}

/// What the Release's linked source says, from its newest Snapshot, fetched
/// and stored first when it has none.
async fn linked_upstream(
    state: &AppState,
    askers: &Askers,
    release_id: i64,
    ours: &Ours,
    fail: &mut impl FnMut(String),
) -> Result<Option<Upstream>, ApiError> {
    let linked = match (ours.musicbrainz_id, ours.discogs_id) {
        (Some(id), None) => ExternalId::MusicBrainz(id),
        (None, Some(id)) => ExternalId::Discogs(id),
        _ => return Ok(None),
    };
    let raw = match snapshots::latest(&state.db, release_id, &linked).await? {
        Some(snapshot) => snapshot.payload,
        None => {
            let fetched = match linked {
                ExternalId::MusicBrainz(id) => match askers.musicbrainz.release(id).await {
                    Ok(fetched) => Ok(fetched.raw),
                    // Gone from MusicBrainz: nothing to fill in from.
                    Err(musicbrainz::client::Error::NotFound) => return Ok(None),
                    Err(error) => Err(Failed(format!("MusicBrainz didn't answer: {error}"))),
                },
                ExternalId::Discogs(id) => match &askers.token {
                    Some(token) => askers
                        .discogs
                        .release(token, id)
                        .await
                        .map(|fetched| fetched.raw)
                        .or_else(|error| match error {
                            discogs::client::Error::NotFound => Ok(Value::Null),
                            error => Err(discogs_trouble("for its release", error)),
                        }),
                    None => return Ok(None),
                },
            };
            match fetched {
                Ok(Value::Null) => return Ok(None),
                Ok(raw) => {
                    snapshots::store(&state.db, release_id, &linked, &raw).await?;
                    raw
                }
                Err(Fatal(error)) => return Err(error),
                Err(Failed(what)) => {
                    fail(what);
                    return Ok(None);
                }
            }
        }
    };
    Ok(match linked {
        ExternalId::MusicBrainz(_) => serde_json::from_value(raw)
            .ok()
            .map(|release| musicbrainz::mapping::upstream(&release, &[])),
        ExternalId::Discogs(_) => serde_json::from_value(raw)
            .ok()
            .map(|release| discogs::mapping::upstream(&release, None)),
    })
}

/// A candidate known by its ID alone, until it is fetched.
fn bare(id: ExternalId, by: By) -> Seen {
    Seen {
        id,
        by,
        summary: Summary::default(),
        values: Values::default(),
        media: None,
        document: None,
    }
}

/// A MusicBrainz release as a search or disc ID lookup summarises it.
fn musicbrainz_seen(release: &musicbrainz::model::Release, by: By) -> Seen {
    let (summary, values) = musicbrainz_summary(release);
    Seen {
        id: ExternalId::MusicBrainz(release.id),
        by,
        summary,
        values,
        media: None,
        document: None,
    }
}

fn musicbrainz_summary(release: &musicbrainz::model::Release) -> (Summary, Values) {
    let upstream = musicbrainz::mapping::upstream(release, &[]);
    let mut formats: Vec<String> = Vec::new();
    for medium in &release.media {
        if let Some(format) = medium.format.clone().filter(|f| !formats.contains(f)) {
            formats.push(format);
        }
    }
    let track_count = release
        .media
        .iter()
        .map(|medium| medium.track_count.unwrap_or(medium.tracks.len() as i64))
        .sum();
    let labels = release
        .label_info
        .iter()
        .map(|info| {
            (
                info.label
                    .as_ref()
                    .and_then(|label| label.name.clone())
                    .unwrap_or_default(),
                info.catalog_number
                    .clone()
                    .filter(|number| number != "[none]")
                    .unwrap_or_default(),
            )
        })
        .collect();
    summarise(
        &upstream,
        formats,
        release.media.len() as i64,
        track_count,
        labels,
    )
}

fn discogs_summary(release: &discogs::model::Release) -> (Summary, Values) {
    let upstream = discogs::mapping::upstream(release, None);
    let mut formats: Vec<String> = Vec::new();
    for format in &release.formats {
        if !format.name.is_empty() && !formats.contains(&format.name) {
            formats.push(format.name.clone());
        }
    }
    let track_count = upstream.media.iter().map(|m| m.tracks.len() as i64).sum();
    let labels = release
        .labels
        .iter()
        .map(|label| (label.name.clone(), label.catno.clone()))
        .collect();
    let mut found = summarise(
        &upstream,
        formats,
        upstream.media.len() as i64,
        track_count,
        labels,
    );
    found.1.barcodes = release
        .identifiers
        .iter()
        .filter(|identifier| identifier.kind == "Barcode")
        .map(|identifier| identifier.value.clone())
        .collect();
    found
}

fn summarise(
    upstream: &Upstream,
    formats: Vec<String>,
    medium_count: i64,
    track_count: i64,
    labels: Vec<(String, String)>,
) -> (Summary, Values) {
    let credit = |credited: bool| -> String {
        upstream
            .artist_credit
            .iter()
            .map(|entry| {
                let name = entry
                    .credited_name
                    .as_ref()
                    .filter(|_| credited)
                    .unwrap_or(&entry.artist.name);
                name.original().to_owned()
            })
            .collect()
    };
    let printed: String = upstream
        .artist_credit
        .iter()
        .map(|entry| {
            let name = entry.credited_name.as_ref().unwrap_or(&entry.artist.name);
            format!("{}{}", name.original(), entry.join_phrase)
        })
        .collect();
    (
        Summary {
            title: upstream.title.original().to_owned(),
            artist_credit: printed,
            label: upstream.main_label().label,
            catalogue_number: upstream.main_label().catalogue_number,
            barcode: upstream.barcode.clone(),
            country: upstream.country.clone(),
            date: upstream.date.as_ref().map(|date| date.as_str().to_owned()),
            formats,
            medium_count: Some(medium_count),
            track_count: Some(track_count),
        },
        Values {
            barcodes: upstream.barcode.iter().cloned().collect(),
            labels,
            title: upstream.title.original().to_owned(),
            names: credit(false),
            credited: credit(true),
        },
    )
}

/// One search of `source`, by `by`'s value.
async fn search(
    askers: &Askers,
    source: Source,
    by: By,
    value: &str,
    ours: &Ours,
) -> Result<Vec<Seen>, Trouble> {
    match source {
        Source::MusicBrainz => {
            let query = match by {
                By::Barcode => SearchQuery {
                    barcode: Some(value.to_owned()),
                    ..SearchQuery::default()
                },
                By::CatalogueNumber => SearchQuery {
                    catalogue_number: Some(value.to_owned()),
                    ..SearchQuery::default()
                },
                By::Given => SearchQuery {
                    text: Some(value.to_owned()),
                    ..SearchQuery::default()
                },
                _ => SearchQuery {
                    text: Some(format!(
                        "release:{} AND artist:{}",
                        crate::scans::matching::lucene_phrase(&ours.title),
                        crate::scans::matching::lucene_phrase(&ours.artist)
                    )),
                    ..SearchQuery::default()
                },
            };
            let Some(lucene) = query.lucene() else {
                return Ok(Vec::new());
            };
            let results = askers
                .musicbrainz
                .search_releases(&lucene, SEARCH_LIMIT, 0)
                .await
                .map_err(|error| Failed(format!("MusicBrainz didn't answer a search: {error}")))?;
            Ok(results
                .releases
                .iter()
                .map(|release| musicbrainz_seen(release, by))
                .collect())
        }
        Source::Discogs => {
            let Some(token) = &askers.token else {
                return Ok(Vec::new());
            };
            let query = match by {
                By::Barcode => discogs::SearchQuery {
                    barcode: Some(value.to_owned()),
                    ..Default::default()
                },
                By::CatalogueNumber => discogs::SearchQuery {
                    catalogue_number: Some(value.to_owned()),
                    ..Default::default()
                },
                By::Given => discogs::SearchQuery {
                    text: Some(value.to_owned()),
                    ..Default::default()
                },
                _ => discogs::SearchQuery {
                    text: Some(format!("{} {}", ours.artist, ours.title)),
                    ..Default::default()
                },
            };
            let results = askers
                .discogs
                .search_releases(token, &query, SEARCH_LIMIT, 1)
                .await
                .map_err(|error| discogs_trouble("a search", error))?;
            Ok(results
                .results
                .into_iter()
                .map(|result| {
                    let (artist, title) = result
                        .title
                        .split_once(" - ")
                        .map_or((String::new(), result.title.clone()), |(a, t)| {
                            (a.to_owned(), t.to_owned())
                        });
                    let label = result.label.first().cloned();
                    let catno = Some(result.catno.clone()).filter(|c| !c.is_empty());
                    Seen {
                        id: ExternalId::Discogs(result.id),
                        by,
                        summary: Summary {
                            title: title.clone(),
                            artist_credit: artist.clone(),
                            label: label.clone(),
                            catalogue_number: catno.clone(),
                            barcode: result.barcode.first().cloned(),
                            country: Some(result.country.clone()).filter(|c| !c.is_empty()),
                            date: result.year.map(|year| year.to_string()),
                            formats: result.format.clone(),
                            medium_count: None,
                            track_count: None,
                        },
                        values: Values {
                            barcodes: result.barcode.clone(),
                            labels: vec![(label.unwrap_or_default(), catno.unwrap_or_default())],
                            title,
                            names: artist.clone(),
                            credited: artist,
                        },
                        media: None,
                        document: None,
                    }
                })
                .collect())
        }
    }
}

type Fetch = (Summary, Values, Vec<Vec<Option<i64>>>, Document);

/// A candidate fetched whole, with its related documents. `None` when the
/// source no longer has it.
async fn fetch(askers: &Askers, id: &ExternalId) -> Result<Option<Fetch>, Trouble> {
    match *id {
        ExternalId::MusicBrainz(mbid) => {
            let fetched = match askers.musicbrainz.release(mbid).await {
                Ok(fetched) => fetched,
                Err(musicbrainz::client::Error::NotFound) => return Ok(None),
                Err(error) => return Err(Failed(format!("MusicBrainz didn't answer: {error}"))),
            };
            let (pseudo, _missing) =
                musicbrainz::fetch_pseudo_releases(&askers.musicbrainz, &fetched.parsed)
                    .await
                    .map_err(|error| Failed(format!("MusicBrainz didn't answer: {error}")))?;
            let (summary, values) = musicbrainz_summary(&fetched.parsed);
            let media = musicbrainz::mapping::upstream(&fetched.parsed, &[])
                .media
                .iter()
                .map(|medium| medium.tracks.iter().map(|t| t.length_ms).collect())
                .collect();
            Ok(Some((
                summary,
                values,
                media,
                Document {
                    raw: fetched.raw,
                    related: pseudo
                        .into_iter()
                        .map(|(id, pseudo)| (id.to_string(), pseudo.raw))
                        .collect(),
                },
            )))
        }
        ExternalId::Discogs(discogs_id) => {
            let Some(token) = &askers.token else {
                return Ok(None);
            };
            let fetched = match askers.discogs.release(token, discogs_id).await {
                Ok(fetched) => fetched,
                Err(discogs::client::Error::NotFound) => return Ok(None),
                Err(error) => return Err(discogs_trouble("for a release", error)),
            };
            let (summary, values) = discogs_summary(&fetched.parsed);
            let media = discogs::mapping::upstream(&fetched.parsed, None)
                .media
                .iter()
                .map(|medium| medium.tracks.iter().map(|t| t.length_ms).collect())
                .collect();
            Ok(Some((
                summary,
                values,
                media,
                Document {
                    raw: fetched.raw,
                    related: Vec::new(),
                },
            )))
        }
    }
}

/// Whether two tracklists agree: as many Media, as many Tracks on each,
/// and lengths within [`LENGTH_TOLERANCE_MS`] where both have one.
pub fn tracklists_agree(ours: &[Vec<Option<i64>>], theirs: &[Vec<Option<i64>>]) -> bool {
    ours.len() == theirs.len()
        && ours.iter().zip(theirs).all(|(ours, theirs)| {
            ours.len() == theirs.len()
                && ours.iter().zip(theirs).all(|pair| match pair {
                    (Some(a), Some(b)) => (a - b).abs() <= LENGTH_TOLERANCE_MS,
                    _ => true,
                })
        })
}

/// Each candidate with its strength and why, best first.
async fn grade(
    conn: &mut PgConnection,
    ours: &Ours,
    seen: Vec<Seen>,
) -> Result<Vec<(Seen, Strength, String)>, ApiError> {
    let items = fold(conn, &seen).await?;
    let mut graded: Vec<(Seen, Strength, String)> = seen
        .into_iter()
        .zip(items)
        .filter_map(|(seen, item)| {
            let evidence = matching::values(&item, &ours.facts);
            let tracks = seen
                .media
                .as_deref()
                .map(|theirs| tracklists_agree(&ours.media, theirs));
            let (strength, why) = match seen.by {
                By::Relation => (
                    Strength::Strong,
                    "MusicBrainz links this release and the Release's to each other".to_owned(),
                ),
                By::DiscId => (
                    Strength::Strong,
                    "one of the Release's disc IDs is this release's, and no other's".to_owned(),
                ),
                By::SharedDiscId => (
                    Strength::Weak,
                    "one of the Release's disc IDs is on several releases, this one of them"
                        .to_owned(),
                ),
                By::Barcode | By::CatalogueNumber => {
                    let code = if evidence.contains(&Evidence::Barcode) {
                        Some(("the barcode", "agrees"))
                    } else if evidence.contains(&Evidence::CatalogueNumber) {
                        Some(("the catalogue number and label", "agree"))
                    } else {
                        None
                    };
                    match (code, tracks) {
                        // Found by a code it doesn't have, or a label that
                        // doesn't agree: only the names can count.
                        (None, _) if evidence.contains(&Evidence::Name) => (
                            Strength::Weak,
                            "the artist and title agree, but no code does".to_owned(),
                        ),
                        (None, _) => return None,
                        (Some((code, verb)), Some(true)) => (
                            Strength::Good,
                            format!("{code} {verb}, and so do the Media, Tracks and lengths"),
                        ),
                        (Some((code, verb)), Some(false)) => (
                            Strength::Weak,
                            format!("{code} {verb}, but the tracklist doesn't"),
                        ),
                        (Some((code, verb)), None) => (
                            Strength::Weak,
                            format!("{code} {verb}; its tracklist wasn't compared"),
                        ),
                    }
                }
                By::Given => {
                    let code = if evidence.contains(&Evidence::Barcode) {
                        Some(("the barcode", "agrees"))
                    } else if evidence.contains(&Evidence::CatalogueNumber) {
                        Some(("the catalogue number and label", "agree"))
                    } else {
                        None
                    };
                    match (code, tracks, evidence.contains(&Evidence::Name)) {
                        (Some((code, verb)), Some(true), _) => (
                            Strength::Good,
                            format!("{code} {verb}, and so do the Media, Tracks and lengths"),
                        ),
                        (Some((code, verb)), _, _) => (
                            Strength::Weak,
                            format!("{code} {verb}, but the tracklist doesn't or wasn't compared"),
                        ),
                        (None, _, true) => {
                            (Strength::Weak, "the artist and title agree".to_owned())
                        }
                        (None, _, false) => (
                            Strength::Weak,
                            "nothing agrees but that it was asked for".to_owned(),
                        ),
                    }
                }
                By::Name => {
                    if !evidence.contains(&Evidence::Name) {
                        return None;
                    }
                    (
                        Strength::Weak,
                        if tracks == Some(true) {
                            "the artist and title agree, and so does the tracklist".to_owned()
                        } else {
                            "the artist and title agree".to_owned()
                        },
                    )
                }
            };
            Some((seen, strength, why))
        })
        .collect();
    // Stable: within a strength, the order they were found in.
    graded.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.by.cmp(&b.0.by)));
    Ok(graded)
}

/// Each candidate's values folded as the database folds them
/// (`search_code`), as a matching [`Item`].
async fn fold(conn: &mut PgConnection, seen: &[Seen]) -> sqlx::Result<Vec<Item>> {
    let mut values: Vec<String> = Vec::new();
    for found in seen {
        let v = &found.values;
        values.push(v.title.clone());
        values.push(v.names.clone());
        values.push(v.credited.clone());
        values.extend(v.barcodes.iter().cloned());
        for (label, catno) in &v.labels {
            values.push(label.clone());
            values.push(catno.clone());
        }
    }
    let mut folded = fold_values(conn, values).await?.into_iter();
    let mut next = || folded.next().unwrap_or_default();
    Ok(seen
        .iter()
        .map(|found| {
            let v = &found.values;
            let title = next();
            let artists = vec![next(), next()];
            let barcodes = v
                .barcodes
                .iter()
                .map(|_| next())
                .filter(|b| !b.is_empty())
                .collect();
            let labels = v.labels.iter().map(|_| (next(), next())).collect();
            Item {
                barcodes,
                labels,
                title,
                artists,
                ..Item::default()
            }
        })
        .collect())
}

/// Each of the Releases' Media's Tracks' lengths, by Release, in order.
pub async fn track_lengths(
    conn: &mut PgConnection,
    release_ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<Vec<Option<i64>>>>> {
    let rows = sqlx::query!(
        r#"
        SELECT m.release_id, ARRAY(SELECT k.length_ms::bigint FROM tracks k
                                   WHERE k.medium_id = m.id ORDER BY k.position)
                   AS "lengths!: Vec<Option<i64>>"
        FROM media m WHERE m.release_id = ANY($1) ORDER BY m.release_id, m.position
        "#,
        release_ids,
    )
    .fetch_all(conn)
    .await?;
    let mut lengths: HashMap<i64, Vec<Vec<Option<i64>>>> = HashMap::new();
    for row in rows {
        lengths.entry(row.release_id).or_default().push(row.lengths);
    }
    Ok(lengths)
}

/// `values` folded by `search_code`, in order; `""` for one with nothing
/// left.
async fn fold_values(conn: &mut PgConnection, values: Vec<String>) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar!(
        r#"
        SELECT coalesce(search_code(v), '') AS "folded!"
        FROM unnest($1::text[]) WITH ORDINALITY AS t (v, n)
        ORDER BY n
        "#,
        &values,
    )
    .fetch_all(&mut *conn)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracklists_agree_within_the_tolerance() {
        let ours = vec![vec![Some(200_000), Some(180_000)], vec![Some(60_000)]];
        assert!(tracklists_agree(&ours, &ours));
        assert!(tracklists_agree(
            &ours,
            &[vec![Some(204_000), None], vec![Some(56_000)]]
        ));
        assert!(!tracklists_agree(
            &ours,
            &[vec![Some(206_000), Some(180_000)], vec![Some(60_000)]]
        ));
        assert!(!tracklists_agree(
            &ours,
            &[vec![Some(200_000), Some(180_000)]]
        ));
        assert!(!tracklists_agree(
            &ours,
            &[vec![Some(200_000)], vec![Some(180_000), Some(60_000)]]
        ));
    }
}
