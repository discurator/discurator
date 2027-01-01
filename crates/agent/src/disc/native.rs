//! The native reader (ADR 0019): a [`DiscReader`] over `discurator-drive`,
//! which sends the drive's MMC commands itself. On Linux it opens the
//! drive's device with SG_IO ([`NativeReader::open`]); the tests give it the
//! simulated drive ([`NativeReader::with_transport`], `discurator_drive::sim`).
//!
//! A [`NativeReader`] reads one disc in one Drive: it reads the TOC when it
//! opens, so a new disc needs a new reader.
//!
//! **Opening.** It waits for the drive to be ready (TEST UNIT READY, a few
//! times while the drive says it is becoming ready), logs what INQUIRY and
//! the capabilities page (2Ah) say at debug, and warns when the page's
//! "CD-DA stream is accurate" bit is clear: the engine corrects no jitter,
//! and relies on the drive streaming accurately, as every drive of the last
//! twenty years does. A drive that doesn't would show as passes that never
//! agree.
//!
//! **The TOC** is READ TOC format 0, with LBAs: each track's start, whether
//! it is data or audio, and its pre-emphasis, and the lead-out; a
//! CD-Extra's data track is the second session's, as format 1 says, which
//! is logged at debug.
//!
//! **Pregaps.** A drive's TOC has none, so on opening the reader finds
//! each track's index 00 in the Q subchannel
//! (`subchannel::with_pregaps`, #328): READ CD with the raw P-W subchannel,
//! a few sectors at a time near each track's start. The same rules apply:
//! track 1 and the tracks around a data track are left alone, and a track
//! it can't settle has no pregap and a warning.
//!
//! **The MCN and ISRCs** come from READ SUB-CHANNEL, as libcdio reads them,
//! with the same checks: 13 digits not all zero, 12 letters and digits not
//! all zero. An ISRC the drive gives for more than one track may be the
//! drive repeating the last one it saw (#924), so each of those tracks'
//! is read from the track's own Q instead, with READ CD's raw P-W
//! subchannel (`subchannel::confirm_isrcs`, #958): what the Q has counts,
//! even when other tracks have it too, and a track whose Q has none has
//! none. A drive that refuses READ SUB-CHANNEL has neither.
//!
//! **CD-TEXT** (#819) comes from READ TOC format 5, read as
//! `discurator_drive::cd_text` says: the first block, in ISO 8859-1 or
//! ASCII; what it leaves out is logged at debug.
//!
//! **The speed** is asked through Linux's
//! `CDROM_SELECT_SPEED`, with the capabilities page's speeds before and
//! after logged at debug.
//!
//! **Reads** are READ CD of CD-DA, up to 64 KiB a command (27 sectors,
//! within what the drive's queue takes), each [`Sectors`] saying how long the
//! drive took and how often the reader had to send a command again. A
//! command that fails with transient sense (the drive becoming ready, a unit
//! attention, an aborted command) or times out is sent again, up to
//! [`TRANSIENT_RETRIES`] times. One the drive fails for the disc (a medium
//! or hardware error) is read again a sector at a time, each tried
//! [`SECTOR_TRIES`] times: a sector that never reads comes back as zeros,
//! [`ProblemKind::Unreadable`]. So is one the drive refuses as CD-DA
//! (ILLEGAL REQUEST, ASC 64h, illegal mode for this track) where the TOC
//! says the disc is audio, as some drives refuse a few sectors of some
//! discs (#952), except that a sector it refused is then tried once with
//! READ CD of any sector type: an answer to that is CD-DA, as a sector the
//! drive takes for data would come back short. Every other refusal, and a
//! refusal outside the audio, stops the read. The rip pipeline compares the
//! passes and rereads what disagrees, so the reader doesn't verify anything
//! itself.
//!
//! **The cache** (#812). Comparing two reads proves something only if each
//! reached the disc, and many drives keep the audio they read, and answer
//! a reread from it. So before a Rip ([`DiscReader::prepare`]), the reader
//! detects the drive's cache by timing (`discurator_drive::cache`), unless
//! the server's stored detection is this drive's (the same vendor, model,
//! firmware and serial, [`DiscReader::configure`], #816), or the Drive's
//! cache is set by hand: none, or a size, defeated by reading elsewhere.
//! A stored detection that wasn't sure is made again (#923).
//! A detection made now goes to the server ([`DiscReader::new_features`]),
//! which sends it back with the next Rip. Then it
//! remembers where its last read ended, and the cache's size behind and
//! after it (for read-ahead): before a read or a stream that overlaps
//! that, it empties the cache, with READ (12) with FUA where the detection
//! proved FUA works, else by reading the cache's size, and a second more,
//! far away. A detection that isn't sure counts as a 4 MiB cache. A read
//! that continues the last one (starting where it ended, or a read
//! offset's few sectors before) isn't emptied for: the next pass or chunk
//! reads what the drive hasn't returned yet. So a pass over a long track
//! costs nothing, and rereads of a chunk, and the copy pass of a track
//! shorter than the cache, cost a seek or two and the read elsewhere. The
//! time that takes isn't in [`Sectors::took`], which is the drive's
//! reading speed. The rip log's head says what was detected.
//!
//! **C2 pointers** (#813). On opening, where the capabilities page or the
//! CD Read feature says the drive has them, the reader reads a few sectors
//! with C2 and the raw subchannel to see where the drive puts them
//! (`discurator_drive::c2`). [`Capabilities::c2`] then says it has them,
//! and a read that asks for them returns them in [`Sectors::c2`], in the
//! 294-byte form. They are a hint, never a proof (ADR 0019): the pipeline
//! counts a read with C2 errors as unclean and rereads it, and never skips
//! the copy pass for a clean one, so a drive whose C2 is false costs
//! rereads, and one whose C2 comes a sector late (some Plextors) also
//! reports the sector after a bad one as unverified, though its audio is
//! right. Trusting a Drive's C2 more is #825. A Drive whose C2 is set
//! `off` by hand never asks for them. The rip log's head says what was
//! found, and for the cache and C2, whether detected now, detected before,
//! or set by hand.
//!
//! **Overread** (#821). Before a Rip ([`DiscReader::prepare`]), unless the
//! server's stored detection is this drive's, the reader detects whether
//! the drive reads the 10 sectors before sector 0 and after the lead-out,
//! and gives the disc's audio there rather than an error or a repeat of
//! the program area's (`discurator_drive::overread`). Where it does, and
//! the disc's audio reaches that edge (not a data track first, nor a
//! CD-Extra's lead-out, which its data session follows),
//! [`Capabilities::overread`] says so, and the rip pipeline reads the
//! samples a read offset puts there instead of making them silence. A read
//! there is a command of its own, and one that fails then is silence, with
//! a warning but no problem. The detection goes to the server with the
//! cache's, and the rip log's head has an `Overread:` line saying what was
//! detected and what the Rip does with it.
//!
//! It is the only engine (#818).

use std::{
    ops::Range,
    time::{Duration, Instant},
};

use discurator_drive::{
    Drive, Error as DriveError, Transport, TransportError,
    c2::C2Detection,
    cache::CacheDetection,
    mmc::{
        C2_BYTES, CapabilitiesPage, CdData, InquiryData, ReadCd, SectorType, SubchannelOrder,
        SubchannelSelection,
    },
    overread::OverreadDetection,
};

use discurator_protocol::{
    C2Features, C2Layout, C2Setting, CacheFeatures, CacheSetting, DriveFeatures, DriveTarget,
    Overread as OverreadFeatures,
};

use super::{
    Cancel, Capabilities, Codes, DiscReader, DriveSettings, KBS_PER_TIMES, Overread, Problem,
    ProblemKind, ReadError, ReadRequest, SECTOR_BYTES, SECTOR_SAMPLES, Sectors, Speed, SpeedAnswer,
    Toc, TocTrack, TrackKind, is_isrc, is_mcn,
    subchannel::{self, Subchannel},
    times_for,
};

/// How often a command that failed with transient sense is sent again.
pub const TRANSIENT_RETRIES: u32 = 3;

/// How often a sector the drive fails is tried, a sector at a time, before
/// it is unreadable.
pub const SECTOR_TRIES: u32 = 3;

/// The most a READ CD asks for: 64 KiB.
const MAX_READ_BYTES: usize = 64 * 1024;

/// How often TEST UNIT READY is tried while the drive becomes ready, half
/// a second apart.
const READY_TRIES: u32 = 20;

/// A disc in a drive, read with the native engine.
pub struct NativeReader {
    source: String,
    drive: Drive,
    toc: Toc,
    /// Sectors a READ CD asks for at most, and with C2 pointers.
    per_read: u32,
    per_read_c2: u32,
    /// The drive's C2 pointers, detected when it opened (#813).
    c2: C2Detection,
    /// Who the drive is, which its cache's detection is kept by.
    key: DriveKey,
    /// The drive's cache, once detected or remembered ([`DiscReader::prepare`]).
    cache: Option<Known>,
    /// Whether it reads into the lead-in and lead-out, once detected or
    /// remembered ([`DiscReader::prepare`], #821).
    overread: Option<(OverreadDetection, Origin)>,
    /// Where the last read ended: the drive's cache may hold its size
    /// behind it, and as much again after it for read-ahead.
    last_end: Option<u32>,
    /// The cache may hold anything: it was just detected, reading all over
    /// the disc.
    dirty: bool,
    /// How often the cache was emptied before a read.
    defeats: u32,
    /// The capabilities page's accurate-stream bit, if it answered.
    accurate_stream: Option<bool>,
    /// What the server keeps for the Drive (#816): its stored features and
    /// the overrides.
    settings: DriveSettings,
    /// The cache was detected now, and the features should go to the
    /// server ([`DiscReader::new_features`]).
    fresh: bool,
}

/// What `read-disc --probe` prints: what the drive says of itself, and
/// what the engine detects of it.
#[derive(Debug, Clone)]
pub struct Probe {
    pub key: DriveKey,
    pub device_type: Option<u8>,
    /// The capabilities page (2Ah), if the drive answered.
    pub page: Option<CapabilitiesPage>,
    /// GET CONFIGURATION, if the drive answered.
    pub configuration: Option<discurator_drive::mmc::Configuration>,
    pub c2: C2Detection,
    pub cache: CacheDetection,
    /// Whether it reads into the lead-in and the lead-out (#821).
    pub overread: OverreadDetection,
}

impl std::fmt::Display for Probe {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let yes = |value: bool| if value { "yes" } else { "no" };
        let key = &self.key;
        writeln!(f, "Drive: {} {}", key.vendor, key.model)?;
        writeln!(f, "Firmware: {}", key.firmware)?;
        writeln!(
            f,
            "Serial number: {}",
            key.serial.as_deref().unwrap_or("none")
        )?;
        writeln!(
            f,
            "Engine: native (discurator-drive {})",
            discurator_drive::VERSION
        )?;
        match &self.page {
            Some(page) => {
                writeln!(f, "Capabilities page (2Ah):")?;
                writeln!(f, "  CD-DA commands: {}", yes(page.cd_da_commands))?;
                writeln!(f, "  Accurate stream: {}", yes(page.accurate_stream))?;
                writeln!(f, "  C2 pointers: {}", yes(page.c2_pointers))?;
                writeln!(f, "  ISRC: {}, MCN: {}", yes(page.isrc), yes(page.upc))?;
                writeln!(f, "  Read speeds: {}", speeds(Some(page)))?;
                writeln!(
                    f,
                    "  Buffer: {} (not the audio cache)",
                    page.buffer_kib
                        .map_or("unknown".to_owned(), |kib| format!("{kib} KiB"))
                )?;
            }
            None => writeln!(f, "Capabilities page (2Ah): no answer")?,
        }
        match self
            .configuration
            .and_then(|configuration| configuration.cd_read)
        {
            Some(feature) => writeln!(
                f,
                "CD Read feature (1Eh): C2 {}, CD-TEXT {}",
                yes(feature.c2),
                yes(feature.cd_text)
            )?,
            None => writeln!(f, "CD Read feature (1Eh): none")?,
        }
        writeln!(f, "C2 pointers: {}", self.c2)?;
        writeln!(f, "Overread: {}", self.overread)?;
        writeln!(f, "Cache: {}", self.cache)?;
        let cached = self
            .cache
            .cached
            .map_or("none".to_owned(), |cached| format!("{cached:.1?}"));
        writeln!(
            f,
            "  A read from the disc: {:.1?}; a reread from the cache: {cached}",
            self.cache.seek
        )
    }
}

/// A drive, as its cache's detection is kept: vendor, model, firmware and
/// serial number.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct DriveKey {
    pub vendor: String,
    pub model: String,
    pub firmware: String,
    pub serial: Option<String>,
}

/// A cache detection, and where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Known {
    detection: CacheDetection,
    from: Origin,
}

/// Where what the reader knows of the drive came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    /// Detected now.
    Detected,
    /// Detected before, as the server keeps it (#816).
    Stored,
    /// Set by hand on the Drive.
    ByHand,
}

impl Origin {
    fn label(self) -> &'static str {
        match self {
            Origin::Detected => "detected",
            Origin::Stored => "detected before",
            Origin::ByHand => "set by hand",
        }
    }
}

/// Sectors read beyond the cache's size to empty it by reading elsewhere.
const EVICT_MARGIN: u32 = 75;

/// A read that starts this close before where the last one ended, or
/// where it ended, continues it: the next pass or chunk, a read offset's
/// few sectors back.
const CONTINUES: u32 = 4;

impl NativeReader {
    /// Open the drive `device` (`/dev/sr0`) read-only with SG_IO, and read
    /// its TOC.
    #[cfg(target_os = "linux")]
    pub fn open(device: &std::path::Path) -> Result<Self, ReadError> {
        let name = device.display().to_string();
        let transport = discurator_drive::SgIo::open(device).map_err(|error| {
            if error.raw_os_error() == Some(libc::ENOMEDIUM) {
                ReadError::NoDisc
            } else {
                ReadError::Drive(format!("can't open {name}: {error}"))
            }
        })?;
        Self::with_transport(&name, Box::new(transport))
    }

    /// Read the disc in the drive `transport` reaches, `source` naming it
    /// in logs and errors.
    pub fn with_transport(source: &str, transport: Box<dyn Transport>) -> Result<Self, ReadError> {
        let mut drive = Drive::new(transport);
        wait_until_ready(&mut drive, source)?;
        let inquiry = drive.inquiry().ok();
        let page = drive.capabilities().ok();
        log_drive(source, inquiry.as_ref(), page.as_ref());
        let key = DriveKey {
            vendor: inquiry
                .as_ref()
                .map(|i| i.vendor.clone())
                .unwrap_or_default(),
            model: inquiry
                .as_ref()
                .map(|i| i.product.clone())
                .unwrap_or_default(),
            firmware: inquiry
                .as_ref()
                .map(|i| i.revision.clone())
                .unwrap_or_default(),
            serial: drive.serial().ok().flatten(),
        };
        let toc = read_toc(&mut drive, source)?;
        let toc = subchannel::with_pregaps(&mut DriveSubchannel(&mut drive), toc, source);
        let limit = drive.max_transfer().min(MAX_READ_BYTES);
        let per_read = ReadCd::audio(0, 1).sectors_within(limit);
        let per_read_c2 = ReadCd {
            c2: true,
            ..ReadCd::audio(0, 1)
        }
        .sectors_within(limit);
        let c2 = detect_c2(&mut drive, source, &toc, page.as_ref())?;
        Ok(Self {
            source: source.to_owned(),
            drive,
            toc,
            per_read,
            per_read_c2,
            c2,
            key,
            cache: None,
            overread: None,
            last_end: None,
            dirty: false,
            defeats: 0,
            accurate_stream: page.map(|page| page.accurate_stream),
            settings: DriveSettings::default(),
            fresh: false,
        })
    }

    /// The C2 pointers are read: the drive has them, and the Drive's
    /// setting doesn't turn them off.
    fn c2_in_use(&self) -> bool {
        self.c2.supported && self.settings.c2 != C2Setting::Off
    }

    /// What the engine knows of the drive, as the server keeps it: who it
    /// is, its accurate stream, its C2 pointers, and its cache if it was
    /// detected rather than set by hand.
    pub fn features(&self) -> DriveFeatures {
        DriveFeatures {
            drive: DriveTarget::new(&self.source),
            engine: "native".to_owned(),
            engine_version: discurator_drive::VERSION.to_owned(),
            vendor: self.key.vendor.clone(),
            model: self.key.model.clone(),
            firmware: self.key.firmware.clone(),
            serial: self.key.serial.clone(),
            accurate_stream: self.accurate_stream,
            c2: Some(C2Features {
                supported: self.c2.supported,
                layout: self.c2.layout.map(|layout| match layout {
                    SubchannelOrder::C2First => C2Layout::C2First,
                    SubchannelOrder::SubchannelFirst => C2Layout::SubchannelFirst,
                }),
            }),
            cache: self
                .cache
                .filter(|known| known.from != Origin::ByHand)
                .map(|known| CacheFeatures {
                    caches: known.detection.caches,
                    kib: known.detection.kib,
                    fua_empties: known.detection.fua_empties,
                    sure: known.detection.sure,
                }),
            overread: self.overread.map(|(detection, _)| OverreadFeatures {
                lead_in: detection.lead_in,
                lead_out: detection.lead_out,
            }),
        }
    }

    /// The stored features, if they are this drive's: the same model,
    /// firmware and serial, detected by this engine.
    fn stored(&self) -> Option<&DriveFeatures> {
        self.settings.stored.as_ref().filter(|stored| {
            stored.engine == "native"
                && stored.vendor == self.key.vendor
                && stored.model == self.key.model
                && stored.firmware == self.key.firmware
                && stored.serial == self.key.serial
        })
    }

    /// Who the drive is.
    pub fn key(&self) -> &DriveKey {
        &self.key
    }

    /// The drive's cache, once [`DiscReader::prepare`] has detected or
    /// remembered it.
    pub fn cache(&self) -> Option<CacheDetection> {
        self.cache.map(|known| known.detection)
    }

    /// How often the reader has emptied the drive's cache before a read.
    pub fn defeats(&self) -> u32 {
        self.defeats
    }

    /// Detect the drive's cache now, whatever was detected before.
    pub fn detect_cache(&mut self) -> Result<CacheDetection, ReadError> {
        let audio = self.toc.audio_sectors();
        let area = audio.start as i32..audio.end as i32;
        let detection = discurator_drive::cache::detect(&mut self.drive, area)
            .map_err(|error| drive_error(&self.source, "detecting the cache failed", error))?;
        tracing::info!(device = self.source, cache = %detection, "detected the drive's cache");
        self.cache = Some(Known {
            detection,
            from: Origin::Detected,
        });
        self.fresh = true;
        // The detection read all over the disc, unless the disc was too
        // short to time anything on.
        self.dirty = !detection.seek.is_zero();
        Ok(detection)
    }

    /// Learn the drive's cache, as [`DiscReader::prepare`] does: set by
    /// hand, stored, or detected now.
    fn prepare_cache(&mut self) -> Result<(), ReadError> {
        let by_hand = |detection| Known {
            detection,
            from: Origin::ByHand,
        };
        match self.settings.cache {
            CacheSetting::None => {
                self.cache = Some(by_hand(CacheDetection::none(Duration::ZERO)));
            }
            CacheSetting::Size { kib } => {
                self.cache = Some(by_hand(CacheDetection {
                    caches: true,
                    kib,
                    fua_empties: false,
                    sure: true,
                    unsure: None,
                    tries: 0,
                    seek: Duration::ZERO,
                    cached: None,
                }));
            }
            CacheSetting::Detect | CacheSetting::Unknown => {
                // One that wasn't sure is detected again (#923): it may
                // have been the drive settling, and taking it as 4 MiB for
                // good makes every reread slow.
                let stored = self.stored().and_then(|stored| stored.cache);
                if let Some(cache) = stored.filter(|cache| !cache.sure) {
                    tracing::debug!(
                        device = self.source,
                        kib = cache.kib,
                        "the drive's cache, as detected before, wasn't sure: detecting it again"
                    );
                }
                match stored.filter(|cache| cache.sure) {
                    Some(cache) => {
                        let detection = CacheDetection {
                            caches: cache.caches,
                            kib: cache.kib,
                            fua_empties: cache.fua_empties,
                            sure: cache.sure,
                            unsure: None,
                            tries: 0,
                            seek: Duration::ZERO,
                            cached: None,
                        };
                        tracing::debug!(device = self.source, cache = %detection, "the drive's cache, as detected before");
                        self.cache = Some(Known {
                            detection,
                            from: Origin::Stored,
                        });
                    }
                    None => {
                        self.detect_cache()?;
                    }
                }
            }
        }
        Ok(())
    }

    /// Detect now whether the drive reads into the lead-in and the
    /// lead-out, whatever was detected before (#821).
    pub fn detect_overread(&mut self) -> Result<OverreadDetection, ReadError> {
        let audio = self.toc.audio_sectors();
        let detection = discurator_drive::overread::detect(
            &mut self.drive,
            audio.start as i32..audio.end as i32,
            self.toc.lead_out() as i32,
        )
        .map_err(|error| drive_error(&self.source, "detecting overreading failed", error))?;
        tracing::info!(device = self.source, overread = %detection, "detected whether the drive overreads");
        self.overread = Some((detection, Origin::Detected));
        self.fresh = true;
        // What it read at the disc's edges may answer the next read there
        // from the cache, which is no harm: it was read from the disc, and
        // isn't compared with anything.
        Ok(detection)
    }

    /// The sectors this disc may be read outside its program area: where
    /// the drive overreads, and the disc's audio reaches the edge (not
    /// after a data track first, or before a CD-Extra's data session).
    fn outside(&self) -> Overread {
        let Some((detection, _)) = self.overread else {
            return Overread::default();
        };
        let audio = self.toc.audio_sectors();
        let sectors = discurator_drive::overread::SECTORS;
        Overread {
            lead_in: if detection.lead_in && audio.start == 0 {
                sectors
            } else {
                0
            },
            lead_out: if detection.lead_out && audio.end == self.toc.lead_out() {
                sectors
            } else {
                0
            },
        }
    }

    /// `sectors` within the program area, for the cache's bookkeeping.
    fn inside(&self, sectors: &Range<i32>) -> Range<u32> {
        let lead_out = self.toc.lead_out() as i32;
        sectors.start.clamp(0, lead_out) as u32..sectors.end.clamp(0, lead_out) as u32
    }

    /// Read sectors outside the program area with one command: silence
    /// when the drive doesn't, which is what the pipeline made of them
    /// before it knew the drive overreads.
    fn read_outside(
        &mut self,
        sectors: Range<i32>,
        tally: &mut Tally,
    ) -> Result<Vec<u8>, ReadError> {
        let count = (sectors.end - sectors.start) as u32;
        let silence = vec![0; count as usize * SECTOR_BYTES];
        if count == 0 {
            return Ok(silence);
        }
        let started = Instant::now();
        match self.drive.read_cd(&ReadCd::audio(sectors.start, count)) {
            Ok(answer) if answer.value.audio.len() == silence.len() => {
                tally.took += answer.took;
                Ok(answer.value.audio)
            }
            Err(error) if error.is_no_medium() => Err(ReadError::NoDisc),
            answer => {
                tally.took += started.elapsed();
                tracing::warn!(
                    device = self.source,
                    start = sectors.start,
                    end = sectors.end,
                    error = answer.err().map(|error| error.to_string()),
                    "the drive didn't read outside the program area, though it did before: silence there"
                );
                Ok(silence)
            }
        }
    }

    /// Whether a read of `sectors` must empty the cache first: it overlaps
    /// what the cache may hold, and doesn't continue the last read. Only its
    /// first `size` sectors count: by the time a read gets past them, what
    /// it read itself has pushed the old ones out.
    fn must_defeat(&self, sectors: &Range<u32>, size: u32) -> bool {
        if size == 0 {
            return false;
        }
        if self.dirty {
            return true;
        }
        let Some(end) = self.last_end else {
            return false;
        };
        if sectors.start <= end && sectors.start + CONTINUES >= end {
            return false;
        }
        let window = i64::from(end) - i64::from(size)..i64::from(end) + i64::from(size);
        let reach = i64::from(sectors.end).min(i64::from(sectors.start) + i64::from(size));
        i64::from(sectors.start) < window.end && window.start < reach
    }

    /// What the drive says of itself and what the engine detects of it,
    /// detecting the cache anew: `read-disc --probe`.
    pub fn probe(&mut self) -> Result<Probe, ReadError> {
        let inquiry = self.drive.inquiry().ok();
        let page = self.capabilities_page();
        let configuration = self.drive.configuration().ok();
        let overread = self.detect_overread()?;
        let cache = self.detect_cache()?;
        Ok(Probe {
            key: self.key.clone(),
            device_type: inquiry.map(|inquiry| inquiry.device_type),
            page,
            configuration,
            c2: self.c2,
            cache,
            overread,
        })
    }

    /// Empty the drive's cache before a read of `sectors` if it must be
    /// (see the module's docs).
    fn defeat_cache(&mut self, sectors: Range<u32>) -> Result<(), ReadError> {
        let Some(known) = self.cache else {
            return Ok(());
        };
        let size = known.detection.defeat_sectors();
        if !self.must_defeat(&sectors, size) {
            return Ok(());
        }
        let started = Instant::now();
        let fua = known.detection.use_fua();
        if fua {
            self.drive
                .flush_cache(sectors.start as i32)
                .map_err(|error| drive_error(&self.source, "READ (12) with FUA failed", error))?;
            self.last_end = None;
        } else {
            let evict = self.eviction(sectors.clone(), size + EVICT_MARGIN);
            let mut tally = Tally::default();
            let mut at = evict.start;
            while at < evict.end {
                let count = self.per_read.min(evict.end - at);
                // A sector that fails here evicts as well as one that reads.
                let _evicted = self.read_command(at, count, false, &mut tally)?;
                at += count;
            }
            self.last_end = Some(evict.end);
        }
        self.dirty = false;
        self.defeats += 1;
        tracing::debug!(
            device = self.source,
            start = sectors.start,
            end = sectors.end,
            fua,
            took = ?started.elapsed(),
            "emptied the drive's cache"
        );
        Ok(())
    }

    /// Where to read `count` sectors to empty the cache before reading
    /// `sectors`: as far from them as the audio allows, at least twice the
    /// cache away where it can.
    fn eviction(&self, sectors: Range<u32>, count: u32) -> Range<u32> {
        let audio = self.toc.audio_sectors();
        let count = count.min(audio.len() as u32);
        let room_after = audio.end.saturating_sub(sectors.end);
        let room_before = sectors.start.saturating_sub(audio.start);
        if room_after >= room_before {
            let start = (sectors.end + 2 * count).min(audio.end - count);
            start..start + count
        } else {
            let start = sectors.start.saturating_sub(3 * count).max(audio.start);
            start..start + count
        }
    }

    /// Read the sectors, with no thought for the cache.
    fn read_sectors(
        &mut self,
        request: &ReadRequest,
        cancel: &Cancel,
    ) -> Result<Sectors, ReadError> {
        let mut audio = Vec::with_capacity(request.count as usize * SECTOR_BYTES);
        let with_c2 = request.c2 && self.c2_in_use();
        let mut c2 = with_c2.then(|| Vec::with_capacity(request.count as usize * C2_BYTES));
        let mut problems: Vec<Problem> = Vec::new();
        let mut tally = Tally::default();
        let sectors = request.sectors();
        let inside = self.inside(&sectors);
        // The lead-in first, if the read reaches into it.
        if sectors.start < 0 {
            let read = self.read_outside(sectors.start..sectors.end.min(0), &mut tally)?;
            if let Some(c2) = &mut c2 {
                c2.extend(std::iter::repeat_n(0, read.len() / SECTOR_BYTES * C2_BYTES));
            }
            audio.extend(read);
        }
        let end = inside.end;
        let mut start = inside.start;
        let per_read = if with_c2 {
            self.per_read_c2
        } else {
            self.per_read
        };
        while start < end {
            cancel.check()?;
            let count = per_read.min(end - start);
            match self.read_command(start, count, with_c2, &mut tally)? {
                Ok(read) => {
                    audio.extend(read.audio);
                    if let (Some(c2), Some(read)) = (&mut c2, read.c2) {
                        c2.extend(read);
                    }
                }
                Err(_) => {
                    // Again a sector at a time, to find which fail.
                    tally.retries += 1;
                    for sector in start..start + count {
                        cancel.check()?;
                        let mut read = None;
                        let mut refused = false;
                        for attempt in 0..SECTOR_TRIES {
                            if attempt > 0 {
                                tally.retries += 1;
                            }
                            match self.read_command(sector, 1, with_c2, &mut tally)? {
                                Ok(answer) => {
                                    read = Some(answer);
                                    break;
                                }
                                Err(miss) => refused |= miss == Miss::Refused,
                            }
                        }
                        if read.is_none() && refused {
                            tally.retries += 1;
                            read = self.read_any(sector, with_c2, &mut tally)?;
                        }
                        match read {
                            Some(read) => {
                                audio.extend(read.audio);
                                if let (Some(c2), Some(read)) = (&mut c2, read.c2) {
                                    c2.extend(read);
                                }
                            }
                            None => {
                                audio.extend(std::iter::repeat_n(0, SECTOR_BYTES));
                                // Its problem says it: C2 needn't.
                                if let Some(c2) = &mut c2 {
                                    c2.extend(std::iter::repeat_n(0, C2_BYTES));
                                }
                                unreadable(&mut problems, sector);
                            }
                        }
                    }
                }
            }
            start += count;
        }
        // Then the lead-out, if it reaches into that.
        let lead_out = self.toc.lead_out() as i32;
        if sectors.end > lead_out {
            let read = self.read_outside(sectors.start.max(lead_out)..sectors.end, &mut tally)?;
            if let Some(c2) = &mut c2 {
                c2.extend(std::iter::repeat_n(0, read.len() / SECTOR_BYTES * C2_BYTES));
            }
            audio.extend(read);
        }
        self.last_end = Some(end);
        Ok(Sectors {
            start: request.start,
            audio,
            c2,
            problems,
            retries: tally.retries,
            took: tally.took,
        })
    }

    fn check_range(&self, request: &ReadRequest) -> Result<(), ReadError> {
        let lead_out = self.toc.lead_out();
        let outside = self.outside();
        let start = i64::from(request.start);
        if request.count == 0
            || start < -i64::from(outside.lead_in)
            || start + i64::from(request.count) > i64::from(lead_out) + i64::from(outside.lead_out)
        {
            return Err(ReadError::OutOfRange {
                start: request.start,
                count: request.count,
                lead_out,
            });
        }
        Ok(())
    }

    /// The drive's capabilities page, if it answers.
    fn capabilities_page(&mut self) -> Option<CapabilitiesPage> {
        self.drive.capabilities().ok()
    }

    /// Read `count` sectors from `start` with one command, sending it again
    /// while it fails with transient sense. `Ok(Err(_))` when the drive fails
    /// it for the disc, or refuses audio sectors as CD-DA.
    fn read_command(
        &mut self,
        start: u32,
        count: u32,
        c2: bool,
        tally: &mut Tally,
    ) -> Result<Result<CdData, Miss>, ReadError> {
        let read = ReadCd {
            c2,
            ..ReadCd::audio(start as i32, count)
        };
        let mut transient = 0;
        loop {
            let started = Instant::now();
            match self.drive.read_cd(&read) {
                Ok(answer) => {
                    tally.took += answer.took;
                    return Ok(Ok(answer.value));
                }
                Err(error) => {
                    tally.took += started.elapsed();
                    match classify(&error) {
                        Failure::Transient if transient < TRANSIENT_RETRIES => {
                            transient += 1;
                            tally.retries += 1;
                            tracing::debug!(
                                device = self.source,
                                start,
                                count,
                                %error,
                                "READ CD failed, sending it again"
                            );
                        }
                        Failure::Transient | Failure::Disc => {
                            tracing::debug!(device = self.source, start, count, %error, "READ CD failed");
                            return Ok(Err(Miss::Disc));
                        }
                        Failure::Refused if self.is_audio(start, count) => {
                            tracing::debug!(
                                device = self.source,
                                start,
                                count,
                                %error,
                                "READ CD refused audio sectors"
                            );
                            return Ok(Err(Miss::Refused));
                        }
                        Failure::NoDisc => return Err(ReadError::NoDisc),
                        Failure::Refused | Failure::Drive => {
                            return Err(ReadError::Drive(format!(
                                "{} failed to read sectors {start}..{}: {error}",
                                self.source,
                                start + count
                            )));
                        }
                    }
                }
            }
        }
    }

    /// Read one sector the drive refused as CD-DA with READ CD of any
    /// sector type (#952). Its answer is CD-DA: a sector the drive takes
    /// for data has less user data, so its answer is short, and fails.
    /// `Ok(None)` when it fails.
    fn read_any(
        &mut self,
        sector: u32,
        c2: bool,
        tally: &mut Tally,
    ) -> Result<Option<CdData>, ReadError> {
        let read = ReadCd {
            c2,
            sector_type: SectorType::Any,
            ..ReadCd::audio(sector as i32, 1)
        };
        let started = Instant::now();
        match self.drive.read_cd(&read) {
            Ok(answer) => {
                tally.took += answer.took;
                tracing::debug!(
                    device = self.source,
                    sector,
                    "READ CD of any sector type read a sector refused as CD-DA"
                );
                Ok(Some(answer.value))
            }
            Err(error) if error.is_no_medium() => Err(ReadError::NoDisc),
            Err(error) => {
                tally.took += started.elapsed();
                tracing::debug!(device = self.source, sector, %error, "READ CD of any sector type failed");
                Ok(None)
            }
        }
    }

    /// The TOC says these sectors are audio.
    fn is_audio(&self, start: u32, count: u32) -> bool {
        let audio = self.toc.audio_sectors();
        audio.start <= start && start + count <= audio.end
    }
}

/// Why a command read nothing, when the read goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    /// The drive failed it for the disc.
    Disc,
    /// The drive refused audio sectors as CD-DA (#952).
    Refused,
}

/// A drive's raw P-W subchannel, read with READ CD.
struct DriveSubchannel<'a>(&'a mut Drive);

impl DriveSubchannel<'_> {
    /// Sectors a READ CD asks for at most: 39 KiB with the audio.
    const MAX_SECTORS: u32 = 16;
}

impl Subchannel for DriveSubchannel<'_> {
    fn read(&mut self, start: u32, count: u32) -> Result<Vec<u8>, ReadError> {
        let mut raw = Vec::with_capacity(count as usize * subchannel::SUBCHANNEL_BYTES);
        let mut first = start;
        while first < start + count {
            let sectors = (start + count - first).min(Self::MAX_SECTORS);
            let read = ReadCd {
                subchannel: SubchannelSelection::Raw,
                ..ReadCd::audio(first as i32, sectors)
            };
            let answer = self.0.read_cd(&read).map_err(|error| {
                if error.is_no_medium() {
                    return ReadError::NoDisc;
                }
                ReadError::Drive(format!(
                    "READ CD of the subchannel of sectors {first}..{} failed: {error}",
                    first + sectors
                ))
            })?;
            raw.extend(answer.value.subchannel.unwrap_or_default());
            first += sectors;
        }
        Ok(raw)
    }
}

/// What a read has cost so far.
#[derive(Default)]
struct Tally {
    took: Duration,
    retries: u32,
}

/// What a failed command means for the read.
enum Failure {
    /// Sending it again may work.
    Transient,
    /// The drive couldn't read the disc there.
    Disc,
    /// Illegal mode for this track: the drive refused the sectors as the
    /// sector type asked for. Where the TOC says they are audio, a few
    /// sectors the drive won't read as CD-DA (#952); elsewhere, the read
    /// was wrong.
    Refused,
    NoDisc,
    /// The drive or its link failed, or refused the command: rereading
    /// won't help.
    Drive,
}

fn classify(error: &DriveError) -> Failure {
    let Some(transport) = error.transport() else {
        return Failure::Drive;
    };
    if transport.is_no_medium() {
        return Failure::NoDisc;
    }
    if transport.is_transient() {
        return Failure::Transient;
    }
    match transport {
        TransportError::Sense(sense)
            if sense.is_medium_error()
                || sense.key == discurator_drive::SenseKey::HardwareError =>
        {
            Failure::Disc
        }
        TransportError::Sense(sense)
            if sense.key == discurator_drive::SenseKey::IllegalRequest && sense.asc == 0x64 =>
        {
            Failure::Refused
        }
        _ => Failure::Drive,
    }
}

fn drive_error(source: &str, what: &str, error: DriveError) -> ReadError {
    if error.is_no_medium() {
        ReadError::NoDisc
    } else {
        ReadError::Drive(format!("{source}: {what}: {error}"))
    }
}

/// TEST UNIT READY until the drive is ready: no disc is
/// [`ReadError::NoDisc`].
fn wait_until_ready(drive: &mut Drive, source: &str) -> Result<(), ReadError> {
    let mut tries = 0;
    loop {
        match drive.test_unit_ready() {
            Ok(()) => return Ok(()),
            Err(error) if error.is_transient() && tries + 1 < READY_TRIES => {
                tries += 1;
                tracing::debug!(device = source, %error, "waiting for the drive to be ready");
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(error) => return Err(drive_error(source, "the drive isn't ready", error)),
        }
    }
}

/// The drive's C2 pointers (`discurator_drive::c2`): tried when the
/// capabilities page or the CD Read feature says it has them, on sectors a
/// second into the first audio track.
fn detect_c2(
    drive: &mut Drive,
    source: &str,
    toc: &Toc,
    page: Option<&CapabilitiesPage>,
) -> Result<C2Detection, ReadError> {
    let feature = drive
        .configuration()
        .ok()
        .and_then(|configuration| configuration.cd_read)
        .is_some_and(|feature| feature.c2);
    let claimed = page.is_some_and(|page| page.c2_pointers) || feature;
    let audio = toc.audio_sectors();
    let lba = (audio.start + 75)
        .min(audio.end.saturating_sub(16))
        .max(audio.start);
    let detection = match discurator_drive::c2::detect(drive, lba as i32, claimed) {
        Ok(detection) => detection,
        Err(error) if error.is_no_medium() => return Err(ReadError::NoDisc),
        Err(error) => {
            tracing::warn!(device = source, %error, "couldn't detect the drive's C2 pointers, so they aren't used");
            C2Detection::NONE
        }
    };
    tracing::debug!(device = source, c2 = %detection, "the drive's C2 pointers");
    Ok(detection)
}

fn log_drive(source: &str, inquiry: Option<&InquiryData>, page: Option<&CapabilitiesPage>) {
    if let Some(inquiry) = inquiry {
        tracing::debug!(
            device = source,
            vendor = inquiry.vendor,
            model = inquiry.product,
            firmware = inquiry.revision,
            "the drive"
        );
    }
    match page {
        Some(page) => {
            tracing::debug!(device = source, capabilities = ?page, "the drive's capabilities page");
            if !page.accurate_stream {
                tracing::warn!(
                    device = source,
                    "the drive doesn't say its audio stream is accurate, and the native engine \
                     corrects no jitter: a rip whose passes never agree may be why"
                );
            }
        }
        None => tracing::warn!(
            device = source,
            "the drive doesn't answer MODE SENSE for its capabilities page"
        ),
    }
}

/// The TOC from READ TOC format 0 (see the module's docs).
fn read_toc(drive: &mut Drive, source: &str) -> Result<Toc, ReadError> {
    let answer = drive
        .toc()
        .map_err(|error| drive_error(source, "READ TOC failed", error))?;
    let mut tracks = Vec::new();
    for entry in answer.tracks() {
        let start = u32::try_from(entry.start).map_err(|_| {
            ReadError::Drive(format!(
                "{source}: the TOC starts track {} at {}, before the disc",
                entry.number, entry.start
            ))
        })?;
        tracks.push(TocTrack {
            number: entry.number,
            start,
            kind: if entry.control.data() {
                TrackKind::Data
            } else {
                TrackKind::Audio
            },
            pre_emphasis: entry.control.pre_emphasis(),
            pregap: None,
        });
    }
    let lead_out = answer
        .lead_out()
        .and_then(|lead_out| u32::try_from(lead_out).ok())
        .ok_or_else(|| ReadError::Drive(format!("{source}: the TOC has no lead-out")))?;
    if tracks.is_empty() {
        return Err(ReadError::NoDisc);
    }
    match drive.sessions() {
        Ok(sessions) => tracing::debug!(
            device = source,
            sessions = sessions.last_session,
            last_session_track = sessions.last_session_first_track,
            last_session_start = sessions.last_session_start,
            "the disc's sessions"
        ),
        Err(error) => tracing::debug!(device = source, %error, "READ TOC of the sessions failed"),
    }
    Ok(Toc::new(tracks, lead_out)?)
}

impl DiscReader for NativeReader {
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            c2: self.c2_in_use(),
            overread: self.outside(),
        }
    }

    fn engine(&self) -> String {
        format!("native (discurator-drive {})", discurator_drive::VERSION)
    }

    fn toc(&mut self) -> Result<Toc, ReadError> {
        Ok(self.toc.clone())
    }

    fn ask_speed(&mut self, speed: Speed) -> Option<SpeedAnswer> {
        let before = self.capabilities_page();
        let times = match speed {
            Speed::Unasked => {
                tracing::debug!(
                    device = self.source,
                    speeds = %speeds(before.as_ref()),
                    "not asking the drive for a read speed"
                );
                return None;
            }
            Speed::Full => -1,
            Speed::Maximum => 0,
            Speed::Times(times) => i32::from(times),
            Speed::Fastest => match before.and_then(|page| page.max_read_kbs) {
                Some(max) => times_for(max),
                None => {
                    tracing::debug!(
                        device = self.source,
                        speeds = %speeds(before.as_ref()),
                        "the drive doesn't say how fast it reads, so it isn't asked for a speed"
                    );
                    return None;
                }
            },
        };
        let result = self.drive.select_speed(times);
        let after = self.capabilities_page();
        tracing::debug!(
            device = self.source,
            asked = %speed,
            times,
            accepted = result.is_ok(),
            error = result.as_ref().err().map(ToString::to_string),
            before = %speeds(before.as_ref()),
            after = %speeds(after.as_ref()),
            "asked the drive for a read speed"
        );
        Some(SpeedAnswer {
            accepted: result.is_ok(),
            current: after
                .and_then(|page| page.current_read_kbs)
                .map(|kbs| f64::from(kbs) / KBS_PER_TIMES),
        })
    }

    fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError> {
        let source = self.source.clone();
        let refused = |what: &str, error: DriveError| -> Result<Option<String>, ReadError> {
            if error.is_no_medium() {
                return Err(ReadError::NoDisc);
            }
            tracing::debug!(device = source, %error, "READ SUB-CHANNEL of the {what} failed");
            Ok(None)
        };
        let mcn = match self.drive.mcn() {
            Ok(mcn) => mcn,
            Err(error) => refused("MCN", error)?,
        }
        .filter(|mcn| is_mcn(mcn));
        let mut isrcs = std::collections::BTreeMap::new();
        for track in toc.audio_tracks() {
            let isrc = match self.drive.isrc(track.number) {
                Ok(isrc) => isrc,
                Err(error) => refused("ISRC", error)?,
            };
            if let Some(isrc) = isrc.filter(|isrc| is_isrc(isrc)) {
                isrcs.insert(track.number, isrc);
            }
        }
        // An ISRC on more than one track may be the drive repeating one:
        // those tracks' come from their own Q (#958). Reading it moves the
        // head.
        if !subchannel::repeated_isrcs(&isrcs).is_empty() {
            self.dirty = true;
            isrcs = subchannel::confirm_isrcs(
                &mut DriveSubchannel(&mut self.drive),
                toc,
                isrcs,
                &self.source,
            )?;
        }
        let cd_text = match self.drive.cd_text_packs() {
            Ok(packs) => {
                let parsed = discurator_drive::cd_text::parse(&packs);
                tracing::debug!(
                    device = self.source,
                    packs = packs.len(),
                    bad_crc = parsed.bad_crc,
                    ignored = ?parsed.ignored,
                    "the disc's CD-TEXT"
                );
                parsed.text
            }
            Err(error) if error.is_no_medium() => return Err(ReadError::NoDisc),
            Err(error) => {
                tracing::debug!(device = self.source, %error, "READ TOC of the CD-TEXT failed");
                None
            }
        };
        Ok(Codes {
            mcn,
            isrcs,
            cd_text,
        })
    }

    fn configure(&mut self, settings: &DriveSettings) {
        self.settings = settings.clone();
    }

    fn prepare(&mut self) -> Result<(), ReadError> {
        if self.cache.is_none() {
            self.prepare_cache()?;
        }
        if self.overread.is_none() {
            match self.stored().and_then(|stored| stored.overread) {
                Some(stored) => {
                    let detection = OverreadDetection {
                        lead_in: stored.lead_in,
                        lead_out: stored.lead_out,
                    };
                    tracing::debug!(device = self.source, overread = %detection, "whether the drive overreads, as detected before");
                    self.overread = Some((detection, Origin::Stored));
                }
                None => {
                    self.detect_overread()?;
                }
            }
        }
        Ok(())
    }

    fn new_features(&mut self) -> Option<DriveFeatures> {
        std::mem::take(&mut self.fresh).then(|| self.features())
    }

    fn drive_features(&self) -> Vec<(&'static str, String)> {
        let c2 = if self.settings.c2 == C2Setting::Off {
            format!("{}, not used (set by hand)", self.c2)
        } else {
            format!("{} (detected)", self.c2)
        };
        let mut features = vec![("C2 pointers", c2)];
        if let Some((detection, from)) = self.overread {
            let outside = self.outside();
            let used = match (outside.lead_in > 0, outside.lead_out > 0) {
                (false, false) => "what a read offset puts outside the disc is silence",
                (true, false) => {
                    "a read offset's samples before the disc are read from the lead-in, and after it are silence"
                }
                (false, true) => {
                    "a read offset's samples after the disc are read from the lead-out, and before it are silence"
                }
                (true, true) => {
                    "a read offset's samples outside the disc are read from the lead-in or the lead-out"
                }
            };
            features.push((
                "Overread",
                format!("{detection} ({}): {used}", from.label()),
            ));
        }
        if let Some(known) = self.cache {
            features.push((
                "Cache",
                format!("{} ({})", known.detection, known.from.label()),
            ));
        }
        features
    }

    fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
        self.check_range(request)?;
        cancel.check()?;
        self.prepare()?;
        self.defeat_cache(self.inside(&request.sectors()))?;
        self.read_sectors(request, cancel)
    }

    fn read_stream(
        &mut self,
        request: &ReadRequest,
        piece: u32,
        cancel: &Cancel,
        each: &mut dyn FnMut(Sectors) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        self.check_range(request)?;
        cancel.check()?;
        self.prepare()?;
        // Once a stream: a pass reading on never overlaps its own window.
        self.defeat_cache(self.inside(&request.sectors()))?;
        let piece = piece.max(1);
        let end = request.sectors().end;
        let mut start = request.start;
        while start < end {
            let count = piece.min((end - start) as u32);
            let sectors = self.read_sectors(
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

/// Mark `sector` unreadable, joining the problem before it if it ends
/// there.
fn unreadable(problems: &mut Vec<Problem>, sector: u32) {
    let samples = u64::from(sector) * SECTOR_SAMPLES..u64::from(sector + 1) * SECTOR_SAMPLES;
    match problems.last_mut() {
        Some(last) if last.kind == ProblemKind::Unreadable && last.samples.end == samples.start => {
            last.samples.end = samples.end;
        }
        _ => problems.push(Problem {
            samples,
            kind: ProblemKind::Unreadable,
        }),
    }
}

/// The read speeds the capabilities page gives, for the log.
fn speeds(page: Option<&CapabilitiesPage>) -> String {
    let speed = |kbs: Option<u16>| match kbs {
        Some(kbs) => format!("{kbs} kB/s ({:.1}x)", f64::from(kbs) / KBS_PER_TIMES),
        None => "unknown".to_owned(),
    };
    format!(
        "current {}, max {}",
        speed(page.and_then(|page| page.current_read_kbs)),
        speed(page.and_then(|page| page.max_read_kbs))
    )
}

#[cfg(test)]
pub mod tests {
    use discurator_drive::sim::{Fault, FaultKind, Profile, SimDisc, SimDrive, SimTrack};

    use super::*;
    use crate::disc::fake::tests::Fixture;

    /// A native reader over the simulated drive of `profile`, with `disc`
    /// in it; and a handle on the drive.
    ///
    /// Each gets a serial number of its own, so that what one test's reader
    /// detected isn't remembered for another's.
    pub fn reader(disc: SimDisc, mut profile: Profile) -> (NativeReader, SimDrive) {
        static SERIALS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let serial = SERIALS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        profile.serial = Some(format!("SIM{serial:04}"));
        let sim = SimDrive::new(disc, profile);
        let reader = NativeReader::with_transport("sim", Box::new(sim.clone())).unwrap();
        (reader, sim)
    }

    /// The fixture's disc in the simulated drive of `profile`, with the
    /// fixture's errors as its faults.
    pub fn fixture_reader(fixture: &Fixture, mut profile: Profile) -> (NativeReader, SimDrive) {
        let (disc, faults) = fixture.reader().sim_disc().unwrap();
        profile.faults.extend(faults);
        reader(disc, profile)
    }

    fn disc() -> SimDisc {
        let mut disc = SimDisc::audio_disc(&[0, 300, 600], 900, SimDisc::noise(900, 3));
        disc.tracks[2].pre_emphasis = true;
        disc
    }

    fn read(reader: &mut NativeReader, start: i32, count: u32) -> Sectors {
        reader
            .read(
                &ReadRequest {
                    start,
                    count,
                    c2: false,
                },
                &Cancel::default(),
            )
            .unwrap()
    }

    #[test]
    fn the_toc_is_the_drive_s() {
        let (mut reader, _) = reader(disc(), Profile::good());
        let toc = reader.toc().unwrap();
        let starts: Vec<u32> = toc.tracks().iter().map(|track| track.start).collect();
        assert_eq!(starts, [0, 300, 600]);
        assert_eq!(toc.lead_out(), 900);
        assert!(toc.tracks()[2].pre_emphasis);
        // The disc has no pregaps.
        assert!(toc.tracks().iter().all(|track| track.pregap.is_none()));
        assert_eq!(
            reader.engine(),
            format!("native (discurator-drive {})", discurator_drive::VERSION)
        );
    }

    /// #328's disc (`subchannel::tests::PREGAPS`), eight tracks of 600
    /// sectors from index 01 to index 01, in the simulated drive.
    fn pregap_disc() -> SimDisc {
        let toc = crate::disc::subchannel::tests::disc(0, 600);
        let mut disc = SimDisc::audio_disc(&[], toc.lead_out(), Vec::new());
        disc.tracks = toc
            .tracks()
            .iter()
            .map(|track| SimTrack {
                pregap: track.pregap,
                pre_emphasis: track.pre_emphasis,
                ..SimTrack::audio(track.number, track.start)
            })
            .collect();
        disc
    }

    fn pregaps(toc: &Toc) -> std::collections::BTreeMap<u8, u32> {
        crate::disc::subchannel::tests::starts(toc)
    }

    #[test]
    fn the_subchannel_gives_the_pregaps() {
        let expected = pregaps(&crate::disc::subchannel::tests::disc(0, 600));
        assert_eq!(expected.len(), 6);
        // A drive whose subchannel is right; one a frame in fifty bad (cdrdao
        // counted up to 1% on a real disc) and a sector behind; one two sectors behind, with the subchannel before
        // C2; and a disc with an MCN, whose frames take a position's place
        // one in a hundred.
        let mut with_mcn = pregap_disc();
        with_mcn.mcn = Some("1234567890128".to_owned());
        for (index, (disc, profile)) in [
            (pregap_disc(), Profile::good()),
            (
                pregap_disc(),
                Profile {
                    bad_q_every: 50,
                    subchannel_lag: 1,
                    ..Profile::good()
                },
            ),
            (pregap_disc(), Profile::swapped()),
            (with_mcn, Profile::good()),
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("{index}: {}", profile.model);
            let (mut reader, sim) = reader(disc, profile);
            assert_eq!(pregaps(&reader.toc().unwrap()), expected, "{name}");
            // A few reads a track.
            assert!(
                sim.commands(0xbe) < 7 * 16,
                "{name}: {}",
                sim.commands(0xbe)
            );
        }
    }

    #[test]
    fn a_drive_that_can_t_read_the_subchannel_has_no_pregaps() {
        let profile = Profile {
            refuses: vec![(
                0xbe,
                discurator_drive::Sense {
                    key: discurator_drive::SenseKey::IllegalRequest,
                    asc: 0x24,
                    ascq: 0,
                },
            )],
            ..Profile::good()
        };
        let (mut reader, _) = reader(pregap_disc(), profile);
        assert!(pregaps(&reader.toc().unwrap()).is_empty());
    }

    #[test]
    fn a_cd_extra_s_data_track_is_in_the_toc() {
        let mut disc = disc();
        disc.tracks.push(SimTrack {
            data: true,
            ..SimTrack::audio(4, 900 + crate::disc::SESSION_GAP)
        });
        disc.lead_out = 900 + crate::disc::SESSION_GAP + 2_000;
        let (mut reader, _) = reader(disc, Profile::good());
        let toc = reader.toc().unwrap();
        assert_eq!(toc.data_track().map(|track| track.number), Some(4));
        assert_eq!(toc.audio_end(), 900);
        assert_eq!(toc.musicbrainz_toc(), "1+3+1050+150+450+750");
    }

    #[test]
    fn codes_are_checked_and_an_isrc_the_disc_repeats_is_kept() {
        let mut disc = disc();
        disc.mcn = Some("0000000000000".to_owned());
        disc.tracks[0].isrc = Some("ZZX990000001".to_owned());
        disc.tracks[1].isrc = Some("ZZX990000002".to_owned());
        disc.tracks[2].isrc = Some("ZZX990000002".to_owned());
        let (mut reader, _) = reader(disc.clone(), Profile::good());
        let toc = reader.toc().unwrap();
        let codes = reader.codes(&toc).unwrap();
        assert_eq!(codes.mcn, None, "an all-zero MCN is none");
        // Each track's own Q has its ISRC, so tracks 2 and 3 keep theirs.
        assert_eq!(
            codes.isrcs,
            [
                (1, "ZZX990000001".to_owned()),
                (2, "ZZX990000002".to_owned()),
                (3, "ZZX990000002".to_owned()),
            ]
            .into()
        );
        disc.mcn = Some("1234567890128".to_owned());
        let (mut reader, _) = self::reader(disc.clone(), Profile::good());
        assert_eq!(
            reader.codes(&toc).unwrap().mcn.as_deref(),
            Some("1234567890128")
        );
        // A disc with the same ISRC on every track (#958).
        for track in &mut disc.tracks {
            track.isrc = Some("ZZX990000007".to_owned());
        }
        let (mut reader, _) = self::reader(disc, Profile::good());
        assert_eq!(
            reader.codes(&toc).unwrap().isrcs,
            (1..=3).map(|n| (n, "ZZX990000007".to_owned())).collect()
        );
    }

    #[test]
    fn an_isrc_the_drive_repeats_is_read_from_the_track_s_q() {
        use discurator_drive::sim::StaleIsrc;
        let mut disc = disc();
        for (track, isrc) in
            disc.tracks
                .iter_mut()
                .zip(["ZZX990000001", "ZZX990000002", "ZZX990000003"])
        {
            track.isrc = Some(isrc.to_owned());
        }
        let stale = |stale_isrc| Profile {
            stale_isrc,
            ..Profile::good()
        };
        // The drive gives every track after the first the ISRC it gave
        // last: until the head is in the track (#924), or even then, as
        // the BC-12D2HT did (#958). The sectors' Q has each track's.
        for profile in [StaleIsrc::OutsideTrack, StaleIsrc::Always] {
            let (mut reader, sim) = reader(disc.clone(), stale(profile));
            let toc = reader.toc().unwrap();
            let read = sim.commands(0xbe);
            let codes = reader.codes(&toc).unwrap();
            assert_eq!(
                codes.isrcs,
                [
                    (1, "ZZX990000001".to_owned()),
                    (2, "ZZX990000002".to_owned()),
                    (3, "ZZX990000003".to_owned()),
                ]
                .into(),
                "{profile:?}"
            );
            assert!(sim.commands(0xbe) > read, "read the Q");
        }
        // An ISRC the track's Q doesn't have is dropped: only track 1 has
        // one, which the drive gives tracks 2 and 3 too.
        disc.tracks[1].isrc = None;
        disc.tracks[2].isrc = None;
        let (mut reader, _) = self::reader(disc, stale(StaleIsrc::Always));
        let toc = reader.toc().unwrap();
        assert_eq!(
            reader.codes(&toc).unwrap().isrcs,
            [(1, "ZZX990000001".to_owned())].into()
        );
    }

    #[test]
    fn cd_text_comes_with_the_codes_and_into_the_rip_log() {
        use discurator_drive::sim::{CdText, CdTextFields};
        let mut disc = disc();
        let fields = |title: &str| CdTextFields {
            title: Some(title.to_owned()),
            ..CdTextFields::default()
        };
        let text = CdText {
            album: CdTextFields {
                performer: Some("Nobody".to_owned()),
                ..fields("A Made-up Album")
            },
            tracks: [(1, fields("One")), (3, fields("Three"))].into(),
        };
        disc.cd_text = Some(text.clone());
        let (mut reader, _) = reader(disc, Profile::good());
        let toc = reader.toc().unwrap();
        let codes = reader.codes(&toc).unwrap();
        assert_eq!(codes.cd_text, Some(text));
        let log = crate::rip_log::disc(&toc, &codes);
        assert!(
            log.ends_with(
                "CD-TEXT:\n  album title: A Made-up Album\n  album performer: Nobody\n  \
                 track 01 title: One\n  track 03 title: Three\n"
            ),
            "{log}"
        );
        // A disc without any has none.
        let (mut reader, _) = self::reader(self::disc(), Profile::good());
        assert_eq!(reader.codes(&toc).unwrap().cd_text, None);
    }

    #[test]
    fn a_drive_that_refuses_read_sub_channel_has_no_codes() {
        let mut disc = disc();
        disc.mcn = Some("1234567890128".to_owned());
        let profile = Profile {
            refuses: vec![(
                0x42,
                discurator_drive::Sense {
                    key: discurator_drive::SenseKey::IllegalRequest,
                    asc: 0x20,
                    ascq: 0,
                },
            )],
            ..Profile::good()
        };
        let (mut reader, _) = reader(disc, profile);
        let toc = reader.toc().unwrap();
        let codes = reader.codes(&toc).unwrap();
        assert_eq!((codes.mcn, codes.isrcs.len()), (None, 0));
    }

    #[test]
    fn reads_are_bit_exact_and_say_how_long_they_took() {
        let disc = disc();
        let (mut reader, sim) = reader(disc.clone(), Profile::good());
        reader.prepare().unwrap();
        let before = sim.commands(0xbe);
        let sectors = read(&mut reader, 250, 100);
        assert_eq!(
            sectors.audio,
            disc.audio[250 * SECTOR_BYTES..350 * SECTOR_BYTES]
        );
        assert_eq!(sectors.problems, []);
        assert_eq!(sectors.retries, 0);
        assert!(sectors.took > Duration::ZERO);
        // 100 sectors at 27 a command.
        assert_eq!(sim.commands(0xbe) - before, 4);
        assert!(matches!(
            reader.read(
                &ReadRequest {
                    start: 850,
                    count: 51,
                    c2: false
                },
                &Cancel::default()
            ),
            Err(ReadError::OutOfRange { .. })
        ));
    }

    #[test]
    fn a_sector_that_fails_a_few_times_reads_and_counts_its_retries() {
        let disc = disc();
        let (mut reader, _) = reader(
            disc.clone(),
            Profile {
                faults: vec![Fault {
                    sectors: 105..106,
                    kind: FaultKind::Fails(2),
                }],
                ..Profile::good()
            },
        );
        let sectors = read(&mut reader, 100, 10);
        assert_eq!(
            sectors.audio,
            disc.audio[100 * SECTOR_BYTES..110 * SECTOR_BYTES]
        );
        assert_eq!(sectors.problems, []);
        assert!(sectors.retries >= 2, "{}", sectors.retries);
    }

    #[test]
    fn a_sector_that_never_reads_is_zeros_and_unreadable() {
        let disc = disc();
        let (mut reader, _) = reader(
            disc.clone(),
            Profile {
                faults: vec![Fault {
                    sectors: 105..107,
                    kind: FaultKind::Fails(u32::MAX),
                }],
                ..Profile::good()
            },
        );
        let sectors = read(&mut reader, 100, 10);
        assert_eq!(
            sectors.problems,
            [Problem {
                samples: 105 * SECTOR_SAMPLES..107 * SECTOR_SAMPLES,
                kind: ProblemKind::Unreadable,
            }]
        );
        assert!(
            sectors.audio[5 * SECTOR_BYTES..7 * SECTOR_BYTES]
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(
            sectors.audio[..5 * SECTOR_BYTES],
            disc.audio[100 * SECTOR_BYTES..105 * SECTOR_BYTES]
        );
        assert_eq!(
            sectors.audio[7 * SECTOR_BYTES..],
            disc.audio[107 * SECTOR_BYTES..110 * SECTOR_BYTES]
        );
    }

    /// A drive that refuses sectors 105 and 106 as CD-DA, and reads them
    /// with any sector type if `any_reads`.
    fn refusing(any_reads: bool) -> Profile {
        Profile {
            faults: vec![Fault {
                sectors: 105..107,
                kind: FaultKind::Refused { any_reads },
            }],
            ..Profile::good()
        }
    }

    #[test]
    fn audio_sectors_the_drive_refuses_are_zeros_and_unreadable() {
        let disc = disc();
        let (mut reader, sim) = reader(disc.clone(), refusing(false));
        reader.prepare().unwrap();
        let before = sim.commands(0xbe);
        let sectors = read(&mut reader, 100, 10);
        assert_eq!(
            sectors.problems,
            [Problem {
                samples: 105 * SECTOR_SAMPLES..107 * SECTOR_SAMPLES,
                kind: ProblemKind::Unreadable,
            }]
        );
        assert!(
            sectors.audio[5 * SECTOR_BYTES..7 * SECTOR_BYTES]
                .iter()
                .all(|&byte| byte == 0)
        );
        assert_eq!(
            sectors.audio[..5 * SECTOR_BYTES],
            disc.audio[100 * SECTOR_BYTES..105 * SECTOR_BYTES]
        );
        assert_eq!(
            sectors.audio[7 * SECTOR_BYTES..],
            disc.audio[107 * SECTOR_BYTES..110 * SECTOR_BYTES]
        );
        // The read, then each of the 10 sectors once, but the refused ones
        // SECTOR_TRIES times and once more with any sector type.
        let per_refused = SECTOR_TRIES + 1;
        assert_eq!(
            sim.commands(0xbe) - before,
            1 + 8 + 2 * per_refused,
            "{}",
            sim.commands(0xbe) - before
        );
        // The read goes on after them.
        assert_eq!(read(&mut reader, 107, 20).problems, []);
    }

    #[test]
    fn audio_sectors_refused_as_cd_da_are_read_with_any_sector_type() {
        let disc = disc();
        let (mut reader, _) = reader(disc.clone(), refusing(true));
        let sectors = read(&mut reader, 100, 10);
        assert_eq!(sectors.problems, []);
        assert_eq!(
            sectors.audio,
            disc.audio[100 * SECTOR_BYTES..110 * SECTOR_BYTES]
        );
        assert!(sectors.retries > 2 * SECTOR_TRIES, "{}", sectors.retries);
    }

    #[test]
    fn any_other_refusal_stops_the_read() {
        let refusal = |asc| {
            (
                0xbe,
                discurator_drive::Sense {
                    key: discurator_drive::SenseKey::IllegalRequest,
                    asc,
                    ascq: 0,
                },
            )
        };
        let request = |start| ReadRequest {
            start,
            count: 10,
            c2: false,
        };
        // An invalid field.
        let (mut reader, sim) = reader(disc(), Profile::good());
        sim.set_profile(Profile {
            refuses: vec![refusal(0x24)],
            ..Profile::good()
        });
        let error = reader.read(&request(100), &Cancel::default()).unwrap_err();
        assert!(
            matches!(&error, ReadError::Drive(message) if message.contains("sectors 100..110")),
            "{error:?}"
        );
        // Illegal mode, where the TOC says the disc isn't audio: a CD-Extra's
        // data track.
        let mut disc = self::disc();
        let data = 900 + crate::disc::SESSION_GAP;
        disc.tracks.push(SimTrack {
            data: true,
            ..SimTrack::audio(4, data)
        });
        disc.lead_out = data + 2_000;
        let (mut reader, _) = self::reader(disc, Profile::good());
        let error = reader
            .read(&request(data as i32), &Cancel::default())
            .unwrap_err();
        assert!(matches!(error, ReadError::Drive(_)), "{error:?}");
    }

    #[test]
    fn transient_sense_is_sent_again_and_counted() {
        let (mut reader, sim) = reader(disc(), Profile::good());
        sim.set_profile(Profile {
            refuses: vec![(
                0xbe,
                discurator_drive::Sense {
                    key: discurator_drive::SenseKey::UnitAttention,
                    asc: 0x28,
                    ascq: 0,
                },
            )],
            ..Profile::good()
        });
        // Every READ CD is refused, so each is tried, then a sector at a
        // time, and each sector is unreadable.
        let sectors = read(&mut reader, 0, 2);
        assert_eq!(sectors.problems.len(), 1);
        assert!(sectors.retries > TRANSIENT_RETRIES);
        // A disc that has gone is an error of the whole read.
        sim.set_profile(Profile::good());
        sim.eject();
        assert!(matches!(
            reader.read(
                &ReadRequest {
                    start: 0,
                    count: 2,
                    c2: false
                },
                &Cancel::default()
            ),
            Err(ReadError::NoDisc)
        ));
    }

    #[test]
    fn an_empty_drive_has_no_disc() {
        let sim = SimDrive::new(disc(), Profile::good());
        sim.eject();
        assert!(matches!(
            NativeReader::with_transport("sim", Box::new(sim)),
            Err(ReadError::NoDisc)
        ));
    }

    #[test]
    fn speeds_are_asked_through_the_drive() {
        let (mut reader, sim) = reader(disc(), Profile::good());
        assert_eq!(reader.ask_speed(Speed::Unasked), None);
        let answer = reader.ask_speed(Speed::Times(8)).unwrap();
        assert!(answer.accepted);
        assert_eq!(answer.current.map(f64::round), Some(8.0));
        reader.ask_speed(Speed::Maximum).unwrap();
        reader.ask_speed(Speed::Full).unwrap();
        // The simulated drive's fastest is 48x: 8467 kB/s, asked as 48.
        reader.ask_speed(Speed::Fastest).unwrap();
        assert_eq!(sim.speed_requests(), [8, 0, -1, 48]);
    }

    /// A disc long enough to detect a cache on: five tracks of two minutes.
    fn long_disc() -> SimDisc {
        SimDisc::audio_disc(&[0, 9_000, 18_000, 27_000, 36_000], 45_000, Vec::new())
    }

    fn stream(reader: &mut NativeReader, sectors: std::ops::Range<i32>) {
        let request = ReadRequest {
            start: sectors.start,
            count: sectors.len() as u32,
            c2: false,
        };
        reader
            .read_stream(&request, 32, &Cancel::default(), &mut |_| Ok(()))
            .unwrap();
    }

    #[test]
    fn the_cache_is_detected_once_and_the_stored_detection_used() {
        let (mut reader, sim) = reader(long_disc(), Profile::caching());
        let cache_line = |reader: &NativeReader| {
            reader
                .drive_features()
                .into_iter()
                .find(|(label, _)| *label == "Cache")
                .map(|(_, value)| value)
        };
        assert_eq!(reader.cache(), None);
        assert_eq!(cache_line(&reader), None);
        reader.prepare().unwrap();
        let detection = reader.cache().unwrap();
        assert!(
            detection.caches && detection.sure && !detection.fua_empties,
            "{detection}"
        );
        let value = cache_line(&reader).unwrap();
        assert!(
            value.starts_with("about ") && value.ends_with("(detected)"),
            "{value}"
        );
        // Detected now: for the server, once.
        let features = reader.new_features().expect("the features");
        assert_eq!(features.cache.unwrap().kib, detection.kib);
        assert_eq!(reader.new_features(), None);
        // The same drive again, with what the server stored (#816): not
        // timed again.
        let profile = Profile {
            serial: Some(reader.key().serial.clone().unwrap()),
            ..Profile::caching()
        };
        let again = SimDrive::new(long_disc(), profile.clone());
        let mut second = NativeReader::with_transport("sim", Box::new(again.clone())).unwrap();
        second.configure(&DriveSettings {
            stored: Some(features.clone()),
            ..DriveSettings::default()
        });
        let before = again.commands(0xbe);
        second.prepare().unwrap();
        let used = second.cache().unwrap();
        assert_eq!(
            (used.caches, used.kib, used.sure),
            (detection.caches, detection.kib, detection.sure)
        );
        assert_eq!(again.commands(0xbe), before);
        assert!(cache_line(&second).unwrap().ends_with("(detected before)"));
        assert_eq!(second.new_features(), None);
        drop(sim);
        // One that wasn't sure is detected again, and the new one stored
        // (#923).
        let mut unsure = features.clone();
        if let Some(cache) = &mut unsure.cache {
            cache.sure = false;
        }
        let third = SimDrive::new(long_disc(), profile);
        let mut reader = NativeReader::with_transport("sim", Box::new(third.clone())).unwrap();
        reader.configure(&DriveSettings {
            stored: Some(unsure),
            ..DriveSettings::default()
        });
        let before = third.commands(0xbe);
        reader.prepare().unwrap();
        assert!(third.commands(0xbe) > before, "timed again");
        assert!(reader.cache().unwrap().sure);
        assert!(cache_line(&reader).unwrap().ends_with("(detected)"));
        assert!(reader.new_features().unwrap().cache.unwrap().sure);
    }

    #[test]
    fn rereads_never_come_from_the_cache() {
        for profile in [Profile::caching(), Profile::plextor_like()] {
            let model = profile.model.clone();
            let profile = Profile {
                faults: vec![Fault {
                    sectors: 20_100..20_101,
                    kind: FaultKind::Garbage { c2: false },
                }],
                ..profile
            };
            let (mut reader, sim) = reader(long_disc(), profile);
            reader.prepare().unwrap();
            let first = read(&mut reader, 20_090, 32);
            let reads = sim.disc_reads(20_100);
            let second = read(&mut reader, 20_090, 32);
            let sector =
                |sectors: &Sectors| sectors.audio[10 * SECTOR_BYTES..11 * SECTOR_BYTES].to_vec();
            assert_ne!(sector(&first), sector(&second), "{model}");
            assert_eq!(sim.disc_reads(20_100), reads + 1, "{model}");
            assert_eq!(
                reader.defeats(),
                2,
                "{model}: once after detecting, once to reread"
            );
            // FUA where it works, else reading elsewhere.
            let fua = sim.commands(0xa8);
            assert_eq!(fua > 3, model == "PLEXTOR-LIKE", "{model}: {fua}");
        }
    }

    #[test]
    fn a_pass_over_a_long_track_costs_nothing() {
        let (mut reader, _) = reader(long_disc(), Profile::caching());
        reader.prepare().unwrap();
        // Track 1's test pass, its copy pass, then track 2's: only the first
        // read after detecting empties the cache.
        stream(&mut reader, 0..9_000);
        stream(&mut reader, 0..9_000);
        // Read offsets reach a few sectors back.
        stream(&mut reader, 8_998..18_000);
        assert_eq!(reader.defeats(), 1);
        // A short track's copy pass overlaps its test pass.
        stream(&mut reader, 18_000..18_500);
        stream(&mut reader, 18_000..18_500);
        assert_eq!(reader.defeats(), 2);
    }

    #[test]
    fn the_probe_says_what_the_drive_says_and_detects_its_cache() {
        let (mut reader, _) = reader(long_disc(), Profile::plextor_like());
        let probe = reader.probe().unwrap();
        let text = probe.to_string();
        assert!(
            text.starts_with("Drive: SIMUL PLEXTOR-LIKE\nFirmware: 1.00\n"),
            "{text}"
        );
        assert!(text.contains("  Accurate stream: yes\n"), "{text}");
        assert!(text.contains("  C2 pointers: yes\n"), "{text}");
        assert!(
            text.contains("CD Read feature (1Eh): C2 yes, CD-TEXT yes\n"),
            "{text}"
        );
        assert!(text.contains("Cache: about "), "{text}");
        assert!(text.contains(", FUA empties it\n"), "{text}");
        assert!(text.contains("Overread: none\n"), "{text}");
        assert!(probe.cache.use_fua());
    }

    /// A drive that reads the 10 sectors on each side of the program area,
    /// or repeats the program area's there.
    fn overreading(repeats: bool) -> Profile {
        let sectors = discurator_drive::overread::SECTORS;
        Profile {
            overread: discurator_drive::sim::Overread {
                lead_in: sectors,
                lead_out: sectors,
                repeats,
            },
            ..Profile::good()
        }
    }

    /// `disc()` with noise in its lead-in and lead-out.
    fn disc_with_edges() -> SimDisc {
        let mut disc = disc();
        let sectors = discurator_drive::overread::SECTORS;
        disc.lead_in_audio = SimDisc::noise(sectors, 11);
        disc.lead_out_audio = SimDisc::noise(sectors, 12);
        disc
    }

    #[test]
    fn a_drive_that_overreads_reads_the_lead_in_and_lead_out() {
        let disc = disc_with_edges();
        let outside = discurator_drive::overread::SECTORS as usize * SECTOR_BYTES;
        let (mut reader, _) = reader(disc.clone(), overreading(false));
        // Nothing outside before it knows.
        assert_eq!(reader.capabilities().overread, Overread::default());
        reader.prepare().unwrap();
        assert_eq!(
            reader.capabilities().overread,
            Overread {
                lead_in: 10,
                lead_out: 10
            }
        );
        let sectors = read(&mut reader, -4, 8);
        assert_eq!(sectors.start, -4);
        assert_eq!(
            sectors.audio[..4 * SECTOR_BYTES],
            disc.lead_in_audio[outside - 4 * SECTOR_BYTES..]
        );
        assert_eq!(
            sectors.audio[4 * SECTOR_BYTES..],
            disc.audio[..4 * SECTOR_BYTES]
        );
        assert_eq!(sectors.problems, []);
        let sectors = read(&mut reader, 896, 6);
        assert_eq!(
            sectors.audio[..4 * SECTOR_BYTES],
            disc.audio[896 * SECTOR_BYTES..]
        );
        assert_eq!(
            sectors.audio[4 * SECTOR_BYTES..],
            disc.lead_out_audio[..2 * SECTOR_BYTES]
        );
        // No further than it was found to.
        let too_far = ReadRequest {
            start: -11,
            count: 2,
            c2: false,
        };
        assert!(matches!(
            reader.read(&too_far, &Cancel::default()),
            Err(ReadError::OutOfRange { .. })
        ));
        // It goes to the server, and the rip log says it is used.
        let features = reader.new_features().unwrap();
        assert_eq!(
            features.overread,
            Some(OverreadFeatures {
                lead_in: true,
                lead_out: true
            })
        );
        let line = reader
            .drive_features()
            .into_iter()
            .find(|(label, _)| *label == "Overread")
            .unwrap()
            .1;
        assert_eq!(
            line,
            "into the lead-in and the lead-out (detected): a read offset's samples outside the disc are read from the lead-in or the lead-out"
        );
    }

    #[test]
    fn a_drive_that_repeats_the_program_area_outside_it_doesn_t_overread() {
        let (mut reader, _) = reader(disc_with_edges(), overreading(true));
        reader.prepare().unwrap();
        assert_eq!(reader.capabilities().overread, Overread::default());
        let line = reader
            .drive_features()
            .into_iter()
            .find(|(label, _)| *label == "Overread")
            .unwrap()
            .1;
        assert_eq!(
            line,
            "none (detected): what a read offset puts outside the disc is silence"
        );
        let refused = ReadRequest {
            start: -1,
            count: 2,
            c2: false,
        };
        assert!(reader.read(&refused, &Cancel::default()).is_err());
    }

    #[test]
    fn overreading_as_detected_before_is_used_and_a_cd_extra_s_lead_out_isn_t_read() {
        let (mut first, _) = reader(disc_with_edges(), overreading(false));
        first.prepare().unwrap();
        let stored = first.features();
        // The same drive: what was detected before, so nothing is sent.
        let mut disc = disc_with_edges();
        let data = 900 + crate::disc::SESSION_GAP;
        disc.tracks.push(SimTrack {
            data: true,
            ..SimTrack::audio(4, data)
        });
        disc.lead_out = data + 2_000;
        let profile = Profile {
            serial: first.key().serial.clone(),
            ..overreading(false)
        };
        let sim = SimDrive::new(disc, profile);
        let mut reader = NativeReader::with_transport("sim", Box::new(sim)).unwrap();
        reader.configure(&DriveSettings {
            stored: Some(stored),
            ..DriveSettings::default()
        });
        reader.prepare().unwrap();
        assert!(reader.drive_features().iter().any(|(label, value)| {
            *label == "Overread"
                && value.starts_with("into the lead-in and the lead-out (detected before)")
        }));
        // The CD-Extra's audio ends before its data session: only the
        // lead-in is read outside it.
        assert_eq!(
            reader.capabilities().overread,
            Overread {
                lead_in: 10,
                lead_out: 0
            }
        );
    }

    #[test]
    fn a_drive_without_a_cache_is_never_emptied() {
        let (mut reader, _) = reader(long_disc(), Profile::good());
        reader.prepare().unwrap();
        assert!(!reader.cache().unwrap().caches);
        read(&mut reader, 100, 32);
        read(&mut reader, 100, 32);
        assert_eq!(reader.defeats(), 0);
    }

    /// The sectors of a read from 200 whose C2 pointers flag anything.
    fn flagged(profile: Profile) -> (Vec<u32>, NativeReader) {
        let profile = Profile {
            faults: vec![Fault {
                sectors: 205..206,
                kind: FaultKind::Garbage { c2: true },
            }],
            ..profile
        };
        let (mut reader, _) = reader(disc(), profile);
        let sectors = reader
            .read(
                &ReadRequest {
                    start: 200,
                    count: 10,
                    c2: true,
                },
                &Cancel::default(),
            )
            .unwrap();
        let flagged = match &sectors.c2 {
            Some(c2) => (0..10u32)
                .filter(|&at| {
                    c2[at as usize * C2_BYTES..(at as usize + 1) * C2_BYTES]
                        .iter()
                        .any(|&byte| byte != 0)
                })
                .map(|at| 200 + at)
                .collect(),
            None => Vec::new(),
        };
        (flagged, reader)
    }

    #[test]
    fn c2_pointers_come_back_where_the_drive_puts_them() {
        use discurator_drive::{mmc::SubchannelOrder, sim::C2};
        let (honest, reader) = flagged(Profile::good());
        assert_eq!(honest, [205]);
        assert!(reader.capabilities().c2);
        assert_eq!(reader.c2.layout, Some(SubchannelOrder::C2First));
        let features = reader.drive_features();
        assert_eq!(
            features[0],
            (
                "C2 pointers",
                "yes, before the subchannel (as MMC has it) (detected)".to_owned()
            )
        );
        // A sector late, as some Plextors are.
        assert_eq!(flagged(Profile::plextor_like()).0, [206]);
        // Flagging clean sectors.
        let false_c2 = Profile {
            c2: C2::False { every: 4 },
            ..Profile::good()
        };
        assert_eq!(flagged(false_c2).0, [200, 204, 205, 208]);
        // After the subchannel: detected, and no matter for audio alone.
        let (swapped, reader) = flagged(Profile::swapped());
        assert_eq!(swapped, [205]);
        assert_eq!(reader.c2.layout, Some(SubchannelOrder::SubchannelFirst));
        // None: not asked for, and none come back.
        let (none, reader) = flagged(Profile {
            c2: C2::None,
            ..Profile::good()
        });
        assert!(none.is_empty());
        assert!(!reader.capabilities().c2);
        assert_eq!(reader.drive_features()[0].1, "none (detected)");
    }

    #[test]
    fn reading_stops_when_cancelled() {
        let (mut reader, _) = reader(disc(), Profile::good());
        let cancel = Cancel::default();
        cancel.cancel();
        assert!(matches!(
            reader.read(
                &ReadRequest {
                    start: 0,
                    count: 10,
                    c2: false
                },
                &cancel
            ),
            Err(ReadError::Cancelled)
        ));
    }
}
