//! MODE SENSE (10) (5Ah) of the CD/DVD capabilities and mechanical status
//! page (2Ah): what the drive says it can do with audio. SPC-3 6.10 for the
//! command and its header, MMC-3 table 361 for the page (MMC-5 keeps it,
//! with the speed fields obsolete).

use super::{Command, at_least, be16};
use crate::Error;

/// The CD/DVD capabilities and mechanical status page.
pub const CAPABILITIES_PAGE: u8 = 0x2a;

/// MODE SENSE (10) of the capabilities page, its current values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModeSenseCapabilities;

/// What the capabilities page says. A field past the end of the page the
/// drive returned is `false` or `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapabilitiesPage {
    /// Byte 5 bit 0: it reads audio with READ CD.
    pub cd_da_commands: bool,
    /// Byte 5 bit 1: an audio stream it reads can be resumed from where it
    /// stopped without losing or repeating samples, so it needs no jitter
    /// correction (ADR 0019).
    pub accurate_stream: bool,
    /// Byte 5 bit 2: it returns the R-W subchannel.
    pub rw_supported: bool,
    /// Byte 5 bit 3: it returns R-W deinterleaved and corrected.
    pub rw_deinterleaved: bool,
    /// Byte 5 bit 4: it returns C2 error pointers.
    pub c2_pointers: bool,
    /// Byte 5 bit 5: it returns ISRCs (READ SUB-CHANNEL format 03h).
    pub isrc: bool,
    /// Byte 5 bit 6: it returns the MCN (format 02h).
    pub upc: bool,
    /// Byte 6 bit 0: it can lock the disc in.
    pub lock: bool,
    /// Byte 6 bit 3: it can eject the disc.
    pub eject: bool,
    /// Byte 6 bits 7-5: 000b caddy, 001b tray, 010b pop-up, 100b and 101b
    /// changers.
    pub loading_mechanism: u8,
    /// Bytes 8-9, obsolete since MMC-3: the fastest it reads, in kB/s.
    pub max_read_kbs: Option<u16>,
    /// Bytes 12-13: its buffer, in KiB. **Not** the audio cache, which
    /// nothing reports: don't use it as that.
    pub buffer_kib: Option<u16>,
    /// Bytes 14-15, obsolete since MMC-3: the speed it reads at now, in
    /// kB/s.
    pub current_read_kbs: Option<u16>,
}

impl Command for ModeSenseCapabilities {
    type Output = CapabilitiesPage;
    const NAME: &'static str = "MODE SENSE (10) capabilities page";

    fn cdb(&self) -> Vec<u8> {
        // SPC-3 table 98: opcode, DBD (no block descriptors), page control
        // (00b, current) and code, subpage, reserved (3), allocation
        // length (2), control.
        let length = self.data_len() as u16;
        let [high, low] = length.to_be_bytes();
        vec![0x5a, 0x08, CAPABILITIES_PAGE, 0, 0, 0, 0, high, low, 0]
    }

    fn data_len(&self) -> usize {
        // The header and a page of MMC-5's length with a few write speed
        // descriptors; only the first 16 bytes of the page are read.
        252
    }

    fn parse(&self, data: &[u8]) -> Result<CapabilitiesPage, Error> {
        // SPC-3 table 241: the mode parameter header (10): mode data length
        // (2), medium type, device-specific, reserved (2), block descriptor
        // length (2). The page follows any block descriptors.
        let data = at_least(Self::NAME, data, 8)?;
        let descriptors = usize::from(be16(data, 6).expect("8 bytes"));
        let start = 8 + descriptors;
        let page = at_least(Self::NAME, data, start + 2)?;
        let page = &page[start..];
        if page[0] & 0x3f != CAPABILITIES_PAGE {
            return Err(Error::Malformed {
                command: Self::NAME,
                why: format!("it is page {:#04x}, not 2Ah", page[0] & 0x3f),
            });
        }
        // Byte 1 is the page's length after itself; what is past it, or
        // past what came back, isn't the page's.
        let page = &page[..(2 + usize::from(page[1])).min(page.len())];
        let byte = |at: usize| page.get(at).copied().unwrap_or(0);
        let bit = |at: usize, bit: u8| byte(at) & (1 << bit) != 0;
        let speed = |at: usize| be16(page, at).filter(|&value| value != 0);
        Ok(CapabilitiesPage {
            cd_da_commands: bit(5, 0),
            accurate_stream: bit(5, 1),
            rw_supported: bit(5, 2),
            rw_deinterleaved: bit(5, 3),
            c2_pointers: bit(5, 4),
            isrc: bit(5, 5),
            upc: bit(5, 6),
            lock: bit(6, 0),
            eject: bit(6, 3),
            loading_mechanism: byte(6) >> 5,
            max_read_kbs: speed(8),
            buffer_kib: speed(12),
            current_read_kbs: speed(14),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A MODE SENSE (10) answer with the capabilities page, laid out as
    /// MMC-3 table 361 has it, with `descriptors` bytes of block
    /// descriptors before it.
    fn answer(page5: u8, max: u16, buffer: u16, current: u16, descriptors: u8) -> Vec<u8> {
        let mut page = vec![0u8; 28];
        page[0] = 0x2a;
        page[1] = 26;
        page[2] = 0x3f;
        page[4] = 0x71;
        page[5] = page5;
        page[6] = 0x29; // tray, eject, lock
        page[8..10].copy_from_slice(&max.to_be_bytes());
        page[12..14].copy_from_slice(&buffer.to_be_bytes());
        page[14..16].copy_from_slice(&current.to_be_bytes());
        let mut answer = vec![0u8; 8];
        let length = (6 + usize::from(descriptors) + page.len()) as u16;
        answer[0..2].copy_from_slice(&length.to_be_bytes());
        answer[7] = descriptors;
        answer.extend(std::iter::repeat_n(0xee, usize::from(descriptors)));
        answer.extend(page);
        answer
    }

    #[test]
    fn the_capabilities_page_is_read() {
        let page = ModeSenseCapabilities
            .parse(&answer(0x13, 7056, 2048, 1764, 0))
            .unwrap();
        assert_eq!(
            page,
            CapabilitiesPage {
                cd_da_commands: true,
                accurate_stream: true,
                rw_supported: false,
                rw_deinterleaved: false,
                c2_pointers: true,
                isrc: false,
                upc: false,
                lock: true,
                eject: true,
                loading_mechanism: 1,
                max_read_kbs: Some(7056),
                buffer_kib: Some(2048),
                current_read_kbs: Some(1764),
            }
        );
        assert_eq!(
            ModeSenseCapabilities.cdb(),
            [0x5a, 0x08, 0x2a, 0, 0, 0, 0, 0, 252, 0]
        );
    }

    #[test]
    fn block_descriptors_are_skipped_and_zero_speeds_are_unknown() {
        let page = ModeSenseCapabilities
            .parse(&answer(0x61, 0, 0, 0, 8))
            .unwrap();
        assert!(page.cd_da_commands && page.isrc && page.upc);
        assert!(!page.accurate_stream && !page.c2_pointers);
        assert_eq!((page.max_read_kbs, page.current_read_kbs), (None, None));
        assert_eq!(page.buffer_kib, None);
    }

    #[test]
    fn a_short_page_leaves_its_later_fields_unknown() {
        let mut short = answer(0x03, 7056, 2048, 1764, 0);
        short[9] = 10; // the page is 12 bytes
        let page = ModeSenseCapabilities.parse(&short).unwrap();
        assert!(page.accurate_stream);
        assert_eq!(page.max_read_kbs, Some(7056));
        assert_eq!((page.buffer_kib, page.current_read_kbs), (None, None));
    }

    #[test]
    fn another_page_is_refused() {
        let mut other = answer(0, 0, 0, 0, 0);
        other[8] = 0x01;
        assert!(matches!(
            ModeSenseCapabilities.parse(&other),
            Err(Error::Malformed { .. })
        ));
        assert!(matches!(
            ModeSenseCapabilities.parse(&[0; 4]),
            Err(Error::Short { .. })
        ));
    }
}
