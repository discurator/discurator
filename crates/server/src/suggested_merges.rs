//! Suggested merges (#400): pairs of Artists that are likely one performer,
//! for a User to merge ([`crate::artist_merge`]) or dismiss.
//!
//! An Administrator runs the search; it runs in the background, one at a time,
//! with its progress in `suggested_merge_searches` and on
//! `suggested_merges_changed`. It finds two kinds of pair:
//!
//! - **Confirmed**: an Artist with a MusicBrainz ID and no Discogs ID whose
//!   MusicBrainz artist links the Discogs ID another Artist has (and that
//!   one has no MusicBrainz ID), or the same found from the Discogs side.
//!   MusicBrainz keeps one relation between an artist and its Discogs page,
//!   so asking from either side finds the same pairs: the search asks from
//!   whichever side has fewer Artists, one request each, at MusicBrainz's
//!   pace (the shared client's rate limit).
//! - **Possible**: two Artists with a name form (Original or Variant) that is
//!   the same once case, accents, punctuation and a leading "The" are
//!   ignored ([`name_key`]), where one has only a Discogs ID and the other
//!   only a MusicBrainz ID, or one has neither.
//!
//! Never a pair whose Artists both have a different ID from one source.
//! A search replaces the pairs not dismissed; a dismissed pair is kept, so
//! no search suggests it again, until a User brings it back
//! ([`undismiss`]). A pair drops out once either Artist is
//! merged or deleted (the rows cascade) or changes (the revisions it was
//! found at no longer hold), until a search finds it again.

use std::collections::{BTreeSet, HashMap, HashSet};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    artist_merge::{self, ArtistMergeInput},
    artists::{self, Artist},
    error::ApiError,
    events::LiveEvent,
};

/// Why two Artists are suggested.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "suggested_merge_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum SuggestedMergeKind {
    /// MusicBrainz ties one's MusicBrainz ID to the other's Discogs ID.
    Confirmed,
    /// Their names are the same, ignoring case, accents, punctuation and a
    /// leading "The".
    Possible,
}

/// Where the latest search is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "suggested_merge_search_state", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum SuggestedMergeSearchState {
    Running,
    /// Done: its pairs are the list's.
    Finished,
    /// Stopped by an error, which `error` says.
    Failed,
    /// Stopped by the server stopping: run it again.
    Interrupted,
}

/// The latest search for suggested merges.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SuggestedMergeSearch {
    pub state: SuggestedMergeSearchState,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    /// The Artists to ask MusicBrainz about.
    pub to_ask: i64,
    /// Of `to_ask`, those asked so far.
    pub asked: i64,
    /// Lookups that failed (MusicBrainz busy or unreachable); their Artists
    /// may have confirmed pairs it didn't find.
    pub failed: i64,
    /// What it found, once finished.
    pub confirmed: i64,
    pub possible: i64,
    pub error: Option<String>,
}

/// One of a pair's Artists, with how much credits it.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedMergeArtist {
    pub artist: Artist,
    /// Releases whose own Artist credit names it.
    pub releases: i64,
    /// Tracks whose Artist credit names it.
    pub tracks: i64,
}

/// Two Artists that are likely one.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedMerge {
    pub id: i64,
    pub kind: SuggestedMergeKind,
    /// The pair, the older Artist first.
    pub artists: [SuggestedMergeArtist; 2],
    /// The one to keep, unless the User picks the other: the one more
    /// Releases and Tracks credit, then the older.
    pub keep_id: i64,
    pub found_at: DateTime<Utc>,
    /// When it was dismissed; `null` for one that is suggested.
    pub dismissed_at: Option<DateTime<Utc>>,
}

/// The list of suggested merges.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedMergeList {
    /// Confirmed first, then by the first Artist's sort name; dismissed
    /// ones, the latest dismissed first.
    pub merges: Vec<SuggestedMerge>,
    /// How many pairs are dismissed.
    pub dismissed: i64,
    /// The latest search, if one has run.
    pub search: Option<SuggestedMergeSearch>,
}

// --- Finding pairs ---

/// A name form as the possible pairs compare it: lower case, accents and
/// punctuation dropped, a leading "The" too, and nothing but letters and
/// digits left (so "The Beatles", "Beatles" and "BEATLES!" agree, and so do
/// "Sigur Rós" and "Sigur Ros"). `None` for one with nothing left.
pub fn name_key(form: &str) -> Option<String> {
    let folded: String = form
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect();
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let words = match words.as_slice() {
        ["the", rest @ ..] if !rest.is_empty() => rest,
        all => all,
    };
    let key = words.concat();
    (!key.is_empty()).then_some(key)
}

/// What the search knows of an Artist.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub id: i64,
    pub revision: i64,
    pub musicbrainz_id: Option<Uuid>,
    pub discogs_id: Option<i64>,
    /// Its name's Original and Variants.
    pub forms: Vec<String>,
}

/// Whether two Artists may be a possible pair by their links: one with only
/// a Discogs ID and one with only a MusicBrainz ID, or one with neither.
pub fn may_pair(a: &Candidate, b: &Candidate) -> bool {
    let only_discogs = |c: &Candidate| c.discogs_id.is_some() && c.musicbrainz_id.is_none();
    let only_musicbrainz = |c: &Candidate| c.musicbrainz_id.is_some() && c.discogs_id.is_none();
    let neither = |c: &Candidate| c.musicbrainz_id.is_none() && c.discogs_id.is_none();
    (only_discogs(a) && only_musicbrainz(b))
        || (only_musicbrainz(a) && only_discogs(b))
        || neither(a)
        || neither(b)
}

/// The possible pairs among `candidates`, each `(lower id, higher id)`.
pub fn possible_pairs(candidates: &[Candidate]) -> BTreeSet<(i64, i64)> {
    let mut by_key: HashMap<String, BTreeSet<usize>> = HashMap::new();
    for (index, candidate) in candidates.iter().enumerate() {
        for form in &candidate.forms {
            if let Some(key) = name_key(form) {
                by_key.entry(key).or_default().insert(index);
            }
        }
    }
    let mut pairs = BTreeSet::new();
    for same in by_key.values().filter(|same| same.len() > 1) {
        let same: Vec<usize> = same.iter().copied().collect();
        for (i, &a) in same.iter().enumerate() {
            for &b in &same[i + 1..] {
                let (a, b) = (&candidates[a], &candidates[b]);
                if may_pair(a, b) {
                    pairs.insert((a.id.min(b.id), a.id.max(b.id)));
                }
            }
        }
    }
    pairs
}

/// Every Artist, with its name forms, as the search needs them.
async fn candidates(db: &PgPool) -> sqlx::Result<Vec<Candidate>> {
    let rows = sqlx::query!(
        r#"
        SELECT a.id, a.revision, a.musicbrainz_id, a.discogs_id, t.original,
               ARRAY(SELECT v.value FROM text_variants v WHERE v.text_id = a.name_id) AS "variants!"
        FROM artists a JOIN texts t ON t.id = a.name_id
        ORDER BY a.id
        "#
    )
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut forms = vec![row.original];
            forms.extend(row.variants);
            Candidate {
                id: row.id,
                revision: row.revision,
                musicbrainz_id: row.musicbrainz_id,
                discogs_id: row.discogs_id,
                forms,
            }
        })
        .collect())
}

// --- The search ---

/// The latest search, if one has run.
pub async fn search(db: &PgPool) -> sqlx::Result<Option<SuggestedMergeSearch>> {
    let row = sqlx::query!(
        r#"
        SELECT state AS "state: SuggestedMergeSearchState", started_at, finished_at,
               to_ask, asked, failed, confirmed, possible, error
        FROM suggested_merge_searches
        "#
    )
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| SuggestedMergeSearch {
        state: row.state,
        started_at: row.started_at,
        finished_at: row.finished_at,
        to_ask: row.to_ask.into(),
        asked: row.asked.into(),
        failed: row.failed.into(),
        confirmed: row.confirmed.into(),
        possible: row.possible.into(),
        error: row.error,
    }))
}

/// Mark a search the last server left running as interrupted, at startup.
pub async fn interrupt_running(db: &PgPool) -> sqlx::Result<u64> {
    Ok(sqlx::query!(
        r#"
        UPDATE suggested_merge_searches
        SET state = 'interrupted', finished_at = now(),
            error = 'the server stopped while it ran: run it again'
        WHERE state = 'running'
        "#
    )
    .execute(db)
    .await?
    .rows_affected())
}

async fn announce(state: &AppState) {
    match search(&state.db).await {
        Ok(Some(search)) => {
            state.events.publish(LiveEvent::SuggestedMergesChanged {
                state: Some(search.state),
                asked: search.asked,
                to_ask: search.to_ask,
            });
        }
        Ok(None) => {}
        Err(error) => tracing::warn!(error = %error, "couldn't read the suggested merges' search"),
    }
}

/// Start a search in the background, and answer it as it starts.
/// `Conflict` while one is running.
pub async fn start(state: &AppState) -> Result<SuggestedMergeSearch, ApiError> {
    let started = sqlx::query_scalar!(
        r#"
        INSERT INTO suggested_merge_searches (state) VALUES ('running')
        ON CONFLICT (one) DO UPDATE
        SET state = 'running', started_at = now(), finished_at = NULL, to_ask = 0, asked = 0,
            failed = 0, confirmed = 0, possible = 0, error = NULL
        WHERE suggested_merge_searches.state <> 'running'
        RETURNING started_at
        "#
    )
    .fetch_optional(&state.db)
    .await?;
    let Some(started_at) = started else {
        return Err(ApiError::Conflict(
            "the search for Suggested merges is running already".to_owned(),
        ));
    };
    let found = search(&state.db).await?;
    announce(state).await;
    let task = state.clone();
    tokio::spawn(async move {
        if let Err(error) = run(&task, started_at).await {
            tracing::error!(error = %error, "the search for suggested merges failed");
            let _ = sqlx::query!(
                r#"
                UPDATE suggested_merge_searches
                SET state = 'failed', finished_at = now(), error = $2
                WHERE started_at = $1 AND state = 'running'
                "#,
                started_at,
                format!("{error}"),
            )
            .execute(&task.db)
            .await;
        }
        announce(&task).await;
    });
    found.ok_or_else(|| sqlx::Error::RowNotFound.into())
}

/// The search that started at `started_at`.
async fn run(state: &AppState, started_at: DateTime<Utc>) -> anyhow::Result<()> {
    let candidates = candidates(&state.db).await?;
    let mut pairs: HashMap<(i64, i64), SuggestedMergeKind> = possible_pairs(&candidates)
        .into_iter()
        .map(|pair| (pair, SuggestedMergeKind::Possible))
        .collect();

    // Confirmed pairs, asked from the smaller side.
    let by_musicbrainz: HashMap<Uuid, &Candidate> = candidates
        .iter()
        .filter_map(|c| Some((c.musicbrainz_id?, c)))
        .collect();
    let by_discogs: HashMap<i64, &Candidate> = candidates
        .iter()
        .filter_map(|c| Some((c.discogs_id?, c)))
        .collect();
    let only_musicbrainz: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.musicbrainz_id.is_some() && c.discogs_id.is_none())
        .collect();
    let only_discogs: Vec<&Candidate> = candidates
        .iter()
        .filter(|c| c.discogs_id.is_some() && c.musicbrainz_id.is_none())
        .collect();
    let ask_musicbrainz_side = only_musicbrainz.len() <= only_discogs.len();
    let to_ask = if only_musicbrainz.is_empty() || only_discogs.is_empty() {
        Vec::new()
    } else if ask_musicbrainz_side {
        only_musicbrainz
    } else {
        only_discogs
    };
    let total = i32::try_from(to_ask.len()).unwrap_or(i32::MAX);
    sqlx::query!(
        "UPDATE suggested_merge_searches SET to_ask = $2 WHERE started_at = $1",
        started_at,
        total,
    )
    .execute(&state.db)
    .await?;
    announce(state).await;
    let mut failed = 0;
    for (asked, candidate) in to_ask.iter().enumerate() {
        let partner = if let Some(id) = candidate.musicbrainz_id {
            match state.musicbrainz.artist_discogs_ids(id).await {
                Ok(ids) if ids.len() == 1 => by_discogs.get(&ids[0]).copied(),
                Ok(_) | Err(crate::musicbrainz::client::Error::NotFound) => None,
                Err(error) => {
                    tracing::warn!(artist = candidate.id, error = %error, "couldn't ask MusicBrainz about an Artist");
                    failed += 1;
                    None
                }
            }
        } else if let Some(id) = candidate.discogs_id {
            match state.musicbrainz.discogs_artist_musicbrainz_ids(id).await {
                Ok(ids) if ids.len() == 1 => by_musicbrainz.get(&ids[0]).copied(),
                Ok(_) => None,
                Err(error) => {
                    tracing::warn!(artist = candidate.id, error = %error, "couldn't ask MusicBrainz about an Artist");
                    failed += 1;
                    None
                }
            }
        } else {
            None
        };
        // The partner must lack the ID the candidate has, or they clash.
        if let Some(partner) = partner.filter(|p| {
            p.id != candidate.id
                && (candidate.musicbrainz_id.is_none() || p.musicbrainz_id.is_none())
                && (candidate.discogs_id.is_none() || p.discogs_id.is_none())
        }) {
            let pair = (candidate.id.min(partner.id), candidate.id.max(partner.id));
            pairs.insert(pair, SuggestedMergeKind::Confirmed);
        }
        let still = sqlx::query_scalar!(
            r#"
            UPDATE suggested_merge_searches SET asked = $2, failed = $3
            WHERE started_at = $1 AND state = 'running'
            RETURNING 1 AS "one!"
            "#,
            started_at,
            i32::try_from(asked + 1).unwrap_or(i32::MAX),
            failed,
        )
        .fetch_optional(&state.db)
        .await?;
        if still.is_none() {
            // Interrupted or overtaken: leave the pairs as they were.
            return Ok(());
        }
        announce(state).await;
    }

    // Replace the pairs not dismissed with these.
    let revisions: HashMap<i64, i64> = candidates.iter().map(|c| (c.id, c.revision)).collect();
    let mut ids = (Vec::new(), Vec::new());
    let mut kinds = Vec::new();
    let mut revs = (Vec::new(), Vec::new());
    for (&(a, b), &kind) in &pairs {
        ids.0.push(a);
        ids.1.push(b);
        kinds.push(kind);
        revs.0.push(revisions[&a]);
        revs.1.push(revisions[&b]);
    }
    let confirmed = kinds
        .iter()
        .filter(|kind| **kind == SuggestedMergeKind::Confirmed)
        .count();
    let mut tx = state.db.begin().await?;
    sqlx::query!("DELETE FROM suggested_merges WHERE dismissed_at IS NULL")
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r#"
        INSERT INTO suggested_merges (artist_id, other_id, kind, artist_revision, other_revision)
        SELECT p.artist_id, p.other_id, p.kind, p.artist_revision, p.other_revision
        FROM UNNEST($1::bigint[], $2::bigint[], $3::suggested_merge_kind[], $4::bigint[], $5::bigint[])
            AS p (artist_id, other_id, kind, artist_revision, other_revision)
        -- Gone meanwhile: nothing to suggest.
        WHERE EXISTS (SELECT 1 FROM artists WHERE id = p.artist_id)
          AND EXISTS (SELECT 1 FROM artists WHERE id = p.other_id)
        ON CONFLICT (artist_id, other_id) DO NOTHING
        "#,
        &ids.0,
        &ids.1,
        &kinds as &[SuggestedMergeKind],
        &revs.0,
        &revs.1,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"
        UPDATE suggested_merge_searches
        SET state = 'finished', finished_at = now(), confirmed = $2, possible = $3
        WHERE started_at = $1 AND state = 'running'
        "#,
        started_at,
        i32::try_from(confirmed).unwrap_or(i32::MAX),
        i32::try_from(kinds.len() - confirmed).unwrap_or(i32::MAX),
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        confirmed,
        possible = kinds.len() - confirmed,
        failed,
        "searched for suggested merges"
    );
    Ok(())
}

// --- The list ---

/// The pairs to suggest: not dismissed, and both Artists as they were when
/// found. Or with `dismissed`, every dismissed pair instead, whatever has
/// changed about its Artists since.
pub async fn list(db: &PgPool, dismissed: bool) -> Result<SuggestedMergeList, ApiError> {
    // The search first: a search commits its pairs with its state, so once
    // this reads it finished, the pairs read next are its.
    let search = search(db).await?;
    let rows = sqlx::query!(
        r#"
        SELECT m.id, m.kind AS "kind: SuggestedMergeKind", m.artist_id, m.other_id, m.found_at,
               m.dismissed_at
        FROM suggested_merges m
        JOIN artists a ON a.id = m.artist_id
        JOIN artists o ON o.id = m.other_id
        WHERE CASE WHEN $1 THEN m.dismissed_at IS NOT NULL
                   ELSE m.dismissed_at IS NULL AND a.revision = m.artist_revision
                        AND o.revision = m.other_revision END
        ORDER BY m.dismissed_at DESC, m.kind, lower(a.sort_name), m.id
        "#,
        dismissed,
    )
    .fetch_all(db)
    .await?;
    let ids: Vec<i64> = rows
        .iter()
        .flat_map(|row| [row.artist_id, row.other_id])
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let counts: HashMap<i64, (i64, i64)> = sqlx::query!(
        r#"
        SELECT a.id AS "id!",
               (SELECT count(DISTINCT r.id) FROM releases r
                JOIN artist_credit_entries e ON e.credit_id = r.artist_credit_id
                WHERE e.artist_id = a.id) AS "releases!",
               (SELECT count(DISTINCT t.id) FROM tracks t
                JOIN artist_credit_entries e ON e.credit_id = t.artist_credit_id
                WHERE e.artist_id = a.id) AS "tracks!"
        FROM artists a WHERE a.id = ANY ($1)
        "#,
        &ids,
    )
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|row| (row.id, (row.releases, row.tracks)))
    .collect();
    let mut conn = db.acquire().await?;
    let artists = artists::get_many(&mut conn, &ids).await?;
    let mut merges = Vec::with_capacity(rows.len());
    for row in rows {
        let (Some(a), Some(b)) = (
            artists.get(&row.artist_id).cloned(),
            artists.get(&row.other_id).cloned(),
        ) else {
            continue;
        };
        let pair = [a, b].map(|artist| {
            let (releases, tracks) = counts.get(&artist.id).copied().unwrap_or_default();
            SuggestedMergeArtist {
                artist,
                releases,
                tracks,
            }
        });
        let keep_id = keep(&pair[0], &pair[1]);
        merges.push(SuggestedMerge {
            id: row.id,
            kind: row.kind,
            artists: pair,
            keep_id,
            found_at: row.found_at,
            dismissed_at: row.dismissed_at,
        });
    }
    let dismissed = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM suggested_merges WHERE dismissed_at IS NOT NULL"#
    )
    .fetch_one(db)
    .await?;
    Ok(SuggestedMergeList {
        merges,
        dismissed,
        search,
    })
}

/// Which of a pair to keep: the one more credits name, then the older.
fn keep(a: &SuggestedMergeArtist, b: &SuggestedMergeArtist) -> i64 {
    let weight = |x: &SuggestedMergeArtist| {
        (
            x.releases + x.tracks,
            std::cmp::Reverse((x.artist.created_at, x.artist.id)),
        )
    };
    if weight(b) > weight(a) {
        b.artist.id
    } else {
        a.artist.id
    }
}

/// Dismiss the pair `id`, so no search suggests it again. `false` if there
/// is no such pair.
pub async fn dismiss(db: &PgPool, id: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query!(
        "UPDATE suggested_merges SET dismissed_at = coalesce(dismissed_at, now()) WHERE id = $1",
        id
    )
    .execute(db)
    .await?
    .rows_affected()
        > 0)
}

/// Suggest the dismissed pair `id` again, from its Artists as they are now,
/// so it is listed even if they have changed since it was found. The next
/// search keeps it only if it finds it too, as any other. `false` if there is
/// no such pair, and nothing to do for one that isn't dismissed. `Conflict`
/// when the Artists have a different ID from one source by now: such a pair
/// is never suggested.
pub async fn undismiss(db: &PgPool, id: i64) -> Result<bool, ApiError> {
    let brought_back = sqlx::query!(
        r#"
        UPDATE suggested_merges m
        SET dismissed_at = NULL, artist_revision = a.revision, other_revision = o.revision
        FROM artists a, artists o
        WHERE m.id = $1 AND m.dismissed_at IS NOT NULL
          AND a.id = m.artist_id AND o.id = m.other_id
          AND (a.musicbrainz_id <> o.musicbrainz_id) IS NOT TRUE
          AND (a.discogs_id <> o.discogs_id) IS NOT TRUE
        "#,
        id
    )
    .execute(db)
    .await?
    .rows_affected();
    if brought_back > 0 {
        return Ok(true);
    }
    let dismissed = sqlx::query_scalar!(
        r#"SELECT dismissed_at IS NOT NULL AS "dismissed!" FROM suggested_merges WHERE id = $1"#,
        id
    )
    .fetch_optional(db)
    .await?;
    match dismissed {
        None => Ok(false),
        Some(false) => Ok(true),
        Some(true) => Err(ApiError::Conflict(
            "the Artists are linked to different MusicBrainz or Discogs artists now, so they \
             aren't suggested as one: change a link first"
                .to_owned(),
        )),
    }
}

/// A pair to merge, and which of its Artists to keep.
#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestedMergeChoice {
    /// The pair's id.
    pub id: i64,
    /// The Artist to keep, one of the two; left out, the one it suggests.
    #[serde(default)]
    pub keep_id: Option<i64>,
}

/// A pair that wasn't merged, and why.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedMergeSkipped {
    pub id: i64,
    /// Why, for people.
    pub reason: String,
}

/// What merging several pairs did.
#[derive(Debug, Serialize, ToSchema)]
pub struct SuggestedMergesMerged {
    /// The pairs merged, each into the Artist it suggested keeping.
    pub merged: Vec<i64>,
    pub skipped: Vec<SuggestedMergeSkipped>,
}

/// Merge each of the pairs `choices` names that is still suggested, each
/// into the Artist it picks (else the one it suggests keeping) and from the
/// revisions it was found at, one
/// merge (one transaction) at a time, publishing as a merge does. A pair
/// that is gone, changed, or refused is skipped, saying why.
pub async fn merge_many(
    state: &AppState,
    choices: &[SuggestedMergeChoice],
) -> Result<SuggestedMergesMerged, ApiError> {
    let mut done = SuggestedMergesMerged {
        merged: Vec::new(),
        skipped: Vec::new(),
    };
    let listed = list(&state.db, false).await?;
    let by_id: HashMap<i64, &SuggestedMerge> = listed
        .merges
        .iter()
        .map(|merge| (merge.id, merge))
        .collect();
    for &SuggestedMergeChoice { id, keep_id } in choices {
        let Some(pair) = by_id.get(&id) else {
            done.skipped.push(SuggestedMergeSkipped {
                id,
                reason: "it isn't suggested any more".to_owned(),
            });
            continue;
        };
        let keep = keep_id.unwrap_or(pair.keep_id);
        if !pair.artists.iter().any(|a| a.artist.id == keep) {
            done.skipped.push(SuggestedMergeSkipped {
                id,
                reason: format!("Artist {keep} isn't one of the pair"),
            });
            continue;
        }
        let (kept, merged) = if pair.artists[0].artist.id == keep {
            (&pair.artists[0].artist, &pair.artists[1].artist)
        } else {
            (&pair.artists[1].artist, &pair.artists[0].artist)
        };
        let input = ArtistMergeInput {
            into: kept.id,
            revision: Some(merged.revision),
            into_revision: Some(kept.revision),
            musicbrainz_id: None,
            discogs_id: None,
            dry_run: false,
        };
        match artist_merge::merge(&state.db, merged.id, &input).await {
            Ok(Some(merge)) => {
                artist_merge::publish(state, merged.id, kept.id, &merge);
                done.merged.push(id);
            }
            Ok(None) => done.skipped.push(SuggestedMergeSkipped {
                id,
                reason: "one of its Artists is gone".to_owned(),
            }),
            Err(
                error @ (ApiError::Conflict(_)
                | ApiError::PreconditionFailed(_)
                | ApiError::BadRequest(_)),
            ) => {
                done.skipped.push(SuggestedMergeSkipped {
                    id,
                    reason: error.to_string(),
                });
            }
            Err(error) => return Err(error),
        }
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_compare_without_case_accents_punctuation_or_the() {
        for (a, b) in [
            ("The Beatles", "beatles"),
            ("BEATLES!", "Beatles"),
            ("Sigur Rós", "Sigur Ros"),
            ("AC/DC", "ac dc"),
            ("Ｍｏｏｎ", "moon"),
            ("宇多田ヒカル", "宇多田 ヒカル"),
        ] {
            assert_eq!(name_key(a), name_key(b), "{a} / {b}");
        }
        // A band called The The is "the", as one called The is.
        assert_eq!(name_key("The The").as_deref(), Some("the"));
        assert_eq!(name_key("The").as_deref(), Some("the"));
        assert_eq!(name_key("Them").as_deref(), Some("them"));
        assert_ne!(name_key("Beatles"), name_key("Beetles"));
        assert_eq!(name_key(" - "), None);
    }

    fn candidate(id: i64, name: &str, mb: bool, discogs: bool) -> Candidate {
        Candidate {
            id,
            revision: 1,
            musicbrainz_id: mb.then(|| Uuid::from_u128(id as u128)),
            discogs_id: discogs.then_some(id),
            forms: vec![name.to_owned()],
        }
    }

    #[test]
    fn possible_pairs_need_complementary_links() {
        let candidates = [
            candidate(1, "Moonlit Harbor", true, false),
            candidate(2, "moonlit harbor", false, true),
            // Both MusicBrainz: they would clash.
            candidate(3, "Moonlit Harbor!", true, false),
            // Neither: pairs with anyone.
            candidate(4, "The Moonlit Harbor", false, false),
            // Both links: pairs only with one with neither.
            candidate(5, "Moonlit  Harbor", true, true),
            candidate(6, "Someone Else", false, false),
        ];
        let pairs: Vec<(i64, i64)> = possible_pairs(&candidates).into_iter().collect();
        assert_eq!(pairs, [(1, 2), (1, 4), (2, 3), (2, 4), (3, 4), (4, 5)]);
    }

    #[test]
    fn every_name_form_counts() {
        let mut a = candidate(1, "宇多田ヒカル", true, false);
        a.forms.push("Utada Hikaru".to_owned());
        let b = candidate(2, "Utada Hikaru", false, true);
        assert_eq!(
            possible_pairs(&[a, b]).into_iter().collect::<Vec<_>>(),
            [(1, 2)]
        );
    }
}
