//! Checking a disc's files for an Imported Rip (`check_rip`, ADR 0011): each
//! track decoded to the PCM it was ripped as, its CRC32s worked out as
//! rippers' logs have them, and its AccurateRip and CTDB checksums worked
//! out and looked up with the same code a fresh Rip uses
//! ([`Checksummer`], [`Databases`], [`verify`](crate::verify::verify_with)),
//! AccurateRip v2 at another pressing's offset included, from the audio
//! decoded here (#673).
//! Touches nothing. The protocol's `checks` module says what it answers.
//!
//! - **CD audio only:** 44.1 kHz, 16-bit, stereo, in FLAC (claxon) or ALAC
//!   in MP4 (symphonia). Anything else is "not verified", with why. APE and
//!   WavPack wait for a decoder of their own (#508); lossy files aren't
//!   checked at all (the server doesn't ask).
//! - **The TOC** is the log's, or else made from the tracks' lengths: track
//!   1 at sector 0 and each next where the one before ends, which is right
//!   for a plain audio CD ripped with its gaps appended to the track before.
//!   A track that isn't whole sectors can't be from such a rip. Each file
//!   must then be as long as the TOC says its track is, or the checksums
//!   would be of the wrong samples.
//! - **In parallel:** a disc's tracks are decoded, and their CRC32s worked
//!   out, `scan_threads` at a time, the setting Scans use (#560), at most
//!   one thread a track. The disc's checksums are then worked out one track
//!   after another in the TOC's order, as before, so the check is the same
//!   whatever the threads. All of a disc's audio was held at once before
//!   too (about 750 MB for 80 minutes), so decoding in parallel holds no
//!   more.

use std::{
    path::Path,
    sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use discurator_protocol::{
    CheckedTrack, DiscToc, FileToRead, OperationOutcome, RipCheck, TocEntry,
};

use crate::{
    checksums::Checksummer,
    databases::{Answer, Databases, Lookups},
    disc::{SAMPLE_BYTES, SECTOR_SAMPLES, Toc, TocTrack, TrackKind},
    threads::Threads,
};

/// A disc's files, checked, given each file resolved and checked to be
/// what the plan expects (by the executor), decoding `threads` of them at
/// once.
pub fn check(
    files: &[(&Path, &FileToRead)],
    toc: Option<&DiscToc>,
    databases: Option<&Databases>,
    threads: Threads,
) -> OperationOutcome {
    match checked(files, toc, databases, threads) {
        Ok(check) => OperationOutcome::checked(check),
        Err(why) => OperationOutcome::noted(format!("not verified: {why}")),
    }
}

fn checked(
    files: &[(&Path, &FileToRead)],
    toc: Option<&DiscToc>,
    databases: Option<&Databases>,
    threads: Threads,
) -> Result<RipCheck, String> {
    if files.is_empty() {
        return Err("there are no tracks".to_owned());
    }
    let decoded = decode_all(files, threads)?;
    let audio: Vec<&[u8]> = decoded.iter().map(|track| track.pcm.as_slice()).collect();
    let toc = match toc {
        Some(toc) => toc.clone(),
        None => from_lengths(&audio)?,
    };
    let disc = to_toc(&toc)?;
    let numbers: Vec<u8> = disc.audio_tracks().map(|track| track.number).collect();
    if numbers.len() != audio.len() {
        return Err(format!(
            "the TOC has {} audio tracks, and there are {} files",
            numbers.len(),
            audio.len()
        ));
    }
    let mut checksummer = Checksummer::new(&disc);
    let mut tracks = Vec::with_capacity(audio.len());
    for ((number, track), (_, file)) in numbers.iter().zip(&decoded).zip(files) {
        let pcm = &track.pcm;
        let sectors = disc
            .track_sectors(*number)
            .expect("an audio track of the TOC");
        let wanted = u64::from(sectors.end - sectors.start) * SECTOR_SAMPLES;
        let samples = (pcm.len() / SAMPLE_BYTES) as u64;
        if samples != wanted {
            return Err(format!(
                "{} is {samples} samples, and the TOC's track {number} {wanted}: a different \
                 gap layout or track split",
                file.path
            ));
        }
        checksummer
            .add(*number, pcm, false)
            .map_err(|error| error.to_string())?;
        tracks.push(CheckedTrack {
            number: *number,
            samples,
            crc32: track.crc32,
            crc32_skip_zero: track.crc32_skip_zero,
        });
    }
    let lookups = match databases {
        Some(databases) => tokio::runtime::Handle::current().block_on(databases.lookup(&disc)),
        None => {
            let failed = || Answer::Failed("this Agent has no database lookups".to_owned());
            Lookups {
                accuraterip: failed(),
                ctdb: failed(),
            }
        }
    };
    // AccurateRip v2 at a pressing offset reads the audio already decoded
    // (#673).
    let verification = crate::verify::verify_with(&checksummer.finish(), &lookups, |track| {
        let at = numbers.iter().position(|&number| number == track.number)?;
        Some(std::borrow::Cow::Borrowed(decoded[at].pcm.as_slice()))
    });
    Ok(RipCheck {
        toc,
        tracks,
        verification,
    })
}

/// A track's audio, decoded, and its CRC32s.
struct Decoded {
    pcm: Vec<u8>,
    crc32: u32,
    crc32_skip_zero: u32,
}

/// Each of `files` decoded and its CRC32s worked out, `threads` at a time
/// and in the files' order. Or, when one can't be decoded, why the first in
/// that order can't, as if they were decoded one after another: the tracks
/// are handed out in order, and once one fails no more are started, so
/// every track before it was.
fn decode_all(files: &[(&Path, &FileToRead)], threads: Threads) -> Result<Vec<Decoded>, String> {
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    let slots: Vec<OnceLock<Result<Decoded, String>>> =
        files.iter().map(|_| OnceLock::new()).collect();
    let workers = threads.get().min(files.len());
    tracing::info!(tracks = files.len(), threads = workers, "decoding a disc");
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while !failed.load(Ordering::Acquire) {
                    let index = next.fetch_add(1, Ordering::AcqRel);
                    let Some((path, file)) = files.get(index) else {
                        break;
                    };
                    let result = decode(path)
                        .map(|pcm| Decoded {
                            crc32: crc32fast::hash(&pcm),
                            crc32_skip_zero: skip_zero(&pcm),
                            pcm,
                        })
                        .map_err(|why| format!("{} {why}", file.path));
                    if result.is_err() {
                        failed.store(true, Ordering::Release);
                    }
                    let _ = slots[index].set(result);
                }
            });
        }
    });
    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .expect("a track after one that failed is never started")
        })
        .collect()
}

/// The CRC32 of `pcm` without its samples that are zero in both channels.
fn skip_zero(pcm: &[u8]) -> u32 {
    let mut crc = crc32fast::Hasher::new();
    for sample in pcm.as_chunks::<SAMPLE_BYTES>().0 {
        if *sample != [0; SAMPLE_BYTES] {
            crc.update(sample);
        }
    }
    crc.finalize()
}

/// The TOC a plain audio CD of these tracks has: track 1 at sector 0, each
/// next where the one before ends.
fn from_lengths(audio: &[&[u8]]) -> Result<DiscToc, String> {
    let mut tracks = Vec::with_capacity(audio.len());
    let mut start = 0u32;
    for (index, pcm) in audio.iter().enumerate() {
        let samples = (pcm.len() / SAMPLE_BYTES) as u64;
        if samples == 0 || !samples.is_multiple_of(SECTOR_SAMPLES) {
            return Err(format!(
                "track {} isn't whole CD sectors ({samples} samples), so its TOC can't be \
                 worked out from the tracks' lengths",
                index + 1
            ));
        }
        if index >= 99 {
            return Err("more than 99 tracks".to_owned());
        }
        tracks.push(TocEntry {
            number: index as u8 + 1,
            start,
            data: false,
        });
        start = start
            .checked_add((samples / SECTOR_SAMPLES) as u32)
            .ok_or("the tracks are too long for a CD")?;
    }
    Ok(DiscToc {
        tracks,
        lead_out: start,
    })
}

/// `toc` as the ripping code has it.
fn to_toc(toc: &DiscToc) -> Result<Toc, String> {
    Toc::new(
        toc.tracks
            .iter()
            .map(|track| TocTrack {
                number: track.number,
                start: track.start,
                kind: if track.data {
                    TrackKind::Data
                } else {
                    TrackKind::Audio
                },
                pre_emphasis: false,
                pregap: None,
            })
            .collect(),
        toc.lead_out,
    )
    .map_err(|error| format!("the TOC doesn't describe a disc: {error}"))
}

/// The file at `path` as 16-bit little-endian stereo PCM, if it is CD audio
/// in a format this Agent decodes losslessly. `Err` finishes "<path> …".
pub(crate) fn decode(path: &Path) -> Result<Vec<u8>, String> {
    let mut file =
        std::fs::File::open(path).map_err(|error| format!("can't be opened: {error}"))?;
    let format = crate::audio::probe(&mut file)
        .map_err(|error| format!("can't be read: {error}"))?
        .map(|(format, _)| format);
    match format {
        Some(discurator_protocol::AudioFormat::Flac) => decode_flac(path),
        Some(discurator_protocol::AudioFormat::Mp4) => decode_alac(file),
        _ => Err("isn't FLAC or ALAC: only lossless files are checked".to_owned()),
    }
}

fn not_cd(rate: u32, bits: u32, channels: u32) -> String {
    format!("isn't CD audio: {rate} Hz, {bits}-bit, {channels} channels")
}

/// Room for the PCM of a track of `samples` samples a channel, as its file
/// says, so that a track's audio isn't copied as it grows, while several
/// are decoded at once. No more than a whole CD's, whatever a file says.
fn room_for(samples: Option<u64>) -> usize {
    const CD: u64 = 100 * 60 * 44_100;
    samples.unwrap_or(0).min(CD) as usize * SAMPLE_BYTES
}

fn decode_flac(path: &Path) -> Result<Vec<u8>, String> {
    let options = claxon::FlacReaderOptions {
        metadata_only: false,
        read_vorbis_comment: false,
    };
    let mut reader = claxon::FlacReader::open_ext(path, options)
        .map_err(|error| format!("isn't a FLAC file that can be decoded: {error}"))?;
    let info = reader.streaminfo();
    if (info.sample_rate, info.bits_per_sample, info.channels) != (44_100, 16, 2) {
        return Err(not_cd(
            info.sample_rate,
            info.bits_per_sample,
            info.channels,
        ));
    }
    let mut pcm = Vec::with_capacity(room_for(info.samples));
    let mut blocks = reader.blocks();
    let mut buffer = Vec::new();
    loop {
        let block = match blocks.read_next_or_eof(buffer) {
            Ok(Some(block)) => block,
            Ok(None) => break,
            Err(error) => return Err(format!("couldn't be decoded: {error}")),
        };
        for (left, right) in block.channel(0).iter().zip(block.channel(1)) {
            pcm.extend((*left as i16).to_le_bytes());
            pcm.extend((*right as i16).to_le_bytes());
        }
        buffer = block.into_buffer();
    }
    Ok(pcm)
}

/// An MP4 file's ALAC audio, decoded with symphonia.
fn decode_alac(file: std::fs::File) -> Result<Vec<u8>, String> {
    use symphonia::core::{
        codecs::{audio::AudioDecoderOptions, registry::CodecRegistry},
        formats::{FormatOptions, TrackType, probe::Hint},
        io::MediaSourceStream,
        meta::MetadataOptions,
    };
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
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
    let frames = track.num_frames;
    let params = track
        .codec_params
        .as_ref()
        .and_then(|params| params.audio())
        .ok_or("has no audio track")?
        .clone();
    if params.codec != symphonia::core::codecs::audio::well_known::CODEC_ID_ALAC {
        return Err("is lossy (AAC): only lossless files are checked".to_owned());
    }
    let rate = params.sample_rate.unwrap_or(0);
    // ALAC's parameters may not say; then its decoded buffers do.
    let bits = params.bits_per_sample.or(params.bits_per_coded_sample);
    let channels = params.channels.as_ref().map_or(0, |c| c.count() as u32);
    if rate != 44_100 || channels != 2 || bits.is_some_and(|bits| bits != 16) {
        return Err(not_cd(rate, bits.unwrap_or(0), channels));
    }
    let mut decoder = codecs
        .make_audio_decoder(&params, &AudioDecoderOptions::default())
        .map_err(|error| format!("can't be decoded: {error}"))?;
    let mut pcm = Vec::with_capacity(room_for(frames));
    let mut samples: Vec<i16> = Vec::new();
    let mut wide: Vec<i32> = Vec::new();
    loop {
        let packet = match reader.next_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            Err(error) => return Err(format!("couldn't be read: {error}")),
        };
        if packet.track_id != track_id {
            continue;
        }
        let decoded = decoder
            .decode(&packet)
            .map_err(|error| format!("couldn't be decoded: {error}"))?;
        match decoded {
            symphonia::core::audio::GenericAudioBufferRef::S16(_) => {
                decoded.copy_to_vec_interleaved(&mut samples);
                pcm.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
            }
            // symphonia's ALAC is 32-bit: 16-bit audio has its low half
            // zero, and the high half is the sample, exactly.
            symphonia::core::audio::GenericAudioBufferRef::S32(_) => {
                decoded.copy_to_vec_interleaved(&mut wide);
                if wide.iter().any(|sample| sample & 0xFFFF != 0) {
                    return Err("isn't CD audio: it has more than 16 bits".to_owned());
                }
                pcm.extend(
                    wide.iter()
                        .flat_map(|sample| ((sample >> 16) as i16).to_le_bytes()),
                );
            }
            _ => return Err("isn't CD audio: it doesn't decode to 16-bit samples".to_owned()),
        }
    }
    Ok(pcm)
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::atomic::AtomicBool};

    use discurator_protocol::{Expect, Job, JobId, Operation};

    use super::*;
    use crate::{files::tests::Scratch, fixtures, library_roots::LibraryRoots, testing};

    /// `sectors` sectors of a tone, as a FLAC file and its PCM.
    fn track(sectors: u32, frequency: f64) -> (Vec<u8>, Vec<u8>) {
        let samples = sectors as usize * SECTOR_SAMPLES as usize;
        let tone = testing::sine(44_100, frequency, -12.0, samples as f64 / 44_100.0);
        let tone = &tone[..samples];
        let flac = testing::verbatim_flac(44_100, &[tone.to_vec(), tone.to_vec()]);
        let pcm: Vec<u8> = tone
            .iter()
            .flat_map(|s| [s.to_le_bytes(), s.to_le_bytes()].concat())
            .collect();
        (flac, pcm)
    }

    fn run(scratch: &Scratch, names: &[&str], toc: Option<DiscToc>) -> OperationOutcome {
        let roots = LibraryRoots::new([scratch.0.clone()]).unwrap();
        let files = names
            .iter()
            .map(|name| {
                let path = scratch.0.join(name);
                FileToRead {
                    path: path.to_str().unwrap().to_owned(),
                    expect: Expect::Sha256(crate::files::hash(&path).unwrap().sha256),
                }
            })
            .collect();
        let job = Job {
            job_id: JobId(1),
            operations: vec![Operation::CheckRip { files, toc }],
        };
        let mut outcome = None;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let _guard = runtime.enter();
        crate::executor::run(&roots, &job, &AtomicBool::new(false), |message| {
            if let discurator_protocol::AgentMessage::JobProgress(progress) = message {
                outcome = Some(progress.outcome);
            }
        });
        outcome.unwrap()
    }

    #[test]
    fn a_disc_of_whole_sectors_is_checked_against_the_toc_its_lengths_make() {
        let scratch = Scratch::new("check-lengths");
        let (one, one_pcm) = track(20, 440.0);
        let (two, two_pcm) = track(30, 660.0);
        scratch.file("01.flac", &one);
        scratch.file("02.flac", &two);
        let OperationOutcome::Done {
            rip_check: Some(check),
            ..
        } = run(&scratch, &["01.flac", "02.flac"], None)
        else {
            panic!("a check");
        };
        assert_eq!(
            check.toc,
            DiscToc {
                tracks: vec![
                    TocEntry {
                        number: 1,
                        start: 0,
                        data: false
                    },
                    TocEntry {
                        number: 2,
                        start: 20,
                        data: false
                    },
                ],
                lead_out: 50,
            }
        );
        assert_eq!(check.tracks[0].crc32, crc32fast::hash(&one_pcm));
        assert_eq!(check.tracks[1].crc32, crc32fast::hash(&two_pcm));
        assert_eq!(check.tracks[1].samples, 30 * 588);
        // No databases: the lookups failed, and nothing is clean.
        assert!(check.verification.accuraterip.failed());
        assert!(check.verification.tracks.iter().all(|track| !track.clean));
        // The same as a fresh Rip of that audio would have.
        let disc = to_toc(&check.toc).unwrap();
        let mut checksummer = Checksummer::new(&disc);
        checksummer.add(1, &one_pcm, false).unwrap();
        checksummer.add(2, &two_pcm, false).unwrap();
        let expected = checksummer.finish();
        assert_eq!(
            check.verification.tracks[0].checksums,
            expected.tracks()[0].checksums
        );
    }

    #[test]
    fn files_that_dont_fit_are_not_verified() {
        let scratch = Scratch::new("check-misfit");
        let (one, _) = track(20, 440.0);
        scratch.file("01.flac", &one);
        // A log's TOC with a longer track.
        let toc = DiscToc {
            tracks: vec![TocEntry {
                number: 1,
                start: 0,
                data: false,
            }],
            lead_out: 25,
        };
        let outcome = run(&scratch, &["01.flac"], Some(toc));
        let OperationOutcome::Done {
            note: Some(note),
            rip_check: None,
            ..
        } = &outcome
        else {
            panic!("{outcome:?}");
        };
        assert!(
            note.starts_with("not verified:") && note.contains("gap layout"),
            "{note}"
        );
        // Not whole sectors.
        let odd = testing::verbatim_flac(44_100, &[vec![1; 1000], vec![1; 1000]]);
        scratch.file("odd.flac", &odd);
        let outcome = run(&scratch, &["odd.flac"], None);
        assert!(
            matches!(&outcome, OperationOutcome::Done { note: Some(note), .. } if note.contains("whole CD sectors")),
            "{outcome:?}"
        );
        // Lossy.
        let tone = testing::sine(44_100, 440.0, -12.0, 0.2);
        scratch.file("a.mp3", &fixtures::mp3(&tone, &tone));
        let outcome = run(&scratch, &["a.mp3"], None);
        assert!(
            matches!(&outcome, OperationOutcome::Done { note: Some(note), .. } if note.contains("lossless")),
            "{outcome:?}"
        );
    }

    #[test]
    fn alac_is_decoded_as_ripped() {
        let scratch = Scratch::new("check-alac");
        let samples = 10 * SECTOR_SAMPLES as usize;
        let tone = testing::sine(44_100, 440.0, -12.0, samples as f64 / 44_100.0);
        let tone = &tone[..samples];
        scratch.file("01.m4a", &fixtures::m4a(tone, tone));
        let outcome = run(&scratch, &["01.m4a"], None);
        let OperationOutcome::Done {
            rip_check: Some(check),
            ..
        } = &outcome
        else {
            panic!("{outcome:?}");
        };
        let pcm: Vec<u8> = tone
            .iter()
            .flat_map(|s| [s.to_le_bytes(), s.to_le_bytes()].concat())
            .collect();
        assert_eq!(check.tracks[0].crc32, crc32fast::hash(&pcm));
    }

    /// `names` in `scratch`, checked directly with `threads` threads.
    fn check_with(
        scratch: &Scratch,
        names: &[String],
        toc: Option<&DiscToc>,
        threads: usize,
    ) -> OperationOutcome {
        let paths: Vec<_> = names.iter().map(|name| scratch.0.join(name)).collect();
        let files: Vec<FileToRead> = paths
            .iter()
            .map(|path| FileToRead {
                path: path.to_str().unwrap().to_owned(),
                expect: Expect::Sha256(crate::files::hash(path).unwrap().sha256),
            })
            .collect();
        let pairs: Vec<(&Path, &FileToRead)> =
            paths.iter().map(PathBuf::as_path).zip(&files).collect();
        check(&pairs, toc, None, Threads::exactly(threads))
    }

    #[test]
    fn a_disc_is_checked_the_same_whatever_the_threads() {
        let scratch = Scratch::new("check-threads");
        // 13 tracks of different lengths, one of them ALAC.
        let mut names = Vec::new();
        let mut lengths = Vec::new();
        for number in 1..=13u32 {
            let sectors = 7 + number * 3 % 11;
            let name = if number == 6 {
                let samples = (sectors * SECTOR_SAMPLES as u32) as usize;
                let tone = testing::sine(44_100, 300.0, -12.0, samples as f64 / 44_100.0);
                scratch.file("06.m4a", &fixtures::m4a(&tone[..samples], &tone[..samples]));
                "06.m4a".to_owned()
            } else {
                let name = format!("{number:02}.flac");
                scratch.file(&name, &track(sectors, 200.0 + 50.0 * f64::from(number)).0);
                name
            };
            names.push(name);
            lengths.push(sectors);
        }
        // From the lengths, and a log's TOC with a data track after them.
        let mut start = 0;
        let mut entries = Vec::new();
        for (index, sectors) in lengths.iter().enumerate() {
            entries.push(TocEntry {
                number: index as u8 + 1,
                start,
                data: false,
            });
            start += sectors;
        }
        entries.push(TocEntry {
            number: 14,
            start: start + 11_400,
            data: true,
        });
        let enhanced = DiscToc {
            tracks: entries,
            lead_out: start + 11_400 + 500,
        };
        for toc in [None, Some(&enhanced)] {
            let one = check_with(&scratch, &names, toc, 1);
            let OperationOutcome::Done {
                rip_check: Some(checked),
                ..
            } = &one
            else {
                panic!("{one:?}");
            };
            assert_eq!(checked.tracks.len(), 13);
            assert_eq!(checked.verification.tracks.len(), 13);
            for threads in [2, 4, 16] {
                assert_eq!(check_with(&scratch, &names, toc, threads), one, "{threads}");
            }
        }
        // Whichever fails first in the disc's order is the one named.
        scratch.file("03.flac", b"not FLAC at all");
        let tone = testing::sine(44_100, 440.0, -12.0, 0.2);
        scratch.file("09.flac", &fixtures::mp3(&tone, &tone));
        let one = check_with(&scratch, &names, None, 1);
        assert!(
            matches!(&one, OperationOutcome::Done { note: Some(note), .. } if note.contains("03.flac")),
            "{one:?}"
        );
        for threads in [2, 4, 16] {
            assert_eq!(
                check_with(&scratch, &names, None, threads),
                one,
                "{threads}"
            );
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn accuraterip_v2_is_checked_at_the_offset_ctdb_found() {
        use axum::http::StatusCode;

        use crate::databases::tests::{
            Answers, FakeDatabases, accuraterip_answer, ctdb_answer, paths,
        };

        // Three tracks, and the checksums of another pressing whose audio is
        // 103 samples earlier: AccurateRip has only its v2s (#673).
        let scratch = Scratch::new("check-v2-shift");
        let tracks = [track(20, 440.0), track(30, 523.0), track(25, 659.0)];
        let names = ["01.flac", "02.flac", "03.flac"];
        for (name, (flac, _)) in names.iter().zip(&tracks) {
            scratch.file(name, flac);
        }
        let audio: Vec<&[u8]> = tracks.iter().map(|(_, pcm)| pcm.as_slice()).collect();
        let disc = to_toc(&from_lengths(&audio).unwrap()).unwrap();
        let ours: Vec<u8> = audio.concat();
        let shift = 103 * SAMPLE_BYTES;
        let theirs = [vec![0; shift], ours[..ours.len() - shift].to_vec()].concat();
        let mut published = Checksummer::new(&disc);
        let mut at = 0;
        for (number, pcm) in (1..).zip(&audio) {
            published
                .add(number, &theirs[at..at + pcm.len()], true)
                .unwrap();
            at += pcm.len();
        }
        let published = published.finish();
        let v2: Vec<(u8, u32)> = published
            .tracks()
            .iter()
            .map(|track| (8, track.checksums.accuraterip_v2))
            .collect();
        let crcs: Vec<u32> = published
            .tracks()
            .iter()
            .map(|track| track.checksums.ctdb)
            .collect();
        let (accuraterip, ctdb) = paths(&disc);
        let fake = FakeDatabases::start(
            Answers::default()
                .with(
                    accuraterip,
                    StatusCode::OK,
                    accuraterip_answer(&disc, &[v2]),
                )
                .with(ctdb, StatusCode::OK, ctdb_answer(&[(3, crcs)])),
        )
        .await;
        let databases = fake.databases();
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        let outcome = tokio::task::spawn_blocking(move || {
            let paths: Vec<_> = names.iter().map(|name| scratch.0.join(name)).collect();
            let files: Vec<FileToRead> = paths
                .iter()
                .map(|path| FileToRead {
                    path: path.to_str().unwrap().to_owned(),
                    expect: Expect::Sha256(crate::files::hash(path).unwrap().sha256),
                })
                .collect();
            let pairs: Vec<(&Path, &FileToRead)> =
                paths.iter().map(PathBuf::as_path).zip(&files).collect();
            check(&pairs, None, Some(&databases), Threads::exactly(2))
        })
        .await
        .unwrap();
        let OperationOutcome::Done {
            rip_check: Some(check),
            ..
        } = &outcome
        else {
            panic!("{outcome:?}");
        };
        for track in &check.verification.tracks {
            assert_eq!(
                track.ctdb,
                discurator_protocol::TrackMatch::Matched {
                    confidence: 3,
                    offset: -103
                },
                "track {}",
                track.number
            );
            assert_eq!(
                track.accuraterip,
                discurator_protocol::TrackMatch::Matched {
                    confidence: 8,
                    offset: -103
                },
                "track {}",
                track.number
            );
        }
    }

    #[test]
    fn zero_samples_are_left_out_of_the_second_crc() {
        let pcm = [[0u8; 4], [1, 0, 0, 0], [0; 4]].concat();
        assert_eq!(skip_zero(&pcm), crc32fast::hash(&[1, 0, 0, 0]));
    }
}
