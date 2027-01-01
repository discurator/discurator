//! Sending one command to a drive: the [`Transport`] seam.
//!
//! A transport sends a CDB, receives what the drive answers into a buffer,
//! and says how many bytes came back and how long the drive took. Linux's
//! is [`SgIo`](crate::SgIo); the simulated drive (`sim`) is another, which
//! answers from a made-up disc in modelled time, so that what depends on
//! timing (detecting the cache) can be tested.

use std::{fmt, io, time::Duration};

use crate::sense::{Sense, SenseKey};

/// How much a transport sends in one command when it can't tell: 64 KiB,
/// which every Linux block queue takes.
pub const DEFAULT_MAX_TRANSFER: usize = 64 * 1024;

/// One drive, reached one command at a time.
///
/// A transport is `Send` but used from one thread at a time, as the
/// Agent's readers are (`&mut self`).
pub trait Transport: Send {
    /// Send `cdb` and receive the drive's answer into `data`, which is as
    /// long as the CDB's allocation (or transfer) length allows; empty for
    /// a command that returns nothing. `timeout` bounds the command.
    ///
    /// A command the drive ends in CHECK CONDITION is an error,
    /// [`TransportError::Sense`], except a RECOVERED ERROR: its data is
    /// good, and [`Completion::recovered`] has the sense.
    fn execute(
        &mut self,
        cdb: &[u8],
        data: &mut [u8],
        timeout: Duration,
    ) -> Result<Completion, TransportError>;

    /// Ask the drive to read at `times` 1× from now on, as Linux's
    /// `CDROM_SELECT_SPEED` takes it: 0 is the drive's maximum, and Linux
    /// sends SET CD SPEED with `times` × 177 kB/s otherwise. SET CD SPEED
    /// itself needs a write open, so this is how a read-only open asks.
    fn select_speed(&mut self, times: i32) -> Result<(), TransportError>;

    /// The most a command may transfer, in bytes.
    fn max_transfer(&self) -> usize {
        DEFAULT_MAX_TRANSFER
    }
}

impl<T: Transport + ?Sized> Transport for Box<T> {
    fn execute(
        &mut self,
        cdb: &[u8],
        data: &mut [u8],
        timeout: Duration,
    ) -> Result<Completion, TransportError> {
        (**self).execute(cdb, data, timeout)
    }

    fn select_speed(&mut self, times: i32) -> Result<(), TransportError> {
        (**self).select_speed(times)
    }

    fn max_transfer(&self) -> usize {
        (**self).max_transfer()
    }
}

/// A command the drive carried out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Completion {
    /// The bytes of `data` the drive filled, from the start.
    pub transferred: usize,
    /// How long the drive took, from sending the command to its answer:
    /// measured for a real drive, modelled for the simulated one.
    pub took: Duration,
    /// The sense of a RECOVERED ERROR: the drive had to recover from an
    /// error to answer, and the answer is good.
    pub recovered: Option<Sense>,
}

/// Why a command failed.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    /// The drive ended the command in CHECK CONDITION, and said why.
    #[error("the drive refused the command: {0}")]
    Sense(Sense),
    /// The drive ended the command in another SCSI status, or in CHECK
    /// CONDITION without sense data.
    #[error("the drive ended the command with SCSI status {}", status_name(*.0))]
    Status(u8),
    /// The host adapter (the USB or SATA link) failed the command: SG_IO's
    /// `host_status`.
    #[error("the host adapter failed the command (host status {0:#04x})")]
    Host(u16),
    /// Linux's SCSI driver failed the command: SG_IO's `driver_status`.
    #[error("the SCSI driver failed the command (driver status {0:#04x})")]
    Driver(u16),
    /// The drive didn't answer in time.
    #[error("the drive didn't answer within {0:?}")]
    Timeout(Duration),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl TransportError {
    /// The sense, if the drive gave one.
    pub fn sense(&self) -> Option<&Sense> {
        match self {
            Self::Sense(sense) => Some(sense),
            _ => None,
        }
    }

    /// There is no disc in the drive.
    pub fn is_no_medium(&self) -> bool {
        match self {
            Self::Sense(sense) => sense.is_no_medium(),
            Self::Io(error) => error.raw_os_error() == Some(NO_MEDIUM),
            _ => false,
        }
    }

    /// Sending the command again may succeed (see [`Sense::is_transient`]);
    /// so may one that timed out, or that the host adapter or the drive was
    /// too busy for.
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Sense(sense) => sense.is_transient(),
            Self::Status(status) => matches!(*status, status::BUSY | status::TASK_SET_FULL),
            Self::Timeout(_) => true,
            Self::Host(_) | Self::Driver(_) | Self::Io(_) => false,
        }
    }

    /// The drive refused the command as one it doesn't know, or with a field
    /// it doesn't take (ILLEGAL REQUEST).
    pub fn is_illegal_request(&self) -> bool {
        self.sense()
            .is_some_and(|sense| sense.key == SenseKey::IllegalRequest)
    }
}

/// `ENOMEDIUM`: Linux's CD-ROM driver refuses a blocking open of an empty
/// drive with it.
#[cfg(target_os = "linux")]
const NO_MEDIUM: i32 = libc::ENOMEDIUM;
/// Linux's value on most architectures, for the tests elsewhere.
#[cfg(not(target_os = "linux"))]
const NO_MEDIUM: i32 = 123;

/// SCSI status codes (SAM-4, 5.3.1).
pub mod status {
    pub const GOOD: u8 = 0x00;
    pub const CHECK_CONDITION: u8 = 0x02;
    pub const CONDITION_MET: u8 = 0x04;
    pub const BUSY: u8 = 0x08;
    pub const RESERVATION_CONFLICT: u8 = 0x18;
    pub const TASK_SET_FULL: u8 = 0x28;
    pub const ACA_ACTIVE: u8 = 0x30;
    pub const TASK_ABORTED: u8 = 0x40;
}

fn status_name(status: u8) -> StatusName {
    StatusName(status)
}

struct StatusName(u8);

impl fmt::Display for StatusName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            status::GOOD => "GOOD",
            status::CHECK_CONDITION => "CHECK CONDITION",
            status::CONDITION_MET => "CONDITION MET",
            status::BUSY => "BUSY",
            status::RESERVATION_CONFLICT => "RESERVATION CONFLICT",
            status::TASK_SET_FULL => "TASK SET FULL",
            status::ACA_ACTIVE => "ACA ACTIVE",
            status::TASK_ABORTED => "TASK ABORTED",
            _ => "unknown",
        };
        write!(f, "{:#04x} ({name})", self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_say_what_failed() {
        let sense = Sense::parse(&Sense::fixed(SenseKey::NotReady, 0x3a, 0)).unwrap();
        let error = TransportError::Sense(sense);
        assert!(error.is_no_medium());
        assert!(!error.is_transient());
        assert_eq!(
            error.to_string(),
            "the drive refused the command: not ready (0x2), ASC 0x3a ASCQ 0x00: medium not present"
        );
        assert_eq!(
            TransportError::Status(status::BUSY).to_string(),
            "the drive ended the command with SCSI status 0x08 (BUSY)"
        );
        assert!(TransportError::Status(status::BUSY).is_transient());
        assert!(TransportError::Io(io::Error::from_raw_os_error(NO_MEDIUM)).is_no_medium());
        let illegal = Sense::parse(&Sense::fixed(SenseKey::IllegalRequest, 0x20, 0)).unwrap();
        assert!(TransportError::Sense(illegal).is_illegal_request());
    }
}
