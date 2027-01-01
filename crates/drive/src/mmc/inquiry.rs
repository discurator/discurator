//! INQUIRY (12h), its unit serial number page, and TEST UNIT READY (00h):
//! SPC-3 6.4 and 6.33, and 7.6.10 for the serial number page.

use super::{Command, ascii, at_least};
use crate::Error;

/// INQUIRY's standard data: who made the drive, and its firmware.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Inquiry;

/// What INQUIRY says about a drive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InquiryData {
    /// The peripheral device type: 05h for a CD or DVD drive.
    pub device_type: u8,
    pub removable: bool,
    /// The T10 vendor identification, such as `ASUS`.
    pub vendor: String,
    /// The product identification: the model.
    pub product: String,
    /// The product revision level: the firmware.
    pub revision: String,
}

/// INQUIRY's peripheral device type for a CD or DVD drive (MMC).
pub const CD_DVD_DEVICE: u8 = 0x05;

impl InquiryData {
    pub fn is_cd_drive(&self) -> bool {
        self.device_type == CD_DVD_DEVICE
    }
}

impl Command for Inquiry {
    type Output = InquiryData;
    const NAME: &'static str = "INQUIRY";

    fn cdb(&self) -> Vec<u8> {
        // SPC-3 table 80: opcode, EVPD, page code, allocation length (2),
        // control. 96 bytes is the standard data and its vendor fields;
        // a length below 256 also suits drives that read byte 4 alone.
        vec![0x12, 0, 0, 0, 96, 0]
    }

    fn data_len(&self) -> usize {
        96
    }

    fn parse(&self, data: &[u8]) -> Result<InquiryData, Error> {
        // SPC-3 table 82: the device type in byte 0's low five bits, RMB in
        // byte 1's bit 7, then vendor (8-15), product (16-31) and revision
        // (32-35).
        let data = at_least(Self::NAME, data, 36)?;
        Ok(InquiryData {
            device_type: data[0] & 0x1f,
            removable: data[1] & 0x80 != 0,
            vendor: ascii(&data[8..16]),
            product: ascii(&data[16..32]),
            revision: ascii(&data[32..36]),
        })
    }
}

/// INQUIRY's unit serial number page (80h). A drive needn't have it, and
/// refuses the request with ILLEGAL REQUEST if it doesn't.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnitSerial;

impl Command for UnitSerial {
    /// The serial number, `None` if the page is empty.
    type Output = Option<String>;
    const NAME: &'static str = "INQUIRY (unit serial number)";

    fn cdb(&self) -> Vec<u8> {
        vec![0x12, 0x01, 0x80, 0, 252, 0]
    }

    fn data_len(&self) -> usize {
        252
    }

    fn parse(&self, data: &[u8]) -> Result<Option<String>, Error> {
        // SPC-3 table 451: device type, page code, reserved, page length,
        // then the serial number.
        let data = at_least(Self::NAME, data, 4)?;
        if data[1] != 0x80 {
            return Err(Error::Malformed {
                command: Self::NAME,
                why: format!("it is page {:#04x}, not the serial number's", data[1]),
            });
        }
        let end = (4 + usize::from(data[3])).min(data.len());
        let serial = ascii(&data[4..end]);
        Ok((!serial.is_empty()).then_some(serial))
    }
}

/// TEST UNIT READY: whether the drive has a disc it can read now. A drive
/// without one refuses it with NOT READY, MEDIUM NOT PRESENT.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TestUnitReady;

impl Command for TestUnitReady {
    type Output = ();
    const NAME: &'static str = "TEST UNIT READY";

    fn cdb(&self) -> Vec<u8> {
        vec![0; 6]
    }

    fn data_len(&self) -> usize {
        0
    }

    fn parse(&self, _data: &[u8]) -> Result<(), Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inquiry_names_the_drive() {
        let mut data = vec![0u8; 36];
        data[0] = 0x05;
        data[1] = 0x80;
        data[8..16].copy_from_slice(b"ASUS    ");
        data[16..32].copy_from_slice(b"BC-12D2HT       ");
        data[32..36].copy_from_slice(b"3.00");
        let answer = Inquiry.parse(&data).unwrap();
        assert_eq!(
            answer,
            InquiryData {
                device_type: 5,
                removable: true,
                vendor: "ASUS".to_owned(),
                product: "BC-12D2HT".to_owned(),
                revision: "3.00".to_owned(),
            }
        );
        assert!(answer.is_cd_drive());
        assert_eq!(Inquiry.cdb(), [0x12, 0, 0, 0, 96, 0]);
        assert!(matches!(
            Inquiry.parse(&data[..35]),
            Err(Error::Short {
                needed: 36,
                got: 35,
                ..
            })
        ));
    }

    #[test]
    fn the_serial_number_page_is_read_to_its_length() {
        let mut data = vec![0x05, 0x80, 0, 6];
        data.extend_from_slice(b"  K1X2\0\0junk");
        assert_eq!(UnitSerial.parse(&data).unwrap(), Some("K1X2".to_owned()));
        assert_eq!(UnitSerial.parse(&[0x05, 0x80, 0, 0]).unwrap(), None);
        assert!(UnitSerial.parse(&[0x05, 0x83, 0, 0]).is_err());
        assert_eq!(UnitSerial.cdb(), [0x12, 1, 0x80, 0, 252, 0]);
    }

    #[test]
    fn test_unit_ready_receives_nothing() {
        assert_eq!(TestUnitReady.cdb(), [0; 6]);
        assert_eq!(TestUnitReady.data_len(), 0);
    }
}
