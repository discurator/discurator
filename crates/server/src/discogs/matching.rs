//! Which of a Collection's Copies a suggested Copy may already be (#371).
//!
//! A Copy that isn't linked to a Discogs collection item yet (no
//! `discogs_instance_id`: one migrated from 0.11 without it, or added before
//! the Collection was linked) may be one of the items the import suggests.
//! Accepting such a suggestion as a new Copy would duplicate it, so the
//! import matches them, and accepting one that matches links the Copy
//! instead ([`crate::suggested_copies`]).
//!
//! # Candidates
//!
//! A suggestion's candidates are the Collection's Copies that aren't items
//! yet, aren't being pushed (a pending or running update would add the Copy
//! to Discogs as an item of its own) and aren't the User's pick for another
//! suggestion. A Copy that is an item must have its Release linked to the
//! item's Discogs release, since a push reads the item through it, so:
//!
//! - when a Release is linked to the item's Discogs release, only its
//!   Copies are candidates ([`Evidence::ReleaseId`]);
//! - otherwise only Copies of Releases linked to no Discogs release are,
//!   when one of these agrees:
//!   - [`Evidence::Barcode`]: one of the release's barcodes (as the import
//!     fetched it) is the Release's;
//!   - [`Evidence::CatalogueNumber`]: one of its labels' catalogue numbers
//!     is one of the Release's, and the label beside them agrees when both
//!     have one. The Release's are every one of its Labels, and those in
//!     the newest Snapshot of each release it is linked to, pulled or not
//!     (#863, `release_label_codes` in SQL);
//!   - [`Evidence::Name`]: the Artist credit and title are the Release's.
//!
//! Everything is compared as search compares codes (`search_code`: lower
//! case, without accents, and without anything but letters and digits), so
//! `A Change of Seasons` is `A Change Of Seasons`, and `TOCT-24065` is
//! `toct 24065`. Barcodes that are all digits are compared without leading
//! zeros (UPC-A and its EAN-13). A credit is compared by its Artists' names
//! (or the names they are credited as) alone, without joining phrases, and
//! any form of a title (its Original or a Variant) will do. Discogs'
//! `Various` and `Various Artists` are one.
//!
//! # The match
//!
//! - **The User's pick** of a Copy, still a Copy the item can be, is it.
//! - **New Copy**, the User's choice, is no match whatever the candidates.
//! - Otherwise, the one candidate with the strongest evidence is the match
//!   when that evidence is strong (anything but [`Evidence::Name`]) and no
//!   other suggestion that isn't dismissed is matched to the same Copy.
//! - Anything else with candidates is **unsure**: a person picks the Copy
//!   or New Copy. Accepting an unsure suggestion skips it, so nothing is
//!   duplicated by accepting everything.
//!
//! The match is worked out whenever suggestions are read or accepted, from
//! the Copies as they are then, so a Copy added, linked or deleted
//! meanwhile counts.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

/// Why a Copy may be a suggestion's item, strongest first.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "snake_case")]
#[schema(as = CopyMatchEvidence)]
pub enum Evidence {
    /// The Copy's Release is linked to the item's Discogs release.
    ReleaseId,
    /// The Release's barcode is one of the Discogs release's.
    Barcode,
    /// The Release's catalogue number (and label) is one of the Discogs
    /// release's.
    CatalogueNumber,
    /// The Release's Artist credit and title are the Discogs release's,
    /// ignoring case, accents and punctuation.
    Name,
}

impl Evidence {
    /// Whether it is enough to link the Copy without asking.
    pub fn is_strong(self) -> bool {
        self != Self::Name
    }
}

/// A Copy a suggestion may be, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub copy_id: i64,
    /// Strongest first.
    pub evidence: Vec<Evidence>,
}

/// What the User chose for a suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// Nothing: the match is worked out.
    #[default]
    Auto,
    /// This Copy.
    Copy(i64),
    /// A new Copy, whatever matches.
    NewCopy,
}

/// A suggestion's match.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Match {
    /// Best first.
    pub candidates: Vec<Candidate>,
    /// The Copy accepting it links, if any.
    pub link: Option<i64>,
    /// It has candidates but no match: a person picks.
    pub unsure: bool,
    /// The User's choice, as it stands (a pick of a Copy that can't be the
    /// item any more is [`Choice::Auto`]).
    pub choice: Choice,
}

/// What matching needs of a suggestion, its values folded (`search_code`).
#[derive(Debug, Clone, Default)]
pub struct Item {
    pub suggestion_id: i64,
    /// The Release linked to its Discogs release, if any.
    pub linked_release: Option<i64>,
    pub dismissed: bool,
    pub choice: Choice,
    pub barcodes: Vec<String>,
    /// Each label's name and catalogue number (either may be empty).
    pub labels: Vec<(String, String)>,
    pub title: String,
    /// The credit by its Artists' names, and by the names they are
    /// credited as.
    pub artists: Vec<String>,
}

/// What matching needs of a Copy that isn't an item.
#[derive(Debug, Clone, Default)]
pub struct CopyFacts {
    pub copy_id: i64,
    pub release_id: i64,
    /// The Discogs release its Release is linked to.
    pub discogs_id: Option<i64>,
    /// Its update is pending or running.
    pub pushing: bool,
    pub release: ReleaseFacts,
}

/// What matching compares of a Release, its values folded
/// (`search_code`). Ripping's suggestions compare the same ([`values`],
/// `crate::disc_suggestions`).
#[derive(Debug, Clone, Default)]
pub struct ReleaseFacts {
    pub barcode: String,
    /// Each pair of a label and a catalogue number, either of which may be
    /// empty: the Release's Labels, then its linked Snapshots' (#863).
    pub labels: Vec<(String, String)>,
    /// Every form of the title.
    pub titles: Vec<String>,
    pub artists: Vec<String>,
}

/// A barcode as compared: all-digit ones without leading zeros. Too short
/// to mean anything is none.
pub fn barcode(code: &str) -> Option<&str> {
    let code = if code.bytes().all(|byte| byte.is_ascii_digit()) {
        code.trim_start_matches('0')
    } else {
        code
    };
    (code.len() >= 8).then_some(code)
}

/// An artist key as compared: `Various` and `Various Artists` are one.
fn artist(key: &str) -> &str {
    if key == "variousartists" {
        "various"
    } else {
        key
    }
}

/// Whether two labels agree: one is the other, or starts with it
/// (`sony` and `sonymusic`).
fn labels_agree(a: &str, b: &str) -> bool {
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    short.len() >= 3 && long.starts_with(short)
}

/// Why `copy` may be `item`, strongest first; empty when it can't be.
pub fn evidence(item: &Item, copy: &CopyFacts) -> Vec<Evidence> {
    let mut found = Vec::new();
    match item.linked_release {
        Some(release) if copy.release_id == release => found.push(Evidence::ReleaseId),
        Some(_) => return found,
        // Linked to another Discogs release: the item can't be it.
        None if copy.discogs_id.is_some() => return found,
        None => {}
    }
    found.extend(values(item, &copy.release));
    found
}

/// Which of the item's values the Release has, strongest first: its
/// barcode, catalogue number (and label) and name, without the rules for
/// links ([`evidence`] has those). Never [`Evidence::ReleaseId`].
pub fn values(item: &Item, release: &ReleaseFacts) -> Vec<Evidence> {
    let mut found = Vec::new();
    if let Some(code) = barcode(&release.barcode)
        && item.barcodes.iter().any(|b| barcode(b) == Some(code))
    {
        found.push(Evidence::Barcode);
    }
    if release.labels.iter().any(|(ours, number)| {
        number.len() >= 4
            && item.labels.iter().any(|(label, catno)| {
                catno == number
                    && (label.is_empty() || ours.is_empty() || labels_agree(label, ours))
            })
    }) {
        found.push(Evidence::CatalogueNumber);
    }
    let title = !item.title.is_empty() && release.titles.contains(&item.title);
    let credit = item
        .artists
        .iter()
        .filter(|a| !a.is_empty())
        .any(|a| release.artists.iter().any(|c| artist(c) == artist(a)));
    if title && credit {
        found.push(Evidence::Name);
    }
    found
}

/// Whether `copy` can be linked to `item` at all, matching or not: what a
/// User's pick must be.
pub fn can_link(item: &Item, copy: &CopyFacts) -> bool {
    !copy.pushing
        && match item.linked_release {
            Some(release) => copy.release_id == release,
            None => copy.discogs_id.is_none(),
        }
}

/// Match every one of a Collection's suggestions (`items`) against its
/// Copies that aren't items (`copies`), as the module docs describe.
pub fn decide(items: &[Item], copies: &[CopyFacts]) -> HashMap<i64, Match> {
    let by_id: HashMap<i64, &CopyFacts> = copies.iter().map(|c| (c.copy_id, c)).collect();
    // The picks that still stand, by Copy.
    let mut picked: HashMap<i64, i64> = HashMap::new();
    for item in items {
        if let Choice::Copy(copy) = item.choice
            && by_id.get(&copy).is_some_and(|c| can_link(item, c))
        {
            picked.entry(copy).or_insert(item.suggestion_id);
        }
    }
    let mut matches: HashMap<i64, Match> = HashMap::new();
    let mut proposed: HashMap<i64, Vec<i64>> = HashMap::new();
    for item in items {
        let mut candidates: Vec<Candidate> = copies
            .iter()
            .filter(|copy| !copy.pushing)
            .filter(|copy| {
                picked
                    .get(&copy.copy_id)
                    .is_none_or(|s| *s == item.suggestion_id)
            })
            .filter_map(|copy| {
                let evidence = evidence(item, copy);
                (!evidence.is_empty()).then_some(Candidate {
                    copy_id: copy.copy_id,
                    evidence,
                })
            })
            .collect();
        candidates.sort_by(|a, b| {
            a.evidence[0]
                .cmp(&b.evidence[0])
                .then(a.copy_id.cmp(&b.copy_id))
        });
        let choice = match item.choice {
            Choice::Copy(copy) if picked.get(&copy) == Some(&item.suggestion_id) => {
                Choice::Copy(copy)
            }
            Choice::Copy(_) => Choice::Auto,
            other => other,
        };
        let link = match choice {
            Choice::Copy(copy) => Some(copy),
            Choice::NewCopy => None,
            Choice::Auto => {
                let best = candidates.first().map(|c| c.evidence[0]);
                let tied = candidates
                    .iter()
                    .filter(|c| Some(c.evidence[0]) == best)
                    .count();
                match (best, tied) {
                    (Some(best), 1) if best.is_strong() => {
                        let copy = candidates[0].copy_id;
                        if !item.dismissed {
                            proposed.entry(copy).or_default().push(item.suggestion_id);
                        }
                        Some(copy)
                    }
                    _ => None,
                }
            }
        };
        matches.insert(
            item.suggestion_id,
            Match {
                candidates,
                link,
                unsure: false,
                choice,
            },
        );
    }
    // Two suggestions matched to one Copy: a person says which it is.
    let contested: HashSet<i64> = proposed
        .into_values()
        .filter(|suggestions| suggestions.len() > 1)
        .flatten()
        .collect();
    for (suggestion, found) in &mut matches {
        if found.choice == Choice::Auto && contested.contains(suggestion) {
            found.link = None;
        }
        found.unsure =
            found.link.is_none() && found.choice == Choice::Auto && !found.candidates.is_empty();
    }
    matches
}

/// Load what matching needs of the Collection `collection_id`'s
/// suggestions that aren't Copies yet and of its Copies that aren't items,
/// and match them.
pub async fn load(db: &mut PgConnection, collection_id: i64) -> sqlx::Result<HashMap<i64, Match>> {
    let items = sqlx::query!(
        r#"
        SELECT s.id, r.id AS "linked_release?", s.dismissed, s.copy_id, s.new_copy,
               ARRAY(SELECT search_code(b) FROM unnest(s.barcodes) AS b) AS "barcodes!",
               ARRAY(SELECT coalesce(search_code(regexp_replace(l->>'name', '\s+\(\d+\)$', '')), '')
                     FROM jsonb_array_elements(CASE WHEN jsonb_typeof(s.listing->'labels') = 'array'
                                                    THEN s.listing->'labels' ELSE '[]' END)
                         WITH ORDINALITY AS t (l, n)
                     ORDER BY n) AS "label_names!",
               ARRAY(SELECT coalesce(search_code(l->>'catno'), '')
                     FROM jsonb_array_elements(CASE WHEN jsonb_typeof(s.listing->'labels') = 'array'
                                                    THEN s.listing->'labels' ELSE '[]' END)
                         WITH ORDINALITY AS t (l, n)
                     ORDER BY n) AS "catalogue_numbers!",
               coalesce(search_code(s.listing->>'title'), '') AS "title!",
               coalesce((SELECT string_agg(coalesce(search_code(
                                    regexp_replace(a->>'name', '\s+\(\d+\)$', '')), ''), '' ORDER BY n)
                         FROM jsonb_array_elements(CASE WHEN jsonb_typeof(s.listing->'artists') = 'array'
                                                        THEN s.listing->'artists' ELSE '[]' END)
                             WITH ORDINALITY AS t (a, n)), '') AS "artist_names!",
               coalesce((SELECT string_agg(coalesce(search_code(coalesce(
                                    nullif(trim(a->>'anv'), ''),
                                    regexp_replace(a->>'name', '\s+\(\d+\)$', ''))), ''), '' ORDER BY n)
                         FROM jsonb_array_elements(CASE WHEN jsonb_typeof(s.listing->'artists') = 'array'
                                                        THEN s.listing->'artists' ELSE '[]' END)
                             WITH ORDINALITY AS t (a, n)), '') AS "artist_credited!"
        FROM suggested_copies s
        LEFT JOIN releases r ON r.discogs_id = s.discogs_release_id
        WHERE s.collection_id = $1
            AND NOT EXISTS (SELECT 1 FROM copies c WHERE c.discogs_instance_id = s.discogs_instance_id)
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .map(|row| Item {
        suggestion_id: row.id,
        linked_release: row.linked_release,
        dismissed: row.dismissed,
        choice: match (row.copy_id, row.new_copy) {
            (Some(copy), _) => Choice::Copy(copy),
            (None, true) => Choice::NewCopy,
            (None, false) => Choice::Auto,
        },
        barcodes: row.barcodes,
        labels: row.label_names.into_iter().zip(row.catalogue_numbers).collect(),
        title: row.title,
        artists: vec![row.artist_names, row.artist_credited],
    })
    .collect::<Vec<_>>();
    if items.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query!(
        r#"
        SELECT c.id, c.release_id, r.discogs_id,
               EXISTS (SELECT 1 FROM discogs_pushes p
                       WHERE p.copy_id = c.id AND p.kind = 'update'
                           AND p.state IN ('pending', 'running')) AS "pushing!"
        FROM copies c
        JOIN releases r ON r.id = c.release_id
        -- A Digital Copy is never a Discogs item.
        WHERE c.collection_id = $1 AND c.discogs_instance_id IS NULL AND c.kind = 'physical'
        "#,
        collection_id,
    )
    .fetch_all(&mut *db)
    .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.release_id).collect();
    let facts = release_facts(&mut *db, &ids).await?;
    let copies = rows
        .into_iter()
        .map(|row| CopyFacts {
            copy_id: row.id,
            release_id: row.release_id,
            discogs_id: row.discogs_id,
            pushing: row.pushing,
            release: facts.get(&row.release_id).cloned().unwrap_or_default(),
        })
        .collect::<Vec<_>>();
    Ok(decide(&items, &copies))
}

/// What matching compares of the Releases `ids`, by Release.
pub async fn release_facts(
    db: &mut PgConnection,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, ReleaseFacts>> {
    Ok(sqlx::query!(
        r#"
        SELECT r.id,
               coalesce(r.barcode_code, '') AS "barcode!",
               ARRAY(SELECT c.label || chr(9) || c.catalogue_number
                     FROM release_label_codes(r.id) AS c) AS "labels!",
               ARRAY(SELECT search_code(t.original) FROM texts t WHERE t.id = r.title_id
                     UNION
                     SELECT search_code(v.value) FROM text_variants v WHERE v.text_id = r.title_id)
                   AS "titles!",
               ARRAY(SELECT coalesce(string_agg(search_code(n.original), '' ORDER BY e.position), '')
                     FROM artist_credit_entries e
                     JOIN artists a ON a.id = e.artist_id
                     JOIN texts n ON n.id = a.name_id
                     WHERE e.credit_id = r.artist_credit_id
                     UNION
                     SELECT coalesce(string_agg(search_code(coalesce(cn.original, n.original)), ''
                                                ORDER BY e.position), '')
                     FROM artist_credit_entries e
                     JOIN artists a ON a.id = e.artist_id
                     JOIN texts n ON n.id = a.name_id
                     LEFT JOIN texts cn ON cn.id = e.credited_name_id
                     WHERE e.credit_id = r.artist_credit_id
                     UNION
                     -- A single Artist's other names (a romanised one, say).
                     SELECT search_code(v.value)
                     FROM artist_credit_entries e
                     JOIN artists a ON a.id = e.artist_id
                     JOIN text_variants v ON v.text_id = a.name_id
                     WHERE e.credit_id = r.artist_credit_id
                         AND NOT EXISTS (SELECT 1 FROM artist_credit_entries o
                                         WHERE o.credit_id = e.credit_id AND o.position <> e.position))
                   AS "artists!"
        FROM releases r
        WHERE r.id = ANY($1)
        "#,
        ids,
    )
    .fetch_all(&mut *db)
    .await?
    .into_iter()
    .map(|row| {
        (
            row.id,
            ReleaseFacts {
                barcode: row.barcode,
                labels: row
                    .labels
                    .iter()
                    .filter_map(|pair| {
                        let (label, number) = pair.split_once('\t')?;
                        Some((label.to_owned(), number.to_owned()))
                    })
                    .collect(),
                titles: row.titles,
                artists: row.artists,
            },
        )
    })
    .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: i64) -> Item {
        Item {
            suggestion_id: id,
            title: "achangeofseasons".to_owned(),
            artists: vec!["dreamtheater".to_owned()],
            ..Item::default()
        }
    }

    fn copy(id: i64) -> CopyFacts {
        CopyFacts {
            copy_id: id,
            release_id: id * 10,
            release: ReleaseFacts {
                titles: vec!["achangeofseasons".to_owned()],
                artists: vec!["dreamtheater".to_owned()],
                ..ReleaseFacts::default()
            },
            ..CopyFacts::default()
        }
    }

    #[test]
    fn a_name_alone_is_unsure() {
        let found = decide(&[item(1)], &[copy(1)]);
        let m = &found[&1];
        assert_eq!(m.link, None);
        assert!(m.unsure);
        assert_eq!(m.candidates[0].evidence, vec![Evidence::Name]);
    }

    #[test]
    fn a_barcode_links_with_or_without_leading_zeros() {
        let mut i = item(1);
        i.barcodes = vec!["0724384960650".to_owned()];
        let mut c = copy(1);
        c.release.barcode = "724384960650".to_owned();
        c.release.titles = vec!["somethingelse".to_owned()];
        let found = decide(&[i], &[c]);
        assert_eq!(found[&1].link, Some(1));
        assert_eq!(found[&1].candidates[0].evidence, vec![Evidence::Barcode]);
        assert!(!found[&1].unsure);
    }

    #[test]
    fn a_catalogue_number_needs_its_label_to_agree() {
        let mut i = item(1);
        i.title = "x".to_owned();
        i.labels = vec![("sonymusic".to_owned(), "srcs1234".to_owned())];
        let mut c = copy(1);
        let pair = |label: &str, number: &str| (label.to_owned(), number.to_owned());
        c.release.labels = vec![pair("sony", "srcs1234")];
        assert_eq!(evidence(&i, &c), vec![Evidence::CatalogueNumber]);
        c.release.labels = vec![pair("emi", "srcs1234")];
        assert!(evidence(&i, &c).is_empty());
        c.release.labels = vec![pair("", "srcs1234")];
        assert_eq!(evidence(&i, &c), vec![Evidence::CatalogueNumber]);
        // Any of the Release's pairs, the second as well as the first (#863).
        c.release.labels = vec![pair("sony", "srcs1233"), pair("sony", "srcs1234")];
        assert_eq!(evidence(&i, &c), vec![Evidence::CatalogueNumber]);
        // But each number with its own label.
        c.release.labels = vec![pair("sony", "srcs1233"), pair("emi", "srcs1234")];
        assert!(evidence(&i, &c).is_empty());
    }

    #[test]
    fn a_linked_release_takes_only_its_own_copies() {
        let mut i = item(1);
        i.linked_release = Some(20);
        let mut other = copy(1);
        other.release.barcode = "12345678".to_owned();
        i.barcodes = vec!["12345678".to_owned()];
        let found = decide(&[i], &[other, copy(2)]);
        assert_eq!(found[&1].link, Some(2));
        assert_eq!(found[&1].candidates.len(), 1);
        assert_eq!(found[&1].candidates[0].evidence[0], Evidence::ReleaseId);
    }

    #[test]
    fn a_copy_of_a_release_linked_elsewhere_is_no_candidate() {
        let mut c = copy(1);
        c.discogs_id = Some(99);
        let found = decide(&[item(1)], &[c]);
        assert!(found[&1].candidates.is_empty());
        assert!(!found[&1].unsure);
    }

    #[test]
    fn two_strong_candidates_are_unsure() {
        let mut i = item(1);
        i.linked_release = Some(10);
        let mut a = copy(1);
        let mut b = copy(2);
        a.release_id = 10;
        b.release_id = 10;
        let found = decide(&[i], &[a, b]);
        assert_eq!(found[&1].link, None);
        assert!(found[&1].unsure);
        assert_eq!(found[&1].candidates.len(), 2);
    }

    #[test]
    fn the_strongest_candidate_wins_over_names() {
        let mut i = item(1);
        i.barcodes = vec!["12345678".to_owned()];
        let mut a = copy(1);
        a.release.barcode = "12345678".to_owned();
        let found = decide(&[i], &[a, copy(2)]);
        assert_eq!(found[&1].link, Some(1));
        assert_eq!(
            found[&1].candidates[0].evidence,
            vec![Evidence::Barcode, Evidence::Name]
        );
        assert_eq!(found[&1].candidates[1].copy_id, 2);
    }

    #[test]
    fn two_suggestions_matched_to_one_copy_are_unsure() {
        let mut a = item(1);
        let mut b = item(2);
        a.barcodes = vec!["12345678".to_owned()];
        b.barcodes = vec!["12345678".to_owned()];
        let mut c = copy(1);
        c.release.barcode = "12345678".to_owned();
        let found = decide(&[a.clone(), b.clone()], std::slice::from_ref(&c));
        assert!(found[&1].unsure && found[&2].unsure);
        // A dismissed one doesn't contend.
        b.dismissed = true;
        let found = decide(&[a, b], &[c]);
        assert_eq!(found[&1].link, Some(1));
    }

    #[test]
    fn a_pick_takes_the_copy_from_the_others() {
        let mut a = item(1);
        a.choice = Choice::Copy(1);
        let b = item(2);
        let found = decide(&[a, b], &[copy(1)]);
        assert_eq!(found[&1].link, Some(1));
        assert_eq!(found[&1].choice, Choice::Copy(1));
        assert!(found[&2].candidates.is_empty());
        assert!(!found[&2].unsure);
    }

    #[test]
    fn a_pick_that_cant_be_linked_is_forgotten() {
        let mut a = item(1);
        a.choice = Choice::Copy(1);
        let mut c = copy(1);
        c.discogs_id = Some(5);
        let found = decide(&[a], &[c]);
        assert_eq!(found[&1].choice, Choice::Auto);
        assert_eq!(found[&1].link, None);
    }

    #[test]
    fn new_copy_is_no_match_and_not_unsure() {
        let mut a = item(1);
        a.choice = Choice::NewCopy;
        a.barcodes = vec!["12345678".to_owned()];
        let mut c = copy(1);
        c.release.barcode = "12345678".to_owned();
        let found = decide(&[a], &[c]);
        assert_eq!(found[&1].link, None);
        assert!(!found[&1].unsure);
        assert_eq!(found[&1].candidates.len(), 1);
    }

    #[test]
    fn copies_being_pushed_are_no_candidates() {
        let mut c = copy(1);
        c.pushing = true;
        let found = decide(&[item(1)], &[c]);
        assert!(found[&1].candidates.is_empty());
    }

    #[test]
    fn various_artists_are_various() {
        let mut i = item(1);
        i.artists = vec!["various".to_owned()];
        let mut c = copy(1);
        c.release.artists = vec!["variousartists".to_owned()];
        assert_eq!(evidence(&i, &c), vec![Evidence::Name]);
    }
}
