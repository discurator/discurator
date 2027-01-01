//! Staging a Rip: its tracks encoded to FLAC, a cue sheet and the rip log,
//! in a folder of its own, for the server to finish into a Holding
//! (ADR 0006). Nothing here tags or names the files: the server plans that.
//!
//! **Where.** A Rip for a Media library on this Agent's machine is staged
//! inside it, in `<root>/.discurator-staging/<name>`
//! ([`STAGING_FOLDER`]), so finishing it is a rename. A Rip for a library
//! elsewhere is staged in the Agent's spool, `<spool>/<name>`, until it is
//! transferred (#57). [`folder`] says which.
//!
//! **Files.** Each track is `NN.flac` ([`Encoder`], a `TrackOutput`),
//! untagged, with the MD5 of its audio in its STREAMINFO. A hidden track
//! one isn't staged: there is no Track on the server to file it under, so
//! the log lists it and the files leave it out. Beside the tracks are
//! [`CUE_FILE`] and [`LOG_FILE`]. Every file is written under a temporary
//! name and renamed into place, and its [`FileHashes`] (with the audio hash
//! of a FLAC file) are read back from the disk, which is what the Rip's
//! report says was staged ([`StagedTrack`], [`StagedExtra`]).
//!
//! **The cue sheet** describes the disc as the tracks were ripped: one
//! file a track, a track's pregap at the end of the file before it (as the
//! rip pipeline and AccurateRip divide them), with the MCN, ISRCs and
//! pre-emphasis flags. A pregap that is in no file (before the first track
//! ripped, or a hidden track one) is a `PREGAP`. Its `FILE` lines name the
//! staged files, so finishing them under other names makes it stale.

use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::Context;
use discurator_protocol::{FileHashes, StagedExtra, StagedTrack, rips::STAGING_FOLDER};
use flacenc::{component::BitRepr, error::Verify};

use crate::{
    disc::{Codes, SECTORS_PER_SECOND, Toc},
    files::TempFile,
    rip::{HTOA, RippedTrack, TrackOutput},
};

/// The cue sheet's name in a staging folder.
pub const CUE_FILE: &str = "rip.cue";
/// The rip log's name in a staging folder.
pub const LOG_FILE: &str = "rip.log";

/// Where a Rip goes.
#[derive(Debug, Clone, Copy)]
pub enum Target<'a> {
    /// A Media library on this machine, by its root.
    Library(&'a Path),
    /// A library elsewhere: the Agent's spool.
    Spool(&'a Path),
}

/// The folder a Rip named `name` is staged in, for `target`.
pub fn folder(target: Target<'_>, name: &str) -> PathBuf {
    match target {
        Target::Library(root) => root.join(STAGING_FOLDER).join(name),
        Target::Spool(spool) => spool.join(name),
    }
}

/// Encodes each track into a staging folder, as `NN.flac`.
#[derive(Debug)]
pub struct Encoder {
    folder: PathBuf,
    tracks: Vec<StagedTrack>,
}

impl Encoder {
    /// Stage into `folder`, made with any folders missing above it.
    pub fn new(folder: &Path) -> io::Result<Self> {
        fs::create_dir_all(folder)?;
        Ok(Self {
            folder: folder.to_owned(),
            tracks: Vec::new(),
        })
    }

    pub fn folder(&self) -> &Path {
        &self.folder
    }

    /// The tracks staged so far, in order.
    pub fn tracks(&self) -> &[StagedTrack] {
        &self.tracks
    }

    /// Track `number`'s file name.
    pub fn file_name(number: u8) -> String {
        format!("{number:02}.flac")
    }
}

impl TrackOutput for Encoder {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        let number = track.report.number;
        if number == HTOA {
            return Ok(());
        }
        let flac = encode(&track.audio)?;
        let file = Self::file_name(number);
        let hashes = place(&self.folder, &file, &flac)
            .with_context(|| format!("writing {}", self.folder.join(&file).display()))?;
        self.tracks.push(StagedTrack {
            number,
            file,
            hashes,
        });
        Ok(())
    }
}

/// CD audio (16-bit little-endian stereo at 44.1 kHz) as a FLAC file, with
/// flacenc's default settings, and the MD5 of the audio in its STREAMINFO.
///
/// flacenc counts the last, shorter frame in STREAMINFO's minimum block
/// size, which the format leaves it out of. libFLAC then reckons the frames'
/// positions from that minimum, finds every frame number wrong, and warns
/// that the file may not be seekable. So both sizes are set back to the
/// block size, as libFLAC writes them.
pub fn encode(audio: &[u8]) -> anyhow::Result<Vec<u8>> {
    let samples: Vec<i32> = audio
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&sample| i32::from(i16::from_le_bytes(sample)))
        .collect();
    let config = flacenc::config::Encoder::default()
        .into_verified()
        .map_err(|(_, error)| anyhow::anyhow!("the FLAC encoder's settings: {error:?}"))?;
    let source = flacenc::source::MemSource::from_samples(&samples, 2, 16, 44_100);
    let block_size = config.block_size;
    let mut stream = flacenc::encode_with_fixed_block_size(&config, source, block_size)
        .map_err(|error| anyhow::anyhow!("encoding FLAC: {error:?}"))?;
    stream
        .stream_info_mut()
        .set_block_sizes(block_size, block_size)
        .map_err(|error| anyhow::anyhow!("encoding FLAC: {error:?}"))?;
    let mut sink = flacenc::bitsink::ByteSink::new();
    stream
        .write(&mut sink)
        .map_err(|error| anyhow::anyhow!("writing FLAC: {error:?}"))?;
    Ok(sink.as_slice().to_vec())
}

/// Write `contents` to `folder/name`, which must be free, through a
/// temporary file: its hashes, read back.
fn place(folder: &Path, name: &str, contents: &[u8]) -> io::Result<FileHashes> {
    let mut temp = TempFile::create_in(folder)?;
    temp.file.write_all(contents)?;
    let hashes = temp.finish()?;
    temp.place_new(&folder.join(name))?;
    Ok(hashes)
}

/// Write the cue sheet and the log into the staging `folder`, as
/// [`CUE_FILE`] and [`LOG_FILE`].
pub fn write_extras(folder: &Path, cue: &str, log: &str) -> io::Result<Vec<StagedExtra>> {
    [(CUE_FILE, cue), (LOG_FILE, log)]
        .into_iter()
        .map(|(file, text)| {
            Ok(StagedExtra {
                file: file.to_owned(),
                hashes: place(folder, file, text.as_bytes())?,
            })
        })
        .collect()
}

/// The cue sheet for the `staged` tracks of the disc `toc`, in order (see
/// the module's docs).
pub fn cue_sheet(toc: &Toc, codes: &Codes, staged: &[StagedTrack]) -> String {
    let mut text = format!(
        "REM GENERATOR \"discurator-agent {}\"\nREM MUSICBRAINZ_DISCID {}\n",
        crate::VERSION,
        toc.musicbrainz_id()
    );
    if let Some(mcn) = &codes.mcn {
        let _ = writeln!(text, "CATALOG {mcn}");
    }
    if let Some(cd_text) = &codes.cd_text {
        text += &cd_text_lines("", &cd_text.album);
    }
    let mut previous: Option<u8> = None;
    for staged in staged {
        let number = staged.number;
        let Some(track) = toc.track(number) else {
            continue;
        };
        let mut head = format!("  TRACK {number:02} AUDIO\n");
        if track.pre_emphasis {
            head += "    FLAGS PRE\n";
        }
        if let Some(fields) = codes
            .cd_text
            .as_ref()
            .and_then(|cd_text| cd_text.tracks.get(&number))
        {
            head += &cd_text_lines("    ", fields);
        }
        if let Some(isrc) = codes.isrcs.get(&number) {
            let _ = writeln!(head, "    ISRC {isrc}");
        }
        let gap = match track.pregap {
            Some(pregap) if pregap < track.start => track.start - pregap,
            // Before track 1: a hidden track one, which isn't staged.
            _ if number == 1 => track.start,
            _ => 0,
        };
        let file = format!("FILE \"{}\" WAVE\n", staged.file);
        let before = previous
            .filter(|&previous| previous + 1 == number)
            .and_then(|previous| toc.track_sectors(previous));
        match before {
            Some(sectors) if gap > 0 && number > 1 => {
                // The gap ends the file before.
                text += &head;
                let _ = writeln!(text, "    INDEX 00 {}", msf(sectors.len() as u32 - gap));
                text += &file;
            }
            _ => {
                text += &file;
                text += &head;
                if gap > 0 {
                    let _ = writeln!(text, "    PREGAP {}", msf(gap));
                }
            }
        }
        text += "    INDEX 01 00:00:00\n";
        previous = Some(number);
    }
    text
}

/// CD-TEXT's `TITLE`, `PERFORMER` and `SONGWRITER` lines (#819), indented
/// by `indent`. A cue sheet has no escapes, so a double quote in the text
/// becomes a single one, and control characters go.
fn cd_text_lines(indent: &str, fields: &crate::disc::CdTextFields) -> String {
    let mut text = String::new();
    for (command, value) in [
        ("TITLE", &fields.title),
        ("PERFORMER", &fields.performer),
        ("SONGWRITER", &fields.songwriter),
    ] {
        if let Some(value) = value {
            let value: String = value
                .chars()
                .filter(|c| !c.is_control())
                .map(|c| if c == '"' { '\'' } else { c })
                .collect();
            let _ = writeln!(text, "{indent}{command} \"{value}\"");
        }
    }
    text
}

/// Sectors as a cue sheet's `mm:ss:ff`.
pub(crate) fn msf(sectors: u32) -> String {
    let seconds = sectors / SECTORS_PER_SECOND;
    format!(
        "{:02}:{:02}:{:02}",
        seconds / 60,
        seconds % 60,
        sectors % SECTORS_PER_SECOND
    )
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{
        disc::{
            Cancel, DiscReader, SECTOR_BYTES, TocTrack, TrackKind,
            fake::tests::{Fixture, TempDir, noise},
        },
        files,
        rip::{self, RipOptions, RipPlan},
    };

    #[test]
    fn flac_decodes_to_the_audio_with_its_md5() {
        let audio = noise(588 * 75, 9);
        let flac = encode(&audio).unwrap();
        let mut reader = claxon::FlacReader::new(std::io::Cursor::new(&flac)).unwrap();
        let info = reader.streaminfo();
        assert_eq!(
            (info.channels, info.bits_per_sample, info.sample_rate),
            (2, 16, 44_100)
        );
        assert_eq!(info.samples, Some(588 * 75));
        // 44100 samples aren't whole 4096-sample blocks, but the last one
        // doesn't count in the minimum (libFLAC's seeking needs that).
        assert_eq!((info.min_block_size, info.max_block_size), (4096, 4096));
        use md5::Digest;
        assert_eq!(info.md5sum, <[u8; 16]>::from(md5::Md5::digest(&audio)));
        let decoded: Vec<u8> = reader
            .samples()
            .flat_map(|sample| (sample.unwrap() as i16).to_le_bytes())
            .collect();
        assert!(decoded == audio);
        // The server's tags go in without touching the audio.
        let dir = TempDir::new("staging-tags");
        let path = dir.write("01.flac", &flac);
        let before = files::hash(&path).unwrap();
        let mut file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let title = discurator_protocol::VorbisComment {
            name: "TITLE".to_owned(),
            value: "Morning".to_owned(),
        };
        crate::flac::write_tags(&mut file, &[title], &[]).unwrap();
        let after = files::hash(&path).unwrap();
        assert_ne!(after.sha256, before.sha256);
        assert_eq!(after.audio_sha256, before.audio_sha256);
        // Silence compresses.
        assert!(encode(&vec![0; 588 * 4 * 75]).unwrap().len() < 10_000);
    }

    #[test]
    fn a_rip_stages_each_track_with_its_hashes() {
        let fixture = Fixture::new("staging-rip", 10, &[40, 33]);
        let root = TempDir::new("staging-root");
        let folder = folder(Target::Library(&root.0), "rip-1");
        assert_eq!(folder, root.0.join(".discurator-staging/rip-1"));
        let mut reader = fixture.reader();
        let toc = reader.toc().unwrap();
        let plan = RipPlan {
            toc: toc.clone(),
            read_offset: 0,
            tracks: Vec::new(),
            options: RipOptions::default(),
        };
        let mut encoder = Encoder::new(&folder).unwrap();
        let reports = rip::rip(
            &mut reader,
            &plan,
            &mut encoder,
            &Cancel::default(),
            &mut |_| {},
        )
        .unwrap();
        // The hidden track was ripped, but isn't staged.
        assert_eq!(reports.len(), 3);
        let names: Vec<_> = encoder
            .tracks()
            .iter()
            .map(|track| track.file.as_str())
            .collect();
        assert_eq!(names, ["01.flac", "02.flac"]);
        for (staged, sectors) in encoder.tracks().iter().zip([10..50, 50..83]) {
            let path = folder.join(&staged.file);
            assert_eq!(files::hash(&path).unwrap(), staged.hashes);
            assert!(staged.hashes.audio_sha256.is_some());
            let mut flac = claxon::FlacReader::open(&path).unwrap();
            let decoded: Vec<u8> = flac
                .samples()
                .flat_map(|sample| (sample.unwrap() as i16).to_le_bytes())
                .collect();
            let expected = &fixture.pcm[sectors.start * SECTOR_BYTES..sectors.end * SECTOR_BYTES];
            assert!(decoded == expected, "{}", staged.file);
        }
        let extras = write_extras(&folder, "cue\n", "log\n").unwrap();
        assert_eq!(extras.len(), 2);
        assert_eq!(fs::read_to_string(folder.join(CUE_FILE)).unwrap(), "cue\n");
        assert_eq!(extras[1].file, LOG_FILE);
        assert_eq!(
            extras[1].hashes,
            files::hash(&folder.join(LOG_FILE)).unwrap()
        );
        assert_eq!(extras[1].hashes.audio_sha256, None);
        // Nothing temporary is left.
        let mut left: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["01.flac", "02.flac", "rip.cue", "rip.log"]);
        // A second Rip into the same folder doesn't overwrite the first.
        assert!(
            Encoder::new(&folder)
                .unwrap()
                .track(&rip::RippedTrack {
                    report: reports[1].clone(),
                    audio: vec![0; SECTOR_BYTES],
                })
                .is_err()
        );
        let spool = TempDir::new("staging-spool");
        assert_eq!(folder_of_spool(&spool.0), spool.0.join("rip-1"));
    }

    fn folder_of_spool(spool: &Path) -> PathBuf {
        folder(Target::Spool(spool), "rip-1")
    }

    fn staged(numbers: &[u8]) -> Vec<StagedTrack> {
        numbers
            .iter()
            .map(|&number| StagedTrack {
                number,
                file: Encoder::file_name(number),
                hashes: FileHashes {
                    size: 0,
                    sha256: discurator_protocol::Sha256([0; 32]),
                    audio_sha256: None,
                    format: None,
                    audio_bytes: None,
                },
            })
            .collect()
    }

    fn track(number: u8, start: u32, pregap: Option<u32>) -> TocTrack {
        TocTrack {
            number,
            start,
            kind: TrackKind::Audio,
            pre_emphasis: false,
            pregap,
        }
    }

    #[test]
    fn the_cue_sheet_puts_pregaps_at_the_end_of_the_track_before() {
        let toc = Toc::new(
            vec![
                track(1, 150, Some(0)),
                TocTrack {
                    pre_emphasis: true,
                    ..track(2, 1_000, Some(925))
                },
                track(3, 2_000, Some(1_900)),
                track(4, 3_000, None),
            ],
            4_000,
        )
        .unwrap();
        let fields = |title: &str, performer: Option<&str>| crate::disc::CdTextFields {
            title: Some(title.to_owned()),
            performer: performer.map(str::to_owned),
            ..Default::default()
        };
        let codes = Codes {
            mcn: Some("1234567890128".to_owned()),
            isrcs: BTreeMap::from([(2, "XXTST2600002".to_owned())]),
            cd_text: Some(crate::disc::CdText {
                album: fields("A \"Made-up\" Album", Some("Nobody")),
                tracks: BTreeMap::from([(2, fields("Two", None))]),
            }),
        };
        let cue = cue_sheet(&toc, &codes, &staged(&[1, 2, 4]));
        let expected = format!(
            "REM GENERATOR \"discurator-agent {}\"\n\
             REM MUSICBRAINZ_DISCID {}\n\
             CATALOG 1234567890128\n\
             TITLE \"A 'Made-up' Album\"\n\
             PERFORMER \"Nobody\"\n\
             FILE \"01.flac\" WAVE\n\
             \x20 TRACK 01 AUDIO\n\
             \x20   PREGAP 00:02:00\n\
             \x20   INDEX 01 00:00:00\n\
             \x20 TRACK 02 AUDIO\n\
             \x20   FLAGS PRE\n\
             \x20   TITLE \"Two\"\n\
             \x20   ISRC XXTST2600002\n\
             \x20   INDEX 00 00:10:25\n\
             FILE \"02.flac\" WAVE\n\
             \x20   INDEX 01 00:00:00\n\
             FILE \"04.flac\" WAVE\n\
             \x20 TRACK 04 AUDIO\n\
             \x20   INDEX 01 00:00:00\n",
            crate::VERSION,
            toc.musicbrainz_id()
        );
        assert_eq!(cue, expected);
        // Track 3's pregap is at the end of track 2's file, which isn't
        // staged here: a PREGAP.
        let cue = cue_sheet(&toc, &Codes::default(), &staged(&[3]));
        assert!(cue.ends_with(
            "FILE \"03.flac\" WAVE\n  TRACK 03 AUDIO\n    PREGAP 00:01:25\n    INDEX 01 00:00:00\n"
        ), "{cue}");
    }

    #[test]
    fn the_cue_sheet_has_the_pregaps_found_after_a_hidden_track_one() {
        // #328's disc, with a hidden track one of 20 seconds before track 1
        // and the pregaps cdrdao found, as the subchannel search fills
        // them in: track 1's is the hidden track, which isn't staged.
        use crate::disc::subchannel::tests::{PREGAPS, disc};
        let toc = disc(1_500, 600);
        assert_eq!(toc.htoa(), Some(0..1_500));
        let cue = cue_sheet(&toc, &Codes::default(), &staged(&[1, 2, 3, 4, 5, 6, 7, 8]));
        let mut expected = String::from(
            "FILE \"01.flac\" WAVE\n  TRACK 01 AUDIO\n    PREGAP 00:20:00\n    INDEX 01 00:00:00\n",
        );
        for number in 2..=8u8 {
            let _ = writeln!(expected, "  TRACK {number:02} AUDIO");
            if number == 3 {
                expected += "    FLAGS PRE\n";
            }
            match PREGAPS.iter().find(|(track, _)| *track == number) {
                Some((_, gap)) => {
                    let _ = writeln!(expected, "    INDEX 00 {}", msf(600 - gap));
                    let _ = writeln!(expected, "FILE \"{number:02}.flac\" WAVE");
                }
                None => {
                    // Track 7's file starts with the track, so it goes first.
                    let at = expected.rfind("  TRACK 07").unwrap();
                    expected.insert_str(at, "FILE \"07.flac\" WAVE\n");
                }
            }
            expected += "    INDEX 01 00:00:00\n";
        }
        assert!(cue.ends_with(&expected), "{cue}");
        // cdrdao's lengths, as mm:ss:ff: 600 sectors less these.
        assert_eq!(msf(PREGAPS[0].1), "00:01:63");
        assert_eq!(msf(PREGAPS[2].1), "00:05:48");
        assert!(
            cue.contains("  TRACK 04 AUDIO\n    INDEX 00 00:02:27\n"),
            "{cue}"
        );
    }
}
