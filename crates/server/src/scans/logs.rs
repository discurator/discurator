//! Reading rippers' logs (ADR 0011, #501): what a log beside a Found
//! album's files claims about how they were ripped. It is a claim: text
//! anyone can edit. It decides nothing by itself. The TOC gives the
//! MusicBrainz disc ID, matching's strongest signal; its CRCs are what the
//! files are checked against (files as ripped); the AccurateRip results it
//! claims are shown beside the Verdict the Agent works out.
//!
//! Read: Exact Audio Copy (English), X Lossless Decoder, whipper (YAML),
//! dBpoweramp, and CUETools' `.accurip` reports (CRCs and AccurateRip only,
//! no TOC). Cue sheets are read only for what they say about the layout
//! ([`Cue`]). Anything else is no log ([`parse`] answers `None`).
//!
//! A TOC is in sectors from sector 0, as the logs' "Start sector" columns
//! have it. A gap of a session's length (11,400 sectors and more) before a
//! last track makes it a CD-Extra's data track, as EAC and XLD list them.

use discurator_protocol::{DiscToc, TocEntry};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Which program wrote a log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    /// Exact Audio Copy.
    Eac,
    /// X Lossless Decoder.
    Xld,
    Whipper,
    Dbpoweramp,
    /// CUETools' AccurateRip report (`.accurip`).
    Cuetools,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Self::Eac => "Exact Audio Copy",
            Self::Xld => "X Lossless Decoder",
            Self::Whipper => "whipper",
            Self::Dbpoweramp => "dBpoweramp",
            Self::Cuetools => "CUETools",
        }
    }
}

/// What a log claims.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RipLog {
    #[schema(value_type = Option<Engine>)]
    pub engine: Option<Engine>,
    /// As the log writes it: `V1.6 from 23. October 2020`, `20191004`.
    pub engine_version: Option<String>,
    /// The drive, as the log names it.
    pub drive: Option<String>,
    /// The read offset correction it says it used, in samples.
    pub read_offset: Option<i32>,
    /// Its TOC, when it has one.
    pub toc: Option<DiscToc>,
    /// A range rip: one file for the whole disc, so its tracks can't be
    /// checked one by one.
    pub range: bool,
    /// Each track it lists, in order.
    pub tracks: Vec<LogTrack>,
}

/// What a log claims about one track.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogTrack {
    pub number: u8,
    /// The test pass's CRC32, if it made one.
    pub test_crc: Option<u32>,
    /// The copy's CRC32: of the audio as written to the file.
    pub copy_crc: Option<u32>,
    /// The copy's CRC32 leaving out zero samples, where the log has one.
    pub copy_crc_skip_zero: Option<u32>,
    /// What it says AccurateRip said.
    pub accuraterip: Option<LogAccurateRip>,
    /// It reports read errors, suspicious positions, or a damaged sector.
    pub errors: bool,
}

/// What a log says AccurateRip said about a track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct LogAccurateRip {
    pub accurate: bool,
    /// How many rips it says agreed.
    pub confidence: Option<u32>,
    /// The line, as the log has it.
    pub text: String,
}

impl RipLog {
    /// The MusicBrainz disc ID of its TOC, and the TOC as MusicBrainz's
    /// `toc` parameter takes it.
    pub fn disc_id(&self) -> Option<(String, String)> {
        disc_id(self.toc.as_ref()?)
    }

    pub fn track(&self, number: u8) -> Option<&LogTrack> {
        self.tracks.iter().find(|track| track.number == number)
    }
}

/// The MusicBrainz disc ID and `toc` of `toc`, if it describes a disc.
pub fn disc_id(toc: &DiscToc) -> Option<(String, String)> {
    let audio: Vec<u32> = toc
        .tracks
        .iter()
        .filter(|track| !track.data)
        .map(|track| track.start + 150)
        .collect();
    let data = toc
        .tracks
        .iter()
        .find(|track| track.data)
        .map(|track| track.start + 150);
    let toc = cdtoc::Toc::from_parts(audio, data, toc.lead_out + 150).ok()?;
    let id = toc.musicbrainz_id().to_string();
    // MusicBrainz's `toc`: first, last, where the audio ends, each start.
    let numbers = toc.audio_sectors();
    let end = toc.audio_leadout();
    let mut parts = vec!["1".to_owned(), numbers.len().to_string(), end.to_string()];
    parts.extend(numbers.iter().map(u32::to_string));
    Some((id, parts.join("+")))
}

/// The sector count from which a gap before a last track is a session's.
const SESSION_GAP: u32 = 11_250;

/// What the log `text` (the file named `name`) claims, if it is a log or
/// report this reads.
pub fn parse(name: &str, text: &str) -> Option<RipLog> {
    let lower = name.to_ascii_lowercase();
    let head: String = text.chars().take(4096).collect();
    if lower.ends_with(".accurip") || head.contains("[CUETools log") {
        return Some(cuetools(text));
    }
    if head.contains("Exact Audio Copy") || head.contains("EAC extraction logfile") {
        return Some(eac_or_xld(text, Engine::Eac));
    }
    if head.contains("X Lossless Decoder") || head.contains("XLD extraction logfile") {
        return Some(eac_or_xld(text, Engine::Xld));
    }
    if head.contains("whipper") || head.contains("morituri") {
        return Some(whipper(text));
    }
    if head.contains("dBpoweramp") {
        return Some(dbpoweramp(text));
    }
    None
}

/// Eight hex digits.
fn crc(value: &str) -> Option<u32> {
    let value = value.trim().trim_matches(['[', ']']);
    (value.len() == 8)
        .then(|| u32::from_str_radix(value, 16).ok())
        .flatten()
}

/// The value after the first `:` of `line`, trimmed.
fn after_colon(line: &str) -> Option<&str> {
    line.split_once(':').map(|(_, value)| value.trim())
}

/// The first integer in `value`, with its sign.
fn integer(value: &str) -> Option<i32> {
    let start = value.find(|c: char| c.is_ascii_digit() || c == '-' || c == '+')?;
    let rest = &value[start..];
    let end = rest[1..]
        .find(|c: char| !c.is_ascii_digit())
        .map_or(rest.len(), |end| end + 1);
    rest[..end].trim_start_matches('+').parse().ok()
}

/// A TOC from (number, start, end) rows, a CD-Extra's data track told by
/// the session gap before it.
fn toc(rows: &[(u8, u32, u32)]) -> Option<DiscToc> {
    let last = rows.last()?;
    let mut tracks: Vec<TocEntry> = rows
        .iter()
        .map(|&(number, start, _)| TocEntry {
            number,
            start,
            data: false,
        })
        .collect();
    if rows.len() > 1 {
        let before = rows[rows.len() - 2];
        if last.1 >= before.2 + SESSION_GAP {
            tracks.last_mut().expect("rows").data = true;
        }
    }
    Some(DiscToc {
        tracks,
        lead_out: last.2 + 1,
    })
}

/// A TOC table's row: `  1  |  0:00.00 |  4:05.32 |  0  |  18406`.
fn toc_row(line: &str) -> Option<(u8, u32, u32)> {
    let cells: Vec<&str> = line.split('|').map(str::trim).collect();
    if cells.len() < 5 {
        return None;
    }
    let number = cells[0].parse().ok()?;
    let start = cells[3].parse().ok()?;
    let end = cells[4].parse().ok()?;
    (end >= start).then_some((number, start, end))
}

/// A track section's heading: `Track  1` (EAC), `Track 01` (XLD).
fn track_heading(line: &str) -> Option<u8> {
    let rest = line.trim().strip_prefix("Track")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    rest.trim().parse().ok()
}

fn eac_or_xld(text: &str, engine: Engine) -> RipLog {
    let mut log = RipLog {
        engine: Some(engine),
        ..RipLog::default()
    };
    let mut rows = Vec::new();
    let mut track: Option<LogTrack> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if log.engine_version.is_none() {
            if let Some(rest) = trimmed.strip_prefix("Exact Audio Copy ") {
                log.engine_version = Some(rest.trim().to_owned());
            } else if let Some(rest) = trimmed.strip_prefix("X Lossless Decoder version ") {
                log.engine_version = Some(rest.trim().to_owned());
            }
        }
        if trimmed.starts_with("Used drive") && log.drive.is_none() {
            log.drive = after_colon(trimmed).map(|drive| {
                // EAC: `PLEXTOR DVDR PX-716A  Adapter: 1  ID: 0`.
                drive
                    .split("Adapter:")
                    .next()
                    .unwrap_or(drive)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            });
        }
        if trimmed.starts_with("Read offset correction") && log.read_offset.is_none() {
            log.read_offset = after_colon(trimmed).and_then(integer);
        }
        if trimmed.starts_with("Range status and errors") {
            log.range = true;
        }
        if track.is_none()
            && let Some(row) = toc_row(trimmed)
        {
            rows.push(row);
            continue;
        }
        if let Some(number) = track_heading(trimmed) {
            if let Some(done) = track.take() {
                log.tracks.push(done);
            }
            track = Some(LogTrack {
                number,
                ..LogTrack::default()
            });
            continue;
        }
        let Some(current) = track.as_mut() else {
            continue;
        };
        // EAC.
        if let Some(rest) = trimmed.strip_prefix("Test CRC") {
            current.test_crc = crc(rest);
        } else if let Some(rest) = trimmed.strip_prefix("Copy CRC") {
            current.copy_crc = crc(rest);
        // XLD.
        } else if trimmed.starts_with("CRC32 hash (test run)") {
            current.test_crc = after_colon(trimmed).and_then(crc);
        } else if trimmed.starts_with("CRC32 hash (skip zero)") {
            current.copy_crc_skip_zero = after_colon(trimmed).and_then(crc);
        } else if trimmed.starts_with("CRC32 hash") {
            current.copy_crc = after_colon(trimmed).and_then(crc);
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("accurately ripped") {
            current.accuraterip = Some(LogAccurateRip {
                accurate: true,
                confidence: lower
                    .split("confidence")
                    .nth(1)
                    .and_then(integer)
                    .map(|c| c.unsigned_abs()),
                text: trimmed.trim_start_matches("->").to_owned(),
            });
        } else if lower.contains("cannot be verified as accurate")
            || lower.contains("may not be accurate")
            || lower.contains("not present in accuraterip")
        {
            current.accuraterip = Some(LogAccurateRip {
                accurate: false,
                confidence: None,
                text: trimmed.trim_start_matches("->").to_owned(),
            });
        }
        if lower.starts_with("suspicious position")
            || lower.starts_with("timing problem")
            || lower.starts_with("missing samples")
            || (lower.starts_with("read error") && !lower.ends_with(": 0"))
            || (lower.starts_with("damaged sector count") && !lower.ends_with(": 0"))
        {
            current.errors = true;
        }
    }
    if let Some(done) = track.take() {
        log.tracks.push(done);
    }
    log.toc = toc(&rows);
    log
}

fn whipper(text: &str) -> RipLog {
    let mut log = RipLog {
        engine: Some(Engine::Whipper),
        ..RipLog::default()
    };
    #[derive(PartialEq)]
    enum Section {
        None,
        Toc,
        Tracks,
    }
    let mut section = Section::None;
    let mut rows: Vec<(u8, u32, u32)> = Vec::new();
    let mut number: Option<u8> = None;
    let mut track: Option<LogTrack> = None;
    let mut accuraterip_found: Option<bool> = None;
    for line in text.lines() {
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();
        // Whipper puts a blank line after each entry of `TOC:` and
        // `Tracks:` (#579): it ends nothing.
        if trimmed.is_empty() {
            continue;
        }
        if indent == 0 {
            if let Some(done) = track.take() {
                log.tracks.push(done);
            }
            section = match trimmed {
                "TOC:" => Section::Toc,
                "Tracks:" => Section::Tracks,
                _ => Section::None,
            };
            if let Some(rest) = trimmed.strip_prefix("Log created by:") {
                log.engine_version = rest.split_whitespace().nth(1).map(str::to_owned);
            }
            continue;
        }
        if trimmed.starts_with("Drive:") && log.drive.is_none() {
            log.drive = after_colon(trimmed).map(str::to_owned);
        }
        if trimmed.starts_with("Read offset correction") {
            log.read_offset = after_colon(trimmed).and_then(integer);
        }
        // `  1:` opens a track in either section.
        if indent == 2
            && let Some(n) = trimmed.strip_suffix(':').and_then(|n| n.parse().ok())
        {
            number = Some(n);
            if section == Section::Tracks {
                if let Some(done) = track.take() {
                    log.tracks.push(done);
                }
                track = Some(LogTrack {
                    number: n,
                    ..LogTrack::default()
                });
            }
            continue;
        }
        let value = after_colon(trimmed).unwrap_or("");
        match section {
            Section::Toc => {
                let Some(n) = number else { continue };
                if trimmed.starts_with("Start sector:") {
                    if let Ok(start) = value.parse() {
                        rows.push((n, start, start));
                    }
                } else if trimmed.starts_with("End sector:")
                    && let (Some(row), Ok(end)) = (rows.last_mut(), value.parse::<u32>())
                    && row.0 == n
                {
                    row.2 = end;
                }
            }
            Section::Tracks => {
                let Some(current) = track.as_mut() else {
                    continue;
                };
                if trimmed.starts_with("Test CRC:") {
                    current.test_crc = crc(value);
                } else if trimmed.starts_with("Copy CRC:") {
                    current.copy_crc = crc(value);
                } else if trimmed.starts_with("Result:") {
                    let lower = value.to_ascii_lowercase();
                    accuraterip_found = Some(lower.contains("exact match"));
                    let accurate = lower.contains("exact match");
                    if current.accuraterip.as_ref().is_none_or(|ar| !ar.accurate) {
                        current.accuraterip = Some(LogAccurateRip {
                            accurate,
                            confidence: None,
                            text: value.to_owned(),
                        });
                    }
                } else if trimmed.starts_with("Confidence:")
                    && accuraterip_found == Some(true)
                    && let Some(ar) = current.accuraterip.as_mut()
                    && ar.confidence.is_none()
                {
                    ar.confidence = integer(value).map(|c| c.unsigned_abs());
                }
            }
            Section::None => {}
        }
    }
    if let Some(done) = track.take() {
        log.tracks.push(done);
    }
    log.toc = toc(&rows);
    log
}

fn dbpoweramp(text: &str) -> RipLog {
    let mut log = RipLog {
        engine: Some(Engine::Dbpoweramp),
        ..RipLog::default()
    };
    let mut rows = Vec::new();
    let mut track: Option<LogTrack> = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("dBpoweramp ")
            && log.engine_version.is_none()
        {
            log.engine_version = Some(rest.trim().to_owned());
        }
        if (trimmed.starts_with("Drive:") || trimmed.starts_with("Drive :")) && log.drive.is_none()
        {
            log.drive = after_colon(trimmed).map(str::to_owned);
        }
        if trimmed.to_ascii_lowercase().starts_with("read offset") && log.read_offset.is_none() {
            log.read_offset = after_colon(trimmed).and_then(integer);
        }
        // `Track 1:  Ripped LBA 0 to 18406 (4:05) in 0:28. Filename: …`.
        if let Some(rest) = trimmed.strip_prefix("Track ")
            && let Some((number, rest)) = rest.split_once(':')
            && let Ok(number) = number.trim().parse::<u8>()
        {
            if let Some(done) = track.take() {
                log.tracks.push(done);
            }
            if let Some(range) = rest.split("LBA").nth(1) {
                let mut numbers = range
                    .split_whitespace()
                    .filter_map(|word| word.parse::<u32>().ok());
                if let (Some(start), Some(end)) = (numbers.next(), numbers.next()) {
                    rows.push((number, start, end));
                }
            }
            track = Some(LogTrack {
                number,
                ..LogTrack::default()
            });
            continue;
        }
        let Some(current) = track.as_mut() else {
            continue;
        };
        let lower = trimmed.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("accuraterip:") {
            current.accuraterip = Some(LogAccurateRip {
                accurate: rest.trim_start().starts_with("accurate"),
                confidence: rest
                    .split("confidence")
                    .nth(1)
                    .and_then(integer)
                    .map(|c| c.unsigned_abs()),
                text: trimmed.to_owned(),
            });
        }
        if let Some(rest) = trimmed.strip_prefix("CRC32:") {
            current.copy_crc = rest.split_whitespace().next().and_then(crc);
        }
        if lower.contains("secure: no") || lower.contains("insecure") {
            current.errors = true;
        }
    }
    if let Some(done) = track.take() {
        log.tracks.push(done);
    }
    log.toc = toc(&rows);
    log
}

fn cuetools(text: &str) -> RipLog {
    let mut log = RipLog {
        engine: Some(Engine::Cuetools),
        ..RipLog::default()
    };
    if let Some(version) = text
        .lines()
        .next()
        .and_then(|line| line.split("Version:").nth(1))
    {
        log.engine_version = Some(version.trim().trim_end_matches(']').trim().to_owned());
    }
    let mut tracks: std::collections::BTreeMap<u8, LogTrack> = Default::default();
    for line in text.lines() {
        let trimmed = line.trim();
        let mut words = trimmed.split_whitespace();
        let Some(number) = words.next().and_then(|word| word.parse::<u8>().ok()) else {
            continue;
        };
        let track = tracks.entry(number).or_insert_with(|| LogTrack {
            number,
            ..LogTrack::default()
        });
        let rest = &trimmed[trimmed.find(char::is_whitespace).unwrap_or(0)..];
        let lower = rest.to_ascii_lowercase();
        if lower.contains("accurately ripped") {
            // ` 01     [abcdef01|12345678] (05+03/10) Accurately ripped`.
            let confidence = rest
                .split('(')
                .nth(1)
                .and_then(|inside| inside.split('/').next())
                .map(|sum| {
                    sum.split('+')
                        .filter_map(integer)
                        .map(|c| c.unsigned_abs())
                        .sum()
                });
            track.accuraterip = Some(LogAccurateRip {
                accurate: true,
                confidence,
                text: rest.trim().to_owned(),
            });
        } else if lower.contains("differs") || lower.contains("no match") {
            track.accuraterip = Some(LogAccurateRip {
                accurate: false,
                confidence: None,
                text: rest.trim().to_owned(),
            });
        } else {
            // ` 01  98.0 [11111111] [22222222]`: the CRC32 table.
            let crcs: Vec<u32> = rest
                .split_whitespace()
                .filter(|word| word.starts_with('['))
                .filter_map(crc)
                .collect();
            if let [copy, skip_zero, ..] = crcs[..] {
                track.copy_crc = Some(copy);
                track.copy_crc_skip_zero = Some(skip_zero);
            }
        }
    }
    log.tracks = tracks.into_values().collect();
    log
}

/// What a cue sheet says about how a disc was ripped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Cue {
    pub tracks: u32,
    pub files: u32,
    /// Track 1 has audio before it (`INDEX 00` before its `INDEX 01`, or an
    /// `INDEX 01` past the start of a disc image): a hidden track one.
    pub htoa: bool,
}

/// What the cue sheet `text` says.
pub fn cue(text: &str) -> Cue {
    let mut cue = Cue::default();
    let mut track = 0u32;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        match words.as_slice() {
            ["FILE", ..] => cue.files += 1,
            ["TRACK", number, ..] => {
                cue.tracks += 1;
                track = number.parse().unwrap_or(0);
            }
            ["INDEX", "00", _] if track == 1 => cue.htoa = true,
            ["INDEX", "01", at] if track == 1 && *at != "00:00:00" && cue.files == 1 => {
                cue.htoa = true
            }
            _ => {}
        }
    }
    cue
}

#[cfg(test)]
mod tests {
    use super::*;

    const EAC: &str = "Exact Audio Copy V1.6 from 23. October 2020

EAC extraction logfile from 1. January 2021, 12:00

The Example Ensemble / First Light

Used drive  : EXAMPLE DVD-RW DV-1000   Adapter: 1  ID: 0

Read mode               : Secure
Read offset correction                      : 6

TOC of the extracted CD

     Track |   Start  |  Length  | Start sector | End sector
    ---------------------------------------------------------
        1  |  0:00.00 |  0:00.30 |         0    |        29
        2  |  0:00.30 |  0:00.30 |        30    |        59
        3  | 10:00.00 |  0:10.00 |     11520    |     12269

Track  1

     Filename C:\\Music\\01 Morning.wav

     Peak level 50.0 %
     Test CRC 1A2B3C4D
     Copy CRC 1A2B3C4D
     Accurately ripped (confidence 5)  [ABCDEF01]  (AR v2)
     Copy OK

Track  2

     Filename C:\\Music\\02 Noon.wav

     Suspicious position 0:00:12
     Test CRC 11111111
     Copy CRC 22222222
     Cannot be verified as accurate (confidence 3)  [12345678], AccurateRip returned [87654321]  (AR v2)
     Copy finished
";

    #[test]
    fn an_eac_log_claims_its_toc_crcs_and_accuraterip_results() {
        let log = parse("First Light.log", EAC).unwrap();
        assert_eq!(log.engine, Some(Engine::Eac));
        assert_eq!(
            log.engine_version.as_deref(),
            Some("V1.6 from 23. October 2020")
        );
        assert_eq!(log.drive.as_deref(), Some("EXAMPLE DVD-RW DV-1000"));
        assert_eq!(log.read_offset, Some(6));
        let toc = log.toc.as_ref().unwrap();
        assert_eq!(toc.lead_out, 12270);
        assert!(
            !toc.tracks[1].data && toc.tracks[2].data,
            "a CD-Extra's data track"
        );
        assert_eq!(log.tracks.len(), 2);
        assert_eq!(log.tracks[0].copy_crc, Some(0x1A2B3C4D));
        assert_eq!(log.tracks[0].test_crc, Some(0x1A2B3C4D));
        let ar = log.tracks[0].accuraterip.as_ref().unwrap();
        assert!(ar.accurate && ar.confidence == Some(5));
        assert!(log.tracks[1].errors);
        assert!(!log.tracks[1].accuraterip.as_ref().unwrap().accurate);
        assert!(!log.tracks[0].errors);
        let (id, mb_toc) = log.disc_id().unwrap();
        assert_eq!(id.len(), 28);
        assert_eq!(
            mb_toc, "1+2+270+150+180",
            "the audio ends a session gap before the data"
        );
    }

    #[test]
    fn an_xld_log_has_its_skip_zero_crcs() {
        let text = "X Lossless Decoder version 20191004 (152.2)

XLD extraction logfile from 2021-01-01 12:00:00 +0900

Used drive : EXAMPLE BD-RE BD-10 (revision 1.00)
Read offset correction  : 667

TOC of the extracted CD
     Track |   Start  |  Length  | Start sector | End sector
    ---------------------------------------------------------
        1  | 00:00:00 | 00:00:30 |         0    |        29

Track 01
    Filename : /Music/01.flac
    CRC32 hash (test run)  : 0A0B0C0D
    CRC32 hash             : 0A0B0C0D
    CRC32 hash (skip zero) : 01020304
        ->Accurately ripped (v1+v2, confidence 2+3/5)
    No errors occurred
";
        let log = parse("rip.log", text).unwrap();
        assert_eq!(log.engine, Some(Engine::Xld));
        assert_eq!(log.read_offset, Some(667));
        assert_eq!(
            log.drive.as_deref(),
            Some("EXAMPLE BD-RE BD-10 (revision 1.00)")
        );
        assert_eq!(log.toc.unwrap().lead_out, 30);
        let track = &log.tracks[0];
        assert_eq!(
            (track.test_crc, track.copy_crc, track.copy_crc_skip_zero),
            (Some(0x0A0B0C0D), Some(0x0A0B0C0D), Some(0x01020304))
        );
        assert_eq!(track.accuraterip.as_ref().unwrap().confidence, Some(2));
    }

    #[test]
    fn a_whipper_log_is_read_as_yaml() {
        let text = "Log created by: whipper 0.9.0 (internal logger)
Ripping phase information:
  Drive: EXAMPLE DRIVE (revision 1.0)
  Read offset correction: -12
TOC:
  1:
    Start: 00:00:00
    Length: 00:00:30
    Start sector: 0
    End sector: 29
  2:
    Start: 00:00:30
    Length: 00:00:30
    Start sector: 30
    End sector: 59
Tracks:
  1:
    Filename: ./01.flac
    Test CRC: AAAAAAAA
    Copy CRC: AAAAAAAA
    AccurateRip v1:
      Result: Found, exact match
      Confidence: 4
  2:
    Copy CRC: BBBBBBBB
    AccurateRip v1:
      Result: Track not present in AccurateRip database
";
        let log = parse("x.log", text).unwrap();
        assert_eq!(log.engine, Some(Engine::Whipper));
        assert_eq!(log.engine_version.as_deref(), Some("0.9.0"));
        assert_eq!(log.read_offset, Some(-12));
        assert_eq!(log.toc.as_ref().unwrap().lead_out, 60);
        assert_eq!(log.tracks.len(), 2);
        assert_eq!(log.tracks[0].copy_crc, Some(0xAAAAAAAA));
        let ar = log.tracks[0].accuraterip.as_ref().unwrap();
        assert!(ar.accurate && ar.confidence == Some(4));
        assert!(!log.tracks[1].accuraterip.as_ref().unwrap().accurate);
        assert_eq!(log.tracks[1].test_crc, None);
    }

    #[test]
    fn a_whipper_log_is_read_past_its_blank_lines() {
        // As whipper 0.10 writes them (#579): a blank line after each
        // section, and after each entry of `TOC:` and `Tracks:`.
        let mut text = String::from(
            "Log created by: whipper 0.10.0 (internal logger)
Log creation date: 2021-01-01T12:00:00Z

Ripping phase information:
  Drive: EXAMPLE DRIVE (revision 1.0)
  Extraction engine: example-engine 1.0 libcdio 2.1.0 x86_64-pc-linux-gnu
  Defeat audio cache: true
  Read offset correction: 6
  Overread into lead-out: false
  Gap detection: cdrdao 1.2.4
  CD-R detected: false

CD metadata:
  Release:
    Artist: The Example Ensemble
    Title: First Light
  CDDB Disc ID: 1a0b0c03
  MusicBrainz Disc ID: abcdefghijklmnopqrstuvwxyz0-
  MusicBrainz lookup URL: https://musicbrainz.org/cdtoc/attach?toc=1+3+18000+150+6150+12150

TOC:
",
        );
        for (n, start, end) in [(1, 0, 5999), (2, 6000, 11999), (3, 12000, 17999)] {
            text.push_str(&format!(
                "  {n}:
    Start: 00:00:00
    Length: 01:20:00
    Start sector: {start}
    End sector: {end}

"
            ));
        }
        text.push_str("Tracks:\n");
        for n in 1..=3u32 {
            text.push_str(&format!(
                "  {n}:
    Filename: ./0{n}. Track.flac
    Pre-gap length: 00:00:02
    Peak level: 0.977142
    Pre-emphasis: false
    Extraction speed: 4.4 X
    Extraction quality: 100.00 %
    Test CRC: {n}{n}{n}{n}AAAA
    Copy CRC: {n}{n}{n}{n}AAAA
    AccurateRip v1:
      Result: Found, exact match
      Confidence: {n}
      Local CRC: 0000000{n}
      Remote CRC: 0000000{n}
    AccurateRip v2:
      Result: Found, exact match
      Confidence: 1{n}
      Local CRC: 1000000{n}
      Remote CRC: 1000000{n}
    Status: Copy OK

"
            ));
        }
        text.push_str(
            "Conclusive status report:
  AccurateRip summary: All tracks accurately ripped
  Health status: No errors occurred
  EOF: End of log

SHA-256 hash: 0123456789ABCDEF
",
        );
        let log = parse("First Light.log", &text).unwrap();
        assert_eq!(log.engine_version.as_deref(), Some("0.10.0"));
        assert_eq!(log.drive.as_deref(), Some("EXAMPLE DRIVE (revision 1.0)"));
        assert_eq!(log.read_offset, Some(6));
        let toc = log.toc.as_ref().unwrap();
        let starts: Vec<(u8, u32, bool)> = toc
            .tracks
            .iter()
            .map(|track| (track.number, track.start, track.data))
            .collect();
        assert_eq!(starts, [(1, 0, false), (2, 6000, false), (3, 12000, false)]);
        assert_eq!(toc.lead_out, 18000);
        assert_eq!(
            log.disc_id().unwrap().1,
            "1+3+18150+150+6150+12150",
            "every track's start"
        );
        let crcs: Vec<(u8, Option<u32>, Option<u32>)> = log
            .tracks
            .iter()
            .map(|track| (track.number, track.test_crc, track.copy_crc))
            .collect();
        assert_eq!(
            crcs,
            [
                (1, Some(0x1111AAAA), Some(0x1111AAAA)),
                (2, Some(0x2222AAAA), Some(0x2222AAAA)),
                (3, Some(0x3333AAAA), Some(0x3333AAAA)),
            ]
        );
        for track in &log.tracks {
            let ar = track.accuraterip.as_ref().unwrap();
            assert!(ar.accurate && ar.confidence == Some(u32::from(track.number)));
            assert!(!track.errors);
        }
    }

    #[test]
    fn a_dbpoweramp_log_and_an_accurip_report() {
        let text = "dBpoweramp Release 17 Digital Audio Extraction Log

Drive: EXAMPLE DRIVE
Read Offset: +6

Track 1:  Ripped LBA 0 to 29 (0:00) in 0:01. Filename: C:\\01.flac
  AccurateRip: Accurate (confidence 7)  [Pass 1]
  CRC32: 12345678     AccurateRip CRC: 9ABCDEF0
";
        let log = parse("rip.txt.log", text).unwrap();
        assert_eq!(log.engine, Some(Engine::Dbpoweramp));
        assert_eq!(log.read_offset, Some(6));
        assert_eq!(log.toc.as_ref().unwrap().lead_out, 30);
        assert_eq!(log.tracks[0].copy_crc, Some(0x12345678));
        assert_eq!(
            log.tracks[0].accuraterip.as_ref().unwrap().confidence,
            Some(7)
        );

        let accurip = "[CUETools log; Date: 1/1/2021; Version: 2.1.6]
[AccurateRip ID: 0000abcd-0000ef01-02030405] found.
Track   [  CRC   |   V2   ] Status
 01     [abcdef01|12345678] (05+03/10) Accurately ripped
 02     [abcdef02|12345679] (00/10) No match

Track Peak [ CRC32  ] [W/O NULL]
 --  99.9 [1A2B3C4D] [2B3C4D5E]
 01  98.0 [11111111] [22222222]
 02  97.0 [33333333] [44444444]
";
        let log = parse("disc.accurip", accurip).unwrap();
        assert_eq!(log.engine, Some(Engine::Cuetools));
        assert_eq!(log.engine_version.as_deref(), Some("2.1.6"));
        assert!(log.toc.is_none());
        assert_eq!(log.tracks.len(), 2);
        assert_eq!(
            log.tracks[0].accuraterip.as_ref().unwrap().confidence,
            Some(8)
        );
        assert_eq!(log.tracks[1].copy_crc_skip_zero, Some(0x44444444));
        assert!(!log.tracks[1].accuraterip.as_ref().unwrap().accurate);
    }

    #[test]
    fn other_text_is_no_log_and_cues_say_their_layout() {
        assert_eq!(parse("notes.log", "Just some notes"), None);
        let per_track = "FILE \"01.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 00 00:00:00\n    INDEX 01 00:02:00\nFILE \"02.wav\" WAVE\n  TRACK 02 AUDIO\n    INDEX 01 00:00:00\n";
        assert_eq!(
            cue(per_track),
            Cue {
                tracks: 2,
                files: 2,
                htoa: true
            }
        );
    }
}
