//! The Vorbis comments a Track's FLAC file gets from the catalogue.
//!
//! | VorbisComment | Value |
//! |---|---|
//! | `TITLE` | the Track's title |
//! | `ARTIST` | the Track's Artist credit, or else the Release's |
//! | `ALBUM` | the Release's title |
//! | `ALBUMARTIST` | the Release's Artist credit |
//! | `TRACKNUMBER`, `TRACKTOTAL` | the Track's position on its Medium, and how many Tracks the Medium has |
//! | `DISCNUMBER`, `DISCTOTAL` | the Medium's position, and how many Media the Release has |
//! | `DISCSUBTITLE` | the Medium's own title |
//! | `DATE` | the Release's date, as precise as it is known (`1999`, `1999-03-10`) |
//! | `LABEL`, `CATALOGNUMBER` | one comment per Labels entry that has one, in order (#870) |
//! | `BARCODE` | the Release's |
//! | `GENRE` | one comment per genre, in order (#870) |
//! | `RELEASECOUNTRY` | the Release's country, an ISO 3166-1 code |
//! | `MUSICBRAINZ_ALBUMID` | the Release's MusicBrainz ID |
//! | `RELEASETYPE` | the Release type, in lower case as Picard writes it (`album`, `ep`, …) |
//! | `COMPILATION` | `1` when the Release type is Compilation, or the album artist is Various Artists |
//! | `MUSICBRAINZ_ARTISTID` | the MusicBrainz ID of each Artist the Track's credit (or else the Release's) names, one comment each |
//! | `MUSICBRAINZ_ALBUMARTISTID` | likewise, of the Release's Artist credit |
//! | `MUSICBRAINZ_TRACKID` | the Track's MusicBrainz recording ID (Picard's name for it) |
//! | `MUSICBRAINZ_RELEASETRACKID` | the Track's MusicBrainz track ID, its place on the release |
//! | `MUSICBRAINZ_RELEASEGROUPID` | the Release's MusicBrainz release group ID |
//! | `RELEASESTATUS` | the release status, in MusicBrainz's lower-case terms (`official`, `promotion`, `bootleg`, `pseudo-release`, …) |
//! | `ORIGINALDATE`, `ORIGINALYEAR` | the Original date, as precise as it is known, and its year |
//! | `ISRC` | one comment per ISRC of the Track |
//!
//! Packaging gets no tag: Picard has none, and media servers read none.
//!
//! The Agent writes each name in MP3's and M4A's own way through lofty's
//! mapping of it, which has no `RELEASESTATUS`, and one key for both
//! `ORIGINALDATE` and `ORIGINALYEAR`. An Agent with
//! [`FEATURE_PICARD_EXTRA_TAGS`] (#917) writes those two as Picard does
//! (`TXXX:MusicBrainz Album Status` and `TXXX:originalyear`, and the same
//! names as iTunes freeform atoms); for an older one, which would refuse the
//! whole `write_tags`, [`for_format`] leaves them out of an MP3's or M4A's.
//!
//! Names and titles take the forms the library's tag Variant preferences
//! pick, as its preview shows (`TagNames`). These are the names MusicBrainz
//! Picard and most players read. A field without a value is removed, so a
//! stale one doesn't linger, and so are other taggers' spellings of the same
//! fields (`ALBUM ARTIST`, `TOTALTRACKS`, `TOTALDISCS`). Every other comment
//! (ReplayGain, someone's own) is kept.
//!
//! [`written`] says what a `write_tags` leaves of these fields in a file,
//! as a digest the file's row keeps (`library_files.tags_sha256`), so that
//! a retag can skip a file whose tags wouldn't change (#254).

pub use discurator_protocol::FEATURE_PICARD_EXTRA_TAGS;
use discurator_protocol::{AudioFormat, Sha256, VorbisComment};
use sha2::Digest;

use crate::{
    release_types::ReleaseType,
    releases::{Medium, Release, Track},
    text::Preferences,
};

/// Other taggers' names for fields this sets, removed so they don't
/// contradict it.
const ALIASES: [&str; 3] = ["ALBUM ARTIST", "TOTALTRACKS", "TOTALDISCS"];

/// MusicBrainz's Various Artists, which makes a Release a compilation for
/// media servers whatever its type.
const VARIOUS_ARTISTS: uuid::Uuid = uuid::uuid!("89ad4ac3-39f7-470e-963a-56509c546377");

/// The fields [`for_track`] sets or removes, every one of them each time.
const FIELDS: [&str; 27] = [
    "TITLE",
    "ARTIST",
    "ALBUM",
    "ALBUMARTIST",
    "TRACKNUMBER",
    "TRACKTOTAL",
    "DISCNUMBER",
    "DISCTOTAL",
    "DISCSUBTITLE",
    "DATE",
    "LABEL",
    "CATALOGNUMBER",
    "BARCODE",
    "RELEASECOUNTRY",
    "GENRE",
    "MUSICBRAINZ_ALBUMID",
    "RELEASETYPE",
    "COMPILATION",
    "MUSICBRAINZ_ARTISTID",
    "MUSICBRAINZ_ALBUMARTISTID",
    "MUSICBRAINZ_TRACKID",
    "MUSICBRAINZ_RELEASETRACKID",
    "MUSICBRAINZ_RELEASEGROUPID",
    "RELEASESTATUS",
    "ORIGINALDATE",
    "ORIGINALYEAR",
    "ISRC",
];

/// The fields lofty has no ID3 or MP4 key of their own for:
/// `RELEASESTATUS`, and `ORIGINALYEAR`, which it maps to `ORIGINALDATE`'s.
/// An Agent writes them in MP3 and M4A only with
/// [`FEATURE_PICARD_EXTRA_TAGS`].
const VORBIS_ONLY: [&str; 2] = ["RELEASESTATUS", "ORIGINALYEAR"];

/// `for_track`'s comments for a file of `format`, written by an Agent that
/// has [`FEATURE_PICARD_EXTRA_TAGS`] or not (`picard_extras`): without it,
/// an MP3's or an M4A's leave out what lofty can't hold as such
/// ([`VORBIS_ONLY`]), removing it instead. `None`, a format not known yet,
/// is taken for one that holds everything only by its path's extension.
pub fn for_format(
    (mut set, mut remove): (Vec<VorbisComment>, Vec<String>),
    format: Option<AudioFormat>,
    picard_extras: bool,
) -> (Vec<VorbisComment>, Vec<String>) {
    if !picard_extras && matches!(format, Some(AudioFormat::Mp3 | AudioFormat::Mp4)) {
        set.retain(|comment| !VORBIS_ONLY.contains(&comment.name.as_str()));
        for name in VORBIS_ONLY {
            if !remove.iter().any(|removed| removed == name) {
                remove.push(name.to_owned());
            }
        }
    }
    (set, remove)
}

/// The format a file's path says, for one whose format isn't known yet.
pub fn format_of_path(path: &str) -> Option<AudioFormat> {
    let extension = path.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "flac" => Some(AudioFormat::Flac),
        "mp3" => Some(AudioFormat::Mp3),
        "m4a" | "m4b" | "mp4" => Some(AudioFormat::Mp4),
        "ogg" | "oga" => Some(AudioFormat::OggVorbis),
        "opus" => Some(AudioFormat::Opus),
        _ => None,
    }
}

/// What a `write_tags` leaves of the catalogue's fields ([`FIELDS`] and
/// their aliases) in the file it rewrites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// Every one of them, as this digest of the comments it sets of them,
    /// in order, says: what [`for_track`]'s give, for a file tagged so.
    All(Sha256),
    /// None of them: they are as they were.
    None,
    /// Only some: what the file's are now isn't known.
    Some,
}

/// What a `write_tags` of `set` and `remove` leaves of the catalogue's
/// fields. Names are compared ignoring case, as the Agent does.
pub fn written(set: &[VorbisComment], remove: &[String]) -> Written {
    let ours = |name: &str| {
        FIELDS
            .iter()
            .chain(&ALIASES)
            .any(|field| field.eq_ignore_ascii_case(name))
    };
    let mut touched: Vec<String> = set
        .iter()
        .map(|comment| comment.name.as_str())
        .chain(remove.iter().map(String::as_str))
        .filter(|name| ours(name))
        .map(str::to_ascii_uppercase)
        .collect();
    touched.sort_unstable();
    touched.dedup();
    if touched.is_empty() {
        return Written::None;
    }
    if touched.len() < FIELDS.len() + ALIASES.len() {
        return Written::Some;
    }
    let mut digest = sha2::Sha256::new();
    for comment in set.iter().filter(|comment| ours(&comment.name)) {
        let name = comment.name.to_ascii_uppercase();
        for part in [name.as_bytes(), comment.value.as_bytes()] {
            digest.update((part.len() as u64).to_le_bytes());
            digest.update(part);
        }
    }
    Written::All(Sha256(digest.finalize().into()))
}

/// The comments to set on `track`'s file, and the names to remove.
pub fn for_track(
    release: &Release,
    medium: &Medium,
    track: &Track,
    preferences: &Preferences,
) -> (Vec<VorbisComment>, Vec<String>) {
    let artist_credit = track
        .artist_credit
        .as_ref()
        .unwrap_or(&release.artist_credit);
    let compilation = release.release_type == Some(ReleaseType::Compilation)
        || release.artist_credit.entries.iter().any(|entry| {
            entry.artist.musicbrainz_id == Some(VARIOUS_ARTISTS)
                || entry
                    .artist
                    .name
                    .original()
                    .eq_ignore_ascii_case("Various Artists")
        });
    // Each field's values: none removes it; several are a comment each. In
    // the order they always had, the new ones (#870) last, so a file whose
    // values didn't change keeps its digest.
    let one = |value: Option<String>| -> Vec<String> { value.into_iter().collect() };
    let labels: Vec<String> = release
        .labels
        .iter()
        .filter_map(|entry| entry.label.clone())
        .collect();
    let numbers: Vec<String> = release
        .labels
        .iter()
        .filter_map(|entry| entry.catalogue_number.clone())
        .collect();
    let fields: Vec<(&str, Vec<String>)> = vec![
        (
            "TITLE",
            one(Some(track.title.resolve(preferences).value().to_owned())),
        ),
        ("ARTIST", one(Some(artist_credit.resolve(preferences)))),
        (
            "ALBUM",
            one(Some(release.title.resolve(preferences).value().to_owned())),
        ),
        (
            "ALBUMARTIST",
            one(Some(release.artist_credit.resolve(preferences))),
        ),
        ("TRACKNUMBER", one(Some(track.position.to_string()))),
        ("TRACKTOTAL", one(Some(medium.tracks.len().to_string()))),
        ("DISCNUMBER", one(Some(medium.position.to_string()))),
        ("DISCTOTAL", one(Some(release.media.len().to_string()))),
        (
            "DISCSUBTITLE",
            one(medium
                .title
                .as_ref()
                .map(|title| title.resolve(preferences).value().to_owned())),
        ),
        (
            "DATE",
            one(release.date.as_ref().map(|date| date.as_str().to_owned())),
        ),
        ("LABEL", labels),
        ("CATALOGNUMBER", numbers),
        ("BARCODE", one(release.barcode.clone())),
        ("RELEASECOUNTRY", one(release.country.clone())),
        ("GENRE", release.genres.clone()),
        (
            "MUSICBRAINZ_ALBUMID",
            one(release.musicbrainz_id.map(|id| id.to_string())),
        ),
        (
            "RELEASETYPE",
            one(release.release_type.map(|kind| kind.tag().to_owned())),
        ),
        ("COMPILATION", one(compilation.then(|| "1".to_owned()))),
        (
            "MUSICBRAINZ_TRACKID",
            one(track.musicbrainz_recording_id.map(|id| id.to_string())),
        ),
        (
            "MUSICBRAINZ_RELEASETRACKID",
            one(track.musicbrainz_track_id.map(|id| id.to_string())),
        ),
        (
            "MUSICBRAINZ_RELEASEGROUPID",
            one(release
                .musicbrainz_release_group_id
                .map(|id| id.to_string())),
        ),
    ];
    let mut set = Vec::new();
    let mut remove = Vec::new();
    let mut put = |name: &str, values: Vec<String>| {
        let values: Vec<String> = values.into_iter().filter(|v| !v.is_empty()).collect();
        if values.is_empty() {
            remove.push(name.to_owned());
        }
        set.extend(
            values
                .into_iter()
                .map(|value| VorbisComment::new(name, value)),
        );
    };
    for (name, values) in fields {
        put(name, values);
    }
    // One comment per credited Artist that MusicBrainz knows, in credit
    // order, each once.
    for (name, credit) in [
        ("MUSICBRAINZ_ARTISTID", artist_credit),
        ("MUSICBRAINZ_ALBUMARTISTID", &release.artist_credit),
    ] {
        let mut ids: Vec<String> = Vec::new();
        for id in credit
            .entries
            .iter()
            .filter_map(|entry| entry.artist.musicbrainz_id)
        {
            let id = id.to_string();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        put(name, ids);
    }
    put(
        "RELEASESTATUS",
        one(release.status.map(|status| status.tag().to_owned())),
    );
    put(
        "ORIGINALDATE",
        one(release
            .original_date
            .as_ref()
            .map(|date| date.as_str().to_owned())),
    );
    put(
        "ORIGINALYEAR",
        one(release
            .original_date
            .as_ref()
            .map(|date| date.as_str().chars().take(4).collect())),
    );
    put("ISRC", track.isrcs.clone());
    remove.extend(ALIASES.map(str::to_owned));
    (set, remove)
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::{
        artist_credits::{ArtistCredit, ArtistCreditEntry},
        artists::Artist,
        releases::PartialDate,
        text::Text,
    };

    fn text(original: &str, latin: Option<&str>) -> Text {
        Text::new(original, latin.map(|latin| ("ja-Latn", latin))).unwrap()
    }

    fn credit(name: Text) -> ArtistCredit {
        ArtistCredit {
            original: name.original().to_owned(),
            entries: vec![ArtistCreditEntry {
                artist: Artist {
                    id: 1,
                    name,
                    sort_name: String::new(),
                    musicbrainz_id: None,
                    discogs_id: None,
                    artist_type: None,
                    area: None,
                    country: None,
                    begin_date: None,
                    end_date: None,
                    disambiguation: None,
                    created_at: Utc::now(),
                    updated_at: Utc::now(),
                    revision: 1,
                },
                credited_name: None,
                join_phrase: String::new(),
            }],
        }
    }

    fn release() -> Release {
        let track = |id, position, title: &str| Track {
            id,
            position,
            number: position.to_string(),
            title: text(title, None),
            artist_credit: None,
            length_ms: None,
            musicbrainz_recording_id: None,
            musicbrainz_track_id: None,
            isrcs: Vec::new(),
        };
        Release {
            id: 1,
            title: text("初恋", Some("Hatsukoi")),
            artist_credit: credit(text("宇多田ヒカル", Some("Utada Hikaru"))),
            date: Some(PartialDate::parse("2018-06-27").unwrap()),
            labels: vec![crate::releases::ReleaseLabel::new(
                Some("Epic Records Japan"),
                None,
            )],
            label: Some("Epic Records Japan".to_owned()),
            catalogue_number: None,
            barcode: Some("4547366357005".to_owned()),
            country: Some("JP".to_owned()),
            genres: Vec::new(),
            genre: None,
            release_type: None,
            packaging: None,
            comes_with: Vec::new(),
            status: None,
            original_date: None,
            notes: None,
            musicbrainz_id: None,
            musicbrainz_release_group_id: None,
            discogs_id: None,
            media: vec![Medium {
                id: 10,
                position: 1,
                title: None,
                format: crate::formats::Format::Cd,
                disc_ids: Vec::new(),
                tracks: vec![track(100, 1, "Play A Love Song"), track(101, 2, "あなた")],
            }],
            front_image: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            revision: 1,
        }
    }

    #[test]
    fn a_tracks_tags_are_every_field_and_their_digest_follows_them() {
        let release = release();
        let medium = &release.media[0];
        let latin = Preferences::parse(&["ja-Latn"]).unwrap();
        let (set, remove) = for_track(&release, medium, &medium.tracks[1], &latin);
        let Written::All(digest) = written(&set, &remove) else {
            panic!("a Track's tags are every field");
        };
        // The same tags, the same digest, whatever case the names are in.
        let lower: Vec<VorbisComment> = set
            .iter()
            .map(|comment| VorbisComment::new(comment.name.to_lowercase(), comment.value.clone()))
            .collect();
        assert_eq!(written(&lower, &remove), Written::All(digest));
        // Another value, or another form of one, another digest.
        let (originals, remove) =
            for_track(&release, medium, &medium.tracks[1], &Preferences::default());
        assert_ne!(written(&originals, &remove), Written::All(digest));
        let (other, remove) = for_track(&release, medium, &medium.tracks[0], &latin);
        assert_ne!(written(&other, &remove), Written::All(digest));
        // A value can't run into the next name.
        let joined = |a: &str, b: &str| {
            let mut set = set.clone();
            set[0].value = a.to_owned();
            set[1].value = b.to_owned();
            written(&set, &remove)
        };
        assert_ne!(joined("ab", "c"), joined("a", "bc"));

        // ReplayGain leaves them as they were; writing some of them leaves
        // them unknown.
        let gain = [VorbisComment::new("REPLAYGAIN_TRACK_GAIN", "-1.00 dB")];
        assert_eq!(written(&gain, &[]), Written::None);
        assert_eq!(written(&set[..1], &[]), Written::Some);
        assert_eq!(written(&[], &["album artist".to_owned()]), Written::Some);
    }

    #[test]
    fn a_track_gets_the_catalogues_fields_in_the_librarys_forms() {
        let release = release();
        let medium = &release.media[0];
        let latin = Preferences::parse(&["ja-Latn"]).unwrap();
        let (set, remove) = for_track(&release, medium, &medium.tracks[1], &latin);
        let set: Vec<(&str, &str)> = set
            .iter()
            .map(|comment| (comment.name.as_str(), comment.value.as_str()))
            .collect();
        assert_eq!(
            set,
            [
                ("TITLE", "あなた"),
                ("ARTIST", "Utada Hikaru"),
                ("ALBUM", "Hatsukoi"),
                ("ALBUMARTIST", "Utada Hikaru"),
                ("TRACKNUMBER", "2"),
                ("TRACKTOTAL", "2"),
                ("DISCNUMBER", "1"),
                ("DISCTOTAL", "1"),
                ("DATE", "2018-06-27"),
                ("LABEL", "Epic Records Japan"),
                ("BARCODE", "4547366357005"),
                ("RELEASECOUNTRY", "JP"),
            ]
        );
        assert_eq!(
            remove,
            [
                "DISCSUBTITLE",
                "CATALOGNUMBER",
                "GENRE",
                "MUSICBRAINZ_ALBUMID",
                "RELEASETYPE",
                "COMPILATION",
                "MUSICBRAINZ_TRACKID",
                "MUSICBRAINZ_RELEASETRACKID",
                "MUSICBRAINZ_RELEASEGROUPID",
                "MUSICBRAINZ_ARTISTID",
                "MUSICBRAINZ_ALBUMARTISTID",
                "RELEASESTATUS",
                "ORIGINALDATE",
                "ORIGINALYEAR",
                "ISRC",
                "ALBUM ARTIST",
                "TOTALTRACKS",
                "TOTALDISCS"
            ]
        );
        let (originals, _) =
            for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        assert_eq!(originals[1], VorbisComment::new("ARTIST", "宇多田ヒカル"));
        assert_eq!(originals[2], VorbisComment::new("ALBUM", "初恋"));
    }

    #[test]
    fn media_servers_get_the_type_a_compilation_flag_and_the_artists_ids() {
        let utada = uuid::uuid!("a4b7a1f4-5cb6-4eb4-9a3c-1c4fb1f3ab72");
        let shiina = uuid::uuid!("1df5bd43-cd39-40ac-9a7c-25ee8fd3ec8f");
        let mut release = release();
        release.release_type = Some(ReleaseType::Compilation);
        release.artist_credit.entries[0].artist.musicbrainz_id = Some(utada);
        let mut own = credit(text("椎名林檎", None));
        own.entries[0].artist.musicbrainz_id = Some(shiina);
        let mut both = own.clone();
        both.entries.push(release.artist_credit.entries[0].clone());
        release.media[0].tracks[0].artist_credit = Some(both);
        let medium = &release.media[0];
        let values = |set: &[VorbisComment], name: &str| -> Vec<String> {
            set.iter()
                .filter(|comment| comment.name == name)
                .map(|comment| comment.value.clone())
                .collect()
        };
        let (set, _) = for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        assert_eq!(values(&set, "RELEASETYPE"), ["compilation"]);
        assert_eq!(values(&set, "COMPILATION"), ["1"]);
        assert_eq!(
            values(&set, "MUSICBRAINZ_ARTISTID"),
            [shiina.to_string(), utada.to_string()]
        );
        assert_eq!(
            values(&set, "MUSICBRAINZ_ALBUMARTISTID"),
            [utada.to_string()]
        );
        let (set, _) = for_track(&release, medium, &medium.tracks[1], &Preferences::default());
        assert_eq!(values(&set, "MUSICBRAINZ_ARTISTID"), [utada.to_string()]);

        // An album by Various Artists is a compilation too.
        release.release_type = Some(ReleaseType::Album);
        let (set, remove) = for_track(
            &release,
            &release.media[0],
            &release.media[0].tracks[1],
            &Preferences::default(),
        );
        assert!(remove.contains(&"COMPILATION".to_owned()));
        assert_eq!(values(&set, "RELEASETYPE"), ["album"]);
        release.artist_credit.entries[0].artist.musicbrainz_id = Some(VARIOUS_ARTISTS);
        let (set, _) = for_track(
            &release,
            &release.media[0],
            &release.media[0].tracks[1],
            &Preferences::default(),
        );
        assert_eq!(values(&set, "COMPILATION"), ["1"]);
    }

    #[test]
    fn a_track_from_musicbrainz_gets_its_recording_track_and_release_group() {
        let recording = uuid::uuid!("3f1e4a0c-6b0e-4c58-9d0b-2a6b1f0d3c11");
        let on_release = uuid::uuid!("8c2d5b7e-1f3a-4e69-a0b4-5d6e7f8a9b22");
        let group = uuid::uuid!("5e7a9c1d-3b2f-4a8e-b6c0-d1e2f3a4b533");
        let mut release = release();
        release.musicbrainz_release_group_id = Some(group);
        release.media[0].tracks[0].musicbrainz_recording_id = Some(recording);
        release.media[0].tracks[0].musicbrainz_track_id = Some(on_release);
        let medium = &release.media[0];
        let (set, remove) = for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        let value = |name: &str| {
            set.iter()
                .find(|comment| comment.name == name)
                .map(|comment| comment.value.clone())
        };
        assert_eq!(value("MUSICBRAINZ_TRACKID"), Some(recording.to_string()));
        assert_eq!(
            value("MUSICBRAINZ_RELEASETRACKID"),
            Some(on_release.to_string())
        );
        assert_eq!(value("MUSICBRAINZ_RELEASEGROUPID"), Some(group.to_string()));
        assert!(
            !remove
                .iter()
                .any(|name| name.starts_with("MUSICBRAINZ_RELEASE"))
        );
        // A Track without them has them removed, and its Release's group set.
        let (set, remove) = for_track(&release, medium, &medium.tracks[1], &Preferences::default());
        assert!(remove.contains(&"MUSICBRAINZ_TRACKID".to_owned()));
        assert!(remove.contains(&"MUSICBRAINZ_RELEASETRACKID".to_owned()));
        assert!(set.contains(&VorbisComment::new(
            "MUSICBRAINZ_RELEASEGROUPID",
            group.to_string()
        )));
    }

    #[test]
    fn every_label_genre_and_isrc_is_a_comment_with_the_status_and_original_date() {
        let mut release = release();
        release.labels = vec![
            crate::releases::ReleaseLabel::new(Some("Epic Records Japan"), Some("ESCL-5045")),
            // An entry's empty side writes nothing for it.
            crate::releases::ReleaseLabel::new(None, Some("ESCL-5046")),
            crate::releases::ReleaseLabel::new(Some("Sony Music"), None),
        ];
        release.genres = vec!["J-Pop".to_owned(), "Pop".to_owned()];
        release.status = Some(crate::packaging::ReleaseStatus::PseudoRelease);
        release.original_date = Some(PartialDate::parse("2018-06").unwrap());
        release.media[0].tracks[0].isrcs =
            vec!["JPB601801870".to_owned(), "JPB601801871".to_owned()];
        let medium = &release.media[0];
        let (set, remove) = for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        let values = |name: &str| -> Vec<&str> {
            set.iter()
                .filter(|comment| comment.name == name)
                .map(|comment| comment.value.as_str())
                .collect()
        };
        assert_eq!(values("LABEL"), ["Epic Records Japan", "Sony Music"]);
        assert_eq!(values("CATALOGNUMBER"), ["ESCL-5045", "ESCL-5046"]);
        assert_eq!(values("GENRE"), ["J-Pop", "Pop"]);
        assert_eq!(values("ISRC"), ["JPB601801870", "JPB601801871"]);
        assert_eq!(values("RELEASESTATUS"), ["pseudo-release"]);
        assert_eq!(values("ORIGINALDATE"), ["2018-06"]);
        assert_eq!(values("ORIGINALYEAR"), ["2018"]);
        assert!(!remove.contains(&"ISRC".to_owned()));
        // A Track without ISRCs has none.
        let (other, remove) =
            for_track(&release, medium, &medium.tracks[1], &Preferences::default());
        assert!(other.iter().all(|comment| comment.name != "ISRC"));
        assert!(remove.contains(&"ISRC".to_owned()));
        assert!(matches!(written(&set, &[]), Written::Some));

        // For an older Agent, an MP3's and an M4A's leave out what lofty
        // can't map, removing it; one with the feature (#917) gets them all.
        let tags = for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        for format in [AudioFormat::Mp3, AudioFormat::Mp4] {
            let (set, remove) = for_format(tags.clone(), Some(format), false);
            assert!(
                set.iter()
                    .all(|c| c.name != "RELEASESTATUS" && c.name != "ORIGINALYEAR")
            );
            assert!(set.iter().any(|c| c.name == "ORIGINALDATE"));
            assert!(remove.contains(&"RELEASESTATUS".to_owned()));
            assert!(remove.contains(&"ORIGINALYEAR".to_owned()));
            assert!(matches!(written(&set, &remove), Written::All(_)));
            assert_eq!(for_format(tags.clone(), Some(format), true), tags);
        }
        for format in [AudioFormat::Flac, AudioFormat::OggVorbis, AudioFormat::Opus] {
            for extras in [false, true] {
                assert_eq!(for_format(tags.clone(), Some(format), extras), tags);
            }
        }
        assert_eq!(for_format(tags.clone(), None, false), tags);
        assert_eq!(format_of_path("A/01 Song.M4A"), Some(AudioFormat::Mp4));
    }

    #[test]
    fn a_files_digest_stays_when_the_new_fields_are_empty() {
        // What a single Label and Genre wrote before #870, in the same order:
        // a file tagged then isn't "tags differ" now.
        let mut release = release();
        release.genres = vec!["Pop".to_owned()];
        let medium = &release.media[0];
        let (set, _) = for_track(&release, medium, &medium.tracks[0], &Preferences::default());
        let names: Vec<&str> = set.iter().map(|comment| comment.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "TITLE",
                "ARTIST",
                "ALBUM",
                "ALBUMARTIST",
                "TRACKNUMBER",
                "TRACKTOTAL",
                "DISCNUMBER",
                "DISCTOTAL",
                "DATE",
                "LABEL",
                "BARCODE",
                "RELEASECOUNTRY",
                "GENRE",
            ]
        );
    }
}
