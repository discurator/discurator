//! Linux's transport: SG_IO on a read-only `/dev/srN`.
//!
//! The header is the kernel's `struct sg_io_hdr` (`include/scsi/sg.h`), and
//! the ioctls are from `include/uapi/linux/cdrom.h` and `fs.h`. Linux checks
//! a command sent on an fd opened without write access against its filter
//! (`scsi_cmd_allowed()` in `drivers/scsi/scsi_ioctl.c`), which allows every
//! command in [`mmc`](crate::mmc) and no vendor opcode.

use std::{
    ffi::{c_int, c_uchar, c_uint, c_ushort, c_void},
    fs::{File, OpenOptions},
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant},
};

use crate::{
    sense::{Sense, SenseKey},
    transport::{Completion, DEFAULT_MAX_TRANSFER, Transport, TransportError, status},
};

/// `SG_IO`, from `include/scsi/sg.h`.
const SG_IO: u32 = 0x2285;
/// `CDROM_SELECT_SPEED`, from `include/uapi/linux/cdrom.h`.
const CDROM_SELECT_SPEED: u32 = 0x5322;
/// `BLKSECTGET`, from `include/uapi/linux/fs.h`: the most a request may
/// carry, in 512-byte sectors.
const BLKSECTGET: u32 = 0x1267;

const SG_DXFER_NONE: c_int = -1;
const SG_DXFER_FROM_DEV: c_int = -3;
const SG_INFO_OK_MASK: c_uint = 0x1;

/// `DID_TIME_OUT`, a host status (`include/scsi/scsi_status.h`).
const DID_TIME_OUT: u16 = 0x03;
/// The driver status bits that say sense data came back, and that the
/// command timed out (`DRIVER_SENSE`, `DRIVER_TIMEOUT`).
const DRIVER_SENSE: u16 = 0x08;
const DRIVER_TIMEOUT: u16 = 0x06;

/// The most a command transfers, whatever the queue allows: 1 MiB.
const MAX_TRANSFER: usize = 1024 * 1024;

/// `struct sg_io_hdr`.
#[repr(C)]
struct SgIoHdr {
    interface_id: c_int,
    dxfer_direction: c_int,
    cmd_len: c_uchar,
    mx_sb_len: c_uchar,
    iovec_count: c_ushort,
    dxfer_len: c_uint,
    dxferp: *mut c_void,
    cmdp: *const c_uchar,
    sbp: *mut c_uchar,
    timeout: c_uint,
    flags: c_uint,
    pack_id: c_int,
    usr_ptr: *mut c_void,
    status: c_uchar,
    masked_status: c_uchar,
    msg_status: c_uchar,
    sb_len_wr: c_uchar,
    host_status: c_ushort,
    driver_status: c_ushort,
    resid: c_int,
    duration: c_uint,
    info: c_uint,
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<SgIoHdr>() == 88);

/// A drive's device, `/dev/srN`, opened read-only for SG_IO.
#[derive(Debug)]
pub struct SgIo {
    file: File,
    path: PathBuf,
    max_transfer: usize,
}

impl SgIo {
    /// Open `path` read-only and blocking, as the Agent's readers do: Linux
    /// then locks the tray until it is closed, and refuses an empty drive
    /// with `ENOMEDIUM` ([`TransportError::is_no_medium`]).
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).open(path)?;
        let max_transfer = max_transfer(&file);
        Ok(Self {
            file,
            path: path.to_owned(),
            max_transfer,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// The most a request on `file`'s queue may carry, within
/// [`MAX_TRANSFER`]; [`DEFAULT_MAX_TRANSFER`] if Linux doesn't say.
fn max_transfer(file: &File) -> usize {
    let mut sectors: c_ushort = 0;
    // SAFETY: BLKSECTGET writes one unsigned short.
    let failed = unsafe {
        libc::ioctl(
            file.as_raw_fd(),
            BLKSECTGET as _,
            &mut sectors as *mut c_ushort,
        )
    } < 0;
    if failed || sectors == 0 {
        return DEFAULT_MAX_TRANSFER;
    }
    (usize::from(sectors) * 512).min(MAX_TRANSFER)
}

impl Transport for SgIo {
    fn execute(
        &mut self,
        cdb: &[u8],
        data: &mut [u8],
        timeout: Duration,
    ) -> Result<Completion, TransportError> {
        let mut sense = [0u8; 64];
        let mut header = SgIoHdr {
            interface_id: c_int::from(b'S'),
            dxfer_direction: if data.is_empty() {
                SG_DXFER_NONE
            } else {
                SG_DXFER_FROM_DEV
            },
            cmd_len: cdb.len() as c_uchar,
            mx_sb_len: sense.len() as c_uchar,
            iovec_count: 0,
            dxfer_len: data.len() as c_uint,
            dxferp: if data.is_empty() {
                ptr::null_mut()
            } else {
                data.as_mut_ptr().cast()
            },
            cmdp: cdb.as_ptr(),
            sbp: sense.as_mut_ptr(),
            timeout: timeout.as_millis().min(u128::from(c_uint::MAX)) as c_uint,
            flags: 0,
            pack_id: 0,
            usr_ptr: ptr::null_mut(),
            status: 0,
            masked_status: 0,
            msg_status: 0,
            sb_len_wr: 0,
            host_status: 0,
            driver_status: 0,
            resid: 0,
            duration: 0,
            info: 0,
        };
        let started = Instant::now();
        // SAFETY: the header points at the CDB, the data and the sense
        // buffer, each as long as it says, all alive across the call.
        let result = unsafe { libc::ioctl(self.file.as_raw_fd(), SG_IO as _, &mut header) };
        let took = started.elapsed();
        if result < 0 {
            return Err(TransportError::Io(io::Error::last_os_error()));
        }
        let sense = Sense::parse(&sense[..usize::from(header.sb_len_wr).min(sense.len())]);
        let transferred = data
            .len()
            .saturating_sub(usize::try_from(header.resid.max(0)).unwrap_or(0));
        outcome(&header_status(&header), sense, transferred, took, timeout)
    }

    fn select_speed(&mut self, times: i32) -> Result<(), TransportError> {
        // SAFETY: CDROM_SELECT_SPEED takes its argument by value.
        let result = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                CDROM_SELECT_SPEED as _,
                libc::c_long::from(times),
            )
        };
        if result < 0 {
            return Err(TransportError::Io(io::Error::last_os_error()));
        }
        Ok(())
    }

    fn max_transfer(&self) -> usize {
        self.max_transfer
    }
}

/// What SG_IO's header says of a command, apart from the sense.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Status {
    info_ok: bool,
    status: u8,
    host: u16,
    driver: u16,
}

fn header_status(header: &SgIoHdr) -> Status {
    Status {
        info_ok: header.info & SG_INFO_OK_MASK == 0,
        status: header.status,
        host: header.host_status,
        driver: header.driver_status,
    }
}

/// The command's outcome from every status SG_IO returns: the host
/// adapter's, the driver's, then the drive's SCSI status, with its sense.
fn outcome(
    status: &Status,
    sense: Option<Sense>,
    transferred: usize,
    took: Duration,
    timeout: Duration,
) -> Result<Completion, TransportError> {
    let completion = Completion {
        transferred,
        took,
        recovered: None,
    };
    if status.info_ok && status.status == status::GOOD {
        return Ok(completion);
    }
    match status.host {
        0 => {}
        DID_TIME_OUT => return Err(TransportError::Timeout(timeout)),
        host => return Err(TransportError::Host(host)),
    }
    // The low nibble is the driver's own status; DRIVER_SENSE says only that
    // sense came back.
    match status.driver & 0x0f {
        0 | DRIVER_SENSE => {}
        DRIVER_TIMEOUT => return Err(TransportError::Timeout(timeout)),
        _ => return Err(TransportError::Driver(status.driver)),
    }
    match (status.status, sense) {
        (status::GOOD, _) => Ok(completion),
        (status::CHECK_CONDITION, Some(sense)) if sense.key == SenseKey::RecoveredError => {
            Ok(Completion {
                recovered: Some(sense),
                ..completion
            })
        }
        (status::CHECK_CONDITION, Some(sense)) => Err(TransportError::Sense(sense)),
        // CHECK CONDITION without sense, or another status.
        (status, _) => Err(TransportError::Status(status)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: Status = Status {
        info_ok: true,
        status: status::GOOD,
        host: 0,
        driver: 0,
    };

    fn check(sense: Option<Sense>, status: Status) -> Result<Completion, TransportError> {
        outcome(
            &status,
            sense,
            2352,
            Duration::from_millis(5),
            Duration::from_secs(1),
        )
    }

    #[test]
    fn a_good_command_completes() {
        let done = check(None, GOOD).unwrap();
        assert_eq!(done.transferred, 2352);
        assert_eq!(done.recovered, None);
    }

    #[test]
    fn every_status_is_checked() {
        let failed = Status {
            info_ok: false,
            ..GOOD
        };
        assert!(matches!(
            check(
                None,
                Status {
                    host: 0x07,
                    ..failed
                }
            ),
            Err(TransportError::Host(7))
        ));
        assert!(matches!(
            check(
                None,
                Status {
                    host: DID_TIME_OUT,
                    ..failed
                }
            ),
            Err(TransportError::Timeout(_))
        ));
        assert!(matches!(
            check(
                None,
                Status {
                    driver: 0x04,
                    ..failed
                }
            ),
            Err(TransportError::Driver(4))
        ));
        assert!(matches!(
            check(
                None,
                Status {
                    driver: DRIVER_TIMEOUT,
                    ..failed
                }
            ),
            Err(TransportError::Timeout(_))
        ));
        let medium = Sense::parse(&Sense::fixed(SenseKey::MediumError, 0x11, 0x05)).unwrap();
        let checked = Status {
            status: status::CHECK_CONDITION,
            driver: DRIVER_SENSE,
            ..failed
        };
        assert!(matches!(
            check(Some(medium), checked),
            Err(TransportError::Sense(sense)) if sense == medium
        ));
        assert!(matches!(
            check(None, checked),
            Err(TransportError::Status(status::CHECK_CONDITION))
        ));
        assert!(matches!(
            check(
                None,
                Status {
                    status: status::BUSY,
                    ..failed
                }
            ),
            Err(TransportError::Status(status::BUSY))
        ));
        let recovered = Sense::parse(&Sense::fixed(SenseKey::RecoveredError, 0x18, 0)).unwrap();
        assert_eq!(
            check(Some(recovered), checked).unwrap().recovered,
            Some(recovered)
        );
    }
}
