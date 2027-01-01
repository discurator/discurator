//! Detecting a drive's audio cache by timing (#812, ADR 0019).
//!
//! No command empties a drive's audio cache on every drive, and none says
//! how big it is: page 2Ah's buffer size isn't it. So [`detect`] times it:
//!
//! 1. **A seek.** Reading one sector right after reading far from it costs
//!    a seek: the median of a few is the time a read from the disc takes.
//! 2. **A reread.** Read a run of sectors in a part of the disc not read
//!    yet, then read its first sector again. If the cache still holds it,
//!    the reread is far quicker than a seek. The run grows, four times
//!    each step, until a reread costs a seek: then the cache holds less
//!    than that run, and a few halvings between the last quick run and the
//!    first slow one say roughly how much. The size given is the slow end:
//!    a reader that took the cache for smaller than it is would let it
//!    answer a reread. A drive whose reread of a
//!    single sector already costs a seek doesn't cache audio.
//! 3. **FUA.** For a drive that caches, read a run the cache holds, send
//!    READ (12) with FUA and no sectors, and reread: if that costs a seek,
//!    FUA emptied the cache.
//!
//! Each step is timed three times, in fresh parts of the disc, and goes by
//! the median, since the kernel's own polling and a USB link make single
//! timings noisy. A reread is quick when it takes under a quarter of a
//! seek, and slow over a half; one in between, or repeats that disagree,
//! leave the detection unsure ([`CacheDetection::sure`]), and say which
//! trial it was ([`Unsure`]).
//!
//! A drive's timing can change while it settles, after a long rip at
//! another speed, say: on #845's ripping machine, a probe was sure of both
//! drives six times out of six, and a detection right after a rip was
//! unsure three times out of four (#923). So an unsure detection is tried again, in
//! fresh parts of the disc, up to [`TRIES`] times in all, and the first
//! sure one is taken. A drive still unsure after them is taken to have
//! [`UNSURE_KIB`] of cache, defeated by reading elsewhere.
//!
//! The cache holds what was read ahead too, so the run the reread survives
//! is the cache less its read-ahead: what [`CacheDetection::kib`] gives.
//! That is what matters to the reader, which must keep its rereads from
//! being answered by the cache.

use std::{ops::Range, time::Duration};

use crate::{
    Drive, Error, Transport,
    mmc::{ReadCd, SECTOR_BYTES},
};

/// The cache a drive is taken to have when the detection isn't sure: 4 MiB,
/// what riprip's drive list gives every drive.
pub const UNSURE_KIB: u32 = 4096;

/// The largest run tried: 8 MiB of audio. A drive whose rereads are still
/// quick after it has a cache at least that big.
pub const MAX_RUN: u32 = 8 * 1024 * 1024 / SECTOR_BYTES as u32;

/// Timings taken of each step, for their median.
const REPEATS: usize = 3;

/// Detections tried before a drive is taken as [`UNSURE_KIB`].
pub const TRIES: u32 = 3;

/// Sectors between the parts of the disc the trials read, so that what the
/// drive read ahead of one doesn't answer the next.
const SPACING: u32 = 1_500;

/// The least audio the detection needs, in sectors: a little over a
/// minute. On less, its trials would read the same sectors again, and it
/// gives up unsure.
pub const MIN_AREA: u32 = 4 * SPACING;

/// What [`detect`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheDetection {
    /// The drive keeps audio it read, and answers rereads from it.
    pub caches: bool,
    /// About how much a reread can reach back and still be answered from the
    /// cache, in KiB, rounded up: the shortest run after which a reread was
    /// slow. 0 when it doesn't cache.
    pub kib: u32,
    /// READ (12) with FUA empties the cache.
    pub fua_empties: bool,
    /// The timings were clear. When they weren't, the drive is taken to
    /// have [`UNSURE_KIB`], and FUA isn't trusted.
    pub sure: bool,
    /// Why it isn't sure, where the detection was made now: `None` when
    /// it is, or when it was stored or set by hand.
    pub unsure: Option<Unsure>,
    /// Detections tried to get this one: 1 when the first was sure, and
    /// [`TRIES`] when none was. 0 when it wasn't detected now.
    pub tries: u32,
    /// What a read from the disc took (the seek), and a reread from the
    /// cache, as measured: for the probe's output.
    pub seek: Duration,
    pub cached: Option<Duration>,
}

impl CacheDetection {
    /// The detection for a drive found to have no cache.
    pub fn none(seek: Duration) -> Self {
        Self {
            caches: false,
            kib: 0,
            fua_empties: false,
            sure: true,
            unsure: None,
            tries: 1,
            seek,
            cached: None,
        }
    }

    /// Unsure, because of `why`.
    fn unsure(self, why: Unsure) -> Self {
        Self {
            sure: false,
            unsure: Some(why),
            ..self
        }
    }

    /// The cache the reader must defeat, in sectors: what was detected, or
    /// [`UNSURE_KIB`] when the detection isn't sure; 0 for none.
    pub fn defeat_sectors(&self) -> u32 {
        let kib = if self.sure {
            if self.caches { self.kib } else { 0 }
        } else {
            UNSURE_KIB.max(self.kib)
        };
        (u64::from(kib) * 1024).div_ceil(SECTOR_BYTES as u64) as u32
    }

    /// FUA may be used to empty the cache: it was proven to work.
    pub fn use_fua(&self) -> bool {
        self.sure && self.caches && self.fua_empties
    }
}

impl std::fmt::Display for CacheDetection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.sure {
            f.write_str("not sure")?;
            if self.tries > 1 {
                write!(f, " after {} tries", self.tries)?;
            }
            write!(f, " (taken as {UNSURE_KIB} KiB")?;
            if self.caches {
                write!(f, ", about {} KiB measured", self.kib)?;
            }
            f.write_str(")")?;
            if let Some(why) = &self.unsure {
                write!(f, ": {why}")?;
            }
            return Ok(());
        }
        if !self.caches {
            f.write_str("none")?;
        } else {
            write!(
                f,
                "about {} KiB, {}",
                self.kib,
                if self.fua_empties {
                    "FUA empties it"
                } else {
                    "FUA doesn't empty it"
                }
            )?;
        }
        if self.tries > 1 {
            write!(f, " (sure on try {} of {TRIES})", self.tries)?;
        }
        Ok(())
    }
}

/// Why a detection isn't sure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsure {
    /// The disc's audio is shorter than [`MIN_AREA`].
    TooShort,
    /// Rereads were still quick after the largest run, [`MAX_RUN`].
    TooBig,
    /// A trial's rereads were neither clearly quick nor clearly slow
    /// against a read from the disc, or disagreed: the first such trial.
    Unclear {
        /// The sectors read before rereading the first of them.
        run: u32,
        /// READ (12) with FUA was sent between.
        after_fua: bool,
        /// The rereads, in the order taken.
        rereads: [Duration; REPEATS],
        /// What a read from the disc took, the median of a few.
        seek: Duration,
    },
}

impl std::fmt::Display for Unsure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooShort => f.write_str("the disc's audio is too short to time on"),
            Self::TooBig => write!(f, "rereads were still quick after {} KiB", kib(MAX_RUN)),
            Self::Unclear {
                run,
                after_fua,
                rereads: [a, b, c],
                seek,
            } => write!(
                f,
                "rereads after {run} sectors{} took {a:.1?}, {b:.1?} and {c:.1?}, a read from the disc {seek:.1?}",
                if *after_fua { " and FUA" } else { "" }
            ),
        }
    }
}

/// How a reread compared with a seek.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Reread {
    Quick,
    Slow,
    Unclear,
}

/// What a trial does between reading its run and rereading its first
/// sector: nothing, or FUA.
type Between<'a, T> = dyn FnMut(&mut Drive<T>, i32) -> Result<(), Error> + 'a;

/// The trials' state: where on the disc the next one reads, and the first
/// that was unclear.
struct Trials<'a, T: Transport> {
    drive: &'a mut Drive<T>,
    area: Range<i32>,
    next: i32,
    seek: Duration,
    unclear: Option<Unsure>,
}

impl<T: Transport> Trials<'_, T> {
    /// A fresh place to read `sectors` from, wrapping round the area.
    fn place(&mut self, sectors: u32) -> i32 {
        let length = sectors as i32;
        if self.next + length + SPACING as i32 > self.area.end {
            self.next = self.area.start;
        }
        let start = self.next;
        self.next += length + SPACING as i32;
        start
    }

    fn read(&mut self, start: i32, count: u32) -> Result<Duration, Error> {
        let per = ReadCd::audio(0, 1).sectors_within(self.drive.max_transfer().min(64 * 1024));
        let mut took = Duration::ZERO;
        let mut at = start;
        let end = start + count as i32;
        while at < end {
            let sectors = (per as i32).min(end - at) as u32;
            took += self.drive.read_cd(&ReadCd::audio(at, sectors))?.took;
            at += sectors as i32;
        }
        Ok(took)
    }

    /// The median of a seek's time: a sector read right after reading far
    /// from it.
    fn measure_seek(&mut self) -> Result<Duration, Error> {
        let mut times = Vec::new();
        for _ in 0..REPEATS {
            let far = self.place(1);
            self.read(far, 1)?;
            let here = self.place(1);
            times.push(self.read(here, 1)?);
        }
        Ok(median(times))
    }

    fn judge(&self, took: Duration) -> Reread {
        if took * 4 < self.seek {
            Reread::Quick
        } else if took * 2 > self.seek {
            Reread::Slow
        } else {
            Reread::Unclear
        }
    }

    /// Read `run` sectors from a fresh place, then (after `between`, FUA
    /// when `fua`) its first sector again, `REPEATS` times: the median
    /// reread and what it means. Disagreeing repeats leave it unclear.
    fn reread(
        &mut self,
        run: u32,
        fua: bool,
        between: &mut Between<'_, T>,
    ) -> Result<(Reread, Duration), Error> {
        let mut times = Vec::new();
        for _ in 0..REPEATS {
            let start = self.place(run);
            self.read(start, run)?;
            between(self.drive, start)?;
            times.push(self.read(start, 1)?);
        }
        let verdicts: Vec<Reread> = times.iter().map(|&took| self.judge(took)).collect();
        let rereads: [Duration; REPEATS] = times.clone().try_into().expect("REPEATS timings");
        let took = median(times);
        let verdict = self.judge(took);
        if (verdict == Reread::Unclear || verdicts.iter().any(|&each| each != verdict))
            && self.unclear.is_none()
        {
            self.unclear = Some(Unsure::Unclear {
                run,
                after_fua: fua,
                rereads,
                seek: self.seek,
            });
        }
        Ok((verdict, took))
    }
}

fn median(mut times: Vec<Duration>) -> Duration {
    times.sort();
    times[times.len() / 2]
}

/// Detect the cache of the drive, reading audio sectors in `area` (the
/// disc's audio, as LBAs). It needs a disc, and takes seconds: reads add up
/// to about three times [`MAX_RUN`] at most, for each of up to [`TRIES`]
/// tries.
pub fn detect<T: Transport>(
    drive: &mut Drive<T>,
    area: Range<i32>,
) -> Result<CacheDetection, Error> {
    if area.len() < MIN_AREA as usize {
        return Ok(CacheDetection::none(Duration::ZERO).unsure(Unsure::TooShort));
    }
    let mut trials = Trials {
        drive,
        next: area.start,
        area,
        seek: Duration::ZERO,
        unclear: None,
    };
    let mut tries = 0;
    loop {
        tries += 1;
        let detection = CacheDetection {
            tries,
            ..detect_once(&mut trials)?
        };
        if detection.sure || tries == TRIES {
            return Ok(detection);
        }
    }
}

/// One try of [`detect`], reading on from where the last ended.
fn detect_once<T: Transport>(trials: &mut Trials<'_, T>) -> Result<CacheDetection, Error> {
    trials.unclear = None;
    trials.seek = trials.measure_seek()?;
    let mut nothing = |_: &mut Drive<T>, _: i32| Ok(());
    // A single sector first: no cache at all is the usual answer.
    let (first, first_took) = trials.reread(1, false, &mut nothing)?;
    match (first, trials.unclear) {
        (Reread::Slow, None) => return Ok(CacheDetection::none(trials.seek)),
        (Reread::Slow | Reread::Unclear, Some(why)) => {
            return Ok(CacheDetection::none(trials.seek).unsure(why));
        }
        (Reread::Unclear, None) => unreachable!("an unclear reread is kept"),
        (Reread::Quick, _) => {}
    }
    // Grow the run until a reread costs a seek.
    let mut quick = 1u32;
    let mut cached = first_took;
    let mut slow = None;
    let mut run = 4u32;
    loop {
        let (verdict, took) = trials.reread(run, false, &mut nothing)?;
        if verdict != Reread::Quick {
            slow = Some(run);
            break;
        }
        quick = run;
        cached = took;
        if run == MAX_RUN {
            break;
        }
        run = (run * 4).min(MAX_RUN);
    }
    let Some(mut slow) = slow else {
        // Quick all the way: a cache at least as big as the largest run.
        return Ok(CacheDetection {
            caches: true,
            kib: kib(MAX_RUN),
            cached: Some(cached),
            ..CacheDetection::none(trials.seek)
        }
        .unsure(trials.unclear.unwrap_or(Unsure::TooBig)));
    };
    // Narrow it down: a few halvings between the last quick run and the
    // first slow one.
    for _ in 0..4 {
        if slow - quick <= 1 {
            break;
        }
        let middle = quick + (slow - quick) / 2;
        let (verdict, took) = trials.reread(middle, false, &mut nothing)?;
        if verdict == Reread::Quick {
            quick = middle;
            cached = took;
        } else {
            slow = middle;
        }
    }
    // FUA, on a run the cache holds.
    let mut flush = |drive: &mut Drive<T>, start: i32| drive.flush_cache(start).map(|_| ());
    let fua_empties = match trials.reread(quick, true, &mut flush) {
        Ok((Reread::Slow, _)) => true,
        Ok(_) => false,
        // A drive that refuses READ (12) has no FUA to use.
        Err(Error::Transport(error)) if error.is_illegal_request() => false,
        Err(error) => return Err(error),
    };
    Ok(CacheDetection {
        caches: true,
        kib: kib(slow).max(1),
        fua_empties,
        sure: trials.unclear.is_none(),
        unsure: trials.unclear,
        tries: 1,
        seek: trials.seek,
        cached: Some(cached),
    })
}

/// `sectors` of audio, in KiB, rounded up.
fn kib(sectors: u32) -> u32 {
    (u64::from(sectors) * SECTOR_BYTES as u64).div_ceil(1024) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{Cache, Profile, SimDisc, SimDrive, Timing};

    fn detect_with(profile: Profile) -> (CacheDetection, Duration) {
        let sim = SimDrive::new(SimDisc::audio_disc(&[0], 200_000, Vec::new()), profile);
        let mut drive = Drive::new(sim.clone());
        let detection = detect(&mut drive, 0..200_000).unwrap();
        (detection, sim.clock())
    }

    #[test]
    fn a_drive_without_a_cache_is_found_out_quickly() {
        let (detection, took) = detect_with(Profile::good());
        assert_eq!(
            (detection.caches, detection.sure, detection.defeat_sectors()),
            (false, true, 0)
        );
        assert_eq!(detection.to_string(), "none");
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    #[test]
    fn a_small_cache_is_measured() {
        // 64 KiB, no read-ahead: 27 sectors.
        let (detection, _) = detect_with(Profile {
            cache: Cache::kib(64, 0),
            ..Profile::good()
        });
        assert!(detection.caches && detection.sure, "{detection:?}");
        assert!((64..=80).contains(&detection.kib), "{detection}");
        assert!(!detection.fua_empties);
    }

    #[test]
    fn a_big_cache_with_read_ahead_is_measured_less_its_read_ahead() {
        let profile = Profile::caching();
        let held = profile.cache.sectors - profile.cache.read_ahead;
        let (detection, took) = detect_with(profile);
        assert!(detection.caches && detection.sure, "{detection:?}");
        let measured = detection.defeat_sectors();
        // At least what a reread can reach, and not much more.
        assert!(
            measured >= held && measured <= held + held / 8,
            "{measured} of {held}: {detection}"
        );
        assert!(!detection.fua_empties);
        assert!(!detection.use_fua());
        assert!(took < Duration::from_secs(30), "{took:?}");
    }

    #[test]
    fn fua_counts_only_when_it_empties_the_cache() {
        let (detection, _) = detect_with(Profile::plextor_like());
        assert!(
            detection.caches && detection.sure && detection.fua_empties,
            "{detection:?}"
        );
        assert!(detection.use_fua());
        assert!(
            detection.to_string().ends_with("FUA empties it"),
            "{detection}"
        );
    }

    fn noisy(until: Option<Duration>) -> Profile {
        Profile {
            timing: Timing {
                noise: Duration::from_millis(45),
                noise_until: until,
                ..Timing::default()
            },
            ..Profile::caching()
        }
    }

    #[test]
    fn noisy_timing_is_unsure_after_every_try_and_taken_as_4_mib() {
        let (detection, _) = detect_with(noisy(None));
        assert!(!detection.sure, "{detection:?}");
        assert_eq!(detection.tries, TRIES);
        assert!(!detection.use_fua());
        assert!(detection.defeat_sectors() >= UNSURE_KIB * 1024 / SECTOR_BYTES as u32);
        // It says which trial was unclear, with its timings.
        let Some(Unsure::Unclear { run, seek, .. }) = detection.unsure else {
            panic!("{detection:?}");
        };
        assert!(run >= 1 && !seek.is_zero(), "{detection:?}");
        let text = detection.to_string();
        assert!(
            text.starts_with("not sure after 3 tries (taken as 4096 KiB")
                && text.contains(&format!("rereads after {run} sectors took ")),
            "{text}"
        );
    }

    #[test]
    fn a_drive_that_settles_is_sure_on_a_later_try() {
        // As long as one noisy try takes, then quiet: a drive settling
        // after a rip at another speed.
        let sim = SimDrive::new(SimDisc::audio_disc(&[0], 200_000, Vec::new()), noisy(None));
        let mut trials = Trials {
            drive: &mut Drive::new(sim.clone()),
            area: 0..200_000,
            next: 0,
            seek: Duration::ZERO,
            unclear: None,
        };
        assert!(!detect_once(&mut trials).unwrap().sure);
        let (detection, _) = detect_with(noisy(Some(sim.clock())));
        assert!(detection.caches && detection.sure, "{detection:?}");
        assert_eq!((detection.tries, detection.unsure), (2, None));
        let held = Profile::caching().cache.sectors - Profile::caching().cache.read_ahead;
        assert!(detection.defeat_sectors() >= held, "{detection}");
        assert!(
            detection.to_string().ends_with("(sure on try 2 of 3)"),
            "{detection}"
        );
    }

    #[test]
    fn a_sure_detection_takes_one_try() {
        let (detection, _) = detect_with(Profile::plextor_like());
        assert_eq!((detection.tries, detection.unsure), (1, None));
        assert!(!detection.to_string().contains("try"), "{detection}");
    }

    #[test]
    fn a_cache_bigger_than_the_largest_run_is_unsure() {
        let (detection, _) = detect_with(Profile {
            cache: Cache {
                sectors: 2 * MAX_RUN,
                read_ahead: 0,
            },
            ..Profile::good()
        });
        assert!(detection.caches && !detection.sure, "{detection:?}");
        assert_eq!(detection.unsure, Some(Unsure::TooBig));
        assert_eq!(detection.kib, kib(MAX_RUN));
        assert!(detection.defeat_sectors() >= MAX_RUN);
    }

    #[test]
    fn a_disc_too_short_to_measure_is_unsure() {
        let sim = SimDrive::new(
            SimDisc::audio_disc(&[0], 5_000, Vec::new()),
            Profile::good(),
        );
        let detection = detect(&mut Drive::new(sim.clone()), 0..5_000).unwrap();
        assert!(!detection.sure);
        assert_eq!(
            (detection.unsure, detection.tries),
            (Some(Unsure::TooShort), 1)
        );
        assert_eq!(sim.commands(0xbe), 0);
    }

    #[test]
    fn a_short_disc_is_read_round_again() {
        let sim = SimDrive::new(
            SimDisc::audio_disc(&[0], 20_000, Vec::new()),
            Profile::caching(),
        );
        let mut drive = Drive::new(sim);
        let detection = detect(&mut drive, 0..20_000).unwrap();
        assert!(detection.caches && detection.sure, "{detection:?}");
    }
}
