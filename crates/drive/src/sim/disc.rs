//! The simulated drive's disc: tracks, audio, codes and CD-TEXT, built in
//! code, and the subchannel and CD-TEXT packs a pressed disc would carry.

pub use crate::cd_text::{CdText, CdTextFields};
use crate::{
    mmc::{CD_TEXT_PACK_BYTES, CdTextPack, SECTOR_BYTES},
    subcode::{self, Q, bcd, msf_bcd},
};

/// The sectors between a CD-Extra's audio session and its data track: the
/// first session's lead-out and the second's lead-in and pregap.
pub const SESSION_GAP: u32 = 11_400;

/// A made-up disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimDisc {
    /// The tracks, in order. Only the first or the last may be data; a last
    /// data track after audio is a CD-Extra's, in a second session.
    pub tracks: Vec<SimTrack>,
    /// Where the lead-out starts.
    pub lead_out: u32,
    /// The audio from sector 0, [`SECTOR_BYTES`] a sector: what isn't here
    /// is silence.
    pub audio: Vec<u8>,
    /// The audio of the sectors just before sector 0, ending there, for a
    /// drive that reads into the lead-in.
    pub lead_in_audio: Vec<u8>,
    /// The audio of the sectors from the lead-out on, for a drive that reads
    /// into it.
    pub lead_out_audio: Vec<u8>,
    /// The Media Catalog Number, 13 digits.
    pub mcn: Option<String>,
    pub cd_text: Option<CdText>,
}

/// A track of a [`SimDisc`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimTrack {
    pub number: u8,
    /// Its index 01.
    pub start: u32,
    /// Its index 00, where its pregap starts, before `start`.
    pub pregap: Option<u32>,
    pub data: bool,
    pub pre_emphasis: bool,
    /// 12 letters and digits.
    pub isrc: Option<String>,
}

impl SimTrack {
    pub fn audio(number: u8, start: u32) -> Self {
        Self {
            number,
            start,
            pregap: None,
            data: false,
            pre_emphasis: false,
            isrc: None,
        }
    }

    /// The control nibble of its Q frames and its TOC entry.
    pub fn control(&self) -> u8 {
        (if self.data { 0x04 } else { 0 }) | if self.pre_emphasis { 0x01 } else { 0 }
    }
}

impl SimDisc {
    /// An audio disc of tracks starting at `starts`, with this lead-out and
    /// audio, and nothing else.
    pub fn audio_disc(starts: &[u32], lead_out: u32, audio: Vec<u8>) -> Self {
        Self {
            tracks: starts
                .iter()
                .enumerate()
                .map(|(index, &start)| SimTrack::audio(index as u8 + 1, start))
                .collect(),
            lead_out,
            audio,
            lead_in_audio: Vec::new(),
            lead_out_audio: Vec::new(),
            mcn: None,
            cd_text: None,
        }
    }

    /// Made-up audio: `sectors` of noise from `seed`, the same each time.
    pub fn noise(sectors: u32, seed: u32) -> Vec<u8> {
        let mut state = seed.wrapping_mul(2_654_435_761).max(1);
        (0..sectors as usize * SECTOR_BYTES)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                (state >> 24) as u8
            })
            .collect()
    }

    /// The first sector of the second session's data track, on a CD-Extra.
    pub fn second_session(&self) -> Option<&SimTrack> {
        let last = self.tracks.last()?;
        (self.tracks.len() > 1 && last.data).then_some(last)
    }

    /// Where the first session's audio ends: the lead-out, or on a CD-Extra
    /// the session gap before its data track.
    pub fn audio_end(&self) -> u32 {
        match self.second_session() {
            Some(data) => data.start.saturating_sub(SESSION_GAP),
            None => self.lead_out,
        }
    }

    /// The track whose sectors (its pregap included) hold `lba`.
    pub fn track_at(&self, lba: i64) -> Option<&SimTrack> {
        self.tracks
            .iter()
            .rev()
            .find(|track| i64::from(track.pregap.unwrap_or(track.start)) <= lba)
    }

    /// `lba` can't be read as audio: a data track's, or in a CD-Extra's
    /// session gap.
    pub fn is_data(&self, lba: i64) -> bool {
        if self.second_session().is_some()
            && lba >= i64::from(self.audio_end())
            && lba < i64::from(self.lead_out)
        {
            return true;
        }
        (0..i64::from(self.lead_out)).contains(&lba) && self.track_at(lba).is_some_and(|t| t.data)
    }

    /// The audio of one sector, from the program area, the lead-in or the
    /// lead-out: silence where the disc has none.
    pub fn sector_audio(&self, lba: i64) -> [u8; SECTOR_BYTES] {
        let mut sector = [0u8; SECTOR_BYTES];
        let (source, at) = if lba < 0 {
            let before = self.lead_in_audio.len() as i64 / SECTOR_BYTES as i64;
            (&self.lead_in_audio, before + lba)
        } else if lba >= i64::from(self.lead_out) {
            (&self.lead_out_audio, lba - i64::from(self.lead_out))
        } else {
            (&self.audio, lba)
        };
        if at >= 0 {
            let start = at as usize * SECTOR_BYTES;
            if let Some(bytes) = source.get(start..) {
                let length = bytes.len().min(SECTOR_BYTES);
                sector[..length].copy_from_slice(&bytes[..length]);
            }
        }
        sector
    }

    /// The Q frame pressed at `lba`: an ADR 1 position, and about one in a
    /// hundred an MCN (at 50 past each hundred) or ISRC (at 25) frame.
    pub fn q(&self, lba: i64) -> Q {
        let mut q = [0u8; 12];
        let absolute = (lba + 150).max(0) as u32;
        let track = (0..i64::from(self.lead_out))
            .contains(&lba)
            .then(|| self.track_at(lba))
            .flatten();
        let in_index_1 = track.is_some_and(|track| lba >= i64::from(track.start));
        match (lba.rem_euclid(100), track) {
            (50, Some(track)) if self.mcn.is_some() => {
                q[0] = (track.control() << 4) | 0x02;
                let digits: Vec<u8> = self
                    .mcn
                    .as_deref()
                    .unwrap_or_default()
                    .bytes()
                    .map(|byte| byte.wrapping_sub(b'0') & 0x0f)
                    .chain(std::iter::repeat(0))
                    .take(14)
                    .collect();
                for (at, pair) in digits.chunks(2).enumerate() {
                    q[1 + at] = (pair[0] << 4) | pair[1];
                }
                q[9] = bcd((absolute % 75) as u8);
            }
            (25, Some(track)) if in_index_1 && track.isrc.is_some() => {
                q[0] = (track.control() << 4) | 0x03;
                encode_isrc(track.isrc.as_deref().unwrap_or_default(), &mut q);
                q[9] = bcd((absolute % 75) as u8);
            }
            (_, Some(track)) => {
                q[0] = (track.control() << 4) | 0x01;
                q[1] = bcd(track.number);
                let (index, relative) = if in_index_1 {
                    (1, lba - i64::from(track.start))
                } else {
                    (0, i64::from(track.start) - lba)
                };
                q[2] = bcd(index);
                q[3..6].copy_from_slice(&msf_bcd(relative as u32));
                q[7..10].copy_from_slice(&msf_bcd(absolute));
            }
            (_, None) if lba >= i64::from(self.lead_out) => {
                // The lead-out: track AAh, index 01, counting from its start.
                q[0] = 0x01;
                q[1] = 0xaa;
                q[2] = 0x01;
                q[3..6].copy_from_slice(&msf_bcd((lba - i64::from(self.lead_out)) as u32));
                q[7..10].copy_from_slice(&msf_bcd(absolute));
            }
            (_, None) => {
                // The lead-in (or before the first track): track 00. Its
                // TOC entries aren't modelled, only that the frame is good.
                q[0] = 0x01;
                q[3..6].copy_from_slice(&msf_bcd((-lba).max(0) as u32));
            }
        }
        subcode::seal(&mut q);
        q
    }

    /// The sector is in a pause, where the P subchannel is set: a pregap.
    pub fn p(&self, lba: i64) -> bool {
        self.track_at(lba)
            .is_some_and(|track| lba < i64::from(track.start))
    }

    /// The CD-TEXT packs of the lead-in, block 0 in ISO 8859-1: the
    /// title, performer, songwriter and composer packs that have any text,
    /// then the three size information packs. None without CD-TEXT.
    pub fn cd_text_packs(&self) -> Vec<CdTextPack> {
        let Some(text) = &self.cd_text else {
            return Vec::new();
        };
        let last_track = self
            .tracks
            .iter()
            .filter(|track| !track.data)
            .map(|track| track.number)
            .max()
            .unwrap_or(1);
        let first_track = self.tracks.first().map_or(1, |track| track.number);
        let mut packs: Vec<CdTextPack> = Vec::new();
        let mut counts = [0u8; 16];
        for pack_type in 0x80..=0x83u8 {
            // Every track has its string, empty where it has no text.
            let none = CdTextFields::default();
            let fields = std::iter::once((0u8, &text.album)).chain(
                (first_track..=last_track)
                    .map(|number| (number, text.tracks.get(&number).unwrap_or(&none))),
            );
            let strings: Vec<(u8, Vec<u8>)> = fields
                .map(|(number, fields)| {
                    let text = fields.field(pack_type).unwrap_or_default();
                    (number, latin1(text))
                })
                .collect();
            if strings.iter().all(|(_, text)| text.is_empty()) {
                continue;
            }
            // The strings one after another, each ended by a NUL, and for
            // each byte the track and the position in its string.
            let mut stream = Vec::new();
            for (number, text) in &strings {
                for (position, &byte) in text.iter().chain(std::iter::once(&0)).enumerate() {
                    stream.push((byte, *number, position));
                }
            }
            for chunk in stream.chunks(12) {
                let mut pack = [0u8; CD_TEXT_PACK_BYTES];
                pack[0] = pack_type;
                pack[1] = chunk[0].1;
                pack[2] = packs.len() as u8;
                pack[3] = chunk[0].2.min(15) as u8;
                for (at, &(byte, _, _)) in chunk.iter().enumerate() {
                    pack[4 + at] = byte;
                }
                seal_pack(&mut pack);
                packs.push(pack);
                counts[usize::from(pack_type - 0x80)] += 1;
            }
        }
        // Size information: the character code, the first and last tracks,
        // copyright flags, the packs of each type, the last sequence number
        // of each block, and each block's language.
        counts[0x0f] = 3;
        let mut size = [0u8; 36];
        size[0] = 0x00;
        size[1] = first_track;
        size[2] = last_track;
        size[4..20].copy_from_slice(&counts);
        size[20] = (packs.len() + 2) as u8;
        size[28] = 0x09;
        for (index, chunk) in size.chunks(12).enumerate() {
            let mut pack = [0u8; CD_TEXT_PACK_BYTES];
            pack[0] = 0x8f;
            pack[1] = index as u8;
            pack[2] = packs.len() as u8;
            pack[4..16].copy_from_slice(chunk);
            seal_pack(&mut pack);
            packs.push(pack);
        }
        packs
    }
}

/// A CD-TEXT pack's CRC, over its first 16 bytes, stored inverted.
fn seal_pack(pack: &mut CdTextPack) {
    let crc = !subcode::crc16(&pack[..16]);
    pack[16..18].copy_from_slice(&crc.to_be_bytes());
}

/// `text` in ISO 8859-1, with `?` for what it can't hold.
fn latin1(text: &str) -> Vec<u8> {
    text.chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .collect()
}

/// An ISRC in an ADR 3 frame: five 6-bit characters (digits 00h-09h,
/// letters 11h-2Ah), two zero bits, then seven BCD digits.
fn encode_isrc(isrc: &str, q: &mut Q) {
    let bytes: Vec<u8> = isrc
        .bytes()
        .chain(std::iter::repeat(b'0'))
        .take(12)
        .collect();
    let six = |byte: u8| match byte {
        b'0'..=b'9' => byte - b'0',
        b'A'..=b'Z' => byte - b'A' + 0x11,
        _ => 0,
    };
    let mut bits: u64 = 0;
    for &byte in &bytes[..5] {
        bits = (bits << 6) | u64::from(six(byte));
    }
    bits <<= 2;
    for &byte in &bytes[5..] {
        bits = (bits << 4) | u64::from(byte.wrapping_sub(b'0') & 0x0f);
    }
    bits <<= 4;
    // 30 + 2 + 28 + 4 = 64 bits: bytes 1 to 8.
    q[1..9].copy_from_slice(&bits.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::subcode::{absolute_sectors, crc_ok};

    fn disc() -> SimDisc {
        let mut disc = SimDisc::audio_disc(&[0, 1_000, 2_000], 3_000, Vec::new());
        disc.tracks[1].pregap = Some(850);
        disc.tracks[1].isrc = Some("ZZX990000001".to_owned());
        disc.tracks[2].pre_emphasis = true;
        disc.mcn = Some("0123456789012".to_owned());
        disc
    }

    #[test]
    fn position_frames_count_down_through_a_pregap() {
        let disc = disc();
        let q = disc.q(900);
        assert!(crc_ok(&q));
        assert_eq!(&q[..3], &[0x01, 0x02, 0x00]);
        assert_eq!(&q[3..6], &msf_bcd(100));
        assert_eq!(absolute_sectors(&q), Some(1_050));
        assert!(disc.p(900) && !disc.p(1_000));
        let q = disc.q(2_001);
        assert_eq!(&q[..3], &[0x11, 0x03, 0x01]);
        let lead_out = disc.q(3_002);
        assert_eq!(&lead_out[1..3], &[0xaa, 0x01]);
        assert!(crc_ok(&disc.q(-10)));
    }

    #[test]
    fn mcn_and_isrc_frames_come_about_once_a_hundred() {
        let disc = disc();
        let mcn = disc.q(1_150);
        assert_eq!(mcn[0] & 0x0f, 2);
        assert_eq!(&mcn[1..8], &[0x01, 0x23, 0x45, 0x67, 0x89, 0x01, 0x20]);
        assert!(crc_ok(&mcn));
        let isrc = disc.q(1_125);
        assert_eq!(isrc[0] & 0x0f, 3);
        assert!(crc_ok(&isrc));
        // Z (2Ah), Z, X (28h), 9, 9: 101010 101010 101000 001001 001001,
        // then 00 and the digits 0000001.
        assert_eq!(&isrc[1..5], &[0xaa, 0xaa, 0x09, 0x24]);
        assert_eq!(&isrc[5..9], &[0x00, 0x00, 0x00, 0x10]);
        // No ISRC frame in the pregap, or in a track without one.
        assert_eq!(disc.q(925)[0] & 0x0f, 1);
        assert_eq!(disc.q(25)[0] & 0x0f, 1);
    }

    #[test]
    fn a_cd_extra_s_session_gap_and_data_track_are_data() {
        let mut disc = disc();
        disc.tracks.push(SimTrack {
            data: true,
            ..SimTrack::audio(4, 20_000)
        });
        disc.lead_out = 30_000;
        assert_eq!(disc.audio_end(), 20_000 - SESSION_GAP);
        assert!(!disc.is_data(8_599));
        assert!(disc.is_data(8_600));
        assert!(disc.is_data(25_000));
        assert!(!disc.is_data(30_000));
    }

    #[test]
    fn audio_reaches_into_the_lead_in_and_lead_out() {
        let mut disc = disc();
        disc.audio = vec![1; SECTOR_BYTES];
        disc.lead_in_audio = vec![2; 2 * SECTOR_BYTES];
        disc.lead_out_audio = vec![3; SECTOR_BYTES];
        assert_eq!(disc.sector_audio(0)[0], 1);
        assert_eq!(disc.sector_audio(1)[0], 0);
        assert_eq!(disc.sector_audio(-2)[0], 2);
        assert_eq!(disc.sector_audio(-3)[0], 0);
        assert_eq!(disc.sector_audio(3_000)[0], 3);
        assert_eq!(disc.sector_audio(3_001)[0], 0);
    }

    #[test]
    fn cd_text_packs_carry_each_track_s_text() {
        let mut disc = disc();
        let fields = |title: &str, performer: Option<&str>| CdTextFields {
            title: Some(title.to_owned()),
            performer: performer.map(str::to_owned),
            ..CdTextFields::default()
        };
        disc.cd_text = Some(CdText {
            album: fields("Made-up Album", Some("Nobody")),
            tracks: [
                (1, fields("One", None)),
                (2, fields("A Second Title", None)),
                (3, fields("Three", None)),
            ]
            .into(),
        });
        let packs = disc.cd_text_packs();
        // Titles: "Made-up Album\0One\0A Second Title\0Three\0", 39 bytes in
        // 4 packs; performers: "Nobody\0" and three empty, 10 bytes in 1;
        // then 3 of size information.
        assert_eq!(packs.len(), 8);
        assert!(
            packs.iter().all(
                |pack| !subcode::crc16(&pack[..16]) == u16::from_be_bytes([pack[16], pack[17]])
            )
        );
        assert_eq!(&packs[0][..4], &[0x80, 0, 0, 0]);
        assert_eq!(&packs[0][4..16], b"Made-up Albu");
        // The second pack starts with the album's last letter.
        assert_eq!(&packs[1][..4], &[0x80, 0, 1, 12]);
        assert_eq!(&packs[1][4..10], b"m\0One\0");
        assert_eq!(packs[4][0], 0x81);
        assert_eq!(&packs[4][4..11], b"Nobody\0");
        assert_eq!(packs[5][0], 0x8f);
        assert_eq!(&packs[5][4..7], &[0, 1, 3]);
        assert_eq!(&packs[5][8..10], &[4, 1]);
        assert!(
            SimDisc::audio_disc(&[0], 10, Vec::new())
                .cd_text_packs()
                .is_empty()
        );
    }
}
