//! Confirming a Found album: a Holding of its files **as they are**, with
//! a Copy or none (ADR 0010).
//!
//! - **The Release** is the one chosen ([`ReleaseChoice`]), else the best
//!   suggestion's: a Release already here; the one linked to a MusicBrainz
//!   or Discogs release, created from it (as `POST /api/releases/import`
//!   would) if there is none; or a new one made from the files' tags, with
//!   no source link, whose Artists are those of the same name (or the
//!   MusicBrainz ID the tags give), or new ones.
//! - **The Copy** ([`CopyChoice`]): the files of a physical Copy of that
//!   Release, recorded on the Found album (its Imported Rip goes on that
//!   Copy's Disc, #501); a new Digital Copy in a Collection; or none.
//! - **The Holding** has the album's tracks, each the Track at its disc and
//!   track number (or, when the counts agree and the numbers don't, the
//!   Track in its place in order), its cover and its Extra files, with the
//!   hashes the Scan found. Nothing on the disk changes: the files keep
//!   their paths and tags, and the Holding shows `tags_differ` and
//!   `paths_out_of_date` where they differ from the library's rules. An
//!   album with its folder to itself keeps it as the Holding's folder,
//!   unless another Holding's is that folder or inside or around it (409);
//!   any other gets the folder the library's patterns name for the Release.
//! - **In one transaction** with the library's lock, after anything a
//!   source needs fetching: a file another Holding has by now, or an album
//!   a rescan found with other files meanwhile, is a 409.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

use super::{
    albums::{self, CopyChoice, FoundAlbumFile, FoundAlbumState, ReleaseChoice, Strength},
    tags::{self, fold},
};
use crate::{
    AppState, adding,
    artist_credits::{ArtistCreditEntryInput, ArtistCreditInput},
    artists::{self, ArtistInput},
    auth::User,
    barcodes,
    copies::{self, CopyKind, NewCopy},
    discogs,
    error::ApiError,
    events::LiveEvent,
    following, history,
    holdings::{self, LibraryFileKind},
    media_libraries,
    pull::{self, Fetched, OtherLinks},
    releases::{self, MediumInput, PartialDate, Release, ReleaseInput, TrackInput},
    snapshots::ExternalId,
    text::Text,
};

/// What to confirm a Found album as, over its proposal: each left out is
/// the proposal's.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmFoundAlbum {
    #[serde(default)]
    pub release: Option<ReleaseChoice>,
    #[serde(default)]
    pub copy: Option<CopyChoice>,
}

/// A Found album confirmed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ConfirmedFoundAlbum {
    pub found_album_id: i64,
    /// The Holding its files are now.
    pub holding_id: i64,
    pub release_id: i64,
    /// Whether the Release was made for it, from a source or the tags.
    pub release_created: bool,
    /// The Copy its files are of, if any: an existing physical one, or a
    /// new Digital Copy.
    pub copy_id: Option<i64>,
    /// Whether that Copy was made for it.
    pub copy_created: bool,
    /// The job checking its lossless files for Imported Rips, if any were
    /// (#501): the Holding's `rip_checks` say how it went.
    pub check_job_id: Option<i64>,
}

/// Which Found albums to confirm together.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmFoundAlbums {
    /// These, each as its proposal says. Left out or empty: every Found
    /// album of the library waiting for review, which needs `strong`.
    #[serde(default)]
    pub ids: Vec<i64>,
    /// Only those whose proposal is a strong match. Confirming every
    /// waiting album needs it: what isn't strong is confirmed one by one,
    /// or by its ids.
    #[serde(default)]
    pub strong: bool,
}

/// What confirming several Found albums did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct ConfirmedFoundAlbums {
    pub confirmed: Vec<ConfirmedFoundAlbum>,
    /// Those that weren't confirmed, and why.
    pub skipped: Vec<SkippedFoundAlbum>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SkippedFoundAlbum {
    pub found_album_id: i64,
    pub why: String,
}

/// The most Found albums confirmed by one request.
pub const CONFIRM_MAX: usize = 2_000;

/// Confirm the Found albums of the library `library_id` that `input`
/// names; see [`ConfirmFoundAlbums`]. Each is confirmed on its own: one
/// that can't be is skipped, saying why.
pub async fn confirm_many(
    state: &AppState,
    user: &User,
    library_id: i64,
    input: &ConfirmFoundAlbums,
) -> Result<ConfirmedFoundAlbums, ApiError> {
    media_libraries::get(&state.db, library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    if input.ids.is_empty() && !input.strong {
        return Err(ApiError::BadRequest(
            "name the Found albums to confirm, or confirm the strong matches".to_owned(),
        ));
    }
    if input.ids.len() > CONFIRM_MAX {
        return Err(ApiError::BadRequest(format!(
            "at most {CONFIRM_MAX} Found albums at a time"
        )));
    }
    let ids = if input.ids.is_empty() {
        sqlx::query_scalar!(
            "SELECT id FROM found_albums
             WHERE media_library_id = $1 AND state = 'pending' AND release_choice IS NULL
               AND suggestions -> 0 ->> 'strength' = 'strong'
             ORDER BY lower(folder), id LIMIT $2",
            library_id,
            CONFIRM_MAX as i64
        )
        .fetch_all(&state.db)
        .await?
    } else {
        input.ids.clone()
    };
    let mut confirmed = Vec::new();
    let mut skipped = Vec::new();
    for id in ids {
        let mut conn = state.db.acquire().await?;
        let Some(row) = albums::row(&mut conn, id, false).await? else {
            skipped.push(SkippedFoundAlbum {
                found_album_id: id,
                why: "there is no such Found album".to_owned(),
            });
            continue;
        };
        drop(conn);
        if row.media_library_id != library_id {
            skipped.push(SkippedFoundAlbum {
                found_album_id: id,
                why: "it is another Media library's".to_owned(),
            });
            continue;
        }
        if input.strong {
            let best = row.suggestions.as_ref().and_then(|s| s.0.first());
            if row.release_choice.is_some() || best.is_none_or(|b| b.strength != Strength::Strong) {
                skipped.push(SkippedFoundAlbum {
                    found_album_id: id,
                    why: "it isn't a strong match".to_owned(),
                });
                continue;
            }
        }
        match confirm(state, user, id, &ConfirmFoundAlbum::default()).await {
            Ok(done) => confirmed.push(done),
            Err(
                ApiError::Conflict(why) | ApiError::BadRequest(why) | ApiError::Unprocessable(why),
            ) => skipped.push(SkippedFoundAlbum {
                found_album_id: id,
                why,
            }),
            Err(ApiError::NotFound) => skipped.push(SkippedFoundAlbum {
                found_album_id: id,
                why: "its Release or Copy is gone".to_owned(),
            }),
            Err(error) => return Err(error),
        }
    }
    Ok(ConfirmedFoundAlbums { confirmed, skipped })
}

/// The Release to confirm as, once anything a source has is fetched.
enum Resolved {
    Existing(i64),
    Create(Box<(Fetched, OtherLinks)>),
    Tags,
}

/// Confirm the Found album `id` for `user` (an Administrator), as `input` says
/// over its proposal; see the module docs. `NotFound` without it; `Conflict`
/// for one not waiting for review, without a Release to go by, found again with
/// other files meanwhile, or whose files or folder another Holding has;
/// `BadRequest` for a Copy of another Release.
pub async fn confirm(
    state: &AppState,
    user: &User,
    id: i64,
    input: &ConfirmFoundAlbum,
) -> Result<ConfirmedFoundAlbum, ApiError> {
    history::set_run(history::Run::Confirm);
    let mut conn = state.db.acquire().await?;
    let row = albums::row(&mut conn, id, false)
        .await?
        .ok_or(ApiError::NotFound)?;
    let digest = sqlx::query_scalar!("SELECT files_digest FROM found_albums WHERE id = $1", id)
        .fetch_one(&mut *conn)
        .await?;
    let album = albums::complete(&mut conn, row).await?;
    following::refuse_change_of(&mut conn, album.media_library_id).await?;
    drop(conn);
    if album.state != FoundAlbumState::Pending {
        return Err(ApiError::Conflict(format!(
            "Found album {id} isn't waiting for review"
        )));
    }
    let release_choice = input
        .release
        .clone()
        .or(album.proposal.release.clone())
        .ok_or_else(|| {
            ApiError::Conflict(format!(
                "Found album {id} matched no release: choose one, or make one from its tags"
            ))
        })?;
    let copy_choice = input.copy.clone().unwrap_or(album.proposal.copy.clone());
    let collection_for_discogs = match &copy_choice {
        CopyChoice::NewDigitalCopy { collection_id } => Some(*collection_id),
        _ => sqlx::query_scalar!(
            "SELECT s.collection_id FROM found_albums f JOIN scans s ON s.id = f.scan_id
             WHERE f.id = $1",
            id
        )
        .fetch_optional(&state.db)
        .await?
        .flatten(),
    };
    let resolved = match &release_choice {
        ReleaseChoice::Release { release_id } => Resolved::Existing(*release_id),
        ReleaseChoice::Tags => Resolved::Tags,
        ReleaseChoice::Musicbrainz { musicbrainz_id } => {
            linked_or_fetch(state, ExternalId::MusicBrainz(*musicbrainz_id), None).await?
        }
        ReleaseChoice::Discogs { discogs_id } => {
            linked_or_fetch(
                state,
                ExternalId::Discogs(*discogs_id),
                collection_for_discogs,
            )
            .await?
        }
    };
    // The Discogs release MusicBrainz links it to, when the suggestion
    // carries both (#1102): the new Release is linked to it too.
    let also = match (&release_choice, &resolved) {
        (ReleaseChoice::Musicbrainz { musicbrainz_id }, Resolved::Create(_)) => {
            linked_discogs(
                state,
                &album.suggestions,
                *musicbrainz_id,
                collection_for_discogs,
            )
            .await?
        }
        _ => None,
    };
    let mut tx = state.db.begin().await?;
    holdings::lock_library(&mut tx, album.media_library_id).await?;
    let row = albums::row(&mut tx, id, true)
        .await?
        .ok_or(ApiError::NotFound)?;
    let now_digest = sqlx::query_scalar!("SELECT files_digest FROM found_albums WHERE id = $1", id)
        .fetch_one(&mut *tx)
        .await?;
    if row.state != FoundAlbumState::Pending {
        return Err(ApiError::Conflict(format!(
            "Found album {id} isn't waiting for review"
        )));
    }
    if now_digest != digest {
        return Err(ApiError::Conflict(format!(
            "Found album {id} was found again with other files meanwhile: look at it again"
        )));
    }
    let files = albums::files(&mut tx, id).await?;
    let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
    if let Some(taken) = sqlx::query_scalar!(
        "SELECT path FROM library_files WHERE media_library_id = $1 AND path = ANY($2) LIMIT 1",
        row.media_library_id,
        &paths
    )
    .fetch_optional(&mut *tx)
    .await?
    {
        return Err(ApiError::Conflict(format!(
            "{taken} is another Holding's file now: scan again"
        )));
    }
    let mut created_artists = Vec::new();
    let (release, release_created) = match resolved {
        Resolved::Existing(release_id) => (
            releases::load(&mut tx, release_id)
                .await?
                .ok_or_else(|| ApiError::BadRequest(format!("there is no Release {release_id}")))?,
            false,
        ),
        Resolved::Create(prepared) => {
            let (fetched, others) = *prepared;
            let (release, pulled) = pull::create_in(
                &mut tx,
                &fetched.external_id,
                &fetched.raw,
                &fetched.related,
                &fetched.upstream,
                &others,
            )
            .await?;
            created_artists = pulled.created_artists;
            if let Some(discogs) = &also {
                adding::link_release(
                    &mut tx,
                    release.id,
                    discogs.external_id,
                    &discogs.raw,
                    &discogs.related,
                )
                .await?;
            }
            (release, true)
        }
        Resolved::Tags => {
            let (release, made) = from_tags(&mut tx, &row.folder, &files).await?;
            created_artists = made;
            (release, true)
        }
    };
    let library = media_libraries::get_locked(&mut tx, row.media_library_id)
        .await?
        .ok_or(ApiError::NotFound)?;
    let naming = library.naming()?;
    let (number, layout) =
        holdings::finish::free_folder(&mut tx, &library, &naming, &release).await?;
    let folder = if row.own_folder && !row.folder.is_empty() {
        if let Some((other_id, other_folder)) =
            holdings::occupant(&mut tx, library.id, &row.folder, None).await?
        {
            return Err(ApiError::Conflict(format!(
                "Holding {}'s folder, {}, is {} {}",
                other_id,
                other_folder,
                if other_folder.eq_ignore_ascii_case(&row.folder) {
                    "the same as"
                } else {
                    "inside or around"
                },
                row.folder
            )));
        }
        row.folder.clone()
    } else {
        layout.folder
    };
    let holding_id = sqlx::query_scalar!(
        "INSERT INTO holdings (release_id, media_library_id, number, folder)
         VALUES ($1, $2, $3, $4) RETURNING id",
        release.id,
        library.id,
        number as i32,
        folder,
    )
    .fetch_one(&mut *tx)
    .await?;
    let tracks = track_ids(&release, &files);
    for file in &files {
        sqlx::query!(
            "INSERT INTO library_files (media_library_id, path, holding_id, kind, track_id, size,
                                        sha256, audio_sha256, audio_format, writable)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)",
            library.id,
            file.path,
            holding_id,
            file.kind as LibraryFileKind,
            tracks.get(file.path.as_str()).copied(),
            file.size,
            file.sha256,
            file.audio_sha256,
            file.audio_format,
            file.writable,
        )
        .execute(&mut *tx)
        .await?;
    }
    let (copy, copy_created) = match copy_choice {
        CopyChoice::HoldingOnly => (None, false),
        CopyChoice::FilesOfCopy { copy_id } => {
            let copy = sqlx::query!(
                r#"SELECT release_id, kind AS "kind: CopyKind", collection_id, location_id
                   FROM copies WHERE id = $1 FOR SHARE"#,
                copy_id
            )
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| ApiError::BadRequest(format!("there is no Copy {copy_id}")))?;
            if copy.release_id != release.id || copy.kind != CopyKind::Physical {
                return Err(ApiError::BadRequest(format!(
                    "Copy {copy_id} isn't a physical Copy of Release {}",
                    release.id
                )));
            }
            (Some((copy_id, copy.collection_id, copy.location_id)), false)
        }
        CopyChoice::NewDigitalCopy { collection_id } => {
            let copy = copies::create_in(
                &mut tx,
                user,
                &NewCopy {
                    kind: CopyKind::Digital,
                    collection_id,
                    release_id: release.id,
                    location_id: None,
                    sleeve_condition: None,
                    sleeve_type: None,
                    missing_parts: Vec::new(),
                    notes: None,
                    discogs_folder_id: None,
                    discs: Vec::new(),
                },
                None,
            )
            .await?;
            (Some((copy.id, copy.collection_id, copy.location_id)), true)
        }
    };
    sqlx::query!(
        "UPDATE found_albums
         SET state = 'confirmed', holding_id = $2, copy_id = $3, confirmed_by = $4,
             confirmed_at = now(), release_choice = $5, updated_at = now()
         WHERE id = $1",
        id,
        holding_id,
        copy.map(|(copy_id, _, _)| copy_id),
        user.id,
        sqlx::types::Json(ReleaseChoice::Release {
            release_id: release.id
        }) as _,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    tracing::info!(
        found_album = id,
        holding = holding_id,
        release = release.id,
        "confirmed a Found album"
    );
    for artist_id in created_artists {
        state.events.publish(LiveEvent::ArtistChanged { artist_id });
    }
    if release_created {
        state.events.publish(LiveEvent::ReleaseChanged {
            release_id: release.id,
        });
    }
    if let Some((copy_id, collection_id, location_id)) = copy {
        state.events.publish(LiveEvent::CopyChanged {
            copy_id,
            collection_id,
            location_id,
            release_id: release.id,
        });
    }
    state.events.publish(LiveEvent::HoldingsChanged {
        release_id: release.id,
        media_library_id: library.id,
    });
    state.events.publish(LiveEvent::FoundAlbumChanged {
        found_album_id: id,
        media_library_id: library.id,
    });
    // Its lossless files get a Verdict of our own: their Imported Rips.
    let check_job_id = match super::imported::plan(state, holding_id, id).await {
        Ok(job_id) => job_id,
        Err(error) => {
            tracing::error!(
                found_album = id,
                holding = holding_id,
                error = &error as &dyn std::error::Error,
                "couldn't plan checking a confirmed album's files"
            );
            None
        }
    };
    following::changed(state, album.media_library_id);
    Ok(ConfirmedFoundAlbum {
        check_job_id,
        found_album_id: id,
        holding_id,
        release_id: release.id,
        release_created,
        copy_id: copy.map(|(copy_id, _, _)| copy_id),
        copy_created,
    })
}

/// The Release linked to `external_id`, or what creating it needs,
/// fetched (Discogs asked with `collection_id`'s token).
/// The Discogs release, fetched, that the suggestion of the MusicBrainz
/// release `musicbrainz_id` carries beside it (#1102: MusicBrainz links
/// them, so they are one edition), for a Release made from that release
/// to be linked to it as well, as Add links one candidate of each source.
/// None when no suggestion carries one, another Release is linked to it,
/// or there is no Discogs account to fetch it with (the Release is then
/// linked to MusicBrainz alone, and a Link search can find it).
async fn linked_discogs(
    state: &AppState,
    suggestions: &[albums::Suggestion],
    musicbrainz_id: Uuid,
    collection_id: Option<i64>,
) -> Result<Option<Fetched>, ApiError> {
    let Some(discogs_id) = suggestions
        .iter()
        .filter(|s| s.release_id.is_none() && s.musicbrainz_id == Some(musicbrainz_id))
        .find_map(|s| s.discogs_id)
    else {
        return Ok(None);
    };
    if discogs::linked(&state.db, &[discogs_id])
        .await?
        .contains_key(&discogs_id)
    {
        return Ok(None);
    }
    let token = match collection_id {
        Some(collection_id) => barcodes::discogs_token(state, collection_id).await.ok(),
        None => None,
    };
    let Some(token) = token else {
        tracing::info!(
            %musicbrainz_id,
            discogs_id,
            "no Discogs account to fetch the release MusicBrainz links to: linked to MusicBrainz alone"
        );
        return Ok(None);
    };
    let fetched = pull::fetch(state, &ExternalId::Discogs(discogs_id), async { Ok(token) }).await?;
    Ok(Some(fetched))
}

async fn linked_or_fetch(
    state: &AppState,
    external_id: ExternalId,
    collection_id: Option<i64>,
) -> Result<Resolved, ApiError> {
    let linked = match external_id {
        ExternalId::MusicBrainz(id) => {
            sqlx::query_scalar!("SELECT id FROM releases WHERE musicbrainz_id = $1", id)
                .fetch_optional(&state.db)
                .await?
        }
        ExternalId::Discogs(id) => {
            sqlx::query_scalar!("SELECT id FROM releases WHERE discogs_id = $1", id)
                .fetch_optional(&state.db)
                .await?
        }
    };
    if let Some(release_id) = linked {
        return Ok(Resolved::Existing(release_id));
    }
    let token = async {
        match collection_id {
            Some(collection_id) => barcodes::discogs_token(state, collection_id).await,
            None => Err::<discogs::Token, _>(ApiError::Conflict(
                "Discogs is asked with the token of the Collection the Scan proposes Digital \
                 Copies in, and it has none: start the Scan with a Collection linked to a \
                 Discogs account, or choose another Release"
                    .to_owned(),
            )),
        }
    };
    let fetched = pull::fetch(state, &external_id, token).await?;
    let others =
        pull::upstream_other_links(&state.db, &state.musicbrainz, &fetched.upstream).await?;
    Ok(Resolved::Create(Box::new((fetched, others))))
}

/// The Track each track file is of, by path: by its disc and track
/// numbers where both say a Track, or else, when there are as many files
/// as Tracks, in order.
fn track_ids<'a>(release: &Release, files: &'a [FoundAlbumFile]) -> HashMap<&'a str, i64> {
    let tracks: Vec<&FoundAlbumFile> = files
        .iter()
        .filter(|file| file.kind == LibraryFileKind::Track)
        .collect();
    let by_position: HashMap<(i32, i32), i64> = release
        .media
        .iter()
        .flat_map(|medium| {
            medium.tracks.iter().map(move |track| {
                (
                    (i32::from(medium.position), i32::from(track.position)),
                    track.id,
                )
            })
        })
        .collect();
    let in_order: Vec<i64> = release
        .media
        .iter()
        .flat_map(|medium| medium.tracks.iter().map(|track| track.id))
        .collect();
    let mut by_numbers = HashMap::new();
    let mut used = HashSet::new();
    for file in &tracks {
        if let Some(number) = file.track
            && let Some(&track_id) = by_position.get(&(file.disc.unwrap_or(1), number))
            && used.insert(track_id)
        {
            by_numbers.insert(file.path.as_str(), track_id);
        }
    }
    if by_numbers.len() < tracks.len() && tracks.len() == in_order.len() {
        // `files` comes in album order (disc, track, path).
        return tracks
            .iter()
            .zip(in_order)
            .map(|(file, track_id)| (file.path.as_str(), track_id))
            .collect();
    }
    by_numbers
}

/// `value` cut to `max` characters.
fn at_most(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// A new Release made from the tags of `files` (in album order), in `tx`,
/// and the Artists made for it.
async fn from_tags(
    tx: &mut PgConnection,
    folder: &str,
    files: &[FoundAlbumFile],
) -> Result<(Release, Vec<i64>), ApiError> {
    let tracks: Vec<&FoundAlbumFile> = files
        .iter()
        .filter(|file| file.kind == LibraryFileKind::Track)
        .collect();
    if tracks.is_empty() {
        return Err(ApiError::Conflict(
            "the Found album has no tracks to make a Release of".to_owned(),
        ));
    }
    let all = || tracks.iter().map(|file| &file.tags[..]);
    let signals = tags::Signals::of(all().map(|tags| (tags, None)));
    let title = signals
        .title
        .clone()
        .or_else(|| {
            folder
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| pull::UNTITLED.to_owned());
    let various = all()
        .filter_map(|tags| tags::first(tags, tags::ARTIST))
        .map(fold)
        .collect::<HashSet<_>>()
        .len()
        > 1;
    let album_artist = signals.artist.clone().unwrap_or_else(|| {
        if various {
            "Various Artists".to_owned()
        } else {
            "Unknown Artist".to_owned()
        }
    });
    let mut artists = Artists::default();
    let album_artist_id = artists
        .find_or_make(
            tx,
            &album_artist,
            tags::most_common(all(), tags::MUSICBRAINZ_ALBUM_ARTIST)
                .and_then(|id| Uuid::parse_str(id.split(['/', ';']).next()?.trim()).ok()),
        )
        .await?;
    let credit = |artist_id| {
        ArtistCreditInput::new(vec![ArtistCreditEntryInput {
            artist_id,
            credited_name: None,
            join_phrase: String::new(),
        }])
        .map_err(ApiError::BadRequest)
    };
    let mut media: BTreeMap<i32, Vec<TrackInput>> = BTreeMap::new();
    for file in &tracks {
        let track_title = tags::first(&file.tags, tags::TITLE)
            .map(str::to_owned)
            .unwrap_or_else(|| {
                let name = file.path.rsplit('/').next().unwrap_or(&file.path);
                name.rsplit_once('.')
                    .map_or(name, |(stem, _)| stem)
                    .to_owned()
            });
        let artist_credit = match tags::first(&file.tags, tags::ARTIST) {
            Some(artist) if fold(artist) != fold(&album_artist) => {
                let mbid = tags::first(&file.tags, &["MUSICBRAINZ_ARTISTID"])
                    .and_then(|id| Uuid::parse_str(id.split(['/', ';']).next()?.trim()).ok());
                Some(credit(artists.find_or_make(tx, artist, mbid).await?)?)
            }
            _ => None,
        };
        let disc = media.entry(file.disc.unwrap_or(1)).or_default();
        disc.push(TrackInput {
            id: None,
            position: disc.len() as i64 + 1,
            number: None,
            title: text(&track_title)?,
            artist_credit,
            length_ms: file.duration_ms,
            musicbrainz_recording_id: None,
            musicbrainz_track_id: None,
            musicbrainz: None,
            isrcs: None,
        });
    }
    let date = tags::most_common(all(), tags::DATE).and_then(|date| {
        // `2001-03-04T…`, `2001-03`, `2001`.
        [10, 7, 4]
            .iter()
            .find_map(|&n| date.get(..n).and_then(|d| PartialDate::parse(d).ok()))
    });
    let input = ReleaseInput {
        title: text(&title)?,
        artist_credit: credit(album_artist_id)?,
        date,
        // One entry, of the main label.
        labels: None,
        label: tags::most_common(all(), tags::LABEL)
            .map(|v| at_most(&v, releases::FIELD_MAX_CHARS)),
        catalogue_number: signals
            .catalogue_number
            .as_deref()
            .map(|v| at_most(v, releases::FIELD_MAX_CHARS)),
        barcode: signals
            .barcode
            .as_deref()
            .map(|v| at_most(v, releases::BARCODE_MAX_CHARS)),
        country: None,
        // One, the files' most common.
        genres: None,
        genre: tags::most_common(all(), tags::GENRE)
            .map(|v| at_most(&v, releases::FIELD_MAX_CHARS)),
        release_type: None,
        packaging: None,
        comes_with: None,
        status: None,
        original_date: None,
        notes: None,
        musicbrainz_id: None,
        discogs_id: None,
        musicbrainz_release_group_id: None,
        musicbrainz_group: None,
        media: media
            .into_values()
            .zip(1..)
            .map(|(tracks, position)| MediumInput {
                id: None,
                position,
                title: None,
                format: None,
                disc_ids: Vec::new(),
                tracks,
            })
            .collect(),
    };
    let release = releases::create(&mut *tx, &input).await?;
    Ok((release, artists.made))
}

/// A Text of `value` alone, cut to what a title may be.
fn text(value: &str) -> Result<Text, ApiError> {
    Text::original_only(at_most(value.trim(), 1_000))
        .or_else(|_| Text::original_only(pull::UNTITLED))
        .map_err(|error| ApiError::BadRequest(error.to_string()))
}

/// The Artists a Release from tags credits, by folded name.
#[derive(Default)]
struct Artists {
    found: HashMap<String, i64>,
    made: Vec<i64>,
}

impl Artists {
    /// The Artist `name` is: the one with the MusicBrainz ID `mbid`, else
    /// one whose name is it (folded as search folds it), else a new one.
    async fn find_or_make(
        &mut self,
        tx: &mut PgConnection,
        name: &str,
        mbid: Option<Uuid>,
    ) -> Result<i64, ApiError> {
        let key = fold(name);
        if let Some(&id) = self.found.get(&key) {
            return Ok(id);
        }
        let mut id = match mbid {
            Some(mbid) => {
                sqlx::query_scalar!("SELECT id FROM artists WHERE musicbrainz_id = $1", mbid)
                    .fetch_optional(&mut *tx)
                    .await?
            }
            None => None,
        };
        if id.is_none() {
            id = sqlx::query_scalar!(
                "SELECT a.id FROM artists a JOIN texts t ON t.id = a.name_id
                 WHERE t.original_folded = search_fold($1)
                 ORDER BY a.id LIMIT 1",
                name.trim()
            )
            .fetch_optional(&mut *tx)
            .await?;
        }
        let id = match id {
            Some(id) => id,
            None => {
                let made =
                    artists::create(&mut *tx, &ArtistInput::new(text(name)?, None, mbid, None))
                        .await?;
                self.made.push(made.id);
                made.id
            }
        };
        self.found.insert(key, id);
        Ok(id)
    }
}
