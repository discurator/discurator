//! A Discogs release as a Release would have it ([`Upstream`]): what
//! creating a Release from Discogs and pulling fields from it store.
//!
//! - **Title**: as Discogs has it, the Original. Discogs has no Variants;
//!   a title such as `The Wall = ザ・ウォール` stays whole.
//! - **Artists**: each entry of Discogs' credit is an artist by its Discogs
//!   id, named without the ` (2)` Discogs adds to tell artists of one name
//!   apart. Its `anv` (the name as credited) is the credited name, and its
//!   `join` the joining phrase, spaced as Discogs prints it ([`join_phrase`]).
//! - **Tracklist**: Discogs has one flat list; [`media`] splits it.
//!   Headings are left out (they stay in the snapshot), an index track's
//!   sub-tracks are tracks titled `<index title>: <sub-track title>`, and a
//!   track's own sub-tracks (parts of one track, `3a` `3b`) stay one track.
//! - **Date**: `released`, without the `-00` Discogs writes for an unknown
//!   month or day, or else `year`.
//! - **Labels**: every label and its catalogue number, in Discogs' order,
//!   each pair once, the label without its ` (2)`. `Not On Label` is no
//!   label and `none` no catalogue number; a pair with neither is left out.
//! - **Original date**: the year of its master, a related snapshot
//!   (#860); none without one.
//! - **Packaging, Comes with, Release status**: by keyword, never guessed
//!   ([`crate::packaging`]).
//! - **Genres**: every genre, then every style ("Rock, Prog Rock, Art
//!   Rock"), each once.
//! - **Barcode**: the first `Barcode` identifier, without spaces or dashes.
//! - **Country**: Discogs' name as an ISO 3166-1 alpha-2 code
//!   ([`super::countries`]), `XE` for Europe and `XW` for Worldwide. A name
//!   without one (`UK & Europe`, `Benelux`) is none, with a warning.

use std::collections::HashMap;

use super::{countries, model};
use crate::{
    formats::{self, DISCOGS_NOT_MEDIA as NOT_MEDIA, Format},
    packaging,
    pull::{
        ArtistLink, UNTITLED, Upstream, UpstreamArtist, UpstreamCredit, UpstreamMedium,
        UpstreamTrack, text,
    },
    release_types,
    releases::{self, MEDIA_MAX, NUMBER_MAX_CHARS, PartialDate, ReleaseLabel},
    text::Text,
};

/// The release in Discurator's terms.
pub fn upstream(release: &model::Release, master: Option<&model::Master>) -> Upstream {
    let mut warnings = Vec::new();
    let artist_credit = credit(&release.artists);
    let mut labels: Vec<ReleaseLabel> = Vec::new();
    for label in &release.labels {
        let entry = ReleaseLabel {
            label: Some(strip_number(&label.name))
                .filter(|name| !name.is_empty() && !name.starts_with("Not On Label"))
                .map(str::to_owned),
            catalogue_number: non_empty(&label.catno)
                .filter(|number| !number.eq_ignore_ascii_case("none"))
                .map(str::to_owned),
        };
        if !entry.is_empty() && !labels.contains(&entry) {
            labels.push(entry);
        }
    }
    let country = match release.country.trim() {
        "" => None,
        name => {
            let code = countries::code(name);
            if code.is_none() {
                warnings.push(format!(
                    "Discogs' country {name:?} has no ISO 3166 code, so the Release has no country"
                ));
            }
            code.map(str::to_owned)
        }
    };
    let media = media(release, &mut warnings);
    let (packaging, comes_with) = packaging::from_discogs(release);
    Upstream {
        title: text(non_empty(&release.title).unwrap_or(UNTITLED)),
        artist_credit,
        date: date(release, &mut warnings),
        labels,
        barcode: release
            .identifiers
            .iter()
            .filter(|identifier| identifier.kind == "Barcode")
            .map(|identifier| {
                identifier
                    .value
                    .chars()
                    .filter(|c| !c.is_whitespace() && *c != '-')
                    .collect::<String>()
            })
            .find(|barcode| !barcode.is_empty()),
        country,
        genres: releases::genre_list(
            release
                .genres
                .iter()
                .chain(&release.styles)
                .filter_map(|genre| non_empty(genre))
                .map(str::to_owned),
        ),
        release_type: release_types::from_discogs(&release.formats),
        packaging,
        comes_with,
        status: packaging::status_from_discogs(release),
        // Its master's year (#860), a year only.
        original_date: master
            .and_then(|master| master.year)
            .filter(|year| (1..=9999).contains(year))
            .and_then(|year| PartialDate::parse(&format!("{year:04}")).ok()),
        musicbrainz_release_group_id: None,
        media,
        warnings,
    }
}

fn non_empty(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

/// A name without the ` (2)` Discogs adds after one that another artist
/// (or label) already has.
pub fn strip_number(name: &str) -> &str {
    let name = name.trim();
    if let Some(open) = name.strip_suffix(')').and_then(|rest| rest.rfind(" (")) {
        let number = &name[open + 2..name.len() - 1];
        if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) {
            return name[..open].trim_end();
        }
    }
    name
}

/// How a Discogs `join` reads between two names: `,` as `, `, anything
/// else with a space either side (` & `, ` Feat. `, ` = `). Nothing after
/// the last name, and `, ` between two names Discogs left unjoined.
pub fn join_phrase(join: &str, last: bool) -> String {
    match join.trim() {
        _ if last => String::new(),
        "" | "," => ", ".to_owned(),
        join => format!(" {join} "),
    }
}

/// A Discogs credit, in order.
pub fn credit(artists: &[model::Artist]) -> Vec<UpstreamCredit> {
    artists
        .iter()
        .enumerate()
        .map(|(i, artist)| {
            let name = strip_number(&artist.name);
            UpstreamCredit {
                artist: UpstreamArtist {
                    link: artist.id.map(ArtistLink::Discogs),
                    name: text(name),
                    sort_name: None,
                },
                credited_name: non_empty(&artist.anv)
                    .filter(|anv| *anv != name)
                    .and_then(|anv| Text::original_only(anv).ok()),
                join_phrase: join_phrase(&artist.join, i + 1 == artists.len()),
            }
        })
        .collect()
}

/// Whether two Discogs credits name the same artists the same way.
fn same_credit(a: &[model::Artist], b: &[model::Artist]) -> bool {
    let key = |artist: &model::Artist| (artist.id, artist.name.clone(), artist.anv.clone());
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| key(a) == key(b))
}

/// `m:ss` or `h:mm:ss` in milliseconds; `None` for anything else.
pub fn duration(value: &str) -> Option<i64> {
    let parts: Vec<&str> = value.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return None;
    }
    let mut seconds: i64 = 0;
    for (i, part) in parts.iter().enumerate() {
        if part.is_empty() || part.len() > 4 || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        let value: i64 = part.parse().ok()?;
        // Minutes and seconds after the first part are below 60.
        if i > 0 && value >= 60 {
            return None;
        }
        seconds = seconds * 60 + value;
    }
    let ms = seconds * 1000;
    (ms <= i64::from(i32::MAX)).then_some(ms)
}

/// `released` (`YYYY-MM-DD`, `00` for unknown parts) at the precision
/// known, or else `year`.
fn date(release: &model::Release, warnings: &mut Vec<String>) -> Option<PartialDate> {
    let released = release.released.trim();
    if !released.is_empty() {
        let mut parts: Vec<&str> = released.split('-').collect();
        while parts.len() > 1
            && parts
                .last()
                .is_some_and(|part| part.bytes().all(|b| b == b'0'))
        {
            parts.pop();
        }
        match PartialDate::parse(&parts.join("-")) {
            Ok(date) => return Some(date),
            Err(_) if release.year.is_none() => {
                warnings.push(format!("Discogs' release date {released:?} isn't a date"));
            }
            Err(_) => {}
        }
    }
    release
        .year
        .and_then(|year| PartialDate::parse(&format!("{year:04}")).ok())
}

/// Where a position puts a track.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// `1-1`, `CD2-3`, `2.05`, `DVD-1`: a medium named by an optional
    /// prefix and number, and the track's number on it.
    Disc {
        prefix: String,
        disc: u32,
        number: String,
    },
    /// `A1`, `B`, `AA`, `C3b`: a side of a record or tape. Two sides make a
    /// medium (A and B the first, C and D the second).
    Side { side: u32, number: String },
    /// `7`, `12a`: a single medium's numbering.
    Plain(String),
    /// No position.
    Empty,
    /// Anything else, kept as the number.
    Other(String),
}

/// What a medium is known by while splitting a tracklist.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum MediumKey {
    Disc(String, u32),
    Side(u32),
    Plain,
}

fn place(position: &str) -> Place {
    let position = position.trim();
    if position.is_empty() {
        return Place::Empty;
    }
    // A prefix of letters, a medium number, a separator and the rest.
    if let Some(at) = position.find(['-', '.', '–', ':']) {
        let (head, rest) = (&position[..at], &position[at..]);
        let number = rest.chars().skip(1).collect::<String>();
        let letters = head.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = &head[letters.len()..];
        let well_formed = !number.trim().is_empty()
            && !head.is_empty()
            && letters.chars().all(|c| c.is_ascii_alphabetic());
        if well_formed {
            let disc = if digits.is_empty() {
                Some(1)
            } else {
                digits.parse().ok()
            };
            if let Some(disc) = disc {
                return Place::Disc {
                    prefix: letters.to_ascii_uppercase(),
                    disc,
                    number: number.trim().to_owned(),
                };
            }
        }
        return Place::Other(position.to_owned());
    }
    let (letters, rest) = position.split_at(
        position
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(position.len()),
    );
    if letters.is_empty() {
        // `7`, `12a`.
        let digits = rest.trim_end_matches(|c: char| c.is_ascii_lowercase());
        if !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Place::Plain(position.to_owned());
        }
        return Place::Other(position.to_owned());
    }
    // One side letter, or the same one twice (a double A-side), then a
    // number and maybe a part letter.
    let mut chars = letters.chars();
    let first = chars.next().expect("not empty").to_ascii_uppercase();
    let one_side = chars.all(|c| c.to_ascii_uppercase() == first) && letters.len() <= 2;
    let digits = rest.trim_end_matches(|c: char| c.is_ascii_lowercase());
    let numbered =
        digits.bytes().all(|byte| byte.is_ascii_digit()) && (rest.is_empty() || !digits.is_empty());
    if one_side && numbered {
        return Place::Side {
            side: u32::from(first) - u32::from('A'),
            number: position.to_owned(),
        };
    }
    Place::Other(position.to_owned())
}

/// `number` cut to what a Track number holds.
fn number(value: &str) -> String {
    value.chars().take(NUMBER_MAX_CHARS).collect()
}

/// One entry to place: a track, or an index track's sub-track.
struct Entry<'a> {
    track: &'a model::Track,
    /// The index track's title, for a sub-track.
    index: Option<&'a str>,
}

/// The tracklist split into media, in the order Discogs lists them.
fn media(release: &model::Release, warnings: &mut Vec<String>) -> Vec<UpstreamMedium> {
    let mut entries = Vec::new();
    for track in &release.tracklist {
        match track.kind.as_str() {
            "heading" => {}
            "index" if !track.sub_tracks.is_empty() => {
                entries.extend(track.sub_tracks.iter().map(|sub_track| Entry {
                    track: sub_track,
                    index: non_empty(&track.title),
                }));
            }
            _ => entries.push(Entry { track, index: None }),
        }
    }

    let mut keys: Vec<MediumKey> = Vec::new();
    let mut tracks: HashMap<MediumKey, Vec<UpstreamTrack>> = HashMap::new();
    let mut unplaced = Vec::new();
    for entry in entries {
        let place = place(&entry.track.position);
        let current = keys.last().cloned().unwrap_or(MediumKey::Plain);
        let (key, printed) = match place {
            Place::Disc {
                prefix,
                disc,
                number,
            } => (MediumKey::Disc(prefix, disc), Some(number)),
            Place::Side { side, number } => (MediumKey::Side(side / 2), Some(number)),
            Place::Plain(number) => (MediumKey::Plain, Some(number)),
            Place::Empty => (current, None),
            Place::Other(number) => {
                unplaced.push(number.clone());
                (current, Some(number))
            }
        };
        if !keys.contains(&key) {
            keys.push(key.clone());
        }
        let medium = tracks.entry(key).or_default();
        let title = non_empty(&entry.track.title).unwrap_or(UNTITLED);
        let title = match entry.index {
            Some(index) => format!("{index}: {title}"),
            None => title.to_owned(),
        };
        let own_credit =
            !entry.track.artists.is_empty() && !same_credit(&entry.track.artists, &release.artists);
        medium.push(UpstreamTrack {
            number: number(&printed.unwrap_or_else(|| (medium.len() + 1).to_string())),
            title: text(&title),
            length_ms: duration(&entry.track.duration),
            artist_credit: own_credit.then(|| credit(&entry.track.artists)),
            musicbrainz: None,
            // Discogs gives ISRCs only now and then, with no track.
            isrcs: None,
        });
    }
    if !unplaced.is_empty() {
        warnings.push(format!(
            "Discogs' positions {} don't say which medium they are on, so they are on the one \
             before them",
            unplaced.join(", ")
        ));
    }
    let listed: i64 = release
        .formats
        .iter()
        .filter(|format| !NOT_MEDIA.contains(&format.name.as_str()))
        .filter_map(|format| format.qty)
        .sum();
    if listed > 1 && keys.len() == 1 {
        warnings.push(format!(
            "Discogs lists {listed} media, but its positions don't say which tracks are on which, \
             so they are all on Medium 1"
        ));
    }
    let formats = media_formats(release, keys.len(), warnings);
    keys.into_iter()
        .zip(formats)
        .map(|(key, format)| UpstreamMedium {
            title: None,
            format,
            disc_ids: Vec::new(),
            tracks: tracks.remove(&key).unwrap_or_default(),
        })
        .collect()
}

/// The Formats of an item of these Discogs formats, by name and
/// descriptions, each once: what its media would be, as [`media_formats`]
/// has it. Other when none is named.
pub fn listed_formats<'a>(listed: impl Iterator<Item = (&'a str, &'a [String])>) -> Vec<Format> {
    let mut found = Vec::new();
    for (name, descriptions) in listed.filter(|(name, _)| !NOT_MEDIA.contains(name)) {
        let format = formats::from_discogs(name, descriptions);
        if !found.contains(&format) {
            found.push(format);
        }
    }
    if found.is_empty() {
        found.push(Format::Other);
    }
    found
}

/// The Format of each of `count` media, in order: Discogs' formats, each
/// repeated by its quantity (`2 × CD, 1 × DVD` is CD, CD, DVD), leaving out
/// the packaging (`Box Set`). When they aren't as many as the media, and
/// all are one Format, every medium is of it; otherwise the media beyond
/// them are Other, with a warning.
fn media_formats(
    release: &model::Release,
    count: usize,
    warnings: &mut Vec<String>,
) -> Vec<Format> {
    let listed: Vec<Format> = release
        .formats
        .iter()
        .filter(|format| !NOT_MEDIA.contains(&format.name.as_str()))
        .flat_map(|format| {
            let quantity = format.qty.unwrap_or(1).clamp(1, MEDIA_MAX as i64);
            let ours = formats::from_discogs(&format.name, &format.descriptions);
            std::iter::repeat_n(ours, usize::try_from(quantity).unwrap_or(1))
        })
        .collect();
    if listed.len() == count {
        return listed;
    }
    if let Some(&first) = listed.first()
        && listed.iter().all(|&format| format == first)
    {
        return vec![first; count];
    }
    if !listed.is_empty() {
        warnings.push(format!(
            "Discogs lists {} media of different formats, but the tracklist has {count}, so \
             Media beyond the formats listed are Other",
            listed.len()
        ));
    }
    (0..count)
        .map(|index| listed.get(index).copied().unwrap_or(Format::Other))
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn release(tracklist: serde_json::Value) -> model::Release {
        serde_json::from_value(json!({
            "id": 1,
            "title": "Test",
            "artists": [{"id": 1, "name": "Artist", "anv": "", "join": ""}],
            "tracklist": tracklist,
        }))
        .unwrap()
    }

    fn track(position: &str, title: &str) -> serde_json::Value {
        json!({"position": position, "type_": "track", "title": title, "duration": "1:00"})
    }

    /// Each medium's track numbers.
    fn numbers(upstream: &Upstream) -> Vec<Vec<&str>> {
        upstream
            .media
            .iter()
            .map(|medium| medium.tracks.iter().map(|t| t.number.as_str()).collect())
            .collect()
    }

    #[test]
    fn positions_say_where_a_track_is() {
        let disc = |prefix: &str, disc, number: &str| Place::Disc {
            prefix: prefix.to_owned(),
            disc,
            number: number.to_owned(),
        };
        assert_eq!(place("1-1"), disc("", 1, "1"));
        assert_eq!(place("2-13"), disc("", 2, "13"));
        assert_eq!(place("CD1-1"), disc("CD", 1, "1"));
        assert_eq!(place("cd2-03"), disc("CD", 2, "03"));
        assert_eq!(place("1.1"), disc("", 1, "1"));
        assert_eq!(place("DVD-2"), disc("DVD", 1, "2"));
        let side = |side, number: &str| Place::Side {
            side,
            number: number.to_owned(),
        };
        assert_eq!(place("A1"), side(0, "A1"));
        assert_eq!(place("B"), side(1, "B"));
        assert_eq!(place("C3b"), side(2, "C3b"));
        assert_eq!(place("AA"), side(0, "AA"));
        assert_eq!(place("7"), Place::Plain("7".to_owned()));
        assert_eq!(place("12a"), Place::Plain("12a".to_owned()));
        assert_eq!(place(" "), Place::Empty);
        assert_eq!(place("Video"), Place::Other("Video".to_owned()));
        assert_eq!(place("-1"), Place::Other("-1".to_owned()));
        assert_eq!(place("1-"), Place::Other("1-".to_owned()));
    }

    #[test]
    fn disc_numbers_split_the_tracklist() {
        let upstream = upstream(
            &release(json!([
                track("CD1-1", "a"),
                track("CD1-2", "b"),
                track("CD2-1", "c"),
                track("DVD-1", "d"),
            ])),
            None,
        );
        assert_eq!(numbers(&upstream), [vec!["1", "2"], vec!["1"], vec!["1"]]);
        assert!(upstream.warnings.is_empty(), "{:?}", upstream.warnings);
    }

    #[test]
    fn two_sides_make_a_record() {
        let upstream = upstream(
            &release(json!([
                track("A1", "a"),
                track("A2", "b"),
                track("B1", "c"),
                track("C1", "d"),
                track("D1", "e"),
            ])),
            None,
        );
        assert_eq!(
            numbers(&upstream),
            [vec!["A1", "A2", "B1"], vec!["C1", "D1"]]
        );
    }

    #[test]
    fn headings_are_left_out_and_index_tracks_fold_into_titles() {
        let upstream = upstream(
            &release(json!([
                {"position": "", "type_": "heading", "title": "Part One", "duration": ""},
                track("1", "Overture"),
                {"position": "", "type_": "index", "title": "Symphony No. 5", "duration": "", "sub_tracks": [
                    track("2", "Allegro"),
                    track("3", "Andante"),
                ]},
                {"position": "4", "type_": "track", "title": "Medley", "duration": "9:00", "sub_tracks": [
                    track("4a", "One"),
                    track("4b", "Two"),
                ]},
                {"position": "", "type_": "track", "title": "Hidden", "duration": ""},
            ])),
            None,
        );
        let titles: Vec<&str> = upstream.media[0]
            .tracks
            .iter()
            .map(|t| t.title.original())
            .collect();
        assert_eq!(
            titles,
            [
                "Overture",
                "Symphony No. 5: Allegro",
                "Symphony No. 5: Andante",
                "Medley",
                "Hidden"
            ]
        );
        // A track without a position is numbered by its place.
        assert_eq!(numbers(&upstream), [vec!["1", "2", "3", "4", "5"]]);
        assert_eq!(upstream.media[0].tracks[3].length_ms, Some(540_000));
    }

    #[test]
    fn plain_numbers_on_several_media_are_reported() {
        let mut release = release(json!([track("1", "a"), track("2", "b")]));
        release.formats = serde_json::from_value(json!([
            {"name": "CD", "qty": "2"},
            {"name": "All Media", "qty": "1"},
        ]))
        .unwrap();
        let upstream = upstream(&release, None);
        assert_eq!(upstream.media.len(), 1);
        assert_eq!(upstream.warnings.len(), 1, "{:?}", upstream.warnings);
    }

    #[test]
    fn durations_are_minutes_and_seconds() {
        assert_eq!(duration("3:19"), Some(199_000));
        assert_eq!(duration("0:30"), Some(30_000));
        assert_eq!(duration("1:02:03"), Some(3_723_000));
        assert_eq!(duration("63:10"), Some(3_790_000));
        for bad in ["", "3", "3:60", "a:00", "3:", ":30", "1:2:3:4", "-1:00"] {
            assert_eq!(duration(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn names_lose_their_number() {
        assert_eq!(strip_number("Nirvana (2)"), "Nirvana");
        assert_eq!(strip_number("Hikaru Utada (12)"), "Hikaru Utada");
        assert_eq!(strip_number("Live (In Concert)"), "Live (In Concert)");
        assert_eq!(strip_number("Seal (2) "), "Seal");
        assert_eq!(strip_number("(2)"), "(2)");
        assert_eq!(strip_number("Plain"), "Plain");
    }

    #[test]
    fn joins_are_spaced_as_discogs_prints_them() {
        assert_eq!(join_phrase(",", false), ", ");
        assert_eq!(join_phrase("&", false), " & ");
        assert_eq!(join_phrase("Feat.", false), " Feat. ");
        assert_eq!(join_phrase("=", false), " = ");
        assert_eq!(join_phrase("", false), ", ");
        assert_eq!(join_phrase("&", true), "");
    }

    #[test]
    fn dates_keep_what_is_known() {
        let dated = |released: &str, year: Option<i64>| {
            let mut release = release(json!([]));
            release.released = released.to_owned();
            release.year = year;
            upstream(&release, None)
                .date
                .map(|date| date.as_str().to_owned())
        };
        assert_eq!(
            dated("2000-06-28", Some(2000)).as_deref(),
            Some("2000-06-28")
        );
        assert_eq!(dated("1979-11-00", Some(1979)).as_deref(), Some("1979-11"));
        assert_eq!(dated("1979-00-00", Some(1979)).as_deref(), Some("1979"));
        assert_eq!(dated("1979", None).as_deref(), Some("1979"));
        assert_eq!(dated("", Some(1985)).as_deref(), Some("1985"));
        assert_eq!(dated("", None), None);
    }

    /// Each medium's Format.
    fn formats_of(formats: serde_json::Value, tracklist: serde_json::Value) -> Vec<Format> {
        let mut release = release(tracklist);
        release.formats = serde_json::from_value(formats).unwrap();
        upstream(&release, None)
            .media
            .iter()
            .map(|m| m.format)
            .collect()
    }

    #[test]
    fn media_take_the_formats_in_order_by_quantity() {
        let three = json!([track("1-1", "A"), track("2-1", "B"), track("3-1", "C")]);
        assert_eq!(
            formats_of(
                json!([
                    {"name": "Box Set", "qty": "1"},
                    {"name": "CD", "qty": "2", "descriptions": ["Album"]},
                    {"name": "DVD", "qty": "1", "descriptions": ["NTSC"]},
                ]),
                three.clone(),
            ),
            [Format::Cd, Format::Cd, Format::Dvd]
        );
        // One Format for all, however many the tracklist has.
        assert_eq!(
            formats_of(json!([{"name": "Vinyl", "qty": "1"}]), three.clone()),
            [Format::Vinyl; 3]
        );
        // Mixed and too few: the rest are Other.
        assert_eq!(
            formats_of(
                json!([{"name": "Vinyl", "qty": "1"}, {"name": "CD", "qty": "1"}]),
                three.clone(),
            ),
            [Format::Vinyl, Format::Cd, Format::Other]
        );
        // None listed: Other, as anything unknown.
        assert_eq!(formats_of(json!([]), three), [Format::Other; 3]);
    }
}
