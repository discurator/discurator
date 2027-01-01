//! Searching the source from a Suggested link's Sheet (#708): a User's own
//! search, or an ID or link they give, answered as candidates graded
//! against the Release or Artist as the Link search grades them, before
//! anything is linked.
//!
//! The requests are in the interactive lane: someone waits for them.
//! Discogs is asked with the User's own token (409 without one). With
//! `keep`, what is found joins the Suggested link's candidates (and, for a
//! Release, its documents, so linking one needs no request); otherwise the
//! Suggested link is left as it is.

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;

use super::{
    CANDIDATES_MAX, Candidate, SuggestedLink, SuggestedLinkKind, compare_tracks,
    find::{self, Askers, Found, Query},
    find_artist::{self, Asked},
    get, linked_for, mark_linked, parse_given, strength_name,
};
use crate::{
    AppState, auth::User, discogs::accounts, error::ApiError, events::LiveEvent, snapshots::Source,
};

/// A search of the Suggested link's source.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetSearchInput {
    /// A barcode (Releases).
    pub barcode: Option<String>,
    /// A catalogue number (Releases).
    pub catalogue_number: Option<String>,
    /// Free text in the source's search syntax, or for an Artist its name.
    pub text: Option<String>,
    /// Keep what is found among the Suggested link's candidates. `false`
    /// by default.
    #[serde(default)]
    pub keep: bool,
}

/// An ID or link to grade.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct SheetCandidateInput {
    /// A release's (or artist's) ID or link, as linking takes it.
    pub external_id: String,
    /// Keep it among the Suggested link's candidates. `false` by default.
    #[serde(default)]
    pub keep: bool,
}

/// What a Sheet's search or ID found.
#[derive(Debug, Serialize, ToSchema)]
pub struct SheetCandidates {
    /// Graded against the Release or Artist, best first, with `linked_to`
    /// and (for a Release) `track_comparison`.
    pub candidates: Vec<Candidate>,
    /// What failed, for people: the candidates are what was found before.
    pub lookup_failed: Option<String>,
    /// The Suggested link as it is now, when they were kept.
    pub suggested_link: Option<SuggestedLink>,
}

const NO_TOKEN: &str = "searching Discogs needs a Discogs account: link one of your \
                        Collections to Discogs";

struct Row {
    kind: SuggestedLinkKind,
    object_id: i64,
    source: Source,
}

async fn row(state: &AppState, id: i64) -> Result<Row, ApiError> {
    sqlx::query_as!(
        Row,
        r#"
        SELECT kind AS "kind: SuggestedLinkKind",
               coalesce(release_id, artist_id) AS "object_id!", source AS "source: Source"
        FROM suggested_links WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)
}

async fn askers(state: &AppState, user: &User, source: Source) -> Result<Askers, ApiError> {
    let token = accounts::token_for(state, user, None).await.ok();
    if source == Source::Discogs && token.is_none() {
        return Err(ApiError::Conflict(NO_TOKEN.to_owned()));
    }
    Ok(Askers::interactive(state, token))
}

/// Search the Suggested link `id`'s source as `input` says. `BadRequest`
/// unless it gives exactly one of `barcode`, `catalogue_number` and
/// `text` (an Artist's only `text`).
pub async fn search(
    state: &AppState,
    user: &User,
    id: i64,
    input: SheetSearchInput,
) -> Result<SheetCandidates, ApiError> {
    let row = row(state, id).await?;
    let given = |value: Option<String>| value.filter(|v| !v.trim().is_empty());
    let query = match (
        given(input.barcode),
        given(input.catalogue_number),
        given(input.text),
    ) {
        (Some(barcode), None, None) => Query::Barcode(barcode),
        (None, Some(number), None) => Query::CatalogueNumber(number),
        (None, None, Some(text)) => Query::Text(text),
        _ => {
            return Err(ApiError::BadRequest(
                "search by one of a barcode, a catalogue number and words".to_owned(),
            ));
        }
    };
    let askers = askers(state, user, row.source).await?;
    let found = match (row.kind, &query) {
        (SuggestedLinkKind::Release, _) => {
            find::release_search(state, &askers, row.object_id, row.source, &query).await?
        }
        (SuggestedLinkKind::Artist, Query::Text(name)) => {
            let asked = Asked::Search(name.clone());
            find_artist::artist_asked(state, &askers, row.object_id, row.source, &asked).await?
        }
        (SuggestedLinkKind::Artist, _) => {
            return Err(ApiError::BadRequest(
                "an Artist is searched by name".to_owned(),
            ));
        }
    };
    answer(state, id, &row, found, input.keep).await
}

/// Fetch and grade the ID or link `input` gives, for the Suggested link
/// `id`. `NotFound` when the source has no such release or artist.
pub async fn candidate(
    state: &AppState,
    user: &User,
    id: i64,
    input: SheetCandidateInput,
) -> Result<SheetCandidates, ApiError> {
    let row = row(state, id).await?;
    let external_id = parse_given(row.kind, row.source, &input.external_id)?;
    let askers = askers(state, user, row.source).await?;
    let found = match row.kind {
        SuggestedLinkKind::Release => {
            find::release_given(state, &askers, row.object_id, external_id).await?
        }
        SuggestedLinkKind::Artist => {
            let asked = Asked::Given(external_id);
            find_artist::artist_asked(state, &askers, row.object_id, row.source, &asked).await?
        }
    };
    answer(state, id, &row, found, input.keep).await
}

/// `found` with what is worked out on read, kept first when asked.
async fn answer(
    state: &AppState,
    id: i64,
    row: &Row,
    found: Found,
    keep: bool,
) -> Result<SheetCandidates, ApiError> {
    let mut conn = state.db.acquire().await?;
    let mut candidates = found.candidates.clone();
    annotate(&mut conn, row, &mut candidates).await?;
    let suggested_link = if keep && !found.candidates.is_empty() {
        keep_found(&mut conn, id, &found).await?;
        state.events.publish(LiveEvent::SuggestedLinksChanged {});
        Some(get(&mut conn, id).await?)
    } else {
        None
    };
    Ok(SheetCandidates {
        candidates,
        lookup_failed: found.lookup_failed,
        suggested_link,
    })
}

/// Each candidate's `linked_to`, and for a Release its `track_comparison`.
async fn annotate(
    conn: &mut PgConnection,
    row: &Row,
    candidates: &mut [Candidate],
) -> Result<(), ApiError> {
    let linked = linked_for(
        &mut *conn,
        std::iter::once((row.kind, row.source, &*candidates)),
    )
    .await?;
    mark_linked(candidates, row.kind, row.source, row.object_id, &linked);
    if row.kind == SuggestedLinkKind::Release {
        let lengths = find::track_lengths(&mut *conn, &[row.object_id]).await?;
        let none = Vec::new();
        let ours = lengths.get(&row.object_id).unwrap_or(&none);
        for candidate in candidates.iter_mut() {
            candidate.track_comparison = candidate
                .track_lengths
                .as_deref()
                .map(|theirs| compare_tracks(ours, theirs));
        }
    }
    Ok(())
}

/// Add `found` to the Suggested link `id`'s candidates (replacing any it
/// had of the same ID) and documents, best first.
async fn keep_found(conn: &mut PgConnection, id: i64, found: &Found) -> Result<(), ApiError> {
    let mut tx = sqlx::Acquire::begin(&mut *conn).await?;
    let had = sqlx::query_scalar!(
        "SELECT candidates FROM suggested_links WHERE id = $1 FOR UPDATE",
        id
    )
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(ApiError::NotFound)?;
    let mut candidates: Vec<Candidate> =
        serde_json::from_value(had).map_err(anyhow::Error::from)?;
    let new: Vec<&str> = found
        .candidates
        .iter()
        .map(|c| c.external_id.as_str())
        .collect();
    candidates.retain(|c| !new.contains(&c.external_id.as_str()));
    candidates.extend(found.candidates.iter().cloned().map(|mut c| {
        c.linked_to = None;
        c.track_comparison = None;
        c
    }));
    candidates.sort_by_key(|c| std::cmp::Reverse(c.strength));
    // Room for what was asked for beside what the search found.
    candidates.truncate(CANDIDATES_MAX * 2);
    let best = candidates.first().map(|c| strength_name(c.strength));
    sqlx::query!(
        r#"
        UPDATE suggested_links SET candidates = $2, documents = documents || $3, best = $4
        WHERE id = $1
        "#,
        id,
        serde_json::to_value(&candidates).map_err(anyhow::Error::from)?,
        serde_json::to_value(&found.documents).map_err(anyhow::Error::from)?,
        best,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
