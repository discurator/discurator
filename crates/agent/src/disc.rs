//! Reading discs. Every access the agent makes to a disc goes through one
//! interface, [`DiscReader`]: the table of contents ([`Toc`], and the
//! MusicBrainz disc ID computed from it), the MCN and ISRCs ([`Codes`]), and
//! reading audio sectors with whatever the reader knows about errors in them
//! ([`Sectors`]).
//!
//! A reader is a thin layer over one Drive's disc. It reads what it is asked
//! to, in the drive's own positions, and says what went wrong; it doesn't
//! apply the Drive's read offset, retry to make reads agree, or know about
//! tracks beyond the TOC. That is the rip pipeline's work (`rip.rs`), so
//! every reader gets it the same way. The pipeline reads each pass over a
//! track as one stream ([`DiscReader::read_stream`]), and rereads a chunk
//! at a time ([`DiscReader::read`]). One engine reads real drives (ADR
//! 0019): **the native engine**, `native::NativeReader`, over
//! `discurator-drive`, the drive's MMC commands sent by the Agent itself,
//! with the drive's C2 error pointers in [`Sectors::c2`] when the read asks
//! for them and [`Capabilities::c2`] says it has them. It reads every
//! Drive: there is no setting to choose another (#967).
//!
//! [`fake::FakeReader`] stands in for it, from a WAV and a cue sheet, with
//! read errors and jitter injected as a test or the development
//! configuration says; and the native reader reads the simulated drive in
//! tests.
//!
//! **Threads.** Readers block: a read can take seconds while a drive retries
//! a scratch. The agent is async, so a reader is only ever used on a
//! blocking thread, and it moves there with whoever uses it: [`blocking`]
//! for a quick job such as reading the TOC, `rip::spawn` for a whole Rip.
//! A reader is `Send` but not `Sync`, and whoever holds it is the only one
//! using its Drive, which is what keeps it to one Rip session per Drive.
//! Cancelling is a [`Cancel`] flag that readers check between sectors and
//! the pipeline between reads.

pub mod cue;
pub mod fake;
pub mod native;
pub mod subchannel;
mod wav;

use std::{
    collections::BTreeMap,
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

/// Bytes in an audio sector: 588 stereo samples of two 16-bit
/// little-endian channels.
pub const SECTOR_BYTES: usize = 2352;
/// Stereo samples in an audio sector.
pub const SECTOR_SAMPLES: u64 = 588;
/// Bytes in a stereo sample.
pub const SAMPLE_BYTES: usize = 4;
/// Bytes of C2 error pointers for a sector: a bit for each audio byte.
pub const C2_BYTES: usize = SECTOR_BYTES / 8;
/// Sectors in a second of audio.
pub const SECTORS_PER_SECOND: u32 = 75;
/// The sectors between the end of a CD-Extra's audio session and its data
/// track: the first session's lead-out and the second's lead-in. Nothing in
/// them can be read.
pub const SESSION_GAP: u32 = 11_400;

/// One Drive's disc, read on a blocking thread (see the module's docs).
///
/// Positions are LBAs: sector 0 is the first sector of the program area
/// (MSF 00:02:00), and the lead-out is the first sector after the last
/// session. Sample positions are counted from sector 0 too, 588 to a sector.
pub trait DiscReader: Send {
    /// What this reader can do beyond the basics.
    fn capabilities(&self) -> Capabilities;

    /// The engine that reads, as the rip log's head names it: the native
    /// engine with `discurator-drive`'s version, or a fake's name.
    fn engine(&self) -> String {
        "unknown".to_owned()
    }

    /// Get ready to rip: learn what the reader must know of the drive
    /// before it reads, such as how to defeat its cache (#812). It can take
    /// seconds, so a Rip calls it as it starts, on its blocking thread; a
    /// read calls it too, if nothing did. By default there is nothing to
    /// learn.
    fn prepare(&mut self) -> Result<(), ReadError> {
        Ok(())
    }

    /// What the reader knows of the drive, for the rip log's head: a label
    /// and a value each, such as the cache it detected.
    fn drive_features(&self) -> Vec<(&'static str, String)> {
        Vec::new()
    }

    /// What the server keeps for the Drive (#816): the features detected
    /// before, and the overrides set by hand. A Rip gives them before
    /// [`prepare`](Self::prepare). By default they are of no use.
    fn configure(&mut self, settings: &DriveSettings) {
        let _ = settings;
    }

    /// The features [`prepare`](Self::prepare) detected now, for the
    /// server, once: `None` when nothing was detected, as when the stored
    /// ones were this drive's. By default there are none.
    fn new_features(&mut self) -> Option<discurator_protocol::DriveFeatures> {
        None
    }

    /// The disc's table of contents.
    fn toc(&mut self) -> Result<Toc, ReadError>;

    /// Ask the drive to read at `speed` from now on, and say what it
    /// answered: `None` when there is no drive to ask (an image, a fake
    /// that reads at no speed in particular) or `speed` asks for nothing
    /// ([`Speed::Unasked`]). The rip pipeline asks before every pass, since
    /// a drive can forget, or ignore a speed it said it took (#349). By
    /// default there is nothing to ask.
    fn ask_speed(&mut self, speed: Speed) -> Option<SpeedAnswer> {
        let _ = speed;
        None
    }

    /// The disc's MCN and its tracks' ISRCs, from the Q subchannel. Either
    /// may be missing; most discs have neither.
    fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError>;

    /// Read `request.count` sectors from `request.start`, which must lie
    /// within the disc (`0..lead_out`), or as far outside it as
    /// [`Capabilities::overread`] says: the pipeline asks only for sectors
    /// there are. A sector outside that the drive fails to read comes back
    /// as silence, with no problem, as the pipeline would have made it.
    ///
    /// A sector the drive fails to read is not an error of the whole read:
    /// its audio comes back as zeros (or the reader's best guess) and the
    /// failure is in [`Sectors::problems`]. The read fails only when nothing
    /// useful can come back: there is no disc, the drive is gone, or
    /// `cancel` was set (which a reader checks between sectors).
    ///
    /// Every call reads the disc again. A reader must not answer from data
    /// it kept from an earlier read, and should keep the drive's own cache
    /// from answering either, or comparing two reads proves nothing.
    fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError>;

    /// Read `request`'s sectors in order as one read of the disc, handing
    /// them to `each` as they come, `piece` sectors at a time (the last
    /// piece may be shorter), each a [`Sectors`] as [`read`](Self::read)
    /// returns them. An error from `each` ends the read with it.
    ///
    /// It is one read as [`read`](Self::read) is one: nothing kept from an
    /// earlier read answers it, but within it a reader may carry what it
    /// learnt from one sector to the next. A pass over a
    /// track is one stream, so the reader starts once a pass rather than
    /// once a piece. By default it is a [`read`](Self::read) a piece.
    fn read_stream(
        &mut self,
        request: &ReadRequest,
        piece: u32,
        cancel: &Cancel,
        each: &mut dyn FnMut(Sectors) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        let piece = piece.max(1);
        let end = request.sectors().end;
        let mut start = request.start;
        while start < end {
            let count = piece.min((end - start) as u32);
            let sectors = self.read(
                &ReadRequest {
                    start,
                    count,
                    c2: request.c2,
                },
                cancel,
            )?;
            each(sectors)?;
            start += count as i32;
        }
        Ok(())
    }
}

/// What a reader can do beyond the basics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Capabilities {
    /// It can return the drive's C2 error pointers.
    pub c2: bool,
    /// What it reads outside the program area of this disc (#821), once
    /// [`DiscReader::prepare`] has found out.
    pub overread: Overread,
}

/// The sectors a reader reads outside a disc's program area (#821): before
/// sector 0, and from the lead-out on. Most drives read none, and the rip
/// pipeline makes the samples a read offset puts there silence.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Overread {
    pub lead_in: u32,
    pub lead_out: u32,
}

/// The read speed a reader asks a drive for before it reads audio. Linux
/// takes it as a number of times 1× (`CDROM_SELECT_SPEED`) and sends the
/// drive SET CD SPEED with that many times 177 kB/s, or with 0xFFFF kB/s,
/// MMC's maximum, for 0. Without a write open or `CAP_SYS_RAWIO` the agent
/// can't send SET CD SPEED itself, so that is the only way to ask.
///
/// A drive picks its own speed when nothing asks, and some pick a slow one
/// for audio. The ASUS BC-12D2HT read at 1.8× after a -1 (and
/// at 3.4× after cdrdao had sped it up, though it reported 16×), and at
/// full speed when asked for 0xFFFF, its own 40× or 48× alike (#327). So
/// the default is [`Speed::Maximum`]. `read-disc --speed` compares them on
/// a drive. Even then it sometimes read at half speed, so the rip pipeline
/// asks before every pass and measures what it gets (`rip::speed`, #349).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Speed {
    /// Ask for nothing: the drive reads at the speed it picks.
    Unasked,
    /// "Full speed", -1 to Linux, which clamps it to 370× and sends it as
    /// 0xFFD2 kB/s.
    Full,
    /// MMC's maximum, 0xFFFF kB/s (0 to Linux): the default.
    #[default]
    Maximum,
    /// The fastest the drive says it reads, from its capabilities (mode
    /// page 2A), rounded up to a whole 177 kB/s. A drive that doesn't say
    /// isn't asked.
    Fastest,
    /// This many times 1×, 1 to 370.
    Times(u16),
}

impl Speed {
    /// The fastest Linux sends, in times 1×: 0xFFFF kB/s over 177.
    pub const MAX_TIMES: u16 = 370;
}

/// What a drive answered when it was asked for a [`Speed`]
/// ([`DiscReader::ask_speed`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpeedAnswer {
    /// It took the request. A drive can take one and read at another speed
    /// all the same, so only the read rate tells (`rip::speed`).
    pub accepted: bool,
    /// The speed it says it reads at now, in times 1×, if it says: the
    /// current read speed in its capabilities (mode page 2A).
    pub current: Option<f64>,
}

impl std::fmt::Display for SpeedAnswer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.accepted { "taken" } else { "refused" })?;
        if let Some(current) = self.current {
            write!(f, ", drive says {current:.1}x")?;
        }
        Ok(())
    }
}

impl std::fmt::Display for Speed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Speed::Unasked => f.write_str("none"),
            Speed::Full => f.write_str("full"),
            Speed::Maximum => f.write_str("max"),
            Speed::Fastest => f.write_str("drive"),
            Speed::Times(times) => write!(f, "{times}"),
        }
    }
}

impl std::str::FromStr for Speed {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "none" => Ok(Speed::Unasked),
            "full" => Ok(Speed::Full),
            "max" => Ok(Speed::Maximum),
            "drive" => Ok(Speed::Fastest),
            _ => text
                .trim_end_matches(['x', 'X'])
                .parse()
                .ok()
                .filter(|times| (1..=Speed::MAX_TIMES).contains(times))
                .map(Speed::Times)
                .ok_or_else(|| {
                    format!(
                        "expected none, full, max, drive or a speed from 1 to {} (times 1x)",
                        Speed::MAX_TIMES
                    )
                }),
        }
    }
}

/// What the server keeps for a Drive and sends with each Rip
/// (`Reading`, #815): the features the native engine detected before, and
/// how to treat its cache and C2 pointers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DriveSettings {
    pub stored: Option<discurator_protocol::DriveFeatures>,
    pub cache: discurator_protocol::CacheSetting,
    pub c2: discurator_protocol::C2Setting,
}

impl DriveSettings {
    /// From a `start_rip`'s `reading`: an older server's (or none) is
    /// detect, with nothing stored.
    pub fn of(reading: Option<&discurator_protocol::Reading>) -> Self {
        let Some(reading) = reading else {
            return Self::default();
        };
        Self {
            stored: reading.features.as_deref().cloned(),
            cache: reading.cache.unwrap_or_default(),
            c2: reading.c2.unwrap_or_default(),
        }
    }
}

/// kB/s at 1×: 75 sectors of 2352 bytes a second, in thousands.
pub const KBS_PER_TIMES: f64 = 176.4;

/// The speed to ask Linux for, in times 1×, so that it sends at least
/// `kbs` (it counts 177 kB/s a time); a drive takes a speed above its
/// fastest as its fastest.
pub fn times_for(kbs: u16) -> i32 {
    i32::from(kbs.div_ceil(177).clamp(1, Speed::MAX_TIMES))
}

/// A Media Catalog Number: 13 digits, not all zero (which is what a disc
/// without one may say).
pub fn is_mcn(mcn: &str) -> bool {
    mcn.len() == 13
        && mcn.bytes().all(|byte| byte.is_ascii_digit())
        && mcn.bytes().any(|byte| byte != b'0')
}

/// An ISRC: twelve letters and digits (CC-XXX-YY-NNNNN), not all zero.
pub fn is_isrc(isrc: &str) -> bool {
    isrc.len() == 12
        && isrc.bytes().all(|byte| byte.is_ascii_alphanumeric())
        && isrc.bytes().any(|byte| byte != b'0')
}

/// A run of sectors to read. Sectors are LBAs: below 0 is the lead-in, and
/// from the lead-out on the lead-out, which only a reader that overreads
/// reads ([`Capabilities::overread`], #821).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadRequest {
    pub start: i32,
    pub count: u32,
    /// Return C2 error pointers, if the reader has them.
    pub c2: bool,
}

impl ReadRequest {
    pub fn sectors(&self) -> Range<i32> {
        self.start..self.start + self.count as i32
    }
}

/// What a read returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sectors {
    /// The first sector read, an LBA.
    pub start: i32,
    /// [`SECTOR_BYTES`] for each sector read, in the drive's positions: the
    /// Drive's read offset isn't applied.
    pub audio: Vec<u8>,
    /// The drive's C2 error pointers, when the read asked for them and the
    /// reader has them: [`C2_BYTES`] for each sector, where bit `7 - i % 8`
    /// of byte `i / 8` set means audio byte `i` of the sector may be wrong.
    pub c2: Option<Vec<u8>>,
    /// What the reader knows to be wrong in `audio`, by sample position on
    /// the disc, in order. Empty for a clean read.
    pub problems: Vec<Problem>,
    /// How often the reader had to read again or correct the audio to
    /// return these sectors, whether or not it then vouched for them:
    /// rereads and failed reads, a fake's injected faults.
    /// A clean disc in a good drive has none. They slow a read down, so a
    /// read with any says nothing about the drive's speed.
    pub retries: u32,
    /// How long the reader took to read them, as far as it knows: the time
    /// from asking the drive for them to having them, or a fake's made-up
    /// time. Zero when it doesn't know.
    pub took: Duration,
}

/// A stretch of samples a read got wrong, or couldn't vouch for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Sample positions on the disc, 588 to a sector.
    pub samples: Range<u64>,
    pub kind: ProblemKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProblemKind {
    /// The drive failed to read it: the audio there is zeros.
    Unreadable,
    /// The reader returned audio it couldn't confirm, such as the drive
    /// flagging it with C2 pointers.
    Unverified,
}

/// A read, or reading the TOC or codes, that failed as a whole.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("cancelled")]
    Cancelled,
    #[error("there is no disc in the drive")]
    NoDisc,
    #[error("sectors {start}..{end} are outside what can be read of the disc, which ends at {lead_out}", end = i64::from(*start) + i64::from(*count))]
    OutOfRange {
        start: i32,
        count: u32,
        lead_out: u32,
    },
    /// The disc's TOC (or the fake's cue sheet) doesn't describe a disc.
    #[error("the table of contents is invalid: {0}")]
    Toc(#[from] TocError),
    /// The drive or device failed in a way rereading won't fix.
    #[error("{0}")]
    Drive(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Something that cancels a job on a blocking thread: set on one side,
/// checked on the other. Clones share the flag.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    /// `Err(Cancelled)` once cancelled.
    pub fn check(&self) -> Result<(), ReadError> {
        if self.is_cancelled() {
            Err(ReadError::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// Run `job` with `reader` on a blocking thread, and give the reader back
/// with its result. For short jobs, such as reading the TOC; a Rip has its
/// own (`rip::spawn`), with progress and cancelling.
pub async fn blocking<T, F>(mut reader: Box<dyn DiscReader>, job: F) -> (Box<dyn DiscReader>, T)
where
    T: Send + 'static,
    F: FnOnce(&mut dyn DiscReader) -> T + Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let result = job(reader.as_mut());
        (reader, result)
    })
    .await
    .unwrap_or_else(|error| std::panic::resume_unwind(error.into_panic()))
}

/// The MCN, ISRCs and CD-TEXT of a disc.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Codes {
    /// The Media Catalog Number: 13 digits, usually the barcode.
    pub mcn: Option<String>,
    /// ISRCs by track number, for the tracks that have one.
    pub isrcs: BTreeMap<u8, String>,
    /// The disc's CD-TEXT, its first language's (#819): only the native
    /// engine and the fake disc read it.
    pub cd_text: Option<CdText>,
}

pub use discurator_drive::cd_text::{CdText, CdTextFields};

/// A disc's table of contents, as a drive reports it: where each track
/// starts, and where the lead-out is. Tracks run from their start (index 01)
/// to the next one's, so a track's pregap belongs to the track before it, as
/// AccurateRip has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toc {
    tracks: Vec<TocTrack>,
    lead_out: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocTrack {
    pub number: u8,
    /// Its first sector: index 01.
    pub start: u32,
    pub kind: TrackKind,
    /// Its audio was mastered with pre-emphasis.
    pub pre_emphasis: bool,
    /// Where its pregap (index 00) starts, when the reader knows: the TOC
    /// doesn't say, so finding it takes reading the subchannel.
    pub pregap: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Audio,
    Data,
}

/// Why a TOC doesn't describe a disc.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TocError {
    #[error("there are no audio tracks")]
    NoAudio,
    #[error("there are {0} tracks, more than 99")]
    TooManyTracks(usize),
    #[error("track {found} follows track {after}: they must be numbered in order from 1 to 99")]
    Numbering { after: u8, found: u8 },
    #[error("track {0} doesn't start after the one before it, and before the lead-out")]
    Order(u8),
    #[error("data track {0} is between audio tracks: only the first or the last track may be data")]
    DataInside(u8),
    #[error("track {0}'s pregap starts after the track itself, or before the track before it")]
    Pregap(u8),
}

impl Toc {
    /// The TOC with these tracks, in order, and this lead-out, if they
    /// describe a disc that can be read: numbered in order, starting in
    /// order before the lead-out, with at least one audio track and data
    /// only first (mixed mode) or last (CD-Extra, whose last audio track
    /// must end before the session gap).
    pub fn new(tracks: Vec<TocTrack>, lead_out: u32) -> Result<Self, TocError> {
        if tracks.len() > 99 {
            return Err(TocError::TooManyTracks(tracks.len()));
        }
        if !tracks.iter().any(|track| track.kind == TrackKind::Audio) {
            return Err(TocError::NoAudio);
        }
        for (index, track) in tracks.iter().enumerate() {
            let previous = index.checked_sub(1).map(|index| &tracks[index]);
            if let Some(previous) = previous {
                if track.number != previous.number.wrapping_add(1) {
                    return Err(TocError::Numbering {
                        after: previous.number,
                        found: track.number,
                    });
                }
                if track.start <= previous.start {
                    return Err(TocError::Order(track.number));
                }
            } else if !(1..=99).contains(&track.number) {
                return Err(TocError::Numbering {
                    after: 0,
                    found: track.number,
                });
            }
            if track.start >= lead_out {
                return Err(TocError::Order(track.number));
            }
            if let Some(pregap) = track.pregap
                && (pregap > track.start
                    || previous.is_some_and(|previous| pregap <= previous.start))
            {
                return Err(TocError::Pregap(track.number));
            }
            let inside = index > 0 && index + 1 < tracks.len();
            if track.kind == TrackKind::Data && inside {
                return Err(TocError::DataInside(track.number));
            }
        }
        // Data both first and last is no layout cdtoc (or anything else)
        // knows.
        if tracks.len() > 1
            && tracks[0].kind == TrackKind::Data
            && tracks[tracks.len() - 1].kind == TrackKind::Data
        {
            return Err(TocError::DataInside(tracks[tracks.len() - 1].number));
        }
        let toc = Self { tracks, lead_out };
        // A CD-Extra's last audio track must end where the gap begins.
        let last = toc.audio_tracks().last().expect("there is an audio track");
        if toc.audio_end() <= last.start {
            return Err(TocError::Order(last.number));
        }
        Ok(toc)
    }

    pub fn tracks(&self) -> &[TocTrack] {
        &self.tracks
    }

    pub fn lead_out(&self) -> u32 {
        self.lead_out
    }

    pub fn track(&self, number: u8) -> Option<&TocTrack> {
        self.tracks.iter().find(|track| track.number == number)
    }

    pub fn audio_tracks(&self) -> impl Iterator<Item = &TocTrack> {
        self.tracks
            .iter()
            .filter(|track| track.kind == TrackKind::Audio)
    }

    /// The data track, if there is one.
    pub fn data_track(&self) -> Option<&TocTrack> {
        self.tracks
            .iter()
            .find(|track| track.kind == TrackKind::Data)
    }

    /// Where the audio ends: the lead-out, or on a CD-Extra the start of the
    /// gap before the data track.
    pub fn audio_end(&self) -> u32 {
        match self.tracks.last() {
            Some(last) if last.kind == TrackKind::Data && self.tracks.len() > 1 => {
                last.start.saturating_sub(SESSION_GAP)
            }
            _ => self.lead_out,
        }
    }

    /// The sectors that can be read as audio: from sector 0 (or the first
    /// audio track, after a data track) to [`Toc::audio_end`]. The read
    /// offset can reach past either end; what is there is silence.
    pub fn audio_sectors(&self) -> Range<u32> {
        let first = self.tracks.first().expect("a TOC has tracks");
        let start = match first.kind {
            TrackKind::Audio => 0,
            TrackKind::Data => self.audio_tracks().next().expect("audio").start,
        };
        start..self.audio_end()
    }

    /// An audio track's sectors: from its start to the next track's, or to
    /// the end of the audio.
    pub fn track_sectors(&self, number: u8) -> Option<Range<u32>> {
        let index = self
            .tracks
            .iter()
            .position(|track| track.number == number)?;
        let track = &self.tracks[index];
        if track.kind != TrackKind::Audio {
            return None;
        }
        let end = match self.tracks.get(index + 1) {
            Some(next) if next.kind == TrackKind::Audio => next.start,
            _ => self.audio_end(),
        };
        Some(track.start..end)
    }

    /// Audio before the first track (a hidden track one, HTOA), if the
    /// first track starts after sector 0. It may only be silence.
    pub fn htoa(&self) -> Option<Range<u32>> {
        let first = self.tracks.first()?;
        (first.kind == TrackKind::Audio && first.start > 0).then_some(0..first.start)
    }

    /// The TOC as cdtoc has it, which builds the disc's IDs and database
    /// lookups: MusicBrainz, AccurateRip and CTDB.
    pub fn to_cdtoc(&self) -> cdtoc::Toc {
        // cdtoc counts from the start of the lead-in, 150 sectors earlier.
        let audio = self.audio_tracks().map(|track| track.start + 150).collect();
        let data = self.data_track().map(|track| track.start + 150);
        cdtoc::Toc::from_parts(audio, data, self.lead_out + 150)
            .expect("Toc::new only makes TOCs cdtoc accepts")
    }

    /// The MusicBrainz disc ID: 28 characters of SHA-1, as libdiscid makes
    /// it.
    pub fn musicbrainz_id(&self) -> String {
        self.to_cdtoc().musicbrainz_id().to_string()
    }

    /// The TOC as MusicBrainz's `toc` parameter has it: the first and last
    /// audio tracks' numbers, where the audio ends, and where each audio
    /// track starts, counted from the start of the lead-in (150 sectors
    /// before sector 0), joined by `+`. A CD-Extra's audio ends before the
    /// session gap, as its disc ID has it.
    pub fn musicbrainz_toc(&self) -> String {
        let audio: Vec<&TocTrack> = self.audio_tracks().collect();
        let first = audio.first().expect("a TOC has audio").number;
        let last = audio.last().expect("a TOC has audio").number;
        let mut parts = vec![
            first.to_string(),
            last.to_string(),
            (self.audio_end() + 150).to_string(),
        ];
        parts.extend(audio.iter().map(|track| (track.start + 150).to_string()));
        parts.join("+")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(number: u8, start: u32) -> TocTrack {
        TocTrack {
            number,
            start,
            kind: TrackKind::Audio,
            pre_emphasis: false,
            pregap: None,
        }
    }

    fn data(number: u8, start: u32) -> TocTrack {
        TocTrack {
            kind: TrackKind::Data,
            ..track(number, start)
        }
    }

    #[test]
    fn speeds_read_as_they_print() {
        for (text, speed) in [
            ("none", Speed::Unasked),
            ("full", Speed::Full),
            ("max", Speed::Maximum),
            ("drive", Speed::Fastest),
            ("48", Speed::Times(48)),
            ("370", Speed::Times(370)),
        ] {
            assert_eq!(text.parse::<Speed>(), Ok(speed));
            assert_eq!(speed.to_string(), text);
        }
        assert_eq!("48x".parse::<Speed>(), Ok(Speed::Times(48)));
        for wrong in ["0", "371", "-1", "fast", ""] {
            assert!(wrong.parse::<Speed>().is_err(), "{wrong}");
        }
        assert_eq!(Speed::default(), Speed::Maximum);
    }

    #[test]
    fn the_disc_id_is_musicbrainz_s() {
        // cdtoc's own example, 4+96+2D2B+6256+B327+D84A, counted from the
        // lead-in; checked against the algorithm in MusicBrainz's docs.
        let toc = Toc::new(
            vec![
                track(1, 0),
                track(2, 11_413),
                track(3, 25_024),
                track(4, 45_713),
            ],
            55_220,
        )
        .unwrap();
        assert_eq!(toc.musicbrainz_id(), "nljDXdC8B_pDwbdY1vZJvdrAZI4-");
        assert_eq!(toc.musicbrainz_toc(), "1+4+55370+150+11563+25174+45863");
        assert_eq!(toc.track_sectors(1), Some(0..11_413));
        assert_eq!(toc.track_sectors(4), Some(45_713..55_220));
        assert_eq!(toc.audio_sectors(), 0..55_220);
        assert_eq!(toc.htoa(), None);
    }

    #[test]
    fn a_cd_extra_s_audio_ends_before_the_session_gap() {
        // The same audio, with track 4 a data track: MusicBrainz's ID for it
        // ends the audio 11400 sectors before the data track.
        let toc = Toc::new(
            vec![
                track(1, 0),
                track(2, 11_413),
                track(3, 25_024),
                data(4, 45_713),
            ],
            55_220,
        )
        .unwrap();
        assert_eq!(toc.audio_end(), 45_713 - SESSION_GAP);
        assert_eq!(toc.track_sectors(3), Some(25_024..34_313));
        assert_eq!(toc.track_sectors(4), None);
        assert_eq!(toc.musicbrainz_toc(), "1+3+34463+150+11563+25174");
        assert_eq!(toc.audio_sectors(), 0..34_313);
        assert_eq!(toc.to_cdtoc().to_string(), "3+96+2D2B+6256+B327+D84A");
        assert_eq!(
            toc.musicbrainz_id(),
            cdtoc::Toc::from_cdtoc("3+96+2D2B+6256+B327+D84A")
                .unwrap()
                .musicbrainz_id()
                .to_string()
        );
    }

    #[test]
    fn mixed_mode_audio_starts_after_the_data_track() {
        let toc = Toc::new(vec![data(1, 0), track(2, 20_000), track(3, 30_000)], 40_000).unwrap();
        assert_eq!(toc.audio_sectors(), 20_000..40_000);
        assert_eq!(toc.htoa(), None);
        assert_eq!(toc.to_cdtoc().kind(), cdtoc::TocKind::DataFirst);
    }

    #[test]
    fn audio_before_track_one_is_a_hidden_track() {
        let toc = Toc::new(vec![track(1, 2_250), track(2, 10_000)], 20_000).unwrap();
        assert_eq!(toc.htoa(), Some(0..2_250));
        assert_eq!(toc.audio_sectors(), 0..20_000);
    }

    #[test]
    fn impossible_tocs_are_refused() {
        let toc = |tracks, lead_out| Toc::new(tracks, lead_out).unwrap_err();
        assert_eq!(toc(vec![], 100), TocError::NoAudio);
        assert_eq!(toc(vec![data(1, 0)], 100), TocError::NoAudio);
        assert_eq!(
            toc(vec![track(1, 0), track(3, 50)], 100),
            TocError::Numbering { after: 1, found: 3 }
        );
        assert_eq!(
            toc(vec![track(0, 0)], 100),
            TocError::Numbering { after: 0, found: 0 }
        );
        assert_eq!(toc(vec![track(1, 0), track(2, 0)], 100), TocError::Order(2));
        assert_eq!(
            toc(vec![track(1, 0), track(2, 100)], 100),
            TocError::Order(2)
        );
        assert_eq!(
            toc(vec![track(1, 0), data(2, 50), track(3, 70)], 100),
            TocError::DataInside(2)
        );
        assert_eq!(
            toc(vec![data(1, 0), track(2, 50), data(3, 70)], 100),
            TocError::DataInside(3)
        );
        // A CD-Extra whose data track leaves no room for the session gap.
        assert_eq!(
            toc(vec![track(1, 0), track(2, 50), data(3, 11_420)], 12_000),
            TocError::Order(2)
        );
        let pregap = TocTrack {
            pregap: Some(60),
            ..track(2, 50)
        };
        assert_eq!(toc(vec![track(1, 0), pregap], 100), TocError::Pregap(2));
    }

    #[test]
    fn cancelling_is_seen_by_every_clone() {
        let cancel = Cancel::default();
        let other = cancel.clone();
        assert!(other.check().is_ok());
        cancel.cancel();
        assert!(matches!(other.check(), Err(ReadError::Cancelled)));
    }

    #[test]
    fn the_fastest_speed_is_asked_for_rounded_up() {
        // 48x is 8467 kB/s, which Linux sends as 48 * 177 = 8496.
        assert_eq!(times_for(8467), 48);
        assert_eq!(times_for(7056), 40);
        assert_eq!(times_for(177), 1);
        assert_eq!(times_for(1), 1);
        assert_eq!(times_for(u16::MAX), 370);
    }

    #[test]
    fn codes_are_checked() {
        assert!(is_mcn("1234567890128"));
        assert!(!is_mcn("0000000000000"));
        assert!(!is_mcn("123456789012"));
        assert!(is_isrc("XXTST2600001"));
        assert!(!is_isrc("000000000000"));
        assert!(!is_isrc("XX-TST-26-00001"));
    }
}
