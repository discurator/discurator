//! A MusicBrainz release as a Release would have it ([`Upstream`]): what
//! creating a Release from MusicBrainz and pulling fields from it store.
//!
//! - **Title**: the release's title is the Original. Each pseudo-release
//!   translating its tracklist (`transl-tracklisting`) gives a Variant of it,
//!   tagged with the pseudo-release's language and script
//!   ([`super::languages::tag`]: `jpn` in `Latn` is `ja-Latn`). A Variant
//!   that is the Original as it is isn't kept.
//! - **Artists**: each entry of the credit is an artist by its MusicBrainz
//!   ID. The Artist's name is the artist's, with a Variant for each primary
//!   `Artist name` alias that has a locale and isn't the name itself
//!   ([`alias_variants`]: `en_PH` is `en-PH`, and a name in Latin letters
//!   in `ja` is `ja-Latn`); its sort name is the artist's. The name as credited is the
//!   credited name, which pulling leaves out when it is the Artist's own
//!   name, and the joining phrase is MusicBrainz's. The credited name takes
//!   a Variant from each pseudo-release's credit (the release's, or the
//!   matched track's for a track's own credit): its entry for the same
//!   artist, matched by MusicBrainz ID (the nth time an artist is credited
//!   to the nth time, when both credit it as often). An entry whose artist
//!   the pseudo-release's credit doesn't name as often is reported, not
//!   guessed, and gets no Variant from it.
//! - **Date**: as MusicBrainz has it, at its precision.
//! - **Labels**: every label and its catalogue number (`label-info`), in
//!   MusicBrainz's order, each pair once. `[no label]` is no label and
//!   `[none]` no catalogue number; a pair with neither is left out.
//! - **Barcode, country**: as given. `XU` (unknown country) is none, `XE`
//!   and `XW` are kept.
//! - **Packaging, Comes with, Release status** ([`crate::packaging`]): its
//!   `packaging` and `status`. **Original date**: the release group's
//!   first release date.
//! - **Genres**: every genre, the most-voted first, the release group's
//!   when the release has none.
//! - **Tracklist**: the media in position order, each with every disc ID
//!   submitted for it, a title only when it has one, and its tracks in
//!   position order with their numbers, titles (or their recordings'),
//!   lengths, and their own credits when they aren't the release's. Track
//!   and Medium titles take Variants from the pseudo-releases too. A Medium
//!   is matched by position. A track is matched by its recording, since a
//!   pseudo-release's tracks are the release's recordings, wherever they
//!   are in its tracklist; one whose recording isn't there, or is there
//!   more than once, by its position, but only when that medium has as many
//!   tracks in both and the pseudo-release's track there isn't another
//!   track's recording. Nothing else is guessed: a warning names the tracks
//!   of either that match none of the other's, and those get no Variant.

use std::collections::{HashMap, HashSet};

use uuid::Uuid;

use super::{languages, model, non_empty, same_credit, tags};
use crate::{
    formats, packaging,
    pull::{
        ArtistLink, UNTITLED, Upstream, UpstreamArtist, UpstreamCredit, UpstreamMedium,
        UpstreamTrack,
    },
    release_types,
    releases::{
        self, NUMBER_MAX_CHARS, PartialDate, ReleaseLabel, TrackMusicBrainzIds, is_disc_id,
    },
    text::{self, Tag, Text},
};

/// MusicBrainz's special label for a release on no label.
const NO_LABEL: &str = "[no label]";
/// MusicBrainz's catalogue number for a release that has none.
const NO_CATALOGUE_NUMBER: &str = "[none]";
/// MusicBrainz's code for an unknown country.
const UNKNOWN_COUNTRY: &str = "XU";
/// The kind of alias that is a name the artist goes by.
const ARTIST_NAME: &str = "Artist name";

/// Where a track is: its medium's position, then its own on the medium.
type Place = (i64, i64);

/// A pseudo-release, with the tag its Variants get.
struct Translation<'a> {
    tag: Tag,
    /// The pseudo-release's MusicBrainz ID, for warnings.
    id: Uuid,
    /// Its artist credit.
    credit: &'a [model::Credit],
    /// Its media by position.
    media: HashMap<i64, &'a model::Medium>,
    /// Its track matching each of the release's that one matches, by the
    /// release's track's place.
    tracks: HashMap<Place, &'a model::Track>,
}

/// The release in Discurator's terms, with Variants from its
/// `pseudo_releases` (the documents of the ones it names, in its order).
pub fn upstream(release: &model::Release, pseudo_releases: &[model::Release]) -> Upstream {
    let mut warnings = Vec::new();
    let translations = translations(release, pseudo_releases, &mut warnings);
    let title = titled(
        release.title.as_deref(),
        translations.iter().map(|(translation, pseudo_release)| {
            (&translation.tag, pseudo_release.title.as_deref())
        }),
    );
    let translations: Vec<Translation<'_>> = translations
        .into_iter()
        .map(|(translation, _)| translation)
        .collect();
    let mut labels: Vec<ReleaseLabel> = Vec::new();
    for info in &release.label_info {
        let entry = ReleaseLabel {
            label: info
                .label
                .as_ref()
                .and_then(|label| non_empty(label.name.clone()))
                .filter(|name| name != NO_LABEL),
            catalogue_number: non_empty(info.catalog_number.clone())
                .filter(|number| !number.eq_ignore_ascii_case(NO_CATALOGUE_NUMBER)),
        };
        if !entry.is_empty() && !labels.contains(&entry) {
            labels.push(entry);
        }
    }
    let country = match non_empty(release.country.clone()) {
        None => None,
        Some(code) if code.eq_ignore_ascii_case(UNKNOWN_COUNTRY) => None,
        Some(code) if code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic()) => {
            Some(code.to_ascii_uppercase())
        }
        Some(code) => {
            warnings.push(format!(
                "MusicBrainz's country {code:?} isn't an ISO 3166 code, so the Release has no \
                 country"
            ));
            None
        }
    };
    let mut unmatched = Unmatched::default();
    let artist_credit = credit(
        &release.artist_credit,
        &translations
            .iter()
            .map(|translation| Some(translation.credit))
            .collect::<Vec<_>>(),
        &translations,
        "the release",
        &mut unmatched,
    );
    let media = media(release, &translations, &mut unmatched);
    warnings.extend(unmatched.warnings(&translations));
    let (packaging, comes_with) = packaging::from_musicbrainz(release.packaging.as_deref());
    let no_genres = Vec::new();
    let group_genres = release
        .release_group
        .as_ref()
        .map_or(&no_genres, |group| &group.genres);
    Upstream {
        title,
        artist_credit,
        date: release
            .date
            .as_deref()
            .and_then(|date| PartialDate::parse(date).ok()),
        labels,
        barcode: non_empty(release.barcode.clone()),
        country,
        genres: releases::genre_list(
            tags(&release.genres, group_genres)
                .into_iter()
                .map(|genre| genre.name),
        ),
        release_type: release.release_group.as_ref().and_then(|group| {
            release_types::from_musicbrainz(group.primary_type.as_deref(), &group.secondary_types)
        }),
        packaging,
        comes_with,
        status: packaging::status_from_musicbrainz(release.status.as_deref()),
        original_date: release
            .release_group
            .as_ref()
            .and_then(|group| group.first_release_date.as_deref())
            .and_then(|date| PartialDate::parse(date).ok()),
        musicbrainz_release_group_id: release.release_group.as_ref().map(|group| group.id),
        media,
        warnings,
    }
}

/// The pseudo-releases that give Variants, each with its tag and its tracks
/// matched to `release`'s: the first of each tag, and only those whose
/// language and script make one.
fn translations<'a>(
    release: &model::Release,
    pseudo_releases: &'a [model::Release],
    warnings: &mut Vec<String>,
) -> Vec<(Translation<'a>, &'a model::Release)> {
    let ours = placed(release);
    let mut translations: Vec<(Translation<'a>, &'a model::Release)> = Vec::new();
    for pseudo_release in pseudo_releases {
        let (language, script) = match &pseudo_release.text_representation {
            Some(representation) => (
                representation.language.as_deref(),
                representation.script.as_deref(),
            ),
            None => (None, None),
        };
        let Some(tag) = languages::tag(language, script) else {
            warnings.push(format!(
                "MusicBrainz pseudo-release {} has no language and script that make a language \
                 tag ({language:?}, {script:?}), so its titles aren't Variants",
                pseudo_release.id
            ));
            continue;
        };
        if let Some((_, first)) = translations
            .iter()
            .find(|(translation, _)| translation.tag == tag)
        {
            warnings.push(format!(
                "MusicBrainz pseudo-releases {} and {} are both {tag}: the first one's titles \
                 are the Variants",
                first.id, pseudo_release.id
            ));
            continue;
        }
        let theirs = placed(pseudo_release);
        let matched = match_tracks(&ours, &theirs);
        if let Some(warning) = matched.warning(pseudo_release.id, &tag) {
            warnings.push(warning);
        }
        translations.push((
            Translation {
                tag,
                id: pseudo_release.id,
                credit: &pseudo_release.artist_credit,
                media: sorted_media(pseudo_release).into_iter().collect(),
                tracks: matched.tracks,
            },
            pseudo_release,
        ));
    }
    translations
}

/// A release's media in position order, each with its position (its place
/// in the list when MusicBrainz gives none).
fn sorted_media(release: &model::Release) -> Vec<(i64, &model::Medium)> {
    let mut media: Vec<&model::Medium> = release.media.iter().collect();
    media.sort_by_key(|medium| medium.position);
    media
        .into_iter()
        .zip(1..)
        .map(|(medium, index)| (medium.position.unwrap_or(index), medium))
        .collect()
}

/// A medium's tracks in position order, each with its position (its place
/// in the list when MusicBrainz gives none).
fn sorted_tracks(medium: &model::Medium) -> Vec<(i64, &model::Track)> {
    let mut tracks: Vec<&model::Track> = medium.tracks.iter().collect();
    tracks.sort_by_key(|track| track.position);
    tracks
        .into_iter()
        .zip(1..)
        .map(|(track, index)| (track.position.unwrap_or(index), track))
        .collect()
}

/// Every track of a release, with its place, in order.
fn placed(release: &model::Release) -> Vec<(Place, &model::Track)> {
    sorted_media(release)
        .into_iter()
        .flat_map(|(medium, tracks)| {
            sorted_tracks(tracks)
                .into_iter()
                .map(move |(position, track)| ((medium, position), track))
        })
        .collect()
}

fn recording(track: &model::Track) -> Option<Uuid> {
    track.recording.as_ref().map(|recording| recording.id)
}

/// How a pseudo-release's tracks match a release's.
struct Matched<'a> {
    /// The pseudo-release's track for each of the release's that has one,
    /// by the release's track's place.
    tracks: HashMap<Place, &'a model::Track>,
    /// The places of the release's tracks that match none, in order.
    ours: Vec<Place>,
    /// The places of the pseudo-release's tracks that match none, in order.
    theirs: Vec<Place>,
}

impl Matched<'_> {
    /// What didn't match, for people.
    fn warning(&self, pseudo_release: Uuid, tag: &Tag) -> Option<String> {
        let list = |places: &[Place]| {
            places
                .iter()
                .map(|(medium, track)| format!("{medium}.{track}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let parts: Vec<String> = [
            (!self.ours.is_empty()).then(|| {
                format!(
                    "the release's tracks {} match none of its tracks, so they have no {tag} \
                     Variants",
                    list(&self.ours)
                )
            }),
            (!self.theirs.is_empty()).then(|| {
                format!(
                    "its tracks {} match none of the release's, so their titles aren't Variants",
                    list(&self.theirs)
                )
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!parts.is_empty()).then(|| {
            format!(
                "MusicBrainz pseudo-release {pseudo_release} ({tag}): {} (tracks are medium.track)",
                parts.join("; ")
            )
        })
    }
}

/// Match a pseudo-release's tracks (`theirs`) to a release's (`ours`), each
/// to at most one. First by recording, which pseudo-releases share with
/// their release: a recording that is on one track of theirs, or on
/// several but one of them in the same place, matches. Again, until no
/// more do, since each match can leave a recording on one track only. Then
/// by place, for a track of ours that is still unmatched, when its medium
/// has as many tracks in both, the track of theirs in that place is still
/// unmatched and isn't one of our recordings, and our track's recording
/// isn't on any track of theirs.
fn match_tracks<'a>(
    ours: &[(Place, &model::Track)],
    theirs: &[(Place, &'a model::Track)],
) -> Matched<'a> {
    let mut by_recording: HashMap<Uuid, Vec<usize>> = HashMap::new();
    for (index, (_, track)) in theirs.iter().enumerate() {
        if let Some(id) = recording(track) {
            by_recording.entry(id).or_default().push(index);
        }
    }
    let mut used = vec![false; theirs.len()];
    let mut matched: HashMap<Place, usize> = HashMap::new();
    loop {
        let mut progress = false;
        for (place, track) in ours {
            if matched.contains_key(place) {
                continue;
            }
            let Some(candidates) = recording(track).and_then(|id| by_recording.get(&id)) else {
                continue;
            };
            let free: Vec<usize> = candidates
                .iter()
                .copied()
                .filter(|&index| !used[index])
                .collect();
            let pick = match free.as_slice() {
                [only] => Some(*only),
                _ => free
                    .iter()
                    .copied()
                    .find(|&index| theirs[index].0 == *place),
            };
            if let Some(index) = pick {
                used[index] = true;
                matched.insert(*place, index);
                progress = true;
            }
        }
        if !progress {
            break;
        }
    }

    let count = |tracks: &[(Place, &model::Track)]| {
        let mut counts: HashMap<i64, usize> = HashMap::new();
        for ((medium, _), _) in tracks {
            *counts.entry(*medium).or_default() += 1;
        }
        counts
    };
    let (our_counts, their_counts) = (count(ours), count(theirs));
    let our_recordings: HashSet<Uuid> = ours
        .iter()
        .filter_map(|(_, track)| recording(track))
        .collect();
    let their_places: HashMap<Place, usize> = theirs
        .iter()
        .enumerate()
        .map(|(index, (place, _))| (*place, index))
        .collect();
    for (place, track) in ours {
        if matched.contains_key(place)
            || our_counts.get(&place.0) != their_counts.get(&place.0)
            || recording(track).is_some_and(|id| by_recording.contains_key(&id))
        {
            continue;
        }
        let Some(&index) = their_places.get(place) else {
            continue;
        };
        if used[index] || recording(theirs[index].1).is_some_and(|id| our_recordings.contains(&id))
        {
            continue;
        }
        used[index] = true;
        matched.insert(*place, index);
    }

    Matched {
        ours: ours
            .iter()
            .map(|(place, _)| *place)
            .filter(|place| !matched.contains_key(place))
            .collect(),
        theirs: theirs
            .iter()
            .zip(&used)
            .filter(|(_, used)| !**used)
            .map(|((place, _), _)| *place)
            .collect(),
        tracks: matched
            .into_iter()
            .map(|(place, index)| (place, theirs[index].1))
            .collect(),
    }
}

/// `original` as a Text (or [`UNTITLED`] when it is blank), with a Variant
/// for each tagged value that isn't blank or the Original as it is.
fn titled<'a>(
    original: Option<&str>,
    variants: impl IntoIterator<Item = (&'a Tag, Option<&'a str>)>,
) -> Text {
    let mut title = crate::pull::text(original.unwrap_or_default());
    for (tag, value) in variants {
        let Some(value) = value.and_then(text::normalise) else {
            continue;
        };
        if value == title.original() || title.variant(tag).is_some() {
            continue;
        }
        if let Ok(variant) = text::Variant::new(tag.clone(), &value) {
            title.set_variant(variant);
        }
    }
    title
}

fn media(
    release: &model::Release,
    translations: &[Translation<'_>],
    unmatched: &mut Unmatched,
) -> Vec<UpstreamMedium> {
    sorted_media(release)
        .into_iter()
        .map(|(position, medium)| {
            let title = non_empty(medium.title.clone()).map(|title| {
                titled(
                    Some(&title),
                    translations.iter().map(|translation| {
                        (
                            &translation.tag,
                            translation
                                .media
                                .get(&position)
                                .and_then(|theirs| theirs.title.as_deref()),
                        )
                    }),
                )
            });
            let mut disc_ids: Vec<String> = medium
                .discs
                .iter()
                .map(|disc| disc.id.trim().to_owned())
                .filter(|id| is_disc_id(id))
                .collect();
            disc_ids.sort();
            disc_ids.dedup();
            let tracks = sorted_tracks(medium)
                .into_iter()
                .map(|(track_position, track)| {
                    let recording = track.recording.as_ref();
                    let own_title = non_empty(track.title.clone()).or_else(|| {
                        recording.and_then(|recording| non_empty(recording.title.clone()))
                    });
                    let title = titled(
                        own_title.as_deref(),
                        translations.iter().map(|translation| {
                            (
                                &translation.tag,
                                translation
                                    .tracks
                                    .get(&(position, track_position))
                                    .and_then(|theirs| theirs.title.as_deref()),
                            )
                        }),
                    );
                    let own_credit = !track.artist_credit.is_empty()
                        && !same_credit(&track.artist_credit, &release.artist_credit);
                    UpstreamTrack {
                        number: non_empty(track.number.clone())
                            .unwrap_or_else(|| track_position.to_string())
                            .chars()
                            .take(NUMBER_MAX_CHARS)
                            .collect(),
                        title,
                        length_ms: track
                            .length
                            .or_else(|| recording.and_then(|recording| recording.length))
                            .filter(|length| (0..=i64::from(i32::MAX)).contains(length)),
                        artist_credit: own_credit.then(|| {
                            // Each pseudo-release's track matching this one
                            // gives its credit's names, if it has its own.
                            let theirs: Vec<Option<&[model::Credit]>> = translations
                                .iter()
                                .map(|translation| {
                                    translation
                                        .tracks
                                        .get(&(position, track_position))
                                        .map(|theirs| theirs.artist_credit.as_slice())
                                        .filter(|credit| !credit.is_empty())
                                })
                                .collect();
                            credit(
                                &track.artist_credit,
                                &theirs,
                                translations,
                                &format!("track {position}.{track_position}"),
                                unmatched,
                            )
                        }),
                        // The release's own, never a pseudo-release's.
                        musicbrainz: Some(TrackMusicBrainzIds {
                            recording_id: recording.map(|recording| recording.id),
                            track_id: track.id,
                        }),
                        // Its recording's, each once, those that are ISRCs.
                        isrcs: Some(recording.map_or_else(Vec::new, |recording| {
                            let mut isrcs: Vec<String> = Vec::new();
                            for code in recording.isrcs.iter().filter_map(|i| releases::isrc(i)) {
                                if !isrcs.contains(&code) {
                                    isrcs.push(code);
                                }
                            }
                            isrcs
                        })),
                    }
                })
                .collect();
            UpstreamMedium {
                title,
                format: formats::from_musicbrainz(medium.format.as_deref()),
                disc_ids,
                tracks,
            }
        })
        .collect()
}

/// A MusicBrainz artist credit as the source's credit, its credited names
/// with a Variant from each translation's credit in `theirs` (one per
/// translation, `None` where it has none for this credit). An entry a
/// translation's credit doesn't name as often goes into `unmatched`, under
/// `place`.
fn credit(
    entries: &[model::Credit],
    theirs: &[Option<&[model::Credit]>],
    translations: &[Translation<'_>],
    place: &str,
    unmatched: &mut Unmatched,
) -> Vec<UpstreamCredit> {
    let ids: Vec<Option<Uuid>> = entries.iter().map(credited_artist).collect();
    // For each translation, the entry of its credit for each of ours.
    let pairs: Vec<Option<Vec<Option<usize>>>> = theirs
        .iter()
        .map(|credit| {
            credit.map(|credit| {
                let their_ids: Vec<Option<Uuid>> = credit.iter().map(credited_artist).collect();
                crate::pull::pair_by_artist(&ids, &their_ids)
            })
        })
        .collect();
    entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let credited = non_empty(entry.name.clone());
            let artist = match &entry.artist {
                Some(artist) => UpstreamArtist {
                    link: Some(ArtistLink::MusicBrainz(artist.id)),
                    name: name(artist, credited.as_deref()),
                    sort_name: non_empty(artist.sort_name.clone()),
                },
                // An entry without an artist: the name it is credited as.
                None => UpstreamArtist {
                    link: None,
                    name: crate::pull::text(credited.as_deref().unwrap_or(UNTITLED)),
                    sort_name: None,
                },
            };
            let mut variants = Vec::new();
            if ids[index].is_some() {
                for (t, (credit, pairs)) in theirs.iter().zip(&pairs).enumerate() {
                    let (Some(credit), Some(pairs)) = (credit, pairs) else {
                        continue;
                    };
                    match pairs[index] {
                        Some(theirs) => {
                            variants.push((&translations[t].tag, credit[theirs].name.as_deref()))
                        }
                        None => unmatched.add(
                            t,
                            format!("{} ({place})", credited.as_deref().unwrap_or(UNTITLED)),
                        ),
                    }
                }
            }
            UpstreamCredit {
                // Pulling drops it when it is the Artist's own name, which
                // may not be MusicBrainz's.
                credited_name: credited
                    .as_deref()
                    .map(|credited| titled(Some(credited), variants)),
                artist,
                join_phrase: entry.joinphrase.clone().unwrap_or_default(),
            }
        })
        .collect()
}

fn credited_artist(entry: &model::Credit) -> Option<Uuid> {
    entry.artist.as_ref().map(|artist| artist.id)
}

/// The credited names that got no Variant from a pseudo-release, because
/// its credit doesn't name their artist as often: by translation, for one
/// warning each.
#[derive(Default)]
struct Unmatched(Vec<(usize, String)>);

impl Unmatched {
    fn add(&mut self, translation: usize, name: String) {
        self.0.push((translation, name));
    }

    fn warnings(self, translations: &[Translation<'_>]) -> Vec<String> {
        let mut warnings = Vec::new();
        for (index, translation) in translations.iter().enumerate() {
            let names: Vec<&str> = self
                .0
                .iter()
                .filter(|(t, _)| *t == index)
                .map(|(_, name)| name.as_str())
                .collect();
            if !names.is_empty() {
                warnings.push(format!(
                    "MusicBrainz pseudo-release {} ({}): its artist credits don't credit the \
                     artists of {}, so those credited names get no Variant from it",
                    translation.id,
                    translation.tag,
                    names.join(", ")
                ));
            }
        }
        warnings
    }
}

/// An artist's name, with a Variant for each primary alias in a locale
/// ([`alias_variants`]).
fn name(artist: &model::Artist, credited: Option<&str>) -> Text {
    let original = non_empty(artist.name.clone());
    let aliases: Vec<AliasVariant> = alias_variants(artist)
        .into_iter()
        .filter(|alias| alias.primary)
        .collect();
    titled(
        original.as_deref().or(credited),
        aliases
            .iter()
            .map(|alias| (&alias.tag, Some(alias.value.as_str()))),
    )
}

/// A name MusicBrainz has for an artist in a locale, as a Variant of the
/// Artist's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasVariant {
    pub tag: Tag,
    pub value: String,
    /// Whether it is the artist's primary name in its locale.
    pub primary: bool,
}

/// The artist's aliases that can be Variants of its name, one per tag,
/// sorted by tag: those that are names the artist goes by (type `Artist
/// name`, or none), not legal names or search hints, and have a locale.
/// The tag is the locale's, with `Latn` when a name in Latin letters is in
/// the locale of a language written otherwise
/// ([`languages::alias_tag`]: `Utada Hikaru` in `ja` is `ja-Latn`). Of
/// several with one tag, the primary one is taken, or else the first.
pub fn alias_variants(artist: &model::Artist) -> Vec<AliasVariant> {
    let mut variants: Vec<AliasVariant> = Vec::new();
    for alias in &artist.aliases {
        if !matches!(alias.kind.as_deref(), None | Some(ARTIST_NAME)) {
            continue;
        }
        let (Some(locale), Some(value)) = (
            alias.locale.as_deref(),
            alias.name.as_deref().and_then(text::normalise),
        ) else {
            continue;
        };
        let Some(tag) = languages::alias_tag(locale, &value) else {
            continue;
        };
        let primary = alias.primary == Some(true);
        match variants.iter_mut().find(|variant| variant.tag == tag) {
            Some(taken) if primary && !taken.primary => {
                *taken = AliasVariant {
                    tag,
                    value,
                    primary,
                };
            }
            Some(_) => {}
            None => variants.push(AliasVariant {
                tag,
                value,
                primary,
            }),
        }
    }
    variants.sort_by(|a, b| a.tag.cmp(&b.tag));
    variants
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn release(value: serde_json::Value) -> model::Release {
        serde_json::from_value(value).unwrap()
    }

    fn variants(text: &Text) -> Vec<(String, String)> {
        text.variants()
            .map(|variant| (variant.tag().to_string(), variant.value().to_owned()))
            .collect()
    }

    fn medium(titles: &[&str]) -> serde_json::Value {
        json!({
            "position": 1,
            "tracks": titles.iter().zip(1..).map(|(title, position)| json!({
                "position": position, "number": position.to_string(), "title": title,
            })).collect::<Vec<_>>(),
        })
    }

    #[test]
    fn pseudo_releases_give_variants_by_position() {
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [medium(&["あなた", "Play A Love Song"])],
        }));
        let latin = release(json!({
            "id": "31cfb8aa-35d7-4d77-ab00-40ea803ae184",
            "title": "Hatsukoi",
            "text-representation": {"language": "jpn", "script": "Latn"},
            "media": [medium(&["Anata", "Play A Love Song"])],
        }));
        let english = release(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "title": "First Love",
            "text-representation": {"language": "eng", "script": "Latn"},
            "media": [medium(&["You", "Play A Love Song"])],
        }));
        let upstream = upstream(&original, &[latin, english]);
        assert_eq!(upstream.warnings, Vec::<String>::new());
        assert_eq!(upstream.title.original(), "初恋");
        assert_eq!(
            variants(&upstream.title),
            [
                ("en".to_owned(), "First Love".to_owned()),
                ("ja-Latn".to_owned(), "Hatsukoi".to_owned()),
            ]
        );
        let tracks = &upstream.media[0].tracks;
        assert_eq!(variants(&tracks[0].title).len(), 2);
        // The same as the Original: no Variant.
        assert_eq!(variants(&tracks[1].title), []);
    }

    #[test]
    fn a_pseudo_release_that_doesnt_line_up_gives_no_track_variants() {
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [medium(&["あなた", "誓い"])],
        }));
        let short = release(json!({
            "id": "31cfb8aa-35d7-4d77-ab00-40ea803ae184",
            "title": "Hatsukoi",
            "text-representation": {"language": "jpn", "script": "Latn"},
            "media": [medium(&["Anata"])],
        }));
        let untagged = release(json!({
            "id": "00000000-0000-0000-0000-000000000001",
            "title": "?",
            "media": [medium(&["?", "?"])],
        }));
        let upstream = upstream(&original, &[short, untagged]);
        assert_eq!(upstream.warnings.len(), 2, "{:?}", upstream.warnings);
        // The release title still has its Variant.
        assert_eq!(variants(&upstream.title).len(), 1);
        assert!(
            upstream.media[0]
                .tracks
                .iter()
                .all(|track| track.title.variants().len() == 0)
        );
    }

    /// A medium at `position` of `(title, recording)` tracks, recordings
    /// numbered: `Some(7)` is `00000000-0000-0000-0000-000000000007`.
    fn recorded(position: i64, tracks: &[(&str, Option<u32>)]) -> serde_json::Value {
        json!({
            "position": position,
            "tracks": tracks.iter().zip(1..).map(|((title, recording), number)| json!({
                "position": number,
                "number": number.to_string(),
                "title": title,
                "recording": recording.map(|id| json!({
                    "id": format!("00000000-0000-0000-0000-{id:012}"),
                    "title": title,
                })),
            })).collect::<Vec<_>>(),
        })
    }

    fn romanised(media: Vec<serde_json::Value>) -> model::Release {
        release(json!({
            "id": "31cfb8aa-35d7-4d77-ab00-40ea803ae184",
            "title": "Hatsukoi",
            "text-representation": {"language": "jpn", "script": "Latn"},
            "media": media,
        }))
    }

    fn track_variants(upstream: &Upstream) -> Vec<Vec<Vec<(String, String)>>> {
        upstream
            .media
            .iter()
            .map(|medium| {
                medium
                    .tracks
                    .iter()
                    .map(|track| variants(&track.title))
                    .collect()
            })
            .collect()
    }

    fn latin(value: &str) -> Vec<(String, String)> {
        vec![("ja-Latn".to_owned(), value.to_owned())]
    }

    #[test]
    fn tracks_are_matched_by_recording_wherever_they_are() {
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [
                recorded(1, &[("あなた", Some(1)), ("初恋", Some(2)), ("誓い", Some(3))]),
                recorded(2, &[("嵐の女神", Some(4))]),
            ],
        }));
        // One medium, in another order, with a bonus track and without
        // 誓い.
        let pseudo = romanised(vec![recorded(
            1,
            &[
                ("Arashi no Megami", Some(4)),
                ("Hatsukoi", Some(2)),
                ("Bonus", Some(9)),
                ("Anata", Some(1)),
            ],
        )]);
        let upstream = upstream(&original, &[pseudo]);
        assert_eq!(
            track_variants(&upstream),
            [
                vec![latin("Anata"), latin("Hatsukoi"), vec![]],
                vec![latin("Arashi no Megami")],
            ]
        );
        assert_eq!(
            upstream.warnings,
            [
                "MusicBrainz pseudo-release 31cfb8aa-35d7-4d77-ab00-40ea803ae184 (ja-Latn): the \
                 release's tracks 1.3 match none of its tracks, so they have no ja-Latn \
                 Variants; its tracks 1.3 match none of the release's, so their titles aren't \
                 Variants (tracks are medium.track)"
            ]
        );
    }

    #[test]
    fn a_recording_on_several_tracks_is_matched_by_place() {
        // The same recording twice, as on a release with a bonus disc.
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [
                recorded(1, &[("あなた", Some(1)), ("初恋", Some(2))]),
                recorded(2, &[("初恋", Some(2))]),
            ],
        }));
        let pseudo = romanised(vec![
            recorded(1, &[("Anata", Some(1)), ("Hatsukoi", Some(2))]),
            recorded(2, &[("Hatsukoi (again)", Some(2))]),
        ]);
        let upstream = upstream(&original, &[pseudo]);
        assert_eq!(upstream.warnings, Vec::<String>::new());
        assert_eq!(
            track_variants(&upstream),
            [
                vec![latin("Anata"), latin("Hatsukoi")],
                vec![latin("Hatsukoi (again)")],
            ]
        );
    }

    #[test]
    fn tracks_without_a_shared_recording_are_matched_by_place_only_when_the_media_line_up() {
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [
                recorded(1, &[("あなた", Some(1)), ("初恋", None)]),
                recorded(2, &[("嵐の女神", None), ("誓い", None)]),
            ],
        }));
        let pseudo = romanised(vec![
            // Its own recording for track 2, which is in the same place on a
            // medium as long.
            recorded(1, &[("Anata", Some(1)), ("Hatsukoi", Some(8))]),
            // A medium a track shorter: nothing on it lines up.
            recorded(2, &[("Arashi no Megami", None)]),
        ]);
        let upstream = upstream(&original, &[pseudo]);
        assert_eq!(
            track_variants(&upstream),
            [
                vec![latin("Anata"), latin("Hatsukoi")],
                vec![vec![], vec![]]
            ]
        );
        let [warning] = upstream.warnings.as_slice() else {
            panic!("{:?}", upstream.warnings);
        };
        assert!(
            warning.contains("the release's tracks 2.1, 2.2 match none")
                && warning.contains("its tracks 2.1 match none"),
            "{warning}"
        );
    }

    #[test]
    fn a_place_another_track_matched_isnt_guessed_at() {
        // The pseudo-release swapped two tracks, and the release lost one's
        // recording: 初恋 is found by its recording, in あなた's place, so
        // あなた has no match, and Anata is left over.
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [recorded(1, &[("あなた", None), ("初恋", Some(2))])],
        }));
        let pseudo = romanised(vec![recorded(
            1,
            &[("Hatsukoi", Some(2)), ("Anata", Some(1))],
        )]);
        let swapped = upstream(&original, &[pseudo]);
        assert_eq!(track_variants(&swapped), [vec![vec![], latin("Hatsukoi")]]);
        let [warning] = swapped.warnings.as_slice() else {
            panic!("{:?}", swapped.warnings);
        };
        assert!(
            warning.contains("tracks 1.1 match none of its")
                && warning.contains("its tracks 1.2 match none"),
            "{warning}"
        );

        // Nor is a track of theirs that is a recording of ours taken for
        // another track in its place.
        let original = release(json!({
            "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
            "title": "初恋",
            "media": [recorded(1, &[("あなた", None), ("初恋", Some(2)), ("誓い", Some(3))])],
        }));
        let pseudo = romanised(vec![recorded(
            1,
            &[("Chikai", Some(3)), ("Hatsukoi", Some(2)), ("Anata", None)],
        )]);
        let upstream = upstream(&original, &[pseudo]);
        assert_eq!(
            track_variants(&upstream),
            [vec![vec![], latin("Hatsukoi"), latin("Chikai")]]
        );
        assert_eq!(upstream.warnings.len(), 1, "{:?}", upstream.warnings);
    }

    fn artist(aliases: serde_json::Value) -> model::Artist {
        serde_json::from_value(json!({
            "id": "b539e453-c4fe-47e3-8a07-8517eac74429",
            "name": "宇多田ヒカル",
            "aliases": aliases,
        }))
        .unwrap()
    }

    fn alias(
        locale: Option<&str>,
        name: &str,
        kind: Option<&str>,
        primary: bool,
    ) -> serde_json::Value {
        json!({"locale": locale, "name": name, "type": kind, "primary": primary})
    }

    #[test]
    fn aliases_with_a_locale_are_variants_one_per_tag() {
        let artist = artist(json!([
            alias(Some("en"), "Cubic U", Some("Artist name"), false),
            alias(None, "Cubic U (Utada Hikaru)", Some("Search hint"), false),
            alias(Some("en"), "Hikaru Utada", Some("Artist name"), true),
            alias(Some("en"), "Hikaru Utada", Some("Legal name"), false),
            alias(Some("ja"), "宇多田ヒカル", Some("Artist name"), true),
            alias(Some("ja"), "Utada Hikaru", None, false),
            alias(Some("ko"), "우타다히카루", Some("Artist name"), false),
            alias(Some("zh_Hans"), " 宇多田光 ", Some("Artist name"), true),
            alias(Some("ja"), "宇多田光", Some("Legal name"), false),
            alias(Some("xx_not_a_locale"), "?", Some("Artist name"), true),
        ]));
        let found: Vec<(String, String, bool)> = alias_variants(&artist)
            .into_iter()
            .map(|alias| (alias.tag.to_string(), alias.value, alias.primary))
            .collect();
        assert_eq!(
            found,
            [
                // The primary one, though another came first.
                ("en".to_owned(), "Hikaru Utada".to_owned(), true),
                ("ja".to_owned(), "宇多田ヒカル".to_owned(), true),
                // In Latin letters, in the ja locale.
                ("ja-Latn".to_owned(), "Utada Hikaru".to_owned(), false),
                ("ko".to_owned(), "우타다히카루".to_owned(), false),
                ("zh-Hans".to_owned(), "宇多田光".to_owned(), true),
            ]
        );
        // A new Artist takes the primary ones that aren't its name.
        let name = name(&artist, None);
        assert_eq!(
            variants(&name),
            [
                ("en".to_owned(), "Hikaru Utada".to_owned()),
                ("zh-Hans".to_owned(), "宇多田光".to_owned()),
            ]
        );
    }

    #[test]
    fn special_values_are_none() {
        let upstream = upstream(
            &release(json!({
                "id": "1d231286-61e1-45b4-8d83-a83638088cb4",
                "title": " ",
                "country": "XU",
                "barcode": "",
                "date": "",
                "label-info": [{
                    "label": {"id": "157afde4-4190-4a0a-a8ed-b2b5ef5fb3a2", "name": "[no label]"},
                    "catalog-number": "[none]",
                }],
                "artist-credit": [
                    {"name": "Someone", "joinphrase": " & ", "artist": null},
                    {"name": "Utada Hikaru", "joinphrase": "", "artist": {
                        "id": "b539e453-c4fe-47e3-8a07-8517eac74429",
                        "name": "宇多田ヒカル",
                        "sort-name": "Utada, Hikaru",
                    }},
                ],
                "media": [{"position": 1, "title": "", "discs": [{"id": "not a disc id"}], "tracks": [
                    {"position": 1, "number": "", "title": "", "length": -5,
                     "recording": {"id": "00000000-0000-0000-0000-000000000002", "title": "Recorded"}},
                ]}],
            })),
            &[],
        );
        assert_eq!(upstream.title.original(), UNTITLED);
        assert_eq!(upstream.country, None);
        assert_eq!(upstream.barcode, None);
        assert_eq!(upstream.date, None);
        assert_eq!(upstream.labels, []);
        let [someone, utada] = upstream.artist_credit.as_slice() else {
            panic!("{:?}", upstream.artist_credit);
        };
        assert_eq!(someone.artist.link, None);
        assert_eq!(someone.artist.name.original(), "Someone");
        assert_eq!(
            someone.credited_name.as_ref().map(Text::original),
            Some("Someone")
        );
        assert_eq!(someone.join_phrase, " & ");
        assert_eq!(
            utada.credited_name.as_ref().map(Text::original),
            Some("Utada Hikaru")
        );
        let medium = &upstream.media[0];
        assert_eq!(medium.title, None);
        assert_eq!(medium.disc_ids, Vec::<String>::new());
        assert_eq!(medium.tracks[0].number, "1");
        assert_eq!(medium.tracks[0].title.original(), "Recorded");
        assert_eq!(medium.tracks[0].length_ms, None);
    }
}
