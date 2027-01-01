//! Rips: how far one can be trusted.
//!
//! The Agent checks every Rip it makes against AccurateRip and the CUETools
//! database (CTDB), and gives it a [`Verdict`] (ADR 0003). The evidence is a
//! [`RipVerification`]: the checksums of each track, what each database
//! said about the disc ([`Lookup`]) and about each track ([`TrackMatch`]),
//! and whether test and copy agreed. The rule that turns the evidence into a
//! Verdict is [`Verdict::of_track`], and a Rip's is its worst Track's
//! ([`Verdict::of`]). It is here rather than in the Agent so the server can
//! apply the same rule again, for instance after looking a disc up again
//! from the stored checksums.
//!
//! The Agent sends the server a [`RipReport`] for every Rip it makes
//! ([`AgentMessage::Rip`](crate::AgentMessage::Rip)): the evidence, the
//! Drive and read offset it ripped with, and the rip log. The server stores
//! it as the Disc's Rip, applying [`Verdict::of`] again, and answers with a
//! [`RipReceipt`]. Their JSON is fixed by the tests below and in the crate
//! root, so both sides can rely on it.
//!
//! **Staged files.** A Rip into a Media library on the ripping Agent's own
//! machine is encoded into a staging folder inside that library,
//! `<root>/.discurator-staging/<name>` ([`STAGING_FOLDER`]), and the report
//! says what is there ([`StagedFiles`]). The server then finishes it: it
//! plans the tags, names and moves into a Holding as a job (ADR 0006), at
//! once for an Accurate or Secure Rip that can only go one way, otherwise
//! when a User says how. A Rip for a library on another Agent is staged in
//! the ripping Agent's spool and transferred (#57); its report carries no
//! `staged`.

use serde::{Deserialize, Serialize};

use crate::{DriveTarget, FileHashes, RipPass};

/// The folder in a Media library's root that Rips are staged in, one
/// folder per Rip below it. It is hidden (a leading dot), and rendered paths
/// can't reach it, because sanitising removes leading dots. Scans skip it.
pub const STAGING_FOLDER: &str = ".discurator-staging";

/// The longest rip log a [`RipReport`] may carry, in bytes of UTF-8: 1 MiB.
/// A log lists every track's checksums and any errors, a few kilobytes even
/// for a damaged disc; the server refuses a longer one.
pub const LOG_MAX_BYTES: usize = 1024 * 1024;

/// One Rip the Agent made: one successful extraction of a Disc, for the
/// server to store as that Disc's Rip.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RipReport {
    /// The Disc ripped, by its id on the server.
    pub disc_id: i64,
    /// The Drive it was ripped in, as in the Agent's latest report.
    pub drive: DriveTarget,
    /// The read offset it was ripped with, in samples.
    pub read_offset: i32,
    /// What it was checked against, and its Verdict.
    pub verification: RipVerification,
    /// The rip log, as written beside the files: at most [`LOG_MAX_BYTES`],
    /// with no NUL characters.
    pub log: String,
    /// The tracks' files, when they are staged in a Media library on this
    /// Agent's machine for the server to finish. Left out by an Agent that
    /// staged nothing (or is older than this field).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staged: Option<StagedFiles>,
    /// The tracks' files, when they are staged in this Agent's spool for a
    /// Media library on another Agent, which a Transfer delivers them to
    /// (#57). Left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spooled: Option<SpooledRip>,
    /// How fast the Drive read the disc where it was clean: each stretch the
    /// Agent measured in the test and copy passes, in the order read. The
    /// server keeps them as the Drive's history ([`ReadRate`]). Empty from
    /// an image, a reader that doesn't time its reads, or an Agent older
    /// than this field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read_rates: Vec<ReadRate>,
}

/// The most [`ReadRate`]s a [`RipReport`] may carry. A stretch is 6 seconds
/// of reading, so a disc read twice at 1× has about 1,800; the server
/// refuses more.
pub const READ_RATES_MAX: usize = 10_000;

/// A stretch of clean reading in a pass: no rereads, fixups, skips, read
/// errors or C2 errors in it, after the pass's warm-up. Its rate is
/// `sectors / took_ms`, and 1× is 75 sectors a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadRate {
    /// The pass it was read in: `test` or `copy`.
    pub pass: RipPass,
    /// Its first sector, as the drive numbers them: 0 is where the program
    /// area starts (track 1, on most discs). A drive's speed depends on how
    /// far out it reads.
    pub start: u32,
    /// How many sectors it is, at least 1.
    pub sectors: u32,
    /// How long the reader took for them, in milliseconds, at least 1.
    pub took_ms: u32,
}

impl ReadRate {
    /// Its speed, in times 1×.
    pub fn times(&self) -> f64 {
        f64::from(self.sectors) * 1000.0 / f64::from(self.took_ms.max(1)) / 75.0
    }
}

/// The files of a Rip staged in a Media library on the ripping Agent's
/// machine, ready to be finished into a Holding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedFiles {
    /// The library, by its id on the server.
    pub media_library_id: i64,
    /// The staging folder, absolute: the library's root,
    /// [`STAGING_FOLDER`], and one more level for this Rip.
    pub folder: String,
    /// One FLAC file per track ripped, in the folder: the same tracks as
    /// the report's verification, in the same order.
    pub tracks: Vec<StagedTrack>,
    /// The other files the Agent put in the folder: the cue sheet and the
    /// rip log (`rip.cue`, `rip.log`). The server trashes them when it
    /// finishes or discards the Rip, so the folder can go. Empty from an
    /// Agent older than this field.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<StagedExtra>,
}

/// A Rip's files staged in an Agent's spool, `<spool>/<name>`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpooledRip {
    /// The library they are for, by its id on the server.
    pub media_library_id: i64,
    /// The folder in the spool: one plain level.
    pub name: String,
    /// The spool folder, absolute, as the Agent's `upload`s of them name it.
    pub folder: String,
    pub tracks: Vec<StagedTrack>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extras: Vec<StagedExtra>,
}

/// A file in a [`StagedFiles`] folder that isn't a track.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedExtra {
    /// Its name in the staging folder.
    pub file: String,
    /// The file as written.
    pub hashes: FileHashes,
}

/// One track's file in a [`StagedFiles`] folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagedTrack {
    /// The track's number on the disc.
    pub number: u8,
    /// Its file's name in the staging folder, ending `.flac`.
    pub file: String,
    /// The file as written, with its audio hash.
    pub hashes: FileHashes,
}

/// The server's answer to a [`RipReport`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RipReceipt {
    /// The report's [`RipReport::disc_id`].
    pub disc_id: i64,
    /// The report's [`RipReport::drive`]. A Drive rips one Disc at a time,
    /// so this says which report it answers.
    pub drive: DriveTarget,
    pub outcome: RipOutcome,
}

/// What the server made of a [`RipReport`], tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RipOutcome {
    /// It is stored, as the Rip with this id.
    Recorded { rip_id: i64 },
    /// It isn't stored, and sending it again won't change that: the Disc or
    /// the Drive doesn't exist, or the report is malformed. The message
    /// says why, for people.
    Refused { message: String },
    /// It isn't stored, because something went wrong on the server (its
    /// database, say). Sending it again later may store it.
    Failed { message: String },
    /// A status this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// How far a Rip can be trusted. Only an Accurate or Secure Rip is
/// finalised without asking the User.
///
/// A new Verdict would change what the existing ones mean, so it raises the
/// protocol version rather than reading as an unknown variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every track matches AccurateRip or CTDB.
    Accurate,
    /// Not every track is in either database, but each one that isn't was
    /// read the same by the test and copy passes with no unrecoverable
    /// errors, and neither database contradicts any track.
    Secure,
    /// Anything else: a track a database has other checksums for, a track
    /// with unrecoverable errors that no database confirms, or a lookup that
    /// failed for a track nothing else confirms. Also a track only 1 or 2
    /// rips in one database match, when its passes weren't clean and the
    /// other database has other checksums for it.
    Suspect,
}

/// What a Rip was checked against, and the [`Verdict`] it came to.
// Reading one works out its tracks' Verdicts from the evidence, whatever its
// JSON says of them: an older Agent's report and a Rip stored before tracks
// had one say nothing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "RipEvidence")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RipVerification {
    /// [`Verdict::of`] the rest.
    pub verdict: Verdict,
    /// What AccurateRip said about the disc.
    pub accuraterip: Lookup,
    /// What CTDB said about the disc.
    pub ctdb: Lookup,
    /// The tracks ripped, in order.
    pub tracks: Vec<TrackVerification>,
}

impl RipVerification {
    /// The evidence with the Verdicts it comes to, the Rip's and each
    /// track's. What the tracks have as theirs is replaced.
    pub fn new(accuraterip: Lookup, ctdb: Lookup, tracks: Vec<TrackVerification>) -> Self {
        let mut verification = Self {
            verdict: Verdict::Suspect,
            accuraterip,
            ctdb,
            tracks,
        };
        verification.judge();
        verification
    }

    /// Work the Verdicts out again, after changing the evidence.
    pub fn judge(&mut self) {
        self.judge_tracks();
        self.verdict = Verdict::of(&self.accuraterip, &self.ctdb, &self.tracks);
    }

    fn judge_tracks(&mut self) {
        for track in &mut self.tracks {
            track.verdict = Verdict::of_track(&self.accuraterip, &self.ctdb, track);
        }
    }
}

/// A [`RipVerification`] as it is read: without its tracks' Verdicts.
#[derive(Deserialize)]
struct RipEvidence {
    verdict: Verdict,
    accuraterip: Lookup,
    ctdb: Lookup,
    tracks: Vec<TrackEvidence>,
}

/// A [`TrackVerification`] as it is read.
#[derive(Deserialize)]
struct TrackEvidence {
    number: u8,
    checksums: TrackChecksums,
    clean: bool,
    accuraterip: TrackMatch,
    ctdb: TrackMatch,
}

impl From<RipEvidence> for RipVerification {
    fn from(evidence: RipEvidence) -> Self {
        let tracks = evidence.tracks.into_iter().map(|track| TrackVerification {
            number: track.number,
            verdict: Verdict::Suspect,
            checksums: track.checksums,
            clean: track.clean,
            accuraterip: track.accuraterip,
            ctdb: track.ctdb,
        });
        let mut verification = Self {
            // As reported: the server compares it with its own.
            verdict: evidence.verdict,
            accuraterip: evidence.accuraterip,
            ctdb: evidence.ctdb,
            tracks: tracks.collect(),
        };
        verification.judge_tracks();
        verification
    }
}

/// What a database said about a disc, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Lookup {
    /// It has checksums for the disc.
    Found,
    /// It has no checksums for the disc: no one has submitted a rip of it.
    NotFound,
    /// The lookup failed, so it isn't known whether the database has the
    /// disc: the network, the database itself, or a response that couldn't
    /// be read. Looking it up again may find it.
    Failed { message: String },
    /// A status this side doesn't know, from a newer peer: as good as
    /// [`Lookup::Failed`].
    #[serde(other, skip_serializing)]
    Unknown,
}

impl Lookup {
    /// The lookup didn't establish whether the database has the disc.
    pub fn failed(&self) -> bool {
        matches!(self, Self::Failed { .. } | Self::Unknown)
    }
}

/// One track of a Rip, and what the databases said about it.
// It is read only as part of a `RipVerification`, whose lookups its Verdict
// depends on.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TrackVerification {
    /// Its number on the disc.
    pub number: u8,
    /// How far this track can be trusted. The Rip's Verdict is its worst
    /// track's.
    pub verdict: Verdict,
    pub checksums: TrackChecksums,
    /// The test and copy passes agreed, with no unrecoverable errors: rereads
    /// that made them agree are fine.
    pub clean: bool,
    pub accuraterip: TrackMatch,
    pub ctdb: TrackMatch,
}

/// A track's checksums, as the databases compute them, of the audio as
/// ripped (the Drive's read offset applied). AccurateRip leaves out the
/// first five sectors but one sample of the disc and its last five; CTDB its
/// first ten and its last ten and a bit, to a multiple of ten sectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TrackChecksums {
    pub accuraterip_v1: u32,
    pub accuraterip_v2: u32,
    /// The CRC32 CTDB keeps for each track.
    pub ctdb: u32,
}

/// What a database said about one track, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum TrackMatch {
    /// The database has this track's checksum.
    Matched {
        /// How many rips submitted to the database agree: for AccurateRip,
        /// both versions' together.
        confidence: u32,
        /// 0 when the rips agree as they are. Otherwise they are of another
        /// pressing, whose audio is this many samples later on the disc
        /// than this one's (earlier when negative): the same audio, shifted,
        /// which verifies this rip as well.
        offset: i32,
    },
    /// The database has checksums for this track, but none is this rip's,
    /// at any pressing offset it was checked at.
    Mismatched,
    /// The database has nothing for this track: it doesn't have the disc,
    /// the lookup failed (see [`RipVerification`]'s [`Lookup`]), or the
    /// rips submitted didn't cover the track.
    Absent,
    /// A status this side doesn't know, from a newer peer: confirms
    /// nothing.
    #[serde(other, skip_serializing)]
    Unknown,
}

impl TrackMatch {
    pub fn matched(&self) -> bool {
        matches!(self, Self::Matched { .. })
    }
}

/// The most rips a match may have for the other database's checksums to
/// outweigh it, on a track whose passes weren't clean.
const FEW_RIPS: u32 = 2;

impl Verdict {
    /// The Verdict a Rip comes to: its worst track's ([`Verdict::of_track`]).
    /// No tracks at all is Suspect.
    ///
    /// So a disc whose databases only have some of its tracks, or that
    /// neither has, is Secure when the rest rip clean.
    pub fn of(accuraterip: &Lookup, ctdb: &Lookup, tracks: &[TrackVerification]) -> Self {
        tracks
            .iter()
            .map(|track| Self::of_track(accuraterip, ctdb, track))
            .max()
            .unwrap_or(Self::Suspect)
    }

    /// The Verdict one track comes to: the rule, as a pure function of the
    /// lookups and the track's evidence (not of its `verdict`).
    ///
    /// - A track AccurateRip or CTDB matches is **Accurate**. Unrecoverable
    ///   errors don't matter then: the audio is what others ripped. It is
    ///   **Suspect** all the same when everything else speaks against the
    ///   match (#1357): the track wasn't clean, the other database has it
    ///   with other checksums, and only 1 or 2 rips match.
    /// - Otherwise it is **Suspect** if it
    ///   - is mismatched by either database: someone else's rips of it are
    ///     different;
    ///   - wasn't clean: test and copy didn't agree, and nothing confirms
    ///     the audio;
    ///   - or might be in a database whose lookup failed: a failure isn't a
    ///     miss, since that database might have contradicted it.
    /// - Otherwise it is **Secure**: in neither database, and clean.
    pub fn of_track(accuraterip: &Lookup, ctdb: &Lookup, track: &TrackVerification) -> Self {
        use TrackMatch::{Matched, Mismatched, Unknown};
        match (&track.accuraterip, &track.ctdb) {
            (Matched { confidence, .. }, Mismatched) | (Mismatched, Matched { confidence, .. })
                if !track.clean && *confidence <= FEW_RIPS =>
            {
                Self::Suspect
            }
            (Matched { .. }, _) | (_, Matched { .. }) => Self::Accurate,
            (Mismatched | Unknown, _) | (_, Mismatched | Unknown) => Self::Suspect,
            _ if !track.clean || accuraterip.failed() || ctdb.failed() => Self::Suspect,
            _ => Self::Secure,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const CHECKSUMS: TrackChecksums = TrackChecksums {
        accuraterip_v1: 0x284f_c705,
        accuraterip_v2: 0xdc77_f9ab,
        ctdb: 0x0123_4567,
    };

    fn track(clean: bool, accuraterip: TrackMatch, ctdb: TrackMatch) -> TrackVerification {
        TrackVerification {
            number: 1,
            verdict: Suspect,
            checksums: CHECKSUMS,
            clean,
            accuraterip,
            ctdb,
        }
    }

    fn matched(confidence: u32) -> TrackMatch {
        TrackMatch::Matched {
            confidence,
            offset: 0,
        }
    }

    fn failed() -> Lookup {
        Lookup::Failed {
            message: "timed out".to_owned(),
        }
    }

    use Lookup::{Found, NotFound};
    use TrackMatch::{Absent, Mismatched};
    use Verdict::{Accurate, Secure, Suspect};

    #[test]
    fn every_track_matched_is_accurate() {
        let tracks = [
            track(true, matched(12), matched(40)),
            // Either database will do, and unrecoverable errors don't count
            // against audio others ripped the same.
            track(false, Mismatched, matched(3)),
            track(true, matched(1), Absent),
        ];
        assert_eq!(Verdict::of(&Found, &Found, &tracks), Accurate);
        // A failed lookup doesn't matter when the other confirms it all.
        assert_eq!(Verdict::of(&failed(), &Found, &tracks[1..2]), Accurate);
    }

    /// #1357: track 11 of twelve, whose passes differed, with other
    /// checksums in AccurateRip and one rip in CTDB that matches.
    #[test]
    fn a_match_everything_else_speaks_against_is_suspect() {
        let doubtful = track(false, Mismatched, matched(1));
        assert_eq!(Verdict::of_track(&Found, &Found, &doubtful), Suspect);
        // The only bad track of a disc makes the whole Rip Suspect.
        let mut tracks = vec![track(true, matched(400), matched(2100)); 12];
        tracks[10] = doubtful;
        assert_eq!(Verdict::of(&Found, &Found, &tracks), Suspect);
        // Two rips are as few, and it is the same with the databases the
        // other way round, or at another pressing's offset.
        let shifted = TrackMatch::Matched {
            confidence: 2,
            offset: -48,
        };
        for doubtful in [
            track(false, Mismatched, matched(2)),
            track(false, matched(1), Mismatched),
            track(false, matched(2), Mismatched),
            track(false, Mismatched, shifted),
        ] {
            assert_eq!(Verdict::of(&Found, &Found, &[doubtful]), Suspect);
        }
    }

    #[test]
    fn a_match_holds_when_its_passes_were_clean() {
        for fine in [
            track(true, Mismatched, matched(1)),
            track(true, matched(1), Mismatched),
        ] {
            assert_eq!(Verdict::of(&Found, &Found, &[fine]), Accurate);
        }
    }

    #[test]
    fn a_match_holds_when_the_other_database_doesnt_contradict_it() {
        for (accuraterip, ctdb, fine) in [
            (NotFound, Found, track(false, Absent, matched(1))),
            (failed(), Found, track(false, Absent, matched(1))),
            (Found, NotFound, track(false, matched(1), Absent)),
            (Found, Found, track(false, matched(1), matched(1))),
        ] {
            assert_eq!(Verdict::of(&accuraterip, &ctdb, &[fine]), Accurate);
        }
    }

    #[test]
    fn a_match_holds_when_more_than_two_rips_agree() {
        for fine in [
            track(false, Mismatched, matched(3)),
            track(false, matched(3), Mismatched),
        ] {
            assert_eq!(Verdict::of(&Found, &Found, &[fine]), Accurate);
        }
    }

    #[test]
    fn a_rips_verdict_is_its_worst_tracks() {
        let verification = RipVerification::new(
            Found,
            Found,
            vec![
                track(true, matched(5), matched(5)),
                track(true, Absent, Absent),
                track(false, Mismatched, matched(1)),
            ],
        );
        let verdicts: Vec<Verdict> = verification.tracks.iter().map(|t| t.verdict).collect();
        assert_eq!(verdicts, [Accurate, Secure, Suspect]);
        assert_eq!(verification.verdict, Suspect);
        // A failed lookup counts against each track nothing confirms.
        let verification = RipVerification::new(
            failed(),
            Found,
            vec![track(true, Absent, matched(5)), track(true, Absent, Absent)],
        );
        let verdicts: Vec<Verdict> = verification.tracks.iter().map(|t| t.verdict).collect();
        assert_eq!(verdicts, [Accurate, Suspect]);
        assert_eq!(verification.verdict, Suspect);
    }

    /// Tracks' Verdicts are worked out when a verification is read: from an
    /// Agent or a stored Rip older than them, and by the rule of now where
    /// the JSON has others.
    #[test]
    fn reading_a_verification_judges_its_tracks() {
        let judged = RipVerification::new(
            Found,
            Found,
            vec![
                track(true, matched(5), matched(5)),
                track(false, Mismatched, matched(1)),
            ],
        );
        let mut wire = serde_json::to_value(&judged).unwrap();
        assert_eq!(wire["tracks"][1]["verdict"], "suspect");
        wire["tracks"][0].as_object_mut().unwrap().remove("verdict");
        wire["tracks"][1]["verdict"] = json!("accurate");
        // The Rip's own is kept as reported.
        wire["verdict"] = json!("accurate");
        let read: RipVerification = serde_json::from_value(wire).unwrap();
        assert_eq!(read.tracks, judged.tracks);
        assert_eq!(read.verdict, Accurate);
    }

    #[test]
    fn clean_tracks_no_database_has_are_secure() {
        let clean = track(true, Absent, Absent);
        assert_eq!(
            Verdict::of(&NotFound, &NotFound, std::slice::from_ref(&clean)),
            Secure
        );
        // Some tracks matched, the rest in neither database: still Secure.
        let tracks = [track(true, matched(3), Absent), clean.clone()];
        assert_eq!(Verdict::of(&Found, &NotFound, &tracks), Secure);
        // A matched track's errors don't count against it.
        let tracks = [track(false, matched(3), Absent), clean];
        assert_eq!(Verdict::of(&Found, &NotFound, &tracks), Secure);
    }

    #[test]
    fn anything_else_is_suspect() {
        // Unrecoverable errors, and nothing to confirm the audio.
        let dirty = track(false, Absent, Absent);
        assert_eq!(Verdict::of(&NotFound, &NotFound, &[dirty]), Suspect);
        // Clean, but the database has something else for it.
        let other = track(true, Mismatched, Absent);
        assert_eq!(Verdict::of(&Found, &NotFound, &[other]), Suspect);
        let other = track(true, Absent, Mismatched);
        let fine = track(true, matched(5), matched(5));
        assert_eq!(Verdict::of(&Found, &Found, &[fine.clone(), other]), Suspect);
        // A lookup that failed isn't a miss.
        let clean = track(true, Absent, Absent);
        assert_eq!(
            Verdict::of(&failed(), &NotFound, std::slice::from_ref(&clean)),
            Suspect
        );
        assert_eq!(
            Verdict::of(&NotFound, &failed(), &[fine, clean.clone()]),
            Suspect
        );
        assert_eq!(Verdict::of(&Lookup::Unknown, &NotFound, &[clean]), Suspect);
        // Nothing ripped.
        assert_eq!(Verdict::of(&Found, &Found, &[]), Suspect);
    }

    #[test]
    fn a_verification_has_this_json() {
        let verification = RipVerification {
            verdict: Accurate,
            accuraterip: Found,
            ctdb: failed(),
            tracks: vec![TrackVerification {
                number: 2,
                verdict: Accurate,
                checksums: CHECKSUMS,
                clean: false,
                accuraterip: TrackMatch::Matched {
                    confidence: 19,
                    offset: -48,
                },
                ctdb: Absent,
            }],
        };
        let wire = json!({
            "verdict": "accurate",
            "accuraterip": {"status": "found"},
            "ctdb": {"status": "failed", "message": "timed out"},
            "tracks": [{
                "number": 2,
                "verdict": "accurate",
                "checksums": {
                    "accuraterip_v1": 0x284f_c705_u32,
                    "accuraterip_v2": 0xdc77_f9ab_u32,
                    "ctdb": 0x0123_4567,
                },
                "clean": false,
                "accuraterip": {"status": "matched", "confidence": 19, "offset": -48},
                "ctdb": {"status": "absent"},
            }],
        });
        assert_eq!(serde_json::to_value(&verification).unwrap(), wire);
        assert_eq!(
            serde_json::from_value::<RipVerification>(wire).unwrap(),
            verification
        );
        for (text, verdict) in [
            ("\"secure\"", Secure),
            ("\"suspect\"", Suspect),
            ("\"accurate\"", Accurate),
        ] {
            assert_eq!(serde_json::from_str::<Verdict>(text).unwrap(), verdict);
        }
        assert_eq!(
            serde_json::from_value::<TrackMatch>(json!({"status": "mismatched"})).unwrap(),
            Mismatched
        );
        // Statuses from a newer peer read as unknown, and confirm nothing.
        assert_eq!(
            serde_json::from_value::<TrackMatch>(json!({"status": "repaired"})).unwrap(),
            TrackMatch::Unknown
        );
        assert_eq!(
            serde_json::from_value::<Lookup>(json!({"status": "rate_limited"})).unwrap(),
            Lookup::Unknown
        );
    }

    #[test]
    fn a_rip_report_and_its_receipt_have_this_json() {
        let report = RipReport {
            disc_id: 12,
            drive: DriveTarget::new("/dev/sr0"),
            read_offset: 6,
            verification: RipVerification::new(
                NotFound,
                NotFound,
                vec![track(true, Absent, Absent)],
            ),
            log: "Discurator rip log\n".to_owned(),
            staged: None,
            spooled: None,
            read_rates: Vec::new(),
        };
        let wire = json!({
            "disc_id": 12,
            "drive": {"device": "/dev/sr0"},
            "read_offset": 6,
            "verification": {
                "verdict": "secure",
                "accuraterip": {"status": "not_found"},
                "ctdb": {"status": "not_found"},
                "tracks": [{
                    "number": 1,
                    "verdict": "secure",
                    "checksums": {
                        "accuraterip_v1": 0x284f_c705_u32,
                        "accuraterip_v2": 0xdc77_f9ab_u32,
                        "ctdb": 0x0123_4567,
                    },
                    "clean": true,
                    "accuraterip": {"status": "absent"},
                    "ctdb": {"status": "absent"},
                }],
            },
            "log": "Discurator rip log\n",
        });
        assert_eq!(serde_json::to_value(&report).unwrap(), wire);
        assert_eq!(serde_json::from_value::<RipReport>(wire).unwrap(), report);

        for (outcome, wire) in [
            (
                RipOutcome::Recorded { rip_id: 4 },
                json!({"status": "recorded", "rip_id": 4}),
            ),
            (
                RipOutcome::Refused {
                    message: "there is no Disc with the id 12".to_owned(),
                },
                json!({"status": "refused", "message": "there is no Disc with the id 12"}),
            ),
            (
                RipOutcome::Failed {
                    message: "try again later".to_owned(),
                },
                json!({"status": "failed", "message": "try again later"}),
            ),
        ] {
            let receipt = RipReceipt {
                disc_id: 12,
                drive: DriveTarget::new("/dev/sr0"),
                outcome,
            };
            let wire = json!({"disc_id": 12, "drive": {"device": "/dev/sr0"}, "outcome": wire});
            assert_eq!(serde_json::to_value(&receipt).unwrap(), wire);
            assert_eq!(serde_json::from_value::<RipReceipt>(wire).unwrap(), receipt);
        }
        assert_eq!(
            serde_json::from_value::<RipOutcome>(json!({"status": "queued"})).unwrap(),
            RipOutcome::Unknown
        );
    }
}
