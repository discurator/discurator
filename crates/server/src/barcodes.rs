//! Looking a barcode up, to add a Copy of what it is on: the Releases that
//! already have it or are linked to a release that does, and MusicBrainz's
//! and Discogs' releases with it, side by side.
//!
//! - **Forms.** A barcode is read as its digits, without spaces or dashes.
//!   A UPC-A (12 digits) is the EAN-13 with a leading 0, and people and
//!   sources drop leading zeros, so a barcode of 11 to 14 digits is looked
//!   up as every one of its 12- and 13-digit forms (and as given): scanning
//!   `0 12345 67890 5` finds a release that MusicBrainz has as
//!   `012345678905` and one that Discogs has as `0012345678905`. Shorter
//!   ones (EAN-8, UPC-E) are looked up as given.
//! - **Each source on its own.** Discurator's own Releases with the barcode
//!   ([`look_up`]), MusicBrainz's releases ([`look_up_on_musicbrainz`]) and
//!   Discogs' ([`look_up_on_discogs`]) are three lookups, so a client shows
//!   each as it comes, a busy MusicBrainz (retried for about 14 s) never
//!   holds up Discogs, and asking a source again doesn't ask the other.
//!   MusicBrainz is asked once, for any of the forms; Discogs once per
//!   form, since its search takes one barcode, and any form failing fails
//!   the lookup. Both go through the server's own clients and their
//!   limiters. Discogs is asked with the chosen Collection's token, and not
//!   at all when it has none.
//! - **A source that fails** is told apart by why: busy or limiting
//!   requests past the client's retries is `Busy` (503), not answering
//!   within the client's timeout is `TimedOut` (504), and anything else is
//!   `Upstream` (502). Only these lookups answer so for now; elsewhere a
//!   source failing is `Upstream` whatever the reason.
//! - **Order.** A source's lookup has its candidates in its own order (best
//!   match first), except that those a Release is linked to come first, and
//!   those Releases in the same order. Discurator's has the Releases with
//!   the barcode, oldest first. A client shows them together: MusicBrainz's,
//!   then Discogs', then the rest, each once.

use std::collections::{HashMap, HashSet};

use serde::Serialize;
use sqlx::{PgConnection, PgPool};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState,
    access::{self, Action},
    auth::User,
    copies::{self, Copy},
    discogs::{self, Token},
    error::ApiError,
    musicbrainz,
    releases::{self, ReleaseSummary},
};

/// How many candidates to ask each source for (for each form, on Discogs).
pub const CANDIDATES: u32 = 25;

/// A barcode as its digits, and the forms it is looked up as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Barcode {
    digits: String,
    forms: Vec<String>,
}

/// The shortest and longest barcodes, in digits: UPC-E to GTIN-14.
const DIGITS: std::ops::RangeInclusive<usize> = 6..=14;

impl Barcode {
    /// `input` without its spaces and dashes, which must leave 6 to 14
    /// digits; the message says what is wrong otherwise.
    pub fn parse(input: &str) -> Result<Self, String> {
        let digits: String = input
            .chars()
            .filter(|c| !c.is_whitespace() && *c != '-')
            .collect();
        if digits.is_empty() {
            return Err("give a barcode to look up".to_owned());
        }
        if !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!(
                "a barcode is digits, with spaces or dashes between them if you like, not {input:?}"
            ));
        }
        if !DIGITS.contains(&digits.len()) {
            return Err(format!(
                "a barcode has {} to {} digits; {input:?} has {}",
                DIGITS.start(),
                DIGITS.end(),
                digits.len()
            ));
        }
        let mut forms = vec![digits.clone()];
        if digits.len() >= 11 {
            let significant = digits.trim_start_matches('0');
            for width in [12, 13] {
                if significant.len() <= width {
                    let form = format!("{significant:0>width$}");
                    if !forms.contains(&form) {
                        forms.push(form);
                    }
                }
            }
        }
        Ok(Self { digits, forms })
    }

    /// The digits, as given.
    pub fn digits(&self) -> &str {
        &self.digits
    }

    /// Every form to look it up as, the digits as given first.
    pub fn forms(&self) -> &[String] {
        &self.forms
    }

    /// The MusicBrainz search for a release with any of the forms.
    fn lucene(&self) -> String {
        self.forms
            .iter()
            .map(|form| format!("barcode:{form}"))
            .collect::<Vec<_>>()
            .join(" OR ")
    }
}

/// The Releases already in Discurator that have a barcode.
#[derive(Debug, Serialize, ToSchema)]
pub struct BarcodeLookup {
    /// The barcode's digits, as given without spaces and dashes.
    #[schema(example = "4988000123456")]
    pub barcode: String,
    /// Every form it is looked up as: as given, and its 12- and 13-digit
    /// forms (UPC-A and EAN-13) when it has them.
    #[schema(example = json!(["4988000123456"]))]
    pub forms: Vec<String>,
    /// The Releases with the barcode themselves, oldest first. Reuse one
    /// rather than creating it again. Those linked to a source's candidate
    /// are in that source's lookup.
    pub releases: Vec<KnownRelease>,
}

/// A Release already in Discurator that a barcode may be.
#[derive(Debug, Serialize, ToSchema)]
pub struct KnownRelease {
    pub release: ReleaseSummary,
    /// Why it is here: it is linked to one of MusicBrainz's or Discogs'
    /// candidates, or it has the barcode itself.
    pub matched_by: Vec<ReleaseMatch>,
    /// Its Copies, in every Collection the signed-in User may see. Those
    /// in the chosen Collection mean it is owned there already.
    pub copies: Vec<Copy>,
}

/// How a Release matched a barcode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseMatch {
    /// It is linked to one of MusicBrainz's candidates.
    Musicbrainz,
    /// It is linked to one of Discogs' candidates.
    Discogs,
    /// Its own barcode is one of the forms.
    Barcode,
}

/// MusicBrainz's releases with a barcode, and the Releases linked to them.
#[derive(Debug, Serialize, ToSchema)]
pub struct MusicBrainzCandidates {
    /// Those a Release is linked to first, then best match first.
    pub candidates: Vec<musicbrainz::ReleaseSummary>,
    /// Whether MusicBrainz has more than these.
    pub truncated: bool,
    /// The Releases linked to a candidate, in the candidates' order.
    pub releases: Vec<KnownRelease>,
}

/// Discogs' releases with a barcode, and the Releases linked to them.
#[derive(Debug, Serialize, ToSchema)]
pub struct DiscogsCandidates {
    /// Those a Release is linked to first, then best match first.
    pub candidates: Vec<discogs::ReleaseSummary>,
    /// Whether Discogs has more than these, for any of the forms.
    pub truncated: bool,
    /// The Releases linked to a candidate, in the candidates' order.
    pub releases: Vec<KnownRelease>,
}

/// The Releases with `barcode`, for adding a Copy to the Collection
/// `collection_id`, without asking a source. `BadRequest` when there is no
/// such Collection, `Forbidden` when `user` may not add to it.
pub async fn look_up(
    state: &AppState,
    user: &User,
    barcode: &Barcode,
    collection_id: i64,
) -> Result<BarcodeLookup, ApiError> {
    writable(&state.db, user, collection_id).await?;
    let ids = with_barcode(&state.db, barcode).await?;
    let matched = ids.iter().map(|&id| (id, vec![ReleaseMatch::Barcode]));
    let releases = known(&state.db, user, &ids, matched.collect()).await?;
    Ok(BarcodeLookup {
        barcode: barcode.digits().to_owned(),
        forms: barcode.forms().to_vec(),
        releases,
    })
}

/// MusicBrainz's releases with `barcode`, for adding a Copy to the
/// Collection `collection_id`: `BadRequest` and `Forbidden` as for
/// [`look_up`], and MusicBrainz failing as [`source_failed`] says.
pub async fn look_up_on_musicbrainz(
    state: &AppState,
    user: &User,
    barcode: &Barcode,
    collection_id: i64,
) -> Result<MusicBrainzCandidates, ApiError> {
    writable(&state.db, user, collection_id).await?;
    let (mut candidates, truncated) = search_musicbrainz(state, barcode).await?;
    candidates.sort_by_key(|candidate| candidate.release_id.is_none());
    let linked: Vec<i64> = candidates.iter().filter_map(|c| c.release_id).collect();
    let releases = linked_releases(&state.db, user, linked, ReleaseMatch::Musicbrainz).await?;
    Ok(MusicBrainzCandidates {
        candidates,
        truncated,
        releases,
    })
}

/// Discogs' releases with `barcode`, asked with the token of the
/// Collection `collection_id` the Copy is to go in: `BadRequest` and
/// `Forbidden` as for [`look_up`], `Conflict` when the Collection has no
/// token ([`discogs_token`]), and Discogs failing as [`source_failed`]
/// says.
pub async fn look_up_on_discogs(
    state: &AppState,
    user: &User,
    barcode: &Barcode,
    collection_id: i64,
) -> Result<DiscogsCandidates, ApiError> {
    writable(&state.db, user, collection_id).await?;
    let token = discogs_token(state, collection_id).await?;
    let (mut candidates, truncated) = search_discogs(state, &token, barcode).await?;
    candidates.sort_by_key(|candidate| candidate.release_id.is_none());
    let linked: Vec<i64> = candidates.iter().filter_map(|c| c.release_id).collect();
    let releases = linked_releases(&state.db, user, linked, ReleaseMatch::Discogs).await?;
    Ok(DiscogsCandidates {
        candidates,
        truncated,
        releases,
    })
}

/// The Releases `ids` (a source's candidates' links, in their order, a
/// Release linked to two of them once), each matched `how`.
async fn linked_releases(
    db: &PgPool,
    user: &User,
    mut ids: Vec<i64>,
    how: ReleaseMatch,
) -> Result<Vec<KnownRelease>, ApiError> {
    let mut seen = HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let matched = ids.iter().map(|&id| (id, vec![how])).collect();
    known(db, user, &ids, matched).await
}

/// MusicBrainz failing, as a lookup answers it: busy past the client's
/// retries is `Busy`, no answer within its timeout `TimedOut`, and
/// anything else `Upstream`, even a refusal of the server's own query.
fn musicbrainz_failed(error: musicbrainz::Error) -> ApiError {
    use musicbrainz::Error;
    match error {
        Error::Busy => ApiError::Busy {
            message: "MusicBrainz is busy: try again in a minute",
            source: error.into(),
        },
        Error::Unreachable(ref failure) if failure.is_timeout() => ApiError::TimedOut {
            message: "MusicBrainz didn't answer in time",
            source: error.into(),
        },
        Error::NotFound | Error::Refused(_) => ApiError::Upstream {
            message: "MusicBrainz failed",
            source: error.into(),
        },
        error => error.into(),
    }
}

/// Discogs failing, as a lookup answers it: as [`musicbrainz_failed`],
/// with limiting requests as `Busy`.
fn discogs_failed(error: discogs::Error) -> ApiError {
    use discogs::Error;
    match error {
        Error::Busy => ApiError::Busy {
            message: "Discogs is limiting requests: try again in a minute",
            source: error.into(),
        },
        Error::Unreachable(ref failure) if failure.is_timeout() => ApiError::TimedOut {
            message: "Discogs didn't answer in time",
            source: error.into(),
        },
        Error::NotFound | Error::Refused(_) => ApiError::Upstream {
            message: "Discogs failed",
            source: error.into(),
        },
        error => error.into(),
    }
}

/// That `user` may add Copies to the Collection `id`: `BadRequest` when
/// there is none, `Forbidden` when they may not.
pub(crate) async fn writable(db: &PgPool, user: &User, id: i64) -> Result<(), ApiError> {
    let mut conn = db.acquire().await?;
    let level = crate::collections::access(&mut conn, user, id, false)
        .await?
        .filter(|level| access::permits(*level, Action::View))
        .ok_or_else(|| ApiError::BadRequest(format!("there is no Collection with the id {id}")))?;
    access::require(level, Action::Edit)
}

/// The Collection's Discogs token, or why Discogs can't be asked with it:
/// `Conflict` when the Collection isn't linked to a Discogs account, or
/// its token can't be used.
pub(crate) async fn discogs_token(state: &AppState, collection_id: i64) -> Result<Token, ApiError> {
    let collection = sqlx::query!(
        r#"
        SELECT c.name, a.collection_id IS NOT NULL AS "linked!"
        FROM collections c LEFT JOIN discogs_accounts a ON a.collection_id = c.id
        WHERE c.id = $1
        "#,
        collection_id,
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| {
        ApiError::BadRequest(format!(
            "there is no Collection with the id {collection_id}"
        ))
    })?;
    if !collection.linked {
        return Err(ApiError::Conflict(format!(
            "{} isn't linked to a Discogs account, and Discogs is asked with the token of the \
             Collection the Copy goes in: link it to its Discogs account first",
            collection.name
        )));
    }
    discogs::accounts::token(state, collection_id).await
}

/// MusicBrainz's releases with any of the barcode's forms, each with the
/// Release linked to it, and whether it has more.
async fn search_musicbrainz(
    state: &AppState,
    barcode: &Barcode,
) -> Result<(Vec<musicbrainz::ReleaseSummary>, bool), ApiError> {
    let results = state
        .musicbrainz
        .search_releases(&barcode.lucene(), CANDIDATES, 0)
        .await
        .map_err(musicbrainz_failed)?;
    let mut candidates: Vec<musicbrainz::ReleaseSummary> =
        results.releases.iter().map(Into::into).collect();
    let ids: Vec<Uuid> = candidates.iter().map(|release| release.id).collect();
    musicbrainz::link(
        &mut candidates,
        &musicbrainz::linked(&state.db, &ids).await?,
    );
    let truncated = results
        .count
        .is_some_and(|count| count > candidates.len() as i64);
    Ok((candidates, truncated))
}

/// Discogs' releases with each of the barcode's forms, each once, with the
/// Release linked to it, and whether it has more for any form.
async fn search_discogs(
    state: &AppState,
    token: &Token,
    barcode: &Barcode,
) -> Result<(Vec<discogs::ReleaseSummary>, bool), ApiError> {
    let mut candidates: Vec<discogs::ReleaseSummary> = Vec::new();
    let mut seen = HashSet::new();
    let mut truncated = false;
    for form in barcode.forms() {
        let query = discogs::SearchQuery {
            barcode: Some(form.clone()),
            ..Default::default()
        };
        let results = state
            .discogs
            .search_releases(token, &query, CANDIDATES, 1)
            .await
            .map_err(discogs_failed)?;
        truncated |= results
            .pagination
            .as_ref()
            .and_then(|pagination| pagination.items)
            .is_some_and(|items| items > results.results.len() as i64);
        for result in &results.results {
            let summary = discogs::ReleaseSummary::from(result);
            if seen.insert(summary.id) {
                candidates.push(summary);
            }
        }
    }
    let ids: Vec<i64> = candidates.iter().map(|release| release.id).collect();
    let linked = discogs::linked(&state.db, &ids).await?;
    for candidate in &mut candidates {
        candidate.release_id = linked.get(&candidate.id).copied();
    }
    Ok((candidates, truncated))
}

/// The Releases whose own barcode is one of the forms, however it is
/// spaced, oldest first.
async fn with_barcode(db: &PgPool, barcode: &Barcode) -> sqlx::Result<Vec<i64>> {
    sqlx::query_scalar!(
        r#"
        SELECT id FROM releases
        WHERE regexp_replace(barcode, '[^0-9]', '', 'g') = ANY($1)
        ORDER BY id
        "#,
        barcode.forms(),
    )
    .fetch_all(db)
    .await
}

/// The Releases `ids`, in that order, each with how it matched and the
/// Copies of it `user` may see. Releases deleted meanwhile are left out.
async fn known(
    db: &PgPool,
    user: &User,
    ids: &[i64],
    mut matched: HashMap<i64, Vec<ReleaseMatch>>,
) -> Result<Vec<KnownRelease>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let mut conn = db.acquire().await?;
    let mut summaries = releases::summaries(&mut conn, ids).await?;
    let mut copies = copies_of(&mut conn, user, ids).await?;
    Ok(ids
        .iter()
        .filter_map(|id| {
            Some(KnownRelease {
                release: summaries.remove(id)?,
                matched_by: matched.remove(id).unwrap_or_default(),
                copies: copies.remove(id).unwrap_or_default(),
            })
        })
        .collect())
}

/// The Copies of the Releases `ids` that `user` may see, by Release, each
/// Release's oldest first.
async fn copies_of(
    conn: &mut PgConnection,
    user: &User,
    ids: &[i64],
) -> sqlx::Result<HashMap<i64, Vec<Copy>>> {
    let rows = sqlx::query!(
        r#"
        SELECT c.id FROM copies c
        WHERE c.release_id = ANY($1) AND access_to_collection(c.collection_id, $2, $3) >= 'view'
        ORDER BY c.id
        "#,
        ids,
        user.id,
        user.is_admin,
    )
    .fetch_all(&mut *conn)
    .await?;
    let visible: Vec<i64> = rows.into_iter().map(|row| row.id).collect();
    let mut by_release: HashMap<i64, Vec<Copy>> = HashMap::new();
    for copy in copies::load_many(conn, &visible).await? {
        by_release.entry(copy.release.id).or_default().push(copy);
    }
    Ok(by_release)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forms(input: &str) -> Vec<String> {
        Barcode::parse(input).unwrap().forms().to_vec()
    }

    #[test]
    fn barcodes_are_their_digits() {
        let barcode = Barcode::parse(" 4 988000-123456 ").unwrap();
        assert_eq!(barcode.digits(), "4988000123456");
        assert_eq!(barcode.forms(), ["4988000123456"]);
    }

    #[test]
    fn upc_a_and_ean_13_are_one_barcode() {
        assert_eq!(forms("012345678905"), ["012345678905", "0012345678905"]);
        assert_eq!(forms("0012345678905"), ["0012345678905", "012345678905"]);
        // Leading zeros dropped, as people and sources do.
        assert_eq!(
            forms("12345678905"),
            ["12345678905", "012345678905", "0012345678905"]
        );
        // A GTIN-14 with a leading zero is the EAN-13.
        assert_eq!(forms("04988000123456"), ["04988000123456", "4988000123456"]);
        // A 13-digit barcode not starting with 0 has no 12-digit form.
        assert_eq!(forms("4988000123456"), ["4988000123456"]);
        // EAN-8 and UPC-E are as they are.
        assert_eq!(forms("01234565"), ["01234565"]);
        assert_eq!(forms("654321"), ["654321"]);
    }

    #[test]
    fn musicbrainz_is_asked_for_any_form() {
        assert_eq!(
            Barcode::parse("012345678905").unwrap().lucene(),
            "barcode:012345678905 OR barcode:0012345678905"
        );
    }

    #[test]
    fn what_isnt_a_barcode_is_refused() {
        for bad in [
            "",
            "  ",
            "ABC123456789",
            "12345",
            "123456789012345",
            "4988000+123456",
        ] {
            assert!(Barcode::parse(bad).is_err(), "{bad:?}");
        }
    }
}
