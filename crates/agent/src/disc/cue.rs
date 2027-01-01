//! Cue sheets, as far as the fake reader needs them: one file holding the
//! whole disc from sector 0, its tracks' indexes, and the MCN and ISRCs.
//! Writing the cue sheet of a Rip is #51's.

use super::{Codes, SECTORS_PER_SECOND, TocTrack, TrackKind};

/// What a cue sheet says about a disc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CueSheet {
    /// The file the disc is in, as the `FILE` line names it.
    pub file: String,
    pub tracks: Vec<TocTrack>,
    pub codes: Codes,
}

/// Parse a cue sheet. Only a single `FILE` is supported, and no `PREGAP` or
/// `POSTGAP` (silence that isn't in the file). `TITLE`, `PERFORMER` and
/// `SONGWRITER` are the disc's CD-TEXT, before the first `TRACK`, and the
/// track's after it; lines it has no use for, such as `REM`, are skipped.
pub fn parse(text: &str) -> Result<CueSheet, String> {
    let mut file = None;
    let mut tracks: Vec<TocTrack> = Vec::new();
    let mut codes = Codes::default();
    // The index 01 of the track being read, which every track needs.
    let mut started = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let at = |message: String| format!("line {}: {message}", number + 1);
        let words = words(line);
        let Some((command, arguments)) = words.split_first() else {
            continue;
        };
        let argument = |index: usize| {
            arguments
                .get(index)
                .map(String::as_str)
                .ok_or_else(|| at(format!("{command} needs more arguments")))
        };
        match command.to_ascii_uppercase().as_str() {
            "FILE" => {
                if file.is_some() {
                    return Err(at("only one FILE is supported".to_owned()));
                }
                if !argument(1)?.eq_ignore_ascii_case("WAVE") {
                    return Err(at("the FILE must be WAVE".to_owned()));
                }
                file = Some(argument(0)?.to_owned());
            }
            "TRACK" => {
                if file.is_none() {
                    return Err(at("TRACK before FILE".to_owned()));
                }
                let track: u8 = argument(0)?
                    .parse()
                    .map_err(|_| at(format!("bad track number {:?}", arguments[0])))?;
                let kind = match argument(1)?.to_ascii_uppercase().as_str() {
                    "AUDIO" => TrackKind::Audio,
                    "MODE1/2352" | "MODE2/2352" => TrackKind::Data,
                    other => return Err(at(format!("unsupported track type {other}"))),
                };
                tracks.push(TocTrack {
                    number: track,
                    start: 0,
                    kind,
                    pre_emphasis: false,
                    pregap: None,
                });
                started.push(false);
            }
            "INDEX" => {
                let Some(track) = tracks.last_mut() else {
                    return Err(at("INDEX before TRACK".to_owned()));
                };
                let index: u8 = argument(0)?
                    .parse()
                    .map_err(|_| at(format!("bad index number {:?}", arguments[0])))?;
                let position = msf(argument(1)?).map_err(at)?;
                match index {
                    0 => track.pregap = Some(position),
                    1 => {
                        track.start = position;
                        *started.last_mut().expect("a track") = true;
                    }
                    // Indexes within a track don't move it.
                    _ => {}
                }
            }
            "ISRC" => {
                let Some(track) = tracks.last() else {
                    return Err(at("ISRC before TRACK".to_owned()));
                };
                codes.isrcs.insert(track.number, argument(0)?.to_owned());
            }
            "CATALOG" => codes.mcn = Some(argument(0)?.to_owned()),
            field @ ("TITLE" | "PERFORMER" | "SONGWRITER") => {
                let value = argument(0)?.to_owned();
                let text = codes.cd_text.get_or_insert_with(Default::default);
                let fields = match tracks.last() {
                    Some(track) => text.tracks.entry(track.number).or_default(),
                    None => &mut text.album,
                };
                let slot = match field {
                    "TITLE" => &mut fields.title,
                    "PERFORMER" => &mut fields.performer,
                    _ => &mut fields.songwriter,
                };
                *slot = Some(value);
            }
            "FLAGS" => {
                let Some(track) = tracks.last_mut() else {
                    return Err(at("FLAGS before TRACK".to_owned()));
                };
                track.pre_emphasis = arguments
                    .iter()
                    .any(|flag| flag.eq_ignore_ascii_case("PRE"));
            }
            "PREGAP" | "POSTGAP" => {
                return Err(at(format!(
                    "{command} isn't supported: put the silence in the file"
                )));
            }
            _ => {}
        }
    }
    let file = file.ok_or("there is no FILE")?;
    if let Some(index) = started.iter().position(|started| !started) {
        return Err(format!("track {} has no INDEX 01", tracks[index].number));
    }
    Ok(CueSheet {
        file,
        tracks,
        codes,
    })
}

/// A position as `mm:ss:ff`, in sectors.
fn msf(text: &str) -> Result<u32, String> {
    let bad = || format!("bad position {text:?}: it should be mm:ss:ff");
    let mut parts = text
        .split(':')
        .map(|part| part.parse::<u32>().map_err(|_| bad()));
    let (Some(minutes), Some(seconds), Some(frames), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(bad());
    };
    let (minutes, seconds, frames) = (minutes?, seconds?, frames?);
    if seconds >= 60 || frames >= SECTORS_PER_SECOND {
        return Err(bad());
    }
    Ok((minutes * 60 + seconds) * SECTORS_PER_SECOND + frames)
}

/// A line's words, with `"quoted words"` as one.
fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut chars = line.trim().chars().peekable();
    while let Some(&next) = chars.peek() {
        if next.is_whitespace() {
            chars.next();
        } else if next == '"' {
            chars.next();
            let word: String = chars.by_ref().take_while(|&c| c != '"').collect();
            words.push(word);
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                word.push(c);
                chars.next();
            }
            words.push(word);
        }
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cue_sheet_gives_tracks_and_codes() {
        let sheet = parse(
            "REM GENRE Test\r\n\
             CATALOG 0602567890123\r\n\
             PERFORMER \"Someone\"\r\n\
             FILE \"my disc.wav\" WAVE\r\n\
             \x20 TRACK 01 AUDIO\r\n\
             \x20   TITLE \"One\"\r\n\
             \x20   ISRC GBAYE0000001\r\n\
             \x20   INDEX 00 00:00:00\r\n\
             \x20   INDEX 01 00:02:10\r\n\
             \x20 TRACK 02 AUDIO\r\n\
             \x20   FLAGS DCP PRE\r\n\
             \x20   INDEX 00 01:00:00\r\n\
             \x20   INDEX 01 01:02:00\r\n\
             \x20   INDEX 02 01:30:00\r\n\
             \x20 TRACK 03 MODE1/2352\r\n\
             \x20   INDEX 01 10:00:74\r\n",
        )
        .unwrap();
        assert_eq!(sheet.file, "my disc.wav");
        assert_eq!(sheet.codes.mcn.as_deref(), Some("0602567890123"));
        assert_eq!(
            sheet.codes.isrcs.into_iter().collect::<Vec<_>>(),
            [(1, "GBAYE0000001".to_owned())]
        );
        assert_eq!(
            sheet.tracks,
            [
                TocTrack {
                    number: 1,
                    start: 160,
                    kind: TrackKind::Audio,
                    pre_emphasis: false,
                    pregap: Some(0),
                },
                TocTrack {
                    number: 2,
                    start: 62 * 75,
                    kind: TrackKind::Audio,
                    pre_emphasis: true,
                    pregap: Some(60 * 75),
                },
                TocTrack {
                    number: 3,
                    start: 600 * 75 + 74,
                    kind: TrackKind::Data,
                    pre_emphasis: false,
                    pregap: None,
                },
            ]
        );
    }

    #[test]
    fn titles_and_performers_are_its_cd_text() {
        let sheet = parse(
            "CATALOG 1234567890128\nTITLE \"Made-up Tones\"\nPERFORMER \"Nobody\"\n\
             FILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"Tone 1\"\n    \
             SONGWRITER \"Somebody\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    \
             INDEX 01 00:10:00\n",
        )
        .unwrap();
        let text = sheet.codes.cd_text.unwrap();
        assert_eq!(text.album.title.as_deref(), Some("Made-up Tones"));
        assert_eq!(text.album.performer.as_deref(), Some("Nobody"));
        assert_eq!(text.tracks[&1].title.as_deref(), Some("Tone 1"));
        assert_eq!(text.tracks[&1].songwriter.as_deref(), Some("Somebody"));
        assert!(!text.tracks.contains_key(&2));
        let plain = parse("FILE \"disc.wav\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n");
        assert_eq!(plain.unwrap().codes.cd_text, None);
    }

    #[test]
    fn what_the_fake_can_t_play_is_refused() {
        let error = |text: &str| parse(text).unwrap_err();
        assert!(error("TRACK 01 AUDIO\n").contains("TRACK before FILE"));
        assert!(error("FILE a.wav WAVE\nFILE b.wav WAVE\n").contains("only one FILE"),);
        assert!(error("FILE a.bin BINARY\n").contains("must be WAVE"));
        assert!(error("FILE a.wav WAVE\nTRACK 01 AUDIO\n").contains("no INDEX 01"));
        assert!(
            error("FILE a.wav WAVE\nTRACK 01 AUDIO\nPREGAP 00:02:00\n")
                .contains("PREGAP isn't supported")
        );
        assert!(
            error("FILE a.wav WAVE\nTRACK 01 AUDIO\nINDEX 01 00:60:00\n")
                .starts_with("line 3: bad position")
        );
        assert!(error("FILE a.wav WAVE\nTRACK 01 CDG\n").contains("unsupported track type"));
        assert_eq!(error(""), "there is no FILE");
    }
}
