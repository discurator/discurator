//! What a Found album's tags say: the album's title and artist, its
//! tracks' numbers, and the IDs and codes matching goes by. Tags come by
//! their Vorbis comment names (the Agent maps ID3 and MP4 to them), and
//! taggers spell some of them several ways (`ALBUMARTIST`, `ALBUM ARTIST`,
//! `ALBUM_ARTIST`), so each value is looked for under every spelling.

use std::collections::BTreeMap;

use discurator_protocol::VorbisComment;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;

pub const ALBUM: &[&str] = &["ALBUM"];
pub const ALBUM_ARTIST: &[&str] = &["ALBUMARTIST", "ALBUM ARTIST", "ALBUM_ARTIST"];
pub const ARTIST: &[&str] = &["ARTIST"];
pub const TITLE: &[&str] = &["TITLE"];
pub const DATE: &[&str] = &["DATE", "ORIGINALDATE", "YEAR", "ORIGINALYEAR"];
pub const LABEL: &[&str] = &["LABEL", "ORGANIZATION", "PUBLISHER"];
pub const CATALOGUE_NUMBER: &[&str] = &[
    "CATALOGNUMBER",
    "CATALOG NUMBER",
    "CATALOGUENUMBER",
    "LABELNO",
];
pub const BARCODE: &[&str] = &["BARCODE", "UPC", "EAN"];
pub const GENRE: &[&str] = &["GENRE"];
pub const MUSICBRAINZ_ALBUM: &[&str] = &["MUSICBRAINZ_ALBUMID", "MUSICBRAINZ ALBUM ID"];
pub const MUSICBRAINZ_ALBUM_ARTIST: &[&str] =
    &["MUSICBRAINZ_ALBUMARTISTID", "MUSICBRAINZ ALBUM ARTIST ID"];
pub const DISCOGS_RELEASE: &[&str] = &[
    "DISCOGS_RELEASE_ID",
    "DISCOGS_RELEASEID",
    "DISCOGS RELEASE ID",
    "DISCOGS_RELEASE",
];

/// The first value of any of `names`, trimmed, if it isn't blank.
pub fn first<'a>(tags: &'a [VorbisComment], names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|name| {
        tags.iter()
            .filter(|tag| tag.name.eq_ignore_ascii_case(name))
            .map(|tag| tag.value.trim())
            .find(|value| !value.is_empty())
    })
}

/// Whether a tag's catalogue number is one, not empty or "none".
fn is_catalogue_number(number: &str) -> bool {
    !number.is_empty() && !number.eq_ignore_ascii_case("none") && number != "[none]"
}

/// The number at the start of any of `names` (`3` of `3/12`), from 1.
pub fn number(tags: &[VorbisComment], names: &[&str]) -> Option<i32> {
    let value = first(tags, names)?;
    let digits: String = value.chars().take_while(char::is_ascii_digit).collect();
    digits
        .parse()
        .ok()
        .filter(|n: &i32| (1..10_000).contains(n))
}

/// `value` folded for comparing names: NFKD without combining marks, lower
/// case, every run of anything but letters and digits one space.
pub fn fold(value: &str) -> String {
    let mut folded = String::with_capacity(value.len());
    let mut space = false;
    for c in value
        .nfkd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
    {
        if c.is_alphanumeric() {
            if space && !folded.is_empty() {
                folded.push(' ');
            }
            space = false;
            folded.extend(c.to_lowercase());
        } else {
            space = true;
        }
    }
    folded
}

/// The album artist the tags say: the album artist's, or else the
/// artist's.
pub fn album_artist(tags: &[VorbisComment]) -> Option<&str> {
    first(tags, ALBUM_ARTIST).or_else(|| first(tags, ARTIST))
}

/// What tells loose files' albums apart: the album artist and album,
/// folded. Never empty, so never a whole folder's ("").
pub fn album_key(tags: &[VorbisComment]) -> String {
    format!(
        "{}\u{1f}{}",
        album_artist(tags).map(fold).unwrap_or_default(),
        first(tags, ALBUM).map(fold).unwrap_or_default()
    )
}

/// The album key every one of `tags` has, if they agree and each has an
/// album.
pub fn album_key_strict<'a>(
    mut tags: impl Iterator<Item = &'a Vec<VorbisComment>>,
) -> Option<String> {
    let first_tags = tags.next()?;
    first(first_tags, ALBUM)?;
    let key = album_key(first_tags);
    tags.all(|other| album_key(other) == key).then_some(key)
}

/// The value of `names` most of `tags` have, the first of the most common
/// if they disagree.
pub fn most_common<'a>(
    tags: impl Iterator<Item = &'a [VorbisComment]>,
    names: &[&str],
) -> Option<String> {
    let mut counts: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
    for (index, tags) in tags.enumerate() {
        if let Some(value) = first(tags, names) {
            let entry = counts.entry(value).or_insert((0, index));
            entry.0 += 1;
        }
    }
    counts
        .into_iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.1.1.cmp(&a.1.1)))
        .map(|(value, _)| value.to_owned())
}

/// What matching goes by, from an album's tracks' tags (the most common
/// value of each).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Signals {
    pub musicbrainz_id: Option<Uuid>,
    pub discogs_id: Option<i64>,
    pub barcode: Option<String>,
    pub catalogue_number: Option<String>,
    /// Every catalogue number the tracks are tagged with, the most common
    /// first, each once (#863): a Release on several labels has one value
    /// each.
    pub catalogue_numbers: Vec<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// Each track's length, in album order, where known.
    pub lengths_ms: Vec<Option<u64>>,
}

impl Signals {
    pub fn of<'a>(tracks: impl Iterator<Item = (&'a [VorbisComment], Option<u64>)>) -> Self {
        let tracks: Vec<(&[VorbisComment], Option<u64>)> = tracks.collect();
        let common = |names: &[&str]| most_common(tracks.iter().map(|(tags, _)| *tags), names);
        let artist = common(ALBUM_ARTIST).or_else(|| {
            // Only when every track has the same artist; otherwise it is
            // a compilation the album artist tag would have said.
            let artists: Vec<&str> = tracks
                .iter()
                .filter_map(|(tags, _)| first(tags, ARTIST))
                .collect();
            (artists.len() == tracks.len() && artists.windows(2).all(|w| fold(w[0]) == fold(w[1])))
                .then(|| artists.first().map(|a| (*a).to_owned()))
                .flatten()
        });
        Self {
            musicbrainz_id: common(MUSICBRAINZ_ALBUM).and_then(|id| Uuid::parse_str(&id).ok()),
            discogs_id: common(DISCOGS_RELEASE).and_then(|id| {
                // `12345`, or a URL or `[r12345]` ending in the number.
                let digits: String = id
                    .chars()
                    .rev()
                    .skip_while(|c| !c.is_ascii_digit())
                    .take_while(char::is_ascii_digit)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                digits.parse().ok().filter(|id: &i64| *id > 0)
            }),
            barcode: common(BARCODE)
                .map(|code| {
                    code.chars()
                        .filter(char::is_ascii_digit)
                        .collect::<String>()
                })
                .filter(|code| (6..=14).contains(&code.len())),
            catalogue_number: common(CATALOGUE_NUMBER).filter(|number| is_catalogue_number(number)),
            catalogue_numbers: {
                let mut numbers: Vec<String> = common(CATALOGUE_NUMBER)
                    .filter(|number| is_catalogue_number(number))
                    .into_iter()
                    .collect();
                for (tags, _) in &tracks {
                    for tag in tags.iter().filter(|tag| {
                        CATALOGUE_NUMBER
                            .iter()
                            .any(|name| tag.name.eq_ignore_ascii_case(name))
                    }) {
                        let number = tag.value.trim();
                        if is_catalogue_number(number) && !numbers.iter().any(|n| n == number) {
                            numbers.push(number.to_owned());
                        }
                    }
                }
                numbers
            },
            title: common(ALBUM),
            artist,
            lengths_ms: tracks.iter().map(|(_, length)| *length).collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags(pairs: &[(&str, &str)]) -> Vec<VorbisComment> {
        pairs
            .iter()
            .map(|(name, value)| VorbisComment::new(*name, *value))
            .collect()
    }

    #[test]
    fn values_are_found_under_any_spelling() {
        let t = tags(&[
            ("Album Artist", "A"),
            ("tracknumber", "3/12"),
            ("DISCNUMBER", " "),
        ]);
        assert_eq!(album_artist(&t), Some("A"));
        assert_eq!(number(&t, &["TRACKNUMBER"]), Some(3));
        assert_eq!(number(&t, &["DISCNUMBER"]), None);
    }

    #[test]
    fn names_fold_to_compare() {
        assert_eq!(fold("Björk — Début!"), "bjork debut");
        assert_eq!(fold("  AC/DC "), "ac dc");
        assert_eq!(fold("Ｆｕｌｌ"), "full");
    }

    #[test]
    fn signals_come_from_the_most_common_values() {
        let one = tags(&[
            ("ALBUM", "X"),
            ("ARTIST", "A"),
            (
                "MUSICBRAINZ_ALBUMID",
                "0b6e0b0a-0d8d-4a6f-9d0e-8d2f5b6c7a10",
            ),
            ("DISCOGS_RELEASE_ID", "[r1234]"),
            ("BARCODE", "0 12345-67890 5"),
            ("CATALOGNUMBER", "none"),
        ]);
        let two = tags(&[("ALBUM", "X"), ("ARTIST", "a")]);
        let signals = Signals::of([(&one[..], Some(1000)), (&two[..], None)].into_iter());
        assert_eq!(signals.title.as_deref(), Some("X"));
        assert_eq!(signals.artist.as_deref(), Some("A"));
        assert!(signals.musicbrainz_id.is_some());
        assert_eq!(signals.discogs_id, Some(1234));
        assert_eq!(signals.barcode.as_deref(), Some("012345678905"));
        assert_eq!(signals.catalogue_number, None);
        assert_eq!(signals.lengths_ms, [Some(1000), None]);
        let various = tags(&[("ALBUM", "X"), ("ARTIST", "B")]);
        let signals = Signals::of([(&one[..], None), (&various[..], None)].into_iter());
        assert_eq!(
            signals.artist, None,
            "a compilation without an album artist"
        );
    }

    #[test]
    fn loose_files_are_keyed_by_artist_and_album() {
        let a = tags(&[("ALBUM", "X"), ("ARTIST", "A")]);
        let b = tags(&[("ALBUM", "x!"), ("ALBUMARTIST", "a")]);
        assert_eq!(album_key(&a), album_key(&b));
        assert_eq!(album_key(&[]), "\u{1f}");
        assert_eq!(album_key_strict([a.clone(), b].iter()), Some(album_key(&a)));
        assert_eq!(album_key_strict([tags(&[("ARTIST", "A")])].iter()), None);
    }
}
