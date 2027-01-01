//! A synthetic Media library tree for Scans (#59): albums in every format
//! the Agent handles and one it keeps as it is, made from tones, tagged as
//! taggers tag them, laid out as libraries are. No recorded audio, and no
//! real names.
//!
//! | Folder | What it is |
//! |---|---|
//! | `Example Ensemble/2004 - First Light/` | FLAC, its MusicBrainz album ID in the tags, a cover, an EAC log (UTF-16) whose CRCs are the files', a cue and `Scans/` |
//! | `Example Ensemble/Second Wind/CD1`, `CD2` | MP3 in per-disc folders, with a barcode |
//! | `Example Ensemble/Single Song.ogg` | a loose Ogg Vorbis file beside the albums |
//! | `Example Ensemble/Quiet Hours/` | FLAC with no log: its TOC is its tracks' lengths |
//! | `Various Artists/Night Drive/` | Opus and M4A (ALAC), a track artist each, a Discogs release ID |
//! | `Kept As Is/Old Tape/` | APE and WavPack, kept as they are |
//! | `Split Set (Disc 1)/`, `Split Set (Disc 2)/` | sibling folders, discs of one album by their tags, each with an XLD log: Disc 2's tampered with |
//! | `Audiobooks/Some Book/` | for an Excluded path |
//!
//! [`rearrange`] then changes it as a rescan should notice: an album moved,
//! another deleted, a file removed from a third.

use std::{
    fs,
    path::{Path, PathBuf},
};

use discurator_protocol::VorbisComment;

use crate::{files, tags, testing};

/// What [`build`] tags the first album with.
#[derive(Debug, Clone, Default)]
pub struct Ids {
    /// `First Light`'s `MUSICBRAINZ_ALBUMID`.
    pub musicbrainz_album: Option<String>,
}

/// A tone of `seconds` at `frequency`, both channels.
fn tone(frequency: f64, seconds: f64) -> Vec<i16> {
    testing::sine(44_100, frequency, -18.0, seconds)
}

/// The file at `path` in `format`'s bytes, tagged with `comments`.
fn write(path: &Path, bytes: &[u8], comments: &[(&str, &str)]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
    if comments.is_empty() {
        return;
    }
    let format = files::hash(path)
        .unwrap()
        .format
        .unwrap_or_else(|| panic!("{} isn't in a format the Agent tags", path.display()));
    let set: Vec<VorbisComment> = comments
        .iter()
        .map(|(name, value)| VorbisComment::new(*name, *value))
        .collect();
    let mut file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap();
    tags::write_tags(&mut file, format, &set, &[]).unwrap();
}

fn flac(frequency: f64) -> Vec<u8> {
    let tone = tone(frequency, 0.4);
    testing::verbatim_flac(44_100, &[tone.clone(), tone])
}

/// The CRC32 of [`flac`]'s audio as rippers' logs have it: 16-bit
/// little-endian stereo. Every tone here is 0.4 s, 30 CD sectors.
fn crc(frequency: f64) -> u32 {
    let tone = tone(frequency, 0.4);
    let pcm: Vec<u8> = tone
        .iter()
        .flat_map(|sample| [sample.to_le_bytes(), sample.to_le_bytes()].concat())
        .collect();
    crc32fast::hash(&pcm)
}

/// The sectors each track here is.
const TRACK_SECTORS: u32 = 30;

/// A TOC table of tracks of [`TRACK_SECTORS`] each, as EAC and XLD print
/// it.
fn toc_table(tracks: usize) -> String {
    let mut table = String::from(
        "     Track |   Start  |  Length  | Start sector | End sector \n    \
         ---------------------------------------------------------\n",
    );
    for index in 0..tracks as u32 {
        let start = index * TRACK_SECTORS;
        table += &format!(
            "        {}  |  0:00.{:02} |  0:00.30 |  {start:>8}    |  {:>8}   \n",
            index + 1,
            index * 30,
            start + TRACK_SECTORS - 1
        );
    }
    table
}

/// An Exact Audio Copy log of tracks with these test and copy CRCs, in
/// UTF-16 with a byte order mark, as EAC writes them.
fn eac_log(title: &str, crcs: &[(u32, u32)]) -> Vec<u8> {
    let mut text = format!(
        "Exact Audio Copy V1.6 from 23. October 2020\r\n\r\nEAC extraction logfile from 1. \
         January 2021, 12:00\r\n\r\nThe Example Ensemble / {title}\r\n\r\nUsed drive  : \
         EXAMPLE DVD-RW DV-1000   Adapter: 1  ID: 0\r\n\r\nRead offset correction             \
         : 6\r\n\r\nTOC of the extracted CD\r\n\r\n{}\r\n",
        toc_table(crcs.len()).replace('\n', "\r\n")
    );
    for (index, (test, copy)) in crcs.iter().enumerate() {
        text += &format!(
            "Track {:>2}\r\n\r\n     Filename C:\\Music\\{:02}.wav\r\n\r\n     Peak level 50.0 %\r\n     \
             Test CRC {test:08X}\r\n     Copy CRC {copy:08X}\r\n     Track not present in \
             AccurateRip database\r\n     Copy OK\r\n\r\n",
            index + 1,
            index + 1
        );
    }
    text += "No errors occurred\r\n\r\nEnd of status report\r\n";
    [0xFF, 0xFE]
        .into_iter()
        .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
        .collect()
}

/// An X Lossless Decoder log of one track with these CRCs.
fn xld_log(test: u32, copy: u32) -> Vec<u8> {
    format!(
        "X Lossless Decoder version 20191004 (152.2)\n\nXLD extraction logfile from 2021-01-01 \
         12:00:00 +0000\n\nUsed drive : EXAMPLE BD-RE BD-10 (revision 1.00)\nRead offset \
         correction  : 667\n\nTOC of the extracted CD\n{}\nTrack 01\n    Filename : \
         /Music/01.flac\n    CRC32 hash (test run)  : {test:08X}\n    CRC32 hash             : \
         {copy:08X}\n        ->Track not present in AccurateRip database.\n    No errors \
         occurred\n\nNo errors occurred\nEnd of status report\n",
        toc_table(1)
    )
    .into_bytes()
}

fn stereo(frequency: f64, encode: fn(&[i16], &[i16]) -> Vec<u8>) -> Vec<u8> {
    let tone = tone(frequency, 0.4);
    encode(&tone, &tone)
}

/// A tiny PNG-signed image: enough for a cover's name and kind.
const IMAGE: &[u8] = b"\x89PNG\r\n\x1a\n synthetic cover";

/// Build the tree under `root` (made if need be); see the module docs.
/// Returns every file's path, relative to `root`.
pub fn build(root: &Path, ids: &Ids) -> Vec<String> {
    let at = |relative: &str| root.join(relative);
    let first = "Example Ensemble/2004 - First Light";
    let mut album = vec![
        ("ALBUM", "First Light"),
        ("ALBUMARTIST", "The Example Ensemble"),
        ("ARTIST", "The Example Ensemble"),
        ("DATE", "2004"),
    ];
    if let Some(id) = &ids.musicbrainz_album {
        album.push(("MUSICBRAINZ_ALBUMID", id));
    }
    for (number, title, frequency) in [("1", "Morning", 330.0), ("2", "Noon", 392.0)] {
        let mut comments = album.clone();
        comments.extend([
            ("TITLE", title),
            ("TRACKNUMBER", number),
            ("DISCNUMBER", "1"),
        ]);
        write(
            &at(&format!("{first}/0{number} {title}.flac")),
            &flac(frequency),
            &comments,
        );
    }
    write(&at(&format!("{first}/cover.jpg")), IMAGE, &[]);
    // Its rip log, as ripped: test and copy agree, and are the files.
    write(
        &at(&format!("{first}/First Light.log")),
        &eac_log(
            "First Light",
            &[(crc(330.0), crc(330.0)), (crc(392.0), crc(392.0))],
        ),
        &[],
    );
    write(
        &at(&format!("{first}/First Light.cue")),
        b"FILE \"01 Morning.flac\" WAVE\n",
        &[],
    );
    write(&at(&format!("{first}/Scans/booklet.png")), IMAGE, &[]);

    let second = "Example Ensemble/Second Wind";
    for (disc, number, title, frequency) in [
        ("1", "1", "Rise", 440.0),
        ("1", "2", "Drift", 494.0),
        ("2", "1", "Settle", 523.0),
    ] {
        write(
            &at(&format!("{second}/CD{disc}/0{number} {title}.mp3")),
            &stereo(frequency, super::mp3),
            &[
                ("ALBUM", "Second Wind"),
                ("ALBUMARTIST", "The Example Ensemble"),
                ("ARTIST", "The Example Ensemble"),
                ("TITLE", title),
                ("TRACKNUMBER", number),
                ("DISCNUMBER", disc),
                ("BARCODE", "0000000000017"),
                ("DATE", "2006-05-01"),
            ],
        );
    }
    write(
        &at("Example Ensemble/Single Song.ogg"),
        &stereo(587.0, super::ogg_vorbis),
        &[
            ("ALBUM", "Single Song"),
            ("ARTIST", "The Example Ensemble"),
            ("TITLE", "Single Song"),
            ("TRACKNUMBER", "1"),
        ],
    );

    let night = "Various Artists/Night Drive";
    write(
        &at(&format!("{night}/01 Headlights.opus")),
        &stereo(659.0, super::opus),
        &[
            ("ALBUM", "Night Drive"),
            ("ALBUMARTIST", "Various Artists"),
            ("ARTIST", "First Example"),
            ("TITLE", "Headlights"),
            ("TRACKNUMBER", "1"),
            ("DISCOGS_RELEASE_ID", "1234"),
        ],
    );
    write(
        &at(&format!("{night}/02 Tail Lights.m4a")),
        &stereo(698.0, super::m4a),
        &[
            ("ALBUM", "Night Drive"),
            ("ALBUMARTIST", "Various Artists"),
            ("ARTIST", "Second Example"),
            ("TITLE", "Tail Lights"),
            ("TRACKNUMBER", "2"),
            // No DISCOGS_RELEASE_ID: the Agent writes no MP4 atom lofty
            // doesn't map. The Opus track's is the album's.
        ],
    );

    // FLAC with no log: its TOC is its tracks' lengths.
    for (number, title, frequency) in [("1", "Dawn", 349.0), ("2", "Dusk", 415.0)] {
        write(
            &at(&format!(
                "Example Ensemble/Quiet Hours/0{number} {title}.flac"
            )),
            &flac(frequency),
            &[
                ("ALBUM", "Quiet Hours"),
                ("ALBUMARTIST", "The Example Ensemble"),
                ("TITLE", title),
                ("TRACKNUMBER", number),
            ],
        );
    }

    // Formats kept as they are: their signatures, and not much else.
    write(
        &at("Kept As Is/Old Tape/01 Hiss.ape"),
        b"MAC \x96\x0f synthetic APE",
        &[],
    );
    write(
        &at("Kept As Is/Old Tape/02 Hum.wv"),
        b"wvpk synthetic WavPack",
        &[],
    );

    for (disc, frequency) in [("1", 784.0), ("2", 880.0)] {
        write(
            &at(&format!("Split Set (Disc {disc})/01 Part {disc}.flac")),
            &flac(frequency),
            &[
                ("ALBUM", "Split Set"),
                ("ALBUMARTIST", "The Example Ensemble"),
                ("TITLE", if disc == "1" { "Part One" } else { "Part Two" }),
                ("TRACKNUMBER", "1"),
                ("DISCNUMBER", disc),
            ],
        );
        // Each disc's XLD log: the first as ripped, the second's CRCs
        // edited, so its file isn't what it claims was extracted.
        let real = crc(frequency);
        let claimed = if disc == "1" {
            real
        } else {
            real ^ 0x00FF_00FF
        };
        write(
            &at(&format!("Split Set (Disc {disc})/Part {disc}.log")),
            &xld_log(claimed, claimed),
            &[],
        );
    }

    write(
        &at("Audiobooks/Some Book/01 Chapter.mp3"),
        &testing::silent_mp3(20),
        &[],
    );
    // What every Scan skips.
    write(&at(".DS_Store"), b"x", &[]);
    write(&at("@eaDir/thumb.jpg"), IMAGE, &[]);
    write(&at("Example Ensemble/._Single Song.ogg"), b"x", &[]);

    let mut paths = Vec::new();
    collect(root, root, &mut paths);
    paths.sort();
    paths
}

fn collect(root: &Path, dir: &Path, paths: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path: PathBuf = entry.path();
        if entry.file_type().unwrap().is_dir() {
            collect(root, &path, paths);
        } else {
            paths.push(
                path.strip_prefix(root)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
            );
        }
    }
}

/// Change the tree [`build`] made as a rescan should notice: `First Light`
/// moved whole to `Moved/First Light`, `Second Wind` deleted, and `Night
/// Drive`'s second track removed.
pub fn rearrange(root: &Path) {
    fs::create_dir_all(root.join("Moved")).unwrap();
    fs::rename(
        root.join("Example Ensemble/2004 - First Light"),
        root.join("Moved/First Light"),
    )
    .unwrap();
    fs::remove_dir_all(root.join("Example Ensemble/Second Wind")).unwrap();
    fs::remove_file(root.join("Various Artists/Night Drive/02 Tail Lights.m4a")).unwrap();
}

/// Where [`many`] put album `index`, laid out as `<Album Artist>/<Album>/`.
pub fn many_folder(index: usize) -> String {
    format!("Artist {:04}/Album {index:05}", index / 4)
}

/// One small FLAC album of `tracks` tracks in `folder` (relative to
/// `root`), tagged with `album`, `artist` and `year`; `seed` makes its
/// tones its own. The paths written.
pub fn album(
    root: &Path,
    folder: &str,
    tags: (&str, &str, &str),
    tracks: usize,
    seed: usize,
) -> Vec<String> {
    album_with(root, folder, tags, &[], tracks, seed)
}

/// [`album`], with `more` comments on every track (`MUSICBRAINZ_ALBUMID`,
/// say).
pub fn album_with(
    root: &Path,
    folder: &str,
    (album, artist, year): (&str, &str, &str),
    more: &[(&str, &str)],
    tracks: usize,
    seed: usize,
) -> Vec<String> {
    album_lasting(
        root,
        folder,
        (album, artist, year),
        more,
        tracks,
        seed,
        0.05,
    )
}

/// [`album_with`], each track `seconds` long.
fn album_lasting(
    root: &Path,
    folder: &str,
    (album, artist, year): (&str, &str, &str),
    more: &[(&str, &str)],
    tracks: usize,
    seed: usize,
    seconds: f64,
) -> Vec<String> {
    let mut paths = Vec::with_capacity(tracks);
    for track in 1..=tracks {
        let frequency = 110.0 + ((seed * 31 + track * 7) % 2000) as f64;
        let tone = testing::sine(44_100, frequency, -18.0, seconds);
        let bytes = testing::verbatim_flac(44_100, &[tone.clone(), tone]);
        let path = format!("{folder}/{track:02} - Track {track}.flac");
        let title = format!("Track {track}");
        let number = track.to_string();
        let total = tracks.to_string();
        let mut comments = vec![
            ("ALBUM", album),
            ("ALBUMARTIST", artist),
            ("ARTIST", artist),
            ("TITLE", &title),
            ("TRACKNUMBER", &number),
            ("TRACKTOTAL", &total),
            ("DATE", year),
        ];
        comments.extend_from_slice(more);
        write(&root.join(&path), &bytes, &comments);
        paths.push(path);
    }
    paths
}

/// A tree of `albums` FLAC albums of `tracks` tracks of `seconds` each,
/// laid out as [`many`]'s, each with a short rip log (`rip.log`), for
/// measuring how fast a Scan goes (#559): 30-second tracks come to about
/// 5 MB each, as verbatim FLAC. The paths written, sorted.
pub fn sized(root: &Path, albums: usize, tracks: usize, seconds: f64) -> Vec<String> {
    let mut paths = Vec::with_capacity(albums * (tracks + 1));
    for index in 0..albums {
        let album = format!("Album {index:05}");
        let artist = format!("Artist {:04}", index / 4);
        let year = (1970 + index % 50).to_string();
        let folder = many_folder(index);
        paths.extend(album_lasting(
            root,
            &folder,
            (&album, &artist, &year),
            &[],
            tracks,
            index,
            seconds,
        ));
        let log = format!("{folder}/rip.log");
        fs::write(
            root.join(&log),
            format!("Exact Audio Copy V1.6\n\n{artist} / {album}\n\nRange status and errors\n"),
        )
        .unwrap();
        paths.push(log);
    }
    paths.sort();
    paths
}

/// A tree of `albums` small FLAC albums of `tracks` tracks each, for bulk
/// jobs at the scale of a real library: `Artist NNNN/Album NNNNN/NN -
/// Track N.flac`, four albums an artist, tagged with the album, its artist,
/// a year, each track's title and number. Each track is a short tone of its
/// own, so no two files are alike. The paths written, sorted.
pub fn many(root: &Path, albums: usize, tracks: usize) -> Vec<String> {
    let mut paths = Vec::with_capacity(albums * tracks);
    for index in 0..albums {
        let album = format!("Album {index:05}");
        let artist = format!("Artist {:04}", index / 4);
        let year = (1970 + index % 50).to_string();
        paths.extend(self::album(
            root,
            &many_folder(index),
            (&album, &artist, &year),
            tracks,
            index,
        ));
    }
    paths.sort();
    paths
}
