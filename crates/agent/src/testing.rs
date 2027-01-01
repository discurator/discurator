//! Real audio for tests, this crate's and the server's: FLAC files that
//! decode, made without an encoder. Not for anything else.

/// A 16-bit FLAC file of `channels` (each the same length) at `rate` Hz,
/// every subframe VERBATIM: valid FLAC that any decoder reads, just not
/// compressed. Its STREAMINFO has no MD5 (allowed: all zeroes means
/// unknown).
pub fn verbatim_flac(rate: u32, channels: &[Vec<i16>]) -> Vec<u8> {
    const BLOCK: usize = 4096;
    assert!((1..=8).contains(&channels.len()), "1 to 8 channels");
    let samples = channels[0].len();
    assert!(
        channels.iter().all(|channel| channel.len() == samples),
        "channels of one length"
    );
    let mut bytes = b"fLaC".to_vec();
    // STREAMINFO, the last metadata block.
    bytes.push(0x80);
    bytes.extend(&34u32.to_be_bytes()[1..]);
    bytes.extend((BLOCK as u16).to_be_bytes());
    bytes.extend((BLOCK as u16).to_be_bytes());
    bytes.extend([0; 6]); // frame sizes: unknown
    let packed: u64 =
        (u64::from(rate) << 44) | ((channels.len() as u64 - 1) << 41) | (15 << 36) | samples as u64;
    bytes.extend(packed.to_be_bytes());
    bytes.extend([0; 16]); // MD5: unknown
    for (number, start) in (0..samples).step_by(BLOCK).enumerate() {
        let length = BLOCK.min(samples - start);
        let frame_start = bytes.len();
        // Sync, fixed block size; block size as 16 bits at the end of the
        // header, sample rate from STREAMINFO; independent channels, 16 bits.
        bytes.extend([0xff, 0xf8, 0x70]);
        bytes.push((((channels.len() - 1) as u8) << 4) | (0b100 << 1));
        bytes.extend(utf8_number(number as u64));
        bytes.extend(((length - 1) as u16).to_be_bytes());
        let header_crc = crc8(&bytes[frame_start..]);
        bytes.push(header_crc);
        for channel in channels {
            bytes.push(0b0000_0010); // VERBATIM, no wasted bits
            for sample in &channel[start..start + length] {
                bytes.extend(sample.to_be_bytes());
            }
        }
        let frame_crc = crc16(&bytes[frame_start..]);
        bytes.extend(frame_crc.to_be_bytes());
    }
    bytes
}

/// `seconds` of a sine of `frequency` Hz whose peak is `dbfs` below full
/// scale, at `rate` Hz.
pub fn sine(rate: u32, frequency: f64, dbfs: f64, seconds: f64) -> Vec<i16> {
    let amplitude = 10f64.powf(dbfs / 20.0) * f64::from(i16::MAX);
    (0..(f64::from(rate) * seconds) as usize)
        .map(|i| {
            let t = i as f64 / f64::from(rate);
            (amplitude * (2.0 * std::f64::consts::PI * frequency * t).sin()).round() as i16
        })
        .collect()
}

/// A frame number, coded as FLAC codes it (like UTF-8, up to 36 bits).
fn utf8_number(number: u64) -> Vec<u8> {
    if number < 0x80 {
        return vec![number as u8];
    }
    let mut continuation = Vec::new();
    let mut rest = number;
    // Each continuation byte holds 6 bits; the first holds what is left.
    loop {
        continuation.push(0x80 | (rest & 0x3f) as u8);
        rest >>= 6;
        let count = continuation.len() + 1;
        if rest < (1 << (7 - count)) {
            let lead = (0xffu16 << (8 - count)) as u8 | rest as u8;
            let mut bytes = vec![lead];
            bytes.extend(continuation.iter().rev());
            return bytes;
        }
    }
}

fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
    }
    crc
}

fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0u16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// An MP3 of `frames` frames of silence (MPEG-1 layer III, 128 kb/s,
/// 44.1 kHz, stereo, about 26 ms each), made without an encoder: every
/// frame's side information and main data are zero, which decodes to
/// silence.
pub fn silent_mp3(frames: usize) -> Vec<u8> {
    // 144 × 128,000 / 44,100 bytes, rounded down, without padding.
    const FRAME: usize = 417;
    let mut bytes = Vec::with_capacity(frames * FRAME);
    for _ in 0..frames {
        bytes.extend([0xff, 0xfb, 0x90, 0x00]);
        bytes.resize(bytes.len() + FRAME - 4, 0);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_numbers_are_coded_like_utf8() {
        for number in [0u32, 0x7f, 0x80, 0x7ff, 0x800, 0xffff, 0x10000, 0x10ffff] {
            let char = char::from_u32(number).unwrap_or('\u{10ffff}');
            if char as u32 != number {
                continue;
            }
            let mut utf8 = [0; 4];
            assert_eq!(
                utf8_number(u64::from(number)),
                char.encode_utf8(&mut utf8).as_bytes(),
                "{number:#x}"
            );
        }
    }

    #[test]
    fn the_files_decode_to_their_samples() {
        let left = sine(48_000, 440.0, -6.0, 0.3);
        let right: Vec<i16> = left.iter().map(|sample| -sample).collect();
        let bytes = verbatim_flac(48_000, &[left.clone(), right.clone()]);
        let mut reader = claxon::FlacReader::new(std::io::Cursor::new(bytes)).unwrap();
        assert_eq!(reader.streaminfo().sample_rate, 48_000);
        let decoded: Vec<i32> = reader.samples().map(Result::unwrap).collect();
        let expected: Vec<i32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [i32::from(*l), i32::from(*r)])
            .collect();
        assert_eq!(decoded, expected);
    }
}
