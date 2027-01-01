//! Just enough of WAV for the fake reader: finding the audio in a file of
//! CD audio (16-bit stereo PCM at 44.1 kHz), and writing one for tests.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
};

/// Where a WAV file's audio is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Audio {
    /// Bytes from the start of the file to the first sample.
    pub offset: u64,
    /// Bytes of audio.
    pub len: u64,
}

/// Find the audio in `file`, which must be CD audio.
pub fn audio(file: &mut File) -> io::Result<Audio> {
    let size = file.metadata()?.len();
    file.seek(SeekFrom::Start(0))?;
    let mut header = [0u8; 12];
    file.read_exact(&mut header)
        .map_err(|_| invalid("it is too short to be a WAV file"))?;
    if &header[0..4] != b"RIFF" || &header[8..12] != b"WAVE" {
        return Err(invalid("it isn't a WAV file"));
    }
    let mut position = 12u64;
    let mut format = false;
    loop {
        let mut chunk = [0u8; 8];
        file.seek(SeekFrom::Start(position))?;
        if file.read_exact(&mut chunk).is_err() {
            return Err(invalid("it has no audio (no data chunk)"));
        }
        let len = u64::from(u32::from_le_bytes(chunk[4..8].try_into().expect("4 bytes")));
        let body = position + 8;
        match &chunk[0..4] {
            b"fmt " => {
                let mut fmt = [0u8; 16];
                file.read_exact(&mut fmt)
                    .map_err(|_| invalid("its format chunk is too short"))?;
                let tag = u16::from_le_bytes([fmt[0], fmt[1]]);
                let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                let rate = u32::from_le_bytes(fmt[4..8].try_into().expect("4 bytes"));
                let bits = u16::from_le_bytes([fmt[14], fmt[15]]);
                // PCM, or WAVE_FORMAT_EXTENSIBLE (whose subformat is
                // trusted to be PCM at these sizes).
                if !matches!(tag, 1 | 0xFFFE) || channels != 2 || rate != 44_100 || bits != 16 {
                    return Err(invalid("it isn't CD audio: 16-bit stereo PCM at 44100 Hz"));
                }
                format = true;
            }
            b"data" => {
                if !format {
                    return Err(invalid("its audio comes before its format"));
                }
                // Some writers leave the length at 0 or 0xFFFFFFFF when
                // they can't seek back; then it runs to the end.
                let rest = size.saturating_sub(body);
                let len = if len == 0 || len > rest { rest } else { len };
                return Ok(Audio { offset: body, len });
            }
            _ => {}
        }
        // Chunks are padded to an even length.
        position = body + len + (len & 1);
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// A WAV file of CD audio holding `pcm`.
#[cfg(test)]
pub fn file(pcm: &[u8]) -> Vec<u8> {
    let len = u32::try_from(pcm.len()).expect("a test WAV is small");
    let mut wav = Vec::with_capacity(pcm.len() + 44);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + len).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&44_100u32.to_le_bytes());
    wav.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
    wav.extend_from_slice(&4u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&len.to_le_bytes());
    wav.extend_from_slice(pcm);
    wav
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::disc::fake::tests::TempDir;

    #[test]
    fn the_audio_is_found_past_other_chunks() {
        let dir = TempDir::new("wav");
        let mut wav = file(&[1, 2, 3, 4, 5, 6, 7, 8]);
        // A LIST chunk of odd length between the format and the data.
        let data = wav.split_off(36);
        wav.extend_from_slice(b"LIST\x03\0\0\0abc\0");
        wav.extend_from_slice(&data);
        let path = dir.write("a.wav", &wav);
        let found = audio(&mut File::open(&path).unwrap()).unwrap();
        assert_eq!(found, Audio { offset: 56, len: 8 });
    }

    #[test]
    fn anything_but_cd_audio_is_refused() {
        let dir = TempDir::new("wav-bad");
        let mut mono = file(&[0; 8]);
        mono[22] = 1;
        for (name, bytes) in [
            ("mono.wav", mono),
            ("short.wav", b"RIFF".to_vec()),
            ("text.wav", b"RIFF\0\0\0\0TEXTthis is not audio".to_vec()),
        ] {
            let path = dir.write(name, &bytes);
            let error = audio(&mut File::open(&path).unwrap()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{name}");
        }
    }
}
