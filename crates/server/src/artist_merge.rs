//! Merging one Artist into another (#398): what a User does with two
//! Artists that are the same performer, such as the pairs a Discogs import
//! made beside Artists that had only a MusicBrainz ID.
//!
//! In one transaction, the merged Artist's credits, links and name forms go
//! to the kept one, and the merged Artist is deleted:
//!
//! - **Credits.** Every Artist credit entry naming the merged Artist names
//!   the kept one instead. An entry without a credited name of its own, whose
//!   Artist's Original differs from the kept one's, gets the merged Artist's
//!   name as its credited name, so the credit still reads as printed. Two
//!   entries of one credit that end up naming the same Artist stay as they
//!   are. The Releases whose own or Tracks' credits change go up a revision,
//!   so an editor opened before the merge can't put the merged Artist back.
//! - **Links.** The kept Artist gets the MusicBrainz and Discogs artist IDs
//!   it lacks. Where both have a different ID from one source, the request
//!   says which to keep ([`Side`]), and is refused without it.
//! - **Names.** The merged name's Variants whose tags the kept name lacks
//!   become its Variants. Its Original, which has no tag, isn't kept as a
//!   Variant: it lives on as the credited name of every entry that moved.
//!   The kept Artist's Original and sort name stay.
//!
//! Both Artists' revisions can be checked, so a page that is out of date
//! can't merge. A dry run does all of it and rolls back, so the dialog shows
//! exactly what a merge will do.

use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    artists::{self, Artist},
    error::ApiError,
    events::LiveEvent,
    history,
    holdings::retag,
    revision::Expected,
    text::{self, TextId, Variant},
};

/// Which Artist's ID to keep, where both have one from the same source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    /// The kept Artist's (`into`).
    Kept,
    /// The merged Artist's.
    Merged,
}

/// A merge to make, or to try (`dry_run`).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"into": 40, "revision": 3, "into_revision": 7}))]
pub struct ArtistMergeInput {
    /// The Artist to keep, which the one in the path merges into.
    pub into: i64,
    /// The merged Artist's revision as the client last saw it; the merge is
    /// refused (412) if it has changed since. Left out, it isn't checked.
    #[serde(default)]
    pub revision: Option<i64>,
    /// The kept Artist's revision as the client last saw it; likewise.
    #[serde(default)]
    pub into_revision: Option<i64>,
    /// Whose MusicBrainz artist ID to keep, when both have a different one.
    /// Required then.
    #[serde(default)]
    pub musicbrainz_id: Option<Side>,
    /// Whose Discogs artist ID to keep, when both have a different one.
    /// Required then.
    #[serde(default)]
    pub discogs_id: Option<Side>,
    /// `true` to do nothing but answer what the merge would do, clashes
    /// included instead of refused.
    #[serde(default)]
    pub dry_run: bool,
}

/// What happens to one external ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum LinkMerge {
    /// Neither has one.
    None,
    /// The kept Artist's stays: the merged one has none, or the same.
    Kept,
    /// The merged Artist's moves to the kept one, which had none.
    Moved,
    /// Both have a different one: the request says which to keep.
    Clash,
}

/// What a merge did, or (dry run) would do.
#[derive(Debug, Serialize, ToSchema)]
pub struct ArtistMerge {
    /// The kept Artist, as it is after the merge.
    pub artist: Artist,
    /// The merged Artist, as it was.
    pub merged: Artist,
    /// Releases whose own Artist credit named the merged Artist.
    pub releases: i64,
    /// Tracks whose Artist credit named it.
    pub tracks: i64,
    /// Of the entries that moved, those given the merged Artist's name as
    /// their credited name, so they read as before.
    pub credited_names: i64,
    pub musicbrainz_id: LinkMerge,
    pub discogs_id: LinkMerge,
    /// The Variants the kept Artist's name gained.
    pub variants_added: Vec<Variant>,
    /// Releases that changed: those above, and those a Track of which did.
    #[serde(skip)]
    pub changed_releases: Vec<i64>,
}

/// How one source's ID merges, and the ID the kept Artist ends with.
fn merge_link<T: PartialEq + Copy>(
    kept: Option<T>,
    merged: Option<T>,
    side: Option<Side>,
) -> (LinkMerge, Option<T>) {
    match (kept, merged) {
        (None, None) => (LinkMerge::None, None),
        (Some(kept), None) => (LinkMerge::Kept, Some(kept)),
        (Some(kept), Some(merged)) if kept == merged => (LinkMerge::Kept, Some(kept)),
        (None, Some(merged)) => (LinkMerge::Moved, Some(merged)),
        (Some(kept), Some(merged)) => (
            LinkMerge::Clash,
            Some(if side == Some(Side::Merged) {
                merged
            } else {
                kept
            }),
        ),
    }
}

/// Merge the Artist `id` into `input.into`, or with `dry_run` work out what
/// that would do. `None` if either Artist doesn't exist; `BadRequest` for an
/// Artist merged into itself; `PreconditionFailed` when a revision given
/// isn't the Artist's; `Conflict` when both have a different ID from one
/// source and the input doesn't say which to keep.
pub async fn merge(
    db: &PgPool,
    id: i64,
    input: &ArtistMergeInput,
) -> Result<Option<ArtistMerge>, ApiError> {
    if id == input.into {
        return Err(ApiError::BadRequest(
            "an Artist can't be merged into itself".to_owned(),
        ));
    }
    let mut tx = db.begin().await?;
    // The credits that name the merged Artist first, as a credit's save
    // locks its credit before the Artists it names; then both Artists, in
    // id order, since one is deleted and the other's unique IDs change.
    sqlx::query!(
        r#"
        SELECT c.id FROM artist_credits c
        WHERE c.id IN (SELECT credit_id FROM artist_credit_entries WHERE artist_id = $1)
        ORDER BY c.id
        FOR UPDATE
        "#,
        id,
    )
    .fetch_all(&mut *tx)
    .await?;
    let locked = sqlx::query!(
        r#"
        SELECT id, name_id AS "name_id: TextId", revision FROM artists
        WHERE id = ANY ($1) ORDER BY id FOR UPDATE
        "#,
        &[id, input.into][..],
    )
    .fetch_all(&mut *tx)
    .await?;
    let (Some(merged_row), Some(kept_row)) = (
        locked.iter().find(|row| row.id == id),
        locked.iter().find(|row| row.id == input.into),
    ) else {
        return Ok(None);
    };
    let revision = input.revision.map(|r| vec![r]);
    Expected::from(&revision).check("merged Artist", merged_row.revision)?;
    let into_revision = input.into_revision.map(|r| vec![r]);
    Expected::from(&into_revision).check("Artist to keep", kept_row.revision)?;
    let kept_name_id = kept_row.name_id;

    let mut both = artists::get_many(&mut tx, &[id, input.into]).await?;
    let (Some(merged), Some(kept)) = (both.remove(&id), both.remove(&input.into)) else {
        return Ok(None);
    };

    // Links.
    let (musicbrainz_merge, musicbrainz_id): (LinkMerge, Option<Uuid>) = merge_link(
        kept.musicbrainz_id,
        merged.musicbrainz_id,
        input.musicbrainz_id,
    );
    let (discogs_merge, discogs_id) =
        merge_link(kept.discogs_id, merged.discogs_id, input.discogs_id);
    if !input.dry_run {
        for (merge, side, source) in [
            (musicbrainz_merge, input.musicbrainz_id, "MusicBrainz"),
            (discogs_merge, input.discogs_id, "Discogs"),
        ] {
            if merge == LinkMerge::Clash && side.is_none() {
                return Err(ApiError::Conflict(format!(
                    "both Artists have a {source} artist ID; say which to keep"
                )));
            }
        }
    }

    // Credits: what changes, then give the entries that need it a credited
    // name, then repoint them all.
    let counts = sqlx::query!(
        r#"
        SELECT
            (SELECT count(DISTINCT r.id) FROM releases r
             JOIN artist_credit_entries e ON e.credit_id = r.artist_credit_id
             WHERE e.artist_id = $1) AS "releases!",
            (SELECT count(DISTINCT t.id) FROM tracks t
             JOIN artist_credit_entries e ON e.credit_id = t.artist_credit_id
             WHERE e.artist_id = $1) AS "tracks!",
            ARRAY(
                SELECT r.id FROM releases r
                JOIN artist_credit_entries e ON e.credit_id = r.artist_credit_id
                WHERE e.artist_id = $1
                UNION
                SELECT m.release_id FROM media m JOIN tracks t ON t.medium_id = m.id
                JOIN artist_credit_entries e ON e.credit_id = t.artist_credit_id
                WHERE e.artist_id = $1
                ORDER BY 1
            ) AS "changed_releases!"
        "#,
        id,
    )
    .fetch_one(&mut *tx)
    .await?;
    history::set_run(history::Run::Merge);
    let mut history =
        history::Tracker::of(&mut tx, history::Kind::Artist, &[id, input.into]).await?;
    history
        .before(&mut tx, history::Kind::Release, &counts.changed_releases)
        .await?;
    let mut credited_names = 0;
    if merged.name.original() != kept.name.original() {
        let unnamed = sqlx::query!(
            r#"
            SELECT credit_id, position FROM artist_credit_entries
            WHERE artist_id = $1 AND credited_name_id IS NULL
            ORDER BY credit_id, position
            "#,
            id,
        )
        .fetch_all(&mut *tx)
        .await?;
        for entry in unnamed {
            let name_id = text::store::insert(&mut *tx, &merged.name).await?;
            sqlx::query!(
                r#"
                UPDATE artist_credit_entries SET credited_name_id = $3
                WHERE credit_id = $1 AND position = $2
                "#,
                entry.credit_id,
                entry.position,
                name_id as TextId,
            )
            .execute(&mut *tx)
            .await?;
            credited_names += 1;
        }
    }
    sqlx::query!(
        "UPDATE artist_credit_entries SET artist_id = $2 WHERE artist_id = $1",
        id,
        input.into,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        r#"
        UPDATE releases SET revision = revision + 1, updated_at = now()
        WHERE id = ANY ($1)
        "#,
        &counts.changed_releases,
    )
    .execute(&mut *tx)
    .await?;

    // Names.
    let mut name = kept.name.clone();
    let mut variants_added = Vec::new();
    for variant in merged.name.variants() {
        if name.variant(variant.tag()).is_none() {
            name.set_variant(variant.clone());
            variants_added.push(variant.clone());
        }
    }
    if !variants_added.is_empty() {
        text::store::replace(&mut tx, kept_name_id, &name).await?;
    }

    // The merged Artist goes (its name with it), and then its IDs are free
    // for the kept one.
    sqlx::query!("DELETE FROM artists WHERE id = $1", id)
        .execute(&mut *tx)
        .await?;
    sqlx::query!(
        r#"
        UPDATE artists
        SET musicbrainz_id = $2, discogs_id = $3, updated_at = now(), revision = revision + 1
        WHERE id = $1
        "#,
        input.into,
        musicbrainz_id,
        discogs_id,
    )
    .execute(&mut *tx)
    .await?;
    let artist = artists::get_many(&mut tx, &[input.into])
        .await?
        .remove(&input.into)
        .ok_or(sqlx::Error::RowNotFound)?;
    if !input.dry_run {
        history.record(&mut tx).await?;
    }
    if input.dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(Some(ArtistMerge {
        artist,
        merged,
        releases: counts.releases,
        tracks: counts.tracks,
        credited_names,
        musicbrainz_id: musicbrainz_merge,
        discogs_id: discogs_merge,
        variants_added,
        changed_releases: counts.changed_releases,
    }))
}

/// Tell open pages about a merge of the Artist `id` into `into` that
/// committed: where it went (before it's gone), the kept Artist, and each
/// changed Release; and retag the kept Artist's Holdings.
pub fn publish(state: &AppState, id: i64, into: i64, merge: &ArtistMerge) {
    state.events.publish(LiveEvent::ArtistMerged {
        artist_id: id,
        into_artist_id: into,
    });
    state
        .events
        .publish(LiveEvent::ArtistDeleted { artist_id: id });
    state
        .events
        .publish(LiveEvent::ArtistChanged { artist_id: into });
    for &release_id in &merge.changed_releases {
        state
            .events
            .publish(LiveEvent::ReleaseChanged { release_id });
    }
    retag::changed(state, retag::Changed::Artist(into));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_merge_by_which_has_one() {
        assert_eq!(merge_link::<i64>(None, None, None), (LinkMerge::None, None));
        assert_eq!(merge_link(Some(1), None, None), (LinkMerge::Kept, Some(1)));
        assert_eq!(
            merge_link(Some(1), Some(1), None),
            (LinkMerge::Kept, Some(1))
        );
        assert_eq!(merge_link(None, Some(2), None), (LinkMerge::Moved, Some(2)));
        assert_eq!(
            merge_link(Some(1), Some(2), None),
            (LinkMerge::Clash, Some(1))
        );
        assert_eq!(
            merge_link(Some(1), Some(2), Some(Side::Kept)),
            (LinkMerge::Clash, Some(1))
        );
        assert_eq!(
            merge_link(Some(1), Some(2), Some(Side::Merged)),
            (LinkMerge::Clash, Some(2))
        );
    }
}
