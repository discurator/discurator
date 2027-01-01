//! Sense data: why a drive refused a command (SPC-3, 4.5).
//!
//! A command that ends in CHECK CONDITION comes with sense data, in one of
//! two formats: fixed (response codes 70h and 71h), with the sense key in
//! byte 2 and the additional sense code and its qualifier (ASC, ASCQ) in
//! bytes 12 and 13; or descriptor (72h and 73h), with them in bytes 1 to 3.
//! The key says what kind of failure it was, and the ASC and ASCQ which one.
//! The names here are T10's (SPC-3's table of sense keys, and its list of
//! ASC and ASCQ assignments, `asc-num.txt` at t10.org).

use std::fmt;

/// What kind of failure a command ended in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SenseKey {
    NoSense,
    /// The command succeeded after the drive recovered from an error.
    RecoveredError,
    NotReady,
    MediumError,
    HardwareError,
    IllegalRequest,
    UnitAttention,
    DataProtect,
    BlankCheck,
    VendorSpecific,
    CopyAborted,
    AbortedCommand,
    VolumeOverflow,
    Miscompare,
    /// A key SPC reserves.
    Reserved(u8),
}

impl SenseKey {
    pub fn from_code(code: u8) -> Self {
        match code & 0x0f {
            0x0 => Self::NoSense,
            0x1 => Self::RecoveredError,
            0x2 => Self::NotReady,
            0x3 => Self::MediumError,
            0x4 => Self::HardwareError,
            0x5 => Self::IllegalRequest,
            0x6 => Self::UnitAttention,
            0x7 => Self::DataProtect,
            0x8 => Self::BlankCheck,
            0x9 => Self::VendorSpecific,
            0xa => Self::CopyAborted,
            0xb => Self::AbortedCommand,
            0xd => Self::VolumeOverflow,
            0xe => Self::Miscompare,
            other => Self::Reserved(other),
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::NoSense => 0x0,
            Self::RecoveredError => 0x1,
            Self::NotReady => 0x2,
            Self::MediumError => 0x3,
            Self::HardwareError => 0x4,
            Self::IllegalRequest => 0x5,
            Self::UnitAttention => 0x6,
            Self::DataProtect => 0x7,
            Self::BlankCheck => 0x8,
            Self::VendorSpecific => 0x9,
            Self::CopyAborted => 0xa,
            Self::AbortedCommand => 0xb,
            Self::VolumeOverflow => 0xd,
            Self::Miscompare => 0xe,
            Self::Reserved(code) => code,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::NoSense => "no sense",
            Self::RecoveredError => "recovered error",
            Self::NotReady => "not ready",
            Self::MediumError => "medium error",
            Self::HardwareError => "hardware error",
            Self::IllegalRequest => "illegal request",
            Self::UnitAttention => "unit attention",
            Self::DataProtect => "data protect",
            Self::BlankCheck => "blank check",
            Self::VendorSpecific => "vendor specific",
            Self::CopyAborted => "copy aborted",
            Self::AbortedCommand => "aborted command",
            Self::VolumeOverflow => "volume overflow",
            Self::Miscompare => "miscompare",
            Self::Reserved(_) => "reserved",
        }
    }
}

/// A command's sense data, decoded: the key, and the additional sense code
/// and qualifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sense {
    pub key: SenseKey,
    pub asc: u8,
    pub ascq: u8,
}

impl Sense {
    /// Fixed-format sense data on its own: response code 70h.
    pub fn fixed(key: SenseKey, asc: u8, ascq: u8) -> [u8; 18] {
        let mut data = [0u8; 18];
        data[0] = 0x70;
        data[2] = key.code();
        // The additional sense length: the bytes after byte 7.
        data[7] = 10;
        data[12] = asc;
        data[13] = ascq;
        data
    }

    /// Decode sense data in either format; `None` when it is too short or
    /// its response code is neither.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let code = data.first()? & 0x7f;
        match code {
            0x70 | 0x71 => {
                let key = SenseKey::from_code(*data.get(2)?);
                // The ASC and ASCQ are there only if the additional sense
                // length (byte 7) reaches them.
                let length = data.get(7).map_or(0, |&length| usize::from(length));
                let within = |at: usize| (at < 8 + length).then(|| data.get(at).copied())?;
                Some(Self {
                    key,
                    asc: within(12).unwrap_or(0),
                    ascq: within(13).unwrap_or(0),
                })
            }
            0x72 | 0x73 => Some(Self {
                key: SenseKey::from_code(*data.get(1)?),
                asc: data.get(2).copied().unwrap_or(0),
                ascq: data.get(3).copied().unwrap_or(0),
            }),
            _ => None,
        }
    }

    /// There is no disc in the drive (MEDIUM NOT PRESENT, 3Ah).
    pub fn is_no_medium(&self) -> bool {
        self.key == SenseKey::NotReady && self.asc == 0x3a
    }

    /// The command may well succeed if it is sent again: the drive is
    /// becoming ready or busy, something reset it or changed the disc
    /// (UNIT ATTENTION), or it aborted the command.
    pub fn is_transient(&self) -> bool {
        match self.key {
            SenseKey::NotReady => self.asc == 0x04 && matches!(self.ascq, 0x01 | 0x07 | 0x08),
            SenseKey::UnitAttention | SenseKey::AbortedCommand | SenseKey::NoSense => true,
            _ => false,
        }
    }

    /// The drive couldn't read the disc where it was asked to.
    pub fn is_medium_error(&self) -> bool {
        self.key == SenseKey::MediumError
    }

    /// What T10 calls this ASC and ASCQ, for the ones a CD drive answers
    /// with when it reads audio; `None` for the rest.
    pub fn description(&self) -> Option<&'static str> {
        Some(match (self.asc, self.ascq) {
            (0x00, 0x00) => "no additional sense information",
            (0x02, 0x00) => "no seek complete",
            (0x04, 0x00) => "logical unit not ready, cause not reportable",
            (0x04, 0x01) => "logical unit is in process of becoming ready",
            (0x04, 0x02) => "logical unit not ready, initializing command required",
            (0x04, 0x07) => "logical unit not ready, operation in progress",
            (0x04, 0x08) => "logical unit not ready, long write in progress",
            (0x06, 0x00) => "no reference position found",
            (0x09, _) => "track following error",
            (0x11, 0x00) => "unrecovered read error",
            (0x11, 0x05) => "L-EC uncorrectable error",
            (0x11, 0x06) => "CIRC unrecovered error",
            (0x15, _) => "positioning error",
            (0x18, _) => "recovered data with error correction applied",
            (0x20, 0x00) => "invalid command operation code",
            (0x21, 0x00) => "logical block address out of range",
            (0x24, 0x00) => "invalid field in CDB",
            (0x26, 0x00) => "invalid field in parameter list",
            (0x28, 0x00) => "not ready to ready change, medium may have changed",
            (0x29, _) => "power on, reset, or bus device reset occurred",
            (0x2a, _) => "parameters changed",
            (0x30, _) => "incompatible medium installed",
            (0x3a, 0x00) => "medium not present",
            (0x3a, 0x01) => "medium not present, tray closed",
            (0x3a, 0x02) => "medium not present, tray open",
            (0x3e, _) => "logical unit has not self-configured yet",
            (0x44, 0x00) => "internal target failure",
            (0x53, 0x02) => "medium removal prevented",
            (0x57, 0x00) => "unable to recover table-of-contents",
            (0x5a, 0x01) => "operator medium removal request",
            (0x63, 0x00) => "end of user area encountered on this track",
            (0x64, 0x00) => "illegal mode for this track",
            (0x6f, _) => "copy protection error",
            _ => return None,
        })
    }
}

impl fmt::Display for Sense {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} ({:#x}), ASC {:#04x} ASCQ {:#04x}",
            self.key.name(),
            self.key.code(),
            self.asc,
            self.ascq
        )?;
        if let Some(description) = self.description() {
            write!(f, ": {description}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_sense_is_decoded() {
        // SPC-3 table 26: response code, segment, key, information (4),
        // additional length, command information (4), ASC, ASCQ, ...
        let mut data = [0u8; 18];
        data[0] = 0xf0; // valid, current error
        data[2] = 0x03;
        data[7] = 10;
        data[12] = 0x11;
        data[13] = 0x05;
        let sense = Sense::parse(&data).unwrap();
        assert_eq!(
            sense,
            Sense {
                key: SenseKey::MediumError,
                asc: 0x11,
                ascq: 0x05
            }
        );
        assert!(sense.is_medium_error());
        assert_eq!(
            sense.to_string(),
            "medium error (0x3), ASC 0x11 ASCQ 0x05: L-EC uncorrectable error"
        );
        assert_eq!(
            Sense::parse(&Sense::fixed(SenseKey::MediumError, 0x11, 5)),
            Some(sense)
        );
    }

    #[test]
    fn descriptor_sense_is_decoded() {
        // SPC-3 table 12: response code, key, ASC, ASCQ, ...
        let data = [0x72, 0x02, 0x3a, 0x01, 0, 0, 0, 0];
        let sense = Sense::parse(&data).unwrap();
        assert!(sense.is_no_medium());
        assert!(!sense.is_transient());
        assert_eq!(sense.description(), Some("medium not present, tray closed"));
    }

    #[test]
    fn a_short_additional_length_leaves_the_asc_out() {
        let mut data = Sense::fixed(SenseKey::UnitAttention, 0x28, 0);
        data[7] = 4;
        let sense = Sense::parse(&data).unwrap();
        assert_eq!((sense.asc, sense.ascq), (0, 0));
        assert!(sense.is_transient());
    }

    #[test]
    fn what_isn_t_sense_is_refused() {
        assert_eq!(Sense::parse(&[]), None);
        assert_eq!(Sense::parse(&[0x70, 0]), None);
        assert_eq!(Sense::parse(&[0x00; 18]), None);
    }

    #[test]
    fn becoming_ready_is_transient_and_a_bad_field_is_not() {
        assert!(
            Sense::parse(&Sense::fixed(SenseKey::NotReady, 0x04, 0x01))
                .unwrap()
                .is_transient()
        );
        assert!(
            !Sense::parse(&Sense::fixed(SenseKey::IllegalRequest, 0x24, 0))
                .unwrap()
                .is_transient()
        );
        assert_eq!(SenseKey::from_code(0xc), SenseKey::Reserved(0xc));
        for code in 0..16 {
            assert_eq!(SenseKey::from_code(code).code(), code);
        }
    }
}
