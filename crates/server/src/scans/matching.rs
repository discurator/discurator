//! Matching Found albums to Releases: one album at a time, in the
//! background, strongest signal first and Releases already here first
//! (ADR 0010).
//!
//! 1. The rip log's disc ID (#501): a Release here with a Medium of it is a
//!    **strong** match, and so is the one MusicBrainz release that has it;
//!    one of several is good, and a TOC MusicBrainz only finds like it weak.
//! 2. `MUSICBRAINZ_ALBUMID` in the tags: a Release linked to it is a
//!    **strong** match; otherwise the MusicBrainz release is a good one, or
//!    strong when everything agrees (below).
//! 3. A Discogs release ID in the tags: a Release linked to it, or else the
//!    Discogs release, is a good match, or strong when everything agrees.
//! 4. The barcode or catalogue number: Releases here that have it, strong
//!    when everything agrees, good when the track count does; then
//!    MusicBrainz's, strong when everything agrees, good when the track
//!    count and names do; then Discogs's, strong when everything agrees;
//!    weak otherwise.
//! 5. The album artist and title (Variants count) with the track count and
//!    durations: Releases here first, then MusicBrainz, then Discogs. Never
//!    strong.
//!
//! **Everything agrees** (#1092, [`Agreement::whole`]) when the title does
//! (folded, Variants included), the track count does, and every track's
//! length is known on both sides and within [`LENGTH_TOLERANCE_MS`].
//! Checking a release that isn't here means fetching it.
//!
//! Strong matches are confirmed together, unseen, so two safeguards hold
//! for each, whatever made it strong ([`Found::settle`]):
//! - **several fit equally well:** when more than one release would be
//!   strong, all of them are good;
//! - **a Release here may be the same album:** while any Release here is
//!   suggested, at any strength, a release only on MusicBrainz or Discogs
//!   isn't strong, or confirming would make a duplicate of one linked only
//!   to the other source. It isn't fetched then, either.
//!
//! A release on MusicBrainz or Discogs that a Release here is linked to is
//! that Release, however it was found.
//!
//! **One edition** (#1102): a MusicBrainz release and the Discogs release
//! its URL relations name are one suggestion, carrying both IDs
//! ([`Found::join_linked`]), before the safeguards count: as strong as the
//! stronger of the two, whose `why` it takes, saying that MusicBrainz links
//! them. So an album whose tags name its edition in both sources, or whose
//! log's disc ID finds the release its tags' Discogs ID is linked from, is
//! one strong match rather than two good ones. Two that MusicBrainz doesn't
//! link stay two. The links come in the requests made anyway: a fetched
//! release and a disc ID's releases are asked for with `url-rels`.
//! Confirming one makes the Release from MusicBrainz and links it to the
//! Discogs release too, as Add does (`confirm::linked_discogs`).
//!
//! MusicBrainz and Discogs are asked only for a Scan that looks up: about
//! the disc ID while nothing is strong, the rest while no Release here is,
//! and within their rate limits (`state.musicbrainz`'s limiter is shared by
//! everything that asks it), so a large tree takes hours. They are asked in
//! the limiters' background lane (#695), so a person's lookups meanwhile go
//! first. Discogs is asked with the token of the Scan's
//! Collection, if it is linked to an account. A source that fails leaves
//! what was found so far; matching the album again (`POST
//! /api/found-albums/{id}/match`, or `POST
//! /api/media-libraries/{id}/found-albums/match` for many, [`rematch_many`])
//! asks again.
//!
//! One runner per library at a time: it holds a session advisory lock on
//! its own connection while it works, and another started meanwhile finds
//! it taken and leaves. A runner stopped by a restart is started again by
//! [`resume`].

use std::collections::{BTreeMap, BTreeSet};

use sqlx::{PgPool, types::Json};

use super::{
    albums::{MatchedBy, Strength, Suggestion, SuggestionSource},
    tags::{Signals, fold},
};
use crate::{
    AppState, barcodes, discogs,
    error::ApiError,
    events::LiveEvent,
    musicbrainz::{self, client::SearchQuery},
    pull::Upstream,
    releases::{self, Release},
    text::Text,
};

/// The namespace of the advisory locks matching holds, by library.
const MATCHING_LOCK: i32 = 7_331_059;

/// How far a file's length may be from its Track's for the two to agree.
const LENGTH_TOLERANCE_MS: i64 = 5_000;

/// The most suggestions kept for an album.
const SUGGESTIONS_MAX: usize = 8;

/// Match the library `library_id`'s Found albums that wait for it, in the
/// background, unless a runner is at it already.
pub fn spawn(state: &AppState, library_id: i64) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = run(&state, library_id).await {
            tracing::error!(
                library = library_id,
                error = &error as &dyn std::error::Error,
                "matching Found albums stopped"
            );
        }
    });
}

/// Start matching in every library with Found albums waiting for it: at
/// startup, for runners a restart stopped.
pub async fn resume(state: &AppState) -> sqlx::Result<()> {
    let libraries = sqlx::query_scalar!(
        "SELECT DISTINCT media_library_id FROM found_albums
         WHERE state = 'pending' AND matched_at IS NULL"
    )
    .fetch_all(&state.db)
    .await?;
    for library_id in libraries {
        spawn(state, library_id);
    }
    Ok(())
}

async fn run(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    // An album that came to wait just after this runner saw none left, and
    // before it let the lock go, found no runner of its own (the lock was
    // taken), so look once more without it.
    while run_if_free(state, library_id).await? {
        let waiting = sqlx::query_scalar!(
            r#"SELECT EXISTS (SELECT 1 FROM found_albums
                              WHERE media_library_id = $1 AND state = 'pending'
                                AND matched_at IS NULL) AS "waiting!""#,
            library_id
        )
        .fetch_one(&state.db)
        .await?;
        if !waiting {
            break;
        }
    }
    Ok(())
}

/// Match until none waits; `false`, having done nothing, while another
/// runner has the library.
async fn run_if_free(state: &AppState, library_id: i64) -> Result<bool, ApiError> {
    let mut lock = state.db.acquire().await?;
    let taken = sqlx::query_scalar!(
        r#"SELECT pg_try_advisory_lock($1, $2) AS "taken!""#,
        MATCHING_LOCK,
        library_id as i32
    )
    .fetch_one(&mut *lock)
    .await?;
    if !taken {
        return Ok(false);
    }
    let result = run_locked(state, library_id).await;
    sqlx::query_scalar!(
        "SELECT pg_advisory_unlock($1, $2)",
        MATCHING_LOCK,
        library_id as i32
    )
    .fetch_one(&mut *lock)
    .await?;
    result.map(|()| true)
}

async fn run_locked(state: &AppState, library_id: i64) -> Result<(), ApiError> {
    let mut matched = 0;
    loop {
        let Some(album) = sqlx::query!(
            r#"SELECT f.id, f.files_digest,
                      coalesce((SELECT s.look_up FROM scans s WHERE s.id = f.scan_id), true)
                          AS "look_up!",
                      (SELECT s.collection_id FROM scans s WHERE s.id = f.scan_id) AS collection_id
               FROM found_albums f
               WHERE f.media_library_id = $1 AND f.state = 'pending' AND f.matched_at IS NULL
               ORDER BY f.id LIMIT 1"#,
            library_id
        )
        .fetch_optional(&state.db)
        .await?
        else {
            break;
        };
        let matched_now = suggest(state, album.id, album.look_up, album.collection_id).await?;
        // Only if it is still the album that was matched: a rescan may have
        // found it with other files meanwhile, and it waits again.
        sqlx::query!(
            "UPDATE found_albums SET suggestions = $2, lookup_failed = $4, matched_at = now(),
                                     updated_at = now()
             WHERE id = $1 AND files_digest = $3 AND matched_at IS NULL",
            album.id,
            Json(&matched_now.suggestions) as _,
            album.files_digest,
            matched_now.lookup_failed,
        )
        .execute(&state.db)
        .await?;
        state.events.publish(LiveEvent::FoundAlbumChanged {
            found_album_id: album.id,
            media_library_id: library_id,
        });
        matched += 1;
    }
    if matched > 0 {
        tracing::info!(
            library = library_id,
            albums = matched,
            "matched Found albums"
        );
    }
    Ok(())
}

/// What an album's tracks say, in album order.
struct Album {
    signals: Signals,
    track_count: usize,
}

async fn album(db: &PgPool, id: i64) -> sqlx::Result<Album> {
    let tracks = sqlx::query!(
        r#"SELECT tags AS "tags: Json<Vec<discurator_protocol::VorbisComment>>",
                  (audio ->> 'duration_ms')::bigint AS duration_ms
           FROM found_album_files WHERE found_album_id = $1 AND kind = 'track'
           ORDER BY disc NULLS FIRST, track NULLS LAST, path"#,
        id
    )
    .fetch_all(db)
    .await?;
    let signals = Signals::of(
        tracks
            .iter()
            .map(|track| (&track.tags.0[..], track.duration_ms.map(|ms| ms as u64))),
    );
    Ok(Album {
        signals,
        track_count: tracks.len(),
    })
}

/// The suggestions for the Found album `id`, best first.
/// What matching found for an album, and why it couldn't ask every source.
pub struct Matched {
    /// Best first.
    pub suggestions: Vec<Suggestion>,
    /// A source that didn't answer, for people; `None` when each did.
    pub lookup_failed: Option<String>,
}

pub async fn suggest(
    state: &AppState,
    id: i64,
    look_up: bool,
    collection_id: Option<i64>,
) -> Result<Matched, ApiError> {
    let album = album(&state.db, id).await?;
    let signals = &album.signals;
    let mut found = Found::default();
    let mut lookup_failed: Option<String> = None;
    // The logs' disc IDs: the exact disc, so the strongest signal there is.
    // As the parser reads them now, not as when they were found (#579).
    let logs = super::albums::reread_logs(&mut *state.db.acquire().await?, id).await?;
    let disc_ids: Vec<(String, String)> = logs
        .iter()
        .filter_map(|log| Some((log.disc_id.clone()?, log.musicbrainz_toc.clone()?)))
        .collect();
    for (disc_id, _) in &disc_ids {
        let releases = sqlx::query_scalar!(
            r#"SELECT DISTINCT m.release_id AS "release_id!" FROM medium_disc_ids d
               JOIN media m ON m.id = d.medium_id WHERE d.disc_id = $1"#,
            disc_id
        )
        .fetch_all(&state.db)
        .await?;
        for release_id in releases {
            found
                .ours(
                    state,
                    release_id,
                    MatchedBy::DiscId,
                    Strength::Strong,
                    "its rip log's disc ID is one of this Release's",
                )
                .await?;
        }
    }
    if look_up && !found.has(Strength::Strong) {
        for (disc_id, toc) in &disc_ids {
            match state
                .musicbrainz
                .background()
                .disc_id_with_links(disc_id, Some(&toc.replace('+', " ")))
                .await
            {
                Ok(results) => {
                    let exact = results.id.is_some();
                    let only = results.releases.len() == 1;
                    let ids: Vec<uuid::Uuid> = results.releases.iter().map(|r| r.id).collect();
                    let linked = musicbrainz::linked(&state.db, &ids).await?;
                    for release in results.releases.iter().take(5) {
                        let strength = match (exact, only) {
                            (true, true) => Strength::Strong,
                            (true, false) => Strength::Good,
                            (false, _) => Strength::Weak,
                        };
                        let why = match (exact, only) {
                            (true, true) => {
                                "its rip log's disc ID is this release's, and no other's".to_owned()
                            }
                            (true, false) => format!(
                                "its rip log's disc ID is on {} releases, this one of them",
                                results.releases.len()
                            ),
                            (false, _) => {
                                "MusicBrainz has a disc with a TOC like its rip log's".to_owned()
                            }
                        };
                        if let Some(&release_id) = linked.get(&release.id) {
                            found
                                .ours(state, release_id, MatchedBy::DiscId, strength, &why)
                                .await?;
                            continue;
                        }
                        found.link(release.id, release.discogs_release_ids());
                        let track_count: i64 = release
                            .media
                            .iter()
                            .filter_map(|medium| medium.track_count)
                            .sum();
                        found.push(Suggestion {
                            source: SuggestionSource::Musicbrainz,
                            release_id: None,
                            musicbrainz_id: Some(release.id),
                            discogs_id: None,
                            title: release.title.clone().unwrap_or_default(),
                            artist: Some(credit_name(&release.artist_credit))
                                .filter(|a| !a.is_empty()),
                            track_count: Some(track_count),
                            matched_by: MatchedBy::DiscId,
                            strength,
                            why,
                        });
                    }
                }
                Err(crate::musicbrainz::client::Error::NotFound) => {}
                Err(error) => {
                    tracing::warn!(
                        found_album = id,
                        error = &error as &dyn std::error::Error,
                        "couldn't look a rip log's disc ID up"
                    );
                    lookup_failed.get_or_insert_with(|| {
                        format!("MusicBrainz didn't answer the rip log's disc ID: {error}")
                    });
                }
            }
        }
    }
    // Releases already here.
    if let Some(mbid) = signals.musicbrainz_id {
        for release_id in
            sqlx::query_scalar!("SELECT id FROM releases WHERE musicbrainz_id = $1", mbid)
                .fetch_all(&state.db)
                .await?
        {
            found
                .ours(
                    state,
                    release_id,
                    MatchedBy::MusicbrainzId,
                    Strength::Strong,
                    "the files' MusicBrainz album ID is this Release's",
                )
                .await?;
        }
    }
    if let Some(discogs_id) = signals.discogs_id {
        for release_id in
            sqlx::query_scalar!("SELECT id FROM releases WHERE discogs_id = $1", discogs_id)
                .fetch_all(&state.db)
                .await?
        {
            if let Some(release) = releases::get(&state.db, release_id).await? {
                let agrees = Agreement::of_release(&release, &album);
                found.push(ours_suggestion(
                    &release,
                    MatchedBy::DiscogsId,
                    agrees.identified(Strength::Good),
                    agrees.why("the files' Discogs release ID is this Release's"),
                ));
            }
        }
    }
    if let Some(barcode) = signals
        .barcode
        .as_deref()
        .and_then(|b| barcodes::Barcode::parse(b).ok())
    {
        let ids = sqlx::query_scalar!(
            "SELECT id FROM releases WHERE regexp_replace(barcode, '[^0-9]', '', 'g') = ANY($1)
             ORDER BY id LIMIT 20",
            barcode.forms()
        )
        .fetch_all(&state.db)
        .await?;
        for release in releases::load_many(&mut *state.db.acquire().await?, &ids).await? {
            let agrees = Agreement::of_release(&release, &album);
            found.push(ours_suggestion(
                &release,
                MatchedBy::Barcode,
                agrees.coded(),
                agrees.why("its barcode is the files'"),
            ));
        }
    }
    // Any of the files' catalogue numbers, against any of a Release's own
    // or its linked Snapshots' (#863).
    for number in signals.catalogue_numbers.iter().take(CATALOGUE_SEARCHES) {
        let ids = sqlx::query_scalar!(
            r#"SELECT DISTINCT id AS "id!"
               FROM releases_with_catalogue_code(search_code($1)) AS id
               WHERE search_code($1) <> ''
               ORDER BY 1 LIMIT 20"#,
            number
        )
        .fetch_all(&state.db)
        .await?;
        for release in releases::load_many(&mut *state.db.acquire().await?, &ids).await? {
            let agrees = Agreement::of_release(&release, &album);
            found.push(ours_suggestion(
                &release,
                MatchedBy::CatalogueNumber,
                agrees.coded(),
                agrees.why("its catalogue number is the files'"),
            ));
        }
    }
    if let Some(title) = &signals.title {
        let ids = sqlx::query_scalar!(
            r#"SELECT r.id AS "id!" FROM releases r JOIN texts t ON t.id = r.title_id
               WHERE t.original_folded % search_fold($1) OR t.original_folded = search_fold($1)
               UNION
               SELECT r.id FROM releases r JOIN text_variants v ON v.text_id = r.title_id
               WHERE v.value_folded % search_fold($1) OR v.value_folded = search_fold($1)
               LIMIT 50"#,
            title
        )
        .fetch_all(&state.db)
        .await?;
        for release in releases::load_many(&mut *state.db.acquire().await?, &ids).await? {
            if !same_title(&release, title) || !same_artist(&release, signals.artist.as_deref()) {
                continue;
            }
            let agrees = Agreement::of_release(&release, &album);
            if !agrees.count {
                continue;
            }
            found.push(ours_suggestion(
                &release,
                MatchedBy::Names,
                agrees.named(),
                agrees.why_named("its artist and title are the files'"),
            ));
        }
    }
    if look_up
        && !found.has_strong_here()
        && let Err(error) = look_up_sources(state, &album, collection_id, &mut found).await
    {
        tracing::warn!(
            found_album = id,
            error = &error as &dyn std::error::Error,
            "couldn't ask every source about a Found album"
        );
        lookup_failed.get_or_insert_with(|| format!("A source didn't answer: {error}"));
    }
    Ok(Matched {
        suggestions: found.settle(),
        lookup_failed,
    })
}

/// How many of the files' catalogue numbers Discogs is asked for (#863).
const CATALOGUE_SEARCHES: usize = 3;

/// How many releases of a search are looked at.
const SEARCH_RESULTS: u32 = 5;

/// Why a release that isn't here isn't strong while a Release here is
/// suggested.
const MAY_BE_OURS: &str = "but a Release here may be the same album";

/// Whether a release that isn't here may be fetched to see if it's a strong
/// match, or why not, for people.
fn comparable(found: &Found) -> Result<(), String> {
    if found.has_ours() {
        Err(MAY_BE_OURS.to_owned())
    } else {
        Ok(())
    }
}

/// Ask MusicBrainz, then Discogs.
async fn look_up_sources(
    state: &AppState,
    album: &Album,
    collection_id: Option<i64>,
    found: &mut Found,
) -> Result<(), ApiError> {
    // The Scan's Collection's account.
    let token = match collection_id {
        Some(id) => barcodes::discogs_token(state, id).await.ok(),
        None => None,
    };
    look_up_ids(state, album, token.as_ref(), found).await?;
    if found.has(Strength::Good) {
        return Ok(());
    }
    search_musicbrainz(state, album, found).await?;
    if found.has(Strength::Good) {
        return Ok(());
    }
    match token {
        Some(token) => search_discogs(state, album, &token, found).await,
        None => Ok(()),
    }
}

/// The MusicBrainz and Discogs releases the files' tags name: each a good
/// match, or strong when everything agrees. Both are asked for, so that two
/// that fit are seen to. One its source no longer has is none.
async fn look_up_ids(
    state: &AppState,
    album: &Album,
    token: Option<&discogs::Token>,
    found: &mut Found,
) -> Result<(), ApiError> {
    let signals = &album.signals;
    let named = |source, matched_by, why: &str| Suggestion {
        source,
        release_id: None,
        musicbrainz_id: None,
        discogs_id: None,
        title: signals.title.clone().unwrap_or_default(),
        artist: signals.artist.clone(),
        track_count: None,
        matched_by,
        strength: Strength::Good,
        why: why.to_owned(),
    };
    let comparable = comparable(found);
    let mut failed = None;
    if let Some(mbid) = signals.musicbrainz_id
        && !found.settled(|s| s.musicbrainz_id == Some(mbid))
    {
        const FIRST: &str = "the files' MusicBrainz album ID";
        let mut suggestion = Suggestion {
            musicbrainz_id: Some(mbid),
            ..named(
                SuggestionSource::Musicbrainz,
                MatchedBy::MusicbrainzId,
                FIRST,
            )
        };
        let fetched = match &comparable {
            Ok(()) => fetch_musicbrainz(state, mbid, album, found).await,
            Err(but) => {
                suggestion.why = format!("{FIRST}, {but}");
                Ok(Fetched::Unasked)
            }
        };
        match fetched {
            Ok(Fetched::Release(theirs)) => found.push(theirs.suggest(suggestion, FIRST)),
            Ok(Fetched::Unasked) => found.push(suggestion),
            Ok(Fetched::Gone) => {}
            Err(error) => {
                failed = Some(error);
                found.push(suggestion);
            }
        }
    }
    if let Some(discogs_id) = signals.discogs_id
        && !found.settled(|s| s.discogs_id == Some(discogs_id))
    {
        const FIRST: &str = "the files' Discogs release ID";
        let mut suggestion = Suggestion {
            discogs_id: Some(discogs_id),
            ..named(SuggestionSource::Discogs, MatchedBy::DiscogsId, FIRST)
        };
        let fetched = match (&comparable, token) {
            (Ok(()), Some(token)) => fetch_discogs(state, token, discogs_id, album).await,
            (Ok(()), None) => {
                suggestion.why = format!("{FIRST}, but there is no Discogs account to ask with");
                Ok(Fetched::Unasked)
            }
            (Err(but), _) => {
                suggestion.why = format!("{FIRST}, {but}");
                Ok(Fetched::Unasked)
            }
        };
        match fetched {
            Ok(Fetched::Release(theirs)) => found.push(theirs.suggest(suggestion, FIRST)),
            Ok(Fetched::Unasked) => found.push(suggestion),
            Ok(Fetched::Gone) => {}
            Err(error) => {
                failed.get_or_insert(error);
                found.push(suggestion);
            }
        }
    }
    failed.map_or(Ok(()), Err)
}

/// Search MusicBrainz by code, else by names.
async fn search_musicbrainz(
    state: &AppState,
    album: &Album,
    found: &mut Found,
) -> Result<(), ApiError> {
    let signals = &album.signals;
    let title = signals.title.clone().unwrap_or_default();
    let (query, matched_by) = if let Some(barcode) = &signals.barcode {
        (
            SearchQuery {
                barcode: Some(barcode.clone()),
                ..SearchQuery::default()
            },
            MatchedBy::Barcode,
        )
    } else if let Some(number) = &signals.catalogue_number {
        (
            SearchQuery {
                catalogue_number: Some(number.clone()),
                ..SearchQuery::default()
            },
            MatchedBy::CatalogueNumber,
        )
    } else if !title.is_empty() {
        let mut text = format!("release:{}", lucene_phrase(&title));
        if let Some(artist) = &signals.artist {
            text.push_str(&format!(" AND artist:{}", lucene_phrase(artist)));
        }
        (
            SearchQuery {
                text: Some(text),
                ..SearchQuery::default()
            },
            MatchedBy::Names,
        )
    } else {
        return Ok(());
    };
    let Some(lucene) = query.lucene() else {
        return Ok(());
    };
    let results = state
        .musicbrainz
        .background()
        .search_releases(&lucene, SEARCH_RESULTS, 0)
        .await?;
    let first = match matched_by {
        MatchedBy::Barcode => "MusicBrainz has the files' barcode on it",
        MatchedBy::CatalogueNumber => "MusicBrainz has the files' catalogue number on it",
        _ => "MusicBrainz has a release of this artist and title",
    };
    let by_code = matched_by != MatchedBy::Names;
    let ids: Vec<uuid::Uuid> = results.releases.iter().map(|release| release.id).collect();
    let linked = musicbrainz::linked(&state.db, &ids).await?;
    if by_code {
        for release_id in ids.iter().filter_map(|id| linked.get(id)) {
            found
                .linked(state, *release_id, matched_by, first, album)
                .await?;
        }
    }
    // One that can't be told from those not looked at isn't strong.
    let comparable = comparable(found).and_then(|()| {
        let seen = results.releases.len() as i64;
        match results.count {
            Some(count) if count <= seen => Ok(()),
            Some(count) => Err(format!("but so it has on {} others", count - 1)),
            None => Err("but maybe on others".to_owned()),
        }
    });
    let mut failed = None;
    for release in &results.releases {
        if by_code && linked.contains_key(&release.id) {
            continue;
        }
        let track_count: i64 = release
            .media
            .iter()
            .filter_map(|medium| medium.track_count)
            .sum();
        let artist = credit_name(&release.artist_credit);
        let release_title = release.title.clone().unwrap_or_default();
        let count_agrees = track_count == album.track_count as i64;
        let names_agree = fold(&release_title) == fold(&title)
            && signals
                .artist
                .as_deref()
                .is_none_or(|ours| fold(ours) == fold(&artist));
        let strength = match matched_by {
            MatchedBy::Names if names_agree && count_agrees => Strength::Good,
            MatchedBy::Names if names_agree => Strength::Weak,
            MatchedBy::Names => continue,
            // A code another release can share (or a typo in it): good
            // only when the title agrees too.
            _ if count_agrees && names_agree => Strength::Good,
            _ => Strength::Weak,
        };
        let mut suggestion = Suggestion {
            source: SuggestionSource::Musicbrainz,
            release_id: None,
            musicbrainz_id: Some(release.id),
            discogs_id: None,
            title: release_title,
            artist: Some(artist).filter(|a| !a.is_empty()),
            track_count: Some(track_count),
            matched_by,
            strength,
            why: match (count_agrees, names_agree || matched_by == MatchedBy::Names) {
                (true, true) => format!("{first}, with as many tracks"),
                (true, false) => format!("{first}, with as many tracks, but another title"),
                (false, _) => {
                    format!(
                        "{first}, but {track_count} tracks, not {}",
                        album.track_count
                    )
                }
            },
        };
        // Its title may agree by a Variant, which a search doesn't say.
        if by_code && count_agrees && failed.is_none() {
            match &comparable {
                Ok(()) => match fetch_musicbrainz(state, release.id, album, found).await {
                    Ok(Fetched::Release(theirs)) => suggestion = theirs.suggest(suggestion, first),
                    Ok(Fetched::Unasked | Fetched::Gone) => {}
                    Err(error) => failed = Some(error),
                },
                Err(but) if names_agree => suggestion.why = format!("{}, {but}", suggestion.why),
                Err(_) => {}
            }
        }
        found.push(suggestion);
    }
    failed.map_or(Ok(()), Err)
}

/// Search Discogs by the barcode, then each of the first catalogue numbers
/// (#863), else by names.
async fn search_discogs(
    state: &AppState,
    album: &Album,
    token: &discogs::Token,
    found: &mut Found,
) -> Result<(), ApiError> {
    let signals = &album.signals;
    let title = signals.title.clone().unwrap_or_default();
    let mut queries: Vec<(discogs::client::SearchQuery, MatchedBy)> = Vec::new();
    if let Some(barcode) = &signals.barcode {
        queries.push((
            discogs::client::SearchQuery {
                barcode: Some(barcode.clone()),
                ..Default::default()
            },
            MatchedBy::Barcode,
        ));
    }
    for number in signals.catalogue_numbers.iter().take(CATALOGUE_SEARCHES) {
        queries.push((
            discogs::client::SearchQuery {
                catalogue_number: Some(number.clone()),
                ..Default::default()
            },
            MatchedBy::CatalogueNumber,
        ));
    }
    if queries.is_empty() {
        let text = format!("{} {title}", signals.artist.clone().unwrap_or_default());
        let text = text.trim();
        if text.is_empty() {
            return Ok(());
        }
        queries.push((
            discogs::client::SearchQuery {
                text: Some(text.to_owned()),
                ..Default::default()
            },
            MatchedBy::Names,
        ));
    }
    // Every search first: what any of them found, the rest may be as good as.
    let mut failed = None;
    let mut results: Vec<(discogs::model::SearchResult, MatchedBy)> = Vec::new();
    let mut unseen = false;
    for (query, matched_by) in queries {
        match state
            .discogs
            .background()
            .search_releases(token, &query, SEARCH_RESULTS, 1)
            .await
        {
            Ok(page) => {
                let items = page.pagination.and_then(|pagination| pagination.items);
                unseen |= items.is_none_or(|items| items > page.results.len() as i64);
                for result in page.results {
                    if !results.iter().any(|(other, _)| other.id == result.id) {
                        results.push((result, matched_by));
                    }
                }
            }
            Err(error) => {
                failed = Some(ApiError::from(error));
                unseen = true;
                break;
            }
        }
    }
    let ids: Vec<i64> = results.iter().map(|(result, _)| result.id).collect();
    let linked = discogs::linked(&state.db, &ids).await?;
    for (result, matched_by) in &results {
        if let Some(release_id) = linked.get(&result.id)
            && *matched_by != MatchedBy::Names
        {
            let first = discogs_first(*matched_by, true);
            found
                .linked(state, *release_id, *matched_by, first, album)
                .await?;
        }
    }
    let comparable = comparable(found).and_then(|()| {
        if unseen {
            Err("but maybe on others too".to_owned())
        } else {
            Ok(())
        }
    });
    for (result, matched_by) in results {
        let linked_here = linked.contains_key(&result.id) && matched_by != MatchedBy::Names;
        if linked_here || found.is_strong(|s| s.discogs_id == Some(result.id)) {
            continue;
        }
        // `Artist - Title`.
        let (artist, release_title) = result
            .title
            .split_once(" - ")
            .map_or((None, result.title.clone()), |(a, t)| {
                (Some(a.to_owned()), t.to_owned())
            });
        let title_agrees = titles_agree(&release_title, &title);
        let first = discogs_first(matched_by, title_agrees);
        let mut suggestion = Suggestion {
            source: SuggestionSource::Discogs,
            release_id: None,
            musicbrainz_id: None,
            discogs_id: Some(result.id),
            title: release_title,
            artist,
            track_count: None,
            matched_by,
            strength: Strength::Weak,
            why: first.to_owned(),
        };
        if matched_by != MatchedBy::Names && title_agrees && failed.is_none() {
            match &comparable {
                Ok(()) => match fetch_discogs(state, token, result.id, album).await {
                    Ok(Fetched::Release(theirs)) => suggestion = theirs.suggest(suggestion, first),
                    Ok(Fetched::Unasked | Fetched::Gone) => {}
                    Err(error) => failed = Some(error),
                },
                Err(but) => suggestion.why = format!("{first}, {but}"),
            }
        }
        found.push(suggestion);
    }
    failed.map_or(Ok(()), Err)
}

/// Why a release a Discogs search by `matched_by` found is suggested.
fn discogs_first(matched_by: MatchedBy, title_agrees: bool) -> &'static str {
    match matched_by {
        MatchedBy::Barcode => "Discogs has the files' barcode on it",
        MatchedBy::CatalogueNumber => "Discogs has one of the files' catalogue numbers on it",
        _ if title_agrees => "Discogs has a release of this artist and title",
        _ => "Discogs's search found it for the files' artist and title",
    }
}

/// A release that isn't here, asked for.
enum Fetched {
    Release(Theirs),
    /// It wasn't asked for.
    Unasked,
    /// Its source no longer has it.
    Gone,
}

/// One fetched, and how it compares with the album.
struct Theirs {
    title: String,
    artist: Option<String>,
    agrees: Agreement,
}

impl Theirs {
    /// `suggestion`, which an ID or code (`first`) found, as it compares:
    /// strong if everything agrees.
    fn suggest(self, suggestion: Suggestion, first: &str) -> Suggestion {
        Suggestion {
            title: self.title,
            artist: self.artist,
            track_count: Some(self.agrees.track_count as i64),
            strength: self.agrees.identified(suggestion.strength),
            why: self.agrees.why(first),
            ..suggestion
        }
    }
}

/// The MusicBrainz release `id`, compared with `album`, noting in `found`
/// what it links to on Discogs: asked in the same request (#1102).
async fn fetch_musicbrainz(
    state: &AppState,
    id: uuid::Uuid,
    album: &Album,
    found: &mut Found,
) -> Result<Fetched, ApiError> {
    let client = state.musicbrainz.background();
    let release = match client.release_with_links(id).await {
        Ok(release) => release,
        Err(musicbrainz::client::Error::NotFound) => return Ok(Fetched::Gone),
        Err(error) => return Err(error.into()),
    };
    found.link(id, release.discogs_release_ids());
    let upstream = musicbrainz::mapping::upstream(&release, &[]);
    let mut agrees = Agreement::of_upstream(&upstream, album);
    // Its title's Variants are its pseudo-releases', worth asking for only
    // when they would settle it.
    if !agrees.title && agrees.tracks() {
        let (pseudo, _) = musicbrainz::fetch_pseudo_releases(&client, &release).await?;
        let pseudo: Vec<_> = pseudo
            .into_iter()
            .map(|(_, fetched)| fetched.parsed)
            .collect();
        let upstream = musicbrainz::mapping::upstream(&release, &pseudo);
        agrees = Agreement::of_upstream(&upstream, album);
    }
    Ok(Fetched::Release(Theirs {
        title: upstream.title.original().to_owned(),
        artist: Some(credit_name(&release.artist_credit)).filter(|artist| !artist.is_empty()),
        agrees,
    }))
}

/// The Discogs release `id`, compared with `album`.
async fn fetch_discogs(
    state: &AppState,
    token: &discogs::Token,
    id: i64,
    album: &Album,
) -> Result<Fetched, ApiError> {
    let release = match state.discogs.background().release(token, id).await {
        Ok(fetched) => fetched.parsed,
        Err(discogs::client::Error::NotFound) => return Ok(Fetched::Gone),
        Err(error) => return Err(error.into()),
    };
    let upstream = discogs::mapping::upstream(&release, None);
    let artist: String = upstream
        .artist_credit
        .iter()
        .map(|entry| {
            let name = entry.credited_name.as_ref().unwrap_or(&entry.artist.name);
            format!("{}{}", name.original(), entry.join_phrase)
        })
        .collect();
    Ok(Fetched::Release(Theirs {
        title: upstream.title.original().to_owned(),
        artist: Some(artist).filter(|artist| !artist.is_empty()),
        agrees: Agreement::of_upstream(&upstream, album),
    }))
}

/// `value` as a Lucene phrase.
pub(crate) fn lucene_phrase(value: &str) -> String {
    let mut quoted = String::from("\"");
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}

/// A MusicBrainz artist credit as it reads.
fn credit_name(credits: &[musicbrainz::model::Credit]) -> String {
    credits
        .iter()
        .map(|credit| {
            format!(
                "{}{}",
                credit.name.as_deref().unwrap_or_default(),
                credit.joinphrase.as_deref().unwrap_or_default()
            )
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// How a release's title and tracks compare with an album's.
struct Agreement {
    /// Its title, or a Variant of it, is the album's.
    title: bool,
    /// It has as many tracks.
    count: bool,
    /// Where both know a track's length they agree, and they do of some.
    lengths: bool,
    /// Both know every track's length.
    every_length: bool,
    /// The first track, from 1, whose lengths don't agree.
    differs: Option<usize>,
    track_count: usize,
}

impl Agreement {
    /// A release of this title, with tracks of these lengths in order.
    fn of(title: &Text, lengths: &[Option<i64>], album: &Album) -> Self {
        let count = lengths.len() == album.track_count;
        let pairs: Vec<Option<(i64, i64)>> = lengths
            .iter()
            .zip(&album.signals.lengths_ms)
            .map(|(theirs, ours)| Some(((*theirs)?, (*ours)? as i64)))
            .collect();
        let differs = pairs
            .iter()
            .position(|pair| pair.is_some_and(|(a, b)| (a - b).abs() > LENGTH_TOLERANCE_MS))
            .map(|index| index + 1);
        Self {
            title: title_is(title, album.signals.title.as_deref()),
            count,
            lengths: count && differs.is_none() && pairs.iter().any(Option::is_some),
            every_length: count
                && pairs.len() == album.track_count
                && pairs.iter().all(Option::is_some),
            differs,
            track_count: lengths.len(),
        }
    }

    fn of_release(release: &Release, album: &Album) -> Self {
        let lengths: Vec<Option<i64>> = release
            .media
            .iter()
            .flat_map(|medium| &medium.tracks)
            .map(|track| track.length_ms.map(i64::from))
            .collect();
        Self::of(&release.title, &lengths, album)
    }

    fn of_upstream(upstream: &Upstream, album: &Album) -> Self {
        let lengths: Vec<Option<i64>> = upstream
            .media
            .iter()
            .flat_map(|medium| &medium.tracks)
            .map(|track| track.length_ms)
            .collect();
        Self::of(&upstream.title, &lengths, album)
    }

    /// The track count and every track's length agree.
    fn tracks(&self) -> bool {
        self.count && self.lengths && self.every_length
    }

    /// Everything does: what makes a release an ID or code identifies a
    /// strong match.
    fn whole(&self) -> bool {
        self.title && self.tracks()
    }

    /// How strongly a release an ID or code identifies matches: `otherwise`
    /// unless everything agrees.
    fn identified(&self, otherwise: Strength) -> Strength {
        if self.whole() {
            Strength::Strong
        } else {
            otherwise
        }
    }

    /// How strongly one with the files' barcode or catalogue number does.
    fn coded(&self) -> Strength {
        self.identified(if self.count {
            Strength::Good
        } else {
            Strength::Weak
        })
    }

    /// How strongly one of the files' artist and title does, which are
    /// never enough for a strong match.
    fn named(&self) -> Strength {
        if self.lengths {
            Strength::Good
        } else {
            Strength::Weak
        }
    }

    /// Why a release an ID or code identifies (`first`) matches: what
    /// agrees, or what keeps it from being strong.
    fn why(&self, first: &str) -> String {
        if self.whole() {
            return format!("{first}, and its title and every track's length agree");
        }
        if !self.count {
            return format!("{first}, but it has {} tracks", self.track_count);
        }
        let but = match (self.title, self.differs) {
            (false, _) => "another title".to_owned(),
            (true, Some(track)) => format!("track {track} of another length"),
            (true, None) => "not every track's length is known".to_owned(),
        };
        format!("{first}, with as many tracks, but {but}")
    }

    /// Why one of the files' artist and title (`first`) matches.
    fn why_named(&self, first: &str) -> String {
        match (self.count, self.lengths) {
            (true, true) => format!(
                "{first}, and so are its tracks' lengths, but no ID or code says it is this one"
            ),
            (true, false) => format!("{first}, with as many tracks"),
            _ => format!("{first}, but it has {} tracks", self.track_count),
        }
    }
}

/// Whether `title`, or a Variant of it, is the files' `wanted`, folded. A
/// title of nothing but symbols folds to nothing, and is compared as it is.
fn title_is(title: &Text, wanted: Option<&str>) -> bool {
    wanted.is_some_and(|wanted| {
        std::iter::once(title.original())
            .chain(title.variants().map(|variant| variant.value()))
            .any(|value| titles_agree(value, wanted))
    })
}

fn titles_agree(a: &str, b: &str) -> bool {
    match (fold(a), fold(b)) {
        (a, b) if !a.is_empty() || !b.is_empty() => a == b,
        _ => a.trim() == b.trim() && !a.trim().is_empty(),
    }
}

/// Whether `release`'s title, or a Variant of it, is `title`, folded.
fn same_title(release: &Release, title: &str) -> bool {
    let wanted = fold(title);
    fold(release.title.original()) == wanted
        || release
            .title
            .variants()
            .any(|variant| fold(variant.value()) == wanted)
}

/// Whether `release`'s Artist credit reads as `artist` (folded), in its
/// Original or a Variant; any, if the tags have no album artist.
fn same_artist(release: &Release, artist: Option<&str>) -> bool {
    let Some(artist) = artist else { return true };
    let wanted = fold(artist);
    let credit = &release.artist_credit;
    fold(&credit.original) == wanted
        || credit.entries.iter().any(|entry| {
            credit.entries.len() == 1
                && (fold(entry.name().original()) == wanted
                    || entry.name().variants().any(|v| fold(v.value()) == wanted))
        })
}

fn ours_suggestion(
    release: &Release,
    matched_by: MatchedBy,
    strength: Strength,
    why: String,
) -> Suggestion {
    Suggestion {
        source: SuggestionSource::Discurator,
        release_id: Some(release.id),
        musicbrainz_id: release.musicbrainz_id,
        discogs_id: release.discogs_id,
        title: release.title.original().to_owned(),
        artist: Some(release.artist_credit.original.clone()),
        track_count: Some(
            release
                .media
                .iter()
                .map(|medium| medium.tracks.len() as i64)
                .sum(),
        ),
        matched_by,
        strength,
        why,
    }
}

/// The suggestions so far, each release once.
#[derive(Default)]
struct Found {
    suggestions: Vec<Suggestion>,
    /// The Discogs releases each MusicBrainz release asked about links to
    /// (#1102): a MusicBrainz and a Discogs suggestion it links are one
    /// edition, joined in [`Self::settle`].
    links: BTreeMap<uuid::Uuid, Vec<i64>>,
}

impl Found {
    async fn ours(
        &mut self,
        state: &AppState,
        release_id: i64,
        matched_by: MatchedBy,
        strength: Strength,
        why: &str,
    ) -> Result<(), ApiError> {
        if let Some(release) = releases::get(&state.db, release_id).await? {
            self.push(ours_suggestion(
                &release,
                matched_by,
                strength,
                why.to_owned(),
            ));
        }
        Ok(())
    }

    /// The Release `release_id`, linked to a release on MusicBrainz or
    /// Discogs that the files' barcode or catalogue number (`first`) found:
    /// that code identifies it.
    async fn linked(
        &mut self,
        state: &AppState,
        release_id: i64,
        matched_by: MatchedBy,
        first: &str,
        album: &Album,
    ) -> Result<(), ApiError> {
        if let Some(release) = releases::get(&state.db, release_id).await? {
            let agrees = Agreement::of_release(&release, album);
            let why = agrees.why(&format!("{first}, and this Release is linked to it"));
            self.push(ours_suggestion(&release, matched_by, agrees.coded(), why));
        }
        Ok(())
    }

    /// Note that MusicBrainz links its release `musicbrainz_id` to these
    /// Discogs releases.
    fn link(&mut self, musicbrainz_id: uuid::Uuid, discogs_ids: Vec<i64>) {
        if !discogs_ids.is_empty() {
            self.links.insert(musicbrainz_id, discogs_ids);
        }
    }

    /// Join each MusicBrainz release and the Discogs release it links to,
    /// both suggested on their own, into one suggestion of the edition
    /// carrying both IDs (#1102): as strong as the stronger, which it
    /// otherwise takes after, saying that MusicBrainz links them. Two it
    /// doesn't link stay two.
    fn join_linked(&mut self) {
        let mut index = 0;
        while index < self.suggestions.len() {
            let ours = &self.suggestions[index];
            let links = match (ours.release_id, ours.musicbrainz_id, ours.discogs_id) {
                (None, Some(musicbrainz_id), None) => self.links.get(&musicbrainz_id),
                _ => None,
            };
            let Some(other) = links.and_then(|links| {
                self.suggestions.iter().position(|s| {
                    s.release_id.is_none()
                        && s.musicbrainz_id.is_none()
                        && s.discogs_id.is_some_and(|id| links.contains(&id))
                })
            }) else {
                index += 1;
                continue;
            };
            let discogs = self.suggestions.remove(other);
            if other < index {
                index -= 1;
            }
            let musicbrainz = &mut self.suggestions[index];
            let (musicbrainz_id, discogs_id) = (musicbrainz.musicbrainz_id, discogs.discogs_id);
            if discogs.strength > musicbrainz.strength {
                *musicbrainz = Suggestion {
                    source: SuggestionSource::Musicbrainz,
                    musicbrainz_id,
                    why: format!(
                        "{}, and MusicBrainz links its release {} to it: one edition",
                        discogs.why,
                        musicbrainz_id.map(|id| id.to_string()).unwrap_or_default()
                    ),
                    ..discogs
                };
            } else {
                musicbrainz.discogs_id = discogs_id;
                musicbrainz.why = format!(
                    "{}, and MusicBrainz links it to Discogs release {}: one edition",
                    musicbrainz.why,
                    discogs_id.unwrap_or_default()
                );
            }
            index += 1;
        }
    }

    /// Whether a suggestion `which` picks is a Release here, or strong:
    /// nothing a source could say of it would change it.
    fn settled(&self, which: impl Fn(&Suggestion) -> bool) -> bool {
        self.suggestions
            .iter()
            .any(|s| which(s) && (s.release_id.is_some() || s.strength == Strength::Strong))
    }

    /// Whether a suggestion `which` picks is strong.
    fn is_strong(&self, which: impl Fn(&Suggestion) -> bool) -> bool {
        self.suggestions
            .iter()
            .any(|s| which(s) && s.strength == Strength::Strong)
    }

    /// Add `suggestion`, or make the one for the same release stronger.
    fn push(&mut self, suggestion: Suggestion) {
        let same = |other: &Suggestion| match (suggestion.release_id, other.release_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => {
                (suggestion.musicbrainz_id.is_some()
                    && suggestion.musicbrainz_id == other.musicbrainz_id)
                    || (suggestion.discogs_id.is_some()
                        && suggestion.discogs_id == other.discogs_id)
            }
            _ => false,
        };
        match self.suggestions.iter_mut().find(|other| same(other)) {
            Some(other) if suggestion.strength > other.strength => *other = suggestion,
            Some(_) => {}
            None => self.suggestions.push(suggestion),
        }
    }

    fn has(&self, strength: Strength) -> bool {
        self.suggestions.iter().any(|s| s.strength >= strength)
    }

    /// Whether a Release here is suggested, at any strength.
    fn has_ours(&self) -> bool {
        self.suggestions.iter().any(|s| s.release_id.is_some())
    }

    /// Whether a Release here is a strong match.
    fn has_strong_here(&self) -> bool {
        self.suggestions
            .iter()
            .any(|s| s.release_id.is_some() && s.strength == Strength::Strong)
    }

    /// The suggestions, best first, with the safeguards for confirming the
    /// strong ones unseen (the module docs): none stays strong beside
    /// another, or beside a Release here if it isn't one.
    fn settle(mut self) -> Vec<Suggestion> {
        self.join_linked();
        let strong = self
            .suggestions
            .iter()
            .filter(|s| s.strength == Strength::Strong)
            .count();
        let ours = self.has_ours();
        for suggestion in &mut self.suggestions {
            if suggestion.strength != Strength::Strong {
                continue;
            }
            let but = if strong > 1 {
                format!("but {strong} releases match as well as each other")
            } else if ours && suggestion.release_id.is_none() {
                MAY_BE_OURS.to_owned()
            } else {
                continue;
            };
            suggestion.strength = Strength::Good;
            suggestion.why = format!("{}, {but}", suggestion.why);
        }
        self.into_sorted()
    }

    fn into_sorted(mut self) -> Vec<Suggestion> {
        // Strongest first; then Releases here, MusicBrainz, Discogs.
        self.suggestions
            .sort_by(|a, b| b.strength.cmp(&a.strength).then(a.source.cmp(&b.source)));
        let mut seen = BTreeSet::new();
        self.suggestions
            .retain(|s| seen.insert((s.release_id, s.musicbrainz_id, s.discogs_id)));
        self.suggestions.truncate(SUGGESTIONS_MAX);
        self.suggestions
    }
}

/// Match the Found album `id` again: it waits for the runner. `NotFound`
/// without it; `Conflict` for one not waiting for review.
pub async fn rematch(state: &AppState, id: i64) -> Result<(), ApiError> {
    let row = sqlx::query!(
        r#"UPDATE found_albums SET matched_at = NULL, suggestions = NULL, lookup_failed = NULL,
                                   updated_at = now()
           WHERE id = $1 AND state = 'pending' RETURNING media_library_id"#,
        id
    )
    .fetch_optional(&state.db)
    .await?;
    match row {
        Some(row) => {
            state.events.publish(LiveEvent::FoundAlbumChanged {
                found_album_id: id,
                media_library_id: row.media_library_id,
            });
            spawn(state, row.media_library_id);
            Ok(())
        }
        None => {
            sqlx::query_scalar!("SELECT id FROM found_albums WHERE id = $1", id)
                .fetch_optional(&state.db)
                .await?
                .ok_or(ApiError::NotFound)?;
            Err(ApiError::Conflict(format!(
                "Found album {id} isn't waiting for review"
            )))
        }
    }
}

/// Match again the Found albums `ids` of the library `library_id`, or every
/// one of its, that wait for review: they wait for the runner, keeping what
/// an Administrator chose for them. Answers how many; those confirmed or
/// ignored are left alone, and not counted. `NotFound` without the library, or
/// if one of `ids` isn't its, with nothing changed.
pub async fn rematch_many(
    state: &AppState,
    library_id: i64,
    ids: Option<&[i64]>,
) -> Result<usize, ApiError> {
    sqlx::query_scalar!("SELECT id FROM media_libraries WHERE id = $1", library_id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(ApiError::NotFound)?;
    if let Some(ids) = ids {
        let wanted: BTreeSet<i64> = ids.iter().copied().collect();
        let ours = sqlx::query_scalar!(
            r#"SELECT count(*) AS "count!" FROM found_albums
               WHERE media_library_id = $1 AND id = ANY($2)"#,
            library_id,
            ids
        )
        .fetch_one(&state.db)
        .await?;
        if ours != wanted.len() as i64 {
            return Err(ApiError::NotFound);
        }
    }
    // Locked in the order `albums::choose` and `albums::regroup` lock them,
    // so none waits for another that waits for it.
    let rematched = sqlx::query_scalar!(
        "UPDATE found_albums f
         SET matched_at = NULL, suggestions = NULL, lookup_failed = NULL, updated_at = now()
         FROM (SELECT id FROM found_albums
               WHERE media_library_id = $1 AND state = 'pending'
                 AND ($2::bigint[] IS NULL OR id = ANY($2))
               ORDER BY id FOR NO KEY UPDATE) AS waiting
         WHERE f.id = waiting.id RETURNING f.id",
        library_id,
        ids
    )
    .fetch_all(&state.db)
    .await?;
    for &found_album_id in &rematched {
        state.events.publish(LiveEvent::FoundAlbumChanged {
            found_album_id,
            media_library_id: library_id,
        });
    }
    if !rematched.is_empty() {
        spawn(state, library_id);
    }
    Ok(rematched.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggestion(release_id: Option<i64>, musicbrainz: u128, strength: Strength) -> Suggestion {
        Suggestion {
            source: if release_id.is_some() {
                SuggestionSource::Discurator
            } else {
                SuggestionSource::Musicbrainz
            },
            release_id,
            musicbrainz_id: Some(uuid::Uuid::from_u128(musicbrainz)),
            discogs_id: None,
            title: "Title".to_owned(),
            artist: None,
            track_count: None,
            matched_by: MatchedBy::DiscId,
            strength,
            why: "its rip log's disc ID".to_owned(),
        }
    }

    fn settled(suggestions: Vec<Suggestion>) -> Vec<(Option<i64>, Strength, String)> {
        Found {
            suggestions,
            ..Found::default()
        }
        .settle()
        .into_iter()
        .map(|s| (s.release_id, s.strength, s.why))
        .collect()
    }

    #[test]
    fn a_strong_match_alone_stays_strong() {
        for alone in [
            suggestion(Some(1), 1, Strength::Strong),
            suggestion(None, 1, Strength::Strong),
        ] {
            let found = settled(vec![alone, suggestion(None, 2, Strength::Good)]);
            assert_eq!(found[0].1, Strength::Strong, "{found:?}");
        }
    }

    #[test]
    fn several_strong_matches_are_all_good() {
        // Two Releases here of the log's disc ID.
        let found = settled(vec![
            suggestion(Some(1), 1, Strength::Strong),
            suggestion(Some(2), 2, Strength::Strong),
        ]);
        assert_eq!(
            found,
            [1, 2].map(|id| (
                Some(id),
                Strength::Good,
                "its rip log's disc ID, but 2 releases match as well as each other".to_owned()
            ))
        );
    }

    #[test]
    fn one_only_on_a_source_isnt_strong_beside_a_release_here() {
        // MusicBrainz's one release of the disc ID, and a Release here the
        // names found.
        let found = settled(vec![
            suggestion(None, 1, Strength::Strong),
            suggestion(Some(2), 2, Strength::Weak),
        ]);
        assert_eq!(
            found[0],
            (
                None,
                Strength::Good,
                "its rip log's disc ID, but a Release here may be the same album".to_owned()
            )
        );
    }

    #[test]
    fn titles_agree_folded_and_symbols_as_they_are() {
        assert!(titles_agree("First Light!", "first light"));
        assert!(titles_agree("★", " ★"));
        assert!(!titles_agree("★", "☆"));
        assert!(!titles_agree("", ""));
        let title = Text::new("ケース", [("ja-Latn", "Case")]).unwrap();
        assert!(title_is(&title, Some("case")));
        assert!(!title_is(&title, None));
    }
}
