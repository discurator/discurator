//! `discurator-agent read-disc`: rip the disc in a drive without the
//! server, and print what a rip of it would be. It checks a drive and the
//! reader against a known-good rip of the same disc: each track's MD5 is
//! the one FLAC keeps in its STREAMINFO (`metaflac --show-md5sum`), and the
//! Verdict is AccurateRip's and CTDB's.
//!
//! It reads the TOC and codes, looks the disc up while it rips (test and
//! copy, the read offset applied, as a Rip session will), and prints the
//! TOC, each track's report and checksums, and the Verdict: the rip log's
//! own sections (`rip_log`). With a folder to stage into ([`Options::into`])
//! it also stages the Rip there as a Rip session does (`staging`): a FLAC
//! file a track, the cue sheet and the log, with their hashes printed.
//! Otherwise it writes nothing.

use std::{
    collections::BTreeMap,
    io::Write,
    path::PathBuf,
    time::{Duration, Instant},
};

use discurator_protocol::RipVerification;

use crate::{
    checksums::Checksummer,
    databases::Databases,
    disc::{self, DiscReader},
    rip::{self, Pass, Progress, RipOptions, RipPlan, speed::SlowPass},
    rip_log::{self, Md5s, Ripping, Tracks},
    staging::{self, Encoder},
    verify,
};

/// `read-disc --probe`: open the drive with the native engine, and print
/// what it says of itself and what the engine detects of it (#812). It
/// needs a disc, and reads for a few seconds; it rips nothing.
#[cfg(target_os = "linux")]
pub fn probe(device: &std::path::Path, out: &mut dyn Write) -> anyhow::Result<()> {
    let mut reader = disc::native::NativeReader::open(device)?;
    writeln!(
        out,
        "Probing {} (reading for a few seconds)",
        device.display()
    )?;
    out.flush()?;
    let probe = reader.probe()?;
    write!(out, "{probe}")?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub fn probe(device: &std::path::Path, _out: &mut dyn Write) -> anyhow::Result<()> {
    anyhow::bail!(
        "can't probe {}: reading drives needs Linux",
        device.display()
    )
}

/// What to rip.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The Drive, as the log names it: its device, say.
    pub drive: String,
    /// The Drive's read offset, in samples.
    pub read_offset: i32,
    /// The tracks to rip (0 for a hidden track one); every one when empty.
    pub tracks: Vec<u8>,
    /// Stage the Rip in this folder.
    pub into: Option<PathBuf>,
    /// The read speed to ask the drive for before every pass.
    pub speed: disc::Speed,
    /// The slow-pass limit at the start of the disc, in times 1×
    /// (`rip::speed::SlowPass::below`).
    pub slow_below: Option<f64>,
}

/// Rip the disc in `reader` and print it to `out`, with progress on
/// `progress`. The Verdict is what it returns.
pub async fn read_disc(
    reader: Box<dyn DiscReader>,
    databases: &Databases,
    options: Options,
    out: &mut dyn Write,
    progress: &mut dyn Write,
) -> anyhow::Result<RipVerification> {
    let engine = reader.engine();
    let (reader, read) = disc::blocking(reader, |reader| {
        let toc = reader.toc()?;
        reader.prepare()?;
        let codes = reader.codes(&toc)?;
        Ok::<_, disc::ReadError>((toc, codes))
    })
    .await;
    let (toc, codes) = read?;
    let features = reader.drive_features();
    let mut head = rip_log::disc(&toc, &codes);
    head += &format!("Engine: {engine}\n");
    for (label, value) in &features {
        head += &format!("{label}: {value}\n");
    }
    writeln!(
        out,
        "{head}ripping with read offset {:+}",
        options.read_offset
    )?;
    out.flush()?;

    let encoder = options.into.as_deref().map(Encoder::new).transpose()?;
    let lookups = databases.lookup(&toc);
    let rip_options = RipOptions {
        speed: options.speed,
        // No history to go by without a server: only the lower limit.
        slow: SlowPass {
            below_percent: None,
            below: options.slow_below,
            ..SlowPass::default()
        },
        ..RipOptions::default()
    };
    let plan = RipPlan {
        toc: toc.clone(),
        read_offset: options.read_offset,
        tracks: options.tracks,
        options: rip_options.clone(),
    };
    let output = (Checksummer::new(&toc), (Md5s::default(), encoder));
    let handle = rip::spawn(reader, plan, output);
    let mut changes = handle.progress();
    let report = async {
        let mut printer = Printer::default();
        let mut ticks = tokio::time::interval(PRINT_EVERY);
        loop {
            let now = tokio::select! {
                changed = changes.changed() => {
                    if changed.is_err() {
                        break;
                    }
                    *changes.borrow_and_update()
                }
                _ = ticks.tick() => *changes.borrow(),
            };
            if let Some(now) = now {
                for line in printer.update(now, Instant::now()) {
                    let _ = writeln!(progress, "{line}");
                }
            }
        }
        if let Some(line) = printer.finish(Instant::now()) {
            let _ = writeln!(progress, "{line}");
        }
    };
    let (finished, lookups, ()) = tokio::join!(handle.finish(), lookups, report);
    let reports = finished.result?;
    let (checksummer, (md5s, encoder)) = finished.output;
    let verification = verify::verify(&checksummer.finish(), &lookups);

    let files: BTreeMap<u8, String> = encoder
        .iter()
        .flat_map(|encoder| encoder.tracks())
        .map(|track| (track.number, track.file.clone()))
        .collect();
    let tracks = Tracks {
        reports: &reports,
        md5s: &md5s.0,
        files: &files,
    };
    out.write_all(rip_log::results(&tracks, &verification).as_bytes())?;
    if let Some(encoder) = encoder {
        let ripping = Ripping {
            drive: &options.drive,
            engine: &engine,
            features: &features,
            read_offset: options.read_offset,
            options: &rip_options,
        };
        let log = rip_log::log(&ripping, &toc, &codes, &tracks, &verification);
        let cue = staging::cue_sheet(&toc, &codes, encoder.tracks());
        let extras = staging::write_extras(encoder.folder(), &cue, &log)?;
        writeln!(out, "staged in {}:", encoder.folder().display())?;
        let staged = encoder
            .tracks()
            .iter()
            .map(|track| (&track.file, &track.hashes))
            .chain(extras.iter().map(|extra| (&extra.file, &extra.hashes)));
        for (file, hashes) in staged {
            write!(
                out,
                "  {file}: {} bytes, SHA-256 {}",
                hashes.size, hashes.sha256
            )?;
            if let Some(audio) = hashes.audio_sha256 {
                write!(out, ", audio SHA-256 {audio}")?;
            }
            writeln!(out)?;
        }
    }
    out.flush()?;
    Ok(verification)
}

/// How often `read-disc` says how far a pass is.
pub(crate) const PRINT_EVERY: Duration = Duration::from_secs(5);

/// The progress lines `read-disc` prints: one when a pass starts, the
/// sectors done and the rate at most every [`PRINT_EVERY`] while it goes
/// (even when the reader is stuck on a sector), and how long it took once
/// it is done.
#[derive(Default)]
pub(crate) struct Printer {
    pass: Option<Current>,
    printed: Option<Instant>,
}

/// The pass under way.
#[derive(Clone, Copy)]
struct Current {
    /// Its latest progress.
    last: Progress,
    started: Instant,
    /// When its last sector was read: its time leaves out the checksums and
    /// encoding that come after a copy pass.
    read: Option<Instant>,
}

impl Printer {
    pub(crate) fn update(&mut self, now: Progress, at: Instant) -> Vec<String> {
        let mut lines = Vec::new();
        let read = (now.done >= now.total).then_some(at);
        match &mut self.pass {
            Some(current) if (current.last.track, current.last.pass) == (now.track, now.pass) => {
                current.last = now;
                current.read = current.read.or(read);
            }
            _ => {
                // The pipeline starts a pass once the one before is read, but
                // progress is a watch: its last update can be overtaken by
                // the next pass's first, as track 2's was (#327). That pass
                // was read whole, by the time the next one started at the
                // latest.
                if let Some(current) = &mut self.pass
                    && current.read.is_none()
                {
                    current.last.done = current.last.total;
                    current.read = Some(at);
                }
                lines.extend(self.finish(at));
                lines.push(format!(
                    "track {:02}: {} pass, {} sectors",
                    now.track,
                    pass_name(now.pass),
                    now.total
                ));
                self.pass = Some(Current {
                    last: now,
                    started: at,
                    read,
                });
                self.printed = Some(at);
                return lines;
            }
        }
        let current = self.pass.expect("a pass is under way");
        let due = self
            .printed
            .is_some_and(|printed| at.duration_since(printed) >= PRINT_EVERY);
        if due && current.read.is_none() {
            let percent = u64::from(now.done) * 100 / u64::from(now.total.max(1));
            lines.push(format!(
                "track {:02}: {} pass, {}/{} sectors ({percent}%), {}",
                now.track,
                pass_name(now.pass),
                now.done,
                now.total,
                rate(now.done, at.duration_since(current.started))
            ));
            self.printed = Some(at);
        }
        lines
    }

    /// How the pass under way went, once it is over.
    pub(crate) fn finish(&mut self, at: Instant) -> Option<String> {
        let current = self.pass.take()?;
        let took = current.read.unwrap_or(at).duration_since(current.started);
        Some(format!(
            "track {:02}: {} pass done, {} sectors in {:.1}s, {}",
            current.last.track,
            pass_name(current.last.pass),
            current.last.done,
            took.as_secs_f64(),
            rate(current.last.done, took)
        ))
    }
}

fn pass_name(pass: Pass) -> &'static str {
    match pass {
        Pass::Test => "test",
        Pass::Copy => "copy",
        Pass::Reread => "reread",
    }
}

/// `sectors` read in `took`, per second and as a multiple of playing speed.
fn rate(sectors: u32, took: Duration) -> String {
    let seconds = took.as_secs_f64().max(0.001);
    let per_second = f64::from(sectors) / seconds;
    format!(
        "{per_second:.0} sectors/s ({:.1}x)",
        per_second / f64::from(disc::SECTORS_PER_SECOND)
    )
}

#[cfg(test)]
mod tests {
    use md5::{Digest, Md5};

    use super::*;
    use crate::databases::tests::{Answers, FakeDatabases};
    use crate::disc::{
        SECTOR_BYTES,
        fake::tests::{Fixture, TempDir},
    };
    use discurator_protocol::Verdict;

    fn progress(track: u8, pass: Pass, done: u32, total: u32) -> Progress {
        Progress {
            track,
            pass,
            done,
            total,
        }
    }

    #[test]
    fn progress_is_printed_within_a_pass() {
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut printer = Printer::default();
        assert_eq!(
            printer.update(progress(1, Pass::Test, 0, 7500), at(0)),
            ["track 01: test pass, 7500 sectors"]
        );
        // Not yet: under five seconds since the last line.
        assert!(
            printer
                .update(progress(1, Pass::Test, 750, 7500), at(2))
                .is_empty()
        );
        assert_eq!(
            printer.update(progress(1, Pass::Test, 1500, 7500), at(5)),
            ["track 01: test pass, 1500/7500 sectors (20%), 300 sectors/s (4.0x)"]
        );
        // The reader is stuck: the same progress, printed again.
        assert_eq!(
            printer.update(progress(1, Pass::Test, 1500, 7500), at(10)),
            ["track 01: test pass, 1500/7500 sectors (20%), 150 sectors/s (2.0x)"]
        );
        assert_eq!(
            printer.update(progress(1, Pass::Test, 7500, 7500), at(12)),
            Vec::<String>::new()
        );
        // All read, and nothing more to say until the next pass starts,
        // however long the track takes to encode.
        assert!(
            printer
                .update(progress(1, Pass::Test, 7500, 7500), at(20))
                .is_empty()
        );
        assert_eq!(
            printer.update(progress(1, Pass::Copy, 0, 7500), at(25)),
            [
                "track 01: test pass done, 7500 sectors in 12.0s, 625 sectors/s (8.3x)",
                "track 01: copy pass, 7500 sectors",
            ]
        );
        assert_eq!(
            printer.finish(at(35)).unwrap(),
            "track 01: copy pass done, 0 sectors in 10.0s, 0 sectors/s (0.0x)"
        );
        assert_eq!(printer.finish(at(36)), None);
    }

    #[test]
    fn a_pass_whose_last_progress_was_overtaken_is_done_in_full() {
        // Track 2 of #327's disc: the test pass's last chunk (28 sectors)
        // and the copy pass's start came in one look at the watch.
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let mut printer = Printer::default();
        printer.update(progress(2, Pass::Test, 0, 19_292), at(0));
        printer.update(progress(2, Pass::Test, 19_264, 19_292), at(30));
        assert_eq!(
            printer.update(progress(2, Pass::Copy, 0, 19_292), at(31)),
            [
                "track 02: test pass done, 19292 sectors in 31.0s, 622 sectors/s (8.3x)",
                "track 02: copy pass, 19292 sectors",
            ]
        );
        // A rip that ends mid-pass still says how far it got.
        printer.update(progress(2, Pass::Copy, 640, 19_292), at(32));
        assert_eq!(
            printer.finish(at(33)).unwrap(),
            "track 02: copy pass done, 640 sectors in 2.0s, 320 sectors/s (4.3x)"
        );
    }

    #[tokio::test]
    async fn it_prints_each_track_s_md5_and_the_verdict() {
        let mut fixture = Fixture::new("read-disc", 10, &[40, 75]);
        fixture.disc.read_offset = 6;
        let databases = FakeDatabases::start(Answers::default()).await;
        let databases = Databases::new(databases.endpoints()).unwrap();
        let staging = TempDir::new("read-disc-staging");
        let mut out = Vec::new();
        let mut progress = Vec::new();
        let options = Options {
            drive: "the fake".to_owned(),
            read_offset: 6,
            tracks: Vec::new(),
            into: Some(staging.0.join("rip")),
            ..Options::default()
        };
        let verification = read_disc(
            Box::new(fixture.reader()),
            &databases,
            options,
            &mut out,
            &mut progress,
        )
        .await
        .unwrap();
        // In neither database, and clean.
        assert_eq!(verification.verdict, Verdict::Secure);
        let out = String::from_utf8(out).unwrap();
        // The fake drive's offset is the rip's, so each track is the WAV's,
        // but for the end, where the offset reaches into the lead-out.
        let md5 = |bytes: &[u8]| -> String {
            Md5::digest(bytes)
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        };
        let track = |sectors: std::ops::Range<usize>| {
            &fixture.pcm[sectors.start * SECTOR_BYTES..sectors.end * SECTOR_BYTES]
        };
        assert!(
            out.contains("  track 00: hidden track one, sectors 0..10\n"),
            "{out}"
        );
        assert!(
            out.contains(
                "  track 01: starts at 10, 40 sectors, pregap from 0 (00:00:10), ISRC XXTST2600001\n"
            ),
            "{out}"
        );
        assert!(out.contains("ripping with read offset +6\n"), "{out}");
        assert!(
            out.contains(&format!("track 00 (hidden): MD5 {}, ", md5(track(0..10)))),
            "{out}"
        );
        assert!(
            out.contains(&format!("track 01: 01.flac, MD5 {}, ", md5(track(10..50)))),
            "{out}"
        );
        let mut last = track(50..125).to_vec();
        let end = last.len();
        last[end - 24..].fill(0);
        assert!(
            out.contains(&format!("track 02: 02.flac, MD5 {}, ", md5(&last))),
            "{out}"
        );
        assert!(
            out.contains("AccurateRip: not found; CTDB: not found\nverdict: secure\n"),
            "{out}"
        );
        // The staged files, and their hashes.
        let folder = staging.0.join("rip");
        assert!(
            out.contains(&format!("staged in {}:\n", folder.display())),
            "{out}"
        );
        for file in ["01.flac", "02.flac", "rip.cue", "rip.log"] {
            let hashes = crate::files::hash(&folder.join(file)).unwrap();
            assert!(
                out.contains(&format!(
                    "  {file}: {} bytes, SHA-256 {}",
                    hashes.size, hashes.sha256
                )),
                "{out}"
            );
            assert_eq!(hashes.audio_sha256.is_some(), file.ends_with(".flac"));
        }
        let log = std::fs::read_to_string(folder.join("rip.log")).unwrap();
        assert!(
            log.starts_with("Discurator rip log\n\nAgent: discurator-agent "),
            "{log}"
        );
        assert!(
            log.contains("\nDrive: the fake\nEngine: fake\nDisc: "),
            "{log}"
        );
        assert!(
            log.contains(
                "\nRead offset: +6\nRead speed: max\nSlow passes: never\n\ntrack 00 (hidden): MD5"
            ),
            "{log}"
        );
        assert!(log.ends_with("verdict: secure\n"), "{log}");
        let cue = std::fs::read_to_string(folder.join("rip.cue")).unwrap();
        assert!(cue.contains("FILE \"01.flac\" WAVE\n  TRACK 01 AUDIO\n    ISRC XXTST2600001\n    PREGAP 00:00:10\n"), "{cue}");
        // Progress shows the latest pass when it is looked at, so a fast
        // rip skips some.
        let progress = String::from_utf8(progress).unwrap();
        assert!(
            progress.lines().all(|line| line.starts_with("track ")
                && (line.ends_with(" sectors") || line.contains(" pass done, "))),
            "{progress}"
        );
        assert!(progress.contains(" pass done, "), "{progress}");
    }
}
