//! The native ripping engine's drive (ADR 0019): the MMC commands a CD
//! drive answers, sent over Linux's SG_IO.
//!
//! The crate knows nothing of the Agent. It sends a command and parses the
//! answer; reading a disc well (the TOC, the codes, the pregaps, the audio
//! with its rereads) is the Agent's `disc/native.rs` and its rip pipeline.
//!
//! - **[`Transport`]** sends one CDB and receives its answer, and says how
//!   long the drive took, which detecting the cache relies on (#812). Its
//!   errors are typed: the drive's sense ([`Sense`], with the key, ASC and
//!   ASCQ decoded), the other SCSI statuses, SG_IO's host and driver
//!   statuses, a timeout, and I/O.
//! - **[`SgIo`]** is the transport on Linux: `/dev/srN` opened read-only and
//!   blocking. No `/dev/sg*`, and no vendor commands: Linux's filter lets a
//!   read-only fd send every command here, and nothing that writes.
//! - **[`mmc`]** has the commands, each a builder of its CDB and a parser
//!   of its answer ([`mmc::Command`]):
//!   - INQUIRY: the vendor, the model and the firmware; and its unit serial
//!     number page.
//!   - TEST UNIT READY: whether there is a disc to read.
//!   - MODE SENSE (10) of the capabilities page (2Ah): CD-DA commands, the
//!     accurate stream, C2 pointers, the ISRC and MCN, the obsolete speeds.
//!   - GET CONFIGURATION of the CD Read feature (1Eh): C2 and CD-TEXT.
//!   - READ TOC/PMA/ATIP formats 0 (the TOC), 1 (the sessions), 2 (the full
//!     TOC) and 5 (the raw CD-TEXT packs).
//!   - READ SUB-CHANNEL formats 02h (the MCN) and 03h (an ISRC).
//!   - READ CD of audio sectors, with C2 pointers and the raw P-W or
//!     formatted Q subchannel when asked, split in the order the caller
//!     says the drive returns them.
//!   - READ (12) with FUA and no sectors, which empties some drives' cache.
//!   - The read speed, through Linux's `CDROM_SELECT_SPEED`
//!     ([`Transport::select_speed`]): SET CD SPEED itself needs a write open.
//! - **[`Drive`]** sends them over a transport, reading the variable-length
//!   answers (READ TOC's) header first.
//! - **[`cache`]** detects a drive's audio cache by timing rereads
//!   against seeks, and whether READ (12) with FUA empties it (#812).
//! - **[`c2`]** detects a drive's C2 error pointers and where it puts them
//!   beside the subchannel (#813).
//! - **[`overread`]** detects whether a drive reads into the lead-in and
//!   the lead-out, and gives the disc's audio there rather than a repeat
//!   (#821).
//! - **[`cd_text`]** reads the CD-TEXT packs: block 0's title, performer,
//!   songwriter and composer, for the album and each track (#819).
//! - **[`subcode`]** takes the Q subchannel out of raw P-W and checks its
//!   CRC.
//! - **[`sim`]** is a simulated drive (#809): a transport that answers the
//!   same commands from a made-up disc, under a profile of the ways drives
//!   differ (the cache, C2, the subchannel, read errors, speed), in modelled
//!   time.
//!
//! **Platforms.** SG_IO is Linux's, so [`SgIo`] builds there alone.
//! Everything else builds everywhere, so the tests run on a Mac too.
//!
//! **Written fresh.** libcdio, redumper, whipper, CDEmu and the other CD
//! rippers and libraries like them are GPL, and a translation of their code
//! could be a derived work, so none of their code was read or translated for
//! this crate, which is MIT. Their documented behaviour is fair to learn
//! from, and riprip's code (WTFPL) may be consulted. The sources are:
//!
//! - T10's drafts: MMC-3 (revision 10g) and MMC-5 for the MMC commands, the
//!   capabilities page and the CD Read feature; SPC-3 for INQUIRY, MODE
//!   SENSE, the sense data and its key, ASC and ASCQ assignments
//!   (`asc-num.txt`); SAM-4 for the SCSI status codes.
//!   <https://www.t10.org/drafts.htm>
//! - ECMA-130 for the Q subchannel and the control bits.
//! - The Linux kernel: `include/scsi/sg.h` (`sg_io_hdr`),
//!   `include/uapi/linux/cdrom.h` (`CDROM_SELECT_SPEED`), `fs.h`
//!   (`BLKSECTGET`), `drivers/scsi/scsi_ioctl.c` (the command filter),
//!   `drivers/scsi/sr.c` and `sr_ioctl.c`, `drivers/cdrom/cdrom.c`.
//! - `docs/agents/rewrite/native-engine.md`, which gathers the facts above
//!   and the ones about drives' behaviour, with their sources.

pub mod c2;
pub mod cache;
pub mod cd_text;
pub mod mmc;
pub mod overread;
mod sense;
#[cfg(target_os = "linux")]
mod sgio;
pub mod sim;
pub mod subcode;
mod transport;

use std::time::Duration;

pub use mmc::{Answer, Command};
pub use sense::{Sense, SenseKey};
#[cfg(target_os = "linux")]
pub use sgio::SgIo;
pub use transport::{Completion, DEFAULT_MAX_TRANSFER, Transport, TransportError, status};

use mmc::{
    CapabilitiesPage, CdData, CdTextPack, Configuration, FlushCache, FullToc, GetConfiguration,
    Inquiry, InquiryData, ModeSenseCapabilities, ReadCd, ReadSubChannel, ReadToc, SessionInfo,
    TestUnitReady, Toc, TocFormat, UnitSerial,
};

/// This crate's version, for the rip log.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Why a command didn't give an answer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Transport(#[from] TransportError),
    /// The drive returned less than the answer needs.
    #[error("{command}'s answer is {got} bytes, short of {needed}")]
    Short {
        command: &'static str,
        needed: usize,
        got: usize,
    },
    /// The answer doesn't say what MMC has it say.
    #[error("{command}'s answer is malformed: {why}")]
    Malformed { command: &'static str, why: String },
}

impl Error {
    /// The transport's error, if that is what it was.
    pub fn transport(&self) -> Option<&TransportError> {
        match self {
            Self::Transport(error) => Some(error),
            _ => None,
        }
    }

    /// There is no disc in the drive.
    pub fn is_no_medium(&self) -> bool {
        self.transport().is_some_and(TransportError::is_no_medium)
    }

    /// Sending the command again may succeed.
    pub fn is_transient(&self) -> bool {
        self.transport().is_some_and(TransportError::is_transient)
    }
}

/// A drive, reached through a [`Transport`]: [`SgIo`] on Linux, or the
/// simulated drive in tests.
pub struct Drive<T = Box<dyn Transport>> {
    transport: T,
}

impl<T: Transport> Drive<T> {
    pub fn new(transport: T) -> Self {
        Self { transport }
    }

    pub fn transport(&self) -> &T {
        &self.transport
    }

    pub fn transport_mut(&mut self) -> &mut T {
        &mut self.transport
    }

    /// The most a command may transfer, in bytes.
    pub fn max_transfer(&self) -> usize {
        self.transport.max_transfer()
    }

    /// Send `command` and parse its answer.
    pub fn send<C: Command>(&mut self, command: &C) -> Result<Answer<C::Output>, Error> {
        let cdb = command.cdb();
        let mut data = vec![0u8; command.data_len()];
        let completion = self.transport.execute(&cdb, &mut data, command.timeout())?;
        let value = command.parse(&data[..completion.transferred.min(data.len())])?;
        Ok(Answer {
            value,
            took: completion.took,
        })
    }

    /// Send `command` and return its answer's bytes, unparsed: for a caller
    /// that parses them more than one way.
    pub fn send_raw<C: Command>(&mut self, command: &C) -> Result<Vec<u8>, Error> {
        let cdb = command.cdb();
        let mut data = vec![0u8; command.data_len()];
        let completion = self.transport.execute(&cdb, &mut data, command.timeout())?;
        data.truncate(completion.transferred);
        Ok(data)
    }

    pub fn inquiry(&mut self) -> Result<InquiryData, Error> {
        Ok(self.send(&Inquiry)?.value)
    }

    /// The unit serial number, `None` if the drive has none, or refuses the
    /// page.
    pub fn serial(&mut self) -> Result<Option<String>, Error> {
        match self.send(&UnitSerial) {
            Ok(answer) => Ok(answer.value),
            Err(Error::Transport(error)) if error.is_illegal_request() => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn test_unit_ready(&mut self) -> Result<(), Error> {
        self.send(&TestUnitReady).map(|_| ())
    }

    pub fn capabilities(&mut self) -> Result<CapabilitiesPage, Error> {
        Ok(self.send(&ModeSenseCapabilities)?.value)
    }

    pub fn configuration(&mut self) -> Result<Configuration, Error> {
        Ok(self.send(&GetConfiguration)?.value)
    }

    /// READ TOC/PMA/ATIP's whole answer in `format`: its header, then as
    /// many bytes as the header says.
    pub fn read_toc_raw(&mut self, format: TocFormat) -> Result<Vec<u8>, Error> {
        let header = self.send(&ReadToc::new(format, 4))?.value;
        let length = mmc::toc_answer_length(&header).unwrap_or(4);
        if length <= header.len() {
            return Ok(header);
        }
        let allocation = u16::try_from(length).unwrap_or(0xfffe);
        Ok(self.send(&ReadToc::new(format, allocation))?.value)
    }

    /// The TOC (format 0), with LBAs.
    pub fn toc(&mut self) -> Result<Toc, Error> {
        Toc::parse(&self.read_toc_raw(TocFormat::Toc)?)
    }

    /// The sessions (format 1).
    pub fn sessions(&mut self) -> Result<SessionInfo, Error> {
        SessionInfo::parse(&self.read_toc_raw(TocFormat::Sessions)?)
    }

    /// The full TOC (format 2).
    pub fn full_toc(&mut self) -> Result<FullToc, Error> {
        FullToc::parse(&self.read_toc_raw(TocFormat::FullToc)?)
    }

    /// The raw CD-TEXT packs (format 5): none for a disc without CD-TEXT,
    /// which drives refuse or answer empty.
    pub fn cd_text_packs(&mut self) -> Result<Vec<CdTextPack>, Error> {
        match self.read_toc_raw(TocFormat::CdText) {
            Ok(answer) => mmc::cd_text_packs(&answer),
            Err(Error::Transport(error)) if error.is_illegal_request() => Ok(Vec::new()),
            Err(error) => Err(error),
        }
    }

    /// The MCN, as READ SUB-CHANNEL gives it, if the drive found one. It
    /// isn't checked: the caller knows what an MCN must look like.
    pub fn mcn(&mut self) -> Result<Option<String>, Error> {
        let code = self.send(&ReadSubChannel::mcn())?.value;
        Ok(code.found().map(str::to_owned))
    }

    /// A track's ISRC, as READ SUB-CHANNEL gives it, if the drive found
    /// one.
    pub fn isrc(&mut self, track: u8) -> Result<Option<String>, Error> {
        let code = self.send(&ReadSubChannel::isrc(track))?.value;
        Ok(code.found().map(str::to_owned))
    }

    /// READ CD, with how long the drive took.
    pub fn read_cd(&mut self, read: &ReadCd) -> Result<Answer<CdData>, Error> {
        self.send(read)
    }

    /// READ (12) with FUA and no sectors at `lba`, and how long it took.
    pub fn flush_cache(&mut self, lba: i32) -> Result<Duration, Error> {
        Ok(self.send(&FlushCache { lba })?.took)
    }

    /// Ask for a read speed: see [`Transport::select_speed`].
    pub fn select_speed(&mut self, times: i32) -> Result<(), Error> {
        Ok(self.transport.select_speed(times)?)
    }
}

impl<T> std::fmt::Debug for Drive<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drive").finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    /// A transport that answers each command in turn from a script, and
    /// keeps the CDBs it was sent.
    #[derive(Default)]
    struct Scripted {
        answers: VecDeque<Result<Vec<u8>, TransportError>>,
        sent: Vec<(Vec<u8>, usize)>,
        speeds: Vec<i32>,
    }

    impl Transport for Scripted {
        fn execute(
            &mut self,
            cdb: &[u8],
            data: &mut [u8],
            _timeout: Duration,
        ) -> Result<Completion, TransportError> {
            self.sent.push((cdb.to_vec(), data.len()));
            let answer = self
                .answers
                .pop_front()
                .expect("an answer for each command")?;
            let transferred = answer.len().min(data.len());
            data[..transferred].copy_from_slice(&answer[..transferred]);
            Ok(Completion {
                transferred,
                took: Duration::from_millis(3),
                recovered: None,
            })
        }

        fn select_speed(&mut self, times: i32) -> Result<(), TransportError> {
            self.speeds.push(times);
            Ok(())
        }
    }

    fn drive(answers: Vec<Result<Vec<u8>, TransportError>>) -> Drive<Scripted> {
        Drive::new(Scripted {
            answers: answers.into(),
            ..Scripted::default()
        })
    }

    #[test]
    fn the_toc_is_read_header_first() {
        let answer =
            mmc::toc::tests::toc_answer(1, 2, &[(1, 0, 0), (2, 0, 9_000), (0xaa, 0, 20_000)]);
        let mut drive = drive(vec![Ok(answer[..4].to_vec()), Ok(answer.clone())]);
        let toc = drive.toc().unwrap();
        assert_eq!(toc.lead_out(), Some(20_000));
        let sent = &drive.transport().sent;
        assert_eq!(sent[0].1, 4);
        assert_eq!(sent[1].1, answer.len());
        assert_eq!(&sent[1].0[7..9], &(answer.len() as u16).to_be_bytes());
    }

    #[test]
    fn a_refused_serial_or_cd_text_is_none() {
        let illegal = || {
            Err(TransportError::Sense(
                Sense::parse(&Sense::fixed(SenseKey::IllegalRequest, 0x24, 0)).unwrap(),
            ))
        };
        let mut drive = drive(vec![illegal(), illegal()]);
        assert_eq!(drive.serial().unwrap(), None);
        assert!(drive.cd_text_packs().unwrap().is_empty());
    }

    #[test]
    fn an_empty_drive_says_so() {
        let empty = Err(TransportError::Sense(
            Sense::parse(&Sense::fixed(SenseKey::NotReady, 0x3a, 0x01)).unwrap(),
        ));
        let mut drive = drive(vec![empty]);
        let error = drive.test_unit_ready().unwrap_err();
        assert!(error.is_no_medium());
        assert!(!error.is_transient());
    }

    #[test]
    fn reads_say_how_long_they_took_and_speeds_go_to_the_transport() {
        let mut drive = drive(vec![Ok(vec![7; 2 * mmc::SECTOR_BYTES])]);
        let answer = drive.read_cd(&ReadCd::audio(100, 2)).unwrap();
        assert_eq!(answer.value.audio.len(), 2 * mmc::SECTOR_BYTES);
        assert_eq!(answer.took, Duration::from_millis(3));
        drive.select_speed(0).unwrap();
        assert_eq!(drive.transport().speeds, [0]);
        // A short answer is an error, not silence.
        let mut short = self::drive(vec![Ok(vec![0; 100])]);
        assert!(matches!(
            short.read_cd(&ReadCd::audio(0, 1)),
            Err(Error::Short { .. })
        ));
    }
}
