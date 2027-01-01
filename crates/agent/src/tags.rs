//! Writing tags and the front cover in each format's own convention (#500).
//!
//! The server plans every field by its Vorbis comment name (`TITLE`,
//! `MUSICBRAINZ_ALBUMID`, `REPLAYGAIN_TRACK_GAIN`…), as FLAC has them.
//! Here each format writes them its own way:
//!
//! - **FLAC, Ogg Vorbis, Opus**: as Vorbis comments, by name ([`crate::flac`]
//!   for FLAC, the same rules for Ogg): the comments named in `set` or
//!   `remove` (ignoring case) are replaced by `set`, every other one kept in
//!   its order.
//! - **MP3**: ID3v2.4 frames, through lofty's mapping of each name, which
//!   is MusicBrainz Picard's: `TIT2`, `TPE1`, `TRCK` "n/total", `TSST`,
//!   `TCMP`, `UFID:http://musicbrainz.org` for the recording
//!   (`MUSICBRAINZ_TRACKID`), and `TXXX` for the rest (`TXXX:MusicBrainz
//!   Album Id`, `TXXX:MusicBrainz Release Track Id`, `TXXX:CATALOGNUMBER`,
//!   `TXXX:REPLAYGAIN_TRACK_GAIN`…). A field with
//!   several values (one `MUSICBRAINZ_ARTISTID` per Artist, one `LABEL` or
//!   `GENRE` each, #870) is one frame with the values separated by NUL, as
//!   ID3v2.4 has it, joined here because lofty keeps only a text frame's
//!   first item. An ID3v2.3 file
//!   is written as ID3v2.4, which every player of the last twenty years
//!   reads, rather than squeezing multiple values into 2.3's single ones;
//!   its ID3v1 and APE tags, if it has them, are left as they are.
//! - **MP4**: iTunes atoms (`©nam`, `trkn`, `cpil`…), and the rest as
//!   `----:com.apple.iTunes:<name>` freeform atoms, Picard's names again
//!   (`MusicBrainz Album Id`, `replaygain_track_gain`).
//!
//! Two names lofty maps to nothing of their own in ID3 and MP4 are written
//! as Picard's writers write a tag its mapping table has no frame for
//! (#917, [`PICARD_EXTRAS`]): `RELEASESTATUS` as `TXXX:MusicBrainz Album
//! Status` and `----:com.apple.iTunes:MusicBrainz Album Status` (the table's
//! own), and `ORIGINALYEAR`, which lofty would merge into `ORIGINALDATE`'s
//! `TDOR`, as `TXXX:originalyear` and `----:com.apple.iTunes:originalyear`.
//! An Agent that writes them says so in its hello ([`crate::FEATURES`]), and the
//! server plans them for an MP3 or M4A only then.
//!
//! In ID3 and MP4 the frames and atoms lofty doesn't map are kept as they
//! are, with every other tag item, so a file's own extras survive.
//!
//! A name no mapping knows (`R128_TRACK_GAIN` outside Opus, say) is
//! refused rather than dropped: the server plans only what each format has.

use std::{
    fs::File,
    io::{Seek, SeekFrom},
};

use discurator_protocol::{AudioFormat, VorbisComment};
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::AudioFile,
    id3::v2::{ExtendedTextFrame, Frame, Id3v2Tag},
    mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File},
    mpeg::MpegFile,
    ogg::{OggPictureStorage, OpusFile, VorbisFile, tag::VorbisComments},
    picture::{MimeType, Picture, PictureType},
    tag::{ItemKey, ItemValue, MergeTag, SplitTag, Tag, TagItem, TagType},
};

use crate::flac;

/// The names lofty has no ID3 or MP4 key of their own for, and the TXXX
/// description and iTunes freeform name each is written as, Picard's.
pub const PICARD_EXTRAS: [(&str, &str); 2] = [
    ("RELEASESTATUS", "MusicBrainz Album Status"),
    ("ORIGINALYEAR", "originalyear"),
];

/// The freeform atoms' `mean`, iTunes'.
const ITUNES: &str = "com.apple.iTunes";

/// The TXXX description or freeform name `name` is written as, when it is
/// one of [`PICARD_EXTRAS`].
fn extra(name: &str) -> Option<&'static str> {
    PICARD_EXTRAS
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map(|(_, written)| *written)
}

/// `set` and `remove` split into those of [`PICARD_EXTRAS`], by what
/// they're written as, with their values in order, and the rest.
#[allow(clippy::type_complexity)]
fn split_extras(
    set: &[VorbisComment],
    remove: &[String],
) -> (
    Vec<(&'static str, Vec<String>)>,
    Vec<VorbisComment>,
    Vec<String>,
) {
    // Each extra named, in order, with the values `set` gives it.
    fn entry<'e>(
        extras: &'e mut Vec<(&'static str, Vec<String>)>,
        written: &'static str,
    ) -> &'e mut Vec<String> {
        let index = match extras.iter().position(|(known, _)| *known == written) {
            Some(index) => index,
            None => {
                extras.push((written, Vec::new()));
                extras.len() - 1
            }
        };
        &mut extras[index].1
    }
    let mut extras: Vec<(&'static str, Vec<String>)> = Vec::new();
    let mut rest_set = Vec::new();
    for comment in set {
        match extra(&comment.name) {
            Some(written) => entry(&mut extras, written).push(comment.value.clone()),
            None => rest_set.push(comment.clone()),
        }
    }
    let mut rest_remove = Vec::new();
    for name in remove {
        match extra(name) {
            Some(written) => {
                entry(&mut extras, written);
            }
            None => rest_remove.push(name.clone()),
        }
    }
    (extras, rest_set, rest_remove)
}

/// ID3: each extra's TXXX frames (any case of its description) replaced by
/// one of its values, NUL-separated, or none when it has none.
fn replace_user_text(tag: &mut Id3v2Tag, extras: &[(&'static str, Vec<String>)]) {
    for (description, values) in extras {
        tag.retain(|frame| {
            !matches!(frame, Frame::UserText(ExtendedTextFrame { description: d, .. })
                if d.eq_ignore_ascii_case(description))
        });
        if !values.is_empty() {
            tag.insert_user_text((*description).to_owned(), values.join("\0"));
        }
    }
}

/// MP4: each extra's iTunes freeform atoms (any case of its name) replaced
/// by one holding its values.
fn replace_freeform(ilst: &mut Ilst, extras: &[(&'static str, Vec<String>)]) {
    for (name, values) in extras {
        ilst.retain(|atom| {
            !matches!(atom.ident(), AtomIdent::Freeform { mean, name: n }
                if mean == ITUNES && n.eq_ignore_ascii_case(name))
        });
        let data = values.iter().cloned().map(AtomData::UTF8).collect();
        if let Some(atom) = Atom::from_collection(
            AtomIdent::Freeform {
                mean: ITUNES.into(),
                name: (*name).into(),
            },
            data,
        ) {
            ilst.insert(atom);
        }
    }
}

/// Replace the fields named in `set` or `remove` with `set`, in `file`,
/// which is of `format`.
pub fn write_tags(
    file: &mut File,
    format: AudioFormat,
    set: &[VorbisComment],
    remove: &[String],
) -> Result<(), String> {
    if let Some(bad) = set
        .iter()
        .map(|comment| comment.name.as_str())
        .chain(remove.iter().map(String::as_str))
        .find(|name| !VorbisComment::valid_name(name))
    {
        return Err(format!("{bad:?} can't be a tag's name"));
    }
    match format {
        AudioFormat::Flac => flac::write_tags(file, set, remove),
        AudioFormat::OggVorbis => edit::<VorbisFile>(file, "Ogg Vorbis", |ogg| {
            replace_comments(ogg.vorbis_comments_mut(), set, remove);
            Ok(())
        }),
        AudioFormat::Opus => edit::<OpusFile>(file, "Opus", |opus| {
            replace_comments(opus.vorbis_comments_mut(), set, remove);
            Ok(())
        }),
        AudioFormat::Mp3 => edit::<MpegFile>(file, "MP3", |mp3| {
            let (extras, set, remove) = split_extras(set, remove);
            let tag = mp3.id3v2_mut().map(std::mem::take).unwrap_or_default();
            let (rest, mut items) = tag.split_tag();
            replace_items(&mut items, TagType::Id3v2, &set, &remove)?;
            let mut tag = rest.merge_tag(items);
            replace_user_text(&mut tag, &extras);
            mp3.set_id3v2(tag);
            Ok(())
        }),
        AudioFormat::Mp4 => edit::<Mp4File>(file, "MP4", |mp4| {
            let (extras, set, remove) = split_extras(set, remove);
            let ilst = mp4.ilst_mut().map(std::mem::take).unwrap_or_default();
            let (rest, mut items) = ilst.split_tag();
            replace_items(&mut items, TagType::Mp4Ilst, &set, &remove)?;
            let mut ilst = rest.merge_tag(items);
            replace_freeform(&mut ilst, &extras);
            mp4.set_ilst(ilst);
            Ok(())
        }),
    }
}

/// Make `image` the front cover of `file`, which is of `format`,
/// replacing any there is.
pub fn embed_cover(
    file: &mut File,
    format: AudioFormat,
    image: &[u8],
    mime_type: &str,
) -> Result<(), String> {
    let mime = match mime_type {
        "image/jpeg" => MimeType::Jpeg,
        "image/png" => MimeType::Png,
        other => {
            return Err(format!(
                "a cover must be image/jpeg or image/png, not {other}"
            ));
        }
    };
    let picture = || {
        Picture::unchecked(image.to_vec())
            .pic_type(PictureType::CoverFront)
            .mime_type(mime.clone())
            .build()
    };
    let ogg = |comments: &mut VorbisComments| {
        comments.remove_picture_type(PictureType::CoverFront);
        comments
            .insert_picture(picture(), None)
            .map(drop)
            .map_err(|error| format!("the image can't be read: {error}"))
    };
    match format {
        AudioFormat::Flac => flac::embed_cover(file, image, mime_type),
        AudioFormat::OggVorbis => {
            edit::<VorbisFile>(file, "Ogg Vorbis", |f| ogg(f.vorbis_comments_mut()))
        }
        AudioFormat::Opus => edit::<OpusFile>(file, "Opus", |f| ogg(f.vorbis_comments_mut())),
        AudioFormat::Mp3 => edit::<MpegFile>(file, "MP3", |mp3| {
            let tag = mp3.id3v2_mut().map(std::mem::take).unwrap_or_default();
            let (rest, mut items) = tag.split_tag();
            items.remove_picture_type(PictureType::CoverFront);
            items.push_picture(picture());
            mp3.set_id3v2(rest.merge_tag(items));
            Ok(())
        }),
        AudioFormat::Mp4 => edit::<Mp4File>(file, "MP4", |mp4| {
            let ilst = mp4.ilst_mut().map(std::mem::take).unwrap_or_default();
            let (rest, mut items) = ilst.split_tag();
            // MP4 has no picture types: its covers are all `covr`.
            items.remove_picture_type(PictureType::CoverFront);
            items.push_picture(picture());
            mp4.set_ilst(rest.merge_tag(items));
            Ok(())
        }),
    }
}

/// Vorbis comments: replace those named by `set` and `remove`, keeping
/// the others in their order, as FLAC's are.
fn replace_comments(comments: &mut VorbisComments, set: &[VorbisComment], remove: &[String]) {
    let names = || {
        set.iter()
            .map(|comment| comment.name.as_str())
            .chain(remove.iter().map(String::as_str))
    };
    let kept: Vec<(String, String)> = comments
        .take_items()
        .filter(|(name, _)| !names().any(|named| named.eq_ignore_ascii_case(name)))
        .collect();
    for (name, value) in kept {
        comments.push(name, value);
    }
    for comment in set {
        comments.push(comment.name.clone(), comment.value.clone());
    }
}

/// The generic key for a Vorbis comment's name.
fn key_of(name: &str) -> Result<ItemKey, String> {
    ItemKey::from_key(TagType::VorbisComments, &name.to_ascii_uppercase())
        .ok_or_else(|| format!("{name} has no counterpart in this format's tags"))
}

/// ID3 and MP4: replace the items for the names in `set` and `remove` with
/// `set`'s values, several to a key where `set` repeats a name.
fn replace_items(
    items: &mut Tag,
    tag_type: TagType,
    set: &[VorbisComment],
    remove: &[String],
) -> Result<(), String> {
    for name in set
        .iter()
        .map(|comment| comment.name.as_str())
        .chain(remove.iter().map(String::as_str))
    {
        // Other taggers' spellings (`ALBUM ARTIST`) have no key of their
        // own here: only FLAC's comments can hold them.
        if let Ok(key) = key_of(name) {
            items.remove_key(key);
        }
    }
    // Each key's values, in order. ID3 holds several as one frame, its
    // values NUL-separated (ID3v2.4): lofty keeps only the first item of a
    // text frame such as TPUB or TCON, so they are joined here (#870). MP4
    // holds them as items of their own.
    let mut values: Vec<(ItemKey, Vec<String>)> = Vec::new();
    for comment in set {
        let key = key_of(&comment.name)?;
        if key.map_key(tag_type).is_none() {
            return Err(format!(
                "{} has no counterpart in this format's tags",
                comment.name
            ));
        }
        match values.iter_mut().find(|(known, _)| *known == key) {
            Some((_, list)) => list.push(comment.value.clone()),
            None => values.push((key, vec![comment.value.clone()])),
        }
    }
    for (key, list) in values {
        if tag_type == TagType::Id3v2 {
            items.push(TagItem::new(key, ItemValue::Text(list.join("\0"))));
        } else {
            for value in list {
                items.push(TagItem::new(key, ItemValue::Text(value)));
            }
        }
    }
    Ok(())
}

/// Read `file` as `F`, change it, and write it back.
fn edit<F: AudioFile>(
    file: &mut File,
    what: &str,
    change: impl FnOnce(&mut F) -> Result<(), String>,
) -> Result<(), String> {
    let rewind = |file: &mut File| {
        file.seek(SeekFrom::Start(0))
            .map(drop)
            .map_err(|error| error.to_string())
    };
    rewind(file)?;
    let mut read = F::read_from(file, ParseOptions::new().read_properties(false))
        .map_err(|error| format!("not an {what} file lofty can read: {error}"))?;
    change(&mut read)?;
    rewind(file)?;
    read.save_to(file, WriteOptions::default())
        .map_err(|error| format!("couldn't write the tags: {error}"))
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;

    use lofty::{file::TaggedFileExt, probe::Probe, tag::Accessor};

    use super::*;
    use crate::{files, fixtures, loudness, testing::sine};

    /// A tone in both channels, at 48 kHz for Opus and 44.1 kHz for the rest.
    fn tone(rate: u32) -> Vec<i16> {
        sine(rate, 1_000.0, -20.0, 3.0)
    }

    fn every_format() -> Vec<(AudioFormat, &'static str, Vec<u8>)> {
        let cd = tone(44_100);
        let opus = tone(48_000);
        vec![
            (AudioFormat::Mp3, "mp3", fixtures::mp3(&cd, &cd)),
            (AudioFormat::Mp4, "m4a", fixtures::m4a(&cd, &cd)),
            (
                AudioFormat::OggVorbis,
                "ogg",
                fixtures::ogg_vorbis(&cd, &cd),
            ),
            (AudioFormat::Opus, "opus", fixtures::opus(&opus, &opus)),
        ]
    }

    fn fields() -> Vec<VorbisComment> {
        [
            ("TITLE", "Morning"),
            ("ARTIST", "The Example Ensemble"),
            ("ALBUM", "Field Recordings"),
            ("ALBUMARTIST", "The Example Ensemble"),
            ("TRACKNUMBER", "3"),
            ("TRACKTOTAL", "9"),
            ("DISCNUMBER", "1"),
            ("DISCTOTAL", "2"),
            ("DATE", "2004-05-06"),
            ("CATALOGNUMBER", "EX-001"),
            ("RELEASETYPE", "album"),
            (
                "MUSICBRAINZ_ALBUMID",
                "11111111-1111-1111-1111-111111111111",
            ),
            (
                "MUSICBRAINZ_ARTISTID",
                "22222222-2222-2222-2222-222222222222",
            ),
            (
                "MUSICBRAINZ_ARTISTID",
                "33333333-3333-3333-3333-333333333333",
            ),
            (
                "MUSICBRAINZ_TRACKID",
                "44444444-4444-4444-4444-444444444444",
            ),
            (
                "MUSICBRAINZ_RELEASETRACKID",
                "55555555-5555-5555-5555-555555555555",
            ),
            (
                "MUSICBRAINZ_RELEASEGROUPID",
                "66666666-6666-6666-6666-666666666666",
            ),
            ("REPLAYGAIN_TRACK_GAIN", "-2.00 dB"),
        ]
        .into_iter()
        .map(|(name, value)| VorbisComment::new(name, value))
        .collect()
    }

    /// The Metadata milestone's tags (#870), as the server plans them for
    /// each format: several Labels, catalogue numbers, genres and ISRCs,
    /// the Original date, and in Vorbis comments the release status and
    /// original year, which an MP3's and an M4A's only remove.
    #[test]
    fn several_labels_genres_and_isrcs_are_written_in_every_format() {
        let scratch = files::tests::Scratch::new("tags-metadata");
        for (format, extension, bytes) in every_format() {
            let path = scratch.file(&format!("m.{extension}"), &bytes);
            let vorbis = !matches!(format, AudioFormat::Mp3 | AudioFormat::Mp4);
            let mut set: Vec<VorbisComment> = [
                ("TITLE", "Morning"),
                ("LABEL", "Example Records"),
                ("LABEL", "Other Label"),
                ("CATALOGNUMBER", "EX-001"),
                ("CATALOGNUMBER", "OT-002"),
                ("GENRE", "Rock"),
                ("GENRE", "Pop"),
                ("ISRC", "XXA000400001"),
                ("ISRC", "XXA000400002"),
                ("ORIGINALDATE", "1999-03"),
            ]
            .into_iter()
            .map(|(name, value)| VorbisComment::new(name, value))
            .collect();
            // In MP3 and M4A too, as Picard writes them (#917).
            set.push(VorbisComment::new("RELEASESTATUS", "official"));
            set.push(VorbisComment::new("ORIGINALYEAR", "1999"));
            let remove = Vec::new();
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            write_tags(&mut file, format, &set, &remove).unwrap();
            drop(file);

            let read = Probe::open(&path).unwrap().read().unwrap();
            let tag = read.primary_tag().expect("a tag");
            // ID3 holds several values as one frame, NUL-separated.
            let values = |key: ItemKey| -> Vec<String> {
                tag.get_strings(key)
                    .flat_map(|value| value.split('\0'))
                    .map(str::to_owned)
                    .collect()
            };
            // ID3's label is TPUB, Picard's frame for it, which reads back
            // as the publisher.
            let label = if format == AudioFormat::Mp3 {
                ItemKey::Publisher
            } else {
                ItemKey::Label
            };
            assert_eq!(
                values(label),
                ["Example Records", "Other Label"],
                "{extension}"
            );
            assert_eq!(
                values(ItemKey::CatalogNumber),
                ["EX-001", "OT-002"],
                "{extension}"
            );
            assert_eq!(values(ItemKey::Genre), ["Rock", "Pop"], "{extension}");
            assert_eq!(
                values(ItemKey::Isrc),
                ["XXA000400001", "XXA000400002"],
                "{extension}"
            );
            assert_eq!(
                tag.get_string(ItemKey::OriginalReleaseDate),
                Some("1999-03"),
                "{extension}"
            );
            if vorbis {
                // Names lofty has no key for are comments as they are.
                let mut opened = std::fs::File::open(&path).unwrap();
                let options = ParseOptions::new();
                let comments: VorbisComments = match format {
                    AudioFormat::Flac => lofty::flac::FlacFile::read_from(&mut opened, options)
                        .unwrap()
                        .vorbis_comments()
                        .cloned()
                        .unwrap(),
                    AudioFormat::OggVorbis => VorbisFile::read_from(&mut opened, options)
                        .unwrap()
                        .vorbis_comments()
                        .clone(),
                    _ => OpusFile::read_from(&mut opened, options)
                        .unwrap()
                        .vorbis_comments()
                        .clone(),
                };
                assert_eq!(
                    comments.get("RELEASESTATUS"),
                    Some("official"),
                    "{extension}"
                );
                assert_eq!(comments.get("ORIGINALYEAR"), Some("1999"), "{extension}");
            } else {
                assert_eq!(
                    extras(format, &path),
                    [
                        ("MusicBrainz Album Status".to_owned(), "official".to_owned()),
                        ("originalyear".to_owned(), "1999".to_owned()),
                    ],
                    "{extension}"
                );
                // Removed, they are gone, whatever case another tagger
                // spelled them in, and the Original date stays.
                let mut file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap();
                write_tags(
                    &mut file,
                    format,
                    &[VorbisComment::new("TITLE", "Noon")],
                    &["RELEASESTATUS".to_owned(), "originalyear".to_owned()],
                )
                .unwrap();
                drop(file);
                assert_eq!(extras(format, &path), [], "{extension}");
                let read = Probe::open(&path).unwrap().read().unwrap();
                assert_eq!(
                    read.primary_tag()
                        .unwrap()
                        .get_string(ItemKey::OriginalReleaseDate),
                    Some("1999-03"),
                    "{extension}"
                );
            }
        }
    }

    /// An MP3's TXXX frames, or an M4A's iTunes freeform atoms, of the
    /// names Picard writes the extras as (any case), as `(name, value)`.
    fn extras(format: AudioFormat, path: &std::path::Path) -> Vec<(String, String)> {
        let mut opened = std::fs::File::open(path).unwrap();
        let options = ParseOptions::new();
        let named = |name: &str| {
            PICARD_EXTRAS
                .iter()
                .any(|(_, written)| written.eq_ignore_ascii_case(name))
        };
        let mut found = Vec::new();
        if format == AudioFormat::Mp3 {
            let mp3 = MpegFile::read_from(&mut opened, options).unwrap();
            for frame in mp3.id3v2().unwrap().iter() {
                if let Frame::UserText(text) = frame
                    && named(&text.description)
                {
                    found.push((text.description.to_string(), text.content.to_string()));
                }
            }
        } else {
            let mp4 = Mp4File::read_from(&mut opened, options).unwrap();
            for atom in mp4.ilst().unwrap() {
                if let AtomIdent::Freeform { mean, name } = atom.ident()
                    && mean == ITUNES
                    && named(name)
                {
                    for data in atom.data() {
                        if let AtomData::UTF8(value) = data {
                            found.push((name.to_string(), value.clone()));
                        }
                    }
                }
            }
        }
        found.sort();
        found
    }

    #[test]
    fn every_format_is_tagged_in_its_own_way_and_its_audio_stays_as_it_was() {
        let scratch = files::tests::Scratch::new("tags-formats");
        for (format, extension, bytes) in every_format() {
            let path = scratch.file(&format!("a.{extension}"), &bytes);
            let before = files::hash(&path).unwrap();
            assert_eq!(before.format, Some(format), "{extension}");
            let audio = before.audio_sha256.expect("an audio hash");
            let loud = loudness::measure(&[&path]).unwrap().tracks[0];

            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            write_tags(&mut file, format, &fields(), &["GENRE".to_owned()]).unwrap();
            drop(file);
            let tagged = files::hash(&path).unwrap();
            assert_ne!(tagged.sha256, before.sha256, "{extension}");
            assert_eq!(
                tagged.audio_sha256,
                Some(audio),
                "{extension}: the audio changed"
            );
            assert_eq!(tagged.format, Some(format));
            // It still decodes, to the same loudness.
            assert_eq!(
                loudness::measure(&[&path]).unwrap().tracks[0],
                loud,
                "{extension}"
            );

            // Read back by an ordinary reader, in the format's own fields.
            let read = Probe::open(&path).unwrap().read().unwrap();
            let tag = read.primary_tag().expect("a tag");
            assert_eq!(tag.title().as_deref(), Some("Morning"), "{extension}");
            assert_eq!(tag.album().as_deref(), Some("Field Recordings"));
            assert_eq!(tag.track(), Some(3), "{extension}");
            assert_eq!(tag.track_total(), Some(9), "{extension}");
            assert_eq!(tag.disk(), Some(1), "{extension}");
            assert_eq!(
                tag.get_string(ItemKey::MusicBrainzReleaseId),
                Some("11111111-1111-1111-1111-111111111111"),
                "{extension}"
            );
            assert_eq!(tag.get_string(ItemKey::CatalogNumber), Some("EX-001"));
            assert_eq!(
                tag.get_string(ItemKey::MusicBrainzReleaseType),
                Some("album")
            );
            let artists: Vec<&str> = tag.get_strings(ItemKey::MusicBrainzArtistId).collect();
            let joined = artists.join("\0");
            assert!(
                joined.contains("22222222-2222-2222-2222-222222222222")
                    && joined.contains("33333333-3333-3333-3333-333333333333"),
                "{extension}: {artists:?}"
            );
            assert_eq!(
                tag.get_string(ItemKey::ReplayGainTrackGain),
                Some("-2.00 dB")
            );
            // The recording, the track and the release group (#509): in
            // ID3, the recording is Picard's UFID frame.
            for (key, id) in [
                (
                    ItemKey::MusicBrainzRecordingId,
                    "44444444-4444-4444-4444-444444444444",
                ),
                (
                    ItemKey::MusicBrainzTrackId,
                    "55555555-5555-5555-5555-555555555555",
                ),
                (
                    ItemKey::MusicBrainzReleaseGroupId,
                    "66666666-6666-6666-6666-666666666666",
                ),
            ] {
                assert_eq!(tag.get_string(key), Some(id), "{extension}: {key:?}");
            }
            if format == AudioFormat::Mp3 {
                let id3 = lofty::mpeg::MpegFile::read_from(
                    &mut std::fs::File::open(&path).unwrap(),
                    ParseOptions::new(),
                )
                .unwrap();
                let ufid = id3
                    .id3v2()
                    .unwrap()
                    .into_iter()
                    .find_map(|frame| match frame {
                        lofty::id3::v2::Frame::UniqueFileIdentifier(ufid) => Some(ufid.clone()),
                        _ => None,
                    })
                    .expect("a UFID frame");
                assert_eq!(ufid.owner, "http://musicbrainz.org");
                assert_eq!(&*ufid.identifier, b"44444444-4444-4444-4444-444444444444");
            }

            // A retag replaces the fields it names and keeps the rest.
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            write_tags(
                &mut file,
                format,
                &[VorbisComment::new("TITLE", "Noon")],
                &["CATALOGNUMBER".to_owned()],
            )
            .unwrap();
            drop(file);
            assert_eq!(files::hash(&path).unwrap().audio_sha256, Some(audio));
            let read = Probe::open(&path).unwrap().read().unwrap();
            let tag = read.primary_tag().unwrap();
            assert_eq!(tag.title().as_deref(), Some("Noon"), "{extension}");
            assert_eq!(
                tag.album().as_deref(),
                Some("Field Recordings"),
                "{extension}"
            );
            assert_eq!(tag.get_string(ItemKey::CatalogNumber), None, "{extension}");

            // A front cover goes in, the audio as it was.
            let mut file = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
                .unwrap();
            embed_cover(&mut file, format, crate::flac::tests::PNG, "image/png").unwrap();
            drop(file);
            assert_eq!(
                files::hash(&path).unwrap().audio_sha256,
                Some(audio),
                "{extension}"
            );
            let read = Probe::open(&path).unwrap().read().unwrap();
            let pictures = read.primary_tag().unwrap().pictures();
            assert_eq!(pictures.len(), 1, "{extension}");
            assert_eq!(pictures[0].data(), crate::flac::tests::PNG, "{extension}");
        }
    }

    #[test]
    fn a_tone_measures_the_same_in_every_format() {
        let scratch = files::tests::Scratch::new("tags-loudness");
        for (format, extension, bytes) in every_format() {
            let path = scratch.file(&format!("a.{extension}"), &bytes);
            let track = loudness::measure(&[&path]).unwrap().tracks[0];
            let integrated = track.integrated.unwrap();
            // A 1 kHz sine's loudness is its level: -20 dBFS in both
            // channels is -20 LUFS, so what decodes measures as its peak
            // says.
            let level = 20.0 * track.sample_peak.log10();
            assert!(
                (integrated - level).abs() < 0.3,
                "{format:?}: {integrated} at {level} dBFS"
            );
            // And a codec keeps the level, give or take: shine-rs, which
            // makes the MP3, encodes it about 1 dB loud (puremp3 decodes it
            // so too).
            let within = if format == AudioFormat::Mp3 { 1.5 } else { 0.5 };
            assert!(
                (integrated + 20.0).abs() < within,
                "{format:?}: {integrated}"
            );
        }
    }

    #[test]
    fn a_silent_mp3_made_by_hand_is_an_mp3() {
        let scratch = files::tests::Scratch::new("tags-silent-mp3");
        let path = scratch.file("a.mp3", &crate::testing::silent_mp3(40));
        let hashes = files::hash(&path).unwrap();
        assert_eq!(hashes.format, Some(AudioFormat::Mp3));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        write_tags(&mut file, AudioFormat::Mp3, &fields(), &[]).unwrap();
        drop(file);
        assert_eq!(
            files::hash(&path).unwrap().audio_sha256,
            hashes.audio_sha256
        );
        let measured = loudness::measure(&[&path]).unwrap().tracks[0];
        assert_eq!(measured.integrated, None);
        assert_eq!(measured.sample_peak, 0.0);
    }

    #[test]
    fn a_file_in_a_format_kept_as_is_has_no_audio_hash() {
        let scratch = files::tests::Scratch::new("tags-kept");
        // An APE file's header, as Monkey's Audio writes it.
        let path = scratch.file("a.ape", b"MAC \x96\x0f\x00\x00 not really audio");
        let hashes = files::hash(&path).unwrap();
        assert_eq!(hashes.format, None);
        assert_eq!(hashes.audio_sha256, None);
    }
}
