//! Finding one Artist's candidates in the source it lacks (#698).
//!
//! - **Strong, with no requests**: the Releases credited to the Artist and
//!   linked to both sources have a Snapshot from each. Its entry in the
//!   linked source's credit (found by its ID there), and the entry at the
//!   same place in the other source's credit, name its artist in both: the
//!   Release's own credit, or else a Track's at the same Medium and
//!   position. When every such Release agrees, that artist is Strong; when
//!   they disagree, each one found is Weak. Each says which Releases name
//!   it ([`ArtistEvidence`]).
//! - **Strong**: MusicBrainz's `discogs` URL relation, either way, when it
//!   answers exactly one.
//! - **Weak**: a search of the source by name, whose result's name (or a
//!   MusicBrainz alias) is one of the Artist's Original and Variants,
//!   compared by [`name_key`] as the suggested merges compare them.
//!
//! The best few are fetched (MusicBrainz's aliases, area and dates;
//! Discogs' name variations and real name). Every request is in the
//! background lane; a failing source is recorded, a refused Discogs token
//! stops the search.

use std::collections::HashMap;

use sqlx::PgConnection;

use super::{
    ArtistCandidate, ArtistEvidence, CANDIDATES_MAX, Candidate, SuggestedLinkKind,
    find::{Askers, FETCHED, Found},
    url,
};
use crate::{
    AppState, discogs,
    error::ApiError,
    musicbrainz,
    pull::{ArtistLink, Upstream, UpstreamCredit},
    scans::albums::Strength,
    snapshots::{ExternalId, Source},
    suggested_merges::name_key,
};

/// The most Releases linked to both sources an Artist's evidence reads.
const EVIDENCE_RELEASES_MAX: i64 = 50;

/// What an Artist's Release linked to both sources says about it.
#[derive(Debug, Clone)]
pub struct Paired {
    pub release_id: i64,
    pub title: String,
    /// The artist the other source's credit has where the linked source's
    /// has this Artist.
    pub other: ExternalId,
    pub musicbrainz_name: String,
    pub discogs_name: String,
}

/// The name an entry is credited under.
fn credited(entry: &UpstreamCredit) -> String {
    entry
        .credited_name
        .as_ref()
        .unwrap_or(&entry.artist.name)
        .original()
        .to_owned()
}

/// Where `ours` (an artist of `linked`'s) is in `linked`'s mapped release,
/// and who is at the same place in `other`'s: the Release's own credit, or
/// a Track's at the same Medium and position, with as many entries on both.
/// The other artist's ID, and both names, MusicBrainz's first.
pub fn pair(
    ours: ArtistLink,
    linked: &Upstream,
    other: &Upstream,
) -> Option<(ArtistLink, String, String)> {
    let at = |credit: &[UpstreamCredit], theirs: &[UpstreamCredit]| {
        if credit.len() != theirs.len() {
            return None;
        }
        let index = credit
            .iter()
            .position(|entry| entry.artist.link == Some(ours))?;
        let found = &theirs[index];
        Some((
            found.artist.link?,
            credited(&credit[index]),
            credited(found),
        ))
    };
    let found = at(&linked.artist_credit, &other.artist_credit).or_else(|| {
        linked
            .media
            .iter()
            .zip(&other.media)
            .filter(|(a, b)| a.tracks.len() == b.tracks.len())
            .flat_map(|(a, b)| a.tracks.iter().zip(&b.tracks))
            .find_map(|(a, b)| at(a.artist_credit.as_deref()?, b.artist_credit.as_deref()?))
    })?;
    let (theirs, linked_name, other_name) = found;
    Some(match ours {
        ArtistLink::MusicBrainz(_) => (theirs, linked_name, other_name),
        ArtistLink::Discogs(_) => (theirs, other_name, linked_name),
    })
}

/// What the Artist's Releases linked to both sources say, from their
/// newest Snapshots: no requests.
pub async fn paired(
    conn: &mut PgConnection,
    artist_id: i64,
    ours: ArtistLink,
) -> sqlx::Result<Vec<Paired>> {
    let rows = sqlx::query!(
        r#"
        SELECT r.id, t.original AS title, mb.payload AS "musicbrainz!", dg.payload AS "discogs!"
        FROM releases r
        JOIN texts t ON t.id = r.title_id
        JOIN LATERAL (SELECT s.payload FROM source_snapshots s
                      WHERE s.release_id = r.id AND s.source = 'musicbrainz'
                          AND s.external_id = r.musicbrainz_id::text
                      ORDER BY s.fetched_at DESC, s.id DESC LIMIT 1) mb ON true
        JOIN LATERAL (SELECT s.payload FROM source_snapshots s
                      WHERE s.release_id = r.id AND s.source = 'discogs'
                          AND s.external_id = r.discogs_id::text
                      ORDER BY s.fetched_at DESC, s.id DESC LIMIT 1) dg ON true
        WHERE r.musicbrainz_id IS NOT NULL AND r.discogs_id IS NOT NULL
            AND (EXISTS (SELECT 1 FROM artist_credit_entries e
                         WHERE e.credit_id = r.artist_credit_id AND e.artist_id = $1)
                 OR EXISTS (SELECT 1 FROM media m JOIN tracks k ON k.medium_id = m.id
                            JOIN artist_credit_entries e ON e.credit_id = k.artist_credit_id
                            WHERE m.release_id = r.id AND e.artist_id = $1))
        ORDER BY r.id
        LIMIT $2
        "#,
        artist_id,
        EVIDENCE_RELEASES_MAX,
    )
    .fetch_all(conn)
    .await?;
    let mut found = Vec::new();
    for row in rows {
        let Some(musicbrainz) =
            serde_json::from_value::<musicbrainz::model::Release>(row.musicbrainz)
                .ok()
                .map(|release| musicbrainz::mapping::upstream(&release, &[]))
        else {
            continue;
        };
        let Some(discogs) = serde_json::from_value::<discogs::model::Release>(row.discogs)
            .ok()
            .map(|release| discogs::mapping::upstream(&release, None))
        else {
            continue;
        };
        let (linked, other) = match ours {
            ArtistLink::MusicBrainz(_) => (&musicbrainz, &discogs),
            ArtistLink::Discogs(_) => (&discogs, &musicbrainz),
        };
        let Some((theirs, musicbrainz_name, discogs_name)) = pair(ours, linked, other) else {
            continue;
        };
        found.push(Paired {
            release_id: row.id,
            title: row.title,
            other: match theirs {
                ArtistLink::MusicBrainz(id) => ExternalId::MusicBrainz(id),
                ArtistLink::Discogs(id) => ExternalId::Discogs(id),
            },
            musicbrainz_name,
            discogs_name: discogs::mapping::strip_number(&discogs_name).to_owned(),
        });
    }
    Ok(found)
}

/// The candidates `paired` makes: one Strong when every Release agrees,
/// else each Weak, with the evidence.
pub fn from_paired(paired: &[Paired]) -> Vec<(ExternalId, Strength, String, Vec<ArtistEvidence>)> {
    let mut found: Vec<ExternalId> = Vec::new();
    for pair in paired {
        if !found.contains(&pair.other) {
            found.push(pair.other);
        }
    }
    let agree = found.len() == 1;
    found
        .into_iter()
        .map(|id| {
            let evidence: Vec<ArtistEvidence> = paired
                .iter()
                .map(|pair| ArtistEvidence {
                    release_id: pair.release_id,
                    title: pair.title.clone(),
                    musicbrainz_name: pair.musicbrainz_name.clone(),
                    discogs_name: pair.discogs_name.clone(),
                    agrees: pair.other == id,
                })
                .collect();
            let naming = evidence.iter().filter(|e| e.agrees).count();
            let (strength, why) = if agree {
                (
                    Strength::Strong,
                    match naming {
                        1 => "a Release linked to both sources names it in both".to_owned(),
                        n => format!("all {n} Releases linked to both sources name it in both"),
                    },
                )
            } else {
                (
                    Strength::Weak,
                    format!(
                        "{naming} of the {} Releases linked to both sources {} it in both, \
                         {} another",
                        evidence.len(),
                        if naming == 1 { "names" } else { "name" },
                        if evidence.len() - naming == 1 {
                            "the other"
                        } else {
                            "the others"
                        },
                    ),
                )
            };
            (id, strength, why, evidence)
        })
        .collect()
}

/// A candidate as found, before it is fetched.
struct Seen {
    id: ExternalId,
    strength: Strength,
    why: String,
    name: String,
    details: ArtistCandidate,
}

fn details(evidence: Vec<ArtistEvidence>) -> ArtistCandidate {
    ArtistCandidate {
        sort_name: None,
        disambiguation: None,
        aliases: Vec::new(),
        area: None,
        begin: None,
        end: None,
        releases: None,
        releases_here: None,
        releases_browsed: None,
        evidence,
    }
}

/// Look in `source` for the Artist `artist_id`'s entry there. `NotFound`
/// when it is gone.
pub async fn artist(
    state: &AppState,
    askers: &Askers,
    artist_id: i64,
    source: Source,
) -> Result<Found, ApiError> {
    let mut conn = state.db.acquire().await?;
    let row = sqlx::query!(
        r#"
        SELECT a.musicbrainz_id, a.discogs_id, t.original,
               ARRAY(SELECT v.value FROM text_variants v WHERE v.text_id = a.name_id)
                   AS "variants!"
        FROM artists a JOIN texts t ON t.id = a.name_id WHERE a.id = $1
        "#,
        artist_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    let ours = match (row.musicbrainz_id, row.discogs_id) {
        (Some(id), None) => ArtistLink::MusicBrainz(id),
        (None, Some(id)) => ArtistLink::Discogs(id),
        _ => return Ok(Found::default()),
    };
    let mut keys: Vec<String> = std::iter::once(&row.original)
        .chain(&row.variants)
        .filter_map(|form| name_key(form))
        .collect();
    keys.dedup();
    let mut failed: Option<String> = None;
    let mut seen: Vec<Seen> = Vec::new();

    // From the Releases linked to both, asking nothing.
    let paired = paired(&mut conn, artist_id, ours).await?;
    for (id, strength, why, evidence) in from_paired(&paired) {
        if id.source() == source {
            let name = paired
                .iter()
                .find(|pair| pair.other == id)
                .map(|pair| match source {
                    Source::MusicBrainz => pair.musicbrainz_name.clone(),
                    Source::Discogs => pair.discogs_name.clone(),
                })
                .unwrap_or_default();
            seen.push(Seen {
                id,
                strength,
                why,
                name,
                details: details(evidence),
            });
        }
    }
    let strong = |seen: &[Seen]| seen.iter().any(|s| s.strength == Strength::Strong);

    // MusicBrainz's URL relations, when they answer one.
    if !strong(&seen) {
        let related: Result<Vec<ExternalId>, _> = match ours {
            ArtistLink::MusicBrainz(id) => askers
                .musicbrainz
                .artist_discogs_ids(id)
                .await
                .map(|ids| ids.into_iter().map(ExternalId::Discogs).collect()),
            ArtistLink::Discogs(id) => askers
                .musicbrainz
                .discogs_artist_musicbrainz_ids(id)
                .await
                .map(|ids| ids.into_iter().map(ExternalId::MusicBrainz).collect()),
        };
        match related {
            Ok(ids) if ids.len() == 1 => {
                let id = ids[0];
                seen.retain(|s| s.id != id);
                seen.insert(
                    0,
                    Seen {
                        id,
                        strength: Strength::Strong,
                        why: "MusicBrainz links this artist and the Artist's to each other"
                            .to_owned(),
                        name: String::new(),
                        details: details(Vec::new()),
                    },
                );
            }
            Ok(_) | Err(musicbrainz::client::Error::NotFound) => {}
            Err(error) => {
                failed.get_or_insert(format!(
                    "MusicBrainz didn't answer for the artist's links: {error}"
                ));
            }
        }
    }

    // A search by name.
    if !strong(&seen) {
        match search(askers, source, &row.original, &keys, false).await {
            Ok(found) => {
                for found in found {
                    if !seen.iter().any(|s| s.id == found.id) {
                        seen.push(found);
                    }
                }
            }
            Err(Err(error)) => return Err(error),
            Err(Ok(what)) => {
                failed.get_or_insert(what);
            }
        }
    }

    seen.sort_by_key(|s| std::cmp::Reverse(s.strength));
    seen.truncate(CANDIDATES_MAX);
    // Only one to tell apart from another needs its releases counted.
    let count_releases = seen.len() > 1;
    for found in seen.iter_mut().take(FETCHED) {
        let fetched = match fetch(askers, found).await {
            Ok(()) if count_releases => browse(&mut conn, askers, found).await,
            other => other,
        };
        match fetched {
            Ok(()) => {}
            Err(Err(error)) => return Err(error),
            Err(Ok(what)) => {
                failed.get_or_insert(what);
            }
        }
    }
    let candidates = seen
        .into_iter()
        .map(|found| {
            let mut candidate = candidate(
                found.id,
                found.name,
                found.strength,
                found.why,
                found.details.evidence.clone(),
            );
            candidate.artist = Some(found.details);
            candidate
        })
        .collect();
    Ok(Found {
        candidates,
        documents: HashMap::new(),
        lookup_failed: failed,
    })
}

/// What the Sheet asks about an Artist's candidates (#708).
pub enum Asked {
    /// A search by this name.
    Search(String),
    /// This artist.
    Given(ExternalId),
}

/// A User's search of `source` (or an artist they gave) from the Artist
/// `artist_id`'s Suggested link, graded as the Link search grades: what
/// its Releases linked to both say counts, a name agreeing says so, and
/// nothing is dropped. `NotFound` when a given artist isn't the source's.
pub async fn artist_asked(
    state: &AppState,
    askers: &Askers,
    artist_id: i64,
    source: Source,
    asked: &Asked,
) -> Result<Found, ApiError> {
    let mut conn = state.db.acquire().await?;
    let row = sqlx::query!(
        r#"
        SELECT a.musicbrainz_id, a.discogs_id, t.original,
               ARRAY(SELECT v.value FROM text_variants v WHERE v.text_id = a.name_id)
                   AS "variants!"
        FROM artists a JOIN texts t ON t.id = a.name_id WHERE a.id = $1
        "#,
        artist_id,
    )
    .fetch_optional(&mut *conn)
    .await?
    .ok_or(ApiError::NotFound)?;
    let keys: Vec<String> = std::iter::once(&row.original)
        .chain(&row.variants)
        .filter_map(|form| name_key(form))
        .collect();
    let paired = match (row.musicbrainz_id, row.discogs_id) {
        (Some(id), None) => paired(&mut conn, artist_id, ArtistLink::MusicBrainz(id)).await?,
        (None, Some(id)) => paired(&mut conn, artist_id, ArtistLink::Discogs(id)).await?,
        _ => Vec::new(),
    };
    let from_releases = from_paired(&paired);
    let mut failed = None;
    let mut seen = match asked {
        Asked::Search(name) => match search(askers, source, name, &keys, true).await {
            Ok(seen) => seen,
            Err(Err(error)) => return Err(error),
            Err(Ok(what)) => {
                return Err(ApiError::Upstream {
                    message: "the source didn't answer the search",
                    source: anyhow::anyhow!(what),
                });
            }
        },
        Asked::Given(id) => vec![Seen {
            id: *id,
            strength: Strength::Weak,
            why: "asked for".to_owned(),
            name: String::new(),
            details: details(Vec::new()),
        }],
    };
    for found in seen.iter_mut().take(FETCHED) {
        let fetched = match fetch(askers, found).await {
            Ok(()) => browse(&mut conn, askers, found).await,
            other => other,
        };
        match fetched {
            Ok(()) => {}
            Err(Err(error)) => return Err(error),
            Err(Ok(what)) => {
                failed.get_or_insert(what);
            }
        }
    }
    if let Asked::Given(_) = asked
        && seen[0].name.is_empty()
    {
        return Err(match failed {
            Some(what) => ApiError::Upstream {
                message: "the source didn't answer",
                source: anyhow::anyhow!(what),
            },
            None => ApiError::NotFound,
        });
    }
    for found in &mut seen {
        if let Some((_, strength, why, evidence)) =
            from_releases.iter().find(|(id, ..)| *id == found.id)
        {
            found.strength = *strength;
            found.why = why.clone();
            found.details.evidence = evidence.clone();
        } else if std::iter::once(&found.name)
            .chain(&found.details.aliases)
            .any(|form| name_key(form).is_some_and(|key| keys.contains(&key)))
        {
            found.why = "its name is one of the Artist's names".to_owned();
        }
    }
    seen.sort_by_key(|s| std::cmp::Reverse(s.strength));
    seen.truncate(CANDIDATES_MAX);
    let candidates = seen
        .into_iter()
        .map(|found| {
            let mut candidate = candidate(
                found.id,
                found.name,
                found.strength,
                found.why,
                found.details.evidence.clone(),
            );
            candidate.artist = Some(found.details);
            candidate
        })
        .collect();
    Ok(Found {
        candidates,
        documents: HashMap::new(),
        lookup_failed: failed,
    })
}

/// A candidate artist with nothing more than its evidence known.
pub fn candidate(
    id: ExternalId,
    name: String,
    strength: Strength,
    why: String,
    evidence: Vec<ArtistEvidence>,
) -> Candidate {
    Candidate {
        external_id: id.to_string(),
        url: url(SuggestedLinkKind::Artist, &id),
        title: name,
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
        why,
        linked_to: None,
        track_comparison: None,
        artist: Some(details(evidence)),
    }
}

/// Why a request failed: `Ok` for people (a source busy, unreachable),
/// `Err` to stop the search (a refused Discogs token).
type Trouble = Result<String, ApiError>;

fn discogs_trouble(what: &str, error: discogs::client::Error) -> Trouble {
    match error {
        discogs::client::Error::Unauthorized => Err(error.into()),
        error => Ok(format!("Discogs didn't answer {what}: {error}")),
    }
}

/// The source's artists named as the Artist is (`keys`), or with `all`,
/// every one the search finds (a User's own search, #708).
async fn search(
    askers: &Askers,
    source: Source,
    name: &str,
    keys: &[String],
    all: bool,
) -> Result<Vec<Seen>, Trouble> {
    let agrees = |forms: Vec<&str>| {
        all || forms
            .into_iter()
            .any(|form| name_key(form).is_some_and(|key| keys.contains(&key)))
    };
    let why = if all {
        "found by the search".to_owned()
    } else {
        "its name is one of the Artist's names".to_owned()
    };
    match source {
        Source::MusicBrainz => {
            let found = askers
                .musicbrainz
                .search_artists(name, 5)
                .await
                .map_err(|error| Ok(format!("MusicBrainz didn't answer a search: {error}")))?;
            Ok(found
                .into_iter()
                .filter(|artist| {
                    agrees(
                        artist
                            .name
                            .iter()
                            .chain(
                                artist
                                    .aliases
                                    .iter()
                                    .filter_map(|alias| alias.name.as_ref()),
                            )
                            .map(String::as_str)
                            .collect(),
                    )
                })
                .map(|artist| Seen {
                    id: ExternalId::MusicBrainz(artist.id),
                    strength: Strength::Weak,
                    why: why.clone(),
                    name: artist.name.clone().unwrap_or_default(),
                    details: musicbrainz_details(&artist),
                })
                .collect())
        }
        Source::Discogs => {
            let Some(token) = &askers.token else {
                return Ok(Vec::new());
            };
            let found = askers
                .discogs
                .search_artists(token, name, 5)
                .await
                .map_err(|error| discogs_trouble("a search", error))?;
            Ok(found
                .results
                .into_iter()
                .filter(|result| agrees(vec![discogs::mapping::strip_number(&result.title)]))
                .map(|result| Seen {
                    id: ExternalId::Discogs(result.id),
                    strength: Strength::Weak,
                    why: why.clone(),
                    name: discogs::mapping::strip_number(&result.title).to_owned(),
                    details: details(Vec::new()),
                })
                .collect())
        }
    }
}

fn musicbrainz_details(artist: &musicbrainz::model::Artist) -> ArtistCandidate {
    let mut aliases: Vec<String> = Vec::new();
    for alias in &artist.aliases {
        if let Some(name) = alias.name.clone().filter(|name| !aliases.contains(name)) {
            aliases.push(name);
        }
    }
    ArtistCandidate {
        sort_name: artist.sort_name.clone(),
        disambiguation: artist.disambiguation.clone().filter(|d| !d.is_empty()),
        aliases,
        area: artist.area.as_ref().and_then(|area| area.name.clone()),
        begin: artist
            .life_span
            .as_ref()
            .and_then(|span| span.begin.clone()),
        end: artist.life_span.as_ref().and_then(|span| span.end.clone()),
        releases: None,
        releases_here: None,
        releases_browsed: None,
        evidence: Vec::new(),
    }
}

/// Fill in what the source says about `found`, keeping its evidence. One
/// the source no longer has keeps what it has.
async fn fetch(askers: &Askers, found: &mut Seen) -> Result<(), Trouble> {
    let evidence = std::mem::take(&mut found.details.evidence);
    match found.id {
        ExternalId::MusicBrainz(id) => match askers.musicbrainz.artist(id).await {
            Ok(artist) => {
                found.name = artist.name.clone().unwrap_or_default();
                found.details = musicbrainz_details(&artist);
            }
            Err(musicbrainz::client::Error::NotFound) => {}
            Err(error) => {
                found.details.evidence = evidence;
                return Err(Ok(format!(
                    "MusicBrainz didn't answer for an artist: {error}"
                )));
            }
        },
        ExternalId::Discogs(id) => {
            if let Some(token) = &askers.token {
                match askers.discogs.artist(token, id).await {
                    Ok(artist) => {
                        found.name = discogs::mapping::strip_number(&artist.name).to_owned();
                        found.details = ArtistCandidate {
                            sort_name: None,
                            disambiguation: Some(artist.realname).filter(|r| !r.is_empty()),
                            aliases: artist.namevariations,
                            area: None,
                            begin: None,
                            end: None,
                            releases: None,
                            releases_here: None,
                            releases_browsed: None,
                            evidence: Vec::new(),
                        };
                    }
                    Err(discogs::client::Error::NotFound) => {}
                    Err(error) => {
                        found.details.evidence = evidence;
                        return Err(discogs_trouble("for an artist", error));
                    }
                }
            }
        }
    }
    found.details.evidence = evidence;
    Ok(())
}

/// How many releases of the source's a browse reads: one page.
const BROWSED: u32 = 100;

/// Count `found`'s releases on the source, and how many of the first page
/// of them a Release here is linked to: one request (#715).
async fn browse(conn: &mut PgConnection, askers: &Askers, found: &mut Seen) -> Result<(), Trouble> {
    let (total, here, browsed) = match found.id {
        ExternalId::MusicBrainz(id) => {
            let (total, ids) = match askers.musicbrainz.artist_releases(id, BROWSED).await {
                Ok(found) => found,
                Err(musicbrainz::client::Error::NotFound) => return Ok(()),
                Err(error) => {
                    return Err(Ok(format!(
                        "MusicBrainz didn't answer for an artist's releases: {error}"
                    )));
                }
            };
            let here = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM releases WHERE musicbrainz_id = ANY($1)"#,
                &ids
            )
            .fetch_one(&mut *conn)
            .await
            .map_err(|error| Err(error.into()))?;
            (total, here, ids.len() as i64)
        }
        ExternalId::Discogs(id) => {
            let Some(token) = &askers.token else {
                return Ok(());
            };
            let (total, ids) = match askers.discogs.artist_releases(token, id, BROWSED).await {
                Ok(found) => found,
                Err(discogs::client::Error::NotFound) => return Ok(()),
                Err(error) => return Err(discogs_trouble("for an artist's releases", error)),
            };
            let here = sqlx::query_scalar!(
                r#"SELECT count(*) AS "count!" FROM releases WHERE discogs_id = ANY($1)"#,
                &ids
            )
            .fetch_one(&mut *conn)
            .await
            .map_err(|error| Err(error.into()))?;
            (total, here, ids.len() as i64)
        }
    };
    found.details.releases = Some(total);
    found.details.releases_here = Some(here);
    found.details.releases_browsed = Some(browsed);
    Ok(())
}

/// The Artists credited on the Release `release_id` (on it or a Track)
/// that lack `source`, with their link in the other: those whose
/// Suggested links linking it may add to.
pub async fn credited_lacking(
    conn: &mut PgConnection,
    release_id: i64,
    source: Source,
) -> sqlx::Result<Vec<(i64, ArtistLink)>> {
    let rows = sqlx::query!(
        r#"
        SELECT DISTINCT a.id, a.musicbrainz_id, a.discogs_id
        FROM artists a JOIN artist_credit_entries e ON e.artist_id = a.id
        WHERE e.credit_id IN (
                SELECT r.artist_credit_id FROM releases r WHERE r.id = $1
                UNION SELECT k.artist_credit_id FROM media m JOIN tracks k ON k.medium_id = m.id
                      WHERE m.release_id = $1 AND k.artist_credit_id IS NOT NULL)
            AND (a.musicbrainz_id IS NULL) <> (a.discogs_id IS NULL)
        "#,
        release_id,
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| match (source, row.musicbrainz_id, row.discogs_id) {
            (Source::Discogs, Some(id), None) => Some((row.id, ArtistLink::MusicBrainz(id))),
            (Source::MusicBrainz, None, Some(id)) => Some((row.id, ArtistLink::Discogs(id))),
            _ => None,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    use crate::{pull::UpstreamArtist, text::Text};

    fn entry(link: ArtistLink, name: &str) -> UpstreamCredit {
        UpstreamCredit {
            artist: UpstreamArtist {
                link: Some(link),
                name: Text::original_only(name).unwrap(),
                sort_name: None,
            },
            credited_name: None,
            join_phrase: String::new(),
        }
    }

    fn upstream(credit: Vec<UpstreamCredit>) -> Upstream {
        Upstream {
            title: Text::original_only("A Title").unwrap(),
            artist_credit: credit,
            date: None,
            labels: Vec::new(),
            barcode: None,
            country: None,
            genres: Vec::new(),
            packaging: None,
            comes_with: Vec::new(),
            status: None,
            original_date: None,
            release_type: None,
            musicbrainz_release_group_id: None,
            media: Vec::new(),
            warnings: Vec::new(),
        }
    }

    #[test]
    fn an_entry_pairs_by_its_place_in_the_credit() {
        let mb = Uuid::from_u128(1);
        let other_mb = Uuid::from_u128(2);
        let linked = upstream(vec![
            entry(ArtistLink::MusicBrainz(other_mb), "First"),
            entry(ArtistLink::MusicBrainz(mb), "Second"),
        ]);
        let other = upstream(vec![
            entry(ArtistLink::Discogs(10), "First"),
            entry(ArtistLink::Discogs(20), "Second (2)"),
        ]);
        let (found, mb_name, dg_name) = pair(ArtistLink::MusicBrainz(mb), &linked, &other).unwrap();
        assert_eq!(found, ArtistLink::Discogs(20));
        assert_eq!(
            (mb_name.as_str(), dg_name.as_str()),
            ("Second", "Second (2)")
        );
        // Credits of different lengths don't pair.
        let shorter = upstream(vec![entry(ArtistLink::Discogs(20), "Second")]);
        assert!(pair(ArtistLink::MusicBrainz(mb), &linked, &shorter).is_none());
    }

    #[test]
    fn releases_that_agree_are_strong_and_disagreeing_ones_weak() {
        let pair = |release_id, other| Paired {
            release_id,
            title: format!("Release {release_id}"),
            other: ExternalId::Discogs(other),
            musicbrainz_name: "Name".to_owned(),
            discogs_name: "Name".to_owned(),
        };
        let found = from_paired(&[pair(1, 10), pair(2, 10)]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, Strength::Strong);
        assert!(found[0].3.iter().all(|e| e.agrees));
        let found = from_paired(&[pair(1, 10), pair(2, 20)]);
        assert_eq!(found.len(), 2);
        assert!(found.iter().all(|f| f.1 == Strength::Weak));
        assert_eq!(found[0].3.iter().filter(|e| e.agrees).count(), 1);
    }
}
