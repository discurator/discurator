//! Audio files of every format the Agent handles, made in the tests from
//! tones (#500): MP3 by shine-rs, Ogg Vorbis by libvorbis (vorbis_rs), Opus
//! by opus-pure, and M4A as ALAC (alac-encoder) in an MP4 container built
//! here. Each library is a dev-dependency only (and behind the `fixtures`
//! feature for other crates' tests); the Agent itself decodes them with
//! symphonia, so a fixture made by one is read by another.
//!
//! [`library`] builds a synthetic Media library tree of them, for Scans.

pub mod library;

use std::num::{NonZeroU8, NonZeroU32};

/// Interleaved 16-bit stereo of `left` and `right`.
fn interleaved(left: &[i16], right: &[i16]) -> Vec<i16> {
    left.iter().zip(right).flat_map(|(l, r)| [*l, *r]).collect()
}

/// An MP3 of a stereo signal at 44.1 kHz, 128 kb/s.
pub fn mp3(left: &[i16], right: &[i16]) -> Vec<u8> {
    use shine_rs::mp3_encoder::{Mp3EncoderConfig, StereoMode, encode_pcm_to_mp3};
    let config = Mp3EncoderConfig::new()
        .sample_rate(44_100)
        .bitrate(128)
        .channels(2)
        .stereo_mode(StereoMode::Stereo);
    encode_pcm_to_mp3(config, &interleaved(left, right)).unwrap()
}

/// An Ogg Vorbis file of a stereo signal at 44.1 kHz.
pub fn ogg_vorbis(left: &[i16], right: &[i16]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut encoder = vorbis_rs::VorbisEncoderBuilder::new_with_serial(
            NonZeroU32::new(44_100).unwrap(),
            NonZeroU8::new(2).unwrap(),
            &mut out,
            0x5eed,
        )
        .build()
        .unwrap();
        let float = |channel: &[i16]| -> Vec<f32> {
            channel.iter().map(|&s| f32::from(s) / 32_768.0).collect()
        };
        let (left, right) = (float(left), float(right));
        for (l, r) in left.chunks(4096).zip(right.chunks(4096)) {
            encoder.encode_audio_block([l, r]).unwrap();
        }
        encoder.finish().unwrap();
    }
    out
}

/// An Opus file of a stereo signal at 48 kHz.
pub fn opus(left: &[i16], right: &[i16]) -> Vec<u8> {
    use opus_pure::{
        Application, MAX_PACKET_BYTES, OggOpusWriter, OpusEncoder, OpusHead, OpusTags,
    };
    const FRAME: usize = 960;
    let mut encoder = OpusEncoder::new(48_000, 2, Application::Audio).unwrap();
    encoder.bitrate_bps = 128_000;
    let head = OpusHead::for_encoder(&encoder, 48_000);
    let pre_skip = usize::from(head.pre_skip);
    let mut tags = OpusTags::new();
    tags.push("ENCODER", "fixture").unwrap();
    let mut out = Vec::new();
    {
        let mut writer = OggOpusWriter::with_tags(&mut out, head, tags).unwrap();
        let samples: Vec<f32> = interleaved(left, right)
            .iter()
            .map(|&s| f32::from(s) / 32_768.0)
            .collect();
        let total = left.len();
        let frames = (total + pre_skip).div_ceil(FRAME);
        let final_granule = (pre_skip + total) as u64;
        let mut packet = vec![0u8; MAX_PACKET_BYTES];
        let mut block = vec![0.0f32; FRAME * 2];
        for i in 0..frames {
            let start = (i * FRAME * 2).min(samples.len());
            let end = (start + FRAME * 2).min(samples.len());
            block[..end - start].copy_from_slice(&samples[start..end]);
            block[end - start..].fill(0.0);
            let n = encoder.encode(&block, FRAME, &mut packet).unwrap();
            if i + 1 == frames {
                let duration = final_granule - writer.granule() as u64;
                writer
                    .write_packet_with_duration(&packet[..n], duration as u32)
                    .unwrap();
            } else {
                writer.write_packet(&packet[..n]).unwrap();
            }
        }
        writer.finish().unwrap();
    }
    out
}

/// An M4A of a stereo signal at 44.1 kHz in ALAC: `ftyp`, `moov` (one sound
/// track), then `mdat`, as iTunes writes them.
pub fn m4a(left: &[i16], right: &[i16]) -> Vec<u8> {
    use alac_encoder::{AlacEncoder, FormatDescription};
    const FRAMES: usize = 4096;
    const RATE: u32 = 44_100;
    let input = FormatDescription::pcm::<i16>(f64::from(RATE), 2);
    let output = FormatDescription::alac(f64::from(RATE), FRAMES as u32, 2);
    let mut encoder = AlacEncoder::new(&output);
    let mut buffer = vec![0u8; output.max_packet_size()];
    let pcm: Vec<u8> = interleaved(left, right)
        .iter()
        .flat_map(|s| s.to_le_bytes())
        .collect();
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut lengths: Vec<u32> = Vec::new();
    for chunk in pcm.chunks(FRAMES * 4) {
        let size = encoder.encode(&input, chunk, &mut buffer);
        packets.push(buffer[..size].to_vec());
        lengths.push((chunk.len() / 4) as u32);
    }
    let cookie = encoder.magic_cookie();
    let total: u32 = lengths.iter().sum();

    let ftyp = mp4_box(
        b"ftyp",
        &[b"M4A ".as_slice(), &0u32.to_be_bytes(), b"M4A mp42isom"].concat(),
    );
    // `stco` holds where `mdat`'s payload starts, which depends on `moov`'s
    // size: build it once to measure, then again with the offset.
    let moov = |offset: u32| {
        let full = |name: &[u8; 4], body: &[u8]| mp4_box(name, &[&[0u8; 4][..], body].concat());
        let matrix: Vec<u8> = [0x0001_0000u32, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let mvhd = full(
            b"mvhd",
            &[
                &0u32.to_be_bytes()[..],
                &0u32.to_be_bytes(),
                &RATE.to_be_bytes(),
                &total.to_be_bytes(),
                &0x0001_0000u32.to_be_bytes(),
                &0x0100u16.to_be_bytes(),
                &[0; 10],
                &matrix,
                &[0; 24],
                &2u32.to_be_bytes(),
            ]
            .concat(),
        );
        let tkhd = mp4_box(
            b"tkhd",
            &[
                &[0u8, 0, 0, 7][..],
                &0u32.to_be_bytes(),
                &0u32.to_be_bytes(),
                &1u32.to_be_bytes(),
                &[0; 4],
                &total.to_be_bytes(),
                &[0; 8],
                &0u16.to_be_bytes(),
                &0u16.to_be_bytes(),
                &0x0100u16.to_be_bytes(),
                &[0; 2],
                &matrix,
                &0u32.to_be_bytes(),
                &0u32.to_be_bytes(),
            ]
            .concat(),
        );
        let mdhd = full(
            b"mdhd",
            &[
                &0u32.to_be_bytes()[..],
                &0u32.to_be_bytes(),
                &RATE.to_be_bytes(),
                &total.to_be_bytes(),
                &0x55c4u16.to_be_bytes(),
                &0u16.to_be_bytes(),
            ]
            .concat(),
        );
        let hdlr = full(
            b"hdlr",
            &[
                &0u32.to_be_bytes()[..],
                b"soun",
                &[0; 12],
                b"SoundHandler\0",
            ]
            .concat(),
        );
        let smhd = full(b"smhd", &[0; 4]);
        let dref = full(
            b"dref",
            &[&1u32.to_be_bytes()[..], &mp4_box(b"url ", &[0, 0, 0, 1])].concat(),
        );
        let dinf = mp4_box(b"dinf", &dref);
        let alac = mp4_box(
            b"alac",
            &[
                &[0u8; 6][..],
                &1u16.to_be_bytes(),
                &0u16.to_be_bytes(),
                &0u16.to_be_bytes(),
                &0u32.to_be_bytes(),
                &2u16.to_be_bytes(),
                &16u16.to_be_bytes(),
                &0u16.to_be_bytes(),
                &0u16.to_be_bytes(),
                &(RATE << 16).to_be_bytes(),
                &full(b"alac", &cookie),
            ]
            .concat(),
        );
        let stsd = full(b"stsd", &[&1u32.to_be_bytes()[..], &alac].concat());
        let mut times: Vec<(u32, u32)> = Vec::new();
        for &length in &lengths {
            match times.last_mut() {
                Some((count, delta)) if *delta == length => *count += 1,
                _ => times.push((1, length)),
            }
        }
        let stts = full(
            b"stts",
            &[
                (times.len() as u32).to_be_bytes().to_vec(),
                times
                    .iter()
                    .flat_map(|(count, delta)| [count.to_be_bytes(), delta.to_be_bytes()].concat())
                    .collect(),
            ]
            .concat(),
        );
        let stsc = full(
            b"stsc",
            &[1u32, 1, packets.len() as u32, 1]
                .iter()
                .flat_map(|v| v.to_be_bytes())
                .collect::<Vec<u8>>(),
        );
        let stsz = full(
            b"stsz",
            &[
                0u32.to_be_bytes().to_vec(),
                (packets.len() as u32).to_be_bytes().to_vec(),
                packets
                    .iter()
                    .flat_map(|packet| (packet.len() as u32).to_be_bytes())
                    .collect(),
            ]
            .concat(),
        );
        let stco = full(
            b"stco",
            &[1u32.to_be_bytes(), offset.to_be_bytes()].concat(),
        );
        let stbl = mp4_box(b"stbl", &[stsd, stts, stsc, stsz, stco].concat());
        let minf = mp4_box(b"minf", &[smhd, dinf, stbl].concat());
        let mdia = mp4_box(b"mdia", &[mdhd, hdlr, minf].concat());
        let trak = mp4_box(b"trak", &[tkhd, mdia].concat());
        mp4_box(b"moov", &[mvhd, trak].concat())
    };
    let offset = (ftyp.len() + moov(0).len() + 8) as u32;
    let mdat = mp4_box(b"mdat", &packets.concat());
    [ftyp, moov(offset), mdat].concat()
}

fn mp4_box(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&((body.len() + 8) as u32).to_be_bytes()[..], name, body].concat()
}
