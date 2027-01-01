//! Releases already here that an unknown disc may be (#432).
//!
//! A disc's candidates are the Discs whose Medium has its disc ID, and a
//! Medium learns its disc ID only when it is first ripped. So a Release
//! that came from elsewhere (0.11's migration, a Discogs import, typed in)
//! has none yet, and when it isn't linked to the MusicBrainz release the
//! disc ID lookup finds either, nothing says it is here. Creating a Release
//! for the disc would then duplicate it.
//!
//! So a disc ID lookup suggests, for each MusicBrainz release it finds, the
//! Releases that are likely the same, by the Discogs import's rules
//! ([`crate::discogs::matching::values`]: values folded as search folds
//! them, barcodes without leading zeros, labels agreeing), each with why
//! ([`Evidence`]):
//!
//! - [`Evidence::DiscogsLink`]: the Release is linked to a Discogs release
//!   with the barcode, as its stored Discogs snapshot says. Nothing is asked
//!   of Discogs: the lookup stays one request to MusicBrainz;
//! - [`Evidence::Barcode`]: the Release has the barcode;
//! - [`Evidence::CatalogueNumber`]: it has one of the labels' catalogue
//!   numbers, and the label agrees when both have one;
//! - [`Evidence::Name`]: its Artist credit and title are the release's,
//!   and it has as many Media, and as many Tracks on the disc's Medium.
//!
//! Only Releases with a Copy the User may edit are suggested, since only
//! such a Copy can be ripped into, and only those Copies come with it.
//! Releases linked to one of the releases the lookup found aren't
//! suggested: the release says so itself (`release_id`). Those linked to
//! another MusicBrainz release are, since editions get linked wrongly too;
//! the User decides whether its link changes. Nothing is linked here:
//! editions differ, so a person picks.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::User,
    copies::{self, Copy},
    discogs::matching::{self, Item},
    error::ApiError,
    musicbrainz::{DiscIdMatch, ReleaseSummary as MusicBrainzSummary},
    releases::{self, ReleaseSummary},
};

/// The most Releases suggested for one MusicBrainz release.
pub const MOST: usize = 10;

/// Why a Release may be the disc's, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = DiscSuggestionEvidence)]
pub enum Evidence {
    /// It is linked to a Discogs release with the MusicBrainz release's
    /// barcode (by its stored Discogs snapshot).
    DiscogsLink,
    /// It has the MusicBrainz release's barcode.
    Barcode,
    /// It has one of the MusicBrainz release's catalogue numbers, and the
    /// label agrees when both have one.
    CatalogueNumber,
    /// Its Artist credit and title are the MusicBrainz release's, ignoring
    /// case, accents and punctuation, and it has as many Media and as many
    /// Tracks on the disc's Medium.
    Name,
}

impl Evidence {
    /// Whether it is enough to offer the Release first. A name alone
    /// isn't: a person looks.
    pub fn is_strong(self) -> bool {
        self != Self::Name
    }
}

/// A Release already here that the disc may be.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = DiscSuggestion)]
pub struct Suggestion {
    pub release: ReleaseSummary,
    /// Why, strongest first.
    pub evidence: Vec<Evidence>,
    /// Its Copies the User may edit, oldest first: what the disc can be
    /// ripped into.
    pub copies: Vec<Copy>,
}

/// What is compared of a local Release besides [`matching::ReleaseFacts`].
struct Local {
    /// Every Barcode identifier of its Discogs snapshots, as compared.
    discogs_barcodes: Vec<String>,
    /// Its Media's positions and how many Tracks each has.
    media: Vec<(i64, i64)>,
}

/// Fill in each match's `suggestions` for `user`. `disc_tracks` is how many
/// audio tracks the disc has, when its table of contents says.
pub async fn suggest(
    db: &PgPool,
    user: &User,
    matches: &mut [DiscIdMatch],
    disc_tracks: Option<i64>,
) -> Result<(), ApiError> {
    if matches.is_empty() {
        return Ok(());
    }
    let mut conn = db.acquire().await?;
    let items = items(&mut conn, matches).await?;
    let linked: Vec<Uuid> = matches.iter().map(|m| m.release.id).collect();
    let barcodes: Vec<String> = items
        .iter()
        .flat_map(|item| item.barcodes.iter().filter_map(|b| matching::barcode(b)))
        .map(str::to_owned)
        .collect();
    let catalogue_numbers: Vec<String> = items
        .iter()
        .flat_map(|item| item.labels.iter().map(|(_, catno)| catno.clone()))
        .filter(|catno| catno.len() >= 4)
        .collect();
    let titles: Vec<String> = items
        .iter()
        .map(|item| item.title.clone())
        .filter(|title| !title.is_empty())
        .collect();
    let rows = sqlx::query!(
        r#"
        SELECT r.id,
               ARRAY(SELECT DISTINCT CASE WHEN c ~ '^[0-9]+$' THEN ltrim(c, '0') ELSE c END
                     FROM source_snapshots s,
                          jsonb_array_elements(CASE WHEN jsonb_typeof(s.payload->'identifiers') = 'array'
                                                    THEN s.payload->'identifiers' ELSE '[]' END) AS i,
                          search_code(i->>'value') AS c
                     WHERE s.release_id = r.id AND s.source = 'discogs'
                         AND s.external_id = r.discogs_id::text AND i->>'type' = 'Barcode'
                         AND c IS NOT NULL)
                   AS "discogs_barcodes!",
               ARRAY(SELECT m.position::bigint FROM media m WHERE m.release_id = r.id
                     ORDER BY m.position) AS "positions!",
               ARRAY(SELECT (SELECT count(*) FROM tracks t WHERE t.medium_id = m.id)
                     FROM media m WHERE m.release_id = r.id ORDER BY m.position)
                   AS "track_counts!"
        FROM releases r
        WHERE (r.musicbrainz_id IS NULL OR r.musicbrainz_id <> ALL($3))
            AND EXISTS (SELECT 1 FROM copies c
                        WHERE c.release_id = r.id AND c.kind = 'physical'
                            AND access_to_collection(c.collection_id, $1, $2) >= 'edit')
            AND (CASE WHEN r.barcode_code ~ '^[0-9]+$' THEN ltrim(r.barcode_code, '0')
                      ELSE r.barcode_code END = ANY($4)
                 -- Any of its Labels' catalogue numbers, or its linked
                 -- Snapshots' (#863).
                 OR r.id IN (SELECT f.id FROM unnest($5::text[]) AS code,
                                 LATERAL releases_with_catalogue_code(code) AS f (id))
                 OR EXISTS (SELECT 1 FROM texts t
                            WHERE t.id = r.title_id AND search_code(t.original) = ANY($6))
                 OR EXISTS (SELECT 1 FROM text_variants v
                            WHERE v.text_id = r.title_id AND search_code(v.value) = ANY($6))
                 OR (r.discogs_id IS NOT NULL AND EXISTS (
                        SELECT 1
                        FROM source_snapshots s,
                             jsonb_array_elements(CASE WHEN jsonb_typeof(s.payload->'identifiers') = 'array'
                                                       THEN s.payload->'identifiers' ELSE '[]' END) AS i,
                             search_code(i->>'value') AS c
                        WHERE s.release_id = r.id AND s.source = 'discogs'
                            AND s.external_id = r.discogs_id::text AND i->>'type' = 'Barcode'
                            AND CASE WHEN c ~ '^[0-9]+$' THEN ltrim(c, '0') ELSE c END = ANY($4))))
        ORDER BY r.id
        "#,
        user.id,
        user.is_admin,
        &linked,
        &barcodes,
        &catalogue_numbers,
        &titles,
    )
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let local: HashMap<i64, Local> = rows
        .into_iter()
        .map(|row| {
            (
                row.id,
                Local {
                    discogs_barcodes: row.discogs_barcodes,
                    media: row.positions.into_iter().zip(row.track_counts).collect(),
                },
            )
        })
        .collect();
    let facts = matching::release_facts(&mut conn, &ids).await?;

    let mut found: Vec<Vec<(i64, Vec<Evidence>)>> = Vec::with_capacity(matches.len());
    for (found_match, item) in matches.iter().zip(&items) {
        let mut suggested: Vec<(i64, Vec<Evidence>)> = ids
            .iter()
            .filter_map(|id| {
                let evidence = evidence(
                    item,
                    &facts.get(id).cloned().unwrap_or_default(),
                    &local[id],
                    found_match,
                    disc_tracks,
                );
                (!evidence.is_empty()).then_some((*id, evidence))
            })
            .collect();
        suggested.sort_by(|a, b| a.1[0].cmp(&b.1[0]).then(a.0.cmp(&b.0)));
        suggested.truncate(MOST);
        found.push(suggested);
    }
    let wanted: Vec<i64> = found
        .iter()
        .flatten()
        .map(|(id, _)| *id)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let summaries = releases::summaries(&mut conn, &wanted).await?;
    let copies = editable_copies(&mut conn, user, &wanted).await?;
    for (found_match, suggested) in matches.iter_mut().zip(found) {
        found_match.suggestions = suggested
            .into_iter()
            .filter_map(|(id, evidence)| {
                // Without an editable Copy (its last one went meanwhile)
                // there is nothing to rip into.
                let copies = copies.get(&id).filter(|copies| !copies.is_empty())?;
                Some(Suggestion {
                    release: summaries.get(&id)?.clone(),
                    evidence,
                    copies: copies.clone(),
                })
            })
            .collect();
    }
    Ok(())
}

/// Why the local Release (`facts`, `local`) may be `found`'s release
/// (`item`), strongest first.
fn evidence(
    item: &Item,
    facts: &matching::ReleaseFacts,
    local: &Local,
    found: &DiscIdMatch,
    disc_tracks: Option<i64>,
) -> Vec<Evidence> {
    let mut evidence = Vec::new();
    if item
        .barcodes
        .iter()
        .filter_map(|b| matching::barcode(b))
        .any(|b| local.discogs_barcodes.iter().any(|d| d == b))
    {
        evidence.push(Evidence::DiscogsLink);
    }
    for value in matching::values(item, facts) {
        evidence.push(match value {
            matching::Evidence::Barcode => Evidence::Barcode,
            matching::Evidence::CatalogueNumber => Evidence::CatalogueNumber,
            matching::Evidence::Name if same_shape(local, found, disc_tracks) => Evidence::Name,
            matching::Evidence::Name | matching::Evidence::ReleaseId => continue,
        });
    }
    evidence
}

/// Whether the local Release has as many Media as `found`'s release, and
/// as many Tracks on the disc's Medium as the disc (or MusicBrainz's
/// medium, when the disc's count isn't known).
fn same_shape(local: &Local, found: &DiscIdMatch, disc_tracks: Option<i64>) -> bool {
    let media = &found.release.media;
    let position = found.medium_positions.first().copied().unwrap_or(1);
    let tracks = disc_tracks.or_else(|| {
        media
            .iter()
            .find(|m| m.position == Some(position))
            .and_then(|m| m.track_count)
    });
    local.media.len() == media.len()
        && tracks.is_some_and(|tracks| {
            local
                .media
                .iter()
                .any(|&(at, count)| at == position && count == tracks)
        })
}

/// What matching compares of each match's release, folded as the
/// database folds (`search_code`).
async fn items(conn: &mut PgConnection, matches: &[DiscIdMatch]) -> sqlx::Result<Vec<Item>> {
    // Every value of every release, in order, folded in one query.
    let mut values: Vec<String> = Vec::new();
    for found in matches {
        let release = &found.release;
        values.push(release.barcode.clone().unwrap_or_default());
        values.push(release.title.clone());
        values.push(names(release, false));
        values.push(names(release, true));
        for label in &release.labels {
            values.push(label.name.clone().unwrap_or_default());
            values.push(
                label
                    .catalogue_number
                    .clone()
                    .filter(|catno| catno != "[none]")
                    .unwrap_or_default(),
            );
        }
    }
    let folded: Vec<String> = sqlx::query_scalar!(
        r#"
        SELECT coalesce(search_code(v), '') AS "folded!"
        FROM unnest($1::text[]) WITH ORDINALITY AS t (v, n)
        ORDER BY n
        "#,
        &values,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut folded = folded.into_iter();
    let mut next = || folded.next().unwrap_or_default();
    Ok(matches
        .iter()
        .map(|found| {
            let barcode = next();
            let title = next();
            let artists = vec![next(), next()];
            let labels = found
                .release
                .labels
                .iter()
                .map(|_| (next(), next()))
                .collect();
            Item {
                barcodes: vec![barcode]
                    .into_iter()
                    .filter(|b| !b.is_empty())
                    .collect(),
                labels,
                title,
                artists,
                ..Item::default()
            }
        })
        .collect())
}

/// The release's credit by its artists' names, or by the names they are
/// credited as, without joining phrases: as matching compares credits.
fn names(release: &MusicBrainzSummary, credited: bool) -> String {
    release
        .artist_credit
        .iter()
        .filter_map(|credit| {
            if credited {
                credit.credited_name.as_ref().or(credit.name.as_ref())
            } else {
                credit.name.as_ref()
            }
        })
        .cloned()
        .collect()
}

/// The Copies of the Releases `ids` that `user` may edit, by Release, each
/// Release's oldest first.
async fn editable_copies(
    conn: &mut PgConnection,
    user: &User,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<Copy>>> {
    let editable: Vec<i64> = sqlx::query_scalar!(
        r#"
        SELECT c.id FROM copies c
        WHERE c.release_id = ANY($1) AND c.kind = 'physical'
            AND access_to_collection(c.collection_id, $2, $3) >= 'edit'
        ORDER BY c.id
        "#,
        ids,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut by_release: HashMap<i64, Vec<Copy>> = HashMap::new();
    for copy in copies::load_many(conn, &editable).await? {
        by_release.entry(copy.release.id).or_default().push(copy);
    }
    Ok(by_release)
}
