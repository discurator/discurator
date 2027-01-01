//! How a simulated drive behaves: its [`Profile`].

use std::{ops::Range, time::Duration};

use crate::{mmc::SubchannelOrder, sense::Sense};

/// Everything about a simulated drive that tests vary. The named profiles
/// ([`Profile::good`], [`Profile::caching`], [`Profile::plextor_like`],
/// [`Profile::swapped`]) are the usual starting points.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// INQUIRY's vendor, model and firmware, and the serial number page
    /// (`None`: the drive refuses the page).
    pub vendor: String,
    pub model: String,
    pub firmware: String,
    pub serial: Option<String>,
    pub cache: Cache,
    /// READ (12) with FUA empties the cache.
    pub fua_empties_cache: bool,
    pub c2: C2,
    /// Where READ CD puts the subchannel when it returns C2 too.
    pub order: SubchannelOrder,
    /// The subchannel returned with sector `n` is the one pressed at
    /// `n + subchannel_lag`.
    pub subchannel_lag: i32,
    /// One Q frame in this many fails its CRC, at sectors fixed by the
    /// disc's position; 0 for none.
    pub bad_q_every: u32,
    /// When READ SUB-CHANNEL gives the last ISRC it gave again rather
    /// than the track's, as some drives do (#924, #958).
    pub stale_isrc: StaleIsrc,
    pub faults: Vec<Fault>,
    /// Speed requests are taken and change nothing.
    pub ignores_speed: bool,
    /// Commands it refuses, by opcode, with this sense.
    pub refuses: Vec<(u8, Sense)>,
    /// The capabilities page's CD-DA stream is accurate bit.
    pub accurate_stream: bool,
    /// The capabilities page's and the CD Read feature's CD-TEXT bit.
    pub reports_cd_text: bool,
    /// Sectors it reads before sector 0 and from the lead-out on; it
    /// refuses a read past them.
    pub overread: Overread,
    pub timing: Timing,
}

/// The drive's audio cache.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Cache {
    /// Sectors it holds: the last ones read from the disc. 0 for none.
    pub sectors: u32,
    /// Sectors it reads past the last one asked for, into the cache.
    pub read_ahead: u32,
}

impl Cache {
    pub const NONE: Cache = Cache {
        sectors: 0,
        read_ahead: 0,
    };

    /// A cache of `kib` KiB of audio sectors.
    pub fn kib(kib: u32, read_ahead: u32) -> Self {
        Self {
            sectors: kib * 1024 / 2352,
            read_ahead,
        }
    }
}

/// The drive's C2 error pointers.
/// When READ SUB-CHANNEL repeats the last ISRC it gave.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StaleIsrc {
    /// Never: it gives each track's own.
    #[default]
    Never,
    /// While the head is outside the track asked about (#924).
    OutsideTrack,
    /// Always, once it has given one: the BC-12D2HT kept giving the track
    /// before's with the head in the track (#958).
    Always,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum C2 {
    /// It has none: the capabilities page says so, and the field is zeros.
    #[default]
    None,
    /// They flag exactly the bytes it got wrong.
    Honest,
    /// They also flag bytes in one clean sector in this many.
    False { every: u32 },
    /// They are a sector late: sector `n` comes with `n - 1`'s.
    Late,
}

/// A sector range the drive has trouble with, on every read from the disc
/// (a read the cache answers repeats what the disc gave).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub sectors: Range<i64>,
    pub kind: FaultKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    /// A READ CD that reaches it fails with MEDIUM ERROR this many times,
    /// counted per sector, then reads; `u32::MAX` for always.
    Fails(u32),
    /// It reads, but with different wrong audio each time it is read from
    /// the disc, flagged in the C2 pointers or not.
    Garbage { c2: bool },
    /// A READ CD of CD-DA that reaches it fails with ILLEGAL REQUEST, ASC
    /// 64h (illegal mode for this track), as some drives refuse a few audio
    /// sectors (#952); one of any sector type reads it if `any_reads`.
    Refused { any_reads: bool },
}

/// How far a drive reads outside the program area (#821).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Overread {
    /// Sectors before sector 0.
    pub lead_in: u32,
    /// Sectors from the lead-out on.
    pub lead_out: u32,
    /// It answers for them with the nearest sector of the program area,
    /// audio and subchannel, rather than what is there: a repeat, which
    /// isn't overreading (`overread::detect`).
    pub repeats: bool,
}

/// The timing model: what each command costs on the drive's clock.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    /// Each command's own cost.
    pub command: Duration,
    /// A seek to a sector other than the next one under the head: this,
    /// plus `seek_full` scaled by the distance over the whole disc.
    pub seek: Duration,
    pub seek_full: Duration,
    /// The drive's fastest, in times 1×, at the start of the disc (it reads
    /// CAV, so faster further out).
    pub inner_times: f64,
    /// The speed it reads at until it is asked for one, in times 1× at the
    /// start of the disc; `None` for its fastest.
    pub initial_times: Option<f64>,
    /// A sector the cache answers.
    pub cached_sector: Duration,
    /// Each command's time varies by up to this, either way, from a fixed
    /// seed: for timing too noisy to be sure of.
    pub noise: Duration,
    /// The noise stops once the drive's clock passes this: a drive that
    /// settles. `None` for noise throughout.
    pub noise_until: Option<Duration>,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            command: Duration::from_micros(200),
            seek: Duration::from_millis(60),
            seek_full: Duration::from_millis(80),
            inner_times: 20.0,
            initial_times: None,
            cached_sector: Duration::from_micros(30),
            noise: Duration::ZERO,
            noise_until: None,
        }
    }
}

impl Profile {
    /// No cache, honest C2, an accurate stream: the drive every test hopes
    /// for.
    pub fn good() -> Self {
        Self {
            vendor: "SIMUL".to_owned(),
            model: "GOOD DRIVE".to_owned(),
            firmware: "1.00".to_owned(),
            serial: Some("SIM0001".to_owned()),
            cache: Cache::NONE,
            fua_empties_cache: false,
            c2: C2::Honest,
            order: SubchannelOrder::C2First,
            subchannel_lag: 0,
            bad_q_every: 0,
            stale_isrc: StaleIsrc::Never,
            faults: Vec::new(),
            ignores_speed: false,
            refuses: Vec::new(),
            accurate_stream: true,
            reports_cd_text: true,
            overread: Overread::default(),
            timing: Timing::default(),
        }
    }

    /// A 4 MiB cache with read-ahead, which FUA doesn't empty.
    pub fn caching() -> Self {
        Self {
            model: "CACHING DRIVE".to_owned(),
            cache: Cache::kib(4096, 128),
            ..Self::good()
        }
    }

    /// A cache that FUA empties, and C2 pointers a sector late.
    pub fn plextor_like() -> Self {
        Self {
            model: "PLEXTOR-LIKE".to_owned(),
            cache: Cache::kib(1024, 64),
            fua_empties_cache: true,
            c2: C2::Late,
            ..Self::good()
        }
    }

    /// The subchannel before the C2 pointers, and two sectors late.
    pub fn swapped() -> Self {
        Self {
            model: "SWAPPED DRIVE".to_owned(),
            order: SubchannelOrder::SubchannelFirst,
            subchannel_lag: 2,
            ..Self::good()
        }
    }

    /// The kind of fault at `lba`, if any.
    pub fn fault_at(&self, lba: i64) -> Option<FaultKind> {
        self.faults
            .iter()
            .find(|fault| fault.sectors.contains(&lba))
            .map(|fault| fault.kind)
    }
}
