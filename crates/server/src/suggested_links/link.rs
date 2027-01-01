//! Linking Suggested links: one, with a candidate or any ID a User gives,
//! or every preselected Strong one at once ("Link all strong matches").
//!
//! Linking a Release sets its `musicbrainz_id` or `discogs_id` and keeps
//! the source's document as its Snapshot (and a MusicBrainz release's
//! pseudo-releases'), as linking in the Add flow does
//! ([`adding::link_release`]): a revision bump, recorded in the history,
//! and nothing pulled. A candidate's document was kept by the search, so
//! linking it asks nothing; another ID is fetched then. Linking an Artist
//! sets its ID as the Links section's save does ([`artists::link_source`]:
//! the revision, `held_by` when another Artist has it), then publishes
//! `artist_changed` and retags its Holdings (#698).
//!
//! Each object is linked in a transaction of its own, but a request is one
//! Change set (ADR 0012), so a bulk link is undone as one. One linked to
//! the source meanwhile, or whose candidate another has taken, is skipped,
//! saying why; one whose revision only moved is linked anyway. A Release
//! newly linked adds what its two Snapshots say to its credited Artists'
//! Suggested links ([`suggest_artists`]), asking nothing.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::{
    Candidate, SuggestedLinkKind,
    find::{Document, Found},
    find_artist, linked_for, mark_linked, parse_given, preselected, search,
};
use crate::{
    AppState, adding, artists,
    auth::User,
    discogs::accounts,
    error::ApiError,
    events::LiveEvent,
    history,
    holdings::retag,
    pull::{self, ArtistLink},
    revision::Expected,
    scans::albums::Strength,
    snapshots::{self, ExternalId, Source},
};

/// What to link a Suggested link to.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkInput {
    /// One of its candidates' `external_id`s, or any other ID or link to a
    /// release (or artist) of the source (a release is fetched then). Left
    /// out, the preselected candidate; 409 when there is none.
    pub external_id: Option<String>,
}

/// Which Suggested links "Link all strong matches" takes.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct LinkStrongInput {
    /// Only those for Releases, or for Artists.
    pub kind: Option<SuggestedLinkKind>,
    /// Only those looked for in this source.
    pub source: Option<Source>,
}

/// A Release or Artist linked.
#[derive(Debug, Clone, Serialize, ToSchema)]
#[schema(as = SuggestedLinkLinked)]
pub struct Linked {
    pub suggested_link_id: i64,
    pub kind: SuggestedLinkKind,
    /// The Release's or Artist's id.
    pub object_id: i64,
    pub source: Source,
    pub external_id: String,
    /// Its revision now.
    pub revision: i64,
}

/// A Suggested link left as it was.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct SkippedLink {
    pub suggested_link_id: i64,
    pub kind: SuggestedLinkKind,
    pub object_id: i64,
    /// Why, for people.
    pub reason: String,
}

/// What linking did.
#[derive(Debug, Serialize, ToSchema)]
pub struct LinkResult {
    pub linked: Vec<Linked>,
    pub skipped: Vec<SkippedLink>,
    /// The Change set it made, to undo it with; `null` when nothing was
    /// linked.
    pub change_set_id: Option<i64>,
}

/// A Suggested link's row, as linking needs it.
struct Row {
    id: i64,
    kind: SuggestedLinkKind,
    object_id: i64,
    source: Source,
    candidates: serde_json::Value,
}

/// Link the Suggested link `id` as `input` says, as `user`, from the
/// object's revisions `expected` (its `If-Match`). `NotFound` without it;
/// `Conflict` (or `ArtistLinkTaken`) when it is linked to the source by
/// now, another is linked to that ID, or nothing is preselected;
/// `PreconditionFailed` when it changed since `expected`.
pub async fn link_one(
    state: &AppState,
    user: &User,
    id: i64,
    input: LinkInput,
    expected: Expected<'_>,
) -> Result<LinkResult, ApiError> {
    history::set_run(history::Run::SuggestedLink);
    let row = sqlx::query_as!(
        Row,
        r#"
        SELECT id, kind AS "kind: SuggestedLinkKind",
               coalesce(release_id, artist_id) AS "object_id!", source AS "source: Source",
               candidates
        FROM suggested_links WHERE id = $1
        "#,
        id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or(ApiError::NotFound)?;
    let external_id = match input.external_id {
        Some(given) => parse_given(row.kind, row.source, &given)?,
        None => {
            let candidates = with_linked_to(state, &row).await?;
            let pick = preselected(&candidates).ok_or_else(|| {
                ApiError::Conflict(
                    "nothing is preselected for this Suggested link: say which to link".to_owned(),
                )
            })?;
            ExternalId::parse(row.source, &pick.external_id)?
        }
    };
    let documents = match row.kind {
        SuggestedLinkKind::Artist => None,
        SuggestedLinkKind::Release => Some(match kept(state, row.id, &external_id).await? {
            Some(document) => document,
            None => {
                let fetched =
                    pull::fetch(state, &external_id, accounts::token_for(state, user, None))
                        .await?;
                (fetched.raw, fetched.related)
            }
        }),
    };
    let linked = link_in(state, &row, external_id, documents.as_ref(), expected).await?;
    if row.kind == SuggestedLinkKind::Artist {
        // What the source says of it, kept as its Snapshot (#867).
        let (musicbrainz_id, discogs_id) = match external_id {
            ExternalId::MusicBrainz(id) => (Some(id), None),
            ExternalId::Discogs(id) => (None, Some(id)),
        };
        crate::artist_snapshots::after_linking(
            state,
            user,
            row.object_id,
            musicbrainz_id,
            discogs_id,
        );
    }
    finish(state, std::slice::from_ref(&linked)).await;
    Ok(LinkResult {
        change_set_id: history::current_change_set(&state.db).await?,
        linked: vec![linked],
        skipped: Vec::new(),
    })
}

/// Link every Suggested link `input` takes whose preselected candidate is
/// Strong, each object on its own, skipping (and saying why) any that
/// can't be.
pub async fn link_strong(state: &AppState, input: LinkStrongInput) -> Result<LinkResult, ApiError> {
    history::set_run(history::Run::SuggestedLink);
    let rows = sqlx::query_as!(
        Row,
        r#"
        SELECT s.id, s.kind AS "kind: SuggestedLinkKind",
               coalesce(s.release_id, s.artist_id) AS "object_id!",
               s.source AS "source: Source", s.candidates
        FROM suggested_links s
        LEFT JOIN releases r ON r.id = s.release_id
        LEFT JOIN artists a ON a.id = s.artist_id
        WHERE ($1::suggested_link_kind IS NULL OR s.kind = $1)
            AND ($2::metadata_source IS NULL OR s.source = $2)
            AND s.best = 'strong' AND NOT s.dismissed
            AND CASE s.source WHEN 'musicbrainz' THEN coalesce(r.musicbrainz_id, a.musicbrainz_id) IS NULL
                              ELSE coalesce(r.discogs_id, a.discogs_id) IS NULL END
        ORDER BY s.kind, s.id
        "#,
        input.kind as Option<SuggestedLinkKind>,
        input.source as Option<Source>,
    )
    .fetch_all(&state.db)
    .await?;
    let mut linked = Vec::new();
    let mut skipped = Vec::new();
    for row in rows {
        let candidates = with_linked_to(state, &row).await?;
        let Some(pick) =
            preselected(&candidates).filter(|candidate| candidate.strength == Strength::Strong)
        else {
            continue;
        };
        let skip = |reason: String| SkippedLink {
            suggested_link_id: row.id,
            kind: row.kind,
            object_id: row.object_id,
            reason,
        };
        let external_id = ExternalId::parse(row.source, &pick.external_id)?;
        let documents = match row.kind {
            SuggestedLinkKind::Artist => None,
            SuggestedLinkKind::Release => match kept(state, row.id, &external_id).await? {
                Some(document) => Some(document),
                None => {
                    skipped.push(skip(
                        "its document wasn't kept: link it on its own".to_owned(),
                    ));
                    continue;
                }
            },
        };
        match link_in(state, &row, external_id, documents.as_ref(), Expected::Any).await {
            Ok(done) => linked.push(done),
            Err(
                ApiError::Conflict(reason)
                | ApiError::BadRequest(reason)
                | ApiError::ArtistLinkTaken {
                    message: reason, ..
                },
            ) => skipped.push(skip(reason)),
            Err(ApiError::NotFound) => {}
            Err(error) => return Err(error),
        }
    }
    finish(state, &linked).await;
    Ok(LinkResult {
        change_set_id: if linked.is_empty() {
            None
        } else {
            history::current_change_set(&state.db).await?
        },
        linked,
        skipped,
    })
}

/// The Suggested link's candidates, with `linked_to` as things are now.
async fn with_linked_to(state: &AppState, row: &Row) -> Result<Vec<Candidate>, ApiError> {
    let mut candidates: Vec<Candidate> =
        serde_json::from_value(row.candidates.clone()).map_err(anyhow::Error::from)?;
    let linked = linked_for(
        &mut *state.db.acquire().await?,
        std::iter::once((row.kind, row.source, candidates.as_slice())),
    )
    .await?;
    mark_linked(
        &mut candidates,
        row.kind,
        row.source,
        row.object_id,
        &linked,
    );
    Ok(candidates)
}

type Documents = (
    serde_json::Value,
    Vec<(snapshots::Document, serde_json::Value)>,
);

/// The document the search kept for `external_id`, with its related ones.
async fn kept(
    state: &AppState,
    suggested_link_id: i64,
    external_id: &ExternalId,
) -> Result<Option<Documents>, ApiError> {
    let document = sqlx::query_scalar!(
        "SELECT documents -> $2 FROM suggested_links WHERE id = $1",
        suggested_link_id,
        external_id.to_string(),
    )
    .fetch_optional(&state.db)
    .await?
    .flatten();
    let Some(document) = document else {
        return Ok(None);
    };
    let document: Document = serde_json::from_value(document).map_err(anyhow::Error::from)?;
    let related = document
        .related
        .into_iter()
        .filter_map(|(id, raw)| {
            Some((
                ExternalId::parse(Source::MusicBrainz, &id).ok()?.into(),
                raw,
            ))
        })
        .collect();
    Ok(Some((document.raw, related)))
}

/// Link the Suggested link's object and delete the Suggested link, in one
/// transaction; for a Release, its credited Artists' Suggested links take
/// what its Snapshots now say.
async fn link_in(
    state: &AppState,
    row: &Row,
    external_id: ExternalId,
    documents: Option<&Documents>,
    expected: Expected<'_>,
) -> Result<Linked, ApiError> {
    let mut tx = state.db.begin().await?;
    let revision = match (row.kind, documents) {
        (SuggestedLinkKind::Release, Some((raw, related))) => {
            let revision = sqlx::query_scalar!(
                "SELECT revision FROM releases WHERE id = $1 FOR UPDATE",
                row.object_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(ApiError::NotFound)?;
            expected.check("Release", revision)?;
            adding::link_release(&mut tx, row.object_id, external_id, raw, related).await?;
            revision + 1
        }
        (SuggestedLinkKind::Release, None) => {
            return Err(ApiError::Conflict(
                "the release's document wasn't fetched".to_owned(),
            ));
        }
        (SuggestedLinkKind::Artist, _) => {
            let link = match external_id {
                ExternalId::MusicBrainz(id) => ArtistLink::MusicBrainz(id),
                ExternalId::Discogs(id) => ArtistLink::Discogs(id),
            };
            artists::link_source(&mut tx, row.object_id, link, expected).await?
        }
    };
    // Kept as it was, so undoing this link puts it back (#753).
    if let Some(change_set_id) = history::current_change_set(&mut *tx).await? {
        sqlx::query!(
            "INSERT INTO linked_suggested_links (change_set_id, suggested_link)
             SELECT $2, to_jsonb(s) FROM suggested_links s WHERE s.id = $1",
            row.id,
            change_set_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query!("DELETE FROM suggested_links WHERE id = $1", row.id)
        .execute(&mut *tx)
        .await?;
    if row.kind == SuggestedLinkKind::Release {
        suggest_artists(&mut tx, row.object_id, row.source).await?;
    }
    tx.commit().await?;
    Ok(Linked {
        suggested_link_id: row.id,
        kind: row.kind,
        object_id: row.object_id,
        source: row.source,
        external_id: external_id.to_string(),
        revision,
    })
}

/// After the Release `release_id` was linked to `source`: each Artist it
/// credits that lacks `source` (and has the other) takes what the Releases
/// linked to both now say about it into its Suggested link for `source`,
/// added or strengthened, from the Snapshots alone. Nothing is linked.
pub async fn suggest_artists(
    tx: &mut sqlx::PgConnection,
    release_id: i64,
    source: Source,
) -> Result<(), ApiError> {
    for (artist_id, link) in find_artist::credited_lacking(&mut *tx, release_id, source).await? {
        let paired = find_artist::paired(&mut *tx, artist_id, link).await?;
        let found: Vec<Candidate> = find_artist::from_paired(&paired)
            .into_iter()
            .filter(|(id, ..)| id.source() == source)
            .map(|(id, strength, why, evidence)| {
                let name = paired
                    .iter()
                    .find(|pair| pair.other == id)
                    .map(|pair| match source {
                        Source::MusicBrainz => pair.musicbrainz_name.clone(),
                        Source::Discogs => pair.discogs_name.clone(),
                    })
                    .unwrap_or_default();
                find_artist::candidate(id, name, strength, why, evidence)
            })
            .collect();
        if found.is_empty() {
            continue;
        }
        let had = sqlx::query!(
            r#"
            SELECT candidates, lookup_failed FROM suggested_links
            WHERE artist_id = $1 AND source = $2
            "#,
            artist_id,
            source as Source,
        )
        .fetch_optional(&mut *tx)
        .await?;
        let (mut candidates, lookup_failed): (Vec<Candidate>, _) = match had {
            Some(had) => (
                serde_json::from_value(had.candidates).map_err(anyhow::Error::from)?,
                had.lookup_failed,
            ),
            None => (Vec::new(), None),
        };
        let new: HashSet<String> = found.iter().map(|c| c.external_id.clone()).collect();
        // What the Snapshots say now replaces what they said before.
        candidates.retain(|c| {
            !new.contains(&c.external_id)
                && c.artist
                    .as_ref()
                    .is_none_or(|artist| artist.evidence.is_empty())
        });
        candidates.extend(found);
        candidates.sort_by_key(|c| std::cmp::Reverse(c.strength));
        candidates.truncate(super::CANDIDATES_MAX);
        search::store(
            &mut *tx,
            SuggestedLinkKind::Artist,
            artist_id,
            source,
            &Found {
                candidates,
                documents: Default::default(),
                lookup_failed,
            },
        )
        .await?;
    }
    Ok(())
}

async fn finish(state: &AppState, linked: &[Linked]) {
    let mut seen = HashSet::new();
    for done in linked {
        if !seen.insert((done.kind, done.object_id)) {
            continue;
        }
        match done.kind {
            SuggestedLinkKind::Release => {
                state.events.publish(LiveEvent::ReleaseChanged {
                    release_id: done.object_id,
                });
            }
            SuggestedLinkKind::Artist => {
                state.events.publish(LiveEvent::ArtistChanged {
                    artist_id: done.object_id,
                });
                retag::changed(state, retag::Changed::Artist(done.object_id));
            }
        }
    }
    if !linked.is_empty() {
        state.events.publish(LiveEvent::SuggestedLinksChanged {});
    }
}

/// Put back the Suggested links the Change set `change_set_id` linked, now
/// that it is undone (#753), as they were: waiting in the queue with their
/// candidates, unless the object has been linked to the source meanwhile,
/// or has a Suggested link for it again. Returns how many came back.
pub async fn restore_unlinked(db: &sqlx::PgPool, change_set_id: i64) -> Result<u64, ApiError> {
    let mut tx = db.begin().await?;
    let restored = sqlx::query!(
        r#"
        INSERT INTO suggested_links
        SELECT s.* FROM linked_suggested_links l,
             jsonb_populate_record(NULL::suggested_links, l.suggested_link) s
        WHERE l.change_set_id = $1
          AND CASE s.kind
              WHEN 'release' THEN EXISTS (
                  SELECT 1 FROM releases r WHERE r.id = s.release_id
                    AND CASE s.source WHEN 'musicbrainz' THEN r.musicbrainz_id IS NULL
                                      ELSE r.discogs_id IS NULL END)
              ELSE EXISTS (
                  SELECT 1 FROM artists a WHERE a.id = s.artist_id
                    AND CASE s.source WHEN 'musicbrainz' THEN a.musicbrainz_id IS NULL
                                      ELSE a.discogs_id IS NULL END)
          END
        ON CONFLICT DO NOTHING
        "#,
        change_set_id,
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query!(
        "DELETE FROM linked_suggested_links WHERE change_set_id = $1",
        change_set_id
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(restored)
}
