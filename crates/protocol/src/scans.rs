//! Scans: walking a Media library's tree for what is in it (GLOSSARY:
//! Scan). A Scan is a job with one [`Operation::Scan`](crate::Operation::Scan),
//! so it waits its turn behind the library's other jobs and nothing moves
//! files under it while it runs.
//!
//! 1. While it walks, the Agent sends the files it finds in
//!    [`ScanBatch`]es (`AgentMessage::ScanFiles`), each at most
//!    [`BATCH_FILES`] files and about [`BATCH_BYTES`] of JSON. The server
//!    stores them as they come.
//! 2. The operation ends `done` with a [`ScanSummary`]: how many files it
//!    sent. The server reconciles the library with what it heard only if
//!    that is every file: a batch lost with a connection would otherwise
//!    look like files that are gone.
//!
//! Batches aren't sent again after a reconnect, unlike a job's progress: a
//! Scan cut off is run again from the start.
//!
//! **What every Scan skips**, whatever the library says ([`skipped`]): any
//! name starting with `.` (Discurator's own `.discurator-*` folders, macOS's
//! `.DS_Store` and `._*`, other hidden files), `Thumbs.db`, `desktop.ini`
//! and Synology's `@eaDir`, and symbolic links, which aren't followed. A
//! library's **Excluded paths** ([`Excluded`]) are skipped too.

use serde::{Deserialize, Serialize};

use crate::{FileHashes, JobId, VorbisComment};

/// The most files in one [`ScanBatch`].
pub const BATCH_FILES: usize = 200;

/// About the most JSON one [`ScanBatch`] comes to: the Agent sends a batch
/// once it has this much, so with [`TAG_VALUE_MAX_BYTES`] and
/// [`TAGS_MAX`] a batch stays well under
/// [`MAX_MESSAGE_BYTES`](crate::MAX_MESSAGE_BYTES).
pub const BATCH_BYTES: usize = 1 << 20;

/// The longest tag value a Scan reports, in bytes of UTF-8: longer ones
/// (lyrics, say) are cut at a character boundary.
pub const TAG_VALUE_MAX_BYTES: usize = 2048;

/// The most tag values a Scan reports of one file.
pub const TAGS_MAX: usize = 200;

/// Some of the files a Scan found (`AgentMessage::ScanFiles`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanBatch {
    /// The Scan's job.
    pub job_id: JobId,
    /// Its `scan` operation's index.
    pub operation: u32,
    pub files: Vec<ScannedFile>,
}

/// One file a Scan found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScannedFile {
    /// Relative to the scan's `path`, its levels joined with `/`.
    pub path: String,
    pub hashes: FileHashes,
    /// When it was last modified, in milliseconds since 1970, if the
    /// filesystem says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<i64>,
    /// An audio file's tags, by their Vorbis comment names (`ALBUM`,
    /// `ALBUMARTIST`, `MUSICBRAINZ_ALBUMID`), whatever format it is in; a
    /// repeated name is several values. Pictures are left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<VorbisComment>,
    /// An audio file's properties, as its headers say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<AudioProperties>,
    /// The text of a rip log, cue sheet or AccurateRip report (`.log`,
    /// `.cue`, `.accurip`) of at most [`TEXT_MAX_BYTES`], decoded from
    /// UTF-8, UTF-16 (by its byte order mark) or else Windows-1252.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether the Agent could rewrite, move and trash it: each replaces or
    /// removes its entry in its folder, so this is whether the Agent may
    /// change that folder's entries (write and search it, and, in a folder
    /// with the sticky bit, own the file or the folder). Checked without
    /// changing anything. `None` from an Agent that doesn't say (before
    /// 1.7), which the server records as not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writable: Option<bool>,
}

/// The largest rip log, cue sheet or AccurateRip report a Scan reads the
/// text of, in bytes as stored: rip logs are a few kilobytes.
pub const TEXT_MAX_BYTES: usize = 256 * 1024;

/// The extensions of the files a Scan reads the text of.
pub const TEXT_EXTENSIONS: &[&str] = &["log", "cue", "accurip"];

/// What an audio file's headers say about its audio.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioProperties {
    /// How long it plays.
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bits_per_sample: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channels: Option<u8>,
    /// Its audio bitrate, in kbit/s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bitrate_kbps: Option<u32>,
    /// Whether its codec is lossless (FLAC, ALAC, APE, WavPack, WAV…), when
    /// the Agent can tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lossless: Option<bool>,
}

/// What a `scan` sent ([`crate::OperationOutcome::Done`]'s `scanned`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ScanSummary {
    /// The files, in every batch.
    pub files: u64,
    /// Their sizes, added up.
    pub bytes: u64,
    /// With `list_only`: a hash over every file's path, size and times, which
    /// is another one once a file was added, removed, renamed or written to,
    /// even by a program that puts its modification time back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub listing: Option<crate::Sha256>,
}

/// Whether every Scan skips a file or folder named `name`, whatever the
/// library says: see the module docs.
pub fn skipped(name: &str) -> bool {
    name.starts_with('.')
        || name.eq_ignore_ascii_case("Thumbs.db")
        || name.eq_ignore_ascii_case("desktop.ini")
        || name == "@eaDir"
}

/// A library's Excluded paths: the parts of its tree Scans and verify
/// skip. Each is a glob relative to the root, its levels separated by `/`:
/// `*` is any run of characters within a level, `?` any one character, and
/// `**` as a whole level any number of levels. A pattern excludes what it
/// matches and everything inside it, so `Audiobooks/` (a trailing `/` is
/// allowed, and so is a leading one) excludes that folder and its contents,
/// and `**/_Incoming` every folder of that name. Matching is case-sensitive,
/// as Linux's filesystems are.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Excluded {
    patterns: Vec<Vec<String>>,
}

/// The most Excluded paths a library has.
pub const EXCLUDED_MAX: usize = 100;

/// The longest Excluded path, in bytes.
pub const EXCLUDED_MAX_BYTES: usize = 1024;

impl Excluded {
    /// The patterns `patterns`, each checked. `Err` says what is wrong with
    /// the first that isn't one: empty, `.` or `..` levels, an empty level
    /// in the middle, a control character, too long, or too many.
    pub fn parse(patterns: &[String]) -> Result<Self, String> {
        if patterns.len() > EXCLUDED_MAX {
            return Err(format!("at most {EXCLUDED_MAX} Excluded paths"));
        }
        let mut parsed = Vec::with_capacity(patterns.len());
        for pattern in patterns {
            parsed.push(Self::pattern(pattern)?);
        }
        Ok(Self { patterns: parsed })
    }

    /// One pattern, normalised: see [`Excluded::normalise`].
    fn pattern(pattern: &str) -> Result<Vec<String>, String> {
        if pattern.len() > EXCLUDED_MAX_BYTES {
            return Err(format!(
                "the Excluded path {pattern:?} is longer than {EXCLUDED_MAX_BYTES} bytes"
            ));
        }
        if pattern.chars().any(char::is_control) {
            return Err(format!(
                "the Excluded path {pattern:?} has control characters"
            ));
        }
        let trimmed = pattern.trim_start_matches('/').trim_end_matches('/');
        if trimmed.is_empty() {
            return Err(format!(
                "the Excluded path {pattern:?} is empty: it would exclude the whole Media library"
            ));
        }
        let levels: Vec<String> = trimmed.split('/').map(str::to_owned).collect();
        if let Some(level) = levels
            .iter()
            .find(|level| level.is_empty() || *level == "." || *level == "..")
        {
            return Err(format!(
                "the Excluded path {pattern:?} has a level {level:?}: give each folder by name"
            ));
        }
        if levels.iter().all(|level| level == "**") {
            return Err(format!(
                "the Excluded path {pattern:?} would exclude the whole Media library"
            ));
        }
        Ok(levels)
    }

    /// `pattern` as it is kept: without a leading or trailing `/`. `Err` as
    /// for [`Excluded::parse`].
    pub fn normalise(pattern: &str) -> Result<String, String> {
        Self::pattern(pattern).map(|levels| levels.join("/"))
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Whether `path`, relative to the root (`Audiobooks/Some Book/01.mp3`),
    /// is excluded: some pattern matches it or a folder it is in.
    pub fn excludes(&self, path: &str) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
        let levels: Vec<&str> = path.split('/').filter(|level| !level.is_empty()).collect();
        self.patterns
            .iter()
            .any(|pattern| (1..=levels.len()).any(|n| matches_levels(pattern, &levels[..n])))
    }
}

/// Whether the pattern's levels match `levels` exactly.
fn matches_levels(pattern: &[String], levels: &[&str]) -> bool {
    match pattern.split_first() {
        None => levels.is_empty(),
        Some((first, rest)) if first == "**" => {
            (0..=levels.len()).any(|skip| matches_levels(rest, &levels[skip..]))
        }
        Some((first, rest)) => match levels.split_first() {
            Some((level, others)) => matches_level(first, level) && matches_levels(rest, others),
            None => false,
        },
    }
}

/// Whether the glob `pattern` (`*` and `?`) matches one level, `name`.
fn matches_level(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    // The classic two-pointer match, backtracking to the last `*`.
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == name[n]) {
            p += 1;
            n += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, n));
            p += 1;
        } else if let Some((star_p, star_n)) = star {
            p = star_p + 1;
            n = star_n + 1;
            star = Some((star_p, star_n + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::{AgentMessage, Sha256};

    fn excluded(patterns: &[&str]) -> Excluded {
        Excluded::parse(&patterns.iter().map(|p| (*p).to_owned()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn a_pattern_excludes_what_it_matches_and_everything_inside() {
        let ex = excluded(&[
            "Audiobooks/",
            "/_Incoming",
            "**/Samples",
            "Various/*/Bonus?",
        ]);
        assert!(ex.excludes("Audiobooks"));
        assert!(ex.excludes("Audiobooks/A Book/01.mp3"));
        assert!(!ex.excludes("Audiobooks2/01.mp3"));
        assert!(!ex.excludes("Music/Audiobooks/01.mp3"));
        assert!(ex.excludes("_Incoming/x.flac"));
        assert!(ex.excludes("Samples/x.wav"));
        assert!(ex.excludes("Artist/Album/Samples/x.wav"));
        assert!(ex.excludes("Various/2001/Bonus1/x.flac"));
        assert!(!ex.excludes("Various/2001/Bonus12/x.flac"));
        assert!(!ex.excludes("audiobooks/x.mp3"), "case-sensitive");
        assert!(!Excluded::default().excludes("anything"));
    }

    #[test]
    fn stars_match_within_a_level() {
        assert!(matches_level("*", ""));
        assert!(matches_level("*.cue", "a.cue"));
        assert!(!matches_level("*.cue", "a.cue.bak"));
        assert!(matches_level("a*b*c", "aXXbYYc"));
        assert!(!matches_level("a*b*c", "aXXbYY"));
        assert!(matches_level("?é", "xé"));
        assert!(excluded(&["*.tmp"]).excludes("x.tmp"));
        assert!(!excluded(&["*.tmp"]).excludes("a/x.tmp"));
        assert!(excluded(&["**/*.tmp"]).excludes("a/b/x.tmp"));
    }

    #[test]
    fn patterns_that_are_no_path_are_refused() {
        for bad in ["", "/", "a//b", "a/../b", "./a", "**", "**/**", "a\nb"] {
            assert!(
                Excluded::parse(&[bad.to_owned()]).is_err(),
                "{bad:?} should be refused"
            );
        }
        assert_eq!(Excluded::normalise("/Audiobooks/").unwrap(), "Audiobooks");
        assert!(Excluded::parse(&vec!["a".to_owned(); EXCLUDED_MAX + 1]).is_err());
    }

    #[test]
    fn hidden_and_system_names_are_skipped() {
        for name in [
            ".DS_Store",
            "._01.flac",
            ".discurator-trash",
            "Thumbs.db",
            "thumbs.db",
            "@eaDir",
            "desktop.ini",
        ] {
            assert!(skipped(name), "{name}");
        }
        for name in ["01.flac", "cover.jpg", "eaDir", "Scans"] {
            assert!(!skipped(name), "{name}");
        }
    }

    #[test]
    fn a_batch_on_the_wire() {
        let sha = Sha256::from_hex(&"ab".repeat(32)).unwrap();
        let batch = AgentMessage::ScanFiles(ScanBatch {
            job_id: JobId(7),
            operation: 0,
            files: vec![ScannedFile {
                path: "A/B/01.flac".to_owned(),
                hashes: FileHashes {
                    size: 10,
                    sha256: sha,
                    audio_sha256: None,
                    format: None,
                    audio_bytes: None,
                },
                modified_ms: Some(1),
                tags: vec![VorbisComment::new("ALBUM", "B")],
                text: None,
                audio: Some(AudioProperties {
                    duration_ms: 1000,
                    sample_rate: Some(44100),
                    bits_per_sample: None,
                    channels: Some(2),
                    bitrate_kbps: None,
                    lossless: Some(true),
                }),
                writable: None,
            }],
        });
        let wire = json!({
            "type": "scan_files", "job_id": 7, "operation": 0,
            "files": [{
                "path": "A/B/01.flac",
                "hashes": {"size": 10, "sha256": "ab".repeat(32)},
                "modified_ms": 1,
                "tags": [{"name": "ALBUM", "value": "B"}],
                "audio": {"duration_ms": 1000, "sample_rate": 44100, "channels": 2, "lossless": true},
            }],
        });
        assert_eq!(serde_json::to_value(&batch).unwrap(), wire);
        assert_eq!(serde_json::from_value::<AgentMessage>(wire).unwrap(), batch);

        // A newer Agent says whether it could change the file; an older
        // server's message type ignores the field, as serde does any.
        let AgentMessage::ScanFiles(mut said) = batch else {
            unreachable!()
        };
        said.files[0].writable = Some(false);
        let wire = serde_json::to_value(AgentMessage::ScanFiles(said.clone())).unwrap();
        assert_eq!(wire["files"][0]["writable"], false);
        assert_eq!(
            serde_json::from_value::<AgentMessage>(wire).unwrap(),
            AgentMessage::ScanFiles(said)
        );
    }
}
