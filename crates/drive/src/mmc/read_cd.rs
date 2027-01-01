//! READ CD (BEh) of audio sectors, with C2 error pointers and the
//! subchannel when asked; and READ (12) (A8h) with FUA and no sectors, which
//! empties some drives' caches. MMC-3 6.19 (tables 200 to 207) for READ CD,
//! MMC-5 6.17 for READ (12).

use std::time::Duration;

use super::{Command, READ_TIMEOUT};
use crate::Error;

/// Bytes of audio in a sector: 588 stereo samples of 16 bits a channel.
pub const SECTOR_BYTES: usize = 2352;
/// Bytes of C2 error pointers in a sector, a bit for each audio byte.
pub const C2_BYTES: usize = SECTOR_BYTES / 8;
/// Bytes of raw P-W subchannel in a sector.
pub const RAW_SUBCHANNEL_BYTES: usize = 96;
/// Bytes of formatted Q in a sector.
pub const Q_BYTES: usize = 16;

/// Which subchannel READ CD returns with each sector (byte 10, bits 2-0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SubchannelSelection {
    #[default]
    None,
    /// The raw P-W subchannel, 96 bytes interleaved, each holding a bit of
    /// each channel: 001b.
    Raw,
    /// The Q subchannel formatted by the drive, 16 bytes: 010b. Some drives
    /// make up positions in place of the MCN and ISRC frames, so the raw
    /// form is the one to decode Q from.
    Q,
}

impl SubchannelSelection {
    pub fn bytes(self) -> usize {
        match self {
            Self::None => 0,
            Self::Raw => RAW_SUBCHANNEL_BYTES,
            Self::Q => Q_BYTES,
        }
    }

    fn code(self) -> u8 {
        match self {
            Self::None => 0b000,
            Self::Raw => 0b001,
            Self::Q => 0b010,
        }
    }
}

/// The sector type READ CD expects (byte 1, bits 4-2): a sector of another
/// type fails with ILLEGAL REQUEST, ASC 64h, illegal mode for this track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SectorType {
    /// CD-DA: 001b.
    #[default]
    CdDa,
    /// Any type: 000b. The user data of a sector the drive takes for data
    /// is shorter than [`SECTOR_BYTES`], so its answer is
    /// [`Error::Short`]: an answer that parses is CD-DA (#952).
    Any,
}

impl SectorType {
    fn code(self) -> u8 {
        match self {
            Self::CdDa => 0b001,
            Self::Any => 0b000,
        }
    }
}

/// Where a drive puts the C2 pointers and the subchannel in a sector it
/// returns with both. MMC has audio, C2, then subchannel; many LG, ASUS and
/// MediaTek drives return the subchannel before the C2 (#813 detects it).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SubchannelOrder {
    /// Audio, C2, subchannel: as MMC has it.
    #[default]
    C2First,
    /// Audio, subchannel, C2.
    SubchannelFirst,
}

/// READ CD of audio sectors (expected sector type CD-DA), returning their
/// user data, and their C2 pointers and subchannel when asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReadCd {
    /// The first sector, as an LBA. Below 0 is the lead-in, which only some
    /// drives read (#821).
    pub start: i32,
    /// Sectors to read: within the drive's transfer limit
    /// ([`Transport::max_transfer`](crate::Transport::max_transfer)), at
    /// [`ReadCd::sector_bytes`] each.
    pub count: u32,
    /// Ask for the 294-byte C2 pointers (error field 01b). The 296-byte form
    /// adds a block error byte whose place drives disagree on, so it isn't
    /// used.
    pub c2: bool,
    pub subchannel: SubchannelSelection,
    /// How to split the answer when it has both C2 and subchannel: the
    /// caller says, since drives differ.
    pub order: SubchannelOrder,
    /// CD-DA, unless a drive refuses some audio sectors as CD-DA.
    pub sector_type: SectorType,
}

impl ReadCd {
    /// `count` sectors of audio alone from `start`.
    pub fn audio(start: i32, count: u32) -> Self {
        Self {
            start,
            count,
            c2: false,
            subchannel: SubchannelSelection::None,
            order: SubchannelOrder::C2First,
            sector_type: SectorType::CdDa,
        }
    }

    /// Bytes the drive returns for each sector.
    pub fn sector_bytes(&self) -> usize {
        SECTOR_BYTES + if self.c2 { C2_BYTES } else { 0 } + self.subchannel.bytes()
    }

    /// The most sectors a read of this shape can ask for within `limit`
    /// bytes, at least 1.
    pub fn sectors_within(&self, limit: usize) -> u32 {
        (limit / self.sector_bytes()).max(1) as u32
    }
}

/// What READ CD returned, split into its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CdData {
    /// [`SECTOR_BYTES`] for each sector, as the drive returned it.
    pub audio: Vec<u8>,
    /// [`C2_BYTES`] for each sector, when asked for: bit `7 - i % 8` of
    /// byte `i / 8` set says audio byte `i` may be wrong. A drive without C2
    /// returns zeros, so zeros prove nothing.
    pub c2: Option<Vec<u8>>,
    /// The subchannel asked for, its bytes for each sector.
    pub subchannel: Option<Vec<u8>>,
}

impl Command for ReadCd {
    type Output = CdData;
    const NAME: &'static str = "READ CD";

    fn cdb(&self) -> Vec<u8> {
        // MMC-3 table 200: opcode; the expected sector type in byte 1's bits
        // 4-2 (001b, CD-DA, or 000b, any); the starting LBA (2-5); the transfer length in
        // sectors (6-8); the main channel selection (9): user data (bit 4)
        // and the error field (bits 2-1, 01b for the C2 pointers); the
        // subchannel selection (10, bits 2-0); control.
        let [_, high, middle, low] = self.count.to_be_bytes();
        let start = self.start.to_be_bytes();
        let main = 0x10 | if self.c2 { 0b01 << 1 } else { 0 };
        vec![
            0xbe,
            self.sector_type.code() << 2,
            start[0],
            start[1],
            start[2],
            start[3],
            high,
            middle,
            low,
            main,
            self.subchannel.code(),
            0,
        ]
    }

    fn data_len(&self) -> usize {
        self.count as usize * self.sector_bytes()
    }

    fn timeout(&self) -> Duration {
        READ_TIMEOUT
    }

    fn parse(&self, data: &[u8]) -> Result<CdData, Error> {
        let size = self.sector_bytes();
        let needed = self.data_len();
        if data.len() < needed {
            return Err(Error::Short {
                command: Self::NAME,
                needed,
                got: data.len(),
            });
        }
        let count = self.count as usize;
        let sub = self.subchannel.bytes();
        let mut audio = Vec::with_capacity(count * SECTOR_BYTES);
        let mut c2 = self.c2.then(|| Vec::with_capacity(count * C2_BYTES));
        let mut subchannel = (sub > 0).then(|| Vec::with_capacity(count * sub));
        let (c2_at, sub_at) = match self.order {
            SubchannelOrder::C2First => (
                SECTOR_BYTES,
                SECTOR_BYTES + c2.as_ref().map_or(0, |_| C2_BYTES),
            ),
            SubchannelOrder::SubchannelFirst => (SECTOR_BYTES + sub, SECTOR_BYTES),
        };
        for sector in data[..needed].chunks_exact(size) {
            audio.extend_from_slice(&sector[..SECTOR_BYTES]);
            if let Some(c2) = &mut c2 {
                c2.extend_from_slice(&sector[c2_at..c2_at + C2_BYTES]);
            }
            if let Some(subchannel) = &mut subchannel {
                subchannel.extend_from_slice(&sector[sub_at..sub_at + sub]);
            }
        }
        Ok(CdData {
            audio,
            c2,
            subchannel,
        })
    }
}

/// READ (12) with FUA set and a transfer length of 0: it reads nothing, but
/// tells the drive to take what it would read from the disc, not its cache.
/// Some drives (some Plextors) then drop the audio they have cached; most
/// ignore it, so only timing says whether it worked (#812).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlushCache {
    /// The LBA it names.
    pub lba: i32,
}

impl Command for FlushCache {
    type Output = ();
    const NAME: &'static str = "READ (12) with FUA";

    fn cdb(&self) -> Vec<u8> {
        // MMC-5 table 400: opcode, FUA (byte 1 bit 3), the LBA (2-5), the
        // transfer length (6-9), streaming (byte 10 bit 7), control.
        let lba = self.lba.to_be_bytes();
        vec![0xa8, 0x08, lba[0], lba[1], lba[2], lba[3], 0, 0, 0, 0, 0, 0]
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

    /// `count` sectors laid out in `order`: audio bytes `a`, C2 bytes `c`,
    /// subchannel bytes `s`, numbered by sector.
    fn sectors(count: u8, c2: bool, sub: usize, order: SubchannelOrder) -> Vec<u8> {
        let mut data = Vec::new();
        for sector in 0..count {
            data.extend(std::iter::repeat_n(b'a' + sector, SECTOR_BYTES));
            let c2_part = if c2 {
                vec![b'c' + sector; C2_BYTES]
            } else {
                Vec::new()
            };
            let sub_part = vec![b's' + sector; sub];
            match order {
                SubchannelOrder::C2First => {
                    data.extend(c2_part);
                    data.extend(sub_part);
                }
                SubchannelOrder::SubchannelFirst => {
                    data.extend(sub_part);
                    data.extend(c2_part);
                }
            }
        }
        data
    }

    #[test]
    fn read_cd_s_cdb_asks_for_audio_c2_and_subchannel() {
        assert_eq!(
            ReadCd::audio(0x0102_0304, 0x05_0607).cdb(),
            [0xbe, 0x04, 1, 2, 3, 4, 5, 6, 7, 0x10, 0, 0]
        );
        let read = ReadCd {
            c2: true,
            subchannel: SubchannelSelection::Raw,
            ..ReadCd::audio(-150, 2)
        };
        assert_eq!(
            read.cdb(),
            [0xbe, 0x04, 0xff, 0xff, 0xff, 0x6a, 0, 0, 2, 0x12, 0x01, 0]
        );
        assert_eq!(read.sector_bytes(), 2352 + 294 + 96);
        assert_eq!(read.data_len(), 2 * 2742);
        let q = ReadCd {
            subchannel: SubchannelSelection::Q,
            ..ReadCd::audio(0, 1)
        };
        assert_eq!(q.cdb()[10], 0x02);
        assert_eq!(q.sector_bytes(), 2368);
        let any = ReadCd {
            sector_type: SectorType::Any,
            ..ReadCd::audio(0, 1)
        };
        assert_eq!(any.cdb()[1], 0x00);
        assert_eq!(ReadCd::audio(0, 1).sectors_within(65_536), 27);
        assert_eq!(read.sectors_within(1000), 1);
    }

    #[test]
    fn an_answer_is_split_as_the_caller_says() {
        for order in [SubchannelOrder::C2First, SubchannelOrder::SubchannelFirst] {
            let read = ReadCd {
                c2: true,
                subchannel: SubchannelSelection::Raw,
                order,
                ..ReadCd::audio(0, 3)
            };
            let data = read.parse(&sectors(3, true, 96, order)).unwrap();
            assert_eq!(data.audio.len(), 3 * SECTOR_BYTES);
            assert_eq!(data.audio[SECTOR_BYTES], b'b');
            let c2 = data.c2.unwrap();
            assert_eq!(c2.len(), 3 * C2_BYTES);
            assert!(c2[..C2_BYTES].iter().all(|&byte| byte == b'c'));
            assert!(c2[2 * C2_BYTES..].iter().all(|&byte| byte == b'e'));
            let sub = data.subchannel.unwrap();
            assert_eq!(sub.len(), 3 * 96);
            assert!(sub[96..192].iter().all(|&byte| byte == b't'));
        }
    }

    #[test]
    fn audio_alone_and_short_answers() {
        let read = ReadCd::audio(0, 2);
        let data = read
            .parse(&sectors(2, false, 0, SubchannelOrder::C2First))
            .unwrap();
        assert_eq!((data.c2, data.subchannel), (None, None));
        let q = ReadCd {
            subchannel: SubchannelSelection::Q,
            ..ReadCd::audio(0, 2)
        };
        let data = q
            .parse(&sectors(2, false, 16, SubchannelOrder::C2First))
            .unwrap();
        assert_eq!(data.subchannel.unwrap()[16], b't');
        assert!(matches!(
            read.parse(&[0; SECTOR_BYTES]),
            Err(Error::Short {
                needed: 4704,
                got: 2352,
                ..
            })
        ));
    }

    #[test]
    fn the_flush_is_read_12_with_fua_and_no_sectors() {
        assert_eq!(
            FlushCache { lba: 0x0001_e240 }.cdb(),
            [0xa8, 0x08, 0, 1, 0xe2, 0x40, 0, 0, 0, 0, 0, 0]
        );
        assert_eq!(FlushCache { lba: 0 }.data_len(), 0);
    }
}
