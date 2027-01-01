//! READ SUB-CHANNEL (42h) formats 02h (the MCN) and 03h (a track's ISRC):
//! MMC-3 6.25, tables 228 to 231.
//!
//! The drive answers from "the last appropriate sector" it read, or by
//! searching the subchannel itself, and says whether it found one (MCVAL,
//! TCVAL). The codes are ASCII. Some drives have been seen to give the
//! MCN's digits as the values 0 to 9 instead, so those are taken as digits
//! too.

use super::{Command, at_least};
use crate::Error;

/// Which code READ SUB-CHANNEL is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubChannelFormat {
    /// The Media Catalog Number: 13 digits.
    Mcn = 0x02,
    /// The ISRC of a track: 12 letters and digits.
    Isrc = 0x03,
}

/// READ SUB-CHANNEL of the MCN, or of a track's ISRC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadSubChannel {
    pub format: SubChannelFormat,
    /// The track, for an ISRC; 0 for the MCN.
    pub track: u8,
}

impl ReadSubChannel {
    pub fn mcn() -> Self {
        Self {
            format: SubChannelFormat::Mcn,
            track: 0,
        }
    }

    pub fn isrc(track: u8) -> Self {
        Self {
            format: SubChannelFormat::Isrc,
            track,
        }
    }
}

/// A code READ SUB-CHANNEL returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubChannelCode {
    /// The drive found one (MCVAL or TCVAL): otherwise `code` means
    /// nothing.
    pub valid: bool,
    /// The code's characters, as the drive gave them (control characters
    /// as `?`).
    pub code: String,
}

impl SubChannelCode {
    /// The code, if the drive found one.
    pub fn found(&self) -> Option<&str> {
        self.valid.then_some(self.code.as_str())
    }
}

/// Bytes in either answer: a 4-byte header and a 20-byte data block.
const ANSWER: usize = 24;

impl Command for ReadSubChannel {
    type Output = SubChannelCode;
    const NAME: &'static str = "READ SUB-CHANNEL";

    fn cdb(&self) -> Vec<u8> {
        // MMC-3 table 225: opcode, MSF (byte 1 bit 1), SUBQ (byte 2 bit 6),
        // the format, reserved (2), the track number, allocation length
        // (2), control.
        vec![
            0x42,
            0,
            0x40,
            self.format as u8,
            0,
            0,
            self.track,
            0,
            ANSWER as u8,
            0,
        ]
    }

    fn data_len(&self) -> usize {
        ANSWER
    }

    fn parse(&self, data: &[u8]) -> Result<SubChannelCode, Error> {
        // The header (table 226): reserved, audio status, data length (2).
        // The MCN's block (table 230): the format code, reserved (3), MCVAL
        // (byte 8 bit 7), the MCN (9-21), zero, AFRAME. The ISRC's (table
        // 231): the format code, ADR and control, the track, reserved,
        // TCVAL (byte 8 bit 7), the ISRC (9-20), zero, AFRAME, reserved.
        let data = at_least(Self::NAME, data, ANSWER)?;
        if data[4] != self.format as u8 {
            return Err(Error::Malformed {
                command: Self::NAME,
                why: format!(
                    "it answers format {:#04x}, not {:#04x}",
                    data[4], self.format as u8
                ),
            });
        }
        let (field, digits) = match self.format {
            SubChannelFormat::Mcn => (&data[9..22], true),
            SubChannelFormat::Isrc => (&data[9..21], false),
        };
        let code = field
            .iter()
            .map(|&byte| match byte {
                0..=9 if digits => char::from(b'0' + byte),
                0x21..=0x7e => char::from(byte),
                _ => '?',
            })
            .collect();
        Ok(SubChannelCode {
            valid: data[8] & 0x80 != 0,
            code,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(format: u8, valid: bool, code: &[u8]) -> Vec<u8> {
        let mut answer = vec![
            0,
            0x15,
            0,
            20,
            format,
            0,
            0,
            0,
            if valid { 0x80 } else { 0 },
        ];
        answer.extend_from_slice(code);
        answer.resize(ANSWER, 0);
        answer
    }

    #[test]
    fn the_mcn_is_read() {
        let read = ReadSubChannel::mcn();
        assert_eq!(read.cdb(), [0x42, 0, 0x40, 2, 0, 0, 0, 0, 24, 0]);
        let code = read.parse(&answer(2, true, b"0123456789012")).unwrap();
        assert_eq!(code.found(), Some("0123456789012"));
        // Digits as values, not ASCII.
        let values: Vec<u8> = (0..13).map(|digit| digit % 10).collect();
        let code = read.parse(&answer(2, true, &values)).unwrap();
        assert_eq!(code.found(), Some("0123456789012"));
        let missing = read.parse(&answer(2, false, &[0; 13])).unwrap();
        assert_eq!(missing.found(), None);
    }

    #[test]
    fn an_isrc_is_read() {
        let read = ReadSubChannel::isrc(7);
        assert_eq!(read.cdb(), [0x42, 0, 0x40, 3, 0, 0, 7, 0, 24, 0]);
        let code = read.parse(&answer(3, true, b"ZZX990000001")).unwrap();
        assert_eq!(code.found(), Some("ZZX990000001"));
        // An ISRC's zeros aren't digits.
        let empty = read.parse(&answer(3, true, &[0; 12])).unwrap();
        assert_eq!(empty.found(), Some("????????????"));
        assert!(matches!(
            read.parse(&answer(2, true, b"0123456789012")),
            Err(Error::Malformed { .. })
        ));
    }
}
