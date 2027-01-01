//! Adding a Copy of what a barcode lookup (or a search) found: a Release
//! already in Discurator, or a MusicBrainz release, a Discogs release, or
//! one of each, which become one Release.
//!
//! - **Reuse first.** A release a Release is already linked to is that
//!   Release, never a second one. So a request naming a MusicBrainz release
//!   that Release 12 is linked to adds a Copy of Release 12, and one naming
//!   a Discogs release too links Release 12 to it as well, if it has no
//!   Discogs release yet.
//! - **One Release per pair.** A Release is linked to at most one release of
//!   each source. Two releases already linked to different Releases, or one
//!   linked to a Release that is linked to another release of the other
//!   source, are a 409 saying which.
//! - **A new Release** is created from one source, as `POST
//!   /api/releases/import` would (`pull::create`): every field pulled from
//!   it, its documents kept as snapshots. That is MusicBrainz's release
//!   when both are chosen (it has Variants), unless `fields_from` says
//!   Discogs. The other source's release is only linked, its document kept
//!   as a snapshot, so its fields can be compared and pulled later.
//! - **Linking** an existing Release keeps the source's document as a
//!   snapshot and pulls nothing.
//! - **Discogs** is asked with the chosen Collection's token, and a request
//!   needing Discogs is a 409 when the Collection has none.
//! - **One transaction.** Everything is fetched first. Then the Release is
//!   created or linked and the Copy added in one transaction, so a Copy
//!   that can't be added leaves no Release behind. Locks go Collection,
//!   then Release, then Location, as `copies::create_in` takes them. A
//!   Release created or linked by another request meanwhile is found on a
//!   second try, so two quick scans of one barcode make one Release.

use std::collections::{HashMap, hash_map::Entry};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    AppState, access,
    access::Action,
    auth::User,
    barcodes, collections,
    condition::{Condition, SleeveCondition},
    copies::{self, Copy, CopyKind, DiscInput, NewCopy},
    discogs,
    error::ApiError,
    history, locations, musicbrainz,
    packaging::Part,
    pull::{self, Fetched},
    snapshots::{self, Document, ExternalId, Source},
};

/// A Copy to add, and what it is a copy of: an existing Release, or the
/// releases of MusicBrainz and Discogs it is (one or both).
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({
    "collection_id": 1,
    "musicbrainz_id": "62d3e37a-468f-445b-b053-af628f5a3965",
    "discogs_id": 1516285,
    "location_id": 4,
    "sleeve_condition": "NM",
    "sleeve_type": "Jewel case",
    "discs": [{"position": 1, "media_condition": "NM"}],
}))]
pub struct AddCopyRequest {
    /// Left out, `physical`. A `digital` one takes no Discs, sleeve or
    /// Discogs folder.
    #[serde(default)]
    pub kind: CopyKind,
    /// The Collection to add it to. Discogs is asked with its token.
    pub collection_id: i64,
    /// A Release already in Discurator.
    #[serde(default)]
    pub release_id: Option<i64>,
    /// A MusicBrainz release, by its ID.
    #[serde(default)]
    pub musicbrainz_id: Option<Uuid>,
    /// A Discogs release, by its number.
    #[serde(default)]
    pub discogs_id: Option<i64>,
    /// Which source a new Release's fields are pulled from when both are
    /// given. MusicBrainz by default.
    #[serde(default)]
    pub fields_from: Option<Source>,
    /// The Location it is kept in. Left out or `null`, none.
    #[serde(default)]
    pub location_id: Option<i64>,
    /// Left out or `null`, not graded.
    #[serde(default)]
    pub sleeve_condition: Option<SleeveCondition>,
    /// At most 200 characters. Left out, `null` or blank, none.
    #[serde(default)]
    pub sleeve_type: Option<String>,
    /// Which of the parts its Release comes with it hasn't got, each once,
    /// as `POST /api/copies` takes them (#945). Left out, none. A Release
    /// made for it is checked as made: a part its source doesn't say it
    /// comes with is refused. A Digital Copy has none.
    #[serde(default)]
    pub missing_parts: Vec<Part>,
    /// At most 10,000 characters; may span lines.
    #[serde(default)]
    pub notes: Option<String>,
    /// A positive integer.
    #[serde(default)]
    pub discogs_folder_id: Option<i64>,
    /// The Discs' media conditions, by the position of the Medium each
    /// copies (Disc 1 is Medium 1), since a new Release's Media have no ids
    /// yet. Every Medium gets a Disc; those left out are not graded.
    #[serde(default)]
    pub discs: Vec<DiscConditionInput>,
}

/// The media condition of the Disc that copies the Medium at `position`.
#[derive(Debug, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscConditionInput {
    /// The Medium's position, from 1.
    pub position: i16,
    /// Left out or `null`, not graded.
    #[serde(default)]
    pub media_condition: Option<Condition>,
}

/// A Copy added, and what became of its Release.
#[derive(Debug, Serialize, ToSchema)]
pub struct AddedCopy {
    pub copy: Copy,
    /// Whether its Release was created for it.
    pub release_created: bool,
    /// The sources whose release the Release was linked to for it (a new
    /// Release's included), empty when it was linked already.
    pub linked: Vec<Source>,
    /// What of a new Release's source didn't map, such as a country without
    /// an ISO code, for people.
    pub warnings: Vec<String>,
}

/// What the request adds a Copy of.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// A Release in Discurator, to link to these releases first.
    Existing {
        release_id: i64,
        link: Vec<ExternalId>,
    },
    /// A Release to create from `from`, linked to `also` as well.
    New {
        from: ExternalId,
        also: Option<ExternalId>,
    },
}

impl Target {
    fn needs(&self) -> Vec<ExternalId> {
        match self {
            Target::Existing { link, .. } => link.clone(),
            Target::New { from, also } => std::iter::once(*from).chain(*also).collect(),
        }
    }
}

/// Add the Copy `request` asks for. See the module docs.
pub async fn add(
    state: &AppState,
    user: &User,
    request: &AddCopyRequest,
) -> Result<AddedCopy, ApiError> {
    check(state, user, request).await?;
    let mut fetched: HashMap<ExternalId, Fetched> = HashMap::new();
    let mut attempt = 0;
    loop {
        attempt += 1;
        let target = resolve(state, request).await?;
        for id in target.needs() {
            if let Entry::Vacant(entry) = fetched.entry(id) {
                let token = barcodes::discogs_token(state, request.collection_id);
                entry.insert(pull::fetch(state, &id, token).await?);
            }
        }
        match store(state, user, request, &target, &fetched).await {
            // Another request created or linked the Release meanwhile:
            // look again, and find it.
            Err(ApiError::Conflict(message)) if attempt == 1 => {
                tracing::info!("adding a Copy raced another request ({message}); trying again");
            }
            result => return result,
        }
    }
}

/// Everything that can be checked before asking a source.
async fn check(state: &AppState, user: &User, request: &AddCopyRequest) -> Result<(), ApiError> {
    if request.release_id.is_none()
        && request.musicbrainz_id.is_none()
        && request.discogs_id.is_none()
    {
        return Err(ApiError::BadRequest(
            "say what the Copy is a copy of: a Release, a MusicBrainz release or a Discogs \
             release"
                .to_owned(),
        ));
    }
    if request.discogs_id.is_some_and(|id| id <= 0) {
        return Err(ApiError::BadRequest(
            "a Discogs release number is a positive integer".to_owned(),
        ));
    }
    match request.fields_from {
        Some(Source::MusicBrainz) if request.musicbrainz_id.is_none() => {
            return Err(ApiError::BadRequest(
                "the fields can't come from MusicBrainz without a MusicBrainz release".to_owned(),
            ));
        }
        Some(Source::Discogs) if request.discogs_id.is_none() => {
            return Err(ApiError::BadRequest(
                "the fields can't come from Discogs without a Discogs release".to_owned(),
            ));
        }
        _ => {}
    }
    let mut positions: Vec<i16> = request.discs.iter().map(|disc| disc.position).collect();
    positions.sort_unstable();
    if positions.first().is_some_and(|&first| first < 1) {
        return Err(ApiError::BadRequest(
            "a Disc's position is its Medium's, from 1".to_owned(),
        ));
    }
    if let Some(pair) = positions.windows(2).find(|pair| pair[0] == pair[1]) {
        return Err(ApiError::BadRequest(format!(
            "the Disc at position {} is given twice",
            pair[0]
        )));
    }
    copies::check(
        request.kind,
        request.sleeve_condition,
        request.sleeve_type.as_deref(),
        request.notes.as_deref(),
        request.discogs_folder_id,
        !request.discs.is_empty(),
    )?;
    barcodes::writable(&state.db, user, request.collection_id).await?;
    if let Some(location_id) = request.location_id {
        let mut conn = state.db.acquire().await?;
        locations::require(&mut conn, location_id).await?;
    }
    Ok(())
}

/// The Releases the request's releases are linked to, and what to do.
async fn resolve(state: &AppState, request: &AddCopyRequest) -> Result<Target, ApiError> {
    let musicbrainz_id = request.musicbrainz_id.map(ExternalId::MusicBrainz);
    let discogs_id = request.discogs_id.map(ExternalId::Discogs);
    let mut found: Vec<(i64, String)> = Vec::new();
    if let Some(release_id) = request.release_id {
        found.push((release_id, format!("Release {release_id}")));
    }
    if let Some(id) = request.musicbrainz_id
        && let Some(&release_id) = musicbrainz::linked(&state.db, &[id]).await?.get(&id)
    {
        found.push((
            release_id,
            format!("MusicBrainz release {id} is linked to Release {release_id}"),
        ));
    }
    if let Some(id) = request.discogs_id
        && let Some(&release_id) = discogs::linked(&state.db, &[id]).await?.get(&id)
    {
        found.push((
            release_id,
            format!("Discogs release {id} is linked to Release {release_id}"),
        ));
    }
    if let Some((first, _)) = found.first()
        && found.iter().any(|(release_id, _)| release_id != first)
    {
        let reasons: Vec<&str> = found.iter().map(|(_, reason)| reason.as_str()).collect();
        return Err(ApiError::Conflict(format!(
            "these are different Releases: {}",
            reasons.join(", ")
        )));
    }
    let Some(&(release_id, _)) = found.first() else {
        let (from, also) = match (request.fields_from, musicbrainz_id, discogs_id) {
            (Some(Source::Discogs), musicbrainz, Some(discogs)) => (discogs, musicbrainz),
            (_, Some(musicbrainz), discogs) => (musicbrainz, discogs),
            (_, None, Some(discogs)) => (discogs, None),
            (_, None, None) => unreachable!("checked: something is given"),
        };
        return Ok(Target::New { from, also });
    };
    let links = sqlx::query!(
        "SELECT musicbrainz_id, discogs_id FROM releases WHERE id = $1",
        release_id
    )
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| ApiError::BadRequest(format!("there is no Release with the id {release_id}")))?;
    let mut link = Vec::new();
    for (wanted, has) in [
        (
            musicbrainz_id,
            links.musicbrainz_id.map(ExternalId::MusicBrainz),
        ),
        (discogs_id, links.discogs_id.map(ExternalId::Discogs)),
    ] {
        match (wanted, has) {
            (Some(wanted), Some(has)) if wanted != has => {
                return Err(ApiError::Conflict(format!(
                    "Release {release_id} is linked to {} release {has}, not {wanted}",
                    has.source().name()
                )));
            }
            (Some(wanted), None) => link.push(wanted),
            _ => {}
        }
    }
    Ok(Target::Existing { release_id, link })
}

/// Create or link the Release and add the Copy, in one transaction.
async fn store(
    state: &AppState,
    user: &User,
    request: &AddCopyRequest,
    target: &Target,
    fetched: &HashMap<ExternalId, Fetched>,
) -> Result<AddedCopy, ApiError> {
    // Before the transaction: MusicBrainz is asked at its own pace (#399).
    let others = match target {
        Target::New { from, .. } => {
            pull::upstream_other_links(&state.db, &state.musicbrainz, &fetched[from].upstream)
                .await?
        }
        Target::Existing { .. } => pull::OtherLinks::default(),
    };
    let mut tx = state.db.begin().await?;
    let level = collections::access(&mut tx, user, request.collection_id, true)
        .await?
        .filter(|level| access::permits(*level, Action::View))
        .ok_or_else(|| {
            ApiError::BadRequest(format!(
                "there is no Collection with the id {}",
                request.collection_id
            ))
        })?;
    access::require(level, Action::Edit)?;
    let mut changed_artists = Vec::new();
    let mut linked_artists = Vec::new();
    let mut warnings = Vec::new();
    let (release_id, release_created, linked) = match target {
        Target::New { from, also } => {
            let from = &fetched[from];
            let (release, pulled) = pull::create_in(
                &mut tx,
                &from.external_id,
                &from.raw,
                &from.related,
                &from.upstream,
                &others,
            )
            .await?;
            changed_artists = pulled.changed_artists().collect();
            linked_artists = pulled.linked_artists;
            warnings.clone_from(&from.upstream.warnings);
            let mut linked = vec![from.external_id.source()];
            if let Some(also) = also {
                link(&mut tx, release.id, &fetched[also]).await?;
                linked.push(also.source());
            }
            (release.id, true, linked)
        }
        Target::Existing {
            release_id,
            link: to_link,
        } => {
            if !to_link.is_empty() {
                // FOR UPDATE: a unique column changes.
                sqlx::query_scalar!(
                    "SELECT id FROM releases WHERE id = $1 FOR UPDATE",
                    release_id
                )
                .fetch_optional(&mut *tx)
                .await?
                .ok_or_else(|| {
                    ApiError::Conflict(format!("Release {release_id} was deleted meanwhile"))
                })?;
                for id in to_link {
                    link(&mut tx, *release_id, &fetched[id]).await?;
                }
            }
            let linked = to_link.iter().map(ExternalId::source).collect();
            (*release_id, false, linked)
        }
    };
    let media = sqlx::query!(
        "SELECT id, position FROM media WHERE release_id = $1",
        release_id
    )
    .fetch_all(&mut *tx)
    .await?;
    let by_position: HashMap<i16, i64> = media.iter().map(|m| (m.position, m.id)).collect();
    let discs = request
        .discs
        .iter()
        .map(|disc| {
            let medium_id = *by_position.get(&disc.position).ok_or_else(|| {
                ApiError::BadRequest(match media.len() {
                    1 => format!(
                        "the Release has one Medium, so there is no Disc at position {}",
                        disc.position
                    ),
                    count => format!(
                        "the Release has {count} Media, so there is no Disc at position {}",
                        disc.position
                    ),
                })
            })?;
            Ok(DiscInput {
                medium_id,
                media_condition: disc.media_condition,
                missing: false,
                matrix: None,
                mastering_sid: None,
                mould_sid: None,
            })
        })
        .collect::<Result<_, ApiError>>()?;
    let new_copy = NewCopy {
        kind: request.kind,
        collection_id: request.collection_id,
        release_id,
        location_id: request.location_id,
        sleeve_condition: request.sleeve_condition,
        sleeve_type: request.sleeve_type.clone(),
        missing_parts: request.missing_parts.clone(),
        notes: request.notes.clone(),
        discogs_folder_id: request.discogs_folder_id,
        discs,
    };
    let copy = copies::create_in(&mut tx, user, &new_copy, None).await?;
    tx.commit().await?;

    for warning in &warnings {
        tracing::warn!(release = release_id, "{warning}");
    }
    tracing::info!(
        copy = copy.id,
        release = release_id,
        user = user.id,
        release_created,
        linked = ?linked,
        "added a Copy"
    );
    for &artist_id in &changed_artists {
        state
            .events
            .publish(crate::events::LiveEvent::ArtistChanged { artist_id });
    }
    for &artist_id in &linked_artists {
        crate::holdings::retag::changed(state, crate::holdings::retag::Changed::Artist(artist_id));
    }
    if release_created || !linked.is_empty() {
        state
            .events
            .publish(crate::events::LiveEvent::ReleaseChanged { release_id });
    }
    state.events.publish(crate::events::LiveEvent::CopyChanged {
        copy_id: copy.id,
        collection_id: copy.collection_id,
        location_id: copy.location_id,
        release_id,
    });
    if !copy.discogs_pushes.is_empty() {
        crate::discogs::push::publish_for(state, &copy);
        crate::discogs::push::kick(state);
    }
    Ok(AddedCopy {
        copy,
        release_created,
        linked,
        warnings,
    })
}

/// Link the Release to `document`'s release, which it isn't linked to
/// another of, and keep the document (and its related ones) as snapshots.
/// `Conflict` when the Release was linked meanwhile, or another Release
/// was.
async fn link(tx: &mut PgConnection, release_id: i64, document: &Fetched) -> Result<(), ApiError> {
    link_release(
        tx,
        release_id,
        document.external_id,
        &document.raw,
        &document.related,
    )
    .await
}

/// [`link`] with the documents on their own, as a Suggested link keeps them
/// (#697): link the Release to `id`, which it isn't linked to another of,
/// and keep `raw` (and `related`) as snapshots. Pulls nothing.
pub(crate) async fn link_release(
    tx: &mut PgConnection,
    release_id: i64,
    id: ExternalId,
    raw: &serde_json::Value,
    related: &[(Document, serde_json::Value)],
) -> Result<(), ApiError> {
    sqlx::query!(
        "SELECT id FROM releases WHERE id = $1 FOR UPDATE",
        release_id
    )
    .fetch_optional(&mut *tx)
    .await?;
    let history = history::Tracker::of(tx, history::Kind::Release, &[release_id]).await?;
    let updated = match id {
        ExternalId::MusicBrainz(musicbrainz_id) => sqlx::query!(
            "UPDATE releases SET musicbrainz_id = $2, updated_at = now(), revision = revision + 1 \
             WHERE id = $1 AND musicbrainz_id IS NULL",
            release_id,
            musicbrainz_id,
        )
        .execute(&mut *tx)
        .await,
        ExternalId::Discogs(discogs_id) => {
            sqlx::query!(
                "UPDATE releases SET discogs_id = $2, updated_at = now(), revision = revision + 1 \
             WHERE id = $1 AND discogs_id IS NULL",
                release_id,
                discogs_id,
            )
            .execute(&mut *tx)
            .await
        }
    };
    let updated = updated.map_err(|error| {
        let constraint = match &error {
            sqlx::Error::Database(db) => db.constraint().map(str::to_owned),
            _ => None,
        };
        match constraint.as_deref() {
            Some("releases_musicbrainz_id" | "releases_discogs_id") => ApiError::Conflict(format!(
                "another Release is linked to {} release {id}",
                id.source().name()
            )),
            _ => error.into(),
        }
    })?;
    if updated.rows_affected() == 0 {
        return Err(ApiError::Conflict(format!(
            "Release {release_id} was linked to another {} release meanwhile",
            id.source().name()
        )));
    }
    history.record(tx).await?;
    let linked = Document::from(id);
    for (document, raw) in
        std::iter::once((&linked, raw)).chain(related.iter().map(|(document, raw)| (document, raw)))
    {
        snapshots::store_document(&mut *tx, release_id, document, raw)
            .await?
            .ok_or(ApiError::NotFound)?;
    }
    Ok(())
}
