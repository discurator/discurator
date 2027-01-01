//! Measuring loudness for ReplayGain: the EBU R 128 integrated loudness and
//! the sample peak of each audio file of an album, and of the album as a
//! whole, as ReplayGain 2.0 measures them.
//!
//! This is what rsgain measures, in the Agent's own process: FLAC files are
//! decoded by claxon, MP3, AAC, ALAC and Vorbis by symphonia, and Opus by
//! symphonia-opus (all pure Rust, #500), and measured by ebur128 (a Rust port of
//! libebur128, which rsgain uses), so there is no external tool to install,
//! run and read the output of (the reasoning of ADR 0003). The album's
//! loudness is measured over every file's gating blocks at once
//! (`loudness_global_multiple`), as rsgain and libebur128 do it, not
//! averaged from the files'. The peak is the sample peak, rsgain's default.
//!
//! Only the measuring is here. The server works the gains out from it (the
//! ReplayGain 2.0 reference is -18 LUFS) and plans the tags, as it plans
//! every write (ADR 0006).

use std::path::Path;

use discurator_protocol::{AudioFormat, Loudness, LoudnessMeasure};
use ebur128::{EbuR128, Mode};

/// Measure `files`, an album in order, each given as its resolved path.
/// On a file that can't be decoded, its index and why.
pub fn measure(files: &[&Path]) -> Result<Loudness, (usize, String)> {
    let mut states = Vec::with_capacity(files.len());
    for (index, path) in files.iter().enumerate() {
        states.push(measure_file(path).map_err(|why| (index, why))?);
    }
    let tracks: Vec<LoudnessMeasure> = states.iter().map(of_file).collect();
    let album = LoudnessMeasure {
        integrated: finite(EbuR128::loudness_global_multiple(states.iter())),
        sample_peak: tracks
            .iter()
            .map(|track| track.sample_peak)
            .fold(0.0, f64::max),
    };
    Ok(Loudness { tracks, album })
}

fn of_file(state: &EbuR128) -> LoudnessMeasure {
    LoudnessMeasure {
        integrated: finite(state.loudness_global()),
        sample_peak: (0..state.channels())
            .filter_map(|channel| state.sample_peak(channel).ok())
            .fold(0.0, f64::max),
    }
}

/// A loudness, or `None` for silence (`-inf`: nothing above the gate).
fn finite(loudness: Result<f64, ebur128::Error>) -> Option<f64> {
    loudness.ok().filter(|loudness| loudness.is_finite())
}

/// Decode the audio file at `path`, by its format, and feed all of it to a
/// meter.
fn measure_file(path: &Path) -> Result<EbuR128, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("couldn't be opened: {error}"))?;
    let format = crate::audio::probe(&mut file)
        .map_err(|error| format!("couldn't be read: {error}"))?
        .map(|(format, _)| format);
    match format {
        Some(AudioFormat::Flac) => measure_flac(path),
        Some(_) => measure_decoded(file),
        None => Err(
            "isn't in a format this Agent decodes (FLAC, MP3, MP4, Ogg Vorbis, Opus)".to_owned(),
        ),
    }
}

/// Decode an MP3, MP4, Ogg Vorbis or Opus file with symphonia.
fn measure_decoded(file: std::fs::File) -> Result<EbuR128, String> {
    use symphonia::core::{
        codecs::{audio::AudioDecoderOptions, registry::CodecRegistry},
        common::Tier,
        errors::Error,
        formats::{FormatOptions, TrackType, probe::Hint},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<symphonia_opus::OpusDecoder>(Tier::Fallback);
    let stream = MediaSourceStream::new(Box::new(file), Default::default());
    let mut reader = symphonia::default::get_probe()
        .probe(
            &Hint::new(),
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|error| format!("isn't a file that can be decoded: {error}"))?;
    let track = reader
        .default_track(TrackType::Audio)
        .ok_or("has no audio track")?;
    let track_id = track.id;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or("has no audio track")?
        .clone();
    let mut decoder = codecs
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|error| format!("can't be decoded: {error}"))?;
    let mut state: Option<EbuR128> = None;
    let mut planar: Vec<Vec<f64>> = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => return Err(format!("couldn't be read: {error}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            // A damaged frame is skipped, as players skip it.
            Err(Error::DecodeError(_)) => continue,
            Err(error) => return Err(format!("couldn't be decoded: {error}")),
        };
        let spec = decoded.spec().clone();
        if state.is_none() {
            let channels = spec.channels().count() as u32;
            state = Some(
                EbuR128::new(channels, spec.rate(), Mode::I | Mode::SAMPLE_PEAK).map_err(
                    |error| {
                        format!(
                            "can't be measured ({channels} channels at {} Hz): {error}",
                            spec.rate()
                        )
                    },
                )?,
            );
        }
        decoded.copy_to_vecs_planar(&mut planar);
        let channels: Vec<&[f64]> = planar.iter().map(Vec::as_slice).collect();
        state
            .as_mut()
            .expect("made above")
            .add_frames_planar_f64(&channels)
            .map_err(|error| format!("couldn't be measured: {error}"))?;
    }
    state.ok_or_else(|| "has no audio".to_owned())
}

/// Decode the FLAC file at `path` and feed all of it to a meter.
fn measure_flac(path: &Path) -> Result<EbuR128, String> {
    let options = claxon::FlacReaderOptions {
        metadata_only: false,
        // Tags don't matter here, and a malformed one shouldn't stop it.
        read_vorbis_comment: false,
    };
    let mut reader = claxon::FlacReader::open_ext(path, options)
        .map_err(|error| format!("isn't a FLAC file that can be decoded: {error}"))?;
    let info = reader.streaminfo();
    if !(1..=32).contains(&info.bits_per_sample) {
        return Err(format!("has {} bits per sample", info.bits_per_sample));
    }
    let mut state = EbuR128::new(info.channels, info.sample_rate, Mode::I | Mode::SAMPLE_PEAK)
        .map_err(|error| {
            format!(
                "can't be measured ({} channels at {} Hz): {error}",
                info.channels, info.sample_rate
            )
        })?;
    let scale = 1.0 / (1u64 << (info.bits_per_sample - 1)) as f64;
    let mut planar: Vec<Vec<f64>> = vec![Vec::new(); info.channels as usize];
    let mut blocks = reader.blocks();
    let mut buffer = Vec::new();
    loop {
        let block = match blocks.read_next_or_eof(buffer) {
            Ok(Some(block)) => block,
            Ok(None) => break,
            Err(error) => return Err(format!("couldn't be decoded: {error}")),
        };
        for (channel, samples) in planar.iter_mut().enumerate() {
            samples.clear();
            samples.extend(
                block
                    .channel(channel as u32)
                    .iter()
                    .map(|&sample| f64::from(sample) * scale),
            );
        }
        let channels: Vec<&[f64]> = planar.iter().map(Vec::as_slice).collect();
        state
            .add_frames_planar_f64(&channels)
            .map_err(|error| format!("couldn't be measured: {error}"))?;
        buffer = block.into_buffer();
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        files::tests::Scratch,
        testing::{sine, verbatim_flac},
    };

    #[test]
    fn a_sine_at_minus_23_dbfs_is_minus_23_lufs() {
        // EBU Tech 3341's first case: a 1 kHz sine at -23 dBFS in both
        // channels measures -23 LUFS, give or take 0.1.
        let scratch = Scratch::new("loudness-sine");
        let sine = sine(44_100, 1_000.0, -23.0, 5.0);
        let path = scratch.file(
            "a.flac",
            &verbatim_flac(44_100, &[sine.clone(), sine.clone()]),
        );
        let loudness = measure(&[&path]).unwrap();
        let track = loudness.tracks[0];
        let integrated = track.integrated.unwrap();
        assert!((integrated + 23.0).abs() < 0.1, "{integrated}");
        let peak = 10f64.powf(-23.0 / 20.0);
        assert!(
            (track.sample_peak - peak).abs() < 1e-3,
            "{}",
            track.sample_peak
        );
        assert_eq!(loudness.album, track);
    }

    #[test]
    fn an_album_is_measured_over_all_its_files_and_silence_has_no_loudness() {
        let scratch = Scratch::new("loudness-album");
        let loud = sine(44_100, 1_000.0, -10.0, 3.0);
        let quiet = sine(44_100, 1_000.0, -30.0, 3.0);
        let silence = vec![0; 44_100];
        let files = [
            scratch.file("1.flac", &verbatim_flac(44_100, &[loud.clone(), loud])),
            scratch.file("2.flac", &verbatim_flac(44_100, &[quiet.clone(), quiet])),
            scratch.file(
                "3.flac",
                &verbatim_flac(44_100, &[silence.clone(), silence]),
            ),
        ];
        let paths: Vec<&Path> = files.iter().map(|path| path.as_path()).collect();
        let loudness = measure(&paths).unwrap();
        let [loud, quiet, silent] = [0, 1, 2].map(|i| loudness.tracks[i]);
        assert!((loud.integrated.unwrap() + 10.0).abs() < 0.1, "{loud:?}");
        assert!((quiet.integrated.unwrap() + 30.0).abs() < 0.1, "{quiet:?}");
        assert_eq!(silent.integrated, None);
        assert_eq!(silent.sample_peak, 0.0);
        // The quiet file's blocks are 20 LU under the loud one's, below the
        // relative gate (-10 LU), so the album is the loud file's loudness,
        // not an average of the two.
        let album = loudness.album.integrated.unwrap();
        assert!((album + 10.0).abs() < 0.1, "{album}");
        assert_eq!(loudness.album.sample_peak, loud.sample_peak);
    }

    #[test]
    fn a_file_that_isnt_flac_is_named() {
        let scratch = Scratch::new("loudness-bad");
        let good = scratch.file(
            "1.flac",
            &verbatim_flac(44_100, &[vec![0; 4096], vec![0; 4096]]),
        );
        let bad = scratch.file("2.flac", b"fLaC but not really");
        let (index, why) = measure(&[&good, &bad]).unwrap_err();
        assert_eq!(index, 1);
        assert!(why.contains("FLAC"), "{why}");
    }
}
