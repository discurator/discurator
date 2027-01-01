//! Writing a FLAC file's Vorbis comments and front cover, with
//! [lofty](https://crates.io/crates/lofty).
//!
//! lofty is pure Rust (no C libraries, no OpenSSL, as the RPM requires),
//! reports a malformed file as an error rather than panicking, keeps
//! comments in their order with their vendor string, and writes back every
//! metadata block it doesn't own (STREAMINFO, SEEKTABLE, CUESHEET,
//! APPLICATION) as it found it. It writes through any open file, so it
//! edits a temporary copy ([`crate::files::TempFile`]) that is checked
//! before it replaces the original. metaflac, the obvious alternative, keeps
//! comments in a hash map (their order is lost and the output differs from
//! run to run), panics on a comment without `=` or a truncated block, and
//! writes in place.
//!
//! Only FLAC's own metadata is written: an ID3v2 tag in front of the
//! `fLaC`, which some taggers add, is left as it is.

use std::{
    fs::File,
    io::{Seek, SeekFrom},
};

use discurator_protocol::VorbisComment;
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::AudioFile,
    flac::FlacFile,
    ogg::{OggPictureStorage, tag::VorbisComments},
    picture::{MimeType, Picture, PictureType},
};

/// Replace the comments named in `set` or `remove` (ignoring case) with
/// `set`, keeping the others in their order.
pub fn write_tags(file: &mut File, set: &[VorbisComment], remove: &[String]) -> Result<(), String> {
    if let Some(bad) = set
        .iter()
        .map(|comment| comment.name.as_str())
        .chain(remove.iter().map(String::as_str))
        .find(|name| !VorbisComment::valid_name(name))
    {
        return Err(format!("{bad:?} can't be a Vorbis comment's name"));
    }
    edit(file, |flac| {
        let names = || {
            set.iter()
                .map(|comment| comment.name.as_str())
                .chain(remove.iter().map(String::as_str))
        };
        let mut comments = flac
            .vorbis_comments_mut()
            .map_or_else(VorbisComments::default, std::mem::take);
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
        flac.set_vorbis_comments(comments);
        Ok(())
    })
}

/// Make `image` the front cover, replacing any there is.
pub fn embed_cover(file: &mut File, image: &[u8], mime_type: &str) -> Result<(), String> {
    let mime_type = match mime_type {
        "image/jpeg" => MimeType::Jpeg,
        "image/png" => MimeType::Png,
        other => {
            return Err(format!(
                "a cover must be image/jpeg or image/png, not {other}"
            ));
        }
    };
    let picture = Picture::unchecked(image.to_vec())
        .pic_type(PictureType::CoverFront)
        .mime_type(mime_type)
        .build();
    edit(file, |flac| {
        flac.remove_picture_type(PictureType::CoverFront);
        flac.insert_picture(picture, None)
            .map_err(|error| format!("the image can't be read: {error}"))?;
        Ok(())
    })
}

/// Read `file`'s metadata, change it, and write it back.
fn edit(
    file: &mut File,
    change: impl FnOnce(&mut FlacFile) -> Result<(), String>,
) -> Result<(), String> {
    let rewind = |file: &mut File| {
        file.seek(SeekFrom::Start(0))
            .map(drop)
            .map_err(|error| error.to_string())
    };
    rewind(file)?;
    let mut flac = FlacFile::read_from(file, ParseOptions::new().read_properties(false))
        .map_err(|error| format!("not a FLAC file lofty can read: {error}"))?;
    change(&mut flac)?;
    rewind(file)?;
    flac.save_to(file, WriteOptions::default())
        .map_err(|error| format!("couldn't write the metadata: {error}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Read;

    use super::*;
    use crate::files::{
        self,
        tests::{Scratch, flac},
    };

    /// A Vorbis comment block's body.
    fn comments(vendor: &str, comments: &[&str]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend((vendor.len() as u32).to_le_bytes());
        body.extend(vendor.as_bytes());
        body.extend((comments.len() as u32).to_le_bytes());
        for comment in comments {
            body.extend((comment.len() as u32).to_le_bytes());
            body.extend(comment.as_bytes());
        }
        body
    }

    fn read(file: &mut File) -> FlacFile {
        file.seek(SeekFrom::Start(0)).unwrap();
        FlacFile::read_from(file, ParseOptions::new().read_properties(false)).unwrap()
    }

    #[test]
    fn tags_are_replaced_by_name_and_the_rest_kept_in_order() {
        let scratch = Scratch::new("flac-tags");
        let audio = b"\xff\xf8audio frames";
        let path = scratch.file(
            "a.flac",
            &flac(
                &[(
                    4,
                    &comments(
                        "reference libFLAC 1.4.3",
                        &[
                            "title=Old",
                            "REPLAYGAIN_TRACK_GAIN=-7.1 dB",
                            "GENRE=Pop",
                            "comment=mine",
                            "Title=Older",
                        ],
                    ),
                )],
                audio,
            ),
        );
        let before = files::hash(&path).unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        write_tags(
            &mut file,
            &[
                VorbisComment::new("TITLE", "Automatic"),
                VorbisComment::new("ARTIST", "宇多田ヒカル"),
            ],
            &["genre".to_owned()],
        )
        .unwrap();
        let after = files::hash(&path).unwrap();
        assert_eq!(after.audio_sha256, before.audio_sha256);
        assert_ne!(after.sha256, before.sha256);

        let flac = read(&mut file);
        let comments = flac.vorbis_comments().unwrap();
        assert_eq!(comments.vendor(), "reference libFLAC 1.4.3");
        assert_eq!(
            comments.items().collect::<Vec<_>>(),
            [
                ("REPLAYGAIN_TRACK_GAIN", "-7.1 dB"),
                // Kept as written, in its own case.
                ("comment", "mine"),
                ("TITLE", "Automatic"),
                ("ARTIST", "宇多田ヒカル"),
            ]
        );
        // The audio is still the last thing in the file, byte for byte.
        let mut bytes = Vec::new();
        File::open(&path).unwrap().read_to_end(&mut bytes).unwrap();
        assert!(bytes.ends_with(audio));
    }

    #[test]
    fn bad_names_are_refused_before_anything_is_written() {
        let scratch = Scratch::new("flac-bad-name");
        let path = scratch.file("a.flac", &flac(&[], b"\xff\xf8"));
        let before = std::fs::read(&path).unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        let error = write_tags(&mut file, &[VorbisComment::new("A=B", "x")], &[]).unwrap_err();
        assert!(error.contains("\"A=B\""), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let error = write_tags(
            &mut File::open(scratch.file("x", b"not flac")).unwrap(),
            &[],
            &[],
        )
        .unwrap_err();
        assert!(error.contains("not a FLAC file"), "{error}");
    }

    #[test]
    fn the_front_cover_is_replaced_and_other_pictures_kept() {
        let scratch = Scratch::new("flac-cover");
        let audio = b"\xff\xf8audio";
        let path = scratch.file("a.flac", &flac(&[], audio));
        let before = files::hash(&path).unwrap();
        let mut file = File::options().read(true).write(true).open(&path).unwrap();
        embed_cover(&mut file, PNG, "image/png").unwrap();
        embed_cover(&mut file, PNG, "image/png").unwrap();
        let flac = read(&mut file);
        let pictures = flac.pictures();
        assert_eq!(pictures.len(), 1);
        assert_eq!(pictures[0].0.pic_type(), PictureType::CoverFront);
        assert_eq!(pictures[0].0.data(), PNG);
        assert_eq!(pictures[0].1.width, 1);
        assert_eq!(
            files::hash(&path).unwrap().audio_sha256,
            before.audio_sha256
        );
        let error = embed_cover(&mut file, PNG, "image/gif").unwrap_err();
        assert!(error.contains("image/gif"), "{error}");
    }

    /// A 1×1 PNG.
    pub(crate) const PNG: &[u8] = &[
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f,
        0x15, 0xc4, 0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8,
        0xcf, 0xc0, 0xf0, 0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00,
        0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
    ];
}
