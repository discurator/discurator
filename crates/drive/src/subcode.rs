//! The Q subchannel, from ECMA-130 (22.3) and MMC-3 (4.2.3.6): taking it
//! out of READ CD's raw P-W, checking its CRC, and, for the simulated
//! drive, making it.
//!
//! A sector's 96 bytes of raw P-W hold one bit of each of the eight
//! subchannels in each byte, P in bit 7 and Q in bit 6; the Q channel is
//! the 96 bit-6s, most significant first: 12 bytes. Byte 0 is the control
//! (high nibble) and the ADR (low nibble). An ADR 1 frame gives the track,
//! the index, the time within the track (counting down to index 01 during
//! a pregap), a zero and the time from the start of the disc, all BCD. ADR 2
//! is the MCN, 13 BCD digits; ADR 3 an ISRC, five 6-bit characters and
//! seven BCD digits. Bytes 10 and 11 are a CRC-16 (polynomial 1021h, from 0)
//! over the first ten, stored inverted.

/// Bytes of raw P-W subchannel a sector.
pub const RAW_BYTES: usize = 96;

/// A Q frame: 12 bytes.
pub type Q = [u8; 12];

/// The Q channel of one sector's raw P-W subchannel: bit 6 of each byte.
pub fn q_from_raw(raw: &[u8]) -> Q {
    let mut q = [0u8; 12];
    for (bit, byte) in raw.iter().take(RAW_BYTES).enumerate() {
        if byte & 0x40 != 0 {
            q[bit / 8] |= 0x80 >> (bit % 8);
        }
    }
    q
}

/// The raw P-W bytes of a Q frame, with P set throughout when `p` is (as it
/// is during a pause, the pregap) and the R-W bits clear.
pub fn raw_from_q(q: &Q, p: bool) -> [u8; RAW_BYTES] {
    let mut raw = [if p { 0x80 } else { 0 }; RAW_BYTES];
    for (bit, byte) in raw.iter_mut().enumerate() {
        if q[bit / 8] & (0x80 >> (bit % 8)) != 0 {
            *byte |= 0x40;
        }
    }
    raw
}

/// CRC-16 with polynomial 1021h from 0, as the Q channel's (and CD-TEXT's)
/// before it is inverted.
pub fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |crc, &byte| {
        (0..8).fold(crc ^ (u16::from(byte) << 8), |crc, _| {
            if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            }
        })
    })
}

/// The frame's CRC holds.
pub fn crc_ok(q: &Q) -> bool {
    !crc16(&q[..10]) == u16::from_be_bytes([q[10], q[11]])
}

/// Store the frame's CRC in its last two bytes.
pub fn seal(q: &mut Q) {
    let crc = !crc16(&q[..10]);
    q[10..12].copy_from_slice(&crc.to_be_bytes());
}

/// `value`, below 100, in BCD.
pub fn bcd(value: u8) -> u8 {
    ((value / 10) << 4) | (value % 10)
}

/// A count of sectors as BCD minutes, seconds and frames.
pub fn msf_bcd(sectors: u32) -> [u8; 3] {
    let seconds = sectors / 75;
    [
        bcd((seconds / 60).min(99) as u8),
        bcd((seconds % 60) as u8),
        bcd((sectors % 75) as u8),
    ]
}

/// The absolute time, as a count of sectors from the disc's start, that a
/// good ADR 1 frame gives; `None` for any other frame.
pub fn absolute_sectors(q: &Q) -> Option<u32> {
    if !crc_ok(q) || q[0] & 0x0f != 1 {
        return None;
    }
    let digit =
        |byte: u8| (byte >> 4 < 10 && byte & 0x0f < 10).then(|| (byte >> 4) * 10 + (byte & 0x0f));
    let (m, s, f) = (digit(q[7])?, digit(q[8])?, digit(q[9])?);
    (s < 60 && f < 75).then(|| (u32::from(m) * 60 + u32::from(s)) * 75 + u32::from(f))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_survives_raw_p_w() {
        let mut q = [
            0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0, 0x00, 0x02, 0x00, 0, 0,
        ];
        seal(&mut q);
        assert!(crc_ok(&q));
        let raw = raw_from_q(&q, true);
        assert!(raw.iter().all(|byte| byte & 0x80 != 0));
        assert_eq!(q_from_raw(&raw), q);
        assert_eq!(absolute_sectors(&q), Some(150));
        q[4] ^= 1;
        assert!(!crc_ok(&q));
        assert_eq!(absolute_sectors(&q), None);
    }

    #[test]
    fn the_crc_is_ccitt_s() {
        // CRC-16/XMODEM of "123456789" is 31C3h.
        assert_eq!(crc16(b"123456789"), 0x31c3);
        assert_eq!(msf_bcd(75 * 61 + 3), [0x01, 0x01, 0x03]);
        assert_eq!(bcd(42), 0x42);
    }
}
