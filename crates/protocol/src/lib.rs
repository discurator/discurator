//! Messages exchanged between the Discurator server and its Agents over the
//! Agent WebSocket. Both sides depend on this crate, so a change to the
//! protocol fails to compile on whichever side has not caught up (ADR 0002).
//!
//! # The connection
//!
//! An Agent opens a WebSocket to [`PATH`] on the server, authenticating the
//! upgrade request with its token as `Authorization: Bearer <token>`. Every
//! message is one JSON object in a text frame, tagged with its `type`:
//! [`AgentMessage`] from the Agent, [`ServerMessage`] from the server. None
//! is longer than [`MAX_MESSAGE_BYTES`]; both sides make them with
//! [`encode`].
//!
//! 1. The Agent's first message is a [`Hello`], carrying its
//!    [`PROTOCOL_VERSION`] and its own version.
//! 2. The server answers with a [`Welcome`], or with an [`ErrorMessage`] and a
//!    close (code [`close::PROTOCOL_MISMATCH`] or [`close::HELLO_EXPECTED`]).
//! 3. From then on the server sends [`Command`]s, each with a [`CommandId`],
//!    and the Agent reports its status, progress and the [`CommandResult`]s
//!    of those commands.
//!
//! The server sends a WebSocket ping every [`Welcome::heartbeat_secs`] and
//! drops a connection it hears nothing from (no pong, no message) for three
//! of those. An Agent should likewise treat three silent intervals as a dead
//! connection and reconnect.
//!
//! # Versioning
//!
//! [`PROTOCOL_VERSION`] is one integer, and the server accepts only an Agent
//! that speaks exactly its version. It is raised for any change an older peer
//! would misread: removing or renaming a message or a field, adding a field
//! a receiver can't do without, or changing what something means.
//!
//! Additions an older peer can ignore don't raise it. A receiver reads a
//! message `type` it doesn't know as the `Unknown` variant (an Agent answers
//! an unknown [`Command`] with [`Outcome::Unsupported`]; anything else
//! unknown is ignored), and ignores fields it doesn't know. So a new message
//! type, or a new field with `#[serde(default)]`, is compatible.
//!
//! The `type` and `protocol_version` of a [`Hello`] never change, so a peer
//! of any version can tell a mismatch from a malformed hello
//! ([`read_hello`]).
//!
//! # Adding a command or event
//!
//! Add a variant to [`Command`] (server to Agent) or [`AgentMessage`] (Agent
//! to server), named in the glossary's terms, with its fields; then handle
//! it on the other side, where the compiler points at the `match` that needs
//! it. Add a round-trip test with the JSON it has on the wire, and describe
//! it in `docs/agents/rewrite/agent-websocket.md`.

pub mod checks;
pub mod features;
pub mod jobs;
pub mod rips;
pub mod scans;
pub mod sessions;

use serde::{Deserialize, Serialize};

pub use crate::checks::{CheckedTrack, DiscToc, RipCheck, TocEntry};
pub use crate::features::{
    C2Features, C2Layout, C2Setting, CacheFeatures, CacheSetting, DriveFeatures, Overread,
};
pub use crate::jobs::{
    AudioFormat, EntryKind, Expect, FileContent, FileHashes, FileToRead, Job, JobFinished, JobId,
    JobOutcome, JobProgress, Loudness, LoudnessMeasure, Operation, OperationOutcome, Replaced,
    Sha256, SpooledFile, Survey, SurveyEntry, TransferFileState, VorbisComment,
};
pub use crate::rips::{
    Lookup, READ_RATES_MAX, ReadRate, RipOutcome, RipReceipt, RipReport, RipVerification,
    SpooledRip, StagedExtra, StagedFiles, StagedTrack, TrackChecksums, TrackMatch,
    TrackVerification, Verdict,
};
pub use crate::scans::{AudioProperties, Excluded, ScanBatch, ScanSummary, ScannedFile};
pub use crate::sessions::{
    CdText, CdTextFields, DiscReport, InsertedDisc, Reading, RipEndOutcome, RipEnded, RipLog,
    RipPass, RipProgress, Staging, StartRip, TrackCdText, TrackIsrc, Tray, UsualRate,
};

/// The version of this protocol, sent in the [`Hello`] and the [`Welcome`].
/// See the crate docs for when it changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// The server's path for the Agent WebSocket.
pub const PATH: &str = "/api/agent/ws";

/// The longest message either side sends or accepts, in bytes of JSON: 16
/// MiB. It is also the longest frame, since neither side splits a message
/// into frames. A peer that receives a longer one closes the connection
/// with [`close::MESSAGE_TOO_BIG`]; [`encode`] refuses to make one.
///
/// The largest message is a [`ServerMessage::Job`]: the server keeps a
/// job's operations under [`jobs::PLAN_MAX_BYTES`], and the message is at
/// most [`jobs::JOB_MESSAGE_OVERHEAD`] more, which is under this.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// The WebSocket close codes the server uses, and what an Agent should do
/// about each. 1000–1015 are the standard codes (RFC 6455); 4000–4999 are
/// the application's own.
pub mod close {
    /// The connection is done with (the Agent shutting down). Not retried.
    pub const NORMAL: u16 = 1000;
    /// The server is shutting down. Reconnect with backoff.
    pub const GOING_AWAY: u16 = 1001;
    /// The peer sent a message longer than
    /// [`MAX_MESSAGE_BYTES`](crate::MAX_MESSAGE_BYTES). Either side sends
    /// it; an Agent reconnects with backoff.
    pub const MESSAGE_TOO_BIG: u16 = 1009;
    /// The server couldn't go on with the connection: it failed to encode a
    /// message for the Agent (one from a newer server version, say). Any job
    /// it was handing out fails. Reconnect with backoff.
    pub const INTERNAL_ERROR: u16 = 1011;
    /// The [`Hello`](crate::Hello) carried a different
    /// [`PROTOCOL_VERSION`](crate::PROTOCOL_VERSION): the server or the Agent
    /// must be upgraded. Retrying soon won't help.
    pub const PROTOCOL_MISMATCH: u16 = 4000;
    /// The first message wasn't a well-formed [`Hello`](crate::Hello), or
    /// didn't arrive in time.
    pub const HELLO_EXPECTED: u16 = 4001;
    /// A newer connection from the same Agent replaced this one. If nothing
    /// else should be using its token, another process is.
    pub const REPLACED: u16 = 4002;
    /// The Agent was disabled or deleted, or its token regenerated. Its
    /// token will be refused until that is undone.
    pub const REVOKED: u16 = 4003;
    /// The server heard nothing from the Agent for too long.
    pub const HEARTBEAT_TIMEOUT: u16 = 4004;
}

/// Identifies one [`Command`], so the Agent's [`CommandResult`] can say which
/// one it is about. Unique per server process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct CommandId(pub u64);

impl std::fmt::Display for CommandId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// A message from an Agent to the server.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentMessage {
    /// The first message on every connection, and only there.
    Hello(Hello),
    /// What the Agent has: sent after the welcome, and again whenever it
    /// changes.
    Status(Status),
    /// How far along something the Agent is doing is. A placeholder: the
    /// ripping and job issues add what it is about and how far it has got.
    Progress,
    /// How a [`Command`] ended.
    CommandResult(CommandResult),
    /// The Agent is idle: the server answers with the next [`Job`] queued
    /// for it, or [`ServerMessage::NoJob`]. See [`jobs`].
    TakeJob,
    /// How an operation of the job the Agent is running ended.
    JobProgress(JobProgress),
    /// How the job the Agent was running ended.
    JobFinished(JobFinished),
    /// A Rip the Agent made, for the server to store: the server answers
    /// with a [`ServerMessage::RipReceipt`]. See [`rips`].
    Rip(RipReport),
    /// What is in a Drive: after each welcome for every Drive, and whenever
    /// a disc goes in or comes out. See [`sessions`].
    Disc(DiscReport),
    /// How far a Rip in a Drive has got. See [`sessions`].
    RipProgress(RipProgress),
    /// A Rip that ended without a report: cancelled, or failed. See
    /// [`sessions`].
    RipEnded(RipEnded),
    /// A running Rip's log so far (#762). See [`sessions`].
    RipLog(RipLog),
    /// What the native engine detected about a Drive (#815). See
    /// [`features`].
    DriveFeatures(DriveFeatures),
    /// Files the `scan` operation of the job the Agent is running found.
    /// See [`scans`].
    ScanFiles(ScanBatch),
    /// A message type this side doesn't know, from a newer peer. Ignored.
    #[serde(other)]
    Unknown,
}

/// The Agent introducing itself. Its `type` and `protocol_version` never
/// change shape, whatever the version (see [`read_hello`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The [`PROTOCOL_VERSION`] the Agent speaks.
    pub protocol_version: u32,
    /// The Agent program's own version, for logs and display.
    pub agent_version: String,
    /// What this Agent can do beyond what its protocol version promises,
    /// such as [`FEATURE_PICARD_EXTRA_TAGS`]: added without raising
    /// [`PROTOCOL_VERSION`], so an older Agent sends none and an older
    /// server ignores them. Names it doesn't know are ignored.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

/// A [`Hello::features`] name (#917): the Agent writes `RELEASESTATUS` and
/// `ORIGINALYEAR` into MP3 and MP4 files, as Picard does, rather than
/// refusing a `write_tags` that has them.
pub const FEATURE_PICARD_EXTRA_TAGS: &str = "picard_extra_tags";

/// A [`Hello::features`] name (#441): the Agent knows
/// [`Operation::PlaceCopy`], so a Mirror can be on it. One without it is
/// never sent a Mirror's jobs.
pub const FEATURE_MIRRORS: &str = "mirrors";

/// A [`Hello::features`] name (#1173): the Agent knows `metadata_only` in
/// [`Operation::Upload`] and [`Operation::Download`]. Without it on both
/// Agents of a Transfer, files go whole.
pub const FEATURE_METADATA_ONLY: &str = "metadata_only";

/// A [`Hello::features`] name (#1284): the Agent knows
/// [`Operation::DiscardPart`]. One without it keeps what a fetch that didn't
/// finish left on its disk.
pub const FEATURE_DISCARD_PARTS: &str = "discard_parts";

impl Hello {
    /// The hello for this crate's protocol version, with no features.
    pub fn new(agent_version: impl Into<String>) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            agent_version: agent_version.into(),
            features: Vec::new(),
        }
    }

    /// This hello, saying the Agent has `features`.
    pub fn with_features(mut self, features: &[&str]) -> Self {
        self.features = features
            .iter()
            .map(|feature| (*feature).to_owned())
            .collect();
        self
    }
}

/// What an Agent has. Each field is `None` when this message doesn't report
/// it, which is different from reporting none: a status that leaves out
/// `drives` says nothing about them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    /// Every optical drive the Agent has now. A Drive the server knows and
    /// this list leaves out is gone (unplugged, or the machine changed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drives: Option<Vec<DriveReport>>,
    /// The roots the Agent allows Media libraries under, as absolute paths,
    /// from its configuration (`allowed_library_roots`). The server refuses
    /// a library anywhere else, and the Agent refuses to touch anything
    /// outside them whatever the server says. Empty: nowhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed_library_roots: Option<Vec<String>>,
}

/// One optical drive, as the Agent sees it. The server recognises a Drive it
/// has seen before by its `serial` or, without one, its `port`, together with
/// its vendor and model; the `device` path alone can change at every boot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveReport {
    /// Where the Agent opens it, such as `/dev/sr0`. What a [`DriveTarget`]
    /// names it by.
    pub device: String,
    /// The vendor, as the drive reports it (SCSI INQUIRY), trimmed: `HL-DT-ST`.
    pub vendor: String,
    /// The model, as the drive reports it, trimmed: `BD-RE BH16NS40`.
    pub model: String,
    /// The drive's serial number, if it reports one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial: Option<String>,
    /// Where it is attached, in a form that stays the same across boots as
    /// long as it is plugged in the same place (udev's `ID_PATH`, such as
    /// `pci-0000:00:17.0-ata-2`), if the Agent knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<String>,
}

/// Which Drive a [`Command`] is for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriveTarget {
    /// The Drive's [`DriveReport::device`] in the Agent's latest report.
    pub device: String,
}

impl DriveTarget {
    pub fn new(device: impl Into<String>) -> Self {
        Self {
            device: device.into(),
        }
    }
}

/// How a [`Command`] ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandResult {
    /// The command this is the result of.
    pub command: CommandId,
    pub outcome: Outcome,
}

/// How a [`Command`] ended, tagged with its `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// It was carried out.
    Succeeded,
    /// It couldn't be carried out; the message says why, for people.
    Failed { message: String },
    /// The Agent doesn't know the command (it is older than the server) or
    /// can't carry it out at all.
    Unsupported,
    /// A status this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// A message from the server to an Agent.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// The answer to a [`Hello`] the server accepts.
    Welcome(Welcome),
    /// Something for the Agent to do.
    Command {
        /// What the Agent's [`CommandResult`] refers to it by.
        id: CommandId,
        command: Command,
    },
    /// Something the Agent did wrong. Followed by a close when the server
    /// won't go on; see [`ErrorCode`].
    Error(ErrorMessage),
    /// The answer to a [`AgentMessage::TakeJob`]: a job to carry out.
    Job(Job),
    /// The answer to a [`AgentMessage::TakeJob`]: nothing is queued.
    NoJob,
    /// The answer to an [`AgentMessage::Rip`]: whether the Rip is stored.
    RipReceipt(RipReceipt),
    /// A message type this side doesn't know, from a newer peer. Ignored.
    #[serde(other)]
    Unknown,
}

/// The server accepting an Agent's [`Hello`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    /// The [`PROTOCOL_VERSION`] the server speaks: the Agent's own.
    pub protocol_version: u32,
    /// The server's version, for logs and display.
    pub server_version: String,
    /// The Agent's id in the server's registry.
    pub agent_id: i64,
    /// The Agent's name in the server's registry.
    pub agent_name: String,
    /// How often the server pings, in seconds. Three intervals without
    /// hearing anything mean the connection is dead.
    pub heartbeat_secs: u64,
}

/// Something for an Agent to do, tagged with its `type`. Most are
/// placeholders until the issue that implements them adds what they act on.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(
    clippy::large_enum_variant,
    reason = "a command is made once and sent: StartRip's size costs nothing"
)]
pub enum Command {
    /// Open a Drive's tray.
    Eject {
        /// Which Drive. Always set by this server; `None` only from a server
        /// older than the field, and answered [`Outcome::Failed`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        drive: Option<DriveTarget>,
    },
    /// Close a Drive's tray.
    Load {
        /// Which Drive, as for [`Command::Eject`].
        #[serde(default, skip_serializing_if = "Option::is_none")]
        drive: Option<DriveTarget>,
    },
    /// Rip the disc in a Drive. Answered once the Rip has started (or
    /// couldn't); it then reports [`AgentMessage::RipProgress`], and ends
    /// with an [`AgentMessage::Rip`] or [`AgentMessage::RipEnded`]. See
    /// [`sessions`].
    StartRip(StartRip),
    /// Stop the Rip in a Drive. It ends with [`AgentMessage::RipEnded`],
    /// cancelled.
    CancelRip { drive: DriveTarget },
    /// Detect a Drive's features again now, and send them as
    /// [`AgentMessage::DriveFeatures`] (#815). Answered as [`Command::Eject`]
    /// is: succeeded once detected, or failed with why (it rips, it has no
    /// disc). See [`features`].
    DetectDrive { drive: DriveTarget },
    /// There is a job waiting for the Agent: when it is idle, it asks for
    /// it with [`AgentMessage::TakeJob`].
    JobAvailable,
    /// Stop the job the Agent is running, after the operation it is in. It
    /// then reports the job [`JobOutcome::Cancelled`].
    CancelJob { job_id: JobId },
    /// A command this side doesn't know, from a newer server. Answered with
    /// [`Outcome::Unsupported`].
    #[serde(other)]
    Unknown,
}

/// Something an Agent did wrong.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorMessage {
    pub code: ErrorCode,
    /// What went wrong, for people. Not meant to be parsed.
    pub message: String,
}

/// What an [`ErrorMessage`] is about, for programs to match on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The [`Hello`] carried a different [`PROTOCOL_VERSION`]. The server
    /// closes with [`close::PROTOCOL_MISMATCH`].
    ProtocolMismatch,
    /// The first message wasn't a well-formed [`Hello`]. The server closes
    /// with [`close::HELLO_EXPECTED`].
    HelloExpected,
    /// A message that wasn't JSON, wasn't any message type, or was a hello
    /// after the first. The connection stays open.
    BadMessage,
    /// Handling the message failed by a bug of the server's own (it
    /// panicked). The connection stays open, and sending the message again
    /// won't help.
    ServerFailed,
    /// A code this side doesn't know, from a newer peer.
    #[serde(other)]
    Unknown,
}

/// Why a first message isn't an acceptable [`Hello`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelloError {
    /// It is a hello for another [`PROTOCOL_VERSION`].
    ProtocolMismatch {
        /// The version the Agent sent.
        agent: u32,
    },
    /// It isn't a hello at all, or is malformed; the string says how.
    NotHello(String),
}

impl std::fmt::Display for HelloError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProtocolMismatch { agent } => write!(
                f,
                "the Agent speaks protocol version {agent} and the server version \
                 {PROTOCOL_VERSION}: upgrade whichever is older"
            ),
            Self::NotHello(why) => write!(f, "the first message must be a hello: {why}"),
        }
    }
}

impl std::error::Error for HelloError {}

/// Read the first message of a connection, which must be a [`Hello`] for
/// this [`PROTOCOL_VERSION`]. A hello from any version is recognised as one,
/// so a mismatch is reported as such even when the rest of it has changed.
pub fn read_hello(text: &str) -> Result<Hello, HelloError> {
    /// The part of a hello that is the same in every version.
    #[derive(Deserialize)]
    struct Probe {
        #[serde(rename = "type")]
        kind: String,
        protocol_version: Option<u32>,
    }

    let probe: Probe = serde_json::from_str(text)
        .map_err(|error| HelloError::NotHello(format!("not a message: {error}")))?;
    if probe.kind != "hello" {
        return Err(HelloError::NotHello(format!(
            "got a \"{}\" message",
            probe.kind
        )));
    }
    match probe.protocol_version {
        Some(PROTOCOL_VERSION) => {}
        Some(agent) => return Err(HelloError::ProtocolMismatch { agent }),
        None => {
            return Err(HelloError::NotHello(
                "it has no protocol_version".to_owned(),
            ));
        }
    }
    match serde_json::from_str(text) {
        Ok(AgentMessage::Hello(hello)) => Ok(hello),
        Ok(_) => unreachable!("the probe saw a hello"),
        Err(error) => Err(HelloError::NotHello(error.to_string())),
    }
}

/// `message` as the text of one frame: its JSON, as long as that is no
/// longer than [`MAX_MESSAGE_BYTES`]. Both sides send every message
/// through this, so neither panics on a message it can't write or sends
/// one its peer would refuse.
pub fn encode(message: &impl Serialize) -> Result<String, EncodeError> {
    let text = serde_json::to_string(message).map_err(EncodeError::Unencodable)?;
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(EncodeError::TooLarge { bytes: text.len() });
    }
    Ok(text)
}

/// Why [`encode`] couldn't make a message.
#[derive(Debug)]
pub enum EncodeError {
    /// It holds something this side can only read, not write: an
    /// [`Operation::Unknown`] read back from a job a newer server version
    /// stored, say.
    Unencodable(serde_json::Error),
    /// Its JSON is `bytes` long, more than [`MAX_MESSAGE_BYTES`].
    TooLarge { bytes: usize },
}

impl std::fmt::Display for EncodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unencodable(error) => write!(f, "the message can't be written: {error}"),
            Self::TooLarge { bytes } => write!(
                f,
                "the message is {bytes} bytes, more than the {MAX_MESSAGE_BYTES} a peer accepts"
            ),
        }
    }
}

impl std::error::Error for EncodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Unencodable(error) => Some(error),
            Self::TooLarge { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde::de::DeserializeOwned;
    use serde_json::{Value, json};

    use super::*;

    /// `message` serialises to `wire` and `wire` deserialises back to it.
    fn round_trip<T>(message: T, wire: Value)
    where
        T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug,
    {
        assert_eq!(serde_json::to_value(&message).unwrap(), wire);
        let text = serde_json::to_string(&message).unwrap();
        assert_eq!(serde_json::from_str::<T>(&text).unwrap(), message);
    }

    #[test]
    fn a_tray_is_optional_both_ways() {
        // A 1.1.0 Agent sends no tray: unknown.
        let old: AgentMessage = serde_json::from_value(
            json!({"type": "disc", "drive": {"device": "/dev/sr0"}, "disc": null}),
        )
        .unwrap();
        let AgentMessage::Disc(report) = old else {
            panic!("a disc report");
        };
        assert_eq!(report.tray, None);
        // A newer Agent's tray state this one doesn't know: unknown.
        let newer: DiscReport = serde_json::from_value(
            json!({"drive": {"device": "/dev/sr0"}, "disc": null, "tray": "jammed"}),
        )
        .unwrap();
        assert_eq!(newer.tray, Some(Tray::Unknown));
        // A 1.1.0 server reads a report with a tray as one without: its
        // DiscReport had no `tray`, and nothing refuses fields it doesn't know.
        #[derive(serde::Deserialize)]
        #[allow(dead_code)]
        struct OldReport {
            drive: DriveTarget,
            disc: Option<InsertedDisc>,
        }
        let with_tray = serde_json::to_value(DiscReport {
            drive: DriveTarget::new("/dev/sr0"),
            disc: None,
            tray: Some(Tray::Open),
        })
        .unwrap();
        assert!(serde_json::from_value::<OldReport>(with_tray).is_ok());
    }

    #[test]
    fn agent_messages_round_trip() {
        round_trip(
            AgentMessage::Hello(Hello::new("1.2.3")),
            json!({"type": "hello", "protocol_version": PROTOCOL_VERSION, "agent_version": "1.2.3"}),
        );
        round_trip(
            AgentMessage::Status(Status::default()),
            json!({"type": "status"}),
        );
        round_trip(
            AgentMessage::Status(Status {
                drives: Some(vec![
                    DriveReport {
                        device: "/dev/sr0".to_owned(),
                        vendor: "HL-DT-ST".to_owned(),
                        model: "BD-RE BH16NS40".to_owned(),
                        serial: Some("K9OF4AB1234".to_owned()),
                        port: Some("pci-0000:00:17.0-ata-2".to_owned()),
                    },
                    DriveReport {
                        device: "/dev/sr1".to_owned(),
                        vendor: "PIONEER".to_owned(),
                        model: "BD-RW   BDR-XD05".to_owned(),
                        serial: None,
                        port: None,
                    },
                ]),
                ..Status::default()
            }),
            json!({"type": "status", "drives": [
                {
                    "device": "/dev/sr0",
                    "vendor": "HL-DT-ST",
                    "model": "BD-RE BH16NS40",
                    "serial": "K9OF4AB1234",
                    "port": "pci-0000:00:17.0-ata-2",
                },
                {"device": "/dev/sr1", "vendor": "PIONEER", "model": "BD-RW   BDR-XD05"},
            ]}),
        );
        // No Drives at all is a report too, unlike leaving them out.
        round_trip(
            AgentMessage::Status(Status {
                drives: Some(Vec::new()),
                ..Status::default()
            }),
            json!({"type": "status", "drives": []}),
        );
        round_trip(
            AgentMessage::Status(Status {
                drives: None,
                allowed_library_roots: Some(vec![
                    "/srv/music".to_owned(),
                    "/mnt/usb/Musik – Ä".to_owned(),
                ]),
            }),
            json!({"type": "status", "allowed_library_roots": ["/srv/music", "/mnt/usb/Musik – Ä"]}),
        );
        // Allowing nowhere is a report too, unlike leaving them out.
        round_trip(
            AgentMessage::Status(Status {
                drives: Some(Vec::new()),
                allowed_library_roots: Some(Vec::new()),
            }),
            json!({"type": "status", "drives": [], "allowed_library_roots": []}),
        );
        round_trip(AgentMessage::Progress, json!({"type": "progress"}));
        round_trip(
            AgentMessage::CommandResult(CommandResult {
                command: CommandId(7),
                outcome: Outcome::Succeeded,
            }),
            json!({"type": "command_result", "command": 7, "outcome": {"status": "succeeded"}}),
        );
        round_trip(
            AgentMessage::CommandResult(CommandResult {
                command: CommandId(8),
                outcome: Outcome::Failed {
                    message: "the tray is stuck".to_owned(),
                },
            }),
            json!({
                "type": "command_result",
                "command": 8,
                "outcome": {"status": "failed", "message": "the tray is stuck"},
            }),
        );
        round_trip(
            AgentMessage::CommandResult(CommandResult {
                command: CommandId(9),
                outcome: Outcome::Unsupported,
            }),
            json!({"type": "command_result", "command": 9, "outcome": {"status": "unsupported"}}),
        );
    }

    #[test]
    fn server_messages_round_trip() {
        round_trip(
            ServerMessage::Welcome(Welcome {
                protocol_version: PROTOCOL_VERSION,
                server_version: "1.0.0".to_owned(),
                agent_id: 3,
                agent_name: "kitchen-mac".to_owned(),
                heartbeat_secs: 20,
            }),
            json!({
                "type": "welcome",
                "protocol_version": PROTOCOL_VERSION,
                "server_version": "1.0.0",
                "agent_id": 3,
                "agent_name": "kitchen-mac",
                "heartbeat_secs": 20,
            }),
        );
        let sr0 = || Some(DriveTarget::new("/dev/sr0"));
        round_trip(
            ServerMessage::Command {
                id: CommandId(41),
                command: Command::Eject { drive: sr0() },
            },
            json!({"type": "command", "id": 41, "command": {"type": "eject", "drive": {"device": "/dev/sr0"}}}),
        );
        round_trip(
            ServerMessage::Command {
                id: CommandId(41),
                command: Command::Load { drive: sr0() },
            },
            json!({"type": "command", "id": 41, "command": {"type": "load", "drive": {"device": "/dev/sr0"}}}),
        );
        round_trip(
            ServerMessage::Command {
                id: CommandId(42),
                command: Command::DetectDrive {
                    drive: DriveTarget::new("/dev/sr0"),
                },
            },
            json!({"type": "command", "id": 42, "command": {"type": "detect_drive", "drive": {"device": "/dev/sr0"}}}),
        );
        for (command, kind) in [
            (Command::Eject { drive: None }, "eject"),
            (Command::Load { drive: None }, "load"),
            (Command::JobAvailable, "job_available"),
        ] {
            round_trip(
                ServerMessage::Command {
                    id: CommandId(42),
                    command,
                },
                json!({"type": "command", "id": 42, "command": {"type": kind}}),
            );
        }
        round_trip(
            ServerMessage::Command {
                id: CommandId(43),
                command: Command::StartRip(StartRip {
                    drive: DriveTarget::new("/dev/sr0"),
                    disc_id: 7,
                    read_offset: 6,
                    musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                    staging: Staging::Library {
                        media_library_id: 3,
                        root: "/srv/music".to_owned(),
                        name: "rip-12".to_owned(),
                    },
                    tracks: Vec::new(),
                    reading: None,
                }),
            },
            json!({"type": "command", "id": 43, "command": {
                "type": "start_rip",
                "drive": {"device": "/dev/sr0"},
                "disc_id": 7,
                "read_offset": 6,
                "musicbrainz_id": "nljDXdC8B_pDwbdY1vZJvdrAZI4-",
                "staging": {"kind": "library", "media_library_id": 3, "root": "/srv/music", "name": "rip-12"},
            }}),
        );
        round_trip(
            ServerMessage::Command {
                id: CommandId(45),
                command: Command::StartRip(StartRip {
                    drive: DriveTarget::new("/dev/sr0"),
                    disc_id: 7,
                    read_offset: 6,
                    musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                    staging: Staging::Spool {
                        name: "rip-12".to_owned(),
                        media_library_id: None,
                    },
                    tracks: vec![2],
                    reading: Some(Reading {
                        speed: "max".to_owned(),
                        slow_below_percent: Some(70),
                        slow_below_times: None,
                        usual: vec![UsualRate {
                            start: 0,
                            end: 22_500,
                            times: 7.5,
                        }],
                        ..Default::default()
                    }),
                }),
            },
            json!({"type": "command", "id": 45, "command": {
                "type": "start_rip",
                "drive": {"device": "/dev/sr0"},
                "disc_id": 7,
                "read_offset": 6,
                "musicbrainz_id": "nljDXdC8B_pDwbdY1vZJvdrAZI4-",
                "staging": {"kind": "spool", "name": "rip-12"},
                "tracks": [2],
                "reading": {
                    "speed": "max",
                    "slow_below_percent": 70,
                    "slow_below_times": null,
                    "usual": [{"start": 0, "end": 22500, "times": 7.5}],
                },
            }}),
        );
        round_trip(
            ServerMessage::Command {
                id: CommandId(44),
                command: Command::CancelRip {
                    drive: DriveTarget::new("/dev/sr1"),
                },
            },
            json!({"type": "command", "id": 44, "command": {"type": "cancel_rip", "drive": {"device": "/dev/sr1"}}}),
        );
        round_trip(
            AgentMessage::Disc(DiscReport {
                drive: DriveTarget::new("/dev/sr0"),
                disc: Some(InsertedDisc {
                    musicbrainz_id: "nljDXdC8B_pDwbdY1vZJvdrAZI4-".to_owned(),
                    toc: "1+4+55370+150+11563+25174+45863".to_owned(),
                    tracks: vec![1, 2, 3, 4],
                    htoa_sectors: None,
                    mcn: Some("1234567890128".to_owned()),
                    isrcs: vec![TrackIsrc {
                        track: 2,
                        isrc: "XXTST2600002".to_owned(),
                    }],
                    cd_text: Some(CdText {
                        album: CdTextFields {
                            title: Some("A Made-up Album".to_owned()),
                            performer: Some("Nobody".to_owned()),
                            ..CdTextFields::default()
                        },
                        tracks: vec![TrackCdText {
                            track: 1,
                            fields: CdTextFields {
                                title: Some("One".to_owned()),
                                ..CdTextFields::default()
                            },
                        }],
                    }),
                }),
                tray: None,
            }),
            json!({"type": "disc", "drive": {"device": "/dev/sr0"}, "disc": {
                "musicbrainz_id": "nljDXdC8B_pDwbdY1vZJvdrAZI4-",
                "toc": "1+4+55370+150+11563+25174+45863",
                "tracks": [1, 2, 3, 4],
                "mcn": "1234567890128",
                "isrcs": [{"track": 2, "isrc": "XXTST2600002"}],
                "cd_text": {
                    "album": {"title": "A Made-up Album", "performer": "Nobody"},
                    "tracks": [{"track": 1, "title": "One"}],
                },
            }}),
        );
        round_trip(
            AgentMessage::Disc(DiscReport {
                drive: DriveTarget::new("/dev/sr0"),
                disc: None,
                tray: None,
            }),
            json!({"type": "disc", "drive": {"device": "/dev/sr0"}, "disc": null}),
        );
        // The tray (#438), when the Agent knows it.
        for (tray, wire) in [
            (Tray::Open, "open"),
            (Tray::Closed, "closed"),
            (Tray::Unknown, "unknown"),
        ] {
            round_trip(
                AgentMessage::Disc(DiscReport {
                    drive: DriveTarget::new("/dev/sr0"),
                    disc: None,
                    tray: Some(tray),
                }),
                json!({"type": "disc", "drive": {"device": "/dev/sr0"}, "disc": null, "tray": wire}),
            );
        }
        round_trip(
            AgentMessage::RipProgress(RipProgress {
                drive: DriveTarget::new("/dev/sr0"),
                disc_id: 7,
                track: 2,
                pass: RipPass::Copy,
                done: 100,
                total: 1500,
                tracks_done: 1,
                tracks_total: 4,
                read_errors: None,
                reread_sectors: None,
            }),
            json!({"type": "rip_progress", "drive": {"device": "/dev/sr0"}, "disc_id": 7, "track": 2,
                   "pass": "copy", "done": 100, "total": 1500, "tracks_done": 1, "tracks_total": 4}),
        );
        // With its counts (#762), and the log so far.
        round_trip(
            AgentMessage::RipProgress(RipProgress {
                drive: DriveTarget::new("/dev/sr0"),
                disc_id: 7,
                track: 3,
                pass: RipPass::Test,
                done: 10,
                total: 1500,
                tracks_done: 2,
                tracks_total: 4,
                read_errors: Some(1),
                reread_sectors: Some(64),
            }),
            json!({"type": "rip_progress", "drive": {"device": "/dev/sr0"}, "disc_id": 7, "track": 3,
                   "pass": "test", "done": 10, "total": 1500, "tracks_done": 2, "tracks_total": 4,
                   "read_errors": 1, "reread_sectors": 64}),
        );
        round_trip(
            AgentMessage::RipLog(RipLog {
                drive: DriveTarget::new("/dev/sr0"),
                disc_id: 7,
                log: "Discurator rip log\n".to_owned(),
            }),
            json!({"type": "rip_log", "drive": {"device": "/dev/sr0"}, "disc_id": 7,
                   "log": "Discurator rip log\n"}),
        );
        round_trip(
            AgentMessage::DriveFeatures(DriveFeatures {
                drive: DriveTarget::new("/dev/sr0"),
                engine: "native".to_owned(),
                engine_version: "1.6.0".to_owned(),
                vendor: "ASUS".to_owned(),
                model: "BC-12D2HT".to_owned(),
                firmware: "3.00".to_owned(),
                serial: None,
                accurate_stream: Some(true),
                c2: None,
                cache: Some(CacheFeatures {
                    caches: false,
                    kib: 0,
                    fua_empties: false,
                    sure: true,
                }),
                overread: None,
            }),
            json!({"type": "drive_features", "drive": {"device": "/dev/sr0"}, "engine": "native",
                   "engine_version": "1.6.0", "vendor": "ASUS", "model": "BC-12D2HT",
                   "firmware": "3.00", "accurate_stream": true,
                   "cache": {"caches": false, "kib": 0, "fua_empties": false, "sure": true}}),
        );
        round_trip(
            AgentMessage::RipEnded(RipEnded {
                drive: DriveTarget::new("/dev/sr0"),
                disc_id: 7,
                outcome: RipEndOutcome::Failed {
                    message: "the drive went away".to_owned(),
                },
            }),
            json!({"type": "rip_ended", "drive": {"device": "/dev/sr0"}, "disc_id": 7,
                   "outcome": {"status": "failed", "message": "the drive went away"}}),
        );
        round_trip(
            ServerMessage::Error(ErrorMessage {
                code: ErrorCode::ProtocolMismatch,
                message: "upgrade".to_owned(),
            }),
            json!({"type": "error", "code": "protocol_mismatch", "message": "upgrade"}),
        );
        for (code, wire) in [
            (ErrorCode::HelloExpected, "hello_expected"),
            (ErrorCode::BadMessage, "bad_message"),
            (ErrorCode::ServerFailed, "server_failed"),
        ] {
            assert_eq!(serde_json::to_value(code).unwrap(), wire);
        }
    }

    #[test]
    fn rip_messages_round_trip() {
        let verification = RipVerification {
            verdict: Verdict::Suspect,
            accuraterip: Lookup::Failed {
                message: "timed out".to_owned(),
            },
            ctdb: Lookup::NotFound,
            tracks: Vec::new(),
        };
        round_trip(
            AgentMessage::Rip(RipReport {
                disc_id: 5,
                drive: DriveTarget::new("/dev/sr1"),
                read_offset: -472,
                verification: verification.clone(),
                log: "log".to_owned(),
                staged: None,
                spooled: None,
                read_rates: Vec::new(),
            }),
            json!({
                "type": "rip",
                "disc_id": 5,
                "drive": {"device": "/dev/sr1"},
                "read_offset": -472,
                "verification": {
                    "verdict": "suspect",
                    "accuraterip": {"status": "failed", "message": "timed out"},
                    "ctdb": {"status": "not_found"},
                    "tracks": [],
                },
                "log": "log",
            }),
        );
        let sha = Sha256([0xab; 32]);
        round_trip(
            AgentMessage::Rip(RipReport {
                disc_id: 5,
                drive: DriveTarget::new("/dev/sr1"),
                read_offset: 6,
                verification,
                log: String::new(),
                staged: Some(StagedFiles {
                    media_library_id: 3,
                    folder: "/srv/music/.discurator-staging/rip-1".to_owned(),
                    tracks: vec![StagedTrack {
                        number: 1,
                        file: "01.flac".to_owned(),
                        hashes: FileHashes {
                            size: 10,
                            sha256: sha,
                            audio_sha256: Some(sha),
                            format: Some(AudioFormat::Flac),
                            audio_bytes: None,
                        },
                    }],
                    extras: vec![StagedExtra {
                        file: "rip.log".to_owned(),
                        hashes: FileHashes {
                            size: 4,
                            sha256: sha,
                            audio_sha256: None,
                            format: None,
                            audio_bytes: None,
                        },
                    }],
                }),
                spooled: None,
                read_rates: vec![ReadRate {
                    pass: RipPass::Test,
                    start: 1200,
                    sectors: 3150,
                    took_ms: 6000,
                }],
            }),
            json!({
                "type": "rip",
                "disc_id": 5,
                "drive": {"device": "/dev/sr1"},
                "read_offset": 6,
                "verification": {
                    "verdict": "suspect",
                    "accuraterip": {"status": "failed", "message": "timed out"},
                    "ctdb": {"status": "not_found"},
                    "tracks": [],
                },
                "log": "",
                "staged": {
                    "media_library_id": 3,
                    "folder": "/srv/music/.discurator-staging/rip-1",
                    "tracks": [{
                        "number": 1,
                        "file": "01.flac",
                        "hashes": {"size": 10, "sha256": sha.to_string(), "audio_sha256": sha.to_string(), "format": "flac"},
                    }],
                    "extras": [{"file": "rip.log", "hashes": {"size": 4, "sha256": sha.to_string()}}],
                },
                "read_rates": [{"pass": "test", "start": 1200, "sectors": 3150, "took_ms": 6000}],
            }),
        );
        round_trip(
            ServerMessage::RipReceipt(RipReceipt {
                disc_id: 5,
                drive: DriveTarget::new("/dev/sr1"),
                outcome: RipOutcome::Recorded { rip_id: 9 },
            }),
            json!({
                "type": "rip_receipt",
                "disc_id": 5,
                "drive": {"device": "/dev/sr1"},
                "outcome": {"status": "recorded", "rip_id": 9},
            }),
        );
    }

    #[test]
    fn what_a_newer_peer_adds_is_read_as_unknown_or_ignored() {
        let parse = |value: Value| serde_json::from_value::<ServerMessage>(value).unwrap();
        assert_eq!(parse(json!({"type": "reboot"})), ServerMessage::Unknown);
        assert_eq!(
            parse(
                json!({"type": "command", "id": 1, "command": {"type": "levitate", "height": 2}})
            ),
            ServerMessage::Command {
                id: CommandId(1),
                command: Command::Unknown,
            }
        );
        // A field the receiver doesn't know is ignored.
        assert_eq!(
            parse(
                json!({"type": "command", "id": 1, "command": {"type": "job_available", "queue": 2}})
            ),
            ServerMessage::Command {
                id: CommandId(1),
                command: Command::JobAvailable,
            }
        );
        assert_eq!(
            parse(json!({"type": "error", "code": "on_fire", "message": "!"})),
            ServerMessage::Error(ErrorMessage {
                code: ErrorCode::Unknown,
                message: "!".to_owned(),
            })
        );
        let agent = |value: Value| serde_json::from_value::<AgentMessage>(value).unwrap();
        assert_eq!(
            agent(json!({"type": "disc_inserted"})),
            AgentMessage::Unknown
        );
        assert_eq!(
            agent(json!({"type": "status", "libraries": [], "drives": [
                {"device": "/dev/sr0", "vendor": "A", "model": "B", "firmware": "1.00"},
            ]})),
            AgentMessage::Status(Status {
                drives: Some(vec![DriveReport {
                    device: "/dev/sr0".to_owned(),
                    vendor: "A".to_owned(),
                    model: "B".to_owned(),
                    serial: None,
                    port: None,
                }]),
                allowed_library_roots: None,
            })
        );
        assert_eq!(
            agent(
                json!({"type": "command_result", "command": 1, "outcome": {"status": "deferred"}})
            ),
            AgentMessage::CommandResult(CommandResult {
                command: CommandId(1),
                outcome: Outcome::Unknown,
            })
        );
    }

    #[test]
    fn job_messages_round_trip() {
        let hash = Sha256([0xab; 32]);
        let hex = "ab".repeat(32);
        round_trip(AgentMessage::TakeJob, json!({"type": "take_job"}));
        round_trip(ServerMessage::NoJob, json!({"type": "no_job"}));
        round_trip(
            ServerMessage::Command {
                id: CommandId(5),
                command: Command::CancelJob { job_id: JobId(12) },
            },
            json!({"type": "command", "id": 5, "command": {"type": "cancel_job", "job_id": 12}}),
        );
        round_trip(
            ServerMessage::Job(Job {
                job_id: JobId(12),
                operations: vec![
                    Operation::Mkdir {
                        path: "/srv/music/A".to_owned(),
                    },
                    Operation::Move {
                        from: "/srv/music/x.flac".to_owned(),
                        to: "/srv/music/A/01.flac".to_owned(),
                        expect: Expect::Sha256(hash),
                    },
                    Operation::WriteTags {
                        path: "/srv/music/A/01.flac".to_owned(),
                        expect: Expect::Sha256(hash),
                        set: vec![VorbisComment::new("TITLE", "Automatic")],
                        remove: vec!["DISCSUBTITLE".to_owned()],
                    },
                    Operation::EmbedCover {
                        path: "/srv/music/A/01.flac".to_owned(),
                        expect: Expect::WrittenBy(2),
                        image: FileContent::base64(vec![0xff, 0xd8]),
                        mime_type: "image/jpeg".to_owned(),
                    },
                    Operation::WriteSidecar {
                        path: "/srv/music/A/cover.jpg".to_owned(),
                        content: FileContent::base64(b"hi".to_vec()),
                        replaces: None,
                    },
                    Operation::WriteSidecar {
                        path: "/srv/music/A/rip.log".to_owned(),
                        content: FileContent::base64(Vec::new()),
                        replaces: Some(Expect::WrittenBy(4)),
                    },
                    Operation::Trash {
                        path: "/srv/music/old.flac".to_owned(),
                        to: "/srv/music/.discurator-trash/t/old.flac".to_owned(),
                        expect: Expect::Sha256(hash),
                    },
                    Operation::Rmdir {
                        path: "/srv/music/B".to_owned(),
                    },
                    Operation::Hash {
                        path: "/srv/music/A/01.flac".to_owned(),
                    },
                    Operation::MeasureLoudness {
                        files: vec![FileToRead {
                            path: "/srv/music/A/01.flac".to_owned(),
                            expect: Expect::Sha256(hash),
                        }],
                    },
                    Operation::Remove {
                        path: "/srv/music/.discurator-trash/t".to_owned(),
                    },
                ],
            }),
            json!({"type": "job", "job_id": 12, "operations": [
                {"op": "mkdir", "path": "/srv/music/A"},
                {"op": "move", "from": "/srv/music/x.flac", "to": "/srv/music/A/01.flac",
                 "expect": {"sha256": hex}},
                {"op": "write_tags", "path": "/srv/music/A/01.flac", "expect": {"sha256": hex},
                 "set": [{"name": "TITLE", "value": "Automatic"}], "remove": ["DISCSUBTITLE"]},
                {"op": "embed_cover", "path": "/srv/music/A/01.flac", "expect": {"written_by": 2},
                 "image": {"base64": "/9g="}, "mime_type": "image/jpeg"},
                {"op": "write_sidecar", "path": "/srv/music/A/cover.jpg",
                 "content": {"base64": "aGk="}},
                {"op": "write_sidecar", "path": "/srv/music/A/rip.log",
                 "content": {"base64": ""}, "replaces": {"written_by": 4}},
                {"op": "trash", "path": "/srv/music/old.flac",
                 "to": "/srv/music/.discurator-trash/t/old.flac", "expect": {"sha256": hex}},
                {"op": "rmdir", "path": "/srv/music/B"},
                {"op": "hash", "path": "/srv/music/A/01.flac"},
                {"op": "measure_loudness", "files": [
                    {"path": "/srv/music/A/01.flac", "expect": {"sha256": hex}}]},
                {"op": "remove", "path": "/srv/music/.discurator-trash/t"},
            ]}),
        );
        let file = FileHashes {
            size: 3,
            sha256: hash,
            audio_sha256: Some(Sha256([1; 32])),
            format: None,
            audio_bytes: None,
        };
        round_trip(
            AgentMessage::JobProgress(JobProgress {
                job_id: JobId(12),
                operation: 1,
                outcome: OperationOutcome::done(Some(file)),
            }),
            json!({"type": "job_progress", "job_id": 12, "operation": 1, "outcome": {
                "status": "done",
                "file": {"size": 3, "sha256": hex, "audio_sha256": "01".repeat(32)},
            }}),
        );
        round_trip(
            AgentMessage::JobProgress(JobProgress {
                job_id: JobId(12),
                operation: 0,
                outcome: OperationOutcome::noted("already a directory"),
            }),
            json!({"type": "job_progress", "job_id": 12, "operation": 0,
                   "outcome": {"status": "done", "note": "already a directory"}}),
        );
        round_trip(
            OperationOutcome::measured(Loudness {
                tracks: vec![
                    LoudnessMeasure {
                        integrated: Some(-9.5),
                        sample_peak: 0.75,
                    },
                    LoudnessMeasure {
                        integrated: None,
                        sample_peak: 0.0,
                    },
                ],
                album: LoudnessMeasure {
                    integrated: Some(-9.75),
                    sample_peak: 0.75,
                },
            }),
            json!({"status": "done", "loudness": {
                "tracks": [{"integrated": -9.5, "sample_peak": 0.75},
                           {"integrated": null, "sample_peak": 0.0}],
                "album": {"integrated": -9.75, "sample_peak": 0.75},
            }}),
        );
        round_trip(
            AgentMessage::JobProgress(JobProgress {
                job_id: JobId(12),
                operation: 2,
                outcome: OperationOutcome::Corrupted {
                    message: "the audio changed".to_owned(),
                    expected: hash,
                    found: Sha256([0; 32]),
                },
            }),
            json!({"type": "job_progress", "job_id": 12, "operation": 2, "outcome": {
                "status": "corrupted", "message": "the audio changed",
                "expected": hex, "found": "00".repeat(32),
            }}),
        );
        for (outcome, wire) in [
            (
                OperationOutcome::Refused {
                    message: "x".to_owned(),
                },
                json!({"status": "refused", "message": "x"}),
            ),
            (
                OperationOutcome::Failed {
                    message: "x".to_owned(),
                },
                json!({"status": "failed", "message": "x"}),
            ),
        ] {
            round_trip(outcome, wire);
        }
        round_trip(
            AgentMessage::JobFinished(JobFinished {
                job_id: JobId(12),
                outcome: JobOutcome::Failed {
                    message: "operation 2 was refused".to_owned(),
                },
            }),
            json!({"type": "job_finished", "job_id": 12,
                   "outcome": {"status": "failed", "message": "operation 2 was refused"}}),
        );
        for (outcome, status) in [
            (JobOutcome::Succeeded, "succeeded"),
            (JobOutcome::Cancelled, "cancelled"),
        ] {
            round_trip(
                AgentMessage::JobFinished(JobFinished {
                    job_id: JobId(1),
                    outcome,
                }),
                json!({"type": "job_finished", "job_id": 1, "outcome": {"status": status}}),
            );
        }
    }

    #[test]
    fn what_a_newer_server_adds_to_jobs_is_read_as_unknown() {
        let job: ServerMessage = serde_json::from_value(json!({"type": "job", "job_id": 1,
            "operations": [{"op": "transcode", "path": "/x"}, {"op": "rmdir", "path": "/y"}]}))
        .unwrap();
        assert_eq!(
            job,
            ServerMessage::Job(Job {
                job_id: JobId(1),
                operations: vec![
                    Operation::Unknown,
                    Operation::Rmdir {
                        path: "/y".to_owned()
                    }
                ],
            })
        );
        let outcome: OperationOutcome =
            serde_json::from_value(json!({"status": "deferred"})).unwrap();
        assert_eq!(outcome, OperationOutcome::Unknown);
    }

    #[test]
    fn digests_are_64_hex_digits() {
        let hash = Sha256::from_hex(&"0123456789ABCDEF".repeat(4)).unwrap();
        assert_eq!(hash.to_string(), "0123456789abcdef".repeat(4));
        for bad in ["", "ab", &"g".repeat(64), &"a".repeat(63), &"a".repeat(65)] {
            assert_eq!(Sha256::from_hex(bad), None, "{bad:?}");
            assert!(serde_json::from_value::<Sha256>(json!(bad)).is_err());
        }
        assert!(serde_json::from_value::<FileContent>(json!({"base64": "not base64!"})).is_err());
        assert!(VorbisComment::valid_name("REPLAYGAIN_TRACK_GAIN"));
        assert!(VorbisComment::valid_name("ALBUM ARTIST"));
        for bad in ["", "A=B", "TÍTULO", "A\nB", "~"] {
            assert!(!VorbisComment::valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_hello_for_this_version_is_read() {
        let text = serde_json::to_string(&AgentMessage::Hello(Hello::new("0.1.0"))).unwrap();
        assert_eq!(read_hello(&text), Ok(Hello::new("0.1.0")));
    }

    #[test]
    fn a_hello_says_its_features_and_an_older_one_has_none() {
        let hello = Hello::new("1.6.0").with_features(&[FEATURE_PICARD_EXTRA_TAGS]);
        let text = serde_json::to_string(&AgentMessage::Hello(hello.clone())).unwrap();
        assert!(
            text.contains(r#""features":["picard_extra_tags"]"#),
            "{text}"
        );
        assert_eq!(read_hello(&text), Ok(hello));
        // An Agent from before features.
        let older = r#"{"type":"hello","protocol_version":1,"agent_version":"1.5.0"}"#;
        assert_eq!(read_hello(older).unwrap().features, Vec::<String>::new());
        // No features: none sent, as before.
        let none = serde_json::to_string(&AgentMessage::Hello(Hello::new("1.6.0"))).unwrap();
        assert!(!none.contains("features"), "{none}");
    }

    #[test]
    fn a_hello_for_another_version_is_a_mismatch_whatever_else_it_holds() {
        let other = PROTOCOL_VERSION + 1;
        for hello in [
            json!({"type": "hello", "protocol_version": other, "agent_version": "9.0.0"}),
            // A later version may have changed the rest of the hello.
            json!({"type": "hello", "protocol_version": other, "agent": {"version": [9, 0]}}),
        ] {
            assert_eq!(
                read_hello(&hello.to_string()),
                Err(HelloError::ProtocolMismatch { agent: other })
            );
        }
        let message = HelloError::ProtocolMismatch { agent: other }.to_string();
        assert!(message.contains(&format!("version {other}")), "{message}");
        assert!(
            message.contains(&format!("version {PROTOCOL_VERSION}")),
            "{message}"
        );
    }

    #[test]
    fn anything_else_first_is_not_a_hello() {
        for text in [
            "",
            "hello",
            "{}",
            r#"{"type": "status"}"#,
            r#"{"type": "hello"}"#,
            r#"{"type": "hello", "protocol_version": "1"}"#,
            &format!(r#"{{"type": "hello", "protocol_version": {PROTOCOL_VERSION}}}"#),
        ] {
            assert!(
                matches!(read_hello(text), Err(HelloError::NotHello(_))),
                "{text:?}: {:?}",
                read_hello(text)
            );
        }
    }

    #[test]
    fn encoding_refuses_what_it_cant_write_or_a_peer_wouldnt_read() {
        let job = |operations| {
            ServerMessage::Job(Job {
                job_id: JobId(7),
                operations,
            })
        };
        assert_eq!(
            encode(&job(vec![Operation::Mkdir {
                path: "/srv/music/a".to_owned()
            }]))
            .unwrap(),
            r#"{"type":"job","job_id":7,"operations":[{"op":"mkdir","path":"/srv/music/a"}]}"#
        );
        assert!(matches!(
            encode(&job(vec![Operation::Unknown])),
            Err(EncodeError::Unencodable(_))
        ));

        // A message is limited by its JSON, quotes and all.
        let at_limit = "x".repeat(MAX_MESSAGE_BYTES - 2);
        assert_eq!(encode(&at_limit).unwrap().len(), MAX_MESSAGE_BYTES);
        let over = "x".repeat(MAX_MESSAGE_BYTES - 1);
        assert!(matches!(
            encode(&over),
            Err(EncodeError::TooLarge { bytes }) if bytes == MAX_MESSAGE_BYTES + 1
        ));
    }
}
