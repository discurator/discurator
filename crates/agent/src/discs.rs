//! The discs in the Drives: whether there is one, opening a reader for it,
//! and the trays. The Rip sessions (`ripping`) look through a
//! [`DiscSource`] every few seconds, and open a reader when a disc appears.
//!
//! - [`Hardware`] asks the drives themselves. On Linux, `CDROM_DRIVE_STATUS`
//!   on the device (opened without blocking, as `eject` does) says whether
//!   a disc is in and whether the tray is open ([`status_of`], #438), and
//!   readers are `disc::native`'s. Elsewhere there are no discs.
//! - [`FakeDiscs`] plays made-up discs in named Drives, for development
//!   (`[drives.fake_disc]`, its `device`) and tests, which put discs in and
//!   take them out as they go. Ejecting one takes it out until it is loaded
//!   again. Like Linux's CD-ROM driver, it refuses to eject a device a
//!   reader still has open (#437).

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use discurator_protocol::Tray;

use crate::disc::{
    Cancel, Capabilities, Codes, DiscReader, ReadError, ReadRequest, Sectors, Speed, SpeedAnswer,
    Toc, fake::FakeDisc,
};

/// What a drive says of itself, without reading the disc.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveStatus {
    /// A disc is in, ready.
    pub disc: bool,
    pub tray: Tray,
}

// linux/cdrom.h's answers to CDROM_DRIVE_STATUS.
const CDS_NO_INFO: i32 = 0;
const CDS_NO_DISC: i32 = 1;
const CDS_TRAY_OPEN: i32 = 2;
const CDS_DRIVE_NOT_READY: i32 = 3;
const CDS_DISC_OK: i32 = 4;

/// What `CDROM_DRIVE_STATUS`'s answer says. A drive that can't tell
/// answers `CDS_NO_INFO`, and some USB drives answer `CDS_DRIVE_NOT_READY`
/// while they spin up: neither is taken for a closed, empty tray.
pub fn status_of(code: i32) -> DriveStatus {
    let (disc, tray) = match code {
        CDS_DISC_OK => (true, Tray::Closed),
        CDS_NO_DISC => (false, Tray::Closed),
        CDS_TRAY_OPEN => (false, Tray::Open),
        CDS_NO_INFO | CDS_DRIVE_NOT_READY => (false, Tray::Unknown),
        _ => (false, Tray::Unknown),
    };
    DriveStatus { disc, tray }
}

/// Where the discs come from.
pub trait DiscSource: Send + Sync {
    /// Whether there is a disc in `device`, and its tray, without reading
    /// the disc. An error (the device is gone, or may not be opened) counts
    /// as no disc and a tray nobody knows.
    fn status(&self, device: &str) -> Result<DriveStatus, String>;

    /// A reader for the disc in `device`. It reads the TOC.
    fn open(&self, device: &str) -> Result<Box<dyn DiscReader>, ReadError>;

    /// Open the tray.
    fn eject(&self, device: &str) -> Result<(), String>;

    /// Close the tray.
    fn load(&self, device: &str) -> Result<(), String>;

    /// Detect what the native engine can about the drive at `device` and
    /// the disc in it, now (#816): Detect again. It reads the disc for some
    /// seconds. By default it can't.
    fn detect(&self, device: &str) -> Result<discurator_protocol::DriveFeatures, ReadError> {
        Err(ReadError::Drive(format!(
            "can't detect {device}'s features: reading drives needs Linux"
        )))
    }
}

/// The machine's own drives, read with the native engine. The rip
/// pipeline asks them for a read speed before every pass
/// (`RipOptions::speed`).
#[derive(Debug, Default)]
pub struct Hardware;

/// A reader for the drive `device`, with the native engine.
#[cfg(target_os = "linux")]
pub fn open(device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
    Ok(Box::new(crate::disc::native::NativeReader::open(
        std::path::Path::new(device),
    )?))
}

#[cfg(not(target_os = "linux"))]
pub fn open(device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
    Err(ReadError::Drive(format!(
        "can't read {device}: reading discs needs Linux"
    )))
}

#[cfg(target_os = "linux")]
mod linux {
    use std::{fs::OpenOptions, os::fd::AsRawFd, os::unix::fs::OpenOptionsExt};

    // linux/cdrom.h
    const CDROMEJECT: libc::Ioctl = 0x5309;
    const CDROMCLOSETRAY: libc::Ioctl = 0x5319;
    const CDROM_DRIVE_STATUS: libc::Ioctl = 0x5326;
    const CDSL_CURRENT: libc::c_int = libc::c_int::MAX;

    /// `request` on `device`, opened read-only without blocking (no disc
    /// needed); what it returned.
    pub fn ioctl(
        device: &str,
        request: libc::Ioctl,
        arg: libc::c_int,
    ) -> Result<libc::c_int, String> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(device)
            .map_err(|error| format!("can't open {device}: {error}"))?;
        // SAFETY: a CD-ROM ioctl that takes an int argument, on an open fd.
        let result = unsafe { libc::ioctl(file.as_raw_fd(), request, arg) };
        if result < 0 {
            return Err(format!("{device}: {}", std::io::Error::last_os_error()));
        }
        Ok(result)
    }

    pub fn status(device: &str) -> Result<super::DriveStatus, String> {
        ioctl(device, CDROM_DRIVE_STATUS, CDSL_CURRENT).map(super::status_of)
    }

    pub fn eject(device: &str) -> Result<(), String> {
        ioctl(device, CDROMEJECT, 0).map(|_| ())
    }

    pub fn load(device: &str) -> Result<(), String> {
        ioctl(device, CDROMCLOSETRAY, 0).map(|_| ())
    }
}

#[cfg(target_os = "linux")]
impl DiscSource for Hardware {
    fn status(&self, device: &str) -> Result<DriveStatus, String> {
        linux::status(device)
    }

    fn open(&self, device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
        tracing::debug!(device, "opening the disc");
        open(device)
    }

    fn eject(&self, device: &str) -> Result<(), String> {
        linux::eject(device)
    }

    fn load(&self, device: &str) -> Result<(), String> {
        linux::load(device)
    }

    fn detect(&self, device: &str) -> Result<discurator_protocol::DriveFeatures, ReadError> {
        let mut reader = crate::disc::native::NativeReader::open(std::path::Path::new(device))?;
        reader.probe()?;
        Ok(reader.features())
    }
}

#[cfg(not(target_os = "linux"))]
impl DiscSource for Hardware {
    fn status(&self, _device: &str) -> Result<DriveStatus, String> {
        Ok(DriveStatus {
            disc: false,
            tray: Tray::Unknown,
        })
    }

    fn open(&self, device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
        open(device)
    }

    fn eject(&self, _device: &str) -> Result<(), String> {
        Err("ejecting needs Linux".to_owned())
    }

    fn load(&self, _device: &str) -> Result<(), String> {
        Err("loading needs Linux".to_owned())
    }
}

/// Made-up discs in Drives named by their device. Clones share them.
#[derive(Debug, Clone, Default)]
pub struct FakeDiscs(Arc<Mutex<HashMap<String, Slot>>>);

#[derive(Debug, Clone, Default)]
struct Slot {
    disc: Option<FakeDisc>,
    /// Read with the native engine, over a simulated drive of this profile
    /// (#816), rather than the fake reader.
    native: Option<discurator_drive::sim::Profile>,
    /// The tray is open: no disc until it is loaded again.
    ejected: bool,
    /// How many readers have the device open.
    held: Arc<AtomicUsize>,
}

impl FakeDiscs {
    /// Put `disc` in `device`, replacing what was there, and close its tray.
    pub fn insert(&self, device: &str, disc: FakeDisc) {
        self.slots().insert(
            device.to_owned(),
            Slot {
                disc: Some(disc),
                native: None,
                ejected: false,
                held: Arc::default(),
            },
        );
    }

    /// Put `disc` in `device` as [`insert`](Self::insert) does, but read it
    /// with the native engine over a simulated drive of `profile`, for the
    /// tests of what the engine detects (#816).
    pub fn insert_native(
        &self,
        device: &str,
        disc: FakeDisc,
        profile: discurator_drive::sim::Profile,
    ) {
        self.insert(device, disc);
        if let Some(slot) = self.slots().get_mut(device) {
            slot.native = Some(profile);
        }
    }

    /// The native reader of `disc` in a simulated drive of `profile`.
    fn native_reader(
        device: &str,
        disc: &FakeDisc,
        profile: &discurator_drive::sim::Profile,
    ) -> Result<crate::disc::native::NativeReader, ReadError> {
        let (sim_disc, faults) = crate::disc::fake::FakeReader::open(disc)?.sim_disc()?;
        let mut profile = profile.clone();
        profile.faults.extend(faults);
        let sim = discurator_drive::sim::SimDrive::new(sim_disc, profile);
        crate::disc::native::NativeReader::with_transport(device, Box::new(sim))
    }

    /// Take the disc out of `device`, leaving its tray as it is.
    pub fn remove(&self, device: &str) {
        if let Some(slot) = self.slots().get_mut(device) {
            slot.disc = None;
        }
    }

    /// Whether `device`'s tray is open.
    pub fn ejected(&self, device: &str) -> bool {
        self.slots().get(device).is_some_and(|slot| slot.ejected)
    }

    /// How many readers have `device` open.
    pub fn held(&self, device: &str) -> usize {
        self.slots()
            .get(device)
            .map_or(0, |slot| slot.held.load(Ordering::SeqCst))
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl DiscSource for FakeDiscs {
    fn status(&self, device: &str) -> Result<DriveStatus, String> {
        let slots = self.slots();
        let slot = slots.get(device);
        let ejected = slot.is_some_and(|slot| slot.ejected);
        Ok(DriveStatus {
            disc: !ejected && slot.is_some_and(|slot| slot.disc.is_some()),
            tray: if ejected { Tray::Open } else { Tray::Closed },
        })
    }

    fn open(&self, device: &str) -> Result<Box<dyn DiscReader>, ReadError> {
        let (disc, native, held) = self
            .slots()
            .get(device)
            .filter(|slot| !slot.ejected)
            .and_then(|slot| Some((slot.disc.clone()?, slot.native.clone(), slot.held.clone())))
            .ok_or(ReadError::NoDisc)?;
        let reader: Box<dyn DiscReader> = match native {
            Some(profile) => Box::new(Self::native_reader(device, &disc, &profile)?),
            None => Box::new(crate::disc::fake::FakeReader::open(&disc)?),
        };
        held.fetch_add(1, Ordering::SeqCst);
        Ok(Box::new(Held { reader, held }))
    }

    fn detect(&self, device: &str) -> Result<discurator_protocol::DriveFeatures, ReadError> {
        let (disc, native) = self
            .slots()
            .get(device)
            .filter(|slot| !slot.ejected)
            .and_then(|slot| Some((slot.disc.clone()?, slot.native.clone())))
            .ok_or(ReadError::NoDisc)?;
        let profile = native.unwrap_or_else(discurator_drive::sim::Profile::good);
        let mut reader = Self::native_reader(device, &disc, &profile)?;
        reader.probe()?;
        Ok(reader.features())
    }

    fn eject(&self, device: &str) -> Result<(), String> {
        let mut slots = self.slots();
        let slot = slots.entry(device.to_owned()).or_default();
        // As `cdrom_ioctl_eject` answers while another fd is open.
        if slot.held.load(Ordering::SeqCst) > 0 {
            return Err(format!("{device}: Device or resource busy (os error 16)"));
        }
        slot.ejected = true;
        Ok(())
    }

    fn load(&self, device: &str) -> Result<(), String> {
        self.slots().entry(device.to_owned()).or_default().ejected = false;
        Ok(())
    }
}

/// A fake disc's reader, holding its device open until it is dropped.
struct Held {
    reader: Box<dyn DiscReader>,
    held: Arc<AtomicUsize>,
}

impl Drop for Held {
    fn drop(&mut self) {
        self.held.fetch_sub(1, Ordering::SeqCst);
    }
}

impl DiscReader for Held {
    fn capabilities(&self) -> Capabilities {
        self.reader.capabilities()
    }

    fn engine(&self) -> String {
        self.reader.engine()
    }

    fn prepare(&mut self) -> Result<(), ReadError> {
        self.reader.prepare()
    }

    fn drive_features(&self) -> Vec<(&'static str, String)> {
        self.reader.drive_features()
    }

    fn configure(&mut self, settings: &crate::disc::DriveSettings) {
        self.reader.configure(settings);
    }

    fn new_features(&mut self) -> Option<discurator_protocol::DriveFeatures> {
        self.reader.new_features()
    }

    fn toc(&mut self) -> Result<Toc, ReadError> {
        self.reader.toc()
    }

    fn ask_speed(&mut self, speed: Speed) -> Option<SpeedAnswer> {
        self.reader.ask_speed(speed)
    }

    fn codes(&mut self, toc: &Toc) -> Result<Codes, ReadError> {
        self.reader.codes(toc)
    }

    fn read(&mut self, request: &ReadRequest, cancel: &Cancel) -> Result<Sectors, ReadError> {
        self.reader.read(request, cancel)
    }

    fn read_stream(
        &mut self,
        request: &ReadRequest,
        piece: u32,
        cancel: &Cancel,
        each: &mut dyn FnMut(Sectors) -> Result<(), ReadError>,
    ) -> Result<(), ReadError> {
        self.reader.read_stream(request, piece, cancel, each)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::fake::tests::Fixture;

    #[test]
    fn a_fake_disc_comes_out_with_the_tray() {
        let fixture = Fixture::new("discs-fake", 0, &[20]);
        let discs = FakeDiscs::default();
        assert_eq!(discs.status("/dev/sr0").map(|s| s.disc), Ok(false));
        assert!(matches!(discs.open("/dev/sr0"), Err(ReadError::NoDisc)));
        discs.insert("/dev/sr0", fixture.disc.clone());
        assert_eq!(discs.status("/dev/sr0").map(|s| s.disc), Ok(true));
        assert_eq!(discs.status("/dev/sr1").map(|s| s.disc), Ok(false));
        let mut reader = discs.open("/dev/sr0").unwrap();
        assert_eq!(reader.toc().unwrap().lead_out(), 20);
        // Held open, it can't be ejected, as on Linux.
        assert_eq!(discs.held("/dev/sr0"), 1);
        assert!(discs.eject("/dev/sr0").unwrap_err().contains("busy"));
        assert!(!discs.ejected("/dev/sr0"));
        drop(reader);
        assert_eq!(discs.held("/dev/sr0"), 0);
        discs.eject("/dev/sr0").unwrap();
        assert!(discs.ejected("/dev/sr0"));
        assert_eq!(discs.status("/dev/sr0").map(|s| s.disc), Ok(false));
        discs.load("/dev/sr0").unwrap();
        assert_eq!(discs.status("/dev/sr0").map(|s| s.disc), Ok(true));
        discs.remove("/dev/sr0");
        assert_eq!(discs.status("/dev/sr0").map(|s| s.disc), Ok(false));
    }

    #[test]
    fn a_fake_tray_opens_and_closes_with_or_without_a_disc() {
        let discs = FakeDiscs::default();
        let closed_empty = DriveStatus {
            disc: false,
            tray: Tray::Closed,
        };
        let open = DriveStatus {
            disc: false,
            tray: Tray::Open,
        };
        assert_eq!(discs.status("/dev/sr0"), Ok(closed_empty));
        discs.eject("/dev/sr0").unwrap();
        assert_eq!(discs.status("/dev/sr0"), Ok(open));
        discs.load("/dev/sr0").unwrap();
        assert_eq!(discs.status("/dev/sr0"), Ok(closed_empty));
        let fixture = Fixture::new("discs-tray", 0, &[20]);
        discs.insert("/dev/sr0", fixture.disc.clone());
        assert_eq!(
            discs.status("/dev/sr0"),
            Ok(DriveStatus {
                disc: true,
                tray: Tray::Closed
            })
        );
        discs.eject("/dev/sr0").unwrap();
        assert_eq!(discs.status("/dev/sr0"), Ok(open));
    }

    #[test]
    fn each_drive_status_says_what_it_says() {
        let status = |disc, tray| DriveStatus { disc, tray };
        assert_eq!(status_of(CDS_NO_INFO), status(false, Tray::Unknown));
        assert_eq!(status_of(CDS_NO_DISC), status(false, Tray::Closed));
        assert_eq!(status_of(CDS_TRAY_OPEN), status(false, Tray::Open));
        // Spinning up, as some USB drives say: not known to be empty.
        assert_eq!(status_of(CDS_DRIVE_NOT_READY), status(false, Tray::Unknown));
        assert_eq!(status_of(CDS_DISC_OK), status(true, Tray::Closed));
        assert_eq!(status_of(-1), status(false, Tray::Unknown));
    }
}
