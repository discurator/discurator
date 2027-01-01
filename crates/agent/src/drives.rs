//! Finding the machine's optical drives, to report them to the server.
//!
//! On Linux they are the `sr*` block devices in sysfs ([`Sysfs`]): the
//! vendor and model come from `/sys/block/srN/device/{vendor,model}` (the
//! drive's SCSI INQUIRY data, which the kernel reads), the serial number and
//! port from udev's database in `/run/udev/data`, and the serial from the
//! drive's unit serial number page (`device/vpd_pg80`) when udev has none.
//! Nothing here opens the drives, so it needs no permissions and is cheap
//! enough to repeat every few seconds to notice drives coming and going.
//!
//! For development on a machine without drives (or without Linux), a JSON
//! file can list made-up ones instead ([`FakeFile`]); it is read again every
//! time, so editing it adds and removes them.

use std::{
    io,
    path::{Path, PathBuf},
};

use anyhow::Context;
use discurator_protocol::DriveReport;

/// Somewhere to find the machine's Drives.
pub trait DriveSource: Send + Sync {
    /// Every Drive there is now, in a stable order.
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>>;
}

/// The Linux optical drives, from sysfs and udev's database.
pub struct Sysfs {
    /// Where sysfs is mounted: `/sys`.
    pub sys: PathBuf,
    /// udev's database of devices: `/run/udev/data`.
    pub udev: PathBuf,
}

impl Default for Sysfs {
    fn default() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            udev: PathBuf::from("/run/udev/data"),
        }
    }
}

impl DriveSource for Sysfs {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        let block = self.sys.join("block");
        let entries = match std::fs::read_dir(&block) {
            Ok(entries) => entries,
            // Not Linux, or no sysfs: no drives.
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => {
                return Err(error).with_context(|| format!("listing {}", block.display()));
            }
        };
        let mut names = Vec::new();
        for entry in entries {
            let name = entry?.file_name();
            if let Some(name) = name.to_str()
                && let Some(number) = name.strip_prefix("sr")
                && let Ok(number) = number.parse::<u32>()
            {
                names.push((number, name.to_owned()));
            }
        }
        names.sort();
        names
            .into_iter()
            .map(|(_, name)| self.drive(&block.join(&name), &name))
            .collect()
    }
}

impl Sysfs {
    /// The drive whose sysfs directory is `dir` (`/sys/block/sr0`).
    fn drive(&self, dir: &Path, name: &str) -> anyhow::Result<DriveReport> {
        let device = dir.join("device");
        let vendor = read_trimmed(&device.join("vendor"))?.unwrap_or_default();
        let model = read_trimmed(&device.join("model"))?.unwrap_or_default();
        let udev = match read_trimmed(&dir.join("dev"))? {
            Some(number) => udev_properties(&self.udev.join(format!("b{number}")))?,
            None => Vec::new(),
        };
        let property = |key: &str| {
            udev.iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.clone())
                .filter(|value| !value.is_empty())
        };
        let serial = match property("ID_SERIAL_SHORT") {
            Some(serial) => Some(serial),
            None => unit_serial_number(&device.join("vpd_pg80"))?,
        };
        Ok(DriveReport {
            device: format!("/dev/{name}"),
            vendor,
            model,
            serial,
            port: property("ID_PATH"),
        })
    }
}

/// The file's contents, trimmed; `None` if it isn't there.
fn read_trimmed(path: &Path) -> anyhow::Result<Option<String>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).trim().to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("reading {}", path.display())),
    }
}

/// The `E:KEY=value` properties in a udev database file, which has a line
/// per fact, its kind first. None if udev has no file for the device.
fn udev_properties(path: &Path) -> anyhow::Result<Vec<(String, String)>> {
    let Some(text) = read_trimmed(path)? else {
        return Ok(Vec::new());
    };
    Ok(text
        .lines()
        .filter_map(|line| line.strip_prefix("E:")?.split_once('='))
        .map(|(key, value)| (key.to_owned(), value.trim().to_owned()))
        .collect())
}

/// The serial number in a Unit Serial Number VPD page (SPC-4 7.8.17): page
/// code 0x80, the length in bytes 2–3, then the serial in ASCII, padded.
fn unit_serial_number(path: &Path) -> anyhow::Result<Option<String>> {
    let page = match std::fs::read(path) {
        Ok(page) => page,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        // Some drives fail the read itself; that is having no serial.
        Err(error) => {
            tracing::debug!(path = %path.display(), %error, "couldn't read the serial number page");
            return Ok(None);
        }
    };
    let [_, 0x80, high, low, rest @ ..] = page.as_slice() else {
        return Ok(None);
    };
    let length = usize::from(u16::from_be_bytes([*high, *low])).min(rest.len());
    let serial: String = rest[..length]
        .iter()
        .filter(|byte| byte.is_ascii_graphic() || **byte == b' ')
        .map(|&byte| char::from(byte))
        .collect();
    let serial = serial.trim();
    Ok((!serial.is_empty()).then(|| serial.to_owned()))
}

/// Made-up Drives, listed in a JSON file as the protocol has them:
/// `[{"device": "/dev/sr0", "vendor": "HL-DT-ST", "model": "BD-RE BH16NS40",
/// "serial": "K9"}]`. For development.
pub struct FakeFile {
    pub path: PathBuf,
}

impl DriveSource for FakeFile {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        let text = std::fs::read_to_string(&self.path)
            .with_context(|| format!("reading the fake Drives in {}", self.path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("the fake Drives in {}", self.path.display()))
    }
}

/// Another source's Drives, less the ones the configuration says to ignore
/// (`[drives] ignore`): each entry names a Drive by its device path, serial
/// number or port.
pub struct Ignoring {
    pub source: Box<dyn DriveSource>,
    pub ignore: Vec<String>,
}

impl Ignoring {
    fn ignored(&self, drive: &DriveReport) -> bool {
        self.ignore.iter().any(|name| {
            *name == drive.device
                || drive.serial.as_ref() == Some(name)
                || drive.port.as_ref() == Some(name)
        })
    }
}

impl DriveSource for Ignoring {
    fn drives(&self) -> anyhow::Result<Vec<DriveReport>> {
        let mut drives = self.source.drives()?;
        drives.retain(|drive| !self.ignored(drive));
        Ok(drives)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A directory under the system's temporary one, removed when dropped.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let mut random = [0u8; 8];
            getrandom::fill(&mut random).unwrap();
            let path = std::env::temp_dir().join(format!(
                "discurator-agent-{name}-{}",
                u64::from_ne_bytes(random)
            ));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// Write `contents` to `path` under it, creating directories.
        fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
            let path = self.0.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sysfs(root: &TempDir) -> Sysfs {
        Sysfs {
            sys: root.0.join("sys"),
            udev: root.0.join("run/udev/data"),
        }
    }

    /// A page 0x80 holding `serial`.
    fn serial_page(serial: &str) -> Vec<u8> {
        let mut page = vec![0x05, 0x80, 0, serial.len() as u8];
        page.extend_from_slice(serial.as_bytes());
        page
    }

    #[test]
    fn optical_drives_are_found_in_sysfs() {
        let root = TempDir::new("sysfs");
        // An SATA drive udev knows: the vendor and model padded as INQUIRY
        // has them.
        root.write("sys/block/sr0/dev", "11:0\n");
        root.write("sys/block/sr0/device/vendor", "HL-DT-ST\n");
        root.write("sys/block/sr0/device/model", "BD-RE BH16NS40  \n");
        root.write(
            "run/udev/data/b11:0",
            "S:cdrom\nS:disk/by-id/ata-HL-DT-ST_BD-RE_BH16NS40_K9OF4AB1234\n\
             E:ID_CDROM=1\nE:ID_SERIAL=HL-DT-ST_BD-RE_BH16NS40_K9OF4AB1234\n\
             E:ID_SERIAL_SHORT=K9OF4AB1234\nE:ID_PATH=pci-0000:00:17.0-ata-2\nG:systemd\n",
        );
        // One udev has no serial for, but the drive has its serial page.
        root.write("sys/block/sr1/dev", "11:1\n");
        root.write("sys/block/sr1/device/vendor", "PIONEER ");
        root.write("sys/block/sr1/device/model", "BD-RW   BDR-XD05");
        root.write(
            "sys/block/sr1/device/vpd_pg80",
            serial_page("  SJDL012345  "),
        );
        root.write(
            "run/udev/data/b11:1",
            "E:ID_PATH=pci-0000:00:14.0-usb-0:2:1.0-scsi-0:0:0:0\n",
        );
        // One with nothing more than sysfs has.
        root.write("sys/block/sr10/dev", "11:10\n");
        root.write("sys/block/sr10/device/vendor", "ACME");
        root.write("sys/block/sr10/device/model", "CD-ROM");
        // Not optical drives.
        root.write("sys/block/sda/device/vendor", "ATA");
        root.write("sys/block/srx/device/vendor", "ATA");

        let drives = sysfs(&root).drives().unwrap();
        assert_eq!(
            drives,
            [
                DriveReport {
                    device: "/dev/sr0".to_owned(),
                    vendor: "HL-DT-ST".to_owned(),
                    model: "BD-RE BH16NS40".to_owned(),
                    serial: Some("K9OF4AB1234".to_owned()),
                    port: Some("pci-0000:00:17.0-ata-2".to_owned()),
                },
                DriveReport {
                    device: "/dev/sr1".to_owned(),
                    vendor: "PIONEER".to_owned(),
                    model: "BD-RW   BDR-XD05".to_owned(),
                    serial: Some("SJDL012345".to_owned()),
                    port: Some("pci-0000:00:14.0-usb-0:2:1.0-scsi-0:0:0:0".to_owned()),
                },
                DriveReport {
                    device: "/dev/sr10".to_owned(),
                    vendor: "ACME".to_owned(),
                    model: "CD-ROM".to_owned(),
                    serial: None,
                    port: None,
                },
            ]
        );
    }

    #[test]
    fn without_sysfs_there_are_no_drives() {
        let root = TempDir::new("empty");
        assert_eq!(sysfs(&root).drives().unwrap(), []);
        root.write("sys/block/sda/dev", "8:0");
        assert_eq!(sysfs(&root).drives().unwrap(), []);
    }

    #[test]
    fn serial_number_pages_are_read() {
        let root = TempDir::new("vpd");
        let read = |page: &[u8]| {
            root.write("page", page);
            unit_serial_number(&root.0.join("page")).unwrap()
        };
        assert_eq!(read(&serial_page("ABC123")).as_deref(), Some("ABC123"));
        assert_eq!(read(&serial_page("        ")), None);
        // Another page, or too short to be one.
        assert_eq!(read(&[0x05, 0x83, 0, 2, b'A', b'B']), None);
        assert_eq!(read(&[0x05, 0x80]), None);
        // A length longer than the page.
        assert_eq!(read(&[0x05, 0x80, 0, 9, b'A', b'B']).as_deref(), Some("AB"));
        assert_eq!(unit_serial_number(&root.0.join("missing")).unwrap(), None);
    }

    #[test]
    fn fake_drives_come_from_their_file() {
        let root = TempDir::new("fake");
        root.write(
            "drives.json",
            r#"[
                {"device": "/dev/sr0", "vendor": "HL-DT-ST", "model": "BD-RE BH16NS40", "serial": "K9"},
                {"device": "/dev/sr1", "vendor": "PIONEER", "model": "BD-RW   BDR-XD05"}
            ]"#,
        );
        let fake = FakeFile {
            path: root.0.join("drives.json"),
        };
        let drives = fake.drives().unwrap();
        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0].serial.as_deref(), Some("K9"));
        assert_eq!(drives[1].model, "BD-RW   BDR-XD05");

        root.write("drives.json", "[]");
        assert_eq!(fake.drives().unwrap(), []);
        root.write("drives.json", "{");
        assert!(fake.drives().is_err());
    }

    #[test]
    fn ignored_drives_are_left_out() {
        let root = TempDir::new("ignore");
        root.write(
            "drives.json",
            r#"[
                {"device": "/dev/sr0", "vendor": "A", "model": "M", "serial": "K9"},
                {"device": "/dev/sr1", "vendor": "B", "model": "M", "port": "pci-0000:00:17.0-ata-2"},
                {"device": "/dev/sr2", "vendor": "C", "model": "M"}
            ]"#,
        );
        let devices = |ignore: &[&str]| {
            let source = Ignoring {
                source: Box::new(FakeFile {
                    path: root.0.join("drives.json"),
                }),
                ignore: ignore.iter().map(|name| (*name).to_owned()).collect(),
            };
            source
                .drives()
                .unwrap()
                .into_iter()
                .map(|drive| drive.device)
                .collect::<Vec<_>>()
        };
        assert_eq!(devices(&[]), ["/dev/sr0", "/dev/sr1", "/dev/sr2"]);
        assert_eq!(devices(&["K9"]), ["/dev/sr1", "/dev/sr2"]);
        assert_eq!(
            devices(&["pci-0000:00:17.0-ata-2", "/dev/sr2"]),
            ["/dev/sr0"]
        );
        // A name that is only some other field's value doesn't match.
        assert_eq!(devices(&["A", "M"]), ["/dev/sr0", "/dev/sr1", "/dev/sr2"]);
    }
}
