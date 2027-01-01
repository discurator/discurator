//! READ TOC/PMA/ATIP (43h): the table of contents (format 0), the sessions
//! (format 1), the full TOC from the lead-in's Q (format 2), and the raw
//! CD-TEXT packs (format 5). MMC-3 6.26 (tables 236 to 246), and MMC-5 6.33.
//!
//! The answer starts with its data length, so [`Drive`](crate::Drive) reads
//! its header first and then asks for exactly that much.

use super::{Command, at_least, be16, be32};
use crate::Error;

/// The track number the TOC gives the lead-out.
pub const LEAD_OUT: u8 = 0xaa;

/// Bytes in a CD-TEXT pack.
pub const CD_TEXT_PACK_BYTES: usize = 18;

/// What READ TOC is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TocFormat {
    /// The TOC: each track's start, and the lead-out's.
    Toc = 0,
    /// The first and last sessions, and where the last one starts.
    Sessions = 1,
    /// Every Q entry of the lead-ins: the full TOC.
    FullToc = 2,
    /// The CD-TEXT packs from the lead-in.
    CdText = 5,
}

/// READ TOC/PMA/ATIP, with an allocation length. Its answer is the raw
/// bytes, as long as its data length says (or as long as came back); the
/// types' own `parse` read them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadToc {
    pub format: TocFormat,
    /// Addresses as minutes, seconds and frames rather than LBAs: format 0
    /// and 1 only; format 2 always gives MSF.
    pub msf: bool,
    /// The first track (format 0) or session (format 2) to give.
    pub number: u8,
    pub allocation: u16,
}

impl ReadToc {
    pub fn new(format: TocFormat, allocation: u16) -> Self {
        Self {
            format,
            // Format 2's addresses are MSF; MMC asks for the bit set.
            msf: format == TocFormat::FullToc,
            number: match format {
                TocFormat::FullToc => 1,
                _ => 0,
            },
            allocation,
        }
    }
}

impl Command for ReadToc {
    type Output = Vec<u8>;
    const NAME: &'static str = "READ TOC/PMA/ATIP";

    fn cdb(&self) -> Vec<u8> {
        // MMC-3 table 233: opcode, MSF (byte 1 bit 1), format (byte 2 bits
        // 3-0), reserved (3), track or session number, allocation length
        // (2), control.
        let [high, low] = self.allocation.to_be_bytes();
        vec![
            0x43,
            if self.msf { 0x02 } else { 0 },
            self.format as u8,
            0,
            0,
            0,
            self.number,
            high,
            low,
            0,
        ]
    }

    fn data_len(&self) -> usize {
        usize::from(self.allocation)
    }

    fn parse(&self, data: &[u8]) -> Result<Vec<u8>, Error> {
        let data = at_least(Self::NAME, data, 4)?;
        let length = usize::from(be16(data, 0).expect("4 bytes")) + 2;
        Ok(data[..length.min(data.len())].to_vec())
    }
}

/// The TOC/PMA/ATIP answer's data length, from its first two bytes: how
/// many bytes the whole answer is.
pub fn answer_length(header: &[u8]) -> Option<usize> {
    be16(header, 0).map(|length| usize::from(length) + 2)
}

/// A track's control bits, from the low nibble of the TOC's ADR/CONTROL
/// byte (ECMA-130 22.3.2.2, MMC-3 table 237).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Control(pub u8);

impl Control {
    /// A data track, not audio.
    pub fn data(self) -> bool {
        self.0 & 0x04 != 0
    }

    /// Audio mastered with pre-emphasis (on a data track the bit means
    /// something else).
    pub fn pre_emphasis(self) -> bool {
        !self.data() && self.0 & 0x01 != 0
    }

    /// Digital copying is permitted.
    pub fn copy_permitted(self) -> bool {
        self.0 & 0x02 != 0
    }

    /// Four-channel audio.
    pub fn four_channel(self) -> bool {
        !self.data() && self.0 & 0x08 != 0
    }
}

/// One entry of the TOC (format 0).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TocEntry {
    /// 1 to 99, or [`LEAD_OUT`].
    pub number: u8,
    pub adr: u8,
    pub control: Control,
    /// Its start, as an LBA: sector 0 is MSF 00:02:00.
    pub start: i32,
}

/// The TOC (format 0, with LBAs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toc {
    pub first_track: u8,
    pub last_track: u8,
    /// Every entry, in order; the lead-out's last.
    pub entries: Vec<TocEntry>,
}

impl Toc {
    /// MMC-3 table 236: data length (2), first and last track numbers, then
    /// 8 bytes a track: reserved, ADR and CONTROL, track number, reserved,
    /// and the start address (4).
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        const NAME: &str = "READ TOC (format 0)";
        let data = at_least(NAME, data, 4)?;
        let end = answer_length(data).expect("4 bytes").min(data.len());
        let entries = data[4..end]
            .as_chunks::<8>()
            .0
            .iter()
            .map(|entry| TocEntry {
                number: entry[2],
                adr: entry[1] >> 4,
                control: Control(entry[1] & 0x0f),
                start: be32(entry, 4).expect("8 bytes") as i32,
            })
            .collect();
        Ok(Self {
            first_track: data[2],
            last_track: data[3],
            entries,
        })
    }

    /// The tracks' entries, without the lead-out's.
    pub fn tracks(&self) -> impl Iterator<Item = &TocEntry> {
        self.entries.iter().filter(|entry| entry.number != LEAD_OUT)
    }

    /// Where the lead-out starts.
    pub fn lead_out(&self) -> Option<i32> {
        self.entries
            .iter()
            .find(|entry| entry.number == LEAD_OUT)
            .map(|entry| entry.start)
    }
}

/// The sessions (format 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionInfo {
    pub first_session: u8,
    pub last_session: u8,
    /// The first track in the last session.
    pub last_session_first_track: u8,
    pub last_session_control: Control,
    /// Where that track starts, as an LBA.
    pub last_session_start: i32,
}

impl SessionInfo {
    /// MMC-3 table 238: data length (2), first and last complete session
    /// numbers, then one descriptor of 8 bytes: reserved, ADR and CONTROL,
    /// the first track number in the last session, reserved, and its start
    /// address (4).
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let data = at_least("READ TOC (format 1)", data, 12)?;
        Ok(Self {
            first_session: data[2],
            last_session: data[3],
            last_session_first_track: data[6],
            last_session_control: Control(data[5] & 0x0f),
            last_session_start: be32(data, 8).expect("12 bytes") as i32,
        })
    }
}

/// One entry of the full TOC (format 2): a Q frame of a lead-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullTocEntry {
    pub session: u8,
    pub adr: u8,
    pub control: Control,
    pub tno: u8,
    /// A track number, or A0h (the first track, in PMIN), A1h (the last
    /// track), A2h (the lead-out, at PMIN:PSEC:PFRAME), B0h (the next
    /// session's program area), C0h and others.
    pub point: u8,
    pub min: u8,
    pub sec: u8,
    pub frame: u8,
    pub zero: u8,
    pub pmin: u8,
    pub psec: u8,
    pub pframe: u8,
}

impl FullTocEntry {
    /// PMIN:PSEC:PFRAME as an LBA, for the points that are addresses.
    pub fn p_lba(&self) -> i32 {
        msf_to_lba(self.pmin, self.psec, self.pframe)
    }
}

/// An MSF address (in binary, as READ TOC gives it) as an LBA: 00:02:00 is
/// LBA 0.
pub fn msf_to_lba(minutes: u8, seconds: u8, frames: u8) -> i32 {
    (i32::from(minutes) * 60 + i32::from(seconds)) * 75 + i32::from(frames) - 150
}

/// The full TOC (format 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FullToc {
    pub first_session: u8,
    pub last_session: u8,
    pub entries: Vec<FullTocEntry>,
}

impl FullToc {
    /// MMC-3 table 240: data length (2), first and last complete session
    /// numbers, then 11 bytes an entry: session, ADR and CONTROL, TNO,
    /// POINT, MIN, SEC, FRAME, ZERO, PMIN, PSEC, PFRAME.
    pub fn parse(data: &[u8]) -> Result<Self, Error> {
        let data = at_least("READ TOC (format 2)", data, 4)?;
        let end = answer_length(data).expect("4 bytes").min(data.len());
        let entries = data[4..end]
            .as_chunks::<11>()
            .0
            .iter()
            .map(|entry| FullTocEntry {
                session: entry[0],
                adr: entry[1] >> 4,
                control: Control(entry[1] & 0x0f),
                tno: entry[2],
                point: entry[3],
                min: entry[4],
                sec: entry[5],
                frame: entry[6],
                zero: entry[7],
                pmin: entry[8],
                psec: entry[9],
                pframe: entry[10],
            })
            .collect();
        Ok(Self {
            first_session: data[2],
            last_session: data[3],
            entries,
        })
    }
}

/// A raw CD-TEXT pack (format 5): pack type, track number, sequence
/// number, block and character position, 12 bytes of text, and a CRC-16.
/// Reading them is #819's.
pub type CdTextPack = [u8; CD_TEXT_PACK_BYTES];

/// The CD-TEXT packs of a format 5 answer (MMC-3 table 246: data length
/// (2), reserved (2), then the packs). A disc without CD-TEXT has none.
pub fn cd_text_packs(data: &[u8]) -> Result<Vec<CdTextPack>, Error> {
    let data = at_least("READ TOC (format 5)", data, 4)?;
    let end = answer_length(data).expect("4 bytes").min(data.len());
    Ok(data[4..end].as_chunks::<CD_TEXT_PACK_BYTES>().0.to_vec())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A format 0 answer for these (number, control, start) entries.
    pub fn toc_answer(first: u8, last: u8, entries: &[(u8, u8, i32)]) -> Vec<u8> {
        let mut answer = vec![0, 0, first, last];
        for &(number, control, start) in entries {
            answer.extend_from_slice(&[0, 0x10 | control, number, 0]);
            answer.extend_from_slice(&start.to_be_bytes());
        }
        let length = (answer.len() - 2) as u16;
        answer[0..2].copy_from_slice(&length.to_be_bytes());
        answer
    }

    #[test]
    fn the_toc_is_read() {
        let answer = toc_answer(
            1,
            3,
            &[(1, 0, 0), (2, 1, 11_413), (3, 4, 45_713), (0xaa, 4, 55_220)],
        );
        let toc = Toc::parse(&answer).unwrap();
        assert_eq!((toc.first_track, toc.last_track), (1, 3));
        assert_eq!(toc.tracks().count(), 3);
        assert_eq!(toc.lead_out(), Some(55_220));
        assert_eq!(
            toc.entries[1],
            TocEntry {
                number: 2,
                adr: 1,
                control: Control(1),
                start: 11_413
            }
        );
        assert!(toc.entries[1].control.pre_emphasis());
        assert!(toc.entries[2].control.data());
        assert!(!toc.entries[2].control.pre_emphasis());
        // Bytes past the data length aren't the TOC's.
        let mut longer = answer.clone();
        longer.extend_from_slice(&[0xff; 8]);
        assert_eq!(Toc::parse(&longer).unwrap(), toc);
    }

    #[test]
    fn read_toc_s_cdb_names_the_format() {
        assert_eq!(
            ReadToc::new(TocFormat::Toc, 4).cdb(),
            [0x43, 0, 0, 0, 0, 0, 0, 0, 4, 0]
        );
        assert_eq!(
            ReadToc::new(TocFormat::FullToc, 0x0322).cdb(),
            [0x43, 0x02, 2, 0, 0, 0, 1, 0x03, 0x22, 0]
        );
        assert_eq!(ReadToc::new(TocFormat::CdText, 4).cdb()[2], 5);
        // The answer is cut to its data length.
        let read = ReadToc::new(TocFormat::Toc, 16);
        assert_eq!(read.parse(&[0, 2, 1, 1, 9, 9]).unwrap(), [0, 2, 1, 1]);
    }

    #[test]
    fn the_sessions_are_read() {
        // A CD-Extra: two sessions, the second starting with track 4.
        let mut answer = vec![0, 10, 1, 2, 0, 0x14, 4, 0];
        answer.extend_from_slice(&57_120i32.to_be_bytes());
        assert_eq!(
            SessionInfo::parse(&answer).unwrap(),
            SessionInfo {
                first_session: 1,
                last_session: 2,
                last_session_first_track: 4,
                last_session_control: Control(4),
                last_session_start: 57_120,
            }
        );
    }

    #[test]
    fn the_full_toc_is_read() {
        let mut answer = vec![0, 0, 1, 1];
        // Session 1: A0 (first track 1), A2 (lead-out at 12:15:40), track 1.
        answer.extend_from_slice(&[1, 0x10, 0, 0xa0, 0, 0, 0, 0, 1, 0x20, 0]);
        answer.extend_from_slice(&[1, 0x10, 0, 0xa2, 0, 0, 0, 0, 12, 15, 40]);
        answer.extend_from_slice(&[1, 0x10, 0, 0x01, 0, 0, 0, 0, 0, 2, 0]);
        let length = (answer.len() - 2) as u16;
        answer[0..2].copy_from_slice(&length.to_be_bytes());
        let full = FullToc::parse(&answer).unwrap();
        assert_eq!(full.entries.len(), 3);
        assert_eq!(full.entries[0].point, 0xa0);
        assert_eq!(full.entries[0].pmin, 1);
        assert_eq!(full.entries[1].p_lba(), (12 * 60 + 15) * 75 + 40 - 150);
        assert_eq!(full.entries[2].p_lba(), 0);
    }

    #[test]
    fn cd_text_packs_are_split() {
        let mut answer = vec![0, 0, 0, 0];
        for pack in 0..3u8 {
            answer.extend(std::iter::repeat_n(pack, CD_TEXT_PACK_BYTES));
        }
        let length = (answer.len() - 2) as u16;
        answer[0..2].copy_from_slice(&length.to_be_bytes());
        let packs = cd_text_packs(&answer).unwrap();
        assert_eq!(packs.len(), 3);
        assert_eq!(packs[2], [2; CD_TEXT_PACK_BYTES]);
        assert!(cd_text_packs(&[0, 2, 0, 0]).unwrap().is_empty());
    }
}
