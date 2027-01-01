//! A simulated MMC drive (#809): a [`Transport`] that answers the
//! commands in [`mmc`](crate::mmc) from a made-up disc ([`SimDisc`]), as a
//! drive of a given [`Profile`] would, in modelled time. The engine is
//! tested against it at the command level, without hardware.
//!
//! **The disc** is built in code. Its subchannel is generated as pressed:
//! ADR 1 position frames, an MCN frame and an ISRC frame about one in a
//! hundred, the CRC stored inverted, interleaved into raw P-W, or formatted
//! Q. Its CD-TEXT is generated as lead-in packs (`SimDisc::cd_text_packs`).
//!
//! **The profile** sets what drives differ in: the cache and its
//! read-ahead, whether READ (12) with FUA empties it, the C2 pointers
//! (none, honest, false or late), the order of C2 and subchannel in READ
//! CD's answer, a lagging subchannel and bad Q frames, sectors that fail or
//! read as garbage, ignored speed requests, refused commands, the
//! accurate-stream bit, and reading into the lead-in and lead-out.
//!
//! **Time** is modelled, and each command's [`Completion::took`] is what it
//! would have taken:
//! - A read from the disc costs a seek unless it starts where the head is,
//!   then a sector's time at the speed there. The drive reads CAV: its
//!   speed grows with the radius, from [`Timing::inner_times`] at the start
//!   to about 2.4 times that at 80 minutes, within any speed it was asked
//!   for.
//! - A sector the cache answers takes [`Timing::cached_sector`]; one it
//!   read ahead and hasn't returned yet costs a sector's time, without a
//!   seek, as the drive was reading it anyway.
//!
//! **The cache** holds the last [`Cache::sectors`] read from the disc, one
//! contiguous run: a read elsewhere starts a new one. After each read from
//! the disc the drive reads [`Cache::read_ahead`] more into it. A read the
//! cache answers returns what the disc gave the first time, garbage
//! included, so comparing two reads it answered proves nothing: that is
//! what #812 has to defeat.
//!
//! **Faults** count per sector: each READ CD that reaches a failing sector
//! counts a try for it, and fails with MEDIUM ERROR while any sector it
//! reaches has tries left to fail. A sector that reads as garbage gives
//! different garbage each time it is read from the disc. A refused sector
//! fails every READ CD of CD-DA that reaches it with ILLEGAL REQUEST, and
//! one of any type too unless the fault says that reads it.
//!
//! A `SimDrive` is a handle: its clones share one drive, so a test can give
//! one to a reader and look at what it was asked through another.

mod disc;
mod profile;

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

pub use disc::{CdText, CdTextFields, SESSION_GAP, SimDisc, SimTrack};
pub use profile::{C2, Cache, Fault, FaultKind, Overread, Profile, StaleIsrc, Timing};

use crate::{
    mmc::{
        C2_BYTES, CD_READ_FEATURE, LEAD_OUT, Q_BYTES, RAW_SUBCHANNEL_BYTES, SECTOR_BYTES,
        SubchannelOrder,
    },
    sense::{Sense, SenseKey},
    subcode,
    transport::{Completion, Transport, TransportError},
};

/// Sectors on an 80-minute disc, for the radius and the seeks.
const FULL_DISC: f64 = 360_000.0;
/// The radius at 80 minutes over the radius at the start.
const OUTER_RADIUS: f64 = 2.4;

/// A simulated drive: see the module's docs.
#[derive(Clone)]
pub struct SimDrive(Arc<Mutex<State>>);

struct State {
    disc: Option<SimDisc>,
    profile: Profile,
    clock: Duration,
    /// The cache's run of sectors, in order, as read from the disc.
    cache: VecDeque<(i64, Stored)>,
    /// Cached sectors from here on were read ahead and not yet returned.
    prefetched_from: i64,
    /// The next sector under the head, if it is anywhere known.
    head: Option<i64>,
    /// Tries made at each failing sector.
    tries: HashMap<i64, u32>,
    /// Reads of each sector from the disc.
    disc_reads: HashMap<i64, u32>,
    /// The speed asked for, in times 1×: `None` for the drive's fastest.
    speed: Option<f64>,
    speed_requests: Vec<i32>,
    /// The C2 truth of the sector read last, for C2 a sector late.
    previous_c2: Box<[u8; C2_BYTES]>,
    commands: BTreeMap<u8, u32>,
    noise: u32,
    /// The ISRC READ SUB-CHANNEL gave last, for [`Profile::stale_isrc`].
    last_isrc: Option<String>,
}

/// A sector as the drive read it from the disc: its audio, and which bytes
/// it knows are wrong.
#[derive(Clone)]
struct Stored {
    audio: Box<[u8; SECTOR_BYTES]>,
    c2: Box<[u8; C2_BYTES]>,
}

impl SimDrive {
    /// A drive of `profile` with `disc` in it.
    pub fn new(disc: SimDisc, profile: Profile) -> Self {
        let speed = profile.timing.initial_times;
        Self(Arc::new(Mutex::new(State {
            disc: Some(disc),
            profile,
            clock: Duration::ZERO,
            cache: VecDeque::new(),
            prefetched_from: i64::MIN,
            head: None,
            tries: HashMap::new(),
            disc_reads: HashMap::new(),
            speed,
            speed_requests: Vec::new(),
            previous_c2: Box::new([0; C2_BYTES]),
            commands: BTreeMap::new(),
            noise: 0x9e37_79b9,
            last_isrc: None,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Take the disc out: the drive answers NOT READY until one goes in.
    pub fn eject(&self) -> Option<SimDisc> {
        let mut state = self.state();
        state.cache.clear();
        state.head = None;
        state.disc.take()
    }

    pub fn insert(&self, disc: SimDisc) {
        self.state().disc = Some(disc);
    }

    /// The drive's clock: the modelled time of every command so far.
    pub fn clock(&self) -> Duration {
        self.state().clock
    }

    /// How often `lba` was read from the disc (not from the cache).
    pub fn disc_reads(&self, lba: i64) -> u32 {
        self.state().disc_reads.get(&lba).copied().unwrap_or(0)
    }

    /// How many commands with this opcode it was sent.
    pub fn commands(&self, opcode: u8) -> u32 {
        self.state().commands.get(&opcode).copied().unwrap_or(0)
    }

    /// The speeds it was asked for, in order, as `select_speed` took them.
    pub fn speed_requests(&self) -> Vec<i32> {
        self.state().speed_requests.clone()
    }

    /// The sectors the cache holds now.
    pub fn cached(&self) -> Option<std::ops::Range<i64>> {
        let state = self.state();
        let first = state.cache.front()?.0;
        Some(first..state.cache.back()?.0 + 1)
    }

    /// Change the profile from now on.
    pub fn set_profile(&self, profile: Profile) {
        self.state().profile = profile;
    }
}

impl std::fmt::Debug for SimDrive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimDrive").finish_non_exhaustive()
    }
}

fn refuse(key: SenseKey, asc: u8, ascq: u8) -> TransportError {
    TransportError::Sense(Sense { key, asc, ascq })
}

fn illegal(asc: u8) -> TransportError {
    refuse(SenseKey::IllegalRequest, asc, 0)
}

impl Transport for SimDrive {
    fn execute(
        &mut self,
        cdb: &[u8],
        data: &mut [u8],
        _timeout: Duration,
    ) -> Result<Completion, TransportError> {
        let mut state = self.state();
        state.execute(cdb, data)
    }

    fn select_speed(&mut self, times: i32) -> Result<(), TransportError> {
        let mut state = self.state();
        state.speed_requests.push(times);
        if !state.profile.ignores_speed {
            state.speed = (times > 0).then_some(f64::from(times));
        }
        Ok(())
    }
}

impl State {
    fn execute(&mut self, cdb: &[u8], data: &mut [u8]) -> Result<Completion, TransportError> {
        let opcode = *cdb.first().ok_or_else(|| illegal(0x20))?;
        *self.commands.entry(opcode).or_default() += 1;
        let mut took = self.profile.timing.command;
        let result = self.answer(opcode, cdb, &mut took);
        took = self.noisy(took);
        self.clock += took;
        let answer = result?;
        let transferred = answer.len().min(data.len());
        data[..transferred].copy_from_slice(&answer[..transferred]);
        Ok(Completion {
            transferred,
            took,
            recovered: None,
        })
    }

    fn noisy(&mut self, took: Duration) -> Duration {
        let noise = self.profile.timing.noise;
        let settled = self
            .profile
            .timing
            .noise_until
            .is_some_and(|until| self.clock >= until);
        if noise.is_zero() || settled {
            return took;
        }
        self.noise ^= self.noise << 13;
        self.noise ^= self.noise >> 17;
        self.noise ^= self.noise << 5;
        let fraction = f64::from(self.noise) / f64::from(u32::MAX) * 2.0 - 1.0;
        let shift = noise.as_secs_f64() * fraction;
        Duration::from_secs_f64((took.as_secs_f64() + shift).max(0.0))
    }

    fn disc(&self) -> Result<&SimDisc, TransportError> {
        self.disc
            .as_ref()
            .ok_or_else(|| refuse(SenseKey::NotReady, 0x3a, 0x01))
    }

    fn answer(
        &mut self,
        opcode: u8,
        cdb: &[u8],
        took: &mut Duration,
    ) -> Result<Vec<u8>, TransportError> {
        if let Some((_, sense)) = self
            .profile
            .refuses
            .iter()
            .find(|(code, _)| *code == opcode)
        {
            return Err(TransportError::Sense(*sense));
        }
        let byte = |at: usize| cdb.get(at).copied().unwrap_or(0);
        match opcode {
            0x00 => self.disc().map(|_| Vec::new()),
            0x12 => self.inquiry(byte(1) & 1 != 0, byte(2)),
            0x5a => self.mode_sense(byte(2) & 0x3f),
            0x46 => Ok(self.configuration()),
            0x43 => self.read_toc(byte(2) & 0x0f, byte(1) & 0x02 != 0, byte(6)),
            0x42 => self.read_sub_channel(byte(3), byte(6)),
            0xbe => self.read_cd(cdb, took),
            0xa8 => {
                let length = u32::from_be_bytes([byte(6), byte(7), byte(8), byte(9)]);
                self.disc()?;
                if length != 0 {
                    // Audio sectors aren't READ (12)'s to read.
                    return Err(illegal(0x64));
                }
                if byte(1) & 0x08 != 0 && self.profile.fua_empties_cache {
                    self.cache.clear();
                }
                *took += Duration::from_millis(1);
                Ok(Vec::new())
            }
            _ => Err(illegal(0x20)),
        }
    }

    fn inquiry(&self, vpd: bool, page: u8) -> Result<Vec<u8>, TransportError> {
        let profile = &self.profile;
        if vpd {
            let serial = profile
                .serial
                .as_ref()
                .filter(|_| page == 0x80)
                .ok_or_else(|| illegal(0x24))?;
            let mut answer = vec![0x05, 0x80, 0, serial.len() as u8];
            answer.extend_from_slice(serial.as_bytes());
            return Ok(answer);
        }
        let field = |text: &str, length: usize| {
            let mut bytes: Vec<u8> = text.bytes().take(length).collect();
            bytes.resize(length, b' ');
            bytes
        };
        let mut answer = vec![0x05, 0x80, 0x05, 0x32, 91, 0, 0, 0];
        answer.extend(field(&profile.vendor, 8));
        answer.extend(field(&profile.model, 16));
        answer.extend(field(&profile.firmware, 4));
        answer.resize(96, 0);
        Ok(answer)
    }

    fn mode_sense(&self, page: u8) -> Result<Vec<u8>, TransportError> {
        if page != crate::mmc::CAPABILITIES_PAGE {
            return Err(illegal(0x24));
        }
        let profile = &self.profile;
        let kbs = |times: f64| (times * 176.4).round() as u16;
        let mut body = vec![0u8; 28];
        body[0] = 0x2a;
        body[1] = 26;
        body[2] = 0x03;
        body[4] = 0x41;
        body[5] = 0x01
            | if profile.accurate_stream { 0x02 } else { 0 }
            | if profile.c2 == C2::None { 0 } else { 0x10 }
            | 0x60;
        body[6] = 0x29;
        let fastest = profile.timing.inner_times * OUTER_RADIUS;
        body[8..10].copy_from_slice(&kbs(fastest).to_be_bytes());
        body[12..14].copy_from_slice(&2048u16.to_be_bytes());
        let current = self.speed.map_or(fastest, |speed| speed.min(fastest));
        body[14..16].copy_from_slice(&kbs(current).to_be_bytes());
        let mut answer = ((6 + body.len()) as u16).to_be_bytes().to_vec();
        answer.extend_from_slice(&[0; 6]);
        answer.extend(body);
        Ok(answer)
    }

    fn configuration(&self) -> Vec<u8> {
        let profile = &self.profile;
        let current = if self.disc.is_some() { 0x0008u16 } else { 0 };
        let mut answer = vec![0, 0, 0, 0, 0, 0];
        answer.extend_from_slice(&current.to_be_bytes());
        answer.extend_from_slice(&CD_READ_FEATURE.to_be_bytes());
        answer.push(0x08 | 0x02 | u8::from(self.disc.is_some()));
        answer.push(4);
        answer.push(
            u8::from(profile.reports_cd_text) | if profile.c2 == C2::None { 0 } else { 0x02 },
        );
        answer.extend_from_slice(&[0, 0, 0]);
        let length = (answer.len() - 4) as u32;
        answer[0..4].copy_from_slice(&length.to_be_bytes());
        answer
    }

    fn read_toc(&self, format: u8, msf: bool, number: u8) -> Result<Vec<u8>, TransportError> {
        let disc = self.disc()?;
        let address = |lba: i64| -> [u8; 4] {
            if msf {
                let sectors = (lba + 150).max(0) as u32;
                [
                    0,
                    (sectors / 4500) as u8,
                    (sectors / 75 % 60) as u8,
                    (sectors % 75) as u8,
                ]
            } else {
                (lba as i32).to_be_bytes()
            }
        };
        let first = disc.tracks.first().map_or(1, |track| track.number);
        let last = disc.tracks.last().map_or(1, |track| track.number);
        let mut answer = vec![0, 0];
        match format {
            0 => {
                answer.extend_from_slice(&[first, last]);
                for track in disc.tracks.iter().filter(|track| track.number >= number) {
                    answer.extend_from_slice(&[0, 0x10 | track.control(), track.number, 0]);
                    answer.extend_from_slice(&address(i64::from(track.start)));
                }
                let control = disc.tracks.last().map_or(0, SimTrack::control);
                answer.extend_from_slice(&[0, 0x10 | control, LEAD_OUT, 0]);
                answer.extend_from_slice(&address(i64::from(disc.lead_out)));
            }
            1 => {
                let (sessions, track) = match disc.second_session() {
                    Some(data) => (2, data),
                    None => (1, &disc.tracks[0]),
                };
                answer.extend_from_slice(&[
                    1,
                    sessions,
                    0,
                    0x10 | track.control(),
                    track.number,
                    0,
                ]);
                answer.extend_from_slice(&address(i64::from(track.start)));
            }
            2 => {
                let sessions: Vec<(u8, Vec<&SimTrack>, u32)> = match disc.second_session() {
                    Some(data) => vec![
                        (
                            1,
                            disc.tracks[..disc.tracks.len() - 1].iter().collect(),
                            disc.audio_end(),
                        ),
                        (2, vec![data], disc.lead_out),
                    ],
                    None => vec![(1, disc.tracks.iter().collect(), disc.lead_out)],
                };
                answer.extend_from_slice(&[1, sessions.len() as u8]);
                let msf = |lba: i64| {
                    let sectors = (lba + 150).max(0) as u32;
                    [
                        (sectors / 4500) as u8,
                        (sectors / 75 % 60) as u8,
                        (sectors % 75) as u8,
                    ]
                };
                for (session, tracks, lead_out) in &sessions {
                    let control = tracks[0].control();
                    let entry = |point: u8, p: [u8; 3]| {
                        [
                            *session,
                            0x10 | control,
                            0,
                            point,
                            0,
                            0,
                            0,
                            0,
                            p[0],
                            p[1],
                            p[2],
                        ]
                    };
                    let kind = if *session > 1 { 0x20 } else { 0x00 };
                    answer.extend(entry(0xa0, [tracks[0].number, kind, 0]));
                    answer.extend(entry(0xa1, [tracks[tracks.len() - 1].number, 0, 0]));
                    answer.extend(entry(0xa2, msf(i64::from(*lead_out))));
                    for track in tracks {
                        let mut row = entry(track.number, msf(i64::from(track.start)));
                        row[1] = 0x10 | track.control();
                        answer.extend(row);
                    }
                }
            }
            5 => {
                answer.extend_from_slice(&[0, 0]);
                for pack in disc.cd_text_packs() {
                    answer.extend_from_slice(&pack);
                }
            }
            _ => return Err(illegal(0x24)),
        }
        let length = (answer.len() - 2) as u16;
        answer[0..2].copy_from_slice(&length.to_be_bytes());
        Ok(answer)
    }

    fn read_sub_channel(&mut self, format: u8, track: u8) -> Result<Vec<u8>, TransportError> {
        let head = self.head;
        let stale = self.profile.stale_isrc;
        let disc = self.disc()?;
        let mut answer = vec![0, 0x15, 0, 20, format, 0, 0, 0];
        match format {
            0x02 => {
                answer.push(if disc.mcn.is_some() { 0x80 } else { 0 });
                let mut mcn = disc.mcn.clone().unwrap_or_default().into_bytes();
                mcn.resize(13, 0);
                answer.extend(mcn);
            }
            0x03 => {
                let found = disc
                    .tracks
                    .iter()
                    .find(|t| t.number == track)
                    .ok_or_else(|| illegal(0x24))?;
                answer[5] = 0x10 | found.control();
                answer[6] = track;
                let under_head = head
                    .and_then(|lba| disc.track_at(lba))
                    .is_some_and(|t| t.number == track);
                let repeats = match stale {
                    StaleIsrc::Never => false,
                    StaleIsrc::OutsideTrack => !under_head,
                    StaleIsrc::Always => true,
                };
                let given = match &self.last_isrc {
                    Some(last) if repeats => Some(last.clone()),
                    _ => found.isrc.clone(),
                };
                answer.push(if given.is_some() { 0x80 } else { 0 });
                let mut isrc = given.clone().unwrap_or_default().into_bytes();
                isrc.resize(12, 0);
                answer.extend(isrc);
                if given.is_some() {
                    self.last_isrc = given;
                }
            }
            _ => return Err(illegal(0x24)),
        }
        answer.resize(24, 0);
        Ok(answer)
    }

    /// The time to read `lba` from the disc at the speed there.
    fn sector_time(&self, lba: i64) -> Duration {
        let timing = &self.profile.timing;
        let fraction = (lba.max(0) as f64 / FULL_DISC).min(1.0);
        let radius = (1.0 + fraction * (OUTER_RADIUS * OUTER_RADIUS - 1.0)).sqrt();
        let mut times = timing.inner_times * radius;
        if let Some(asked) = self.speed {
            times = times.min(asked);
        }
        Duration::from_secs_f64(1.0 / (75.0 * times.max(0.1)))
    }

    fn seek_time(&self, from: Option<i64>, to: i64) -> Duration {
        let timing = &self.profile.timing;
        let distance = from.map_or(FULL_DISC / 2.0, |from| (from - to).abs() as f64);
        timing.seek + timing.seek_full.mul_f64((distance / FULL_DISC).min(1.0))
    }

    fn read_cd(&mut self, cdb: &[u8], took: &mut Duration) -> Result<Vec<u8>, TransportError> {
        let disc = self.disc()?;
        let sector_type = (cdb[1] >> 2) & 0x07;
        if sector_type > 1 {
            return Err(illegal(0x64));
        }
        let start = i64::from(i32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]));
        let count = i64::from(u32::from_be_bytes([0, cdb[6], cdb[7], cdb[8]]));
        let main = cdb[9];
        let error_field = (main >> 1) & 0x03;
        let c2_bytes = match error_field {
            0 => 0,
            1 => C2_BYTES,
            2 => C2_BYTES + 2,
            _ => return Err(illegal(0x24)),
        };
        let user_data = main & 0x10 != 0;
        let subchannel = cdb[10] & 0x07;
        let sub_bytes = match subchannel {
            0 => 0,
            1 | 4 => RAW_SUBCHANNEL_BYTES,
            2 => Q_BYTES,
            _ => return Err(illegal(0x24)),
        };
        let overread = self.profile.overread;
        let lowest = -i64::from(overread.lead_in);
        let highest = i64::from(disc.lead_out) + i64::from(overread.lead_out);
        let program = i64::from(disc.lead_out);
        if start < lowest || start + count > highest {
            return Err(illegal(0x21));
        }
        if (start..start + count).any(|lba| disc.is_data(lba)) {
            return Err(illegal(0x64));
        }
        let refused = |kind| match kind {
            Some(FaultKind::Refused { any_reads }) => sector_type == 1 || !any_reads,
            _ => false,
        };
        if (start..start + count).any(|lba| refused(self.profile.fault_at(lba))) {
            *took += self.seek_time(self.head, start);
            self.head = None;
            return Err(illegal(0x64));
        }
        // Faults first: a failing sector the read reaches counts a try, and
        // fails the read while it has tries left.
        let mut failed = false;
        for lba in start..start + count {
            if let Some(FaultKind::Fails(times)) = self.profile.fault_at(lba) {
                let tries = self.tries.entry(lba).or_default();
                if *tries < times {
                    *tries += 1;
                    failed = true;
                }
            }
        }
        if failed {
            *took += self.seek_time(self.head, start) + Duration::from_millis(500);
            self.head = None;
            return Err(refuse(SenseKey::MediumError, 0x11, 0x05));
        }
        let mut answer = Vec::with_capacity(count as usize * (SECTOR_BYTES + c2_bytes + sub_bytes));
        for asked in start..start + count {
            // A drive that repeats answers outside with the nearest sector
            // inside.
            let lba = if overread.repeats {
                asked.clamp(0, program - 1)
            } else {
                asked
            };
            let stored = self.sector(lba, took);
            let truth = stored.c2.clone();
            let reported: Box<[u8; C2_BYTES]> = match self.profile.c2 {
                C2::None => Box::new([0; C2_BYTES]),
                C2::Honest => truth.clone(),
                C2::False { every } => {
                    let mut c2 = truth.clone();
                    if every > 0 && lba.rem_euclid(i64::from(every)) == 0 {
                        c2[..4].fill(0xff);
                    }
                    c2
                }
                C2::Late => self.previous_c2.clone(),
            };
            self.previous_c2 = truth;
            let disc = self.disc.as_ref().expect("checked above");
            let mut sub = Vec::with_capacity(sub_bytes);
            if sub_bytes > 0 {
                let pressed = lba + i64::from(self.profile.subchannel_lag);
                let mut q = disc.q(pressed);
                let every = i64::from(self.profile.bad_q_every);
                if every > 0 && (pressed.wrapping_mul(2_654_435_761) >> 7).rem_euclid(every) == 0 {
                    q[4] ^= 0x01;
                }
                match subchannel {
                    1 => sub.extend(subcode::raw_from_q(&q, disc.p(pressed))),
                    2 => {
                        sub.extend(q);
                        sub.resize(Q_BYTES, 0);
                    }
                    _ => sub.resize(RAW_SUBCHANNEL_BYTES, 0),
                }
            }
            let mut c2 = Vec::with_capacity(c2_bytes);
            if c2_bytes > 0 {
                c2.extend_from_slice(&reported[..]);
                c2.resize(c2_bytes, 0);
            }
            if user_data {
                answer.extend_from_slice(&stored.audio[..]);
            }
            match self.profile.order {
                SubchannelOrder::C2First => {
                    answer.extend(c2);
                    answer.extend(sub);
                }
                SubchannelOrder::SubchannelFirst => {
                    answer.extend(sub);
                    answer.extend(c2);
                }
            }
        }
        if count > 0 {
            self.read_ahead(start + count);
        }
        Ok(answer)
    }

    /// One sector, from the cache or the disc, adding its time to `took`.
    fn sector(&mut self, lba: i64, took: &mut Duration) -> Stored {
        if let Some(stored) = self.cached_copy(lba) {
            if lba >= self.prefetched_from {
                *took += self.sector_time(lba);
                self.prefetched_from = lba + 1;
            } else {
                *took += self.profile.timing.cached_sector;
            }
            return stored;
        }
        if self.head != Some(lba) {
            *took += self.seek_time(self.head, lba);
        }
        *took += self.sector_time(lba);
        let stored = self.read_disc(lba);
        self.head = Some(lba + 1);
        self.cache_push(lba, stored.clone());
        self.prefetched_from = lba + 1;
        stored
    }

    /// `lba` from the cache, if it holds it: its run is contiguous.
    fn cached_copy(&self, lba: i64) -> Option<Stored> {
        let first = self.cache.front()?.0;
        let index = usize::try_from(lba - first).ok()?;
        self.cache.get(index).map(|(_, stored)| stored.clone())
    }

    /// Read `lba` from the disc, with its fault.
    fn read_disc(&mut self, lba: i64) -> Stored {
        let reads = self.disc_reads.entry(lba).or_default();
        *reads += 1;
        let reads = *reads;
        let disc = self.disc.as_ref().expect("a disc is in");
        let mut audio = Box::new(disc.sector_audio(lba));
        let mut c2 = Box::new([0u8; C2_BYTES]);
        if let Some(FaultKind::Garbage { c2: flagged }) = self.profile.fault_at(lba) {
            let seed = (lba as u32)
                .wrapping_mul(31)
                .wrapping_add(reads.wrapping_mul(7_919))
                | 1;
            audio.copy_from_slice(&SimDisc::noise(1, seed));
            if flagged {
                c2.fill(0xff);
            }
        }
        Stored { audio, c2 }
    }

    fn cache_push(&mut self, lba: i64, stored: Stored) {
        let size = self.profile.cache.sectors as usize;
        if size == 0 {
            return;
        }
        if self.cache.back().is_some_and(|(last, _)| last + 1 != lba) {
            self.cache.clear();
        }
        self.cache.push_back((lba, stored));
        while self.cache.len() > size {
            self.cache.pop_front();
        }
    }

    /// After a read ending before `next`, the drive reads ahead into its
    /// cache, as far as the disc's audio goes and a failing sector allows.
    fn read_ahead(&mut self, next: i64) {
        let ahead = i64::from(self.profile.cache.read_ahead);
        if self.profile.cache.sectors == 0 || ahead == 0 {
            return;
        }
        let Some(disc) = &self.disc else { return };
        let end = i64::from(disc.lead_out);
        let mut lba = self
            .cache
            .back()
            .map_or(next, |(last, _)| last + 1)
            .max(next);
        while lba < next + ahead && lba < end {
            let disc = self.disc.as_ref().expect("checked");
            if disc.is_data(lba)
                || matches!(
                    self.profile.fault_at(lba),
                    Some(FaultKind::Fails(_) | FaultKind::Refused { .. })
                )
            {
                break;
            }
            let stored = self.read_disc(lba);
            self.cache_push(lba, stored);
            lba += 1;
        }
        if lba > next {
            self.head = Some(lba);
        }
    }
}

#[cfg(test)]
mod tests;
