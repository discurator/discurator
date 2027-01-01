//! The rip log: plain text that says how a Rip went, written beside its
//! staged files (`rip.log`, `staging`) and sent to the server with its
//! report (`RipReport::log`), which keeps it with the Rip. `read-disc`
//! prints the same.
//!
//! It has the Agent's version, the Drive and read offset, the disc (its
//! MusicBrainz disc ID, MCN and TOC, with pregaps, ISRCs and flags), and
//! for each track ripped: its file, the MD5 FLAC keeps of its audio, the
//! CRCs of the test and copy passes, rereads, what couldn't be read, how
//! fast each pass read and what the drive was asked (`rip::speed`), and its
//! AccurateRip and CTDB checksums and matches; then both lookups and the
//! Verdict. Checksums are eight hex digits, as other rippers' logs have
//! them.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    sync::{Arc, Mutex, PoisonError},
};

use discurator_protocol::{Lookup, RipVerification, TrackMatch, Verdict};
use md5::{Digest, Md5};

use crate::{
    disc::{Codes, Toc, TrackKind},
    rip::{HTOA, RipOptions, RippedTrack, TrackOutput, TrackReport},
};

/// Each track's MD5, of its audio as FLAC hashes it in its STREAMINFO: the
/// samples, 16-bit little-endian, interleaved.
#[derive(Debug, Default)]
pub struct Md5s(pub BTreeMap<u8, [u8; 16]>);

impl TrackOutput for Md5s {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        self.0
            .insert(track.report.number, Md5::digest(&track.audio).into());
        Ok(())
    }
}

/// A running Rip's log so far, and its counts (#762): a [`TrackOutput`]
/// beside the others, which adds each track's part of the log ([`track`])
/// as it finishes and counts its read errors and the sectors read again.
/// Clones share it, so the task reporting progress reads what the rip
/// writes.
#[derive(Debug, Clone)]
pub struct Live(Arc<Mutex<LiveState>>);

#[derive(Debug)]
struct LiveState {
    log: String,
    /// Whether the log changed since [`Live::changed_log`] last took it.
    changed: bool,
    read_errors: u32,
    reread_sectors: u32,
    chunk_sectors: u32,
}

impl Live {
    /// A log starting with `head` ([`head`]), for a rip reading chunks of
    /// `chunk_sectors`.
    pub fn new(head: String, chunk_sectors: u32) -> Self {
        Self(Arc::new(Mutex::new(LiveState {
            log: head,
            changed: true,
            read_errors: 0,
            reread_sectors: 0,
            chunk_sectors,
        })))
    }

    fn state(&self) -> std::sync::MutexGuard<'_, LiveState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The log so far, if it changed since this last answered it.
    pub fn changed_log(&self) -> Option<String> {
        let mut state = self.state();
        std::mem::take(&mut state.changed).then(|| state.log.clone())
    }

    /// The read errors and the sectors read again, in the tracks finished.
    pub fn counts(&self) -> (u32, u32) {
        let state = self.state();
        (state.read_errors, state.reread_sectors)
    }
}

impl TrackOutput for Live {
    fn track(&mut self, track: &RippedTrack) -> anyhow::Result<()> {
        let report = &track.report;
        let md5: [u8; 16] = Md5::digest(&track.audio).into();
        // A hidden track one isn't staged: no file.
        let file =
            (report.number != HTOA).then(|| crate::staging::Encoder::file_name(report.number));
        let mut state = self.state();
        state.log += &self::track(report, Some(&md5), file.as_deref());
        state.read_errors += report.problems.len() as u32;
        state.reread_sectors += report.rereads * state.chunk_sectors;
        state.changed = true;
        Ok(())
    }
}

/// Where and how a disc was ripped, for the log's head.
#[derive(Debug, Clone)]
pub struct Ripping<'a> {
    /// The Drive, as people know it: vendor, model and device.
    pub drive: &'a str,
    /// The engine that read it (`DiscReader::engine`).
    pub engine: &'a str,
    /// What the engine knows of the drive (`DiscReader::drive_features`):
    /// its cache, say.
    pub features: &'a [(&'static str, String)],
    pub read_offset: i32,
    /// What it was read with: the speed asked for, and what made a pass
    /// slow.
    pub options: &'a RipOptions,
}

/// The whole log of a Rip.
pub fn log(
    ripping: &Ripping<'_>,
    toc: &Toc,
    codes: &Codes,
    tracks: &Tracks<'_>,
    verification: &RipVerification,
) -> String {
    head(ripping, toc, codes) + &results(tracks, verification)
}

/// The log's head: the Agent, the Drive, the disc and how it is read. A
/// running Rip's log so far (#762) is this, then each track finished
/// ([`track`]).
pub fn head(ripping: &Ripping<'_>, toc: &Toc, codes: &Codes) -> String {
    let mut text = format!(
        "Discurator rip log\n\nAgent: discurator-agent {}\nDrive: {}\nEngine: {}\n",
        crate::VERSION,
        ripping.drive,
        ripping.engine
    );
    for (label, value) in ripping.features {
        text += &format!("{label}: {value}\n");
    }
    text += &disc(toc, codes);
    text += &format!(
        "\nRead offset: {:+}\nRead speed: {}\nSlow passes: {}\n\n",
        ripping.read_offset, ripping.options.speed, ripping.options.slow
    );
    text
}

/// One track's part of the log, without the databases' matches, which
/// [`results`] adds: its file and MD5 when it has them, its CRCs and
/// rereads, what couldn't be read, and each pass's speed.
pub fn track(report: &TrackReport, md5: Option<&[u8; 16]>, file: Option<&str>) -> String {
    let mut text = String::new();
    let name = if report.number == HTOA {
        "track 00 (hidden)".to_owned()
    } else {
        format!("track {:02}", report.number)
    };
    let _ = write!(text, "{name}:");
    if let Some(file) = file {
        let _ = write!(text, " {file},");
    }
    if let Some(md5) = md5 {
        let md5: String = md5.iter().map(|byte| format!("{byte:02x}")).collect();
        let _ = write!(text, " MD5 {md5},");
    }
    let _ = writeln!(
        text,
        " test CRC {:08X}, copy CRC {:08X}, {} rereads of {} chunks",
        report.test_crc, report.copy_crc, report.rereads, report.reread_chunks
    );
    for problem in &report.problems {
        let _ = writeln!(
            text,
            "  {:?}: samples {}..{}",
            problem.kind, problem.samples.start, problem.samples.end
        );
    }
    for pass in &report.passes {
        let _ = writeln!(text, "  {pass}");
    }
    text
}

/// The disc: its IDs, codes and TOC.
pub fn disc(toc: &Toc, codes: &Codes) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "Disc: {}", toc.musicbrainz_id());
    if let Some(mcn) = &codes.mcn {
        let _ = writeln!(text, "MCN: {mcn}");
    }
    let _ = writeln!(
        text,
        "Tracks: {}, lead-out at sector {}",
        toc.tracks().len(),
        toc.lead_out()
    );
    if let Some(htoa) = toc.htoa() {
        let _ = writeln!(
            text,
            "  track 00: hidden track one, sectors {}..{}",
            htoa.start, htoa.end
        );
    }
    for track in toc.tracks() {
        let mut line = format!("  track {:02}: starts at {}", track.number, track.start);
        if let Some(sectors) = toc.track_sectors(track.number) {
            let _ = write!(line, ", {} sectors", sectors.len());
        }
        if track.kind == TrackKind::Data {
            line += ", data";
        }
        if let Some(pregap) = track.pregap {
            let length = crate::staging::msf(track.start - pregap);
            let _ = write!(line, ", pregap from {pregap} ({length})");
        }
        if track.pre_emphasis {
            line += ", pre-emphasis";
        }
        if let Some(isrc) = codes.isrcs.get(&track.number) {
            let _ = write!(line, ", ISRC {isrc}");
        }
        let _ = writeln!(text, "{line}");
    }
    if let Some(cd_text) = &codes.cd_text {
        let _ = writeln!(text, "CD-TEXT:");
        let mut write = |name: &str, fields: &crate::disc::CdTextFields| {
            for (label, value) in [
                ("title", &fields.title),
                ("performer", &fields.performer),
                ("songwriter", &fields.songwriter),
                ("composer", &fields.composer),
            ] {
                if let Some(value) = value {
                    let _ = writeln!(text, "  {name} {label}: {value}");
                }
            }
        };
        write("album", &cd_text.album);
        for (number, fields) in &cd_text.tracks {
            write(&format!("track {number:02}"), fields);
        }
    }
    text
}

/// What a Rip made of its tracks.
#[derive(Debug, Clone, Copy)]
pub struct Tracks<'a> {
    pub reports: &'a [TrackReport],
    pub md5s: &'a BTreeMap<u8, [u8; 16]>,
    /// Each track's file, for the tracks encoded.
    pub files: &'a BTreeMap<u8, String>,
}

/// Each track ripped, both lookups and the Verdict.
pub fn results(tracks: &Tracks<'_>, verification: &RipVerification) -> String {
    let mut text = String::new();
    for report in tracks.reports {
        text += &track(
            report,
            tracks.md5s.get(&report.number),
            tracks.files.get(&report.number).map(String::as_str),
        );
        if let Some(track) = verification
            .tracks
            .iter()
            .find(|track| track.number == report.number)
        {
            let checksums = track.checksums;
            let _ = writeln!(
                text,
                "  AccurateRip v1 {:08X} v2 {:08X}: {}",
                checksums.accuraterip_v1,
                checksums.accuraterip_v2,
                matched(&track.accuraterip)
            );
            let _ = writeln!(
                text,
                "  CTDB {:08X}: {}",
                checksums.ctdb,
                matched(&track.ctdb)
            );
        }
    }
    let _ = writeln!(
        text,
        "AccurateRip: {}; CTDB: {}",
        looked_up(&verification.accuraterip),
        looked_up(&verification.ctdb)
    );
    let verdict = match verification.verdict {
        Verdict::Accurate => "accurate",
        Verdict::Secure => "secure",
        Verdict::Suspect => "suspect",
    };
    let _ = writeln!(text, "verdict: {verdict}");
    text
}

fn matched(track: &TrackMatch) -> String {
    match track {
        TrackMatch::Matched { confidence, offset } => {
            format!("matched, confidence {confidence}, pressing offset {offset:+}")
        }
        TrackMatch::Mismatched => "mismatched".to_owned(),
        TrackMatch::Absent => "absent".to_owned(),
        TrackMatch::Unknown => "unknown".to_owned(),
    }
}

fn looked_up(lookup: &Lookup) -> String {
    match lookup {
        Lookup::Found => "found".to_owned(),
        Lookup::NotFound => "not found".to_owned(),
        Lookup::Failed { message } => format!("failed: {message}"),
        Lookup::Unknown => "unknown".to_owned(),
    }
}
