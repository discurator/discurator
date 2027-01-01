//! A disc reader without a drive: the disc is a WAV file and a cue sheet,
//! and read errors and jitter are injected as [`FakeDisc`] says. Tests use
//! it to rip without hardware, and the agent uses it for development
//! (`[drives.fake_disc]`).
//!
//! The WAV holds the whole disc from sector 0, as a single-file cue sheet
//! describes it (the lead-out is its length, rounded up to a sector), and the
//! fake plays a drive with the read offset `read_offset`: what it returns
//! for sample `p` is the WAV's sample `p - read_offset`, so a rip that
//! corrects by the same offset gets the WAV back. Sectors past the WAV's
//! audio are silence.
//!
//! Faults count the reads of each sector since the reader was opened: the
//! first read of sector 1000 is its read 1, wherever the read started.
//!
//! **Speed.** A fake reads instantly, unless [`FakeDisc::speed`] gives it a
//! speed: then each read says how long a drive at that speed would have
//! taken ([`Sectors::took`]), faster further out as a CAV drive is, without
//! taking it. It can ignore the first speed requests it is asked and read
//! at half speed until then, as the ASUS BC-12D2HT sometimes does (#349),
//! and a sector it had to read again takes the time of
//! [`REREAD_COST`] reads.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use super::{
    C2_BYTES, Cancel, Capabilities, Codes, DiscReader, Problem, ProblemKind, ReadError,
    ReadRequest, SAMPLE_BYTES, SECTOR_BYTES, SECTOR_SAMPLES, SECTORS_PER_SECOND, Sectors, Speed,
    SpeedAnswer, Toc, cue, wav,
};

/// The reads a sector the fake had to read again costs, in time.
pub const REREAD_COST: u32 = 10;

/// A fake disc, and the faults of the drive it is in: the
/// `[drives.fake_disc]` table, or a test's.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FakeDisc {
    /// The cue sheet. Its `FILE` names the WAV, relative to the cue sheet.
    pub cue: PathBuf,
    /// The Drive it is in, by its device: `/dev/sr0` when not given. The
    /// Drive must be one the Agent reports (`[drives] fake`, say).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The fake drive's read offset, in samples: set the Drive's to the same
    /// to rip the WAV back exactly.
    #[serde(default)]
    pub read_offset: i32,
    /// Sectors that fail to read.
    #[serde(default)]
    pub errors: Vec<ErrorRule>,
    /// Sectors that come back shifted, as from a drive without accurate
    /// streaming.
    #[serde(default)]
    pub jitter: Vec<JitterRule>,
    /// How fast it reads; instantly when not given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<FakeSpeed>,
}

/// How fast a fake drive reads.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FakeSpeed {
    /// Its speed at the start of the disc, in times 1× (75 sectors a
    /// second). Further out it reads faster, as a CAV drive does
    /// (`rip::speed::radius`).
    pub times: f64,
    /// How many speed requests it takes but ignores, reading at half speed
    /// until the one after them.
    #[serde(default)]
    pub ignores: u32,
}

/// Sectors `start..start + count` fail their first `times` reads, or every
/// read without `times`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorRule {
    pub start: u32,
    #[serde(default = "one")]
    pub count: u32,
    pub times: Option<u32>,
    #[serde(default)]
    pub kind: ErrorKind,
}

/// How a sector fails.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ErrorKind {
    /// The drive can't read it: zeros, reported as
    /// [`ProblemKind::Unreadable`].
    #[default]
    Unreadable,
    /// The drive returns garbage, different at every read, and flags every
    /// byte of it in the C2 pointers when the read asks for them.
    C2,
    /// The reader gets it right, but only by reading it again, as a dirty
    /// sector often needs: the audio is right, the read counts a retry,
    /// and the sector takes the time of [`REREAD_COST`] reads.
    Reread,
}

/// Sectors `start..start + count` come back `shift` samples off (later in
/// the WAV for a positive shift) for their first `times` reads: 1 if not
/// given, so the test pass of a rip is off and the copy pass right.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JitterRule {
    pub start: u32,
    #[serde(default = "one")]
    pub count: u32,
    pub shift: i32,
    #[serde(default = "one")]
    pub times: u32,
}

fn one() -> u32 {
    1
}

impl ErrorRule {
    fn applies(&self, sector: u32, read: u32) -> bool {
        covers(self.start, self.count, sector) && self.times.is_none_or(|times| read <= times)
    }
}

impl JitterRule {
    fn applies(&self, sector: u32, read: u32) -> bool {
        covers(self.start, self.count, sector) && read <= self.times
    }
}

fn covers(start: u32, count: u32, sector: u32) -> bool {
    sector >= start && sector - start < count
}

/// The reader for a [`FakeDisc`].
pub struct FakeReader {
    disc: FakeDisc,
    toc: Toc,
    codes: Codes,
    wav: File,
    audio: wav::Audio,
    /// How often each sector has been read.
    reads: HashMap<u32, u32>,
    /// How often it has been asked for a speed.
    speed_requests: u32,
}

impl FakeReader {
    /// Open the disc: read its cue sheet and find the WAV's audio.
    pub fn open(disc: &FakeDisc) -> Result<Self, ReadError> {
        let cue_path = &disc.cue;
        let failed = |what: String| ReadError::Drive(format!("the fake disc {what}"));
        let text = fs::read_to_string(cue_path).map_err(|error| {
            failed(format!(
                "couldn't be read: its cue sheet {}: {error}",
                cue_path.display()
            ))
        })?;
        let sheet = cue::parse(&text).map_err(|error| {
            failed(format!(
                "has a bad cue sheet {}: {error}",
                cue_path.display()
            ))
        })?;
        let wav_path = cue_path.parent().unwrap_or(Path::new("")).join(&sheet.file);
        let mut wav = File::open(&wav_path).map_err(|error| {
            failed(format!(
                "couldn't be read: its WAV {}: {error}",
                wav_path.display()
            ))
        })?;
        let audio = wav::audio(&mut wav)
            .map_err(|error| failed(format!("has a bad WAV {}: {error}", wav_path.display())))?;
        let lead_out = u32::try_from(audio.len.div_ceil(SECTOR_BYTES as u64)).map_err(|_| {
            failed(format!(
                "has a WAV too long for a CD: {}",
                wav_path.display()
            ))
        })?;
        let toc = Toc::new(sheet.tracks, lead_out)?;
        Ok(Self {
            disc: disc.clone(),
            toc,
            codes: sheet.codes,
            wav,
            audio,
            reads: HashMap::new(),
            speed_requests: 0,
        })
    }

    /// The same disc for the simulated drive (`discurator_drive::sim`), as
    /// the native reader's tests read it: the TOC, the codes and the audio,
    /// with the fake's read offset applied; and its errors as the drive's
    /// faults, for its profile: an unreadable sector fails as many reads (or
    /// always), and a C2 one is garbage flagged in the C2 pointers. Jitter
    /// and rereads have no equivalent, so they are left out.
    pub fn sim_disc(
        &mut self,
    ) -> Result<
        (
            discurator_drive::sim::SimDisc,
            Vec<discurator_drive::sim::Fault>,
        ),
        ReadError,
    > {
        use discurator_drive::sim::{Fault, FaultKind, SimDisc, SimTrack};
        let lead_out = self.toc.lead_out();
        let mut audio = vec![0; lead_out as usize * SECTOR_BYTES];
        self.samples(-i64::from(self.disc.read_offset), &mut audio)?;
        let tracks = self
            .toc
            .tracks()
            .iter()
            .map(|track| SimTrack {
                number: track.number,
                start: track.start,
                pregap: track.pregap,
                data: track.kind == crate::disc::TrackKind::Data,
                pre_emphasis: track.pre_emphasis,
                isrc: self.codes.isrcs.get(&track.number).cloned(),
            })
            .collect();
        let faults = self
            .disc
            .errors
            .iter()
            .filter_map(|rule| {
                let kind = match rule.kind {
                    ErrorKind::Unreadable => FaultKind::Fails(rule.times.unwrap_or(u32::MAX)),
                    ErrorKind::C2 => FaultKind::Garbage { c2: true },
                    ErrorKind::Reread => return None,
                };
                Some(Fault {
                    sectors: i64::from(rule.start)..i64::from(rule.start) + i64::from(rule.count),
                    kind,
                })
            })
            .collect();
        let mut disc = SimDisc::audio_disc(&[], lead_out, audio);
        disc.tracks = tracks;
        disc.mcn = self.codes.mcn.clone();
        disc.cd_text = self.codes.cd_text.clone();
        Ok((disc, faults))
    }

    /// How long reading `sector` once takes, at its speed now.
    fn sector_time(&self, sector: u32) -> Duration {
        let Some(speed) = &self.disc.speed else {
            return Duration::ZERO;
        };
        let slow = speed.ignores > 0 && self.speed_requests <= speed.ignores;
        let times = speed.times * crate::rip::speed::radius(sector) / if slow { 2.0 } else { 1.0 };
        Duration::from_secs_f64(1.0 / (times * f64::from(SECTORS_PER_SECOND)))
    }

    /// Fill `out` with the WAV's samples from sample `from` on, and silence
    /// where it has none.
    fn samples(&mut self, from: i64, out: &mut [u8]) -> io::Result<()> {
        out.fill(0);
        let count = (out.len() / SAMPLE_BYTES) as i64;
        let total = (self.audio.len / SAMPLE_BYTES as u64) as i64;
        let (low, high) = (from.max(0), (from + count).min(total));
        if low < high {
            let at = |sample: i64| (sample - from) as usize * SAMPLE_BYTES;
            self.wav.seek(SeekFrom::Start(
                self.audio.offset + low as u64 * SAMPLE_BYTES as u64,
            ))?;
            self.wav.read_exact(&mut out[at(low)..at(high)])?;
        }
        Ok(())
    }
}

impl DiscReader for FakeReader {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            c2: true,
            overread: Default::default(),
        }
    }

    fn engine(&self) -> String {
        "fake".to_owned()
    }

    fn toc(&mut self) -> Result<Toc, ReadError> {
        Ok(self.toc.clone())
    }

    fn codes(&mut self, _toc: &Toc) -> Result<Codes, ReadError> {
        Ok(self.codes.clone())
    }

    fn ask_speed(&mut self, speed: Speed) -> Option<SpeedAnswer> {
        if self.disc.speed.is_none() || speed == Speed::Unasked {
            return None;
        }
        self.speed_requests += 1;
        Some(SpeedAnswer {
            accepted: true,
            current: None,
        })
    }

    fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
        let lead_out = self.toc.lead_out();
        // It reads nothing outside the program area.
        let Some(first) = u32::try_from(request.start).ok().filter(|&first| {
            request.count > 0
                && first
                    .checked_add(request.count)
                    .is_some_and(|end| end <= lead_out)
        }) else {
            return Err(ReadError::OutOfRange {
                start: request.start,
                count: request.count,
                lead_out,
            });
        };
        let count = request.count as usize;
        let mut audio = vec![0; count * SECTOR_BYTES];
        let mut c2 = request.c2.then(|| vec![0; count * C2_BYTES]);
        let mut problems: Vec<Problem> = Vec::new();
        let mut retries = 0;
        let mut took = Duration::ZERO;
        for (index, sector) in (first..first + request.count).enumerate() {
            cancel.check()?;
            let read = self.reads.entry(sector).or_default();
            *read += 1;
            let read = *read;
            let shift: i64 = self
                .disc
                .jitter
                .iter()
                .filter(|rule| rule.applies(sector, read))
                .map(|rule| i64::from(rule.shift))
                .sum();
            let from = i64::from(sector) * SECTOR_SAMPLES as i64 - i64::from(self.disc.read_offset)
                + shift;
            let bytes = index * SECTOR_BYTES..(index + 1) * SECTOR_BYTES;
            self.samples(from, &mut audio[bytes.clone()])?;
            let mut cost = 1;
            let mut faulty = shift != 0;
            for rule in &self.disc.errors {
                if !rule.applies(sector, read) {
                    continue;
                }
                faulty = true;
                match rule.kind {
                    ErrorKind::Unreadable => {
                        audio[bytes.clone()].fill(0);
                        let first = u64::from(sector) * SECTOR_SAMPLES;
                        let samples = first..first + SECTOR_SAMPLES;
                        match problems.last_mut() {
                            Some(last)
                                if last.kind == ProblemKind::Unreadable
                                    && last.samples.end == samples.start => {}
                            _ => problems.push(Problem {
                                samples: samples.clone(),
                                kind: ProblemKind::Unreadable,
                            }),
                        }
                        problems.last_mut().expect("just pushed").samples.end = samples.end;
                    }
                    ErrorKind::C2 => {
                        // Different garbage at every read: an odd multiplier
                        // never gives 0 for reads 1 to 255.
                        let mask = (read as u8).wrapping_mul(0x9D);
                        for byte in &mut audio[bytes.clone()] {
                            *byte ^= mask;
                        }
                        if let Some(c2) = &mut c2 {
                            c2[index * C2_BYTES..(index + 1) * C2_BYTES].fill(0xFF);
                        }
                    }
                    ErrorKind::Reread => cost = REREAD_COST,
                }
            }
            retries += u32::from(faulty);
            took += self.sector_time(sector) * cost;
        }
        Ok(Sectors {
            start: request.start,
            audio,
            c2,
            problems,
            retries,
            took,
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::disc::{SECTORS_PER_SECOND, TrackKind};

    /// A directory under the system's temporary one, removed when dropped.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let path = std::env::temp_dir().join(format!(
                "discurator-agent-{name}-{}",
                u64::from_ne_bytes(random)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        pub fn write(&self, name: &str, contents: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Audio that is different everywhere, so a shifted or misplaced
    /// sample shows: xorshift, from `seed`.
    pub fn noise(samples: usize, seed: u32) -> Vec<u8> {
        let mut state = seed | 1;
        (0..samples * SAMPLE_BYTES / 4)
            .flat_map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()
            })
            .collect()
    }

    /// A made-up disc in a directory of its own: noise, with tracks of the
    /// given lengths in sectors after `htoa` sectors before track 1. Track 1
    /// has an ISRC, track 2 a pregap of 10 sectors, and the disc an MCN.
    pub struct Fixture {
        pub dir: TempDir,
        pub disc: FakeDisc,
        /// The WAV's audio: the whole disc.
        pub pcm: Vec<u8>,
        /// Where each track starts.
        pub starts: Vec<u32>,
    }

    impl Fixture {
        pub fn new(name: &str, htoa: u32, tracks: &[u32]) -> Self {
            let dir = TempDir::new(name);
            let sectors: u32 = htoa + tracks.iter().sum::<u32>();
            let pcm = noise(sectors as usize * SECTOR_SAMPLES as usize, sectors);
            dir.write("disc.wav", wav::file(&pcm));
            let msf = |sector: u32| {
                let seconds = sector / SECTORS_PER_SECOND;
                format!(
                    "{:02}:{:02}:{:02}",
                    seconds / 60,
                    seconds % 60,
                    sector % SECTORS_PER_SECOND
                )
            };
            let mut cue = "CATALOG 1234567890128\nFILE \"disc.wav\" WAVE\n".to_owned();
            let mut starts = Vec::new();
            let mut start = htoa;
            for (index, length) in tracks.iter().enumerate() {
                cue += &format!("  TRACK {:02} AUDIO\n", index + 1);
                if index == 0 {
                    cue += "    ISRC XXTST2600001\n";
                    if htoa > 0 {
                        cue += "    INDEX 00 00:00:00\n";
                    }
                }
                if index == 1 {
                    cue += &format!("    INDEX 00 {}\n", msf(start - 10));
                }
                cue += &format!("    INDEX 01 {}\n", msf(start));
                starts.push(start);
                start += length;
            }
            let cue = dir.write("disc.cue", cue);
            Self {
                dir,
                disc: FakeDisc {
                    cue,
                    device: None,
                    read_offset: 0,
                    errors: Vec::new(),
                    jitter: Vec::new(),
                    speed: None,
                },
                pcm,
                starts,
            }
        }

        /// Make these sectors digital silence.
        pub fn silence(&mut self, sectors: std::ops::Range<u32>) {
            let bytes = sectors.start as usize * SECTOR_BYTES..sectors.end as usize * SECTOR_BYTES;
            self.pcm[bytes].fill(0);
            self.dir.write("disc.wav", wav::file(&self.pcm));
        }

        pub fn reader(&self) -> FakeReader {
            FakeReader::open(&self.disc).unwrap()
        }

        /// The WAV's bytes for these samples.
        pub fn source(&self, samples: std::ops::Range<u64>) -> &[u8] {
            &self.pcm[samples.start as usize * SAMPLE_BYTES..samples.end as usize * SAMPLE_BYTES]
        }
    }

    fn read(reader: &mut FakeReader, start: i32, count: u32) -> Sectors {
        let request = ReadRequest {
            start,
            count,
            c2: true,
        };
        reader.read(&request, &Cancel::default()).unwrap()
    }

    #[test]
    fn the_toc_and_codes_come_from_the_cue_sheet() {
        let fixture = Fixture::new("fake-toc", 30, &[100, 200, 50]);
        let mut reader = fixture.reader();
        let toc = reader.toc().unwrap();
        assert_eq!(toc.lead_out(), 380);
        let starts: Vec<_> = toc.tracks().iter().map(|track| track.start).collect();
        assert_eq!(starts, [30, 130, 330]);
        assert_eq!(toc.track(2).unwrap().pregap, Some(120));
        assert!(
            toc.tracks()
                .iter()
                .all(|track| track.kind == TrackKind::Audio)
        );
        assert_eq!(toc.htoa(), Some(0..30));
        let codes = reader.codes(&toc).unwrap();
        assert_eq!(codes.mcn.as_deref(), Some("1234567890128"));
        assert_eq!(
            codes.isrcs.get(&1).map(String::as_str),
            Some("XXTST2600001")
        );
        assert_eq!(codes.isrcs.len(), 1);
    }

    #[test]
    fn reads_are_shifted_by_the_read_offset() {
        let mut fixture = Fixture::new("fake-offset", 0, &[20]);
        let mut reader = fixture.reader();
        let clean = read(&mut reader, 0, 20);
        assert_eq!(clean.audio, fixture.pcm);
        assert_eq!(clean.problems, []);
        assert_eq!(clean.c2.unwrap(), vec![0; 20 * C2_BYTES]);

        // A drive with the read offset +6 has at each position the sample
        // 6 before it.
        fixture.disc.read_offset = 6;
        let mut reader = fixture.reader();
        let shifted = read(&mut reader, 0, 20);
        assert_eq!(shifted.audio[..24], [0; 24]);
        assert_eq!(shifted.audio[24..], fixture.pcm[..fixture.pcm.len() - 24]);

        fixture.disc.read_offset = -6;
        let mut reader = fixture.reader();
        let shifted = read(&mut reader, 19, 1);
        assert_eq!(
            shifted.audio[..SECTOR_BYTES - 24],
            fixture.pcm[19 * SECTOR_BYTES + 24..]
        );
        assert_eq!(shifted.audio[SECTOR_BYTES - 24..], [0; 24]);
    }

    #[test]
    fn injected_errors_fail_as_often_as_they_say() {
        let mut fixture = Fixture::new("fake-errors", 0, &[20]);
        fixture.disc.errors = vec![
            ErrorRule {
                start: 5,
                count: 2,
                times: Some(2),
                kind: ErrorKind::Unreadable,
            },
            ErrorRule {
                start: 15,
                count: 1,
                times: None,
                kind: ErrorKind::Unreadable,
            },
            ErrorRule {
                start: 10,
                count: 1,
                times: Some(1),
                kind: ErrorKind::C2,
            },
        ];
        let mut reader = fixture.reader();
        let sector = |n: u64| n * SECTOR_SAMPLES..(n + 1) * SECTOR_SAMPLES;
        let unreadable = |samples| Problem {
            samples,
            kind: ProblemKind::Unreadable,
        };

        let first = read(&mut reader, 0, 20);
        assert_eq!(
            first.problems,
            [unreadable(5 * 588..7 * 588), unreadable(sector(15))]
        );
        assert_eq!(
            first.audio[5 * SECTOR_BYTES..7 * SECTOR_BYTES],
            [0; 2 * SECTOR_BYTES]
        );
        let c2 = first.c2.unwrap();
        assert!(
            c2[10 * C2_BYTES..11 * C2_BYTES]
                .iter()
                .all(|&byte| byte == 0xFF)
        );
        assert_eq!(c2.iter().filter(|&&byte| byte != 0).count(), C2_BYTES);
        assert_ne!(
            first.audio[10 * SECTOR_BYTES..11 * SECTOR_BYTES],
            fixture.pcm[10 * SECTOR_BYTES..11 * SECTOR_BYTES]
        );

        // Sector 6 alone is its second read, sector 5 not read again.
        let second = read(&mut reader, 6, 1);
        assert_eq!(second.problems, [unreadable(sector(6))]);

        let third = read(&mut reader, 0, 20);
        assert_eq!(
            third.problems,
            [unreadable(5 * 588..6 * 588), unreadable(sector(15))]
        );
        let fourth = read(&mut reader, 0, 20);
        assert_eq!(fourth.problems, [unreadable(sector(15))]);
        let mut expected = fixture.pcm.clone();
        expected[15 * SECTOR_BYTES..16 * SECTOR_BYTES].fill(0);
        assert_eq!(fourth.audio, expected);
        assert!(fourth.c2.unwrap().iter().all(|&byte| byte == 0));
    }

    #[test]
    fn jitter_shifts_the_first_reads() {
        let mut fixture = Fixture::new("fake-jitter", 0, &[20]);
        fixture.disc.jitter = vec![JitterRule {
            start: 4,
            count: 2,
            shift: 3,
            times: 1,
        }];
        let mut reader = fixture.reader();
        let first = read(&mut reader, 4, 2);
        assert_eq!(first.problems, []);
        assert_eq!(
            first.audio,
            fixture.pcm[4 * SECTOR_BYTES + 12..6 * SECTOR_BYTES + 12]
        );
        let second = read(&mut reader, 4, 2);
        assert_eq!(
            second.audio,
            fixture.pcm[4 * SECTOR_BYTES..6 * SECTOR_BYTES]
        );
    }

    #[test]
    fn reads_stay_on_the_disc_and_can_be_cancelled() {
        let fixture = Fixture::new("fake-range", 0, &[20]);
        let mut reader = fixture.reader();
        let request = |start, count| ReadRequest {
            start,
            count,
            c2: false,
        };
        assert!(matches!(
            reader.read(&request(19, 2), &Cancel::default()),
            Err(ReadError::OutOfRange { lead_out: 20, .. })
        ));
        assert!(matches!(
            reader.read(&request(0, 0), &Cancel::default()),
            Err(ReadError::OutOfRange { .. })
        ));
        assert!(
            reader
                .read(&request(19, 1), &Cancel::default())
                .unwrap()
                .c2
                .is_none()
        );
        let cancel = Cancel::default();
        cancel.cancel();
        assert!(matches!(
            reader.read(&request(0, 1), &cancel),
            Err(ReadError::Cancelled)
        ));
    }

    #[test]
    fn a_disc_that_isn_t_there_says_what_is_missing() {
        let fixture = Fixture::new("fake-missing", 0, &[20]);
        fs::remove_file(fixture.dir.0.join("disc.wav")).unwrap();
        let Err(error) = FakeReader::open(&fixture.disc) else {
            panic!("opened a disc without its WAV");
        };
        let error = error.to_string();
        assert!(error.contains("its WAV"), "{error}");
        assert!(error.contains("disc.wav"), "{error}");
    }

    #[test]
    fn the_configuration_reads_as_toml() {
        let disc: FakeDisc = toml_like(
            r#"
                cue = "/tmp/disc.cue"
                read_offset = 6
                errors = [
                    { start = 1000, count = 10, times = 2 },
                    { start = 2000, kind = "c2" },
                ]
                jitter = [{ start = 500, count = 40, shift = -3 }]
            "#,
        );
        assert_eq!(disc.read_offset, 6);
        assert_eq!(
            disc.errors[1],
            ErrorRule {
                start: 2000,
                count: 1,
                times: None,
                kind: ErrorKind::C2
            }
        );
        assert_eq!(disc.jitter[0].times, 1);
    }

    fn toml_like(text: &str) -> FakeDisc {
        use figment::{
            Figment,
            providers::{Format, Toml},
        };
        Figment::from(Toml::string(text)).extract().unwrap()
    }
}
