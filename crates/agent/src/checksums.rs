//! AccurateRip and CTDB checksums of ripped tracks (ADR 0003), and the same
//! checksums at other pressing offsets.
//!
//! **AccurateRip** keeps two checksums per track. Both are sums over the
//! track's stereo samples, each read as one little-endian 32-bit word and
//! multiplied by its position in the track counting from 1: v1 adds the low
//! 32 bits of each product, v2 the low and the high 32 bits. Neither counts
//! the disc's first five sectors but one sample (2939 samples) or its last
//! five (2940), which drives can't all read; that is the first and last
//! track's business.
//!
//! **CTDB** keeps a plain CRC32 of each track's audio bytes, leaving out the
//! disc's first ten sectors and its last ten plus what makes the disc's
//! length a multiple of ten sectors: its parity data works in strides of ten
//! sectors.
//!
//! The maths follows riprip (`riprip_core/src/chk.rs`, by Blobfolio, WTFPL,
//! <https://github.com/Blobfolio/riprip>), and the edges follow CUETools
//! (`CUETools.AccurateRip/AccurateRip.cs`), whose own test vectors the tests
//! below reproduce.
//!
//! **Pressing offsets.** Pressings of one disc can differ by a constant
//! shift of the audio: a database's checksums from another pressing match
//! this rip's audio shifted by that many samples. [`Checksummer`] keeps each
//! track's first and last few thousand samples along with its checksums, so
//! [`DiscChecksums`] can work out a track's AccurateRip v1 and CTDB checksums
//! at any shift within [`OFFSET_RANGE`] samples, as CUETools does, without
//! holding the disc's audio: v1 is linear in the multipliers, so a shift is
//! the sums over the track's middle, corrected, plus the two ends; a CRC32
//! of the middle combines with the ends'. v2 isn't linear, so it can't be
//! worked out from the ends: [`DiscChecksums::accuraterip_v2_at`] works it
//! out at one shift from the track's whole audio, which the caller reads
//! again (#673). A shift past a track's ends takes samples from the track
//! next to it, and is only checked when that track was ripped too.

use std::ops::RangeInclusive;

use discurator_protocol::TrackChecksums;

use crate::{
    disc::{SAMPLE_BYTES, SECTOR_SAMPLES, Toc},
    rip::{HTOA, RippedTrack, TrackOutput},
};

/// Samples AccurateRip leaves out at the start of the disc: five sectors
/// but one.
pub const ACCURATERIP_SKIP_START: usize = 5 * SECTOR_SAMPLES as usize - 1;
/// Samples AccurateRip leaves out at the end of the disc: five sectors.
pub const ACCURATERIP_SKIP_END: usize = 5 * SECTOR_SAMPLES as usize;
/// Samples CTDB leaves out at the start of the disc, and at least as many at
/// its end: ten sectors, its parity stride.
pub const CTDB_SKIP: usize = 10 * SECTOR_SAMPLES as usize;
/// How far, in samples either way, another pressing's checksums are looked
/// for: what the first track's AccurateRip skip leaves room for, as in
/// CUETools.
pub const OFFSET_RANGE: i32 = ACCURATERIP_SKIP_START as i32;

const RANGE: usize = OFFSET_RANGE as usize;
/// The samples kept from a track's start and end, for checking it, and the
/// tracks next to it, at other offsets: the most either database leaves out
/// there, and the furthest shift.
const HEAD: usize = CTDB_SKIP + RANGE;
const TAIL: usize = 2 * CTDB_SKIP - SECTOR_SAMPLES as usize + RANGE;

/// The AccurateRip v1 and v2 checksums of a track's audio (16-bit stereo,
/// little-endian), leaving out its first `skip_start` and last `skip_end`
/// samples.
pub fn accuraterip(audio: &[u8], skip_start: usize, skip_end: usize) -> (u32, u32) {
    let end = (audio.len() / SAMPLE_BYTES).saturating_sub(skip_end);
    let mut v1 = 0_u32;
    let mut v2 = 0_u32;
    for (index, sample) in audio
        .as_chunks::<SAMPLE_BYTES>()
        .0
        .iter()
        .enumerate()
        .take(end)
        .skip(skip_start)
    {
        let product = u64::from(word(sample)) * (index as u64 + 1);
        v1 = v1.wrapping_add(product as u32);
        v2 = v2
            .wrapping_add(product as u32)
            .wrapping_add((product >> 32) as u32);
    }
    (v1, v2)
}

/// The CRC32 of a track's audio, leaving out its first `skip_start` and
/// last `skip_end` samples: CTDB's checksum, with its skips.
pub fn crc32(audio: &[u8], skip_start: usize, skip_end: usize) -> u32 {
    let end = (audio.len() / SAMPLE_BYTES).saturating_sub(skip_end);
    let start = skip_start.min(end);
    crc32fast::hash(&audio[start * SAMPLE_BYTES..end * SAMPLE_BYTES])
}

fn word(sample: &[u8]) -> u32 {
    u32::from_le_bytes(sample.try_into().expect("a sample is four bytes"))
}

/// Where a track is on the disc, for what the databases leave out at the
/// disc's ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Position {
    first: bool,
    last: bool,
    /// The disc's audio, in samples, from the first audio track's start.
    disc_samples: u64,
}

impl Position {
    fn accuraterip(self) -> (usize, usize) {
        (
            if self.first {
                ACCURATERIP_SKIP_START
            } else {
                0
            },
            if self.last { ACCURATERIP_SKIP_END } else { 0 },
        )
    }

    fn ctdb(self) -> (usize, usize) {
        let rest = (self.disc_samples % CTDB_SKIP as u64) as usize;
        (
            if self.first { CTDB_SKIP } else { 0 },
            if self.last { CTDB_SKIP + rest } else { 0 },
        )
    }
}

/// Checksums each track as it is ripped: a [`TrackOutput`]. Its
/// [`finish`](Self::finish) is what the databases' answers are checked
/// against.
#[derive(Debug)]
pub struct Checksummer {
    /// The disc's audio tracks' numbers, in order.
    audio: Vec<u8>,
    disc_samples: u64,
    tracks: Vec<Checksummed>,
}

impl Checksummer {
    pub fn new(toc: &Toc) -> Self {
        let audio: Vec<u8> = toc.audio_tracks().map(|track| track.number).collect();
        let first = toc.audio_tracks().next().expect("a TOC has audio").start;
        Self {
            audio,
            disc_samples: u64::from(toc.audio_end() - first) * SECTOR_SAMPLES,
            tracks: Vec::new(),
        }
    }

    /// Checksum one track's audio, as ripped.
    pub fn add(&mut self, number: u8, audio: &[u8], clean: bool) -> anyhow::Result<()> {
        let index = self
            .audio
            .iter()
            .position(|&audio| audio == number)
            .ok_or_else(|| anyhow::anyhow!("track {number} isn't an audio track on the disc"))?;
        anyhow::ensure!(
            audio.len().is_multiple_of(SAMPLE_BYTES),
            "track {number}'s audio isn't whole samples"
        );
        let position = Position {
            first: index == 0,
            last: index + 1 == self.audio.len(),
            disc_samples: self.disc_samples,
        };
        let samples = audio.len() / SAMPLE_BYTES;
        let (ar_start, ar_end) = position.accuraterip();
        let (accuraterip_v1, accuraterip_v2) = accuraterip(audio, ar_start, ar_end);
        let (ctdb_start, ctdb_end) = position.ctdb();
        let head = samples.min(HEAD);
        let tail = samples.min(TAIL);
        self.tracks.push(Checksummed {
            number,
            index,
            checksums: TrackChecksums {
                accuraterip_v1,
                accuraterip_v2,
                ctdb: crc32(audio, ctdb_start, ctdb_end),
            },
            clean,
            samples,
            position,
            head: audio[..head * SAMPLE_BYTES].to_vec(),
            tail: audio[(samples - tail) * SAMPLE_BYTES..].to_vec(),
            accuraterip_middle: middle(samples, position.accuraterip()).map(|middle| {
                let mut sums = Sums::default();
                for index in middle {
                    sums.add(
                        index as i64,
                        word(&audio[index * SAMPLE_BYTES..][..SAMPLE_BYTES]),
                    );
                }
                sums
            }),
            ctdb_middle: middle(samples, position.ctdb()).map(|middle| {
                let mut crc = crc32fast::Hasher::new();
                crc.update(&audio[middle.start * SAMPLE_BYTES..middle.end * SAMPLE_BYTES]);
                crc
            }),
        });
        Ok(())
    }

    pub fn finish(self) -> DiscChecksums {
        DiscChecksums {
            tracks: self.tracks,
        }
    }
}

impl TrackOutput for Checksummer {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        // Neither database has checksums for a hidden track one.
        if track.report.number == HTOA {
            return Ok(());
        }
        self.add(
            track.report.number,
            &track.audio,
            track.report.problems.is_empty(),
        )
    }
}

/// The samples of a track that every shift within [`OFFSET_RANGE`] keeps,
/// given what the databases skip at its ends, if there are any.
fn middle(
    samples: usize,
    (skip_start, skip_end): (usize, usize),
) -> Option<std::ops::Range<usize>> {
    let start = skip_start + RANGE;
    let end = samples.checked_sub(skip_end + RANGE)?;
    (start <= end).then_some(start..end)
}

/// Sums of samples, and of samples times their position counting from 1,
/// modulo 2³², as AccurateRip v1 adds them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sums {
    plain: u32,
    weighted: u32,
}

impl Sums {
    fn add(&mut self, index: i64, sample: u32) {
        self.plain = self.plain.wrapping_add(sample);
        // Modulo 2³², a negative position works as well as any.
        self.weighted = self
            .weighted
            .wrapping_add(sample.wrapping_mul((index + 1) as u32));
    }

    fn plus(self, other: Self) -> Self {
        Self {
            plain: self.plain.wrapping_add(other.plain),
            weighted: self.weighted.wrapping_add(other.weighted),
        }
    }

    fn minus(self, other: Self) -> Self {
        Self {
            plain: self.plain.wrapping_sub(other.plain),
            weighted: self.weighted.wrapping_sub(other.weighted),
        }
    }
}

/// One ripped track's checksums, and what it takes to check it at other
/// pressing offsets.
#[derive(Debug)]
pub struct Checksummed {
    pub number: u8,
    /// Its position among the disc's audio tracks, from 0: where the
    /// databases' answers have it.
    pub index: usize,
    pub checksums: TrackChecksums,
    /// Test and copy agreed with no unrecoverable errors.
    pub clean: bool,
    samples: usize,
    position: Position,
    /// Its first [`HEAD`] and last [`TAIL`] samples, or all of it.
    head: Vec<u8>,
    tail: Vec<u8>,
    /// The sums and CRC32 of what every shift keeps.
    accuraterip_middle: Option<Sums>,
    ctdb_middle: Option<crc32fast::Hasher>,
}

impl Checksummed {
    /// Its sample `index`, if it was kept.
    fn sample(&self, index: usize) -> Option<&[u8]> {
        let head = self.head.len() / SAMPLE_BYTES;
        let tail = self.tail.len() / SAMPLE_BYTES;
        let at = if index < head {
            &self.head[index * SAMPLE_BYTES..]
        } else if index < self.samples && index >= self.samples - tail {
            &self.tail[(index - (self.samples - tail)) * SAMPLE_BYTES..]
        } else {
            return None;
        };
        Some(&at[..SAMPLE_BYTES])
    }
}

/// A Rip's tracks' checksums, as ripped and at other pressing offsets.
#[derive(Debug)]
pub struct DiscChecksums {
    tracks: Vec<Checksummed>,
}

impl DiscChecksums {
    /// The tracks, in the order they were ripped.
    pub fn tracks(&self) -> &[Checksummed] {
        &self.tracks
    }

    /// The AccurateRip v1 checksum of the `n`th track ripped at each offset
    /// it can be checked at, 0 included, in order.
    pub fn accuraterip_shifted(&self, n: usize) -> Vec<(i32, u32)> {
        let track = &self.tracks[n];
        let Some(middle) = track.accuraterip_middle else {
            return vec![(0, track.checksums.accuraterip_v1)];
        };
        let ends = self.ends(n, track.position.accuraterip());
        // Running sums along the ends, so each shift is a difference.
        let running = |samples: &[u8], base: i64| {
            let mut sums = Sums::default();
            let mut running = vec![sums];
            for (index, sample) in samples.as_chunks::<SAMPLE_BYTES>().0.iter().enumerate() {
                sums.add(base + index as i64, word(sample));
                running.push(sums);
            }
            running
        };
        let start = running(&ends.start, ends.start_at);
        let end = running(&ends.end, ends.end_at);
        ends.offsets
            .map(|offset| {
                let into = (offset + OFFSET_RANGE) as usize;
                let sums = middle
                    .plus(start[2 * RANGE].minus(start[into]))
                    .plus(end[into]);
                let v1 = sums
                    .weighted
                    .wrapping_sub(sums.plain.wrapping_mul(offset as u32));
                (offset, v1)
            })
            .collect()
    }

    /// The AccurateRip v2 checksum of the `n`th track ripped at the shift
    /// `offset`, given `audio`, its whole audio as ripped (#673): the
    /// track's samples from `offset` on, and those the shift takes from the
    /// track next to it (its kept ends), or silence where AccurateRip skips
    /// them anyway, at the disc's ends. `None` when `audio` isn't the track's
    /// (another length), the shift is out of [`OFFSET_RANGE`], or it takes
    /// samples from a track next to it that wasn't ripped.
    pub fn accuraterip_v2_at(&self, n: usize, audio: &[u8], offset: i32) -> Option<u32> {
        let track = self.tracks.get(n)?;
        if audio.len() != track.samples * SAMPLE_BYTES || offset.unsigned_abs() > RANGE as u32 {
            return None;
        }
        let (skip_start, skip_end) = track.position.accuraterip();
        let neighbour = |step: isize| {
            let other = self.tracks.get(n.checked_add_signed(step)?)?;
            (other.index == track.index.checked_add_signed(step)?).then_some(other)
        };
        let by = offset.unsigned_abs() as usize;
        let mut shifted = Vec::with_capacity(audio.len());
        if offset < 0 {
            // The first `by` samples come from the end of the track before.
            if by <= skip_start {
                shifted.resize(by * SAMPLE_BYTES, 0);
            } else {
                let previous = neighbour(-1)?;
                for index in previous.samples.checked_sub(by)?..previous.samples {
                    shifted.extend_from_slice(previous.sample(index)?);
                }
            }
            shifted.extend_from_slice(&audio[..audio.len() - by * SAMPLE_BYTES]);
        } else {
            shifted.extend_from_slice(&audio[by * SAMPLE_BYTES..]);
            // The last `by` samples come from the start of the track after.
            if by <= skip_end {
                shifted.resize(audio.len(), 0);
            } else {
                let next = neighbour(1)?;
                for index in 0..by {
                    shifted.extend_from_slice(next.sample(index)?);
                }
            }
        }
        Some(accuraterip(&shifted, skip_start, skip_end).1)
    }

    /// The CTDB checksum of the `n`th track ripped at each offset it can be
    /// checked at, 0 included, in order.
    pub fn ctdb_shifted(&self, n: usize) -> Vec<(i32, u32)> {
        let track = &self.tracks[n];
        let Some(middle) = &track.ctdb_middle else {
            return vec![(0, track.checksums.ctdb)];
        };
        let ends = self.ends(n, track.position.ctdb());
        ends.offsets
            .map(|offset| {
                let into = (offset + OFFSET_RANGE) as usize * SAMPLE_BYTES;
                let mut crc = crc32fast::Hasher::new();
                crc.update(&ends.start[into..]);
                crc.combine(middle);
                crc.update(&ends.end[..into]);
                (offset, crc.finalize())
            })
            .collect()
    }

    /// The samples a shift of the `n`th track takes or leaves at its ends,
    /// given what the database skips there: 2 × [`OFFSET_RANGE`] around
    /// where the skipped stretch ends, and around where it starts again.
    /// Those of a track next to it that wasn't ripped are zeros, and the
    /// offsets that would take them aren't checked.
    fn ends(&self, n: usize, (skip_start, skip_end): (usize, usize)) -> Ends {
        let track = &self.tracks[n];
        let neighbour = |step: isize| {
            let other = self.tracks.get(n.checked_add_signed(step)?)?;
            (other.index == track.index.checked_add_signed(step)?).then_some(other)
        };
        let (previous, next) = (neighbour(-1), neighbour(1));
        let mut missing = (false, false);
        let mut take = |at: i64| -> [u8; SAMPLE_BYTES] {
            let found = if at < 0 {
                previous.and_then(|previous| {
                    previous.sample(usize::try_from(previous.samples as i64 + at).ok()?)
                })
            } else if at >= track.samples as i64 {
                next.and_then(|next| next.sample(at as usize - track.samples))
            } else {
                track.sample(at as usize)
            };
            match found {
                Some(sample) => sample.try_into().expect("a sample is four bytes"),
                None => {
                    if at < 0 {
                        missing.0 = true;
                    } else {
                        missing.1 = true;
                    }
                    [0; SAMPLE_BYTES]
                }
            }
        };
        let start_at = skip_start as i64 - RANGE as i64;
        let end_at = (track.samples - skip_end - RANGE) as i64;
        let start: Vec<u8> = (start_at..start_at + 2 * RANGE as i64)
            .flat_map(&mut take)
            .collect();
        let end: Vec<u8> = (end_at..end_at + 2 * RANGE as i64)
            .flat_map(&mut take)
            .collect();
        let low = if missing.0 { 0 } else { -OFFSET_RANGE };
        let high = if missing.1 { 0 } else { OFFSET_RANGE };
        Ends {
            start,
            start_at,
            end,
            end_at,
            offsets: low..=high,
        }
    }
}

/// See [`DiscChecksums::ends`].
struct Ends {
    /// The samples from `start_at`, a track's position.
    start: Vec<u8>,
    start_at: i64,
    end: Vec<u8>,
    end_at: i64,
    /// The offsets they allow.
    offsets: RangeInclusive<i32>,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::disc::{TocTrack, TrackKind};

    /// .NET's `System.Random` seeded with `seed` (the reference source's
    /// subtractive generator, which .NET keeps for seeded instances), for
    /// the noise CUETools' tests checksum.
    struct DotNetRandom {
        seeds: [i32; 56],
        next: usize,
        next_p: usize,
    }

    impl DotNetRandom {
        fn new(seed: i32) -> Self {
            const BIG: i32 = i32::MAX;
            let mut seeds = [0; 56];
            let mut mj = 161_803_398 - seed.abs();
            seeds[55] = mj;
            let mut mk = 1;
            for i in 1..55 {
                let ii = (21 * i) % 55;
                seeds[ii] = mk;
                mk = mj - mk;
                if mk < 0 {
                    mk += BIG;
                }
                mj = seeds[ii];
            }
            for _ in 1..5 {
                for i in 1..56 {
                    seeds[i] = seeds[i].wrapping_sub(seeds[1 + (i + 30) % 55]);
                    if seeds[i] < 0 {
                        seeds[i] += BIG;
                    }
                }
            }
            Self {
                seeds,
                next: 0,
                next_p: 21,
            }
        }

        fn sample(&mut self) -> i32 {
            self.next = if self.next + 1 >= 56 {
                1
            } else {
                self.next + 1
            };
            self.next_p = if self.next_p + 1 >= 56 {
                1
            } else {
                self.next_p + 1
            };
            let mut value = self.seeds[self.next] - self.seeds[self.next_p];
            if value == i32::MAX {
                value -= 1;
            }
            if value < 0 {
                value += i32::MAX;
            }
            self.seeds[self.next] = value;
            value
        }

        fn bytes(&mut self, count: usize) -> Vec<u8> {
            (0..count).map(|_| self.sample() as u8).collect()
        }
    }

    pub(crate) fn toc(starts: &[u32], lead_out: u32) -> Toc {
        let tracks = starts
            .iter()
            .zip(1..)
            .map(|(&start, number)| TocTrack {
                number,
                start,
                kind: TrackKind::Audio,
                pre_emphasis: false,
                pregap: None,
            })
            .collect();
        Toc::new(tracks, lead_out).unwrap()
    }

    /// CUETools' test disc: tracks at sectors 13, 68 and 99 and the lead-out
    /// at 136 (`"13 68 99 136"`), its audio from sector 0 the bytes of
    /// `new Random(2314).NextBytes`. From `AccurateRipVerifyTest.cs`.
    struct CueTools {
        audio: Vec<u8>,
        toc: Toc,
    }

    impl CueTools {
        fn new() -> Self {
            Self {
                audio: DotNetRandom::new(2314).bytes(136 * 588 * 4),
                toc: toc(&[13, 68, 99], 136),
            }
        }

        fn track(&self, number: u8) -> &[u8] {
            let sectors = self.toc.track_sectors(number).unwrap();
            &self.audio[sectors.start as usize * 2352..sectors.end as usize * 2352]
        }

        fn checksummed(&self) -> DiscChecksums {
            let mut checksummer = Checksummer::new(&self.toc);
            for number in 1..=3 {
                checksummer.add(number, self.track(number), true).unwrap();
            }
            checksummer.finish()
        }
    }

    #[test]
    fn checksums_are_cuetools_test_vectors() {
        let disc = CueTools::new();
        // CRC32Test: the whole disc, and each track.
        assert_eq!(crc32(&disc.audio, 0, 0), 3_791_227_907);
        assert_eq!(crc32(disc.track(1), 0, 0), 321_342_250);
        assert_eq!(crc32(disc.track(2), 0, 0), 37_001_035);
        assert_eq!(crc32(disc.track(3), 0, 0), 516_255_430);
        // CTDBCRCTest, with five sectors left out at the disc's ends.
        assert_eq!(crc32(disc.track(1), 5 * 588, 0), 4_209_773_141);
        assert_eq!(crc32(disc.track(3), 0, 5 * 588), 1_024_656_428);
        // CRCTest and CRCV2Test: AccurateRip v1 and v2.
        let first = accuraterip(disc.track(1), ACCURATERIP_SKIP_START, 0);
        let second = accuraterip(disc.track(2), 0, 0);
        let last = accuraterip(disc.track(3), 0, ACCURATERIP_SKIP_END);
        assert_eq!(first, (3_727_147_246, 3_988_391_122));
        assert_eq!(second, (2_202_235_240, 2_284_845_104));
        assert_eq!(last, (3_752_629_998, 3_841_231_027));

        let checksummed = disc.checksummed();
        let tracks = checksummed.tracks();
        assert_eq!(
            tracks
                .iter()
                .map(|track| (
                    track.checksums.accuraterip_v1,
                    track.checksums.accuraterip_v2
                ))
                .collect::<Vec<_>>(),
            [first, second, last]
        );
        assert_eq!(tracks[1].checksums.ctdb, 37_001_035);
    }

    #[test]
    fn shifted_checksums_are_cuetools_test_vectors() {
        let disc = CueTools::new();
        let checksummed = disc.checksummed();
        let at = |shifted: Vec<(i32, u32)>, offset: i32| {
            assert_eq!(*shifted.first().unwrap(), (-OFFSET_RANGE, shifted[0].1));
            assert_eq!(shifted.len(), 2 * RANGE + 1);
            shifted[(offset + OFFSET_RANGE) as usize].1
        };
        // CRCTest1: AccurateRip v1 at offsets.
        for (track, offset, expected) in [
            (0, -1, 123_722_587),
            (0, 99, 1_975_220_196),
            (1, -3, 1_519_928_474),
            (1, 11, 2_114_385_036),
            (2, -4, 1_521_167_728),
            (2, 55, 301_435_197),
            (0, 0, 3_727_147_246),
        ] {
            let shifted = checksummed.accuraterip_shifted(track);
            assert_eq!(at(shifted, offset), expected, "track {track}, {offset}");
        }
        // CRC32TestOffset: a middle track's CRC32, which is its CTDB
        // checksum, at offsets.
        for (offset, expected) in [(15, 1_905_873_074), (-1, 611_805_314), (0, 37_001_035)] {
            let shifted = checksummed.ctdb_shifted(1);
            assert_eq!(at(shifted, offset), expected, "{offset}");
        }
    }

    #[test]
    fn shifted_checksums_are_those_of_the_shifted_audio() {
        // Compared with checksumming the shifted audio directly, at the ends
        // of the range and around zero, for the first, a middle and the last
        // track. The disc is a multiple of ten sectors and a bit, so CTDB
        // leaves out more at the end than at the start.
        let audio = DotNetRandom::new(7).bytes(203 * 588 * 4);
        let toc = toc(&[0, 61, 130], 203);
        let disc_samples = 203 * 588;
        let mut checksummer = Checksummer::new(&toc);
        let track = |number: u8| {
            let sectors = toc.track_sectors(number).unwrap();
            sectors.start as usize * 588..sectors.end as usize * 588
        };
        for number in 1..=3 {
            let samples = track(number);
            checksummer
                .add(number, &audio[samples.start * 4..samples.end * 4], true)
                .unwrap();
        }
        let checksummed = checksummer.finish();
        let silence = vec![0; RANGE * 4];
        let padded = [&silence[..], &audio, &silence].concat();
        for (n, number) in (1..=3).enumerate() {
            let position = checksummed.tracks()[n].position;
            assert_eq!(position.disc_samples, disc_samples);
            let v1s = checksummed.accuraterip_shifted(n);
            let crcs = checksummed.ctdb_shifted(n);
            for offset in [
                -OFFSET_RANGE,
                -OFFSET_RANGE + 1,
                -1,
                0,
                1,
                588,
                OFFSET_RANGE,
            ] {
                let samples = track(number);
                // Past the disc's ends is silence, which the skips leave
                // out anyway.
                let start = (samples.start as i64 + i64::from(offset) + RANGE as i64) as usize;
                let shifted = &padded[start * 4..(start + samples.len()) * 4];
                let (skip_start, skip_end) = position.accuraterip();
                let index = (offset + OFFSET_RANGE) as usize;
                let (v1, v2) = accuraterip(shifted, skip_start, skip_end);
                assert_eq!(v1s[index], (offset, v1), "track {number}, {offset}");
                // v2 from the track's whole audio (#673).
                let own = &audio[samples.start * 4..samples.end * 4];
                assert_eq!(
                    checksummed.accuraterip_v2_at(n, own, offset),
                    Some(v2),
                    "track {number}, {offset}"
                );
                let (skip_start, skip_end) = position.ctdb();
                assert_eq!(
                    crcs[index],
                    (offset, crc32(shifted, skip_start, skip_end)),
                    "track {number}, {offset}"
                );
            }
        }
        assert_eq!(
            checksummed.tracks()[2].position.ctdb(),
            (0, CTDB_SKIP + 3 * 588)
        );
    }

    #[test]
    fn a_shift_needs_the_tracks_next_to_it() {
        let audio = DotNetRandom::new(8).bytes(120 * 588 * 4);
        let toc = toc(&[0, 40, 80], 120);
        let mut checksummer = Checksummer::new(&toc);
        // Track 2 alone: it can only be checked as it is.
        checksummer
            .add(2, &audio[40 * 2352..80 * 2352], false)
            .unwrap();
        let checksummed = checksummer.finish();
        assert!(!checksummed.tracks()[0].clean);
        assert_eq!(
            checksummed.accuraterip_shifted(0),
            [(0, checksummed.tracks()[0].checksums.accuraterip_v1)]
        );
        assert_eq!(checksummed.ctdb_shifted(0).len(), 1);

        // Tracks 1 and 2: track 2 can shift back into track 1, not on.
        let mut checksummer = Checksummer::new(&toc);
        for (number, sectors) in [(1, 0..40), (2, 40..80)] {
            checksummer
                .add(
                    number,
                    &audio[sectors.start * 2352..sectors.end * 2352],
                    true,
                )
                .unwrap();
        }
        let checksummed = checksummer.finish();
        let shifted = checksummed.accuraterip_shifted(1);
        assert_eq!(shifted.first().unwrap().0, -OFFSET_RANGE);
        assert_eq!(shifted.last().unwrap().0, 0);
        let start = 40 * 588 - 100;
        assert_eq!(
            shifted[RANGE - 100].1,
            accuraterip(&audio[start * 4..(start + 40 * 588) * 4], 0, 0).0
        );
        // So does v2: back into track 1, but not on into track 3, nor with
        // audio that isn't track 2's or a shift out of range.
        let two = &audio[40 * 2352..80 * 2352];
        assert_eq!(
            checksummed.accuraterip_v2_at(1, two, -100),
            Some(accuraterip(&audio[start * 4..(start + 40 * 588) * 4], 0, 0).1)
        );
        assert_eq!(checksummed.accuraterip_v2_at(1, two, 100), None);
        assert_eq!(checksummed.accuraterip_v2_at(1, &two[4..], -100), None);
        assert_eq!(
            checksummed.accuraterip_v2_at(1, two, -OFFSET_RANGE - 1),
            None
        );
        // Track 1 is the first: its skip leaves room before it.
        assert_eq!(checksummed.ctdb_shifted(0).len(), 1 + 2 * RANGE);
        assert_eq!(checksummed.accuraterip_shifted(0).len(), 1 + 2 * RANGE);
    }

    #[test]
    fn a_track_too_short_to_shift_is_checked_as_it_is() {
        let toc = toc(&[0], 12);
        let audio = DotNetRandom::new(9).bytes(12 * 588 * 4);
        let mut checksummer = Checksummer::new(&toc);
        checksummer.add(1, &audio, true).unwrap();
        assert!(checksummer.add(2, &audio, true).is_err());
        let checksummed = checksummer.finish();
        let track = &checksummed.tracks()[0];
        assert_eq!(
            (
                track.checksums.accuraterip_v1,
                track.checksums.accuraterip_v2
            ),
            accuraterip(&audio, ACCURATERIP_SKIP_START, ACCURATERIP_SKIP_END)
        );
        // Twelve sectors, all of them skipped.
        assert_eq!(track.checksums.ctdb, crc32fast::hash(&[]));
        assert_eq!(checksummed.accuraterip_shifted(0).len(), 1);
        assert_eq!(checksummed.ctdb_shifted(0).len(), 1);
    }

    #[test]
    fn the_v2_checksum_carries_the_high_bits() {
        // One sample of 0xFFFFFFFF at position m: v1 is its product's low
        // half, -m; v2 adds the high half, m - 1, which makes 0xFFFFFFFF.
        let mut audio = vec![0; 3000 * 4];
        audio[2999 * 4..].copy_from_slice(&[0xFF; 4]);
        assert_eq!(
            accuraterip(&audio, 0, 0),
            (3000_u32.wrapping_neg(), u32::MAX)
        );
        // AccurateRip's first-track skip leaves out samples 0 to 2938.
        audio[2938 * 4..2939 * 4].copy_from_slice(&[1, 0, 0, 0]);
        assert_eq!(
            accuraterip(&audio, ACCURATERIP_SKIP_START, 0),
            (3000_u32.wrapping_neg(), u32::MAX)
        );
        assert_eq!(accuraterip(&audio, 0, 0).0, 2939_u32.wrapping_sub(3000));
        // And the last-track skip the last 2940: of 3000, the 60th sample
        // is the last counted.
        audio[59 * 4..60 * 4].copy_from_slice(&[1, 0, 0, 0]);
        audio[60 * 4..61 * 4].copy_from_slice(&[5, 0, 0, 0]);
        assert_eq!(accuraterip(&audio, 0, ACCURATERIP_SKIP_END), (60, 60));
    }
}
