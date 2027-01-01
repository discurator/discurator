//! Finding each track's pregap (its index 00) from the Q subchannel (#328).
//!
//! A drive's TOC gives each track's index 01, where its audio starts, but
//! not where its pregap starts. Only the subchannel says: every sector
//! carries 96 bytes of it, and its Q channel says which track and index the
//! sector is in. cdrdao reads it for the whole disc, which took minutes on
//! a real drive; [`find_pregaps`] reads a few sectors at a time near each
//! track's start instead.
//!
//! **Q frames.** A drive returns a sector's subchannel raw (READ CD's
//! "raw P-W"): 96 bytes, each holding one bit of each of the eight
//! channels, P in bit 7 and Q in bit 6. The Q channel is the 96 bit-6s,
//! twelve bytes: control and ADR; for ADR 1, the position, then the track,
//! the index, the time within the track (counting down to index 01 during
//! a pregap), a zero and the time from the start of the disc, all BCD; and
//! a CRC-16 (CCITT, stored inverted) over the first ten bytes. The other
//! ADRs (the MCN, the ISRC) say nothing about where they are. A frame whose
//! CRC fails, that isn't ADR 1, or whose BCD is malformed is skipped:
//! cdrdao counted 27 to 215 bad ones a track on one disc.
//!
//! **The search.** Between the starts of tracks n-1 and n, the frames say
//! track n-1 up to where n's pregap starts, and track n index 00 from
//! there: one boundary. [`find_pregaps`] keeps the latest sector known to
//! be in track n-1 and the earliest known to be in n's pregap (n's index
//! 01, at first), and reads [`WINDOW`] sectors at a time between them:
//!
//! 1. just before index 01, then four times as far back each read until a
//!    frame says track n-1 (most tracks have no pregap, or a short one, so
//!    the first read usually settles it);
//! 2. then halfway between the two, until they are at most [`SHORT`]
//!    sectors apart;
//! 3. then all of that at once, with a few sectors either side.
//!
//! It goes by the time from the start of the disc that each frame carries,
//! not by the sector it asked for, because a drive's subchannel can be a
//! few sectors off its audio. A read that tells it nothing new (its frames
//! bad or outside the interval) is tried again, wider, up to
//! [`MAX_STALE`] times; a track it can't settle in [`MAX_READS`] reads has
//! no pregap found, rather than a wrong one.
//!
//! A good frame with no position (an MCN or ISRC frame, about one in a
//! hundred) can fall right on the boundary, and then nothing says which
//! side it is on. It counts as the track before's, so the pregap starts at
//! the first frame that says track n index 00, as a scan of the positions
//! across the disc would have it. Its sector is the drive's lag, learnt from
//! the positions in the same read.
//!
//! Track 1 is left alone: what is before it is the hidden track one, which
//! the TOC already shows (`Toc::htoa`). So are a data track and the track
//! after one, whose gap is the CD-Extra session's.
//!
//! **ISRCs** (#958). A drive's READ SUB-CHANNEL can give a track the ISRC
//! of another, the last one it saw. [`confirm_isrcs`] checks every ISRC
//! that more than one track has against the track's own Q: from a second
//! into the track, [`ISRC_SPAN`] sectors at most, until a good ADR 3 frame
//! (at least one in a hundred, on a track that has an ISRC). The ISRC that
//! frame has is the track's, even when other tracks have it too: a disc can
//! give every track the same one. A track whose Q has none in that span has
//! none. Both engines' readers call it with the ISRCs their drive gave.

use std::collections::BTreeMap;

use super::{ReadError, Toc, TocTrack, TrackKind, is_isrc};

/// Bytes of raw P-W subchannel a sector.
pub const SUBCHANNEL_BYTES: usize = 96;

/// Sectors read at a time while looking for a boundary.
pub const WINDOW: u32 = 8;

/// The interval that is read whole, in sectors.
pub const SHORT: u32 = 32;

/// Sectors read either side of an interval or window, for a drive whose
/// subchannel is off its audio.
const MARGIN: u32 = 4;

/// Reads in a row that may tell nothing new before a track is given up.
pub const MAX_STALE: u32 = 4;

/// Reads a track may take.
pub const MAX_READS: u32 = 48;

/// A frame said to be at a sector this far from the ones read is taken to
/// be garbage that passed the CRC.
const SLACK: i64 = 75;

/// Where a disc's raw subchannel comes from: a drive, or a test's made-up
/// disc.
pub trait Subchannel {
    /// The raw P-W subchannel of `count` sectors from `start`,
    /// [`SUBCHANNEL_BYTES`] for each, as the drive gives it.
    fn read(&mut self, start: u32, count: u32) -> Result<Vec<u8>, ReadError>;
}

/// One sector's Q frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frame {
    /// A good ADR 1 frame: where it is.
    Position(Position),
    /// A good frame with no position: the MCN or an ISRC.
    Other,
    /// A frame whose CRC fails, or whose position is malformed.
    Bad,
}

impl Frame {
    /// The frame in one sector's raw P-W subchannel.
    pub fn read(raw: &[u8]) -> Self {
        let q = q_channel(raw);
        if !crc16(&q[..10]) != u16::from_be_bytes([q[10], q[11]]) {
            return Frame::Bad;
        }
        if q[0] & 0x0f != 1 {
            return Frame::Other;
        }
        position(&q).map_or(Frame::Bad, Frame::Position)
    }
}

/// A sector's position, from a good ADR 1 Q frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub track: u8,
    pub index: u8,
    /// The time within the track, in sectors: counting up from index 01,
    /// and down to it during the pregap.
    pub relative: u32,
    /// The sector, counted as the TOC counts them: the disc's time less
    /// two seconds.
    pub sector: i64,
}

/// The Q channel of one sector's raw P-W subchannel: bit 6 of each byte.
pub fn q_channel(raw: &[u8]) -> [u8; 12] {
    let mut q = [0u8; 12];
    for (bit, byte) in raw.iter().take(SUBCHANNEL_BYTES).enumerate() {
        if byte & 0x40 != 0 {
            q[bit / 8] |= 0x80 >> (bit % 8);
        }
    }
    q
}

/// CRC-16 CCITT (polynomial 0x1021, from 0), as the Q channel's.
pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
            if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

/// The position a Q channel gives, if its CRC holds, it is ADR 1, and its
/// numbers are well-formed BCD.
pub fn position(q: &[u8; 12]) -> Option<Position> {
    if !crc16(&q[..10]) != u16::from_be_bytes([q[10], q[11]]) || q[0] & 0x0f != 1 {
        return None;
    }
    let bcd =
        |byte: u8| (byte >> 4 < 10 && byte & 0x0f < 10).then(|| (byte >> 4) * 10 + (byte & 0x0f));
    let time = |m: u8, s: u8, f: u8| {
        let (m, s, f) = (bcd(m)?, bcd(s)?, bcd(f)?);
        (s < 60 && f < 75).then(|| (u32::from(m) * 60 + u32::from(s)) * 75 + u32::from(f))
    };
    let track = bcd(q[1]).filter(|&track| track >= 1)?;
    Some(Position {
        track,
        index: bcd(q[2])?,
        relative: time(q[3], q[4], q[5])?,
        sector: i64::from(time(q[7], q[8], q[9])?) - 150,
    })
}

/// The ISRC a Q channel gives, if its CRC holds, it is ADR 3 and it is
/// well-formed: five 6-bit characters (digits 00h-09h, letters 11h-2Ah),
/// two zero bits, then seven BCD digits, in bytes 1 to 8.
pub fn isrc(q: &[u8; 12]) -> Option<String> {
    if !crc16(&q[..10]) != u16::from_be_bytes([q[10], q[11]]) || q[0] & 0x0f != 3 {
        return None;
    }
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&q[1..9]);
    let bits = u64::from_be_bytes(bytes);
    let mut isrc = String::with_capacity(12);
    for at in 0..5 {
        let six = ((bits >> (58 - 6 * at)) & 0x3f) as u8;
        isrc.push(match six {
            0x00..=0x09 => char::from(b'0' + six),
            0x11..=0x2a => char::from(b'A' + six - 0x11),
            _ => return None,
        });
    }
    for at in 0..7 {
        let digit = ((bits >> (28 - 4 * at)) & 0x0f) as u8;
        if digit > 9 {
            return None;
        }
        isrc.push(char::from(b'0' + digit));
    }
    is_isrc(&isrc).then_some(isrc)
}

/// What [`find_pregaps`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pregaps {
    /// Where each track's pregap starts, for each track that has one.
    pub starts: BTreeMap<u8, u32>,
    /// The tracks it looked at and couldn't settle, with why.
    pub unknown: BTreeMap<u8, String>,
    /// The reads it made.
    pub reads: u32,
}

/// Find the pregap of every track of `toc` that can have one (see the
/// module's docs) from `source`. It fails only if the first read does,
/// since then the drive can't read the subchannel at all; a read failing
/// later leaves that track unknown.
pub fn find_pregaps(source: &mut dyn Subchannel, toc: &Toc) -> Result<Pregaps, ReadError> {
    let mut found = Pregaps::default();
    for pair in toc.tracks().windows(2) {
        let (previous, track) = (&pair[0], &pair[1]);
        if previous.kind != TrackKind::Audio || track.kind != TrackKind::Audio {
            continue;
        }
        let mut search = Search::new(track.number, previous.start, track.start, toc.lead_out());
        match search.run(source) {
            Ok(Some(start)) => {
                found.starts.insert(track.number, start);
            }
            Ok(None) => {}
            Err(Unsettled::Read(error)) if found.reads == 0 && search.reads == 1 => {
                return Err(error);
            }
            Err(error) => {
                found.unknown.insert(track.number, error.to_string());
            }
        }
        found.reads += search.reads;
    }
    Ok(found)
}

/// `toc` with the pregaps `source`, a drive's subchannel, gives: what
/// [`find_pregaps`] found, logged at debug with how many reads it took and
/// how long; a warning for each track it couldn't settle, and for a drive
/// that can't read the subchannel at all, whose TOC stays as it was. Both
/// engines' readers call it when they open a drive (`device`).
pub fn with_pregaps(source: &mut dyn Subchannel, toc: Toc, device: &str) -> Toc {
    let started = std::time::Instant::now();
    let found = match find_pregaps(source, &toc) {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!(
                device,
                %error,
                "the drive can't read the subchannel, so the pregaps aren't known"
            );
            return toc;
        }
    };
    for (track, why) in &found.unknown {
        tracing::warn!(device, track, why, "couldn't find the track's pregap");
    }
    let lengths: Vec<String> = found
        .starts
        .iter()
        .filter_map(|(&number, &pregap)| {
            let start = toc.track(number)?.start;
            Some(format!("{number}: {}", crate::staging::msf(start - pregap)))
        })
        .collect();
    tracing::debug!(
        device,
        reads = found.reads,
        took = ?started.elapsed(),
        pregaps = %lengths.join(", "),
        "found the pregaps"
    );
    let tracks = toc
        .tracks()
        .iter()
        .map(|track| TocTrack {
            pregap: found.starts.get(&track.number).copied().or(track.pregap),
            ..track.clone()
        })
        .collect();
    match Toc::new(tracks, toc.lead_out()) {
        Ok(with) => with,
        Err(error) => {
            tracing::warn!(device, %error, "the pregaps found don't fit the TOC");
            toc
        }
    }
}

/// Sectors of a track's Q read at most for its ISRC: four seconds, the
/// shortest a track may be, with four ISRC frames in it if it has one.
pub const ISRC_SPAN: u32 = 300;

/// Sectors read at a time for an ISRC.
const ISRC_CHUNK: u32 = 50;

/// Sectors into a track its ISRC is looked for from: clear of the track
/// before's frames, even from a drive whose subchannel lags.
const ISRC_SKIP: u32 = 75;

/// The tracks whose ISRC another track has too.
pub fn repeated_isrcs(isrcs: &BTreeMap<u8, String>) -> Vec<u8> {
    isrcs
        .iter()
        .filter(|(track, isrc)| {
            isrcs
                .iter()
                .any(|(other, same)| other != *track && same == *isrc)
        })
        .map(|(track, _)| *track)
        .collect()
}

/// The ISRC in audio track `number`'s own Q, if a good ADR 3 frame is in
/// the first [`ISRC_SPAN`] sectors read (see the module's docs), with the
/// sectors read.
pub fn track_isrc(
    source: &mut dyn Subchannel,
    toc: &Toc,
    number: u8,
) -> Result<(Option<String>, u32), ReadError> {
    let Some(sectors) = toc.track_sectors(number) else {
        return Ok((None, 0));
    };
    // The next track's pregap, when it is known, is that track's.
    let end = number
        .checked_add(1)
        .and_then(|next| toc.track(next))
        .and_then(|next| next.pregap)
        .unwrap_or(sectors.end)
        .min(sectors.end)
        .saturating_sub(2 * MARGIN);
    let start = sectors.start + ISRC_SKIP.min(end.saturating_sub(sectors.start) / 4);
    let end = end.min(start + ISRC_SPAN);
    let mut at = start;
    while at < end {
        let count = ISRC_CHUNK.min(end - at);
        let raw = source.read(at, count)?;
        at += count;
        if let Some(found) = raw
            .as_chunks::<SUBCHANNEL_BYTES>()
            .0
            .iter()
            .find_map(|sector| isrc(&q_channel(sector)))
        {
            return Ok((Some(found), at - start));
        }
    }
    Ok((None, at - start))
}

/// `isrcs`, a drive's answers, with each one that more than one track has
/// checked against the track's own Q (see the module's docs): what the Q
/// has replaces it, and a track whose Q has none, or that can't be read,
/// has none. Each check is logged at debug, for `device`. Only a disc gone
/// from the drive fails it.
pub fn confirm_isrcs(
    source: &mut dyn Subchannel,
    toc: &Toc,
    mut isrcs: BTreeMap<u8, String>,
    device: &str,
) -> Result<BTreeMap<u8, String>, ReadError> {
    for number in repeated_isrcs(&isrcs) {
        let drive = isrcs.remove(&number);
        match track_isrc(source, toc, number) {
            Ok((q, read)) => {
                tracing::debug!(
                    device,
                    track = number,
                    drive,
                    q,
                    read,
                    "the drive gave this track's ISRC for another too: read the track's Q"
                );
                if let Some(q) = q {
                    isrcs.insert(number, q);
                }
            }
            Err(ReadError::NoDisc) => return Err(ReadError::NoDisc),
            Err(error) => {
                tracing::debug!(
                    device,
                    track = number,
                    drive,
                    %error,
                    "the drive gave this track's ISRC for another too, and its Q can't be read"
                );
            }
        }
    }
    Ok(isrcs)
}

/// Why a track's pregap wasn't found.
#[derive(Debug, thiserror::Error)]
enum Unsettled {
    #[error("{0}")]
    Read(ReadError),
    #[error("{MAX_STALE} reads in a row told nothing new")]
    Stale,
    #[error("not settled in {MAX_READS} reads")]
    TooManyReads,
}

/// The search for one track's pregap (see the module's docs).
struct Search {
    track: u8,
    /// The track's index 01.
    start: u32,
    /// The disc's lead-out, which reads stay before.
    lead_out: u32,
    /// The latest sector known to be in the track before.
    before: u32,
    /// The earliest sector known to be in this track (its pregap, or its
    /// index 01).
    after: u32,
    /// Still stepping back from index 01, this far at the next read.
    step: Option<u32>,
    stale: u32,
    reads: u32,
}

impl Search {
    fn new(track: u8, previous: u32, start: u32, lead_out: u32) -> Self {
        Self {
            track,
            start,
            lead_out,
            before: previous,
            after: start,
            step: Some(WINDOW),
            stale: 0,
            reads: 0,
        }
    }

    /// Where the pregap starts, or `None` without one.
    fn run(&mut self, source: &mut dyn Subchannel) -> Result<Option<u32>, Unsettled> {
        while self.after - self.before > 1 {
            if self.reads == MAX_READS {
                return Err(Unsettled::TooManyReads);
            }
            let (from, to) = self.next();
            // Wider each time a read told nothing. The margins may reach
            // past the interval, since the drive's frames may be off.
            let margin = MARGIN << self.stale;
            let from = from.saturating_sub(margin);
            let to = (to + margin).min(self.lead_out);
            self.reads += 1;
            let raw = source.read(from, to - from).map_err(Unsettled::Read)?;
            let frames: Vec<Frame> = raw
                .as_chunks::<SUBCHANNEL_BYTES>()
                .0
                .iter()
                .map(|raw| Frame::read(raw))
                .collect();
            if self.learn(from, &frames) {
                self.stale = 0;
            } else {
                self.stale += 1;
                if self.stale == MAX_STALE {
                    return Err(Unsettled::Stale);
                }
            }
        }
        Ok((self.after < self.start).then_some(self.after))
    }

    /// The sectors to read next, before the margins.
    fn next(&mut self) -> (u32, u32) {
        let gap = self.after - self.before - 1;
        if gap <= SHORT {
            return (self.before + 1, self.after);
        }
        let from = match self.step {
            Some(step) => self.after.saturating_sub(step).max(self.before + 1),
            None => self.before + 1 + (gap - WINDOW) / 2,
        };
        (from, (from + WINDOW).min(self.after))
    }

    /// Narrow the interval by what `frames`, read from `from`, say; whether
    /// they did.
    fn learn(&mut self, from: u32, frames: &[Frame]) -> bool {
        let (before, after) = (self.before, self.after);
        let near = i64::from(from) - SLACK..i64::from(from) + frames.len() as i64 + SLACK;
        let positions = frames
            .iter()
            .enumerate()
            .filter_map(|(at, frame)| match frame {
                Frame::Position(position) if near.contains(&position.sector) => {
                    Some((at, *position))
                }
                _ => None,
            });
        // How far the drive's frames are from the sectors asked for: the
        // commonest distance in this read.
        let mut lags: BTreeMap<i64, u32> = BTreeMap::new();
        for (at, position) in positions.clone() {
            *lags
                .entry(position.sector - i64::from(from) - at as i64)
                .or_default() += 1;
        }
        let lag = lags
            .into_iter()
            .max_by_key(|&(_, count)| count)
            .map(|(lag, _)| lag);
        for (_, position) in positions {
            let Ok(sector) = u32::try_from(position.sector) else {
                continue;
            };
            if sector <= self.before || sector >= self.after {
                continue;
            }
            if position.track + 1 == self.track {
                self.before = sector;
                self.step = None;
            } else if position.track == self.track && position.index == 0 {
                self.after = sector;
            }
        }
        if let Some(step) = self.step.as_mut()
            && self.after < after
        {
            *step = step.saturating_mul(4);
        }
        // Good frames without a position, between the two, count as the
        // track before's (see the module's docs).
        if let Some(lag) = lag {
            let mut other = (self.before + 1..self.after).map(|sector| {
                usize::try_from(i64::from(sector) - lag - i64::from(from))
                    .ok()
                    .and_then(|at| frames.get(at))
                    == Some(&Frame::Other)
            });
            if other.all(|other| other) {
                self.before = self.after - 1;
            }
        }
        (self.before, self.after) != (before, after)
    }
}

#[cfg(test)]
pub mod tests {
    use std::collections::BTreeSet;

    use super::*;

    /// The raw P-W subchannel a real disc of `toc` would have, with bad
    /// frames where a test says. It goes by the TOC's pregaps.
    pub struct Pressed {
        toc: Toc,
        /// Sectors whose frame fails its CRC on every read.
        pub bad: BTreeSet<u32>,
        /// Sectors whose frame fails this many more reads.
        pub flaky: BTreeMap<u32, u32>,
        /// The drive returns the frame of the sector this much later than
        /// the one asked for.
        pub lag: i64,
        /// Every hundred sectors, at this many past the hundred, an ADR 2
        /// (MCN) frame.
        pub mcn_at: u32,
        /// What it has been asked for.
        pub reads: Vec<(u32, u32)>,
    }

    impl Pressed {
        pub fn new(toc: Toc) -> Self {
            Self {
                toc,
                bad: BTreeSet::new(),
                flaky: BTreeMap::new(),
                lag: 0,
                // Off every boundary of [`disc`]'s.
                mcn_at: 50,
                reads: Vec::new(),
            }
        }

        /// The Q channel of `sector`, as pressed.
        pub fn q(&self, sector: u32) -> [u8; 12] {
            let mut q = [0u8; 12];
            if sector % 100 == self.mcn_at {
                q[0] = 0x02;
                q[1..8].copy_from_slice(&[0x12, 0x34, 0x56, 0x78, 0x90, 0x12, 0x80]);
            } else {
                let tracks = self.toc.tracks();
                let track = tracks
                    .iter()
                    .rev()
                    .find(|track| track.pregap.unwrap_or(track.start) <= sector)
                    .unwrap_or(&tracks[0]);
                let (index, relative) = if sector >= track.start {
                    (1, sector - track.start)
                } else {
                    (0, track.start - sector)
                };
                q[0] = 0x01 | if track.pre_emphasis { 0x10 } else { 0 };
                q[1] = bcd(track.number);
                q[2] = bcd(index);
                q[3..6].copy_from_slice(&msf(relative));
                q[7..10].copy_from_slice(&msf(sector + 150));
            }
            let crc = !crc16(&q[..10]);
            q[10..12].copy_from_slice(&crc.to_be_bytes());
            q
        }
    }

    fn bcd(value: u8) -> u8 {
        ((value / 10) << 4) | (value % 10)
    }

    fn msf(sectors: u32) -> [u8; 3] {
        let seconds = sectors / 75;
        [
            bcd((seconds / 60) as u8),
            bcd((seconds % 60) as u8),
            bcd((sectors % 75) as u8),
        ]
    }

    /// The raw P-W bytes for a Q channel, with P set.
    pub fn raw(q: &[u8; 12]) -> [u8; SUBCHANNEL_BYTES] {
        let mut raw = [0x80u8; SUBCHANNEL_BYTES];
        for (bit, byte) in raw.iter_mut().enumerate() {
            if q[bit / 8] & (0x80 >> (bit % 8)) != 0 {
                *byte |= 0x40;
            }
            // Something in R-W, which the Q channel must ignore.
            *byte |= (bit as u8) & 0x3f;
        }
        raw
    }

    impl Subchannel for Pressed {
        fn read(&mut self, start: u32, count: u32) -> Result<Vec<u8>, ReadError> {
            assert!(count > 0 && start + count <= self.toc.lead_out());
            self.reads.push((start, count));
            let mut out = Vec::new();
            for asked in start..start + count {
                let sector = (i64::from(asked) + self.lag)
                    .clamp(0, i64::from(self.toc.lead_out()) - 1)
                    as u32;
                let mut q = self.q(sector);
                let flaky = self.flaky.get_mut(&sector).filter(|times| **times > 0);
                let bad = self.bad.contains(&sector) || flaky.is_some();
                if let Some(times) = flaky {
                    *times -= 1;
                }
                if bad {
                    q[4] ^= 0x01;
                }
                out.extend(raw(&q));
            }
            Ok(out)
        }
    }

    /// The disc of #328, When Dream and Day Unite as cdrdao read it, with
    /// made-up lengths: its pregaps are cdrdao's, in sectors.
    pub const PREGAPS: [(u8, u32); 6] = [
        (2, 75 + 63),
        (3, 60),
        (4, 5 * 75 + 48),
        (5, 75 + 70),
        (6, 75 + 35),
        (8, 75 + 23),
    ];

    /// An eight-track disc with [`PREGAPS`], tracks of `length` sectors
    /// from index 01 to index 01 starting at `first`.
    pub fn disc(first: u32, length: u32) -> Toc {
        let tracks = (1..=8u8)
            .map(|number| {
                let start = first + u32::from(number - 1) * length;
                let pregap = PREGAPS
                    .iter()
                    .find(|(track, _)| *track == number)
                    .map(|(_, gap)| start - gap);
                TocTrack {
                    number,
                    start,
                    kind: TrackKind::Audio,
                    pre_emphasis: number == 3,
                    pregap,
                }
            })
            .collect();
        Toc::new(tracks, first + 8 * length).unwrap()
    }

    /// `toc` as a drive's TOC has it: without pregaps.
    pub fn without_pregaps(toc: &Toc) -> Toc {
        let tracks = toc
            .tracks()
            .iter()
            .map(|track| TocTrack {
                pregap: None,
                ..track.clone()
            })
            .collect();
        Toc::new(tracks, toc.lead_out()).unwrap()
    }

    /// The pregaps `toc` has, as [`Pregaps::starts`].
    pub fn starts(toc: &Toc) -> BTreeMap<u8, u32> {
        toc.tracks()
            .iter()
            .skip(1)
            .filter_map(|track| track.pregap.map(|pregap| (track.number, pregap)))
            .collect()
    }

    #[test]
    fn an_isrc_frame_reads_back_and_a_bad_one_doesn_t() {
        // ZZX990000001 as an ADR 3 frame: Z (2Ah), Z, X (28h), 9, 9, two
        // zero bits, then the digits 0000001.
        let mut q = [
            0x03, 0xaa, 0xaa, 0x09, 0x24, 0x00, 0x00, 0x00, 0x10, 0x42, 0, 0,
        ];
        let crc = !crc16(&q[..10]);
        q[10..12].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(isrc(&q_channel(&raw(&q))).as_deref(), Some("ZZX990000001"));
        assert_eq!(position(&q), None);
        let mut bad = q;
        bad[4] ^= 0x01;
        assert_eq!(isrc(&bad), None, "its CRC fails");
        let mut adr1 = q;
        adr1[0] = 0x01;
        let crc = !crc16(&adr1[..10]);
        adr1[10..12].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(isrc(&adr1), None, "not ADR 3");
    }

    #[test]
    fn q_frames_read_back_with_their_crc() {
        let toc = disc(0, 1_000);
        let pressed = Pressed::new(toc);
        // Track 2's pregap: 138 sectors before 1000, counting down.
        let q = pressed.q(900);
        assert_eq!(
            position(&q_channel(&raw(&q))),
            Some(Position {
                track: 2,
                index: 0,
                relative: 100,
                sector: 900
            })
        );
        assert_eq!(
            position(&q_channel(&raw(&pressed.q(1_234)))),
            Some(Position {
                track: 2,
                index: 1,
                relative: 234,
                sector: 1_234
            })
        );
        // A known CRC: CCITT from 0 over "123456789" is 0x31C3.
        assert_eq!(crc16(b"123456789"), 0x31c3);
        let mut bad = q;
        bad[9] ^= 0x10;
        assert_eq!(position(&bad), None);
        // ADR 2 (the MCN) has no position.
        assert_eq!(position(&pressed.q(150)), None);
        assert_eq!(Frame::read(&raw(&pressed.q(150))), Frame::Other);
        assert_eq!(Frame::read(&raw(&bad)), Frame::Bad);
        // Nor has malformed BCD, even with its CRC right.
        let mut malformed = q;
        malformed[8] = 0x7a;
        let crc = !crc16(&malformed[..10]);
        malformed[10..12].copy_from_slice(&crc.to_be_bytes());
        assert_eq!(position(&malformed), None);
    }

    #[test]
    fn the_pregaps_are_found_in_a_few_reads() {
        let toc = disc(0, 9_000);
        let mut pressed = Pressed::new(toc.clone());
        let found = find_pregaps(&mut pressed, &without_pregaps(&toc)).unwrap();
        assert_eq!(found.unknown, BTreeMap::new(), "{:?}", pressed.reads);
        assert_eq!(found.starts, starts(&toc));
        // A read for a track without a pregap; a dozen or so with one.
        assert!(found.reads <= 2 + 6 * 12, "{} reads", found.reads);
        assert_eq!(found.reads as usize, pressed.reads.len());
        // A few sectors a read, nowhere near the whole disc.
        let sectors: u32 = pressed.reads.iter().map(|(_, count)| count).sum();
        assert!(sectors < 1_000, "{sectors} sectors read");
    }

    #[test]
    fn bad_frames_and_a_lagging_drive_don_t_move_the_boundary() {
        let toc = disc(0, 9_000);
        let mut pressed = Pressed::new(toc.clone());
        // About one frame in a hundred bad, as cdrdao found; every frame at
        // and around each boundary bad on its first two reads; and the
        // drive's subchannel two sectors behind its audio.
        let mut seed = 0x2545_f491_u32;
        for sector in 0..toc.lead_out() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            if seed.is_multiple_of(100) {
                pressed.bad.insert(sector);
            }
        }
        for track in toc.tracks() {
            let edge = track.pregap.unwrap_or(track.start);
            for sector in edge.saturating_sub(2)..edge + 2 {
                pressed.bad.remove(&sector);
                pressed.flaky.insert(sector, 2);
            }
        }
        pressed.lag = 2;
        let found = find_pregaps(&mut pressed, &without_pregaps(&toc)).unwrap();
        assert_eq!(found.starts, starts(&toc));
        assert_eq!(found.unknown, BTreeMap::new());
        assert!(found.reads <= 2 + 6 * 20, "{} reads", found.reads);
    }

    #[test]
    fn a_boundary_that_never_reads_is_unknown_rather_than_wrong() {
        let toc = disc(0, 9_000);
        let mut pressed = Pressed::new(toc.clone());
        // Track 4's pregap starts at 26577: its frame and the one before
        // never read.
        let edge = toc.track(4).unwrap().pregap.unwrap();
        pressed.bad.extend([edge - 1, edge]);
        let found = find_pregaps(&mut pressed, &without_pregaps(&toc)).unwrap();
        let mut expected = starts(&toc);
        expected.remove(&4);
        assert_eq!(found.starts, expected);
        assert_eq!(
            found.unknown.keys().copied().collect::<Vec<_>>(),
            [4],
            "{:?}",
            found.unknown
        );
    }

    #[test]
    fn an_mcn_frame_on_the_boundary_counts_as_the_track_before_s() {
        let toc = disc(0, 9_000);
        let mut pressed = Pressed::new(toc.clone());
        // Track 4's pregap starts at 26577, where the MCN frame is.
        let edge = toc.track(4).unwrap().pregap.unwrap();
        pressed.mcn_at = edge % 100;
        pressed.lag = -1;
        let found = find_pregaps(&mut pressed, &without_pregaps(&toc)).unwrap();
        let mut expected = starts(&toc);
        expected.insert(4, edge + 1);
        assert_eq!(found.starts, expected);
        assert_eq!(found.unknown, BTreeMap::new());
    }

    #[test]
    fn a_hidden_track_one_and_data_tracks_are_left_alone() {
        let toc = disc(1_500, 9_000);
        assert_eq!(toc.htoa(), Some(0..1_500));
        let mut pressed = Pressed::new(toc.clone());
        let found = find_pregaps(&mut pressed, &without_pregaps(&toc)).unwrap();
        assert_eq!(found.starts, starts(&toc));
        assert!(pressed.reads.iter().all(|(start, _)| start + 64 >= 1_500));

        // A CD-Extra: nothing is read for the data track or its gap.
        let mut tracks = toc.tracks().to_vec();
        tracks[7].kind = TrackKind::Data;
        tracks[7].start += 20_000;
        tracks[7].pregap = None;
        let pressed_toc = Toc::new(tracks.clone(), toc.lead_out() + 20_000).unwrap();
        let extra = without_pregaps(&pressed_toc);
        let mut pressed = Pressed::new(pressed_toc);
        let found = find_pregaps(&mut pressed, &extra).unwrap();
        let mut expected = starts(&toc);
        expected.remove(&8);
        assert_eq!(found.starts, expected);
        let track7 = extra.track(7).unwrap().start;
        assert!(
            pressed
                .reads
                .iter()
                .all(|(start, count)| start + count < track7 + 64)
        );
    }

    /// A drive that can't read the subchannel.
    struct Refusing;

    impl Subchannel for Refusing {
        fn read(&mut self, _start: u32, _count: u32) -> Result<Vec<u8>, ReadError> {
            Err(ReadError::Drive("ILLEGAL REQUEST".to_owned()))
        }
    }

    #[test]
    fn a_drive_that_can_t_read_the_subchannel_fails_at_once() {
        let toc = without_pregaps(&disc(0, 9_000));
        assert!(matches!(
            find_pregaps(&mut Refusing, &toc),
            Err(ReadError::Drive(_))
        ));
    }
}
